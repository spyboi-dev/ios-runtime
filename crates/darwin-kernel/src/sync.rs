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

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, LockResult, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------
// Semaphore
// ---------------------------------------------------------------------

#[derive(Debug)]
struct SemState {
    count: u32,
    /// Set by `destroy`: the semaphore object is gone. Waiters
    /// already blocked wake with `Terminated`; later waits
    /// answer `Terminated` at once. The count is left in
    /// place for inspection but is never consumed again.
    destroyed: bool,
}

/// The four ways a semaphore wait can end. XNU keeps these
/// distinct end to end (`KERN_SUCCESS`, `KERN_OPERATION_TIMED_OUT`,
/// `KERN_ABORTED`, `KERN_TERMINATED`): a signal ending the wait
/// is not a wake, and a destroyed semaphore is not an
/// interruption. Only `Acquired` consumes the count; abort,
/// destroy, and timeout leave it untouched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemWaitOutcome {
    /// The count was positive and this wait consumed one unit.
    Acquired,
    /// The deadline passed with the count still zero.
    Timeout,
    /// A signal aborted the wait (`KERN_ABORTED`); the BSD
    /// layer above reports `EINTR`. The count was not consumed.
    Aborted,
    /// The semaphore was destroyed (`KERN_TERMINATED`); the
    /// BSD layer above reports `EINVAL`. The count was not
    /// consumed.
    Terminated,
}

impl SemWaitOutcome {
    /// The Mach `kern_return_t` this outcome carries.
    pub fn kern_return(self) -> i32 {
        match self {
            SemWaitOutcome::Acquired => 0,    // KERN_SUCCESS
            SemWaitOutcome::Timeout => 49,    // KERN_OPERATION_TIMED_OUT
            SemWaitOutcome::Aborted => 14,    // KERN_ABORTED
            SemWaitOutcome::Terminated => 37, // KERN_TERMINATED
        }
    }
}

/// Abort handle for one blocked wait: the seam a pending
/// signal pulls to end the wait early. Create one per wait,
/// hand a clone to whoever delivers signals for that thread,
/// and pass it to `wait_outcome`. `abort` is sticky: aborting
/// before the wait starts still ends it (a signal already
/// pending when the wait is entered), and aborting after it
/// returned is a no-op. One handle serves one wait; make a
/// fresh handle for the next wait so a delivered signal does
/// not abort a later, unrelated wait.
#[derive(Debug, Clone, Default)]
pub struct WaitAbort {
    inner: Arc<WaitAbortInner>,
}

#[derive(Debug, Default)]
struct WaitAbortInner {
    aborted: AtomicBool,
    /// Semaphores a waiter using this handle is blocked on,
    /// so `abort` can wake them. Weak: a finished wait's
    /// semaphore is not kept alive by the handle.
    waiting_on: Mutex<Vec<Weak<(Mutex<SemState>, Condvar)>>>,
}

impl WaitAbort {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_aborted(&self) -> bool {
        self.inner.aborted.load(Ordering::SeqCst)
    }

    /// End the wait this handle was handed to, with
    /// `SemWaitOutcome::Aborted`. Safe to call from any
    /// thread, before, during, or after the wait.
    pub fn abort(&self) {
        // Flag first, then snapshot the wake list: a waiter
        // registers itself before checking the flag, so it
        // either sees the flag set or is in this snapshot and
        // gets woken. There is no window where it blocks
        // past the abort.
        self.inner.aborted.store(true, Ordering::SeqCst);
        let targets: Vec<_> = self
            .inner
            .waiting_on
            .lock()
            .unwrap()
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        for target in targets {
            let (lock, cvar) = &*target;
            // Take the semaphore lock before notifying: the
            // waiter holds it from its flag check until the
            // condvar wait releases it atomically, so this
            // notify cannot slip between check and block.
            let _guard = lock.lock().unwrap();
            cvar.notify_all();
        }
    }

