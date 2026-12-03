//! Diagnostics round 6 (Milestone 88): watchdog
//! hang detection and memory-pressure escalation.
//! A heartbeat watchdog watches a thread that must
//! beat on an interval: a beat arriving past the
//! hang threshold records a hang with its missed
//! beats, attributed to the signpost interval that
//! covered the missed deadline, and a gap past the
//! kill threshold escalates to a kill
//! recommendation, the way the iOS watchdog
//! terminates an app whose main thread stops
//! responding. Round 3 detected hangs after the
//! fact from completed intervals; the watchdog
//! detects them as they happen. A pressure
//! escalator wraps the round 4 coalescer: repeated
//! warning events inside a window escalate to
//! critical, each delivered event drives a
//! resident-set purge at its effective level, and a
//! quiet period recovers the level to normal.

use crate::round4::{PressureCoalescer4, PressureLevel4, PurgeReport4, ResidentSet4};
use crate::SignpostInterval;

// ---------------------------------------------------------------------
// Heartbeat watchdog
// ---------------------------------------------------------------------

/// How bad a watchdog hang is: a hang is recorded;
/// past the kill threshold the watchdog recommends
/// termination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HangSeverity6 {
    Hang,
    KillRecommended,
}

/// One hang the watchdog caught: the beat was due at
/// `due_ns`, arrived (or is still missing) at
/// `detected_ns`, `missed_beats` whole intervals
/// went by, and `attributed_to` names the signpost
/// interval covering the due time when one is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchdogHang6 {
    pub due_ns: u64,
    pub detected_ns: u64,
    pub duration_ns: u64,
    pub missed_beats: u64,
    pub severity: HangSeverity6,
    pub attributed_to: Option<&'static str>,
    pub recovered: bool,
}

/// Watches one thread's heartbeat. The thread calls
/// `beat` every `beat_interval_ns`; a gap longer
/// than `hang_threshold_ns` is a hang, and longer
/// than `kill_threshold_ns` recommends a kill.
/// Completed signpost intervals noted through
/// `note_interval` give hang attribution.
pub struct Watchdog6 {
    beat_interval_ns: u64,
    hang_threshold_ns: u64,
    kill_threshold_ns: u64,
    last_beat_ns: Option<u64>,
    beats: u64,
    hangs: Vec<WatchdogHang6>,
    intervals: Vec<SignpostInterval>,
    open_hang: Option<usize>,
}

impl Watchdog6 {
    pub fn new(beat_interval_ns: u64, hang_threshold_ns: u64, kill_threshold_ns: u64) -> Self {
        Self {
            beat_interval_ns: beat_interval_ns.max(1),
            hang_threshold_ns,
            kill_threshold_ns: kill_threshold_ns.max(hang_threshold_ns),
            last_beat_ns: None,
            beats: 0,
            hangs: Vec::new(),
            intervals: Vec::new(),
            open_hang: None,
        }
    }

    pub fn beats(&self) -> u64 {
        self.beats
    }

    pub fn hangs(&self) -> &[WatchdogHang6] {
        &self.hangs
    }

    pub fn note_interval(&mut self, interval: SignpostInterval) {
        self.intervals.push(interval);
    }

