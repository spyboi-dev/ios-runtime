//! Darwin process, syscall, Mach, pthread, and libdispatch surface.
//!
//! Milestone 5: `mmap`/`mprotect`/`munmap` are wired to real
//! mappings (anonymous private only), pthread creation runs guest
//! code on a host thread through the native ARM64 trampoline with
//! its own guest stack and TLS block, Mach ports carry messages in
//! an in-process queue, and libdispatch queues run guest blocks and
//! host closures on worker threads. Limits, stated plainly: guest
//! execution needs an ARM64 host, so pthread and guest dispatch
//! return NotImplemented on x86_64; Mach messaging is in-process
//! only, there is no kernel IPC; dispatch queues are backed by
//! host threads, not by the Darwin kernel.

pub mod audit_session;
pub mod configd;
pub mod encryption;
pub mod eventlink;
pub mod events;
pub mod exceptions;
pub mod files;
pub mod iokit;
pub mod jetsam;
pub mod launchd;
pub mod loopback;
pub mod mach_ports;
pub mod mach_vm;
pub mod notifyd;
pub mod os_log;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod round5;
pub mod round6;
pub mod round7;
pub mod round8;
pub mod round9;
pub mod round10;
pub mod round11;
pub mod round12;
pub mod round13;
pub mod round14;
pub mod round15;
pub mod round16;
pub mod sandbox;
pub mod securityd;
pub mod setattrlist;
pub mod sources;
pub mod sync;
pub mod syscalls;
pub mod xpc;

#[cfg(test)]
mod abi_xnu_probe;

use guest_memory::{RealMapping, PROT_EXEC, PROT_READ, PROT_WRITE};
use native_executor::{enter_guest, GuestState};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};

/// Darwin syscall numbers used by the guest interface. Values are the
/// Darwin numbers, not the Linux numbers for the same call.
/// Verified against `bsd/kern/syscalls.master`, rel/xnu-8796; see
/// `syscalls.rs` for the full table and the audit notes.
pub const SYS_EXIT: u32 = 1;
pub const SYS_READ: u32 = 3;
pub const SYS_WRITE: u32 = 4;
pub const SYS_OPEN: u32 = 5;
pub const SYS_CLOSE: u32 = 6;
pub const SYS_WAIT4: u32 = 7;
pub const SYS_DUP: u32 = 41;
pub const SYS_PIPE: u32 = 42;
/// 69 is the old `sbrk` slot in syscalls.master; in xnu-8796 it
/// is `enosys`, and `sbrk` is emulated in userspace. The runtime
/// keeps the same shape: a heap break the host moves, not a
/// kernel call.
pub const SYS_SBRK: u32 = 69;
pub const SYS_MMAP: u32 = 197;
pub const SYS_MUNMAP: u32 = 73;
pub const SYS_MPROTECT: u32 = 74;
pub const SYS_MADVISE: u32 = 75;
pub const SYS_MINCORE: u32 = 78;
pub const SYS_DUP2: u32 = 90;
/// Darwin 27 filled two previously unused BSD slots:
/// `pipe2` is 148 and `dup3` is 149 (round 22 reference,
/// `docs/reference/idroid.md`). Libraries built with the
/// iOS 27 SDK call `pipe2` during wakeup-pair setup, and an
/// ENOSYS there surfaces as a bogus allocation failure, so
/// both are dispatched for real.
pub const SYS_PIPE2: u32 = 148;
pub const SYS_DUP3: u32 = 149;
pub const SYS_FSYNC: u32 = 95;
/// `stat` is 188 in syscalls.master, not 38: 38 is the old
/// `stat`, now `sys_crossarch_trap` in xnu-8796. `fstat` is
/// 189, not 62, which is the old `fstat` and now `enosys`.
pub const SYS_STAT: u32 = 188;
pub const SYS_FSTAT: u32 = 189;
/// `lseek` is 199: 19 is the old `lseek`, now `enosys`.
/// `truncate`/`ftruncate` are 200/201: 129/130 are the old
/// ones, now `enosys`.
pub const SYS_LSEEK: u32 = 199;
pub const SYS_TRUNCATE: u32 = 200;
pub const SYS_FTRUNCATE: u32 = 201;
/// `thread_selfid` is 372 in syscalls.master; the old value 100
/// was `getpriority`.
pub const SYS_THREAD_SELFID: u32 = 372;
/// Thread creation is `bsdthread_create`, 360. There is no BSD
/// `pthread_create` syscall; the old value 104 was `bind`.
pub const SYS_BSDTHREAD_CREATE: u32 = 360;
pub const SYS_GETPID: u32 = 20;
pub const SYS_KILL: u32 = 37;
pub const SYS_SIGACTION: u32 = 46;
pub const SYS_GETTIMEOFDAY: u32 = 116;
pub const SYS_SYSCTL: u32 = 202;
/// `readv`/`writev` are 120/121 in syscalls.master.
pub const SYS_READV: u32 = 120;
pub const SYS_WRITEV: u32 = 121;
/// `getdirentries64` is 344 in syscalls.master.
pub const SYS_GETDIRENTRIES64: u32 = 344;
/// `openat` is 463 and `fstatat` is 469 in syscalls.master.
/// `select` is 93, `poll` 230, `kqueue` 362, `kevent` 363,
/// `kevent64` 369, `pselect` 394 in the same file. 87 is the old
/// `gethostname` and 117 is `getrusage`, not `poll`/`select`.
/// Round 4 numbers, same file: fork 2, getuid 24, geteuid 25,
/// getgid 47, getegid 43, getppid 39, getgroups 79, socket 97,
/// connect 98, bind 104, listen 106, accept 30, sendto 133,
/// shutdown 134, socketpair 135, execve 59, chdir 12, access
/// 33, mkdir 136, rmdir 137, rename 128, unlink 10, fcntl 92,
/// ioctl 54, pread 153.
pub const SYS_FORK: u32 = 2;
pub const SYS_GETUID: u32 = 24;
pub const SYS_GETEUID: u32 = 25;
pub const SYS_GETGID: u32 = 47;
pub const SYS_GETEGID: u32 = 43;
pub const SYS_GETPPID: u32 = 39;
pub const SYS_GETGROUPS: u32 = 79;
pub const SYS_SOCKET: u32 = 97;
pub const SYS_CONNECT: u32 = 98;
pub const SYS_BIND: u32 = 104;
pub const SYS_LISTEN: u32 = 106;
pub const SYS_ACCEPT: u32 = 30;
pub const SYS_SENDTO: u32 = 133;
pub const SYS_SHUTDOWN: u32 = 134;
pub const SYS_SOCKETPAIR: u32 = 135;
pub const SYS_EXECVE: u32 = 59;
pub const SYS_CHDIR: u32 = 12;
pub const SYS_ACCESS: u32 = 33;
pub const SYS_MKDIR: u32 = 136;
pub const SYS_RMDIR: u32 = 137;
pub const SYS_RENAME: u32 = 128;
pub const SYS_UNLINK: u32 = 10;
pub const SYS_FCNTL: u32 = 92;
pub const SYS_IOCTL: u32 = 54;
pub const SYS_PREAD: u32 = 153;
pub const SYS_SELECT: u32 = 93;
pub const SYS_POLL: u32 = 230;
pub const SYS_KQUEUE: u32 = 362;
pub const SYS_KEVENT: u32 = 363;
pub const SYS_KEVENT64: u32 = 369;
pub const SYS_PSELECT: u32 = 394;
pub const SYS_OPENAT: u32 = 463;
pub const SYS_FSTATAT: u32 = 469;
/// `setattrlist` is 221, `fsetattrlist` 229, and
/// `setattrlistat` 524 in syscalls.master.
pub const SYS_SETATTRLIST: u32 = 221;
pub const SYS_FSETATTRLIST: u32 = 229;
pub const SYS_SETATTRLISTAT: u32 = 524;
pub const SYS_MACH_EVENTLINK_SIGNAL: u32 = 496;
pub const SYS_MACH_EVENTLINK_WAIT_UNTIL: u32 = 497;
pub const SYS_MACH_EVENTLINK_SIGNAL_WAIT_UNTIL: u32 = 498;

/// Darwin signal numbers.
pub const SIGINT: i32 = 2;
pub const SIGABRT: i32 = 6;
pub const SIGKILL: i32 = 9;
pub const SIGSEGV: i32 = 11;
pub const SIGTERM: i32 = 15;
pub const SIGSTOP: i32 = 19;
pub const SIGUSR1: i32 = 30;
pub const SIGUSR2: i32 = 31;

/// Darwin `EINTR`: a signal interrupted a blocking call.
pub const EINTR: i32 = 4;

/// `clock_gettime` clock ids.
pub const CLOCK_REALTIME: u32 = 0;
pub const CLOCK_MONOTONIC: u32 = 1;

/// The guest pid reported by `getpid`: there is one process.
pub const GUEST_PID: i32 = 1;

/// Darwin `mmap` protection and flag bits, as the guest passes them.
pub const VM_PROT_READ: u32 = 0x01;
pub const VM_PROT_WRITE: u32 = 0x02;
pub const VM_PROT_EXECUTE: u32 = 0x04;
pub const MAP_SHARED: u32 = 0x0001;
pub const MAP_PRIVATE: u32 = 0x0002;
pub const MAP_FIXED: u32 = 0x0010;
pub const MAP_ANON: u32 = 0x1000;

/// Darwin `madvise` advice values (`sys/mman.h`).
pub const MADV_NORMAL: u32 = 0;
pub const MADV_RANDOM: u32 = 1;
pub const MADV_SEQUENTIAL: u32 = 2;
pub const MADV_WILLNEED: u32 = 3;
pub const MADV_DONTNEED: u32 = 4;
pub const MADV_FREE: u32 = 5;
pub const MADV_ZERO_WIRED_PAGES: u32 = 6;
pub const MADV_FREE_REUSABLE: u32 = 7;
pub const MADV_FREE_REUSE: u32 = 8;
pub const MADV_CAN_REUSE: u32 = 9;

pub const DEFAULT_THREAD_STACK_SIZE: usize = 64 * 1024;
pub const DEFAULT_TLS_SIZE: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DarwinError {
    UnsupportedSyscall(u32),
    InvalidArgument { call: &'static str, value: u64 },
    SystemCall { call: &'static str, errno: i32 },
    NotImplemented(&'static str),
    UnknownService(String),
    ServiceAlreadyRegistered(String),
    ConnectionClosed,
    EncryptedBinary { cryptoff: u32, cryptsize: u32 },
    /// securityd denied a keychain request: the item belongs to
    /// another access group.
    AccessDenied(String),
    /// The sandbox profile does not allow this operation.
    SandboxDenied { operation: String, profile: String },
    /// A persistence-layer failure surfaced through a daemon.
    Persistence(String),
    /// The guest called `exit(code)`. This is not a failure: the
    /// syscall bridge ends the run and returns the code.
    GuestExit(i32),
    /// A Mach port operation failed.
    MachPort(String),
    /// A Mach operation failed; carries the
    /// `kern_return_t` and the operation name.
    KernReturn { call: &'static str, kern_return: u32 },
    /// `mach_msg` failed with this `mach_msg_return_t`
    /// (`MACH_SEND_*` / `MACH_RCV_*`).
    MachMsg(u32),
}

impl fmt::Display for DarwinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedSyscall(n) => write!(f, "unsupported Darwin syscall {n}"),
            Self::InvalidArgument { call, value } => {
                write!(f, "invalid argument to {call}: 0x{value:x}")
            }
            Self::SystemCall { call, errno } => {
                write!(f, "host {call} failed with errno {errno}")
            }
            Self::NotImplemented(m) => write!(f, "not implemented: {m}"),
            Self::UnknownService(s) => write!(f, "unknown service {s}"),
            Self::ServiceAlreadyRegistered(s) => {
                write!(f, "service {s} is already registered")
            }
            Self::ConnectionClosed => write!(f, "connection is closed"),
            Self::EncryptedBinary { cryptoff, cryptsize } => write!(
                f,
                "binary is encrypted (cryptoff {cryptoff}, cryptsize {cryptsize}); encrypted binaries cannot run"
            ),
            Self::AccessDenied(m) => write!(f, "access denied: {m}"),
            Self::SandboxDenied { operation, profile } => write!(
                f,
                "sandbox profile {profile} denies {operation}"
            ),
            Self::Persistence(m) => write!(f, "persistence error: {m}"),
            Self::GuestExit(code) => write!(f, "guest exited with code {code}"),
            Self::MachPort(m) => write!(f, "Mach port error: {m}"),
            Self::KernReturn { call, kern_return } => {
                write!(f, "{call} failed with kern_return_t {kern_return}")
            }
            Self::MachMsg(code) => write!(f, "mach_msg_return 0x{code:x}"),
        }
    }
}

fn memory_error_to_darwin(e: guest_memory::MemoryError) -> DarwinError {
    match e {
        guest_memory::MemoryError::SystemCall { call, errno } => {
            DarwinError::SystemCall { call, errno }
        }
        guest_memory::MemoryError::InvalidRange { addr, size: _ } => {
            DarwinError::InvalidArgument {
                call: "mmap range",
                value: addr,
            }
        }
        guest_memory::MemoryError::WritableExecutable { .. } => DarwinError::InvalidArgument {
            call: "prot W+X",
            value: 0,
        },
        _ => DarwinError::InvalidArgument {
            call: "guest-memory",
            value: 0,
        },
    }
}

impl std::error::Error for DarwinError {}

impl From<mach_ports::MachPortError> for DarwinError {
    fn from(e: mach_ports::MachPortError) -> Self {
        DarwinError::MachPort(e.to_string())
    }
}

impl From<eventlink::EventlinkError> for DarwinError {
    fn from(e: eventlink::EventlinkError) -> Self {
        DarwinError::KernReturn {
            call: "mach_eventlink",
            kern_return: e.kern_return(),
        }
    }
}

impl From<sync::SemaphoreError> for DarwinError {
    fn from(e: sync::SemaphoreError) -> Self {
        DarwinError::KernReturn {
            call: "semaphore",
            kern_return: e.kern_return,
        }
    }
}

/// `mach_msg_return_t` send answers (`mach/message.h`).
/// `MACH_SEND_INVALID_RIGHT` is `0x1000000a` and
/// `0x10000007` is `MACH_SEND_INTERRUPTED` (round 19
/// oracle).
pub const MACH_SEND_TIMED_OUT: u32 = 0x1000_0001;
pub const MACH_SEND_INTERRUPTED: u32 = 0x1000_0007;
pub const MACH_SEND_INVALID_DATA: u32 = 0x1000_0008;
pub const MACH_SEND_INVALID_DEST: u32 = 0x1000_0009;
pub const MACH_SEND_INVALID_RIGHT: u32 = 0x1000_000a;

/// Guest errnos the BSD surface answers with
/// (`sys/errno.h`).
pub const EINVAL: i32 = 22;
pub const EFAULT: i32 = 14;

fn unimplemented(what: &'static str) -> DarwinError {
    DarwinError::NotImplemented(what)
}

/// The one task port in this model (`mach_task_self`).
/// Mach trap dispatch ignores its task argument for the same
/// reason: there is one task.
pub const TASK_PORT: u32 = 1;

/// A guest file descriptor number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GuestFd(pub i32);

/// A guest thread identifier, as returned by `pthread_create`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PthreadId(pub u64);

/// pthread attributes the guest can set. Only the fields a guest
/// actually passes today are carried; more are added when a guest
/// needs them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PthreadAttr {
    pub stack_size: u64,
    pub stack_addr: u64,
    pub detached: bool,
}

/// A Mach port name in the guest's port namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MachPort(pub u32);

/// Mach message header, as laid out in `mach/message.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MachMsgHeader {
    pub bits: u32,
    pub size: u32,
    pub remote_port: MachPort,
    pub local_port: MachPort,
    pub reserved: u32,
    pub id: i32,
}

/// One queued Mach message: header plus inline body bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachMessage {
    pub header: MachMsgHeader,
    pub body: Vec<u8>,
}

/// A libdispatch queue. `label` is the guest label string; `kind`
/// selects serial or concurrent delivery. `id` is assigned by
/// `DarwinLayer::dispatch_queue_create`; queues built with
/// `serial`/`concurrent` directly have id 0 and are not registered
/// with any layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchQueueKind {
    Serial,
    Concurrent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchQueue {
    pub id: u64,
    pub label: String,
    pub kind: DispatchQueueKind,
}

impl DispatchQueue {
    pub fn serial(label: impl Into<String>) -> Self {
        Self {
            id: 0,
            label: label.into(),
            kind: DispatchQueueKind::Serial,
        }
    }

    pub fn concurrent(label: impl Into<String>) -> Self {
        Self {
            id: 0,
            label: label.into(),
            kind: DispatchQueueKind::Concurrent,
        }
    }
}

/// Completion record for one dispatch job. The worker sets the
/// result and notifies; the waiter blocks until it is set.
struct JobDone {
    result: Mutex<Option<u64>>,
    condvar: Condvar,
}

impl JobDone {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            result: Mutex::new(None),
            condvar: Condvar::new(),
        })
    }

    fn complete(&self, value: u64) {
        let mut slot = self.result.lock().unwrap();
        *slot = Some(value);
        self.condvar.notify_all();
    }

    fn wait(&self) -> u64 {
        let mut slot = self.result.lock().unwrap();
        while slot.is_none() {
            slot = self.condvar.wait(slot).unwrap();
        }
        slot.unwrap()
    }
}

// The Guest variant is only constructed on ARM64, where guest
// code can run; on x86_64 hosts only Host jobs are constructed.
#[allow(dead_code)]
enum DispatchJob {
    Guest {
        code: u64,
        arg: u64,
        done: Arc<JobDone>,
    },
    Host {
        job: Box<dyn FnOnce() + Send>,
        done: Arc<JobDone>,
    },
}

/// One live dispatch queue: a channel and its worker threads.
/// Workers exit when the sender is dropped.
struct QueueState {
    label: String,
    kind: DispatchQueueKind,
    sender: Sender<DispatchJob>,
    workers: Vec<std::thread::JoinHandle<()>>,
}

impl QueueState {
    fn spawn(label: &str, kind: DispatchQueueKind) -> (Self, Receiver<DispatchJob>) {
        let (sender, receiver) = channel::<DispatchJob>();
        let workers = match kind {
            DispatchQueueKind::Serial => 1,
            DispatchQueueKind::Concurrent => 2,
        };
        let receiver = Arc::new(Mutex::new(receiver));
        let mut handles = Vec::new();
        for _ in 0..workers {
            let rx = Arc::clone(&receiver);
            handles.push(std::thread::spawn(move || loop {
                let job = {
                    let guard = rx.lock().unwrap();
                    guard.recv()
                };
                match job {
                    Ok(DispatchJob::Guest { code, arg, done }) => {
                        let ret = run_guest_job(code, arg);
                        done.complete(ret);
                    }
                    Ok(DispatchJob::Host { job, done }) => {
                        job();
                        done.complete(0);
                    }
                    Err(_) => break,
                }
            }));
        }
        // The receiver stays behind the Arc so every worker shares
        // it; the channel sender is what the layer keeps.
        let _ = label;
        let state = QueueState {
            label: label.to_string(),
            kind,
            sender,
            workers: handles,
        };
        // Rebuild a receiver for the return value is not possible
        // after sharing it, so return a fresh channel end that is
        // never used; callers ignore it. This keeps the signature
        // simple and the workers owned by the state.
        let (_, unused_rx) = channel::<DispatchJob>();
        (state, unused_rx)
    }
}

/// Run one guest block on this thread: its own stack, x0 = arg,
/// pc = code, return value is the guest x0. The trampoline
/// serializes concurrent entries with its lock. On a non-ARM64
/// host this returns 0 and the caller reports NotImplemented
/// before the job is ever queued, so workers never reach here
/// with guest code on x86_64.
fn run_guest_job(code: u64, arg: u64) -> u64 {
    #[cfg(target_arch = "aarch64")]
    {
        let stack = match RealMapping::new_stack(DEFAULT_THREAD_STACK_SIZE) {
            Ok(s) => s,
            Err(_) => return 0,
        };
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let mut state = GuestState {
            regs: [0; 31],
            sp: top,
            pc: code,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        state.set_x(0, arg);
        match enter_guest(&mut state) {
            Ok(ret) => ret,
            Err(_) => 0,
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        // Reference the executor types on this host so the
        // dependency stays used even though guest code cannot run.
        let _enter: fn(&mut GuestState) -> Result<u64, native_executor::ExecutorError> =
            enter_guest;
        let _state = GuestState::default();
        let _ = _state.validate_entry();
        let _ = (code, arg);
        0
    }
}

struct GuestThread {
    handle: Option<std::thread::JoinHandle<u64>>,
    result: Arc<Mutex<Option<u64>>>,
}

/// A signal disposition: the default action, ignore, a guest
/// handler address, or a host closure (tests on non-ARM64 hosts).
pub enum SignalHandler {
    Default,
    Ignore,
    Guest(u64),
    Host(Arc<dyn Fn(i32) + Send + Sync>),
}

/// A sleep ended early by a signal: the `EINTR` answer
/// with the unslept remainder, so the guest can resume the
/// sleep after its handler runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NanosleepInterrupted {
    /// Always `EINTR`.
    pub errno: i32,
    pub remaining_secs: u64,
    pub remaining_nsecs: u32,
}

/// A value returned by `sysctl`: a string or an integer. The
/// values are fixed test values, not read from the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SysctlValue {
    String(String),
    Integer(i64),
}

/// The Darwin compatibility layer. Live anonymous mappings are
/// owned here, keyed by the host address `mmap` returned; dropping
/// an entry unmaps it.
pub struct DarwinLayer {
    mappings: HashMap<u64, RealMapping>,
    next_port: u32,
    ports: HashMap<MachPort, VecDeque<MachMessage>>,
    next_thread: u64,
    threads: HashMap<PthreadId, GuestThread>,
    next_queue: u64,
    queues: HashMap<u64, QueueState>,
    once_tokens: HashSet<u64>,
    signal_handlers: HashMap<i32, SignalHandler>,
    signal_counts: HashMap<i32, u64>,
    /// Signals posted but not yet delivered (blocked, or
    /// awaiting a handler/`sigwait`). A blocking call
    /// entered with one pending answers `EINTR` instead of
    /// sleeping through it. Delivery removes the entry;
    /// the interrupted call does not consume it.
    pending_signals: VecDeque<i32>,
    exception_ports: exceptions::ExceptionPortRegistry,
    os_log: os_log::OsLog,
    clock_secs: u64,
    clock_nsecs: u32,
    xpc_registry: std::rc::Rc<std::cell::RefCell<xpc::XpcRegistry>>,
    launchd: launchd::LaunchdRegistry,
    next_source: u64,
    timers: HashMap<u64, sources::DispatchSourceTimer>,
    fd_sources: HashMap<u64, sources::DispatchSourceFd>,
    /// Bytes guest code wrote to fd 1 / fd 2 through `write`.
    /// There is no terminal here; the host reads them back.
    stdout_capture: Vec<u8>,
    stderr_capture: Vec<u8>,
    /// The IOKit device registry.
    io_registry: iokit::IORegistry,
    /// The AppleSMCClient connection state for the SMC
    /// keys endpoint published at boot.
    smc_client: iokit::SmcClient,
    /// configd's interface configuration.
    configd: configd::Configd,
    /// The SCDynamicStore backing store.
    dynamic_store: round2::DynamicStore,
    /// The guest file descriptor table.
    fds: files::GuestFdTable,
    /// The guest process credentials attribute
    /// authorization runs against.
    cred: setattrlist::GuestCred,
    /// The rights side of the Mach port namespace: rights with
    /// refcounts, port sets, attributes, and notifications.
    port_rights: mach_ports::MachPortRegistry,
    /// Mach semaphores by name (`semaphore_create` and
    /// the semaphore traps).
    semaphores: sync::SemaphoreTable,
    /// The emulated heap break for `sbrk`. 0 until the first
    /// `sbrk`, which starts it at `guest_memory::HEAP_BASE`.
    heap_break: u64,
    /// Recorded `madvise` calls: (addr, len, advice).
    madvise_log: Vec<(u64, u64, u32)>,
    /// Jetsam shedding policy: shared memorystatus level,
    /// respawn cooldowns, tick budget. The level cell is
    /// shared, so guest handles and the sysctl surface read it
    /// live.
    jetsam: jetsam::JetsamPolicy,
    /// kqueues created by `kqueue()`, by id.
    kqueues: HashMap<u32, events::Kqueue>,
    next_kq: u32,
    /// Mach eventlink pairs and their names.
    eventlinks: eventlink::EventlinkRegistry,
    /// Task identity tokens.
    identity_tokens: eventlink::TaskIdentityRegistry,
}

