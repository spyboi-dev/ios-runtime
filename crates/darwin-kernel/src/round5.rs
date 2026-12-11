//! Darwin round 12 (Milestone 78): the IPC and audit syscall
//! batch, Mach port set membership transfers, notify
//! coalescing, and sandbox path evaluation.
//!
//! The syscall numbers are read live from xnu-8796
//! `bsd/kern/syscalls.master`
//! (https://raw.githubusercontent.com/apple-oss-distributions/xnu/rel/xnu-8796/bsd/kern/syscalls.master):
//! setlogin 50, swapon 85, quotactl 165, minherit 250, semsys
//! 251, msgsys 252, shmsys 253, semctl 254, semget 255, semop
//! 256, msgctl 258, msgget 259, msgsnd 260, msgrcv 261, shmat
//! 262, shmctl 263, shmdt 264, shmget 265, shm_open 266,
//! shm_unlink 267, sem_open 268, sem_close 269, sem_unlink 270,
//! sem_wait 271, sem_trywait 272, sem_post 273, mlockall 324,
//! munlockall 325, __sigwait 330, sendfile 337, stat64 338,
//! fstat64 339, lstat64 340, statfs64 345, fstatfs64 346,
//! getfsstat64 347, audit 350, auditon 351, getauid 353,
//! setauid 354, getaudit_addr 357, setaudit_addr 358, auditctl
//! 359, lchown 364. The SysV entries sit behind SYSV_SEM /
//! SYSV_MSG / SYSV_SHM in the master file; those are enabled
//! in the shipped kernel configuration, so the live entries
//! are the ones above, not the `nosys` fallbacks.
//!
//! Everything here is real behavior over in-process models:
//! SysV semaphore operations apply atomically or not at all,
//! message queues select by type the way `msgrcv` does,
//! shared-memory segments keep their bytes across attach and
//! detach, POSIX named semaphores queue waiters instead of
//! blocking (the runtime is caller-driven, so a wait that
//! cannot proceed is a typed would-block result and the
//! waiter is recorded), and `sendfile` copies real bytes
//! between descriptors in the guest fd table.

use super::files::{GuestFdTable, O_CREAT, O_EXCL};
use super::mach_ports::{MachPortError, MachPortRegistry};
use super::notifyd::Notifyd;
use super::round4::GuestStatfs;
use super::sandbox::{Sandbox, SandboxOperation};
use super::DarwinError;
use std::collections::{HashMap, HashSet, VecDeque};

// ---------------------------------------------------------------
// SysV IPC constants (sys/ipc.h, sys/sem.h, sys/msg.h, sys/shm.h)
// ---------------------------------------------------------------

pub const IPC_PRIVATE: i64 = 0;
pub const IPC_CREAT: i32 = 0o1000;
pub const IPC_EXCL: i32 = 0o2000;
pub const IPC_NOWAIT: i32 = 0o4000;
pub const IPC_RMID: i32 = 0;
pub const IPC_SET: i32 = 1;
pub const IPC_STAT: i32 = 2;

pub const GETVAL: i32 = 5;
pub const SETVAL: i32 = 8;
pub const GETALL: i32 = 6;
pub const SETALL: i32 = 9;
pub const GETPID: i32 = 4;
pub const GETNCNT: i32 = 3;
pub const SEM_UNDO: i32 = 0o10000;

pub const MSG_NOERROR: i32 = 0o10000;
pub const MSGMAX: usize = 8192;

pub const SHM_RDONLY: i32 = 0o10000;
pub const SHM_RND: i32 = 0o20000;
/// Synthetic attach base: segment id n attaches at
/// `SHM_BASE + n * SHM_STRIDE` unless the caller supplies an
/// address (rounded down to a page with SHM_RND).
pub const SHM_BASE: u64 = 0x4000_0000;
pub const SHM_STRIDE: u64 = 0x100_0000;
pub const SHM_PAGE: u64 = 0x4000;

pub const MCL_CURRENT: i32 = 0x0001;
pub const MCL_FUTURE: i32 = 0x0002;

pub const INHERIT_SHARE: i32 = 0;
pub const INHERIT_COPY: i32 = 1;
pub const INHERIT_NONE: i32 = 2;

// quotactl commands (sys/quota.h): QCMD(cmd, type) = (cmd << 8) | type.
pub const Q_GETQUOTA: i32 = 0x0300;
pub const Q_SETQUOTA: i32 = 0x0400;
pub const Q_SETUSE: i32 = 0x0500;
pub const Q_SYNC: i32 = 0x0600;

// auditon commands (bsm/audit.h, the subset the batch models).
pub const A_GETPOLICY: i32 = 3;
pub const A_SETPOLICY: i32 = 4;
pub const A_GETKMASK: i32 = 10;
pub const A_SETKMASK: i32 = 11;
pub const A_GETCLASS: i32 = 13;
pub const A_SETCLASS: i32 = 14;

/// errno values the batch reports, from `sys/errno.h`.
pub const EPERM: i32 = 1;
pub const ENOENT: i32 = 2;
pub const EAGAIN: i32 = 35;
pub const EEXIST: i32 = 17;
pub const EINVAL: i32 = 22;
pub const ENOSPC: i32 = 28;
pub const ENOMSG: i32 = 42;
pub const EIDRM: i32 = 43;
pub const EDQUOT: i32 = 69;
pub const ENAMETOOLONG: i32 = 63;
pub const EOVERFLOW: i32 = 75;

/// POSIX named-semaphore limits (`sys/semaphore.h`):
/// a name longer than `PSEMNAMLEN` bytes is refused with
/// ENAMETOOLONG, and `sem_post` past `SEM_VALUE_MAX` is
/// refused with EOVERFLOW.
pub const PSEMNAMLEN: usize = 31;
pub const SEM_VALUE_MAX: i32 = 32767;

/// Arguments for one IPC batch dispatch. Fields a call does
/// not use are ignored.
#[derive(Debug, Default, Clone)]
pub struct IpcArgs5 {
    pub fd: i32,
    pub fd2: i32,
    pub path: String,
    pub name: String,
    pub bytes: Vec<u8>,
    /// semop operations as (semnum, op, flg) triples.
    pub semops: Vec<(i32, i32, i32)>,
    pub key: i64,
    pub id: i64,
    pub cmd: i32,
    pub flags: i32,
    pub value: u64,
    pub value2: u64,
    pub offset: i64,
    pub len: usize,
    pub mtype: i64,
    pub mask: u64,
}

fn errno(call: &'static str, errno: i32) -> DarwinError {
    DarwinError::SystemCall { call, errno }
}

// ---------------------------------------------------------------
// SysV semaphores
// ---------------------------------------------------------------

#[derive(Debug, Clone)]
struct SemSet5 {
    key: i64,
    values: Vec<i32>,
    last_pid: u64,
    /// Processes (modelled by caller-supplied pid tags) with
    /// pending SEM_UNDO adjustments: pid -> per-sem delta.
    undo: HashMap<u64, Vec<i32>>,
    waiters: usize,
    removed: bool,
}

// ---------------------------------------------------------------
// SysV message queues
// ---------------------------------------------------------------

#[derive(Debug, Clone)]
struct Msg5 {
    mtype: i64,
    bytes: Vec<u8>,
}

#[derive(Debug, Clone)]
struct MsgQueue5 {
    key: i64,
    messages: VecDeque<Msg5>,
    removed: bool,
}

// ---------------------------------------------------------------
// SysV shared memory
// ---------------------------------------------------------------

#[derive(Debug, Clone)]
struct ShmSeg5 {
    key: i64,
    bytes: Vec<u8>,
    attaches: usize,
    marked_destroy: bool,
}

// ---------------------------------------------------------------
// POSIX named objects
// ---------------------------------------------------------------

#[derive(Debug, Clone)]
struct NamedSem5 {
    value: i32,
    waiters: VecDeque<u64>,
    /// Open handles across every process sharing the world.
    refs: usize,
    /// Still reachable through the name map. `sem_unlink`
    /// clears this and removes the name at once; the object
    /// lives until the last handle closes.
    named: bool,
}

#[derive(Debug, Clone)]
struct NamedShm5 {
    bytes: Vec<u8>,
    refs: usize,
    named: bool,
}

/// The shared named-semaphore namespace. Named semaphores
/// are cross-process synchronization: every guest process
/// opening one name must reach the same semaphore, so the
/// name map and the semaphore objects live here, shared by
/// reference between process instances the way
/// `FdWorld12` shares open file descriptions. Handles stay
/// per-process (a `sem_t` belongs to the process that
/// opened it); only the objects are shared.
#[derive(Debug)]
pub struct NamedSemWorld5 {
    /// Live names: name -> semaphore id. Unlink removes
    /// the entry immediately, so a later open without
    /// O_CREAT misses and one with O_CREAT creates fresh.
    names: HashMap<String, u64>,
    sems: HashMap<u64, NamedSem5>,
    next_sem_id: u64,
    next_handle: u64,
}

impl Default for NamedSemWorld5 {
    fn default() -> Self {
        Self::new()
    }
}

impl NamedSemWorld5 {
    pub fn new() -> Self {
        Self {
            names: HashMap::new(),
            sems: HashMap::new(),
            next_sem_id: 1,
            next_handle: 1,
        }
    }

    /// Open `name`: returns the new handle id and the
    /// semaphore id it refers to. Flags are the Darwin
    /// `O_CREAT`/`O_EXCL` values a guest passes.
    fn open(&mut self, name: &str, flags: i32, value: u32) -> Result<(u64, u64), DarwinError> {
        if name.len() > PSEMNAMLEN {
            return Err(errno("sem_open", ENAMETOOLONG));
        }
        let sem_id = match self.names.get(name) {
            Some(id) => {
                if flags & O_CREAT != 0 && flags & O_EXCL != 0 {
                    return Err(errno("sem_open", EEXIST));
                }
                *id
            }
            None => {
                if flags & O_CREAT == 0 {
                    return Err(errno("sem_open", ENOENT));
                }
                if value as i64 > SEM_VALUE_MAX as i64 {
                    return Err(errno("sem_open", EINVAL));
                }
                let id = self.next_sem_id;
                self.next_sem_id += 1;
                self.sems.insert(
                    id,
                    NamedSem5 {
                        value: value as i32,
                        waiters: VecDeque::new(),
                        refs: 0,
                        named: true,
                    },
                );
                self.names.insert(name.to_string(), id);
                id
            }
        };
        self.sems.get_mut(&sem_id).expect("named sem exists").refs += 1;
        let handle = self.next_handle;
        self.next_handle += 1;
        Ok((handle, sem_id))
    }

    fn sem_mut(&mut self, sem_id: u64, call: &'static str) -> Result<&mut NamedSem5, DarwinError> {
        self.sems.get_mut(&sem_id).ok_or(errno(call, EINVAL))
    }

    fn wait(&mut self, sem_id: u64, waiter: u64) -> Result<i64, DarwinError> {
        let sem = self.sem_mut(sem_id, "sem_wait")?;
        if sem.value > 0 {
            sem.value -= 1;
            Ok(0)
        } else {
            if !sem.waiters.contains(&waiter) {
                sem.waiters.push_back(waiter);
            }
            Err(errno("sem_wait", EAGAIN))
        }
    }

