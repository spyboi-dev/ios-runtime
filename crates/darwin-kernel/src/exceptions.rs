//! Mach exception ports and `host_info` / `task_info`.
//!
//! A task registers an exception port for an exception type; when
//! the exception is raised, the handler receives the exception
//! code and subcode (the two `code[]` words of
//! `exception_raise`). A guest handler runs through the trampoline
//! with code in x0 and subcode in x1 and returns 0 for handled,
//! anything else for forward. A host handler is a closure, used by
//! tests on x86_64 where guest code cannot run. There is no kernel
//! here: the port is a registry, not IPC.
//!
//! Per-thread ports (`thread_set_exception_ports` shape) sit in
//! front of the task-level registry: a raise goes to the faulting
//! thread's port first, falls back to the task handler on
//! `Forward`, and is fatal when nobody resumes it. A thread port
//! with no host handler queues the raise record (bounded per
//! port) for a later reply, the way a Mach exception port queues
//! `exception_raise` messages; a full queue refuses the raise and
//! the fault stays fatal. Guest MIG dispatch and the fault-path
//! hookup that would feed real faults in here are not wired yet.

#[cfg(target_arch = "aarch64")]
use super::memory_error_to_darwin;
use super::DarwinError;
#[cfg(target_arch = "aarch64")]
use guest_memory::RealMapping;
#[cfg(target_arch = "aarch64")]
use native_executor::{enter_guest, GuestState};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

/// Mach exception types, with the Darwin `EXC_*` numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExceptionType {
    BadAccess,
    BadInstruction,
    Arithmetic,
    Emulation,
    Software,
    Breakpoint,
    Syscall,
    MachSyscall,
    Crash,
    Resource,
    Guard,
}

impl ExceptionType {
    pub const fn code(self) -> i32 {
        match self {
            ExceptionType::BadAccess => 1,
            ExceptionType::BadInstruction => 2,
            ExceptionType::Arithmetic => 3,
            ExceptionType::Emulation => 4,
            ExceptionType::Software => 5,
            ExceptionType::Breakpoint => 6,
            ExceptionType::Syscall => 7,
            ExceptionType::MachSyscall => 8,
            ExceptionType::Crash => 10,
            ExceptionType::Resource => 11,
            ExceptionType::Guard => 12,
        }
    }

    /// Every exception type this registry supports, in `EXC_*`
    /// order. Note there is no `EXC_*` 9 in Darwin's numbering.
    pub const ALL: [ExceptionType; 11] = [
        ExceptionType::BadAccess,
        ExceptionType::BadInstruction,
        ExceptionType::Arithmetic,
        ExceptionType::Emulation,
        ExceptionType::Software,
        ExceptionType::Breakpoint,
        ExceptionType::Syscall,
        ExceptionType::MachSyscall,
        ExceptionType::Crash,
        ExceptionType::Resource,
        ExceptionType::Guard,
    ];

    /// The type for a Darwin `EXC_*` number, if supported.
    pub fn from_code(code: i32) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.code() == code)
    }

    /// This type's bit in an exception mask: `1 << EXC_*`, the
    /// `EXC_MASK_*` shape (`EXC_MASK_BAD_ACCESS` is `1 << 1`).
    pub fn mask(self) -> u32 {
        1u32 << self.code()
    }
}

/// Mask with every supported type's bit set. Bits outside this
/// are invalid in a set/get mask.
pub const EXC_MASK_ALL: u32 = {
    let mut mask = 0u32;
    let mut i = 0;
    while i < ExceptionType::ALL.len() {
        mask |= 1u32 << ExceptionType::ALL[i].code();
        i += 1;
    }
    mask
};

/// `EXCEPTION_DEFAULT`: the only behavior accepted. The state
/// behaviors (`EXCEPTION_STATE`, `EXCEPTION_STATE_IDENTITY`)
/// need thread-state capture this registry does not do, so they
/// are refused, not silently downgraded.
pub const EXCEPTION_DEFAULT: i32 = 1;
/// `EXCEPTION_STATE`, refused (see [`EXCEPTION_DEFAULT`]).
pub const EXCEPTION_STATE: i32 = 2;
/// `EXCEPTION_STATE_IDENTITY`, refused (see [`EXCEPTION_DEFAULT`]).
pub const EXCEPTION_STATE_IDENTITY: i32 = 3;

/// `KERN_INVALID_ARGUMENT`, the `kern_return_t` for every refusal
/// in the thread-port API.
pub const KERN_INVALID_ARGUMENT: i32 = 4;

/// Default bound on queued raise records per exception port
/// (`MACH_PORT_QLIMIT_DEFAULT`).
pub const DEFAULT_EXCEPTION_QUEUE_LIMIT: usize = 5;

/// `EXC_BAD_ACCESS` code word for an unmapped address
/// (`KERN_INVALID_ADDRESS`).
pub const BAD_ACCESS_INVALID_ADDRESS: i64 = 1;
/// `EXC_BAD_ACCESS` code word for a protection failure
/// (`KERN_PROTECTION_FAILURE`).
pub const BAD_ACCESS_PROTECTION_FAILURE: i64 = 2;

/// What a raised exception carries: its type and the two code
/// words, as the raiser supplied them. On the thread-port path
/// an `EXC_BAD_ACCESS` raise carries code 1 (invalid address) or
/// 2 (protection failure) with the fault address as subcode, and
/// the task handler sees those same words when a thread handler
/// forwards; for `EXC_SOFTWARE`, code is the signal number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExceptionInfo {
    pub exc_type: ExceptionType,
    pub code: i64,
    pub subcode: i64,
}

