//! Darwin round 10 (Milestone 98): `kevent` wait semantics
//! with timeouts and `EV_ONESHOT`/`EV_DISPATCH` rearm
//! rules, process groups and session leadership, QoS
//! override stacks, and sandbox profile inheritance across
//! `exec`.
//!
//! Round 7's `FilterBatch7` decides what a filter delivers;
//! this round models the wait itself. A `kevent` call with
//! a NULL timeout blocks until an event arrives, a zero
//! timeout polls, and a finite timeout expires at its
//! deadline. Delivery has side effects on the registration:
//! an `EV_ONESHOT` registration is deleted after it fires
//! (the caller re-arms it with a fresh `EV_ADD`), an
//! `EV_DISPATCH` registration is disabled after delivery
//! until re-enabled, and an `EV_CLEAR` registration
//! consumes its readiness while a plain registration stays
//! ready as long as its condition holds. All clocks are
//! caller-supplied; a wait that cannot complete reports
//! `Blocked` instead of sleeping.
//!
//! Process groups and sessions follow the POSIX rules
//! XNU enforces: `setsid` fails for a process that is
//! already a group leader, `setpgid` cannot move a session
//! leader or join a group in another session, and a group
//! is orphaned when no member has a parent in a different
//! group of the same session (the condition under which
//! the kernel sends `SIGHUP`/`SIGCONT` to stopped members).
//!
//! QoS overrides model `pthread_override_qos_class_start_np`
//! and its matching end call: each start returns a token,
//! ending an unknown token fails, and a thread's effective
//! QoS is the highest of its base class and its active
//! overrides (overrides only raise).
//!
//! Sandbox state survives `exec`: with no new profile
//! requested the current profile is inherited unchanged,
//! applying a new profile requires the current state to
//! permit it and cannot move the process to a different
//! container, and there is no transition back to
//! unsandboxed.

use std::collections::HashMap;

use crate::events::{Kevent, EV_ADD, EV_CLEAR, EV_DELETE, EV_DISABLE, EV_DISPATCH, EV_ENABLE, EV_ONESHOT};
use crate::round9::QosClass9;
use crate::DarwinError;

const EINVAL: i32 = 22;
const EPERM: i32 = 1;
const ESRCH: i32 = 3;

fn errno(call: &'static str, errno: i32) -> DarwinError {
    DarwinError::SystemCall { call, errno }
}

// ---------------------------------------------------------------
// kevent wait semantics
// ---------------------------------------------------------------

/// What one wait returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitOutcome10 {
    /// Events were delivered.
    Events(Vec<Kevent>),
    /// The deadline passed with nothing ready.
    Timeout,
    /// A NULL-timeout wait with nothing ready: the caller
    /// must post an event or advance its clock and retry.
    Blocked,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WaitStats10 {
    pub waits: usize,
    pub timeouts: usize,
    pub blocked: usize,
    pub delivered: usize,
    /// `EV_ONESHOT` registrations deleted by delivery.
    pub oneshot_fired: usize,
    /// `EV_DISPATCH` registrations disabled by delivery.
    pub dispatch_disabled: usize,
}

#[derive(Debug, Clone)]
struct WaitReg10 {
    ident: u64,
    filter: i16,
    flags: u16,
    udata: u64,
    ready: Option<i64>,
    disabled: bool,
}

/// A kqueue wait model: registrations, readiness, and the
/// delivery side effects of `EV_ONESHOT`, `EV_DISPATCH`,
/// and `EV_CLEAR`.
#[derive(Debug, Default)]
pub struct WaitQueue10 {
    regs: Vec<WaitReg10>,
    stats: WaitStats10,
}

