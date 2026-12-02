//! Mach-O loader round 4: chained-import ordinal resolution
//! against the export graph, atomic chain patching, and the
//! load gate an image must pass before mapping.
//!
//! Round 3 resolves exports across images; this round closes
//! the loop for chained fixups. A bind fixup names an import
//! by ordinal; the import record names a library by ordinal
//! (positive: the importing image's dependency list, 1-based;
//! 0: the image itself; -1: the main executable; -2: flat
//! lookup; -3: weak lookup, the `BIND_SPECIAL_DYLIB_*` values
//! from `mach-o/loader.h`). Resolution goes through the real
//! `ExportGraph`, so reexports are followed and weak
//! definitions coalesce the way dyld does. An unresolved weak
//! import binds 0; an unresolved strong import fails the
//! whole plan, and patching a page validates every slot
//! before writing any of them.
//!
//! The load gate checks what the mapper relies on: no
//! nonzero `cryptid` (FairPlay-encrypted images are refused,
//! never decrypted), segment VM and file ranges that do not
//! overflow or overlap, protections inside `VM_PROT_*` with
//! `initprot` inside `maxprot` and never writable+executable,
//! and sections that sit inside their segment at the
//! alignment their `section_64` declares. Section alignment
//! is read from the raw load commands because the parsed
//! `Section` does not carry it.

use crate::round3::{ExportGraph, GraphResolution};
use crate::LoaderError;
use macho_parser::round2::{
    load_commands, parse_chained_fixups_header, ChainFixup, ChainFixupKind, DataRegion,
};
use macho_parser::round3::validate_chained_fixups;
use macho_parser::{MachOImage, Region, LC_SEGMENT_64};
use std::collections::HashSet;

// ---------------------------------------------------------------------
// Chained imports
// ---------------------------------------------------------------------

/// `BIND_SPECIAL_DYLIB_SELF`: the importing image itself.
pub const BIND_SPECIAL_DYLIB_SELF: i32 = 0;
/// `BIND_SPECIAL_DYLIB_MAIN_EXECUTABLE`.
pub const BIND_SPECIAL_DYLIB_MAIN_EXECUTABLE: i32 = -1;
/// `BIND_SPECIAL_DYLIB_FLAT_LOOKUP`.
pub const BIND_SPECIAL_DYLIB_FLAT_LOOKUP: i32 = -2;
/// `BIND_SPECIAL_DYLIB_WEAK_LOOKUP`: flat lookup where an
/// unresolved symbol binds 0 instead of failing.
pub const BIND_SPECIAL_DYLIB_WEAK_LOOKUP: i32 = -3;

/// One `dyld_chained_import` record, decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainedImport4 {
    /// Library ordinal: positive indexes the importing
    /// image's dependencies 1-based; the `BIND_SPECIAL_*`
    /// values select self/main/flat/weak lookup.
    pub lib_ordinal: i32,
    /// A weak import binds 0 when no image defines it.
    pub weak: bool,
    pub name: String,
    /// Addend carried by the import record (formats 2 and 3).
    pub addend: i64,
}

fn region_bytes<'a>(data: &'a [u8], region: Region) -> Result<&'a [u8], LoaderError> {
    let start = region.offset as usize;
    let end = start
        .checked_add(region.size as usize)
        .ok_or(LoaderError::NotImplemented("chained fixups region overflows"))?;
    data.get(start..end)
        .ok_or(LoaderError::NotImplemented("chained fixups region past end of file"))
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32, LoaderError> {
    bytes
        .get(offset..offset + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .ok_or(LoaderError::NotImplemented("chained import past end of region"))
}

fn u64_at(bytes: &[u8], offset: usize) -> Result<u64, LoaderError> {
    bytes
        .get(offset..offset + 8)
        .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
        .ok_or(LoaderError::NotImplemented("chained import past end of region"))
}

/// Decode the chained imports table of one fixups payload.
/// The payload is validated first (header, starts, import
/// bounds, name offsets); a zlib-compressed symbol pool
/// (`symbols_format` 1) is refused because the names cannot
/// be read without decompressing it.
pub fn parse_chained_imports4(
    data: &[u8],
    region: Region,
) -> Result<Vec<ChainedImport4>, LoaderError> {
    let validation = validate_chained_fixups(
        data,
        DataRegion {
            dataoff: region.offset,
            datasize: region.size,
        },
    )
    .map_err(|_| LoaderError::NotImplemented("chained fixups payload does not validate"))?;
    if validation.symbols_compressed {
        return Err(LoaderError::NotImplemented(
            "compressed chained symbol pool is not decoded",
        ));
    }
    let bytes = region_bytes(data, region.clone())?;
    let header = parse_chained_fixups_header(data, region.offset as usize)
        .map_err(|_| LoaderError::NotImplemented("chained fixups header does not parse"))?;
    let entry_size = match header.imports_format {
        1 => 4usize,
        2 => 8usize,
        3 => 16usize,
        _ => {
            return Err(LoaderError::NotImplemented(
                "unsupported chained imports format",
            ))
        }
    };
    let mut imports = Vec::with_capacity(header.imports_count as usize);
    for i in 0..header.imports_count as usize {
        let at = header.imports_offset as usize + i * entry_size;
        let (lib_ordinal, weak, name_offset, addend) = if header.imports_format == 3 {
            let v = u64_at(bytes, at)?;
            (
                (v & 0xffff) as u16 as i16 as i32,
                (v >> 16) & 1 != 0,
                ((v >> 32) & 0xffff_ffff) as usize,
                u64_at(bytes, at + 8)? as i64,
            )
        } else {
            let v = u32_at(bytes, at)?;
            let addend = if header.imports_format == 2 {
                u32_at(bytes, at + 4)? as i32 as i64
            } else {
                0
            };
            (
                (v & 0xff) as u8 as i8 as i32,
                (v >> 8) & 1 != 0,
                ((v >> 9) & 0x7f_ffff) as usize,
                addend,
            )
        };
        let name_at = header.symbols_offset as usize + name_offset;
        let tail = bytes
            .get(name_at..)
            .ok_or(LoaderError::NotImplemented("chained import name past end of region"))?;
        let nul = tail
            .iter()
            .position(|b| *b == 0)
            .ok_or(LoaderError::NotImplemented("chained import name is not terminated"))?;
        let name = std::str::from_utf8(&tail[..nul])
            .map_err(|_| LoaderError::NotImplemented("chained import name is not UTF-8"))?
            .to_string();
        imports.push(ChainedImport4 {
            lib_ordinal,
            weak,
            name,
            addend,
        });
    }
    Ok(imports)
}

// ---------------------------------------------------------------------
// Ordinal resolution against the export graph
// ---------------------------------------------------------------------

/// How an import's library ordinal selected its lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookupVia4 {
    /// Positive ordinal: the named dependency.
    TwoLevel,
    /// Ordinal 0: the importing image.
    SelfImage,
    /// Ordinal -1: the main executable.
    MainExecutable,
    /// Ordinal -2: flat lookup across the graph.
    Flat,
    /// Ordinal -3: flat lookup, unresolved binds 0.
    WeakLookup,
}