    fn attribute(&self, due_ns: u64) -> Option<&'static str> {
        // The innermost interval covering the due time:
        // latest begin among those covering it.
        self.intervals
            .iter()
            .filter(|interval| interval.begin_ns <= due_ns && due_ns < interval.end_ns)
            .max_by_key(|interval| interval.begin_ns)
            .map(|interval| interval.name)
    }

    fn record_hang(&mut self, due_ns: u64, now_ns: u64, recovered: bool) -> WatchdogHang6 {
        let duration_ns = now_ns.saturating_sub(due_ns);
        let hang = WatchdogHang6 {
            due_ns,
            detected_ns: now_ns,
            duration_ns,
            missed_beats: duration_ns / self.beat_interval_ns,
            severity: if duration_ns >= self.kill_threshold_ns {
                HangSeverity6::KillRecommended
            } else {
                HangSeverity6::Hang
            },
            attributed_to: self.attribute(due_ns),
            recovered,
        };
        self.hangs.push(hang.clone());
        hang
    }

    /// Record a heartbeat. Returns the hang this beat
    /// closed when the gap since the previous beat
    /// passed the hang threshold.
    pub fn beat(&mut self, now_ns: u64) -> Option<WatchdogHang6> {
        self.beats += 1;
        let closed = match self.last_beat_ns {
            Some(last) => {
                let due = last.saturating_add(self.beat_interval_ns);
                if now_ns.saturating_sub(last) > self.hang_threshold_ns {
                    if let Some(open_index) = self.open_hang.take() {
                        // check() already opened this hang;
                        // close it with the final duration.
                        let duration_ns = now_ns.saturating_sub(due);
                        let hang = &mut self.hangs[open_index];
                        hang.detected_ns = now_ns;
                        hang.duration_ns = duration_ns;
                        hang.missed_beats = duration_ns / self.beat_interval_ns;
                        hang.severity = if duration_ns >= self.kill_threshold_ns {
                            HangSeverity6::KillRecommended
                        } else {
                            HangSeverity6::Hang
                        };
                        hang.recovered = true;
                        Some(hang.clone())
                    } else {
                        Some(self.record_hang(due, now_ns, true))
                    }
                } else {
                    self.open_hang = None;
                    None
                }
            }
            None => None,
        };
        self.last_beat_ns = Some(now_ns);
        closed
    }

    /// Poll without a beat: reports an in-progress
    /// hang once the threshold passes, and keeps
    /// reporting the same hang (updated) while the
    /// beat stays missing. Returns `None` while the
    /// thread is within its threshold.
    pub fn check(&mut self, now_ns: u64) -> Option<WatchdogHang6> {
        let last = self.last_beat_ns?;
        let due = last.saturating_add(self.beat_interval_ns);
        if now_ns.saturating_sub(last) <= self.hang_threshold_ns {
            return None;
        }
        if let Some(open_index) = self.open_hang {
            let duration_ns = now_ns.saturating_sub(due);
            let hang = &mut self.hangs[open_index];
            hang.detected_ns = now_ns;
            hang.duration_ns = duration_ns;
            hang.missed_beats = duration_ns / self.beat_interval_ns;
            hang.severity = if duration_ns >= self.kill_threshold_ns {
                HangSeverity6::KillRecommended
            } else {
                HangSeverity6::Hang
            };
            return Some(hang.clone());
        }
        let hang = self.record_hang(due, now_ns, false);
        self.open_hang = Some(self.hangs.len() - 1);
        Some(hang)
    }

    pub fn is_hung(&self, now_ns: u64) -> bool {
        match self.last_beat_ns {
            Some(last) => now_ns.saturating_sub(last) > self.hang_threshold_ns,
            None => false,
        }
    }
}

/// Aggregated watchdog numbers for a report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchdogSummary6 {
    pub beats: u64,
    pub hangs: u64,
    pub kill_recommendations: u64,
    pub total_hang_ns: u64,
    pub worst_hang_ns: u64,
    /// (interval name, hang count) for attributed
    /// hangs, most hangs first.
    pub attributed: Vec<(&'static str, u64)>,
}

pub fn watchdog_summary6(watchdog: &Watchdog6) -> WatchdogSummary6 {
    let mut attributed: Vec<(&'static str, u64)> = Vec::new();
    let mut total_hang_ns = 0u64;
    let mut worst_hang_ns = 0u64;
    let mut kill_recommendations = 0u64;
    for hang in watchdog.hangs() {
        total_hang_ns = total_hang_ns.saturating_add(hang.duration_ns);
        worst_hang_ns = worst_hang_ns.max(hang.duration_ns);
        if hang.severity == HangSeverity6::KillRecommended {
            kill_recommendations += 1;
        }
        if let Some(name) = hang.attributed_to {
            match attributed.iter_mut().find(|(n, _)| *n == name) {
                Some((_, count)) => *count += 1,
                None => attributed.push((name, 1)),
            }
        }
    }
    attributed.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    WatchdogSummary6 {
        beats: watchdog.beats(),
        hangs: watchdog.hangs().len() as u64,
        kill_recommendations,
        total_hang_ns,
        worst_hang_ns,
        attributed,
    }
}

// ---------------------------------------------------------------------
// Pressure escalation
// ---------------------------------------------------------------------

/// What the escalator decided at one poll: a purge
/// at the effective level, or recovery to normal
/// after a quiet period.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PressureAction6 {
    Purge {
        level: PressureLevel4,
        escalated: bool,
        folded: u64,
        report: PurgeReport4,
        at_ms: u64,
    },
    Recovered {
        at_ms: u64,
    },
}

