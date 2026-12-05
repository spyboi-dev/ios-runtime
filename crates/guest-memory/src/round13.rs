//! Guest-memory round 13 (Milestone 116):
//! `TlbBatch13`, TLB invalidation batching
//! (invalidations accumulate and coalesce by
//! ASID and page range, flush thresholds by
//! count, a full flush chosen when ranged
//! entries would cost more, generation stamps
//! so a page is never reused before its
//! invalidation flushed); and
//! `PressureResponder13`, staged memory
//! pressure response (escalating levels trigger
//! cache drops, volatile purges, then
//! background guest termination, each stage
//! reporting reclaimed bytes, de-escalation
//! only after headroom recovers past a
//! hysteresis margin).

use std::collections::HashMap;

// ---------------------------------------------------------------------
// TLB invalidation batching
// ---------------------------------------------------------------------

/// One pending invalidation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TlbEntry13 {
    pub asid: u32,
    /// First page (page number, not address).
    pub first_page: u64,
    pub page_count: u64,
    /// Generation at queue time.
    pub generation: u64,
}

/// What a flush did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlushReport13 {
    /// Ranged entries issued.
    pub ranged_entries: usize,
    /// ASIDs fully flushed instead.
    pub full_flush_asids: Vec<u32>,
    /// Pages covered by ranged entries.
    pub pages_covered: u64,
    /// The generation now safe to reuse.
    pub safe_generation: u64,
}

/// Batches TLB invalidations. Entries for the
/// same ASID coalesce when their ranges touch
/// or overlap. A flush issues ranged entries,
/// except an ASID whose pending entries cover
/// more than `full_flush_threshold` pages gets
/// one full flush (cheaper than many ranged
/// invalidations). The batch flushes itself
/// when `max_pending` entries accumulate.
/// Every entry carries the generation current
/// at queue time; `is_safe_to_reuse` reports
/// whether a generation's invalidations have
/// all flushed, which is the ordering guarantee
/// page reuse depends on.
#[derive(Debug, Clone)]
pub struct TlbBatch13 {
    pending: Vec<TlbEntry13>,
    generation: u64,
    flushed_generation: u64,
    max_pending: usize,
    full_flush_threshold_pages: u64,
    total_flushes: u64,
}

impl TlbBatch13 {
    pub fn new(max_pending: usize, full_flush_threshold_pages: u64) -> Self {
        Self {
            pending: Vec::new(),
            generation: 0,
            flushed_generation: 0,
            max_pending: max_pending.max(1),
            full_flush_threshold_pages,
            total_flushes: 0,
        }
    }

    /// Advance the generation (call when a batch
    /// of unmaps begins).
    pub fn next_generation(&mut self) -> u64 {
        self.generation += 1;
        self.generation
    }

    /// Queue an invalidation. Returns a flush
    /// report when the batch filled and flushed
    /// itself.
    pub fn invalidate(&mut self, asid: u32, first_page: u64, page_count: u64) -> Option<FlushReport13> {
        if page_count == 0 {
            return None;
        }
        // Coalesce with a touching entry of the
        // same ASID and generation.
        let end = first_page + page_count;
        let mut merged = false;
        for entry in self.pending.iter_mut() {
            if entry.asid == asid && entry.generation == self.generation {
                let entry_end = entry.first_page + entry.page_count;
                if first_page <= entry_end && entry.first_page <= end {
                    let new_first = entry.first_page.min(first_page);
                    let new_end = entry_end.max(end);
                    entry.first_page = new_first;
                    entry.page_count = new_end - new_first;
                    merged = true;
                    break;
                }
            }
        }
        if !merged {
            self.pending.push(TlbEntry13 {
                asid,
                first_page,
                page_count,
                generation: self.generation,
            });
        }
        if self.pending.len() >= self.max_pending {
            return Some(self.flush());
        }
        None
    }

