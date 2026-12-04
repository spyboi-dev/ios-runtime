//! Guest-memory round 10 (Milestone 104):
//! `PressureLevels10`, memory-pressure level
//! transitions with hysteresis (separate enter and
//! exit thresholds keep the level from flapping, a
//! minimum dwell time spaces transitions, and repeated
//! same-level notifications are suppressed);
//! `Writeback10`, dirty-page writeback scheduling
//! (writeback starts above a high dirty watermark and
//! stops at a low one, a per-interval byte budget
//! paces cleaning, sync-needed mappings go first, and
//! pages re-dirtied mid-writeback stay dirty through
//! generation checks); and `coalesce_regions10`,
//! region coalescing with protection checks (adjacent
//! regions merge only with matching protection and
//! backing and contiguous offsets, guard regions
//! never merge, and lookups resolve identically
//! before and after).

use std::collections::BTreeMap;

// ---------------------------------------------------------------------
// Pressure levels with hysteresis
// ---------------------------------------------------------------------

/// Memory pressure levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PressureLevel10 {
    Normal,
    Warning,
    Critical,
}

/// One recorded level transition.
#[derive(Debug, Clone, PartialEq)]
pub struct PressureTransition10 {
    pub from: PressureLevel10,
    pub to: PressureLevel10,
    pub at: i64,
    pub free_ratio: f64,
}

/// Pressure levels from the free-page ratio with
/// hysteresis: entering Warning needs the ratio under
/// `warn_enter`, leaving it needs the ratio above the
/// higher `warn_exit`; the same for Critical. A
/// transition also waits out `min_dwell` since the
/// previous one, so a ratio oscillating around a
/// threshold cannot flap the level.
#[derive(Debug)]
pub struct PressureLevels10 {
    warn_enter: f64,
    warn_exit: f64,
    crit_enter: f64,
    crit_exit: f64,
    min_dwell: i64,
    level: PressureLevel10,
    last_transition: Option<i64>,
    journal: Vec<PressureTransition10>,
    suppressed: u64,
}

impl PressureLevels10 {
    pub fn new10(
        warn_enter: f64,
        warn_exit: f64,
        crit_enter: f64,
        crit_exit: f64,
        min_dwell: i64,
    ) -> Self {
        Self {
            warn_enter,
            warn_exit: warn_exit.max(warn_enter),
            crit_enter,
            crit_exit: crit_exit.max(crit_enter),
            min_dwell: min_dwell.max(0),
            level: PressureLevel10::Normal,
            last_transition: None,
            journal: Vec::new(),
            suppressed: 0,
        }
    }

    pub fn level10(&self) -> PressureLevel10 {
        self.level
    }

    pub fn journal10(&self) -> &[PressureTransition10] {
        &self.journal
    }

    pub fn suppressed10(&self) -> u64 {
        self.suppressed
    }

    fn target10(&self, free_ratio: f64) -> PressureLevel10 {
        match self.level {
            PressureLevel10::Normal => {
                if free_ratio < self.crit_enter {
                    PressureLevel10::Critical
                } else if free_ratio < self.warn_enter {
                    PressureLevel10::Warning
                } else {
                    PressureLevel10::Normal
                }
            }
            PressureLevel10::Warning => {
                if free_ratio < self.crit_enter {
                    PressureLevel10::Critical
                } else if free_ratio > self.warn_exit {
                    PressureLevel10::Normal
                } else {
                    PressureLevel10::Warning
                }
            }
            PressureLevel10::Critical => {
                if free_ratio > self.warn_exit {
                    PressureLevel10::Normal
                } else if free_ratio > self.crit_exit {
                    PressureLevel10::Warning
                } else {
                    PressureLevel10::Critical
                }
            }
        }
    }

    /// Sample the free ratio at `now`. Returns the new
    /// level when a transition fires; a sample that
    /// wants a transition inside the dwell window is
    /// suppressed and counted.
    pub fn sample10(&mut self, free_ratio: f64, now: i64) -> Option<PressureLevel10> {
        let target = self.target10(free_ratio);
        if target == self.level {
            return None;
        }
        if let Some(last) = self.last_transition {
            if now - last < self.min_dwell {
                self.suppressed += 1;
                return None;
            }
        }
        let from = self.level;
        self.level = target;
        self.last_transition = Some(now);
        self.journal.push(PressureTransition10 {
            from,
            to: target,
            at: now,
            free_ratio,
        });
        Some(target)
    }
}

