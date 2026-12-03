//! Mach-O loader round 9: strict `LC_NOTE` auditing and
//! strict export-trie validation.
//!
//! Round 3 of the parser reads `LC_NOTE` ranges and fails on
//! the first defect; `parse_notes9` instead collects every
//! defect it can still judge (short or oversized commands,
//! empty or non-printable owners, junk in the owner padding,
//! payloads that overflow or run past the file, duplicate
//! and overlapping payloads) and keeps the notes that parse,
//! so one bad note does not hide the rest.
//!
//! `validate_exports_trie9` is the stricter counterpart of
//! the parser's `walk_exports` / `export_trie_stats`: it
//! resolves which trie source the image actually carries
//! (`LC_DYLD_EXPORTS_TRIE` preferred over the dyld-info
//! export range, with disagreements reported), validates
//! the commands and regions themselves, then walks the
//! trie with revisit protection, checking every terminal
//! payload byte-exactly against its flag layout. Problems
//! are collected as issues; only a load-command walk that
//! cannot run at all is an error. Nothing here executes
//! guest code.

use crate::LoaderError;
use macho_parser::round2::load_commands;
use std::collections::HashSet;

fn meta_err9(message: String) -> LoaderError {
    LoaderError::InvalidMetadata(message)
}

/// `LC_NOTE`, from `mach-o/loader.h`.
pub const LC_NOTE9: u32 = 0x31;
/// `LC_DYLD_EXPORTS_TRIE` without the `LC_REQ_DYLD` bit.
pub const LC_DYLD_EXPORTS_TRIE9: u32 = 0x33;
/// `LC_DYLD_INFO` without the `LC_REQ_DYLD` bit.
pub const LC_DYLD_INFO9: u32 = 0x20;
/// `LC_DYLD_INFO_ONLY` without the `LC_REQ_DYLD` bit.
pub const LC_DYLD_INFO_ONLY9: u32 = 0x22;

/// The `LC_REQ_DYLD` bit load commands may carry; command
/// kinds are compared with it masked off.
const LC_REQ_DYLD9: u32 = 0x8000_0000;

/// Size of a `note_command`: cmd, cmdsize, 16-byte owner,
/// offset, size.
pub const NOTE_COMMAND_SIZE9: u32 = 40;
/// Size of a `linkedit_data_command`.
pub const LINKEDIT_DATA_COMMAND_SIZE9: u32 = 16;
/// Size of a `dyld_info_command`.
pub const DYLD_INFO_COMMAND_SIZE9: u32 = 48;
/// Size of `mach_header_64`.
const MACH_HEADER_SIZE9: u64 = 32;

/// Export-trie terminal flag bits, from dyld's
/// `ExportTrie.h`: kind in bits 0..=1 (values 0, 1, 2;
/// 3 is invalid), then weak-definition, reexport, and
/// stub-and-resolver.
pub const EXPORT_KIND_MASK9: u64 = 0x03;
pub const EXPORT_KIND_REGULAR9: u64 = 0x00;
pub const EXPORT_KIND_THREAD_LOCAL9: u64 = 0x01;
pub const EXPORT_KIND_ABSOLUTE9: u64 = 0x02;
pub const EXPORT_WEAK_DEFINITION9: u64 = 0x04;
pub const EXPORT_REEXPORT9: u64 = 0x08;
pub const EXPORT_STUB_AND_RESOLVER9: u64 = 0x10;
/// Every flag bit this validator understands.
const EXPORT_KNOWN_FLAGS9: u64 =
    EXPORT_KIND_MASK9 | EXPORT_WEAK_DEFINITION9 | EXPORT_REEXPORT9 | EXPORT_STUB_AND_RESOLVER9;

// ---------------------------------------------------------------------
// LC_NOTE
// ---------------------------------------------------------------------

/// The known `LC_NOTE` owners this validator names. The
/// classification is exact and case-sensitive; anything
/// else stays `Unknown` with its owner text preserved on
/// the note itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteOwnerKind9 {
    /// `ld`, the static linker's notes.
    Linker,
    /// `dyld`, the dynamic linker's notes.
    Dyld,
    /// `__LLVM`, LLVM's notes.
    Llvm,
    Unknown,
}

/// Classify one note owner string.
pub fn classify_note_owner9(owner: &str) -> NoteOwnerKind9 {
    match owner {
        "ld" => NoteOwnerKind9::Linker,
        "dyld" => NoteOwnerKind9::Dyld,
        "__LLVM" => NoteOwnerKind9::Llvm,
        _ => NoteOwnerKind9::Unknown,
    }
}

/// One parsed `LC_NOTE` command. Only commands with a body
/// large enough to hold the owner and both range fields
/// become notes; shorter commands are issues only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachoNote9 {
    /// Index of the command in load-command order.
    pub command_index: usize,
    /// File offset of the command.
    pub command_offset: usize,
    pub cmdsize: u32,
    pub owner: String,
    pub owner_kind: NoteOwnerKind9,
    pub payload_offset: u64,
    pub payload_size: u64,
    /// The payload range fits the file the note was parsed
    /// from (checked addition, end within the file).
    pub valid_range: bool,
}

impl MachoNote9 {
    /// The payload bytes, when the range is valid against
    /// `data`. The range is re-checked against `data`, so
    /// bytes from a different (shorter) slice never leak.
    pub fn payload9<'a>(&self, data: &'a [u8]) -> Option<&'a [u8]> {
        if !self.valid_range {
            return None;
        }
        let start = usize::try_from(self.payload_offset).ok()?;
        let end = start.checked_add(usize::try_from(self.payload_size).ok()?)?;
        data.get(start..end)
    }

    /// `(start, end)` of the payload in the file, when the
    /// range arithmetic itself does not overflow.
    pub fn payload_range9(&self) -> Option<(u64, u64)> {
        self.payload_offset
            .checked_add(self.payload_size)
            .map(|end| (self.payload_offset, end))
    }
}

/// One problem found in an `LC_NOTE` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteIssue9 {
    /// `cmdsize` under the 40-byte `note_command`; the
    /// command is skipped when it cannot hold the fields.
    ShortCommand {
        command_index: usize,
        command_offset: usize,
        cmdsize: u32,
    },
    /// `cmdsize` over the 40-byte `note_command`. The
    /// fields are still read; the extra bytes are not part
    /// of the format.
    OversizedCommand {
        command_index: usize,
        command_offset: usize,
        cmdsize: u32,
    },
    /// The owner field starts with NUL.
    EmptyOwner {
        command_index: usize,
        command_offset: usize,
    },
    /// A byte before the owner's NUL terminator is not
    /// printable ASCII.
    NonPrintableOwner {
        command_index: usize,
        command_offset: usize,
        byte: u8,
    },
    /// Nonzero bytes after the owner's NUL terminator,
    /// where the format pads with zeros.
    NonzeroOwnerPadding {
        command_index: usize,
        command_offset: usize,
    },
    /// `payload_offset + payload_size` overflows u64.
    PayloadOverflow {
        command_index: usize,
        payload_offset: u64,
        payload_size: u64,
    },
    /// The payload range runs past the end of the file.
    PayloadPastEnd {
        command_index: usize,
        payload_offset: u64,
        payload_size: u64,
        file_len: usize,
    },
    /// Two notes with the same owner and the same payload
    /// range.
    DuplicateNote {
        first_index: usize,
        second_index: usize,
        owner: String,
    },
    /// Two payload ranges intersect (and are not an exact
    /// duplicate).
    OverlappingPayloads {
        first_index: usize,
        second_index: usize,
    },
}

/// The outcome of auditing every `LC_NOTE` in one image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteReport9 {
    pub notes: Vec<MachoNote9>,
    pub issues: Vec<NoteIssue9>,
    /// Sum of the payload sizes of notes whose range fits
    /// the file. Duplicate payloads count once per note.
    pub total_payload_bytes: u64,
}

impl NoteReport9 {
    pub fn is_clean9(&self) -> bool {
        self.issues.is_empty()
    }

    /// Every note with this owner, in command order.
    pub fn notes_by_owner9(&self, owner: &str) -> Vec<&MachoNote9> {
        self.notes.iter().filter(|n| n.owner == owner).collect()
    }

    pub fn count_by_owner9(&self, owner: &str) -> usize {
        self.notes.iter().filter(|n| n.owner == owner).count()
    }

    /// The payload of the first note with this owner whose
    /// range is valid; `None` when no such note exists or
    /// every matching range is invalid.
    pub fn payload_for_owner9<'a>(&self, data: &'a [u8], owner: &str) -> Option<&'a [u8]> {
        self.notes
            .iter()
            .filter(|n| n.owner == owner)
            .find_map(|n| n.payload9(data))
    }
}

