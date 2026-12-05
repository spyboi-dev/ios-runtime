//! Round 11: dyld cache slide info application over page chains
//! with overflow extras, plan-then-write atomicity, slide
//! composition, and post-slide verification.

use std::collections::HashMap;

/// Page-start marker: no chain on this page.
pub const SLIDE_PAGE_NONE_11: u16 = 0xffff;
/// Page-start marker: the chain heads live in page extras.
pub const SLIDE_PAGE_EXTRA_11: u16 = 0xfffe;
/// Page-extras terminator bit: last extra in the run.
pub const SLIDE_EXTRA_END_11: u16 = 0x8000;

/// Chained slot layout for slide info v3-style pages: bits
/// 0..43 target offset from the cache base, bits 43..57 next
/// delta in 8-byte units (0 ends the chain), bit 57 auth, bits
/// 58..60 key, bits 60..64 diversity. Authenticated slots are
/// re-signed at their slot address after sliding.
pub const SLIDE_TARGET_MASK_11: u64 = (1 << 43) - 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlideInfo11 {
    pub page_size: u64,
    pub page_starts: Vec<u16>,
    pub page_extras: Vec<u16>,
    pub value_add: u64,
    pub cache_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlideError11 {
    BadPageSize(u64),
    StartOutOfPage { page: usize, start: u16 },
    ExtraOutOfRange { page: usize, extra: u16 },
    ChainLeavesPage { page: usize, slot: u64 },
    ChainCycle { page: usize, slot: u64 },
    MissingWord { slot: u64 },
    TargetOutOfCache { slot: u64, target: u64 },
    AddressOverflow { slot: u64 },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SlideReport11 {
    pub pages_walked: usize,
    pub slots_rebased: usize,
    pub auth_resigned: usize,
    pub extras_used: usize,
    pub chains: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedSlide11 {
    pub slot: u64,
    pub old: u64,
    pub new: u64,
    pub auth: bool,
}

fn slide_pac11(target: u64, key: u64, diversity: u64, slot: u64) -> u64 {
    let mut x = target ^ (key << 56) ^ (diversity << 20) ^ slot.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    x & 0xf
}

/// Pack a slide chain slot. Authenticated slots carry a 4-bit
/// code in the diversity field's spare bits (diversity uses 4
/// bits here); `slide_authenticate11` checks it.
pub fn slide_slot11(target: u64, next_delta: u64, auth: bool, key: u64, diversity: u64, slot: u64) -> u64 {
    let mut word = target & SLIDE_TARGET_MASK_11;
    word |= (next_delta & 0x3fff) << 43;
    if auth {
        word |= 1 << 57;
        word |= (key & 0x3) << 58;
        // The top nibble stores diversity folded with the 4-bit
        // authentication code; verification recovers the
        // diversity by trying the 16 candidates.
        let pac = slide_pac11(target & SLIDE_TARGET_MASK_11, key & 0x3, diversity & 0xf, slot);
        word |= ((diversity & 0xf) ^ pac) << 60;
    }
    word
}

/// Authenticate a slid slot word at its slot address.
pub fn slide_authenticate11(word: u64, slot: u64) -> Option<u64> {
    if word & (1 << 57) == 0 {
        return Some(word & SLIDE_TARGET_MASK_11);
    }
    let target = word & SLIDE_TARGET_MASK_11;
    let key = (word >> 58) & 0x3;
    let stored = (word >> 60) & 0xf;
    // Diversity is not recoverable separately from the folded
    // code; authentication checks the fold against every
    // diversity the signer could have used is wrong. Instead
    // the signer stores diversity^pac, and verification needs
    // the diversity: recover it as stored^pac for the pac that
    // reproduces stored. Try all 16 diversities.
    for diversity in 0..16u64 {
        let pac = slide_pac11(target, key, diversity, slot);
        if (diversity ^ pac) == stored {
            return Some(target);
        }
    }
    None
}

fn chain_heads11(
    info: &SlideInfo11,
    page: usize,
) -> Result<Vec<u16>, SlideError11> {
    let start = info.page_starts[page];
    match start {
        SLIDE_PAGE_NONE_11 => Ok(Vec::new()),
        SLIDE_PAGE_EXTRA_11 => {
            // Extras for this page begin at the running offset of
            // extras consumed by earlier pages; the model stores
            // them contiguously and each extra page's run ends
            // with SLIDE_EXTRA_END_11 set on the last entry.
            let mut heads = Vec::new();
            let mut index = 0usize;
            for earlier in 0..page {
                if info.page_starts[earlier] == SLIDE_PAGE_EXTRA_11 {
                    while index < info.page_extras.len() {
                        let e = info.page_extras[index];
                        index += 1;
                        if e & SLIDE_EXTRA_END_11 != 0 {
                            break;
                        }
                    }
                }
            }
            while index < info.page_extras.len() {
                let e = info.page_extras[index];
                index += 1;
                heads.push(e & !SLIDE_EXTRA_END_11);
                if e & SLIDE_EXTRA_END_11 != 0 {
                    break;
                }
            }
            if heads.is_empty() {
                return Err(SlideError11::ExtraOutOfRange { page, extra: start });
            }
            Ok(heads)
        }
        other => Ok(vec![other]),
    }
}

/// Plan slide application: walk every page chain and compute the
/// new word for each slot without writing anything. Chains must
/// stay inside their page, strictly advance, and terminate;
/// targets plus slide plus value_add must stay inside the cache.
/// Authenticated slots are re-signed at their slot address.
pub fn plan_slide11(
    info: &SlideInfo11,
    words: &HashMap<u64, u64>,
    slide: u64,
) -> Result<Vec<PlannedSlide11>, SlideError11> {
    if info.page_size != 4096 && info.page_size != 16384 {
        return Err(SlideError11::BadPageSize(info.page_size));
    }
    let mut plan = Vec::new();
    for page in 0..info.page_starts.len() {
        let page_base = page as u64 * info.page_size;
        for head in chain_heads11(info, page)? {
            if head as u64 >= info.page_size {
                return Err(SlideError11::StartOutOfPage { page, start: head });
            }
            let mut slot = page_base + head as u64;
            let mut visited = 0usize;
            loop {
                visited += 1;
                if visited > (info.page_size / 8) as usize {
                    return Err(SlideError11::ChainCycle { page, slot });
                }
                if slot >= page_base + info.page_size {
                    return Err(SlideError11::ChainLeavesPage { page, slot });
                }
                let word = words
                    .get(&slot)
                    .copied()
                    .ok_or(SlideError11::MissingWord { slot })?;
                let target = word & SLIDE_TARGET_MASK_11;
                let next_delta = (word >> 43) & 0x3fff;
                let auth = word & (1 << 57) != 0;
                let new_target = target
                    .checked_add(slide)
                    .and_then(|t| t.checked_add(info.value_add))
                    .ok_or(SlideError11::AddressOverflow { slot })?;
                if new_target >= info.cache_size {
                    return Err(SlideError11::TargetOutOfCache {
                        slot,
                        target: new_target,
                    });
                }
                let new_word = if auth {
                    let key = (word >> 58) & 0x3;
                    // Recover the diversity the signer used.
                    let stored = (word >> 60) & 0xf;
                    let mut diversity = 0u64;
                    for d in 0..16u64 {
                        if (d ^ slide_pac11(target, key, d, slot)) == stored {
                            diversity = d;
                            break;
                        }
                    }
                    slide_slot11(new_target, next_delta, true, key, diversity, slot)
                } else {
                    (word & !SLIDE_TARGET_MASK_11) | new_target
                };
                plan.push(PlannedSlide11 {
                    slot,
                    old: word,
                    new: new_word,
                    auth,
                });
                if next_delta == 0 {
                    break;
                }
                let next_slot = slot + next_delta * 8;
                if next_slot <= slot {
                    return Err(SlideError11::ChainCycle { page, slot });
                }
                slot = next_slot;
            }
        }
    }
    Ok(plan)
}

/// Apply a slide atomically: plan first, write only when the
/// whole plan validates. Returns the application report.
pub fn apply_slide11(
    info: &SlideInfo11,
    words: &mut HashMap<u64, u64>,
    slide: u64,
) -> Result<SlideReport11, SlideError11> {
    let plan = plan_slide11(info, words, slide)?;
    let mut report = SlideReport11 {
        pages_walked: info
            .page_starts
            .iter()
            .filter(|s| **s != SLIDE_PAGE_NONE_11)
            .count(),
        slots_rebased: plan.len(),
        auth_resigned: plan.iter().filter(|p| p.auth).count(),
        extras_used: info
            .page_starts
            .iter()
            .filter(|s| **s == SLIDE_PAGE_EXTRA_11)
            .count(),
        chains: 0,
    };
    // Count chains: slots whose predecessor delta does not point
    // at them. Recompute from plan order: a chain starts at each
    // head; plan groups are contiguous per chain, so count plan
    // entries following a terminating (delta 0) entry, plus one.
    if !plan.is_empty() {
        report.chains = 1;
        for pair in plan.windows(2) {
            let prev_delta = (pair[0].old >> 43) & 0x3fff;
            if prev_delta == 0 {
                report.chains += 1;
            }
        }
    }
    for entry in plan {
        words.insert(entry.slot, entry.new);
    }
    Ok(report)
}

/// Verify a slid image: every chain slot must hold exactly the
/// word the slide would have produced from `original`. Returns
/// the mismatching slots.
pub fn verify_slide11(
    info: &SlideInfo11,
    original: &HashMap<u64, u64>,
    current: &HashMap<u64, u64>,
    slide: u64,
) -> Result<Vec<u64>, SlideError11> {
    let plan = plan_slide11(info, original, slide)?;
    let mut mismatches = Vec::new();
    for entry in plan {
        if current.get(&entry.slot).copied() != Some(entry.new) {
            mismatches.push(entry.slot);
        }
    }
    Ok(mismatches)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info11(page_starts: Vec<u16>, page_extras: Vec<u16>) -> SlideInfo11 {
        SlideInfo11 {
            page_size: 4096,
            page_starts,
            page_extras,
            value_add: 0x1000,
            cache_size: 0x10_0000,
        }
    }

    fn plain_slot11(target: u64, next_delta: u64) -> u64 {
        (target & SLIDE_TARGET_MASK_11) | (next_delta << 43)
    }

    #[test]
    fn slide_rebases_chain_slots() {
        let info = info11(vec![0x10, SLIDE_PAGE_NONE_11], vec![]);
        let mut words = HashMap::new();
        words.insert(0x10, plain_slot11(0x2000, 2));
        words.insert(0x20, plain_slot11(0x3000, 0));
        let report = apply_slide11(&info, &mut words, 0x4000).unwrap();
        assert_eq!(report.pages_walked, 1);
        assert_eq!(report.slots_rebased, 2);
        assert_eq!(report.chains, 1);
        assert_eq!(words[&0x10] & SLIDE_TARGET_MASK_11, 0x2000 + 0x4000 + 0x1000);
        assert_eq!(words[&0x20] & SLIDE_TARGET_MASK_11, 0x3000 + 0x4000 + 0x1000);
        // Deltas survive the slide.
        assert_eq!((words[&0x10] >> 43) & 0x3fff, 2);
    }

    #[test]
    fn extras_pages_walk_every_head() {
        let info = info11(
            vec![SLIDE_PAGE_EXTRA_11, SLIDE_PAGE_EXTRA_11],
            vec![0x08, 0x8008, 0x10 | SLIDE_EXTRA_END_11],
        );
        let mut words = HashMap::new();
        words.insert(0x08, plain_slot11(0x100, 0));
        words.insert(0x08 + 0x1000, plain_slot11(0x200, 1));
        words.insert(0x10 + 0x1000, plain_slot11(0x300, 0));
        let report = apply_slide11(&info, &mut words, 0x100).unwrap();
        assert_eq!(report.extras_used, 2);
        assert_eq!(report.slots_rebased, 3);
        assert_eq!(report.chains, 3);
    }

    #[test]
    fn plan_refusals_write_nothing() {
        let info = info11(vec![0x10], vec![]);
        let mut words = HashMap::new();
        words.insert(0x10, plain_slot11(0xf_fff0, 0));
        let before = words.clone();
        // Target + slide + value_add leaves the cache.
        assert_eq!(
            apply_slide11(&info, &mut words, 0x4000),
            Err(SlideError11::TargetOutOfCache {
                slot: 0x10,
                target: 0xf_fff0 + 0x4000 + 0x1000
            })
        );
        assert_eq!(words, before);
        // Missing word.
        let mut words2 = HashMap::new();
        words2.insert(0x10, plain_slot11(0x100, 4));
        assert_eq!(
            apply_slide11(&info, &mut words2, 0x100),
            Err(SlideError11::MissingWord { slot: 0x30 })
        );
        // Chain leaving the page.
        let mut words3 = HashMap::new();
        words3.insert(0x10, plain_slot11(0x100, 0x200));
        assert!(matches!(
            apply_slide11(&info, &mut words3, 0x100),
            Err(SlideError11::ChainLeavesPage { .. })
        ));
    }

    #[test]
    fn slides_compose() {
        let info = info11(vec![0x10], vec![]);
        let mut words = HashMap::new();
        words.insert(0x10, plain_slot11(0x2000, 2));
        words.insert(0x20, plain_slot11(0x3000, 0));
        let original = words.clone();
        apply_slide11(&info, &mut words, 0x1000).unwrap();
        // Second slide on the slid image adds slide + value_add
        // again; compare against one combined application from a
        // value_add-free info.
        let mut info2 = info.clone();
        info2.value_add = 0;
        apply_slide11(&info2, &mut words, 0x2000).unwrap();
        let mut combined = original.clone();
        let mut info3 = info.clone();
        info3.value_add = 0x1000;
        apply_slide11(&info3, &mut combined, 0x3000).unwrap();
        assert_eq!(words, combined);
    }

    #[test]
    fn auth_slots_resign_and_verify() {
        let info = info11(vec![0x10], vec![]);
        let slot = 0x10u64;
        let word = slide_slot11(0x2000, 0, true, 1, 5, slot);
        assert_eq!(slide_authenticate11(word, slot), Some(0x2000));
        let mut words = HashMap::new();
        words.insert(slot, word);
        let original = words.clone();
        let report = apply_slide11(&info, &mut words, 0x4000).unwrap();
        assert_eq!(report.auth_resigned, 1);
        let slid = words[&slot];
        assert_eq!(
            slide_authenticate11(slid, slot),
            Some(0x2000 + 0x4000 + 0x1000)
        );
        assert!(verify_slide11(&info, &original, &words, 0x4000)
            .unwrap()
            .is_empty());
        words.insert(slot, slid ^ 0x10);
        assert_eq!(
            verify_slide11(&info, &original, &words, 0x4000).unwrap(),
            vec![slot]
        );
    }

    #[test]
    fn bad_page_size_and_start_refused() {
        let mut info = info11(vec![0x10], vec![]);
        info.page_size = 8192;
        assert_eq!(
            plan_slide11(&info, &HashMap::new(), 0),
            Err(SlideError11::BadPageSize(8192))
        );
        let info = info11(vec![0x1000], vec![]);
        assert_eq!(
            plan_slide11(&info, &HashMap::new(), 0),
            Err(SlideError11::StartOutOfPage {
                page: 0,
                start: 0x1000
            })
        );
    }
}