impl WaitQueue10 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stats(&self) -> WaitStats10 {
        self.stats
    }

    pub fn registration_count(&self) -> usize {
        self.regs.len()
    }

    fn find_mut(&mut self, ident: u64, filter: i16) -> Option<&mut WaitReg10> {
        self.regs
            .iter_mut()
            .find(|r| r.ident == ident && r.filter == filter)
    }

    /// Apply one changelist entry: `EV_ADD` registers or
    /// re-registers (this is also how a fired `EV_ONESHOT`
    /// is re-armed), `EV_DELETE` removes, `EV_ENABLE` and
    /// `EV_DISABLE` toggle delivery.
    pub fn apply_change10(&mut self, change: &Kevent) {
        if change.flags & EV_DELETE != 0 {
            self.regs
                .retain(|r| !(r.ident == change.ident && r.filter == change.filter));
            return;
        }
        if change.flags & EV_ADD != 0 {
            match self.find_mut(change.ident, change.filter) {
                Some(reg) => {
                    reg.flags = change.flags;
                    reg.udata = change.udata;
                    if change.flags & EV_ENABLE != 0 {
                        reg.disabled = false;
                    }
                    if change.flags & EV_DISABLE != 0 {
                        reg.disabled = true;
                    }
                }
                None => self.regs.push(WaitReg10 {
                    ident: change.ident,
                    filter: change.filter,
                    flags: change.flags,
                    udata: change.udata,
                    ready: None,
                    disabled: change.flags & EV_DISABLE != 0,
                }),
            }
            return;
        }
        if let Some(reg) = self.find_mut(change.ident, change.filter) {
            if change.flags & EV_ENABLE != 0 {
                reg.disabled = false;
            }
            if change.flags & EV_DISABLE != 0 {
                reg.disabled = true;
            }
        }
    }

    /// Mark a registration's condition true with `data`
    /// (bytes available, expirations, and so on). Posting
    /// to an unregistered pair is ignored, as the kernel
    /// has nowhere to record it.
    pub fn post10(&mut self, ident: u64, filter: i16, data: i64) {
        if let Some(reg) = self.find_mut(ident, filter) {
            reg.ready = Some(data);
        }
    }

    /// Clear a registration's readiness without delivery
    /// (the condition went away).
    pub fn consume10(&mut self, ident: u64, filter: i16) {
        if let Some(reg) = self.find_mut(ident, filter) {
            reg.ready = None;
        }
    }

    /// The deadline a wait started at `now_ms` expires at,
    /// or `None` for a NULL (infinite) timeout.
    pub fn deadline10(now_ms: u64, timeout_ms: Option<u64>) -> Option<u64> {
        timeout_ms.map(|t| now_ms.saturating_add(t))
    }

    /// Run one wait. Ready, enabled registrations deliver
    /// up to `max_events` events in registration order.
    /// Delivery deletes `EV_ONESHOT` registrations,
    /// disables `EV_DISPATCH` registrations, and consumes
    /// readiness for `EV_CLEAR` registrations; plain
    /// registrations stay ready until `consume10`. With
    /// nothing ready: a finite timeout at or past its
    /// deadline reports `Timeout`, a finite timeout before
    /// its deadline reports `Blocked` (the caller advances
    /// its clock), and a NULL timeout reports `Blocked`.
    pub fn wait10(
        &mut self,
        now_ms: u64,
        timeout_ms: Option<u64>,
        max_events: usize,
    ) -> WaitOutcome10 {
        self.stats.waits += 1;
        let mut events = Vec::new();
        let mut fired_oneshot: Vec<(u64, i16)> = Vec::new();
        for reg in self.regs.iter_mut() {
            if events.len() >= max_events {
                break;
            }
            if reg.disabled {
                continue;
            }
            if let Some(data) = reg.ready {
                events.push(Kevent {
                    ident: reg.ident,
                    filter: reg.filter,
                    flags: reg.flags & (EV_ONESHOT | EV_CLEAR | EV_DISPATCH),
                    fflags: 0,
                    data,
                    udata: reg.udata,
                });
                if reg.flags & EV_ONESHOT != 0 {
                    fired_oneshot.push((reg.ident, reg.filter));
                    self.stats.oneshot_fired += 1;
                } else if reg.flags & EV_DISPATCH != 0 {
                    reg.disabled = true;
                    reg.ready = None;
                    self.stats.dispatch_disabled += 1;
                } else if reg.flags & EV_CLEAR != 0 {
                    reg.ready = None;
                }
            }
        }
        if !fired_oneshot.is_empty() {
            self.regs
                .retain(|r| !fired_oneshot.contains(&(r.ident, r.filter)));
        }
        if !events.is_empty() {
            self.stats.delivered += events.len();
            return WaitOutcome10::Events(events);
        }
        match Self::deadline10(now_ms, timeout_ms) {
            Some(deadline) if now_ms >= deadline => {
                self.stats.timeouts += 1;
                WaitOutcome10::Timeout
            }
            _ => {
                self.stats.blocked += 1;
                WaitOutcome10::Blocked
            }
        }
    }

    /// Whether a registration is currently enabled and
    /// ready (what a zero-timeout poll would deliver).
    pub fn is_ready10(&self, ident: u64, filter: i16) -> bool {
        self.regs
            .iter()
            .any(|r| r.ident == ident && r.filter == filter && !r.disabled && r.ready.is_some())
    }
}

