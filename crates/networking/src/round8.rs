//! Networking round 8 (Milestone 92): HTTP/2 priority
//! reprioritization (RFC 7540 section 6.3 PRIORITY frames
//! over the round 5 dependency tree, with placeholder
//! streams for idle references and atomic batch
//! application), RFC 9218 extensible priorities
//! (urgency bands with incremental sharing), the TLS 1.3
//! key schedule (RFC 8446 section 7.1) over a from-scratch
//! SHA-256 / HMAC / HKDF, multipart byte-range responses
//! (RFC 9110 section 14) with If-Range handling, and
//! QUIC-style connection migration path validation
//! (RFC 9000 sections 8.2 and 9) with anti-amplification
//! accounting. Clocks are caller-driven so tests are
//! deterministic.

use std::collections::BTreeSet;

use crate::round5::{validate_boundary5, PriorityTree5};
use crate::round6::HeaderField6;
use crate::NetworkError;

fn h2_err(message: impl Into<String>) -> NetworkError {
    NetworkError::Http2(message.into())
}

fn tls_err(message: impl Into<String>) -> NetworkError {
    NetworkError::Tls(message.into())
}

fn transport_err(message: impl Into<String>) -> NetworkError {
    NetworkError::Transport(message.into())
}

// ---------------------------------------------------------------------
// HTTP/2 PRIORITY frames and reprioritization (RFC 7540 section 6.3)
// ---------------------------------------------------------------------

/// The largest legal stream identifier (31 bits).
pub const MAX_STREAM_ID8: u32 = 0x7fff_ffff;

/// One PRIORITY update: `stream_id` depends on
/// `dependency` with `weight` (1..=256); `exclusive`
/// makes it the dependency's only child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PriorityUpdate8 {
    pub stream_id: u32,
    pub dependency: u32,
    pub weight: u32,
    pub exclusive: bool,
}

impl PriorityUpdate8 {
    fn validate(&self) -> Result<(), NetworkError> {
        if self.stream_id == 0 {
            return Err(h2_err("PRIORITY on stream 0"));
        }
        if self.stream_id > MAX_STREAM_ID8 {
            return Err(h2_err(format!(
                "stream id {} past the 31-bit maximum",
                self.stream_id
            )));
        }
        if self.dependency > MAX_STREAM_ID8 {
            return Err(h2_err(format!(
                "dependency {} past the 31-bit maximum",
                self.dependency
            )));
        }
        if self.dependency == self.stream_id {
            return Err(h2_err(format!(
                "stream {} cannot depend on itself",
                self.stream_id
            )));
        }
        if !(1..=256).contains(&self.weight) {
            return Err(h2_err(format!(
                "weight {} outside 1..=256",
                self.weight
            )));
        }
        Ok(())
    }
}

/// Encode a complete PRIORITY frame: a 9-byte header
/// (length 5, type 0x2, flags 0) and the 5-byte payload
/// (31-bit dependency with the exclusive bit on top,
/// then weight minus one).
pub fn encode_priority_frame8(update: &PriorityUpdate8) -> Result<Vec<u8>, NetworkError> {
    update.validate()?;
    let mut out = Vec::with_capacity(14);
    out.extend_from_slice(&[0x00, 0x00, 0x05]); // length
    out.push(0x02); // type PRIORITY
    out.push(0x00); // flags
    out.extend_from_slice(&update.stream_id.to_be_bytes());
    let dependency = update.dependency | if update.exclusive { 0x8000_0000 } else { 0 };
    out.extend_from_slice(&dependency.to_be_bytes());
    out.push((update.weight - 1) as u8);
    Ok(out)
}

/// Decode a complete PRIORITY frame. The frame must be
/// exactly one PRIORITY frame: 14 bytes, length 5, type
/// 0x2, flags 0, a nonzero stream id with the reserved
/// bit clear, and a dependency different from the
/// stream.
pub fn decode_priority_frame8(frame: &[u8]) -> Result<PriorityUpdate8, NetworkError> {
    if frame.len() != 14 {
        return Err(h2_err(format!(
            "PRIORITY frame is {} bytes, expected 14",
            frame.len()
        )));
    }
    let length = ((frame[0] as usize) << 16) | ((frame[1] as usize) << 8) | frame[2] as usize;
    if length != 5 {
        return Err(h2_err(format!(
            "PRIORITY frame length {length}, expected 5"
        )));
    }
    if frame[3] != 0x02 {
        return Err(h2_err(format!(
            "frame type {:#04x} is not PRIORITY (0x2)",
            frame[3]
        )));
    }
    if frame[4] != 0 {
        return Err(h2_err(format!(
            "PRIORITY frame flags {:#04x}, expected 0",
            frame[4]
        )));
    }
    let stream_id = u32::from_be_bytes([frame[5], frame[6], frame[7], frame[8]]);
    if stream_id & 0x8000_0000 != 0 {
        return Err(h2_err("stream id has the reserved bit set"));
    }
    let raw_dependency = u32::from_be_bytes([frame[9], frame[10], frame[11], frame[12]]);
    let update = PriorityUpdate8 {
        stream_id,
        dependency: raw_dependency & MAX_STREAM_ID8,
        weight: frame[13] as u32 + 1,
        exclusive: raw_dependency & 0x8000_0000 != 0,
    };
    update.validate()?;
    Ok(update)
}

/// Priority state over the round 5 tree with placeholder
/// streams: a PRIORITY update naming an idle stream (as
/// the stream itself or as the dependency) creates a
/// placeholder node under the root with the default
/// weight 16, so later updates can build on it before
/// the stream opens. `activate_stream8` turns a
/// placeholder into a real stream that can carry pending
/// data. Updates apply atomically: a batch that fails
/// partway changes nothing, including the counters.
#[derive(Debug, Clone)]
pub struct PriorityManager8 {
    tree: PriorityTree5,
    placeholders: BTreeSet<u32>,
    applied_updates: u64,
    generation: u64,
}

impl Default for PriorityManager8 {
    fn default() -> Self {
        Self::new()
    }
}

impl PriorityManager8 {
    pub fn new() -> Self {
        Self {
            tree: PriorityTree5::new(),
            placeholders: BTreeSet::new(),
            applied_updates: 0,
            generation: 0,
        }
    }

    /// Successful updates applied so far.
    pub fn applied_updates8(&self) -> u64 {
        self.applied_updates
    }

    /// Tree generation: bumped by every successful
    /// update, batch, activation, and close. A failed
    /// batch leaves it untouched.
    pub fn generation8(&self) -> u64 {
        self.generation
    }

    pub fn contains8(&self, id: u32) -> bool {
        self.tree.contains(id)
    }

    pub fn is_placeholder8(&self, id: u32) -> bool {
        self.placeholders.contains(&id)
    }

    pub fn is_active8(&self, id: u32) -> bool {
        id != 0 && self.tree.contains(id) && !self.placeholders.contains(&id)
    }

    pub fn parent8(&self, id: u32) -> Option<u32> {
        self.tree.parent_of(id)
    }

    pub fn weight8(&self, id: u32) -> Option<u32> {
        self.tree.weight_of(id)
    }

    pub fn children8(&self, id: u32) -> Vec<u32> {
        self.tree.children_of(id)
    }

    pub fn pending8(&self, id: u32) -> Option<usize> {
        self.tree.pending_of(id)
    }

    pub fn tree8(&self) -> &PriorityTree5 {
        &self.tree
    }

    fn ensure_placeholder(&mut self, id: u32) -> Result<(), NetworkError> {
        if id != 0 && !self.tree.contains(id) {
            self.tree.add_stream(id, 0, 16, false)?;
            self.placeholders.insert(id);
        }
        Ok(())
    }

    fn apply_one(&mut self, update: &PriorityUpdate8) -> Result<(), NetworkError> {
        update.validate()?;
        self.ensure_placeholder(update.dependency)?;
        if self.tree.contains(update.stream_id) {
            self.tree.reprioritize(
                update.stream_id,
                update.dependency,
                update.weight,
                update.exclusive,
            )?;
        } else {
            self.tree.add_stream(
                update.stream_id,
                update.dependency,
                update.weight,
                update.exclusive,
            )?;
            self.placeholders.insert(update.stream_id);
        }
        Ok(())
    }

    /// Apply one update atomically.
    pub fn apply_update8(&mut self, update: &PriorityUpdate8) -> Result<(), NetworkError> {
        let mut next = self.clone();
        next.apply_one(update)?;
        next.applied_updates += 1;
        next.generation += 1;
        *self = next;
        Ok(())
    }

    /// Apply a batch of updates atomically: either every
    /// update lands (one generation bump) or none does,
    /// placeholders and counters included.
    pub fn apply_batch8(&mut self, updates: &[PriorityUpdate8]) -> Result<(), NetworkError> {
        if updates.is_empty() {
            return Ok(());
        }
        let mut next = self.clone();
        for update in updates {
            next.apply_one(update)?;
        }
        next.applied_updates += updates.len() as u64;
        next.generation += 1;
        *self = next;
        Ok(())
    }

    /// Open a stream: a placeholder becomes active, a
    /// stream the tree does not know is created under
    /// the root with weight 16, and an already-active
    /// stream stays as it is.
    pub fn activate_stream8(&mut self, id: u32) -> Result<(), NetworkError> {
        if id == 0 {
            return Err(h2_err("stream 0 is the root and cannot be activated"));
        }
        if id > MAX_STREAM_ID8 {
            return Err(h2_err(format!("stream id {id} past the 31-bit maximum")));
        }
        if self.tree.contains(id) {
            if self.placeholders.remove(&id) {
                self.generation += 1;
            }
            return Ok(());
        }
        self.tree.add_stream(id, 0, 16, false)?;
        self.generation += 1;
        Ok(())
    }

    /// Close a stream (placeholder or active): its
    /// children move to its parent per the round 5 tree
    /// rules.
    pub fn close_stream8(&mut self, id: u32) -> Result<(), NetworkError> {
        self.tree.close_stream(id)?;
        self.placeholders.remove(&id);
        self.generation += 1;
        Ok(())
    }

