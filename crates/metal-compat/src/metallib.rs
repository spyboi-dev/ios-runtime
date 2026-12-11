//! Metallib (MTLB) ingestion: container parse, LLVM bitcode
//! wrapper extraction, and an Air metadata census.
//!
//! Real iOS apps ship precompiled `.metallib` libraries, and
//! the default Metal library is a metallib, so a guest that
//! loads shaders the normal way needs this path. Semantics
//! follow the air2glsl reference notes
//! (`docs/reference/air2glsl-metallib.md`, MPL-2.0, oracle
//! only): extraction is a parse, not a heuristic scan; entry
//! point and stage come from Air metadata (`!air.vertex` /
//! `!air.fragment` / `!air.kernel`); every function either
//! extracts or is counted with a named refusal reason, never
//! silently dropped.
//!
//! Container layout parsed here: an `MTLB` header (magic,
//! version, declared function count, function-list offset and
//! size), then a function list of tagged records. Each record
//! is a 4-byte tag, a u64 payload size, and the payload;
//! function records group `NAME` / `TYPE` / `HASH` / `OFFT` /
//! `SIZE` fields and terminate with `ENDT`. `OFFT`/`SIZE`
//! locate the function's bitcode payload, which is wrapped in
//! Apple's `0x0B17C0DE` LLVM bitcode wrapper (magic, version,
//! bitcode offset, bitcode size, CPU type) around raw LLVM
//! bitcode (`BC\xc0\xde`). A bare bitcode payload is also
//! accepted and recorded as wrapper-less.
//!
//! Stage and entry-point detection scan the extracted bitcode
//! for the Air metadata names and nearby identifier strings;
//! no LLVM dependency is pulled in at this stage. SPIR-V
//! emission from AIR is the named follow-on slice: extracted
//! functions refuse compilation with that typed reason, and
//! the census counts them.
//!
//! All input is untrusted guest data: every count, size, and
//! offset is bounded and checked, and malformed structures
//! produce typed refusals naming the failing structure. This
//! module never panics on guest input.

use std::fmt;

/// MTLB container magic.
pub const MTLB_MAGIC: &[u8; 4] = b"MTLB";
/// Apple LLVM bitcode wrapper magic (`0x0B17C0DE`).
pub const BITCODE_WRAPPER_MAGIC: u32 = 0x0B17_C0DE;
/// Raw LLVM bitcode magic bytes (`BC\xc0\xde`).
pub const BITCODE_MAGIC: [u8; 4] = [0x42, 0x43, 0xC0, 0xDE];
/// Size of the bitcode wrapper header: magic, version,
/// bitcode offset, bitcode size, CPU type (5 x u32).
pub const BITCODE_WRAPPER_HEADER_SIZE: usize = 20;
/// Size of the MTLB header parsed here: magic, version,
/// function count, function-list offset, function-list size.
pub const MTLB_HEADER_SIZE: usize = 20;
/// Upper bound on function records in one container. Real
/// game libraries carry thousands of sections; this bound
/// only stops pathological inputs.
pub const MAX_FUNCTIONS: usize = 65_536;
/// Upper bound on a function name from a `NAME` record or
/// the metadata scan.
pub const MAX_NAME_LEN: usize = 1024;
/// Upper bound on Air stage markers censused per payload.
pub const MAX_MARKERS_PER_PAYLOAD: usize = 4096;
/// Byte window around a stage marker searched for the entry
/// point identifier string.
pub const ENTRY_NAME_WINDOW: usize = 512;

/// Shader stage from Air metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AirStage {
    Vertex,
    Fragment,
    Kernel,
}

impl AirStage {
    /// The Air metadata name for this stage.
    pub fn metadata_name(self) -> &'static str {
        match self {
            AirStage::Vertex => "air.vertex",
            AirStage::Fragment => "air.fragment",
            AirStage::Kernel => "air.kernel",
        }
    }
}

impl fmt::Display for AirStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            AirStage::Vertex => "vertex",
            AirStage::Fragment => "fragment",
            AirStage::Kernel => "kernel",
        })
    }
}

/// Where a census entry's name came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameSource {
    /// Identifier string found beside the Air stage marker
    /// in the bitcode payload.
    AirMetadata,
    /// The container's `NAME` record, used when the payload
    /// scan found no identifier beside the marker.
    ContainerName,
}

