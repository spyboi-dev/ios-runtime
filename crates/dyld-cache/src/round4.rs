//! Dyld cache round 4 (Milestone 86): mapping a cache
//! image into memory and applying slide info to the mapped
//! image segment by segment.
//!
//! `map_image4` lays an image's segments out at their
//! preferred vmaddrs relative to the image base, recording
//! each segment's protections; file bytes land at
//! `vmaddr - base`, zero-fill covers the rest of `vmsize`.
//! `slide_image4` then rebases the slide-info chains, but
//! only on pages inside writable segments: a chain start
//! on a read-only page is a typed error, not a silent
//! write, and a rebased pointer that lands outside the
//! image's vm range is refused. Slide 0 writes nothing.
//! Slides compose: applying slide `a` then slide `b`
//! equals applying `a + b` once, because rebasing adds to
//! the pointer's low bits while preserving the chain
//! metadata in the high bits.

use super::round3::{SlideInfo3, SLIDE_PAGE_NO_REBASE3};
use super::{CacheError, DyldCache};
use macho_parser::MachOImage;

/// `VM_PROT_WRITE`.
pub const PROT_WRITE4: u32 = 0x2;

/// One mapped segment of an image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentMap4 {
    pub name: String,
    pub vmaddr: u64,
    pub vmsize: u64,
    pub fileoff: u64,
    pub filesize: u64,
    pub initprot: u32,
    /// Offset of the segment inside the mapped buffer.
    pub buffer_offset: usize,
}

impl SegmentMap4 {
    pub fn writable(&self) -> bool {
        self.initprot & PROT_WRITE4 != 0
    }

    pub fn contains_vmaddr(&self, addr: u64) -> bool {
        addr >= self.vmaddr && addr < self.vmaddr + self.vmsize
    }
}

/// An image mapped into a flat buffer at its preferred
/// layout.
#[derive(Debug, Clone)]
pub struct MappedImage4 {
    pub path: String,
    pub base: u64,
    pub bytes: Vec<u8>,
    pub segments: Vec<SegmentMap4>,
    /// Total slide applied so far; rebased pointers are
    /// validated against the range this implies.
    pub applied_slide: u64,
}

impl MappedImage4 {
    pub fn vm_end(&self) -> u64 {
        self.base + self.bytes.len() as u64
    }

    pub fn segment_at(&self, vmaddr: u64) -> Option<&SegmentMap4> {
        self.segments.iter().find(|s| s.contains_vmaddr(vmaddr))
    }

    pub fn read_u64_at(&self, vmaddr: u64) -> Option<u64> {
        let offset = vmaddr.checked_sub(self.base)? as usize;
        let bytes = self.bytes.get(offset..offset + 8)?;
        Some(u64::from_le_bytes(bytes.try_into().unwrap()))
    }
}

/// Map the cache image at `path`: segments land at
/// `vmaddr - base` with file bytes copied and the
/// zero-fill tail left zero. Overlapping segments and
/// segments whose file range escapes the image bytes are
/// refused.
pub fn map_image4(cache: &DyldCache, path: &str) -> Result<MappedImage4, CacheError> {
    let (image, file_bytes) = cache.load_image(path)?;
    map_parsed4(path, &image, &file_bytes)
}

