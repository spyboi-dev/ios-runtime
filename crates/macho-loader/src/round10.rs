//! Mach-O loader round 10: `LC_ATOM_INFO` auditing and
//! `LC_FUNCTION_VARIANTS` selection.
//!
//! Both commands are `linkedit_data_command`s pointing
//! into `__LINKEDIT`. `parse_atom_info10` reads the atom
//! table (a versioned header followed by fixed-size
//! offset/size entries) and validates the entries the way
//! a link-edit consumer must: offsets sorted, ranges
//! non-overlapping, every range inside the `__LINKEDIT`
//! file bounds and inside the file. Defects are collected
//! as issues and parsing continues where the bytes still
//! allow it; only a load-command walk that cannot run at
//! all is an error.
//!
//! `parse_function_variants10` reads the function-variant
//! table (versioned header, then groups of
//! feature-gated implementations for one function) and
//! `select_variant10` picks the implementation a host
//! should run: a variant is eligible only when every
//! feature it requires is present on the host and every
//! required bit is a feature this round names. Among
//! eligible variants the winner is deterministic —
//! highest priority, then most specific (most required
//! features), then lowest implementation offset, then
//! lowest table index. When nothing is eligible the
//! refusal is named and carries, per variant, the feature
//! bits the host is missing. Nothing here executes guest
//! code.

use crate::LoaderError;
use macho_parser::round2::{load_commands, LoadCommandView};
use std::fmt;

fn meta_err10(message: String) -> LoaderError {
    LoaderError::InvalidMetadata(message)
}

/// `LC_ATOM_INFO`, from `mach-o/loader.h`.
pub const LC_ATOM_INFO10: u32 = 0x36;
/// `LC_FUNCTION_VARIANTS`, from `mach-o/loader.h`.
pub const LC_FUNCTION_VARIANTS10: u32 = 0x37;
/// `LC_FUNCTION_VARIANT_FIXUPS`, from `mach-o/loader.h`.
/// Named for completeness; this round does not parse it.
pub const LC_FUNCTION_VARIANT_FIXUPS10: u32 = 0x38;
/// `LC_SEGMENT_64`, from `mach-o/loader.h`.
pub const LC_SEGMENT_64_10: u32 = 0x19;

/// The `LC_REQ_DYLD` bit load commands may carry; command
/// kinds are compared with it masked off.
const LC_REQ_DYLD10: u32 = 0x8000_0000;

/// Size of a `linkedit_data_command`.
pub const LINKEDIT_DATA_COMMAND_SIZE10: u32 = 16;
/// Size of a `segment_command_64` with no sections.
pub const SEGMENT_COMMAND_64_SIZE10: u32 = 72;
/// Size of `mach_header_64`.
const MACH_HEADER_SIZE10: u64 = 32;

/// Atom-table format version this round reads.
pub const ATOM_INFO_VERSION10: u32 = 1;
/// Atom-table header: version, atom count, entry size,
/// reserved.
pub const ATOM_HEADER_SIZE10: usize = 16;
/// One atom entry: file offset (u64), size (u32), flags
/// (u32).
pub const ATOM_ENTRY_SIZE10: u32 = 16;

/// Atom flag bits this round names.
pub const ATOM_FLAG_LIVE10: u32 = 0x01;
pub const ATOM_FLAG_EXECUTABLE10: u32 = 0x02;
pub const ATOM_FLAG_WEAK10: u32 = 0x04;
/// Every atom flag bit this validator understands.
const ATOM_KNOWN_FLAGS10: u32 =
    ATOM_FLAG_LIVE10 | ATOM_FLAG_EXECUTABLE10 | ATOM_FLAG_WEAK10;

/// Function-variant table format version this round
/// reads.
pub const FUNCTION_VARIANTS_VERSION10: u32 = 1;
/// Variant-table header: version, group count, entry
/// size, reserved.
pub const FUNCTION_VARIANTS_HEADER_SIZE10: usize = 16;
/// One group header: function offset (u64), variant
/// count (u32), reserved (u32).
pub const VARIANT_GROUP_HEADER_SIZE10: usize = 16;
/// One variant entry: implementation offset (u64),
/// required features (u64), priority (u32), flags (u32).
pub const VARIANT_ENTRY_SIZE10: u32 = 24;

/// A variant explicitly marked as its group's default.
pub const VARIANT_FLAG_DEFAULT10: u32 = 0x01;
/// Every variant flag bit this validator understands.
const VARIANT_KNOWN_FLAGS10: u32 = VARIANT_FLAG_DEFAULT10;

// ---------------------------------------------------------------------
// Host feature bits
// ---------------------------------------------------------------------

/// Pointer authentication (`FEAT_PAuth`, the arm64e
/// feature).
pub const FEATURE_POINTER_AUTH10: u64 = 1 << 0;
/// Half-precision floating point (`FEAT_FP16`).
pub const FEATURE_FP16_10: u64 = 1 << 1;
/// Dot-product instructions (`FEAT_DotProd`).
pub const FEATURE_DOTPROD10: u64 = 1 << 2;
/// AES instructions (`FEAT_AES`).
pub const FEATURE_AES10: u64 = 1 << 3;
/// SHA-256 instructions (`FEAT_SHA256`).
pub const FEATURE_SHA2_10: u64 = 1 << 4;
/// CRC32 instructions (`FEAT_CRC32`).
pub const FEATURE_CRC32_10: u64 = 1 << 5;
/// Large System Extensions atomics (`FEAT_LSE`).
pub const FEATURE_LSE10: u64 = 1 << 6;
/// Rounding double multiply (`FEAT_RDM`).
pub const FEATURE_RDM10: u64 = 1 << 7;
/// Scalable Vector Extension (`FEAT_SVE`).
pub const FEATURE_SVE10: u64 = 1 << 8;
/// SVE2 (`FEAT_SVE2`).
pub const FEATURE_SVE2_10: u64 = 1 << 9;
/// Scalable Matrix Extension (`FEAT_SME`).
pub const FEATURE_SME10: u64 = 1 << 10;
/// BFloat16 (`FEAT_BF16`).
pub const FEATURE_BF16_10: u64 = 1 << 11;
/// Int8 matrix multiply (`FEAT_I8MM`).
pub const FEATURE_I8MM10: u64 = 1 << 12;
/// Baseline Advanced SIMD (`FEAT_AdvSIMD`).
pub const FEATURE_ASIMD10: u64 = 1 << 13;

/// Every feature bit this round names.
pub const KNOWN_FEATURES10: u64 = FEATURE_POINTER_AUTH10
    | FEATURE_FP16_10
    | FEATURE_DOTPROD10
    | FEATURE_AES10
    | FEATURE_SHA2_10
    | FEATURE_CRC32_10
    | FEATURE_LSE10
    | FEATURE_RDM10
    | FEATURE_SVE10
    | FEATURE_SVE2_10
    | FEATURE_SME10
    | FEATURE_BF16_10
    | FEATURE_I8MM10
    | FEATURE_ASIMD10;

/// The name of one feature bit, when this round names it.
pub fn feature_name10(bit: u64) -> Option<&'static str> {
    Some(match bit {
        FEATURE_POINTER_AUTH10 => "pointer-auth",
        FEATURE_FP16_10 => "fp16",
        FEATURE_DOTPROD10 => "dotprod",
        FEATURE_AES10 => "aes",
        FEATURE_SHA2_10 => "sha2",
        FEATURE_CRC32_10 => "crc32",
        FEATURE_LSE10 => "lse",
        FEATURE_RDM10 => "rdm",
        FEATURE_SVE10 => "sve",
        FEATURE_SVE2_10 => "sve2",
        FEATURE_SME10 => "sme",
        FEATURE_BF16_10 => "bf16",
        FEATURE_I8MM10 => "i8mm",
        FEATURE_ASIMD10 => "asimd",
        _ => return None,
    })
}

/// Names for every named feature in `mask`, in bit
/// order. Unnamed bits are skipped; use
/// `describe_features10` when they must be visible.
pub fn feature_names10(mask: u64) -> Vec<&'static str> {
    let mut out = Vec::new();
    let mut bit = 1u64;
    while bit != 0 {
        if mask & bit != 0 {
            if let Some(name) = feature_name10(bit) {
                out.push(name);
            }
        }
        bit <<= 1;
    }
    out
}

/// Every set bit of `mask` described: named features by
/// name, unnamed bits as `unknown-bit-<n>`, in bit order.
pub fn describe_features10(mask: u64) -> Vec<String> {
    let mut out = Vec::new();
    for index in 0..64u32 {
        let bit = 1u64 << index;
        if mask & bit != 0 {
            match feature_name10(bit) {
                Some(name) => out.push(name.to_string()),
                None => out.push(format!("unknown-bit-{index}")),
            }
        }
    }
    out
}

/// The feature set of the host a variant selection runs
/// for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostFeatures10 {
    pub features: u64,
}

impl HostFeatures10 {
    pub fn new10(features: u64) -> Self {
        Self { features }
    }

    /// The minimal arm64 host: Advanced SIMD only. A
    /// variant requiring nothing is eligible everywhere;
    /// this baseline adds only the baseline SIMD bit.
    pub fn baseline10() -> Self {
        Self::new10(FEATURE_ASIMD10)
    }

    /// An arm64e-class host: pointer authentication plus
    /// the extensions Apple silicon of that class carries
    /// (FP16, dot product, LSE atomics, RDM, crypto,
    /// CRC32).
    pub fn arm64e10() -> Self {
        Self::new10(
            FEATURE_ASIMD10
                | FEATURE_POINTER_AUTH10
                | FEATURE_FP16_10
                | FEATURE_DOTPROD10
                | FEATURE_AES10
                | FEATURE_SHA2_10
                | FEATURE_CRC32_10
                | FEATURE_LSE10
                | FEATURE_RDM10,
        )
    }

    pub fn with10(mut self, feature: u64) -> Self {
        self.features |= feature;
        self
    }

    pub fn without10(mut self, feature: u64) -> Self {
        self.features &= !feature;
        self
    }

    /// True when every bit of `required` is present.
    pub fn supports10(&self, required: u64) -> bool {
        required & !self.features == 0
    }

    /// The bits of `required` this host lacks.
    pub fn missing10(&self, required: u64) -> u64 {
        required & !self.features
    }

    pub fn names10(&self) -> Vec<&'static str> {
        feature_names10(self.features)
    }
}

impl Default for HostFeatures10 {
    fn default() -> Self {
        Self::baseline10()
    }
}

/// The host features implied by an arm64 CPU subtype:
/// arm64e (2) gets the arm64e set, arm64 v8 (1) the
/// baseline plus CRC32, everything else the baseline.
/// Capability bits above the subtype proper are masked
/// off before the match.
pub fn host_features_for_cpu_subtype10(subtype: u32) -> HostFeatures10 {
    match subtype & 0x00ff_ffff {
        2 => HostFeatures10::arm64e10(),
        1 => HostFeatures10::baseline10().with10(FEATURE_CRC32_10),
        _ => HostFeatures10::baseline10(),
    }
}

// ---------------------------------------------------------------------
// Shared link-edit plumbing
// ---------------------------------------------------------------------