// ---------------------------------------------------------------------
// Dirty-page writeback
// ---------------------------------------------------------------------

/// One dirty page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirtyPage10 {
    pub mapping: u64,
    pub page: u64,
    pub dirtied_at: i64,
    pub generation: u64,
    pub sync_needed: bool,
}

/// Dirty-page writeback scheduling. Writeback is
/// active while the dirty count sits above the low
/// watermark once it has crossed the high one
/// (hysteresis again). Each interval cleans up to
/// `budget_bytes`: sync-needed mappings first, then
/// oldest dirtied. A page re-dirtied while its
/// writeback is in flight keeps a newer generation
/// and stays dirty.
#[derive(Debug)]
pub struct Writeback10 {
    page_size: usize,
    high_watermark: usize,
    low_watermark: usize,
    budget_bytes: usize,
    dirty: BTreeMap<(u64, u64), DirtyPage10>,
    in_flight: BTreeMap<(u64, u64), u64>, // page -> generation at writeback start
    active: bool,
    written: u64,
    redirtied: u64,
}

impl Writeback10 {
    pub fn new10(
        page_size: usize,
        high_watermark: usize,
        low_watermark: usize,
        budget_bytes: usize,
    ) -> Self {
        Self {
            page_size: page_size.max(1),
            high_watermark,
            low_watermark: low_watermark.min(high_watermark),
            budget_bytes,
            dirty: BTreeMap::new(),
            in_flight: BTreeMap::new(),
            active: false,
            written: 0,
            redirtied: 0,
        }
    }

    pub fn dirty_count10(&self) -> usize {
        self.dirty.len()
    }

    pub fn is_active10(&self) -> bool {
        self.active
    }

    pub fn written10(&self) -> u64 {
        self.written
    }

    pub fn redirtied10(&self) -> u64 {
        self.redirtied
    }

    /// Mark a page dirty. Re-dirtying a page with
    /// writeback in flight bumps its generation so
    /// the in-flight write cannot clean it.
    pub fn dirty10(&mut self, mapping: u64, page: u64, now: i64, sync_needed: bool) {
        let key = (mapping, page);
        if let Some(existing) = self.dirty.get_mut(&key) {
            existing.generation += 1;
            existing.dirtied_at = now;
            existing.sync_needed |= sync_needed;
            if self.in_flight.contains_key(&key) {
                self.redirtied += 1;
            }
            return;
        }
        self.dirty.insert(
            key,
            DirtyPage10 {
                mapping,
                page,
                dirtied_at: now,
                generation: 1,
                sync_needed,
            },
        );
        if self.dirty.len() > self.high_watermark {
            self.active = true;
        }
    }

    /// Run one writeback interval: pick pages under
    /// the byte budget (sync-needed first, then oldest
    /// dirtied) and mark them in flight. Returns the
    /// pages started. Inactive writeback (below the
    /// high watermark) starts nothing unless `force`
    /// is set (an explicit sync).
    pub fn begin_interval10(&mut self, force: bool) -> Vec<(u64, u64)> {
        if !self.active && !force {
            return Vec::new();
        }
        let mut candidates: Vec<&DirtyPage10> = self
            .dirty
            .values()
            .filter(|p| !self.in_flight.contains_key(&(p.mapping, p.page)))
            .collect();
        candidates.sort_by(|a, b| {
            b.sync_needed
                .cmp(&a.sync_needed)
                .then(a.dirtied_at.cmp(&b.dirtied_at))
                .then(a.mapping.cmp(&b.mapping))
                .then(a.page.cmp(&b.page))
        });
        let mut started = Vec::new();
        let mut budget = self.budget_bytes;
        for page in candidates {
            if budget < self.page_size {
                break;
            }
            budget -= self.page_size;
            self.in_flight
                .insert((page.mapping, page.page), page.generation);
            started.push((page.mapping, page.page));
        }
        started
    }

