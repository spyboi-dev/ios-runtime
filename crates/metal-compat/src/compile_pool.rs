//! Bounded pipeline-compile pool with per-owner fairness.
//!
//! Pipeline compiles used to run synchronously on the calling
//! guest thread: one slow compile stalled that guest outright,
//! and concurrent helpers compiling at once had no fairness
//! bound. This pool runs compiles on a fixed set of worker
//! threads and tags every job with the guest process that owns
//! it. One owner's pipeline jobs may hold at most `threads - 1`
//! workers at once, so a single process bursting slow kernels
//! always leaves a thread for the others, display owner
//! included. Library-make jobs are exempt from the cap: they
//! do not run the driver compiler, and another owner's
//! pipeline job may be waiting on one, so capping them could
//! stall the very job the free thread exists for. Exempt jobs
//! also do not count against their owner's cap.
//!
//! Scheduling is FIFO within the fairness rule: workers take
//! the earliest queued job they are allowed to run, so a capped
//! owner's queued jobs never block another owner's job behind
//! them from taking the free thread, and eligible jobs keep
//! submission order.
//!
//! Semantics follow the round 44 oracle note
//! (`docs/reference/idroid.md`, "One process's compiles leave a
//! thread to the others"); the implementation is ours. Known
//! limit, same as the oracle's: two owners with slow kernels
//! can still fill the pool between them, and a lone owner
//! compiles on `threads - 1` workers, so its burst is slower
//! than an uncapped pool would be.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{mpsc, Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;

/// Guest process that owns a compile job. Callers that do not
/// track guest processes yet use [`DEFAULT_COMPILE_OWNER`];
/// every such caller shares one fairness bucket, which is the
/// safe direction (they cap each other, never starve a tracked
/// owner).
pub type CompileOwnerId = u64;

/// Fairness bucket for callers without a guest-process id.
pub const DEFAULT_COMPILE_OWNER: CompileOwnerId = 0;

/// Worker count of the shared pool. Four matches the oracle's
/// pool; the cap then leaves one of the four to other owners.
pub const DEFAULT_COMPILE_POOL_THREADS: usize = 4;

/// What a job does, for cap purposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompileJobKind {
    /// A pipeline compile (or pre-pass) that runs the driver
    /// compiler. Counts against the owner's cap.
    Pipeline,
    /// Making a library. Does not run the driver compiler and
    /// other jobs may wait on it, so it is exempt from the cap
    /// and does not count against it.
    LibraryMake,
}

/// Pool-level failure, independent of the job's own error type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompilePoolError {
    /// The pool is shut down: the job was never accepted, or
    /// was still queued when shutdown cancelled it.
    Shutdown,
    /// The job panicked on its worker thread. The worker
    /// survives and keeps taking jobs.
    Panicked,
}

impl fmt::Display for CompilePoolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Shutdown => write!(f, "compile pool is shut down"),
            Self::Panicked => write!(f, "compile job panicked"),
        }
    }
}

impl std::error::Error for CompilePoolError {}

/// How a submitted job ended: its own error, or a pool-level
/// failure that kept it from producing one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompileJobError<E> {
    /// The job ran and returned this error.
    Job(E),
    /// The job never ran to completion (shutdown or panic).
    Pool(CompilePoolError),
}

impl<E: fmt::Display> fmt::Display for CompileJobError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Job(e) => write!(f, "{e}"),
            Self::Pool(e) => write!(f, "{e}"),
        }
    }
}

impl<E: fmt::Debug + fmt::Display> std::error::Error for CompileJobError<E> {}

struct QueuedJob {
    owner: CompileOwnerId,
    kind: CompileJobKind,
    /// Runs the job and returns the delivery of its result.
    /// The worker updates its bookkeeping before delivering,
    /// so a submitter that has its result also sees the job
    /// no longer counted as running.
    run: Box<dyn FnOnce() -> Box<dyn FnOnce() + Send> + Send>,
    /// Delivers the shutdown error to the submitter when the
    /// job is cancelled while still queued.
    cancel: Box<dyn FnOnce() + Send>,
}