/// The file bounds of the `__LINKEDIT` segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkeditBounds10 {
    pub fileoff: u64,
    pub filesize: u64,
    pub vmaddr: u64,
    pub vmsize: u64,
}

impl LinkeditBounds10 {
    /// One past the last file byte of the segment.
    pub fn end10(&self) -> u64 {
        self.fileoff.saturating_add(self.filesize)
    }

    /// `(start, end)` file range of the segment.
    pub fn range10(&self) -> (u64, u64) {
        (self.fileoff, self.end10())
    }

    pub fn contains_offset10(&self, offset: u64) -> bool {
        offset >= self.fileoff && offset < self.end10()
    }

    /// True when `[offset, offset + size)` lies wholly
    /// inside the segment. A zero-size range at the
    /// segment end counts as inside.
    pub fn contains_range10(&self, offset: u64, size: u64) -> bool {
        match offset.checked_add(size) {
            Some(end) => offset >= self.fileoff && end <= self.end10(),
            None => false,
        }
    }
}

/// One file region a link-edit table may live in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkeditRegion10 {
    pub offset: u32,
    pub size: u32,
}

impl LinkeditRegion10 {
    /// `(start, end)` as u64 file offsets; the end may
    /// exceed the file (that is what the bounds issues
    /// report).
    pub fn range10(&self) -> (u64, u64) {
        (
            u64::from(self.offset),
            u64::from(self.offset) + u64::from(self.size),
        )
    }

    /// The region bytes, when the whole range fits `data`.
    pub fn bytes10<'a>(&self, data: &'a [u8]) -> Option<&'a [u8]> {
        let (lo, hi) = self.range10();
        if hi > data.len() as u64 {
            return None;
        }
        data.get(lo as usize..hi as usize)
    }
}

/// A problem with the `__LINKEDIT` segment itself,
/// before either table maps it into its own issue type.
enum LinkeditProblem10 {
    Duplicate { count: usize },
    ShortSegment { command_offset: usize, cmdsize: u32 },
    SegmentPastEnd { fileoff: u64, filesize: u64, file_len: usize },
    SegmentRangeOverflow { fileoff: u64, filesize: u64 },
}

