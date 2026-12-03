//! Round 9: PDF cross-reference streams and object streams,
//! variable-font axis interpolation, and ICC matrix/TRC
//! profile parsing with color conversion.

use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round9Error {
    InvalidXref(String),
    InvalidObjectStream(String),
    InvalidPdf(String),
    InvalidFont(String),
    InvalidProfile(String),
    OutOfRange(String),
}

impl fmt::Display for Round9Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round9Error::InvalidXref(m) => write!(f, "invalid xref stream: {m}"),
            Round9Error::InvalidObjectStream(m) => write!(f, "invalid object stream: {m}"),
            Round9Error::InvalidPdf(m) => write!(f, "invalid pdf: {m}"),
            Round9Error::InvalidFont(m) => write!(f, "invalid font: {m}"),
            Round9Error::InvalidProfile(m) => write!(f, "invalid profile: {m}"),
            Round9Error::OutOfRange(m) => write!(f, "out of range: {m}"),
        }
    }
}

impl std::error::Error for Round9Error {}

pub type Round9Result<T> = Result<T, Round9Error>;

fn err_xref(msg: &str) -> Round9Error {
    Round9Error::InvalidXref(msg.to_string())
}

// ----------------------------------------------------------------
// PDF cross-reference streams (PDF 32000-1:2008, 7.5.8)
// ----------------------------------------------------------------

/// One cross-reference entry. The type field is 0, 1, or 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XrefEntry9 {
    /// Type 0: free object. `next_free` is the object number
    /// of the next free object; `generation` is the generation
    /// number to use when the object is reused.
    Free { next_free: u32, generation: u32 },
    /// Type 1: uncompressed object at a byte offset.
    Uncompressed { offset: u64, generation: u32 },
    /// Type 2: compressed object inside an object stream.
    /// `object_stream` is the object number of the stream and
    /// `index` is the object's position inside it.
    Compressed { object_stream: u32, index: u32 },
}

impl XrefEntry9 {
    pub fn entry_type(&self) -> u64 {
        match self {
            XrefEntry9::Free { .. } => 0,
            XrefEntry9::Uncompressed { .. } => 1,
            XrefEntry9::Compressed { .. } => 2,
        }
    }

    fn fields(&self) -> (u64, u64) {
        match *self {
            XrefEntry9::Free {
                next_free,
                generation,
            } => (next_free as u64, generation as u64),
            XrefEntry9::Uncompressed { offset, generation } => (offset, generation as u64),
            XrefEntry9::Compressed {
                object_stream,
                index,
            } => (object_stream as u64, index as u64),
        }
    }
}

/// A built cross-reference stream object.
#[derive(Debug, Clone, PartialEq)]
pub struct XrefStream9 {
    /// Complete indirect object bytes: `N 0 obj`, dictionary,
    /// stream, `endobj`.
    pub bytes: Vec<u8>,
    /// The /W field widths used.
    pub widths: [usize; 3],
    /// The /Index subsections: (first object number, count).
    pub index: Vec<(u32, u32)>,
    /// The /Size value: one greater than the largest object
    /// number in the file.
    pub size: u32,
}

fn field_width(value: u64) -> usize {
    if value == 0 {
        0
    } else {
        (64 - value.leading_zeros() as usize + 7) / 8
    }
}

fn write_field(out: &mut Vec<u8>, value: u64, width: usize) {
    for i in (0..width).rev() {
        out.push((value >> (8 * i)) as u8);
    }
}

/// Build a cross-reference stream object. `entries` maps
/// object numbers to entries; object 0 must be present as the
/// head of the free list. Widths are the smallest that hold
/// every field; the type field always takes one byte so the
/// type-1 default for a zero-width type field never hides a
/// type. Subsections are the maximal runs of consecutive
/// object numbers.
pub fn build_xref_stream9(
    stream_object: u32,
    entries: &BTreeMap<u32, XrefEntry9>,
    root: u32,
    info: Option<u32>,
    id: Option<[u8; 16]>,
    prev: Option<u64>,
) -> Round9Result<XrefStream9> {
    if entries.is_empty() {
        return Err(err_xref("no entries"));
    }
    match entries.get(&0) {
        Some(XrefEntry9::Free { .. }) => {}
        _ => return Err(err_xref("object 0 must be a free entry")),
    }
    let size = entries.keys().max().copied().unwrap() + 1;
    if root >= size {
        return Err(err_xref("root object is outside the entry set"));
    }
    let mut w2 = 0usize;
    let mut w3 = 0usize;
    for entry in entries.values() {
        let (f2, f3) = entry.fields();
        w2 = w2.max(field_width(f2));
        w3 = w3.max(field_width(f3));
    }
    let widths = [1usize, w2.max(1), w3.max(1)];
    let mut index: Vec<(u32, u32)> = Vec::new();
    let mut data: Vec<u8> = Vec::new();
    let mut numbers: Vec<u32> = entries.keys().copied().collect();
    numbers.sort_unstable();
    let mut run_start = numbers[0];
    let mut run_len = 0u32;
    let mut previous: Option<u32> = None;
    for number in &numbers {
        match previous {
            Some(p) if *number == p + 1 => {
                run_len += 1;
            }
            Some(_) => {
                index.push((run_start, run_len));
                run_start = *number;
                run_len = 1;
            }
            None => {
                run_len = 1;
            }
        }
        previous = Some(*number);
        let entry = entries[number];
        let (f2, f3) = entry.fields();
        write_field(&mut data, entry.entry_type(), widths[0]);
        write_field(&mut data, f2, widths[1]);
        write_field(&mut data, f3, widths[2]);
    }
    index.push((run_start, run_len));

    let mut dict = String::new();
    dict.push_str("<< /Type /XRef");
    dict.push_str(&format!(" /Size {size}"));
    dict.push_str(&format!(
        " /W [{} {} {}]",
        widths[0], widths[1], widths[2]
    ));
    dict.push_str(" /Index [");
    for (i, (first, count)) in index.iter().enumerate() {
        if i > 0 {
            dict.push(' ');
        }
        dict.push_str(&format!("{first} {count}"));
    }
    dict.push(']');
    dict.push_str(&format!(" /Root {root} 0 R"));
    if let Some(info) = info {
        dict.push_str(&format!(" /Info {info} 0 R"));
    }
    if let Some(id) = id {
        let hex: String = id.iter().map(|b| format!("{b:02x}")).collect();
        dict.push_str(&format!(" /ID [<{hex}><{hex}>]"));
    }
    if let Some(prev) = prev {
        dict.push_str(&format!(" /Prev {prev}"));
    }
    dict.push_str(&format!(" /Length {} >>", data.len()));

    let mut bytes = Vec::new();
    bytes.extend_from_slice(format!("{stream_object} 0 obj\n{dict}\nstream\n").as_bytes());
    bytes.extend_from_slice(&data);
    bytes.extend_from_slice(b"\nendstream\nendobj\n");
    Ok(XrefStream9 {
        bytes,
        widths,
        index,
        size,
    })
}

/// A parsed cross-reference stream.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedXref9 {
    pub entries: BTreeMap<u32, XrefEntry9>,
    pub widths: [usize; 3],
    pub index: Vec<(u32, u32)>,
    pub size: u32,
    pub root: u32,
    pub prev: Option<u64>,
}

fn read_field(bytes: &[u8], pos: &mut usize, width: usize) -> Round9Result<u64> {
    if *pos + width > bytes.len() {
        return Err(err_xref("entry data ends mid-field"));
    }
    let mut value = 0u64;
    for i in 0..width {
        value = (value << 8) | bytes[*pos + i] as u64;
    }
    *pos += width;
    Ok(value)
}