    /// Complete writeback for the in-flight pages:
    /// pages whose generation is unchanged become
    /// clean; re-dirtied pages stay dirty. Returns
    /// (cleaned, stayed_dirty). Writeback deactivates
    /// once the dirty count reaches the low watermark.
    pub fn complete_interval10(&mut self) -> (usize, usize) {
        let mut cleaned = 0;
        let mut stayed = 0;
        let in_flight = std::mem::take(&mut self.in_flight);
        for (key, generation) in in_flight {
            match self.dirty.get(&key) {
                Some(page) if page.generation == generation => {
                    self.dirty.remove(&key);
                    cleaned += 1;
                    self.written += 1;
                }
                Some(_) => stayed += 1,
                None => {}
            }
        }
        if self.dirty.len() <= self.low_watermark {
            self.active = false;
        }
        (cleaned, stayed)
    }

    pub fn is_dirty10(&self, mapping: u64, page: u64) -> bool {
        self.dirty.contains_key(&(mapping, page))
    }
}

// ---------------------------------------------------------------------
// Region coalescing
// ---------------------------------------------------------------------

/// Protection bits for a region (read/write/execute).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Protection10(pub u8);

impl Protection10 {
    pub const READ: u8 = 1;
    pub const WRITE: u8 = 2;
    pub const EXEC: u8 = 4;

    pub fn read_write10() -> Self {
        Protection10(Self::READ | Self::WRITE)
    }

    pub fn read_only10() -> Self {
        Protection10(Self::READ)
    }

    pub fn none10() -> Self {
        Protection10(0)
    }
}

/// What backs a region.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backing10 {
    Anonymous,
    File { id: u64, offset: u64 },
    Guard,
}

/// One VM region.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region10 {
    pub start: u64,
    pub len: u64,
    pub protection: Protection10,
    pub backing: Backing10,
}

impl Region10 {
    pub fn new10(start: u64, len: u64, protection: Protection10, backing: Backing10) -> Self {
        Self {
            start,
            len,
            protection,
            backing,
        }
    }

    pub fn end10(&self) -> u64 {
        self.start + self.len
    }

    fn mergeable_with10(&self, next: &Region10) -> bool {
        if self.end10() != next.start || self.protection != next.protection {
            return false;
        }
        match (&self.backing, &next.backing) {
            (Backing10::Anonymous, Backing10::Anonymous) => true,
            (
                Backing10::File { id: a, offset: oa },
                Backing10::File { id: b, offset: ob },
            ) => a == b && *ob == oa + self.len,
            _ => false,
        }
    }
}

/// The result of coalescing a region list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoalesceReport10 {
    pub regions: Vec<Region10>,
    pub merged: usize,
    /// Adjacent pairs kept apart, with the reason.
    pub refused: Vec<String>,
}

/// Coalesce adjacent regions. Input must be sorted
/// and non-overlapping (overlaps are reported and
/// the pair kept apart). Two neighbors merge only
/// when they touch, share protection, and share a
/// backing with contiguous file offsets; guard
/// regions never merge.
pub fn coalesce_regions10(regions: &[Region10]) -> CoalesceReport10 {
    let mut out: Vec<Region10> = Vec::new();
    let mut merged = 0;
    let mut refused = Vec::new();
    for region in regions {
        match out.last_mut() {
            Some(last) if last.mergeable_with10(region) => {
                last.len += region.len;
                merged += 1;
            }
            Some(last) => {
                if last.end10() > region.start {
                    refused.push(format!(
                        "overlap at {:#x}",
                        region.start
                    ));
                } else if last.end10() == region.start {
                    let reason = if matches!(last.backing, Backing10::Guard)
                        || matches!(region.backing, Backing10::Guard)
                    {
                        "guard region"
                    } else if last.protection != region.protection {
                        "protection differs"
                    } else {
                        "backing differs"
                    };
                    refused.push(format!("{reason} at {:#x}", region.start));
                }
                out.push(region.clone());
            }
            None => out.push(region.clone()),
        }
    }
    CoalesceReport10 {
        regions: out,
        merged,
        refused,
    }
}

