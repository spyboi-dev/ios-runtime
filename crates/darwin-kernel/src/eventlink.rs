//! Mach eventlinks and task identity tokens.
//!
//! An eventlink is a pair of Mach ports sharing one 56-bit
//! counter. libdispatch's `os_eventlink` is built on it: two
//! processes (for example an AudioConverter server and its
//! client) each hold one end, signal the counter forward, and
//! wait until it reaches a value. The kernel surface, from
//! `osfmk/mach/eventlink.h` and `bsd/kern/syscalls.master`:
//!
//! - MIG routines over `mach_msg`: `mach_eventlink_create`
//!   (options, initial count, two names out),
//!   `mach_eventlink_destroy`, `mach_eventlink_associate`
//!   (bind a port to an end so signals wake it), and
//!   `mach_eventlink_disassociate`.
//! - BSD syscalls 496-498: `mach_eventlink_signal`,
//!   `mach_eventlink_wait_until`, and
//!   `mach_eventlink_signal_wait_until`. Each returns a
//!   `uint64_t` with the counter in the low 56 bits and a
//!   `kern_return_t` in the high 8 bits. `signal` adds its
//!   count argument and returns the previous counter;
//!   `wait_until` blocks until the counter reaches its
//!   argument and returns the counter; `signal_wait_until`
//!   adds, then waits, and returns the previous counter.
//!
//! Termination rule: when one end is destroyed or loses its
//! last send right, the pair terminates but both names stay
//! valid. Every later call on either name returns
//! `KERN_TERMINATED`, never `KERN_INVALID_NAME`:
//! libdispatch's `os_eventlink` asserts on `KERN_INVALID_NAME`
//! because a dead name there means a programming error, while
//! a terminated link is the normal peer-exit path. Blocked
//! waiters wake with `KERN_TERMINATED` too.
//!
//! A task identity token (`task_create_identity_token`) is a
//! port naming a task without granting task rights;
//! `task_identity_token_get_task_port` turns it back into the
//! task port. A name that is not a live token is refused with
//! `KERN_INVALID_TASK`.
//!
//! Semantics follow the iDroid eventlink work (tiann/iDroid
//! #491, GPL-3.0) as an oracle for behavior only; this is an
//! independent implementation. See
//! `docs/reference/idroid.md`, round 30.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

// ---------------------------------------------------------------------
// kern_return_t (`mach/kern_return.h`)
// ---------------------------------------------------------------------

pub const KERN_SUCCESS: u32 = 0;
pub const KERN_INVALID_ARGUMENT: u32 = 4;
pub const KERN_INVALID_NAME: u32 = 15;
pub const KERN_INVALID_TASK: u32 = 16;
pub const KERN_INVALID_RIGHT: u32 = 17;
pub const KERN_TERMINATED: u32 = 37;

/// `MELC_OPTION_NO_COPYIN` (`mach/eventlink.h`): the create
/// call's count argument is a value, not a pointer to copy in.
pub const MELC_OPTION_NO_COPYIN: u32 = 0x0000_0001;

/// The counter occupies the low 56 bits of the trap return.
pub const EVENTLINK_COUNT_MASK: u64 = (1 << 56) - 1;

/// Encode a trap return: counter in the low 56 bits,
/// `kern_return_t` in the high 8.
pub fn encode_trap_return(count: u64, kern_return: u32) -> u64 {
    ((kern_return as u64) << 56) | (count & EVENTLINK_COUNT_MASK)
}

/// The counter half of a trap return.
pub fn trap_return_count(value: u64) -> u64 {
    value & EVENTLINK_COUNT_MASK
}

/// The `kern_return_t` half of a trap return.
pub fn trap_return_kern_return(value: u64) -> u32 {
    (value >> 56) as u32
}

// ---------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventlinkError {
    /// The name was never an eventlink end (or never existed).
    InvalidName(u32),
    /// The pair terminated; the name stays valid.
    Terminated(u32),
    /// Bad argument for the call (for example associating an
    /// end that already has a port bound).
    InvalidArgument { call: &'static str, value: u64 },
    /// The name is not a live task identity token.
    InvalidTask(u32),
    /// The end does not hold the right the call needs.
    InvalidRight(u32),
}

