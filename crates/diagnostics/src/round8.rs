//! Diagnostics round 8 (Milestone 96): hang detection
//! from main-thread samples (the MXHangDiagnostic
//! shape: a watchdog samples the main thread, and a
//! run of busy samples past the hang threshold becomes
//! one hang report with a frame histogram and a
//! classification), and energy accounting per
//! subsystem (the MXEnergyDiagnostic shape: activity
//! counters priced in microjoules, an energy-impact
//! score, and budget warnings naming the top
//! contributor). Round 7 accounted disk writes;
//! this round accounts time and energy. Clocks are
//! caller-driven so tests are deterministic.

use std::collections::BTreeMap;

// ---------------------------------------------------------------------
// Hang detection
// ---------------------------------------------------------------------

/// What the main thread was doing in one sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadState8 {
    /// Waiting in the run loop: responsive.
    Idle,
    /// Executing app code.
    Running,
    /// Blocked acquiring a lock.
    BlockedOnLock,
    /// Blocked in a synchronous file or network call.
    BlockedOnIo,
}

/// One main-thread sample.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MainSample8 {
    pub at_ms: u64,
    pub state: ThreadState8,
    /// The top frame (symbol or address label).
    pub top_frame: String,
}

/// How a hang classifies from its samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HangKind8 {
    /// The same frame dominates: a busy loop or one
    /// long computation.
    BusyLoop,
    /// Mostly blocked on a lock: contention or a
    /// deadlock.
    LockContention,
    /// Mostly blocked on synchronous IO.
    SyncIo,
    /// Mixed running samples: a long task spread over
    /// frames.
    LongTask,
}

/// One detected hang.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HangReport8 {
    pub started_ms: u64,
    pub ended_ms: u64,
    pub duration_ms: u64,
    pub samples: usize,
    pub kind: HangKind8,
    /// Top frames by sample count, descending.
    pub frame_histogram: Vec<(String, usize)>,
    /// The frame the hang spent the most samples in.
    pub dominant_frame: String,
}

/// The default hang threshold: 250 ms of continuous
/// main-thread busyness.
pub const DEFAULT_HANG_THRESHOLD_MS8: u64 = 250;

/// A hang detector over a sample stream. A hang opens
/// when busy samples span at least the threshold with
/// no idle sample in between, and closes at the
/// first idle sample (or when `finish8` flushes).
/// Samples must arrive in time order; out-of-order
/// samples are refused.
#[derive(Debug)]
pub struct HangDetector8 {
    threshold_ms: u64,
    last_at_ms: Option<u64>,
    run: Vec<MainSample8>,
    reports: Vec<HangReport8>,
    samples_seen: u64,
    idle_samples: u64,
}

impl HangDetector8 {
    pub fn new(threshold_ms: u64) -> Self {
        Self {
            threshold_ms,
            last_at_ms: None,
            run: Vec::new(),
            reports: Vec::new(),
            samples_seen: 0,
            idle_samples: 0,
        }
    }

    pub fn reports8(&self) -> &[HangReport8] {
        &self.reports
    }

    pub fn samples_seen8(&self) -> u64 {
        self.samples_seen
    }

    pub fn idle_samples8(&self) -> u64 {
        self.idle_samples
    }

    /// Whether the current busy run has crossed the
    /// threshold (a hang is in progress).
    pub fn hang_in_progress8(&self) -> bool {
        match (self.run.first(), self.run.last()) {
            (Some(first), Some(last)) => {
                last.at_ms.saturating_sub(first.at_ms) >= self.threshold_ms
            }
            _ => false,
        }
    }

    /// Feed one sample. Returns a report when this
    /// sample closed a hang. Out-of-order samples
    /// return an error string.
    pub fn sample8(&mut self, sample: MainSample8) -> Result<Option<HangReport8>, String> {
        if let Some(last) = self.last_at_ms {
            if sample.at_ms < last {
                return Err(format!(
                    "sample at {}ms arrived after {}ms",
                    sample.at_ms, last
                ));
            }
        }
        self.last_at_ms = Some(sample.at_ms);
        self.samples_seen += 1;
        if sample.state == ThreadState8::Idle {
            self.idle_samples += 1;
            return Ok(self.close_run8(sample.at_ms));
        }
        self.run.push(sample);
        Ok(None)
    }

    /// Flush at end of stream: close any open run at
    /// `now_ms`.
    pub fn finish8(&mut self, now_ms: u64) -> Option<HangReport8> {
        self.close_run8(now_ms)
    }

