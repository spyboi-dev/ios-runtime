//! Diagnostics round 14 (Milestone 120):
//! `HangAggregator14`, hang-report aggregation
//! (reports clustered by process and top frame,
//! duration buckets, per-cluster count and
//! worst-case totals, hang rate over a window,
//! worst offenders ranked); `ThermalMonitor14`,
//! thermal-state monitoring (temperature
//! thresholds with hysteresis, time in state,
//! transition counting, throttling advice per
//! state, sustained-critical alerting); and
//! `FramePacing14`, frame-pacing analysis
//! (hitch detection against a frame budget,
//! dropped-frame accounting, percentile frame
//! times, hitch ratio).

use std::collections::HashMap;

// ---------------------------------------------------------------------
// Hang report aggregation
// ---------------------------------------------------------------------

/// One hang report: the main thread was
/// unresponsive for `duration_ms`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HangReport14 {
    pub process: String,
    pub duration_ms: u64,
    /// The top frame of the hung stack.
    pub top_frame: String,
    pub at_ms: u64,
}

/// Duration buckets for hang severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HangBucket14 {
    /// Under 250 ms: a hitch, not a hang.
    Hitch,
    /// 250 ms to 2 s.
    Minor,
    /// 2 s to 10 s.
    Major,
    /// 10 s and over.
    Severe,
}

pub fn hang_bucket14(duration_ms: u64) -> HangBucket14 {
    match duration_ms {
        0..=249 => HangBucket14::Hitch,
        250..=1_999 => HangBucket14::Minor,
        2_000..=9_999 => HangBucket14::Major,
        _ => HangBucket14::Severe,
    }
}

/// Aggregated statistics for one cluster of
/// hangs sharing a process and top frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HangCluster14 {
    pub process: String,
    pub top_frame: String,
    pub count: u64,
    pub total_ms: u64,
    pub max_ms: u64,
    pub last_at_ms: u64,
}

impl HangCluster14 {
    pub fn average_ms(&self) -> u64 {
        if self.count == 0 {
            0
        } else {
            self.total_ms / self.count
        }
    }
}

/// Clusters hang reports and ranks offenders.
#[derive(Debug, Clone, Default)]
pub struct HangAggregator14 {
    clusters: HashMap<(String, String), HangCluster14>,
    buckets: HashMap<HangBucket14, u64>,
    pub total_reports: u64,
    pub total_hang_ms: u64,
    first_at_ms: Option<u64>,
    last_at_ms: u64,
}

