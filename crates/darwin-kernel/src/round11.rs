//! Darwin round 11 (Milestone 102): kqueue timer
//! coalescing with leeway, signal-mask inheritance across
//! `exec`, dispatch workloop QoS clamping, and sandbox
//! audit-token validation.
//!
//! A timer registered with `EVFILT_TIMER` carries a
//! deadline, an optional period, and a leeway: the
//! kernel may fire it anywhere inside
//! `[deadline, deadline + leeway]` so that timers whose
//! windows overlap share one wakeup. This round models
//! that grouping directly. `advance11` collects every
//! timer whose window has opened, groups timers with
//! overlapping windows into one wakeup batch, and
//! reschedules periodic timers past every missed period,
//! reporting the missed count the way `data` does on a
//! real timer event. One-shot timers fire once and are
//! removed. All times are caller-supplied nanoseconds.
//!
//! `exec` keeps the signal state POSIX says it keeps:
//! the blocked mask and the pending set survive, signals
//! set to be caught reset to their default disposition,
//! and signals set to be ignored stay ignored.
//! `SIGKILL` and `SIGSTOP` can never be blocked, caught,
//! or ignored, so mask operations clear them and
//! disposition changes for them are refused.
//!
//! A dispatch workloop runs at one QoS class. Work
//! submitted above the workloop's ceiling is clamped
//! down to it, and work below the floor the workloop
//! was created with is raised to the floor; the
//! workloop then drains highest effective QoS first,
//! first-in-first-out inside one class.
//!
//! An audit token names a process by pid plus a
//! pid-version counter, so a token issued before a pid
//! was recycled does not validate against the new
//! process holding that pid. Validation checks the pid
//! is live, the version matches, and the effective uid
//! in the token matches the process record.

use std::collections::HashMap;

use crate::DarwinError;

const EINVAL: i32 = 22;
const EPERM: i32 = 1;
const ESRCH: i32 = 3;

fn errno(call: &'static str, errno: i32) -> DarwinError {
    DarwinError::SystemCall { call, errno }
}

// ---------------------------------------------------------------
// Timer coalescing with leeway
// ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timer11 {
    pub ident: u64,
    /// First deadline, caller-clock nanoseconds.
    pub deadline: i64,
    /// Period for a repeating timer; 0 is one-shot.
    pub period: i64,
    /// The kernel may fire anywhere in
    /// `[deadline, deadline + leeway]`.
    pub leeway: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimerFire11 {
    pub ident: u64,
    /// Expirations folded into this delivery: 1 plus
    /// every whole period already missed.
    pub expirations: u64,
    /// The deadline this delivery was scheduled for.
    pub deadline: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CoalescerStats11 {
    /// Wakeup batches delivered.
    pub wakeups: usize,
    /// Timer deliveries across all batches.
    pub firings: usize,
    /// Expirations folded into a delivery beyond the
    /// first (missed periods).
    pub coalesced_expirations: usize,
    /// Deliveries that shared a batch with another timer.
    pub shared_deliveries: usize,
}

/// Timers with leeway windows, grouped into wakeups.
#[derive(Debug, Default)]
pub struct TimerCoalescer11 {
    timers: Vec<Timer11>,
    stats: CoalescerStats11,
}

impl TimerCoalescer11 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stats(&self) -> CoalescerStats11 {
        self.stats
    }

    pub fn timer_count(&self) -> usize {
        self.timers.len()
    }

    pub fn add11(&mut self, timer: Timer11) -> Result<(), DarwinError> {
        if timer.period < 0 || timer.leeway < 0 {
            return Err(errno("kevent", EINVAL));
        }
        if self.timers.iter().any(|t| t.ident == timer.ident) {
            return Err(errno("kevent", EINVAL));
        }
        self.timers.push(timer);
        Ok(())
    }

    pub fn remove11(&mut self, ident: u64) -> bool {
        let before = self.timers.len();
        self.timers.retain(|t| t.ident != ident);
        self.timers.len() != before
    }

    /// The earliest time any timer can fire, or `None`
    /// with no timers registered.
    pub fn next_deadline11(&self) -> Option<i64> {
        self.timers.iter().map(|t| t.deadline).min()
    }

    /// Advance the caller clock to `now`. Every timer
    /// whose window has opened (`deadline <= now`)
    /// fires. Timers whose `[deadline, deadline +
    /// leeway]` windows overlap chain into one wakeup
    /// batch, so a batch is a maximal run of overlapping
    /// windows in deadline order. Periodic timers
    /// reschedule to the first deadline strictly after
    /// `now`; one-shot timers are removed.
    pub fn advance11(&mut self, now: i64) -> Vec<Vec<TimerFire11>> {
        let mut due: Vec<Timer11> = Vec::new();
        let mut keep: Vec<Timer11> = Vec::new();
        for timer in self.timers.drain(..) {
            if timer.deadline <= now {
                due.push(timer);
            } else {
                keep.push(timer);
            }
        }
        due.sort_by(|a, b| a.deadline.cmp(&b.deadline).then(a.ident.cmp(&b.ident)));

        let mut batches: Vec<Vec<TimerFire11>> = Vec::new();
        let mut window_end: Option<i64> = None;
        for timer in due {
            let expirations = if timer.period > 0 {
                ((now - timer.deadline) / timer.period + 1) as u64
            } else {
                1
            };
            let fire = TimerFire11 {
                ident: timer.ident,
                expirations,
                deadline: timer.deadline,
            };
            let overlaps = window_end.is_some_and(|end| timer.deadline <= end);
            if overlaps {
                batches.last_mut().expect("batch exists").push(fire);
            } else {
                batches.push(vec![fire]);
            }
            let end = timer.deadline + timer.leeway;
            window_end = Some(window_end.map_or(end, |prev: i64| prev.max(end)));

            self.stats.firings += 1;
            self.stats.coalesced_expirations += (expirations - 1) as usize;
            if timer.period > 0 {
                keep.push(Timer11 {
                    deadline: timer.deadline + expirations as i64 * timer.period,
                    ..timer
                });
            }
        }
        for batch in &batches {
            if batch.len() > 1 {
                self.stats.shared_deliveries += batch.len();
            }
        }
        self.stats.wakeups += batches.len();
        self.timers = keep;
        batches
    }
}

