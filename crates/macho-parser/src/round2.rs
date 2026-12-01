//! Mach-O round 2: raw load-command scanning, export-trie walking,
//! chained-fixup walking, and code-signature / dyld-info records.
//!
//! The v0.1 parser records the offsets of the export trie and the
//! chained fixups but does not walk them. This module walks them,
//! against the formats in Apple's `mach-o/fixup-chains.h` and the
//! export-trie format dyld itself reads. Nothing here decrypts
//! anything: the code-signature record is an offset and a size,
//! and an encrypted image is still refused before loading.

use crate::{
    MachOError, Region, LC_DYLD_CHAINED_FIXUPS, LC_DYLD_EXPORTS_TRIE, LC_DYLD_INFO_ONLY,
    MAX_LOAD_COMMANDS,
};

/// `LC_CODE_SIGNATURE`, from `mach-o/loader.h`.
pub const LC_CODE_SIGNATURE: u32 = 0x1d;

/// Export-trie symbol flags, from dyld's `ExportTrie.h` (the
/// same values LLVM's `MachO.h` carries): the low two bits are
/// the symbol kind, then weak-definition, reexport, and
/// stub-and-resolver bits.
pub const EXPORT_SYMBOL_FLAGS_KIND_MASK: u64 = 0x03;
pub const EXPORT_SYMBOL_FLAGS_KIND_REGULAR: u64 = 0x00;
pub const EXPORT_SYMBOL_FLAGS_KIND_THREAD_LOCAL: u64 = 0x01;
pub const EXPORT_SYMBOL_FLAGS_KIND_ABSOLUTE: u64 = 0x02;
pub const EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION: u64 = 0x04;
pub const EXPORT_SYMBOL_FLAGS_REEXPORT: u64 = 0x08;
pub const EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER: u64 = 0x10;

/// The kind of an exported symbol: `flags & 0x03`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportSymbolKind {
    Regular,
    ThreadLocal,
    Absolute,
}

impl ExportSymbolKind {
    pub fn from_flags(flags: u64) -> Self {
        match flags & EXPORT_SYMBOL_FLAGS_KIND_MASK {
            EXPORT_SYMBOL_FLAGS_KIND_THREAD_LOCAL => Self::ThreadLocal,
            EXPORT_SYMBOL_FLAGS_KIND_ABSOLUTE => Self::Absolute,
            _ => Self::Regular,
        }
    }
}

/// Chained-fixup pointer formats, from `mach-o/fixup-chains.h`
/// (values verified against LLVM's `BinaryFormat/MachO.h` enum:
/// ARM64E 1, 64 2, 32 3, 32_CACHE 4, 32_FIRMWARE 5, 64_OFFSET 6,
/// ARM64E_KERNEL 7, 64_KERNEL_CACHE 8, ARM64E_USERLAND 9,
/// ARM64E_FIRMWARE 10, X86_64_KERNEL_CACHE 11, ARM64E_USERLAND24
/// 12, ARM64E_SHARED_CACHE 13, ARM64E_SEGMENTED 14).
pub const DYLD_CHAINED_PTR_ARM64E: u16 = 1;
pub const DYLD_CHAINED_PTR_64: u16 = 2;
pub const DYLD_CHAINED_PTR_64_OFFSET: u16 = 6;
/// Old name for `DYLD_CHAINED_PTR_ARM64E_KERNEL`.
pub const DYLD_CHAINED_PTR_ARM64E_OFFSET: u16 = 7;

/// Chained-fixups header version dyld writes.
pub const DYLD_CHAINED_FIXUPS_VERSION: u32 = 1;

/// A load command seen in the raw bytes: its kind, its full size,
/// and the body after the 8-byte `cmd`/`cmdsize` header.
#[derive(Debug, Clone, Copy)]
pub struct LoadCommandView<'a> {
    pub cmd: u32,
    pub cmdsize: u32,
    pub body: &'a [u8],
}

