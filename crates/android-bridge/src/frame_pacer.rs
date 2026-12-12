//! Frame pacing: commit-triggered vsync with coalescing.
//!
//! Semantics from PortQuarry 0.5.17 stage 4 (oracle
//! notes: docs/reference/portquarry.md):
//!
//! - When a layer-tree commit arrives and the next
//!   scheduled vsync is more than 2 ms away, fire the
//!   guest vsync immediately instead of waiting for the
//!   grid; fire at most once per 8 ms. A free-running
//!   60 Hz timer adds ~8 ms average delay on its own.
//! - While the guest is behind, coalesce: drop stale
//!   intermediate commits and present the newest one
//!   rather than queueing every frame.
//! - Predicted touches are deliberately not used: an
//!   overshooting predicted position can reverse the
//!   velocity the guest measures at finger lift.
//!
//! The pacer is clock-agnostic: callers pass monotonic
//! nanoseconds, so the probe drives it on a synthetic
//! clock and the session drives it from the media epoch.
//!
//! Display-link fires number grid ticks (oracle:
//! docs/reference/reims-vgpu.md round 43). A fire asked
//! late, after the host held the refresh past one or
//! more grid ticks, is a single fire whose tick count
//! advances by every tick passed and whose stamp is the
//! latest grid tick, never the late wall time: a guest
//! deriving the period as stamp gap over count gap then
//! measures the mode's period even across a stall. A
//! commit-vsync early fire passes no new grid tick, so
//! it advances the count by zero and stamps wall time,
//! exactly as before; it is not a grid tick and must not
//! inflate the count the next grid fire is measured
//! against.
//!
//! Legacy mode reproduces the pre-slice pacing for
//! comparison: commits present FIFO at grid ticks,
//! stale frames included. It is selected with
//! `IOS_RUNTIME_COMMIT_VSYNC=0` or `set_mode`.

use std::collections::VecDeque;

/// Fire early only when the next grid vsync is farther
/// away than this.
pub const EARLY_FIRE_MIN_GAP_NS: u64 = 2_000_000;
/// Minimum spacing between vsync fires.
pub const MIN_FIRE_SPACING_NS: u64 = 8_000_000;
/// Default display period (60 Hz).
pub const DEFAULT_PERIOD_NS: u64 = 16_666_667;

/// Bounded history kept for stats and probe asserts.
const HISTORY_CAP: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacerMode {
    /// Commit-triggered vsync + coalescing (current).
    CommitVsync,
    /// Grid-tick FIFO (pre-slice behavior, comparison).
    LegacyGrid,
}

impl PacerMode {
    /// Environment selection: `IOS_RUNTIME_COMMIT_VSYNC=0`
    /// keeps the legacy grid pacing.
    pub fn from_env() -> Self {
        match std::env::var("IOS_RUNTIME_COMMIT_VSYNC") {
            Ok(value) if value == "0" => PacerMode::LegacyGrid,
            _ => PacerMode::CommitVsync,
        }
    }
}

/// One guest layer-tree commit awaiting presentation.
#[derive(Clone, Copy, Debug)]
pub struct Commit {
    pub seq: u64,
    pub commit_ns: u64,
    /// Touch timestamp when the commit came from touch
    /// delivery; drives touch-to-frame accounting.
    pub touch_ns: Option<u64>,
}

/// What the presenter should do at a poll instant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Present now (a vsync fire).
    FireNow,
    /// Present at this grid time; poll again then.
    WaitUntil(u64),
    /// Nothing to present.
    Idle,
}

/// One display-link fire, as handed to the guest link
/// callbacks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkFire {
    /// Grid ticks this fire accounts for: 1 on time, N
    /// after a stall spanning N ticks, 0 for a
    /// commit-vsync early fire that passed no new tick.
    pub tick_advance: u64,
    /// Timestamp for the guest callback, in pacer-clock
    /// nanoseconds: the grid tick when `on_grid`, wall
    /// time for an early (or legacy-mode) fire.
    pub stamp_ns: u64,
    /// Index of the latest grid tick at or before the
    /// fire instant (tick k falls at
    /// `anchor + k * period`).
    pub tick_index: u64,
    /// True when this fire is a grid tick (on-time or
    /// late); false for an early fire between ticks.
    pub on_grid: bool,
}