/// What one import resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportResolution4 {
    Defined {
        image: String,
        address: u64,
        weak_definition: bool,
        via: LookupVia4,
    },
    /// A stub-and-resolver export: binds land on the stub;
    /// the resolver is recorded for the caller that patches
    /// the GOT slot after running it.
    StubAndResolver {
        image: String,
        stub: u64,
        resolver: u64,
        via: LookupVia4,
    },
    /// Unresolved, but the import (or the weak-lookup
    /// ordinal) allows binding 0.
    WeakZero { via: LookupVia4 },
    /// Unresolved strong import: the load must fail.
    Unresolved { via: LookupVia4 },
}

impl ImportResolution4 {
    /// The address a bind writes before addends, when the
    /// resolution binds at all.
    pub fn bound_address(&self) -> Option<u64> {
        match self {
            Self::Defined { address, .. } => Some(*address),
            Self::StubAndResolver { stub, .. } => Some(*stub),
            Self::WeakZero { .. } => Some(0),
            Self::Unresolved { .. } => None,
        }
    }
}

fn basename(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

/// Resolve in one named image, trying the install name as
/// recorded and then its final path component (graphs are
/// keyed by install name, dependencies record full paths).
fn resolve_named(graph: &ExportGraph, image: &str, name: &str) -> GraphResolution {
    match graph.resolve_in(image, name) {
        hit @ (GraphResolution::Defined { .. } | GraphResolution::StubAndResolver { .. }) => hit,
        GraphResolution::Unresolved { .. } => {
            let base = basename(image);
            if base != image {
                graph.resolve_in(base, name)
            } else {
                GraphResolution::Unresolved {
                    name: name.to_string(),
                    hops: 0,
                }
            }
        }
    }
}

/// Resolve one chained import for `importing_image`, whose
/// dependency install names are `dependencies` (load-command
/// order). `main_image` names the main executable for
/// ordinal -1; without one, -1 is unresolved.
pub fn resolve_import4(
    graph: &ExportGraph,
    importing_image: &str,
    dependencies: &[String],
    main_image: Option<&str>,
    import: &ChainedImport4,
) -> ImportResolution4 {
    let (via, resolution) = match import.lib_ordinal {
        BIND_SPECIAL_DYLIB_SELF => (
            LookupVia4::SelfImage,
            resolve_named(graph, importing_image, &import.name),
        ),
        BIND_SPECIAL_DYLIB_MAIN_EXECUTABLE => (
            LookupVia4::MainExecutable,
            match main_image {
                Some(main) => resolve_named(graph, main, &import.name),
                None => GraphResolution::Unresolved {
                    name: import.name.clone(),
                    hops: 0,
                },
            },
        ),
        BIND_SPECIAL_DYLIB_FLAT_LOOKUP => {
            (LookupVia4::Flat, graph.resolve_flat(&import.name))
        }
        BIND_SPECIAL_DYLIB_WEAK_LOOKUP => {
            (LookupVia4::WeakLookup, graph.resolve_flat(&import.name))
        }
        ordinal if ordinal > 0 => (
            LookupVia4::TwoLevel,
            match dependencies.get((ordinal - 1) as usize) {
                Some(dep) => resolve_named(graph, dep, &import.name),
                None => GraphResolution::Unresolved {
                    name: import.name.clone(),
                    hops: 0,
                },
            },
        ),
        _ => (
            LookupVia4::TwoLevel,
            GraphResolution::Unresolved {
                name: import.name.clone(),
                hops: 0,
            },
        ),
    };
    match resolution {
        GraphResolution::Defined {
            image,
            address,
            weak,
        } => ImportResolution4::Defined {
            image,
            address,
            weak_definition: weak,
            via,
        },
        GraphResolution::StubAndResolver {
            image,
            stub,
            resolver,
        } => ImportResolution4::StubAndResolver {
            image,
            stub,
            resolver,
            via,
        },
        GraphResolution::Unresolved { .. } => {
            if import.weak || via == LookupVia4::WeakLookup {
                ImportResolution4::WeakZero { via }
            } else {
                ImportResolution4::Unresolved { via }
            }
        }
    }
}

// ---------------------------------------------------------------------
// Chain planning and atomic patching
// ---------------------------------------------------------------------

/// One fixup with its final value computed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFixup4 {
    /// Byte offset of the pointer inside its page.
    pub offset: usize,
    /// The value to write.
    pub value: u64,
    pub kind: PlannedKind4,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannedKind4 {
    Rebase,
    Bind {
        import: usize,
        resolution: ImportResolution4,
    },
}

/// A whole chain planned: every value computed, nothing
/// written yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainPlan4 {
    pub fixups: Vec<PlannedFixup4>,
    pub rebase_count: usize,
    pub bind_count: usize,
    /// Binds that landed on 0 through a weak import.
    pub weak_zero_count: usize,
    /// Binds that landed on a stub-and-resolver stub.
    pub stub_count: usize,
}