    /// Flush all pending invalidations.
    pub fn flush(&mut self) -> FlushReport13 {
        self.total_flushes += 1;
        // Pages per ASID decide full flushes.
        let mut per_asid: HashMap<u32, u64> = HashMap::new();
        for entry in &self.pending {
            *per_asid.entry(entry.asid).or_insert(0) += entry.page_count;
        }
        let mut full: Vec<u32> = per_asid
            .iter()
            .filter(|(_, pages)| **pages > self.full_flush_threshold_pages)
            .map(|(asid, _)| *asid)
            .collect();
        full.sort_unstable();
        let full_set: std::collections::HashSet<u32> = full.iter().copied().collect();
        let mut ranged = 0usize;
        let mut pages = 0u64;
        for entry in &self.pending {
            if !full_set.contains(&entry.asid) {
                ranged += 1;
                pages += entry.page_count;
            }
        }
        self.pending.clear();
        self.flushed_generation = self.generation;
        FlushReport13 {
            ranged_entries: ranged,
            full_flush_asids: full,
            pages_covered: pages,
            safe_generation: self.flushed_generation,
        }
    }

    /// Whether pages unmapped in `generation`
    /// may be reused: their invalidations have
    /// flushed.
    pub fn is_safe_to_reuse(&self, generation: u64) -> bool {
        generation <= self.flushed_generation
            && !self.pending.iter().any(|e| e.generation <= generation)
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn pending_pages(&self) -> u64 {
        self.pending.iter().map(|e| e.page_count).sum()
    }

    pub fn total_flushes(&self) -> u64 {
        self.total_flushes
    }
}

// ---------------------------------------------------------------------
// Staged memory pressure response
// ---------------------------------------------------------------------

/// Pressure levels, escalating.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PressureLevel13 {
    Normal,
    Warning,
    Critical,
    Emergency,
}

/// Actions a stage performs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PressureAction13 {
    DropCaches,
    PurgeVolatile,
    TerminateBackgroundGuests,
}

/// What one response step did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PressureStep13 {
    pub level: PressureLevel13,
    pub actions: Vec<PressureAction13>,
    pub reclaimed_bytes: u64,
    /// Free bytes after the step.
    pub free_after: u64,
}

/// Staged pressure response over a byte budget.
/// `observe(free_bytes)` classifies pressure
/// from free headroom: below `warning_free`
/// is Warning, below `critical_free` Critical,
/// below `emergency_free` Emergency. Escalation
/// runs the new level's actions (Warning drops
/// caches, Critical also purges volatile
/// regions, Emergency also terminates
/// background guests), each reclaiming from
/// caller-supplied pools. The level only
/// de-escalates once free bytes recover past
/// the threshold plus `hysteresis_bytes`, so
/// the level does not flap around a boundary.
#[derive(Debug, Clone)]
pub struct PressureResponder13 {
    warning_free: u64,
    critical_free: u64,
    emergency_free: u64,
    hysteresis_bytes: u64,
    level: PressureLevel13,
    cache_bytes: u64,
    volatile_bytes: u64,
    background_guest_bytes: u64,
    total_reclaimed: u64,
}

impl PressureResponder13 {
    pub fn new(
        warning_free: u64,
        critical_free: u64,
        emergency_free: u64,
        hysteresis_bytes: u64,
    ) -> Self {
        Self {
            warning_free,
            critical_free,
            emergency_free,
            hysteresis_bytes,
            level: PressureLevel13::Normal,
            cache_bytes: 0,
            volatile_bytes: 0,
            background_guest_bytes: 0,
            total_reclaimed: 0,
        }
    }

    /// Register reclaimable pools.
    pub fn set_pools(&mut self, cache_bytes: u64, volatile_bytes: u64, background_guest_bytes: u64) {
        self.cache_bytes = cache_bytes;
        self.volatile_bytes = volatile_bytes;
        self.background_guest_bytes = background_guest_bytes;
    }

    fn classify(&self, free_bytes: u64) -> PressureLevel13 {
        if free_bytes < self.emergency_free {
            PressureLevel13::Emergency
        } else if free_bytes < self.critical_free {
            PressureLevel13::Critical
        } else if free_bytes < self.warning_free {
            PressureLevel13::Warning
        } else {
            PressureLevel13::Normal
        }
    }

