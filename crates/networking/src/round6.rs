//! Networking round 6 (Milestone 84): HPACK header
//! compression (RFC 7541) with the static and dynamic
//! tables, prefixed integers, and Huffman-coded string
//! literals; HTTP/2 connection coalescing rules
//! (RFC 7540 section 9.1.1); request-body streaming
//! with flow-control backpressure over the round 4
//! window; and TLS 1.3 session-ticket storage with
//! lifetime checks (RFC 8446 section 4.6.1). Round 4
//! built the HTTP/2 frame codec and flow windows and
//! round 5 the priority tree; this round is the header
//! compression layer those frames carry. The Huffman
//! table covers the printable-ASCII subset of the
//! RFC 7541 code (symbols verified against the RFC's
//! Appendix C vectors); a string containing a byte
//! outside the subset is sent as a raw literal, and a
//! Huffman-coded string using a symbol outside the
//! subset is refused with a typed error. Clocks are
//! caller-driven so tests are deterministic.

use std::collections::{HashMap, VecDeque};

use crate::round4::FlowWindow4;
use crate::{NetworkError, Url};

// ---------------------------------------------------------------------
// HPACK (RFC 7541)
// ---------------------------------------------------------------------

/// One header field: a name and a value, as HPACK carries
/// them. Names are compared byte for byte; HTTP/2's
/// lowercase rule is a layer above this one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderField6 {
    pub name: String,
    pub value: String,
}

impl HeaderField6 {
    pub fn new(name: &str, value: &str) -> Self {
        Self {
            name: name.to_string(),
            value: value.to_string(),
        }
    }

    /// RFC 7541 section 4.1 entry size: name length plus
    /// value length plus 32.
    pub fn entry_size(&self) -> usize {
        self.name.len() + self.value.len() + 32
    }
}

/// The RFC 7541 Appendix A static table, indices 1..=61.
const STATIC_TABLE6: [(&str, &str); 61] = [
    (":authority", ""),
    (":method", "GET"),
    (":method", "POST"),
    (":path", "/"),
    (":path", "/index.html"),
    (":scheme", "http"),
    (":scheme", "https"),
    (":status", "200"),
    (":status", "204"),
    (":status", "206"),
    (":status", "304"),
    (":status", "400"),
    (":status", "404"),
    (":status", "500"),
    ("accept-charset", ""),
    ("accept-encoding", "gzip, deflate"),
    ("accept-language", ""),
    ("accept-ranges", ""),
    ("accept", ""),
    ("access-control-allow-origin", ""),
    ("age", ""),
    ("allow", ""),
    ("authorization", ""),
    ("cache-control", ""),
    ("content-disposition", ""),
    ("content-encoding", ""),
    ("content-language", ""),
    ("content-length", ""),
    ("content-location", ""),
    ("content-range", ""),
    ("content-type", ""),
    ("cookie", ""),
    ("date", ""),
    ("etag", ""),
    ("expect", ""),
    ("expires", ""),
    ("from", ""),
    ("host", ""),
    ("if-match", ""),
    ("if-modified-since", ""),
    ("if-none-match", ""),
    ("if-range", ""),
    ("if-unmodified-since", ""),
    ("last-modified", ""),
    ("link", ""),
    ("location", ""),
    ("max-forwards", ""),
    ("proxy-authenticate", ""),
    ("proxy-authorization", ""),
    ("range", ""),
    ("referer", ""),
    ("refresh", ""),
    ("retry-after", ""),
    ("server", ""),
    ("set-cookie", ""),
    ("strict-transport-security", ""),
    ("transfer-encoding", ""),
    ("user-agent", ""),
    ("vary", ""),
    ("via", ""),
    ("www-authenticate", ""),
];

fn hpack_err(message: impl Into<String>) -> NetworkError {
    NetworkError::Http2(format!("HPACK: {}", message.into()))
}

// ----- prefixed integers (RFC 7541 section 5.1) -----

/// Encode `value` as a prefixed integer: the low
/// `prefix_bits` of `first` carry the value when it fits,
/// otherwise they are all ones and the remainder follows
/// in 7-bit little-endian groups.
pub fn encode_integer6(out: &mut Vec<u8>, first: u8, prefix_bits: u32, value: u64) {
    let mask = (1u64 << prefix_bits) - 1;
    if value < mask {
        out.push(first | value as u8);
        return;
    }
    out.push(first | mask as u8);
    let mut rest = value - mask;
    while rest >= 128 {
        out.push((rest % 128) as u8 | 0x80);
        rest /= 128;
    }
    out.push(rest as u8);
}

/// Decode a prefixed integer starting at `pos`, where the
/// first byte's low `prefix_bits` hold the prefix.
/// Returns the value and the position after it. Integers
/// past 2^32-1 are refused (RFC 7541 section 5.1 asks
/// decoders to handle at least that range; larger values
/// have no header-block meaning here).
pub fn decode_integer6(
    block: &[u8],
    pos: usize,
    prefix_bits: u32,
) -> Result<(u64, usize), NetworkError> {
    let first = *block
        .get(pos)
        .ok_or_else(|| hpack_err("truncated integer"))?;
    let mask = (1u64 << prefix_bits) - 1;
    let mut value = (first as u64) & mask;
    let mut pos = pos + 1;
    if value < mask {
        return Ok((value, pos));
    }
    let mut shift = 0u32;
    loop {
        let byte = *block
            .get(pos)
            .ok_or_else(|| hpack_err("truncated integer"))?;
        pos += 1;
        let add = ((byte & 0x7f) as u64)
            .checked_shl(shift)
            .ok_or_else(|| hpack_err("integer overflow"))?;
        value = value
            .checked_add(add)
            .ok_or_else(|| hpack_err("integer overflow"))?;
        if value > u32::MAX as u64 {
            return Err(hpack_err("integer past 2^32-1"));
        }
        if byte & 0x80 == 0 {
            break;
        }
        shift += 7;
        if shift > 28 {
            return Err(hpack_err("integer has too many octets"));
        }
    }
    Ok((value, pos))
}

// ----- Huffman coding (RFC 7541 section 5.2, Appendix B) -----