    fn close_run8(&mut self, ended_ms: u64) -> Option<HangReport8> {
        let run = std::mem::take(&mut self.run);
        let (first, last) = (run.first()?, run.last()?);
        let duration = ended_ms.saturating_sub(first.at_ms);
        if last.at_ms.saturating_sub(first.at_ms) < self.threshold_ms {
            return None;
        }
        let mut histogram: BTreeMap<String, usize> = BTreeMap::new();
        let mut locks = 0usize;
        let mut io = 0usize;
        for sample in &run {
            *histogram.entry(sample.top_frame.clone()).or_insert(0) += 1;
            match sample.state {
                ThreadState8::BlockedOnLock => locks += 1,
                ThreadState8::BlockedOnIo => io += 1,
                _ => {}
            }
        }
        let mut frame_histogram: Vec<(String, usize)> = histogram.into_iter().collect();
        frame_histogram.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let dominant_frame = frame_histogram[0].0.clone();
        let dominant_share = frame_histogram[0].1 * 2 > run.len();
        let kind = if locks * 2 > run.len() {
            HangKind8::LockContention
        } else if io * 2 > run.len() {
            HangKind8::SyncIo
        } else if dominant_share {
            HangKind8::BusyLoop
        } else {
            HangKind8::LongTask
        };
        let report = HangReport8 {
            started_ms: first.at_ms,
            ended_ms,
            duration_ms: duration,
            samples: run.len(),
            kind,
            frame_histogram,
            dominant_frame,
        };
        self.reports.push(report.clone());
        Some(report)
    }
}

// ---------------------------------------------------------------------
// Energy accounting
// ---------------------------------------------------------------------

/// A subsystem that spends energy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Subsystem8 {
    Cpu,
    Gpu,
    Network,
    Location,
    Audio,
    Display,
}

/// Activity counters for one interval.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Activity8 {
    pub cpu_ms: u64,
    pub gpu_ms: u64,
    pub network_bytes: u64,
    pub location_fixes: u64,
    pub audio_seconds: u64,
    pub display_seconds: u64,
}

/// Microjoules per unit of activity. Fixed-point
/// constants in the shape of a power model: CPU and
/// GPU time dominate, network bytes are cheap per
/// byte but radio wakeups are folded into the byte
/// price, a location fix is a GPS burst.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnergyCosts8 {
    pub cpu_uj_per_ms: u64,
    pub gpu_uj_per_ms: u64,
    pub network_uj_per_kb: u64,
    pub location_uj_per_fix: u64,
    pub audio_uj_per_second: u64,
    pub display_uj_per_second: u64,
}

impl Default for EnergyCosts8 {
    fn default() -> Self {
        Self {
            cpu_uj_per_ms: 900,
            gpu_uj_per_ms: 1_400,
            network_uj_per_kb: 60,
            location_uj_per_fix: 45_000,
            audio_uj_per_second: 8_000,
            display_uj_per_second: 25_000,
        }
    }
}

/// Energy spent per subsystem in one interval.
pub fn energy_by_subsystem8(activity: &Activity8, costs: &EnergyCosts8) -> Vec<(Subsystem8, u64)> {
    vec![
        (Subsystem8::Cpu, activity.cpu_ms * costs.cpu_uj_per_ms),
        (Subsystem8::Gpu, activity.gpu_ms * costs.gpu_uj_per_ms),
        (
            Subsystem8::Network,
            activity.network_bytes / 1024 * costs.network_uj_per_kb,
        ),
        (
            Subsystem8::Location,
            activity.location_fixes * costs.location_uj_per_fix,
        ),
        (
            Subsystem8::Audio,
            activity.audio_seconds * costs.audio_uj_per_second,
        ),
        (
            Subsystem8::Display,
            activity.display_seconds * costs.display_uj_per_second,
        ),
    ]
}

/// The energy impact score: total microjoules over
/// the interval mapped onto a 0..=20 scale where 20
/// is a full-power draw of 2 W sustained (the Xcode
/// energy-impact shape). Intervals of zero length
/// score 0.
pub fn energy_impact8(total_uj: u64, interval_ms: u64) -> u32 {
    if interval_ms == 0 {
        return 0;
    }
    // Average power in microwatts: uJ per second.
    let power_uw = total_uj.saturating_mul(1000) / interval_ms;
    // 2 W = 2_000_000 uW maps to 20.
    ((power_uw * 20) / 2_000_000).min(20) as u32
}