/// Map an already-parsed image. Split from [`map_image4`]
/// so tests can map synthetic images without a cache.
pub fn map_parsed4(
    path: &str,
    image: &MachOImage,
    file_bytes: &[u8],
) -> Result<MappedImage4, CacheError> {
    if image.segments.is_empty() {
        return Err(CacheError::InvalidHeader(format!(
            "image {path} has no segments"
        )));
    }
    let base = image
        .segments
        .iter()
        .map(|s| s.vmaddr)
        .min()
        .unwrap_or(0);
    let end = image
        .segments
        .iter()
        .map(|s| s.vmaddr + s.vmsize)
        .max()
        .unwrap_or(base);
    let mut segments: Vec<SegmentMap4> = Vec::new();
    for segment in &image.segments {
        if segment.filesize > segment.vmsize {
            return Err(CacheError::InvalidHeader(format!(
                "segment {} filesize exceeds vmsize",
                segment.name
            )));
        }
        let file_end = (segment.fileoff + segment.filesize) as usize;
        if file_end > file_bytes.len() {
            return Err(CacheError::Truncated {
                field: "segment file range",
                offset: segment.fileoff as usize,
            });
        }
        for other in &segments {
            let overlaps = segment.vmaddr < other.vmaddr + other.vmsize
                && other.vmaddr < segment.vmaddr + segment.vmsize;
            if overlaps {
                return Err(CacheError::InvalidHeader(format!(
                    "segments {} and {} overlap",
                    segment.name, other.name
                )));
            }
        }
        segments.push(SegmentMap4 {
            name: segment.name.clone(),
            vmaddr: segment.vmaddr,
            vmsize: segment.vmsize,
            fileoff: segment.fileoff,
            filesize: segment.filesize,
            initprot: segment.initprot,
            buffer_offset: (segment.vmaddr - base) as usize,
        });
    }
    let mut bytes = vec![0u8; (end - base) as usize];
    for segment in &segments {
        let src = &file_bytes[segment.fileoff as usize..(segment.fileoff + segment.filesize) as usize];
        bytes[segment.buffer_offset..segment.buffer_offset + src.len()].copy_from_slice(src);
    }
    Ok(MappedImage4 {
        path: path.to_string(),
        base,
        bytes,
        segments,
        applied_slide: 0,
    })
}

/// What sliding a mapped image did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SlideReport4 {
    pub rebased: usize,
    pub pages_rebased: usize,
    pub pages_skipped: usize,
}

