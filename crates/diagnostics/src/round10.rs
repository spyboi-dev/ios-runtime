//! Diagnostics round 10 (Milestone 104):
//! `MetricWindows10`, metric payload aggregation into
//! fixed windows (samples bucket by timestamp into
//! per-window count/sum/min/max/mean and nearest-rank
//! percentiles, late samples past the grace period
//! are dropped and counted, and a watermark finalizes
//! windows); `HangHistogram10`, hang-rate histogram
//! bucketing (hang durations bucketed by severity,
//! hang rate normalized per active hour, and period
//! comparison); and `analyze_overlaps10`, signpost
//! interval overlap analysis (busy time as the union
//! of intervals, overlap time covered by two or more,
//! maximum concurrency, and per-name busy time).

use std::collections::BTreeMap;

// ---------------------------------------------------------------------
// Metric aggregation windows
// ---------------------------------------------------------------------

/// Aggregates for one metric in one window.
#[derive(Debug, Clone)]
pub struct WindowStats10 {
    pub window_start: i64,
    pub count: usize,
    pub sum: f64,
    pub min: f64,
    pub max: f64,
    values: Vec<f64>,
}

impl WindowStats10 {
    pub fn mean10(&self) -> f64 {
        if self.count == 0 {
            0.0
        } else {
            self.sum / self.count as f64
        }
    }

    /// Nearest-rank percentile of the window's values.
    pub fn percentile10(&self, percentile: u32) -> Option<f64> {
        if self.values.is_empty() {
            return None;
        }
        let mut sorted = self.values.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let rank = ((percentile.clamp(1, 100) as usize) * sorted.len()).div_ceil(100);
        Some(sorted[rank.saturating_sub(1).min(sorted.len() - 1)])
    }
}

/// Aggregates metric samples into fixed-width windows
/// (the MetricKit payload shape: one payload per
/// period). A watermark finalizes windows whose end
/// is at or before it; samples arriving for a
/// finalized window are late and dropped, samples
/// inside the grace period still land.
#[derive(Debug)]
pub struct MetricWindows10 {
    window_len: i64,
    grace: i64,
    windows: BTreeMap<(String, i64), WindowStats10>,
    watermark: i64,
    late_dropped: u64,
    accepted: u64,
}

impl MetricWindows10 {
    pub fn new10(window_len: i64, grace: i64) -> Self {
        Self {
            window_len: window_len.max(1),
            grace: grace.max(0),
            windows: BTreeMap::new(),
            watermark: i64::MIN,
            late_dropped: 0,
            accepted: 0,
        }
    }

    fn window_start10(&self, timestamp: i64) -> i64 {
        timestamp.div_euclid(self.window_len) * self.window_len
    }

    /// Record a sample. Returns false when the sample
    /// is late: its window ended before the watermark
    /// minus the grace period.
    pub fn record10(&mut self, metric: &str, value: f64, timestamp: i64) -> bool {
        let start = self.window_start10(timestamp);
        if start + self.window_len <= self.watermark.saturating_sub(self.grace) {
            self.late_dropped += 1;
            return false;
        }
        let stats = self
            .windows
            .entry((metric.to_string(), start))
            .or_insert_with(|| WindowStats10 {
                window_start: start,
                count: 0,
                sum: 0.0,
                min: f64::INFINITY,
                max: f64::NEG_INFINITY,
                values: Vec::new(),
            });
        stats.count += 1;
        stats.sum += value;
        stats.min = stats.min.min(value);
        stats.max = stats.max.max(value);
        stats.values.push(value);
        self.accepted += 1;
        true
    }

    /// Advance the watermark; windows ending at or
    /// before it (minus grace) become final.
    pub fn advance_watermark10(&mut self, watermark: i64) {
        self.watermark = self.watermark.max(watermark);
    }

    pub fn is_final10(&self, window_start: i64) -> bool {
        window_start + self.window_len <= self.watermark.saturating_sub(self.grace)
    }

    pub fn stats10(&self, metric: &str, window_start: i64) -> Option<&WindowStats10> {
        self.windows.get(&(metric.to_string(), window_start))
    }

    /// Finalized windows for a metric, oldest first.
    pub fn finalized10(&self, metric: &str) -> Vec<&WindowStats10> {
        self.windows
            .iter()
            .filter(|((m, start), _)| m == metric && self.is_final10(*start))
            .map(|(_, stats)| stats)
            .collect()
    }

