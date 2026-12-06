//! Networking round 16 (Milestone 124):
//! `DatagramEndpoint16`, HTTP/3 datagrams over
//! QUIC DATAGRAM frames (RFC 9297 quarter
//! stream IDs, RFC 9221 frame encoding with
//! the length-present bit, negotiated maximum
//! size, flow demultiplexing, drop accounting);
//! `PermessageDeflate16`, WebSocket
//! permessage-deflate (RFC 7692 extension
//! negotiation, RSV1 framing rules, context
//! takeover windows, and a real DEFLATE codec:
//! greedy LZ77 over fixed Huffman on encode,
//! stored, fixed, and dynamic Huffman blocks
//! on decode); `SessionResumption16`, TLS 1.3
//! session tickets (ticket lifetime and age
//! skew, PSK binder checks, 0-RTT anti-replay
//! through a single-use strike register);
//! `DohCache16`, DNS-over-HTTPS answer caching
//! (wire-format response parsing with name
//! compression, per-record TTLs, NXDOMAIN
//! negative caching from the SOA minimum,
//! stale-while-revalidate serving).

use std::collections::HashMap;

// ---------------------------------------------------------------------
// QUIC variable-length integers (RFC 9000 section 16)
// ---------------------------------------------------------------------

/// Encode a QUIC variable-length integer.
pub fn encode_varint16(value: u64) -> Vec<u8> {
    if value < 64 {
        vec![value as u8]
    } else if value < 16_384 {
        let v = value | 0x4000;
        vec![(v >> 8) as u8, v as u8]
    } else if value < 1_073_741_824 {
        let v = value | 0x8000_0000;
        vec![(v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8, v as u8]
    } else {
        let v = value | 0xc000_0000_0000_0000;
        (0..8).map(|i| (v >> (56 - 8 * i)) as u8).collect()
    }
}

/// Decode a QUIC variable-length integer, returning the
/// value and the bytes consumed.
pub fn decode_varint16(bytes: &[u8]) -> Option<(u64, usize)> {
    let first = *bytes.first()?;
    let len = 1usize << (first >> 6);
    if bytes.len() < len {
        return None;
    }
    let mut value = (first & 0x3f) as u64;
    for &b in &bytes[1..len] {
        value = (value << 8) | b as u64;
    }
    Some((value, len))
}

// ---------------------------------------------------------------------
// HTTP/3 datagrams (RFC 9297 over RFC 9221 DATAGRAM frames)
// ---------------------------------------------------------------------

/// Why a datagram operation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatagramError16 {
    /// Datagrams were not negotiated for this connection.
    NotNegotiated,
    /// The payload exceeds the negotiated maximum frame size.
    TooLarge { size: usize, max: usize },
    /// The stream ID is not a client-initiated bidirectional
    /// stream, so it has no quarter stream ID.
    BadStreamId(u64),
    /// The frame bytes are malformed.
    Malformed,
}

/// Quarter stream ID for a client-initiated bidirectional
/// stream (RFC 9297 section 2.1): stream_id / 4.
pub fn quarter_stream_id16(stream_id: u64) -> Result<u64, DatagramError16> {
    if stream_id % 4 != 0 {
        return Err(DatagramError16::BadStreamId(stream_id));
    }
    Ok(stream_id / 4)
}

/// Encode one DATAGRAM frame (RFC 9221): type 0x30 without
/// a length (payload runs to the end of the packet) or
/// 0x31 with an explicit length.
pub fn encode_datagram_frame16(payload: &[u8], with_length: bool) -> Vec<u8> {
    let mut out = Vec::new();
    if with_length {
        out.push(0x31);
        out.extend(encode_varint16(payload.len() as u64));
    } else {
        out.push(0x30);
    }
    out.extend_from_slice(payload);
    out
}

/// Decode one DATAGRAM frame from the front of `bytes`,
/// returning the payload and the bytes consumed. A frame
/// without a length consumes the rest of the packet.
pub fn decode_datagram_frame16(bytes: &[u8]) -> Result<(Vec<u8>, usize), DatagramError16> {
    let kind = *bytes.first().ok_or(DatagramError16::Malformed)?;
    match kind {
        0x30 => Ok((bytes[1..].to_vec(), bytes.len())),
        0x31 => {
            let (len, used) = decode_varint16(&bytes[1..]).ok_or(DatagramError16::Malformed)?;
            let start = 1 + used;
            let end = start + len as usize;
            if end > bytes.len() {
                return Err(DatagramError16::Malformed);
            }
            Ok((bytes[start..end].to_vec(), end))
        }
        _ => Err(DatagramError16::Malformed),
    }
}

/// An HTTP/3 datagram endpoint: negotiated size limit,
/// per-flow send/receive with demultiplexing by quarter
/// stream ID, and drop accounting for oversized payloads
/// and unknown flows.
#[derive(Debug, Clone, Default)]
pub struct DatagramEndpoint16 {
    negotiated_max: Option<usize>,
    flows: HashMap<u64, Vec<Vec<u8>>>,
    sent: u64,
    received: u64,
    dropped_oversized: u64,
    dropped_unknown_flow: u64,
}

impl DatagramEndpoint16 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record the negotiated `max_datagram_frame_size`.
    /// A value of 0 disables datagrams.
    pub fn negotiate16(&mut self, max_frame_size: usize) {
        self.negotiated_max = if max_frame_size == 0 {
            None
        } else {
            Some(max_frame_size)
        };
    }

    pub fn is_negotiated16(&self) -> bool {
        self.negotiated_max.is_some()
    }

    /// Open a datagram flow on a request stream.
    pub fn open_flow16(&mut self, stream_id: u64) -> Result<u64, DatagramError16> {
        let quarter = quarter_stream_id16(stream_id)?;
        self.flows.entry(quarter).or_default();
        Ok(quarter)
    }

    /// Build the wire payload for one datagram: quarter
    /// stream ID varint followed by the datagram bytes,
    /// wrapped in a DATAGRAM frame. The whole frame must
    /// fit the negotiated maximum.
    pub fn send16(
        &mut self,
        stream_id: u64,
        data: &[u8],
        with_length: bool,
    ) -> Result<Vec<u8>, DatagramError16> {
        let max = self.negotiated_max.ok_or(DatagramError16::NotNegotiated)?;
        let quarter = quarter_stream_id16(stream_id)?;
        let mut payload = encode_varint16(quarter);
        payload.extend_from_slice(data);
        let frame = encode_datagram_frame16(&payload, with_length);
        if frame.len() > max {
            self.dropped_oversized += 1;
            return Err(DatagramError16::TooLarge {
                size: frame.len(),
                max,
            });
        }
        self.sent += 1;
        Ok(frame)
    }

    /// Accept one received DATAGRAM frame, demultiplexing
    /// it to its flow's inbox. Datagrams for flows that
    /// were never opened are dropped and counted.
    pub fn receive16(&mut self, frame: &[u8]) -> Result<(), DatagramError16> {
        if self.negotiated_max.is_none() {
            return Err(DatagramError16::NotNegotiated);
        }
        let (payload, _) = decode_datagram_frame16(frame)?;
        let (quarter, used) = decode_varint16(&payload).ok_or(DatagramError16::Malformed)?;
        match self.flows.get_mut(&quarter) {
            Some(inbox) => {
                inbox.push(payload[used..].to_vec());
                self.received += 1;
                Ok(())
            }
            None => {
                self.dropped_unknown_flow += 1;
                Ok(())
            }
        }
    }

    /// Drain a flow's inbox.
    pub fn take_inbox16(&mut self, stream_id: u64) -> Vec<Vec<u8>> {
        match quarter_stream_id16(stream_id) {
            Ok(quarter) => self.flows.get_mut(&quarter).map(std::mem::take).unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    pub fn sent_count16(&self) -> u64 {
        self.sent
    }

    pub fn received_count16(&self) -> u64 {
        self.received
    }

    pub fn dropped_oversized16(&self) -> u64 {
        self.dropped_oversized
    }

    pub fn dropped_unknown_flow16(&self) -> u64 {
        self.dropped_unknown_flow
    }
}

// ---------------------------------------------------------------------
// DEFLATE codec (RFC 1951) for permessage-deflate
// ---------------------------------------------------------------------

/// Why a DEFLATE stream could not be decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InflateError16 {
    Truncated,
    BadBlockType,
    BadStoredLength,
    BadCodeLengths,
    BadSymbol,
    DistanceTooFar,
    OutputTooLarge,
}