/// Per-present latency record.
#[derive(Clone, Copy, Debug)]
pub struct FrameLatency {
    pub seq: u64,
    pub commit_to_present_ns: u64,
    pub touch_to_frame_ns: Option<u64>,
}

pub struct FramePacer {
    mode: PacerMode,
    period_ns: u64,
    anchor_ns: u64,
    last_fire_ns: Option<u64>,
    next_seq: u64,
    /// Newest unconsumed commit (CommitVsync mode).
    pending: Option<Commit>,
    /// FIFO of unconsumed commits (LegacyGrid mode).
    queue: VecDeque<Commit>,
    presented_seq: u64,
    presented_count: u64,
    dropped: u64,
    fires_ns: VecDeque<u64>,
    latencies: VecDeque<FrameLatency>,
    last_link_fire_ns: Option<u64>,
    link_fires_skipped: u64,
    /// Grid tick index the last on-grid link fire
    /// accounted for; the next on-grid fire advances by
    /// the index difference, carrying dropped ticks.
    last_link_tick_index: Option<u64>,
    /// Cumulative grid ticks accounted by link fires.
    link_tick_count: u64,
}

impl FramePacer {
    pub fn new(mode: PacerMode, anchor_ns: u64) -> Self {
        Self {
            mode,
            period_ns: DEFAULT_PERIOD_NS,
            anchor_ns,
            last_fire_ns: None,
            next_seq: 0,
            pending: None,
            queue: VecDeque::new(),
            presented_seq: 0,
            presented_count: 0,
            dropped: 0,
            fires_ns: VecDeque::new(),
            latencies: VecDeque::new(),
            last_link_fire_ns: None,
            link_fires_skipped: 0,
            last_link_tick_index: None,
            link_tick_count: 0,
        }
    }

    pub fn mode(&self) -> PacerMode {
        self.mode
    }

    /// Switch pacing mode and reset all pacing state:
    /// counters, fire history, and latencies describe the
    /// current mode only, so a comparison run starts clean
    /// (commits posted before the switch must not leak
    /// into the new mode's dropped count).
    pub fn set_mode(&mut self, mode: PacerMode) {
        self.mode = mode;
        self.pending = None;
        self.queue.clear();
        self.last_fire_ns = None;
        self.next_seq = 0;
        self.presented_seq = 0;
        self.presented_count = 0;
        self.dropped = 0;
        self.fires_ns.clear();
        self.latencies.clear();
        self.last_link_fire_ns = None;
        self.link_fires_skipped = 0;
        self.last_link_tick_index = None;
        self.link_tick_count = 0;
    }

    pub fn set_period_ns(&mut self, period_ns: u64) {
        if period_ns > 0 && period_ns != self.period_ns {
            self.period_ns = period_ns;
            // A new period redefines the grid, so the
            // last tick index is in the old grid's
            // numbering. The count stands (it numbers
            // ticks already delivered); the next on-grid
            // fire rebases on the new grid and advances
            // by one.
            self.last_link_tick_index = None;
        }
    }

    pub fn period_ns(&self) -> u64 {
        self.period_ns
    }