/// Typed refusal naming the failing structure. Container
/// level variants fail the whole parse; per-function
/// variants are recorded in the census against the function
/// that produced them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetallibError {
    /// Input shorter than the structure being read.
    Truncated {
        structure: &'static str,
        needed: usize,
        available: usize,
    },
    /// Container magic is not `MTLB`.
    BadMagic { found: [u8; 4] },
    /// Declared function count exceeds the bound.
    TooManyFunctions { declared: usize, max: usize },
    /// A tagged record's payload runs past the function
    /// list or the input.
    TruncatedSection {
        tag: String,
        offset: usize,
        size: usize,
        available: usize,
    },
    /// A tag is not printable ASCII, so the record walk
    /// cannot continue.
    InvalidTag { offset: usize, found: [u8; 4] },
    /// A numeric field does not fit its destination or the
    /// input bounds.
    FieldOutOfRange {
        structure: &'static str,
        value: u64,
    },
    /// A function record has no `OFFT`/`SIZE` bitcode range.
    MissingBitcodeRange { function_index: usize },
    /// The bitcode range points outside the input.
    BitcodeRangeOutOfBounds {
        function_index: usize,
        offset: usize,
        size: usize,
        input_len: usize,
    },
    /// Payload is neither the `0x0B17C0DE` wrapper nor raw
    /// LLVM bitcode.
    UnsupportedWrapper {
        function_index: usize,
        found: u32,
    },
    /// Wrapper fields point outside the payload range.
    WrapperOutOfRange {
        function_index: usize,
        bitcode_offset: usize,
        bitcode_size: usize,
        payload_size: usize,
    },
    /// Wrapped payload does not start with LLVM bitcode
    /// magic.
    BadBitcodeMagic { function_index: usize, found: [u8; 4] },
    /// No `air.vertex` / `air.fragment` / `air.kernel`
    /// metadata in the payload, so no stage can be assigned.
    NoAirStageMetadata { function_index: usize },
    /// Stage metadata exists but no entry point name could
    /// be associated with it.
    EntryNameNotFound { function_index: usize },
    /// Two extracted functions share an entry point name.
    DuplicateEntryName { name: String },
    /// No function by that name in the library.
    UnknownFunction { name: String },
    /// AIR to SPIR-V emission is the follow-on slice; the
    /// function extracted and classified but cannot compile
    /// yet.
    SpirvEmissionNotImplemented { name: String },
}

impl fmt::Display for MetallibError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MetallibError::Truncated {
                structure,
                needed,
                available,
            } => write!(
                f,
                "metallib truncated: {structure} needs {needed} bytes, {available} available"
            ),
            MetallibError::BadMagic { found } => {
                write!(f, "metallib bad magic: {found:02x?}, expected MTLB")
            }
            MetallibError::TooManyFunctions { declared, max } => write!(
                f,
                "metallib declares {declared} functions, bound is {max}"
            ),
            MetallibError::TruncatedSection {
                tag,
                offset,
                size,
                available,
            } => write!(
                f,
                "metallib section {tag} at {offset} truncated: size {size}, {available} available"
            ),
            MetallibError::InvalidTag { offset, found } => write!(
                f,
                "metallib invalid tag at {offset}: {found:02x?}"
            ),
            MetallibError::FieldOutOfRange { structure, value } => {
                write!(f, "metallib field {structure} out of range: {value}")
            }
            MetallibError::MissingBitcodeRange { function_index } => write!(
                f,
                "metallib function {function_index} has no OFFT/SIZE bitcode range"
            ),
            MetallibError::BitcodeRangeOutOfBounds {
                function_index,
                offset,
                size,
                input_len,
            } => write!(
                f,
                "metallib function {function_index} bitcode range {offset}+{size} outside input of {input_len} bytes"
            ),
            MetallibError::UnsupportedWrapper {
                function_index,
                found,
            } => write!(
                f,
                "metallib function {function_index} unsupported bitcode wrapper: {found:#010x}"
            ),
            MetallibError::WrapperOutOfRange {
                function_index,
                bitcode_offset,
                bitcode_size,
                payload_size,
            } => write!(
                f,
                "metallib function {function_index} wrapper range {bitcode_offset}+{bitcode_size} outside payload of {payload_size} bytes"
            ),
            MetallibError::BadBitcodeMagic {
                function_index,
                found,
            } => write!(
                f,
                "metallib function {function_index} bad bitcode magic: {found:02x?}"
            ),
            MetallibError::NoAirStageMetadata { function_index } => write!(
                f,
                "metallib function {function_index} has no air.vertex/air.fragment/air.kernel metadata"
            ),
            MetallibError::EntryNameNotFound { function_index } => write!(
                f,
                "metallib function {function_index} entry point name not found beside stage metadata"
            ),
            MetallibError::DuplicateEntryName { name } => {
                write!(f, "metallib duplicate entry point name: {name}")
            }
            MetallibError::UnknownFunction { name } => {
                write!(f, "metallib has no function named {name}")
            }
            MetallibError::SpirvEmissionNotImplemented { name } => write!(
                f,
                "AIR to SPIR-V emission not implemented yet for {name} (follow-on slice)"
            ),
        }
    }
}