const LENGTH_BASE16: [usize; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
    131, 163, 195, 227, 258,
];
const LENGTH_EXTRA16: [u32; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE16: [usize; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA16: [u32; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
const CLEN_ORDER16: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

struct BitReader16<'a> {
    bytes: &'a [u8],
    pos: usize,
    bit: u32,
}

impl<'a> BitReader16<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        BitReader16 { bytes, pos: 0, bit: 0 }
    }

    fn bits(&mut self, count: u32) -> Result<u32, InflateError16> {
        let mut value = 0u32;
        for i in 0..count {
            let byte = *self.bytes.get(self.pos).ok_or(InflateError16::Truncated)?;
            let b = (byte >> self.bit) & 1;
            value |= (b as u32) << i;
            self.bit += 1;
            if self.bit == 8 {
                self.bit = 0;
                self.pos += 1;
            }
        }
        Ok(value)
    }

    fn align_byte(&mut self) {
        if self.bit != 0 {
            self.bit = 0;
            self.pos += 1;
        }
    }
}

/// A canonical Huffman decoder built from code lengths.
struct Huffman16 {
    /// (code, length, symbol) sorted for linear scan; the
    /// tables here are small (at most 288 symbols).
    entries: Vec<(u32, u32, u16)>,
    max_len: u32,
}

impl Huffman16 {
    fn from_lengths(lengths: &[u8]) -> Result<Self, InflateError16> {
        let max_len = *lengths.iter().max().unwrap_or(&0) as u32;
        if max_len > 15 {
            return Err(InflateError16::BadCodeLengths);
        }
        // Kraft check: an over-subscribed code is invalid.
        let mut counts = [0u32; 16];
        for &len in lengths {
            counts[len as usize] += 1;
        }
        counts[0] = 0;
        let mut left: i64 = 1;
        for len in 1..=15usize {
            left <<= 1;
            left -= counts[len] as i64;
            if left < 0 {
                return Err(InflateError16::BadCodeLengths);
            }
        }
        let mut next_code = [0u32; 16];
        let mut code = 0u32;
        for len in 1..=15usize {
            code = (code + counts[len - 1]) << 1;
            next_code[len] = code;
        }
        let mut entries = Vec::new();
        for (symbol, &len) in lengths.iter().enumerate() {
            if len > 0 {
                let len = len as u32;
                entries.push((next_code[len as usize], len, symbol as u16));
                next_code[len as usize] += 1;
            }
        }
        Ok(Huffman16 { entries, max_len })
    }

    fn decode(&self, reader: &mut BitReader16) -> Result<u16, InflateError16> {
        let mut code = 0u32;
        for len in 1..=self.max_len {
            code = (code << 1) | reader.bits(1)?;
            for &(c, l, symbol) in &self.entries {
                if l == len && c == code {
                    return Ok(symbol);
                }
            }
        }
        Err(InflateError16::BadSymbol)
    }
}

fn fixed_tables16() -> (Huffman16, Huffman16) {
    let mut lit_lengths = [0u8; 288];
    for (i, len) in lit_lengths.iter_mut().enumerate() {
        *len = match i {
            0..=143 => 8,
            144..=255 => 9,
            256..=279 => 7,
            _ => 8,
        };
    }
    let dist_lengths = [5u8; 30];
    (
        Huffman16::from_lengths(&lit_lengths).expect("fixed literal table"),
        Huffman16::from_lengths(&dist_lengths).expect("fixed distance table"),
    )
}

fn inflate_block16(
    reader: &mut BitReader16,
    lit: &Huffman16,
    dist: &Huffman16,
    out: &mut Vec<u8>,
    max_output: usize,
) -> Result<(), InflateError16> {
    loop {
        let symbol = lit.decode(reader)?;
        match symbol {
            0..=255 => {
                out.push(symbol as u8);
                if out.len() > max_output {
                    return Err(InflateError16::OutputTooLarge);
                }
            }
            256 => return Ok(()),
            257..=285 => {
                let idx = (symbol - 257) as usize;
                if idx >= 29 {
                    return Err(InflateError16::BadSymbol);
                }
                let length = LENGTH_BASE16[idx] + reader.bits(LENGTH_EXTRA16[idx])? as usize;
                let dsym = dist.decode(reader)? as usize;
                if dsym >= 30 {
                    return Err(InflateError16::BadSymbol);
                }
                let distance = DIST_BASE16[dsym] + reader.bits(DIST_EXTRA16[dsym])? as usize;
                if distance > out.len() {
                    return Err(InflateError16::DistanceTooFar);
                }
                let start = out.len() - distance;
                for i in 0..length {
                    let byte = out[start + i];
                    out.push(byte);
                }
                if out.len() > max_output {
                    return Err(InflateError16::OutputTooLarge);
                }
            }
            _ => return Err(InflateError16::BadSymbol),
        }
    }
}

/// Inflate a raw DEFLATE stream (no zlib wrapper),
/// refusing output past `max_output` bytes.
pub fn inflate16(bytes: &[u8], max_output: usize) -> Result<Vec<u8>, InflateError16> {
    let mut reader = BitReader16::new(bytes);
    let mut out = Vec::new();
    loop {
        let last = reader.bits(1)? == 1;
        let block_type = reader.bits(2)?;
        match block_type {
            0 => {
                reader.align_byte();
                let len_bytes = reader
                    .bytes
                    .get(reader.pos..reader.pos + 4)
                    .ok_or(InflateError16::Truncated)?;
                let len = u16::from_le_bytes([len_bytes[0], len_bytes[1]]);
                let nlen = u16::from_le_bytes([len_bytes[2], len_bytes[3]]);
                if len != !nlen {
                    return Err(InflateError16::BadStoredLength);
                }
                reader.pos += 4;
                let end = reader.pos + len as usize;
                let data = reader
                    .bytes
                    .get(reader.pos..end)
                    .ok_or(InflateError16::Truncated)?;
                out.extend_from_slice(data);
                if out.len() > max_output {
                    return Err(InflateError16::OutputTooLarge);
                }
                reader.pos = end;
            }
            1 => {
                let (lit, dist) = fixed_tables16();
                inflate_block16(&mut reader, &lit, &dist, &mut out, max_output)?;
            }
            2 => {
                let hlit = reader.bits(5)? as usize + 257;
                let hdist = reader.bits(5)? as usize + 1;
                let hclen = reader.bits(4)? as usize + 4;
                if hlit > 288 || hdist > 30 {
                    return Err(InflateError16::BadCodeLengths);
                }
                let mut clen_lengths = [0u8; 19];
                for &idx in CLEN_ORDER16.iter().take(hclen) {
                    clen_lengths[idx] = reader.bits(3)? as u8;
                }
                let clen = Huffman16::from_lengths(&clen_lengths)?;
                let total = hlit + hdist;
                let mut lengths = vec![0u8; total];
                let mut i = 0;
                while i < total {
                    let symbol = clen.decode(&mut reader)?;
                    match symbol {
                        0..=15 => {
                            lengths[i] = symbol as u8;
                            i += 1;
                        }
                        16 => {
                            if i == 0 {
                                return Err(InflateError16::BadCodeLengths);
                            }
                            let repeat = 3 + reader.bits(2)? as usize;
                            let prev = lengths[i - 1];
                            for _ in 0..repeat {
                                if i >= total {
                                    return Err(InflateError16::BadCodeLengths);
                                }
                                lengths[i] = prev;
                                i += 1;
                            }
                        }
                        17 => {
                            let repeat = 3 + reader.bits(3)? as usize;
                            i += repeat;
                            if i > total {
                                return Err(InflateError16::BadCodeLengths);
                            }
                        }
                        18 => {
                            let repeat = 11 + reader.bits(7)? as usize;
                            i += repeat;
                            if i > total {
                                return Err(InflateError16::BadCodeLengths);
                            }
                        }
                        _ => return Err(InflateError16::BadSymbol),
                    }
                }
                if lengths[256] == 0 {
                    return Err(InflateError16::BadCodeLengths);
                }
                let lit = Huffman16::from_lengths(&lengths[..hlit])?;
                let dist = Huffman16::from_lengths(&lengths[hlit..])?;
                inflate_block16(&mut reader, &lit, &dist, &mut out, max_output)?;
            }
            _ => return Err(InflateError16::BadBlockType),
        }
        if last {
            return Ok(out);
        }
    }
}

