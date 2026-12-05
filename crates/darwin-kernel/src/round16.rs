//! Round 16: Mach exception ports, VM wiring, thread abort
//! policies, and network interface configuration.
//!
//! The models here follow the shapes real guest code depends on:
//! exception delivery walks thread, task, then host ports and a
//! dead port falls through to the next scope; wiring is counted
//! per page and per task so a task cannot pin more memory than
//! its quota; a forced abort of a running or uninterruptible
//! thread stays pending until the thread reaches a checkpoint,
//! while a safe abort only lands at a safe point; route
//! selection is longest-prefix with a metric tie-break over
//! interfaces that are administratively up.

use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Darwin16Error {
    InvalidMask { mask: u32 },
    InvalidScope,
    UnknownDelivery { id: u64 },
    AlreadyCompleted { id: u64 },
    StateNotIncluded { id: u64 },
    StateVersionMismatch { expected: u64, got: u64 },
    InvalidPageSize { page_size: u64 },
    InvalidRange,
    LimitBelowCurrent { current: usize, limit: usize },
    WiredQuotaExceeded { task: u64 },
    GlobalWiredQuotaExceeded,
    NotWired { page: u64 },
    UnknownThread { id: u64 },
    DuplicateThread { id: u64 },
    AlreadyAborted { id: u64 },
    ThreadTerminated { id: u64 },
    StaleGeneration { expected: u64, got: u64 },
    NotWaiting { id: u64 },
    DuplicateInterface { name: String },
    UnknownInterface { name: String },
    InvalidMtu { mtu: u32 },
    InvalidMac,
    InvalidPrefix { prefix_len: u8 },
    InvalidLifetime,
    DuplicateAddress,
    UnknownAddress,
    InvalidNetwork,
    GatewayUnreachable,
    InterfaceDown { name: String },
}

impl std::fmt::Display for Darwin16Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Darwin16Error {}

/// Mach exception kinds, one bit each in a registration mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionKind16 {
    BadAccess,
    BadInstruction,
    Arithmetic,
    Emulation,
    Software,
    Breakpoint,
    Syscall,
    MachSyscall,
    RpcAlert,
    Crash,
    Resource,
    Guard,
    CorpseNotify,
}

impl ExceptionKind16 {
    pub fn bit16(self) -> u32 {
        match self {
            Self::BadAccess => 1 << 0,
            Self::BadInstruction => 1 << 1,
            Self::Arithmetic => 1 << 2,
            Self::Emulation => 1 << 3,
            Self::Software => 1 << 4,
            Self::Breakpoint => 1 << 5,
            Self::Syscall => 1 << 6,
            Self::MachSyscall => 1 << 7,
            Self::RpcAlert => 1 << 8,
            Self::Crash => 1 << 9,
            Self::Resource => 1 << 10,
            Self::Guard => 1 << 11,
            Self::CorpseNotify => 1 << 12,
        }
    }

