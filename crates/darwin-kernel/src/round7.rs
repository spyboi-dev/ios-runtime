//! Darwin round 14 (Milestone 86): kqueue filter behaviors,
//! changelist validation with receipts, posix_spawn file
//! actions, and thread QoS override inheritance.
//!
//! Syscall numbers are the xnu-8796 `bsd/kern/syscalls.master`
//! values already tabled in `syscalls.rs`: `kqueue` 362,
//! `kevent` 363, `kevent64` 369, `posix_spawn` 244,
//! `bsdthread_create` 360, `bsdthread_ctl` 478,
//! `thread_selfid` 372. The `NOTE_*` filter flags are the
//! `sys/event.h` values, the spawn flags are the
//! `sys/spawn.h` values, and the QoS classes are the
//! `sys/qos.h` values, all checked against the iPhoneOS 16.5
//! SDK headers.
//!
//! The filter layer sits over the real [`Kqueue`]: READ and
//! WRITE registrations pass through to it, while PROC,
//! VNODE, MACHPORT, TIMER (with unit conversion and absolute
//! deadlines), USER (with fflags manipulation), and SIGNAL
//! (with coalescing counts) carry their filter-specific
//! state here. Waits never block: `poll7` reports what is
//! ready at a caller-supplied instant.

use std::collections::{HashMap, HashSet};

use crate::events::{
    Kevent, Kqueue, EV_ADD, EV_DELETE, EV_DISABLE, EV_ENABLE, EV_EOF, EV_ERROR,
    EV_ONESHOT, EV_RECEIPT, EVFILT_MACHPORT, EVFILT_PROC, EVFILT_READ, EVFILT_SIGNAL,
    EVFILT_TIMER, EVFILT_USER, EVFILT_VNODE, EVFILT_WRITE,
};
use crate::files::GuestFdTable;
use crate::DarwinError;

const EINVAL: i32 = 22;
const ENOENT: i32 = 2;
const EBADF: i32 = 9;

fn errno(call: &'static str, errno: i32) -> DarwinError {
    DarwinError::SystemCall { call, errno }
}

// ---------------------------------------------------------------
// Filter flags (sys/event.h)
// ---------------------------------------------------------------

pub const NOTE_DELETE7: u32 = 0x0000_0001;
pub const NOTE_WRITE7: u32 = 0x0000_0002;
pub const NOTE_EXTEND7: u32 = 0x0000_0004;
pub const NOTE_ATTRIB7: u32 = 0x0000_0008;
pub const NOTE_LINK7: u32 = 0x0000_0010;
pub const NOTE_RENAME7: u32 = 0x0000_0020;
pub const NOTE_REVOKE7: u32 = 0x0000_0040;

pub const NOTE_TRACK7: u32 = 0x0000_0001;
pub const NOTE_TRACKERR7: u32 = 0x0000_0002;
pub const NOTE_CHILD7: u32 = 0x0000_0004;
pub const NOTE_EXIT7: u32 = 0x8000_0000;
pub const NOTE_FORK7: u32 = 0x4000_0000;
pub const NOTE_EXEC7: u32 = 0x2000_0000;
pub const NOTE_SIGNAL7: u32 = 0x0800_0000;

pub const NOTE_SECONDS7: u32 = 0x0000_0001;
pub const NOTE_USECONDS7: u32 = 0x0000_0002;
pub const NOTE_NSECONDS7: u32 = 0x0000_0004;
pub const NOTE_ABSOLUTE7: u32 = 0x0000_0008;
pub const NOTE_LEEWAY7: u32 = 0x0000_0010;

pub const NOTE_TRIGGER7: u32 = 0x0100_0000;
pub const NOTE_FFNOP7: u32 = 0x0000_0000;
pub const NOTE_FFAND7: u32 = 0x4000_0000;
pub const NOTE_FFOR7: u32 = 0x8000_0000;
pub const NOTE_FFCOPY7: u32 = 0xc000_0000;
pub const NOTE_FFCTRLMASK7: u32 = 0xc000_0000;
pub const NOTE_FFLAGSMASK7: u32 = 0x00ff_ffff;

/// `EV_TRIGGER` in the flags word: same effect as
/// `NOTE_TRIGGER` for `EVFILT_USER`.
pub const EV_TRIGGER7: u16 = 0x0100;

pub const MACH_RCV_MSG7: u32 = 0x0000_0002;
pub const MACH_RCV_LARGE7: u32 = 0x0000_0004;
pub const MACH_RCV_LARGE_IDENTITY7: u32 = 0x0000_0008;

/// Highest valid signal number for `EVFILT_SIGNAL` (NSIG-1
/// on Darwin).
pub const MAX_SIGNAL7: u64 = 31;

const KNOWN_FILTERS7: [i16; 7] = [
    EVFILT_READ,
    EVFILT_WRITE,
    EVFILT_VNODE,
    EVFILT_PROC,
    EVFILT_SIGNAL,
    EVFILT_TIMER,
    EVFILT_USER,
];

fn is_known_filter7(filter: i16) -> bool {
    KNOWN_FILTERS7.contains(&filter) || filter == EVFILT_MACHPORT
}

// ---------------------------------------------------------------
// Filter registrations
// ---------------------------------------------------------------

#[derive(Debug, Clone)]
struct ProcWatch7 {
    pid: i32,
    fflags: u32,
    udata: u64,
    oneshot: bool,
    disabled: bool,
    latched: u32,
    exit_status: i64,
    fork_child: Option<i32>,
    signal_seen: Option<i32>,
}

#[derive(Debug, Clone)]
struct VnodeWatch7 {
    fd: i32,
    fflags: u32,
    udata: u64,
    oneshot: bool,
    disabled: bool,
    latched: u32,
}

#[derive(Debug, Clone)]
struct MachPortWatch7 {
    port: u64,
    udata: u64,
    oneshot: bool,
    disabled: bool,
    pending_msgs: u64,
    dead: bool,
}

#[derive(Debug, Clone)]
struct TimerWatch7 {
    ident: u64,
    unit_ns: u64,
    absolute: bool,
    period_ns: u64,
    next_deadline_ns: u64,
    leeway_ns: u64,
    udata: u64,
    oneshot: bool,
    disabled: bool,
}

#[derive(Debug, Clone)]
struct UserWatch7 {
    ident: u64,
    stored_fflags: u32,
    udata: u64,
    oneshot: bool,
    disabled: bool,
    triggered: bool,
    trigger_data: i64,
}

#[derive(Debug, Clone)]
struct SignalWatch7 {
    signum: i32,
    udata: u64,
    oneshot: bool,
    disabled: bool,
    count: i64,
}

/// Delivery statistics for one [`FilterBatch7`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FilterStats7 {
    pub delivered: usize,
    pub proc_exits: usize,
    pub timer_expirations: u64,
    pub signals_coalesced: i64,
    pub receipts: usize,
    pub change_errors: usize,
}

/// The kqueue filter-behavior layer. READ/WRITE pass through
/// to the inner [`Kqueue`]; the other filters keep their
/// state here so their delivery rules (terminal notes,
/// coalescing, absolute deadlines, fflags manipulation) run
/// for real.
#[derive(Debug, Default)]
pub struct FilterBatch7 {
    inner: Kqueue,
    procs: Vec<ProcWatch7>,
    vnodes: Vec<VnodeWatch7>,
    machports: Vec<MachPortWatch7>,
    timers: Vec<TimerWatch7>,
    users: Vec<UserWatch7>,
    signals: Vec<SignalWatch7>,
    stats: FilterStats7,
}