impl HangAggregator14 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, report: HangReport14) {
        self.total_reports += 1;
        self.total_hang_ms += report.duration_ms;
        *self.buckets.entry(hang_bucket14(report.duration_ms)).or_insert(0) += 1;
        self.first_at_ms = Some(match self.first_at_ms {
            Some(first) => first.min(report.at_ms),
            None => report.at_ms,
        });
        self.last_at_ms = self.last_at_ms.max(report.at_ms);
        let key = (report.process.clone(), report.top_frame.clone());
        let cluster = self.clusters.entry(key).or_insert(HangCluster14 {
            process: report.process.clone(),
            top_frame: report.top_frame.clone(),
            count: 0,
            total_ms: 0,
            max_ms: 0,
            last_at_ms: 0,
        });
        cluster.count += 1;
        cluster.total_ms += report.duration_ms;
        cluster.max_ms = cluster.max_ms.max(report.duration_ms);
        cluster.last_at_ms = cluster.last_at_ms.max(report.at_ms);
    }

    /// Clusters ranked by total hang time, worst
    /// first; ties break by count, then name.
    pub fn worst_offenders(&self, limit: usize) -> Vec<HangCluster14> {
        let mut clusters: Vec<HangCluster14> = self.clusters.values().cloned().collect();
        clusters.sort_by(|a, b| {
            b.total_ms
                .cmp(&a.total_ms)
                .then(b.count.cmp(&a.count))
                .then(a.process.cmp(&b.process))
                .then(a.top_frame.cmp(&b.top_frame))
        });
        clusters.truncate(limit);
        clusters
    }

    /// Reports per duration bucket, all four
    /// buckets present (zero when empty).
    pub fn bucket_counts(&self) -> Vec<(HangBucket14, u64)> {
        [
            HangBucket14::Hitch,
            HangBucket14::Minor,
            HangBucket14::Major,
            HangBucket14::Severe,
        ]
        .into_iter()
        .map(|bucket| (bucket, self.buckets.get(&bucket).copied().unwrap_or(0)))
        .collect()
    }

    /// Hangs per hour over the observed window.
    pub fn hangs_per_hour(&self) -> f64 {
        let Some(first) = self.first_at_ms else {
            return 0.0;
        };
        let span_ms = self.last_at_ms.saturating_sub(first);
        if span_ms == 0 {
            return self.total_reports as f64;
        }
        self.total_reports as f64 * 3_600_000.0 / span_ms as f64
    }

    /// Fraction of wall time spent hung, in
    /// percent, over the observed window.
    pub fn hang_time_percent(&self) -> f64 {
        let Some(first) = self.first_at_ms else {
            return 0.0;
        };
        let span_ms = self.last_at_ms.saturating_sub(first);
        if span_ms == 0 {
            return 0.0;
        }
        self.total_hang_ms as f64 * 100.0 / span_ms as f64
    }

    pub fn cluster_count(&self) -> usize {
        self.clusters.len()
    }
}

// ---------------------------------------------------------------------
// Thermal state monitoring
// ---------------------------------------------------------------------

/// Thermal states, mirroring
/// `ProcessInfo.thermalState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ThermalState14 {
    Nominal,
    Fair,
    Serious,
    Critical,
}

/// What the app should do at a thermal state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThermalAdvice14 {
    /// Suggested frame-rate cap.
    pub max_fps: u32,
    /// Defer background work.
    pub defer_background: bool,
    /// Reduce visual effects.
    pub reduce_effects: bool,
}

pub fn thermal_advice14(state: ThermalState14) -> ThermalAdvice14 {
    match state {
        ThermalState14::Nominal => ThermalAdvice14 {
            max_fps: 120,
            defer_background: false,
            reduce_effects: false,
        },
        ThermalState14::Fair => ThermalAdvice14 {
            max_fps: 60,
            defer_background: false,
            reduce_effects: true,
        },
        ThermalState14::Serious => ThermalAdvice14 {
            max_fps: 30,
            defer_background: true,
            reduce_effects: true,
        },
        ThermalState14::Critical => ThermalAdvice14 {
            max_fps: 15,
            defer_background: true,
            reduce_effects: true,
        },
    }
}

/// Tracks temperature samples into thermal
/// states. Escalation is immediate at a
/// threshold; de-escalation needs the
/// temperature to fall `hysteresis_c` below the
/// threshold, so a hovering temperature does
/// not flap the state.
#[derive(Debug, Clone)]
pub struct ThermalMonitor14 {
    fair_at_c: f64,
    serious_at_c: f64,
    critical_at_c: f64,
    hysteresis_c: f64,
    state: ThermalState14,
    state_since_ms: u64,
    time_in_state_ms: HashMap<ThermalState14, u64>,
    last_sample_ms: Option<u64>,
    pub transitions: u64,
    pub peak_c: f64,
    pub samples: u64,
}

impl ThermalMonitor14 {
    pub fn new(fair_at_c: f64, serious_at_c: f64, critical_at_c: f64, hysteresis_c: f64) -> Self {
        Self {
            fair_at_c,
            serious_at_c,
            critical_at_c,
            hysteresis_c: hysteresis_c.max(0.0),
            state: ThermalState14::Nominal,
            state_since_ms: 0,
            time_in_state_ms: HashMap::new(),
            last_sample_ms: None,
            transitions: 0,
            peak_c: f64::MIN,
            samples: 0,
        }
    }