    pub fn late_dropped10(&self) -> u64 {
        self.late_dropped
    }

    pub fn accepted10(&self) -> u64 {
        self.accepted
    }
}

// ---------------------------------------------------------------------
// Hang histogram
// ---------------------------------------------------------------------

/// Hang severity buckets by duration in ms. Hangs
/// under 250 ms are counted separately as
/// sub-threshold (below the hang definition).
pub const HANG_BUCKETS10: [(i64, i64); 5] = [
    (250, 1000),
    (1000, 2000),
    (2000, 5000),
    (5000, 10000),
    (10000, i64::MAX),
];

/// A hang-rate histogram over one reporting period.
#[derive(Debug, Clone)]
pub struct HangHistogram10 {
    pub buckets: [u64; 5],
    pub sub_threshold: u64,
    pub total_hang_ms: i64,
    pub active_seconds: i64,
}

impl HangHistogram10 {
    pub fn new10(active_seconds: i64) -> Self {
        Self {
            buckets: [0; 5],
            sub_threshold: 0,
            total_hang_ms: 0,
            active_seconds: active_seconds.max(0),
        }
    }

    pub fn record10(&mut self, duration_ms: i64) {
        if duration_ms < 250 {
            self.sub_threshold += 1;
            return;
        }
        self.total_hang_ms += duration_ms;
        for (index, (low, high)) in HANG_BUCKETS10.iter().enumerate() {
            if duration_ms >= *low && duration_ms < *high {
                self.buckets[index] += 1;
                return;
            }
        }
    }

    pub fn hang_count10(&self) -> u64 {
        self.buckets.iter().sum()
    }

    /// Hangs per active hour.
    pub fn hang_rate10(&self) -> f64 {
        if self.active_seconds == 0 {
            return 0.0;
        }
        self.hang_count10() as f64 * 3600.0 / self.active_seconds as f64
    }

    /// Share of total hang time in the worst bucket
    /// (5 s and over).
    pub fn severe_share10(&self) -> f64 {
        if self.total_hang_ms == 0 {
            return 0.0;
        }
        let severe = self.buckets[3] + self.buckets[4];
        severe as f64 / self.hang_count10().max(1) as f64
    }

    /// Mean hang duration in ms.
    pub fn mean_hang_ms10(&self) -> f64 {
        let count = self.hang_count10();
        if count == 0 {
            0.0
        } else {
            self.total_hang_ms as f64 / count as f64
        }
    }
}

/// Period-over-period comparison of two histograms.
#[derive(Debug, Clone, PartialEq)]
pub struct HangComparison10 {
    pub rate_delta: f64,
    pub rate_ratio: f64,
    pub bucket_deltas: [i64; 5],
    pub mean_delta_ms: f64,
}

pub fn compare_hangs10(
    current: &HangHistogram10,
    previous: &HangHistogram10,
) -> HangComparison10 {
    let mut bucket_deltas = [0i64; 5];
    for i in 0..5 {
        bucket_deltas[i] = current.buckets[i] as i64 - previous.buckets[i] as i64;
    }
    let previous_rate = previous.hang_rate10();
    HangComparison10 {
        rate_delta: current.hang_rate10() - previous_rate,
        rate_ratio: if previous_rate == 0.0 {
            if current.hang_rate10() == 0.0 {
                1.0
            } else {
                f64::INFINITY
            }
        } else {
            current.hang_rate10() / previous_rate
        },
        bucket_deltas,
        mean_delta_ms: current.mean_hang_ms10() - previous.mean_hang_ms10(),
    }
}

// ---------------------------------------------------------------------
// Interval overlap analysis
// ---------------------------------------------------------------------

/// One signpost interval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interval10 {
    pub name: String,
    pub start: i64,
    pub end: i64,
}

impl Interval10 {
    pub fn new10(name: &str, start: i64, end: i64) -> Self {
        Self {
            name: name.to_string(),
            start,
            end: end.max(start),
        }
    }

    pub fn duration10(&self) -> i64 {
        self.end - self.start
    }
}

/// Overlap analysis over a set of intervals.
#[derive(Debug, Clone, PartialEq)]
pub struct OverlapReport10 {
    /// Time covered by at least one interval.
    pub busy_ms: i64,
    /// Time covered by two or more intervals.
    pub overlap_ms: i64,
    pub max_concurrency: usize,
    /// Span from the earliest start to the latest end.
    pub span_ms: i64,
    /// Idle time inside the span.
    pub gap_ms: i64,
    /// Busy time per interval name (union per name).
    pub per_name_busy: BTreeMap<String, i64>,
    /// Intervals with end <= start, counted and
    /// excluded.
    pub degenerate: usize,
}