impl FilterBatch7 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stats(&self) -> FilterStats7 {
        self.stats
    }

    /// The recorded unit (nanoseconds per `data` step) and
    /// leeway of a registered timer, as `NOTE_LEEWAY`
    /// recorded them.
    pub fn timer_info7(&self, ident: u64) -> Option<(u64, u64)> {
        self.timers
            .iter()
            .find(|w| w.ident == ident)
            .map(|w| (w.unit_ns, w.leeway_ns))
    }

    pub fn registration_count(&self) -> usize {
        self.inner.registration_count()
            + self.procs.len()
            + self.vnodes.len()
            + self.machports.len()
            + self.timers.len()
            + self.users.len()
            + self.signals.len()
    }

    fn exists(&self, ident: u64, filter: i16) -> bool {
        match filter {
            EVFILT_PROC => self.procs.iter().any(|w| w.pid as u64 == ident),
            EVFILT_VNODE => self.vnodes.iter().any(|w| w.fd as u64 == ident),
            EVFILT_MACHPORT => self.machports.iter().any(|w| w.port == ident),
            EVFILT_TIMER => self.timers.iter().any(|w| w.ident == ident),
            EVFILT_USER => self.users.iter().any(|w| w.ident == ident),
            EVFILT_SIGNAL => self.signals.iter().any(|w| w.signum as u64 == ident),
            _ => self
                .inner
                .registrations()
                .iter()
                .any(|&(i, f)| i == ident && f == filter),
        }
    }

    fn remove(&mut self, ident: u64, filter: i16) {
        match filter {
            EVFILT_PROC => self.procs.retain(|w| w.pid as u64 != ident),
            EVFILT_VNODE => self.vnodes.retain(|w| w.fd as u64 != ident),
            EVFILT_MACHPORT => self.machports.retain(|w| w.port != ident),
            EVFILT_TIMER => self.timers.retain(|w| w.ident != ident),
            EVFILT_USER => self.users.retain(|w| w.ident != ident),
            EVFILT_SIGNAL => self.signals.retain(|w| w.signum as u64 != ident),
            _ => {
                let del = Kevent::new(ident, filter, EV_DELETE);
                self.inner.register(&[del], 0);
            }
        }
    }

    fn set_disabled(&mut self, ident: u64, filter: i16, disabled: bool) {
        match filter {
            EVFILT_PROC => {
                if let Some(w) = self.procs.iter_mut().find(|w| w.pid as u64 == ident) {
                    w.disabled = disabled;
                }
            }
            EVFILT_VNODE => {
                if let Some(w) = self.vnodes.iter_mut().find(|w| w.fd as u64 == ident) {
                    w.disabled = disabled;
                }
            }
            EVFILT_MACHPORT => {
                if let Some(w) = self.machports.iter_mut().find(|w| w.port == ident) {
                    w.disabled = disabled;
                }
            }
            EVFILT_TIMER => {
                if let Some(w) = self.timers.iter_mut().find(|w| w.ident == ident) {
                    w.disabled = disabled;
                }
            }
            EVFILT_USER => {
                if let Some(w) = self.users.iter_mut().find(|w| w.ident == ident) {
                    w.disabled = disabled;
                }
            }
            EVFILT_SIGNAL => {
                if let Some(w) = self.signals.iter_mut().find(|w| w.signum as u64 == ident) {
                    w.disabled = disabled;
                }
            }
            _ => {
                let flag = if disabled { EV_DISABLE } else { EV_ENABLE };
                let change = Kevent::new(ident, filter, flag);
                self.inner.register(&[change], 0);
            }
        }
    }

    /// Validate one changelist entry. Returns the errno the
    /// change fails with, or 0 when it applies.
    fn validate_change(&self, change: &Kevent) -> i32 {
        if !is_known_filter7(change.filter) {
            return EINVAL;
        }
        if change.flags & EV_ADD != 0 && change.flags & EV_DELETE != 0 {
            return EINVAL;
        }
        if change.flags & EV_DELETE != 0 {
            return if self.exists(change.ident, change.filter) {
                0
            } else {
                ENOENT
            };
        }
        if change.flags & (EV_ENABLE | EV_DISABLE) != 0 && change.flags & EV_ADD == 0 {
            return if self.exists(change.ident, change.filter) {
                0
            } else {
                ENOENT
            };
        }
        if change.flags & EV_ADD == 0 {
            // A bare trigger touch (EVFILT_USER) is the one
            // legal no-ADD change.
            if change.filter == EVFILT_USER
                && (change.fflags & NOTE_TRIGGER7 != 0 || change.flags & EV_TRIGGER7 != 0)
            {
                return if self.exists(change.ident, change.filter) {
                    0
                } else {
                    ENOENT
                };
            }
            return EINVAL;
        }
        match change.filter {
            EVFILT_TIMER => {
                let absolute = change.fflags & NOTE_ABSOLUTE7 != 0;
                if !absolute && change.data <= 0 {
                    return EINVAL;
                }
                if absolute && change.data < 0 {
                    return EINVAL;
                }
                let units = change.fflags
                    & (NOTE_SECONDS7 | NOTE_USECONDS7 | NOTE_NSECONDS7);
                if units.count_ones() > 1 {
                    return EINVAL;
                }
                0
            }
            EVFILT_PROC => {
                if change.ident == 0 || change.ident > i32::MAX as u64 {
                    return EINVAL;
                }
                let notes = change.fflags
                    & (NOTE_EXIT7
                        | NOTE_FORK7
                        | NOTE_EXEC7
                        | NOTE_SIGNAL7
                        | NOTE_TRACK7
                        | NOTE_CHILD7
                        | NOTE_TRACKERR7);
                if notes == 0 {
                    return EINVAL;
                }
                0
            }
            EVFILT_SIGNAL => {
                if change.ident == 0 || change.ident > MAX_SIGNAL7 {
                    return EINVAL;
                }
                0
            }
            EVFILT_VNODE => {
                if change.fflags
                    & (NOTE_DELETE7
                        | NOTE_WRITE7
                        | NOTE_EXTEND7
                        | NOTE_ATTRIB7
                        | NOTE_LINK7
                        | NOTE_RENAME7
                        | NOTE_REVOKE7)
                    == 0
                {
                    return EINVAL;
                }
                0
            }
            EVFILT_MACHPORT => {
                if change.fflags
                    & !(MACH_RCV_MSG7 | MACH_RCV_LARGE7 | MACH_RCV_LARGE_IDENTITY7)
                    != 0
                {
                    return EINVAL;
                }
                0
            }
            _ => 0,
        }
    }

    fn apply_change(&mut self, change: &Kevent, now_ns: u64) {
        if change.flags & EV_DELETE != 0 {
            self.remove(change.ident, change.filter);
            return;
        }
        if change.flags & EV_ADD == 0 {
            // EVFILT_USER trigger touch.
            if change.filter == EVFILT_USER {
                self.touch_user(change);
            } else if change.flags & EV_ENABLE != 0 {
                self.set_disabled(change.ident, change.filter, false);
            } else if change.flags & EV_DISABLE != 0 {
                self.set_disabled(change.ident, change.filter, true);
            }
            return;
        }
        let oneshot = change.flags & EV_ONESHOT != 0;
        match change.filter {
            EVFILT_PROC => {
                let watch = ProcWatch7 {
                    pid: change.ident as i32,
                    fflags: change.fflags,
                    udata: change.udata,
                    oneshot,
                    disabled: change.flags & EV_DISABLE != 0,
                    latched: 0,
                    exit_status: 0,
                    fork_child: None,
                    signal_seen: None,
                };
                if let Some(old) = self.procs.iter_mut().find(|w| w.pid == watch.pid) {
                    *old = watch;
                } else {
                    self.procs.push(watch);
                }
            }
            EVFILT_VNODE => {
                let watch = VnodeWatch7 {
                    fd: change.ident as i32,
                    fflags: change.fflags,
                    udata: change.udata,
                    oneshot,
                    disabled: change.flags & EV_DISABLE != 0,
                    latched: 0,
                };
                if let Some(old) = self.vnodes.iter_mut().find(|w| w.fd == watch.fd) {
                    *old = watch;
                } else {
                    self.vnodes.push(watch);
                }
            }
            EVFILT_MACHPORT => {
                let watch = MachPortWatch7 {
                    port: change.ident,
                    udata: change.udata,
                    oneshot,
                    disabled: change.flags & EV_DISABLE != 0,
                    pending_msgs: 0,
                    dead: false,
                };
                if let Some(old) = self.machports.iter_mut().find(|w| w.port == watch.port) {
                    *old = watch;
                } else {
                    self.machports.push(watch);
                }
            }
            EVFILT_TIMER => {
                let unit_ns = if change.fflags & NOTE_SECONDS7 != 0 {
                    1_000_000_000
                } else if change.fflags & NOTE_USECONDS7 != 0 {
                    1_000
                } else if change.fflags & NOTE_NSECONDS7 != 0 {
                    1
                } else {
                    1_000_000
                };
                let absolute = change.fflags & NOTE_ABSOLUTE7 != 0;
                let span_ns = (change.data as u64).saturating_mul(unit_ns);
                let watch = TimerWatch7 {
                    ident: change.ident,
                    unit_ns,
                    absolute,
                    period_ns: if absolute { 0 } else { span_ns },
                    next_deadline_ns: if absolute {
                        span_ns
                    } else {
                        now_ns.saturating_add(span_ns)
                    },
                    leeway_ns: if change.fflags & NOTE_LEEWAY7 != 0 {
                        // The leeway rides in udata for this
                        // layer; the wire form carries it in
                        // ext[1].
                        change.udata
                    } else {
                        0
                    },
                    udata: change.udata,
                    oneshot: oneshot || absolute,
                    disabled: change.flags & EV_DISABLE != 0,
                };
                if let Some(old) = self.timers.iter_mut().find(|w| w.ident == watch.ident) {
                    *old = watch;
                } else {
                    self.timers.push(watch);
                }
            }
            EVFILT_USER => {
                let watch = UserWatch7 {
                    ident: change.ident,
                    stored_fflags: change.fflags & NOTE_FFLAGSMASK7,
                    udata: change.udata,
                    oneshot,
                    disabled: change.flags & EV_DISABLE != 0,
                    triggered: false,
                    trigger_data: 0,
                };
                if let Some(old) = self.users.iter_mut().find(|w| w.ident == watch.ident) {
                    *old = watch;
                } else {
                    self.users.push(watch);
                }
                if change.fflags & NOTE_TRIGGER7 != 0 || change.flags & EV_TRIGGER7 != 0 {
                    self.touch_user(change);
                }
            }
            EVFILT_SIGNAL => {
                let watch = SignalWatch7 {
                    signum: change.ident as i32,
                    udata: change.udata,
                    oneshot,
                    disabled: change.flags & EV_DISABLE != 0,
                    count: 0,
                };
                if let Some(old) = self.signals.iter_mut().find(|w| w.signum == watch.signum) {
                    *old = watch;
                } else {
                    self.signals.push(watch);
                }
            }
            _ => {
                self.inner.register(&[*change], now_ns / 1_000_000);
            }
        }
    }

    fn touch_user(&mut self, change: &Kevent) {
        if let Some(watch) = self.users.iter_mut().find(|w| w.ident == change.ident) {
            let input = change.fflags & NOTE_FFLAGSMASK7;
            match change.fflags & NOTE_FFCTRLMASK7 {
                NOTE_FFAND7 => watch.stored_fflags &= input,
                NOTE_FFOR7 => watch.stored_fflags |= input,
                NOTE_FFCOPY7 => watch.stored_fflags = input,
                _ => {}
            }
            watch.triggered = true;
            watch.trigger_data = change.data;
        }
    }

    /// Apply a `kevent` changelist (363 / `kevent64` 369) at
    /// `now_ns`. Every change is validated before it applies;
    /// a failed change produces an `EV_ERROR` entry carrying
    /// the errno in `data`, and a change with `EV_RECEIPT`
    /// always produces a receipt entry (errno 0 on success).
    /// Returns the receipt/error entries in changelist order.
    pub fn apply_changelist7(&mut self, changes: &[Kevent], now_ns: u64) -> Vec<Kevent> {
        let mut out = Vec::new();
        for change in changes {
            let err = self.validate_change(change);
            if err == 0 {
                self.apply_change(change, now_ns);
            } else {
                self.stats.change_errors += 1;
            }
            if change.flags & EV_RECEIPT != 0 {
                self.stats.receipts += 1;
                out.push(Kevent {
                    ident: change.ident,
                    filter: change.filter,
                    flags: EV_RECEIPT | if err != 0 { EV_ERROR } else { 0 },
                    fflags: change.fflags,
                    data: err as i64,
                    udata: change.udata,
                });
            } else if err != 0 {
                out.push(Kevent {
                    ident: change.ident,
                    filter: change.filter,
                    flags: EV_ERROR,
                    fflags: change.fflags,
                    data: err as i64,
                    udata: change.udata,
                });
            }
        }
        out
    }

    /// Latch a process exit for `EVFILT_PROC` watchers.
    /// `status` is the wait status; it rides in `data` on
    /// delivery, and the watcher is dropped after the exit
    /// event is delivered.
    pub fn proc_exit7(&mut self, pid: i32, status: i64) {
        for watch in self.procs.iter_mut().filter(|w| w.pid == pid) {
            watch.latched |= NOTE_EXIT7;
            watch.exit_status = status;
        }
    }

    /// Latch a fork: watchers with `NOTE_FORK` see the child
    /// pid in `data`; watchers with `NOTE_TRACK` also gain a
    /// watcher for the child carrying `NOTE_CHILD`. Returns
    /// the number of child watchers created.
    pub fn proc_fork7(&mut self, parent: i32, child: i32) -> usize {
        let mut new_watchers = Vec::new();
        let mut trackerr = Vec::new();
        let conflicting_child = self
            .procs
            .iter()
            .any(|w| w.pid == child && w.pid != parent);
        for watch in self.procs.iter_mut().filter(|w| w.pid == parent) {
            watch.latched |= NOTE_FORK7;
            watch.fork_child = Some(child);
            if watch.fflags & NOTE_TRACK7 != 0 {
                if conflicting_child {
                    trackerr.push(watch.pid);
                } else {
                    new_watchers.push(ProcWatch7 {
                        pid: child,
                        fflags: watch.fflags | NOTE_CHILD7,
                        udata: watch.udata,
                        oneshot: watch.oneshot,
                        disabled: watch.disabled,
                        latched: NOTE_CHILD7,
                        exit_status: 0,
                        fork_child: None,
                        signal_seen: None,
                    });
                }
            }
        }
        for pid in trackerr {
            if let Some(watch) = self.procs.iter_mut().find(|w| w.pid == pid) {
                watch.latched |= NOTE_TRACKERR7;
            }
        }
        let created = new_watchers.len();
        self.procs.extend(new_watchers);
        created
    }

    /// Latch an exec for `EVFILT_PROC` watchers.
    pub fn proc_exec7(&mut self, pid: i32) {
        for watch in self.procs.iter_mut().filter(|w| w.pid == pid) {
            watch.latched |= NOTE_EXEC7;
        }
    }

    /// Latch a signal delivered to a watched process
    /// (`NOTE_SIGNAL` on `EVFILT_PROC`).
    pub fn proc_signal7(&mut self, pid: i32, signum: i32) {
        for watch in self.procs.iter_mut().filter(|w| w.pid == pid) {
            watch.latched |= NOTE_SIGNAL7;
            watch.signal_seen = Some(signum);
        }
    }

    /// Latch vnode notes for an fd watcher. Notes outside the
    /// registered mask are dropped, as the kernel drops them.
    pub fn vnode_note7(&mut self, fd: i32, note: u32) {
        for watch in self.vnodes.iter_mut().filter(|w| w.fd == fd) {
            watch.latched |= note & watch.fflags;
        }
    }

    /// Set the pending message count for a Mach port watcher.
    pub fn machport_msgs7(&mut self, port: u64, count: u64) {
        for watch in self.machports.iter_mut().filter(|w| w.port == port) {
            watch.pending_msgs = count;
        }
    }

    /// Mark a Mach port destroyed: the next poll delivers
    /// `EV_EOF` and drops the watcher.
    pub fn machport_dead7(&mut self, port: u64) {
        for watch in self.machports.iter_mut().filter(|w| w.port == port) {
            watch.dead = true;
        }
    }

    /// Latch a signal delivery. Deliveries coalesce: the
    /// count accumulates until a poll reports it, including
    /// while the watcher is disabled.
    pub fn signal7(&mut self, signum: i32) {
        for watch in self.signals.iter_mut().filter(|w| w.signum == signum) {
            watch.count += 1;
        }
    }

    /// Events ready at `now_ns`. `readable`/`writable` answer
    /// for fd idents through the inner kqueue. Terminal
    /// notes (`NOTE_EXIT`, `NOTE_DELETE`, `NOTE_REVOKE`, a
    /// dead Mach port) set `EV_EOF` and drop their watcher
    /// after delivery; one-shot watchers drop after any
    /// delivery.
    pub fn poll7(
        &mut self,
        now_ns: u64,
        readable: &dyn Fn(u64) -> bool,
        writable: &dyn Fn(u64) -> bool,
    ) -> Vec<Kevent> {
        let mut out = self.inner.pending(now_ns / 1_000_000, readable, writable);

        let mut drop_procs: Vec<i32> = Vec::new();
        for watch in self.procs.iter_mut() {
            if watch.disabled {
                continue;
            }
            let notes = watch.latched & watch.fflags;
            if notes == 0 {
                continue;
            }
            let terminal = notes & NOTE_EXIT7 != 0;
            let data = if terminal {
                watch.exit_status
            } else if notes & NOTE_FORK7 != 0 {
                watch.fork_child.unwrap_or(0) as i64
            } else if notes & NOTE_SIGNAL7 != 0 {
                watch.signal_seen.unwrap_or(0) as i64
            } else {
                0
            };
            out.push(Kevent {
                ident: watch.pid as u64,
                filter: EVFILT_PROC,
                flags: if terminal { EV_EOF } else { 0 },
                fflags: notes,
                data,
                udata: watch.udata,
            });
            if terminal {
                self.stats.proc_exits += 1;
            }
            watch.latched = 0;
            watch.fork_child = None;
            watch.signal_seen = None;
            if terminal || watch.oneshot {
                drop_procs.push(watch.pid);
            }
        }
        self.procs.retain(|w| !drop_procs.contains(&w.pid));

        let mut drop_vnodes: Vec<i32> = Vec::new();
        for watch in self.vnodes.iter_mut() {
            if watch.disabled || watch.latched == 0 {
                continue;
            }
            let terminal = watch.latched & (NOTE_DELETE7 | NOTE_REVOKE7) != 0;
            out.push(Kevent {
                ident: watch.fd as u64,
                filter: EVFILT_VNODE,
                flags: if terminal { EV_EOF } else { 0 },
                fflags: watch.latched,
                data: 0,
                udata: watch.udata,
            });
            watch.latched = 0;
            if terminal || watch.oneshot {
                drop_vnodes.push(watch.fd);
            }
        }
        self.vnodes.retain(|w| !drop_vnodes.contains(&w.fd));

        let mut drop_ports: Vec<u64> = Vec::new();
        for watch in self.machports.iter_mut() {
            if watch.disabled {
                continue;
            }
            if watch.dead {
                out.push(Kevent {
                    ident: watch.port,
                    filter: EVFILT_MACHPORT,
                    flags: EV_EOF,
                    fflags: 0,
                    data: 0,
                    udata: watch.udata,
                });
                drop_ports.push(watch.port);
            } else if watch.pending_msgs > 0 {
                out.push(Kevent {
                    ident: watch.port,
                    filter: EVFILT_MACHPORT,
                    flags: 0,
                    fflags: 0,
                    data: watch.pending_msgs as i64,
                    udata: watch.udata,
                });
                if watch.oneshot {
                    drop_ports.push(watch.port);
                }
            }
        }
        self.machports.retain(|w| !drop_ports.contains(&w.port));

        let mut drop_timers: Vec<u64> = Vec::new();
        for watch in self.timers.iter_mut() {
            if watch.disabled || now_ns < watch.next_deadline_ns {
                continue;
            }
            let expirations = if watch.absolute || watch.period_ns == 0 {
                1
            } else {
                (now_ns - watch.next_deadline_ns) / watch.period_ns + 1
            };
            self.stats.timer_expirations += expirations;
            out.push(Kevent {
                ident: watch.ident,
                filter: EVFILT_TIMER,
                flags: 0,
                fflags: 0,
                data: expirations as i64,
                udata: watch.udata,
            });
            if watch.oneshot {
                drop_timers.push(watch.ident);
            } else {
                watch.next_deadline_ns += expirations * watch.period_ns;
            }
        }
        self.timers.retain(|w| !drop_timers.contains(&w.ident));

        let mut drop_users: Vec<u64> = Vec::new();
        for watch in self.users.iter_mut() {
            if watch.disabled || !watch.triggered {
                continue;
            }
            out.push(Kevent {
                ident: watch.ident,
                filter: EVFILT_USER,
                flags: 0,
                fflags: watch.stored_fflags,
                data: watch.trigger_data,
                udata: watch.udata,
            });
            watch.triggered = false;
            if watch.oneshot {
                drop_users.push(watch.ident);
            }
        }
        self.users.retain(|w| !drop_users.contains(&w.ident));

        let mut drop_signals: Vec<i32> = Vec::new();
        for watch in self.signals.iter_mut() {
            if watch.disabled || watch.count == 0 {
                continue;
            }
            self.stats.signals_coalesced += watch.count;
            out.push(Kevent {
                ident: watch.signum as u64,
                filter: EVFILT_SIGNAL,
                flags: 0,
                fflags: 0,
                data: watch.count,
                udata: watch.udata,
            });
            watch.count = 0;
            if watch.oneshot {
                drop_signals.push(watch.signum);
            }
        }
        self.signals.retain(|w| !drop_signals.contains(&w.signum));

        self.stats.delivered += out.len();
        out
    }
}