impl ExceptionInfo {
    pub fn new(exc_type: ExceptionType, code: i64, subcode: i64) -> Self {
        Self {
            exc_type,
            code,
            subcode,
        }
    }
}

/// What the handler tells the raiser: the exception was handled,
/// or it should be forwarded to the next handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionDisposition {
    Handled,
    Forward,
}

/// A handler for one exception type: a guest function address, or
/// a host closure.
pub enum ExceptionHandler {
    Guest(u64),
    Host(Arc<dyn Fn(&ExceptionInfo) -> ExceptionDisposition + Send + Sync>),
}

impl std::fmt::Debug for ExceptionHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExceptionHandler::Guest(addr) => write!(f, "Guest(0x{addr:x})"),
            ExceptionHandler::Host(_) => write!(f, "Host(<closure>)"),
        }
    }
}

/// A refusal from the thread exception-port API. Every variant
/// is `KERN_INVALID_ARGUMENT` in Mach terms; the variant says
/// which argument was refused. Nothing here panics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExceptionPortError {
    /// Mask bits outside [`EXC_MASK_ALL`].
    InvalidMask { mask: u32 },
    /// A behavior other than [`EXCEPTION_DEFAULT`].
    InvalidBehavior { behavior: i32 },
    /// The thread id was never registered (or already removed).
    UnknownThread { thread_id: u64 },
    /// An `EXC_BAD_ACCESS` raise whose code word is neither
    /// [`BAD_ACCESS_INVALID_ADDRESS`] nor
    /// [`BAD_ACCESS_PROTECTION_FAILURE`].
    InvalidBadAccessCode { code: i64 },
    /// Port 0 where a real port is required (queue-limit calls).
    InvalidPort { port: u32 },
}

impl ExceptionPortError {
    /// The `kern_return_t` a guest would see for this refusal.
    pub fn kern_return(&self) -> i32 {
        KERN_INVALID_ARGUMENT
    }
}

impl std::fmt::Display for ExceptionPortError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidMask { mask } => {
                write!(
                    f,
                    "invalid exception mask 0x{mask:x} (KERN_INVALID_ARGUMENT)"
                )
            }
            Self::InvalidBehavior { behavior } => {
                write!(
                    f,
                    "unsupported exception behavior {behavior} (KERN_INVALID_ARGUMENT)"
                )
            }
            Self::UnknownThread { thread_id } => {
                write!(f, "unknown thread {thread_id} (KERN_INVALID_ARGUMENT)")
            }
            Self::InvalidBadAccessCode { code } => {
                write!(
                    f,
                    "invalid EXC_BAD_ACCESS code {code} (KERN_INVALID_ARGUMENT)"
                )
            }
            Self::InvalidPort { port } => {
                write!(f, "invalid exception port {port} (KERN_INVALID_ARGUMENT)")
            }
        }
    }
}

impl std::error::Error for ExceptionPortError {}

/// One handler as `thread_get_exception_ports` reports it: the
/// mask of types routed to this port (only the masked-in types
/// the caller asked about), the port, and the behavior/flavor
/// recorded at set time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadExceptionPort {
    pub mask: u32,
    pub port: u32,
    pub behavior: i32,
    pub flavor: i32,
}

/// What a thread-port handler tells the raiser. `Resume` is the
/// Mach reply that lets the faulting thread continue; `Forward`
/// passes the exception to the task handler; `Fatal` ends it —
/// no fallback runs after `Fatal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadExceptionDisposition {
    Resume,
    Forward,
    Fatal,
}

/// One raised exception, as delivered to a thread port: the
/// `exception_raise` payload. For `EXC_BAD_ACCESS`, `code` is
/// [`BAD_ACCESS_INVALID_ADDRESS`] or
/// [`BAD_ACCESS_PROTECTION_FAILURE`] and `subcode` is the fault
/// address. `behavior`/`flavor` are filled in from the matched
/// thread port at raise time (default/0 when only the task
/// handler matches).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RaiseRecord {
    pub thread_id: u64,
    pub task_id: u64,
    pub exc_type: ExceptionType,
    pub code: i64,
    pub subcode: i64,
    pub behavior: i32,
    pub flavor: i32,
}

impl RaiseRecord {
    pub fn new(
        thread_id: u64,
        task_id: u64,
        exc_type: ExceptionType,
        code: i64,
        subcode: i64,
    ) -> Self {
        Self {
            thread_id,
            task_id,
            exc_type,
            code,
            subcode,
            behavior: EXCEPTION_DEFAULT,
            flavor: 0,
        }
    }

    /// An `EXC_BAD_ACCESS` raise: `protection` picks the code
    /// word, `fault_address` is the subcode.
    pub fn bad_access(thread_id: u64, task_id: u64, protection: bool, fault_address: u64) -> Self {
        Self::new(
            thread_id,
            task_id,
            ExceptionType::BadAccess,
            if protection {
                BAD_ACCESS_PROTECTION_FAILURE
            } else {
                BAD_ACCESS_INVALID_ADDRESS
            },
            fault_address as i64,
        )
    }

    fn info(&self) -> ExceptionInfo {
        ExceptionInfo::new(self.exc_type, self.code, self.subcode)
    }
}