#[derive(Default)]
struct State {
    queue: VecDeque<QueuedJob>,
    /// Running pipeline jobs per owner; library makes are not
    /// counted. Entries are removed at zero.
    running_pipeline_by_owner: HashMap<CompileOwnerId, usize>,
    running: usize,
    shutdown: bool,
}

struct Shared {
    state: Mutex<State>,
    work_available: Condvar,
    threads: usize,
}

impl Shared {
    /// Most pipeline jobs one owner may run at once: every
    /// worker but one. A one-thread pool cannot leave a thread
    /// to anyone, so its cap is the thread itself rather than
    /// zero (which would deadlock a lone owner).
    fn per_owner_cap(&self) -> usize {
        self.threads.saturating_sub(1).max(1)
    }

    fn eligible(&self, state: &State, job: &QueuedJob) -> bool {
        match job.kind {
            CompileJobKind::LibraryMake => true,
            CompileJobKind::Pipeline => {
                state
                    .running_pipeline_by_owner
                    .get(&job.owner)
                    .copied()
                    .unwrap_or(0)
                    < self.per_owner_cap()
            }
        }
    }
}

fn worker(shared: Arc<Shared>) {
    loop {
        let job = {
            let mut state = shared.state.lock().unwrap();
            loop {
                if state.shutdown && state.queue.is_empty() {
                    return;
                }
                // Earliest eligible job: a capped owner's jobs
                // are skipped, not head-of-line blocking.
                if let Some(index) = state
                    .queue
                    .iter()
                    .position(|job| shared.eligible(&state, job))
                {
                    let job = state.queue.remove(index).unwrap();
                    state.running += 1;
                    if job.kind == CompileJobKind::Pipeline {
                        *state
                            .running_pipeline_by_owner
                            .entry(job.owner)
                            .or_insert(0) += 1;
                    }
                    break job;
                }
                state = shared.work_available.wait(state).unwrap();
            }
        };
        let deliver = (job.run)();
        let mut state = shared.state.lock().unwrap();
        state.running -= 1;
        if job.kind == CompileJobKind::Pipeline {
            if let Some(count) = state.running_pipeline_by_owner.get_mut(&job.owner) {
                *count -= 1;
                if *count == 0 {
                    state.running_pipeline_by_owner.remove(&job.owner);
                }
            }
        }
        // A finished job may un-cap its owner's queued jobs.
        shared.work_available.notify_all();
        drop(state);
        deliver();
    }
}