// ---------------------------------------------------------------
// posix_spawn (244)
// ---------------------------------------------------------------

pub const POSIX_SPAWN_RESETIDS7: u16 = 0x0001;
pub const POSIX_SPAWN_SETPGROUP7: u16 = 0x0002;
pub const POSIX_SPAWN_SETSIGDEF7: u16 = 0x0004;
pub const POSIX_SPAWN_SETSIGMASK7: u16 = 0x0008;
pub const POSIX_SPAWN_START_SUSPENDED7: u16 = 0x0080;
pub const POSIX_SPAWN_SETSID7: u16 = 0x0400;
pub const POSIX_SPAWN_CLOEXEC_DEFAULT7: u16 = 0x4000;

const SPAWN_KNOWN_FLAGS7: u16 = POSIX_SPAWN_RESETIDS7
    | POSIX_SPAWN_SETPGROUP7
    | POSIX_SPAWN_SETSIGDEF7
    | POSIX_SPAWN_SETSIGMASK7
    | POSIX_SPAWN_START_SUSPENDED7
    | POSIX_SPAWN_SETSID7
    | POSIX_SPAWN_CLOEXEC_DEFAULT7;

/// One `posix_spawn` file action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnAction7 {
    Open { fd: i32, path: String, flags: i32 },
    Close { fd: i32 },
    Dup2 { from: i32, to: i32 },
    Chdir { path: String },
    Fchdir { fd: i32 },
}