struct BitWriter16 {
    bytes: Vec<u8>,
    current: u32,
    bits: u32,
}

impl BitWriter16 {
    fn new() -> Self {
        BitWriter16 {
            bytes: Vec::new(),
            current: 0,
            bits: 0,
        }
    }

    fn write_bits(&mut self, value: u32, count: u32) {
        self.current |= value << self.bits;
        self.bits += count;
        while self.bits >= 8 {
            self.bytes.push(self.current as u8);
            self.current >>= 8;
            self.bits -= 8;
        }
    }

    /// Write a Huffman code, which goes out most
    /// significant bit first.
    fn write_code(&mut self, code: u32, len: u32) {
        let mut reversed = 0u32;
        for i in 0..len {
            reversed = (reversed << 1) | ((code >> i) & 1);
        }
        self.write_bits(reversed, len);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bits > 0 {
            self.bytes.push(self.current as u8);
        }
        self.bytes
    }
}

/// Fixed-Huffman literal/length code for a symbol.
fn fixed_lit_code16(symbol: u16) -> (u32, u32) {
    match symbol {
        0..=143 => (0x30 + symbol as u32, 8),
        144..=255 => (0x190 + (symbol as u32 - 144), 9),
        256..=279 => (symbol as u32 - 256, 7),
        _ => (0xc0 + (symbol as u32 - 280), 8),
    }
}

fn length_symbol16(length: usize) -> (u16, u32, u32) {
    for idx in (0..29).rev() {
        if length >= LENGTH_BASE16[idx] {
            let extra = (length - LENGTH_BASE16[idx]) as u32;
            return (257 + idx as u16, extra, LENGTH_EXTRA16[idx]);
        }
    }
    (257, 0, 0)
}

fn dist_symbol16(distance: usize) -> (u16, u32, u32) {
    for idx in (0..30).rev() {
        if distance >= DIST_BASE16[idx] {
            let extra = (distance - DIST_BASE16[idx]) as u32;
            return (idx as u16, extra, DIST_EXTRA16[idx]);
        }
    }
    (0, 0, 0)
}

/// Deflate with greedy LZ77 matching over fixed Huffman
/// codes, in one final block. `window` caps the match
/// distance (context takeover uses the tail of prior
/// messages as history when it is not reset).
pub fn deflate16(data: &[u8], history: &[u8], window: usize) -> Vec<u8> {
    let window = window.min(32_768);
    let mut writer = BitWriter16::new();
    writer.write_bits(1, 1); // final block
    writer.write_bits(1, 2); // fixed Huffman

    // Hash table of 3-byte sequences to recent positions in
    // the combined history+data stream.
    let mut combined: Vec<u8> = Vec::with_capacity(history.len() + data.len());
    combined.extend_from_slice(history);
    combined.extend_from_slice(data);
    let base = history.len();
    let mut table: HashMap<u32, Vec<usize>> = HashMap::new();
    let key = |buf: &[u8], pos: usize| -> u32 {
        ((buf[pos] as u32) << 16) | ((buf[pos + 1] as u32) << 8) | buf[pos + 2] as u32
    };
    for pos in 0..base.saturating_sub(2) {
        table.entry(key(&combined, pos)).or_default().push(pos);
    }

    let mut pos = 0usize;
    while pos < data.len() {
        let abs = base + pos;
        let mut best_len = 0usize;
        let mut best_dist = 0usize;
        if pos + 3 <= data.len() {
            if let Some(candidates) = table.get(&key(&combined, abs)) {
                for &cand in candidates.iter().rev().take(32) {
                    let dist = abs - cand;
                    if dist == 0 || dist > window {
                        continue;
                    }
                    let mut len = 0usize;
                    while len < 258
                        && pos + len < data.len()
                        && combined[cand + len] == combined[abs + len]
                    {
                        len += 1;
                    }
                    if len >= 3 && len > best_len {
                        best_len = len;
                        best_dist = dist;
                        if len >= 258 {
                            break;
                        }
                    }
                }
            }
        }
        if best_len >= 3 {
            let (symbol, extra, extra_bits) = length_symbol16(best_len);
            let (code, len_bits) = fixed_lit_code16(symbol);
            writer.write_code(code, len_bits);
            if extra_bits > 0 {
                writer.write_bits(extra, extra_bits);
            }
            let (dsym, dextra, dextra_bits) = dist_symbol16(best_dist);
            writer.write_code(dsym as u32, 5);
            if dextra_bits > 0 {
                writer.write_bits(dextra, dextra_bits);
            }
            for step in 0..best_len {
                let p = abs + step;
                if p + 3 <= combined.len() {
                    table.entry(key(&combined, p)).or_default().push(p);
                }
            }
            pos += best_len;
        } else {
            let (code, len_bits) = fixed_lit_code16(data[pos] as u16);
            writer.write_code(code, len_bits);
            if abs + 3 <= combined.len() {
                table.entry(key(&combined, abs)).or_default().push(abs);
            }
            pos += 1;
        }
    }
    let (code, len_bits) = fixed_lit_code16(256);
    writer.write_code(code, len_bits);
    writer.finish()
}

// ---------------------------------------------------------------------
// WebSocket permessage-deflate (RFC 7692)
// ---------------------------------------------------------------------

/// Negotiated permessage-deflate parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeflateParams16 {
    pub server_no_context_takeover: bool,
    pub client_no_context_takeover: bool,
    pub server_max_window_bits: u8,
    pub client_max_window_bits: u8,
}

impl Default for DeflateParams16 {
    fn default() -> Self {
        DeflateParams16 {
            server_no_context_takeover: false,
            client_no_context_takeover: false,
            server_max_window_bits: 15,
            client_max_window_bits: 15,
        }
    }
}

/// Why extension negotiation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeflateNegotiationError16 {
    UnknownParameter(String),
    BadWindowBits(String),
    DuplicateParameter(String),
}