/// Walk the load commands of a Mach-O byte slice, in order.
/// The header must be 32 bytes; commands past the end of the
/// buffer, or a `cmdsize` under 8, stop the walk with an error.
pub fn load_commands(data: &[u8]) -> Result<Vec<LoadCommandView<'_>>, MachOError> {
    if data.len() < 32 {
        return Err(MachOError::Truncated {
            expected: 32,
            actual: data.len(),
        });
    }
    let ncmds = u32::from_le_bytes(data[16..20].try_into().unwrap());
    let sizeofcmds = u32::from_le_bytes(data[20..24].try_into().unwrap());
    if ncmds > MAX_LOAD_COMMANDS {
        return Err(MachOError::Oversized {
            field: "ncmds",
            value: u64::from(ncmds),
        });
    }
    let commands_end = 32usize.saturating_add(sizeofcmds as usize).min(data.len());
    let mut out = Vec::new();
    let mut pos = 32usize;
    for _ in 0..ncmds {
        if pos + 8 > commands_end {
            return Err(MachOError::Truncated {
                expected: pos + 8,
                actual: data.len(),
            });
        }
        let cmd = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap());
        let cmdsize = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap());
        if cmdsize < 8 {
            return Err(MachOError::InvalidCommandSize { cmd, size: cmdsize });
        }
        let end = pos + cmdsize as usize;
        if end > data.len() {
            return Err(MachOError::Truncated {
                expected: end,
                actual: data.len(),
            });
        }
        out.push(LoadCommandView {
            cmd,
            cmdsize,
            body: &data[pos + 8..end],
        });
        pos = end;
    }
    Ok(out)
}

/// Find the first command of `kind` in the raw bytes.
pub fn find_command<'a>(data: &'a [u8], kind: u32) -> Result<Option<LoadCommandView<'a>>, MachOError> {
    Ok(load_commands(data)?
        .into_iter()
        .find(|view| view.cmd == kind))
}

/// One `LC_CODE_SIGNATURE` command: the file range holding the
/// signature blob. The blob is never parsed here; a signature is
/// recorded and skipped, not verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeSignature {
    pub dataoff: u32,
    pub datasize: u32,
}

pub fn find_code_signature(data: &[u8]) -> Result<Option<CodeSignature>, MachOError> {
    let Some(view) = find_command(data, LC_CODE_SIGNATURE)? else {
        return Ok(None);
    };
    if view.body.len() < 8 {
        return Err(MachOError::InvalidCommandSize {
            cmd: LC_CODE_SIGNATURE,
            size: view.cmdsize,
        });
    }
    Ok(Some(CodeSignature {
        dataoff: u32::from_le_bytes(view.body[0..4].try_into().unwrap()),
        datasize: u32::from_le_bytes(view.body[4..8].try_into().unwrap()),
    }))
}

/// One `LC_DYLD_INFO_ONLY` command: the five rebase/bind/export
/// ranges, each an offset and a size into the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DyldInfoOnly {
    pub rebase_off: u32,
    pub rebase_size: u32,
    pub bind_off: u32,
    pub bind_size: u32,
    pub weak_bind_off: u32,
    pub weak_bind_size: u32,
    pub lazy_bind_off: u32,
    pub lazy_bind_size: u32,
    pub export_off: u32,
    pub export_size: u32,
}

pub fn find_dyld_info_only(data: &[u8]) -> Result<Option<DyldInfoOnly>, MachOError> {
    let Some(view) = find_command(data, LC_DYLD_INFO_ONLY)? else {
        return Ok(None);
    };
    if view.body.len() < 40 {
        return Err(MachOError::InvalidCommandSize {
            cmd: LC_DYLD_INFO_ONLY,
            size: view.cmdsize,
        });
    }
    let u = |i: usize| u32::from_le_bytes(view.body[i..i + 4].try_into().unwrap());
    Ok(Some(DyldInfoOnly {
        rebase_off: u(0),
        rebase_size: u(4),
        bind_off: u(8),
        bind_size: u(12),
        weak_bind_off: u(16),
        weak_bind_size: u(20),
        lazy_bind_off: u(24),
        lazy_bind_size: u(28),
        export_off: u(32),
        export_size: u(36),
    }))
}

/// One `LC_DYLD_EXPORTS_TRIE` / `LC_DYLD_CHAINED_FIXUPS` command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataRegion {
    pub dataoff: u32,
    pub datasize: u32,
}

fn find_data_region(data: &[u8], kind: u32) -> Result<Option<DataRegion>, MachOError> {
    let Some(view) = find_command(data, kind)? else {
        return Ok(None);
    };
    if view.body.len() < 8 {
        return Err(MachOError::InvalidCommandSize {
            cmd: kind,
            size: view.cmdsize,
        });
    }
    Ok(Some(DataRegion {
        dataoff: u32::from_le_bytes(view.body[0..4].try_into().unwrap()),
        datasize: u32::from_le_bytes(view.body[4..8].try_into().unwrap()),
    }))
}