    /// Record a guest commit. Returns its sequence number.
    /// In CommitVsync mode a commit that overwrites an
    /// unconsumed one counts as dropped (coalesced away);
    /// the newest commit always wins.
    pub fn post_commit(&mut self, now_ns: u64, touch_ns: Option<u64>) -> u64 {
        self.next_seq += 1;
        let commit = Commit {
            seq: self.next_seq,
            commit_ns: now_ns,
            touch_ns,
        };
        match self.mode {
            PacerMode::CommitVsync => {
                // A touch commit overwritten by the layer
                // mutations its own handler posted keeps
                // its touch origin on the surviving commit,
                // so touch-to-frame still measures from the
                // touch that caused the frame.
                let mut commit = commit;
                if commit.touch_ns.is_none() {
                    if let Some(old) = &self.pending {
                        commit.touch_ns = old.touch_ns;
                    }
                }
                if self.pending.replace(commit).is_some() {
                    self.dropped += 1;
                }
            }
            PacerMode::LegacyGrid => {
                self.queue.push_back(commit);
            }
        }
        commit.seq
    }

    fn has_pending(&self) -> bool {
        match self.mode {
            PacerMode::CommitVsync => self.pending.is_some(),
            PacerMode::LegacyGrid => !self.queue.is_empty(),
        }
    }

    /// Index of the latest grid tick at or before `t`
    /// (tick k falls at `anchor + k * period`). Times
    /// before the anchor report tick 0.
    pub fn grid_tick_index(&self, t: u64) -> u64 {
        t.saturating_sub(self.anchor_ns) / self.period_ns
    }

    /// Grid time of tick `index`.
    pub fn grid_tick_stamp_ns(&self, index: u64) -> u64 {
        self.anchor_ns
            .saturating_add(index.saturating_mul(self.period_ns))
    }

    /// Smallest grid time strictly after `t`.
    pub fn next_grid_after(&self, t: u64) -> u64 {
        if t < self.anchor_ns {
            return self.anchor_ns;
        }
        let elapsed = t - self.anchor_ns;
        self.anchor_ns + (elapsed / self.period_ns + 1) * self.period_ns
    }

    fn spacing_ok(&self, t: u64) -> bool {
        match self.last_fire_ns {
            None => true,
            Some(last) => t >= last.saturating_add(MIN_FIRE_SPACING_NS),
        }
    }

    /// Earliest grid time at or after `t` that also
    /// respects the 8 ms fire spacing.
    fn grid_at_or_after(&self, t: u64) -> u64 {
        let mut candidate = if t <= self.anchor_ns {
            self.anchor_ns
        } else {
            let elapsed = t - self.anchor_ns;
            let k = elapsed.div_ceil(self.period_ns);
            self.anchor_ns + k * self.period_ns
        };
        if let Some(last) = self.last_fire_ns {
            let earliest = last.saturating_add(MIN_FIRE_SPACING_NS);
            if candidate < earliest {
                candidate = self.next_grid_after(earliest.saturating_sub(1));
            }
        }
        candidate
    }

    /// Decide at poll time `now_ns`. `links_active` says
    /// an unpaused guest display link is registered: link
    /// callbacks are guest work driven by vsync itself,
    /// so a grid fire is due each period even with no
    /// commit pending.
    pub fn decide(&self, now_ns: u64, links_active: bool) -> Decision {
        match self.mode {
            PacerMode::LegacyGrid => self.decide_legacy(now_ns, links_active),
            PacerMode::CommitVsync => self.decide_commit_vsync(now_ns, links_active),
        }
    }

    fn decide_legacy(&self, now_ns: u64, links_active: bool) -> Decision {
        if !self.has_pending() && !links_active {
            return Decision::Idle;
        }
        // Present at the first grid tick after the oldest
        // queued commit (or the next tick for link-only),
        // at most one present per grid period: a
        // free-running timer fires once per tick however
        // deep the queue is.
        let mut due = match self.queue.front() {
            Some(oldest) => self.next_grid_after(oldest.commit_ns),
            None => self.next_grid_after(now_ns),
        };
        if let Some(last) = self.last_fire_ns {
            if due <= last {
                due = self.next_grid_after(last);
            }
        }
        if now_ns >= due {
            Decision::FireNow
        } else {
            Decision::WaitUntil(due)
        }
    }

