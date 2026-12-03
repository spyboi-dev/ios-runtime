//! Round 10: PDF linearization with hint tables, TrueType
//! composite glyph point matching, and ICC LUT-based
//! profile conversion.

use std::fmt;

use crate::round7::{GlyphOutline7, OutlinePoint7};
use crate::round9::parse_icc_tags9;

#[derive(Debug, Clone, PartialEq)]
pub enum Round10Error {
    InvalidLinearized(String),
    InvalidHint(String),
    InvalidFont(String),
    InvalidProfile(String),
    OutOfRange(String),
}

impl fmt::Display for Round10Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round10Error::InvalidLinearized(m) => write!(f, "invalid linearized pdf: {m}"),
            Round10Error::InvalidHint(m) => write!(f, "invalid hint table: {m}"),
            Round10Error::InvalidFont(m) => write!(f, "invalid font: {m}"),
            Round10Error::InvalidProfile(m) => write!(f, "invalid profile: {m}"),
            Round10Error::OutOfRange(m) => write!(f, "out of range: {m}"),
        }
    }
}

impl std::error::Error for Round10Error {}

pub type Round10Result<T> = Result<T, Round10Error>;

fn err_lin(msg: &str) -> Round10Error {
    Round10Error::InvalidLinearized(msg.to_string())
}

fn err_hint(msg: &str) -> Round10Error {
    Round10Error::InvalidHint(msg.to_string())
}

fn err_font(msg: &str) -> Round10Error {
    Round10Error::InvalidFont(msg.to_string())
}

fn err_prof(msg: &str) -> Round10Error {
    Round10Error::InvalidProfile(msg.to_string())
}

// ----------------------------------------------------------------
// Bit-packed fields (PDF hint tables pack fields MSB-first)
// ----------------------------------------------------------------

struct BitWriter10 {
    bytes: Vec<u8>,
    cur: u32,
    nbits: u32,
}

impl BitWriter10 {
    fn new() -> Self {
        BitWriter10 {
            bytes: Vec::new(),
            cur: 0,
            nbits: 0,
        }
    }

    fn write(&mut self, value: u64, bits: u32) {
        if bits == 0 {
            return;
        }
        let mut remaining = bits;
        let mut v = value;
        while remaining > 0 {
            let take = remaining.min(32 - self.nbits);
            let shift = remaining - take;
            let chunk = if shift >= 64 {
                0
            } else {
                ((v >> shift) & ((1u64 << take) - 1)) as u32
            };
            // take == 32 only when the accumulator is empty.
            self.cur = if take == 32 {
                chunk
            } else {
                (self.cur << take) | chunk
            };
            self.nbits += take;
            remaining -= take;
            // Keep the not-yet-written low bits; fields wider
            // than 64 bits (shared-object signatures) write
            // leading zeros first.
            v = if shift == 0 {
                0
            } else if shift >= 64 {
                v
            } else {
                v & ((1u64 << shift) - 1)
            };
            if self.nbits == 32 {
                self.bytes.extend_from_slice(&self.cur.to_be_bytes());
                self.cur = 0;
                self.nbits = 0;
            }
        }
    }

    fn align(&mut self) {
        if self.nbits > 0 {
            let pad = 32 - self.nbits;
            self.cur <<= pad;
            self.bytes.extend_from_slice(&self.cur.to_be_bytes());
            self.cur = 0;
            self.nbits = 0;
            // Trim the fully-zero padding bytes past the byte
            // boundary the partial word occupied.
            let used = (self.bytes.len() as u32) - (pad / 8);
            self.bytes.truncate(used as usize);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.align();
        self.bytes
    }
}

struct BitReader10<'a> {
    bytes: &'a [u8],
    pos_bits: usize,
}

impl<'a> BitReader10<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        BitReader10 { bytes, pos_bits: 0 }
    }

    fn read(&mut self, bits: u32) -> Round10Result<u64> {
        if bits == 0 {
            return Ok(0);
        }
        if bits > 64 {
            return Err(err_hint("field wider than 64 bits"));
        }
        let total = self.bytes.len() * 8;
        if self.pos_bits + bits as usize > total {
            return Err(err_hint("hint table truncated"));
        }
        let mut value: u64 = 0;
        for _ in 0..bits {
            let byte = self.bytes[self.pos_bits / 8];
            let bit = (byte >> (7 - (self.pos_bits % 8))) & 1;
            value = (value << 1) | bit as u64;
            self.pos_bits += 1;
        }
        Ok(value)
    }

    fn align(&mut self) {
        let rem = self.pos_bits % 8;
        if rem != 0 {
            self.pos_bits += 8 - rem;
        }
    }

    fn byte_pos(&self) -> usize {
        self.pos_bits / 8
    }
}

fn bits_needed10(max_delta: u64) -> u32 {
    if max_delta == 0 {
        0
    } else {
        64 - max_delta.leading_zeros()
    }
}

// ----------------------------------------------------------------
// PDF hint tables (PDF 32000-1:2008, Annex F)
// ----------------------------------------------------------------

/// One shared-object reference inside a page hint entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedRef10 {
    /// Index of the shared object in the shared object table
    /// (0-based from the first shared object).
    pub shared_index: u32,
    /// Identifier distinguishing references to the same
    /// shared object from different pages.
    pub identifier: u32,
    /// Numerator of the fraction of the shared object the
    /// page references (denominator lives in the header).
    pub fraction_numerator: u32,
}

/// One page offset hint table entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageHint10 {
    /// Total objects making up the page, including shared
    /// objects it references.
    pub object_count: u32,
    /// Byte length of the page's own objects.
    pub page_length: u64,
    /// Offset of the content stream object from the start
    /// of the page.
    pub content_offset: u64,
    /// Byte length of the content stream object.
    pub content_length: u64,
    pub shared_refs: Vec<SharedRef10>,
}

/// The decoded page offset hint table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageHints10 {
    /// Byte offset of the first page's first object.
    pub first_page_location: u64,
    /// Denominator of the shared object fraction.
    pub fraction_denominator: u32,
    pub pages: Vec<PageHint10>,
}

impl PageHints10 {
    /// Byte offset of page `index` (0-based).
    pub fn page_location10(&self, index: usize) -> Option<u64> {
        if index >= self.pages.len() {
            return None;
        }
        let mut at = self.first_page_location;
        for page in &self.pages[..index] {
            at += page.page_length;
        }
        Some(at)
    }
}

/// One shared object hint table entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedHint10 {
    /// Byte length of the shared object.
    pub length: u64,
    /// 16-byte signature when the signature flag was set.
    pub signature: Option<[u8; 16]>,
}

/// The decoded shared object hint table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedHints10 {
    pub first_object_number: u32,
    pub first_location: u64,
    pub entries: Vec<SharedHint10>,
}

impl SharedHints10 {
    /// Byte offset of shared object `index` (0-based).
    pub fn shared_location10(&self, index: usize) -> Option<u64> {
        if index >= self.entries.len() {
            return None;
        }
        let mut at = self.first_location;
        for entry in &self.entries[..index] {
            at += entry.length;
        }
        Some(at)
    }
}

fn encode_page_hints10(hints: &PageHints10) -> Round10Result<Vec<u8>> {
    if hints.pages.is_empty() {
        return Err(err_hint("page hint table needs at least one page"));
    }
    let least_objects = hints.pages.iter().map(|p| p.object_count).min().unwrap() as u64;
    let least_length = hints.pages.iter().map(|p| p.page_length).min().unwrap();
    let least_content_offset = hints
        .pages
        .iter()
        .map(|p| p.content_offset)
        .min()
        .unwrap();
    let least_content_length = hints
        .pages
        .iter()
        .map(|p| p.content_length)
        .min()
        .unwrap();
    let bits_objects = bits_needed10(
        hints
            .pages
            .iter()
            .map(|p| p.object_count as u64 - least_objects)
            .max()
            .unwrap(),
    );
    let bits_length = bits_needed10(
        hints
            .pages
            .iter()
            .map(|p| p.page_length - least_length)
            .max()
            .unwrap(),
    );
    let bits_content_offset = bits_needed10(
        hints
            .pages
            .iter()
            .map(|p| p.content_offset - least_content_offset)
            .max()
            .unwrap(),
    );
    let bits_content_length = bits_needed10(
        hints
            .pages
            .iter()
            .map(|p| p.content_length - least_content_length)
            .max()
            .unwrap(),
    );
    let max_shared_index = hints
        .pages
        .iter()
        .flat_map(|p| p.shared_refs.iter().map(|r| r.shared_index as u64))
        .max()
        .unwrap_or(0);
    let max_identifier = hints
        .pages
        .iter()
        .flat_map(|p| p.shared_refs.iter().map(|r| r.identifier as u64))
        .max()
        .unwrap_or(0);
    let max_numerator = hints
        .pages
        .iter()
        .flat_map(|p| p.shared_refs.iter().map(|r| r.fraction_numerator as u64))
        .max()
        .unwrap_or(0);
    let bits_shared_number = bits_needed10(max_shared_index);
    let bits_identifier = bits_needed10(max_identifier);
    let bits_numerator = bits_needed10(max_numerator);
    if hints.fraction_denominator == 0 {
        return Err(err_hint("fraction denominator is zero"));
    }

    let mut w = BitWriter10::new();
    w.write(least_objects, 32);
    w.write(hints.first_page_location, 32);
    w.write(bits_objects as u64, 16);
    w.write(least_length, 32);
    w.write(bits_length as u64, 16);
    w.write(least_content_offset, 32);
    w.write(bits_content_offset as u64, 16);
    w.write(least_content_length, 32);
    w.write(bits_content_length as u64, 16);
    w.write(bits_shared_number as u64, 16);
    w.write(bits_identifier as u64, 16);
    w.write(bits_numerator as u64, 16);
    w.write(hints.fraction_denominator as u64, 16);
    for page in &hints.pages {
        w.write(page.object_count as u64 - least_objects, bits_objects);
        w.write(page.page_length - least_length, bits_length);
        w.write(page.content_offset - least_content_offset, bits_content_offset);
        w.write(page.content_length - least_content_length, bits_content_length);
        for r in &page.shared_refs {
            w.write(r.shared_index as u64, bits_shared_number);
            w.write(r.identifier as u64, bits_identifier);
            w.write(r.fraction_numerator as u64, bits_numerator);
        }
    }
    Ok(w.finish())
}

