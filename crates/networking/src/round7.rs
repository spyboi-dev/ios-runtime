//! Networking round 7 (Milestone 88): QPACK field
//! compression for HTTP/3 (RFC 9204) with the static
//! table, the dynamic table with absolute indices,
//! encoder and decoder instruction streams, Required
//! Insert Count encoding, and blocked-stream handling;
//! a WebSocket protocol validator (RFC 6455) checking a
//! frame stream against the framing rules the codec
//! alone does not enforce; DNS wire-format encoding
//! and parsing (RFC 1035) with name compression, the
//! message format DNS-over-HTTPS carries (RFC 8484);
//! and HTTP proxy CONNECT tunneling with Basic and
//! Digest proxy authentication (RFC 9110, RFC 7616).
//! Round 6 built HPACK; QPACK reuses its prefixed
//! integers and Huffman code (RFC 9204 sections 4.1.1
//! and 4.1.2 adopt both from RFC 7541), including the
//! printable-ASCII Huffman subset: a string outside
//! the subset is sent raw, and a Huffman string using
//! a symbol outside the subset is refused.

use std::collections::{HashMap, VecDeque};

use crate::round6::{
    decode_integer6, encode_integer6, huffman_decode6, huffman_encode6, HeaderField6,
};
use crate::{base64_encode, NetworkError};

fn qpack_err(msg: &str) -> NetworkError {
    NetworkError::Http2(format!("qpack: {msg}"))
}

// ---------------------------------------------------------------------
// QPACK (RFC 9204)
// ---------------------------------------------------------------------

/// The QPACK static table (RFC 9204 Appendix A,
/// Table 4): 99 entries, index 0 first.
pub const QPACK_STATIC7: [(&str, &str); 99] = [
    (":authority", ""),
    (":path", "/"),
    ("age", "0"),
    ("content-disposition", ""),
    ("content-length", "0"),
    ("cookie", ""),
    ("date", ""),
    ("etag", ""),
    ("if-modified-since", ""),
    ("if-none-match", ""),
    ("last-modified", ""),
    ("link", ""),
    ("location", ""),
    ("referer", ""),
    ("set-cookie", ""),
    (":method", "CONNECT"),
    (":method", "DELETE"),
    (":method", "GET"),
    (":method", "HEAD"),
    (":method", "OPTIONS"),
    (":method", "POST"),
    (":method", "PUT"),
    (":scheme", "http"),
    (":scheme", "https"),
    (":status", "103"),
    (":status", "200"),
    (":status", "304"),
    (":status", "404"),
    (":status", "503"),
    ("accept", "*/*"),
    ("accept", "application/dns-message"),
    ("accept-encoding", "gzip, deflate, br"),
    ("accept-ranges", "bytes"),
    ("access-control-allow-headers", "cache-control"),
    ("access-control-allow-headers", "content-type"),
    ("access-control-allow-origin", "*"),
    ("cache-control", "max-age=0"),
    ("cache-control", "max-age=2592000"),
    ("cache-control", "max-age=604800"),
    ("cache-control", "no-cache"),
    ("cache-control", "no-store"),
    ("cache-control", "public, max-age=31536000"),
    ("content-encoding", "br"),
    ("content-encoding", "gzip"),
    ("content-type", "application/dns-message"),
    ("content-type", "application/javascript"),
    ("content-type", "application/json"),
    ("content-type", "application/x-www-form-urlencoded"),
    ("content-type", "image/gif"),
    ("content-type", "image/jpeg"),
    ("content-type", "image/png"),
    ("content-type", "text/css"),
    ("content-type", "text/html; charset=utf-8"),
    ("content-type", "text/plain"),
    ("content-type", "text/plain;charset=utf-8"),
    ("range", "bytes=0-"),
    ("strict-transport-security", "max-age=31536000"),
    (
        "strict-transport-security",
        "max-age=31536000; includesubdomains",
    ),
    (
        "strict-transport-security",
        "max-age=31536000; includesubdomains; preload",
    ),
    ("vary", "accept-encoding"),
    ("vary", "origin"),
    ("x-content-type-options", "nosniff"),
    ("x-xss-protection", "1; mode=block"),
    (":status", "100"),
    (":status", "204"),
    (":status", "206"),
    (":status", "302"),
    (":status", "400"),
    (":status", "403"),
    (":status", "421"),
    (":status", "425"),
    (":status", "500"),
    ("accept-language", ""),
    ("access-control-allow-credentials", "FALSE"),
    ("access-control-allow-credentials", "TRUE"),
    ("access-control-allow-headers", "*"),
    ("access-control-allow-methods", "get"),
    ("access-control-allow-methods", "get, post, options"),
    ("access-control-allow-methods", "options"),
    ("access-control-expose-headers", "content-length"),
    ("access-control-request-headers", "content-type"),
    ("access-control-request-method", "get"),
    ("access-control-request-method", "post"),
    ("alt-svc", "clear"),
    ("authorization", ""),
    (
        "content-security-policy",
        "script-src 'none'; object-src 'none'; base-uri 'none'",
    ),
    ("early-data", "1"),
    ("expect-ct", ""),
    ("forwarded", ""),
    ("if-range", ""),
    ("origin", ""),
    ("purpose", "prefetch"),
    ("server", ""),
    ("timing-allow-origin", "*"),
    ("upgrade-insecure-requests", "1"),
    ("user-agent", ""),
    ("x-forwarded-for", ""),
    ("x-frame-options", "deny"),
    ("x-frame-options", "sameorigin"),
];

/// Static-table lookup by index.
pub fn qpack_static7(index: usize) -> Option<HeaderField6> {
    QPACK_STATIC7
        .get(index)
        .map(|(name, value)| HeaderField6::new(name, value))
}

/// The first static index with this exact name and
/// value, when one exists.
pub fn qpack_static_exact7(field: &HeaderField6) -> Option<usize> {
    QPACK_STATIC7
        .iter()
        .position(|(n, v)| *n == field.name && *v == field.value)
}

/// The first static index with this name, when one
/// exists.
pub fn qpack_static_name7(name: &str) -> Option<usize> {
    QPACK_STATIC7.iter().position(|(n, _)| *n == name)
}

/// The QPACK dynamic table (RFC 9204 section 3.2).
/// Entries carry absolute indices: the first inserted
/// entry is 0 and the insert count is one past the
/// newest. Eviction removes the oldest entries, so the
/// table holds the contiguous range
/// `dropped_count..insert_count`.
#[derive(Debug, Clone)]
pub struct QpackTable7 {
    entries: VecDeque<HeaderField6>,
    capacity: usize,
    size: usize,
    insert_count: u64,
    dropped_count: u64,
}

impl QpackTable7 {
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            capacity,
            size: 0,
            insert_count: 0,
            dropped_count: 0,
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn insert_count(&self) -> u64 {
        self.insert_count
    }

    pub fn dropped_count(&self) -> u64 {
        self.dropped_count
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The entry at an absolute index, when it is still
    /// in the table.
    pub fn get_absolute(&self, abs: u64) -> Option<&HeaderField6> {
        if abs < self.dropped_count || abs >= self.insert_count {
            return None;
        }
        self.entries.get((abs - self.dropped_count) as usize)
    }

    /// Entries oldest first, each with its absolute
    /// index.
    pub fn entries(
        &self,
    ) -> impl DoubleEndedIterator<Item = (u64, &HeaderField6)> {
        self.entries
            .iter()
            .enumerate()
            .map(move |(i, f)| (self.dropped_count + i as u64, f))
    }

    /// The newest absolute index holding this exact
    /// field, when one is in the table.
    pub fn find_exact(&self, field: &HeaderField6) -> Option<u64> {
        self.entries()
            .rev()
            .find(|(_, f)| *f == field)
            .map(|(abs, _)| abs)
    }

    /// The newest absolute index holding this name.
    pub fn find_name(&self, name: &str) -> Option<u64> {
        self.entries()
            .rev()
            .find(|(_, f)| f.name == name)
            .map(|(abs, _)| abs)
    }

    fn evict_to(&mut self, room_for: usize) {
        while self.size + room_for > self.capacity {
            let Some(old) = self.entries.pop_front() else {
                break;
            };
            self.size -= old.entry_size();
            self.dropped_count += 1;
        }
    }

    /// Insert an entry, evicting the oldest entries to
    /// make room. Returns the new entry's absolute
    /// index. An entry larger than the capacity empties
    /// the table and is refused (RFC 9204 section
    /// 3.2.2).
    pub fn insert(&mut self, field: HeaderField6) -> Result<u64, NetworkError> {
        let entry_size = field.entry_size();
        if entry_size > self.capacity {
            self.entries.clear();
            self.size = 0;
            self.dropped_count = self.insert_count;
            return Err(qpack_err("entry larger than dynamic table capacity"));
        }
        self.evict_to(entry_size);
        self.size += entry_size;
        self.entries.push_back(field);
        let abs = self.insert_count;
        self.insert_count += 1;
        Ok(abs)
    }

    /// Set a new capacity, evicting until the table
    /// fits.
    pub fn set_capacity(&mut self, capacity: usize) {
        self.capacity = capacity;
        self.evict_to(0);
    }
}

/// Encode a string literal: the H bit in `first`, a
/// 7-bit prefixed length, then the bytes. Huffman is
/// used when the round 6 subset covers the string and
/// it does not grow it.
fn encode_string7(out: &mut Vec<u8>, first: u8, data: &[u8]) {
    if let Some(coded) = huffman_encode6(data) {
        if coded.len() < data.len() {
            encode_integer6(out, first | 0x80, 7, coded.len() as u64);
            out.extend_from_slice(&coded);
            return;
        }
    }
    encode_integer6(out, first, 7, data.len() as u64);
    out.extend_from_slice(data);
}

/// Encode a string literal whose length uses a
/// `prefix_bits` integer starting at `pattern`, with
/// the Huffman flag at `hbit` in the first byte (the
/// name-literal forms of RFC 9204 sections 4.3.3 and
/// 4.5.6). Huffman is used when the round 6 subset
/// covers the string and it does not grow it.
fn encode_prefixed_string7(
    out: &mut Vec<u8>,
    pattern: u8,
    hbit: u8,
    prefix_bits: u32,
    data: &[u8],
) {
    if let Some(coded) = huffman_encode6(data) {
        if coded.len() < data.len() {
            encode_integer6(out, pattern | hbit, prefix_bits, coded.len() as u64);
            out.extend_from_slice(&coded);
            return;
        }
    }
    encode_integer6(out, pattern, prefix_bits, data.len() as u64);
    out.extend_from_slice(data);
}

/// Decode a string literal whose first byte is at
/// `pos`; the H bit is the top bit of that byte.
fn decode_string7(block: &[u8], pos: usize) -> Result<(Vec<u8>, usize), NetworkError> {
    let first = *block
        .get(pos)
        .ok_or_else(|| qpack_err("truncated string literal"))?;
    let huffman = first & 0x80 != 0;
    let (len, pos) = decode_integer6(block, pos, 7)?;
    let len = usize::try_from(len).map_err(|_| qpack_err("string literal too long"))?;
    let end = pos
        .checked_add(len)
        .ok_or_else(|| qpack_err("string literal too long"))?;
    let raw = block
        .get(pos..end)
        .ok_or_else(|| qpack_err("truncated string literal"))?;
    let data = if huffman {
        huffman_decode6(raw)?
    } else {
        raw.to_vec()
    };
    Ok((data, end))
}

fn field_from_bytes7(name: Vec<u8>, value: Vec<u8>) -> Result<HeaderField6, NetworkError> {
    let name =
        String::from_utf8(name).map_err(|_| qpack_err("field name is not valid UTF-8"))?;
    let value =
        String::from_utf8(value).map_err(|_| qpack_err("field value is not valid UTF-8"))?;
    Ok(HeaderField6 { name, value })
}

/// Encode the Required Insert Count (RFC 9204 section
/// 4.5.1.1): 0 when no dynamic entry is referenced,
/// otherwise `(RIC mod (2 * MaxEntries)) + 1` where
/// MaxEntries is `max_capacity / 32`.
pub fn encode_required_insert_count7(ric: u64, max_capacity: usize) -> u64 {
    if ric == 0 {
        return 0;
    }
    let max_entries = (max_capacity / 32) as u64;
    if max_entries == 0 {
        return ric;
    }
    (ric % (2 * max_entries)) + 1
}

/// Recover the Required Insert Count from its encoded
/// form given the decoder's insert count (RFC 9204
/// section 4.5.1.1).
pub fn decode_required_insert_count7(
    encoded: u64,
    insert_count: u64,
    max_capacity: usize,
) -> Result<u64, NetworkError> {
    if encoded == 0 {
        return Ok(0);
    }
    let max_entries = (max_capacity / 32) as u64;
    if max_entries == 0 {
        return Ok(encoded);
    }
    let full_range = 2 * max_entries;
    if encoded > full_range {
        return Err(qpack_err("encoded insert count past full range"));
    }
    let max_value = insert_count + max_entries;
    let max_wrapped = (max_value / full_range) * full_range;
    let mut ric = max_wrapped + encoded - 1;
    if ric > max_value {
        if ric <= full_range {
            return Err(qpack_err("required insert count cannot be recovered"));
        }
        ric -= full_range;
    }
    if ric == 0 {
        return Err(qpack_err("required insert count recovered as zero"));
    }
    Ok(ric)
}

/// One encoded field section plus the encoder-stream
/// instructions that must reach the decoder first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedSection7 {
    pub section: Vec<u8>,
    pub encoder_instructions: Vec<u8>,
    pub required_insert_count: u64,
    /// True when the section references dynamic entries
    /// the decoder has not yet acknowledged, so it may
    /// block at the decoder.
    pub may_block: bool,
}

