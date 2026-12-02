//! Dyld cache round 3 (Milestone 82): slide-info
//! application, image enumeration by UUID, and
//! weak-definition coalescing across cache images.
//!
//! The cache header has carried `slide_info_offset` since
//! the first cache round, but nothing applied it. This
//! round parses slide info versions 2 and 3 and rebases
//! page chains in place: v3 stores the delta to the next
//! chain entry in the top byte of each slot (8-byte
//! units, pointer in the low 56 bits); v2 stores a
//! 16-bit delta in the top bits (4-byte units, pointer in
//! the low 48 bits). Chains are validated as they walk:
//! a delta that leaves the page, a chain that never
//! terminates, or a pointer that overflows under the
//! slide refuses the whole application. Images enumerate
//! by UUID through the image-text table, with duplicate
//! UUIDs refused. Weak definitions (`N_WEAK_DEF` in
//! `n_desc`) coalesce across images in cache order: the
//! first definition wins, later ones are shadowed.

use super::{CacheError, DyldCache};
use std::collections::HashMap;

/// Page-start marker: the page has no rebases.
pub const SLIDE_PAGE_NO_REBASE3: u16 = 0xFFFF;
/// `N_WEAK_DEF`: a weak definition, in `n_desc`.
pub const N_WEAK_DEF3: u16 = 0x0080;
/// `N_TYPE` mask in `n_type`.
pub const N_TYPE_MASK3: u8 = 0x0e;

/// Parsed slide info (v2 or v3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlideInfo3 {
    pub version: u32,
    pub page_size: u32,
    /// One entry per page: the chain start (v3: 8-byte
    /// units; v2: byte offset), or `SLIDE_PAGE_NO_REBASE3`.
    pub page_starts: Vec<u16>,
}

fn read_u32_3(data: &[u8], offset: usize, field: &'static str) -> Result<u32, CacheError> {
    let bytes = data.get(offset..offset + 4).ok_or(CacheError::Truncated {
        field,
        offset,
    })?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}

impl SlideInfo3 {
    /// Parse slide info at `offset` in the cache bytes.
    pub fn parse(bytes: &[u8], offset: usize) -> Result<Self, CacheError> {
        let version = read_u32_3(bytes, offset, "slide info version")?;
        if version != 2 && version != 3 {
            return Err(CacheError::InvalidHeader(format!(
                "slide info version {version} is not 2 or 3"
            )));
        }
        let page_size = read_u32_3(bytes, offset + 4, "slide info pageSize")?;
        if page_size < 8 || !page_size.is_power_of_two() {
            return Err(CacheError::InvalidHeader(format!(
                "slide info page size {page_size} is not a power of two"
            )));
        }
        let count = read_u32_3(bytes, offset + 8, "slide info pageStartsCount")? as usize;
        if count > 1_000_000 {
            return Err(CacheError::InvalidHeader(
                "slide info page count is oversized".to_string(),
            ));
        }
        let mut page_starts = Vec::with_capacity(count);
        for i in 0..count {
            let at = offset + 12 + i * 2;
            let raw = bytes.get(at..at + 2).ok_or(CacheError::Truncated {
                field: "slide info pageStarts",
                offset: at,
            })?;
            page_starts.push(u16::from_le_bytes(raw.try_into().unwrap()));
        }
        Ok(Self {
            version,
            page_size,
            page_starts,
        })
    }

    /// Parse the slide info named by a cache header.
    pub fn from_cache(cache: &DyldCache) -> Result<Option<Self>, CacheError> {
        if cache.header.slide_info_size == 0 {
            return Ok(None);
        }
        Ok(Some(Self::parse(
            cache.bytes,
            cache.header.slide_info_offset as usize,
        )?))
    }

    /// Pages that carry at least one rebase.
    pub fn rebased_pages(&self) -> usize {
        self.page_starts
            .iter()
            .filter(|&&s| s != SLIDE_PAGE_NO_REBASE3)
            .count()
    }
}