    fn threshold_for(&self, level: PressureLevel13) -> u64 {
        match level {
            PressureLevel13::Normal => self.warning_free,
            PressureLevel13::Warning => self.warning_free,
            PressureLevel13::Critical => self.critical_free,
            PressureLevel13::Emergency => self.emergency_free,
        }
    }

    /// Observe current free bytes and respond.
    /// Escalation runs actions immediately;
    /// de-escalation requires headroom past the
    /// current level's threshold plus
    /// hysteresis.
    pub fn observe(&mut self, free_bytes: u64) -> PressureStep13 {
        let raw = self.classify(free_bytes);
        let mut actions = Vec::new();
        let mut reclaimed = 0u64;
        if raw > self.level {
            // Escalate through each level up to
            // the raw level, running its actions.
            let mut next = self.level;
            while next < raw {
                next = match next {
                    PressureLevel13::Normal => PressureLevel13::Warning,
                    PressureLevel13::Warning => PressureLevel13::Critical,
                    PressureLevel13::Critical => PressureLevel13::Emergency,
                    PressureLevel13::Emergency => PressureLevel13::Emergency,
                };
                match next {
                    PressureLevel13::Warning => {
                        actions.push(PressureAction13::DropCaches);
                        reclaimed += self.cache_bytes;
                        self.cache_bytes = 0;
                    }
                    PressureLevel13::Critical => {
                        actions.push(PressureAction13::PurgeVolatile);
                        reclaimed += self.volatile_bytes;
                        self.volatile_bytes = 0;
                    }
                    PressureLevel13::Emergency => {
                        actions.push(PressureAction13::TerminateBackgroundGuests);
                        reclaimed += self.background_guest_bytes;
                        self.background_guest_bytes = 0;
                    }
                    PressureLevel13::Normal => {}
                }
            }
            self.level = raw;
        } else if raw < self.level {
            // De-escalate only with hysteresis
            // headroom above the current level's
            // threshold.
            if free_bytes >= self.threshold_for(self.level) + self.hysteresis_bytes {
                self.level = raw;
            }
        }
        self.total_reclaimed += reclaimed;
        PressureStep13 {
            level: self.level,
            actions,
            reclaimed_bytes: reclaimed,
            free_after: free_bytes + reclaimed,
        }
    }

    pub fn level(&self) -> PressureLevel13 {
        self.level
    }