    fn raw_state(&self, temp_c: f64) -> ThermalState14 {
        if temp_c >= self.critical_at_c {
            ThermalState14::Critical
        } else if temp_c >= self.serious_at_c {
            ThermalState14::Serious
        } else if temp_c >= self.fair_at_c {
            ThermalState14::Fair
        } else {
            ThermalState14::Nominal
        }
    }

    fn exit_threshold(&self, state: ThermalState14) -> f64 {
        match state {
            ThermalState14::Nominal => f64::MIN,
            ThermalState14::Fair => self.fair_at_c - self.hysteresis_c,
            ThermalState14::Serious => self.serious_at_c - self.hysteresis_c,
            ThermalState14::Critical => self.critical_at_c - self.hysteresis_c,
        }
    }

    /// Feed a temperature sample; returns the
    /// state after the sample.
    pub fn sample(&mut self, temp_c: f64, now_ms: u64) -> ThermalState14 {
        self.samples += 1;
        self.peak_c = self.peak_c.max(temp_c);
        if let Some(last) = self.last_sample_ms {
            let elapsed = now_ms.saturating_sub(last);
            *self.time_in_state_ms.entry(self.state).or_insert(0) += elapsed;
        } else {
            self.state_since_ms = now_ms;
        }
        self.last_sample_ms = Some(now_ms);
        let raw = self.raw_state(temp_c);
        if raw > self.state {
            self.state = raw;
            self.state_since_ms = now_ms;
            self.transitions += 1;
        } else if raw < self.state && temp_c < self.exit_threshold(self.state) {
            self.state = raw;
            self.state_since_ms = now_ms;
            self.transitions += 1;
        }
        self.state
    }

    pub fn state(&self) -> ThermalState14 {
        self.state
    }

    pub fn advice(&self) -> ThermalAdvice14 {
        thermal_advice14(self.state)
    }

    /// Milliseconds spent in a state (samples
    /// attribute the gap since the previous
    /// sample to the state then in effect).
    pub fn time_in_state_ms(&self, state: ThermalState14) -> u64 {
        self.time_in_state_ms.get(&state).copied().unwrap_or(0)
    }

    /// Whether the current state has lasted at
    /// least `duration_ms` (sustained-critical
    /// alerting).
    pub fn sustained_for(&self, now_ms: u64, duration_ms: u64) -> bool {
        now_ms.saturating_sub(self.state_since_ms) >= duration_ms
    }

    pub fn state_since_ms(&self) -> u64 {
        self.state_since_ms
    }
}

// ---------------------------------------------------------------------
// Frame pacing
// ---------------------------------------------------------------------

/// Frame-time analysis against a refresh budget
/// (e.g. 16.7 ms at 60 Hz, 8.3 ms at 120 Hz).
/// A hitch is a frame longer than twice the
/// budget; dropped frames count whole budgets
/// missed inside a long frame.
#[derive(Debug, Clone)]
pub struct FramePacing14 {
    budget_ms: f64,
    frame_times_ms: Vec<f64>,
    pub hitches: u64,
    pub dropped_frames: u64,
    pub worst_ms: f64,
}

impl FramePacing14 {
    pub fn new(budget_ms: f64) -> Self {
        Self {
            budget_ms: budget_ms.max(0.1),
            frame_times_ms: Vec::new(),
            hitches: 0,
            dropped_frames: 0,
            worst_ms: 0.0,
        }
    }

    /// Record one frame duration. Returns true
    /// when the frame hitched.
    pub fn record_frame(&mut self, duration_ms: f64) -> bool {
        self.frame_times_ms.push(duration_ms);
        self.worst_ms = self.worst_ms.max(duration_ms);
        // The frame lands on the vsync at or
        // after its duration; every earlier vsync
        // in between dropped a frame.
        let vsyncs = (duration_ms / self.budget_ms).ceil() as u64;
        if vsyncs > 1 {
            self.dropped_frames += vsyncs - 1;
        }
        let hitched = duration_ms > 2.0 * self.budget_ms;
        if hitched {
            self.hitches += 1;
        }
        hitched
    }

