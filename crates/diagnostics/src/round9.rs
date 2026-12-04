//! Diagnostics round 9 (Milestone 100): signpost
//! interval aggregation (os_signpost begin/end pairing
//! by name and category, per-interval duration
//! statistics with percentile buckets, unmatched ends
//! and still-open intervals reported rather than
//! silently dropped) and per-container disk accounting
//! (bytes by category, quota checks, reclaimable space
//! from aged caches and temporary files, and largest-
//! container ranking for the storage settings view).

use std::collections::BTreeMap;



fn signpost_err(message: impl Into<String>) -> String {
    message.into()
}

// ---------------------------------------------------------------------
// Signpost interval aggregation
// ---------------------------------------------------------------------

/// Statistics for one signpost name.
#[derive(Debug, Clone)]
pub struct IntervalStats9 {
    pub name: String,
    pub category: String,
    pub count: usize,
    pub total_ms: i64,
    pub min_ms: i64,
    pub max_ms: i64,
    durations: Vec<i64>,
}

impl IntervalStats9 {
    pub fn mean_ms9(&self) -> f64 {
        if self.count == 0 {
            return 0.0;
        }
        self.total_ms as f64 / self.count as f64
    }

    /// Nearest-rank percentile of the recorded
    /// durations.
    pub fn percentile9(&self, percentile: u32) -> Option<i64> {
        if self.durations.is_empty() {
            return None;
        }
        let mut sorted = self.durations.clone();
        sorted.sort_unstable();
        let rank = ((percentile.clamp(1, 100) as usize) * sorted.len()).div_ceil(100);
        Some(sorted[rank.saturating_sub(1).min(sorted.len() - 1)])
    }

    /// Histogram buckets: under 1ms, 1-10, 10-100,
    /// 100-1000, over 1000ms.
    pub fn buckets9(&self) -> [usize; 5] {
        let mut buckets = [0usize; 5];
        for duration in &self.durations {
            let index = match duration {
                d if *d < 1 => 0,
                d if *d < 10 => 1,
                d if *d < 100 => 2,
                d if *d < 1000 => 3,
                _ => 4,
            };
            buckets[index] += 1;
        }
        buckets
    }
}

/// Aggregates signpost intervals from begin/end pairs.
#[derive(Debug, Default)]
pub struct SignpostAggregator9 {
    open: BTreeMap<(String, String, u64), i64>, // (name, category, id) -> begin time
    stats: BTreeMap<(String, String), IntervalStats9>,
    events: BTreeMap<(String, String), u64>,
    unmatched_ends: u64,
    negative_durations: u64,
}

impl SignpostAggregator9 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Open an interval. Reusing an id that is still
    /// open under the same name and category is an
    /// error (os_signpost ids must be unique while
    /// open).
    pub fn begin9(
        &mut self,
        name: &str,
        category: &str,
        id: u64,
        now_ms: i64,
    ) -> Result<(), String> {
        let key = (name.to_string(), category.to_string(), id);
        if self.open.contains_key(&key) {
            return Err(signpost_err(format!(
                "signpost {name}/{id} is already open"
            )));
        }
        self.open.insert(key, now_ms);
        Ok(())
    }

    /// Close an interval and record its duration.
    pub fn end9(
        &mut self,
        name: &str,
        category: &str,
        id: u64,
        now_ms: i64,
    ) -> Result<i64, String> {
        let key = (name.to_string(), category.to_string(), id);
        let begin = match self.open.remove(&key) {
            Some(begin) => begin,
            None => {
                self.unmatched_ends += 1;
                return Err(signpost_err(format!(
                    "signpost end for {name}/{id} with no matching begin"
                )));
            }
        };
        let duration = now_ms - begin;
        if duration < 0 {
            self.negative_durations += 1;
            return Err(signpost_err(format!(
                "signpost {name}/{id} ends before it begins"
            )));
        }
        let stats = self
            .stats
            .entry((name.to_string(), category.to_string()))
            .or_insert_with(|| IntervalStats9 {
                name: name.to_string(),
                category: category.to_string(),
                count: 0,
                total_ms: 0,
                min_ms: i64::MAX,
                max_ms: 0,
                durations: Vec::new(),
            });
        stats.count += 1;
        stats.total_ms += duration;
        stats.min_ms = stats.min_ms.min(duration);
        stats.max_ms = stats.max_ms.max(duration);
        stats.durations.push(duration);
        Ok(duration)
    }

    /// Record a point event (a signpost with no
    /// interval).
    pub fn event9(&mut self, name: &str, category: &str) {
        *self
            .events
            .entry((name.to_string(), category.to_string()))
            .or_insert(0) += 1;
    }

    pub fn stats9(&self, name: &str, category: &str) -> Option<&IntervalStats9> {
        self.stats.get(&(name.to_string(), category.to_string()))
    }

    pub fn event_count9(&self, name: &str, category: &str) -> u64 {
        self.events
            .get(&(name.to_string(), category.to_string()))
            .copied()
            .unwrap_or(0)
    }

    /// Intervals still open at `now_ms`, oldest first,
    /// with their ages. Long-open intervals are the
    /// hang suspects.
    pub fn open_intervals9(&self, now_ms: i64) -> Vec<(String, u64, i64)> {
        let mut open: Vec<(String, u64, i64)> = self
            .open
            .iter()
            .map(|((name, _, id), begin)| (name.clone(), *id, now_ms - begin))
            .collect();
        open.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
        open
    }

    /// Total time across every interval in a category.
    pub fn category_total9(&self, category: &str) -> i64 {
        self.stats
            .iter()
            .filter(|((_, c), _)| c == category)
            .map(|(_, s)| s.total_ms)
            .sum()
    }

    /// The slowest interval name by p90 duration.
    pub fn slowest_by_p90_9(&self) -> Option<(&IntervalStats9, i64)> {
        self.stats
            .values()
            .filter_map(|s| s.percentile9(90).map(|p| (s, p)))
            .max_by_key(|(_, p)| *p)
    }

    pub fn unmatched_ends9(&self) -> u64 {
        self.unmatched_ends
    }

    pub fn negative_durations9(&self) -> u64 {
        self.negative_durations
    }
}