/// A budget warning for one subsystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnergyWarning8 {
    pub subsystem: Subsystem8,
    pub spent_uj: u64,
    pub budget_uj: u64,
    /// Permille of budget spent (1000 = at budget).
    pub permille: u64,
}

/// The energy ledger: accumulates activity over
/// intervals, totals energy per subsystem, scores
/// impact, and warns when a subsystem crosses its
/// budget.
#[derive(Debug)]
pub struct EnergyLedger8 {
    costs: EnergyCosts8,
    totals: BTreeMap<Subsystem8, u64>,
    budgets: BTreeMap<Subsystem8, u64>,
    intervals: u64,
    total_interval_ms: u64,
}

impl EnergyLedger8 {
    pub fn new(costs: EnergyCosts8) -> Self {
        Self {
            costs,
            totals: BTreeMap::new(),
            budgets: BTreeMap::new(),
            intervals: 0,
            total_interval_ms: 0,
        }
    }

    pub fn set_budget8(&mut self, subsystem: Subsystem8, budget_uj: u64) {
        self.budgets.insert(subsystem, budget_uj);
    }

    /// Record one interval of activity; returns the
    /// warnings this interval newly triggers (a
    /// subsystem warns once per crossing: while it
    /// stays over budget it does not re-warn until it
    /// has been under again, which totals never do,
    /// so each subsystem warns at most once).
    pub fn record8(&mut self, activity: &Activity8, interval_ms: u64) -> Vec<EnergyWarning8> {
        self.intervals += 1;
        self.total_interval_ms += interval_ms;
        let mut warnings = Vec::new();
        for (subsystem, uj) in energy_by_subsystem8(activity, &self.costs) {
            let before = self.totals.get(&subsystem).copied().unwrap_or(0);
            let after = before + uj;
            self.totals.insert(subsystem, after);
            if let Some(budget) = self.budgets.get(&subsystem).copied() {
                if before < budget && after >= budget {
                    warnings.push(EnergyWarning8 {
                        subsystem,
                        spent_uj: after,
                        budget_uj: budget,
                        permille: after * 1000 / budget.max(1),
                    });
                }
            }
        }
        warnings
    }

    pub fn total_uj8(&self) -> u64 {
        self.totals.values().sum()
    }

    pub fn subsystem_uj8(&self, subsystem: Subsystem8) -> u64 {
        self.totals.get(&subsystem).copied().unwrap_or(0)
    }

    pub fn intervals8(&self) -> u64 {
        self.intervals
    }

    /// The subsystem that spent the most, with its
    /// total.
    pub fn top_contributor8(&self) -> Option<(Subsystem8, u64)> {
        self.totals
            .iter()
            .max_by_key(|(_, uj)| **uj)
            .map(|(s, uj)| (*s, *uj))
    }

    /// Subsystems ranked by spend, descending.
    pub fn ranking8(&self) -> Vec<(Subsystem8, u64)> {
        let mut ranked: Vec<(Subsystem8, u64)> =
            self.totals.iter().map(|(s, uj)| (*s, *uj)).collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        ranked
    }

