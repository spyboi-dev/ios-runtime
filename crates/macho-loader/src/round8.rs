//! Mach-O loader round 8: dynamic symbol table
//! (`LC_DYSYMTAB`) validation, indirect symbol resolution
//! into lazy / non-lazy / stub slots, and a function index
//! over `LC_FUNCTION_STARTS` + `LC_DATA_IN_CODE` + the
//! round 7 symbol table.
//!
//! Round 7 reads the `nlist_64` table but not the dynamic
//! partitioning dyld and the static linker rely on.
//! `parse_dysymtab8` reads the 18 `dysymtab_command`
//! fields and checks them without failing hard: the three
//! symbol ranges (local, external-defined, undefined) must
//! fit the symbol table and partition it without overlap,
//! and every auxiliary table (table of contents, module
//! table, reference symbols, indirect symbols, relocation
//! entries) must fit the file at its real entry size.
//! Every problem found is collected as an issue.
//!
//! `resolve_indirect8` walks the indirect symbol table the
//! way dyld binds pointer sections: sections of type
//! `S_LAZY_SYMBOL_POINTERS`, `S_NON_LAZY_SYMBOL_POINTERS`,
//! and `S_SYMBOL_STUBS` claim a run of indirect entries
//! starting at their `reserved1`, and each slot resolves
//! to a symbol (with its weak flags), the local/absolute
//! specials, or an invalid marker. The parsed `Section`
//! does not carry `reserved1`/`reserved2`, so callers pass
//! `SectionIndirect8` descriptors —
//! `indirect_sections_from_raw8` reads the real values out
//! of the raw `section_64` records.
//!
//! `FunctionIndex8` answers "what function and symbol is
//! this address in" from function starts, data-in-code
//! ranges, and section-defined symbols, and `audit8`
//! checks the starts the way arm64 requires: 4-byte
//! aligned, strictly increasing, inside executable
//! sections, never inside a data-in-code range, with
//! jump-table lengths divisible by their entry size.
//! Nothing here executes guest code.

use crate::round7::{SymbolKind7, SymbolTable7};
use crate::LoaderError;
use macho_parser::round2::load_commands;
use macho_parser::round3::{
    find_data_in_code, find_function_starts, DataInCodeEntry, DataInCodeKind,
    S_ATTR_PURE_INSTRUCTIONS, S_ATTR_SOME_INSTRUCTIONS,
};
use macho_parser::{MachOImage, Section, LC_SEGMENT_64};

fn meta_err(message: String) -> LoaderError {
    LoaderError::InvalidMetadata(message)
}

// ---------------------------------------------------------------------
// LC_DYSYMTAB
// ---------------------------------------------------------------------

/// `LC_DYSYMTAB`, from `mach-o/loader.h`.
pub const LC_DYSYMTAB8: u32 = 0x0b;
/// Indirect entry marking a local symbol slot.
pub const INDIRECT_SYMBOL_LOCAL8: u32 = 0x8000_0000;
/// Indirect entry marking an absolute symbol slot.
pub const INDIRECT_SYMBOL_ABS8: u32 = 0x4000_0000;

/// Section types that claim indirect symbol entries.
pub const S_NON_LAZY_SYMBOL_POINTERS8: u32 = 0x6;
pub const S_LAZY_SYMBOL_POINTERS8: u32 = 0x7;
pub const S_SYMBOL_STUBS8: u32 = 0x8;

/// Entry sizes of the `LC_DYSYMTAB` auxiliary tables:
/// `dylib_table_of_contents` (8), `dylib_module_64` (56),
/// `dylib_reference` (4), indirect symbol (4), and
/// `relocation_info` (8).
const TOC_ENTRY_SIZE8: u32 = 8;
const MODULE_ENTRY_SIZE8: u32 = 56;
const REFERENCE_ENTRY_SIZE8: u32 = 4;
const INDIRECT_ENTRY_SIZE8: u32 = 4;
const RELOCATION_ENTRY_SIZE8: u32 = 8;

/// Which third of the partitioned symbol table an index
/// falls in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolClass8 {
    Local,
    ExternalDefined,
    Undefined,
}

/// One parsed `dysymtab_command`: the 18 fields after
/// `cmd`/`cmdsize`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dysymtab8 {
    pub ilocalsym: u32,
    pub nlocalsym: u32,
    pub iextdefsym: u32,
    pub nextdefsym: u32,
    pub iundefsym: u32,
    pub nundefsym: u32,
    pub tocoff: u32,
    pub ntoc: u32,
    pub modtaboff: u32,
    pub nmodtab: u32,
    pub extrefsymoff: u32,
    pub nextrefsyms: u32,
    pub indirectsymoff: u32,
    pub nindirectsyms: u32,
    pub extreloff: u32,
    pub nextrel: u32,
    pub locreloff: u32,
    pub nlocrel: u32,
}

impl Dysymtab8 {
    /// `(start, end)` of the local symbol range, saturating.
    pub fn local_range8(&self) -> (usize, usize) {
        range8(self.ilocalsym, self.nlocalsym)
    }

    /// `(start, end)` of the external-defined range.
    pub fn extdef_range8(&self) -> (usize, usize) {
        range8(self.iextdefsym, self.nextdefsym)
    }

    /// `(start, end)` of the undefined range.
    pub fn undef_range8(&self) -> (usize, usize) {
        range8(self.iundefsym, self.nundefsym)
    }

    /// Symbols the three ranges claim in total.
    pub fn total_partitioned8(&self) -> u64 {
        u64::from(self.nlocalsym) + u64::from(self.nextdefsym) + u64::from(self.nundefsym)
    }

    /// Which range `index` falls in, when it falls in one.
    pub fn symbol_class8(&self, index: usize) -> Option<SymbolClass8> {
        let (lo, hi) = self.local_range8();
        if index >= lo && index < hi {
            return Some(SymbolClass8::Local);
        }
        let (lo, hi) = self.extdef_range8();
        if index >= lo && index < hi {
            return Some(SymbolClass8::ExternalDefined);
        }
        let (lo, hi) = self.undef_range8();
        if index >= lo && index < hi {
            return Some(SymbolClass8::Undefined);
        }
        None
    }

    /// `(offset, count)` of the indirect symbol table.
    pub fn indirect_range8(&self) -> (u32, u32) {
        (self.indirectsymoff, self.nindirectsyms)
    }
}

fn range8(start: u32, count: u32) -> (usize, usize) {
    let start = start as usize;
    (start, start.saturating_add(count as usize))
}

/// One problem found in an `LC_DYSYMTAB`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DysymtabIssue8 {
    /// A symbol range runs past the symbol table.
    SymbolRangePastTable {
        range: &'static str,
        start: u32,
        count: u32,
        symbol_count: usize,
    },
    /// `start + count` overflows u32.
    SymbolRangeOverflow {
        range: &'static str,
        start: u32,
        count: u32,
    },
    /// Two symbol ranges claim the same indices.
    OverlappingSymbolRanges {
        first: &'static str,
        second: &'static str,
    },
    /// The ranges do not cover exactly the symbol table.
    SymbolPartitionMismatch { covered: u64, symbol_count: usize },
    /// `LC_DYSYMTAB` present but the image has no symtab.
    MissingSymbolTable,
    /// An auxiliary table runs past the end of the file.
    FileRangePastEnd {
        table: &'static str,
        offset: u32,
        count: u32,
        entry_size: u32,
        file_len: usize,
    },
    /// An auxiliary table offset is not 4-byte aligned.
    MisalignedTableOffset { table: &'static str, offset: u32 },
    /// More than one `LC_DYSYMTAB` command; the first wins.
    DuplicateDysymtab { count: usize },
}

/// The outcome of parsing `LC_DYSYMTAB`: the table when
/// present, plus every issue found. Absence is not an
/// issue; stripped images legitimately lack the command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DysymtabReport8 {
    pub present: bool,
    pub table: Option<Dysymtab8>,
    pub issues: Vec<DysymtabIssue8>,
}

impl DysymtabReport8 {
    pub fn is_clean8(&self) -> bool {
        self.issues.is_empty()
    }
}

fn check_symbol_range8(
    issues: &mut Vec<DysymtabIssue8>,
    range: &'static str,
    start: u32,
    count: u32,
    symbol_count: usize,
) {
    match start.checked_add(count) {
        None => issues.push(DysymtabIssue8::SymbolRangeOverflow {
            range,
            start,
            count,
        }),
        Some(end) if end as usize > symbol_count => {
            issues.push(DysymtabIssue8::SymbolRangePastTable {
                range,
                start,
                count,
                symbol_count,
            })
        }
        Some(_) => {}
    }
}