fn segment_name10(body: &[u8]) -> String {
    let field = &body[..16.min(body.len())];
    let end = field.iter().position(|b| *b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

/// Find the first `__LINKEDIT` segment and judge the
/// segment commands that claim to be it.
fn scan_linkedit10(
    views: &[LoadCommandView<'_>],
    offsets: &[usize],
    file_len: usize,
) -> (Option<LinkeditBounds10>, Vec<LinkeditProblem10>) {
    let mut problems = Vec::new();
    let mut bounds: Option<LinkeditBounds10> = None;
    let mut count = 0usize;
    for (i, view) in views.iter().enumerate() {
        if view.cmd & !LC_REQ_DYLD10 != LC_SEGMENT_64_10 {
            continue;
        }
        if view.body.len() < 16 || segment_name10(view.body) != "__LINKEDIT" {
            continue;
        }
        count += 1;
        if view.cmdsize < SEGMENT_COMMAND_64_SIZE10 || view.body.len() < 64 {
            problems.push(LinkeditProblem10::ShortSegment {
                command_offset: offsets[i],
                cmdsize: view.cmdsize,
            });
            continue;
        }
        if bounds.is_some() {
            continue;
        }
        let read64 = |at: usize| u64::from_le_bytes(view.body[at..at + 8].try_into().unwrap());
        let found = LinkeditBounds10 {
            vmaddr: read64(16),
            vmsize: read64(24),
            fileoff: read64(32),
            filesize: read64(40),
        };
        match found.fileoff.checked_add(found.filesize) {
            None => problems.push(LinkeditProblem10::SegmentRangeOverflow {
                fileoff: found.fileoff,
                filesize: found.filesize,
            }),
            Some(end) if end > file_len as u64 => {
                problems.push(LinkeditProblem10::SegmentPastEnd {
                    fileoff: found.fileoff,
                    filesize: found.filesize,
                    file_len,
                })
            }
            Some(_) => {}
        }
        bounds = Some(found);
    }
    if count > 1 {
        problems.push(LinkeditProblem10::Duplicate { count });
    }
    (bounds, problems)
}

/// The command offsets and the end of the load commands,
/// in load-command order.
fn command_layout10(views: &[LoadCommandView<'_>]) -> (Vec<usize>, u64) {
    let mut offsets = Vec::with_capacity(views.len());
    let mut cursor = MACH_HEADER_SIZE10 as usize;
    for view in views {
        offsets.push(cursor);
        cursor += view.cmdsize as usize;
    }
    (offsets, cursor as u64)
}

/// Indices of the commands whose kind (with the dyld bit
/// masked off) equals `kind`.
fn commands_of_kind10(views: &[LoadCommandView<'_>], kind: u32) -> Vec<usize> {
    views
        .iter()
        .enumerate()
        .filter(|(_, v)| v.cmd & !LC_REQ_DYLD10 == kind)
        .map(|(i, _)| i)
        .collect()
}

fn read_region10(view: &LoadCommandView<'_>) -> LinkeditRegion10 {
    LinkeditRegion10 {
        offset: u32::from_le_bytes(view.body[0..4].try_into().unwrap()),
        size: u32::from_le_bytes(view.body[4..8].try_into().unwrap()),
    }
}

fn read_u32_10(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn read_u64_10(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

// ---------------------------------------------------------------------
// LC_ATOM_INFO
// ---------------------------------------------------------------------

/// One atom entry: a file range the linker treats as an
/// indivisible unit, with its table index and flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtomEntry10 {
    pub index: usize,
    pub offset: u64,
    pub size: u64,
    pub flags: u32,
}

impl AtomEntry10 {
    pub fn new10(index: usize, offset: u64, size: u64, flags: u32) -> Self {
        Self {
            index,
            offset,
            size,
            flags,
        }
    }

    /// One past the atom's last byte, when the range
    /// arithmetic does not overflow.
    pub fn end10(&self) -> Option<u64> {
        self.offset.checked_add(self.size)
    }

    pub fn range10(&self) -> Option<(u64, u64)> {
        self.end10().map(|end| (self.offset, end))
    }

    pub fn contains10(&self, offset: u64) -> bool {
        match self.range10() {
            Some((lo, hi)) => offset >= lo && offset < hi,
            None => false,
        }
    }

    pub fn overlaps10(&self, other: &AtomEntry10) -> bool {
        match (self.range10(), other.range10()) {
            (Some((a_lo, a_hi)), Some((b_lo, b_hi))) => {
                self.size > 0 && other.size > 0 && a_lo < b_hi && b_lo < a_hi
            }
            _ => false,
        }
    }

    pub fn is_live10(&self) -> bool {
        self.flags & ATOM_FLAG_LIVE10 != 0
    }

    pub fn is_executable10(&self) -> bool {
        self.flags & ATOM_FLAG_EXECUTABLE10 != 0
    }

    /// The atom's bytes, when its range fits `data`. The
    /// range is re-checked against `data`, so bytes from
    /// a different (shorter) slice never leak.
    pub fn bytes10<'a>(&self, data: &'a [u8]) -> Option<&'a [u8]> {
        let (lo, hi) = self.range10()?;
        if hi > data.len() as u64 {
            return None;
        }
        data.get(lo as usize..hi as usize)
    }
}

/// One problem found in an `LC_ATOM_INFO` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtomIssue10 {
    /// More than one `LC_ATOM_INFO`; the first wins.
    DuplicateAtomInfoCommand { count: usize },
    /// The command is under 16 bytes and cannot hold its
    /// region.
    ShortCommand { command_offset: usize, cmdsize: u32 },
    /// The command is over 16 bytes; its region is still
    /// read.
    OversizedCommand { command_offset: usize, cmdsize: u32 },
    /// More than one `__LINKEDIT` segment; the first
    /// wins.
    DuplicateLinkeditSegment { count: usize },
    /// A `__LINKEDIT` segment command too short to hold
    /// its file range.
    ShortLinkeditSegment { command_offset: usize, cmdsize: u32 },
    /// `fileoff + filesize` of `__LINKEDIT` overflows.
    LinkeditRangeOverflow { fileoff: u64, filesize: u64 },
    /// The `__LINKEDIT` file range runs past the file.
    LinkeditPastEnd { fileoff: u64, filesize: u64, file_len: usize },
    /// The atom region is empty.
    EmptyRegion,
    /// `offset + size` of the region overflows u32.
    RegionOverflow { offset: u32, size: u32 },
    /// The region runs past the end of the file.
    RegionPastEnd { offset: u32, size: u32, file_len: usize },
    /// The region intersects the 32-byte Mach-O header.
    RegionOverlapsHeader,
    /// The region intersects the load commands.
    RegionOverlapsLoadCommands,
    /// The region is not wholly inside `__LINKEDIT`.
    RegionOutsideLinkedit { offset: u32, size: u32 },
    /// A non-empty region but no `__LINKEDIT` segment to
    /// bound it.
    MissingLinkeditSegment,
    /// The payload is shorter than the 16-byte header.
    PayloadTooShort { size: u32 },
    /// The payload version is not one this round reads;
    /// entries are not parsed.
    UnsupportedVersion { version: u32 },
    /// `entry_size` is under the 16-byte entry; entries
    /// are not parsed.
    InvalidEntrySize { entry_size: u32 },
    /// `entry_size` differs from 16; entries are read
    /// with that stride.
    EntrySizeMismatch { entry_size: u32 },
    /// The header's reserved field is nonzero.
    NonzeroReserved { reserved: u32 },
    /// `16 + count * entry_size` overflows.
    CountOverflow { count: u32, entry_size: u32 },
    /// The payload ends before the declared entries do;
    /// the whole entries that fit are still parsed.
    PayloadTruncated { declared_bytes: u64, actual_bytes: usize },
    /// Bytes follow the last declared entry.
    TrailingBytes { extra: usize },
    /// An atom with size zero.
    ZeroSizeAtom { index: usize, offset: u64 },
    /// `offset + size` of an atom overflows u64.
    AtomRangeOverflow { index: usize, offset: u64, size: u64 },
    /// An atom range is not wholly inside `__LINKEDIT`.
    AtomOutsideLinkedit { index: usize, offset: u64, size: u64 },
    /// An atom range runs past the end of the file.
    AtomPastEnd { index: usize, offset: u64, size: u64, file_len: usize },
    /// Flag bits outside the known mask.
    UnknownAtomFlags { index: usize, flags: u32, unknown_bits: u32 },
    /// Two adjacent entries (in table order) whose
    /// offsets decrease.
    AtomsOutOfOrder { first_index: usize, second_index: usize },
    /// Two atoms with the same offset and size.
    DuplicateAtom { first_index: usize, second_index: usize, offset: u64 },
    /// Two atoms with the same offset but different
    /// sizes.
    DuplicateAtomOffset { first_index: usize, second_index: usize, offset: u64 },
    /// Two atom ranges intersect (and are not an exact
    /// duplicate).
    OverlappingAtoms { first_index: usize, second_index: usize },
}

/// The outcome of auditing one image's `LC_ATOM_INFO`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtomReport10 {
    pub present: bool,
    pub command_offset: Option<usize>,
    pub region: Option<LinkeditRegion10>,
    pub linkedit: Option<LinkeditBounds10>,
    pub version: Option<u32>,
    pub atoms: Vec<AtomEntry10>,
    pub issues: Vec<AtomIssue10>,
    /// Sum of atom sizes over atoms whose range does not
    /// overflow.
    pub total_atom_bytes: u64,
    /// Bytes covered by the union of the non-overflowing
    /// atom ranges (overlaps counted once).
    pub covered_bytes: u64,
    /// Table offsets strictly increase across adjacent
    /// entries.
    pub sorted: bool,
}

impl AtomReport10 {
    pub fn is_clean10(&self) -> bool {
        self.issues.is_empty()
    }

    pub fn atom_count10(&self) -> usize {
        self.atoms.len()
    }

    /// The first atom (table order) containing `offset`.
    pub fn atom_at10(&self, offset: u64) -> Option<&AtomEntry10> {
        self.atoms.iter().find(|a| a.contains10(offset))
    }

    /// Every atom intersecting `[start, end)`, in table
    /// order.
    pub fn atoms_in_range10(&self, start: u64, end: u64) -> Vec<&AtomEntry10> {
        self.atoms
            .iter()
            .filter(|a| match a.range10() {
                Some((lo, hi)) => a.size > 0 && lo < end && start < hi,
                None => false,
            })
            .collect()
    }

    /// Gaps between successive atoms in offset order:
    /// `(gap_start, gap_end)` pairs no atom covers,
    /// between the first atom's start and the last
    /// atom's end.
    pub fn gaps10(&self) -> Vec<(u64, u64)> {
        let mut ranges: Vec<(u64, u64)> = self
            .atoms
            .iter()
            .filter(|a| a.size > 0)
            .filter_map(|a| a.range10())
            .collect();
        ranges.sort_unstable();
        let mut gaps = Vec::new();
        let mut covered_end: Option<u64> = None;
        for (lo, hi) in ranges {
            if let Some(end) = covered_end {
                if lo > end {
                    gaps.push((end, lo));
                }
            }
            covered_end = Some(covered_end.map_or(hi, |end| end.max(hi)));
        }
        gaps
    }

    pub fn live_atom_count10(&self) -> usize {
        self.atoms.iter().filter(|a| a.is_live10()).count()
    }
}

/// Validate atom entries on their own: sorted order,
/// duplicates, overlaps, zero sizes, range overflow,
/// unknown flags, and containment in `linkedit` (when
/// given) and in a file of `file_len` bytes (when
/// given). This is the pure core `parse_atom_info10`
/// runs over the entries it reads.
pub fn validate_atoms10(
    atoms: &[AtomEntry10],
    linkedit: Option<LinkeditBounds10>,
    file_len: Option<usize>,
) -> Vec<AtomIssue10> {
    let mut issues = Vec::new();
    for atom in atoms {
        if atom.size == 0 {
            issues.push(AtomIssue10::ZeroSizeAtom {
                index: atom.index,
                offset: atom.offset,
            });
        }
        let unknown_bits = atom.flags & !ATOM_KNOWN_FLAGS10;
        if unknown_bits != 0 {
            issues.push(AtomIssue10::UnknownAtomFlags {
                index: atom.index,
                flags: atom.flags,
                unknown_bits,
            });
        }
        match atom.end10() {
            None => issues.push(AtomIssue10::AtomRangeOverflow {
                index: atom.index,
                offset: atom.offset,
                size: atom.size,
            }),
            Some(end) => {
                if let Some(bounds) = linkedit {
                    if !bounds.contains_range10(atom.offset, atom.size) {
                        issues.push(AtomIssue10::AtomOutsideLinkedit {
                            index: atom.index,
                            offset: atom.offset,
                            size: atom.size,
                        });
                    }
                }
                if let Some(len) = file_len {
                    if end > len as u64 {
                        issues.push(AtomIssue10::AtomPastEnd {
                            index: atom.index,
                            offset: atom.offset,
                            size: atom.size,
                            file_len: len,
                        });
                    }
                }
            }
        }
    }

    // Sortedness is judged in table order.
    for pair in atoms.windows(2) {
        if pair[1].offset < pair[0].offset {
            issues.push(AtomIssue10::AtomsOutOfOrder {
                first_index: pair[0].index,
                second_index: pair[1].index,
            });
        }
    }

    // Duplicates and overlaps are judged in offset
    // order, where adjacent ranges decide both.
    let mut by_offset: Vec<&AtomEntry10> = atoms.iter().collect();
    by_offset.sort_by(|a, b| {
        a.offset
            .cmp(&b.offset)
            .then_with(|| a.size.cmp(&b.size))
            .then_with(|| a.index.cmp(&b.index))
    });
    for pair in by_offset.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if a.offset == b.offset && a.size == b.size {
            issues.push(AtomIssue10::DuplicateAtom {
                first_index: a.index,
                second_index: b.index,
                offset: a.offset,
            });
            continue;
        }
        if a.offset == b.offset {
            issues.push(AtomIssue10::DuplicateAtomOffset {
                first_index: a.index,
                second_index: b.index,
                offset: a.offset,
            });
            continue;
        }
        if a.overlaps10(b) {
            issues.push(AtomIssue10::OverlappingAtoms {
                first_index: a.index,
                second_index: b.index,
            });
        }
    }
    issues
}

fn atom_region_issues10(
    region: LinkeditRegion10,
    linkedit: Option<LinkeditBounds10>,
    file_len: usize,
    commands_end: u64,
    issues: &mut Vec<AtomIssue10>,
) {
    if region.size == 0 {
        issues.push(AtomIssue10::EmptyRegion);
        return;
    }
    if region.offset.checked_add(region.size).is_none() {
        issues.push(AtomIssue10::RegionOverflow {
            offset: region.offset,
            size: region.size,
        });
        return;
    }
    let (lo, hi) = region.range10();
    if hi > file_len as u64 {
        issues.push(AtomIssue10::RegionPastEnd {
            offset: region.offset,
            size: region.size,
            file_len,
        });
    }
    if lo < MACH_HEADER_SIZE10 {
        issues.push(AtomIssue10::RegionOverlapsHeader);
    }
    if lo < commands_end && hi > MACH_HEADER_SIZE10 {
        issues.push(AtomIssue10::RegionOverlapsLoadCommands);
    }
    match linkedit {
        Some(bounds) => {
            if !bounds.contains_range10(lo, u64::from(region.size)) {
                issues.push(AtomIssue10::RegionOutsideLinkedit {
                    offset: region.offset,
                    size: region.size,
                });
            }
        }
        None => issues.push(AtomIssue10::MissingLinkeditSegment),
    }
}

/// Audit the `LC_ATOM_INFO` table of `data`. Defects are
/// collected as issues and parsing continues where the
/// command still carries its fields; the only error is a
/// load-command walk that cannot run.
pub fn parse_atom_info10(data: &[u8]) -> Result<AtomReport10, LoaderError> {
    let views = load_commands(data)
        .map_err(|e| meta_err10(format!("load commands do not walk: {e}")))?;
    let (offsets, commands_end) = command_layout10(&views);
    let (linkedit, linkedit_problems) = scan_linkedit10(&views, &offsets, data.len());
    let mut issues: Vec<AtomIssue10> = Vec::new();
    for problem in linkedit_problems {
        issues.push(match problem {
            LinkeditProblem10::Duplicate { count } => {
                AtomIssue10::DuplicateLinkeditSegment { count }
            }
            LinkeditProblem10::ShortSegment {
                command_offset,
                cmdsize,
            } => AtomIssue10::ShortLinkeditSegment {
                command_offset,
                cmdsize,
            },
            LinkeditProblem10::SegmentPastEnd {
                fileoff,
                filesize,
                file_len,
            } => AtomIssue10::LinkeditPastEnd {
                fileoff,
                filesize,
                file_len,
            },
            LinkeditProblem10::SegmentRangeOverflow { fileoff, filesize } => {
                AtomIssue10::LinkeditRangeOverflow { fileoff, filesize }
            }
        });
    }

    let cmds = commands_of_kind10(&views, LC_ATOM_INFO10);
    if cmds.len() > 1 {
        issues.push(AtomIssue10::DuplicateAtomInfoCommand { count: cmds.len() });
    }
    let mut report = AtomReport10 {
        present: !cmds.is_empty(),
        command_offset: None,
        region: None,
        linkedit,
        version: None,
        atoms: Vec::new(),
        issues,
        total_atom_bytes: 0,
        covered_bytes: 0,
        sorted: true,
    };
    let Some(&first) = cmds.first() else {
        return Ok(report);
    };
    let view = &views[first];
    report.command_offset = Some(offsets[first]);
    if view.cmdsize < LINKEDIT_DATA_COMMAND_SIZE10 {
        report.issues.push(AtomIssue10::ShortCommand {
            command_offset: offsets[first],
            cmdsize: view.cmdsize,
        });
        return Ok(report);
    }
    if view.cmdsize > LINKEDIT_DATA_COMMAND_SIZE10 {
        report.issues.push(AtomIssue10::OversizedCommand {
            command_offset: offsets[first],
            cmdsize: view.cmdsize,
        });
    }
    let region = read_region10(view);
    report.region = Some(region);
    atom_region_issues10(region, linkedit, data.len(), commands_end, &mut report.issues);
    let Some(payload) = region.bytes10(data) else {
        return Ok(report);
    };
    if payload.len() < ATOM_HEADER_SIZE10 {
        if region.size > 0 {
            report.issues.push(AtomIssue10::PayloadTooShort { size: region.size });
        }
        return Ok(report);
    }
    let version = read_u32_10(payload, 0);
    let count = read_u32_10(payload, 4);
    let entry_size = read_u32_10(payload, 8);
    let reserved = read_u32_10(payload, 12);
    report.version = Some(version);
    if version != ATOM_INFO_VERSION10 {
        report.issues.push(AtomIssue10::UnsupportedVersion { version });
        return Ok(report);
    }
    if reserved != 0 {
        report.issues.push(AtomIssue10::NonzeroReserved { reserved });
    }
    if entry_size < ATOM_ENTRY_SIZE10 {
        report.issues.push(AtomIssue10::InvalidEntrySize { entry_size });
        return Ok(report);
    }
    if entry_size != ATOM_ENTRY_SIZE10 {
        report.issues.push(AtomIssue10::EntrySizeMismatch { entry_size });
    }
    let stride = entry_size as usize;
    let declared = (count as u64)
        .checked_mul(u64::from(entry_size))
        .and_then(|bytes| bytes.checked_add(ATOM_HEADER_SIZE10 as u64));
    let parse_count = match declared {
        None => {
            report.issues.push(AtomIssue10::CountOverflow { count, entry_size });
            0
        }
        Some(total) => {
            if total > payload.len() as u64 {
                report.issues.push(AtomIssue10::PayloadTruncated {
                    declared_bytes: total,
                    actual_bytes: payload.len(),
                });
                (payload.len() - ATOM_HEADER_SIZE10) / stride
            } else {
                if (total as usize) < payload.len() {
                    report.issues.push(AtomIssue10::TrailingBytes {
                        extra: payload.len() - total as usize,
                    });
                }
                count as usize
            }
        }
    };
    for index in 0..parse_count {
        let at = ATOM_HEADER_SIZE10 + index * stride;
        report.atoms.push(AtomEntry10 {
            index,
            offset: read_u64_10(payload, at),
            size: u64::from(read_u32_10(payload, at + 8)),
            flags: read_u32_10(payload, at + 12),
        });
    }
    report
        .issues
        .extend(validate_atoms10(&report.atoms, linkedit, Some(data.len())));
    report.sorted = report
        .atoms
        .windows(2)
        .all(|pair| pair[1].offset > pair[0].offset);
    report.total_atom_bytes = report
        .atoms
        .iter()
        .filter(|a| a.end10().is_some())
        .fold(0u64, |acc, a| acc.saturating_add(a.size));
    let mut ranges: Vec<(u64, u64)> = report
        .atoms
        .iter()
        .filter(|a| a.size > 0)
        .filter_map(|a| a.range10())
        .collect();
    ranges.sort_unstable();
    let mut covered = 0u64;
    let mut covered_end: Option<u64> = None;
    for (lo, hi) in ranges {
        match covered_end {
            Some(end) if lo <= end => {
                if hi > end {
                    covered = covered.saturating_add(hi - end);
                    covered_end = Some(hi);
                }
            }
            _ => {
                covered = covered.saturating_add(hi - lo);
                covered_end = Some(hi);
            }
        }
    }
    report.covered_bytes = covered;
    Ok(report)
}

// ---------------------------------------------------------------------
// LC_FUNCTION_VARIANTS
// ---------------------------------------------------------------------

/// One feature-gated implementation of a function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VariantEntry10 {
    pub index: usize,
    pub impl_offset: u64,
    pub required_features: u64,
    pub priority: u32,
    pub flags: u32,
}