    /// Set pending bytes on an active stream. A
    /// placeholder carries no data, so it must be
    /// activated first.
    pub fn set_pending8(&mut self, id: u32, bytes: usize) -> Result<(), NetworkError> {
        if self.placeholders.contains(&id) {
            return Err(h2_err(format!(
                "stream {id} is a placeholder; activate it before setting pending data"
            )));
        }
        self.tree.set_pending(id, bytes)
    }

    /// Distribute `total` bytes over the tree. Only
    /// active streams appear (placeholders hold no
    /// pending data and only pass share through to
    /// their children).
    pub fn allocation8(&self, total: usize) -> Vec<(u32, usize)> {
        self.tree
            .allocate(total)
            .into_iter()
            .filter(|(id, _)| !self.placeholders.contains(id))
            .collect()
    }
}

// ---------------------------------------------------------------------
// RFC 9218 extensible priorities
// ---------------------------------------------------------------------

/// An RFC 9218 priority: urgency 0 (highest) to 7
/// (lowest), default 3, and whether the response is
/// incremental (usable as it arrives), default false.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpPriority8 {
    pub urgency: u8,
    pub incremental: bool,
}

impl Default for HttpPriority8 {
    fn default() -> Self {
        Self {
            urgency: 3,
            incremental: false,
        }
    }
}

impl HttpPriority8 {
    pub fn new(urgency: u8, incremental: bool) -> Self {
        Self {
            urgency,
            incremental,
        }
    }

    /// Canonical form: `u=<urgency>, i=?<0|1>`.
    pub fn encode8(&self) -> String {
        format!(
            "u={}, i=?{}",
            self.urgency,
            if self.incremental { 1 } else { 0 }
        )
    }
}

/// Canonical `Priority` header value for a priority.
pub fn encode_http_priority8(priority: &HttpPriority8) -> String {
    priority.encode8()
}

fn valid_param_key8(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '*' | '.'))
}

/// Parse a `Priority` header value (RFC 9218 section
/// 4). Missing parameters take the defaults (u=3,
/// i=false); unknown parameters are ignored; a
/// malformed parameter, a duplicated `u`/`i`, or an
/// urgency past 7 is an error. The incremental flag
/// accepts the bare form (`i`) and the structured-field
/// booleans (`i=?1`, `i=?0`).
pub fn parse_http_priority8(header: &str) -> Result<HttpPriority8, NetworkError> {
    let mut priority = HttpPriority8::default();
    let header = header.trim();
    if header.is_empty() {
        return Ok(priority);
    }
    let mut seen_u = false;
    let mut seen_i = false;
    for piece in header.split(',') {
        let piece = piece.trim();
        if piece.is_empty() {
            return Err(transport_err("Priority header has an empty parameter"));
        }
        if piece.chars().any(|c| c.is_whitespace()) {
            return Err(transport_err(format!(
                "Priority parameter {piece:?} contains whitespace"
            )));
        }
        let (key, value) = match piece.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (piece, None),
        };
        if !valid_param_key8(key) {
            return Err(transport_err(format!(
                "Priority parameter name {key:?} is malformed"
            )));
        }
        match key {
            "u" => {
                if seen_u {
                    return Err(transport_err("Priority header repeats u"));
                }
                seen_u = true;
                let value = value.ok_or_else(|| {
                    transport_err("Priority urgency u has no value".to_string())
                })?;
                if value.is_empty() || !value.chars().all(|c| c.is_ascii_digit()) {
                    return Err(transport_err(format!(
                        "Priority urgency {value:?} is not an integer"
                    )));
                }
                let urgency: u32 = value.parse().map_err(|_| {
                    transport_err(format!("Priority urgency {value:?} is out of range"))
                })?;
                if urgency > 7 {
                    return Err(transport_err(format!(
                        "Priority urgency {urgency} past 7"
                    )));
                }
                priority.urgency = urgency as u8;
            }
            "i" => {
                if seen_i {
                    return Err(transport_err("Priority header repeats i"));
                }
                seen_i = true;
                priority.incremental = match value {
                    None => true,
                    Some("?1") => true,
                    Some("?0") => false,
                    Some(other) => {
                        return Err(transport_err(format!(
                            "Priority incremental value {other:?} is not a boolean"
                        )));
                    }
                };
            }
            _ => {
                // Unknown parameters are ignored (RFC 9218
                // section 4.2); a present value must still
                // be nonempty to be well-formed.
                if let Some(v) = value {
                    if v.is_empty() {
                        return Err(transport_err(format!(
                            "Priority parameter {key} has an empty value"
                        )));
                    }
                }
            }
        }
    }
    Ok(priority)
}

/// One stream's demand under RFC 9218 scheduling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamDemand8 {
    pub stream_id: u32,
    pub urgency: u8,
    pub incremental: bool,
    pub pending: usize,
}

impl StreamDemand8 {
    pub fn new(stream_id: u32, priority: HttpPriority8, pending: usize) -> Self {
        Self {
            stream_id,
            urgency: priority.urgency,
            incremental: priority.incremental,
            pending,
        }
    }

    pub fn priority8(&self) -> HttpPriority8 {
        HttpPriority8 {
            urgency: self.urgency,
            incremental: self.incremental,
        }
    }
}

/// Allocate `total` bytes across streams by RFC 9218
/// urgency bands, most urgent first. Within a band,
/// non-incremental streams are served sequentially by
/// stream id (each takes its full pending before the
/// next starts); the band's remaining budget then goes
/// to incremental streams in proportion to their
/// pending bytes, largest remainder first (ties to the
/// lower stream id). No stream exceeds its pending
/// bytes and the sum never exceeds `total`. The result
/// holds only streams that received bytes, sorted by
/// stream id. Stream ids are expected to be unique.
pub fn schedule_priority8(streams: &[StreamDemand8], total: usize) -> Vec<(u32, usize)> {
    let mut remaining = total;
    let mut out: Vec<(u32, usize)> = Vec::new();
    let mut bands: Vec<u8> = streams.iter().map(|s| s.urgency).collect();
    bands.sort_unstable();
    bands.dedup();
    for band in bands {
        if remaining == 0 {
            break;
        }
        let mut sequential: Vec<&StreamDemand8> = streams
            .iter()
            .filter(|s| s.urgency == band && !s.incremental && s.pending > 0)
            .collect();
        sequential.sort_by_key(|s| s.stream_id);
        for stream in sequential {
            if remaining == 0 {
                break;
            }
            let give = stream.pending.min(remaining);
            out.push((stream.stream_id, give));
            remaining -= give;
        }
        if remaining == 0 {
            break;
        }
        let mut incremental: Vec<&StreamDemand8> = streams
            .iter()
            .filter(|s| s.urgency == band && s.incremental && s.pending > 0)
            .collect();
        if incremental.is_empty() {
            continue;
        }
        incremental.sort_by_key(|s| s.stream_id);
        let sum_pending: u128 = incremental.iter().map(|s| s.pending as u128).sum();
        let budget: u128 = (remaining as u128).min(sum_pending);
        let mut shares: Vec<(u32, u128, u128)> = incremental
            .iter()
            .map(|s| {
                let exact = budget * s.pending as u128;
                (s.stream_id, exact / sum_pending, exact % sum_pending)
            })
            .collect();
        let assigned: u128 = shares.iter().map(|(_, base, _)| *base).sum();
        let mut leftover = budget - assigned;
        let mut order: Vec<usize> = (0..shares.len()).collect();
        order.sort_by(|a, b| {
            shares[*b]
                .2
                .cmp(&shares[*a].2)
                .then(shares[*a].0.cmp(&shares[*b].0))
        });
        for idx in order {
            if leftover == 0 {
                break;
            }
            shares[idx].1 += 1;
            leftover -= 1;
        }
        for (stream_id, share, _) in shares {
            if share > 0 {
                out.push((stream_id, share as usize));
            }
        }
        remaining -= budget as usize;
    }
    out.sort_by_key(|(id, _)| *id);
    out
}

// ---------------------------------------------------------------------
// SHA-256, HMAC, HKDF (FIPS 180-4, RFC 2104, RFC 5869)
// ---------------------------------------------------------------------

const SHA256_K8: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4,
    0xab1c_5ed5, 0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe,
    0x9bdc_06a7, 0xc19b_f174, 0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f,
    0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da, 0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
    0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967, 0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc,
    0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85, 0xa2bfe_8a1, 0xa81a_664b,
    0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070, 0x19a4_c116,
    0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7,
    0xc671_78f2,
];