fn check_file_range8(
    issues: &mut Vec<DysymtabIssue8>,
    table: &'static str,
    offset: u32,
    count: u32,
    entry_size: u32,
    file_len: usize,
) {
    if count == 0 {
        return;
    }
    if offset % 4 != 0 {
        issues.push(DysymtabIssue8::MisalignedTableOffset { table, offset });
    }
    let end = u64::from(offset) + u64::from(count) * u64::from(entry_size);
    if end > file_len as u64 {
        issues.push(DysymtabIssue8::FileRangePastEnd {
            table,
            offset,
            count,
            entry_size,
            file_len,
        });
    }
}

/// Parse and validate `LC_DYSYMTAB` in `data` against the
/// round 7 symbol table. A command too small to hold the
/// 18 fields, or load commands that do not walk, is an
/// error; everything else is collected as an issue.
pub fn parse_dysymtab8(
    data: &[u8],
    symbols: &SymbolTable7,
) -> Result<DysymtabReport8, LoaderError> {
    let views = load_commands(data)
        .map_err(|e| meta_err(format!("load commands do not walk: {e}")))?;
    let dysymtab_views: Vec<_> = views.iter().filter(|v| v.cmd == LC_DYSYMTAB8).collect();
    let Some(view) = dysymtab_views.first() else {
        return Ok(DysymtabReport8 {
            present: false,
            table: None,
            issues: Vec::new(),
        });
    };
    if view.body.len() < 18 * 4 {
        return Err(meta_err(format!(
            "LC_DYSYMTAB cmdsize {} is too small for 18 fields",
            view.cmdsize
        )));
    }
    let field = |i: usize| u32::from_le_bytes(view.body[i * 4..i * 4 + 4].try_into().unwrap());
    let table = Dysymtab8 {
        ilocalsym: field(0),
        nlocalsym: field(1),
        iextdefsym: field(2),
        nextdefsym: field(3),
        iundefsym: field(4),
        nundefsym: field(5),
        tocoff: field(6),
        ntoc: field(7),
        modtaboff: field(8),
        nmodtab: field(9),
        extrefsymoff: field(10),
        nextrefsyms: field(11),
        indirectsymoff: field(12),
        nindirectsyms: field(13),
        extreloff: field(14),
        nextrel: field(15),
        locreloff: field(16),
        nlocrel: field(17),
    };

    let mut issues = Vec::new();
    if dysymtab_views.len() > 1 {
        issues.push(DysymtabIssue8::DuplicateDysymtab {
            count: dysymtab_views.len(),
        });
    }
    let symbol_count = symbols.entries.len();
    if !symbols.present {
        issues.push(DysymtabIssue8::MissingSymbolTable);
    }
    check_symbol_range8(&mut issues, "local", table.ilocalsym, table.nlocalsym, symbol_count);
    check_symbol_range8(
        &mut issues,
        "external defined",
        table.iextdefsym,
        table.nextdefsym,
        symbol_count,
    );
    check_symbol_range8(
        &mut issues,
        "undefined",
        table.iundefsym,
        table.nundefsym,
        symbol_count,
    );

    let ranges: [(&'static str, (usize, usize)); 3] = [
        ("local", table.local_range8()),
        ("external defined", table.extdef_range8()),
        ("undefined", table.undef_range8()),
    ];
    let mut overlapped = false;
    for i in 0..ranges.len() {
        for j in (i + 1)..ranges.len() {
            let (first_name, (a_lo, a_hi)) = ranges[i];
            let (second_name, (b_lo, b_hi)) = ranges[j];
            if a_lo < a_hi && b_lo < b_hi && a_lo < b_hi && b_lo < a_hi {
                overlapped = true;
                issues.push(DysymtabIssue8::OverlappingSymbolRanges {
                    first: first_name,
                    second: second_name,
                });
            }
        }
    }
    let range_broken = issues.iter().any(|i| {
        matches!(
            i,
            DysymtabIssue8::SymbolRangePastTable { .. }
                | DysymtabIssue8::SymbolRangeOverflow { .. }
        )
    });
    if symbols.present && !overlapped && !range_broken {
        let covered = table.total_partitioned8();
        if covered != symbol_count as u64 {
            issues.push(DysymtabIssue8::SymbolPartitionMismatch {
                covered,
                symbol_count,
            });
        }
    }

    let file_len = data.len();
    check_file_range8(&mut issues, "table of contents", table.tocoff, table.ntoc, TOC_ENTRY_SIZE8, file_len);
    check_file_range8(&mut issues, "module table", table.modtaboff, table.nmodtab, MODULE_ENTRY_SIZE8, file_len);
    check_file_range8(
        &mut issues,
        "reference symbols",
        table.extrefsymoff,
        table.nextrefsyms,
        REFERENCE_ENTRY_SIZE8,
        file_len,
    );
    check_file_range8(
        &mut issues,
        "indirect symbols",
        table.indirectsymoff,
        table.nindirectsyms,
        INDIRECT_ENTRY_SIZE8,
        file_len,
    );
    check_file_range8(
        &mut issues,
        "external relocations",
        table.extreloff,
        table.nextrel,
        RELOCATION_ENTRY_SIZE8,
        file_len,
    );
    check_file_range8(
        &mut issues,
        "local relocations",
        table.locreloff,
        table.nlocrel,
        RELOCATION_ENTRY_SIZE8,
        file_len,
    );

    Ok(DysymtabReport8 {
        present: true,
        table: Some(table),
        issues,
    })
}

// ---------------------------------------------------------------------
// Indirect symbol table
// ---------------------------------------------------------------------

/// How one indirect slot binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndirectSlotKind8 {
    /// `S_LAZY_SYMBOL_POINTERS`: bound on first call.
    Lazy,
    /// `S_NON_LAZY_SYMBOL_POINTERS`: bound at load.
    NonLazy,
    /// `S_SYMBOL_STUBS`: a stub jumping through its slot.
    Stub,
}

/// A section descriptor carrying the `reserved1` (first
/// indirect index) and `reserved2` (stub stride) values
/// the parsed `Section` drops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionIndirect8 {
    pub segment: String,
    pub section: String,
    pub flags: u32,
    pub addr: u64,
    pub size: u64,
    pub reserved1: u32,
    /// Stub size in bytes for `S_SYMBOL_STUBS` sections.
    pub reserved2: u32,
}

impl SectionIndirect8 {
    pub fn new8(
        segment: &str,
        section: &str,
        flags: u32,
        addr: u64,
        size: u64,
        reserved1: u32,
        reserved2: u32,
    ) -> Self {
        Self {
            segment: segment.to_string(),
            section: section.to_string(),
            flags,
            addr,
            size,
            reserved1,
            reserved2,
        }
    }

    pub fn lazy8(segment: &str, section: &str, addr: u64, size: u64, reserved1: u32) -> Self {
        Self::new8(segment, section, S_LAZY_SYMBOL_POINTERS8, addr, size, reserved1, 0)
    }

    pub fn non_lazy8(segment: &str, section: &str, addr: u64, size: u64, reserved1: u32) -> Self {
        Self::new8(segment, section, S_NON_LAZY_SYMBOL_POINTERS8, addr, size, reserved1, 0)
    }

    pub fn stubs8(
        segment: &str,
        section: &str,
        addr: u64,
        size: u64,
        reserved1: u32,
        stride: u32,
    ) -> Self {
        Self::new8(segment, section, S_SYMBOL_STUBS8, addr, size, reserved1, stride)
    }

    /// Convert a parsed section plus caller-supplied
    /// reserved values.
    pub fn from_section8(section: &Section, reserved1: u32, reserved2: u32) -> Self {
        Self {
            segment: section.segment_name.clone(),
            section: section.name.clone(),
            flags: section.flags,
            addr: section.addr,
            size: section.size,
            reserved1,
            reserved2,
        }
    }

    /// The slot kind this section's type selects, when the
    /// type claims indirect entries at all.
    pub fn kind8(&self) -> Option<IndirectSlotKind8> {
        match self.flags & 0xff {
            S_NON_LAZY_SYMBOL_POINTERS8 => Some(IndirectSlotKind8::NonLazy),
            S_LAZY_SYMBOL_POINTERS8 => Some(IndirectSlotKind8::Lazy),
            S_SYMBOL_STUBS8 => Some(IndirectSlotKind8::Stub),
            _ => None,
        }
    }

    /// Stub stride (`reserved2`).
    pub fn stub_stride8(&self) -> u32 {
        self.reserved2
    }

    /// Bytes per slot: 8 for pointer sections, the stub
    /// stride for stub sections. `None` for a stub section
    /// with a zero stride.
    pub fn slot_size8(&self) -> Option<u64> {
        match self.kind8()? {
            IndirectSlotKind8::Stub => {
                if self.reserved2 == 0 {
                    None
                } else {
                    Some(u64::from(self.reserved2))
                }
            }
            _ => Some(8),
        }
    }

