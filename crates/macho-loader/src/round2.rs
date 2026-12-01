//! Mach-O loader round 2: apply chained fixups to mapped pages,
//! resolve exports through the trie, and validate segments before
//! loading.
//!
//! Milestone 2 maps segments and copies file bytes; the fixups
//! recorded in the image were left unapplied. This module applies
//! them: a rebase pointer becomes `image base + target`, a bind
//! pointer becomes the bound symbol address plus its addend.
//! Nothing here executes guest code.

use macho_parser::round2::{walk_exports, ChainFixup, ChainFixupKind, ExportEntry};
use macho_parser::{MachOImage, Region};
use crate::LoaderError;

/// Apply decoded chained fixups to one page of mapped bytes.
/// `base` is the image base the pointers are rebased against;
/// `bindings` maps bind ordinals to guest addresses. A bind
/// ordinal past the table, or a fixup past the end of the page,
/// is an error and leaves the page untouched for that fixup.
pub struct FixupApplier;

impl FixupApplier {
    pub fn apply(
        page: &mut [u8],
        fixups: &[ChainFixup],
        base: u64,
        bindings: &[u64],
    ) -> Result<usize, LoaderError> {
        for fixup in fixups {
            if fixup.offset + 8 > page.len() {
                return Err(LoaderError::NotImplemented(
                    "fixup past the end of the page",
                ));
            }
            let value = match fixup.kind {
                ChainFixupKind::Rebase { target } => base
                    .checked_add(target)
                    .ok_or(LoaderError::NotImplemented("rebase target overflows"))?,
                ChainFixupKind::Bind { ordinal, addend } => {
                    let bound = bindings.get(ordinal as usize).copied().ok_or(
                        LoaderError::NotImplemented("bind ordinal past the bindings table"),
                    )?;
                    bound
                        .checked_add(addend)
                        .ok_or(LoaderError::NotImplemented("bind target overflows"))?
                }
            };
            page[fixup.offset..fixup.offset + 8].copy_from_slice(&value.to_le_bytes());
        }
        Ok(fixups.len())
    }
}

/// Resolve exported symbols from a walked trie. The trie gives
/// file-relative addresses; adding the slide gives the guest
/// address the symbol lives at.
pub struct ExportResolver {
    entries: Vec<ExportEntry>,
    slide: u64,
}

impl ExportResolver {
    pub fn from_trie(data: &[u8], region: Region, slide: u64) -> Result<Self, LoaderError> {
        let entries = walk_exports(data, region)
            .map_err(|_| LoaderError::NotImplemented("export trie does not walk"))?;
        Ok(Self { entries, slide })
    }

    pub fn resolve(&self, name: &str) -> Option<u64> {
        self.entries
            .iter()
            .find(|entry| entry.name == name)
            .map(|entry| self.slide + entry.address)
    }

    pub fn entries(&self) -> &[ExportEntry] {
        &self.entries
    }
}

/// Segment checks run before `MachOLoader` maps an image:
/// segments must not overlap in the guest address space, the
/// entry offset (when present) must sit inside an executable
/// segment, and every segment must start page-aligned.
pub struct SegmentValidator;

