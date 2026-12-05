//! Mach-O loader round 14: strict `LC_NOTE` command
//! parsing, segment protection validation, arm64
//! relocation validation, and section-content checks.
//!
//! Round 9 audits `LC_NOTE` over a whole image and collects
//! every defect it can still judge. The loader path needs
//! the opposite contract: parse the note commands strictly
//! and refuse the image on the first defect, because a
//! note payload range that escapes the file or overlaps
//! another payload cannot be handed to a consumer safely.
//! `parse_notes14` walks a raw load-command stream, checks
//! each `LC_NOTE` command's size, owner field, and payload
//! range, and returns the notes in command order with
//! payload access into the image bytes.
//!
//! Segment protections decide what guest code may do with
//! mapped memory, so `validate_protections14` checks the
//! invariants the mapper relies on: no segment is both
//! writable and executable, initial protection never
//! exceeds maximum protection, `__TEXT` is read-execute,
//! `__DATA` is read-write, `__LINKEDIT` is read-only,
//! section flags agree with their segment's protection,
//! zerofill sections carry no file bytes, virtual ranges
//! do not overlap, and virtual addresses stay congruent
//! with file offsets modulo the page size.
//!
//! Relocation entries in object files and prelinked images
//! rewrite instruction fields at load time;
//! `parse_relocations14` decodes the 8-byte entries and
//! `validate_relocations14` checks arm64 relocation types,
//! `ADDEND` pairing, per-type length consistency, address
//! bounds, and external symbol indexes before any write
//! is planned. Section-content checks close the round:
//! module initializer pointers must land in executable
//! segments and C-string literal sections must terminate
//! every string.

/// `LC_NOTE` load command type.
pub const LC_NOTE14: u32 = 0x31;

/// Byte size of an `LC_NOTE` command: cmd, cmdsize,
/// 16-byte owner, offset, size.
pub const NOTE_CMD_SIZE14: usize = 40;

/// One parsed `LC_NOTE` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note14 {
    /// Data owner string (printable ASCII, padding removed).
    pub owner: String,
    /// File offset of the note payload.
    pub offset: u64,
    /// Payload size in bytes.
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteError14 {
    /// The command stream ended inside a command header.
    TruncatedCommand { at: usize },
    /// A command declared a size below the 8-byte header
    /// or running past the stream.
    BadCommandSize { at: usize, cmdsize: u32 },
    /// An `LC_NOTE` command whose size is not 40.
    BadNoteSize { at: usize, cmdsize: u32 },
    /// The owner field holds a non-printable byte.
    NonPrintableOwner { at: usize, byte: u8 },
    /// Nonzero bytes after the owner's first NUL.
    OwnerPaddingJunk { at: usize },
    /// The owner field is empty.
    EmptyOwner { at: usize },
    /// The payload range escapes the file.
    PayloadOutsideFile { offset: u64, size: u64, file_size: u64 },
    /// Two note payloads overlap.
    OverlappingPayloads { first: usize, second: usize },
    /// Offset plus size overflowed.
    PayloadOverflow { offset: u64, size: u64 },
}