impl DarwinLayer {
    pub fn new() -> Self {
        // Boot: publish IONetworkStack so InterfaceNamer can
        // name interfaces at once, seed configd with the
        // interfaces this runtime provides, and publish the
        // InterfaceNamer key as *COMPLETE* so
        // SCNetworkInterfaceCopyAll returns promptly.
        let mut io_registry = iokit::IORegistry::new();
        io_registry.publish_network_stack();
        // Boot: publish the SMC keys endpoint beside the
        // network stack so libSMC's AppleSMC match succeeds
        // and key-index walks terminate.
        io_registry.publish_smc_endpoint();
        let configd = configd::Configd::boot();
        let mut dynamic_store = round2::DynamicStore::new();
        // Publish the joined Wi-Fi state with the namer key:
        // en0 IPv4, the primary interface, and the AirPort
        // entry, so the guest boots connected at full signal.
        configd.publish_network_state(&mut dynamic_store);
        Self {
            mappings: HashMap::new(),
            next_port: 1,
            ports: HashMap::new(),
            next_thread: 1,
            threads: HashMap::new(),
            next_queue: 1,
            queues: HashMap::new(),
            once_tokens: HashSet::new(),
            signal_handlers: HashMap::new(),
            signal_counts: HashMap::new(),
            pending_signals: VecDeque::new(),
            exception_ports: exceptions::ExceptionPortRegistry::new(),
            os_log: os_log::OsLog::new(),
            clock_secs: 0,
            clock_nsecs: 0,
            xpc_registry: std::rc::Rc::new(std::cell::RefCell::new(xpc::XpcRegistry::new())),
            launchd: launchd::LaunchdRegistry::new(),
            next_source: 1,
            timers: HashMap::new(),
            fd_sources: HashMap::new(),
            stdout_capture: Vec::new(),
            stderr_capture: Vec::new(),
            io_registry,
            smc_client: iokit::SmcClient::new(),
            configd,
            dynamic_store,
            fds: files::GuestFdTable::new(),
            cred: setattrlist::GuestCred::mobile(),
            port_rights: mach_ports::MachPortRegistry::new(),
            semaphores: sync::SemaphoreTable::new(),
            heap_break: 0,
            madvise_log: Vec::new(),
            kqueues: HashMap::new(),
            jetsam: jetsam::JetsamPolicy::new(),
            next_kq: 1,
            eventlinks: eventlink::EventlinkRegistry::new(),
            identity_tokens: eventlink::TaskIdentityRegistry::new(),
        }
    }

    /// Bytes the guest wrote to fd 1 through `write`.
    pub fn stdout_captured(&self) -> &[u8] {
        &self.stdout_capture
    }

    /// Bytes the guest wrote to fd 2 through `write`.
    pub fn stderr_captured(&self) -> &[u8] {
        &self.stderr_capture
    }

    /// Copy `len` bytes out of a live mapping at `addr`. The
    /// address must be inside a mapping this layer owns.
    fn read_guest_bytes(
        &self,
        addr: u64,
        len: usize,
    ) -> Result<Vec<u8>, DarwinError> {
        let mapping = self
            .mappings
            .values()
            .find(|m| {
                let base = m.as_ptr() as u64;
                addr >= base
                    && addr
                        .checked_add(len as u64)
                        .map_or(false, |end| end <= base + m.len() as u64)
            })
            .ok_or(DarwinError::InvalidArgument {
                call: "unmapped address",
                value: addr,
            })?;
        let base = mapping.as_ptr() as u64;
        let offset = (addr - base) as usize;
        Ok(unsafe {
            std::slice::from_raw_parts(mapping.as_ptr().add(offset), len)
                .to_vec()
        })
    }

