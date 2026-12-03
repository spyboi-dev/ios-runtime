//! Dyld-cache round 6 (Milestone 94): slide info
//! versions 4 and 5 with page extras, and the version 1
//! bitmap format.
//!
//! Round 3 applied a simplified v2/v3 shape. The real
//! v4 header (`dyld_cache_slide_info4`) carries
//! `page_starts_offset`, `page_extras_offset` and
//! `page_extras_count`, a `delta_mask`, and a
//! `value_add`: a page whose start has
//! `DYLD_CACHE_SLIDE_PAGE_ATTR_EXTRA` (0x8000) set holds
//! several chains, listed in the extras table, and each
//! slot's delta and value split by the mask instead of
//! fixed bit positions. The stored value is
//! `(raw & !delta_mask) + value_add`, then the cache
//! slide applies. Version 5 adds `auth_value_add`:
//! authenticated slots (bit 63 set, with key, diversity,
//! and address-diversification in the arm64e positions)
//! reconstruct with `auth_value_add` and are re-signed
//! under the same PAC model as dyld-compat round 8.
//!
//! Version 1 is the original 32-bit format: a table of
//! contents of u16 entry indexes (0xFFFF for pages with
//! no rebases) and bitmap entries, one bit per 32-bit
//! word in the page. Applying it adds the slide to every
//! marked word.

use crate::CacheError;

/// Page-start marker: the page has no rebases.
pub const SLIDE_PAGE_NO_REBASE6: u16 = 0xFFFF;
/// Page-start flag: the low 15 bits index the extras
/// table instead of naming a chain start.
pub const SLIDE_PAGE_ATTR_EXTRA6: u16 = 0x8000;

fn read_u32_6(data: &[u8], offset: usize, field: &'static str) -> Result<u32, CacheError> {
    let bytes = data.get(offset..offset + 4).ok_or(CacheError::Truncated {
        field,
        offset,
    })?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}

fn read_u64_6(data: &[u8], offset: usize, field: &'static str) -> Result<u64, CacheError> {
    let bytes = data.get(offset..offset + 8).ok_or(CacheError::Truncated {
        field,
        offset,
    })?;
    Ok(u64::from_le_bytes(bytes.try_into().unwrap()))
}

fn read_u16_6(data: &[u8], offset: usize, field: &'static str) -> Result<u16, CacheError> {
    let bytes = data.get(offset..offset + 2).ok_or(CacheError::Truncated {
        field,
        offset,
    })?;
    Ok(u16::from_le_bytes(bytes.try_into().unwrap()))
}

// ---------------------------------------------------------------
// Slide info v4/v5
// ---------------------------------------------------------------

/// Parsed `dyld_cache_slide_info4`/`5`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlideInfo4_6 {
    pub version: u32,
    pub page_size: u32,
    pub page_starts: Vec<u16>,
    pub page_extras: Vec<u16>,
    pub delta_mask: u64,
    pub value_add: u64,
    /// v5 only; 0 in v4.
    pub auth_value_add: u64,
}