impl VariantEntry10 {
    pub fn new10(
        index: usize,
        impl_offset: u64,
        required_features: u64,
        priority: u32,
        flags: u32,
    ) -> Self {
        Self {
            index,
            impl_offset,
            required_features,
            priority,
            flags,
        }
    }

    pub fn is_default10(&self) -> bool {
        self.flags & VARIANT_FLAG_DEFAULT10 != 0
    }

    /// How many features this variant requires; more is
    /// more specific to the host.
    pub fn specificity10(&self) -> u32 {
        self.required_features.count_ones()
    }

    /// Required bits this round does not name. A variant
    /// carrying any is never eligible: the host cannot
    /// be shown to support a feature nobody named.
    pub fn unknown_features10(&self) -> u64 {
        self.required_features & !KNOWN_FEATURES10
    }

    /// True when `host` may run this variant: every
    /// required feature is named and present.
    pub fn is_eligible10(&self, host: HostFeatures10) -> bool {
        self.unknown_features10() == 0 && host.supports10(self.required_features)
    }

    /// The feature bits `host` lacks for this variant,
    /// unnamed required bits included.
    pub fn missing10(&self, host: HostFeatures10) -> u64 {
        host.missing10(self.required_features) | self.unknown_features10()
    }
}

/// Every variant of one function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantGroup10 {
    pub index: usize,
    pub function_offset: u64,
    pub variants: Vec<VariantEntry10>,
}

impl VariantGroup10 {
    pub fn new10(index: usize, function_offset: u64, variants: Vec<VariantEntry10>) -> Self {
        Self {
            index,
            function_offset,
            variants,
        }
    }

    /// The variant flagged default, when exactly one is.
    pub fn flagged_default10(&self) -> Option<&VariantEntry10> {
        let mut defaults = self.variants.iter().filter(|v| v.is_default10());
        match (defaults.next(), defaults.next()) {
            (Some(only), None) => Some(only),
            _ => None,
        }
    }

    /// Variants requiring nothing: the unconditional
    /// fallbacks.
    pub fn unconditional10(&self) -> Vec<&VariantEntry10> {
        self.variants
            .iter()
            .filter(|v| v.required_features == 0)
            .collect()
    }
}

/// One problem found in an `LC_FUNCTION_VARIANTS` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FunctionVariantsIssue10 {
    /// More than one `LC_FUNCTION_VARIANTS`; the first
    /// wins.
    DuplicateFunctionVariantsCommand { count: usize },
    /// The command is under 16 bytes and cannot hold its
    /// region.
    ShortCommand { command_offset: usize, cmdsize: u32 },
    /// The command is over 16 bytes; its region is still
    /// read.
    OversizedCommand { command_offset: usize, cmdsize: u32 },
    /// More than one `__LINKEDIT` segment; the first
    /// wins.
    DuplicateLinkeditSegment { count: usize },
    /// A `__LINKEDIT` segment command too short to hold
    /// its file range.
    ShortLinkeditSegment { command_offset: usize, cmdsize: u32 },
    /// `fileoff + filesize` of `__LINKEDIT` overflows.
    LinkeditRangeOverflow { fileoff: u64, filesize: u64 },
    /// The `__LINKEDIT` file range runs past the file.
    LinkeditPastEnd { fileoff: u64, filesize: u64, file_len: usize },
    /// The variant region is empty.
    EmptyRegion,
    /// `offset + size` of the region overflows u32.
    RegionOverflow { offset: u32, size: u32 },
    /// The region runs past the end of the file.
    RegionPastEnd { offset: u32, size: u32, file_len: usize },
    /// The region intersects the 32-byte Mach-O header.
    RegionOverlapsHeader,
    /// The region intersects the load commands.
    RegionOverlapsLoadCommands,
    /// The region is not wholly inside `__LINKEDIT`.
    RegionOutsideLinkedit { offset: u32, size: u32 },
    /// A non-empty region but no `__LINKEDIT` segment to
    /// bound it.
    MissingLinkeditSegment,
    /// The payload is shorter than the 16-byte header.
    PayloadTooShort { size: u32 },
    /// The payload version is not one this round reads;
    /// groups are not parsed.
    UnsupportedVersion { version: u32 },
    /// `entry_size` is under the 24-byte entry; groups
    /// are not parsed.
    InvalidEntrySize { entry_size: u32 },
    /// `entry_size` differs from 24; entries are read
    /// with that stride.
    EntrySizeMismatch { entry_size: u32 },
    /// The header's reserved field is nonzero.
    NonzeroReserved { reserved: u32 },
    /// A group header's reserved field is nonzero.
    NonzeroGroupReserved { group_index: usize, reserved: u32 },
    /// The payload ends inside a group header; parsing
    /// stops there.
    GroupHeaderTruncated { group_index: usize, offset: usize },
    /// A group declares more variants than the payload
    /// holds; the whole entries that fit are parsed and
    /// parsing stops there.
    VariantsTruncated {
        group_index: usize,
        declared: u32,
        available: usize,
    },
    /// Bytes follow the last declared group.
    TrailingBytes { extra: usize },
    /// A group with no variants.
    EmptyVariantGroup { group_index: usize, function_offset: u64 },
    /// A group whose function offset is zero.
    ZeroFunctionOffset { group_index: usize },
    /// Two groups for the same function offset.
    DuplicateFunctionOffset {
        first_index: usize,
        second_index: usize,
        function_offset: u64,
    },
    /// Adjacent groups (in table order) whose function
    /// offsets decrease.
    GroupsOutOfOrder { first_index: usize, second_index: usize },
    /// A variant whose implementation offset is zero.
    ZeroImplOffset { group_index: usize, variant_index: usize },
    /// Two variants of one group with the same
    /// implementation offset.
    DuplicateImplOffset {
        group_index: usize,
        first_index: usize,
        second_index: usize,
        impl_offset: u64,
    },
    /// Required feature bits outside the known mask.
    UnknownFeatureBits {
        group_index: usize,
        variant_index: usize,
        unknown_bits: u64,
    },
    /// Flag bits outside the known mask.
    UnknownVariantFlags {
        group_index: usize,
        variant_index: usize,
        flags: u32,
        unknown_bits: u32,
    },
    /// More than one variant flagged default in a group.
    MultipleDefaultVariants { group_index: usize, count: usize },
    /// A variant flagged default that still requires
    /// features, so it cannot serve as the fallback.
    DefaultVariantRequiresFeatures {
        group_index: usize,
        variant_index: usize,
        required_features: u64,
    },
}

/// The outcome of auditing one image's
/// `LC_FUNCTION_VARIANTS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionVariantsReport10 {
    pub present: bool,
    pub command_offset: Option<usize>,
    pub region: Option<LinkeditRegion10>,
    pub linkedit: Option<LinkeditBounds10>,
    pub version: Option<u32>,
    pub groups: Vec<VariantGroup10>,
    pub issues: Vec<FunctionVariantsIssue10>,
    pub total_variants: usize,
}

impl FunctionVariantsReport10 {
    pub fn is_clean10(&self) -> bool {
        self.issues.is_empty()
    }

    pub fn group_count10(&self) -> usize {
        self.groups.len()
    }

    pub fn group10(&self, function_offset: u64) -> Option<&VariantGroup10> {
        self.groups
            .iter()
            .find(|g| g.function_offset == function_offset)
    }

    pub fn function_offsets10(&self) -> Vec<u64> {
        self.groups.iter().map(|g| g.function_offset).collect()
    }
}

/// Validate variant groups on their own: group order,
/// duplicate functions, empty groups, duplicate
/// implementations, unknown feature and flag bits, and
/// default-variant shape. This is the pure core
/// `parse_function_variants10` runs over the groups it
/// reads.
pub fn validate_variant_groups10(groups: &[VariantGroup10]) -> Vec<FunctionVariantsIssue10> {
    let mut issues = Vec::new();
    for pair in groups.windows(2) {
        if pair[1].function_offset < pair[0].function_offset {
            issues.push(FunctionVariantsIssue10::GroupsOutOfOrder {
                first_index: pair[0].index,
                second_index: pair[1].index,
            });
        }
    }
    for i in 0..groups.len() {
        for j in (i + 1)..groups.len() {
            if groups[i].function_offset == groups[j].function_offset {
                issues.push(FunctionVariantsIssue10::DuplicateFunctionOffset {
                    first_index: groups[i].index,
                    second_index: groups[j].index,
                    function_offset: groups[i].function_offset,
                });
            }
        }
    }
    for group in groups {
        if group.function_offset == 0 {
            issues.push(FunctionVariantsIssue10::ZeroFunctionOffset {
                group_index: group.index,
            });
        }
        if group.variants.is_empty() {
            issues.push(FunctionVariantsIssue10::EmptyVariantGroup {
                group_index: group.index,
                function_offset: group.function_offset,
            });
        }
        let defaults: Vec<&VariantEntry10> =
            group.variants.iter().filter(|v| v.is_default10()).collect();
        if defaults.len() > 1 {
            issues.push(FunctionVariantsIssue10::MultipleDefaultVariants {
                group_index: group.index,
                count: defaults.len(),
            });
        }
        for variant in &group.variants {
            if variant.impl_offset == 0 {
                issues.push(FunctionVariantsIssue10::ZeroImplOffset {
                    group_index: group.index,
                    variant_index: variant.index,
                });
            }
            let unknown_features = variant.unknown_features10();
            if unknown_features != 0 {
                issues.push(FunctionVariantsIssue10::UnknownFeatureBits {
                    group_index: group.index,
                    variant_index: variant.index,
                    unknown_bits: unknown_features,
                });
            }
            let unknown_flags = variant.flags & !VARIANT_KNOWN_FLAGS10;
            if unknown_flags != 0 {
                issues.push(FunctionVariantsIssue10::UnknownVariantFlags {
                    group_index: group.index,
                    variant_index: variant.index,
                    flags: variant.flags,
                    unknown_bits: unknown_flags,
                });
            }
            if variant.is_default10() && variant.required_features != 0 {
                issues.push(
                    FunctionVariantsIssue10::DefaultVariantRequiresFeatures {
                        group_index: group.index,
                        variant_index: variant.index,
                        required_features: variant.required_features,
                    },
                );
            }
        }
        for i in 0..group.variants.len() {
            for j in (i + 1)..group.variants.len() {
                if group.variants[i].impl_offset == group.variants[j].impl_offset {
                    issues.push(FunctionVariantsIssue10::DuplicateImplOffset {
                        group_index: group.index,
                        first_index: group.variants[i].index,
                        second_index: group.variants[j].index,
                        impl_offset: group.variants[i].impl_offset,
                    });
                }
            }
        }
    }
    issues
}