    pub fn frames(&self) -> usize {
        self.frame_times_ms.len()
    }

    pub fn average_ms(&self) -> f64 {
        if self.frame_times_ms.is_empty() {
            return 0.0;
        }
        self.frame_times_ms.iter().sum::<f64>() / self.frame_times_ms.len() as f64
    }

    /// Nearest-rank percentile frame time
    /// (percent in 0..=100).
    pub fn percentile_ms(&self, percent: f64) -> f64 {
        if self.frame_times_ms.is_empty() {
            return 0.0;
        }
        let mut sorted = self.frame_times_ms.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let rank = (percent / 100.0 * sorted.len() as f64).ceil() as usize;
        let index = rank.saturating_sub(1).min(sorted.len() - 1);
        sorted[index]
    }

    /// Fraction of frames that hitched, 0..=1.
    pub fn hitch_ratio(&self) -> f64 {
        if self.frame_times_ms.is_empty() {
            return 0.0;
        }
        self.hitches as f64 / self.frame_times_ms.len() as f64
    }

    /// Effective frames per second over the
    /// recorded frames.
    pub fn effective_fps(&self) -> f64 {
        let average = self.average_ms();
        if average <= 0.0 {
            return 0.0;
        }
        1000.0 / average
    }

    /// Frames that met the budget (one vsync).
    pub fn on_time_frames(&self) -> usize {
        self.frame_times_ms
            .iter()
            .filter(|t| **t <= self.budget_ms)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(process: &str, frame: &str, duration_ms: u64, at_ms: u64) -> HangReport14 {
        HangReport14 {
            process: process.to_string(),
            duration_ms,
            top_frame: frame.to_string(),
            at_ms,
        }
    }

    #[test]
    fn hang_buckets_by_duration() {
        assert_eq!(hang_bucket14(100), HangBucket14::Hitch);
        assert_eq!(hang_bucket14(250), HangBucket14::Minor);
        assert_eq!(hang_bucket14(2_000), HangBucket14::Major);
        assert_eq!(hang_bucket14(10_000), HangBucket14::Severe);
    }

    #[test]
    fn hang_clusters_rank_worst_offenders() {
        let mut agg = HangAggregator14::new();
        agg.add(report("App", "layout", 3_000, 0));
        agg.add(report("App", "layout", 1_000, 60_000));
        agg.add(report("App", "network", 500, 120_000));
        agg.add(report("Other", "layout", 9_000, 180_000));
        assert_eq!(agg.total_reports, 4);
        assert_eq!(agg.cluster_count(), 3);
        let worst = agg.worst_offenders(2);
        assert_eq!(worst[0].process, "Other");
        assert_eq!(worst[0].total_ms, 9_000);
        assert_eq!(worst[1].top_frame, "layout");
        assert_eq!(worst[1].count, 2);
        assert_eq!(worst[1].average_ms(), 2_000);
        assert_eq!(worst[1].max_ms, 3_000);
    }

    #[test]
    fn hang_bucket_counts_are_exact_per_report() {
        let mut agg = HangAggregator14::new();
        agg.add(report("App", "a", 100, 0));
        agg.add(report("App", "a", 300, 1));
        agg.add(report("App", "a", 5_000, 2));
        agg.add(report("App", "a", 20_000, 3));
        agg.add(report("App", "a", 20_000, 4));
        assert_eq!(
            agg.bucket_counts(),
            vec![
                (HangBucket14::Hitch, 1),
                (HangBucket14::Minor, 1),
                (HangBucket14::Major, 1),
                (HangBucket14::Severe, 2),
            ]
        );
    }

    #[test]
    fn hang_rate_and_time_percent() {
        let mut agg = HangAggregator14::new();
        agg.add(report("App", "a", 1_000, 0));
        agg.add(report("App", "a", 1_000, 3_600_000));
        // Two hangs over one hour.
        assert!((agg.hangs_per_hour() - 2.0).abs() < 0.01);
        // 2 s hung of 3600 s.
        assert!(agg.hang_time_percent() < 0.1);
        assert!(agg.hang_time_percent() > 0.0);
    }

    #[test]
    fn thermal_escalates_immediately_and_hysteresis_holds() {
        let mut monitor = ThermalMonitor14::new(38.0, 42.0, 46.0, 2.0);
        assert_eq!(monitor.sample(30.0, 0), ThermalState14::Nominal);
        assert_eq!(monitor.sample(39.0, 1_000), ThermalState14::Fair);
        assert_eq!(monitor.sample(43.0, 2_000), ThermalState14::Serious);
        // 41 C is below the serious threshold but
        // above its exit line (40): stays Serious.
        assert_eq!(monitor.sample(41.0, 3_000), ThermalState14::Serious);
        // 39.5 C crosses the exit line: Fair.
        assert_eq!(monitor.sample(39.5, 4_000), ThermalState14::Fair);
        assert_eq!(monitor.transitions, 3);
        assert_eq!(monitor.peak_c, 43.0);
        assert_eq!(monitor.time_in_state_ms(ThermalState14::Fair), 1_000);
        assert_eq!(monitor.time_in_state_ms(ThermalState14::Serious), 2_000);
    }

    #[test]
    fn thermal_critical_sustained_and_advice() {
        let mut monitor = ThermalMonitor14::new(38.0, 42.0, 46.0, 2.0);
        monitor.sample(47.0, 10_000);
        assert_eq!(monitor.state(), ThermalState14::Critical);
        assert!(!monitor.sustained_for(20_000, 60_000));
        assert!(monitor.sustained_for(70_000, 60_000));
        let advice = monitor.advice();
        assert_eq!(advice.max_fps, 15);
        assert!(advice.defer_background);
        assert_eq!(thermal_advice14(ThermalState14::Nominal).max_fps, 120);
    }

    #[test]
    fn frame_pacing_hitches_and_drops() {
        let mut pacing = FramePacing14::new(16.7);
        assert!(!pacing.record_frame(16.0));
        // 20 ms misses one vsync but is no hitch.
        assert!(!pacing.record_frame(20.0));
        // 50 ms lands on the third vsync: two
        // dropped frames and a hitch.
        assert!(pacing.record_frame(50.0));
        assert_eq!(pacing.hitches, 1);
        assert_eq!(pacing.dropped_frames, 3);
        assert_eq!(pacing.on_time_frames(), 1);
        assert_eq!(pacing.worst_ms, 50.0);
        assert!((pacing.hitch_ratio() - 1.0 / 3.0).abs() < 0.01);
    }

    #[test]
    fn frame_pacing_percentiles_and_fps() {
        let mut pacing = FramePacing14::new(16.7);
        for i in 1..=100 {
            pacing.record_frame(i as f64);
        }
        assert_eq!(pacing.percentile_ms(50.0), 50.0);
        assert_eq!(pacing.percentile_ms(95.0), 95.0);
        assert_eq!(pacing.percentile_ms(100.0), 100.0);
        assert!((pacing.average_ms() - 50.5).abs() < 0.01);
        assert!((pacing.effective_fps() - 1000.0 / 50.5).abs() < 0.1);
    }

    #[test]
    fn frame_pacing_empty_is_zero() {
        let pacing = FramePacing14::new(8.3);
        assert_eq!(pacing.average_ms(), 0.0);
        assert_eq!(pacing.percentile_ms(99.0), 0.0);
        assert_eq!(pacing.hitch_ratio(), 0.0);
        assert_eq!(pacing.effective_fps(), 0.0);
    }
}