/// Parse a `Sec-WebSocket-Extensions` offer or response
/// value for permessage-deflate. Returns `None` when the
/// extension is absent.
pub fn parse_permessage_deflate16(
    header: &str,
) -> Result<Option<DeflateParams16>, DeflateNegotiationError16> {
    for extension in header.split(',') {
        let mut parts = extension.split(';').map(str::trim);
        let name = parts.next().unwrap_or("");
        if !name.eq_ignore_ascii_case("permessage-deflate") {
            continue;
        }
        let mut params = DeflateParams16::default();
        let mut seen: Vec<String> = Vec::new();
        for part in parts {
            if part.is_empty() {
                continue;
            }
            let (key, value) = match part.split_once('=') {
                Some((k, v)) => (k.trim().to_ascii_lowercase(), Some(v.trim())),
                None => (part.to_ascii_lowercase(), None),
            };
            if seen.contains(&key) {
                return Err(DeflateNegotiationError16::DuplicateParameter(key));
            }
            seen.push(key.clone());
            let window_bits = |v: Option<&str>| -> Result<u8, DeflateNegotiationError16> {
                let text = v.ok_or_else(|| {
                    DeflateNegotiationError16::BadWindowBits(key.clone())
                })?;
                let bits: u8 = text
                    .parse()
                    .map_err(|_| DeflateNegotiationError16::BadWindowBits(text.to_string()))?;
                if !(8..=15).contains(&bits) {
                    return Err(DeflateNegotiationError16::BadWindowBits(text.to_string()));
                }
                Ok(bits)
            };
            match key.as_str() {
                "server_no_context_takeover" => params.server_no_context_takeover = true,
                "client_no_context_takeover" => params.client_no_context_takeover = true,
                "server_max_window_bits" => {
                    params.server_max_window_bits = window_bits(value)?;
                }
                "client_max_window_bits" => {
                    params.client_max_window_bits = window_bits(value)?;
                }
                other => {
                    return Err(DeflateNegotiationError16::UnknownParameter(
                        other.to_string(),
                    ))
                }
            }
        }
        return Ok(Some(params));
    }
    Ok(None)
}

/// Why a compressed message could not be processed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeflateMessageError16 {
    /// RSV1 was set on a continuation frame or a control
    /// frame, or compression was used without negotiation.
    BadRsv1,
    Inflate(InflateError16),
}

/// One endpoint's permessage-deflate state: compression
/// with or without context takeover, decompression with
/// the RFC 7692 empty-block trailer handling.
#[derive(Debug, Clone)]
pub struct PermessageDeflate16 {
    params: DeflateParams16,
    is_server: bool,
    send_history: Vec<u8>,
    recv_history: Vec<u8>,
}

impl PermessageDeflate16 {
    pub fn new(params: DeflateParams16, is_server: bool) -> Self {
        PermessageDeflate16 {
            params,
            is_server,
            send_history: Vec::new(),
            recv_history: Vec::new(),
        }
    }

    fn send_window(&self) -> (bool, usize) {
        if self.is_server {
            (
                self.params.server_no_context_takeover,
                1usize << self.params.server_max_window_bits,
            )
        } else {
            (
                self.params.client_no_context_takeover,
                1usize << self.params.client_max_window_bits,
            )
        }
    }

    fn recv_no_takeover(&self) -> bool {
        if self.is_server {
            self.params.client_no_context_takeover
        } else {
            self.params.server_no_context_takeover
        }
    }

    /// Compress one message. The returned bytes go in a
    /// data frame with RSV1 set. Per RFC 7692 the trailing
    /// empty stored block (00 00 FF FF) is stripped.
    pub fn compress16(&mut self, message: &[u8]) -> Vec<u8> {
        let (no_takeover, window) = self.send_window();
        let history: &[u8] = if no_takeover { &[] } else { &self.send_history };
        let mut compressed = deflate16(message, history, window);
        // Append the empty stored block trailer that RFC
        // 7692 strips: our deflate ends on a block boundary
        // after the end-of-block code, so model the strip
        // by trimming a trailing 00 00 FF FF if present.
        if compressed.ends_with(&[0x00, 0x00, 0xff, 0xff]) {
            compressed.truncate(compressed.len() - 4);
        }
        if no_takeover {
            self.send_history.clear();
        } else {
            self.send_history.extend_from_slice(message);
            let keep = window;
            if self.send_history.len() > keep {
                let drop = self.send_history.len() - keep;
                self.send_history.drain(..drop);
            }
        }
        compressed
    }

    /// Decompress one message payload from a frame with
    /// RSV1 set. `is_first_frame` must be true: RSV1 on a
    /// continuation frame is a protocol error.
    pub fn decompress16(
        &mut self,
        payload: &[u8],
        is_first_frame: bool,
        max_output: usize,
    ) -> Result<Vec<u8>, DeflateMessageError16> {
        if !is_first_frame {
            return Err(DeflateMessageError16::BadRsv1);
        }
        // Restore the stripped empty stored block trailer.
        let mut stream = payload.to_vec();
        stream.extend_from_slice(&[0x00, 0x00, 0xff, 0xff]);
        let history = if self.recv_no_takeover() {
            Vec::new()
        } else {
            self.recv_history.clone()
        };
        let message = inflate_with_history16(&stream, &history, max_output)
            .map_err(DeflateMessageError16::Inflate)?;
        if self.recv_no_takeover() {
            self.recv_history.clear();
        } else {
            self.recv_history.extend_from_slice(&message);
            if self.recv_history.len() > 32_768 {
                let drop = self.recv_history.len() - 32_768;
                self.recv_history.drain(..drop);
            }
        }
        Ok(message)
    }
}

/// Inflate where distances may reach back into `history`
/// (context takeover). The history prefixes the output
/// and is stripped from the result.
pub fn inflate_with_history16(
    bytes: &[u8],
    history: &[u8],
    max_output: usize,
) -> Result<Vec<u8>, InflateError16> {
    // Run the standard inflater on a stream whose output
    // starts as the history by decoding with a seeded
    // output buffer.
    let mut reader = BitReader16::new(bytes);
    let mut out = history.to_vec();
    let cap = history.len() + max_output;
    loop {
        let last = reader.bits(1)? == 1;
        let block_type = reader.bits(2)?;
        match block_type {
            0 => {
                reader.align_byte();
                let len_bytes = reader
                    .bytes
                    .get(reader.pos..reader.pos + 4)
                    .ok_or(InflateError16::Truncated)?;
                let len = u16::from_le_bytes([len_bytes[0], len_bytes[1]]);
                let nlen = u16::from_le_bytes([len_bytes[2], len_bytes[3]]);
                if len != !nlen {
                    return Err(InflateError16::BadStoredLength);
                }
                reader.pos += 4;
                let end = reader.pos + len as usize;
                let data = reader
                    .bytes
                    .get(reader.pos..end)
                    .ok_or(InflateError16::Truncated)?;
                out.extend_from_slice(data);
                if out.len() > cap {
                    return Err(InflateError16::OutputTooLarge);
                }
                reader.pos = end;
            }
            1 => {
                let (lit, dist) = fixed_tables16();
                inflate_block16(&mut reader, &lit, &dist, &mut out, cap)?;
            }
            2 => {
                // Reuse the plain inflater path for dynamic
                // blocks by decoding the remainder with the
                // history seeded through a fresh call is not
                // possible mid-stream; decode inline.
                let hlit = reader.bits(5)? as usize + 257;
                let hdist = reader.bits(5)? as usize + 1;
                let hclen = reader.bits(4)? as usize + 4;
                if hlit > 288 || hdist > 30 {
                    return Err(InflateError16::BadCodeLengths);
                }
                let mut clen_lengths = [0u8; 19];
                for &idx in CLEN_ORDER16.iter().take(hclen) {
                    clen_lengths[idx] = reader.bits(3)? as u8;
                }
                let clen = Huffman16::from_lengths(&clen_lengths)?;
                let total = hlit + hdist;
                let mut lengths = vec![0u8; total];
                let mut i = 0;
                while i < total {
                    let symbol = clen.decode(&mut reader)?;
                    match symbol {
                        0..=15 => {
                            lengths[i] = symbol as u8;
                            i += 1;
                        }
                        16 => {
                            if i == 0 {
                                return Err(InflateError16::BadCodeLengths);
                            }
                            let repeat = 3 + reader.bits(2)? as usize;
                            let prev = lengths[i - 1];
                            for _ in 0..repeat {
                                if i >= total {
                                    return Err(InflateError16::BadCodeLengths);
                                }
                                lengths[i] = prev;
                                i += 1;
                            }
                        }
                        17 => {
                            let repeat = 3 + reader.bits(3)? as usize;
                            i += repeat;
                            if i > total {
                                return Err(InflateError16::BadCodeLengths);
                            }
                        }
                        18 => {
                            let repeat = 11 + reader.bits(7)? as usize;
                            i += repeat;
                            if i > total {
                                return Err(InflateError16::BadCodeLengths);
                            }
                        }
                        _ => return Err(InflateError16::BadSymbol),
                    }
                }
                if lengths[256] == 0 {
                    return Err(InflateError16::BadCodeLengths);
                }
                let lit = Huffman16::from_lengths(&lengths[..hlit])?;
                let dist = Huffman16::from_lengths(&lengths[hlit..])?;
                inflate_block16(&mut reader, &lit, &dist, &mut out, cap)?;
            }
            _ => return Err(InflateError16::BadBlockType),
        }
        if last {
            return Ok(out.split_off(history.len()));
        }
    }
}

