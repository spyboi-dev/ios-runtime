//! Darwin synchronization primitives: semaphores, condition
//! variables, and `os_unfair_lock`.
//!
//! These are host-side models of the Darwin primitives, built on
//! `std` synchronization. The semaphore is `Arc`-backed so a
//! clone can be handed to another thread, which is how the
//! integration test gates a guest thread on it. Timeouts take a
//! caller-supplied `Duration`: the caller drives the clock, so a
//! test uses a short timeout for the timeout path and a generous
//! one for the success path.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, LockResult, Mutex, MutexGuard};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::mach_ports::{
    MachPortRegistry, KERN_INVALID_ARGUMENT, KERN_OPERATION_TIMED_OUT,
};

// ---------------------------------------------------------------------
// Semaphore
// ---------------------------------------------------------------------

/// `semaphore_create` policies (`mach/sync_policy.h`).
pub const SYNC_POLICY_FIFO: i32 = 0;
pub const SYNC_POLICY_FIXED_PRIORITY: i32 = 1;
pub const SYNC_POLICY_REVERSED: i32 = 2;

/// A semaphore operation refused with a `kern_return_t`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemaphoreError {
    pub kern_return: u32,
}

impl SemaphoreError {
    fn invalid_argument() -> Self {
        Self {
            kern_return: KERN_INVALID_ARGUMENT,
        }
    }
}

impl std::fmt::Display for SemaphoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "semaphore kern_return {}", self.kern_return)
    }
}

impl std::error::Error for SemaphoreError {}

#[derive(Debug)]
struct SemState {
    count: u32,
    /// Threads blocked in `wait` right now; `signal_all`
    /// raises the count by this many so every current
    /// waiter proceeds.
    waiters: u32,
}

/// A Mach semaphore (`semaphore_create` / `semaphore_signal` /
/// `semaphore_wait`): a count, a wait queue, and the rule that a
/// wait decrements the count and blocks while it is zero.
#[derive(Debug, Clone)]
pub struct DarwinSemaphore {
    state: Arc<(Mutex<SemState>, Condvar)>,
}

impl DarwinSemaphore {
    pub fn new(value: u32) -> Self {
        Self {
            state: Arc::new((
                Mutex::new(SemState {
                    count: value,
                    waiters: 0,
                }),
                Condvar::new(),
            )),
        }
    }

    /// `semaphore_create`: a negative initial value and
    /// an unknown policy are both refused with
    /// `KERN_INVALID_ARGUMENT` (round 19 oracle). The
    /// policy orders the wait queue; this model wakes
    /// one waiter per signal under every policy.
    pub fn create(value: i32, policy: i32) -> Result<Self, SemaphoreError> {
        if value < 0 {
            return Err(SemaphoreError::invalid_argument());
        }
        if !matches!(
            policy,
            SYNC_POLICY_FIFO | SYNC_POLICY_FIXED_PRIORITY | SYNC_POLICY_REVERSED
        ) {
            return Err(SemaphoreError::invalid_argument());
        }
        Ok(Self::new(value as u32))
    }

    /// The current count, for tests.
    pub fn value(&self) -> u32 {
        self.state.0.lock().unwrap().count
    }

    /// Increment the count and wake one waiter.
    pub fn signal(&self) {
        let (lock, cvar) = &*self.state;
        let mut state = lock.lock().unwrap();
        state.count += 1;
        cvar.notify_one();
    }

    /// Wake every current waiter (`semaphore_signal_all`):
    /// the count rises by the number of waiters so each
    /// one proceeds and decrements it back.
    pub fn signal_all(&self) {
        let (lock, cvar) = &*self.state;
        let mut state = lock.lock().unwrap();
        state.count += state.waiters;
        cvar.notify_all();
    }

    /// Decrement the count, blocking until it is positive.
    pub fn wait(&self) {
        let (lock, cvar) = &*self.state;
        let mut state = lock.lock().unwrap();
        while state.count == 0 {
            state.waiters += 1;
            state = cvar.wait(state).unwrap();
            state.waiters -= 1;
        }
        state.count -= 1;
    }

    /// Decrement the count if it is positive, without blocking.
    pub fn try_wait(&self) -> bool {
        let (lock, _) = &*self.state;
        let mut state = lock.lock().unwrap();
        if state.count == 0 {
            false
        } else {
            state.count -= 1;
            true
        }
    }

    /// Decrement the count, blocking at most `timeout`. Returns
    /// true when the semaphore was acquired, false on timeout.
    pub fn wait_timeout(&self, timeout: Duration) -> bool {
        let (lock, cvar) = &*self.state;
        let mut state = lock.lock().unwrap();
        while state.count == 0 {
            state.waiters += 1;
            let (next, timed_out) = cvar.wait_timeout(state, timeout).unwrap();
            state = next;
            state.waiters -= 1;
            if timed_out.timed_out() {
                return false;
            }
        }
        state.count -= 1;
        true
    }
}