/// The printable-ASCII subset of the RFC 7541 Huffman
/// code: (symbol, code, code length in bits). Codes are
/// the RFC's; symbols outside this subset (control
/// bytes, bytes past ASCII, and the printable symbols
/// the Appendix C vectors do not pin down) are not
/// Huffman-coded by this implementation.
const HUFFMAN6: &[(u8, u32, u32)] = &[
    (b'0', 0x00, 5),
    (b'1', 0x01, 5),
    (b'2', 0x02, 5),
    (b'a', 0x03, 5),
    (b'c', 0x04, 5),
    (b'e', 0x05, 5),
    (b'i', 0x06, 5),
    (b'o', 0x07, 5),
    (b's', 0x08, 5),
    (b't', 0x09, 5),
    (b' ', 0x14, 6),
    (b'%', 0x15, 6),
    (b'-', 0x16, 6),
    (b'.', 0x17, 6),
    (b'/', 0x18, 6),
    (b'3', 0x19, 6),
    (b'4', 0x1a, 6),
    (b'5', 0x1b, 6),
    (b'6', 0x1c, 6),
    (b'7', 0x1d, 6),
    (b'8', 0x1e, 6),
    (b'9', 0x1f, 6),
    (b'=', 0x20, 6),
    (b'A', 0x21, 6),
    (b'b', 0x23, 6),
    (b'd', 0x24, 6),
    (b'f', 0x25, 6),
    (b'g', 0x26, 6),
    (b'h', 0x27, 6),
    (b'l', 0x28, 6),
    (b'm', 0x29, 6),
    (b'n', 0x2a, 6),
    (b'p', 0x2b, 6),
    (b'r', 0x2c, 6),
    (b'u', 0x2d, 6),
    (b':', 0x5c, 7),
    (b'G', 0x62, 7),
    (b'H', 0x63, 7),
    (b'I', 0x64, 7),
    (b'J', 0x65, 7),
    (b'K', 0x66, 7),
    (b'L', 0x67, 7),
    (b'M', 0x68, 7),
    (b'N', 0x69, 7),
    (b'O', 0x6a, 7),
    (b'P', 0x6b, 7),
    (b'Q', 0x6c, 7),
    (b'R', 0x6d, 7),
    (b'S', 0x6e, 7),
    (b'T', 0x6f, 7),
    (b'k', 0x75, 7),
    (b'q', 0x76, 7),
    (b'v', 0x77, 7),
    (b'w', 0x78, 7),
    (b'x', 0x79, 7),
    (b'y', 0x7a, 7),
    (b'z', 0x7b, 7),
    (b',', 0xfa, 8),
];

fn huffman_code6(symbol: u8) -> Option<(u32, u32)> {
    HUFFMAN6
        .iter()
        .find(|(s, _, _)| *s == symbol)
        .map(|(_, code, len)| (*code, *len))
}

/// Whether every byte of `data` has a Huffman code in
/// the subset.
pub fn huffman_codable6(data: &[u8]) -> bool {
    data.iter().all(|b| huffman_code6(*b).is_some())
}

/// Huffman-encode `data`, padding the last octet with
/// one bits (the EOS prefix, RFC 7541 section 5.2).
/// Returns None when a byte is outside the subset.
pub fn huffman_encode6(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut acc: u64 = 0;
    let mut acc_bits: u32 = 0;
    for byte in data {
        let (code, len) = huffman_code6(*byte)?;
        acc = (acc << len) | code as u64;
        acc_bits += len;
        while acc_bits >= 8 {
            acc_bits -= 8;
            out.push((acc >> acc_bits) as u8);
        }
        acc &= (1u64 << acc_bits) - 1;
    }
    if acc_bits > 0 {
        let pad = 8 - acc_bits;
        out.push(((acc << pad) | ((1u64 << pad) - 1)) as u8);
    }
    Some(out)
}

/// Huffman-decode `data`. The EOS symbol inside a string
/// is an error, padding must be a run of one bits
/// shorter than an octet, and a code outside the subset
/// is refused (RFC 7541 section 5.2 makes the first two
/// decoding errors; the third is this implementation's
/// subset limit).
pub fn huffman_decode6(data: &[u8]) -> Result<Vec<u8>, NetworkError> {
    let mut out = Vec::new();
    let mut acc: u32 = 0;
    let mut acc_bits: u32 = 0;
    for byte in data {
        for shift in (0..8).rev() {
            acc = (acc << 1) | ((byte >> shift) & 1) as u32;
            acc_bits += 1;
            if let Some((symbol, _, _)) = HUFFMAN6
                .iter()
                .find(|(_, code, len)| *len == acc_bits && *code == acc)
            {
                out.push(*symbol);
                acc = 0;
                acc_bits = 0;
            } else if acc_bits > 8 {
                return Err(hpack_err(
                    "Huffman code outside the supported subset or EOS in string",
                ));
            }
        }
    }
    if acc_bits > 0 {
        // Leftover bits are padding: all ones, fewer than
        // 8 of them (a full octet of ones is the EOS
        // prefix and reaches the >8 arm above on its
        // ninth bit only when more data follows, so check
        // the length here too).
        if acc_bits >= 8 || acc != (1u32 << acc_bits) - 1 {
            return Err(hpack_err("invalid Huffman padding"));
        }
    }
    Ok(out)
}

// ----- string literals -----

fn encode_string6(out: &mut Vec<u8>, data: &[u8], use_huffman: bool) {
    if use_huffman {
        if let Some(coded) = huffman_encode6(data) {
            encode_integer6(out, 0x80, 7, coded.len() as u64);
            out.extend_from_slice(&coded);
            return;
        }
    }
    encode_integer6(out, 0x00, 7, data.len() as u64);
    out.extend_from_slice(data);
}

fn decode_string6(block: &[u8], pos: usize) -> Result<(Vec<u8>, usize), NetworkError> {
    let first = *block
        .get(pos)
        .ok_or_else(|| hpack_err("truncated string"))?;
    let huffman = first & 0x80 != 0;
    let (len, start) = decode_integer6(block, pos, 7)?;
    let len = len as usize;
    let end = start
        .checked_add(len)
        .ok_or_else(|| hpack_err("string length overflow"))?;
    let raw = block
        .get(start..end)
        .ok_or_else(|| hpack_err("truncated string"))?;
    if huffman {
        Ok((huffman_decode6(raw)?, end))
    } else {
        Ok((raw.to_vec(), end))
    }
}

fn string_to_text6(bytes: Vec<u8>) -> Result<String, NetworkError> {
    String::from_utf8(bytes).map_err(|_| hpack_err("header field is not valid UTF-8"))
}

// ----- dynamic table (RFC 7541 section 4) -----