/// Audit every `LC_NOTE` command in `data`. Defects are
/// collected as issues and parsing continues where the
/// command still carries the fields; the only error is a
/// load-command walk that cannot run.
pub fn parse_notes9(data: &[u8]) -> Result<NoteReport9, LoaderError> {
    let views = load_commands(data)
        .map_err(|e| meta_err9(format!("load commands do not walk: {e}")))?;
    let mut notes: Vec<MachoNote9> = Vec::new();
    let mut issues: Vec<NoteIssue9> = Vec::new();
    let mut command_offset = MACH_HEADER_SIZE9 as usize;
    for (command_index, view) in views.iter().enumerate() {
        let this_offset = command_offset;
        command_offset += view.cmdsize as usize;
        if view.cmd & !LC_REQ_DYLD9 != LC_NOTE9 {
            continue;
        }
        if view.cmdsize < NOTE_COMMAND_SIZE9 {
            issues.push(NoteIssue9::ShortCommand {
                command_index,
                command_offset: this_offset,
                cmdsize: view.cmdsize,
            });
        } else if view.cmdsize > NOTE_COMMAND_SIZE9 {
            issues.push(NoteIssue9::OversizedCommand {
                command_index,
                command_offset: this_offset,
                cmdsize: view.cmdsize,
            });
        }
        // The body must hold owner[16] + offset + size.
        if view.body.len() < 32 {
            continue;
        }
        let owner_field = &view.body[0..16];
        let nul = owner_field.iter().position(|b| *b == 0);
        let owner_end = nul.unwrap_or(owner_field.len());
        let owner_bytes = &owner_field[..owner_end];
        if owner_bytes.is_empty() {
            issues.push(NoteIssue9::EmptyOwner {
                command_index,
                command_offset: this_offset,
            });
        }
        if let Some(bad) = owner_bytes.iter().find(|b| !(0x20u8..=0x7e).contains(*b)) {
            issues.push(NoteIssue9::NonPrintableOwner {
                command_index,
                command_offset: this_offset,
                byte: *bad,
            });
        }
        if let Some(nul_at) = nul {
            if owner_field[nul_at + 1..].iter().any(|b| *b != 0) {
                issues.push(NoteIssue9::NonzeroOwnerPadding {
                    command_index,
                    command_offset: this_offset,
                });
            }
        }
        let owner = String::from_utf8_lossy(owner_bytes).into_owned();
        let payload_offset = u64::from_le_bytes(view.body[16..24].try_into().unwrap());
        let payload_size = u64::from_le_bytes(view.body[24..32].try_into().unwrap());
        let valid_range = match payload_offset.checked_add(payload_size) {
            None => {
                issues.push(NoteIssue9::PayloadOverflow {
                    command_index,
                    payload_offset,
                    payload_size,
                });
                false
            }
            Some(end) if end > data.len() as u64 => {
                issues.push(NoteIssue9::PayloadPastEnd {
                    command_index,
                    payload_offset,
                    payload_size,
                    file_len: data.len(),
                });
                false
            }
            Some(_) => true,
        };
        notes.push(MachoNote9 {
            command_index,
            command_offset: this_offset,
            cmdsize: view.cmdsize,
            owner_kind: classify_note_owner9(&owner),
            owner,
            payload_offset,
            payload_size,
            valid_range,
        });
    }

    for i in 0..notes.len() {
        for j in (i + 1)..notes.len() {
            let (a, b) = (&notes[i], &notes[j]);
            if a.owner == b.owner
                && a.payload_offset == b.payload_offset
                && a.payload_size == b.payload_size
            {
                issues.push(NoteIssue9::DuplicateNote {
                    first_index: a.command_index,
                    second_index: b.command_index,
                    owner: a.owner.clone(),
                });
                continue;
            }
            if a.valid_range && b.valid_range && a.payload_size > 0 && b.payload_size > 0 {
                let (a_lo, a_hi) = a.payload_range9().unwrap();
                let (b_lo, b_hi) = b.payload_range9().unwrap();
                if a_lo < b_hi && b_lo < a_hi {
                    issues.push(NoteIssue9::OverlappingPayloads {
                        first_index: a.command_index,
                        second_index: b.command_index,
                    });
                }
            }
        }
    }

    let total_payload_bytes = notes
        .iter()
        .filter(|n| n.valid_range)
        .fold(0u64, |acc, n| acc.saturating_add(n.payload_size));
    Ok(NoteReport9 {
        notes,
        issues,
        total_payload_bytes,
    })
}

// ---------------------------------------------------------------------
// Export trie validation
// ---------------------------------------------------------------------

/// Where the selected export trie came from. The
/// `LC_DYLD_EXPORTS_TRIE` command is preferred: when it
/// carries a non-empty region that region is selected and
/// the dyld-info range is only reported. An empty trie
/// command region is an issue and falls back to the
/// dyld-info range, matching the round 3 preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrieSource9 {
    ExportsTrieCommand,
    DyldInfo,
    None,
}

/// One file region a trie may live in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrieRegion9 {
    pub offset: u32,
    pub size: u32,
}

impl TrieRegion9 {
    /// `(start, end)` as u64 file offsets; the end may
    /// exceed the file (that is what the bounds issues
    /// report).
    pub fn range9(&self) -> (u64, u64) {
        (
            u64::from(self.offset),
            u64::from(self.offset) + u64::from(self.size),
        )
    }

    /// The region bytes, when the whole range fits `data`.
    pub fn bytes9<'a>(&self, data: &'a [u8]) -> Option<&'a [u8]> {
        let (lo, hi) = self.range9();
        if hi > data.len() as u64 {
            return None;
        }
        data.get(lo as usize..hi as usize)
    }
}

/// The kind bits of one export terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportTerminalKind9 {
    Regular,
    ThreadLocal,
    Absolute,
}

/// One terminal that validated exactly: its payload
/// consumed precisely its declared terminal size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportTerminal9 {
    pub name: String,
    pub flags: u64,
    pub kind: ExportTerminalKind9,
    pub weak_definition: bool,
    /// Symbol address offset for a defined terminal.
    pub address: Option<u64>,
    /// Library ordinal for a reexport terminal.
    pub reexport_ordinal: Option<u64>,
    /// Imported name for a reexport terminal; empty means
    /// the same name in the other library.
    pub imported_name: Option<String>,
    /// Stub offset for a stub-and-resolver terminal.
    pub stub: Option<u64>,
    /// Resolver offset for a stub-and-resolver terminal.
    pub resolver: Option<u64>,
    /// Trie offset of the node carrying this terminal.
    pub node_offset: usize,
}

impl ExportTerminal9 {
    pub fn is_reexport9(&self) -> bool {
        self.reexport_ordinal.is_some()
    }

    pub fn is_stub_and_resolver9(&self) -> bool {
        self.stub.is_some()
    }

    /// The name to look up in the reexport's library: the
    /// imported name when one is recorded, else this
    /// terminal's own name.
    pub fn lookup_name9(&self) -> &str {
        match &self.imported_name {
            Some(name) if !name.is_empty() => name,
            _ => &self.name,
        }
    }
}

/// Walk caps for the trie validator. Hitting a cap is an
/// issue, not an error, and stops the affected descent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrieLimits9 {
    pub max_nodes: usize,
    pub max_depth: usize,
}

impl TrieLimits9 {
    pub fn default9() -> Self {
        Self {
            max_nodes: 100_000,
            max_depth: 512,
        }
    }
}

impl Default for TrieLimits9 {
    fn default() -> Self {
        Self::default9()
    }
}

