//! Guest-memory round 14 (Milestone 120):
//! `PageCompressor14`, guest page compression
//! (a run-length page codec with a zero-page
//! shortcut and exact round-trips, a capped
//! compressed pool that swaps incompressible
//! pages instead, fault-time decompression with
//! savings accounting); `PageMigrator14`, page
//! migration between memory tiers (access-heat
//! tracking with decay, hot pages promoted and
//! cold pages demoted under a per-interval byte
//! budget, anti-thrash cooldowns); and
//! `SwapCache14`, swap slot management (slot
//! allocation and freeing, swap-in retaining
//! the slot in cache until pressure, clustered
//! readahead of neighbouring slots).

use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------
// Page compression codec
// ---------------------------------------------------------------------

/// Guest page size the codec works on.
pub const PAGE_SIZE14: usize = 4096;

/// Why a compressed page failed to decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError14 {
    /// The encoded stream ended early.
    Truncated,
    /// A token claimed more output than a page.
    Overlong,
    /// An unknown token tag.
    BadTag { tag: u8 },
}

const TAG_LITERAL14: u8 = 0x00;
const TAG_REPEAT14: u8 = 0x01;
const TAG_ZERO_PAGE14: u8 = 0x02;

/// Compress one page. Encoding: a zero page is a
/// single tag byte; otherwise a token stream of
/// literal runs (tag, u16 length, bytes) and
/// repeat runs (tag, byte, u16 length) for runs
/// of four or more equal bytes.
pub fn compress_page14(page: &[u8]) -> Vec<u8> {
    if page.iter().all(|b| *b == 0) {
        return vec![TAG_ZERO_PAGE14];
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < page.len() {
        // Measure the run at i.
        let mut run = 1;
        while i + run < page.len() && page[i + run] == page[i] && run < u16::MAX as usize {
            run += 1;
        }
        if run >= 4 {
            out.push(TAG_REPEAT14);
            out.push(page[i]);
            out.extend_from_slice(&(run as u16).to_le_bytes());
            i += run;
        } else {
            // Literal run until the next long run
            // or the literal cap.
            let start = i;
            i += run;
            while i < page.len() && i - start < u16::MAX as usize {
                let mut next_run = 1;
                while i + next_run < page.len() && page[i + next_run] == page[i] {
                    next_run += 1;
                }
                if next_run >= 4 {
                    break;
                }
                i += next_run;
            }
            let len = i - start;
            out.push(TAG_LITERAL14);
            out.extend_from_slice(&(len as u16).to_le_bytes());
            out.extend_from_slice(&page[start..i]);
        }
    }
    out
}

/// Decompress a page produced by
/// `compress_page14`. The output must be
/// exactly `expected_len` bytes.
pub fn decompress_page14(encoded: &[u8], expected_len: usize) -> Result<Vec<u8>, CodecError14> {
    if encoded == [TAG_ZERO_PAGE14] {
        return Ok(vec![0u8; expected_len]);
    }
    let mut out = Vec::with_capacity(expected_len);
    let mut i = 0;
    while i < encoded.len() {
        let tag = encoded[i];
        i += 1;
        match tag {
            TAG_LITERAL14 => {
                if i + 2 > encoded.len() {
                    return Err(CodecError14::Truncated);
                }
                let len = u16::from_le_bytes([encoded[i], encoded[i + 1]]) as usize;
                i += 2;
                if i + len > encoded.len() {
                    return Err(CodecError14::Truncated);
                }
                if out.len() + len > expected_len {
                    return Err(CodecError14::Overlong);
                }
                out.extend_from_slice(&encoded[i..i + len]);
                i += len;
            }
            TAG_REPEAT14 => {
                if i + 3 > encoded.len() {
                    return Err(CodecError14::Truncated);
                }
                let byte = encoded[i];
                let len = u16::from_le_bytes([encoded[i + 1], encoded[i + 2]]) as usize;
                i += 3;
                if out.len() + len > expected_len {
                    return Err(CodecError14::Overlong);
                }
                out.extend(std::iter::repeat(byte).take(len));
            }
            other => return Err(CodecError14::BadTag { tag: other }),
        }
    }
    if out.len() != expected_len {
        return Err(CodecError14::Truncated);
    }
    Ok(out)
}

/// Where a compressed-out page went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageDisposition14 {
    Compressed { stored_bytes: usize },
    /// Incompressible (or pool full): the page
    /// swaps instead of compressing.
    Swapped,
}