impl EventlinkError {
    pub fn kern_return(&self) -> u32 {
        match self {
            Self::InvalidName(_) => KERN_INVALID_NAME,
            Self::Terminated(_) => KERN_TERMINATED,
            Self::InvalidArgument { .. } => KERN_INVALID_ARGUMENT,
            Self::InvalidTask(_) => KERN_INVALID_TASK,
            Self::InvalidRight(_) => KERN_INVALID_RIGHT,
        }
    }
}

impl fmt::Display for EventlinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName(n) => write!(f, "mach eventlink name {n} is not an eventlink"),
            Self::Terminated(n) => write!(f, "mach eventlink {n} is terminated"),
            Self::InvalidArgument { call, value } => {
                write!(f, "{call}: invalid argument {value}")
            }
            Self::InvalidTask(n) => write!(f, "task identity token {n} is not a live token"),
            Self::InvalidRight(n) => write!(f, "mach eventlink {n} lacks the required right"),
        }
    }
}

impl std::error::Error for EventlinkError {}

// ---------------------------------------------------------------------
// The pair
// ---------------------------------------------------------------------

#[derive(Debug)]
struct EndState {
    destroyed: bool,
    send_rights: u32,
    associated_port: Option<u32>,
}

impl EndState {
    fn new() -> Self {
        Self {
            destroyed: false,
            send_rights: 1,
            associated_port: None,
        }
    }
}

#[derive(Debug)]
struct PairState {
    count: u64,
    terminated: bool,
    ends: [EndState; 2],
}

type SharedPair = Arc<(Mutex<PairState>, Condvar)>;

/// One end of an eventlink pair, cloneable across threads the
/// way `DarwinSemaphore` is: a guest thread can block in
/// `wait_until` on its clone while another thread signals.
#[derive(Debug, Clone)]
pub struct EventlinkHandle {
    pair: SharedPair,
    end: usize,
    name: u32,
}

impl EventlinkHandle {
    /// The port name of this end.
    pub fn name(&self) -> u32 {
        self.name
    }

    /// The pair's current counter.
    pub fn count(&self) -> u64 {
        self.pair.0.lock().unwrap().count
    }

    /// Whether the pair has terminated.
    pub fn is_terminated(&self) -> bool {
        self.pair.0.lock().unwrap().terminated
    }

    /// The port bound to this end by `associate`, if any.
    pub fn associated_port(&self) -> Option<u32> {
        self.pair.0.lock().unwrap().ends[self.end].associated_port
    }

    /// `mach_eventlink_signal`: add `count` to the counter,
    /// wake every waiter, and return the previous counter.
    pub fn signal(&self, count: u64) -> Result<u64, EventlinkError> {
        let (lock, cvar) = &*self.pair;
        let mut state = lock.lock().unwrap();
        if state.terminated {
            return Err(EventlinkError::Terminated(self.name));
        }
        let previous = state.count;
        state.count = state.count.wrapping_add(count) & EVENTLINK_COUNT_MASK;
        cvar.notify_all();
        Ok(previous)
    }

    /// `mach_eventlink_wait_until`: block until the counter
    /// reaches `target`, then return the counter. Wakes with
    /// `Terminated` if the pair terminates first. The XNU
    /// trap has no timeout; `wait_until_timeout` is the same
    /// wait with a caller bound, for hosts that drive their
    /// own clock.
    pub fn wait_until(&self, target: u64) -> Result<u64, EventlinkError> {
        self.wait_until_inner(target, None)
    }

