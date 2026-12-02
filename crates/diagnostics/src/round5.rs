//! Diagnostics round 5 (Milestone 84): metric payload
//! aggregation over time windows (launches, hangs,
//! disk writes, and CPU exceptions bucketed into
//! fixed windows with per-window and merged
//! summaries), signpost interval statistics (per-name
//! counts and percentiles, busy time as the union of
//! intervals, overlap, and peak concurrency), and
//! hang-to-signpost correlation. Round 4 summarized
//! single histograms and coalesced pressure events;
//! this round aggregates across windows and interval
//! sets. All times are caller-supplied.

use std::collections::HashMap;

use crate::metrics::SignpostInterval;
use crate::round4::Histogram4;

// ---------------------------------------------------------------------
// Signpost interval statistics
// ---------------------------------------------------------------------

/// Statistics for the intervals carrying one name.
#[derive(Debug, Clone, PartialEq)]
pub struct IntervalStats5 {
    pub name: String,
    pub count: u64,
    pub total_ns: u64,
    pub min_ns: u64,
    pub max_ns: u64,
    pub mean_ns: f64,
    pub p50_ns: f64,
    pub p95_ns: f64,
    pub p99_ns: f64,
}

/// Statistics over a set of signpost intervals:
/// per-name summaries plus whole-set measures. Busy
/// time is the union of the intervals (overlaps
/// counted once); overlap is the summed durations
/// minus the union; peak concurrency is the largest
/// number of intervals open at one instant, with an
/// interval ending at time t not concurrent with one
/// beginning at t.
#[derive(Debug, Clone, PartialEq)]
pub struct SignpostStats5 {
    pub per_name: Vec<IntervalStats5>,
    pub interval_count: u64,
    pub busy_ns: u64,
    pub overlap_ns: u64,
    pub max_concurrency: u64,
}

fn stats_for5(name: &str, durations: &[u64]) -> IntervalStats5 {
    let count = durations.len() as u64;
    let total: u64 = durations.iter().sum();
    let max = durations.iter().copied().max().unwrap_or(0);
    let width = (max / 100).max(1);
    let histogram = Histogram4::from_samples(durations, width);
    IntervalStats5 {
        name: name.to_string(),
        count,
        total_ns: total,
        min_ns: durations.iter().copied().min().unwrap_or(0),
        max_ns: max,
        mean_ns: if count == 0 {
            0.0
        } else {
            total as f64 / count as f64
        },
        p50_ns: histogram.percentile(50.0),
        p95_ns: histogram.percentile(95.0),
        p99_ns: histogram.percentile(99.0),
    }
}

pub fn signpost_stats5(intervals: &[SignpostInterval]) -> SignpostStats5 {
    let mut by_name: HashMap<&str, Vec<u64>> = HashMap::new();
    for interval in intervals {
        by_name
            .entry(interval.name)
            .or_default()
            .push(interval.duration_ns());
    }
    let mut per_name: Vec<IntervalStats5> = by_name
        .iter()
        .map(|(name, durations)| stats_for5(name, durations))
        .collect();
    per_name.sort_by(|a, b| a.name.cmp(&b.name));

    // Union length and peak concurrency by sweep line.
    // Events: (time, delta) with ends (-1) before
    // begins (+1) at equal times.
    let mut events: Vec<(u64, i64)> = Vec::with_capacity(intervals.len() * 2);
    let mut summed: u64 = 0;
    for interval in intervals {
        events.push((interval.begin_ns, 1));
        events.push((interval.end_ns, -1));
        summed += interval.duration_ns();
    }
    events.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut busy: u64 = 0;
    let mut open: i64 = 0;
    let mut max_concurrency: u64 = 0;
    let mut last: Option<u64> = None;
    for (time, delta) in events {
        if let Some(prev) = last {
            if open > 0 {
                busy += time - prev;
            }
        }
        open += delta;
        if open > 0 {
            max_concurrency = max_concurrency.max(open as u64);
        }
        last = Some(time);
    }
    SignpostStats5 {
        per_name,
        interval_count: intervals.len() as u64,
        busy_ns: busy,
        overlap_ns: summed - busy,
        max_concurrency,
    }
}