/// A capped pool of compressed pages. Pages that
/// do not shrink below three quarters of a page
/// swap directly; when the pool is full, new
/// compressions also swap. Faulting a page back
/// decompresses it and frees its pool bytes.
#[derive(Debug, Clone)]
pub struct PageCompressor14 {
    pool: HashMap<u64, Vec<u8>>,
    swapped: HashSet<u64>,
    pool_capacity_bytes: usize,
    pool_bytes: usize,
    pub compressions: u64,
    pub decompressions: u64,
    pub bytes_saved: u64,
}

impl PageCompressor14 {
    pub fn new(pool_capacity_bytes: usize) -> Self {
        Self {
            pool: HashMap::new(),
            swapped: HashSet::new(),
            pool_capacity_bytes,
            pool_bytes: 0,
            compressions: 0,
            decompressions: 0,
            bytes_saved: 0,
        }
    }

    /// Compress a cold page out of resident
    /// memory.
    pub fn compress_out(&mut self, page_id: u64, page: &[u8]) -> PageDisposition14 {
        let encoded = compress_page14(page);
        let worthwhile = encoded.len() * 4 < page.len() * 3;
        if !worthwhile || self.pool_bytes + encoded.len() > self.pool_capacity_bytes {
            self.swapped.insert(page_id);
            return PageDisposition14::Swapped;
        }
        if let Some(old) = self.pool.insert(page_id, encoded.clone()) {
            self.pool_bytes -= old.len();
        }
        self.swapped.remove(&page_id);
        self.pool_bytes += encoded.len();
        self.compressions += 1;
        self.bytes_saved += (page.len() - encoded.len()) as u64;
        PageDisposition14::Compressed {
            stored_bytes: encoded.len(),
        }
    }

    /// Fault a page back in. Compressed pages
    /// decompress exactly; swapped pages report
    /// None (the caller reads swap).
    pub fn fault_in(&mut self, page_id: u64) -> Option<Vec<u8>> {
        let encoded = self.pool.remove(&page_id)?;
        self.pool_bytes -= encoded.len();
        self.decompressions += 1;
        decompress_page14(&encoded, PAGE_SIZE14).ok()
    }

    pub fn is_compressed(&self, page_id: u64) -> bool {
        self.pool.contains_key(&page_id)
    }

    pub fn is_swapped(&self, page_id: u64) -> bool {
        self.swapped.contains(&page_id)
    }

    pub fn pool_bytes(&self) -> usize {
        self.pool_bytes
    }

    pub fn pool_pages(&self) -> usize {
        self.pool.len()
    }
}

// ---------------------------------------------------------------------
// Page migration between tiers
// ---------------------------------------------------------------------

/// Memory tiers, fastest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier14 {
    Fast,
    Slow,
    Swap,
}

/// One tracked page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigratablePage14 {
    pub id: u64,
    pub tier: Tier14,
    pub heat: u32,
    pub last_migrated_ms: Option<u64>,
}

/// What one migration pass did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport14 {
    pub promoted: Vec<u64>,
    pub demoted: Vec<u64>,
    pub bytes_moved: u64,
    /// Candidates skipped by the budget or the
    /// cooldown.
    pub deferred: usize,
}