/// Rebase every chain in `pages` by `slide`, in place.
/// Returns the number of pointers rebased. The page
/// buffer must hold exactly one page per page-start
/// entry. A malformed chain refuses before writing that
/// chain's page... chains are validated per page: the
/// walk for a page completes (or fails) before the next
/// page starts, and a failed page keeps its bytes.
pub fn apply_slide3(
    info: &SlideInfo3,
    pages: &mut [u8],
    slide: u64,
) -> Result<usize, CacheError> {
    let page_size = info.page_size as usize;
    if pages.len() != page_size * info.page_starts.len() {
        return Err(CacheError::InvalidHeader(format!(
            "slide page buffer holds {} bytes for {} pages of {page_size}",
            pages.len(),
            info.page_starts.len()
        )));
    }
    let mut rebased = 0usize;
    for (page_index, &start) in info.page_starts.iter().enumerate() {
        if start == SLIDE_PAGE_NO_REBASE3 {
            continue;
        }
        let page_at = page_index * page_size;
        // Walk the chain first, collecting offsets, so a
        // bad chain writes nothing.
        let mut offsets = Vec::new();
        let mut offset = match info.version {
            3 => start as usize * 8,
            _ => start as usize,
        };
        let max_steps = page_size / 8;
        loop {
            if offset + 8 > page_size {
                return Err(CacheError::InvalidHeader(format!(
                    "slide chain leaves page {page_index} at offset {offset}"
                )));
            }
            if offsets.len() >= max_steps {
                return Err(CacheError::InvalidHeader(format!(
                    "slide chain on page {page_index} does not terminate"
                )));
            }
            offsets.push(offset);
            let at = page_at + offset;
            let raw = u64::from_le_bytes(pages[at..at + 8].try_into().unwrap());
            let delta = match info.version {
                3 => (raw >> 56) as usize * 8,
                _ => (((raw >> 48) & 0x7fff) as usize) * 4,
            };
            if delta == 0 {
                break;
            }
            offset += delta;
        }
        for offset in offsets {
            let at = page_at + offset;
            let raw = u64::from_le_bytes(pages[at..at + 8].try_into().unwrap());
            let (pointer, high) = match info.version {
                3 => (raw & 0x00ff_ffff_ffff_ffff, raw & 0xff00_0000_0000_0000),
                _ => (raw & 0x0000_ffff_ffff_ffff, raw & 0xffff_0000_0000_0000),
            };
            let value = pointer.checked_add(slide).ok_or_else(|| {
                CacheError::InvalidHeader(format!(
                    "slide overflows pointer 0x{pointer:x} on page {page_index}"
                ))
            })?;
            pages[at..at + 8].copy_from_slice(&(high | value).to_le_bytes());
            rebased += 1;
        }
    }
    Ok(rebased)
}

// ---------------------------------------------------------------
// Images by UUID
// ---------------------------------------------------------------

/// Map every image UUID to its index in `cache.images`.
/// A duplicate UUID, or an image-text entry whose path
/// matches no image, refuses the enumeration.
pub fn images_by_uuid3(cache: &DyldCache) -> Result<HashMap<[u8; 16], usize>, CacheError> {
    let mut map = HashMap::new();
    for text in &cache.image_texts {
        let index = cache
            .images
            .iter()
            .position(|i| i.path == text.path)
            .ok_or_else(|| {
                CacheError::InvalidHeader(format!(
                    "image text {} has no image entry",
                    text.path
                ))
            })?;
        if map.insert(text.uuid, index).is_some() {
            return Err(CacheError::InvalidHeader(format!(
                "duplicate image uuid for {}",
                text.path
            )));
        }
    }
    Ok(map)
}

/// The image index for one UUID, if the cache carries it.
pub fn image_index_for_uuid3(
    cache: &DyldCache,
    uuid: &[u8; 16],
) -> Result<Option<usize>, CacheError> {
    Ok(images_by_uuid3(cache)?.get(uuid).copied())
}

// ---------------------------------------------------------------
// Weak-definition coalescing across cache images
// ---------------------------------------------------------------

/// One weak definition found in the cache's local
/// symbols.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheWeakDef3 {
    pub symbol: String,
    pub image_index: usize,
    pub image_path: String,
    pub address: u64,
}