// ---------------------------------------------------------------------
// Windowed metric payload aggregation
// ---------------------------------------------------------------------

/// One timestamped metric sample (seconds, caller
/// clock).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleKind5 {
    Launch { time_to_first_draw_ms: u64 },
    Hang { duration_ms: u64 },
    DiskWrite { bytes: u64 },
    CpuException,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample5 {
    pub at_secs: u64,
    pub kind: SampleKind5,
}

impl Sample5 {
    pub fn launch(at_secs: u64, time_to_first_draw_ms: u64) -> Self {
        Self {
            at_secs,
            kind: SampleKind5::Launch {
                time_to_first_draw_ms,
            },
        }
    }

    pub fn hang(at_secs: u64, duration_ms: u64) -> Self {
        Self {
            at_secs,
            kind: SampleKind5::Hang { duration_ms },
        }
    }

    pub fn disk_write(at_secs: u64, bytes: u64) -> Self {
        Self {
            at_secs,
            kind: SampleKind5::DiskWrite { bytes },
        }
    }

    pub fn cpu_exception(at_secs: u64) -> Self {
        Self {
            at_secs,
            kind: SampleKind5::CpuException,
        }
    }
}

/// The summary of one aggregation window (or of all
/// windows merged, with `window_start` 0).
#[derive(Debug, Clone, PartialEq)]
pub struct WindowSummary5 {
    pub window_start: u64,
    pub samples: u64,
    pub launches: u64,
    pub avg_launch_ms: Option<f64>,
    pub p95_launch_ms: Option<f64>,
    pub hangs: u64,
    pub hang_ms: u64,
    pub worst_hang_ms: Option<u64>,
    pub disk_write_bytes: u64,
    pub cpu_exceptions: u64,
    /// Hangs per launch; None when the window has no
    /// launches to rate against.
    pub hangs_per_launch: Option<f64>,
}

fn summarize5(window_start: u64, samples: &[Sample5]) -> WindowSummary5 {
    let mut launch_ms: Vec<u64> = Vec::new();
    let mut hangs = 0u64;
    let mut hang_ms = 0u64;
    let mut worst_hang: Option<u64> = None;
    let mut disk_write_bytes = 0u64;
    let mut cpu_exceptions = 0u64;
    for sample in samples {
        match sample.kind {
            SampleKind5::Launch {
                time_to_first_draw_ms,
            } => launch_ms.push(time_to_first_draw_ms),
            SampleKind5::Hang { duration_ms } => {
                hangs += 1;
                hang_ms += duration_ms;
                worst_hang = Some(worst_hang.map_or(duration_ms, |w| w.max(duration_ms)));
            }
            SampleKind5::DiskWrite { bytes } => disk_write_bytes += bytes,
            SampleKind5::CpuException => cpu_exceptions += 1,
        }
    }
    let launches = launch_ms.len() as u64;
    let (avg_launch_ms, p95_launch_ms) = if launch_ms.is_empty() {
        (None, None)
    } else {
        let avg = launch_ms.iter().sum::<u64>() as f64 / launches as f64;
        let max = launch_ms.iter().copied().max().unwrap_or(0);
        let histogram = Histogram4::from_samples(&launch_ms, (max / 100).max(1));
        (Some(avg), Some(histogram.percentile(95.0)))
    };
    WindowSummary5 {
        window_start,
        samples: samples.len() as u64,
        launches,
        avg_launch_ms,
        p95_launch_ms,
        hangs,
        hang_ms,
        worst_hang_ms: worst_hang,
        disk_write_bytes,
        cpu_exceptions,
        hangs_per_launch: if launches == 0 {
            None
        } else {
            Some(hangs as f64 / launches as f64)
        },
    }
}