// ---------------------------------------------------------------------
// TLS 1.3 session resumption
// ---------------------------------------------------------------------

/// A session ticket issued after a full handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTicket16 {
    pub id: Vec<u8>,
    pub issued_at: u64,
    pub lifetime_secs: u32,
    pub age_add: u32,
    pub max_early_data: u32,
    pub binder: [u8; 32],
}

/// The resumption verdict for a ClientHello offering a
/// ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumptionVerdict16 {
    /// Ticket accepted; early data up to the byte cap may
    /// be processed.
    Resumed { max_early_data: u32 },
    /// Ticket accepted for resumption but early data is
    /// refused (replay risk or age skew).
    ResumedNoEarlyData,
    /// Ticket unknown, expired, or binder mismatch: fall
    /// back to a full handshake.
    FullHandshake,
}

/// Why issuing a ticket failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TicketError16 {
    DuplicateTicket,
    LifetimeTooLong,
}

/// Server-side ticket store with 0-RTT anti-replay.
#[derive(Debug, Clone, Default)]
pub struct SessionResumption16 {
    tickets: HashMap<Vec<u8>, SessionTicket16>,
    /// Strike register: ticket IDs whose early data was
    /// already accepted once.
    strikes: Vec<Vec<u8>>,
    resumed: u64,
    rejected: u64,
    early_data_accepted: u64,
    early_data_rejected: u64,
}

/// Maximum ticket lifetime: seven days (RFC 8446).
pub const MAX_TICKET_LIFETIME16: u32 = 604_800;
/// Acceptable ticket-age skew for early data, seconds.
pub const EARLY_DATA_SKEW16: u64 = 10;

fn binder_for16(id: &[u8], psk: &[u8]) -> [u8; 32] {
    // FNV-1a style mixing stands in for the HKDF binder
    // computation; the check semantics are what matter
    // here: the binder must match the ticket's PSK.
    let mut state = [0u8; 32];
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in id.iter().chain(psk.iter()) {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        hash ^= hash >> 29;
    }
    for i in 0..32 {
        hash = hash.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(13) ^ (i as u64 + 1);
        state[i] = (hash >> 32) as u8;
    }
    state
}

impl SessionResumption16 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Issue a ticket. Lifetimes past seven days refuse.
    pub fn issue16(
        &mut self,
        id: Vec<u8>,
        psk: &[u8],
        now: u64,
        lifetime_secs: u32,
        age_add: u32,
        max_early_data: u32,
    ) -> Result<SessionTicket16, TicketError16> {
        if lifetime_secs > MAX_TICKET_LIFETIME16 {
            return Err(TicketError16::LifetimeTooLong);
        }
        if self.tickets.contains_key(&id) {
            return Err(TicketError16::DuplicateTicket);
        }
        let ticket = SessionTicket16 {
            binder: binder_for16(&id, psk),
            id: id.clone(),
            issued_at: now,
            lifetime_secs,
            age_add,
            max_early_data,
        };
        self.tickets.insert(id, ticket.clone());
        Ok(ticket)
    }

    /// Evaluate a resumption attempt. `obfuscated_age_ms`
    /// is the client's ticket age plus `age_add`, as sent
    /// in the pre_shared_key extension.
    pub fn resume16(
        &mut self,
        id: &[u8],
        psk: &[u8],
        obfuscated_age_ms: u32,
        wants_early_data: bool,
        now: u64,
    ) -> ResumptionVerdict16 {
        let ticket = match self.tickets.get(id) {
            Some(t) => t.clone(),
            None => {
                self.rejected += 1;
                return ResumptionVerdict16::FullHandshake;
            }
        };
        if ticket.binder != binder_for16(id, psk) {
            self.rejected += 1;
            return ResumptionVerdict16::FullHandshake;
        }
        let age_secs = now.saturating_sub(ticket.issued_at);
        if age_secs > ticket.lifetime_secs as u64 {
            self.tickets.remove(id);
            self.rejected += 1;
            return ResumptionVerdict16::FullHandshake;
        }
        self.resumed += 1;
        if !wants_early_data || ticket.max_early_data == 0 {
            return ResumptionVerdict16::ResumedNoEarlyData;
        }
        // Early data needs a fresh age estimate: the
        // de-obfuscated client age must sit within the
        // skew window of the server's own age.
        let client_age_secs = (obfuscated_age_ms.wrapping_sub(ticket.age_add) / 1000) as u64;
        let skew = client_age_secs.abs_diff(age_secs);
        if skew > EARLY_DATA_SKEW16 {
            self.early_data_rejected += 1;
            return ResumptionVerdict16::ResumedNoEarlyData;
        }
        // Single-use strike register: a ticket's early
        // data is accepted at most once.
        if self.strikes.iter().any(|s| s == id) {
            self.early_data_rejected += 1;
            return ResumptionVerdict16::ResumedNoEarlyData;
        }
        self.strikes.push(id.to_vec());
        self.early_data_accepted += 1;
        ResumptionVerdict16::Resumed {
            max_early_data: ticket.max_early_data,
        }
    }

    pub fn resumed_count16(&self) -> u64 {
        self.resumed
    }

    pub fn rejected_count16(&self) -> u64 {
        self.rejected
    }

    pub fn early_data_accepted16(&self) -> u64 {
        self.early_data_accepted
    }

    pub fn early_data_rejected16(&self) -> u64 {
        self.early_data_rejected
    }
}

// ---------------------------------------------------------------------
// DNS-over-HTTPS answer cache
// ---------------------------------------------------------------------

/// Record types the cache understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DnsType16 {
    A,
    Aaaa,
    Cname,
    Soa,
    Other(u16),
}

impl DnsType16 {
    fn from_code(code: u16) -> Self {
        match code {
            1 => DnsType16::A,
            28 => DnsType16::Aaaa,
            5 => DnsType16::Cname,
            6 => DnsType16::Soa,
            other => DnsType16::Other(other),
        }
    }
}

/// One parsed resource record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsRecord16 {
    pub name: String,
    pub rtype: DnsType16,
    pub ttl: u32,
    pub rdata: Vec<u8>,
}

/// A parsed DNS response message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsResponse16 {
    pub id: u16,
    pub rcode: u8,
    pub truncated: bool,
    pub answers: Vec<DnsRecord16>,
    pub authority: Vec<DnsRecord16>,
}

/// Why a DNS message could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DnsParseError16 {
    Truncated,
    NotResponse,
    BadName,
    CompressionLoop,
}

fn read_name16(bytes: &[u8], mut pos: usize) -> Result<(String, usize), DnsParseError16> {
    let mut labels: Vec<String> = Vec::new();
    let mut jumped = false;
    let mut end_pos = pos;
    let mut jumps = 0;
    loop {
        let len = *bytes.get(pos).ok_or(DnsParseError16::Truncated)? as usize;
        if len == 0 {
            if !jumped {
                end_pos = pos + 1;
            }
            break;
        }
        if len & 0xc0 == 0xc0 {
            let next = *bytes.get(pos + 1).ok_or(DnsParseError16::Truncated)? as usize;
            let target = ((len & 0x3f) << 8) | next;
            if target >= bytes.len() {
                return Err(DnsParseError16::BadName);
            }
            if !jumped {
                end_pos = pos + 2;
                jumped = true;
            }
            jumps += 1;
            if jumps > 16 {
                return Err(DnsParseError16::CompressionLoop);
            }
            pos = target;
            continue;
        }
        if len & 0xc0 != 0 || len > 63 {
            return Err(DnsParseError16::BadName);
        }
        let start = pos + 1;
        let end = start + len;
        let label = bytes.get(start..end).ok_or(DnsParseError16::Truncated)?;
        labels.push(String::from_utf8_lossy(label).to_string());
        pos = end;
    }
    Ok((labels.join("."), end_pos))
}