    fn trywait(&mut self, sem_id: u64) -> Result<i64, DarwinError> {
        let sem = self.sem_mut(sem_id, "sem_trywait")?;
        if sem.value > 0 {
            sem.value -= 1;
            Ok(0)
        } else {
            Err(errno("sem_trywait", EAGAIN))
        }
    }

    /// Wake the longest-waiting waiter first; with no
    /// waiters the value increments, refusing with
    /// EOVERFLOW at `SEM_VALUE_MAX`.
    fn post(&mut self, sem_id: u64) -> Result<i64, DarwinError> {
        let sem = self.sem_mut(sem_id, "sem_post")?;
        if sem.waiters.pop_front().is_none() {
            if sem.value >= SEM_VALUE_MAX {
                return Err(errno("sem_post", EOVERFLOW));
            }
            sem.value += 1;
        }
        Ok(0)
    }

    /// Drop one open handle's reference. The object is
    /// freed when the last handle closes after unlink.
    fn close(&mut self, sem_id: u64) {
        let free = match self.sems.get_mut(&sem_id) {
            Some(sem) => {
                sem.refs = sem.refs.saturating_sub(1);
                sem.refs == 0 && !sem.named
            }
            None => false,
        };
        if free {
            self.sems.remove(&sem_id);
        }
    }

    /// Remove the name at once. Open handles keep the
    /// semaphore; the name is free for a fresh create.
    fn unlink(&mut self, name: &str) -> Result<i64, DarwinError> {
        if name.len() > PSEMNAMLEN {
            return Err(errno("sem_unlink", ENAMETOOLONG));
        }
        let id = self.names.remove(name).ok_or(errno("sem_unlink", ENOENT))?;
        let free = match self.sems.get_mut(&id) {
            Some(sem) => {
                sem.named = false;
                sem.refs == 0
            }
            None => false,
        };
        if free {
            self.sems.remove(&id);
        }
        Ok(0)
    }

    /// Value and waiter count of the semaphore currently
    /// bound to `name`.
    fn state(&self, name: &str) -> Option<(i32, usize)> {
        let id = self.names.get(name)?;
        self.sems.get(id).map(|s| (s.value, s.waiters.len()))
    }
}

// ---------------------------------------------------------------
// Audit state
// ---------------------------------------------------------------

/// `struct auditinfo_addr` fields the batch keeps: the audit
/// user id and the success/failure preselection masks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AuditInfo5 {
    pub auid: u32,
    pub mask_success: u32,
    pub mask_failure: u32,
}

// ---------------------------------------------------------------
// The batch
// ---------------------------------------------------------------

/// Syscall numbers this batch dispatches.
pub const IPC_BATCH_NUMBERS: &[u32] = &[
    50, 85, 165, 250, 251, 252, 253, 254, 255, 256, 258, 259, 260, 261, 262, 263, 264, 265,
    266, 267, 268, 269, 270, 271, 272, 273, 324, 325, 330, 337, 338, 339, 340, 345, 346, 347,
    350, 351, 353, 354, 357, 358, 359, 364,
];

/// The IPC/audit batch dispatcher and its state.
#[derive(Debug)]
pub struct IpcBatch5 {
    sem_sets: HashMap<i64, SemSet5>,
    msg_queues: HashMap<i64, MsgQueue5>,
    shm_segs: HashMap<i64, ShmSeg5>,
    next_sem_id: i64,
    next_msg_id: i64,
    next_shm_id: i64,
    /// Attach address -> segment id, for shmdt.
    attachments: HashMap<u64, i64>,
    /// The shared named-semaphore namespace: one world per
    /// guest system, cloned into every process instance.
    sem_world: std::rc::Rc<std::cell::RefCell<NamedSemWorld5>>,
    /// This process's open named-sem handles: handle ->
    /// semaphore id in the shared world.
    sem_handles: HashMap<u64, u64>,
    /// Live POSIX shm names: name -> object id.
    shm_names: HashMap<String, u64>,
    named_shm: HashMap<u64, NamedShm5>,
    next_shm_obj: u64,
    /// Open shm fds: fd -> object id.
    shm_fds: HashMap<i32, u64>,
    next_shm_fd: i32,
    login_name: String,
    swap_attempts: u64,
    quotas: HashMap<u32, (u64, u64)>,
    inherit_ranges: Vec<(u64, u64, i32)>,
    mlock_flags: i32,
    pending_signals: VecDeque<i32>,
    audit: AuditInfo5,
    audit_policy: u32,
    audit_class: u32,
    audit_records: Vec<Vec<u8>>,
    auditctl_path: String,
    owners: HashMap<String, (u32, u32)>,
    pub call_log: Vec<(u32, &'static str)>,
    /// Host directory holding guest data; statfs64 reads
    /// its host filesystem when set (same source as the
    /// round-4 statfs surface).
    host_storage_dir: Option<std::path::PathBuf>,
}

impl Default for IpcBatch5 {
    fn default() -> Self {
        Self::new()
    }
}

impl IpcBatch5 {
    pub fn new() -> Self {
        Self::with_sem_world(std::rc::Rc::new(std::cell::RefCell::new(
            NamedSemWorld5::new(),
        )))
    }

    /// A batch over an existing named-semaphore world: the
    /// multi-process entry point. Every process instance
    /// built over one world opens the same semaphores.
    pub fn with_sem_world(
        sem_world: std::rc::Rc<std::cell::RefCell<NamedSemWorld5>>,
    ) -> Self {
        Self {
            sem_sets: HashMap::new(),
            msg_queues: HashMap::new(),
            shm_segs: HashMap::new(),
            next_sem_id: 1,
            next_msg_id: 1,
            next_shm_id: 1,
            attachments: HashMap::new(),
            sem_world,
            sem_handles: HashMap::new(),
            shm_names: HashMap::new(),
            named_shm: HashMap::new(),
            next_shm_obj: 1,
            shm_fds: HashMap::new(),
            next_shm_fd: 100,
            login_name: "mobile".to_string(),
            swap_attempts: 0,
            quotas: HashMap::new(),
            inherit_ranges: Vec::new(),
            mlock_flags: 0,
            pending_signals: VecDeque::new(),
            audit: AuditInfo5 {
                auid: 501,
                mask_success: 0,
                mask_failure: 0,
            },
            audit_policy: 0,
            audit_class: 0,
            audit_records: Vec::new(),
            auditctl_path: String::new(),
            owners: HashMap::new(),
            call_log: Vec::new(),
            host_storage_dir: None,
        }
    }

    /// Point statfs64 at the host directory holding guest
    /// data (the sandbox base).
    pub fn set_host_storage_dir(&mut self, dir: Option<std::path::PathBuf>) {
        self.host_storage_dir = dir;
    }

    /// A fresh process instance over the same
    /// named-semaphore world: named semaphores opened here
    /// and in `self` are the same semaphores, while handles
    /// and the rest of the batch state stay per-process.
    pub fn new_process(&self) -> Self {
        Self::with_sem_world(self.sem_world.clone())
    }

    /// The shared named-semaphore world this process opens
    /// semaphores in.
    pub fn sem_world(&self) -> std::rc::Rc<std::cell::RefCell<NamedSemWorld5>> {
        self.sem_world.clone()
    }

    // ------------------------------------------------------- SysV sem

    fn semget(&mut self, key: i64, nsems: i32, flags: i32) -> Result<i64, DarwinError> {
        if nsems < 0 {
            return Err(errno("semget", EINVAL));
        }
        if key != IPC_PRIVATE {
            if let Some((id, set)) = self
                .sem_sets
                .iter()
                .find(|(_, s)| s.key == key && !s.removed)
            {
                if flags & IPC_CREAT != 0 && flags & IPC_EXCL != 0 {
                    return Err(errno("semget", EEXIST));
                }
                if nsems > 0 && nsems as usize > set.values.len() {
                    return Err(errno("semget", EINVAL));
                }
                return Ok(*id);
            }
        }
        if flags & IPC_CREAT == 0 && key != IPC_PRIVATE {
            return Err(errno("semget", ENOENT));
        }
        if nsems == 0 {
            return Err(errno("semget", EINVAL));
        }
        let id = self.next_sem_id;
        self.next_sem_id += 1;
        self.sem_sets.insert(
            id,
            SemSet5 {
                key,
                values: vec![0; nsems as usize],
                last_pid: 0,
                undo: HashMap::new(),
                waiters: 0,
                removed: false,
            },
        );
        Ok(id)
    }

    fn semop(&mut self, id: i64, ops: &[(i32, i32, i32)], pid: u64) -> Result<i64, DarwinError> {
        let set = self
            .sem_sets
            .get_mut(&id)
            .filter(|s| !s.removed)
            .ok_or(errno("semop", EINVAL))?;
        // Validate every op first: the set changes atomically.
        let mut trial = set.values.clone();
        for (num, op, _flg) in ops {
            let idx = *num as usize;
            if *num < 0 || idx >= trial.len() {
                return Err(errno("semop", EINVAL));
            }
            if *op > 0 {
                trial[idx] += op;
            } else if *op < 0 {
                if trial[idx] + op < 0 {
                    if ops.iter().any(|(_, _, f)| f & IPC_NOWAIT != 0) {
                        return Err(errno("semop", EAGAIN));
                    }
                    set.waiters += 1;
                    return Err(errno("semop", EAGAIN));
                }
                trial[idx] += op;
            } else if trial[idx] != 0 {
                if ops.iter().any(|(_, _, f)| f & IPC_NOWAIT != 0) {
                    return Err(errno("semop", EAGAIN));
                }
                set.waiters += 1;
                return Err(errno("semop", EAGAIN));
            }
        }
        set.values = trial;
        set.last_pid = pid;
        // Record SEM_UNDO adjustments for this process.
        for (num, op, flg) in ops {
            if flg & SEM_UNDO != 0 && *op != 0 {
                let entry = set
                    .undo
                    .entry(pid)
                    .or_insert_with(|| vec![0; set.values.len()]);
                entry[*num as usize] -= op;
            }
        }
        Ok(0)
    }

    /// Apply a process's SEM_UNDO adjustments (process exit).
    pub fn apply_sem_undo(&mut self, pid: u64) -> usize {
        let mut applied = 0;
        for set in self.sem_sets.values_mut() {
            if let Some(adj) = set.undo.remove(&pid) {
                for (i, d) in adj.iter().enumerate() {
                    if *d != 0 {
                        set.values[i] = (set.values[i] + d).max(0);
                        applied += 1;
                    }
                }
            }
        }
        applied
    }

