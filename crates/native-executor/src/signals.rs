//! Executor-level signal delivery.
//!
//! Milestone 51. `DarwinLayer::raise_signal` is the layer-level
//! delivery; this table is the executor-level state a thread
//! carries: which disposition each signal has, how many times
//! each signal is pending, and what was delivered. A guest
//! handler runs with the signal number in x0 and null siginfo
//! and ucontext pointers in x1 and x2, the way a `sigaction`
//! handler with no `SA_SIGINFO` is entered. `SIGKILL` and
//! `SIGSTOP` cannot be caught, as on Darwin.

use super::{ExecutorError, GuestState};
use std::collections::HashMap;
use std::sync::Arc;

pub const SIGKILL: i32 = 9;
pub const SIGSTOP: i32 = 19;

/// What happens when a signal arrives.
pub enum SignalDisposition {
    Default,
    Ignore,
    /// A guest handler address.
    Guest(u64),
    /// A host closure run on the raising thread.
    Host(Arc<dyn Fn(i32) + Send + Sync>),
}

impl std::fmt::Debug for SignalDisposition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Default => write!(f, "Default"),
            Self::Ignore => write!(f, "Ignore"),
            Self::Guest(addr) => write!(f, "Guest(0x{addr:x})"),
            Self::Host(_) => write!(f, "Host(..)"),
        }
    }
}

/// Pending-signal state for one thread.
#[derive(Default)]
pub struct SignalTable {
    handlers: HashMap<i32, SignalDisposition>,
    pending: HashMap<i32, u64>,
    /// (signum, handler address or 0) in delivery order.
    delivered: Vec<(i32, u64)>,
}

impl SignalTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Install a disposition. `SIGKILL` and `SIGSTOP` cannot be
    /// caught and are rejected.
    pub fn install(
        &mut self,
        signum: i32,
        disposition: SignalDisposition,
    ) -> Result<(), ExecutorError> {
        if signum == SIGKILL || signum == SIGSTOP {
            return Err(ExecutorError::InvalidState(format!(
                "signal {signum} cannot be caught"
            )));
        }
        self.handlers.insert(signum, disposition);
        Ok(())
    }

    /// Install a host closure as the handler.
    pub fn install_host<F>(
        &mut self,
        signum: i32,
        handler: F,
    ) -> Result<(), ExecutorError>
    where
        F: Fn(i32) + Send + Sync + 'static,
    {
        self.install(signum, SignalDisposition::Host(Arc::new(handler)))
    }

    /// Reset a signal to its default disposition.
    pub fn reset(&mut self, signum: i32) {
        self.handlers.remove(&signum);
    }

    /// How many times `signum` is pending delivery.
    pub fn pending(&self, signum: i32) -> u64 {
        self.pending.get(&signum).copied().unwrap_or(0)
    }

    /// Deliveries so far, as (signum, handler address or 0).
    pub fn delivered(&self) -> &[(i32, u64)] {
        &self.delivered
    }

    /// Raise a signal: count it pending, and run a host handler
    /// at once. A guest handler is not run here; `deliver`
    /// builds the entry state for it.
    pub fn raise(&mut self, signum: i32) {
        *self.pending.entry(signum).or_insert(0) += 1;
        if let Some(SignalDisposition::Host(handler)) = self.handlers.get(&signum) {
            handler(signum);
            self.delivered.push((signum, 0));
            self.pending.insert(signum, 0);
        }
    }

    /// Build the entry state for one pending delivery to a guest
    /// handler, or None when there is nothing to deliver. The
    /// signal number goes in x0, siginfo and ucontext are null,
    /// and the stack pointer is `stack_top`.
    pub fn deliver(&mut self, signum: i32, stack_top: u64) -> Option<GuestState> {
        let pending = self.pending(signum);
        if pending == 0 {
            return None;
        }
        let addr = match self.handlers.get(&signum) {
            Some(SignalDisposition::Guest(addr)) => *addr,
            _ => return None,
        };
        self.pending.insert(signum, pending - 1);
        self.delivered.push((signum, addr));
        let mut state = GuestState {
            regs: [0; 31],
            sp: stack_top,
            pc: addr,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        state.set_x(0, signum as u64);
        state.set_x(1, 0);
        state.set_x(2, 0);
        Some(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn host_handler_runs_on_raise_and_counts() {
        let mut table = SignalTable::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = Arc::clone(&seen);
        table
            .install_host(30, move |sig| seen2.lock().unwrap().push(sig))
            .unwrap();
        table.raise(30);
        table.raise(30);
        assert_eq!(*seen.lock().unwrap(), vec![30, 30]);
        assert_eq!(table.delivered(), &[(30, 0), (30, 0)]);
        assert_eq!(table.pending(30), 0);
    }

    #[test]
    fn guest_delivery_builds_entry_state_with_signum() {
        let mut table = SignalTable::new();
        table
            .install(31, SignalDisposition::Guest(0x4000))
            .unwrap();
        table.raise(31);
        table.raise(31);
        assert_eq!(table.pending(31), 2);
        let state = table.deliver(31, 0x8000).unwrap();
        assert_eq!(state.pc, 0x4000);
        assert_eq!(state.sp, 0x8000);
        assert_eq!(state.x(0), 31);
        assert_eq!(state.x(1), 0);
        assert_eq!(state.x(2), 0);
        assert_eq!(table.pending(31), 1);
        assert_eq!(table.delivered(), &[(31, 0x4000)]);
        // Default and ignore deliver nothing.
        let mut plain = SignalTable::new();
        plain.raise(2);
        assert!(plain.deliver(2, 0x8000).is_none());
        plain.install(2, SignalDisposition::Ignore).unwrap();
        plain.raise(2);
        assert!(plain.deliver(2, 0x8000).is_none());
        // Resetting drops the handler.
        table.reset(31);
        assert!(table.deliver(31, 0x8000).is_none());
    }

    #[test]
    fn sigkill_and_sigstop_cannot_be_caught() {
        let mut table = SignalTable::new();
        assert!(table
            .install(SIGKILL, SignalDisposition::Ignore)
            .is_err());
        assert!(table
            .install(SIGSTOP, SignalDisposition::Guest(0x1000))
            .is_err());
    }
}