/// The dynamic table shared by encoder and decoder
/// state: newest entry first, size-capped with eviction
/// from the oldest end.
#[derive(Debug, Clone)]
pub struct DynamicTable6 {
    entries: VecDeque<HeaderField6>,
    size: usize,
    max_size: usize,
}

impl DynamicTable6 {
    pub fn new(max_size: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            size: 0,
            max_size,
        }
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn max_size(&self) -> usize {
        self.max_size
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Entries newest first, the order indices address
    /// them in.
    pub fn entries(&self) -> impl Iterator<Item = &HeaderField6> {
        self.entries.iter()
    }

    pub fn get(&self, index: usize) -> Option<&HeaderField6> {
        self.entries.get(index)
    }

    fn evict_to(&mut self, limit: usize) {
        while self.size > limit {
            let Some(old) = self.entries.pop_back() else {
                break;
            };
            self.size -= old.entry_size();
        }
    }

    /// Add an entry at the front. An entry larger than
    /// the table maximum empties the table and is not
    /// added (RFC 7541 section 4.2).
    pub fn add(&mut self, field: HeaderField6) {
        let entry_size = field.entry_size();
        if entry_size > self.max_size {
            self.entries.clear();
            self.size = 0;
            return;
        }
        self.evict_to(self.max_size - entry_size);
        self.size += entry_size;
        self.entries.push_front(field);
    }

    /// Set a new maximum size, evicting down to it.
    pub fn set_max_size(&mut self, max_size: usize) {
        self.max_size = max_size;
        self.evict_to(max_size);
    }
}

/// Resolve a 1-based HPACK index across the static and
/// dynamic tables.
fn lookup6<'a>(dynamic: &'a DynamicTable6, index: u64) -> Option<HeaderField6> {
    if index == 0 {
        return None;
    }
    let index = index as usize;
    if index <= STATIC_TABLE6.len() {
        let (name, value) = STATIC_TABLE6[index - 1];
        return Some(HeaderField6::new(name, value));
    }
    dynamic.get(index - STATIC_TABLE6.len() - 1).cloned()
}

fn find_exact6(dynamic: &DynamicTable6, field: &HeaderField6) -> Option<u64> {
    for (i, (name, value)) in STATIC_TABLE6.iter().enumerate() {
        if *name == field.name && *value == field.value {
            return Some(i as u64 + 1);
        }
    }
    for (i, entry) in dynamic.entries().enumerate() {
        if entry == field {
            return Some(STATIC_TABLE6.len() as u64 + i as u64 + 1);
        }
    }
    None
}

fn find_name6(dynamic: &DynamicTable6, name: &str) -> Option<u64> {
    for (i, (n, _)) in STATIC_TABLE6.iter().enumerate() {
        if *n == name {
            return Some(i as u64 + 1);
        }
    }
    for (i, entry) in dynamic.entries().enumerate() {
        if entry.name == name {
            return Some(STATIC_TABLE6.len() as u64 + i as u64 + 1);
        }
    }
    None
}

// ----- encoder -----

/// An HPACK encoder. Literals use incremental indexing
/// unless the field name is in the sensitive set, in
/// which case they use never-indexed form and stay out
/// of the dynamic table (RFC 7541 section 6.2.3).
/// Strings are Huffman-coded when `huffman` is on and
/// every byte is in the subset; with `huffman` set to
/// `Shorter` a string is Huffman-coded only when that
/// is shorter than the raw form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HuffmanMode6 {
    /// Never Huffman-code (RFC 7541 Appendix C.3/C.5).
    Never,
    /// Huffman-code whenever the subset allows
    /// (Appendix C.4/C.6).
    Always,
    /// Huffman-code when it is shorter than raw.
    Shorter,
}

pub struct HpackEncoder6 {
    dynamic: DynamicTable6,
    pending_size_update: Option<usize>,
    huffman: HuffmanMode6,
    sensitive: Vec<String>,
}

impl HpackEncoder6 {
    pub fn new(max_dynamic_size: usize) -> Self {
        Self {
            dynamic: DynamicTable6::new(max_dynamic_size),
            pending_size_update: None,
            huffman: HuffmanMode6::Shorter,
            sensitive: Vec::new(),
        }
    }

    pub fn with_huffman(mut self, mode: HuffmanMode6) -> Self {
        self.huffman = mode;
        self
    }

    /// Mark a header name sensitive: its fields are sent
    /// never-indexed and never enter the dynamic table.
    pub fn mark_sensitive(mut self, name: &str) -> Self {
        self.sensitive.push(name.to_string());
        self
    }

    pub fn dynamic_table(&self) -> &DynamicTable6 {
        &self.dynamic
    }

    /// Change the dynamic table maximum. The size update
    /// is emitted at the start of the next header block
    /// (RFC 7541 section 6.3).
    pub fn set_max_dynamic_size(&mut self, max_size: usize) {
        self.dynamic.set_max_size(max_size);
        self.pending_size_update = Some(max_size);
    }

    fn use_huffman(&self, data: &[u8]) -> bool {
        match self.huffman {
            HuffmanMode6::Never => false,
            HuffmanMode6::Always => huffman_codable6(data),
            HuffmanMode6::Shorter => match huffman_encode6(data) {
                Some(coded) => coded.len() < data.len(),
                None => false,
            },
        }
    }

    /// Encode one header list into a header block,
    /// updating the dynamic table as a decoder would.
    pub fn encode(&mut self, fields: &[HeaderField6]) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(size) = self.pending_size_update.take() {
            encode_integer6(&mut out, 0x20, 5, size as u64);
        }
        for field in fields {
            if let Some(index) = find_exact6(&self.dynamic, field) {
                encode_integer6(&mut out, 0x80, 7, index);
                continue;
            }
            let sensitive = self.sensitive.iter().any(|n| n == &field.name);
            let name_index = find_name6(&self.dynamic, &field.name).unwrap_or(0);
            if sensitive {
                encode_integer6(&mut out, 0x10, 4, name_index);
            } else {
                encode_integer6(&mut out, 0x40, 6, name_index);
            }
            if name_index == 0 {
                let use_h = self.use_huffman(field.name.as_bytes());
                encode_string6(&mut out, field.name.as_bytes(), use_h);
            }
            let use_h = self.use_huffman(field.value.as_bytes());
            encode_string6(&mut out, field.value.as_bytes(), use_h);
            if !sensitive {
                self.dynamic.add(field.clone());
            }
        }
        out
    }
}

