//! Darwin round 13 (Milestone 82): the threading and event
//! batch. Syscall numbers were read live from xnu-8796
//! `bsd/kern/syscalls.master` (see `syscalls.rs`): the psynch
//! block 297-312, `__semwait_signal` 334, `__pthread_chdir`
//! 348, `__pthread_fchdir` 349, `workq_open` 367,
//! `workq_kernreturn` 368, `ledger` 373, `kevent_qos` 374,
//! `kevent_id` 375, `__sigwait_nocancel` 422,
//! `__semwait_signal_nocancel` 423, `fstatat64` 470,
//! `getattrlistat` 476, `proc_trace_log` 477, `openbyid_np`
//! 479, `thread_selfusage` 482, `sys_ulock_wait` 515,
//! `sys_ulock_wake` 516, `kqueue_workloop_ctl` 530, and
//! `sys_ulock_wait2` 544.
//!
//! Waits never block the host: a wait that cannot proceed
//! records the waiter and reports `WouldBlock` (or the errno
//! the real call returns for the non-blocking outcome, such
//! as `EAGAIN` on a stale generation), and a later wake
//! grants the waiter in arrival order. Timeouts run on a
//! caller-supplied clock. `getentropy` (500, tabled in
//! Milestone 73) gains a real ChaCha20 stream here.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::events::{Kevent, Kqueue};
use crate::files::GuestFdTable;
use crate::DarwinError;

const EAGAIN: i32 = 35;
const EINTR: i32 = 4;
const EINVAL: i32 = 22;
const ENOENT: i32 = 2;
const EIO: i32 = 5;
const ETIMEDOUT: i32 = 60;
const ENOSPC: i32 = 28;
const EPERM: i32 = 1;

fn errno(call: &'static str, errno: i32) -> DarwinError {
    DarwinError::SystemCall { call, errno }
}

/// Arguments for one `ThreadBatch6::dispatch` call. Fields a
/// given syscall does not use are ignored.
#[derive(Debug, Clone, Default)]
pub struct ThreadArgs6 {
    pub addr: u64,
    pub tid: u64,
    pub gen: u32,
    pub gen2: u32,
    pub value: u64,
    pub value2: u64,
    pub fd: i32,
    pub fd2: i32,
    pub path: String,
    pub bytes: Vec<u8>,
    pub cmd: i32,
    pub flags: u32,
    pub now_us: u64,
    pub timeout_us: u64,
    pub qos: u32,
    pub changes: Vec<Kevent>,
    pub mask: u64,
}

// ---------------------------------------------------------------
// psynch: mutex, rwlock, condvar generation counters
// ---------------------------------------------------------------

/// Outcome of one psynch call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PsyncResult6 {
    /// The lock was acquired by the caller.
    Acquired,
    /// The call released state and woke these waiters, in
    /// wake order. For a mutex drop the first waiter now
    /// owns the mutex.
    Released(Vec<u64>),
    /// The caller is queued as a waiter.
    WouldBlock,
    /// The generation the caller passed does not match the
    /// lock's current generation: the fast path already
    /// changed state, so the caller retries instead of
    /// sleeping (`EAGAIN` in the real call).
    StaleGeneration,
    /// A condvar wait consumed a preposted signal and
    /// returned without sleeping.
    Preposted,
}

#[derive(Debug, Default)]
struct Mutex6 {
    owner: Option<u64>,
    generation: u32,
    waiters: VecDeque<u64>,
}

#[derive(Debug, Default)]
struct RwLock6 {
    readers: u32,
    writer: Option<u64>,
    generation: u32,
    reader_waiters: VecDeque<u64>,
    writer_waiters: VecDeque<u64>,
    /// A reader queued by `rw_upgrade`: its read hold
    /// converts to the write hold when granted.
    upgrader: Option<u64>,
    /// Readers that took the long-wait path
    /// (`psynch_rw_longrdlock`).
    long_readers: u32,
}

#[derive(Debug, Default)]
struct Condvar6 {
    generation: u32,
    waiters: VecDeque<u64>,
    /// Signals posted with no waiter, remembered for the
    /// next waiters (the psynch prepost count).
    preposts: u32,
}

/// The psynch batch: per-address mutex, rwlock, and condvar
/// state with generation counters, modelled on the
/// `psynch_*` syscalls libpthread uses under its locks.
#[derive(Debug, Default)]
pub struct PsyncBatch6 {
    mutexes: HashMap<u64, Mutex6>,
    rwlocks: HashMap<u64, RwLock6>,
    condvars: HashMap<u64, Condvar6>,
}

impl PsyncBatch6 {
    pub fn new() -> Self {
        Self::default()
    }

    /// `psynch_mutexwait` (301): sleep on a contended mutex.
    /// A stale `mgen` means the lock changed under the
    /// caller, which retries instead of sleeping. A free
    /// mutex is acquired outright. Otherwise the caller
    /// queues behind earlier waiters.
    pub fn mutex_wait(&mut self, addr: u64, mgen: u32, tid: u64) -> PsyncResult6 {
        let m = self.mutexes.entry(addr).or_default();
        if mgen != m.generation {
            return PsyncResult6::StaleGeneration;
        }
        if m.owner.is_none() {
            m.owner = Some(tid);
            m.generation = m.generation.wrapping_add(1);
            return PsyncResult6::Acquired;
        }
        if m.owner == Some(tid) {
            return PsyncResult6::StaleGeneration;
        }
        if !m.waiters.contains(&tid) {
            m.waiters.push_back(tid);
        }
        PsyncResult6::WouldBlock
    }

    /// `psynch_mutexdrop` (302): release a mutex. The first
    /// waiter takes ownership; the generation advances so
    /// stale waiters retry.
    pub fn mutex_drop(&mut self, addr: u64, tid: u64) -> Result<PsyncResult6, DarwinError> {
        let m = self.mutexes.entry(addr).or_default();
        if m.owner != Some(tid) {
            return Err(errno("psynch_mutexdrop", EPERM));
        }
        m.generation = m.generation.wrapping_add(1);
        match m.waiters.pop_front() {
            Some(next) => {
                m.owner = Some(next);
                m.generation = m.generation.wrapping_add(1);
                Ok(PsyncResult6::Released(vec![next]))
            }
            None => {
                m.owner = None;
                Ok(PsyncResult6::Released(Vec::new()))
            }
        }
    }

    pub fn mutex_owner(&self, addr: u64) -> Option<u64> {
        self.mutexes.get(&addr).and_then(|m| m.owner)
    }

    pub fn mutex_generation(&self, addr: u64) -> u32 {
        self.mutexes.get(&addr).map(|m| m.generation).unwrap_or(0)
    }

    fn rw_read(&mut self, addr: u64, lgen: u32, tid: u64, long: bool) -> PsyncResult6 {
        let rw = self.rwlocks.entry(addr).or_default();
        if lgen != rw.generation {
            return PsyncResult6::StaleGeneration;
        }
        if rw.writer.is_none() && rw.writer_waiters.is_empty() {
            rw.readers += 1;
            if long {
                rw.long_readers += 1;
            }
            rw.generation = rw.generation.wrapping_add(1);
            return PsyncResult6::Acquired;
        }
        if !rw.reader_waiters.contains(&tid) {
            rw.reader_waiters.push_back(tid);
        }
        PsyncResult6::WouldBlock
    }

    /// `psynch_rw_rdlock` (306).
    pub fn rw_rdlock(&mut self, addr: u64, lgen: u32, tid: u64) -> PsyncResult6 {
        self.rw_read(addr, lgen, tid, false)
    }

    /// `psynch_rw_longrdlock` (297): the long-wait read
    /// path; the reader is counted separately so tests can
    /// tell the two paths apart.
    pub fn rw_longrdlock(&mut self, addr: u64, lgen: u32, tid: u64) -> PsyncResult6 {
        self.rw_read(addr, lgen, tid, true)
    }

    /// `psynch_rw_wrlock` (307).
    pub fn rw_wrlock(&mut self, addr: u64, lgen: u32, tid: u64) -> PsyncResult6 {
        let rw = self.rwlocks.entry(addr).or_default();
        if lgen != rw.generation {
            return PsyncResult6::StaleGeneration;
        }
        if rw.writer.is_none() && rw.readers == 0 {
            rw.writer = Some(tid);
            rw.generation = rw.generation.wrapping_add(1);
            return PsyncResult6::Acquired;
        }
        if !rw.writer_waiters.contains(&tid) {
            rw.writer_waiters.push_back(tid);
        }
        PsyncResult6::WouldBlock
    }