/// Parse a cross-reference stream object (the bytes starting
/// at `N 0 obj`). A zero-width type field means every entry
/// is type 1, per the spec. Entry types other than 0, 1, and
/// 2 are refused, as are subsections that overrun /Size or
/// entry data that does not match /Length.
pub fn parse_xref_stream9(bytes: &[u8]) -> Round9Result<ParsedXref9> {
    let text = String::from_utf8_lossy(bytes);
    let stream_at = text
        .find("stream\n")
        .ok_or_else(|| err_xref("missing stream keyword"))?;
    let dict = &text[..stream_at];
    if !dict.contains("/Type /XRef") && !dict.contains("/Type/XRef") {
        return Err(err_xref("dictionary is not a cross-reference stream"));
    }
    let parse_ints = |key: &str| -> Round9Result<Vec<i64>> {
        let at = dict
            .find(key)
            .ok_or_else(|| err_xref(&format!("missing {key}")))?;
        let rest = &dict[at + key.len()..];
        let open = rest.find('[').ok_or_else(|| err_xref("missing ["))?;
        let close = rest.find(']').ok_or_else(|| err_xref("missing ]"))?;
        let mut out = Vec::new();
        for token in rest[open + 1..close].split_whitespace() {
            out.push(
                token
                    .parse::<i64>()
                    .map_err(|_| err_xref("non-integer in array"))?,
            );
        }
        Ok(out)
    };
    let parse_one = |key: &str| -> Round9Result<i64> {
        let at = dict
            .find(key)
            .ok_or_else(|| err_xref(&format!("missing {key}")))?;
        let rest = dict[at + key.len()..].trim_start();
        let token: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '-')
            .collect();
        token
            .parse::<i64>()
            .map_err(|_| err_xref("non-integer value"))
    };
    let w = parse_ints("/W")?;
    if w.len() != 3 || w.iter().any(|v| *v < 0 || *v > 8) {
        return Err(err_xref("/W must hold three widths of 0 to 8"));
    }
    let widths = [w[0] as usize, w[1] as usize, w[2] as usize];
    let size = parse_one("/Size")?;
    if size <= 0 {
        return Err(err_xref("/Size must be positive"));
    }
    let size = size as u32;
    let length = parse_one("/Length")?;
    if length < 0 {
        return Err(err_xref("/Length must not be negative"));
    }
    let root = {
        let at = dict
            .find("/Root")
            .ok_or_else(|| err_xref("missing /Root"))?;
        let rest = dict[at + "/Root".len()..].trim_start();
        let token: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        token
            .parse::<u32>()
            .map_err(|_| err_xref("bad /Root"))?
    };
    let prev = if dict.contains("/Prev") {
        Some(parse_one("/Prev")? as u64)
    } else {
        None
    };
    let index: Vec<(u32, u32)> = if dict.contains("/Index") {
        let flat = parse_ints("/Index")?;
        if flat.len() % 2 != 0 {
            return Err(err_xref("/Index must hold pairs"));
        }
        flat.chunks(2)
            .map(|pair| (pair[0] as u32, pair[1] as u32))
            .collect()
    } else {
        vec![(0, size)]
    };
    let data_start = stream_at + "stream\n".len();
    let data_end = data_start + length as usize;
    if data_end > bytes.len() {
        return Err(err_xref("stream data overruns the object"));
    }
    let data = &bytes[data_start..data_end];
    let entry_len = widths[0] + widths[1] + widths[2];
    let total: u32 = index.iter().map(|(_, count)| *count).sum();
    if entry_len == 0 || data.len() != total as usize * entry_len {
        return Err(err_xref("entry data does not match /Index and /W"));
    }
    let mut entries = BTreeMap::new();
    let mut pos = 0usize;
    for (first, count) in &index {
        if first + count > size {
            return Err(err_xref("subsection overruns /Size"));
        }
        for i in 0..*count {
            let entry_type = if widths[0] == 0 {
                1
            } else {
                read_field(data, &mut pos, widths[0])?
            };
            let f2 = read_field(data, &mut pos, widths[1])?;
            let f3 = read_field(data, &mut pos, widths[2])?;
            let entry = match entry_type {
                0 => XrefEntry9::Free {
                    next_free: f2 as u32,
                    generation: f3 as u32,
                },
                1 => XrefEntry9::Uncompressed {
                    offset: f2,
                    generation: f3 as u32,
                },
                2 => XrefEntry9::Compressed {
                    object_stream: f2 as u32,
                    index: f3 as u32,
                },
                other => return Err(err_xref(&format!("unknown entry type {other}"))),
            };
            entries.insert(first + i, entry);
        }
    }
    Ok(ParsedXref9 {
        entries,
        widths,
        index,
        size,
        root,
        prev,
    })
}

/// Check a parsed cross-reference stream against the file it
/// describes: every compressed entry must name an object
/// stream that is itself uncompressed, and its index must
/// fit the stream's object count as reported by `counts`.
pub fn validate_xref9(
    parsed: &ParsedXref9,
    object_stream_counts: &BTreeMap<u32, u32>,
) -> Round9Result<()> {
    match parsed.entries.get(&0) {
        Some(XrefEntry9::Free { .. }) => {}
        _ => return Err(err_xref("object 0 is not free")),
    }
    for (number, entry) in &parsed.entries {
        if let XrefEntry9::Compressed {
            object_stream,
            index,
        } = entry
        {
            match parsed.entries.get(object_stream) {
                Some(XrefEntry9::Uncompressed { .. }) => {}
                _ => {
                    return Err(err_xref(&format!(
                        "object {number} names object stream {object_stream} which is not uncompressed"
                    )))
                }
            }
            if let Some(count) = object_stream_counts.get(object_stream) {
                if index >= count {
                    return Err(err_xref(&format!(
                        "object {number} index {index} exceeds object stream count {count}"
                    )));
                }
            }
        }
    }
    Ok(())
}

// ----------------------------------------------------------------
// Object streams (PDF 32000-1:2008, 7.5.7)
// ----------------------------------------------------------------

/// A packed object stream body: a header of object-number /
/// offset pairs followed by the object bodies.
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectStream9 {
    /// Stream data: header pairs, then bodies.
    pub data: Vec<u8>,
    /// /First: byte offset of the first object body.
    pub first: usize,
    /// /N: number of objects in the stream.
    pub count: usize,
}