    /// Write `bytes` into a live mapping at `addr`.
    fn write_guest_bytes(
        &mut self,
        addr: u64,
        bytes: &[u8],
    ) -> Result<(), DarwinError> {
        let mapping = self
            .mappings
            .values_mut()
            .find(|m| {
                let base = m.as_ptr() as u64;
                addr >= base
                    && addr
                        .checked_add(bytes.len() as u64)
                        .map_or(false, |end| end <= base + m.len() as u64)
            })
            .ok_or(DarwinError::InvalidArgument {
                call: "unmapped address",
                value: addr,
            })?;
        let base = mapping.as_ptr() as u64;
        let offset = (addr - base) as usize;
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                mapping.as_ptr().add(offset),
                bytes.len(),
            );
        }
        Ok(())
    }

    // ------------------------------------------------------------ guest files

    /// Register a file the guest can open by path.
    pub fn add_guest_file(&mut self, path: &str, bytes: &[u8]) {
        self.fds.add_file(path, bytes);
    }

    /// A copy of a registered guest file's bytes, or None.
    pub fn guest_file(&self, path: &str) -> Option<Vec<u8>> {
        self.fds.file_bytes(path)
    }

    /// Paths of the registered guest files, sorted.
    pub fn guest_file_names(&self) -> Vec<String> {
        self.fds.file_names()
    }

    /// The current emulated heap break, 0 before the first `sbrk`.
    pub fn heap_break(&self) -> u64 {
        self.heap_break
    }

    /// Recorded `madvise` calls: (addr, len, advice).
    pub fn madvise_log(&self) -> &[(u64, u64, u32)] {
        &self.madvise_log
    }

    /// Read a NUL-terminated string out of a live mapping. The
    /// string must end within 4096 bytes and inside one mapping.
    fn read_guest_cstr(&self, addr: u64) -> Result<String, DarwinError> {
        let mut bytes = Vec::new();
        for off in 0..4096u64 {
            let byte = self.read_guest_bytes(addr + off, 1)?;
            if byte[0] == 0 {
                return String::from_utf8(bytes).map_err(|_| {
                    DarwinError::InvalidArgument {
                        call: "guest path is not UTF-8",
                        value: addr,
                    }
                });
            }
            bytes.push(byte[0]);
        }
        Err(DarwinError::InvalidArgument {
            call: "guest path has no NUL terminator",
            value: addr,
        })
    }

    /// Write a Darwin arm64 `struct stat` (64-bit inode, 144
    /// bytes, per `sys/stat.h`) into a live mapping: mode at 4,
    /// nlink at 6, ino at 8, uid at 16, gid at 20, atime at 32,
    /// mtime at 48, ctime at 64, birthtime at 80 (the change
    /// time; the store keeps no separate birth time), size at
    /// 96, blocks at 104, blksize 4096 at 112, flags at 120.
    /// Attribute fields come from the stored `FileAttrs`, so
    /// a `setattrlist` change reads back through `stat`.
    fn write_stat(
        &mut self,
        addr: u64,
        stat: files::GuestStat,
        ino: u64,
        attrs: Option<files::FileAttrs>,
    ) -> Result<(), DarwinError> {
        let mut buf = [0u8; 144];
        buf[4..6].copy_from_slice(&(stat.mode as u16).to_le_bytes());
        buf[6..8].copy_from_slice(&1u16.to_le_bytes());
        buf[8..16].copy_from_slice(&ino.to_le_bytes());
        if let Some(attrs) = attrs {
            buf[16..20].copy_from_slice(&attrs.uid.to_le_bytes());
            buf[20..24].copy_from_slice(&attrs.gid.to_le_bytes());
            for (off, (sec, nsec)) in [
                (32, attrs.atime),
                (48, attrs.mtime),
                (64, attrs.ctime),
                (80, attrs.ctime),
            ] {
                buf[off..off + 8].copy_from_slice(&sec.to_le_bytes());
                buf[off + 8..off + 16].copy_from_slice(&nsec.to_le_bytes());
            }
            buf[120..124].copy_from_slice(&attrs.flags.to_le_bytes());
        }
        buf[96..104].copy_from_slice(&(stat.size as i64).to_le_bytes());
        buf[104..112]
            .copy_from_slice(&(((stat.size + 511) / 512 * 512) as i64).to_le_bytes());
        buf[112..116].copy_from_slice(&4096i32.to_le_bytes());
        self.write_guest_bytes(addr, &buf)
    }

    /// `open(path, flags, mode)`: the mode is accepted and
    /// ignored, the store keeps no permissions.
    pub fn open(
        &mut self,
        path_addr: u64,
        flags: i32,
        mode: i32,
    ) -> Result<i32, DarwinError> {
        let path = self.read_guest_cstr(path_addr)?;
        let _ = mode;
        self.fds.open(&path, flags)
    }

    /// Register a directory the guest can open by path.
    pub fn add_guest_dir(&mut self, path: &str, entries: &[&str]) {
        self.fds.add_dir(path, entries);
    }

    /// Paths of the registered guest directories, sorted.
    pub fn guest_dir_names(&self) -> Vec<String> {
        self.fds.dir_names()
    }

    /// `openat(dirfd, path, flags, mode)`.
    pub fn open_at(
        &mut self,
        dirfd: i32,
        path_addr: u64,
        flags: i32,
        mode: i32,
    ) -> Result<i32, DarwinError> {
        let path = self.read_guest_cstr(path_addr)?;
        let _ = mode;
        self.fds.open_at(dirfd, &path, flags)
    }

    /// `fstatat(dirfd, path, buf, flag)`: `AT_SYMLINK_NOFOLLOW`
    /// is accepted; the store has no symlinks, so it changes
    /// nothing. Any other flag bit is rejected.
    pub fn fstatat(
        &mut self,
        dirfd: i32,
        path_addr: u64,
        buf_addr: u64,
        flag: i32,
    ) -> Result<(), DarwinError> {
        if flag & !files::AT_SYMLINK_NOFOLLOW != 0 {
            return Err(DarwinError::InvalidArgument {
                call: "fstatat unknown flag",
                value: flag as u64,
            });
        }
        let path = self.read_guest_cstr(path_addr)?;
        let stat = self.fds.stat_at(dirfd, &path)?;
        let attrs = self.fds.attrs_at(dirfd, &path);
        // The inode is a hash of the path, as in `stat`.
        let mut ino: u64 = 0xcbf2_9ce4_8422_2325;
        for b in path.as_bytes() {
            ino ^= *b as u64;
            ino = ino.wrapping_mul(0x0000_0100_0000_01b3);
        }
        self.write_stat(buf_addr, stat, ino, attrs)
    }

    /// `readv(fd, iov, iovcnt)`: read into each iovec in turn.
    /// An iovec is 16 bytes in guest memory: base (u64), len
    /// (u64). A short read stops the vector.
    pub fn readv(
        &mut self,
        fd: i32,
        iov_addr: u64,
        iovcnt: usize,
    ) -> Result<u64, DarwinError> {
        if fd == 1 || fd == 2 {
            return Err(DarwinError::InvalidArgument {
                call: "readv from stdout/stderr",
                value: fd as u64,
            });
        }
        let mut lens = Vec::with_capacity(iovcnt);
        let mut addrs = Vec::with_capacity(iovcnt);
        for i in 0..iovcnt {
            let iov = self.read_guest_bytes(iov_addr + (i as u64) * 16, 16)?;
            let base = u64::from_le_bytes(iov[0..8].try_into().unwrap());
            let len = u64::from_le_bytes(iov[8..16].try_into().unwrap());
            addrs.push(base);
            lens.push(len as usize);
        }
        let chunks = self.fds.readv(fd, &lens)?;
        let mut total = 0u64;
        for (addr, chunk) in addrs.iter().zip(chunks.iter()) {
            if !chunk.is_empty() {
                self.write_guest_bytes(*addr, chunk)?;
            }
            total += chunk.len() as u64;
        }
        Ok(total)
    }

    /// `writev(fd, iov, iovcnt)`: write each iovec in turn.
    pub fn writev(
        &mut self,
        fd: i32,
        iov_addr: u64,
        iovcnt: usize,
    ) -> Result<u64, DarwinError> {
        let mut chunks: Vec<Vec<u8>> = Vec::with_capacity(iovcnt);
        for i in 0..iovcnt {
            let iov = self.read_guest_bytes(iov_addr + (i as u64) * 16, 16)?;
            let base = u64::from_le_bytes(iov[0..8].try_into().unwrap());
            let len = u64::from_le_bytes(iov[8..16].try_into().unwrap());
            chunks.push(self.read_guest_bytes(base, len as usize)?);
        }
        if fd == 1 {
            let total: usize = chunks.iter().map(|c| c.len()).sum();
            for chunk in &chunks {
                self.stdout_capture.extend_from_slice(chunk);
            }
            return Ok(total as u64);
        }
        if fd == 2 {
            let total: usize = chunks.iter().map(|c| c.len()).sum();
            for chunk in &chunks {
                self.stderr_capture.extend_from_slice(chunk);
            }
            return Ok(total as u64);
        }
        let refs: Vec<&[u8]> = chunks.iter().map(|c| c.as_slice()).collect();
        Ok(self.fds.writev(fd, &refs)? as u64)
    }

    /// `getdirentries64(fd, buf, bufsize, position)`: list a
    /// directory fd into guest memory and write the new position
    /// (entries read so far) back to `position`.
    pub fn getdirentries64(
        &mut self,
        fd: i32,
        buf_addr: u64,
        bufsize: usize,
        pos_addr: u64,
    ) -> Result<u64, DarwinError> {
        let (bytes, pos) = self.fds.getdirentries64(fd, bufsize)?;
        let n = bytes.len();
        if n > 0 {
            self.write_guest_bytes(buf_addr, &bytes)?;
        }
        self.write_guest_bytes(pos_addr, &(pos as i64).to_le_bytes())?;
        Ok(n as u64)
    }

    /// `read(fd, buf, len)`: bytes read into a live mapping.
    pub fn read(
        &mut self,
        fd: i32,
        buf_addr: u64,
        len: usize,
    ) -> Result<u64, DarwinError> {
        if fd == 1 || fd == 2 {
            return Err(DarwinError::InvalidArgument {
                call: "read from stdout/stderr",
                value: fd as u64,
            });
        }
        let bytes = self.fds.read(fd, len)?;
        let n = bytes.len();
        if n > 0 {
            self.write_guest_bytes(buf_addr, &bytes)?;
        }
        Ok(n as u64)
    }

    /// `close(fd)`: the descriptor's kevent watches drop
    /// with it, as they do on Darwin.
    pub fn close(&mut self, fd: i32) -> Result<(), DarwinError> {
        self.fds.close(fd)?;
        self.notify_fd_closed(fd);
        Ok(())
    }

    /// `lseek(fd, offset, whence)`.
    pub fn lseek(
        &mut self,
        fd: i32,
        offset: i64,
        whence: i32,
    ) -> Result<u64, DarwinError> {
        self.fds.lseek(fd, offset, whence)
    }

    /// `fstat(fd, buf)`.
    pub fn fstat(&mut self, fd: i32, buf_addr: u64) -> Result<(), DarwinError> {
        let stat = self.fds.fstat(fd)?;
        let attrs = self.fds.attrs_of_fd(fd);
        self.write_stat(buf_addr, stat, fd as u64, attrs)
    }

    /// `stat(path, buf)`.
    pub fn stat(&mut self, path_addr: u64, buf_addr: u64) -> Result<(), DarwinError> {
        let path = self.read_guest_cstr(path_addr)?;
        let stat = self.fds.stat(&path)?;
        let attrs = self.fds.attrs_at_path(&path);
        // The inode is a hash of the path: stable for one path,
        // distinct across paths in practice.
        let mut ino: u64 = 0xcbf2_9ce4_8422_2325;
        for b in path.as_bytes() {
            ino ^= *b as u64;
            ino = ino.wrapping_mul(0x0000_0100_0000_01b3);
        }
        self.write_stat(buf_addr, stat, ino, attrs)
    }

    /// `truncate(path, len)`.
    pub fn truncate(&mut self, path_addr: u64, len: u64) -> Result<(), DarwinError> {
        let path = self.read_guest_cstr(path_addr)?;
        self.fds.truncate(&path, len)
    }

    /// `ftruncate(fd, len)`.
    pub fn ftruncate(&mut self, fd: i32, len: u64) -> Result<(), DarwinError> {
        self.fds.ftruncate(fd, len)
    }

    /// Set the guest process credentials attribute
    /// authorization runs against.
    pub fn set_cred(&mut self, cred: setattrlist::GuestCred) {
        self.cred = cred;
    }

    /// Attributes of a registered guest file, or None.
    pub fn guest_file_attrs(&self, path: &str) -> Option<files::FileAttrs> {
        self.fds.attrs_at_path(path)
    }

    /// Read a guest path for an attribute call: copy-in
    /// bounded by MAXPATHLEN (1024), so an over-long path
    /// is `ENAMETOOLONG` and an unmapped one `EFAULT`,
    /// as in XNU.
    fn read_guest_path(&self, addr: u64) -> Result<String, DarwinError> {
        let mut bytes = Vec::new();
        for off in 0..1024u64 {
            let byte = self.read_guest_bytes(addr + off, 1).map_err(|_| {
                DarwinError::SystemCall {
                    call: "setattrlist",
                    errno: 14, // EFAULT
                }
            })?;
            if byte[0] == 0 {
                return String::from_utf8(bytes).map_err(|_| {
                    DarwinError::SystemCall {
                        call: "setattrlist",
                        errno: 22, // EINVAL
                    }
                });
            }
            bytes.push(byte[0]);
        }
        Err(DarwinError::SystemCall {
            call: "setattrlist",
            errno: 63, // ENAMETOOLONG
        })
    }

    /// Copy in the attrlist and attribute buffer for one
    /// setattrlist-family call. An unmapped attrlist is
    /// `EFAULT`; an oversize buffer is left unread (the
    /// core returns `ENOMEM` for it after the empty
    /// check, as XNU does).
    fn read_attr_args(
        &self,
        alist_addr: u64,
        buf_addr: u64,
        buf_size: usize,
    ) -> Result<(setattrlist::AttrList, Vec<u8>), DarwinError> {
        let efault = || DarwinError::SystemCall {
            call: "setattrlist",
            errno: 14, // EFAULT
        };
        let alist_bytes = self
            .read_guest_bytes(alist_addr, setattrlist::AttrList::GUEST_SIZE)
            .map_err(|_| efault())?;
        let al = setattrlist::AttrList::from_guest_bytes(&alist_bytes)
            .ok_or_else(efault)?;
        let buf = if buf_size == 0 || buf_size > 8192 {
            Vec::new()
        } else {
            self.read_guest_bytes(buf_addr, buf_size)
                .map_err(|_| efault())?
        };
        Ok((al, buf))
    }

    /// `setattrlist(path, alist, buf, size, options)`.
    /// The file is held before the attrlist is copied
    /// in, as in XNU: lookup errors beat a bad attrlist
    /// pointer.
    pub fn setattrlist(
        &mut self,
        path_addr: u64,
        alist_addr: u64,
        buf_addr: u64,
        buf_size: usize,
        options: u32,
    ) -> Result<(), DarwinError> {
        let path = self.read_guest_path(path_addr)?;
        setattrlist::check_lookup_options(options)?;
        let held = self.fds.hold_path(&path)?;
        let (al, buf) = self.read_attr_args(alist_addr, buf_addr, buf_size)?;
        let now = (self.clock_secs as i64, self.clock_nsecs as i64);
        let cred = self.cred.clone();
        setattrlist::setattrlist_held(
            &mut self.fds,
            &held,
            &al,
            &buf,
            buf_size,
            options,
            &cred,
            now,
        )
    }

    /// `fsetattrlist(fd, alist, buf, size, options)`.
    pub fn fsetattrlist(
        &mut self,
        fd: i32,
        alist_addr: u64,
        buf_addr: u64,
        buf_size: usize,
        options: u32,
    ) -> Result<(), DarwinError> {
        let held = self.fds.hold_fd(fd)?;
        let (al, buf) = self.read_attr_args(alist_addr, buf_addr, buf_size)?;
        let now = (self.clock_secs as i64, self.clock_nsecs as i64);
        let cred = self.cred.clone();
        setattrlist::setattrlist_held(
            &mut self.fds,
            &held,
            &al,
            &buf,
            buf_size,
            options,
            &cred,
            now,
        )
    }

    /// `setattrlistat(dirfd, path, alist, buf, size,
    /// options)`.
    pub fn setattrlistat(
        &mut self,
        dirfd: i32,
        path_addr: u64,
        alist_addr: u64,
        buf_addr: u64,
        buf_size: usize,
        options: u32,
    ) -> Result<(), DarwinError> {
        let path = self.read_guest_path(path_addr)?;
        setattrlist::check_lookup_options(options)?;
        let held = self.fds.hold_at(dirfd, &path)?;
        let (al, buf) = self.read_attr_args(alist_addr, buf_addr, buf_size)?;
        let now = (self.clock_secs as i64, self.clock_nsecs as i64);
        let cred = self.cred.clone();
        setattrlist::setattrlist_held(
            &mut self.fds,
            &held,
            &al,
            &buf,
            buf_size,
            options,
            &cred,
            now,
        )
    }

    /// `fsync(fd)`.
    pub fn fsync(&mut self, fd: i32) -> Result<(), DarwinError> {
        self.fds.fsync(fd)
    }

    /// `dup(fd)`.
    pub fn dup(&mut self, fd: i32) -> Result<i32, DarwinError> {
        self.fds.dup(fd)
    }

    /// `dup2(from, to)`. Replacing an open `to` closes it,
    /// so its kevent watches drop with it.
    pub fn dup2(&mut self, from: i32, to: i32) -> Result<i32, DarwinError> {
        let replaced = from != to && self.fds.is_open(to);
        let fd = self.fds.dup2(from, to)?;
        if replaced {
            self.notify_fd_closed(to);
        }
        Ok(fd)
    }

    /// `dup3(from, to, flags)`: `dup2` with descriptor flags.
    /// Replacing an open `to` closes it first, and the
    /// replaced descriptor's kevent watches are dropped, the
    /// way a close drops them.
    pub fn dup3(
        &mut self,
        from: i32,
        to: i32,
        flags: i32,
    ) -> Result<i32, DarwinError> {
        let replaced = self.fds.is_open(to);
        let fd = self.fds.dup3(from, to, flags)?;
        if replaced {
            self.notify_fd_closed(to);
        }
        Ok(fd)
    }

    /// `pipe(fds)`: writes the read end then the write end as
    /// two i32s into a live mapping.
    pub fn pipe(&mut self, fds_addr: u64) -> Result<(), DarwinError> {
        let (read, write) = self.fds.pipe();
        self.write_pipe_fds(fds_addr, read, write)
    }

    /// `pipe2(fds, flags)`: `pipe` with both ends born
    /// carrying `flags` (`O_NONBLOCK`/`O_CLOEXEC`/`O_CLOFORK`).
    /// The pair lands in guest memory exactly as `pipe`
    /// writes it; the syscall bridge returns one value in x0
    /// and reserves x1 for errno, so the fildes write is the
    /// observable contract, as it already is for `pipe`.
    pub fn pipe2(&mut self, fds_addr: u64, flags: i32) -> Result<(), DarwinError> {
        let (read, write) = self.fds.pipe2(flags)?;
        self.write_pipe_fds(fds_addr, read, write)
    }

    fn write_pipe_fds(
        &mut self,
        fds_addr: u64,
        read: i32,
        write: i32,
    ) -> Result<(), DarwinError> {
        let mut buf = [0u8; 8];
        buf[0..4].copy_from_slice(&read.to_le_bytes());
        buf[4..8].copy_from_slice(&write.to_le_bytes());
        self.write_guest_bytes(fds_addr, &buf)
    }

    /// `fcntl(fd, cmd, arg)`: descriptor and status flags.
    pub fn fcntl(&mut self, fd: i32, cmd: i32, arg: i32) -> Result<i32, DarwinError> {
        self.fds.fcntl(fd, cmd, arg)
    }

    /// Tell every kqueue that descriptor `fd` closed: its
    /// READ/WRITE/VNODE registrations drop, so a later
    /// description on the same number does not inherit the
    /// old one's watches. Dispatch sources watch host
    /// descriptors, not guest ones, so kevent is the only
    /// guest watcher surface to notify.
    fn notify_fd_closed(&mut self, fd: i32) {
        if fd < 0 {
            return;
        }
        for queue in self.kqueues.values_mut() {
            queue.forget_fd(fd as u64);
        }
    }

    /// `sbrk(increment)`: move the emulated heap break and
    /// return the old one. The break starts at
    /// `guest_memory::HEAP_BASE` on the first call. A negative
    /// increment shrinks it, never below the base.
    pub fn sbrk(&mut self, increment: i64) -> Result<u64, DarwinError> {
        if self.heap_break == 0 {
            self.heap_break = guest_memory::HEAP_BASE;
        }
        let old = self.heap_break;
        let new = old
            .checked_add_signed(increment)
            .filter(|v| *v >= guest_memory::HEAP_BASE)
            .ok_or(DarwinError::InvalidArgument {
                call: "sbrk below the heap base",
                value: increment as u64,
            })?;
        self.heap_break = new;
        Ok(old)
    }

    /// `madvise(addr, len, advice)`: the range must sit inside
    /// one live mapping; the advice is recorded, nothing is
    /// paged in or out.
    pub fn madvise(
        &mut self,
        addr: u64,
        len: usize,
        advice: u32,
    ) -> Result<(), DarwinError> {
        if advice > MADV_CAN_REUSE {
            return Err(DarwinError::InvalidArgument {
                call: "madvise unknown advice",
                value: advice as u64,
            });
        }
        let end =
            addr.checked_add(len as u64)
                .ok_or(DarwinError::InvalidArgument {
                    call: "madvise range overflow",
                    value: addr,
                })?;
        let inside = self.mappings.values().any(|m| {
            let base = m.as_ptr() as u64;
            addr >= base && end <= base + m.len() as u64
        });
        if !inside {
            return Err(DarwinError::InvalidArgument {
                call: "madvise unmapped address",
                value: addr,
            });
        }
        self.madvise_log.push((addr, len as u64, advice));
        Ok(())
    }

    /// `mincore(addr, len, vec)`: one byte per page, 1
    /// when the page sits in a live mapping. XNU
    /// refuses no address (round 19 oracle): an
    /// unmapped page reads `0x80`, each page is judged
    /// by itself, and zero length is not an error. A
    /// range whose end wraps, by length or by page
    /// rounding, is `EINVAL`. The result vector is a
    /// copyout: an absent or unwritable vector is
    /// `EFAULT` for the caller, never a fault here.
    pub fn mincore(
        &mut self,
        addr: u64,
        len: usize,
        vec_addr: u64,
    ) -> Result<(), DarwinError> {
        if len == 0 {
            return Ok(());
        }
        let einval = || DarwinError::SystemCall {
            call: "mincore",
            errno: EINVAL,
        };
        let end = addr.checked_add(len as u64).ok_or_else(einval)?;
        end.checked_add(0xfff).ok_or_else(einval)?;
        let start_page = addr & !0xfff;
        let pages = (end - start_page).div_ceil(0x1000);
        let mut out = Vec::with_capacity(pages as usize);
        for i in 0..pages {
            let page = start_page + i * 0x1000;
            let inside = self.mappings.values().any(|m| {
                let base = m.as_ptr() as u64;
                page >= base && page < base + m.len() as u64
            });
            out.push(if inside { 1u8 } else { 0x80 });
        }
        self.write_guest_bytes(vec_addr, &out)
            .map_err(|_| DarwinError::SystemCall {
                call: "mincore copyout",
                errno: EFAULT,
            })
    }

    // ------------------------------------------------------------ signals

    /// `signal` / `sigaction`: install a handler for `signum`.
    /// Handler 0 is the default action, 1 is ignore, any other
    /// address is a guest handler. `SIGKILL` and `SIGSTOP` cannot
    /// be caught and are rejected.
    pub fn install_signal_handler(
        &mut self,
        signum: i32,
        handler: u64,
    ) -> Result<(), DarwinError> {
        if signum == SIGKILL || signum == SIGSTOP {
            return Err(DarwinError::InvalidArgument {
                call: "sigaction cannot catch SIGKILL/SIGSTOP",
                value: signum as u64,
            });
        }
        let disposition = match handler {
            0 => SignalHandler::Default,
            1 => SignalHandler::Ignore,
            addr => SignalHandler::Guest(addr),
        };
        self.signal_handlers.insert(signum, disposition);
        Ok(())
    }

    /// Install a host closure as a signal handler. This is how
    /// host-side tests observe signals on x86_64, where guest
    /// code cannot run.
    pub fn install_host_signal_handler<F>(&mut self, signum: i32, handler: F)
    where
        F: Fn(i32) + Send + Sync + 'static,
    {
        self.signal_handlers
            .insert(signum, SignalHandler::Host(Arc::new(handler)));
    }

    /// Reset a signal to its default disposition.
    pub fn reset_signal_handler(&mut self, signum: i32) {
        self.signal_handlers.remove(&signum);
    }

    /// How many times `signum` has been raised.
    pub fn signal_count(&self, signum: i32) -> u64 {
        self.signal_counts.get(&signum).copied().unwrap_or(0)
    }

    /// Post a signal as pending without delivering it: the
    /// seam signal delivery uses for a blocked signal, and
    /// the state a blocking call checks to answer `EINTR`.
    pub fn queue_pending_signal(&mut self, signum: i32) {
        self.pending_signals.push_back(signum);
    }

    /// Signals currently pending delivery, oldest first.
    pub fn pending_signals(&self) -> &VecDeque<i32> {
        &self.pending_signals
    }

    /// `raise` / `kill`: deliver `signum` to this process. A
    /// guest handler runs through the trampoline with the signal
    /// number in x0 and its return value is the guest x0; a host
    /// handler runs on the calling thread; the default action and
    /// ignore both return 0. ARM64 only for guest handlers.
    pub fn raise_signal(&mut self, signum: i32) -> Result<u64, DarwinError> {
        *self.signal_counts.entry(signum).or_insert(0) += 1;
        match self.signal_handlers.get(&signum) {
            None | Some(SignalHandler::Default) | Some(SignalHandler::Ignore) => Ok(0),
            Some(SignalHandler::Host(handler)) => {
                handler(signum);
                Ok(0)
            }
            Some(SignalHandler::Guest(addr)) => {
                let addr = *addr;
                #[cfg(not(target_arch = "aarch64"))]
                {
                    let _ = addr;
                    Err(unimplemented("guest execution needs an ARM64 host"))
                }
                #[cfg(target_arch = "aarch64")]
                {
                    let stack = RealMapping::new_stack(DEFAULT_THREAD_STACK_SIZE)
                        .map_err(memory_error_to_darwin)?;
                    let top = stack.as_ptr() as u64 + stack.len() as u64;
                    let mut state = GuestState {
                        regs: [0; 31],
                        sp: top,
                        pc: addr,
                        tpidrro_el0: 0,
                        vregs: [0; 8],
                    };
                    state.set_x(0, signum as u64);
                    let ret = enter_guest(&mut state)
                        .map_err(|_| DarwinError::SystemCall {
                            call: "signal handler",
                            errno: -1,
                        })?;
                    drop(stack);
                    Ok(ret)
                }
            }
        }
    }

    // ------------------------------------------------------------ exceptions

    /// Register an exception port: `task_set_exception_ports`.
    pub fn set_exception_port(
        &mut self,
        exc_type: exceptions::ExceptionType,
        handler: exceptions::ExceptionHandler,
    ) {
        self.exception_ports.set_port(exc_type, handler);
    }

    /// Install a host closure as an exception handler.
    pub fn install_host_exception_handler<F>(
        &mut self,
        exc_type: exceptions::ExceptionType,
        handler: F,
    ) where
        F: Fn(&exceptions::ExceptionInfo) -> exceptions::ExceptionDisposition
            + Send
            + Sync
            + 'static,
    {
        self.exception_ports.install_host_handler(exc_type, handler);
    }

    /// Raise an exception on the registered port. `None` means no
    /// port was registered and the default action applies.
    pub fn raise_exception(
        &mut self,
        info: exceptions::ExceptionInfo,
    ) -> Result<Option<exceptions::ExceptionDisposition>, DarwinError> {
        self.exception_ports.raise(info)
    }

    /// How many times `exc_type` has been raised.
    pub fn exception_count(&self, exc_type: exceptions::ExceptionType) -> u64 {
        self.exception_ports.count(exc_type)
    }

    /// `host_info` (`HOST_BASIC_INFO`): fixed test values for the
    /// target device, not read from the host.
    pub fn host_info(&self) -> exceptions::HostInfo {
        exceptions::HostInfo::test_values()
    }

    /// `task_info` (`TASK_BASIC_INFO`): fixed test values for the
    /// single guest process, not read from the host.
    pub fn task_info(&self) -> exceptions::TaskInfo {
        exceptions::TaskInfo::test_values()
    }

    // ------------------------------------------------------------ os_log

    /// `os_log`: append a line to the in-memory sink.
    pub fn os_log(
        &self,
        level: os_log::OsLogLevel,
        subsystem: &str,
        category: &str,
        message: &str,
    ) {
        self.os_log.log(level, subsystem, category, message);
    }

    /// A snapshot of every logged line, in order.
    pub fn os_log_entries(&self) -> Vec<os_log::OsLogEntry> {
        self.os_log.entries()
    }

    // ------------------------------------------------------------ sysctl

    /// `sysctlbyname`: fixed test values for the names a guest
    /// actually queries. Unknown names are invalid arguments.
    pub fn sysctl(&self, name: &str) -> Result<SysctlValue, DarwinError> {
        match name {
            "hw.machine" => Ok(SysctlValue::String("arm64".to_string())),
            "hw.model" => Ok(SysctlValue::String("iPhone15,3".to_string())),
            "hw.ncpu" => Ok(SysctlValue::Integer(8)),
            "hw.memsize" => Ok(SysctlValue::Integer(6 * 1024 * 1024 * 1024)),
            "kern.osrelease" => Ok(SysctlValue::String("23.0.0".to_string())),
            "kern.ostype" => Ok(SysctlValue::String("Darwin".to_string())),
            "kern.hostname" => Ok(SysctlValue::String("iphone".to_string())),
            // Live, not a fixed test value: guests cache-trim
            // on this level, so it tracks host pressure.
            "kern.memorystatus_level" => Ok(SysctlValue::Integer(
                self.jetsam.memorystatus_get_level() as i64,
            )),
            _ => Err(DarwinError::InvalidArgument {
                call: "sysctl unknown name",
                value: 0,
            }),
        }
    }

    /// Alias for `sysctl`, matching the `sysctlbyname` entry point.
    pub fn sysctlbyname(&self, name: &str) -> Result<SysctlValue, DarwinError> {
        self.sysctl(name)
    }

    /// `memorystatus_get_level`: host available memory as a
    /// percentage 0..=100, read live from the shared cell.
    pub fn memorystatus_get_level(&self) -> u8 {
        self.jetsam.memorystatus_get_level()
    }

    /// The shared memorystatus level handle. Clones read the
    /// same cell live; hand one to each guest process instead
    /// of copying the level at fork.
    pub fn memorystatus_level_handle(&self) -> jetsam::SharedLevel {
        self.jetsam.level_handle()
    }

    /// The jetsam shedding policy, for the host tick that
    /// samples pressure and sheds guest processes.
    pub fn jetsam_policy_mut(&mut self) -> &mut jetsam::JetsamPolicy {
        &mut self.jetsam
    }

    // ------------------------------------------------------------ vm calls

    /// `vm_allocate`: allocate a zeroed anonymous region, backed
    /// by the same mappings as `mmap`. Returns the host address.
    pub fn vm_allocate(&mut self, size: usize) -> Result<u64, DarwinError> {
        self.mmap(
            0,
            size,
            VM_PROT_READ | VM_PROT_WRITE,
            MAP_PRIVATE | MAP_ANON,
            GuestFd(-1),
            0,
        )
    }

    /// `vm_protect`: change protections on a whole live mapping.
    pub fn vm_protect(
        &mut self,
        addr: u64,
        size: usize,
        prot: u32,
    ) -> Result<(), DarwinError> {
        self.mprotect(addr, size, prot)
    }

    /// `vm_deallocate`: release a whole live mapping.
    pub fn vm_deallocate(&mut self, addr: u64, size: usize) -> Result<(), DarwinError> {
        self.munmap(addr, size)
    }

    // ------------------------------------------------------------ clock

    /// Set the caller-controlled clock. The clock starts at the
    /// epoch until set; nothing here reads the host clock.
    pub fn set_time(&mut self, secs: u64, nsecs: u32) {
        self.clock_secs = secs;
        self.clock_nsecs = nsecs % 1_000_000_000;
    }

    /// Advance the caller-controlled clock.
    pub fn advance_time(&mut self, secs: u64, nsecs: u32) {
        let total = self.clock_nsecs as u64 + nsecs as u64;
        self.clock_secs += secs + total / 1_000_000_000;
        self.clock_nsecs = (total % 1_000_000_000) as u32;
    }

    /// `gettimeofday`: (seconds, microseconds) on the controlled
    /// clock.
    pub fn gettimeofday(&self) -> (u64, u32) {
        (self.clock_secs, self.clock_nsecs / 1000)
    }

    /// `clock_gettime`: (seconds, nanoseconds) on the controlled
    /// clock. `CLOCK_REALTIME` and `CLOCK_MONOTONIC` both read
    /// the same controlled clock; any other id is invalid.
    pub fn clock_gettime(&self, clock_id: u32) -> Result<(u64, u32), DarwinError> {
        match clock_id {
            CLOCK_REALTIME | CLOCK_MONOTONIC => Ok((self.clock_secs, self.clock_nsecs)),
            _ => Err(DarwinError::InvalidArgument {
                call: "clock_gettime unknown clock",
                value: clock_id as u64,
            }),
        }
    }

    /// The controlled clock in milliseconds, for kqueue timers.
    fn now_ms(&self) -> u64 {
        self.clock_secs * 1000 + (self.clock_nsecs / 1_000_000) as u64
    }

    // ------------------------------------------------------------ events

    /// `kqueue()`: create a new event queue and return its id.
    pub fn kqueue_create(&mut self) -> u32 {
        let id = self.next_kq;
        self.next_kq += 1;
        self.kqueues.insert(id, events::Kqueue::new());
        id
    }

    /// `kevent(kq, changelist)`: apply the changelist, then
    /// return the events ready right now. Readiness of file
    /// descriptors comes from the fd table; timers fire on the
    /// controlled clock. Never blocks.
    pub fn kevent(
        &mut self,
        kq: u32,
        changes: &[events::Kevent],
    ) -> Result<Vec<events::Kevent>, DarwinError> {
        if !self.kqueues.contains_key(&kq) {
            return Err(DarwinError::InvalidArgument {
                call: "kevent unknown kqueue",
                value: kq as u64,
            });
        }
        let now_ms = self.now_ms();
        self.kqueues.get_mut(&kq).unwrap().register(changes, now_ms);
        let readiness: std::collections::HashMap<u64, (bool, bool)> = self
            .kqueues
            .get(&kq)
            .unwrap()
            .registrations()
            .iter()
            .map(|(ident, _)| {
                let fd = *ident as i32;
                (
                    *ident,
                    (self.fds.is_readable(fd), self.fds.is_writable(fd)),
                )
            })
            .collect();
        // EVFILT_MACHPORT readiness: a port ident answers with
        // its queued count; a port-set ident answers with the
        // members' counts together.
        let machport_ready: std::collections::HashMap<u64, i64> = self
            .kqueues
            .get(&kq)
            .unwrap()
            .registrations()
            .iter()
            .filter(|(_, filter)| *filter == events::EVFILT_MACHPORT)
            .filter_map(|(ident, _)| {
                let queued = self.mach_port_set_queued(MachPort(*ident as u32))?;
                if queued > 0 {
                    Some((*ident, queued as i64))
                } else {
                    None
                }
            })
            .collect();
        Ok(self.kqueues.get_mut(&kq).unwrap().pending_machport(
            now_ms,
            &|ident| readiness.get(&ident).map(|r| r.0).unwrap_or(false),
            &|ident| readiness.get(&ident).map(|r| r.1).unwrap_or(false),
            &|ident| machport_ready.get(&ident).copied(),
        ))
    }

    /// Latch a user event on a queue: the next `kevent` reports it.
    pub fn kevent_trigger_user(
        &mut self,
        kq: u32,
        ident: u64,
        data: i64,
    ) -> Result<(), DarwinError> {
        match self.kqueues.get_mut(&kq) {
            Some(queue) => {
                queue.trigger_user(ident, data);
                Ok(())
            }
            None => Err(DarwinError::InvalidArgument {
                call: "kevent unknown kqueue",
                value: kq as u64,
            }),
        }
    }

    /// `poll(fds)`: for each (fd, requested events) return
    /// (fd, returned events). Never blocks; the timeout argument
    /// of the real call is accepted and ignored.
    pub fn poll_fds(&self, fds: &[(i32, i16)]) -> Vec<(i32, i16)> {
        fds.iter()
            .map(|(fd, events)| {
                let mut revents: i16 = 0;
                if !self.fds.is_open(*fd) {
                    return (*fd, events::POLLNVAL);
                }
                if events & events::POLLIN != 0 && self.fds.is_readable(*fd) {
                    revents |= events::POLLIN;
                }
                if events & events::POLLOUT != 0 && self.fds.is_writable(*fd) {
                    revents |= events::POLLOUT;
                }
                (*fd, revents)
            })
            .collect()
    }

    /// `select` over explicit fd lists: (ready to read, ready to
    /// write, exceptional). An unknown fd lands in the
    /// exceptional set, as `select` reports `EBADF` through it.
    pub fn select_fds(
        &self,
        read: &[i32],
        write: &[i32],
        except: &[i32],
    ) -> (Vec<i32>, Vec<i32>, Vec<i32>) {
        let ready_read: Vec<i32> = read
            .iter()
            .copied()
            .filter(|fd| self.fds.is_readable(*fd))
            .collect();
        let ready_write: Vec<i32> = write
            .iter()
            .copied()
            .filter(|fd| self.fds.is_writable(*fd))
            .collect();
        let ready_except: Vec<i32> = except
            .iter()
            .copied()
            .filter(|fd| !self.fds.is_open(*fd))
            .collect();
        (ready_read, ready_write, ready_except)
    }

    /// `nanosleep`: there is no BSD syscall number for it in
    /// syscalls.master (it is a libSystem call over Mach waits),
    /// so it is emulated by advancing the controlled clock.
    pub fn nanosleep(&mut self, secs: u64, nsecs: u32) {
        self.advance_time(secs, nsecs);
    }

    /// `nanosleep` with its signal answer. On Darwin the
    /// sleep rides a Mach semaphore wait, and a signal ends
    /// that wait with `KERN_ABORTED`: the call returns
    /// `EINTR` and the unslept remainder, instead of
    /// re-sleeping through the signal. The controlled clock
    /// does not block, so the interruption this seam can
    /// see is a signal already pending at entry: the clock
    /// does not advance and the remainder is the whole
    /// request. A signal arriving mid-sleep on a real
    /// blocking wait is `sync::nanosleep_abortable`, which
    /// measures the remainder from elapsed time. The signal
    /// stays pending either way; delivery is separate.
    pub fn nanosleep_interruptible(
        &mut self,
        secs: u64,
        nsecs: u32,
    ) -> Result<(), NanosleepInterrupted> {
        let total_secs = secs + (nsecs / 1_000_000_000) as u64;
        let total_nsecs = nsecs % 1_000_000_000;
        if (total_secs > 0 || total_nsecs > 0) && !self.pending_signals.is_empty() {
            return Err(NanosleepInterrupted {
                errno: EINTR,
                remaining_secs: total_secs,
                remaining_nsecs: total_nsecs,
            });
        }
        self.advance_time(secs, nsecs);
        Ok(())
    }

    /// `usleep`: same emulation as `nanosleep`, in microseconds.
    pub fn usleep(&mut self, usecs: u64) {
        self.advance_time(usecs / 1_000_000, ((usecs % 1_000_000) * 1000) as u32);
    }

    /// Translate Darwin VM_PROT_* bits to guest-memory PROT_* bits.
    fn darwin_prot_to_guest(prot: u32) -> u32 {
        let mut out = 0;
        if prot & VM_PROT_READ != 0 {
            out |= PROT_READ;
        }
        if prot & VM_PROT_WRITE != 0 {
            out |= PROT_WRITE;
        }
        if prot & VM_PROT_EXECUTE != 0 {
            out |= PROT_EXEC;
        }
        out
    }

    fn check_prot(prot: u32) -> Result<(), DarwinError> {
        if prot & !(VM_PROT_READ | VM_PROT_WRITE | VM_PROT_EXECUTE) != 0 {
            return Err(DarwinError::InvalidArgument {
                call: "prot",
                value: prot as u64,
            });
        }
        if prot & VM_PROT_WRITE != 0 && prot & VM_PROT_EXECUTE != 0 {
            return Err(DarwinError::InvalidArgument {
                call: "prot W+X",
                value: prot as u64,
            });
        }
        Ok(())
    }

    /// Darwin `mmap`: anonymous private mapping only. The hint in
    /// `addr` is ignored unless `MAP_FIXED` is set, which is
    /// rejected: a fixed guest address cannot be honoured by a host
    /// `mmap` in this model. Returns the host address of the real
    /// mapping. `len` is rounded up to a page by the mapping.
    pub fn mmap(
        &mut self,
        addr: u64,
        len: usize,
        prot: u32,
        flags: u32,
        fd: GuestFd,
        offset: i64,
    ) -> Result<u64, DarwinError> {
        if len == 0 {
            return Err(DarwinError::InvalidArgument {
                call: "mmap",
                value: 0,
            });
        }
        Self::check_prot(prot)?;
        if flags & MAP_ANON == 0 {
            return Err(unimplemented("file-backed mmap"));
        }
        if flags & MAP_FIXED != 0 {
            return Err(unimplemented("MAP_FIXED mmap"));
        }
        if fd.0 != -1 || offset != 0 {
            return Err(DarwinError::InvalidArgument {
                call: "mmap fd/offset for anonymous mapping",
                value: fd.0 as u64,
            });
        }
        let _ = addr;
        let mut mapping =
            RealMapping::new_stack(len).map_err(memory_error_to_darwin)?;
        let host_prot = Self::darwin_prot_to_guest(prot);
        if host_prot != (PROT_READ | PROT_WRITE) {
            mapping
                .protect(host_prot)
                .map_err(memory_error_to_darwin)?;
        }
        let host_addr = mapping.as_ptr() as u64;
        self.mappings.insert(host_addr, mapping);
        Ok(host_addr)
    }

    /// Darwin `mprotect`: change protections on a whole live
    /// mapping. Only the full range of a mapping returned by
    /// `mmap` is accepted; subranges are rejected as invalid
    /// arguments until a later milestone tracks them.
    pub fn mprotect(&mut self, addr: u64, len: usize, prot: u32) -> Result<(), DarwinError> {
        Self::check_prot(prot)?;
        let mapping = self.mappings.get_mut(&addr).ok_or(DarwinError::InvalidArgument {
            call: "mprotect unmapped address",
            value: addr,
        })?;
        let aligned_len = len.div_ceil(0x1000) * 0x1000;
        if aligned_len != mapping.len() {
            return Err(DarwinError::InvalidArgument {
                call: "mprotect subrange",
                value: len as u64,
            });
        }
        let host_prot = Self::darwin_prot_to_guest(prot);
        mapping
            .protect(host_prot)
            .map_err(memory_error_to_darwin)
    }

    /// Darwin `munmap`: release a whole live mapping. Only the
    /// full range of a mapping returned by `mmap` is accepted.
    pub fn munmap(&mut self, addr: u64, len: usize) -> Result<(), DarwinError> {
        let mapping = self.mappings.get(&addr).ok_or(DarwinError::InvalidArgument {
            call: "munmap unmapped address",
            value: addr,
        })?;
        let aligned_len = len.div_ceil(0x1000) * 0x1000;
        if aligned_len != mapping.len() {
            return Err(DarwinError::InvalidArgument {
                call: "munmap subrange",
                value: len as u64,
            });
        }
        self.mappings.remove(&addr);
        Ok(())
    }

    /// `pthread_create`: start a guest thread running `start` at the
    /// given guest address, with `arg` in x0. The thread gets its
    /// own guest stack and a TLS block whose first word holds the
    /// thread id. ARM64 only; on other hosts guest code cannot run
    /// and this returns NotImplemented. The trampoline serializes
    /// entries, so two guest threads take turns, they do not run
    /// guest code at the same instant.
    pub fn pthread_create(
        &mut self,
        attr: Option<PthreadAttr>,
        start: u64,
        arg: u64,
    ) -> Result<PthreadId, DarwinError> {
        if start == 0 {
            return Err(DarwinError::InvalidArgument {
                call: "pthread_create start",
                value: 0,
            });
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            let _ = (attr, start, arg);
            return Err(unimplemented("guest execution needs an ARM64 host"));
        }
        #[cfg(target_arch = "aarch64")]
        {
            let stack_size = attr
                .and_then(|a| {
                    if a.stack_size == 0 {
                        None
                    } else {
                        Some(a.stack_size as usize)
                    }
                })
                .unwrap_or(DEFAULT_THREAD_STACK_SIZE)
                .clamp(16 * 1024, 8 * 1024 * 1024);
            let id = PthreadId(self.next_thread);
            self.next_thread += 1;
            let result: Arc<Mutex<Option<u64>>> = Arc::new(Mutex::new(None));
            let result_for_thread = Arc::clone(&result);
            let handle = std::thread::Builder::new()
                .name(format!("guest-thread-{}", id.0))
                .spawn(move || {
                    let mut tls = match RealMapping::new_with_prot(
                        &[0u8; DEFAULT_TLS_SIZE],
                        PROT_READ | PROT_WRITE,
                    ) {
                        Ok(m) => m,
                        Err(_) => return 0,
                    };
                    tls.as_mut_slice()[0..8].copy_from_slice(&id.0.to_le_bytes());
                    let tls_addr = tls.as_ptr() as u64;
                    let stack = match RealMapping::new_stack(stack_size) {
                        Ok(s) => s,
                        Err(_) => return 0,
                    };
                    let top = stack.as_ptr() as u64 + stack.len() as u64;
                    let mut state = GuestState {
                        regs: [0; 31],
                        sp: top,
                        pc: start,
                        tpidrro_el0: tls_addr,
                        vregs: [0; 8],
                    };
                    state.set_x(0, arg);
                    let ret = enter_guest(&mut state).unwrap_or(0);
                    *result_for_thread.lock().unwrap() = Some(ret);
                    // Keep tls and stack alive until the guest returns.
                    drop(tls);
                    drop(stack);
                    ret
                })
                .map_err(|e| DarwinError::SystemCall {
                    call: "pthread_create",
                    errno: e.raw_os_error().unwrap_or(-1),
                })?;
            self.threads.insert(
                id,
                GuestThread {
                    handle: Some(handle),
                    result,
                },
            );
            Ok(id)
        }
    }

    /// Spawn a host thread running a Rust closure and returning its
    /// u64 result. This is the host-side shape of pthread_create:
    /// it exercises the thread bookkeeping on x86_64, where guest
    /// code cannot run.
    pub fn spawn_host_thread<F>(&mut self, f: F) -> Result<PthreadId, DarwinError>
    where
        F: FnOnce() -> u64 + Send + 'static,
    {
        let id = PthreadId(self.next_thread);
        self.next_thread += 1;
        let result: Arc<Mutex<Option<u64>>> = Arc::new(Mutex::new(None));
        let result_for_thread = Arc::clone(&result);
        let handle = std::thread::Builder::new()
            .name(format!("host-thread-{}", id.0))
            .spawn(move || {
                let ret = f();
                *result_for_thread.lock().unwrap() = Some(ret);
                ret
            })
            .map_err(|e| DarwinError::SystemCall {
                call: "pthread_create",
                errno: e.raw_os_error().unwrap_or(-1),
            })?;
        self.threads.insert(
            id,
            GuestThread {
                handle: Some(handle),
                result,
            },
        );
        Ok(id)
    }

    /// `pthread_join`: wait for a guest thread to finish and return
    /// its exit value, the guest x0. Joining an unknown or already
    /// joined thread is an invalid argument.
    pub fn pthread_join(&mut self, thread: PthreadId) -> Result<u64, DarwinError> {
        let mut record = self
            .threads
            .remove(&thread)
            .ok_or(DarwinError::InvalidArgument {
                call: "pthread_join unknown thread",
                value: thread.0,
            })?;
        let handle = record.handle.take().ok_or(DarwinError::InvalidArgument {
            call: "pthread_join already joined",
            value: thread.0,
        })?;
        let ret = handle.join().map_err(|_| DarwinError::SystemCall {
            call: "pthread_join",
            errno: -1,
        })?;
        // The thread also recorded its return value; prefer it
        // when present so join returns what the thread stored.
        let recorded = *record.result.lock().unwrap();
        Ok(recorded.unwrap_or(ret))
    }

    /// Queue details for a registered queue: label, kind, and
    /// worker count. None for an unknown queue id.
    pub fn dispatch_queue_info(
        &self,
        queue: &DispatchQueue,
    ) -> Option<(String, DispatchQueueKind, usize)> {
        self.queues.get(&queue.id).map(|q| {
            (
                q.label.clone(),
                q.kind.clone(),
                q.workers.len(),
            )
        })
    }

    /// Allocate a Mach port in the guest namespace. The port starts
    /// with an empty in-process message queue and a receive right
    /// in the rights registry.
    pub fn mach_port_allocate(&mut self) -> Result<MachPort, DarwinError> {
        let port = MachPort(self.next_port);
        self.next_port = self.next_port.checked_add(1).ok_or(DarwinError::InvalidArgument {
            call: "mach_port_allocate overflow",
            value: self.next_port as u64,
        })?;
        self.ports.insert(port, VecDeque::new());
        self.port_rights.register(port.0)?;
        Ok(port)
    }

    /// Deallocate a Mach port and drop its queued messages.
    pub fn mach_port_deallocate(&mut self, port: MachPort) -> Result<(), DarwinError> {
        // `MACH_PORT_NULL` / `MACH_PORT_DEAD` deallocate
        // is `KERN_SUCCESS`.
        if port.0 == mach_ports::MACH_PORT_NULL || port.0 == mach_ports::MACH_PORT_DEAD {
            return Ok(());
        }
        self.ports.remove(&port).map(|_| ()).ok_or(DarwinError::InvalidArgument {
            call: "mach_port_deallocate unknown port",
            value: port.0 as u64,
        })?;
        let _ = self.port_rights.deallocate(port.0);
        // Deallocating an eventlink end drops its rights: the
        // pair terminates and both names answer
        // KERN_TERMINATED from here on. A deallocated identity
        // token stops resolving.
        self.eventlinks.note_send_rights(port.0, i32::MIN);
        self.identity_tokens.deallocate_token(port.0);
        Ok(())
    }

    /// The rights registry for this layer's ports.
    pub fn port_rights(&self) -> &mach_ports::MachPortRegistry {
        &self.port_rights
    }

    /// `mach_port_mod_refs`: adjust a right's refcount. Dropping
    /// the last receive right destroys the port and its queue.
    pub fn mach_port_mod_refs(
        &mut self,
        port: MachPort,
        right: mach_ports::MachRight,
        delta: i32,
    ) -> Result<u32, DarwinError> {
        let new = self.port_rights.mod_refs(port.0, right, delta)?;
        if right == mach_ports::MachRight::Send {
            // Losing the last send right terminates an
            // eventlink pair behind this name.
            self.eventlinks.note_send_rights(port.0, delta);
        }
        if !self.port_rights.is_allocated(port.0) {
            self.ports.remove(&port);
        }
        Ok(new)
    }

    /// `mach_port_insert_right`: add a right the port does not
    /// already hold.
    pub fn mach_port_insert_right(
        &mut self,
        port: MachPort,
        right: mach_ports::MachRight,
    ) -> Result<(), DarwinError> {
        Ok(self.port_rights.insert_right(port.0, right)?)
    }

    /// `mach_port_extract_right`: take a right off a port.
    pub fn mach_port_extract_right(
        &mut self,
        port: MachPort,
        right: mach_ports::MachRight,
    ) -> Result<mach_ports::MachRight, DarwinError> {
        let right = self.port_rights.extract_right(port.0, right)?;
        if !self.port_rights.is_allocated(port.0) {
            self.ports.remove(&port);
        }
        Ok(right)
    }

    /// `mach_port_destroy`: destroy a port and drop its queue.
    pub fn mach_port_destroy(&mut self, port: MachPort) -> Result<(), DarwinError> {
        self.port_rights.destroy(port.0)?;
        self.ports.remove(&port);
        self.eventlinks.note_send_rights(port.0, i32::MIN);
        self.identity_tokens.deallocate_token(port.0);
        Ok(())
    }

    /// `mach_eventlink_create`: allocate the pair's two port
    /// names and register the shared counter at
    /// `initial_count`. The MIG routine is over `mach_msg`;
    /// this is the registry operation behind it, like
    /// `mach_port_destroy`.
    pub fn mach_eventlink_create(
        &mut self,
        options: u32,
        initial_count: u64,
    ) -> Result<[MachPort; 2], DarwinError> {
        let first = self.mach_port_allocate()?;
        let second = self.mach_port_allocate()?;
        self.eventlinks
            .create([first.0, second.0], options, initial_count)?;
        Ok([first, second])
    }

    /// `mach_eventlink_destroy`: destroy one end. The pair
    /// terminates; both names stay valid and answer
    /// `KERN_TERMINATED`.
    pub fn mach_eventlink_destroy(&mut self, name: MachPort) -> Result<(), DarwinError> {
        Ok(self.eventlinks.destroy(name.0)?)
    }

    /// `mach_eventlink_associate`: bind `port` to this end.
    pub fn mach_eventlink_associate(
        &mut self,
        name: MachPort,
        port: MachPort,
    ) -> Result<(), DarwinError> {
        Ok(self.eventlinks.associate(name.0, port.0)?)
    }

    /// `mach_eventlink_disassociate`: unbind this end's port.
    pub fn mach_eventlink_disassociate(&mut self, name: MachPort) -> Result<(), DarwinError> {
        Ok(self.eventlinks.disassociate(name.0)?)
    }

    /// `mach_eventlink_signal` (syscall 496): encoded trap
    /// return, previous count in the low 56 bits.
    pub fn mach_eventlink_signal(&self, name: MachPort, count: u64) -> u64 {
        self.eventlinks.trap_signal(name.0, count)
    }

    /// `mach_eventlink_wait_until` (syscall 497): blocks
    /// until the counter reaches `target`; encoded return.
    pub fn mach_eventlink_wait_until(&self, name: MachPort, target: u64) -> u64 {
        self.eventlinks.trap_wait_until(name.0, target)
    }

    /// `mach_eventlink_signal_wait_until` (syscall 498):
    /// adds, blocks until the counter reaches `wait_count`,
    /// and returns the previous count encoded.
    pub fn mach_eventlink_signal_wait_until(
        &self,
        name: MachPort,
        signal_count: u64,
        wait_count: u64,
    ) -> u64 {
        self.eventlinks
            .trap_signal_wait_until(name.0, signal_count, wait_count)
    }

    /// The eventlink registry, for hosts and tests.
    pub fn eventlinks(&self) -> &eventlink::EventlinkRegistry {
        &self.eventlinks
    }

    /// `task_create_identity_token`: a fresh port name
    /// identifying this task, without task rights.
    pub fn task_create_identity_token(&mut self) -> Result<MachPort, DarwinError> {
        let token = self.mach_port_allocate()?;
        self.identity_tokens.create_token(token.0, TASK_PORT)?;
        Ok(token)
    }

    /// `task_identity_token_get_task_port`: the task port a
    /// token identifies. A name that is not a live token is
    /// refused with `KERN_INVALID_TASK`.
    pub fn task_identity_token_get_task_port(
        &self,
        token: MachPort,
    ) -> Result<MachPort, DarwinError> {
        Ok(MachPort(self.identity_tokens.get_task_port(token.0)?))
    }

    /// Create a port set. The number comes from the layer's own
    /// counter so the registry and the layer never drift apart.
    pub fn make_port_set(&mut self) -> Result<MachPort, DarwinError> {
        let set = MachPort(self.next_port);
        self.next_port = self.next_port.checked_add(1).ok_or(DarwinError::InvalidArgument {
            call: "make_port_set overflow",
            value: self.next_port as u64,
        })?;
        self.port_rights.make_set_named(set.0)?;
        Ok(set)
    }

    /// `mach_port_move_member`: move a port into a set, or out
    /// of its set when `set` is 0.
    pub fn mach_port_move_member(
        &mut self,
        port: MachPort,
        set: MachPort,
    ) -> Result<(), DarwinError> {
        Ok(self.port_rights.move_member(port.0, set.0)?)
    }

    /// `mach_port_insert_member`: add a port to a set.
    pub fn mach_port_insert_member(
        &mut self,
        port: MachPort,
        set: MachPort,
    ) -> Result<(), DarwinError> {
        Ok(self.port_rights.insert_member(port.0, set.0)?)
    }

    /// `mach_port_extract_member`: remove a port from a set.
    pub fn mach_port_extract_member(
        &mut self,
        port: MachPort,
        set: MachPort,
    ) -> Result<(), DarwinError> {
        Ok(self.port_rights.extract_member(port.0, set.0)?)
    }

    /// `mach_port_construct`: create a port with a context value.
    pub fn mach_port_construct(&mut self, context: u64) -> Result<MachPort, DarwinError> {
        let port = self.port_rights.construct(context);
        // The registry hands out the number; keep the layer's
        // counter ahead of it so the next allocate cannot reuse it.
        if port + 1 > self.next_port {
            self.next_port = port + 1;
        }
        self.ports.insert(MachPort(port), VecDeque::new());
        Ok(MachPort(port))
    }

    /// `mach_port_destruct`: destroy a port set.
    pub fn mach_port_destruct(&mut self, set: MachPort) -> Result<(), DarwinError> {
        Ok(self.port_rights.destruct(set.0)?)
    }

    /// `mach_port_get_attributes`: read a port's attributes.
    pub fn mach_port_get_attributes(
        &self,
        port: MachPort,
    ) -> Result<mach_ports::MachPortAttributes, DarwinError> {
        Ok(self.port_rights.get_attributes(port.0)?)
    }

    /// `mach_port_set_attributes`: replace a port's attributes.
    pub fn mach_port_set_attributes(
        &mut self,
        port: MachPort,
        attributes: mach_ports::MachPortAttributes,
    ) -> Result<(), DarwinError> {
        Ok(self.port_rights.set_attributes(port.0, attributes)?)
    }

    /// `mach_port_request_notification`: ask for `msgid` to be
    /// delivered to `sync` when `port` dies.
    pub fn mach_port_request_notification(
        &mut self,
        port: MachPort,
        msgid: i32,
        sync: MachPort,
        notify_type: u32,
    ) -> Result<(), DarwinError> {
        Ok(self
            .port_rights
            .request_notification(port.0, msgid, sync.0, notify_type)?)
    }

    /// `mach_port_request_notification` with `sync` and
    /// `*previous`: returns the replaced or cancelled
    /// request's notify port.
    pub fn mach_port_request_notification_sync(
        &mut self,
        port: MachPort,
        kind: u32,
        sync: u32,
        notify: MachPort,
    ) -> Result<MachPort, DarwinError> {
        Ok(MachPort(
            self.port_rights
                .request_notification_sync(port.0, kind, sync, notify.0)?,
        ))
    }

    /// `mach_port_type`: rights a name holds.
    /// `MACH_PORT_DEAD` is a dead name, not an error.
    pub fn mach_port_type(&self, port: MachPort) -> Result<u32, DarwinError> {
        Ok(self.port_rights.port_type(port.0)?)
    }

    /// `mach_port_get_refs`: urefs for one right.
    pub fn mach_port_get_refs(
        &self,
        port: MachPort,
        right: mach_ports::MachRight,
    ) -> Result<u32, DarwinError> {
        Ok(self.port_rights.get_refs(port.0, right)?)
    }

    /// `semaphore_create`: a negative value or an
    /// unknown policy is `KERN_INVALID_ARGUMENT`.
    /// Returns the new semaphore's name.
    pub fn semaphore_create(
        &mut self,
        value: i32,
        policy: i32,
    ) -> Result<MachPort, DarwinError> {
        Ok(MachPort(self.semaphores.create(value, policy)?))
    }

    /// `semaphore_signal`. A name holding no semaphore
    /// is classified by what it holds (see
    /// `sync::SemaphoreTable`).
    pub fn semaphore_signal(&self, sem: MachPort) -> Result<(), DarwinError> {
        Ok(self.semaphores.signal(sem.0, &self.port_rights)?)
    }

    /// `semaphore_signal_all`.
    pub fn semaphore_signal_all(&self, sem: MachPort) -> Result<(), DarwinError> {
        Ok(self.semaphores.signal_all(sem.0, &self.port_rights)?)
    }

    /// `semaphore_wait`: blocks until the count is
    /// positive. Classification matches signal.
    pub fn semaphore_wait(&self, sem: MachPort) -> Result<(), DarwinError> {
        Ok(self.semaphores.wait(sem.0, &self.port_rights)?)
    }

    /// `semaphore_timedwait`.
    pub fn semaphore_timedwait(
        &self,
        sem: MachPort,
        timeout: std::time::Duration,
    ) -> Result<(), DarwinError> {
        Ok(self
            .semaphores
            .timedwait(sem.0, timeout, &self.port_rights)?)
    }

    /// `semaphore_wait_signal`: signal `signal_sem`,
    /// then wait on `wait_sem`.
    pub fn semaphore_wait_signal(
        &self,
        wait_sem: MachPort,
        signal_sem: MachPort,
    ) -> Result<(), DarwinError> {
        Ok(self.semaphores.wait_signal(
            wait_sem.0,
            signal_sem.0,
            &self.port_rights,
        )?)
    }

    /// `semaphore_destroy`.
    pub fn semaphore_destroy(&mut self, sem: MachPort) -> Result<(), DarwinError> {
        Ok(self.semaphores.destroy(sem.0, &self.port_rights)?)
    }

    /// Number of messages queued on a port, or None if unknown.
    pub fn mach_port_queued(&self, port: MachPort) -> Option<usize> {
        self.ports.get(&port).map(|q| q.len())
    }

    /// Messages queued on a port, or across every member when
    /// `port` names a port set. None when the name is neither
    /// a queued port nor a set.
    pub fn mach_port_set_queued(&self, port: MachPort) -> Option<usize> {
        if let Some(members) = self.port_rights.set_members(port.0) {
            return Some(
                members
                    .iter()
                    .map(|m| self.ports.get(&MachPort(*m)).map(|q| q.len()).unwrap_or(0))
                    .sum(),
            );
        }
        self.mach_port_queued(port)
    }

    /// Send a Mach message with an empty body to `header.remote_port`.
    pub fn mach_msg_send(&mut self, header: &MachMsgHeader) -> Result<(), DarwinError> {
        self.mach_msg_send_data(header, &[])
    }

    /// Send a Mach message with inline body bytes to
    /// `header.remote_port`. In-process only: the message is queued
    /// on the destination port, there is no kernel IPC.
    /// The destination name must hold a send right:
    /// `MACH_PORT_NULL` and dead names answer
    /// `MACH_SEND_INVALID_DEST`, a name without a send
    /// right answers `MACH_SEND_INVALID_RIGHT`
    /// (`0x1000000a`, round 19 oracle). A send-once
    /// right is consumed by the send.
    pub fn mach_msg_send_data(
        &mut self,
        header: &MachMsgHeader,
        body: &[u8],
    ) -> Result<(), DarwinError> {
        let dest = header.remote_port.0;
        if dest == mach_ports::MACH_PORT_NULL || self.port_rights.is_dead_name(dest) {
            return Err(DarwinError::MachMsg(MACH_SEND_INVALID_DEST));
        }
        let rights = self.port_rights.rights(dest);
        let (has_send, has_send_once) = match &rights {
            Some(r) => (
                r.contains_key(&mach_ports::MachRight::Send),
                r.contains_key(&mach_ports::MachRight::SendOnce),
            ),
            None => (false, false),
        };
        if !has_send && !has_send_once {
            return Err(DarwinError::MachMsg(MACH_SEND_INVALID_RIGHT));
        }
        let queue = self
            .ports
            .get_mut(&header.remote_port)
            .ok_or(DarwinError::MachMsg(MACH_SEND_INVALID_DEST))?;
        queue.push_back(MachMessage {
            header: *header,
            body: body.to_vec(),
        });
        if !has_send && has_send_once {
            // The send consumes the send-once right.
            let _ = self
                .port_rights
                .mod_refs(dest, mach_ports::MachRight::SendOnce, -1);
        }
        Ok(())
    }

    /// Receive the next Mach message on `header.local_port`. The
    /// header is filled with the received header and the body is
    /// returned. Non-blocking: an empty queue is an invalid
    /// argument, the caller polls or waits on its own queue.
    ///
    /// When `local_port` names a port set, the receive serves
    /// the first member (in the set's current service order)
    /// with a queued message, fills `local_port` with that
    /// member, and rotates the served member to the back of
    /// the set: port sets are fair round-robin under load, so
    /// a busy port cannot starve its set-mates. The kernel's
    /// machport kevent filter receives by this same routine,
    /// which is why a kevent-driven receive rotates too.
    /// Oracle: docs/reference/ipswrun.md, round 10 update.
    pub fn mach_msg_receive(
        &mut self,
        header: &mut MachMsgHeader,
    ) -> Result<Vec<u8>, DarwinError> {
        if self.port_rights.is_set(header.local_port.0) {
            return self.mach_msg_receive_from_set(header);
        }
        let queue = self
            .ports
            .get_mut(&header.local_port)
            .ok_or(DarwinError::InvalidArgument {
                call: "mach_msg_receive unknown port",
                value: header.local_port.0 as u64,
            })?;
        let msg = queue.pop_front().ok_or(DarwinError::InvalidArgument {
            call: "mach_msg_receive empty queue",
            value: header.local_port.0 as u64,
        })?;
        *header = msg.header;
        Ok(msg.body)
    }

    /// Set receive: serve the first member with a queued
    /// message, rotate it to the back, and report it in
    /// `local_port`. An all-empty set is the same empty-queue
    /// refusal as a single port, valued with the set's name.
    fn mach_msg_receive_from_set(
        &mut self,
        header: &mut MachMsgHeader,
    ) -> Result<Vec<u8>, DarwinError> {
        let set = header.local_port;
        let members = self.port_rights.set_members(set.0).unwrap_or_default();
        for member in members {
            let port = MachPort(member);
            let msg = match self.ports.get_mut(&port) {
                Some(queue) => queue.pop_front(),
                None => None,
            };
            if let Some(msg) = msg {
                // The member came from the set's own member
                // list, so rotation cannot fail.
                let _ = self.port_rights.rotate_to_back(set.0, member);
                *header = msg.header;
                header.local_port = port;
                return Ok(msg.body);
            }
        }
        Err(DarwinError::InvalidArgument {
            call: "mach_msg_receive empty queue",
            value: set.0 as u64,
        })
    }

    fn queue_sender(&self, queue: &DispatchQueue) -> Result<Sender<DispatchJob>, DarwinError> {
        self.queues
            .get(&queue.id)
            .map(|q| q.sender.clone())
            .ok_or(DarwinError::InvalidArgument {
                call: "dispatch queue unknown",
                value: queue.id,
            })
    }

    /// `dispatch_queue_create`: create a serial libdispatch queue
    /// backed by one host worker thread.
    pub fn dispatch_queue_create(&mut self, label: &str) -> Result<DispatchQueue, DarwinError> {
        self.dispatch_queue_create_with_kind(label, DispatchQueueKind::Serial)
    }

    /// Create a dispatch queue of the given kind: serial has one
    /// worker, concurrent has two.
    pub fn dispatch_queue_create_with_kind(
        &mut self,
        label: &str,
        kind: DispatchQueueKind,
    ) -> Result<DispatchQueue, DarwinError> {
        let id = self.next_queue;
        self.next_queue += 1;
        let (state, _rx) = QueueState::spawn(label, kind.clone());
        self.queues.insert(id, state);
        Ok(DispatchQueue {
            id,
            label: label.to_string(),
            kind,
        })
    }

    /// `dispatch_async`: enqueue a guest block on a queue. The
    /// block is a guest address, run with x0 = `arg` by
    /// `dispatch_async_arg` with arg 0. ARM64 only.
    pub fn dispatch_async(
        &mut self,
        queue: &DispatchQueue,
        block: u64,
    ) -> Result<(), DarwinError> {
        self.dispatch_async_arg(queue, block, 0)
    }

    /// Enqueue a guest block with its x0 argument. The block runs
    /// on a worker thread with its own guest stack.
    pub fn dispatch_async_arg(
        &mut self,
        queue: &DispatchQueue,
        block: u64,
        arg: u64,
    ) -> Result<(), DarwinError> {
        if block == 0 {
            return Err(DarwinError::InvalidArgument {
                call: "dispatch_async null block",
                value: 0,
            });
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            let _ = (queue, block, arg);
            return Err(unimplemented("guest execution needs an ARM64 host"));
        }
        #[cfg(target_arch = "aarch64")]
        {
            let sender = self.queue_sender(queue)?;
            let done = JobDone::new();
            sender
                .send(DispatchJob::Guest {
                    code: block,
                    arg,
                    done,
                })
                .map_err(|_| DarwinError::InvalidArgument {
                    call: "dispatch_async queue closed",
                    value: queue.id,
                })?;
            Ok(())
        }
    }

    /// Enqueue a host closure on a queue. Works on every host; this
    /// is how host-side tests drive the queues.
    pub fn dispatch_async_host<F>(
        &mut self,
        queue: &DispatchQueue,
        job: F,
    ) -> Result<(), DarwinError>
    where
        F: FnOnce() + Send + 'static,
    {
        let sender = self.queue_sender(queue)?;
        let done = JobDone::new();
        sender
            .send(DispatchJob::Host {
                job: Box::new(job),
                done,
            })
            .map_err(|_| DarwinError::InvalidArgument {
                call: "dispatch_async queue closed",
                value: queue.id,
            })?;
        Ok(())
    }

    /// `dispatch_sync`: enqueue a guest block and wait for its
    /// return value, the guest x0. ARM64 only.
    pub fn dispatch_sync(
        &mut self,
        queue: &DispatchQueue,
        block: u64,
        arg: u64,
    ) -> Result<u64, DarwinError> {
        if block == 0 {
            return Err(DarwinError::InvalidArgument {
                call: "dispatch_sync null block",
                value: 0,
            });
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            let _ = (queue, block, arg);
            return Err(unimplemented("guest execution needs an ARM64 host"));
        }
        #[cfg(target_arch = "aarch64")]
        {
            let sender = self.queue_sender(queue)?;
            let done = JobDone::new();
            let waiter = Arc::clone(&done);
            sender
                .send(DispatchJob::Guest {
                    code: block,
                    arg,
                    done,
                })
                .map_err(|_| DarwinError::InvalidArgument {
                    call: "dispatch_sync queue closed",
                    value: queue.id,
                })?;
            Ok(waiter.wait())
        }
    }

    /// Enqueue a host closure and wait for it to run. On a serial
    /// queue this also waits for every job queued before it.
    pub fn dispatch_sync_host<F>(
        &mut self,
        queue: &DispatchQueue,
        job: F,
    ) -> Result<(), DarwinError>
    where
        F: FnOnce() + Send + 'static,
    {
        let sender = self.queue_sender(queue)?;
        let done = JobDone::new();
        let waiter = Arc::clone(&done);
        sender
            .send(DispatchJob::Host {
                job: Box::new(job),
                done,
            })
            .map_err(|_| DarwinError::InvalidArgument {
                call: "dispatch_sync queue closed",
                value: queue.id,
            })?;
        waiter.wait();
        Ok(())
    }

    /// `dispatch_after`: run a guest block on a queue after
    /// `delay_ms` milliseconds. ARM64 only for the guest block.
    pub fn dispatch_after(
        &mut self,
        queue: &DispatchQueue,
        delay_ms: u64,
        block: u64,
        arg: u64,
    ) -> Result<(), DarwinError> {
        #[cfg(not(target_arch = "aarch64"))]
        {
            let _ = (queue, delay_ms, block, arg);
            return Err(unimplemented("guest execution needs an ARM64 host"));
        }
        #[cfg(target_arch = "aarch64")]
        {
            let sender = self.queue_sender(queue)?;
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                let done = JobDone::new();
                let _ = sender.send(DispatchJob::Guest {
                    code: block,
                    arg,
                    done,
                });
            });
            Ok(())
        }
    }

    /// Run a host closure on a queue after `delay_ms` milliseconds.
    pub fn dispatch_after_host<F>(
        &mut self,
        queue: &DispatchQueue,
        delay_ms: u64,
        job: F,
    ) -> Result<(), DarwinError>
    where
        F: FnOnce() + Send + 'static,
    {
        let sender = self.queue_sender(queue)?;
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
            let done = JobDone::new();
            let _ = sender.send(DispatchJob::Host {
                job: Box::new(job),
                done,
            });
        });
        Ok(())
    }

    /// `dispatch_once`: run `block` the first time a token is seen,
    /// and never again. The block runs on the calling thread and
    /// returns true when it ran, false when the token was already
    /// used. Unknown tokens are not an error.
    pub fn dispatch_once<F>(&mut self, token: u64, block: F) -> bool
    where
        F: FnOnce(),
    {
        if !self.once_tokens.insert(token) {
            return false;
        }
        block();
        true
    }

    // ------------------------------------------------------------ XPC

    /// Register an XPC service handler. The registry is shared
    /// with every connection this layer opens.
    pub fn xpc_register_service(
        &mut self,
        service: impl Into<String>,
        handler: xpc::XpcHandler,
    ) -> Result<(), DarwinError> {
        self.xpc_registry.borrow_mut().register(service, handler)
    }

    /// Open an XPC connection to a registered service.
    pub fn xpc_connect(&self, service: impl Into<String>) -> xpc::XpcConnection {
        xpc::XpcConnection::new(service, std::rc::Rc::clone(&self.xpc_registry))
    }

    // ------------------------------------------------------------ launchd

    pub fn launchd_register(
        &mut self,
        service: launchd::LaunchdService,
    ) -> Result<(), DarwinError> {
        self.launchd.register(service)
    }

    pub fn launchd_lookup(
        &mut self,
        name: &str,
    ) -> Result<&launchd::LaunchdService, DarwinError> {
        self.launchd.lookup(name)
    }

    pub fn launchd_remove(&mut self, name: &str) -> Result<launchd::LaunchdService, DarwinError> {
        self.launchd.remove(name)
    }

    pub fn launchd_service_names(&self) -> Vec<&str> {
        self.launchd.service_names()
    }

    /// Register an extension job and its endpoints with
    /// launchd.
    pub fn launchd_register_extension(
        &mut self,
        job: launchd::ExtensionJob,
    ) -> Result<(), DarwinError> {
        self.launchd.register_extension(job)
    }

    /// Remove an extension job, deallocating its minted
    /// endpoint ports.
    pub fn launchd_remove_extension(
        &mut self,
        label: &str,
    ) -> Result<launchd::ExtensionJob, DarwinError> {
        self.launchd.remove_extension(label, &mut self.port_rights)
    }

    /// Mark one of an extension's services active or
    /// inactive.
    pub fn launchd_set_service_active(
        &mut self,
        label: &str,
        service: &str,
        active: bool,
    ) -> Result<(), DarwinError> {
        self.launchd.set_service_active(label, service, active)
    }

    /// A job's attributes by pid (launchd routine 712
    /// shape): endpoint send rights are included only when
    /// the asker is the job's manager, minted in the
    /// layer's Mach port registry.
    pub fn launchd_job_attributes_by_pid(
        &mut self,
        pid: i32,
        asker: &launchd::JobAsker,
    ) -> Result<launchd::JobAttributes, DarwinError> {
        self.launchd
            .job_attributes_by_pid(pid, asker, &mut self.port_rights)
    }

    /// A job's attributes by handle (launchd routine 1009
    /// shape): never carries endpoint ports.
    pub fn launchd_job_attributes_by_handle(
        &self,
        handle: u64,
    ) -> Result<launchd::JobAttributes, DarwinError> {
        self.launchd.job_attributes_by_handle(handle)
    }

    // ------------------------------------------------------------ dispatch sources

    /// Create a timer source firing every `interval_ms` on the
    /// caller-controlled clock. Returns the source id.
    pub fn dispatch_source_timer_create(&mut self, interval_ms: u64) -> u64 {
        let id = self.next_source;
        self.next_source += 1;
        let now_ms = self.clock_secs * 1000 + u64::from(self.clock_nsecs) / 1_000_000;
        self.timers
            .insert(id, sources::DispatchSourceTimer::new(interval_ms, now_ms));
        id
    }

    /// Advance the clock to `now_ms` and return the fire times of
    /// the named timer source.
    pub fn dispatch_source_timer_advance(
        &mut self,
        id: u64,
        now_ms: u64,
    ) -> Result<Vec<u64>, DarwinError> {
        let timer = self.timers.get_mut(&id).ok_or(DarwinError::InvalidArgument {
            call: "dispatch_source timer",
            value: id,
        })?;
        Ok(timer.advance(now_ms))
    }

    pub fn dispatch_source_timer_cancel(&mut self, id: u64) -> Result<(), DarwinError> {
        let timer = self.timers.get_mut(&id).ok_or(DarwinError::InvalidArgument {
            call: "dispatch_source timer",
            value: id,
        })?;
        timer.cancel();
        Ok(())
    }

    /// Create an fd source watching `fd` for readability.
    pub fn dispatch_source_fd_create(&mut self, fd: i32) -> u64 {
        let id = self.next_source;
        self.next_source += 1;
        self.fd_sources
            .insert(id, sources::DispatchSourceFd::new(fd));
        id
    }

    /// Poll the named fd source once. Returns true when the fd is
    /// readable.
    pub fn dispatch_source_fd_poll(
        &mut self,
        id: u64,
        timeout_ms: i32,
    ) -> Result<bool, DarwinError> {
        let source = self
            .fd_sources
            .get_mut(&id)
            .ok_or(DarwinError::InvalidArgument {
                call: "dispatch_source fd",
                value: id,
            })?;
        source.poll_once(timeout_ms)
    }

    pub fn dispatch_source_fd_cancel(&mut self, id: u64) -> Result<(), DarwinError> {
        let source = self
            .fd_sources
            .get_mut(&id)
            .ok_or(DarwinError::InvalidArgument {
                call: "dispatch_source fd",
                value: id,
            })?;
        source.cancel();
        Ok(())
    }

    // ------------------------------------------------------------ encrypted binaries

    /// Refuse an encrypted Mach-O image before any of its code is
    /// mapped or run.
    pub fn check_image_not_encrypted(
        image: &macho_parser::MachOImage,
    ) -> Result<(), DarwinError> {
        encryption::check_not_encrypted(image)
    }
}