    pub fn all_mask16() -> u32 {
        (1 << 13) - 1
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionScope16 {
    Thread,
    Task,
    Host,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionBehavior16 {
    /// EXCEPTION_DEFAULT: codes only, no thread state.
    Default,
    /// EXCEPTION_STATE: thread state travels with the message.
    State,
    /// EXCEPTION_STATE_IDENTITY: state plus thread/task identity.
    StateIdentity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExceptionRegistration16 {
    pub scope: ExceptionScope16,
    pub thread: Option<u64>,
    pub task: Option<u64>,
    pub mask: u32,
    pub behavior: ExceptionBehavior16,
    pub flavor: u32,
    pub port: u64,
    pub dead: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExceptionDelivery16 {
    pub id: u64,
    pub thread: u64,
    pub task: u64,
    pub kind: ExceptionKind16,
    pub code: i64,
    pub subcode: i64,
    pub scope: ExceptionScope16,
    pub port: u64,
    pub behavior: ExceptionBehavior16,
    pub flavor: u32,
    pub includes_state: bool,
    pub state_version: u64,
    pub pending: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionAction16 {
    Resume,
    ResumeWithState { state_version: u64 },
    TerminateThread,
    TerminateTask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionOutcome16 {
    Resumed { state_version: u64 },
    TerminatedThread,
    TerminatedTask,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ExceptionStats16 {
    pub delivered_thread: usize,
    pub delivered_task: usize,
    pub delivered_host: usize,
    pub unhandled: usize,
    pub dead_skipped: usize,
    pub resumed: usize,
    pub terminated_threads: usize,
    pub terminated_tasks: usize,
    pub pending: usize,
}

#[derive(Debug, Default)]
pub struct ExceptionPorts16 {
    registrations: Vec<ExceptionRegistration16>,
    deliveries: Vec<ExceptionDelivery16>,
    thread_state_versions: HashMap<u64, u64>,
    next_delivery: u64,
    stats: ExceptionStats16,
}

impl ExceptionPorts16 {
    pub fn new16() -> Self {
        Self::default()
    }

    pub fn register16(
        &mut self,
        scope: ExceptionScope16,
        thread: Option<u64>,
        task: Option<u64>,
        mask: u32,
        behavior: ExceptionBehavior16,
        flavor: u32,
        port: u64,
    ) -> Result<usize, Darwin16Error> {
        if mask == 0 || mask & !ExceptionKind16::all_mask16() != 0 {
            return Err(Darwin16Error::InvalidMask { mask });
        }
        let scope_ok = match scope {
            ExceptionScope16::Thread => thread.is_some() && task.is_some(),
            ExceptionScope16::Task => thread.is_none() && task.is_some(),
            ExceptionScope16::Host => thread.is_none() && task.is_none(),
        };
        if !scope_ok {
            return Err(Darwin16Error::InvalidScope);
        }
        let registration = ExceptionRegistration16 {
            scope,
            thread,
            task,
            mask,
            behavior,
            flavor,
            port,
            dead: false,
        };
        if let Some(slot) = self
            .registrations
            .iter_mut()
            .find(|r| r.scope == scope && r.thread == thread && r.task == task)
        {
            *slot = registration;
            return Ok(self.registrations.len());
        }
        self.registrations.push(registration);
        Ok(self.registrations.len())
    }

    pub fn mark_port_dead16(&mut self, port: u64) -> usize {
        let mut marked = 0;
        for registration in &mut self.registrations {
            if registration.port == port && !registration.dead {
                registration.dead = true;
                marked += 1;
            }
        }
        marked
    }

    pub fn registration_count16(&self) -> usize {
        self.registrations.len()
    }

    fn find_registration(
        &mut self,
        scope: ExceptionScope16,
        thread: u64,
        task: u64,
        kind: ExceptionKind16,
    ) -> Option<ExceptionRegistration16> {
        let index = self.registrations.iter().position(|r| {
            r.scope == scope
                && r.mask & kind.bit16() != 0
                && match scope {
                    ExceptionScope16::Thread => r.thread == Some(thread) && r.task == Some(task),
                    ExceptionScope16::Task => r.task == Some(task),
                    ExceptionScope16::Host => true,
                }
        })?;
        if self.registrations[index].dead {
            self.registrations.remove(index);
            self.stats.dead_skipped += 1;
            return None;
        }
        Some(self.registrations[index].clone())
    }

    pub fn raise16(
        &mut self,
        thread: u64,
        task: u64,
        kind: ExceptionKind16,
        code: i64,
        subcode: i64,
        state_version: u64,
    ) -> Option<ExceptionDelivery16> {
        let current = *self
            .thread_state_versions
            .entry(thread)
            .or_insert(state_version);
        let found = self
            .find_registration(ExceptionScope16::Thread, thread, task, kind)
            .map(|r| (ExceptionScope16::Thread, r))
            .or_else(|| {
                self.find_registration(ExceptionScope16::Task, thread, task, kind)
                    .map(|r| (ExceptionScope16::Task, r))
            })
            .or_else(|| {
                self.find_registration(ExceptionScope16::Host, thread, task, kind)
                    .map(|r| (ExceptionScope16::Host, r))
            });
        let Some((scope, registration)) = found else {
            self.stats.unhandled += 1;
            return None;
        };
        self.next_delivery += 1;
        let delivery = ExceptionDelivery16 {
            id: self.next_delivery,
            thread,
            task,
            kind,
            code,
            subcode,
            scope,
            port: registration.port,
            behavior: registration.behavior,
            flavor: registration.flavor,
            includes_state: registration.behavior != ExceptionBehavior16::Default,
            state_version: current,
            pending: true,
        };
        match scope {
            ExceptionScope16::Thread => self.stats.delivered_thread += 1,
            ExceptionScope16::Task => self.stats.delivered_task += 1,
            ExceptionScope16::Host => self.stats.delivered_host += 1,
        }
        self.deliveries.push(delivery.clone());
        Some(delivery)
    }

    pub fn complete16(
        &mut self,
        id: u64,
        action: ExceptionAction16,
    ) -> Result<ExceptionOutcome16, Darwin16Error> {
        let index = self
            .deliveries
            .iter()
            .position(|d| d.id == id)
            .ok_or(Darwin16Error::UnknownDelivery { id })?;
        if !self.deliveries[index].pending {
            return Err(Darwin16Error::AlreadyCompleted { id });
        }
        let delivery = self.deliveries[index].clone();
        match action {
            ExceptionAction16::Resume => {
                self.deliveries[index].pending = false;
                self.stats.resumed += 1;
                Ok(ExceptionOutcome16::Resumed {
                    state_version: delivery.state_version,
                })
            }
            ExceptionAction16::ResumeWithState { state_version } => {
                if !delivery.includes_state {
                    return Err(Darwin16Error::StateNotIncluded { id });
                }
                if state_version != delivery.state_version {
                    return Err(Darwin16Error::StateVersionMismatch {
                        expected: delivery.state_version,
                        got: state_version,
                    });
                }
                let next = delivery.state_version + 1;
                self.thread_state_versions.insert(delivery.thread, next);
                self.deliveries[index].pending = false;
                self.stats.resumed += 1;
                Ok(ExceptionOutcome16::Resumed {
                    state_version: next,
                })
            }
            ExceptionAction16::TerminateThread => {
                for other in &mut self.deliveries {
                    if other.thread == delivery.thread {
                        other.pending = false;
                    }
                }
                self.stats.terminated_threads += 1;
                Ok(ExceptionOutcome16::TerminatedThread)
            }
            ExceptionAction16::TerminateTask => {
                for other in &mut self.deliveries {
                    if other.task == delivery.task {
                        other.pending = false;
                    }
                }
                self.stats.terminated_tasks += 1;
                Ok(ExceptionOutcome16::TerminatedTask)
            }
        }
    }

    pub fn pending16(&self) -> Vec<ExceptionDelivery16> {
        self.deliveries
            .iter()
            .filter(|d| d.pending)
            .cloned()
            .collect()
    }

    pub fn stats16(&self) -> ExceptionStats16 {
        let mut stats = self.stats;
        stats.pending = self.deliveries.iter().filter(|d| d.pending).count();
        stats
    }
}

#[derive(Debug, Default, Clone)]
struct PageWire16 {
    task_counts: HashMap<u64, u32>,
}

impl PageWire16 {
    fn total(&self) -> u32 {
        self.task_counts.values().sum()
    }
}

#[derive(Debug)]
pub struct WiredMemory16 {
    page_size: u64,
    global_limit: usize,
    task_limits: HashMap<u64, usize>,
    pages: HashMap<u64, PageWire16>,
}

impl WiredMemory16 {
    pub fn new16(page_size: u64, global_limit: usize) -> Result<Self, Darwin16Error> {
        if page_size < 4096 || !page_size.is_power_of_two() {
            return Err(Darwin16Error::InvalidPageSize { page_size });
        }
        Ok(Self {
            page_size,
            global_limit,
            task_limits: HashMap::new(),
            pages: HashMap::new(),
        })
    }

    fn page_range(&self, addr: u64, len: u64) -> Result<Vec<u64>, Darwin16Error> {
        if len == 0 || addr % self.page_size != 0 || len % self.page_size != 0 {
            return Err(Darwin16Error::InvalidRange);
        }
        let count = len / self.page_size;
        let mut pages = Vec::with_capacity(count as usize);
        for i in 0..count {
            let page = addr
                .checked_add(i.checked_mul(self.page_size).ok_or(Darwin16Error::InvalidRange)?)
                .ok_or(Darwin16Error::InvalidRange)?;
            pages.push(page);
        }
        Ok(pages)
    }

    pub fn wired_count16(&self, task: u64) -> usize {
        self.pages
            .values()
            .filter(|p| p.task_counts.get(&task).copied().unwrap_or(0) > 0)
            .count()
    }

    pub fn global_wired16(&self) -> usize {
        self.pages.values().filter(|p| p.total() > 0).count()
    }

    pub fn wire_depth16(&self, task: u64, page: u64) -> u32 {
        self.pages
            .get(&page)
            .and_then(|p| p.task_counts.get(&task).copied())
            .unwrap_or(0)
    }

    pub fn set_task_limit16(&mut self, task: u64, limit: usize) -> Result<(), Darwin16Error> {
        let current = self.wired_count16(task);
        if limit < current {
            return Err(Darwin16Error::LimitBelowCurrent { current, limit });
        }
        self.task_limits.insert(task, limit);
        Ok(())
    }

    pub fn wire16(&mut self, task: u64, addr: u64, len: u64) -> Result<usize, Darwin16Error> {
        let pages = self.page_range(addr, len)?;
        let new_for_task = pages
            .iter()
            .filter(|p| self.wire_depth16(task, **p) == 0)
            .count();
        let task_limit = self.task_limits.get(&task).copied().unwrap_or(self.global_limit);
        if self.wired_count16(task) + new_for_task > task_limit {
            return Err(Darwin16Error::WiredQuotaExceeded { task });
        }
        let new_global = pages
            .iter()
            .filter(|p| self.pages.get(*p).map(|w| w.total()).unwrap_or(0) == 0)
            .count();
        if self.global_wired16() + new_global > self.global_limit {
            return Err(Darwin16Error::GlobalWiredQuotaExceeded);
        }
        for page in &pages {
            *self
                .pages
                .entry(*page)
                .or_default()
                .task_counts
                .entry(task)
                .or_insert(0) += 1;
        }
        Ok(self.wired_count16(task))
    }

    pub fn unwire16(&mut self, task: u64, addr: u64, len: u64) -> Result<usize, Darwin16Error> {
        let pages = self.page_range(addr, len)?;
        for page in &pages {
            if self.wire_depth16(task, *page) == 0 {
                return Err(Darwin16Error::NotWired { page: *page });
            }
        }
        for page in &pages {
            let wire = self.pages.get_mut(page).expect("checked above");
            let count = wire.task_counts.get_mut(&task).expect("checked above");
            *count -= 1;
            if *count == 0 {
                wire.task_counts.remove(&task);
            }
        }
        self.pages.retain(|_, wire| wire.total() > 0);
        Ok(self.wired_count16(task))
    }

    pub fn page_out_candidates16(&self, pages: &[u64]) -> Vec<u64> {
        let mut out: Vec<u64> = Vec::new();
        for page in pages {
            let wired = self.pages.get(page).map(|w| w.total()).unwrap_or(0) > 0;
            if !wired && !out.contains(page) {
                out.push(*page);
            }
        }
        out
    }

    pub fn release_task16(&mut self, task: u64) -> usize {
        let released = self.wired_count16(task);
        for wire in self.pages.values_mut() {
            wire.task_counts.remove(&task);
        }
        self.pages.retain(|_, wire| wire.total() > 0);
        released
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadState16 {
    Running,
    WaitingInterruptible,
    WaitingUninterruptible,
    Suspended,
    AbortPending,
    Aborted,
    Terminated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbortOutcome16 {
    AbortedNow,
    Pending,
    Refused,
}

#[derive(Debug, Clone)]
struct ThreadAbortRecord16 {
    state: ThreadState16,
    suspended_from: Option<ThreadState16>,
    suspend_count: u32,
    abort_reason: Option<String>,
    generation: u64,
}

#[derive(Debug, Default)]
pub struct ThreadAbort16 {
    threads: HashMap<u64, ThreadAbortRecord16>,
}

impl ThreadAbort16 {
    pub fn new16() -> Self {
        Self::default()
    }

    pub fn spawn16(&mut self, id: u64, state: ThreadState16) -> Result<(), Darwin16Error> {
        if self.threads.contains_key(&id) {
            return Err(Darwin16Error::DuplicateThread { id });
        }
        let (state, suspended_from, suspend_count) = match state {
            ThreadState16::Suspended => (state, Some(ThreadState16::Running), 1),
            ThreadState16::Running
            | ThreadState16::WaitingInterruptible
            | ThreadState16::WaitingUninterruptible => (state, None, 0),
            _ => return Err(Darwin16Error::InvalidScope),
        };
        self.threads.insert(
            id,
            ThreadAbortRecord16 {
                state,
                suspended_from,
                suspend_count,
                abort_reason: None,
                generation: 0,
            },
        );
        Ok(())
    }

    fn record(&mut self, id: u64) -> Result<&mut ThreadAbortRecord16, Darwin16Error> {
        self.threads
            .get_mut(&id)
            .ok_or(Darwin16Error::UnknownThread { id })
    }

    pub fn state16(&self, id: u64) -> Option<ThreadState16> {
        self.threads.get(&id).map(|r| r.state)
    }

    pub fn abort_reason16(&self, id: u64) -> Option<&str> {
        self.threads
            .get(&id)
            .and_then(|r| r.abort_reason.as_deref())
    }

    pub fn generation16(&self, id: u64) -> Option<u64> {
        self.threads.get(&id).map(|r| r.generation)
    }

    pub fn abort16(
        &mut self,
        id: u64,
        reason: &str,
        force: bool,
    ) -> Result<AbortOutcome16, Darwin16Error> {
        let record = self.record(id)?;
        match record.state {
            ThreadState16::Aborted => return Err(Darwin16Error::AlreadyAborted { id }),
            ThreadState16::Terminated => return Err(Darwin16Error::ThreadTerminated { id }),
            _ => {}
        }
        record.generation += 1;
        record.abort_reason = Some(reason.to_string());
        let outcome = match record.state {
            ThreadState16::WaitingInterruptible => {
                record.state = ThreadState16::Aborted;
                AbortOutcome16::AbortedNow
            }
            ThreadState16::Suspended => {
                record.state = ThreadState16::AbortPending;
                AbortOutcome16::Pending
            }
            ThreadState16::Running | ThreadState16::WaitingUninterruptible => {
                if force {
                    record.state = ThreadState16::AbortPending;
                    AbortOutcome16::Pending
                } else {
                    AbortOutcome16::Refused
                }
            }
            ThreadState16::AbortPending => AbortOutcome16::Pending,
            ThreadState16::Aborted | ThreadState16::Terminated => unreachable!(),
        };
        Ok(outcome)
    }

    pub fn abort_guarded16(
        &mut self,
        id: u64,
        reason: &str,
        force: bool,
        expected_generation: u64,
    ) -> Result<AbortOutcome16, Darwin16Error> {
        let got = self.generation16(id).ok_or(Darwin16Error::UnknownThread { id })?;
        if got != expected_generation {
            return Err(Darwin16Error::StaleGeneration {
                expected: expected_generation,
                got,
            });
        }
        self.abort16(id, reason, force)
    }

    pub fn checkpoint16(&mut self, id: u64) -> Result<ThreadState16, Darwin16Error> {
        let record = self.record(id)?;
        if record.state == ThreadState16::AbortPending {
            record.state = ThreadState16::Aborted;
        }
        Ok(record.state)
    }

    pub fn begin_wait16(
        &mut self,
        id: u64,
        interruptible: bool,
    ) -> Result<ThreadState16, Darwin16Error> {
        let record = self.record(id)?;
        match record.state {
            ThreadState16::Running => {
                record.state = if interruptible {
                    ThreadState16::WaitingInterruptible
                } else {
                    ThreadState16::WaitingUninterruptible
                };
                Ok(record.state)
            }
            ThreadState16::AbortPending => {
                record.state = ThreadState16::Aborted;
                Ok(record.state)
            }
            ThreadState16::Aborted => Err(Darwin16Error::AlreadyAborted { id }),
            ThreadState16::Terminated => Err(Darwin16Error::ThreadTerminated { id }),
            _ => Ok(record.state),
        }
    }

    pub fn finish_wait16(&mut self, id: u64) -> Result<ThreadState16, Darwin16Error> {
        let record = self.record(id)?;
        match record.state {
            ThreadState16::WaitingInterruptible | ThreadState16::WaitingUninterruptible => {
                record.state = ThreadState16::Running;
                Ok(record.state)
            }
            ThreadState16::AbortPending => {
                record.state = ThreadState16::Aborted;
                Ok(record.state)
            }
            _ => Err(Darwin16Error::NotWaiting { id }),
        }
    }

    pub fn suspend16(&mut self, id: u64) -> Result<ThreadState16, Darwin16Error> {
        let record = self.record(id)?;
        match record.state {
            ThreadState16::Aborted => Err(Darwin16Error::AlreadyAborted { id }),
            ThreadState16::Terminated => Err(Darwin16Error::ThreadTerminated { id }),
            ThreadState16::AbortPending => {
                record.suspend_count += 1;
                Ok(record.state)
            }
            ThreadState16::Suspended => {
                record.suspend_count += 1;
                Ok(record.state)
            }
            state => {
                record.suspended_from = Some(state);
                record.suspend_count += 1;
                record.state = ThreadState16::Suspended;
                Ok(record.state)
            }
        }
    }

    pub fn resume16(&mut self, id: u64) -> Result<ThreadState16, Darwin16Error> {
        let record = self.record(id)?;
        if record.suspend_count > 0 {
            record.suspend_count -= 1;
        }
        if record.suspend_count == 0 {
            match record.state {
                ThreadState16::AbortPending => record.state = ThreadState16::Aborted,
                ThreadState16::Suspended => {
                    record.state = record.suspended_from.take().unwrap_or(ThreadState16::Running)
                }
                _ => {}
            }
        }
        Ok(record.state)
    }

    pub fn terminate16(&mut self, id: u64) -> Result<(), Darwin16Error> {
        let record = self.record(id)?;
        record.state = ThreadState16::Terminated;
        record.generation += 1;
        Ok(())
    }

    pub fn count_in_state16(&self, state: ThreadState16) -> usize {
        self.threads.values().filter(|r| r.state == state).count()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterfaceKind16 {
    Ethernet,
    Wifi,
    Loopback,
    Cellular,
    Vpn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpFamily16 {
    V4,
    V6,
}

impl IpFamily16 {
    fn max_prefix(self) -> u8 {
        match self {
            Self::V4 => 32,
            Self::V6 => 128,
        }
    }

    fn bits(self) -> u32 {
        match self {
            Self::V4 => 32,
            Self::V6 => 128,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpAddress16 {
    pub family: IpFamily16,
    pub value: u128,
    pub prefix_len: u8,
    pub preferred_lifetime_secs: u64,
    pub valid_lifetime_secs: u64,
    pub age_secs: u64,
}

impl IpAddress16 {
    fn contains(&self, value: u128) -> bool {
        prefix_contains16(self.family, self.value, self.prefix_len, value)
    }

    fn deprecated(&self) -> bool {
        self.preferred_lifetime_secs > 0 && self.age_secs >= self.preferred_lifetime_secs
    }

    fn expired(&self) -> bool {
        self.valid_lifetime_secs > 0 && self.age_secs >= self.valid_lifetime_secs
    }
}

fn prefix_mask16(family: IpFamily16, prefix_len: u8) -> u128 {
    let bits = family.bits();
    if prefix_len == 0 {
        return 0;
    }
    let full: u128 = if bits == 128 { u128::MAX } else { (1u128 << bits) - 1 };
    full & (u128::MAX << (bits - prefix_len as u32))
}

fn prefix_contains16(family: IpFamily16, network: u128, prefix_len: u8, value: u128) -> bool {
    let mask = prefix_mask16(family, prefix_len);
    network & mask == value & mask
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route16 {
    pub family: IpFamily16,
    pub network: u128,
    pub prefix_len: u8,
    pub gateway: Option<u128>,
    pub metric: u32,
    pub interface: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteChoice16 {
    pub interface: String,
    pub gateway: Option<u128>,
    pub source: u128,
    pub prefix_len: u8,
    pub metric: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface16 {
    pub name: String,
    pub kind: InterfaceKind16,
    pub mtu: u32,
    pub mac: [u8; 6],
    pub admin_up: bool,
    pub addresses: Vec<IpAddress16>,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub rx_errors: u64,
    pub tx_errors: u64,
}

#[derive(Debug, Default)]
pub struct NetworkInterfaces16 {
    interfaces: Vec<Interface16>,
    routes: Vec<Route16>,
}

impl NetworkInterfaces16 {
    pub fn new16() -> Self {
        Self::default()
    }

    fn check_mtu(mtu: u32) -> Result<(), Darwin16Error> {
        if !(576..=65536).contains(&mtu) {
            return Err(Darwin16Error::InvalidMtu { mtu });
        }
        Ok(())
    }

    pub fn add_interface16(
        &mut self,
        name: &str,
        kind: InterfaceKind16,
        mtu: u32,
        mac: [u8; 6],
    ) -> Result<(), Darwin16Error> {
        if self.interfaces.iter().any(|i| i.name == name) {
            return Err(Darwin16Error::DuplicateInterface {
                name: name.to_string(),
            });
        }
        Self::check_mtu(mtu)?;
        if kind != InterfaceKind16::Loopback && (mac == [0; 6] || mac == [0xff; 6]) {
            return Err(Darwin16Error::InvalidMac);
        }
        self.interfaces.push(Interface16 {
            name: name.to_string(),
            kind,
            mtu,
            mac,
            admin_up: false,
            addresses: Vec::new(),
            rx_bytes: 0,
            tx_bytes: 0,
            rx_errors: 0,
            tx_errors: 0,
        });
        Ok(())
    }

    fn interface_mut(&mut self, name: &str) -> Result<&mut Interface16, Darwin16Error> {
        self.interfaces
            .iter_mut()
            .find(|i| i.name == name)
            .ok_or_else(|| Darwin16Error::UnknownInterface {
                name: name.to_string(),
            })
    }

    pub fn interface16(&self, name: &str) -> Option<&Interface16> {
        self.interfaces.iter().find(|i| i.name == name)
    }

    pub fn set_admin_up16(&mut self, name: &str, up: bool) -> Result<(), Darwin16Error> {
        self.interface_mut(name)?.admin_up = up;
        Ok(())
    }

    pub fn set_mtu16(&mut self, name: &str, mtu: u32) -> Result<(), Darwin16Error> {
        Self::check_mtu(mtu)?;
        self.interface_mut(name)?.mtu = mtu;
        Ok(())
    }

    pub fn add_address16(
        &mut self,
        name: &str,
        family: IpFamily16,
        value: u128,
        prefix_len: u8,
        preferred_lifetime_secs: u64,
        valid_lifetime_secs: u64,
    ) -> Result<(), Darwin16Error> {
        if prefix_len > family.max_prefix() {
            return Err(Darwin16Error::InvalidPrefix { prefix_len });
        }
        if family == IpFamily16::V4 && value > u32::MAX as u128 {
            return Err(Darwin16Error::InvalidPrefix { prefix_len });
        }
        if preferred_lifetime_secs > 0
            && valid_lifetime_secs > 0
            && preferred_lifetime_secs > valid_lifetime_secs
        {
            return Err(Darwin16Error::InvalidLifetime);
        }
        let interface = self.interface_mut(name)?;
        if interface
            .addresses
            .iter()
            .any(|a| a.family == family && a.value == value)
        {
            return Err(Darwin16Error::DuplicateAddress);
        }
        interface.addresses.push(IpAddress16 {
            family,
            value,
            prefix_len,
            preferred_lifetime_secs,
            valid_lifetime_secs,
            age_secs: 0,
        });
        Ok(())
    }

    pub fn remove_address16(
        &mut self,
        name: &str,
        family: IpFamily16,
        value: u128,
    ) -> Result<(), Darwin16Error> {
        let interface = self.interface_mut(name)?;
        let index = interface
            .addresses
            .iter()
            .position(|a| a.family == family && a.value == value)
            .ok_or(Darwin16Error::UnknownAddress)?;
        interface.addresses.remove(index);
        Ok(())
    }

    pub fn add_route16(
        &mut self,
        family: IpFamily16,
        network: u128,
        prefix_len: u8,
        gateway: Option<u128>,
        metric: u32,
        interface: &str,
    ) -> Result<(), Darwin16Error> {
        if prefix_len > family.max_prefix() {
            return Err(Darwin16Error::InvalidPrefix { prefix_len });
        }
        if network & !prefix_mask16(family, prefix_len) != 0 {
            return Err(Darwin16Error::InvalidNetwork);
        }
        let iface = self
            .interface16(interface)
            .ok_or_else(|| Darwin16Error::UnknownInterface {
                name: interface.to_string(),
            })?;
        if let Some(gateway) = gateway {
            let reachable = iface
                .addresses
                .iter()
                .any(|a| a.family == family && a.contains(gateway));
            if !reachable {
                return Err(Darwin16Error::GatewayUnreachable);
            }
        }
        self.routes.push(Route16 {
            family,
            network,
            prefix_len,
            gateway,
            metric,
            interface: interface.to_string(),
        });
        Ok(())
    }

    pub fn route_count16(&self) -> usize {
        self.routes.len()
    }

    fn source_for(&self, route: &Route16) -> Option<u128> {
        let iface = self.interface16(&route.interface)?;
        let mut fallback = None;
        for address in &iface.addresses {
            if address.family != route.family || address.expired() {
                continue;
            }
            let usable = match route.gateway {
                Some(gateway) => address.contains(gateway),
                None => true,
            };
            if !usable {
                continue;
            }
            if !address.deprecated() {
                return Some(address.value);
            }
            fallback.get_or_insert(address.value);
        }
        fallback
    }

    pub fn select_route16(&self, family: IpFamily16, dest: u128) -> Option<RouteChoice16> {
        let mut best: Option<(usize, &Route16, u128)> = None;
        for (index, route) in self.routes.iter().enumerate() {
            if route.family != family
                || !prefix_contains16(family, route.network, route.prefix_len, dest)
            {
                continue;
            }
            let Some(iface) = self.interface16(&route.interface) else {
                continue;
            };
            if !iface.admin_up {
                continue;
            }
            let Some(source) = self.source_for(route) else {
                continue;
            };
            let better = match best {
                None => true,
                Some((_, current, _)) => {
                    route.prefix_len > current.prefix_len
                        || (route.prefix_len == current.prefix_len && route.metric < current.metric)
                }
            };
            if better {
                best = Some((index, route, source));
            }
        }
        best.map(|(_, route, source)| RouteChoice16 {
            interface: route.interface.clone(),
            gateway: route.gateway,
            source,
            prefix_len: route.prefix_len,
            metric: route.metric,
        })
    }

    pub fn record_traffic16(
        &mut self,
        name: &str,
        rx_bytes: u64,
        tx_bytes: u64,
        rx_errors: u64,
        tx_errors: u64,
    ) -> Result<(), Darwin16Error> {
        let interface = self.interface_mut(name)?;
        if !interface.admin_up {
            return Err(Darwin16Error::InterfaceDown {
                name: name.to_string(),
            });
        }
        interface.rx_bytes += rx_bytes;
        interface.tx_bytes += tx_bytes;
        interface.rx_errors += rx_errors;
        interface.tx_errors += tx_errors;
        Ok(())
    }

    pub fn tick16(&mut self, secs: u64) -> usize {
        let mut removed = 0;
        for interface in &mut self.interfaces {
            for address in &mut interface.addresses {
                address.age_secs += secs;
            }
            let before = interface.addresses.len();
            interface.addresses.retain(|a| !a.expired());
            removed += before - interface.addresses.len();
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v4(a: u8, b: u8, c: u8, d: u8) -> u128 {
        ((a as u128) << 24) | ((b as u128) << 16) | ((c as u128) << 8) | d as u128
    }

    #[test]
    fn exception_delivery_prefers_thread_then_task_then_host() {
        let mut ports = ExceptionPorts16::new16();
        let all = ExceptionKind16::all_mask16();
        ports
            .register16(ExceptionScope16::Host, None, None, all, ExceptionBehavior16::Default, 0, 30)
            .unwrap();
        ports
            .register16(ExceptionScope16::Task, None, Some(7), all, ExceptionBehavior16::State, 1, 20)
            .unwrap();
        ports
            .register16(ExceptionScope16::Thread, Some(3), Some(7), all, ExceptionBehavior16::StateIdentity, 2, 10)
            .unwrap();
        let d = ports.raise16(3, 7, ExceptionKind16::BadAccess, 1, 0x1000, 5).unwrap();
        assert_eq!((d.scope, d.port, d.includes_state), (ExceptionScope16::Thread, 10, true));
        let d = ports.raise16(4, 7, ExceptionKind16::Arithmetic, 2, 0, 0).unwrap();
        assert_eq!((d.scope, d.port), (ExceptionScope16::Task, 20));
        let d = ports.raise16(9, 8, ExceptionKind16::Crash, 3, 0, 0).unwrap();
        assert_eq!((d.scope, d.port, d.includes_state), (ExceptionScope16::Host, 30, false));
        let stats = ports.stats16();
        assert_eq!((stats.delivered_thread, stats.delivered_task, stats.delivered_host), (1, 1, 1));
    }

    #[test]
    fn exception_mask_filters_kinds_and_unhandled_counts() {
        let mut ports = ExceptionPorts16::new16();
        ports
            .register16(
                ExceptionScope16::Task,
                None,
                Some(1),
                ExceptionKind16::Breakpoint.bit16(),
                ExceptionBehavior16::Default,
                0,
                5,
            )
            .unwrap();
        assert!(ports.raise16(1, 1, ExceptionKind16::BadAccess, 0, 0, 0).is_none());
        assert_eq!(ports.stats16().unhandled, 1);
        assert!(ports.raise16(1, 1, ExceptionKind16::Breakpoint, 0, 0, 0).is_some());
    }

    #[test]
    fn exception_registration_validates_mask_and_scope() {
        let mut ports = ExceptionPorts16::new16();
        assert_eq!(
            ports.register16(ExceptionScope16::Host, None, None, 0, ExceptionBehavior16::Default, 0, 1),
            Err(Darwin16Error::InvalidMask { mask: 0 })
        );
        assert_eq!(
            ports.register16(ExceptionScope16::Thread, None, Some(1), 1, ExceptionBehavior16::Default, 0, 1),
            Err(Darwin16Error::InvalidScope)
        );
        assert_eq!(
            ports.register16(ExceptionScope16::Task, Some(2), Some(1), 1, ExceptionBehavior16::Default, 0, 1),
            Err(Darwin16Error::InvalidScope)
        );
    }

    #[test]
    fn exception_registration_replaces_same_scope() {
        let mut ports = ExceptionPorts16::new16();
        let all = ExceptionKind16::all_mask16();
        ports.register16(ExceptionScope16::Task, None, Some(1), all, ExceptionBehavior16::Default, 0, 5).unwrap();
        ports.register16(ExceptionScope16::Task, None, Some(1), all, ExceptionBehavior16::State, 3, 6).unwrap();
        assert_eq!(ports.registration_count16(), 1);
        let d = ports.raise16(1, 1, ExceptionKind16::Software, 0, 0, 0).unwrap();
        assert_eq!((d.port, d.flavor), (6, 3));
    }

    #[test]
    fn dead_exception_port_falls_through_to_next_scope() {
        let mut ports = ExceptionPorts16::new16();
        let all = ExceptionKind16::all_mask16();
        ports.register16(ExceptionScope16::Thread, Some(1), Some(1), all, ExceptionBehavior16::Default, 0, 10).unwrap();
        ports.register16(ExceptionScope16::Task, None, Some(1), all, ExceptionBehavior16::Default, 0, 20).unwrap();
        assert_eq!(ports.mark_port_dead16(10), 1);
        let d = ports.raise16(1, 1, ExceptionKind16::Guard, 0, 0, 0).unwrap();
        assert_eq!((d.scope, d.port), (ExceptionScope16::Task, 20));
        assert_eq!(ports.stats16().dead_skipped, 1);
        assert_eq!(ports.registration_count16(), 1);
    }

    #[test]
    fn exception_resume_with_state_checks_behavior_and_version() {
        let mut ports = ExceptionPorts16::new16();
        let all = ExceptionKind16::all_mask16();
        ports.register16(ExceptionScope16::Task, None, Some(1), all, ExceptionBehavior16::State, 0, 5).unwrap();
        let d = ports.raise16(1, 1, ExceptionKind16::BadAccess, 0, 0, 7).unwrap();
        assert_eq!(
            ports.complete16(d.id, ExceptionAction16::ResumeWithState { state_version: 6 }),
            Err(Darwin16Error::StateVersionMismatch { expected: 7, got: 6 })
        );
        assert_eq!(
            ports.complete16(d.id, ExceptionAction16::ResumeWithState { state_version: 7 }),
            Ok(ExceptionOutcome16::Resumed { state_version: 8 })
        );
        let next = ports.raise16(1, 1, ExceptionKind16::BadAccess, 0, 0, 0).unwrap();
        assert_eq!(next.state_version, 8);
    }

    #[test]
    fn exception_resume_with_state_refused_without_state() {
        let mut ports = ExceptionPorts16::new16();
        let all = ExceptionKind16::all_mask16();
        ports.register16(ExceptionScope16::Host, None, None, all, ExceptionBehavior16::Default, 0, 5).unwrap();
        let d = ports.raise16(1, 1, ExceptionKind16::Syscall, 0, 0, 0).unwrap();
        assert_eq!(
            ports.complete16(d.id, ExceptionAction16::ResumeWithState { state_version: 0 }),
            Err(Darwin16Error::StateNotIncluded { id: d.id })
        );
        assert_eq!(
            ports.complete16(d.id, ExceptionAction16::Resume),
            Ok(ExceptionOutcome16::Resumed { state_version: 0 })
        );
        assert_eq!(
            ports.complete16(d.id, ExceptionAction16::Resume),
            Err(Darwin16Error::AlreadyCompleted { id: d.id })
        );
        assert_eq!(
            ports.complete16(999, ExceptionAction16::Resume),
            Err(Darwin16Error::UnknownDelivery { id: 999 })
        );
    }

    #[test]
    fn exception_terminate_thread_cancels_its_pending_deliveries() {
        let mut ports = ExceptionPorts16::new16();
        let all = ExceptionKind16::all_mask16();
        ports.register16(ExceptionScope16::Host, None, None, all, ExceptionBehavior16::Default, 0, 5).unwrap();
        let a = ports.raise16(1, 1, ExceptionKind16::BadAccess, 0, 0, 0).unwrap();
        ports.raise16(1, 1, ExceptionKind16::Arithmetic, 0, 0, 0).unwrap();
        ports.raise16(2, 1, ExceptionKind16::Crash, 0, 0, 0).unwrap();
        assert_eq!(ports.pending16().len(), 3);
        assert_eq!(
            ports.complete16(a.id, ExceptionAction16::TerminateThread),
            Ok(ExceptionOutcome16::TerminatedThread)
        );
        let pending = ports.pending16();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].thread, 2);
        assert_eq!(ports.stats16().terminated_threads, 1);
    }

    #[test]
    fn exception_terminate_task_cancels_all_task_deliveries() {
        let mut ports = ExceptionPorts16::new16();
        let all = ExceptionKind16::all_mask16();
        ports.register16(ExceptionScope16::Host, None, None, all, ExceptionBehavior16::Default, 0, 5).unwrap();
        let a = ports.raise16(1, 1, ExceptionKind16::BadAccess, 0, 0, 0).unwrap();
        ports.raise16(2, 1, ExceptionKind16::Crash, 0, 0, 0).unwrap();
        ports.raise16(3, 2, ExceptionKind16::Crash, 0, 0, 0).unwrap();
        assert_eq!(
            ports.complete16(a.id, ExceptionAction16::TerminateTask),
            Ok(ExceptionOutcome16::TerminatedTask)
        );
        let pending = ports.pending16();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].task, 2);
    }

    #[test]
    fn wired_memory_counts_unique_pages_per_task() {
        let mut wired = WiredMemory16::new16(4096, 100).unwrap();
        assert_eq!(wired.wire16(1, 0x1000, 8192).unwrap(), 2);
        assert_eq!(wired.wire16(1, 0x1000, 4096).unwrap(), 2);
        assert_eq!(wired.wire_depth16(1, 0x1000), 2);
        assert_eq!(wired.wire16(2, 0x1000, 4096).unwrap(), 1);
        assert_eq!(wired.global_wired16(), 2);
        assert_eq!(wired.unwire16(1, 0x1000, 4096).unwrap(), 2);
        assert_eq!(wired.wire_depth16(1, 0x1000), 1);
        assert_eq!(wired.unwire16(1, 0x1000, 8192).unwrap(), 0);
        assert_eq!(wired.global_wired16(), 1);
    }

    #[test]
    fn wired_memory_enforces_task_and_global_quotas() {
        let mut wired = WiredMemory16::new16(4096, 3).unwrap();
        wired.set_task_limit16(1, 2).unwrap();
        wired.wire16(1, 0, 8192).unwrap();
        assert_eq!(wired.wire16(1, 8192, 4096), Err(Darwin16Error::WiredQuotaExceeded { task: 1 }));
        wired.wire16(2, 8192, 4096).unwrap();
        assert_eq!(wired.wire16(2, 12288, 4096), Err(Darwin16Error::GlobalWiredQuotaExceeded));
        assert_eq!(wired.global_wired16(), 3);
    }

    #[test]
    fn wired_memory_unwire_is_atomic_and_validates_ranges() {
        let mut wired = WiredMemory16::new16(4096, 100).unwrap();
        wired.wire16(1, 0, 4096).unwrap();
        assert_eq!(wired.unwire16(1, 0, 8192), Err(Darwin16Error::NotWired { page: 4096 }));
        assert_eq!(wired.wire_depth16(1, 0), 1);
        assert_eq!(wired.wire16(1, 1, 4096), Err(Darwin16Error::InvalidRange));
        assert_eq!(wired.wire16(1, 0, 0), Err(Darwin16Error::InvalidRange));
        assert!(matches!(WiredMemory16::new16(1000, 1), Err(Darwin16Error::InvalidPageSize { .. })));
    }

    #[test]
    fn wired_memory_limit_release_and_page_out_candidates() {
        let mut wired = WiredMemory16::new16(4096, 100).unwrap();
        wired.wire16(1, 0, 8192).unwrap();
        wired.wire16(2, 4096, 4096).unwrap();
        assert_eq!(
            wired.set_task_limit16(1, 1),
            Err(Darwin16Error::LimitBelowCurrent { current: 2, limit: 1 })
        );
        assert_eq!(wired.page_out_candidates16(&[0, 4096, 8192, 8192]), vec![8192]);
        assert_eq!(wired.release_task16(1), 2);
        assert_eq!(wired.global_wired16(), 1);
        assert_eq!(wired.page_out_candidates16(&[0, 4096]), vec![0]);
    }

    #[test]
    fn forced_abort_of_running_thread_waits_for_checkpoint() {
        let mut abort = ThreadAbort16::new16();
        abort.spawn16(1, ThreadState16::Running).unwrap();
        assert_eq!(abort.abort16(1, "watchdog", true).unwrap(), AbortOutcome16::Pending);
        assert_eq!(abort.state16(1), Some(ThreadState16::AbortPending));
        assert_eq!(abort.checkpoint16(1).unwrap(), ThreadState16::Aborted);
        assert_eq!(abort.abort_reason16(1), Some("watchdog"));
    }

    #[test]
    fn safe_abort_refuses_running_and_uninterruptible_threads() {
        let mut abort = ThreadAbort16::new16();
        abort.spawn16(1, ThreadState16::Running).unwrap();
        abort.spawn16(2, ThreadState16::WaitingUninterruptible).unwrap();
        assert_eq!(abort.abort16(1, "safe", false).unwrap(), AbortOutcome16::Refused);
        assert_eq!(abort.state16(1), Some(ThreadState16::Running));
        assert_eq!(abort.abort16(2, "safe", false).unwrap(), AbortOutcome16::Refused);
        assert_eq!(abort.state16(2), Some(ThreadState16::WaitingUninterruptible));
    }

    #[test]
    fn abort_of_interruptible_wait_lands_immediately() {
        let mut abort = ThreadAbort16::new16();
        abort.spawn16(1, ThreadState16::WaitingInterruptible).unwrap();
        assert_eq!(abort.abort16(1, "cancel", false).unwrap(), AbortOutcome16::AbortedNow);
        assert_eq!(abort.state16(1), Some(ThreadState16::Aborted));
        assert_eq!(abort.abort16(1, "again", true), Err(Darwin16Error::AlreadyAborted { id: 1 }));
    }

    #[test]
    fn forced_abort_of_uninterruptible_wait_lands_when_wait_finishes() {
        let mut abort = ThreadAbort16::new16();
        abort.spawn16(1, ThreadState16::WaitingUninterruptible).unwrap();
        assert_eq!(abort.abort16(1, "kill", true).unwrap(), AbortOutcome16::Pending);
        assert_eq!(abort.finish_wait16(1).unwrap(), ThreadState16::Aborted);
    }

    #[test]
    fn abort_while_suspended_applies_on_resume() {
        let mut abort = ThreadAbort16::new16();
        abort.spawn16(1, ThreadState16::Running).unwrap();
        assert_eq!(abort.suspend16(1).unwrap(), ThreadState16::Suspended);
        assert_eq!(abort.abort16(1, "stop", false).unwrap(), AbortOutcome16::Pending);
        assert_eq!(abort.resume16(1).unwrap(), ThreadState16::Aborted);
    }

    #[test]
    fn suspend_resume_restores_wait_state_and_counts() {
        let mut abort = ThreadAbort16::new16();
        abort.spawn16(1, ThreadState16::WaitingInterruptible).unwrap();
        abort.suspend16(1).unwrap();
        abort.suspend16(1).unwrap();
        assert_eq!(abort.resume16(1).unwrap(), ThreadState16::Suspended);
        assert_eq!(abort.resume16(1).unwrap(), ThreadState16::WaitingInterruptible);
        assert_eq!(abort.finish_wait16(1).unwrap(), ThreadState16::Running);
        assert_eq!(abort.finish_wait16(1), Err(Darwin16Error::NotWaiting { id: 1 }));
    }

    #[test]
    fn abort_generation_guard_rejects_stale_requests() {
        let mut abort = ThreadAbort16::new16();
        abort.spawn16(1, ThreadState16::Running).unwrap();
        assert_eq!(abort.generation16(1), Some(0));
        abort.abort_guarded16(1, "first", true, 0).unwrap();
        assert_eq!(
            abort.abort_guarded16(1, "stale", true, 0),
            Err(Darwin16Error::StaleGeneration { expected: 0, got: 1 })
        );
        abort.terminate16(1).unwrap();
        assert_eq!(abort.abort16(1, "late", true), Err(Darwin16Error::ThreadTerminated { id: 1 }));
        assert_eq!(abort.count_in_state16(ThreadState16::Terminated), 1);
    }

    fn net_with_en0() -> NetworkInterfaces16 {
        let mut net = NetworkInterfaces16::new16();
        net.add_interface16("en0", InterfaceKind16::Wifi, 1500, [0x02, 0, 0, 0, 0, 1]).unwrap();
        net.set_admin_up16("en0", true).unwrap();
        net.add_address16("en0", IpFamily16::V4, v4(192, 168, 1, 10), 24, 0, 0).unwrap();
        net
    }

    #[test]
    fn route_selection_prefers_longest_prefix_then_metric() {
        let mut net = net_with_en0();
        net.add_route16(IpFamily16::V4, 0, 0, Some(v4(192, 168, 1, 1)), 100, "en0").unwrap();
        net.add_route16(IpFamily16::V4, v4(10, 0, 0, 0), 8, Some(v4(192, 168, 1, 1)), 50, "en0").unwrap();
        net.add_route16(IpFamily16::V4, v4(10, 20, 0, 0), 16, Some(v4(192, 168, 1, 1)), 200, "en0").unwrap();
        let choice = net.select_route16(IpFamily16::V4, v4(10, 20, 3, 4)).unwrap();
        assert_eq!((choice.prefix_len, choice.metric, choice.source), (16, 200, v4(192, 168, 1, 10)));
        let choice = net.select_route16(IpFamily16::V4, v4(8, 8, 8, 8)).unwrap();
        assert_eq!((choice.prefix_len, choice.gateway), (0, Some(v4(192, 168, 1, 1))));
    }

    #[test]
    fn route_selection_skips_down_interfaces() {
        let mut net = net_with_en0();
        net.add_interface16("en1", InterfaceKind16::Ethernet, 1500, [0x02, 0, 0, 0, 0, 2]).unwrap();
        net.add_address16("en1", IpFamily16::V4, v4(10, 0, 0, 5), 8, 0, 0).unwrap();
        net.add_route16(IpFamily16::V4, v4(10, 0, 0, 0), 8, None, 10, "en1").unwrap();
        net.add_route16(IpFamily16::V4, 0, 0, Some(v4(192, 168, 1, 1)), 100, "en0").unwrap();
        let choice = net.select_route16(IpFamily16::V4, v4(10, 1, 2, 3)).unwrap();
        assert_eq!(choice.interface, "en0");
        net.set_admin_up16("en1", true).unwrap();
        let choice = net.select_route16(IpFamily16::V4, v4(10, 1, 2, 3)).unwrap();
        assert_eq!((choice.interface.as_str(), choice.source), ("en1", v4(10, 0, 0, 5)));
    }

    #[test]
    fn network_configuration_validates_addresses_and_routes() {
        let mut net = net_with_en0();
        assert_eq!(
            net.add_address16("en0", IpFamily16::V4, v4(192, 168, 1, 10), 24, 0, 0),
            Err(Darwin16Error::DuplicateAddress)
        );
        assert_eq!(
            net.add_address16("en0", IpFamily16::V4, v4(192, 168, 1, 11), 33, 0, 0),
            Err(Darwin16Error::InvalidPrefix { prefix_len: 33 })
        );
        assert_eq!(
            net.add_address16("en0", IpFamily16::V4, v4(192, 168, 1, 11), 24, 100, 50),
            Err(Darwin16Error::InvalidLifetime)
        );
        assert_eq!(
            net.add_route16(IpFamily16::V4, v4(10, 0, 0, 1), 8, None, 1, "en0"),
            Err(Darwin16Error::InvalidNetwork)
        );
        assert_eq!(
            net.add_route16(IpFamily16::V4, 0, 0, Some(v4(172, 16, 0, 1)), 1, "en0"),
            Err(Darwin16Error::GatewayUnreachable)
        );
        assert_eq!(net.set_mtu16("en0", 100), Err(Darwin16Error::InvalidMtu { mtu: 100 }));
        assert_eq!(
            net.add_interface16("en0", InterfaceKind16::Ethernet, 1500, [1; 6]),
            Err(Darwin16Error::DuplicateInterface { name: "en0".to_string() })
        );
    }

    #[test]
    fn address_lifetimes_deprecate_then_expire() {
        let mut net = NetworkInterfaces16::new16();
        net.add_interface16("en0", InterfaceKind16::Ethernet, 1500, [0x02, 0, 0, 0, 0, 3]).unwrap();
        net.set_admin_up16("en0", true).unwrap();
        net.add_address16("en0", IpFamily16::V4, v4(192, 168, 1, 10), 24, 10, 20).unwrap();
        net.add_address16("en0", IpFamily16::V4, v4(192, 168, 1, 11), 24, 0, 0).unwrap();
        net.add_route16(IpFamily16::V4, 0, 0, Some(v4(192, 168, 1, 1)), 1, "en0").unwrap();
        assert_eq!(net.tick16(10), 0);
        let choice = net.select_route16(IpFamily16::V4, v4(8, 8, 8, 8)).unwrap();
        assert_eq!(choice.source, v4(192, 168, 1, 11));
        assert_eq!(net.tick16(10), 1);
        assert_eq!(net.interface16("en0").unwrap().addresses.len(), 1);
    }

    #[test]
    fn traffic_counters_require_an_up_interface() {
        let mut net = net_with_en0();
        net.record_traffic16("en0", 1000, 500, 2, 1).unwrap();
        let iface = net.interface16("en0").unwrap();
        assert_eq!((iface.rx_bytes, iface.tx_bytes, iface.rx_errors, iface.tx_errors), (1000, 500, 2, 1));
        net.set_admin_up16("en0", false).unwrap();
        assert_eq!(
            net.record_traffic16("en0", 1, 1, 0, 0),
            Err(Darwin16Error::InterfaceDown { name: "en0".to_string() })
        );
        net.remove_address16("en0", IpFamily16::V4, v4(192, 168, 1, 10)).unwrap();
        assert_eq!(
            net.remove_address16("en0", IpFamily16::V4, v4(192, 168, 1, 10)),
            Err(Darwin16Error::UnknownAddress)
        );
    }
}