/// Pressure policy over the round 4 coalescer and
/// resident set. Posts coalesce inside the window;
/// each delivered event purges at its level, except
/// that `escalate_after` warning-or-higher events
/// inside `escalate_window_ms` escalate the
/// delivered level to critical. When no post
/// arrives for `recovery_quiet_ms`, the level
/// recovers to normal.
pub struct PressureEscalator6 {
    coalescer: PressureCoalescer4,
    resident: ResidentSet4,
    escalate_after: u64,
    escalate_window_ms: u64,
    recovery_quiet_ms: u64,
    recent_events: Vec<(u64, PressureLevel4)>,
    current_level: PressureLevel4,
    last_post_ms: Option<u64>,
    delivered_events: u64,
    escalations: u64,
}

impl PressureEscalator6 {
    pub fn new(
        coalesce_window_ms: u64,
        escalate_after: u64,
        escalate_window_ms: u64,
        recovery_quiet_ms: u64,
    ) -> Self {
        Self {
            coalescer: PressureCoalescer4::new(coalesce_window_ms),
            resident: ResidentSet4::new(),
            escalate_after: escalate_after.max(1),
            escalate_window_ms,
            recovery_quiet_ms,
            recent_events: Vec::new(),
            current_level: PressureLevel4::Normal,
            last_post_ms: None,
            delivered_events: 0,
            escalations: 0,
        }
    }

    pub fn resident_mut(&mut self) -> &mut ResidentSet4 {
        &mut self.resident
    }

    pub fn resident(&self) -> &ResidentSet4 {
        &self.resident
    }

    pub fn current_level(&self) -> PressureLevel4 {
        self.current_level
    }

    pub fn delivered_events(&self) -> u64 {
        self.delivered_events
    }

    pub fn escalations(&self) -> u64 {
        self.escalations
    }

    pub fn post(&mut self, level: PressureLevel4, now_ms: u64) {
        self.last_post_ms = Some(now_ms);
        self.coalescer.post(level, now_ms);
    }

    fn warnings_in_window(&self, now_ms: u64) -> u64 {
        let window_start = now_ms.saturating_sub(self.escalate_window_ms);
        self.recent_events
            .iter()
            .filter(|(at, level)| *at >= window_start && *level >= PressureLevel4::Warning)
            .count() as u64
    }