impl SlideInfo4_6 {
    /// Parse slide info v4 or v5 at `offset` in the
    /// cache bytes. Offsets in the header are relative
    /// to the slide info start.
    pub fn parse(bytes: &[u8], offset: usize) -> Result<Self, CacheError> {
        let version = read_u32_6(bytes, offset, "slide info version")?;
        if version != 4 && version != 5 {
            return Err(CacheError::InvalidHeader(format!(
                "slide info version {version} is not 4 or 5"
            )));
        }
        let page_size = read_u32_6(bytes, offset + 4, "slide info pageSize")?;
        if page_size < 8 || !page_size.is_power_of_two() {
            return Err(CacheError::InvalidHeader(format!(
                "slide info page size {page_size} is not a power of two"
            )));
        }
        let starts_count = read_u32_6(bytes, offset + 8, "slide info pageStartsCount")? as usize;
        let starts_offset = read_u32_6(bytes, offset + 12, "slide info pageStartsOffset")? as usize;
        let extras_offset = read_u32_6(bytes, offset + 16, "slide info pageExtrasOffset")? as usize;
        let extras_count = read_u32_6(bytes, offset + 20, "slide info pageExtrasCount")? as usize;
        let delta_mask = read_u64_6(bytes, offset + 24, "slide info deltaMask")?;
        let value_add = read_u64_6(bytes, offset + 32, "slide info valueAdd")?;
        let auth_value_add = if version == 5 {
            read_u64_6(bytes, offset + 40, "slide info authValueAdd")?
        } else {
            0
        };
        if starts_count > 1_000_000 || extras_count > 1_000_000 {
            return Err(CacheError::InvalidHeader(
                "slide info page count is oversized".to_string(),
            ));
        }
        // The delta mask must be one contiguous run of
        // high bits: delta = (raw & mask) >> shift, in
        // 8-byte units.
        let shift = delta_mask.trailing_zeros();
        let run = delta_mask >> shift;
        if delta_mask == 0 || run & (run + 1) != 0 {
            return Err(CacheError::InvalidHeader(format!(
                "slide delta mask 0x{delta_mask:x} is not a contiguous bit run"
            )));
        }
        let mut page_starts = Vec::with_capacity(starts_count);
        for i in 0..starts_count {
            page_starts.push(read_u16_6(
                bytes,
                offset + starts_offset + i * 2,
                "slide info pageStarts",
            )?);
        }
        let mut page_extras = Vec::with_capacity(extras_count);
        for i in 0..extras_count {
            page_extras.push(read_u16_6(
                bytes,
                offset + extras_offset + i * 2,
                "slide info pageExtras",
            )?);
        }
        Ok(Self {
            version,
            page_size,
            page_starts,
            page_extras,
            delta_mask,
            value_add,
            auth_value_add,
        })
    }

    /// Chain starts for one page, in 8-byte units: the
    /// page start itself, or every extra it names.
    pub fn chain_starts6(&self, page: usize) -> Result<Vec<usize>, CacheError> {
        let start = *self.page_starts.get(page).ok_or_else(|| {
            CacheError::InvalidHeader(format!("slide page {page} is out of range"))
        })?;
        if start == SLIDE_PAGE_NO_REBASE6 {
            return Ok(Vec::new());
        }
        if start & SLIDE_PAGE_ATTR_EXTRA6 == 0 {
            return Ok(vec![start as usize]);
        }
        let mut starts = Vec::new();
        let mut index = (start & !SLIDE_PAGE_ATTR_EXTRA6) as usize;
        loop {
            let extra = *self.page_extras.get(index).ok_or_else(|| {
                CacheError::InvalidHeader(format!(
                    "slide page {page} names extra {index} past the extras table"
                ))
            })?;
            starts.push((extra & !SLIDE_PAGE_ATTR_EXTRA6) as usize);
            if extra & SLIDE_PAGE_ATTR_EXTRA6 == 0 {
                break;
            }
            index += 1;
            if starts.len() > self.page_extras.len() {
                return Err(CacheError::InvalidHeader(format!(
                    "slide extras for page {page} do not terminate"
                )));
            }
        }
        Ok(starts)
    }

