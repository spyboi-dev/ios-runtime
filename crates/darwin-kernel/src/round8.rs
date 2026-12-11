//! Darwin round 8 (Milestone 90): kevent64 extended event
//! delivery, coalition accounting, workq thread requests, and
//! sandbox profile evaluation over container paths.
//!
//! Syscall numbers are the xnu-8796 `bsd/kern/syscalls.master`
//! values read live this milestone: `workq_open` 367,
//! `workq_kernreturn` 368, `kevent64` 369, `coalition` 458,
//! `coalition_info` 459, `coalition_ledger` 532. The
//! `KEVENT_FLAG_*` values and the `kevent64_s` layout are the
//! `sys/event.h` definitions (the struct sits outside the
//! `pack(4)` region, so it encodes at natural alignment: 48
//! bytes). Coalition create flags, roles, task roles, sort
//! orders, operation and flavor numbers are the
//! `mach/coalition.h` definitions. Workq operation numbers
//! are the `workqueue_syscalls.h` `WQOPS_*` values; thread
//! request states, flags, the constrained factor 5, and the
//! 512-thread ceiling are the `workqueue_internal.h`
//! definitions.
//!
//! Waits never block: `kevent64_8` polls at a caller-supplied
//! instant, exactly like round 7's `poll7`. Coalition and
//! workq state advance on caller-supplied clocks and explicit
//! task/thread events; nothing here spawns a real thread.

use std::collections::HashMap;

use crate::events::{Kevent, EV_ADD, EV_DELETE};
use crate::round7::FilterBatch7;
use crate::DarwinError;

const EINVAL: i32 = 22;
const EBUSY: i32 = 16;
const ESRCH: i32 = 3;

fn errno(call: &'static str, errno: i32) -> DarwinError {
    DarwinError::SystemCall { call, errno }
}

// ---------------------------------------------------------------
// kevent64 (369)
// ---------------------------------------------------------------

pub const KEVENT_FLAG_NONE8: u32 = 0x000000;
pub const KEVENT_FLAG_IMMEDIATE8: u32 = 0x000001;
pub const KEVENT_FLAG_ERROR_EVENTS8: u32 = 0x000002;
pub const KEVENT_FLAG_STACK_DATA8: u32 = 0x000008;
pub const KEVENT_FLAG_WORKQ8: u32 = 0x000020;
pub const KEVENT_FLAG_WORKLOOP8: u32 = 0x000400;
pub const KEVENT_FLAG_DYNAMIC_KQ_MUST_EXIST8: u32 = 0x020000;
pub const KEVENT_FLAG_DYNAMIC_KQ_MUST_NOT_EXIST8: u32 = 0x040000;
/// `KEVENT_FLAG_USER`: every flag a user `kevent64` call may
/// pass. Anything outside is `EINVAL`.
pub const KEVENT_FLAG_USER8: u32 = KEVENT_FLAG_IMMEDIATE8
    | KEVENT_FLAG_ERROR_EVENTS8
    | KEVENT_FLAG_STACK_DATA8
    | KEVENT_FLAG_WORKQ8
    | KEVENT_FLAG_WORKLOOP8
    | KEVENT_FLAG_DYNAMIC_KQ_MUST_EXIST8
    | KEVENT_FLAG_DYNAMIC_KQ_MUST_NOT_EXIST8;

/// `struct kevent64_s`: the plain `kevent` fields plus the
/// two filter-specific extension words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kevent64 {
    pub ident: u64,
    pub filter: i16,
    pub flags: u16,
    pub fflags: u32,
    pub data: i64,
    pub udata: u64,
    pub ext: [u64; 2],
}

impl Kevent64 {
    pub fn new(ident: u64, filter: i16, flags: u16) -> Self {
        Self {
            ident,
            filter,
            flags,
            fflags: 0,
            data: 0,
            udata: 0,
            ext: [0, 0],
        }
    }

    pub fn to_kevent(&self) -> Kevent {
        Kevent {
            ident: self.ident,
            filter: self.filter,
            flags: self.flags,
            fflags: self.fflags,
            data: self.data,
            udata: self.udata,
        }
    }

    pub fn from_kevent(k: &Kevent, ext: [u64; 2]) -> Self {
        Self {
            ident: k.ident,
            filter: k.filter,
            flags: k.flags,
            fflags: k.fflags,
            data: k.data,
            udata: k.udata,
            ext,
        }
    }

    /// Encode at the `kevent64_s` natural-alignment layout:
    /// ident@0, filter@8, flags@10, fflags@12, data@16,
    /// udata@24, ext@32; 48 bytes, little-endian.
    pub fn encode8(&self) -> [u8; 48] {
        let mut out = [0u8; 48];
        out[0..8].copy_from_slice(&self.ident.to_le_bytes());
        out[8..10].copy_from_slice(&self.filter.to_le_bytes());
        out[10..12].copy_from_slice(&self.flags.to_le_bytes());
        out[12..16].copy_from_slice(&self.fflags.to_le_bytes());
        out[16..24].copy_from_slice(&self.data.to_le_bytes());
        out[24..32].copy_from_slice(&self.udata.to_le_bytes());
        out[32..40].copy_from_slice(&self.ext[0].to_le_bytes());
        out[40..48].copy_from_slice(&self.ext[1].to_le_bytes());
        out
    }