    /// The ledger's overall energy impact score.
    pub fn impact8(&self) -> u32 {
        energy_impact8(self.total_uj8(), self.total_interval_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(at_ms: u64, state: ThreadState8, frame: &str) -> MainSample8 {
        MainSample8 {
            at_ms,
            state,
            top_frame: frame.to_string(),
        }
    }

    #[test]
    fn short_busy_run_is_not_a_hang() {
        let mut detector = HangDetector8::new(250);
        detector.sample8(sample(0, ThreadState8::Running, "work")).unwrap();
        detector
            .sample8(sample(100, ThreadState8::Running, "work"))
            .unwrap();
        let closed = detector
            .sample8(sample(200, ThreadState8::Idle, "runloop"))
            .unwrap();
        assert!(closed.is_none());
        assert!(detector.reports8().is_empty());
        assert_eq!(detector.samples_seen8(), 3);
        assert_eq!(detector.idle_samples8(), 1);
    }

    #[test]
    fn busy_loop_hang_reports_histogram() {
        let mut detector = HangDetector8::new(250);
        for i in 0..6 {
            detector
                .sample8(sample(i * 60, ThreadState8::Running, "spin"))
                .unwrap();
        }
        detector
            .sample8(sample(360, ThreadState8::Running, "other"))
            .unwrap();
        assert!(detector.hang_in_progress8());
        let report = detector
            .sample8(sample(400, ThreadState8::Idle, "runloop"))
            .unwrap()
            .unwrap();
        assert_eq!(report.started_ms, 0);
        assert_eq!(report.ended_ms, 400);
        assert_eq!(report.duration_ms, 400);
        assert_eq!(report.samples, 7);
        assert_eq!(report.kind, HangKind8::BusyLoop);
        assert_eq!(report.dominant_frame, "spin");
        assert_eq!(report.frame_histogram[0], ("spin".to_string(), 6));
        assert_eq!(detector.reports8().len(), 1);
    }

    #[test]
    fn lock_and_io_hangs_classify() {
        let mut detector = HangDetector8::new(100);
        for i in 0..4 {
            detector
                .sample8(sample(i * 50, ThreadState8::BlockedOnLock, "lock"))
                .unwrap();
        }
        let report = detector.finish8(200).unwrap();
        assert_eq!(report.kind, HangKind8::LockContention);
        assert_eq!(report.samples, 4);

        let mut detector = HangDetector8::new(100);
        for i in 0..4 {
            detector
                .sample8(sample(i * 50, ThreadState8::BlockedOnIo, "read"))
                .unwrap();
        }
        detector
            .sample8(sample(200, ThreadState8::Running, "parse"))
            .unwrap();
        let report = detector.finish8(250).unwrap();
        assert_eq!(report.kind, HangKind8::SyncIo);
    }

    #[test]
    fn long_task_and_ordering() {
        let mut detector = HangDetector8::new(100);
        for (i, frame) in ["a", "b", "c", "d"].iter().enumerate() {
            detector
                .sample8(sample(i as u64 * 50, ThreadState8::Running, frame))
                .unwrap();
        }
        let report = detector.finish8(200).unwrap();
        assert_eq!(report.kind, HangKind8::LongTask);
        assert_eq!(report.frame_histogram.len(), 4);
        // Out-of-order samples refuse.
        assert!(detector
            .sample8(sample(140, ThreadState8::Running, "a"))
            .is_err());
    }

    #[test]
    fn energy_prices_activity() {
        let costs = EnergyCosts8::default();
        let activity = Activity8 {
            cpu_ms: 1000,
            gpu_ms: 0,
            network_bytes: 10 * 1024,
            location_fixes: 2,
            audio_seconds: 0,
            display_seconds: 60,
        };
        let by = energy_by_subsystem8(&activity, &costs);
        let get = |s: Subsystem8| by.iter().find(|(k, _)| *k == s).unwrap().1;
        assert_eq!(get(Subsystem8::Cpu), 900_000);
        assert_eq!(get(Subsystem8::Network), 600);
        assert_eq!(get(Subsystem8::Location), 90_000);
        assert_eq!(get(Subsystem8::Display), 1_500_000);
    }

    #[test]
    fn energy_impact_scale() {
        // 2 W sustained for 1 s = 2_000_000 uJ -> 20.
        assert_eq!(energy_impact8(2_000_000, 1000), 20);
        // 0.5 W -> 5.
        assert_eq!(energy_impact8(500_000, 1000), 5);
        // Past full power clamps.
        assert_eq!(energy_impact8(50_000_000, 1000), 20);
        assert_eq!(energy_impact8(1000, 0), 0);
        assert_eq!(energy_impact8(0, 1000), 0);
    }

    #[test]
    fn ledger_warns_once_per_crossing() {
        let mut ledger = EnergyLedger8::new(EnergyCosts8::default());
        ledger.set_budget8(Subsystem8::Cpu, 1_000_000);
        let busy = Activity8 {
            cpu_ms: 1000,
            ..Default::default()
        };
        let warnings = ledger.record8(&busy, 1000);
        assert!(warnings.is_empty()); // 900_000 < budget
        let warnings = ledger.record8(&busy, 1000);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].subsystem, Subsystem8::Cpu);
        assert_eq!(warnings[0].spent_uj, 1_800_000);
        assert_eq!(warnings[0].permille, 1800);
        // Still over: no second warning.
        assert!(ledger.record8(&busy, 1000).is_empty());
        assert_eq!(ledger.intervals8(), 3);
        assert_eq!(ledger.total_uj8(), 2_700_000);
        assert_eq!(
            ledger.top_contributor8(),
            Some((Subsystem8::Cpu, 2_700_000))
        );
        // 2.7 J over 3 s = 0.9 W -> impact 9.
        assert_eq!(ledger.impact8(), 9);
        let ranking = ledger.ranking8();
        assert_eq!(ranking[0].0, Subsystem8::Cpu);
    }
}