    pub fn rebased_pages6(&self) -> usize {
        self.page_starts
            .iter()
            .filter(|&&s| s != SLIDE_PAGE_NO_REBASE6)
            .count()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SlideReport6 {
    pub rebased: usize,
    pub auth_rebased: usize,
    pub chains: usize,
    pub pages_with_rebases: usize,
}

fn mix6(mut state: u64, word: u64) -> u64 {
    state ^= word;
    state = state.wrapping_mul(0x0000_0100_0000_01b3);
    state ^= state >> 29;
    state
}

/// The PAC model shared with dyld-compat round 8: key,
/// diversity, optional slot address, and value mixed
/// into the top 16 bits.
fn sign6(value: u64, key: u64, diversity: u64, addr_div: bool, address: u64) -> u64 {
    let mut state: u64 = 0xcbf2_9ce4_8422_2325;
    state = mix6(state, key);
    state = mix6(state, diversity);
    if addr_div {
        state = mix6(state, address);
    }
    state = mix6(state, value & 0x0000_FFFF_FFFF_FFFF);
    (value & 0x0000_FFFF_FFFF_FFFF) | (((state >> 48) & 0xFFFF) << 48)
}

/// Apply v4/v5 slide info to `pages` in place. Each
/// chain is validated before its page is written, so a
/// malformed chain leaves that page untouched. Auth
/// slots (v5, bit 63 set) reconstruct with
/// `auth_value_add` and are re-signed at their slot
/// address (`base_address + page * page_size + offset`).
pub fn apply_slide4_6(
    info: &SlideInfo4_6,
    pages: &mut [u8],
    slide: u64,
    base_address: u64,
) -> Result<SlideReport6, CacheError> {
    let page_size = info.page_size as usize;
    if pages.len() != page_size * info.page_starts.len() {
        return Err(CacheError::InvalidHeader(format!(
            "slide page buffer holds {} bytes for {} pages of {page_size}",
            pages.len(),
            info.page_starts.len()
        )));
    }
    let shift = info.delta_mask.trailing_zeros();
    let mut report = SlideReport6::default();
    for page_index in 0..info.page_starts.len() {
        let starts = info.chain_starts6(page_index)?;
        if starts.is_empty() {
            continue;
        }
        report.pages_with_rebases += 1;
        let page_at = page_index * page_size;
        // Validate every chain on the page first.
        let mut slots: Vec<usize> = Vec::new();
        for &start in &starts {
            report.chains += 1;
            let mut offset = start * 8;
            let mut steps = 0usize;
            loop {
                if offset + 8 > page_size {
                    return Err(CacheError::InvalidHeader(format!(
                        "slide chain leaves page {page_index} at offset {offset}"
                    )));
                }
                if steps > page_size / 8 {
                    return Err(CacheError::InvalidHeader(format!(
                        "slide chain on page {page_index} does not terminate"
                    )));
                }
                slots.push(offset);
                let at = page_at + offset;
                let raw = u64::from_le_bytes(pages[at..at + 8].try_into().unwrap());
                let delta = ((raw & info.delta_mask) >> shift) as usize * 8;
                if delta == 0 {
                    break;
                }
                offset += delta;
                steps += 1;
            }
        }
        for offset in slots {
            let at = page_at + offset;
            let raw = u64::from_le_bytes(pages[at..at + 8].try_into().unwrap());
            let is_auth = info.version == 5 && raw >> 63 == 1;
            let value = if is_auth {
                // Authenticated slots carry a 32-bit
                // runtime offset below the auth metadata,
                // as in arm64e chained fixups.
                let stored = raw & 0xFFFF_FFFF;
                let rebuilt = stored
                    .checked_add(info.auth_value_add)
                    .and_then(|v| v.checked_add(slide))
                    .ok_or_else(|| {
                        CacheError::InvalidHeader(format!(
                            "slide overflows auth pointer on page {page_index}"
                        ))
                    })?;
                let key = (raw >> 49) & 0x3;
                let addr_div = (raw >> 48) & 1 == 1;
                let diversity = (raw >> 32) & 0xFFFF;
                let slot_address = base_address + page_at as u64 + offset as u64;
                report.auth_rebased += 1;
                sign6(rebuilt, key, diversity, addr_div, slot_address)
            } else {
                let stored = raw & !info.delta_mask;
                stored
                    .checked_add(info.value_add)
                    .and_then(|v| v.checked_add(slide))
                    .ok_or_else(|| {
                        CacheError::InvalidHeader(format!(
                            "slide overflows pointer on page {page_index}"
                        ))
                    })?
            };
            pages[at..at + 8].copy_from_slice(&value.to_le_bytes());
            report.rebased += 1;
        }
    }
    Ok(report)
}

/// Build v4/v5 slide info bytes (header, starts,
/// extras) for tests and fixtures.
pub fn build_slide_info4_6(
    version: u32,
    page_size: u32,
    page_starts: &[u16],
    page_extras: &[u16],
    delta_mask: u64,
    value_add: u64,
    auth_value_add: u64,
) -> Vec<u8> {
    let header_size = if version == 5 { 48 } else { 40 };
    let starts_offset = header_size;
    let extras_offset = starts_offset + page_starts.len() * 2;
    let mut out = vec![0u8; extras_offset + page_extras.len() * 2];
    let put32 = |out: &mut [u8], at: usize, v: u32| {
        out[at..at + 4].copy_from_slice(&v.to_le_bytes());
    };
    let put64 = |out: &mut [u8], at: usize, v: u64| {
        out[at..at + 8].copy_from_slice(&v.to_le_bytes());
    };
    put32(&mut out, 0, version);
    put32(&mut out, 4, page_size);
    put32(&mut out, 8, page_starts.len() as u32);
    put32(&mut out, 12, starts_offset as u32);
    put32(&mut out, 16, extras_offset as u32);
    put32(&mut out, 20, page_extras.len() as u32);
    put64(&mut out, 24, delta_mask);
    put64(&mut out, 32, value_add);
    if version == 5 {
        put64(&mut out, 40, auth_value_add);
    }
    for (i, s) in page_starts.iter().enumerate() {
        out[starts_offset + i * 2..starts_offset + i * 2 + 2]
            .copy_from_slice(&s.to_le_bytes());
    }
    for (i, e) in page_extras.iter().enumerate() {
        out[extras_offset + i * 2..extras_offset + i * 2 + 2]
            .copy_from_slice(&e.to_le_bytes());
    }
    out
}

// ---------------------------------------------------------------
// Slide info v1 (bitmap)
// ---------------------------------------------------------------

/// Parsed slide info version 1: a u16 table of contents
/// naming a bitmap entry per page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlideInfo1_6 {
    pub toc: Vec<u16>,
    pub entries: Vec<Vec<u8>>,
    pub entries_size: usize,
}

impl SlideInfo1_6 {
    /// The page size the bitmaps describe: one bit per
    /// 32-bit word.
    pub fn page_size6(&self) -> usize {
        self.entries_size * 32
    }