/// Decode the page offset hint table at the start of a hint
/// stream. `physical_counts` gives, per page, how many
/// objects physically sit in the page's byte range; the
/// shared-reference count of an entry is its object count
/// minus that physical count (Annex F).
pub fn decode_page_hints10(
    hint_bytes: &[u8],
    physical_counts: &[u32],
) -> Round10Result<(PageHints10, usize)> {
    let mut r = BitReader10::new(hint_bytes);
    let least_objects = r.read(32)?;
    let first_page_location = r.read(32)?;
    let bits_objects = r.read(16)? as u32;
    let least_length = r.read(32)?;
    let bits_length = r.read(16)? as u32;
    let least_content_offset = r.read(32)?;
    let bits_content_offset = r.read(16)? as u32;
    let least_content_length = r.read(32)?;
    let bits_content_length = r.read(16)? as u32;
    let bits_shared_number = r.read(16)? as u32;
    let bits_identifier = r.read(16)? as u32;
    let bits_numerator = r.read(16)? as u32;
    let fraction_denominator = r.read(16)? as u32;
    if fraction_denominator == 0 {
        return Err(err_hint("fraction denominator is zero"));
    }
    let mut pages = Vec::with_capacity(physical_counts.len());
    for (i, physical) in physical_counts.iter().enumerate() {
        let object_count = least_objects + r.read(bits_objects)?;
        let page_length = least_length + r.read(bits_length)?;
        let content_offset = least_content_offset + r.read(bits_content_offset)?;
        let content_length = least_content_length + r.read(bits_content_length)?;
        if object_count < *physical as u64 {
            return Err(err_hint(&format!(
                "page {i} object count {object_count} below physical count {physical}"
            )));
        }
        let shared_count = (object_count - *physical as u64) as usize;
        let mut shared_refs = Vec::with_capacity(shared_count);
        for _ in 0..shared_count {
            shared_refs.push(SharedRef10 {
                shared_index: r.read(bits_shared_number)? as u32,
                identifier: r.read(bits_identifier)? as u32,
                fraction_numerator: r.read(bits_numerator)? as u32,
            });
        }
        pages.push(PageHint10 {
            object_count: object_count as u32,
            page_length,
            content_offset,
            content_length,
            shared_refs,
        });
    }
    r.align();
    Ok((
        PageHints10 {
            first_page_location,
            fraction_denominator,
            pages,
        },
        r.byte_pos(),
    ))
}

fn encode_shared_hints10(hints: &SharedHints10) -> Vec<u8> {
    let least_length = hints.entries.iter().map(|e| e.length).min().unwrap_or(0);
    let bits_length = bits_needed10(
        hints
            .entries
            .iter()
            .map(|e| e.length - least_length)
            .max()
            .unwrap_or(0),
    );
    let mut w = BitWriter10::new();
    w.write(hints.first_object_number as u64, 32);
    w.write(hints.first_location, 32);
    w.write(least_length, 32);
    w.write(bits_length as u64, 16);
    for entry in &hints.entries {
        w.write(entry.length - least_length, bits_length);
        match &entry.signature {
            None => w.write(0, 1),
            Some(sig) => {
                w.write(1, 1);
                for byte in sig {
                    w.write(*byte as u64, 8);
                }
            }
        }
    }
    w.finish()
}

/// Decode the shared object hint table. `count` is the
/// number of shared objects (from the page hints' highest
/// referenced index + 1, or the file's object inventory).
pub fn decode_shared_hints10(bytes: &[u8], count: usize) -> Round10Result<SharedHints10> {
    let mut r = BitReader10::new(bytes);
    let first_object_number = r.read(32)? as u32;
    let first_location = r.read(32)?;
    let least_length = r.read(32)?;
    let bits_length = r.read(16)? as u32;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let length = least_length + r.read(bits_length)?;
        let flag = r.read(1)?;
        let signature = if flag == 1 {
            let mut sig = [0u8; 16];
            for byte in sig.iter_mut() {
                *byte = r.read(8)? as u8;
            }
            Some(sig)
        } else {
            None
        };
        entries.push(SharedHint10 { length, signature });
    }
    Ok(SharedHints10 {
        first_object_number,
        first_location,
        entries,
    })
}

/// Encode a full hint stream: page offset hint table, then
/// the shared object hint table on the next byte boundary.
pub fn encode_hint_stream10(
    pages: &PageHints10,
    shared: &SharedHints10,
) -> Round10Result<Vec<u8>> {
    let mut out = encode_page_hints10(pages)?;
    out.extend_from_slice(&encode_shared_hints10(shared));
    Ok(out)
}

/// Decode a full hint stream. `physical_counts` is per page
/// (see `decode_page_hints10`); the shared table count is
/// derived from the highest referenced shared index + 1.
pub fn decode_hint_stream10(
    hint_bytes: &[u8],
    physical_counts: &[u32],
) -> Round10Result<(PageHints10, SharedHints10)> {
    let (pages, consumed) = decode_page_hints10(hint_bytes, physical_counts)?;
    let shared_count = pages
        .pages
        .iter()
        .flat_map(|p| p.shared_refs.iter().map(|r| r.shared_index as usize + 1))
        .max()
        .unwrap_or(0);
    let rest = hint_bytes
        .get(consumed..)
        .ok_or_else(|| err_hint("hint stream ends inside page table"))?;
    let shared = decode_shared_hints10(rest, shared_count)?;
    Ok((pages, shared))
}

/// Decode a hint stream deriving each page's physical
/// object count from xref object offsets inside its range.
/// Entries resolve sequentially: a page's range is known
/// from its own length field before its shared references
/// are read, so no count is ever guessed.
pub fn decode_hint_stream_sequential10(
    hint_bytes: &[u8],
    page_count: usize,
    object_offsets: &[u64],
) -> Round10Result<(PageHints10, SharedHints10)> {
    let mut r = BitReader10::new(hint_bytes);
    let least_objects = r.read(32)?;
    let first_page_location = r.read(32)?;
    let bits_objects = r.read(16)? as u32;
    let least_length = r.read(32)?;
    let bits_length = r.read(16)? as u32;
    let least_content_offset = r.read(32)?;
    let bits_content_offset = r.read(16)? as u32;
    let least_content_length = r.read(32)?;
    let bits_content_length = r.read(16)? as u32;
    let bits_shared_number = r.read(16)? as u32;
    let bits_identifier = r.read(16)? as u32;
    let bits_numerator = r.read(16)? as u32;
    let fraction_denominator = r.read(16)? as u32;
    if fraction_denominator == 0 {
        return Err(err_hint("fraction denominator is zero"));
    }
    let mut pages = Vec::with_capacity(page_count);
    let mut location = first_page_location;
    for i in 0..page_count {
        let object_count = least_objects + r.read(bits_objects)?;
        let page_length = least_length + r.read(bits_length)?;
        let content_offset = least_content_offset + r.read(bits_content_offset)?;
        let content_length = least_content_length + r.read(bits_content_length)?;
        let physical = object_offsets
            .iter()
            .filter(|o| **o >= location && **o < location + page_length)
            .count() as u64;
        if object_count < physical {
            return Err(err_hint(&format!(
                "page {i} object count {object_count} below physical count {physical}"
            )));
        }
        let shared_count = (object_count - physical) as usize;
        let mut shared_refs = Vec::with_capacity(shared_count);
        for _ in 0..shared_count {
            shared_refs.push(SharedRef10 {
                shared_index: r.read(bits_shared_number)? as u32,
                identifier: r.read(bits_identifier)? as u32,
                fraction_numerator: r.read(bits_numerator)? as u32,
            });
        }
        pages.push(PageHint10 {
            object_count: object_count as u32,
            page_length,
            content_offset,
            content_length,
            shared_refs,
        });
        location += page_length;
    }
    r.align();
    let consumed = r.byte_pos();
    let page_hints = PageHints10 {
        first_page_location,
        fraction_denominator,
        pages,
    };
    let shared_count = page_hints
        .pages
        .iter()
        .flat_map(|p| p.shared_refs.iter().map(|r| r.shared_index as usize + 1))
        .max()
        .unwrap_or(0);
    let rest = hint_bytes
        .get(consumed..)
        .ok_or_else(|| err_hint("hint stream ends inside page table"))?;
    let shared = decode_shared_hints10(rest, shared_count)?;
    Ok((page_hints, shared))
}

// ----------------------------------------------------------------
// Linearized PDF assembly (PDF 32000-1:2008, Annex F)
// ----------------------------------------------------------------

/// One page to place in a linearized file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearPage10 {
    /// Content stream bytes for the page.
    pub content: Vec<u8>,
    /// Indices (into the shared object list) of shared
    /// objects this page references.
    pub shared_refs: Vec<u32>,
}

/// One shared object (referenced by more than one page, or
/// by the first page).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedObject10 {
    /// Object body: everything between `N 0 obj\n` and
    /// `\nendobj`.
    pub body: Vec<u8>,
}

/// The linearization dictionary values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinearizationDict10 {
    /// /L: total file length.
    pub file_length: u64,
    /// /H: hint stream data offset.
    pub hint_offset: u64,
    /// /H: hint stream data length.
    pub hint_length: u64,
    /// /O: object number of the first page.
    pub first_page_object: u32,
    /// /E: byte offset of the end of the first page.
    pub first_page_end: u64,
    /// /N: number of pages.
    pub page_count: u32,
    /// /T: byte offset of the main cross-reference table.
    pub main_xref_offset: u64,
}

fn xref_table10(entries: &[(u32, u64)], first: u32, count: u32) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(format!("xref\n{first} {count}\n").as_bytes());
    let map: std::collections::BTreeMap<u32, u64> = entries.iter().copied().collect();
    for n in first..first + count {
        if n == 0 {
            out.extend_from_slice(b"0000000000 65535 f \n");
        } else if let Some(offset) = map.get(&n) {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        } else {
            out.extend_from_slice(b"0000000000 65535 f \n");
        }
    }
    out
}

fn object_bytes10(number: u32, body: &[u8]) -> Vec<u8> {
    let mut out = format!("{number} 0 obj\n").into_bytes();
    out.extend_from_slice(body);
    out.extend_from_slice(b"\nendobj\n");
    out
}