// ---------------------------------------------------------------------
// Per-container disk accounting
// ---------------------------------------------------------------------

/// A file category inside an app container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileCategory9 {
    Documents,
    Library,
    Caches,
    Temporary,
    Logs,
    Other,
}

impl FileCategory9 {
    /// Whether the system may purge this category
    /// under storage pressure.
    pub fn purgeable9(self) -> bool {
        matches!(self, FileCategory9::Caches | FileCategory9::Temporary)
    }
}

/// One file in a container.
#[derive(Debug, Clone)]
pub struct ContainerFile9 {
    pub path: String,
    pub bytes: u64,
    pub category: FileCategory9,
    pub modified_at: i64,
    pub backed_up: bool,
}

/// Disk accounting for one app container.
#[derive(Debug)]
pub struct ContainerAccounting9 {
    pub container_id: String,
    files: Vec<ContainerFile9>,
    quota_bytes: Option<u64>,
}

impl ContainerAccounting9 {
    pub fn new(container_id: &str, quota_bytes: Option<u64>) -> Self {
        Self {
            container_id: container_id.to_string(),
            files: Vec::new(),
            quota_bytes,
        }
    }

    pub fn add_file9(&mut self, file: ContainerFile9) {
        self.files.push(file);
    }

    pub fn total_bytes9(&self) -> u64 {
        self.files.iter().map(|f| f.bytes).sum()
    }

    pub fn bytes_by_category9(&self) -> BTreeMap<FileCategory9, u64> {
        let mut totals: BTreeMap<FileCategory9, u64> = BTreeMap::new();
        for file in &self.files {
            *totals.entry(file.category).or_insert(0) += file.bytes;
        }
        totals
    }

    /// Bytes included in a backup: backed-up files
    /// outside purgeable categories.
    pub fn backup_bytes9(&self) -> u64 {
        self.files
            .iter()
            .filter(|f| f.backed_up && !f.category.purgeable9())
            .map(|f| f.bytes)
            .sum()
    }

    /// Reclaimable bytes: purgeable files older than
    /// `age_secs`, plus all temporary files regardless
    /// of age.
    pub fn reclaimable9(&self, now: i64, age_secs: i64) -> u64 {
        self.files
            .iter()
            .filter(|f| {
                f.category == FileCategory9::Temporary
                    || (f.category.purgeable9() && now - f.modified_at >= age_secs)
            })
            .map(|f| f.bytes)
            .sum()
    }

    /// Remove reclaimable files; returns bytes freed.
    pub fn purge9(&mut self, now: i64, age_secs: i64) -> u64 {
        let freed = self.reclaimable9(now, age_secs);
        self.files.retain(|f| {
            !(f.category == FileCategory9::Temporary
                || (f.category.purgeable9() && now - f.modified_at >= age_secs))
        });
        freed
    }

    pub fn over_quota9(&self) -> bool {
        match self.quota_bytes {
            Some(quota) => self.total_bytes9() > quota,
            None => false,
        }
    }

    /// Bytes over quota (0 when inside it).
    pub fn quota_excess9(&self) -> u64 {
        match self.quota_bytes {
            Some(quota) => self.total_bytes9().saturating_sub(quota),
            None => 0,
        }
    }

    pub fn largest_files9(&self, limit: usize) -> Vec<&ContainerFile9> {
        let mut files: Vec<&ContainerFile9> = self.files.iter().collect();
        files.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.path.cmp(&b.path)));
        files.truncate(limit);
        files
    }
}

/// Rank containers by total size, largest first.
pub fn rank_containers9(containers: &[ContainerAccounting9]) -> Vec<(&str, u64)> {
    let mut ranked: Vec<(&str, u64)> = containers
        .iter()
        .map(|c| (c.container_id.as_str(), c.total_bytes9()))
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    ranked
}