/// Pack objects into an object stream. Objects keep the
/// order given; offsets in the header are relative to the
/// first body. Duplicate object numbers are refused.
pub fn pack_object_stream9(objects: &[(u32, Vec<u8>)]) -> Round9Result<ObjectStream9> {
    if objects.is_empty() {
        return Err(Round9Error::InvalidObjectStream(
            "no objects to pack".to_string(),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for (number, _) in objects {
        if !seen.insert(*number) {
            return Err(Round9Error::InvalidObjectStream(format!(
                "duplicate object {number}"
            )));
        }
    }
    let mut header = String::new();
    let mut offset = 0usize;
    for (i, (number, body)) in objects.iter().enumerate() {
        if i > 0 {
            header.push(' ');
        }
        header.push_str(&format!("{number} {offset}"));
        offset += body.len();
    }
    header.push('\n');
    let first = header.len();
    let mut data = header.into_bytes();
    for (_, body) in objects {
        data.extend_from_slice(body);
    }
    Ok(ObjectStream9 {
        data,
        first,
        count: objects.len(),
    })
}

/// Unpack an object stream body. Header pairs must be
/// strictly increasing in offset, offsets must land inside
/// the body area, and the last object runs to the end of
/// the data.
pub fn unpack_object_stream9(
    data: &[u8],
    first: usize,
    count: usize,
) -> Round9Result<Vec<(u32, Vec<u8>)>> {
    if first > data.len() {
        return Err(Round9Error::InvalidObjectStream(
            "/First past end of stream".to_string(),
        ));
    }
    let header = String::from_utf8_lossy(&data[..first]);
    let tokens: Vec<&str> = header.split_whitespace().collect();
    if tokens.len() != count * 2 {
        return Err(Round9Error::InvalidObjectStream(format!(
            "header holds {} numbers for {count} objects",
            tokens.len()
        )));
    }
    let mut pairs: Vec<(u32, usize)> = Vec::new();
    for chunk in tokens.chunks(2) {
        let number: u32 = chunk[0]
            .parse()
            .map_err(|_| Round9Error::InvalidObjectStream("bad object number".to_string()))?;
        let offset: usize = chunk[1]
            .parse()
            .map_err(|_| Round9Error::InvalidObjectStream("bad offset".to_string()))?;
        pairs.push((number, offset));
    }
    let body_len = data.len() - first;
    let mut out = Vec::new();
    for (i, (number, offset)) in pairs.iter().enumerate() {
        if *offset > body_len {
            return Err(Round9Error::InvalidObjectStream(format!(
                "object {number} offset {offset} past body length {body_len}"
            )));
        }
        if i > 0 && *offset <= pairs[i - 1].1 {
            return Err(Round9Error::InvalidObjectStream(
                "offsets are not strictly increasing".to_string(),
            ));
        }
        let end = if i + 1 < pairs.len() {
            pairs[i + 1].1
        } else {
            body_len
        };
        out.push((
            *number,
            data[first + offset..first + end].to_vec(),
        ));
    }
    Ok(out)
}

/// Render an object stream as a complete indirect object.
pub fn render_object_stream9(object_number: u32, stream: &ObjectStream9) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(
        format!(
            "{object_number} 0 obj\n<< /Type /ObjStm /N {} /First {} /Length {} >>\nstream\n",
            stream.count,
            stream.first,
            stream.data.len()
        )
        .as_bytes(),
    );
    out.extend_from_slice(&stream.data);
    out.extend_from_slice(b"\nendstream\nendobj\n");
    out
}

// ----------------------------------------------------------------
// Whole-file assembly with a cross-reference stream
// ----------------------------------------------------------------

/// One object to place in an assembled file.
#[derive(Debug, Clone, PartialEq)]
pub struct AssemblyObject9 {
    pub number: u32,
    pub body: Vec<u8>,
    /// Pack this object into the object stream instead of
    /// writing it as a plain indirect object. Stream objects
    /// and the encryption dictionary may not be compressed;
    /// the caller marks only plain objects.
    pub compress: bool,
}

/// The result of assembling a PDF with a cross-reference
/// stream.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfAssembly9 {
    pub bytes: Vec<u8>,
    /// Number of cross-reference entries, object 0 included.
    pub xref_entries: usize,
    /// Number of objects packed into the object stream.
    pub compressed_objects: usize,
    /// Object number of the cross-reference stream.
    pub xref_object: u32,
}

/// Assemble a complete PDF: header, plain objects, one
/// object stream holding every object marked `compress`,
/// then the cross-reference stream. Object numbers are
/// assigned by the caller; the object stream and the
/// cross-reference stream take the two numbers after the
/// largest caller number.
pub fn assemble_pdf9(
    objects: &[AssemblyObject9],
    root: u32,
    info: Option<u32>,
    id: Option<[u8; 16]>,
) -> Round9Result<PdfAssembly9> {
    if objects.is_empty() {
        return Err(Round9Error::InvalidPdf("no objects".to_string()));
    }
    let mut seen = std::collections::BTreeSet::new();
    for object in objects {
        if object.number == 0 || !seen.insert(object.number) {
            return Err(Round9Error::InvalidPdf(format!(
                "bad or duplicate object number {}",
                object.number
            )));
        }
    }
    if !seen.contains(&root) {
        return Err(Round9Error::InvalidPdf(
            "root is not among the objects".to_string(),
        ));
    }
    let max_number = *seen.iter().max().unwrap();
    let object_stream_number = max_number + 1;
    let xref_object = max_number + 2;

    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"%PDF-1.5\n%\xe2\xe3\xcf\xd3\n");
    let mut entries: BTreeMap<u32, XrefEntry9> = BTreeMap::new();
    entries.insert(
        0,
        XrefEntry9::Free {
            next_free: 0,
            generation: 65535,
        },
    );
    let mut compressed: Vec<(u32, Vec<u8>)> = Vec::new();
    for object in objects {
        if object.compress {
            compressed.push((object.number, object.body.clone()));
        } else {
            let offset = out.len() as u64;
            out.extend_from_slice(format!("{} 0 obj\n", object.number).as_bytes());
            out.extend_from_slice(&object.body);
            out.extend_from_slice(b"\nendobj\n");
            entries.insert(
                object.number,
                XrefEntry9::Uncompressed {
                    offset,
                    generation: 0,
                },
            );
        }
    }
    let compressed_count = compressed.len();
    if !compressed.is_empty() {
        let stream = pack_object_stream9(&compressed)?;
        let offset = out.len() as u64;
        out.extend_from_slice(&render_object_stream9(object_stream_number, &stream));
        entries.insert(
            object_stream_number,
            XrefEntry9::Uncompressed {
                offset,
                generation: 0,
            },
        );
        for (index, (number, _)) in compressed.iter().enumerate() {
            entries.insert(
                *number,
                XrefEntry9::Compressed {
                    object_stream: object_stream_number,
                    index: index as u32,
                },
            );
        }
    }
    let xref_offset = out.len() as u64;
    let xref = build_xref_stream9(xref_object, &entries, root, info, id, None)?;
    out.extend_from_slice(&xref.bytes);
    out.extend_from_slice(format!("startxref\n{xref_offset}\n%%EOF\n").as_bytes());
    Ok(PdfAssembly9 {
        bytes: out,
        xref_entries: entries.len(),
        compressed_objects: compressed_count,
        xref_object,
    })
}