/// The QPACK encoder (RFC 9204 section 4.3). It keeps
/// its own dynamic table in step with the decoder's,
/// tracks the Known Received Count from decoder
/// instructions, and refuses inserts that would evict
/// an entry that is not yet evictable (acknowledged
/// and free of references from unacknowledged field
/// sections, section 2.1.1). Field sections reference
/// dynamic entries only while the count of
/// potentially blocked streams stays within the
/// decoder's advertised limit; past it, fields fall
/// back to literals.
pub struct QpackEncoder7 {
    table: QpackTable7,
    max_capacity: usize,
    max_blocked_streams: usize,
    known_received_count: u64,
    /// stream id -> (required insert count, referenced
    /// absolute indices) for sections not yet
    /// acknowledged or cancelled.
    outstanding: HashMap<u64, (u64, Vec<u64>)>,
}

impl QpackEncoder7 {
    /// `max_capacity` is the decoder's
    /// SETTINGS_QPACK_MAX_TABLE_CAPACITY;
    /// `max_blocked_streams` its
    /// SETTINGS_QPACK_BLOCKED_STREAMS.
    pub fn new(max_capacity: usize, max_blocked_streams: usize) -> Self {
        Self {
            table: QpackTable7::new(0),
            max_capacity,
            max_blocked_streams,
            known_received_count: 0,
            outstanding: HashMap::new(),
        }
    }

    pub fn table(&self) -> &QpackTable7 {
        &self.table
    }

    pub fn known_received_count(&self) -> u64 {
        self.known_received_count
    }

    /// Streams whose sections may still block at the
    /// decoder: outstanding sections whose Required
    /// Insert Count is past the Known Received Count.
    pub fn potentially_blocked(&self) -> usize {
        self.outstanding
            .values()
            .filter(|(ric, _)| *ric > self.known_received_count)
            .count()
    }

    /// Set the dynamic table capacity (RFC 9204
    /// section 4.3.1). A capacity past the decoder's
    /// advertised maximum is an error.
    pub fn set_capacity(&mut self, capacity: usize) -> Result<Vec<u8>, NetworkError> {
        if capacity > self.max_capacity {
            return Err(qpack_err("capacity past the decoder maximum"));
        }
        self.table.set_capacity(capacity);
        let mut out = Vec::new();
        encode_integer6(&mut out, 0x20, 5, capacity as u64);
        Ok(out)
    }

    fn entry_evictable(&self, abs: u64) -> bool {
        if abs >= self.known_received_count {
            return false;
        }
        !self
            .outstanding
            .values()
            .any(|(_, refs)| refs.contains(&abs))
    }

    /// Whether inserting `field` would evict only
    /// evictable entries.
    fn insert_evicts_safely(&self, field: &HeaderField6) -> bool {
        let mut size = self.table.size();
        let room = field.entry_size();
        for (abs, old) in self.table.entries() {
            if size + room <= self.table.capacity() {
                break;
            }
            if !self.entry_evictable(abs) {
                return false;
            }
            size -= old.entry_size();
        }
        true
    }

    /// Insert a field into the dynamic table, returning
    /// the encoder-stream instruction (RFC 9204
    /// sections 4.3.2 and 4.3.3). The name comes from
    /// the static table when it matches, else from the
    /// newest dynamic entry with that name, else as a
    /// literal. An insert that would evict a
    /// non-evictable entry is refused before any byte
    /// is produced.
    pub fn insert(&mut self, field: HeaderField6) -> Result<Vec<u8>, NetworkError> {
        if !self.insert_evicts_safely(&field) {
            return Err(qpack_err("insert would evict a non-evictable entry"));
        }
        let mut out = Vec::new();
        if let Some(index) = qpack_static_name7(&field.name) {
            encode_integer6(&mut out, 0xc0, 6, index as u64);
        } else if let Some(abs) = self.table.find_name(&field.name) {
            let rel = self.table.insert_count() - abs - 1;
            encode_integer6(&mut out, 0x80, 6, rel);
        } else {
            // Insert With Literal Name: 010Hxxxx, the
            // name length a 5-bit prefixed integer.
            encode_prefixed_string7(&mut out, 0x40, 0x20, 5, field.name.as_bytes());
        }
        encode_string7(&mut out, 0, field.value.as_bytes());
        self.table.insert(field)?;
        Ok(out)
    }

    /// Duplicate the entry at an absolute index (RFC
    /// 9204 section 4.3.4), returning the instruction.
    pub fn duplicate(&mut self, abs: u64) -> Result<Vec<u8>, NetworkError> {
        let field = self
            .table
            .get_absolute(abs)
            .cloned()
            .ok_or_else(|| qpack_err("duplicate of an entry not in the table"))?;
        if !self.insert_evicts_safely(&field) {
            return Err(qpack_err("duplicate would evict a non-evictable entry"));
        }
        let rel = self.table.insert_count() - abs - 1;
        let mut out = Vec::new();
        encode_integer6(&mut out, 0x00, 5, rel);
        self.table.insert(field)?;
        Ok(out)
    }

    /// Encode one field section for `stream_id`. Fields
    /// matching the static table become indexed
    /// representations; fields matching a dynamic entry
    /// become indexed representations while the
    /// potentially-blocked count stays within the
    /// limit; the rest are literals with a name
    /// reference when one exists. The Base is the
    /// insert count at encode time, so dynamic
    /// references are relative indices.
    pub fn encode_section(
        &mut self,
        stream_id: u64,
        fields: &[HeaderField6],
    ) -> EncodedSection7 {
        let base = self.table.insert_count();
        let mut body = Vec::new();
        let mut refs: Vec<u64> = Vec::new();
        let mut ric: u64 = 0;
        for field in fields {
            if let Some(index) = qpack_static_exact7(field) {
                encode_integer6(&mut body, 0xc0, 6, index as u64);
                continue;
            }
            let dynamic = self.table.find_exact(field);
            let referenceable = match dynamic {
                Some(abs) => {
                    abs < self.known_received_count
                        || self.potentially_blocked()
                            + usize::from(ric <= self.known_received_count)
                            <= self.max_blocked_streams
                }
                None => false,
            };
            if let (Some(abs), true) = (dynamic, referenceable) {
                let rel = base - abs - 1;
                encode_integer6(&mut body, 0x80, 6, rel);
                refs.push(abs);
                ric = ric.max(abs + 1);
                continue;
            }
            // Literal field line with name reference
            // (01NTxxxx) or literal name (001NHxxx). A
            // dynamic name reference is a dynamic
            // reference for blocking purposes, so the
            // blocked budget gates it the same way.
            let dynamic_name = self.table.find_name(&field.name).filter(|abs| {
                *abs < self.known_received_count
                    || self.potentially_blocked()
                        + usize::from(ric <= self.known_received_count)
                        <= self.max_blocked_streams
            });
            if let Some(index) = qpack_static_name7(&field.name) {
                encode_integer6(&mut body, 0x50, 4, index as u64);
            } else if let Some(abs) = dynamic_name {
                let rel = base - abs - 1;
                encode_integer6(&mut body, 0x40, 4, rel);
                refs.push(abs);
                ric = ric.max(abs + 1);
            } else {
                // Literal With Literal Name: 001NHxxx,
                // the name length a 3-bit prefixed
                // integer.
                encode_prefixed_string7(
                    &mut body,
                    0x20,
                    0x08,
                    3,
                    field.name.as_bytes(),
                );
            }
            encode_string7(&mut body, 0, field.value.as_bytes());
        }
        // Field section prefix: Required Insert Count
        // (8-bit prefix), then Sign + Delta Base (7-bit
        // prefix). Base >= RIC here because Base is the
        // insert count and RIC is one past a referenced
        // entry, so Sign is 0.
        let mut section = Vec::new();
        encode_integer6(
            &mut section,
            0,
            8,
            encode_required_insert_count7(ric, self.max_capacity),
        );
        encode_integer6(&mut section, 0, 7, base - ric);
        section.extend_from_slice(&body);
        let may_block = ric > self.known_received_count;
        self.outstanding.insert(stream_id, (ric, refs));
        EncodedSection7 {
            section,
            encoder_instructions: Vec::new(),
            required_insert_count: ric,
            may_block,
        }
    }