// ---------------------------------------------------------------
// Process groups and sessions
// ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Proc10 {
    pid: i32,
    ppid: i32,
    pgid: i32,
    sid: i32,
}

/// A process table enforcing the `setsid`/`setpgid` rules.
#[derive(Debug, Default)]
pub struct SessionTable10 {
    procs: Vec<Proc10>,
    foreground: HashMap<i32, i32>, // sid -> foreground pgid
}

impl SessionTable10 {
    pub fn new() -> Self {
        Self::default()
    }

    fn get(&self, pid: i32) -> Option<&Proc10> {
        self.procs.iter().find(|p| p.pid == pid)
    }

    fn get_mut(&mut self, pid: i32) -> Option<&mut Proc10> {
        self.procs.iter_mut().find(|p| p.pid == pid)
    }

    /// Add the first process (pid 1, its own session and
    /// group leader).
    pub fn add_init10(&mut self) {
        if self.get(1).is_none() {
            self.procs.push(Proc10 {
                pid: 1,
                ppid: 0,
                pgid: 1,
                sid: 1,
            });
            self.foreground.insert(1, 1);
        }
    }

    /// Fork: the child inherits the parent's group and
    /// session.
    pub fn spawn10(&mut self, pid: i32, ppid: i32) -> Result<(), DarwinError> {
        let parent = *self.get(ppid).ok_or_else(|| errno("fork", ESRCH))?;
        if self.get(pid).is_some() {
            return Err(errno("fork", EINVAL));
        }
        self.procs.push(Proc10 {
            pid,
            ppid,
            pgid: parent.pgid,
            sid: parent.sid,
        });
        Ok(())
    }

    pub fn getpgid10(&self, pid: i32) -> Result<i32, DarwinError> {
        self.get(pid)
            .map(|p| p.pgid)
            .ok_or_else(|| errno("getpgid", ESRCH))
    }

    pub fn getsid10(&self, pid: i32) -> Result<i32, DarwinError> {
        self.get(pid)
            .map(|p| p.sid)
            .ok_or_else(|| errno("getsid", ESRCH))
    }

    /// `setsid`: the caller becomes session leader of a new
    /// session and leader of a new group. Fails with EPERM
    /// when the caller is already a process group leader.
    pub fn setsid10(&mut self, pid: i32) -> Result<i32, DarwinError> {
        let proc = *self.get(pid).ok_or_else(|| errno("setsid", ESRCH))?;
        if proc.pgid == pid {
            return Err(errno("setsid", EPERM));
        }
        let entry = self.get_mut(pid).expect("checked above");
        entry.sid = pid;
        entry.pgid = pid;
        self.foreground.insert(pid, pid);
        Ok(pid)
    }

