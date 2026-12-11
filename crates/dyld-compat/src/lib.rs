//! dyld-compatible dynamic linking: export trie walk, chained fixups,
//! symbol binding.
//!
//! Milestone 3. All formats follow Apple's `mach-o/fixup-chains.h`
//! (dyld) and the export trie layout in dyld's `MachOFile` trie walk:
//!
//! * Export trie node: ULEB128 terminal size, terminal bytes
//!   (ULEB128 flags, ULEB128 address, optional re-export import name,
//!   optional stub/resolver ULEBs), one byte child count, then per child
//!   a NUL-terminated edge label and a ULEB128 node offset from the
//!   start of the trie.
//! * Chained fixups: `dyld_chained_fixups_header` (seven u32s),
//!   `dyld_chained_starts_in_image`, `dyld_chained_starts_in_segment`.
//!   `DYLD_CHAINED_PTR_64` (2): rebase target:36, high8:8, reserved:7,
//!   next:12, bind:1 (bit 63). Bind: ordinal:16, addend:8 at bit 24,
//!   reserved:19, next:12, bind:1. `next` is in 4-byte units.
//!   `DYLD_CHAINED_PTR_64` target is a preferred vmaddr, resolved
//!   as target + slide. `DYLD_CHAINED_PTR_64_OFFSET` (9) and
//!   `DYLD_CHAINED_PTR_ARM64E_OFFSET` (6) share the 64 entry
//!   layout with offset targets, resolved as preferred base +
//!   slide + target (the Swift runtime dylibs prove the layout:
//!   GOT binds set bit 63 with the ordinal in the low 16 bits).
//! * arm64e fixups live in `arm64e`: `DYLD_CHAINED_PTR_ARM64E` (1),
//!   8-byte chain stride, bind at bit 62 and auth at bit 63, with
//!   authenticated rebases and binds carrying key, diversity, and
//!   address diversity. The runtime strips authentication (it
//!   holds no signing keys) and records the auth data; a
//!   `PtrauthPolicy` rejects keys it does not allow.
//! * Launch closures live in `closure`: the dyld3 pre-linked
//!   image list with dependencies, initializers, and the main
//!   executable. Closures are metadata only, never executed.
//! * Imports: format 1 `dyld_chained_import` (lib:8, weak:1,
//!   name_offset:23), format 2 adds an i32 addend, format 3 is a u64
//!   (lib:16, weak:1, reserved:15, name_offset:32) plus a u64 addend.
//!
//! Every read is bounds-checked against the supplied slices. Nothing
//! here trusts a length or offset from the file.

pub mod arm64e;
pub mod classic;
pub mod closure;
pub mod interpose;
pub mod nopauth;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod round5;
pub mod round6;
pub mod round7;
pub mod round8;
pub mod round9;
pub mod round10;
pub mod round11;
pub mod round12;
pub mod round13;
pub mod round14;
pub mod round15;

use arm64e::{Arm64eFixup, PtrauthInfo, PtrauthPolicy};
pub use classic::{apply_dyld_info_fixups, ClassicBindReport, ClassicFixup};
pub use interpose::{InsertLibraries, InterposeTable, Interposition};
use macho_parser::{MachOImage, MachOParser, Parser};
use std::collections::HashMap;
use std::fmt;

pub const DYLD_CHAINED_PTR_64: u16 = 2;
pub const DYLD_CHAINED_PTR_64_OFFSET: u16 = 9;
pub const DYLD_CHAINED_PTR_START_NONE: u16 = 0xFFFF;
pub const DYLD_CHAINED_PTR_START_MULTI: u16 = 0x8000;

pub const DYLD_CHAINED_IMPORT: u32 = 1;
pub const DYLD_CHAINED_IMPORT_ADDEND: u32 = 2;
pub const DYLD_CHAINED_IMPORT_ADDEND64: u32 = 3;

// Export terminal flag bits, per dyld's ExportTrie.h. The low two
// bits are the symbol kind (regular 0, thread-local 1, absolute 2).
pub const EXPORT_SYMBOL_FLAGS_KIND_MASK: u64 = 0x03;
pub const EXPORT_SYMBOL_FLAGS_KIND_ABSOLUTE: u64 = 0x02;
pub const EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION: u64 = 0x04;
pub const EXPORT_SYMBOL_FLAGS_REEXPORT: u64 = 0x08;
pub const EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER: u64 = 0x10;

const MAX_TRIE_DEPTH: usize = 256;
const MAX_TRIE_NODES: usize = 100_000;
const MAX_CHAIN_STEPS: usize = 1_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DyldError {
    SymbolNotFound(String),
    DependencyNotFound(String),
    Truncated { field: &'static str, offset: usize },
    InvalidUleb { field: &'static str, offset: usize },
    InvalidTrie { field: &'static str, offset: usize },
    InvalidFixups { field: &'static str, offset: usize },
    UnsupportedPointerFormat(u16),
    UnsupportedImportsFormat(u32),
    UnsupportedSymbolsFormat(u32),
    InvalidImport { ordinal: usize },
    UnresolvedImport { name: String },
    InvalidPointer { offset: u64, value: u64 },
    DuplicateStub(String),
    NotImplemented(&'static str),
    /// An authenticated fixup's key is outside the policy.
    UnsupportedAuthKey(u8),
    /// A no-PAuth rewrite found PAC instructions with no
    /// plain equivalent. `offset` and `word` name the first
    /// site; `count` is the total number of sites.
    UnrewrittenPac { offset: usize, word: u32, count: usize },
}

impl fmt::Display for DyldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SymbolNotFound(s) => write!(f, "symbol not found: {s}"),
            Self::DependencyNotFound(s) => write!(f, "dependency not found: {s}"),
            Self::Truncated { field, offset } => {
                write!(f, "{field} is truncated at offset {offset}")
            }
            Self::InvalidUleb { field, offset } => {
                write!(f, "invalid ULEB128 in {field} at offset {offset}")
            }
            Self::InvalidTrie { field, offset } => {
                write!(f, "invalid export trie {field} at offset {offset}")
            }
            Self::InvalidFixups { field, offset } => {
                write!(f, "invalid chained fixups {field} at offset {offset}")
            }
            Self::UnsupportedPointerFormat(p) => {
                write!(f, "unsupported chained pointer format {p}")
            }
            Self::UnsupportedImportsFormat(p) => {
                write!(f, "unsupported chained imports format {p}")
            }
            Self::UnsupportedSymbolsFormat(p) => {
                write!(f, "unsupported chained symbols format {p}")
            }
            Self::InvalidImport { ordinal } => {
                write!(f, "chained import ordinal {ordinal} is out of range")
            }
            Self::UnresolvedImport { name } => {
                write!(f, "import {name} did not resolve")
            }
            Self::InvalidPointer { offset, value } => {
                write!(f, "invalid chained pointer at 0x{offset:x}: 0x{value:x}")
            }
            Self::DuplicateStub(s) => write!(f, "lazy stub already registered: {s}"),
            Self::NotImplemented(m) => write!(f, "not implemented: {m}"),
            Self::UnsupportedAuthKey(k) => {
                write!(f, "authenticated pointer uses key {k}, outside the policy")
            }
            Self::UnrewrittenPac { offset, word, count } => {
                write!(
                    f,
                    "{count} PAC instruction(s) with no plain equivalent on a no-PAuth host, first at 0x{offset:x}: 0x{word:08x}"
                )
            }
        }
    }
}

impl std::error::Error for DyldError {}

/// Read a ULEB128 value starting at `pos`, advancing `pos` past it.
/// Bounds-checked: the value must terminate inside `data`.
pub fn read_uleb128(data: &[u8], pos: &mut usize) -> Result<u64, DyldError> {
    let mut result: u64 = 0;
    let mut shift = 0u32;
    let start = *pos;
    loop {
        if *pos >= data.len() {
            return Err(DyldError::InvalidUleb {
                field: "uleb128",
                offset: start,
            });
        }
        if shift >= 64 {
            return Err(DyldError::InvalidUleb {
                field: "uleb128",
                offset: start,
            });
        }
        let byte = data[*pos];
        *pos += 1;
        if shift == 63 && byte > 1 {
            return Err(DyldError::InvalidUleb {
                field: "uleb128",
                offset: start,
            });
        }
        result |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            return Ok(result);
        }
        shift += 7;
    }
}

pub(crate) fn read_u32_at(data: &[u8], offset: usize, field: &'static str) -> Result<u32, DyldError> {
    let bytes = data.get(offset..offset + 4).ok_or(DyldError::Truncated {
        field,
        offset,
    })?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}

fn read_u16_at(data: &[u8], offset: usize, field: &'static str) -> Result<u16, DyldError> {
    let bytes = data.get(offset..offset + 2).ok_or(DyldError::Truncated {
        field,
        offset,
    })?;
    Ok(u16::from_le_bytes(bytes.try_into().unwrap()))
}

pub(crate) fn read_u64_at(data: &[u8], offset: usize, field: &'static str) -> Result<u64, DyldError> {
    let bytes = data.get(offset..offset + 8).ok_or(DyldError::Truncated {
        field,
        offset,
    })?;
    Ok(u64::from_le_bytes(bytes.try_into().unwrap()))
}

pub(crate) fn read_cstr(data: &[u8], start: usize) -> Result<(String, usize), DyldError> {
    let slice = data.get(start..).ok_or(DyldError::Truncated {
        field: "string",
        offset: start,
    })?;
    let end = slice
        .iter()
        .position(|b| *b == 0)
        .ok_or(DyldError::InvalidTrie {
            field: "unterminated string",
            offset: start,
        })?;
    let text = std::str::from_utf8(&slice[..end]).map_err(|_| DyldError::InvalidTrie {
        field: "non-UTF8 string",
        offset: start,
    })?;
    Ok((text.to_string(), start + end + 1))
}

/// One exported symbol found in a trie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportSymbol {
    pub name: String,
    pub flags: u64,
    pub address: u64,
    /// Import name when `flags` has REEXPORT set.
    pub reexport: Option<String>,
    /// (stub, resolver) when `flags` has STUB_AND_RESOLVER set.
    pub stub_and_resolver: Option<(u64, u64)>,
}

impl ExportSymbol {
    pub fn is_weak(&self) -> bool {
        self.flags & EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION != 0
    }

    pub fn is_reexport(&self) -> bool {
        self.flags & EXPORT_SYMBOL_FLAGS_REEXPORT != 0
    }

    pub fn is_stub_and_resolver(&self) -> bool {
        self.flags & EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER != 0
    }

    /// Absolute symbols carry their value in `address`
    /// (e.g. `__swiftImmortalRefCount`); no slide is added.
    pub fn is_absolute(&self) -> bool {
        self.flags & EXPORT_SYMBOL_FLAGS_KIND_MASK == EXPORT_SYMBOL_FLAGS_KIND_ABSOLUTE
    }
}

/// Look a symbol up in an export trie. Returns `Ok(None)` when the
/// symbol is absent, `Err` only when the trie itself is malformed.
pub fn lookup_export(trie: &[u8], symbol: &str) -> Result<Option<ExportSymbol>, DyldError> {
    if trie.is_empty() {
        return Ok(None);
    }
    let mut node_offset = 0usize;
    let mut name = symbol;
    let mut depth = 0usize;
    loop {
        depth += 1;
        if depth > MAX_TRIE_DEPTH {
            return Err(DyldError::InvalidTrie {
                field: "trie depth exceeded",
                offset: node_offset,
            });
        }
        let mut pos = node_offset;
        let terminal_size = read_uleb128(trie, &mut pos)? as usize;
        let terminal_start = pos;
        let terminal_end = terminal_start.checked_add(terminal_size).ok_or(
            DyldError::InvalidTrie {
                field: "terminal size overflow",
                offset: node_offset,
            },
        )?;
        if terminal_end > trie.len() {
            return Err(DyldError::Truncated {
                field: "export terminal",
                offset: terminal_end,
            });
        }
        let children_pos = terminal_end;
        if name.is_empty() {
            if terminal_size == 0 {
                return Ok(None);
            }
            let mut tpos = terminal_start;
            let flags = read_uleb128(trie, &mut tpos)?;
            let address = read_uleb128(trie, &mut tpos)?;
            let mut reexport = None;
            let mut stub_and_resolver = None;
            if flags & EXPORT_SYMBOL_FLAGS_REEXPORT != 0 {
                // The import name follows the address; stub/resolver
                // fields, when present, follow the import name, so
                // advance past the string instead of discarding it.
                let (s, after) = read_cstr(trie, tpos)?;
                reexport = Some(s);
                tpos = after;
            }
            if flags & EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER != 0 {
                let stub = read_uleb128(trie, &mut tpos)?;
                let resolver = read_uleb128(trie, &mut tpos)?;
                stub_and_resolver = Some((stub, resolver));
            }
            return Ok(Some(ExportSymbol {
                name: symbol.to_string(),
                flags,
                address,
                reexport,
                stub_and_resolver,
            }));
        }
        let children_count = *trie.get(children_pos).ok_or(DyldError::Truncated {
            field: "trie children count",
            offset: children_pos,
        })? as usize;
        let mut child_pos = children_pos + 1;
        let mut next_node = None;
        for _ in 0..children_count {
            let (label, after_label) = read_cstr(trie, child_pos)?;
            let mut off_pos = after_label;
            let child_offset = read_uleb128(trie, &mut off_pos)? as usize;
            if child_offset >= trie.len() && child_offset != 0 {
                return Err(DyldError::InvalidTrie {
                    field: "child node offset out of range",
                    offset: child_offset,
                });
            }
            if name.starts_with(&label) {
                next_node = Some((child_offset, &name[label.len()..]));
                break;
            }
            child_pos = off_pos;
        }
        match next_node {
            Some((off, rest)) => {
                node_offset = off;
                name = rest;
            }
            None => return Ok(None),
        }
    }
}