/// Build a linearized ("fast web view") PDF: header,
/// linearization dictionary, first-page xref and trailer,
/// hint stream, first-page section (catalog, page tree,
/// first page, shared objects), remaining pages, main xref.
/// Layout numbers iterate to a fixed point because the
/// dictionary and trailers embed offsets whose digit counts
/// affect the layout.
pub fn build_linearized10(
    pages: &[LinearPage10],
    shared: &[SharedObject10],
) -> Round10Result<Vec<u8>> {
    if pages.is_empty() {
        return Err(err_lin("linearized file needs at least one page"));
    }
    let page_count = pages.len() as u32;
    let shared_count = shared.len() as u32;
    for (i, page) in pages.iter().enumerate() {
        for r in &page.shared_refs {
            if *r >= shared_count {
                return Err(err_lin(&format!(
                    "page {i} references shared object {r} of {shared_count}"
                )));
            }
        }
    }
    // Object numbering: 1 lin dict, 2 catalog, 3 page tree,
    // 4 hint stream, 5.. shared objects, then page
    // dict/content pairs. Shared objects sit before the
    // first page so page hint ranges tile contiguously from
    // the first page location to the main xref, and the
    // bytes before /E hold everything page 1 needs.
    let shared_first = 5u32;
    let first_page_object = shared_first + shared_count;
    let page_object = |i: usize| -> u32 { first_page_object + i as u32 * 2 };
    let total_objects = first_page_object + page_count * 2 - 1;
    let size = total_objects + 1;

    let kids: Vec<String> = (0..pages.len())
        .map(|i| format!("{} 0 R", page_object(i)))
        .collect();
    let catalog_body = b"<< /Type /Catalog /Pages 3 0 R >>".to_vec();
    let pages_body = format!(
        "<< /Type /Pages /Kids [{}] /Count {page_count} >>",
        kids.join(" ")
    )
    .into_bytes();

    let page_dict_body = |i: usize| -> Vec<u8> {
        let content_obj = page_object(i) + 1;
        let mut refs: Vec<u32> = pages[i].shared_refs.clone();
        refs.sort_unstable();
        refs.dedup();
        let xobjects: Vec<String> = refs
            .iter()
            .map(|r| format!("/Sh{r} {} 0 R", shared_first + r))
            .collect();
        format!(
            "<< /Type /Page /Parent 3 0 R /MediaBox [0 0 612 792] \
             /Contents {content_obj} 0 R /Resources << /XObject << {} >> >> >>",
            xobjects.join(" ")
        )
        .into_bytes()
    };
    let content_body = |i: usize| -> Vec<u8> {
        let mut body = format!("<< /Length {} >>\nstream\n", pages[i].content.len()).into_bytes();
        body.extend_from_slice(&pages[i].content);
        body.extend_from_slice(b"\nendstream");
        body
    };

    // Fixed-point layout: guess the embedded numbers, build,
    // measure, repeat until the guesses match the file.
    let mut guess = LinearizationDict10 {
        file_length: 0,
        hint_offset: 0,
        hint_length: 0,
        first_page_object,
        first_page_end: 0,
        page_count,
        main_xref_offset: 0,
    };
    let mut first_xref_offset_guess = 0u64;
    for _ in 0..8 {
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(b"%PDF-1.5\n%\xE2\xE3\xCF\xD3\n");
        let lin_body = format!(
            "<< /Linearized 1.0 /L {} /H [{} {}] /O {} /E {} /N {} /T {} >>",
            guess.file_length,
            guess.hint_offset,
            guess.hint_length,
            guess.first_page_object,
            guess.first_page_end,
            guess.page_count,
            guess.main_xref_offset
        )
        .into_bytes();
        out.extend_from_slice(&object_bytes10(1, &lin_body));
        let first_xref_offset = out.len() as u64;

        // First-page section objects, laid out after the
        // first xref + trailer + hint stream object. Their
        // offsets depend on the hint stream length, which
        // depends on the hints, which depend on offsets:
        // measure with the guessed hint length first.
        let first_section_count = first_page_object + 2; // objects 0..=first page content
        let first_xref = xref_table10(&[], 0, first_section_count);
        let first_trailer = format!(
            "trailer\n<< /Size {size} /Root 2 0 R /Prev {} >>\n",
            guess.main_xref_offset
        )
        .into_bytes();
        let hint_obj_prefix_len =
            format!("4 0 obj\n<< /Length {} >>\nstream\n", guess.hint_length).len() as u64;
        let hint_data_offset = first_xref_offset
            + first_xref.len() as u64
            + first_trailer.len() as u64
            + hint_obj_prefix_len;
        let hint_obj_total = hint_obj_prefix_len + guess.hint_length + "\nendstream\nendobj\n".len() as u64;
        let section_start = first_xref_offset
            + first_xref.len() as u64
            + first_trailer.len() as u64
            + hint_obj_total;

        // Lay out section objects to measure offsets.
        let mut offsets: std::collections::BTreeMap<u32, u64> = Default::default();
        let mut lengths: std::collections::BTreeMap<u32, u64> = Default::default();
        offsets.insert(1, 15); // right after the 15-byte header
        offsets.insert(
            4,
            first_xref_offset + first_xref.len() as u64 + first_trailer.len() as u64,
        );
        let mut at = section_start;
        fn place10(
            offsets: &mut std::collections::BTreeMap<u32, u64>,
            lengths: &mut std::collections::BTreeMap<u32, u64>,
            number: u32,
            body: &[u8],
            at: &mut u64,
        ) {
            let bytes = object_bytes10(number, body);
            offsets.insert(number, *at);
            lengths.insert(number, bytes.len() as u64);
            *at += bytes.len() as u64;
        }
        place10(&mut offsets, &mut lengths, 2, &catalog_body, &mut at);
        place10(&mut offsets, &mut lengths, 3, &pages_body, &mut at);
        for (i, obj) in shared.iter().enumerate() {
            place10(
                &mut offsets,
                &mut lengths,
                shared_first + i as u32,
                &obj.body,
                &mut at,
            );
        }
        place10(
            &mut offsets,
            &mut lengths,
            first_page_object,
            &page_dict_body(0),
            &mut at,
        );
        place10(
            &mut offsets,
            &mut lengths,
            first_page_object + 1,
            &content_body(0),
            &mut at,
        );
        let first_page_location = offsets[&first_page_object];
        let first_page_end = offsets[&(first_page_object + 1)] + lengths[&(first_page_object + 1)];
        for i in 1..pages.len() {
            place10(
                &mut offsets,
                &mut lengths,
                page_object(i),
                &page_dict_body(i),
                &mut at,
            );
            place10(
                &mut offsets,
                &mut lengths,
                page_object(i) + 1,
                &content_body(i),
                &mut at,
            );
        }
        let main_xref_offset = at;

        // Hints from measured layout.
        let page_hints: Vec<PageHint10> = (0..pages.len())
            .map(|i| {
                let dict_obj = page_object(i);
                let content_obj = dict_obj + 1;
                let mut refs: Vec<u32> = pages[i].shared_refs.clone();
                refs.sort_unstable();
                refs.dedup();
                PageHint10 {
                    object_count: 2 + refs.len() as u32,
                    page_length: lengths[&content_obj] + lengths[&dict_obj],
                    content_offset: offsets[&content_obj] - offsets[&dict_obj],
                    content_length: lengths[&content_obj],
                    shared_refs: refs
                        .iter()
                        .enumerate()
                        .map(|(k, r)| SharedRef10 {
                            shared_index: *r,
                            identifier: k as u32,
                            fraction_numerator: 1,
                        })
                        .collect(),
                }
            })
            .collect();
        let hints = PageHints10 {
            first_page_location,
            fraction_denominator: 1,
            pages: page_hints,
        };
        let shared_hints = SharedHints10 {
            first_object_number: shared_first,
            first_location: if shared_count > 0 {
                offsets[&shared_first]
            } else {
                at
            },
            entries: (0..shared.len())
                .map(|i| SharedHint10 {
                    length: lengths[&(shared_first + i as u32)],
                    signature: None,
                })
                .collect(),
        };
        let hint_bytes = encode_hint_stream10(&hints, &shared_hints)?;

        // Main xref + trailer length to close the file length.
        let main_xref = xref_table10(
            &offsets.iter().map(|(n, o)| (*n, *o)).collect::<Vec<_>>(),
            0,
            size,
        );
        let main_trailer = format!(
            "trailer\n<< /Size {size} /Root 2 0 R /Prev {first_xref_offset} >>\nstartxref\n{main_xref_offset}\n%%EOF\n"
        )
        .into_bytes();
        let file_length = main_xref_offset + main_xref.len() as u64 + main_trailer.len() as u64;

        let measured = LinearizationDict10 {
            file_length,
            hint_offset: hint_data_offset,
            hint_length: hint_bytes.len() as u64,
            first_page_object,
            first_page_end,
            page_count,
            main_xref_offset,
        };
        if measured == guess && first_xref_offset == first_xref_offset_guess {
            // Emit the final file.
            let first_entries: Vec<(u32, u64)> = offsets
                .iter()
                .filter(|(n, _)| **n < first_section_count)
                .map(|(n, o)| (*n, *o))
                .collect();
            out.extend_from_slice(&xref_table10(&first_entries, 0, first_section_count));
            out.extend_from_slice(&first_trailer);
            out.extend_from_slice(
                format!("4 0 obj\n<< /Length {} >>\nstream\n", hint_bytes.len()).as_bytes(),
            );
            out.extend_from_slice(&hint_bytes);
            out.extend_from_slice(b"\nendstream\nendobj\n");
            out.extend_from_slice(&object_bytes10(2, &catalog_body));
            out.extend_from_slice(&object_bytes10(3, &pages_body));
            for (i, obj) in shared.iter().enumerate() {
                out.extend_from_slice(&object_bytes10(shared_first + i as u32, &obj.body));
            }
            out.extend_from_slice(&object_bytes10(first_page_object, &page_dict_body(0)));
            out.extend_from_slice(&object_bytes10(first_page_object + 1, &content_body(0)));
            for i in 1..pages.len() {
                out.extend_from_slice(&object_bytes10(page_object(i), &page_dict_body(i)));
                out.extend_from_slice(&object_bytes10(page_object(i) + 1, &content_body(i)));
            }
            out.extend_from_slice(&main_xref);
            out.extend_from_slice(&main_trailer);
            debug_assert_eq!(out.len() as u64, measured.file_length);
            return Ok(out);
        }
        guess = measured;
        first_xref_offset_guess = first_xref_offset;
    }
    Err(err_lin("linearized layout did not converge"))
}

fn find_bytes10(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack[from.min(haystack.len())..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from.min(haystack.len()))
}

fn parse_int_after10(text: &str, key: &str) -> Round10Result<i64> {
    let at = text
        .find(key)
        .ok_or_else(|| err_lin(&format!("missing {key}")))?;
    let rest = text[at + key.len()..].trim_start();
    let mut end = 0;
    for (i, c) in rest.char_indices() {
        if c.is_ascii_digit() || (i == 0 && c == '-') {
            end = i + c.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return Err(err_lin(&format!("no integer after {key}")));
    }
    rest[..end]
        .parse::<i64>()
        .map_err(|_| err_lin(&format!("bad integer after {key}")))
}

/// Parse the linearization dictionary of a linearized PDF.
pub fn parse_linearization10(bytes: &[u8]) -> Round10Result<LinearizationDict10> {
    if !bytes.starts_with(b"%PDF-") {
        return Err(err_lin("missing PDF header"));
    }
    let lin_at = find_bytes10(bytes, b"/Linearized", 0)
        .ok_or_else(|| err_lin("no linearization dictionary"))?;
    let obj_start = bytes[..lin_at]
        .windows(5)
        .rposition(|w| w == b" obj\n" || w == b" obj ")
        .ok_or_else(|| err_lin("linearization dictionary not in an object"))?;
    let dict_end = find_bytes10(bytes, b">>", lin_at)
        .ok_or_else(|| err_lin("linearization dictionary not closed"))?;
    let text = String::from_utf8_lossy(&bytes[obj_start..dict_end + 2]).into_owned();
    let file_length = parse_int_after10(&text, "/L ")? as u64;
    let h_at = text.find("/H").ok_or_else(|| err_lin("missing /H"))?;
    let h_rest = &text[h_at + 2..];
    let bracket = h_rest
        .find('[')
        .ok_or_else(|| err_lin("/H is not an array"))?;
    let close = h_rest
        .find(']')
        .ok_or_else(|| err_lin("/H array not closed"))?;
    let nums: Vec<i64> = h_rest[bracket + 1..close]
        .split_whitespace()
        .filter_map(|s| s.parse::<i64>().ok())
        .collect();
    if nums.len() != 2 {
        return Err(err_lin("/H must hold offset and length"));
    }
    Ok(LinearizationDict10 {
        file_length,
        hint_offset: nums[0] as u64,
        hint_length: nums[1] as u64,
        first_page_object: parse_int_after10(&text, "/O ")? as u32,
        first_page_end: parse_int_after10(&text, "/E ")? as u64,
        page_count: parse_int_after10(&text, "/N ")? as u32,
        main_xref_offset: parse_int_after10(&text, "/T ")? as u64,
    })
}

fn parse_xref_table10(bytes: &[u8], at: usize) -> Round10Result<Vec<(u32, u64)>> {
    if !bytes[at..].starts_with(b"xref") {
        return Err(err_lin("expected xref table"));
    }
    let text = String::from_utf8_lossy(&bytes[at..]);
    let mut entries = Vec::new();
    let mut lines = text.lines();
    lines.next(); // "xref"
    loop {
        let header = match lines.next() {
            Some(h) => h.trim().to_string(),
            None => break,
        };
        if header.starts_with("trailer") {
            break;
        }
        let mut parts = header.split_whitespace();
        let first: u32 = parts
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| err_lin("bad xref subsection header"))?;
        let count: u32 = parts
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| err_lin("bad xref subsection header"))?;
        for i in 0..count {
            let line = lines.next().ok_or_else(|| err_lin("xref table truncated"))?;
            let offset: u64 = line
                .get(..10)
                .and_then(|s| s.trim().parse().ok())
                .ok_or_else(|| err_lin("bad xref entry offset"))?;
            if line.contains(" n") {
                entries.push((first + i, offset));
            }
        }
    }
    Ok(entries)
}