/// Apply slide info to a mapped image. Chains run only on
/// pages inside writable segments; a chain start on any
/// other page is an error. Every rebased pointer must land
/// inside the image's vm range (after sliding). The whole
/// image is planned before any byte changes, so a failure
/// leaves the mapping untouched.
pub fn slide_image4(
    image: &mut MappedImage4,
    info: &SlideInfo3,
    slide: u64,
) -> Result<SlideReport4, CacheError> {
    let page_size = info.page_size as usize;
    let expected_pages = image.bytes.len().div_ceil(page_size);
    if info.page_starts.len() != expected_pages {
        return Err(CacheError::InvalidHeader(format!(
            "slide info covers {} pages, image maps {}",
            info.page_starts.len(),
            expected_pages
        )));
    }
    let mut report = SlideReport4::default();
    if slide == 0 {
        report.pages_skipped = info
            .page_starts
            .iter()
            .filter(|&&s| s != SLIDE_PAGE_NO_REBASE3)
            .count();
        return Ok(report);
    }
    let mut writes: Vec<(usize, u64)> = Vec::new();
    for (page_index, &start) in info.page_starts.iter().enumerate() {
        if start == SLIDE_PAGE_NO_REBASE3 {
            report.pages_skipped += 1;
            continue;
        }
        let page_vmaddr = image.base + (page_index * page_size) as u64;
        let Some(segment) = image.segment_at(page_vmaddr) else {
            return Err(CacheError::InvalidHeader(format!(
                "slide chain on unmapped page {page_index}"
            )));
        };
        if !segment.writable() {
            return Err(CacheError::InvalidHeader(format!(
                "slide chain on read-only page {page_index} in {}",
                segment.name
            )));
        }
        let page_at = page_index * page_size;
        let mut offset = match info.version {
            3 => start as usize * 8,
            _ => start as usize,
        };
        let mut steps = 0usize;
        loop {
            if offset + 8 > page_size {
                return Err(CacheError::InvalidHeader(format!(
                    "slide chain leaves page {page_index} at offset {offset}"
                )));
            }
            steps += 1;
            if steps > page_size / 8 {
                return Err(CacheError::InvalidHeader(format!(
                    "slide chain on page {page_index} does not terminate"
                )));
            }
            let at = page_at + offset;
            let raw = u64::from_le_bytes(image.bytes[at..at + 8].try_into().unwrap());
            let (pointer, high, delta) = match info.version {
                3 => (
                    raw & 0x00ff_ffff_ffff_ffff,
                    raw & 0xff00_0000_0000_0000,
                    (raw >> 56) as usize * 8,
                ),
                _ => (
                    raw & 0x0000_ffff_ffff_ffff,
                    raw & 0xffff_0000_0000_0000,
                    (((raw >> 48) & 0x7fff) as usize) * 4,
                ),
            };
            let value = pointer.checked_add(slide).ok_or_else(|| {
                CacheError::InvalidHeader(format!(
                    "slide overflows pointer 0x{pointer:x} on page {page_index}"
                ))
            })?;
            let total_slide = image.applied_slide + slide;
            if value < image.base + total_slide || value >= image.vm_end() + total_slide {
                return Err(CacheError::InvalidHeader(format!(
                    "rebased pointer 0x{value:x} leaves the image on page {page_index}"
                )));
            }
            writes.push((at, high | value));
            report.rebased += 1;
            if delta == 0 {
                break;
            }
            offset += delta;
        }
        report.pages_rebased += 1;
    }
    for (at, value) in writes {
        image.bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }
    image.applied_slide += slide;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use macho_parser::{MachOImage, Segment};

    fn segment(name: &str, vmaddr: u64, vmsize: u64, fileoff: u64, filesize: u64, prot: u32) -> Segment {
        Segment {
            name: name.to_string(),
            vmaddr,
            vmsize,
            fileoff,
            filesize,
            maxprot: prot,
            initprot: prot,
            flags: 0,
            sections: vec![],
        }
    }

    /// __TEXT (r-x) at 0x1000, __DATA (rw-) at 0x2000, one
    /// 4K page each. The DATA page holds a v3 chain:
    /// slot 0 -> slot 2 -> end, pointing into the image.
    fn synthetic() -> (MachOImage, Vec<u8>) {
        let image = MachOImage {
            architecture: macho_parser::Architecture::Arm64,
            file_type: macho_parser::FileType::Dylib,
            flags: 0,
            segments: vec![
                segment("__TEXT", 0x1000, 0x1000, 0, 0x1000, 5),
                segment("__DATA", 0x2000, 0x1000, 0x1000, 0x1000, 3),
            ],
            dependencies: vec![],
            install_name: None,
            rpaths: vec![],
            exports_trie: None,
            chained_fixups: None,
            dyld_info: None,
            symtab: None,
            entry_offset: None,
            uuid: None,
            build_platform: None,
            encryption_info: None,
            load_command_kinds: vec![],
        };
        let mut bytes = vec![0u8; 0x2000];
        // Chain entries (v3): pointer in low 56 bits, delta
        // (8-byte units) in the top byte.
        let entry = |ptr: u64, delta_units: u64| ptr | (delta_units << 56);
        bytes[0x1000..0x1008].copy_from_slice(&entry(0x2010, 2).to_le_bytes());
        bytes[0x1010..0x1018].copy_from_slice(&entry(0x1008, 0).to_le_bytes());
        (image, bytes)
    }

    fn slide_info() -> SlideInfo3 {
        SlideInfo3 {
            version: 3,
            page_size: 0x1000,
            page_starts: vec![SLIDE_PAGE_NO_REBASE3, 0],
        }
    }

    #[test]
    fn mapping_places_segments_and_zero_fill() {
        let (image, bytes) = synthetic();
        let mapped = map_parsed4("/synthetic", &image, &bytes).unwrap();
        assert_eq!(mapped.base, 0x1000);
        assert_eq!(mapped.bytes.len(), 0x2000);
        assert_eq!(mapped.segments.len(), 2);
        assert!(!mapped.segments[0].writable());
        assert!(mapped.segments[1].writable());
        assert_eq!(mapped.read_u64_at(0x2000).unwrap() & 0x00ff_ffff_ffff_ffff, 0x2010);
        assert_eq!(mapped.segment_at(0x1800).unwrap().name, "__TEXT");
        assert!(mapped.segment_at(0x3000).is_none());
        // Overlapping segments are refused.
        let mut bad = image.clone();
        bad.segments[1].vmaddr = 0x1800;
        assert!(map_parsed4("/bad", &bad, &bytes).is_err());
        // A file range escaping the bytes is refused.
        let mut bad = image.clone();
        bad.segments[1].filesize = 0x2000;
        bad.segments[1].vmsize = 0x2000;
        assert!(map_parsed4("/bad", &bad, &bytes).is_err());
    }

    #[test]
    fn slide_rebases_only_writable_pages() {
        let (image, bytes) = synthetic();
        let mut mapped = map_parsed4("/synthetic", &image, &bytes).unwrap();
        let report = slide_image4(&mut mapped, &slide_info(), 0x4000).unwrap();
        assert_eq!(report.rebased, 2);
        assert_eq!(report.pages_rebased, 1);
        assert_eq!(report.pages_skipped, 1);
        let low = |v: u64| v & 0x00ff_ffff_ffff_ffff;
        assert_eq!(low(mapped.read_u64_at(0x2000).unwrap()), 0x6010);
        assert_eq!(low(mapped.read_u64_at(0x2010).unwrap()), 0x5008);
        // Chain metadata (the delta byte) survives.
        assert_eq!(mapped.read_u64_at(0x2000).unwrap() >> 56, 2);
        // Slide 0 writes nothing.
        let before = mapped.bytes.clone();
        let report = slide_image4(&mut mapped, &slide_info(), 0).unwrap();
        assert_eq!(report.rebased, 0);
        assert_eq!(mapped.bytes, before);
    }

    #[test]
    fn slide_refuses_readonly_chains_and_escaping_pointers() {
        let (image, bytes) = synthetic();
        // Chain start on the __TEXT page.
        let mut mapped = map_parsed4("/synthetic", &image, &bytes).unwrap();
        let info = SlideInfo3 {
            version: 3,
            page_size: 0x1000,
            page_starts: vec![0, SLIDE_PAGE_NO_REBASE3],
        };
        let before = mapped.bytes.clone();
        assert!(slide_image4(&mut mapped, &info, 0x4000).is_err());
        assert_eq!(mapped.bytes, before);
        // A pointer that rebases outside the image.
        let mut mapped = map_parsed4("/synthetic", &image, &bytes).unwrap();
        mapped.bytes[0x1000..0x1008]
            .copy_from_slice(&(0x9000u64).to_le_bytes());
        let before = mapped.bytes.clone();
        assert!(slide_image4(&mut mapped, &slide_info(), 0x4000).is_err());
        assert_eq!(mapped.bytes, before);
        // Page-count mismatch.
        let info = SlideInfo3 {
            version: 3,
            page_size: 0x1000,
            page_starts: vec![SLIDE_PAGE_NO_REBASE3],
        };
        assert!(slide_image4(&mut mapped, &info, 0x4000).is_err());
    }

    #[test]
    fn slides_compose() {
        let (image, bytes) = synthetic();
        let mut two_step = map_parsed4("/synthetic", &image, &bytes).unwrap();
        slide_image4(&mut two_step, &slide_info(), 0x1000).unwrap();
        slide_image4(&mut two_step, &slide_info(), 0x3000).unwrap();
        let mut one_step = map_parsed4("/synthetic", &image, &bytes).unwrap();
        slide_image4(&mut one_step, &slide_info(), 0x4000).unwrap();
        assert_eq!(two_step.bytes, one_step.bytes);
    }
}