impl Default for DarwinLayer {
    fn default() -> Self {
        Self::new()
    }
}

pub trait DarwinCompat {
    fn syscall(&mut self, number: u32, args: &[u64]) -> Result<u64, DarwinError>;
}

impl DarwinLayer {
    /// `poll` through guest memory: read the `struct pollfd`
    /// array (8 bytes each: fd, events, revents), compute
    /// revents, write the array back. Returns the ready count.
    fn poll_guest(&mut self, fds_ptr: u64, nfds: usize) -> Result<u64, DarwinError> {
        let bytes = self.read_guest_bytes(fds_ptr, nfds * 8)?;
        let mut requested: Vec<(i32, i16)> = Vec::with_capacity(nfds);
        for i in 0..nfds {
            let off = i * 8;
            requested.push((
                i32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()),
                i16::from_le_bytes(bytes[off + 4..off + 6].try_into().unwrap()),
            ));
        }
        let ready = self.poll_fds(&requested);
        let mut out = Vec::with_capacity(nfds * 8);
        for (i, (fd, revents)) in ready.iter().enumerate() {
            out.extend_from_slice(&fd.to_le_bytes());
            out.extend_from_slice(&requested[i].1.to_le_bytes());
            out.extend_from_slice(&revents.to_le_bytes());
        }
        self.write_guest_bytes(fds_ptr, &out)?;
        Ok(ready.iter().filter(|(_, r)| *r != 0).count() as u64)
    }

    /// `select`/`pselect` through guest memory: each fd_set is
    /// 128 bytes (1024 bits, LSB first). Reads the sets, writes
    /// back only the ready bits. Returns the ready count.
    fn select_guest(
        &mut self,
        nd: usize,
        in_ptr: u64,
        out_ptr: u64,
        ex_ptr: u64,
    ) -> Result<u64, DarwinError> {
        let nd = nd.min(1024);
        let read_set = |layer: &Self, ptr: u64| -> Result<Vec<i32>, DarwinError> {
            if ptr == 0 {
                return Ok(Vec::new());
            }
            let bytes = layer.read_guest_bytes(ptr, 128)?;
            Ok((0..nd)
                .filter(|fd| bytes[fd / 8] & (1u8 << (fd % 8)) != 0)
                .map(|fd| fd as i32)
                .collect())
        };
        let read = read_set(self, in_ptr)?;
        let write = read_set(self, out_ptr)?;
        let except = read_set(self, ex_ptr)?;
        let (ready_read, ready_write, ready_except) = self.select_fds(&read, &write, &except);
        let write_set = |layer: &mut Self, ptr: u64, fds: &[i32]| -> Result<(), DarwinError> {
            if ptr == 0 {
                return Ok(());
            }
            let mut bytes = [0u8; 128];
            for fd in fds {
                let fd = *fd as usize;
                if fd < 1024 {
                    bytes[fd / 8] |= 1u8 << (fd % 8);
                }
            }
            layer.write_guest_bytes(ptr, &bytes)
        };
        write_set(self, in_ptr, &ready_read)?;
        write_set(self, out_ptr, &ready_write)?;
        write_set(self, ex_ptr, &ready_except)?;
        Ok((ready_read.len() + ready_write.len() + ready_except.len()) as u64)
    }

    /// `kevent`/`kevent64` through guest memory. Records are 32
    /// bytes for `kevent` and 64 for `kevent64` (the extra 16
    /// bytes are the `ext` field, ignored here). Returns the
    /// number of events written to the eventlist.
    fn kevent_guest(
        &mut self,
        kq: u32,
        changelist_ptr: u64,
        nchanges: usize,
        eventlist_ptr: u64,
        nevents: usize,
        record_size: usize,
    ) -> Result<u64, DarwinError> {
        let mut changes = Vec::with_capacity(nchanges);
        if changelist_ptr != 0 && nchanges > 0 {
            let bytes = self.read_guest_bytes(changelist_ptr, nchanges * record_size)?;
            for i in 0..nchanges {
                let off = i * record_size;
                let ev = events::Kevent::from_bytes(&bytes[off..off + 32]).ok_or(
                    DarwinError::InvalidArgument {
                        call: "kevent short record",
                        value: changelist_ptr,
                    },
                )?;
                changes.push(ev);
            }
        }
        let ready = self.kevent(kq, &changes)?;
        let take = ready.len().min(nevents);
        if eventlist_ptr != 0 && take > 0 {
            let mut out = Vec::with_capacity(take * record_size);
            for ev in &ready[..take] {
                out.extend_from_slice(&ev.to_bytes());
                if record_size == 64 {
                    out.extend_from_slice(&[0u8; 32]);
                }
            }
            self.write_guest_bytes(eventlist_ptr, &out)?;
        }
        Ok(take as u64)
    }
}