/// The outcome of coalescing cache weak definitions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CacheCoalesce3 {
    pub winners: HashMap<String, CacheWeakDef3>,
    pub shadowed: Vec<CacheWeakDef3>,
}

/// Coalesce weak definitions from the cache's local
/// symbols in cache image order: the first image defining
/// a symbol weakly wins. Strong definitions and
/// undefined symbols take no part.
pub fn coalesce_cache_weak3(cache: &DyldCache) -> Result<CacheCoalesce3, CacheError> {
    let mut defs: Vec<CacheWeakDef3> = Vec::new();
    for (image_index, image) in cache.images.iter().enumerate() {
        let file_offset = match cache.image_file_offset(image_index) {
            Ok(off) => off,
            Err(_) => continue,
        };
        for entry in &cache.entries {
            if entry.dylib_offset as u64 != file_offset {
                continue;
            }
            for n in 0..entry.nlist_count {
                let nlist = cache.nlist_at(entry.nlist_start_index + n)?;
                let defined = nlist.n_type & N_TYPE_MASK3 != 0 && nlist.n_value != 0;
                if !defined || nlist.n_desc & N_WEAK_DEF3 == 0 {
                    continue;
                }
                defs.push(CacheWeakDef3 {
                    symbol: cache.nlist_name(&nlist)?,
                    image_index,
                    image_path: image.path.clone(),
                    address: nlist.n_value,
                });
            }
        }
    }
    let mut report = CacheCoalesce3::default();
    for def in defs {
        if report.winners.contains_key(&def.symbol) {
            report.shadowed.push(def);
        } else {
            report.winners.insert(def.symbol.clone(), def);
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_u32(buf: &mut [u8], off: usize, v: u32) {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn put_u64(buf: &mut [u8], off: usize, v: u64) {
        buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
    }

    fn put_u16(buf: &mut [u8], off: usize, v: u16) {
        buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }

    const PATH_A: &str = "/usr/lib/liba.dylib";
    const PATH_B: &str = "/usr/lib/libb.dylib";
    const UUID_A: [u8; 16] = [1; 16];
    const UUID_B: [u8; 16] = [2; 16];

    /// A two-image cache: header at 0, mappings at 0x200,
    /// images at 0x240, image texts at 0x280, local
    /// symbols at 0x2c0, paths at 0x500, slide info (v3)
    /// at 0x600, image bytes at 0x1000 and 0x2000. Local
    /// symbols: image A weakly defines _tmpl at 0x1111
    /// and strongly defines _strong; image B weakly
    /// defines _tmpl at 0x2222.
    fn build_cache(duplicate_uuid: bool) -> Vec<u8> {
        let mut file = vec![0u8; 0x3000];
        file[0..16].copy_from_slice(super::super::CACHE_MAGIC_ARM64);
        put_u32(&mut file, 16, 0x200); // mappingOffset
        put_u32(&mut file, 20, 2); // mappingCount
        put_u32(&mut file, 24, 0x240); // imagesOffset
        put_u32(&mut file, 28, 2); // imagesCount
        put_u64(&mut file, 56, 0x600); // slideInfoOffset
        put_u64(&mut file, 64, 0x20); // slideInfoSize
        put_u64(&mut file, 72, 0x2c0); // localSymbolsOffset
        put_u64(&mut file, 80, 0x200); // localSymbolsSize
        put_u64(&mut file, 136, 0x280); // imagesTextOffset
        put_u64(&mut file, 144, 2); // imagesTextCount
        // Mappings.
        put_u64(&mut file, 0x200, 0x1_0000_0000);
        put_u64(&mut file, 0x208, 0x1000);
        put_u64(&mut file, 0x210, 0x1000);
        put_u64(&mut file, 0x220, 0x1_0000_1000);
        put_u64(&mut file, 0x228, 0x1000);
        put_u64(&mut file, 0x230, 0x2000);
        // Paths.
        file[0x500..0x500 + PATH_A.len()].copy_from_slice(PATH_A.as_bytes());
        let path_b = 0x500 + PATH_A.len() + 1;
        file[path_b..path_b + PATH_B.len()].copy_from_slice(PATH_B.as_bytes());
        // Images.
        put_u64(&mut file, 0x240, 0x1_0000_0000);
        put_u32(&mut file, 0x258, 0x500);
        put_u64(&mut file, 0x260, 0x1_0000_1000);
        put_u32(&mut file, 0x278, path_b as u32);
        // Image texts.
        file[0x280..0x290].copy_from_slice(&UUID_A);
        put_u64(&mut file, 0x290, 0x1_0000_0000);
        put_u32(&mut file, 0x298, 0x1000);
        put_u32(&mut file, 0x29c, 0x500);
        file[0x2a0..0x2b0].copy_from_slice(if duplicate_uuid { &UUID_A } else { &UUID_B });
        put_u64(&mut file, 0x2b0, 0x1_0000_1000);
        put_u32(&mut file, 0x2b8, 0x1000);
        put_u32(&mut file, 0x2bc, path_b as u32);
        // Local symbols: info at 0x2c0, entries at 0x2d8,
        // nlists at 0x2f0, strings at 0x340.
        put_u32(&mut file, 0x2c0, 0x30); // nlistOffset
        put_u32(&mut file, 0x2c4, 3); // nlistCount
        put_u32(&mut file, 0x2c8, 0x80); // stringsOffset
        put_u32(&mut file, 0x2cc, 0x20); // stringsSize
        put_u32(&mut file, 0x2d0, 0x18); // entriesOffset
        put_u32(&mut file, 0x2d4, 2); // entriesCount
        put_u32(&mut file, 0x2d8, 0x1000); // A dylibOffset
        put_u32(&mut file, 0x2dc, 0);
        put_u32(&mut file, 0x2e0, 2);
        put_u32(&mut file, 0x2e4, 0x2000); // B dylibOffset
        put_u32(&mut file, 0x2e8, 2);
        put_u32(&mut file, 0x2ec, 1);
        // nlist 0: _tmpl weak in A. nlist 1: _strong in A.
        // nlist 2: _tmpl weak in B.
        let nlist = |file: &mut [u8], at: usize, strx: u32, desc: u16, value: u64| {
            put_u32(file, at, strx);
            file[at + 4] = 0x0f; // N_SECT | N_EXT
            file[at + 5] = 1;
            put_u16(file, at + 6, desc);
            put_u64(file, at + 8, value);
        };
        nlist(&mut file, 0x2f0, 0, N_WEAK_DEF3, 0x1111);
        nlist(&mut file, 0x300, 6, 0, 0x3333);
        nlist(&mut file, 0x310, 0, N_WEAK_DEF3, 0x2222);
        file[0x340..0x346].copy_from_slice(b"_tmpl\0");
        file[0x346..0x34e].copy_from_slice(b"_strong\0");
        // Slide info v3 at 0x600: page size 0x1000, 2
        // pages, page 0 starts at unit 2, page 1 none.
        put_u32(&mut file, 0x600, 3);
        put_u32(&mut file, 0x604, 0x1000);
        put_u32(&mut file, 0x608, 2);
        put_u16(&mut file, 0x60c, 2);
        put_u16(&mut file, 0x60e, SLIDE_PAGE_NO_REBASE3);
        file
    }

    #[test]
    fn slide_v3_rebases_chain() {
        let bytes = build_cache(false);
        let cache = DyldCache::parse(&bytes).unwrap();
        let info = SlideInfo3::from_cache(&cache).unwrap().unwrap();
        assert_eq!(info.version, 3);
        assert_eq!(info.rebased_pages(), 1);
        // Page 0: chain 0x10 -> 0x28 -> 0x30 (deltas 3, 1,
        // then 0), pointers 0x1000, 0x2000, 0x3000.
        let mut pages = vec![0u8; 0x2000];
        let slot = |pages: &mut [u8], at: usize, delta_units: u64, ptr: u64| {
            put_u64(pages, at, (delta_units << 56) | ptr);
        };
        slot(&mut pages, 0x10, 3, 0x1000);
        slot(&mut pages, 0x28, 1, 0x2000);
        slot(&mut pages, 0x30, 0, 0x3000);
        let count = apply_slide3(&info, &mut pages, 0x4000).unwrap();
        assert_eq!(count, 3);
        let read = |pages: &[u8], at: usize| u64::from_le_bytes(pages[at..at + 8].try_into().unwrap());
        assert_eq!(read(&pages, 0x10), (3 << 56) | 0x5000);
        assert_eq!(read(&pages, 0x28), (1 << 56) | 0x6000);
        assert_eq!(read(&pages, 0x30), 0x7000);
        // A chain leaving the page is refused and writes
        // nothing on that page.
        let mut bad = vec![0u8; 0x2000];
        slot(&mut bad, 0x10, 0xff, 0x1000);
        slot(&mut bad, 0x808, 0xff, 0x2000);
        let before = bad.clone();
        assert!(apply_slide3(&info, &mut bad, 0x4000).is_err());
        assert_eq!(bad, before);
        // Wrong buffer size is refused.
        assert!(apply_slide3(&info, &mut vec![0u8; 0x1000], 0).is_err());
    }

    #[test]
    fn slide_v2_rebases_chain() {
        let mut raw = vec![0u8; 0x100];
        put_u32(&mut raw, 0, 2);
        put_u32(&mut raw, 4, 0x1000);
        put_u32(&mut raw, 8, 1);
        put_u16(&mut raw, 12, 0x20); // byte offset start
        let info = SlideInfo3::parse(&raw, 0).unwrap();
        let mut pages = vec![0u8; 0x1000];
        // Chain 0x20 -> 0x40 (delta 8 x 4-byte units), then
        // end. Pointers in the low 48 bits.
        put_u64(&mut pages, 0x20, (8u64 << 48) | 0x1_0000_0000);
        put_u64(&mut pages, 0x40, 0x1_0000_1000);
        let count = apply_slide3(&info, &mut pages, 0x8000).unwrap();
        assert_eq!(count, 2);
        assert_eq!(
            u64::from_le_bytes(pages[0x20..0x28].try_into().unwrap()),
            (8u64 << 48) | 0x1_0000_8000
        );
        assert_eq!(
            u64::from_le_bytes(pages[0x40..0x48].try_into().unwrap()),
            0x1_0000_9000
        );
        // Bad version and bad page size are refused.
        put_u32(&mut raw, 0, 9);
        assert!(SlideInfo3::parse(&raw, 0).is_err());
        put_u32(&mut raw, 0, 3);
        put_u32(&mut raw, 4, 1000);
        assert!(SlideInfo3::parse(&raw, 0).is_err());
    }

    #[test]
    fn images_enumerate_by_uuid() {
        let bytes = build_cache(false);
        let cache = DyldCache::parse(&bytes).unwrap();
        let map = images_by_uuid3(&cache).unwrap();
        assert_eq!(map.len(), 2);
        assert_eq!(map[&UUID_A], 0);
        assert_eq!(map[&UUID_B], 1);
        assert_eq!(image_index_for_uuid3(&cache, &UUID_B).unwrap(), Some(1));
        assert_eq!(image_index_for_uuid3(&cache, &[9; 16]).unwrap(), None);
        // Duplicate UUIDs refuse the enumeration.
        let dup = build_cache(true);
        let cache = DyldCache::parse(&dup).unwrap();
        assert!(images_by_uuid3(&cache).is_err());
    }

    #[test]
    fn cache_weak_definitions_coalesce() {
        let bytes = build_cache(false);
        let cache = DyldCache::parse(&bytes).unwrap();
        let report = coalesce_cache_weak3(&cache).unwrap();
        // _tmpl: image A wins, image B shadowed. _strong
        // is not weak and takes no part.
        assert_eq!(report.winners.len(), 1);
        let winner = &report.winners["_tmpl"];
        assert_eq!(winner.image_index, 0);
        assert_eq!(winner.address, 0x1111);
        assert_eq!(report.shadowed.len(), 1);
        assert_eq!(report.shadowed[0].image_index, 1);
        assert_eq!(report.shadowed[0].address, 0x2222);
    }
}