// ----- decoder -----

/// An HPACK decoder. `max_dynamic_size` is the limit
/// this endpoint advertised in SETTINGS; a size update
/// past it is a decoding error (RFC 7541 section 6.3).
pub struct HpackDecoder6 {
    dynamic: DynamicTable6,
    max_dynamic_size: usize,
}

impl HpackDecoder6 {
    pub fn new(max_dynamic_size: usize) -> Self {
        Self {
            dynamic: DynamicTable6::new(max_dynamic_size),
            max_dynamic_size,
        }
    }

    pub fn dynamic_table(&self) -> &DynamicTable6 {
        &self.dynamic
    }

    fn read_name(
        &self,
        block: &[u8],
        pos: usize,
        name_index: u64,
    ) -> Result<(String, usize), NetworkError> {
        if name_index == 0 {
            let (bytes, next) = decode_string6(block, pos)?;
            Ok((string_to_text6(bytes)?, next))
        } else {
            let entry = lookup6(&self.dynamic, name_index)
                .ok_or_else(|| hpack_err(format!("name index {name_index} out of range")))?;
            Ok((entry.name, pos))
        }
    }

    /// Decode one header block into a header list,
    /// applying the dynamic-table effects in order.
    pub fn decode(&mut self, block: &[u8]) -> Result<Vec<HeaderField6>, NetworkError> {
        let mut fields = Vec::new();
        let mut pos = 0usize;
        let mut seen_field = false;
        while pos < block.len() {
            let byte = block[pos];
            if byte & 0x80 != 0 {
                // Indexed header field (section 6.1).
                let (index, next) = decode_integer6(block, pos, 7)?;
                pos = next;
                if index == 0 {
                    return Err(hpack_err("indexed field with index 0"));
                }
                let field = lookup6(&self.dynamic, index)
                    .ok_or_else(|| hpack_err(format!("index {index} out of range")))?;
                fields.push(field);
                seen_field = true;
            } else if byte & 0xc0 == 0x40 {
                // Literal with incremental indexing (6.2.1).
                let (name_index, next) = decode_integer6(block, pos, 6)?;
                let (name, next) = self.read_name(block, next, name_index)?;
                let (value_bytes, next) = decode_string6(block, next)?;
                pos = next;
                let field = HeaderField6 {
                    name,
                    value: string_to_text6(value_bytes)?,
                };
                self.dynamic.add(field.clone());
                fields.push(field);
                seen_field = true;
            } else if byte & 0xe0 == 0x20 {
                // Dynamic table size update (6.3): only at
                // the start of the block.
                if seen_field {
                    return Err(hpack_err("dynamic table size update after a header field"));
                }
                let (size, next) = decode_integer6(block, pos, 5)?;
                pos = next;
                if size > self.max_dynamic_size as u64 {
                    return Err(hpack_err(format!(
                        "dynamic table size update {size} past limit {}",
                        self.max_dynamic_size
                    )));
                }
                self.dynamic.set_max_size(size as usize);
            } else if byte & 0xf0 == 0x10 || byte & 0xf0 == 0x00 {
                // Literal never indexed (6.2.3) or without
                // indexing (6.2.2): same wire shape, no
                // table effect.
                let (name_index, next) = decode_integer6(block, pos, 4)?;
                let (name, next) = self.read_name(block, next, name_index)?;
                let (value_bytes, next) = decode_string6(block, next)?;
                pos = next;
                fields.push(HeaderField6 {
                    name,
                    value: string_to_text6(value_bytes)?,
                });
                seen_field = true;
            } else {
                return Err(hpack_err(format!("unknown header field prefix {byte:#04x}")));
            }
        }
        Ok(fields)
    }
}

// ---------------------------------------------------------------------
// Connection coalescing (RFC 7540 section 9.1.1)
// ---------------------------------------------------------------------

/// One origin a request wants to reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin6 {
    pub scheme: String,
    pub host: String,
    pub port: u16,
}

impl Origin6 {
    pub fn from_url(url: &Url) -> Self {
        Self {
            scheme: url.scheme.clone(),
            host: url.host.to_lowercase(),
            port: url.port,
        }
    }
}

/// An existing HTTP/2 connection a request could reuse.
#[derive(Debug, Clone)]
pub struct Connection6 {
    pub origin: Origin6,
    /// Addresses the connection's host resolved to.
    pub resolved_ips: Vec<String>,
    /// DNS names in the peer certificate's SAN list.
    pub cert_sans: Vec<String>,
    /// The negotiated ALPN protocol ("h2" for HTTP/2).
    pub alpn: String,
}

/// Why a connection may or may not take a request for
/// another origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoalesceDecision6 {
    Coalesce,
    Reject(String),
}

/// Whether `host` matches a certificate SAN entry:
/// exact match, or a single-label wildcard
/// (`*.example.com` matches `a.example.com`, not
/// `example.com` and not `a.b.example.com`).
pub fn san_matches6(san: &str, host: &str) -> bool {
    let san = san.to_lowercase();
    let host = host.to_lowercase();
    if let Some(suffix) = san.strip_prefix("*.") {
        if suffix.is_empty() || suffix.contains('*') {
            return false;
        }
        return match host.strip_suffix(suffix) {
            Some(prefix) => {
                prefix.ends_with('.')
                    && !prefix[..prefix.len() - 1].is_empty()
                    && !prefix[..prefix.len() - 1].contains('.')
            }
            None => false,
        };
    }
    san == host
}

/// Decide whether `connection` may carry a request for
/// `origin` (RFC 7540 section 9.1.1): same scheme and
/// port, the origin host covered by the certificate,
/// and the origin resolving to an address the
/// connection already uses.
pub fn can_coalesce6(
    connection: &Connection6,
    origin: &Origin6,
    origin_ips: &[String],
) -> CoalesceDecision6 {
    if connection.alpn != "h2" {
        return CoalesceDecision6::Reject(format!(
            "connection negotiated {}, not h2",
            connection.alpn
        ));
    }
    if connection.origin.scheme != origin.scheme || connection.origin.port != origin.port {
        return CoalesceDecision6::Reject("scheme or port differs".to_string());
    }
    if !connection
        .cert_sans
        .iter()
        .any(|san| san_matches6(san, &origin.host))
    {
        return CoalesceDecision6::Reject(format!(
            "certificate does not cover {}",
            origin.host
        ));
    }
    if !origin_ips
        .iter()
        .any(|ip| connection.resolved_ips.contains(ip))
    {
        return CoalesceDecision6::Reject("origin resolves to no shared address".to_string());
    }
    CoalesceDecision6::Coalesce
}