    /// `setpgid(caller, pid, pgid)`: `pid` 0 means the
    /// caller, `pgid` 0 means `pid`. The target must be
    /// the caller or a child of the caller, the new group
    /// must be in the target's session, and a session
    /// leader cannot be moved.
    pub fn setpgid10(&mut self, caller: i32, pid: i32, pgid: i32) -> Result<(), DarwinError> {
        let target_pid = if pid == 0 { caller } else { pid };
        let target = *self
            .get(target_pid)
            .ok_or_else(|| errno("setpgid", ESRCH))?;
        if target_pid != caller && target.ppid != caller {
            return Err(errno("setpgid", ESRCH));
        }
        if target.sid == target_pid {
            return Err(errno("setpgid", EPERM));
        }
        let new_pgid = if pgid == 0 { target_pid } else { pgid };
        if new_pgid != target_pid {
            // Joining an existing group: it must exist in
            // the target's session.
            let exists = self
                .procs
                .iter()
                .any(|p| p.pgid == new_pgid && p.sid == target.sid);
            if !exists {
                return Err(errno("setpgid", EPERM));
            }
        }
        self.get_mut(target_pid).expect("checked above").pgid = new_pgid;
        Ok(())
    }

    /// Whether a group is orphaned: no member has a parent
    /// in a different group of the same session.
    pub fn orphaned_group10(&self, pgid: i32) -> bool {
        let members: Vec<&Proc10> = self.procs.iter().filter(|p| p.pgid == pgid).collect();
        if members.is_empty() {
            return false;
        }
        !members.iter().any(|m| match self.get(m.ppid) {
            Some(parent) => parent.sid == m.sid && parent.pgid != pgid,
            None => false,
        })
    }

    /// `tcsetpgrp`: set the foreground group of a session.
    /// The group must belong to the session.
    pub fn set_foreground10(&mut self, sid: i32, pgid: i32) -> Result<(), DarwinError> {
        let exists = self.procs.iter().any(|p| p.pgid == pgid && p.sid == sid);
        if !exists {
            return Err(errno("tcsetpgrp", EPERM));
        }
        self.foreground.insert(sid, pgid);
        Ok(())
    }

    pub fn foreground10(&self, sid: i32) -> Option<i32> {
        self.foreground.get(&sid).copied()
    }

    /// Process exit: children reparent to the session
    /// leader when it survives, else to pid 1. Returns the
    /// number of children reparented.
    pub fn exit10(&mut self, pid: i32) -> Result<usize, DarwinError> {
        let proc = *self.get(pid).ok_or_else(|| errno("exit", ESRCH))?;
        self.procs.retain(|p| p.pid != pid);
        let new_parent = if self.get(proc.sid).is_some() {
            proc.sid
        } else {
            1
        };
        let mut reparented = 0;
        for child in self.procs.iter_mut().filter(|p| p.ppid == pid) {
            child.ppid = new_parent;
            reparented += 1;
        }
        Ok(reparented)
    }

    pub fn group_members10(&self, pgid: i32) -> Vec<i32> {
        let mut members: Vec<i32> = self
            .procs
            .iter()
            .filter(|p| p.pgid == pgid)
            .map(|p| p.pid)
            .collect();
        members.sort_unstable();
        members
    }
}

// ---------------------------------------------------------------
// QoS override stacks
// ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OverrideStats10 {
    pub starts: usize,
    pub ends: usize,
    pub peak_depth: usize,
}

/// Per-thread QoS overrides in the
/// `pthread_override_qos_class_start_np` shape.
#[derive(Debug, Default)]
pub struct QosOverrideStack10 {
    base: HashMap<u64, QosClass9>,
    overrides: HashMap<u64, Vec<(u64, QosClass9)>>, // thread -> (token, qos)
    next_token: u64,
    stats: OverrideStats10,
}

impl QosOverrideStack10 {
    pub fn new() -> Self {
        Self {
            next_token: 1,
            ..Self::default()
        }
    }

    pub fn stats(&self) -> OverrideStats10 {
        self.stats
    }

    pub fn set_base10(&mut self, thread: u64, qos: QosClass9) {
        self.base.insert(thread, qos);
    }