    fn semctl(
        &mut self,
        id: i64,
        num: i32,
        cmd: i32,
        value: u64,
        bytes: &[u8],
    ) -> Result<i64, DarwinError> {
        let set = self
            .sem_sets
            .get_mut(&id)
            .filter(|s| !s.removed)
            .ok_or(errno("semctl", EINVAL))?;
        match cmd {
            IPC_RMID => {
                set.removed = true;
                Ok(0)
            }
            GETVAL => {
                let idx = num as usize;
                if num < 0 || idx >= set.values.len() {
                    return Err(errno("semctl", EINVAL));
                }
                Ok(set.values[idx] as i64)
            }
            SETVAL => {
                let idx = num as usize;
                if num < 0 || idx >= set.values.len() {
                    return Err(errno("semctl", EINVAL));
                }
                set.values[idx] = value as i32;
                Ok(0)
            }
            GETALL => Ok(set.values.iter().map(|v| *v as i64).sum()),
            SETALL => {
                if bytes.len() < set.values.len() * 2 {
                    return Err(errno("semctl", EINVAL));
                }
                for (i, v) in set.values.iter_mut().enumerate() {
                    *v = u16::from_le_bytes([bytes[i * 2], bytes[i * 2 + 1]]) as i32;
                }
                Ok(0)
            }
            GETPID => Ok(set.last_pid as i64),
            GETNCNT => Ok(set.waiters as i64),
            IPC_STAT => Ok(set.values.len() as i64),
            _ => Err(errno("semctl", EINVAL)),
        }
    }

    // ------------------------------------------------------- SysV msg

    fn msgget(&mut self, key: i64, flags: i32) -> Result<i64, DarwinError> {
        if key != IPC_PRIVATE {
            if let Some((id, _)) = self
                .msg_queues
                .iter()
                .find(|(_, q)| q.key == key && !q.removed)
            {
                if flags & IPC_CREAT != 0 && flags & IPC_EXCL != 0 {
                    return Err(errno("msgget", EEXIST));
                }
                return Ok(*id);
            }
            if flags & IPC_CREAT == 0 {
                return Err(errno("msgget", ENOENT));
            }
        }
        let id = self.next_msg_id;
        self.next_msg_id += 1;
        self.msg_queues.insert(
            id,
            MsgQueue5 {
                key,
                messages: VecDeque::new(),
                removed: false,
            },
        );
        Ok(id)
    }

    fn msgsnd(
        &mut self,
        id: i64,
        mtype: i64,
        bytes: &[u8],
        flags: i32,
    ) -> Result<i64, DarwinError> {
        if mtype <= 0 {
            return Err(errno("msgsnd", EINVAL));
        }
        if bytes.len() > MSGMAX {
            return Err(errno("msgsnd", EINVAL));
        }
        let queue = self
            .msg_queues
            .get_mut(&id)
            .filter(|q| !q.removed)
            .ok_or(errno("msgsnd", EINVAL))?;
        let queued_bytes: usize = queue.messages.iter().map(|m| m.bytes.len()).sum();
        if queued_bytes + bytes.len() > MSGMAX * 16 {
            if flags & IPC_NOWAIT != 0 {
                return Err(errno("msgsnd", EAGAIN));
            }
            return Err(errno("msgsnd", EAGAIN));
        }
        queue.messages.push_back(Msg5 {
            mtype,
            bytes: bytes.to_vec(),
        });
        Ok(0)
    }

    fn msgrcv(
        &mut self,
        id: i64,
        max_len: usize,
        msgtyp: i64,
        flags: i32,
    ) -> Result<(i64, Vec<u8>), DarwinError> {
        let queue = self
            .msg_queues
            .get_mut(&id)
            .filter(|q| !q.removed)
            .ok_or(errno("msgrcv", EINVAL))?;
        let pos = if msgtyp == 0 {
            if queue.messages.is_empty() {
                None
            } else {
                Some(0)
            }
        } else if msgtyp > 0 {
            queue.messages.iter().position(|m| m.mtype == msgtyp)
        } else {
            // Lowest type not greater than |msgtyp|.
            let bound = msgtyp.unsigned_abs() as i64;
            queue
                .messages
                .iter()
                .enumerate()
                .filter(|(_, m)| m.mtype <= bound)
                .min_by_key(|(_, m)| m.mtype)
                .map(|(i, _)| i)
        };
        let pos = match pos {
            Some(p) => p,
            None => {
                if flags & IPC_NOWAIT != 0 {
                    return Err(errno("msgrcv", ENOMSG));
                }
                return Err(errno("msgrcv", ENOMSG));
            }
        };
        let msg = queue.messages.remove(pos).expect("position checked");
        if msg.bytes.len() > max_len && flags & MSG_NOERROR == 0 {
            // The message stays queued, as in the kernel.
            queue.messages.insert(pos, msg);
            return Err(errno("msgrcv", EINVAL));
        }
        let mut out = msg.bytes;
        out.truncate(max_len);
        Ok((msg.mtype, out))
    }

    fn msgctl(&mut self, id: i64, cmd: i32) -> Result<i64, DarwinError> {
        let queue = self
            .msg_queues
            .get_mut(&id)
            .filter(|q| !q.removed)
            .ok_or(errno("msgctl", EINVAL))?;
        match cmd {
            IPC_RMID => {
                queue.removed = true;
                Ok(0)
            }
            IPC_STAT => Ok(queue.messages.len() as i64),
            _ => Err(errno("msgctl", EINVAL)),
        }
    }

    // ------------------------------------------------------- SysV shm

    fn shmget(&mut self, key: i64, size: usize, flags: i32) -> Result<i64, DarwinError> {
        if key != IPC_PRIVATE {
            if let Some((id, seg)) = self
                .shm_segs
                .iter()
                .find(|(_, s)| s.key == key && !s.marked_destroy)
            {
                if flags & IPC_CREAT != 0 && flags & IPC_EXCL != 0 {
                    return Err(errno("shmget", EEXIST));
                }
                if size > seg.bytes.len() {
                    return Err(errno("shmget", EINVAL));
                }
                return Ok(*id);
            }
            if flags & IPC_CREAT == 0 {
                return Err(errno("shmget", ENOENT));
            }
        }
        if size == 0 {
            return Err(errno("shmget", EINVAL));
        }
        let id = self.next_shm_id;
        self.next_shm_id += 1;
        self.shm_segs.insert(
            id,
            ShmSeg5 {
                key,
                bytes: vec![0; size],
                attaches: 0,
                marked_destroy: false,
            },
        );
        Ok(id)
    }

    fn shmat(&mut self, id: i64, addr: u64, flags: i32) -> Result<u64, DarwinError> {
        let seg = self
            .shm_segs
            .get_mut(&id)
            .ok_or(errno("shmat", EINVAL))?;
        let attach_addr = if addr == 0 {
            SHM_BASE + (id as u64) * SHM_STRIDE
        } else if flags & SHM_RND != 0 {
            addr & !(SHM_PAGE - 1)
        } else if addr % SHM_PAGE != 0 {
            return Err(errno("shmat", EINVAL));
        } else {
            addr
        };
        seg.attaches += 1;
        self.attachments.insert(attach_addr, id);
        Ok(attach_addr)
    }

    fn shmdt(&mut self, addr: u64) -> Result<i64, DarwinError> {
        let id = self
            .attachments
            .remove(&addr)
            .ok_or(errno("shmdt", EINVAL))?;
        if let Some(seg) = self.shm_segs.get_mut(&id) {
            seg.attaches = seg.attaches.saturating_sub(1);
            if seg.marked_destroy && seg.attaches == 0 {
                self.shm_segs.remove(&id);
            }
        }
        Ok(0)
    }

    fn shmctl(&mut self, id: i64, cmd: i32) -> Result<i64, DarwinError> {
        match cmd {
            IPC_RMID => {
                let seg = self.shm_segs.get_mut(&id).ok_or(errno("shmctl", EINVAL))?;
                seg.marked_destroy = true;
                if seg.attaches == 0 {
                    self.shm_segs.remove(&id);
                }
                Ok(0)
            }
            IPC_STAT => {
                let seg = self.shm_segs.get(&id).ok_or(errno("shmctl", EINVAL))?;
                Ok(seg.bytes.len() as i64)
            }
            _ => Err(errno("shmctl", EINVAL)),
        }
    }

    /// Write through an attached segment (the host-side view
    /// of the guest's shared mapping).
    pub fn shm_write(&mut self, addr: u64, offset: usize, bytes: &[u8]) -> Result<usize, DarwinError> {
        let id = *self.attachments.get(&addr).ok_or(errno("shm_write", EINVAL))?;
        let seg = self.shm_segs.get_mut(&id).ok_or(errno("shm_write", EINVAL))?;
        if offset + bytes.len() > seg.bytes.len() {
            return Err(errno("shm_write", EINVAL));
        }
        seg.bytes[offset..offset + bytes.len()].copy_from_slice(bytes);
        Ok(bytes.len())
    }

    /// Read through an attached segment.
    pub fn shm_read(&self, addr: u64, offset: usize, len: usize) -> Result<Vec<u8>, DarwinError> {
        let id = *self.attachments.get(&addr).ok_or(errno("shm_read", EINVAL))?;
        let seg = self.shm_segs.get(&id).ok_or(errno("shm_read", EINVAL))?;
        if offset + len > seg.bytes.len() {
            return Err(errno("shm_read", EINVAL));
        }
        Ok(seg.bytes[offset..offset + len].to_vec())
    }

    // ------------------------------------------------------- POSIX

    fn sem_open(&mut self, name: &str, flags: i32, value: u32) -> Result<u64, DarwinError> {
        let (handle, sem_id) = self.sem_world.borrow_mut().open(name, flags, value)?;
        self.sem_handles.insert(handle, sem_id);
        Ok(handle)
    }

    fn sem_id(&self, handle: u64) -> Result<u64, DarwinError> {
        self.sem_handles
            .get(&handle)
            .copied()
            .ok_or(errno("sem", EINVAL))
    }

    /// `sem_wait`: decrements when the value is positive;
    /// otherwise the caller is recorded as a waiter and the
    /// call reports would-block (the runtime never blocks a
    /// host thread on a guest semaphore).
    fn sem_wait(&mut self, handle: u64, waiter: u64) -> Result<i64, DarwinError> {
        let sem_id = self.sem_id(handle)?;
        self.sem_world.borrow_mut().wait(sem_id, waiter)
    }

    fn sem_trywait(&mut self, handle: u64) -> Result<i64, DarwinError> {
        let sem_id = self.sem_id(handle)?;
        self.sem_world.borrow_mut().trywait(sem_id)
    }

    /// `sem_post`: wakes the longest-waiting waiter first;
    /// with no waiters the value increments, refusing with
    /// EOVERFLOW at `SEM_VALUE_MAX`.
    fn sem_post(&mut self, handle: u64) -> Result<i64, DarwinError> {
        let sem_id = self.sem_id(handle)?;
        self.sem_world.borrow_mut().post(sem_id)
    }

    fn sem_close(&mut self, handle: u64) -> Result<i64, DarwinError> {
        let sem_id = self
            .sem_handles
            .remove(&handle)
            .ok_or(errno("sem_close", EINVAL))?;
        self.sem_world.borrow_mut().close(sem_id);
        Ok(0)
    }

    fn sem_unlink(&mut self, name: &str) -> Result<i64, DarwinError> {
        self.sem_world.borrow_mut().unlink(name)
    }