    /// Process decoder-stream instructions (RFC 9204
    /// section 4.4): Section Acknowledgment, Stream
    /// Cancellation, Insert Count Increment. Updates
    /// the Known Received Count and drops the
    /// references of finished streams.
    pub fn process_decoder_stream(&mut self, bytes: &[u8]) -> Result<(), NetworkError> {
        let mut pos = 0;
        while pos < bytes.len() {
            let first = bytes[pos];
            if first & 0x80 != 0 {
                let (stream_id, next) = decode_integer6(bytes, pos, 7)?;
                pos = next;
                if let Some((ric, _)) = self.outstanding.remove(&stream_id) {
                    self.known_received_count = self.known_received_count.max(ric);
                }
            } else if first & 0x40 != 0 {
                let (stream_id, next) = decode_integer6(bytes, pos, 6)?;
                pos = next;
                self.outstanding.remove(&stream_id);
            } else {
                let (increment, next) = decode_integer6(bytes, pos, 6)?;
                pos = next;
                if increment == 0 {
                    return Err(qpack_err("insert count increment of zero"));
                }
                self.known_received_count += increment;
                if self.known_received_count > self.table.insert_count() {
                    return Err(qpack_err(
                        "known received count past the insert count",
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Encode a Section Acknowledgment decoder instruction
/// (RFC 9204 section 4.4.1).
pub fn encode_section_ack7(stream_id: u64) -> Vec<u8> {
    let mut out = Vec::new();
    encode_integer6(&mut out, 0x80, 7, stream_id);
    out
}

/// Encode a Stream Cancellation decoder instruction
/// (RFC 9204 section 4.4.2).
pub fn encode_stream_cancel7(stream_id: u64) -> Vec<u8> {
    let mut out = Vec::new();
    encode_integer6(&mut out, 0x40, 6, stream_id);
    out
}

/// Encode an Insert Count Increment decoder
/// instruction (RFC 9204 section 4.4.3).
pub fn encode_insert_count_increment7(increment: u64) -> Vec<u8> {
    let mut out = Vec::new();
    encode_integer6(&mut out, 0x00, 6, increment);
    out
}

/// The outcome of decoding one field section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QpackDecode7 {
    /// The section decoded; the decoder should send a
    /// Section Acknowledgment for the stream.
    Decoded(Vec<HeaderField6>),
    /// The section needs dynamic entries the decoder
    /// has not received yet. It stays stored under its
    /// stream id until `retry_blocked` succeeds.
    Blocked { required_insert_count: u64 },
}

/// The QPACK decoder (RFC 9204 section 4.5). Encoder
/// instructions build the dynamic table; a field
/// section whose Required Insert Count is past the
/// decoder's insert count blocks until the missing
/// instructions arrive.
pub struct QpackDecoder7 {
    table: QpackTable7,
    max_capacity: usize,
    max_blocked_streams: usize,
    blocked: HashMap<u64, Vec<u8>>,
    /// Insert count already reported to the encoder
    /// through Insert Count Increments.
    reported_insert_count: u64,
}

impl QpackDecoder7 {
    pub fn new(max_capacity: usize, max_blocked_streams: usize) -> Self {
        Self {
            table: QpackTable7::new(0),
            max_capacity,
            max_blocked_streams,
            blocked: HashMap::new(),
            reported_insert_count: 0,
        }
    }

    pub fn table(&self) -> &QpackTable7 {
        &self.table
    }

    pub fn blocked_streams(&self) -> usize {
        self.blocked.len()
    }

    fn dynamic_at(&self, abs: u64) -> Result<HeaderField6, NetworkError> {
        self.table
            .get_absolute(abs)
            .cloned()
            .ok_or_else(|| qpack_err("reference to a dynamic entry not in the table"))
    }

    /// Process encoder-stream instructions (RFC 9204
    /// section 4.3): Set Dynamic Table Capacity,
    /// Insert With Name Reference, Insert With Literal
    /// Name, Duplicate. Returns the Insert Count
    /// Increment the decoder may send for the entries
    /// processed since the last report.
    pub fn process_encoder_stream(
        &mut self,
        bytes: &[u8],
    ) -> Result<Vec<u8>, NetworkError> {
        let mut pos = 0;
        while pos < bytes.len() {
            let first = bytes[pos];
            if first & 0x80 != 0 {
                // Insert With Name Reference: 1Txxxxxx.
                let is_static = first & 0x40 != 0;
                let (index, next) = decode_integer6(bytes, pos, 6)?;
                pos = next;
                let name = if is_static {
                    qpack_static7(index as usize)
                        .ok_or_else(|| qpack_err("static name index out of range"))?
                        .name
                } else {
                    let abs = self
                        .table
                        .insert_count()
                        .checked_sub(index + 1)
                        .ok_or_else(|| qpack_err("dynamic name index out of range"))?;
                    self.dynamic_at(abs)?.name
                };
                let (value, next) = decode_string7(bytes, pos)?;
                pos = next;
                let field = field_from_bytes7(name.into_bytes(), value)?;
                self.table.insert(field)?;
            } else if first & 0x40 != 0 {
                // Insert With Literal Name: 010Hxxxx.
                let huffman = first & 0x20 != 0;
                let (len, next) = decode_integer6(bytes, pos, 5)?;
                pos = next;
                let len = usize::try_from(len)
                    .map_err(|_| qpack_err("name literal too long"))?;
                let end = pos
                    .checked_add(len)
                    .ok_or_else(|| qpack_err("name literal too long"))?;
                let raw = bytes
                    .get(pos..end)
                    .ok_or_else(|| qpack_err("truncated name literal"))?;
                let name = if huffman {
                    huffman_decode6(raw)?
                } else {
                    raw.to_vec()
                };
                pos = end;
                let (value, next) = decode_string7(bytes, pos)?;
                pos = next;
                let field = field_from_bytes7(name, value)?;
                self.table.insert(field)?;
            } else if first & 0x20 != 0 {
                // Set Dynamic Table Capacity: 001xxxxx.
                let (capacity, next) = decode_integer6(bytes, pos, 5)?;
                pos = next;
                let capacity = usize::try_from(capacity)
                    .map_err(|_| qpack_err("capacity too large"))?;
                if capacity > self.max_capacity {
                    return Err(qpack_err("capacity past the advertised maximum"));
                }
                self.table.set_capacity(capacity);
            } else {
                // Duplicate: 000xxxxx.
                let (index, next) = decode_integer6(bytes, pos, 5)?;
                pos = next;
                let abs = self
                    .table
                    .insert_count()
                    .checked_sub(index + 1)
                    .ok_or_else(|| qpack_err("duplicate index out of range"))?;
                let field = self.dynamic_at(abs)?;
                self.table.insert(field)?;
            }
        }
        let increment = self.table.insert_count() - self.reported_insert_count;
        if increment > 0 {
            self.reported_insert_count = self.table.insert_count();
            Ok(encode_insert_count_increment7(increment))
        } else {
            Ok(Vec::new())
        }
    }

    /// Decode one field section. A section needing
    /// entries past the decoder's insert count is
    /// stored as blocked (refused when the blocked
    /// count would pass the advertised limit, RFC 9204
    /// section 2.2.1).
    pub fn decode_section(
        &mut self,
        stream_id: u64,
        bytes: &[u8],
    ) -> Result<QpackDecode7, NetworkError> {
        match self.try_decode(bytes)? {
            QpackDecode7::Blocked { .. } => {
                if !self.blocked.contains_key(&stream_id)
                    && self.blocked.len() >= self.max_blocked_streams
                {
                    return Err(qpack_err("more blocked streams than advertised"));
                }
                let outcome = self.try_decode(bytes)?;
                self.blocked.insert(stream_id, bytes.to_vec());
                Ok(outcome)
            }
            decoded => {
                self.blocked.remove(&stream_id);
                Ok(decoded)
            }
        }
    }

    /// Retry a blocked section after encoder-stream
    /// instructions arrive.
    pub fn retry_blocked(
        &mut self,
        stream_id: u64,
    ) -> Result<Option<QpackDecode7>, NetworkError> {
        let Some(bytes) = self.blocked.get(&stream_id).cloned() else {
            return Ok(None);
        };
        match self.try_decode(&bytes)? {
            QpackDecode7::Decoded(fields) => {
                self.blocked.remove(&stream_id);
                Ok(Some(QpackDecode7::Decoded(fields)))
            }
            blocked => Ok(Some(blocked)),
        }
    }

    fn try_decode(&self, bytes: &[u8]) -> Result<QpackDecode7, NetworkError> {
        let (encoded_ric, pos) = decode_integer6(bytes, 0, 8)?;
        let ric = decode_required_insert_count7(
            encoded_ric,
            self.table.insert_count(),
            self.max_capacity,
        )?;
        let first = *bytes
            .get(pos)
            .ok_or_else(|| qpack_err("truncated field section prefix"))?;
        let sign = first & 0x80 != 0;
        let (delta, mut pos) = decode_integer6(bytes, pos, 7)?;
        let base = if sign {
            ric.checked_sub(delta + 1)
                .ok_or_else(|| qpack_err("base below zero"))?
        } else {
            ric + delta
        };
        if ric > self.table.insert_count() {
            return Ok(QpackDecode7::Blocked {
                required_insert_count: ric,
            });
        }
        let mut fields = Vec::new();
        while pos < bytes.len() {
            let first = bytes[pos];
            if first & 0x80 != 0 {
                // Indexed Field Line: 1Txxxxxx.
                let is_static = first & 0x40 != 0;
                let (index, next) = decode_integer6(bytes, pos, 6)?;
                pos = next;
                let field = if is_static {
                    qpack_static7(index as usize)
                        .ok_or_else(|| qpack_err("static index out of range"))?
                } else {
                    let abs = base
                        .checked_sub(index + 1)
                        .ok_or_else(|| qpack_err("dynamic index out of range"))?;
                    self.dynamic_at(abs)?
                };
                fields.push(field);
            } else if first & 0x40 != 0 {
                // Literal With Name Reference: 01NTxxxx.
                let is_static = first & 0x10 != 0;
                let (index, next) = decode_integer6(bytes, pos, 4)?;
                pos = next;
                let name = if is_static {
                    qpack_static7(index as usize)
                        .ok_or_else(|| qpack_err("static name index out of range"))?
                        .name
                } else {
                    let abs = base
                        .checked_sub(index + 1)
                        .ok_or_else(|| qpack_err("dynamic name index out of range"))?;
                    self.dynamic_at(abs)?.name
                };
                let (value, next) = decode_string7(bytes, pos)?;
                pos = next;
                fields.push(field_from_bytes7(name.into_bytes(), value)?);
            } else if first & 0x20 != 0 {
                // Literal With Literal Name: 001NHxxx.
                let huffman = first & 0x08 != 0;
                let (len, next) = decode_integer6(bytes, pos, 3)?;
                pos = next;
                let len = usize::try_from(len)
                    .map_err(|_| qpack_err("name literal too long"))?;
                let end = pos
                    .checked_add(len)
                    .ok_or_else(|| qpack_err("name literal too long"))?;
                let raw = bytes
                    .get(pos..end)
                    .ok_or_else(|| qpack_err("truncated name literal"))?;
                let name = if huffman {
                    huffman_decode6(raw)?
                } else {
                    raw.to_vec()
                };
                pos = end;
                let (value, next) = decode_string7(bytes, pos)?;
                pos = next;
                fields.push(field_from_bytes7(name, value)?);
            } else if first & 0x10 != 0 {
                // Indexed With Post-Base Index: 0001xxxx.
                let (index, next) = decode_integer6(bytes, pos, 4)?;
                pos = next;
                fields.push(self.dynamic_at(base + index)?);
            } else {
                // Literal With Post-Base Name Reference:
                // 0000Nxxx.
                let (index, next) = decode_integer6(bytes, pos, 3)?;
                pos = next;
                let name = self.dynamic_at(base + index)?.name;
                let (value, next) = decode_string7(bytes, pos)?;
                pos = next;
                fields.push(field_from_bytes7(name.into_bytes(), value)?);
            }
        }
        Ok(QpackDecode7::Decoded(fields))
    }
}

// ---------------------------------------------------------------------
// WebSocket protocol validation (RFC 6455)
// ---------------------------------------------------------------------

/// One parsed WebSocket frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsFrame7 {
    pub fin: bool,
    pub rsv: u8,
    pub opcode: u8,
    pub masked: bool,
    /// Payload with the masking key already applied.
    pub payload: Vec<u8>,
}

/// Parse one frame from the front of `bytes`. Returns
/// the frame and the bytes consumed, or `Ok(None)`
/// when more bytes are needed. The payload length
/// must use the minimal encoding (RFC 6455 section
/// 5.2); a longer form than the length needs is an
/// error, as is a 64-bit length with the top bit set.
pub fn parse_ws_frame7(bytes: &[u8]) -> Result<Option<(WsFrame7, usize)>, NetworkError> {
    if bytes.len() < 2 {
        return Ok(None);
    }
    let b0 = bytes[0];
    let b1 = bytes[1];
    let fin = b0 & 0x80 != 0;
    let rsv = (b0 >> 4) & 0x07;
    let opcode = b0 & 0x0f;
    let masked = b1 & 0x80 != 0;
    let len7 = b1 & 0x7f;
    let mut pos = 2usize;
    let payload_len: u64 = match len7 {
        126 => {
            if bytes.len() < pos + 2 {
                return Ok(None);
            }
            let len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as u64;
            pos += 2;
            if len < 126 {
                return Err(NetworkError::WebSocket(
                    "non-minimal payload length encoding".to_string(),
                ));
            }
            len
        }
        127 => {
            if bytes.len() < pos + 8 {
                return Ok(None);
            }
            let len = u64::from_be_bytes(bytes[pos..pos + 8].try_into().unwrap());
            pos += 8;
            if len & (1u64 << 63) != 0 {
                return Err(NetworkError::WebSocket(
                    "payload length with the top bit set".to_string(),
                ));
            }
            if len <= 0xffff {
                return Err(NetworkError::WebSocket(
                    "non-minimal payload length encoding".to_string(),
                ));
            }
            len
        }
        n => n as u64,
    };
    let mask_key = if masked {
        if bytes.len() < pos + 4 {
            return Ok(None);
        }
        let key = [bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]];
        pos += 4;
        Some(key)
    } else {
        None
    };
    let payload_len = usize::try_from(payload_len)
        .map_err(|_| NetworkError::WebSocket("payload too large".to_string()))?;
    if bytes.len() < pos + payload_len {
        return Ok(None);
    }
    let mut payload = bytes[pos..pos + payload_len].to_vec();
    if let Some(key) = mask_key {
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= key[i % 4];
        }
    }
    Ok(Some((
        WsFrame7 {
            fin,
            rsv,
            opcode,
            masked,
            payload,
        },
        pos + payload_len,
    )))
}

/// Incremental UTF-8 validation across chunk
/// boundaries: feed bytes as they arrive; a sequence
/// split across chunks validates when its tail lands.
/// Overlong forms, surrogates, and code points past
/// U+10FFFF are refused.
#[derive(Debug, Clone, Default)]
pub struct Utf8Stream7 {
    /// Continuation bytes still expected.
    remaining: u8,
    /// Code point accumulated so far.
    acc: u32,
    /// Smallest legal code point for this sequence
    /// length (the overlong floor).
    floor: u32,
}

impl Utf8Stream7 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Result<(), NetworkError> {
        for &byte in bytes {
            if self.remaining == 0 {
                match byte {
                    0x00..=0x7f => {}
                    0xc2..=0xdf => {
                        self.remaining = 1;
                        self.acc = (byte & 0x1f) as u32;
                        self.floor = 0x80;
                    }
                    0xe0..=0xef => {
                        self.remaining = 2;
                        self.acc = (byte & 0x0f) as u32;
                        self.floor = 0x800;
                    }
                    0xf0..=0xf4 => {
                        self.remaining = 3;
                        self.acc = (byte & 0x07) as u32;
                        self.floor = 0x10000;
                    }
                    _ => {
                        return Err(NetworkError::WebSocket(
                            "invalid UTF-8 lead byte".to_string(),
                        ));
                    }
                }
            } else {
                if byte & 0xc0 != 0x80 {
                    return Err(NetworkError::WebSocket(
                        "invalid UTF-8 continuation byte".to_string(),
                    ));
                }
                self.acc = (self.acc << 6) | (byte & 0x3f) as u32;
                self.remaining -= 1;
                if self.remaining == 0 {
                    if self.acc < self.floor {
                        return Err(NetworkError::WebSocket(
                            "overlong UTF-8 encoding".to_string(),
                        ));
                    }
                    if (0xd800..0xe000).contains(&self.acc) {
                        return Err(NetworkError::WebSocket(
                            "UTF-8 encoding of a surrogate".to_string(),
                        ));
                    }
                    if self.acc > 0x10ffff {
                        return Err(NetworkError::WebSocket(
                            "UTF-8 code point past U+10FFFF".to_string(),
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// True when no partial sequence is outstanding.
    pub fn is_complete(&self) -> bool {
        self.remaining == 0
    }
}

/// Which end of the connection the validator sits on:
/// frames from a client must be masked, frames from a
/// server must not be (RFC 6455 section 5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsPeer7 {
    Client,
    Server,
}

/// A validated WebSocket event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsEvent7 {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close { code: u16, reason: String },
}

const WS_OP_CONTINUATION: u8 = 0;
const WS_OP_TEXT: u8 = 1;
const WS_OP_BINARY: u8 = 2;
const WS_OP_CLOSE: u8 = 8;
const WS_OP_PING: u8 = 9;
const WS_OP_PONG: u8 = 10;

/// Close codes that must not appear on the wire (RFC
/// 6455 section 7.4): 1004 reserved, 1005/1006/1015
/// are local-only indicators.
fn ws_close_code_legal7(code: u16) -> bool {
    matches!(code, 1000..=1014 | 3000..=4999) && !matches!(code, 1004 | 1005 | 1006)
}

/// A WebSocket frame-stream validator. Feed raw bytes
/// as they arrive; complete validated events come
/// back. Beyond the frame codec it enforces: RSV bits
/// clear (no extension negotiated), masking by peer
/// role, control frames unfragmented and at most 125
/// bytes, fragmentation state (continuation only
/// inside a fragmented message, no new data frame
/// mid-message), text messages valid UTF-8 across
/// fragment boundaries, and close frames carrying a
/// legal code and a UTF-8 reason. After a close
/// event, further frames are refused.
pub struct WsValidator7 {
    peer: WsPeer7,
    buffer: Vec<u8>,
    fragment_opcode: Option<u8>,
    fragment_data: Vec<u8>,
    utf8: Utf8Stream7,
    closed: bool,
    frames_seen: u64,
    messages_seen: u64,
}

impl WsValidator7 {
    pub fn new(peer: WsPeer7) -> Self {
        Self {
            peer,
            buffer: Vec::new(),
            fragment_opcode: None,
            fragment_data: Vec::new(),
            utf8: Utf8Stream7::new(),
            closed: false,
            frames_seen: 0,
            messages_seen: 0,
        }
    }

    pub fn frames_seen(&self) -> u64 {
        self.frames_seen
    }

    pub fn messages_seen(&self) -> u64 {
        self.messages_seen
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Feed bytes; returns every event completed by
    /// them. A protocol violation is an error and the
    /// validator should be discarded.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<WsEvent7>, NetworkError> {
        self.buffer.extend_from_slice(bytes);
        let mut events = Vec::new();
        loop {
            let Some((frame, consumed)) = parse_ws_frame7(&self.buffer)? else {
                break;
            };
            self.buffer.drain(..consumed);
            if let Some(event) = self.accept(frame)? {
                events.push(event);
            }
        }
        Ok(events)
    }

    fn accept(&mut self, frame: WsFrame7) -> Result<Option<WsEvent7>, NetworkError> {
        let err = |msg: &str| NetworkError::WebSocket(msg.to_string());
        if self.closed {
            return Err(err("frame received after close"));
        }
        self.frames_seen += 1;
        if frame.rsv != 0 {
            return Err(err("RSV bits set without a negotiated extension"));
        }
        match self.peer {
            WsPeer7::Client if !frame.masked => {
                return Err(err("unmasked frame from a client"));
            }
            WsPeer7::Server if frame.masked => {
                return Err(err("masked frame from a server"));
            }
            _ => {}
        }
        match frame.opcode {
            WS_OP_CONTINUATION => {
                let Some(opcode) = self.fragment_opcode else {
                    return Err(err("continuation frame with no message in progress"));
                };
                if opcode == WS_OP_TEXT {
                    self.utf8.feed(&frame.payload)?;
                }
                self.fragment_data.extend_from_slice(&frame.payload);
                if frame.fin {
                    self.fragment_opcode = None;
                    let data = std::mem::take(&mut self.fragment_data);
                    self.messages_seen += 1;
                    if opcode == WS_OP_TEXT {
                        if !self.utf8.is_complete() {
                            return Err(err("text message ends mid UTF-8 sequence"));
                        }
                        self.utf8 = Utf8Stream7::new();
                        let text = String::from_utf8(data)
                            .map_err(|_| err("text message is not valid UTF-8"))?;
                        Ok(Some(WsEvent7::Text(text)))
                    } else {
                        Ok(Some(WsEvent7::Binary(data)))
                    }
                } else {
                    Ok(None)
                }
            }
            WS_OP_TEXT | WS_OP_BINARY => {
                if self.fragment_opcode.is_some() {
                    return Err(err("data frame inside a fragmented message"));
                }
                if frame.fin {
                    self.messages_seen += 1;
                    if frame.opcode == WS_OP_TEXT {
                        let mut utf8 = Utf8Stream7::new();
                        utf8.feed(&frame.payload)?;
                        if !utf8.is_complete() {
                            return Err(err("text message ends mid UTF-8 sequence"));
                        }
                        let text = String::from_utf8(frame.payload)
                            .map_err(|_| err("text message is not valid UTF-8"))?;
                        Ok(Some(WsEvent7::Text(text)))
                    } else {
                        Ok(Some(WsEvent7::Binary(frame.payload)))
                    }
                } else {
                    self.fragment_opcode = Some(frame.opcode);
                    self.utf8 = Utf8Stream7::new();
                    if frame.opcode == WS_OP_TEXT {
                        self.utf8.feed(&frame.payload)?;
                    }
                    self.fragment_data = frame.payload;
                    Ok(None)
                }
            }
            WS_OP_CLOSE | WS_OP_PING | WS_OP_PONG => {
                if !frame.fin {
                    return Err(err("fragmented control frame"));
                }
                if frame.payload.len() > 125 {
                    return Err(err("control frame payload over 125 bytes"));
                }
                match frame.opcode {
                    WS_OP_PING => Ok(Some(WsEvent7::Ping(frame.payload))),
                    WS_OP_PONG => Ok(Some(WsEvent7::Pong(frame.payload))),
                    _ => {
                        self.closed = true;
                        if frame.payload.len() == 1 {
                            return Err(err("close frame with a 1-byte payload"));
                        }
                        if frame.payload.is_empty() {
                            return Ok(Some(WsEvent7::Close {
                                code: 1005,
                                reason: String::new(),
                            }));
                        }
                        let code = u16::from_be_bytes([frame.payload[0], frame.payload[1]]);
                        if !ws_close_code_legal7(code) {
                            return Err(err("close code must not appear on the wire"));
                        }
                        let mut utf8 = Utf8Stream7::new();
                        utf8.feed(&frame.payload[2..])?;
                        if !utf8.is_complete() {
                            return Err(err("close reason ends mid UTF-8 sequence"));
                        }
                        let reason = String::from_utf8(frame.payload[2..].to_vec())
                            .map_err(|_| err("close reason is not valid UTF-8"))?;
                        Ok(Some(WsEvent7::Close { code, reason }))
                    }
                }
            }
            _ => Err(err("reserved opcode")),
        }
    }
}

// ---------------------------------------------------------------------
// DNS wire format (RFC 1035) and DNS-over-HTTPS (RFC 8484)
// ---------------------------------------------------------------------

/// DNS record types this round decodes structurally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DnsType7 {
    A,
    Ns,
    Cname,
    Soa,
    Ptr,
    Mx,
    Txt,
    Aaaa,
    Srv,
    Other(u16),
}

impl DnsType7 {
    pub fn from_code(code: u16) -> Self {
        match code {
            1 => Self::A,
            2 => Self::Ns,
            5 => Self::Cname,
            6 => Self::Soa,
            12 => Self::Ptr,
            15 => Self::Mx,
            16 => Self::Txt,
            28 => Self::Aaaa,
            33 => Self::Srv,
            other => Self::Other(other),
        }
    }

    pub fn code(&self) -> u16 {
        match self {
            Self::A => 1,
            Self::Ns => 2,
            Self::Cname => 5,
            Self::Soa => 6,
            Self::Ptr => 12,
            Self::Mx => 15,
            Self::Txt => 16,
            Self::Aaaa => 28,
            Self::Srv => 33,
            Self::Other(code) => *code,
        }
    }
}

/// Decoded RDATA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DnsData7 {
    A([u8; 4]),
    Aaaa([u8; 16]),
    Name(String),
    Mx {
        preference: u16,
        exchange: String,
    },
    Soa {
        mname: String,
        rname: String,
        serial: u32,
        refresh: i32,
        retry: i32,
        expire: i32,
        minimum: u32,
    },
    Srv {
        priority: u16,
        weight: u16,
        port: u16,
        target: String,
    },
    Txt(Vec<String>),
    Raw(Vec<u8>),
}

/// One question-section entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsQuestion7 {
    pub name: String,
    pub qtype: DnsType7,
    pub qclass: u16,
}

/// One resource record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsRecord7 {
    pub name: String,
    pub rtype: DnsType7,
    pub class: u16,
    pub ttl: u32,
    pub data: DnsData7,
}

/// A parsed DNS message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsMessage7 {
    pub id: u16,
    pub is_response: bool,
    pub opcode: u8,
    pub authoritative: bool,
    pub truncated: bool,
    pub recursion_desired: bool,
    pub recursion_available: bool,
    pub rcode: u8,
    pub questions: Vec<DnsQuestion7>,
    pub answers: Vec<DnsRecord7>,
    pub authorities: Vec<DnsRecord7>,
    pub additionals: Vec<DnsRecord7>,
}

impl DnsMessage7 {
    /// Answer records of one type, in wire order.
    pub fn answers_of(&self, rtype: DnsType7) -> Vec<&DnsRecord7> {
        self.answers.iter().filter(|r| r.rtype == rtype).collect()
    }

    /// The A addresses in the answer section.
    pub fn a_addresses(&self) -> Vec<[u8; 4]> {
        self.answers
            .iter()
            .filter_map(|r| match r.data {
                DnsData7::A(addr) => Some(addr),
                _ => None,
            })
            .collect()
    }
}

fn dns_err(msg: &str) -> NetworkError {
    NetworkError::Transport(format!("dns: {msg}"))
}

/// Encode a domain name as length-prefixed labels.
/// Labels are at most 63 bytes, the whole name at
/// most 255 wire bytes, and labels use letters,
/// digits, and hyphens (RFC 1035 section 2.3.1). A
/// trailing dot is accepted and means the root.
pub fn encode_dns_name7(name: &str) -> Result<Vec<u8>, NetworkError> {
    let name = name.strip_suffix('.').unwrap_or(name);
    let mut out = Vec::new();
    if !name.is_empty() {
        for label in name.split('.') {
            if label.is_empty() {
                return Err(dns_err("empty label in domain name"));
            }
            if label.len() > 63 {
                return Err(dns_err("label over 63 bytes"));
            }
            if !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                return Err(dns_err("label byte outside letters, digits, hyphen"));
            }
            out.push(label.len() as u8);
            out.extend_from_slice(label.as_bytes());
        }
    }
    out.push(0);
    if out.len() > 255 {
        return Err(dns_err("domain name over 255 wire bytes"));
    }
    Ok(out)
}

/// Encode a one-question DNS query (RFC 1035 section
/// 4.1): RD set when `recursion_desired`, class IN.
pub fn encode_dns_query7(
    id: u16,
    name: &str,
    qtype: DnsType7,
    recursion_desired: bool,
) -> Result<Vec<u8>, NetworkError> {
    let mut out = Vec::new();
    out.extend_from_slice(&id.to_be_bytes());
    let flags: u16 = if recursion_desired { 0x0100 } else { 0 };
    out.extend_from_slice(&flags.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&encode_dns_name7(name)?);
    out.extend_from_slice(&qtype.code().to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    Ok(out)
}

/// Decode a possibly-compressed name at `pos`.
/// Returns the dotted name and the position after the
/// name at its original site (after the first pointer
/// when one was followed). Pointer loops and jumps
/// past the message end are errors; at most 32 jumps.
fn decode_dns_name7(msg: &[u8], pos: usize) -> Result<(String, usize), NetworkError> {
    let mut labels: Vec<String> = Vec::new();
    let mut cursor = pos;
    let mut after: Option<usize> = None;
    let mut jumps = 0usize;
    let mut visited: Vec<usize> = Vec::new();
    loop {
        let len = *msg
            .get(cursor)
            .ok_or_else(|| dns_err("name runs past the message end"))?;
        match len & 0xc0 {
            0xc0 => {
                let second = *msg
                    .get(cursor + 1)
                    .ok_or_else(|| dns_err("truncated compression pointer"))?;
                let target = (((len & 0x3f) as usize) << 8) | second as usize;
                if after.is_none() {
                    after = Some(cursor + 2);
                }
                jumps += 1;
                if jumps > 32 || visited.contains(&target) {
                    return Err(dns_err("compression pointer loop"));
                }
                visited.push(target);
                cursor = target;
            }
            0x00 => {
                if len == 0 {
                    return Ok((labels.join("."), after.unwrap_or(cursor + 1)));
                }
                let start = cursor + 1;
                let end = start + len as usize;
                let label = msg
                    .get(start..end)
                    .ok_or_else(|| dns_err("label runs past the message end"))?;
                labels.push(
                    String::from_utf8(label.to_vec())
                        .map_err(|_| dns_err("label is not valid UTF-8"))?,
                );
                cursor = end;
            }
            _ => return Err(dns_err("reserved label type bits")),
        }
    }
}

fn read_u16_7(msg: &[u8], pos: usize) -> Result<u16, NetworkError> {
    let bytes = msg
        .get(pos..pos + 2)
        .ok_or_else(|| dns_err("message truncated"))?;
    Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn read_u32_7(msg: &[u8], pos: usize) -> Result<u32, NetworkError> {
    let bytes = msg
        .get(pos..pos + 4)
        .ok_or_else(|| dns_err("message truncated"))?;
    Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn parse_dns_record7(msg: &[u8], pos: usize) -> Result<(DnsRecord7, usize), NetworkError> {
    let (name, mut pos) = decode_dns_name7(msg, pos)?;
    let rtype = DnsType7::from_code(read_u16_7(msg, pos)?);
    let class = read_u16_7(msg, pos + 2)?;
    let ttl = read_u32_7(msg, pos + 4)?;
    let rdlen = read_u16_7(msg, pos + 8)? as usize;
    pos += 10;
    let rdata_end = pos
        .checked_add(rdlen)
        .filter(|end| *end <= msg.len())
        .ok_or_else(|| dns_err("rdata runs past the message end"))?;
    let data = match rtype {
        DnsType7::A => {
            if rdlen != 4 {
                return Err(dns_err("A record with rdlength other than 4"));
            }
            let mut addr = [0u8; 4];
            addr.copy_from_slice(&msg[pos..pos + 4]);
            DnsData7::A(addr)
        }
        DnsType7::Aaaa => {
            if rdlen != 16 {
                return Err(dns_err("AAAA record with rdlength other than 16"));
            }
            let mut addr = [0u8; 16];
            addr.copy_from_slice(&msg[pos..pos + 16]);
            DnsData7::Aaaa(addr)
        }
        DnsType7::Ns | DnsType7::Cname | DnsType7::Ptr => {
            let (target, _) = decode_dns_name7(msg, pos)?;
            DnsData7::Name(target)
        }
        DnsType7::Mx => {
            let preference = read_u16_7(msg, pos)?;
            let (exchange, _) = decode_dns_name7(msg, pos + 2)?;
            DnsData7::Mx {
                preference,
                exchange,
            }
        }
        DnsType7::Soa => {
            let (mname, next) = decode_dns_name7(msg, pos)?;
            let (rname, next) = decode_dns_name7(msg, next)?;
            DnsData7::Soa {
                mname,
                rname,
                serial: read_u32_7(msg, next)?,
                refresh: read_u32_7(msg, next + 4)? as i32,
                retry: read_u32_7(msg, next + 8)? as i32,
                expire: read_u32_7(msg, next + 12)? as i32,
                minimum: read_u32_7(msg, next + 16)?,
            }
        }
        DnsType7::Srv => {
            let priority = read_u16_7(msg, pos)?;
            let weight = read_u16_7(msg, pos + 2)?;
            let port = read_u16_7(msg, pos + 4)?;
            let (target, _) = decode_dns_name7(msg, pos + 6)?;
            DnsData7::Srv {
                priority,
                weight,
                port,
                target,
            }
        }
        DnsType7::Txt => {
            let mut strings = Vec::new();
            let mut cursor = pos;
            while cursor < rdata_end {
                let len = msg[cursor] as usize;
                cursor += 1;
                let end = cursor + len;
                if end > rdata_end {
                    return Err(dns_err("TXT string runs past the record"));
                }
                strings.push(
                    String::from_utf8(msg[cursor..end].to_vec())
                        .map_err(|_| dns_err("TXT string is not valid UTF-8"))?,
                );
                cursor = end;
            }
            DnsData7::Txt(strings)
        }
        DnsType7::Other(_) => DnsData7::Raw(msg[pos..rdata_end].to_vec()),
    };
    Ok((
        DnsRecord7 {
            name,
            rtype,
            class,
            ttl,
            data,
        },
        rdata_end,
    ))
}

/// Parse a DNS message (RFC 1035 section 4.1): header
/// flags, questions, and the three record sections,
/// with name compression throughout.
pub fn parse_dns_message7(msg: &[u8]) -> Result<DnsMessage7, NetworkError> {
    if msg.len() < 12 {
        return Err(dns_err("message shorter than the 12-byte header"));
    }
    let id = read_u16_7(msg, 0)?;
    let flags = read_u16_7(msg, 2)?;
    let qd = read_u16_7(msg, 4)? as usize;
    let an = read_u16_7(msg, 6)? as usize;
    let ns = read_u16_7(msg, 8)? as usize;
    let ar = read_u16_7(msg, 10)? as usize;
    let mut pos = 12usize;
    let mut questions = Vec::new();
    for _ in 0..qd {
        let (name, next) = decode_dns_name7(msg, pos)?;
        pos = next;
        let qtype = DnsType7::from_code(read_u16_7(msg, pos)?);
        let qclass = read_u16_7(msg, pos + 2)?;
        pos += 4;
        questions.push(DnsQuestion7 {
            name,
            qtype,
            qclass,
        });
    }
    let mut parse_section = |count: usize| -> Result<Vec<DnsRecord7>, NetworkError> {
        let mut records = Vec::new();
        for _ in 0..count {
            let (record, next) = parse_dns_record7(msg, pos)?;
            pos = next;
            records.push(record);
        }
        Ok(records)
    };
    let answers = parse_section(an)?;
    let authorities = parse_section(ns)?;
    let additionals = parse_section(ar)?;
    Ok(DnsMessage7 {
        id,
        is_response: flags & 0x8000 != 0,
        opcode: ((flags >> 11) & 0x0f) as u8,
        authoritative: flags & 0x0400 != 0,
        truncated: flags & 0x0200 != 0,
        recursion_desired: flags & 0x0100 != 0,
        recursion_available: flags & 0x0080 != 0,
        rcode: (flags & 0x000f) as u8,
        questions,
        answers,
        authorities,
        additionals,
    })
}

/// The DoH media type (RFC 8484 section 4.1).
pub const DOH_CONTENT_TYPE7: &str = "application/dns-message";

/// Parse a DNS-over-HTTPS response body, checking it
/// answers the query that was sent: response bit set
/// and the id matching (RFC 8484 section 4.2.1 puts
/// the wire message in the HTTP body unchanged).
pub fn parse_doh_response7(body: &[u8], query_id: u16) -> Result<DnsMessage7, NetworkError> {
    let message = parse_dns_message7(body)?;
    if !message.is_response {
        return Err(dns_err("DoH body is a query, not a response"));
    }
    if message.id != query_id {
        return Err(dns_err("DoH response id does not match the query"));
    }
    Ok(message)
}

// ---------------------------------------------------------------------
// Proxy CONNECT and Digest authentication (RFC 9110, RFC 7616)
// ---------------------------------------------------------------------

/// MD5 (RFC 1321), needed for Digest authentication.
/// Returns the 16-byte digest.
pub fn md5_7(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14,
        20, 5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11,
        16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let mut a0: u32 = 0x67452301;
    let mut b0: u32 = 0xefcdab89;
    let mut c0: u32 = 0x98badcfe;
    let mut d0: u32 = 0x10325476;
    let mut padded = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_le_bytes());
    for chunk in padded.chunks_exact(64) {
        let mut m = [0u32; 16];
        for (i, word) in m.iter_mut().enumerate() {
            *word = u32::from_le_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let tmp = f
                .wrapping_add(a)
                .wrapping_add(K[i])
                .wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(tmp.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

/// Lowercase hex of the MD5 digest.
pub fn md5_hex7(data: &[u8]) -> String {
    md5_7(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// Build a CONNECT request for `authority` (host:port)
/// with a Host header and any extra headers.
pub fn build_connect7(authority: &str, extra_headers: &[(String, String)]) -> Vec<u8> {
    let mut out = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    for (name, value) in extra_headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str("\r\n");
    out.into_bytes()
}

/// One Proxy-Authenticate challenge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyChallenge7 {
    Basic { realm: Option<String> },
    Digest(DigestChallenge7),
    Other(String),
}

/// A Digest challenge (RFC 7616 section 3.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestChallenge7 {
    pub realm: String,
    pub nonce: String,
    pub qop: Option<String>,
    pub algorithm: String,
    pub opaque: Option<String>,
    pub stale: bool,
}

/// The outcome of a CONNECT response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectOutcome7 {
    /// 2xx: the tunnel is open; bytes after the header
    /// block belong to the tunneled protocol.
    Established { status: u16, tunnel_offset: usize },
    /// 407: the proxy wants credentials.
    AuthRequired { challenges: Vec<ProxyChallenge7> },
    /// Any other status.
    Refused { status: u16 },
}

/// Parse a CONNECT response head. Returns the outcome;
/// for `Established`, `tunnel_offset` is where the
/// tunneled byte stream begins in `bytes`.
pub fn parse_connect_response7(bytes: &[u8]) -> Result<ConnectOutcome7, NetworkError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| NetworkError::Transport("proxy response is not UTF-8".to_string()))?;
    let head_end = text
        .find("\r\n\r\n")
        .ok_or_else(|| NetworkError::Transport("proxy response head incomplete".to_string()))?;
    let head = &text[..head_end];
    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| NetworkError::Transport("proxy response has no status line".to_string()))?;
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") {
        return Err(NetworkError::Transport(
            "proxy response status line is not HTTP".to_string(),
        ));
    }
    let status: u16 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| NetworkError::Transport("proxy response has no status code".to_string()))?;
    if (200..300).contains(&status) {
        return Ok(ConnectOutcome7::Established {
            status,
            tunnel_offset: head_end + 4,
        });
    }
    if status != 407 {
        return Ok(ConnectOutcome7::Refused { status });
    }
    let mut challenges = Vec::new();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("proxy-authenticate") {
            challenges.extend(parse_challenges7(value.trim()));
        }
    }
    Ok(ConnectOutcome7::AuthRequired { challenges })
}