/// Moves pages between tiers by access heat.
/// Heat accumulates per access and decays by
/// half each interval the caller advances.
/// A pass promotes the hottest slow pages to
/// fast and demotes the coldest fast pages to
/// slow, bounded by a byte budget; a page
/// migrated within the cooldown is skipped so
/// borderline pages do not thrash.
#[derive(Debug, Clone)]
pub struct PageMigrator14 {
    pages: HashMap<u64, MigratablePage14>,
    page_bytes: u64,
    promote_heat: u32,
    demote_heat: u32,
    cooldown_ms: u64,
    pub total_migrations: u64,
}

impl PageMigrator14 {
    pub fn new(page_bytes: u64, promote_heat: u32, demote_heat: u32, cooldown_ms: u64) -> Self {
        Self {
            pages: HashMap::new(),
            page_bytes: page_bytes.max(1),
            promote_heat,
            demote_heat,
            cooldown_ms,
            total_migrations: 0,
        }
    }

    pub fn add_page(&mut self, id: u64, tier: Tier14) {
        self.pages.insert(
            id,
            MigratablePage14 {
                id,
                tier,
                heat: 0,
                last_migrated_ms: None,
            },
        );
    }

    pub fn record_access(&mut self, id: u64) {
        if let Some(page) = self.pages.get_mut(&id) {
            page.heat = page.heat.saturating_add(1);
        }
    }

    /// Decay every page's heat by half (one
    /// aging interval).
    pub fn decay(&mut self) {
        for page in self.pages.values_mut() {
            page.heat /= 2;
        }
    }

    pub fn tier_of(&self, id: u64) -> Option<Tier14> {
        self.pages.get(&id).map(|p| p.tier)
    }

    pub fn heat_of(&self, id: u64) -> Option<u32> {
        self.pages.get(&id).map(|p| p.heat)
    }

    pub fn pages_in_tier(&self, tier: Tier14) -> usize {
        self.pages.values().filter(|p| p.tier == tier).count()
    }

    fn in_cooldown(&self, page: &MigratablePage14, now_ms: u64) -> bool {
        match page.last_migrated_ms {
            Some(at) => now_ms.saturating_sub(at) < self.cooldown_ms,
            None => false,
        }
    }

    /// Run one migration pass under a byte budget.
    /// Promotions (hottest first) spend the
    /// budget before demotions (coldest first).
    pub fn migrate(&mut self, now_ms: u64, budget_bytes: u64) -> MigrationReport14 {
        let mut promotions: Vec<u64> = self
            .pages
            .values()
            .filter(|p| p.tier == Tier14::Slow && p.heat >= self.promote_heat)
            .map(|p| p.id)
            .collect();
        promotions.sort_by(|a, b| {
            let ha = self.pages[a].heat;
            let hb = self.pages[b].heat;
            hb.cmp(&ha).then(a.cmp(b))
        });
        let mut demotions: Vec<u64> = self
            .pages
            .values()
            .filter(|p| p.tier == Tier14::Fast && p.heat <= self.demote_heat)
            .map(|p| p.id)
            .collect();
        demotions.sort_by(|a, b| {
            let ha = self.pages[a].heat;
            let hb = self.pages[b].heat;
            ha.cmp(&hb).then(a.cmp(b))
        });
        let mut report = MigrationReport14 {
            promoted: Vec::new(),
            demoted: Vec::new(),
            bytes_moved: 0,
            deferred: 0,
        };
        for id in promotions {
            if self.in_cooldown(&self.pages[&id], now_ms)
                || report.bytes_moved + self.page_bytes > budget_bytes
            {
                report.deferred += 1;
                continue;
            }
            let page = self.pages.get_mut(&id).unwrap();
            page.tier = Tier14::Fast;
            page.last_migrated_ms = Some(now_ms);
            report.promoted.push(id);
            report.bytes_moved += self.page_bytes;
            self.total_migrations += 1;
        }
        for id in demotions {
            if self.in_cooldown(&self.pages[&id], now_ms)
                || report.bytes_moved + self.page_bytes > budget_bytes
            {
                report.deferred += 1;
                continue;
            }
            let page = self.pages.get_mut(&id).unwrap();
            page.tier = Tier14::Slow;
            page.last_migrated_ms = Some(now_ms);
            report.demoted.push(id);
            report.bytes_moved += self.page_bytes;
            self.total_migrations += 1;
        }
        report
    }
}