/// `posix_spawn` attributes.
#[derive(Debug, Clone, Copy, Default)]
pub struct SpawnAttrs7 {
    pub flags: u16,
    pub pgroup: i32,
    pub sigmask: u64,
    pub sigdefault: u64,
    /// Audit session auid resolved for the child (type-2
    /// `PSPA_AU_SESSION` attribute, else the parent
    /// session; see `audit_session::child_audit_session`).
    /// `None` leaves the child `AU_DEFAUDITID`-shaped.
    pub audit_session_auid: Option<u32>,
}

/// Where one child descriptor came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnFdSource7 {
    /// Inherited from the parent's descriptor of the same
    /// number.
    Inherited,
    /// Opened by a file action.
    Opened(String),
    /// Duplicated from another descriptor by a file action.
    DupOf(i32),
}

/// The validated result of a `posix_spawn` plan: the child's
/// descriptor set with provenance, working directory,
/// process group, signal state, and start state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnOutcome7 {
    pub fds: Vec<(i32, SpawnFdSource7)>,
    pub cwd: String,
    pub pgid: i32,
    pub new_session: bool,
    pub sigmask: u64,
    pub sigdefault: u64,
    pub suspended: bool,
    pub reset_ids: bool,
    /// The child's audit session auid: the type-2
    /// attribute value, or `AU_DEFAUDITID` when the spawn
    /// carried no audit session.
    pub auid: u32,
}