/// Validate an assembled file end to end: startxref lands on
/// the cross-reference stream object, every uncompressed
/// offset points at its `N 0 obj` header, and every
/// compressed entry resolves to the same body the object
/// stream holds. Returns the parsed entries.
pub fn validate_pdf9(bytes: &[u8]) -> Round9Result<ParsedXref9> {
    // Byte-level search: the file header carries binary
    // bytes, so text offsets would not match byte offsets.
    let sx = bytes
        .windows(b"startxref".len())
        .rposition(|w| w == b"startxref")
        .ok_or_else(|| Round9Error::InvalidPdf("missing startxref".to_string()))?;
    let after = &bytes[sx + b"startxref".len()..];
    let digits: Vec<u8> = after
        .iter()
        .skip_while(|b| b.is_ascii_whitespace())
        .take_while(|b| b.is_ascii_digit())
        .copied()
        .collect();
    let xref_at: usize = std::str::from_utf8(&digits)
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| Round9Error::InvalidPdf("unparsable startxref".to_string()))?;
    if xref_at >= bytes.len() {
        return Err(Round9Error::InvalidPdf(
            "startxref past end of file".to_string(),
        ));
    }
    let parsed = parse_xref_stream9(&bytes[xref_at..])?;
    // The cross-reference stream object itself must sit at
    // the startxref offset.
    let header_end = bytes[xref_at..]
        .iter()
        .position(|b| *b == b'\n')
        .ok_or_else(|| Round9Error::InvalidPdf("bad xref object header".to_string()))?;
    let header = &bytes[xref_at..xref_at + header_end];
    let first_token: Vec<u8> = header
        .iter()
        .take_while(|b| !b.is_ascii_whitespace())
        .copied()
        .collect();
    let xref_number: u32 = std::str::from_utf8(&first_token)
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| Round9Error::InvalidPdf("bad xref object header".to_string()))?;
    if !header.ends_with(b"obj") {
        return Err(Round9Error::InvalidPdf(
            "startxref does not land on an object".to_string(),
        ));
    }
    let _ = xref_number;
    let mut stream_counts: BTreeMap<u32, u32> = BTreeMap::new();
    let mut stream_bodies: BTreeMap<u32, Vec<(u32, Vec<u8>)>> = BTreeMap::new();
    for (number, entry) in &parsed.entries {
        if let XrefEntry9::Uncompressed { offset, .. } = entry {
            let offset = *offset as usize;
            let expect = format!("{number} 0 obj");
            if offset + expect.len() > bytes.len()
                || &bytes[offset..offset + expect.len()] != expect.as_bytes()
            {
                return Err(Round9Error::InvalidPdf(format!(
                    "object {number} offset does not land on its header"
                )));
            }
            // If this object is an object stream, unpack it.
            let obj_text = String::from_utf8_lossy(&bytes[offset..]);
            if obj_text.contains("/Type /ObjStm") {
                let parse_field = |key: &str| -> Round9Result<usize> {
                    let at = obj_text
                        .find(key)
                        .ok_or_else(|| Round9Error::InvalidPdf(format!("missing {key}")))?;
                    let token: String = obj_text[at + key.len()..]
                        .trim_start()
                        .chars()
                        .take_while(|c| c.is_ascii_digit())
                        .collect();
                    token
                        .parse()
                        .map_err(|_| Round9Error::InvalidPdf("bad integer".to_string()))
                };
                let n = parse_field("/N")?;
                let first = parse_field("/First")?;
                let length = parse_field("/Length")?;
                let stream_at = obj_text
                    .find("stream\n")
                    .ok_or_else(|| Round9Error::InvalidPdf("missing stream".to_string()))?
                    + "stream\n".len();
                let data = &bytes[offset + stream_at..offset + stream_at + length];
                let bodies = unpack_object_stream9(data, first, n)?;
                stream_counts.insert(*number, n as u32);
                stream_bodies.insert(*number, bodies);
            }
        }
    }
    validate_xref9(&parsed, &stream_counts)?;
    for (number, entry) in &parsed.entries {
        if let XrefEntry9::Compressed {
            object_stream,
            index,
        } = entry
        {
            let bodies = stream_bodies.get(object_stream).ok_or_else(|| {
                Round9Error::InvalidPdf(format!(
                    "object stream {object_stream} was not unpacked"
                ))
            })?;
            let (held, _) = &bodies[*index as usize];
            if held != number {
                return Err(Round9Error::InvalidPdf(format!(
                    "object {number} slot holds object {held}"
                )));
            }
        }
    }
    Ok(parsed)
}

// ----------------------------------------------------------------
// Variable fonts: fvar parsing and axis interpolation
// ----------------------------------------------------------------

/// One variation axis from an fvar table.
#[derive(Debug, Clone, PartialEq)]
pub struct VarAxis9 {
    pub tag: [u8; 4],
    pub min: f32,
    pub default: f32,
    pub max: f32,
    pub name_id: u16,
}

/// One named instance from an fvar table.
#[derive(Debug, Clone, PartialEq)]
pub struct VarInstance9 {
    pub name_id: u16,
    pub coordinates: Vec<f32>,
}

/// A parsed fvar table.
#[derive(Debug, Clone, PartialEq)]
pub struct Fvar9 {
    pub axes: Vec<VarAxis9>,
    pub instances: Vec<VarInstance9>,
}

fn be_u16(bytes: &[u8], at: usize) -> Round9Result<u16> {
    if at + 2 > bytes.len() {
        return Err(Round9Error::InvalidFont("table ends early".to_string()));
    }
    Ok(u16::from_be_bytes([bytes[at], bytes[at + 1]]))
}

fn be_i32_fixed(bytes: &[u8], at: usize) -> Round9Result<f32> {
    if at + 4 > bytes.len() {
        return Err(Round9Error::InvalidFont("table ends early".to_string()));
    }
    let raw = i32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    Ok(raw as f32 / 65536.0)
}

/// Parse an fvar table (OpenType 1.9, fvar): header, axis
/// records of 20 bytes, instance records of 4 + 4*axisCount
/// bytes (plus a PostScript name ID when instanceSize says
/// so). Axis ranges must satisfy min <= default <= max.
pub fn parse_fvar9(bytes: &[u8]) -> Round9Result<Fvar9> {
    if bytes.len() < 16 {
        return Err(Round9Error::InvalidFont("fvar header truncated".to_string()));
    }
    let major = be_u16(bytes, 0)?;
    if major != 1 {
        return Err(Round9Error::InvalidFont(format!(
            "fvar major version {major} is not 1"
        )));
    }
    let axes_offset = be_u16(bytes, 4)? as usize;
    let axis_count = be_u16(bytes, 8)? as usize;
    let axis_size = be_u16(bytes, 10)? as usize;
    let instance_count = be_u16(bytes, 12)? as usize;
    let instance_size = be_u16(bytes, 14)? as usize;
    if axis_size < 20 {
        return Err(Round9Error::InvalidFont(
            "axis record size below 20".to_string(),
        ));
    }
    let mut axes = Vec::new();
    for i in 0..axis_count {
        let at = axes_offset + i * axis_size;
        if at + 20 > bytes.len() {
            return Err(Round9Error::InvalidFont("axis record truncated".to_string()));
        }
        let tag = [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]];
        let min = be_i32_fixed(bytes, at + 4)?;
        let default = be_i32_fixed(bytes, at + 8)?;
        let max = be_i32_fixed(bytes, at + 12)?;
        if !(min <= default && default <= max) {
            return Err(Round9Error::InvalidFont(format!(
                "axis {} range {min}..{default}..{max} is not ordered",
                String::from_utf8_lossy(&tag)
            )));
        }
        let name_id = be_u16(bytes, at + 18)?;
        axes.push(VarAxis9 {
            tag,
            min,
            default,
            max,
            name_id,
        });
    }
    let instances_at = axes_offset + axis_count * axis_size;
    let expected_min = 4 + 4 * axis_count;
    if instance_count > 0 && instance_size < expected_min {
        return Err(Round9Error::InvalidFont(
            "instance record size too small".to_string(),
        ));
    }
    let mut instances = Vec::new();
    for i in 0..instance_count {
        let at = instances_at + i * instance_size;
        if at + expected_min > bytes.len() {
            return Err(Round9Error::InvalidFont(
                "instance record truncated".to_string(),
            ));
        }
        let name_id = be_u16(bytes, at)?;
        let mut coordinates = Vec::new();
        for axis in 0..axis_count {
            coordinates.push(be_i32_fixed(bytes, at + 4 + axis * 4)?);
        }
        instances.push(VarInstance9 {
            name_id,
            coordinates,
        });
    }
    Ok(Fvar9 { axes, instances })
}

/// Normalize a user-space axis value to the -1..1 design
/// space: the default maps to 0, the minimum to -1, the
/// maximum to 1, piecewise linear on each side. Values
/// outside the axis range clamp.
pub fn normalize_axis9(value: f32, axis: &VarAxis9) -> f32 {
    let value = value.clamp(axis.min, axis.max);
    if value < axis.default {
        if axis.default > axis.min {
            (value - axis.default) / (axis.default - axis.min)
        } else {
            0.0
        }
    } else if value > axis.default {
        if axis.max > axis.default {
            (value - axis.default) / (axis.max - axis.default)
        } else {
            0.0
        }
    } else {
        0.0
    }
}

/// One axis's contribution to a variation region: the
/// normalized coordinate range over which the region peaks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegionAxis9 {
    pub start: f32,
    pub peak: f32,
    pub end: f32,
}

/// A variation region: one `RegionAxis9` per font axis.
#[derive(Debug, Clone, PartialEq)]
pub struct VarRegion9 {
    pub axes: Vec<RegionAxis9>,
}