    /// Whole slots the section holds.
    pub fn slot_count8(&self) -> u64 {
        match self.slot_size8() {
            Some(slot_size) => self.size / slot_size,
            None => 0,
        }
    }
}

/// What one indirect entry resolved to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndirectTarget8 {
    Symbol,
    Local,
    Absolute,
    LocalAbsolute,
    Invalid,
}

/// One resolved indirect slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndirectBinding8 {
    pub segment: String,
    pub section: String,
    /// Slot index inside its section.
    pub slot_index: usize,
    /// Index into the indirect symbol table.
    pub indirect_index: usize,
    pub slot_address: u64,
    pub kind: IndirectSlotKind8,
    /// The raw indirect entry.
    pub raw: u32,
    pub target: IndirectTarget8,
    pub symbol_index: Option<usize>,
    pub symbol_name: Option<String>,
    /// Weak reference or weak definition, from `n_desc`.
    pub weak: bool,
    pub weak_reference: bool,
    pub weak_definition: bool,
}

/// One problem found while resolving indirect slots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndirectIssue8 {
    /// Sections claim indirect entries but the image has
    /// no `LC_DYSYMTAB`.
    MissingDysymtab,
    /// The indirect table runs past the end of the file.
    IndirectTablePastEnd {
        offset: u32,
        count: u32,
        file_len: usize,
    },
    /// A descriptor whose section type claims no indirect
    /// entries.
    SectionNotIndirect {
        segment: String,
        section: String,
        flags: u32,
    },
    /// A stub section with `reserved2` zero.
    ZeroStubStride { segment: String, section: String },
    /// Section size is not a whole number of slots.
    SectionSizeNotDivisible {
        segment: String,
        section: String,
        size: u64,
        slot_size: u64,
    },
    /// `reserved1` plus the slot count runs past the
    /// indirect table.
    ReservedRangePastTable {
        segment: String,
        section: String,
        reserved1: u32,
        slots: u64,
        indirect_count: usize,
    },
    /// Two sections claim the same indirect entry.
    OverlappingIndirectRange {
        indirect_index: usize,
        first_section: String,
        second_section: String,
    },
    /// An indirect entry names a symbol past the table.
    SymbolIndexPastTable {
        indirect_index: usize,
        symbol_index: u32,
        symbol_count: usize,
    },
    /// An indirect entry with stray special bits.
    InvalidIndirectValue { indirect_index: usize, raw: u32 },
}

/// The outcome of indirect resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndirectReport8 {
    pub bindings: Vec<IndirectBinding8>,
    pub issues: Vec<IndirectIssue8>,
    /// Entries in the indirect table that fit the file.
    pub indirect_count: usize,
    pub lazy_count: usize,
    pub non_lazy_count: usize,
    pub stub_count: usize,
    pub local_count: usize,
    pub absolute_count: usize,
    pub invalid_count: usize,
}

impl IndirectReport8 {
    pub fn is_clean8(&self) -> bool {
        self.issues.is_empty()
    }

    pub fn binding_at8(&self, slot_address: u64) -> Option<&IndirectBinding8> {
        self.bindings.iter().find(|b| b.slot_address == slot_address)
    }

    pub fn bindings_in_section8(&self, segment: &str, section: &str) -> Vec<&IndirectBinding8> {
        self.bindings
            .iter()
            .filter(|b| b.segment == segment && b.section == section)
            .collect()
    }
}

/// Read the indirect symbol table entries. A range past
/// the end of the file is an error here;
/// `resolve_indirect8` collects it as an issue instead.
pub fn read_indirect_table8(
    data: &[u8],
    dysymtab: &Dysymtab8,
) -> Result<Vec<u32>, LoaderError> {
    let start = dysymtab.indirectsymoff as usize;
    let bytes = (dysymtab.nindirectsyms as usize)
        .checked_mul(4)
        .ok_or_else(|| meta_err("indirect symbol table size overflows".to_string()))?;
    let end = start
        .checked_add(bytes)
        .ok_or_else(|| meta_err("indirect symbol table range overflows".to_string()))?;
    if end > data.len() {
        return Err(meta_err(format!(
            "indirect symbol table range {start}..{end} exceeds the file ({} bytes)",
            data.len()
        )));
    }
    let mut out = Vec::with_capacity(dysymtab.nindirectsyms as usize);
    for i in 0..dysymtab.nindirectsyms as usize {
        let at = start + i * 4;
        out.push(u32::from_le_bytes(data[at..at + 4].try_into().unwrap()));
    }
    Ok(out)
}

/// Resolve every indirect slot the given sections claim.
/// Slots whose indirect index falls past the table, and
/// sections that cannot be slotted, produce issues and no
/// binding for the affected slots; everything else binds.
pub fn resolve_indirect8(
    data: &[u8],
    dysymtab: &Dysymtab8,
    symbols: &SymbolTable7,
    sections: &[SectionIndirect8],
) -> Result<IndirectReport8, LoaderError> {
    let mut issues = Vec::new();
    let table = match read_indirect_table8(data, dysymtab) {
        Ok(table) => table,
        Err(_) => {
            issues.push(IndirectIssue8::IndirectTablePastEnd {
                offset: dysymtab.indirectsymoff,
                count: dysymtab.nindirectsyms,
                file_len: data.len(),
            });
            Vec::new()
        }
    };
    Ok(resolve_indirect_with_table8(&table, symbols, sections, issues))
}

fn resolve_indirect_with_table8(
    table: &[u32],
    symbols: &SymbolTable7,
    sections: &[SectionIndirect8],
    mut issues: Vec<IndirectIssue8>,
) -> IndirectReport8 {
    let mut bindings = Vec::new();
    let mut claimed: Vec<Option<String>> = vec![None; table.len()];
    for section in sections {
        let Some(kind) = section.kind8() else {
            issues.push(IndirectIssue8::SectionNotIndirect {
                segment: section.segment.clone(),
                section: section.section.clone(),
                flags: section.flags,
            });
            continue;
        };
        let Some(slot_size) = section.slot_size8() else {
            issues.push(IndirectIssue8::ZeroStubStride {
                segment: section.segment.clone(),
                section: section.section.clone(),
            });
            continue;
        };
        if section.size % slot_size != 0 {
            issues.push(IndirectIssue8::SectionSizeNotDivisible {
                segment: section.segment.clone(),
                section: section.section.clone(),
                size: section.size,
                slot_size,
            });
        }
        let slots = section.slot_count8();
        let first = section.reserved1 as usize;
        if first.saturating_add(slots as usize) > table.len() && slots > 0 {
            issues.push(IndirectIssue8::ReservedRangePastTable {
                segment: section.segment.clone(),
                section: section.section.clone(),
                reserved1: section.reserved1,
                slots,
                indirect_count: table.len(),
            });
        }
        for slot in 0..slots {
            let indirect_index = first + slot as usize;
            if indirect_index >= table.len() {
                continue;
            }
            let label = format!("{},{}", section.segment, section.section);
            if let Some(first_section) = &claimed[indirect_index] {
                issues.push(IndirectIssue8::OverlappingIndirectRange {
                    indirect_index,
                    first_section: first_section.clone(),
                    second_section: label.clone(),
                });
            } else {
                claimed[indirect_index] = Some(label);
            }
            let raw = table[indirect_index];
            let (target, symbol_index, symbol_name, weak_reference, weak_definition) =
                if raw == INDIRECT_SYMBOL_LOCAL8 {
                    (IndirectTarget8::Local, None, None, false, false)
                } else if raw == INDIRECT_SYMBOL_ABS8 {
                    (IndirectTarget8::Absolute, None, None, false, false)
                } else if raw == INDIRECT_SYMBOL_LOCAL8 | INDIRECT_SYMBOL_ABS8 {
                    (IndirectTarget8::LocalAbsolute, None, None, false, false)
                } else if raw & (INDIRECT_SYMBOL_LOCAL8 | INDIRECT_SYMBOL_ABS8) != 0 {
                    issues.push(IndirectIssue8::InvalidIndirectValue {
                        indirect_index,
                        raw,
                    });
                    (IndirectTarget8::Invalid, None, None, false, false)
                } else if (raw as usize) >= symbols.entries.len() {
                    issues.push(IndirectIssue8::SymbolIndexPastTable {
                        indirect_index,
                        symbol_index: raw,
                        symbol_count: symbols.entries.len(),
                    });
                    (IndirectTarget8::Invalid, None, None, false, false)
                } else {
                    let entry = &symbols.entries[raw as usize];
                    (
                        IndirectTarget8::Symbol,
                        Some(raw as usize),
                        Some(entry.name.clone()),
                        entry.weak_reference(),
                        entry.weak_definition(),
                    )
                };
            bindings.push(IndirectBinding8 {
                segment: section.segment.clone(),
                section: section.section.clone(),
                slot_index: slot as usize,
                indirect_index,
                slot_address: section.addr.saturating_add(slot * slot_size),
                kind,
                raw,
                target,
                symbol_index,
                symbol_name,
                weak: weak_reference || weak_definition,
                weak_reference,
                weak_definition,
            });
        }
    }
    IndirectReport8 {
        lazy_count: bindings.iter().filter(|b| b.kind == IndirectSlotKind8::Lazy).count(),
        non_lazy_count: bindings
            .iter()
            .filter(|b| b.kind == IndirectSlotKind8::NonLazy)
            .count(),
        stub_count: bindings.iter().filter(|b| b.kind == IndirectSlotKind8::Stub).count(),
        local_count: bindings
            .iter()
            .filter(|b| matches!(b.target, IndirectTarget8::Local | IndirectTarget8::LocalAbsolute))
            .count(),
        absolute_count: bindings
            .iter()
            .filter(|b| matches!(b.target, IndirectTarget8::Absolute | IndirectTarget8::LocalAbsolute))
            .count(),
        invalid_count: bindings
            .iter()
            .filter(|b| b.target == IndirectTarget8::Invalid)
            .count(),
        indirect_count: table.len(),
        bindings,
        issues,
    }
}

