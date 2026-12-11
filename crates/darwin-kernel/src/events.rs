//! kqueue/kevent, poll, and select.
//!
//! Numbers are the real Darwin numbers, checked against
//! `bsd/kern/syscalls.master` in xnu-8796 (the same release
//! HakiOS runs): `select` 93, `poll` 230, `kqueue` 362,
//! `kevent` 363, `kevent64` 369, `pselect` 394. The audit
//! corrected two plausible-looking guesses: 87 is not `poll`
//! (87 is the old `gethostname`, now `enosys`) and 117 is not
//! `select` (117 is `getrusage`). Three names in the brief have
//! no BSD syscall number at all in the master file: `nanosleep`
//! and `usleep` are libSystem calls built on Mach waits, and
//! `ppoll` is Linux-only, so the layer emulates the sleeps on
//! its caller-controlled clock instead of dispatching them.
//!
//! Everything here is non-blocking: `poll`, `select`, and
//! `kevent` report what is ready right now and never wait. A
//! timeout argument is accepted and ignored, because there is
//! no wall clock in the runtime to wait on.

/// Filter values from `sys/event.h`. Negative, as in the header.
pub const EVFILT_READ: i16 = -1;
pub const EVFILT_WRITE: i16 = -2;
pub const EVFILT_AIO: i16 = -3;
pub const EVFILT_VNODE: i16 = -4;
pub const EVFILT_PROC: i16 = -5;
pub const EVFILT_SIGNAL: i16 = -6;
pub const EVFILT_TIMER: i16 = -7;
pub const EVFILT_MACHPORT: i16 = -8;
pub const EVFILT_FS: i16 = -9;
pub const EVFILT_USER: i16 = -10;
pub const EVFILT_VM: i16 = -12;

/// Action flags from `sys/event.h`.
pub const EV_ADD: u16 = 0x0001;
pub const EV_DELETE: u16 = 0x0002;
pub const EV_ENABLE: u16 = 0x0004;
pub const EV_DISABLE: u16 = 0x0008;
pub const EV_ONESHOT: u16 = 0x0010;
pub const EV_CLEAR: u16 = 0x0020;
pub const EV_RECEIPT: u16 = 0x0040;
pub const EV_DISPATCH: u16 = 0x0080;
pub const EV_EOF: u16 = 0x8000;
pub const EV_ERROR: u16 = 0x4000;

/// `poll` event bits from `poll.h`.
pub const POLLIN: i16 = 0x0001;
pub const POLLPRI: i16 = 0x0002;
pub const POLLOUT: i16 = 0x0004;
pub const POLLERR: i16 = 0x0008;
pub const POLLHUP: i16 = 0x0010;
pub const POLLNVAL: i16 = 0x0020;

/// One `struct kevent`: 32 bytes on the wire. `data` is the
/// timer interval in milliseconds for `EVFILT_TIMER`, the
/// signal count for `EVFILT_SIGNAL`, and the trigger payload
/// for `EVFILT_USER`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kevent {
    pub ident: u64,
    pub filter: i16,
    pub flags: u16,
    pub fflags: u32,
    pub data: i64,
    pub udata: u64,
}

impl Kevent {
    pub fn new(ident: u64, filter: i16, flags: u16) -> Self {
        Self {
            ident,
            filter,
            flags,
            fflags: 0,
            data: 0,
            udata: 0,
        }
    }

    /// The 32-byte little-endian wire form.
    pub fn to_bytes(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        out[0..8].copy_from_slice(&self.ident.to_le_bytes());
        out[8..10].copy_from_slice(&self.filter.to_le_bytes());
        out[10..12].copy_from_slice(&self.flags.to_le_bytes());
        out[12..16].copy_from_slice(&self.fflags.to_le_bytes());
        out[16..24].copy_from_slice(&self.data.to_le_bytes());
        out[24..32].copy_from_slice(&self.udata.to_le_bytes());
        out
    }

    /// Parse the 32-byte wire form. Returns None on a short slice.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 32 {
            return None;
        }
        Some(Self {
            ident: u64::from_le_bytes(bytes[0..8].try_into().unwrap()),
            filter: i16::from_le_bytes(bytes[8..10].try_into().unwrap()),
            flags: u16::from_le_bytes(bytes[10..12].try_into().unwrap()),
            fflags: u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
            data: i64::from_le_bytes(bytes[16..24].try_into().unwrap()),
            udata: u64::from_le_bytes(bytes[24..32].try_into().unwrap()),
        })
    }
}