    /// Poll the coalescer and the recovery clock.
    /// Returns the actions taken at `now_ms`.
    pub fn poll(&mut self, now_ms: u64) -> Vec<PressureAction6> {
        let mut actions = Vec::new();
        if let Some(event) = self.coalescer.poll(now_ms) {
            self.delivered_events += 1;
            self.recent_events.push((now_ms, event.level));
            let mut effective = event.level;
            let mut escalated = false;
            if event.level == PressureLevel4::Warning
                && self.warnings_in_window(now_ms) >= self.escalate_after
            {
                effective = PressureLevel4::Critical;
                escalated = true;
                self.escalations += 1;
            }
            self.current_level = effective;
            let report = self.resident.purge(effective);
            actions.push(PressureAction6::Purge {
                level: effective,
                escalated,
                folded: event.folded,
                report,
                at_ms: now_ms,
            });
        }
        if self.current_level != PressureLevel4::Normal {
            if let Some(last_post) = self.last_post_ms {
                if now_ms.saturating_sub(last_post) >= self.recovery_quiet_ms
                    && !self.coalescer.has_pending()
                {
                    self.current_level = PressureLevel4::Normal;
                    self.recent_events.clear();
                    actions.push(PressureAction6::Recovered { at_ms: now_ms });
                }
            }
        }
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SignpostId;

    const MS: u64 = 1_000_000;

    fn watchdog6() -> Watchdog6 {
        // Beat every 100 ms; hang past 250 ms of
        // silence; kill past 2 s.
        Watchdog6::new(100 * MS, 250 * MS, 2_000 * MS)
    }

    #[test]
    fn steady_beats_record_no_hangs() {
        let mut watchdog = watchdog6();
        for beat in 0..10u64 {
            assert!(watchdog.beat(beat * 100 * MS).is_none());
        }
        assert_eq!(watchdog.beats(), 10);
        assert!(watchdog.hangs().is_empty());
        assert!(!watchdog.is_hung(950 * MS));
        assert!(watchdog.check(1_100 * MS).is_none());
    }

    #[test]
    fn late_beat_records_hang_with_missed_beats() {
        let mut watchdog = watchdog6();
        watchdog.beat(0);
        watchdog.beat(100 * MS);
        // Next beat 600 ms later: due at 200 ms,
        // 500 ms of hang, 5 missed beats.
        let hang = watchdog.beat(700 * MS).unwrap();
        assert_eq!(hang.due_ns, 200 * MS);
        assert_eq!(hang.duration_ns, 500 * MS);
        assert_eq!(hang.missed_beats, 5);
        assert_eq!(hang.severity, HangSeverity6::Hang);
        assert!(hang.recovered);
        assert_eq!(watchdog.hangs().len(), 1);
        // A beat just past the interval but within
        // the threshold is not a hang.
        assert!(watchdog.beat(950 * MS).is_none());
        assert_eq!(watchdog.hangs().len(), 1);
    }

    #[test]
    fn hang_attributes_to_covering_interval() {
        let mut watchdog = watchdog6();
        watchdog.note_interval(SignpostInterval {
            id: SignpostId(1),
            name: "layout",
            begin_ns: 150 * MS,
            end_ns: 900 * MS,
        });
        watchdog.note_interval(SignpostInterval {
            id: SignpostId(2),
            name: "image-decode",
            begin_ns: 180 * MS,
            end_ns: 400 * MS,
        });
        watchdog.beat(100 * MS);
        // Due at 200 ms: inside both intervals; the
        // innermost (latest begin) wins.
        let hang = watchdog.beat(800 * MS).unwrap();
        assert_eq!(hang.attributed_to, Some("image-decode"));
        // A hang with no covering interval attributes
        // to nothing.
        let hang = watchdog.beat(2_000 * MS).unwrap();
        assert_eq!(hang.attributed_to, None);
    }

    #[test]
    fn check_reports_in_progress_hang_and_kill_escalation() {
        let mut watchdog = watchdog6();
        watchdog.beat(0);
        assert!(watchdog.check(250 * MS).is_none());
        let hang = watchdog.check(300 * MS).unwrap();
        assert_eq!(hang.duration_ns, 200 * MS);
        assert!(!hang.recovered);
        assert_eq!(hang.severity, HangSeverity6::Hang);
        // Still hung at 2.5 s: same hang, now a kill
        // recommendation.
        let hang = watchdog.check(2_500 * MS).unwrap();
        assert_eq!(hang.severity, HangSeverity6::KillRecommended);
        assert_eq!(watchdog.hangs().len(), 1);
        assert!(watchdog.is_hung(2_500 * MS));
        // The beat finally arrives and closes it.
        let hang = watchdog.beat(2_600 * MS).unwrap();
        assert!(hang.recovered);
        assert_eq!(hang.duration_ns, 2_500 * MS);
        assert_eq!(watchdog.hangs().len(), 1);
        assert!(!watchdog.is_hung(2_650 * MS));
    }

    #[test]
    fn watchdog_summary_aggregates() {
        let mut watchdog = watchdog6();
        watchdog.note_interval(SignpostInterval {
            id: SignpostId(1),
            name: "sync",
            begin_ns: 0,
            end_ns: 10_000 * MS,
        });
        watchdog.beat(0);
        watchdog.beat(600 * MS);
        watchdog.beat(700 * MS);
        watchdog.beat(3_000 * MS);
        let summary = watchdog_summary6(&watchdog);
        assert_eq!(summary.beats, 4);
        assert_eq!(summary.hangs, 2);
        assert_eq!(summary.kill_recommendations, 1);
        assert_eq!(summary.worst_hang_ns, 2_200 * MS);
        assert_eq!(summary.total_hang_ns, 500 * MS + 2_200 * MS);
        assert_eq!(summary.attributed, vec![("sync", 2)]);
    }

    fn escalator6() -> PressureEscalator6 {
        // 50 ms coalesce window; 3 warnings inside
        // 1 s escalate; recover after 500 ms quiet.
        let mut escalator = PressureEscalator6::new(50, 3, 1_000, 500);
        escalator.resident_mut().add_resident("images", 1_000);
        escalator.resident_mut().add_purgeable("images", 400, true);
        escalator.resident_mut().add_purgeable("images", 300, false);
        escalator
    }

    #[test]
    fn single_warning_purges_volatile_only() {
        let mut escalator = escalator6();
        escalator.post(PressureLevel4::Warning, 0);
        assert!(escalator.poll(49).is_empty());
        let actions = escalator.poll(50);
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            PressureAction6::Purge {
                level,
                escalated,
                report,
                ..
            } => {
                assert_eq!(*level, PressureLevel4::Warning);
                assert!(!escalated);
                assert_eq!(report.freed_volatile, 400);
                assert_eq!(report.freed_nonvolatile, 0);
                assert_eq!(report.remaining, 1_300);
            }
            other => panic!("expected purge, got {other:?}"),
        }
        assert_eq!(escalator.current_level(), PressureLevel4::Warning);
        assert_eq!(escalator.delivered_events(), 1);
    }