/// Validate a `posix_spawn` plan against the parent's fd
/// table and compute the child's state. All-or-nothing: any
/// invalid action or attribute fails the whole spawn, as the
/// real call fails without creating a child.
///
/// Close-on-exec: without `POSIX_SPAWN_CLOEXEC_DEFAULT`,
/// inherited descriptors in `cloexec_fds` close in the child
/// unless a `Dup2` action targets them (dup2 clears
/// close-on-exec). With the flag, every inherited descriptor
/// closes except those an action opened or dup2'd onto.
pub fn plan_spawn7(
    parent: &GuestFdTable,
    cloexec_fds: &[i32],
    parent_pgid: i32,
    parent_sigmask: u64,
    child_pid: i32,
    actions: &[SpawnAction7],
    attrs: &SpawnAttrs7,
) -> Result<SpawnOutcome7, DarwinError> {
    if attrs.flags & !SPAWN_KNOWN_FLAGS7 != 0 {
        return Err(errno("posix_spawn", EINVAL));
    }
    if attrs.flags & POSIX_SPAWN_SETSID7 != 0 && attrs.flags & POSIX_SPAWN_SETPGROUP7 != 0 {
        return Err(errno("posix_spawn", EINVAL));
    }

    // Simulated child descriptor state: fd -> source.
    let mut child: HashMap<i32, SpawnFdSource7> = HashMap::new();
    let mut inherited: HashSet<i32> = HashSet::new();
    for fd in 0..64 {
        if parent.is_open(fd) {
            child.insert(fd, SpawnFdSource7::Inherited);
            inherited.insert(fd);
        }
    }
    let mut cwd = "/".to_string();
    let mut action_touched: HashSet<i32> = HashSet::new();

    for action in actions {
        match action {
            SpawnAction7::Open { fd, path, .. } => {
                if *fd < 0 {
                    return Err(errno("posix_spawn", EINVAL));
                }
                if parent.stat(path).is_err() && parent.file_bytes(path).is_none() {
                    return Err(errno("posix_spawn", ENOENT));
                }
                child.insert(*fd, SpawnFdSource7::Opened(path.clone()));
                action_touched.insert(*fd);
            }
            SpawnAction7::Close { fd } => {
                child.remove(fd);
            }
            SpawnAction7::Dup2 { from, to } => {
                if !child.contains_key(from) {
                    return Err(errno("posix_spawn", EBADF));
                }
                if *to < 0 {
                    return Err(errno("posix_spawn", EINVAL));
                }
                child.insert(*to, SpawnFdSource7::DupOf(*from));
                action_touched.insert(*to);
            }
            SpawnAction7::Chdir { path } => {
                if !parent.dir_names().iter().any(|d| d == path) {
                    return Err(errno("posix_spawn", ENOENT));
                }
                cwd = path.clone();
            }
            SpawnAction7::Fchdir { fd } => {
                if !child.contains_key(fd) {
                    return Err(errno("posix_spawn", EBADF));
                }
                cwd = format!("<fd {fd}>");
            }
        }
    }

    let cloexec: HashSet<i32> = cloexec_fds.iter().copied().collect();
    child.retain(|fd, _| {
        if attrs.flags & POSIX_SPAWN_CLOEXEC_DEFAULT7 != 0 {
            action_touched.contains(fd)
        } else {
            !inherited.contains(fd) || action_touched.contains(fd) || !cloexec.contains(fd)
        }
    });

    let mut fds: Vec<(i32, SpawnFdSource7)> = child.into_iter().collect();
    fds.sort_by_key(|(fd, _)| *fd);

    let new_session = attrs.flags & POSIX_SPAWN_SETSID7 != 0;
    let pgid = if new_session {
        child_pid
    } else if attrs.flags & POSIX_SPAWN_SETPGROUP7 != 0 {
        if attrs.pgroup == 0 {
            child_pid
        } else {
            attrs.pgroup
        }
    } else {
        parent_pgid
    };
    let sigmask = if attrs.flags & POSIX_SPAWN_SETSIGMASK7 != 0 {
        attrs.sigmask
    } else {
        parent_sigmask
    };
    let sigdefault = if attrs.flags & POSIX_SPAWN_SETSIGDEF7 != 0 {
        attrs.sigdefault
    } else {
        0
    };

    Ok(SpawnOutcome7 {
        fds,
        cwd,
        pgid,
        new_session,
        sigmask,
        sigdefault,
        suspended: attrs.flags & POSIX_SPAWN_START_SUSPENDED7 != 0,
        reset_ids: attrs.flags & POSIX_SPAWN_RESETIDS7 != 0,
        auid: attrs
            .audit_session_auid
            .unwrap_or(crate::audit_session::AU_DEFAUDITID),
    })
}

/// Materialize a validated spawn plan into a real child fd
/// table: the parent's files are registered in the child,
/// opened descriptors open for real, inherited descriptors
/// reopen their file, and dup2 targets alias through the
/// table's own `dup2`. Returns the child table; every fd in
/// the outcome is open in it.
pub fn materialize_spawn7(
    parent: &GuestFdTable,
    outcome: &SpawnOutcome7,
) -> Result<GuestFdTable, DarwinError> {
    let mut child = GuestFdTable::new();
    for name in parent.file_names() {
        if let Some(bytes) = parent.file_bytes(&name) {
            child.add_file(&name, &bytes);
        }
    }
    for name in parent.dir_names() {
        child.add_dir(&name, &[]);
    }
    // The path behind one parent descriptor: recovered from
    // the parent stat size match, falling back to /dev/null
    // for descriptors with no file behind them.
    fn inherited_path(parent: &GuestFdTable, fd: i32) -> String {
        parent
            .file_names()
            .into_iter()
            .find(|name| {
                parent.stat(name).map(|s| s.size).ok()
                    == parent.fstat(fd).map(|s| s.size).ok()
            })
            .unwrap_or_else(|| "/dev/null".to_string())
    }

    // Stage every descriptor the plan needs (targets and dup
    // sources) at scratch numbers first, so the table's
    // monotonic allocator can never hand back a number the
    // plan is about to use.
    let mut needed: Vec<i32> = Vec::new();
    for (fd, source) in &outcome.fds {
        needed.push(*fd);
        if let SpawnFdSource7::DupOf(from) = source {
            needed.push(*from);
        }
    }
    needed.sort_unstable();
    needed.dedup();
    let scratch = |fd: i32| fd + 1000;
    for fd in &needed {
        let path = match outcome
            .fds
            .iter()
            .find(|(target, _)| target == fd)
            .map(|(_, source)| source)
        {
            Some(SpawnFdSource7::Opened(path)) => path.clone(),
            _ => inherited_path(parent, *fd),
        };
        let got = child.open(&path, 0)?;
        child.dup2(got, scratch(*fd))?;
        child.close(got)?;
    }
    // Place targets, alias dups from their staged sources,
    // then drop every scratch descriptor.
    for (fd, source) in &outcome.fds {
        match source {
            SpawnFdSource7::DupOf(from) => {
                child.dup2(scratch(*from), *fd)?;
            }
            _ => {
                child.dup2(scratch(*fd), *fd)?;
            }
        }
    }
    for fd in &needed {
        child.close(scratch(*fd))?;
    }
    Ok(child)
}

// ---------------------------------------------------------------
// QoS override inheritance (bsdthread_create 360,
// bsdthread_ctl 478, thread_selfid 372)
// ---------------------------------------------------------------

pub const QOS_CLASS_USER_INTERACTIVE7: u32 = 0x21;
pub const QOS_CLASS_USER_INITIATED7: u32 = 0x19;
pub const QOS_CLASS_DEFAULT7: u32 = 0x15;
pub const QOS_CLASS_UTILITY7: u32 = 0x11;
pub const QOS_CLASS_BACKGROUND7: u32 = 0x09;
pub const QOS_CLASS_UNSPECIFIED7: u32 = 0x00;

/// A QoS class with its `qos_class_t` value and thread
/// priority band base.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct QosClass7(pub u32);

impl QosClass7 {
    pub const USER_INTERACTIVE: Self = Self(QOS_CLASS_USER_INTERACTIVE7);
    pub const USER_INITIATED: Self = Self(QOS_CLASS_USER_INITIATED7);
    pub const DEFAULT: Self = Self(QOS_CLASS_DEFAULT7);
    pub const UTILITY: Self = Self(QOS_CLASS_UTILITY7);
    pub const BACKGROUND: Self = Self(QOS_CLASS_BACKGROUND7);
    pub const UNSPECIFIED: Self = Self(QOS_CLASS_UNSPECIFIED7);

