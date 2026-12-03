//! Dyld-cache round 5 (Milestone 90): cache header
//! validation with mapping ranges.
//!
//! `CacheHeader::parse` checks the magic and count sanity;
//! this round validates the structure the way dyld's
//! cache loader does before trusting it: mapping ranges
//! sorted, non-overlapping, page-aligned, and inside the
//! file; protection bits within `VM_PROT` and `initProt`
//! a subset of `maxProt`; every image address inside a
//! mapping; the code-signature, slide-info, and
//! local-symbols ranges inside the file; the platform a
//! known `PLATFORM_*` value; subcache UUIDs distinct from
//! the main cache and each other. Violations are collected
//! with names so a corrupt cache reports every problem,
//! and `validate_header5` returns the first as a typed
//! error.

use crate::{CacheError, CacheHeader, CacheImage, CacheMapping, SubcacheEntry};

pub const VM_PROT_READ5: u32 = 0x1;
pub const VM_PROT_WRITE5: u32 = 0x2;
pub const VM_PROT_EXECUTE5: u32 = 0x4;
pub const VM_PROT_ALL5: u32 = VM_PROT_READ5 | VM_PROT_WRITE5 | VM_PROT_EXECUTE5;

/// Mapping addresses are page-aligned; arm64 caches use
/// 16K pages, x86_64 4K. The floor check is 4K.
pub const MAPPING_ALIGNMENT5: u64 = 0x1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeaderViolation5 {
    UnknownPlatform(u32),
    MappingNotSorted { index: usize },
    MappingOverlap { index: usize },
    MappingUnaligned { index: usize, address: u64 },
    MappingEmpty { index: usize },
    MappingBeyondFile { index: usize },
    MappingBadProt { index: usize, max_prot: u32, init_prot: u32 },
    ImageOutsideMappings { index: usize, address: u64 },
    RangeBeyondFile { field: &'static str },
    SubcacheUuidCollision { index: usize },
    DuplicateSubcacheUuid { index: usize },
    NoMappings,
    NoImages,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderReport5 {
    pub platform: u32,
    pub mapping_count: usize,
    pub image_count: usize,
    pub subcache_count: usize,
    pub total_mapped_bytes: u64,
    pub executable_mappings: usize,
    pub writable_mappings: usize,
}

fn platform_known5(platform: u32) -> bool {
    // PLATFORM_* from mach-o/loader.h: macOS 1, iOS 2,
    // tvOS 3, watchOS 4, bridgeOS 5, Mac Catalyst 6,
    // iOS Simulator 7, tvOS Simulator 8, watchOS
    // Simulator 9, DriverKit 10, visionOS 11, visionOS
    // Simulator 12.
    (1..=12).contains(&platform)
}

fn range_in_file5(offset: u64, size: u64, file_len: u64) -> bool {
    size == 0 || offset.checked_add(size).is_some_and(|end| end <= file_len)
}

/// Collect every structural violation in a parsed cache
/// header and its tables.
pub fn collect_violations5(
    header: &CacheHeader,
    mappings: &[CacheMapping],
    images: &[CacheImage],
    subcaches: &[SubcacheEntry],
    file_len: u64,
) -> Vec<HeaderViolation5> {
    let mut out = Vec::new();
    if !platform_known5(header.platform) {
        out.push(HeaderViolation5::UnknownPlatform(header.platform));
    }
    if mappings.is_empty() {
        out.push(HeaderViolation5::NoMappings);
    }
    if images.is_empty() {
        out.push(HeaderViolation5::NoImages);
    }
    for (index, mapping) in mappings.iter().enumerate() {
        if mapping.size == 0 {
            out.push(HeaderViolation5::MappingEmpty { index });
        }
        if mapping.address % MAPPING_ALIGNMENT5 != 0 {
            out.push(HeaderViolation5::MappingUnaligned {
                index,
                address: mapping.address,
            });
        }
        if !range_in_file5(mapping.file_offset, mapping.size, file_len) {
            out.push(HeaderViolation5::MappingBeyondFile { index });
        }
        if mapping.max_prot & !VM_PROT_ALL5 != 0
            || mapping.init_prot & !VM_PROT_ALL5 != 0
            || mapping.init_prot & !mapping.max_prot != 0
        {
            out.push(HeaderViolation5::MappingBadProt {
                index,
                max_prot: mapping.max_prot,
                init_prot: mapping.init_prot,
            });
        }
        if index > 0 {
            let prev = &mappings[index - 1];
            if mapping.address < prev.address {
                out.push(HeaderViolation5::MappingNotSorted { index });
            } else if mapping.address < prev.address.saturating_add(prev.size) {
                out.push(HeaderViolation5::MappingOverlap { index });
            }
        }
    }
    for (index, image) in images.iter().enumerate() {
        let inside = mappings.iter().any(|m| {
            image.address >= m.address
                && image.address < m.address.saturating_add(m.size)
        });
        if !inside {
            out.push(HeaderViolation5::ImageOutsideMappings {
                index,
                address: image.address,
            });
        }
    }
    for (field, offset, size) in [
        (
            "codeSignature",
            header.code_signature_offset,
            header.code_signature_size,
        ),
        ("slideInfo", header.slide_info_offset, header.slide_info_size),
        (
            "localSymbols",
            header.local_symbols_offset,
            header.local_symbols_size,
        ),
    ] {
        if !range_in_file5(offset, size, file_len) {
            out.push(HeaderViolation5::RangeBeyondFile { field });
        }
    }
    for (index, subcache) in subcaches.iter().enumerate() {
        if subcache.uuid == header.uuid {
            out.push(HeaderViolation5::SubcacheUuidCollision { index });
        }
        if subcaches[..index].iter().any(|s| s.uuid == subcache.uuid) {
            out.push(HeaderViolation5::DuplicateSubcacheUuid { index });
        }
    }
    out
}

/// Validate a cache header and tables; the first
/// violation becomes a typed `InvalidHeader` error naming
/// it, and a clean cache yields its summary report.
pub fn validate_header5(
    header: &CacheHeader,
    mappings: &[CacheMapping],
    images: &[CacheImage],
    subcaches: &[SubcacheEntry],
    file_len: u64,
) -> Result<HeaderReport5, CacheError> {
    let violations = collect_violations5(header, mappings, images, subcaches, file_len);
    if let Some(first) = violations.first() {
        return Err(CacheError::InvalidHeader(format!("{first:?}")));
    }
    Ok(HeaderReport5 {
        platform: header.platform,
        mapping_count: mappings.len(),
        image_count: images.len(),
        subcache_count: subcaches.len(),
        total_mapped_bytes: mappings.iter().map(|m| m.size).sum(),
        executable_mappings: mappings
            .iter()
            .filter(|m| m.init_prot & VM_PROT_EXECUTE5 != 0)
            .count(),
        writable_mappings: mappings
            .iter()
            .filter(|m| m.init_prot & VM_PROT_WRITE5 != 0)
            .count(),
    })
}

/// The mapping containing `address`, with the offset into
/// it and the file offset the address maps to.
pub fn mapping_for_address5(
    mappings: &[CacheMapping],
    address: u64,
) -> Option<(usize, u64, u64)> {
    mappings.iter().enumerate().find_map(|(index, m)| {
        if address >= m.address && address < m.address.saturating_add(m.size) {
            let offset = address - m.address;
            Some((index, offset, m.file_offset + offset))
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DyldCache;

    fn put_u32(file: &mut [u8], at: usize, v: u32) {
        file[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn put_u64(file: &mut [u8], at: usize, v: u64) {
        file[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }

    const PATH_A: &str = "/usr/lib/libA.dylib";
    const PATH_B: &str = "/usr/lib/libB.dylib";

    /// A clean two-mapping, two-image cache: mappings at
    /// 0x200 (RX text, RW data), images at 0x240, paths
    /// at 0x500, platform iOS (2).
    fn build_clean() -> Vec<u8> {
        let mut file = vec![0u8; 0x4000];
        file[0..16].copy_from_slice(crate::CACHE_MAGIC_ARM64);
        put_u32(&mut file, 16, 0x200); // mappingOffset
        put_u32(&mut file, 20, 2); // mappingCount
        put_u32(&mut file, 24, 0x240); // imagesOffset
        put_u32(&mut file, 28, 2); // imagesCount
        put_u64(&mut file, 56, 0x600); // slideInfoOffset
        put_u64(&mut file, 64, 0x20); // slideInfoSize
        put_u32(&mut file, 208, 2); // platform iOS
        put_u32(&mut file, 212, 1); // formatVersion
        file[88..104].copy_from_slice(&[7u8; 16]); // uuid
        // Mapping 0: text RX at 0x1000 file offset.
        put_u64(&mut file, 0x200, 0x1_0000_0000);
        put_u64(&mut file, 0x208, 0x1000);
        put_u64(&mut file, 0x210, 0x1000);
        put_u32(&mut file, 0x218, VM_PROT_READ5 | VM_PROT_EXECUTE5);
        put_u32(&mut file, 0x21c, VM_PROT_READ5 | VM_PROT_EXECUTE5);
        // Mapping 1: data RW at 0x2000 file offset.
        put_u64(&mut file, 0x220, 0x1_0000_1000);
        put_u64(&mut file, 0x228, 0x1000);
        put_u64(&mut file, 0x230, 0x2000);
        put_u32(&mut file, 0x238, VM_PROT_READ5 | VM_PROT_WRITE5);
        put_u32(&mut file, 0x23c, VM_PROT_READ5 | VM_PROT_WRITE5);
        // Paths.
        file[0x500..0x500 + PATH_A.len()].copy_from_slice(PATH_A.as_bytes());
        let path_b = 0x500 + PATH_A.len() + 1;
        file[path_b..path_b + PATH_B.len()].copy_from_slice(PATH_B.as_bytes());
        // Images (address, modTime, inode, pathOffset u32).
        put_u64(&mut file, 0x240, 0x1_0000_0000);
        put_u32(&mut file, 0x258, 0x500);
        put_u64(&mut file, 0x260, 0x1_0000_0800);
        put_u32(&mut file, 0x278, path_b as u32);
        file
    }

    #[test]
    fn clean_cache_validates_with_report() {
        let bytes = build_clean();
        let cache = DyldCache::parse(&bytes).unwrap();
        let report = validate_header5(
            &cache.header,
            &cache.mappings,
            &cache.images,
            &cache.subcaches,
            bytes.len() as u64,
        )
        .unwrap();
        assert_eq!(report.platform, 2);
        assert_eq!(report.mapping_count, 2);
        assert_eq!(report.image_count, 2);
        assert_eq!(report.total_mapped_bytes, 0x2000);
        assert_eq!(report.executable_mappings, 1);
        assert_eq!(report.writable_mappings, 1);
        assert_eq!(
            mapping_for_address5(&cache.mappings, 0x1_0000_0800),
            Some((0, 0x800, 0x1800))
        );
        assert_eq!(
            mapping_for_address5(&cache.mappings, 0x1_0000_1800),
            Some((1, 0x800, 0x2800))
        );
        assert_eq!(mapping_for_address5(&cache.mappings, 0x1_0000_2000), None);
    }

    #[test]
    fn overlapping_and_unsorted_mappings_are_named() {
        let mut bytes = build_clean();
        // Mapping 1 starts inside mapping 0.
        put_u64(&mut bytes, 0x220, 0x1_0000_0800);
        let cache = DyldCache::parse(&bytes).unwrap();
        let violations = collect_violations5(
            &cache.header,
            &cache.mappings,
            &cache.images,
            &cache.subcaches,
            bytes.len() as u64,
        );
        assert!(violations.contains(&HeaderViolation5::MappingOverlap { index: 1 }));
        assert!(validate_header5(
            &cache.header,
            &cache.mappings,
            &cache.images,
            &cache.subcaches,
            bytes.len() as u64
        )
        .is_err());
        // Swap the mapping addresses: now unsorted.
        let mut bytes = build_clean();
        put_u64(&mut bytes, 0x200, 0x1_0000_1000);
        put_u64(&mut bytes, 0x220, 0x1_0000_0000);
        let cache = DyldCache::parse(&bytes).unwrap();
        let violations = collect_violations5(
            &cache.header,
            &cache.mappings,
            &cache.images,
            &cache.subcaches,
            bytes.len() as u64,
        );
        assert!(violations.contains(&HeaderViolation5::MappingNotSorted { index: 1 }));
    }

    #[test]
    fn bad_prot_unaligned_and_beyond_file_are_named() {
        let mut bytes = build_clean();
        // initProt gains WRITE while maxProt lacks it.
        put_u32(&mut bytes, 0x21c, VM_PROT_READ5 | VM_PROT_WRITE5 | VM_PROT_EXECUTE5);
        // Mapping 1 unaligned and past the file end.
        put_u64(&mut bytes, 0x220, 0x1_0000_1800);
        put_u64(&mut bytes, 0x230, 0x3f00);
        let cache = DyldCache::parse(&bytes).unwrap();
        let violations = collect_violations5(
            &cache.header,
            &cache.mappings,
            &cache.images,
            &cache.subcaches,
            bytes.len() as u64,
        );
        assert!(violations.contains(&HeaderViolation5::MappingBadProt {
            index: 0,
            max_prot: VM_PROT_READ5 | VM_PROT_EXECUTE5,
            init_prot: VM_PROT_READ5 | VM_PROT_WRITE5 | VM_PROT_EXECUTE5,
        }));
        assert!(violations.contains(&HeaderViolation5::MappingUnaligned {
            index: 1,
            address: 0x1_0000_1800,
        }));
        assert!(violations.contains(&HeaderViolation5::MappingBeyondFile { index: 1 }));
    }

    #[test]
    fn image_outside_mappings_and_unknown_platform() {
        let mut bytes = build_clean();
        put_u64(&mut bytes, 0x260, 0x2_0000_0000); // image B address
        put_u32(&mut bytes, 208, 99); // platform
        let cache = DyldCache::parse(&bytes).unwrap();
        let violations = collect_violations5(
            &cache.header,
            &cache.mappings,
            &cache.images,
            &cache.subcaches,
            bytes.len() as u64,
        );
        assert!(violations.contains(&HeaderViolation5::UnknownPlatform(99)));
        assert!(violations.contains(&HeaderViolation5::ImageOutsideMappings {
            index: 1,
            address: 0x2_0000_0000,
        }));
    }

    #[test]
    fn ranges_and_subcache_uuids_checked() {
        let bytes = build_clean();
        let cache = DyldCache::parse(&bytes).unwrap();
        let mut header = cache.header.clone();
        header.slide_info_offset = 0x3ff0;
        header.slide_info_size = 0x40;
        let subcaches = vec![
            SubcacheEntry {
                uuid: [7u8; 16],
                cache_vm_offset: 0,
                file_offset: 0,
            },
            SubcacheEntry {
                uuid: [9u8; 16],
                cache_vm_offset: 0,
                file_offset: 0,
            },
            SubcacheEntry {
                uuid: [9u8; 16],
                cache_vm_offset: 0,
                file_offset: 0,
            },
        ];
        let violations = collect_violations5(
            &header,
            &cache.mappings,
            &cache.images,
            &subcaches,
            bytes.len() as u64,
        );
        assert!(violations.contains(&HeaderViolation5::RangeBeyondFile {
            field: "slideInfo"
        }));
        assert!(violations.contains(&HeaderViolation5::SubcacheUuidCollision { index: 0 }));
        assert!(violations.contains(&HeaderViolation5::DuplicateSubcacheUuid { index: 2 }));
        // A zero-size range at any offset is in-file.
        header.slide_info_size = 0;
        let violations = collect_violations5(
            &header,
            &cache.mappings,
            &cache.images,
            &[],
            bytes.len() as u64,
        );
        assert!(violations.is_empty());
    }
}