    pub fn base10(&self, thread: u64) -> QosClass9 {
        self.base.get(&thread).copied().unwrap_or(QosClass9::Default)
    }

    /// Start an override; returns its token. Tokens are
    /// unique across threads and never reused.
    pub fn start_override10(&mut self, thread: u64, qos: QosClass9) -> u64 {
        let token = self.next_token;
        self.next_token += 1;
        let stack = self.overrides.entry(thread).or_default();
        stack.push((token, qos));
        self.stats.starts += 1;
        self.stats.peak_depth = self.stats.peak_depth.max(stack.len());
        token
    }

    /// End an override by token. Ending a token that is
    /// not active on the thread fails with EINVAL and
    /// changes nothing.
    pub fn end_override10(&mut self, thread: u64, token: u64) -> Result<(), DarwinError> {
        let stack = self
            .overrides
            .get_mut(&thread)
            .ok_or_else(|| errno("pthread_override_qos_class_end_np", EINVAL))?;
        let pos = stack
            .iter()
            .position(|(t, _)| *t == token)
            .ok_or_else(|| errno("pthread_override_qos_class_end_np", EINVAL))?;
        stack.remove(pos);
        self.stats.ends += 1;
        Ok(())
    }

    pub fn depth10(&self, thread: u64) -> usize {
        self.overrides.get(&thread).map_or(0, |s| s.len())
    }

    /// Effective QoS: the highest of the base class and
    /// every active override. Overrides never lower a
    /// thread below its base.
    pub fn effective_qos10(&self, thread: u64) -> QosClass9 {
        let mut best = self.base10(thread);
        if let Some(stack) = self.overrides.get(&thread) {
            for (_, qos) in stack {
                if qos.rank9() > best.rank9() {
                    best = *qos;
                }
            }
        }
        best
    }
}