    fn decide_commit_vsync(&self, now_ns: u64, links_active: bool) -> Decision {
        if !self.has_pending() && !links_active {
            return Decision::Idle;
        }
        let next_grid = self.next_grid_after(now_ns);
        if self.has_pending() {
            // Early fire: the commit should not wait out
            // most of a refresh when spacing allows.
            if next_grid - now_ns > EARLY_FIRE_MIN_GAP_NS && self.spacing_ok(now_ns) {
                return Decision::FireNow;
            }
            // Otherwise present at the next grid tick that
            // respects spacing (the tick itself when the
            // commit lands within 2 ms of it).
            let at = self.grid_at_or_after(next_grid);
            if now_ns >= at {
                return Decision::FireNow;
            }
            return Decision::WaitUntil(at);
        }
        // Link-only: fire on the grid, spacing-guarded.
        let at = self.grid_at_or_after(next_grid);
        if now_ns >= at {
            Decision::FireNow
        } else {
            Decision::WaitUntil(at)
        }
    }

    /// Consume the commit to present at `now_ns` and
    /// record the fire. Returns the commit presented:
    /// the newest pending one (CommitVsync) or the oldest
    /// queued one (LegacyGrid). `None` when a link-only
    /// fire presents current state with no commit.
    ///
    /// `present_done_ns` is when the frame finishes
    /// rendering; latencies measure commit/touch to that
    /// instant.
    pub fn begin_present(&mut self, now_ns: u64, present_done_ns: u64) -> Option<Commit> {
        // Spacing is enforced by decide(); a direct
        // render_frame call is an explicit present by the
        // caller and records its fire as-is.
        self.last_fire_ns = Some(now_ns);
        self.fires_ns.push_back(now_ns);
        if self.fires_ns.len() > HISTORY_CAP {
            self.fires_ns.pop_front();
        }
        let commit = match self.mode {
            PacerMode::CommitVsync => self.pending.take(),
            PacerMode::LegacyGrid => self.queue.pop_front(),
        };
        if let Some(commit) = commit {
            self.presented_seq = commit.seq;
            self.presented_count += 1;
            self.latencies.push_back(FrameLatency {
                seq: commit.seq,
                commit_to_present_ns: present_done_ns.saturating_sub(commit.commit_ns),
                touch_to_frame_ns: commit
                    .touch_ns
                    .map(|touch| present_done_ns.saturating_sub(touch)),
            });
            if self.latencies.len() > HISTORY_CAP {
                self.latencies.pop_front();
            }
        }
        commit
    }

    /// Gate for guest display-link callbacks: links fire
    /// at most once per 8 ms, matching the vsync cap.
    /// Returns the fire to deliver at `now_ns`, or `None`
    /// when spacing suppresses it. Skipped fires are
    /// counted, not queued: the ticks they would have
    /// carried stay unaccounted until the next fire,
    /// whose advance includes them.
    ///
    /// The fire numbers grid ticks. When at least one
    /// new tick has passed since the last on-grid fire,
    /// this single fire advances by every tick passed
    /// (one on time, more after a stall) and stamps the
    /// latest grid tick, so stamp gap over count gap
    /// stays the mode's period. When no new tick has
    /// passed, this is a commit-vsync early fire: it
    /// advances by zero and stamps wall time, preserving
    /// the pre-existing early-fire behavior without
    /// inflating the tick count. The first fire of a
    /// grid (start, mode switch, period change) advances
    /// by one and stamps its grid tick.
    pub fn link_fire(&mut self, now_ns: u64) -> Option<LinkFire> {
        if self.mode == PacerMode::LegacyGrid {
            // Pre-slice behavior: every render ticks
            // links, stamped at wall time.
            self.last_link_fire_ns = Some(now_ns);
            self.link_tick_count += 1;
            return Some(LinkFire {
                tick_advance: 1,
                stamp_ns: now_ns,
                tick_index: self.grid_tick_index(now_ns),
                on_grid: false,
            });
        }
        let due = match self.last_link_fire_ns {
            None => true,
            Some(last) => now_ns >= last.saturating_add(MIN_FIRE_SPACING_NS),
        };
        if !due {
            self.link_fires_skipped += 1;
            return None;
        }
        self.last_link_fire_ns = Some(now_ns);
        let tick_index = self.grid_tick_index(now_ns);
        if now_ns < self.anchor_ns {
            // Before the grid starts there is no tick to
            // stamp; fire early at wall time and leave
            // the grid unbased.
            return Some(LinkFire {
                tick_advance: 0,
                stamp_ns: now_ns,
                tick_index,
                on_grid: false,
            });
        }
        match self.last_link_tick_index {
            None => {
                self.last_link_tick_index = Some(tick_index);
                self.link_tick_count += 1;
                Some(LinkFire {
                    tick_advance: 1,
                    stamp_ns: self.grid_tick_stamp_ns(tick_index),
                    tick_index,
                    on_grid: true,
                })
            }
            Some(last) if tick_index > last => {
                let advance = tick_index - last;
                self.last_link_tick_index = Some(tick_index);
                self.link_tick_count += advance;
                Some(LinkFire {
                    tick_advance: advance,
                    stamp_ns: self.grid_tick_stamp_ns(tick_index),
                    tick_index,
                    on_grid: true,
                })
            }
            // No new tick passed (early fire), or the
            // clock stepped back across a tick: stamp
            // wall time, advance nothing, and keep the
            // accounted tick where it stands.
            Some(_) => Some(LinkFire {
                tick_advance: 0,
                stamp_ns: now_ns,
                tick_index,
                on_grid: false,
            }),
        }
    }