/// One problem found while validating the export trie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportsTrieIssue9 {
    /// More than one `LC_DYLD_EXPORTS_TRIE`; the first wins.
    DuplicateExportsTrieCommand { count: usize },
    /// More than one `LC_DYLD_INFO(_ONLY)`; the first wins.
    DuplicateDyldInfoCommand { count: usize },
    /// The trie command is under 16 bytes and cannot hold
    /// its region.
    ShortExportsTrieCommand { command_offset: usize, cmdsize: u32 },
    /// The trie command is over 16 bytes; its region is
    /// still read.
    OversizedExportsTrieCommand { command_offset: usize, cmdsize: u32 },
    /// The dyld-info command is under 48 bytes and cannot
    /// hold the export range.
    ShortDyldInfoCommand { command_offset: usize, cmdsize: u32 },
    /// The dyld-info command is over 48 bytes; the export
    /// range is still read.
    OversizedDyldInfoCommand { command_offset: usize, cmdsize: u32 },
    /// The `LC_DYLD_EXPORTS_TRIE` region is empty.
    EmptyRegion { source: TrieSource9 },
    /// `offset + size` overflows u32.
    RegionOverflow { source: TrieSource9, offset: u32, size: u32 },
    /// The region runs past the end of the file.
    RegionPastEnd {
        source: TrieSource9,
        offset: u32,
        size: u32,
        file_len: usize,
    },
    /// The region intersects the 32-byte Mach-O header.
    RegionOverlapsHeader { source: TrieSource9 },
    /// The region intersects the load commands.
    RegionOverlapsLoadCommands { source: TrieSource9 },
    /// Both sources carry non-empty regions and they
    /// disagree; the trie command's region is selected.
    ConflictingRegions {
        trie_region: TrieRegion9,
        dyld_info_region: TrieRegion9,
    },
    /// A ULEB128 that overflows u64 or is not minimally
    /// encoded. `offset` is the trie offset of the ULEB.
    BadUleb {
        node_offset: usize,
        offset: usize,
        context: &'static str,
    },
    /// The declared terminal size runs past the trie.
    TerminalPastEnd {
        node_offset: usize,
        terminal_size: u64,
        trie_len: usize,
    },
    /// A terminal payload field needs bytes past the
    /// declared terminal size.
    TerminalPayloadTruncated {
        node_offset: usize,
        context: &'static str,
    },
    /// The payload parsed but left bytes unconsumed inside
    /// the declared terminal size.
    TerminalPayloadExtraBytes { node_offset: usize, extra: usize },
    /// Terminal kind bits hold the invalid value 3.
    InvalidTerminalKind { node_offset: usize, flags: u64 },
    /// Flag bits outside the known mask; the payload
    /// layout is then unknowable and not parsed.
    UnknownFlagBits {
        node_offset: usize,
        flags: u64,
        unknown_bits: u64,
    },
    /// Reexport and stub-and-resolver set together; the
    /// payload layout is ambiguous and not parsed.
    ReexportStubConflict { node_offset: usize, flags: u64 },
    /// A reexport's imported name has no NUL terminator
    /// inside the terminal.
    ImportedNameUnterminated { node_offset: usize },
    /// Label or imported-name bytes are not valid UTF-8;
    /// the text is kept lossy and the walk continues.
    NonUtf8Text {
        node_offset: usize,
        context: &'static str,
    },
    /// A terminal on the root node: an export with the
    /// empty name.
    EmptyExportName { node_offset: usize },
    /// Two terminals carry the same full symbol name.
    DuplicateExportName { name: String },
    /// The node ends before its child-count byte.
    MissingChildCount { node_offset: usize },
    /// A child label has no NUL terminator in the trie.
    UnterminatedLabel { node_offset: usize, child_index: usize },
    /// A child label is empty.
    EmptyLabel { node_offset: usize, child_index: usize },
    /// Two children of one node carry the same label.
    DuplicateSiblingLabel { node_offset: usize, label: String },
    /// A child offset lands outside the trie.
    ChildOffsetOutOfRange {
        node_offset: usize,
        child_index: usize,
        child_offset: u64,
        trie_len: usize,
    },
    /// A child offset names a node already visited: the
    /// trie cycles or shares a node.
    ChildRevisitsNode {
        node_offset: usize,
        child_index: usize,
        child_offset: usize,
    },
    /// A child offset lands inside an already-visited
    /// node's bytes but not on its start.
    ChildOffsetInsideNode {
        node_offset: usize,
        child_index: usize,
        child_offset: usize,
    },
    /// A child sits deeper than the depth cap.
    DepthCapExceeded { node_offset: usize, depth: usize },
    /// The node cap stopped the walk.
    NodeCapExceeded { limit: usize },
    /// Trie bytes no visited node covers. Reported only
    /// when the walk explored every reachable child, so
    /// the gap is soundly unreachable.
    UnreachableTrieBytes { offset: usize, size: usize },
}

/// The outcome of validating one image's export trie.
///
/// Terminal category counts cover the terminals that
/// validated exactly (`terminals`): `regular_terminals`,
/// `thread_local_terminals`, and `absolute_terminals`
/// partition the defined terminals by kind, `reexport`
/// and `stub_resolver` count their layouts, and
/// `weak_terminals` is cross-cutting (a weak regular
/// terminal counts in both `regular_terminals` and
/// `weak_terminals`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportsTrieReport9 {
    pub source: TrieSource9,
    /// The `LC_DYLD_EXPORTS_TRIE` region, when the command
    /// is present and readable.
    pub trie_region: Option<TrieRegion9>,
    /// The dyld-info export region, when a dyld-info
    /// command is present and readable.
    pub dyld_info_region: Option<TrieRegion9>,
    /// The region actually walked, when one was selected
    /// and fits the file.
    pub selected_region: Option<TrieRegion9>,
    pub trie_command_offset: Option<usize>,
    pub dyld_info_command_offset: Option<usize>,
    pub node_count: usize,
    /// Nodes carrying a terminal (valid or not).
    pub terminal_count: usize,
    pub regular_terminals: usize,
    pub weak_terminals: usize,
    pub reexport_terminals: usize,
    pub stub_resolver_terminals: usize,
    pub thread_local_terminals: usize,
    pub absolute_terminals: usize,
    pub max_depth: usize,
    /// Total label bytes over every child edge parsed.
    pub label_bytes: usize,
    /// Trie bytes covered by visited node extents.
    pub reachable_bytes: usize,
    /// Trie bytes no node covers; `None` when the walk
    /// stopped early and reachability cannot be judged.
    pub unreachable_bytes: Option<usize>,
    pub terminals: Vec<ExportTerminal9>,
    pub issues: Vec<ExportsTrieIssue9>,
}

impl ExportsTrieReport9 {
    pub fn is_clean9(&self) -> bool {
        self.issues.is_empty()
    }

    pub fn valid_terminal_count9(&self) -> usize {
        self.terminals.len()
    }

    pub fn terminal9(&self, name: &str) -> Option<&ExportTerminal9> {
        self.terminals.iter().find(|t| t.name == name)
    }

    pub fn export_names9(&self) -> Vec<&str> {
        self.terminals.iter().map(|t| t.name.as_str()).collect()
    }
}

enum UlebRead9 {
    Ok(u64),
    /// Decodable, but the encoding is not minimal.
    NonMinimal(u64),
    Truncated,
    Overflow,
}

/// Read one ULEB128 bounded by `end` (exclusive). At most
/// ten bytes; the tenth may only carry bit 63.
fn read_uleb9(bytes: &[u8], pos: &mut usize, end: usize) -> UlebRead9 {
    let start = *pos;
    let mut value: u64 = 0;
    let mut shift = 0u32;
    loop {
        if *pos >= end || *pos >= bytes.len() {
            return UlebRead9::Truncated;
        }
        let b = bytes[*pos];
        *pos += 1;
        let low = u64::from(b & 0x7f);
        if shift == 63 {
            if b & 0x80 != 0 || low > 1 {
                return UlebRead9::Overflow;
            }
            value |= low << shift;
        } else if shift > 63 {
            return UlebRead9::Overflow;
        } else {
            value |= low << shift;
        }
        if b & 0x80 == 0 {
            // Minimal encodings end on a nonzero group,
            // unless the value is a single zero byte.
            if *pos - start > 1 && low == 0 {
                return UlebRead9::NonMinimal(value);
            }
            return UlebRead9::Ok(value);
        }
        shift += 7;
        if shift > 63 && *pos - start >= 10 {
            return UlebRead9::Overflow;
        }
    }
}

fn check_region9(
    issues: &mut Vec<ExportsTrieIssue9>,
    source: TrieSource9,
    region: TrieRegion9,
    file_len: usize,
    commands_end: u64,
) {
    if region.size == 0 {
        if source == TrieSource9::ExportsTrieCommand {
            issues.push(ExportsTrieIssue9::EmptyRegion { source });
        }
        return;
    }
    if region.offset.checked_add(region.size).is_none() {
        issues.push(ExportsTrieIssue9::RegionOverflow {
            source,
            offset: region.offset,
            size: region.size,
        });
        return;
    }
    let (lo, hi) = region.range9();
    if hi > file_len as u64 {
        issues.push(ExportsTrieIssue9::RegionPastEnd {
            source,
            offset: region.offset,
            size: region.size,
            file_len,
        });
    }
    if lo < MACH_HEADER_SIZE9 {
        issues.push(ExportsTrieIssue9::RegionOverlapsHeader { source });
    }
    if lo < commands_end && hi > MACH_HEADER_SIZE9 {
        issues.push(ExportsTrieIssue9::RegionOverlapsLoadCommands { source });
    }
}

/// Validate the export trie of `data` under the default
/// walk caps.
pub fn validate_exports_trie9(data: &[u8]) -> Result<ExportsTrieReport9, LoaderError> {
    validate_exports_trie_with_limits9(data, TrieLimits9::default9())
}