fn read_u32_le14(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn read_u64_le14(bytes: &[u8], at: usize) -> u64 {
    let mut buf = [0u8; 8];
    buf.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(buf)
}

/// Parse `LC_NOTE` commands strictly from a raw
/// load-command stream. Non-note commands are skipped by
/// their declared size; the first defect refuses the
/// whole parse.
pub fn parse_notes14(cmds: &[u8], file_size: u64) -> Result<Vec<Note14>, NoteError14> {
    let mut notes = Vec::new();
    let mut at = 0usize;
    while at < cmds.len() {
        if cmds.len() - at < 8 {
            return Err(NoteError14::TruncatedCommand { at });
        }
        let cmd = read_u32_le14(cmds, at);
        let cmdsize = read_u32_le14(cmds, at + 4);
        if cmdsize < 8 || at + cmdsize as usize > cmds.len() {
            return Err(NoteError14::BadCommandSize { at, cmdsize });
        }
        if cmd == LC_NOTE14 {
            if cmdsize as usize != NOTE_CMD_SIZE14 {
                return Err(NoteError14::BadNoteSize { at, cmdsize });
            }
            let owner_bytes = &cmds[at + 8..at + 24];
            let mut owner = String::new();
            let mut seen_nul = false;
            for &b in owner_bytes {
                if seen_nul {
                    if b != 0 {
                        return Err(NoteError14::OwnerPaddingJunk { at });
                    }
                } else if b == 0 {
                    seen_nul = true;
                } else if !(0x20..0x7f).contains(&b) {
                    return Err(NoteError14::NonPrintableOwner { at, byte: b });
                } else {
                    owner.push(b as char);
                }
            }
            if owner.is_empty() {
                return Err(NoteError14::EmptyOwner { at });
            }
            let offset = read_u64_le14(cmds, at + 24);
            let size = read_u64_le14(cmds, at + 32);
            let end = offset
                .checked_add(size)
                .ok_or(NoteError14::PayloadOverflow { offset, size })?;
            if end > file_size {
                return Err(NoteError14::PayloadOutsideFile {
                    offset,
                    size,
                    file_size,
                });
            }
            notes.push(Note14 { owner, offset, size });
        }
        at += cmdsize as usize;
    }
    for i in 0..notes.len() {
        for j in i + 1..notes.len() {
            let a = &notes[i];
            let b = &notes[j];
            if a.offset < b.offset + b.size && b.offset < a.offset + a.size {
                return Err(NoteError14::OverlappingPayloads {
                    first: i,
                    second: j,
                });
            }
        }
    }
    Ok(notes)
}

/// Notes owned by `owner`, in command order.
pub fn notes_by_owner14<'a>(notes: &'a [Note14], owner: &str) -> Vec<&'a Note14> {
    notes.iter().filter(|n| n.owner == owner).collect()
}

/// The payload bytes of a note inside the image, when the
/// range is in bounds.
pub fn note_payload14<'a>(image: &'a [u8], note: &Note14) -> Option<&'a [u8]> {
    let start = usize::try_from(note.offset).ok()?;
    let end = start.checked_add(usize::try_from(note.size).ok()?)?;
    image.get(start..end)
}

/// VM protection bits.
pub const PROT_READ14: u32 = 1;
pub const PROT_WRITE14: u32 = 2;
pub const PROT_EXEC14: u32 = 4;

/// Section type masks (low 8 bits of section flags).
pub const S_ZEROFILL14: u32 = 0x1;
pub const S_CSTRING_LITERALS14: u32 = 0x2;
pub const S_MOD_INIT_FUNC_POINTERS14: u32 = 0x9;

/// Section attribute bits (high bits of section flags).
pub const S_ATTR_PURE_INSTRUCTIONS14: u32 = 0x8000_0000;
pub const S_ATTR_SOME_INSTRUCTIONS14: u32 = 0x0000_0400;

/// One section inside a segment, for protection checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionProt14 {
    pub name: String,
    /// Section flags: type in the low byte, attributes above.
    pub flags: u32,
    pub offset: u32,
    pub size: u64,
}

/// One segment's protection facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentProt14 {
    pub name: String,
    pub vmaddr: u64,
    pub vmsize: u64,
    pub fileoff: u64,
    pub filesize: u64,
    pub maxprot: u32,
    pub initprot: u32,
    pub sections: Vec<SectionProt14>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtIssue14 {
    /// A segment is both writable and executable.
    WriteExecute { segment: String },
    /// Initial protection exceeds maximum protection.
    InitExceedsMax { segment: String },
    /// `__TEXT` is writable or not executable.
    TextProtection { segment: String },
    /// `__DATA` is executable or not writable.
    DataProtection { segment: String },
    /// `__LINKEDIT` is writable or executable.
    LinkeditProtection { segment: String },
    /// An instruction section sits in a non-executable segment.
    InstructionsNotExecutable { segment: String, section: String },
    /// A zerofill section carries a file offset.
    ZerofillHasOffset { segment: String, section: String },
    /// Two segments' virtual ranges overlap.
    OverlappingSegments { first: String, second: String },
    /// `vmaddr` and `fileoff` disagree modulo the page size.
    PageIncongruent { segment: String },
    /// `filesize` exceeds `vmsize`.
    FileExceedsVm { segment: String },
    /// A section's file range escapes its segment's file range.
    SectionEscapesSegment { segment: String, section: String },
}