fn object_number_at10(bytes: &[u8], offset: u64) -> Option<u32> {
    let slice = bytes.get(offset as usize..offset as usize + 16)?;
    let text = std::str::from_utf8(slice).ok()?;
    let mut parts = text.split_whitespace();
    let number: u32 = parts.next()?.parse().ok()?;
    if parts.next()? != "0" || parts.next()? != "obj" {
        return None;
    }
    Some(number)
}

fn check_object_at10(bytes: &[u8], number: u32, offset: u64) -> bool {
    let marker = format!("{number} 0 obj");
    bytes
        .get(offset as usize..offset as usize + marker.len())
        .map(|slice| slice == marker.as_bytes())
        .unwrap_or(false)
}

/// Validation summary for a linearized file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearizedReport10 {
    pub dict: LinearizationDict10,
    pub first_xref_entries: usize,
    pub main_xref_entries: usize,
    pub page_hints: usize,
    pub shared_hints: usize,
    pub issues: Vec<String>,
}

/// Validate a linearized PDF against its own dictionary,
/// xref tables, and hint tables. Every check is against the
/// file bytes; problems are collected as issues.
pub fn validate_linearized10(bytes: &[u8]) -> Round10Result<LinearizedReport10> {
    let dict = parse_linearization10(bytes)?;
    let mut issues = Vec::new();
    if dict.file_length != bytes.len() as u64 {
        issues.push(format!(
            "/L {} != file length {}",
            dict.file_length,
            bytes.len()
        ));
    }
    // First-page xref follows the linearization object.
    let lin_obj_end = find_bytes10(bytes, b"endobj", 0)
        .ok_or_else(|| err_lin("linearization object not closed"))?
        + "endobj".len();
    let first_xref_at = find_bytes10(bytes, b"xref", lin_obj_end)
        .ok_or_else(|| err_lin("no first-page xref"))?;
    let first_entries = parse_xref_table10(bytes, first_xref_at)?;
    for (number, offset) in &first_entries {
        if !check_object_at10(bytes, *number, *offset) {
            issues.push(format!(
                "first xref entry {number} does not point at its object"
            ));
        }
    }
    // Main xref at /T first: its object offsets give the
    // physical object count of each page range, which the
    // sequential hint decode derives entry by entry.
    let main_entries = parse_xref_table10(bytes, dict.main_xref_offset as usize)?;
    for (number, offset) in &main_entries {
        if !check_object_at10(bytes, *number, *offset) {
            issues.push(format!(
                "main xref entry {number} does not point at its object"
            ));
        }
    }
    let object_offsets: Vec<u64> = main_entries.iter().map(|(_, o)| *o).collect();

    // Hint stream at /H.
    let hint_start = dict.hint_offset as usize;
    let hint_end = hint_start + dict.hint_length as usize;
    let hint_bytes = bytes
        .get(hint_start..hint_end)
        .ok_or_else(|| err_lin("hint stream outside file"))?;
    let (page_hints, shared_hints) = decode_hint_stream_sequential10(
        hint_bytes,
        dict.page_count as usize,
        &object_offsets,
    )?;
    if page_hints.pages.len() != dict.page_count as usize {
        issues.push(format!(
            "hint pages {} != /N {}",
            page_hints.pages.len(),
            dict.page_count
        ));
    }
    for i in 0..page_hints.pages.len() {
        let location = page_hints.page_location10(i).unwrap_or(0);
        match object_number_at10(bytes, location) {
            Some(number) => {
                let end = find_bytes10(bytes, b"endobj", location as usize)
                    .unwrap_or(bytes.len());
                let body = String::from_utf8_lossy(&bytes[location as usize..end]);
                if !body.contains("/Type /Page") {
                    issues.push(format!(
                        "page {i} hint location is object {number}, not a page"
                    ));
                }
                if i == 0 && number != dict.first_page_object {
                    issues.push(format!(
                        "first page object {number} != /O {}",
                        dict.first_page_object
                    ));
                }
            }
            None => issues.push(format!("page {i} hint location does not start an object")),
        }
        let content_at = location + page_hints.pages[i].content_offset;
        match object_number_at10(bytes, content_at) {
            Some(_) => {
                let end = find_bytes10(bytes, b"endobj", content_at as usize)
                    .unwrap_or(bytes.len());
                let body = &bytes[content_at as usize..end];
                if find_bytes10(body, b"stream", 0).is_none() {
                    issues.push(format!("page {i} content hint is not a stream object"));
                }
            }
            None => issues.push(format!("page {i} content hint does not start an object")),
        }
    }
    if page_hints.first_page_location + page_hints.pages[0].page_length != dict.first_page_end {
        issues.push("/E does not match first page hint end".to_string());
    }
    for i in 0..shared_hints.entries.len() {
        let location = shared_hints.shared_location10(i).unwrap_or(0);
        let number = shared_hints.first_object_number + i as u32;
        if !check_object_at10(bytes, number, location) {
            issues.push(format!("shared hint {i} does not point at object {number}"));
        }
    }
    Ok(LinearizedReport10 {
        dict,
        first_xref_entries: first_entries.len(),
        main_xref_entries: main_entries.len(),
        page_hints: page_hints.pages.len(),
        shared_hints: shared_hints.entries.len(),
        issues,
    })
}

// ----------------------------------------------------------------
// TrueType composite glyphs: point matching and transforms
// (OpenType glyf composite glyphs; round 7 refused point
// matching and skipped component transforms)
// ----------------------------------------------------------------

fn be_u16_10(bytes: &[u8], at: usize) -> Round10Result<u16> {
    bytes
        .get(at..at + 2)
        .map(|s| u16::from_be_bytes([s[0], s[1]]))
        .ok_or_else(|| err_font("unexpected end of font data"))
}

fn be_i16_10(bytes: &[u8], at: usize) -> Round10Result<i16> {
    Ok(be_u16_10(bytes, at)? as i16)
}

fn be_u32_10(bytes: &[u8], at: usize) -> Round10Result<u32> {
    bytes
        .get(at..at + 4)
        .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| err_font("unexpected end of font data"))
}

/// The tables composite resolution needs, located in an sfnt.
struct FontTables10<'a> {
    glyf: &'a [u8],
    loca: &'a [u8],
    hmtx: &'a [u8],
    num_glyphs: u16,
    index_to_loc_format: i16,
    num_h_metrics: u16,
    ascender: i16,
    descender: i16,
}

fn font_tables10(bytes: &[u8]) -> Round10Result<FontTables10<'_>> {
    if bytes.len() < 12 {
        return Err(err_font("font shorter than sfnt header"));
    }
    let num_tables = be_u16_10(bytes, 4)? as usize;
    let mut glyf = None;
    let mut loca = None;
    let mut hmtx = None;
    let mut head = None;
    let mut maxp = None;
    let mut hhea = None;
    for i in 0..num_tables {
        let at = 12 + i * 16;
        let tag = bytes
            .get(at..at + 4)
            .ok_or_else(|| err_font("table directory truncated"))?;
        let offset = be_u32_10(bytes, at + 8)? as usize;
        let length = be_u32_10(bytes, at + 12)? as usize;
        let slice = bytes
            .get(offset..offset + length)
            .ok_or_else(|| err_font("table extends past font"))?;
        match tag {
            b"glyf" => glyf = Some(slice),
            b"loca" => loca = Some(slice),
            b"hmtx" => hmtx = Some(slice),
            b"head" => head = Some(slice),
            b"maxp" => maxp = Some(slice),
            b"hhea" => hhea = Some(slice),
            _ => {}
        }
    }
    let head = head.ok_or_else(|| err_font("missing head table"))?;
    if be_u32_10(head, 12)? != 0x5F0F_3CF5 {
        return Err(err_font("head magic mismatch"));
    }
    let maxp = maxp.ok_or_else(|| err_font("missing maxp table"))?;
    let hhea = hhea.ok_or_else(|| err_font("missing hhea table"))?;
    Ok(FontTables10 {
        glyf: glyf.ok_or_else(|| err_font("missing glyf table"))?,
        loca: loca.ok_or_else(|| err_font("missing loca table"))?,
        hmtx: hmtx.ok_or_else(|| err_font("missing hmtx table"))?,
        num_glyphs: be_u16_10(maxp, 4)?,
        index_to_loc_format: be_i16_10(head, 50)?,
        num_h_metrics: be_u16_10(hhea, 34)?,
        ascender: be_i16_10(hhea, 4)?,
        descender: be_i16_10(hhea, 6)?,
    })
}

impl FontTables10<'_> {
    fn glyph_bytes(&self, gid: u16) -> Round10Result<&[u8]> {
        if gid >= self.num_glyphs {
            return Err(err_font(&format!("glyph {gid} past numGlyphs")));
        }
        let read = |index: usize| -> Round10Result<usize> {
            if self.index_to_loc_format == 0 {
                Ok(be_u16_10(self.loca, index * 2)? as usize * 2)
            } else {
                Ok(be_u32_10(self.loca, index * 4)? as usize)
            }
        };
        let start = read(gid as usize)?;
        let end = read(gid as usize + 1)?;
        if end < start {
            return Err(err_font("loca offsets decrease"));
        }
        self.glyf
            .get(start..end)
            .ok_or_else(|| err_font("glyph extends past glyf table"))
    }

    fn advance_lsb(&self, gid: u16) -> Round10Result<(u16, i16)> {
        if gid < self.num_h_metrics {
            let advance = be_u16_10(self.hmtx, gid as usize * 4)?;
            let lsb = be_i16_10(self.hmtx, gid as usize * 4 + 2)?;
            Ok((advance, lsb))
        } else {
            let advance = be_u16_10(self.hmtx, (self.num_h_metrics as usize - 1) * 4)?;
            let lsb_at = self.num_h_metrics as usize * 4 + (gid - self.num_h_metrics) as usize * 2;
            let lsb = be_i16_10(self.hmtx, lsb_at)?;
            Ok((advance, lsb))
        }
    }
}

/// How a composite component is placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentPlacement10 {
    /// Explicit x/y offset in font units.
    Xy { dx: i32, dy: i32 },
    /// Point matching: the component shifts so its point
    /// `component_point` lands on the composite glyph's
    /// point `parent_point`. Point numbers count raw stored
    /// points across contours; the four phantom points
    /// follow the last stored point.
    PointMatch {
        parent_point: u16,
        component_point: u16,
    },
}

/// A component transform (F2DOT14 values decoded to f32).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ComponentTransform10 {
    None,
    Scale(f32),
    XyScale(f32, f32),
    /// [[a, b], [c, d]] applied as x' = a*x + b*y,
    /// y' = c*x + d*y.
    Matrix([f32; 4]),
}

impl ComponentTransform10 {
    fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        match *self {
            ComponentTransform10::None => (x, y),
            ComponentTransform10::Scale(s) => (x * s, y * s),
            ComponentTransform10::XyScale(sx, sy) => (x * sx, y * sy),
            ComponentTransform10::Matrix([a, b, c, d]) => (a * x + b * y, c * x + d * y),
        }
    }
}

/// One parsed composite component record.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompositeComponent10 {
    pub glyph_id: u16,
    pub placement: ComponentPlacement10,
    pub transform: ComponentTransform10,
    pub round_xy_to_grid: bool,
}