fn add_signed(address: u64, addend: i64) -> Option<u64> {
    if addend >= 0 {
        address.checked_add(addend as u64)
    } else {
        address.checked_sub(addend.unsigned_abs())
    }
}

/// Plan one page's chain: rebases become `base + target`;
/// binds resolve their import through the graph and add the
/// import addend and the chain addend. An unresolved strong
/// import, an import ordinal past the table, or an addend
/// overflow fails the whole plan.
pub fn plan_chain4(
    fixups: &[ChainFixup],
    imports: &[ChainedImport4],
    graph: &ExportGraph,
    importing_image: &str,
    dependencies: &[String],
    main_image: Option<&str>,
    base: u64,
) -> Result<ChainPlan4, LoaderError> {
    let mut planned = Vec::with_capacity(fixups.len());
    let mut rebase_count = 0;
    let mut bind_count = 0;
    let mut weak_zero_count = 0;
    let mut stub_count = 0;
    for fixup in fixups {
        match fixup.kind {
            ChainFixupKind::Rebase { target } => {
                let value = base
                    .checked_add(target)
                    .ok_or(LoaderError::NotImplemented("rebase target overflows"))?;
                rebase_count += 1;
                planned.push(PlannedFixup4 {
                    offset: fixup.offset,
                    value,
                    kind: PlannedKind4::Rebase,
                });
            }
            ChainFixupKind::Bind { ordinal, addend } => {
                let import = imports.get(ordinal as usize).ok_or(
                    LoaderError::NotImplemented("bind ordinal past the imports table"),
                )?;
                let resolution =
                    resolve_import4(graph, importing_image, dependencies, main_image, import);
                let bound = resolution.bound_address().ok_or(
                    LoaderError::NotImplemented("unresolved strong chained import"),
                )?;
                if matches!(resolution, ImportResolution4::WeakZero { .. }) {
                    weak_zero_count += 1;
                }
                if matches!(resolution, ImportResolution4::StubAndResolver { .. }) {
                    stub_count += 1;
                }
                let value = add_signed(bound, import.addend)
                    .and_then(|v| add_signed(v, addend as i64))
                    .ok_or(LoaderError::NotImplemented("bind target overflows"))?;
                bind_count += 1;
                planned.push(PlannedFixup4 {
                    offset: fixup.offset,
                    value,
                    kind: PlannedKind4::Bind {
                        import: ordinal as usize,
                        resolution,
                    },
                });
            }
        }
    }
    Ok(ChainPlan4 {
        fixups: planned,
        rebase_count,
        bind_count,
        weak_zero_count,
        stub_count,
    })
}

/// Write a planned chain into a page. Every slot is
/// validated first (inside the page, 4-byte aligned,
/// non-overlapping), so a bad plan writes nothing.
pub fn apply_chain_plan4(page: &mut [u8], plan: &ChainPlan4) -> Result<usize, LoaderError> {
    let mut slots: Vec<(usize, usize)> = Vec::with_capacity(plan.fixups.len());
    for fixup in &plan.fixups {
        let end = fixup
            .offset
            .checked_add(8)
            .ok_or(LoaderError::NotImplemented("fixup offset overflows"))?;
        if end > page.len() {
            return Err(LoaderError::NotImplemented("fixup past the end of the page"));
        }
        if fixup.offset % 4 != 0 {
            return Err(LoaderError::NotImplemented("fixup slot is not 4-byte aligned"));
        }
        slots.push((fixup.offset, end));
    }
    let mut sorted = slots.clone();
    sorted.sort_unstable();
    for pair in sorted.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err(LoaderError::NotImplemented("fixup slots overlap"));
        }
    }
    for fixup in &plan.fixups {
        page[fixup.offset..fixup.offset + 8].copy_from_slice(&fixup.value.to_le_bytes());
    }
    Ok(plan.fixups.len())
}