/// Why a raise ended fatally instead of resuming the thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FatalReason {
    /// No thread port and no task handler for the type: the
    /// default action.
    NoHandler,
    /// Every handler that saw it forwarded, and no handler was
    /// left.
    Forwarded,
    /// A handler answered `Fatal`.
    HandlerFatal,
    /// The port's pending queue was at its limit, so the raise
    /// was refused before any handler saw it.
    QueueFull { port: u32, limit: usize },
}

/// How a thread raise ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RaiseOutcome {
    /// A handler resumed the faulting thread.
    Resume,
    /// Queued on a port with no host handler; the faulting
    /// thread waits for a reply (`reply_to_pending`).
    Pending { port: u32 },
    /// Nobody resumed it; the fault is fatal.
    Fatal(FatalReason),
}

/// One thread's registered port for one exception type. The host
/// handler, when present, answers synchronously; without one the
/// raise queues on the port.
struct ThreadPortEntry {
    port: u32,
    behavior: i32,
    flavor: i32,
    handler: Option<Arc<dyn Fn(&RaiseRecord) -> ThreadExceptionDisposition + Send + Sync>>,
}

/// The exception-port registry: one task handler per exception
/// type, per-thread ports in front of them, bounded pending
/// queues per port, plus a count of how many times each type was
/// raised.
#[derive(Default)]
pub struct ExceptionPortRegistry {
    handlers: HashMap<ExceptionType, ExceptionHandler>,
    counts: HashMap<ExceptionType, u64>,
    known_threads: HashSet<u64>,
    thread_ports: HashMap<u64, HashMap<ExceptionType, ThreadPortEntry>>,
    queues: HashMap<u32, VecDeque<RaiseRecord>>,
    queue_limits: HashMap<u32, usize>,
}