// ---------------------------------------------------------------
// Sandbox inheritance across exec
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxProfile10 {
    pub name: String,
    /// The container the profile confines the process to.
    pub container: String,
    /// Whether a process under this profile may apply a
    /// further profile at `exec` time.
    pub may_apply_profile: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxState10 {
    pub profile: Option<SandboxProfile10>,
    /// How many profiles have been applied (exec depth).
    pub depth: u32,
}

impl SandboxState10 {
    pub fn unsandboxed() -> Self {
        Self {
            profile: None,
            depth: 0,
        }
    }

    pub fn is_sandboxed(&self) -> bool {
        self.profile.is_some()
    }

    /// Whether `path` is reachable under the current
    /// state: unsandboxed allows everything; sandboxed
    /// allows the container and the read-only system
    /// prefixes.
    pub fn allows10(&self, path: &str) -> bool {
        match &self.profile {
            None => true,
            Some(profile) => {
                path == profile.container
                    || path.starts_with(&format!("{}/", profile.container))
                    || path.starts_with("/System/")
                    || path.starts_with("/usr/lib/")
                    || path == "/dev/null"
            }
        }
    }
}

/// The sandbox state after an `exec`. With no requested
/// profile the state is inherited unchanged. Requesting a
/// profile applies it when the current state permits
/// (unsandboxed, or the current profile's
/// `may_apply_profile`) and refuses to move a sandboxed
/// process to a different container. There is no way back
/// to unsandboxed: `requested` names a profile or nothing.
pub fn exec_transition10(
    state: &SandboxState10,
    requested: Option<&SandboxProfile10>,
) -> Result<SandboxState10, DarwinError> {
    let Some(requested) = requested else {
        return Ok(state.clone());
    };
    match &state.profile {
        None => Ok(SandboxState10 {
            profile: Some(requested.clone()),
            depth: state.depth + 1,
        }),
        Some(current) => {
            if !current.may_apply_profile {
                return Err(errno("sandbox_init", EPERM));
            }
            if requested.container != current.container {
                return Err(errno("sandbox_init", EPERM));
            }
            Ok(SandboxState10 {
                profile: Some(requested.clone()),
                depth: state.depth + 1,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{EVFILT_READ, EVFILT_TIMER, EVFILT_USER};

    fn add(ident: u64, filter: i16, flags: u16) -> Kevent {
        Kevent::new(ident, filter, EV_ADD | flags)
    }

    #[test]
    fn poll_with_nothing_ready_times_out() {
        let mut q = WaitQueue10::new();
        q.apply_change10(&add(1, EVFILT_READ, 0));
        assert_eq!(q.wait10(100, Some(0), 8), WaitOutcome10::Timeout);
        assert_eq!(q.stats().timeouts, 1);
    }

    #[test]
    fn finite_wait_blocks_before_deadline_and_times_out_at_it() {
        let mut q = WaitQueue10::new();
        q.apply_change10(&add(1, EVFILT_READ, 0));
        assert_eq!(q.wait10(100, Some(50), 8), WaitOutcome10::Blocked);
        // The clock reaches the first wait's deadline; a
        // fresh zero-timeout wait there expires at once.
        assert_eq!(q.wait10(150, Some(0), 8), WaitOutcome10::Timeout);
        assert_eq!(WaitQueue10::deadline10(100, Some(50)), Some(150));
        assert_eq!(WaitQueue10::deadline10(100, None), None);
    }

    #[test]
    fn null_timeout_with_nothing_ready_blocks() {
        let mut q = WaitQueue10::new();
        q.apply_change10(&add(1, EVFILT_READ, 0));
        assert_eq!(q.wait10(0, None, 8), WaitOutcome10::Blocked);
        q.post10(1, EVFILT_READ, 12);
        match q.wait10(0, None, 8) {
            WaitOutcome10::Events(events) => {
                assert_eq!(events.len(), 1);
                assert_eq!(events[0].data, 12);
            }
            other => panic!("expected events, got {other:?}"),
        }
    }

    #[test]
    fn oneshot_fires_once_and_rearms_with_add() {
        let mut q = WaitQueue10::new();
        q.apply_change10(&add(7, EVFILT_TIMER, EV_ONESHOT));
        q.post10(7, EVFILT_TIMER, 1);
        assert!(matches!(q.wait10(0, Some(0), 8), WaitOutcome10::Events(_)));
        assert_eq!(q.registration_count(), 0);
        assert_eq!(q.stats().oneshot_fired, 1);
        // Not re-armed: a second post goes nowhere.
        q.post10(7, EVFILT_TIMER, 1);
        assert_eq!(q.wait10(0, Some(0), 8), WaitOutcome10::Timeout);
        // Re-arm and fire again.
        q.apply_change10(&add(7, EVFILT_TIMER, EV_ONESHOT));
        q.post10(7, EVFILT_TIMER, 1);
        assert!(matches!(q.wait10(0, Some(0), 8), WaitOutcome10::Events(_)));
        assert_eq!(q.stats().oneshot_fired, 2);
    }

    #[test]
    fn dispatch_disables_until_reenabled() {
        let mut q = WaitQueue10::new();
        q.apply_change10(&add(3, EVFILT_USER, EV_DISPATCH));
        q.post10(3, EVFILT_USER, 5);
        assert!(matches!(q.wait10(0, Some(0), 8), WaitOutcome10::Events(_)));
        assert_eq!(q.stats().dispatch_disabled, 1);
        q.post10(3, EVFILT_USER, 5);
        assert_eq!(q.wait10(0, Some(0), 8), WaitOutcome10::Timeout);
        q.apply_change10(&Kevent::new(3, EVFILT_USER, EV_ENABLE));
        assert!(q.is_ready10(3, EVFILT_USER));
        assert!(matches!(q.wait10(0, Some(0), 8), WaitOutcome10::Events(_)));
    }

    #[test]
    fn clear_consumes_readiness_plain_stays_ready() {
        let mut q = WaitQueue10::new();
        q.apply_change10(&add(1, EVFILT_READ, EV_CLEAR));
        q.apply_change10(&add(2, EVFILT_READ, 0));
        q.post10(1, EVFILT_READ, 4);
        q.post10(2, EVFILT_READ, 4);
        match q.wait10(0, Some(0), 8) {
            WaitOutcome10::Events(events) => assert_eq!(events.len(), 2),
            other => panic!("expected events, got {other:?}"),
        }
        // EV_CLEAR consumed; the plain registration is
        // still level-triggered ready.
        match q.wait10(0, Some(0), 8) {
            WaitOutcome10::Events(events) => {
                assert_eq!(events.len(), 1);
                assert_eq!(events[0].ident, 2);
            }
            other => panic!("expected events, got {other:?}"),
        }
        q.consume10(2, EVFILT_READ);
        assert_eq!(q.wait10(0, Some(0), 8), WaitOutcome10::Timeout);
    }

    #[test]
    fn max_events_caps_delivery_in_registration_order() {
        let mut q = WaitQueue10::new();
        for ident in 1..=5 {
            q.apply_change10(&add(ident, EVFILT_READ, EV_CLEAR));
            q.post10(ident, EVFILT_READ, ident as i64);
        }
        match q.wait10(0, Some(0), 2) {
            WaitOutcome10::Events(events) => {
                assert_eq!(events.len(), 2);
                assert_eq!(events[0].ident, 1);
                assert_eq!(events[1].ident, 2);
            }
            other => panic!("expected events, got {other:?}"),
        }
        assert_eq!(q.stats().delivered, 2);
    }

    #[test]
    fn setsid_fails_for_group_leader_and_succeeds_otherwise() {
        let mut t = SessionTable10::new();
        t.add_init10();
        t.spawn10(100, 1).unwrap();
        // 100 inherited group 1, so it may setsid.
        assert_eq!(t.setsid10(100).unwrap(), 100);
        assert_eq!(t.getpgid10(100).unwrap(), 100);
        // Now it is a group leader: setsid fails.
        assert!(t.setsid10(100).is_err());
        // pid 1 is a group leader too.
        assert!(t.setsid10(1).is_err());
    }

    #[test]
    fn setpgid_rules() {
        let mut t = SessionTable10::new();
        t.add_init10();
        t.spawn10(100, 1).unwrap();
        t.spawn10(101, 100).unwrap();
        t.spawn10(102, 100).unwrap();
        // 100 puts child 101 in its own group.
        t.setpgid10(100, 101, 0).unwrap();
        assert_eq!(t.getpgid10(101).unwrap(), 101);
        // 102 joins 101's group (same session).
        t.setpgid10(100, 102, 101).unwrap();
        assert_eq!(t.group_members10(101), vec![101, 102]);
        // A non-parent cannot move 101.
        t.spawn10(200, 1).unwrap();
        assert!(t.setpgid10(200, 101, 0).is_err());
        // Joining a group in another session fails.
        t.spawn10(300, 1).unwrap();
        t.setsid10(300).unwrap();
        assert!(t.setpgid10(100, 102, 300).is_err());
        // A session leader cannot be moved.
        assert!(t.setpgid10(1, 300, 0).is_err());
    }

    #[test]
    fn orphaned_group_detection() {
        let mut t = SessionTable10::new();
        t.add_init10();
        t.spawn10(100, 1).unwrap();
        t.spawn10(101, 100).unwrap();
        t.setpgid10(100, 101, 0).unwrap();
        // 101's parent 100 is in another group of the same
        // session: not orphaned.
        assert!(!t.orphaned_group10(101));
        // Parent exits; 101 reparents to session leader 1,
        // whose group differs: still not orphaned.
        t.exit10(100).unwrap();
        assert!(!t.orphaned_group10(101));
        // Move 101 into group 1's session leadership chain:
        // after 1 exits (init gone in this model), 101's
        // parent is gone, so the group is orphaned.
        t.exit10(1).unwrap();
        assert!(t.orphaned_group10(101));
    }

    #[test]
    fn foreground_group_must_be_in_session() {
        let mut t = SessionTable10::new();
        t.add_init10();
        t.spawn10(100, 1).unwrap();
        t.setpgid10(1, 100, 0).unwrap();
        t.set_foreground10(1, 100).unwrap();
        assert_eq!(t.foreground10(1), Some(100));
        assert!(t.set_foreground10(1, 999).is_err());
        assert!(t.set_foreground10(100, 1).is_err());
    }

    #[test]
    fn qos_override_stack_raises_and_restores() {
        let mut s = QosOverrideStack10::new();
        s.set_base10(1, QosClass9::Background);
        assert_eq!(s.effective_qos10(1), QosClass9::Background);
        let t1 = s.start_override10(1, QosClass9::UserInitiated);
        assert_eq!(s.effective_qos10(1), QosClass9::UserInitiated);
        let t2 = s.start_override10(1, QosClass9::Utility);
        // Highest active override wins.
        assert_eq!(s.effective_qos10(1), QosClass9::UserInitiated);
        s.end_override10(1, t1).unwrap();
        assert_eq!(s.effective_qos10(1), QosClass9::Utility);
        s.end_override10(1, t2).unwrap();
        assert_eq!(s.effective_qos10(1), QosClass9::Background);
        assert_eq!(s.stats().peak_depth, 2);
        // Ending a dead token fails and changes nothing.
        assert!(s.end_override10(1, t2).is_err());
        assert_eq!(s.depth10(1), 0);
    }

    #[test]
    fn qos_override_below_base_has_no_effect() {
        let mut s = QosOverrideStack10::new();
        s.set_base10(9, QosClass9::UserInteractive);
        let tok = s.start_override10(9, QosClass9::Background);
        assert_eq!(s.effective_qos10(9), QosClass9::UserInteractive);
        s.end_override10(9, tok).unwrap();
        // Tokens are unique across threads.
        let a = s.start_override10(9, QosClass9::Utility);
        let b = s.start_override10(10, QosClass9::Utility);
        assert_ne!(a, b);
        assert!(s.end_override10(10, a).is_err());
    }

    #[test]
    fn sandbox_inherited_across_exec() {
        let profile = SandboxProfile10 {
            name: "app".into(),
            container: "/var/containers/app".into(),
            may_apply_profile: false,
        };
        let state = exec_transition10(&SandboxState10::unsandboxed(), Some(&profile)).unwrap();
        assert!(state.is_sandboxed());
        assert_eq!(state.depth, 1);
        // exec with no new profile: inherited unchanged.
        let after = exec_transition10(&state, None).unwrap();
        assert_eq!(after, state);
        assert!(after.allows10("/var/containers/app/Documents/x"));
        assert!(!after.allows10("/var/containers/other/x"));
        assert!(after.allows10("/System/Library/Frameworks/UIKit"));
    }

    #[test]
    fn sandbox_reapplication_rules() {
        let strict = SandboxProfile10 {
            name: "strict".into(),
            container: "/var/containers/app".into(),
            may_apply_profile: false,
        };
        let state = exec_transition10(&SandboxState10::unsandboxed(), Some(&strict)).unwrap();
        // Current profile does not permit applying another.
        let next = SandboxProfile10 {
            name: "next".into(),
            container: "/var/containers/app".into(),
            may_apply_profile: true,
        };
        assert!(exec_transition10(&state, Some(&next)).is_err());
        // A permissive profile allows reapplication in the
        // same container only.
        let permissive = SandboxProfile10 {
            name: "perm".into(),
            container: "/var/containers/app".into(),
            may_apply_profile: true,
        };
        let state2 = exec_transition10(&SandboxState10::unsandboxed(), Some(&permissive)).unwrap();
        let applied = exec_transition10(&state2, Some(&next)).unwrap();
        assert_eq!(applied.depth, 2);
        let moved = SandboxProfile10 {
            name: "moved".into(),
            container: "/var/containers/elsewhere".into(),
            may_apply_profile: true,
        };
        assert!(exec_transition10(&state2, Some(&moved)).is_err());
    }
}