/// A fixed-size compile pool. Dropping it shuts it down:
/// queued jobs are cancelled with [`CompilePoolError::Shutdown`]
/// delivered to their submitters, running jobs finish, and the
/// workers are joined.
pub struct CompilePool {
    shared: Arc<Shared>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl CompilePool {
    /// A pool with `threads` workers (clamped to at least one).
    pub fn new(threads: usize) -> Self {
        let threads = threads.max(1);
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            work_available: Condvar::new(),
            threads,
        });
        let workers = (0..threads)
            .map(|index| {
                let shared = Arc::clone(&shared);
                std::thread::Builder::new()
                    .name(format!("metal-compile-{index}"))
                    .spawn(move || worker(shared))
                    .expect("spawn compile pool worker")
            })
            .collect();
        Self {
            shared,
            workers: Mutex::new(workers),
        }
    }

    pub fn thread_count(&self) -> usize {
        self.shared.threads
    }

    /// Most pipeline jobs one owner may run at once
    /// (`thread_count - 1`, at least one).
    pub fn per_owner_cap(&self) -> usize {
        self.shared.per_owner_cap()
    }

    /// Jobs running right now, library makes included.
    pub fn running_jobs(&self) -> usize {
        self.shared.state.lock().unwrap().running
    }

    /// Jobs waiting for a worker right now.
    pub fn queued_jobs(&self) -> usize {
        self.shared.state.lock().unwrap().queue.len()
    }

    /// Pipeline jobs of `owner` running right now.
    pub fn running_pipeline_jobs(&self, owner: CompileOwnerId) -> usize {
        self.shared
            .state
            .lock()
            .unwrap()
            .running_pipeline_by_owner
            .get(&owner)
            .copied()
            .unwrap_or(0)
    }

    /// Queue `job` for `owner`. The returned receiver gets the
    /// job's own result, or a [`CompileJobError::Pool`] failure
    /// if the job panics or shutdown cancels it while queued.
    /// Submitting after shutdown fails immediately.
    pub fn submit<T, E, F>(
        &self,
        owner: CompileOwnerId,
        kind: CompileJobKind,
        job: F,
    ) -> Result<mpsc::Receiver<Result<T, CompileJobError<E>>>, CompilePoolError>
    where
        F: FnOnce() -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: Send + 'static,
    {
        let (sender, receiver) = mpsc::channel();
        let run_sender = sender.clone();
        let queued = QueuedJob {
            owner,
            kind,
            run: Box::new(move || {
                let result = match catch_unwind(AssertUnwindSafe(job)) {
                    Ok(Ok(value)) => Ok(value),
                    Ok(Err(error)) => Err(CompileJobError::Job(error)),
                    Err(_) => Err(CompileJobError::Pool(CompilePoolError::Panicked)),
                };
                Box::new(move || {
                    let _ = run_sender.send(result);
                })
            }),
            cancel: Box::new(move || {
                let _ = sender.send(Err(CompileJobError::Pool(CompilePoolError::Shutdown)));
            }),
        };
        let mut state = self.shared.state.lock().unwrap();
        if state.shutdown {
            return Err(CompilePoolError::Shutdown);
        }
        state.queue.push_back(queued);
        self.shared.work_available.notify_all();
        Ok(receiver)
    }

    /// Submit and block the caller until the job ends. This is
    /// the synchronous shape existing pipeline creation expects;
    /// the compile itself still runs on a pool worker under the
    /// fairness cap, so a bursting owner queues here instead of
    /// holding every thread.
    pub fn submit_blocking<T, E, F>(
        &self,
        owner: CompileOwnerId,
        kind: CompileJobKind,
        job: F,
    ) -> Result<T, CompileJobError<E>>
    where
        F: FnOnce() -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: Send + 'static,
    {
        let receiver = self
            .submit(owner, kind, job)
            .map_err(CompileJobError::Pool)?;
        receiver
            .recv()
            .unwrap_or(Err(CompileJobError::Pool(CompilePoolError::Shutdown)))
    }

    /// Stop accepting jobs, cancel everything still queued
    /// (submitters get [`CompilePoolError::Shutdown`]), let
    /// running jobs finish, and join the workers. Idempotent;
    /// also runs on drop.
    pub fn shutdown(&self) {
        let cancelled: Vec<QueuedJob> = {
            let mut state = self.shared.state.lock().unwrap();
            if state.shutdown {
                Vec::new()
            } else {
                state.shutdown = true;
                state.queue.drain(..).collect()
            }
        };
        self.shared.work_available.notify_all();
        for job in cancelled {
            (job.cancel)();
        }
        let workers: Vec<JoinHandle<()>> = {
            let mut workers = self.workers.lock().unwrap();
            std::mem::take(&mut *workers)
        };
        for worker in workers {
            let _ = worker.join();
        }
    }
}

impl Default for CompilePool {
    fn default() -> Self {
        Self::new(DEFAULT_COMPILE_POOL_THREADS)
    }
}

impl Drop for CompilePool {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The process-wide pool pipeline creation compiles through.
/// Created on first use with [`DEFAULT_COMPILE_POOL_THREADS`]
/// workers; never shut down, it lives as long as the process.
pub fn shared_compile_pool() -> &'static CompilePool {
    static POOL: OnceLock<CompilePool> = OnceLock::new();
    POOL.get_or_init(CompilePool::default)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    const OWNER_A: CompileOwnerId = 1;
    const OWNER_B: CompileOwnerId = 2;

    /// A job that announces it started, then blocks until
    /// released. Returns the receiver for its result.
    fn slow_job(
        pool: &CompilePool,
        owner: CompileOwnerId,
        kind: CompileJobKind,
        value: u32,
        started: &mpsc::Sender<u32>,
    ) -> (
        mpsc::Sender<()>,
        mpsc::Receiver<Result<u32, CompileJobError<String>>>,
    ) {
        let (release, released) = mpsc::channel::<()>();
        let started = started.clone();
        let receiver = pool
            .submit(owner, kind, move || {
                let _ = started.send(value);
                let _ = released.recv();
                Ok(value)
            })
            .unwrap();
        (release, receiver)
    }