// ---------------------------------------------------------------------
// Load gate
// ---------------------------------------------------------------------

/// VM_PROT_READ | VM_PROT_WRITE | VM_PROT_EXECUTE.
const VM_PROT_ALL: u32 = 0x7;
const VM_PROT_WRITE: u32 = 0x2;
const VM_PROT_EXECUTE: u32 = 0x4;
/// Section types with no file bytes (`S_ZEROFILL`,
/// `S_THREAD_LOCAL_ZEROFILL`): their `offset` is meaningless.
const S_ZEROFILL: u32 = 0x1;
const S_THREAD_LOCAL_ZEROFILL: u32 = 0x12;

/// One reason an image must not be mapped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadRefusal4 {
    /// Nonzero `cryptid`: FairPlay-encrypted. Refused,
    /// never decrypted.
    Encrypted { cryptid: u32 },
    SegmentRangeOverflow { segment: String },
    SegmentFileOverflow { segment: String },
    SegmentFilePastEnd { segment: String },
    SegmentFileLargerThanVm { segment: String },
    SegmentUnaligned { segment: String },
    SegmentOverlap { first: String, second: String },
    ProtectionBitsInvalid { segment: String, prot: u32 },
    InitProtExceedsMaxProt { segment: String },
    WritableExecutable { segment: String },
    SectionOutsideSegment { segment: String, section: String },
    SectionFileOutsideSegment { segment: String, section: String },
    SectionMisaligned {
        segment: String,
        section: String,
        align_log2: u32,
    },
    SectionAlignTooLarge {
        segment: String,
        section: String,
        align_log2: u32,
    },
    SegmentCommandMalformed { segment: String },
}

/// The load gate's verdict over one image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadGateReport4 {
    pub refusals: Vec<LoadRefusal4>,
    pub segment_count: usize,
    pub section_count: usize,
    pub encrypted: bool,
}

impl LoadGateReport4 {
    pub fn is_loadable(&self) -> bool {
        self.refusals.is_empty()
    }
}

/// Section alignments from the raw `LC_SEGMENT_64` commands,
/// keyed by (segment name, section name) in command order.
/// Returns the alignments plus the segment names whose
/// command size does not match their section count.
fn raw_section_alignments(
    data: &[u8],
) -> Result<(Vec<(String, String, u32)>, Vec<String>), LoaderError> {
    let views = load_commands(data)
        .map_err(|_| LoaderError::NotImplemented("load commands do not walk"))?;
    let mut alignments = Vec::new();
    let mut malformed = Vec::new();
    for view in views {
        if view.cmd != LC_SEGMENT_64 {
            continue;
        }
        let body = view.body;
        if body.len() < 64 {
            malformed.push(String::new());
            continue;
        }
        let segname = cstr16(&body[0..16]);
        let nsects = u32::from_le_bytes(body[56..60].try_into().unwrap()) as usize;
        if body.len() < 64 + nsects * 80 {
            malformed.push(segname);
            continue;
        }
        for i in 0..nsects {
            let at = 64 + i * 80;
            let sectname = cstr16(&body[at..at + 16]);
            let align = u32::from_le_bytes(body[at + 52..at + 56].try_into().unwrap());
            alignments.push((segname.clone(), sectname, align));
        }
    }
    Ok((alignments, malformed))
}