fn read_records16(
    bytes: &[u8],
    mut pos: usize,
    count: usize,
) -> Result<(Vec<DnsRecord16>, usize), DnsParseError16> {
    let mut records = Vec::new();
    for _ in 0..count {
        let (name, next) = read_name16(bytes, pos)?;
        pos = next;
        let fields = bytes.get(pos..pos + 10).ok_or(DnsParseError16::Truncated)?;
        let rtype = DnsType16::from_code(u16::from_be_bytes([fields[0], fields[1]]));
        let ttl = u32::from_be_bytes([fields[4], fields[5], fields[6], fields[7]]);
        let rdlen = u16::from_be_bytes([fields[8], fields[9]]) as usize;
        pos += 10;
        let rdata = bytes
            .get(pos..pos + rdlen)
            .ok_or(DnsParseError16::Truncated)?
            .to_vec();
        pos += rdlen;
        records.push(DnsRecord16 {
            name,
            rtype,
            ttl,
            rdata,
        });
    }
    Ok((records, pos))
}

/// Parse a DNS response message in wire format.
pub fn parse_dns_response16(bytes: &[u8]) -> Result<DnsResponse16, DnsParseError16> {
    let header = bytes.get(..12).ok_or(DnsParseError16::Truncated)?;
    let id = u16::from_be_bytes([header[0], header[1]]);
    let flags = u16::from_be_bytes([header[2], header[3]]);
    if flags & 0x8000 == 0 {
        return Err(DnsParseError16::NotResponse);
    }
    let truncated = flags & 0x0200 != 0;
    let rcode = (flags & 0x000f) as u8;
    let qd = u16::from_be_bytes([header[4], header[5]]) as usize;
    let an = u16::from_be_bytes([header[6], header[7]]) as usize;
    let ns = u16::from_be_bytes([header[8], header[9]]) as usize;
    let mut pos = 12;
    for _ in 0..qd {
        let (_, next) = read_name16(bytes, pos)?;
        pos = next + 4;
        if pos > bytes.len() {
            return Err(DnsParseError16::Truncated);
        }
    }
    let (answers, next) = read_records16(bytes, pos, an)?;
    let (authority, _) = read_records16(bytes, next, ns)?;
    Ok(DnsResponse16 {
        id,
        rcode,
        truncated,
        answers,
        authority,
    })
}

/// What the cache hands back for a lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DohLookup16 {
    /// Fresh answer records with remaining TTLs.
    Hit(Vec<DnsRecord16>),
    /// Expired but inside the stale window: serve now,
    /// revalidate in the background.
    Stale(Vec<DnsRecord16>),
    /// A cached NXDOMAIN/NODATA still in its negative TTL.
    NegativeHit,
    /// Nothing usable cached.
    Miss,
}

#[derive(Debug, Clone)]
struct DohEntry16 {
    records: Vec<DnsRecord16>,
    negative: bool,
    stored_at: u64,
    ttl: u64,
}

/// A DoH answer cache with per-record TTLs, negative
/// caching, and stale-while-revalidate.
#[derive(Debug, Clone)]
pub struct DohCache16 {
    entries: HashMap<(String, DnsType16), DohEntry16>,
    stale_window: u64,
    hits: u64,
    stale_hits: u64,
    negative_hits: u64,
    misses: u64,
}

impl DohCache16 {
    pub fn new(stale_window_secs: u64) -> Self {
        DohCache16 {
            entries: HashMap::new(),
            stale_window: stale_window_secs,
            hits: 0,
            stale_hits: 0,
            negative_hits: 0,
            misses: 0,
        }
    }

    fn key(name: &str, rtype: DnsType16) -> (String, DnsType16) {
        (name.trim_end_matches('.').to_ascii_lowercase(), rtype)
    }

    /// Store a parsed response for a query. Truncated
    /// responses and SERVFAIL are never cached. NXDOMAIN
    /// and empty answers cache negatively for the SOA
    /// minimum (or the SOA TTL when smaller).
    pub fn store16(&mut self, name: &str, rtype: DnsType16, response: &DnsResponse16, now: u64) {
        if response.truncated || response.rcode == 2 {
            return;
        }
        let key = Self::key(name, rtype);
        let matching: Vec<DnsRecord16> = response
            .answers
            .iter()
            .filter(|r| r.rtype == rtype || r.rtype == DnsType16::Cname)
            .cloned()
            .collect();
        if response.rcode == 3 || matching.is_empty() {
            let negative_ttl = response
                .authority
                .iter()
                .find(|r| r.rtype == DnsType16::Soa)
                .map(|soa| {
                    let minimum = soa
                        .rdata
                        .get(soa.rdata.len().saturating_sub(4)..)
                        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
                        .unwrap_or(soa.ttl);
                    soa.ttl.min(minimum) as u64
                })
                .unwrap_or(60);
            self.entries.insert(
                key,
                DohEntry16 {
                    records: Vec::new(),
                    negative: true,
                    stored_at: now,
                    ttl: negative_ttl,
                },
            );
            return;
        }
        let ttl = matching.iter().map(|r| r.ttl).min().unwrap_or(0) as u64;
        self.entries.insert(
            key,
            DohEntry16 {
                records: matching,
                negative: false,
                stored_at: now,
                ttl,
            },
        );
    }

    /// Look up a name. Fresh entries report remaining
    /// TTLs; expired entries inside the stale window
    /// report as stale; older entries miss and drop.
    pub fn lookup16(&mut self, name: &str, rtype: DnsType16, now: u64) -> DohLookup16 {
        let key = Self::key(name, rtype);
        let entry = match self.entries.get(&key) {
            Some(e) => e,
            None => {
                self.misses += 1;
                return DohLookup16::Miss;
            }
        };
        let age = now.saturating_sub(entry.stored_at);
        if age < entry.ttl {
            if entry.negative {
                self.negative_hits += 1;
                return DohLookup16::NegativeHit;
            }
            let remaining = (entry.ttl - age) as u32;
            let records = entry
                .records
                .iter()
                .map(|r| DnsRecord16 {
                    ttl: r.ttl.min(remaining),
                    ..r.clone()
                })
                .collect();
            self.hits += 1;
            return DohLookup16::Hit(records);
        }
        if !entry.negative && age < entry.ttl + self.stale_window {
            let records = entry.records.clone();
            self.stale_hits += 1;
            return DohLookup16::Stale(records);
        }
        self.entries.remove(&key);
        self.misses += 1;
        DohLookup16::Miss
    }

    pub fn hits16(&self) -> u64 {
        self.hits
    }

    pub fn stale_hits16(&self) -> u64 {
        self.stale_hits
    }

    pub fn negative_hits16(&self) -> u64 {
        self.negative_hits
    }