    fn shm_open(&mut self, name: &str, flags: i32) -> Result<i32, DarwinError> {
        let obj_id = match self.shm_names.get(name) {
            Some(id) => {
                if flags & O_CREAT != 0 && flags & O_EXCL != 0 {
                    return Err(errno("shm_open", EEXIST));
                }
                *id
            }
            None => {
                if flags & O_CREAT == 0 {
                    return Err(errno("shm_open", ENOENT));
                }
                let id = self.next_shm_obj;
                self.next_shm_obj += 1;
                self.named_shm.insert(
                    id,
                    NamedShm5 {
                        bytes: Vec::new(),
                        refs: 0,
                        named: true,
                    },
                );
                self.shm_names.insert(name.to_string(), id);
                id
            }
        };
        let fd = self.next_shm_fd;
        self.next_shm_fd += 1;
        self.named_shm.get_mut(&obj_id).expect("named shm exists").refs += 1;
        self.shm_fds.insert(fd, obj_id);
        Ok(fd)
    }

    fn shm_unlink(&mut self, name: &str) -> Result<i64, DarwinError> {
        let id = self.shm_names.remove(name).ok_or(errno("shm_unlink", ENOENT))?;
        let free = match self.named_shm.get_mut(&id) {
            Some(shm) => {
                shm.named = false;
                shm.refs == 0
            }
            None => false,
        };
        if free {
            self.named_shm.remove(&id);
        }
        Ok(0)
    }

    fn shm_obj(&self, fd: i32, call: &'static str) -> Result<u64, DarwinError> {
        self.shm_fds.get(&fd).copied().ok_or(errno(call, EINVAL))
    }

    /// Size a POSIX shm object through its fd (`ftruncate` on
    /// a shm fd is how POSIX sizes the object).
    pub fn shm_truncate(&mut self, fd: i32, len: usize) -> Result<i64, DarwinError> {
        let id = self.shm_obj(fd, "shm_truncate")?;
        let shm = self.named_shm.get_mut(&id).ok_or(errno("shm_truncate", EINVAL))?;
        shm.bytes.resize(len, 0);
        Ok(0)
    }

    /// Write a POSIX shm object through its fd.
    pub fn shm_fd_write(&mut self, fd: i32, offset: usize, bytes: &[u8]) -> Result<usize, DarwinError> {
        let id = self.shm_obj(fd, "shm_fd_write")?;
        let shm = self.named_shm.get_mut(&id).ok_or(errno("shm_fd_write", EINVAL))?;
        if offset + bytes.len() > shm.bytes.len() {
            return Err(errno("shm_fd_write", EINVAL));
        }
        shm.bytes[offset..offset + bytes.len()].copy_from_slice(bytes);
        Ok(bytes.len())
    }

    /// Read a POSIX shm object through its fd.
    pub fn shm_fd_read(&self, fd: i32, offset: usize, len: usize) -> Result<Vec<u8>, DarwinError> {
        let id = self.shm_obj(fd, "shm_fd_read")?;
        let shm = self.named_shm.get(&id).ok_or(errno("shm_fd_read", EINVAL))?;
        if offset + len > shm.bytes.len() {
            return Err(errno("shm_fd_read", EINVAL));
        }
        Ok(shm.bytes[offset..offset + len].to_vec())
    }

    // ------------------------------------------------------- misc

    /// Queue a signal for `__sigwait` (the guest's raise path
    /// records it here instead of delivering immediately).
    pub fn raise_pending(&mut self, signum: i32) {
        self.pending_signals.push_back(signum);
    }

    fn sigwait(&mut self, mask: u64) -> Result<i64, DarwinError> {
        let pos = self
            .pending_signals
            .iter()
            .position(|s| *s >= 1 && *s < 64 && (mask >> (*s - 1)) & 1 == 1);
        match pos {
            Some(p) => Ok(self.pending_signals.remove(p).expect("position") as i64),
            None => Err(errno("__sigwait", EAGAIN)),
        }
    }

    fn sendfile(
        &mut self,
        table: &mut GuestFdTable,
        in_fd: i32,
        out_fd: i32,
        offset: i64,
        len: usize,
    ) -> Result<i64, DarwinError> {
        if offset >= 0 {
            table.lseek(in_fd, offset, 0)?;
        }
        let data = table.read(in_fd, len)?;
        let written = table.write(out_fd, &data)?;
        Ok(written as i64)
    }

    fn statfs64(&self, table: &GuestFdTable) -> GuestStatfs {
        // Same host source as statfs; this surface's prior
        // fixed geometry (2^20 blocks, 2^16 files) is the
        // fallback when host storage is unavailable.
        crate::round4::guest_statfs_for(
            table,
            self.host_storage_dir.as_deref(),
            1 << 20,
            1 << 16,
        )
    }

    fn quotactl(&mut self, cmd: i32, uid: u32, table: &GuestFdTable) -> Result<i64, DarwinError> {
        match cmd & 0xff00 {
            Q_SETQUOTA => {
                self.quotas.insert(uid, (0, 0));
                Ok(0)
            }
            Q_SETUSE => Ok(0),
            Q_SYNC => Ok(0),
            Q_GETQUOTA => {
                let (block_limit, _inode_limit) =
                    self.quotas.get(&uid).copied().ok_or(errno("quotactl", ENOENT))?;
                let used_blocks: u64 = table
                    .file_names()
                    .iter()
                    .filter_map(|n| table.file_bytes(n))
                    .map(|b| (b.len() as u64).div_ceil(512))
                    .sum();
                if block_limit > 0 && used_blocks > block_limit {
                    return Err(errno("quotactl", EDQUOT));
                }
                Ok(used_blocks as i64)
            }
            _ => Err(errno("quotactl", EINVAL)),
        }
    }

    /// Set a uid's block quota (the `Q_SETQUOTA` payload the
    /// dispatch carries in `value`).
    pub fn set_quota(&mut self, uid: u32, block_limit: u64, inode_limit: u64) {
        self.quotas.insert(uid, (block_limit, inode_limit));
    }

    /// Dispatch one batch syscall by number.
    pub fn dispatch(
        &mut self,
        table: &mut GuestFdTable,
        number: u32,
        args: &IpcArgs5,
    ) -> Result<i64, DarwinError> {
        let name = crate::syscalls::syscall_name(number)
            .ok_or(DarwinError::UnsupportedSyscall(number))?;
        if !IPC_BATCH_NUMBERS.contains(&number) {
            return Err(DarwinError::UnsupportedSyscall(number));
        }
        self.call_log.push((number, name));
        match number {
            50 => {
                // setlogin
                if args.name.is_empty() {
                    return Err(errno("setlogin", EINVAL));
                }
                self.login_name = args.name.clone();
                Ok(0)
            }
            85 => {
                // swapon: the guest runs unprivileged.
                self.swap_attempts += 1;
                Err(errno("swapon", EPERM))
            }
            165 => self.quotactl(args.cmd, args.value as u32, table),
            250 => {
                // minherit
                if !(INHERIT_SHARE..=INHERIT_NONE).contains(&args.cmd) {
                    return Err(errno("minherit", EINVAL));
                }
                self.inherit_ranges
                    .push((args.value, args.value + args.len as u64, args.cmd));
                Ok(0)
            }
            251 => {
                // semsys: which selects the operation.
                match args.cmd {
                    0 => self.semctl(args.id, args.value as i32, args.value2 as i32, 0, &args.bytes),
                    1 => self.semget(args.key, args.value as i32, args.flags),
                    2 => self.semop(args.id, &args.semops, args.value),
                    _ => Err(errno("semsys", EINVAL)),
                }
            }
            252 => match args.cmd {
                0 => self.msgctl(args.id, args.value as i32),
                1 => self.msgget(args.key, args.flags),
                2 => self.msgsnd(args.id, args.mtype, &args.bytes, args.flags),
                3 => self.msgrcv(args.id, args.len, args.mtype, args.flags).map(|(_, b)| b.len() as i64),
                _ => Err(errno("msgsys", EINVAL)),
            },
            253 => match args.cmd {
                0 => self.shmat(args.id, args.value, args.flags).map(|a| a as i64),
                1 => self.shmctl(args.id, args.value as i32),
                2 => self.shmdt(args.value),
                3 => self.shmget(args.key, args.len, args.flags),
                _ => Err(errno("shmsys", EINVAL)),
            },
            254 => self.semctl(args.id, args.value as i32, args.cmd, args.value2, &args.bytes),
            255 => self.semget(args.key, args.value as i32, args.flags),
            256 => self.semop(args.id, &args.semops, args.value),
            258 => self.msgctl(args.id, args.cmd),
            259 => self.msgget(args.key, args.flags),
            260 => self.msgsnd(args.id, args.mtype, &args.bytes, args.flags),
            261 => self
                .msgrcv(args.id, args.len, args.mtype, args.flags)
                .map(|(_, b)| b.len() as i64),
            262 => self.shmat(args.id, args.value, args.flags).map(|a| a as i64),
            263 => self.shmctl(args.id, args.cmd),
            264 => self.shmdt(args.value),
            265 => self.shmget(args.key, args.len, args.flags),
            266 => self.shm_open(&args.name, args.flags).map(|fd| fd as i64),
            267 => self.shm_unlink(&args.name),
            268 => self
                .sem_open(&args.name, args.flags, args.value as u32)
                .map(|h| h as i64),
            269 => self.sem_close(args.value),
            270 => self.sem_unlink(&args.name),
            271 => self.sem_wait(args.value, args.value2),
            272 => self.sem_trywait(args.value),
            273 => self.sem_post(args.value),
            324 => {
                if args.cmd & !(MCL_CURRENT | MCL_FUTURE) != 0 {
                    return Err(errno("mlockall", EINVAL));
                }
                self.mlock_flags = args.cmd;
                Ok(0)
            }
            325 => {
                self.mlock_flags = 0;
                Ok(0)
            }
            330 => self.sigwait(args.mask),
            337 => self.sendfile(table, args.fd, args.fd2, args.offset, args.len),
            338 | 340 => table.stat(&args.path).map(|s| s.size as i64),
            339 => table.fstat(args.fd).map(|s| s.size as i64),
            345 | 346 | 347 => {
                let fs = self.statfs64(table);
                Ok(fs.free_blocks as i64)
            }
            350 => {
                if args.bytes.is_empty() {
                    return Err(errno("audit", EINVAL));
                }
                self.audit_records.push(args.bytes.clone());
                Ok(0)
            }
            351 => match args.cmd {
                A_GETPOLICY => Ok(self.audit_policy as i64),
                A_SETPOLICY => {
                    self.audit_policy = args.value as u32;
                    Ok(0)
                }
                A_GETKMASK => Ok(self.audit.mask_success as i64),
                A_SETKMASK => {
                    self.audit.mask_success = args.value as u32;
                    self.audit.mask_failure = args.value2 as u32;
                    Ok(0)
                }
                A_GETCLASS => Ok(self.audit_class as i64),
                A_SETCLASS => {
                    self.audit_class = args.value as u32;
                    Ok(0)
                }
                _ => Err(errno("auditon", EINVAL)),
            },
            353 => Ok(self.audit.auid as i64),
            354 => {
                self.audit.auid = args.value as u32;
                Ok(0)
            }
            357 => Ok(((self.audit.mask_failure as i64) << 32) | self.audit.mask_success as i64),
            358 => {
                self.audit.mask_success = (args.value & 0xffff_ffff) as u32;
                self.audit.mask_failure = (args.value >> 32) as u32;
                Ok(0)
            }
            359 => {
                self.auditctl_path = args.path.clone();
                Ok(0)
            }
            364 => {
                // lchown: record ownership; the path must exist.
                if table.file_bytes(&args.path).is_none()
                    && !table.dir_names().iter().any(|d| d == &args.path)
                {
                    return Err(errno("lchown", ENOENT));
                }
                self.owners
                    .insert(args.path.clone(), (args.value as u32, args.value2 as u32));
                Ok(0)
            }
            _ => Err(DarwinError::UnsupportedSyscall(number)),
        }
    }