/// Enumerate every exported symbol in a trie.
pub fn walk_exports(trie: &[u8]) -> Result<Vec<ExportSymbol>, DyldError> {
    let mut out = Vec::new();
    let mut nodes = 0usize;
    let mut stack: Vec<(usize, String)> = vec![(0, String::new())];
    while let Some((node_offset, prefix)) = stack.pop() {
        nodes += 1;
        if nodes > MAX_TRIE_NODES {
            return Err(DyldError::InvalidTrie {
                field: "too many trie nodes",
                offset: node_offset,
            });
        }
        if node_offset >= trie.len() {
            return Err(DyldError::InvalidTrie {
                field: "node offset out of range",
                offset: node_offset,
            });
        }
        let mut pos = node_offset;
        let terminal_size = read_uleb128(trie, &mut pos)? as usize;
        let terminal_start = pos;
        let terminal_end = terminal_start.checked_add(terminal_size).ok_or(
            DyldError::InvalidTrie {
                field: "terminal size overflow",
                offset: node_offset,
            },
        )?;
        if terminal_end > trie.len() {
            return Err(DyldError::Truncated {
                field: "export terminal",
                offset: terminal_end,
            });
        }
        if terminal_size > 0 {
            let mut tpos = terminal_start;
            let flags = read_uleb128(trie, &mut tpos)?;
            let address = read_uleb128(trie, &mut tpos)?;
            let mut reexport = None;
            let mut stub_and_resolver = None;
            if flags & EXPORT_SYMBOL_FLAGS_REEXPORT != 0 {
                let (s, after) = read_cstr(trie, tpos)?;
                reexport = Some(s);
                tpos = after;
            }
            if flags & EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER != 0 {
                let stub = read_uleb128(trie, &mut tpos)?;
                let resolver = read_uleb128(trie, &mut tpos)?;
                stub_and_resolver = Some((stub, resolver));
            }
            out.push(ExportSymbol {
                name: prefix.clone(),
                flags,
                address,
                reexport,
                stub_and_resolver,
            });
        }
        let children_pos = terminal_end;
        let children_count = *trie.get(children_pos).ok_or(DyldError::Truncated {
            field: "trie children count",
            offset: children_pos,
        })? as usize;
        let mut child_pos = children_pos + 1;
        for _ in 0..children_count {
            let (label, after_label) = read_cstr(trie, child_pos)?;
            let mut off_pos = after_label;
            let child_offset = read_uleb128(trie, &mut off_pos)? as usize;
            if child_offset >= trie.len() {
                return Err(DyldError::InvalidTrie {
                    field: "child node offset out of range",
                    offset: child_offset,
                });
            }
            let mut name = prefix.clone();
            name.push_str(&label);
            stack.push((child_offset, name));
            child_pos = off_pos;
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// `dyld_chained_fixups_header`: seven u32s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChainedFixupsHeader {
    pub fixups_version: u32,
    pub starts_offset: u32,
    pub imports_offset: u32,
    pub symbols_offset: u32,
    pub imports_count: u32,
    pub imports_format: u32,
    pub symbols_format: u32,
}

impl ChainedFixupsHeader {
    pub fn parse(data: &[u8]) -> Result<Self, DyldError> {
        if data.len() < 28 {
            return Err(DyldError::Truncated {
                field: "chained fixups header",
                offset: data.len(),
            });
        }
        Ok(Self {
            fixups_version: read_u32_at(data, 0, "fixups_version")?,
            starts_offset: read_u32_at(data, 4, "starts_offset")?,
            imports_offset: read_u32_at(data, 8, "imports_offset")?,
            symbols_offset: read_u32_at(data, 12, "symbols_offset")?,
            imports_count: read_u32_at(data, 16, "imports_count")?,
            imports_format: read_u32_at(data, 20, "imports_format")?,
            symbols_format: read_u32_at(data, 24, "symbols_format")?,
        })
    }
}

/// One imported symbol from the chained imports table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainedImport {
    pub lib_ordinal: i32,
    pub weak_import: bool,
    pub name: String,
    /// Addend from the import record itself (formats 2 and 3), else 0.
    pub addend: i64,
}

fn parse_imports(header: &ChainedFixupsHeader, data: &[u8]) -> Result<Vec<ChainedImport>, DyldError> {
    let count = header.imports_count as usize;
    if count > 1_000_000 {
        return Err(DyldError::InvalidFixups {
            field: "imports_count oversized",
            offset: count,
        });
    }
    let entry_size = match header.imports_format {
        DYLD_CHAINED_IMPORT => 4usize,
        DYLD_CHAINED_IMPORT_ADDEND => 8usize,
        DYLD_CHAINED_IMPORT_ADDEND64 => 16usize,
        other => return Err(DyldError::UnsupportedImportsFormat(other)),
    };
    let mut imports = Vec::with_capacity(count);
    for i in 0..count {
        let off = header
            .imports_offset
            .checked_add((i * entry_size) as u32)
            .ok_or(DyldError::InvalidFixups {
                field: "imports offset overflow",
                offset: i,
            })? as usize;
        let (lib_ordinal, weak_import, name_offset, addend) = match header.imports_format {
            DYLD_CHAINED_IMPORT | DYLD_CHAINED_IMPORT_ADDEND => {
                let v = read_u32_at(data, off, "chained import")?;
                let lib = (v & 0xff) as u8 as i8 as i32;
                let weak = (v >> 8) & 1 != 0;
                let name_off = (v >> 9) & 0x7f_ffff;
                let add = if header.imports_format == DYLD_CHAINED_IMPORT_ADDEND {
                    read_u32_at(data, off + 4, "chained import addend")? as i32 as i64
                } else {
                    0
                };
                (lib, weak, name_off as usize, add)
            }
            DYLD_CHAINED_IMPORT_ADDEND64 => {
                let v = read_u64_at(data, off, "chained import64")?;
                let lib = (v & 0xffff) as u16 as i16 as i32;
                let weak = (v >> 16) & 1 != 0;
                let name_off = ((v >> 32) & 0xffff_ffff) as usize;
                let add = read_u64_at(data, off + 8, "chained import64 addend")? as i64;
                (lib, weak, name_off, add)
            }
            _ => unreachable!(),
        };
        let name_start = header
            .symbols_offset
            .checked_add(name_offset as u32)
            .ok_or(DyldError::InvalidFixups {
                field: "symbol name offset overflow",
                offset: name_offset,
            })? as usize;
        let (name, _) = read_cstr(data, name_start).map_err(|_| DyldError::InvalidFixups {
            field: "import name out of range",
            offset: name_start,
        })?;
        imports.push(ChainedImport {
            lib_ordinal,
            weak_import,
            name,
            addend,
        });
    }
    Ok(imports)
}

/// One fixup applied to the image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixupKind {
    Rebase,
    Bind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppliedFixup {
    /// Offset of the fixed-up pointer inside `image`.
    pub offset: u64,
    pub kind: FixupKind,
    /// Value written at that offset.
    pub value: u64,
    /// Authentication applied to an arm64e entry, if any:
    /// the written value is signed with this key and
    /// diversifier. `None` for plain `DYLD_CHAINED_PTR_64`
    /// fixups and for unauthenticated arm64e entries, whose
    /// written values are stripped canonical pointers.
    pub auth: Option<PtrauthInfo>,
}

/// Walk every chained fixup in `fixups_data` and apply it to `image`.
///
/// `preferred_base` is the image's preferred load address (the
/// `__TEXT` vmaddr with no slide), `slide` is the ASLR slide. For
/// `DYLD_CHAINED_PTR_64` a rebase target is a preferred vmaddr and
/// resolves to target + slide. For `DYLD_CHAINED_PTR_64_OFFSET` the
/// target is a runtime offset and resolves to preferred base + slide
/// + target. Bind fixups resolve the import name through `resolver`;
/// a bind whose import does not resolve returns `UnresolvedImport`.
/// `image` is the loaded image bytes (segment data); offsets in the
/// starts table are offsets into `image`. Uses the permissive
/// ptrauth policy: every defined key may be stripped.
pub fn apply_chained_fixups(
    fixups_data: &[u8],
    image: &mut [u8],
    preferred_base: u64,
    slide: u64,
    resolver: &dyn Fn(&str, i64, bool) -> Option<u64>,
) -> Result<Vec<AppliedFixup>, DyldError> {
    apply_chained_fixups_with_policy(
        fixups_data,
        image,
        preferred_base,
        slide,
        resolver,
        &PtrauthPolicy::permissive(),
    )
}

/// Same as `apply_chained_fixups`, with an explicit ptrauth
/// policy. Authenticated arm64e entries whose key the policy
/// does not allow fail with `DyldError::UnsupportedAuthKey`.
/// Authenticated entries that the policy allows are signed
/// with the entry's key and diversifier (address-blended
/// when the entry is address-diversified), the way dyld
/// signs them; the auth data is recorded on the returned
/// `AppliedFixup`. Unauthenticated entries write the
/// stripped canonical pointer.
pub fn apply_chained_fixups_with_policy(
    fixups_data: &[u8],
    image: &mut [u8],
    preferred_base: u64,
    slide: u64,
    resolver: &dyn Fn(&str, i64, bool) -> Option<u64>,
    policy: &PtrauthPolicy,
) -> Result<Vec<AppliedFixup>, DyldError> {
    let header = ChainedFixupsHeader::parse(fixups_data)?;
    if header.symbols_format != 0 {
        return Err(DyldError::UnsupportedSymbolsFormat(header.symbols_format));
    }
    let imports = parse_imports(&header, fixups_data)?;
    let starts_base = header.starts_offset as usize;
    let seg_count = read_u32_at(fixups_data, starts_base, "starts seg_count")? as usize;
    if seg_count > 1024 {
        return Err(DyldError::InvalidFixups {
            field: "seg_count oversized",
            offset: seg_count,
        });
    }
    let mut applied = Vec::new();
    for seg in 0..seg_count {
        let info_off = read_u32_at(
            fixups_data,
            starts_base + 4 + seg * 4,
            "starts seg_info_offset",
        )? as usize;
        if info_off == 0 {
            continue;
        }
        let seg_base = starts_base
            .checked_add(info_off)
            .ok_or(DyldError::InvalidFixups {
                field: "seg_info_offset overflow",
                offset: info_off,
            })?;
        let seg_size = read_u32_at(fixups_data, seg_base, "segment starts size")? as usize;
        if seg_size < 22 {
            return Err(DyldError::InvalidFixups {
                field: "segment starts size",
                offset: seg_base,
            });
        }
        let page_size = read_u16_at(fixups_data, seg_base + 4, "segment page_size")?;
        let pointer_format = read_u16_at(fixups_data, seg_base + 6, "pointer_format")?;
        // Only format 1 (ARM64E) uses the arm64e entry layout
        // (bind at bit 62, auth at bit 63). Format 6
        // (ARM64E_OFFSET), as emitted for arm64 slices, uses
        // the 64 layout (bind at bit 63, next:12, ordinal:16,
        // addend:8 at bit 24; rebase target:36, high8 at bit
        // 36) with offset rebase semantics: the Swift runtime
        // dylibs' GOT binds carry bit 63 set with the import
        // ordinal in the low 16 bits, and vtable binds carry
        // addend 16 at bit 24.
        let is_arm64e = pointer_format == arm64e::DYLD_CHAINED_PTR_ARM64E;
        if !is_arm64e
            && pointer_format != DYLD_CHAINED_PTR_64
            && pointer_format != DYLD_CHAINED_PTR_64_OFFSET
            && pointer_format != arm64e::DYLD_CHAINED_PTR_ARM64E_OFFSET
        {
            return Err(DyldError::UnsupportedPointerFormat(pointer_format));
        }
        // `next` is in 8-byte units only for
        // DYLD_CHAINED_PTR_ARM64E (1); the OFFSET formats
        // (ARM64E_OFFSET 6, 64_OFFSET 9) and 64 use 4-byte
        // units, as the Swift runtime dylibs prove.
        let stride: u64 = if pointer_format == arm64e::DYLD_CHAINED_PTR_ARM64E {
            8
        } else {
            4
        };
        let segment_offset = read_u64_at(fixups_data, seg_base + 8, "segment_offset")?;
        let max_valid_pointer = read_u32_at(fixups_data, seg_base + 16, "max_valid_pointer")?;
        let page_count = read_u16_at(fixups_data, seg_base + 20, "page_count")? as usize;
        if page_count > 1_000_000 {
            return Err(DyldError::InvalidFixups {
                field: "page_count oversized",
                offset: page_count,
            });
        }
        for page in 0..page_count {
            let page_start = read_u16_at(
                fixups_data,
                seg_base + 22 + page * 2,
                "page_start",
            )?;
            if page_start == DYLD_CHAINED_PTR_START_NONE {
                continue;
            }
            if page_start & DYLD_CHAINED_PTR_START_MULTI != 0 {
                return Err(DyldError::NotImplemented(
                    "chained fixups with multiple starts per page (START_MULTI)",
                ));
            }
            let page_base = (page as u64)
                .checked_mul(page_size as u64)
                .ok_or(DyldError::InvalidFixups {
                    field: "page offset overflow",
                    offset: page,
                })?;
            let mut offset_in_seg = page_base
                .checked_add(page_start as u64)
                .ok_or(DyldError::InvalidFixups {
                    field: "chain offset overflow",
                    offset: page_start as usize,
                })?;
            let mut steps = 0usize;
            loop {
                steps += 1;
                if steps > MAX_CHAIN_STEPS {
                    return Err(DyldError::InvalidFixups {
                        field: "fixup chain too long",
                        offset: offset_in_seg as usize,
                    });
                }
                let image_off = segment_offset
                    .checked_add(offset_in_seg)
                    .ok_or(DyldError::InvalidFixups {
                        field: "image offset overflow",
                        offset: offset_in_seg as usize,
                    })?;
                let raw = read_u64_at(image, image_off as usize, "chained pointer")
                    .map_err(|_| DyldError::InvalidPointer {
                        offset: image_off,
                        value: 0,
                    })?;
                // Resolve one bind through the imports table. A
                // weak import that does not resolve binds to 0
                // instead of failing the load, matching dyld.
                let resolve_bind = |ordinal: usize, addend: i64| -> Result<u64, DyldError> {
                    let import = imports.get(ordinal).ok_or(DyldError::InvalidImport {
                        ordinal,
                    })?;
                    let target = match resolver(
                        &import.name,
                        import.lib_ordinal as i64,
                        import.weak_import,
                    ) {
                        Some(t) => t,
                        None if import.weak_import => 0,
                        None => {
                            return Err(DyldError::UnresolvedImport {
                                name: import.name.clone(),
                            })
                        }
                    };
                    (target as i64)
                        .checked_add(import.addend)
                        .and_then(|v| v.checked_add(addend))
                        .ok_or(DyldError::InvalidPointer {
                            offset: image_off,
                            value: raw,
                        })
                        .map(|v| v as u64)
                };
                let invalid = |value: u64| DyldError::InvalidPointer {
                    offset: image_off,
                    value,
                };
                let (kind, value, next, auth): (FixupKind, u64, u64, Option<PtrauthInfo>) =
                    if is_arm64e {
                        match arm64e::decode_arm64e(raw) {
                            Arm64eFixup::Rebase { target, next } => {
                                if max_valid_pointer != 0
                                    && target > max_valid_pointer as u64
                                {
                                    return Err(invalid(raw));
                                }
                                let resolved =
                                    if pointer_format == arm64e::DYLD_CHAINED_PTR_ARM64E_OFFSET
                                    {
                                        preferred_base
                                            .checked_add(slide)
                                            .and_then(|b| b.checked_add(target))
                                    } else {
                                        target.checked_add(slide)
                                    }
                                    .ok_or(invalid(raw))?;
                                (
                                    FixupKind::Rebase,
                                    guest_memory::pac::strip_pac(resolved),
                                    next,
                                    None,
                                )
                            }
                            Arm64eFixup::AuthRebase {
                                target,
                                auth,
                                next,
                            } => {
                                if !policy.allows(auth.key) {
                                    return Err(DyldError::UnsupportedAuthKey(
                                        auth.key.bits() as u8,
                                    ));
                                }
                                // Authenticated rebases are runtime
                                // offsets from the image base.
                                let resolved = preferred_base
                                    .checked_add(slide)
                                    .and_then(|b| b.checked_add(target))
                                    .ok_or(invalid(raw))?;
                                // Sign the way dyld does: guest
                                // arm64e code authenticates this
                                // pointer, and a plain value fails
                                // authentication under the process
                                // PAC keys. Under the no-PAuth
                                // policy the plain pointer is
                                // stored instead; the rewritten
                                // authentication sites expect it.
                                let slot_addr = preferred_base
                                    .checked_add(slide)
                                    .and_then(|b| b.checked_add(image_off))
                                    .ok_or(invalid(raw))?;
                                let stored = policy.stored_value(resolved, auth, slot_addr);
                                (FixupKind::Rebase, stored, next, Some(auth))
                            }
                            Arm64eFixup::Bind {
                                ordinal,
                                addend,
                                next,
                            } => (
                                FixupKind::Bind,
                                guest_memory::pac::strip_pac(
                                    resolve_bind(ordinal as usize, addend)?,
                                ),
                                next,
                                None,
                            ),
                            Arm64eFixup::AuthBind {
                                ordinal,
                                auth,
                                next,
                            } => {
                                if !policy.allows(auth.key) {
                                    return Err(DyldError::UnsupportedAuthKey(
                                        auth.key.bits() as u8,
                                    ));
                                }
                                // The addend lives in the imports
                                // table for authenticated binds.
                                let resolved = resolve_bind(ordinal as usize, 0)?;
                                let slot_addr = preferred_base
                                    .checked_add(slide)
                                    .and_then(|b| b.checked_add(image_off))
                                    .ok_or(invalid(raw))?;
                                let stored = policy.stored_value(resolved, auth, slot_addr);
                                (FixupKind::Bind, stored, next, Some(auth))
                            }
                        }
                    } else {
                        let is_bind = (raw >> 63) & 1 == 1;
                        let next = ((raw >> 51) & 0xfff) as u64;
                        let (kind, value) = if is_bind {
                            let ordinal = (raw & 0xffff) as usize;
                            let addend = ((raw >> 24) & 0xff) as i64;
                            (
                                FixupKind::Bind,
                                guest_memory::pac::strip_pac(resolve_bind(ordinal, addend)?),
                            )
                        } else {
                            let target = raw & 0xf_ffff_ffff;
                            let high8 = (raw >> 36) & 0xff;
                            let addr = (high8 << 56) | target;
                            if max_valid_pointer != 0 && addr > max_valid_pointer as u64 {
                                return Err(invalid(raw));
                            }
                            let resolved = if pointer_format == DYLD_CHAINED_PTR_64 {
                                addr.checked_add(slide).ok_or(invalid(raw))?
                            } else {
                                preferred_base
                                    .checked_add(slide)
                                    .and_then(|b| b.checked_add(addr))
                                    .ok_or(invalid(raw))?
                            };
                            (FixupKind::Rebase, guest_memory::pac::strip_pac(resolved))
                        };
                        (kind, value, next, None)
                    };
                image[image_off as usize..image_off as usize + 8]
                    .copy_from_slice(&value.to_le_bytes());
                applied.push(AppliedFixup {
                    offset: image_off,
                    kind,
                    value,
                    auth,
                });
                if next == 0 {
                    break;
                }
                offset_in_seg = offset_in_seg.checked_add(next * stride).ok_or(
                    DyldError::InvalidFixups {
                        field: "chain next offset overflow",
                        offset: next as usize,
                    },
                )?;
            }
        }
    }
    Ok(applied)
}

/// Resolve one imported symbol against an export trie of a dependency.
/// Returns the symbol's address, or `SymbolNotFound`.
pub fn bind_symbol(
    symbol: &str,
    dependency_trie: &[u8],
) -> Result<u64, DyldError> {
    match lookup_export(dependency_trie, symbol)? {
        Some(export) => Ok(export.address),
        None => Err(DyldError::SymbolNotFound(symbol.to_string())),
    }
}

/// Apply an image's chained fixups to a copy of its file bytes and
/// return the patched bytes, ready to hand to the loader. Rebase
/// entries gain the slide; bind entries resolve through `resolver`,
/// which must return runtime (slid) addresses. A weak import that
/// does not resolve binds to 0, matching dyld. An image with no
/// `LC_DYLD_CHAINED_FIXUPS` command comes back unchanged. The
/// preferred base is the `__TEXT` segment vmaddr, or the first
/// segment's vmaddr when there is no `__TEXT` segment. The fixups
/// land in the file bytes because the loader materializes from
/// them: a patched GOT slot is the same pointer in the mapping.
pub fn apply_fixups_to_file(
    image: &MachOImage,
    file: &[u8],
    slide: u64,
    resolver: &dyn Fn(&str, i64, bool) -> Option<u64>,
) -> Result<(Vec<u8>, Vec<AppliedFixup>), DyldError> {
    let Some(region) = &image.chained_fixups else {
        return Ok((file.to_vec(), Vec::new()));
    };
    let start = region.offset as usize;
    let end = start.checked_add(region.size as usize).ok_or(
        DyldError::Truncated {
            field: "chained fixups",
            offset: start,
        },
    )?;
    let fixups_data = file.get(start..end).ok_or(DyldError::Truncated {
        field: "chained fixups",
        offset: start,
    })?;
    let preferred_base = image
        .segments
        .iter()
        .find(|s| s.name == "__TEXT")
        .or_else(|| image.segments.first())
        .map(|s| s.vmaddr)
        .unwrap_or(0);
    let mut patched = file.to_vec();
    let applied = apply_chained_fixups(fixups_data, &mut patched, preferred_base, slide, resolver)?;
    Ok((patched, applied))
}

/// An image prepared for this host: file bytes with fixups
/// applied and, on a no-PAuth host, PAC instructions
/// rewritten to plain forms. `rewrite` is `None` on a PAuth
/// host, where the bytes are exactly what
/// `apply_fixups_to_file` produces.
#[derive(Debug)]
pub struct PreparedImage {
    pub bytes: Vec<u8>,
    pub fixups: Vec<AppliedFixup>,
    pub rewrite: Option<nopauth::RewriteReport>,
    pub pauth_present: bool,
}

/// Prepare an image for a host with the given PAuth support.
/// With PAuth present this is `apply_fixups_to_file`:
/// authenticated fixups are signed and no instruction byte
/// changes. Without PAuth, authenticated fixups store plain
/// pointers (`PtrauthPolicy::nopauth`) and the `nopauth`
/// rewrites run over the patched bytes, refusing the image
/// with `DyldError::UnrewrittenPac` when a PAC instruction
/// has no plain equivalent. All rewriting happens on the
/// staging copy, before the loader maps it, so W^X holds.
pub fn prepare_image_with_pauth(
    image: &MachOImage,
    file: &[u8],
    slide: u64,
    resolver: &dyn Fn(&str, i64, bool) -> Option<u64>,
    pauth_present: bool,
) -> Result<PreparedImage, DyldError> {
    let policy = if pauth_present {
        PtrauthPolicy::permissive()
    } else {
        PtrauthPolicy::nopauth()
    };
    let (mut bytes, fixups) = match &image.chained_fixups {
        None => (file.to_vec(), Vec::new()),
        Some(region) => {
            let start = region.offset as usize;
            let end = start.checked_add(region.size as usize).ok_or(DyldError::Truncated {
                field: "chained fixups",
                offset: start,
            })?;
            let fixups_data = file.get(start..end).ok_or(DyldError::Truncated {
                field: "chained fixups",
                offset: start,
            })?;
            let preferred_base = image
                .segments
                .iter()
                .find(|s| s.name == "__TEXT")
                .or_else(|| image.segments.first())
                .map(|s| s.vmaddr)
                .unwrap_or(0);
            let mut patched = file.to_vec();
            let applied = apply_chained_fixups_with_policy(
                fixups_data,
                &mut patched,
                preferred_base,
                slide,
                resolver,
                &policy,
            )?;
            (patched, applied)
        }
    };
    let rewrite = if pauth_present {
        None
    } else {
        Some(nopauth::rewrite_image_nopauth(image, &mut bytes)?)
    };
    Ok(PreparedImage {
        bytes,
        fixups,
        rewrite,
        pauth_present,
    })
}

/// `prepare_image_with_pauth` with this host's detected
/// PAuth support (`guest_memory::pac::host_has_pauth`).
pub fn prepare_image_for_host(
    image: &MachOImage,
    file: &[u8],
    slide: u64,
    resolver: &dyn Fn(&str, i64, bool) -> Option<u64>,
) -> Result<PreparedImage, DyldError> {
    prepare_image_with_pauth(
        image,
        file,
        slide,
        resolver,
        guest_memory::pac::host_has_pauth(),
    )
}


/// Expand an install name into candidate file keys. `@rpath/` is
/// expanded against each rpath in order, `@loader_path` and
/// `@executable_path` against the loader's directory. The raw name
/// is always the last candidate.
pub fn install_name_candidates(name: &str, rpaths: &[String], loader_path: &str) -> Vec<String> {
    let loader_dir = loader_path
        .rsplit_once('/')
        .map(|(d, _)| d)
        .unwrap_or("")
        .to_string();
    let expand_dir = |s: &str| -> String {
        s.replace("@loader_path", &loader_dir)
            .replace("@executable_path", &loader_dir)
    };
    let mut out = Vec::new();
    if let Some(rest) = name.strip_prefix("@rpath/") {
        for rpath in rpaths {
            let base = expand_dir(rpath);
            out.push(format!("{base}/{rest}"));
        }
    } else if let Some(rest) = name
        .strip_prefix("@loader_path/")
        .or_else(|| name.strip_prefix("@executable_path/"))
    {
        out.push(format!("{loader_dir}/{rest}"));
    }
    out.push(name.to_string());
    out
}

/// One loaded dependency image: its install name, slide, runtime
/// export addresses (preferred vmaddr + slide), and initializer
/// function addresses in `__mod_init_func` order.
#[derive(Debug, Clone, Default)]
pub struct LoadedImage {
    pub install_name: String,
    pub slide: u64,
    pub exports: HashMap<String, u64>,
    pub initializers: Vec<u64>,
}

#[derive(Debug, Default)]
pub struct DependencyGraph {
    pub images: Vec<String>,
    /// Export registry: install name -> (symbol -> address).
    pub exports: HashMap<String, HashMap<String, u64>>,
    /// Loaded dependencies, in load order (dependencies first).
    pub loaded: Vec<LoadedImage>,
    /// Install names in load order.
    pub load_order: Vec<String>,
    /// Weak dylib dependencies that were not found and were skipped.
    pub missing_weak: Vec<String>,
    /// (image, symbol, re-export name) waiting on an image that has
    /// not loaded yet.
    pub pending_reexports: Vec<(String, String, String)>,
    /// DYLD_INSERT_LIBRARIES state. Inserted libraries load
    /// before the main image's dependencies.
    pub insert_libraries: InsertLibraries,
    /// Install names of inserted libraries, in load order. These
    /// are checked first by coalesced resolution.
    pub inserted_order: Vec<String>,
    /// Function interpositions, applied at bind time.
    pub interpositions: InterposeTable,
    /// (symbol, replacement) pairs actually used, in order.
    pub interposition_log: Vec<(String, u64)>,
}

impl DependencyGraph {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records the install names of an image's dependencies.
    pub fn add_image(&mut self, image: &MachOImage) {
        for dep in &image.dependencies {
            if !self.images.contains(&dep.name) {
                self.images.push(dep.name.clone());
            }
        }
    }

    /// Register one export of a dependency image.
    pub fn register_export(&mut self, install_name: &str, symbol: &str, address: u64) {
        self.exports
            .entry(install_name.to_string())
            .or_default()
            .insert(symbol.to_string(), address);
    }

    /// Resolve a symbol against the registered exports of any
    /// dependency. Uses weak-definition coalescing: the first
    /// definition in load order wins, inserted libraries first.
    /// That makes resolution deterministic; the old scan over the
    /// export map had no defined order.
    pub fn resolve_symbol(&self, symbol: &str) -> Result<u64, DyldError> {
        self.resolve_symbol_coalesced(symbol)
    }

    /// Resolve a symbol with weak-definition coalescing: walk
    /// load order (inserted libraries first) and take the first
    /// definition. Images still loading, not yet in load order,
    /// are checked last, so a re-export mid-load still resolves.
    pub fn resolve_symbol_coalesced(&self, symbol: &str) -> Result<u64, DyldError> {
        for name in self.inserted_order.iter().chain(self.load_order.iter()) {
            if let Some(exports) = self.exports.get(name) {
                if let Some(addr) = exports.get(symbol) {
                    return Ok(*addr);
                }
            }
        }
        for (name, exports) in &self.exports {
            if !self.inserted_order.contains(name) && !self.load_order.contains(name) {
                if let Some(addr) = exports.get(symbol) {
                    return Ok(*addr);
                }
            }
        }
        Err(DyldError::SymbolNotFound(symbol.to_string()))
    }

    /// Which image won the coalescing for `symbol`, if any:
    /// (install name, address).
    pub fn coalesced_winner(&self, symbol: &str) -> Option<(String, u64)> {
        for name in self.inserted_order.iter().chain(self.load_order.iter()) {
            if let Some(exports) = self.exports.get(name) {
                if let Some(addr) = exports.get(symbol) {
                    return Some((name.clone(), *addr));
                }
            }
        }
        None
    }

    /// Resolve through the interposition table first, then
    /// coalescing. `image` is the caller's install name; a
    /// per-image interposition only fires for its own image. A
    /// hit is recorded in `interposition_log`.
    pub fn resolve_symbol_interposed(
        &mut self,
        symbol: &str,
        image: Option<&str>,
    ) -> Result<u64, DyldError> {
        if let Some(replacement) = self.interpositions.peek(symbol, image) {
            self.interposition_log
                .push((symbol.to_string(), replacement));
            return Ok(replacement);
        }
        self.resolve_symbol_coalesced(symbol)
    }

    /// Same as `resolve_symbol_interposed` but without logging
    /// and without a mutable borrow, so it can serve as a
    /// bind-time resolver for `apply_fixups_to_file`.
    pub fn resolve_symbol_interposed_pure(
        &self,
        symbol: &str,
        image: Option<&str>,
    ) -> Result<u64, DyldError> {
        if let Some(replacement) = self.interpositions.peek(symbol, image) {
            return Ok(replacement);
        }
        self.resolve_symbol_coalesced(symbol)
    }

    /// Load the `DYLD_INSERT_LIBRARIES` libraries. `files` maps
    /// install names (or plain file names) to dylib bytes.
    /// Inserted libraries share the graph slide and land in
    /// `inserted_order` ahead of every other image, so their
    /// exports win coalescing. A library already loaded is
    /// skipped; a missing one is an error.
    pub fn load_inserted(
        &mut self,
        files: &HashMap<String, Vec<u8>>,
        slide: u64,
    ) -> Result<(), DyldError> {
        let paths = self.insert_libraries.paths.clone();
        for path in paths {
            let found = files
                .get(&path)
                .map(|bytes| (path.clone(), bytes))
                .or_else(|| {
                    let base = path.rsplit('/').next().unwrap_or(&path);
                    files.iter().find_map(|(key, bytes)| {
                        if key.rsplit('/').next().unwrap_or(key) == base {
                            Some((key.clone(), bytes))
                        } else {
                            None
                        }
                    })
                });
            let Some((key, bytes)) = found else {
                return Err(DyldError::DependencyNotFound(path.clone()));
            };
            if self.is_loaded(&key) || self.inserted_order.contains(&key) {
                continue;
            }
            let image = Parser::parse(bytes)
                .map_err(|_| DyldError::DependencyNotFound(path.clone()))?;
            let install = image
                .install_name
                .clone()
                .unwrap_or_else(|| key.clone());
            if self.is_loaded(&install) || self.inserted_order.contains(&install) {
                continue;
            }
            self.load_dependency(&image, bytes, slide)?;
            self.inserted_order.push(install.clone());
            self.insert_libraries.loaded.push(install);
        }
        Ok(())
    }

    /// Resolve a symbol against one named dependency's exports.
    pub fn resolve_symbol_in(&self, install_name: &str, symbol: &str) -> Result<u64, DyldError> {
        match self.exports.get(install_name) {
            Some(exports) => match exports.get(symbol) {
                Some(addr) => Ok(*addr),
                None => Err(DyldError::SymbolNotFound(symbol.to_string())),
            },
            None => Err(DyldError::DependencyNotFound(install_name.to_string())),
        }
    }

    /// Weak-import resolution: the address, or 0 when the symbol is
    /// not provided by any loaded dependency.
    pub fn resolve_weak(&self, symbol: &str) -> u64 {
        self.resolve_symbol(symbol).unwrap_or(0)
    }

    pub fn loaded_images(&self) -> &[LoadedImage] {
        &self.loaded
    }

    pub fn is_loaded(&self, install_name: &str) -> bool {
        self.load_order.iter().any(|n| n == install_name)
    }

    /// Load one dylib from its parsed image and file bytes. The
    /// export trie is walked and every export is registered at its
    /// runtime address (preferred vmaddr + slide). Re-export entries
    /// resolve against already-loaded dependencies, or wait in
    /// `pending_reexports` for `resolve_pending_reexports`.
    /// Initializers are read from the `__mod_init_func` section.
    pub fn load_dependency(
        &mut self,
        image: &MachOImage,
        file: &[u8],
        slide: u64,
    ) -> Result<LoadedImage, DyldError> {
        let install_name = image
            .install_name
            .clone()
            .unwrap_or_else(|| "unknown".to_string());
        let mut loaded = LoadedImage {
            install_name: install_name.clone(),
            slide,
            exports: HashMap::new(),
            initializers: Vec::new(),
        };
        if let Some(region) = &image.exports_trie {
            let start = region.offset as usize;
            let end = start.checked_add(region.size as usize).ok_or(
                DyldError::Truncated {
                    field: "export trie",
                    offset: start,
                },
            )?;
            let trie = file.get(start..end).ok_or(DyldError::Truncated {
                field: "export trie",
                offset: start,
            })?;
            for export in walk_exports(trie)? {
                let addr = if export.is_absolute() {
                    export.address
                } else {
                    export.address.checked_add(slide).ok_or(
                        DyldError::InvalidPointer {
                            offset: export.address,
                            value: slide,
                        },
                    )?
                };
                if export.is_reexport() {
                    match &export.reexport {
                        Some(target) => match self.resolve_symbol(target) {
                            Ok(resolved) => {
                                loaded.exports.insert(export.name.clone(), resolved);
                                self.register_export(&install_name, &export.name, resolved);
                            }
                            Err(_) => self.pending_reexports.push((
                                install_name.clone(),
                                export.name.clone(),
                                target.clone(),
                            )),
                        },
                        None => {
                            return Err(DyldError::InvalidTrie {
                                field: "re-export without import name",
                                offset: 0,
                            })
                        }
                    }
                } else {
                    loaded.exports.insert(export.name.clone(), addr);
                    self.register_export(&install_name, &export.name, addr);
                }
            }
        }
        for seg in &image.segments {
            for section in &seg.sections {
                if section.name == "__mod_init_func" {
                    if section.size % 8 != 0 {
                        return Err(DyldError::InvalidFixups {
                            field: "mod_init_func size not a multiple of 8",
                            offset: section.size as usize,
                        });
                    }
                    let mut off = section.offset as usize;
                    let end = off.checked_add(section.size as usize).ok_or(
                        DyldError::Truncated {
                            field: "mod_init_func",
                            offset: off,
                        },
                    )?;
                    while off < end {
                        let bytes = file.get(off..off + 8).ok_or(DyldError::Truncated {
                            field: "mod_init_func",
                            offset: off,
                        })?;
                        let ptr = u64::from_le_bytes(bytes.try_into().unwrap());
                        let runtime = ptr.checked_add(slide).ok_or(DyldError::InvalidPointer {
                            offset: ptr,
                            value: slide,
                        })?;
                        loaded.initializers.push(runtime);
                        off += 8;
                    }
                }
            }
        }
        if !self.images.contains(&install_name) {
            self.images.push(install_name.clone());
        }
        if !self.load_order.contains(&install_name) {
            self.load_order.push(install_name.clone());
        }
        self.loaded.push(loaded.clone());
        Ok(loaded)
    }

    /// Retry every pending re-export against the exports registered
    /// so far. Errors on the first one that still does not resolve.
    pub fn resolve_pending_reexports(&mut self) -> Result<(), DyldError> {
        let pending = std::mem::take(&mut self.pending_reexports);
        for (install_name, symbol, target) in pending {
            match self.resolve_symbol(&target) {
                Ok(addr) => {
                    self.register_export(&install_name, &symbol, addr);
                    if let Some(loaded) = self
                        .loaded
                        .iter_mut()
                        .find(|l| l.install_name == install_name)
                    {
                        loaded.exports.insert(symbol, addr);
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Load the whole dependency graph of `root`, depth-first in
    /// dependency order (dependencies before dependents). `files`
    /// maps install names to dylib file bytes. `loader_path` is the
    /// root image's path, used for `@loader_path` expansion. All
    /// dependencies share one slide. A missing weak dependency is
    /// recorded in `missing_weak` and skipped; a missing strong
    /// dependency is an error.
    pub fn load_graph(
        &mut self,
        root: &MachOImage,
        files: &HashMap<String, Vec<u8>>,
        loader_path: &str,
        slide: u64,
    ) -> Result<(), DyldError> {
        // Inserted libraries load before the main image's own
        // dependencies. Empty by default, so existing callers see
        // no change.
        self.load_inserted(files, slide)?;
        let mut visiting: Vec<String> = Vec::new();
        self.visit(root, files, loader_path, slide, &mut visiting)?;
        self.resolve_pending_reexports()
    }

    fn visit(
        &mut self,
        image: &MachOImage,
        files: &HashMap<String, Vec<u8>>,
        loader_path: &str,
        slide: u64,
        visiting: &mut Vec<String>,
    ) -> Result<(), DyldError> {
        for dep in &image.dependencies {
            let candidates = install_name_candidates(&dep.name, &image.rpaths, loader_path);
            let mut found: Option<(String, Vec<u8>)> = None;
            for cand in &candidates {
                if let Some(bytes) = files.get(cand) {
                    found = Some((cand.clone(), bytes.clone()));
                    break;
                }
            }
            if found.is_none() {
                let base = dep.name.rsplit('/').next().unwrap_or(&dep.name);
                for (key, bytes) in files {
                    if key.rsplit('/').next().unwrap_or(key) == base {
                        found = Some((key.clone(), bytes.clone()));
                        break;
                    }
                }
            }
            let Some((key, bytes)) = found else {
                if dep.weak {
                    if !self.missing_weak.contains(&dep.name) {
                        self.missing_weak.push(dep.name.clone());
                    }
                    continue;
                }
                return Err(DyldError::DependencyNotFound(dep.name.clone()));
            };
            if self.is_loaded(&key) || visiting.contains(&key) {
                continue;
            }
            let dep_image = Parser::parse(&bytes).map_err(|_| DyldError::DependencyNotFound(
                dep.name.clone(),
            ))?;
            visiting.push(key.clone());
            self.visit(&dep_image, files, loader_path, slide, visiting)?;
            visiting.retain(|k| k != &key);
            if !self.is_loaded(&dep_image.install_name.clone().unwrap_or_default())
                && !self.is_loaded(&key)
            {
                self.load_dependency(&dep_image, &bytes, slide)?;
            }
        }
        Ok(())
    }

    /// Run every loaded initializer, dependencies first, through
    /// `run` (which receives the initializer's runtime guest
    /// address). Returns each initializer's return value in order.
    pub fn run_initializers(
        &self,
        run: &dyn Fn(u64) -> Result<u64, DyldError>,
    ) -> Result<Vec<u64>, DyldError> {
        let mut results = Vec::new();
        for name in &self.load_order {
            if let Some(loaded) = self.loaded.iter().find(|l| &l.install_name == name) {
                for init in &loaded.initializers {
                    results.push(run(*init)?);
                }
            }
        }
        Ok(results)
    }
}

/// One lazy binding stub: a symbol whose address is resolved on
/// first use and cached after. `slot` is the guest address of the
/// lazy pointer the call site jumps through; dyld patches it on
/// first call, and later calls use the patched address without
/// re-resolving. `calls` counts every `resolve` invocation, and
/// `bound` is the cached address once resolved.
#[derive(Debug, Clone)]
pub struct LazyStub {
    pub symbol: String,
    pub slot: u64,
    pub bound: Option<u64>,
    pub calls: usize,
}

/// Lazy binding table. `resolve` runs the binder only the first
/// time a symbol is used; later calls return the cached address.
/// `resolve_count` counts binder runs per symbol, so a test can
/// assert a symbol resolved exactly once no matter how often it
/// was called. Weak symbols fall back to 0 when no dependency
/// provides them, and that 0 is cached the same way.
#[derive(Debug, Default)]
pub struct LazyBinder {
    stubs: HashMap<String, LazyStub>,
    resolve_count: HashMap<String, usize>,
}

impl LazyBinder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a lazy stub for `symbol` at guest address `slot`.
    /// Errors when the symbol is already registered.
    pub fn register(&mut self, symbol: &str, slot: u64) -> Result<(), DyldError> {
        if self.stubs.contains_key(symbol) {
            return Err(DyldError::DuplicateStub(symbol.to_string()));
        }
        self.stubs.insert(
            symbol.to_string(),
            LazyStub {
                symbol: symbol.to_string(),
                slot,
                bound: None,
                calls: 0,
            },
        );
        Ok(())
    }

    /// Resolve `symbol` against the graph, binding on first use.
    /// Returns the cached address on later calls without
    /// re-resolving. Errors when the symbol is not registered or
    /// no dependency provides it.
    pub fn resolve(
        &mut self,
        symbol: &str,
        graph: &DependencyGraph,
    ) -> Result<u64, DyldError> {
        let stub = self
            .stubs
            .get_mut(symbol)
            .ok_or_else(|| DyldError::SymbolNotFound(symbol.to_string()))?;
        stub.calls += 1;
        if let Some(addr) = stub.bound {
            return Ok(addr);
        }
        let addr = graph.resolve_symbol(symbol)?;
        stub.bound = Some(addr);
        *self.resolve_count.entry(symbol.to_string()).or_insert(0) += 1;
        Ok(addr)
    }

    /// Weak lazy resolution: the address, or 0 when no dependency
    /// provides the symbol. The 0 is cached like a real address.
    pub fn resolve_weak(&mut self, symbol: &str, graph: &DependencyGraph) -> u64 {
        let Some(stub) = self.stubs.get_mut(symbol) else {
            return 0;
        };
        stub.calls += 1;
        if let Some(addr) = stub.bound {
            return addr;
        }
        let addr = graph.resolve_weak(symbol);
        stub.bound = Some(addr);
        *self.resolve_count.entry(symbol.to_string()).or_insert(0) += 1;
        addr
    }

    /// Binder runs for `symbol` so far.
    pub fn resolve_count(&self, symbol: &str) -> usize {
        self.resolve_count.get(symbol).copied().unwrap_or(0)
    }

    /// Calls into `resolve`/`resolve_weak` for `symbol` so far.
    pub fn calls(&self, symbol: &str) -> usize {
        self.stubs.get(symbol).map(|s| s.calls).unwrap_or(0)
    }

    pub fn is_bound(&self, symbol: &str) -> bool {
        self.stubs
            .get(symbol)
            .map(|s| s.bound.is_some())
            .unwrap_or(false)
    }

    pub fn bound_address(&self, symbol: &str) -> Option<u64> {
        self.stubs.get(symbol).and_then(|s| s.bound)
    }

    pub fn slot(&self, symbol: &str) -> Option<u64> {
        self.stubs.get(symbol).map(|s| s.slot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a trie for the given (symbol, address) pairs. Each symbol
    /// gets one edge from the root; shared prefixes are not merged,
    /// which keeps the builder simple and the format exact.
    fn build_trie(entries: &[(&str, u64)]) -> Vec<u8> {
        // Layout: root node first, then one terminal node per entry.
        // Root: terminal size 0, child count N, per child label + uleb offset.
        let mut trie: Vec<u8> = Vec::new();
        trie.push(0); // root terminal size
        trie.push(entries.len() as u8); // child count
        let mut node_offsets: Vec<usize> = Vec::new();
        let mut child_records: Vec<(String, usize)> = Vec::new();
        // Reserve space for child records, then append nodes.
        let mut cursor = 2usize;
        for (name, _) in entries {
            // label bytes + NUL + 1-byte uleb offset placeholder (offsets < 128 here)
            cursor += name.len() + 1 + 1;
        }
        for (i, (name, _)) in entries.iter().enumerate() {
            node_offsets.push(cursor);
            child_records.push((name.to_string(), cursor));
            // Node: terminal size, flags 0, address uleb, child count 0.
            let mut addr_uleb: Vec<u8> = Vec::new();
            let mut v = entries[i].1;
            loop {
                let mut b = (v & 0x7f) as u8;
                v >>= 7;
                if v != 0 {
                    b |= 0x80;
                }
                addr_uleb.push(b);
                if v == 0 {
                    break;
                }
            }
            let terminal_size = 1 + addr_uleb.len();
            cursor += 1 + terminal_size + 1;
        }
        // Emit root children.
        for (name, off) in &child_records {
            trie.extend_from_slice(name.as_bytes());
            trie.push(0);
            trie.push(*off as u8);
        }
        // Emit nodes.
        for (i, (_, addr)) in entries.iter().enumerate() {
            debug_assert_eq!(trie.len(), node_offsets[i]);
            let mut addr_uleb: Vec<u8> = Vec::new();
            let mut v = *addr;
            loop {
                let mut b = (v & 0x7f) as u8;
                v >>= 7;
                if v != 0 {
                    b |= 0x80;
                }
                addr_uleb.push(b);
                if v == 0 {
                    break;
                }
            }
            trie.push((1 + addr_uleb.len()) as u8);
            trie.push(0); // flags
            trie.extend_from_slice(&addr_uleb);
            trie.push(0); // child count
        }
        trie
    }

    /// Build a trie with a shared prefix: "_foo" and "_foobar" share
    /// the "_foo" edge, "_foobar" continues with "bar".
    fn build_shared_prefix_trie() -> Vec<u8> {
        // Nodes: root(0), "_foo" node at 8, "bar" node at 18.
        // root: terminal 0, 1 child: "_foo" -> 8
        // "_foo" node: terminal (flags 0, addr 0x100), 1 child: "bar" -> 18
        // "bar" node: terminal (flags 0, addr 0x200), 0 children
        let mut trie: Vec<u8> = Vec::new();
        trie.push(0);
        trie.push(1);
        trie.extend_from_slice(b"_foo\0");
        debug_assert_eq!(trie.len(), 7);
        trie.push(8);
        // "_foo" node: terminal size 3 (flags 1 byte + addr 0x100 in 2 bytes)
        trie.push(3);
        trie.push(0);
        trie.push(0x80);
        trie.push(0x02);
        trie.push(1); // child count
        trie.extend_from_slice(b"bar\0");
        debug_assert_eq!(trie.len(), 17);
        trie.push(18);
        // "bar" node: terminal size 3 (flags 0, addr 0x200: 0x80 0x04)
        trie.push(3);
        trie.push(0);
        trie.push(0x80);
        trie.push(0x04);
        trie.push(0);
        trie
    }

    #[test]
    fn uleb128_decodes_single_and_multi_byte() {
        let mut pos = 0;
        assert_eq!(read_uleb128(&[0x00], &mut pos).unwrap(), 0);
        let mut pos = 0;
        assert_eq!(read_uleb128(&[0x7f], &mut pos).unwrap(), 127);
        let mut pos = 0;
        assert_eq!(read_uleb128(&[0xe5, 0x8e, 0x26], &mut pos).unwrap(), 624_485);
        assert_eq!(pos, 3);
        let mut pos = 0;
        assert!(read_uleb128(&[0x80], &mut pos).is_err());
    }

    #[test]
    fn trie_lookup_finds_and_misses_symbols() {
        let trie = build_trie(&[("_foo", 0x1234), ("_bar", 0x5678)]);
        let found = lookup_export(&trie, "_foo").unwrap().unwrap();
        assert_eq!(found.address, 0x1234);
        assert_eq!(found.flags, 0);
        assert_eq!(lookup_export(&trie, "_bar").unwrap().unwrap().address, 0x5678);
        assert!(lookup_export(&trie, "_baz").unwrap().is_none());
        assert!(lookup_export(&trie, "_fo").unwrap().is_none());
        assert!(lookup_export(&trie, "_foobar").unwrap().is_none());
    }

    #[test]
    fn trie_lookup_follows_shared_prefix_edges() {
        let trie = build_shared_prefix_trie();
        assert_eq!(
            lookup_export(&trie, "_foo").unwrap().unwrap().address,
            0x100
        );
        assert_eq!(
            lookup_export(&trie, "_foobar").unwrap().unwrap().address,
            0x200
        );
        assert!(lookup_export(&trie, "_foob").unwrap().is_none());
        assert!(lookup_export(&trie, "_foox").unwrap().is_none());
    }

    #[test]
    fn trie_reexport_with_stub_and_resolver_reads_fields_in_order() {
        // Terminal: flags 0x18 (REEXPORT 0x08 | STUB_AND_RESOLVER
        // 0x10, the dyld ExportTrie.h values), address 0, import
        // name, stub 0x100, resolver 0x200. The stub/resolver
        // fields follow the import name, so a walker that does not
        // advance past the name reads garbage.
        let mut trie: Vec<u8> = vec![0, 1];
        trie.extend_from_slice(b"_get_answer\0");
        trie.push(15); // child node offset
        let terminal: Vec<u8> = vec![
            18, 0x18, 0x00, b'_', b'g', b'e', b't', b'_', b'a', b'n', b's', b'w', b'e', b'r',
            0x00, 0x80, 0x02, 0x80, 0x04,
        ];
        trie.extend_from_slice(&terminal);
        trie.push(0); // child count
        let found = lookup_export(&trie, "_get_answer").unwrap().unwrap();
        assert_eq!(found.flags, 0x18);
        assert!(found.is_reexport());
        assert!(found.is_stub_and_resolver());
        assert_eq!(found.reexport.as_deref(), Some("_get_answer"));
        assert_eq!(found.stub_and_resolver, Some((0x100, 0x200)));
        let walked = walk_exports(&trie).unwrap();
        assert_eq!(walked.len(), 1);
        assert_eq!(walked[0].stub_and_resolver, Some((0x100, 0x200)));
    }

    #[test]
    fn export_flag_constants_match_dyld_values() {
        // dyld ExportTrie.h: WEAK_DEFINITION 0x04, REEXPORT 0x08,
        // STUB_AND_RESOLVER 0x10. An earlier revision of this crate
        // held 0x10/0x20, which misclassified every real reexport
        // and stub-and-resolver terminal. macho-parser carries the
        // same values; the two crates must agree.
        assert_eq!(EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION, 0x04);
        assert_eq!(EXPORT_SYMBOL_FLAGS_REEXPORT, 0x08);
        assert_eq!(EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER, 0x10);
        assert_eq!(
            EXPORT_SYMBOL_FLAGS_REEXPORT,
            macho_parser::round2::EXPORT_SYMBOL_FLAGS_REEXPORT
        );
        assert_eq!(
            EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER,
            macho_parser::round2::EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER
        );
        assert_eq!(
            EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION,
            macho_parser::round2::EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION
        );
    }

    #[test]
    fn trie_stub_and_resolver_only_reads_stub_fields() {
        // Terminal: flags 0x10 (STUB_AND_RESOLVER alone), address 0,
        // stub 0x100, resolver 0x200. With the old 0x10-as-REEXPORT
        // value this terminal was misread as a reexport and the
        // stub bytes were parsed as a C string, which fails.
        let mut trie: Vec<u8> = vec![0, 1];
        trie.extend_from_slice(b"_lazy\0");
        trie.push(9); // child node offset
        // Terminal bytes: flags, address, stub uleb, resolver uleb.
        let terminal: Vec<u8> = vec![6, 0x10, 0x00, 0x80, 0x02, 0x80, 0x04];
        trie.extend_from_slice(&terminal);
        trie.push(0); // child count
        let found = lookup_export(&trie, "_lazy").unwrap().unwrap();
        assert_eq!(found.flags, 0x10);
        assert!(found.is_stub_and_resolver());
        assert!(!found.is_reexport());
        assert_eq!(found.reexport, None);
        assert_eq!(found.stub_and_resolver, Some((0x100, 0x200)));
        let walked = walk_exports(&trie).unwrap();
        assert_eq!(walked.len(), 1);
        assert_eq!(walked[0].stub_and_resolver, Some((0x100, 0x200)));
    }

    #[test]
    fn trie_reexport_only_reads_import_name() {
        // Terminal: flags 0x08 (REEXPORT alone), address 0, import
        // name "_real". No stub/resolver fields follow.
        let mut trie: Vec<u8> = vec![0, 1];
        trie.extend_from_slice(b"_alias\0");
        trie.push(10); // child node offset
        let terminal: Vec<u8> = vec![8, 0x08, 0x00, b'_', b'r', b'e', b'a', b'l', 0x00];
        trie.extend_from_slice(&terminal);
        trie.push(0); // child count
        let found = lookup_export(&trie, "_alias").unwrap().unwrap();
        assert_eq!(found.flags, 0x08);
        assert!(found.is_reexport());
        assert!(!found.is_stub_and_resolver());
        assert_eq!(found.reexport.as_deref(), Some("_real"));
        assert_eq!(found.stub_and_resolver, None);
    }

    #[test]
    fn trie_weak_reexport_sets_both_bits() {
        // Terminal: flags 0x0C (WEAK_DEFINITION | REEXPORT),
        // address 0x40, import name "_weak_impl".
        let mut trie: Vec<u8> = vec![0, 1];
        trie.extend_from_slice(b"_weak\0");
        trie.push(9); // child node offset
        let terminal: Vec<u8> = vec![
            13, 0x0C, 0x40, b'_', b'w', b'e', b'a', b'k', b'_', b'i', b'm', b'p', b'l', 0x00,
        ];
        trie.extend_from_slice(&terminal);
        trie.push(0); // child count
        let found = lookup_export(&trie, "_weak").unwrap().unwrap();
        assert!(found.is_weak());
        assert!(found.is_reexport());
        assert!(!found.is_stub_and_resolver());
        assert_eq!(found.address, 0x40);
        assert_eq!(found.reexport.as_deref(), Some("_weak_impl"));
    }

    #[test]
    fn trie_walk_enumerates_all_exports() {
        let trie = build_shared_prefix_trie();
        let exports = walk_exports(&trie).unwrap();
        assert_eq!(exports.len(), 2);
        assert_eq!(exports[0].name, "_foo");
        assert_eq!(exports[0].address, 0x100);
        assert_eq!(exports[1].name, "_foobar");
        assert_eq!(exports[1].address, 0x200);
    }

    #[test]
    fn trie_rejects_truncated_data() {
        let trie = build_trie(&[("_foo", 0x1234)]);
        let cut = &trie[..3];
        assert!(lookup_export(cut, "_foo").is_err());
        assert!(lookup_export(&[], "_foo").unwrap().is_none());
    }

    #[test]
    fn bind_symbol_uses_dependency_trie() {
        let trie = build_trie(&[("_printf", 0x5000)]);
        assert_eq!(bind_symbol("_printf", &trie).unwrap(), 0x5000);
        assert!(matches!(
            bind_symbol("_missing", &trie),
            Err(DyldError::SymbolNotFound(_))
        ));
    }

    /// Build a chained fixups payload: one segment, one page, one chain
    /// of two 64-bit pointers. Returns (fixups_data, image_bytes).
    /// `first` and `second` are the raw pointer words in the image.
    fn build_fixups_fixture(
        pointer_format: u16,
        first: u64,
        second: u64,
        imports: &[(&str, u32)],
    ) -> (Vec<u8>, Vec<u8>) {
        // Image: 0x1000 bytes, chain at 0x100 and 0x108.
        let mut image = vec![0u8; 0x1000];
        image[0x100..0x108].copy_from_slice(&first.to_le_bytes());
        image[0x108..0x110].copy_from_slice(&second.to_le_bytes());
        // Fixups data layout:
        // header 28 bytes; starts at 28: seg_count 1, seg_info_offset 8
        // (relative to starts); segment starts at 28+8=36, size 24
        // (22 header + 1 page_start); imports after; symbols after.
        let starts_offset = 28u32;
        let seg_starts_off = starts_offset + 8;
        let imports_offset = seg_starts_off + 24;
        let entry_size = 4u32;
        let symbols_offset = imports_offset + entry_size * imports.len() as u32;
        let mut data: Vec<u8> = Vec::new();
        // Header.
        data.extend_from_slice(&0u32.to_le_bytes()); // version
        data.extend_from_slice(&starts_offset.to_le_bytes());
        data.extend_from_slice(&imports_offset.to_le_bytes());
        data.extend_from_slice(&symbols_offset.to_le_bytes());
        data.extend_from_slice(&(imports.len() as u32).to_le_bytes());
        data.extend_from_slice(&DYLD_CHAINED_IMPORT.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes()); // symbols uncompressed
        // Starts in image.
        data.extend_from_slice(&1u32.to_le_bytes()); // seg_count
        data.extend_from_slice(&8u32.to_le_bytes()); // seg_info_offset
        // Starts in segment: size 24, page_size 0x1000, format, seg offset 0,
        // max_valid_pointer 0xffffffff, page_count 1, page_start[0] = 0x100.
        data.extend_from_slice(&24u32.to_le_bytes());
        data.extend_from_slice(&0x1000u16.to_le_bytes());
        data.extend_from_slice(&pointer_format.to_le_bytes());
        data.extend_from_slice(&0u64.to_le_bytes());
        data.extend_from_slice(&0xffff_ffffu32.to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&0x100u16.to_le_bytes());
        debug_assert_eq!(data.len() as u32, imports_offset);
        // Imports: name_offset is offset into the symbols pool. The
        // second tuple element is the weak flag (0 or 1).
        let mut sym_off = 0u32;
        for (name, weak) in imports {
            let v: u32 = (sym_off << 9) | ((*weak & 1) << 8); // lib 0
            data.extend_from_slice(&v.to_le_bytes());
            sym_off += name.len() as u32 + 1;
        }
        debug_assert_eq!(data.len() as u32, symbols_offset);
        for (name, _) in imports {
            data.extend_from_slice(name.as_bytes());
            data.push(0);
        }
        (data, image)
    }

    fn rebase_word(target: u64, next: u64) -> u64 {
        // target:36, high8:8 (0), reserved:7 (0), next:12, bind:1 (0)
        (target & 0xf_ffff_ffff) | (next << 51)
    }

    fn bind_word(ordinal: u64, addend: u64, next: u64) -> u64 {
        // ordinal:16, addend:8 at bit 24, reserved:19 (0), next:12, bind:1
        (ordinal & 0xffff) | ((addend & 0xff) << 24) | (next << 51) | (1u64 << 63)
    }

    #[test]
    fn chained_fixups_apply_rebase_chain() {
        let first = rebase_word(0x1000_0200, 2); // next 2 * 4 = 8 bytes
        let second = rebase_word(0x1000_0300, 0);
        let (fixups, mut image) =
            build_fixups_fixture(DYLD_CHAINED_PTR_64, first, second, &[]);
        let applied = apply_chained_fixups(&fixups, &mut image, 0x1000_0000, 0x2000, &|_, _, _| None)
            .unwrap();
        assert_eq!(applied.len(), 2);
        assert_eq!(applied[0].kind, FixupKind::Rebase);
        assert_eq!(applied[0].value, 0x1000_0200 + 0x2000);
        assert_eq!(applied[1].value, 0x1000_0300 + 0x2000);
        assert_eq!(
            u64::from_le_bytes(image[0x100..0x108].try_into().unwrap()),
            0x1000_2200
        );
        assert_eq!(
            u64::from_le_bytes(image[0x108..0x110].try_into().unwrap()),
            0x1000_2300
        );
    }

    #[test]
    fn chained_fixups_offset_format_uses_base_plus_target() {
        let first = rebase_word(0x200, 0);
        let (fixups, mut image) =
            build_fixups_fixture(DYLD_CHAINED_PTR_64_OFFSET, first, 0, &[]);
        let applied =
            apply_chained_fixups(&fixups, &mut image, 0x1000_0000, 0x2000, &|_, _, _| None).unwrap();
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0].value, 0x1000_0000 + 0x2000 + 0x200);
    }

    #[test]
    fn chained_fixups_apply_bind_with_resolver() {
        let first = bind_word(0, 0x10, 0);
        let (fixups, mut image) =
            build_fixups_fixture(DYLD_CHAINED_PTR_64, first, 0, &[("_printf", 0)]);
        let applied = apply_chained_fixups(&fixups, &mut image, 0x1000_0000, 0, &|name, _, _| {
            if name == "_printf" {
                Some(0x5000)
            } else {
                None
            }
        })
        .unwrap();
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0].kind, FixupKind::Bind);
        assert_eq!(applied[0].value, 0x5010);
        assert_eq!(
            u64::from_le_bytes(image[0x100..0x108].try_into().unwrap()),
            0x5010
        );
    }

    #[test]
    fn chained_fixups_unresolved_import_errors() {
        let first = bind_word(0, 0, 0);
        let (fixups, mut image) =
            build_fixups_fixture(DYLD_CHAINED_PTR_64, first, 0, &[("_missing", 0)]);
        assert!(matches!(
            apply_chained_fixups(&fixups, &mut image, 0x1000_0000, 0, &|_, _, _| None),
            Err(DyldError::UnresolvedImport { .. })
        ));
    }

    #[test]
    fn chained_fixups_reject_bad_pointer_format() {
        let (mut fixups, mut image) =
            build_fixups_fixture(DYLD_CHAINED_PTR_64, rebase_word(0x100, 0), 0, &[]);
        // pointer_format lives at starts+8+6 = 28+8+6 = 42.
        fixups[42..44].copy_from_slice(&99u16.to_le_bytes());
        assert!(matches!(
            apply_chained_fixups(&fixups, &mut image, 0x1000_0000, 0, &|_, _, _| None),
            Err(DyldError::UnsupportedPointerFormat(99))
        ));
    }

    #[test]
    fn chained_fixups_arm64e_rebase_chain() {
        // arm64e `next` is in 8-byte units: 1 steps 0x100 -> 0x108.
        let first = arm64e::encode_rebase(0x1000_0200, 1);
        let second = arm64e::encode_rebase(0x1000_0300, 0);
        let (fixups, mut image) = build_fixups_fixture(
            arm64e::DYLD_CHAINED_PTR_ARM64E,
            first,
            second,
            &[],
        );
        let applied =
            apply_chained_fixups(&fixups, &mut image, 0x1000_0000, 0x2000, &|_, _, _| None).unwrap();
        assert_eq!(applied.len(), 2);
        assert_eq!(applied[0].kind, FixupKind::Rebase);
        assert_eq!(applied[0].value, 0x1000_0200 + 0x2000);
        assert_eq!(applied[0].auth, None);
        assert_eq!(applied[1].value, 0x1000_0300 + 0x2000);
    }

    #[test]
    fn chained_fixups_arm64e_offset_format_uses_base_plus_target() {
        let first = arm64e::encode_rebase(0x200, 0);
        let (fixups, mut image) = build_fixups_fixture(
            arm64e::DYLD_CHAINED_PTR_ARM64E_OFFSET,
            first,
            0,
            &[],
        );
        let applied =
            apply_chained_fixups(&fixups, &mut image, 0x1000_0000, 0x2000, &|_, _, _| None).unwrap();
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0].value, 0x1000_0000 + 0x2000 + 0x200);
    }

    #[test]
    fn chained_fixups_offset_format_bind_uses_64_layout() {
        // Format 6 binds set bit 63 with the ordinal in the
        // low 16 bits and the addend at bit 24, as the Swift
        // runtime dylibs' GOT entries prove (a vtable bind
        // carries addend 16).
        let first = (1u64 << 63) | (16u64 << 24);
        let (fixups, mut image) = build_fixups_fixture(
            arm64e::DYLD_CHAINED_PTR_ARM64E_OFFSET,
            first,
            0,
            &[("_printf", 0)],
        );
        let applied = apply_chained_fixups(&fixups, &mut image, 0x1000_0000, 0, &|name, _, _| {
            if name == "_printf" {
                Some(0x5000)
            } else {
                None
            }
        })
        .unwrap();
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0].kind, FixupKind::Bind);
        assert_eq!(applied[0].value, 0x5000 + 16);
    }

    #[test]
    fn chained_fixups_arm64e_bind_with_signed_addend() {
        let first = arm64e::encode_bind(0, -4, 0);
        let (fixups, mut image) = build_fixups_fixture(
            arm64e::DYLD_CHAINED_PTR_ARM64E,
            first,
            0,
            &[("_printf", 0)],
        );
        let applied = apply_chained_fixups(&fixups, &mut image, 0x1000_0000, 0, &|name, _, _| {
            if name == "_printf" {
                Some(0x5000)
            } else {
                None
            }
        })
        .unwrap();
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0].kind, FixupKind::Bind);
        assert_eq!(applied[0].value, 0x5000 - 4);
    }

    #[test]
    fn chained_fixups_arm64e_auth_rebase_signs_and_records() {
        let first = arm64e::encode_auth_rebase(0x200, arm64e::PtrauthKey::Ib, 0x1234, true, 0);
        let (fixups, mut image) = build_fixups_fixture(
            arm64e::DYLD_CHAINED_PTR_ARM64E,
            first,
            0,
            &[],
        );
        let applied =
            apply_chained_fixups(&fixups, &mut image, 0x1000_0000, 0x2000, &|_, _, _| None).unwrap();
        assert_eq!(applied.len(), 1);
        assert_eq!(
            applied[0].auth,
            Some(arm64e::PtrauthInfo {
                key: arm64e::PtrauthKey::Ib,
                diversity: 0x1234,
                addr_div: true,
            })
        );
        // The written pointer is signed for IB with the
        // address-blended diversifier (slot at base+slide+
        // 0x100): authentication recovers the resolved
        // address, and the plain address would not verify.
        let written = u64::from_le_bytes(image[0x100..0x108].try_into().unwrap());
        assert_eq!(applied[0].value, written);
        let diversifier =
            guest_memory::pac::diversifier_for(0x1234, true, 0x1000_0000 + 0x2000 + 0x100);
        assert_eq!(
            guest_memory::pac::authenticate(written, arm64e::PtrauthKey::Ib.bits() as u8, diversifier),
            0x1000_2200
        );
        assert_eq!(guest_memory::pac::strip_pac(written), 0x1000_2200);
    }

    #[test]
    fn chained_fixups_arm64e_auth_bind_signs_and_records() {
        let first = arm64e::encode_auth_bind(0, arm64e::PtrauthKey::Da, 0x00ff, false, 0);
        let (fixups, mut image) = build_fixups_fixture(
            arm64e::DYLD_CHAINED_PTR_ARM64E,
            first,
            0,
            &[("_printf", 0)],
        );
        let applied = apply_chained_fixups(&fixups, &mut image, 0x1000_0000, 0, &|name, _, _| {
            if name == "_printf" {
                Some(0x5000)
            } else {
                None
            }
        })
        .unwrap();
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0].kind, FixupKind::Bind);
        assert_eq!(
            applied[0].auth,
            Some(arm64e::PtrauthInfo {
                key: arm64e::PtrauthKey::Da,
                diversity: 0x00ff,
                addr_div: false,
            })
        );
        // Signed for DA with the plain diversity (no address
        // blending): authentication recovers the bound target.
        assert_eq!(
            guest_memory::pac::authenticate(
                applied[0].value,
                arm64e::PtrauthKey::Da.bits() as u8,
                0x00ff
            ),
            0x5000
        );
        assert_eq!(guest_memory::pac::strip_pac(applied[0].value), 0x5000);
    }

    /// No-PAuth probe: a synthetic arm64e image prepared for
    /// a host without FEAT_PAuth gets unsigned fixups and
    /// plain instruction rewrites, and the same image
    /// prepared for a PAuth host keeps its instruction bytes
    /// and signed fixups. The image carries an authenticated
    /// bind, XPACI/PACIA/AUTIA/BRAA/LDRAA sites in `__text`,
    /// an exact stub pair and a near-miss pair in headerless
    /// `__TEXT` bytes, and an XPACI encoding as data in
    /// `__data`.
    #[test]
    fn nopauth_probe_prepares_image_for_both_hosts() {
        use macho_parser::{Architecture, FileType, Region, Section, Segment};
        const TARGET: u64 = 0x1_0000_4000;
        let first = arm64e::encode_auth_bind(0, arm64e::PtrauthKey::Ia, 0x1234, true, 0);
        let (fixups, mut file) = build_fixups_fixture(
            arm64e::DYLD_CHAINED_PTR_ARM64E,
            first,
            0,
            &[("_target_fn", 0)],
        );
        // __text at 0x200: xpaci x5; pacia x0,x1; autia x0,x1;
        // braa x16,x17; ldraa x8,[x0,#16]; add x0,x0,#1.
        let text: [u32; 6] = [
            0xdac1_43e5, 0xdac1_0020, 0xdac1_1020, 0xd71f_0a11, 0xf820_2408, 0x9100_0400,
        ];
        for (i, w) in text.iter().enumerate() {
            file[0x200 + i * 4..0x204 + i * 4].copy_from_slice(&w.to_le_bytes());
        }
        // Headerless __TEXT bytes at 0x300: the exact stub
        // pair, then a near miss (braa x16,x18).
        let headerless: [u32; 4] = [0xf940_0230, 0xd71f_0a11, 0xf940_0230, 0xd71f_0a12];
        for (i, w) in headerless.iter().enumerate() {
            file[0x300 + i * 4..0x304 + i * 4].copy_from_slice(&w.to_le_bytes());
        }
        // __data at 0x400: an XPACI encoding stored as data.
        file[0x400..0x404].copy_from_slice(&0xdac1_43e5u32.to_le_bytes());
        // Fixups data appended after the image bytes.
        let fixups_offset = file.len() as u32;
        file.extend_from_slice(&fixups);
        let section = |name: &str, seg: &str, offset: u32, size: u64, flags: u32| Section {
            name: name.to_string(),
            segment_name: seg.to_string(),
            addr: 0x1000_0000 + offset as u64,
            size,
            offset,
            flags,
        };
        let image = MachOImage {
            architecture: Architecture::Arm64,
            file_type: FileType::Execute,
            flags: 0,
            segments: vec![
                Segment {
                    name: "__TEXT".to_string(),
                    vmaddr: 0x1000_0000,
                    vmsize: 0x1000,
                    fileoff: 0,
                    filesize: 0x1000,
                    maxprot: 5,
                    initprot: 5,
                    flags: 0,
                    sections: vec![section("__text", "__TEXT", 0x200, 0x18, 0x8000_0000)],
                },
                Segment {
                    name: "__DATA".to_string(),
                    vmaddr: 0x1000_1000,
                    vmsize: 0x1000,
                    fileoff: 0x1000,
                    filesize: 0,
                    maxprot: 3,
                    initprot: 3,
                    flags: 0,
                    sections: vec![section("__data", "__DATA", 0x400, 8, 0)],
                },
            ],
            dependencies: Vec::new(),
            install_name: None,
            rpaths: Vec::new(),
            exports_trie: None,
            chained_fixups: Some(Region {
                offset: fixups_offset,
                size: fixups.len() as u32,
            }),
            dyld_info: None,
            symtab: None,
            entry_offset: None,
            uuid: None,
            build_platform: None,
            encryption_info: None,
            load_command_kinds: Vec::new(),
        };
        let resolver = |name: &str, _: i64, _: bool| {
            if name == "_target_fn" {
                Some(TARGET)
            } else {
                None
            }
        };
        let word = |bytes: &[u8], off: usize| {
            u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap())
        };

        // No-PAuth host: unsigned bind, plain rewrites.
        let prepared = prepare_image_with_pauth(&image, &file, 0, &resolver, false).unwrap();
        assert!(!prepared.pauth_present);
        let report = prepared.rewrite.as_ref().unwrap();
        assert_eq!(report.xpaci, 1);
        assert_eq!(report.pac_sign, 1);
        assert_eq!(report.pac_auth, 1);
        assert_eq!(report.branch_auth, 1);
        assert_eq!(report.ldraa, 1);
        assert_eq!(report.stub_pairs, 1);
        assert_eq!(report.rewritten(), 6);
        assert!(report.unrewritten.is_empty());
        assert_eq!(word(&prepared.bytes, 0x200), nopauth::NOP, "xpaci -> nop");
        assert_eq!(word(&prepared.bytes, 0x204), nopauth::NOP, "pacia -> nop");
        assert_eq!(word(&prepared.bytes, 0x208), nopauth::NOP, "autia -> nop");
        assert_eq!(word(&prepared.bytes, 0x20c), 0xd61f_0200, "braa -> br x16");
        assert_eq!(word(&prepared.bytes, 0x210), 0xf940_0808, "ldraa -> ldr");
        assert_eq!(word(&prepared.bytes, 0x214), 0x9100_0400, "plain code untouched");
        assert_eq!(word(&prepared.bytes, 0x300), 0xf940_0230, "stub load untouched");
        assert_eq!(word(&prepared.bytes, 0x304), 0xd61f_0200, "stub pair -> br x16");
        assert_eq!(word(&prepared.bytes, 0x30c), 0xd71f_0a12, "near miss untouched");
        assert_eq!(word(&prepared.bytes, 0x400), 0xdac1_43e5, "data word untouched");
        // The authenticated bind stored the plain target,
        // with the auth metadata still recorded.
        assert_eq!(prepared.fixups.len(), 1);
        assert_eq!(prepared.fixups[0].value, TARGET);
        assert!(guest_memory::pac::is_canonical(prepared.fixups[0].value));
        assert_eq!(
            prepared.fixups[0].auth,
            Some(arm64e::PtrauthInfo {
                key: arm64e::PtrauthKey::Ia,
                diversity: 0x1234,
                addr_div: true,
            })
        );
        // Callable through the rewritten stub: the stub loads
        // x16 from the slot (x17 = slot address) and the
        // rewritten `br x16` branches to the loaded value,
        // which is the plain target.
        let slot = u64::from_le_bytes(prepared.bytes[0x100..0x108].try_into().unwrap());
        assert_eq!(slot, TARGET);
        assert_eq!(word(&prepared.bytes, 0x304), 0xd61f_0200);
        let branch_target = slot; // br x16 with x16 = slot
        assert_eq!(branch_target, TARGET);
        assert!(guest_memory::pac::is_canonical(branch_target));

        // PAuth host: no rewrites, signed bind, instruction
        // bytes identical to the input.
        let prepared = prepare_image_with_pauth(&image, &file, 0, &resolver, true).unwrap();
        assert!(prepared.pauth_present);
        assert!(prepared.rewrite.is_none());
        for off in [0x200, 0x204, 0x208, 0x20c, 0x210, 0x214, 0x300, 0x304, 0x30c, 0x400] {
            assert_eq!(word(&prepared.bytes, off), word(&file, off), "byte at 0x{off:x}");
        }
        assert_eq!(prepared.fixups.len(), 1);
        assert_ne!(prepared.fixups[0].value, TARGET, "auth bind is signed");
        let diversifier =
            guest_memory::pac::diversifier_for(0x1234, true, 0x1000_0000 + 0x100);
        assert_eq!(
            guest_memory::pac::authenticate(
                prepared.fixups[0].value,
                arm64e::PtrauthKey::Ia.bits() as u8,
                diversifier
            ),
            TARGET
        );
    }

    /// No-PAuth probe: an image with a PAC instruction that
    /// has no plain equivalent is refused with a typed error
    /// on a no-PAuth host, and loads normally on a PAuth host.
    #[test]
    fn nopauth_probe_refuses_unrewritable_image() {
        use macho_parser::{Architecture, FileType, Section, Segment};
        let mut file = vec![0u8; 0x1000];
        // ldraa x8, [x0, #-2048]: no single plain load fits.
        file[0x200..0x204].copy_from_slice(&0xf870_0408u32.to_le_bytes());
        let image = MachOImage {
            architecture: Architecture::Arm64,
            file_type: FileType::Execute,
            flags: 0,
            segments: vec![Segment {
                name: "__TEXT".to_string(),
                vmaddr: 0x1000_0000,
                vmsize: 0x1000,
                fileoff: 0,
                filesize: 0x1000,
                maxprot: 5,
                initprot: 5,
                flags: 0,
                sections: vec![Section {
                    name: "__text".to_string(),
                    segment_name: "__TEXT".to_string(),
                    addr: 0x1000_0200,
                    size: 4,
                    offset: 0x200,
                    flags: 0x8000_0000,
                }],
            }],
            dependencies: Vec::new(),
            install_name: None,
            rpaths: Vec::new(),
            exports_trie: None,
            chained_fixups: None,
            dyld_info: None,
            symtab: None,
            entry_offset: None,
            uuid: None,
            build_platform: None,
            encryption_info: None,
            load_command_kinds: Vec::new(),
        };
        assert!(matches!(
            prepare_image_with_pauth(&image, &file, 0, &|_, _, _| None, false),
            Err(DyldError::UnrewrittenPac {
                offset: 0x200,
                word: 0xf870_0408,
                count: 1
            })
        ));
        let prepared = prepare_image_with_pauth(&image, &file, 0, &|_, _, _| None, true).unwrap();
        assert_eq!(prepared.bytes, file);
    }

    /// PAC probe: an authenticated arm64e fixup must write a
    /// pointer signed for the fixup's key and diversifier, the
    /// way dyld does. Guest arm64e code authenticates these
    /// pointers (`autia`/`blraa`); a plain stripped pointer
    /// fails authentication under a PAC-enabled process and
    /// the CPU poisons it. The written value therefore
    /// differs from the plain resolved address in the PAC
    /// field above the 48-bit VA, and stripping that field
    /// recovers the resolved address.
    #[test]
    fn pac_probe_auth_fixup_writes_signed_pointer() {
        const VA_MASK: u64 = (1u64 << 48) - 1;
        let first = arm64e::encode_auth_rebase(0x200, arm64e::PtrauthKey::Ib, 0x1234, true, 0);
        let (fixups, mut image) = build_fixups_fixture(
            arm64e::DYLD_CHAINED_PTR_ARM64E,
            first,
            0,
            &[],
        );
        let applied =
            apply_chained_fixups(&fixups, &mut image, 0x1000_0000, 0x2000, &|_, _, _| None).unwrap();
        let written = u64::from_le_bytes(image[0x100..0x108].try_into().unwrap());
        assert_eq!(applied[0].value, written);
        assert_eq!(written & VA_MASK, 0x1000_2200, "stripped value resolves");
        assert_ne!(
            written, 0x1000_2200,
            "authenticated fixup must write a signed pointer, not the plain address"
        );
        // And it verifies under the fixup's key and
        // address-blended diversifier, as guest `autib` will
        // check it.
        let diversifier =
            guest_memory::pac::diversifier_for(0x1234, true, 0x1000_0000 + 0x2000 + 0x100);
        assert_eq!(
            guest_memory::pac::authenticate(
                written,
                arm64e::PtrauthKey::Ib.bits() as u8,
                diversifier
            ),
            0x1000_2200
        );
    }

    #[test]
    fn chained_fixups_arm64e_policy_rejects_disallowed_key() {
        let first = arm64e::encode_auth_rebase(0x200, arm64e::PtrauthKey::Db, 0, false, 0);
        let (fixups, mut image) = build_fixups_fixture(
            arm64e::DYLD_CHAINED_PTR_ARM64E,
            first,
            0,
            &[],
        );
        assert!(matches!(
            apply_chained_fixups_with_policy(
                &fixups,
                &mut image,
                0x1000_0000,
                0x2000,
                &|_, _, _| None,
                &PtrauthPolicy::code_only(),
            ),
            Err(DyldError::UnsupportedAuthKey(3))
        ));
        // The same entry applies under the permissive policy.
        let applied = apply_chained_fixups_with_policy(
            &fixups,
            &mut image,
            0x1000_0000,
            0x2000,
            &|_, _, _| None,
            &PtrauthPolicy::permissive(),
        )
        .unwrap();
        assert_eq!(guest_memory::pac::strip_pac(applied[0].value), 0x1000_2200);
        assert_eq!(
            guest_memory::pac::authenticate(
                applied[0].value,
                arm64e::PtrauthKey::Db.bits() as u8,
                0
            ),
            0x1000_2200
        );
    }

    #[test]
    fn dependency_graph_resolves_registered_exports() {
        let mut graph = DependencyGraph::new();
        graph.register_export("/usr/lib/libSystem.B.dylib", "_printf", 0x5000);
        assert_eq!(graph.resolve_symbol("_printf").unwrap(), 0x5000);
        assert_eq!(
            graph
                .resolve_symbol_in("/usr/lib/libSystem.B.dylib", "_printf")
                .unwrap(),
            0x5000
        );
        assert!(matches!(
            graph.resolve_symbol_in("/usr/lib/libOther.dylib", "_printf"),
            Err(DyldError::DependencyNotFound(_))
        ));
        assert!(matches!(
            graph.resolve_symbol("_missing"),
            Err(DyldError::SymbolNotFound(_))
        ));
    }

    #[test]
    fn chained_fixups_weak_import_binds_to_zero() {
        let first = bind_word(0, 0, 0);
        let (fixups, mut image) =
            build_fixups_fixture(DYLD_CHAINED_PTR_64, first, 0, &[("_missing_weak", 1)]);
        let applied = apply_chained_fixups(&fixups, &mut image, 0x1000_0000, 0, &|_, _, _| None)
            .unwrap();
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0].kind, FixupKind::Bind);
        assert_eq!(applied[0].value, 0);
        assert_eq!(
            u64::from_le_bytes(image[0x100..0x108].try_into().unwrap()),
            0
        );
    }

    #[test]
    fn dylib_load_registers_exports_and_initializers() {
        let fx = test_fixtures::dylib_fixture();
        let image = Parser::parse(&fx.file).unwrap();
        assert_eq!(
            image.install_name.as_deref(),
            Some("@rpath/libanswer.dylib")
        );
        assert_eq!(image.file_type, macho_parser::FileType::Dylib);
        let mut graph = DependencyGraph::new();
        let loaded = graph.load_dependency(&image, &fx.file, 0x2000).unwrap();
        assert_eq!(loaded.install_name, "@rpath/libanswer.dylib");
        assert_eq!(
            loaded.exports.get("_get_answer"),
            Some(&(fx.get_answer_vmaddr + 0x2000))
        );
        assert_eq!(loaded.initializers, vec![fx.init_vmaddr + 0x2000]);
        assert_eq!(
            graph.resolve_symbol("_get_answer").unwrap(),
            fx.get_answer_vmaddr + 0x2000
        );
        assert_eq!(
            graph
                .resolve_symbol_in("@rpath/libanswer.dylib", "_get_answer")
                .unwrap(),
            fx.get_answer_vmaddr + 0x2000
        );
        // Weak resolution of a missing symbol is 0, not an error.
        assert_eq!(graph.resolve_weak("_missing"), 0);
        assert!(graph.is_loaded("@rpath/libanswer.dylib"));
    }

    #[test]
    fn load_graph_resolves_rpath_in_dependency_order() {
        let dylib = test_fixtures::dylib_fixture();
        let exec = test_fixtures::exec_with_dep_fixture();
        let root = Parser::parse(&exec.file).unwrap();
        assert_eq!(root.dependencies.len(), 1);
        assert_eq!(root.dependencies[0].name, "@rpath/libanswer.dylib");
        assert_eq!(root.rpaths, vec!["@loader_path".to_string()]);
        let mut files = HashMap::new();
        files.insert("@rpath/libanswer.dylib".to_string(), dylib.file.clone());
        let mut graph = DependencyGraph::new();
        graph.load_graph(&root, &files, "/test/app", 0x2000).unwrap();
        assert_eq!(graph.load_order, vec!["@rpath/libanswer.dylib"]);
        assert_eq!(
            graph.resolve_symbol("_get_answer").unwrap(),
            dylib.get_answer_vmaddr + 0x2000
        );
        // Initializers run dependencies first; the runner here just
        // records the address it was given.
        let ran = graph.run_initializers(&|addr| Ok(addr)).unwrap();
        assert_eq!(ran, vec![dylib.init_vmaddr + 0x2000]);
    }

    #[test]
    fn load_graph_skips_missing_weak_dylib_and_fails_strong() {
        let exec = test_fixtures::exec_with_dep_fixture();
        let mut root = Parser::parse(&exec.file).unwrap();
        root.dependencies[0].weak = true;
        let files = HashMap::new();
        let mut graph = DependencyGraph::new();
        graph.load_graph(&root, &files, "/test/app", 0x2000).unwrap();
        assert_eq!(graph.missing_weak, vec!["@rpath/libanswer.dylib"]);
        assert!(graph.loaded.is_empty());

        let root = Parser::parse(&exec.file).unwrap();
        let mut graph = DependencyGraph::new();
        assert!(matches!(
            graph.load_graph(&root, &files, "/test/app", 0x2000),
            Err(DyldError::DependencyNotFound(_))
        ));
    }

    #[test]
    fn load_graph_resolves_reexport_through_dependency() {
        let dylib = test_fixtures::dylib_fixture();
        let reexport = test_fixtures::reexport_fixture();
        let exec = test_fixtures::exec_with_dep_fixture_named("@rpath/libreexport.dylib");
        let root = Parser::parse(&exec.file).unwrap();
        let mut files = HashMap::new();
        files.insert("@rpath/libanswer.dylib".to_string(), dylib.file.clone());
        files.insert(
            "@rpath/libreexport.dylib".to_string(),
            reexport.file.clone(),
        );
        let mut graph = DependencyGraph::new();
        graph.load_graph(&root, &files, "/test/app", 0x2000).unwrap();
        assert_eq!(
            graph.load_order,
            vec!["@rpath/libanswer.dylib", "@rpath/libreexport.dylib"]
        );
        let expected = dylib.get_answer_vmaddr + 0x2000;
        assert_eq!(graph.resolve_symbol("_get_answer").unwrap(), expected);
        assert_eq!(
            graph
                .resolve_symbol_in("@rpath/libreexport.dylib", "_get_answer")
                .unwrap(),
            expected
        );
    }

    #[test]
    fn debug_reexport_trie_bytes() {
        let fx = test_fixtures::reexport_fixture();
        let image = Parser::parse(&fx.file).unwrap();
        let region = image.exports_trie.clone().unwrap();
        eprintln!("region offset={} size={} file_len={}", region.offset, region.size, fx.file.len());
        let trie = &fx.file[region.offset as usize..(region.offset + region.size) as usize];
        eprintln!("trie len={} bytes: {:02x?}", trie.len(), trie);
        let walked = walk_exports(trie);
        eprintln!("walk: {:?}", walked);
    }

    #[test]
    fn install_name_candidates_expand_rpath_and_loader_path() {
        let cands = install_name_candidates(
            "@rpath/libanswer.dylib",
            &["@loader_path".to_string(), "/usr/lib".to_string()],
            "/test/app",
        );
        assert_eq!(
            cands,
            vec![
                "/test/libanswer.dylib",
                "/usr/lib/libanswer.dylib",
                "@rpath/libanswer.dylib",
            ]
        );
        let cands = install_name_candidates("@loader_path/libx.dylib", &[], "/test/app");
        assert_eq!(cands, vec!["/test/libx.dylib", "@loader_path/libx.dylib"]);
    }

    #[test]
    fn lazy_binder_resolves_once_and_caches() {
        let dylib = test_fixtures::dylib_fixture();
        let mut graph = DependencyGraph::new();
        let image = Parser::parse(&dylib.file).unwrap();
        graph.load_dependency(&image, &dylib.file, 0x2000).unwrap();
        let expected = dylib.get_answer_vmaddr + 0x2000;

        let mut binder = LazyBinder::new();
        assert!(binder.register("_get_answer", 0x5000).is_ok());
        assert!(!binder.is_bound("_get_answer"));
        assert_eq!(binder.resolve("_get_answer", &graph).unwrap(), expected);
        assert!(binder.is_bound("_get_answer"));
        assert_eq!(binder.resolve_count("_get_answer"), 1);
        assert_eq!(binder.resolve("_get_answer", &graph).unwrap(), expected);
        assert_eq!(binder.resolve_count("_get_answer"), 1);
        assert_eq!(binder.calls("_get_answer"), 2);
        assert_eq!(binder.slot("_get_answer"), Some(0x5000));
        assert_eq!(binder.bound_address("_get_answer"), Some(expected));
        // Duplicate registration is an error; an unregistered
        // symbol errors instead of resolving.
        assert!(binder.register("_get_answer", 0x6000).is_err());
        assert!(binder.resolve("_nope", &graph).is_err());
    }

    #[test]
    fn lazy_binder_weak_falls_back_to_zero_and_caches() {
        let graph = DependencyGraph::new();
        let mut binder = LazyBinder::new();
        binder.register("_missing_weak", 0x5000).unwrap();
        assert_eq!(binder.resolve_weak("_missing_weak", &graph), 0);
        assert_eq!(binder.resolve_count("_missing_weak"), 1);
        assert!(binder.is_bound("_missing_weak"));
        assert_eq!(binder.bound_address("_missing_weak"), Some(0));
        assert_eq!(binder.resolve_weak("_missing_weak", &graph), 0);
        assert_eq!(binder.resolve_count("_missing_weak"), 1);
        assert_eq!(binder.calls("_missing_weak"), 2);
        // An unregistered weak symbol is also 0, without a stub.
        assert_eq!(binder.resolve_weak("_never_registered", &graph), 0);
        assert_eq!(binder.calls("_never_registered"), 0);
    }

    #[test]
    fn weak_imports_resolve_across_dylib_set() {
        let mut graph = DependencyGraph::new();
        let mut expected: HashMap<String, u64> = HashMap::new();
        for (i, (name, symbol, value)) in [
            ("@rpath/libalpha.dylib", "_alpha_answer", 10u16),
            ("@rpath/libbeta.dylib", "_beta_answer", 20u16),
            ("@rpath/libgamma.dylib", "_gamma_answer", 30u16),
        ]
        .iter()
        .enumerate()
        {
            let fx = test_fixtures::dylib_fixture_named(name, symbol, *value);
            let slide = 0x2000 * (i as u64 + 1);
            let image = Parser::parse(&fx.file).unwrap();
            graph.load_dependency(&image, &fx.file, slide).unwrap();
            expected.insert(symbol.to_string(), fx.symbol_vmaddr + slide);
        }
        for (symbol, addr) in &expected {
            assert_eq!(graph.resolve_symbol(symbol).unwrap(), *addr);
            assert_eq!(graph.resolve_weak(symbol), *addr);
        }
        // Weak imports with no provider fall back to 0.
        for missing in ["_missing_one", "_missing_two", "_missing_three"] {
            assert_eq!(graph.resolve_weak(missing), 0);
            assert!(graph.resolve_symbol(missing).is_err());
        }
        // A lazy binder over the same set resolves the present
        // ones once and caches the missing ones as 0.
        let mut binder = LazyBinder::new();
        binder.register("_alpha_answer", 0x5000).unwrap();
        binder.register("_missing_one", 0x5008).unwrap();
        assert_eq!(
            binder.resolve("_alpha_answer", &graph).unwrap(),
            expected["_alpha_answer"]
        );
        assert_eq!(
            binder.resolve("_alpha_answer", &graph).unwrap(),
            expected["_alpha_answer"]
        );
        assert_eq!(binder.resolve_count("_alpha_answer"), 1);
        assert_eq!(binder.resolve_weak("_missing_one", &graph), 0);
        assert_eq!(binder.resolve_weak("_missing_one", &graph), 0);
        assert_eq!(binder.resolve_weak("_missing_one", &graph), 0);
        assert_eq!(binder.resolve_count("_missing_one"), 1);
    }

    /// Milestone 25. Real ld64.lld dylibs, built by
    /// tools/build-dylib-graph with -fixup_chains.
    const GRAPH: &str = "../../tests/fixtures/dylib-graph";

    fn parse_graph_dylib(name: &str) -> (MachOImage, Vec<u8>) {
        let path = format!("{GRAPH}/{name}");
        let file = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let image = Parser::parse(&file).unwrap_or_else(|e| panic!("{path} parses: {e:?}"));
        (image, file)
    }

    fn trie_bytes(image: &MachOImage, file: &[u8]) -> Vec<u8> {
        let region = image.exports_trie.as_ref().expect("exports trie present");
        file[region.offset as usize..(region.offset + region.size) as usize].to_vec()
    }

    #[test]
    fn real_dylib_exports_resolve_from_lc_dyld_exports_trie() {
        let (image, file) = parse_graph_dylib("libB.dylib");
        // Modern format: LC_DYLD_EXPORTS_TRIE, not LC_DYLD_INFO_ONLY.
        assert!(image.exports_trie.is_some());
        assert!(image.dyld_info.is_none());
        let trie = trie_bytes(&image, &file);
        let export = lookup_export(&trie, "_b_value").unwrap().unwrap();
        let slide = 0x2000;
        let mut graph = DependencyGraph::new();
        graph.load_dependency(&image, &file, slide).unwrap();
        assert_eq!(
            graph.resolve_symbol("_b_value").unwrap(),
            export.address + slide
        );
        assert_eq!(graph.resolve_symbol_in("@rpath/libB.dylib", "_b_value").unwrap(), export.address + slide);
    }

    #[test]
    fn classic_dylib_exports_resolve_from_lc_dyld_info_only() {
        let (image, file) = parse_graph_dylib("libA_classic.dylib");
        // Classic format: the export trie arrives through
        // LC_DYLD_INFO_ONLY; there is no LC_DYLD_EXPORTS_TRIE
        // command and no chained fixups.
        assert!(image.exports_trie.is_some());
        assert!(image.dyld_info.is_some());
        assert!(image.chained_fixups.is_none());
        let trie = trie_bytes(&image, &file);
        let export = lookup_export(&trie, "_a_value").unwrap().unwrap();
        let mut graph = DependencyGraph::new();
        graph.load_dependency(&image, &file, 0x3000).unwrap();
        assert_eq!(
            graph.resolve_symbol("_a_value").unwrap(),
            export.address + 0x3000
        );
    }

    #[test]
    fn real_dylib_fixups_bind_got_slot_in_file_bytes() {
        let (image, file) = parse_graph_dylib("libB.dylib");
        let a_value = 0x5000_4000u64;
        let (patched, applied) =
            apply_fixups_to_file(&image, &file, 0x2000, &|name, _, _| {
                if name == "_a_value" { Some(a_value) } else { None }
            })
            .unwrap();
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0].kind, FixupKind::Bind);
        assert_eq!(applied[0].value, a_value);
        let off = applied[0].offset as usize;
        assert_eq!(
            u64::from_le_bytes(patched[off..off + 8].try_into().unwrap()),
            a_value
        );
        // The unpatched file still holds the bind encoding, not
        // an address: the high bit marks a bind.
        let raw = u64::from_le_bytes(file[off..off + 8].try_into().unwrap());
        assert_eq!(raw >> 63, 1);
    }

    #[test]
    fn weak_import_binds_to_zero_when_missing() {
        let (image, file) = parse_graph_dylib("libW.dylib");
        let a_value = 0x6000_4000u64;
        let (patched, applied) =
            apply_fixups_to_file(&image, &file, 0x2000, &|name, _, _| {
                if name == "_a_value" { Some(a_value) } else { None }
            })
            .unwrap();
        assert_eq!(applied.len(), 2);
        let mut values: Vec<u64> = applied.iter().map(|f| f.value).collect();
        values.sort_unstable();
        assert_eq!(values, vec![0, a_value]);
        // Both slots in the patched bytes match.
        for fixup in &applied {
            let off = fixup.offset as usize;
            assert_eq!(
                u64::from_le_bytes(patched[off..off + 8].try_into().unwrap()),
                fixup.value
            );
        }
        // With the missing library present, both bind.
        let missing = 0x7000_4000u64;
        let (_, applied) = apply_fixups_to_file(&image, &file, 0x2000, &|name, _, _| {
            match name {
                "_a_value" => Some(a_value),
                "_missing_fn" => Some(missing),
                _ => None,
            }
        })
        .unwrap();
        let mut values: Vec<u64> = applied.iter().map(|f| f.value).collect();
        values.sort_unstable();
        assert_eq!(values, vec![a_value, missing]);
    }

    #[test]
    fn fixups_on_image_without_chained_fixups_are_noop() {
        let (image, file) = parse_graph_dylib("libA_classic.dylib");
        let (patched, applied) =
            apply_fixups_to_file(&image, &file, 0x2000, &|_, _, _| None).unwrap();
        assert!(applied.is_empty());
        assert_eq!(patched, file);
    }

    /// Milestone 38. DYLD_INSERT_LIBRARIES parsing: colon
    /// separated, empty segments dropped.
    #[test]
    fn insert_libraries_from_env_parses_colon_list() {
        let libs = InsertLibraries::from_env("/usr/lib/libA.dylib::libB.dylib:");
        assert_eq!(libs.paths, vec!["/usr/lib/libA.dylib", "libB.dylib"]);
        assert!(!libs.is_empty());
        assert!(InsertLibraries::from_env("").is_empty());
        assert!(InsertLibraries::from_env(":::").is_empty());
    }

    /// Milestone 38. Weak-definition coalescing: the first
    /// definition in load order wins.
    #[test]
    fn weak_definition_coalescing_first_in_load_order_wins() {
        let (image_a, file_a) = parse_graph_dylib("libA.dylib");
        let (image_b, file_b) = parse_graph_dylib("libB.dylib");
        let mut graph = DependencyGraph::new();
        graph.load_dependency(&image_a, &file_a, 0x2000).unwrap();
        graph.load_dependency(&image_b, &file_b, 0x2000).unwrap();
        assert_eq!(
            graph.load_order,
            vec!["@rpath/libA.dylib", "@rpath/libB.dylib"]
        );
        graph.register_export("@rpath/libA.dylib", "_dup", 0x1111);
        graph.register_export("@rpath/libB.dylib", "_dup", 0x2222);
        assert_eq!(graph.resolve_symbol_coalesced("_dup").unwrap(), 0x1111);
        assert_eq!(graph.resolve_symbol("_dup").unwrap(), 0x1111);
        assert_eq!(
            graph.coalesced_winner("_dup"),
            Some(("@rpath/libA.dylib".to_string(), 0x1111))
        );
        assert!(graph.coalesced_winner("_nope").is_none());
    }

    /// Milestone 38. Interposition against the real five-dylib
    /// graph: `_a_value` resolves to libA, then to the
    /// replacement, and the replacement lands in libB's GOT slot
    /// at bind time. Per-image interposition only fires for its
    /// own image.
    #[test]
    fn interposition_replaces_symbol_at_bind_time() {
        let mut files: HashMap<String, Vec<u8>> = HashMap::new();
        for name in ["libA", "libB", "libC", "libD", "libE"] {
            let (_, file) = parse_graph_dylib(&format!("{name}.dylib"));
            files.insert(format!("@rpath/{name}.dylib"), file);
        }
        let (root, _) = parse_graph_dylib("libE.dylib");
        let mut graph = DependencyGraph::new();
        graph.load_graph(&root, &files, "/test/app", 0x2000).unwrap();
        let plain = graph.resolve_symbol("_a_value").unwrap();
        assert_ne!(plain, 0x9999_0000);

        graph.interpositions.interpose("_a_value", 0x9999_0000);
        assert_eq!(
            graph
                .resolve_symbol_interposed("_a_value", None)
                .unwrap(),
            0x9999_0000
        );
        assert_eq!(
            graph.interposition_log,
            vec![("_a_value".to_string(), 0x9999_0000)]
        );

        graph
            .interpositions
            .interpose_for_image("_b_value", 0x8888_0000, "@rpath/libC.dylib");
        assert_eq!(
            graph
                .resolve_symbol_interposed("_b_value", Some("@rpath/libC.dylib"))
                .unwrap(),
            0x8888_0000
        );
        assert_eq!(
            graph
                .resolve_symbol_interposed("_b_value", Some("@rpath/libB.dylib"))
                .unwrap(),
            graph.resolve_symbol("_b_value").unwrap()
        );
        assert_eq!(
            graph.resolve_symbol_interposed("_b_value", None).unwrap(),
            graph.resolve_symbol("_b_value").unwrap()
        );

        // Bind time: libB's GOT slot for _a_value takes the
        // replacement when the resolver consults the table.
        let (image_b, file_b) = parse_graph_dylib("libB.dylib");
        let (patched, applied) = apply_fixups_to_file(&image_b, &file_b, 0x2000, &|name, _, _| {
            graph
                .resolve_symbol_interposed_pure(name, Some("@rpath/libB.dylib"))
                .ok()
        })
        .unwrap();
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0].kind, FixupKind::Bind);
        assert_eq!(applied[0].value, 0x9999_0000);
        let off = applied[0].offset as usize;
        assert_eq!(
            u64::from_le_bytes(patched[off..off + 8].try_into().unwrap()),
            0x9999_0000
        );
    }

    /// Milestone 38. An inserted library loads before the main
    /// image's dependencies and shadows the same symbol: the
    /// classic-format libA is inserted by file name, its
    /// `_a_value` wins coalescing, and the real libA never loads.
    #[test]
    fn inserted_library_loads_first_and_shadows_dependency() {
        let mut files: HashMap<String, Vec<u8>> = HashMap::new();
        for name in ["libA", "libB", "libC", "libD", "libE"] {
            let (_, file) = parse_graph_dylib(&format!("{name}.dylib"));
            files.insert(format!("@rpath/{name}.dylib"), file);
        }
        let (_, classic) = parse_graph_dylib("libA_classic.dylib");
        files.insert("libA_classic.dylib".to_string(), classic);
        let (classic_image, classic_file) = parse_graph_dylib("libA_classic.dylib");
        let classic_export = lookup_export(
            &trie_bytes(&classic_image, &classic_file),
            "_a_value",
        )
        .unwrap()
        .unwrap();
        let (root, _) = parse_graph_dylib("libE.dylib");
        let mut graph = DependencyGraph::new();
        graph.insert_libraries =
            InsertLibraries::from_env("libA_classic.dylib");
        graph.load_graph(&root, &files, "/test/app", 0x2000).unwrap();
        assert_eq!(graph.inserted_order, vec!["@rpath/libA.dylib"]);
        assert_eq!(
            graph.insert_libraries.loaded,
            vec!["@rpath/libA.dylib"]
        );
        // libA appears once in load order: the inserted copy.
        assert_eq!(
            graph
                .load_order
                .iter()
                .filter(|n| *n == "@rpath/libA.dylib")
                .count(),
            1
        );
        let expected = classic_export.address + 0x2000;
        assert_eq!(graph.resolve_symbol_coalesced("_a_value").unwrap(), expected);
        assert_eq!(
            graph.coalesced_winner("_a_value"),
            Some(("@rpath/libA.dylib".to_string(), expected))
        );
    }

    /// Milestone 38. A missing inserted library is an error, not
    /// a skip: DYLD_INSERT_LIBRARIES is not weak.
    #[test]
    fn missing_inserted_library_is_an_error() {
        let mut files: HashMap<String, Vec<u8>> = HashMap::new();
        let (_, file) = parse_graph_dylib("libE.dylib");
        files.insert("@rpath/libE.dylib".to_string(), file);
        let (root, _) = parse_graph_dylib("libE.dylib");
        let mut graph = DependencyGraph::new();
        graph.insert_libraries = InsertLibraries::from_env("libNope.dylib");
        assert!(matches!(
            graph.load_graph(&root, &files, "/test/app", 0x2000),
            Err(DyldError::DependencyNotFound(_))
        ));
    }
}