    #[test]
    fn one_owner_never_holds_every_thread() {
        let pool = CompilePool::new(4);
        assert_eq!(pool.per_owner_cap(), 3);
        let (started_tx, started_rx) = mpsc::channel::<u32>();
        // Owner A bursts four slow pipeline jobs; only pool-1
        // may run, the fourth stays queued.
        let mut releases = Vec::new();
        let mut a_receivers = Vec::new();
        for value in 0..4 {
            let (release, receiver) =
                slow_job(&pool, OWNER_A, CompileJobKind::Pipeline, value, &started_tx);
            releases.push(release);
            a_receivers.push(receiver);
        }
        let mut started: Vec<u32> = (0..3).map(|_| started_rx.recv().unwrap()).collect();
        started.sort_unstable();
        assert_eq!(started, vec![0, 1, 2]);
        assert_eq!(pool.running_pipeline_jobs(OWNER_A), 3);
        assert_eq!(pool.queued_jobs(), 1);

        // The free thread takes owner B's job even though A's
        // queued job is ahead of it: B completes while every A
        // job is still blocked.
        let b = pool
            .submit(OWNER_B, CompileJobKind::Pipeline, || Ok::<u32, String>(99))
            .unwrap();
        assert_eq!(b.recv().unwrap(), Ok(99));
        assert_eq!(pool.queued_jobs(), 1, "A's fourth job still capped");
        assert_eq!(pool.running_pipeline_jobs(OWNER_A), 3);

        // Releasing one A job un-caps the fourth, which then
        // starts on the freed slot.
        releases[0].send(()).unwrap();
        assert_eq!(started_rx.recv().unwrap(), 3);
        for release in &releases[1..] {
            release.send(()).unwrap();
        }
        for (value, receiver) in a_receivers.into_iter().enumerate() {
            assert_eq!(receiver.recv().unwrap(), Ok(value as u32));
        }
    }

    #[test]
    fn cap_is_pool_minus_one_not_pool() {
        // Two threads: one owner gets exactly one, never both.
        let pool = CompilePool::new(2);
        assert_eq!(pool.per_owner_cap(), 1);
        let (started_tx, started_rx) = mpsc::channel::<u32>();
        let (release1, first) = slow_job(&pool, OWNER_A, CompileJobKind::Pipeline, 1, &started_tx);
        let (release2, second) = slow_job(&pool, OWNER_A, CompileJobKind::Pipeline, 2, &started_tx);
        assert_eq!(started_rx.recv().unwrap(), 1);
        // B's job completing on the second thread proves the
        // second A job did not take it.
        let b = pool
            .submit_blocking(OWNER_B, CompileJobKind::Pipeline, || Ok::<u32, String>(7))
            .unwrap();
        assert_eq!(b, 7);
        assert_eq!(pool.running_pipeline_jobs(OWNER_A), 1);
        assert_eq!(pool.queued_jobs(), 1);
        release1.send(()).unwrap();
        assert_eq!(started_rx.recv().unwrap(), 2);
        release2.send(()).unwrap();
        assert_eq!(first.recv().unwrap(), Ok(1));
        assert_eq!(second.recv().unwrap(), Ok(2));
    }

    #[test]
    fn library_makes_are_exempt_from_the_cap() {
        let pool = CompilePool::new(2);
        let (started_tx, started_rx) = mpsc::channel::<u32>();
        // A fills its cap (1) with a slow pipeline job and
        // queues another pipeline job behind the cap.
        let (release_pipe, pipe) =
            slow_job(&pool, OWNER_A, CompileJobKind::Pipeline, 1, &started_tx);
        let (release_queued, queued) =
            slow_job(&pool, OWNER_A, CompileJobKind::Pipeline, 2, &started_tx);
        assert_eq!(started_rx.recv().unwrap(), 1);
        // A's library make runs on the free thread despite A
        // being at cap, ahead of A's capped pipeline job.
        let library = pool
            .submit_blocking(OWNER_A, CompileJobKind::LibraryMake, || {
                Ok::<u32, String>(3)
            })
            .unwrap();
        assert_eq!(library, 3);
        assert_eq!(pool.queued_jobs(), 1, "capped pipeline job still queued");
        release_pipe.send(()).unwrap();
        assert_eq!(started_rx.recv().unwrap(), 2);
        release_queued.send(()).unwrap();
        assert_eq!(pipe.recv().unwrap(), Ok(1));
        assert_eq!(queued.recv().unwrap(), Ok(2));
    }