impl ExceptionPortRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a handler for `exc_type`, replacing any previous
    /// one. `task_set_exception_ports` in Mach terms.
    pub fn set_port(&mut self, exc_type: ExceptionType, handler: ExceptionHandler) {
        self.handlers.insert(exc_type, handler);
    }

    /// Install a host closure as the handler. This is how
    /// host-side tests observe exceptions on x86_64, where guest
    /// code cannot run.
    pub fn install_host_handler<F>(&mut self, exc_type: ExceptionType, handler: F)
    where
        F: Fn(&ExceptionInfo) -> ExceptionDisposition + Send + Sync + 'static,
    {
        self.handlers
            .insert(exc_type, ExceptionHandler::Host(Arc::new(handler)));
    }

    /// Remove the handler for `exc_type`.
    pub fn remove_port(&mut self, exc_type: ExceptionType) {
        self.handlers.remove(&exc_type);
    }

    /// How many times `exc_type` has been raised.
    pub fn count(&self, exc_type: ExceptionType) -> u64 {
        self.counts.get(&exc_type).copied().unwrap_or(0)
    }

    /// Raise an exception. With no handler registered the default
    /// action applies and the result is `None`. A host handler
    /// runs on the calling thread; a guest handler runs through
    /// the trampoline with code in x0 and subcode in x1, and its
    /// return value is the disposition (0 handled). ARM64 only
    /// for guest handlers.
    pub fn raise(
        &mut self,
        info: ExceptionInfo,
    ) -> Result<Option<ExceptionDisposition>, DarwinError> {
        *self.counts.entry(info.exc_type).or_insert(0) += 1;
        self.invoke_task_handler(&info)
    }

    /// Run the task handler for `info` without counting the
    /// raise. `None` means no task handler is registered.
    fn invoke_task_handler(
        &self,
        info: &ExceptionInfo,
    ) -> Result<Option<ExceptionDisposition>, DarwinError> {
        match self.handlers.get(&info.exc_type) {
            None => Ok(None),
            Some(ExceptionHandler::Host(handler)) => Ok(Some(handler(info))),
            Some(ExceptionHandler::Guest(addr)) => {
                let addr = *addr;
                #[cfg(not(target_arch = "aarch64"))]
                {
                    let _ = addr;
                    Err(super::unimplemented("guest execution needs an ARM64 host"))
                }
                #[cfg(target_arch = "aarch64")]
                {
                    let stack = RealMapping::new_stack(super::DEFAULT_THREAD_STACK_SIZE)
                        .map_err(memory_error_to_darwin)?;
                    let top = stack.as_ptr() as u64 + stack.len() as u64;
                    let mut state = GuestState {
                        regs: [0; 31],
                        sp: top,
                        pc: addr,
                        tpidrro_el0: 0,
                        vregs: [0; 8],
                    };
                    state.set_x(0, info.code as u64);
                    state.set_x(1, info.subcode as u64);
                    let ret = enter_guest(&mut state).map_err(|_| DarwinError::SystemCall {
                        call: "exception handler",
                        errno: -1,
                    })?;
                    drop(stack);
                    Ok(Some(if ret == 0 {
                        ExceptionDisposition::Handled
                    } else {
                        ExceptionDisposition::Forward
                    }))
                }
            }
        }
    }

    // -------------------------------------------------- thread ports

    /// Mark a thread id as existing. Thread-port calls for an
    /// unregistered id are refused `UnknownThread`; the process
    /// layer registers ids as guest threads are created.
    pub fn register_thread(&mut self, thread_id: u64) {
        self.known_threads.insert(thread_id);
    }

    /// Forget a thread and every port it registered. Queued
    /// records on its ports stay queued: the port outlives the
    /// thread registration, as a Mach port outlives a thread.
    pub fn unregister_thread(&mut self, thread_id: u64) {
        self.known_threads.remove(&thread_id);
        self.thread_ports.remove(&thread_id);
    }

    fn check_thread(&self, thread_id: u64) -> Result<(), ExceptionPortError> {
        if self.known_threads.contains(&thread_id) {
            Ok(())
        } else {
            Err(ExceptionPortError::UnknownThread { thread_id })
        }
    }

    fn check_mask_behavior(mask: u32, behavior: i32) -> Result<(), ExceptionPortError> {
        if mask & !EXC_MASK_ALL != 0 {
            return Err(ExceptionPortError::InvalidMask { mask });
        }
        if behavior != EXCEPTION_DEFAULT {
            return Err(ExceptionPortError::InvalidBehavior { behavior });
        }
        Ok(())
    }

    /// `thread_set_exception_ports`: route every type in `mask`
    /// to `port` for this thread, replacing what those types had.
    /// Port 0 clears the masked types; an empty mask clears every
    /// type the thread had. Only [`EXCEPTION_DEFAULT`] behavior
    /// is accepted; `flavor` is recorded as given. There is no
    /// port-rights model yet, so a port name is taken at face
    /// value — the send-right/reply-queue check belongs to the
    /// MIG wiring.
    pub fn set_thread_exception_ports(
        &mut self,
        thread_id: u64,
        mask: u32,
        port: u32,
        behavior: i32,
        flavor: i32,
    ) -> Result<(), ExceptionPortError> {
        self.set_thread_ports(thread_id, mask, port, behavior, flavor, None)
    }

    /// [`Self::set_thread_exception_ports`] with a host closure
    /// answering raises synchronously. This is how host-side
    /// tests observe thread exceptions where guest code cannot
    /// run; a port set without one queues its raises instead.
    pub fn install_thread_host_handler<F>(
        &mut self,
        thread_id: u64,
        mask: u32,
        port: u32,
        behavior: i32,
        flavor: i32,
        handler: F,
    ) -> Result<(), ExceptionPortError>
    where
        F: Fn(&RaiseRecord) -> ThreadExceptionDisposition + Send + Sync + 'static,
    {
        self.set_thread_ports(
            thread_id,
            mask,
            port,
            behavior,
            flavor,
            Some(Arc::new(handler)),
        )
    }

    fn set_thread_ports(
        &mut self,
        thread_id: u64,
        mask: u32,
        port: u32,
        behavior: i32,
        flavor: i32,
        handler: Option<Arc<dyn Fn(&RaiseRecord) -> ThreadExceptionDisposition + Send + Sync>>,
    ) -> Result<(), ExceptionPortError> {
        self.check_thread(thread_id)?;
        Self::check_mask_behavior(mask, behavior)?;
        if mask == 0 {
            self.thread_ports.remove(&thread_id);
            return Ok(());
        }
        let ports = self.thread_ports.entry(thread_id).or_default();
        for exc_type in ExceptionType::ALL {
            if mask & exc_type.mask() == 0 {
                continue;
            }
            if port == 0 {
                ports.remove(&exc_type);
            } else {
                ports.insert(
                    exc_type,
                    ThreadPortEntry {
                        port,
                        behavior,
                        flavor,
                        handler: handler.clone(),
                    },
                );
            }
        }
        Ok(())
    }

    /// `thread_get_exception_ports`: the thread's handlers for
    /// the types in `mask`, grouped by port/behavior/flavor.
    /// Types outside `mask` and types with no port are absent —
    /// never reported as port-0 entries.
    pub fn get_thread_exception_ports(
        &self,
        thread_id: u64,
        mask: u32,
    ) -> Result<Vec<ThreadExceptionPort>, ExceptionPortError> {
        self.check_thread(thread_id)?;
        if mask & !EXC_MASK_ALL != 0 {
            return Err(ExceptionPortError::InvalidMask { mask });
        }
        let mut out: Vec<ThreadExceptionPort> = Vec::new();
        if let Some(ports) = self.thread_ports.get(&thread_id) {
            for exc_type in ExceptionType::ALL {
                if mask & exc_type.mask() == 0 {
                    continue;
                }
                let Some(entry) = ports.get(&exc_type) else {
                    continue;
                };
                match out.iter_mut().find(|p| {
                    p.port == entry.port && p.behavior == entry.behavior && p.flavor == entry.flavor
                }) {
                    Some(group) => group.mask |= exc_type.mask(),
                    None => out.push(ThreadExceptionPort {
                        mask: exc_type.mask(),
                        port: entry.port,
                        behavior: entry.behavior,
                        flavor: entry.flavor,
                    }),
                }
            }
        }
        Ok(out)
    }

    /// Bound the pending queue for `port`. A limit of 0 refuses
    /// every raise to the port. Ports never given a limit use
    /// [`DEFAULT_EXCEPTION_QUEUE_LIMIT`].
    pub fn set_port_queue_limit(
        &mut self,
        port: u32,
        limit: usize,
    ) -> Result<(), ExceptionPortError> {
        if port == 0 {
            return Err(ExceptionPortError::InvalidPort { port });
        }
        self.queue_limits.insert(port, limit);
        Ok(())
    }

    fn queue_limit(&self, port: u32) -> usize {
        self.queue_limits
            .get(&port)
            .copied()
            .unwrap_or(DEFAULT_EXCEPTION_QUEUE_LIMIT)
    }

    /// Raise records currently queued on `port`, awaiting a
    /// reply.
    pub fn pending_count(&self, port: u32) -> usize {
        self.queues.get(&port).map_or(0, |q| q.len())
    }

    /// Raise `record` against the faulting thread's port first,
    /// then the task handler. The record's behavior/flavor are
    /// overwritten from the matched thread port. A thread port
    /// with a host handler answers at once (`Resume` / `Forward`
    /// to the task handler / `Fatal`); a port without one queues
    /// the record and the outcome is `Pending`, unless the queue
    /// is at its limit, which refuses the raise and leaves the
    /// fault fatal. No thread port means the task handler
    /// decides; no handler at all is the fatal default.
    pub fn raise_thread_exception(
        &mut self,
        mut record: RaiseRecord,
    ) -> Result<RaiseOutcome, ExceptionPortError> {
        self.check_thread(record.thread_id)?;
        if record.exc_type == ExceptionType::BadAccess
            && record.code != BAD_ACCESS_INVALID_ADDRESS
            && record.code != BAD_ACCESS_PROTECTION_FAILURE
        {
            return Err(ExceptionPortError::InvalidBadAccessCode { code: record.code });
        }
        *self.counts.entry(record.exc_type).or_insert(0) += 1;

        let entry = self
            .thread_ports
            .get(&record.thread_id)
            .and_then(|ports| ports.get(&record.exc_type));
        let Some(entry) = entry else {
            return Ok(self.task_fallback(&record, FatalReason::NoHandler));
        };
        record.behavior = entry.behavior;
        record.flavor = entry.flavor;
        let port = entry.port;
        let handler = entry.handler.clone();

        let limit = self.queue_limit(port);
        let queue = self.queues.entry(port).or_default();
        if queue.len() >= limit {
            return Ok(RaiseOutcome::Fatal(FatalReason::QueueFull { port, limit }));
        }
        queue.push_back(record);

        let Some(handler) = handler else {
            return Ok(RaiseOutcome::Pending { port });
        };
        let disposition = handler(&record);
        // The synchronous reply consumes the queued record.
        if let Some(queue) = self.queues.get_mut(&port) {
            if queue.back() == Some(&record) {
                queue.pop_back();
            }
        }
        Ok(match disposition {
            ThreadExceptionDisposition::Resume => RaiseOutcome::Resume,
            ThreadExceptionDisposition::Forward => {
                self.task_fallback(&record, FatalReason::Forwarded)
            }
            ThreadExceptionDisposition::Fatal => RaiseOutcome::Fatal(FatalReason::HandlerFatal),
        })
    }

    /// Answer the oldest queued raise on `port`, as the handler
    /// task's reply would. `Forward` falls through to the task
    /// handler for that record. `None` when nothing is queued.
    pub fn reply_to_pending(
        &mut self,
        port: u32,
        disposition: ThreadExceptionDisposition,
    ) -> Option<RaiseOutcome> {
        let record = self.queues.get_mut(&port)?.pop_front()?;
        Some(match disposition {
            ThreadExceptionDisposition::Resume => RaiseOutcome::Resume,
            ThreadExceptionDisposition::Forward => {
                self.task_fallback(&record, FatalReason::Forwarded)
            }
            ThreadExceptionDisposition::Fatal => RaiseOutcome::Fatal(FatalReason::HandlerFatal),
        })
    }

    /// The task handler's word on a raise the thread port did
    /// not resume: handled resumes, anything else is fatal for
    /// `unhandled`'s reason. A guest task handler that cannot
    /// run on this host counts as not handled.
    fn task_fallback(&self, record: &RaiseRecord, unhandled: FatalReason) -> RaiseOutcome {
        match self.invoke_task_handler(&record.info()) {
            Ok(Some(ExceptionDisposition::Handled)) => RaiseOutcome::Resume,
            Ok(Some(ExceptionDisposition::Forward)) => RaiseOutcome::Fatal(FatalReason::Forwarded),
            _ => RaiseOutcome::Fatal(unhandled),
        }
    }
}

