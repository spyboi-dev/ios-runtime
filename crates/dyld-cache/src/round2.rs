//! Dyld round 6: cache round 3.
//!
//! Milestone 67. These build on the parsed cache tables in
//! `lib.rs`: a cache audit over mappings, images, image
//! texts, and subcaches, address-to-image lookup through
//! the image text ranges, and a header summary. The audit
//! functions take the parsed tables directly, so they run
//! on a real parsed cache and on hand-built tables alike.

use crate::{CacheHeader, CacheImage, CacheImageText, CacheMapping, DyldCache, SubcacheEntry};

/// Totals over a cache's parsed tables.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CacheAudit {
    pub mapping_count: usize,
    pub mapping_bytes: u64,
    pub image_count: usize,
    pub image_text_count: usize,
    pub text_bytes: u64,
    pub subcache_count: usize,
    /// Mappings whose initial protection includes write.
    pub writable_mappings: usize,
}

impl CacheAudit {
    pub fn capture(
        mappings: &[CacheMapping],
        images: &[CacheImage],
        image_texts: &[CacheImageText],
        subcaches: &[SubcacheEntry],
    ) -> Self {
        Self {
            mapping_count: mappings.len(),
            mapping_bytes: mappings.iter().map(|m| m.size).sum(),
            image_count: images.len(),
            image_text_count: image_texts.len(),
            text_bytes: image_texts
                .iter()
                .map(|t| t.text_segment_size as u64)
                .sum(),
            subcache_count: subcaches.len(),
            writable_mappings: mappings.iter().filter(|m| m.init_prot & 2 != 0).count(),
        }
    }

    pub fn from_cache(cache: &DyldCache) -> Self {
        Self::capture(
            &cache.mappings,
            &cache.images,
            &cache.image_texts,
            &cache.subcaches,
        )
    }
}

/// The image whose text range contains `address`, by image
/// text info: `load_address <= address < load_address +
/// text_segment_size`.
pub fn image_text_containing<'a>(
    image_texts: &'a [CacheImageText],
    address: u64,
) -> Option<&'a CacheImageText> {
    image_texts.iter().find(|text| {
        address >= text.load_address
            && address < text.load_address + text.text_segment_size as u64
    })
}

/// The mapping whose range contains `address`.
pub fn mapping_containing<'a>(
    mappings: &'a [CacheMapping],
    address: u64,
) -> Option<&'a CacheMapping> {
    mappings
        .iter()
        .find(|m| address >= m.address && address < m.address + m.size)
}

/// File offset for a cache address through its mapping:
/// `file_offset + (address - mapping.address)`.
pub fn file_offset_for(mappings: &[CacheMapping], address: u64) -> Option<u64> {
    mapping_containing(mappings, address)
        .map(|m| m.file_offset + (address - m.address))
}

/// Images whose path starts with `prefix`, in cache order.
pub fn images_with_prefix<'a>(images: &'a [CacheImage], prefix: &str) -> Vec<&'a CacheImage> {
    images
        .iter()
        .filter(|image| image.path.starts_with(prefix))
        .collect()
}

/// Image paths sorted by load address.
pub fn images_by_address(images: &[CacheImage]) -> Vec<String> {
    let mut sorted: Vec<&CacheImage> = images.iter().collect();
    sorted.sort_by_key(|image| image.address);
    sorted.iter().map(|image| image.path.clone()).collect()
}

/// Mappings whose ranges overlap. A well-formed cache has
/// none; each pair is reported once, by index.
pub fn overlapping_mappings(mappings: &[CacheMapping]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (i, a) in mappings.iter().enumerate() {
        for (j, b) in mappings.iter().enumerate().skip(i + 1) {
            if a.address < b.address + b.size && b.address < a.address + a.size {
                out.push((i, j));
            }
        }
    }
    out
}

/// The subcache covering a cache-relative VM offset: the
/// last subcache whose `cache_vm_offset` is at or below it.
pub fn subcache_for_offset<'a>(
    subcaches: &'a [SubcacheEntry],
    vm_offset: u64,
) -> Option<&'a SubcacheEntry> {
    subcaches
        .iter()
        .filter(|entry| entry.cache_vm_offset <= vm_offset)
        .max_by_key(|entry| entry.cache_vm_offset)
}

/// A one-line header summary: platform, format version,
/// mapping and image counts, and the subcache count when
/// the full header carries one.
pub fn header_summary(header: &CacheHeader) -> String {
    let subcaches = header
        .sub_cache_array_count
        .map(|count| count.to_string())
        .unwrap_or_else(|| "unknown".to_string());
    format!(
        "platform {} format {} mappings {} images {} subcaches {}",
        header.platform, header.format_version, header.mapping_count, header.images_count,
        subcaches
    )
}