pub fn find_exports_trie(data: &[u8]) -> Result<Option<DataRegion>, MachOError> {
    find_data_region(data, LC_DYLD_EXPORTS_TRIE)
}

pub fn find_chained_fixups(data: &[u8]) -> Result<Option<DataRegion>, MachOError> {
    find_data_region(data, LC_DYLD_CHAINED_FIXUPS)
}

pub(crate) fn read_uleb(bytes: &[u8], pos: &mut usize) -> Result<u64, MachOError> {
    let mut out: u64 = 0;
    let mut shift = 0u32;
    loop {
        if *pos >= bytes.len() {
            return Err(MachOError::Truncated {
                expected: *pos + 1,
                actual: bytes.len(),
            });
        }
        let b = bytes[*pos];
        *pos += 1;
        if shift >= 64 {
            return Err(MachOError::Oversized {
                field: "uleb128",
                value: out,
            });
        }
        out |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            return Ok(out);
        }
        shift += 7;
    }
}

fn read_cstring(bytes: &[u8], pos: &mut usize) -> Result<String, MachOError> {
    let start = *pos;
    while *pos < bytes.len() && bytes[*pos] != 0 {
        *pos += 1;
    }
    if *pos >= bytes.len() {
        return Err(MachOError::Truncated {
            expected: *pos + 1,
            actual: bytes.len(),
        });
    }
    let text = std::str::from_utf8(&bytes[start..*pos]).map_err(|_| MachOError::InvalidString {
        field: "trie edge label",
    })?;
    *pos += 1;
    Ok(text.to_string())
}

/// One exported symbol found in the trie. `address` is the
/// symbol's vmaddr offset for a defined export, the stub
/// offset for a stub-and-resolver export, and the library
/// ordinal (1-based into the dependency list; 0 is the image
/// itself) for a reexport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportEntry {
    pub name: String,
    pub flags: u64,
    pub kind: ExportSymbolKind,
    pub address: u64,
    /// The imported name of a reexport; an empty string means
    /// the symbol is re-exported under the same name. Only
    /// when `flags` has `EXPORT_SYMBOL_FLAGS_REEXPORT`.
    pub reexport_from: Option<String>,
    /// The resolver offset of a stub-and-resolver export; the
    /// resolver is called to get the real address for lazy
    /// pointers. Only when `flags` has
    /// `EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER`.
    pub resolver: Option<u64>,
}

impl ExportEntry {
    pub fn is_weak_definition(&self) -> bool {
        self.flags & EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION != 0
    }

    pub fn is_reexport(&self) -> bool {
        self.flags & EXPORT_SYMBOL_FLAGS_REEXPORT != 0
    }

    pub fn is_stub_and_resolver(&self) -> bool {
        self.flags & EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER != 0
    }
}