// ---------------------------------------------------------------------
// host_info / task_info
// ---------------------------------------------------------------------

/// `host_basic_info`: fixed test values for the target device
/// (iPhone, 8 CPUs, 6 GiB), not read from the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostInfo {
    /// `CPU_TYPE_ARM64`.
    pub cpu_type: u32,
    /// `CPU_SUBTYPE_ARM64E`.
    pub cpu_subtype: u32,
    pub cpu_threadtype: u32,
    pub max_cpus: u32,
    pub avail_cpus: u32,
    pub ncpu: u32,
    pub memory_size: u64,
    pub max_mem: u64,
}

impl HostInfo {
    pub fn test_values() -> Self {
        Self {
            cpu_type: 0x0100_000c,
            cpu_subtype: 2,
            cpu_threadtype: 0,
            max_cpus: 8,
            avail_cpus: 8,
            ncpu: 8,
            memory_size: 6 * 1024 * 1024 * 1024,
            max_mem: 6 * 1024 * 1024 * 1024,
        }
    }
}

/// `task_basic_info`: fixed test values for the single guest
/// process, not read from the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskInfo {
    pub virtual_size: u64,
    pub resident_size: u64,
    pub resident_size_max: u64,
    pub user_time_secs: u64,
    pub system_time_secs: u64,
    pub policy: u32,
    pub suspend_count: i32,
}