fn cstr16_8(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// Read the indirect-claiming sections out of the raw
/// `LC_SEGMENT_64` commands, with their real
/// `reserved1`/`reserved2` values. Sections whose type
/// claims no indirect entries are left out.
pub fn indirect_sections_from_raw8(
    data: &[u8],
) -> Result<Vec<SectionIndirect8>, LoaderError> {
    let views = load_commands(data)
        .map_err(|e| meta_err(format!("load commands do not walk: {e}")))?;
    let mut out = Vec::new();
    for view in views {
        if view.cmd != LC_SEGMENT_64 {
            continue;
        }
        let body = view.body;
        if body.len() < 64 {
            return Err(meta_err("LC_SEGMENT_64 body too small".to_string()));
        }
        let segname = cstr16_8(&body[0..16]);
        let nsects = u32::from_le_bytes(body[56..60].try_into().unwrap()) as usize;
        if body.len() < 64 + nsects * 80 {
            return Err(meta_err(format!(
                "LC_SEGMENT_64 {segname} cmdsize does not cover {nsects} sections"
            )));
        }
        for i in 0..nsects {
            let at = 64 + i * 80;
            let sectname = cstr16_8(&body[at..at + 16]);
            let addr = u64::from_le_bytes(body[at + 32..at + 40].try_into().unwrap());
            let size = u64::from_le_bytes(body[at + 40..at + 48].try_into().unwrap());
            let flags = u32::from_le_bytes(body[at + 64..at + 68].try_into().unwrap());
            let reserved1 = u32::from_le_bytes(body[at + 68..at + 72].try_into().unwrap());
            let reserved2 = u32::from_le_bytes(body[at + 72..at + 76].try_into().unwrap());
            let descriptor = SectionIndirect8::new8(
                &segname, &sectname, flags, addr, size, reserved1, reserved2,
            );
            if descriptor.kind8().is_some() {
                out.push(descriptor);
            }
        }
    }
    Ok(out)
}

/// Resolve indirect slots straight from image bytes:
/// parse `LC_DYSYMTAB`, read the raw section descriptors,
/// and resolve. Without `LC_DYSYMTAB` the report carries
/// a `MissingDysymtab` issue when sections claim entries.
pub fn resolve_indirect_from_image8(
    data: &[u8],
    symbols: &SymbolTable7,
) -> Result<IndirectReport8, LoaderError> {
    let sections = indirect_sections_from_raw8(data)?;
    let report = parse_dysymtab8(data, symbols)?;
    match report.table {
        Some(table) => resolve_indirect8(data, &table, symbols, &sections),
        None => {
            let issues = if sections.is_empty() {
                Vec::new()
            } else {
                vec![IndirectIssue8::MissingDysymtab]
            };
            Ok(IndirectReport8 {
                bindings: Vec::new(),
                issues,
                indirect_count: 0,
                lazy_count: 0,
                non_lazy_count: 0,
                stub_count: 0,
                local_count: 0,
                absolute_count: 0,
                invalid_count: 0,
            })
        }
    }
}

// ---------------------------------------------------------------------
// Function index
// ---------------------------------------------------------------------

/// One section span the index can place addresses in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionSpan8 {
    pub segment: String,
    pub section: String,
    pub addr: u64,
    pub size: u64,
    /// The segment is executable or the section carries
    /// instruction attributes.
    pub executable: bool,
}

impl SectionSpan8 {
    pub fn end8(&self) -> u64 {
        self.addr.saturating_add(self.size)
    }

    pub fn contains8(&self, address: u64) -> bool {
        self.size > 0 && address >= self.addr && address < self.end8()
    }

    pub fn label8(&self) -> String {
        format!("{},{}", self.segment, self.section)
    }
}

/// One section-defined symbol in address order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefinedSymbol8 {
    pub name: String,
    pub address: u64,
    pub weak_definition: bool,
}

/// The answer to one address lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionLookup8 {
    pub address: u64,
    pub function_start: Option<u64>,
    pub offset_in_function: Option<u64>,
    /// Bytes to the next start in the same section, or to
    /// the section end for the last start.
    pub function_size: Option<u64>,
    pub symbol_name: Option<String>,
    pub symbol_address: Option<u64>,
    pub symbol_offset: Option<u64>,
    pub in_data_in_code: bool,
    pub data_in_code_kind: Option<DataInCodeKind>,
    pub segment_name: Option<String>,
    pub section_name: Option<String>,
}

impl FunctionLookup8 {
    pub fn is_function8(&self) -> bool {
        self.function_start.is_some()
    }

    pub fn section_label8(&self) -> Option<String> {
        match (&self.segment_name, &self.section_name) {
            (Some(segment), Some(section)) => Some(format!("{segment},{section}")),
            _ => None,
        }
    }
}

/// An index over function starts, data-in-code ranges,
/// section-defined symbols, and section spans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionIndex8 {
    /// The `__TEXT` vmaddr function-start deltas and
    /// data-in-code offsets are relative to.
    pub base: u64,
    /// Sorted, deduplicated starts used for lookup.
    pub starts: Vec<u64>,
    /// Starts as supplied, before sorting; the audit
    /// checks this order.
    pub declared_starts: Vec<u64>,
    pub data_in_code: Vec<DataInCodeEntry>,
    /// Section-defined symbols sorted by address.
    pub symbols: Vec<DefinedSymbol8>,
    pub sections: Vec<SectionSpan8>,
    /// `__TEXT` vmsize, when the image supplied one.
    pub text_size: Option<u64>,
}

impl FunctionIndex8 {
    /// Build from already-decoded parts. `symbols`
    /// contributes its section-defined entries (absolute
    /// symbols are constants, not addresses, and stay
    /// out); `image` contributes section spans.
    pub fn from_parts8(
        base: u64,
        starts: Vec<u64>,
        data_in_code: Vec<DataInCodeEntry>,
        symbols: &SymbolTable7,
        image: Option<&MachOImage>,
    ) -> Self {
        let declared_starts = starts.clone();
        let mut starts = starts;
        starts.sort_unstable();
        starts.dedup();
        let mut defined: Vec<DefinedSymbol8> = symbols
            .entries
            .iter()
            .filter(|e| e.kind == SymbolKind7::Section)
            .map(|e| DefinedSymbol8 {
                name: e.name.clone(),
                address: e.value,
                weak_definition: e.weak_definition(),
            })
            .collect();
        defined.sort_by(|a, b| a.address.cmp(&b.address).then_with(|| a.name.cmp(&b.name)));
        let mut sections = Vec::new();
        let mut text_size = None;
        if let Some(image) = image {
            for segment in &image.segments {
                if segment.name == "__TEXT" {
                    text_size = Some(segment.vmsize);
                }
                for section in &segment.sections {
                    let executable = segment.initprot & 0x4 != 0
                        || section.flags
                            & (S_ATTR_PURE_INSTRUCTIONS | S_ATTR_SOME_INSTRUCTIONS)
                            != 0;
                    sections.push(SectionSpan8 {
                        segment: segment.name.clone(),
                        section: section.name.clone(),
                        addr: section.addr,
                        size: section.size,
                        executable,
                    });
                }
            }
        }
        Self {
            base,
            starts,
            declared_starts,
            data_in_code,
            symbols: defined,
            sections,
            text_size,
        }
    }