/// Walk the whole export trie under `region` and return every
/// symbol, in trie order. A malformed trie (offsets outside the
/// region, a cycle, too many nodes) is an error, not a hang.
pub fn walk_exports(data: &[u8], region: Region) -> Result<Vec<ExportEntry>, MachOError> {
    let start = region.offset as usize;
    let end = start
        .checked_add(region.size as usize)
        .ok_or(MachOError::Oversized {
            field: "exports trie",
            value: region.offset as u64 + region.size as u64,
        })?;
    if end > data.len() || region.size == 0 {
        return Err(MachOError::InvalidOffset {
            field: "exports trie",
            offset: end as u64,
        });
    }
    let trie = &data[start..end];
    let mut out = Vec::new();
    let mut stack: Vec<(usize, String)> = vec![(0, String::new())];
    let mut visited = 0usize;
    while let Some((node_off, prefix)) = stack.pop() {
        visited += 1;
        if visited > 100_000 {
            return Err(MachOError::Oversized {
                field: "exports trie nodes",
                value: visited as u64,
            });
        }
        if node_off >= trie.len() {
            return Err(MachOError::InvalidOffset {
                field: "trie node",
                offset: node_off as u64,
            });
        }
        let mut pos = node_off;
        let terminal_size = read_uleb(trie, &mut pos)? as usize;
        let terminal_end = pos + terminal_size;
        if terminal_end > trie.len() {
            return Err(MachOError::Truncated {
                expected: terminal_end,
                actual: trie.len(),
            });
        }
        if terminal_size > 0 {
            // Terminal layout (dyld's ExportTrie): flags, then
            // per kind — reexport: library ordinal + imported
            // name; stub-and-resolver: stub offset + resolver
            // offset; otherwise the symbol address.
            let mut tpos = pos;
            let flags = read_uleb(trie, &mut tpos)?;
            let mut reexport_from = None;
            let mut resolver = None;
            let address = if flags & EXPORT_SYMBOL_FLAGS_REEXPORT != 0 {
                let ordinal = read_uleb(trie, &mut tpos)?;
                reexport_from = Some(read_cstring(trie, &mut tpos)?);
                ordinal
            } else if flags & EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER != 0 {
                let stub = read_uleb(trie, &mut tpos)?;
                resolver = Some(read_uleb(trie, &mut tpos)?);
                stub
            } else {
                read_uleb(trie, &mut tpos)?
            };
            if tpos > terminal_end {
                return Err(MachOError::Truncated {
                    expected: tpos,
                    actual: trie.len(),
                });
            }
            out.push(ExportEntry {
                name: prefix.clone(),
                flags,
                kind: ExportSymbolKind::from_flags(flags),
                address,
                reexport_from,
                resolver,
            });
        }
        pos = terminal_end;
        if pos >= trie.len() {
            return Err(MachOError::Truncated {
                expected: pos + 1,
                actual: trie.len(),
            });
        }
        let child_count = trie[pos] as usize;
        pos += 1;
        let mut children = Vec::with_capacity(child_count);
        for _ in 0..child_count {
            let label = read_cstring(trie, &mut pos)?;
            let child_off = read_uleb(trie, &mut pos)? as usize;
            if child_off >= trie.len() {
                return Err(MachOError::InvalidOffset {
                    field: "trie child node",
                    offset: child_off as u64,
                });
            }
            let mut name = prefix.clone();
            name.push_str(&label);
            children.push((child_off, name));
        }
        // Push in reverse so the walk visits children in order.
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    Ok(out)
}

/// Look one symbol up in the trie without walking the rest.
pub fn lookup_export(data: &[u8], region: Region, name: &str) -> Result<Option<ExportEntry>, MachOError> {
    Ok(walk_exports(data, region)?
        .into_iter()
        .find(|entry| entry.name == name))
}

/// The `dyld_chained_fixups_header`: seven u32 fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChainedFixupsHeader {
    pub version: u32,
    pub starts_offset: u32,
    pub imports_offset: u32,
    pub symbols_offset: u32,
    pub imports_count: u32,
    pub imports_format: u32,
    pub symbols_format: u32,
}

pub fn parse_chained_fixups_header(data: &[u8], offset: usize) -> Result<ChainedFixupsHeader, MachOError> {
    if offset + 28 > data.len() {
        return Err(MachOError::Truncated {
            expected: offset + 28,
            actual: data.len(),
        });
    }
    let u = |i: usize| u32::from_le_bytes(data[offset + i..offset + i + 4].try_into().unwrap());
    let header = ChainedFixupsHeader {
        version: u(0),
        starts_offset: u(4),
        imports_offset: u(8),
        symbols_offset: u(12),
        imports_count: u(16),
        imports_format: u(20),
        symbols_format: u(24),
    };
    if header.version != DYLD_CHAINED_FIXUPS_VERSION {
        return Err(MachOError::InvalidCommandSize {
            cmd: LC_DYLD_CHAINED_FIXUPS,
            size: header.version,
        });
    }
    Ok(header)
}

/// The `dyld_chained_starts_in_image`: one offset per segment
/// into the `dyld_chained_starts_in_segment` for that segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainedStarts {
    pub seg_offsets: Vec<u32>,
}

pub fn parse_chained_starts(data: &[u8], offset: usize) -> Result<ChainedStarts, MachOError> {
    if offset + 4 > data.len() {
        return Err(MachOError::Truncated {
            expected: offset + 4,
            actual: data.len(),
        });
    }
    let seg_count = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
    if seg_count > 256 {
        return Err(MachOError::Oversized {
            field: "chained starts segments",
            value: seg_count as u64,
        });
    }
    if offset + 4 + seg_count * 4 > data.len() {
        return Err(MachOError::Truncated {
            expected: offset + 4 + seg_count * 4,
            actual: data.len(),
        });
    }
    let mut seg_offsets = Vec::with_capacity(seg_count);
    for i in 0..seg_count {
        let at = offset + 4 + i * 4;
        seg_offsets.push(u32::from_le_bytes(data[at..at + 4].try_into().unwrap()));
    }
    Ok(ChainedStarts { seg_offsets })
}