impl TaskInfo {
    pub fn test_values() -> Self {
        Self {
            virtual_size: 256 * 1024 * 1024,
            resident_size: 64 * 1024 * 1024,
            resident_size_max: 64 * 1024 * 1024,
            user_time_secs: 0,
            system_time_secs: 0,
            policy: 0,
            suspend_count: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_handler_receives_code_and_subcode() {
        let mut registry = ExceptionPortRegistry::new();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen2 = Arc::clone(&seen);
        registry.install_host_handler(ExceptionType::BadAccess, move |info| {
            seen2.lock().unwrap().push((info.code, info.subcode));
            ExceptionDisposition::Handled
        });
        let result = registry
            .raise(ExceptionInfo::new(ExceptionType::BadAccess, 0x1000, 1))
            .unwrap();
        assert_eq!(result, Some(ExceptionDisposition::Handled));
        assert_eq!(*seen.lock().unwrap(), vec![(0x1000, 1)]);
        assert_eq!(registry.count(ExceptionType::BadAccess), 1);
    }

    #[test]
    fn no_handler_means_default_action() {
        let mut registry = ExceptionPortRegistry::new();
        let result = registry
            .raise(ExceptionInfo::new(ExceptionType::Breakpoint, 0, 0))
            .unwrap();
        assert_eq!(result, None);
        assert_eq!(registry.count(ExceptionType::Breakpoint), 1);
    }

    #[test]
    fn forwarded_exception_is_not_handled() {
        let mut registry = ExceptionPortRegistry::new();
        registry.install_host_handler(ExceptionType::Software, |_| ExceptionDisposition::Forward);
        let result = registry
            .raise(ExceptionInfo::new(ExceptionType::Software, 6, 0))
            .unwrap();
        assert_eq!(result, Some(ExceptionDisposition::Forward));
        registry.remove_port(ExceptionType::Software);
        assert_eq!(
            registry
                .raise(ExceptionInfo::new(ExceptionType::Software, 6, 0))
                .unwrap(),
            None
        );
    }

    #[test]
    fn host_info_and_task_info_are_fixed_test_values() {
        let host = HostInfo::test_values();
        assert_eq!(host.cpu_type, 0x0100_000c);
        assert_eq!(host.ncpu, 8);
        assert_eq!(host.memory_size, 6 * 1024 * 1024 * 1024);
        let task = TaskInfo::test_values();
        assert_eq!(task.resident_size, 64 * 1024 * 1024);
        assert_eq!(task.suspend_count, 0);
    }

    const THREAD: u64 = 7;
    const TASK: u64 = 3;
    const PORT: u32 = 0x103;

    fn registry_with_thread() -> ExceptionPortRegistry {
        let mut registry = ExceptionPortRegistry::new();
        registry.register_thread(THREAD);
        registry
    }

    #[test]
    fn protected_page_probe_thread_handler_resumes() {
        // The guest probes a protected page on purpose: the write
        // faults, the thread handler lifts protection and replies
        // resume, the retried write lands.
        let mut registry = registry_with_thread();
        let protected = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let protected2 = Arc::clone(&protected);
        let seen2 = Arc::clone(&seen);
        registry
            .install_thread_host_handler(
                THREAD,
                ExceptionType::BadAccess.mask(),
                PORT,
                EXCEPTION_DEFAULT,
                0,
                move |record| {
                    seen2.lock().unwrap().push(*record);
                    protected2.store(false, std::sync::atomic::Ordering::SeqCst);
                    ThreadExceptionDisposition::Resume
                },
            )
            .unwrap();

        let write = |protected: &std::sync::atomic::AtomicBool| {
            !protected.load(std::sync::atomic::Ordering::SeqCst)
        };
        assert!(!write(&protected), "first write faults");
        let outcome = registry
            .raise_thread_exception(RaiseRecord::bad_access(THREAD, TASK, true, 0x1_0000_4000))
            .unwrap();
        assert_eq!(outcome, RaiseOutcome::Resume);
        assert!(write(&protected), "retried write lands after resume");
        assert_eq!(registry.pending_count(PORT), 0);

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].thread_id, THREAD);
        assert_eq!(seen[0].task_id, TASK);
        assert_eq!(seen[0].exc_type, ExceptionType::BadAccess);
        assert_eq!(seen[0].code, BAD_ACCESS_PROTECTION_FAILURE);
        assert_eq!(seen[0].subcode, 0x1_0000_4000);
        assert_eq!(seen[0].behavior, EXCEPTION_DEFAULT);
        assert_eq!(seen[0].flavor, 0);
    }

    #[test]
    fn no_handler_is_fatal_default() {
        let mut registry = registry_with_thread();
        let outcome = registry
            .raise_thread_exception(RaiseRecord::bad_access(THREAD, TASK, false, 0xdead))
            .unwrap();
        assert_eq!(outcome, RaiseOutcome::Fatal(FatalReason::NoHandler));
        assert_eq!(registry.count(ExceptionType::BadAccess), 1);
    }