    fn register(&self, state: &Arc<(Mutex<SemState>, Condvar)>) {
        self.inner
            .waiting_on
            .lock()
            .unwrap()
            .push(Arc::downgrade(state));
    }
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
                    destroyed: false,
                }),
                Condvar::new(),
            )),
        }
    }

    /// The current count, for tests.
    pub fn value(&self) -> u32 {
        self.state.0.lock().unwrap().count
    }

    pub fn is_destroyed(&self) -> bool {
        self.state.0.lock().unwrap().destroyed
    }

    /// Increment the count and wake one waiter. Signalling a
    /// destroyed semaphore does nothing and returns false:
    /// the object is gone, so no count accrues for a later
    /// wait to consume.
    pub fn signal(&self) -> bool {
        let (lock, cvar) = &*self.state;
        let mut state = lock.lock().unwrap();
        if state.destroyed {
            return false;
        }
        state.count += 1;
        cvar.notify_one();
        true
    }

    /// Destroy the semaphore (`semaphore_destroy`): every
    /// blocked waiter wakes with `Terminated`, and later
    /// waits answer `Terminated` without consuming the
    /// count. Idempotent; returns false when already
    /// destroyed.
    pub fn destroy(&self) -> bool {
        let (lock, cvar) = &*self.state;
        let mut state = lock.lock().unwrap();
        if state.destroyed {
            return false;
        }
        state.destroyed = true;
        cvar.notify_all();
        true
    }

    /// Wait for one unit, reporting how the wait ended.
    ///
    /// `timeout` bounds the block (`None` waits until acquired,
    /// aborted, or destroyed); `abort` is the pending-signal
    /// seam for this wait. Precedence, matching XNU: a
    /// destroyed semaphore answers `Terminated` even with a
    /// positive count (the object is gone). A wait that never
    /// has to block acquires a positive count even if a signal
    /// is already pending, because no wait was entered for the
    /// signal to interrupt. Once blocked, abort and destroy
    /// outrank a count that arrives at the same moment, so an
    /// interrupted wait never consumes a unit another waiter
    /// could take.
    pub fn wait_outcome(
        &self,
        timeout: Option<Duration>,
        abort: Option<&WaitAbort>,
    ) -> SemWaitOutcome {
        if let Some(abort) = abort {
            abort.register(&self.state);
        }
        let deadline = timeout.map(|t| Instant::now() + t);
        let (lock, cvar) = &*self.state;
        let mut state = lock.lock().unwrap();
        let mut blocked = false;
        loop {
            if state.destroyed {
                return SemWaitOutcome::Terminated;
            }
            if blocked {
                if abort.is_some_and(|a| a.is_aborted()) {
                    return SemWaitOutcome::Aborted;
                }
                if state.count > 0 {
                    state.count -= 1;
                    return SemWaitOutcome::Acquired;
                }
            } else {
                if state.count > 0 {
                    state.count -= 1;
                    return SemWaitOutcome::Acquired;
                }
                if abort.is_some_and(|a| a.is_aborted()) {
                    return SemWaitOutcome::Aborted;
                }
            }
            match deadline {
                None => {
                    blocked = true;
                    state = cvar.wait(state).unwrap();
                }
                Some(deadline) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return SemWaitOutcome::Timeout;
                    }
                    blocked = true;
                    let (next, _) = cvar.wait_timeout(state, remaining).unwrap();
                    state = next;
                }
            }
        }
    }

    /// Decrement the count, blocking until it is positive.
    /// Returns without acquiring if the semaphore is
    /// destroyed while blocked, rather than hanging on a
    /// dead object; callers that must tell the two apart use
    /// `wait_outcome`.
    pub fn wait(&self) {
        let _ = self.wait_outcome(None, None);
    }

    /// Decrement the count if it is positive, without blocking.
    /// A destroyed semaphore never grants.
    pub fn try_wait(&self) -> bool {
        let (lock, _) = &*self.state;
        let mut state = lock.lock().unwrap();
        if state.destroyed || state.count == 0 {
            false
        } else {
            state.count -= 1;
            true
        }
    }

    /// Decrement the count, blocking at most `timeout`. Returns
    /// true when the semaphore was acquired, false on timeout
    /// or destruction.
    pub fn wait_timeout(&self, timeout: Duration) -> bool {
        self.wait_outcome(Some(timeout), None) == SemWaitOutcome::Acquired
    }
}