fn variant_region_issues10(
    region: LinkeditRegion10,
    linkedit: Option<LinkeditBounds10>,
    file_len: usize,
    commands_end: u64,
    issues: &mut Vec<FunctionVariantsIssue10>,
) {
    if region.size == 0 {
        issues.push(FunctionVariantsIssue10::EmptyRegion);
        return;
    }
    if region.offset.checked_add(region.size).is_none() {
        issues.push(FunctionVariantsIssue10::RegionOverflow {
            offset: region.offset,
            size: region.size,
        });
        return;
    }
    let (lo, hi) = region.range10();
    if hi > file_len as u64 {
        issues.push(FunctionVariantsIssue10::RegionPastEnd {
            offset: region.offset,
            size: region.size,
            file_len,
        });
    }
    if lo < MACH_HEADER_SIZE10 {
        issues.push(FunctionVariantsIssue10::RegionOverlapsHeader);
    }
    if lo < commands_end && hi > MACH_HEADER_SIZE10 {
        issues.push(FunctionVariantsIssue10::RegionOverlapsLoadCommands);
    }
    match linkedit {
        Some(bounds) => {
            if !bounds.contains_range10(lo, u64::from(region.size)) {
                issues.push(FunctionVariantsIssue10::RegionOutsideLinkedit {
                    offset: region.offset,
                    size: region.size,
                });
            }
        }
        None => issues.push(FunctionVariantsIssue10::MissingLinkeditSegment),
    }
}

/// Audit the `LC_FUNCTION_VARIANTS` table of `data`.
/// Defects are collected as issues and parsing continues
/// where the bytes still allow it; the only error is a
/// load-command walk that cannot run.
pub fn parse_function_variants10(
    data: &[u8],
) -> Result<FunctionVariantsReport10, LoaderError> {
    let views = load_commands(data)
        .map_err(|e| meta_err10(format!("load commands do not walk: {e}")))?;
    let (offsets, commands_end) = command_layout10(&views);
    let (linkedit, linkedit_problems) = scan_linkedit10(&views, &offsets, data.len());
    let mut issues: Vec<FunctionVariantsIssue10> = Vec::new();
    for problem in linkedit_problems {
        issues.push(match problem {
            LinkeditProblem10::Duplicate { count } => {
                FunctionVariantsIssue10::DuplicateLinkeditSegment { count }
            }
            LinkeditProblem10::ShortSegment {
                command_offset,
                cmdsize,
            } => FunctionVariantsIssue10::ShortLinkeditSegment {
                command_offset,
                cmdsize,
            },
            LinkeditProblem10::SegmentPastEnd {
                fileoff,
                filesize,
                file_len,
            } => FunctionVariantsIssue10::LinkeditPastEnd {
                fileoff,
                filesize,
                file_len,
            },
            LinkeditProblem10::SegmentRangeOverflow { fileoff, filesize } => {
                FunctionVariantsIssue10::LinkeditRangeOverflow { fileoff, filesize }
            }
        });
    }

    let cmds = commands_of_kind10(&views, LC_FUNCTION_VARIANTS10);
    if cmds.len() > 1 {
        issues.push(FunctionVariantsIssue10::DuplicateFunctionVariantsCommand {
            count: cmds.len(),
        });
    }
    let mut report = FunctionVariantsReport10 {
        present: !cmds.is_empty(),
        command_offset: None,
        region: None,
        linkedit,
        version: None,
        groups: Vec::new(),
        issues,
        total_variants: 0,
    };
    let Some(&first) = cmds.first() else {
        return Ok(report);
    };
    let view = &views[first];
    report.command_offset = Some(offsets[first]);
    if view.cmdsize < LINKEDIT_DATA_COMMAND_SIZE10 {
        report.issues.push(FunctionVariantsIssue10::ShortCommand {
            command_offset: offsets[first],
            cmdsize: view.cmdsize,
        });
        return Ok(report);
    }
    if view.cmdsize > LINKEDIT_DATA_COMMAND_SIZE10 {
        report.issues.push(FunctionVariantsIssue10::OversizedCommand {
            command_offset: offsets[first],
            cmdsize: view.cmdsize,
        });
    }
    let region = read_region10(view);
    report.region = Some(region);
    variant_region_issues10(
        region,
        linkedit,
        data.len(),
        commands_end,
        &mut report.issues,
    );
    let Some(payload) = region.bytes10(data) else {
        return Ok(report);
    };
    if payload.len() < FUNCTION_VARIANTS_HEADER_SIZE10 {
        if region.size > 0 {
            report
                .issues
                .push(FunctionVariantsIssue10::PayloadTooShort { size: region.size });
        }
        return Ok(report);
    }
    let version = read_u32_10(payload, 0);
    let group_count = read_u32_10(payload, 4);
    let entry_size = read_u32_10(payload, 8);
    let reserved = read_u32_10(payload, 12);
    report.version = Some(version);
    if version != FUNCTION_VARIANTS_VERSION10 {
        report
            .issues
            .push(FunctionVariantsIssue10::UnsupportedVersion { version });
        return Ok(report);
    }
    if reserved != 0 {
        report
            .issues
            .push(FunctionVariantsIssue10::NonzeroReserved { reserved });
    }
    if entry_size < VARIANT_ENTRY_SIZE10 {
        report
            .issues
            .push(FunctionVariantsIssue10::InvalidEntrySize { entry_size });
        return Ok(report);
    }
    if entry_size != VARIANT_ENTRY_SIZE10 {
        report
            .issues
            .push(FunctionVariantsIssue10::EntrySizeMismatch { entry_size });
    }
    let stride = entry_size as usize;
    let mut cursor = FUNCTION_VARIANTS_HEADER_SIZE10;
    let mut stopped_early = false;
    for group_index in 0..group_count as usize {
        if cursor + VARIANT_GROUP_HEADER_SIZE10 > payload.len() {
            report.issues.push(FunctionVariantsIssue10::GroupHeaderTruncated {
                group_index,
                offset: cursor,
            });
            stopped_early = true;
            break;
        }
        let function_offset = read_u64_10(payload, cursor);
        let variant_count = read_u32_10(payload, cursor + 8);
        let group_reserved = read_u32_10(payload, cursor + 12);
        cursor += VARIANT_GROUP_HEADER_SIZE10;
        if group_reserved != 0 {
            report.issues.push(FunctionVariantsIssue10::NonzeroGroupReserved {
                group_index,
                reserved: group_reserved,
            });
        }
        let available = (payload.len() - cursor) / stride;
        let take = if (variant_count as usize) > available {
            report.issues.push(FunctionVariantsIssue10::VariantsTruncated {
                group_index,
                declared: variant_count,
                available,
            });
            stopped_early = true;
            available
        } else {
            variant_count as usize
        };
        let mut variants = Vec::with_capacity(take);
        for variant_index in 0..take {
            let at = cursor + variant_index * stride;
            variants.push(VariantEntry10 {
                index: variant_index,
                impl_offset: read_u64_10(payload, at),
                required_features: read_u64_10(payload, at + 8),
                priority: read_u32_10(payload, at + 16),
                flags: read_u32_10(payload, at + 20),
            });
        }
        cursor += take * stride;
        report.groups.push(VariantGroup10 {
            index: group_index,
            function_offset,
            variants,
        });
        if stopped_early {
            break;
        }
    }
    if !stopped_early && cursor < payload.len() {
        report.issues.push(FunctionVariantsIssue10::TrailingBytes {
            extra: payload.len() - cursor,
        });
    }
    report.total_variants = report.groups.iter().map(|g| g.variants.len()).sum();
    let group_issues = validate_variant_groups10(&report.groups);
    report.issues.extend(group_issues);
    Ok(report)
}

// ---------------------------------------------------------------------
// Variant selection
// ---------------------------------------------------------------------

/// The variant a host should run for one function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectedVariant10 {
    pub function_offset: u64,
    pub variant_index: usize,
    pub impl_offset: u64,
    pub required_features: u64,
    pub priority: u32,
    pub specificity: u32,
    pub host_features: u64,
}

/// Why no variant could be selected. Every refusal is
/// named; `NoCompatibleVariant` carries, per variant,
/// the feature bits the host is missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VariantRefusal10 {
    /// The report has no group for this function.
    UnknownFunction { function_offset: u64 },
    /// The group exists but declares no variants.
    EmptyGroup { function_offset: u64 },
    /// Variants exist but none is eligible on this host.
    NoCompatibleVariant {
        function_offset: u64,
        host_features: u64,
        /// `(variant_index, missing_bits)` per variant,
        /// in table order.
        missing_by_variant: Vec<(usize, u64)>,
    },
}

impl fmt::Display for VariantRefusal10 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownFunction { function_offset } => {
                write!(f, "no function variants for function at 0x{function_offset:x}")
            }
            Self::EmptyGroup { function_offset } => {
                write!(f, "function at 0x{function_offset:x} declares no variants")
            }
            Self::NoCompatibleVariant {
                function_offset,
                missing_by_variant,
                ..
            } => {
                let missing: Vec<String> = missing_by_variant
                    .iter()
                    .map(|(index, bits)| {
                        format!("variant {index} needs {}", describe_features10(*bits).join(", "))
                    })
                    .collect();
                write!(
                    f,
                    "no compatible variant for function at 0x{function_offset:x}: {}",
                    missing.join("; ")
                )
            }
        }
    }
}

impl std::error::Error for VariantRefusal10 {}