    #[test]
    fn queue_full_raise_is_refused_and_fatal() {
        let mut registry = registry_with_thread();
        registry
            .set_thread_exception_ports(
                THREAD,
                ExceptionType::BadAccess.mask(),
                PORT,
                EXCEPTION_DEFAULT,
                0,
            )
            .unwrap();
        registry.set_port_queue_limit(PORT, 2).unwrap();
        for addr in [0x1000u64, 0x2000] {
            assert_eq!(
                registry
                    .raise_thread_exception(RaiseRecord::bad_access(THREAD, TASK, false, addr))
                    .unwrap(),
                RaiseOutcome::Pending { port: PORT }
            );
        }
        assert_eq!(registry.pending_count(PORT), 2);
        let outcome = registry
            .raise_thread_exception(RaiseRecord::bad_access(THREAD, TASK, false, 0x3000))
            .unwrap();
        assert_eq!(
            outcome,
            RaiseOutcome::Fatal(FatalReason::QueueFull {
                port: PORT,
                limit: 2
            })
        );
        assert_eq!(registry.pending_count(PORT), 2, "refused raise not queued");

        // A reply drains one slot and the next raise queues again.
        assert_eq!(
            registry.reply_to_pending(PORT, ThreadExceptionDisposition::Resume),
            Some(RaiseOutcome::Resume)
        );
        assert_eq!(
            registry
                .raise_thread_exception(RaiseRecord::bad_access(THREAD, TASK, false, 0x3000))
                .unwrap(),
            RaiseOutcome::Pending { port: PORT }
        );
    }