    /// Boolean form of [`FramePacer::link_fire`] for
    /// callers that only need the spacing gate.
    pub fn link_fire_due(&mut self, now_ns: u64) -> bool {
        self.link_fire(now_ns).is_some()
    }

    /// Cumulative grid ticks accounted by link fires.
    /// Stands while no fire is asked for (display asleep
    /// or quiesced); a later fire carries the ticks
    /// passed in the meantime in its advance.
    pub fn link_tick_count(&self) -> u64 {
        self.link_tick_count
    }

    pub fn commit_seq(&self) -> u64 {
        self.next_seq
    }

    pub fn presented_seq(&self) -> u64 {
        self.presented_seq
    }

    pub fn presented_count(&self) -> u64 {
        self.presented_count
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    pub fn link_fires_skipped(&self) -> u64 {
        self.link_fires_skipped
    }

    pub fn fires_ns(&self) -> Vec<u64> {
        self.fires_ns.iter().copied().collect()
    }

    pub fn latencies(&self) -> Vec<FrameLatency> {
        self.latencies.iter().copied().collect()
    }

    pub fn median_commit_latency_ns(&self) -> Option<u64> {
        median(self.latencies.iter().map(|l| l.commit_to_present_ns))
    }

    pub fn p95_commit_latency_ns(&self) -> Option<u64> {
        p95(self.latencies.iter().map(|l| l.commit_to_present_ns))
    }

    pub fn median_touch_latency_ns(&self) -> Option<u64> {
        median(self.latencies.iter().filter_map(|l| l.touch_to_frame_ns))
    }
}

fn median(values: impl Iterator<Item = u64>) -> Option<u64> {
    let mut sorted: Vec<u64> = values.collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_unstable();
    Some(sorted[sorted.len() / 2])
}

fn p95(values: impl Iterator<Item = u64>) -> Option<u64> {
    let mut sorted: Vec<u64> = values.collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_unstable();
    let idx = ((sorted.len() as f64 * 0.95) as usize).min(sorted.len() - 1);
    Some(sorted[idx])
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    #[test]
    fn grid_math() {
        let pacer = FramePacer::new(PacerMode::CommitVsync, 0);
        assert_eq!(pacer.next_grid_after(0), PERIOD);
        assert_eq!(pacer.next_grid_after(PERIOD - 1), PERIOD);
        assert_eq!(pacer.next_grid_after(PERIOD), 2 * PERIOD);
    }

    const PERIOD: u64 = DEFAULT_PERIOD_NS;

    #[test]
    fn early_fire_rule() {
        let mut pacer = FramePacer::new(PacerMode::CommitVsync, 0);
        // Commit 5 ms after a tick: next tick is ~11.7 ms
        // away (> 2 ms), spacing clear: fire now.
        pacer.post_commit(5 * MS, None);
        assert_eq!(pacer.decide(5 * MS, false), Decision::FireNow);
        // Commit 1 ms before a tick: wait for the tick.
        let mut pacer = FramePacer::new(PacerMode::CommitVsync, 0);
        pacer.post_commit(PERIOD - MS, None);
        assert_eq!(
            pacer.decide(PERIOD - MS, false),
            Decision::WaitUntil(PERIOD)
        );
        assert_eq!(pacer.decide(PERIOD, false), Decision::FireNow);
    }

    #[test]
    fn spacing_blocks_early_fire() {
        let mut pacer = FramePacer::new(PacerMode::CommitVsync, 0);
        pacer.post_commit(5 * MS, None);
        assert_eq!(pacer.decide(5 * MS, false), Decision::FireNow);
        pacer.begin_present(5 * MS, 7 * MS);
        // New commit 3 ms after the fire: spacing (8 ms)
        // blocks the early fire; present at the grid tick.
        pacer.post_commit(8 * MS, None);
        assert_eq!(pacer.decide(8 * MS, false), Decision::WaitUntil(PERIOD));
        assert_eq!(pacer.decide(PERIOD, false), Decision::FireNow);
    }

    #[test]
    fn coalescing_newest_wins() {
        let mut pacer = FramePacer::new(PacerMode::CommitVsync, 0);
        for i in 0..10u64 {
            pacer.post_commit(1_000 * MS + i * 100_000, None);
        }
        let presented = pacer.begin_present(1_001 * MS, 1_003 * MS).expect("commit");
        assert_eq!(presented.seq, 10);
        assert_eq!(pacer.dropped(), 9);
        assert_eq!(pacer.presented_seq(), 10);
    }

    #[test]
    fn legacy_fifo() {
        let mut pacer = FramePacer::new(PacerMode::LegacyGrid, 0);
        pacer.post_commit(5 * MS, None);
        pacer.post_commit(6 * MS, None);
        assert_eq!(pacer.decide(6 * MS, false), Decision::WaitUntil(PERIOD));
        assert_eq!(pacer.decide(PERIOD, false), Decision::FireNow);
        let first = pacer
            .begin_present(PERIOD, PERIOD + 2 * MS)
            .expect("commit");
        assert_eq!(first.seq, 1);
        assert_eq!(pacer.dropped(), 0);
    }

    #[test]
    fn idle_without_work() {
        let pacer = FramePacer::new(PacerMode::CommitVsync, 0);
        assert_eq!(pacer.decide(100 * MS, false), Decision::Idle);
        // Links active: grid fire due.
        assert_eq!(
            pacer.decide(100 * MS, true),
            Decision::WaitUntil(pacer.next_grid_after(100 * MS))
        );
    }

    #[test]
    fn mode_switch_resets_stats() {
        let mut pacer = FramePacer::new(PacerMode::CommitVsync, 0);
        pacer.post_commit(MS, None);
        pacer.post_commit(2 * MS, None);
        assert_eq!(pacer.dropped(), 1);
        pacer.set_mode(PacerMode::LegacyGrid);
        assert_eq!(pacer.dropped(), 0);
        assert_eq!(pacer.commit_seq(), 0);
        assert_eq!(pacer.presented_count(), 0);
        assert!(pacer.fires_ns().is_empty());
        pacer.post_commit(3 * MS, None);
        pacer.post_commit(4 * MS, None);
        assert_eq!(pacer.dropped(), 0);
        assert_eq!(pacer.commit_seq(), 2);
    }

    #[test]
    fn link_gate_spacing() {
        let mut pacer = FramePacer::new(PacerMode::CommitVsync, 0);
        assert!(pacer.link_fire_due(0));
        assert!(!pacer.link_fire_due(4 * MS));
        assert!(pacer.link_fire_due(8 * MS));
        assert_eq!(pacer.link_fires_skipped(), 1);
    }

    #[test]
    fn link_fire_numbers_grid_ticks() {
        let mut pacer = FramePacer::new(PacerMode::CommitVsync, 0);
        // First fire bases the grid: advance one, stamp
        // the tick at or before the ask.
        let fire = pacer.link_fire(PERIOD).expect("fire");
        assert_eq!(fire.tick_advance, 1);
        assert_eq!(fire.stamp_ns, PERIOD);
        assert!(fire.on_grid);
        // On time, one period later: advance one.
        let fire = pacer.link_fire(2 * PERIOD).expect("fire");
        assert_eq!(fire.tick_advance, 1);
        assert_eq!(fire.stamp_ns, 2 * PERIOD);
        // Asked 3.5 periods after the last stamp: one
        // fire, count moves by the 3 ticks passed,
        // stamped on the latest grid tick, not wall time.
        let asked = 2 * PERIOD + 3 * PERIOD + PERIOD / 2;
        let fire = pacer.link_fire(asked).expect("fire");
        assert_eq!(fire.tick_advance, 3);
        assert_eq!(fire.stamp_ns, 5 * PERIOD);
        assert!(fire.on_grid);
        assert_eq!(pacer.link_tick_count(), 5);
        // Period from stamp gap over count gap is the
        // mode's, stall included.
        assert_eq!((5 * PERIOD - 2 * PERIOD) / 3, PERIOD);
    }

    #[test]
    fn link_early_fire_advances_zero() {
        let mut pacer = FramePacer::new(PacerMode::CommitVsync, 0);
        let fire = pacer.link_fire(PERIOD).expect("fire");
        assert_eq!(fire.tick_advance, 1);
        // Commit-vsync early fire 8 ms later, before the
        // next tick: wall stamp, no tick accounted.
        let early_at = PERIOD + 8 * MS;
        let fire = pacer.link_fire(early_at).expect("fire");
        assert_eq!(fire.tick_advance, 0);
        assert_eq!(fire.stamp_ns, early_at);
        assert!(!fire.on_grid);
        assert_eq!(pacer.link_tick_count(), 1);
        // The next grid fire still advances by exactly
        // the one tick passed since the accounted tick.
        let fire = pacer.link_fire(2 * PERIOD).expect("fire");
        assert_eq!(fire.tick_advance, 1);
        assert_eq!(fire.stamp_ns, 2 * PERIOD);
        assert_eq!(pacer.link_tick_count(), 2);
    }

    #[test]
    fn link_fire_legacy_stamps_wall_time() {
        let mut pacer = FramePacer::new(PacerMode::LegacyGrid, 0);
        let fire = pacer.link_fire(5 * MS).expect("fire");
        assert_eq!(fire.tick_advance, 1);
        assert_eq!(fire.stamp_ns, 5 * MS);
        assert!(!fire.on_grid);
        // No spacing gate in legacy mode.
        assert!(pacer.link_fire(6 * MS).is_some());
    }

    #[test]
    fn link_period_change_rebases_grid() {
        let mut pacer = FramePacer::new(PacerMode::CommitVsync, 0);
        assert_eq!(pacer.link_fire(PERIOD).expect("fire").tick_advance, 1);
        pacer.set_period_ns(PERIOD / 2);
        // First fire on the new grid advances by one and
        // stamps a new-grid tick; the count stands.
        let at = PERIOD + PERIOD / 2;
        let fire = pacer.link_fire(at).expect("fire");
        assert_eq!(fire.tick_advance, 1);
        assert_eq!(fire.stamp_ns, 3 * (PERIOD / 2));
        assert_eq!(pacer.link_tick_count(), 2);
    }
}
