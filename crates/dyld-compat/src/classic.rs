//! Classic dyld opcode streams: the rebase, bind, weak-bind, and
//! lazy-bind programs in `LC_DYLD_INFO` / `LC_DYLD_INFO_ONLY`.
//!
//! Opcode values follow `mach-o/loader.h`. The interpreter
//! patches a copy of the file bytes, like
//! `apply_fixups_to_file` does for chained fixups: rebase
//! entries gain the slide, bind entries resolve through the
//! caller's resolver. Lazy binds bind eagerly; the guest never
//! reaches `dyld_stub_binder` for a symbol bound here. A weak
//! import that does not resolve binds to 0, matching dyld. A
//! strong import that does not resolve is collected in the
//! report and its slot is left untouched, so the caller sees
//! every missing symbol at once instead of the first one.

use macho_parser::MachOImage;

use crate::{read_uleb128, DyldError, FixupKind};

/// One fixup applied by the classic opcode interpreter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassicFixup {
    /// Offset of the patched slot in the file bytes.
    pub file_offset: u64,
    /// Guest address of the patched slot (segment vmaddr + offset,
    /// before the slide).
    pub guest_addr: u64,
    pub kind: FixupKind,
    /// Value written at the slot.
    pub value: u64,
    /// Import name for binds; `None` for rebases.
    pub symbol: Option<String>,
}

/// The outcome of one classic fixup pass.
#[derive(Debug, Default)]
pub struct ClassicBindReport {
    pub applied: Vec<ClassicFixup>,
    /// Every import name that bound to a nonzero address, in
    /// first-bind order, without duplicates.
    pub bound_symbols: Vec<String>,
    /// Weak imports that did not resolve and bound to 0.
    pub weak_unresolved: Vec<String>,
    /// Strong imports that did not resolve. Their slots keep
    /// their file bytes; the caller must treat a non-empty list
    /// as a failed bind.
    pub unresolved: Vec<String>,
}

const REBASE_TYPE_POINTER: u64 = 1;
const BIND_TYPE_POINTER: u64 = 1;
const BIND_SYMBOL_FLAGS_WEAK_IMPORT: u64 = 0x1;
/// `BIND_SPECIAL_DYLIB_WEAK_LOOKUP`.
const SPECIAL_WEAK_LOOKUP: i64 = -3;

/// Read a SLEB128 value, advancing `pos`.
fn read_sleb128(data: &[u8], pos: &mut usize) -> Result<i64, DyldError> {
    let mut result: i64 = 0;
    let mut shift = 0u32;
    loop {
        let byte = *data.get(*pos).ok_or(DyldError::Truncated {
            field: "sleb128",
            offset: *pos,
        })?;
        *pos += 1;
        result |= ((byte & 0x7f) as i64) << shift;
        shift += 7;
        if byte & 0x80 == 0 {
            if shift < 64 && byte & 0x40 != 0 {
                result |= -1i64 << shift;
            }
            return Ok(result);
        }
        if shift >= 64 {
            return Err(DyldError::InvalidUleb {
                field: "sleb128",
                offset: *pos,
            });
        }
    }
}

/// Segment bookkeeping for patching: file offset of a
/// (segment index, segment offset) pair, bounds-checked against
/// the segment's file-backed bytes.
struct Patcher<'a> {
    image: &'a MachOImage,
    bytes: Vec<u8>,
}

impl Patcher<'_> {
    fn slot_file_offset(&self, seg_index: usize, seg_offset: u64) -> Result<u64, DyldError> {
        let seg = self.image.segments.get(seg_index).ok_or(
            DyldError::InvalidFixups {
                field: "segment index out of range",
                offset: seg_index,
            },
        )?;
        if seg_offset % 8 != 0 {
            return Err(DyldError::InvalidFixups {
                field: "fixup offset is not 8-byte aligned",
                offset: seg_offset as usize,
            });
        }
        if seg_offset.checked_add(8).is_none_or(|end| end > seg.filesize) {
            return Err(DyldError::InvalidFixups {
                field: "fixup target is outside the segment file bytes",
                offset: seg_offset as usize,
            });
        }
        seg.fileoff
            .checked_add(seg_offset)
            .ok_or(DyldError::InvalidFixups {
                field: "fixup file offset overflow",
                offset: seg_offset as usize,
            })
    }

    fn guest_addr(&self, seg_index: usize, seg_offset: u64) -> u64 {
        self.image
            .segments
            .get(seg_index)
            .map(|s| s.vmaddr.wrapping_add(seg_offset))
            .unwrap_or(0)
    }

    fn read_u64(&self, file_offset: u64) -> Result<u64, DyldError> {
        let off = file_offset as usize;
        let raw = self
            .bytes
            .get(off..off + 8)
            .ok_or(DyldError::Truncated {
                field: "fixup slot",
                offset: off,
            })?;
        Ok(u64::from_le_bytes(raw.try_into().unwrap()))
    }

    fn write_u64(&mut self, file_offset: u64, value: u64) -> Result<(), DyldError> {
        let off = file_offset as usize;
        let slot = self
            .bytes
            .get_mut(off..off + 8)
            .ok_or(DyldError::Truncated {
                field: "fixup slot",
                offset: off,
            })?;
        slot.copy_from_slice(&value.to_le_bytes());
        Ok(())
    }
}

