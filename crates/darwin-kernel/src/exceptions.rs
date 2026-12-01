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

use super::DarwinError;
#[cfg(target_arch = "aarch64")]
use super::memory_error_to_darwin;
#[cfg(target_arch = "aarch64")]
use guest_memory::RealMapping;
#[cfg(target_arch = "aarch64")]
use native_executor::{enter_guest, GuestState};
use std::collections::HashMap;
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
    pub fn code(self) -> i32 {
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
}

/// What a raised exception carries: its type and the two code
/// words. For `EXC_BAD_ACCESS`, code is the faulting address and
/// subcode the access type; for `EXC_SOFTWARE`, code is the
/// signal number.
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

/// The exception-port registry: one handler per exception type,
/// plus a count of how many times each type was raised.
#[derive(Default)]
pub struct ExceptionPortRegistry {
    handlers: HashMap<ExceptionType, ExceptionHandler>,
    counts: HashMap<ExceptionType, u64>,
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
    pub fn raise(&mut self, info: ExceptionInfo) -> Result<Option<ExceptionDisposition>, DarwinError> {
        *self.counts.entry(info.exc_type).or_insert(0) += 1;
        match self.handlers.get(&info.exc_type) {
            None => Ok(None),
            Some(ExceptionHandler::Host(handler)) => Ok(Some(handler(&info))),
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
            seen2
                .lock()
                .unwrap()
                .push((info.code, info.subcode));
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
        registry.install_host_handler(ExceptionType::Software, |_| {
            ExceptionDisposition::Forward
        });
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
}