    /// `psynch_rw_upgrade` (300): a reader becomes the
    /// writer. Only a sole reader upgrades in place; with
    /// other readers present the caller queues as a writer
    /// and keeps its read hold until granted.
    pub fn rw_upgrade(&mut self, addr: u64, tid: u64) -> PsyncResult6 {
        let rw = self.rwlocks.entry(addr).or_default();
        if rw.writer == Some(tid) {
            return PsyncResult6::Acquired;
        }
        if rw.writer.is_none() && rw.readers == 1 {
            rw.readers = 0;
            rw.writer = Some(tid);
            rw.generation = rw.generation.wrapping_add(1);
            return PsyncResult6::Acquired;
        }
        if !rw.writer_waiters.contains(&tid) {
            rw.writer_waiters.push_back(tid);
        }
        rw.upgrader = Some(tid);
        PsyncResult6::WouldBlock
    }

    /// `psynch_rw_downgrade` (299): the writer becomes a
    /// reader and queued readers are granted.
    pub fn rw_downgrade(&mut self, addr: u64, tid: u64) -> Result<PsyncResult6, DarwinError> {
        let rw = self.rwlocks.entry(addr).or_default();
        if rw.writer != Some(tid) {
            return Err(errno("psynch_rw_downgrade", EPERM));
        }
        rw.writer = None;
        rw.readers += 1;
        let granted: Vec<u64> = rw.reader_waiters.drain(..).collect();
        rw.readers += granted.len() as u32;
        rw.generation = rw.generation.wrapping_add(1);
        Ok(PsyncResult6::Released(granted))
    }

    /// `psynch_rw_yieldwrlock` (298): the writer yields to
    /// queued readers, granting them all, and requeues
    /// itself behind them as a writer waiter.
    pub fn rw_yieldwrlock(&mut self, addr: u64, tid: u64) -> Result<PsyncResult6, DarwinError> {
        let rw = self.rwlocks.entry(addr).or_default();
        if rw.writer != Some(tid) {
            return Err(errno("psynch_rw_yieldwrlock", EPERM));
        }
        rw.writer = None;
        let granted: Vec<u64> = rw.reader_waiters.drain(..).collect();
        rw.readers += granted.len() as u32;
        rw.writer_waiters.push_back(tid);
        rw.generation = rw.generation.wrapping_add(1);
        Ok(PsyncResult6::Released(granted))
    }

    /// `psynch_rw_unlock` (308) and `psynch_rw_unlock2`
    /// (309): release one hold. When the lock drains, the
    /// first writer waiter is granted; otherwise queued
    /// readers are granted together.
    pub fn rw_unlock(&mut self, addr: u64, tid: u64) -> Result<PsyncResult6, DarwinError> {
        let rw = self.rwlocks.entry(addr).or_default();
        if rw.writer == Some(tid) {
            rw.writer = None;
        } else if rw.readers > 0 {
            rw.readers -= 1;
            if rw.long_readers > 0 {
                rw.long_readers -= 1;
            }
        } else {
            return Err(errno("psynch_rw_unlock", EPERM));
        }
        rw.generation = rw.generation.wrapping_add(1);
        if rw.writer.is_none() {
            // An upgrading reader converts its own read
            // hold: with one reader left and that reader at
            // the head of the writer queue, grant it.
            let upgrade_grant = rw.readers == 1
                && rw.upgrader.is_some()
                && rw.writer_waiters.front() == rw.upgrader.as_ref();
            if rw.readers == 0 || upgrade_grant {
                if let Some(next) = rw.writer_waiters.pop_front() {
                    if upgrade_grant {
                        rw.readers = 0;
                        rw.upgrader = None;
                    }
                    rw.writer = Some(next);
                    rw.generation = rw.generation.wrapping_add(1);
                    return Ok(PsyncResult6::Released(vec![next]));
                }
            }
        }
        if rw.writer.is_none() && !rw.reader_waiters.is_empty() && rw.writer_waiters.is_empty() {
            let granted: Vec<u64> = rw.reader_waiters.drain(..).collect();
            rw.readers += granted.len() as u32;
            rw.generation = rw.generation.wrapping_add(1);
            return Ok(PsyncResult6::Released(granted));
        }
        Ok(PsyncResult6::Released(Vec::new()))
    }

    pub fn rwlocks_gen(&self, addr: u64) -> u32 {
        self.rwlocks.get(&addr).map(|rw| rw.generation).unwrap_or(0)
    }

    pub fn rw_state(&self, addr: u64) -> (u32, Option<u64>, u32) {
        match self.rwlocks.get(&addr) {
            Some(rw) => (rw.readers, rw.writer, rw.long_readers),
            None => (0, None, 0),
        }
    }

    /// `psynch_cvwait` (305): wait on a condvar. A preposted
    /// signal is consumed without sleeping; otherwise the
    /// caller queues.
    pub fn cv_wait(&mut self, addr: u64, tid: u64) -> PsyncResult6 {
        let cv = self.condvars.entry(addr).or_default();
        if cv.preposts > 0 {
            cv.preposts -= 1;
            cv.generation = cv.generation.wrapping_add(1);
            return PsyncResult6::Preposted;
        }
        if !cv.waiters.contains(&tid) {
            cv.waiters.push_back(tid);
        }
        PsyncResult6::WouldBlock
    }

    /// `psynch_cvsignal` (304): wake the first waiter, or
    /// prepost the signal when nobody waits.
    pub fn cv_signal(&mut self, addr: u64) -> PsyncResult6 {
        let cv = self.condvars.entry(addr).or_default();
        cv.generation = cv.generation.wrapping_add(1);
        match cv.waiters.pop_front() {
            Some(tid) => PsyncResult6::Released(vec![tid]),
            None => {
                cv.preposts += 1;
                PsyncResult6::Released(Vec::new())
            }
        }
    }

    /// `psynch_cvbroad` (303): wake every waiter in
    /// arrival order. A broadcast with no waiters preposts
    /// nothing.
    pub fn cv_broadcast(&mut self, addr: u64) -> PsyncResult6 {
        let cv = self.condvars.entry(addr).or_default();
        cv.generation = cv.generation.wrapping_add(1);
        PsyncResult6::Released(cv.waiters.drain(..).collect())
    }

    /// `psynch_cvclrprepost` (312): clear preposted
    /// signals. Returns how many were cleared.
    pub fn cv_clear_prepost(&mut self, addr: u64) -> u32 {
        let cv = self.condvars.entry(addr).or_default();
        let cleared = cv.preposts;
        cv.preposts = 0;
        cv.generation = cv.generation.wrapping_add(1);
        cleared
    }

    pub fn cv_state(&self, addr: u64) -> (usize, u32) {
        match self.condvars.get(&addr) {
            Some(cv) => (cv.waiters.len(), cv.preposts),
            None => (0, 0),
        }
    }
}

// ---------------------------------------------------------------
// ulock: address-keyed wait queues
// ---------------------------------------------------------------

/// `UL_COMPARE_AND_WAIT`.
pub const UL_COMPARE_AND_WAIT6: u32 = 1;
/// `UL_UNFAIR_LOCK`.
pub const UL_UNFAIR_LOCK6: u32 = 2;
/// `ULF_WAKE_ALL`.
pub const ULF_WAKE_ALL6: u32 = 0x0000_0100;
/// `ULF_WAKE_THREAD`.
pub const ULF_WAKE_THREAD6: u32 = 0x0000_0200;

#[derive(Debug, Clone)]
struct UlockWaiter6 {
    tid: u64,
    deadline_us: Option<u64>,
}

/// `sys_ulock_wait` / `sys_ulock_wake` / `sys_ulock_wait2`
/// (515, 516, 544): wait queues keyed by address over a
/// word store the caller pokes, matching the compare-and-
/// wait contract: the wait only sleeps while the word still
/// holds the expected value.
#[derive(Debug, Default)]
pub struct Ulock6 {
    words: HashMap<u64, u64>,
    waiters: HashMap<u64, VecDeque<UlockWaiter6>>,
}