// ---------------------------------------------------------------------
// Swap cache
// ---------------------------------------------------------------------

/// Swap slot management with a swap cache: a
/// swapped-in page keeps its slot (cached)
/// until pressure reclaims it, so a re-swap-out
/// of an unchanged page costs no write.
/// Readahead pulls neighbouring slots into the
/// cache on a fault.
#[derive(Debug, Clone)]
pub struct SwapCache14 {
    slots: HashMap<u64, u64>, // page id -> slot
    slot_owner: HashMap<u64, u64>, // slot -> page id
    cached: HashSet<u64>,     // page ids resident with a valid slot
    dirty: HashSet<u64>,      // resident pages changed since swap-out
    next_slot: u64,
    free_slots: Vec<u64>,
    pub swap_outs: u64,
    pub swap_ins: u64,
    pub cache_hits: u64,
    pub writes_avoided: u64,
}

impl SwapCache14 {
    pub fn new() -> Self {
        Self {
            slots: HashMap::new(),
            slot_owner: HashMap::new(),
            cached: HashSet::new(),
            dirty: HashSet::new(),
            next_slot: 0,
            free_slots: Vec::new(),
            swap_outs: 0,
            swap_ins: 0,
            cache_hits: 0,
            writes_avoided: 0,
        }
    }

    fn alloc_slot(&mut self) -> u64 {
        if let Some(slot) = self.free_slots.pop() {
            return slot;
        }
        let slot = self.next_slot;
        self.next_slot += 1;
        slot
    }

    /// Swap a page out. A cached, unchanged page
    /// reuses its slot without a write.
    pub fn swap_out(&mut self, page_id: u64) -> u64 {
        if self.cached.contains(&page_id) && !self.dirty.contains(&page_id) {
            self.writes_avoided += 1;
            self.cached.remove(&page_id);
            return self.slots[&page_id];
        }
        let slot = match self.slots.get(&page_id) {
            Some(slot) => *slot,
            None => {
                let slot = self.alloc_slot();
                self.slots.insert(page_id, slot);
                self.slot_owner.insert(slot, page_id);
                slot
            }
        };
        self.cached.remove(&page_id);
        self.dirty.remove(&page_id);
        self.swap_outs += 1;
        slot
    }

    /// Swap a page in: the slot stays allocated
    /// and the page joins the cache. Neighbouring
    /// slots (within `readahead` of this slot)
    /// whose pages are swapped out join the cache
    /// too. Returns the readahead page ids.
    pub fn swap_in(&mut self, page_id: u64, readahead: u64) -> Option<Vec<u64>> {
        let slot = *self.slots.get(&page_id)?;
        self.swap_ins += 1;
        self.cached.insert(page_id);
        let mut ahead = Vec::new();
        for neighbour in slot.saturating_sub(readahead)..=(slot + readahead) {
            if neighbour == slot {
                continue;
            }
            if let Some(owner) = self.slot_owner.get(&neighbour) {
                if !self.cached.contains(owner) {
                    self.cached.insert(*owner);
                    ahead.push(*owner);
                }
            }
        }
        ahead.sort_unstable();
        Some(ahead)
    }

    /// A resident page was written: its cached
    /// slot is stale.
    pub fn mark_dirty(&mut self, page_id: u64) {
        if self.cached.contains(&page_id) {
            self.dirty.insert(page_id);
        }
    }

    /// Fault on a page: a cache hit when the page
    /// is resident in the swap cache.
    pub fn fault(&mut self, page_id: u64) -> bool {
        if self.cached.contains(&page_id) {
            self.cache_hits += 1;
            true
        } else {
            false
        }
    }