const PAGE14: u64 = 4096;

/// Validate segment and section protections, collecting
/// every issue.
pub fn validate_protections14(segments: &[SegmentProt14]) -> Vec<ProtIssue14> {
    let mut issues = Vec::new();
    for seg in segments {
        if seg.initprot & PROT_WRITE14 != 0 && seg.initprot & PROT_EXEC14 != 0 {
            issues.push(ProtIssue14::WriteExecute {
                segment: seg.name.clone(),
            });
        }
        if seg.initprot & !seg.maxprot != 0 {
            issues.push(ProtIssue14::InitExceedsMax {
                segment: seg.name.clone(),
            });
        }
        match seg.name.as_str() {
            "__TEXT" => {
                if seg.initprot & PROT_WRITE14 != 0 || seg.initprot & PROT_EXEC14 == 0 {
                    issues.push(ProtIssue14::TextProtection {
                        segment: seg.name.clone(),
                    });
                }
            }
            "__DATA" | "__DATA_CONST" => {
                if seg.initprot & PROT_EXEC14 != 0 || seg.initprot & PROT_WRITE14 == 0 {
                    issues.push(ProtIssue14::DataProtection {
                        segment: seg.name.clone(),
                    });
                }
            }
            "__LINKEDIT" => {
                if seg.initprot & (PROT_WRITE14 | PROT_EXEC14) != 0 {
                    issues.push(ProtIssue14::LinkeditProtection {
                        segment: seg.name.clone(),
                    });
                }
            }
            _ => {}
        }
        if seg.vmaddr % PAGE14 != seg.fileoff % PAGE14 {
            issues.push(ProtIssue14::PageIncongruent {
                segment: seg.name.clone(),
            });
        }
        if seg.filesize > seg.vmsize {
            issues.push(ProtIssue14::FileExceedsVm {
                segment: seg.name.clone(),
            });
        }
        for sec in &seg.sections {
            let has_instructions = sec.flags
                & (S_ATTR_PURE_INSTRUCTIONS14 | S_ATTR_SOME_INSTRUCTIONS14)
                != 0;
            if has_instructions && seg.initprot & PROT_EXEC14 == 0 {
                issues.push(ProtIssue14::InstructionsNotExecutable {
                    segment: seg.name.clone(),
                    section: sec.name.clone(),
                });
            }
            if sec.flags & 0xff == S_ZEROFILL14 && sec.offset != 0 {
                issues.push(ProtIssue14::ZerofillHasOffset {
                    segment: seg.name.clone(),
                    section: sec.name.clone(),
                });
            }
            if sec.flags & 0xff != S_ZEROFILL14 {
                let sec_end = sec.offset as u64 + sec.size;
                if (sec.offset as u64) < seg.fileoff
                    || sec_end > seg.fileoff + seg.filesize
                {
                    issues.push(ProtIssue14::SectionEscapesSegment {
                        segment: seg.name.clone(),
                        section: sec.name.clone(),
                    });
                }
            }
        }
    }
    for i in 0..segments.len() {
        for j in i + 1..segments.len() {
            let a = &segments[i];
            let b = &segments[j];
            if a.vmaddr < b.vmaddr + b.vmsize && b.vmaddr < a.vmaddr + a.vmsize {
                issues.push(ProtIssue14::OverlappingSegments {
                    first: a.name.clone(),
                    second: b.name.clone(),
                });
            }
        }
    }
    issues
}

/// arm64 relocation types.
pub const RELOC_UNSIGNED14: u8 = 0;
pub const RELOC_SUBTRACTOR14: u8 = 1;
pub const RELOC_BRANCH2614: u8 = 2;
pub const RELOC_PAGE2114: u8 = 3;
pub const RELOC_PAGEOFF1214: u8 = 4;
pub const RELOC_GOT_LOAD_PAGE2114: u8 = 5;
pub const RELOC_GOT_LOAD_PAGEOFF1214: u8 = 6;
pub const RELOC_POINTER_TO_GOT14: u8 = 7;
pub const RELOC_TLVP_LOAD_PAGE2114: u8 = 8;
pub const RELOC_TLVP_LOAD_PAGEOFF1214: u8 = 9;
pub const RELOC_ADDEND14: u8 = 10;