/// Pick the variant of `group` a `host` should run.
///
/// A variant is eligible when every feature it requires
/// is named by this round and present on the host.
/// Among eligible variants the order is deterministic:
/// highest priority first, then most specific (most
/// required features), then lowest implementation
/// offset, then lowest table index.
pub fn select_variant10(
    group: &VariantGroup10,
    host: HostFeatures10,
) -> Result<SelectedVariant10, VariantRefusal10> {
    if group.variants.is_empty() {
        return Err(VariantRefusal10::EmptyGroup {
            function_offset: group.function_offset,
        });
    }
    let mut best: Option<&VariantEntry10> = None;
    for variant in &group.variants {
        if !variant.is_eligible10(host) {
            continue;
        }
        best = Some(match best {
            None => variant,
            Some(current) => {
                let better = variant.priority > current.priority
                    || (variant.priority == current.priority
                        && variant.specificity10() > current.specificity10())
                    || (variant.priority == current.priority
                        && variant.specificity10() == current.specificity10()
                        && variant.impl_offset < current.impl_offset)
                    || (variant.priority == current.priority
                        && variant.specificity10() == current.specificity10()
                        && variant.impl_offset == current.impl_offset
                        && variant.index < current.index);
                if better {
                    variant
                } else {
                    current
                }
            }
        });
    }
    match best {
        Some(variant) => Ok(SelectedVariant10 {
            function_offset: group.function_offset,
            variant_index: variant.index,
            impl_offset: variant.impl_offset,
            required_features: variant.required_features,
            priority: variant.priority,
            specificity: variant.specificity10(),
            host_features: host.features,
        }),
        None => Err(VariantRefusal10::NoCompatibleVariant {
            function_offset: group.function_offset,
            host_features: host.features,
            missing_by_variant: group
                .variants
                .iter()
                .map(|v| (v.index, v.missing10(host)))
                .collect(),
        }),
    }
}

/// Pick the variant for one function of a parsed report.
pub fn select_for_function10(
    report: &FunctionVariantsReport10,
    function_offset: u64,
    host: HostFeatures10,
) -> Result<SelectedVariant10, VariantRefusal10> {
    let group = report
        .group10(function_offset)
        .ok_or(VariantRefusal10::UnknownFunction { function_offset })?;
    select_variant10(group, host)
}

/// The outcome of selecting for every group of a report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantSelectionReport10 {
    pub host_features: u64,
    pub selections: Vec<SelectedVariant10>,
    pub refusals: Vec<VariantRefusal10>,
}

impl VariantSelectionReport10 {
    /// True when every group produced a selection.
    pub fn is_complete10(&self) -> bool {
        self.refusals.is_empty()
    }

    pub fn selection10(&self, function_offset: u64) -> Option<&SelectedVariant10> {
        self.selections
            .iter()
            .find(|s| s.function_offset == function_offset)
    }

    pub fn refusal10(&self, function_offset: u64) -> Option<&VariantRefusal10> {
        self.refusals.iter().find(|r| match r {
            VariantRefusal10::UnknownFunction { function_offset: at }
            | VariantRefusal10::EmptyGroup { function_offset: at }
            | VariantRefusal10::NoCompatibleVariant {
                function_offset: at, ..
            } => *at == function_offset,
        })
    }
}