/// Parse one Proxy-Authenticate header value, which
/// may carry several challenges. Digest parameters
/// are auth-param pairs; quoted strings may contain
/// commas.
pub fn parse_challenges7(value: &str) -> Vec<ProxyChallenge7> {
    let mut challenges = Vec::new();
    let mut rest = value.trim();
    while !rest.is_empty() {
        let (scheme, after) = match rest.split_once(|c: char| c.is_whitespace()) {
            Some((scheme, after)) => (scheme, after.trim_start()),
            None => (rest, ""),
        };
        if scheme.eq_ignore_ascii_case("basic") {
            let (params, next) = take_auth_params7(after);
            let realm = params
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("realm"))
                .map(|(_, v)| v.clone());
            challenges.push(ProxyChallenge7::Basic { realm });
            rest = next;
        } else if scheme.eq_ignore_ascii_case("digest") {
            let (params, next) = take_auth_params7(after);
            let get = |key: &str| {
                params
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(key))
                    .map(|(_, v)| v.clone())
            };
            challenges.push(ProxyChallenge7::Digest(DigestChallenge7 {
                realm: get("realm").unwrap_or_default(),
                nonce: get("nonce").unwrap_or_default(),
                qop: get("qop"),
                algorithm: get("algorithm").unwrap_or_else(|| "MD5".to_string()),
                opaque: get("opaque"),
                stale: get("stale")
                    .map(|v| v.eq_ignore_ascii_case("true"))
                    .unwrap_or(false),
            }));
            rest = next;
        } else {
            challenges.push(ProxyChallenge7::Other(scheme.to_string()));
            let (_, next) = take_auth_params7(after);
            rest = next;
        }
        rest = rest.trim_start_matches(',').trim_start();
    }
    challenges
}