/// Semaphores by Mach name. A name either holds a
/// semaphore here or is classified by what the port
/// registry says it holds (round 19 oracle): nothing
/// or a dead name is `KERN_INVALID_NAME`, a receive
/// right alone or a port set is `KERN_INVALID_RIGHT`,
/// a send right to something else is
/// `KERN_INVALID_CAPABILITY`. Waits answer as signals
/// do.
#[derive(Debug, Default)]
pub struct SemaphoreTable {
    next_name: u32,
    semaphores: HashMap<u32, DarwinSemaphore>,
}

impl SemaphoreTable {
    pub fn new() -> Self {
        Self {
            // Names share the port namespace in XNU; the
            // table hands out its own high range so a
            // semaphore name never collides with a port
            // name the layer allocated.
            next_name: 0x4000_0000,
            semaphores: HashMap::new(),
        }
    }

    /// Whether `name` holds a semaphore.
    pub fn is_semaphore(&self, name: u32) -> bool {
        self.semaphores.contains_key(&name)
    }

    /// `semaphore_create`: validate, then hand out a
    /// name holding the new semaphore.
    pub fn create(
        &mut self,
        value: i32,
        policy: i32,
    ) -> Result<u32, SemaphoreError> {
        let sem = DarwinSemaphore::create(value, policy)?;
        let name = self.next_name;
        self.next_name += 1;
        self.semaphores.insert(name, sem);
        Ok(name)
    }

    fn lookup(
        &self,
        name: u32,
        ports: &MachPortRegistry,
    ) -> Result<&DarwinSemaphore, SemaphoreError> {
        self.semaphores.get(&name).ok_or(SemaphoreError {
            kern_return: ports.classify_name(name).kern_return(),
        })
    }

    /// `semaphore_signal`.
    pub fn signal(
        &self,
        name: u32,
        ports: &MachPortRegistry,
    ) -> Result<(), SemaphoreError> {
        self.lookup(name, ports)?.signal();
        Ok(())
    }

    /// `semaphore_signal_all`.
    pub fn signal_all(
        &self,
        name: u32,
        ports: &MachPortRegistry,
    ) -> Result<(), SemaphoreError> {
        self.lookup(name, ports)?.signal_all();
        Ok(())
    }

    /// `semaphore_wait`: blocks until the count is
    /// positive. Classification matches `signal`.
    pub fn wait(
        &self,
        name: u32,
        ports: &MachPortRegistry,
    ) -> Result<(), SemaphoreError> {
        self.lookup(name, ports)?.wait();
        Ok(())
    }

    /// `semaphore_timedwait`: `KERN_OPERATION_TIMED_OUT`
    /// when the count stays zero for `timeout`.
    pub fn timedwait(
        &self,
        name: u32,
        timeout: Duration,
        ports: &MachPortRegistry,
    ) -> Result<(), SemaphoreError> {
        if self.lookup(name, ports)?.wait_timeout(timeout) {
            Ok(())
        } else {
            Err(SemaphoreError {
                kern_return: KERN_OPERATION_TIMED_OUT,
            })
        }
    }

    /// `semaphore_wait_signal`: signal one semaphore,
    /// then wait on another. Both names are classified
    /// before either operation runs, so a bad name
    /// leaves both untouched.
    pub fn wait_signal(
        &self,
        wait_name: u32,
        signal_name: u32,
        ports: &MachPortRegistry,
    ) -> Result<(), SemaphoreError> {
        let wait_sem = self.lookup(wait_name, ports)?.clone();
        let signal_sem = self.lookup(signal_name, ports)?.clone();
        signal_sem.signal();
        wait_sem.wait();
        Ok(())
    }

    /// `semaphore_destroy`: drop the semaphore. A name
    /// holding no semaphore is classified as for
    /// signal/wait.
    pub fn destroy(
        &mut self,
        name: u32,
        ports: &MachPortRegistry,
    ) -> Result<(), SemaphoreError> {
        if self.semaphores.remove(&name).is_some() {
            Ok(())
        } else {
            Err(SemaphoreError {
                kern_return: ports.classify_name(name).kern_return(),
            })
        }
    }

    /// The count of the semaphore at `name`, for tests.
    pub fn value(&self, name: u32) -> Option<u32> {
        self.semaphores.get(&name).map(|s| s.value())
    }
}

// ---------------------------------------------------------------------
// Condition variable
// ---------------------------------------------------------------------

/// A condition variable (`pthread_cond_wait` / `pthread_cond_signal`
/// / `pthread_cond_broadcast`), wrapping `std::sync::Condvar`.
/// The caller holds the mutex; `wait` releases it while blocked
/// and re-acquires it before returning.
#[derive(Debug, Default)]
pub struct DarwinCondvar {
    inner: Condvar,
}