    pub fn section_at8(&self, address: u64) -> Option<&SectionSpan8> {
        self.sections.iter().find(|s| s.contains8(address))
    }

    /// The data-in-code entry covering `address`, when the
    /// address sits inside one.
    pub fn data_in_code_at8(&self, address: u64) -> Option<&DataInCodeEntry> {
        let offset = address.checked_sub(self.base)?;
        self.data_in_code.iter().find(|entry| {
            let start = u64::from(entry.offset);
            offset >= start && offset < start + u64::from(entry.length)
        })
    }

    /// Resolve one address: containing function and
    /// offset, nearest section-defined symbol at or below
    /// with its offset, data-in-code membership, and the
    /// containing section. A function resolves only when
    /// the address and its start share an executable
    /// section; with no section spans at all, the greatest
    /// start at or below wins.
    pub fn lookup8(&self, address: u64) -> FunctionLookup8 {
        let span = self.section_at8(address);
        let candidate = match self.starts.binary_search(&address) {
            Ok(index) => Some(self.starts[index]),
            Err(0) => None,
            Err(index) => Some(self.starts[index - 1]),
        };
        let function_start = candidate.filter(|start| {
            if self.sections.is_empty() {
                return true;
            }
            match span {
                Some(span) => span.executable && span.contains8(*start),
                None => false,
            }
        });
        let (offset_in_function, function_size) = match function_start {
            Some(start) => {
                let next = self
                    .starts
                    .iter()
                    .find(|s| **s > start)
                    .copied()
                    .filter(|next| match span {
                        Some(span) => span.contains8(*next),
                        None => true,
                    });
                let size = match next {
                    Some(next) => Some(next - start),
                    None => span.map(|span| span.end8() - start),
                };
                (Some(address - start), size)
            }
            None => (None, None),
        };
        let symbol = {
            let at = self.symbols.partition_point(|s| s.address <= address);
            if at == 0 {
                None
            } else {
                Some(&self.symbols[at - 1])
            }
        };
        let dic = self.data_in_code_at8(address);
        FunctionLookup8 {
            address,
            function_start,
            offset_in_function,
            function_size,
            symbol_name: symbol.map(|s| s.name.clone()),
            symbol_address: symbol.map(|s| s.address),
            symbol_offset: symbol.map(|s| address - s.address),
            in_data_in_code: dic.is_some(),
            data_in_code_kind: dic.map(|e| e.kind),
            segment_name: span.map(|s| s.segment.clone()),
            section_name: span.map(|s| s.section.clone()),
        }
    }

    /// How many of `addresses` resolve to a function.
    pub fn count_resolved8(&self, addresses: &[u64]) -> usize {
        addresses
            .iter()
            .filter(|a| self.lookup8(**a).is_function8())
            .count()
    }

    /// How many declared function starts resolve to
    /// themselves under lookup.
    pub fn resolved_start_count8(&self) -> usize {
        self.starts
            .iter()
            .filter(|start| self.lookup8(**start).function_start == Some(**start))
            .count()
    }

    pub fn audit8(&self) -> FunctionAudit8 {
        audit_function_index8(self)
    }
}

/// The `__TEXT` vmaddr of an image, falling back to the
/// first segment, then 0.
pub fn text_base8(image: &MachOImage) -> u64 {
    image
        .segments
        .iter()
        .find(|s| s.name == "__TEXT")
        .or_else(|| image.segments.first())
        .map(|s| s.vmaddr)
        .unwrap_or(0)
}

/// Build the index from image bytes: function starts and
/// data-in-code decoded from their load commands, symbols
/// and sections from the parsed image.
pub fn build_function_index8(
    data: &[u8],
    image: &MachOImage,
    symbols: &SymbolTable7,
) -> Result<FunctionIndex8, LoaderError> {
    let base = text_base8(image);
    let starts = find_function_starts(data, base)
        .map_err(|e| meta_err(format!("LC_FUNCTION_STARTS does not decode: {e}")))?
        .unwrap_or_default();
    let data_in_code = find_data_in_code(data)
        .map_err(|e| meta_err(format!("LC_DATA_IN_CODE does not decode: {e}")))?
        .unwrap_or_default();
    Ok(FunctionIndex8::from_parts8(
        base,
        starts,
        data_in_code,
        symbols,
        Some(image),
    ))
}

/// One problem found by the function-index audit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FunctionAuditIssue8 {
    /// Arm64 instructions are 4 bytes; a start off that
    /// grid cannot be an instruction boundary.
    UnalignedStart { address: u64 },
    DuplicateStart { address: u64 },
    StartsNotSorted {
        index: usize,
        previous: u64,
        current: u64,
    },
    StartOutsideExecutableSection { address: u64 },
    /// A function start inside a data range: the range is
    /// data, so the start cannot be code.
    StartInsideDataInCode {
        address: u64,
        entry_offset: u32,
        entry_length: u16,
        kind: DataInCodeKind,
    },
    JumpTableLengthNotDivisible {
        entry_offset: u32,
        length: u16,
        entry_size: u32,
    },
    ZeroLengthDataInCode { entry_offset: u32 },
    OverlappingDataInCode {
        first_offset: u32,
        second_offset: u32,
    },
    DataInCodeOutsideText {
        entry_offset: u32,
        length: u16,
        text_size: u64,
    },
}

/// The audit verdict over one function index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionAudit8 {
    /// Distinct function starts.
    pub function_count: usize,
    /// Starts as declared, duplicates included.
    pub declared_function_count: usize,
    pub data_in_code_count: usize,
    pub jump_table_count: usize,
    pub defined_symbol_count: usize,
    pub executable_section_count: usize,
    pub issues: Vec<FunctionAuditIssue8>,
}

impl FunctionAudit8 {
    pub fn is_clean8(&self) -> bool {
        self.issues.is_empty()
    }
}