/// Take the auth-param list at the front of `text`:
/// comma-separated name=value pairs, values quoted or
/// token. Stops at a token that starts a new
/// challenge (a bare scheme word followed by
/// parameters of its own is ambiguous; the stop rule
/// is a token with no `=` before the next comma at
/// the top level).
fn take_auth_params7(text: &str) -> (Vec<(String, String)>, &str) {
    let mut params = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return (params, rest);
        }
        // A new challenge starts with a scheme token
        // that is not followed by '='.
        let token_end = rest
            .find(|c: char| c == '=' || c == ',' || c.is_whitespace())
            .unwrap_or(rest.len());
        let token = &rest[..token_end];
        let after_token = rest[token_end..].trim_start();
        if !after_token.starts_with('=') {
            return (params, rest);
        }
        let value_start = after_token[1..].trim_start();
        let (value, next) = if let Some(stripped) = value_start.strip_prefix('"') {
            match stripped.find('"') {
                Some(end) => (
                    stripped[..end].to_string(),
                    stripped[end + 1..].trim_start(),
                ),
                None => (stripped.to_string(), ""),
            }
        } else {
            let end = value_start.find(',').unwrap_or(value_start.len());
            (
                value_start[..end].trim().to_string(),
                &value_start[end..],
            )
        };
        params.push((token.to_string(), value));
        rest = next.trim_start_matches(',').trim_start();
        if rest.is_empty() {
            return (params, rest);
        }
    }
}