    /// The login name set by `setlogin` (default "mobile").
    pub fn login_name(&self) -> &str {
        &self.login_name
    }

    /// Current mlockall flags.
    pub fn mlock_flags(&self) -> i32 {
        self.mlock_flags
    }

    /// Audit state snapshot.
    pub fn audit_info(&self) -> AuditInfo5 {
        self.audit
    }

    /// Audit records submitted through `audit`.
    pub fn audit_record_count(&self) -> usize {
        self.audit_records.len()
    }

    /// Owner recorded by `lchown` for a path.
    pub fn owner_of(&self, path: &str) -> Option<(u32, u32)> {
        self.owners.get(path).copied()
    }

    /// Semaphore values of a set (test/inspection view).
    pub fn sem_values(&self, id: i64) -> Option<Vec<i32>> {
        self.sem_sets.get(&id).map(|s| s.values.clone())
    }

    /// Messages queued on a queue (test/inspection view).
    pub fn msg_count(&self, id: i64) -> usize {
        self.msg_queues
            .get(&id)
            .map(|q| q.messages.len())
            .unwrap_or(0)
    }

    /// Receive with the message type returned (the dispatch
    /// form returns only the byte count, as the syscall does).
    pub fn msgrcv_typed(
        &mut self,
        id: i64,
        max_len: usize,
        msgtyp: i64,
        flags: i32,
    ) -> Result<(i64, Vec<u8>), DarwinError> {
        self.msgrcv(id, max_len, msgtyp, flags)
    }

    /// Named semaphore value and waiter count.
    pub fn named_sem_state(&self, name: &str) -> Option<(i32, usize)> {
        self.sem_world.borrow().state(name)
    }
}

// ---------------------------------------------------------------
// Mach port set membership transfers
// ---------------------------------------------------------------

/// Port set membership transfers over the real registry:
/// moving every member of one set into another, and set
/// algebra over membership snapshots.
pub struct PortSetTransfer5;

impl PortSetTransfer5 {
    /// Move every member of `from_set` into `to_set`.
    /// Returns how many ports moved. A port already in the
    /// destination stays (membership is single-set in Mach,
    /// so the move is a re-home, not a copy).
    pub fn move_all(
        registry: &mut MachPortRegistry,
        from_set: u32,
        to_set: u32,
    ) -> Result<usize, MachPortError> {
        let members = registry
            .set_members(from_set)
            .ok_or(MachPortError::NotAPortSet(from_set))?;
        if registry.set_members(to_set).is_none() {
            return Err(MachPortError::NotAPortSet(to_set));
        }
        let mut moved = 0;
        for port in members {
            registry.move_member(port, to_set)?;
            moved += 1;
        }
        Ok(moved)
    }

    /// Members present in both sets (empty for disjoint sets,
    /// which is the normal Mach case: a port has one set).
    pub fn intersection(registry: &MachPortRegistry, a: u32, b: u32) -> Vec<u32> {
        let ma: HashSet<u32> = registry.set_members(a).unwrap_or_default().into_iter().collect();
        let mb: HashSet<u32> = registry.set_members(b).unwrap_or_default().into_iter().collect();
        let mut out: Vec<u32> = ma.intersection(&mb).copied().collect();
        out.sort_unstable();
        out
    }

    /// Members of `a` that are not members of `b`.
    pub fn difference(registry: &MachPortRegistry, a: u32, b: u32) -> Vec<u32> {
        let ma: HashSet<u32> = registry.set_members(a).unwrap_or_default().into_iter().collect();
        let mb: HashSet<u32> = registry.set_members(b).unwrap_or_default().into_iter().collect();
        let mut out: Vec<u32> = ma.difference(&mb).copied().collect();
        out.sort_unstable();
        out
    }

    /// Snapshot every set's membership as (set, sorted members).
    pub fn snapshot(registry: &MachPortRegistry, sets: &[u32]) -> Vec<(u32, Vec<u32>)> {
        sets.iter()
            .map(|s| {
                let mut members = registry.set_members(*s).unwrap_or_default();
                members.sort_unstable();
                (*s, members)
            })
            .collect()
    }
}

// ---------------------------------------------------------------
// Notify coalescing
// ---------------------------------------------------------------

/// One coalesced delivery: the name, how many posts folded
/// into it, and the last payload seen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoalescedDelivery5 {
    pub name: String,
    pub count: usize,
    pub payload: Vec<u8>,
}

/// Notify coalescing on a caller-driven clock: repeated
/// posts of one name inside the window fold into a single
/// delivery carrying the latest payload and the fold count.
/// `flush` delivers everything whose window has closed,
/// through the real `Notifyd`.
#[derive(Debug)]
pub struct NotifyCoalescer5 {
    window: f64,
    pending: HashMap<String, (usize, Vec<u8>, f64)>,
    delivered: Vec<CoalescedDelivery5>,
}

impl NotifyCoalescer5 {
    pub fn new(window: f64) -> Self {
        Self {
            window,
            pending: HashMap::new(),
            delivered: Vec::new(),
        }
    }

    /// Post at time `now`. The first post of a name opens its
    /// window; later posts inside the window fold in.
    pub fn post(&mut self, name: &str, payload: Vec<u8>, now: f64) {
        let entry = self
            .pending
            .entry(name.to_string())
            .or_insert((0, Vec::new(), now));
        entry.0 += 1;
        entry.1 = payload;
    }

    /// Deliver every name whose window closed by `now`
    /// through `notifyd`. Returns the deliveries made.
    pub fn flush(&mut self, notifyd: &mut Notifyd, now: f64) -> Vec<CoalescedDelivery5> {
        let mut due: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, (_, _, opened))| now - opened >= self.window)
            .map(|(name, _)| name.clone())
            .collect();
        due.sort();
        let mut out = Vec::new();
        for name in due {
            let (count, payload, _) = self.pending.remove(&name).expect("due name");
            notifyd.post(&name, payload.clone());
            let delivery = CoalescedDelivery5 {
                name,
                count,
                payload,
            };
            self.delivered.push(delivery.clone());
            out.push(delivery);
        }
        out
    }

    /// Names still inside their window.
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Every delivery made so far.
    pub fn delivered(&self) -> &[CoalescedDelivery5] {
        &self.delivered
    }
}

// ---------------------------------------------------------------
// Sandbox path evaluation
// ---------------------------------------------------------------

/// One sandbox path rule: allow or deny an operation under a
/// path prefix. Longer prefixes win over shorter ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxPathRule5 {
    pub prefix: String,
    pub operation: SandboxOperation,
    pub allow: bool,
}

/// Sandbox path evaluation: lexical normalization (`.` and
/// `..` resolved without touching a filesystem; escaping
/// above the root is a denial), then longest-prefix rule
/// matching, then the profile's operation check as the
/// fallback. A path rule can narrow the profile but never
/// widen it: an allow rule still needs the profile to allow
/// the operation.
#[derive(Debug, Default)]
pub struct SandboxPaths5 {
    rules: Vec<SandboxPathRule5>,
}

impl SandboxPaths5 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_rule(&mut self, prefix: &str, operation: SandboxOperation, allow: bool) {
        self.rules.push(SandboxPathRule5 {
            prefix: normalize_path5(prefix).unwrap_or_else(|| prefix.to_string()),
            operation,
            allow,
        });
    }

    /// Evaluate `operation` on `path` for a bundle: normalize,
    /// apply the longest matching path rule, then the
    /// profile. Returns the normalized path on allow.
    pub fn evaluate(
        &self,
        sandbox: &mut Sandbox,
        bundle_id: &str,
        operation: SandboxOperation,
        path: &str,
    ) -> Result<String, DarwinError> {
        let normalized = normalize_path5(path).ok_or(DarwinError::SandboxDenied {
            operation: operation.name().to_string(),
            profile: bundle_id.to_string(),
        })?;
        let best = self
            .rules
            .iter()
            .filter(|r| r.operation == operation && path_under5(&normalized, &r.prefix))
            .max_by_key(|r| r.prefix.len());
        if let Some(rule) = best {
            if !rule.allow {
                return Err(DarwinError::SandboxDenied {
                    operation: operation.name().to_string(),
                    profile: bundle_id.to_string(),
                });
            }
        }
        // The profile still decides: path rules narrow, never widen.
        match sandbox.check(bundle_id, operation) {
            Ok(()) => Ok(normalized),
            Err(err) => Err(err),
        }
    }
    /// Evaluate a guest syscall path: physically resolve it
    /// against the filesystem view first (ENOENT/ENOTDIR
    /// from [`resolve_path5`] surface unchanged, as namei
    /// would report them), then match path rules against
    /// the resolved path, then the profile.
    pub fn evaluate_checked(
        &self,
        sandbox: &mut Sandbox,
        bundle_id: &str,
        operation: SandboxOperation,
        path: &str,
        lookup: &dyn Fn(&str) -> Option<PathNode5>,
    ) -> Result<String, DarwinError> {
        let resolved = resolve_path5(path, ResolveOptions5::lookup(), lookup)?;
        let best = self
            .rules
            .iter()
            .filter(|r| r.operation == operation && path_under5(&resolved, &r.prefix))
            .max_by_key(|r| r.prefix.len());
        if let Some(rule) = best {
            if !rule.allow {
                return Err(DarwinError::SandboxDenied {
                    operation: operation.name().to_string(),
                    profile: bundle_id.to_string(),
                });
            }
        }
        match sandbox.check(bundle_id, operation) {
            Ok(()) => Ok(resolved),
            Err(err) => Err(err),
        }
    }
}

pub const ENOTDIR: i32 = 20;
pub const ELOOP: i32 = 62;

/// What the guest filesystem view reports at one absolute
/// guest path, for physical namei-style resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathNode5 {
    Directory,
    File,
    /// A symlink whose target is this guest path text:
    /// absolute, or relative to the directory containing
    /// the symlink.
    Symlink(String),
}

/// Resolution switches for [`resolve_path5`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolveOptions5 {
    /// Follow a symlink in the final component (stat,
    /// open) or return it as-is (lstat, unlink, readlink).
    pub follow_final: bool,
    /// Let a missing intermediate directory stand as a
    /// not-yet-created directory (mkdir -p style creation).
    /// A `.` or `..` after such a component still fails
    /// ENOENT: the prefix does not exist at lookup time.
    pub allow_missing_intermediates: bool,
}