fn f2dot14_10(bytes: &[u8], at: usize) -> Round10Result<f32> {
    Ok(be_i16_10(bytes, at)? as f32 / 16384.0)
}

fn parse_components10(data: &[u8]) -> Round10Result<Vec<CompositeComponent10>> {
    if data.len() < 10 || be_i16_10(data, 0)? >= 0 {
        return Ok(Vec::new());
    }
    let mut components = Vec::new();
    let mut at = 10usize;
    loop {
        let flags = be_u16_10(data, at)?;
        let glyph_id = be_u16_10(data, at + 2)?;
        at += 4;
        let words = flags & 0x0001 != 0;
        let xy = flags & 0x0002 != 0;
        let (arg1, arg2) = if words {
            let a = be_i16_10(data, at)? as i32;
            let b = be_i16_10(data, at + 2)? as i32;
            at += 4;
            (a, b)
        } else {
            let a = *data
                .get(at)
                .ok_or_else(|| err_font("composite glyph truncated"))? as i8 as i32;
            let b = *data
                .get(at + 1)
                .ok_or_else(|| err_font("composite glyph truncated"))? as i8 as i32;
            at += 2;
            (a, b)
        };
        let placement = if xy {
            ComponentPlacement10::Xy { dx: arg1, dy: arg2 }
        } else {
            if arg1 < 0 || arg2 < 0 {
                return Err(err_font("point numbers must be non-negative"));
            }
            ComponentPlacement10::PointMatch {
                parent_point: arg1 as u16,
                component_point: arg2 as u16,
            }
        };
        let transform = if flags & 0x0008 != 0 {
            let s = f2dot14_10(data, at)?;
            at += 2;
            ComponentTransform10::Scale(s)
        } else if flags & 0x0040 != 0 {
            let sx = f2dot14_10(data, at)?;
            let sy = f2dot14_10(data, at + 2)?;
            at += 4;
            ComponentTransform10::XyScale(sx, sy)
        } else if flags & 0x0080 != 0 {
            let m = [
                f2dot14_10(data, at)?,
                f2dot14_10(data, at + 2)?,
                f2dot14_10(data, at + 4)?,
                f2dot14_10(data, at + 6)?,
            ];
            at += 8;
            ComponentTransform10::Matrix(m)
        } else {
            ComponentTransform10::None
        };
        components.push(CompositeComponent10 {
            glyph_id,
            placement,
            transform,
            round_xy_to_grid: flags & 0x0004 != 0,
        });
        if flags & 0x0020 == 0 {
            break;
        }
    }
    Ok(components)
}

/// Parse the component records of a composite glyph. Empty
/// for simple or empty glyphs.
pub fn parse_composite10(font_bytes: &[u8], gid: u16) -> Round10Result<Vec<CompositeComponent10>> {
    let tables = font_tables10(font_bytes)?;
    parse_components10(tables.glyph_bytes(gid)?)
}

/// Raw stored points of a simple glyph, contour by contour,
/// without implied on-curve insertion. Point numbers used
/// by point matching index this raw sequence.
fn raw_simple_points10(data: &[u8]) -> Round10Result<Vec<Vec<OutlinePoint7>>> {
    let n_contours = be_i16_10(data, 0)?;
    if n_contours < 0 {
        return Err(err_font("composite glyph has no raw points"));
    }
    let n_contours = n_contours as usize;
    let mut end_pts = Vec::with_capacity(n_contours);
    for i in 0..n_contours {
        end_pts.push(be_u16_10(data, 10 + i * 2)? as usize);
    }
    let point_count = end_pts.last().map(|v| v + 1).unwrap_or(0);
    let mut at = 10 + n_contours * 2;
    let instruction_len = be_u16_10(data, at)? as usize;
    at += 2 + instruction_len;
    let mut flags: Vec<u8> = Vec::with_capacity(point_count);
    while flags.len() < point_count {
        let flag = *data
            .get(at)
            .ok_or_else(|| err_font("glyph flags truncated"))?;
        at += 1;
        flags.push(flag);
        if flag & 0x08 != 0 {
            let repeat = *data
                .get(at)
                .ok_or_else(|| err_font("glyph flags truncated"))?;
            at += 1;
            for _ in 0..repeat {
                flags.push(flag);
            }
        }
    }
    if flags.len() != point_count {
        return Err(err_font("glyph flag count mismatch"));
    }
    let mut xs = Vec::with_capacity(point_count);
    let mut x = 0i32;
    for flag in &flags {
        if flag & 0x02 != 0 {
            let byte = *data
                .get(at)
                .ok_or_else(|| err_font("glyph x data truncated"))?;
            at += 1;
            x += if flag & 0x10 != 0 {
                byte as i32
            } else {
                -(byte as i32)
            };
        } else if flag & 0x10 == 0 {
            x += be_i16_10(data, at)? as i32;
            at += 2;
        }
        xs.push(x);
    }
    let mut ys = Vec::with_capacity(point_count);
    let mut y = 0i32;
    for flag in &flags {
        if flag & 0x04 != 0 {
            let byte = *data
                .get(at)
                .ok_or_else(|| err_font("glyph y data truncated"))?;
            at += 1;
            y += if flag & 0x20 != 0 {
                byte as i32
            } else {
                -(byte as i32)
            };
        } else if flag & 0x20 == 0 {
            y += be_i16_10(data, at)? as i32;
            at += 2;
        }
        ys.push(y);
    }
    let mut contours = Vec::with_capacity(n_contours);
    let mut start = 0usize;
    for end in end_pts {
        let mut contour = Vec::with_capacity(end + 1 - start);
        for i in start..=end {
            contour.push(OutlinePoint7 {
                x: xs[i],
                y: ys[i],
                on_curve: flags[i] & 0x01 != 0,
            });
        }
        contours.push(contour);
        start = end + 1;
    }
    Ok(contours)
}

fn insert_implied10(contour: &[OutlinePoint7]) -> Vec<OutlinePoint7> {
    if contour.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let n = contour.len();
    for i in 0..n {
        let cur = contour[i];
        let next = contour[(i + 1) % n];
        out.push(cur);
        if !cur.on_curve && !next.on_curve {
            out.push(OutlinePoint7 {
                x: (cur.x + next.x) / 2,
                y: (cur.y + next.y) / 2,
                on_curve: true,
            });
        }
    }
    out
}

/// Total raw point count of a glyph, composites counting
/// every component's points recursively.
fn point_count10(tables: &FontTables10, gid: u16, depth: usize) -> Round10Result<usize> {
    if depth > 8 {
        return Err(err_font("composite glyph nesting too deep"));
    }
    let data = tables.glyph_bytes(gid)?;
    if data.is_empty() {
        return Ok(0);
    }
    if be_i16_10(data, 0)? >= 0 {
        let contours = raw_simple_points10(data)?;
        Ok(contours.iter().map(|c| c.len()).sum())
    } else {
        let mut total = 0usize;
        for component in parse_components10(data)? {
            total += point_count10(tables, component.glyph_id, depth + 1)?;
        }
        Ok(total)
    }
}

/// Raw point count of a glyph (see `point_count10`).
pub fn glyph_point_count10(font_bytes: &[u8], gid: u16) -> Round10Result<usize> {
    let tables = font_tables10(font_bytes)?;
    point_count10(&tables, gid, 0)
}

/// The four phantom points of a glyph: (xMin - lsb, 0),
/// shifted by the advance, (0, ascender), (0, descender).
pub fn phantom_points10(font_bytes: &[u8], gid: u16) -> Round10Result<[(i32, i32); 4]> {
    let tables = font_tables10(font_bytes)?;
    phantom_points_tables10(&tables, gid)
}

fn phantom_points_tables10(tables: &FontTables10, gid: u16) -> Round10Result<[(i32, i32); 4]> {
    let data = tables.glyph_bytes(gid)?;
    let x_min = if data.len() >= 10 {
        be_i16_10(data, 2)? as i32
    } else {
        0
    };
    let (advance, lsb) = tables.advance_lsb(gid)?;
    let pp1 = (x_min - lsb as i32, 0);
    Ok([
        pp1,
        (pp1.0 + advance as i32, 0),
        (0, tables.ascender as i32),
        (0, tables.descender as i32),
    ])
}

/// Resolve a glyph to raw contours (no implied points),
/// applying component transforms, XY offsets, and point
/// matching. Returns contours, bounds, advance, composite.
fn resolve_raw10(
    tables: &FontTables10,
    gid: u16,
    depth: usize,
) -> Round10Result<(Vec<Vec<OutlinePoint7>>, (i16, i16, i16, i16), u16, bool)> {
    if depth > 8 {
        return Err(err_font("composite glyph nesting too deep"));
    }
    let (advance, _) = tables.advance_lsb(gid)?;
    let data = tables.glyph_bytes(gid)?;
    if data.is_empty() {
        return Ok((Vec::new(), (0, 0, 0, 0), advance, false));
    }
    let bounds = (
        be_i16_10(data, 2)?,
        be_i16_10(data, 4)?,
        be_i16_10(data, 6)?,
        be_i16_10(data, 8)?,
    );
    if be_i16_10(data, 0)? >= 0 {
        return Ok((raw_simple_points10(data)?, bounds, advance, false));
    }
    let components = parse_components10(data)?;
    let total_points = point_count10(tables, gid, depth)?;
    let phantoms = phantom_points_tables10(tables, gid)?;
    // Points placed so far, in composite point-number order.
    let mut placed: Vec<(i32, i32)> = Vec::new();
    let mut contours: Vec<Vec<OutlinePoint7>> = Vec::new();
    let lookup_parent = |placed: &[(i32, i32)], index: u16| -> Round10Result<(i32, i32)> {
        let index = index as usize;
        if index < placed.len() {
            Ok(placed[index])
        } else if index >= total_points && index < total_points + 4 {
            Ok(phantoms[index - total_points])
        } else {
            Err(err_font(&format!(
                "parent point {index} not placed yet ({total_points} points total)"
            )))
        }
    };
    for component in &components {
        let (sub_contours, _, _, _) = resolve_raw10(tables, component.glyph_id, depth + 1)?;
        let sub_total = point_count10(tables, component.glyph_id, depth + 1)?;
        let sub_phantoms = phantom_points_tables10(tables, component.glyph_id)?;
        // Transform component points (float), keeping raw order.
        let mut flat: Vec<(f32, f32, bool)> = Vec::new();
        for contour in &sub_contours {
            for p in contour {
                let (tx, ty) = component.transform.apply(p.x as f32, p.y as f32);
                flat.push((tx, ty, p.on_curve));
            }
        }
        let (mut dx, mut dy) = match component.placement {
            ComponentPlacement10::Xy { dx, dy } => (dx as f32, dy as f32),
            ComponentPlacement10::PointMatch {
                parent_point,
                component_point,
            } => {
                let parent = lookup_parent(&placed, parent_point)?;
                let cp = component_point as usize;
                let (cx, cy) = if cp < flat.len() {
                    (flat[cp].0, flat[cp].1)
                } else if cp >= sub_total && cp < sub_total + 4 {
                    let phantom = sub_phantoms[cp - sub_total];
                    component
                        .transform
                        .apply(phantom.0 as f32, phantom.1 as f32)
                } else {
                    return Err(err_font(&format!(
                        "component point {cp} out of range ({sub_total} points)"
                    )));
                };
                (parent.0 as f32 - cx, parent.1 as f32 - cy)
            }
        };
        if component.round_xy_to_grid {
            dx = dx.round();
            dy = dy.round();
        }
        let mut flat_iter = flat.into_iter();
        for contour in &sub_contours {
            let mut placed_contour = Vec::with_capacity(contour.len());
            for _ in contour {
                let (tx, ty, on_curve) = flat_iter.next().unwrap();
                let point = OutlinePoint7 {
                    x: (tx + dx).round() as i32,
                    y: (ty + dy).round() as i32,
                    on_curve,
                };
                placed.push((point.x, point.y));
                placed_contour.push(point);
            }
            contours.push(placed_contour);
        }
    }
    Ok((contours, bounds, advance, true))
}