impl SegmentValidator {
    pub fn validate(image: &MachOImage) -> Result<(), LoaderError> {
        let mut spans: Vec<(u64, u64, &str)> = image
            .segments
            .iter()
            .map(|seg| (seg.vmaddr, seg.vmaddr + seg.vmsize, seg.name.as_str()))
            .collect();
        spans.sort_by_key(|span| span.0);
        for window in spans.windows(2) {
            if window[0].1 > window[1].0 {
                return Err(LoaderError::NotImplemented(
                    "segments overlap in guest address space",
                ));
            }
        }
        for seg in &image.segments {
            if seg.vmaddr % 0x1000 != 0 {
                return Err(LoaderError::NotImplemented(
                    "segment address is not page aligned",
                ));
            }
        }
        if let Some(entry) = image.entry_offset {
            let inside_exec = image.segments.iter().any(|seg| {
                entry >= seg.vmaddr
                    && entry < seg.vmaddr + seg.vmsize
                    && seg.initprot & 0x4 != 0
            });
            if !inside_exec {
                return Err(LoaderError::InvalidEntryOffset(entry));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use macho_parser::round2::ChainFixupKind;
    use macho_parser::{Architecture, FileType, Section, Segment};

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

    /// A trie with `_answer` at 0x100 and `_answer42` at 0x142.
    fn trie_bytes() -> Vec<u8> {
        let mut trie = Vec::new();
        trie.push(0);
        trie.push(1);
        push_cstr(&mut trie, "_answer");
        push_uleb(&mut trie, 11);
        let mut term = Vec::new();
        push_uleb(&mut term, 0);
        push_uleb(&mut term, 0x100);
        push_uleb(&mut trie, term.len() as u64);
        trie.extend_from_slice(&term);
        trie.push(1);
        push_cstr(&mut trie, "42");
        push_uleb(&mut trie, 20);
        let mut term2 = Vec::new();
        push_uleb(&mut term2, 0);
        push_uleb(&mut term2, 0x142);
        push_uleb(&mut trie, term2.len() as u64);
        trie.extend_from_slice(&term2);
        trie.push(0);
        trie
    }

    fn test_image() -> MachOImage {
        MachOImage {
            architecture: Architecture::Arm64e,
            file_type: FileType::Execute,
            flags: 0,
            segments: vec![Segment {
                name: "__TEXT".to_string(),
                vmaddr: 0x1000_0000,
                vmsize: 0x4000,
                fileoff: 0,
                filesize: 0,
                maxprot: 7,
                initprot: 5,
                flags: 0,
                sections: vec![Section {
                    name: "__text".to_string(),
                    segment_name: "__TEXT".to_string(),
                    addr: 0x1000_0000,
                    size: 0x100,
                    offset: 0,
                    flags: 0x8000_0400,
                }],
            }],
            dependencies: Vec::new(),
            install_name: None,
            rpaths: Vec::new(),
            exports_trie: None,
            chained_fixups: None,
            dyld_info: None,
            symtab: None,
            entry_offset: Some(0x1000_0040),
            uuid: None,
            build_platform: None,
            encryption_info: None,
            load_command_kinds: Vec::new(),
        }
    }

    #[test]
    fn fixup_applier_rebases_and_binds() {
        let mut page = vec![0u8; 32];
        let fixups = vec![
            ChainFixup {
                offset: 0,
                kind: ChainFixupKind::Rebase { target: 0x2000 },
            },
            ChainFixup {
                offset: 8,
                kind: ChainFixupKind::Bind {
                    ordinal: 1,
                    addend: 0x10,
                },
            },
        ];
        let bindings = [0x5000u64, 0x6000, 0x7000];
        let applied = FixupApplier::apply(&mut page, &fixups, 0x1000_0000, &bindings)
            .expect("fixups apply");
        assert_eq!(applied, 2);
        assert_eq!(
            u64::from_le_bytes(page[0..8].try_into().unwrap()),
            0x1000_2000
        );
        assert_eq!(
            u64::from_le_bytes(page[8..16].try_into().unwrap()),
            0x6010
        );
    }

    #[test]
    fn fixup_applier_rejects_unknown_bind_ordinal() {
        let mut page = vec![0u8; 16];
        let fixups = vec![ChainFixup {
            offset: 0,
            kind: ChainFixupKind::Bind {
                ordinal: 9,
                addend: 0,
            },
        }];
        assert!(FixupApplier::apply(&mut page, &fixups, 0x1000_0000, &[0x5000]).is_err());
    }

    #[test]
    fn fixup_applier_rejects_fixup_past_page() {
        let mut page = vec![0u8; 8];
        let fixups = vec![ChainFixup {
            offset: 8,
            kind: ChainFixupKind::Rebase { target: 0 },
        }];
        assert!(FixupApplier::apply(&mut page, &fixups, 0, &[]).is_err());
    }

    #[test]
    fn export_resolver_adds_slide() {
        let trie = trie_bytes();
        let region = Region {
            offset: 0,
            size: trie.len() as u32,
        };
        let resolver = ExportResolver::from_trie(&trie, region, 0x1000_0000)
            .expect("resolver builds");
        assert_eq!(resolver.resolve("_answer"), Some(0x1000_0100));
        assert_eq!(resolver.resolve("_answer42"), Some(0x1000_0142));
        assert_eq!(resolver.resolve("_missing"), None);
        assert_eq!(resolver.entries().len(), 2);
    }

    #[test]
    fn segment_validator_accepts_clean_image() {
        assert!(SegmentValidator::validate(&test_image()).is_ok());
    }

    #[test]
    fn segment_validator_rejects_overlapping_segments() {
        let mut image = test_image();
        image.segments.push(Segment {
            name: "__DATA".to_string(),
            vmaddr: 0x1000_2000,
            vmsize: 0x4000,
            fileoff: 0,
            filesize: 0,
            maxprot: 7,
            initprot: 3,
            flags: 0,
            sections: Vec::new(),
        });
        assert!(SegmentValidator::validate(&image).is_err());
    }

    #[test]
    fn segment_validator_rejects_entry_outside_exec_segment() {
        let mut image = test_image();
        image.entry_offset = Some(0x2000_0000);
        assert!(matches!(
            SegmentValidator::validate(&image),
            Err(LoaderError::InvalidEntryOffset(_))
        ));
    }

    #[test]
    fn segment_validator_rejects_unaligned_segment() {
        let mut image = test_image();
        image.segments[0].vmaddr = 0x1000_0001;
        assert!(SegmentValidator::validate(&image).is_err());
    }
}
