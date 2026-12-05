//! Round 15: Mach message queue limits with timed sends and
//! will-notify waiters, VM fault handling paths over a page
//! ledger, thread policy scheduling with priority inheritance,
//! socket option inheritance across accept, dup, fork, and exec.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

// ---------- Mach message queue limits ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message15 {
    pub id: u64,
    pub bytes: u32,
    pub urgent: bool,
    pub reply_port: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendOutcome15 {
    Queued,
    /// The queue was full; the sender is parked until a receive
    /// frees space or the deadline passes.
    Waiting,
    TimedOut,
    MessageTooLarge,
    NoReceiver,
    UnknownPort,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueEvent15 {
    /// A parked sender's message entered the queue after a
    /// receive freed space.
    Admitted { port: u32, sender: u32, message_id: u64 },
    /// A parked sender's deadline passed with the queue still
    /// full.
    SendTimedOut { port: u32, sender: u32, message_id: u64 },
    /// A will-notify registration fired because the queue
    /// drained below its limit.
    SpaceAvailable { port: u32, waiter: u32 },
}

#[derive(Debug, Clone)]
struct Waiter15 {
    sender: u32,
    message: Message15,
    deadline_ms: u64,
}

#[derive(Debug, Clone)]
struct PortQueue15 {
    limit_messages: usize,
    limit_bytes: u64,
    max_message_bytes: u32,
    queue: VecDeque<Message15>,
    queued_bytes: u64,
    waiters: VecDeque<Waiter15>,
    notify_waiters: Vec<u32>,
    receiver_alive: bool,
    urgent_bypass: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueueStats15 {
    pub queued: u64,
    pub received: u64,
    pub urgent_queued: u64,
    pub timed_out: u64,
    pub admitted_after_wait: u64,
    pub discarded_on_destroy: u64,
    pub space_notifications: u64,
}

/// Mach port queues with message-count and byte limits. A normal
/// send to a full queue parks the sender (Mach blocks the
/// sending thread) until a receive frees space or the caller's
/// deadline passes; urgent messages enter at the head of the
/// queue and bypass the message-count limit, as
/// `MACH_SEND_URGENT` does, but never the byte limit. Lowering
/// the queue limit below the current depth drops nothing: new
/// normal sends park until the queue drains under the new
/// limit. Will-notify registrations fire once when space frees.
/// Destroying the receiver discards queued messages and fails
/// parked senders.
#[derive(Debug, Default)]
pub struct MachQueues15 {
    ports: HashMap<u32, PortQueue15>,
    pub stats: QueueStats15,
}

impl MachQueues15 {
    pub fn new15() -> Self {
        Self::default()
    }

    pub fn create_port15(
        &mut self,
        port: u32,
        limit_messages: usize,
        limit_bytes: u64,
        max_message_bytes: u32,
    ) {
        self.ports.insert(
            port,
            PortQueue15 {
                limit_messages,
                limit_bytes,
                max_message_bytes,
                queue: VecDeque::new(),
                queued_bytes: 0,
                waiters: VecDeque::new(),
                notify_waiters: Vec::new(),
                receiver_alive: true,
                urgent_bypass: true,
            },
        );
    }

    pub fn set_qlimit15(&mut self, port: u32, limit_messages: usize) -> bool {
        match self.ports.get_mut(&port) {
            Some(p) => {
                p.limit_messages = limit_messages;
                true
            }
            None => false,
        }
    }

    pub fn depth15(&self, port: u32) -> Option<usize> {
        self.ports.get(&port).map(|p| p.queue.len())
    }

    pub fn queued_bytes15(&self, port: u32) -> Option<u64> {
        self.ports.get(&port).map(|p| p.queued_bytes)
    }

    pub fn waiter_count15(&self, port: u32) -> Option<usize> {
        self.ports.get(&port).map(|p| p.waiters.len())
    }

    fn has_room15(p: &PortQueue15, message: &Message15) -> bool {
        if p.queued_bytes + message.bytes as u64 > p.limit_bytes {
            return false;
        }
        if message.urgent && p.urgent_bypass {
            return true;
        }
        p.queue.len() < p.limit_messages
    }

    fn enqueue15(p: &mut PortQueue15, message: Message15) {
        p.queued_bytes += message.bytes as u64;
        if message.urgent {
            // Urgent messages queue ahead of normal ones but
            // behind earlier urgent messages.
            let pos = p
                .queue
                .iter()
                .position(|m| !m.urgent)
                .unwrap_or(p.queue.len());
            p.queue.insert(pos, message);
        } else {
            p.queue.push_back(message);
        }
    }

    /// Send with a caller-clock deadline. `now_ms` and
    /// `deadline_ms` are absolute; a deadline at or before
    /// `now_ms` makes the send non-blocking.
    pub fn send15(
        &mut self,
        port: u32,
        sender: u32,
        message: Message15,
        now_ms: u64,
        deadline_ms: u64,
    ) -> SendOutcome15 {
        let Some(p) = self.ports.get_mut(&port) else {
            return SendOutcome15::UnknownPort;
        };
        if !p.receiver_alive {
            return SendOutcome15::NoReceiver;
        }
        if message.bytes > p.max_message_bytes {
            return SendOutcome15::MessageTooLarge;
        }
        if Self::has_room15(p, &message) {
            let urgent = message.urgent;
            Self::enqueue15(p, message);
            self.stats.queued += 1;
            if urgent {
                self.stats.urgent_queued += 1;
            }
            return SendOutcome15::Queued;
        }
        if deadline_ms <= now_ms {
            self.stats.timed_out += 1;
            return SendOutcome15::TimedOut;
        }
        p.waiters.push_back(Waiter15 {
            sender,
            message,
            deadline_ms,
        });
        SendOutcome15::Waiting
    }

    /// Register for a one-shot space-available notification,
    /// the `MACH_SEND_WILL_NOTIFY` shape.
    pub fn will_notify15(&mut self, port: u32, waiter: u32) -> bool {
        match self.ports.get_mut(&port) {
            Some(p) => {
                if !p.notify_waiters.contains(&waiter) {
                    p.notify_waiters.push(waiter);
                }
                true
            }
            None => false,
        }
    }

    fn admit_waiters15(&mut self, port: u32, events: &mut Vec<QueueEvent15>) {
        let p = self.ports.get_mut(&port).expect("port checked");
        while let Some(front) = p.waiters.front() {
            if !Self::has_room15(p, &front.message) {
                break;
            }
            let waiter = p.waiters.pop_front().expect("front checked");
            let message_id = waiter.message.id;
            let urgent = waiter.message.urgent;
            Self::enqueue15(p, waiter.message);
            self.stats.queued += 1;
            self.stats.admitted_after_wait += 1;
            if urgent {
                self.stats.urgent_queued += 1;
            }
            events.push(QueueEvent15::Admitted {
                port,
                sender: waiter.sender,
                message_id,
            });
        }
        if p.queue.len() < p.limit_messages && !p.notify_waiters.is_empty() {
            let waiters = std::mem::take(&mut p.notify_waiters);
            for waiter in waiters {
                self.stats.space_notifications += 1;
                events.push(QueueEvent15::SpaceAvailable { port, waiter });
            }
        }
    }

    /// Receive the head message. Freed space admits parked
    /// senders in arrival order before any later send can take
    /// the slot, and fires will-notify registrations.
    pub fn receive15(&mut self, port: u32) -> Option<(Message15, Vec<QueueEvent15>)> {
        let message = {
            let p = self.ports.get_mut(&port)?;
            let message = p.queue.pop_front()?;
            p.queued_bytes -= message.bytes as u64;
            message
        };
        self.stats.received += 1;
        let mut events = Vec::new();
        self.admit_waiters15(port, &mut events);
        Some((message, events))
    }

    /// Advance the caller clock: parked senders whose deadlines
    /// have passed fail with a timeout, in deadline order.
    pub fn advance_time15(&mut self, now_ms: u64) -> Vec<QueueEvent15> {
        let mut events = Vec::new();
        let mut ports: Vec<u32> = self.ports.keys().copied().collect();
        ports.sort_unstable();
        for port in ports {
            let p = self.ports.get_mut(&port).expect("port listed");
            let mut kept = VecDeque::new();
            let mut expired: Vec<Waiter15> = Vec::new();
            while let Some(waiter) = p.waiters.pop_front() {
                if waiter.deadline_ms <= now_ms {
                    expired.push(waiter);
                } else {
                    kept.push_back(waiter);
                }
            }
            p.waiters = kept;
            expired.sort_by_key(|w| w.deadline_ms);
            for waiter in expired {
                self.stats.timed_out += 1;
                events.push(QueueEvent15::SendTimedOut {
                    port,
                    sender: waiter.sender,
                    message_id: waiter.message.id,
                });
            }
        }
        events
    }

    /// Destroy the receive right: queued messages are discarded
    /// and parked senders fail.
    pub fn destroy_receiver15(&mut self, port: u32) -> Vec<QueueEvent15> {
        let mut events = Vec::new();
        if let Some(p) = self.ports.get_mut(&port) {
            p.receiver_alive = false;
            self.stats.discarded_on_destroy += p.queue.len() as u64;
            p.queue.clear();
            p.queued_bytes = 0;
            while let Some(waiter) = p.waiters.pop_front() {
                self.stats.timed_out += 1;
                events.push(QueueEvent15::SendTimedOut {
                    port,
                    sender: waiter.sender,
                    message_id: waiter.message.id,
                });
            }
            p.notify_waiters.clear();
        }
        events
    }
}

// ---------- VM fault handling paths ----------

pub const PAGE_SIZE_15: u64 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access15 {
    Read,
    Write,
    Execute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backing15 {
    /// Anonymous memory: first touch zero-fills.
    Anonymous,
    /// File-backed: first touch pages in from the file offset.
    File { file_offset: u64 },
    /// Copy-on-write over a shared object: reads share, the
    /// first write copies the page private.
    CopyOnWrite { object: u32 },
    /// A guard region: any access faults.
    Guard,
    /// A stack with a guard page below: a fault in the guard
    /// page grows the stack down by one page.
    Stack { min_base: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region15 {
    pub base: u64,
    pub size: u64,
    pub read: bool,
    pub write: bool,
    pub exec: bool,
    pub max_write: bool,
    pub backing: Backing15,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PageState15 {
    NotResident,
    Resident { dirty: bool },
    SharedClean,
    Compressed,
    Swapped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FaultOutcome15 {
    ZeroFilled,
    PagedIn { file_offset: u64 },
    CopiedPrivate,
    Decompressed,
    SwappedIn,
    /// The page was already resident with the needed access.
    Resident,
    StackGrown { new_base: u64 },
    ProtectionFault,
    GuardFault,
    InvalidAddress,
    StackOverflow,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FaultStats15 {
    pub zero_fills: u64,
    pub page_ins: u64,
    pub cow_copies: u64,
    pub decompressions: u64,
    pub swap_ins: u64,
    pub resident_hits: u64,
    pub stack_growths: u64,
    pub protection_faults: u64,
    pub guard_faults: u64,
    pub invalid_faults: u64,
}

/// VM fault resolution over a region list and a per-page state
/// ledger. A fault first checks the region and its protection
/// (a write to a read-only region faults even when the page is
/// resident), then the page state: anonymous pages zero-fill,
/// file pages page in, copy-on-write pages share reads and
/// copy on first write, compressed and swapped pages come back
/// before the access proceeds. A fault in the guard page below
/// a stack grows the stack one page toward its minimum base;
/// past the minimum it is an overflow. Writable and executable
/// regions are refused at creation (W^X).
#[derive(Debug, Default)]
pub struct VmFaults15 {
    regions: Vec<Region15>,
    pages: HashMap<u64, PageState15>,
    pub stats: FaultStats15,
}

impl VmFaults15 {
    pub fn new15() -> Self {
        Self::default()
    }

    pub fn add_region15(&mut self, region: Region15) -> Result<(), &'static str> {
        if region.write && region.exec {
            return Err("writable executable region refused");
        }
        if region.size == 0 || region.base % PAGE_SIZE_15 != 0 || region.size % PAGE_SIZE_15 != 0 {
            return Err("region must be page aligned and non-empty");
        }
        let end = region.base + region.size;
        for existing in &self.regions {
            if region.base < existing.base + existing.size && existing.base < end {
                return Err("region overlaps an existing region");
            }
        }
        self.regions.push(region);
        self.regions.sort_by_key(|r| r.base);
        Ok(())
    }

    fn region_at15(&self, addr: u64) -> Option<&Region15> {
        self.regions
            .iter()
            .find(|r| addr >= r.base && addr < r.base + r.size)
    }

    fn page_of15(addr: u64) -> u64 {
        addr & !(PAGE_SIZE_15 - 1)
    }

    /// Mark a resident page compressed or swapped, as the
    /// pageout path would. Only resident pages move.
    pub fn page_out15(&mut self, addr: u64, to_swap: bool) -> bool {
        let page = Self::page_of15(addr);
        match self.pages.get(&page) {
            Some(PageState15::Resident { .. }) | Some(PageState15::SharedClean) => {
                self.pages.insert(
                    page,
                    if to_swap {
                        PageState15::Swapped
                    } else {
                        PageState15::Compressed
                    },
                );
                true
            }
            _ => false,
        }
    }

    pub fn is_dirty15(&self, addr: u64) -> bool {
        matches!(
            self.pages.get(&Self::page_of15(addr)),
            Some(PageState15::Resident { dirty: true })
        )
    }

    pub fn fault15(&mut self, addr: u64, access: Access15) -> FaultOutcome15 {
        // Stack growth: a fault in the page directly below a
        // stack region grows it when there is room.
        let stack_index = self.regions.iter().position(|r| {
            matches!(r.backing, Backing15::Stack { .. })
                && addr >= r.base - PAGE_SIZE_15
                && addr < r.base
        });
        if let Some(index) = stack_index {
            let (base, min_base) = {
                let region = &self.regions[index];
                let min_base = match region.backing {
                    Backing15::Stack { min_base } => min_base,
                    _ => unreachable!(),
                };
                (region.base, min_base)
            };
            if base - PAGE_SIZE_15 < min_base {
                self.stats.guard_faults += 1;
                return FaultOutcome15::StackOverflow;
            }
            let new_base = base - PAGE_SIZE_15;
            self.regions[index].base = new_base;
            self.regions[index].size += PAGE_SIZE_15;
            self.pages
                .insert(new_base, PageState15::Resident { dirty: false });
            self.stats.stack_growths += 1;
            return FaultOutcome15::StackGrown { new_base };
        }

        let Some(region) = self.region_at15(addr).cloned() else {
            self.stats.invalid_faults += 1;
            return FaultOutcome15::InvalidAddress;
        };
        if matches!(region.backing, Backing15::Guard) {
            self.stats.guard_faults += 1;
            return FaultOutcome15::GuardFault;
        }
        let allowed = match access {
            Access15::Read => region.read,
            Access15::Write => region.write,
            Access15::Execute => region.exec,
        };
        if !allowed {
            self.stats.protection_faults += 1;
            return FaultOutcome15::ProtectionFault;
        }

        let page = Self::page_of15(addr);
        let state = self
            .pages
            .get(&page)
            .copied()
            .unwrap_or(PageState15::NotResident);
        let write = access == Access15::Write;
        match state {
            PageState15::Resident { dirty } => {
                if write && !dirty {
                    self.pages.insert(page, PageState15::Resident { dirty: true });
                }
                self.stats.resident_hits += 1;
                FaultOutcome15::Resident
            }
            PageState15::SharedClean => {
                if write {
                    self.pages.insert(page, PageState15::Resident { dirty: true });
                    self.stats.cow_copies += 1;
                    FaultOutcome15::CopiedPrivate
                } else {
                    self.stats.resident_hits += 1;
                    FaultOutcome15::Resident
                }
            }
            PageState15::Compressed => {
                self.pages.insert(
                    page,
                    PageState15::Resident { dirty: write },
                );
                self.stats.decompressions += 1;
                FaultOutcome15::Decompressed
            }
            PageState15::Swapped => {
                self.pages.insert(
                    page,
                    PageState15::Resident { dirty: write },
                );
                self.stats.swap_ins += 1;
                FaultOutcome15::SwappedIn
            }
            PageState15::NotResident => match region.backing {
                Backing15::Anonymous | Backing15::Stack { .. } => {
                    self.pages.insert(
                        page,
                        PageState15::Resident { dirty: write },
                    );
                    self.stats.zero_fills += 1;
                    FaultOutcome15::ZeroFilled
                }
                Backing15::File { file_offset } => {
                    let offset = file_offset + (page - region.base);
                    self.pages.insert(
                        page,
                        PageState15::Resident { dirty: write },
                    );
                    self.stats.page_ins += 1;
                    FaultOutcome15::PagedIn { file_offset: offset }
                }
                Backing15::CopyOnWrite { .. } => {
                    if write {
                        self.pages.insert(
                            page,
                            PageState15::Resident { dirty: true },
                        );
                        self.stats.cow_copies += 1;
                        FaultOutcome15::CopiedPrivate
                    } else {
                        self.pages.insert(page, PageState15::SharedClean);
                        self.stats.page_ins += 1;
                        FaultOutcome15::PagedIn {
                            file_offset: page - region.base,
                        }
                    }
                }
                Backing15::Guard => unreachable!("guard handled above"),
            },
        }
    }

    /// Fault in every page of a range for one access kind,
    /// collecting outcomes; protection and invalid faults are
    /// reported per page rather than stopping the walk.
    pub fn prefault15(
        &mut self,
        base: u64,
        size: u64,
        access: Access15,
    ) -> Vec<(u64, FaultOutcome15)> {
        let mut out = Vec::new();
        let mut page = Self::page_of15(base);
        let end = base + size;
        while page < end {
            let outcome = self.fault15(page, access);
            out.push((page, outcome));
            page += PAGE_SIZE_15;
        }
        out
    }

    pub fn dirty_pages15(&self) -> Vec<u64> {
        let mut dirty: Vec<u64> = self
            .pages
            .iter()
            .filter(|(_, s)| matches!(s, PageState15::Resident { dirty: true }))
            .map(|(page, _)| *page)
            .collect();
        dirty.sort_unstable();
        dirty
    }
}

// ---------- Thread policy scheduling ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy15 {
    /// Priority decays with CPU use and recovers while waiting.
    Timeshare,
    /// Priority never decays.
    FixedPriority,
    /// Fixed priority, rotating among equals each quantum.
    RoundRobin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread15 {
    pub id: u32,
    pub base_priority: i32,
    pub policy: Policy15,
    pub quantum_ms: u64,
    pub runnable: bool,
}

#[derive(Debug, Clone)]
struct ThreadState15 {
    thread: Thread15,
    cpu_used_ms: u64,
    wait_ms: u64,
    quantum_left_ms: u64,
    boost: i32,
    last_run_seq: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SchedStats15 {
    pub ticks: u64,
    pub preemptions: u64,
    pub inheritance_boosts: u64,
    pub aging_boosts: u64,
}

/// Thread scheduling under Darwin policy flavors. Effective
/// priority starts at the base priority; timeshare threads
/// decay by one point per quantum of CPU consumed and recover
/// while waiting, fixed-priority threads hold their priority,
/// and round-robin threads rotate among equals. A thread
/// blocked on a mutex lends its effective priority to the
/// owner until release (priority inheritance). Runnable
/// threads that wait past the aging threshold gain a boost so
/// a stream of higher-priority work cannot starve them
/// forever. Each tick runs the highest effective priority,
/// breaking ties by longest waiting, then by thread id.
#[derive(Debug)]
pub struct Scheduler15 {
    threads: BTreeMap<u32, ThreadState15>,
    /// mutex id -> owner thread id
    mutex_owners: HashMap<u32, u32>,
    /// mutex id -> waiting thread ids
    mutex_waiters: HashMap<u32, Vec<u32>>,
    aging_threshold_ms: u64,
    seq: u64,
    pub stats: SchedStats15,
}

impl Scheduler15 {
    pub fn new15(aging_threshold_ms: u64) -> Self {
        Self {
            threads: BTreeMap::new(),
            mutex_owners: HashMap::new(),
            mutex_waiters: HashMap::new(),
            aging_threshold_ms,
            seq: 0,
            stats: SchedStats15::default(),
        }
    }

    pub fn add_thread15(&mut self, thread: Thread15) {
        let quantum = thread.quantum_ms;
        self.threads.insert(
            thread.id,
            ThreadState15 {
                thread,
                cpu_used_ms: 0,
                wait_ms: 0,
                quantum_left_ms: quantum,
                boost: 0,
                last_run_seq: 0,
            },
        );
    }

    pub fn set_runnable15(&mut self, id: u32, runnable: bool) {
        if let Some(state) = self.threads.get_mut(&id) {
            state.thread.runnable = runnable;
            if runnable {
                state.wait_ms = 0;
            }
        }
    }

    fn decay15(state: &ThreadState15) -> i32 {
        match state.thread.policy {
            Policy15::Timeshare => {
                let quanta = (state.cpu_used_ms / state.thread.quantum_ms.max(1)) as i32;
                let recovered = (state.wait_ms / state.thread.quantum_ms.max(1)) as i32;
                (quanta - recovered).max(0)
            }
            Policy15::FixedPriority | Policy15::RoundRobin => 0,
        }
    }

    pub fn effective_priority15(&self, id: u32) -> Option<i32> {
        self.threads.get(&id).map(|state| {
            state.thread.base_priority - Self::decay15(state) + state.boost
        })
    }

    fn recompute_boosts15(&mut self) {
        for state in self.threads.values_mut() {
            state.boost = 0;
        }
        let mut boosts: HashMap<u32, i32> = HashMap::new();
        for (mutex, owner) in &self.mutex_owners {
            if let Some(waiters) = self.mutex_waiters.get(mutex) {
                for waiter in waiters {
                    if let Some(state) = self.threads.get(waiter) {
                        let prio = state.thread.base_priority - Self::decay15(state);
                        let owner_base = self
                            .threads
                            .get(owner)
                            .map(|o| o.thread.base_priority - Self::decay15(o))
                            .unwrap_or(0);
                        if prio > owner_base {
                            let entry = boosts.entry(*owner).or_insert(0);
                            *entry = (*entry).max(prio - owner_base);
                        }
                    }
                }
            }
        }
        for (owner, boost) in boosts {
            if let Some(state) = self.threads.get_mut(&owner) {
                if boost > state.boost {
                    state.boost = boost;
                    self.stats.inheritance_boosts += 1;
                }
            }
        }
    }

    pub fn lock15(&mut self, mutex: u32, thread: u32) -> bool {
        match self.mutex_owners.get(&mutex) {
            None => {
                self.mutex_owners.insert(mutex, thread);
                true
            }
            Some(&owner) if owner == thread => true,
            Some(_) => {
                self.mutex_waiters.entry(mutex).or_default().push(thread);
                if let Some(state) = self.threads.get_mut(&thread) {
                    state.thread.runnable = false;
                }
                self.recompute_boosts15();
                false
            }
        }
    }

    /// Release a mutex: the highest-priority waiter (ties by
    /// arrival) takes ownership and becomes runnable.
    pub fn unlock15(&mut self, mutex: u32, thread: u32) -> Option<u32> {
        if self.mutex_owners.get(&mutex) != Some(&thread) {
            return None;
        }
        self.mutex_owners.remove(&mutex);
        let waiters_snapshot: Vec<u32> =
            self.mutex_waiters.get(&mutex).cloned().unwrap_or_default();
        let next = if waiters_snapshot.is_empty() {
            None
        } else {
            let mut best = waiters_snapshot[0];
            let mut best_prio = i32::MIN;
            for waiter in &waiters_snapshot {
                let prio = self.effective_priority15(*waiter).unwrap_or(0);
                if prio > best_prio {
                    best_prio = prio;
                    best = *waiter;
                }
            }
            if let Some(waiters) = self.mutex_waiters.get_mut(&mutex) {
                waiters.retain(|waiter| *waiter != best);
            }
            Some(best)
        };
        if let Some(next) = next {
            self.mutex_owners.insert(mutex, next);
            if let Some(state) = self.threads.get_mut(&next) {
                state.thread.runnable = true;
                state.wait_ms = 0;
            }
        }
        self.recompute_boosts15();
        next
    }

    /// Run one scheduling tick of `elapsed_ms`. Returns the
    /// thread that ran, or None when nothing is runnable.
    pub fn tick15(&mut self, elapsed_ms: u64) -> Option<u32> {
        self.stats.ticks += 1;
        // Age runnable waiters first.
        let mut aged = Vec::new();
        for state in self.threads.values_mut() {
            if state.thread.runnable {
                state.wait_ms += elapsed_ms;
                if state.wait_ms >= self.aging_threshold_ms && state.boost == 0 {
                    aged.push(state.thread.id);
                }
            }
        }
        for id in aged {
            if let Some(state) = self.threads.get_mut(&id) {
                state.boost = 1;
                state.wait_ms = 0;
                self.stats.aging_boosts += 1;
            }
        }

        let mut best: Option<u32> = None;
        let mut best_key: Option<(i32, u64, std::cmp::Reverse<u64>, std::cmp::Reverse<u32>)> =
            None;
        for state in self.threads.values() {
            if !state.thread.runnable {
                continue;
            }
            let prio = state.thread.base_priority - Self::decay15(state) + state.boost;
            // Round-robin threads that just ran yield ties to
            // equals that have waited longer.
            let key = (
                prio,
                state.wait_ms,
                std::cmp::Reverse(state.last_run_seq),
                std::cmp::Reverse(state.thread.id),
            );
            if best_key.map(|k| key > k).unwrap_or(true) {
                best_key = Some(key);
                best = Some(state.thread.id);
            }
        }
        let chosen = best?;
        self.seq += 1;
        let seq = self.seq;
        let state = self.threads.get_mut(&chosen).expect("chosen exists");
        state.cpu_used_ms += elapsed_ms;
        state.wait_ms = 0;
        state.boost = 0;
        state.last_run_seq = seq;
        if elapsed_ms >= state.quantum_left_ms {
            state.quantum_left_ms = state.thread.quantum_ms;
            self.stats.preemptions += 1;
        } else {
            state.quantum_left_ms -= elapsed_ms;
        }
        Some(chosen)
    }

    pub fn cpu_used15(&self, id: u32) -> Option<u64> {
        self.threads.get(&id).map(|s| s.cpu_used_ms)
    }

    pub fn owner15(&self, mutex: u32) -> Option<u32> {
        self.mutex_owners.get(&mutex).copied()
    }
}

// ---------- Socket option inheritance ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocketOptions15 {
    pub reuse_addr: bool,
    pub reuse_port: bool,
    pub keepalive: bool,
    pub nodelay: bool,
    pub recv_buffer: u32,
    pub send_buffer: u32,
    pub linger: Option<u32>,
    pub broadcast: bool,
    pub multicast_ttl: u8,
    pub oob_inline: bool,
}

impl Default for SocketOptions15 {
    fn default() -> Self {
        Self {
            reuse_addr: false,
            reuse_port: false,
            keepalive: false,
            nodelay: false,
            recv_buffer: 65_536,
            send_buffer: 65_536,
            linger: None,
            broadcast: false,
            multicast_ttl: 1,
            oob_inline: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SocketKind15 {
    Stream,
    Datagram,
    Listener,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SocketError15 {
    UnknownSocket(u32),
    BufferOutOfRange(u32),
    NodelayOnDatagram,
    LingerOutOfRange(u32),
    NotAListener(u32),
}

const MIN_BUFFER_15: u32 = 1024;
const MAX_BUFFER_15: u32 = 16 * 1024 * 1024;
const MAX_LINGER_15: u32 = 3600;

#[derive(Debug, Clone)]
struct Socket15 {
    kind: SocketKind15,
    options: SocketOptions15,
    close_on_exec: bool,
    /// Descriptor ids aliasing this open file description.
    aliases: HashSet<u32>,
}

/// Socket options with Darwin inheritance rules. `accept`
/// copies the listener's options into a new socket, except
/// the listening-only reuse flags, which the accepted socket
/// starts without; the accepted socket is a stream socket and
/// later option changes on either side stay separate. `dup`
/// and `fork` alias the same open file description, so an
/// option set through one descriptor is visible through the
/// other. `exec` closes close-on-exec descriptors and leaves
/// the survivors' options untouched. Buffer sizes clamp to
/// the kernel range and round up to a 1024-byte multiple;
/// TCP_NODELAY applies to stream sockets only.
#[derive(Debug, Default)]
pub struct Sockets15 {
    sockets: HashMap<u32, Socket15>,
    next_fd: u32,
}

impl Sockets15 {
    pub fn new15() -> Self {
        Self::default()
    }

    fn fresh_fd15(&mut self) -> u32 {
        self.next_fd += 1;
        self.next_fd
    }

    pub fn socket15(&mut self, kind: SocketKind15) -> u32 {
        let fd = self.fresh_fd15();
        self.sockets.insert(
            fd,
            Socket15 {
                kind,
                options: SocketOptions15::default(),
                close_on_exec: false,
                aliases: HashSet::from([fd]),
            },
        );
        fd
    }

    fn clamp_buffer15(size: u32) -> Result<u32, SocketError15> {
        if size == 0 || size > MAX_BUFFER_15 {
            return Err(SocketError15::BufferOutOfRange(size));
        }
        let clamped = size.max(MIN_BUFFER_15);
        Ok(clamped.div_ceil(1024) * 1024)
    }

    pub fn set_options15(
        &mut self,
        fd: u32,
        options: SocketOptions15,
    ) -> Result<SocketOptions15, SocketError15> {
        let socket = self
            .sockets
            .get_mut(&fd)
            .ok_or(SocketError15::UnknownSocket(fd))?;
        if options.nodelay && socket.kind == SocketKind15::Datagram {
            return Err(SocketError15::NodelayOnDatagram);
        }
        if let Some(linger) = options.linger {
            if linger > MAX_LINGER_15 {
                return Err(SocketError15::LingerOutOfRange(linger));
            }
        }
        let mut stored = options;
        stored.recv_buffer = Self::clamp_buffer15(stored.recv_buffer)?;
        stored.send_buffer = Self::clamp_buffer15(stored.send_buffer)?;
        socket.options = stored.clone();
        Ok(stored)
    }

    pub fn options15(&self, fd: u32) -> Option<&SocketOptions15> {
        self.sockets.get(&fd).map(|s| &s.options)
    }

    pub fn kind15(&self, fd: u32) -> Option<SocketKind15> {
        self.sockets.get(&fd).map(|s| s.kind)
    }

    /// Accept a connection: the new stream socket inherits
    /// the listener's options except reuse_addr and
    /// reuse_port, which belong to the listening socket.
    pub fn accept15(&mut self, listener: u32) -> Result<u32, SocketError15> {
        let (options, close_on_exec) = {
            let socket = self
                .sockets
                .get(&listener)
                .ok_or(SocketError15::UnknownSocket(listener))?;
            if socket.kind != SocketKind15::Listener {
                return Err(SocketError15::NotAListener(listener));
            }
            let mut options = socket.options.clone();
            options.reuse_addr = false;
            options.reuse_port = false;
            (options, socket.close_on_exec)
        };
        let fd = self.fresh_fd15();
        self.sockets.insert(
            fd,
            Socket15 {
                kind: SocketKind15::Stream,
                options,
                close_on_exec,
                aliases: HashSet::from([fd]),
            },
        );
        Ok(fd)
    }

    /// Duplicate a descriptor: the new descriptor aliases the
    /// same open file description, so option changes are
    /// shared. The alias starts without close-on-exec.
    pub fn dup15(&mut self, fd: u32) -> Result<u32, SocketError15> {
        let (kind, options) = {
            let socket = self
                .sockets
                .get(&fd)
                .ok_or(SocketError15::UnknownSocket(fd))?;
            (socket.kind, socket.options.clone())
        };
        let new_fd = self.fresh_fd15();
        // Point every existing alias at the shared state by
        // copying options into the new entry and recording the
        // alias set on both sides.
        let mut aliases: HashSet<u32> = self
            .sockets
            .get(&fd)
            .map(|s| s.aliases.clone())
            .unwrap_or_default();
        aliases.insert(new_fd);
        for alias in &aliases {
            if let Some(socket) = self.sockets.get_mut(alias) {
                socket.aliases = aliases.clone();
            }
        }
        self.sockets.insert(
            new_fd,
            Socket15 {
                kind,
                options,
                close_on_exec: false,
                aliases,
            },
        );
        Ok(new_fd)
    }

    /// Set an option through any alias: every alias of the
    /// same open file description sees the change.
    pub fn set_options_shared15(
        &mut self,
        fd: u32,
        options: SocketOptions15,
    ) -> Result<SocketOptions15, SocketError15> {
        let stored = self.set_options15(fd, options)?;
        let aliases: Vec<u32> = self
            .sockets
            .get(&fd)
            .map(|s| s.aliases.iter().copied().collect())
            .unwrap_or_default();
        for alias in aliases {
            if alias != fd {
                if let Some(socket) = self.sockets.get_mut(&alias) {
                    socket.options = stored.clone();
                }
            }
        }
        Ok(stored)
    }

    pub fn set_close_on_exec15(&mut self, fd: u32, value: bool) -> bool {
        match self.sockets.get_mut(&fd) {
            Some(socket) => {
                socket.close_on_exec = value;
                true
            }
            None => false,
        }
    }

    /// Exec: close-on-exec descriptors close; survivors keep
    /// their options. Returns the closed descriptors.
    pub fn exec15(&mut self) -> Vec<u32> {
        let closed: Vec<u32> = self
            .sockets
            .iter()
            .filter(|(_, s)| s.close_on_exec)
            .map(|(fd, _)| *fd)
            .collect();
        for fd in &closed {
            self.sockets.remove(fd);
        }
        let mut closed = closed;
        closed.sort_unstable();
        closed
    }

    pub fn close15(&mut self, fd: u32) -> bool {
        self.sockets.remove(&fd).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg15(id: u64, bytes: u32, urgent: bool) -> Message15 {
        Message15 {
            id,
            bytes,
            urgent,
            reply_port: None,
        }
    }

    #[test]
    fn queue_limit_parks_sender_until_receive() {
        let mut queues = MachQueues15::new15();
        queues.create_port15(1, 2, 10_000, 1_000);
        assert_eq!(queues.send15(1, 7, msg15(1, 100, false), 0, 100), SendOutcome15::Queued);
        assert_eq!(queues.send15(1, 7, msg15(2, 100, false), 0, 100), SendOutcome15::Queued);
        assert_eq!(queues.send15(1, 8, msg15(3, 100, false), 0, 100), SendOutcome15::Waiting);
        let (message, events) = queues.receive15(1).unwrap();
        assert_eq!(message.id, 1);
        assert_eq!(
            events,
            vec![QueueEvent15::Admitted {
                port: 1,
                sender: 8,
                message_id: 3
            }]
        );
        assert_eq!(queues.depth15(1), Some(2));
        assert_eq!(queues.stats.admitted_after_wait, 1);
    }

    #[test]
    fn urgent_bypasses_count_limit_and_jumps_queue() {
        let mut queues = MachQueues15::new15();
        queues.create_port15(1, 1, 10_000, 1_000);
        queues.send15(1, 7, msg15(1, 100, false), 0, 0);
        assert_eq!(
            queues.send15(1, 7, msg15(2, 100, true), 0, 0),
            SendOutcome15::Queued
        );
        assert_eq!(queues.depth15(1), Some(2));
        let (first, _) = queues.receive15(1).unwrap();
        assert_eq!(first.id, 2);
        let (second, _) = queues.receive15(1).unwrap();
        assert_eq!(second.id, 1);
        assert_eq!(queues.stats.urgent_queued, 1);
    }

    #[test]
    fn byte_limit_and_message_size_refuse() {
        let mut queues = MachQueues15::new15();
        queues.create_port15(1, 10, 250, 200);
        assert_eq!(
            queues.send15(1, 7, msg15(1, 201, false), 0, 100),
            SendOutcome15::MessageTooLarge
        );
        queues.send15(1, 7, msg15(2, 200, false), 0, 100);
        assert_eq!(
            queues.send15(1, 7, msg15(3, 100, false), 0, 0),
            SendOutcome15::TimedOut
        );
        assert_eq!(queues.queued_bytes15(1), Some(200));
    }

    #[test]
    fn parked_sender_times_out_on_clock_advance() {
        let mut queues = MachQueues15::new15();
        queues.create_port15(1, 1, 10_000, 1_000);
        queues.send15(1, 7, msg15(1, 10, false), 0, 0);
        queues.send15(1, 8, msg15(2, 10, false), 0, 50);
        queues.send15(1, 9, msg15(3, 10, false), 0, 30);
        let events = queues.advance_time15(40);
        assert_eq!(
            events,
            vec![QueueEvent15::SendTimedOut {
                port: 1,
                sender: 9,
                message_id: 3
            }]
        );
        assert_eq!(queues.waiter_count15(1), Some(1));
        assert_eq!(queues.stats.timed_out, 1);
    }

    #[test]
    fn will_notify_fires_once_when_space_frees() {
        let mut queues = MachQueues15::new15();
        queues.create_port15(1, 1, 10_000, 1_000);
        queues.send15(1, 7, msg15(1, 10, false), 0, 0);
        assert!(queues.will_notify15(1, 42));
        let (_, events) = queues.receive15(1).unwrap();
        assert_eq!(events, vec![QueueEvent15::SpaceAvailable { port: 1, waiter: 42 }]);
        queues.send15(1, 7, msg15(2, 10, false), 0, 0);
        let (_, events) = queues.receive15(1).unwrap();
        assert!(events.is_empty());
        assert_eq!(queues.stats.space_notifications, 1);
    }

    #[test]
    fn lowering_qlimit_drops_nothing() {
        let mut queues = MachQueues15::new15();
        queues.create_port15(1, 3, 10_000, 1_000);
        for id in 1..=3 {
            queues.send15(1, 7, msg15(id, 10, false), 0, 0);
        }
        assert!(queues.set_qlimit15(1, 1));
        assert_eq!(queues.depth15(1), Some(3));
        assert_eq!(
            queues.send15(1, 7, msg15(4, 10, false), 0, 0),
            SendOutcome15::TimedOut
        );
        queues.receive15(1).unwrap();
        queues.receive15(1).unwrap();
        // Depth is still 1, at the lowered limit: one more
        // receive before a send fits again.
        queues.receive15(1).unwrap();
        assert_eq!(
            queues.send15(1, 7, msg15(4, 10, false), 0, 0),
            SendOutcome15::Queued
        );
    }

    #[test]
    fn destroy_receiver_discards_and_fails_waiters() {
        let mut queues = MachQueues15::new15();
        queues.create_port15(1, 1, 10_000, 1_000);
        queues.send15(1, 7, msg15(1, 10, false), 0, 0);
        queues.send15(1, 8, msg15(2, 10, false), 0, 100);
        let events = queues.destroy_receiver15(1);
        assert_eq!(events.len(), 1);
        assert_eq!(queues.depth15(1), Some(0));
        assert_eq!(queues.stats.discarded_on_destroy, 1);
        assert_eq!(
            queues.send15(1, 7, msg15(3, 10, false), 0, 0),
            SendOutcome15::NoReceiver
        );
        assert_eq!(
            queues.send15(99, 7, msg15(3, 10, false), 0, 0),
            SendOutcome15::UnknownPort
        );
    }

    fn region15(base: u64, backing: Backing15) -> Region15 {
        Region15 {
            base,
            size: PAGE_SIZE_15 * 4,
            read: true,
            write: true,
            exec: false,
            max_write: true,
            backing,
        }
    }

    #[test]
    fn anonymous_fault_zero_fills_then_resident() {
        let mut vm = VmFaults15::new15();
        vm.add_region15(region15(0x10000, Backing15::Anonymous)).unwrap();
        assert_eq!(vm.fault15(0x10010, Access15::Write), FaultOutcome15::ZeroFilled);
        assert!(vm.is_dirty15(0x10010));
        assert_eq!(vm.fault15(0x10010, Access15::Read), FaultOutcome15::Resident);
        assert_eq!(vm.stats.zero_fills, 1);
        assert_eq!(vm.stats.resident_hits, 1);
    }

    #[test]
    fn file_fault_pages_in_at_file_offset() {
        let mut vm = VmFaults15::new15();
        vm.add_region15(region15(0x20000, Backing15::File { file_offset: 8192 }))
            .unwrap();
        assert_eq!(
            vm.fault15(0x21000, Access15::Read),
            FaultOutcome15::PagedIn { file_offset: 8192 + 4096 }
        );
        assert!(!vm.is_dirty15(0x21000));
    }

    #[test]
    fn cow_reads_share_and_first_write_copies() {
        let mut vm = VmFaults15::new15();
        vm.add_region15(region15(0x30000, Backing15::CopyOnWrite { object: 5 }))
            .unwrap();
        assert!(matches!(
            vm.fault15(0x30000, Access15::Read),
            FaultOutcome15::PagedIn { .. }
        ));
        assert_eq!(vm.fault15(0x30000, Access15::Read), FaultOutcome15::Resident);
        assert_eq!(vm.fault15(0x30000, Access15::Write), FaultOutcome15::CopiedPrivate);
        assert_eq!(vm.fault15(0x30000, Access15::Write), FaultOutcome15::Resident);
        assert_eq!(vm.stats.cow_copies, 1);
        // A direct first write copies without a prior read.
        assert_eq!(vm.fault15(0x31000, Access15::Write), FaultOutcome15::CopiedPrivate);
        assert_eq!(vm.stats.cow_copies, 2);
    }

    #[test]
    fn protection_fault_beats_residency() {
        let mut vm = VmFaults15::new15();
        let mut region = region15(0x40000, Backing15::File { file_offset: 0 });
        region.write = false;
        vm.add_region15(region).unwrap();
        vm.fault15(0x40000, Access15::Read);
        assert_eq!(vm.fault15(0x40000, Access15::Write), FaultOutcome15::ProtectionFault);
        assert_eq!(vm.fault15(0x40000, Access15::Execute), FaultOutcome15::ProtectionFault);
        assert_eq!(vm.stats.protection_faults, 2);
    }

    #[test]
    fn guard_invalid_and_wx_paths() {
        let mut vm = VmFaults15::new15();
        vm.add_region15(region15(0x50000, Backing15::Guard)).unwrap();
        assert_eq!(vm.fault15(0x50000, Access15::Read), FaultOutcome15::GuardFault);
        assert_eq!(vm.fault15(0x90000, Access15::Read), FaultOutcome15::InvalidAddress);
        let mut wx = region15(0x60000, Backing15::Anonymous);
        wx.exec = true;
        assert!(vm.add_region15(wx).is_err());
        assert!(vm.add_region15(region15(0x50000, Backing15::Anonymous)).is_err());
    }

    #[test]
    fn compressed_and_swapped_pages_return() {
        let mut vm = VmFaults15::new15();
        vm.add_region15(region15(0x70000, Backing15::Anonymous)).unwrap();
        vm.fault15(0x70000, Access15::Write);
        vm.fault15(0x71000, Access15::Write);
        assert!(vm.page_out15(0x70000, false));
        assert!(vm.page_out15(0x71000, true));
        assert_eq!(vm.fault15(0x70000, Access15::Read), FaultOutcome15::Decompressed);
        assert_eq!(vm.fault15(0x71000, Access15::Read), FaultOutcome15::SwappedIn);
        assert_eq!(vm.stats.decompressions, 1);
        assert_eq!(vm.stats.swap_ins, 1);
        assert!(!vm.page_out15(0x72000, false));
    }

    #[test]
    fn stack_grows_into_guard_page_until_minimum() {
        let mut vm = VmFaults15::new15();
        let mut stack = region15(0x80000, Backing15::Stack { min_base: 0x7e000 });
        stack.size = PAGE_SIZE_15;
        vm.add_region15(stack).unwrap();
        assert_eq!(
            vm.fault15(0x7f000, Access15::Write),
            FaultOutcome15::StackGrown { new_base: 0x7f000 }
        );
        assert_eq!(
            vm.fault15(0x7e000, Access15::Write),
            FaultOutcome15::StackGrown { new_base: 0x7e000 }
        );
        assert_eq!(vm.fault15(0x7d000, Access15::Write), FaultOutcome15::StackOverflow);
        assert_eq!(vm.stats.stack_growths, 2);
    }

    #[test]
    fn prefault_collects_per_page_outcomes() {
        let mut vm = VmFaults15::new15();
        vm.add_region15(region15(0xa0000, Backing15::Anonymous)).unwrap();
        let outcomes = vm.prefault15(0xa0000, PAGE_SIZE_15 * 3, Access15::Read);
        assert_eq!(outcomes.len(), 3);
        assert!(outcomes.iter().all(|(_, o)| *o == FaultOutcome15::ZeroFilled));
        let again = vm.prefault15(0xa0000, PAGE_SIZE_15 * 3, Access15::Read);
        assert!(again.iter().all(|(_, o)| *o == FaultOutcome15::Resident));
        assert!(vm.dirty_pages15().is_empty());
    }

    fn thread15(id: u32, prio: i32, policy: Policy15) -> Thread15 {
        Thread15 {
            id,
            base_priority: prio,
            policy,
            quantum_ms: 10,
            runnable: true,
        }
    }

    #[test]
    fn scheduler_picks_highest_priority() {
        let mut sched = Scheduler15::new15(1000);
        sched.add_thread15(thread15(1, 10, Policy15::FixedPriority));
        sched.add_thread15(thread15(2, 20, Policy15::FixedPriority));
        assert_eq!(sched.tick15(10), Some(2));
        assert_eq!(sched.tick15(10), Some(2));
        sched.set_runnable15(2, false);
        assert_eq!(sched.tick15(10), Some(1));
        sched.set_runnable15(1, false);
        assert_eq!(sched.tick15(10), None);
    }

    #[test]
    fn timeshare_decays_and_recovers() {
        let mut sched = Scheduler15::new15(10_000);
        sched.add_thread15(thread15(1, 20, Policy15::Timeshare));
        sched.add_thread15(thread15(2, 19, Policy15::FixedPriority));
        // Thread 1 runs two quanta: decay 2 -> effective 18 < 19.
        assert_eq!(sched.tick15(10), Some(1));
        assert_eq!(sched.tick15(10), Some(1));
        assert_eq!(sched.effective_priority15(1), Some(18));
        assert_eq!(sched.tick15(10), Some(2));
        // Thread 1 waited one quantum and recovers one point.
        assert_eq!(sched.effective_priority15(1), Some(19));
    }

    #[test]
    fn round_robin_rotates_among_equals() {
        let mut sched = Scheduler15::new15(10_000);
        sched.add_thread15(thread15(1, 10, Policy15::RoundRobin));
        sched.add_thread15(thread15(2, 10, Policy15::RoundRobin));
        sched.add_thread15(thread15(3, 10, Policy15::RoundRobin));
        let order: Vec<u32> = (0..3).map(|_| sched.tick15(10).unwrap()).collect();
        assert_eq!(order, vec![1, 2, 3]);
        assert_eq!(sched.cpu_used15(1), Some(10));
    }

    #[test]
    fn priority_inheritance_boosts_owner_until_release() {
        let mut sched = Scheduler15::new15(10_000);
        sched.add_thread15(thread15(1, 5, Policy15::FixedPriority));
        sched.add_thread15(thread15(2, 30, Policy15::FixedPriority));
        sched.add_thread15(thread15(3, 10, Policy15::FixedPriority));
        assert!(sched.lock15(9, 1));
        assert!(!sched.lock15(9, 2));
        assert_eq!(sched.effective_priority15(1), Some(30));
        assert_eq!(sched.tick15(10), Some(1));
        assert_eq!(sched.unlock15(9, 1), Some(2));
        assert_eq!(sched.owner15(9), Some(2));
        assert_eq!(sched.effective_priority15(1), Some(5));
        assert!(sched.stats.inheritance_boosts >= 1);
    }

    #[test]
    fn unlock_hands_off_to_highest_priority_waiter() {
        let mut sched = Scheduler15::new15(10_000);
        sched.add_thread15(thread15(1, 5, Policy15::FixedPriority));
        sched.add_thread15(thread15(2, 8, Policy15::FixedPriority));
        sched.add_thread15(thread15(3, 12, Policy15::FixedPriority));
        sched.lock15(4, 1);
        sched.lock15(4, 2);
        sched.lock15(4, 3);
        assert_eq!(sched.unlock15(4, 1), Some(3));
        assert_eq!(sched.unlock15(4, 3), Some(2));
        assert_eq!(sched.unlock15(4, 2), None);
        assert_eq!(sched.unlock15(4, 2), None);
    }

    #[test]
    fn aging_boosts_starved_thread() {
        let mut sched = Scheduler15::new15(30);
        sched.add_thread15(thread15(1, 10, Policy15::FixedPriority));
        sched.add_thread15(thread15(2, 11, Policy15::FixedPriority));
        // Thread 1 waits 30 ms across three ticks and gains a
        // boost, tying thread 2 and winning on wait time.
        assert_eq!(sched.tick15(10), Some(2));
        assert_eq!(sched.tick15(10), Some(2));
        assert_eq!(sched.tick15(10), Some(2));
        assert_eq!(sched.tick15(10), Some(1));
        assert_eq!(sched.stats.aging_boosts, 1);
    }

    #[test]
    fn accept_inherits_options_except_reuse_flags() {
        let mut sockets = Sockets15::new15();
        let listener = sockets.socket15(SocketKind15::Listener);
        let mut options = SocketOptions15::default();
        options.reuse_addr = true;
        options.reuse_port = true;
        options.keepalive = true;
        options.nodelay = true;
        options.recv_buffer = 4096;
        sockets.set_options15(listener, options).unwrap();
        let accepted = sockets.accept15(listener).unwrap();
        let inherited = sockets.options15(accepted).unwrap();
        assert!(!inherited.reuse_addr);
        assert!(!inherited.reuse_port);
        assert!(inherited.keepalive);
        assert!(inherited.nodelay);
        assert_eq!(inherited.recv_buffer, 4096);
        assert_eq!(sockets.kind15(accepted), Some(SocketKind15::Stream));
        // Later changes stay separate.
        let mut changed = inherited.clone();
        changed.keepalive = false;
        sockets.set_options15(accepted, changed).unwrap();
        assert!(sockets.options15(listener).unwrap().keepalive);
    }

    #[test]
    fn dup_aliases_share_option_changes() {
        let mut sockets = Sockets15::new15();
        let fd = sockets.socket15(SocketKind15::Stream);
        let alias = sockets.dup15(fd).unwrap();
        let mut options = SocketOptions15::default();
        options.nodelay = true;
        sockets.set_options_shared15(alias, options).unwrap();
        assert!(sockets.options15(fd).unwrap().nodelay);
        assert!(sockets.options15(alias).unwrap().nodelay);
        assert!(sockets.dup15(999).is_err());
    }

    #[test]
    fn option_validation_and_buffer_clamping() {
        let mut sockets = Sockets15::new15();
        let datagram = sockets.socket15(SocketKind15::Datagram);
        let mut options = SocketOptions15::default();
        options.nodelay = true;
        assert_eq!(
            sockets.set_options15(datagram, options.clone()),
            Err(SocketError15::NodelayOnDatagram)
        );
        options.nodelay = false;
        options.recv_buffer = 1500;
        let stored = sockets.set_options15(datagram, options.clone()).unwrap();
        assert_eq!(stored.recv_buffer, 2048);
        options.recv_buffer = 0;
        assert!(matches!(
            sockets.set_options15(datagram, options.clone()),
            Err(SocketError15::BufferOutOfRange(0))
        ));
        options.recv_buffer = 4096;
        options.linger = Some(99_999);
        assert!(matches!(
            sockets.set_options15(datagram, options),
            Err(SocketError15::LingerOutOfRange(_))
        ));
        assert_eq!(
            sockets.accept15(datagram),
            Err(SocketError15::NotAListener(datagram))
        );
    }

    #[test]
    fn exec_closes_close_on_exec_only() {
        let mut sockets = Sockets15::new15();
        let keep = sockets.socket15(SocketKind15::Stream);
        let drop_fd = sockets.socket15(SocketKind15::Stream);
        let mut options = SocketOptions15::default();
        options.keepalive = true;
        sockets.set_options15(keep, options).unwrap();
        assert!(sockets.set_close_on_exec15(drop_fd, true));
        assert_eq!(sockets.exec15(), vec![drop_fd]);
        assert!(sockets.options15(drop_fd).is_none());
        assert!(sockets.options15(keep).unwrap().keepalive);
        assert!(sockets.close15(keep));
        assert!(!sockets.close15(keep));
    }
}
