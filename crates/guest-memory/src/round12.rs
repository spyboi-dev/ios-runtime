//! Guest-memory round 12 (Milestone 112):
//! `WalkCache12`, a page-table walk cache
//! (per-ASID cached walks keyed by page number,
//! invalidation by ASID, address range, and
//! shootdown, hit/miss accounting with a
//! bounded cache that evicts the least recently
//! used entry); `DirtyTracker12`, dirty-page
//! tracking (pages dirtied by writes, cleaning
//! in batches with a generation counter so
//! re-dirtied pages stay dirty, dirty sets per
//! mapping); and `FaultBudget12`, fault-rate
//! budgeting (a token bucket over page faults
//! that throttles fault storms, refill by
//! elapsed time, per-kind fault counts).

use std::collections::{HashMap, HashSet, VecDeque};

// ---------------------------------------------------------------------
// Page-table walk cache
// ---------------------------------------------------------------------

/// One cached walk result: the physical frame
/// and permissions for a guest page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkEntry12 {
    pub frame: u64,
    pub writable: bool,
    pub executable: bool,
}

/// A bounded walk cache keyed by (ASID, guest
/// page number). Lookups count hits and misses;
/// insertion past capacity evicts the least
/// recently used entry. Invalidations: one
/// entry, a whole ASID (context switch flush),
/// or an address range (shootdown after unmap).
#[derive(Debug)]
pub struct WalkCache12 {
    entries: HashMap<(u16, u64), WalkEntry12>,
    lru: VecDeque<(u16, u64)>,
    capacity: usize,
    page_size: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl WalkCache12 {
    pub fn new(capacity: usize, page_size: u64) -> Self {
        Self {
            entries: HashMap::new(),
            lru: VecDeque::new(),
            capacity: capacity.max(1),
            page_size: page_size.max(1),
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    fn page_of(&self, address: u64) -> u64 {
        address / self.page_size
    }

    pub fn lookup(&mut self, asid: u16, address: u64) -> Option<WalkEntry12> {
        let key = (asid, self.page_of(address));
        match self.entries.get(&key).copied() {
            Some(entry) => {
                self.hits += 1;
                self.touch(key);
                Some(entry)
            }
            None => {
                self.misses += 1;
                None
            }
        }
    }

    pub fn insert(&mut self, asid: u16, address: u64, entry: WalkEntry12) {
        let key = (asid, self.page_of(address));
        if self.entries.insert(key, entry).is_none() {
            self.lru.push_back(key);
            while self.entries.len() > self.capacity {
                if let Some(victim) = self.lru.pop_front() {
                    self.entries.remove(&victim);
                    self.evictions += 1;
                } else {
                    break;
                }
            }
        } else {
            self.touch(key);
        }
    }

    fn touch(&mut self, key: (u16, u64)) {
        self.lru.retain(|k| *k != key);
        self.lru.push_back(key);
    }

    /// Invalidate one page. Returns whether an
    /// entry was present.
    pub fn invalidate(&mut self, asid: u16, address: u64) -> bool {
        let key = (asid, self.page_of(address));
        let removed = self.entries.remove(&key).is_some();
        if removed {
            self.lru.retain(|k| *k != key);
        }
        removed
    }

    /// Invalidate every entry for an ASID (full
    /// flush on context switch when ASIDs are not
    /// tagged). Returns the count removed.
    pub fn invalidate_asid(&mut self, asid: u16) -> usize {
        let before = self.entries.len();
        self.entries.retain(|(a, _), _| *a != asid);
        self.lru.retain(|(a, _)| *a != asid);
        before - self.entries.len()
    }

    /// Shootdown: invalidate every entry whose
    /// page intersects [start, end) for the ASID.
    /// Returns the count removed.
    pub fn invalidate_range(&mut self, asid: u16, start: u64, end: u64) -> usize {
        if end <= start {
            return 0;
        }
        let first_page = self.page_of(start);
        let last_page = self.page_of(end - 1);
        let before = self.entries.len();
        self.entries.retain(|(a, page), _| {
            !(*a == asid && *page >= first_page && *page <= last_page)
        });
        self.lru
            .retain(|(a, page)| !(*a == asid && *page >= first_page && *page <= last_page));
        before - self.entries.len()
    }

    pub fn hits(&self) -> u64 {
        self.hits
    }

    pub fn misses(&self) -> u64 {
        self.misses
    }

    pub fn evictions(&self) -> u64 {
        self.evictions
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn hit_rate(&self) -> f64 {
        let total = self.hits + self.misses;
        if total == 0 {
            0.0
        } else {
            self.hits as f64 / total as f64
        }
    }
}

// ---------------------------------------------------------------------
// Dirty-page tracking
// ---------------------------------------------------------------------

/// Tracks dirty pages per mapping. Writes mark
/// pages dirty with the current generation.
/// `clean_batch` snapshots the dirty set and
/// bumps the generation: pages re-dirtied during
/// writeback carry the new generation and stay
/// dirty for the next batch, so no write is
/// lost. Pages are identified by guest page
/// number within their mapping.
#[derive(Debug, Default)]
pub struct DirtyTracker12 {
    dirty: HashMap<u32, HashMap<u64, u64>>, // mapping -> page -> generation
    generation: u64,
    total_dirtied: u64,
    total_cleaned: u64,
}

impl DirtyTracker12 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Mark a page dirty. Returns whether it was
    /// newly dirty (false when already dirty in
    /// the current generation).
    pub fn mark_dirty(&mut self, mapping: u32, page: u64) -> bool {
        let pages = self.dirty.entry(mapping).or_default();
        match pages.get(&page) {
            Some(&gen) if gen == self.generation => false,
            _ => {
                pages.insert(page, self.generation);
                self.total_dirtied += 1;
                true
            }
        }
    }

    pub fn is_dirty(&self, mapping: u32, page: u64) -> bool {
        self.dirty
            .get(&mapping)
            .map(|pages| pages.contains_key(&page))
            .unwrap_or(false)
    }

    pub fn dirty_count(&self, mapping: u32) -> usize {
        self.dirty.get(&mapping).map(|p| p.len()).unwrap_or(0)
    }

    pub fn total_dirty(&self) -> usize {
        self.dirty.values().map(|p| p.len()).sum()
    }

    /// Begin a cleaning batch: returns the pages
    /// to write back (mapping, page) and advances
    /// the generation. Pages dirtied after this
    /// call are not in the batch.
    pub fn begin_clean(&mut self) -> Vec<(u32, u64)> {
        let mut batch = Vec::new();
        for (mapping, pages) in &self.dirty {
            for page in pages.keys() {
                batch.push((*mapping, *page));
            }
        }
        batch.sort_unstable();
        self.generation += 1;
        batch
    }

    /// Finish a batch: remove the written pages
    /// that were not re-dirtied after the batch
    /// began (generation still below current).
    /// Returns how many pages became clean.
    pub fn finish_clean(&mut self, batch: &[(u32, u64)]) -> usize {
        let mut cleaned = 0;
        for (mapping, page) in batch {
            if let Some(pages) = self.dirty.get_mut(mapping) {
                if let Some(&gen) = pages.get(page) {
                    if gen < self.generation {
                        pages.remove(page);
                        cleaned += 1;
                    }
                }
            }
        }
        self.total_cleaned += cleaned as u64;
        cleaned
    }

    /// Drop all dirty state for a mapping (it was
    /// unmapped). Returns the pages dropped.
    pub fn drop_mapping(&mut self, mapping: u32) -> usize {
        self.dirty.remove(&mapping).map(|p| p.len()).unwrap_or(0)
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn total_dirtied(&self) -> u64 {
        self.total_dirtied
    }

    pub fn total_cleaned(&self) -> u64 {
        self.total_cleaned
    }
}

// ---------------------------------------------------------------------
// Fault-rate budgeting
// ---------------------------------------------------------------------

/// Fault kinds counted by the budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FaultKind12 {
    DemandZero,
    CopyOnWrite,
    Protection,
    Guard,
    SwapIn,
}

/// The budget's answer for one fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultVerdict12 {
    /// Handle the fault now.
    Proceed,
    /// The budget is exhausted; the caller should
    /// throttle (sleep or batch) and retry.
    Throttle { retry_after_ms: u64 },
}

/// A token bucket over page faults: capacity
/// tokens, refilling at `refill_per_ms`. Each
/// handled fault spends one token. When the
/// bucket is empty the verdict is Throttle with
/// the wait until one token is available. Faults
/// are counted by kind regardless of verdict;
/// throttled faults count separately so a storm
/// is visible in the statistics.
#[derive(Debug)]
pub struct FaultBudget12 {
    capacity: f64,
    tokens: f64,
    refill_per_ms: f64,
    last_refill_ms: u64,
    handled: HashMap<FaultKind12, u64>,
    throttled: u64,
}

impl FaultBudget12 {
    pub fn new(capacity: u32, refill_per_second: u32) -> Self {
        Self {
            capacity: f64::from(capacity.max(1)),
            tokens: f64::from(capacity.max(1)),
            refill_per_ms: f64::from(refill_per_second) / 1000.0,
            last_refill_ms: 0,
            handled: HashMap::new(),
            throttled: 0,
        }
    }

    fn refill(&mut self, now_ms: u64) {
        if now_ms > self.last_refill_ms {
            let elapsed = (now_ms - self.last_refill_ms) as f64;
            self.tokens = (self.tokens + elapsed * self.refill_per_ms).min(self.capacity);
            self.last_refill_ms = now_ms;
        }
    }

    /// Ask to handle one fault of `kind` at
    /// `now_ms`.
    pub fn fault(&mut self, kind: FaultKind12, now_ms: u64) -> FaultVerdict12 {
        self.refill(now_ms);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            *self.handled.entry(kind).or_insert(0) += 1;
            FaultVerdict12::Proceed
        } else {
            self.throttled += 1;
            let wait = if self.refill_per_ms > 0.0 {
                ((1.0 - self.tokens) / self.refill_per_ms).ceil() as u64
            } else {
                u64::MAX
            };
            FaultVerdict12::Throttle {
                retry_after_ms: wait.max(1),
            }
        }
    }

    pub fn handled_count(&self, kind: FaultKind12) -> u64 {
        self.handled.get(&kind).copied().unwrap_or(0)
    }

    pub fn total_handled(&self) -> u64 {
        self.handled.values().sum()
    }

    pub fn throttled(&self) -> u64 {
        self.throttled
    }

    pub fn available_tokens(&mut self, now_ms: u64) -> f64 {
        self.refill(now_ms);
        self.tokens
    }

    /// Fault kinds seen, for reporting.
    pub fn kinds_seen(&self) -> HashSet<FaultKind12> {
        self.handled.keys().copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(frame: u64) -> WalkEntry12 {
        WalkEntry12 {
            frame,
            writable: true,
            executable: false,
        }
    }

    #[test]
    fn walk_cache_hit_miss_and_lru_eviction() {
        let mut cache = WalkCache12::new(2, 4096);
        assert!(cache.lookup(1, 0x1000).is_none());
        cache.insert(1, 0x1000, entry(10));
        cache.insert(1, 0x2000, entry(11));
        assert_eq!(cache.lookup(1, 0x1000).unwrap().frame, 10);
        // 0x1000 was just touched; inserting a
        // third evicts 0x2000.
        cache.insert(1, 0x3000, entry(12));
        assert_eq!(cache.evictions(), 1);
        assert!(cache.lookup(1, 0x2000).is_none());
        assert!(cache.lookup(1, 0x3000).is_some());
        assert_eq!(cache.hits(), 2);
        assert_eq!(cache.misses(), 2);
    }

    #[test]
    fn walk_cache_asid_isolation_and_flush() {
        let mut cache = WalkCache12::new(8, 4096);
        cache.insert(1, 0x1000, entry(10));
        cache.insert(2, 0x1000, entry(20));
        assert_eq!(cache.lookup(2, 0x1000).unwrap().frame, 20);
        assert_eq!(cache.invalidate_asid(1), 1);
        assert!(cache.lookup(1, 0x1000).is_none());
        assert!(cache.lookup(2, 0x1000).is_some());
    }

    #[test]
    fn walk_cache_range_shootdown() {
        let mut cache = WalkCache12::new(8, 4096);
        for i in 0..4u64 {
            cache.insert(1, 0x1000 * (i + 1), entry(i));
        }
        // Shoot down [0x2000, 0x4000): pages 2,3.
        assert_eq!(cache.invalidate_range(1, 0x2000, 0x4000), 2);
        assert!(cache.lookup(1, 0x1000).is_some());
        assert!(cache.lookup(1, 0x4000).is_some());
        assert_eq!(cache.invalidate_range(1, 0x4000, 0x4000), 0);
    }

    #[test]
    fn dirty_tracking_basic_flow() {
        let mut tracker = DirtyTracker12::new();
        assert!(tracker.mark_dirty(1, 5));
        assert!(!tracker.mark_dirty(1, 5));
        assert!(tracker.mark_dirty(1, 6));
        assert!(tracker.mark_dirty(2, 5));
        assert_eq!(tracker.dirty_count(1), 2);
        assert_eq!(tracker.total_dirty(), 3);
        let batch = tracker.begin_clean();
        assert_eq!(batch.len(), 3);
        let cleaned = tracker.finish_clean(&batch);
        assert_eq!(cleaned, 3);
        assert_eq!(tracker.total_dirty(), 0);
        assert_eq!(tracker.total_cleaned(), 3);
    }

    #[test]
    fn dirty_redirtied_during_writeback_stays_dirty() {
        let mut tracker = DirtyTracker12::new();
        tracker.mark_dirty(1, 5);
        tracker.mark_dirty(1, 6);
        let batch = tracker.begin_clean();
        // Page 5 is written again while its
        // writeback is in flight.
        assert!(tracker.mark_dirty(1, 5));
        let cleaned = tracker.finish_clean(&batch);
        assert_eq!(cleaned, 1);
        assert!(tracker.is_dirty(1, 5));
        assert!(!tracker.is_dirty(1, 6));
        // The next batch picks page 5 up.
        let batch2 = tracker.begin_clean();
        assert_eq!(batch2, vec![(1, 5)]);
        assert_eq!(tracker.finish_clean(&batch2), 1);
        assert_eq!(tracker.total_dirty(), 0);
    }

    #[test]
    fn dirty_drop_mapping() {
        let mut tracker = DirtyTracker12::new();
        tracker.mark_dirty(1, 1);
        tracker.mark_dirty(2, 1);
        assert_eq!(tracker.drop_mapping(1), 1);
        assert_eq!(tracker.total_dirty(), 1);
        assert_eq!(tracker.drop_mapping(99), 0);
    }

    #[test]
    fn fault_budget_throttles_storm() {
        let mut budget = FaultBudget12::new(3, 1_000);
        assert_eq!(
            budget.fault(FaultKind12::DemandZero, 0),
            FaultVerdict12::Proceed
        );
        budget.fault(FaultKind12::DemandZero, 0);
        budget.fault(FaultKind12::CopyOnWrite, 0);
        // Bucket empty; refill is 1 token/ms.
        match budget.fault(FaultKind12::Guard, 0) {
            FaultVerdict12::Throttle { retry_after_ms } => {
                assert_eq!(retry_after_ms, 1);
            }
            other => panic!("expected throttle, got {other:?}"),
        }
        assert_eq!(budget.throttled(), 1);
        assert_eq!(budget.handled_count(FaultKind12::DemandZero), 2);
        assert_eq!(budget.total_handled(), 3);
    }

    #[test]
    fn fault_budget_refills_over_time() {
        let mut budget = FaultBudget12::new(2, 100);
        budget.fault(FaultKind12::SwapIn, 0);
        budget.fault(FaultKind12::SwapIn, 0);
        // 100/s = 0.1/ms; after 10ms one token.
        match budget.fault(FaultKind12::SwapIn, 5) {
            FaultVerdict12::Throttle { retry_after_ms } => {
                assert_eq!(retry_after_ms, 5);
            }
            other => panic!("expected throttle, got {other:?}"),
        }
        assert_eq!(
            budget.fault(FaultKind12::SwapIn, 10),
            FaultVerdict12::Proceed
        );
        // Long idle refills only to capacity.
        assert_eq!(budget.available_tokens(100_000), 2.0);
        assert!(budget.kinds_seen().contains(&FaultKind12::SwapIn));
    }

    #[test]
    fn fault_budget_zero_refill_throttles_forever() {
        let mut budget = FaultBudget12::new(1, 0);
        assert_eq!(
            budget.fault(FaultKind12::Protection, 0),
            FaultVerdict12::Proceed
        );
        match budget.fault(FaultKind12::Protection, 10_000) {
            FaultVerdict12::Throttle { retry_after_ms } => {
                assert_eq!(retry_after_ms, u64::MAX);
            }
            other => panic!("expected throttle, got {other:?}"),
        }
    }
}