/// Apply an image's classic dyld-info fixups to a copy of its
/// file bytes and return the patched bytes with a report.
/// `resolver` receives the import name and its library ordinal
/// (1-based into the image's dependency list; 0 and negative
/// values are the special ordinals) and returns the runtime
/// address to bind, or `None` when the import does not resolve.
/// An image with no `LC_DYLD_INFO_ONLY` command comes back
/// unchanged with an empty report.
pub fn apply_dyld_info_fixups(
    image: &MachOImage,
    file: &[u8],
    slide: u64,
    resolver: &dyn Fn(&str, i64, bool) -> Option<u64>,
) -> Result<(Vec<u8>, ClassicBindReport), DyldError> {
    let mut patcher = Patcher {
        image,
        bytes: file.to_vec(),
    };
    let mut report = ClassicBindReport::default();
    let Some(info) = &image.dyld_info else {
        return Ok((patcher.bytes, report));
    };
    let stream = |off: u32, size: u32| -> Result<&[u8], DyldError> {
        let start = off as usize;
        let end = start.checked_add(size as usize).ok_or(DyldError::Truncated {
            field: "dyld opcode stream",
            offset: start,
        })?;
        file.get(start..end).ok_or(DyldError::Truncated {
            field: "dyld opcode stream",
            offset: start,
        })
    };
    run_rebase_stream(
        stream(info.rebase_offset, info.rebase_size)?,
        slide,
        &mut patcher,
        &mut report,
    )?;
    run_bind_stream(
        stream(info.bind_offset, info.bind_size)?,
        false,
        false,
        resolver,
        &mut patcher,
        &mut report,
    )?;
    run_bind_stream(
        stream(info.weak_bind_offset, info.weak_bind_size)?,
        true,
        false,
        resolver,
        &mut patcher,
        &mut report,
    )?;
    run_bind_stream(
        stream(info.lazy_bind_offset, info.lazy_bind_size)?,
        false,
        true,
        resolver,
        &mut patcher,
        &mut report,
    )?;
    Ok((patcher.bytes, report))
}