/// SHA-256 of `data`, implemented from scratch (the
/// crate carries no hash dependency).
pub fn sha256_8(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a, 0x510e_527f, 0x9b05_688c, 0x1f83_d9ab,
        0x5be0_cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K8[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

/// HMAC-SHA256 (RFC 2104) over the round 8 SHA-256.
pub fn hmac_sha256_8(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        key_block[..32].copy_from_slice(&sha256_8(key));
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(64 + data.len());
    inner.extend(key_block.iter().map(|b| b ^ 0x36));
    inner.extend_from_slice(data);
    let inner_hash = sha256_8(&inner);
    let mut outer = Vec::with_capacity(64 + 32);
    outer.extend(key_block.iter().map(|b| b ^ 0x5c));
    outer.extend_from_slice(&inner_hash);
    sha256_8(&outer)
}

/// HKDF-Extract (RFC 5869 section 2.2). A missing salt
/// is 32 zero bytes.
pub fn hkdf_extract8(salt: Option<&[u8]>, ikm: &[u8]) -> [u8; 32] {
    let zeros = [0u8; 32];
    hmac_sha256_8(salt.unwrap_or(&zeros), ikm)
}

/// HKDF-Expand (RFC 5869 section 2.3). The PRK must be
/// at least 32 bytes and the output at most 255*32
/// bytes.
pub fn hkdf_expand8(prk: &[u8], info: &[u8], len: usize) -> Result<Vec<u8>, NetworkError> {
    if prk.len() < 32 {
        return Err(tls_err(format!(
            "HKDF PRK is {} bytes, expected at least 32",
            prk.len()
        )));
    }
    if len > 255 * 32 {
        return Err(tls_err(format!(
            "HKDF output length {len} past the 255*32 maximum"
        )));
    }
    let mut out = Vec::with_capacity(len);
    let mut previous: Vec<u8> = Vec::new();
    let mut counter: u8 = 1;
    while out.len() < len {
        let mut input = Vec::with_capacity(previous.len() + info.len() + 1);
        input.extend_from_slice(&previous);
        input.extend_from_slice(info);
        input.push(counter);
        let block = hmac_sha256_8(prk, &input);
        previous = block.to_vec();
        let take = (len - out.len()).min(32);
        out.extend_from_slice(&block[..take]);
        counter += 1;
    }
    Ok(out)
}

/// HKDF-Expand-Label (RFC 8446 section 7.1): the label
/// is prefixed with "tls13 " and framed with the output
/// length and the context.
pub fn hkdf_expand_label8(
    secret: &[u8],
    label: &str,
    context: &[u8],
    len: usize,
) -> Result<Vec<u8>, NetworkError> {
    let full_label = format!("tls13 {label}");
    if full_label.len() > 255 {
        return Err(tls_err(format!(
            "HKDF label is {} bytes, past the 255 maximum",
            full_label.len()
        )));
    }
    if context.len() > 255 {
        return Err(tls_err(format!(
            "HKDF context is {} bytes, past the 255 maximum",
            context.len()
        )));
    }
    if len > u16::MAX as usize {
        return Err(tls_err(format!(
            "HKDF output length {len} past the uint16 maximum"
        )));
    }
    let mut info = Vec::with_capacity(2 + 1 + full_label.len() + 1 + context.len());
    info.extend_from_slice(&(len as u16).to_be_bytes());
    info.push(full_label.len() as u8);
    info.extend_from_slice(full_label.as_bytes());
    info.push(context.len() as u8);
    info.extend_from_slice(context);
    hkdf_expand8(secret, &info, len)
}

/// Derive-Secret (RFC 8446 section 7.1):
/// HKDF-Expand-Label with the transcript hash as the
/// context, 32 bytes out.
pub fn derive_secret8(
    secret: &[u8],
    label: &str,
    transcript_hash: &[u8],
) -> Result<[u8; 32], NetworkError> {
    let out = hkdf_expand_label8(secret, label, transcript_hash, 32)?;
    let mut secret_out = [0u8; 32];
    secret_out.copy_from_slice(&out);
    Ok(secret_out)
}

/// The running TLS transcript hash: SHA-256 over the
/// concatenated handshake messages fed to it.
#[derive(Debug, Clone, Default)]
pub struct TranscriptHash8 {
    messages: Vec<u8>,
}

impl TranscriptHash8 {
    pub fn new8() -> Self {
        Self::default()
    }

    pub fn update8(&mut self, message: &[u8]) {
        self.messages.extend_from_slice(message);
    }

    pub fn digest8(&self) -> [u8; 32] {
        sha256_8(&self.messages)
    }

    pub fn len8(&self) -> usize {
        self.messages.len()
    }

    pub fn is_empty8(&self) -> bool {
        self.messages.is_empty()
    }
}

/// The application-stage secrets `derive_master8`
/// produces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MasterSecrets8 {
    pub client_application: [u8; 32],
    pub server_application: [u8; 32],
    pub exporter_master: [u8; 32],
    pub resumption_master: [u8; 32],
}

/// The TLS 1.3 key schedule (RFC 8446 section 7.1) for
/// TLS_AES_128_GCM_SHA256's hash: early secret from the
/// PSK (or zeros), handshake secrets from the ECDHE
/// shared secret and the transcript through ServerHello,
/// then master secrets from the transcript through the
/// server Finished. Each stage derives once, in order.
#[derive(Debug, Clone)]
pub struct Tls13KeySchedule8 {
    early_secret: [u8; 32],
    handshake_secret: Option<[u8; 32]>,
    master_secret: Option<[u8; 32]>,
    client_handshake: Option<[u8; 32]>,
    server_handshake: Option<[u8; 32]>,
    master_secrets: Option<MasterSecrets8>,
}

impl Tls13KeySchedule8 {
    /// Start the schedule: the early secret is
    /// HKDF-Extract(0, PSK), with 32 zero bytes as the
    /// IKM when there is no PSK.
    pub fn new8(psk: Option<&[u8]>) -> Self {
        let zeros = [0u8; 32];
        Self {
            early_secret: hkdf_extract8(None, psk.unwrap_or(&zeros)),
            handshake_secret: None,
            master_secret: None,
            client_handshake: None,
            server_handshake: None,
            master_secrets: None,
        }
    }

    pub fn early_secret8(&self) -> [u8; 32] {
        self.early_secret
    }

    pub fn handshake_secret8(&self) -> Option<[u8; 32]> {
        self.handshake_secret
    }

    pub fn master_secret8(&self) -> Option<[u8; 32]> {
        self.master_secret
    }

    pub fn client_handshake_traffic_secret8(&self) -> Option<[u8; 32]> {
        self.client_handshake
    }

    pub fn server_handshake_traffic_secret8(&self) -> Option<[u8; 32]> {
        self.server_handshake
    }

    pub fn client_application_traffic_secret8(&self) -> Option<[u8; 32]> {
        self.master_secrets.map(|s| s.client_application)
    }

    pub fn server_application_traffic_secret8(&self) -> Option<[u8; 32]> {
        self.master_secrets.map(|s| s.server_application)
    }

    pub fn exporter_master_secret8(&self) -> Option<[u8; 32]> {
        self.master_secrets.map(|s| s.exporter_master)
    }

    pub fn resumption_master_secret8(&self) -> Option<[u8; 32]> {
        self.master_secrets.map(|s| s.resumption_master)
    }

    /// Derive the handshake secret from the ECDHE
    /// shared secret and the client/server handshake
    /// traffic secrets from the transcript (through
    /// ServerHello). Returns (client, server).
    pub fn derive_handshake8(
        &mut self,
        ecdhe: &[u8],
        transcript: &TranscriptHash8,
    ) -> Result<([u8; 32], [u8; 32]), NetworkError> {
        if self.handshake_secret.is_some() {
            return Err(tls_err("handshake secrets already derived"));
        }
        let empty_hash = sha256_8(b"");
        let derived = derive_secret8(&self.early_secret, "derived", &empty_hash)?;
        let handshake_secret = hkdf_extract8(Some(&derived), ecdhe);
        let digest = transcript.digest8();
        let client = derive_secret8(&handshake_secret, "c hs traffic", &digest)?;
        let server = derive_secret8(&handshake_secret, "s hs traffic", &digest)?;
        self.handshake_secret = Some(handshake_secret);
        self.client_handshake = Some(client);
        self.server_handshake = Some(server);
        Ok((client, server))
    }

    /// Derive the master secret and the application,
    /// exporter, and resumption secrets from the
    /// transcript (through the server Finished).
    pub fn derive_master8(
        &mut self,
        transcript: &TranscriptHash8,
    ) -> Result<MasterSecrets8, NetworkError> {
        let handshake_secret = self
            .handshake_secret
            .ok_or_else(|| tls_err("master secrets need handshake secrets first"))?;
        if self.master_secret.is_some() {
            return Err(tls_err("master secrets already derived"));
        }
        let empty_hash = sha256_8(b"");
        let derived = derive_secret8(&handshake_secret, "derived", &empty_hash)?;
        let zeros = [0u8; 32];
        let master_secret = hkdf_extract8(Some(&derived), &zeros);
        let digest = transcript.digest8();
        let secrets = MasterSecrets8 {
            client_application: derive_secret8(&master_secret, "c ap traffic", &digest)?,
            server_application: derive_secret8(&master_secret, "s ap traffic", &digest)?,
            exporter_master: derive_secret8(&master_secret, "exp master", &digest)?,
            resumption_master: derive_secret8(&master_secret, "res master", &digest)?,
        };
        self.master_secret = Some(master_secret);
        self.master_secrets = Some(secrets);
        Ok(secrets)
    }
}

/// The Finished key for a traffic secret (RFC 8446
/// section 4.4.4).
pub fn finished_key8(secret: &[u8]) -> [u8; 32] {
    let out = hkdf_expand_label8(secret, "finished", b"", 32)
        .expect("finished label and length are always valid");
    let mut key = [0u8; 32];
    key.copy_from_slice(&out);
    key
}

/// The Finished verify_data: HMAC over the transcript
/// hash under the Finished key.
pub fn finished_verify_data8(secret: &[u8], transcript: &TranscriptHash8) -> [u8; 32] {
    hmac_sha256_8(&finished_key8(secret), &transcript.digest8())
}

/// Verify a peer's Finished verify_data. The comparison
/// runs over all 32 bytes without early exit.
pub fn verify_finished8(secret: &[u8], transcript: &TranscriptHash8, expected: &[u8]) -> bool {
    let computed = finished_verify_data8(secret, transcript);
    let mut diff: u32 = (expected.len() as u32) ^ 32;
    for (i, byte) in computed.iter().enumerate() {
        diff |= (*byte ^ expected.get(i).copied().unwrap_or(0)) as u32;
    }
    diff == 0
}

// ---------------------------------------------------------------------
// Byte ranges (RFC 9110 section 14)
// ---------------------------------------------------------------------

/// One inclusive byte range over a resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange8 {
    pub start: usize,
    pub end: usize,
}

impl ByteRange8 {
    pub fn len8(&self) -> usize {
        self.end - self.start + 1
    }

    pub fn is_empty8(&self) -> bool {
        self.end < self.start
    }
}