    pub fn decode8(bytes: &[u8]) -> Result<Self, DarwinError> {
        if bytes.len() < 48 {
            return Err(errno("kevent64", EINVAL));
        }
        let u64_at = |o: usize| u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
        Ok(Self {
            ident: u64_at(0),
            filter: i16::from_le_bytes(bytes[8..10].try_into().unwrap()),
            flags: u16::from_le_bytes(bytes[10..12].try_into().unwrap()),
            fflags: u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
            data: u64_at(16) as i64,
            udata: u64_at(24),
            ext: [u64_at(32), u64_at(40)],
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Kevent64Stats8 {
    pub calls: u64,
    pub delivered: u64,
    pub error_only_returns: u64,
    pub immediate_polls: u64,
    pub stack_data_returns: u64,
    pub flag_refusals: u64,
}

/// The `kevent64` layer over round 7's filter batch. The
/// `ext` words a changelist registers ride with the knote
/// and come back on every event that knote delivers.
pub struct Kevent64Batch8 {
    batch: FilterBatch7,
    exts: HashMap<(u64, i16), [u64; 2]>,
    stats: Kevent64Stats8,
}

impl Kevent64Batch8 {
    pub fn new() -> Self {
        Self {
            batch: FilterBatch7::new(),
            exts: HashMap::new(),
            stats: Kevent64Stats8::default(),
        }
    }

    pub fn stats(&self) -> Kevent64Stats8 {
        self.stats
    }

    pub fn batch(&mut self) -> &mut FilterBatch7 {
        &mut self.batch
    }

    pub fn ext_of(&self, ident: u64, filter: i16) -> Option<[u64; 2]> {
        self.exts.get(&(ident, filter)).copied()
    }

    /// One `kevent64` call: apply `changes`, then deliver
    /// events ready at `now_ns`, at most `nevents` of them.
    ///
    /// Flag rules from `sys/event.h`: bits outside
    /// `KEVENT_FLAG_USER` are `EINVAL`, and
    /// `DYNAMIC_KQ_MUST_EXIST` together with
    /// `DYNAMIC_KQ_MUST_NOT_EXIST` is `EINVAL`.
    /// `ERROR_EVENTS` returns only the changelist's
    /// error/receipt entries and skips event delivery.
    /// `IMMEDIATE` polls once and ignores any timeout (the
    /// model never blocks either way; the stat records the
    /// poll). `STACK_DATA` writes events in reverse order,
    /// as a downward-growing stack buffer would.
    /// Changelist entries always precede delivered events,
    /// and the `nevents` cap applies to the combined output
    /// with entries first.
    pub fn kevent64_8(
        &mut self,
        changes: &[Kevent64],
        nevents: usize,
        flags: u32,
        now_ns: u64,
        readable: &dyn Fn(u64) -> bool,
        writable: &dyn Fn(u64) -> bool,
    ) -> Result<Vec<Kevent64>, DarwinError> {
        if flags & !KEVENT_FLAG_USER8 != 0
            || (flags & KEVENT_FLAG_DYNAMIC_KQ_MUST_EXIST8 != 0
                && flags & KEVENT_FLAG_DYNAMIC_KQ_MUST_NOT_EXIST8 != 0)
        {
            self.stats.flag_refusals += 1;
            return Err(errno("kevent64", EINVAL));
        }
        self.stats.calls += 1;

        for change in changes {
            if change.flags & EV_ADD != 0 {
                self.exts.insert((change.ident, change.filter), change.ext);
            }
            if change.flags & EV_DELETE != 0 {
                self.exts.remove(&(change.ident, change.filter));
            }
        }
        let plain: Vec<Kevent> = changes.iter().map(|c| c.to_kevent()).collect();
        let entries = self.batch.apply_changelist7(&plain, now_ns);
        let mut out: Vec<Kevent64> = entries
            .iter()
            .map(|e| Kevent64::from_kevent(e, self.ext_of(e.ident, e.filter).unwrap_or([0, 0])))
            .collect();

        if flags & KEVENT_FLAG_ERROR_EVENTS8 != 0 {
            self.stats.error_only_returns += 1;
            out.truncate(nevents);
            self.stats.delivered += out.len() as u64;
            return Ok(out);
        }
        if flags & KEVENT_FLAG_IMMEDIATE8 != 0 {
            self.stats.immediate_polls += 1;
        }
        let events = self.batch.poll7(now_ns, readable, writable);
        for event in &events {
            out.push(Kevent64::from_kevent(
                event,
                self.ext_of(event.ident, event.filter).unwrap_or([0, 0]),
            ));
        }
        out.truncate(nevents);
        if flags & KEVENT_FLAG_STACK_DATA8 != 0 {
            self.stats.stack_data_returns += 1;
            out.reverse();
        }
        self.stats.delivered += out.len() as u64;
        Ok(out)
    }
}

impl Default for Kevent64Batch8 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------
// Coalitions (458 / 459 / 532)
// ---------------------------------------------------------------

pub const COALITION_CREATE_FLAGS_MASK8: u32 = 0xFF3;
pub const COALITION_CREATE_FLAGS_PRIVILEGED8: u32 = 0x01;
pub const COALITION_CREATE_FLAGS_EFFICIENT8: u32 = 0x02;
pub const COALITION_CREATE_FLAGS_TYPE_MASK8: u32 = 0xF0;
pub const COALITION_CREATE_FLAGS_TYPE_SHIFT8: u32 = 4;
pub const COALITION_CREATE_FLAGS_ROLE_MASK8: u32 = 0xF00;
pub const COALITION_CREATE_FLAGS_ROLE_SHIFT8: u32 = 8;

pub const COALITION_ROLE_UNDEF8: u32 = 0;
pub const COALITION_ROLE_SYSTEM8: u32 = 1;
pub const COALITION_ROLE_BACKGROUND8: u32 = 2;
pub const COALITION_ROLE_ADAPTIVE8: u32 = 3;
pub const COALITION_ROLE_INTERACTIVE8: u32 = 4;

pub const COALITION_TYPE_RESOURCE8: u32 = 0;
pub const COALITION_TYPE_JETSAM8: u32 = 1;

pub const COALITION_TASKROLE_NONE8: i32 = -1;
pub const COALITION_TASKROLE_UNDEF8: i32 = 0;
pub const COALITION_TASKROLE_LEADER8: i32 = 1;
pub const COALITION_TASKROLE_XPC8: i32 = 2;
pub const COALITION_TASKROLE_EXT8: i32 = 3;

pub const COALITION_SORT_NOSORT8: i32 = 0;
pub const COALITION_SORT_DEFAULT8: i32 = 1;
pub const COALITION_SORT_MEM_ASC8: i32 = 2;
pub const COALITION_SORT_MEM_DEC8: i32 = 3;
pub const COALITION_SORT_USER_ASC8: i32 = 4;
pub const COALITION_SORT_USER_DEC8: i32 = 5;

pub const COALITION_OP_CREATE8: u32 = 1;
pub const COALITION_OP_TERMINATE8: u32 = 2;
pub const COALITION_OP_REAP8: u32 = 3;

pub const COALITION_INFO_RESOURCE_USAGE8: u32 = 1;
pub const COALITION_INFO_SET_NAME8: u32 = 2;
pub const COALITION_INFO_SET_EFFICIENCY8: u32 = 3;

pub const COALITION_LEDGER_SET_LOGICAL_WRITES_LIMIT8: u32 = 1;

pub const COALITION_NUM_THREAD_QOS_TYPES8: usize = 7;
pub const COALITION_ID_KERNEL8: u64 = 1;
/// Coalition names are capped; longer names are refused
/// rather than truncated.
pub const COALITION_NAME_MAX8: usize = 64;

/// `struct coalition_resource_usage`, field for field.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CoalitionUsage8 {
    pub tasks_started: u64,
    pub tasks_exited: u64,
    pub time_nonempty: u64,
    pub cpu_time: u64,
    pub interrupt_wakeups: u64,
    pub platform_idle_wakeups: u64,
    pub bytesread: u64,
    pub byteswritten: u64,
    pub gpu_time: u64,
    pub cpu_time_billed_to_me: u64,
    pub cpu_time_billed_to_others: u64,
    pub energy: u64,
    pub logical_immediate_writes: u64,
    pub logical_deferred_writes: u64,
    pub logical_invalidated_writes: u64,
    pub logical_metadata_writes: u64,
    pub logical_immediate_writes_to_external: u64,
    pub logical_deferred_writes_to_external: u64,
    pub logical_invalidated_writes_to_external: u64,
    pub logical_metadata_writes_to_external: u64,
    pub energy_billed_to_me: u64,
    pub energy_billed_to_others: u64,
    pub cpu_ptime: u64,
    pub cpu_time_eqos_len: u64,
    pub cpu_time_eqos: [u64; COALITION_NUM_THREAD_QOS_TYPES8],
    pub cpu_instructions: u64,
    pub cpu_cycles: u64,
    pub fs_metadata_writes: u64,
    pub pm_writes: u64,
    pub cpu_pinstructions: u64,
    pub cpu_pcycles: u64,
}

impl CoalitionUsage8 {
    pub fn logical_writes_total(&self) -> u64 {
        self.logical_immediate_writes
            + self.logical_deferred_writes
            + self.logical_invalidated_writes
            + self.logical_metadata_writes
            + self.logical_immediate_writes_to_external
            + self.logical_deferred_writes_to_external
            + self.logical_invalidated_writes_to_external
            + self.logical_metadata_writes_to_external
    }

    fn add(&mut self, d: &CoalitionUsage8) {
        self.tasks_started += d.tasks_started;
        self.tasks_exited += d.tasks_exited;
        self.time_nonempty += d.time_nonempty;
        self.cpu_time += d.cpu_time;
        self.interrupt_wakeups += d.interrupt_wakeups;
        self.platform_idle_wakeups += d.platform_idle_wakeups;
        self.bytesread += d.bytesread;
        self.byteswritten += d.byteswritten;
        self.gpu_time += d.gpu_time;
        self.cpu_time_billed_to_me += d.cpu_time_billed_to_me;
        self.cpu_time_billed_to_others += d.cpu_time_billed_to_others;
        self.energy += d.energy;
        self.logical_immediate_writes += d.logical_immediate_writes;
        self.logical_deferred_writes += d.logical_deferred_writes;
        self.logical_invalidated_writes += d.logical_invalidated_writes;
        self.logical_metadata_writes += d.logical_metadata_writes;
        self.logical_immediate_writes_to_external += d.logical_immediate_writes_to_external;
        self.logical_deferred_writes_to_external += d.logical_deferred_writes_to_external;
        self.logical_invalidated_writes_to_external += d.logical_invalidated_writes_to_external;
        self.logical_metadata_writes_to_external += d.logical_metadata_writes_to_external;
        self.energy_billed_to_me += d.energy_billed_to_me;
        self.energy_billed_to_others += d.energy_billed_to_others;
        self.cpu_ptime += d.cpu_ptime;
        for i in 0..COALITION_NUM_THREAD_QOS_TYPES8 {
            self.cpu_time_eqos[i] += d.cpu_time_eqos[i];
        }
        self.cpu_time_eqos_len = COALITION_NUM_THREAD_QOS_TYPES8 as u64;
        self.cpu_instructions += d.cpu_instructions;
        self.cpu_cycles += d.cpu_cycles;
        self.fs_metadata_writes += d.fs_metadata_writes;
        self.pm_writes += d.pm_writes;
        self.cpu_pinstructions += d.cpu_pinstructions;
        self.cpu_pcycles += d.cpu_pcycles;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoalitionMember8 {
    pub pid: i32,
    pub taskrole: i32,
    pub pages: u64,
    pub importance: i64,
    pub termination_pending: bool,
}

/// `struct procinfo_coalinfo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoalInfo8 {
    pub coalition_id: u64,
    pub coalition_type: u32,
    pub coalition_tasks: u32,
}

struct Coalition8 {
    id: u64,
    ctype: u32,
    role: u32,
    privileged: bool,
    efficient: bool,
    name: String,
    members: Vec<CoalitionMember8>,
    usage: CoalitionUsage8,
    terminating: bool,
    nonempty_since_ns: Option<u64>,
    logical_writes_limit: Option<i64>,
    writes_refused: u64,
}

/// The coalition table behind `coalition` (458),
/// `coalition_info` (459), and `coalition_ledger` (532).
/// Coalition 1 is the kernel coalition and always exists.
pub struct CoalitionSet8 {
    coalitions: HashMap<u64, Coalition8>,
    next_id: u64,
    now_ns: u64,
}

impl CoalitionSet8 {
    pub fn new() -> Self {
        let mut coalitions = HashMap::new();
        coalitions.insert(
            COALITION_ID_KERNEL8,
            Coalition8 {
                id: COALITION_ID_KERNEL8,
                ctype: COALITION_TYPE_RESOURCE8,
                role: COALITION_ROLE_SYSTEM8,
                privileged: true,
                efficient: false,
                name: "kernel".to_string(),
                members: Vec::new(),
                usage: CoalitionUsage8::default(),
                terminating: false,
                nonempty_since_ns: None,
                logical_writes_limit: None,
                writes_refused: 0,
            },
        );
        Self {
            coalitions,
            next_id: COALITION_ID_KERNEL8 + 1,
            now_ns: 0,
        }
    }

    fn get_mut(&mut self, cid: u64) -> Result<&mut Coalition8, DarwinError> {
        self.coalitions
            .get_mut(&cid)
            .ok_or_else(|| errno("coalition", ESRCH))
    }

    /// `COALITION_OP_CREATE`. Flags outside the create mask,
    /// a type past `COALITION_TYPE_MAX`, or a role past
    /// `COALITION_ROLE_INTERACTIVE` are `EINVAL`.
    pub fn create8(&mut self, flags: u32) -> Result<u64, DarwinError> {
        if flags & !COALITION_CREATE_FLAGS_MASK8 != 0 {
            return Err(errno("coalition", EINVAL));
        }
        let ctype = (flags & COALITION_CREATE_FLAGS_TYPE_MASK8)
            >> COALITION_CREATE_FLAGS_TYPE_SHIFT8;
        let role = (flags & COALITION_CREATE_FLAGS_ROLE_MASK8)
            >> COALITION_CREATE_FLAGS_ROLE_SHIFT8;
        if ctype > COALITION_TYPE_JETSAM8 || role > COALITION_ROLE_INTERACTIVE8 {
            return Err(errno("coalition", EINVAL));
        }
        let id = self.next_id;
        self.next_id += 1;
        self.coalitions.insert(
            id,
            Coalition8 {
                id,
                ctype,
                role,
                privileged: flags & COALITION_CREATE_FLAGS_PRIVILEGED8 != 0,
                efficient: flags & COALITION_CREATE_FLAGS_EFFICIENT8 != 0,
                name: String::new(),
                members: Vec::new(),
                usage: CoalitionUsage8::default(),
                terminating: false,
                nonempty_since_ns: None,
                logical_writes_limit: None,
                writes_refused: 0,
            },
        );
        Ok(id)
    }

    /// Join a task to a coalition with a task role. A pid
    /// already in the coalition is `EINVAL`; joining a
    /// terminating coalition is `EBUSY`.
    pub fn add_task8(
        &mut self,
        cid: u64,
        pid: i32,
        taskrole: i32,
        pages: u64,
        importance: i64,
    ) -> Result<(), DarwinError> {
        if !(COALITION_TASKROLE_UNDEF8..=COALITION_TASKROLE_EXT8).contains(&taskrole) {
            return Err(errno("coalition", EINVAL));
        }
        let now = self.now_ns;
        let coal = self.get_mut(cid)?;
        if coal.terminating {
            return Err(errno("coalition", EBUSY));
        }
        if coal.members.iter().any(|m| m.pid == pid) {
            return Err(errno("coalition", EINVAL));
        }
        if coal.members.is_empty() {
            coal.nonempty_since_ns = Some(now);
        }
        coal.members.push(CoalitionMember8 {
            pid,
            taskrole,
            pages,
            importance,
            termination_pending: false,
        });
        coal.usage.tasks_started += 1;
        Ok(())
    }

    /// A member task exited. Returns false when the pid was
    /// not a member.
    pub fn task_exit8(&mut self, cid: u64, pid: i32) -> Result<bool, DarwinError> {
        let now = self.now_ns;
        let coal = self.get_mut(cid)?;
        let before = coal.members.len();
        coal.members.retain(|m| m.pid != pid);
        if coal.members.len() == before {
            return Ok(false);
        }
        coal.usage.tasks_exited += 1;
        if coal.members.is_empty() {
            if let Some(since) = coal.nonempty_since_ns.take() {
                coal.usage.time_nonempty += now.saturating_sub(since);
            }
        }
        Ok(true)
    }

    /// `COALITION_OP_TERMINATE`: every member is marked for
    /// termination; the returned pids are the ones the
    /// caller must kill. The kernel coalition refuses.
    pub fn terminate8(&mut self, cid: u64) -> Result<Vec<i32>, DarwinError> {
        if cid == COALITION_ID_KERNEL8 {
            return Err(errno("coalition", EINVAL));
        }
        let coal = self.get_mut(cid)?;
        coal.terminating = true;
        let mut pids = Vec::new();
        for member in &mut coal.members {
            member.termination_pending = true;
            pids.push(member.pid);
        }
        Ok(pids)
    }

    /// `COALITION_OP_REAP`: frees the coalition once it is
    /// empty. Members still present are `EBUSY`; the id is
    /// never reused.
    pub fn reap8(&mut self, cid: u64) -> Result<(), DarwinError> {
        if cid == COALITION_ID_KERNEL8 {
            return Err(errno("coalition", EINVAL));
        }
        match self.coalitions.get(&cid) {
            None => Err(errno("coalition", ESRCH)),
            Some(coal) if !coal.members.is_empty() => Err(errno("coalition", EBUSY)),
            Some(_) => {
                self.coalitions.remove(&cid);
                Ok(())
            }
        }
    }

    /// Advance the accounting clock; `time_nonempty` accrues
    /// for coalitions that stay nonempty across the span.
    pub fn advance8(&mut self, now_ns: u64) {
        let delta = now_ns.saturating_sub(self.now_ns);
        self.now_ns = now_ns;
        for coal in self.coalitions.values_mut() {
            if coal.nonempty_since_ns.is_some() {
                coal.usage.time_nonempty += delta;
                coal.nonempty_since_ns = Some(now_ns);
            }
        }
    }

    /// Accumulate a usage delta (the ledger feed). Logical
    /// writes past a set limit are refused: the accepted
    /// part lands, the refused part is counted in
    /// `writes_refused8` and returned.
    pub fn record_usage8(
        &mut self,
        cid: u64,
        delta: &CoalitionUsage8,
    ) -> Result<u64, DarwinError> {
        let coal = self.get_mut(cid)?;
        let mut accepted = *delta;
        let mut refused = 0u64;
        if let Some(limit) = coal.logical_writes_limit {
            if limit >= 0 {
                let current = coal.usage.logical_writes_total();
                let incoming = delta.logical_writes_total();
                let room = (limit as u64).saturating_sub(current);
                if incoming > room {
                    refused = incoming - room;
                    // Refuse from the deferred buckets first,
                    // then immediate, metadata, invalidated.
                    let mut left = refused;
                    let mut cut = |field: &mut u64| {
                        let take = (*field).min(left);
                        *field -= take;
                        left -= take;
                    };
                    cut(&mut accepted.logical_deferred_writes);
                    cut(&mut accepted.logical_deferred_writes_to_external);
                    cut(&mut accepted.logical_immediate_writes);
                    cut(&mut accepted.logical_immediate_writes_to_external);
                    cut(&mut accepted.logical_metadata_writes);
                    cut(&mut accepted.logical_metadata_writes_to_external);
                    cut(&mut accepted.logical_invalidated_writes);
                    cut(&mut accepted.logical_invalidated_writes_to_external);
                }
            }
        }
        coal.writes_refused += refused;
        coal.usage.add(&accepted);
        Ok(refused)
    }

    pub fn writes_refused8(&self, cid: u64) -> Option<u64> {
        self.coalitions.get(&cid).map(|c| c.writes_refused)
    }

    /// `COALITION_INFO_RESOURCE_USAGE`.
    pub fn info_resource_usage8(&self, cid: u64) -> Result<CoalitionUsage8, DarwinError> {
        self.coalitions
            .get(&cid)
            .map(|c| c.usage)
            .ok_or_else(|| errno("coalition_info", ESRCH))
    }

    /// `COALITION_INFO_SET_NAME`.
    pub fn info_set_name8(&mut self, cid: u64, name: &str) -> Result<(), DarwinError> {
        if name.len() > COALITION_NAME_MAX8 {
            return Err(errno("coalition_info", EINVAL));
        }
        self.get_mut(cid)?.name = name.to_string();
        Ok(())
    }

    pub fn name8(&self, cid: u64) -> Option<&str> {
        self.coalitions.get(&cid).map(|c| c.name.as_str())
    }

    /// `COALITION_INFO_SET_EFFICIENCY`: only
    /// `COALITION_FLAGS_EFFICIENT` is a valid flag.
    pub fn info_set_efficiency8(&mut self, cid: u64, flags: u64) -> Result<(), DarwinError> {
        if flags & !0x1 != 0 {
            return Err(errno("coalition_info", EINVAL));
        }
        self.get_mut(cid)?.efficient = flags & 0x1 != 0;
        Ok(())
    }

    pub fn is_efficient8(&self, cid: u64) -> Option<bool> {
        self.coalitions.get(&cid).map(|c| c.efficient)
    }

    /// `COALITION_LEDGER_SET_LOGICAL_WRITES_LIMIT`. A
    /// negative limit clears the cap.
    pub fn ledger_set_writes_limit8(
        &mut self,
        cid: u64,
        limit: i64,
    ) -> Result<(), DarwinError> {
        self.get_mut(cid)?.logical_writes_limit = if limit < 0 { None } else { Some(limit) };
        Ok(())
    }

    pub fn leader8(&self, cid: u64) -> Option<i32> {
        self.coalitions.get(&cid).and_then(|c| {
            c.members
                .iter()
                .find(|m| m.taskrole == COALITION_TASKROLE_LEADER8)
                .map(|m| m.pid)
        })
    }

    pub fn task_count8(&self, cid: u64) -> Option<usize> {
        self.coalitions.get(&cid).map(|c| c.members.len())
    }

    /// Sum of member page counts, with the task count.
    pub fn page_count8(&self, cid: u64) -> Option<(u64, usize)> {
        self.coalitions.get(&cid).map(|c| {
            (
                c.members.iter().map(|m| m.pages).sum(),
                c.members.len(),
            )
        })
    }

    /// Member pids filtered by `rolemask` (bit per task
    /// role), ordered per `COALITION_SORT_*`: `DEFAULT` is
    /// descending page count, `MEM_ASC`/`MEM_DEC` order by
    /// pages, `USER_ASC`/`USER_DEC` by importance (least
    /// important first under `USER_ASC`, matching the
    /// jetsam kill order), `NOSORT` is join order. Ties
    /// break by pid so the order is total.
    pub fn pid_list8(
        &self,
        cid: u64,
        rolemask: u32,
        sort: i32,
    ) -> Result<Vec<i32>, DarwinError> {
        let coal = self
            .coalitions
            .get(&cid)
            .ok_or_else(|| errno("coalition", ESRCH))?;
        if !(COALITION_SORT_NOSORT8..=COALITION_SORT_USER_DEC8).contains(&sort) {
            return Err(errno("coalition", EINVAL));
        }
        let mut members: Vec<&CoalitionMember8> = coal
            .members
            .iter()
            .filter(|m| rolemask & (1u32 << m.taskrole) != 0)
            .collect();
        match sort {
            COALITION_SORT_NOSORT8 => {}
            COALITION_SORT_DEFAULT8 | COALITION_SORT_MEM_DEC8 => {
                members.sort_by(|a, b| b.pages.cmp(&a.pages).then(a.pid.cmp(&b.pid)));
            }
            COALITION_SORT_MEM_ASC8 => {
                members.sort_by(|a, b| a.pages.cmp(&b.pages).then(a.pid.cmp(&b.pid)));
            }
            COALITION_SORT_USER_ASC8 => {
                members.sort_by(|a, b| {
                    a.importance.cmp(&b.importance).then(a.pid.cmp(&b.pid))
                });
            }
            _ => {
                members.sort_by(|a, b| {
                    b.importance.cmp(&a.importance).then(a.pid.cmp(&b.pid))
                });
            }
        }
        Ok(members.iter().map(|m| m.pid).collect())
    }

    /// The libproc listing: coalitions of one type (or all
    /// when `ctype` is negative), in id order.
    pub fn list8(&self, ctype: i32) -> Vec<CoalInfo8> {
        let mut out: Vec<CoalInfo8> = self
            .coalitions
            .values()
            .filter(|c| ctype < 0 || c.ctype == ctype as u32)
            .map(|c| CoalInfo8 {
                coalition_id: c.id,
                coalition_type: c.ctype,
                coalition_tasks: c.members.len() as u32,
            })
            .collect();
        out.sort_by_key(|c| c.coalition_id);
        out
    }

    pub fn role8(&self, cid: u64) -> Option<u32> {
        self.coalitions.get(&cid).map(|c| c.role)
    }

    pub fn is_privileged8(&self, cid: u64) -> Option<bool> {
        self.coalitions.get(&cid).map(|c| c.privileged)
    }

    pub fn is_terminating8(&self, cid: u64) -> Option<bool> {
        self.coalitions.get(&cid).map(|c| c.terminating)
    }
}

impl Default for CoalitionSet8 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------
// Workq (367 / 368)
// ---------------------------------------------------------------

pub const WQOPS_THREAD_RETURN8: u32 = 0x004;
pub const WQOPS_QUEUE_NEWSPISUPP8: u32 = 0x010;
pub const WQOPS_QUEUE_REQTHREADS8: u32 = 0x020;
pub const WQOPS_QUEUE_REQTHREADS2_8: u32 = 0x030;
pub const WQOPS_THREAD_KEVENT_RETURN8: u32 = 0x040;
pub const WQOPS_SET_EVENT_MANAGER_PRIORITY8: u32 = 0x080;
pub const WQOPS_THREAD_WORKLOOP_RETURN8: u32 = 0x100;
pub const WQOPS_SHOULD_NARROW8: u32 = 0x200;
pub const WQOPS_SETUP_DISPATCH8: u32 = 0x400;

pub const WORKQ_TR_STATE_IDLE8: u8 = 0;
pub const WORKQ_TR_STATE_NEW8: u8 = 1;
pub const WORKQ_TR_STATE_QUEUED8: u8 = 2;
pub const WORKQ_TR_STATE_CANCELED8: u8 = 3;
pub const WORKQ_TR_STATE_BINDING8: u8 = 4;
pub const WORKQ_TR_STATE_BOUND8: u8 = 5;

pub const WORKQ_TR_FLAG_KEVENT8: u8 = 0x01;
pub const WORKQ_TR_FLAG_WORKLOOP8: u8 = 0x02;
pub const WORKQ_TR_FLAG_OVERCOMMIT8: u8 = 0x04;
pub const WORKQ_TR_FLAG_WL_PARAMS8: u8 = 0x08;
pub const WORKQ_TR_FLAG_WL_OUTSIDE_QOS8: u8 = 0x10;
pub const WORKQ_TR_FLAG_COOPERATIVE8: u8 = 0x20;

pub const UT_WORKQ_NEW8: u32 = 0x01;
pub const UT_WORKQ_RUNNING8: u32 = 0x02;
pub const UT_WORKQ_DYING8: u32 = 0x04;
pub const UT_WORKQ_OVERCOMMIT8: u32 = 0x08;
pub const UT_WORKQ_OUTSIDE_QOS8: u32 = 0x10;
pub const UT_WORKQ_IDLE_CLEANUP8: u32 = 0x20;
pub const UT_WORKQ_EARLY_BOUND8: u32 = 0x40;
pub const UT_WORKQ_CPUPERCENT8: u32 = 0x80;
pub const UT_WORKQ_COOPERATIVE8: u32 = 0x100;

/// `thread_qos_t` values (`kern/thread.h`).
pub const THREAD_QOS_UNSPECIFIED8: u8 = 0;
pub const THREAD_QOS_MAINTENANCE8: u8 = 1;
pub const THREAD_QOS_BACKGROUND8: u8 = 2;
pub const THREAD_QOS_UTILITY8: u8 = 3;
pub const THREAD_QOS_DEFAULT8: u8 = 4;
pub const THREAD_QOS_USER_INITIATED8: u8 = 5;
pub const THREAD_QOS_USER_INTERACTIVE8: u8 = 6;
pub const THREAD_QOS_LAST8: u8 = 7;

/// `WORKQ_NUM_QOS_BUCKETS` = `THREAD_QOS_LAST - 1`: the
/// BG/MT, UT, DEF, IN, UI, and AUI buckets.
pub const WORKQ_NUM_QOS_BUCKETS8: usize = 6;
pub const WORKQUEUE_CONSTRAINED_FACTOR8: u32 = 5;
pub const WORKQUEUE_MAXTHREADS8: usize = 512;

/// The bucket a QoS class requests in: maintenance and
/// background share bucket 0; unspecified takes the default
/// bucket, as an unspecified request is served at default
/// QoS.
pub fn qos_bucket8(qos: u8) -> usize {
    let q = if qos == THREAD_QOS_UNSPECIFIED8 {
        THREAD_QOS_DEFAULT8
    } else {
        qos.min(THREAD_QOS_LAST8)
    };
    (q.max(THREAD_QOS_BACKGROUND8) - THREAD_QOS_BACKGROUND8) as usize
}

/// `wq_max_constrained_threads`:
/// `max(64, N_CPU * WORKQUEUE_CONSTRAINED_FACTOR)`.
pub fn constrained_cap8(ncpu: u32) -> usize {
    (64).max(ncpu * WORKQUEUE_CONSTRAINED_FACTOR8) as usize
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadReq8 {
    pub id: u64,
    pub qos: u8,
    pub bucket: usize,
    pub flags: u8,
    pub state: u8,
    pub thread: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkqThread8 {
    pub tid: u64,
    pub flags: u32,
    pub bucket: usize,
    pub bound_req: Option<u64>,
    pub events_delivered: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkqStats8 {
    pub requests: u64,
    pub fulfilled: u64,
    pub creations: u64,
    pub reuses: u64,
    pub parks: u64,
    pub kevent_returns: u64,
    pub canceled: u64,
    pub narrow_checks: u64,
    pub narrow_yes: u64,
}

/// The workq thread-request queues behind `workq_open`
/// (367) and `workq_kernreturn` (368). Requests queue in
/// QoS priority order (higher bucket first, FIFO inside a
/// bucket). Fulfillment binds an idle thread first (reuse),
/// else creates one: constrained creations stop at
/// `constrained_cap8(ncpu)` live constrained threads,
/// overcommit creations at `WORKQUEUE_MAXTHREADS8` live
/// threads overall. A bound thread that returns parks idle
/// and its request goes back to `IDLE`.
pub struct Workq8 {
    ncpu: u32,
    reqs: Vec<ThreadReq8>,
    threads: Vec<WorkqThread8>,
    next_req: u64,
    next_tid: u64,
    event_manager_priority: i32,
    exiting: bool,
    stats: WorkqStats8,
}

impl Workq8 {
    pub fn new(ncpu: u32) -> Self {
        Self {
            ncpu: ncpu.max(1),
            reqs: Vec::new(),
            threads: Vec::new(),
            next_req: 1,
            next_tid: 1,
            event_manager_priority: 0,
            exiting: false,
            stats: WorkqStats8::default(),
        }
    }

    pub fn stats(&self) -> WorkqStats8 {
        self.stats
    }

    pub fn req_state8(&self, id: u64) -> Option<u8> {
        self.reqs.iter().find(|r| r.id == id).map(|r| r.state)
    }

    pub fn thread8(&self, tid: u64) -> Option<WorkqThread8> {
        self.threads.iter().find(|t| t.tid == tid).copied()
    }

    pub fn thread_count8(&self) -> usize {
        self.threads
            .iter()
            .filter(|t| t.flags & UT_WORKQ_DYING8 == 0)
            .count()
    }

    pub fn idle_count8(&self) -> usize {
        self.threads
            .iter()
            .filter(|t| t.bound_req.is_none() && t.flags & UT_WORKQ_DYING8 == 0)
            .count()
    }

    pub fn queued_count8(&self) -> usize {
        self.reqs
            .iter()
            .filter(|r| r.state == WORKQ_TR_STATE_QUEUED8)
            .count()
    }

    fn constrained_live(&self) -> usize {
        self.threads
            .iter()
            .filter(|t| {
                t.flags & UT_WORKQ_DYING8 == 0 && t.flags & UT_WORKQ_OVERCOMMIT8 == 0
            })
            .count()
    }

    /// `WQOPS_QUEUE_REQTHREADS2`: queue `count` thread
    /// requests at `qos` (overcommit when the flag is set)
    /// and run fulfillment. Returns the request ids.
    /// Requesting on an exiting workq is refused: the new
    /// requests come back `CANCELED` and no thread binds.
    pub fn reqthreads8(
        &mut self,
        qos: u8,
        count: usize,
        overcommit: bool,
        kevent: bool,
    ) -> Vec<u64> {
        let bucket = qos_bucket8(qos);
        let mut flags = 0u8;
        if overcommit {
            flags |= WORKQ_TR_FLAG_OVERCOMMIT8;
        }
        if kevent {
            flags |= WORKQ_TR_FLAG_KEVENT8;
        }
        let mut ids = Vec::new();
        for _ in 0..count {
            let id = self.next_req;
            self.next_req += 1;
            self.reqs.push(ThreadReq8 {
                id,
                qos,
                bucket,
                flags,
                state: if self.exiting {
                    self.stats.canceled += 1;
                    WORKQ_TR_STATE_CANCELED8
                } else {
                    WORKQ_TR_STATE_QUEUED8
                },
                thread: None,
            });
            self.stats.requests += 1;
            ids.push(id);
        }
        self.fulfill8();
        ids
    }

    /// Bind queued requests to threads in priority order.
    /// Returns how many requests bound in this pass.
    pub fn fulfill8(&mut self) -> usize {
        let mut order: Vec<usize> = self
            .reqs
            .iter()
            .enumerate()
            .filter(|(_, r)| r.state == WORKQ_TR_STATE_QUEUED8)
            .map(|(i, _)| i)
            .collect();
        order.sort_by(|&a, &b| {
            self.reqs[b]
                .bucket
                .cmp(&self.reqs[a].bucket)
                .then(self.reqs[a].id.cmp(&self.reqs[b].id))
        });
        let mut bound = 0;
        for idx in order {
            let overcommit = self.reqs[idx].flags & WORKQ_TR_FLAG_OVERCOMMIT8 != 0;
            let bucket = self.reqs[idx].bucket;
            let req_id = self.reqs[idx].id;
            // Reuse an idle thread in the same bucket first,
            // then any idle thread (it changes bucket).
            let reuse = self
                .threads
                .iter()
                .position(|t| {
                    t.bound_req.is_none()
                        && t.flags & UT_WORKQ_DYING8 == 0
                        && t.bucket == bucket
                })
                .or_else(|| {
                    self.threads.iter().position(|t| {
                        t.bound_req.is_none() && t.flags & UT_WORKQ_DYING8 == 0
                    })
                });
            let tid = if let Some(pos) = reuse {
                self.stats.reuses += 1;
                let t = &mut self.threads[pos];
                t.bucket = bucket;
                t.bound_req = Some(req_id);
                t.flags = (t.flags | UT_WORKQ_RUNNING8) & !UT_WORKQ_NEW8;
                if overcommit {
                    t.flags |= UT_WORKQ_OVERCOMMIT8;
                }
                t.tid
            } else {
                let may_create = if overcommit {
                    self.thread_count8() < WORKQUEUE_MAXTHREADS8
                } else {
                    self.constrained_live() < constrained_cap8(self.ncpu)
                        && self.thread_count8() < WORKQUEUE_MAXTHREADS8
                };
                if !may_create {
                    continue;
                }
                let tid = self.next_tid;
                self.next_tid += 1;
                let mut flags = UT_WORKQ_NEW8 | UT_WORKQ_RUNNING8;
                if overcommit {
                    flags |= UT_WORKQ_OVERCOMMIT8;
                }
                self.threads.push(WorkqThread8 {
                    tid,
                    flags,
                    bucket,
                    bound_req: Some(req_id),
                    events_delivered: 0,
                });
                self.stats.creations += 1;
                tid
            };
            let req = &mut self.reqs[idx];
            req.state = WORKQ_TR_STATE_BINDING8;
            req.thread = Some(tid);
            // The kevent/workq handshake acknowledges the
            // bind immediately in this model.
            req.state = WORKQ_TR_STATE_BOUND8;
            self.stats.fulfilled += 1;
            bound += 1;
        }
        bound
    }

    /// `WQOPS_THREAD_RETURN`: the thread parks back into
    /// the kernel pool; its request returns to `IDLE`.
    pub fn thread_return8(&mut self, tid: u64) -> bool {
        let Some(pos) = self.threads.iter().position(|t| t.tid == tid) else {
            return false;
        };
        if let Some(req_id) = self.threads[pos].bound_req.take() {
            if let Some(req) = self.reqs.iter_mut().find(|r| r.id == req_id) {
                req.state = WORKQ_TR_STATE_IDLE8;
                req.thread = None;
            }
        }
        self.threads[pos].flags &= !UT_WORKQ_RUNNING8;
        self.stats.parks += 1;
        true
    }

    /// `WQOPS_THREAD_KEVENT_RETURN`: park after delivering
    /// `events` kevents to userspace.
    pub fn thread_kevent_return8(&mut self, tid: u64, events: u64) -> bool {
        if !self.thread_return8(tid) {
            return false;
        }
        if let Some(t) = self.threads.iter_mut().find(|t| t.tid == tid) {
            t.events_delivered += events;
        }
        self.stats.kevent_returns += 1;
        true
    }

    /// `WQOPS_SET_EVENT_MANAGER_PRIORITY`: the stored
    /// priority only ever rises (`max()` semantics).
    pub fn set_event_manager_priority8(&mut self, prio: i32) -> i32 {
        self.event_manager_priority = self.event_manager_priority.max(prio);
        self.event_manager_priority
    }

    pub fn event_manager_priority8(&self) -> i32 {
        self.event_manager_priority
    }

    /// `WQOPS_SHOULD_NARROW`: narrow concurrency when idle
    /// threads outnumber queued requests and the pool is
    /// larger than the CPU count.
    pub fn should_narrow8(&mut self) -> bool {
        self.stats.narrow_checks += 1;
        let narrow =
            self.idle_count8() > self.queued_count8() && self.thread_count8() > self.ncpu as usize;
        if narrow {
            self.stats.narrow_yes += 1;
        }
        narrow
    }

    /// Process exit: queued requests are canceled, bound
    /// requests release their threads, and every thread is
    /// marked dying.
    pub fn process_exit8(&mut self) {
        self.exiting = true;
        for req in &mut self.reqs {
            if req.state == WORKQ_TR_STATE_QUEUED8 || req.state == WORKQ_TR_STATE_NEW8 {
                req.state = WORKQ_TR_STATE_CANCELED8;
                self.stats.canceled += 1;
            } else if req.state == WORKQ_TR_STATE_BOUND8 {
                req.state = WORKQ_TR_STATE_IDLE8;
                req.thread = None;
            }
        }
        for t in &mut self.threads {
            t.flags |= UT_WORKQ_DYING8;
            t.flags &= !UT_WORKQ_RUNNING8;
            t.bound_req = None;
        }
    }

    pub fn is_exiting8(&self) -> bool {
        self.exiting
    }
}

// ---------------------------------------------------------------
// Sandbox profile evaluation over container paths
// ---------------------------------------------------------------

/// Operation classes with their sub-operations. A rule
/// naming a class matches every sub-operation under it; a
/// rule naming a sub-operation matches only itself.
pub const SANDBOX_OP_CLASSES8: &[(&str, &[&str])] = &[
    (
        "file-read*",
        &["file-read-data", "file-read-metadata", "file-read-xattr"],
    ),
    (
        "file-write*",
        &[
            "file-write-data",
            "file-write-create",
            "file-write-unlink",
            "file-write-mode",
            "file-write-times",
            "file-write-xattr",
        ],
    ),
    (
        "network*",
        &["network-outbound", "network-inbound", "network-bind"],
    ),
    ("mach-lookup", &[]),
    ("process-exec", &[]),
    ("sysctl-read", &[]),
];

fn op_matches8(rule_op: &str, op: &str) -> bool {
    if rule_op == op {
        return true;
    }
    SANDBOX_OP_CLASSES8
        .iter()
        .any(|(class, subs)| *class == rule_op && subs.contains(&op))
}

fn op_known8(op: &str) -> bool {
    SANDBOX_OP_CLASSES8
        .iter()
        .any(|(class, subs)| *class == op || subs.contains(&op))
}

/// A deterministic UUID-shaped container id derived from a
/// bundle or group id (FNV-1a over the string, formatted
/// 8-4-4-4-12). Real container ids are random; the shape
/// and stability per id are what profile paths depend on.
pub fn container_uuid8(id: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in id.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let hi = hash;
    let lo = hash.rotate_left(32) ^ 0x9e37_79b9_7f4a_7c15;
    format!(
        "{:08X}-{:04X}-{:04X}-{:04X}-{:012X}",
        (hi >> 32) as u32,
        (hi >> 16) as u16,
        (hi as u16) & 0x0fff | 0x4000,
        ((lo >> 48) as u16) & 0x3fff | 0x8000,
        lo & 0xffff_ffff_ffff
    )
}

/// The app's data container root.
pub fn container_root8(bundle_id: &str) -> String {
    format!(
        "/var/mobile/Containers/Data/Application/{}",
        container_uuid8(bundle_id)
    )
}

/// An app-group shared container root.
pub fn app_group_root8(group_id: &str) -> String {
    format!(
        "/var/mobile/Containers/Shared/AppGroup/{}",
        container_uuid8(group_id)
    )
}

/// Lexically normalize an absolute path: collapse `.` and
/// duplicate slashes, resolve `..` without escaping the
/// root (a `..` at the root is dropped, as the kernel
/// resolves it). Template and profile-rule paths use this:
/// they name locations that may not exist yet. Guest
/// syscall paths use [`normalize_path8_checked`].
pub fn normalize_path8(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("/{}", parts.join("/"))
}

/// Physically resolve a guest syscall path against the
/// filesystem view (round 5 namei walk): `.` and `..`
/// check their prefix, so `/dir/file/..` is ENOTDIR and
/// `/missing/../dir` is ENOENT, and `..` after a symlink
/// resolves against the target's directory.
pub fn normalize_path8_checked(
    path: &str,
    lookup: &dyn Fn(&str) -> Option<crate::round5::PathNode5>,
) -> Result<String, DarwinError> {
    crate::round5::resolve_path5(path, crate::round5::ResolveOptions5::lookup(), lookup)
}

/// Expand a profile path template for `bundle_id`:
/// `~/...` resolves under the app container's `Data`
/// directory, `group:<group-id>/...` under that app-group
/// container, and absolute paths normalize as-is. Relative
/// paths without a template are refused.
pub fn expand_path8(template: &str, bundle_id: &str) -> Result<String, DarwinError> {
    if let Some(rest) = template.strip_prefix("~/") {
        return Ok(normalize_path8(&format!(
            "{}/{}",
            container_root8(bundle_id),
            rest
        )));
    }
    if template == "~" {
        return Ok(container_root8(bundle_id));
    }
    if let Some(rest) = template.strip_prefix("group:") {
        let (group, tail) = match rest.split_once('/') {
            Some((g, t)) => (g, t),
            None => (rest, ""),
        };
        if group.is_empty() {
            return Err(errno("sandbox", EINVAL));
        }
        return Ok(normalize_path8(&format!(
            "{}/{}",
            app_group_root8(group),
            tail
        )));
    }
    if template.starts_with('/') {
        return Ok(normalize_path8(template));
    }
    Err(errno("sandbox", EINVAL))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathFilter8 {
    /// The path itself.
    Literal(String),
    /// The path and everything under it.
    Subpath(String),
    /// A literal prefix with a trailing `*` wildcard.
    Prefix(String),
}

impl PathFilter8 {
    fn specificity(&self) -> usize {
        match self {
            PathFilter8::Literal(p) => p.len() + 1,
            PathFilter8::Subpath(p) => p.len(),
            PathFilter8::Prefix(p) => p.len(),
        }
    }

    fn matches(&self, path: &str) -> bool {
        match self {
            PathFilter8::Literal(p) => p == path,
            PathFilter8::Subpath(p) => {
                path == p || path.starts_with(&format!("{p}/"))
            }
            PathFilter8::Prefix(p) => path.starts_with(p.as_str()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxRule8 {
    pub allow: bool,
    pub operation: String,
    pub path: Option<PathFilter8>,
    pub entitlement: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxDecision8 {
    pub allowed: bool,
    /// Index of the deciding rule, or `None` when the
    /// profile default decided.
    pub rule: Option<usize>,
    pub expanded_path: String,
}

/// A seatbelt-style profile: an ordered rule list over a
/// default. Evaluation picks the matching rule with the
/// most specific path filter; at equal specificity a deny
/// beats an allow; an exact-operation rule beats a class
/// rule at equal path specificity; no match falls to the
/// default. A rule carrying an entitlement matches only
/// when the process holds it. Every decision is journaled.
pub struct SandboxProfile8 {
    pub bundle_id: String,
    pub default_allow: bool,
    rules: Vec<SandboxRule8>,
    entitlements: Vec<String>,
    journal: Vec<SandboxDecision8>,
}

impl SandboxProfile8 {
    pub fn new(bundle_id: &str, default_allow: bool) -> Self {
        Self {
            bundle_id: bundle_id.to_string(),
            default_allow,
            rules: Vec::new(),
            entitlements: Vec::new(),
            journal: Vec::new(),
        }
    }

    pub fn add_rule8(&mut self, rule: SandboxRule8) -> Result<usize, DarwinError> {
        if !op_known8(&rule.operation) {
            return Err(errno("sandbox", EINVAL));
        }
        self.rules.push(rule);
        Ok(self.rules.len() - 1)
    }

    pub fn grant_entitlement8(&mut self, entitlement: &str) {
        if !self.entitlements.iter().any(|e| e == entitlement) {
            self.entitlements.push(entitlement.to_string());
        }
    }

    pub fn journal8(&self) -> &[SandboxDecision8] {
        &self.journal
    }

    pub fn denied_count8(&self) -> usize {
        self.journal.iter().filter(|d| !d.allowed).count()
    }

    /// Evaluate `operation` against `path_template` (a
    /// profile template or an absolute path).
    pub fn evaluate8(
        &mut self,
        operation: &str,
        path_template: &str,
    ) -> Result<SandboxDecision8, DarwinError> {
        if !op_known8(operation) {
            return Err(errno("sandbox", EINVAL));
        }
        let path = expand_path8(path_template, &self.bundle_id)?;
        let mut best: Option<(usize, usize, bool, bool)> = None;
        // (path specificity, exact-op rank, is-deny, allow)
        for (idx, rule) in self.rules.iter().enumerate() {
            if !op_matches8(&rule.operation, operation) {
                continue;
            }
            if let Some(ent) = &rule.entitlement {
                if !self.entitlements.iter().any(|e| e == ent) {
                    continue;
                }
            }
            let specificity = match &rule.path {
                None => 0,
                Some(filter) => {
                    if !filter.matches(&path) {
                        continue;
                    }
                    filter.specificity()
                }
            };
            let exact = rule.operation == operation;
            let candidate = (specificity, exact as usize, !rule.allow, rule.allow);
            let better = match best {
                None => true,
                Some((bs, be, bd, _)) => {
                    candidate.0 > bs
                        || (candidate.0 == bs && candidate.1 > be)
                        || (candidate.0 == bs && candidate.1 == be && candidate.2 && !bd)
                }
            };
            if better {
                best = Some(candidate);
                // Remember which rule won via a parallel scan:
                // store idx in a side variable.
                let _ = idx;
            }
        }
        // Second pass to name the winning rule (the first
        // rule reaching the best key).
        let decision = match best {
            None => SandboxDecision8 {
                allowed: self.default_allow,
                rule: None,
                expanded_path: path,
            },
            Some((bs, be, bd, allow)) => {
                let mut winner = None;
                for (idx, rule) in self.rules.iter().enumerate() {
                    if !op_matches8(&rule.operation, operation) {
                        continue;
                    }
                    if let Some(ent) = &rule.entitlement {
                        if !self.entitlements.iter().any(|e| e == ent) {
                            continue;
                        }
                    }
                    let specificity = match &rule.path {
                        None => 0,
                        Some(filter) => {
                            if !filter.matches(&path) {
                                continue;
                            }
                            filter.specificity()
                        }
                    };
                    if specificity == bs
                        && (rule.operation == operation) as usize == be
                        && (!rule.allow) == bd
                        && rule.allow == allow
                    {
                        winner = Some(idx);
                        break;
                    }
                }
                SandboxDecision8 {
                    allowed: allow,
                    rule: winner,
                    expanded_path: path,
                }
            }
        };
        self.journal.push(decision.clone());
        Ok(decision)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{EVFILT_PROC, EVFILT_TIMER, EVFILT_USER, EV_ERROR};
    use crate::round7::{NOTE_EXIT7, NOTE_TRIGGER7};

    fn no_fds(_: u64) -> bool {
        false
    }

    #[test]
    fn kevent64_encode_decode_round_trips_at_natural_alignment() {
        let ev = Kevent64 {
            ident: 0x1122_3344_5566_7788,
            filter: -7,
            flags: 0x0001,
            fflags: 0xdead_beef,
            data: -42,
            udata: 0xcafe,
            ext: [7, 9],
        };
        let bytes = ev.encode8();
        assert_eq!(bytes.len(), 48);
        assert_eq!(&bytes[0..8], &0x1122_3344_5566_7788u64.to_le_bytes());
        assert_eq!(&bytes[8..10], &(-7i16).to_le_bytes());
        assert_eq!(&bytes[12..16], &0xdead_beefu32.to_le_bytes());
        assert_eq!(&bytes[16..24], &(-42i64).to_le_bytes());
        assert_eq!(&bytes[32..40], &7u64.to_le_bytes());
        assert_eq!(Kevent64::decode8(&bytes).unwrap(), ev);
        assert!(Kevent64::decode8(&bytes[..47]).is_err());
    }

    #[test]
    fn kevent64_flags_validated_against_user_mask() {
        let mut batch = Kevent64Batch8::new();
        // KEVENT_FLAG_WORKQ_MANAGER (0x200) is obsolete and
        // outside the user mask.
        assert!(batch
            .kevent64_8(&[], 4, 0x000200, 0, &no_fds, &no_fds)
            .is_err());
        // MUST_EXIST and MUST_NOT_EXIST together conflict.
        assert!(batch
            .kevent64_8(
                &[],
                4,
                KEVENT_FLAG_DYNAMIC_KQ_MUST_EXIST8
                    | KEVENT_FLAG_DYNAMIC_KQ_MUST_NOT_EXIST8,
                0,
                &no_fds,
                &no_fds
            )
            .is_err());
        assert_eq!(batch.stats().flag_refusals, 2);
        assert!(batch
            .kevent64_8(&[], 4, KEVENT_FLAG_IMMEDIATE8, 0, &no_fds, &no_fds)
            .is_ok());
        assert_eq!(batch.stats().immediate_polls, 1);
    }

    #[test]
    fn kevent64_ext_rides_with_the_knote() {
        let mut batch = Kevent64Batch8::new();
        let mut change = Kevent64::new(4242, EVFILT_PROC, EV_ADD);
        change.fflags = NOTE_EXIT7;
        change.ext = [0xaa, 0xbb];
        let out = batch
            .kevent64_8(&[change], 8, 0, 0, &no_fds, &no_fds)
            .unwrap();
        assert!(out.is_empty());
        assert_eq!(batch.ext_of(4242, EVFILT_PROC), Some([0xaa, 0xbb]));
        batch.batch().proc_exit7(4242, 3 << 8);
        let out = batch
            .kevent64_8(&[], 8, 0, 1_000, &no_fds, &no_fds)
            .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].filter, EVFILT_PROC);
        assert_eq!(out[0].data, 3 << 8);
        assert_eq!(out[0].ext, [0xaa, 0xbb]);
        // Delete clears the stored ext.
        let del = Kevent64::new(4242, EVFILT_PROC, EV_DELETE);
        let _ = batch.kevent64_8(&[del], 8, 0, 2_000, &no_fds, &no_fds);
        assert_eq!(batch.ext_of(4242, EVFILT_PROC), None);
    }

    #[test]
    fn kevent64_error_events_returns_only_change_errors() {
        let mut batch = Kevent64Batch8::new();
        // A timer with a zero period is a change error in
        // round 7's validation; a user trigger is valid.
        let mut bad = Kevent64::new(1, EVFILT_TIMER, EV_ADD);
        bad.data = 0;
        let mut user = Kevent64::new(2, EVFILT_USER, EV_ADD);
        user.fflags = NOTE_TRIGGER7;
        let out = batch
            .kevent64_8(
                &[bad, user],
                8,
                KEVENT_FLAG_ERROR_EVENTS8,
                0,
                &no_fds,
                &no_fds,
            )
            .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].ident, 1);
        assert!(out[0].flags & EV_ERROR != 0);
        assert_eq!(batch.stats().error_only_returns, 1);
        // The user event was registered but not delivered
        // under ERROR_EVENTS; a plain call delivers it.
        let out = batch
            .kevent64_8(&[], 8, 0, 0, &no_fds, &no_fds)
            .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].ident, 2);
    }

    #[test]
    fn kevent64_stack_data_reverses_and_nevents_caps() {
        let mut batch = Kevent64Batch8::new();
        let changes: Vec<Kevent64> = (1..=3)
            .map(|i| {
                let mut c = Kevent64::new(i, EVFILT_USER, EV_ADD);
                c.fflags = NOTE_TRIGGER7;
                c
            })
            .collect();
        let out = batch
            .kevent64_8(&changes, 2, KEVENT_FLAG_STACK_DATA8, 0, &no_fds, &no_fds)
            .unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].ident, 2);
        assert_eq!(out[1].ident, 1);
        assert_eq!(batch.stats().stack_data_returns, 1);
    }

    #[test]
    fn coalition_create_validates_flags() {
        let mut set = CoalitionSet8::new();
        // Bit 2 is outside the 0xFF3 create mask.
        assert!(set.create8(0x004).is_err());
        // Type 2 exceeds COALITION_TYPE_MAX.
        assert!(set.create8(2 << 4).is_err());
        // Role 5 exceeds COALITION_ROLE_INTERACTIVE.
        assert!(set.create8(5 << 8).is_err());
        let cid = set
            .create8(
                COALITION_CREATE_FLAGS_PRIVILEGED8
                    | (COALITION_TYPE_JETSAM8 << 4)
                    | (COALITION_ROLE_INTERACTIVE8 << 8),
            )
            .unwrap();
        assert_eq!(cid, 2);
        assert_eq!(set.role8(cid), Some(COALITION_ROLE_INTERACTIVE8));
        assert_eq!(set.is_privileged8(cid), Some(true));
        let listed = set.list8(COALITION_TYPE_JETSAM8 as i32);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].coalition_id, 2);
        assert_eq!(set.list8(-1).len(), 2);
    }

    #[test]
    fn coalition_lifecycle_and_accounting() {
        let mut set = CoalitionSet8::new();
        let cid = set.create8(0).unwrap();
        set.add_task8(cid, 100, COALITION_TASKROLE_LEADER8, 500, 10)
            .unwrap();
        set.add_task8(cid, 101, COALITION_TASKROLE_XPC8, 900, 1)
            .unwrap();
        set.add_task8(cid, 102, COALITION_TASKROLE_EXT8, 100, 5)
            .unwrap();
        assert!(set
            .add_task8(cid, 100, COALITION_TASKROLE_UNDEF8, 1, 0)
            .is_err());
        assert_eq!(set.leader8(cid), Some(100));
        assert_eq!(set.page_count8(cid), Some((1500, 3)));
        set.advance8(1_000_000);
        let usage = set.info_resource_usage8(cid).unwrap();
        assert_eq!(usage.tasks_started, 3);
        assert_eq!(usage.time_nonempty, 1_000_000);
        // Jetsam order: least important first.
        assert_eq!(
            set.pid_list8(cid, 0xF, COALITION_SORT_USER_ASC8).unwrap(),
            vec![101, 102, 100]
        );
        assert_eq!(
            set.pid_list8(cid, 0xF, COALITION_SORT_DEFAULT8).unwrap(),
            vec![101, 100, 102]
        );
        assert_eq!(
            set.pid_list8(
                cid,
                1 << COALITION_TASKROLE_LEADER8,
                COALITION_SORT_NOSORT8
            )
            .unwrap(),
            vec![100]
        );
        // Reap refuses while members remain.
        assert!(set.reap8(cid).is_err());
        let killed = set.terminate8(cid).unwrap();
        assert_eq!(killed.len(), 3);
        assert_eq!(set.is_terminating8(cid), Some(true));
        assert!(set
            .add_task8(cid, 103, COALITION_TASKROLE_UNDEF8, 1, 0)
            .is_err());
        for pid in killed {
            assert!(set.task_exit8(cid, pid).unwrap());
        }
        assert_eq!(set.info_resource_usage8(cid).unwrap().tasks_exited, 3);
        set.reap8(cid).unwrap();
        assert!(set.info_resource_usage8(cid).is_err());
        // The kernel coalition never terminates or reaps.
        assert!(set.terminate8(COALITION_ID_KERNEL8).is_err());
        assert!(set.reap8(COALITION_ID_KERNEL8).is_err());
    }

    #[test]
    fn coalition_ledger_refuses_writes_past_the_limit() {
        let mut set = CoalitionSet8::new();
        let cid = set.create8(0).unwrap();
        set.ledger_set_writes_limit8(cid, 1000).unwrap();
        let mut delta = CoalitionUsage8::default();
        delta.logical_deferred_writes = 700;
        delta.logical_immediate_writes = 500;
        delta.cpu_time = 50;
        delta.cpu_time_eqos[3] = 50;
        let refused = set.record_usage8(cid, &delta).unwrap();
        assert_eq!(refused, 200);
        let usage = set.info_resource_usage8(cid).unwrap();
        assert_eq!(usage.logical_writes_total(), 1000);
        // Deferred writes are refused first.
        assert_eq!(usage.logical_deferred_writes, 500);
        assert_eq!(usage.logical_immediate_writes, 500);
        assert_eq!(usage.cpu_time, 50);
        assert_eq!(usage.cpu_time_eqos_len, 7);
        assert_eq!(set.writes_refused8(cid), Some(200));
        // Clearing the limit lets writes through again.
        set.ledger_set_writes_limit8(cid, -1).unwrap();
        assert_eq!(set.record_usage8(cid, &delta).unwrap(), 0);
        assert_eq!(
            set.info_resource_usage8(cid).unwrap().logical_writes_total(),
            2200
        );
    }

    #[test]
    fn coalition_info_name_and_efficiency() {
        let mut set = CoalitionSet8::new();
        let cid = set.create8(0).unwrap();
        set.info_set_name8(cid, "com.example.app").unwrap();
        assert_eq!(set.name8(cid), Some("com.example.app"));
        assert!(set.info_set_name8(cid, &"x".repeat(65)).is_err());
        set.info_set_efficiency8(cid, 1).unwrap();
        assert_eq!(set.is_efficient8(cid), Some(true));
        assert!(set.info_set_efficiency8(cid, 2).is_err());
    }

    #[test]
    fn workq_bucket_mapping_and_caps() {
        assert_eq!(qos_bucket8(THREAD_QOS_MAINTENANCE8), 0);
        assert_eq!(qos_bucket8(THREAD_QOS_BACKGROUND8), 0);
        assert_eq!(qos_bucket8(THREAD_QOS_UTILITY8), 1);
        assert_eq!(qos_bucket8(THREAD_QOS_DEFAULT8), 2);
        assert_eq!(qos_bucket8(THREAD_QOS_USER_INITIATED8), 3);
        assert_eq!(qos_bucket8(THREAD_QOS_USER_INTERACTIVE8), 4);
        assert_eq!(qos_bucket8(THREAD_QOS_LAST8), 5);
        assert_eq!(qos_bucket8(THREAD_QOS_UNSPECIFIED8), 2);
        assert_eq!(constrained_cap8(4), 64);
        assert_eq!(constrained_cap8(32), 160);
    }

    #[test]
    fn workq_requests_bind_reuse_and_park() {
        let mut wq = Workq8::new(4);
        let ids = wq.reqthreads8(THREAD_QOS_DEFAULT8, 2, false, true);
        assert_eq!(ids.len(), 2);
        assert_eq!(wq.req_state8(ids[0]), Some(WORKQ_TR_STATE_BOUND8));
        assert_eq!(wq.thread_count8(), 2);
        assert_eq!(wq.stats().creations, 2);
        let t1 = wq.thread8(1).unwrap();
        assert_eq!(t1.bound_req, Some(ids[0]));
        assert!(t1.flags & UT_WORKQ_RUNNING8 != 0);
        // Return parks the thread and idles the request.
        assert!(wq.thread_kevent_return8(1, 5));
        assert_eq!(wq.req_state8(ids[0]), Some(WORKQ_TR_STATE_IDLE8));
        assert_eq!(wq.thread8(1).unwrap().events_delivered, 5);
        assert_eq!(wq.idle_count8(), 1);
        // A new request reuses the parked thread.
        let ids2 = wq.reqthreads8(THREAD_QOS_USER_INITIATED8, 1, false, false);
        assert_eq!(wq.stats().reuses, 1);
        assert_eq!(wq.stats().creations, 2);
        assert_eq!(wq.thread8(1).unwrap().bound_req, Some(ids2[0]));
        assert_eq!(wq.thread8(1).unwrap().bucket, 3);
    }

    #[test]
    fn workq_constrained_cap_and_priority_order() {
        let mut wq = Workq8::new(1);
        // Cap is max(64, 1*5) = 64 constrained threads.
        let ids = wq.reqthreads8(THREAD_QOS_BACKGROUND8, 70, false, false);
        let bound = ids
            .iter()
            .filter(|id| wq.req_state8(**id) == Some(WORKQ_TR_STATE_BOUND8))
            .count();
        assert_eq!(bound, 64);
        assert_eq!(wq.queued_count8(), 6);
        // Overcommit requests still bind (512 ceiling).
        let oc = wq.reqthreads8(THREAD_QOS_USER_INTERACTIVE8, 3, true, false);
        assert!(oc
            .iter()
            .all(|id| wq.req_state8(*id) == Some(WORKQ_TR_STATE_BOUND8)));
        // Parking a constrained thread lets the highest
        // queued request bind on the next fulfill pass.
        let tid = wq
            .threads
            .iter()
            .find(|t| t.bound_req == Some(ids[0]))
            .unwrap()
            .tid;
        assert!(wq.thread_return8(tid));
        assert_eq!(wq.fulfill8(), 1);
        assert_eq!(wq.queued_count8(), 5);
    }

    #[test]
    fn workq_narrow_priority_and_exit() {
        let mut wq = Workq8::new(2);
        assert_eq!(wq.set_event_manager_priority8(10), 10);
        assert_eq!(wq.set_event_manager_priority8(4), 10);
        assert_eq!(wq.event_manager_priority8(), 10);
        let ids = wq.reqthreads8(THREAD_QOS_DEFAULT8, 3, false, false);
        for id in &ids {
            let tid = wq
                .threads
                .iter()
                .find(|t| t.bound_req == Some(*id))
                .unwrap()
                .tid;
            assert!(wq.thread_return8(tid));
        }
        // 3 idle threads, 0 queued, pool > ncpu: narrow.
        assert!(wq.should_narrow8());
        assert_eq!(wq.stats().narrow_yes, 1);
        let queued = wq.reqthreads8(THREAD_QOS_DEFAULT8, 1, false, false);
        assert_eq!(wq.req_state8(queued[0]), Some(WORKQ_TR_STATE_BOUND8));
        wq.process_exit8();
        assert!(wq.is_exiting8());
        assert_eq!(wq.thread_count8(), 0);
        assert_eq!(wq.req_state8(queued[0]), Some(WORKQ_TR_STATE_IDLE8));
        // Requests after exit come back canceled.
        let late = wq.reqthreads8(THREAD_QOS_DEFAULT8, 1, false, false);
        assert_eq!(wq.req_state8(late[0]), Some(WORKQ_TR_STATE_CANCELED8));
    }

    #[test]
    fn sandbox_container_paths_expand_and_normalize() {
        let root = container_root8("com.example.app");
        assert!(root.starts_with("/var/mobile/Containers/Data/Application/"));
        assert_eq!(root.len(), "/var/mobile/Containers/Data/Application/".len() + 36);
        assert_eq!(container_uuid8("com.example.app"), container_uuid8("com.example.app"));
        assert_ne!(container_uuid8("com.example.app"), container_uuid8("com.example.other"));
        let expanded = expand_path8("~/Documents/../Library/x.txt", "com.example.app").unwrap();
        assert_eq!(expanded, format!("{root}/Library/x.txt"));
        let group = expand_path8("group:group.com.example.shared/db", "com.example.app").unwrap();
        assert_eq!(
            group,
            format!("{}/db", app_group_root8("group.com.example.shared"))
        );
        assert_eq!(normalize_path8("/a//b/./c/../../d"), "/a/d");
        assert_eq!(normalize_path8("/../../etc"), "/etc");
        // The checked walk classifies instead of collapsing:
        // a file prefix is ENOTDIR, a missing prefix ENOENT,
        // and `..` after a symlink takes the target's parent.
        let view = |path: &str| match path {
            "/" | "/a" | "/a/b" | "/a/d" | "/other" | "/other/dir" => {
                Some(crate::round5::PathNode5::Directory)
            }
            "/a/file" | "/other/file" => Some(crate::round5::PathNode5::File),
            "/link" => Some(crate::round5::PathNode5::Symlink("/other/dir".to_string())),
            _ => None,
        };
        assert_eq!(normalize_path8_checked("/a/b/../d", &view).unwrap(), "/a/d");
        assert_eq!(
            normalize_path8_checked("/link/../file", &view).unwrap(),
            "/other/file"
        );
        assert!(matches!(
            normalize_path8_checked("/a/file/..", &view),
            Err(DarwinError::SystemCall {
                errno: crate::round5::ENOTDIR,
                ..
            })
        ));
        assert!(matches!(
            normalize_path8_checked("/missing/../a", &view),
            Err(DarwinError::SystemCall {
                errno: crate::round5::ENOENT,
                ..
            })
        ));
        assert!(expand_path8("relative/path", "com.example.app").is_err());
        assert!(expand_path8("group:/x", "com.example.app").is_err());
    }

    #[test]
    fn sandbox_profile_specificity_deny_and_entitlements() {
        let mut profile = SandboxProfile8::new("com.example.app", false);
        // Broad allow for the container, narrower deny for
        // Documents, entitlement-gated allow for keychain.
        profile
            .add_rule8(SandboxRule8 {
                allow: true,
                operation: "file-read*".to_string(),
                path: Some(PathFilter8::Subpath(container_root8("com.example.app"))),
                entitlement: None,
            })
            .unwrap();
        profile
            .add_rule8(SandboxRule8 {
                allow: false,
                operation: "file-read-data".to_string(),
                path: Some(PathFilter8::Subpath(format!(
                    "{}/Documents",
                    container_root8("com.example.app")
                ))),
                entitlement: None,
            })
            .unwrap();
        profile
            .add_rule8(SandboxRule8 {
                allow: true,
                operation: "file-read-data".to_string(),
                path: Some(PathFilter8::Literal("/var/Keychains/keychain-2.db".to_string())),
                entitlement: Some("keychain-access-groups".to_string()),
            })
            .unwrap();
        // Class rule covers metadata reads in the container.
        let d = profile.evaluate8("file-read-metadata", "~/Library/x").unwrap();
        assert!(d.allowed);
        assert_eq!(d.rule, Some(0));
        // The narrower deny wins for Documents data reads.
        let d = profile.evaluate8("file-read-data", "~/Documents/secret").unwrap();
        assert!(!d.allowed);
        assert_eq!(d.rule, Some(1));
        // Without the entitlement the keychain rule does not
        // match and the default denies.
        let d = profile
            .evaluate8("file-read-data", "/var/Keychains/keychain-2.db")
            .unwrap();
        assert!(!d.allowed);
        assert_eq!(d.rule, None);
        profile.grant_entitlement8("keychain-access-groups");
        let d = profile
            .evaluate8("file-read-data", "/var/Keychains/keychain-2.db")
            .unwrap();
        assert!(d.allowed);
        assert_eq!(d.rule, Some(2));
        // Writes have no rule: default deny.
        let d = profile.evaluate8("file-write-data", "~/Library/x").unwrap();
        assert!(!d.allowed);
        assert_eq!(profile.denied_count8(), 3);
        assert_eq!(profile.journal8().len(), 5);
        assert!(profile.evaluate8("bogus-op", "~/x").is_err());
        assert!(profile
            .add_rule8(SandboxRule8 {
                allow: true,
                operation: "bogus-op".to_string(),
                path: None,
                entitlement: None,
            })
            .is_err());
    }

    #[test]
    fn sandbox_equal_specificity_deny_wins() {
        let mut profile = SandboxProfile8::new("com.example.app", true);
        profile
            .add_rule8(SandboxRule8 {
                allow: true,
                operation: "network-outbound".to_string(),
                path: None,
                entitlement: None,
            })
            .unwrap();
        profile
            .add_rule8(SandboxRule8 {
                allow: false,
                operation: "network-outbound".to_string(),
                path: None,
                entitlement: None,
            })
            .unwrap();
        let d = profile.evaluate8("network-outbound", "/").unwrap();
        assert!(!d.allowed);
        assert_eq!(d.rule, Some(1));
    }
}