/// The Proxy-Authorization value for Basic.
pub fn basic_proxy_auth7(username: &str, password: &str) -> String {
    format!(
        "Basic {}",
        base64_encode(format!("{username}:{password}").as_bytes())
    )
}

/// Compute the Digest response and build the
/// Proxy-Authorization header value (RFC 7616
/// section 3.4.1). `qop` picks "auth" when the
/// challenge offers it; without qop the legacy
/// RFC 2069 form is used. MD5 and MD5-sess are
/// supported; other algorithms are refused.
pub fn digest_proxy_auth7(
    challenge: &DigestChallenge7,
    username: &str,
    password: &str,
    method: &str,
    uri: &str,
    nonce_count: u32,
    cnonce: &str,
) -> Result<String, NetworkError> {
    let algorithm = challenge.algorithm.to_ascii_uppercase();
    let ha1 = match algorithm.as_str() {
        "MD5" => md5_hex7(format!("{username}:{}:{password}", challenge.realm).as_bytes()),
        "MD5-SESS" => {
            let base = md5_hex7(format!("{username}:{}:{password}", challenge.realm).as_bytes());
            md5_hex7(format!("{base}:{}:{cnonce}", challenge.nonce).as_bytes())
        }
        _ => {
            return Err(NetworkError::Transport(format!(
                "unsupported digest algorithm {algorithm}"
            )));
        }
    };
    let ha2 = md5_hex7(format!("{method}:{uri}").as_bytes());
    let qop_auth = challenge
        .qop
        .as_deref()
        .map(|q| q.split(',').any(|part| part.trim() == "auth"))
        .unwrap_or(false);
    let nc = format!("{nonce_count:08x}");
    let response = if qop_auth {
        md5_hex7(
            format!("{ha1}:{}:{nc}:{cnonce}:auth:{ha2}", challenge.nonce).as_bytes(),
        )
    } else {
        md5_hex7(format!("{ha1}:{}:{ha2}", challenge.nonce).as_bytes())
    };
    let mut out = format!(
        "Digest username=\"{username}\", realm=\"{}\", nonce=\"{}\", uri=\"{uri}\", response=\"{response}\"",
        challenge.realm, challenge.nonce
    );
    if qop_auth {
        out.push_str(&format!(", qop=auth, nc={nc}, cnonce=\"{cnonce}\""));
    }
    if let Some(opaque) = &challenge.opaque {
        out.push_str(&format!(", opaque=\"{opaque}\""));
    }
    if algorithm != "MD5" {
        out.push_str(&format!(", algorithm={algorithm}"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex7(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn unhex7(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    // ----- QPACK -----

    #[test]
    fn qpack_static_table_matches_rfc9204() {
        assert_eq!(QPACK_STATIC7.len(), 99);
        assert_eq!(qpack_static7(0).unwrap(), HeaderField6::new(":authority", ""));
        assert_eq!(qpack_static7(1).unwrap(), HeaderField6::new(":path", "/"));
        assert_eq!(qpack_static7(17).unwrap(), HeaderField6::new(":method", "GET"));
        assert_eq!(
            qpack_static7(52).unwrap(),
            HeaderField6::new("content-type", "text/html; charset=utf-8")
        );
        assert_eq!(
            qpack_static7(98).unwrap(),
            HeaderField6::new("x-frame-options", "sameorigin")
        );
        assert!(qpack_static7(99).is_none());
        assert_eq!(
            qpack_static_exact7(&HeaderField6::new(":status", "200")),
            Some(25)
        );
        assert_eq!(qpack_static_name7("cookie"), Some(5));
    }

    #[test]
    fn qpack_table_insert_evict_and_oversized() {
        let mut table = QpackTable7::new(100);
        let a = HeaderField6::new("x-a", "1234567890"); // 3+10+32 = 45
        let b = HeaderField6::new("x-b", "1234567890");
        let c = HeaderField6::new("x-c", "1234567890");
        assert_eq!(table.insert(a.clone()).unwrap(), 0);
        assert_eq!(table.insert(b).unwrap(), 1);
        assert_eq!(table.size(), 90);
        assert_eq!(table.insert(c).unwrap(), 2);
        // 90 + 45 > 100 evicts entry 0.
        assert_eq!(table.dropped_count(), 1);
        assert!(table.get_absolute(0).is_none());
        assert_eq!(table.get_absolute(2).unwrap().name, "x-c");
        assert_eq!(table.insert_count(), 3);
        // Oversized entry empties the table and errors.
        let big = HeaderField6::new("x-big", &"y".repeat(100));
        assert!(table.insert(big).is_err());
        assert!(table.is_empty());
        assert_eq!(table.dropped_count(), 3);
        // Capacity shrink evicts.
        table.insert(a).unwrap();
        table.set_capacity(40);
        assert!(table.is_empty());
    }

    #[test]
    fn qpack_required_insert_count_round_trip() {
        // MaxEntries = 220 / 32 = 6, full range 12.
        assert_eq!(encode_required_insert_count7(0, 220), 0);
        assert_eq!(encode_required_insert_count7(2, 220), 3);
        assert_eq!(encode_required_insert_count7(4, 220), 5);
        assert_eq!(encode_required_insert_count7(13, 220), 2);
        assert_eq!(decode_required_insert_count7(0, 2, 220).unwrap(), 0);
        assert_eq!(decode_required_insert_count7(3, 2, 220).unwrap(), 2);
        assert_eq!(decode_required_insert_count7(5, 4, 220).unwrap(), 4);
        assert_eq!(decode_required_insert_count7(2, 13, 220).unwrap(), 13);
        assert_eq!(decode_required_insert_count7(2, 25, 220).unwrap(), 25);
        assert!(decode_required_insert_count7(13, 2, 220).is_err());
    }

    #[test]
    fn qpack_rfc9204_appendix_a_decoder() {
        let mut decoder = QpackDecoder7::new(220, 100);
        // Stream 0: literal with static name reference.
        let section = unhex7("0000510b2f696e6465782e68746d6c");
        let decoded = decoder.decode_section(0, &section).unwrap();
        assert_eq!(
            decoded,
            QpackDecode7::Decoded(vec![HeaderField6::new(":path", "/index.html")])
        );
        // Encoder stream: capacity 220, two inserts.
        let encoder_stream =
            unhex7("3fbd01c00f7777772e6578616d706c652e636f6dc10c2f73616d706c652f70617468");
        let increment = decoder.process_encoder_stream(&encoder_stream).unwrap();
        assert_eq!(hex7(&increment), "02");
        assert_eq!(decoder.table().size(), 106);
        assert_eq!(decoder.table().insert_count(), 2);
        // Stream 4: post-base indices 0 and 1.
        let decoded = decoder.decode_section(4, &unhex7("03811011")).unwrap();
        assert_eq!(
            decoded,
            QpackDecode7::Decoded(vec![
                HeaderField6::new(":authority", "www.example.com"),
                HeaderField6::new(":path", "/sample/path"),
            ])
        );
        // Insert with literal name.
        let encoder_stream =
            unhex7("4a637573746f6d2d6b65790c637573746f6d2d76616c7565");
        let increment = decoder.process_encoder_stream(&encoder_stream).unwrap();
        assert_eq!(hex7(&increment), "01");
        assert_eq!(decoder.table().size(), 160);
        // Duplicate relative index 2.
        decoder.process_encoder_stream(&unhex7("02")).unwrap();
        assert_eq!(decoder.table().size(), 217);
        assert_eq!(decoder.table().insert_count(), 4);
        // Stream 8: dynamic, static, dynamic.
        let decoded = decoder.decode_section(8, &unhex7("050080c181")).unwrap();
        assert_eq!(
            decoded,
            QpackDecode7::Decoded(vec![
                HeaderField6::new(":authority", "www.example.com"),
                HeaderField6::new(":path", "/"),
                HeaderField6::new("custom-key", "custom-value"),
            ])
        );
        // Insert with dynamic name reference evicts abs 0.
        let encoder_stream = unhex7("810d637573746f6d2d76616c756532");
        decoder.process_encoder_stream(&encoder_stream).unwrap();
        assert_eq!(decoder.table().size(), 215);
        assert_eq!(decoder.table().dropped_count(), 1);
        assert_eq!(
            decoder.table().get_absolute(4).unwrap(),
            &HeaderField6::new("custom-key", "custom-value2")
        );
    }

    #[test]
    fn qpack_rfc9204_appendix_a_encoder_bytes() {
        let mut encoder = QpackEncoder7::new(220, 100);
        assert_eq!(hex7(&encoder.set_capacity(220).unwrap()), "3fbd01");
        // The appendix encoder sends these values raw;
        // this encoder Huffman-codes them when that is
        // shorter, which is equally legal. The
        // instruction prefixes match the appendix, and
        // the decoder test above proves the appendix
        // bytes decode; here each instruction must
        // decode to the same field through a decoder.
        let mut decoder = QpackDecoder7::new(220, 100);
        decoder
            .process_encoder_stream(&unhex7("3fbd01"))
            .unwrap();
        let ins = encoder
            .insert(HeaderField6::new(":authority", "www.example.com"))
            .unwrap();
        assert_eq!(ins[0], 0xc0);
        decoder.process_encoder_stream(&ins).unwrap();
        assert_eq!(
            decoder.table().get_absolute(0).unwrap(),
            &HeaderField6::new(":authority", "www.example.com")
        );
        let ins = encoder
            .insert(HeaderField6::new(":path", "/sample/path"))
            .unwrap();
        assert_eq!(ins[0], 0xc1);
        decoder.process_encoder_stream(&ins).unwrap();
        assert_eq!(
            decoder.table().get_absolute(1).unwrap(),
            &HeaderField6::new(":path", "/sample/path")
        );
        let ins = encoder
            .insert(HeaderField6::new("custom-key", "custom-value"))
            .unwrap();
        // 010Hxxxx with H set: "custom-key" Huffman-codes
        // shorter than its 10 raw bytes.
        assert_eq!(ins[0] & 0xe0, 0x60);
        decoder.process_encoder_stream(&ins).unwrap();
        assert_eq!(
            decoder.table().get_absolute(2).unwrap(),
            &HeaderField6::new("custom-key", "custom-value")
        );
        assert_eq!(hex7(&encoder.duplicate(0).unwrap()), "02");
        // Decoder instructions from the appendix.
        assert_eq!(hex7(&encode_section_ack7(4)), "84");
        assert_eq!(hex7(&encode_stream_cancel7(8)), "48");
        assert_eq!(hex7(&encode_insert_count_increment7(1)), "01");
    }

    #[test]
    fn qpack_blocked_stream_then_retry() {
        let mut decoder = QpackDecoder7::new(220, 1);
        // Stream 8 section before its encoder stream.
        let outcome = decoder.decode_section(8, &unhex7("050080c181")).unwrap();
        assert_eq!(
            outcome,
            QpackDecode7::Blocked {
                required_insert_count: 4
            }
        );
        assert_eq!(decoder.blocked_streams(), 1);
        // A second blocked stream passes the limit of 1.
        assert!(decoder.decode_section(12, &unhex7("050080c181")).is_err());
        // Encoder stream arrives; retry succeeds.
        let encoder_stream = unhex7(
            "3fbd01c00f7777772e6578616d706c652e636f6dc10c2f73616d706c652f70617468\
             4a637573746f6d2d6b65790c637573746f6d2d76616c756502",
        );
        decoder.process_encoder_stream(&encoder_stream).unwrap();
        let outcome = decoder.retry_blocked(8).unwrap().unwrap();
        assert!(matches!(outcome, QpackDecode7::Decoded(_)));
        assert_eq!(decoder.blocked_streams(), 0);
        assert!(decoder.retry_blocked(8).unwrap().is_none());
    }

    #[test]
    fn qpack_encoder_decoder_round_trip() {
        let mut encoder = QpackEncoder7::new(4096, 100);
        let mut decoder = QpackDecoder7::new(4096, 100);
        let mut stream = encoder.set_capacity(4096).unwrap();
        for field in [
            HeaderField6::new(":authority", "www.example.com"),
            HeaderField6::new("x-custom", "one"),
            HeaderField6::new("x-custom", "two"),
        ] {
            stream.extend(encoder.insert(field).unwrap());
        }
        decoder.process_encoder_stream(&stream).unwrap();
        let fields = vec![
            HeaderField6::new(":method", "GET"),
            HeaderField6::new(":authority", "www.example.com"),
            HeaderField6::new("x-custom", "two"),
            HeaderField6::new("x-new", "literal-value"),
            HeaderField6::new("accept", "*/*"),
        ];
        let encoded = encoder.encode_section(4, &fields);
        assert_eq!(encoded.required_insert_count, 3);
        assert!(encoded.may_block);
        let decoded = decoder.decode_section(4, &encoded.section).unwrap();
        assert_eq!(decoded, QpackDecode7::Decoded(fields));
        // Section ack raises the Known Received Count.
        encoder
            .process_decoder_stream(&encode_section_ack7(4))
            .unwrap();
        assert_eq!(encoder.known_received_count(), 3);
        assert_eq!(encoder.potentially_blocked(), 0);
        // Now the same section no longer may block.
        let fields = vec![HeaderField6::new("x-custom", "one")];
        let encoded = encoder.encode_section(8, &fields);
        assert!(!encoded.may_block);
        assert_eq!(
            decoder.decode_section(8, &encoded.section).unwrap(),
            QpackDecode7::Decoded(fields)
        );
    }

    #[test]
    fn qpack_insert_refuses_non_evictable_eviction() {
        let mut encoder = QpackEncoder7::new(120, 100);
        encoder.set_capacity(120).unwrap();
        // Two 57-byte entries fill 114 of 120.
        encoder
            .insert(HeaderField6::new(":authority", "www.example.com"))
            .unwrap();
        encoder
            .insert(HeaderField6::new(":authority", "api.example.com"))
            .unwrap();
        // Reference entry 0 from an unacknowledged section.
        let fields = vec![HeaderField6::new(":authority", "www.example.com")];
        encoder.encode_section(4, &fields);
        // Inserting a third entry would evict entry 0,
        // which is unacknowledged and referenced.
        let third = HeaderField6::new(":authority", "cdn.example.com");
        assert!(encoder.insert(third.clone()).is_err());
        // Acknowledge the section: KRC rises to its RIC
        // (1), but entry 0 still has no references left,
        // so it becomes evictable.
        encoder
            .process_decoder_stream(&encode_section_ack7(4))
            .unwrap();
        assert!(encoder.insert(third).is_ok());
        assert_eq!(encoder.table().dropped_count(), 1);
    }

    #[test]
    fn qpack_blocked_budget_falls_back_to_literals() {
        let mut encoder = QpackEncoder7::new(4096, 0);
        let mut decoder = QpackDecoder7::new(4096, 0);
        let mut stream = encoder.set_capacity(4096).unwrap();
        stream.extend(
            encoder
                .insert(HeaderField6::new("x-custom", "one"))
                .unwrap(),
        );
        decoder.process_encoder_stream(&stream).unwrap();
        // Blocked budget is 0 and the entry is
        // unacknowledged: neither the exact match nor
        // the dynamic name reference may be used, so
        // the field goes out as a literal with a
        // literal name and RIC 0.
        let fields = vec![HeaderField6::new("x-custom", "one")];
        let encoded = encoder.encode_section(4, &fields);
        assert_eq!(encoded.required_insert_count, 0);
        assert!(!encoded.may_block);
        let decoded = decoder.decode_section(4, &encoded.section).unwrap();
        assert_eq!(decoded, QpackDecode7::Decoded(fields));
        // After an Insert Count Increment the entry is
        // acknowledged and the exact match is used.
        encoder
            .process_decoder_stream(&encode_insert_count_increment7(1))
            .unwrap();
        let fields = vec![HeaderField6::new("x-custom", "one")];
        let encoded = encoder.encode_section(8, &fields);
        assert!(!encoded.may_block);
        assert_eq!(
            decoder.decode_section(8, &encoded.section).unwrap(),
            QpackDecode7::Decoded(fields)
        );
    }

    #[test]
    fn qpack_decoder_rejects_bad_references() {
        let mut decoder = QpackDecoder7::new(220, 100);
        // Static index 99 does not exist: 0xff 0x24 is
        // indexed static with 6-bit prefix value 99.
        assert!(decoder.decode_section(0, &unhex7("0000ff24")).is_err());
        // Dynamic index with an empty table.
        assert!(decoder.decode_section(0, &unhex7("000080")).is_err());
        // Capacity past the advertised maximum.
        let mut encoder = QpackEncoder7::new(220, 100);
        assert!(encoder.set_capacity(221).is_err());
        // Insert Count Increment of zero is an error.
        assert!(encoder.process_decoder_stream(&[0x00]).is_err());
        // Increment past the insert count is an error.
        assert!(encoder
            .process_decoder_stream(&encode_insert_count_increment7(1))
            .is_err());
    }

    // ----- WebSocket validation -----

    fn masked_frame7(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
        let key = [0x37, 0xfa, 0x21, 0x3d];
        let mut out = vec![(if fin { 0x80 } else { 0 }) | opcode];
        assert!(payload.len() < 126);
        out.push(0x80 | payload.len() as u8);
        out.extend_from_slice(&key);
        out.extend(payload.iter().enumerate().map(|(i, b)| b ^ key[i % 4]));
        out
    }

    fn plain_frame7(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![(if fin { 0x80 } else { 0 }) | opcode];
        if payload.len() < 126 {
            out.push(payload.len() as u8);
        } else {
            out.push(126);
            out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn ws_validator_accepts_masked_text_and_ping() {
        let mut validator = WsValidator7::new(WsPeer7::Client);
        let events = validator.feed(&masked_frame7(true, 1, b"Hi")).unwrap();
        assert_eq!(events, vec![WsEvent7::Text("Hi".to_string())]);
        let events = validator.feed(&masked_frame7(true, 9, b"ping-data")).unwrap();
        assert_eq!(events, vec![WsEvent7::Ping(b"ping-data".to_vec())]);
        assert_eq!(validator.frames_seen(), 2);
        assert_eq!(validator.messages_seen(), 1);
        // Byte-by-byte feeding works too.
        let mut validator = WsValidator7::new(WsPeer7::Server);
        let frame = plain_frame7(true, 2, &[1, 2, 3]);
        let mut events = Vec::new();
        for byte in &frame {
            events.extend(validator.feed(&[*byte]).unwrap());
        }
        assert_eq!(events, vec![WsEvent7::Binary(vec![1, 2, 3])]);
    }

    #[test]
    fn ws_validator_fragmented_utf8_across_frames() {
        let mut validator = WsValidator7::new(WsPeer7::Server);
        // "héllo": é is 0xc3 0xa9, split across frames.
        let mut events = validator
            .feed(&plain_frame7(false, 1, &[b'h', 0xc3]))
            .unwrap();
        assert!(events.is_empty());
        // A ping may interleave inside the message.
        events.extend(validator.feed(&plain_frame7(true, 9, b"x")).unwrap());
        events.extend(
            validator
                .feed(&plain_frame7(true, 0, &[0xa9, b'l', b'l', b'o']))
                .unwrap(),
        );
        assert_eq!(
            events,
            vec![
                WsEvent7::Ping(b"x".to_vec()),
                WsEvent7::Text("héllo".to_string())
            ]
        );
        // Bad continuation byte in the second fragment.
        let mut validator = WsValidator7::new(WsPeer7::Server);
        validator.feed(&plain_frame7(false, 1, &[b'h', 0xc3])).unwrap();
        assert!(validator.feed(&plain_frame7(true, 0, &[0x28])).is_err());
        // Message ending mid-sequence.
        let mut validator = WsValidator7::new(WsPeer7::Server);
        assert!(validator.feed(&plain_frame7(true, 1, &[0xc3])).is_err());
        // Overlong encoding of '/' (0xc0 0xaf) refused.
        let mut validator = WsValidator7::new(WsPeer7::Server);
        assert!(validator.feed(&plain_frame7(true, 1, &[0xc0, 0xaf])).is_err());
    }

    #[test]
    fn ws_validator_rejects_framing_violations() {
        // Unmasked client frame.
        let mut v = WsValidator7::new(WsPeer7::Client);
        assert!(v.feed(&plain_frame7(true, 1, b"Hi")).is_err());
        // Masked server frame.
        let mut v = WsValidator7::new(WsPeer7::Server);
        assert!(v.feed(&masked_frame7(true, 1, b"Hi")).is_err());
        // Fragmented ping.
        let mut v = WsValidator7::new(WsPeer7::Server);
        assert!(v.feed(&plain_frame7(false, 9, b"x")).is_err());
        // Ping with a 126-byte payload.
        let mut v = WsValidator7::new(WsPeer7::Server);
        assert!(v.feed(&plain_frame7(true, 9, &[0u8; 126])).is_err());
        // Continuation with nothing in progress.
        let mut v = WsValidator7::new(WsPeer7::Server);
        assert!(v.feed(&plain_frame7(true, 0, b"x")).is_err());
        // Data frame inside a fragmented message.
        let mut v = WsValidator7::new(WsPeer7::Server);
        v.feed(&plain_frame7(false, 1, b"a")).unwrap();
        assert!(v.feed(&plain_frame7(true, 2, b"b")).is_err());
        // RSV1 set.
        let mut v = WsValidator7::new(WsPeer7::Server);
        let mut frame = plain_frame7(true, 1, b"Hi");
        frame[0] |= 0x40;
        assert!(v.feed(&frame).is_err());
        // Reserved opcode 3.
        let mut v = WsValidator7::new(WsPeer7::Server);
        assert!(v.feed(&plain_frame7(true, 3, b"x")).is_err());
        // Non-minimal length: 126-form carrying 5.
        let mut v = WsValidator7::new(WsPeer7::Server);
        let frame = vec![0x81, 126, 0, 5, b'a', b'b', b'c', b'd', b'e'];
        assert!(v.feed(&frame).is_err());
    }

    #[test]
    fn ws_validator_close_rules() {
        let mut v = WsValidator7::new(WsPeer7::Server);
        let events = v
            .feed(&plain_frame7(true, 8, &[0x03, 0xe8, b'b', b'y', b'e']))
            .unwrap();
        assert_eq!(
            events,
            vec![WsEvent7::Close {
                code: 1000,
                reason: "bye".to_string()
            }]
        );
        assert!(v.is_closed());
        // Frames after close are refused.
        assert!(v.feed(&plain_frame7(true, 1, b"x")).is_err());
        // 1006 must not appear on the wire.
        let mut v = WsValidator7::new(WsPeer7::Server);
        assert!(v.feed(&plain_frame7(true, 8, &[0x03, 0xee])).is_err());
        // 1-byte close payload.
        let mut v = WsValidator7::new(WsPeer7::Server);
        assert!(v.feed(&plain_frame7(true, 8, &[0x03])).is_err());
        // Empty close payload reads as 1005 locally.
        let mut v = WsValidator7::new(WsPeer7::Server);
        let events = v.feed(&plain_frame7(true, 8, &[])).unwrap();
        assert_eq!(
            events,
            vec![WsEvent7::Close {
                code: 1005,
                reason: String::new()
            }]
        );
    }

    // ----- DNS -----

    #[test]
    fn dns_query_encoding() {
        let query = encode_dns_query7(0x1234, "www.example.com", DnsType7::A, true).unwrap();
        assert_eq!(
            hex7(&query),
            "12340100000100000000000003777777076578616d706c6503636f6d0000010001"
        );
        let parsed = parse_dns_message7(&query).unwrap();
        assert_eq!(parsed.id, 0x1234);
        assert!(!parsed.is_response);
        assert!(parsed.recursion_desired);
        assert_eq!(parsed.questions.len(), 1);
        assert_eq!(parsed.questions[0].name, "www.example.com");
        assert_eq!(parsed.questions[0].qtype, DnsType7::A);
        // Trailing dot is fine; bad labels are not.
        assert!(encode_dns_query7(1, "example.com.", DnsType7::Aaaa, false).is_ok());
        assert!(encode_dns_query7(1, "bad..name", DnsType7::A, true).is_err());
        assert!(encode_dns_query7(1, &"a".repeat(64), DnsType7::A, true).is_err());
        assert!(encode_dns_query7(1, "exa mple.com", DnsType7::A, true).is_err());
    }

    fn dns_response7() -> Vec<u8> {
        // Response: id 0x1234, flags 0x8180, 1 question,
        // 2 answers (CNAME then A), 1 additional (TXT).
        let mut msg = Vec::new();
        msg.extend_from_slice(&[0x12, 0x34, 0x81, 0x80]);
        msg.extend_from_slice(&[0, 1, 0, 2, 0, 0, 0, 1]);
        // Question at offset 12: www.example.com A IN
        msg.extend_from_slice(&encode_dns_name7("www.example.com").unwrap());
        msg.extend_from_slice(&[0, 1, 0, 1]);
        // Answer 1: pointer to 12, CNAME example.com, ttl 300
        msg.extend_from_slice(&[0xc0, 0x0c, 0, 5, 0, 1]);
        msg.extend_from_slice(&300u32.to_be_bytes());
        let cname = encode_dns_name7("example.com").unwrap();
        msg.extend_from_slice(&(cname.len() as u16).to_be_bytes());
        msg.extend_from_slice(&cname);
        // Answer 2: pointer to 12, A 93.184.216.34, ttl 60
        msg.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1]);
        msg.extend_from_slice(&60u32.to_be_bytes());
        msg.extend_from_slice(&[0, 4, 93, 184, 216, 34]);
        // Additional: pointer to 12, TXT "v=spf1 -all"
        msg.extend_from_slice(&[0xc0, 0x0c, 0, 16, 0, 1]);
        msg.extend_from_slice(&3600u32.to_be_bytes());
        let txt = b"v=spf1 -all";
        msg.extend_from_slice(&((txt.len() + 1) as u16).to_be_bytes());
        msg.push(txt.len() as u8);
        msg.extend_from_slice(txt);
        msg
    }

    #[test]
    fn dns_response_parsing_with_compression() {
        let parsed = parse_dns_message7(&dns_response7()).unwrap();
        assert!(parsed.is_response);
        assert!(parsed.recursion_available);
        assert_eq!(parsed.rcode, 0);
        assert_eq!(parsed.answers.len(), 2);
        assert_eq!(parsed.answers[0].name, "www.example.com");
        assert_eq!(parsed.answers[0].ttl, 300);
        assert_eq!(
            parsed.answers[0].data,
            DnsData7::Name("example.com".to_string())
        );
        assert_eq!(parsed.a_addresses(), vec![[93, 184, 216, 34]]);
        assert_eq!(parsed.answers_of(DnsType7::A).len(), 1);
        assert_eq!(
            parsed.additionals[0].data,
            DnsData7::Txt(vec!["v=spf1 -all".to_string()])
        );
        // DoH checks.
        assert!(parse_doh_response7(&dns_response7(), 0x1234).is_ok());
        assert!(parse_doh_response7(&dns_response7(), 0x9999).is_err());
        let query = encode_dns_query7(0x1234, "www.example.com", DnsType7::A, true).unwrap();
        assert!(parse_doh_response7(&query, 0x1234).is_err());
    }

    #[test]
    fn dns_parser_rejects_malformed() {
        // Pointer loop: answer name points at itself.
        let mut msg = Vec::new();
        msg.extend_from_slice(&[0, 1, 0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]);
        msg.extend_from_slice(&encode_dns_name7("a.example").unwrap());
        msg.extend_from_slice(&[0, 1, 0, 1]);
        let answer_at = msg.len();
        msg.extend_from_slice(&[0xc0, answer_at as u8, 0, 1, 0, 1]);
        msg.extend_from_slice(&[0, 0, 0, 60, 0, 4, 1, 2, 3, 4]);
        assert!(parse_dns_message7(&msg).is_err());
        // Truncated message.
        let full = dns_response7();
        assert!(parse_dns_message7(&full[..20]).is_err());
        // A record with the wrong rdlength.
        let mut msg = Vec::new();
        msg.extend_from_slice(&[0, 1, 0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]);
        msg.extend_from_slice(&encode_dns_name7("a.example").unwrap());
        msg.extend_from_slice(&[0, 1, 0, 1]);
        msg.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 3, 1, 2, 3]);
        assert!(parse_dns_message7(&msg).is_err());
        // Reserved label bits.
        let mut msg = Vec::new();
        msg.extend_from_slice(&[0, 1, 0x81, 0x80, 0, 1, 0, 0, 0, 0, 0, 0]);
        msg.extend_from_slice(&[0x40, 0, 0, 1, 0, 1]);
        assert!(parse_dns_message7(&msg).is_err());
    }

    #[test]
    fn dns_mx_soa_srv_records() {
        let mut msg = Vec::new();
        msg.extend_from_slice(&[0, 7, 0x84, 0x00, 0, 1, 0, 3, 0, 0, 0, 0]);
        msg.extend_from_slice(&encode_dns_name7("example.com").unwrap());
        msg.extend_from_slice(&[0, 15, 0, 1]);
        // MX 10 mail.example.com (name by pointer to
        // the "example.com" labels at offset 12).
        msg.extend_from_slice(&[0xc0, 0x0c, 0, 15, 0, 1, 0, 0, 0, 60]);
        let mut mx = vec![0, 10];
        mx.extend_from_slice(&encode_dns_name7("mail").unwrap());
        mx.pop(); // drop root terminator, point at 12
        mx.extend_from_slice(&[0xc0, 0x0c]);
        msg.extend_from_slice(&(mx.len() as u16).to_be_bytes());
        msg.extend_from_slice(&mx);
        // SOA
        msg.extend_from_slice(&[0xc0, 0x0c, 0, 6, 0, 1, 0, 0, 0, 60]);
        let mut soa = Vec::new();
        soa.extend_from_slice(&encode_dns_name7("ns1.example.com").unwrap());
        soa.extend_from_slice(&encode_dns_name7("hostmaster.example.com").unwrap());
        soa.extend_from_slice(&2024010101u32.to_be_bytes());
        soa.extend_from_slice(&7200i32.to_be_bytes());
        soa.extend_from_slice(&3600i32.to_be_bytes());
        soa.extend_from_slice(&1209600i32.to_be_bytes());
        soa.extend_from_slice(&300u32.to_be_bytes());
        msg.extend_from_slice(&(soa.len() as u16).to_be_bytes());
        msg.extend_from_slice(&soa);
        // SRV 1 5 443 target.example.com
        msg.extend_from_slice(&[0xc0, 0x0c, 0, 33, 0, 1, 0, 0, 0, 60]);
        let mut srv = Vec::new();
        srv.extend_from_slice(&[0, 1, 0, 5, 0x01, 0xbb]);
        srv.extend_from_slice(&encode_dns_name7("target.example.com").unwrap());
        msg.extend_from_slice(&(srv.len() as u16).to_be_bytes());
        msg.extend_from_slice(&srv);

        let parsed = parse_dns_message7(&msg).unwrap();
        assert!(parsed.authoritative);
        assert_eq!(
            parsed.answers[0].data,
            DnsData7::Mx {
                preference: 10,
                exchange: "mail.example.com".to_string()
            }
        );
        assert_eq!(
            parsed.answers[1].data,
            DnsData7::Soa {
                mname: "ns1.example.com".to_string(),
                rname: "hostmaster.example.com".to_string(),
                serial: 2024010101,
                refresh: 7200,
                retry: 3600,
                expire: 1209600,
                minimum: 300
            }
        );
        assert_eq!(
            parsed.answers[2].data,
            DnsData7::Srv {
                priority: 1,
                weight: 5,
                port: 443,
                target: "target.example.com".to_string()
            }
        );
    }

    // ----- Proxy CONNECT and Digest -----

    #[test]
    fn md5_rfc1321_vectors() {
        assert_eq!(md5_hex7(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex7(b"a"), "0cc175b9c0f1b6a831c399e269772661");
        assert_eq!(md5_hex7(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex7(b"message digest"),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );
        assert_eq!(
            md5_hex7(b"abcdefghijklmnopqrstuvwxyz"),
            "c3fcd3d76192e4007dfb496cca67e13b"
        );
        assert_eq!(
            md5_hex7(b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"),
            "57edf4a22be3c955ac49da2e2107b67a"
        );
    }

    #[test]
    fn connect_request_and_outcomes() {
        let request = build_connect7("example.com:443", &[]);
        assert_eq!(
            String::from_utf8(request).unwrap(),
            "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n"
        );
        let ok = b"HTTP/1.1 200 Connection Established\r\n\r\nTLSBYTES";
        assert_eq!(
            parse_connect_response7(ok).unwrap(),
            ConnectOutcome7::Established {
                status: 200,
                tunnel_offset: ok.len() - 8
            }
        );
        let refused = b"HTTP/1.1 403 Forbidden\r\n\r\n";
        assert_eq!(
            parse_connect_response7(refused).unwrap(),
            ConnectOutcome7::Refused { status: 403 }
        );
        assert!(parse_connect_response7(b"HTTP/1.1 200").is_err());
        assert!(parse_connect_response7(b"GARBAGE\r\n\r\n").is_err());
    }

    #[test]
    fn connect_407_digest_challenge_and_response() {
        let response = b"HTTP/1.1 407 Proxy Authentication Required\r\n\
            Proxy-Authenticate: Digest realm=\"testrealm@host.com\", \
            qop=\"auth,auth-int\", nonce=\"dcd98b7102dd2f0e8b11d0f600bfb0c093\", \
            opaque=\"5ccc069c403ebaf9f0171e9517f40e41\"\r\n\
            Proxy-Authenticate: Basic realm=\"proxy\"\r\n\r\n";
        let ConnectOutcome7::AuthRequired { challenges } =
            parse_connect_response7(response).unwrap()
        else {
            panic!("expected AuthRequired");
        };
        assert_eq!(challenges.len(), 2);
        let ProxyChallenge7::Digest(challenge) = &challenges[0] else {
            panic!("expected Digest challenge");
        };
        assert_eq!(challenge.realm, "testrealm@host.com");
        assert_eq!(challenge.nonce, "dcd98b7102dd2f0e8b11d0f600bfb0c093");
        assert_eq!(challenge.qop.as_deref(), Some("auth,auth-int"));
        assert_eq!(challenge.algorithm, "MD5");
        assert_eq!(
            challenges[1],
            ProxyChallenge7::Basic {
                realm: Some("proxy".to_string())
            }
        );
        // The RFC 2617 worked example (password
        // "Circle Of Life"): response
        // 6629fae49393a05397450978507c4ef1.
        let header = digest_proxy_auth7(
            challenge,
            "Mufasa",
            "Circle Of Life",
            "GET",
            "/dir/index.html",
            1,
            "0a4f113b",
        )
        .unwrap();
        assert!(header.contains("response=\"6629fae49393a05397450978507c4ef1\""));
        assert!(header.contains("qop=auth, nc=00000001"));
        assert!(header.contains("opaque=\"5ccc069c403ebaf9f0171e9517f40e41\""));
        assert_eq!(
            basic_proxy_auth7("user", "pass"),
            "Basic dXNlcjpwYXNz"
        );
        // Legacy form without qop, and MD5-sess.
        let legacy = DigestChallenge7 {
            realm: "r".to_string(),
            nonce: "n".to_string(),
            qop: None,
            algorithm: "MD5".to_string(),
            opaque: None,
            stale: false,
        };
        let header = digest_proxy_auth7(&legacy, "u", "p", "CONNECT", "h:443", 1, "c").unwrap();
        let ha1 = md5_hex7(b"u:r:p");
        let ha2 = md5_hex7(b"CONNECT:h:443");
        let expected = md5_hex7(format!("{ha1}:n:{ha2}").as_bytes());
        assert!(header.contains(&format!("response=\"{expected}\"")));
        assert!(!header.contains("qop="));
        let sess = DigestChallenge7 {
            algorithm: "MD5-sess".to_string(),
            ..legacy
        };
        assert!(digest_proxy_auth7(&sess, "u", "p", "GET", "/", 1, "c").is_ok());
        let sha = DigestChallenge7 {
            algorithm: "SHA-256".to_string(),
            ..sess
        };
        assert!(digest_proxy_auth7(&sha, "u", "p", "GET", "/", 1, "c").is_err());
    }
}