/// What a Range header selects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RangeSelection8 {
    /// The header is absent, uses an unknown unit, or
    /// is syntactically invalid: serve the full body.
    Ignored,
    /// The header is valid but no range overlaps the
    /// resource.
    Unsatisfiable,
    /// Satisfiable ranges, clamped to the resource,
    /// sorted, and coalesced (overlaps and adjacencies
    /// merged).
    Ranges(Vec<ByteRange8>),
}

fn parse_range_number8(text: &str) -> Option<usize> {
    if text.is_empty() || !text.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut value: u64 = 0;
    for c in text.chars() {
        value = value.checked_mul(10)?.checked_add(c as u64 - '0' as u64)?;
    }
    usize::try_from(value).ok()
}

/// Parse one range spec. `Ok(Some(range))` is
/// satisfiable, `Ok(None)` is valid but unsatisfiable,
/// and `Err(())` is invalid syntax.
fn parse_range_spec8(spec: &str, len: usize) -> Result<Option<ByteRange8>, ()> {
    let (first, last) = spec.split_once('-').ok_or(())?;
    if last.contains('-') {
        return Err(());
    }
    let first = first.trim();
    let last = last.trim();
    if first.is_empty() && last.is_empty() {
        return Err(());
    }
    if first.is_empty() {
        // Suffix range: the last N bytes.
        let suffix = parse_range_number8(last).ok_or(())?;
        if suffix == 0 {
            return Err(());
        }
        if len == 0 {
            return Ok(None);
        }
        return Ok(Some(ByteRange8 {
            start: len.saturating_sub(suffix),
            end: len - 1,
        }));
    }
    let start = parse_range_number8(first).ok_or(())?;
    if last.is_empty() {
        if start >= len {
            return Ok(None);
        }
        return Ok(Some(ByteRange8 {
            start,
            end: len - 1,
        }));
    }
    let end = parse_range_number8(last).ok_or(())?;
    if start > end {
        return Err(());
    }
    if start >= len {
        return Ok(None);
    }
    Ok(Some(ByteRange8 {
        start,
        end: end.min(len - 1),
    }))
}

/// Parse a `Range` header value against a resource of
/// `len` bytes. Only the `bytes` unit is honored;
/// invalid syntax anywhere ignores the whole header.
/// Satisfiable ranges are clamped, sorted, and
/// coalesced; when none is satisfiable the selection
/// is Unsatisfiable (an empty resource is
/// unsatisfiable for every valid range).
pub fn parse_ranges8(header: &str, len: usize) -> RangeSelection8 {
    let header = header.trim();
    let Some((unit, specs)) = header.split_once('=') else {
        return RangeSelection8::Ignored;
    };
    if !unit.trim().eq_ignore_ascii_case("bytes") {
        return RangeSelection8::Ignored;
    }
    if specs.trim().is_empty() {
        return RangeSelection8::Ignored;
    }
    let mut ranges: Vec<ByteRange8> = Vec::new();
    let mut any_spec = false;
    for spec in specs.split(',') {
        let spec = spec.trim();
        if spec.is_empty() {
            return RangeSelection8::Ignored;
        }
        any_spec = true;
        match parse_range_spec8(spec, len) {
            Ok(Some(range)) => ranges.push(range),
            Ok(None) => {}
            Err(()) => return RangeSelection8::Ignored,
        }
    }
    if !any_spec {
        return RangeSelection8::Ignored;
    }
    if ranges.is_empty() {
        return RangeSelection8::Unsatisfiable;
    }
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut coalesced: Vec<ByteRange8> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match coalesced.last_mut() {
            Some(last) if range.start <= last.end.saturating_add(1) => {
                last.end = last.end.max(range.end);
            }
            _ => coalesced.push(range),
        }
    }
    RangeSelection8::Ranges(coalesced)
}

/// A range response: status, headers, body, and the
/// ranges the body covers (empty for 200 and 416).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeResponse8 {
    pub status: u16,
    pub headers: Vec<HeaderField6>,
    pub body: Vec<u8>,
    pub ranges: Vec<ByteRange8>,
}

impl RangeResponse8 {
    pub fn header8(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .map(|h| h.value.as_str())
    }
}

fn header8(name: &str, value: String) -> HeaderField6 {
    HeaderField6 {
        name: name.to_string(),
        value,
    }
}

/// Whether an If-Range value matches the current
/// validators. An entity-tag value (quoted, optionally
/// weak) needs a strong comparison against `etag`: a
/// weak tag on either side never matches. Any other
/// value is a date, compared as a string against
/// `last_modified`.
fn if_range_matches8(
    if_range: &str,
    etag: Option<&str>,
    last_modified: Option<&str>,
) -> bool {
    let value = if_range.trim();
    if value.starts_with('"') || value.starts_with("W/\"") {
        if value.starts_with("W/") {
            return false;
        }
        return match etag {
            Some(current) => {
                let current = current.trim();
                !current.starts_with("W/") && current == value
            }
            None => false,
        };
    }
    match last_modified {
        Some(current) => current.trim() == value,
        None => false,
    }
}

/// Build the response for a GET on `resource` honoring
/// an optional Range header (RFC 9110 section 14.2).
/// An If-Range mismatch ignores the Range and serves
/// the full body with 200, as do a missing or invalid
/// Range header. One range is a 206 with Content-Range;
/// several are a 206 multipart/byteranges body built
/// with `boundary` (validated with the round 5 RFC
/// 7578 boundary rules, and refused when it occurs in
/// the selected bytes). Unsatisfiable ranges answer
/// 416 with `Content-Range: bytes */<len>`. Every
/// response carries a Content-Length matching its body
/// and `Accept-Ranges: bytes`.
#[allow(clippy::too_many_arguments)]
pub fn build_range_response8(
    resource: &[u8],
    content_type: &str,
    range_header: Option<&str>,
    if_range: Option<&str>,
    etag: Option<&str>,
    last_modified: Option<&str>,
    boundary: &str,
) -> Result<RangeResponse8, NetworkError> {
    if content_type.contains('\r') || content_type.contains('\n') {
        return Err(transport_err("content type contains a line break"));
    }
    let len = resource.len();
    let full = |body: Vec<u8>| RangeResponse8 {
        status: 200,
        headers: vec![
            header8("Content-Type", content_type.to_string()),
            header8("Content-Length", body.len().to_string()),
            header8("Accept-Ranges", "bytes".to_string()),
        ],
        body,
        ranges: Vec::new(),
    };
    let Some(range_header) = range_header else {
        return Ok(full(resource.to_vec()));
    };
    if let Some(if_range) = if_range {
        if !if_range_matches8(if_range, etag, last_modified) {
            return Ok(full(resource.to_vec()));
        }
    }
    match parse_ranges8(range_header, len) {
        RangeSelection8::Ignored => Ok(full(resource.to_vec())),
        RangeSelection8::Unsatisfiable => Ok(RangeResponse8 {
            status: 416,
            headers: vec![
                header8("Content-Range", format!("bytes */{len}")),
                header8("Content-Length", "0".to_string()),
                header8("Accept-Ranges", "bytes".to_string()),
            ],
            body: Vec::new(),
            ranges: Vec::new(),
        }),
        RangeSelection8::Ranges(ranges) => {
            if ranges.len() == 1 {
                let range = ranges[0];
                let body = resource[range.start..=range.end].to_vec();
                return Ok(RangeResponse8 {
                    status: 206,
                    headers: vec![
                        header8("Content-Type", content_type.to_string()),
                        header8(
                            "Content-Range",
                            format!("bytes {}-{}/{}", range.start, range.end, len),
                        ),
                        header8("Content-Length", body.len().to_string()),
                        header8("Accept-Ranges", "bytes".to_string()),
                    ],
                    body,
                    ranges,
                });
            }
            validate_boundary5(boundary)?;
            let needle = format!("--{boundary}");
            for range in &ranges {
                let slice = &resource[range.start..=range.end];
                if slice
                    .windows(needle.len())
                    .any(|w| w == needle.as_bytes())
                {
                    return Err(transport_err(
                        "boundary occurs in the selected resource bytes",
                    ));
                }
            }
            let mut body = Vec::new();
            for range in &ranges {
                body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
                body.extend_from_slice(format!("Content-Type: {content_type}\r\n").as_bytes());
                body.extend_from_slice(
                    format!(
                        "Content-Range: bytes {}-{}/{}\r\n",
                        range.start, range.end, len
                    )
                    .as_bytes(),
                );
                body.extend_from_slice(b"\r\n");
                body.extend_from_slice(&resource[range.start..=range.end]);
                body.extend_from_slice(b"\r\n");
            }
            body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
            Ok(RangeResponse8 {
                status: 206,
                headers: vec![
                    header8(
                        "Content-Type",
                        format!("multipart/byteranges; boundary={boundary}"),
                    ),
                    header8("Content-Length", body.len().to_string()),
                    header8("Accept-Ranges", "bytes".to_string()),
                ],
                body,
                ranges,
            })
        }
    }
}

// ---------------------------------------------------------------------
// Connection migration and path validation (RFC 9000 sections 8.2, 9)
// ---------------------------------------------------------------------

/// One network path endpoint: a caller-chosen id plus
/// the address and port it stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathEndpoint8 {
    pub id: u64,
    pub address: String,
    pub port: u16,
}

impl PathEndpoint8 {
    pub fn new(id: u64, address: &str, port: u16) -> Self {
        Self {
            id,
            address: address.to_string(),
            port,
        }
    }
}

#[derive(Debug, Clone)]
struct CandidatePath8 {
    endpoint: PathEndpoint8,
    token: [u8; 8],
    deadline_ms: u64,
    received: usize,
    sent: usize,
}