#[derive(Debug, Clone)]
struct Registration {
    ident: u64,
    filter: i16,
    flags: u16,
    fflags: u32,
    udata: u64,
    /// Timer interval in milliseconds.
    interval_ms: u64,
    /// Next fire time for a timer, in milliseconds.
    next_fire_ms: u64,
    disabled: bool,
    /// Latched trigger payload for USER and SIGNAL filters.
    triggered: Option<i64>,
}

/// One kqueue: a set of event registrations and their latched
/// triggers. Readiness of file descriptors is supplied by the
/// caller, so the same queue works on host and under qemu.
#[derive(Debug, Default)]
pub struct Kqueue {
    registrations: Vec<Registration>,
}

impl Kqueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn registration_count(&self) -> usize {
        self.registrations.len()
    }

    /// (ident, filter) of every registration, for the layer to
    /// precompute fd readiness before `pending` runs.
    pub fn registrations(&self) -> Vec<(u64, i16)> {
        self.registrations
            .iter()
            .map(|r| (r.ident, r.filter))
            .collect()
    }

    fn find(&mut self, ident: u64, filter: i16) -> Option<&mut Registration> {
        self.registrations
            .iter_mut()
            .find(|r| r.ident == ident && r.filter == filter)
    }

    /// Apply a changelist. `EV_ADD` inserts or replaces a
    /// registration; `EV_DELETE` removes it; `EV_ENABLE` /
    /// `EV_DISABLE` toggle it. `now_ms` starts a timer's clock.
    pub fn register(&mut self, changes: &[Kevent], now_ms: u64) {
        self.register_receipts(changes, now_ms);
    }

    /// `register` plus EV_RECEIPT handling: every change
    /// carrying EV_RECEIPT yields a receipt event (EV_ERROR
    /// set, data 0 — registration here does not fail) for the
    /// caller to return ahead of pending events, matching
    /// kevent's contract.
    pub fn register_receipts(&mut self, changes: &[Kevent], now_ms: u64) -> Vec<Kevent> {
        let mut receipts = Vec::new();
        for change in changes {
            if change.flags & EV_RECEIPT != 0 {
                receipts.push(Kevent {
                    ident: change.ident,
                    filter: change.filter,
                    flags: EV_ERROR,
                    fflags: 0,
                    data: 0,
                    udata: change.udata,
                });
            }
        }
        self.register_inner(changes, now_ms);
        receipts
    }

    fn register_inner(&mut self, changes: &[Kevent], now_ms: u64) {
        for change in changes {
            if change.flags & EV_DELETE != 0 {
                self.registrations
                    .retain(|r| !(r.ident == change.ident && r.filter == change.filter));
                continue;
            }
            if change.flags & EV_ENABLE != 0 {
                if let Some(reg) = self.find(change.ident, change.filter) {
                    reg.disabled = false;
                }
                continue;
            }
            if change.flags & EV_DISABLE != 0 {
                if let Some(reg) = self.find(change.ident, change.filter) {
                    reg.disabled = true;
                }
                continue;
            }
            if change.flags & EV_ADD == 0 {
                continue;
            }
            let interval_ms = if change.filter == EVFILT_TIMER && change.data > 0 {
                change.data as u64
            } else {
                0
            };
            let reg = Registration {
                ident: change.ident,
                filter: change.filter,
                flags: change.flags,
                fflags: change.fflags,
                udata: change.udata,
                interval_ms,
                next_fire_ms: now_ms + interval_ms,
                disabled: false,
                triggered: None,
            };
            if let Some(existing) = self.find(change.ident, change.filter) {
                *existing = reg;
            } else {
                self.registrations.push(reg);
            }
        }
    }

    /// Drop every registration watching descriptor `fd`, and
    /// return how many went. This is the watcher half of a
    /// close: when a descriptor closes (directly, or because
    /// `dup2`/`dup3` replaced it), Darwin removes the kevents
    /// that reference it, so the number must not keep
    /// reporting readiness for whatever description lands on
    /// it next. Only the descriptor filters go; timers, user
    /// events, and signal watches key on other idents.
    pub fn forget_fd(&mut self, fd: u64) -> usize {
        let before = self.registrations.len();
        self.registrations.retain(|r| {
            !(r.ident == fd
                && matches!(r.filter, EVFILT_READ | EVFILT_WRITE | EVFILT_VNODE))
        });
        before - self.registrations.len()
    }

    /// Latch a user event: the next `pending` call reports it.
    pub fn trigger_user(&mut self, ident: u64, data: i64) {
        if let Some(reg) = self.find(ident, EVFILT_USER) {
            reg.triggered = Some(data);
        }
    }

    /// Latch a signal delivery for `EVFILT_SIGNAL` registrations
    /// watching this signal number.
    pub fn trigger_signal(&mut self, signum: i32) {
        if let Some(reg) = self.find(signum as u64, EVFILT_SIGNAL) {
            let count = reg.triggered.unwrap_or(0) + 1;
            reg.triggered = Some(count);
        }
    }

    /// Events ready right now. `readable` / `writable` answer
    /// for file-descriptor idents. One-shot registrations are
    /// removed after they fire; timers reschedule from their
    /// interval; user and signal triggers are consumed on report.
    pub fn pending(
        &mut self,
        now_ms: u64,
        readable: &dyn Fn(u64) -> bool,
        writable: &dyn Fn(u64) -> bool,
    ) -> Vec<Kevent> {
        self.pending_machport(now_ms, readable, writable, &|_| None)
    }

    /// `pending` plus `EVFILT_MACHPORT`: `machport` answers for
    /// a Mach port ident (a port, or a port set whose members
    /// count together) with `Some(queued)` when messages are
    /// waiting; the queued count rides in the event's `data`.
    /// This filter is readiness only here — the layer's kevent
    /// carries no message buffer — and the receive that follows
    /// (through the port or its set) is the routine that
    /// rotates a served set member to the back of its set.
    pub fn pending_machport(
        &mut self,
        now_ms: u64,
        readable: &dyn Fn(u64) -> bool,
        writable: &dyn Fn(u64) -> bool,
        machport: &dyn Fn(u64) -> Option<i64>,
    ) -> Vec<Kevent> {
        let mut out = Vec::new();
        let mut remove: Vec<(u64, i16)> = Vec::new();
        for reg in self.registrations.iter_mut() {
            if reg.disabled {
                continue;
            }
            let fired: Option<i64> = match reg.filter {
                EVFILT_READ => {
                    if readable(reg.ident) {
                        Some(0)
                    } else {
                        None
                    }
                }
                EVFILT_WRITE => {
                    if writable(reg.ident) {
                        Some(0)
                    } else {
                        None
                    }
                }
                EVFILT_TIMER => {
                    if reg.interval_ms > 0 && now_ms >= reg.next_fire_ms {
                        let missed = (now_ms - reg.next_fire_ms) / reg.interval_ms + 1;
                        reg.next_fire_ms += missed * reg.interval_ms;
                        Some(missed as i64)
                    } else {
                        None
                    }
                }
                EVFILT_USER | EVFILT_SIGNAL => reg.triggered.take(),
                EVFILT_MACHPORT => machport(reg.ident),
                _ => None,
            };
            if let Some(data) = fired {
                out.push(Kevent {
                    ident: reg.ident,
                    filter: reg.filter,
                    flags: 0,
                    fflags: reg.fflags,
                    data,
                    udata: reg.udata,
                });
                if reg.flags & EV_ONESHOT != 0 {
                    remove.push((reg.ident, reg.filter));
                }
            }
        }
        for (ident, filter) in remove {
            self.registrations
                .retain(|r| !(r.ident == ident && r.filter == filter));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kevent_wire_form_round_trips() {
        let ev = Kevent {
            ident: 3,
            filter: EVFILT_READ,
            flags: EV_ADD,
            fflags: 0,
            data: 42,
            udata: 7,
        };
        let bytes = ev.to_bytes();
        assert_eq!(bytes.len(), 32);
        assert_eq!(Kevent::from_bytes(&bytes).unwrap(), ev);
        assert!(Kevent::from_bytes(&bytes[..31]).is_none());
    }

    #[test]
    fn timer_fires_on_interval_and_reschedules() {
        let mut kq = Kqueue::new();
        kq.register(
            &[Kevent {
                ident: 1,
                filter: EVFILT_TIMER,
                flags: EV_ADD,
                fflags: 0,
                data: 100,
                udata: 0,
            }],
            0,
        );
        let never = |_: u64| false;
        assert!(kq.pending(50, &never, &never).is_empty());
        let fired = kq.pending(100, &never, &never);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].filter, EVFILT_TIMER);
        assert_eq!(fired[0].data, 1);
        assert!(kq.pending(150, &never, &never).is_empty());
        let fired = kq.pending(250, &never, &never);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].data, 1);
    }

    #[test]
    fn user_and_signal_triggers_consume_once() {
        let mut kq = Kqueue::new();
        kq.register(
            &[
                Kevent::new(9, EVFILT_USER, EV_ADD),
                Kevent::new(2, EVFILT_SIGNAL, EV_ADD),
            ],
            0,
        );
        let never = |_: u64| false;
        assert!(kq.pending(0, &never, &never).is_empty());
        kq.trigger_user(9, 21);
        kq.trigger_signal(2);
        kq.trigger_signal(2);
        let fired = kq.pending(0, &never, &never);
        assert_eq!(fired.len(), 2);
        let user = fired.iter().find(|e| e.filter == EVFILT_USER).unwrap();
        assert_eq!(user.data, 21);
        let signal = fired.iter().find(|e| e.filter == EVFILT_SIGNAL).unwrap();
        assert_eq!(signal.data, 2);
        assert!(kq.pending(0, &never, &never).is_empty());
    }

    #[test]
    fn oneshot_delete_and_disable() {
        let mut kq = Kqueue::new();
        kq.register(
            &[
                Kevent::new(5, EVFILT_USER, EV_ADD | EV_ONESHOT),
                Kevent::new(6, EVFILT_USER, EV_ADD),
            ],
            0,
        );
        assert_eq!(kq.registration_count(), 2);
        kq.trigger_user(5, 1);
        kq.trigger_user(6, 1);
        let never = |_: u64| false;
        let fired = kq.pending(0, &never, &never);
        assert_eq!(fired.len(), 2);
        assert_eq!(kq.registration_count(), 1);
        kq.register(&[Kevent::new(6, EVFILT_USER, EV_DISABLE)], 0);
        kq.trigger_user(6, 1);
        assert!(kq.pending(0, &never, &never).is_empty());
        kq.register(&[Kevent::new(6, EVFILT_USER, EV_ENABLE)], 0);
        assert_eq!(kq.pending(0, &never, &never).len(), 1);
        kq.register(&[Kevent::new(6, EVFILT_USER, EV_DELETE)], 0);
        assert_eq!(kq.registration_count(), 0);
    }

    #[test]
    fn fd_readiness_comes_from_the_caller() {
        let mut kq = Kqueue::new();
        kq.register(
            &[
                Kevent::new(3, EVFILT_READ, EV_ADD),
                Kevent::new(4, EVFILT_WRITE, EV_ADD),
            ],
            0,
        );
        let readable = |fd: u64| fd == 3;
        let writable = |_: u64| false;
        let fired = kq.pending(0, &readable, &writable);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].ident, 3);
    }

    #[test]
    fn forget_fd_drops_only_descriptor_watches() {
        let mut kq = Kqueue::new();
        kq.register(
            &[
                Kevent::new(3, EVFILT_READ, EV_ADD),
                Kevent::new(3, EVFILT_WRITE, EV_ADD),
                Kevent::new(4, EVFILT_READ, EV_ADD),
                Kevent::new(3, EVFILT_USER, EV_ADD),
            ],
            0,
        );
        assert_eq!(kq.forget_fd(3), 2);
        assert_eq!(kq.registration_count(), 2);
        // The other descriptor and the user event survive.
        let readable = |_: u64| true;
        let fired = kq.pending(0, &readable, &readable);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].ident, 4);
        assert_eq!(kq.forget_fd(99), 0);
    }

    #[test]
    fn readiness_reaches_every_knote_on_one_descriptor() {
        // Multi-knote delivery (round 15 find): one ready
        // descriptor fires its READ and WRITE knotes on one
        // queue and its READ knote on a second queue; no
        // knote consumes another's readiness.
        let mut kq1 = Kqueue::new();
        let mut kq2 = Kqueue::new();
        kq1.register(
            &[
                Kevent::new(7, EVFILT_READ, EV_ADD),
                Kevent::new(7, EVFILT_WRITE, EV_ADD),
            ],
            0,
        );
        kq2.register(&[Kevent::new(7, EVFILT_READ, EV_ADD)], 0);
        let readable = |fd: u64| fd == 7;
        let writable = |fd: u64| fd == 7;
        let fired1 = kq1.pending(0, &readable, &writable);
        assert_eq!(fired1.len(), 2);
        let fired2 = kq2.pending(0, &readable, &writable);
        assert_eq!(fired2.len(), 1);
        assert_eq!(fired2[0].filter, EVFILT_READ);
        // Level-triggered: still ready on the next pass.
        assert_eq!(kq1.pending(0, &readable, &writable).len(), 2);
        assert_eq!(kq2.pending(0, &readable, &writable).len(), 1);
    }

    #[test]
    fn receipts_answer_ev_receipt_changes() {
        let mut kq = Kqueue::new();
        let receipts = kq.register_receipts(
            &[
                Kevent::new(3, EVFILT_READ, EV_ADD | EV_RECEIPT),
                Kevent::new(4, EVFILT_WRITE, EV_ADD),
            ],
            0,
        );
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].ident, 3);
        assert_eq!(receipts[0].flags & EV_ERROR, EV_ERROR);
        assert_eq!(receipts[0].data, 0);
        assert_eq!(kq.registration_count(), 2);
    }
}
