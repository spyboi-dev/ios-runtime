//! Diagnostics round 12 (Milestone 112):
//! `SignpostTracker12`, signpost interval
//! correlation (begin/end pairing by name and
//! id, nested intervals on one thread, unmatched
//! ends and unclosed begins reported, interval
//! duration statistics); `MetricAggregator12`,
//! metric payload aggregation windows (samples
//! bucketed into fixed windows, count/sum/min/
//! max/mean per window, late samples past the
//! window grace counted and dropped, empty
//! windows reported); and `HangDetector12`,
//! main-thread hang detection (heartbeat gaps
//! over a threshold recorded as hangs, hang
//! durations bucketed, the worst hang retained
//! with its start time).

use std::collections::HashMap;

// ---------------------------------------------------------------------
// Signpost intervals
// ---------------------------------------------------------------------

/// One signpost event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignpostEvent12 {
    Begin { name: String, id: u64, at_ms: u64 },
    End { name: String, id: u64, at_ms: u64 },
    /// An instantaneous event; counted but not an
    /// interval.
    Event { name: String, at_ms: u64 },
}

/// One completed interval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignpostInterval12 {
    pub name: String,
    pub id: u64,
    pub start_ms: u64,
    pub end_ms: u64,
    pub duration_ms: u64,
}

/// Pairing problems found while correlating.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignpostIssue12 {
    /// An End with no matching Begin.
    UnmatchedEnd { name: String, id: u64 },
    /// A Begin still open at the end of the
    /// stream.
    UnclosedBegin { name: String, id: u64 },
    /// An End earlier than its Begin (clock
    /// skew); the interval is dropped.
    NegativeDuration { name: String, id: u64 },
}

/// Duration statistics for one signpost name.
#[derive(Debug, Clone, PartialEq)]
pub struct SignpostStats12 {
    pub count: usize,
    pub total_ms: u64,
    pub min_ms: u64,
    pub max_ms: u64,
    pub mean_ms: f64,
}

/// Correlates signpost begins and ends. Pairing
/// is by (name, id); nested intervals with the
/// same name pair by id, and a second Begin with
/// an id already open replaces nothing — the
/// first begin stays and the duplicate begin is
/// counted as an event-only anomaly via an
/// UnclosedBegin at finish if never ended.
#[derive(Debug, Default)]
pub struct SignpostTracker12 {
    open: HashMap<(String, u64), u64>,
    intervals: Vec<SignpostInterval12>,
    issues: Vec<SignpostIssue12>,
    events: u64,
}

impl SignpostTracker12 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, event: SignpostEvent12) {
        match event {
            SignpostEvent12::Begin { name, id, at_ms } => {
                self.open.entry((name, id)).or_insert(at_ms);
            }
            SignpostEvent12::End { name, id, at_ms } => {
                match self.open.remove(&(name.clone(), id)) {
                    Some(start_ms) => {
                        if at_ms < start_ms {
                            self.issues
                                .push(SignpostIssue12::NegativeDuration { name, id });
                        } else {
                            self.intervals.push(SignpostInterval12 {
                                name,
                                id,
                                start_ms,
                                end_ms: at_ms,
                                duration_ms: at_ms - start_ms,
                            });
                        }
                    }
                    None => {
                        self.issues.push(SignpostIssue12::UnmatchedEnd { name, id });
                    }
                }
            }
            SignpostEvent12::Event { .. } => {
                self.events += 1;
            }
        }
    }

    /// Close the stream: every still-open begin is
    /// reported unclosed. Returns the intervals
    /// and issues.
    pub fn finish(mut self) -> (Vec<SignpostInterval12>, Vec<SignpostIssue12>) {
        let mut unclosed: Vec<(String, u64)> = self.open.drain().map(|(k, _)| k).collect();
        unclosed.sort();
        for (name, id) in unclosed {
            self.issues.push(SignpostIssue12::UnclosedBegin { name, id });
        }
        (self.intervals, self.issues)
    }

    pub fn intervals(&self) -> &[SignpostInterval12] {
        &self.intervals
    }

    pub fn issues(&self) -> &[SignpostIssue12] {
        &self.issues
    }

    pub fn event_count(&self) -> u64 {
        self.events
    }

    /// Duration statistics for one name over the
    /// completed intervals.
    pub fn stats(&self, name: &str) -> Option<SignpostStats12> {
        let durations: Vec<u64> = self
            .intervals
            .iter()
            .filter(|i| i.name == name)
            .map(|i| i.duration_ms)
            .collect();
        if durations.is_empty() {
            return None;
        }
        let total: u64 = durations.iter().sum();
        Some(SignpostStats12 {
            count: durations.len(),
            total_ms: total,
            min_ms: *durations.iter().min().unwrap(),
            max_ms: *durations.iter().max().unwrap(),
            mean_ms: total as f64 / durations.len() as f64,
        })
    }
}