    #[test]
    fn library_makes_do_not_count_against_the_cap() {
        let pool = CompilePool::new(2);
        let (started_tx, started_rx) = mpsc::channel::<u32>();
        // A's slow library make holds one thread; A's pipeline
        // job still gets the other, because the library make
        // does not consume A's cap slot.
        let (release_lib, library) =
            slow_job(&pool, OWNER_A, CompileJobKind::LibraryMake, 1, &started_tx);
        assert_eq!(started_rx.recv().unwrap(), 1);
        assert_eq!(pool.running_pipeline_jobs(OWNER_A), 0);
        let pipe = pool
            .submit_blocking(OWNER_A, CompileJobKind::Pipeline, || Ok::<u32, String>(2))
            .unwrap();
        assert_eq!(pipe, 2);
        release_lib.send(()).unwrap();
        assert_eq!(library.recv().unwrap(), Ok(1));
    }

    #[test]
    fn eligible_jobs_keep_fifo_order() {
        let pool = CompilePool::new(2);
        let (started_tx, started_rx) = mpsc::channel::<u32>();
        let (release1, first) = slow_job(&pool, OWNER_A, CompileJobKind::Pipeline, 1, &started_tx);
        let (release2, second) = slow_job(&pool, OWNER_A, CompileJobKind::Pipeline, 2, &started_tx);
        let (release3, third) = slow_job(&pool, OWNER_A, CompileJobKind::Pipeline, 3, &started_tx);
        assert_eq!(started_rx.recv().unwrap(), 1);
        release1.send(()).unwrap();
        // Job 2 starts before job 3; job 3 is then capped
        // (job 2 holds A's one slot) even with a thread idle.
        assert_eq!(started_rx.recv().unwrap(), 2);
        assert_eq!(pool.queued_jobs(), 1);
        release2.send(()).unwrap();
        assert_eq!(started_rx.recv().unwrap(), 3);
        release3.send(()).unwrap();
        assert_eq!(first.recv().unwrap(), Ok(1));
        assert_eq!(second.recv().unwrap(), Ok(2));
        assert_eq!(third.recv().unwrap(), Ok(3));
    }

    #[test]
    fn results_and_errors_reach_the_right_submitter() {
        let pool = CompilePool::new(4);
        // Hold every submitter at a barrier so the jobs race,
        // then check each receiver got its own outcome.
        let barrier = Arc::new(Barrier::new(4));
        let mut receivers = Vec::new();
        for value in 0..4u32 {
            let barrier = Arc::clone(&barrier);
            let owner = if value % 2 == 0 { OWNER_A } else { OWNER_B };
            receivers.push(
                pool.submit(owner, CompileJobKind::Pipeline, move || {
                    barrier.wait();
                    if value % 2 == 0 {
                        Ok(value)
                    } else {
                        Err(format!("job {value} failed"))
                    }
                })
                .unwrap(),
            );
        }
        assert_eq!(receivers[0].recv().unwrap(), Ok(0));
        assert_eq!(
            receivers[1].recv().unwrap(),
            Err(CompileJobError::Job("job 1 failed".to_string()))
        );
        assert_eq!(receivers[2].recv().unwrap(), Ok(2));
        assert_eq!(
            receivers[3].recv().unwrap(),
            Err(CompileJobError::Job("job 3 failed".to_string()))
        );
    }

    #[test]
    fn a_panicking_job_reports_and_the_pool_survives() {
        let pool = CompilePool::new(2);
        let panicked = pool
            .submit(
                OWNER_A,
                CompileJobKind::Pipeline,
                || -> Result<u32, String> {
                    panic!("driver compiler exploded");
                },
            )
            .unwrap();
        assert_eq!(
            panicked.recv().unwrap(),
            Err(CompileJobError::Pool(CompilePoolError::Panicked))
        );
        let after = pool
            .submit_blocking(OWNER_A, CompileJobKind::Pipeline, || Ok::<u32, String>(5))
            .unwrap();
        assert_eq!(after, 5);
        assert_eq!(pool.running_jobs(), 0);
    }