// ---------------------------------------------------------------
// Signal state across exec
// ---------------------------------------------------------------

pub const SIGKILL11: u32 = 9;
pub const SIGSTOP11: u32 = 17;
/// Highest signal number modeled (Darwin `NSIG` is 32).
pub const NSIG11: u32 = 32;

fn signal_bit11(signo: u32) -> Option<u32> {
    if signo == 0 || signo >= NSIG11 {
        None
    } else {
        Some(1u32 << signo)
    }
}

fn unblockable11() -> u32 {
    (1u32 << SIGKILL11) | (1u32 << SIGSTOP11)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition11 {
    Default,
    Ignore,
    /// A handler is installed; the id is caller-chosen.
    Catch(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaskHow11 {
    Block,
    Unblock,
    SetMask,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SignalStats11 {
    pub execs: usize,
    pub handlers_reset: usize,
    pub delivered: usize,
}

/// Blocked mask, pending set, and dispositions for one
/// process.
#[derive(Debug, Clone)]
pub struct SignalState11 {
    blocked: u32,
    pending: u32,
    dispositions: HashMap<u32, Disposition11>,
    stats: SignalStats11,
}

impl Default for SignalState11 {
    fn default() -> Self {
        Self::new()
    }
}

impl SignalState11 {
    pub fn new() -> Self {
        Self {
            blocked: 0,
            pending: 0,
            dispositions: HashMap::new(),
            stats: SignalStats11::default(),
        }
    }

    pub fn stats(&self) -> SignalStats11 {
        self.stats
    }

    pub fn blocked11(&self) -> u32 {
        self.blocked
    }

    pub fn pending11(&self) -> u32 {
        self.pending
    }

    pub fn disposition11(&self, signo: u32) -> Disposition11 {
        self.dispositions
            .get(&signo)
            .copied()
            .unwrap_or(Disposition11::Default)
    }

    pub fn set_disposition11(
        &mut self,
        signo: u32,
        disposition: Disposition11,
    ) -> Result<Disposition11, DarwinError> {
        signal_bit11(signo).ok_or_else(|| errno("sigaction", EINVAL))?;
        if signo == SIGKILL11 || signo == SIGSTOP11 {
            return Err(errno("sigaction", EINVAL));
        }
        let old = self.disposition11(signo);
        self.dispositions.insert(signo, disposition);
        Ok(old)
    }

    /// `sigprocmask`: returns the previous mask. Bits
    /// for `SIGKILL`/`SIGSTOP` are silently cleared, as
    /// the kernel does.
    pub fn mask11(&mut self, how: MaskHow11, set: u32) -> u32 {
        let old = self.blocked;
        let set = set & !unblockable11();
        self.blocked = match how {
            MaskHow11::Block => self.blocked | set,
            MaskHow11::Unblock => self.blocked & !set,
            MaskHow11::SetMask => set,
        };
        old
    }

    /// Post a signal: it becomes pending. Posting a
    /// signal whose disposition is Ignore drops it,
    /// except the unblockable pair, which always pend.
    pub fn raise11(&mut self, signo: u32) -> Result<(), DarwinError> {
        let bit = signal_bit11(signo).ok_or_else(|| errno("kill", EINVAL))?;
        if self.disposition11(signo) == Disposition11::Ignore
            && signo != SIGKILL11
            && signo != SIGSTOP11
        {
            return Ok(());
        }
        self.pending |= bit;
        Ok(())
    }

    /// Deliver every pending signal that is not blocked,
    /// lowest signal number first, clearing each from
    /// the pending set.
    pub fn deliver11(&mut self) -> Vec<u32> {
        let ready = self.pending & !self.blocked;
        let mut out = Vec::new();
        for signo in 1..NSIG11 {
            if ready & (1u32 << signo) != 0 {
                out.push(signo);
            }
        }
        self.pending &= !ready;
        self.stats.delivered += out.len();
        out
    }

    /// The state a new image starts with after `exec`:
    /// mask and pending set carried over, caught
    /// dispositions reset to Default, ignored signals
    /// still ignored.
    pub fn exec11(&self) -> SignalState11 {
        let mut dispositions = HashMap::new();
        let mut reset = 0usize;
        for (&signo, &disposition) in &self.dispositions {
            match disposition {
                Disposition11::Catch(_) => reset += 1,
                other => {
                    dispositions.insert(signo, other);
                }
            }
        }
        SignalState11 {
            blocked: self.blocked,
            pending: self.pending,
            dispositions,
            stats: SignalStats11 {
                execs: self.stats.execs + 1,
                handlers_reset: self.stats.handlers_reset + reset,
                delivered: self.stats.delivered,
            },
        }
    }
}

// ---------------------------------------------------------------
// Workloop QoS clamping
// ---------------------------------------------------------------

/// QoS classes in ascending priority, matching the
/// `qos_class_t` order (background lowest).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Qos11 {
    Background = 0,
    Utility = 1,
    Default = 2,
    UserInitiated = 3,
    UserInteractive = 4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkItem11 {
    pub id: u64,
    pub requested: Qos11,
    pub effective: Qos11,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkloopStats11 {
    pub submitted: usize,
    pub clamped_down: usize,
    pub raised_to_floor: usize,
    pub drained: usize,
}

/// A dispatch workloop with a QoS floor and ceiling.
#[derive(Debug)]
pub struct Workloop11 {
    floor: Qos11,
    ceiling: Qos11,
    queue: Vec<WorkItem11>,
    stats: WorkloopStats11,
}

impl Workloop11 {
    /// A ceiling below the floor is refused, as
    /// `dispatch_workloop_create` refuses inconsistent
    /// QoS bounds.
    pub fn new(floor: Qos11, ceiling: Qos11) -> Result<Self, DarwinError> {
        if ceiling < floor {
            return Err(errno("dispatch_workloop_create", EINVAL));
        }
        Ok(Self {
            floor,
            ceiling,
            queue: Vec::new(),
            stats: WorkloopStats11::default(),
        })
    }

    pub fn stats(&self) -> WorkloopStats11 {
        self.stats
    }

    pub fn pending11(&self) -> usize {
        self.queue.len()
    }

    /// The QoS work submitted at `requested` runs at on
    /// this workloop.
    pub fn clamp11(&self, requested: Qos11) -> Qos11 {
        requested.clamp(self.floor, self.ceiling)
    }

    pub fn submit11(&mut self, id: u64, requested: Qos11) -> WorkItem11 {
        let effective = self.clamp11(requested);
        if effective < requested {
            self.stats.clamped_down += 1;
        } else if effective > requested {
            self.stats.raised_to_floor += 1;
        }
        let item = WorkItem11 {
            id,
            requested,
            effective,
        };
        self.queue.push(item);
        self.stats.submitted += 1;
        item
    }

    /// The next item to run: highest effective QoS,
    /// earliest submission inside one class.
    pub fn next11(&mut self) -> Option<WorkItem11> {
        if self.queue.is_empty() {
            return None;
        }
        let mut best = 0usize;
        for i in 1..self.queue.len() {
            if self.queue[i].effective > self.queue[best].effective {
                best = i;
            }
        }
        self.stats.drained += 1;
        Some(self.queue.remove(best))
    }

    pub fn drain11(&mut self) -> Vec<WorkItem11> {
        let mut out = Vec::new();
        while let Some(item) = self.next11() {
            out.push(item);
        }
        out
    }
}

// ---------------------------------------------------------------
// Audit tokens
// ---------------------------------------------------------------

/// The eight words of `audit_token_t`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuditToken11 {
    pub auid: u32,
    pub euid: u32,
    pub egid: u32,
    pub ruid: u32,
    pub rgid: u32,
    pub pid: i32,
    pub asid: u32,
    pub pidversion: u32,
}

impl AuditToken11 {
    pub fn to_words11(&self) -> [u32; 8] {
        [
            self.auid,
            self.euid,
            self.egid,
            self.ruid,
            self.rgid,
            self.pid as u32,
            self.asid,
            self.pidversion,
        ]
    }

    pub fn from_words11(words: [u32; 8]) -> Self {
        Self {
            auid: words[0],
            euid: words[1],
            egid: words[2],
            ruid: words[3],
            rgid: words[4],
            pid: words[5] as i32,
            asid: words[6],
            pidversion: words[7],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenVerdict11 {
    Valid,
    /// No live process holds the pid.
    NoSuchProcess,
    /// The pid was recycled: the version moved on.
    StaleVersion,
    /// The token's euid does not match the process.
    CredentialMismatch,
}

#[derive(Debug, Clone, Copy)]
struct ProcRecord11 {
    euid: u32,
    pidversion: u32,
}

/// Live processes by pid, with pid-version counters
/// that advance when a pid is recycled.
#[derive(Debug, Default)]
pub struct ProcessTable11 {
    procs: HashMap<i32, ProcRecord11>,
    versions: HashMap<i32, u32>,
}

impl ProcessTable11 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a process; returns its pid version. A
    /// recycled pid gets the next version.
    pub fn spawn11(&mut self, pid: i32, euid: u32) -> Result<u32, DarwinError> {
        if pid <= 0 {
            return Err(errno("posix_spawn", EINVAL));
        }
        if self.procs.contains_key(&pid) {
            return Err(errno("posix_spawn", EPERM));
        }
        let version = self.versions.get(&pid).copied().unwrap_or(0) + 1;
        self.versions.insert(pid, version);
        self.procs.insert(
            pid,
            ProcRecord11 {
                euid,
                pidversion: version,
            },
        );
        Ok(version)
    }

    pub fn exit11(&mut self, pid: i32) -> Result<(), DarwinError> {
        self.procs
            .remove(&pid)
            .map(|_| ())
            .ok_or_else(|| errno("wait4", ESRCH))
    }

    pub fn token11(&self, pid: i32, auid: u32) -> Option<AuditToken11> {
        let record = self.procs.get(&pid)?;
        Some(AuditToken11 {
            auid,
            euid: record.euid,
            egid: record.euid,
            ruid: record.euid,
            rgid: record.euid,
            pid,
            asid: 0,
            pidversion: record.pidversion,
        })
    }

    pub fn validate11(&self, token: &AuditToken11) -> TokenVerdict11 {
        match self.procs.get(&token.pid) {
            None => TokenVerdict11::NoSuchProcess,
            Some(record) if record.pidversion != token.pidversion => {
                TokenVerdict11::StaleVersion
            }
            Some(record) if record.euid != token.euid => TokenVerdict11::CredentialMismatch,
            Some(_) => TokenVerdict11::Valid,
        }
    }

    /// Whether the token still names a live process
    /// with the credentials it claims; the check a
    /// sandbox extension or XPC peer check performs.
    pub fn is_current11(&self, token: &AuditToken11) -> bool {
        self.validate11(token) == TokenVerdict11::Valid
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timer(ident: u64, deadline: i64, period: i64, leeway: i64) -> Timer11 {
        Timer11 {
            ident,
            deadline,
            period,
            leeway,
        }
    }

    #[test]
    fn overlapping_windows_share_one_wakeup() {
        let mut c = TimerCoalescer11::new();
        c.add11(timer(1, 100, 0, 50)).unwrap();
        c.add11(timer(2, 140, 0, 0)).unwrap();
        c.add11(timer(3, 500, 0, 0)).unwrap();
        let batches = c.advance11(200);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].len(), 2);
        assert_eq!(batches[0][0].ident, 1);
        assert_eq!(batches[0][1].ident, 2);
        assert_eq!(c.stats().wakeups, 1);
        assert_eq!(c.stats().shared_deliveries, 2);
        assert_eq!(c.timer_count(), 1);
        assert_eq!(c.next_deadline11(), Some(500));
    }

    #[test]
    fn disjoint_windows_wake_separately() {
        let mut c = TimerCoalescer11::new();
        c.add11(timer(1, 100, 0, 10)).unwrap();
        c.add11(timer(2, 200, 0, 0)).unwrap();
        let batches = c.advance11(200);
        assert_eq!(batches.len(), 2);
        assert_eq!(c.stats().shared_deliveries, 0);
    }

    #[test]
    fn windows_chain_through_a_middle_timer() {
        let mut c = TimerCoalescer11::new();
        c.add11(timer(1, 0, 0, 100)).unwrap();
        c.add11(timer(2, 90, 0, 100)).unwrap();
        // 180 is outside timer 1's window but inside
        // timer 2's extended window, so all three share.
        c.add11(timer(3, 180, 0, 0)).unwrap();
        let batches = c.advance11(180);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].len(), 3);
    }

    #[test]
    fn periodic_timer_folds_missed_periods() {
        let mut c = TimerCoalescer11::new();
        c.add11(timer(1, 100, 100, 0)).unwrap();
        let batches = c.advance11(350);
        assert_eq!(batches[0][0].expirations, 3);
        assert_eq!(c.stats().coalesced_expirations, 2);
        assert_eq!(c.next_deadline11(), Some(400));
        let batches = c.advance11(400);
        assert_eq!(batches[0][0].expirations, 1);
        assert_eq!(c.next_deadline11(), Some(500));
    }

    #[test]
    fn timer_before_deadline_does_not_fire() {
        let mut c = TimerCoalescer11::new();
        c.add11(timer(1, 100, 0, 1_000)).unwrap();
        assert!(c.advance11(99).is_empty());
        assert_eq!(c.advance11(100)[0].len(), 1);
        assert_eq!(c.timer_count(), 0);
    }

    #[test]
    fn bad_timers_are_refused() {
        let mut c = TimerCoalescer11::new();
        assert!(c.add11(timer(1, 0, -1, 0)).is_err());
        assert!(c.add11(timer(1, 0, 0, -5)).is_err());
        c.add11(timer(1, 0, 0, 0)).unwrap();
        assert!(c.add11(timer(1, 0, 0, 0)).is_err());
        assert!(c.remove11(1));
        assert!(!c.remove11(1));
    }

    #[test]
    fn exec_keeps_mask_pending_and_ignores_resets_handlers() {
        let mut s = SignalState11::new();
        s.set_disposition11(2, Disposition11::Catch(7)).unwrap();
        s.set_disposition11(13, Disposition11::Ignore).unwrap();
        s.mask11(MaskHow11::Block, 1 << 2);
        s.raise11(2).unwrap();
        let next = s.exec11();
        assert_eq!(next.blocked11(), 1 << 2);
        assert_eq!(next.pending11(), 1 << 2);
        assert_eq!(next.disposition11(2), Disposition11::Default);
        assert_eq!(next.disposition11(13), Disposition11::Ignore);
        assert_eq!(next.stats().execs, 1);
        assert_eq!(next.stats().handlers_reset, 1);
    }

    #[test]
    fn kill_and_stop_cannot_be_blocked_or_caught() {
        let mut s = SignalState11::new();
        s.mask11(
            MaskHow11::SetMask,
            (1 << SIGKILL11) | (1 << SIGSTOP11) | (1 << 2),
        );
        assert_eq!(s.blocked11(), 1 << 2);
        assert!(s.set_disposition11(SIGKILL11, Disposition11::Ignore).is_err());
        assert!(s
            .set_disposition11(SIGSTOP11, Disposition11::Catch(1))
            .is_err());
        assert!(s.set_disposition11(0, Disposition11::Ignore).is_err());
        assert!(s.raise11(NSIG11).is_err());
    }

    #[test]
    fn ignored_signals_do_not_pend_and_delivery_is_ordered() {
        let mut s = SignalState11::new();
        s.set_disposition11(13, Disposition11::Ignore).unwrap();
        s.raise11(13).unwrap();
        s.raise11(15).unwrap();
        s.raise11(2).unwrap();
        s.mask11(MaskHow11::Block, 1 << 15);
        assert_eq!(s.deliver11(), vec![2]);
        assert_eq!(s.pending11(), 1 << 15);
        s.mask11(MaskHow11::Unblock, 1 << 15);
        assert_eq!(s.deliver11(), vec![15]);
        assert_eq!(s.stats().delivered, 2);
    }

    #[test]
    fn mask_returns_the_previous_mask() {
        let mut s = SignalState11::new();
        assert_eq!(s.mask11(MaskHow11::Block, 1 << 2), 0);
        assert_eq!(s.mask11(MaskHow11::Block, 1 << 3), 1 << 2);
        assert_eq!(s.blocked11(), (1 << 2) | (1 << 3));
    }

    #[test]
    fn workloop_clamps_and_drains_highest_first() {
        let mut w = Workloop11::new(Qos11::Utility, Qos11::UserInitiated).unwrap();
        let low = w.submit11(1, Qos11::Background);
        assert_eq!(low.effective, Qos11::Utility);
        let high = w.submit11(2, Qos11::UserInteractive);
        assert_eq!(high.effective, Qos11::UserInitiated);
        w.submit11(3, Qos11::UserInitiated);
        w.submit11(4, Qos11::Default);
        let order: Vec<u64> = w.drain11().iter().map(|i| i.id).collect();
        assert_eq!(order, vec![2, 3, 4, 1]);
        assert_eq!(w.stats().clamped_down, 1);
        assert_eq!(w.stats().raised_to_floor, 1);
        assert_eq!(w.stats().drained, 4);
    }

    #[test]
    fn workloop_refuses_inverted_bounds() {
        assert!(Workloop11::new(Qos11::UserInitiated, Qos11::Utility).is_err());
        assert!(Workloop11::new(Qos11::Default, Qos11::Default).is_ok());
    }

    #[test]
    fn audit_token_words_round_trip() {
        let token = AuditToken11 {
            auid: 501,
            euid: 501,
            egid: 20,
            ruid: 501,
            rgid: 20,
            pid: 4242,
            asid: 0,
            pidversion: 3,
        };
        assert_eq!(AuditToken11::from_words11(token.to_words11()), token);
    }

    #[test]
    fn recycled_pid_invalidates_the_old_token() {
        let mut table = ProcessTable11::new();
        assert_eq!(table.spawn11(100, 501).unwrap(), 1);
        let old = table.token11(100, 501).unwrap();
        assert_eq!(table.validate11(&old), TokenVerdict11::Valid);
        table.exit11(100).unwrap();
        assert_eq!(table.validate11(&old), TokenVerdict11::NoSuchProcess);
        assert_eq!(table.spawn11(100, 501).unwrap(), 2);
        assert_eq!(table.validate11(&old), TokenVerdict11::StaleVersion);
        assert!(!table.is_current11(&old));
        let fresh = table.token11(100, 501).unwrap();
        assert!(table.is_current11(&fresh));
    }

    #[test]
    fn forged_euid_fails_validation() {
        let mut table = ProcessTable11::new();
        table.spawn11(7, 501).unwrap();
        let mut token = table.token11(7, 501).unwrap();
        token.euid = 0;
        assert_eq!(table.validate11(&token), TokenVerdict11::CredentialMismatch);
        assert!(table.spawn11(7, 501).is_err());
        assert!(table.spawn11(0, 501).is_err());
        assert!(table.exit11(999).is_err());
    }
}