/// Select a variant for every group of `report`, in
/// table order, collecting refusals instead of stopping
/// at the first.
pub fn select_all_variants10(
    report: &FunctionVariantsReport10,
    host: HostFeatures10,
) -> VariantSelectionReport10 {
    let mut selections = Vec::new();
    let mut refusals = Vec::new();
    for group in &report.groups {
        match select_variant10(group, host) {
            Ok(selected) => selections.push(selected),
            Err(refusal) => refusals.push(refusal),
        }
    }
    VariantSelectionReport10 {
        host_features: host.features,
        selections,
        refusals,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push32(out: &mut Vec<u8>, v: u32) {
        out.extend_from_slice(&v.to_le_bytes());
    }

    fn push64(out: &mut Vec<u8>, v: u64) {
        out.extend_from_slice(&v.to_le_bytes());
    }

    fn header10(ncmds: u32, sizeofcmds: u32) -> Vec<u8> {
        let mut out = Vec::new();
        push32(&mut out, 0xfeed_facf);
        push32(&mut out, 0x0100_000c);
        push32(&mut out, 2); // arm64e
        push32(&mut out, 6); // MH_DYLIB
        push32(&mut out, ncmds);
        push32(&mut out, sizeofcmds);
        push32(&mut out, 0);
        push32(&mut out, 0);
        out
    }

    fn segment_command10(name: &str, fileoff: u64, filesize: u64) -> Vec<u8> {
        let mut out = Vec::new();
        push32(&mut out, LC_SEGMENT_64_10);
        push32(&mut out, SEGMENT_COMMAND_64_SIZE10);
        let mut field = [0u8; 16];
        field[..name.len()].copy_from_slice(name.as_bytes());
        out.extend_from_slice(&field);
        push64(&mut out, 0x1_0000_0000 + fileoff);
        push64(&mut out, filesize);
        push64(&mut out, fileoff);
        push64(&mut out, filesize);
        push32(&mut out, 1);
        push32(&mut out, 1);
        push32(&mut out, 0);
        push32(&mut out, 0);
        out
    }

    fn linkedit_command10(kind: u32, offset: u32, size: u32) -> Vec<u8> {
        let mut out = Vec::new();
        push32(&mut out, kind);
        push32(&mut out, LINKEDIT_DATA_COMMAND_SIZE10);
        push32(&mut out, offset);
        push32(&mut out, size);
        out
    }

    fn atom_payload10(atoms: &[(u64, u32, u32)]) -> Vec<u8> {
        atom_payload_raw10(ATOM_INFO_VERSION10, atoms.len() as u32, ATOM_ENTRY_SIZE10, 0, atoms)
    }

    fn atom_payload_raw10(
        version: u32,
        count: u32,
        entry_size: u32,
        reserved: u32,
        atoms: &[(u64, u32, u32)],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        push32(&mut out, version);
        push32(&mut out, count);
        push32(&mut out, entry_size);
        push32(&mut out, reserved);
        for (offset, size, flags) in atoms {
            push64(&mut out, *offset);
            push32(&mut out, *size);
            push32(&mut out, *flags);
            for _ in 16..entry_size {
                out.push(0);
            }
        }
        out
    }

    /// One group spec: function offset, then
    /// (impl_offset, required_features, priority, flags).
    type GroupSpec10 = (u64, Vec<(u64, u64, u32, u32)>);

    fn variant_payload10(groups: &[GroupSpec10]) -> Vec<u8> {
        variant_payload_raw10(FUNCTION_VARIANTS_VERSION10, groups.len() as u32, VARIANT_ENTRY_SIZE10, 0, groups)
    }

    fn variant_payload_raw10(
        version: u32,
        group_count: u32,
        entry_size: u32,
        reserved: u32,
        groups: &[GroupSpec10],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        push32(&mut out, version);
        push32(&mut out, group_count);
        push32(&mut out, entry_size);
        push32(&mut out, reserved);
        for (function_offset, variants) in groups {
            push64(&mut out, *function_offset);
            push32(&mut out, variants.len() as u32);
            push32(&mut out, 0);
            for (impl_offset, required, priority, flags) in variants {
                push64(&mut out, *impl_offset);
                push64(&mut out, *required);
                push32(&mut out, *priority);
                push32(&mut out, *flags);
                for _ in 24..entry_size {
                    out.push(0);
                }
            }
        }
        out
    }

    /// File layout: header, LINKEDIT segment, atom
    /// command, variant command, atom payload, variant
    /// payload, then 64 bytes of atom data. Returns the
    /// file and the atom-data base offset.
    fn macho10(atom_payload: &[u8], variant_payload: &[u8]) -> (Vec<u8>, u64) {
        let sizeofcmds = SEGMENT_COMMAND_64_SIZE10 + LINKEDIT_DATA_COMMAND_SIZE10 * 2;
        let payload_base = 32 + sizeofcmds;
        let variant_base = payload_base + atom_payload.len() as u32;
        let data_base = variant_base + variant_payload.len() as u32;
        let linkedit_size = (data_base - payload_base) as u64 + 64;
        let mut out = header10(3, sizeofcmds);
        out.extend_from_slice(&segment_command10(
            "__LINKEDIT",
            u64::from(payload_base),
            linkedit_size,
        ));
        out.extend_from_slice(&linkedit_command10(
            LC_ATOM_INFO10,
            payload_base,
            atom_payload.len() as u32,
        ));
        out.extend_from_slice(&linkedit_command10(
            LC_FUNCTION_VARIANTS10,
            variant_base,
            variant_payload.len() as u32,
        ));
        out.extend_from_slice(atom_payload);
        out.extend_from_slice(variant_payload);
        out.extend_from_slice(&[0x5au8; 64]);
        (out, u64::from(data_base))
    }

    fn rich_groups10() -> Vec<GroupSpec10> {
        vec![
            (
                0x1000,
                vec![
                    (0x2000, 0, 0, VARIANT_FLAG_DEFAULT10),
                    (0x2100, FEATURE_POINTER_AUTH10, 10, 0),
                    (0x2200, FEATURE_POINTER_AUTH10 | FEATURE_FP16_10, 10, 0),
                ],
            ),
            (
                0x1100,
                vec![
                    (0x2300, 0, 0, VARIANT_FLAG_DEFAULT10),
                    (0x2400, FEATURE_SVE10, 5, 0),
                ],
            ),
        ]
    }

    // ------------------------- atoms -------------------------

    #[test]
    fn valid_atoms_parse_clean_and_look_up() {
        // Atoms are laid over the 64-byte data area; the
        // payload must name those offsets, so build once
        // with same-sized dummy atoms to learn the base,
        // then rebuild with real atoms.
        let (_, base) = macho10(
            &atom_payload10(&[(0, 1, 0), (0, 1, 0), (0, 1, 0)]),
            &variant_payload10(&rich_groups10()),
        );
        let payload = atom_payload10(&[
            (base, 16, ATOM_FLAG_LIVE10 | ATOM_FLAG_EXECUTABLE10),
            (base + 16, 8, ATOM_FLAG_LIVE10),
            (base + 32, 16, ATOM_FLAG_WEAK10),
        ]);
        let (data, data_base) = macho10(&payload, &variant_payload10(&rich_groups10()));
        assert_eq!(data_base, base);
        let report = parse_atom_info10(&data).expect("atoms parse");
        assert!(report.is_clean10(), "{:?}", report.issues);
        assert!(report.present);
        assert_eq!(report.version, Some(1));
        assert_eq!(report.atom_count10(), 3);
        assert!(report.sorted);
        assert_eq!(report.total_atom_bytes, 40);
        assert_eq!(report.covered_bytes, 40);
        assert_eq!(report.live_atom_count10(), 2);
        let linkedit = report.linkedit.expect("linkedit");
        assert!(linkedit.contains_range10(base, 64));
        assert_eq!(report.atom_at10(base + 20).map(|a| a.index), Some(1));
        assert_eq!(report.atom_at10(base + 24), None); // the gap
        assert_eq!(report.atoms_in_range10(base, base + 20).len(), 2);
        assert_eq!(report.gaps10(), vec![(base + 24, base + 32)]);
        let first = &report.atoms[0];
        assert!(first.is_executable10());
        assert_eq!(first.bytes10(&data), Some([0x5au8; 16].as_slice()));
        assert_eq!(first.bytes10(&data[..10]), None);
    }

    #[test]
    fn absent_atom_info_is_clean() {
        let (data, _) = macho10(&[], &variant_payload10(&rich_groups10()));
        // The atom command still exists with size 0 here;
        // build a file with no atom command at all.
        let sizeofcmds = SEGMENT_COMMAND_64_SIZE10;
        let mut bare = header10(1, sizeofcmds);
        bare.extend_from_slice(&segment_command10("__LINKEDIT", 32 + u64::from(sizeofcmds), 0));
        let report = parse_atom_info10(&bare).expect("parse runs");
        assert!(!report.present);
        assert!(report.is_clean10(), "{:?}", report.issues);
        assert_eq!(report.atom_count10(), 0);
        // The zero-size region of the first file is an issue.
        let zero = parse_atom_info10(&data).expect("parse runs");
        assert!(zero.issues.iter().any(|i| matches!(i, AtomIssue10::EmptyRegion)));
        assert!(parse_atom_info10(b"tiny").is_err());
    }

    #[test]
    fn atom_order_duplicates_and_overlaps() {
        let atoms = vec![
            AtomEntry10::new10(0, 200, 16, 0),
            AtomEntry10::new10(1, 100, 16, 0), // out of order
            AtomEntry10::new10(2, 100, 16, 0), // exact duplicate of 1
            AtomEntry10::new10(3, 100, 8, 0),  // same offset, other size
            AtomEntry10::new10(4, 208, 16, 0), // overlaps atom 0
        ];
        let issues = validate_atoms10(&atoms, None, None);
        let has = |pred: &dyn Fn(&AtomIssue10) -> bool| issues.iter().any(pred);
        assert!(has(&|i| matches!(
            i,
            AtomIssue10::AtomsOutOfOrder { first_index: 0, second_index: 1 }
        )));
        assert!(has(&|i| matches!(
            i,
            AtomIssue10::DuplicateAtom { offset: 100, .. }
        )));
        assert!(has(&|i| matches!(
            i,
            AtomIssue10::DuplicateAtomOffset { offset: 100, .. }
        )));
        assert!(has(&|i| matches!(
            i,
            AtomIssue10::OverlappingAtoms { first_index: 0, second_index: 4 }
        )));
        // Adjacent-but-touching atoms do not overlap.
        let touching = vec![
            AtomEntry10::new10(0, 100, 16, 0),
            AtomEntry10::new10(1, 116, 16, 0),
        ];
        assert!(validate_atoms10(&touching, None, None).is_empty());
    }

    #[test]
    fn atom_bounds_zero_overflow_and_flags() {
        let bounds = LinkeditBounds10 {
            fileoff: 100,
            filesize: 100,
            vmaddr: 0,
            vmsize: 100,
        };
        let atoms = vec![
            AtomEntry10::new10(0, 100, 0, 0),              // zero size
            AtomEntry10::new10(1, 50, 10, 0),              // before linkedit
            AtomEntry10::new10(2, 190, 20, 0),             // ends past linkedit and file
            AtomEntry10::new10(3, u64::MAX - 1, 10, 0),    // overflows
            AtomEntry10::new10(4, 120, 4, 0x40),           // unknown flag bit
            AtomEntry10::new10(5, 196, 4, ATOM_FLAG_LIVE10), // exactly to the end: fine
        ];
        let issues = validate_atoms10(&atoms, Some(bounds), Some(200));
        let has = |pred: &dyn Fn(&AtomIssue10) -> bool| issues.iter().any(pred);
        assert!(has(&|i| matches!(i, AtomIssue10::ZeroSizeAtom { index: 0, .. })));
        assert!(has(&|i| matches!(
            i,
            AtomIssue10::AtomOutsideLinkedit { index: 1, .. }
        )));
        assert!(has(&|i| matches!(
            i,
            AtomIssue10::AtomOutsideLinkedit { index: 2, .. }
        )));
        assert!(has(&|i| matches!(i, AtomIssue10::AtomPastEnd { index: 2, .. })));
        assert!(has(&|i| matches!(
            i,
            AtomIssue10::AtomRangeOverflow { index: 3, .. }
        )));
        assert!(has(&|i| matches!(
            i,
            AtomIssue10::UnknownAtomFlags { index: 4, unknown_bits: 0x40, .. }
        )));
        assert!(!has(&|i| matches!(
            i,
            AtomIssue10::AtomOutsideLinkedit { index: 5, .. }
        )));
    }

    #[test]
    fn atom_payload_defects() {
        let variants = variant_payload10(&rich_groups10());
        // Unsupported version: no entries parsed.
        let payload = atom_payload_raw10(9, 1, ATOM_ENTRY_SIZE10, 0, &[(0, 4, 0)]);
        let (data, _) = macho10(&payload, &variants);
        let report = parse_atom_info10(&data).expect("parse runs");
        assert_eq!(report.version, Some(9));
        assert_eq!(report.atom_count10(), 0);
        assert!(report.issues.iter().any(|i| matches!(
            i,
            AtomIssue10::UnsupportedVersion { version: 9 }
        )));

        // Declared count past the payload: whole entries
        // that fit are parsed, truncation reported.
        let payload = atom_payload_raw10(1, 5, ATOM_ENTRY_SIZE10, 7, &[(0, 4, 0), (8, 4, 0)]);
        let (data, _) = macho10(&payload, &variants);
        let report = parse_atom_info10(&data).expect("parse runs");
        assert_eq!(report.atom_count10(), 2);
        assert!(report.issues.iter().any(|i| matches!(
            i,
            AtomIssue10::PayloadTruncated { declared_bytes: 96, .. }
        )));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            AtomIssue10::NonzeroReserved { reserved: 7 }
        )));

        // Trailing bytes and a wider entry stride.
        let mut payload = atom_payload_raw10(1, 1, 24, 0, &[(0, 4, 0)]);
        payload.extend_from_slice(&[1, 2, 3]);
        let (data, _) = macho10(&payload, &variants);
        let report = parse_atom_info10(&data).expect("parse runs");
        assert_eq!(report.atom_count10(), 1);
        assert!(report.issues.iter().any(|i| matches!(
            i,
            AtomIssue10::EntrySizeMismatch { entry_size: 24 }
        )));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            AtomIssue10::TrailingBytes { extra: 3 }
        )));

        // Entry size under the entry: nothing parsed.
        let payload = atom_payload_raw10(1, 1, 8, 0, &[]);
        let (data, _) = macho10(&payload, &variants);
        let report = parse_atom_info10(&data).expect("parse runs");
        assert_eq!(report.atom_count10(), 0);
        assert!(report.issues.iter().any(|i| matches!(
            i,
            AtomIssue10::InvalidEntrySize { entry_size: 8 }
        )));
    }

    #[test]
    fn atom_command_and_region_defects() {
        let variants = variant_payload10(&rich_groups10());
        let payload = atom_payload10(&[(0, 4, 0)]);
        let (mut data, _) = macho10(&payload, &variants);
        // Duplicate the atom command by rewriting the
        // variant command's kind.
        let variant_cmd_at = 32 + SEGMENT_COMMAND_64_SIZE10 as usize + 16;
        data[variant_cmd_at..variant_cmd_at + 4]
            .copy_from_slice(&LC_ATOM_INFO10.to_le_bytes());
        let report = parse_atom_info10(&data).expect("parse runs");
        assert!(report.issues.iter().any(|i| matches!(
            i,
            AtomIssue10::DuplicateAtomInfoCommand { count: 2 }
        )));

        // Region past EOF.
        let sizeofcmds = SEGMENT_COMMAND_64_SIZE10 + LINKEDIT_DATA_COMMAND_SIZE10;
        let mut out = header10(2, sizeofcmds);
        out.extend_from_slice(&segment_command10("__LINKEDIT", 4096, 64));
        out.extend_from_slice(&linkedit_command10(LC_ATOM_INFO10, 4096, 64));
        let report = parse_atom_info10(&out).expect("parse runs");
        assert!(report.issues.iter().any(|i| matches!(
            i,
            AtomIssue10::RegionPastEnd { .. }
        )));
        assert_eq!(report.atom_count10(), 0);

        // No LINKEDIT segment at all.
        let mut out = header10(1, LINKEDIT_DATA_COMMAND_SIZE10);
        out.extend_from_slice(&linkedit_command10(LC_ATOM_INFO10, 48, 16));
        out.extend_from_slice(&atom_payload10(&[]));
        let report = parse_atom_info10(&out).expect("parse runs");
        assert!(report.issues.iter().any(|i| matches!(
            i,
            AtomIssue10::MissingLinkeditSegment
        )));

        // Region outside the LINKEDIT range.
        let sizeofcmds = SEGMENT_COMMAND_64_SIZE10 + LINKEDIT_DATA_COMMAND_SIZE10;
        let mut out = header10(2, sizeofcmds);
        out.extend_from_slice(&segment_command10("__LINKEDIT", 32 + u64::from(sizeofcmds), 16));
        out.extend_from_slice(&linkedit_command10(
            LC_ATOM_INFO10,
            32 + sizeofcmds + 64,
            16,
        ));
        out.resize(32 + sizeofcmds as usize + 80, 0);
        let report = parse_atom_info10(&out).expect("parse runs");
        assert!(report.issues.iter().any(|i| matches!(
            i,
            AtomIssue10::RegionOutsideLinkedit { .. }
        )));
    }

    // ------------------------- variants -------------------------

    #[test]
    fn valid_variants_parse_clean() {
        let (data, _) = macho10(&atom_payload10(&[]), &variant_payload10(&rich_groups10()));
        let report = parse_function_variants10(&data).expect("parse runs");
        assert!(report.is_clean10(), "{:?}", report.issues);
        assert!(report.present);
        assert_eq!(report.group_count10(), 2);
        assert_eq!(report.total_variants, 5);
        assert_eq!(report.function_offsets10(), vec![0x1000, 0x1100]);
        let group = report.group10(0x1000).expect("group");
        assert_eq!(group.variants.len(), 3);
        assert_eq!(group.flagged_default10().map(|v| v.impl_offset), Some(0x2000));
        assert_eq!(group.unconditional10().len(), 1);
        assert!(report.group10(0x9999).is_none());
        assert!(parse_function_variants10(b"tiny").is_err());
    }

    #[test]
    fn selection_follows_host_features() {
        let (data, _) = macho10(&atom_payload10(&[]), &variant_payload10(&rich_groups10()));
        let report = parse_function_variants10(&data).expect("parse runs");

        // arm64e host: the PAC+FP16 variant wins on
        // specificity at equal priority.
        let picked = select_for_function10(&report, 0x1000, HostFeatures10::arm64e10())
            .expect("selection");
        assert_eq!(picked.impl_offset, 0x2200);
        assert_eq!(picked.variant_index, 2);
        assert_eq!(picked.specificity, 2);

        // Baseline host: only the unconditional variant.
        let picked = select_for_function10(&report, 0x1000, HostFeatures10::baseline10())
            .expect("selection");
        assert_eq!(picked.impl_offset, 0x2000);

        // PAC without FP16: the PAC-only variant.
        let host = HostFeatures10::baseline10().with10(FEATURE_POINTER_AUTH10);
        let picked = select_for_function10(&report, 0x1000, host).expect("selection");
        assert_eq!(picked.impl_offset, 0x2100);

        // SVE group on an SVE host picks the SVE variant.
        let host = HostFeatures10::arm64e10().with10(FEATURE_SVE10);
        let picked = select_for_function10(&report, 0x1100, host).expect("selection");
        assert_eq!(picked.impl_offset, 0x2400);

        let all = select_all_variants10(&report, HostFeatures10::arm64e10());
        assert!(all.is_complete10());
        assert_eq!(all.selections.len(), 2);
        assert_eq!(all.selection10(0x1100).map(|s| s.impl_offset), Some(0x2300));
    }

    #[test]
    fn selection_tie_break_is_deterministic() {
        let group = VariantGroup10::new10(
            0,
            0x1000,
            vec![
                VariantEntry10::new10(0, 0x3000, FEATURE_FP16_10, 5, 0),
                VariantEntry10::new10(1, 0x2000, FEATURE_FP16_10, 5, 0),
                VariantEntry10::new10(2, 0x2000, FEATURE_FP16_10, 5, 0),
                VariantEntry10::new10(3, 0x1000, FEATURE_FP16_10 | FEATURE_LSE10, 5, 0),
                VariantEntry10::new10(4, 0x4000, 0, 9, 0),
            ],
        );
        let host = HostFeatures10::arm64e10();
        // Priority 9 beats every priority-5 variant.
        let picked = select_variant10(&group, host).expect("selection");
        assert_eq!(picked.variant_index, 4);

        // Without the priority winner, specificity picks
        // index 3 (two features) over the rest.
        let group = VariantGroup10::new10(0, 0x1000, group.variants[..4].to_vec());
        let picked = select_variant10(&group, host).expect("selection");
        assert_eq!(picked.variant_index, 3);

        // Equal priority and specificity: lowest impl
        // offset, then lowest index.
        let group = VariantGroup10::new10(0, 0x1000, group.variants[..3].to_vec());
        let picked = select_variant10(&group, host).expect("selection");
        assert_eq!(picked.variant_index, 1);
        assert_eq!(picked.impl_offset, 0x2000);
    }

    #[test]
    fn selection_refusals_are_named() {
        let group = VariantGroup10::new10(
            0,
            0x1000,
            vec![
                VariantEntry10::new10(0, 0x2000, FEATURE_POINTER_AUTH10, 0, 0),
                VariantEntry10::new10(1, 0x2100, FEATURE_SVE10 | FEATURE_SME10, 0, 0),
                VariantEntry10::new10(2, 0x2200, 1 << 40, 0, 0),
            ],
        );
        let refusal = select_variant10(&group, HostFeatures10::baseline10())
            .expect_err("refusal");
        match &refusal {
            VariantRefusal10::NoCompatibleVariant {
                function_offset,
                missing_by_variant,
                ..
            } => {
                assert_eq!(*function_offset, 0x1000);
                assert_eq!(
                    missing_by_variant,
                    &vec![
                        (0, FEATURE_POINTER_AUTH10),
                        (1, FEATURE_SVE10 | FEATURE_SME10),
                        (2, 1 << 40),
                    ]
                );
            }
            other => panic!("unexpected refusal: {other:?}"),
        }
        let text = refusal.to_string();
        assert!(text.contains("pointer-auth"), "{text}");
        assert!(text.contains("unknown-bit-40"), "{text}");

        // Empty group and unknown function refuse by name.
        let empty = VariantGroup10::new10(0, 0x1000, Vec::new());
        assert_eq!(
            select_variant10(&empty, HostFeatures10::baseline10()),
            Err(VariantRefusal10::EmptyGroup {
                function_offset: 0x1000
            })
        );
        let report = FunctionVariantsReport10 {
            present: true,
            command_offset: None,
            region: None,
            linkedit: None,
            version: Some(1),
            groups: vec![empty],
            issues: Vec::new(),
            total_variants: 0,
        };
        assert_eq!(
            select_for_function10(&report, 0x7777, HostFeatures10::baseline10()),
            Err(VariantRefusal10::UnknownFunction {
                function_offset: 0x7777
            })
        );
        let all = select_all_variants10(&report, HostFeatures10::baseline10());
        assert!(!all.is_complete10());
        assert!(matches!(
            all.refusal10(0x1000),
            Some(VariantRefusal10::EmptyGroup { .. })
        ));
    }

    #[test]
    fn variant_group_validation_issues() {
        let groups = vec![
            VariantGroup10::new10(
                0,
                0x1100,
                vec![
                    VariantEntry10::new10(0, 0x2000, 0, 0, VARIANT_FLAG_DEFAULT10),
                    VariantEntry10::new10(1, 0x2000, FEATURE_POINTER_AUTH10, 0, VARIANT_FLAG_DEFAULT10),
                    VariantEntry10::new10(2, 0, 1 << 40, 0, 0x08),
                ],
            ),
            VariantGroup10::new10(1, 0x1000, Vec::new()), // out of order + empty
            VariantGroup10::new10(2, 0x1100, vec![VariantEntry10::new10(0, 0x3000, 0, 0, 0)]),
            VariantGroup10::new10(3, 0, vec![VariantEntry10::new10(0, 0x3000, 0, 0, 0)]),
        ];
        let issues = validate_variant_groups10(&groups);
        let has = |pred: &dyn Fn(&FunctionVariantsIssue10) -> bool| issues.iter().any(pred);
        assert!(has(&|i| matches!(
            i,
            FunctionVariantsIssue10::GroupsOutOfOrder { first_index: 0, second_index: 1 }
        )));
        assert!(has(&|i| matches!(
            i,
            FunctionVariantsIssue10::DuplicateFunctionOffset { function_offset: 0x1100, .. }
        )));
        assert!(has(&|i| matches!(
            i,
            FunctionVariantsIssue10::EmptyVariantGroup { group_index: 1, .. }
        )));
        assert!(has(&|i| matches!(
            i,
            FunctionVariantsIssue10::ZeroFunctionOffset { group_index: 3 }
        )));
        assert!(has(&|i| matches!(
            i,
            FunctionVariantsIssue10::DuplicateImplOffset { impl_offset: 0x2000, .. }
        )));
        assert!(has(&|i| matches!(
            i,
            FunctionVariantsIssue10::ZeroImplOffset { variant_index: 2, .. }
        )));
        assert!(has(&|i| matches!(
            i,
            FunctionVariantsIssue10::UnknownFeatureBits { unknown_bits, .. } if *unknown_bits == 1 << 40
        )));
        assert!(has(&|i| matches!(
            i,
            FunctionVariantsIssue10::UnknownVariantFlags { unknown_bits: 0x08, .. }
        )));
        assert!(has(&|i| matches!(
            i,
            FunctionVariantsIssue10::MultipleDefaultVariants { group_index: 0, count: 2 }
        )));
        assert!(has(&|i| matches!(
            i,
            FunctionVariantsIssue10::DefaultVariantRequiresFeatures { variant_index: 1, .. }
        )));
    }

    #[test]
    fn variant_payload_defects() {
        let atoms = atom_payload10(&[]);
        // Unsupported version.
        let payload = variant_payload_raw10(3, 0, VARIANT_ENTRY_SIZE10, 0, &[]);
        let (data, _) = macho10(&atoms, &payload);
        let report = parse_function_variants10(&data).expect("parse runs");
        assert_eq!(report.group_count10(), 0);
        assert!(report.issues.iter().any(|i| matches!(
            i,
            FunctionVariantsIssue10::UnsupportedVersion { version: 3 }
        )));

        // Group declares more variants than the payload holds.
        let mut payload = variant_payload10(&rich_groups10());
        // Inflate the first group's variant count.
        payload[16 + 8..16 + 12].copy_from_slice(&99u32.to_le_bytes());
        let (data, _) = macho10(&atoms, &payload);
        let report = parse_function_variants10(&data).expect("parse runs");
        assert!(report.issues.iter().any(|i| matches!(
            i,
            FunctionVariantsIssue10::VariantsTruncated { declared: 99, .. }
        )));
        assert_eq!(report.group_count10(), 1);

        // Trailing bytes after the last group.
        let mut payload = variant_payload10(&rich_groups10());
        payload.extend_from_slice(&[9, 9]);
        let (data, _) = macho10(&atoms, &payload);
        let report = parse_function_variants10(&data).expect("parse runs");
        assert!(report.issues.iter().any(|i| matches!(
            i,
            FunctionVariantsIssue10::TrailingBytes { extra: 2 }
        )));
        assert_eq!(report.total_variants, 5);

        // Group count past the payload: header truncated.
        let payload = variant_payload_raw10(1, 4, VARIANT_ENTRY_SIZE10, 0, &rich_groups10()[..1]);
        let (data, _) = macho10(&atoms, &payload);
        let report = parse_function_variants10(&data).expect("parse runs");
        assert!(report.issues.iter().any(|i| matches!(
            i,
            FunctionVariantsIssue10::GroupHeaderTruncated { group_index: 1, .. }
        )));
    }

    #[test]
    fn host_feature_helpers() {
        let baseline = HostFeatures10::baseline10();
        assert!(baseline.supports10(0));
        assert!(baseline.supports10(FEATURE_ASIMD10));
        assert!(!baseline.supports10(FEATURE_POINTER_AUTH10));
        assert_eq!(baseline.missing10(FEATURE_POINTER_AUTH10 | FEATURE_SVE10), FEATURE_POINTER_AUTH10 | FEATURE_SVE10);
        let arm64e = HostFeatures10::arm64e10();
        assert!(arm64e.supports10(FEATURE_POINTER_AUTH10 | FEATURE_FP16_10 | FEATURE_LSE10));
        assert!(!arm64e.supports10(FEATURE_SVE10));
        assert_eq!(arm64e.without10(FEATURE_POINTER_AUTH10).supports10(FEATURE_POINTER_AUTH10), false);
        assert_eq!(feature_name10(FEATURE_POINTER_AUTH10), Some("pointer-auth"));
        assert_eq!(feature_name10(1 << 40), None);
        assert_eq!(
            feature_names10(FEATURE_SVE10 | FEATURE_POINTER_AUTH10),
            vec!["pointer-auth", "sve"]
        );
        assert_eq!(
            describe_features10(FEATURE_SVE10 | (1 << 40)),
            vec!["sve".to_string(), "unknown-bit-40".to_string()]
        );
        assert_eq!(host_features_for_cpu_subtype10(2), arm64e);
        assert_eq!(
            host_features_for_cpu_subtype10(0x8000_0002),
            arm64e,
            "capability bits are masked"
        );
        assert!(host_features_for_cpu_subtype10(1).supports10(FEATURE_CRC32_10));
        assert_eq!(host_features_for_cpu_subtype10(99), baseline);
        assert_eq!(KNOWN_FEATURES10.count_ones(), 14);
    }
}