/// Validate the export trie of `data`: find both trie
/// sources, report the preference and any conflict,
/// validate the commands and regions, then walk the
/// selected trie strictly. The only error is a
/// load-command walk that cannot run.
pub fn validate_exports_trie_with_limits9(
    data: &[u8],
    limits: TrieLimits9,
) -> Result<ExportsTrieReport9, LoaderError> {
    let views = load_commands(data)
        .map_err(|e| meta_err9(format!("load commands do not walk: {e}")))?;
    let mut issues: Vec<ExportsTrieIssue9> = Vec::new();
    let mut offsets: Vec<usize> = Vec::with_capacity(views.len());
    let mut cursor = MACH_HEADER_SIZE9 as usize;
    for view in &views {
        offsets.push(cursor);
        cursor += view.cmdsize as usize;
    }
    let commands_end = cursor as u64;

    let trie_cmds: Vec<usize> = views
        .iter()
        .enumerate()
        .filter(|(_, v)| v.cmd & !LC_REQ_DYLD9 == LC_DYLD_EXPORTS_TRIE9)
        .map(|(i, _)| i)
        .collect();
    let dyld_cmds: Vec<usize> = views
        .iter()
        .enumerate()
        .filter(|(_, v)| {
            let base = v.cmd & !LC_REQ_DYLD9;
            base == LC_DYLD_INFO9 || base == LC_DYLD_INFO_ONLY9
        })
        .map(|(i, _)| i)
        .collect();
    if trie_cmds.len() > 1 {
        issues.push(ExportsTrieIssue9::DuplicateExportsTrieCommand {
            count: trie_cmds.len(),
        });
    }
    if dyld_cmds.len() > 1 {
        issues.push(ExportsTrieIssue9::DuplicateDyldInfoCommand {
            count: dyld_cmds.len(),
        });
    }

    let mut trie_region = None;
    let mut trie_command_offset = None;
    if let Some(&i) = trie_cmds.first() {
        let view = &views[i];
        trie_command_offset = Some(offsets[i]);
        if view.cmdsize < LINKEDIT_DATA_COMMAND_SIZE9 {
            issues.push(ExportsTrieIssue9::ShortExportsTrieCommand {
                command_offset: offsets[i],
                cmdsize: view.cmdsize,
            });
        } else {
            if view.cmdsize > LINKEDIT_DATA_COMMAND_SIZE9 {
                issues.push(ExportsTrieIssue9::OversizedExportsTrieCommand {
                    command_offset: offsets[i],
                    cmdsize: view.cmdsize,
                });
            }
            trie_region = Some(TrieRegion9 {
                offset: u32::from_le_bytes(view.body[0..4].try_into().unwrap()),
                size: u32::from_le_bytes(view.body[4..8].try_into().unwrap()),
            });
        }
    }

    let mut dyld_info_region = None;
    let mut dyld_info_command_offset = None;
    if let Some(&i) = dyld_cmds.first() {
        let view = &views[i];
        dyld_info_command_offset = Some(offsets[i]);
        if view.cmdsize < DYLD_INFO_COMMAND_SIZE9 {
            issues.push(ExportsTrieIssue9::ShortDyldInfoCommand {
                command_offset: offsets[i],
                cmdsize: view.cmdsize,
            });
        } else {
            if view.cmdsize > DYLD_INFO_COMMAND_SIZE9 {
                issues.push(ExportsTrieIssue9::OversizedDyldInfoCommand {
                    command_offset: offsets[i],
                    cmdsize: view.cmdsize,
                });
            }
            dyld_info_region = Some(TrieRegion9 {
                offset: u32::from_le_bytes(view.body[32..36].try_into().unwrap()),
                size: u32::from_le_bytes(view.body[36..40].try_into().unwrap()),
            });
        }
    }

    if let Some(region) = trie_region {
        check_region9(
            &mut issues,
            TrieSource9::ExportsTrieCommand,
            region,
            data.len(),
            commands_end,
        );
    }
    if let Some(region) = dyld_info_region {
        check_region9(
            &mut issues,
            TrieSource9::DyldInfo,
            region,
            data.len(),
            commands_end,
        );
    }
    if let (Some(t), Some(d)) = (trie_region, dyld_info_region) {
        if t.size > 0 && d.size > 0 && t != d {
            issues.push(ExportsTrieIssue9::ConflictingRegions {
                trie_region: t,
                dyld_info_region: d,
            });
        }
    }

    // Selection: a non-empty trie-command region is
    // authoritative even when its bounds are broken (the
    // walk is then skipped); an empty one falls back to
    // the dyld-info range.
    let (source, selected) = match trie_region {
        Some(region) if region.size > 0 => (TrieSource9::ExportsTrieCommand, Some(region)),
        _ => match dyld_info_region {
            Some(region) if region.size > 0 => (TrieSource9::DyldInfo, Some(region)),
            _ => (TrieSource9::None, None),
        },
    };

    let mut report = ExportsTrieReport9 {
        source,
        trie_region,
        dyld_info_region,
        selected_region: None,
        trie_command_offset,
        dyld_info_command_offset,
        node_count: 0,
        terminal_count: 0,
        regular_terminals: 0,
        weak_terminals: 0,
        reexport_terminals: 0,
        stub_resolver_terminals: 0,
        thread_local_terminals: 0,
        absolute_terminals: 0,
        max_depth: 0,
        label_bytes: 0,
        reachable_bytes: 0,
        unreachable_bytes: None,
        terminals: Vec::new(),
        issues,
    };

    let Some(region) = selected else {
        return Ok(report);
    };
    let Some(trie) = region.bytes9(data) else {
        // Bounds issues already recorded; nothing to walk.
        return Ok(report);
    };
    report.selected_region = Some(region);
    walk_trie9(trie, limits, &mut report);
    Ok(report)
}

struct Frame9 {
    offset: usize,
    prefix: String,
    depth: usize,
}

/// Parse one terminal payload inside `[start, end)`.
/// Returns the terminal when the payload validates
/// exactly; issues are appended either way.
fn parse_terminal9(
    trie: &[u8],
    node_offset: usize,
    start: usize,
    end: usize,
    name: &str,
    issues: &mut Vec<ExportsTrieIssue9>,
) -> Option<ExportTerminal9> {
    let mut pos = start;
    let read_field = |pos: &mut usize,
                      context: &'static str,
                      issues: &mut Vec<ExportsTrieIssue9>|
     -> Option<u64> {
        let at = *pos;
        match read_uleb9(trie, pos, end) {
            UlebRead9::Ok(v) => Some(v),
            UlebRead9::NonMinimal(v) => {
                issues.push(ExportsTrieIssue9::BadUleb {
                    node_offset,
                    offset: at,
                    context,
                });
                // A non-minimal field makes the terminal
                // malformed even though the value decodes.
                let _ = v;
                None
            }
            UlebRead9::Truncated => {
                issues.push(ExportsTrieIssue9::TerminalPayloadTruncated {
                    node_offset,
                    context,
                });
                None
            }
            UlebRead9::Overflow => {
                issues.push(ExportsTrieIssue9::BadUleb {
                    node_offset,
                    offset: at,
                    context,
                });
                None
            }
        }
    };

    let flags = read_field(&mut pos, "terminal flags", issues)?;
    let kind_bits = flags & EXPORT_KIND_MASK9;
    let unknown_bits = flags & !EXPORT_KNOWN_FLAGS9;
    let weak = flags & EXPORT_WEAK_DEFINITION9 != 0;
    let reexport = flags & EXPORT_REEXPORT9 != 0;
    let stub = flags & EXPORT_STUB_AND_RESOLVER9 != 0;
    if kind_bits == 3 {
        issues.push(ExportsTrieIssue9::InvalidTerminalKind { node_offset, flags });
        return None;
    }
    if unknown_bits != 0 {
        issues.push(ExportsTrieIssue9::UnknownFlagBits {
            node_offset,
            flags,
            unknown_bits,
        });
        return None;
    }
    if reexport && stub {
        issues.push(ExportsTrieIssue9::ReexportStubConflict { node_offset, flags });
        return None;
    }
    let kind = match kind_bits {
        EXPORT_KIND_THREAD_LOCAL9 => ExportTerminalKind9::ThreadLocal,
        EXPORT_KIND_ABSOLUTE9 => ExportTerminalKind9::Absolute,
        _ => ExportTerminalKind9::Regular,
    };

    let mut address = None;
    let mut reexport_ordinal = None;
    let mut imported_name = None;
    let mut stub_off = None;
    let mut resolver = None;
    if reexport {
        reexport_ordinal = Some(read_field(&mut pos, "reexport ordinal", issues)?);
        let name_start = pos;
        let Some(nul) = trie[pos..end].iter().position(|b| *b == 0) else {
            issues.push(ExportsTrieIssue9::ImportedNameUnterminated { node_offset });
            return None;
        };
        let name_bytes = &trie[name_start..name_start + nul];
        if std::str::from_utf8(name_bytes).is_err() {
            issues.push(ExportsTrieIssue9::NonUtf8Text {
                node_offset,
                context: "imported name",
            });
        }
        imported_name = Some(String::from_utf8_lossy(name_bytes).into_owned());
        pos = name_start + nul + 1;
    } else if stub {
        stub_off = Some(read_field(&mut pos, "stub offset", issues)?);
        resolver = Some(read_field(&mut pos, "resolver offset", issues)?);
    } else {
        address = Some(read_field(&mut pos, "symbol address", issues)?);
    }
    if pos < end {
        issues.push(ExportsTrieIssue9::TerminalPayloadExtraBytes {
            node_offset,
            extra: end - pos,
        });
        return None;
    }
    Some(ExportTerminal9 {
        name: name.to_string(),
        flags,
        kind,
        weak_definition: weak,
        address,
        reexport_ordinal,
        imported_name,
        stub: stub_off,
        resolver,
        node_offset,
    })
}