/// Total reclaimable bytes across containers.
pub fn total_reclaimable9(containers: &[ContainerAccounting9], now: i64, age_secs: i64) -> u64 {
    containers.iter().map(|c| c.reclaimable9(now, age_secs)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signpost_interval_stats() {
        let mut agg = SignpostAggregator9::new();
        for (id, duration) in [(1u64, 5i64), (2, 15), (3, 25), (4, 200), (5, 2000)] {
            agg.begin9("load", "network", id, 1000).unwrap();
            assert_eq!(agg.end9("load", "network", id, 1000 + duration).unwrap(), duration);
        }
        let stats = agg.stats9("load", "network").unwrap();
        assert_eq!(stats.count, 5);
        assert_eq!(stats.total_ms, 2245);
        assert_eq!(stats.min_ms, 5);
        assert_eq!(stats.max_ms, 2000);
        assert_eq!(stats.mean_ms9(), 449.0);
        assert_eq!(stats.percentile9(50), Some(25));
        assert_eq!(stats.percentile9(90), Some(2000));
        assert_eq!(stats.buckets9(), [0, 1, 2, 1, 1]);
        assert_eq!(agg.category_total9("network"), 2245);
        assert_eq!(agg.slowest_by_p90_9().unwrap().1, 2000);
    }

    #[test]
    fn signpost_pairing_errors() {
        let mut agg = SignpostAggregator9::new();
        assert!(agg.end9("x", "c", 1, 10).is_err());
        assert_eq!(agg.unmatched_ends9(), 1);
        agg.begin9("x", "c", 1, 100).unwrap();
        assert!(agg.begin9("x", "c", 1, 110).is_err()); // id reuse while open
        assert!(agg.end9("x", "c", 1, 50).is_err()); // ends before begin
        assert_eq!(agg.negative_durations9(), 1);
        // The failed end consumed the interval.
        assert!(agg.open_intervals9(200).is_empty());
    }

    #[test]
    fn open_intervals_report_ages() {
        let mut agg = SignpostAggregator9::new();
        agg.begin9("slow", "ui", 1, 0).unwrap();
        agg.begin9("fast", "ui", 2, 900).unwrap();
        agg.event9("tap", "ui");
        agg.event9("tap", "ui");
        let open = agg.open_intervals9(1000);
        assert_eq!(open.len(), 2);
        assert_eq!(open[0], ("slow".to_string(), 1, 1000));
        assert_eq!(agg.event_count9("tap", "ui"), 2);
    }

    fn container() -> ContainerAccounting9 {
        let mut accounting = ContainerAccounting9::new("com.example.app", Some(10_000));
        let file = |path: &str, bytes: u64, category: FileCategory9, modified_at: i64, backed_up: bool| {
            ContainerFile9 {
                path: path.to_string(),
                bytes,
                category,
                modified_at,
                backed_up,
            }
        };
        accounting.add_file9(file("Documents/a.db", 4000, FileCategory9::Documents, 0, true));
        accounting.add_file9(file("Library/prefs.plist", 500, FileCategory9::Library, 0, true));
        accounting.add_file9(file("Caches/img1", 3000, FileCategory9::Caches, 0, false));
        accounting.add_file9(file("Caches/img2", 2000, FileCategory9::Caches, 950, false));
        accounting.add_file9(file("tmp/scratch", 1000, FileCategory9::Temporary, 990, false));
        accounting
    }

    #[test]
    fn container_accounting() {
        let accounting = container();
        assert_eq!(accounting.total_bytes9(), 10_500);
        assert!(accounting.over_quota9());
        assert_eq!(accounting.quota_excess9(), 500);
        assert_eq!(accounting.backup_bytes9(), 4500);
        let by_category = accounting.bytes_by_category9();
        assert_eq!(by_category[&FileCategory9::Caches], 5000);
        assert_eq!(by_category[&FileCategory9::Documents], 4000);
        // At t=1000 with a 100s age: img1 (aged cache)
        // plus the temp file are reclaimable; img2 is
        // too fresh.
        assert_eq!(accounting.reclaimable9(1000, 100), 4000);
        assert_eq!(accounting.largest_files9(1)[0].path, "Documents/a.db");
    }

    #[test]
    fn purge_frees_reclaimable() {
        let mut accounting = container();
        assert_eq!(accounting.purge9(1000, 100), 4000);
        assert_eq!(accounting.total_bytes9(), 6500);
        assert!(!accounting.over_quota9());
    }

    #[test]
    fn container_ranking() {
        let small = ContainerAccounting9::new("com.example.small", None);
        let big = container();
        let containers = [small, big];
        let ranked = rank_containers9(&containers);
        assert_eq!(ranked[0], ("com.example.app", 10_500));
        assert_eq!(ranked[1].1, 0);
        let containers = vec![container()];
        assert_eq!(total_reclaimable9(&containers, 1000, 100), 4000);
    }
}