impl std::error::Error for MetallibError {}

/// One extracted, classified shader function.
#[derive(Debug, Clone)]
pub struct MetallibFunction {
    /// Entry point name.
    pub name: String,
    /// Where the name came from.
    pub name_source: NameSource,
    /// Stage from Air metadata.
    pub stage: AirStage,
    /// Index of the container function record this came
    /// from.
    pub function_index: usize,
    /// Extracted LLVM bitcode bytes (wrapper removed).
    pub bitcode: Vec<u8>,
    /// Whether the payload carried the `0x0B17C0DE`
    /// wrapper (`false` for bare bitcode).
    pub wrapped: bool,
}

impl MetallibFunction {
    /// Compile to SPIR-V. AIR emission is the follow-on
    /// slice, so this refuses typed and the census counts
    /// the refusal.
    pub fn to_spirv(&self) -> Result<Vec<u32>, MetallibError> {
        Err(MetallibError::SpirvEmissionNotImplemented {
            name: self.name.clone(),
        })
    }
}

/// Per-function census outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CensusStatus {
    /// Bitcode extracted and stage/name classified. The
    /// compile step refuses typed until AIR emission
    /// lands; `compile_refusal` carries that reason.
    Extracted {
        bitcode_len: usize,
        wrapped: bool,
        compile_refusal: String,
    },
    /// Extraction or classification refused with a typed
    /// reason.
    Refused(MetallibError),
}

/// One census record: a function the container declared,
/// with its outcome.
#[derive(Debug, Clone)]
pub struct CensusEntry {
    /// Container function record index.
    pub function_index: usize,
    /// Entry point name, when one was established.
    pub name: Option<String>,
    /// Stage from Air metadata, when classified.
    pub stage: Option<AirStage>,
    /// Extraction/classification outcome.
    pub status: CensusStatus,
}

/// The census: extracted / classified / refused counts in
/// the air2glsl progress-metric style. A function that
/// cannot extract is counted with its reason, never
/// silently dropped.
#[derive(Debug, Clone, Default)]
pub struct MetallibCensus {
    /// Function records found in the container.
    pub functions_total: usize,
    /// Functions whose bitcode payload extracted.
    pub extracted: usize,
    /// Extracted functions classified by stage.
    pub classified: usize,
    /// Classified vertex functions.
    pub vertex: usize,
    /// Classified fragment functions.
    pub fragment: usize,
    /// Classified kernel (compute) functions.
    pub kernel: usize,
    /// Functions refused during extraction or
    /// classification, each with a typed reason.
    pub refused: usize,
    /// Extracted functions whose SPIR-V compile refused
    /// because AIR emission is not implemented yet.
    pub compile_refused: usize,
    /// Per-function records, in container order.
    pub entries: Vec<CensusEntry>,
}

/// A parsed metallib: the census plus the extracted,
/// classified function list.
#[derive(Debug, Clone)]
pub struct MetallibLibrary {
    census: MetallibCensus,
    functions: Vec<MetallibFunction>,
}

impl MetallibLibrary {
    /// The ingestion census for this library.
    pub fn census(&self) -> &MetallibCensus {
        &self.census
    }

    /// Extracted, classified functions.
    pub fn functions(&self) -> &[MetallibFunction] {
        &self.functions
    }

    /// Entry point names of extracted functions, in
    /// container order.
    pub fn function_names(&self) -> Vec<String> {
        self.functions.iter().map(|f| f.name.clone()).collect()
    }