fn walk_trie9(trie: &[u8], limits: TrieLimits9, report: &mut ExportsTrieReport9) {
    let mut visited: HashSet<usize> = HashSet::new();
    let mut extents: Vec<(usize, usize)> = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();
    // Set when exploration stopped somewhere, so
    // unreachable-byte accounting would be unsound.
    let mut incomplete = false;
    visited.insert(0);
    let mut stack: Vec<Frame9> = vec![Frame9 {
        offset: 0,
        prefix: String::new(),
        depth: 0,
    }];

    while let Some(frame) = stack.pop() {
        if report.node_count >= limits.max_nodes {
            report.issues.push(ExportsTrieIssue9::NodeCapExceeded {
                limit: limits.max_nodes,
            });
            incomplete = true;
            break;
        }
        report.node_count += 1;
        report.max_depth = report.max_depth.max(frame.depth);
        let node_offset = frame.offset;
        let mut pos = node_offset;

        let size_at = pos;
        let terminal_size = match read_uleb9(trie, &mut pos, trie.len()) {
            UlebRead9::Ok(v) => v,
            UlebRead9::NonMinimal(v) => {
                report.issues.push(ExportsTrieIssue9::BadUleb {
                    node_offset,
                    offset: size_at,
                    context: "terminal size",
                });
                v
            }
            UlebRead9::Truncated | UlebRead9::Overflow => {
                report.issues.push(ExportsTrieIssue9::BadUleb {
                    node_offset,
                    offset: size_at,
                    context: "terminal size",
                });
                incomplete = true;
                extents.push((node_offset, pos));
                continue;
            }
        };
        let Some(terminal_end) = pos.checked_add(terminal_size as usize).filter(|end| {
            terminal_size <= (trie.len() - pos) as u64 && *end <= trie.len()
        }) else {
            report.issues.push(ExportsTrieIssue9::TerminalPastEnd {
                node_offset,
                terminal_size,
                trie_len: trie.len(),
            });
            incomplete = true;
            extents.push((node_offset, pos));
            continue;
        };

        if terminal_size > 0 {
            report.terminal_count += 1;
            if frame.prefix.is_empty() {
                report
                    .issues
                    .push(ExportsTrieIssue9::EmptyExportName { node_offset });
            }
            if let Some(terminal) = parse_terminal9(
                trie,
                node_offset,
                pos,
                terminal_end,
                &frame.prefix,
                &mut report.issues,
            ) {
                if !seen_names.insert(terminal.name.clone()) {
                    report.issues.push(ExportsTrieIssue9::DuplicateExportName {
                        name: terminal.name.clone(),
                    });
                }
                if terminal.weak_definition {
                    report.weak_terminals += 1;
                }
                if terminal.is_reexport9() {
                    report.reexport_terminals += 1;
                } else if terminal.is_stub_and_resolver9() {
                    report.stub_resolver_terminals += 1;
                } else {
                    match terminal.kind {
                        ExportTerminalKind9::Regular => report.regular_terminals += 1,
                        ExportTerminalKind9::ThreadLocal => {
                            report.thread_local_terminals += 1
                        }
                        ExportTerminalKind9::Absolute => report.absolute_terminals += 1,
                    }
                }
                report.terminals.push(terminal);
            }
        }
        pos = terminal_end;

        if pos >= trie.len() {
            report
                .issues
                .push(ExportsTrieIssue9::MissingChildCount { node_offset });
            incomplete = true;
            extents.push((node_offset, pos));
            continue;
        }
        let child_count = trie[pos] as usize;
        pos += 1;

        let mut labels_seen: HashSet<Vec<u8>> = HashSet::new();
        let mut children: Vec<Frame9> = Vec::new();
        let mut node_complete = true;
        for child_index in 0..child_count {
            let label_start = pos;
            let Some(nul) = trie[pos..].iter().position(|b| *b == 0) else {
                report.issues.push(ExportsTrieIssue9::UnterminatedLabel {
                    node_offset,
                    child_index,
                });
                incomplete = true;
                node_complete = false;
                break;
            };
            let label = &trie[label_start..label_start + nul];
            pos = label_start + nul + 1;
            report.label_bytes += label.len();
            if label.is_empty() {
                report.issues.push(ExportsTrieIssue9::EmptyLabel {
                    node_offset,
                    child_index,
                });
            }
            if !labels_seen.insert(label.to_vec()) {
                report.issues.push(ExportsTrieIssue9::DuplicateSiblingLabel {
                    node_offset,
                    label: String::from_utf8_lossy(label).into_owned(),
                });
            }
            if std::str::from_utf8(label).is_err() {
                report.issues.push(ExportsTrieIssue9::NonUtf8Text {
                    node_offset,
                    context: "edge label",
                });
            }
            let offset_at = pos;
            let child_offset = match read_uleb9(trie, &mut pos, trie.len()) {
                UlebRead9::Ok(v) => v,
                UlebRead9::NonMinimal(v) => {
                    report.issues.push(ExportsTrieIssue9::BadUleb {
                        node_offset,
                        offset: offset_at,
                        context: "child offset",
                    });
                    v
                }
                UlebRead9::Truncated | UlebRead9::Overflow => {
                    report.issues.push(ExportsTrieIssue9::BadUleb {
                        node_offset,
                        offset: offset_at,
                        context: "child offset",
                    });
                    incomplete = true;
                    node_complete = false;
                    break;
                }
            };
            if child_offset >= trie.len() as u64 {
                report.issues.push(ExportsTrieIssue9::ChildOffsetOutOfRange {
                    node_offset,
                    child_index,
                    child_offset,
                    trie_len: trie.len(),
                });
                incomplete = true;
                continue;
            }
            let child_offset = child_offset as usize;
            if visited.contains(&child_offset) {
                report.issues.push(ExportsTrieIssue9::ChildRevisitsNode {
                    node_offset,
                    child_index,
                    child_offset,
                });
                incomplete = true;
                continue;
            }
            if extents
                .iter()
                .any(|(start, end)| child_offset > *start && child_offset < *end)
            {
                report.issues.push(ExportsTrieIssue9::ChildOffsetInsideNode {
                    node_offset,
                    child_index,
                    child_offset,
                });
                incomplete = true;
                continue;
            }
            if frame.depth + 1 > limits.max_depth {
                report.issues.push(ExportsTrieIssue9::DepthCapExceeded {
                    node_offset: child_offset,
                    depth: frame.depth + 1,
                });
                incomplete = true;
                continue;
            }
            visited.insert(child_offset);
            let mut prefix = frame.prefix.clone();
            prefix.push_str(&String::from_utf8_lossy(label));
            children.push(Frame9 {
                offset: child_offset,
                prefix,
                depth: frame.depth + 1,
            });
        }
        let _ = node_complete;
        extents.push((node_offset, pos));
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }

    // Reachable coverage: union of visited node extents.
    extents.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in extents {
        match merged.last_mut() {
            Some((_, last_end)) if start <= *last_end => {
                *last_end = (*last_end).max(end);
            }
            _ => merged.push((start, end)),
        }
    }
    report.reachable_bytes = merged.iter().map(|(s, e)| e - s).sum();
    if !incomplete {
        let mut gaps: Vec<(usize, usize)> = Vec::new();
        let mut cursor = 0usize;
        for (start, end) in &merged {
            if *start > cursor {
                gaps.push((cursor, *start));
            }
            cursor = cursor.max(*end);
        }
        if cursor < trie.len() {
            gaps.push((cursor, trie.len()));
        }
        report.unreachable_bytes = Some(gaps.iter().map(|(s, e)| e - s).sum());
        for (start, end) in gaps {
            report.issues.push(ExportsTrieIssue9::UnreachableTrieBytes {
                offset: start,
                size: end - start,
            });
        }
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

    fn push_uleb(out: &mut Vec<u8>, mut v: u64) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                return;
            }
        }
    }

    fn uleb_len(v: u64) -> usize {
        let mut n = 1;
        let mut rest = v >> 7;
        while rest != 0 {
            n += 1;
            rest >>= 7;
        }
        n
    }

    fn push_cstr(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(s.as_bytes());
        out.push(0);
    }

    fn header9(ncmds: u32, sizeofcmds: u32) -> Vec<u8> {
        let mut out = Vec::new();
        push32(&mut out, 0xfeed_facf);
        push32(&mut out, 0x0100_000c);
        push32(&mut out, 0);
        push32(&mut out, 6); // MH_DYLIB
        push32(&mut out, ncmds);
        push32(&mut out, sizeofcmds);
        push32(&mut out, 0);
        push32(&mut out, 0);
        out
    }

    // ------------------------- trie builder -------------------------

    struct NodeSpec9 {
        /// Terminal payload bytes (flags + fields), empty
        /// for a non-terminal node.
        terminal: Vec<u8>,
        /// (label, child node index).
        children: Vec<(String, usize)>,
    }

    fn terminal_payload9(flags: u64, fields: &[u64], imported: Option<&str>) -> Vec<u8> {
        let mut out = Vec::new();
        push_uleb(&mut out, flags);
        for field in fields {
            push_uleb(&mut out, *field);
        }
        if let Some(name) = imported {
            push_cstr(&mut out, name);
        }
        out
    }

    fn leaf9(flags: u64, fields: &[u64], imported: Option<&str>) -> NodeSpec9 {
        NodeSpec9 {
            terminal: terminal_payload9(flags, fields, imported),
            children: Vec::new(),
        }
    }

    /// Lay nodes out in index order; offsets settle by
    /// fixed-point iteration over the child-offset ULEB
    /// lengths.
    fn build_trie9(nodes: &[NodeSpec9]) -> Vec<u8> {
        let node_len = |node: &NodeSpec9, offsets: &[usize]| -> usize {
            let mut len = uleb_len(node.terminal.len() as u64) + node.terminal.len() + 1;
            for (label, child) in &node.children {
                len += label.len() + 1 + uleb_len(offsets[*child] as u64);
            }
            len
        };
        let mut offsets = vec![0usize; nodes.len()];
        loop {
            let mut next = Vec::with_capacity(nodes.len());
            let mut cursor = 0usize;
            for node in nodes {
                next.push(cursor);
                cursor += node_len(node, &offsets);
            }
            if next == offsets {
                break;
            }
            offsets = next;
        }
        let mut out = Vec::new();
        for node in nodes {
            push_uleb(&mut out, node.terminal.len() as u64);
            out.extend_from_slice(&node.terminal);
            out.push(node.children.len() as u8);
            for (label, child) in &node.children {
                push_cstr(&mut out, label);
                push_uleb(&mut out, offsets[*child] as u64);
            }
        }
        out
    }

    /// Root with six leaves: regular, weak, reexport,
    /// stub/resolver, thread-local, absolute.
    fn rich_trie9() -> Vec<u8> {
        let nodes = vec![
            NodeSpec9 {
                terminal: Vec::new(),
                children: vec![
                    ("_answer".to_string(), 1),
                    ("_weak".to_string(), 2),
                    ("_fwd".to_string(), 3),
                    ("_stubbed".to_string(), 4),
                    ("_tls".to_string(), 5),
                    ("_abs".to_string(), 6),
                ],
            },
            leaf9(0, &[0x100], None),
            leaf9(EXPORT_WEAK_DEFINITION9, &[0x200], None),
            leaf9(EXPORT_REEXPORT9, &[1], Some("_real")),
            leaf9(EXPORT_STUB_AND_RESOLVER9, &[0x300, 0x400], None),
            leaf9(EXPORT_KIND_THREAD_LOCAL9, &[0x500], None),
            leaf9(EXPORT_KIND_ABSOLUTE9, &[0x600], None),
        ];
        build_trie9(&nodes)
    }

    fn trie_command9(offset: u32, size: u32) -> Vec<u8> {
        let mut out = Vec::new();
        push32(&mut out, LC_DYLD_EXPORTS_TRIE9 | LC_REQ_DYLD9);
        push32(&mut out, LINKEDIT_DATA_COMMAND_SIZE9);
        push32(&mut out, offset);
        push32(&mut out, size);
        out
    }

    fn dyld_info_command9(export_off: u32, export_size: u32) -> Vec<u8> {
        let mut out = Vec::new();
        push32(&mut out, LC_DYLD_INFO_ONLY9 | LC_REQ_DYLD9);
        push32(&mut out, DYLD_INFO_COMMAND_SIZE9);
        for _ in 0..4 {
            push32(&mut out, 0);
            push32(&mut out, 0);
        }
        push32(&mut out, export_off);
        push32(&mut out, export_size);
        out
    }

    /// Mach-O carrying `trie` behind one trie command.
    fn macho_with_trie9(trie: &[u8]) -> Vec<u8> {
        let sizeofcmds = LINKEDIT_DATA_COMMAND_SIZE9;
        let trie_off = 32 + sizeofcmds;
        let mut out = header9(1, sizeofcmds);
        out.extend_from_slice(&trie_command9(trie_off, trie.len() as u32));
        out.extend_from_slice(trie);
        out
    }

    fn validate9(trie: &[u8]) -> ExportsTrieReport9 {
        validate_exports_trie9(&macho_with_trie9(trie)).expect("validation runs")
    }

    // ------------------------- notes -------------------------

    fn note_command9(owner_field: &[u8; 16], offset: u64, size: u64) -> Vec<u8> {
        let mut out = Vec::new();
        push32(&mut out, LC_NOTE9);
        push32(&mut out, NOTE_COMMAND_SIZE9);
        out.extend_from_slice(owner_field);
        push64(&mut out, offset);
        push64(&mut out, size);
        out
    }

    fn owner_field9(owner: &str) -> [u8; 16] {
        let mut field = [0u8; 16];
        field[..owner.len()].copy_from_slice(owner.as_bytes());
        field
    }

    /// Mach-O with the given note commands and payload
    /// bytes appended after the commands. Payload offsets
    /// in the commands are the caller's job; the payload
    /// area starts at `32 + 40 * commands.len()`.
    fn macho_with_notes9(commands: &[Vec<u8>], payload: &[u8]) -> Vec<u8> {
        let sizeofcmds: u32 = commands.iter().map(|c| c.len() as u32).sum();
        let mut out = header9(commands.len() as u32, sizeofcmds);
        for cmd in commands {
            out.extend_from_slice(cmd);
        }
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn valid_notes_classify_and_look_up() {
        let payload_base = 32 + 40 * 3;
        let commands = vec![
            note_command9(&owner_field9("ld"), payload_base, 4),
            note_command9(&owner_field9("__LLVM"), payload_base + 4, 3),
            note_command9(&owner_field9("acme"), payload_base + 7, 2),
        ];
        let data = macho_with_notes9(&commands, b"abcdXYZ12");
        let report = parse_notes9(&data).expect("notes parse");
        assert!(report.is_clean9(), "{:?}", report.issues);
        assert_eq!(report.notes.len(), 3);
        assert_eq!(report.notes[0].owner_kind, NoteOwnerKind9::Linker);
        assert_eq!(report.notes[0].command_offset, 32);
        assert_eq!(report.notes[1].owner_kind, NoteOwnerKind9::Llvm);
        assert_eq!(report.notes[2].owner_kind, NoteOwnerKind9::Unknown);
        assert_eq!(report.notes[2].owner, "acme");
        assert_eq!(report.total_payload_bytes, 9);
        assert_eq!(report.count_by_owner9("__LLVM"), 1);
        assert_eq!(report.notes_by_owner9("ld").len(), 1);
        assert_eq!(report.payload_for_owner9(&data, "ld"), Some(b"abcd".as_slice()));
        assert_eq!(report.payload_for_owner9(&data, "acme"), Some(b"12".as_slice()));
        assert_eq!(report.payload_for_owner9(&data, "dyld"), None);
        assert_eq!(classify_note_owner9("dyld"), NoteOwnerKind9::Dyld);
    }

    #[test]
    fn no_notes_is_clean() {
        let data = macho_with_trie9(&rich_trie9());
        let report = parse_notes9(&data).expect("notes parse");
        assert!(report.is_clean9());
        assert!(report.notes.is_empty());
        assert_eq!(report.total_payload_bytes, 0);
        assert!(parse_notes9(b"tiny").is_err());
    }

    #[test]
    fn malformed_owners_are_issues_not_errors() {
        let payload_base = 32 + 40 * 3;
        let mut junk_padding = owner_field9("ld");
        junk_padding[5] = 0x41;
        let mut non_printable = owner_field9("ld");
        non_printable[1] = 0x01;
        let commands = vec![
            note_command9(&[0u8; 16], payload_base, 1),
            note_command9(&junk_padding, payload_base + 1, 1),
            note_command9(&non_printable, payload_base + 2, 1),
        ];
        let data = macho_with_notes9(&commands, b"abc");
        let report = parse_notes9(&data).expect("notes parse");
        assert_eq!(report.notes.len(), 3);
        assert!(report.issues.iter().any(|i| matches!(
            i,
            NoteIssue9::EmptyOwner { command_index: 0, .. }
        )));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            NoteIssue9::NonzeroOwnerPadding { command_index: 1, .. }
        )));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            NoteIssue9::NonPrintableOwner { command_index: 2, byte: 0x01, .. }
        )));
        // The valid payloads still resolve.
        assert_eq!(report.total_payload_bytes, 3);
    }

    #[test]
    fn short_and_oversized_note_commands() {
        // Short: cmdsize 24, body holds owner + half the
        // range fields, so no note is produced.
        let mut short = Vec::new();
        push32(&mut short, LC_NOTE9);
        push32(&mut short, 24);
        short.extend_from_slice(&owner_field9("ld"));
        // Oversized: cmdsize 48 with 8 pad bytes; fields
        // still read.
        let payload_base = 32 + 24 + 48;
        let mut oversized = Vec::new();
        push32(&mut oversized, LC_NOTE9);
        push32(&mut oversized, 48);
        oversized.extend_from_slice(&owner_field9("dyld"));
        push64(&mut oversized, payload_base);
        push64(&mut oversized, 2);
        push64(&mut oversized, 0);
        let data = macho_with_notes9(&[short, oversized], b"hi");
        let report = parse_notes9(&data).expect("notes parse");
        assert!(report.issues.iter().any(|i| matches!(
            i,
            NoteIssue9::ShortCommand { command_index: 0, cmdsize: 24, .. }
        )));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            NoteIssue9::OversizedCommand { command_index: 1, cmdsize: 48, .. }
        )));
        assert_eq!(report.notes.len(), 1);
        assert_eq!(report.notes[0].owner_kind, NoteOwnerKind9::Dyld);
        assert_eq!(report.payload_for_owner9(&data, "dyld"), Some(b"hi".as_slice()));
    }

    #[test]
    fn payload_bounds_duplicates_and_overlaps() {
        let payload_base = 32 + 40 * 5;
        let commands = vec![
            note_command9(&owner_field9("ld"), payload_base, 4),
            // Duplicate owner + range.
            note_command9(&owner_field9("ld"), payload_base, 4),
            // Overlaps the first two, different owner.
            note_command9(&owner_field9("dyld"), payload_base + 2, 4),
            // Past EOF.
            note_command9(&owner_field9("acme"), payload_base + 100, 4),
            // Overflows u64.
            note_command9(&owner_field9("acme"), u64::MAX - 1, 10),
        ];
        let data = macho_with_notes9(&commands, b"abcdefgh");
        let report = parse_notes9(&data).expect("notes parse");
        assert!(report.issues.iter().any(|i| matches!(
            i,
            NoteIssue9::DuplicateNote { first_index: 0, second_index: 1, owner } if owner == "ld"
        )));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            NoteIssue9::OverlappingPayloads { first_index: 0, second_index: 2 }
        )));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            NoteIssue9::PayloadPastEnd { command_index: 3, .. }
        )));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            NoteIssue9::PayloadOverflow { command_index: 4, .. }
        )));
        // Only the three in-file payloads count, and the
        // invalid-range owner yields no bytes.
        assert_eq!(report.total_payload_bytes, 12);
        assert_eq!(report.payload_for_owner9(&data, "acme"), None);
        assert_eq!(report.notes[3].payload9(&data), None);
    }

    // ------------------------- export trie -------------------------

    #[test]
    fn valid_trie_counts_every_terminal_kind() {
        let report = validate9(&rich_trie9());
        assert!(report.is_clean9(), "{:?}", report.issues);
        assert_eq!(report.source, TrieSource9::ExportsTrieCommand);
        assert_eq!(report.node_count, 7);
        assert_eq!(report.terminal_count, 6);
        assert_eq!(report.valid_terminal_count9(), 6);
        assert_eq!(report.regular_terminals, 2); // _answer + weak _weak
        assert_eq!(report.weak_terminals, 1);
        assert_eq!(report.reexport_terminals, 1);
        assert_eq!(report.stub_resolver_terminals, 1);
        assert_eq!(report.thread_local_terminals, 1);
        assert_eq!(report.absolute_terminals, 1);
        assert_eq!(report.max_depth, 1);
        assert_eq!(report.label_bytes, 7 + 5 + 4 + 8 + 4 + 4);
        assert_eq!(report.unreachable_bytes, Some(0));
        let answer = report.terminal9("_answer").expect("terminal");
        assert_eq!(answer.address, Some(0x100));
        let fwd = report.terminal9("_fwd").expect("terminal");
        assert_eq!(fwd.reexport_ordinal, Some(1));
        assert_eq!(fwd.lookup_name9(), "_real");
        let stubbed = report.terminal9("_stubbed").expect("terminal");
        assert_eq!(stubbed.stub, Some(0x300));
        assert_eq!(stubbed.resolver, Some(0x400));
        assert_eq!(report.terminal9("_tls").unwrap().kind, ExportTerminalKind9::ThreadLocal);
        assert_eq!(report.terminal9("_abs").unwrap().kind, ExportTerminalKind9::Absolute);
        assert_eq!(report.export_names9().len(), 6);
    }

    #[test]
    fn dyld_info_fallback_and_conflicting_ranges() {
        let trie = rich_trie9();
        let sizeofcmds = LINKEDIT_DATA_COMMAND_SIZE9 + DYLD_INFO_COMMAND_SIZE9;
        let trie_off = 32 + sizeofcmds;
        // Both sources, different ranges: conflict, trie wins.
        let mut out = header9(2, sizeofcmds);
        out.extend_from_slice(&trie_command9(trie_off, trie.len() as u32));
        out.extend_from_slice(&dyld_info_command9(trie_off + 8, 16));
        out.extend_from_slice(&trie);
        let report = validate_exports_trie9(&out).expect("validation runs");
        assert_eq!(report.source, TrieSource9::ExportsTrieCommand);
        assert!(report.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::ConflictingRegions { .. }
        )));
        assert_eq!(report.valid_terminal_count9(), 6);

        // Dyld-info only: fallback source walks.
        let mut out = header9(1, DYLD_INFO_COMMAND_SIZE9);
        out.extend_from_slice(&dyld_info_command9(
            32 + DYLD_INFO_COMMAND_SIZE9,
            trie.len() as u32,
        ));
        out.extend_from_slice(&trie);
        let report = validate_exports_trie9(&out).expect("validation runs");
        assert_eq!(report.source, TrieSource9::DyldInfo);
        assert!(report.is_clean9(), "{:?}", report.issues);
        assert_eq!(report.valid_terminal_count9(), 6);

        // Empty trie command falls back, with the emptiness
        // reported.
        let mut out = header9(2, sizeofcmds);
        out.extend_from_slice(&trie_command9(trie_off, 0));
        out.extend_from_slice(&dyld_info_command9(trie_off, trie.len() as u32));
        out.extend_from_slice(&trie);
        let report = validate_exports_trie9(&out).expect("validation runs");
        assert_eq!(report.source, TrieSource9::DyldInfo);
        assert!(report.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::EmptyRegion { source: TrieSource9::ExportsTrieCommand }
        )));
        assert_eq!(report.valid_terminal_count9(), 6);
    }

    #[test]
    fn duplicate_and_short_trie_commands() {
        let trie = rich_trie9();
        let sizeofcmds = LINKEDIT_DATA_COMMAND_SIZE9 * 2;
        let trie_off = 32 + sizeofcmds;
        let mut out = header9(2, sizeofcmds);
        out.extend_from_slice(&trie_command9(trie_off, trie.len() as u32));
        out.extend_from_slice(&trie_command9(trie_off, trie.len() as u32));
        out.extend_from_slice(&trie);
        let report = validate_exports_trie9(&out).expect("validation runs");
        assert!(report.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::DuplicateExportsTrieCommand { count: 2 }
        )));
        assert_eq!(report.valid_terminal_count9(), 6);

        // Short command: cmdsize 8, no region at all.
        let mut out = header9(1, 8);
        push32(&mut out, LC_DYLD_EXPORTS_TRIE9 | LC_REQ_DYLD9);
        push32(&mut out, 8);
        let report = validate_exports_trie9(&out).expect("validation runs");
        assert_eq!(report.source, TrieSource9::None);
        assert!(report.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::ShortExportsTrieCommand { cmdsize: 8, .. }
        )));
        assert_eq!(report.node_count, 0);
    }

    #[test]
    fn region_bounds_and_overlap_issues() {
        // Region spanning the header and the load commands.
        let mut out = header9(1, LINKEDIT_DATA_COMMAND_SIZE9);
        out.extend_from_slice(&trie_command9(16, 24));
        out.extend_from_slice(&rich_trie9());
        let report = validate_exports_trie9(&out).expect("validation runs");
        assert!(report.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::RegionOverlapsHeader { .. }
        )));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::RegionOverlapsLoadCommands { .. }
        )));

        // Region past EOF: no walk.
        let mut out = header9(1, LINKEDIT_DATA_COMMAND_SIZE9);
        out.extend_from_slice(&trie_command9(4096, 64));
        let report = validate_exports_trie9(&out).expect("validation runs");
        assert!(report.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::RegionPastEnd { .. }
        )));
        assert_eq!(report.node_count, 0);
        assert!(report.selected_region.is_none());

        // Region overflowing u32.
        let mut out = header9(1, LINKEDIT_DATA_COMMAND_SIZE9);
        out.extend_from_slice(&trie_command9(u32::MAX - 3, 16));
        let report = validate_exports_trie9(&out).expect("validation runs");
        assert!(report.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::RegionOverflow { .. }
        )));
    }

    #[test]
    fn cycle_and_out_of_range_children() {
        // Root child points back at the root.
        let cycle = vec![0u8, 1, b'a', 0, 0];
        let report = validate9(&cycle);
        assert!(report.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::ChildRevisitsNode { child_offset: 0, .. }
        )));
        assert_eq!(report.node_count, 1);
        assert_eq!(report.unreachable_bytes, None);

        // Child offset beyond the trie.
        let oor = vec![0u8, 1, b'a', 0, 100];
        let report = validate9(&oor);
        assert!(report.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::ChildOffsetOutOfRange { child_offset: 100, .. }
        )));
    }

    #[test]
    fn duplicate_and_empty_sibling_labels() {
        let nodes = vec![
            NodeSpec9 {
                terminal: Vec::new(),
                children: vec![("a".to_string(), 1), ("a".to_string(), 2)],
            },
            leaf9(0, &[0x10], None),
            leaf9(0, &[0x20], None),
        ];
        let report = validate9(&build_trie9(&nodes));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::DuplicateSiblingLabel { label, .. } if label == "a"
        )));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::DuplicateExportName { name } if name == "a"
        )));

        // Empty label: root child with an empty edge label.
        let nodes = vec![
            NodeSpec9 {
                terminal: Vec::new(),
                children: vec![("".to_string(), 1)],
            },
            leaf9(0, &[0x10], None),
        ];
        let report = validate9(&build_trie9(&nodes));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::EmptyLabel { .. }
        )));
    }

    #[test]
    fn bad_terminal_payloads_are_rejected_exactly() {
        let cases: Vec<(Vec<u8>, &str)> = vec![
            // Kind bits 3.
            (terminal_payload9(3, &[0x10], None), "kind"),
            // Unknown flag bit 0x20.
            (terminal_payload9(0x20, &[0x10], None), "unknown"),
            // Reexport + stub together.
            (
                terminal_payload9(EXPORT_REEXPORT9 | EXPORT_STUB_AND_RESOLVER9, &[1], Some("_x")),
                "conflict",
            ),
            // Regular terminal missing its address.
            (terminal_payload9(0, &[], None), "truncated"),
            // Stub terminal missing its resolver.
            (terminal_payload9(EXPORT_STUB_AND_RESOLVER9, &[0x10], None), "truncated"),
            // Reexport imported name without a terminator:
            // hand-built below.
            (Vec::new(), "unterminated"),
            // Extra byte after the address.
            ({
                let mut p = terminal_payload9(0, &[0x10], None);
                p.push(0x7f);
                p
            }, "extra"),
        ];
        for (payload, tag) in cases {
            let payload = if tag == "unterminated" {
                let mut p = Vec::new();
                push_uleb(&mut p, EXPORT_REEXPORT9);
                push_uleb(&mut p, 1);
                p.extend_from_slice(b"_real"); // no NUL
                p
            } else {
                payload
            };
            let nodes = vec![
                NodeSpec9 {
                    terminal: Vec::new(),
                    children: vec![("_x".to_string(), 1)],
                },
                NodeSpec9 {
                    terminal: payload,
                    children: Vec::new(),
                },
            ];
            let report = validate9(&build_trie9(&nodes));
            assert_eq!(report.valid_terminal_count9(), 0, "case {tag}: {:?}", report.issues);
            assert_eq!(report.terminal_count, 1, "case {tag}");
            let matched = match tag {
                "kind" => report.issues.iter().any(|i| matches!(
                    i,
                    ExportsTrieIssue9::InvalidTerminalKind { flags: 3, .. }
                )),
                "unknown" => report.issues.iter().any(|i| matches!(
                    i,
                    ExportsTrieIssue9::UnknownFlagBits { unknown_bits: 0x20, .. }
                )),
                "conflict" => report.issues.iter().any(|i| matches!(
                    i,
                    ExportsTrieIssue9::ReexportStubConflict { .. }
                )),
                "truncated" => report.issues.iter().any(|i| matches!(
                    i,
                    ExportsTrieIssue9::TerminalPayloadTruncated { .. }
                )),
                "unterminated" => report.issues.iter().any(|i| matches!(
                    i,
                    ExportsTrieIssue9::ImportedNameUnterminated { .. }
                )),
                "extra" => report.issues.iter().any(|i| matches!(
                    i,
                    ExportsTrieIssue9::TerminalPayloadExtraBytes { extra: 1, .. }
                )),
                _ => unreachable!(),
            };
            assert!(matched, "case {tag}: {:?}", report.issues);
        }
    }

    #[test]
    fn bad_ulebs_and_missing_child_count() {
        // Terminal size ULEB overflows: ten 0xff bytes then
        // a terminator would need an eleventh byte.
        let mut trie = vec![0xffu8; 10];
        trie.push(0x01);
        let report = validate9(&trie);
        assert!(report.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::BadUleb { context: "terminal size", .. }
        )));

        // Non-minimal terminal size (0x80 0x00 = 0), then a
        // child count of 0: the walk proceeds but flags it.
        let trie = vec![0x80, 0x00, 0x00];
        let report = validate9(&trie);
        assert!(report.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::BadUleb { context: "terminal size", .. }
        )));
        assert_eq!(report.node_count, 1);

        // Node ends right after its terminal: no child
        // count byte.
        let mut trie = Vec::new();
        let payload = terminal_payload9(0, &[0x10], None);
        push_uleb(&mut trie, payload.len() as u64);
        trie.extend_from_slice(&payload);
        let report = validate9(&trie);
        assert!(report.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::MissingChildCount { .. }
        )));
        // The root terminal is also an empty export name.
        assert!(report.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::EmptyExportName { .. }
        )));
        assert_eq!(report.valid_terminal_count9(), 1);

        // Terminal size past the trie.
        let trie = vec![0x40, 0x00];
        let report = validate9(&trie);
        assert!(report.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::TerminalPastEnd { terminal_size: 0x40, .. }
        )));
    }

    #[test]
    fn depth_and_node_caps_stop_descent() {
        // Chain a -> b -> c -> leaf.
        let nodes = vec![
            NodeSpec9 {
                terminal: Vec::new(),
                children: vec![("a".to_string(), 1)],
            },
            NodeSpec9 {
                terminal: Vec::new(),
                children: vec![("b".to_string(), 2)],
            },
            NodeSpec9 {
                terminal: Vec::new(),
                children: vec![("c".to_string(), 3)],
            },
            leaf9(0, &[0x10], None),
        ];
        let trie = build_trie9(&nodes);
        let data = macho_with_trie9(&trie);

        let shallow = validate_exports_trie_with_limits9(
            &data,
            TrieLimits9 {
                max_nodes: 100,
                max_depth: 1,
            },
        )
        .expect("validation runs");
        assert!(shallow.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::DepthCapExceeded { depth: 2, .. }
        )));
        assert_eq!(shallow.valid_terminal_count9(), 0);

        let capped = validate_exports_trie_with_limits9(
            &data,
            TrieLimits9 {
                max_nodes: 2,
                max_depth: 100,
            },
        )
        .expect("validation runs");
        assert!(capped.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::NodeCapExceeded { limit: 2 }
        )));
        assert_eq!(capped.node_count, 2);

        let full = validate_exports_trie9(&data).expect("validation runs");
        assert!(full.is_clean9(), "{:?}", full.issues);
        assert_eq!(full.max_depth, 3);
        assert_eq!(full.terminal9("abc").unwrap().address, Some(0x10));
    }

    #[test]
    fn unreachable_trailing_bytes_are_reported() {
        let mut trie = rich_trie9();
        let clean_len = trie.len();
        trie.extend_from_slice(&[0xaa, 0xbb, 0xcc]);
        let report = validate9(&trie);
        assert!(report.issues.iter().any(|i| matches!(
            i,
            ExportsTrieIssue9::UnreachableTrieBytes { offset, size: 3 } if *offset == clean_len
        )));
        assert_eq!(report.unreachable_bytes, Some(3));
        assert_eq!(report.reachable_bytes, clean_len);
        assert_eq!(report.valid_terminal_count9(), 6);
    }
}