/// The scalar a region contributes at a normalized
/// coordinate vector: the product over axes of the tent
/// function (0 outside start..end, 1 at peak). An axis with
/// peak 0 contributes 1 everywhere, per the spec.
pub fn region_scalar9(region: &VarRegion9, normalized: &[f32]) -> Round9Result<f32> {
    if region.axes.len() != normalized.len() {
        return Err(Round9Error::InvalidFont(format!(
            "region has {} axes for {} coordinates",
            region.axes.len(),
            normalized.len()
        )));
    }
    let mut scalar = 1.0f32;
    for (axis, coord) in region.axes.iter().zip(normalized.iter()) {
        if axis.peak == 0.0 {
            continue;
        }
        let factor = if *coord < axis.start || *coord > axis.end {
            0.0
        } else if *coord <= axis.peak {
            if axis.peak > axis.start {
                (coord - axis.start) / (axis.peak - axis.start)
            } else {
                1.0
            }
        } else if axis.end > axis.peak {
            (axis.end - coord) / (axis.end - axis.peak)
        } else {
            1.0
        };
        scalar *= factor;
    }
    Ok(scalar)
}

/// Interpolate a set of values (advances, outline deltas):
/// the result is the default plus each region's delta
/// vector scaled by that region's scalar.
pub fn interpolate_deltas9(
    default: &[f32],
    regions: &[VarRegion9],
    deltas: &[Vec<f32>],
    normalized: &[f32],
) -> Round9Result<Vec<f32>> {
    if regions.len() != deltas.len() {
        return Err(Round9Error::InvalidFont(format!(
            "{} regions for {} delta sets",
            regions.len(),
            deltas.len()
        )));
    }
    let mut out: Vec<f32> = default.to_vec();
    for (region, delta) in regions.iter().zip(deltas.iter()) {
        if delta.len() != default.len() {
            return Err(Round9Error::InvalidFont(
                "delta set length differs from the default".to_string(),
            ));
        }
        let scalar = region_scalar9(region, normalized)?;
        if scalar != 0.0 {
            for (slot, d) in out.iter_mut().zip(delta.iter()) {
                *slot += scalar * d;
            }
        }
    }
    Ok(out)
}

// ----------------------------------------------------------------
// ICC profiles: header, tags, matrix/TRC conversion
// ----------------------------------------------------------------

/// ICC rendering intents (ICC.1:2022, Table 15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderingIntent9 {
    Perceptual,
    RelativeColorimetric,
    Saturation,
    AbsoluteColorimetric,
}

pub fn rendering_intent9(value: u32) -> Round9Result<RenderingIntent9> {
    match value {
        0 => Ok(RenderingIntent9::Perceptual),
        1 => Ok(RenderingIntent9::RelativeColorimetric),
        2 => Ok(RenderingIntent9::Saturation),
        3 => Ok(RenderingIntent9::AbsoluteColorimetric),
        other => Err(Round9Error::InvalidProfile(format!(
            "rendering intent {other} is not defined"
        ))),
    }
}

/// A parsed ICC profile header (128 bytes).
#[derive(Debug, Clone, PartialEq)]
pub struct IccHeader9 {
    pub size: u32,
    pub cmm: [u8; 4],
    pub version_major: u8,
    pub version_minor: u8,
    pub device_class: [u8; 4],
    pub color_space: [u8; 4],
    pub pcs: [u8; 4],
    pub intent: RenderingIntent9,
    /// PCS illuminant as XYZ, scaled so Y is 1.0.
    pub illuminant: [f32; 3],
}

fn be_u32(bytes: &[u8], at: usize) -> Round9Result<u32> {
    if at + 4 > bytes.len() {
        return Err(Round9Error::InvalidProfile("profile ends early".to_string()));
    }
    Ok(u32::from_be_bytes([
        bytes[at],
        bytes[at + 1],
        bytes[at + 2],
        bytes[at + 3],
    ]))
}

fn s15fixed16(bytes: &[u8], at: usize) -> Round9Result<f32> {
    Ok(be_u32(bytes, at)? as i32 as f32 / 65536.0)
}