/// Path validation for connection migration. The
/// validator holds the current (validated) path and at
/// most one candidate under validation. `begin_migration8`
/// issues a deterministic 8-byte challenge token derived
/// from the caller secret, a counter, and the candidate
/// endpoint. Before the candidate validates, bytes sent
/// on it are capped at three times the bytes received
/// on it (anti-amplification, RFC 9000 section 8.1).
/// A matching response before the deadline completes
/// the migration: the candidate becomes current, the
/// old path is kept as the previous known path, and
/// `preferred_path8` picks the validated path with the
/// lower smoothed RTT when both are known. RTT uses the
/// RFC 9002 EWMA (7/8 old + 1/8 sample).
#[derive(Debug, Clone)]
pub struct PathValidator8 {
    secret: Vec<u8>,
    counter: u64,
    current: PathEndpoint8,
    current_rtt: Option<f64>,
    previous: Option<(PathEndpoint8, Option<f64>)>,
    candidate: Option<CandidatePath8>,
    challenges: u64,
    migrations_completed: u64,
    validation_failures: u64,
}

impl PathValidator8 {
    pub fn new8(current: PathEndpoint8, secret: &[u8]) -> Self {
        Self {
            secret: secret.to_vec(),
            counter: 0,
            current,
            current_rtt: None,
            previous: None,
            candidate: None,
            challenges: 0,
            migrations_completed: 0,
            validation_failures: 0,
        }
    }

    pub fn current_path8(&self) -> &PathEndpoint8 {
        &self.current
    }

    pub fn previous_path8(&self) -> Option<&PathEndpoint8> {
        self.previous.as_ref().map(|(endpoint, _)| endpoint)
    }

    pub fn candidate_path8(&self) -> Option<&PathEndpoint8> {
        self.candidate.as_ref().map(|c| &c.endpoint)
    }

    pub fn is_validating8(&self) -> bool {
        self.candidate.is_some()
    }

    pub fn challenge_token8(&self) -> Option<[u8; 8]> {
        self.candidate.as_ref().map(|c| c.token)
    }

    pub fn challenges8(&self) -> u64 {
        self.challenges
    }

    pub fn migrations_completed8(&self) -> u64 {
        self.migrations_completed
    }

    pub fn validation_failures8(&self) -> u64 {
        self.validation_failures
    }

    /// Smoothed RTT of the current path, when a sample
    /// has been observed.
    pub fn smoothed_rtt8(&self) -> Option<f64> {
        self.current_rtt
    }

    pub fn previous_rtt8(&self) -> Option<f64> {
        self.previous.as_ref().and_then(|(_, rtt)| *rtt)
    }

    /// Bytes received on the candidate path so far.
    pub fn received_on_candidate8(&self) -> usize {
        self.candidate.as_ref().map_or(0, |c| c.received)
    }

    /// Bytes sent on the candidate path before
    /// validation so far.
    pub fn sent_before_validation8(&self) -> usize {
        self.candidate.as_ref().map_or(0, |c| c.sent)
    }

    /// Bytes that may still be sent on the candidate
    /// path before validation: 3x received minus sent.
    pub fn amplification_budget8(&self) -> usize {
        match &self.candidate {
            Some(c) => c.received.saturating_mul(3).saturating_sub(c.sent),
            None => 0,
        }
    }

    fn make_token(&self, candidate: &PathEndpoint8) -> [u8; 8] {
        let mut input = Vec::with_capacity(self.secret.len() + 8 + 8 + candidate.address.len() + 2);
        input.extend_from_slice(&self.secret);
        input.extend_from_slice(&self.counter.to_be_bytes());
        input.extend_from_slice(&candidate.id.to_be_bytes());
        input.extend_from_slice(candidate.address.as_bytes());
        input.extend_from_slice(&candidate.port.to_be_bytes());
        let hash = sha256_8(&input);
        let mut token = [0u8; 8];
        token.copy_from_slice(&hash[..8]);
        token
    }

    fn ewma(previous: Option<f64>, sample: f64) -> f64 {
        match previous {
            None => sample,
            Some(old) => old * 0.875 + sample * 0.125,
        }
    }

    /// Feed an RTT sample for the current path.
    pub fn observe_rtt8(&mut self, rtt_ms: f64) -> Result<(), NetworkError> {
        if !rtt_ms.is_finite() || rtt_ms < 0.0 {
            return Err(transport_err(format!("RTT sample {rtt_ms} is invalid")));
        }
        self.current_rtt = Some(Self::ewma(self.current_rtt, rtt_ms));
        Ok(())
    }

    /// Start validating `candidate`: issue a challenge
    /// token with a deadline `timeout_ms` past `now_ms`
    /// and return the token to send. One migration runs
    /// at a time, and the candidate must differ from
    /// the current path.
    pub fn begin_migration8(
        &mut self,
        candidate: PathEndpoint8,
        now_ms: u64,
        timeout_ms: u64,
    ) -> Result<[u8; 8], NetworkError> {
        if self.candidate.is_some() {
            return Err(transport_err("a path validation is already in progress"));
        }
        if candidate.id == self.current.id {
            return Err(transport_err("candidate path is the current path"));
        }
        if candidate.address.is_empty() {
            return Err(transport_err("candidate path has an empty address"));
        }
        if candidate.port == 0 {
            return Err(transport_err("candidate path has port 0"));
        }
        let token = self.make_token(&candidate);
        self.counter += 1;
        self.challenges += 1;
        self.candidate = Some(CandidatePath8 {
            endpoint: candidate,
            token,
            deadline_ms: now_ms.saturating_add(timeout_ms),
            received: 0,
            sent: 0,
        });
        Ok(token)
    }

    /// Account bytes received on the candidate path
    /// (they grow the anti-amplification budget). With
    /// no candidate under validation the bytes belong
    /// to the current path and need no accounting.
    pub fn record_received8(&mut self, bytes: usize) {
        if let Some(candidate) = &mut self.candidate {
            candidate.received = candidate.received.saturating_add(bytes);
        }
    }

    /// Whether `bytes` may be sent on the candidate
    /// path now: before validation, sent plus `bytes`
    /// must stay within three times the bytes received
    /// on the candidate. With no candidate, sends go
    /// on the validated current path and always pass.
    pub fn can_send8(&self, bytes: usize) -> bool {
        match &self.candidate {
            Some(c) => {
                (c.sent as u128) + (bytes as u128) <= (c.received as u128) * 3
            }
            None => true,
        }
    }

    /// Account bytes sent on the candidate path,
    /// refusing sends past the anti-amplification cap.
    pub fn record_sent8(&mut self, bytes: usize) -> Result<(), NetworkError> {
        if !self.can_send8(bytes) {
            return Err(transport_err(format!(
                "sending {bytes} bytes would pass the anti-amplification cap ({} sent, {} received)",
                self.sent_before_validation8(),
                self.received_on_candidate8()
            )));
        }
        if let Some(candidate) = &mut self.candidate {
            candidate.sent = candidate.sent.saturating_add(bytes);
        }
        Ok(())
    }

    /// Handle a PATH_RESPONSE: the token must match
    /// the outstanding challenge and arrive by the
    /// deadline. A wrong token counts a failure and
    /// leaves the validation running (it may be stray
    /// or spoofed traffic); a late response fails the
    /// validation outright. On success the migration
    /// completes, the candidate becomes the current
    /// path with `rtt_ms` folded into its smoothed
    /// RTT, and the new current path is returned.
    pub fn receive_response8(
        &mut self,
        token: &[u8],
        now_ms: u64,
        rtt_ms: f64,
    ) -> Result<PathEndpoint8, NetworkError> {
        let Some(candidate) = &self.candidate else {
            return Err(transport_err("path response with no validation in progress"));
        };
        if now_ms > candidate.deadline_ms {
            self.candidate = None;
            self.validation_failures += 1;
            return Err(transport_err("path response arrived after the deadline"));
        }
        let mut diff: u32 = (token.len() as u32) ^ 8;
        for (i, byte) in candidate.token.iter().enumerate() {
            diff |= (*byte ^ token.get(i).copied().unwrap_or(0)) as u32;
        }
        if diff != 0 {
            self.validation_failures += 1;
            return Err(transport_err("path response token does not match the challenge"));
        }
        if !rtt_ms.is_finite() || rtt_ms < 0.0 {
            self.validation_failures += 1;
            return Err(transport_err(format!("RTT sample {rtt_ms} is invalid")));
        }
        let candidate = self.candidate.take().expect("checked above");
        let old_current = std::mem::replace(&mut self.current, candidate.endpoint);
        let old_rtt = std::mem::replace(
            &mut self.current_rtt,
            Some(Self::ewma(None, rtt_ms)),
        );
        self.previous = Some((old_current, old_rtt));
        self.migrations_completed += 1;
        Ok(self.current.clone())
    }

    /// Expire the outstanding validation when `now_ms`
    /// is past its deadline. Returns true when a
    /// validation expired (and counts a failure).
    pub fn expire8(&mut self, now_ms: u64) -> bool {
        match &self.candidate {
            Some(c) if now_ms > c.deadline_ms => {
                self.candidate = None;
                self.validation_failures += 1;
                true
            }
            _ => false,
        }
    }