impl Ulock6 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Store a word, as guest code writing the lock word
    /// would.
    pub fn poke(&mut self, addr: u64, value: u64) {
        self.words.insert(addr, value);
    }

    pub fn word(&self, addr: u64) -> u64 {
        self.words.get(&addr).copied().unwrap_or(0)
    }

    /// `sys_ulock_wait` (515) and `sys_ulock_wait2` (544):
    /// sleep while `*addr == value`. A changed word is
    /// `EAGAIN`. `timeout_us` of 0 waits without a deadline.
    pub fn wait(
        &mut self,
        operation: u32,
        addr: u64,
        value: u64,
        tid: u64,
        now_us: u64,
        timeout_us: u64,
    ) -> Result<(), DarwinError> {
        let kind = operation & 0xff;
        if kind != UL_COMPARE_AND_WAIT6 && kind != UL_UNFAIR_LOCK6 {
            return Err(errno("sys_ulock_wait", EINVAL));
        }
        if self.word(addr) != value {
            return Err(errno("sys_ulock_wait", EAGAIN));
        }
        let deadline_us = if timeout_us == 0 {
            None
        } else {
            Some(now_us.saturating_add(timeout_us))
        };
        self.waiters
            .entry(addr)
            .or_default()
            .push_back(UlockWaiter6 { tid, deadline_us });
        Ok(())
    }

    /// `sys_ulock_wake` (516): wake one waiter, or every
    /// waiter with `ULF_WAKE_ALL`. `ULF_WAKE_THREAD` wakes
    /// only the named thread. Returns the woken tids.
    pub fn wake(&mut self, operation: u32, addr: u64, wake_tid: u64) -> Vec<u64> {
        let Some(queue) = self.waiters.get_mut(&addr) else {
            return Vec::new();
        };
        if operation & ULF_WAKE_THREAD6 != 0 {
            if let Some(pos) = queue.iter().position(|w| w.tid == wake_tid) {
                let w = queue.remove(pos).unwrap();
                return vec![w.tid];
            }
            return Vec::new();
        }
        if operation & ULF_WAKE_ALL6 != 0 {
            return queue.drain(..).map(|w| w.tid).collect();
        }
        match queue.pop_front() {
            Some(w) => vec![w.tid],
            None => Vec::new(),
        }
    }

    /// Expire waiters whose deadline has passed at `now_us`.
    /// Returns the expired tids in address order.
    pub fn advance(&mut self, now_us: u64) -> Vec<u64> {
        let mut expired = Vec::new();
        let mut addrs: Vec<u64> = self.waiters.keys().copied().collect();
        addrs.sort_unstable();
        for addr in addrs {
            let queue = self.waiters.get_mut(&addr).unwrap();
            let mut kept = VecDeque::new();
            while let Some(w) = queue.pop_front() {
                match w.deadline_us {
                    Some(deadline) if now_us >= deadline => expired.push(w.tid),
                    _ => kept.push_back(w),
                }
            }
            *queue = kept;
        }
        expired
    }

    pub fn waiter_count(&self, addr: u64) -> usize {
        self.waiters.get(&addr).map(|q| q.len()).unwrap_or(0)
    }
}

// ---------------------------------------------------------------
// workq + ledger
// ---------------------------------------------------------------

/// `WORKQOPS_QUEUE_REQTHREADS`.
pub const WORKQOPS_QUEUE_REQTHREADS6: i32 = 1;
/// `WORKQOPS_THREAD_RETURN`.
pub const WORKQOPS_THREAD_RETURN6: i32 = 2;
/// `WORKQOPS_THREAD_SETCONC`.
pub const WORKQOPS_THREAD_SETCONC6: i32 = 4;

/// QoS classes (`qos_class_t` values from
/// `sys/qos.h`): maintenance 0x05, background 0x09,
/// utility 0x11, default 0x15, user-initiated 0x19,
/// user-interactive 0x21.
pub fn qos_name6(qos: u32) -> &'static str {
    match qos {
        0x05 => "maintenance",
        0x09 => "background",
        0x11 => "utility",
        0x15 => "default",
        0x19 => "user-initiated",
        0x21 => "user-interactive",
        _ => "unspecified",
    }
}

#[derive(Debug, Clone)]
struct LedgerEntry6 {
    seq: u64,
    delta: i64,
    balance: i64,
}

#[derive(Debug, Default)]
struct Ledger6 {
    balance: i64,
    entries: Vec<LedgerEntry6>,
}

/// `workq_open` / `workq_kernreturn` (367, 368) thread
/// accounting plus `ledger` (373) credit/debit accounts.
/// The workqueue spawns threads on request up to its target
/// concurrency; a returning thread is counted out.
#[derive(Debug, Default)]
pub struct Workq6 {
    opened: bool,
    target_concurrency: u32,
    live_threads: u32,
    spawned_total: u64,
    returned_total: u64,
    /// QoS class of the most recent thread request.
    last_qos: u32,
    ledgers: HashMap<u64, Ledger6>,
}

impl Workq6 {
    pub fn new() -> Self {
        Self {
            target_concurrency: 8,
            ..Self::default()
        }
    }

    /// `workq_open` (367).
    pub fn open(&mut self) -> Result<(), DarwinError> {
        if self.opened {
            return Err(errno("workq_open", EINVAL));
        }
        self.opened = true;
        Ok(())
    }

    /// `workq_kernreturn` (368): request threads, return a
    /// thread, or set the target concurrency. Returns the
    /// number of threads spawned by this call.
    pub fn kernreturn(
        &mut self,
        options: i32,
        item: u64,
        prio: i32,
    ) -> Result<u32, DarwinError> {
        if !self.opened {
            return Err(errno("workq_kernreturn", EINVAL));
        }
        match options {
            WORKQOPS_QUEUE_REQTHREADS6 => {
                let want = item as u32;
                let room = self.target_concurrency.saturating_sub(self.live_threads);
                let spawned = want.min(room);
                self.live_threads += spawned;
                self.spawned_total += spawned as u64;
                self.last_qos = prio as u32;
                Ok(spawned)
            }
            WORKQOPS_THREAD_RETURN6 => {
                if self.live_threads == 0 {
                    return Err(errno("workq_kernreturn", EINVAL));
                }
                self.live_threads -= 1;
                self.returned_total += 1;
                Ok(0)
            }
            WORKQOPS_THREAD_SETCONC6 => {
                self.target_concurrency = item as u32;
                Ok(0)
            }
            _ => Err(errno("workq_kernreturn", EINVAL)),
        }
    }

    pub fn live_threads(&self) -> u32 {
        self.live_threads
    }

    pub fn spawned_total(&self) -> u64 {
        self.spawned_total
    }

    pub fn last_qos(&self) -> u32 {
        self.last_qos
    }

    /// `ledger` (373): cmd 1 credits, cmd 2 debits (a
    /// debit past the balance is `ENOSPC`), cmd 3 reads
    /// the balance. Every movement is journalled.
    pub fn ledger(&mut self, cmd: i32, id: u64, amount: i64) -> Result<i64, DarwinError> {
        let ledger = self.ledgers.entry(id).or_default();
        match cmd {
            1 => {
                ledger.balance += amount;
            }
            2 => {
                if amount > ledger.balance {
                    return Err(errno("ledger", ENOSPC));
                }
                ledger.balance -= amount;
            }
            3 => return Ok(ledger.balance),
            _ => return Err(errno("ledger", EINVAL)),
        }
        let seq = ledger.entries.len() as u64 + 1;
        let balance = ledger.balance;
        ledger.entries.push(LedgerEntry6 {
            seq,
            delta: if cmd == 1 { amount } else { -amount },
            balance,
        });
        Ok(balance)
    }

    pub fn ledger_entries(&self, id: u64) -> usize {
        self.ledgers.get(&id).map(|l| l.entries.len()).unwrap_or(0)
    }
}

// ---------------------------------------------------------------
// kevent_qos / kevent_id / workloops
// ---------------------------------------------------------------

/// One `kevent_qos_s` delivery: the event plus the QoS
/// class its registration carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QosEvent6 {
    pub event: Kevent,
    pub qos: u32,
}

/// `kevent_qos` (374), `kevent_id` (375), and
/// `kqueue_workloop_ctl` (530) over the real `Kqueue`.
/// Deliveries are ordered by QoS class, highest first, then
/// by registration order; `data_available` accounts 64
/// bytes per `kevent_qos_s`.
#[derive(Debug, Default)]
pub struct KeventQos6 {
    queue: Kqueue,
    /// (ident, filter) -> QoS class.
    qos: HashMap<(u64, i16), u32>,
    /// Registration order of (ident, filter) pairs.
    order: Vec<(u64, i16)>,
    workloops: HashMap<u64, u64>,
    next_workloop_fd: u64,
}

impl KeventQos6 {
    pub fn new() -> Self {
        Self {
            next_workloop_fd: 100,
            ..Self::default()
        }
    }

    /// `kqueue_workloop_ctl` (530): cmd 1 registers a
    /// workloop id and returns its fd, cmd 2 unregisters.
    pub fn workloop_ctl(&mut self, cmd: u64, id: u64) -> Result<u64, DarwinError> {
        match cmd {
            1 => {
                if let Some(fd) = self.workloops.get(&id) {
                    return Ok(*fd);
                }
                let fd = self.next_workloop_fd;
                self.next_workloop_fd += 1;
                self.workloops.insert(id, fd);
                Ok(fd)
            }
            2 => {
                if self.workloops.remove(&id).is_some() {
                    Ok(0)
                } else {
                    Err(errno("kqueue_workloop_ctl", ENOENT))
                }
            }
            _ => Err(errno("kqueue_workloop_ctl", EINVAL)),
        }
    }