    #[test]
    fn repeated_warnings_escalate_to_critical() {
        let mut escalator = escalator6();
        for round in 0..3u64 {
            let at = round * 100;
            escalator.post(PressureLevel4::Warning, at);
            let actions = escalator.poll(at + 50);
            assert_eq!(actions.len(), 1);
            match &actions[0] {
                PressureAction6::Purge {
                    level, escalated, ..
                } => {
                    if round < 2 {
                        assert_eq!(*level, PressureLevel4::Warning);
                        assert!(!escalated);
                    } else {
                        assert_eq!(*level, PressureLevel4::Critical);
                        assert!(escalated);
                    }
                }
                other => panic!("expected purge, got {other:?}"),
            }
        }
        assert_eq!(escalator.escalations(), 1);
        assert_eq!(escalator.current_level(), PressureLevel4::Critical);
        // The escalated purge freed the nonvolatile
        // bytes too.
        assert_eq!(escalator.resident().total_bytes(), 1_000);
    }

    #[test]
    fn bursts_coalesce_and_quiet_recovers() {
        let mut escalator = escalator6();
        // Three posts inside one window fold into one
        // delivered event at the highest level.
        escalator.post(PressureLevel4::Warning, 0);
        escalator.post(PressureLevel4::Critical, 10);
        escalator.post(PressureLevel4::Warning, 20);
        let actions = escalator.poll(50);
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            PressureAction6::Purge {
                level,
                escalated,
                folded,
                ..
            } => {
                assert_eq!(*level, PressureLevel4::Critical);
                assert!(!escalated);
                assert_eq!(*folded, 3);
            }
            other => panic!("expected purge, got {other:?}"),
        }
        assert_eq!(escalator.delivered_events(), 1);
        // Quiet for 500 ms after the last post (t=20)
        // recovers to normal.
        assert!(escalator.poll(519).is_empty());
        let actions = escalator.poll(520);
        assert_eq!(actions, vec![PressureAction6::Recovered { at_ms: 520 }]);
        assert_eq!(escalator.current_level(), PressureLevel4::Normal);
        // After recovery the warning history is clear:
        // one warning does not escalate.
        escalator.resident_mut().add_purgeable("images", 100, true);
        escalator.post(PressureLevel4::Warning, 600);
        let actions = escalator.poll(650);
        match &actions[0] {
            PressureAction6::Purge { escalated, .. } => assert!(!escalated),
            other => panic!("expected purge, got {other:?}"),
        }
    }

    #[test]
    fn warnings_outside_the_window_do_not_escalate() {
        let mut escalator = escalator6();
        // Warnings 600 ms apart: never 3 inside the
        // 1 s window.
        for round in 0..4u64 {
            let at = round * 600;
            escalator.post(PressureLevel4::Warning, at);
            escalator.poll(at + 50);
            assert_eq!(escalator.escalations(), 0);
            assert_eq!(escalator.current_level(), PressureLevel4::Warning);
        }
        assert_eq!(escalator.delivered_events(), 4);
    }
}