// ---------------------------------------------------------------------
// Metric aggregation windows
// ---------------------------------------------------------------------

/// One aggregated window.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricWindow12 {
    pub start_ms: u64,
    pub count: usize,
    pub sum: f64,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
}

/// Buckets samples into fixed-width windows
/// aligned to the epoch. A sample arriving more
/// than `grace_ms` after its window closed (the
/// aggregator has already emitted past it) is
/// late: counted and dropped. `windows` reports
/// every window from the first to the last
/// touched, including empty ones.
#[derive(Debug)]
pub struct MetricAggregator12 {
    window_ms: u64,
    grace_ms: u64,
    buckets: HashMap<u64, Vec<f64>>,
    emitted_through: Option<u64>,
    late_dropped: u64,
    accepted: u64,
}

impl MetricAggregator12 {
    pub fn new(window_ms: u64, grace_ms: u64) -> Self {
        Self {
            window_ms: window_ms.max(1),
            grace_ms,
            buckets: HashMap::new(),
            emitted_through: None,
            late_dropped: 0,
            accepted: 0,
        }
    }

    fn window_start(&self, at_ms: u64) -> u64 {
        (at_ms / self.window_ms) * self.window_ms
    }

    /// Record a sample. `now_ms` is the arrival
    /// time used for lateness; the sample's own
    /// timestamp decides its window.
    pub fn record(&mut self, sample_ms: u64, value: f64, now_ms: u64) -> bool {
        let start = self.window_start(sample_ms);
        let window_end = start + self.window_ms;
        if now_ms > window_end + self.grace_ms {
            self.late_dropped += 1;
            return false;
        }
        if let Some(emitted) = self.emitted_through {
            if start <= emitted && now_ms > window_end + self.grace_ms {
                self.late_dropped += 1;
                return false;
            }
        }
        self.buckets.entry(start).or_default().push(value);
        self.accepted += 1;
        true
    }

    /// Emit (and remove) every window that ended
    /// at or before `now_ms` minus the grace
    /// period. Returns them in start order.
    pub fn emit_ready(&mut self, now_ms: u64) -> Vec<MetricWindow12> {
        let horizon = now_ms.saturating_sub(self.grace_ms);
        let mut ready: Vec<u64> = self
            .buckets
            .keys()
            .copied()
            .filter(|start| start + self.window_ms <= horizon)
            .collect();
        ready.sort_unstable();
        let mut out = Vec::new();
        for start in ready {
            if let Some(values) = self.buckets.remove(&start) {
                out.push(summarize_window12(start, &values));
                self.emitted_through = Some(start);
            }
        }
        out
    }

    /// Every window from the first to the last
    /// touched, empty windows included with
    /// count 0.
    pub fn windows(&self) -> Vec<MetricWindow12> {
        if self.buckets.is_empty() {
            return Vec::new();
        }
        let first = *self.buckets.keys().min().unwrap();
        let last = *self.buckets.keys().max().unwrap();
        let mut out = Vec::new();
        let mut start = first;
        while start <= last {
            match self.buckets.get(&start) {
                Some(values) => out.push(summarize_window12(start, values)),
                None => out.push(MetricWindow12 {
                    start_ms: start,
                    count: 0,
                    sum: 0.0,
                    min: 0.0,
                    max: 0.0,
                    mean: 0.0,
                }),
            }
            start += self.window_ms;
        }
        out
    }

    pub fn late_dropped(&self) -> u64 {
        self.late_dropped
    }

    pub fn accepted(&self) -> u64 {
        self.accepted
    }
}

fn summarize_window12(start_ms: u64, values: &[f64]) -> MetricWindow12 {
    let sum: f64 = values.iter().sum();
    MetricWindow12 {
        start_ms,
        count: values.len(),
        sum,
        min: values.iter().copied().fold(f64::INFINITY, f64::min),
        max: values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        mean: if values.is_empty() {
            0.0
        } else {
            sum / values.len() as f64
        },
    }
}