/// Analyze interval overlaps with a sweep over
/// endpoints: busy time is the union length, overlap
/// time is where concurrency reaches two or more.
pub fn analyze_overlaps10(intervals: &[Interval10]) -> OverlapReport10 {
    let mut events: Vec<(i64, i64)> = Vec::new(); // (time, delta)
    let mut per_name: BTreeMap<String, Vec<(i64, i64)>> = BTreeMap::new();
    let mut degenerate = 0;
    let mut span_start = i64::MAX;
    let mut span_end = i64::MIN;
    for interval in intervals {
        if interval.end <= interval.start {
            degenerate += 1;
            continue;
        }
        events.push((interval.start, 1));
        events.push((interval.end, -1));
        per_name
            .entry(interval.name.clone())
            .or_default()
            .push((interval.start, interval.end));
        span_start = span_start.min(interval.start);
        span_end = span_end.max(interval.end);
    }
    if events.is_empty() {
        return OverlapReport10 {
            busy_ms: 0,
            overlap_ms: 0,
            max_concurrency: 0,
            span_ms: 0,
            gap_ms: 0,
            per_name_busy: BTreeMap::new(),
            degenerate,
        };
    }
    // Ends before starts at the same instant: a
    // half-open interval ending at t does not overlap
    // one starting at t.
    events.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut busy = 0i64;
    let mut overlap = 0i64;
    let mut concurrency = 0i64;
    let mut max_concurrency = 0usize;
    let mut last = events[0].0;
    for (time, delta) in &events {
        let segment = time - last;
        if concurrency >= 1 {
            busy += segment;
        }
        if concurrency >= 2 {
            overlap += segment;
        }
        concurrency += delta;
        max_concurrency = max_concurrency.max(concurrency.max(0) as usize);
        last = *time;
    }
    let mut per_name_busy = BTreeMap::new();
    for (name, mut spans) in per_name {
        spans.sort();
        let mut total = 0i64;
        let mut current: Option<(i64, i64)> = None;
        for (start, end) in spans {
            match current {
                Some((cs, ce)) if start <= ce => {
                    current = Some((cs, ce.max(end)));
                }
                Some((cs, ce)) => {
                    total += ce - cs;
                    current = Some((start, end));
                }
                None => current = Some((start, end)),
            }
        }
        if let Some((cs, ce)) = current {
            total += ce - cs;
        }
        per_name_busy.insert(name, total);
    }
    let span = span_end - span_start;
    OverlapReport10 {
        busy_ms: busy,
        overlap_ms: overlap,
        max_concurrency,
        span_ms: span,
        gap_ms: span - busy,
        per_name_busy,
        degenerate,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metric_windows_aggregate() {
        let mut windows = MetricWindows10::new10(3600, 300);
        windows.record10("cpu", 10.0, 100);
        windows.record10("cpu", 20.0, 200);
        windows.record10("cpu", 60.0, 3700);
        let first = windows.stats10("cpu", 0).unwrap();
        assert_eq!(first.count, 2);
        assert_eq!(first.mean10(), 15.0);
        assert_eq!(first.min, 10.0);
        assert_eq!(first.max, 20.0);
        assert_eq!(first.percentile10(50), Some(10.0));
        assert_eq!(first.percentile10(100), Some(20.0));
        let second = windows.stats10("cpu", 3600).unwrap();
        assert_eq!(second.count, 1);
        assert_eq!(windows.accepted10(), 3);
    }

    #[test]
    fn metric_windows_late_samples_and_grace() {
        let mut windows = MetricWindows10::new10(3600, 300);
        windows.record10("cpu", 10.0, 100);
        windows.advance_watermark10(3600);
        // Window 0 ends at 3600; the watermark minus
        // grace is 3300, so the window is not final yet
        // and a late sample inside grace still lands.
        assert!(!windows.is_final10(0));
        assert!(windows.record10("cpu", 30.0, 200));
        windows.advance_watermark10(3901);
        // 3901 - 300 = 3601 >= 3600: final now.
        assert!(windows.is_final10(0));
        assert!(!windows.record10("cpu", 99.0, 300));
        assert_eq!(windows.late_dropped10(), 1);
        let finalized = windows.finalized10("cpu");
        assert_eq!(finalized.len(), 1);
        assert_eq!(finalized[0].count, 2);
        // The watermark never moves backward.
        windows.advance_watermark10(100);
        assert!(windows.is_final10(0));
    }

    #[test]
    fn metric_windows_negative_timestamps() {
        let mut windows = MetricWindows10::new10(100, 0);
        assert!(windows.record10("m", 1.0, -50));
        // -50 falls in the window starting at -100.
        assert!(windows.stats10("m", -100).is_some());
        assert!(windows.stats10("m", 0).is_none());
    }

    #[test]
    fn hang_histogram_buckets_and_rate() {
        let mut hist = HangHistogram10::new10(3600);
        for ms in [100, 249, 250, 900, 1500, 3000, 7000, 20000] {
            hist.record10(ms);
        }
        assert_eq!(hist.sub_threshold, 2);
        assert_eq!(hist.buckets, [2, 1, 1, 1, 1]);
        assert_eq!(hist.hang_count10(), 6);
        assert_eq!(hist.hang_rate10(), 6.0);
        assert_eq!(hist.total_hang_ms, 250 + 900 + 1500 + 3000 + 7000 + 20000);
        assert!((hist.severe_share10() - 2.0 / 6.0).abs() < 1e-9);
        assert!((hist.mean_hang_ms10() - 32650.0 / 6.0).abs() < 1e-9);
    }

    #[test]
    fn hang_comparison() {
        let mut previous = HangHistogram10::new10(3600);
        previous.record10(500);
        previous.record10(500);
        let mut current = HangHistogram10::new10(7200);
        current.record10(500);
        current.record10(3000);
        current.record10(3000);
        current.record10(3000);
        let comparison = compare_hangs10(&current, &previous);
        // Rates: previous 2/h, current 4 per 2h = 2/h.
        assert_eq!(comparison.rate_delta, 0.0);
        assert_eq!(comparison.rate_ratio, 1.0);
        assert_eq!(comparison.bucket_deltas, [-1, 0, 3, 0, 0]);
        assert!(comparison.mean_delta_ms > 0.0);
    }

    #[test]
    fn overlaps_union_and_concurrency() {
        let report = analyze_overlaps10(&[
            Interval10::new10("a", 0, 100),
            Interval10::new10("b", 50, 150),
            Interval10::new10("a", 200, 300),
        ]);
        assert_eq!(report.busy_ms, 250);
        assert_eq!(report.overlap_ms, 50);
        assert_eq!(report.max_concurrency, 2);
        assert_eq!(report.span_ms, 300);
        assert_eq!(report.gap_ms, 50);
        assert_eq!(report.per_name_busy["a"], 200);
        assert_eq!(report.per_name_busy["b"], 100);
        assert_eq!(report.degenerate, 0);
    }

    #[test]
    fn overlaps_nested_and_touching() {
        // Nested intervals: concurrency 3 inside.
        let report = analyze_overlaps10(&[
            Interval10::new10("outer", 0, 100),
            Interval10::new10("mid", 10, 90),
            Interval10::new10("inner", 20, 30),
        ]);
        assert_eq!(report.busy_ms, 100);
        assert_eq!(report.overlap_ms, 80);
        assert_eq!(report.max_concurrency, 3);
        assert_eq!(report.gap_ms, 0);
        // Touching half-open intervals do not overlap.
        let report = analyze_overlaps10(&[
            Interval10::new10("a", 0, 50),
            Interval10::new10("b", 50, 100),
        ]);
        assert_eq!(report.busy_ms, 100);
        assert_eq!(report.overlap_ms, 0);
        assert_eq!(report.max_concurrency, 1);
    }

    #[test]
    fn overlaps_degenerate_and_empty() {
        let report = analyze_overlaps10(&[
            Interval10::new10("zero", 10, 10),
            Interval10::new10("a", 0, 40),
            Interval10::new10("a", 20, 60),
        ]);
        assert_eq!(report.degenerate, 1);
        // Same-name overlap unions per name.
        assert_eq!(report.per_name_busy["a"], 60);
        assert_eq!(report.busy_ms, 60);
        let empty = analyze_overlaps10(&[]);
        assert_eq!(empty.busy_ms, 0);
        assert_eq!(empty.span_ms, 0);
        assert_eq!(empty.max_concurrency, 0);
    }
}