/// Resolve a glyph outline with composite point matching
/// and component transforms applied. Contours carry implied
/// on-curve points, matching `TtfFont7::glyph_outline`.
pub fn resolve_glyph10(font_bytes: &[u8], gid: u16) -> Round10Result<GlyphOutline7> {
    let tables = font_tables10(font_bytes)?;
    let (raw, bounds, advance, composite) = resolve_raw10(&tables, gid, 0)?;
    Ok(GlyphOutline7 {
        contours: raw.iter().map(|c| insert_implied10(c)).collect(),
        advance,
        x_min: bounds.0,
        y_min: bounds.1,
        x_max: bounds.2,
        y_max: bounds.3,
        composite,
    })
}

// ----------------------------------------------------------------
// ICC LUT-based profiles (lut8Type / lut16Type, ICC.1:2010)
// ----------------------------------------------------------------

/// A parsed LUT tag (mft1 or mft2). Tables and CLUT values
/// are normalized to 0..1.
#[derive(Debug, Clone, PartialEq)]
pub struct LutProfile10 {
    pub input_channels: usize,
    pub output_channels: usize,
    pub grid_points: usize,
    /// 3x3 matrix applied before the input tables.
    pub matrix: [f32; 9],
    /// Per input channel, `input_entries` samples.
    pub input_tables: Vec<Vec<f32>>,
    /// CLUT entries, first input channel varying slowest,
    /// each entry holding `output_channels` values.
    pub clut: Vec<f32>,
    /// Per output channel, `output_entries` samples.
    pub output_tables: Vec<Vec<f32>>,
}

fn s15fixed16_10(bytes: &[u8], at: usize) -> Round10Result<f32> {
    let raw = be_u32_10(bytes, at).map_err(|_| err_prof("matrix truncated"))? as i32;
    Ok(raw as f32 / 65536.0)
}

/// Parse an mft1 (lut8) or mft2 (lut16) tag body.
pub fn parse_lut10(tag: &[u8]) -> Round10Result<LutProfile10> {
    if tag.len() < 48 {
        return Err(err_prof("LUT tag shorter than header"));
    }
    let is16 = match &tag[0..4] {
        b"mft2" => true,
        b"mft1" => false,
        _ => return Err(err_prof("tag is not mft1/mft2")),
    };
    let input_channels = tag[8] as usize;
    let output_channels = tag[9] as usize;
    let grid_points = tag[10] as usize;
    if input_channels == 0 || input_channels > 4 {
        return Err(err_prof(&format!("input channels {input_channels}")));
    }
    if output_channels == 0 || output_channels > 4 {
        return Err(err_prof(&format!("output channels {output_channels}")));
    }
    if grid_points < 2 {
        return Err(err_prof("CLUT grid needs at least 2 points"));
    }
    let mut matrix = [0f32; 9];
    for (i, slot) in matrix.iter_mut().enumerate() {
        *slot = s15fixed16_10(tag, 12 + i * 4)?;
    }
    let (input_entries, output_entries, mut at) = if is16 {
        let input_entries = be_u16_10(tag, 48).map_err(|_| err_prof("mft2 header truncated"))?;
        let output_entries = be_u16_10(tag, 50).map_err(|_| err_prof("mft2 header truncated"))?;
        if input_entries < 2 || output_entries < 2 {
            return Err(err_prof("mft2 tables need at least 2 entries"));
        }
        (input_entries as usize, output_entries as usize, 52usize)
    } else {
        (256usize, 256usize, 48usize)
    };
    let read_table = |at: &mut usize, entries: usize| -> Round10Result<Vec<f32>> {
        let mut table = Vec::with_capacity(entries);
        for _ in 0..entries {
            if is16 {
                let v = be_u16_10(tag, *at).map_err(|_| err_prof("input table truncated"))?;
                *at += 2;
                table.push(v as f32 / 65535.0);
            } else {
                let v = *tag
                    .get(*at)
                    .ok_or_else(|| err_prof("input table truncated"))?;
                *at += 1;
                table.push(v as f32 / 255.0);
            }
        }
        Ok(table)
    };
    let mut input_tables = Vec::with_capacity(input_channels);
    for _ in 0..input_channels {
        input_tables.push(read_table(&mut at, input_entries)?);
    }
    let clut_entries = grid_points.pow(input_channels as u32) * output_channels;
    let mut clut = Vec::with_capacity(clut_entries);
    for _ in 0..clut_entries {
        if is16 {
            let v = be_u16_10(tag, at).map_err(|_| err_prof("CLUT truncated"))?;
            at += 2;
            clut.push(v as f32 / 65535.0);
        } else {
            let v = *tag.get(at).ok_or_else(|| err_prof("CLUT truncated"))?;
            at += 1;
            clut.push(v as f32 / 255.0);
        }
    }
    let mut output_tables = Vec::with_capacity(output_channels);
    for _ in 0..output_channels {
        output_tables.push(read_table(&mut at, output_entries)?);
    }
    Ok(LutProfile10 {
        input_channels,
        output_channels,
        grid_points,
        matrix,
        input_tables,
        clut,
        output_tables,
    })
}

fn sample_table10(table: &[f32], value: f32) -> f32 {
    if table.len() == 1 {
        return table[0];
    }
    let clamped = value.clamp(0.0, 1.0);
    let scaled = clamped * (table.len() - 1) as f32;
    let lo = scaled.floor() as usize;
    let hi = (lo + 1).min(table.len() - 1);
    let frac = scaled - lo as f32;
    table[lo] * (1.0 - frac) + table[hi] * frac
}

/// Convert one color through a LUT profile: matrix, input
/// tables, N-linear CLUT interpolation, output tables.
pub fn convert_lut10(profile: &LutProfile10, input: &[f32]) -> Round10Result<Vec<f32>> {
    if input.len() != profile.input_channels {
        return Err(err_prof(&format!(
            "expected {} input channels, got {}",
            profile.input_channels,
            input.len()
        )));
    }
    // Matrix (3x3 over the first three channels; extra
    // channels pass through, missing ones read as 0).
    let mut staged: Vec<f32> = input.to_vec();
    if profile.input_channels >= 3 {
        let m = &profile.matrix;
        let (r, g, b) = (input[0], input[1], input[2]);
        staged[0] = m[0] * r + m[1] * g + m[2] * b;
        staged[1] = m[3] * r + m[4] * g + m[5] * b;
        staged[2] = m[6] * r + m[7] * g + m[8] * b;
    }
    for (i, value) in staged.iter_mut().enumerate() {
        *value = sample_table10(&profile.input_tables[i], *value);
    }
    // N-linear interpolation over the CLUT.
    let grid = profile.grid_points;
    let mut lows = vec![0usize; profile.input_channels];
    let mut fracs = vec![0f32; profile.input_channels];
    for i in 0..profile.input_channels {
        let scaled = staged[i].clamp(0.0, 1.0) * (grid - 1) as f32;
        let lo = (scaled.floor() as usize).min(grid - 2);
        lows[i] = lo;
        fracs[i] = scaled - lo as f32;
    }
    let mut out = vec![0f32; profile.output_channels];
    let corners = 1usize << profile.input_channels;
    for corner in 0..corners {
        let mut weight = 1.0f32;
        let mut entry = 0usize;
        for i in 0..profile.input_channels {
            let high = (corner >> i) & 1 == 1;
            let index = lows[i] + if high { 1 } else { 0 };
            weight *= if high { fracs[i] } else { 1.0 - fracs[i] };
            entry = entry * grid + index;
        }
        if weight == 0.0 {
            continue;
        }
        for o in 0..profile.output_channels {
            out[o] += weight * profile.clut[entry * profile.output_channels + o];
        }
    }
    for (o, value) in out.iter_mut().enumerate() {
        *value = sample_table10(&profile.output_tables[o], *value);
    }
    Ok(out)
}