    pub fn total_reclaimed(&self) -> u64 {
        self.total_reclaimed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tlb_entries_coalesce_when_touching() {
        let mut tlb = TlbBatch13::new(16, 1_000);
        tlb.next_generation();
        assert!(tlb.invalidate(1, 10, 4).is_none());
        assert!(tlb.invalidate(1, 14, 2).is_none()); // touches [10,14)
        assert_eq!(tlb.pending_count(), 1);
        assert_eq!(tlb.pending_pages(), 6);
        // A disjoint range stays separate.
        tlb.invalidate(1, 100, 1);
        assert_eq!(tlb.pending_count(), 2);
        // Another ASID never coalesces.
        tlb.invalidate(2, 10, 4);
        assert_eq!(tlb.pending_count(), 3);
    }

    #[test]
    fn tlb_flush_reports_ranged_entries() {
        let mut tlb = TlbBatch13::new(16, 1_000);
        tlb.next_generation();
        tlb.invalidate(1, 0, 3);
        tlb.invalidate(2, 50, 2);
        let report = tlb.flush();
        assert_eq!(report.ranged_entries, 2);
        assert_eq!(report.pages_covered, 5);
        assert!(report.full_flush_asids.is_empty());
        assert_eq!(tlb.pending_count(), 0);
    }

    #[test]
    fn tlb_full_flush_replaces_many_ranged_entries() {
        let mut tlb = TlbBatch13::new(64, 10);
        tlb.next_generation();
        tlb.invalidate(1, 0, 6);
        tlb.invalidate(1, 100, 6); // ASID 1 totals 12 > 10
        tlb.invalidate(2, 0, 3);
        let report = tlb.flush();
        assert_eq!(report.full_flush_asids, vec![1]);
        assert_eq!(report.ranged_entries, 1);
        assert_eq!(report.pages_covered, 3);
    }

    #[test]
    fn tlb_batch_flushes_itself_at_capacity() {
        let mut tlb = TlbBatch13::new(2, 1_000);
        tlb.next_generation();
        assert!(tlb.invalidate(1, 0, 1).is_none());
        let report = tlb.invalidate(1, 100, 1);
        assert!(report.is_some());
        assert_eq!(tlb.pending_count(), 0);
        assert_eq!(tlb.total_flushes(), 1);
    }

    #[test]
    fn tlb_reuse_waits_for_the_flush() {
        let mut tlb = TlbBatch13::new(16, 1_000);
        let gen = tlb.next_generation();
        tlb.invalidate(1, 0, 4);
        assert!(!tlb.is_safe_to_reuse(gen));
        tlb.flush();
        assert!(tlb.is_safe_to_reuse(gen));
        // A newer generation with pending entries
        // is unsafe again.
        let gen2 = tlb.next_generation();
        tlb.invalidate(1, 200, 1);
        assert!(!tlb.is_safe_to_reuse(gen2));
        assert!(tlb.is_safe_to_reuse(gen));
    }

    fn responder() -> PressureResponder13 {
        let mut r = PressureResponder13::new(1_000, 500, 100, 200);
        r.set_pools(300, 400, 900);
        r
    }

    #[test]
    fn pressure_escalates_through_stages() {
        let mut r = responder();
        let step = r.observe(800);
        assert_eq!(step.level, PressureLevel13::Warning);
        assert_eq!(step.actions, vec![PressureAction13::DropCaches]);
        assert_eq!(step.reclaimed_bytes, 300);
        let step = r.observe(300);
        assert_eq!(step.level, PressureLevel13::Critical);
        assert_eq!(step.actions, vec![PressureAction13::PurgeVolatile]);
        let step = r.observe(50);
        assert_eq!(step.level, PressureLevel13::Emergency);
        assert_eq!(
            step.actions,
            vec![PressureAction13::TerminateBackgroundGuests]
        );
        assert_eq!(r.total_reclaimed(), 1_600);
    }

    #[test]
    fn pressure_jump_runs_every_stage() {
        let mut r = responder();
        let step = r.observe(10);
        assert_eq!(step.level, PressureLevel13::Emergency);
        assert_eq!(
            step.actions,
            vec![
                PressureAction13::DropCaches,
                PressureAction13::PurgeVolatile,
                PressureAction13::TerminateBackgroundGuests
            ]
        );
        assert_eq!(step.free_after, 10 + 1_600);
    }

    #[test]
    fn pressure_deescalation_needs_hysteresis_headroom() {
        let mut r = responder();
        r.observe(300); // Critical
        assert_eq!(r.level(), PressureLevel13::Critical);
        // 600 free is Warning territory but below
        // critical threshold + hysteresis (700):
        // the level holds.
        let step = r.observe(600);
        assert_eq!(step.level, PressureLevel13::Critical);
        assert!(step.actions.is_empty());
        // 750 clears 500 + 200: de-escalate.
        let step = r.observe(750);
        assert_eq!(step.level, PressureLevel13::Warning);
        // Back to Normal needs 1000 + 200.
        let step = r.observe(1_100);
        assert_eq!(step.level, PressureLevel13::Warning);
        let step = r.observe(1_250);
        assert_eq!(step.level, PressureLevel13::Normal);
    }

    #[test]
    fn pressure_stable_observations_do_nothing() {
        let mut r = responder();
        let step = r.observe(5_000);
        assert_eq!(step.level, PressureLevel13::Normal);
        assert!(step.actions.is_empty());
        assert_eq!(step.reclaimed_bytes, 0);
    }
}