    /// The extracted function for `name`, if any.
    pub fn function(&self, name: &str) -> Option<&MetallibFunction> {
        self.functions.iter().find(|f| f.name == name)
    }

    /// Compile `name` to SPIR-V. Until AIR emission lands
    /// this refuses typed for extracted functions and
    /// reports unknown names distinctly.
    pub fn make_function_spirv(&self, name: &str) -> Result<Vec<u32>, MetallibError> {
        match self.function(name) {
            Some(function) => function.to_spirv(),
            None => Err(MetallibError::UnknownFunction {
                name: name.to_string(),
            }),
        }
    }
}

struct FunctionRecord {
    name: Option<String>,
    bitcode_offset: Option<u64>,
    bitcode_size: Option<u64>,
}

fn read_u32_le(bytes: &[u8], offset: usize, structure: &'static str) -> Result<u32, MetallibError> {
    let end = offset.checked_add(4).ok_or(MetallibError::FieldOutOfRange {
        structure,
        value: offset as u64,
    })?;
    let slice = bytes.get(offset..end).ok_or(MetallibError::Truncated {
        structure,
        needed: end,
        available: bytes.len(),
    })?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64_le(bytes: &[u8], offset: usize, structure: &'static str) -> Result<u64, MetallibError> {
    let end = offset.checked_add(8).ok_or(MetallibError::FieldOutOfRange {
        structure,
        value: offset as u64,
    })?;
    let slice = bytes.get(offset..end).ok_or(MetallibError::Truncated {
        structure,
        needed: end,
        available: bytes.len(),
    })?;
    let mut buf = [0u8; 8];
    buf.copy_from_slice(slice);
    Ok(u64::from_le_bytes(buf))
}

fn to_usize(value: u64, structure: &'static str) -> Result<usize, MetallibError> {
    usize::try_from(value).map_err(|_| MetallibError::FieldOutOfRange { structure, value })
}

/// Parse the tagged function list inside
/// `bytes[list_offset..list_offset + list_size]`.
fn parse_function_list(
    bytes: &[u8],
    list_offset: usize,
    list_size: usize,
) -> Result<Vec<FunctionRecord>, MetallibError> {
    let list_end = list_offset
        .checked_add(list_size)
        .ok_or(MetallibError::FieldOutOfRange {
            structure: "function list size",
            value: list_size as u64,
        })?;
    if list_end > bytes.len() {
        return Err(MetallibError::Truncated {
            structure: "function list",
            needed: list_end,
            available: bytes.len(),
        });
    }
    let mut records = Vec::new();
    let mut current = FunctionRecord {
        name: None,
        bitcode_offset: None,
        bitcode_size: None,
    };
    let mut in_record = false;
    let mut offset = list_offset;
    while offset < list_end {
        let remaining = list_end - offset;
        if remaining < 12 {
            return Err(MetallibError::TruncatedSection {
                tag: "<record header>".to_string(),
                offset,
                size: 12,
                available: remaining,
            });
        }
        let mut tag = [0u8; 4];
        tag.copy_from_slice(&bytes[offset..offset + 4]);
        if !tag.iter().all(|b| b.is_ascii_graphic()) {
            return Err(MetallibError::InvalidTag {
                offset,
                found: tag,
            });
        }
        let tag_str = String::from_utf8_lossy(&tag).into_owned();
        let size_u64 = read_u64_le(bytes, offset + 4, "section size")?;
        let size = to_usize(size_u64, "section size")?;
        let payload_start = offset + 12;
        let available = list_end - payload_start;
        if size > available {
            return Err(MetallibError::TruncatedSection {
                tag: tag_str,
                offset,
                size,
                available,
            });
        }
        let payload = &bytes[payload_start..payload_start + size];
        match &tag {
            b"NAME" => {
                in_record = true;
                let raw = payload
                    .iter()
                    .position(|b| *b == 0)
                    .map(|end| &payload[..end])
                    .unwrap_or(payload);
                if raw.len() > MAX_NAME_LEN {
                    return Err(MetallibError::FieldOutOfRange {
                        structure: "NAME record",
                        value: raw.len() as u64,
                    });
                }
                current.name = Some(String::from_utf8_lossy(raw).into_owned());
            }
            b"OFFT" => {
                in_record = true;
                if payload.len() < 8 {
                    return Err(MetallibError::TruncatedSection {
                        tag: tag_str,
                        offset,
                        size: 8,
                        available: payload.len(),
                    });
                }
                current.bitcode_offset = Some(read_u64_le(payload, 0, "OFFT record")?);
            }
            b"SIZE" => {
                in_record = true;
                if payload.len() < 8 {
                    return Err(MetallibError::TruncatedSection {
                        tag: tag_str,
                        offset,
                        size: 8,
                        available: payload.len(),
                    });
                }
                current.bitcode_size = Some(read_u64_le(payload, 0, "SIZE record")?);
            }
            b"ENDT" => {
                records.push(std::mem::replace(
                    &mut current,
                    FunctionRecord {
                        name: None,
                        bitcode_offset: None,
                        bitcode_size: None,
                    },
                ));
                in_record = false;
                if records.len() > MAX_FUNCTIONS {
                    return Err(MetallibError::TooManyFunctions {
                        declared: records.len(),
                        max: MAX_FUNCTIONS,
                    });
                }
            }
            _ => {
                // TYPE, HASH, VERS, MDSZ, DEPS and future
                // fields: bounded skip. TYPE is a container
                // hint only; stage comes from Air metadata.
                in_record = true;
            }
        }
        offset = payload_start + size;
    }
    if in_record {
        // A final record with no ENDT terminator is a
        // truncated function record.
        return Err(MetallibError::TruncatedSection {
            tag: "ENDT".to_string(),
            offset: list_end,
            size: 12,
            available: 0,
        });
    }
    Ok(records)
}

/// Extract raw LLVM bitcode from one function's payload
/// range, unwrapping the `0x0B17C0DE` wrapper when present.
fn extract_bitcode(
    bytes: &[u8],
    function_index: usize,
    record: &FunctionRecord,
) -> Result<(Vec<u8>, bool), MetallibError> {
    let (offset_u64, size_u64) = match (record.bitcode_offset, record.bitcode_size) {
        (Some(offset), Some(size)) => (offset, size),
        _ => return Err(MetallibError::MissingBitcodeRange { function_index }),
    };
    let offset = to_usize(offset_u64, "OFFT record")?;
    let size = to_usize(size_u64, "SIZE record")?;
    let end = offset.checked_add(size).ok_or(MetallibError::BitcodeRangeOutOfBounds {
        function_index,
        offset,
        size,
        input_len: bytes.len(),
    })?;
    if end > bytes.len() {
        return Err(MetallibError::BitcodeRangeOutOfBounds {
            function_index,
            offset,
            size,
            input_len: bytes.len(),
        });
    }
    let payload = &bytes[offset..end];
    if payload.len() < 4 {
        return Err(MetallibError::Truncated {
            structure: "bitcode payload",
            needed: 4,
            available: payload.len(),
        });
    }
    if payload[..4] == BITCODE_MAGIC {
        return Ok((payload.to_vec(), false));
    }
    let magic = read_u32_le(payload, 0, "bitcode wrapper magic")?;
    if magic != BITCODE_WRAPPER_MAGIC {
        return Err(MetallibError::UnsupportedWrapper {
            function_index,
            found: magic,
        });
    }
    if payload.len() < BITCODE_WRAPPER_HEADER_SIZE {
        return Err(MetallibError::Truncated {
            structure: "bitcode wrapper header",
            needed: BITCODE_WRAPPER_HEADER_SIZE,
            available: payload.len(),
        });
    }
    let bitcode_offset = read_u32_le(payload, 8, "wrapper bitcode offset")? as usize;
    let bitcode_size = read_u32_le(payload, 12, "wrapper bitcode size")? as usize;
    let bitcode_end = bitcode_offset
        .checked_add(bitcode_size)
        .ok_or(MetallibError::WrapperOutOfRange {
            function_index,
            bitcode_offset,
            bitcode_size,
            payload_size: payload.len(),
        })?;
    if bitcode_offset < BITCODE_WRAPPER_HEADER_SIZE || bitcode_end > payload.len() {
        return Err(MetallibError::WrapperOutOfRange {
            function_index,
            bitcode_offset,
            bitcode_size,
            payload_size: payload.len(),
        });
    }
    let bitcode = &payload[bitcode_offset..bitcode_end];
    if bitcode.len() < 4 {
        return Err(MetallibError::Truncated {
            structure: "wrapped bitcode",
            needed: 4,
            available: bitcode.len(),
        });
    }
    if bitcode[..4] != BITCODE_MAGIC {
        let mut found = [0u8; 4];
        found.copy_from_slice(&bitcode[..4]);
        return Err(MetallibError::BadBitcodeMagic {
            function_index,
            found,
        });
    }
    Ok((bitcode.to_vec(), true))
}

struct PrintableString {
    start: usize,
    end: usize,
    text: String,
}

/// Collect printable ASCII runs of length >= 2 with their
/// offsets. Bounded by the payload length.
fn printable_strings(payload: &[u8]) -> Vec<PrintableString> {
    let mut strings = Vec::new();
    let mut start: Option<usize> = None;
    for (index, byte) in payload.iter().enumerate() {
        if (0x20..0x7f).contains(byte) {
            if start.is_none() {
                start = Some(index);
            }
        } else if let Some(begin) = start.take() {
            if index - begin >= 2 {
                strings.push(PrintableString {
                    start: begin,
                    end: index,
                    text: String::from_utf8_lossy(&payload[begin..index]).into_owned(),
                });
            }
        }
    }
    if let Some(begin) = start {
        if payload.len() - begin >= 2 {
            strings.push(PrintableString {
                start: begin,
                end: payload.len(),
                text: String::from_utf8_lossy(&payload[begin..]).into_owned(),
            });
        }
    }
    strings
}

fn is_identifier(text: &str) -> bool {
    if text.len() < 2 || text.len() > MAX_NAME_LEN {
        return false;
    }
    let mut chars = text.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '$') {
        return false;
    }
    // Metadata vocabulary is not an entry point name.
    const VOCABULARY: &[&str] = &[
        "air.vertex",
        "air.fragment",
        "air.kernel",
        "air.",
        "llvm.",
        "clang",
        "Apple",
        "Metal",
        "air64",
        "target",
        "datalayout",
        "triple",
    ];
    !VOCABULARY.iter().any(|word| text.starts_with(word))
}