impl DarwinCondvar {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn wait<'a, T>(&self, guard: MutexGuard<'a, T>) -> LockResult<MutexGuard<'a, T>> {
        self.inner.wait(guard)
    }

    pub fn wait_timeout<'a, T>(
        &self,
        guard: MutexGuard<'a, T>,
        timeout: Duration,
    ) -> LockResult<(MutexGuard<'a, T>, std::sync::WaitTimeoutResult)> {
        self.inner.wait_timeout(guard, timeout)
    }

    /// Wake one waiter.
    pub fn signal(&self) {
        self.inner.notify_one();
    }

    /// Wake all waiters.
    pub fn broadcast(&self) {
        self.inner.notify_all();
    }
}

// ---------------------------------------------------------------------
// os_unfair_lock
// ---------------------------------------------------------------------

/// `os_unfair_lock`: a spin lock with no fairness and no priority
/// inheritance. That is what "unfair" means: a thread that loses
/// the race waits, and the lock makes no promise about who gets
/// it next. The holder must be a single thread and must not hold
/// the lock across a blocking call.
#[derive(Debug, Default)]
pub struct DarwinUnfairLock {
    locked: AtomicBool,
}

impl DarwinUnfairLock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn lock(&self) {
        let mut spins = 0u32;
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            std::hint::spin_loop();
            spins += 1;
            if spins % 128 == 0 {
                std::thread::yield_now();
            }
        }
    }

    pub fn try_lock(&self) -> bool {
        self.locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }

    pub fn unlock(&self) {
        self.locked.store(false, Ordering::Release);
    }

    pub fn is_locked(&self) -> bool {
        self.locked.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    #[test]
    fn semaphore_gates_a_worker_thread() {
        let sem = DarwinSemaphore::new(0);
        let worker = sem.clone();
        let done = Arc::new(AtomicU32::new(0));
        let done2 = Arc::clone(&done);
        let handle = std::thread::spawn(move || {
            worker.wait();
            done2.store(21, Ordering::SeqCst);
        });
        assert_eq!(done.load(Ordering::SeqCst), 0);
        assert!(!sem.try_wait());
        sem.signal();
        handle.join().unwrap();
        assert_eq!(done.load(Ordering::SeqCst), 21);
    }

    #[test]
    fn semaphore_wait_timeout_returns_false() {
        let sem = DarwinSemaphore::new(0);
        assert!(!sem.wait_timeout(Duration::from_millis(10)));
        sem.signal();
        assert!(sem.wait_timeout(Duration::from_millis(10)));
        assert_eq!(sem.value(), 0);
    }

    #[test]
    fn condvar_signal_wakes_one_waiter() {
        let pair = Arc::new((Mutex::new(0u32), DarwinCondvar::new()));
        let pair2 = Arc::clone(&pair);
        let handle = std::thread::spawn(move || {
            let (lock, cvar) = &*pair2;
            let mut value = lock.lock().unwrap();
            while *value == 0 {
                value = cvar.wait(value).unwrap();
            }
            *value
        });
        std::thread::sleep(Duration::from_millis(20));
        {
            let (lock, cvar) = &*pair;
            let mut value = lock.lock().unwrap();
            *value = 21;
            cvar.signal();
        }
        assert_eq!(handle.join().unwrap(), 21);
    }

    #[test]
    fn condvar_broadcast_wakes_all_waiters() {
        let pair = Arc::new((Mutex::new(false), DarwinCondvar::new()));
        let mut handles = Vec::new();
        for _ in 0..3 {
            let pair2 = Arc::clone(&pair);
            handles.push(std::thread::spawn(move || {
                let (lock, cvar) = &*pair2;
                let mut ready = lock.lock().unwrap();
                while !*ready {
                    ready = cvar.wait(ready).unwrap();
                }
            }));
        }
        std::thread::sleep(Duration::from_millis(20));
        {
            let (lock, cvar) = &*pair;
            *lock.lock().unwrap() = true;
            cvar.broadcast();
        }
        for handle in handles {
            handle.join().unwrap();
        }
    }

    #[test]
    fn unfair_lock_serializes_increments() {
        let lock = Arc::new(DarwinUnfairLock::new());
        let counter = Arc::new(AtomicU32::new(0));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let lock2 = Arc::clone(&lock);
            let counter2 = Arc::clone(&counter);
            handles.push(std::thread::spawn(move || {
                for _ in 0..100 {
                    lock2.lock();
                    counter2.fetch_add(1, Ordering::SeqCst);
                    lock2.unlock();
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(counter.load(Ordering::SeqCst), 400);
        assert!(!lock.is_locked());
        assert!(lock.try_lock());
        assert!(!lock.try_lock());
        lock.unlock();
    }
}