// ---------------------------------------------------------------------
// Hang detection
// ---------------------------------------------------------------------

/// One detected hang.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hang12 {
    /// When the heartbeat gap began (the last
    /// heartbeat before the gap).
    pub start_ms: u64,
    pub duration_ms: u64,
}

/// Watches main-thread heartbeats. A gap between
/// consecutive heartbeats longer than
/// `threshold_ms` is a hang whose duration is
/// the gap. Hangs are bucketed: under 1s,
/// 1-2s, 2-5s, over 5s. The worst hang (longest;
/// earliest on ties) is retained.
#[derive(Debug)]
pub struct HangDetector12 {
    threshold_ms: u64,
    last_heartbeat: Option<u64>,
    hangs: Vec<Hang12>,
    heartbeats: u64,
}

impl HangDetector12 {
    pub fn new(threshold_ms: u64) -> Self {
        Self {
            threshold_ms,
            last_heartbeat: None,
            hangs: Vec::new(),
            heartbeats: 0,
        }
    }

    /// Record a heartbeat; returns the hang it
    /// closed, if the gap exceeded the threshold.
    pub fn heartbeat(&mut self, at_ms: u64) -> Option<Hang12> {
        self.heartbeats += 1;
        let previous = self.last_heartbeat.replace(at_ms)?;
        if at_ms > previous && at_ms - previous > self.threshold_ms {
            let hang = Hang12 {
                start_ms: previous,
                duration_ms: at_ms - previous,
            };
            self.hangs.push(hang);
            Some(hang)
        } else {
            None
        }
    }

    pub fn hangs(&self) -> &[Hang12] {
        &self.hangs
    }

    pub fn hang_count(&self) -> usize {
        self.hangs.len()
    }

    pub fn total_hang_ms(&self) -> u64 {
        self.hangs.iter().map(|h| h.duration_ms).sum()
    }

    /// The longest hang; earliest wins ties.
    pub fn worst_hang(&self) -> Option<Hang12> {
        self.hangs
            .iter()
            .max_by(|a, b| {
                a.duration_ms
                    .cmp(&b.duration_ms)
                    .then(b.start_ms.cmp(&a.start_ms))
            })
            .copied()
    }

    /// Hang counts by bucket:
    /// [under 1s, 1-2s, 2-5s, over 5s].
    pub fn buckets(&self) -> [usize; 4] {
        let mut buckets = [0usize; 4];
        for hang in &self.hangs {
            let index = match hang.duration_ms {
                0..=999 => 0,
                1000..=1999 => 1,
                2000..=4999 => 2,
                _ => 3,
            };
            buckets[index] += 1;
        }
        buckets
    }

    /// Hang rate: total hang time over the
    /// observed span (first to last heartbeat),
    /// 0 when fewer than two heartbeats.
    pub fn hang_rate(&self, first_ms: u64, last_ms: u64) -> f64 {
        if last_ms <= first_ms {
            return 0.0;
        }
        self.total_hang_ms() as f64 / (last_ms - first_ms) as f64
    }