/// Audit one function index. Section checks are skipped
/// when the index carries no section spans (nothing to
/// judge against); every other check always runs.
pub fn audit_function_index8(index: &FunctionIndex8) -> FunctionAudit8 {
    let mut issues = Vec::new();
    for (i, pair) in index.declared_starts.windows(2).enumerate() {
        if pair[1] == pair[0] {
            issues.push(FunctionAuditIssue8::DuplicateStart { address: pair[1] });
        } else if pair[1] < pair[0] {
            issues.push(FunctionAuditIssue8::StartsNotSorted {
                index: i + 1,
                previous: pair[0],
                current: pair[1],
            });
        }
    }
    for start in &index.starts {
        if start % 4 != 0 {
            issues.push(FunctionAuditIssue8::UnalignedStart { address: *start });
        }
        if !index.sections.is_empty()
            && !index
                .sections
                .iter()
                .any(|s| s.executable && s.contains8(*start))
        {
            issues.push(FunctionAuditIssue8::StartOutsideExecutableSection { address: *start });
        }
        if let Some(entry) = index.data_in_code_at8(*start) {
            issues.push(FunctionAuditIssue8::StartInsideDataInCode {
                address: *start,
                entry_offset: entry.offset,
                entry_length: entry.length,
                kind: entry.kind,
            });
        }
    }
    let mut sorted_dic: Vec<&DataInCodeEntry> = index.data_in_code.iter().collect();
    sorted_dic.sort_by_key(|e| e.offset);
    for pair in sorted_dic.windows(2) {
        let first_end = u64::from(pair[0].offset) + u64::from(pair[0].length);
        if u64::from(pair[1].offset) < first_end {
            issues.push(FunctionAuditIssue8::OverlappingDataInCode {
                first_offset: pair[0].offset,
                second_offset: pair[1].offset,
            });
        }
    }
    for entry in &index.data_in_code {
        if entry.length == 0 {
            issues.push(FunctionAuditIssue8::ZeroLengthDataInCode {
                entry_offset: entry.offset,
            });
        }
        if let Some(entry_size) = entry.kind.jump_entry_size() {
            if u32::from(entry.length) % entry_size != 0 {
                issues.push(FunctionAuditIssue8::JumpTableLengthNotDivisible {
                    entry_offset: entry.offset,
                    length: entry.length,
                    entry_size,
                });
            }
        }
        if let Some(text_size) = index.text_size {
            if u64::from(entry.offset) + u64::from(entry.length) > text_size {
                issues.push(FunctionAuditIssue8::DataInCodeOutsideText {
                    entry_offset: entry.offset,
                    length: entry.length,
                    text_size,
                });
            }
        }
    }
    FunctionAudit8 {
        function_count: index.starts.len(),
        declared_function_count: index.declared_starts.len(),
        data_in_code_count: index.data_in_code.len(),
        jump_table_count: index
            .data_in_code
            .iter()
            .filter(|e| e.kind.jump_entry_size().is_some())
            .count(),
        defined_symbol_count: index.symbols.len(),
        executable_section_count: index.sections.iter().filter(|s| s.executable).count(),
        issues,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::round7::{parse_symbol_table7, SymbolEntry7};
    use macho_parser::{
        Architecture, FileType, MachOParser, Parser, Segment,
    };

    const BASE8: u64 = 0x1_0000_0000;
    const TEXT_SIZE8: usize = 0x200;
    const STUBS_SIZE8: usize = 24;
    const FUNCTION_COUNT8: usize = 21;

    struct Fixture8 {
        bytes: Vec<u8>,
        text_off: usize,
        dysymtab_off: usize,
        indirect_off: usize,
    }

    fn push32(out: &mut Vec<u8>, v: u32) {
        out.extend_from_slice(&v.to_le_bytes());
    }

    fn push64(out: &mut Vec<u8>, v: u64) {
        out.extend_from_slice(&v.to_le_bytes());
    }

    fn push_fixed(out: &mut Vec<u8>, s: &str, n: usize) {
        let mut field = vec![0u8; n];
        field[..s.len()].copy_from_slice(s.as_bytes());
        out.extend_from_slice(&field);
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

    fn push_section(
        out: &mut Vec<u8>,
        sect: &str,
        seg: &str,
        addr: u64,
        size: u64,
        offset: u32,
        flags: u32,
        reserved1: u32,
        reserved2: u32,
    ) {
        push_fixed(out, sect, 16);
        push_fixed(out, seg, 16);
        push64(out, addr);
        push64(out, size);
        push32(out, offset);
        push32(out, 3); // align 2^3
        push32(out, 0); // reloff
        push32(out, 0); // nreloc
        push32(out, flags);
        push32(out, reserved1);
        push32(out, reserved2);
        push32(out, 0); // reserved3
    }

    fn push_segment_header(
        out: &mut Vec<u8>,
        name: &str,
        vmaddr: u64,
        vmsize: u64,
        fileoff: u64,
        filesize: u64,
        maxprot: u32,
        initprot: u32,
        nsects: u32,
    ) {
        push32(out, LC_SEGMENT_64);
        push32(out, 72 + nsects * 80);
        push_fixed(out, name, 16);
        push64(out, vmaddr);
        push64(out, vmsize);
        push64(out, fileoff);
        push64(out, filesize);
        push32(out, maxprot);
        push32(out, initprot);
        push32(out, nsects);
        push32(out, 0);
    }

    /// Synthetic arm64 image: __TEXT (__text with 21
    /// function starts, __stubs), __DATA (__la_symbol_ptr,
    /// __got), LC_SYMTAB with 6 symbols partitioned
    /// 1 local / 2 external-defined / 3 undefined,
    /// LC_DYSYMTAB, LC_FUNCTION_STARTS, LC_DATA_IN_CODE.
    fn build_fixture8(with_dysymtab: bool) -> Fixture8 {
        let seg_cmdsize = 72 + 2 * 80;
        let sizeofcmds = seg_cmdsize * 2
            + 24
            + if with_dysymtab { 80 } else { 0 }
            + 16
            + 16;
        let text_off = 32 + sizeofcmds as usize;
        let stubs_off = text_off + TEXT_SIZE8;
        let data_off = stubs_off + STUBS_SIZE8;
        let symoff = data_off + 24;
        let mut strings: Vec<u8> = b"\0_local\0_main\0_weakdef\0_lazy1\0_got1\0_stub1\0".to_vec();
        let stroff = symoff + 6 * 16;
        // Linkers align the indirect table; pad the string
        // table with NULs to a 4-byte boundary.
        while (stroff + strings.len()) % 4 != 0 {
            strings.push(0);
        }
        let indirect_off = stroff + strings.len();

        // Function starts payload: 21 starts, 16 bytes apart.
        let mut fs_payload = Vec::new();
        push_uleb(&mut fs_payload, text_off as u64);
        for _ in 1..FUNCTION_COUNT8 {
            push_uleb(&mut fs_payload, 16);
        }
        fs_payload.push(0);
        let fs_off = indirect_off + 5 * 4;
        let dic_off = fs_off + fs_payload.len();

        let ncmds = if with_dysymtab { 6 } else { 5 };
        let mut out = Vec::new();
        push32(&mut out, 0xfeed_facf);
        push32(&mut out, 0x0100_000c);
        push32(&mut out, 0);
        push32(&mut out, 2); // MH_EXECUTE
        push32(&mut out, ncmds);
        push32(&mut out, sizeofcmds);
        push32(&mut out, 0);
        push32(&mut out, 0);

        // __TEXT
        push_segment_header(&mut out, "__TEXT", BASE8, 0x4000, 0, data_off as u64, 7, 5, 2);
        push_section(
            &mut out,
            "__text",
            "__TEXT",
            BASE8 + text_off as u64,
            TEXT_SIZE8 as u64,
            text_off as u32,
            0x8000_0400,
            0,
            0,
        );
        push_section(
            &mut out,
            "__stubs",
            "__TEXT",
            BASE8 + stubs_off as u64,
            STUBS_SIZE8 as u64,
            stubs_off as u32,
            0x8000_0408,
            3,
            12,
        );
        // __DATA
        push_segment_header(
            &mut out,
            "__DATA",
            BASE8 + 0x4000,
            0x4000,
            data_off as u64,
            24,
            3,
            3,
            2,
        );
        push_section(
            &mut out,
            "__la_symbol_ptr",
            "__DATA",
            BASE8 + 0x4000,
            16,
            data_off as u32,
            S_LAZY_SYMBOL_POINTERS8,
            0,
            0,
        );
        push_section(
            &mut out,
            "__got",
            "__DATA",
            BASE8 + 0x4010,
            8,
            (data_off + 16) as u32,
            S_NON_LAZY_SYMBOL_POINTERS8,
            2,
            0,
        );
        // LC_SYMTAB
        push32(&mut out, 0x2);
        push32(&mut out, 24);
        push32(&mut out, symoff as u32);
        push32(&mut out, 6);
        push32(&mut out, stroff as u32);
        push32(&mut out, strings.len() as u32);
        // LC_DYSYMTAB
        let dysymtab_off = out.len();
        if with_dysymtab {
            push32(&mut out, LC_DYSYMTAB8);
            push32(&mut out, 80);
            for v in [
                0, 1, // local
                1, 2, // external defined
                3, 3, // undefined
                0, 0, 0, 0, 0, 0, // toc, modtab, extrefsym
                indirect_off as u32,
                5,
                0, 0, 0, 0, // extrel, locrel
            ] {
                push32(&mut out, v);
            }
        }
        // LC_FUNCTION_STARTS
        push32(&mut out, 0x26);
        push32(&mut out, 16);
        push32(&mut out, fs_off as u32);
        push32(&mut out, fs_payload.len() as u32);
        // LC_DATA_IN_CODE
        push32(&mut out, 0x29);
        push32(&mut out, 16);
        push32(&mut out, dic_off as u32);
        push32(&mut out, 16);
        assert_eq!(out.len(), text_off);

        // __text: ret instructions.
        for _ in 0..TEXT_SIZE8 / 4 {
            out.extend_from_slice(&[0xc0, 0x03, 0x5f, 0xd6]);
        }
        // __stubs bytes.
        out.extend_from_slice(&[0u8; STUBS_SIZE8]);
        // __DATA pointer slots.
        out.extend_from_slice(&[0u8; 24]);
        assert_eq!(out.len(), symoff);

        // Symbols: (string offset, n_type, n_sect, n_desc, n_value)
        let symbols: [(u32, u8, u8, u16, u64); 6] = [
            (1, 0x0e, 1, 0, BASE8 + text_off as u64 + 16), // _local
            (8, 0x0f, 1, 0, BASE8 + text_off as u64),      // _main
            (14, 0x0f, 1, 0x80, BASE8 + text_off as u64 + 32), // _weakdef
            (23, 0x01, 0, 0x40, 0),                        // _lazy1
            (30, 0x01, 0, 0, 0),                           // _got1
            (36, 0x01, 0, 0, 0),                           // _stub1
        ];
        for (strx, n_type, n_sect, n_desc, n_value) in symbols {
            push32(&mut out, strx);
            out.push(n_type);
            out.push(n_sect);
            out.extend_from_slice(&n_desc.to_le_bytes());
            push64(&mut out, n_value);
        }
        out.extend_from_slice(&strings);
        assert_eq!(out.len(), indirect_off);
        for v in [3, INDIRECT_SYMBOL_LOCAL8, 4, 5, INDIRECT_SYMBOL_ABS8] {
            push32(&mut out, v);
        }
        assert_eq!(out.len(), fs_off);
        out.extend_from_slice(&fs_payload);
        assert_eq!(out.len(), dic_off);
        // Data range between starts, and a 16-bit jump table.
        push32(&mut out, (text_off + 8) as u32);
        out.extend_from_slice(&4u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // DICE_KIND_DATA
        push32(&mut out, (text_off + 0x1c0) as u32);
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(&3u16.to_le_bytes()); // DICE_KIND_JUMP_TABLE16

        Fixture8 {
            bytes: out,
            text_off,
            dysymtab_off,
            indirect_off,
        }
    }

    fn parse_fixture8(fixture: &Fixture8) -> (MachOImage, SymbolTable7) {
        let image = Parser::parse(&fixture.bytes).expect("fixture parses");
        let symbols = parse_symbol_table7(&fixture.bytes, &image).expect("symbols parse");
        (image, symbols)
    }

    fn patch_dysymtab8(fixture: &mut Fixture8, field: usize, value: u32) {
        let at = fixture.dysymtab_off + 8 + field * 4;
        fixture.bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    #[test]
    fn dysymtab_parses_and_classifies_symbols() {
        let fixture = build_fixture8(true);
        let (_, symbols) = parse_fixture8(&fixture);
        let report = parse_dysymtab8(&fixture.bytes, &symbols).expect("dysymtab parses");
        assert!(report.present);
        assert!(report.is_clean8(), "{:?}", report.issues);
        let table = report.table.expect("table present");
        assert_eq!(table.local_range8(), (0, 1));
        assert_eq!(table.extdef_range8(), (1, 3));
        assert_eq!(table.undef_range8(), (3, 6));
        assert_eq!(table.total_partitioned8(), 6);
        assert_eq!(table.symbol_class8(0), Some(SymbolClass8::Local));
        assert_eq!(table.symbol_class8(1), Some(SymbolClass8::ExternalDefined));
        assert_eq!(table.symbol_class8(5), Some(SymbolClass8::Undefined));
        assert_eq!(table.symbol_class8(6), None);
        assert_eq!(table.indirect_range8(), (fixture.indirect_off as u32, 5));
    }

    #[test]
    fn dysymtab_absent_is_clean() {
        let fixture = build_fixture8(false);
        let (_, symbols) = parse_fixture8(&fixture);
        let report = parse_dysymtab8(&fixture.bytes, &symbols).expect("parses");
        assert!(!report.present);
        assert!(report.table.is_none());
        assert!(report.is_clean8());
    }

    #[test]
    fn dysymtab_flags_ranges_past_tables() {
        let mut fixture = build_fixture8(true);
        patch_dysymtab8(&mut fixture, 3, 99); // nextdefsym
        patch_dysymtab8(&mut fixture, 12, 0x7fff_0000); // indirectsymoff
        let (_, symbols) = parse_fixture8(&fixture);
        let report = parse_dysymtab8(&fixture.bytes, &symbols).expect("parses");
        assert!(report.issues.iter().any(|i| matches!(
            i,
            DysymtabIssue8::SymbolRangePastTable { range: "external defined", .. }
        )));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            DysymtabIssue8::FileRangePastEnd { table: "indirect symbols", .. }
        )));
    }

    #[test]
    fn dysymtab_flags_overlap_and_partition_mismatch() {
        let mut fixture = build_fixture8(true);
        patch_dysymtab8(&mut fixture, 2, 0); // iextdefsym overlaps local
        let (_, symbols) = parse_fixture8(&fixture);
        let report = parse_dysymtab8(&fixture.bytes, &symbols).expect("parses");
        assert!(report.issues.iter().any(|i| matches!(
            i,
            DysymtabIssue8::OverlappingSymbolRanges { .. }
        )));

        let mut fixture = build_fixture8(true);
        patch_dysymtab8(&mut fixture, 5, 2); // nundefsym: covers 5 of 6
        let (_, symbols) = parse_fixture8(&fixture);
        let report = parse_dysymtab8(&fixture.bytes, &symbols).expect("parses");
        assert!(report.issues.iter().any(|i| matches!(
            i,
            DysymtabIssue8::SymbolPartitionMismatch { covered: 5, symbol_count: 6 }
        )));
    }

    #[test]
    fn indirect_resolves_lazy_got_and_stubs() {
        let fixture = build_fixture8(true);
        let (_, symbols) = parse_fixture8(&fixture);
        let report = resolve_indirect_from_image8(&fixture.bytes, &symbols).expect("resolves");
        assert!(report.is_clean8(), "{:?}", report.issues);
        assert_eq!(report.indirect_count, 5);
        assert_eq!(report.bindings.len(), 5);
        assert_eq!(report.lazy_count, 2);
        assert_eq!(report.non_lazy_count, 1);
        assert_eq!(report.stub_count, 2);
        assert_eq!(report.local_count, 1);
        assert_eq!(report.absolute_count, 1);

        let lazy = report.binding_at8(BASE8 + 0x4000).expect("lazy slot");
        assert_eq!(lazy.kind, IndirectSlotKind8::Lazy);
        assert_eq!(lazy.symbol_name.as_deref(), Some("_lazy1"));
        assert_eq!(lazy.symbol_index, Some(3));
        assert!(lazy.weak);
        assert!(lazy.weak_reference);
        assert!(!lazy.weak_definition);

        let local = report.binding_at8(BASE8 + 0x4008).expect("local slot");
        assert_eq!(local.target, IndirectTarget8::Local);
        assert!(local.symbol_name.is_none());

        let got = report.binding_at8(BASE8 + 0x4010).expect("got slot");
        assert_eq!(got.kind, IndirectSlotKind8::NonLazy);
        assert_eq!(got.symbol_name.as_deref(), Some("_got1"));

        let stubs = report.bindings_in_section8("__TEXT", "__stubs");
        assert_eq!(stubs.len(), 2);
        assert_eq!(stubs[0].symbol_name.as_deref(), Some("_stub1"));
        assert_eq!(stubs[0].slot_address, BASE8 + (fixture.text_off + TEXT_SIZE8) as u64);
        assert_eq!(stubs[1].target, IndirectTarget8::Absolute);
        assert_eq!(stubs[1].slot_address, stubs[0].slot_address + 12);
    }

    #[test]
    fn indirect_sections_read_reserved_values_from_raw() {
        let fixture = build_fixture8(true);
        let sections = indirect_sections_from_raw8(&fixture.bytes).expect("sections");
        assert_eq!(sections.len(), 3);
        let stubs = sections.iter().find(|s| s.section == "__stubs").unwrap();
        assert_eq!(stubs.reserved1, 3);
        assert_eq!(stubs.stub_stride8(), 12);
        assert_eq!(stubs.slot_count8(), 2);
        let la = sections.iter().find(|s| s.section == "__la_symbol_ptr").unwrap();
        assert_eq!(la.kind8(), Some(IndirectSlotKind8::Lazy));
        assert_eq!(la.slot_count8(), 2);
    }

    #[test]
    fn indirect_flags_reserved_range_and_bad_sections() {
        let fixture = build_fixture8(true);
        let (_, symbols) = parse_fixture8(&fixture);
        let table = parse_dysymtab8(&fixture.bytes, &symbols).unwrap().table.unwrap();
        let sections = vec![
            // reserved1 4 with 2 slots: second slot past the table.
            SectionIndirect8::lazy8("__DATA", "__la_symbol_ptr", BASE8 + 0x4000, 16, 4),
            // 12 bytes is not a whole number of 8-byte slots.
            SectionIndirect8::non_lazy8("__DATA", "__got", BASE8 + 0x4020, 12, 0),
            // Zero stub stride.
            SectionIndirect8::stubs8("__TEXT", "__stubs", BASE8 + 0x2000, 24, 0, 0),
            // Not an indirect section type.
            SectionIndirect8::new8("__TEXT", "__text", 0x8000_0400, BASE8, 64, 0, 0),
        ];
        let report = resolve_indirect8(&fixture.bytes, &table, &symbols, &sections).unwrap();
        assert!(report.issues.iter().any(|i| matches!(
            i,
            IndirectIssue8::ReservedRangePastTable { reserved1: 4, slots: 2, .. }
        )));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            IndirectIssue8::SectionSizeNotDivisible { size: 12, slot_size: 8, .. }
        )));
        assert!(report
            .issues
            .iter()
            .any(|i| matches!(i, IndirectIssue8::ZeroStubStride { .. })));
        assert!(report
            .issues
            .iter()
            .any(|i| matches!(i, IndirectIssue8::SectionNotIndirect { .. })));
        // Only in-range slots bind: lazy slot 0 (ABS) and got slot 0.
        assert_eq!(report.bindings.len(), 2);
    }

    #[test]
    fn indirect_flags_bad_symbol_index() {
        let mut fixture = build_fixture8(true);
        // First indirect entry becomes symbol 999.
        let at = fixture.indirect_off;
        fixture.bytes[at..at + 4].copy_from_slice(&999u32.to_le_bytes());
        let (_, symbols) = parse_fixture8(&fixture);
        let report = resolve_indirect_from_image8(&fixture.bytes, &symbols).unwrap();
        assert!(report.issues.iter().any(|i| matches!(
            i,
            IndirectIssue8::SymbolIndexPastTable { symbol_index: 999, symbol_count: 6, .. }
        )));
        assert_eq!(report.invalid_count, 1);
        let bad = report.binding_at8(BASE8 + 0x4000).unwrap();
        assert_eq!(bad.target, IndirectTarget8::Invalid);
    }

    #[test]
    fn function_index_resolves_all_21_starts() {
        let fixture = build_fixture8(true);
        let (image, symbols) = parse_fixture8(&fixture);
        let index = build_function_index8(&fixture.bytes, &image, &symbols).expect("index");
        assert_eq!(index.starts.len(), FUNCTION_COUNT8);
        assert_eq!(index.resolved_start_count8(), FUNCTION_COUNT8);
        let probes: Vec<u64> = index.starts.iter().map(|s| s + 4).collect();
        assert_eq!(index.count_resolved8(&probes), FUNCTION_COUNT8);

        let first = index.lookup8(index.starts[0] + 4);
        assert_eq!(first.function_start, Some(index.starts[0]));
        assert_eq!(first.offset_in_function, Some(4));
        assert_eq!(first.function_size, Some(16));
        assert_eq!(first.symbol_name.as_deref(), Some("_main"));
        assert_eq!(first.symbol_offset, Some(4));
        assert_eq!(first.section_label8().as_deref(), Some("__TEXT,__text"));
        assert!(!first.in_data_in_code);

        // Between _main (+0) and _weakdef (+32): nearest
        // symbol is _local at +16.
        let mid = index.lookup8(BASE8 + fixture.text_off as u64 + 20);
        assert_eq!(mid.symbol_name.as_deref(), Some("_local"));
        assert_eq!(mid.symbol_offset, Some(4));
        // Before the first symbol: no symbol, no function.
        let before = index.lookup8(BASE8 + 8);
        assert!(before.symbol_name.is_none());
        assert!(!before.is_function8());
    }

    #[test]
    fn function_index_lookup_data_and_outside() {
        let fixture = build_fixture8(true);
        let (image, symbols) = parse_fixture8(&fixture);
        let index = build_function_index8(&fixture.bytes, &image, &symbols).expect("index");

        let data_addr = BASE8 + fixture.text_off as u64 + 8;
        let in_data = index.lookup8(data_addr);
        assert!(in_data.in_data_in_code);
        assert_eq!(in_data.data_in_code_kind, Some(DataInCodeKind::Data));

        let got = index.lookup8(BASE8 + 0x4010);
        assert_eq!(got.section_label8().as_deref(), Some("__DATA,__got"));
        assert!(!got.is_function8());
        assert!(!got.in_data_in_code);

        let outside = index.lookup8(0x1000);
        assert!(outside.function_start.is_none());
        assert!(outside.section_name.is_none());
        assert!(!outside.in_data_in_code);
    }

    #[test]
    fn function_audit_clean_on_fixture() {
        let fixture = build_fixture8(true);
        let (image, symbols) = parse_fixture8(&fixture);
        let index = build_function_index8(&fixture.bytes, &image, &symbols).expect("index");
        let audit = index.audit8();
        assert!(audit.is_clean8(), "{:?}", audit.issues);
        assert_eq!(audit.function_count, FUNCTION_COUNT8);
        assert_eq!(audit.declared_function_count, FUNCTION_COUNT8);
        assert_eq!(audit.data_in_code_count, 2);
        assert_eq!(audit.jump_table_count, 1);
        assert_eq!(audit.defined_symbol_count, 3);
        assert_eq!(audit.executable_section_count, 2);
    }

    fn manual_image8() -> MachOImage {
        let mut text = Segment {
            name: "__TEXT".to_string(),
            vmaddr: BASE8,
            vmsize: 0x4000,
            fileoff: 0,
            filesize: 0x4000,
            maxprot: 7,
            initprot: 5,
            flags: 0,
            sections: vec![Section {
                name: "__text".to_string(),
                segment_name: "__TEXT".to_string(),
                addr: BASE8,
                size: 0x1000,
                offset: 0,
                flags: 0x8000_0400,
            }],
        };
        text.sections[0].addr = BASE8;
        let data = Segment {
            name: "__DATA".to_string(),
            vmaddr: BASE8 + 0x4000,
            vmsize: 0x4000,
            fileoff: 0x4000,
            filesize: 0x1000,
            maxprot: 3,
            initprot: 3,
            flags: 0,
            sections: vec![Section {
                name: "__data".to_string(),
                segment_name: "__DATA".to_string(),
                addr: BASE8 + 0x4000,
                size: 0x100,
                offset: 0x4000,
                flags: 0,
            }],
        };
        MachOImage {
            architecture: Architecture::Arm64,
            file_type: FileType::Execute,
            flags: 0,
            segments: vec![text, data],
            dependencies: Vec::new(),
            install_name: None,
            rpaths: Vec::new(),
            exports_trie: None,
            chained_fixups: None,
            dyld_info: None,
            symtab: None,
            entry_offset: Some(0x100),
            uuid: None,
            build_platform: None,
            encryption_info: None,
            load_command_kinds: Vec::new(),
        }
    }

    fn manual_symbols8() -> SymbolTable7 {
        let entry = |index: usize, name: &str, value: u64| SymbolEntry7 {
            index,
            name: name.to_string(),
            kind: SymbolKind7::Section,
            external: true,
            private_external: false,
            section_index: Some(1),
            desc: 0,
            value,
            indirect_name: None,
        };
        SymbolTable7 {
            present: true,
            entries: vec![
                entry(0, "_main", BASE8 + 0x100),
                entry(1, "_helper", BASE8 + 0x180),
            ],
        }
    }

    #[test]
    fn function_audit_flags_bad_starts_and_data() {
        let image = manual_image8();
        let symbols = manual_symbols8();
        let starts = vec![
            BASE8 + 0x102, // unaligned, and out of order
            BASE8 + 0x100,
            BASE8 + 0x100, // duplicate
            BASE8 + 0x200, // inside the data range below
            BASE8 + 0x4000, // in __DATA, not executable
        ];
        let dic = vec![
            DataInCodeEntry {
                offset: 0x200,
                length: 16,
                kind: DataInCodeKind::Data,
            },
            DataInCodeEntry {
                offset: 0x300,
                length: 6,
                kind: DataInCodeKind::JumpTable32,
            },
            DataInCodeEntry {
                offset: 0x400,
                length: 0,
                kind: DataInCodeKind::Data,
            },
        ];
        let index = FunctionIndex8::from_parts8(BASE8, starts, dic, &symbols, Some(&image));
        let audit = index.audit8();
        assert!(!audit.is_clean8());
        assert!(audit
            .issues
            .iter()
            .any(|i| matches!(i, FunctionAuditIssue8::UnalignedStart { .. })));
        assert!(audit
            .issues
            .iter()
            .any(|i| matches!(i, FunctionAuditIssue8::DuplicateStart { .. })));
        assert!(audit
            .issues
            .iter()
            .any(|i| matches!(i, FunctionAuditIssue8::StartsNotSorted { .. })));
        assert!(audit.issues.iter().any(|i| matches!(
            i,
            FunctionAuditIssue8::StartInsideDataInCode { entry_offset: 0x200, .. }
        )));
        assert!(audit.issues.iter().any(|i| matches!(
            i,
            FunctionAuditIssue8::StartOutsideExecutableSection { address } if *address == BASE8 + 0x4000
        )));
        assert!(audit.issues.iter().any(|i| matches!(
            i,
            FunctionAuditIssue8::JumpTableLengthNotDivisible { entry_size: 4, .. }
        )));
        assert!(audit
            .issues
            .iter()
            .any(|i| matches!(i, FunctionAuditIssue8::ZeroLengthDataInCode { .. })));

        // Lookup still works off the sorted starts.
        let hit = index.lookup8(BASE8 + 0x190);
        assert_eq!(hit.symbol_name.as_deref(), Some("_helper"));
        assert_eq!(hit.symbol_offset, Some(0x10));
        assert_eq!(hit.function_start, Some(BASE8 + 0x102));
    }
}