    /// Apply a `kevent_qos` changelist and collect ready
    /// events. Changes carry their QoS class in the
    /// `udata`-adjacent `qos` argument of the dispatch
    /// wrapper; here each change is paired with a class.
    pub fn kevent_qos(
        &mut self,
        changes: &[(Kevent, u32)],
        now_ms: u64,
        readable: &dyn Fn(u64) -> bool,
        writable: &dyn Fn(u64) -> bool,
    ) -> (Vec<QosEvent6>, usize) {
        let plain: Vec<Kevent> = changes.iter().map(|(ev, _)| *ev).collect();
        for (ev, qos) in changes {
            let key = (ev.ident, ev.filter);
            if !self.order.contains(&key) {
                self.order.push(key);
            }
            self.qos.insert(key, *qos);
        }
        self.queue.register(&plain, now_ms);
        let ready = self.queue.pending(now_ms, readable, writable);
        let mut out: Vec<QosEvent6> = ready
            .into_iter()
            .map(|event| QosEvent6 {
                qos: self
                    .qos
                    .get(&(event.ident, event.filter))
                    .copied()
                    .unwrap_or(0),
                event,
            })
            .collect();
        let order = &self.order;
        out.sort_by(|a, b| {
            b.qos.cmp(&a.qos).then_with(|| {
                let pa = order
                    .iter()
                    .position(|k| *k == (a.event.ident, a.event.filter))
                    .unwrap_or(usize::MAX);
                let pb = order
                    .iter()
                    .position(|k| *k == (b.event.ident, b.event.filter))
                    .unwrap_or(usize::MAX);
                pa.cmp(&pb)
            })
        });
        let data_available = out.len() * 64;
        (out, data_available)
    }

    /// `kevent_id` (375): like `kevent_qos`, addressed by
    /// workloop id. An unregistered id is `ENOENT`.
    pub fn kevent_id(
        &mut self,
        id: u64,
        changes: &[(Kevent, u32)],
        now_ms: u64,
        readable: &dyn Fn(u64) -> bool,
        writable: &dyn Fn(u64) -> bool,
    ) -> Result<(Vec<QosEvent6>, usize), DarwinError> {
        if !self.workloops.contains_key(&id) {
            return Err(errno("kevent_id", ENOENT));
        }
        Ok(self.kevent_qos(changes, now_ms, readable, writable))
    }
}

// ---------------------------------------------------------------
// getentropy: ChaCha20 stream
// ---------------------------------------------------------------

fn chacha_quarter_round(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    state[a] = state[a].wrapping_add(state[b]);
    state[d] ^= state[a];
    state[d] = state[d].rotate_left(16);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] ^= state[c];
    state[b] = state[b].rotate_left(12);
    state[a] = state[a].wrapping_add(state[b]);
    state[d] ^= state[a];
    state[d] = state[d].rotate_left(8);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] ^= state[c];
    state[b] = state[b].rotate_left(7);
}