fn run_rebase_stream(
    stream: &[u8],
    slide: u64,
    patcher: &mut Patcher,
    report: &mut ClassicBindReport,
) -> Result<(), DyldError> {
    let mut pos = 0usize;
    let mut seg_index = 0usize;
    let mut seg_offset: u64 = 0;
    let mut rebase_type = REBASE_TYPE_POINTER;
    let do_rebase = |patcher: &mut Patcher,
                     report: &mut ClassicBindReport,
                     seg_index: usize,
                     seg_offset: u64,
                     rebase_type: u64|
     -> Result<(), DyldError> {
        if rebase_type != REBASE_TYPE_POINTER {
            return Err(DyldError::NotImplemented(
                "classic rebase type other than REBASE_TYPE_POINTER",
            ));
        }
        let file_offset = patcher.slot_file_offset(seg_index, seg_offset)?;
        let current = patcher.read_u64(file_offset)?;
        // Classic rebases carry no auth metadata; the written
        // pointer is the stripped canonical address.
        let value = guest_memory::pac::strip_pac(current.checked_add(slide).ok_or(
            DyldError::InvalidPointer {
                offset: file_offset,
                value: current,
            },
        )?);
        patcher.write_u64(file_offset, value)?;
        report.applied.push(ClassicFixup {
            file_offset,
            guest_addr: patcher.guest_addr(seg_index, seg_offset),
            kind: FixupKind::Rebase,
            value,
            symbol: None,
        });
        Ok(())
    };
    while pos < stream.len() {
        let byte = stream[pos];
        pos += 1;
        let opcode = byte & 0xf0;
        let imm = (byte & 0x0f) as u64;
        match opcode {
            0x00 => break, // DONE
            0x10 => rebase_type = imm, // SET_TYPE_IMM
            0x20 => {
                // SET_SEGMENT_AND_OFFSET_ULEB
                seg_index = imm as usize;
                seg_offset = read_uleb128(stream, &mut pos)?;
            }
            0x30 => {
                // ADD_ADDR_ULEB
                seg_offset = seg_offset.wrapping_add(read_uleb128(stream, &mut pos)?);
            }
            0x40 => {
                // ADD_ADDR_IMM_SCALED
                seg_offset = seg_offset.wrapping_add(imm * 8);
            }
            0x50 => {
                // DO_REBASE_IMM_TIMES
                for _ in 0..imm {
                    do_rebase(patcher, report, seg_index, seg_offset, rebase_type)?;
                    seg_offset = seg_offset.wrapping_add(8);
                }
            }
            0x60 => {
                // DO_REBASE_ULEB_TIMES
                let count = read_uleb128(stream, &mut pos)?;
                for _ in 0..count {
                    do_rebase(patcher, report, seg_index, seg_offset, rebase_type)?;
                    seg_offset = seg_offset.wrapping_add(8);
                }
            }
            0x70 => {
                // DO_REBASE_ADD_ADDR_ULEB
                do_rebase(patcher, report, seg_index, seg_offset, rebase_type)?;
                seg_offset = seg_offset
                    .wrapping_add(8)
                    .wrapping_add(read_uleb128(stream, &mut pos)?);
            }
            0x80 => {
                // DO_REBASE_ULEB_TIMES_SKIPPING_ULEB
                let count = read_uleb128(stream, &mut pos)?;
                let skip = read_uleb128(stream, &mut pos)?;
                for _ in 0..count {
                    do_rebase(patcher, report, seg_index, seg_offset, rebase_type)?;
                    seg_offset = seg_offset.wrapping_add(8).wrapping_add(skip);
                }
            }
            _ => {
                return Err(DyldError::InvalidFixups {
                    field: "unknown rebase opcode",
                    offset: pos - 1,
                })
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_bind_stream(
    stream: &[u8],
    weak_stream: bool,
    lazy_stream: bool,
    resolver: &dyn Fn(&str, i64, bool) -> Option<u64>,
    patcher: &mut Patcher,
    report: &mut ClassicBindReport,
) -> Result<(), DyldError> {
    let mut pos = 0usize;
    let mut seg_index = 0usize;
    let mut seg_offset: u64 = 0;
    let mut bind_type = BIND_TYPE_POINTER;
    let mut symbol = String::new();
    let mut symbol_flags: u64 = 0;
    let mut lib_ordinal: i64 = 0;
    let mut addend: i64 = 0;

    // One bind at the current segment/offset. Returns the value
    // written, or `None` when a strong import did not resolve
    // (the slot keeps its file bytes).
    let do_bind = |patcher: &mut Patcher,
                   report: &mut ClassicBindReport,
                   seg_index: usize,
                   seg_offset: u64,
                   symbol: &str,
                   symbol_flags: u64,
                   lib_ordinal: i64,
                   addend: i64,
                   bind_type: u64|
     -> Result<Option<u64>, DyldError> {
        if bind_type != BIND_TYPE_POINTER {
            return Err(DyldError::NotImplemented(
                "classic bind type other than BIND_TYPE_POINTER",
            ));
        }
        if symbol.is_empty() {
            return Err(DyldError::InvalidFixups {
                field: "bind with no symbol set",
                offset: seg_offset as usize,
            });
        }
        let weak = weak_stream
            || symbol_flags & BIND_SYMBOL_FLAGS_WEAK_IMPORT != 0
            || lib_ordinal == SPECIAL_WEAK_LOOKUP;
        let file_offset = patcher.slot_file_offset(seg_index, seg_offset)?;
        let resolved = resolver(symbol, lib_ordinal, weak);
        let value = match resolved {
            Some(target) => {
                if !report.bound_symbols.iter().any(|s| s == symbol) {
                    report.bound_symbols.push(symbol.to_string());
                }
                // Host-resolved targets are embedded stripped:
                // guest code calls through the slot as a raw
                // integer.
                guest_memory::pac::strip_pac(
                    (target as i64)
                        .checked_add(addend)
                        .ok_or(DyldError::InvalidPointer {
                            offset: file_offset,
                            value: target,
                        })? as u64,
                )
            }
            None if weak => {
                if !report.weak_unresolved.iter().any(|s| s == symbol) {
                    report.weak_unresolved.push(symbol.to_string());
                }
                0
            }
            None => {
                if !report.unresolved.iter().any(|s| s == symbol) {
                    report.unresolved.push(symbol.to_string());
                }
                return Ok(None);
            }
        };
        patcher.write_u64(file_offset, value)?;
        report.applied.push(ClassicFixup {
            file_offset,
            guest_addr: patcher.guest_addr(seg_index, seg_offset),
            kind: FixupKind::Bind,
            value,
            symbol: Some(symbol.to_string()),
        });
        Ok(Some(value))
    };

    while pos < stream.len() {
        let byte = stream[pos];
        pos += 1;
        let opcode = byte & 0xf0;
        let imm = (byte & 0x0f) as u64;
        match opcode {
            0x00 => {
                // DONE. In the lazy stream it ends one lazy
                // binding; the next entry sets its own symbol,
                // ordinal, and segment/offset.
                if lazy_stream {
                    symbol.clear();
                    symbol_flags = 0;
                    lib_ordinal = 0;
                    addend = 0;
                    continue;
                }
                break;
            }
            0x10 => lib_ordinal = imm as i64, // SET_DYLIB_ORDINAL_IMM
            0x20 => {
                // SET_DYLIB_ORDINAL_ULEB
                lib_ordinal = read_uleb128(stream, &mut pos)? as i64;
            }
            0x30 => {
                // SET_DYLIB_SPECIAL_IMM: 0 is SELF, otherwise a
                // negative special ordinal (-1 main executable,
                // -2 flat lookup, -3 weak lookup).
                lib_ordinal = if imm == 0 { 0 } else { imm as i64 - 16 };
            }
            0x40 => {
                // SET_SYMBOL_TRAILING_FLAGS_IMM
                symbol_flags = imm;
                let start = pos;
                let end = stream[start..]
                    .iter()
                    .position(|&b| b == 0)
                    .map(|p| start + p)
                    .ok_or(DyldError::Truncated {
                        field: "bind symbol name",
                        offset: start,
                    })?;
                symbol = String::from_utf8_lossy(&stream[start..end]).into_owned();
                pos = end + 1;
            }
            0x50 => bind_type = imm, // SET_TYPE_IMM
            0x60 => addend = read_sleb128(stream, &mut pos)?, // SET_ADDEND_SLEB
            0x70 => {
                // SET_SEGMENT_AND_OFFSET_ULEB
                seg_index = imm as usize;
                seg_offset = read_uleb128(stream, &mut pos)?;
            }
            0x80 => {
                // ADD_ADDR_ULEB
                seg_offset = seg_offset.wrapping_add(read_uleb128(stream, &mut pos)?);
            }
            0x90 => {
                // DO_BIND
                do_bind(
                    patcher,
                    report,
                    seg_index,
                    seg_offset,
                    &symbol,
                    symbol_flags,
                    lib_ordinal,
                    addend,
                    bind_type,
                )?;
                seg_offset = seg_offset.wrapping_add(8);
            }
            0xa0 => {
                // DO_BIND_ADD_ADDR_ULEB
                do_bind(
                    patcher,
                    report,
                    seg_index,
                    seg_offset,
                    &symbol,
                    symbol_flags,
                    lib_ordinal,
                    addend,
                    bind_type,
                )?;
                seg_offset = seg_offset
                    .wrapping_add(8)
                    .wrapping_add(read_uleb128(stream, &mut pos)?);
            }
            0xb0 => {
                // DO_BIND_ADD_ADDR_IMM_SCALED
                do_bind(
                    patcher,
                    report,
                    seg_index,
                    seg_offset,
                    &symbol,
                    symbol_flags,
                    lib_ordinal,
                    addend,
                    bind_type,
                )?;
                seg_offset = seg_offset.wrapping_add(8).wrapping_add(imm * 8);
            }
            0xc0 => {
                // DO_BIND_ULEB_TIMES_SKIPPING_ULEB
                let count = read_uleb128(stream, &mut pos)?;
                let skip = read_uleb128(stream, &mut pos)?;
                for _ in 0..count {
                    do_bind(
                        patcher,
                        report,
                        seg_index,
                        seg_offset,
                        &symbol,
                        symbol_flags,
                        lib_ordinal,
                        addend,
                        bind_type,
                    )?;
                    seg_offset = seg_offset.wrapping_add(8).wrapping_add(skip);
                }
            }
            _ => {
                return Err(DyldError::InvalidFixups {
                    field: "unknown bind opcode",
                    offset: pos - 1,
                })
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use macho_parser::{DyldInfo, Segment};

    /// A two-segment image: __TEXT (index 0, no file-backed
    /// slots the tests patch) and __DATA (index 1) at file
    /// offset 0x100 with 0x40 bytes of slots. The opcode streams
    /// sit at 0x200.
    fn test_image(rebase: &[u8], bind: &[u8], weak: &[u8], lazy: &[u8]) -> (MachOImage, Vec<u8>) {
        let mut file = vec![0u8; 0x400];
        // __DATA slots: preferred pointers the rebase stream slides.
        for i in 0..8 {
            let v = 0x1000_0000u64 + (i as u64) * 8;
            file[0x100 + i * 8..0x100 + i * 8 + 8].copy_from_slice(&v.to_le_bytes());
        }
        let mut put = |off: usize, stream: &[u8]| {
            file[off..off + stream.len()].copy_from_slice(stream);
            (off as u32, stream.len() as u32)
        };
        let (rebase_off, rebase_size) = put(0x200, rebase);
        let (bind_off, bind_size) = put(0x240, bind);
        let (weak_off, weak_size) = put(0x2c0, weak);
        let (lazy_off, lazy_size) = put(0x300, lazy);
        let segment = |name: &str, vmaddr: u64, fileoff: u64, filesize: u64| Segment {
            name: name.to_string(),
            vmaddr,
            vmsize: filesize,
            fileoff,
            filesize,
            maxprot: 7,
            initprot: 5,
            flags: 0,
            sections: Vec::new(),
        };
        let image = MachOImage {
            architecture: macho_parser::Architecture::Arm64,
            file_type: macho_parser::FileType::Execute,
            flags: 0,
            segments: vec![
                segment("__TEXT", 0x1000_0000, 0, 0x100),
                segment("__DATA", 0x1000_4000, 0x100, 0x40),
            ],
            dependencies: Vec::new(),
            install_name: None,
            rpaths: Vec::new(),
            exports_trie: None,
            chained_fixups: None,
            dyld_info: Some(DyldInfo {
                rebase_offset: rebase_off,
                rebase_size,
                bind_offset: bind_off,
                bind_size,
                weak_bind_offset: weak_off,
                weak_bind_size: weak_size,
                lazy_bind_offset: lazy_off,
                lazy_bind_size: lazy_size,
                export_offset: 0,
                export_size: 0,
            }),
            symtab: None,
            entry_offset: Some(0),
            uuid: None,
            build_platform: None,
            encryption_info: None,
            load_command_kinds: Vec::new(),
        };
        (image, file)
    }

    fn slot(bytes: &[u8], index: usize) -> u64 {
        let off = 0x100 + index * 8;
        u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap())
    }

    #[test]
    fn rebase_adds_the_slide() {
        // SET_TYPE 1; SET_SEGMENT seg=1 off=0; DO_REBASE_IMM_TIMES 2;
        // ADD_ADDR_IMM_SCALED 1 (skip one slot); DO_REBASE_ADD_ADDR_ULEB 0; DONE
        let rebase = [0x11, 0x21, 0x00, 0x52, 0x41, 0x70, 0x00, 0x00];
        let (image, file) = test_image(&rebase, &[], &[], &[]);
        let (patched, report) =
            apply_dyld_info_fixups(&image, &file, 0x4000, &|_, _, _| None).unwrap();
        assert_eq!(slot(&patched, 0), 0x1000_4000);
        assert_eq!(slot(&patched, 1), 0x1000_4008);
        assert_eq!(slot(&patched, 2), 0x1000_0010, "skipped slot keeps its bytes");
        assert_eq!(slot(&patched, 3), 0x1000_4018);
        assert_eq!(report.applied.len(), 3);
        assert!(report.applied.iter().all(|f| f.kind == FixupKind::Rebase));
    }

    #[test]
    fn rebase_skipping_walks_strided_slots() {
        // SET_SEGMENT seg=1 off=0; DO_REBASE_ULEB_TIMES_SKIPPING count=3 skip=8; DONE
        let rebase = [0x21, 0x00, 0x80, 0x03, 0x08, 0x00];
        let (image, file) = test_image(&rebase, &[], &[], &[]);
        let (patched, _) = apply_dyld_info_fixups(&image, &file, 0x100, &|_, _, _| None).unwrap();
        assert_eq!(slot(&patched, 0), 0x1000_0100);
        assert_eq!(slot(&patched, 1), 0x1000_0008);
        assert_eq!(slot(&patched, 2), 0x1000_0110);
        assert_eq!(slot(&patched, 4), 0x1000_0120);
    }

    #[test]
    fn bind_resolves_through_the_resolver() {
        // SET_SYMBOL _foo; SET_TYPE 1; SET_DYLIB_ORDINAL_IMM 2;
        // SET_SEGMENT seg=1 off=0x10; DO_BIND; DONE
        let mut bind = vec![0x40];
        bind.extend_from_slice(b"_foo\0");
        bind.extend_from_slice(&[0x51, 0x12, 0x71, 0x10, 0x90, 0x00]);
        let (image, file) = test_image(&[], &bind, &[], &[]);
        let resolver = |name: &str, ordinal: i64, _weak: bool| {
            assert_eq!(ordinal, 2);
            (name == "_foo").then_some(0xdead_0000)
        };
        let (patched, report) = apply_dyld_info_fixups(&image, &file, 0, &resolver).unwrap();
        assert_eq!(slot(&patched, 2), 0xdead_0000);
        assert_eq!(report.bound_symbols, vec!["_foo".to_string()]);
        assert!(report.unresolved.is_empty());
        assert_eq!(report.applied[0].symbol.as_deref(), Some("_foo"));
        assert_eq!(report.applied[0].guest_addr, 0x1000_4010);
    }

    #[test]
    fn bind_addend_and_scaled_repeat() {
        // SET_SYMBOL _bar; SET_ADDEND_SLEB -8 (0x78); SET_SEGMENT seg=1 off=0;
        // DO_BIND_ADD_ADDR_IMM_SCALED 1; DO_BIND; DONE
        let mut bind = vec![0x40];
        bind.extend_from_slice(b"_bar\0");
        bind.extend_from_slice(&[0x60, 0x78, 0x71, 0x00, 0xb1, 0x90, 0x00]);
        let (image, file) = test_image(&[], &bind, &[], &[]);
        let (patched, report) =
            apply_dyld_info_fixups(&image, &file, 0, &|_, _, _| Some(0x1000)).unwrap();
        assert_eq!(slot(&patched, 0), 0x0ff8);
        assert_eq!(slot(&patched, 1), 0x1000_0008, "scaled skip leaves slot 1");
        assert_eq!(slot(&patched, 2), 0x0ff8);
        assert_eq!(report.applied.len(), 2);
    }

    #[test]
    fn unresolved_strong_import_is_collected_not_fatal() {
        let mut bind = vec![0x40];
        bind.extend_from_slice(b"_missing\0");
        bind.extend_from_slice(&[0x71, 0x00, 0x90, 0x00]);
        let (image, file) = test_image(&[], &bind, &[], &[]);
        let (patched, report) =
            apply_dyld_info_fixups(&image, &file, 0, &|_, _, _| None).unwrap();
        assert_eq!(report.unresolved, vec!["_missing".to_string()]);
        assert_eq!(slot(&patched, 0), 0x1000_0000, "slot keeps its file bytes");
        assert!(report.applied.is_empty());
    }

    #[test]
    fn weak_import_binds_to_zero() {
        // Weak stream: SET_SYMBOL _maybe; SET_SEGMENT seg=1 off=8; DO_BIND; DONE
        let mut weak = vec![0x40];
        weak.extend_from_slice(b"_maybe\0");
        weak.extend_from_slice(&[0x71, 0x08, 0x90, 0x00]);
        let (image, file) = test_image(&[], &[], &weak, &[]);
        let (patched, report) =
            apply_dyld_info_fixups(&image, &file, 0, &|_, _, _| None).unwrap();
        assert_eq!(slot(&patched, 1), 0);
        assert_eq!(report.weak_unresolved, vec!["_maybe".to_string()]);
        assert!(report.unresolved.is_empty());
    }

    #[test]
    fn weak_flag_in_bind_stream_binds_to_zero() {
        // SET_SYMBOL flags=1 (weak import) _maybe; SET_SEGMENT seg=1 off=0; DO_BIND; DONE
        let mut bind = vec![0x41];
        bind.extend_from_slice(b"_maybe\0");
        bind.extend_from_slice(&[0x71, 0x00, 0x90, 0x00]);
        let (image, file) = test_image(&[], &bind, &[], &[]);
        let (patched, report) =
            apply_dyld_info_fixups(&image, &file, 0, &|_, _, _| None).unwrap();
        assert_eq!(slot(&patched, 0), 0);
        assert_eq!(report.weak_unresolved, vec!["_maybe".to_string()]);
    }

    #[test]
    fn lazy_stream_binds_eagerly_across_done() {
        // Entry 1: SET_SEGMENT seg=1 off=0; SET_DYLIB_ORDINAL_IMM 4;
        // SET_SYMBOL _a; DO_BIND; DONE. Entry 2: SET_SEGMENT seg=1 off=8;
        // SET_DYLIB_ORDINAL_IMM 1; SET_SYMBOL _b; DO_BIND; DONE.
        let mut lazy = vec![0x71, 0x00, 0x14, 0x40];
        lazy.extend_from_slice(b"_a\0");
        lazy.extend_from_slice(&[0x90, 0x00, 0x71, 0x08, 0x11, 0x40]);
        lazy.extend_from_slice(b"_b\0");
        lazy.extend_from_slice(&[0x90, 0x00]);
        let (image, file) = test_image(&[], &[], &[], &lazy);
        let resolver = |name: &str, ordinal: i64, _weak: bool| match (name, ordinal) {
            ("_a", 4) => Some(0xa000),
            ("_b", 1) => Some(0xb000),
            _ => None,
        };
        let (patched, report) = apply_dyld_info_fixups(&image, &file, 0, &resolver).unwrap();
        assert_eq!(slot(&patched, 0), 0xa000);
        assert_eq!(slot(&patched, 1), 0xb000);
        assert_eq!(report.bound_symbols.len(), 2);
    }

    #[test]
    fn special_ordinal_weak_lookup_binds_to_zero() {
        // SET_DYLIB_SPECIAL_IMM 13 (weak lookup, -3); SET_SYMBOL _maybe;
        // SET_SEGMENT seg=1 off=0; DO_BIND; DONE
        let mut bind = vec![0x3d, 0x40];
        bind.extend_from_slice(b"_maybe\0");
        bind.extend_from_slice(&[0x71, 0x00, 0x90, 0x00]);
        let (image, file) = test_image(&[], &bind, &[], &[]);
        let (patched, report) =
            apply_dyld_info_fixups(&image, &file, 0, &|_, _, _| None).unwrap();
        assert_eq!(slot(&patched, 0), 0);
        assert_eq!(report.weak_unresolved, vec!["_maybe".to_string()]);
    }

    #[test]
    fn bind_outside_segment_file_bytes_is_an_error() {
        let mut bind = vec![0x40];
        bind.extend_from_slice(b"_foo\0");
        // Segment 1 has 0x40 file bytes; offset 0x40 is past them.
        bind.extend_from_slice(&[0x71, 0x40, 0x90, 0x00]);
        let (image, file) = test_image(&[], &bind, &[], &[]);
        let err = apply_dyld_info_fixups(&image, &file, 0, &|_, _, _| Some(1)).unwrap_err();
        assert!(matches!(err, DyldError::InvalidFixups { .. }));
    }

    #[test]
    fn unknown_opcode_is_an_error() {
        let (image, file) = test_image(&[0x90], &[], &[], &[]);
        let err = apply_dyld_info_fixups(&image, &file, 0, &|_, _, _| None).unwrap_err();
        assert!(matches!(err, DyldError::InvalidFixups { .. }));
    }

    #[test]
    fn image_without_dyld_info_is_unchanged() {
        let (mut image, file) = test_image(&[], &[], &[], &[]);
        image.dyld_info = None;
        let (patched, report) =
            apply_dyld_info_fixups(&image, &file, 0x4000, &|_, _, _| None).unwrap();
        assert_eq!(patched, file);
        assert!(report.applied.is_empty());
    }
}