fn find_subslice(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() || from > haystack.len() - needle.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|pos| from + pos)
}

struct ClassifiedEntry {
    name: String,
    name_source: NameSource,
    stage: AirStage,
}

/// Classify one extracted payload: find Air stage markers
/// and associate an entry point name with each. Returns one
/// entry per marker occurrence, or a typed refusal when no
/// stage metadata or no name can be established.
fn classify_payload(
    function_index: usize,
    bitcode: &[u8],
    container_name: Option<&str>,
) -> Result<Vec<ClassifiedEntry>, MetallibError> {
    let stages = [AirStage::Vertex, AirStage::Fragment, AirStage::Kernel];
    let mut markers: Vec<(usize, AirStage)> = Vec::new();
    for stage in stages {
        let needle = stage.metadata_name().as_bytes();
        let mut from = 0usize;
        while let Some(found) = find_subslice(bitcode, needle, from) {
            markers.push((found, stage));
            if markers.len() > MAX_MARKERS_PER_PAYLOAD {
                return Err(MetallibError::FieldOutOfRange {
                    structure: "air stage markers",
                    value: markers.len() as u64,
                });
            }
            from = found + needle.len();
        }
    }
    if markers.is_empty() {
        return Err(MetallibError::NoAirStageMetadata { function_index });
    }
    markers.sort_by_key(|(offset, _)| *offset);
    let strings = printable_strings(bitcode);
    // Skip the bitcode magic itself: its `BC` bytes form a
    // two-letter printable run that is not an entry name.
    let identifiers: Vec<&PrintableString> = strings
        .iter()
        .filter(|s| s.start >= BITCODE_MAGIC.len() && is_identifier(&s.text))
        .collect();
    let mut entries = Vec::new();
    for (marker_offset, stage) in &markers {
        // Nearest preceding identifier within the window,
        // else nearest following one.
        let preceding = identifiers
            .iter()
            .filter(|s| s.end <= *marker_offset && marker_offset - s.end <= ENTRY_NAME_WINDOW)
            .max_by_key(|s| s.end);
        let following = identifiers
            .iter()
            .filter(|s| s.start >= *marker_offset && s.start - marker_offset <= ENTRY_NAME_WINDOW)
            .min_by_key(|s| s.start);
        let (name, name_source) = match preceding.or(following) {
            Some(found) => (found.text.clone(), NameSource::AirMetadata),
            None => match container_name {
                Some(name) if markers.len() == 1 => {
                    (name.to_string(), NameSource::ContainerName)
                }
                _ => return Err(MetallibError::EntryNameNotFound { function_index }),
            },
        };
        entries.push(ClassifiedEntry {
            name,
            name_source,
            stage: *stage,
        });
    }
    Ok(entries)
}