/// One decoded relocation entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reloc14 {
    /// Offset within the section (or the addend value for
    /// `ADDEND` entries).
    pub address: i32,
    pub symbolnum: u32,
    pub pcrel: bool,
    /// Length code: 0=1 byte, 1=2, 2=4, 3=8.
    pub length: u8,
    pub extern_: bool,
    pub rtype: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelocError14 {
    /// The blob is not a whole number of 8-byte entries.
    RaggedTable { bytes: usize },
    /// A scattered relocation (top bit of r_address set),
    /// which 64-bit images never carry.
    ScatteredEntry { index: usize },
}

/// Decode relocation entries from their 8-byte wire form.
pub fn parse_relocations14(bytes: &[u8]) -> Result<Vec<Reloc14>, RelocError14> {
    if bytes.len() % 8 != 0 {
        return Err(RelocError14::RaggedTable { bytes: bytes.len() });
    }
    let mut relocs = Vec::new();
    for (index, chunk) in bytes.chunks_exact(8).enumerate() {
        let address = i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let info = read_u32_le14(chunk, 4);
        // Scattered entries set the top bit of the first
        // word; ADDEND entries carry a signed addend there
        // instead and are told apart by type.
        if address < 0 && (info >> 28) as u8 != RELOC_ADDEND14 {
            return Err(RelocError14::ScatteredEntry { index });
        }
        relocs.push(Reloc14 {
            address,
            symbolnum: info & 0x00ff_ffff,
            pcrel: info & (1 << 24) != 0,
            length: ((info >> 25) & 0x3) as u8,
            extern_: info & (1 << 27) != 0,
            rtype: (info >> 28) as u8,
        });
    }
    Ok(relocs)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelocIssue14 {
    /// A relocation type outside the arm64 set.
    UnknownType { index: usize, rtype: u8 },
    /// An `ADDEND` not followed by another relocation.
    DanglingAddend { index: usize },
    /// An `ADDEND` value outside the signed 24-bit range.
    AddendOutOfRange { index: usize, addend: i32 },
    /// A length code inconsistent with the type.
    BadLength { index: usize, rtype: u8, length: u8 },
    /// A relocation address outside the section.
    AddressOutsideSection { index: usize, address: i32 },
    /// An external symbol index past the symbol table.
    SymbolOutOfRange { index: usize, symbolnum: u32 },
    /// A non-external entry naming a section index of 0.
    BadSectionIndex { index: usize },
}

/// Validate relocations against their section size and the
/// symbol table length, collecting every issue.
pub fn validate_relocations14(
    relocs: &[Reloc14],
    section_size: u64,
    symbol_count: u32,
) -> Vec<RelocIssue14> {
    let mut issues = Vec::new();
    for (index, r) in relocs.iter().enumerate() {
        if r.rtype > RELOC_ADDEND14 {
            issues.push(RelocIssue14::UnknownType {
                index,
                rtype: r.rtype,
            });
            continue;
        }
        if r.rtype == RELOC_ADDEND14 {
            if index + 1 >= relocs.len() || relocs[index + 1].rtype == RELOC_ADDEND14 {
                issues.push(RelocIssue14::DanglingAddend { index });
            }
            if !(-0x80_0000..0x80_0000).contains(&r.address) {
                issues.push(RelocIssue14::AddendOutOfRange {
                    index,
                    addend: r.address,
                });
            }
            continue;
        }
        let length_ok = match r.rtype {
            RELOC_UNSIGNED14 | RELOC_SUBTRACTOR14 => true,
            _ => r.length == 2,
        };
        if !length_ok {
            issues.push(RelocIssue14::BadLength {
                index,
                rtype: r.rtype,
                length: r.length,
            });
        }
        if r.address < 0 || r.address as u64 >= section_size {
            issues.push(RelocIssue14::AddressOutsideSection {
                index,
                address: r.address,
            });
        }
        if r.extern_ {
            if r.symbolnum >= symbol_count {
                issues.push(RelocIssue14::SymbolOutOfRange {
                    index,
                    symbolnum: r.symbolnum,
                });
            }
        } else if r.symbolnum == 0 {
            issues.push(RelocIssue14::BadSectionIndex { index });
        }
    }
    issues
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SectionContentIssue14 {
    /// A module initializer pointer outside every
    /// executable segment.
    InitPointerNotExecutable { pointer: u64 },
    /// A C-string section whose last string is unterminated.
    UnterminatedCString { at: usize },
    /// A pointer section whose size is not a multiple of 8.
    RaggedPointerSection { bytes: usize },
}

/// Check module-initializer pointer contents: every
/// pointer must land inside an executable segment range.
pub fn check_init_pointers14(
    contents: &[u8],
    exec_ranges: &[(u64, u64)],
) -> Vec<SectionContentIssue14> {
    let mut issues = Vec::new();
    if contents.len() % 8 != 0 {
        issues.push(SectionContentIssue14::RaggedPointerSection {
            bytes: contents.len(),
        });
        return issues;
    }
    for chunk in contents.chunks_exact(8) {
        let pointer = read_u64_le14(chunk, 0);
        if !exec_ranges
            .iter()
            .any(|&(lo, hi)| pointer >= lo && pointer < hi)
        {
            issues.push(SectionContentIssue14::InitPointerNotExecutable { pointer });
        }
    }
    issues
}

/// Check C-string literal contents: the section must end
/// with a NUL so the last string terminates.
pub fn check_cstring_literals14(contents: &[u8]) -> Vec<SectionContentIssue14> {
    if contents.is_empty() {
        return Vec::new();
    }
    if contents[contents.len() - 1] != 0 {
        let at = contents.iter().rposition(|&b| b == 0).map_or(0, |p| p + 1);
        return vec![SectionContentIssue14::UnterminatedCString { at }];
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note_cmd14(owner: &str, offset: u64, size: u64) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&LC_NOTE14.to_le_bytes());
        v.extend_from_slice(&(NOTE_CMD_SIZE14 as u32).to_le_bytes());
        let mut owner_bytes = [0u8; 16];
        owner_bytes[..owner.len()].copy_from_slice(owner.as_bytes());
        v.extend_from_slice(&owner_bytes);
        v.extend_from_slice(&offset.to_le_bytes());
        v.extend_from_slice(&size.to_le_bytes());
        v
    }

    #[test]
    fn parses_notes_in_command_order() {
        let mut cmds = note_cmd14("LLVM", 100, 16);
        cmds.extend(note_cmd14("build", 200, 8));
        let notes = parse_notes14(&cmds, 1024).unwrap();
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].owner, "LLVM");
        assert_eq!(notes[1].offset, 200);
        assert_eq!(notes_by_owner14(&notes, "build").len(), 1);
    }

    #[test]
    fn skips_non_note_commands() {
        let mut cmds = Vec::new();
        cmds.extend_from_slice(&0x19u32.to_le_bytes());
        cmds.extend_from_slice(&72u32.to_le_bytes());
        cmds.extend_from_slice(&[0u8; 64]);
        cmds.extend(note_cmd14("x", 0, 4));
        let notes = parse_notes14(&cmds, 64).unwrap();
        assert_eq!(notes.len(), 1);
    }

    #[test]
    fn rejects_bad_note_size() {
        let mut cmds = note_cmd14("x", 0, 4);
        cmds[4..8].copy_from_slice(&24u32.to_le_bytes());
        cmds.truncate(24);
        assert_eq!(
            parse_notes14(&cmds, 64),
            Err(NoteError14::BadNoteSize { at: 0, cmdsize: 24 })
        );
    }

    #[test]
    fn rejects_owner_padding_junk() {
        let mut cmds = note_cmd14("ab", 0, 4);
        cmds[8 + 5] = b'z';
        assert_eq!(
            parse_notes14(&cmds, 64),
            Err(NoteError14::OwnerPaddingJunk { at: 0 })
        );
    }

    #[test]
    fn rejects_non_printable_owner() {
        let mut cmds = note_cmd14("ab", 0, 4);
        cmds[8] = 0x01;
        assert_eq!(
            parse_notes14(&cmds, 64),
            Err(NoteError14::NonPrintableOwner { at: 0, byte: 0x01 })
        );
    }

    #[test]
    fn rejects_empty_owner() {
        let cmds = note_cmd14("", 0, 4);
        assert_eq!(
            parse_notes14(&cmds, 64),
            Err(NoteError14::EmptyOwner { at: 0 })
        );
    }

    #[test]
    fn rejects_payload_outside_file() {
        let cmds = note_cmd14("x", 100, 16);
        assert_eq!(
            parse_notes14(&cmds, 64),
            Err(NoteError14::PayloadOutsideFile {
                offset: 100,
                size: 16,
                file_size: 64
            })
        );
    }

    #[test]
    fn rejects_overlapping_payloads() {
        let mut cmds = note_cmd14("a", 100, 32);
        cmds.extend(note_cmd14("b", 120, 32));
        assert_eq!(
            parse_notes14(&cmds, 1024),
            Err(NoteError14::OverlappingPayloads {
                first: 0,
                second: 1
            })
        );
    }

    #[test]
    fn payload_access_reads_image_bytes() {
        let image = vec![7u8; 64];
        let note = Note14 {
            owner: "x".into(),
            offset: 8,
            size: 4,
        };
        assert_eq!(note_payload14(&image, &note), Some(&[7, 7, 7, 7][..]));
        let far = Note14 {
            owner: "x".into(),
            offset: 62,
            size: 4,
        };
        assert_eq!(note_payload14(&image, &far), None);
    }

    fn segment14(name: &str, vmaddr: u64, initprot: u32, maxprot: u32) -> SegmentProt14 {
        SegmentProt14 {
            name: name.into(),
            vmaddr,
            vmsize: 0x4000,
            fileoff: vmaddr % 0x1_0000,
            filesize: 0x4000,
            maxprot,
            initprot,
            sections: Vec::new(),
        }
    }

    #[test]
    fn clean_segments_pass_protection_validation() {
        let segs = vec![
            segment14("__TEXT", 0x1_0000_0000, PROT_READ14 | PROT_EXEC14, 7),
            segment14("__DATA", 0x1_0000_4000, PROT_READ14 | PROT_WRITE14, 3),
            segment14("__LINKEDIT", 0x1_0000_8000, PROT_READ14, 1),
        ];
        assert!(validate_protections14(&segs).is_empty());
    }

    #[test]
    fn write_execute_segment_is_flagged() {
        let segs = vec![segment14("__DATA", 0x4000, 7, 7)];
        let issues = validate_protections14(&segs);
        assert!(issues.contains(&ProtIssue14::WriteExecute {
            segment: "__DATA".into()
        }));
        assert!(issues.contains(&ProtIssue14::DataProtection {
            segment: "__DATA".into()
        }));
    }

    #[test]
    fn init_protection_above_max_is_flagged() {
        let segs = vec![segment14("__TEXT", 0x4000, 5, 1)];
        assert!(validate_protections14(&segs).contains(&ProtIssue14::InitExceedsMax {
            segment: "__TEXT".into()
        }));
    }

    #[test]
    fn instruction_section_in_data_segment_is_flagged() {
        let mut seg = segment14("__DATA", 0x4000, 3, 3);
        seg.sections.push(SectionProt14 {
            name: "__text".into(),
            flags: S_ATTR_PURE_INSTRUCTIONS14,
            offset: 0x4000,
            size: 16,
        });
        let issues = validate_protections14(&[seg]);
        assert!(issues.contains(&ProtIssue14::InstructionsNotExecutable {
            segment: "__DATA".into(),
            section: "__text".into()
        }));
    }

    #[test]
    fn zerofill_with_offset_is_flagged() {
        let mut seg = segment14("__DATA", 0x4000, 3, 3);
        seg.sections.push(SectionProt14 {
            name: "__bss".into(),
            flags: S_ZEROFILL14,
            offset: 0x4000,
            size: 16,
        });
        assert!(validate_protections14(&[seg]).contains(&ProtIssue14::ZerofillHasOffset {
            segment: "__DATA".into(),
            section: "__bss".into()
        }));
    }

    #[test]
    fn overlapping_segments_are_flagged() {
        let segs = vec![
            segment14("__TEXT", 0x4000, 5, 5),
            segment14("__DATA", 0x6000, 3, 3),
        ];
        assert!(validate_protections14(&segs).contains(&ProtIssue14::OverlappingSegments {
            first: "__TEXT".into(),
            second: "__DATA".into()
        }));
    }

    fn reloc_bytes14(address: i32, info: u32) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&address.to_le_bytes());
        v.extend_from_slice(&info.to_le_bytes());
        v
    }

    fn reloc_info14(symbolnum: u32, length: u8, extern_: bool, rtype: u8) -> u32 {
        symbolnum
            | ((length as u32) << 25)
            | if extern_ { 1 << 27 } else { 0 }
            | ((rtype as u32) << 28)
    }

    #[test]
    fn parses_and_validates_relocations() {
        let mut bytes = reloc_bytes14(16, reloc_info14(3, 2, true, RELOC_BRANCH2614));
        bytes.extend(reloc_bytes14(24, reloc_info14(1, 3, false, RELOC_UNSIGNED14)));
        let relocs = parse_relocations14(&bytes).unwrap();
        assert_eq!(relocs.len(), 2);
        assert!(validate_relocations14(&relocs, 256, 10).is_empty());
    }

    #[test]
    fn addend_pairs_with_following_relocation() {
        let mut bytes = reloc_bytes14(-8, reloc_info14(0, 0, false, RELOC_ADDEND14));
        bytes.extend(reloc_bytes14(32, reloc_info14(2, 2, true, RELOC_PAGEOFF1214)));
        let relocs = parse_relocations14(&bytes).unwrap();
        assert!(validate_relocations14(&relocs, 256, 10).is_empty());
    }

    #[test]
    fn dangling_addend_is_flagged() {
        let bytes = reloc_bytes14(4, reloc_info14(0, 0, false, RELOC_ADDEND14));
        let relocs = parse_relocations14(&bytes).unwrap();
        assert_eq!(
            validate_relocations14(&relocs, 256, 10),
            vec![RelocIssue14::DanglingAddend { index: 0 }]
        );
    }

    #[test]
    fn bad_length_for_branch_is_flagged() {
        let bytes = reloc_bytes14(0, reloc_info14(1, 0, true, RELOC_BRANCH2614));
        let relocs = parse_relocations14(&bytes).unwrap();
        assert_eq!(
            validate_relocations14(&relocs, 256, 10),
            vec![RelocIssue14::BadLength {
                index: 0,
                rtype: RELOC_BRANCH2614,
                length: 0
            }]
        );
    }

    #[test]
    fn address_and_symbol_bounds_are_flagged() {
        let mut bytes = reloc_bytes14(300, reloc_info14(99, 2, true, RELOC_PAGE2114));
        bytes.extend(reloc_bytes14(8, reloc_info14(0, 2, false, RELOC_PAGE2114)));
        let relocs = parse_relocations14(&bytes).unwrap();
        let issues = validate_relocations14(&relocs, 256, 10);
        assert!(issues.contains(&RelocIssue14::AddressOutsideSection {
            index: 0,
            address: 300
        }));
        assert!(issues.contains(&RelocIssue14::SymbolOutOfRange {
            index: 0,
            symbolnum: 99
        }));
        assert!(issues.contains(&RelocIssue14::BadSectionIndex { index: 1 }));
    }

    #[test]
    fn ragged_relocation_table_refuses() {
        assert_eq!(
            parse_relocations14(&[0u8; 7]),
            Err(RelocError14::RaggedTable { bytes: 7 })
        );
    }

    #[test]
    fn init_pointers_must_land_in_executable_ranges() {
        let mut contents = Vec::new();
        contents.extend_from_slice(&0x1_0000_0100u64.to_le_bytes());
        contents.extend_from_slice(&0x1_0000_9000u64.to_le_bytes());
        let issues = check_init_pointers14(&contents, &[(0x1_0000_0000, 0x1_0000_4000)]);
        assert_eq!(
            issues,
            vec![SectionContentIssue14::InitPointerNotExecutable {
                pointer: 0x1_0000_9000
            }]
        );
    }

    #[test]
    fn cstring_literals_must_terminate() {
        assert!(check_cstring_literals14(b"one\0two\0").is_empty());
        assert_eq!(
            check_cstring_literals14(b"one\0two"),
            vec![SectionContentIssue14::UnterminatedCString { at: 4 }]
        );
    }
}