    /// The preferred path: the validated path with the
    /// lower smoothed RTT when both the current and
    /// previous paths have one; the one with a known
    /// RTT when only one does; otherwise the current
    /// path. Ties stay on the current path.
    pub fn preferred_path8(&self) -> PathEndpoint8 {
        if let Some((previous, previous_rtt)) = &self.previous {
            match (self.current_rtt, *previous_rtt) {
                (Some(current), Some(old)) if old < current => return previous.clone(),
                (None, Some(_)) => return previous.clone(),
                _ => {}
            }
        }
        self.current.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    fn update(stream_id: u32, dependency: u32, weight: u32, exclusive: bool) -> PriorityUpdate8 {
        PriorityUpdate8 {
            stream_id,
            dependency,
            weight,
            exclusive,
        }
    }

    #[test]
    fn priority_frame_round_trips() {
        let frame = encode_priority_frame8(&update(5, 3, 16, true)).unwrap();
        assert_eq!(frame.len(), 14);
        assert_eq!(&frame[..5], &[0x00, 0x00, 0x05, 0x02, 0x00]);
        assert_eq!(&frame[5..9], &5u32.to_be_bytes());
        // Exclusive bit on top of the dependency, weight-1 last.
        assert_eq!(&frame[9..13], &(0x8000_0003u32).to_be_bytes());
        assert_eq!(frame[13], 15);
        assert_eq!(decode_priority_frame8(&frame).unwrap(), update(5, 3, 16, true));

        let frame = encode_priority_frame8(&update(1, 0, 256, false)).unwrap();
        assert_eq!(frame[13], 255);
        assert_eq!(decode_priority_frame8(&frame).unwrap(), update(1, 0, 256, false));
        let frame = encode_priority_frame8(&update(7, 0, 1, false)).unwrap();
        assert_eq!(frame[13], 0);
        assert_eq!(decode_priority_frame8(&frame).unwrap(), update(7, 0, 1, false));
    }

    #[test]
    fn priority_frame_refusals() {
        // Encode-side validation.
        assert!(encode_priority_frame8(&update(0, 0, 16, false)).is_err());
        assert!(encode_priority_frame8(&update(3, 3, 16, false)).is_err());
        assert!(encode_priority_frame8(&update(3, 0, 0, false)).is_err());
        assert!(encode_priority_frame8(&update(3, 0, 257, false)).is_err());
        assert!(encode_priority_frame8(&update(0x8000_0000, 0, 16, false)).is_err());

        let good = encode_priority_frame8(&update(5, 3, 16, false)).unwrap();
        // Truncated and overlong frames.
        assert!(decode_priority_frame8(&good[..13]).is_err());
        let mut long = good.clone();
        long.push(0);
        assert!(decode_priority_frame8(&long).is_err());
        // Wrong length field, type, and flags.
        let mut bad = good.clone();
        bad[2] = 4;
        assert!(decode_priority_frame8(&bad).is_err());
        let mut bad = good.clone();
        bad[3] = 0x01;
        assert!(decode_priority_frame8(&bad).is_err());
        let mut bad = good.clone();
        bad[4] = 0x01;
        assert!(decode_priority_frame8(&bad).is_err());
        // Stream 0 and the reserved bit.
        let mut bad = good.clone();
        bad[5..9].copy_from_slice(&0u32.to_be_bytes());
        assert!(decode_priority_frame8(&bad).is_err());
        let mut bad = good.clone();
        bad[5] |= 0x80;
        assert!(decode_priority_frame8(&bad).is_err());
        // Dependency equal to the stream.
        let mut bad = good.clone();
        bad[9..13].copy_from_slice(&5u32.to_be_bytes());
        assert!(decode_priority_frame8(&bad).is_err());
    }

    #[test]
    fn manager_placeholder_activation() {
        let mut manager = PriorityManager8::new();
        // A PRIORITY update on idle streams creates
        // placeholders for both the stream and its
        // dependency.
        manager.apply_update8(&update(5, 3, 16, false)).unwrap();
        assert!(manager.is_placeholder8(5));
        assert!(manager.is_placeholder8(3));
        assert_eq!(manager.parent8(5), Some(3));
        assert_eq!(manager.parent8(3), Some(0));
        // Placeholders carry no pending data.
        assert!(manager.set_pending8(5, 100).is_err());
        assert_eq!(manager.allocation8(100), Vec::<(u32, usize)>::new());
        // Activation makes them real streams.
        manager.activate_stream8(3).unwrap();
        manager.activate_stream8(5).unwrap();
        assert!(manager.is_active8(5));
        manager.set_pending8(3, 10).unwrap();
        manager.set_pending8(5, 1000).unwrap();
        // Stream 3 serves its 10 bytes first, stream 5
        // takes the remaining 90.
        assert_eq!(manager.allocation8(100), vec![(3, 10), (5, 90)]);
        // Activating an unknown stream creates it under
        // the root; stream 0 is refused.
        manager.activate_stream8(9).unwrap();
        assert_eq!(manager.parent8(9), Some(0));
        assert!(manager.activate_stream8(0).is_err());
    }

    #[test]
    fn manager_atomic_batch_rollback() {
        let mut manager = PriorityManager8::new();
        manager.activate_stream8(1).unwrap();
        manager.activate_stream8(3).unwrap();
        manager.apply_update8(&update(1, 0, 32, false)).unwrap();
        let generation = manager.generation8();
        let applied = manager.applied_updates8();
        // The second update reprioritizes 1 under its
        // own child 5 (created by the first update):
        // a cycle, so the whole batch rolls back.
        let batch = [update(5, 1, 16, false), update(1, 5, 16, false)];
        assert!(manager.apply_batch8(&batch).is_err());
        assert_eq!(manager.generation8(), generation);
        assert_eq!(manager.applied_updates8(), applied);
        assert!(!manager.contains8(5), "placeholder creation rolled back");
        assert_eq!(manager.weight8(1), Some(32));
        assert_eq!(manager.parent8(1), Some(0));
        // A clean batch lands as one generation.
        manager
            .apply_batch8(&[update(5, 1, 16, false), update(3, 0, 48, false)])
            .unwrap();
        assert_eq!(manager.generation8(), generation + 1);
        assert_eq!(manager.applied_updates8(), applied + 2);
        assert!(manager.is_placeholder8(5));
        assert_eq!(manager.weight8(3), Some(48));
        // An empty batch changes nothing.
        manager.apply_batch8(&[]).unwrap();
        assert_eq!(manager.generation8(), generation + 1);
    }

    #[test]
    fn manager_allocation_changes_after_reprioritization() {
        let mut manager = PriorityManager8::new();
        manager.activate_stream8(1).unwrap();
        manager.activate_stream8(3).unwrap();
        manager.set_pending8(1, 1000).unwrap();
        manager.set_pending8(3, 1000).unwrap();
        assert_eq!(manager.allocation8(100), vec![(1, 50), (3, 50)]);
        // Raising stream 1's weight to 48 against 16
        // shifts the split to 75/25.
        manager.apply_update8(&update(1, 0, 48, false)).unwrap();
        assert_eq!(manager.allocation8(100), vec![(1, 75), (3, 25)]);
        // Exclusive reprioritization: stream 3 becomes
        // the root's only child with stream 1 under it,
        // so stream 3's own data goes first.
        manager.apply_update8(&update(3, 0, 16, true)).unwrap();
        assert_eq!(manager.children8(0), vec![3]);
        assert_eq!(manager.parent8(1), Some(3));
        manager.set_pending8(3, 30).unwrap();
        assert_eq!(manager.allocation8(100), vec![(1, 70), (3, 30)]);
        // Closing stream 3 lifts stream 1 back to the
        // root.
        manager.close_stream8(3).unwrap();
        assert_eq!(manager.parent8(1), Some(0));
        assert!(!manager.contains8(3));
        assert!(manager.close_stream8(3).is_err());
    }

    #[test]
    fn http_priority_parse_and_canonical_encode() {
        assert_eq!(parse_http_priority8("").unwrap(), HttpPriority8::default());
        assert_eq!(
            parse_http_priority8("u=0").unwrap(),
            HttpPriority8::new(0, false)
        );
        assert_eq!(
            parse_http_priority8("i").unwrap(),
            HttpPriority8::new(3, true)
        );
        assert_eq!(
            parse_http_priority8("u=7, i=?1").unwrap(),
            HttpPriority8::new(7, true)
        );
        assert_eq!(
            parse_http_priority8("u=2, i=?0").unwrap(),
            HttpPriority8::new(2, false)
        );
        // Unknown parameters are ignored.
        assert_eq!(
            parse_http_priority8("u=1, foo=bar, x").unwrap(),
            HttpPriority8::new(1, false)
        );
        // Canonical encode round-trips.
        for priority in [
            HttpPriority8::default(),
            HttpPriority8::new(0, true),
            HttpPriority8::new(7, false),
            HttpPriority8::new(5, true),
        ] {
            let encoded = encode_http_priority8(&priority);
            assert_eq!(parse_http_priority8(&encoded).unwrap(), priority);
        }
        assert_eq!(HttpPriority8::default().encode8(), "u=3, i=?0");
        assert_eq!(HttpPriority8::new(1, true).encode8(), "u=1, i=?1");
    }

    #[test]
    fn http_priority_parse_refusals() {
        assert!(parse_http_priority8("u=8").is_err(), "urgency past 7");
        assert!(parse_http_priority8("u=abc").is_err());
        assert!(parse_http_priority8("u=").is_err());
        assert!(parse_http_priority8("u").is_err(), "u needs a value");
        assert!(parse_http_priority8("u=-1").is_err());
        assert!(parse_http_priority8("u=3.0").is_err());
        assert!(parse_http_priority8("i=?2").is_err());
        assert!(parse_http_priority8("i=1").is_err());
        assert!(parse_http_priority8("u=1, u=2").is_err(), "duplicate u");
        assert!(parse_http_priority8("i, i=?0").is_err(), "duplicate i");
        assert!(parse_http_priority8("=3").is_err());
        assert!(parse_http_priority8("U=3").is_err(), "keys are lowercase");
        assert!(parse_http_priority8("u=3,").is_err(), "trailing comma");
        assert!(parse_http_priority8("u =3").is_err(), "whitespace inside");
    }

    #[test]
    fn schedule_priority_bands_and_sharing() {
        let streams = vec![
            StreamDemand8::new(1, HttpPriority8::new(0, false), 100),
            StreamDemand8::new(2, HttpPriority8::new(0, true), 100),
            StreamDemand8::new(3, HttpPriority8::new(0, true), 300),
            StreamDemand8::new(4, HttpPriority8::new(1, false), 50),
        ];
        // Band 0: stream 1 (non-incremental) takes 100;
        // the remaining 150 splits 100:300 between the
        // incremental streams: floors 37 and 112 with
        // equal remainders, so the leftover byte goes
        // to the lower stream id.
        assert_eq!(
            schedule_priority8(&streams, 250),
            vec![(1, 100), (2, 38), (3, 112)]
        );
        // With budget to spare, band 1 is served and no
        // stream exceeds its pending bytes.
        assert_eq!(
            schedule_priority8(&streams, 1000),
            vec![(1, 100), (2, 100), (3, 300), (4, 50)]
        );
        // Non-incremental streams in a band are
        // sequential by stream id: stream 1 fills
        // before stream 4 (same band here) starts.
        let sequential = vec![
            StreamDemand8::new(4, HttpPriority8::new(2, false), 100),
            StreamDemand8::new(1, HttpPriority8::new(2, false), 100),
        ];
        assert_eq!(schedule_priority8(&sequential, 150), vec![(1, 100), (4, 50)]);
        // Zero budget and zero pending allocate nothing.
        assert!(schedule_priority8(&streams, 0).is_empty());
        let idle = vec![StreamDemand8::new(1, HttpPriority8::new(0, true), 0)];
        assert!(schedule_priority8(&idle, 100).is_empty());
        // The sum never exceeds the total.
        let alloc = schedule_priority8(&streams, 333);
        assert!(alloc.iter().map(|(_, n)| n).sum::<usize>() <= 333);
    }

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            hex(&sha256_8(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&sha256_8(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256_8(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // HMAC-SHA256 RFC 4231 test case 1.
        assert_eq!(
            hex(&hmac_sha256_8(&[0x0b; 20], b"Hi There")),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    #[test]
    fn hkdf_rfc5869_test_case_1() {
        let ikm = [0x0bu8; 22];
        let salt = unhex("000102030405060708090a0b0c");
        let info = unhex("f0f1f2f3f4f5f6f7f8f9");
        let prk = hkdf_extract8(Some(&salt), &ikm);
        assert_eq!(
            hex(&prk),
            "077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5"
        );
        let okm = hkdf_expand8(&prk, &info, 42).unwrap();
        assert_eq!(
            hex(&okm),
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
        );
        // A missing salt is zeros; oversized outputs and
        // short PRKs are refused.
        assert_eq!(hkdf_extract8(None, &ikm), hkdf_extract8(Some(&[0u8; 32]), &ikm));
        assert!(hkdf_expand8(&prk, &info, 255 * 32 + 1).is_err());
        assert!(hkdf_expand8(&[1u8; 16], &info, 32).is_err());
        assert!(hkdf_expand_label8(&prk, "x", &[0u8; 256], 32).is_err());
    }

    fn transcript(messages: &[&[u8]]) -> TranscriptHash8 {
        let mut hash = TranscriptHash8::new8();
        for message in messages {
            hash.update8(message);
        }
        hash
    }

    #[test]
    fn tls13_schedule_derives_distinct_secrets() {
        let hello = transcript(&[b"ClientHello", b"ServerHello"]);
        let mut schedule = Tls13KeySchedule8::new8(None);
        // Master before handshake is refused.
        assert!(schedule.derive_master8(&hello).is_err());
        let (client_hs, server_hs) = schedule.derive_handshake8(&[7u8; 32], &hello).unwrap();
        assert_ne!(client_hs, server_hs);
        assert_eq!(schedule.client_handshake_traffic_secret8(), Some(client_hs));
        assert_eq!(schedule.server_handshake_traffic_secret8(), Some(server_hs));
        // Each stage derives once.
        assert!(schedule.derive_handshake8(&[7u8; 32], &hello).is_err());

        let through_finished = transcript(&[b"ClientHello", b"ServerHello", b"Finished"]);
        let master = schedule.derive_master8(&through_finished).unwrap();
        assert_ne!(master.client_application, master.server_application);
        assert_ne!(master.exporter_master, master.resumption_master);
        assert_ne!(master.client_application, client_hs);
        assert_eq!(
            schedule.exporter_master_secret8(),
            Some(master.exporter_master)
        );
        assert!(schedule.derive_master8(&through_finished).is_err());

        // A different transcript changes the traffic
        // secrets.
        let other = transcript(&[b"ClientHello", b"ServerHello2"]);
        let mut schedule2 = Tls13KeySchedule8::new8(None);
        let (client2, _) = schedule2.derive_handshake8(&[7u8; 32], &other).unwrap();
        assert_ne!(client2, client_hs);
        // A different ECDHE secret changes them too.
        let mut schedule3 = Tls13KeySchedule8::new8(None);
        let (client3, _) = schedule3.derive_handshake8(&[8u8; 32], &hello).unwrap();
        assert_ne!(client3, client_hs);
        // A PSK changes the early secret.
        let with_psk = Tls13KeySchedule8::new8(Some(b"resumption-psk"));
        assert_ne!(with_psk.early_secret8(), schedule.early_secret8());
        // Transcript hashing is over the concatenation.
        assert_eq!(hello.digest8(), sha256_8(b"ClientHelloServerHello"));
    }

    #[test]
    fn tls13_finished_verify_accepts_and_rejects() {
        let hash = transcript(&[b"ClientHello", b"ServerHello", b"Cert", b"CertVerify"]);
        let secret = [42u8; 32];
        let verify_data = finished_verify_data8(&secret, &hash);
        assert!(verify_finished8(&secret, &hash, &verify_data));
        // One flipped byte is rejected.
        let mut tampered = verify_data;
        tampered[31] ^= 1;
        assert!(!verify_finished8(&secret, &hash, &tampered));
        // Wrong lengths are rejected.
        assert!(!verify_finished8(&secret, &hash, &verify_data[..31]));
        assert!(!verify_finished8(&secret, &hash, &[]));
        // A different secret or transcript is rejected.
        assert!(!verify_finished8(&[43u8; 32], &hash, &verify_data));
        let other = transcript(&[b"ClientHello", b"ServerHello"]);
        assert!(!verify_finished8(&secret, &other, &verify_data));
        // The Finished key is deterministic and distinct
        // from the traffic secret itself.
        assert_eq!(finished_key8(&secret), finished_key8(&secret));
        assert_ne!(finished_key8(&secret), secret);
    }

    #[test]
    fn range_parse_clamps_sorts_and_coalesces() {
        // Overlapping and adjacent ranges merge; the
        // end clamps to the resource.
        assert_eq!(
            parse_ranges8("bytes=8-20, 0-3, 4-7", 16),
            RangeSelection8::Ranges(vec![ByteRange8 { start: 0, end: 15 }])
        );
        assert_eq!(
            parse_ranges8("bytes=10-11, 0-3", 16),
            RangeSelection8::Ranges(vec![
                ByteRange8 { start: 0, end: 3 },
                ByteRange8 { start: 10, end: 11 },
            ])
        );
        // Open-ended and suffix ranges.
        assert_eq!(
            parse_ranges8("bytes=12-", 16),
            RangeSelection8::Ranges(vec![ByteRange8 { start: 12, end: 15 }])
        );
        assert_eq!(
            parse_ranges8("bytes=-4", 16),
            RangeSelection8::Ranges(vec![ByteRange8 { start: 12, end: 15 }])
        );
        // A suffix longer than the resource takes it all.
        assert_eq!(
            parse_ranges8("bytes=-100", 16),
            RangeSelection8::Ranges(vec![ByteRange8 { start: 0, end: 15 }])
        );
        // A satisfiable range beside an unsatisfiable
        // one keeps only the satisfiable one.
        assert_eq!(
            parse_ranges8("bytes=0-3, 100-200", 16),
            RangeSelection8::Ranges(vec![ByteRange8 { start: 0, end: 3 }])
        );
        // The unit is case-insensitive.
        assert_eq!(
            parse_ranges8("BYTES=0-0", 16),
            RangeSelection8::Ranges(vec![ByteRange8 { start: 0, end: 0 }])
        );
    }

    #[test]
    fn range_parse_ignored_and_unsatisfiable() {
        // Invalid syntax ignores the header.
        for header in [
            "bytes=abc",
            "bytes=5-3",
            "bytes=",
            "bytes=-",
            "bytes=-0",
            "bytes=0-3, nope",
            "items=0-3",
            "bytes0-3",
            "bytes=0-3,",
            "bytes=1-2-3",
        ] {
            assert_eq!(parse_ranges8(header, 16), RangeSelection8::Ignored, "{header}");
        }
        // Valid but entirely past the resource.
        assert_eq!(parse_ranges8("bytes=16-", 16), RangeSelection8::Unsatisfiable);
        assert_eq!(
            parse_ranges8("bytes=100-200", 16),
            RangeSelection8::Unsatisfiable
        );
        // An empty resource is unsatisfiable for every
        // valid range.
        assert_eq!(parse_ranges8("bytes=0-", 0), RangeSelection8::Unsatisfiable);
        assert_eq!(parse_ranges8("bytes=-1", 0), RangeSelection8::Unsatisfiable);
        // Invalid syntax on an empty resource is still
        // ignored, not unsatisfiable.
        assert_eq!(parse_ranges8("bytes=abc", 0), RangeSelection8::Ignored);
    }

    #[test]
    fn range_response_single_full_and_ignored() {
        let resource = b"0123456789ABCDEF";
        // No Range header: full 200.
        let response =
            build_range_response8(resource, "text/plain", None, None, None, None, "B").unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, resource);
        assert_eq!(response.header8("Content-Length"), Some("16"));
        assert_eq!(response.header8("Accept-Ranges"), Some("bytes"));
        assert!(response.ranges.is_empty());
        // Single range: 206 with Content-Range.
        let response = build_range_response8(
            resource,
            "text/plain",
            Some("bytes=4-7"),
            None,
            None,
            None,
            "B",
        )
        .unwrap();
        assert_eq!(response.status, 206);
        assert_eq!(response.body, b"4567");
        assert_eq!(response.header8("Content-Range"), Some("bytes 4-7/16"));
        assert_eq!(response.header8("Content-Type"), Some("text/plain"));
        assert_eq!(response.header8("Content-Length"), Some("4"));
        assert_eq!(response.ranges, vec![ByteRange8 { start: 4, end: 7 }]);
        // An invalid Range header is ignored: full 200.
        let response = build_range_response8(
            resource,
            "text/plain",
            Some("bytes=nope"),
            None,
            None,
            None,
            "B",
        )
        .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, resource);
        // Ranges that coalesce into one answer in
        // single-range form.
        let response = build_range_response8(
            resource,
            "text/plain",
            Some("bytes=0-3, 4-7"),
            None,
            None,
            None,
            "B",
        )
        .unwrap();
        assert_eq!(response.status, 206);
        assert_eq!(response.body, b"01234567");
        assert_eq!(response.header8("Content-Range"), Some("bytes 0-7/16"));
    }

    #[test]
    fn range_response_multipart_structure() {
        let resource = b"0123456789ABCDEF";
        let response = build_range_response8(
            resource,
            "text/plain",
            Some("bytes=0-3, 8-11"),
            None,
            None,
            None,
            "AaB03x",
        )
        .unwrap();
        assert_eq!(response.status, 206);
        assert_eq!(
            response.header8("Content-Type"),
            Some("multipart/byteranges; boundary=AaB03x")
        );
        assert_eq!(
            response.header8("Content-Length"),
            Some(response.body.len().to_string().as_str())
        );
        assert_eq!(
            response.ranges,
            vec![
                ByteRange8 { start: 0, end: 3 },
                ByteRange8 { start: 8, end: 11 },
            ]
        );
        let text = String::from_utf8(response.body.clone()).unwrap();
        let expected = "--AaB03x\r\n\
            Content-Type: text/plain\r\n\
            Content-Range: bytes 0-3/16\r\n\
            \r\n\
            0123\r\n\
            --AaB03x\r\n\
            Content-Type: text/plain\r\n\
            Content-Range: bytes 8-11/16\r\n\
            \r\n\
            89AB\r\n\
            --AaB03x--\r\n";
        assert_eq!(text, expected);
        // An invalid boundary is refused for multipart.
        assert!(build_range_response8(
            resource,
            "text/plain",
            Some("bytes=0-3, 8-11"),
            None,
            None,
            None,
            "bad*boundary",
        )
        .is_err());
        assert!(build_range_response8(
            resource,
            "text/plain",
            Some("bytes=0-3, 8-11"),
            None,
            None,
            None,
            "",
        )
        .is_err());
        // A boundary occurring in the selected bytes is
        // refused.
        let tricky = b"xx--AaB03xyy0123456789";
        assert!(build_range_response8(
            tricky,
            "text/plain",
            Some("bytes=0-9, 12-15"),
            None,
            None,
            None,
            "AaB03x",
        )
        .is_err());
    }

    #[test]
    fn range_response_416_and_if_range() {
        let resource = b"0123456789ABCDEF";
        // Unsatisfiable: 416 with bytes */len.
        let response = build_range_response8(
            resource,
            "text/plain",
            Some("bytes=100-200"),
            None,
            None,
            None,
            "B",
        )
        .unwrap();
        assert_eq!(response.status, 416);
        assert_eq!(response.header8("Content-Range"), Some("bytes */16"));
        assert_eq!(response.header8("Content-Length"), Some("0"));
        assert!(response.body.is_empty());
        // If-Range with a matching strong ETag honors
        // the range; a mismatch serves the full body.
        let ranged = |if_range: Option<&str>, etag: Option<&str>, modified: Option<&str>| {
            build_range_response8(
                resource,
                "text/plain",
                Some("bytes=0-3"),
                if_range,
                etag,
                modified,
                "B",
            )
            .unwrap()
            .status
        };
        assert_eq!(ranged(Some("\"abc\""), Some("\"abc\""), None), 206);
        assert_eq!(ranged(Some("\"xyz\""), Some("\"abc\""), None), 200);
        // A weak ETag never strong-matches.
        assert_eq!(ranged(Some("W/\"abc\""), Some("\"abc\""), None), 200);
        assert_eq!(ranged(Some("\"abc\""), Some("W/\"abc\""), None), 200);
        // No current ETag: an ETag If-Range cannot match.
        assert_eq!(ranged(Some("\"abc\""), None, None), 200);
        // Date If-Range compares against Last-Modified.
        let date = "Wed, 21 Oct 2015 07:28:00 GMT";
        assert_eq!(ranged(Some(date), None, Some(date)), 206);
        assert_eq!(
            ranged(Some("Tue, 20 Oct 2015 07:28:00 GMT"), None, Some(date)),
            200
        );
        assert_eq!(ranged(Some(date), None, None), 200);
    }

    fn endpoint(id: u64, address: &str) -> PathEndpoint8 {
        PathEndpoint8::new(id, address, 443)
    }

    #[test]
    fn path_validation_success_and_preferred_path() {
        let mut validator = PathValidator8::new8(endpoint(1, "192.0.2.1"), b"secret");
        validator.observe_rtt8(50.0).unwrap();
        let token = validator
            .begin_migration8(endpoint(2, "198.51.100.2"), 1000, 500)
            .unwrap();
        assert_eq!(token.len(), 8);
        assert!(validator.is_validating8());
        // Tokens are deterministic for the same inputs.
        let mut twin = PathValidator8::new8(endpoint(1, "192.0.2.1"), b"secret");
        let twin_token = twin
            .begin_migration8(endpoint(2, "198.51.100.2"), 1000, 500)
            .unwrap();
        assert_eq!(token, twin_token);
        // A second concurrent migration is refused.
        assert!(validator
            .begin_migration8(endpoint(3, "203.0.113.3"), 1000, 500)
            .is_err());
        validator.record_received8(100);
        validator.record_sent8(16).unwrap();
        let new_current = validator.receive_response8(&token, 1100, 20.0).unwrap();
        assert_eq!(new_current.id, 2);
        assert_eq!(validator.current_path8().id, 2);
        assert_eq!(validator.previous_path8().map(|p| p.id), Some(1));
        assert_eq!(validator.migrations_completed8(), 1);
        assert!(!validator.is_validating8());
        // The new path is faster (20 < 50), so it is
        // preferred.
        assert_eq!(validator.smoothed_rtt8(), Some(20.0));
        assert_eq!(validator.preferred_path8().id, 2);
        // RTT EWMA: 7/8 * 20 + 1/8 * 100 = 30.
        validator.observe_rtt8(100.0).unwrap();
        assert_eq!(validator.smoothed_rtt8(), Some(30.0));
        // Migrating to a slower path makes the previous
        // path preferred.
        let token = validator
            .begin_migration8(endpoint(3, "203.0.113.3"), 2000, 500)
            .unwrap();
        validator.record_received8(100);
        validator.receive_response8(&token, 2100, 90.0).unwrap();
        assert_eq!(validator.current_path8().id, 3);
        assert_eq!(validator.previous_rtt8(), Some(30.0));
        assert_eq!(validator.preferred_path8().id, 2);
        // Migrating to the current path is refused.
        assert!(validator
            .begin_migration8(endpoint(3, "203.0.113.3"), 3000, 500)
            .is_err());
    }

    #[test]
    fn path_anti_amplification_cap() {
        let mut validator = PathValidator8::new8(endpoint(1, "192.0.2.1"), b"secret");
        // On the validated current path sends are free.
        assert!(validator.can_send8(1_000_000));
        validator
            .begin_migration8(endpoint(2, "198.51.100.2"), 0, 1000)
            .unwrap();
        // Nothing received yet: nothing may be sent.
        assert!(!validator.can_send8(1));
        assert!(validator.record_sent8(1).is_err());
        validator.record_received8(10);
        assert_eq!(validator.amplification_budget8(), 30);
        assert!(validator.can_send8(30));
        assert!(!validator.can_send8(31));
        validator.record_sent8(30).unwrap();
        assert_eq!(validator.sent_before_validation8(), 30);
        assert_eq!(validator.amplification_budget8(), 0);
        assert!(validator.record_sent8(1).is_err());
        // More received bytes grow the budget.
        validator.record_received8(10);
        assert_eq!(validator.amplification_budget8(), 30);
        assert!(validator.can_send8(30));
        // After validation the cap is gone.
        let token = validator.challenge_token8().unwrap();
        validator.receive_response8(&token, 100, 10.0).unwrap();
        assert!(validator.can_send8(1_000_000));
        validator.record_sent8(1_000_000).unwrap();
    }

    #[test]
    fn path_validation_timeout_and_bad_token() {
        let mut validator = PathValidator8::new8(endpoint(1, "192.0.2.1"), b"secret");
        let token = validator
            .begin_migration8(endpoint(2, "198.51.100.2"), 0, 100)
            .unwrap();
        // A wrong token fails but the validation keeps
        // running.
        let mut wrong = token;
        wrong[0] ^= 1;
        assert!(validator.receive_response8(&wrong, 50, 10.0).is_err());
        assert_eq!(validator.validation_failures8(), 1);
        assert!(validator.is_validating8());
        assert!(validator.receive_response8(&token[..7], 50, 10.0).is_err());
        assert_eq!(validator.validation_failures8(), 2);
        // Expiry at the deadline boundary: at 100 the
        // validation is still live, past it it expires.
        assert!(!validator.expire8(100));
        assert!(validator.expire8(101));
        assert!(!validator.is_validating8());
        assert_eq!(validator.validation_failures8(), 3);
        // A response with no validation running fails.
        assert!(validator.receive_response8(&token, 102, 10.0).is_err());
        // A late response fails the validation outright,
        // and the next challenge token differs (the
        // counter moved).
        let token2 = validator
            .begin_migration8(endpoint(2, "198.51.100.2"), 200, 100)
            .unwrap();
        assert_ne!(token2, token);
        assert!(validator.receive_response8(&token2, 301, 10.0).is_err());
        assert!(!validator.is_validating8());
        assert_eq!(validator.current_path8().id, 1, "no migration happened");
        assert_eq!(validator.migrations_completed8(), 0);
        // An invalid RTT sample fails without completing.
        let token3 = validator
            .begin_migration8(endpoint(2, "198.51.100.2"), 400, 100)
            .unwrap();
        assert!(validator.receive_response8(&token3, 450, -1.0).is_err());
        assert!(validator.is_validating8());
        assert!(validator.receive_response8(&token3, 460, 12.0).is_ok());
        assert_eq!(validator.current_path8().id, 2);
    }
}