// ---------------------------------------------------------------------
// nanosleep over an abortable wait
// ---------------------------------------------------------------------

/// How an abortable sleep ended. `Interrupted` is the
/// `EINTR` answer: the caller reports the remaining time so
/// the guest can resume the sleep after its handler runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NanosleepOutcome {
    /// The full interval elapsed.
    Completed,
    /// A signal ended the sleep early; `remaining` is the
    /// unslept part of the request.
    Interrupted { remaining: Duration },
}

/// Sleep for `requested`, ending early when `abort` fires.
/// On Darwin `nanosleep` rides a Mach semaphore wait, so it
/// inherits the wait's abort: treating the interruption as a
/// wake and re-sleeping would make the sleep uninterruptible
/// and it would never report `EINTR` with the remainder.
/// Here the sleep is a timed wait on a zero-count semaphore
/// nobody signals, so only the deadline or the abort ends it.
pub fn nanosleep_abortable(requested: Duration, abort: &WaitAbort) -> NanosleepOutcome {
    // A signal already pending at entry interrupts before
    // any of the interval is slept: the remainder is the
    // whole request, exactly.
    if abort.is_aborted() && !requested.is_zero() {
        return NanosleepOutcome::Interrupted {
            remaining: requested,
        };
    }
    let sem = DarwinSemaphore::new(0);
    let started = Instant::now();
    match sem.wait_outcome(Some(requested), Some(abort)) {
        SemWaitOutcome::Aborted => NanosleepOutcome::Interrupted {
            remaining: requested.saturating_sub(started.elapsed()),
        },
        // Timeout is the deadline arriving: the sleep ran
        // its full interval. Acquired and Terminated cannot
        // happen (nothing signals or destroys this private
        // semaphore); if they ever did, the interval did not
        // elapse, so report what is left rather than claim
        // completion.
        SemWaitOutcome::Timeout => NanosleepOutcome::Completed,
        _ => NanosleepOutcome::Interrupted {
            remaining: requested.saturating_sub(started.elapsed()),
        },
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
    fn signal_during_wait_aborts_without_consuming_count() {
        // Probe: a signal ending a blocked wait is Aborted
        // (KERN_ABORTED -> EINTR above), not a wake, and the
        // unit signalled afterwards is still there to take.
        let sem = DarwinSemaphore::new(0);
        let abort = WaitAbort::new();
        let waiter_sem = sem.clone();
        let waiter_abort = abort.clone();
        let handle = std::thread::spawn(move || waiter_sem.wait_outcome(None, Some(&waiter_abort)));
        std::thread::sleep(Duration::from_millis(20));
        abort.abort();
        let outcome = handle.join().unwrap();
        assert_eq!(outcome, SemWaitOutcome::Aborted);
        assert_eq!(outcome.kern_return(), 14);
        assert_eq!(sem.value(), 0);
        // The aborted waiter consumed nothing: the next unit
        // goes to the next wait, whole.
        assert!(sem.signal());
        assert_eq!(sem.value(), 1);
        assert_eq!(
            sem.wait_outcome(Some(Duration::from_millis(10)), None),
            SemWaitOutcome::Acquired
        );
        assert_eq!(sem.value(), 0);
    }

    #[test]
    fn pending_signal_aborts_at_entry_but_available_count_acquires() {
        // A signal already pending when the wait is entered
        // aborts a wait that would block...
        let sem = DarwinSemaphore::new(0);
        let abort = WaitAbort::new();
        abort.abort();
        assert_eq!(
            sem.wait_outcome(None, Some(&abort)),
            SemWaitOutcome::Aborted
        );
        assert_eq!(sem.value(), 0);
        // ...but a wait that never blocks was never entered,
        // so there is nothing for the signal to interrupt:
        // it acquires and consumes, like __semwait_signal
        // with a positive condition count.
        let sem = DarwinSemaphore::new(1);
        assert_eq!(
            sem.wait_outcome(None, Some(&abort)),
            SemWaitOutcome::Acquired
        );
        assert_eq!(sem.value(), 0);
    }

    #[test]
    fn destroy_during_wait_terminates_without_consuming_count() {
        // Probe: destruction is its own outcome
        // (KERN_TERMINATED -> EINVAL above), distinct from
        // abort, and consumes nothing.
        let sem = DarwinSemaphore::new(0);
        let waiter = sem.clone();
        let handle = std::thread::spawn(move || waiter.wait_outcome(None, None));
        std::thread::sleep(Duration::from_millis(20));
        assert!(sem.destroy());
        let outcome = handle.join().unwrap();
        assert_eq!(outcome, SemWaitOutcome::Terminated);
        assert_eq!(outcome.kern_return(), 37);
        // Destroy is idempotent, later waits terminate at
        // once, and signalling the dead object accrues no
        // count for anyone to consume.
        assert!(!sem.destroy());
        assert!(sem.is_destroyed());
        assert!(!sem.signal());
        assert_eq!(sem.value(), 0);
        assert_eq!(sem.wait_outcome(None, None), SemWaitOutcome::Terminated);
        assert!(!sem.try_wait());
        assert!(!sem.wait_timeout(Duration::from_millis(10)));
    }

    #[test]
    fn destroyed_semaphore_terminates_even_with_positive_count() {
        let sem = DarwinSemaphore::new(2);
        assert!(sem.destroy());
        assert_eq!(sem.wait_outcome(None, None), SemWaitOutcome::Terminated);
        assert_eq!(sem.value(), 2, "count left unconsumed");
    }

    #[test]
    fn timeout_and_normal_wake_unchanged() {
        // Probe: the two pre-existing outcomes keep their
        // meaning beside the new ones.
        let sem = DarwinSemaphore::new(0);
        let outcome = sem.wait_outcome(Some(Duration::from_millis(10)), None);
        assert_eq!(outcome, SemWaitOutcome::Timeout);
        assert_eq!(outcome.kern_return(), 49);
        assert_eq!(sem.value(), 0);
        let waiter = sem.clone();
        let handle =
            std::thread::spawn(move || waiter.wait_outcome(Some(Duration::from_secs(5)), None));
        std::thread::sleep(Duration::from_millis(20));
        assert!(sem.signal());
        assert_eq!(handle.join().unwrap(), SemWaitOutcome::Acquired);
        assert_eq!(sem.value(), 0);
    }

    #[test]
    fn nanosleep_abort_reports_eintr_remainder() {
        // Probe: a signal mid-sleep ends it early with the
        // unslept remainder, instead of re-sleeping to the
        // full interval.
        let abort = WaitAbort::new();
        let sleeper_abort = abort.clone();
        let handle =
            std::thread::spawn(move || nanosleep_abortable(Duration::from_secs(5), &sleeper_abort));
        std::thread::sleep(Duration::from_millis(30));
        abort.abort();
        match handle.join().unwrap() {
            NanosleepOutcome::Interrupted { remaining } => {
                assert!(remaining > Duration::from_secs(4));
                assert!(remaining < Duration::from_secs(5));
            }
            other => panic!("expected Interrupted, got {other:?}"),
        }
        // An uninterrupted sleep completes; a signal pending
        // at entry interrupts with the whole request left.
        let abort = WaitAbort::new();
        assert_eq!(
            nanosleep_abortable(Duration::from_millis(10), &abort),
            NanosleepOutcome::Completed
        );
        abort.abort();
        assert_eq!(
            nanosleep_abortable(Duration::from_secs(3), &abort),
            NanosleepOutcome::Interrupted {
                remaining: Duration::from_secs(3)
            }
        );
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