    /// `wait_until` with a timeout: `Ok(None)` when the
    /// timeout expires before the counter reaches `target`.
    pub fn wait_until_timeout(
        &self,
        target: u64,
        timeout: Duration,
    ) -> Result<Option<u64>, EventlinkError> {
        match self.wait_until_inner(target, Some(timeout)) {
            Ok(count) => Ok(Some(count)),
            Err(EventlinkError::InvalidArgument { call, .. }) if call == "wait_until_timeout" => {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    fn wait_until_inner(
        &self,
        target: u64,
        timeout: Option<Duration>,
    ) -> Result<u64, EventlinkError> {
        let target = target & EVENTLINK_COUNT_MASK;
        let (lock, cvar) = &*self.pair;
        let mut state = lock.lock().unwrap();
        loop {
            if state.terminated {
                return Err(EventlinkError::Terminated(self.name));
            }
            if state.count >= target {
                return Ok(state.count);
            }
            state = match timeout {
                None => cvar.wait(state).unwrap(),
                Some(limit) => {
                    let (next, timed_out) = cvar.wait_timeout(state, limit).unwrap();
                    if timed_out.timed_out() && next.count < target && !next.terminated {
                        return Err(EventlinkError::InvalidArgument {
                            call: "wait_until_timeout",
                            value: target,
                        });
                    }
                    next
                }
            };
        }
    }

    /// `mach_eventlink_signal_wait_until`: add `signal_count`,
    /// then block until the counter reaches `wait_count`.
    /// Returns the counter from before the addition.
    pub fn signal_wait_until(
        &self,
        signal_count: u64,
        wait_count: u64,
    ) -> Result<u64, EventlinkError> {
        let previous = self.signal(signal_count)?;
        match self.wait_until(wait_count) {
            Ok(_) => Ok(previous),
            Err(e) => Err(e),
        }
    }
}

// ---------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------

/// All eventlink pairs in one task namespace. Names are Mach
/// port names allocated by the caller (`DarwinLayer` hands out
/// real port names so the rights registry and this table agree
/// on the namespace); the registry keeps every name it has
/// seen, terminated pairs included, so a terminated name
/// answers `KERN_TERMINATED` instead of `KERN_INVALID_NAME`.
#[derive(Debug, Default)]
pub struct EventlinkRegistry {
    names: HashMap<u32, EventlinkHandle>,
    log: Vec<String>,
}

impl EventlinkRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// How many eventlink ends are registered, terminated
    /// pairs included.
    pub fn end_count(&self) -> usize {
        self.names.len()
    }

    /// Operation log, for tests and the host.
    pub fn log(&self) -> &[String] {
        &self.log
    }

    /// Whether `name` is (or was) an eventlink end.
    pub fn is_eventlink(&self, name: u32) -> bool {
        self.names.contains_key(&name)
    }

    /// A cloneable handle for `name`, for cross-thread waits.
    pub fn handle(&self, name: u32) -> Option<EventlinkHandle> {
        self.names.get(&name).cloned()
    }

    fn lookup(&self, name: u32) -> Result<EventlinkHandle, EventlinkError> {
        self.names
            .get(&name)
            .cloned()
            .ok_or(EventlinkError::InvalidName(name))
    }

    /// `mach_eventlink_create`: register a pair under the two
    /// names the caller allocated, with the counter starting
    /// at `initial_count`. `options` accepts
    /// `MELC_OPTION_NO_COPYIN`; unknown option bits are
    /// refused.
    pub fn create(
        &mut self,
        names: [u32; 2],
        options: u32,
        initial_count: u64,
    ) -> Result<(), EventlinkError> {
        if options & !MELC_OPTION_NO_COPYIN != 0 {
            return Err(EventlinkError::InvalidArgument {
                call: "mach_eventlink_create options",
                value: options as u64,
            });
        }
        if names[0] == names[1] || names.contains(&0) {
            return Err(EventlinkError::InvalidArgument {
                call: "mach_eventlink_create names",
                value: names[0] as u64,
            });
        }
        for name in names {
            if self.names.contains_key(&name) {
                return Err(EventlinkError::InvalidArgument {
                    call: "mach_eventlink_create name in use",
                    value: name as u64,
                });
            }
        }
        let pair: SharedPair = Arc::new((
            Mutex::new(PairState {
                count: initial_count & EVENTLINK_COUNT_MASK,
                terminated: false,
                ends: [EndState::new(), EndState::new()],
            }),
            Condvar::new(),
        ));
        for (end, name) in names.into_iter().enumerate() {
            self.names.insert(
                name,
                EventlinkHandle {
                    pair: Arc::clone(&pair),
                    end,
                    name,
                },
            );
        }
        self.log.push(format!(
            "mach_eventlink_create({}, {}) count={}",
            names[0],
            names[1],
            initial_count & EVENTLINK_COUNT_MASK
        ));
        Ok(())
    }

    /// Terminate the pair behind `handle` and wake its
    /// waiters. Both names stay registered.
    fn terminate(&mut self, handle: &EventlinkHandle, why: &str) {
        let (lock, cvar) = &*handle.pair;
        let mut state = lock.lock().unwrap();
        if !state.terminated {
            state.terminated = true;
            cvar.notify_all();
            self.log
                .push(format!("eventlink {} terminated: {why}", handle.name));
        }
    }

    /// `mach_eventlink_destroy`: destroy this end. The pair
    /// terminates; the other end's name stays valid and
    /// answers `KERN_TERMINATED`. Destroying an end twice is
    /// `KERN_TERMINATED`; destroying the surviving end after
    /// its peer is gone succeeds, because the caller's own
    /// end is still theirs to destroy.
    pub fn destroy(&mut self, name: u32) -> Result<(), EventlinkError> {
        let handle = self.lookup(name)?;
        {
            let mut state = handle.pair.0.lock().unwrap();
            if state.ends[handle.end].destroyed {
                return Err(EventlinkError::Terminated(name));
            }
            state.ends[handle.end].destroyed = true;
            state.ends[handle.end].associated_port = None;
        }
        self.terminate(&handle, "end destroyed");
        self.log.push(format!("mach_eventlink_destroy({name})"));
        Ok(())
    }

    /// Note that `name` lost send rights (`delta` is the
    /// change, negative when rights drop). Losing the last
    /// send right terminates the pair exactly like a destroy.
    /// Called by the port-rights paths; a name that is not an
    /// eventlink end is ignored.
    pub fn note_send_rights(&mut self, name: u32, delta: i32) {
        let Some(handle) = self.names.get(&name).cloned() else {
            return;
        };
        let lost_last = {
            let mut state = handle.pair.0.lock().unwrap();
            let end = &mut state.ends[handle.end];
            end.send_rights = end.send_rights.saturating_add_signed(delta);
            end.send_rights == 0 && !end.destroyed
        };
        if lost_last {
            self.terminate(&handle, "last send right lost");
        }
    }

    /// `mach_eventlink_associate`: bind `port` to this end so
    /// signals on the pair wake the port's owner. One port
    /// per end; associating an end that already has one is
    /// `KERN_INVALID_ARGUMENT` (disassociate first).
    pub fn associate(&mut self, name: u32, port: u32) -> Result<(), EventlinkError> {
        let handle = self.lookup(name)?;
        if port == 0 {
            return Err(EventlinkError::InvalidArgument {
                call: "mach_eventlink_associate port",
                value: port as u64,
            });
        }
        let mut state = handle.pair.0.lock().unwrap();
        if state.terminated {
            return Err(EventlinkError::Terminated(name));
        }
        if state.ends[handle.end].associated_port.is_some() {
            return Err(EventlinkError::InvalidArgument {
                call: "mach_eventlink_associate already associated",
                value: name as u64,
            });
        }
        state.ends[handle.end].associated_port = Some(port);
        drop(state);
        self.log
            .push(format!("mach_eventlink_associate({name}, {port})"));
        Ok(())
    }

    /// `mach_eventlink_disassociate`: unbind the port from
    /// this end. Disassociating an end with nothing bound is
    /// a no-op success.
    pub fn disassociate(&mut self, name: u32) -> Result<(), EventlinkError> {
        let handle = self.lookup(name)?;
        let mut state = handle.pair.0.lock().unwrap();
        if state.terminated {
            return Err(EventlinkError::Terminated(name));
        }
        state.ends[handle.end].associated_port = None;
        drop(state);
        self.log.push(format!("mach_eventlink_disassociate({name})"));
        Ok(())
    }

    /// The port bound to `name`, if any.
    pub fn associated_port(&self, name: u32) -> Option<u32> {
        self.names.get(&name).and_then(|h| h.associated_port())
    }

    /// `mach_eventlink_signal` (syscall 496): returns the
    /// encoded trap value.
    pub fn trap_signal(&self, name: u32, count: u64) -> u64 {
        match self.lookup(name) {
            Ok(handle) => match handle.signal(count) {
                Ok(previous) => encode_trap_return(previous, KERN_SUCCESS),
                Err(e) => encode_trap_return(handle.count(), e.kern_return()),
            },
            Err(e) => encode_trap_return(0, e.kern_return()),
        }
    }

    /// `mach_eventlink_wait_until` (syscall 497): blocks, then
    /// returns the encoded trap value.
    pub fn trap_wait_until(&self, name: u32, target: u64) -> u64 {
        match self.lookup(name) {
            Ok(handle) => match handle.wait_until(target) {
                Ok(count) => encode_trap_return(count, KERN_SUCCESS),
                Err(e) => encode_trap_return(handle.count(), e.kern_return()),
            },
            Err(e) => encode_trap_return(0, e.kern_return()),
        }
    }

    /// `mach_eventlink_signal_wait_until` (syscall 498):
    /// blocks, then returns the encoded trap value carrying
    /// the counter from before the addition.
    pub fn trap_signal_wait_until(&self, name: u32, signal_count: u64, wait_count: u64) -> u64 {
        match self.lookup(name) {
            Ok(handle) => match handle.signal_wait_until(signal_count, wait_count) {
                Ok(previous) => encode_trap_return(previous, KERN_SUCCESS),
                Err(e) => encode_trap_return(handle.count(), e.kern_return()),
            },
            Err(e) => encode_trap_return(0, e.kern_return()),
        }
    }
}

// ---------------------------------------------------------------------
// Task identity tokens
// ---------------------------------------------------------------------

/// Task identity tokens in one namespace. A token is a port
/// name the caller allocated; the registry maps it to the
/// task port it identifies. Tokens stay valid until
/// deallocated, matching the port-right lifetime of the name.
#[derive(Debug, Default)]
pub struct TaskIdentityRegistry {
    tokens: HashMap<u32, u32>,
    log: Vec<String>,
}

impl TaskIdentityRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// How many live tokens are registered.
    pub fn token_count(&self) -> usize {
        self.tokens.len()
    }

    /// Operation log, for tests and the host.
    pub fn log(&self) -> &[String] {
        &self.log
    }

    /// `task_create_identity_token`: register `token` (a name
    /// the caller allocated) as identifying `task_port`.
    pub fn create_token(&mut self, token: u32, task_port: u32) -> Result<(), EventlinkError> {
        if token == 0 || task_port == 0 {
            return Err(EventlinkError::InvalidArgument {
                call: "task_create_identity_token",
                value: token as u64,
            });
        }
        if self.tokens.contains_key(&token) {
            return Err(EventlinkError::InvalidArgument {
                call: "task_create_identity_token name in use",
                value: token as u64,
            });
        }
        self.tokens.insert(token, task_port);
        self.log.push(format!(
            "task_create_identity_token({token}) -> task {task_port}"
        ));
        Ok(())
    }

    /// `task_identity_token_get_task_port`: the task port a
    /// token identifies. A name that is not a live token is
    /// `KERN_INVALID_TASK`.
    pub fn get_task_port(&self, token: u32) -> Result<u32, EventlinkError> {
        self.tokens
            .get(&token)
            .copied()
            .ok_or(EventlinkError::InvalidTask(token))
    }

    /// Drop a token (its name was deallocated). Later lookups
    /// refuse it as an invalid task token.
    pub fn deallocate_token(&mut self, token: u32) {
        if self.tokens.remove(&token).is_some() {
            self.log
                .push(format!("task identity token {token} deallocated"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (EventlinkRegistry, u32, u32) {
        let mut reg = EventlinkRegistry::new();
        reg.create([10, 11], MELC_OPTION_NO_COPYIN, 0).unwrap();
        (reg, 10, 11)
    }

    #[test]
    fn create_associate_signal_wait_count_arithmetic() {
        let (mut reg, a, b) = pair();
        reg.associate(a, 77).unwrap();
        assert_eq!(reg.associated_port(a), Some(77));
        // Re-associating without disassociate is refused typed.
        assert_eq!(
            reg.associate(a, 78).unwrap_err().kern_return(),
            KERN_INVALID_ARGUMENT
        );
        reg.disassociate(a).unwrap();
        assert_eq!(reg.associated_port(a), None);
        reg.associate(a, 78).unwrap();

        // signal returns the previous count; counts accumulate
        // across both ends of the shared pair.
        assert_eq!(reg.trap_signal(a, 3), encode_trap_return(0, KERN_SUCCESS));
        assert_eq!(reg.trap_signal(b, 4), encode_trap_return(3, KERN_SUCCESS));
        // wait_until at or below the current count returns at once.
        assert_eq!(
            reg.trap_wait_until(b, 7),
            encode_trap_return(7, KERN_SUCCESS)
        );
        assert_eq!(
            reg.trap_wait_until(a, 2),
            encode_trap_return(7, KERN_SUCCESS)
        );
        // signal(0) is a pure read of the previous count.
        assert_eq!(reg.trap_signal(a, 0), encode_trap_return(7, KERN_SUCCESS));
    }

    #[test]
    fn create_rejects_bad_options_and_names() {
        let mut reg = EventlinkRegistry::new();
        assert_eq!(
            reg.create([10, 11], 0x8000, 0).unwrap_err().kern_return(),
            KERN_INVALID_ARGUMENT
        );
        assert!(reg.create([10, 10], 0, 0).is_err());
        assert!(reg.create([0, 11], 0, 0).is_err());
        reg.create([10, 11], 0, 5).unwrap();
        assert!(reg.create([10, 12], 0, 0).is_err());
        // Initial count is honored and masked to 56 bits.
        assert_eq!(reg.handle(10).unwrap().count(), 5);
    }

    #[test]
    fn signal_wait_until_returns_previous_count_encoding() {
        let (reg, a, _b) = pair();
        assert_eq!(reg.trap_signal(a, 10), encode_trap_return(0, 0));
        // Adds 5 (count 15), waits for 12 (already met), and
        // returns the count from before the addition.
        let value = reg.trap_signal_wait_until(a, 5, 12);
        assert_eq!(trap_return_count(value), 10);
        assert_eq!(trap_return_kern_return(value), KERN_SUCCESS);
        assert_eq!(reg.handle(a).unwrap().count(), 15);
    }

    #[test]
    fn wait_until_blocks_until_count_reached() {
        let (reg, a, b) = pair();
        let waiter = reg.handle(b).unwrap();
        let done = Arc::new(Mutex::new(None));
        let done2 = Arc::clone(&done);
        let thread = std::thread::spawn(move || {
            let result = waiter.wait_until(5).unwrap();
            *done2.lock().unwrap() = Some(result);
        });
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(*done.lock().unwrap(), None, "waiter must still block");
        reg.trap_signal(a, 5);
        thread.join().unwrap();
        assert_eq!(*done.lock().unwrap(), Some(5));
    }

    #[test]
    fn wait_until_timeout_expires_below_target() {
        let (reg, _a, b) = pair();
        let handle = reg.handle(b).unwrap();
        // The untimed XNU trap blocks; the timed variant is
        // the host-clock form and reports expiry as None.
        assert_eq!(
            handle
                .wait_until_timeout(9, Duration::from_millis(20))
                .unwrap(),
            None
        );
        handle.signal(9).unwrap();
        assert_eq!(
            handle
                .wait_until_timeout(9, Duration::from_millis(20))
                .unwrap(),
            Some(9)
        );
    }

    #[test]
    fn destroyed_end_terminates_both_names() {
        let (mut reg, a, b) = pair();
        reg.associate(b, 55).unwrap();
        reg.trap_signal(a, 2);
        reg.destroy(a).unwrap();
        // Both names stay valid: every call answers
        // KERN_TERMINATED, never KERN_INVALID_NAME.
        for name in [a, b] {
            assert_eq!(
                trap_return_kern_return(reg.trap_signal(name, 1)),
                KERN_TERMINATED
            );
            assert_eq!(
                trap_return_kern_return(reg.trap_wait_until(name, 0)),
                KERN_TERMINATED
            );
            assert_eq!(
                trap_return_kern_return(reg.trap_signal_wait_until(name, 1, 0)),
                KERN_TERMINATED
            );
            assert_eq!(
                reg.associate(name, 99).unwrap_err().kern_return(),
                KERN_TERMINATED
            );
            assert_eq!(
                reg.disassociate(name).unwrap_err().kern_return(),
                KERN_TERMINATED
            );
        }
        // The surviving end can still be destroyed; the
        // already-destroyed end refuses a second destroy.
        reg.destroy(b).unwrap();
        assert_eq!(
            reg.destroy(a).unwrap_err().kern_return(),
            KERN_TERMINATED
        );
        // A name that never was an eventlink is the only
        // KERN_INVALID_NAME case.
        assert_eq!(
            trap_return_kern_return(reg.trap_signal(4242, 1)),
            KERN_INVALID_NAME
        );
        assert_eq!(
            reg.destroy(4242).unwrap_err().kern_return(),
            KERN_INVALID_NAME
        );
    }

    #[test]
    fn blocked_waiter_wakes_terminated() {
        let (mut reg, a, b) = pair();
        let waiter = reg.handle(b).unwrap();
        let thread = std::thread::spawn(move || waiter.wait_until(100));
        std::thread::sleep(Duration::from_millis(30));
        reg.destroy(a).unwrap();
        let result = thread.join().unwrap();
        assert_eq!(result.unwrap_err().kern_return(), KERN_TERMINATED);
    }

    #[test]
    fn losing_last_send_right_terminates_pair() {
        let (mut reg, a, b) = pair();
        reg.note_send_rights(a, -1);
        assert_eq!(
            trap_return_kern_return(reg.trap_signal(b, 1)),
            KERN_TERMINATED
        );
        // Rights bookkeeping on a non-eventlink name is a no-op.
        reg.note_send_rights(9999, -1);
    }

    #[test]
    fn identity_token_round_trip_and_bad_token_refusal() {
        let mut reg = TaskIdentityRegistry::new();
        reg.create_token(30, 1).unwrap();
        assert_eq!(reg.get_task_port(30).unwrap(), 1);
        // Unknown names, MACH_PORT_NULL, and re-registration
        // are refused typed.
        assert_eq!(
            reg.get_task_port(31).unwrap_err().kern_return(),
            KERN_INVALID_TASK
        );
        assert_eq!(
            reg.get_task_port(0).unwrap_err().kern_return(),
            KERN_INVALID_TASK
        );
        assert!(reg.create_token(30, 1).is_err());
        // A deallocated token stops resolving.
        reg.deallocate_token(30);
        assert_eq!(
            reg.get_task_port(30).unwrap_err().kern_return(),
            KERN_INVALID_TASK
        );
    }

    #[test]
    fn trap_encoding_round_trips() {
        let value = encode_trap_return(0x00AB_CDEF_1234_5678, KERN_TERMINATED);
        assert_eq!(trap_return_count(value), 0x00AB_CDEF_1234_5678);
        assert_eq!(trap_return_kern_return(value), KERN_TERMINATED);
        // Counts above 56 bits wrap inside the field.
        let wrapped = encode_trap_return(u64::MAX, KERN_SUCCESS);
        assert_eq!(trap_return_count(wrapped), EVENTLINK_COUNT_MASK);
    }
}