/// Metric samples bucketed into fixed-length windows
/// from a start epoch. Windows with no samples are
/// reported empty, so the window series has no gaps.
pub struct PayloadAggregator5 {
    start_secs: u64,
    window_secs: u64,
    windows: Vec<Vec<Sample5>>,
    before_start: u64,
}

impl PayloadAggregator5 {
    pub fn new(start_secs: u64, window_secs: u64) -> Self {
        Self {
            start_secs,
            window_secs: window_secs.max(1),
            windows: Vec::new(),
            before_start: 0,
        }
    }

    /// Add one sample. Samples before the start epoch
    /// are counted separately and land in no window.
    pub fn add(&mut self, sample: Sample5) {
        if sample.at_secs < self.start_secs {
            self.before_start += 1;
            return;
        }
        let index = ((sample.at_secs - self.start_secs) / self.window_secs) as usize;
        if index >= self.windows.len() {
            self.windows.resize_with(index + 1, Vec::new);
        }
        self.windows[index].push(sample);
    }

    pub fn add_all(&mut self, samples: &[Sample5]) {
        for sample in samples {
            self.add(*sample);
        }
    }

    pub fn before_start(&self) -> u64 {
        self.before_start
    }

    pub fn window_count(&self) -> usize {
        self.windows.len()
    }

    pub fn total_samples(&self) -> u64 {
        self.windows.iter().map(|w| w.len() as u64).sum()
    }

    /// One summary per window, gap-free.
    pub fn windows(&self) -> Vec<WindowSummary5> {
        self.windows
            .iter()
            .enumerate()
            .map(|(i, samples)| {
                summarize5(self.start_secs + i as u64 * self.window_secs, samples)
            })
            .collect()
    }

    /// The merged summary over every window.
    pub fn merged(&self) -> WindowSummary5 {
        let all: Vec<Sample5> = self.windows.iter().flatten().copied().collect();
        summarize5(0, &all)
    }
}