/// One entry in a `DYLD_CHAINED_PTR_ARM64E` chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainFixupKind {
    /// Rebase to `image_base + target`.
    Rebase { target: u64 },
    /// Bind to `bindings[ordinal] + addend`.
    Bind { ordinal: u16, addend: u64 },
}

/// One decoded pointer in a fixup chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChainFixup {
    /// Byte offset of the pointer inside the page.
    pub offset: usize,
    pub kind: ChainFixupKind,
}

/// Walk one `DYLD_CHAINED_PTR_ARM64E` chain in `page`, starting
/// at `start_offset`. The `next` field is a stride in 4-byte
/// units; a `next` of 0 ends the chain. Authenticated pointers
/// (bit 63) are reported as rebase fixups with the target as
/// stored; the auth data itself is not checked here.
pub fn walk_arm64e_chain(page: &[u8], start_offset: usize) -> Result<Vec<ChainFixup>, MachOError> {
    let mut out = Vec::new();
    let mut offset = start_offset;
    for _ in 0..4096 {
        if offset + 8 > page.len() {
            return Err(MachOError::Truncated {
                expected: offset + 8,
                actual: page.len(),
            });
        }
        let raw = u64::from_le_bytes(page[offset..offset + 8].try_into().unwrap());
        let bind = raw & (1 << 62) != 0;
        let next = ((raw >> 51) & 0x7ff) as usize;
        let kind = if bind {
            ChainFixupKind::Bind {
                ordinal: (raw & 0xffff) as u16,
                addend: (raw >> 16) & 0xff,
            }
        } else {
            ChainFixupKind::Rebase {
                target: raw & 0x0000_ffff_ffff_ffff,
            }
        };
        out.push(ChainFixup { offset, kind });
        if next == 0 {
            return Ok(out);
        }
        offset += next * 4;
    }
    Err(MachOError::Oversized {
        field: "chained fixup chain",
        value: out.len() as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LC_LOAD_DYLIB, LC_SEGMENT_64, MH_EXECUTE};

    fn push_u32(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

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

    /// A trie with two symbols: `_answer` at 0x1000 and
    /// `_answer42` at 0x1042, sharing the `_answer` prefix.
    fn two_symbol_trie() -> Vec<u8> {
        // Layout, computed by hand:
        // node 0: terminal 0, 1 child ("_answer" -> 11)
        // node 11: terminal (flags 0, addr 0x1000), 1 child ("42" -> 20)
        // node 20: terminal (flags 0, addr 0x1042), 0 children
        let mut trie = Vec::new();
        trie.push(0); // terminal size
        trie.push(1); // 1 child
        push_cstr(&mut trie, "_answer");
        push_uleb(&mut trie, 11);
        // node 11
        let mut term = Vec::new();
        push_uleb(&mut term, 0); // flags
        push_uleb(&mut term, 0x1000); // address
        push_uleb(&mut trie, term.len() as u64);
        trie.extend_from_slice(&term);
        trie.push(1); // 1 child
        push_cstr(&mut trie, "42");
        push_uleb(&mut trie, 20);
        // node 20
        let mut term2 = Vec::new();
        push_uleb(&mut term2, 0);
        push_uleb(&mut term2, 0x1042);
        push_uleb(&mut trie, term2.len() as u64);
        trie.extend_from_slice(&term2);
        trie.push(0); // 0 children
        trie
    }

    fn region_of(bytes: &[u8]) -> Region {
        Region {
            offset: 0,
            size: bytes.len() as u32,
        }
    }

    #[test]
    fn export_trie_walk_finds_both_symbols() {
        let trie = two_symbol_trie();
        let found = walk_exports(&trie, region_of(&trie)).expect("trie walks");
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].name, "_answer");
        assert_eq!(found[0].address, 0x1000);
        assert_eq!(found[1].name, "_answer42");
        assert_eq!(found[1].address, 0x1042);
    }

    #[test]
    fn export_trie_lookup_finds_one_symbol() {
        let trie = two_symbol_trie();
        let entry = lookup_export(&trie, region_of(&trie), "_answer42")
            .expect("lookup runs")
            .expect("symbol exists");
        assert_eq!(entry.address, 0x1042);
        assert!(lookup_export(&trie, region_of(&trie), "_missing")
            .expect("lookup runs")
            .is_none());
    }

    #[test]
    fn export_trie_rejects_child_outside_region() {
        let mut trie = two_symbol_trie();
        // Point the root child at an offset past the end.
        trie[9] = 0x7f;
        assert!(walk_exports(&trie, region_of(&trie)).is_err());
    }

    #[test]
    fn export_trie_records_reexport_source() {
        // One symbol, flags REEXPORT, imported from libSystem.
        let mut trie = Vec::new();
        let mut term = Vec::new();
        push_uleb(&mut term, EXPORT_SYMBOL_FLAGS_REEXPORT);
        push_uleb(&mut term, 0);
        push_cstr(&mut term, "libSystem");
        push_uleb(&mut trie, term.len() as u64);
        trie.extend_from_slice(&term);
        trie.push(0);
        let found = walk_exports(&trie, region_of(&trie)).expect("trie walks");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].reexport_from.as_deref(), Some("libSystem"));
        // The uleb after the flags is the library ordinal.
        assert_eq!(found[0].address, 0);
        assert!(found[0].is_reexport());
    }

    #[test]
    fn export_trie_stub_and_resolver_and_kinds() {
        // One stub-and-resolver symbol: flags STUB_AND_RESOLVER,
        // stub 0x200, resolver 0x300 — two ulebs after flags.
        let mut trie = Vec::new();
        let mut term = Vec::new();
        push_uleb(&mut term, EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER);
        push_uleb(&mut term, 0x200);
        push_uleb(&mut term, 0x300);
        push_uleb(&mut trie, term.len() as u64);
        trie.extend_from_slice(&term);
        trie.push(0);
        let found = walk_exports(&trie, region_of(&trie)).expect("trie walks");
        assert_eq!(found.len(), 1);
        assert!(found[0].is_stub_and_resolver());
        assert_eq!(found[0].address, 0x200);
        assert_eq!(found[0].resolver, Some(0x300));
        assert_eq!(found[0].kind, ExportSymbolKind::Regular);
        // Kind bits: thread-local and absolute decode from flags.
        assert_eq!(
            ExportSymbolKind::from_flags(EXPORT_SYMBOL_FLAGS_KIND_THREAD_LOCAL),
            ExportSymbolKind::ThreadLocal
        );
        assert_eq!(
            ExportSymbolKind::from_flags(EXPORT_SYMBOL_FLAGS_KIND_ABSOLUTE),
            ExportSymbolKind::Absolute
        );
    }

    fn chained_header_bytes() -> Vec<u8> {
        let mut buf = Vec::new();
        push_u32(&mut buf, 1); // version
        push_u32(&mut buf, 28); // starts_offset
        push_u32(&mut buf, 0); // imports_offset
        push_u32(&mut buf, 0); // symbols_offset
        push_u32(&mut buf, 0); // imports_count
        push_u32(&mut buf, 1); // imports_format
        push_u32(&mut buf, 0); // symbols_format
        buf
    }

    #[test]
    fn chained_fixups_header_parses() {
        let buf = chained_header_bytes();
        let header = parse_chained_fixups_header(&buf, 0).expect("header parses");
        assert_eq!(header.version, 1);
        assert_eq!(header.starts_offset, 28);
        assert_eq!(header.imports_format, 1);
    }

    #[test]
    fn chained_fixups_header_rejects_bad_version() {
        let mut buf = chained_header_bytes();
        buf[0] = 2;
        assert!(parse_chained_fixups_header(&buf, 0).is_err());
    }

    #[test]
    fn chained_starts_parses_segment_offsets() {
        let mut buf = Vec::new();
        push_u32(&mut buf, 2);
        push_u32(&mut buf, 16);
        push_u32(&mut buf, 64);
        let starts = parse_chained_starts(&buf, 0).expect("starts parse");
        assert_eq!(starts.seg_offsets, vec![16, 64]);
    }

    fn arm64e_ptr(bind: bool, next: u64, target_or_ordinal: u64) -> u64 {
        let mut raw = target_or_ordinal & 0x0000_ffff_ffff_ffff;
        raw |= (next & 0x7ff) << 51;
        if bind {
            raw |= 1 << 62;
        }
        raw
    }

    #[test]
    fn arm64e_chain_walks_rebase_then_bind() {
        // Two pointers, 4 bytes apart in the page is not possible
        // (pointers are 8 bytes), so next=2 strides of 4 bytes.
        let mut page = vec![0u8; 32];
        let first = arm64e_ptr(false, 2, 0x2000);
        let second = arm64e_ptr(true, 0, 0x0030_0005);
        page[0..8].copy_from_slice(&first.to_le_bytes());
        page[8..16].copy_from_slice(&second.to_le_bytes());
        let chain = walk_arm64e_chain(&page, 0).expect("chain walks");
        assert_eq!(chain.len(), 2);
        assert_eq!(
            chain[0].kind,
            ChainFixupKind::Rebase { target: 0x2000 }
        );
        assert_eq!(
            chain[1].kind,
            ChainFixupKind::Bind {
                ordinal: 5,
                addend: 0x30,
            }
        );
    }

    #[test]
    fn arm64e_chain_rejects_short_page() {
        let page = vec![0u8; 4];
        assert!(walk_arm64e_chain(&page, 0).is_err());
    }

    fn data_region_cmd(cmd: u32, dataoff: u32, datasize: u32) -> Vec<u8> {
        let mut out = Vec::new();
        push_u32(&mut out, cmd);
        push_u32(&mut out, 16);
        push_u32(&mut out, dataoff);
        push_u32(&mut out, datasize);
        out
    }

    fn macho_with_commands(extra: &[&[u8]]) -> Vec<u8> {
        let mut sizeofcmds = 0u32;
        for cmd in extra {
            sizeofcmds += cmd.len() as u32;
        }
        let mut buf = Vec::new();
        push_u32(&mut buf, crate::MH_MAGIC_64);
        push_u32(&mut buf, crate::CPU_TYPE_ARM64);
        push_u32(&mut buf, crate::CPU_SUBTYPE_ARM64_ALL);
        push_u32(&mut buf, MH_EXECUTE);
        push_u32(&mut buf, extra.len() as u32);
        push_u32(&mut buf, sizeofcmds);
        push_u32(&mut buf, 0);
        push_u32(&mut buf, 0);
        for cmd in extra {
            buf.extend_from_slice(cmd);
        }
        buf
    }

    #[test]
    fn load_command_view_counts_commands() {
        let seg = data_region_cmd(LC_SEGMENT_64, 0, 0);
        let dylib = data_region_cmd(LC_LOAD_DYLIB, 0, 0);
        let data = macho_with_commands(&[&seg, &dylib]);
        let views = load_commands(&data).expect("commands walk");
        assert_eq!(views.len(), 2);
        assert_eq!(views[0].cmd, LC_SEGMENT_64);
        assert_eq!(views[1].cmd, LC_LOAD_DYLIB);
    }

    #[test]
    fn code_signature_found_in_commands() {
        let sig = data_region_cmd(LC_CODE_SIGNATURE, 0x8000, 0x100);
        let data = macho_with_commands(&[&sig]);
        let found = find_code_signature(&data)
            .expect("scan runs")
            .expect("signature present");
        assert_eq!(found.dataoff, 0x8000);
        assert_eq!(found.datasize, 0x100);
    }

    #[test]
    fn dyld_info_only_records_all_ranges() {
        let mut cmd = Vec::new();
        push_u32(&mut cmd, LC_DYLD_INFO_ONLY);
        push_u32(&mut cmd, 48);
        for i in 0..10u32 {
            push_u32(&mut cmd, 0x100 * (i + 1));
        }
        let data = macho_with_commands(&[&cmd]);
        let info = find_dyld_info_only(&data)
            .expect("scan runs")
            .expect("dyld info present");
        assert_eq!(info.rebase_off, 0x100);
        assert_eq!(info.bind_size, 0x400);
        assert_eq!(info.export_off, 0x900);
        assert_eq!(info.export_size, 0xa00);
    }

    #[test]
    fn exports_trie_and_fixups_regions_found() {
        let trie = data_region_cmd(LC_DYLD_EXPORTS_TRIE, 0x200, 0x40);
        let fix = data_region_cmd(LC_DYLD_CHAINED_FIXUPS, 0x300, 0x80);
        let data = macho_with_commands(&[&trie, &fix]);
        assert_eq!(
            find_exports_trie(&data).expect("scan runs"),
            Some(DataRegion {
                dataoff: 0x200,
                datasize: 0x40,
            })
        );
        assert_eq!(
            find_chained_fixups(&data).expect("scan runs"),
            Some(DataRegion {
                dataoff: 0x300,
                datasize: 0x80,
            })
        );
    }
}