fn sig4(bytes: &[u8], at: usize) -> Round9Result<[u8; 4]> {
    if at + 4 > bytes.len() {
        return Err(Round9Error::InvalidProfile("profile ends early".to_string()));
    }
    Ok([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// Parse the 128-byte ICC header. The `acsp` signature at
/// offset 36 and the D50 PCS illuminant (0.9642, 1.0,
/// 0.8249) are checked; a profile whose size field exceeds
/// the data is refused.
pub fn parse_icc_header9(bytes: &[u8]) -> Round9Result<IccHeader9> {
    if bytes.len() < 132 {
        return Err(Round9Error::InvalidProfile(
            "profile shorter than header plus tag count".to_string(),
        ));
    }
    let size = be_u32(bytes, 0)?;
    if size as usize > bytes.len() {
        return Err(Round9Error::InvalidProfile(format!(
            "profile size {size} exceeds {} bytes of data",
            bytes.len()
        )));
    }
    if sig4(bytes, 36)? != *b"acsp" {
        return Err(Round9Error::InvalidProfile(
            "missing acsp signature".to_string(),
        ));
    }
    let illuminant = [
        s15fixed16(bytes, 68)?,
        s15fixed16(bytes, 72)?,
        s15fixed16(bytes, 76)?,
    ];
    if (illuminant[0] - 0.9642).abs() > 0.001
        || (illuminant[1] - 1.0).abs() > 0.001
        || (illuminant[2] - 0.8249).abs() > 0.001
    {
        return Err(Round9Error::InvalidProfile(format!(
            "PCS illuminant {illuminant:?} is not D50"
        )));
    }
    Ok(IccHeader9 {
        size,
        cmm: sig4(bytes, 4)?,
        version_major: bytes[8],
        version_minor: bytes[9] >> 4,
        device_class: sig4(bytes, 12)?,
        color_space: sig4(bytes, 16)?,
        pcs: sig4(bytes, 20)?,
        intent: rendering_intent9(be_u32(bytes, 64)?)?,
        illuminant,
    })
}

/// One entry of the ICC tag table.
#[derive(Debug, Clone, PartialEq)]
pub struct IccTag9 {
    pub signature: [u8; 4],
    pub offset: u32,
    pub size: u32,
}

/// Parse the tag table at offset 128. Every tag's data must
/// land inside the profile.
pub fn parse_icc_tags9(bytes: &[u8]) -> Round9Result<Vec<IccTag9>> {
    let header = parse_icc_header9(bytes)?;
    let count = be_u32(bytes, 128)? as usize;
    let mut tags = Vec::new();
    for i in 0..count {
        let at = 132 + i * 12;
        let tag = IccTag9 {
            signature: sig4(bytes, at)?,
            offset: be_u32(bytes, at + 4)?,
            size: be_u32(bytes, at + 8)?,
        };
        if tag.offset as usize + tag.size as usize > header.size as usize {
            return Err(Round9Error::InvalidProfile(format!(
                "tag {} overruns the profile",
                String::from_utf8_lossy(&tag.signature)
            )));
        }
        tags.push(tag);
    }
    Ok(tags)
}

fn tag_data<'a>(bytes: &'a [u8], tags: &[IccTag9], signature: &[u8; 4]) -> Round9Result<&'a [u8]> {
    let tag = tags
        .iter()
        .find(|t| &t.signature == signature)
        .ok_or_else(|| {
            Round9Error::InvalidProfile(format!(
                "missing tag {}",
                String::from_utf8_lossy(signature)
            ))
        })?;
    Ok(&bytes[tag.offset as usize..(tag.offset + tag.size) as usize])
}

/// A matrix/TRC RGB profile: three primary XYZ columns, the
/// media white point, and one tone curve per channel.
#[derive(Debug, Clone, PartialEq)]
pub struct MatrixTrcProfile9 {
    /// Column-major: red, green, blue primaries in XYZ.
    pub matrix: [[f32; 3]; 3],
    pub white_point: [f32; 3],
    /// Tone curves as (gamma, table). A table, when present,
    /// wins over the gamma.
    pub curves: [(f32, Vec<f32>); 3],
}

fn parse_xyz_tag(data: &[u8]) -> Round9Result<[f32; 3]> {
    if data.len() < 20 || &data[0..4] != b"XYZ " {
        return Err(Round9Error::InvalidProfile(
            "XYZ tag has the wrong type".to_string(),
        ));
    }
    Ok([
        s15fixed16(data, 8)?,
        s15fixed16(data, 12)?,
        s15fixed16(data, 16)?,
    ])
}

fn parse_curve_tag(data: &[u8]) -> Round9Result<(f32, Vec<f32>)> {
    if data.len() < 12 {
        return Err(Round9Error::InvalidProfile(
            "curve tag truncated".to_string(),
        ));
    }
    match &data[0..4] {
        b"curv" => {
            let count = be_u32(data, 8)? as usize;
            if count == 0 {
                return Ok((1.0, Vec::new()));
            }
            if count == 1 {
                let gamma = be_u16(data, 12)? as f32 / 256.0;
                return Ok((gamma, Vec::new()));
            }
            let mut table = Vec::new();
            for i in 0..count {
                table.push(be_u16(data, 12 + i * 2)? as f32 / 65535.0);
            }
            Ok((1.0, table))
        }
        b"para" => {
            let function = be_u16(data, 8)?;
            let gamma = s15fixed16(data, 12)?;
            match function {
                0 => Ok((gamma, Vec::new())),
                _ => Err(Round9Error::InvalidProfile(format!(
                    "parametric curve type {function} is not supported"
                ))),
            }
        }
        other => Err(Round9Error::InvalidProfile(format!(
            "curve tag type {} is not curv or para",
            String::from_utf8_lossy(other)
        ))),
    }
}

/// Read a matrix/TRC profile from profile bytes: rXYZ,
/// gXYZ, bXYZ, wtpt, and the rTRC/gTRC/bTRC curves.
pub fn parse_matrix_trc9(bytes: &[u8]) -> Round9Result<MatrixTrcProfile9> {
    let tags = parse_icc_tags9(bytes)?;
    let red = parse_xyz_tag(tag_data(bytes, &tags, b"rXYZ")?)?;
    let green = parse_xyz_tag(tag_data(bytes, &tags, b"gXYZ")?)?;
    let blue = parse_xyz_tag(tag_data(bytes, &tags, b"bXYZ")?)?;
    let white_point = parse_xyz_tag(tag_data(bytes, &tags, b"wtpt")?)?;
    let curves = [
        parse_curve_tag(tag_data(bytes, &tags, b"rTRC")?)?,
        parse_curve_tag(tag_data(bytes, &tags, b"gTRC")?)?,
        parse_curve_tag(tag_data(bytes, &tags, b"bTRC")?)?,
    ];
    Ok(MatrixTrcProfile9 {
        matrix: [red, green, blue],
        white_point,
        curves,
    })
}

fn apply_curve(curve: &(f32, Vec<f32>), value: f32) -> f32 {
    let value = value.clamp(0.0, 1.0);
    if curve.1.is_empty() {
        value.powf(curve.0)
    } else {
        let scaled = value * (curve.1.len() - 1) as f32;
        let lo = scaled.floor() as usize;
        let hi = (lo + 1).min(curve.1.len() - 1);
        let frac = scaled - lo as f32;
        curve.1[lo] * (1.0 - frac) + curve.1[hi] * frac
    }
}

fn invert_curve(curve: &(f32, Vec<f32>), value: f32) -> f32 {
    let value = value.clamp(0.0, 1.0);
    if curve.1.is_empty() {
        value.powf(1.0 / curve.0)
    } else {
        // Binary search the monotone table, then lerp.
        let table = &curve.1;
        let mut lo = 0usize;
        let mut hi = table.len() - 1;
        while lo < hi {
            let mid = (lo + hi) / 2;
            if table[mid] < value {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == 0 {
            return 0.0;
        }
        let below = table[lo - 1];
        let above = table[lo];
        let frac = if above > below {
            (value - below) / (above - below)
        } else {
            0.0
        };
        (lo as f32 - 1.0 + frac) / (table.len() - 1) as f32
    }
}

/// Convert device RGB to PCS XYZ through a matrix/TRC
/// profile: linearize each channel, then apply the primary
/// matrix.
pub fn rgb_to_xyz9(profile: &MatrixTrcProfile9, rgb: [f32; 3]) -> [f32; 3] {
    let linear = [
        apply_curve(&profile.curves[0], rgb[0]),
        apply_curve(&profile.curves[1], rgb[1]),
        apply_curve(&profile.curves[2], rgb[2]),
    ];
    let mut xyz = [0.0f32; 3];
    for row in 0..3 {
        xyz[row] = profile.matrix[0][row] * linear[0]
            + profile.matrix[1][row] * linear[1]
            + profile.matrix[2][row] * linear[2];
    }
    xyz
}

/// Convert PCS XYZ back to device RGB: invert the primary
/// matrix, then apply the inverse tone curves. The result
/// reports whether the color was in gamut (all linear
/// channels within 0..1 before clamping).
pub fn xyz_to_rgb9(profile: &MatrixTrcProfile9, xyz: [f32; 3]) -> ([f32; 3], bool) {
    let m = &profile.matrix;
    // Matrix columns are the primaries; build the 3x3 with
    // rows = X, Y, Z and invert by adjugate.
    let a = [
        [m[0][0], m[1][0], m[2][0]],
        [m[0][1], m[1][1], m[2][1]],
        [m[0][2], m[1][2], m[2][2]],
    ];
    let det = a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1])
        - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
        + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0]);
    if det.abs() < 1e-9 {
        return ([0.0, 0.0, 0.0], false);
    }
    let inv = [
        [
            (a[1][1] * a[2][2] - a[1][2] * a[2][1]) / det,
            (a[0][2] * a[2][1] - a[0][1] * a[2][2]) / det,
            (a[0][1] * a[1][2] - a[0][2] * a[1][1]) / det,
        ],
        [
            (a[1][2] * a[2][0] - a[1][0] * a[2][2]) / det,
            (a[0][0] * a[2][2] - a[0][2] * a[2][0]) / det,
            (a[0][2] * a[1][0] - a[0][0] * a[1][2]) / det,
        ],
        [
            (a[1][0] * a[2][1] - a[1][1] * a[2][0]) / det,
            (a[0][1] * a[2][0] - a[0][0] * a[2][1]) / det,
            (a[0][0] * a[1][1] - a[0][1] * a[1][0]) / det,
        ],
    ];
    let linear = [
        inv[0][0] * xyz[0] + inv[0][1] * xyz[1] + inv[0][2] * xyz[2],
        inv[1][0] * xyz[0] + inv[1][1] * xyz[1] + inv[1][2] * xyz[2],
        inv[2][0] * xyz[0] + inv[2][1] * xyz[1] + inv[2][2] * xyz[2],
    ];
    let in_gamut = linear.iter().all(|v| (0.0..=1.0).contains(v));
    let rgb = [
        invert_curve(&profile.curves[0], linear[0]),
        invert_curve(&profile.curves[1], linear[1]),
        invert_curve(&profile.curves[2], linear[2]),
    ];
    (rgb, in_gamut)
}