/// Count hang samples whose timestamp falls inside a
/// signpost interval with `name`. Hang timestamps are
/// seconds; interval times are nanoseconds on the
/// same caller clock.
pub fn hangs_during5(
    samples: &[Sample5],
    intervals: &[SignpostInterval],
    name: &str,
) -> u64 {
    let named: Vec<&SignpostInterval> =
        intervals.iter().filter(|i| i.name == name).collect();
    samples
        .iter()
        .filter(|s| matches!(s.kind, SampleKind5::Hang { .. }))
        .filter(|s| {
            let at_ns = s.at_secs.saturating_mul(1_000_000_000);
            named
                .iter()
                .any(|i| at_ns >= i.begin_ns && at_ns < i.end_ns)
        })
        .count() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::SignpostId;

    fn interval(name: &'static str, begin: u64, end: u64) -> SignpostInterval {
        SignpostInterval {
            id: SignpostId(0),
            name,
            begin_ns: begin,
            end_ns: end,
        }
    }

    #[test]
    fn signpost_statistics() {
        let intervals = vec![
            interval("render", 0, 100),
            interval("render", 50, 150),
            interval("render", 200, 260),
            interval("load", 100, 300),
        ];
        let stats = signpost_stats5(&intervals);
        assert_eq!(stats.interval_count, 4);
        // Union: [0,300) = 300; summed durations
        // 100+100+60+200 = 460; overlap 160.
        assert_eq!(stats.busy_ns, 300);
        assert_eq!(stats.overlap_ns, 160);
        assert_eq!(stats.max_concurrency, 2);
        let render = stats
            .per_name
            .iter()
            .find(|s| s.name == "render")
            .unwrap();
        assert_eq!(render.count, 3);
        assert_eq!(render.total_ns, 260);
        assert_eq!(render.min_ns, 60);
        assert_eq!(render.max_ns, 100);
        assert!((render.mean_ns - 260.0 / 3.0).abs() < 0.01);
        assert!(render.p50_ns >= 60.0 && render.p50_ns <= 101.0);
        let load = stats.per_name.iter().find(|s| s.name == "load").unwrap();
        assert_eq!(load.count, 1);
        assert!(load.p50_ns >= 200.0 && load.p50_ns <= 202.0);
        assert!(load.p99_ns >= 200.0 && load.p99_ns <= 202.0);

        // Touching intervals are not concurrent.
        let touching = vec![interval("a", 0, 100), interval("b", 100, 200)];
        let stats = signpost_stats5(&touching);
        assert_eq!(stats.max_concurrency, 1);
        assert_eq!(stats.busy_ns, 200);
        assert_eq!(stats.overlap_ns, 0);

        let empty = signpost_stats5(&[]);
        assert_eq!(empty.interval_count, 0);
        assert_eq!(empty.busy_ns, 0);
        assert!(empty.per_name.is_empty());
    }

    #[test]
    fn payload_windows_aggregate() {
        let mut aggregator = PayloadAggregator5::new(1000, 3600);
        aggregator.add(Sample5::launch(500, 300)); // before start
        aggregator.add_all(&[
            Sample5::launch(1000, 200),
            Sample5::launch(2000, 400),
            Sample5::hang(2500, 300),
            Sample5::disk_write(3000, 4096),
            // Second window (4600..8200), third empty.
            Sample5::launch(5000, 100),
            Sample5::cpu_exception(6000),
            Sample5::hang(12_000, 900),
        ]);
        assert_eq!(aggregator.before_start(), 1);
        assert_eq!(aggregator.window_count(), 4);
        assert_eq!(aggregator.total_samples(), 7);

        let windows = aggregator.windows();
        assert_eq!(windows[0].window_start, 1000);
        assert_eq!(windows[0].launches, 2);
        assert_eq!(windows[0].avg_launch_ms, Some(300.0));
        assert_eq!(windows[0].hangs, 1);
        assert_eq!(windows[0].worst_hang_ms, Some(300));
        assert_eq!(windows[0].disk_write_bytes, 4096);
        assert_eq!(windows[0].hangs_per_launch, Some(0.5));
        assert_eq!(windows[1].launches, 1);
        assert_eq!(windows[1].cpu_exceptions, 1);
        assert_eq!(windows[2].samples, 0, "gap window reported empty");
        assert_eq!(windows[2].avg_launch_ms, None);
        assert_eq!(windows[3].hangs, 1);
        assert_eq!(windows[3].hangs_per_launch, None, "no launches to rate");

        let merged = aggregator.merged();
        assert_eq!(merged.samples, 7);
        assert_eq!(merged.launches, 3);
        assert_eq!(merged.hangs, 2);
        assert_eq!(merged.hang_ms, 1200);
        assert_eq!(merged.worst_hang_ms, Some(900));
        assert!(merged.p95_launch_ms.unwrap() >= 300.0);
    }

    #[test]
    fn hangs_correlate_with_signposts() {
        let intervals = vec![
            interval("main-thread", 1_000_000_000, 3_000_000_000),
            interval("io", 0, 10_000_000_000),
        ];
        let samples = vec![
            Sample5::hang(2, 400),
            Sample5::hang(5, 400),
            Sample5::launch(2, 100),
            Sample5::hang(1, 300),
        ];
        assert_eq!(hangs_during5(&samples, &intervals, "main-thread"), 2);
        assert_eq!(hangs_during5(&samples, &intervals, "io"), 3);
        assert_eq!(hangs_during5(&samples, &intervals, "missing"), 0);
    }

    #[test]
    fn metric_samples_reconcile() {
        let mut aggregator = PayloadAggregator5::new(0, 60);
        for i in 0..21u64 {
            aggregator.add(Sample5::launch(i * 10, 100 + i));
        }
        let merged = aggregator.merged();
        assert_eq!(merged.samples, 21);
        assert_eq!(merged.launches, 21);
        let window_sum: u64 = aggregator.windows().iter().map(|w| w.samples).sum();
        assert_eq!(window_sum, 21);
    }
}