    pub fn parse(bytes: &[u8], offset: usize) -> Result<Self, CacheError> {
        let version = read_u32_6(bytes, offset, "slide info version")?;
        if version != 1 {
            return Err(CacheError::InvalidHeader(format!(
                "slide info version {version} is not 1"
            )));
        }
        let toc_offset = read_u32_6(bytes, offset + 4, "slide info tocOffset")? as usize;
        let toc_count = read_u32_6(bytes, offset + 8, "slide info tocCount")? as usize;
        let entries_offset = read_u32_6(bytes, offset + 12, "slide info entriesOffset")? as usize;
        let entries_count = read_u32_6(bytes, offset + 16, "slide info entriesCount")? as usize;
        let entries_size = read_u32_6(bytes, offset + 20, "slide info entriesSize")? as usize;
        if toc_count > 1_000_000 || entries_count > 1_000_000 || entries_size == 0 {
            return Err(CacheError::InvalidHeader(
                "slide info v1 counts are oversized".to_string(),
            ));
        }
        let mut toc = Vec::with_capacity(toc_count);
        for i in 0..toc_count {
            toc.push(read_u16_6(
                bytes,
                offset + toc_offset + i * 2,
                "slide info toc",
            )?);
        }
        let mut entries = Vec::with_capacity(entries_count);
        for i in 0..entries_count {
            let at = offset + entries_offset + i * entries_size;
            let bitmap = bytes.get(at..at + entries_size).ok_or(CacheError::Truncated {
                field: "slide info entries",
                offset: at,
            })?;
            entries.push(bitmap.to_vec());
        }
        Ok(Self {
            toc,
            entries,
            entries_size,
        })
    }