    /// The class with UNSPECIFIED resolved to DEFAULT, as
    /// the scheduler resolves it.
    pub fn resolved(self) -> Self {
        if self.0 == QOS_CLASS_UNSPECIFIED7 {
            Self::DEFAULT
        } else {
            self
        }
    }

    /// The thread priority at the center of the class band.
    pub fn band_priority(self) -> i32 {
        match self.resolved().0 {
            QOS_CLASS_USER_INTERACTIVE7 => 47,
            QOS_CLASS_USER_INITIATED7 => 37,
            QOS_CLASS_UTILITY7 => 20,
            QOS_CLASS_BACKGROUND7 => 4,
            _ => 31,
        }
    }
}

/// What donated a QoS override.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverrideSource7 {
    /// A workqueue item the thread is running.
    WorkItem(u64),
    /// An explicit pthread QoS override.
    PthreadOverride(u64),
    /// Priority donation from a waiting thread.
    Donation(u64),
}

#[derive(Debug, Clone, Copy)]
struct Override7 {
    token: u64,
    qos: QosClass7,
    source: OverrideSource7,
    started_ns: u64,
}

/// One thread's QoS state: a base class, a relative
/// priority in [-15, 15], and a stack of overrides.
/// Overrides only raise the effective class; ending one
/// restores whatever the stack below it says.
#[derive(Debug, Clone)]
pub struct ThreadQos7 {
    pub tid: u64,
    base: QosClass7,
    rel_pri: i32,
    overrides: Vec<Override7>,
    next_token: u64,
    /// Nanoseconds spent at a raised effective class.
    pub raised_ns: u64,
    /// Completed override count.
    pub overrides_completed: usize,
}

impl ThreadQos7 {
    pub fn new(tid: u64, base: QosClass7, rel_pri: i32) -> Result<Self, DarwinError> {
        if !(-15..=15).contains(&rel_pri) {
            return Err(errno("bsdthread_ctl", EINVAL));
        }
        Ok(Self {
            tid,
            base,
            rel_pri,
            overrides: Vec::new(),
            next_token: 1,
            raised_ns: 0,
            overrides_completed: 0,
        })
    }

    pub fn base(&self) -> QosClass7 {
        self.base
    }

    /// The effective class: the highest of base and every
    /// live override.
    pub fn effective_qos(&self) -> QosClass7 {
        let mut eff = self.base.resolved();
        for o in &self.overrides {
            if o.qos.resolved() > eff {
                eff = o.qos.resolved();
            }
        }
        eff
    }

    /// The effective thread priority: the effective class's
    /// band base plus the relative priority, clamped to the
    /// user priority range.
    pub fn effective_priority(&self) -> i32 {
        (self.effective_qos().band_priority() + self.rel_pri).clamp(0, 63)
    }

    /// Push an override; returns its token. Overrides nest
    /// and must end in LIFO order.
    pub fn push_override(
        &mut self,
        qos: QosClass7,
        source: OverrideSource7,
        now_ns: u64,
    ) -> u64 {
        let token = self.next_token;
        self.next_token += 1;
        self.overrides.push(Override7 {
            token,
            qos,
            source,
            started_ns: now_ns,
        });
        token
    }

    /// End an override by token. Ending out of LIFO order is
    /// an error and changes nothing. Time spent above the
    /// base class accrues to `raised_ns`.
    pub fn end_override(&mut self, token: u64, now_ns: u64) -> Result<(), DarwinError> {
        let Some(top) = self.overrides.last() else {
            return Err(errno("bsdthread_ctl", EINVAL));
        };
        if top.token != token {
            return Err(errno("bsdthread_ctl", EINVAL));
        }
        let ended = self.overrides.pop().unwrap();
        if ended.qos.resolved() > self.base.resolved() {
            self.raised_ns += now_ns.saturating_sub(ended.started_ns);
        }
        self.overrides_completed += 1;
        Ok(())
    }

    /// What donated the override with this token, while it
    /// is still on the stack.
    pub fn override_source7(&self, token: u64) -> Option<OverrideSource7> {
        self.overrides
            .iter()
            .find(|o| o.token == token)
            .map(|o| o.source)
    }

    pub fn override_depth(&self) -> usize {
        self.overrides.len()
    }
}

/// Thread creation with QoS inheritance (`bsdthread_create`
/// 360): the new thread's base class is the explicit class
/// when given, else the creator's effective class at
/// creation time. Later changes to the creator do not reach
/// the created thread.
pub fn create_thread7(
    creator: &ThreadQos7,
    tid: u64,
    explicit: Option<QosClass7>,
    rel_pri: i32,
) -> Result<ThreadQos7, DarwinError> {
    let base = explicit.unwrap_or_else(|| creator.effective_qos());
    ThreadQos7::new(tid, base, rel_pri)
}