impl ResolveOptions5 {
    pub fn lookup() -> Self {
        Self {
            follow_final: true,
            allow_missing_intermediates: false,
        }
    }
    pub fn no_follow_final() -> Self {
        Self {
            follow_final: false,
            allow_missing_intermediates: false,
        }
    }
    pub fn create_intermediates() -> Self {
        Self {
            follow_final: false,
            allow_missing_intermediates: true,
        }
    }
}

/// Physical, namei-style resolution of an absolute guest
/// path against a filesystem view, returning the resolved
/// absolute guest path. Components are walked one by one;
/// a component followed by more path (including `.` or
/// `..`) must exist (ENOENT) and be a directory (ENOTDIR)
/// before the walk proceeds, so `/dir/file/..` is ENOTDIR
/// and `/missing/../dir` is ENOENT instead of both
/// collapsing lexically to `/dir`. Intermediate symlinks
/// expand in place, so `..` after a symlink resolves
/// against the target's directory, not the lexical parent.
/// A trailing slash behaves as a trailing `.`. `..` at
/// the root stays at the root: resolution never escapes
/// above `/`. A missing final component is not an error
/// here (creation paths need it); the caller's own lookup
/// reports ENOENT. Symlink expansion is capped at 40
/// (ELOOP). Oracle: iDroid 64774fb (#399).
pub fn resolve_path5(
    path: &str,
    options: ResolveOptions5,
    lookup: &dyn Fn(&str) -> Option<PathNode5>,
) -> Result<String, DarwinError> {
    if path.is_empty() {
        return Err(errno("namei", ENOENT));
    }
    if !path.starts_with('/') {
        return Err(errno("namei", EINVAL));
    }
    let mut queue: std::collections::VecDeque<String> = path
        .split('/')
        .filter(|c| !c.is_empty())
        .map(str::to_string)
        .collect();
    if path.len() > 1 && path.ends_with('/') {
        queue.push_back(".".to_string());
    }
    // Physical directory components walked so far, with a
    // parallel "exists on disk" flag for creation walks.
    let mut current: Vec<String> = Vec::new();
    let mut exists: Vec<bool> = Vec::new();
    let mut expansions = 0u32;
    let join = |parts: &[String]| format!("/{}", parts.join("/"));
    while let Some(component) = queue.pop_front() {
        match component.as_str() {
            "." | ".." => {
                // The prefix must exist and be a directory
                // before `.` or `..` is taken.
                if let Some(&present) = exists.last() {
                    if !present {
                        return Err(errno("namei", ENOENT));
                    }
                    match lookup(&join(&current)) {
                        Some(PathNode5::Directory) => {}
                        Some(PathNode5::File) => return Err(errno("namei", ENOTDIR)),
                        Some(PathNode5::Symlink(_)) => return Err(errno("namei", ENOTDIR)),
                        None => return Err(errno("namei", ENOENT)),
                    }
                }
                if component == ".." {
                    current.pop();
                    exists.pop();
                }
            }
            name => {
                let mut candidate = current.clone();
                candidate.push(name.to_string());
                let candidate_path = join(&candidate);
                let is_final = queue.is_empty();
                match lookup(&candidate_path) {
                    Some(PathNode5::Symlink(target)) if !is_final || options.follow_final => {
                        expansions += 1;
                        if expansions > 40 {
                            return Err(errno("namei", ELOOP));
                        }
                        if target.is_empty() {
                            return Err(errno("namei", ENOENT));
                        }
                        if target.starts_with('/') {
                            current.clear();
                            exists.clear();
                        }
                        let mut target_parts: Vec<String> = target
                            .split('/')
                            .filter(|c| !c.is_empty())
                            .map(str::to_string)
                            .collect();
                        if target.len() > 1 && target.ends_with('/') {
                            target_parts.push(".".to_string());
                        }
                        for part in target_parts.into_iter().rev() {
                            queue.push_front(part);
                        }
                    }
                    Some(PathNode5::Symlink(_)) => return Ok(candidate_path),
                    Some(PathNode5::Directory) => {
                        current.push(name.to_string());
                        exists.push(true);
                        if is_final {
                            return Ok(join(&current));
                        }
                    }
                    Some(PathNode5::File) => {
                        if is_final {
                            return Ok(candidate_path);
                        }
                        return Err(errno("namei", ENOTDIR));
                    }
                    None => {
                        if is_final {
                            return Ok(candidate_path);
                        }
                        if options.allow_missing_intermediates {
                            current.push(name.to_string());
                            exists.push(false);
                        } else {
                            return Err(errno("namei", ENOENT));
                        }
                    }
                }
            }
        }
    }
    Ok(join(&current))
}

/// Lexically normalize an absolute path: collapse `.`, resolve
/// `..` against earlier components, reject escapes above `/`.
/// This stays the rule-prefix and template normalization;
/// guest syscall paths resolve through [`resolve_path5`],
/// which checks each prefix against the filesystem view.
pub fn normalize_path5(path: &str) -> Option<String> {
    if !path.starts_with('/') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    Some(format!("/{}", parts.join("/")))
}

