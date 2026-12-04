//! Dyld-cache round 8 (Milestone 102): cache image
//! text-segment mapping plans and address lookup over
//! mapped text.
//!
//! Every image in the shared cache maps its `__TEXT`
//! segment from the cache file at a fixed offset: the
//! segment is read-execute, never writable, and its
//! file range sits inside one cache mapping. A mapping
//! plan places each image's text at
//! `cache_base + text_offset`, refuses text ranges
//! that overlap another image's text or run past the
//! mapping that backs them, and refuses a text
//! segment marked writable. With the plan built,
//! address lookup resolves a slid address back to the
//! image and offset inside its text, which is what
//! crash symbolication over cache images needs.

/// One cache mapping (a `dyld_cache_mapping_info`
/// row): a VM range backed by a file range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheMapping8 {
    pub address: u64,
    pub size: u64,
    pub file_offset: u64,
    pub max_prot: u32,
    pub init_prot: u32,
}

pub const PROT_READ8: u32 = 1;
pub const PROT_WRITE8: u32 = 2;
pub const PROT_EXEC8: u32 = 4;

/// One image's `__TEXT` segment as recorded in its
/// Mach-O header inside the cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageText8 {
    pub install_name: String,
    /// Preferred VM address of the segment.
    pub vmaddr: u64,
    pub vmsize: u64,
    /// Offset of the segment inside the cache file.
    pub fileoff: u64,
    pub filesize: u64,
    pub max_prot: u32,
    pub init_prot: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextPlacement8 {
    pub install_name: String,
    /// Where the text lands once the cache slides.
    pub address: u64,
    pub size: u64,
    pub file_offset: u64,
    pub prot: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextPlanError8 {
    /// The segment is marked writable; cache text is
    /// read-execute.
    WritableText { install_name: String },
    /// The segment is not executable.
    NotExecutable { install_name: String },
    /// `vmsize` is smaller than `filesize`.
    SizeMismatch { install_name: String },
    /// No mapping backs the segment's file range.
    Unbacked { install_name: String },
    /// The segment's VM range runs past its mapping.
    PastMapping { install_name: String },
    /// Two images' text ranges overlap once slid.
    Overlap { first: String, second: String },
    /// The segment's preferred address is not the
    /// mapping address plus its in-mapping offset.
    Misplaced { install_name: String },
}

/// Plan the text mappings for a cache at `slide`.
/// Each image's text must be read-execute, backed by
/// exactly one mapping whose file range covers it,
/// and placed where that mapping puts it. Placements
/// come back in input order.
pub fn plan_text_mappings8(
    mappings: &[CacheMapping8],
    images: &[ImageText8],
    slide: u64,
) -> Result<Vec<TextPlacement8>, TextPlanError8> {
    let mut placements: Vec<TextPlacement8> = Vec::new();
    for image in images {
        if image.max_prot & PROT_WRITE8 != 0 || image.init_prot & PROT_WRITE8 != 0 {
            return Err(TextPlanError8::WritableText {
                install_name: image.install_name.clone(),
            });
        }
        if image.init_prot & PROT_EXEC8 == 0 {
            return Err(TextPlanError8::NotExecutable {
                install_name: image.install_name.clone(),
            });
        }
        if image.vmsize < image.filesize {
            return Err(TextPlanError8::SizeMismatch {
                install_name: image.install_name.clone(),
            });
        }
        let mapping = mappings
            .iter()
            .find(|m| {
                image.fileoff >= m.file_offset
                    && image.fileoff + image.filesize <= m.file_offset + m.size
            })
            .ok_or_else(|| TextPlanError8::Unbacked {
                install_name: image.install_name.clone(),
            })?;
        let in_mapping = image.fileoff - mapping.file_offset;
        if mapping.address + in_mapping != image.vmaddr {
            return Err(TextPlanError8::Misplaced {
                install_name: image.install_name.clone(),
            });
        }
        if in_mapping + image.vmsize > mapping.size {
            return Err(TextPlanError8::PastMapping {
                install_name: image.install_name.clone(),
            });
        }
        let placement = TextPlacement8 {
            install_name: image.install_name.clone(),
            address: image.vmaddr.wrapping_add(slide),
            size: image.vmsize,
            file_offset: image.fileoff,
            prot: image.init_prot,
        };
        for other in &placements {
            let overlaps = placement.address < other.address + other.size
                && other.address < placement.address + placement.size;
            if overlaps {
                return Err(TextPlanError8::Overlap {
                    first: other.install_name.clone(),
                    second: placement.install_name.clone(),
                });
            }
        }
        placements.push(placement);
    }
    Ok(placements)
}

/// Resolve a slid address to the image whose text
/// contains it and the offset inside that text.
pub fn lookup_text8<'a>(
    placements: &'a [TextPlacement8],
    address: u64,
) -> Option<(&'a TextPlacement8, u64)> {
    placements
        .iter()
        .find(|p| address >= p.address && address < p.address + p.size)
        .map(|p| (p, address - p.address))
}