    #[test]
    fn shutdown_cancels_queued_and_joins_workers() {
        let pool = Arc::new(CompilePool::new(2));
        let (started_tx, started_rx) = mpsc::channel::<u32>();
        // Both threads busy with slow jobs from two owners.
        let (release_a, a) = slow_job(&pool, OWNER_A, CompileJobKind::Pipeline, 1, &started_tx);
        let (release_b, b) = slow_job(&pool, OWNER_B, CompileJobKind::Pipeline, 2, &started_tx);
        let mut started: Vec<u32> = (0..2).map(|_| started_rx.recv().unwrap()).collect();
        started.sort_unstable();
        assert_eq!(started, vec![1, 2]);
        // A third job queues behind them.
        let queued = pool
            .submit(OWNER_A, CompileJobKind::Pipeline, || Ok::<u32, String>(3))
            .unwrap();
        assert_eq!(pool.queued_jobs(), 1);

        let shutdown_pool = Arc::clone(&pool);
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let shutdown_thread = std::thread::spawn(move || {
            shutdown_pool.shutdown();
            let _ = done_tx.send(());
        });
        // The queued job is cancelled with a typed shutdown
        // error while the running jobs are still blocked.
        assert_eq!(
            queued.recv().unwrap(),
            Err(CompileJobError::Pool(CompilePoolError::Shutdown))
        );
        // New submissions are refused once shutdown has begun.
        assert_eq!(
            pool.submit(OWNER_A, CompileJobKind::Pipeline, || Ok::<u32, String>(4))
                .err(),
            Some(CompilePoolError::Shutdown)
        );
        // Shutdown waits for the running jobs, then joins.
        release_a.send(()).unwrap();
        release_b.send(()).unwrap();
        assert_eq!(a.recv().unwrap(), Ok(1));
        assert_eq!(b.recv().unwrap(), Ok(2));
        done_rx.recv().unwrap();
        shutdown_thread.join().unwrap();
        // Idempotent: a second shutdown (and the drop) is a
        // no-op, not a hang or panic.
        pool.shutdown();
    }

    #[test]
    fn compute_pipeline_creation_compiles_through_the_pool() {
        use crate::compute::compile_kernel_to_spirv;
        use crate::msl::MslKernel;
        use crate::MTLComputePipelineState;

        let kernel = MslKernel::parse(
            r#"
            kernel void add_arrays(device const float *a [[buffer(0)]], device const float *b [[buffer(1)]], device float *out [[buffer(2)]], uint gid [[thread_position_in_grid]]) {
                out[gid] = a[gid] + b[gid];
            }
        "#,
        )
        .unwrap();
        let direct = compile_kernel_to_spirv(&kernel).unwrap();
        // The synchronous API is unchanged and produces the
        // same module; the compile ran on a shared-pool worker.
        let pipeline = MTLComputePipelineState::new(1, "add", &kernel).unwrap();
        assert_eq!(*pipeline.prepare_dispatch().unwrap(), direct);
        assert_eq!(pipeline.kernel_name, "add_arrays");
        // Two owners creating pipelines concurrently both get
        // their own correct module back.
        let mut handles = Vec::new();
        for owner in [OWNER_A, OWNER_B] {
            let kernel = kernel.clone();
            handles.push(std::thread::spawn(move || {
                MTLComputePipelineState::new_for_owner(owner, 2, "add", &kernel)
                    .unwrap()
                    .prepare_dispatch()
                    .unwrap()
                    .as_ref()
                    .clone()
            }));
        }
        for handle in handles {
            assert_eq!(handle.join().unwrap(), direct);
        }
    }

    #[test]
    fn blocking_submit_waits_for_the_result() {
        let pool = CompilePool::new(4);
        let value = pool
            .submit_blocking(OWNER_A, CompileJobKind::Pipeline, || Ok::<u32, String>(42))
            .unwrap();
        assert_eq!(value, 42);
        let error = pool
            .submit_blocking(OWNER_A, CompileJobKind::Pipeline, || {
                Err::<u32, String>("nope".to_string())
            })
            .unwrap_err();
        assert_eq!(error, CompileJobError::Job("nope".to_string()));
    }
}