    pub fn heartbeats(&self) -> u64 {
        self.heartbeats
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn begin(name: &str, id: u64, at: u64) -> SignpostEvent12 {
        SignpostEvent12::Begin {
            name: name.into(),
            id,
            at_ms: at,
        }
    }

    fn end(name: &str, id: u64, at: u64) -> SignpostEvent12 {
        SignpostEvent12::End {
            name: name.into(),
            id,
            at_ms: at,
        }
    }

    #[test]
    fn signpost_pairs_and_stats() {
        let mut tracker = SignpostTracker12::new();
        tracker.record(begin("load", 1, 0));
        tracker.record(begin("load", 2, 10));
        tracker.record(end("load", 1, 30));
        tracker.record(end("load", 2, 50));
        let stats = tracker.stats("load").unwrap();
        assert_eq!(stats.count, 2);
        assert_eq!(stats.min_ms, 30);
        assert_eq!(stats.max_ms, 40);
        assert_eq!(stats.mean_ms, 35.0);
        assert!(tracker.stats("missing").is_none());
    }

    #[test]
    fn signpost_issues_unmatched_unclosed_negative() {
        let mut tracker = SignpostTracker12::new();
        tracker.record(end("load", 9, 10));
        tracker.record(begin("parse", 1, 100));
        tracker.record(end("parse", 1, 90));
        tracker.record(begin("render", 1, 0));
        tracker.record(SignpostEvent12::Event {
            name: "tick".into(),
            at_ms: 5,
        });
        assert_eq!(tracker.event_count(), 1);
        let (intervals, issues) = tracker.finish();
        assert!(intervals.is_empty());
        assert!(issues.contains(&SignpostIssue12::UnmatchedEnd {
            name: "load".into(),
            id: 9
        }));
        assert!(issues.contains(&SignpostIssue12::NegativeDuration {
            name: "parse".into(),
            id: 1
        }));
        assert!(issues.contains(&SignpostIssue12::UnclosedBegin {
            name: "render".into(),
            id: 1
        }));
    }

    #[test]
    fn signpost_nested_same_id_first_begin_wins() {
        let mut tracker = SignpostTracker12::new();
        tracker.record(begin("work", 1, 0));
        tracker.record(begin("work", 1, 10));
        tracker.record(end("work", 1, 40));
        let stats = tracker.stats("work").unwrap();
        assert_eq!(stats.count, 1);
        assert_eq!(stats.max_ms, 40);
    }

    #[test]
    fn metrics_windows_and_empty_gaps() {
        let mut agg = MetricAggregator12::new(1_000, 500);
        agg.record(100, 2.0, 100);
        agg.record(900, 4.0, 900);
        agg.record(2_500, 9.0, 2_500);
        let windows = agg.windows();
        assert_eq!(windows.len(), 3);
        assert_eq!(windows[0].count, 2);
        assert_eq!(windows[0].mean, 3.0);
        assert_eq!(windows[1].count, 0);
        assert_eq!(windows[2].start_ms, 2_000);
        assert_eq!(agg.accepted(), 3);
    }

    #[test]
    fn metrics_late_samples_dropped() {
        let mut agg = MetricAggregator12::new(1_000, 500);
        // Window 0 ends at 1000; grace to 1500.
        assert!(agg.record(100, 1.0, 1_400));
        assert!(!agg.record(200, 1.0, 1_501));
        assert_eq!(agg.late_dropped(), 1);
        let emitted = agg.emit_ready(2_000);
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].count, 1);
        assert!(agg.windows().is_empty());
    }

    #[test]
    fn metrics_emit_ready_respects_grace() {
        let mut agg = MetricAggregator12::new(1_000, 500);
        agg.record(100, 3.0, 100);
        // At 1200 the window ended but grace (500)
        // has not elapsed.
        assert!(agg.emit_ready(1_200).is_empty());
        let emitted = agg.emit_ready(1_500);
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].sum, 3.0);
    }

    #[test]
    fn hang_detection_threshold_and_buckets() {
        let mut detector = HangDetector12::new(250);
        assert_eq!(detector.heartbeat(0), None);
        assert_eq!(detector.heartbeat(100), None);
        let hang = detector.heartbeat(1_500).unwrap();
        assert_eq!(hang.start_ms, 100);
        assert_eq!(hang.duration_ms, 1_400);
        detector.heartbeat(1_600);
        detector.heartbeat(8_000);
        assert_eq!(detector.hang_count(), 2);
        assert_eq!(detector.buckets(), [0, 1, 0, 1]);
        let worst = detector.worst_hang().unwrap();
        assert_eq!(worst.duration_ms, 6_400);
        assert_eq!(detector.total_hang_ms(), 7_800);
    }

    #[test]
    fn hang_rate_and_ties() {
        let mut detector = HangDetector12::new(100);
        detector.heartbeat(0);
        detector.heartbeat(1_000);
        detector.heartbeat(2_000);
        // Two 1000ms hangs; earliest is worst.
        assert_eq!(detector.worst_hang().unwrap().start_ms, 0);
        assert!((detector.hang_rate(0, 2_000) - 1.0).abs() < 1e-9);
        assert_eq!(detector.hang_rate(5, 5), 0.0);
        assert_eq!(detector.heartbeats(), 3);
    }

    #[test]
    fn hang_gap_exactly_at_threshold_is_not_a_hang() {
        let mut detector = HangDetector12::new(250);
        detector.heartbeat(0);
        assert_eq!(detector.heartbeat(250), None);
        assert_eq!(detector.hang_count(), 0);
        assert!(detector.worst_hang().is_none());
    }
}