/// Total bytes of text the plan maps.
pub fn total_text_bytes8(placements: &[TextPlacement8]) -> u64 {
    placements.iter().map(|p| p.size).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mappings() -> Vec<CacheMapping8> {
        vec![
            CacheMapping8 {
                address: 0x1_8000_0000,
                size: 0x10_0000,
                file_offset: 0,
                max_prot: PROT_READ8 | PROT_EXEC8,
                init_prot: PROT_READ8 | PROT_EXEC8,
            },
            CacheMapping8 {
                address: 0x1_8010_0000,
                size: 0x10_0000,
                file_offset: 0x10_0000,
                max_prot: PROT_READ8 | PROT_WRITE8,
                init_prot: PROT_READ8 | PROT_WRITE8,
            },
        ]
    }

    fn image(name: &str, vmaddr: u64, fileoff: u64, size: u64) -> ImageText8 {
        ImageText8 {
            install_name: name.into(),
            vmaddr,
            vmsize: size,
            fileoff,
            filesize: size,
            max_prot: PROT_READ8 | PROT_EXEC8,
            init_prot: PROT_READ8 | PROT_EXEC8,
        }
    }

    #[test]
    fn plan_places_text_at_the_slide() {
        let images = vec![
            image("/usr/lib/libA.dylib", 0x1_8000_0000, 0, 0x4000),
            image("/usr/lib/libB.dylib", 0x1_8000_4000, 0x4000, 0x8000),
        ];
        let plan = plan_text_mappings8(&mappings(), &images, 0x1_0000).unwrap();
        assert_eq!(plan[0].address, 0x1_8001_0000);
        assert_eq!(plan[1].address, 0x1_8001_4000);
        assert_eq!(plan[0].prot, PROT_READ8 | PROT_EXEC8);
        assert_eq!(total_text_bytes8(&plan), 0xC000);
    }

    #[test]
    fn lookup_resolves_addresses_inside_text() {
        let images = vec![
            image("/usr/lib/libA.dylib", 0x1_8000_0000, 0, 0x4000),
            image("/usr/lib/libB.dylib", 0x1_8000_4000, 0x4000, 0x8000),
        ];
        let plan = plan_text_mappings8(&mappings(), &images, 0).unwrap();
        let (found, offset) = lookup_text8(&plan, 0x1_8000_4100).unwrap();
        assert_eq!(found.install_name, "/usr/lib/libB.dylib");
        assert_eq!(offset, 0x100);
        assert!(lookup_text8(&plan, 0x1_8000_C000).is_none());
        assert!(lookup_text8(&plan, 0x1000).is_none());
    }

    #[test]
    fn writable_text_is_refused() {
        let mut bad = image("/usr/lib/libA.dylib", 0x1_8000_0000, 0, 0x4000);
        bad.init_prot |= PROT_WRITE8;
        assert_eq!(
            plan_text_mappings8(&mappings(), &[bad], 0),
            Err(TextPlanError8::WritableText {
                install_name: "/usr/lib/libA.dylib".into()
            })
        );
    }

    #[test]
    fn non_executable_and_shrunk_text_are_refused() {
        let mut noexec = image("/usr/lib/libA.dylib", 0x1_8000_0000, 0, 0x4000);
        noexec.init_prot = PROT_READ8;
        assert!(matches!(
            plan_text_mappings8(&mappings(), &[noexec], 0),
            Err(TextPlanError8::NotExecutable { .. })
        ));
        let mut shrunk = image("/usr/lib/libA.dylib", 0x1_8000_0000, 0, 0x4000);
        shrunk.vmsize = 0x1000;
        assert!(matches!(
            plan_text_mappings8(&mappings(), &[shrunk], 0),
            Err(TextPlanError8::SizeMismatch { .. })
        ));
    }

    #[test]
    fn unbacked_and_misplaced_text_are_refused() {
        let unbacked = image("/usr/lib/libA.dylib", 0x1_8020_0000, 0x20_0000, 0x4000);
        assert!(matches!(
            plan_text_mappings8(&mappings(), &[unbacked], 0),
            Err(TextPlanError8::Unbacked { .. })
        ));
        // File offset 0x4000 belongs at 0x1_8000_4000,
        // not 0x1_8000_8000.
        let misplaced = image("/usr/lib/libA.dylib", 0x1_8000_8000, 0x4000, 0x4000);
        assert!(matches!(
            plan_text_mappings8(&mappings(), &[misplaced], 0),
            Err(TextPlanError8::Misplaced { .. })
        ));
    }

    #[test]
    fn overlapping_text_is_refused() {
        let images = vec![
            image("/usr/lib/libA.dylib", 0x1_8000_0000, 0, 0x8000),
            image("/usr/lib/libB.dylib", 0x1_8000_4000, 0x4000, 0x8000),
        ];
        assert_eq!(
            plan_text_mappings8(&mappings(), &images, 0),
            Err(TextPlanError8::Overlap {
                first: "/usr/lib/libA.dylib".into(),
                second: "/usr/lib/libB.dylib".into()
            })
        );
    }

    #[test]
    fn text_running_past_its_mapping_is_refused() {
        // vmsize exceeds the mapping even though the
        // file range fits (filesize is smaller).
        let mut past = image("/usr/lib/libA.dylib", 0x1_800F_0000, 0xF_0000, 0x1_0000);
        past.vmsize = 0x2_0000;
        assert!(matches!(
            plan_text_mappings8(&mappings(), &[past], 0),
            Err(TextPlanError8::PastMapping { .. })
        ));
    }
}