/// Parse a metallib container and build the census plus
/// the extracted, classified function list.
///
/// Container-level structure failures (bad magic, truncated
/// header or function list, invalid tag) return `Err`.
/// Per-function failures are recorded in the census against
/// that function and parsing continues, so one bad shader
/// never hides the rest of the library.
pub fn parse_metallib(bytes: &[u8]) -> Result<MetallibLibrary, MetallibError> {
    if bytes.len() < MTLB_HEADER_SIZE {
        return Err(MetallibError::Truncated {
            structure: "MTLB header",
            needed: MTLB_HEADER_SIZE,
            available: bytes.len(),
        });
    }
    let mut magic = [0u8; 4];
    magic.copy_from_slice(&bytes[..4]);
    if &magic != MTLB_MAGIC {
        return Err(MetallibError::BadMagic { found: magic });
    }
    let declared = read_u32_le(bytes, 8, "MTLB function count")? as usize;
    if declared > MAX_FUNCTIONS {
        return Err(MetallibError::TooManyFunctions {
            declared,
            max: MAX_FUNCTIONS,
        });
    }
    let list_offset = read_u32_le(bytes, 12, "MTLB function list offset")? as usize;
    let list_size = read_u32_le(bytes, 16, "MTLB function list size")? as usize;
    if list_offset < MTLB_HEADER_SIZE {
        return Err(MetallibError::FieldOutOfRange {
            structure: "MTLB function list offset",
            value: list_offset as u64,
        });
    }
    let records = parse_function_list(bytes, list_offset, list_size)?;

    let mut census = MetallibCensus {
        functions_total: records.len(),
        ..MetallibCensus::default()
    };
    let mut functions: Vec<MetallibFunction> = Vec::new();
    for (function_index, record) in records.iter().enumerate() {
        let (bitcode, wrapped) = match extract_bitcode(bytes, function_index, record) {
            Ok(pair) => pair,
            Err(reason) => {
                census.refused += 1;
                census.entries.push(CensusEntry {
                    function_index,
                    name: record.name.clone(),
                    stage: None,
                    status: CensusStatus::Refused(reason),
                });
                continue;
            }
        };
        census.extracted += 1;
        let classified =
            classify_payload(function_index, &bitcode, record.name.as_deref());
        match classified {
            Ok(entries) => {
                for entry in entries {
                    if functions.iter().any(|f| f.name == entry.name) {
                        census.refused += 1;
                        census.entries.push(CensusEntry {
                            function_index,
                            name: Some(entry.name.clone()),
                            stage: Some(entry.stage),
                            status: CensusStatus::Refused(
                                MetallibError::DuplicateEntryName {
                                    name: entry.name,
                                },
                            ),
                        });
                        continue;
                    }
                    census.classified += 1;
                    census.compile_refused += 1;
                    match entry.stage {
                        AirStage::Vertex => census.vertex += 1,
                        AirStage::Fragment => census.fragment += 1,
                        AirStage::Kernel => census.kernel += 1,
                    }
                    let refusal = MetallibError::SpirvEmissionNotImplemented {
                        name: entry.name.clone(),
                    }
                    .to_string();
                    census.entries.push(CensusEntry {
                        function_index,
                        name: Some(entry.name.clone()),
                        stage: Some(entry.stage),
                        status: CensusStatus::Extracted {
                            bitcode_len: bitcode.len(),
                            wrapped,
                            compile_refusal: refusal,
                        },
                    });
                    functions.push(MetallibFunction {
                        name: entry.name,
                        name_source: entry.name_source,
                        stage: entry.stage,
                        function_index,
                        bitcode: bitcode.clone(),
                        wrapped,
                    });
                }
            }
            Err(reason) => {
                census.refused += 1;
                census.entries.push(CensusEntry {
                    function_index,
                    name: record.name.clone(),
                    stage: None,
                    status: CensusStatus::Refused(reason),
                });
            }
        }
    }
    Ok(MetallibLibrary { census, functions })
}