    pub fn misses16(&self) -> u64 {
        self.misses
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_round_trip_all_widths() {
        for value in [0u64, 63, 64, 16_383, 16_384, 1_073_741_823, 1_073_741_824, u64::MAX >> 2] {
            let encoded = encode_varint16(value);
            let (decoded, used) = decode_varint16(&encoded).unwrap();
            assert_eq!(decoded, value);
            assert_eq!(used, encoded.len());
        }
        assert_eq!(decode_varint16(&[0x40]), None);
    }

    #[test]
    fn datagram_frames_round_trip() {
        let frame = encode_datagram_frame16(b"hello", true);
        let (payload, used) = decode_datagram_frame16(&frame).unwrap();
        assert_eq!(payload, b"hello");
        assert_eq!(used, frame.len());
        let frame = encode_datagram_frame16(b"hello", false);
        let (payload, used) = decode_datagram_frame16(&frame).unwrap();
        assert_eq!(payload, b"hello");
        assert_eq!(used, frame.len());
        // A length-framed datagram leaves following bytes.
        let mut two = encode_datagram_frame16(b"ab", true);
        two.extend(encode_datagram_frame16(b"cd", true));
        let (first, used) = decode_datagram_frame16(&two).unwrap();
        assert_eq!(first, b"ab");
        let (second, _) = decode_datagram_frame16(&two[used..]).unwrap();
        assert_eq!(second, b"cd");
        assert_eq!(decode_datagram_frame16(&[0x31, 0x05, 0x01]), Err(DatagramError16::Malformed));
        assert_eq!(decode_datagram_frame16(&[0x02]), Err(DatagramError16::Malformed));
    }

    #[test]
    fn datagram_endpoint_flow_accounting() {
        let mut endpoint = DatagramEndpoint16::new();
        assert_eq!(endpoint.send16(0, b"x", true), Err(DatagramError16::NotNegotiated));
        endpoint.negotiate16(64);
        endpoint.open_flow16(4).unwrap();
        assert_eq!(endpoint.open_flow16(5), Err(DatagramError16::BadStreamId(5)));
        let frame = endpoint.send16(4, b"ping", true).unwrap();
        assert_eq!(endpoint.sent_count16(), 1);
        // The same frame comes back in: demultiplexed to
        // stream 4's inbox without the quarter ID.
        endpoint.receive16(&frame).unwrap();
        assert_eq!(endpoint.take_inbox16(4), vec![b"ping".to_vec()]);
        assert_eq!(endpoint.received_count16(), 1);
        // Unknown flow datagrams drop with a count.
        let mut other = DatagramEndpoint16::new();
        other.negotiate16(64);
        let stray = other.send16(8, b"lost", true).unwrap();
        endpoint.receive16(&stray).unwrap();
        assert_eq!(endpoint.dropped_unknown_flow16(), 1);
        // Oversized payloads refuse and count.
        let big = vec![0u8; 100];
        assert!(matches!(
            endpoint.send16(4, &big, true),
            Err(DatagramError16::TooLarge { .. })
        ));
        assert_eq!(endpoint.dropped_oversized16(), 1);
    }

    #[test]
    fn deflate_inflate_round_trip() {
        let samples: Vec<Vec<u8>> = vec![
            Vec::new(),
            b"a".to_vec(),
            b"hello hello hello hello hello".to_vec(),
            (0..5000u32).map(|i| (i % 251) as u8).collect(),
            vec![b'x'; 10_000],
        ];
        for sample in samples {
            let compressed = deflate16(&sample, &[], 32_768);
            let restored = inflate16(&compressed, 1_000_000).unwrap();
            assert_eq!(restored, sample);
        }
        // Repetitive data actually shrinks.
        let data = vec![b'x'; 10_000];
        assert!(deflate16(&data, &[], 32_768).len() < 200);
    }

    #[test]
    fn inflate_rejects_bad_streams() {
        // Reserved block type 3.
        assert_eq!(inflate16(&[0b111], 100), Err(InflateError16::BadBlockType));
        // Stored block with a wrong NLEN.
        let bad = [0b001u8, 0x01, 0x00, 0x00, 0x00, b'a'];
        assert_eq!(inflate16(&bad, 100), Err(InflateError16::BadStoredLength));
        // Truncated fixed block.
        assert_eq!(inflate16(&[0b011], 100), Err(InflateError16::Truncated));
        // Output cap.
        let compressed = deflate16(&vec![b'y'; 5000], &[], 32_768);
        assert_eq!(inflate16(&compressed, 100), Err(InflateError16::OutputTooLarge));
    }

    #[test]
    fn inflate_stored_block() {
        // Final stored block: LEN=3, NLEN=~3, "abc".
        let stream = [0b001u8, 0x03, 0x00, 0xfc, 0xff, b'a', b'b', b'c'];
        assert_eq!(inflate16(&stream, 100).unwrap(), b"abc");
    }

    #[test]
    fn permessage_deflate_negotiation() {
        let params = parse_permessage_deflate16(
            "permessage-deflate; server_no_context_takeover; client_max_window_bits=12",
        )
        .unwrap()
        .unwrap();
        assert!(params.server_no_context_takeover);
        assert!(!params.client_no_context_takeover);
        assert_eq!(params.client_max_window_bits, 12);
        assert_eq!(params.server_max_window_bits, 15);
        assert_eq!(parse_permessage_deflate16("x-other-ext").unwrap(), None);
        assert!(matches!(
            parse_permessage_deflate16("permessage-deflate; bogus=1"),
            Err(DeflateNegotiationError16::UnknownParameter(_))
        ));
        assert!(matches!(
            parse_permessage_deflate16("permessage-deflate; server_max_window_bits=7"),
            Err(DeflateNegotiationError16::BadWindowBits(_))
        ));
        assert!(matches!(
            parse_permessage_deflate16(
                "permessage-deflate; client_no_context_takeover; client_no_context_takeover"
            ),
            Err(DeflateNegotiationError16::DuplicateParameter(_))
        ));
    }

    #[test]
    fn permessage_deflate_context_takeover() {
        let params = DeflateParams16::default();
        let mut client = PermessageDeflate16::new(params.clone(), false);
        let mut server = PermessageDeflate16::new(params, true);
        let first = b"the quick brown fox jumps over the lazy dog";
        let wire = client.compress16(first);
        assert_eq!(server.decompress16(&wire, true, 1_000_000).unwrap(), first);
        // Second message reuses history: it compresses
        // smaller with takeover than without.
        let second = b"the quick brown fox jumps over the lazy dog again";
        let wire2 = client.compress16(second);
        assert_eq!(server.decompress16(&wire2, true, 1_000_000).unwrap(), second);
        let mut fresh = PermessageDeflate16::new(DeflateParams16::default(), false);
        let wire_fresh = fresh.compress16(second);
        assert!(wire2.len() <= wire_fresh.len());
        // RSV1 on a continuation frame refuses.
        assert_eq!(
            server.decompress16(&wire2, false, 1_000_000),
            Err(DeflateMessageError16::BadRsv1)
        );
    }

    #[test]
    fn permessage_deflate_no_takeover_resets() {
        let params = DeflateParams16 {
            client_no_context_takeover: true,
            server_no_context_takeover: true,
            ..DeflateParams16::default()
        };
        let mut client = PermessageDeflate16::new(params.clone(), false);
        let mut server = PermessageDeflate16::new(params, true);
        let message = b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let wire = client.compress16(message);
        assert_eq!(server.decompress16(&wire, true, 1_000_000).unwrap(), message);
        let wire2 = client.compress16(message);
        assert_eq!(wire, wire2, "no takeover: identical messages compress identically");
        assert_eq!(server.decompress16(&wire2, true, 1_000_000).unwrap(), message);
    }

    #[test]
    fn session_ticket_resumption_flow() {
        let mut server = SessionResumption16::new();
        let ticket = server
            .issue16(vec![1, 2, 3], b"psk", 1000, 3600, 7, 16_384)
            .unwrap();
        assert_eq!(
            server.issue16(vec![1, 2, 3], b"psk", 1000, 3600, 7, 0),
            Err(TicketError16::DuplicateTicket)
        );
        assert_eq!(
            server.issue16(vec![9], b"psk", 1000, MAX_TICKET_LIFETIME16 + 1, 0, 0),
            Err(TicketError16::LifetimeTooLong)
        );
        // Age 5s at now=1005: obfuscated age = 5000 + age_add.
        let verdict = server.resume16(&ticket.id, b"psk", 5000 + 7, true, 1005);
        assert_eq!(verdict, ResumptionVerdict16::Resumed { max_early_data: 16_384 });
        // Replay of the same ticket's early data refuses
        // the early data but still resumes.
        let verdict = server.resume16(&ticket.id, b"psk", 5000 + 7, true, 1005);
        assert_eq!(verdict, ResumptionVerdict16::ResumedNoEarlyData);
        assert_eq!(server.early_data_accepted16(), 1);
        assert_eq!(server.early_data_rejected16(), 1);
        // Wrong PSK: binder mismatch, full handshake.
        assert_eq!(
            server.resume16(&ticket.id, b"wrong", 5000 + 7, true, 1005),
            ResumptionVerdict16::FullHandshake
        );
        // Expired ticket: full handshake, ticket dropped.
        assert_eq!(
            server.resume16(&ticket.id, b"psk", 0, false, 1000 + 3601),
            ResumptionVerdict16::FullHandshake
        );
        assert_eq!(
            server.resume16(&ticket.id, b"psk", 0, false, 1005),
            ResumptionVerdict16::FullHandshake
        );
        // Unknown ticket.
        assert_eq!(
            server.resume16(&[42], b"psk", 0, false, 1005),
            ResumptionVerdict16::FullHandshake
        );
        assert_eq!(server.resumed_count16(), 2);
    }

    #[test]
    fn session_ticket_age_skew_blocks_early_data() {
        let mut server = SessionResumption16::new();
        let ticket = server.issue16(vec![7], b"psk", 0, 3600, 100, 4096).unwrap();
        // Client claims age 0 while the server sees 100s.
        let verdict = server.resume16(&ticket.id, b"psk", 100, true, 100);
        assert_eq!(verdict, ResumptionVerdict16::ResumedNoEarlyData);
        // Matching age accepts.
        let verdict = server.resume16(&ticket.id, b"psk", 100_000 + 100, true, 100);
        assert_eq!(verdict, ResumptionVerdict16::Resumed { max_early_data: 4096 });
    }

    fn dns_response_bytes(rcode: u8, answers: &[(u16, u32, Vec<u8>)], soa_minimum: Option<u32>) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&0x1234u16.to_be_bytes());
        let flags: u16 = 0x8180 | rcode as u16;
        out.extend_from_slice(&flags.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes()); // qd
        out.extend_from_slice(&(answers.len() as u16).to_be_bytes()); // an
        out.extend_from_slice(&(if soa_minimum.is_some() { 1 } else { 0 } as u16).to_be_bytes()); // ns
        out.extend_from_slice(&0u16.to_be_bytes()); // ar
        // Question: example.com A IN
        out.push(7);
        out.extend_from_slice(b"example");
        out.push(3);
        out.extend_from_slice(b"com");
        out.push(0);
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        for (rtype, ttl, rdata) in answers {
            out.extend_from_slice(&[0xc0, 0x0c]); // name pointer to question
            out.extend_from_slice(&rtype.to_be_bytes());
            out.extend_from_slice(&1u16.to_be_bytes());
            out.extend_from_slice(&ttl.to_be_bytes());
            out.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
            out.extend_from_slice(rdata);
        }
        if let Some(minimum) = soa_minimum {
            out.extend_from_slice(&[0xc0, 0x0c]);
            out.extend_from_slice(&6u16.to_be_bytes());
            out.extend_from_slice(&1u16.to_be_bytes());
            out.extend_from_slice(&600u32.to_be_bytes());
            // SOA rdata: mname + rname (root pointers) + 5 u32s
            let mut rdata = vec![0u8, 0];
            for value in [1u32, 7200, 3600, 1_209_600, minimum] {
                rdata.extend_from_slice(&value.to_be_bytes());
            }
            out.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
            out.extend_from_slice(&rdata);
        }
        out
    }

    #[test]
    fn dns_wire_parsing_with_compression() {
        let bytes = dns_response_bytes(0, &[(1, 300, vec![93, 184, 216, 34])], None);
        let response = parse_dns_response16(&bytes).unwrap();
        assert_eq!(response.id, 0x1234);
        assert_eq!(response.rcode, 0);
        assert_eq!(response.answers.len(), 1);
        assert_eq!(response.answers[0].name, "example.com");
        assert_eq!(response.answers[0].ttl, 300);
        assert_eq!(response.answers[0].rdata, vec![93, 184, 216, 34]);
        // A query (QR bit clear) refuses.
        let mut query = bytes.clone();
        query[2] &= 0x7f;
        assert_eq!(parse_dns_response16(&query), Err(DnsParseError16::NotResponse));
        assert_eq!(parse_dns_response16(&bytes[..5]), Err(DnsParseError16::Truncated));
    }

    #[test]
    fn doh_cache_ttl_and_stale() {
        let mut cache = DohCache16::new(30);
        let bytes = dns_response_bytes(0, &[(1, 100, vec![1, 2, 3, 4])], None);
        let response = parse_dns_response16(&bytes).unwrap();
        cache.store16("Example.COM.", DnsType16::A, &response, 1000);
        match cache.lookup16("example.com", DnsType16::A, 1040) {
            DohLookup16::Hit(records) => {
                assert_eq!(records.len(), 1);
                assert_eq!(records[0].ttl, 60);
            }
            other => panic!("expected hit, got {other:?}"),
        }
        // Past TTL but inside the stale window.
        assert!(matches!(
            cache.lookup16("example.com", DnsType16::A, 1110),
            DohLookup16::Stale(_)
        ));
        // Past the stale window: miss.
        assert_eq!(cache.lookup16("example.com", DnsType16::A, 1200), DohLookup16::Miss);
        assert_eq!(cache.hits16(), 1);
        assert_eq!(cache.stale_hits16(), 1);
        assert_eq!(cache.misses16(), 1);
    }

    #[test]
    fn doh_cache_negative_and_uncacheable() {
        let mut cache = DohCache16::new(30);
        let nx = parse_dns_response16(&dns_response_bytes(3, &[], Some(120))).unwrap();
        cache.store16("gone.example", DnsType16::A, &nx, 0);
        assert_eq!(cache.lookup16("gone.example", DnsType16::A, 60), DohLookup16::NegativeHit);
        // Negative TTL is min(SOA TTL 600, minimum 120).
        assert_eq!(cache.lookup16("gone.example", DnsType16::A, 121), DohLookup16::Miss);
        // SERVFAIL never caches.
        let servfail = parse_dns_response16(&dns_response_bytes(2, &[], None)).unwrap();
        cache.store16("bad.example", DnsType16::A, &servfail, 0);
        assert_eq!(cache.lookup16("bad.example", DnsType16::A, 1), DohLookup16::Miss);
        // Truncated responses never cache.
        let mut truncated = parse_dns_response16(&dns_response_bytes(0, &[(1, 100, vec![1, 1, 1, 1])], None)).unwrap();
        truncated.truncated = true;
        cache.store16("tc.example", DnsType16::A, &truncated, 0);
        assert_eq!(cache.lookup16("tc.example", DnsType16::A, 1), DohLookup16::Miss);
        assert_eq!(cache.negative_hits16(), 1);
    }

    #[test]
    fn doh_cache_cname_chain_kept() {
        let mut cache = DohCache16::new(0);
        let response = parse_dns_response16(&dns_response_bytes(
            0,
            &[(5, 200, vec![0xc0, 0x0c]), (1, 50, vec![5, 6, 7, 8])],
            None,
        ))
        .unwrap();
        cache.store16("example.com", DnsType16::A, &response, 0);
        match cache.lookup16("example.com", DnsType16::A, 10) {
            DohLookup16::Hit(records) => {
                assert_eq!(records.len(), 2);
                // Remaining TTL is capped by the shortest.
                assert!(records.iter().all(|r| r.ttl <= 40));
            }
            other => panic!("expected hit, got {other:?}"),
        }
    }
}