fn cstr16(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// Assess one image against the load gate. `data` is the
/// image's file bytes (for section alignments and the file
/// length). Every refusal found is reported, not just the
/// first, so a bad image is refused with its full list.
pub fn assess_load4(image: &MachOImage, data: &[u8]) -> Result<LoadGateReport4, LoaderError> {
    let mut refusals = Vec::new();
    let encrypted = image
        .encryption_info
        .map(|info| info.is_encrypted())
        .unwrap_or(false);
    if let Some(info) = &image.encryption_info {
        if info.is_encrypted() {
            refusals.push(LoadRefusal4::Encrypted {
                cryptid: info.cryptid,
            });
        }
    }

    let file_len = data.len() as u64;
    let mut spans: Vec<(u64, u64, &str)> = Vec::new();
    for seg in &image.segments {
        let vm_end = match seg.vmaddr.checked_add(seg.vmsize) {
            Some(end) => end,
            None => {
                refusals.push(LoadRefusal4::SegmentRangeOverflow {
                    segment: seg.name.clone(),
                });
                continue;
            }
        };
        if seg.vmsize > 0 {
            spans.push((seg.vmaddr, vm_end, seg.name.as_str()));
            if seg.vmaddr % 0x1000 != 0 {
                refusals.push(LoadRefusal4::SegmentUnaligned {
                    segment: seg.name.clone(),
                });
            }
        }
        match seg.fileoff.checked_add(seg.filesize) {
            Some(file_end) => {
                if file_end > file_len {
                    refusals.push(LoadRefusal4::SegmentFilePastEnd {
                        segment: seg.name.clone(),
                    });
                }
            }
            None => refusals.push(LoadRefusal4::SegmentFileOverflow {
                segment: seg.name.clone(),
            }),
        }
        if seg.filesize > seg.vmsize {
            refusals.push(LoadRefusal4::SegmentFileLargerThanVm {
                segment: seg.name.clone(),
            });
        }
        for prot in [seg.maxprot, seg.initprot] {
            if prot & !VM_PROT_ALL != 0 {
                refusals.push(LoadRefusal4::ProtectionBitsInvalid {
                    segment: seg.name.clone(),
                    prot,
                });
            }
        }
        if seg.initprot & !seg.maxprot != 0 {
            refusals.push(LoadRefusal4::InitProtExceedsMaxProt {
                segment: seg.name.clone(),
            });
        }
        if seg.initprot & VM_PROT_WRITE != 0 && seg.initprot & VM_PROT_EXECUTE != 0 {
            refusals.push(LoadRefusal4::WritableExecutable {
                segment: seg.name.clone(),
            });
        }
    }
    spans.sort_by_key(|span| span.0);
    for pair in spans.windows(2) {
        if pair[0].1 > pair[1].0 {
            refusals.push(LoadRefusal4::SegmentOverlap {
                first: pair[0].2.to_string(),
                second: pair[1].2.to_string(),
            });
        }
    }

    let (alignments, malformed) = raw_section_alignments(data)?;
    for segment in malformed {
        refusals.push(LoadRefusal4::SegmentCommandMalformed { segment });
    }
    let mut align_iter = alignments.iter();
    let mut section_count = 0usize;
    for seg in &image.segments {
        let vm_end = seg.vmaddr.saturating_add(seg.vmsize);
        let file_end = seg.fileoff.saturating_add(seg.filesize);
        for section in &seg.sections {
            section_count += 1;
            let align_log2 = align_iter
                .next()
                .filter(|(segname, sectname, _)| {
                    segname == &seg.name && sectname == &section.name
                })
                .map(|(_, _, align)| *align)
                .unwrap_or(0);
            let section_end = section.addr.saturating_add(section.size);
            if section.segment_name != seg.name
                || section.addr < seg.vmaddr
                || section_end > vm_end
            {
                refusals.push(LoadRefusal4::SectionOutsideSegment {
                    segment: seg.name.clone(),
                    section: section.name.clone(),
                });
            }
            let section_type = section.flags & 0xff;
            if section_type != S_ZEROFILL && section_type != S_THREAD_LOCAL_ZEROFILL {
                let sec_file_end = (section.offset as u64).saturating_add(section.size);
                if (section.offset as u64) < seg.fileoff || sec_file_end > file_end {
                    refusals.push(LoadRefusal4::SectionFileOutsideSegment {
                        segment: seg.name.clone(),
                        section: section.name.clone(),
                    });
                }
            }
            if align_log2 > 15 {
                refusals.push(LoadRefusal4::SectionAlignTooLarge {
                    segment: seg.name.clone(),
                    section: section.name.clone(),
                    align_log2,
                });
            } else if section.size > 0 && section.addr % (1u64 << align_log2) != 0 {
                refusals.push(LoadRefusal4::SectionMisaligned {
                    segment: seg.name.clone(),
                    section: section.name.clone(),
                    align_log2,
                });
            }
        }
    }

    Ok(LoadGateReport4 {
        refusals,
        segment_count: image.segments.len(),
        section_count,
        encrypted,
    })
}

/// The gate as a hard check: loadable images pass, refused
/// images fail with the first refusal named.
pub fn require_loadable4(image: &MachOImage, data: &[u8]) -> Result<LoadGateReport4, LoaderError> {
    let report = assess_load4(image, data)?;
    if report.is_loadable() {
        Ok(report)
    } else if report.encrypted {
        Err(LoaderError::NotImplemented(
            "encrypted Mach-O refused: nonzero cryptid",
        ))
    } else {
        Err(LoaderError::NotImplemented("image fails the load gate"))
    }
}

/// Segments an image maps, in address order, zero-size
/// segments excluded: the mapping list the gate approved.
pub fn mappable_segments4(image: &MachOImage) -> Vec<&str> {
    let mut names: Vec<(u64, &str)> = image
        .segments
        .iter()
        .filter(|seg| seg.vmsize > 0)
        .map(|seg| (seg.vmaddr, seg.name.as_str()))
        .collect();
    names.sort_by_key(|(addr, _)| *addr);
    let mut seen = HashSet::new();
    names
        .into_iter()
        .filter(|(_, name)| seen.insert(*name))
        .map(|(_, name)| name)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::round3::ImageExports;
    use macho_parser::{
        Architecture, Dependency, EncryptionInfo64, FileType, Region, Section, Segment,
    };

    fn push_uleb(buf: &mut Vec<u8>, mut v: u64) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            buf.push(b);
            if v == 0 {
                return;
            }
        }
    }

    fn push_cstr(buf: &mut Vec<u8>, s: &str) {
        buf.extend_from_slice(s.as_bytes());
        buf.push(0);
    }

    /// A trie with one leaf per (name, flags, address).
    fn simple_trie(entries: &[(&str, u64, u64)]) -> Vec<u8> {
        let mut nodes: Vec<Vec<u8>> = Vec::new();
        for (_, flags, address) in entries {
            let mut term = Vec::new();
            push_uleb(&mut term, *flags);
            push_uleb(&mut term, *address);
            let mut node = Vec::new();
            push_uleb(&mut node, term.len() as u64);
            node.extend_from_slice(&term);
            node.push(0);
            nodes.push(node);
        }
        let root_len = 2 + entries.iter().map(|(n, _, _)| n.len() + 2).sum::<usize>();
        let mut root = Vec::new();
        root.push(0);
        root.push(entries.len() as u8);
        let mut cursor = root_len;
        let mut offsets = Vec::new();
        for node in &nodes {
            offsets.push(cursor);
            cursor += node.len();
        }
        for ((name, _, _), offset) in entries.iter().zip(&offsets) {
            push_cstr(&mut root, name);
            push_uleb(&mut root, *offset as u64);
        }
        let mut trie = root;
        for node in nodes {
            trie.extend_from_slice(&node);
        }
        trie
    }

    fn image_with_trie(trie: &[u8], deps: Vec<Dependency>) -> MachOImage {
        MachOImage {
            architecture: Architecture::Arm64e,
            file_type: FileType::Dylib,
            flags: 0,
            segments: Vec::new(),
            dependencies: deps,
            install_name: None,
            rpaths: Vec::new(),
            exports_trie: Some(Region {
                offset: 0,
                size: trie.len() as u32,
            }),
            chained_fixups: None,
            dyld_info: None,
            symtab: None,
            entry_offset: None,
            uuid: None,
            build_platform: None,
            encryption_info: None,
            load_command_kinds: Vec::new(),
        }
    }

    fn exports(trie: &[u8], slide: u64) -> ImageExports {
        ImageExports::from_image(trie, &image_with_trie(trie, Vec::new()), slide).expect("exports")
    }

    fn import(lib_ordinal: i32, weak: bool, name: &str) -> ChainedImport4 {
        ChainedImport4 {
            lib_ordinal,
            weak,
            name: name.to_string(),
            addend: 0,
        }
    }

    fn graph() -> ExportGraph {
        let mut graph = ExportGraph::new();
        graph.add_image(
            "libA.dylib",
            exports(&simple_trie(&[("_a", 0, 0x100), ("_shared", 0x04, 0x200)]), 0x1000_0000),
        );
        graph.add_image(
            "libB.dylib",
            exports(&simple_trie(&[("_b", 0, 0x300), ("_shared", 0, 0x400)]), 0x2000_0000),
        );
        graph.add_image(
            "libMain.dylib",
            exports(&simple_trie(&[("_main", 0, 0x500)]), 0x3000_0000),
        );
        graph
    }

    #[test]
    fn ordinals_resolve_two_level_self_main_flat_and_weak() {
        let graph = graph();
        let deps = vec!["/usr/lib/libA.dylib".to_string(), "/usr/lib/libB.dylib".to_string()];
        // Two-level through the recorded path, keyed by basename.
        assert_eq!(
            resolve_import4(&graph, "libMain.dylib", &deps, None, &import(2, false, "_b")),
            ImportResolution4::Defined {
                image: "libB.dylib".to_string(),
                address: 0x2000_0300,
                weak_definition: false,
                via: LookupVia4::TwoLevel,
            }
        );
        // Self ordinal.
        assert!(matches!(
            resolve_import4(&graph, "libMain.dylib", &deps, None, &import(0, false, "_main")),
            ImportResolution4::Defined { address: 0x3000_0500, via: LookupVia4::SelfImage, .. }
        ));
        // Main-executable ordinal needs the main image named.
        assert!(matches!(
            resolve_import4(&graph, "libA.dylib", &deps, Some("libMain.dylib"), &import(-1, false, "_main")),
            ImportResolution4::Defined { via: LookupVia4::MainExecutable, .. }
        ));
        assert!(matches!(
            resolve_import4(&graph, "libA.dylib", &deps, None, &import(-1, false, "_main")),
            ImportResolution4::Unresolved { via: LookupVia4::MainExecutable }
        ));
        // Flat lookup: the strong _shared in libB beats the
        // weak one in libA.
        assert!(matches!(
            resolve_import4(&graph, "libA.dylib", &deps, None, &import(-2, false, "_shared")),
            ImportResolution4::Defined { address: 0x2000_0400, weak_definition: false, via: LookupVia4::Flat, .. }
        ));
        // Weak lookup and weak imports bind 0; strong missing
        // imports and out-of-range ordinals do not.
        assert_eq!(
            resolve_import4(&graph, "libA.dylib", &deps, None, &import(-3, false, "_nope")),
            ImportResolution4::WeakZero { via: LookupVia4::WeakLookup }
        );
        assert_eq!(
            resolve_import4(&graph, "libA.dylib", &deps, None, &import(1, true, "_nope")),
            ImportResolution4::WeakZero { via: LookupVia4::TwoLevel }
        );
        assert_eq!(
            resolve_import4(&graph, "libA.dylib", &deps, None, &import(9, false, "_a")),
            ImportResolution4::Unresolved { via: LookupVia4::TwoLevel }
        );
    }

    #[test]
    fn chain_plan_applies_addends_and_weak_zero() {
        let graph = graph();
        let deps = vec!["libA.dylib".to_string()];
        let mut with_addend = import(1, false, "_a");
        with_addend.addend = 16;
        let imports = vec![with_addend, import(1, true, "_missing")];
        let fixups = vec![
            ChainFixup {
                offset: 0,
                kind: ChainFixupKind::Rebase { target: 0x40 },
            },
            ChainFixup {
                offset: 8,
                kind: ChainFixupKind::Bind {
                    ordinal: 0,
                    addend: 8,
                },
            },
            ChainFixup {
                offset: 16,
                kind: ChainFixupKind::Bind {
                    ordinal: 1,
                    addend: 0,
                },
            },
        ];
        let plan = plan_chain4(&fixups, &imports, &graph, "libMain.dylib", &deps, None, 0x4000_0000)
            .expect("plan");
        assert_eq!(plan.rebase_count, 1);
        assert_eq!(plan.bind_count, 2);
        assert_eq!(plan.weak_zero_count, 1);
        let mut page = vec![0u8; 64];
        assert_eq!(apply_chain_plan4(&mut page, &plan).unwrap(), 3);
        let word = |off: usize| u64::from_le_bytes(page[off..off + 8].try_into().unwrap());
        assert_eq!(word(0), 0x4000_0040);
        assert_eq!(word(8), 0x1000_0100 + 16 + 8);
        assert_eq!(word(16), 0);
        // A strong unresolved import fails the plan.
        let strong = vec![import(1, false, "_missing")];
        assert!(plan_chain4(&fixups[2..3], &strong, &graph, "libMain.dylib", &deps, None, 0).is_err());
        // Overlapping slots write nothing.
        let bad = ChainPlan4 {
            fixups: vec![
                PlannedFixup4 {
                    offset: 0,
                    value: 1,
                    kind: PlannedKind4::Rebase,
                },
                PlannedFixup4 {
                    offset: 4,
                    value: 2,
                    kind: PlannedKind4::Rebase,
                },
            ],
            rebase_count: 2,
            bind_count: 0,
            weak_zero_count: 0,
            stub_count: 0,
        };
        let mut page = vec![0u8; 64];
        assert!(apply_chain_plan4(&mut page, &bad).is_err());
        assert!(page.iter().all(|b| *b == 0));
    }

    /// A chained-fixups payload: header, one segment with no
    /// page starts, two format-1 imports, symbol pool.
    fn chained_payload() -> Vec<u8> {
        let mut buf = vec![0u8; 28];
        let starts_at = buf.len();
        buf.extend_from_slice(&1u32.to_le_bytes()); // seg_count
        buf.extend_from_slice(&0u32.to_le_bytes()); // seg 0: no fixups
        let imports_at = buf.len();
        // import 0: lib 1, strong, name offset 0
        buf.extend_from_slice(&1u32.to_le_bytes());
        // import 1: lib -3 (0xfd), weak, name offset 3
        let v = 0xfdu32 | (1 << 8) | (3 << 9);
        buf.extend_from_slice(&v.to_le_bytes());
        let symbols_at = buf.len();
        buf.extend_from_slice(b"_a\0_missing\0");
        let put = |buf: &mut Vec<u8>, at: usize, v: u32| {
            buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
        };
        put(&mut buf, 0, 1); // version
        put(&mut buf, 4, starts_at as u32);
        put(&mut buf, 8, imports_at as u32);
        put(&mut buf, 12, symbols_at as u32);
        put(&mut buf, 16, 2); // imports_count
        put(&mut buf, 20, 1); // imports_format
        put(&mut buf, 24, 0); // symbols_format
        buf
    }

    #[test]
    fn chained_imports_decode_from_payload() {
        let payload = chained_payload();
        let region = Region {
            offset: 0,
            size: payload.len() as u32,
        };
        let imports = parse_chained_imports4(&payload, region).expect("imports");
        assert_eq!(imports.len(), 2);
        assert_eq!(imports[0].lib_ordinal, 1);
        assert!(!imports[0].weak);
        assert_eq!(imports[0].name, "_a");
        assert_eq!(imports[1].lib_ordinal, -3);
        assert!(imports[1].weak);
        assert_eq!(imports[1].name, "_missing");
    }

    fn segment(name: &str, vmaddr: u64, vmsize: u64, initprot: u32) -> Segment {
        Segment {
            name: name.to_string(),
            vmaddr,
            vmsize,
            fileoff: 0,
            filesize: 0,
            maxprot: 7,
            initprot,
            flags: 0,
            sections: Vec::new(),
        }
    }

    fn gate_image() -> MachOImage {
        let mut text = segment("__TEXT", 0x1_0000_0000, 0x4000, 5);
        text.filesize = 0x4000;
        text.sections.push(Section {
            name: "__text".to_string(),
            segment_name: "__TEXT".to_string(),
            addr: 0x1_0000_0100,
            size: 0x100,
            offset: 0x100,
            flags: 0x8000_0400,
        });
        let mut data = segment("__DATA", 0x1_0000_4000, 0x4000, 3);
        data.fileoff = 0x4000;
        data.filesize = 0x1000;
        MachOImage {
            architecture: Architecture::Arm64e,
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

    /// File bytes with one LC_SEGMENT_64 carrying `align`
    /// for its single section, sized to cover the image.
    fn gate_bytes(align: u32, section_addr: u64) -> Vec<u8> {
        let mut buf = vec![0u8; 0x5000];
        buf[0..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
        buf[16..20].copy_from_slice(&1u32.to_le_bytes()); // ncmds
        let cmdsize = 72 + 80;
        buf[20..24].copy_from_slice(&(cmdsize as u32).to_le_bytes());
        let mut cmd = Vec::new();
        cmd.extend_from_slice(&LC_SEGMENT_64.to_le_bytes());
        cmd.extend_from_slice(&(cmdsize as u32).to_le_bytes());
        let mut segname = [0u8; 16];
        segname[..6].copy_from_slice(b"__TEXT");
        cmd.extend_from_slice(&segname);
        cmd.extend_from_slice(&0x1_0000_0000u64.to_le_bytes());
        cmd.extend_from_slice(&0x4000u64.to_le_bytes());
        cmd.extend_from_slice(&0u64.to_le_bytes());
        cmd.extend_from_slice(&0x4000u64.to_le_bytes());
        cmd.extend_from_slice(&7u32.to_le_bytes());
        cmd.extend_from_slice(&5u32.to_le_bytes());
        cmd.extend_from_slice(&1u32.to_le_bytes()); // nsects
        cmd.extend_from_slice(&0u32.to_le_bytes());
        let mut sectname = [0u8; 16];
        sectname[..6].copy_from_slice(b"__text");
        cmd.extend_from_slice(&sectname);
        cmd.extend_from_slice(&segname);
        cmd.extend_from_slice(&section_addr.to_le_bytes());
        cmd.extend_from_slice(&0x100u64.to_le_bytes());
        cmd.extend_from_slice(&0x100u32.to_le_bytes()); // offset
        cmd.extend_from_slice(&align.to_le_bytes());
        cmd.extend_from_slice(&0u32.to_le_bytes());
        cmd.extend_from_slice(&0u32.to_le_bytes());
        cmd.extend_from_slice(&0x8000_0400u32.to_le_bytes());
        cmd.extend_from_slice(&0u32.to_le_bytes());
        cmd.extend_from_slice(&0u32.to_le_bytes());
        cmd.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(cmd.len(), cmdsize);
        buf[32..32 + cmd.len()].copy_from_slice(&cmd);
        buf
    }

    #[test]
    fn load_gate_accepts_a_well_formed_image() {
        let image = gate_image();
        let bytes = gate_bytes(4, 0x1_0000_0100);
        let report = require_loadable4(&image, &bytes).expect("loadable");
        assert!(report.is_loadable());
        assert_eq!(report.segment_count, 2);
        assert_eq!(report.section_count, 1);
        assert_eq!(mappable_segments4(&image), vec!["__TEXT", "__DATA"]);
    }

    #[test]
    fn load_gate_refuses_encrypted_and_bad_images() {
        let bytes = gate_bytes(4, 0x1_0000_0100);
        // Encrypted: refused by name.
        let mut image = gate_image();
        image.encryption_info = Some(EncryptionInfo64 {
            cryptoff: 0,
            cryptsize: 0x1000,
            cryptid: 1,
        });
        let report = assess_load4(&image, &bytes).unwrap();
        assert!(report.encrypted);
        assert!(matches!(
            report.refusals[0],
            LoadRefusal4::Encrypted { cryptid: 1 }
        ));
        assert!(require_loadable4(&image, &bytes).is_err());
        // Overlapping segments, W+X, initprot beyond maxprot.
        let mut image = gate_image();
        image.segments[1].vmaddr = 0x1_0000_2000;
        image.segments[1].initprot = 7;
        image.segments[1].maxprot = 3;
        let report = assess_load4(&image, &bytes).unwrap();
        assert!(report
            .refusals
            .iter()
            .any(|r| matches!(r, LoadRefusal4::SegmentOverlap { .. })));
        assert!(report
            .refusals
            .iter()
            .any(|r| matches!(r, LoadRefusal4::WritableExecutable { .. })));
        assert!(report
            .refusals
            .iter()
            .any(|r| matches!(r, LoadRefusal4::InitProtExceedsMaxProt { .. })));
        // Section outside its segment and misaligned.
        let mut image = gate_image();
        image.segments[0].sections[0].addr = 0x1_0000_0102;
        let bytes = gate_bytes(4, 0x1_0000_0102);
        let report = assess_load4(&image, &bytes).unwrap();
        assert!(report
            .refusals
            .iter()
            .any(|r| matches!(r, LoadRefusal4::SectionMisaligned { align_log2: 4, .. })));
        image.segments[0].sections[0].addr = 0x1_0000_8000;
        let report = assess_load4(&image, &bytes).unwrap();
        assert!(report
            .refusals
            .iter()
            .any(|r| matches!(r, LoadRefusal4::SectionOutsideSegment { .. })));
        // File range past the end of the file.
        let mut image = gate_image();
        image.segments[0].filesize = 0x9000;
        image.segments[0].vmsize = 0x9000;
        let report = assess_load4(&image, &bytes).unwrap();
        assert!(report
            .refusals
            .iter()
            .any(|r| matches!(r, LoadRefusal4::SegmentFilePastEnd { .. })));
    }
}