impl DarwinCompat for DarwinLayer {
    fn syscall(&mut self, number: u32, args: &[u64]) -> Result<u64, DarwinError> {
        match number {
            SYS_MMAP => {
                if args.len() < 6 {
                    return Err(DarwinError::InvalidArgument {
                        call: "mmap",
                        value: args.len() as u64,
                    });
                }
                self.mmap(
                    args[0],
                    args[1] as usize,
                    args[2] as u32,
                    args[3] as u32,
                    GuestFd(args[4] as i32),
                    args[5] as i64,
                )
            }
            SYS_MUNMAP => {
                if args.len() < 2 {
                    return Err(DarwinError::InvalidArgument {
                        call: "munmap",
                        value: args.len() as u64,
                    });
                }
                self.munmap(args[0], args[1] as usize)?;
                Ok(0)
            }
            SYS_MPROTECT => {
                if args.len() < 3 {
                    return Err(DarwinError::InvalidArgument {
                        call: "mprotect",
                        value: args.len() as u64,
                    });
                }
                self.mprotect(args[0], args[1] as usize, args[2] as u32)?;
                Ok(0)
            }
            SYS_GETPID => Ok(GUEST_PID as u64),
            SYS_WRITE => {
                if args.len() < 3 {
                    return Err(DarwinError::InvalidArgument {
                        call: "write",
                        value: args.len() as u64,
                    });
                }
                let fd = args[0] as i32;
                let bytes =
                    self.read_guest_bytes(args[1], args[2] as usize)?;
                if fd == 1 {
                    self.stdout_capture.extend_from_slice(&bytes);
                    Ok(args[2])
                } else if fd == 2 {
                    self.stderr_capture.extend_from_slice(&bytes);
                    Ok(args[2])
                } else {
                    let n = self.fds.write(fd, &bytes)?;
                    Ok(n as u64)
                }
            }
            SYS_OPEN => {
                if args.len() < 3 {
                    return Err(DarwinError::InvalidArgument {
                        call: "open",
                        value: args.len() as u64,
                    });
                }
                let fd = self.open(args[0], args[1] as i32, args[2] as i32)?;
                Ok(fd as u64)
            }
            SYS_OPENAT => {
                if args.len() < 4 {
                    return Err(DarwinError::InvalidArgument {
                        call: "openat",
                        value: args.len() as u64,
                    });
                }
                let fd = self.open_at(
                    args[0] as i32,
                    args[1],
                    args[2] as i32,
                    args[3] as i32,
                )?;
                Ok(fd as u64)
            }
            SYS_READV => {
                if args.len() < 3 {
                    return Err(DarwinError::InvalidArgument {
                        call: "readv",
                        value: args.len() as u64,
                    });
                }
                self.readv(args[0] as i32, args[1], args[2] as usize)
            }
            SYS_WRITEV => {
                if args.len() < 3 {
                    return Err(DarwinError::InvalidArgument {
                        call: "writev",
                        value: args.len() as u64,
                    });
                }
                self.writev(args[0] as i32, args[1], args[2] as usize)
            }
            SYS_FSTATAT => {
                if args.len() < 4 {
                    return Err(DarwinError::InvalidArgument {
                        call: "fstatat",
                        value: args.len() as u64,
                    });
                }
                self.fstatat(args[0] as i32, args[1], args[2], args[3] as i32)?;
                Ok(0)
            }
            SYS_SETATTRLIST => {
                if args.len() < 5 {
                    return Err(DarwinError::InvalidArgument {
                        call: "setattrlist",
                        value: args.len() as u64,
                    });
                }
                self.setattrlist(
                    args[0],
                    args[1],
                    args[2],
                    args[3] as usize,
                    args[4] as u32,
                )?;
                Ok(0)
            }
            SYS_FSETATTRLIST => {
                if args.len() < 5 {
                    return Err(DarwinError::InvalidArgument {
                        call: "fsetattrlist",
                        value: args.len() as u64,
                    });
                }
                self.fsetattrlist(
                    args[0] as i32,
                    args[1],
                    args[2],
                    args[3] as usize,
                    args[4] as u32,
                )?;
                Ok(0)
            }
            SYS_SETATTRLISTAT => {
                if args.len() < 6 {
                    return Err(DarwinError::InvalidArgument {
                        call: "setattrlistat",
                        value: args.len() as u64,
                    });
                }
                self.setattrlistat(
                    args[0] as i32,
                    args[1],
                    args[2],
                    args[3],
                    args[4] as usize,
                    args[5] as u32,
                )?;
                Ok(0)
            }
            SYS_GETDIRENTRIES64 => {
                if args.len() < 4 {
                    return Err(DarwinError::InvalidArgument {
                        call: "getdirentries64",
                        value: args.len() as u64,
                    });
                }
                self.getdirentries64(
                    args[0] as i32,
                    args[1],
                    args[2] as usize,
                    args[3],
                )
            }
            SYS_READ => {
                if args.len() < 3 {
                    return Err(DarwinError::InvalidArgument {
                        call: "read",
                        value: args.len() as u64,
                    });
                }
                self.read(args[0] as i32, args[1], args[2] as usize)
            }
            SYS_CLOSE => {
                if args.is_empty() {
                    return Err(DarwinError::InvalidArgument {
                        call: "close",
                        value: 0,
                    });
                }
                self.close(args[0] as i32)?;
                Ok(0)
            }
            SYS_LSEEK => {
                if args.len() < 3 {
                    return Err(DarwinError::InvalidArgument {
                        call: "lseek",
                        value: args.len() as u64,
                    });
                }
                self.lseek(args[0] as i32, args[1] as i64, args[2] as i32)
            }
            SYS_STAT => {
                if args.len() < 2 {
                    return Err(DarwinError::InvalidArgument {
                        call: "stat",
                        value: args.len() as u64,
                    });
                }
                self.stat(args[0], args[1])?;
                Ok(0)
            }
            SYS_FSTAT => {
                if args.len() < 2 {
                    return Err(DarwinError::InvalidArgument {
                        call: "fstat",
                        value: args.len() as u64,
                    });
                }
                self.fstat(args[0] as i32, args[1])?;
                Ok(0)
            }
            SYS_TRUNCATE => {
                if args.len() < 2 {
                    return Err(DarwinError::InvalidArgument {
                        call: "truncate",
                        value: args.len() as u64,
                    });
                }
                self.truncate(args[0], args[1])?;
                Ok(0)
            }
            SYS_FTRUNCATE => {
                if args.len() < 2 {
                    return Err(DarwinError::InvalidArgument {
                        call: "ftruncate",
                        value: args.len() as u64,
                    });
                }
                self.ftruncate(args[0] as i32, args[1])?;
                Ok(0)
            }
            SYS_FSYNC => {
                if args.is_empty() {
                    return Err(DarwinError::InvalidArgument {
                        call: "fsync",
                        value: 0,
                    });
                }
                self.fsync(args[0] as i32)?;
                Ok(0)
            }
            SYS_DUP => {
                if args.is_empty() {
                    return Err(DarwinError::InvalidArgument {
                        call: "dup",
                        value: 0,
                    });
                }
                let fd = self.dup(args[0] as i32)?;
                Ok(fd as u64)
            }
            SYS_DUP2 => {
                if args.len() < 2 {
                    return Err(DarwinError::InvalidArgument {
                        call: "dup2",
                        value: args.len() as u64,
                    });
                }
                let fd = self.dup2(args[0] as i32, args[1] as i32)?;
                Ok(fd as u64)
            }
            SYS_PIPE => {
                if args.is_empty() {
                    return Err(DarwinError::InvalidArgument {
                        call: "pipe",
                        value: 0,
                    });
                }
                self.pipe(args[0])?;
                Ok(0)
            }
            SYS_PIPE2 => {
                if args.len() < 2 {
                    return Err(DarwinError::InvalidArgument {
                        call: "pipe2",
                        value: args.len() as u64,
                    });
                }
                self.pipe2(args[0], args[1] as i32)?;
                Ok(0)
            }
            SYS_DUP3 => {
                if args.len() < 3 {
                    return Err(DarwinError::InvalidArgument {
                        call: "dup3",
                        value: args.len() as u64,
                    });
                }
                let fd = self.dup3(
                    args[0] as i32,
                    args[1] as i32,
                    args[2] as i32,
                )?;
                Ok(fd as u64)
            }
            SYS_FCNTL => {
                if args.len() < 2 {
                    return Err(DarwinError::InvalidArgument {
                        call: "fcntl",
                        value: args.len() as u64,
                    });
                }
                let arg = args.get(2).copied().unwrap_or(0) as i32;
                let value = self.fcntl(args[0] as i32, args[1] as i32, arg)?;
                Ok(value as u64)
            }
            SYS_MADVISE => {
                if args.len() < 3 {
                    return Err(DarwinError::InvalidArgument {
                        call: "madvise",
                        value: args.len() as u64,
                    });
                }
                self.madvise(args[0], args[1] as usize, args[2] as u32)?;
                Ok(0)
            }
            SYS_MINCORE => {
                if args.len() < 3 {
                    return Err(DarwinError::InvalidArgument {
                        call: "mincore",
                        value: args.len() as u64,
                    });
                }
                self.mincore(args[0], args[1] as usize, args[2])?;
                Ok(0)
            }
            SYS_SBRK => {
                if args.is_empty() {
                    return Err(DarwinError::InvalidArgument {
                        call: "sbrk",
                        value: 0,
                    });
                }
                self.sbrk(args[0] as i64)
            }
            SYS_EXIT => {
                if args.is_empty() {
                    return Err(DarwinError::InvalidArgument {
                        call: "exit",
                        value: 0,
                    });
                }
                Err(DarwinError::GuestExit(args[0] as i32))
            }
            SYS_WAIT4 => Err(unimplemented(
                "wait4: there are no child processes to wait for",
            )),
            SYS_KILL => {
                if args.len() < 2 {
                    return Err(DarwinError::InvalidArgument {
                        call: "kill",
                        value: args.len() as u64,
                    });
                }
                if args[0] as i32 != GUEST_PID {
                    return Err(DarwinError::InvalidArgument {
                        call: "kill unknown pid",
                        value: args[0],
                    });
                }
                self.raise_signal(args[1] as i32)
            }
            SYS_SIGACTION => {
                if args.len() < 2 {
                    return Err(DarwinError::InvalidArgument {
                        call: "sigaction",
                        value: args.len() as u64,
                    });
                }
                self.install_signal_handler(args[0] as i32, args[1])?;
                Ok(0)
            }
            SYS_GETTIMEOFDAY => {
                if args.is_empty() {
                    return Err(DarwinError::InvalidArgument {
                        call: "gettimeofday",
                        value: 0,
                    });
                }
                // Write the timeval (tv_sec, tv_usec, both i64)
                // into a live mapping at the address the guest
                // passed. The address must be inside a mapping
                // this layer owns.
                let addr = args[0];
                let (secs, usecs) = self.gettimeofday();
                let mut timeval = [0u8; 16];
                timeval[0..8].copy_from_slice(&(secs as i64).to_le_bytes());
                timeval[8..16].copy_from_slice(&(usecs as i64).to_le_bytes());
                self.write_guest_bytes(addr, &timeval).map_err(|_| {
                    DarwinError::InvalidArgument {
                        call: "gettimeofday unmapped address",
                        value: addr,
                    }
                })?;
                Ok(0)
            }
            SYS_SELECT => {
                if args.len() < 5 {
                    return Err(DarwinError::InvalidArgument {
                        call: "select",
                        value: args.len() as u64,
                    });
                }
                self.select_guest(args[0] as usize, args[1], args[2], args[3])
            }
            SYS_PSELECT => {
                if args.len() < 6 {
                    return Err(DarwinError::InvalidArgument {
                        call: "pselect",
                        value: args.len() as u64,
                    });
                }
                // The sigmask argument is accepted and ignored:
                // signal masking is tracked by the signal table,
                // not by the select call.
                self.select_guest(args[0] as usize, args[1], args[2], args[3])
            }
            SYS_POLL => {
                if args.len() < 3 {
                    return Err(DarwinError::InvalidArgument {
                        call: "poll",
                        value: args.len() as u64,
                    });
                }
                self.poll_guest(args[0], args[1] as usize)
            }
            SYS_KQUEUE => Ok(self.kqueue_create() as u64),
            SYS_MACH_EVENTLINK_SIGNAL => {
                // (eventlink, count): encoded return, counter
                // in the low 56 bits, kern_return_t above.
                if args.len() < 2 {
                    return Err(DarwinError::InvalidArgument {
                        call: "mach_eventlink_signal",
                        value: args.len() as u64,
                    });
                }
                Ok(self.mach_eventlink_signal(MachPort(args[0] as u32), args[1]))
            }
            SYS_MACH_EVENTLINK_WAIT_UNTIL => {
                if args.len() < 2 {
                    return Err(DarwinError::InvalidArgument {
                        call: "mach_eventlink_wait_until",
                        value: args.len() as u64,
                    });
                }
                Ok(self.mach_eventlink_wait_until(MachPort(args[0] as u32), args[1]))
            }
            SYS_MACH_EVENTLINK_SIGNAL_WAIT_UNTIL => {
                if args.len() < 3 {
                    return Err(DarwinError::InvalidArgument {
                        call: "mach_eventlink_signal_wait_until",
                        value: args.len() as u64,
                    });
                }
                Ok(self.mach_eventlink_signal_wait_until(
                    MachPort(args[0] as u32),
                    args[1],
                    args[2],
                ))
            }
            SYS_KEVENT => {
                if args.len() < 6 {
                    return Err(DarwinError::InvalidArgument {
                        call: "kevent",
                        value: args.len() as u64,
                    });
                }
                self.kevent_guest(
                    args[0] as u32,
                    args[1],
                    args[2] as usize,
                    args[3],
                    args[4] as usize,
                    32,
                )
            }
            SYS_KEVENT64 => {
                if args.len() < 7 {
                    return Err(DarwinError::InvalidArgument {
                        call: "kevent64",
                        value: args.len() as u64,
                    });
                }
                self.kevent_guest(
                    args[0] as u32,
                    args[1],
                    args[2] as usize,
                    args[3],
                    args[4] as usize,
                    64,
                )
            }
            _ => Err(DarwinError::UnsupportedSyscall(number)),
        }
    }
}