/// Run a workqueue item on a worker thread: the item's class
/// overrides the worker's for the item's duration. Returns
/// the override token to end with [`ThreadQos7::end_override`].
pub fn run_work_item7(worker: &mut ThreadQos7, item_id: u64, item_qos: QosClass7, now_ns: u64) -> u64 {
    worker.push_override(item_qos, OverrideSource7::WorkItem(item_id), now_ns)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(ident: u64, filter: i16, fflags: u32, data: i64) -> Kevent {
        Kevent {
            ident,
            filter,
            flags: EV_ADD,
            fflags,
            data,
            udata: 0,
        }
    }

    fn no_io(_: u64) -> bool {
        false
    }

    #[test]
    fn proc_exit_delivers_status_and_drops_watcher() {
        let mut batch = FilterBatch7::new();
        let receipts = batch.apply_changelist7(
            &[add(42, EVFILT_PROC, NOTE_EXIT7 | NOTE_FORK7, 0)],
            0,
        );
        assert!(receipts.is_empty());
        assert_eq!(batch.registration_count(), 1);
        batch.proc_exit7(42, 0x0300);
        let events = batch.poll7(0, &no_io, &no_io);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].fflags, NOTE_EXIT7);
        assert_eq!(events[0].data, 0x0300);
        assert_eq!(events[0].flags & EV_EOF, EV_EOF);
        assert_eq!(batch.registration_count(), 0);
        assert_eq!(batch.stats().proc_exits, 1);
        // A second exit finds no watcher.
        batch.proc_exit7(42, 0);
        assert!(batch.poll7(0, &no_io, &no_io).is_empty());
    }

    #[test]
    fn proc_fork_tracking_creates_child_watcher() {
        let mut batch = FilterBatch7::new();
        batch.apply_changelist7(
            &[add(10, EVFILT_PROC, NOTE_FORK7 | NOTE_TRACK7 | NOTE_EXIT7, 0)],
            0,
        );
        let created = batch.proc_fork7(10, 11);
        assert_eq!(created, 1);
        assert_eq!(batch.registration_count(), 2);
        let events = batch.poll7(0, &no_io, &no_io);
        assert_eq!(events.len(), 2);
        let parent = events.iter().find(|e| e.ident == 10).unwrap();
        assert_eq!(parent.fflags, NOTE_FORK7);
        assert_eq!(parent.data, 11);
        let child = events.iter().find(|e| e.ident == 11).unwrap();
        assert_eq!(child.fflags, NOTE_CHILD7);
        // The tracked child exits: the child watcher reports.
        batch.proc_exit7(11, 0x0100);
        let events = batch.poll7(0, &no_io, &no_io);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].ident, 11);
        assert_eq!(events[0].data, 0x0100);
        assert_eq!(batch.registration_count(), 1);
    }

    #[test]
    fn signal_deliveries_coalesce_and_latch_while_disabled() {
        let mut batch = FilterBatch7::new();
        batch.apply_changelist7(&[add(2, EVFILT_SIGNAL, 0, 0)], 0);
        batch.signal7(2);
        batch.signal7(2);
        batch.signal7(2);
        let events = batch.poll7(0, &no_io, &no_io);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data, 3);
        // Count was consumed.
        assert!(batch.poll7(0, &no_io, &no_io).is_empty());
        // Disabled: deliveries latch but do not report.
        batch.apply_changelist7(&[Kevent::new(2, EVFILT_SIGNAL, EV_DISABLE)], 0);
        batch.signal7(2);
        batch.signal7(2);
        assert!(batch.poll7(0, &no_io, &no_io).is_empty());
        batch.apply_changelist7(&[Kevent::new(2, EVFILT_SIGNAL, EV_ENABLE)], 0);
        let events = batch.poll7(0, &no_io, &no_io);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data, 2);
        assert_eq!(batch.stats().signals_coalesced, 5);
    }

    #[test]
    fn timer_units_absolute_deadlines_and_missed_coalescing() {
        let mut batch = FilterBatch7::new();
        // Relative: 250 useconds.
        batch.apply_changelist7(&[add(1, EVFILT_TIMER, NOTE_USECONDS7, 250)], 1_000_000);
        // Absolute: deadline 2ms (2000 useconds absolute).
        batch.apply_changelist7(
            &[add(2, EVFILT_TIMER, NOTE_USECONDS7 | NOTE_ABSOLUTE7, 2_000)],
            1_000_000,
        );
        // Before either deadline: nothing.
        assert!(batch.poll7(1_100_000, &no_io, &no_io).is_empty());
        // At 1.5ms the relative timer has fired twice
        // (1.25ms, 1.5ms) and coalesces into one event.
        let events = batch.poll7(1_500_000, &no_io, &no_io);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].ident, 1);
        assert_eq!(events[0].data, 2);
        // At 2ms the absolute timer fires once and drops.
        let events = batch.poll7(2_000_000, &no_io, &no_io);
        let abs = events.iter().find(|e| e.ident == 2).unwrap();
        assert_eq!(abs.data, 1);
        assert_eq!(batch.registration_count(), 1);
        // The recorded units read back: useconds for the
        // relative timer, and a leeway timer records its
        // leeway from udata.
        assert_eq!(batch.timer_info7(1), Some((1_000, 0)));
        let mut leeway = add(4, EVFILT_TIMER, NOTE_LEEWAY7, 5);
        leeway.udata = 750;
        batch.apply_changelist7(&[leeway], 2_000_000);
        assert_eq!(batch.timer_info7(4), Some((1_000_000, 750)));
        assert_eq!(batch.timer_info7(99), None);
        // Seconds unit: 1s relative from 2ms.
        batch.apply_changelist7(&[add(3, EVFILT_TIMER, NOTE_SECONDS7, 1)], 2_000_000);
        assert!(batch
            .poll7(500_000_000, &no_io, &no_io)
            .iter()
            .all(|e| e.ident != 3));
        let events = batch.poll7(1_002_000_000, &no_io, &no_io);
        assert!(events.iter().any(|e| e.ident == 3 && e.data == 1));
    }

    #[test]
    fn vnode_terminal_notes_set_eof_and_drop() {
        let mut batch = FilterBatch7::new();
        batch.apply_changelist7(
            &[add(5, EVFILT_VNODE, NOTE_WRITE7 | NOTE_DELETE7, 0)],
            0,
        );
        batch.vnode_note7(5, NOTE_ATTRIB7); // not in mask
        assert!(batch.poll7(0, &no_io, &no_io).is_empty());
        batch.vnode_note7(5, NOTE_WRITE7);
        batch.vnode_note7(5, NOTE_WRITE7);
        let events = batch.poll7(0, &no_io, &no_io);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].fflags, NOTE_WRITE7);
        assert_eq!(events[0].flags & EV_EOF, 0);
        batch.vnode_note7(5, NOTE_DELETE7 | NOTE_WRITE7);
        let events = batch.poll7(0, &no_io, &no_io);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].fflags, NOTE_DELETE7 | NOTE_WRITE7);
        assert_eq!(events[0].flags & EV_EOF, EV_EOF);
        assert_eq!(batch.registration_count(), 0);
    }

    #[test]
    fn user_fflags_manipulation_and_machport_eof() {
        let mut batch = FilterBatch7::new();
        batch.apply_changelist7(&[add(7, EVFILT_USER, 0x0f, 0)], 0);
        // FFOR 0xf0 -> stored 0xff, trigger with data 9.
        batch.apply_changelist7(
            &[Kevent {
                ident: 7,
                filter: EVFILT_USER,
                flags: 0,
                fflags: NOTE_FFOR7 | NOTE_TRIGGER7 | 0xf0,
                data: 9,
                udata: 0,
            }],
            0,
        );
        let events = batch.poll7(0, &no_io, &no_io);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].fflags, 0xff);
        assert_eq!(events[0].data, 9);
        // FFAND 0x3c -> stored 0x3c.
        batch.apply_changelist7(
            &[Kevent {
                ident: 7,
                filter: EVFILT_USER,
                flags: EV_TRIGGER7,
                fflags: NOTE_FFAND7 | 0x3c,
                data: 1,
                udata: 0,
            }],
            0,
        );
        let events = batch.poll7(0, &no_io, &no_io);
        assert_eq!(events[0].fflags, 0x3c);
        // FFCOPY 0x05 -> stored 0x05.
        batch.apply_changelist7(
            &[Kevent {
                ident: 7,
                filter: EVFILT_USER,
                flags: EV_TRIGGER7,
                fflags: NOTE_FFCOPY7 | 0x05,
                data: 2,
                udata: 0,
            }],
            0,
        );
        let events = batch.poll7(0, &no_io, &no_io);
        assert_eq!(events[0].fflags, 0x05);

        batch.apply_changelist7(&[add(99, EVFILT_MACHPORT, MACH_RCV_MSG7, 0)], 0);
        batch.machport_msgs7(99, 4);
        let events = batch.poll7(0, &no_io, &no_io);
        let port = events.iter().find(|e| e.filter == EVFILT_MACHPORT).unwrap();
        assert_eq!(port.data, 4);
        batch.machport_dead7(99);
        let events = batch.poll7(0, &no_io, &no_io);
        let port = events.iter().find(|e| e.filter == EVFILT_MACHPORT).unwrap();
        assert_eq!(port.flags & EV_EOF, EV_EOF);
    }

    #[test]
    fn changelist_validation_reports_receipts_and_errors() {
        let mut batch = FilterBatch7::new();
        let changes = vec![
            // Unknown filter.
            add(1, -99, 0, 0),
            // Timer with non-positive relative interval.
            add(2, EVFILT_TIMER, 0, 0),
            // Signal out of range.
            add(99, EVFILT_SIGNAL, 0, 0),
            // Proc with no notes.
            add(42, EVFILT_PROC, 0, 0),
            // Delete of a nonexistent registration.
            Kevent::new(7, EVFILT_USER, EV_DELETE),
            // Valid add with receipt.
            Kevent {
                flags: EV_ADD | EV_RECEIPT,
                ..add(3, EVFILT_USER, 0, 0)
            },
            // Invalid add with receipt.
            Kevent {
                flags: EV_ADD | EV_RECEIPT,
                ..add(4, EVFILT_TIMER, NOTE_SECONDS7 | NOTE_NSECONDS7, 1)
            },
        ];
        let entries = batch.apply_changelist7(&changes, 0);
        assert_eq!(entries.len(), 7);
        let errnos: Vec<i64> = entries.iter().map(|e| e.data).collect();
        assert_eq!(
            errnos,
            vec![
                EINVAL as i64,
                EINVAL as i64,
                EINVAL as i64,
                EINVAL as i64,
                ENOENT as i64,
                0,
                EINVAL as i64
            ]
        );
        assert_eq!(entries[5].flags & EV_RECEIPT, EV_RECEIPT);
        assert_eq!(entries[5].flags & EV_ERROR, 0);
        assert_eq!(entries[6].flags & EV_ERROR, EV_ERROR);
        // Only the valid user registration landed.
        assert_eq!(batch.registration_count(), 1);
        assert_eq!(batch.stats().change_errors, 6);
        assert_eq!(batch.stats().receipts, 2);
        // EV_ADD|EV_DELETE together is EINVAL.
        let entries = batch.apply_changelist7(
            &[Kevent::new(3, EVFILT_USER, EV_ADD | EV_DELETE)],
            0,
        );
        assert_eq!(entries[0].data, EINVAL as i64);
        assert_eq!(batch.registration_count(), 1);
    }

    #[test]
    fn spawn_plan_applies_actions_and_cloexec_rules() {
        let mut parent = GuestFdTable::new();
        parent.add_file("/tmp/a.txt", b"alpha");
        parent.add_file("/tmp/b.txt", b"beta!!");
        parent.add_dir("/tmp", &["a.txt", "b.txt"]);
        let fa = parent.open("/tmp/a.txt", 0).unwrap();
        let fb = parent.open("/tmp/b.txt", 0).unwrap();
        assert_eq!((fa, fb), (3, 4));

        // dup2 b onto 1, close a, open a onto 5; fd 4 is
        // cloexec in the parent but survives as dup source
        // only through fd 1.
        let actions = vec![
            SpawnAction7::Dup2 { from: fb, to: 1 },
            SpawnAction7::Close { fd: fa },
            SpawnAction7::Open {
                fd: 5,
                path: "/tmp/a.txt".to_string(),
                flags: 0,
            },
            SpawnAction7::Chdir {
                path: "/tmp".to_string(),
            },
        ];
        let attrs = SpawnAttrs7 {
            flags: POSIX_SPAWN_SETPGROUP7 | POSIX_SPAWN_SETSIGMASK7,
            pgroup: 0,
            sigmask: 0b1010,
            sigdefault: 0,
            ..Default::default()
        };
        let outcome = plan_spawn7(&parent, &[fb], 100, 0, 200, &actions, &attrs).unwrap();
        assert_eq!(outcome.pgid, 200);
        assert_eq!(outcome.sigmask, 0b1010);
        assert_eq!(outcome.cwd, "/tmp");
        let fds: Vec<i32> = outcome.fds.iter().map(|(fd, _)| *fd).collect();
        assert_eq!(fds, vec![1, 5]);
        assert_eq!(outcome.fds[0].1, SpawnFdSource7::DupOf(4));

        // Materialize and read through the child's fds.
        let mut child = materialize_spawn7(&parent, &outcome).unwrap();
        assert!(child.is_open(1));
        assert!(child.is_open(5));
        assert!(!child.is_open(3));
        assert_eq!(child.read(1, 6).unwrap(), b"beta!!");
        assert_eq!(child.read(5, 5).unwrap(), b"alpha");

        // CLOEXEC_DEFAULT: inherited fds all close.
        let attrs = SpawnAttrs7 {
            flags: POSIX_SPAWN_CLOEXEC_DEFAULT7 | POSIX_SPAWN_START_SUSPENDED7,
            ..Default::default()
        };
        let outcome = plan_spawn7(&parent, &[], 100, 7, 201, &[], &attrs).unwrap();
        assert!(outcome.fds.is_empty());
        assert!(outcome.suspended);
        assert_eq!(outcome.sigmask, 7);
        assert_eq!(outcome.pgid, 100);

        // Errors: dup2 from a closed fd, open of a missing
        // path, unknown flag, SETSID|SETPGROUP.
        let bad = vec![SpawnAction7::Dup2 { from: 9, to: 1 }];
        assert!(plan_spawn7(&parent, &[], 100, 0, 202, &bad, &SpawnAttrs7::default()).is_err());
        let bad = vec![SpawnAction7::Open {
            fd: 3,
            path: "/nope".to_string(),
            flags: 0,
        }];
        assert!(plan_spawn7(&parent, &[], 100, 0, 202, &bad, &SpawnAttrs7::default()).is_err());
        let attrs = SpawnAttrs7 {
            flags: 0x0002 | 0x0400,
            ..Default::default()
        };
        assert!(plan_spawn7(&parent, &[], 100, 0, 202, &[], &attrs).is_err());
        let attrs = SpawnAttrs7 {
            flags: 0x0010,
            ..Default::default()
        };
        assert!(plan_spawn7(&parent, &[], 100, 0, 202, &[], &attrs).is_err());
        // SETSID: new session, pgid = child pid.
        let attrs = SpawnAttrs7 {
            flags: POSIX_SPAWN_SETSID7 | POSIX_SPAWN_RESETIDS7,
            ..Default::default()
        };
        let outcome = plan_spawn7(&parent, &[], 100, 0, 203, &[], &attrs).unwrap();
        assert!(outcome.new_session);
        assert_eq!(outcome.pgid, 203);
        assert!(outcome.reset_ids);
        assert_eq!(outcome.fds.len(), 2);
    }

    #[test]
    fn qos_inheritance_overrides_and_priority_clamp() {
        let mut creator = ThreadQos7::new(1, QosClass7::UTILITY, 0).unwrap();
        assert_eq!(creator.effective_priority(), 20);
        // A work item raises the creator while it runs.
        let token = run_work_item7(&mut creator, 55, QosClass7::USER_INITIATED, 1_000);
        assert_eq!(creator.effective_qos(), QosClass7::USER_INITIATED);
        assert_eq!(creator.effective_priority(), 37);
        // A thread created now inherits the raised class.
        let child = create_thread7(&creator, 2, None, 5).unwrap();
        assert_eq!(child.base(), QosClass7::USER_INITIATED);
        assert_eq!(child.effective_priority(), 42);
        // An explicit class wins over inheritance.
        let explicit = create_thread7(&creator, 3, Some(QosClass7::BACKGROUND), 0).unwrap();
        assert_eq!(explicit.effective_priority(), 4);
        // Ending the override restores the creator; the child
        // keeps its inherited base.
        creator.end_override(token, 3_500).unwrap();
        assert_eq!(creator.effective_qos(), QosClass7::UTILITY);
        assert_eq!(creator.raised_ns, 2_500);
        assert_eq!(child.base(), QosClass7::USER_INITIATED);

        // Overrides nest; a lower override does not lower the
        // effective class; out-of-order end fails.
        let mut thread = ThreadQos7::new(4, QosClass7::DEFAULT, -20 + 5).unwrap();
        assert_eq!(thread.effective_priority(), 16);
        let t1 = thread.push_override(
            QosClass7::USER_INTERACTIVE,
            OverrideSource7::Donation(9),
            0,
        );
        let t2 = thread.push_override(
            QosClass7::BACKGROUND,
            OverrideSource7::PthreadOverride(3),
            10,
        );
        assert_eq!(thread.effective_qos(), QosClass7::USER_INTERACTIVE);
        assert_eq!(thread.effective_priority(), 32);
        assert_eq!(
            thread.override_source7(t1),
            Some(OverrideSource7::Donation(9))
        );
        assert_eq!(
            thread.override_source7(t2),
            Some(OverrideSource7::PthreadOverride(3))
        );
        assert!(thread.end_override(t1, 20).is_err());
        thread.end_override(t2, 20).unwrap();
        thread.end_override(t1, 30).unwrap();
        assert_eq!(thread.effective_qos(), QosClass7::DEFAULT);
        assert_eq!(thread.raised_ns, 30);
        assert_eq!(thread.overrides_completed, 2);

        // Priority clamps at both ends; bad rel_pri refused.
        let hi = ThreadQos7::new(5, QosClass7::USER_INTERACTIVE, 15).unwrap();
        assert_eq!(hi.effective_priority(), 62);
        let lo = ThreadQos7::new(6, QosClass7::BACKGROUND, -15).unwrap();
        assert_eq!(lo.effective_priority(), 0);
        assert!(ThreadQos7::new(7, QosClass7::DEFAULT, 16).is_err());
        // UNSPECIFIED resolves to DEFAULT.
        let un = ThreadQos7::new(8, QosClass7::UNSPECIFIED, 0).unwrap();
        assert_eq!(un.effective_qos(), QosClass7::DEFAULT);
        assert_eq!(un.effective_priority(), 31);
    }

    #[test]
    fn read_write_pass_through_to_inner_kqueue() {
        let mut batch = FilterBatch7::new();
        batch.apply_changelist7(&[add(3, EVFILT_READ, 0, 0)], 0);
        assert_eq!(batch.registration_count(), 1);
        let events = batch.poll7(0, &|fd| fd == 3, &no_io);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].filter, EVFILT_READ);
        assert_eq!(events[0].ident, 3);
        // EV_CLEAR unused here; delete removes it.
        batch.apply_changelist7(&[Kevent::new(3, EVFILT_READ, EV_DELETE)], 0);
        assert_eq!(batch.registration_count(), 0);
        assert!(batch.poll7(0, &|fd| fd == 3, &no_io).is_empty());
    }
}