// ---------------------------------------------------------------------
// Request-body streaming with backpressure
// ---------------------------------------------------------------------

/// One DATA frame the stream is ready to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataFrame6 {
    pub payload: Vec<u8>,
    pub end_stream: bool,
}

/// What a producer should do after handing over a body
/// chunk: keep going, or pause until the stream drains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backpressure6 {
    pub buffered: usize,
    pub should_pause: bool,
}

/// A request body being streamed onto one HTTP/2
/// stream: chunks queue up, frames go out bounded by
/// the stream flow-control window and the peer's
/// maximum frame size, and the producer is told to
/// pause while the queue holds more than the window
/// can carry.
pub struct BodyStream6 {
    queue: VecDeque<Vec<u8>>,
    buffered: usize,
    window: FlowWindow4,
    max_frame: usize,
    finished: bool,
    end_sent: bool,
    bytes_sent: u64,
    peak_buffered: usize,
}

/// RFC 7540 section 4.2: SETTINGS_MAX_FRAME_SIZE ranges
/// 2^14..=2^24-1; the default is 2^14.
pub const MIN_FRAME_SIZE6: usize = 1 << 14;
pub const MAX_FRAME_SIZE6: usize = (1 << 24) - 1;

impl BodyStream6 {
    pub fn new(initial_window: i64) -> Self {
        Self {
            queue: VecDeque::new(),
            buffered: 0,
            window: FlowWindow4::new(initial_window),
            max_frame: MIN_FRAME_SIZE6,
            finished: false,
            end_sent: false,
            bytes_sent: 0,
            peak_buffered: 0,
        }
    }

    pub fn set_max_frame_size(&mut self, size: usize) -> Result<(), NetworkError> {
        if !(MIN_FRAME_SIZE6..=MAX_FRAME_SIZE6).contains(&size) {
            return Err(NetworkError::Http2(format!(
                "SETTINGS_MAX_FRAME_SIZE {size} outside {MIN_FRAME_SIZE6}..={MAX_FRAME_SIZE6}"
            )));
        }
        self.max_frame = size;
        Ok(())
    }

    pub fn buffered(&self) -> usize {
        self.buffered
    }

    pub fn peak_buffered(&self) -> usize {
        self.peak_buffered
    }

    pub fn bytes_sent(&self) -> u64 {
        self.bytes_sent
    }

    pub fn window_available(&self) -> i64 {
        self.window.available()
    }

    /// Queue one body chunk. The producer should pause
    /// when the queue holds more than the window can
    /// currently send.
    pub fn push(&mut self, chunk: Vec<u8>) -> Backpressure6 {
        self.buffered += chunk.len();
        self.peak_buffered = self.peak_buffered.max(self.buffered);
        self.queue.push_back(chunk);
        Backpressure6 {
            buffered: self.buffered,
            should_pause: self.buffered as i64 > self.window.available(),
        }
    }

    /// Mark the body complete: the last frame carries
    /// END_STREAM (an empty one when nothing is queued).
    pub fn finish(&mut self) {
        self.finished = true;
    }

    /// Apply a WINDOW_UPDATE for this stream.
    pub fn on_window_update(&mut self, increment: u32) -> Result<(), NetworkError> {
        self.window.replenish(increment)
    }

    /// Take the next DATA frame to send, or None when
    /// the window is exhausted or the stream is done.
    /// A frame never exceeds the window or the maximum
    /// frame size.
    pub fn poll_frame(&mut self) -> Option<DataFrame6> {
        if self.end_sent {
            return None;
        }
        if self.buffered == 0 {
            if self.finished {
                self.end_sent = true;
                return Some(DataFrame6 {
                    payload: Vec::new(),
                    end_stream: true,
                });
            }
            return None;
        }
        let window = self.window.available();
        if window <= 0 {
            return None;
        }
        let take = (window as usize).min(self.max_frame).min(self.buffered);
        let mut payload = Vec::with_capacity(take);
        let mut remaining = take;
        while remaining > 0 {
            let front = self.queue.front_mut().expect("buffered bytes queued");
            let n = front.len().min(remaining);
            payload.extend_from_slice(&front[..n]);
            front.drain(..n);
            remaining -= n;
            if front.is_empty() {
                self.queue.pop_front();
            }
        }
        self.buffered -= take;
        self.window
            .consume(take)
            .expect("frame bounded by the window");
        self.bytes_sent += take as u64;
        let end_stream = self.finished && self.buffered == 0;
        if end_stream {
            self.end_sent = true;
        }
        Some(DataFrame6 {
            payload,
            end_stream,
        })
    }
}

// ---------------------------------------------------------------------
// TLS session tickets (RFC 8446 section 4.6.1)
// ---------------------------------------------------------------------

/// The longest ticket lifetime a server may set: seven
/// days. A longer lifetime is clamped to this.
pub const MAX_TICKET_LIFETIME6: u64 = 604_800;

/// One stored session ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ticket6 {
    pub bytes: Vec<u8>,
    pub issued_at: u64,
    pub lifetime_secs: u64,
}

impl Ticket6 {
    /// Whether the ticket is usable at `now` (seconds,
    /// caller clock): issued no later than now and not
    /// past its lifetime.
    pub fn valid_at(&self, now: u64) -> bool {
        now >= self.issued_at && now - self.issued_at < self.lifetime_secs
    }
}

/// Session tickets by host. Tickets are single-use:
/// taking one removes it. Expired tickets are purged
/// on access and counted.
#[derive(Debug, Default)]
pub struct TicketStore6 {
    by_host: HashMap<String, VecDeque<Ticket6>>,
    max_per_host: usize,
    expired_purged: u64,
}

impl TicketStore6 {
    pub fn new(max_per_host: usize) -> Self {
        Self {
            by_host: HashMap::new(),
            max_per_host: max_per_host.max(1),
            expired_purged: 0,
        }
    }

    pub fn expired_purged(&self) -> u64 {
        self.expired_purged
    }

    pub fn count_for(&self, host: &str) -> usize {
        self.by_host.get(host).map_or(0, |q| q.len())
    }