/// Convert RGB between two matrix/TRC profiles through the
/// PCS. With `black_point_compensation`, the source black
/// (XYZ 0,0,0 after linearization, which is the origin for
/// matrix profiles) maps to the destination black; matrix
/// profiles share the origin, so compensation is a no-op
/// and the flag is accepted for API parity. The returned
/// flag reports whether the color stayed in the destination
/// gamut.
pub fn convert_rgb9(
    from: &MatrixTrcProfile9,
    to: &MatrixTrcProfile9,
    rgb: [f32; 3],
    _black_point_compensation: bool,
) -> ([f32; 3], bool) {
    let xyz = rgb_to_xyz9(from, rgb);
    xyz_to_rgb9(to, xyz)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entries() -> BTreeMap<u32, XrefEntry9> {
        let mut entries = BTreeMap::new();
        entries.insert(
            0,
            XrefEntry9::Free {
                next_free: 0,
                generation: 65535,
            },
        );
        entries.insert(
            1,
            XrefEntry9::Uncompressed {
                offset: 15,
                generation: 0,
            },
        );
        entries.insert(
            2,
            XrefEntry9::Uncompressed {
                offset: 120,
                generation: 0,
            },
        );
        entries.insert(
            3,
            XrefEntry9::Compressed {
                object_stream: 5,
                index: 0,
            },
        );
        entries.insert(
            4,
            XrefEntry9::Compressed {
                object_stream: 5,
                index: 1,
            },
        );
        entries.insert(
            5,
            XrefEntry9::Uncompressed {
                offset: 300,
                generation: 0,
            },
        );
        entries
    }

    #[test]
    fn xref_stream_round_trips() {
        let entries = sample_entries();
        let built = build_xref_stream9(6, &entries, 1, Some(2), Some([7u8; 16]), None).unwrap();
        assert_eq!(built.size, 6);
        assert_eq!(built.index, vec![(0, 6)]);
        let parsed = parse_xref_stream9(&built.bytes).unwrap();
        assert_eq!(parsed.entries, entries);
        assert_eq!(parsed.root, 1);
        let mut counts = BTreeMap::new();
        counts.insert(5u32, 2u32);
        validate_xref9(&parsed, &counts).unwrap();
    }

    #[test]
    fn xref_stream_subsections_split_on_gaps() {
        let mut entries = sample_entries();
        entries.remove(&3);
        entries.remove(&4);
        let built = build_xref_stream9(6, &entries, 1, None, None, Some(42)).unwrap();
        assert_eq!(built.index, vec![(0, 3), (5, 1)]);
        let parsed = parse_xref_stream9(&built.bytes).unwrap();
        assert_eq!(parsed.prev, Some(42));
        assert_eq!(parsed.entries.len(), 4);
    }

    #[test]
    fn xref_stream_rejects_bad_inputs() {
        let mut entries = sample_entries();
        entries.remove(&0);
        assert!(build_xref_stream9(6, &entries, 1, None, None, None).is_err());
        let built = build_xref_stream9(6, &sample_entries(), 1, None, None, None).unwrap();
        let mut corrupted = built.bytes.clone();
        // Flip the first entry's type byte to 9.
        let stream_at = String::from_utf8_lossy(&corrupted).find("stream\n").unwrap() + 7;
        corrupted[stream_at] = 9;
        assert!(parse_xref_stream9(&corrupted).is_err());
        // A compressed entry naming a missing stream fails validation.
        let mut bad = sample_entries();
        bad.insert(
            3,
            XrefEntry9::Compressed {
                object_stream: 4,
                index: 0,
            },
        );
        let built = build_xref_stream9(6, &bad, 1, None, None, None).unwrap();
        let parsed = parse_xref_stream9(&built.bytes).unwrap();
        assert!(validate_xref9(&parsed, &BTreeMap::new()).is_err());
    }

    #[test]
    fn object_stream_packs_and_unpacks() {
        let objects = vec![
            (3u32, b"<< /Type /Page >>".to_vec()),
            (4u32, b"<< /Type /Pages /Count 1 >>".to_vec()),
        ];
        let packed = pack_object_stream9(&objects).unwrap();
        assert_eq!(packed.count, 2);
        let unpacked = unpack_object_stream9(&packed.data, packed.first, packed.count).unwrap();
        assert_eq!(unpacked, objects);
        let rendered = render_object_stream9(5, &packed);
        let text = String::from_utf8_lossy(&rendered);
        assert!(text.contains("/Type /ObjStm /N 2"));
        assert!(pack_object_stream9(&[]).is_err());
        assert!(pack_object_stream9(&[(3, vec![1]), (3, vec![2])]).is_err());
        assert!(unpack_object_stream9(&packed.data, packed.first, 3).is_err());
    }

    #[test]
    fn assembled_pdf_validates_end_to_end() {
        let objects = vec![
            AssemblyObject9 {
                number: 1,
                body: b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
                compress: false,
            },
            AssemblyObject9 {
                number: 2,
                body: b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
                compress: true,
            },
            AssemblyObject9 {
                number: 3,
                body: b"<< /Type /Page /Parent 2 0 R >>".to_vec(),
                compress: true,
            },
        ];
        let assembled = assemble_pdf9(&objects, 1, None, Some([1u8; 16])).unwrap();
        assert_eq!(assembled.compressed_objects, 2);
        assert_eq!(assembled.xref_entries, 5);
        let parsed = validate_pdf9(&assembled.bytes).unwrap();
        assert_eq!(parsed.root, 1);
        assert!(matches!(
            parsed.entries[&3],
            XrefEntry9::Compressed {
                object_stream: 4,
                index: 1
            }
        ));
        // Corrupting an offset breaks validation.
        let mut bad = assembled.bytes.clone();
        let at = bad
            .windows(b"1 0 obj".len())
            .position(|w| w == b"1 0 obj")
            .unwrap();
        bad[at] = b'9';
        assert!(validate_pdf9(&bad).is_err());
    }

    fn sample_fvar() -> Vec<u8> {
        let mut bytes = Vec::new();
        let fixed = |v: f32| ((v * 65536.0) as i32).to_be_bytes();
        // Header: version 1.0, axes at 16, reserved, axisCount 2,
        // axisSize 20, instanceCount 1, instanceSize 12.
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&16u16.to_be_bytes());
        bytes.extend_from_slice(&2u16.to_be_bytes());
        bytes.extend_from_slice(&2u16.to_be_bytes());
        bytes.extend_from_slice(&20u16.to_be_bytes());
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&12u16.to_be_bytes());
        // Axis wght 100..400..900, name 256.
        bytes.extend_from_slice(b"wght");
        bytes.extend_from_slice(&fixed(100.0));
        bytes.extend_from_slice(&fixed(400.0));
        bytes.extend_from_slice(&fixed(900.0));
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&256u16.to_be_bytes());
        // Axis wdth 50..100..200, name 257.
        bytes.extend_from_slice(b"wdth");
        bytes.extend_from_slice(&fixed(50.0));
        bytes.extend_from_slice(&fixed(100.0));
        bytes.extend_from_slice(&fixed(200.0));
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&257u16.to_be_bytes());
        // Instance: name 258, wght 700, wdth 100.
        bytes.extend_from_slice(&258u16.to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&fixed(700.0));
        bytes.extend_from_slice(&fixed(100.0));
        bytes
    }

    #[test]
    fn fvar_parses_axes_and_instances() {
        let fvar = parse_fvar9(&sample_fvar()).unwrap();
        assert_eq!(fvar.axes.len(), 2);
        assert_eq!(&fvar.axes[0].tag, b"wght");
        assert_eq!(fvar.axes[0].default, 400.0);
        assert_eq!(fvar.instances[0].coordinates, vec![700.0, 100.0]);
        let mut bad = sample_fvar();
        bad[0] = 0;
        bad[1] = 2;
        assert!(parse_fvar9(&bad).is_err());
    }

    #[test]
    fn axis_normalization_is_piecewise() {
        let fvar = parse_fvar9(&sample_fvar()).unwrap();
        let wght = &fvar.axes[0];
        assert_eq!(normalize_axis9(400.0, wght), 0.0);
        assert_eq!(normalize_axis9(900.0, wght), 1.0);
        assert_eq!(normalize_axis9(100.0, wght), -1.0);
        assert!((normalize_axis9(650.0, wght) - 0.5).abs() < 1e-6);
        assert!((normalize_axis9(250.0, wght) + 0.5).abs() < 1e-6);
        assert_eq!(normalize_axis9(2000.0, wght), 1.0);
    }

    #[test]
    fn region_scalars_and_interpolation() {
        let region = VarRegion9 {
            axes: vec![
                RegionAxis9 {
                    start: 0.0,
                    peak: 1.0,
                    end: 1.0,
                },
                RegionAxis9 {
                    start: 0.0,
                    peak: 0.0,
                    end: 0.0,
                },
            ],
        };
        assert_eq!(region_scalar9(&region, &[1.0, 0.5]).unwrap(), 1.0);
        assert_eq!(region_scalar9(&region, &[0.5, -0.9]).unwrap(), 0.5);
        assert_eq!(region_scalar9(&region, &[-0.2, 0.0]).unwrap(), 0.0);
        let out = interpolate_deltas9(
            &[500.0, 600.0],
            &[region],
            &[vec![40.0, -20.0]],
            &[0.5, 0.0],
        )
        .unwrap();
        assert_eq!(out, vec![520.0, 590.0]);
        assert!(interpolate_deltas9(&[1.0], &[], &[vec![1.0]], &[0.0]).is_err());
    }

    fn sample_icc() -> Vec<u8> {
        // Build a minimal matrix/TRC profile: sRGB primaries
        // in D50 XYZ, gamma 2.2 curves.
        let s15 = |v: f32| ((v * 65536.0) as i32).to_be_bytes();
        let xyz_tag = |xyz: [f32; 3]| -> Vec<u8> {
            let mut tag = Vec::new();
            tag.extend_from_slice(b"XYZ ");
            tag.extend_from_slice(&[0u8; 4]);
            for v in xyz {
                tag.extend_from_slice(&s15(v));
            }
            tag
        };
        let gamma_tag = |gamma: f32| -> Vec<u8> {
            let mut tag = Vec::new();
            tag.extend_from_slice(b"curv");
            tag.extend_from_slice(&[0u8; 4]);
            tag.extend_from_slice(&1u32.to_be_bytes());
            tag.extend_from_slice(&((gamma * 256.0) as u16).to_be_bytes());
            tag
        };
        let tags: Vec<(&[u8; 4], Vec<u8>)> = vec![
            (b"rXYZ", xyz_tag([0.4360657, 0.2224885, 0.0139160])),
            (b"gXYZ", xyz_tag([0.3851471, 0.7168732, 0.0970764])),
            (b"bXYZ", xyz_tag([0.1430664, 0.0606079, 0.7140961])),
            (b"wtpt", xyz_tag([0.9642, 1.0, 0.8249])),
            (b"rTRC", gamma_tag(2.2)),
            (b"gTRC", gamma_tag(2.2)),
            (b"bTRC", gamma_tag(2.2)),
        ];
        let header_len = 128 + 4 + tags.len() * 12;
        let mut bytes = vec![0u8; header_len];
        let mut offset = header_len;
        let mut entries = Vec::new();
        for (sig, data) in &tags {
            entries.push((**sig, offset as u32, data.len() as u32));
            offset += data.len();
            if offset % 4 != 0 {
                offset += 4 - offset % 4;
            }
        }
        let total = offset;
        bytes[0..4].copy_from_slice(&(total as u32).to_be_bytes());
        bytes[4..8].copy_from_slice(b"test");
        bytes[8] = 4;
        bytes[9] = 0x30;
        bytes[12..16].copy_from_slice(b"mntr");
        bytes[16..20].copy_from_slice(b"RGB ");
        bytes[20..24].copy_from_slice(b"XYZ ");
        bytes[36..40].copy_from_slice(b"acsp");
        bytes[64..68].copy_from_slice(&1u32.to_be_bytes());
        bytes[68..72].copy_from_slice(&s15(0.9642));
        bytes[72..76].copy_from_slice(&s15(1.0));
        bytes[76..80].copy_from_slice(&s15(0.8249));
        bytes[128..132].copy_from_slice(&(tags.len() as u32).to_be_bytes());
        for (i, (sig, off, size)) in entries.iter().enumerate() {
            let at = 132 + i * 12;
            bytes[at..at + 4].copy_from_slice(sig);
            bytes[at + 4..at + 8].copy_from_slice(&off.to_be_bytes());
            bytes[at + 8..at + 12].copy_from_slice(&size.to_be_bytes());
        }
        for ((_, off, _), (_, data)) in entries.iter().zip(tags.iter()) {
            let at = *off as usize;
            if bytes.len() < at + data.len() {
                bytes.resize(at + data.len(), 0);
            }
            bytes[at..at + data.len()].copy_from_slice(data);
        }
        bytes.resize(total, 0);
        bytes
    }

    #[test]
    fn icc_header_and_tags_parse() {
        let bytes = sample_icc();
        let header = parse_icc_header9(&bytes).unwrap();
        assert_eq!(header.intent, RenderingIntent9::RelativeColorimetric);
        assert_eq!(&header.color_space, b"RGB ");
        let tags = parse_icc_tags9(&bytes).unwrap();
        assert_eq!(tags.len(), 7);
        let mut bad = bytes.clone();
        bad[36] = b'x';
        assert!(parse_icc_header9(&bad).is_err());
        assert!(rendering_intent9(9).is_err());
    }

    #[test]
    fn icc_matrix_conversion_round_trips() {
        let bytes = sample_icc();
        let profile = parse_matrix_trc9(&bytes).unwrap();
        // White maps to the D50 white point.
        let xyz = rgb_to_xyz9(&profile, [1.0, 1.0, 1.0]);
        assert!((xyz[0] - 0.9642).abs() < 0.002, "{xyz:?}");
        assert!((xyz[1] - 1.0).abs() < 0.002);
        assert!((xyz[2] - 0.8249).abs() < 0.002);
        // Round trip through XYZ returns the input.
        let input = [0.25f32, 0.5, 0.75];
        let (back, in_gamut) = xyz_to_rgb9(&profile, rgb_to_xyz9(&profile, input));
        assert!(in_gamut);
        for i in 0..3 {
            assert!((back[i] - input[i]).abs() < 0.01, "{back:?}");
        }
        // Converting a profile to itself is the identity.
        let (same, _) = convert_rgb9(&profile, &profile, input, true);
        for i in 0..3 {
            assert!((same[i] - input[i]).abs() < 0.01);
        }
        // An XYZ far outside the gamut reports out of gamut.
        let (_, in_gamut) = xyz_to_rgb9(&profile, [2.0, 0.1, 0.1]);
        assert!(!in_gamut);
    }

    #[test]
    fn icc_table_curves_interpolate() {
        let mut profile = parse_matrix_trc9(&sample_icc()).unwrap();
        profile.curves[0] = (1.0, vec![0.0, 0.25, 1.0]);
        let xyz = rgb_to_xyz9(&profile, [0.5, 0.0, 0.0]);
        // Linear red at 0.5 is 0.25, so X is 0.25 * rXYZ.x.
        assert!((xyz[0] - 0.25 * 0.4360657).abs() < 0.001);
        let (back, _) = xyz_to_rgb9(&profile, xyz);
        assert!((back[0] - 0.5).abs() < 0.01);
    }
}