    /// Reclaim cache entries under pressure:
    /// clean cached pages drop their slot copy
    /// (the slot stays valid for the next
    /// swap-out), dirty ones keep it. Returns
    /// how many entries were dropped.
    pub fn reclaim_cache(&mut self, max_drop: usize) -> usize {
        let mut droppable: Vec<u64> = self
            .cached
            .iter()
            .copied()
            .filter(|id| !self.dirty.contains(id))
            .collect();
        droppable.sort_unstable();
        let mut dropped = 0;
        for id in droppable {
            if dropped >= max_drop {
                break;
            }
            self.cached.remove(&id);
            dropped += 1;
        }
        dropped
    }

    /// The page was freed: release its slot.
    pub fn free_page(&mut self, page_id: u64) -> bool {
        self.cached.remove(&page_id);
        self.dirty.remove(&page_id);
        match self.slots.remove(&page_id) {
            Some(slot) => {
                self.slot_owner.remove(&slot);
                self.free_slots.push(slot);
                true
            }
            None => false,
        }
    }

    pub fn slot_of(&self, page_id: u64) -> Option<u64> {
        self.slots.get(&page_id).copied()
    }

    pub fn cached_pages(&self) -> usize {
        self.cached.len()
    }
}

impl Default for SwapCache14 {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patterned_page() -> Vec<u8> {
        let mut page = vec![0u8; PAGE_SIZE14];
        for (i, byte) in page.iter_mut().enumerate() {
            *byte = match i / 512 {
                0 => 0xAA,
                1 => (i % 251) as u8,
                2 => 0,
                _ => 0x55,
            };
        }
        page
    }

    #[test]
    fn codec_round_trips_pages() {
        for page in [
            vec![0u8; PAGE_SIZE14],
            vec![0xFFu8; PAGE_SIZE14],
            patterned_page(),
            (0..PAGE_SIZE14).map(|i| (i % 256) as u8).collect::<Vec<u8>>(),
        ] {
            let encoded = compress_page14(&page);
            let decoded = decompress_page14(&encoded, PAGE_SIZE14).unwrap();
            assert_eq!(decoded, page);
        }
        // The zero page is one byte.
        assert_eq!(compress_page14(&vec![0u8; PAGE_SIZE14]).len(), 1);
        // A uniform page is one repeat token.
        assert_eq!(compress_page14(&vec![7u8; PAGE_SIZE14]).len(), 4);
        // Patterned data shrinks well below half.
        assert!(compress_page14(&patterned_page()).len() < PAGE_SIZE14 / 2);
    }

    #[test]
    fn codec_rejects_corrupt_streams() {
        assert_eq!(
            decompress_page14(&[TAG_LITERAL14, 10, 0, 1, 2], PAGE_SIZE14),
            Err(CodecError14::Truncated)
        );
        assert_eq!(
            decompress_page14(&[0x7F], PAGE_SIZE14),
            Err(CodecError14::BadTag { tag: 0x7F })
        );
        let mut overlong = vec![TAG_REPEAT14, 1];
        overlong.extend_from_slice(&5000u16.to_le_bytes());
        assert_eq!(
            decompress_page14(&overlong, PAGE_SIZE14),
            Err(CodecError14::Overlong)
        );
    }

    #[test]
    fn compressor_pool_and_swap_fallback() {
        let mut compressor = PageCompressor14::new(8_192);
        let page = patterned_page();
        let disposition = compressor.compress_out(1, &page);
        assert!(matches!(
            disposition,
            PageDisposition14::Compressed { .. }
        ));
        assert!(compressor.is_compressed(1));
        assert!(compressor.bytes_saved > 0);
        let back = compressor.fault_in(1).unwrap();
        assert_eq!(back, page);
        assert_eq!(compressor.pool_bytes(), 0);
        // Random-looking data does not shrink
        // below the threshold: it swaps.
        let noise: Vec<u8> = (0..PAGE_SIZE14)
            .map(|i| ((i * 2654435761usize) >> 13) as u8)
            .collect();
        assert_eq!(
            compressor.compress_out(2, &noise),
            PageDisposition14::Swapped
        );
        assert!(compressor.is_swapped(2));
        assert!(compressor.fault_in(2).is_none());
    }