/// True when the header's declared counts match the parsed
/// tables.
pub fn header_matches_tables(
    header: &CacheHeader,
    mappings: &[CacheMapping],
    images: &[CacheImage],
) -> bool {
    header.mapping_count as usize == mappings.len()
        && header.images_count as usize == images.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mappings() -> Vec<CacheMapping> {
        vec![
            CacheMapping {
                address: 0x1800_0000,
                size: 0x10_0000,
                file_offset: 0,
                max_prot: 5,
                init_prot: 5,
            },
            CacheMapping {
                address: 0x1810_0000,
                size: 0x8_0000,
                file_offset: 0x10_0000,
                max_prot: 3,
                init_prot: 3,
            },
        ]
    }

    fn images() -> Vec<CacheImage> {
        vec![
            CacheImage {
                address: 0x1800_4000,
                mod_time: 0,
                inode: 1,
                path: "/usr/lib/libSystem.B.dylib".to_string(),
            },
            CacheImage {
                address: 0x1808_0000,
                mod_time: 0,
                inode: 2,
                path: "/System/Library/Frameworks/Foundation.framework/Foundation".to_string(),
            },
        ]
    }

    fn image_texts() -> Vec<CacheImageText> {
        vec![
            CacheImageText {
                uuid: [1; 16],
                load_address: 0x1800_4000,
                text_segment_size: 0x8000,
                path: "/usr/lib/libSystem.B.dylib".to_string(),
            },
            CacheImageText {
                uuid: [2; 16],
                load_address: 0x1808_0000,
                text_segment_size: 0x4000,
                path: "/System/Library/Frameworks/Foundation.framework/Foundation".to_string(),
            },
        ]
    }

    fn subcaches() -> Vec<SubcacheEntry> {
        vec![
            SubcacheEntry {
                uuid: [3; 16],
                cache_vm_offset: 0,
                file_offset: 0,
            },
            SubcacheEntry {
                uuid: [4; 16],
                cache_vm_offset: 0x1000_0000,
                file_offset: 0x1000_0000,
            },
        ]
    }

    #[test]
    fn cache_audit_totals() {
        let audit = CacheAudit::capture(&mappings(), &images(), &image_texts(), &subcaches());
        assert_eq!(audit.mapping_count, 2);
        assert_eq!(audit.mapping_bytes, 0x18_0000);
        assert_eq!(audit.image_count, 2);
        assert_eq!(audit.image_text_count, 2);
        assert_eq!(audit.text_bytes, 0xC000);
        assert_eq!(audit.subcache_count, 2);
        // init_prot 3 is read+write; 5 is read+execute.
        assert_eq!(audit.writable_mappings, 1);
    }

    #[test]
    fn address_lookups() {
        let texts = image_texts();
        let hit = image_text_containing(&texts, 0x1800_5000).unwrap();
        assert_eq!(hit.path, "/usr/lib/libSystem.B.dylib");
        assert!(image_text_containing(&texts, 0x1800_4000 + 0x8000).is_none());
        assert!(image_text_containing(&texts, 0x1000).is_none());

        let maps = mappings();
        assert_eq!(file_offset_for(&maps, 0x1800_1234), Some(0x1234));
        assert_eq!(
            file_offset_for(&maps, 0x1810_0100),
            Some(0x10_0000 + 0x100)
        );
        assert_eq!(file_offset_for(&maps, 0x2000_0000), None);
    }

    #[test]
    fn image_queries() {
        let images = images();
        let system = images_with_prefix(&images, "/System/");
        assert_eq!(system.len(), 1);
        assert!(system[0].path.contains("Foundation"));
        assert_eq!(
            images_by_address(&images),
            vec![
                "/usr/lib/libSystem.B.dylib",
                "/System/Library/Frameworks/Foundation.framework/Foundation"
            ]
        );
    }

    #[test]
    fn mapping_overlap_and_subcache() {
        assert!(overlapping_mappings(&mappings()).is_empty());
        let mut bad = mappings();
        bad.push(CacheMapping {
            address: 0x1808_0000,
            size: 0x1000,
            file_offset: 0,
            max_prot: 1,
            init_prot: 1,
        });
        assert_eq!(overlapping_mappings(&bad), vec![(0, 2)]);

        let subs = subcaches();
        assert_eq!(
            subcache_for_offset(&subs, 0x500).unwrap().cache_vm_offset,
            0
        );
        assert_eq!(
            subcache_for_offset(&subs, 0x2000_0000)
                .unwrap()
                .cache_vm_offset,
            0x1000_0000
        );
        assert!(subcache_for_offset(&[], 0).is_none());
    }

    #[test]
    fn header_summary_and_match() {
        let mut bytes = vec![0u8; crate::HEADER_SIZE];
        bytes[0..16].copy_from_slice(crate::CACHE_MAGIC_ARM64);
        bytes[20..24].copy_from_slice(&2u32.to_le_bytes()); // mapping_count
        bytes[28..32].copy_from_slice(&2u32.to_le_bytes()); // images_count
        bytes[208..212].copy_from_slice(&2u32.to_le_bytes()); // platform
        bytes[212..216].copy_from_slice(&1u32.to_le_bytes()); // format_version
        bytes[284..288].copy_from_slice(&3u32.to_le_bytes()); // sub_cache_array_count
        let header = CacheHeader::parse(&bytes).unwrap();
        assert_eq!(
            header_summary(&header),
            "platform 2 format 1 mappings 2 images 2 subcaches 3"
        );
        assert!(header_matches_tables(&header, &mappings(), &images()));
        assert!(!header_matches_tables(&header, &mappings()[..1], &images()));
    }
}