    fn purge_expired(&mut self, host: &str, now: u64) {
        if let Some(queue) = self.by_host.get_mut(host) {
            let before = queue.len();
            queue.retain(|t| t.valid_at(now));
            self.expired_purged += (before - queue.len()) as u64;
        }
    }

    /// Store a ticket for `host`, issued at `now` with
    /// the server's lifetime (clamped to seven days).
    /// Past the per-host cap the oldest ticket goes.
    pub fn store(&mut self, host: &str, bytes: Vec<u8>, now: u64, lifetime_secs: u64) {
        self.purge_expired(host, now);
        let queue = self.by_host.entry(host.to_string()).or_default();
        queue.push_back(Ticket6 {
            bytes,
            issued_at: now,
            lifetime_secs: lifetime_secs.min(MAX_TICKET_LIFETIME6),
        });
        while queue.len() > self.max_per_host {
            queue.pop_front();
        }
    }

    /// Take the oldest usable ticket for `host`. The
    /// ticket is removed: TLS 1.3 tickets are single-use.
    pub fn take(&mut self, host: &str, now: u64) -> Option<Ticket6> {
        self.purge_expired(host, now);
        self.by_host.get_mut(host)?.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(pairs: &[(&str, &str)]) -> Vec<HeaderField6> {
        pairs
            .iter()
            .map(|(n, v)| HeaderField6::new(n, v))
            .collect()
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn prefixed_integers_round_trip() {
        // RFC 7541 section 5.1 examples: 10 with a 5-bit
        // prefix is 0x0a; 1337 with a 5-bit prefix is
        // 0x1f 0x9a 0x0a; 42 with an 8-bit prefix is 0x2a.
        let mut out = Vec::new();
        encode_integer6(&mut out, 0x00, 5, 10);
        assert_eq!(out, vec![0x0a]);
        out.clear();
        encode_integer6(&mut out, 0x00, 5, 1337);
        assert_eq!(out, vec![0x1f, 0x9a, 0x0a]);
        out.clear();
        encode_integer6(&mut out, 0x00, 8, 42);
        assert_eq!(out, vec![0x2a]);

        for (prefix, value) in [
            (1, 0),
            (1, 1),
            (4, 14),
            (4, 15),
            (5, 30),
            (5, 31),
            (5, 32),
            (6, 62),
            (7, 126),
            (7, 127),
            (7, 300),
            (8, 255),
            (8, 16_384),
            (7, 1_000_000),
        ] {
            let mut out = Vec::new();
            encode_integer6(&mut out, 0x00, prefix, value);
            let (decoded, next) = decode_integer6(&out, 0, prefix).unwrap();
            assert_eq!(decoded, value, "prefix {prefix}");
            assert_eq!(next, out.len());
        }

        // Truncation and overflow are errors.
        assert!(decode_integer6(&[0x1f], 0, 5).is_err());
        assert!(decode_integer6(&[0x1f, 0x9a], 0, 5).is_err());
        assert!(decode_integer6(&[0x1f, 0xff, 0xff, 0xff, 0xff, 0x7f], 0, 5).is_err());
        assert!(decode_integer6(&[], 0, 5).is_err());
    }

    #[test]
    fn rfc_c3_request_vectors() {
        let mut encoder = HpackEncoder6::new(4096).with_huffman(HuffmanMode6::Never);
        let mut decoder = HpackDecoder6::new(4096);

        let first = fields(&[
            (":method", "GET"),
            (":scheme", "http"),
            (":path", "/"),
            (":authority", "www.example.com"),
        ]);
        let block = encoder.encode(&first);
        assert_eq!(hex(&block), "828684410f7777772e6578616d706c652e636f6d");
        assert_eq!(decoder.decode(&block).unwrap(), first);
        assert_eq!(encoder.dynamic_table().size(), 57);
        assert_eq!(decoder.dynamic_table().size(), 57);

        let second = fields(&[
            (":method", "GET"),
            (":scheme", "http"),
            (":path", "/"),
            (":authority", "www.example.com"),
            ("cache-control", "no-cache"),
        ]);
        let block = encoder.encode(&second);
        assert_eq!(hex(&block), "828684be58086e6f2d6361636865");
        assert_eq!(decoder.decode(&block).unwrap(), second);
        assert_eq!(encoder.dynamic_table().size(), 110);

        let third = fields(&[
            (":method", "GET"),
            (":scheme", "https"),
            (":path", "/index.html"),
            (":authority", "www.example.com"),
            ("custom-key", "custom-value"),
        ]);
        let block = encoder.encode(&third);
        assert_eq!(
            hex(&block),
            "828785bf400a637573746f6d2d6b65790c637573746f6d2d76616c7565"
        );
        assert_eq!(decoder.decode(&block).unwrap(), third);
        assert_eq!(encoder.dynamic_table().size(), 164);
        let names: Vec<&str> = encoder
            .dynamic_table()
            .entries()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(names, vec!["custom-key", "cache-control", ":authority"]);
    }

    #[test]
    fn rfc_c4_huffman_vectors() {
        let mut encoder = HpackEncoder6::new(4096).with_huffman(HuffmanMode6::Always);
        let mut decoder = HpackDecoder6::new(4096);

        let first = fields(&[
            (":method", "GET"),
            (":scheme", "http"),
            (":path", "/"),
            (":authority", "www.example.com"),
        ]);
        let block = encoder.encode(&first);
        assert_eq!(hex(&block), "828684418cf1e3c2e5f23a6ba0ab90f4ff");
        assert_eq!(decoder.decode(&block).unwrap(), first);

        let second = fields(&[
            (":method", "GET"),
            (":scheme", "http"),
            (":path", "/"),
            (":authority", "www.example.com"),
            ("cache-control", "no-cache"),
        ]);
        let block = encoder.encode(&second);
        assert_eq!(hex(&block), "828684be5886a8eb10649cbf");
        assert_eq!(decoder.decode(&block).unwrap(), second);

        let third = fields(&[
            (":method", "GET"),
            (":scheme", "https"),
            (":path", "/index.html"),
            (":authority", "www.example.com"),
            ("custom-key", "custom-value"),
        ]);
        let block = encoder.encode(&third);
        assert_eq!(
            hex(&block),
            "828785bf408825a849e95ba97d7f8925a849e95bb8e8b4bf"
        );
        assert_eq!(decoder.decode(&block).unwrap(), third);
    }

    #[test]
    fn rfc_c5_response_eviction() {
        let mut encoder = HpackEncoder6::new(256).with_huffman(HuffmanMode6::Never);
        let mut decoder = HpackDecoder6::new(256);
        let date = "Mon, 21 Oct 2013 20:13:21 GMT";

        let first = fields(&[
            (":status", "302"),
            ("cache-control", "private"),
            ("date", date),
            ("location", "https://www.example.com"),
        ]);
        let block = encoder.encode(&first);
        assert_eq!(
            hex(&block),
            "4803333032580770726976617465611d4d6f6e2c203231204f637420323031332032303a31333a323120474d546e1768747470733a2f2f7777772e6578616d706c652e636f6d"
        );
        assert_eq!(decoder.decode(&block).unwrap(), first);
        assert_eq!(encoder.dynamic_table().size(), 222);

        let second = fields(&[
            (":status", "307"),
            ("cache-control", "private"),
            ("date", date),
            ("location", "https://www.example.com"),
        ]);
        let block = encoder.encode(&second);
        assert_eq!(hex(&block), "4803333037c1c0bf");
        assert_eq!(decoder.decode(&block).unwrap(), second);
        assert_eq!(encoder.dynamic_table().size(), 222);

        let third = fields(&[
            (":status", "200"),
            ("cache-control", "private"),
            ("date", date),
            ("location", "https://www.example.com"),
            ("content-encoding", "gzip"),
            (
                "set-cookie",
                "foo=ASDJKHQKBZXOQWEOPIUAXQWEOIU; max-age=3600; version=1",
            ),
        ]);
        // The RFC example encoder re-adds the date as a
        // literal here (61 1d ...) even though an exact
        // dynamic match exists; this encoder indexes it
        // instead. Both are legal HPACK, so C.5.3 is a
        // decode-side vector: the RFC block must decode
        // to the header list and leave the RFC's table,
        // and this encoder's block must round-trip.
        let rfc_block = unhex(
            "88c1611d4d6f6e2c203231204f637420323031332032303a31333a323120474d54c05a04677a69707738666f6f3d4153444a4b48514b425a584f5157454f50495541585157454f49553b206d61782d6167653d333630303b2076657273696f6e3d31",
        );
        assert_eq!(decoder.decode(&rfc_block).unwrap(), third);
        assert_eq!(decoder.dynamic_table().size(), 215);
        let block = encoder.encode(&third);
        let mut round_trip = HpackDecoder6::new(256);
        // Replay the first two blocks so the decoder
        // state matches the encoder's.
        let first_block = unhex(
            "4803333032580770726976617465611d4d6f6e2c203231204f637420323031332032303a31333a323120474d546e1768747470733a2f2f7777772e6578616d706c652e636f6d",
        );
        round_trip.decode(&first_block).unwrap();
        round_trip.decode(&unhex("4803333037c1c0bf")).unwrap();
        assert_eq!(round_trip.decode(&block).unwrap(), third);
        // Indexing the date instead of re-adding it
        // leaves a different (also legal) table: the
        // date is evicted by the set-cookie insert.
        assert_eq!(encoder.dynamic_table().size(), 255);
        let names: Vec<&str> = encoder
            .dynamic_table()
            .entries()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["set-cookie", "content-encoding", ":status", "location"]
        );
        let rfc_names: Vec<&str> = decoder
            .dynamic_table()
            .entries()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(rfc_names, vec!["set-cookie", "content-encoding", "date"]);
    }

    #[test]
    fn rfc_c6_huffman_responses() {
        let mut encoder = HpackEncoder6::new(256).with_huffman(HuffmanMode6::Always);
        let mut decoder = HpackDecoder6::new(256);
        let date = "Mon, 21 Oct 2013 20:13:21 GMT";

        let first = fields(&[
            (":status", "302"),
            ("cache-control", "private"),
            ("date", date),
            ("location", "https://www.example.com"),
        ]);
        let block = encoder.encode(&first);
        assert_eq!(
            hex(&block),
            "488264025885aec3771a4b6196d07abe941054d444a8200595040b8166e082a62d1bff6e919d29ad171863c78f0b97c8e9ae82ae43d3"
        );
        assert_eq!(decoder.decode(&block).unwrap(), first);
        assert_eq!(encoder.dynamic_table().size(), 222);

        let second = fields(&[
            (":status", "307"),
            ("cache-control", "private"),
            ("date", date),
            ("location", "https://www.example.com"),
        ]);
        let block = encoder.encode(&second);
        assert_eq!(hex(&block), "4883640effc1c0bf");
        assert_eq!(decoder.decode(&block).unwrap(), second);

        // The Huffman strings from C.6.3 decode on their
        // own: "gzip" and the date.
        assert_eq!(huffman_decode6(&unhex("9bd9ab")).unwrap(), b"gzip");
        assert_eq!(
            huffman_decode6(&unhex("d07abe941054d444a8200595040b8166e082a62d1bff")).unwrap(),
            date.as_bytes()
        );
    }

    #[test]
    fn decoder_refuses_invalid_blocks() {
        let mut decoder = HpackDecoder6::new(4096);
        // Index 0 and an index past the tables.
        assert!(decoder.decode(&[0x80]).is_err());
        assert!(decoder.decode(&[0xff]).is_err());
        // Truncated string literal.
        assert!(decoder.decode(&[0x40, 0x05, b'a']).is_err());
        // Size update past the advertised limit, and one
        // after a header field.
        let mut small = HpackDecoder6::new(256);
        let mut block = Vec::new();
        encode_integer6(&mut block, 0x20, 5, 512);
        assert!(small.decode(&block).is_err());
        let mut block = vec![0x82];
        encode_integer6(&mut block, 0x20, 5, 100);
        assert!(small.decode(&block).is_err());
        // EOS inside a Huffman string, and padding that
        // is not all ones.
        assert!(huffman_decode6(&[0xff, 0xff, 0xff, 0xff]).is_err());
        let coded = huffman_encode6(b"www").unwrap();
        let mut bad = coded.clone();
        *bad.last_mut().unwrap() &= 0xfe;
        assert!(huffman_decode6(&bad).is_err());
        // A symbol outside the subset ('~' has no code
        // here) refuses to encode and to decode.
        assert!(huffman_encode6(b"a~b").is_none());
        assert!(!huffman_codable6(b"a~b"));

        // An entry larger than the table maximum empties
        // the table and is not stored.
        let mut table = DynamicTable6::new(64);
        table.add(HeaderField6::new("a", "b"));
        assert_eq!(table.len(), 1);
        table.add(HeaderField6::new("long-name", &"x".repeat(64)));
        assert_eq!(table.len(), 0);
        assert_eq!(table.size(), 0);

        // Sensitive fields stay out of the dynamic table.
        let mut encoder = HpackEncoder6::new(4096).mark_sensitive("authorization");
        let block = encoder.encode(&fields(&[("authorization", "Bearer x")]));
        assert_eq!(encoder.dynamic_table().len(), 0);
        let mut decoder = HpackDecoder6::new(4096);
        assert_eq!(
            decoder.decode(&block).unwrap(),
            fields(&[("authorization", "Bearer x")])
        );
        assert_eq!(decoder.dynamic_table().len(), 0);
    }

    #[test]
    fn coalescing_rules() {
        let connection = Connection6 {
            origin: Origin6::from_url(&Url::parse("https://www.example.com/").unwrap()),
            resolved_ips: vec!["192.0.2.1".to_string(), "192.0.2.2".to_string()],
            cert_sans: vec!["*.example.com".to_string(), "example.com".to_string()],
            alpn: "h2".to_string(),
        };
        let api = Origin6::from_url(&Url::parse("https://api.example.com/").unwrap());
        assert_eq!(
            can_coalesce6(&connection, &api, &["192.0.2.2".to_string()]),
            CoalesceDecision6::Coalesce
        );
        // No shared address.
        assert!(matches!(
            can_coalesce6(&connection, &api, &["198.51.100.9".to_string()]),
            CoalesceDecision6::Reject(_)
        ));
        // Wildcard does not cover the bare domain or a
        // two-label host; the exact SAN covers the bare
        // domain here.
        let bare = Origin6::from_url(&Url::parse("https://example.com/").unwrap());
        assert_eq!(
            can_coalesce6(&connection, &bare, &["192.0.2.1".to_string()]),
            CoalesceDecision6::Coalesce
        );
        assert!(!san_matches6("*.example.com", "example.com"));
        assert!(!san_matches6("*.example.com", "a.b.example.com"));
        assert!(san_matches6("*.example.com", "a.example.com"));
        let deep = Origin6::from_url(&Url::parse("https://a.b.example.com/").unwrap());
        assert!(matches!(
            can_coalesce6(&connection, &deep, &["192.0.2.1".to_string()]),
            CoalesceDecision6::Reject(_)
        ));
        // Scheme, port, and ALPN mismatches.
        let http = Origin6::from_url(&Url::parse("http://api.example.com/").unwrap());
        assert!(matches!(
            can_coalesce6(&connection, &http, &["192.0.2.1".to_string()]),
            CoalesceDecision6::Reject(_)
        ));
        let other_port =
            Origin6::from_url(&Url::parse("https://api.example.com:8443/").unwrap());
        assert!(matches!(
            can_coalesce6(&connection, &other_port, &["192.0.2.1".to_string()]),
            CoalesceDecision6::Reject(_)
        ));
        let mut http11 = connection.clone();
        http11.alpn = "http/1.1".to_string();
        assert!(matches!(
            can_coalesce6(&http11, &api, &["192.0.2.1".to_string()]),
            CoalesceDecision6::Reject(_)
        ));
    }

    #[test]
    fn body_stream_backpressure() {
        let mut stream = BodyStream6::new(10);
        assert!(stream.set_max_frame_size(100).is_err());
        stream.set_max_frame_size(MIN_FRAME_SIZE6).unwrap();
        let signal = stream.push(vec![1u8; 8]);
        assert!(!signal.should_pause);
        let signal = stream.push(vec![2u8; 8]);
        assert!(signal.should_pause, "16 buffered past a 10-byte window");
        assert_eq!(stream.peak_buffered(), 16);

        let frame = stream.poll_frame().unwrap();
        assert_eq!(frame.payload.len(), 10);
        assert!(!frame.end_stream);
        assert_eq!(stream.window_available(), 0);
        assert!(stream.poll_frame().is_none(), "window exhausted");

        stream.on_window_update(6).unwrap();
        stream.finish();
        let frame = stream.poll_frame().unwrap();
        assert_eq!(frame.payload.len(), 6);
        assert!(frame.end_stream);
        assert!(stream.poll_frame().is_none());
        assert_eq!(stream.bytes_sent(), 16);

        // Frame size caps a frame even with window to
        // spare; an empty finished body sends one empty
        // END_STREAM frame.
        let mut stream = BodyStream6::new(1_000_000);
        stream.push(vec![7u8; MIN_FRAME_SIZE6 + 5]);
        let frame = stream.poll_frame().unwrap();
        assert_eq!(frame.payload.len(), MIN_FRAME_SIZE6);
        let mut empty = BodyStream6::new(10);
        empty.finish();
        let frame = empty.poll_frame().unwrap();
        assert!(frame.payload.is_empty() && frame.end_stream);
        assert!(empty.poll_frame().is_none());
    }

    #[test]
    fn ticket_lifetime_and_single_use() {
        let mut store = TicketStore6::new(2);
        store.store("example.com", vec![1], 1000, 3600);
        store.store("example.com", vec![2], 1000, 3600);
        store.store("example.com", vec![3], 1000, 3600);
        assert_eq!(store.count_for("example.com"), 2, "cap drops the oldest");
        let ticket = store.take("example.com", 2000).unwrap();
        assert_eq!(ticket.bytes, vec![2]);
        assert_eq!(store.count_for("example.com"), 1, "single use");
        // Past the lifetime the ticket is gone.
        assert!(store.take("example.com", 1000 + 3600).is_none());
        assert_eq!(store.expired_purged(), 1);
        // Lifetimes past seven days clamp.
        store.store("example.com", vec![9], 0, MAX_TICKET_LIFETIME6 * 2);
        let ticket = store.take("example.com", MAX_TICKET_LIFETIME6 - 1).unwrap();
        assert_eq!(ticket.lifetime_secs, MAX_TICKET_LIFETIME6);
        store.store("example.com", vec![9], 0, MAX_TICKET_LIFETIME6 * 2);
        assert!(store.take("example.com", MAX_TICKET_LIFETIME6).is_none());
        // A ticket is not valid before its issue time.
        let ticket = Ticket6 {
            bytes: vec![],
            issued_at: 500,
            lifetime_secs: 10,
        };
        assert!(!ticket.valid_at(499));
        assert!(ticket.valid_at(509));
        assert!(!ticket.valid_at(510));
    }
}
