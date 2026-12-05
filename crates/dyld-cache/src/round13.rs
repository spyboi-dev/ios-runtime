//! Dyld-cache round 13 (Milestone 122): header and table
//! cross-validation.
//!
//! Round 5 checks mapping ranges, protections, and the named
//! payload ranges. This round cross-checks the header against
//! the tables it describes: header counts against table
//! lengths, table extents and named file regions against the
//! file and each other, mapping file ranges against each
//! other, image paths and addresses for duplicates, image-text
//! entries against the image table and the executable
//! mappings, subcache VM offsets for order and alignment, the
//! dyld base address against the mappings, and extended
//! header fields against the header size that carries them.
//! Violations are collected; `validate13` returns the first
//! as a typed error.

use crate::{
    CacheError, CacheHeader, CacheImage, CacheImageText, CacheMapping, SubcacheEntry,
    HEADER_SIZE, HEADER_V1_EXT_SIZE, IMAGE_INFO_SIZE, IMAGE_TEXT_INFO_SIZE, MAPPING_INFO_SIZE,
    SUBCACHE_ENTRY_SIZE,
};
use std::collections::HashSet;

pub const PAGE_ALIGNMENT13: u64 = 0x1000;
pub const LOCAL_SYMBOLS_INFO_SIZE13: u64 = 24;
pub const VM_PROT_EXECUTE13: u32 = 0x4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeaderViolation13 {
    CountMismatch { field: &'static str, header: u64, actual: u64 },
    TableBeyondFile { field: &'static str },
    RegionBeyondFile { field: &'static str },
    RegionOverlap { first: &'static str, second: &'static str },
    AddressOutsideMappings { field: &'static str },
    MappingFileOverlap { index: usize },
    MappingFileUnaligned { index: usize, file_offset: u64 },
    ImagePathEmpty { index: usize },
    ImagePathNotAbsolute { index: usize },
    DuplicateImagePath { index: usize },
    DuplicateImageAddress { index: usize },
    ImageTextPathUnknown { index: usize },
    ImageTextAddressMismatch { index: usize },
    ImageTextOutsideExecutable { index: usize },
    DuplicateImageTextPath { index: usize },
    DuplicateImageTextUuid { index: usize },
    ZeroImageTextUuid { index: usize },
    SubcacheVmOffsetUnsorted { index: usize },
    SubcacheVmOffsetUnaligned { index: usize, offset: u64 },
    DuplicateSubcacheVmOffset { index: usize },
    SubcacheFileOffsetUnaligned { index: usize, offset: u64 },
    DyldBaseOutsideMappings { address: u64 },
    LocalSymbolsTooSmall { size: u64 },
    UnknownCacheType { cache_type: u64 },
    UnknownFormatVersion { format_version: u32 },
    ExtendedFieldWithoutHeader { field: &'static str },
    SubcacheArrayMissing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderReport13 {
    pub mapping_count: usize,
    pub image_count: usize,
    pub image_text_count: usize,
    pub subcache_count: usize,
    pub total_mapped_bytes: u64,
    pub executable_mappings: usize,
    pub writable_mappings: usize,
    pub file_regions_checked: usize,
    pub violations: Vec<HeaderViolation13>,
}

fn range_in_file13(offset: u64, size: u64, file_len: u64) -> bool {
    size == 0 || offset.checked_add(size).is_some_and(|end| end <= file_len)
}

fn range_in_mapping13(mapping: &CacheMapping, addr: u64, size: u64) -> bool {
    addr >= mapping.address
        && addr
            .checked_add(size)
            .is_some_and(|end| end <= mapping.address.saturating_add(mapping.size))
}

fn ranges_overlap13(a_start: u64, a_size: u64, b_start: u64, b_size: u64) -> bool {
    a_size > 0
        && b_size > 0
        && a_start < b_start.saturating_add(b_size)
        && b_start < a_start.saturating_add(a_size)
}

pub fn collect_violations13(
    header: &CacheHeader,
    mappings: &[CacheMapping],
    images: &[CacheImage],
    image_texts: &[CacheImageText],
    subcaches: &[SubcacheEntry],
    file_len: u64,
    header_size: usize,
) -> Vec<HeaderViolation13> {
    let mut out = Vec::new();

    if header.mapping_count as u64 != mappings.len() as u64 {
        out.push(HeaderViolation13::CountMismatch {
            field: "mappings",
            header: header.mapping_count as u64,
            actual: mappings.len() as u64,
        });
    }
    if header.images_count as u64 != images.len() as u64 {
        out.push(HeaderViolation13::CountMismatch {
            field: "images",
            header: header.images_count as u64,
            actual: images.len() as u64,
        });
    }
    if header.images_text_count != image_texts.len() as u64 {
        out.push(HeaderViolation13::CountMismatch {
            field: "image texts",
            header: header.images_text_count,
            actual: image_texts.len() as u64,
        });
    }
    match header.sub_cache_array_count {
        Some(count) if count as u64 != subcaches.len() as u64 => {
            out.push(HeaderViolation13::CountMismatch {
                field: "subcaches",
                header: count as u64,
                actual: subcaches.len() as u64,
            });
        }
        None if !subcaches.is_empty() => {
            out.push(HeaderViolation13::CountMismatch {
                field: "subcaches",
                header: 0,
                actual: subcaches.len() as u64,
            });
        }
        _ => {}
    }

    let mapping_table_size = header.mapping_count as u64 * MAPPING_INFO_SIZE as u64;
    let images_table_size = header.images_count as u64 * IMAGE_INFO_SIZE as u64;
    let image_text_table_size = header.images_text_count * IMAGE_TEXT_INFO_SIZE as u64;
    let subcache_array_size = header.sub_cache_array_count.unwrap_or(0) as u64 * SUBCACHE_ENTRY_SIZE as u64;
    let branch_pools_size = header.branch_pools_count as u64 * 8;

    let tables: [(&'static str, u64, u64); 5] = [
        ("mapping table", header.mapping_offset as u64, mapping_table_size),
        ("images table", header.images_offset as u64, images_table_size),
        ("image text table", header.images_text_offset, image_text_table_size),
        (
            "subcache array",
            header.sub_cache_array_offset.unwrap_or(0),
            subcache_array_size,
        ),
        ("branch pools", header.branch_pools_offset as u64, branch_pools_size),
    ];
    for (field, offset, size) in tables {
        if !range_in_file13(offset, size, file_len) {
            out.push(HeaderViolation13::TableBeyondFile { field });
        }
    }

    let payload_regions: [(&'static str, u64, u64); 3] = [
        ("code signature", header.code_signature_offset, header.code_signature_size),
        ("slide info", header.slide_info_offset, header.slide_info_size),
        ("local symbols", header.local_symbols_offset, header.local_symbols_size),
    ];
    for (field, offset, size) in payload_regions {
        if !range_in_file13(offset, size, file_len) {
            out.push(HeaderViolation13::RegionBeyondFile { field });
        }
    }

    let mut regions: Vec<(&'static str, u64, u64)> = Vec::new();
    regions.extend(tables.iter().copied());
    regions.extend(payload_regions.iter().copied());
    for i in 0..regions.len() {
        for j in (i + 1)..regions.len() {
            let (first, a_off, a_size) = regions[i];
            let (second, b_off, b_size) = regions[j];
            if ranges_overlap13(a_off, a_size, b_off, b_size) {
                out.push(HeaderViolation13::RegionOverlap { first, second });
            }
        }
    }

    let vm_regions: [(&'static str, u64, u64); 4] = [
        ("accelerate info", header.accelerate_info_addr, header.accelerate_info_size),
        ("patch info", header.patch_info_addr, header.patch_info_size),
        ("program closures", header.prog_closures_addr, header.prog_closures_size),
        ("program closures trie", header.prog_closures_trie_addr, header.prog_closures_trie_size),
    ];
    for (field, addr, size) in vm_regions {
        if size > 0 && !mappings.iter().any(|m| range_in_mapping13(m, addr, size)) {
            out.push(HeaderViolation13::AddressOutsideMappings { field });
        }
    }

    for (index, mapping) in mappings.iter().enumerate() {
        if mapping.size > 0 && mapping.file_offset % PAGE_ALIGNMENT13 != 0 {
            out.push(HeaderViolation13::MappingFileUnaligned {
                index,
                file_offset: mapping.file_offset,
            });
        }
        for prev in &mappings[..index] {
            if ranges_overlap13(
                prev.file_offset,
                prev.size,
                mapping.file_offset,
                mapping.size,
            ) {
                out.push(HeaderViolation13::MappingFileOverlap { index });
                break;
            }
        }
    }

    let mut image_paths: HashSet<&str> = HashSet::new();
    let mut image_addresses: HashSet<u64> = HashSet::new();
    for (index, image) in images.iter().enumerate() {
        if image.path.is_empty() {
            out.push(HeaderViolation13::ImagePathEmpty { index });
        } else if !image.path.starts_with('/') {
            out.push(HeaderViolation13::ImagePathNotAbsolute { index });
        }
        if !image_paths.insert(image.path.as_str()) {
            out.push(HeaderViolation13::DuplicateImagePath { index });
        }
        if !image_addresses.insert(image.address) {
            out.push(HeaderViolation13::DuplicateImageAddress { index });
        }
    }

    let mut text_paths: HashSet<&str> = HashSet::new();
    let mut text_uuids: HashSet<[u8; 16]> = HashSet::new();
    for (index, text) in image_texts.iter().enumerate() {
        if !text_paths.insert(text.path.as_str()) {
            out.push(HeaderViolation13::DuplicateImageTextPath { index });
        }
        if text.uuid == [0u8; 16] {
            out.push(HeaderViolation13::ZeroImageTextUuid { index });
        } else if !text_uuids.insert(text.uuid) {
            out.push(HeaderViolation13::DuplicateImageTextUuid { index });
        }
        match images.iter().find(|image| image.path == text.path) {
            None => out.push(HeaderViolation13::ImageTextPathUnknown { index }),
            Some(image) => {
                if image.address != text.load_address {
                    out.push(HeaderViolation13::ImageTextAddressMismatch { index });
                }
            }
        }
        let executable = mappings.iter().any(|m| {
            m.init_prot & VM_PROT_EXECUTE13 != 0
                && range_in_mapping13(m, text.load_address, text.text_segment_size as u64)
        });
        if !executable {
            out.push(HeaderViolation13::ImageTextOutsideExecutable { index });
        }
    }

    let mut vm_offsets: HashSet<u64> = HashSet::new();
    for (index, subcache) in subcaches.iter().enumerate() {
        if subcache.cache_vm_offset % PAGE_ALIGNMENT13 != 0 {
            out.push(HeaderViolation13::SubcacheVmOffsetUnaligned {
                index,
                offset: subcache.cache_vm_offset,
            });
        }
        if subcache.file_offset % PAGE_ALIGNMENT13 != 0 {
            out.push(HeaderViolation13::SubcacheFileOffsetUnaligned {
                index,
                offset: subcache.file_offset,
            });
        }
        if !vm_offsets.insert(subcache.cache_vm_offset) {
            out.push(HeaderViolation13::DuplicateSubcacheVmOffset { index });
        }
        if index > 0 && subcache.cache_vm_offset < subcaches[index - 1].cache_vm_offset {
            out.push(HeaderViolation13::SubcacheVmOffsetUnsorted { index });
        }
    }

    if !mappings
        .iter()
        .any(|m| range_in_mapping13(m, header.dyld_base_address, 1))
    {
        out.push(HeaderViolation13::DyldBaseOutsideMappings {
            address: header.dyld_base_address,
        });
    }

    if header.local_symbols_size > 0 && header.local_symbols_size < LOCAL_SYMBOLS_INFO_SIZE13 {
        out.push(HeaderViolation13::LocalSymbolsTooSmall {
            size: header.local_symbols_size,
        });
    }

    if header.cache_type > 3 {
        out.push(HeaderViolation13::UnknownCacheType {
            cache_type: header.cache_type,
        });
    }
    if !(1..=2).contains(&header.format_version) {
        out.push(HeaderViolation13::UnknownFormatVersion {
            format_version: header.format_version,
        });
    }

    if header_size < HEADER_V1_EXT_SIZE {
        if header.dylibs_expected_on_disk.is_some() {
            out.push(HeaderViolation13::ExtendedFieldWithoutHeader {
                field: "dylibsExpectedOnDisk",
            });
        }
        if header.symbol_file_uuid.is_some() {
            out.push(HeaderViolation13::ExtendedFieldWithoutHeader {
                field: "symbolFileUUID",
            });
        }
    }
    if header_size < HEADER_SIZE && header.sub_cache_array_offset.is_some() {
        out.push(HeaderViolation13::ExtendedFieldWithoutHeader {
            field: "subCacheArrayOffset",
        });
    }
    if header_size >= HEADER_SIZE && header.sub_cache_array_offset.is_none() {
        out.push(HeaderViolation13::SubcacheArrayMissing);
    }

    out
}

pub fn report13(
    header: &CacheHeader,
    mappings: &[CacheMapping],
    images: &[CacheImage],
    image_texts: &[CacheImageText],
    subcaches: &[SubcacheEntry],
    file_len: u64,
    header_size: usize,
) -> HeaderReport13 {
    HeaderReport13 {
        mapping_count: mappings.len(),
        image_count: images.len(),
        image_text_count: image_texts.len(),
        subcache_count: subcaches.len(),
        total_mapped_bytes: mappings.iter().map(|m| m.size).sum(),
        executable_mappings: mappings
            .iter()
            .filter(|m| m.init_prot & VM_PROT_EXECUTE13 != 0)
            .count(),
        writable_mappings: mappings.iter().filter(|m| m.init_prot & 0x2 != 0).count(),
        file_regions_checked: 8,
        violations: collect_violations13(
            header,
            mappings,
            images,
            image_texts,
            subcaches,
            file_len,
            header_size,
        ),
    }
}

pub fn validate13(
    header: &CacheHeader,
    mappings: &[CacheMapping],
    images: &[CacheImage],
    image_texts: &[CacheImageText],
    subcaches: &[SubcacheEntry],
    file_len: u64,
    header_size: usize,
) -> Result<HeaderReport13, CacheError> {
    let report = report13(
        header,
        mappings,
        images,
        image_texts,
        subcaches,
        file_len,
        header_size,
    );
    match report.violations.first() {
        Some(violation) => Err(CacheError::InvalidHeader(format!("{violation:?}"))),
        None => Ok(report),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CACHE_MAGIC_ARM64;

    const FILE_LEN: u64 = 0x40000;
    const BASE: u64 = 0x180000000;

    fn valid_header() -> CacheHeader {
        CacheHeader {
            magic: *CACHE_MAGIC_ARM64,
            mapping_offset: 0x200,
            mapping_count: 2,
            images_offset: 0x400,
            images_count: 2,
            dyld_base_address: BASE,
            code_signature_offset: 0x30000,
            code_signature_size: 0x1000,
            slide_info_offset: 0x31000,
            slide_info_size: 0x100,
            local_symbols_offset: 0x32000,
            local_symbols_size: 0x1000,
            uuid: [1; 16],
            cache_type: 2,
            branch_pools_offset: 0x900,
            branch_pools_count: 4,
            accelerate_info_addr: BASE,
            accelerate_info_size: 0x100,
            images_text_offset: 0x600,
            images_text_count: 2,
            patch_info_addr: 0,
            patch_info_size: 0,
            prog_closures_addr: 0,
            prog_closures_size: 0,
            prog_closures_trie_addr: 0,
            prog_closures_trie_size: 0,
            platform: 2,
            format_version: 1,
            dylibs_expected_on_disk: Some(0),
            simulator: Some(0),
            dyld_in_cache_mh: Some(BASE),
            dyld_in_cache_entry: Some(BASE + 0x1000),
            cache_sub_type: Some(0),
            symbol_file_uuid: Some([2; 16]),
            sub_cache_array_offset: Some(0x800),
            sub_cache_array_count: Some(1),
        }
    }

    fn valid_mappings() -> Vec<CacheMapping> {
        vec![
            CacheMapping {
                address: BASE,
                size: 0x20000,
                file_offset: 0x4000,
                max_prot: 5,
                init_prot: 5,
            },
            CacheMapping {
                address: BASE + 0x20000,
                size: 0x10000,
                file_offset: 0x24000,
                max_prot: 3,
                init_prot: 3,
            },
        ]
    }

    fn valid_images() -> Vec<CacheImage> {
        vec![
            CacheImage {
                address: BASE,
                mod_time: 0,
                inode: 1,
                path: "/usr/lib/libSystem.B.dylib".to_string(),
            },
            CacheImage {
                address: BASE + 0x10000,
                mod_time: 0,
                inode: 2,
                path: "/System/Library/Frameworks/Foundation.framework/Foundation".to_string(),
            },
        ]
    }

    fn valid_texts() -> Vec<CacheImageText> {
        vec![
            CacheImageText {
                uuid: [3; 16],
                load_address: BASE,
                text_segment_size: 0x8000,
                path: "/usr/lib/libSystem.B.dylib".to_string(),
            },
            CacheImageText {
                uuid: [4; 16],
                load_address: BASE + 0x10000,
                text_segment_size: 0x8000,
                path: "/System/Library/Frameworks/Foundation.framework/Foundation".to_string(),
            },
        ]
    }

    fn valid_subcaches() -> Vec<SubcacheEntry> {
        vec![SubcacheEntry {
            uuid: [9; 16],
            cache_vm_offset: 0x40000,
            file_offset: 0,
        }]
    }

    fn violations(
        header: &CacheHeader,
        mappings: &[CacheMapping],
        images: &[CacheImage],
        texts: &[CacheImageText],
        subcaches: &[SubcacheEntry],
    ) -> Vec<HeaderViolation13> {
        collect_violations13(header, mappings, images, texts, subcaches, FILE_LEN, HEADER_SIZE)
    }

    #[test]
    fn valid_cache_passes_cross_validation() {
        let report = validate13(
            &valid_header(),
            &valid_mappings(),
            &valid_images(),
            &valid_texts(),
            &valid_subcaches(),
            FILE_LEN,
            HEADER_SIZE,
        )
        .unwrap();
        assert_eq!(report.mapping_count, 2);
        assert_eq!(report.image_count, 2);
        assert_eq!(report.image_text_count, 2);
        assert_eq!(report.subcache_count, 1);
        assert_eq!(report.total_mapped_bytes, 0x30000);
        assert_eq!(report.executable_mappings, 1);
        assert_eq!(report.writable_mappings, 1);
        assert!(report.violations.is_empty());
    }

    #[test]
    fn header_count_mismatches_are_reported() {
        let mut header = valid_header();
        header.images_count = 3;
        let found = violations(&header, &valid_mappings(), &valid_images(), &valid_texts(), &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::CountMismatch {
            field: "images",
            header: 3,
            actual: 2,
        }));
        let mut header = valid_header();
        header.sub_cache_array_count = Some(2);
        let found = violations(&header, &valid_mappings(), &valid_images(), &valid_texts(), &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::CountMismatch {
            field: "subcaches",
            header: 2,
            actual: 1,
        }));
    }

    #[test]
    fn tables_and_regions_beyond_the_file_are_reported() {
        let mut header = valid_header();
        header.images_offset = 0x3fff0;
        let found = violations(&header, &valid_mappings(), &valid_images(), &valid_texts(), &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::TableBeyondFile { field: "images table" }));
        let mut header = valid_header();
        header.code_signature_size = 0x20000;
        let found = violations(&header, &valid_mappings(), &valid_images(), &valid_texts(), &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::RegionBeyondFile { field: "code signature" }));
    }

    #[test]
    fn overlapping_file_regions_are_reported() {
        let mut header = valid_header();
        header.slide_info_offset = 0x30800;
        let found = violations(&header, &valid_mappings(), &valid_images(), &valid_texts(), &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::RegionOverlap {
            first: "code signature",
            second: "slide info",
        }));
    }

    #[test]
    fn vm_regions_outside_mappings_are_reported() {
        let mut header = valid_header();
        header.patch_info_addr = BASE + 0x90000;
        header.patch_info_size = 0x100;
        let found = violations(&header, &valid_mappings(), &valid_images(), &valid_texts(), &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::AddressOutsideMappings { field: "patch info" }));
    }

    #[test]
    fn mapping_file_ranges_must_be_aligned_and_disjoint() {
        let mut mappings = valid_mappings();
        mappings[1].file_offset = 0x5000;
        let found = violations(&valid_header(), &mappings, &valid_images(), &valid_texts(), &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::MappingFileOverlap { index: 1 }));
        let mut mappings = valid_mappings();
        mappings[0].file_offset = 0x4001;
        let found = violations(&valid_header(), &mappings, &valid_images(), &valid_texts(), &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::MappingFileUnaligned {
            index: 0,
            file_offset: 0x4001,
        }));
    }

    #[test]
    fn image_paths_and_addresses_must_be_unique_and_absolute() {
        let mut images = valid_images();
        images[1].path = images[0].path.clone();
        let found = violations(&valid_header(), &valid_mappings(), &images, &valid_texts(), &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::DuplicateImagePath { index: 1 }));
        let mut images = valid_images();
        images[1].address = images[0].address;
        let found = violations(&valid_header(), &valid_mappings(), &images, &valid_texts(), &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::DuplicateImageAddress { index: 1 }));
        let mut images = valid_images();
        images[0].path = "relative.dylib".to_string();
        let found = violations(&valid_header(), &valid_mappings(), &images, &valid_texts(), &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::ImagePathNotAbsolute { index: 0 }));
        let mut images = valid_images();
        images[0].path = String::new();
        let found = violations(&valid_header(), &valid_mappings(), &images, &valid_texts(), &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::ImagePathEmpty { index: 0 }));
    }

    #[test]
    fn image_texts_must_match_images_and_executable_mappings() {
        let mut texts = valid_texts();
        texts[0].path = "/usr/lib/libMissing.dylib".to_string();
        let found = violations(&valid_header(), &valid_mappings(), &valid_images(), &texts, &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::ImageTextPathUnknown { index: 0 }));
        let mut texts = valid_texts();
        texts[1].load_address = BASE + 0x18000;
        let found = violations(&valid_header(), &valid_mappings(), &valid_images(), &texts, &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::ImageTextAddressMismatch { index: 1 }));
        let mut texts = valid_texts();
        texts[0].load_address = BASE + 0x20000;
        texts[0].path = "/usr/lib/libSystem.B.dylib".to_string();
        let mut images = valid_images();
        images[0].address = BASE + 0x20000;
        let found = violations(&valid_header(), &valid_mappings(), &images, &texts, &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::ImageTextOutsideExecutable { index: 0 }));
    }

    #[test]
    fn image_text_uuids_must_be_unique_and_nonzero() {
        let mut texts = valid_texts();
        texts[1].uuid = texts[0].uuid;
        let found = violations(&valid_header(), &valid_mappings(), &valid_images(), &texts, &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::DuplicateImageTextUuid { index: 1 }));
        let mut texts = valid_texts();
        texts[0].uuid = [0; 16];
        let found = violations(&valid_header(), &valid_mappings(), &valid_images(), &texts, &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::ZeroImageTextUuid { index: 0 }));
    }

    #[test]
    fn subcache_offsets_must_be_sorted_aligned_and_unique() {
        let mut subcaches = valid_subcaches();
        subcaches.push(SubcacheEntry {
            uuid: [10; 16],
            cache_vm_offset: 0x20000,
            file_offset: 0,
        });
        let mut header = valid_header();
        header.sub_cache_array_count = Some(2);
        let found = violations(&header, &valid_mappings(), &valid_images(), &valid_texts(), &subcaches);
        assert!(found.contains(&HeaderViolation13::SubcacheVmOffsetUnsorted { index: 1 }));
        let mut subcaches = valid_subcaches();
        subcaches[0].cache_vm_offset = 0x40001;
        let found = violations(&valid_header(), &valid_mappings(), &valid_images(), &valid_texts(), &subcaches);
        assert!(found.contains(&HeaderViolation13::SubcacheVmOffsetUnaligned {
            index: 0,
            offset: 0x40001,
        }));
        let mut subcaches = valid_subcaches();
        subcaches.push(SubcacheEntry {
            uuid: [11; 16],
            cache_vm_offset: 0x40000,
            file_offset: 0x1000,
        });
        let mut header = valid_header();
        header.sub_cache_array_count = Some(2);
        let found = violations(&header, &valid_mappings(), &valid_images(), &valid_texts(), &subcaches);
        assert!(found.contains(&HeaderViolation13::DuplicateSubcacheVmOffset { index: 1 }));
    }

    #[test]
    fn dyld_base_and_local_symbols_are_checked() {
        let mut header = valid_header();
        header.dyld_base_address = BASE + 0x90000;
        let found = violations(&header, &valid_mappings(), &valid_images(), &valid_texts(), &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::DyldBaseOutsideMappings {
            address: BASE + 0x90000,
        }));
        let mut header = valid_header();
        header.local_symbols_size = 8;
        let found = violations(&header, &valid_mappings(), &valid_images(), &valid_texts(), &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::LocalSymbolsTooSmall { size: 8 }));
    }

    #[test]
    fn cache_type_format_and_extended_fields_are_checked() {
        let mut header = valid_header();
        header.cache_type = 9;
        header.format_version = 7;
        let found = violations(&header, &valid_mappings(), &valid_images(), &valid_texts(), &valid_subcaches());
        assert!(found.contains(&HeaderViolation13::UnknownCacheType { cache_type: 9 }));
        assert!(found.contains(&HeaderViolation13::UnknownFormatVersion { format_version: 7 }));
        let found = collect_violations13(
            &valid_header(),
            &valid_mappings(),
            &valid_images(),
            &valid_texts(),
            &valid_subcaches(),
            FILE_LEN,
            232,
        );
        assert!(found.contains(&HeaderViolation13::ExtendedFieldWithoutHeader {
            field: "subCacheArrayOffset",
        }));
        let mut header = valid_header();
        header.sub_cache_array_offset = None;
        header.sub_cache_array_count = None;
        let found = violations(&header, &valid_mappings(), &valid_images(), &valid_texts(), &[]);
        assert!(found.contains(&HeaderViolation13::SubcacheArrayMissing));
    }

    #[test]
    fn validate13_returns_the_first_violation_as_a_typed_error() {
        let mut header = valid_header();
        header.dyld_base_address = 0;
        let result = validate13(
            &header,
            &valid_mappings(),
            &valid_images(),
            &valid_texts(),
            &valid_subcaches(),
            FILE_LEN,
            HEADER_SIZE,
        );
        assert!(matches!(result, Err(CacheError::InvalidHeader(_))));
    }
}