/// One ChaCha20 block (RFC 8439): 64 keystream bytes for
/// `key`, `nonce`, and block `counter`.
pub fn chacha20_block6(key: &[u8; 32], nonce: &[u8; 12], counter: u32) -> [u8; 64] {
    let mut state = [0u32; 16];
    state[0] = 0x6170_7865;
    state[1] = 0x3320_646e;
    state[2] = 0x7962_2d32;
    state[3] = 0x6b20_6574;
    for i in 0..8 {
        state[4 + i] = u32::from_le_bytes(key[i * 4..i * 4 + 4].try_into().unwrap());
    }
    state[12] = counter;
    for i in 0..3 {
        state[13 + i] = u32::from_le_bytes(nonce[i * 4..i * 4 + 4].try_into().unwrap());
    }
    let initial = state;
    for _ in 0..10 {
        chacha_quarter_round(&mut state, 0, 4, 8, 12);
        chacha_quarter_round(&mut state, 1, 5, 9, 13);
        chacha_quarter_round(&mut state, 2, 6, 10, 14);
        chacha_quarter_round(&mut state, 3, 7, 11, 15);
        chacha_quarter_round(&mut state, 0, 5, 10, 15);
        chacha_quarter_round(&mut state, 1, 6, 11, 12);
        chacha_quarter_round(&mut state, 2, 7, 8, 13);
        chacha_quarter_round(&mut state, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        let word = state[i].wrapping_add(initial[i]);
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

/// `getentropy` (500): a ChaCha20 keystream seeded by the
/// caller. Fills of more than 256 bytes are `EIO`, as in
/// the real call. The stream is continuous across fills;
/// `reseed` mixes new key material in and resets the
/// counter.
#[derive(Debug, Clone)]
pub struct Entropy6 {
    key: [u8; 32],
    nonce: [u8; 12],
    counter: u32,
    block: [u8; 64],
    used: usize,
    reseeds: u64,
    bytes_served: u64,
}

impl Entropy6 {
    pub fn new(key: [u8; 32], nonce: [u8; 12]) -> Self {
        Self {
            key,
            nonce,
            counter: 0,
            block: [0u8; 64],
            used: 64,
            reseeds: 0,
            bytes_served: 0,
        }
    }

    pub fn reseed(&mut self, key: [u8; 32]) {
        self.key = key;
        self.counter = 0;
        self.used = 64;
        self.reseeds += 1;
    }

    pub fn fill(&mut self, out: &mut [u8]) -> Result<(), DarwinError> {
        if out.len() > 256 {
            return Err(errno("getentropy", EIO));
        }
        let mut written = 0;
        while written < out.len() {
            if self.used >= 64 {
                self.block = chacha20_block6(&self.key, &self.nonce, self.counter);
                self.counter = self.counter.wrapping_add(1);
                self.used = 0;
            }
            let take = (64 - self.used).min(out.len() - written);
            out[written..written + take].copy_from_slice(&self.block[self.used..self.used + take]);
            self.used += take;
            written += take;
        }
        self.bytes_served += out.len() as u64;
        Ok(())
    }

    pub fn bytes_served(&self) -> u64 {
        self.bytes_served
    }

    pub fn reseeds(&self) -> u64 {
        self.reseeds
    }
}

// ---------------------------------------------------------------
// Thread batch dispatch
// ---------------------------------------------------------------

#[derive(Debug, Default)]
struct ThreadState6 {
    cwd: String,
    user_us: u64,
    system_us: u64,
    last_seen_us: u64,
}

/// One `proc_trace_log` record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceRecord6 {
    pub pid: u64,
    pub uniqueid: u64,
    pub at_us: u64,
}

/// The Milestone 82 dispatch surface: psynch, ulock, workq,
/// ledger, kevent_qos/id, per-thread cwd and usage,
/// semwait/sigwait, and the fd-table calls fstatat64,
/// getattrlistat, and openbyid_np.
#[derive(Debug)]
pub struct ThreadBatch6 {
    pub psync: PsyncBatch6,
    pub ulock: Ulock6,
    pub workq: Workq6,
    pub kevent: KeventQos6,
    pub entropy: Entropy6,
    threads: HashMap<u64, ThreadState6>,
    /// (fsid, objid) -> path, for `openbyid_np`.
    inodes: HashMap<(u64, u64), String>,
    /// Semaphore counts for `__semwait_signal`, by sem id.
    sem_counts: HashMap<i32, i32>,
    /// Mutex semaphores released by semwait calls.
    sem_released: Vec<i32>,
    /// Semaphores destroyed under their waiters: a wait on
    /// one answers `EINVAL` (`KERN_TERMINATED`), distinct
    /// from a signal's `EINTR` (`KERN_ABORTED`).
    sem_destroyed: HashSet<i32>,
    pending_signals: VecDeque<i32>,
    pub trace_log: Vec<TraceRecord6>,
    pub call_log: Vec<(u32, &'static str)>,
}

impl Default for ThreadBatch6 {
    fn default() -> Self {
        Self::new()
    }
}

impl ThreadBatch6 {
    pub fn new() -> Self {
        Self {
            psync: PsyncBatch6::new(),
            ulock: Ulock6::new(),
            workq: Workq6::new(),
            kevent: KeventQos6::new(),
            entropy: Entropy6::new([0x42; 32], [0; 12]),
            threads: HashMap::new(),
            inodes: HashMap::new(),
            sem_counts: HashMap::new(),
            sem_released: Vec::new(),
            sem_destroyed: HashSet::new(),
            pending_signals: VecDeque::new(),
            trace_log: Vec::new(),
            call_log: Vec::new(),
        }
    }

    /// Register an inode for `openbyid_np`.
    pub fn add_inode(&mut self, fsid: u64, objid: u64, path: &str) {
        self.inodes.insert((fsid, objid), path.to_string());
    }

    /// Set a semaphore count for `__semwait_signal`.
    pub fn set_sem_count(&mut self, sem: i32, count: i32) {
        self.sem_counts.insert(sem, count);
    }

    pub fn sem_count(&self, sem: i32) -> i32 {
        self.sem_counts.get(&sem).copied().unwrap_or(0)
    }

    pub fn sem_released(&self) -> &[i32] {
        &self.sem_released
    }

    /// Destroy a semaphore: waits on it answer `EINVAL`
    /// from here on, whatever count it still carries.
    pub fn destroy_sem(&mut self, sem: i32) {
        self.sem_destroyed.insert(sem);
    }

    pub fn sem_destroyed(&self, sem: i32) -> bool {
        self.sem_destroyed.contains(&sem)
    }

    /// Queue a signal for `__sigwait_nocancel`.
    pub fn post_signal(&mut self, signum: i32) {
        self.pending_signals.push_back(signum);
    }

    pub fn thread_cwd(&self, tid: u64) -> &str {
        self.threads
            .get(&tid)
            .map(|t| t.cwd.as_str())
            .unwrap_or("/")
    }

    fn thread(&mut self, tid: u64) -> &mut ThreadState6 {
        self.threads.entry(tid).or_insert_with(|| ThreadState6 {
            cwd: "/".to_string(),
            user_us: 0,
            system_us: 0,
            last_seen_us: 0,
        })
    }

    /// `__semwait_signal` (334) and its nocancel twin (423):
    /// wait on the condition semaphore while releasing the
    /// mutex semaphore. The four outcomes stay distinct, as
    /// in XNU: acquired (positive condition count consumed,
    /// mutex stays held), timeout (`ETIMEDOUT`), signal
    /// (`EINTR`, from `KERN_ABORTED`), and destroyed
    /// semaphore (`EINVAL`, from `KERN_TERMINATED`).
    ///
    /// Mutex bookkeeping: entering the wait signals the
    /// mutex semaphore, and that release is not rolled back
    /// when the wait then times out or a signal aborts it.
    /// The release is already visible to other waiters the
    /// moment the wait is entered; un-releasing on abort
    /// would steal the mutex back from whoever took it, or
    /// double-hold it. Re-acquiring the mutex before
    /// returning to user code is the caller's layer
    /// (libpthread does it for `pthread_cond_wait`), not
    /// this call's. So timeout and abort both record
    /// exactly one mutex release, and neither consumes the
    /// condition count.
    ///
    /// A destroyed semaphore is different: the call is
    /// invalid before any wait is entered, so nothing is
    /// released and nothing consumed. That holds even with
    /// a positive condition count: the object is gone.
    ///
    /// A pending signal aborts only a wait that would
    /// block. With a positive condition count the call
    /// acquires without entering a wait, so there is
    /// nothing to interrupt and no `EINTR`. The signal is
    /// not consumed by the abort: delivery (handler or
    /// `__sigwait_nocancel`) is a separate step, so it
    /// stays pending here.
    fn semwait_signal(
        &mut self,
        cond_sem: i32,
        mutex_sem: i32,
        timeout_us: u64,
    ) -> Result<i64, DarwinError> {
        if self.sem_destroyed(cond_sem) || self.sem_destroyed(mutex_sem) {
            return Err(errno("__semwait_signal", EINVAL));
        }
        let count = self.sem_count(cond_sem);
        if count > 0 {
            self.sem_counts.insert(cond_sem, count - 1);
            return Ok(0);
        }
        // The wait releases the mutex semaphore. Recorded
        // once, before the outcome is decided, and kept on
        // every outcome that entered the wait.
        let held = self.sem_count(mutex_sem);
        self.sem_counts.insert(mutex_sem, held + 1);
        self.sem_released.push(mutex_sem);
        if !self.pending_signals.is_empty() {
            Err(errno("__semwait_signal", EINTR))
        } else if timeout_us > 0 {
            Err(errno("__semwait_signal", ETIMEDOUT))
        } else {
            Err(errno("__semwait_signal", EAGAIN))
        }
    }

    /// `__sigwait_nocancel` (422): consume the first pending
    /// signal in `mask`. Nothing pending is `EAGAIN` in
    /// this non-blocking model.
    fn sigwait(&mut self, mask: u64) -> Result<i64, DarwinError> {
        if let Some(pos) = self
            .pending_signals
            .iter()
            .position(|s| *s >= 1 && *s < 64 && mask & (1u64 << (*s - 1)) != 0)
        {
            let sig = self.pending_signals.remove(pos).unwrap();
            return Ok(sig as i64);
        }
        Err(errno("__sigwait_nocancel", EAGAIN))
    }

    /// `getattrlistat` (476) attribute bytes: a u32 total
    /// length, then name (length-prefixed), size, and mode
    /// for the file at `dirfd`/`path`.
    fn getattrlistat(
        &self,
        fds: &GuestFdTable,
        dirfd: i32,
        path: &str,
    ) -> Result<Vec<u8>, DarwinError> {
        let stat = fds.stat_at(dirfd, path)?;
        let name = path.rsplit('/').next().unwrap_or(path);
        let mut body = Vec::new();
        body.extend_from_slice(&(name.len() as u32).to_le_bytes());
        body.extend_from_slice(name.as_bytes());
        body.extend_from_slice(&stat.size.to_le_bytes());
        body.extend_from_slice(&stat.mode.to_le_bytes());
        let mut out = Vec::new();
        out.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// Dispatch one batch syscall. Returns the call's
    /// integer result; byte-producing calls
    /// (`getattrlistat`, `getentropy`) write into
    /// `args.bytes` through the `out` parameter of
    /// `dispatch_bytes` instead. Here `getentropy` fills
    /// `args.value` bytes into the entropy log count and
    /// returns the byte count; use `Entropy6::fill`
    /// directly for the bytes.
    pub fn dispatch(
        &mut self,
        number: u32,
        args: &ThreadArgs6,
        fds: &mut GuestFdTable,
    ) -> Result<i64, DarwinError> {
        let name = crate::syscalls::syscall_name(number)
            .ok_or(DarwinError::UnsupportedSyscall(number))?;
        self.call_log.push((number, name));
        match number {
            297 => Ok(i64::from(self.psync.rw_longrdlock(args.addr, args.gen, args.tid))),
            298 => Ok(i64::from(self.psync.rw_yieldwrlock(args.addr, args.tid)?)),
            299 => Ok(i64::from(self.psync.rw_downgrade(args.addr, args.tid)?)),
            300 => Ok(i64::from(self.psync.rw_upgrade(args.addr, args.tid))),
            301 => Ok(i64::from(self.psync.mutex_wait(args.addr, args.gen, args.tid))),
            302 => Ok(i64::from(self.psync.mutex_drop(args.addr, args.tid)?)),
            303 => Ok(i64::from(self.psync.cv_broadcast(args.addr))),
            304 => Ok(i64::from(self.psync.cv_signal(args.addr))),
            305 => Ok(i64::from(self.psync.cv_wait(args.addr, args.tid))),
            306 => Ok(i64::from(self.psync.rw_rdlock(args.addr, args.gen, args.tid))),
            307 => Ok(i64::from(self.psync.rw_wrlock(args.addr, args.gen, args.tid))),
            308 | 309 => Ok(i64::from(self.psync.rw_unlock(args.addr, args.tid)?)),
            311 => {
                // settid_with_pid: record the assumed tid.
                self.thread(args.tid);
                Ok(0)
            }
            312 => Ok(self.psync.cv_clear_prepost(args.addr) as i64),
            334 | 423 => self.semwait_signal(args.fd, args.fd2, args.timeout_us),
            348 => {
                // __pthread_chdir: per-thread cwd, validated
                // against the registered directories.
                if fds.dir_names().iter().any(|d| d == &args.path) || args.path == "/" {
                    self.thread(args.tid).cwd = args.path.clone();
                    Ok(0)
                } else {
                    Err(errno("__pthread_chdir", ENOENT))
                }
            }
            349 => {
                // __pthread_fchdir: the fd must name a
                // directory; its path becomes the cwd.
                let stat = fds.fstat(args.fd)?;
                if stat.mode & 0o170000 != 0o040000 {
                    return Err(errno("__pthread_fchdir", EINVAL));
                }
                let cwd = fds
                    .dir_names()
                    .into_iter()
                    .find(|d| fds.stat(d).map(|s| s.mode) == Ok(stat.mode))
                    .unwrap_or_else(|| "/".to_string());
                self.thread(args.tid).cwd = cwd;
                Ok(0)
            }
            367 => {
                self.workq.open()?;
                Ok(0)
            }
            368 => Ok(self
                .workq
                .kernreturn(args.cmd, args.value, args.qos as i32)? as i64),
            373 => self.workq.ledger(args.cmd, args.value, args.value2 as i64),
            374 => {
                let changes: Vec<(Kevent, u32)> =
                    args.changes.iter().map(|ev| (*ev, args.qos)).collect();
                let (events, data_available) = self.kevent.kevent_qos(
                    &changes,
                    args.now_us / 1000,
                    &|fd| fds.is_readable(fd as i32),
                    &|fd| fds.is_writable(fd as i32),
                );
                let _ = data_available;
                Ok(events.len() as i64)
            }
            375 => {
                let changes: Vec<(Kevent, u32)> =
                    args.changes.iter().map(|ev| (*ev, args.qos)).collect();
                let (events, _) = self.kevent.kevent_id(
                    args.value,
                    &changes,
                    args.now_us / 1000,
                    &|fd| fds.is_readable(fd as i32),
                    &|fd| fds.is_writable(fd as i32),
                )?;
                Ok(events.len() as i64)
            }
            422 => self.sigwait(args.mask),
            470 => {
                // fstatat64: fstatat with the 64-bit stat;
                // the size is the observable difference here.
                let stat = fds.stat_at(args.fd, &args.path)?;
                Ok(stat.size as i64)
            }
            476 => {
                let bytes = self.getattrlistat(fds, args.fd, &args.path)?;
                Ok(bytes.len() as i64)
            }
            477 => {
                self.trace_log.push(TraceRecord6 {
                    pid: args.value,
                    uniqueid: args.value2,
                    at_us: args.now_us,
                });
                Ok(0)
            }
            479 => {
                // openbyid_np: resolve (fsid, objid) to a
                // registered path and open it.
                let path = self
                    .inodes
                    .get(&(args.value, args.value2))
                    .cloned()
                    .ok_or_else(|| errno("openbyid_np", ENOENT))?;
                Ok(fds.open(&path, args.cmd)? as i64)
            }
            482 => {
                // thread_selfusage: user+system microseconds
                // accrued since the thread was last seen; a
                // quarter of elapsed time counts as system.
                let thread = self.thread(args.tid);
                let elapsed = args.now_us.saturating_sub(thread.last_seen_us);
                thread.system_us += elapsed / 4;
                thread.user_us += elapsed - elapsed / 4;
                thread.last_seen_us = args.now_us;
                Ok((thread.user_us + thread.system_us) as i64)
            }
            500 => {
                let len = args.value as usize;
                let mut buf = vec![0u8; len];
                self.entropy.fill(&mut buf)?;
                Ok(len as i64)
            }
            515 | 544 => {
                self.ulock.wait(
                    args.flags,
                    args.addr,
                    args.value,
                    args.tid,
                    args.now_us,
                    args.timeout_us,
                )?;
                Ok(0)
            }
            516 => Ok(self.ulock.wake(args.flags, args.addr, args.tid).len() as i64),
            530 => Ok(self.kevent.workloop_ctl(args.value, args.value2)? as i64),
            _ => Err(DarwinError::UnsupportedSyscall(number)),
        }
    }
}

impl From<PsyncResult6> for i64 {
    fn from(result: PsyncResult6) -> Self {
        match result {
            PsyncResult6::Acquired => 0,
            PsyncResult6::Released(woken) => woken.len() as i64,
            PsyncResult6::WouldBlock => 1,
            PsyncResult6::StaleGeneration => 2,
            PsyncResult6::Preposted => 3,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{EVFILT_READ, EVFILT_USER, EV_ADD};
    use crate::syscalls::syscall_name;

    #[test]
    fn table_names_the_threading_batch_and_leaves_nosys_unnamed() {
        for (number, name) in [
            (297, "psynch_rw_longrdlock"),
            (301, "psynch_mutexwait"),
            (305, "psynch_cvwait"),
            (311, "settid_with_pid"),
            (312, "psynch_cvclrprepost"),
            (334, "__semwait_signal"),
            (348, "__pthread_chdir"),
            (367, "workq_open"),
            (373, "ledger"),
            (374, "kevent_qos"),
            (375, "kevent_id"),
            (422, "__sigwait_nocancel"),
            (470, "fstatat64"),
            (476, "getattrlistat"),
            (479, "openbyid_np"),
            (482, "thread_selfusage"),
            (515, "sys_ulock_wait"),
            (530, "kqueue_workloop_ctl"),
            (544, "sys_ulock_wait2"),
        ] {
            assert_eq!(syscall_name(number), Some(name), "syscall {number}");
        }
        for number in [365, 376, 377, 378, 379] {
            assert_eq!(syscall_name(number), None, "syscall {number} is nosys");
        }
    }

    #[test]
    fn mutex_generation_handoff_and_stale_retry() {
        let mut psync = PsyncBatch6::new();
        // Free mutex: tid 1 acquires, generation 0 -> 1.
        assert_eq!(psync.mutex_wait(0x1000, 0, 1), PsyncResult6::Acquired);
        // tid 2 with the current generation queues.
        assert_eq!(psync.mutex_wait(0x1000, 1, 2), PsyncResult6::WouldBlock);
        // tid 3 with a stale generation retries instead.
        assert_eq!(
            psync.mutex_wait(0x1000, 0, 3),
            PsyncResult6::StaleGeneration
        );
        // Drop hands ownership to tid 2.
        assert_eq!(
            psync.mutex_drop(0x1000, 1).unwrap(),
            PsyncResult6::Released(vec![2])
        );
        assert_eq!(psync.mutex_owner(0x1000), Some(2));
        // A non-owner drop is refused.
        assert!(psync.mutex_drop(0x1000, 1).is_err());
        // Final drop frees the mutex.
        assert_eq!(
            psync.mutex_drop(0x1000, 2).unwrap(),
            PsyncResult6::Released(Vec::new())
        );
        assert_eq!(psync.mutex_owner(0x1000), None);
    }

    #[test]
    fn rwlock_upgrade_downgrade_and_yield() {
        let mut psync = PsyncBatch6::new();
        // Two readers hold the lock.
        assert_eq!(psync.rw_rdlock(0x2000, 0, 1), PsyncResult6::Acquired);
        let gen = psync.rw_state(0x2000);
        assert_eq!(gen.0, 1);
        let g = 1; // generation advanced once
        assert_eq!(psync.rw_rdlock(0x2000, g, 2), PsyncResult6::Acquired);
        // Reader 1 cannot upgrade while reader 2 holds.
        assert_eq!(psync.rw_upgrade(0x2000, 1), PsyncResult6::WouldBlock);
        // Reader 2 releases; the upgrade is granted.
        assert_eq!(
            psync.rw_unlock(0x2000, 2).unwrap(),
            PsyncResult6::Released(vec![1])
        );
        assert_eq!(psync.rw_state(0x2000).1, Some(1));
        // A new reader queues behind the writer.
        let g = psync.rwlocks_gen(0x2000);
        assert_eq!(psync.rw_rdlock(0x2000, g, 3), PsyncResult6::WouldBlock);
        // Downgrade grants the queued reader.
        assert_eq!(
            psync.rw_downgrade(0x2000, 1).unwrap(),
            PsyncResult6::Released(vec![3])
        );
        assert_eq!(psync.rw_state(0x2000).0, 2);
        // Both readers release; a writer takes it.
        psync.rw_unlock(0x2000, 1).unwrap();
        psync.rw_unlock(0x2000, 3).unwrap();
        let g = psync.rwlocks_gen(0x2000);
        assert_eq!(psync.rw_wrlock(0x2000, g, 4), PsyncResult6::Acquired);
        let g = psync.rwlocks_gen(0x2000);
        assert_eq!(psync.rw_rdlock(0x2000, g, 5), PsyncResult6::WouldBlock);
        // Yield grants the reader and requeues the writer.
        assert_eq!(
            psync.rw_yieldwrlock(0x2000, 4).unwrap(),
            PsyncResult6::Released(vec![5])
        );
        assert_eq!(psync.rw_state(0x2000).0, 1);
        // Reader release grants the requeued writer.
        assert_eq!(
            psync.rw_unlock(0x2000, 5).unwrap(),
            PsyncResult6::Released(vec![4])
        );
        // Long readers are counted on their own path.
        psync.rw_unlock(0x2000, 4).unwrap();
        let g = psync.rwlocks_gen(0x2000);
        assert_eq!(psync.rw_longrdlock(0x2000, g, 6), PsyncResult6::Acquired);
        assert_eq!(psync.rw_state(0x2000).2, 1);
    }

    #[test]
    fn condvar_prepost_broadcast_and_clear() {
        let mut psync = PsyncBatch6::new();
        // Signal with no waiter preposts.
        assert_eq!(psync.cv_signal(0x3000), PsyncResult6::Released(Vec::new()));
        assert_eq!(psync.cv_state(0x3000), (0, 1));
        // The next wait consumes the prepost.
        assert_eq!(psync.cv_wait(0x3000, 1), PsyncResult6::Preposted);
        // Two waiters queue; broadcast wakes both in order.
        assert_eq!(psync.cv_wait(0x3000, 2), PsyncResult6::WouldBlock);
        assert_eq!(psync.cv_wait(0x3000, 3), PsyncResult6::WouldBlock);
        assert_eq!(
            psync.cv_broadcast(0x3000),
            PsyncResult6::Released(vec![2, 3])
        );
        // Two preposts accumulate; clrprepost clears both.
        psync.cv_signal(0x3000);
        psync.cv_signal(0x3000);
        assert_eq!(psync.cv_state(0x3000).1, 2);
        assert_eq!(psync.cv_clear_prepost(0x3000), 2);
        assert_eq!(psync.cv_wait(0x3000, 4), PsyncResult6::WouldBlock);
    }

    #[test]
    fn ulock_compare_wait_wake_and_timeout() {
        let mut ulock = Ulock6::new();
        ulock.poke(0x4000, 7);
        // Value mismatch: EAGAIN, no waiter queued.
        assert!(ulock
            .wait(UL_COMPARE_AND_WAIT6, 0x4000, 9, 1, 0, 0)
            .is_err());
        assert_eq!(ulock.waiter_count(0x4000), 0);
        // Matching value: two waiters queue, one timed.
        ulock.wait(UL_COMPARE_AND_WAIT6, 0x4000, 7, 1, 0, 0).unwrap();
        ulock
            .wait(UL_COMPARE_AND_WAIT6, 0x4000, 7, 2, 100, 500)
            .unwrap();
        // Wake one: the first waiter.
        assert_eq!(ulock.wake(UL_COMPARE_AND_WAIT6, 0x4000, 0), vec![1]);
        // The timed waiter expires at 600us.
        assert!(ulock.advance(599).is_empty());
        assert_eq!(ulock.advance(600), vec![2]);
        // Wake-thread picks the named waiter.
        ulock.wait(UL_UNFAIR_LOCK6, 0x4000, 7, 3, 0, 0).unwrap();
        ulock.wait(UL_UNFAIR_LOCK6, 0x4000, 7, 4, 0, 0).unwrap();
        assert_eq!(
            ulock.wake(UL_UNFAIR_LOCK6 | ULF_WAKE_THREAD6, 0x4000, 4),
            vec![4]
        );
        assert_eq!(
            ulock.wake(UL_UNFAIR_LOCK6 | ULF_WAKE_ALL6, 0x4000, 0),
            vec![3]
        );
        // Unknown operation kind is EINVAL.
        assert!(ulock.wait(99, 0x4000, 7, 5, 0, 0).is_err());
    }

    #[test]
    fn workq_thread_accounting_and_ledger() {
        let mut workq = Workq6::new();
        // kernreturn before open is EINVAL.
        assert!(workq.kernreturn(WORKQOPS_QUEUE_REQTHREADS6, 4, 0).is_err());
        workq.open().unwrap();
        assert!(workq.open().is_err());
        // Request 20 threads against a target of 8: 8 spawn.
        assert_eq!(
            workq
                .kernreturn(WORKQOPS_QUEUE_REQTHREADS6, 20, 0x19)
                .unwrap(),
            8
        );
        assert_eq!(workq.live_threads(), 8);
        assert_eq!(qos_name6(workq.last_qos()), "user-initiated");
        // Raise the target, request more.
        workq.kernreturn(WORKQOPS_THREAD_SETCONC6, 12, 0).unwrap();
        assert_eq!(
            workq.kernreturn(WORKQOPS_QUEUE_REQTHREADS6, 20, 0).unwrap(),
            4
        );
        // Two returns bring the count down.
        workq.kernreturn(WORKQOPS_THREAD_RETURN6, 0, 0).unwrap();
        workq.kernreturn(WORKQOPS_THREAD_RETURN6, 0, 0).unwrap();
        assert_eq!(workq.live_threads(), 10);
        assert_eq!(workq.spawned_total(), 12);
        // Ledger: credit 100, debit 30, debit 80 refused.
        assert_eq!(workq.ledger(1, 7, 100).unwrap(), 100);
        assert_eq!(workq.ledger(2, 7, 30).unwrap(), 70);
        assert!(workq.ledger(2, 7, 80).is_err());
        assert_eq!(workq.ledger(3, 7, 0).unwrap(), 70);
        assert_eq!(workq.ledger_entries(7), 2);
    }

    #[test]
    fn kevent_qos_orders_by_class_and_workloops_gate_id() {
        let mut kq = KeventQos6::new();
        // Two user events: low QoS registered first.
        let low = Kevent::new(10, EVFILT_USER, EV_ADD);
        let high = Kevent::new(11, EVFILT_USER, EV_ADD);
        let (events, _) = kq.kevent_qos(&[(low, 0x09), (high, 0x21)], 0, &|_| false, &|_| false);
        assert!(events.is_empty());
        // Trigger both through the inner queue path: use
        // EVFILT_READ registrations instead for readiness.
        let r_low = Kevent::new(20, EVFILT_READ, EV_ADD);
        let r_high = Kevent::new(21, EVFILT_READ, EV_ADD);
        let (events, data_available) =
            kq.kevent_qos(&[(r_low, 0x09), (r_high, 0x21)], 0, &|_| true, &|_| false);
        assert_eq!(events.len(), 2);
        // User-interactive (0x21) delivers before background.
        assert_eq!(events[0].event.ident, 21);
        assert_eq!(events[1].event.ident, 20);
        assert_eq!(data_available, 128);
        // kevent_id needs a registered workloop.
        assert!(kq.kevent_id(42, &[], 0, &|_| false, &|_| false).is_err());
        let fd = kq.workloop_ctl(1, 42).unwrap();
        assert_eq!(kq.workloop_ctl(1, 42).unwrap(), fd);
        assert!(kq.kevent_id(42, &[], 0, &|_| false, &|_| false).is_ok());
        kq.workloop_ctl(2, 42).unwrap();
        assert!(kq.kevent_id(42, &[], 0, &|_| false, &|_| false).is_err());
    }

    #[test]
    fn chacha20_matches_rfc8439_vector_and_entropy_limits() {
        // RFC 8439 section 2.3.2 block function vector.
        let key: [u8; 32] = [
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
            0x0e, 0x0f, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b,
            0x1c, 0x1d, 0x1e, 0x1f,
        ];
        let nonce: [u8; 12] = [0, 0, 0, 9, 0, 0, 0, 0x4a, 0, 0, 0, 0];
        let block = chacha20_block6(&key, &nonce, 1);
        assert_eq!(
            &block[..16],
            &[
                0x10, 0xf1, 0xe7, 0xe4, 0xd1, 0x3b, 0x59, 0x15, 0x50, 0x0f, 0xdd, 0x1f, 0xa3,
                0x20, 0x71, 0xc4
            ]
        );
        // Stream continuity: two 40-byte fills equal one
        // 80-byte fill from the same seed.
        let mut a = Entropy6::new(key, nonce);
        let mut b = Entropy6::new(key, nonce);
        let mut first = [0u8; 40];
        let mut second = [0u8; 40];
        a.fill(&mut first).unwrap();
        a.fill(&mut second).unwrap();
        let mut whole = [0u8; 80];
        b.fill(&mut whole).unwrap();
        assert_eq!(&whole[..40], &first);
        assert_eq!(&whole[40..], &second);
        assert_eq!(a.bytes_served(), 80);
        // Over 256 bytes is EIO.
        let mut big = [0u8; 257];
        assert!(a.fill(&mut big).is_err());
        // Reseeding restarts the stream under the new key.
        a.reseed([0x77; 32]);
        assert_eq!(a.reseeds(), 1);
        let mut after = [0u8; 16];
        a.fill(&mut after).unwrap();
        let mut fresh = Entropy6::new([0x77; 32], nonce);
        let mut expect = [0u8; 16];
        fresh.fill(&mut expect).unwrap();
        assert_eq!(after, expect);
    }

    #[test]
    fn dispatch_covers_thread_and_fd_calls() {
        let mut batch = ThreadBatch6::new();
        let mut fds = GuestFdTable::new();
        fds.add_dir("/tmp", &["a.txt"]);
        fds.add_file("/tmp/a.txt", b"hello");
        batch.add_inode(0xaa, 0xbb, "/tmp/a.txt");
        let args = |f: &dyn Fn(&mut ThreadArgs6)| {
            let mut a = ThreadArgs6::default();
            f(&mut a);
            a
        };
        // __pthread_chdir to a registered dir, then a bad one.
        let a = args(&|a| {
            a.tid = 5;
            a.path = "/tmp".to_string();
        });
        assert_eq!(batch.dispatch(348, &a, &mut fds).unwrap(), 0);
        assert_eq!(batch.thread_cwd(5), "/tmp");
        let a = args(&|a| {
            a.tid = 5;
            a.path = "/nope".to_string();
        });
        assert!(batch.dispatch(348, &a, &mut fds).is_err());
        // fstatat64 returns the size.
        let a = args(&|a| {
            a.fd = -100; // AT_FDCWD-style dirfd the table resolves
            a.path = "/tmp/a.txt".to_string();
        });
        assert_eq!(batch.dispatch(470, &a, &mut fds).unwrap(), 5);
        // getattrlistat: 4 (len) + 4 + 5 (name) + 8 + 4 = 25.
        let a = args(&|a| {
            a.fd = -100;
            a.path = "/tmp/a.txt".to_string();
        });
        assert_eq!(batch.dispatch(476, &a, &mut fds).unwrap(), 25);
        // openbyid_np opens the inode's path.
        let a = args(&|a| {
            a.value = 0xaa;
            a.value2 = 0xbb;
        });
        let fd = batch.dispatch(479, &a, &mut fds).unwrap();
        assert!(fd >= 3);
        let a = args(&|a| {
            a.value = 0xaa;
            a.value2 = 0xcc;
        });
        assert!(batch.dispatch(479, &a, &mut fds).is_err());
        // proc_trace_log records.
        let a = args(&|a| {
            a.value = 42;
            a.value2 = 99;
            a.now_us = 1000;
        });
        batch.dispatch(477, &a, &mut fds).unwrap();
        assert_eq!(batch.trace_log.len(), 1);
        assert_eq!(batch.trace_log[0].uniqueid, 99);
        // thread_selfusage accrues elapsed time.
        let a = args(&|a| {
            a.tid = 5;
            a.now_us = 4000;
        });
        assert_eq!(batch.dispatch(482, &a, &mut fds).unwrap(), 4000);
        let a = args(&|a| {
            a.tid = 5;
            a.now_us = 6000;
        });
        assert_eq!(batch.dispatch(482, &a, &mut fds).unwrap(), 6000);
        // getentropy serves bytes and counts them.
        let a = args(&|a| a.value = 32);
        assert_eq!(batch.dispatch(500, &a, &mut fds).unwrap(), 32);
        assert_eq!(batch.entropy.bytes_served(), 32);
    }

    #[test]
    fn dispatch_semwait_and_sigwait() {
        let mut batch = ThreadBatch6::new();
        let mut fds = GuestFdTable::new();
        let args = |f: &dyn Fn(&mut ThreadArgs6)| {
            let mut a = ThreadArgs6::default();
            f(&mut a);
            a
        };
        // Condition count 1: consumed, mutex stays held.
        batch.set_sem_count(10, 1);
        batch.set_sem_count(11, 0);
        let a = args(&|a| {
            a.fd = 10;
            a.fd2 = 11;
        });
        assert_eq!(batch.dispatch(334, &a, &mut fds).unwrap(), 0);
        assert_eq!(batch.sem_count(10), 0);
        assert!(batch.sem_released().is_empty());
        // Count 0 with a timeout: mutex released, ETIMEDOUT.
        let a = args(&|a| {
            a.fd = 10;
            a.fd2 = 11;
            a.timeout_us = 1000;
        });
        assert!(batch.dispatch(423, &a, &mut fds).is_err());
        assert_eq!(batch.sem_released(), &[11]);
        assert_eq!(batch.sem_count(11), 1);
        // sigwait consumes only masked signals, in order.
        batch.post_signal(2);
        batch.post_signal(9);
        let a = args(&|a| a.mask = 1 << 8); // signal 9
        assert_eq!(batch.dispatch(422, &a, &mut fds).unwrap(), 9);
        let a = args(&|a| a.mask = 1 << 8);
        assert!(batch.dispatch(422, &a, &mut fds).is_err());
        let a = args(&|a| a.mask = 1 << 1); // signal 2
        assert_eq!(batch.dispatch(422, &a, &mut fds).unwrap(), 2);
    }

    #[test]
    fn semwait_signal_abort_and_destroy_are_distinct() {
        // Probe (round 47): signal -> EINTR, destroyed ->
        // EINVAL, timeout and wake unchanged, and the mutex
        // release bookkeeping matches XNU on each path.
        let mut batch = ThreadBatch6::new();
        let mut fds = GuestFdTable::new();
        let args = |f: &dyn Fn(&mut ThreadArgs6)| {
            let mut a = ThreadArgs6::default();
            f(&mut a);
            a
        };
        let errno_of = |r: Result<i64, DarwinError>| match r {
            Err(DarwinError::SystemCall { errno, .. }) => errno,
            other => panic!("expected errno error, got {other:?}"),
        };
        let wait = |a: &mut ThreadArgs6| {
            a.fd = 10; // condition semaphore
            a.fd2 = 11; // mutex semaphore
        };

        // Signal pending, condition count 0: EINTR, the
        // condition count is not consumed, and the mutex
        // release recorded on entering the wait stands
        // (exactly one release; abort does not roll it
        // back, re-acquiring is the caller's layer).
        batch.set_sem_count(10, 0);
        batch.set_sem_count(11, 0);
        batch.post_signal(2);
        let a = args(&wait);
        assert_eq!(errno_of(batch.dispatch(334, &a, &mut fds)), EINTR);
        assert_eq!(batch.sem_count(10), 0);
        assert_eq!(batch.sem_released(), &[11]);
        assert_eq!(batch.sem_count(11), 1);
        // The abort did not consume the signal: sigwait
        // still delivers it.
        let a = args(&|a| a.mask = 1 << 1);
        assert_eq!(batch.dispatch(422, &a, &mut fds).unwrap(), 2);

        // Signal outranks timeout: it arrived during the
        // wait, before the deadline.
        batch.post_signal(2);
        let a = args(&|a| {
            wait(a);
            a.timeout_us = 1000;
        });
        assert_eq!(errno_of(batch.dispatch(334, &a, &mut fds)), EINTR);
        let a = args(&|a| a.mask = 1 << 1);
        assert_eq!(batch.dispatch(422, &a, &mut fds).unwrap(), 2);

        // Positive condition count acquires even with a
        // signal pending: no wait was entered, so no EINTR,
        // count consumed, mutex stays held.
        batch.set_sem_count(10, 1);
        batch.post_signal(2);
        let released_before = batch.sem_released().len();
        let a = args(&wait);
        assert_eq!(batch.dispatch(334, &a, &mut fds).unwrap(), 0);
        assert_eq!(batch.sem_count(10), 0);
        assert_eq!(batch.sem_released().len(), released_before);
        let a = args(&|a| a.mask = 1 << 1);
        assert_eq!(batch.dispatch(422, &a, &mut fds).unwrap(), 2);

        // Destroyed condition semaphore: EINVAL, distinct
        // from EINTR, and because no wait was entered the
        // mutex is not released and the count not consumed,
        // even though the count is positive.
        batch.set_sem_count(10, 3);
        batch.destroy_sem(10);
        assert!(batch.sem_destroyed(10));
        let mutex_before = batch.sem_count(11);
        let released_before = batch.sem_released().len();
        let a = args(&wait);
        assert_eq!(errno_of(batch.dispatch(334, &a, &mut fds)), EINVAL);
        assert_eq!(batch.sem_count(10), 3);
        assert_eq!(batch.sem_count(11), mutex_before);
        assert_eq!(batch.sem_released().len(), released_before);

        // Destroyed mutex semaphore is likewise EINVAL
        // before anything moves.
        let mut batch = ThreadBatch6::new();
        batch.set_sem_count(10, 1);
        batch.destroy_sem(11);
        let a = args(&wait);
        assert_eq!(errno_of(batch.dispatch(423, &a, &mut fds)), EINVAL);
        assert_eq!(batch.sem_count(10), 1);
        assert!(batch.sem_released().is_empty());
    }

    #[test]
    fn dispatch_psynch_and_ulock_round_trip() {
        let mut batch = ThreadBatch6::new();
        let mut fds = GuestFdTable::new();
        let args = |f: &dyn Fn(&mut ThreadArgs6)| {
            let mut a = ThreadArgs6::default();
            f(&mut a);
            a
        };
        // mutexwait acquires (0), second caller blocks (1),
        // drop wakes one (1).
        let a = args(&|a| {
            a.addr = 0x5000;
            a.tid = 1;
        });
        assert_eq!(batch.dispatch(301, &a, &mut fds).unwrap(), 0);
        let a = args(&|a| {
            a.addr = 0x5000;
            a.gen = 1;
            a.tid = 2;
        });
        assert_eq!(batch.dispatch(301, &a, &mut fds).unwrap(), 1);
        let a = args(&|a| {
            a.addr = 0x5000;
            a.tid = 1;
        });
        assert_eq!(batch.dispatch(302, &a, &mut fds).unwrap(), 1);
        // ulock: poke the word, wait, wake.
        batch.ulock.poke(0x6000, 3);
        let a = args(&|a| {
            a.flags = UL_COMPARE_AND_WAIT6;
            a.addr = 0x6000;
            a.value = 3;
            a.tid = 7;
        });
        assert_eq!(batch.dispatch(515, &a, &mut fds).unwrap(), 0);
        let a = args(&|a| {
            a.flags = UL_COMPARE_AND_WAIT6;
            a.addr = 0x6000;
        });
        assert_eq!(batch.dispatch(516, &a, &mut fds).unwrap(), 1);
        // workq through dispatch.
        let a = args(&|_| {});
        assert_eq!(batch.dispatch(367, &a, &mut fds).unwrap(), 0);
        let a = args(&|a| {
            a.cmd = WORKQOPS_QUEUE_REQTHREADS6;
            a.value = 3;
            a.qos = 0x15;
        });
        assert_eq!(batch.dispatch(368, &a, &mut fds).unwrap(), 3);
        // Unsupported number is a typed error.
        let a = args(&|_| {});
        assert!(batch.dispatch(365, &a, &mut fds).is_err());
    }
}