/// Read a LUT tag (e.g. A2B0) out of a full ICC profile.
pub fn icc_lut_profile10(profile_bytes: &[u8], tag: &[u8; 4]) -> Round10Result<LutProfile10> {
    let tags = parse_icc_tags9(profile_bytes)
        .map_err(|e| err_prof(&format!("tag table: {e}")))?;
    let found = tags
        .iter()
        .find(|t| &t.signature == tag)
        .ok_or_else(|| err_prof(&format!("tag {} not present", String::from_utf8_lossy(tag))))?;
    let slice = profile_bytes
        .get(found.offset as usize..(found.offset + found.size) as usize)
        .ok_or_else(|| err_prof("tag data outside profile"))?;
    parse_lut10(slice)
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_pages10() -> (Vec<LinearPage10>, Vec<SharedObject10>) {
        let shared = vec![
            SharedObject10 {
                body: b"<< /Type /XObject /Subtype /Image /Width 1 /Height 1 >>".to_vec(),
            },
            SharedObject10 {
                body: b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
            },
        ];
        let pages = vec![
            LinearPage10 {
                content: b"BT (one) Tj ET".to_vec(),
                shared_refs: vec![0, 1],
            },
            LinearPage10 {
                content: b"BT (two) Tj ET".to_vec(),
                shared_refs: vec![1],
            },
            LinearPage10 {
                content: b"BT (three) Tj ET".to_vec(),
                shared_refs: vec![],
            },
        ];
        (pages, shared)
    }

    #[test]
    fn linearized_build_validates_clean10() {
        let (pages, shared) = sample_pages10();
        let file = build_linearized10(&pages, &shared).unwrap();
        let report = validate_linearized10(&file).unwrap();
        assert_eq!(report.issues, Vec::<String>::new(), "{report:?}");
        assert_eq!(report.dict.page_count, 3);
        assert_eq!(report.dict.first_page_object, 7);
        assert_eq!(report.dict.file_length, file.len() as u64);
        assert_eq!(report.page_hints, 3);
        assert_eq!(report.shared_hints, 2);
        // First xref covers objects 1..=8 (lin dict, catalog,
        // pages, hint stream, 2 shared, page dict+content).
        assert_eq!(report.first_xref_entries, 8);
        // Main xref adds pages 2 and 3 (4 objects).
        assert_eq!(report.main_xref_entries, 12);
    }

    #[test]
    fn linearized_hints_point_at_pages10() {
        let (pages, shared) = sample_pages10();
        let file = build_linearized10(&pages, &shared).unwrap();
        let dict = parse_linearization10(&file).unwrap();
        let hint_bytes = &file[dict.hint_offset as usize
            ..(dict.hint_offset + dict.hint_length) as usize];
        let (page_hints, shared_hints) =
            decode_hint_stream10(hint_bytes, &[2, 2, 2]).unwrap();
        assert_eq!(page_hints.pages.len(), 3);
        assert_eq!(page_hints.pages[0].object_count, 4); // dict+content+2 shared
        assert_eq!(page_hints.pages[1].object_count, 3);
        assert_eq!(page_hints.pages[2].object_count, 2);
        assert_eq!(page_hints.pages[0].shared_refs.len(), 2);
        assert_eq!(page_hints.pages[0].shared_refs[1].shared_index, 1);
        for i in 0..3 {
            let location = page_hints.page_location10(i).unwrap();
            let number = object_number_at10(&file, location).unwrap();
            let end = find_bytes10(&file, b"endobj", location as usize).unwrap();
            let body = String::from_utf8_lossy(&file[location as usize..end]);
            assert!(body.contains("/Type /Page"), "page {i} object {number}");
        }
        // First page location is the /O object's offset.
        assert!(check_object_at10(
            &file,
            dict.first_page_object,
            page_hints.first_page_location
        ));
        assert_eq!(
            page_hints.first_page_location + page_hints.pages[0].page_length,
            dict.first_page_end
        );
        assert_eq!(shared_hints.first_object_number, 5);
        assert!(check_object_at10(
            &file,
            5,
            shared_hints.shared_location10(0).unwrap()
        ));
        assert!(check_object_at10(
            &file,
            6,
            shared_hints.shared_location10(1).unwrap()
        ));
    }

    #[test]
    fn linearized_21_pages_hint_entries10() {
        let pages: Vec<LinearPage10> = (0..21)
            .map(|i| LinearPage10 {
                content: format!("BT (page {i}) Tj ET").into_bytes(),
                shared_refs: vec![],
            })
            .collect();
        let file = build_linearized10(&pages, &[]).unwrap();
        let report = validate_linearized10(&file).unwrap();
        assert_eq!(report.issues, Vec::<String>::new(), "{report:?}");
        assert_eq!(report.page_hints, 21);
        let dict = parse_linearization10(&file).unwrap();
        let hint_bytes = &file[dict.hint_offset as usize
            ..(dict.hint_offset + dict.hint_length) as usize];
        let physical = vec![2u32; 21];
        let (page_hints, _) = decode_hint_stream10(hint_bytes, &physical).unwrap();
        assert_eq!(page_hints.pages.len(), 21);
        // Page locations strictly increase and start objects.
        let mut last = 0u64;
        for i in 0..21 {
            let location = page_hints.page_location10(i).unwrap();
            assert!(location > last || i == 0);
            assert!(object_number_at10(&file, location).is_some());
            last = location;
        }
    }

    #[test]
    fn linearized_tampering_detected10() {
        let (pages, shared) = sample_pages10();
        let mut file = build_linearized10(&pages, &shared).unwrap();
        // Corrupt the /L value: change its last digit.
        let l_at = find_bytes10(&file, b"/L ", 0).unwrap() + 3;
        let mut digit_end = l_at;
        while file[digit_end].is_ascii_digit() {
            digit_end += 1;
        }
        file[digit_end - 1] = if file[digit_end - 1] == b'9' { b'8' } else { b'9' };
        let report = validate_linearized10(&file).unwrap();
        assert!(
            report.issues.iter().any(|i| i.contains("/L")),
            "{:?}",
            report.issues
        );
        // Corrupt a page object header: the main xref check
        // must flag it.
        let (pages, shared) = sample_pages10();
        let mut file = build_linearized10(&pages, &shared).unwrap();
        let at = find_bytes10(&file, b"5 0 obj", 0).unwrap();
        file[at] = b'9';
        let report = validate_linearized10(&file).unwrap();
        assert!(!report.issues.is_empty(), "{report:?}");
    }

    #[test]
    fn linearized_rejects_bad_input10() {
        assert!(build_linearized10(&[], &[]).is_err());
        let pages = vec![LinearPage10 {
            content: b"x".to_vec(),
            shared_refs: vec![3],
        }];
        assert!(build_linearized10(&pages, &[]).is_err());
        assert!(parse_linearization10(b"not a pdf").is_err());
        assert!(parse_linearization10(b"%PDF-1.5\n1 0 obj\n<< >>\nendobj\n").is_err());
    }

    #[test]
    fn hint_tables_round_trip10() {
        let pages = PageHints10 {
            first_page_location: 1234,
            fraction_denominator: 4,
            pages: vec![
                PageHint10 {
                    object_count: 5,
                    page_length: 900,
                    content_offset: 120,
                    content_length: 700,
                    shared_refs: vec![
                        SharedRef10 {
                            shared_index: 0,
                            identifier: 0,
                            fraction_numerator: 4,
                        },
                        SharedRef10 {
                            shared_index: 2,
                            identifier: 1,
                            fraction_numerator: 2,
                        },
                    ],
                },
                PageHint10 {
                    object_count: 3,
                    page_length: 450,
                    content_offset: 90,
                    content_length: 300,
                    shared_refs: vec![],
                },
                PageHint10 {
                    object_count: 4,
                    page_length: 2000,
                    content_offset: 200,
                    content_length: 1500,
                    shared_refs: vec![SharedRef10 {
                        shared_index: 1,
                        identifier: 0,
                        fraction_numerator: 1,
                    }],
                },
            ],
        };
        let shared = SharedHints10 {
            first_object_number: 40,
            first_location: 9000,
            entries: vec![
                SharedHint10 {
                    length: 300,
                    signature: None,
                },
                SharedHint10 {
                    length: 120,
                    signature: Some([7u8; 16]),
                },
                SharedHint10 {
                    length: 45,
                    signature: None,
                },
            ],
        };
        let bytes = encode_hint_stream10(&pages, &shared).unwrap();
        let (decoded_pages, decoded_shared) =
            decode_hint_stream10(&bytes, &[3, 3, 3]).unwrap();
        assert_eq!(decoded_pages, pages);
        assert_eq!(decoded_shared, shared);
        assert_eq!(decoded_pages.page_location10(1), Some(1234 + 900));
        assert_eq!(decoded_pages.page_location10(2), Some(1234 + 900 + 450));
        assert_eq!(decoded_shared.shared_location10(2), Some(9000 + 300 + 120));
        // A physical count above the stored object count is
        // refused.
        assert!(decode_hint_stream10(&bytes, &[6, 3, 3]).is_err());
        // Truncation is refused.
        assert!(decode_hint_stream10(&bytes[..10], &[3, 3, 3]).is_err());
    }

    // ---- synthetic TrueType font for composite tests ----

    fn simple_glyph10(points: &[(i16, i16)], bounds: (i16, i16, i16, i16)) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&1i16.to_be_bytes());
        out.extend_from_slice(&bounds.0.to_be_bytes());
        out.extend_from_slice(&bounds.1.to_be_bytes());
        out.extend_from_slice(&bounds.2.to_be_bytes());
        out.extend_from_slice(&bounds.3.to_be_bytes());
        out.extend_from_slice(&((points.len() - 1) as u16).to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes()); // instructions
        for _ in points {
            out.push(0x01); // on-curve, 16-bit deltas
        }
        let mut last = 0i16;
        for (x, _) in points {
            out.extend_from_slice(&(x - last).to_be_bytes());
            last = *x;
        }
        let mut last = 0i16;
        for (_, y) in points {
            out.extend_from_slice(&(y - last).to_be_bytes());
            last = *y;
        }
        out
    }

    fn composite_glyph10(
        bounds: (i16, i16, i16, i16),
        components: &[(u16, u16, Vec<u8>)], // (flags, gid, arg+transform bytes)
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(-1i16).to_be_bytes());
        out.extend_from_slice(&bounds.0.to_be_bytes());
        out.extend_from_slice(&bounds.1.to_be_bytes());
        out.extend_from_slice(&bounds.2.to_be_bytes());
        out.extend_from_slice(&bounds.3.to_be_bytes());
        for (flags, gid, rest) in components {
            out.extend_from_slice(&flags.to_be_bytes());
            out.extend_from_slice(&gid.to_be_bytes());
            out.extend_from_slice(rest);
        }
        out
    }

    fn test_font10() -> Vec<u8> {
        let g1 = simple_glyph10(&[(0, 0), (100, 0), (50, 100)], (0, 0, 100, 100));
        let g2 = simple_glyph10(&[(0, 0), (40, 0), (20, 30)], (0, 0, 40, 30));
        // g3: g1 at (0,0), then g2 point-matched parent 2 -> comp 0.
        let g3 = composite_glyph10(
            (0, 0, 100, 130),
            &[
                (0x0022, 1, vec![0, 0]),
                (0x0000, 2, vec![2, 0]),
            ],
        );
        // g4: g1 scaled 0.5 at (10,20).
        let mut g4_rest = vec![10u8, 20];
        g4_rest.extend_from_slice(&8192i16.to_be_bytes());
        let g4 = composite_glyph10((10, 20, 60, 70), &[(0x000A, 1, g4_rest)]);
        // g5: g1 rotated by [[0,-1],[1,0]].
        let mut g5_rest = vec![0u8, 0];
        for v in [0i16, -16384, 16384, 0] {
            g5_rest.extend_from_slice(&v.to_be_bytes());
        }
        let g5 = composite_glyph10((-100, 0, 0, 100), &[(0x0082, 1, g5_rest)]);
        // g6: g2 matched to phantom point 1 (index 3).
        let g6 = composite_glyph10((0, 0, 100, 100), &[(0x0000, 2, vec![3, 1])]);
        // g7: g3 at (200,0) (word args), g2 matched parent 5 -> comp 2.
        let mut g7_rest = Vec::new();
        g7_rest.extend_from_slice(&200i16.to_be_bytes());
        g7_rest.extend_from_slice(&0i16.to_be_bytes());
        let g7 = composite_glyph10(
            (200, 0, 300, 130),
            &[(0x0023, 3, g7_rest), (0x0000, 2, vec![5, 2])],
        );
        let glyphs: Vec<Vec<u8>> = vec![Vec::new(), g1, g2, g3, g4, g5, g6, g7];
        let mut glyf = Vec::new();
        let mut loca = Vec::new();
        for glyph in &glyphs {
            loca.extend_from_slice(&((glyf.len() / 2) as u16).to_be_bytes());
            glyf.extend_from_slice(glyph);
            if glyf.len() % 2 == 1 {
                glyf.push(0);
            }
        }
        loca.extend_from_slice(&((glyf.len() / 2) as u16).to_be_bytes());

        let mut head = vec![0u8; 54];
        head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        head[4..8].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());
        head[44..46].copy_from_slice(&8u16.to_be_bytes());
        head[46..48].copy_from_slice(&2i16.to_be_bytes());
        // indexToLocFormat at 50 stays 0 (short).
        let mut maxp = vec![0u8; 32];
        maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        maxp[4..6].copy_from_slice(&8u16.to_be_bytes());
        let mut hhea = vec![0u8; 36];
        hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        hhea[4..6].copy_from_slice(&800i16.to_be_bytes());
        hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
        hhea[34..36].copy_from_slice(&8u16.to_be_bytes());
        let advances: [(u16, i16); 8] = [
            (500, 0),
            (120, 0),
            (60, 0),
            (140, 0),
            (80, 10),
            (120, -100),
            (120, 10),
            (340, 200),
        ];
        let mut hmtx = Vec::new();
        for (advance, lsb) in advances {
            hmtx.extend_from_slice(&advance.to_be_bytes());
            hmtx.extend_from_slice(&lsb.to_be_bytes());
        }
        let tables: [(&[u8; 4], Vec<u8>); 6] = [
            (b"head", head),
            (b"maxp", maxp),
            (b"hhea", hhea),
            (b"hmtx", hmtx),
            (b"loca", loca),
            (b"glyf", glyf),
        ];
        let mut font = Vec::new();
        font.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        font.extend_from_slice(&6u16.to_be_bytes());
        font.extend_from_slice(&64u16.to_be_bytes());
        font.extend_from_slice(&2u16.to_be_bytes());
        font.extend_from_slice(&32u16.to_be_bytes());
        let mut offset = 12 + 6 * 16;
        let mut records = Vec::new();
        let mut bodies = Vec::new();
        for (tag, body) in &tables {
            let mut padded = body.clone();
            while padded.len() % 4 != 0 {
                padded.push(0);
            }
            let checksum = padded
                .chunks(4)
                .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]))
                .fold(0u32, |a, b| a.wrapping_add(b));
            records.extend_from_slice(*tag);
            records.extend_from_slice(&checksum.to_be_bytes());
            records.extend_from_slice(&(offset as u32).to_be_bytes());
            records.extend_from_slice(&(body.len() as u32).to_be_bytes());
            offset += padded.len();
            bodies.extend_from_slice(&padded);
        }
        font.extend_from_slice(&records);
        font.extend_from_slice(&bodies);
        // checkSumAdjustment so the font sums to 0xB1B0AFBA.
        let sum = font
            .chunks(4)
            .map(|c| {
                let mut word = [0u8; 4];
                word[..c.len()].copy_from_slice(c);
                u32::from_be_bytes(word)
            })
            .fold(0u32, |a, b| a.wrapping_add(b));
        let adjustment = 0xB1B0_AFBAu32.wrapping_sub(sum);
        let head_at = 12 + 6 * 16;
        font[head_at + 8..head_at + 12].copy_from_slice(&adjustment.to_be_bytes());
        font
    }

    fn flat_points10(outline: &GlyphOutline7) -> Vec<(i32, i32)> {
        outline
            .contours
            .iter()
            .flat_map(|c| c.iter().map(|p| (p.x, p.y)))
            .collect()
    }

    #[test]
    fn composite_point_matching10() {
        let font = test_font10();
        let components = parse_composite10(&font, 3).unwrap();
        assert_eq!(components.len(), 2);
        assert_eq!(
            components[0].placement,
            ComponentPlacement10::Xy { dx: 0, dy: 0 }
        );
        assert_eq!(
            components[1].placement,
            ComponentPlacement10::PointMatch {
                parent_point: 2,
                component_point: 0
            }
        );
        let outline = resolve_glyph10(&font, 3).unwrap();
        assert!(outline.composite);
        assert_eq!(
            flat_points10(&outline),
            vec![
                (0, 0),
                (100, 0),
                (50, 100),
                (50, 100),
                (90, 100),
                (70, 130)
            ]
        );
        assert_eq!(glyph_point_count10(&font, 3).unwrap(), 6);
    }

    #[test]
    fn composite_transforms10() {
        let font = test_font10();
        let scaled = resolve_glyph10(&font, 4).unwrap();
        assert_eq!(
            flat_points10(&scaled),
            vec![(10, 20), (60, 20), (35, 70)]
        );
        let components = parse_composite10(&font, 4).unwrap();
        assert_eq!(
            components[0].transform,
            ComponentTransform10::Scale(0.5)
        );
        let rotated = resolve_glyph10(&font, 5).unwrap();
        assert_eq!(
            flat_points10(&rotated),
            vec![(0, 0), (0, 100), (-100, 50)]
        );
    }

    #[test]
    fn composite_phantom_and_nested_matching10() {
        let font = test_font10();
        // Phantom points of glyph 6: pp1 = (xMin - lsb, 0).
        assert_eq!(
            phantom_points10(&font, 6).unwrap(),
            [(-10, 0), (110, 0), (0, 800), (0, -200)]
        );
        let outline = resolve_glyph10(&font, 6).unwrap();
        assert_eq!(
            flat_points10(&outline),
            vec![(-50, 0), (-10, 0), (-30, 30)]
        );
        // Nested: glyph 7 matches against a point of the
        // nested composite glyph 3.
        let nested = resolve_glyph10(&font, 7).unwrap();
        assert_eq!(
            flat_points10(&nested),
            vec![
                (200, 0),
                (300, 0),
                (250, 100),
                (250, 100),
                (290, 100),
                (270, 130),
                (250, 100),
                (290, 100),
                (270, 130)
            ]
        );
        assert_eq!(glyph_point_count10(&font, 7).unwrap(), 9);
    }

    #[test]
    fn composite_errors10() {
        let font = test_font10();
        assert!(resolve_glyph10(&font, 99).is_err());
        assert!(parse_composite10(&font[..20], 1).is_err());
        // Simple glyphs have no components.
        assert_eq!(parse_composite10(&font, 1).unwrap().len(), 0);
        let simple = resolve_glyph10(&font, 1).unwrap();
        assert!(!simple.composite);
        assert_eq!(flat_points10(&simple), vec![(0, 0), (100, 0), (50, 100)]);
    }

    // ---- ICC LUT tests ----

    fn mft2_tag10(
        matrix: [f32; 9],
        input_tables: Vec<Vec<u16>>,
        clut: Vec<u16>,
        output_tables: Vec<Vec<u16>>,
    ) -> Vec<u8> {
        let mut tag = Vec::new();
        tag.extend_from_slice(b"mft2");
        tag.extend_from_slice(&[0u8; 4]);
        tag.push(3);
        tag.push(3);
        tag.push(2);
        tag.push(0);
        for v in matrix {
            tag.extend_from_slice(&((v * 65536.0) as i32).to_be_bytes());
        }
        tag.extend_from_slice(&(input_tables[0].len() as u16).to_be_bytes());
        tag.extend_from_slice(&(output_tables[0].len() as u16).to_be_bytes());
        for table in &input_tables {
            for v in table {
                tag.extend_from_slice(&v.to_be_bytes());
            }
        }
        for v in &clut {
            tag.extend_from_slice(&v.to_be_bytes());
        }
        for table in &output_tables {
            for v in table {
                tag.extend_from_slice(&v.to_be_bytes());
            }
        }
        tag
    }

    fn swap_clut10() -> Vec<u16> {
        // Corners (r,g,b), r slowest: output (b,g,r).
        let mut clut = Vec::new();
        for r in [0u16, 65535] {
            for g in [0u16, 65535] {
                for b in [0u16, 65535] {
                    clut.extend_from_slice(&[b, g, r]);
                }
            }
        }
        clut
    }

    #[test]
    fn lut16_conversion10() {
        let identity = vec![vec![0, 65535]; 3];
        let tag = mft2_tag10(
            [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            identity.clone(),
            swap_clut10(),
            identity,
        );
        let profile = parse_lut10(&tag).unwrap();
        assert_eq!(profile.grid_points, 2);
        let out = convert_lut10(&profile, &[1.0, 0.0, 0.0]).unwrap();
        assert_eq!(out, vec![0.0, 0.0, 1.0]);
        let out = convert_lut10(&profile, &[0.25, 0.5, 0.75]).unwrap();
        for (got, want) in out.iter().zip([0.75, 0.5, 0.25]) {
            assert!((got - want).abs() < 1e-6, "{out:?}");
        }
        // Matrix scales red before the tables.
        let tag = mft2_tag10(
            [0.5, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            vec![vec![0, 65535]; 3],
            swap_clut10(),
            vec![vec![0, 65535]; 3],
        );
        let profile = parse_lut10(&tag).unwrap();
        let out = convert_lut10(&profile, &[1.0, 0.0, 0.0]).unwrap();
        assert_eq!(out, vec![0.0, 0.0, 0.5]);
        // A curved input table bends the midpoint.
        let curved = vec![vec![0, 16384, 65535]; 3];
        let tag = mft2_tag10(
            [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            curved,
            swap_clut10(),
            vec![vec![0, 65535]; 3],
        );
        let profile = parse_lut10(&tag).unwrap();
        let out = convert_lut10(&profile, &[0.5, 0.0, 0.0]).unwrap();
        assert!((out[2] - 0.25).abs() < 1e-4, "{out:?}");
    }

    #[test]
    fn lut8_conversion10() {
        let mut tag = Vec::new();
        tag.extend_from_slice(b"mft1");
        tag.extend_from_slice(&[0u8; 4]);
        tag.push(3);
        tag.push(3);
        tag.push(2);
        tag.push(0);
        for v in [1.0f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0] {
            tag.extend_from_slice(&((v * 65536.0) as i32).to_be_bytes());
        }
        for _ in 0..3 {
            for i in 0..256 {
                tag.push(i as u8);
            }
        }
        // Inverting CLUT.
        for r in [0u8, 255] {
            for g in [0u8, 255] {
                for b in [0u8, 255] {
                    tag.extend_from_slice(&[255 - r, 255 - g, 255 - b]);
                }
            }
        }
        for _ in 0..3 {
            for i in 0..256 {
                tag.push(i as u8);
            }
        }
        let profile = parse_lut10(&tag).unwrap();
        let out = convert_lut10(&profile, &[0.0, 0.0, 0.0]).unwrap();
        assert_eq!(out, vec![1.0, 1.0, 1.0]);
        let out = convert_lut10(&profile, &[1.0, 1.0, 1.0]).unwrap();
        assert_eq!(out, vec![0.0, 0.0, 0.0]);
        let out = convert_lut10(&profile, &[0.5, 0.5, 0.5]).unwrap();
        for v in out {
            assert!((v - 0.5).abs() < 0.01);
        }
    }

    #[test]
    fn lut_profile_from_icc10() {
        let tag = mft2_tag10(
            [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            vec![vec![0, 65535]; 3],
            swap_clut10(),
            vec![vec![0, 65535]; 3],
        );
        let tag_offset = 128 + 4 + 12;
        let size = tag_offset + tag.len();
        let mut profile = vec![0u8; size];
        profile[0..4].copy_from_slice(&(size as u32).to_be_bytes());
        profile[8] = 4;
        profile[12..16].copy_from_slice(b"mntr");
        profile[16..20].copy_from_slice(b"RGB ");
        profile[20..24].copy_from_slice(b"XYZ ");
        profile[36..40].copy_from_slice(b"acsp");
        profile[68..72].copy_from_slice(&63190i32.to_be_bytes());
        profile[72..76].copy_from_slice(&65536i32.to_be_bytes());
        profile[76..80].copy_from_slice(&54061i32.to_be_bytes());
        profile[128..132].copy_from_slice(&1u32.to_be_bytes());
        profile[132..136].copy_from_slice(b"A2B0");
        profile[136..140].copy_from_slice(&(tag_offset as u32).to_be_bytes());
        profile[140..144].copy_from_slice(&(tag.len() as u32).to_be_bytes());
        profile[tag_offset..].copy_from_slice(&tag);
        let lut = icc_lut_profile10(&profile, b"A2B0").unwrap();
        let out = convert_lut10(&lut, &[1.0, 0.0, 0.0]).unwrap();
        assert_eq!(out, vec![0.0, 0.0, 1.0]);
        assert!(icc_lut_profile10(&profile, b"B2A0").is_err());
    }

    #[test]
    fn lut_errors10() {
        assert!(parse_lut10(b"junk").is_err());
        let mut tag = mft2_tag10(
            [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            vec![vec![0, 65535]; 3],
            swap_clut10(),
            vec![vec![0, 65535]; 3],
        );
        tag.truncate(tag.len() - 4);
        assert!(parse_lut10(&tag).is_err());
        let tag = mft2_tag10(
            [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            vec![vec![0, 65535]; 3],
            swap_clut10(),
            vec![vec![0, 65535]; 3],
        );
        let profile = parse_lut10(&tag).unwrap();
        assert!(convert_lut10(&profile, &[1.0, 0.0]).is_err());
    }
}