    #[test]
    fn compressor_pool_full_swaps() {
        let mut compressor = PageCompressor14::new(16);
        assert_eq!(
            compressor.compress_out(1, &patterned_page()),
            PageDisposition14::Swapped
        );
    }

    #[test]
    fn migrator_promotes_hot_and_demotes_cold() {
        let mut migrator = PageMigrator14::new(4096, 8, 1, 1_000);
        migrator.add_page(1, Tier14::Slow);
        migrator.add_page(2, Tier14::Fast);
        migrator.add_page(3, Tier14::Slow);
        for _ in 0..10 {
            migrator.record_access(1);
        }
        for _ in 0..4 {
            migrator.record_access(3);
        }
        let report = migrator.migrate(10_000, 1_000_000);
        assert_eq!(report.promoted, vec![1]);
        assert_eq!(report.demoted, vec![2]);
        assert_eq!(report.bytes_moved, 8_192);
        assert_eq!(migrator.tier_of(1), Some(Tier14::Fast));
        assert_eq!(migrator.tier_of(3), Some(Tier14::Slow));
    }

    #[test]
    fn migrator_budget_and_cooldown_defer() {
        let mut migrator = PageMigrator14::new(4096, 8, 1, 5_000);
        migrator.add_page(1, Tier14::Slow);
        migrator.add_page(2, Tier14::Slow);
        for _ in 0..20 {
            migrator.record_access(1);
            migrator.record_access(2);
        }
        // Budget for one page only; the hotter (tie
        // broken by id) goes first.
        let report = migrator.migrate(10_000, 4096);
        assert_eq!(report.promoted, vec![1]);
        assert_eq!(report.deferred, 1);
        // Page 1 cools down: demoting it right away
        // is refused even after its heat decays.
        for _ in 0..5 {
            migrator.decay();
        }
        assert_eq!(migrator.heat_of(1), Some(0));
        let report = migrator.migrate(11_000, 1_000_000);
        assert!(report.demoted.is_empty());
        assert!(report.deferred >= 1);
        // After the cooldown it demotes.
        let report = migrator.migrate(16_000, 1_000_000);
        assert_eq!(report.demoted, vec![1]);
    }

    #[test]
    fn swap_cache_reuses_clean_slots() {
        let mut swap = SwapCache14::new();
        let slot = swap.swap_out(10);
        assert_eq!(swap.swap_outs, 1);
        assert_eq!(swap.swap_in(10, 0), Some(vec![]));
        assert!(swap.fault(10));
        assert_eq!(swap.cache_hits, 1);
        // Unchanged: swapping out again writes
        // nothing.
        assert_eq!(swap.swap_out(10), slot);
        assert_eq!(swap.writes_avoided, 1);
        assert_eq!(swap.swap_outs, 1);
        // Dirtied: the next swap-out writes.
        swap.swap_in(10, 0);
        swap.mark_dirty(10);
        swap.swap_out(10);
        assert_eq!(swap.swap_outs, 2);
    }

    #[test]
    fn swap_readahead_and_reclaim_and_free() {
        let mut swap = SwapCache14::new();
        for page in 0..5u64 {
            swap.swap_out(page);
        }
        // Faulting page 2 pulls slots 1 and 3 in.
        let ahead = swap.swap_in(2, 1).unwrap();
        assert_eq!(ahead, vec![1, 3]);
        assert_eq!(swap.cached_pages(), 3);
        // Reclaim drops clean entries only.
        swap.mark_dirty(2);
        assert_eq!(swap.reclaim_cache(10), 2);
        assert_eq!(swap.cached_pages(), 1);
        assert!(swap.fault(2));
        // Freeing releases the slot for reuse.
        let freed_slot = swap.slot_of(2).unwrap();
        assert!(swap.free_page(2));
        assert_eq!(swap.slot_of(2), None);
        assert_eq!(swap.swap_out(99), freed_slot);
    }
}