    pub fn rebased_pages6(&self) -> usize {
        self.toc.iter().filter(|&&t| t != SLIDE_PAGE_NO_REBASE6).count()
    }
}

/// Apply v1 bitmap slide info: every marked 32-bit word
/// gains the slide. Returns the number of words rebased.
/// A toc entry past the entries table, or a word that
/// overflows under the slide, refuses.
pub fn apply_slide1_6(
    info: &SlideInfo1_6,
    pages: &mut [u8],
    slide: u32,
) -> Result<usize, CacheError> {
    let page_size = info.page_size6();
    if pages.len() != page_size * info.toc.len() {
        return Err(CacheError::InvalidHeader(format!(
            "slide v1 page buffer holds {} bytes for {} pages of {page_size}",
            pages.len(),
            info.toc.len()
        )));
    }
    let mut rebased = 0usize;
    for (page_index, &toc) in info.toc.iter().enumerate() {
        if toc == SLIDE_PAGE_NO_REBASE6 {
            continue;
        }
        let bitmap = info.entries.get(toc as usize).ok_or_else(|| {
            CacheError::InvalidHeader(format!(
                "slide v1 page {page_index} names entry {toc} past the entries table"
            ))
        })?;
        let page_at = page_index * page_size;
        for (byte_index, &byte) in bitmap.iter().enumerate() {
            for bit in 0..8 {
                if byte & (1 << bit) == 0 {
                    continue;
                }
                let word_index = byte_index * 8 + bit;
                let at = page_at + word_index * 4;
                let word = u32::from_le_bytes(pages[at..at + 4].try_into().unwrap());
                let value = word.checked_add(slide).ok_or_else(|| {
                    CacheError::InvalidHeader(format!(
                        "slide v1 overflows word on page {page_index}"
                    ))
                })?;
                pages[at..at + 4].copy_from_slice(&value.to_le_bytes());
                rebased += 1;
            }
        }
    }
    Ok(rebased)
}

/// Build v1 slide info bytes for tests and fixtures.
pub fn build_slide_info1_6(toc: &[u16], entries: &[Vec<u8>]) -> Vec<u8> {
    let entries_size = entries.first().map(|e| e.len()).unwrap_or(128);
    let header_size = 24usize;
    let toc_offset = header_size;
    let entries_offset = toc_offset + toc.len() * 2;
    let mut out = vec![0u8; entries_offset + entries.len() * entries_size];
    let put32 = |out: &mut [u8], at: usize, v: u32| {
        out[at..at + 4].copy_from_slice(&v.to_le_bytes());
    };
    put32(&mut out, 0, 1);
    put32(&mut out, 4, toc_offset as u32);
    put32(&mut out, 8, toc.len() as u32);
    put32(&mut out, 12, entries_offset as u32);
    put32(&mut out, 16, entries.len() as u32);
    put32(&mut out, 20, entries_size as u32);
    for (i, t) in toc.iter().enumerate() {
        out[toc_offset + i * 2..toc_offset + i * 2 + 2].copy_from_slice(&t.to_le_bytes());
    }
    for (i, e) in entries.iter().enumerate() {
        out[entries_offset + i * entries_size..entries_offset + (i + 1) * entries_size]
            .copy_from_slice(e);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASK: u64 = 0xFF00_0000_0000_0000;

    fn slot(raw: u64) -> [u8; 8] {
        raw.to_le_bytes()
    }

    #[test]
    fn v4_parse_and_apply_single_chain() {
        // One 4K page, chain at unit 0 -> unit 2 -> end.
        let bytes = build_slide_info4_6(4, 4096, &[0], &[], MASK, 0x1_0000_0000, 0);
        let info = SlideInfo4_6::parse(&bytes, 0).unwrap();
        assert_eq!(info.version, 4);
        assert_eq!(info.rebased_pages6(), 1);
        let mut pages = vec![0u8; 4096];
        // Slot 0: delta 2 units (top byte 2), value 0x100.
        pages[0..8].copy_from_slice(&slot((2u64 << 56) | 0x100));
        pages[16..24].copy_from_slice(&slot(0x200));
        let report = apply_slide4_6(&info, &mut pages, 0x4000, 0x1_0000_0000).unwrap();
        assert_eq!(report.rebased, 2);
        assert_eq!(report.chains, 1);
        let v0 = u64::from_le_bytes(pages[0..8].try_into().unwrap());
        assert_eq!(v0, 0x1_0000_0000 + 0x100 + 0x4000);
        let v1 = u64::from_le_bytes(pages[16..24].try_into().unwrap());
        assert_eq!(v1, 0x1_0000_0000 + 0x200 + 0x4000);
    }

    #[test]
    fn v4_extras_carry_multiple_chains() {
        // Page 0 names extra 0; extras chain: unit 1
        // (more), unit 5 (last). Page 1 has no rebases.
        let starts = [SLIDE_PAGE_ATTR_EXTRA6, SLIDE_PAGE_NO_REBASE6];
        let extras = [SLIDE_PAGE_ATTR_EXTRA6 | 1, 5];
        let bytes = build_slide_info4_6(4, 4096, &starts, &extras, MASK, 0, 0);
        let info = SlideInfo4_6::parse(&bytes, 0).unwrap();
        assert_eq!(info.chain_starts6(0).unwrap(), vec![1, 5]);
        assert_eq!(info.chain_starts6(1).unwrap(), Vec::<usize>::new());
        let mut pages = vec![0u8; 8192];
        pages[8..16].copy_from_slice(&slot(0x10));
        pages[40..48].copy_from_slice(&slot(0x20));
        let report = apply_slide4_6(&info, &mut pages, 0x100, 0).unwrap();
        assert_eq!(report.chains, 2);
        assert_eq!(report.rebased, 2);
        assert_eq!(report.pages_with_rebases, 1);
        assert_eq!(u64::from_le_bytes(pages[8..16].try_into().unwrap()), 0x110);
        assert_eq!(u64::from_le_bytes(pages[40..48].try_into().unwrap()), 0x120);
    }

    #[test]
    fn v4_refuses_bad_mask_and_runaway_chain() {
        let bytes = build_slide_info4_6(4, 4096, &[0], &[], 0xF0F0_0000_0000_0000, 0, 0);
        assert!(SlideInfo4_6::parse(&bytes, 0).is_err());
        let bytes = build_slide_info4_6(4, 4096, &[0], &[], MASK, 0, 0);
        let info = SlideInfo4_6::parse(&bytes, 0).unwrap();
        let mut pages = vec![0u8; 4096];
        // Three 0xFF-unit deltas (2040 bytes each) walk
        // off the 4K page: 0 -> 2040 -> 4080 -> 6120.
        pages[0..8].copy_from_slice(&slot(0xFFu64 << 56));
        pages[2040..2048].copy_from_slice(&slot(0xFFu64 << 56));
        pages[4080..4088].copy_from_slice(&slot(0xFFu64 << 56));
        assert!(apply_slide4_6(&info, &mut pages, 0, 0).is_err());
        // The failed page keeps its bytes.
        assert_eq!(
            u64::from_le_bytes(pages[0..8].try_into().unwrap()),
            0xFFu64 << 56
        );
        // Extra index past the table refuses at apply.
        let bytes = build_slide_info4_6(4, 4096, &[SLIDE_PAGE_ATTR_EXTRA6 | 3], &[0], MASK, 0, 0);
        let info = SlideInfo4_6::parse(&bytes, 0).unwrap();
        let mut pages = vec![0u8; 4096];
        assert!(apply_slide4_6(&info, &mut pages, 0, 0).is_err());
    }

    #[test]
    fn v5_auth_slot_resigns() {
        let bytes = build_slide_info4_6(5, 4096, &[0], &[], MASK, 0x1000, 0x2_0000_0000);
        let info = SlideInfo4_6::parse(&bytes, 0).unwrap();
        assert_eq!(info.auth_value_add, 0x2_0000_0000);
        let mut pages = vec![0u8; 4096];
        // Auth slot: bit 63, key 0 (IA) at bits 49-50,
        // addrDiv bit 48, diversity 0x42 at bits 32-47,
        // stored value 0x500. Delta must be 0: the top
        // byte is 0x80, which the mask would read as a
        // delta, so this chain uses a mask that excludes
        // bit 63 in the fixture below instead.
        let auth_raw = (1u64 << 63) | (1u64 << 48) | (0x42u64 << 32) | 0x500;
        pages[0..8].copy_from_slice(&slot(auth_raw));
        let mask_no_top = 0x7F00_0000_0000_0000u64;
        let bytes = build_slide_info4_6(5, 4096, &[0], &[], mask_no_top, 0x1000, 0x2_0000_0000);
        let info = SlideInfo4_6::parse(&bytes, 0).unwrap();
        let report = apply_slide4_6(&info, &mut pages, 0x40, 0x1_0000_0000).unwrap();
        assert_eq!(report.auth_rebased, 1);
        let signed = u64::from_le_bytes(pages[0..8].try_into().unwrap());
        let expected = sign6(0x2_0000_0000 + 0x500 + 0x40, 0, 0x42, true, 0x1_0000_0000);
        assert_eq!(signed, expected);
        assert_eq!(signed & 0x0000_FFFF_FFFF_FFFF, 0x2_0000_0540);
    }

    #[test]
    fn v5_plain_slot_uses_value_add() {
        let bytes = build_slide_info4_6(5, 4096, &[0], &[], MASK, 0x1000, 0x2_0000_0000);
        let info = SlideInfo4_6::parse(&bytes, 0).unwrap();
        let mut pages = vec![0u8; 4096];
        pages[0..8].copy_from_slice(&slot(0x80));
        let report = apply_slide4_6(&info, &mut pages, 0x20, 0).unwrap();
        assert_eq!(report.auth_rebased, 0);
        assert_eq!(
            u64::from_le_bytes(pages[0..8].try_into().unwrap()),
            0x1000 + 0x80 + 0x20
        );
    }

    #[test]
    fn v1_bitmap_applies_marked_words() {
        // 128-byte bitmap: 4096-byte page. Mark words 0
        // and 9.
        let mut bitmap = vec![0u8; 128];
        bitmap[0] |= 1 << 0;
        bitmap[1] |= 1 << 1;
        let bytes = build_slide_info1_6(&[0, SLIDE_PAGE_NO_REBASE6], &[bitmap]);
        let info = SlideInfo1_6::parse(&bytes, 0).unwrap();
        assert_eq!(info.page_size6(), 4096);
        assert_eq!(info.rebased_pages6(), 1);
        let mut pages = vec![0u8; 8192];
        pages[0..4].copy_from_slice(&0x1000u32.to_le_bytes());
        pages[36..40].copy_from_slice(&0x2000u32.to_le_bytes());
        pages[4..8].copy_from_slice(&0x3000u32.to_le_bytes());
        let rebased = apply_slide1_6(&info, &mut pages, 0x400).unwrap();
        assert_eq!(rebased, 2);
        assert_eq!(u32::from_le_bytes(pages[0..4].try_into().unwrap()), 0x1400);
        assert_eq!(u32::from_le_bytes(pages[36..40].try_into().unwrap()), 0x2400);
        // Unmarked word untouched.
        assert_eq!(u32::from_le_bytes(pages[4..8].try_into().unwrap()), 0x3000);
    }

    #[test]
    fn v1_refuses_bad_toc_and_overflow() {
        let bytes = build_slide_info1_6(&[7], &[vec![0u8; 128]]);
        let info = SlideInfo1_6::parse(&bytes, 0).unwrap();
        let mut pages = vec![0u8; 4096];
        assert!(apply_slide1_6(&info, &mut pages, 0x10).is_err());
        let mut bitmap = vec![0u8; 128];
        bitmap[0] = 1;
        let bytes = build_slide_info1_6(&[0], &[bitmap]);
        let info = SlideInfo1_6::parse(&bytes, 0).unwrap();
        pages[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(apply_slide1_6(&info, &mut pages, 1).is_err());
        assert!(SlideInfo1_6::parse(&build_slide_info4_6(4, 4096, &[0], &[], MASK, 0, 0), 0).is_err());
    }
}