fn path_under5(path: &str, prefix: &str) -> bool {
    if prefix == "/" {
        return true;
    }
    path == prefix || path.starts_with(&format!("{prefix}/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> IpcArgs5 {
        IpcArgs5::default()
    }

    #[test]
    fn table_numbers_match_master() {
        // Read live from xnu-8796 syscalls.master.
        for (n, name) in [
            (50, "setlogin"),
            (85, "swapon"),
            (165, "quotactl"),
            (250, "minherit"),
            (254, "semctl"),
            (255, "semget"),
            (259, "msgget"),
            (265, "shmget"),
            (266, "shm_open"),
            (268, "sem_open"),
            (324, "mlockall"),
            (330, "__sigwait"),
            (337, "sendfile"),
            (338, "stat64"),
            (345, "statfs64"),
            (350, "audit"),
            (353, "getauid"),
            (357, "getaudit_addr"),
            (364, "lchown"),
        ] {
            assert_eq!(crate::syscalls::syscall_name(n), Some(name), "syscall {n}");
        }
        // Old slots stay unnamed.
        assert_eq!(crate::syscalls::syscall_name(257), None);
        assert_eq!(crate::syscalls::syscall_name(355), None);
    }

    #[test]
    fn sem_ops_apply_atomically_with_undo() {
        let mut batch = IpcBatch5::new();
        let mut table = GuestFdTable::new();
        let id = batch
            .dispatch(&mut table, 255, &IpcArgs5 { key: 42, value: 2, flags: IPC_CREAT, ..args() })
            .unwrap();
        batch
            .dispatch(&mut table, 254, &IpcArgs5 { id, value: 0, cmd: SETVAL, value2: 3, ..args() })
            .unwrap();
        // Take 2 with SEM_UNDO, then try to take 2 more: the
        // whole op fails and nothing changes.
        batch
            .dispatch(
                &mut table,
                256,
                &IpcArgs5 { id, semops: vec![(0, -2, SEM_UNDO)], value: 7, ..args() },
            )
            .unwrap();
        assert_eq!(batch.sem_values(id), Some(vec![1, 0]));
        let err = batch.dispatch(
            &mut table,
            256,
            &IpcArgs5 { id, semops: vec![(0, -2, IPC_NOWAIT)], value: 7, ..args() },
        );
        assert!(matches!(err, Err(DarwinError::SystemCall { errno: EAGAIN, .. })));
        assert_eq!(batch.sem_values(id), Some(vec![1, 0]));
        // Process exit applies the undo: value returns to 3.
        assert_eq!(batch.apply_sem_undo(7), 1);
        assert_eq!(batch.sem_values(id), Some(vec![3, 0]));
        // Exclusive create on the same key fails.
        let err = batch.dispatch(
            &mut table,
            255,
            &IpcArgs5 { key: 42, value: 2, flags: IPC_CREAT | IPC_EXCL, ..args() },
        );
        assert!(matches!(err, Err(DarwinError::SystemCall { errno: EEXIST, .. })));
    }

    #[test]
    fn msg_queue_selects_by_type() {
        let mut batch = IpcBatch5::new();
        let mut table = GuestFdTable::new();
        let id = batch
            .dispatch(&mut table, 259, &IpcArgs5 { key: 9, flags: IPC_CREAT, ..args() })
            .unwrap();
        for (t, payload) in [(5i64, b"five".as_slice()), (2, b"two"), (9, b"nine")] {
            batch
                .dispatch(
                    &mut table,
                    260,
                    &IpcArgs5 { id, mtype: t, bytes: payload.to_vec(), ..args() },
                )
                .unwrap();
        }
        // Negative typ: lowest type <= 5 is 2.
        let (t, bytes) = batch.msgrcv_typed(id, 64, -5, 0).unwrap();
        assert_eq!(t, 2);
        assert_eq!(bytes, b"two");
        // Exact type.
        let (t, _) = batch.msgrcv_typed(id, 64, 9, 0).unwrap();
        assert_eq!(t, 9);
        // Too-small buffer without MSG_NOERROR keeps the message.
        let err = batch.msgrcv_typed(id, 2, 5, 0);
        assert!(err.is_err());
        assert_eq!(batch.msg_count(id), 1);
        let (t, bytes) = batch.msgrcv_typed(id, 2, 5, MSG_NOERROR).unwrap();
        assert_eq!(t, 5);
        assert_eq!(bytes, b"fi");
        // Empty queue with IPC_NOWAIT reports ENOMSG.
        let err = batch.msgrcv_typed(id, 64, 0, IPC_NOWAIT);
        assert!(matches!(err, Err(DarwinError::SystemCall { errno: ENOMSG, .. })));
    }

    #[test]
    fn shm_segment_survives_detach_until_rmid() {
        let mut batch = IpcBatch5::new();
        let mut table = GuestFdTable::new();
        let id = batch
            .dispatch(&mut table, 265, &IpcArgs5 { key: 77, len: 64, flags: IPC_CREAT, ..args() })
            .unwrap();
        let addr = batch
            .dispatch(&mut table, 262, &IpcArgs5 { id, ..args() })
            .unwrap() as u64;
        assert_eq!(addr, SHM_BASE + SHM_STRIDE);
        batch.shm_write(addr, 4, b"hello").unwrap();
        batch.dispatch(&mut table, 264, &IpcArgs5 { value: addr, ..args() }).unwrap();
        // Reattach: bytes persist.
        let addr2 = batch.dispatch(&mut table, 262, &IpcArgs5 { id, ..args() }).unwrap() as u64;
        assert_eq!(batch.shm_read(addr2, 4, 5).unwrap(), b"hello");
        // RMID while attached: segment lives until last detach.
        batch.dispatch(&mut table, 263, &IpcArgs5 { id, cmd: IPC_RMID, ..args() }).unwrap();
        assert_eq!(batch.shm_read(addr2, 4, 5).unwrap(), b"hello");
        batch.dispatch(&mut table, 264, &IpcArgs5 { value: addr2, ..args() }).unwrap();
        assert!(batch.shm_read(addr2, 0, 1).is_err());
    }

    #[test]
    fn named_sem_waiters_wake_in_order() {
        let mut batch = IpcBatch5::new();
        let mut table = GuestFdTable::new();
        let h = batch
            .dispatch(
                &mut table,
                268,
                &IpcArgs5 { name: "/gate".into(), flags: IPC_CREAT, value: 1, ..args() },
            )
            .unwrap() as u64;
        batch.dispatch(&mut table, 271, &IpcArgs5 { value: h, value2: 11, ..args() }).unwrap();
        // Value is 0: two waiters queue.
        assert!(batch.dispatch(&mut table, 271, &IpcArgs5 { value: h, value2: 12, ..args() }).is_err());
        assert!(batch.dispatch(&mut table, 271, &IpcArgs5 { value: h, value2: 13, ..args() }).is_err());
        assert_eq!(batch.named_sem_state("/gate"), Some((0, 2)));
        // Post wakes waiter 12, value stays 0.
        batch.dispatch(&mut table, 273, &IpcArgs5 { value: h, ..args() }).unwrap();
        assert_eq!(batch.named_sem_state("/gate"), Some((0, 1)));
        // Post again wakes 13; third post raises the value.
        batch.dispatch(&mut table, 273, &IpcArgs5 { value: h, ..args() }).unwrap();
        batch.dispatch(&mut table, 273, &IpcArgs5 { value: h, ..args() }).unwrap();
        assert_eq!(batch.named_sem_state("/gate"), Some((1, 0)));
        // Unlink while open: name goes, handle keeps working.
        batch.dispatch(&mut table, 270, &IpcArgs5 { name: "/gate".into(), ..args() }).unwrap();
        batch.dispatch(&mut table, 272, &IpcArgs5 { value: h, ..args() }).unwrap();
        batch.dispatch(&mut table, 269, &IpcArgs5 { value: h, ..args() }).unwrap();
        assert_eq!(batch.named_sem_state("/gate"), None);
    }

    fn sem_open_call(
        batch: &mut IpcBatch5,
        table: &mut GuestFdTable,
        name: &str,
        flags: i32,
        value: u64,
    ) -> Result<u64, DarwinError> {
        batch
            .dispatch(
                table,
                268,
                &IpcArgs5 { name: name.into(), flags, value, ..args() },
            )
            .map(|h| h as u64)
    }

    #[test]
    fn named_sem_darwin_flags_and_refusals() {
        use super::super::files::{O_CREAT, O_EXCL};
        let mut batch = IpcBatch5::new();
        let mut table = GuestFdTable::new();
        // Open a missing name without O_CREAT: ENOENT.
        let err = sem_open_call(&mut batch, &mut table, "/gate", 0, 0);
        assert!(matches!(err, Err(DarwinError::SystemCall { errno: ENOENT, .. })));
        // Create it, then O_CREAT|O_EXCL with the Darwin flag
        // values (0x200|0x800) on the existing name: EEXIST.
        // The SysV IPC_EXCL bit (0x400) must not be what the
        // check tests: O_CREAT alone reopens fine.
        let h = sem_open_call(&mut batch, &mut table, "/gate", O_CREAT, 1).unwrap();
        let err = sem_open_call(&mut batch, &mut table, "/gate", O_CREAT | O_EXCL, 1);
        assert!(matches!(err, Err(DarwinError::SystemCall { errno: EEXIST, .. })));
        assert!(sem_open_call(&mut batch, &mut table, "/gate", O_CREAT, 9).is_ok());
        assert_eq!(batch.named_sem_state("/gate"), Some((1, 0)));
        // A 32-byte name is past PSEMNAMLEN: ENAMETOOLONG;
        // 31 bytes still opens.
        let long = format!("/{}", "a".repeat(31));
        assert_eq!(long.len(), 32);
        let err = sem_open_call(&mut batch, &mut table, &long, O_CREAT, 0);
        assert!(matches!(err, Err(DarwinError::SystemCall { errno: ENAMETOOLONG, .. })));
        let edge = format!("/{}", "a".repeat(30));
        assert_eq!(edge.len(), 31);
        assert!(sem_open_call(&mut batch, &mut table, &edge, O_CREAT, 0).is_ok());
        // Initial value past SEM_VALUE_MAX: EINVAL.
        let err = sem_open_call(
            &mut batch,
            &mut table,
            "/big",
            O_CREAT,
            (SEM_VALUE_MAX + 1) as u64,
        );
        assert!(matches!(err, Err(DarwinError::SystemCall { errno: EINVAL, .. })));
        // Post at SEM_VALUE_MAX: EOVERFLOW, value unchanged.
        let full = sem_open_call(
            &mut batch,
            &mut table,
            "/full",
            O_CREAT,
            SEM_VALUE_MAX as u64,
        )
        .unwrap();
        let err = batch.dispatch(&mut table, 273, &IpcArgs5 { value: full, ..args() });
        assert!(matches!(err, Err(DarwinError::SystemCall { errno: EOVERFLOW, .. })));
        assert_eq!(batch.named_sem_state("/full"), Some((SEM_VALUE_MAX, 0)));
        batch.dispatch(&mut table, 269, &IpcArgs5 { value: h, ..args() }).unwrap();
    }

    #[test]
    fn named_sem_unlink_reopen_is_fresh() {
        use super::super::files::O_CREAT;
        let mut batch = IpcBatch5::new();
        let mut table = GuestFdTable::new();
        let old = sem_open_call(&mut batch, &mut table, "/gate", O_CREAT, 5).unwrap();
        batch.dispatch(&mut table, 270, &IpcArgs5 { name: "/gate".into(), ..args() }).unwrap();
        // The name is gone: open without O_CREAT misses, and
        // a second unlink misses too.
        let err = sem_open_call(&mut batch, &mut table, "/gate", 0, 0);
        assert!(matches!(err, Err(DarwinError::SystemCall { errno: ENOENT, .. })));
        let err = batch.dispatch(&mut table, 270, &IpcArgs5 { name: "/gate".into(), ..args() });
        assert!(matches!(err, Err(DarwinError::SystemCall { errno: ENOENT, .. })));
        assert_eq!(batch.named_sem_state("/gate"), None);
        // O_CREAT makes a fresh semaphore, independent of
        // the old handle's value.
        let new = sem_open_call(&mut batch, &mut table, "/gate", O_CREAT, 1).unwrap();
        assert_eq!(batch.named_sem_state("/gate"), Some((1, 0)));
        // The old handle still works on the old semaphore:
        // drain it five times, then it would-blocks, while
        // the fresh semaphore keeps its own value.
        for _ in 0..5 {
            batch.dispatch(&mut table, 272, &IpcArgs5 { value: old, ..args() }).unwrap();
        }
        assert!(batch.dispatch(&mut table, 272, &IpcArgs5 { value: old, ..args() }).is_err());
        assert_eq!(batch.named_sem_state("/gate"), Some((1, 0)));
        // Posting the old handle does not touch the new one.
        batch.dispatch(&mut table, 273, &IpcArgs5 { value: old, ..args() }).unwrap();
        batch.dispatch(&mut table, 272, &IpcArgs5 { value: old, ..args() }).unwrap();
        assert_eq!(batch.named_sem_state("/gate"), Some((1, 0)));
        batch.dispatch(&mut table, 272, &IpcArgs5 { value: new, ..args() }).unwrap();
        assert_eq!(batch.named_sem_state("/gate"), Some((0, 0)));
        batch.dispatch(&mut table, 269, &IpcArgs5 { value: old, ..args() }).unwrap();
        batch.dispatch(&mut table, 269, &IpcArgs5 { value: new, ..args() }).unwrap();
    }

    #[test]
    fn named_sem_shared_across_processes() {
        use super::super::files::{O_CREAT, O_EXCL};
        let mut proc_a = IpcBatch5::new();
        let mut proc_b = proc_a.new_process();
        let mut table = GuestFdTable::new();
        // Process A creates the semaphore at 0; process B
        // opens the same name and gets the same semaphore:
        // B's exclusive create fails, B's trywait blocks.
        let ha = sem_open_call(&mut proc_a, &mut table, "/gate", O_CREAT, 0).unwrap();
        let err = sem_open_call(&mut proc_b, &mut table, "/gate", O_CREAT | O_EXCL, 0);
        assert!(matches!(err, Err(DarwinError::SystemCall { errno: EEXIST, .. })));
        let hb = sem_open_call(&mut proc_b, &mut table, "/gate", 0, 0).unwrap();
        assert!(proc_b.dispatch(&mut table, 272, &IpcArgs5 { value: hb, ..args() }).is_err());
        // A post in A releases B's trywait.
        proc_a.dispatch(&mut table, 273, &IpcArgs5 { value: ha, ..args() }).unwrap();
        proc_b.dispatch(&mut table, 272, &IpcArgs5 { value: hb, ..args() }).unwrap();
        assert_eq!(proc_a.named_sem_state("/gate"), Some((0, 0)));
        assert_eq!(proc_b.named_sem_state("/gate"), Some((0, 0)));
        // Handles are per-process: B cannot use A's handle.
        assert!(proc_b.dispatch(&mut table, 272, &IpcArgs5 { value: ha, ..args() }).is_err());
        // Unlink in B removes the name for A too, while A's
        // handle keeps the semaphore alive.
        proc_b
            .dispatch(&mut table, 270, &IpcArgs5 { name: "/gate".into(), ..args() })
            .unwrap();
        let err = sem_open_call(&mut proc_a, &mut table, "/gate", 0, 0);
        assert!(matches!(err, Err(DarwinError::SystemCall { errno: ENOENT, .. })));
        proc_a.dispatch(&mut table, 273, &IpcArgs5 { value: ha, ..args() }).unwrap();
        proc_a.dispatch(&mut table, 272, &IpcArgs5 { value: ha, ..args() }).unwrap();
        proc_a.dispatch(&mut table, 269, &IpcArgs5 { value: ha, ..args() }).unwrap();
        proc_b.dispatch(&mut table, 269, &IpcArgs5 { value: hb, ..args() }).unwrap();
    }

    #[test]
    fn posix_shm_round_trips_through_fd() {
        let mut batch = IpcBatch5::new();
        let mut table = GuestFdTable::new();
        let fd = batch
            .dispatch(&mut table, 266, &IpcArgs5 { name: "/buf".into(), flags: IPC_CREAT, ..args() })
            .unwrap() as i32;
        batch.shm_truncate(fd, 16).unwrap();
        batch.shm_fd_write(fd, 2, b"data").unwrap();
        let fd2 = batch
            .dispatch(&mut table, 266, &IpcArgs5 { name: "/buf".into(), ..args() })
            .unwrap() as i32;
        assert_eq!(batch.shm_fd_read(fd2, 2, 4).unwrap(), b"data");
    }

    #[test]
    fn sendfile_copies_between_fds() {
        let mut batch = IpcBatch5::new();
        let mut table = GuestFdTable::new();
        table.add_file("/in.bin", b"0123456789");
        table.add_file("/out.bin", b"");
        let in_fd = table.open("/in.bin", 0).unwrap();
        let out_fd = table.open("/out.bin", 1).unwrap();
        let sent = batch
            .dispatch(
                &mut table,
                337,
                &IpcArgs5 { fd: in_fd, fd2: out_fd, offset: 3, len: 4, ..args() },
            )
            .unwrap();
        assert_eq!(sent, 4);
        assert_eq!(table.file_bytes("/out.bin").unwrap(), b"3456");
    }

    #[test]
    fn audit_and_misc_batch() {
        let mut batch = IpcBatch5::new();
        let mut table = GuestFdTable::new();
        table.add_file("/owned", b"x");
        batch.dispatch(&mut table, 354, &IpcArgs5 { value: 777, ..args() }).unwrap();
        assert_eq!(batch.dispatch(&mut table, 353, &args()).unwrap(), 777);
        batch
            .dispatch(&mut table, 350, &IpcArgs5 { bytes: vec![1, 2, 3], ..args() })
            .unwrap();
        assert_eq!(batch.audit_record_count(), 1);
        batch
            .dispatch(&mut table, 358, &IpcArgs5 { value: (9u64 << 32) | 5, ..args() })
            .unwrap();
        assert_eq!(batch.audit_info().mask_success, 5);
        assert_eq!(batch.audit_info().mask_failure, 9);
        batch
            .dispatch(&mut table, 364, &IpcArgs5 { path: "/owned".into(), value: 501, value2: 20, ..args() })
            .unwrap();
        assert_eq!(batch.owner_of("/owned"), Some((501, 20)));
        batch.dispatch(&mut table, 50, &IpcArgs5 { name: "spy".into(), ..args() }).unwrap();
        assert_eq!(batch.login_name(), "spy");
        batch.dispatch(&mut table, 324, &IpcArgs5 { cmd: MCL_CURRENT | MCL_FUTURE, ..args() }).unwrap();
        assert_eq!(batch.mlock_flags(), 3);
        batch.dispatch(&mut table, 325, &args()).unwrap();
        assert_eq!(batch.mlock_flags(), 0);
        // sigwait consumes a pending signal in the mask.
        batch.raise_pending(10);
        batch.raise_pending(12);
        let got = batch
            .dispatch(&mut table, 330, &IpcArgs5 { mask: 1 << 11, ..args() })
            .unwrap();
        assert_eq!(got, 12);
    }

    #[test]
    fn port_set_transfer_moves_members() {
        let mut registry = MachPortRegistry::new();
        let a = registry.make_set();
        let b = registry.make_set();
        let p1 = registry.allocate();
        let p2 = registry.allocate();
        registry.move_member(p1, a).unwrap();
        registry.move_member(p2, a).unwrap();
        let moved = PortSetTransfer5::move_all(&mut registry, a, b).unwrap();
        assert_eq!(moved, 2);
        assert_eq!(registry.set_members(a).unwrap().len(), 0);
        assert_eq!(registry.set_members(b).unwrap().len(), 2);
        assert_eq!(PortSetTransfer5::difference(&registry, b, a).len(), 2);
        assert!(PortSetTransfer5::intersection(&registry, a, b).is_empty());
    }

    #[test]
    fn notify_coalescing_folds_posts() {
        let mut notifyd = Notifyd::new();
        let mut coalescer = NotifyCoalescer5::new(1.0);
        coalescer.post("ping", vec![1], 0.0);
        coalescer.post("ping", vec![2], 0.4);
        coalescer.post("ping", vec![3], 0.9);
        // Window not closed yet.
        assert!(coalescer.flush(&mut notifyd, 0.95).is_empty());
        let out = coalescer.flush(&mut notifyd, 1.0);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].count, 3);
        assert_eq!(out[0].payload, vec![3]);
        assert_eq!(notifyd.posted_count("ping"), 1);
        assert_eq!(coalescer.pending_count(), 0);
    }

    #[test]
    fn sandbox_paths_narrow_but_never_widen() {
        let mut sandbox = Sandbox::new();
        sandbox.apply("com.app", crate::sandbox::SandboxProfile::default_app());
        let mut paths = SandboxPaths5::new();
        paths.add_rule("/private", SandboxOperation::FileRead, false);
        paths.add_rule("/private/ok", SandboxOperation::FileRead, true);
        // Denied subtree.
        assert!(paths
            .evaluate(&mut sandbox, "com.app", SandboxOperation::FileRead, "/private/secret")
            .is_err());
        // Longer allow rule wins inside the denied subtree,
        // and the profile allows the operation.
        let ok = paths
            .evaluate(&mut sandbox, "com.app", SandboxOperation::FileRead, "/private/ok/../ok/file")
            .unwrap();
        assert_eq!(ok, "/private/ok/file");
        // Escape above the root is denied.
        assert!(paths
            .evaluate(&mut sandbox, "com.app", SandboxOperation::FileRead, "/../etc/passwd")
            .is_err());
        // A path rule cannot widen: the profile denies the op.
        paths.add_rule("/anywhere", SandboxOperation::CameraAccess, true);
        assert!(paths
            .evaluate(&mut sandbox, "com.app", SandboxOperation::CameraAccess, "/anywhere/tool")
            .is_err());
    }

    /// In-memory guest filesystem for the dot-dot table:
    /// /dir/sub, /dir/file, /file, /other/dir, /other/file,
    /// /link -> /other/dir, /rellink -> other/dir.
    fn dotdot_view(path: &str) -> Option<PathNode5> {
        match path {
            "/" | "/dir" | "/dir/sub" | "/other" | "/other/dir" => Some(PathNode5::Directory),
            "/dir/file" | "/file" | "/other/file" => Some(PathNode5::File),
            "/link" => Some(PathNode5::Symlink("/other/dir".to_string())),
            "/rellink" => Some(PathNode5::Symlink("other/dir".to_string())),
            "/loop" => Some(PathNode5::Symlink("/loop".to_string())),
            _ => None,
        }
    }

    fn resolve_err(path: &str) -> i32 {
        match resolve_path5(path, ResolveOptions5::lookup(), &dotdot_view) {
            Err(DarwinError::SystemCall { errno, .. }) => errno,
            other => panic!("{path} should fail, got {other:?}"),
        }
    }

    #[test]
    fn dotdot_lookup_table() {
        let lookup = ResolveOptions5::lookup();
        // Prefix is a file: ENOTDIR, not a lexical pop to /dir.
        assert_eq!(resolve_err("/dir/file/.."), ENOTDIR);
        assert_eq!(resolve_err("/dir/file/../file"), ENOTDIR);
        assert_eq!(resolve_err("/file/."), ENOTDIR);
        assert_eq!(resolve_err("/file/"), ENOTDIR);
        assert_eq!(resolve_err("/file/sub"), ENOTDIR);
        // Prefix is missing: ENOENT, not a lexical pop to /dir.
        assert_eq!(resolve_err("/missing/../dir"), ENOENT);
        assert_eq!(resolve_err("/missing/./dir"), ENOENT);
        assert_eq!(resolve_err("/dir/missing/../file"), ENOENT);
        // Ordinary dot-dot through real directories resolves.
        assert_eq!(
            resolve_path5("/dir/sub/../file", lookup, &dotdot_view).unwrap(),
            "/dir/file"
        );
        assert_eq!(
            resolve_path5("/dir/.", lookup, &dotdot_view).unwrap(),
            "/dir"
        );
        assert_eq!(
            resolve_path5("/dir/sub/..", lookup, &dotdot_view).unwrap(),
            "/dir"
        );
        assert_eq!(resolve_path5("/", lookup, &dotdot_view).unwrap(), "/");
        // `..` after a symlink resolves against the target's
        // directory (/other), not the lexical parent (/).
        assert_eq!(
            resolve_path5("/link/../file", lookup, &dotdot_view).unwrap(),
            "/other/file"
        );
        assert_eq!(
            resolve_path5("/rellink/../file", lookup, &dotdot_view).unwrap(),
            "/other/file"
        );
        assert_eq!(
            resolve_path5("/link", lookup, &dotdot_view).unwrap(),
            "/other/dir"
        );
        // `..` at the root stays at the root.
        assert_eq!(
            resolve_path5("/../file", lookup, &dotdot_view).unwrap(),
            "/file"
        );
        assert_eq!(
            resolve_path5("/../../other/file", lookup, &dotdot_view).unwrap(),
            "/other/file"
        );
        assert_eq!(resolve_path5("/..", lookup, &dotdot_view).unwrap(), "/");
        // Missing final component: resolution returns the
        // candidate; the caller's lookup reports ENOENT.
        assert_eq!(
            resolve_path5("/dir/new", lookup, &dotdot_view).unwrap(),
            "/dir/new"
        );
        // Symlink loop: ELOOP.
        assert_eq!(resolve_err("/loop/file"), ELOOP);
        // Empty path: ENOENT. Relative path: EINVAL (the
        // caller roots relative paths before resolving).
        assert_eq!(resolve_err(""), ENOENT);
        assert_eq!(resolve_err("dir/file"), EINVAL);
    }

    #[test]
    fn dotdot_no_follow_final_and_intermediates() {
        // lstat shape: the final symlink stands, but an
        // intermediate symlink still expands.
        assert_eq!(
            resolve_path5("/link", ResolveOptions5::no_follow_final(), &dotdot_view).unwrap(),
            "/link"
        );
        assert_eq!(
            resolve_path5(
                "/link/../file",
                ResolveOptions5::no_follow_final(),
                &dotdot_view
            )
            .unwrap(),
            "/other/file"
        );
        // Creation walks may stand missing intermediates up,
        // but a file intermediate is ENOTDIR and `..` after
        // a missing prefix is ENOENT.
        let create = ResolveOptions5::create_intermediates();
        assert_eq!(
            resolve_path5("/new/sub/file", create, &dotdot_view).unwrap(),
            "/new/sub/file"
        );
        assert_eq!(
            resolve_path5("/file/sub", create, &dotdot_view),
            Err(errno("namei", ENOTDIR))
        );
        assert_eq!(
            resolve_path5("/new/../file", create, &dotdot_view),
            Err(errno("namei", ENOENT))
        );
    }

    #[test]
    fn sandbox_evaluate_checked_surfaces_namei_errors() {
        let mut sandbox = Sandbox::new();
        sandbox.apply("com.app", crate::sandbox::SandboxProfile::default_app());
        let mut paths = SandboxPaths5::new();
        paths.add_rule("/private", SandboxOperation::FileRead, false);
        // Physical resolution classifies before rules match.
        assert_eq!(
            paths.evaluate_checked(
                &mut sandbox,
                "com.app",
                SandboxOperation::FileRead,
                "/dir/file/..",
                &dotdot_view
            ),
            Err(errno("namei", ENOTDIR))
        );
        assert_eq!(
            paths.evaluate_checked(
                &mut sandbox,
                "com.app",
                SandboxOperation::FileRead,
                "/missing/../dir",
                &dotdot_view
            ),
            Err(errno("namei", ENOENT))
        );
        // A resolved path still goes through the rules.
        let ok = paths
            .evaluate_checked(
                &mut sandbox,
                "com.app",
                SandboxOperation::FileRead,
                "/dir/sub/../file",
                &dotdot_view,
            )
            .unwrap();
        assert_eq!(ok, "/dir/file");
    }
}