impl DarwinLayer {
    /// Dispatch a Mach trap by its (negative) number from
    /// `osfmk/kern/syscall_sw.c`, rel/xnu-8796. The first
    /// argument is always the task port, which is ignored: there
    /// is one task. Returns 0 (`KERN_SUCCESS`) on success.
    /// `mach_port_extract_right`, `mach_port_destroy`, and
    /// `mach_port_set_attributes` have no trap number in real
    /// XNU (they are MIG routines over `mach_msg`); use the
    /// `mach_port_*` methods for those instead.
    pub fn mach_trap(&mut self, number: i32, args: &[u64]) -> Result<u64, DarwinError> {
        use mach_ports::MachRight;
        use syscalls::*;
        let need = |n: usize| -> Result<(), DarwinError> {
            if args.len() < n {
                return Err(DarwinError::InvalidArgument {
                    call: "mach trap argument count",
                    value: args.len() as u64,
                });
            }
            Ok(())
        };
        match number {
            MACH_TRAP_MACH_PORT_ALLOCATE => {
                // (task, right, name_out)
                need(3)?;
                let port = self.mach_port_allocate()?;
                self.write_guest_bytes(args[2], &port.0.to_le_bytes())?;
                Ok(0)
            }
            MACH_TRAP_MACH_PORT_DEALLOCATE => {
                // (task, name)
                need(2)?;
                self.mach_port_deallocate(MachPort(args[1] as u32))?;
                Ok(0)
            }
            MACH_TRAP_MACH_PORT_MOD_REFS => {
                // (task, name, right, delta)
                need(4)?;
                let right = MachRight::from_u32(args[2] as u32).ok_or(
                    DarwinError::InvalidArgument {
                        call: "mach_port_mod_refs invalid right",
                        value: args[2],
                    },
                )?;
                self.mach_port_mod_refs(
                    MachPort(args[1] as u32),
                    right,
                    args[3] as i32,
                )?;
                Ok(0)
            }
            MACH_TRAP_MACH_PORT_MOVE_MEMBER => {
                // (task, member, after); `after` 0 removes the
                // port from its set.
                need(3)?;
                self.mach_port_move_member(
                    MachPort(args[1] as u32),
                    MachPort(args[2] as u32),
                )?;
                Ok(0)
            }
            MACH_TRAP_MACH_PORT_INSERT_RIGHT => {
                // (task, name, poly, right). Names are ports in
                // this model, so `poly` must name the same port
                // as `name`.
                need(4)?;
                if args[1] != args[2] {
                    return Err(DarwinError::InvalidArgument {
                        call: "mach_port_insert_right poly != name",
                        value: args[2],
                    });
                }
                let right = MachRight::from_u32(args[3] as u32).ok_or(
                    DarwinError::InvalidArgument {
                        call: "mach_port_insert_right invalid right",
                        value: args[3],
                    },
                )?;
                self.mach_port_insert_right(MachPort(args[1] as u32), right)?;
                Ok(0)
            }
            MACH_TRAP_MACH_PORT_INSERT_MEMBER => {
                // (task, name, pset)
                need(3)?;
                self.mach_port_insert_member(
                    MachPort(args[1] as u32),
                    MachPort(args[2] as u32),
                )?;
                Ok(0)
            }
            MACH_TRAP_MACH_PORT_EXTRACT_MEMBER => {
                // (task, name, pset)
                need(3)?;
                self.mach_port_extract_member(
                    MachPort(args[1] as u32),
                    MachPort(args[2] as u32),
                )?;
                Ok(0)
            }
            MACH_TRAP_MACH_PORT_CONSTRUCT => {
                // (task, options, context, name_out)
                need(4)?;
                let port = self.mach_port_construct(args[2])?;
                self.write_guest_bytes(args[3], &port.0.to_le_bytes())?;
                Ok(0)
            }
            MACH_TRAP_MACH_PORT_DESTRUCT => {
                // (task, pset, remain, context); remain and
                // context are ignored here.
                need(2)?;
                self.mach_port_destruct(MachPort(args[1] as u32))?;
                Ok(0)
            }
            MACH_TRAP_MACH_PORT_GET_ATTRIBUTES => {
                // (task, name, flavor, info_out, info_out_cnt)
                need(5)?;
                let attrs = self
                    .mach_port_get_attributes(MachPort(args[1] as u32))?;
                let (words, count) = match args[2] as u32 {
                    mach_ports::MACH_PORT_LIMITS_INFO => {
                        (vec![attrs.qlimit], 1u32)
                    }
                    mach_ports::MACH_PORT_RECEIVE_STATUS => (
                        vec![attrs.qlimit, attrs.msgcount, attrs.sorights],
                        3u32,
                    ),
                    _ => {
                        return Err(unimplemented(
                            "mach_port_get_attributes flavor",
                        ));
                    }
                };
                let mut bytes = Vec::with_capacity(words.len() * 4);
                for w in words {
                    bytes.extend_from_slice(&w.to_le_bytes());
                }
                self.write_guest_bytes(args[3], &bytes)?;
                self.write_guest_bytes(args[4], &count.to_le_bytes())?;
                Ok(0)
            }
            MACH_TRAP_MACH_PORT_REQUEST_NOTIFICATION => {
                // (task, name, msgid, sync, notify, notify_type,
                // previous): msgid is the MACH_NOTIFY_* kind,
                // sync the synchronization value, notify the
                // delivery port; *previous receives the
                // replaced/cancelled request's notify port.
                need(7)?;
                let kind = args[2] as u32;
                let previous = if matches!(
                    kind,
                    mach_ports::MACH_NOTIFY_PORT_DELETED
                        | mach_ports::MACH_NOTIFY_SEND_POSSIBLE
                        | mach_ports::MACH_NOTIFY_PORT_DESTROYED
                        | mach_ports::MACH_NOTIFY_NO_SENDERS
                        | mach_ports::MACH_NOTIFY_SEND_ONCE
                        | mach_ports::MACH_NOTIFY_DEAD_NAME
                ) {
                    self.mach_port_request_notification_sync(
                        MachPort(args[1] as u32),
                        kind,
                        args[3] as u32,
                        MachPort(args[4] as u32),
                    )?
                } else {
                    // Legacy generic msgid: arm through the
                    // original registry path.
                    self.mach_port_request_notification(
                        MachPort(args[1] as u32),
                        args[2] as i32,
                        MachPort(args[4] as u32),
                        kind,
                    )?;
                    MachPort(mach_ports::MACH_PORT_NULL)
                };
                if args[6] != 0 {
                    self.write_guest_bytes(args[6], &previous.0.to_le_bytes())?;
                }
                Ok(0)
            }
            MACH_TRAP_SEMAPHORE_SIGNAL => {
                // (semaphore)
                need(1)?;
                self.semaphore_signal(MachPort(args[0] as u32))?;
                Ok(0)
            }
            MACH_TRAP_SEMAPHORE_SIGNAL_ALL => {
                // (semaphore)
                need(1)?;
                self.semaphore_signal_all(MachPort(args[0] as u32))?;
                Ok(0)
            }
            MACH_TRAP_SEMAPHORE_SIGNAL_THREAD => {
                // (semaphore, thread): the thread argument
                // names the waiter to wake; this model
                // wakes one waiter, as signal does.
                need(2)?;
                self.semaphore_signal(MachPort(args[0] as u32))?;
                Ok(0)
            }
            MACH_TRAP_SEMAPHORE_WAIT => {
                // (semaphore)
                need(1)?;
                self.semaphore_wait(MachPort(args[0] as u32))?;
                Ok(0)
            }
            MACH_TRAP_SEMAPHORE_WAIT_SIGNAL => {
                // (wait_semaphore, signal_semaphore)
                need(2)?;
                self.semaphore_wait_signal(
                    MachPort(args[0] as u32),
                    MachPort(args[1] as u32),
                )?;
                Ok(0)
            }
            MACH_TRAP_SEMAPHORE_TIMEDWAIT => {
                // (semaphore, sec, nsec)
                need(3)?;
                let timeout = std::time::Duration::new(args[1], args[2] as u32);
                self.semaphore_timedwait(MachPort(args[0] as u32), timeout)?;
                Ok(0)
            }
            _ => Err(DarwinError::InvalidArgument {
                call: "unknown mach trap",
                value: number as u64,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    #[test]
    fn syscall_mmap_mprotect_munmap_round_trip() {
        let mut layer = DarwinLayer::new();
        let addr = layer
            .syscall(
                SYS_MMAP,
                &[
                    0,
                    0x1000,
                    (VM_PROT_READ | VM_PROT_WRITE) as u64,
                    (MAP_PRIVATE | MAP_ANON) as u64,
                    u64::MAX,
                    0,
                ],
            )
            .unwrap();
        assert_ne!(addr, 0);
        assert_eq!(addr % 0x1000, 0);
        unsafe {
            let p = addr as *mut u8;
            p.write_volatile(0x42);
            assert_eq!(p.read_volatile(), 0x42);
        }
        assert!(layer
            .syscall(SYS_MPROTECT, &[addr, 0x1000, VM_PROT_READ as u64])
            .is_ok());
        assert!(layer
            .syscall(
                SYS_MPROTECT,
                &[addr, 0x1000, (VM_PROT_READ | VM_PROT_WRITE) as u64]
            )
            .is_ok());
        assert!(matches!(
            layer.syscall(
                SYS_MMAP,
                &[
                    0,
                    0x1000,
                    (VM_PROT_WRITE | VM_PROT_EXECUTE) as u64,
                    (MAP_PRIVATE | MAP_ANON) as u64,
                    u64::MAX,
                    0,
                ],
            ),
            Err(DarwinError::InvalidArgument { .. })
        ));
        assert!(matches!(
            layer.syscall(
                SYS_MMAP,
                &[0, 0x1000, VM_PROT_READ as u64, MAP_PRIVATE as u64, 3, 0],
            ),
            Err(DarwinError::NotImplemented(_))
        ));
        assert!(layer.syscall(SYS_MUNMAP, &[addr, 0x1000]).is_ok());
        assert!(matches!(
            layer.syscall(SYS_MPROTECT, &[addr, 0x1000, VM_PROT_READ as u64]),
            Err(DarwinError::InvalidArgument { .. })
        ));
        assert!(matches!(
            layer.syscall(SYS_MMAP, &[0]),
            Err(DarwinError::InvalidArgument { .. })
        ));
        assert!(matches!(
            layer.syscall(9999, &[]),
            Err(DarwinError::UnsupportedSyscall(9999))
        ));
    }

    fn mmap_page(layer: &mut DarwinLayer) -> u64 {
        layer
            .syscall(
                SYS_MMAP,
                &[
                    0,
                    0x1000,
                    (VM_PROT_READ | VM_PROT_WRITE) as u64,
                    (MAP_PRIVATE | MAP_ANON) as u64,
                    u64::MAX,
                    0,
                ],
            )
            .unwrap()
    }

    fn write_cstr(addr: u64, s: &str) {
        unsafe {
            let p = addr as *mut u8;
            std::ptr::copy_nonoverlapping(s.as_ptr(), p, s.len());
            *p.add(s.len()) = 0;
        }
    }

    #[test]
    fn syscall_setattrlist_round_trip() {
        let mut layer = DarwinLayer::new();
        layer.add_guest_file("/test.txt", b"0123456789");
        layer.set_time(1_700_000_000, 0);
        let page = mmap_page(&mut layer);
        write_cstr(page, "/test.txt");
        // attrlist: bitmapcount 5, commonattr MODTIME|ACCESSMASK.
        let alist = page + 0x100;
        let list = setattrlist::AttrList {
            bitmapcount: 5,
            commonattr: setattrlist::ATTR_CMN_MODTIME
                | setattrlist::ATTR_CMN_ACCESSMASK,
            ..Default::default()
        };
        layer
            .write_guest_bytes(alist, &list.to_guest_bytes())
            .unwrap();
        // Buffer: timespec (1600000000, 1500000000) then mode 0640.
        let buf = page + 0x200;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&1_600_000_000i64.to_le_bytes());
        bytes.extend_from_slice(&1_500_000_000i64.to_le_bytes());
        bytes.extend_from_slice(&0o640u32.to_le_bytes());
        layer.write_guest_bytes(buf, &bytes).unwrap();
        layer
            .syscall(
                SYS_SETATTRLIST,
                &[page, alist, buf, bytes.len() as u64, 0],
            )
            .unwrap();
        let attrs = layer.guest_file_attrs("/test.txt").unwrap();
        assert_eq!(attrs.mtime, (1_600_000_001, 500_000_000));
        assert_eq!(attrs.mode, 0o640);
        assert_eq!(attrs.ctime, (1_700_000_000, 0));
        // stat reads the change back: mode at 4, uid at 16,
        // mtime at 48.
        let stat_buf = page + 0x300;
        layer.syscall(SYS_STAT, &[page, stat_buf]).unwrap();
        let stat = layer.read_guest_bytes(stat_buf, 144).unwrap();
        assert_eq!(
            u16::from_le_bytes(stat[4..6].try_into().unwrap()),
            0o100640
        );
        assert_eq!(
            u32::from_le_bytes(stat[16..20].try_into().unwrap()),
            501
        );
        assert_eq!(
            i64::from_le_bytes(stat[48..56].try_into().unwrap()),
            1_600_000_001
        );
        // A restricted lookup is ENOTSUP before any lookup.
        let err = layer
            .syscall(
                SYS_SETATTRLIST,
                &[page, alist, buf, bytes.len() as u64, 0x800],
            )
            .unwrap_err();
        assert_eq!(
            err,
            DarwinError::SystemCall {
                call: "setattrlist",
                errno: 45
            }
        );
        // fsetattrlist on an unknown fd is EBADF.
        let err = layer
            .syscall(SYS_FSETATTRLIST, &[99, alist, buf, bytes.len() as u64, 0])
            .unwrap_err();
        assert_eq!(
            err,
            DarwinError::SystemCall {
                call: "fsetattrlist",
                errno: 9
            }
        );
        // The table names all three calls.
        assert_eq!(syscalls::syscall_name(221), Some("setattrlist"));
        assert_eq!(syscalls::syscall_name(229), Some("fsetattrlist"));
        assert_eq!(syscalls::syscall_name(524), Some("setattrlistat"));
    }

    #[test]
    fn syscall_openat_readv_writev_fstatat_round_trip() {
        let mut layer = DarwinLayer::new();
        layer.add_guest_file("/test.txt", b"0123456789");
        layer.add_guest_file("/data/a.txt", b"abc");
        layer.add_guest_dir("/data", &["a.txt"]);
        let page = mmap_page(&mut layer);
        // openat(AT_FDCWD, "/test.txt") reads the file.
        write_cstr(page, "/test.txt");
        let fd = layer
            .syscall(
                SYS_OPENAT,
                &[u64::MAX - 99, page, 0, 0],
            )
            .unwrap() as i32;
        assert_eq!(fd, 3);
        // readv into two iovecs: 3 bytes then 4 bytes.
        let buf = page + 0x100;
        let iov = page + 0x200;
        let mut iovec = [0u8; 32];
        iovec[0..8].copy_from_slice(&buf.to_le_bytes());
        iovec[8..16].copy_from_slice(&3u64.to_le_bytes());
        iovec[16..24].copy_from_slice(&(buf + 3).to_le_bytes());
        iovec[24..32].copy_from_slice(&4u64.to_le_bytes());
        layer.write_guest_bytes(iov, &iovec).unwrap();
        let n = layer
            .syscall(SYS_READV, &[fd as u64, iov, 2])
            .unwrap();
        assert_eq!(n, 7);
        assert_eq!(layer.read_guest_bytes(buf, 7).unwrap(), b"0123456");
        // writev to a new file through openat with O_CREAT.
        write_cstr(page, "/out.txt");
        let wfd = layer
            .syscall(
                SYS_OPENAT,
                &[
                    u64::MAX - 99,
                    page,
                    (files::O_CREAT | files::O_RDWR) as u64,
                    0,
                ],
            )
            .unwrap() as i32;
        layer
            .write_guest_bytes(buf, b"hello")
            .unwrap();
        layer
            .write_guest_bytes(buf + 5, b" world")
            .unwrap();
        let mut iovec2 = [0u8; 32];
        iovec2[0..8].copy_from_slice(&buf.to_le_bytes());
        iovec2[8..16].copy_from_slice(&5u64.to_le_bytes());
        iovec2[16..24].copy_from_slice(&(buf + 5).to_le_bytes());
        iovec2[24..32].copy_from_slice(&6u64.to_le_bytes());
        layer.write_guest_bytes(iov, &iovec2).unwrap();
        let n = layer
            .syscall(SYS_WRITEV, &[wfd as u64, iov, 2])
            .unwrap();
        assert_eq!(n, 11);
        assert_eq!(layer.guest_file("/out.txt").unwrap(), b"hello world");
        // fstatat on the directory entry, resolved by dirfd.
        write_cstr(page, "/data");
        let dirfd = layer
            .syscall(SYS_OPENAT, &[u64::MAX - 99, page, 0, 0])
            .unwrap() as i32;
        write_cstr(page, "a.txt");
        let stat_buf = page + 0x300;
        layer
            .syscall(
                SYS_FSTATAT,
                &[dirfd as u64, page, stat_buf, 0],
            )
            .unwrap();
        let stat = layer.read_guest_bytes(stat_buf, 144).unwrap();
        let size = i64::from_le_bytes(stat[96..104].try_into().unwrap());
        assert_eq!(size, 3);
        // An unknown fstatat flag is rejected.
        assert!(layer
            .syscall(
                SYS_FSTATAT,
                &[dirfd as u64, page, stat_buf, 0x4000],
            )
            .is_err());
        layer.syscall(SYS_CLOSE, &[fd as u64]).unwrap();
        layer.syscall(SYS_CLOSE, &[wfd as u64]).unwrap();
        layer.syscall(SYS_CLOSE, &[dirfd as u64]).unwrap();
    }

    #[test]
    fn syscall_getdirentries64_lists_registered_dir() {
        let mut layer = DarwinLayer::new();
        layer.add_guest_dir("/data", &["a.txt", "b.txt"]);
        let page = mmap_page(&mut layer);
        write_cstr(page, "/data");
        let fd = layer
            .syscall(SYS_OPENAT, &[u64::MAX - 99, page, 0, 0])
            .unwrap() as i32;
        let buf = page + 0x100;
        let pos = page + 0x200;
        // One record at a time: "a.txt" is 32 bytes.
        let n = layer
            .syscall(SYS_GETDIRENTRIES64, &[fd as u64, buf, 32, pos])
            .unwrap();
        assert_eq!(n, 32);
        let bytes = layer.read_guest_bytes(buf, 32).unwrap();
        assert_eq!(&bytes[21..26], b"a.txt");
        assert_eq!(bytes[20], files::DT_REG);
        let position = i64::from_le_bytes(
            layer.read_guest_bytes(pos, 8).unwrap()[..8].try_into().unwrap(),
        );
        assert_eq!(position, 1);
        // The rest in one call.
        let n = layer
            .syscall(SYS_GETDIRENTRIES64, &[fd as u64, buf, 4096, pos])
            .unwrap();
        assert_eq!(n, 32);
        let bytes = layer.read_guest_bytes(buf, 32).unwrap();
        assert_eq!(&bytes[21..26], b"b.txt");
        // A file fd is not a directory.
        write_cstr(page, "/test.txt");
        layer.add_guest_file("/test.txt", b"x");
        let filefd = layer
            .syscall(SYS_OPENAT, &[u64::MAX - 99, page, 0, 0])
            .unwrap() as i32;
        assert!(layer
            .syscall(SYS_GETDIRENTRIES64, &[filefd as u64, buf, 4096, pos])
            .is_err());
        layer.syscall(SYS_CLOSE, &[fd as u64]).unwrap();
        layer.syscall(SYS_CLOSE, &[filefd as u64]).unwrap();
    }

    #[test]
    fn syscall_poll_select_kevent_round_trip() {
        let mut layer = DarwinLayer::new();
        let (rd, wr) = layer.fds.pipe();
        layer.fds.write(wr, b"hello").unwrap();
        let page = mmap_page(&mut layer);

        // poll: the pipe read end is readable, the write end is
        // writable, an unknown fd is POLLNVAL.
        let mut pollfds = Vec::new();
        for (fd, ev) in [(rd, events::POLLIN), (wr, events::POLLIN), (99, events::POLLIN)] {
            pollfds.extend_from_slice(&fd.to_le_bytes());
            pollfds.extend_from_slice(&ev.to_le_bytes());
            pollfds.extend_from_slice(&0i16.to_le_bytes());
        }
        layer.write_guest_bytes(page, &pollfds).unwrap();
        // Ready count is 2: the pipe read end (POLLIN) and the
        // unknown fd (POLLNVAL counts as a set revent, as in
        // real poll).
        let n = layer.syscall(SYS_POLL, &[page, 3, 0]).unwrap();
        assert_eq!(n, 2);
        let back = layer.read_guest_bytes(page, 24).unwrap();
        let revents = |i: usize| i16::from_le_bytes(back[i * 8 + 6..i * 8 + 8].try_into().unwrap());
        assert_eq!(revents(0), events::POLLIN);
        assert_eq!(revents(1), 0);
        assert_eq!(revents(2), events::POLLNVAL);
        // POLLOUT on the write end.
        let mut pollfds = Vec::new();
        pollfds.extend_from_slice(&wr.to_le_bytes());
        pollfds.extend_from_slice(&events::POLLOUT.to_le_bytes());
        pollfds.extend_from_slice(&0i16.to_le_bytes());
        layer.write_guest_bytes(page, &pollfds).unwrap();
        assert_eq!(layer.syscall(SYS_POLL, &[page, 1, 0]).unwrap(), 1);
        let back = layer.read_guest_bytes(page, 8).unwrap();
        assert_eq!(
            i16::from_le_bytes(back[6..8].try_into().unwrap()),
            events::POLLOUT
        );

        // select: rd in the read set, wr in the write set.
        let mut read_set = [0u8; 128];
        read_set[rd as usize / 8] |= 1u8 << (rd as usize % 8);
        let mut write_set = [0u8; 128];
        write_set[wr as usize / 8] |= 1u8 << (wr as usize % 8);
        layer.write_guest_bytes(page, &read_set).unwrap();
        layer.write_guest_bytes(page + 0x100, &write_set).unwrap();
        let n = layer
            .syscall(SYS_SELECT, &[64, page, page + 0x100, 0, 0])
            .unwrap();
        assert_eq!(n, 2);
        let back_read = layer.read_guest_bytes(page, 128).unwrap();
        assert_eq!(back_read[rd as usize / 8] & (1u8 << (rd as usize % 8)), 1u8 << (rd as usize % 8));
        let back_write = layer.read_guest_bytes(page + 0x100, 128).unwrap();
        assert_eq!(
            back_write[wr as usize / 8] & (1u8 << (wr as usize % 8)),
            1u8 << (wr as usize % 8)
        );

        // kevent: a 100 ms timer fires after the clock advances.
        let kq = layer.syscall(SYS_KQUEUE, &[]).unwrap();
        let change = events::Kevent {
            ident: 1,
            filter: events::EVFILT_TIMER,
            flags: events::EV_ADD,
            fflags: 0,
            data: 100,
            udata: 0,
        };
        layer.write_guest_bytes(page, &change.to_bytes()).unwrap();
        let n = layer
            .syscall(SYS_KEVENT, &[kq, page, 1, page + 0x100, 4, 0])
            .unwrap();
        assert_eq!(n, 0);
        layer.advance_time(0, 100_000_000);
        let n = layer
            .syscall(SYS_KEVENT, &[kq, 0, 0, page + 0x100, 4, 0])
            .unwrap();
        assert_eq!(n, 1);
        let ev = events::Kevent::from_bytes(
            &layer.read_guest_bytes(page + 0x100, 32).unwrap(),
        )
        .unwrap();
        assert_eq!(ev.filter, events::EVFILT_TIMER);
        assert_eq!(ev.data, 1);
        // A user event, triggered from the host side.
        let change = events::Kevent::new(9, events::EVFILT_USER, events::EV_ADD);
        layer.write_guest_bytes(page, &change.to_bytes()).unwrap();
        layer
            .syscall(SYS_KEVENT, &[kq, page, 1, page + 0x100, 4, 0])
            .unwrap();
        layer.kevent_trigger_user(kq as u32, 9, 21).unwrap();
        let n = layer
            .syscall(SYS_KEVENT, &[kq, 0, 0, page + 0x100, 4, 0])
            .unwrap();
        assert_eq!(n, 1);
        let ev = events::Kevent::from_bytes(
            &layer.read_guest_bytes(page + 0x100, 32).unwrap(),
        )
        .unwrap();
        assert_eq!(ev.filter, events::EVFILT_USER);
        assert_eq!(ev.data, 21);
        // Unknown kqueue is an error.
        assert!(layer.syscall(SYS_KEVENT, &[99, 0, 0, page, 4, 0]).is_err());
    }

    #[test]
    fn nanosleep_and_usleep_advance_the_controlled_clock() {
        let mut layer = DarwinLayer::new();
        layer.set_time(10, 0);
        layer.nanosleep(1, 500_000_000);
        assert_eq!(layer.gettimeofday(), (11, 500_000));
        layer.usleep(2_000_000);
        assert_eq!(layer.gettimeofday(), (13, 500_000));
    }

    #[test]
    fn nanosleep_pending_signal_answers_eintr_with_remainder() {
        let mut layer = DarwinLayer::new();
        layer.set_time(10, 0);
        // No signal pending: the sleep runs in full.
        layer.nanosleep_interruptible(1, 500_000_000).unwrap();
        assert_eq!(layer.gettimeofday(), (11, 500_000));
        // Signal pending at entry: EINTR, clock unmoved,
        // remainder is the whole (normalized) request, and
        // the signal stays pending for delivery.
        layer.queue_pending_signal(SIGINT);
        let err = layer.nanosleep_interruptible(2, 1_250_000_000).unwrap_err();
        assert_eq!(err.errno, EINTR);
        assert_eq!((err.remaining_secs, err.remaining_nsecs), (3, 250_000_000));
        assert_eq!(layer.gettimeofday(), (11, 500_000));
        assert_eq!(layer.pending_signals().len(), 1);
        // A zero sleep completes even with a signal pending:
        // there is no wait to interrupt.
        layer.nanosleep_interruptible(0, 0).unwrap();
        assert_eq!(layer.gettimeofday(), (11, 500_000));
    }

    #[test]
    fn mach_eventlink_and_identity_token_round_trip() {
        use eventlink::*;
        let mut layer = DarwinLayer::new();
        let [a, b] = layer
            .mach_eventlink_create(MELC_OPTION_NO_COPYIN, 0)
            .unwrap();
        let workloop = layer.mach_port_allocate().unwrap();
        layer.mach_eventlink_associate(a, workloop).unwrap();
        assert_eq!(layer.eventlinks().associated_port(a.0), Some(workloop.0));
        layer.mach_eventlink_disassociate(a).unwrap();
        assert_eq!(layer.eventlinks().associated_port(a.0), None);

        // The guest syscall route: 496 signals, 497 waits,
        // 498 signal-waits, all returning the encoded value.
        let v = layer
            .syscall(SYS_MACH_EVENTLINK_SIGNAL, &[a.0 as u64, 4])
            .unwrap();
        assert_eq!(v, encode_trap_return(0, KERN_SUCCESS));
        let v = layer
            .syscall(SYS_MACH_EVENTLINK_WAIT_UNTIL, &[b.0 as u64, 4])
            .unwrap();
        assert_eq!(v, encode_trap_return(4, KERN_SUCCESS));
        let v = layer
            .syscall(SYS_MACH_EVENTLINK_SIGNAL_WAIT_UNTIL, &[b.0 as u64, 3, 7])
            .unwrap();
        assert_eq!(v, encode_trap_return(4, KERN_SUCCESS));

        // Identity token: round trip to the task port, bad
        // tokens refused with KERN_INVALID_TASK.
        let token = layer.task_create_identity_token().unwrap();
        assert_eq!(
            layer.task_identity_token_get_task_port(token).unwrap().0,
            TASK_PORT
        );
        assert!(matches!(
            layer.task_identity_token_get_task_port(a),
            Err(DarwinError::KernReturn {
                kern_return: KERN_INVALID_TASK,
                ..
            })
        ));
        assert!(matches!(
            layer.task_identity_token_get_task_port(MachPort(9999)),
            Err(DarwinError::KernReturn {
                kern_return: KERN_INVALID_TASK,
                ..
            })
        ));

        // Destroying one end terminates both names through
        // every route; deallocating the token ends it.
        layer.mach_eventlink_destroy(a).unwrap();
        let v = layer
            .syscall(SYS_MACH_EVENTLINK_SIGNAL, &[b.0 as u64, 1])
            .unwrap();
        assert_eq!(trap_return_kern_return(v), KERN_TERMINATED);
        assert!(matches!(
            layer.mach_eventlink_associate(b, workloop),
            Err(DarwinError::KernReturn {
                kern_return: KERN_TERMINATED,
                ..
            })
        ));
        layer.mach_port_deallocate(token).unwrap();
        assert!(layer.task_identity_token_get_task_port(token).is_err());
    }

    #[test]
    fn mach_eventlink_deallocate_terminates_pair() {
        use eventlink::*;
        let mut layer = DarwinLayer::new();
        let [a, b] = layer.mach_eventlink_create(0, 0).unwrap();
        // Dropping the end's port (its last rights) terminates
        // the pair; the surviving name answers TERMINATED.
        layer.mach_port_deallocate(a).unwrap();
        let v = layer
            .syscall(SYS_MACH_EVENTLINK_WAIT_UNTIL, &[b.0 as u64, 1])
            .unwrap();
        assert_eq!(trap_return_kern_return(v), KERN_TERMINATED);
        // Unknown names stay INVALID_NAME through the syscall.
        let v = layer
            .syscall(SYS_MACH_EVENTLINK_SIGNAL, &[4242, 1])
            .unwrap();
        assert_eq!(trap_return_kern_return(v), KERN_INVALID_NAME);
    }

    #[test]
    fn mach_trap_port_round_2() {
        use crate::syscalls::*;
        let mut layer = DarwinLayer::new();
        let page = mmap_page(&mut layer);
        let name_out = page;
        let info_out = page + 0x100;
        let count_out = page + 0x200;
        // Allocate through the trap: the name lands in guest memory.
        assert_eq!(
            layer
                .mach_trap(MACH_TRAP_MACH_PORT_ALLOCATE, &[1, 1, name_out])
                .unwrap(),
            0
        );
        let port = u32::from_le_bytes(
            layer.read_guest_bytes(name_out, 4).unwrap()[..4]
                .try_into()
                .unwrap(),
        );
        assert_eq!(port, 1);
        // Add a send right, then take it away with mod_refs.
        assert_eq!(
            layer
                .mach_trap(
                    MACH_TRAP_MACH_PORT_INSERT_RIGHT,
                    &[1, port as u64, port as u64, 0]
                )
                .unwrap(),
            0
        );
        assert_eq!(
            layer
                .mach_trap(
                    MACH_TRAP_MACH_PORT_MOD_REFS,
                    &[1, port as u64, 0, 1]
                )
                .unwrap(),
            0
        );
        assert_eq!(
            layer.port_rights().rights(port).unwrap()[&mach_ports::MachRight::Send],
            2
        );
        // get_attributes with RECEIVE_STATUS writes qlimit,
        // msgcount, sorights and a count of 3.
        assert_eq!(
            layer
                .mach_trap(
                    MACH_TRAP_MACH_PORT_GET_ATTRIBUTES,
                    &[1, port as u64, 1, info_out, count_out]
                )
                .unwrap(),
            0
        );
        let info = layer.read_guest_bytes(info_out, 12).unwrap();
        assert_eq!(u32::from_le_bytes(info[0..4].try_into().unwrap()), 5);
        let count = u32::from_le_bytes(
            layer.read_guest_bytes(count_out, 4).unwrap()[..4]
                .try_into()
                .unwrap(),
        );
        assert_eq!(count, 3);
        // Move the port into a set made through the layer.
        let set = layer.make_port_set().unwrap();
        assert_eq!(
            layer
                .mach_trap(
                    MACH_TRAP_MACH_PORT_MOVE_MEMBER,
                    &[1, port as u64, set.0 as u64]
                )
                .unwrap(),
            0
        );
        assert_eq!(layer.port_rights().member_of(port), Some(set.0));
        // A notification fires when the port is destroyed.
        let sync = layer.mach_port_allocate().unwrap();
        assert_eq!(
            layer
                .mach_trap(
                    MACH_TRAP_MACH_PORT_REQUEST_NOTIFICATION,
                    &[1, port as u64, 4321, sync.0 as u64, 0, 1, 0]
                )
                .unwrap(),
            0
        );
        assert_eq!(
            layer
                .mach_trap(MACH_TRAP_MACH_PORT_DEALLOCATE, &[1, port as u64])
                .unwrap(),
            0
        );
        assert_eq!(layer.port_rights().delivered().len(), 1);
        assert_eq!(layer.port_rights().delivered()[0].msgid, 4321);
        // An unknown trap is rejected, and so is a bad right.
        assert!(layer.mach_trap(-123, &[]).is_err());
        assert!(layer
            .mach_trap(MACH_TRAP_MACH_PORT_MOD_REFS, &[1, sync.0 as u64, 9, 1])
            .is_err());
        layer.mach_port_deallocate(sync).unwrap();
        layer.mach_port_destruct(set).unwrap();
    }

    #[test]
    fn host_thread_returns_42_and_join_rejects_unknown() {
        let mut layer = DarwinLayer::new();
        let id = layer.spawn_host_thread(|| 42).unwrap();
        assert_eq!(layer.pthread_join(id).unwrap(), 42);
        assert!(matches!(
            layer.pthread_join(id),
            Err(DarwinError::InvalidArgument { .. })
        ));
        assert!(matches!(
            layer.pthread_join(PthreadId(999)),
            Err(DarwinError::InvalidArgument { .. })
        ));
    }

    #[cfg(not(target_arch = "aarch64"))]
    #[test]
    fn guest_pthread_refuses_on_x86_64_host() {
        let mut layer = DarwinLayer::new();
        assert!(matches!(
            layer.pthread_create(None, 0x1000, 0),
            Err(DarwinError::NotImplemented(_))
        ));
    }

    #[test]
    fn mach_message_round_trips_with_body() {
        let mut layer = DarwinLayer::new();
        let port = layer.mach_port_allocate().unwrap();
        let other = layer.mach_port_allocate().unwrap();
        assert_ne!(port, other);
        assert_eq!(layer.mach_port_queued(port), Some(0));
        // Sending needs a send right on the destination
        // name; allocation alone holds only receive.
        layer
            .mach_port_insert_right(port, mach_ports::MachRight::Send)
            .unwrap();
        let header = MachMsgHeader {
            bits: 0,
            size: 8,
            remote_port: port,
            local_port: other,
            reserved: 0,
            id: 7,
        };
        layer.mach_msg_send_data(&header, b"hello").unwrap();
        assert_eq!(layer.mach_port_queued(port), Some(1));
        let mut recv = MachMsgHeader {
            bits: 0,
            size: 0,
            remote_port: MachPort(0),
            local_port: port,
            reserved: 0,
            id: 0,
        };
        let body = layer.mach_msg_receive(&mut recv).unwrap();
        assert_eq!(body, b"hello");
        assert_eq!(recv.id, 7);
        assert_eq!(recv.remote_port, port);
        assert!(matches!(
            layer.mach_msg_receive(&mut recv),
            Err(DarwinError::InvalidArgument { .. })
        ));
        // Sending to the still-allocated port succeeds.
        assert!(layer.mach_msg_send_data(&header, b"x").is_ok());
        assert_eq!(layer.mach_port_queued(port), Some(1));
        layer.mach_port_deallocate(port).unwrap();
        assert_eq!(layer.mach_port_queued(port), None);
        let bad = MachMsgHeader {
            bits: 0,
            size: 0,
            remote_port: MachPort(9999),
            local_port: other,
            reserved: 0,
            id: 0,
        };
        assert!(matches!(
            layer.mach_msg_send_data(&bad, b"x"),
            Err(DarwinError::MachMsg(MACH_SEND_INVALID_RIGHT))
        ));
    }

    #[test]
    fn probe_port_set_receive_rotates_fairly() {
        // Probe gate (verify/mach-portset-rotation): receiving
        // through a set serves members round-robin. Two ports,
        // two messages each: set receives must yield a1,b1,a2,b2
        // (never a1,a2 pinning), local_port names the served
        // member, and the served member moves to the back.
        let mut layer = DarwinLayer::new();
        let a = layer.mach_port_allocate().unwrap();
        let b = layer.mach_port_allocate().unwrap();
        let set = layer.make_port_set().unwrap();
        layer.mach_port_move_member(a, set).unwrap();
        layer.mach_port_move_member(b, set).unwrap();
        // The sender holds send rights on both members.
        layer
            .mach_port_insert_right(a, mach_ports::MachRight::Send)
            .unwrap();
        layer
            .mach_port_insert_right(b, mach_ports::MachRight::Send)
            .unwrap();
        let send = |layer: &mut DarwinLayer, to: MachPort, body: &[u8]| {
            let header = MachMsgHeader {
                bits: 0,
                size: 0,
                remote_port: to,
                local_port: MachPort(0),
                reserved: 0,
                id: 1,
            };
            layer.mach_msg_send_data(&header, body).unwrap();
        };
        send(&mut layer, a, b"a1");
        send(&mut layer, a, b"a2");
        send(&mut layer, b, b"b1");
        send(&mut layer, b, b"b2");
        assert_eq!(layer.mach_port_set_queued(set), Some(4));
        let recv_on_set = |layer: &mut DarwinLayer| {
            let mut header = MachMsgHeader {
                bits: 0,
                size: 0,
                remote_port: MachPort(0),
                local_port: set,
                reserved: 0,
                id: 0,
            };
            let body = layer.mach_msg_receive(&mut header).unwrap();
            (header.local_port, body)
        };
        let (port, body) = recv_on_set(&mut layer);
        assert_eq!((port, body.as_slice()), (a, b"a1".as_slice()));
        // Served member rotated to the back.
        assert_eq!(layer.port_rights().set_members(set.0).unwrap(), vec![b.0, a.0]);
        let (port, body) = recv_on_set(&mut layer);
        assert_eq!((port, body.as_slice()), (b, b"b1".as_slice()));
        let (port, body) = recv_on_set(&mut layer);
        assert_eq!((port, body.as_slice()), (a, b"a2".as_slice()));
        let (port, body) = recv_on_set(&mut layer);
        assert_eq!((port, body.as_slice()), (b, b"b2".as_slice()));
        // Drained set: same empty-queue refusal as a port.
        let mut header = MachMsgHeader {
            bits: 0,
            size: 0,
            remote_port: MachPort(0),
            local_port: set,
            reserved: 0,
            id: 0,
        };
        assert!(matches!(
            layer.mach_msg_receive(&mut header),
            Err(DarwinError::InvalidArgument { .. })
        ));
        // Direct receive on a member still works and does not
        // rotate the set.
        send(&mut layer, a, b"a3");
        send(&mut layer, b, b"b3");
        let order_before = layer.port_rights().set_members(set.0).unwrap();
        let mut direct = MachMsgHeader {
            bits: 0,
            size: 0,
            remote_port: MachPort(0),
            local_port: a,
            reserved: 0,
            id: 0,
        };
        assert_eq!(layer.mach_msg_receive(&mut direct).unwrap(), b"a3");
        assert_eq!(
            layer.port_rights().set_members(set.0).unwrap(),
            order_before
        );
    }

    #[test]
    fn probe_kevent_machport_reports_set_readiness() {
        // EVFILT_MACHPORT on a set ident fires with the members'
        // queued count together; the receive that follows is
        // the rotating routine probed above.
        let mut layer = DarwinLayer::new();
        let a = layer.mach_port_allocate().unwrap();
        let b = layer.mach_port_allocate().unwrap();
        let set = layer.make_port_set().unwrap();
        layer.mach_port_move_member(a, set).unwrap();
        layer.mach_port_move_member(b, set).unwrap();
        layer
            .mach_port_insert_right(b, mach_ports::MachRight::Send)
            .unwrap();
        let kq = layer.kqueue_create();
        let change = events::Kevent::new(set.0 as u64, events::EVFILT_MACHPORT, events::EV_ADD);
        assert!(layer.kevent(kq, &[change]).unwrap().is_empty());
        let header = MachMsgHeader {
            bits: 0,
            size: 0,
            remote_port: b,
            local_port: MachPort(0),
            reserved: 0,
            id: 1,
        };
        layer.mach_msg_send_data(&header, b"x").unwrap();
        layer.mach_msg_send_data(&header, b"y").unwrap();
        let fired = layer.kevent(kq, &[]).unwrap();
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].filter, events::EVFILT_MACHPORT);
        assert_eq!(fired[0].ident, set.0 as u64);
        assert_eq!(fired[0].data, 2);
    }

    #[test]
    fn dispatch_async_host_sets_flag_and_sync_is_a_barrier() {
        let mut layer = DarwinLayer::new();
        let queue = layer.dispatch_queue_create("com.example.test").unwrap();
        assert_eq!(queue.kind, DispatchQueueKind::Serial);
        let flag = Arc::new(AtomicBool::new(false));
        let flag2 = Arc::clone(&flag);
        layer
            .dispatch_async_host(&queue, move || {
                flag2.store(true, Ordering::SeqCst);
            })
            .unwrap();
        // A sync job queued after the async job runs only after it.
        layer.dispatch_sync_host(&queue, || {}).unwrap();
        assert!(flag.load(Ordering::SeqCst));
        // Unknown queues are rejected.
        let unknown = DispatchQueue::serial("nope");
        assert!(matches!(
            layer.dispatch_async_host(&unknown, || {}),
            Err(DarwinError::InvalidArgument { .. })
        ));
    }

    #[test]
    fn sysctl_returns_fixed_test_values() {
        let layer = DarwinLayer::new();
        assert_eq!(
            layer.sysctl("hw.machine").unwrap(),
            SysctlValue::String("arm64".to_string())
        );
        assert_eq!(layer.sysctl("hw.ncpu").unwrap(), SysctlValue::Integer(8));
        assert_eq!(
            layer.sysctl("kern.osrelease").unwrap(),
            SysctlValue::String("23.0.0".to_string())
        );
        assert_eq!(
            layer.sysctlbyname("hw.model").unwrap(),
            SysctlValue::String("iPhone15,3".to_string())
        );
        assert!(matches!(
            layer.sysctl("kern.nonexistent"),
            Err(DarwinError::InvalidArgument { .. })
        ));
    }

    #[test]
    fn memorystatus_level_sysctl_reads_live() {
        let layer = DarwinLayer::new();
        // Unsampled: fully available, no shed pressure claimed.
        assert_eq!(layer.memorystatus_get_level(), 100);
        assert_eq!(
            layer.sysctl("kern.memorystatus_level").unwrap(),
            SysctlValue::Integer(100)
        );
        // A handle taken before pressure rose reads the fall
        // live through both surfaces; nothing is fork-copied.
        let guest = layer.memorystatus_level_handle();
        guest.update_from(jetsam::MemInfo {
            total_kb: 8_000_000,
            available_kb: 880_000,
        });
        assert_eq!(guest.get_level(), 11);
        assert_eq!(layer.memorystatus_get_level(), 11);
        assert_eq!(
            layer.sysctlbyname("kern.memorystatus_level").unwrap(),
            SysctlValue::Integer(11)
        );
    }

    #[test]
    fn vm_allocate_protect_deallocate_round_trip() {
        let mut layer = DarwinLayer::new();
        let addr = layer.vm_allocate(0x1000).unwrap();
        assert_ne!(addr, 0);
        unsafe {
            let p = addr as *mut u8;
            p.write_volatile(0x42);
            assert_eq!(p.read_volatile(), 0x42);
        }
        assert!(layer.vm_protect(addr, 0x1000, VM_PROT_READ).is_ok());
        assert!(layer
            .vm_protect(addr, 0x1000, VM_PROT_READ | VM_PROT_WRITE)
            .is_ok());
        assert!(layer.vm_deallocate(addr, 0x1000).is_ok());
        assert!(matches!(
            layer.vm_protect(addr, 0x1000, VM_PROT_READ),
            Err(DarwinError::InvalidArgument { .. })
        ));
        assert!(matches!(
            layer.vm_allocate(0),
            Err(DarwinError::InvalidArgument { .. })
        ));
    }

    #[test]
    fn controlled_clock_drives_gettimeofday_and_clock_gettime() {
        let mut layer = DarwinLayer::new();
        assert_eq!(layer.gettimeofday(), (0, 0));
        layer.set_time(1_700_000_000, 123_456_789);
        assert_eq!(layer.gettimeofday(), (1_700_000_000, 123_456));
        assert_eq!(
            layer.clock_gettime(CLOCK_REALTIME).unwrap(),
            (1_700_000_000, 123_456_789)
        );
        assert_eq!(
            layer.clock_gettime(CLOCK_MONOTONIC).unwrap(),
            (1_700_000_000, 123_456_789)
        );
        layer.advance_time(1, 900_000_000);
        assert_eq!(layer.gettimeofday(), (1_700_000_002, 23_456));
        assert!(matches!(
            layer.clock_gettime(99),
            Err(DarwinError::InvalidArgument { .. })
        ));
    }

    #[test]
    fn signals_host_handler_ignore_default_and_uncatchable() {
        let mut layer = DarwinLayer::new();
        let seen = Arc::new(AtomicU64::new(0));
        let seen2 = Arc::clone(&seen);
        layer.install_host_signal_handler(SIGUSR1, move |sig| {
            seen2.store(sig as u64, Ordering::SeqCst);
        });
        assert_eq!(layer.raise_signal(SIGUSR1).unwrap(), 0);
        assert_eq!(seen.load(Ordering::SeqCst), SIGUSR1 as u64);
        assert_eq!(layer.signal_count(SIGUSR1), 1);
        // Ignore: raised, counted, handler not run.
        layer.install_signal_handler(SIGUSR2, 1).unwrap();
        assert_eq!(layer.raise_signal(SIGUSR2).unwrap(), 0);
        assert_eq!(layer.signal_count(SIGUSR2), 1);
        assert_eq!(seen.load(Ordering::SeqCst), SIGUSR1 as u64);
        // Default: raised and counted, no handler.
        assert_eq!(layer.raise_signal(SIGTERM).unwrap(), 0);
        assert_eq!(layer.signal_count(SIGTERM), 1);
        // Resetting a handler goes back to default.
        layer.reset_signal_handler(SIGUSR1);
        assert_eq!(layer.raise_signal(SIGUSR1).unwrap(), 0);
        assert_eq!(layer.signal_count(SIGUSR1), 2);
        assert_eq!(seen.load(Ordering::SeqCst), SIGUSR1 as u64);
        // SIGKILL and SIGSTOP cannot be caught.
        assert!(matches!(
            layer.install_signal_handler(SIGKILL, 0x1000),
            Err(DarwinError::InvalidArgument { .. })
        ));
        assert!(matches!(
            layer.install_signal_handler(SIGSTOP, 0x1000),
            Err(DarwinError::InvalidArgument { .. })
        ));
    }

    #[test]
    fn syscalls_getpid_kill_sigaction_gettimeofday() {
        let mut layer = DarwinLayer::new();
        assert_eq!(layer.syscall(SYS_GETPID, &[]).unwrap(), GUEST_PID as u64);
        assert!(matches!(
            layer.syscall(SYS_KILL, &[99, SIGUSR1 as u64]),
            Err(DarwinError::InvalidArgument { .. })
        ));
        let seen = Arc::new(AtomicU64::new(0));
        let seen2 = Arc::clone(&seen);
        layer.install_host_signal_handler(SIGUSR1, move |sig| {
            seen2.store(sig as u64, Ordering::SeqCst);
        });
        assert_eq!(
            layer
                .syscall(SYS_KILL, &[GUEST_PID as u64, SIGUSR1 as u64])
                .unwrap(),
            0
        );
        assert_eq!(seen.load(Ordering::SeqCst), SIGUSR1 as u64);
        // sigaction through the syscall installs a handler.
        assert!(layer
            .syscall(SYS_SIGACTION, &[SIGUSR2 as u64, 1])
            .is_ok());
        assert_eq!(
            layer.syscall(SYS_KILL, &[GUEST_PID as u64, SIGUSR2 as u64]),
            Ok(0)
        );
        // gettimeofday writes the timeval into a live mapping.
        layer.set_time(1_700_000_000, 500_000_000);
        let buf = layer
            .syscall(
                SYS_MMAP,
                &[
                    0,
                    0x1000,
                    (VM_PROT_READ | VM_PROT_WRITE) as u64,
                    (MAP_PRIVATE | MAP_ANON) as u64,
                    u64::MAX,
                    0,
                ],
            )
            .unwrap();
        assert_eq!(layer.syscall(SYS_GETTIMEOFDAY, &[buf]).unwrap(), 0);
        unsafe {
            let p = buf as *const i64;
            assert_eq!(p.read_unaligned(), 1_700_000_000);
            assert_eq!(p.add(1).read_unaligned(), 500_000);
        }
        // An address outside any mapping is rejected.
        assert!(matches!(
            layer.syscall(SYS_GETTIMEOFDAY, &[0x1000]),
            Err(DarwinError::InvalidArgument { .. })
        ));
    }

    #[test]
    fn syscalls_file_table_sbrk_madvise_mincore_exec_mmap() {
        let mut layer = DarwinLayer::new();
        layer.add_guest_file("/test.txt", b"0123456789");
        // One RW mapping holds two paths, a data buffer, a stat
        // buffer, and the pipe fds array.
        let buf = layer
            .syscall(
                SYS_MMAP,
                &[
                    0,
                    0x1000,
                    (VM_PROT_READ | VM_PROT_WRITE) as u64,
                    (MAP_PRIVATE | MAP_ANON) as u64,
                    u64::MAX,
                    0,
                ],
            )
            .unwrap();
        let path = buf;
        let new_path = buf + 0x40;
        let data = buf + 0x100;
        let stat_buf = buf + 0x200;
        let fds_buf = buf + 0x300;
        unsafe {
            std::ptr::copy_nonoverlapping(
                b"/test.txt\0".as_ptr(),
                buf as *mut u8,
                10,
            );
            std::ptr::copy_nonoverlapping(
                b"/new.txt\0".as_ptr(),
                new_path as *mut u8,
                9,
            );
        }
        // open returns fd 3, the first free descriptor.
        let fd = layer
            .syscall(SYS_OPEN, &[path, files::O_RDONLY as u64, 0])
            .unwrap();
        assert_eq!(fd, 3);
        assert_eq!(layer.syscall(SYS_READ, &[fd, data, 4]).unwrap(), 4);
        assert_eq!(
            unsafe { std::slice::from_raw_parts(data as *const u8, 4) },
            b"0123"
        );
        assert_eq!(
            layer
                .syscall(SYS_LSEEK, &[fd, 0, files::SEEK_SET as u64])
                .unwrap(),
            0
        );
        assert_eq!(layer.syscall(SYS_READ, &[fd, data, 10]).unwrap(), 10);
        // fstat: size at offset 96, mode at offset 4.
        assert!(layer.syscall(SYS_FSTAT, &[fd, stat_buf]).is_ok());
        unsafe {
            assert_eq!(
                (stat_buf as *const u64).add(12).read_unaligned(),
                10
            );
            assert_eq!(
                (stat_buf as *const u16).add(2).read_unaligned(),
                0o100644u16
            );
        }
        // stat by path reports the same size.
        assert!(layer.syscall(SYS_STAT, &[path, stat_buf]).is_ok());
        unsafe {
            assert_eq!(
                (stat_buf as *const u64).add(12).read_unaligned(),
                10
            );
        }
        // dup shares the offset: after the 10-byte read the
        // offset is 10, so the alias reads EOF.
        let dup = layer.syscall(SYS_DUP, &[fd]).unwrap();
        assert_eq!(layer.syscall(SYS_READ, &[dup, data, 4]).unwrap(), 0);
        assert_eq!(layer.syscall(SYS_DUP2, &[fd, 10]).unwrap(), 10);
        // ftruncate to 4, seek back, read 4.
        assert!(layer.syscall(SYS_FTRUNCATE, &[fd, 4]).is_ok());
        assert_eq!(
            layer
                .syscall(SYS_LSEEK, &[fd, 0, files::SEEK_SET as u64])
                .unwrap(),
            0
        );
        assert_eq!(layer.syscall(SYS_READ, &[fd, data, 10]).unwrap(), 4);
        assert!(layer.syscall(SYS_FSYNC, &[fd]).is_ok());
        assert!(layer.syscall(SYS_CLOSE, &[fd]).is_ok());
        assert!(layer.syscall(SYS_CLOSE, &[dup]).is_ok());
        assert!(layer.syscall(SYS_CLOSE, &[10]).is_ok());
        assert!(layer.syscall(SYS_CLOSE, &[fd]).is_err());
        // O_CREAT makes a new file; write through the syscall,
        // then truncate it by path.
        let fd2 = layer
            .syscall(
                SYS_OPEN,
                &[
                    new_path,
                    (files::O_CREAT | files::O_RDWR) as u64,
                    0o644,
                ],
            )
            .unwrap();
        unsafe {
            std::ptr::copy_nonoverlapping(
                b"hello".as_ptr(),
                data as *mut u8,
                5,
            );
        }
        assert_eq!(layer.syscall(SYS_WRITE, &[fd2, data, 5]).unwrap(), 5);
        assert!(layer.syscall(SYS_TRUNCATE, &[new_path, 2]).is_ok());
        assert_eq!(layer.guest_file("/new.txt").unwrap(), b"he");
        assert!(layer.syscall(SYS_CLOSE, &[fd2]).is_ok());
        // pipe: write end feeds the read end.
        assert!(layer.syscall(SYS_PIPE, &[fds_buf]).is_ok());
        let (read_end, write_end) = unsafe {
            let p = fds_buf as *const i32;
            (p.read_unaligned(), p.add(1).read_unaligned())
        };
        assert_ne!(read_end, write_end);
        unsafe {
            std::ptr::copy_nonoverlapping(
                b"xyz".as_ptr(),
                data as *mut u8,
                3,
            );
        }
        assert_eq!(
            layer
                .syscall(SYS_WRITE, &[write_end as u64, data, 3])
                .unwrap(),
            3
        );
        assert_eq!(
            layer
                .syscall(SYS_READ, &[read_end as u64, data, 3])
                .unwrap(),
            3
        );
        assert_eq!(
            unsafe { std::slice::from_raw_parts(data as *const u8, 3) },
            b"xyz"
        );
        // Reading stdin returns EOF.
        assert_eq!(layer.syscall(SYS_READ, &[0, data, 4]).unwrap(), 0);
        // sbrk: the first call starts the break at HEAP_BASE.
        assert_eq!(
            layer.syscall(SYS_SBRK, &[0x1000]).unwrap(),
            guest_memory::HEAP_BASE
        );
        assert_eq!(
            layer.syscall(SYS_SBRK, &[0]).unwrap(),
            guest_memory::HEAP_BASE + 0x1000
        );
        assert_eq!(
            layer.syscall(SYS_SBRK, &[(-0x1000i64) as u64]).unwrap(),
            guest_memory::HEAP_BASE + 0x1000
        );
        assert_eq!(layer.heap_break(), guest_memory::HEAP_BASE);
        // madvise records the advice and rejects
        // unmapped addresses; mincore reports the page
        // resident and refuses no address.
        assert!(layer
            .syscall(SYS_MADVISE, &[buf, 0x1000, MADV_WILLNEED as u64])
            .is_ok());
        assert_eq!(
            layer.madvise_log(),
            &[(buf, 0x1000, MADV_WILLNEED)]
        );
        assert!(layer
            .syscall(SYS_MADVISE, &[buf, 0x1000, 99])
            .is_err());
        assert!(layer
            .syscall(SYS_MADVISE, &[0x1000, 0x1000, MADV_NORMAL as u64])
            .is_err());
        assert!(layer
            .syscall(SYS_MINCORE, &[buf, 0x1000, data])
            .is_ok());
        assert_eq!(
            unsafe { std::slice::from_raw_parts(data as *const u8, 1) },
            &[1]
        );
        // XNU refuses no address: an unmapped page
        // reads 0x80 and the call succeeds.
        assert!(layer
            .syscall(SYS_MINCORE, &[0x1000, 0x1000, data])
            .is_ok());
        assert_eq!(
            unsafe { std::slice::from_raw_parts(data as *const u8, 1) },
            &[0x80]
        );
        // An executable mapping works; W+X is still rejected.
        assert!(layer
            .syscall(
                SYS_MMAP,
                &[
                    0,
                    0x1000,
                    (VM_PROT_READ | VM_PROT_EXECUTE) as u64,
                    (MAP_PRIVATE | MAP_ANON) as u64,
                    u64::MAX,
                    0,
                ],
            )
            .is_ok());
        // exit is a GuestExit error; wait4 has no children.
        assert!(matches!(
            layer.syscall(SYS_EXIT, &[7]),
            Err(DarwinError::GuestExit(7))
        ));
        assert!(matches!(
            layer.syscall(SYS_WAIT4, &[1, 0, 0, 0]),
            Err(DarwinError::NotImplemented(_))
        ));
    }

    #[test]
    fn syscall_pipe2_dup3_fcntl_round_trip() {
        // Round 22 probe: the Darwin 27 pipe2/dup3 pair the
        // iOS 27 SDK's wakeup setup calls, through the
        // syscall dispatch a guest actually reaches.
        let mut layer = DarwinLayer::new();
        let buf = layer
            .syscall(
                SYS_MMAP,
                &[
                    0,
                    0x1000,
                    (VM_PROT_READ | VM_PROT_WRITE) as u64,
                    (MAP_PRIVATE | MAP_ANON) as u64,
                    u64::MAX,
                    0,
                ],
            )
            .unwrap();
        let fds_buf = buf + 0x300;
        let data = buf + 0x100;
        let errno_of = |result: Result<u64, DarwinError>| match result {
            Err(DarwinError::SystemCall { errno, .. }) => errno,
            other => panic!("expected an errno error, got {other:?}"),
        };
        // Unknown flag bits are EINVAL and allocate nothing.
        assert_eq!(
            errno_of(layer.syscall(SYS_PIPE2, &[fds_buf, files::O_APPEND as u64])),
            files::EINVAL
        );
        // pipe2(O_CLOEXEC|O_NONBLOCK): the wakeup pair.
        let flags = (files::O_CLOEXEC | files::O_NONBLOCK) as u64;
        assert!(layer.syscall(SYS_PIPE2, &[fds_buf, flags]).is_ok());
        let (read_end, write_end) = unsafe {
            let p = fds_buf as *const i32;
            (p.read_unaligned(), p.add(1).read_unaligned())
        };
        // Empty nonblocking read: EAGAIN, not 0 and not a wait.
        assert_eq!(
            errno_of(layer.syscall(SYS_READ, &[read_end as u64, data, 1])),
            files::EAGAIN
        );
        unsafe {
            std::ptr::copy_nonoverlapping(b"w".as_ptr(), data as *mut u8, 1);
        }
        assert_eq!(
            layer.syscall(SYS_WRITE, &[write_end as u64, data, 1]).unwrap(),
            1
        );
        assert_eq!(
            layer.syscall(SYS_READ, &[read_end as u64, data, 1]).unwrap(),
            1
        );
        // The close-on-exec bit pipe2 set is visible via fcntl.
        assert_eq!(
            layer
                .syscall(
                    SYS_FCNTL,
                    &[read_end as u64, files::F_GETFD as u64, 0]
                )
                .unwrap(),
            files::FD_CLOEXEC as u64
        );
        // dup3 validation: from == to and bad flags are EINVAL.
        assert_eq!(
            errno_of(layer.syscall(
                SYS_DUP3,
                &[read_end as u64, read_end as u64, 0]
            )),
            files::EINVAL
        );
        assert_eq!(
            errno_of(layer.syscall(
                SYS_DUP3,
                &[read_end as u64, 20, files::O_NONBLOCK as u64]
            )),
            files::EINVAL
        );
        // Watch the write end, then replace it with the read
        // end through dup3: the watch drops with the replaced
        // descriptor, and the pipe loses its only writer.
        let kq = layer.kqueue_create();
        layer
            .kevent(
                kq,
                &[events::Kevent::new(
                    write_end as u64,
                    events::EVFILT_WRITE,
                    events::EV_ADD,
                )],
            )
            .unwrap();
        assert_eq!(
            layer
                .syscall(
                    SYS_DUP3,
                    &[read_end as u64, write_end as u64, files::O_CLOEXEC as u64]
                )
                .unwrap(),
            write_end as u64
        );
        assert!(
            layer.kevent(kq, &[]).unwrap().is_empty(),
            "the replaced descriptor's watch must be gone"
        );
        assert_eq!(
            layer
                .syscall(
                    SYS_FCNTL,
                    &[write_end as u64, files::F_GETFD as u64, 0]
                )
                .unwrap(),
            files::FD_CLOEXEC as u64
        );
        // No writer remains: the read end is at EOF.
        assert_eq!(
            layer.syscall(SYS_READ, &[read_end as u64, data, 1]).unwrap(),
            0
        );
        assert!(layer.syscall(SYS_CLOSE, &[read_end as u64]).is_ok());
        assert!(layer.syscall(SYS_CLOSE, &[write_end as u64]).is_ok());
    }

    #[test]
    fn dispatch_once_runs_only_once() {
        let mut layer = DarwinLayer::new();
        let count = Arc::new(AtomicU64::new(0));
        let c1 = Arc::clone(&count);
        assert!(layer.dispatch_once(1, move || {
            c1.fetch_add(1, Ordering::SeqCst);
        }));
        let c2 = Arc::clone(&count);
        assert!(!layer.dispatch_once(1, move || {
            c2.fetch_add(1, Ordering::SeqCst);
        }));
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let c3 = Arc::clone(&count);
        assert!(layer.dispatch_once(2, move || {
            c3.fetch_add(1, Ordering::SeqCst);
        }));
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn dispatch_after_host_runs_after_delay() {
        let mut layer = DarwinLayer::new();
        let queue = layer.dispatch_queue_create("com.example.after").unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        let flag2 = Arc::clone(&flag);
        let start = Instant::now();
        layer
            .dispatch_after_host(&queue, 20, move || {
                flag2.store(true, Ordering::SeqCst);
            })
            .unwrap();
        layer.dispatch_sync_host(&queue, || {}).unwrap();
        // The sync barrier only waits for the after job if it was
        // already queued, so poll for the flag with a bound.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !flag.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(flag.load(Ordering::SeqCst));
        assert!(start.elapsed() >= Duration::from_millis(20));
    }

    #[test]
    fn concurrent_queue_runs_two_host_jobs() {
        let mut layer = DarwinLayer::new();
        let queue = layer
            .dispatch_queue_create_with_kind("com.example.conc", DispatchQueueKind::Concurrent)
            .unwrap();
        let count = Arc::new(AtomicU64::new(0));
        for _ in 0..2 {
            let c = Arc::clone(&count);
            layer
                .dispatch_async_host(&queue, move || {
                    c.fetch_add(1, Ordering::SeqCst);
                })
                .unwrap();
        }
        layer.dispatch_sync_host(&queue, || {}).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while count.load(Ordering::SeqCst) < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    /// Guest thread, dispatch, and integration proofs. AArch64 only.
    #[cfg(target_arch = "aarch64")]
    mod guest_threads {
        use super::*;
        use guest_memory::RealMapping;
        use test_fixtures::{movz, str_u64, RET};

        fn exec_mapping(code: &[u8]) -> RealMapping {
            RealMapping::new_exec(code).unwrap()
        }

        fn code_bytes(words: &[u32]) -> Vec<u8> {
            let mut out = Vec::new();
            for w in words {
                out.extend_from_slice(&w.to_le_bytes());
            }
            out
        }

        #[test]
        fn guest_signal_handler_adds_signum_returns_42() {
            // add x0, x0, #12; ret — the handler receives the
            // signal number in x0, so SIGUSR1 (30) + 12 = 42.
            let code = code_bytes(&[0x9100_3000, RET]);
            let exec = exec_mapping(&code);
            let mut layer = DarwinLayer::new();
            layer
                .install_signal_handler(SIGUSR1, exec.as_ptr() as u64)
                .unwrap();
            assert_eq!(layer.raise_signal(SIGUSR1).unwrap(), 42);
            assert_eq!(layer.signal_count(SIGUSR1), 1);
            drop(exec);
        }

        #[test]
        fn guest_signal_handler_constant_returns_42() {
            // mov x0, #42; ret
            let code = code_bytes(&[movz(0, 42), RET]);
            let exec = exec_mapping(&code);
            let mut layer = DarwinLayer::new();
            layer
                .install_signal_handler(SIGTERM, exec.as_ptr() as u64)
                .unwrap();
            // Delivered through the kill syscall path.
            assert_eq!(
                layer
                    .syscall(SYS_KILL, &[GUEST_PID as u64, SIGTERM as u64])
                    .unwrap(),
                42
            );
            drop(exec);
        }

        #[test]
        fn guest_function_on_second_thread_returns_42() {
            // mov x0, #42; ret
            let code = code_bytes(&[movz(0, 42), RET]);
            let exec = exec_mapping(&code);
            let mut layer = DarwinLayer::new();
            let id = layer
                .pthread_create(None, exec.as_ptr() as u64, 0)
                .unwrap();
            assert_eq!(layer.pthread_join(id).unwrap(), 42);
            drop(exec);
        }

        #[test]
        fn guest_thread_receives_its_argument() {
            // add x0, x0, #1; ret
            let code = code_bytes(&[0x9100_0400, RET]);
            let exec = exec_mapping(&code);
            let mut layer = DarwinLayer::new();
            let id = layer
                .pthread_create(None, exec.as_ptr() as u64, 41)
                .unwrap();
            assert_eq!(layer.pthread_join(id).unwrap(), 42);
            drop(exec);
        }

        #[test]
        fn dispatch_sync_guest_block_returns_42() {
            let code = code_bytes(&[movz(0, 42), RET]);
            let exec = exec_mapping(&code);
            let mut layer = DarwinLayer::new();
            let queue = layer.dispatch_queue_create("com.example.sync").unwrap();
            assert_eq!(
                layer.dispatch_sync(&queue, exec.as_ptr() as u64, 0).unwrap(),
                42
            );
            drop(exec);
        }

        #[test]
        fn dispatch_async_guest_block_writes_shared_slot() {
            // mov x1, #21; str x1, [x0]; mov x0, #21; ret
            let code = code_bytes(&[movz(1, 21), str_u64(1, 0, 0), movz(0, 21), RET]);
            let exec = exec_mapping(&code);
            let slot = RealMapping::new_with_prot(
                &[0u8; 8],
                PROT_READ | PROT_WRITE,
            )
            .unwrap();
            let slot_addr = slot.as_ptr() as u64;
            let mut layer = DarwinLayer::new();
            let queue = layer.dispatch_queue_create("com.example.async").unwrap();
            layer
                .dispatch_async_arg(&queue, exec.as_ptr() as u64, slot_addr)
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let v = unsafe { std::ptr::read_volatile(slot_addr as *const u64) };
                if v == 21 {
                    break;
                }
                assert!(Instant::now() < deadline, "dispatch block never ran");
                std::thread::sleep(Duration::from_millis(5));
            }
            drop(slot);
            drop(exec);
        }

        /// Milestone 5 integration proof: dispatch_async runs a
        /// guest block on another thread, the block writes 21 to a
        /// shared slot, and Foundation sums an NSArray of three
        /// NSNumbers (7 + 7 + 7 = 21). 21 + 21 = 42.
        #[test]
        fn integration_dispatch_plus_foundation_returns_42() {
            use foundation::FoundationRuntime;

            let code = code_bytes(&[movz(1, 21), str_u64(1, 0, 0), movz(0, 21), RET]);
            let exec = exec_mapping(&code);
            let slot = RealMapping::new_with_prot(
                &[0u8; 8],
                PROT_READ | PROT_WRITE,
            )
            .unwrap();
            let slot_addr = slot.as_ptr() as u64;
            let mut layer = DarwinLayer::new();
            let queue = layer.dispatch_queue_create("com.example.integration").unwrap();
            layer
                .dispatch_async_arg(&queue, exec.as_ptr() as u64, slot_addr)
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            let dispatch_value = loop {
                let v = unsafe { std::ptr::read_volatile(slot_addr as *const u64) };
                if v == 21 {
                    break v;
                }
                assert!(Instant::now() < deadline, "dispatch block never ran");
                std::thread::sleep(Duration::from_millis(5));
            };
            let mut foundation = FoundationRuntime::new();
            let numbers: Vec<foundation::ObjectId> = [7i64, 7, 7]
                .iter()
                .map(|v| foundation.nsnumber_int(*v))
                .collect();
            let array = foundation.nsarray(&numbers);
            let foundation_sum = foundation.array_sum_ints(array).unwrap();
            assert_eq!(foundation_sum, 21);
            assert_eq!(dispatch_value + foundation_sum as u64, 42);
            drop(slot);
            drop(exec);
        }
    }

    #[test]
    fn xpc_connection_through_the_layer() {
        let mut layer = DarwinLayer::new();
        layer
            .xpc_register_service(
                "com.spyboy.echo",
                Box::new(|msg: &xpc::XpcMessage| {
                    Ok(xpc::XpcMessage::from_u64(
                        "reply",
                        msg.u64_payload().unwrap_or(0) * 2,
                    ))
                }),
            )
            .unwrap();
        let mut conn = layer.xpc_connect("com.spyboy.echo");
        assert!(matches!(
            conn.send(&xpc::XpcMessage::from_u64("ping", 21)),
            Err(DarwinError::ConnectionClosed)
        ));
        conn.connect().unwrap();
        let reply = conn
            .send(&xpc::XpcMessage::from_u64("ping", 21))
            .unwrap();
        assert_eq!(reply.u64_payload(), Some(42));
    }

    #[test]
    fn launchd_services_through_the_layer() {
        let mut layer = DarwinLayer::new();
        layer
            .launchd_register(launchd::LaunchdService::new(
                "com.spyboy.helper",
                "/usr/libexec/helper",
            ))
            .unwrap();
        let found = layer.launchd_lookup("com.spyboy.helper").unwrap();
        assert_eq!(found.program_arguments, vec!["/usr/libexec/helper"]);
        assert_eq!(layer.launchd_service_names(), vec!["com.spyboy.helper"]);
        assert!(matches!(
            layer.launchd_lookup("com.spyboy.missing"),
            Err(DarwinError::UnknownService(_))
        ));
    }

    #[test]
    fn launchd_extension_endpoints_through_the_layer() {
        // The layer wires endpoint minting into its Mach
        // port registry: a manager ask (routine 712) mints
        // a port holding receive + send rights there, a
        // plain ask and a by-handle ask (1009) stay
        // portless.
        let mut layer = DarwinLayer::new();
        layer
            .launchd_register_extension(
                launchd::ExtensionJob::new("com.spyboy.wallpaper", 4242, 77)
                    .service(launchd::ExtensionService::new(
                        "com.spyboy.wallpaper.service",
                    ))
                    .event_stream("com.spyboy.wallpaper.events"),
            )
            .unwrap();
        let plain = launchd::JobAsker::plain(200);
        let answer = layer.launchd_job_attributes_by_pid(4242, &plain).unwrap();
        assert_eq!(answer.endpoints.len(), 2);
        assert!(answer.endpoints.iter().all(|e| e.port.is_none()));
        assert_eq!(layer.port_rights().port_count(), 0);

        let manager = launchd::JobAsker::manager(100, launchd::DEFAULT_MANAGED_BY);
        let answer = layer.launchd_job_attributes_by_pid(4242, &manager).unwrap();
        let port = answer.endpoints[0].port.expect("manager gets a port");
        let rights = layer.port_rights().rights(port).unwrap();
        assert_eq!(rights.get(&mach_ports::MachRight::Receive), Some(&1));
        assert_eq!(rights.get(&mach_ports::MachRight::Send), Some(&1));
        assert!(answer.endpoints[1].event);
        assert!(answer.endpoints[1].port.is_some());

        let answer = layer.launchd_job_attributes_by_handle(77).unwrap();
        assert!(answer.endpoints.iter().all(|e| e.port.is_none()));

        layer
            .launchd_set_service_active("com.spyboy.wallpaper", "com.spyboy.wallpaper.service", false)
            .unwrap();
        let answer = layer.launchd_job_attributes_by_handle(77).unwrap();
        assert!(!answer.endpoints[0].active);

        layer.launchd_remove_extension("com.spyboy.wallpaper").unwrap();
        assert!(!layer.port_rights().is_allocated(port));
    }

    #[test]
    fn dispatch_source_timer_through_the_layer() {
        let mut layer = DarwinLayer::new();
        let id = layer.dispatch_source_timer_create(100);
        assert_eq!(layer.dispatch_source_timer_advance(id, 50).unwrap(), vec![]);
        assert_eq!(
            layer.dispatch_source_timer_advance(id, 250).unwrap(),
            vec![100, 200]
        );
        layer.dispatch_source_timer_cancel(id).unwrap();
        assert!(layer
            .dispatch_source_timer_advance(id, 10_000)
            .unwrap()
            .is_empty());
        assert!(matches!(
            layer.dispatch_source_timer_advance(999, 100),
            Err(DarwinError::InvalidArgument { .. })
        ));
    }

    #[test]
    fn dispatch_source_fd_through_the_layer() {
        let mut fds = [0 as i32; 2];
        let ret = unsafe { libc::pipe(fds.as_mut_ptr()) };
        assert_eq!(ret, 0);
        let mut layer = DarwinLayer::new();
        let id = layer.dispatch_source_fd_create(fds[0]);
        assert!(!layer.dispatch_source_fd_poll(id, 0).unwrap());
        let written =
            unsafe { libc::write(fds[1], b"42".as_ptr() as *const libc::c_void, 2) };
        assert_eq!(written, 2);
        assert!(layer.dispatch_source_fd_poll(id, 0).unwrap());
        layer.dispatch_source_fd_cancel(id).unwrap();
        assert!(!layer.dispatch_source_fd_poll(id, 0).unwrap());
        unsafe {
            libc::close(fds[0]);
            libc::close(fds[1]);
        }
    }
}