    #[test]
    fn clear_port_removes_handler() {
        let mut registry = registry_with_thread();
        registry
            .install_thread_host_handler(
                THREAD,
                ExceptionType::BadAccess.mask() | ExceptionType::Breakpoint.mask(),
                PORT,
                EXCEPTION_DEFAULT,
                5,
                |_| ThreadExceptionDisposition::Resume,
            )
            .unwrap();
        // Port 0 clears only the masked type.
        registry
            .set_thread_exception_ports(
                THREAD,
                ExceptionType::BadAccess.mask(),
                0,
                EXCEPTION_DEFAULT,
                0,
            )
            .unwrap();
        assert_eq!(
            registry
                .raise_thread_exception(RaiseRecord::bad_access(THREAD, TASK, false, 0x1000))
                .unwrap(),
            RaiseOutcome::Fatal(FatalReason::NoHandler)
        );
        assert_eq!(
            registry
                .get_thread_exception_ports(THREAD, EXC_MASK_ALL)
                .unwrap(),
            vec![ThreadExceptionPort {
                mask: ExceptionType::Breakpoint.mask(),
                port: PORT,
                behavior: EXCEPTION_DEFAULT,
                flavor: 5,
            }]
        );
        // Empty mask clears the rest.
        registry
            .set_thread_exception_ports(THREAD, 0, 0, EXCEPTION_DEFAULT, 0)
            .unwrap();
        assert!(registry
            .get_thread_exception_ports(THREAD, EXC_MASK_ALL)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn get_returns_only_masked_in_handlers() {
        let mut registry = registry_with_thread();
        registry
            .set_thread_exception_ports(
                THREAD,
                ExceptionType::BadAccess.mask() | ExceptionType::Breakpoint.mask(),
                PORT,
                EXCEPTION_DEFAULT,
                5,
            )
            .unwrap();
        registry
            .set_thread_exception_ports(
                THREAD,
                ExceptionType::Arithmetic.mask(),
                PORT + 1,
                EXCEPTION_DEFAULT,
                0,
            )
            .unwrap();

        assert_eq!(
            registry
                .get_thread_exception_ports(THREAD, ExceptionType::BadAccess.mask())
                .unwrap(),
            vec![ThreadExceptionPort {
                mask: ExceptionType::BadAccess.mask(),
                port: PORT,
                behavior: EXCEPTION_DEFAULT,
                flavor: 5,
            }],
            "mask filtering narrows the reported mask too"
        );
        let all = registry
            .get_thread_exception_ports(THREAD, EXC_MASK_ALL)
            .unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(
            all[0].mask,
            ExceptionType::BadAccess.mask() | ExceptionType::Breakpoint.mask(),
            "same port/behavior/flavor group into one entry"
        );
        assert_eq!(all[1].port, PORT + 1);
        assert!(registry
            .get_thread_exception_ports(THREAD, ExceptionType::Software.mask())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn thread_handler_beats_task_and_forward_reaches_task() {
        let mut registry = registry_with_thread();
        let task_seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let task_seen2 = Arc::clone(&task_seen);
        registry.install_host_handler(ExceptionType::BadAccess, move |info| {
            task_seen2.lock().unwrap().push((info.code, info.subcode));
            ExceptionDisposition::Handled
        });

        // Thread handler resumes: task handler never sees it.
        registry
            .install_thread_host_handler(
                THREAD,
                ExceptionType::BadAccess.mask(),
                PORT,
                EXCEPTION_DEFAULT,
                0,
                |_| ThreadExceptionDisposition::Resume,
            )
            .unwrap();
        assert_eq!(
            registry
                .raise_thread_exception(RaiseRecord::bad_access(THREAD, TASK, true, 0x4000))
                .unwrap(),
            RaiseOutcome::Resume
        );
        assert!(task_seen.lock().unwrap().is_empty());

        // Thread handler forwards: task handler decides, and sees
        // the raise's code/subcode words.
        registry
            .install_thread_host_handler(
                THREAD,
                ExceptionType::BadAccess.mask(),
                PORT,
                EXCEPTION_DEFAULT,
                0,
                |_| ThreadExceptionDisposition::Forward,
            )
            .unwrap();
        assert_eq!(
            registry
                .raise_thread_exception(RaiseRecord::bad_access(THREAD, TASK, true, 0x4000))
                .unwrap(),
            RaiseOutcome::Resume
        );
        assert_eq!(
            *task_seen.lock().unwrap(),
            vec![(BAD_ACCESS_PROTECTION_FAILURE, 0x4000)]
        );

        // Thread handler fatal: no task fallback.
        registry
            .install_thread_host_handler(
                THREAD,
                ExceptionType::BadAccess.mask(),
                PORT,
                EXCEPTION_DEFAULT,
                0,
                |_| ThreadExceptionDisposition::Fatal,
            )
            .unwrap();
        assert_eq!(
            registry
                .raise_thread_exception(RaiseRecord::bad_access(THREAD, TASK, true, 0x4000))
                .unwrap(),
            RaiseOutcome::Fatal(FatalReason::HandlerFatal)
        );
        assert_eq!(task_seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn forward_with_no_task_handler_is_fatal() {
        let mut registry = registry_with_thread();
        registry
            .install_thread_host_handler(
                THREAD,
                ExceptionType::Breakpoint.mask(),
                PORT,
                EXCEPTION_DEFAULT,
                0,
                |_| ThreadExceptionDisposition::Forward,
            )
            .unwrap();
        assert_eq!(
            registry
                .raise_thread_exception(RaiseRecord::new(
                    THREAD,
                    TASK,
                    ExceptionType::Breakpoint,
                    0,
                    0
                ))
                .unwrap(),
            RaiseOutcome::Fatal(FatalReason::Forwarded)
        );
        // Task handler alone, forwarding: also fatal.
        registry
            .set_thread_exception_ports(
                THREAD,
                ExceptionType::Breakpoint.mask(),
                0,
                EXCEPTION_DEFAULT,
                0,
            )
            .unwrap();
        registry.install_host_handler(ExceptionType::Breakpoint, |_| ExceptionDisposition::Forward);
        assert_eq!(
            registry
                .raise_thread_exception(RaiseRecord::new(
                    THREAD,
                    TASK,
                    ExceptionType::Breakpoint,
                    0,
                    0
                ))
                .unwrap(),
            RaiseOutcome::Fatal(FatalReason::Forwarded)
        );
    }

    #[test]
    fn invalid_arguments_are_refused_typed() {
        let mut registry = registry_with_thread();
        // Unknown thread on set, get, and raise.
        for err in [
            registry
                .set_thread_exception_ports(
                    99,
                    ExceptionType::BadAccess.mask(),
                    PORT,
                    EXCEPTION_DEFAULT,
                    0,
                )
                .unwrap_err(),
            registry
                .get_thread_exception_ports(99, EXC_MASK_ALL)
                .unwrap_err(),
            registry
                .raise_thread_exception(RaiseRecord::bad_access(99, TASK, false, 0x1000))
                .unwrap_err(),
        ] {
            assert_eq!(err, ExceptionPortError::UnknownThread { thread_id: 99 });
            assert_eq!(err.kern_return(), KERN_INVALID_ARGUMENT);
        }
        // Mask bit with no EXC_* type (bit 9, and a high bit).
        for mask in [1u32 << 9, 1u32 << 31, ExceptionType::BadAccess.mask() | 1] {
            assert_eq!(
                registry
                    .set_thread_exception_ports(THREAD, mask, PORT, EXCEPTION_DEFAULT, 0)
                    .unwrap_err(),
                ExceptionPortError::InvalidMask { mask }
            );
            assert_eq!(
                registry
                    .get_thread_exception_ports(THREAD, mask)
                    .unwrap_err(),
                ExceptionPortError::InvalidMask { mask }
            );
        }
        // Non-default behaviors refused, not downgraded.
        for behavior in [0, EXCEPTION_STATE, EXCEPTION_STATE_IDENTITY, 99] {
            assert_eq!(
                registry
                    .set_thread_exception_ports(
                        THREAD,
                        ExceptionType::BadAccess.mask(),
                        PORT,
                        behavior,
                        0,
                    )
                    .unwrap_err(),
                ExceptionPortError::InvalidBehavior { behavior }
            );
        }
        // Bad-access code word outside 1/2.
        assert_eq!(
            registry
                .raise_thread_exception(RaiseRecord::new(
                    THREAD,
                    TASK,
                    ExceptionType::BadAccess,
                    0x1000,
                    1,
                ))
                .unwrap_err(),
            ExceptionPortError::InvalidBadAccessCode { code: 0x1000 }
        );
        // Queue limit on port 0.
        assert_eq!(
            registry.set_port_queue_limit(0, 1).unwrap_err(),
            ExceptionPortError::InvalidPort { port: 0 }
        );
        // Refusals registered nothing.
        assert!(registry
            .get_thread_exception_ports(THREAD, EXC_MASK_ALL)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn mask_bits_and_codes_match_darwin_numbering() {
        assert_eq!(ExceptionType::BadAccess.code(), 1);
        assert_eq!(ExceptionType::BadAccess.mask(), 1 << 1);
        assert_eq!(ExceptionType::from_code(1), Some(ExceptionType::BadAccess));
        assert_eq!(ExceptionType::from_code(9), None);
        assert_eq!(EXC_MASK_ALL & (1 << 9), 0);
        for exc_type in ExceptionType::ALL {
            assert_eq!(ExceptionType::from_code(exc_type.code()), Some(exc_type));
            assert_ne!(EXC_MASK_ALL & exc_type.mask(), 0);
        }
    }
}