/// Find the region containing `address` in a sorted
/// region list, with the offset into it.
pub fn lookup_region10(regions: &[Region10], address: u64) -> Option<(&Region10, u64)> {
    regions
        .iter()
        .find(|r| address >= r.start && address < r.end10())
        .map(|r| (r, address - r.start))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels() -> PressureLevels10 {
        // Warn under 20% free, recover above 25%;
        // critical under 5%, recover above 10%.
        PressureLevels10::new10(0.20, 0.25, 0.05, 0.10, 0)
    }

    #[test]
    fn pressure_hysteresis_prevents_flapping() {
        let mut pressure = levels();
        assert_eq!(pressure.sample10(0.50, 0), None);
        assert_eq!(
            pressure.sample10(0.19, 1),
            Some(PressureLevel10::Warning)
        );
        // Oscillating inside the hysteresis band holds
        // Warning.
        assert_eq!(pressure.sample10(0.21, 2), None);
        assert_eq!(pressure.sample10(0.19, 3), None);
        assert_eq!(pressure.sample10(0.24, 4), None);
        assert_eq!(pressure.level10(), PressureLevel10::Warning);
        assert_eq!(
            pressure.sample10(0.26, 5),
            Some(PressureLevel10::Normal)
        );
        assert_eq!(pressure.journal10().len(), 2);
    }

    #[test]
    fn pressure_critical_steps_down_through_warning() {
        let mut pressure = levels();
        assert_eq!(
            pressure.sample10(0.04, 0),
            Some(PressureLevel10::Critical)
        );
        // Above crit_exit but under warn_exit: Warning.
        assert_eq!(
            pressure.sample10(0.15, 1),
            Some(PressureLevel10::Warning)
        );
        // A jump straight past warn_exit goes Normal.
        pressure.sample10(0.04, 2);
        assert_eq!(
            pressure.sample10(0.30, 3),
            Some(PressureLevel10::Normal)
        );
        let journal = pressure.journal10();
        assert_eq!(journal.len(), 4);
        assert_eq!(journal[0].from, PressureLevel10::Normal);
        assert_eq!(journal[0].to, PressureLevel10::Critical);
    }

    #[test]
    fn pressure_min_dwell_suppresses() {
        let mut pressure = PressureLevels10::new10(0.20, 0.25, 0.05, 0.10, 100);
        assert_eq!(
            pressure.sample10(0.10, 0),
            Some(PressureLevel10::Warning)
        );
        // Recovery inside the dwell window is
        // suppressed and counted.
        assert_eq!(pressure.sample10(0.50, 50), None);
        assert_eq!(pressure.suppressed10(), 1);
        assert_eq!(pressure.level10(), PressureLevel10::Warning);
        assert_eq!(
            pressure.sample10(0.50, 100),
            Some(PressureLevel10::Normal)
        );
    }

    #[test]
    fn writeback_watermarks_and_budget() {
        // Page 4096, budget two pages per interval.
        let mut wb = Writeback10::new10(4096, 3, 1, 8192);
        wb.dirty10(1, 0, 0, false);
        wb.dirty10(1, 1, 1, false);
        // Below the high watermark: inactive.
        assert!(!wb.is_active10());
        assert!(wb.begin_interval10(false).is_empty());
        wb.dirty10(1, 2, 2, false);
        wb.dirty10(1, 3, 3, false);
        assert!(wb.is_active10());
        let started = wb.begin_interval10(false);
        assert_eq!(started, vec![(1, 0), (1, 1)]);
        let (cleaned, stayed) = wb.complete_interval10();
        assert_eq!((cleaned, stayed), (2, 0));
        // Two dirty remain, above the low watermark:
        // still active.
        assert!(wb.is_active10());
        let started = wb.begin_interval10(false);
        assert_eq!(started.len(), 2);
        wb.complete_interval10();
        assert_eq!(wb.dirty_count10(), 0);
        assert!(!wb.is_active10());
        assert_eq!(wb.written10(), 4);
    }

    #[test]
    fn writeback_sync_priority_and_redirty() {
        let mut wb = Writeback10::new10(4096, 0, 0, 4096);
        wb.dirty10(1, 0, 0, false);
        wb.dirty10(2, 0, 5, true);
        assert!(wb.is_active10());
        // The sync-needed page goes first despite being
        // dirtied later.
        let started = wb.begin_interval10(false);
        assert_eq!(started, vec![(2, 0)]);
        // Re-dirty it mid-writeback: it stays dirty.
        wb.dirty10(2, 0, 6, true);
        assert_eq!(wb.redirtied10(), 1);
        let (cleaned, stayed) = wb.complete_interval10();
        assert_eq!((cleaned, stayed), (0, 1));
        assert!(wb.is_dirty10(2, 0));
        // Next interval writes it clean.
        wb.begin_interval10(false);
        let (cleaned, _) = wb.complete_interval10();
        assert_eq!(cleaned, 1);
        assert!(!wb.is_dirty10(2, 0));
    }

    #[test]
    fn writeback_force_below_watermark() {
        let mut wb = Writeback10::new10(4096, 100, 0, 4096);
        wb.dirty10(1, 0, 0, false);
        assert!(!wb.is_active10());
        assert!(wb.begin_interval10(false).is_empty());
        assert_eq!(wb.begin_interval10(true), vec![(1, 0)]);
        let (cleaned, _) = wb.complete_interval10();
        assert_eq!(cleaned, 1);
    }

    fn region(start: u64, len: u64, prot: Protection10, backing: Backing10) -> Region10 {
        Region10::new10(start, len, prot, backing)
    }

    #[test]
    fn coalesce_merges_matching_neighbors() {
        let regions = vec![
            region(0x1000, 0x1000, Protection10::read_write10(), Backing10::Anonymous),
            region(0x2000, 0x1000, Protection10::read_write10(), Backing10::Anonymous),
            region(0x3000, 0x2000, Protection10::read_write10(), Backing10::Anonymous),
        ];
        let report = coalesce_regions10(&regions);
        assert_eq!(report.merged, 2);
        assert_eq!(report.regions.len(), 1);
        assert_eq!(report.regions[0].len, 0x4000);
        assert!(report.refused.is_empty());
        // Lookup resolves identically after coalescing.
        let (found, offset) = lookup_region10(&report.regions, 0x2500).unwrap();
        assert_eq!(found.start, 0x1000);
        assert_eq!(offset, 0x1500);
        assert!(lookup_region10(&report.regions, 0x9000).is_none());
    }

    #[test]
    fn coalesce_refusals() {
        let regions = vec![
            region(0x1000, 0x1000, Protection10::read_write10(), Backing10::Anonymous),
            region(0x2000, 0x1000, Protection10::read_only10(), Backing10::Anonymous),
            region(0x3000, 0x1000, Protection10::none10(), Backing10::Guard),
            region(0x4000, 0x1000, Protection10::read_write10(), Backing10::Anonymous),
            region(0x6000, 0x1000, Protection10::read_write10(), Backing10::Anonymous),
        ];
        let report = coalesce_regions10(&regions);
        assert_eq!(report.merged, 0);
        assert_eq!(report.regions.len(), 5);
        assert_eq!(report.refused.len(), 3);
        assert!(report.refused[0].contains("protection differs"));
        assert!(report.refused[1].contains("guard region"));
        // The gap at 0x5000 is not a refusal.
    }

    #[test]
    fn coalesce_file_offsets_must_be_contiguous() {
        let regions = vec![
            region(
                0x1000,
                0x1000,
                Protection10::read_only10(),
                Backing10::File { id: 7, offset: 0 },
            ),
            region(
                0x2000,
                0x1000,
                Protection10::read_only10(),
                Backing10::File { id: 7, offset: 0x1000 },
            ),
            region(
                0x3000,
                0x1000,
                Protection10::read_only10(),
                Backing10::File { id: 7, offset: 0x4000 },
            ),
            region(
                0x4000,
                0x1000,
                Protection10::read_only10(),
                Backing10::File { id: 8, offset: 0x5000 },
            ),
        ];
        let report = coalesce_regions10(&regions);
        assert_eq!(report.merged, 1);
        assert_eq!(report.regions.len(), 3);
        assert_eq!(report.regions[0].len, 0x2000);
        assert_eq!(report.refused.len(), 2);
        assert!(report.refused.iter().all(|r| r.contains("backing differs")));
    }
}
