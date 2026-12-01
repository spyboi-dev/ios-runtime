//! Combine round 2: more operators, more schedulers, and
//! cancellation helpers.
//!
//! Operators follow the same push model as the rest of the crate:
//! values flow downstream on subscribe, there is no completion
//! channel, and time-based behaviour runs on the caller-driven
//! `ManualClock` so delivery is exact instead of wall-clock racy.
//! `buffer` is the one exception to pure push: it holds values
//! until `drain` runs, which is how a bounded buffer behaves when
//! the downstream has not asked for values yet.

use crate::operators::{CombineError, ManualClock};
use crate::{AnyCancellable, AnyPublisher, CancellableSet, Scheduler};
use std::collections::VecDeque;
use std::ops::Range;
use std::sync::{Arc, Mutex};

// ------------------------------------------------------------ operators

impl<T: Clone + Send + 'static> AnyPublisher<T> {
    /// `compactMap`: transform and drop the `None`s.
    pub fn compact_map<U: Clone + Send + 'static, F: Fn(T) -> Option<U> + Send + Sync + 'static>(
        &self,
        f: F,
    ) -> AnyPublisher<U> {
        let subscribe = self.subscribe.clone();
        let f = Arc::new(f);
        AnyPublisher::new(move |downstream: Box<dyn Fn(U) + Send + 'static>| {
            let f = f.clone();
            subscribe(Box::new(move |value| {
                if let Some(mapped) = f(value) {
                    downstream(mapped);
                }
            }))
        })
    }

    /// `dropFirst(n)`: skip the first `n` values.
    pub fn drop_first(&self, count: usize) -> AnyPublisher<T> {
        let subscribe = self.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let seen = Arc::new(Mutex::new(0usize));
            subscribe(Box::new(move |value| {
                let mut seen = seen.lock().unwrap();
                *seen += 1;
                if *seen > count {
                    downstream(value);
                }
            }))
        })
    }

    /// `drop(while:)`: skip values while `pred` holds, then pass
    /// everything through, including later values that match again.
    pub fn drop_while<F: Fn(&T) -> bool + Send + Sync + 'static>(
        &self,
        pred: F,
    ) -> AnyPublisher<T> {
        let subscribe = self.subscribe.clone();
        let pred = Arc::new(pred);
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let pred = pred.clone();
            let dropping = Arc::new(Mutex::new(true));
            subscribe(Box::new(move |value| {
                let mut dropping = dropping.lock().unwrap();
                if *dropping && pred(&value) {
                    return;
                }
                *dropping = false;
                downstream(value);
            }))
        })
    }

    /// `prefix(n)`: the first `n` values, then silence.
    pub fn prefix(&self, count: usize) -> AnyPublisher<T> {
        let subscribe = self.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let delivered = Arc::new(Mutex::new(0usize));
            subscribe(Box::new(move |value| {
                let mut delivered = delivered.lock().unwrap();
                if *delivered < count {
                    *delivered += 1;
                    downstream(value);
                }
            }))
        })
    }

    /// `prefix(while:)`: values while `pred` holds, then silence.
    /// The first value that fails the predicate ends the stream.
    pub fn prefix_while<F: Fn(&T) -> bool + Send + Sync + 'static>(
        &self,
        pred: F,
    ) -> AnyPublisher<T> {
        let subscribe = self.subscribe.clone();
        let pred = Arc::new(pred);
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let pred = pred.clone();
            let done = Arc::new(Mutex::new(false));
            subscribe(Box::new(move |value| {
                let mut done = done.lock().unwrap();
                if *done {
                    return;
                }
                if pred(&value) {
                    downstream(value);
                } else {
                    *done = true;
                }
            }))
        })
    }

    /// `ignoreOutput`: one `()` per upstream value, values
    /// discarded.
    pub fn ignore_output(&self) -> AnyPublisher<()> {
        let subscribe = self.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(()) + Send + 'static>| {
            subscribe(Box::new(move |_| downstream(())))
        })
    }

    /// `handleEvents`: run `on_receive` for every value and
    /// `on_subscribe` once when the subscription starts. Neither
    /// callback changes the values.
    pub fn handle_events(
        &self,
        on_receive: impl Fn(&T) + Send + Sync + 'static,
        on_subscribe: impl Fn() + Send + Sync + 'static,
    ) -> AnyPublisher<T> {
        let subscribe = self.subscribe.clone();
        let on_receive = Arc::new(on_receive);
        let on_subscribe = Arc::new(on_subscribe);
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            on_subscribe();
            let on_receive = on_receive.clone();
            subscribe(Box::new(move |value| {
                on_receive(&value);
                downstream(value);
            }))
        })
    }

    /// `first(where:)`: the first value matching `pred`, then
    /// silence. Later matches are ignored.
    pub fn first_where<F: Fn(&T) -> bool + Send + Sync + 'static>(
        &self,
        pred: F,
    ) -> AnyPublisher<T> {
        let subscribe = self.subscribe.clone();
        let pred = Arc::new(pred);
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let pred = pred.clone();
            let found = Arc::new(Mutex::new(false));
            subscribe(Box::new(move |value| {
                let mut found = found.lock().unwrap();
                if !*found && pred(&value) {
                    *found = true;
                    downstream(value);
                }
            }))
        })
    }

    /// `output(at:)`: only the value at zero-based `index`.
    pub fn output_at(&self, index: usize) -> AnyPublisher<T> {
        let subscribe = self.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let seen = Arc::new(Mutex::new(0usize));
            subscribe(Box::new(move |value| {
                let mut seen = seen.lock().unwrap();
                if *seen == index {
                    downstream(value);
                }
                *seen += 1;
            }))
        })
    }

    /// `output(in:)`: only values whose zero-based index falls in
    /// `range`.
    pub fn output_in(&self, range: Range<usize>) -> AnyPublisher<T> {
        let subscribe = self.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let seen = Arc::new(Mutex::new(0usize));
            let range = range.clone();
            subscribe(Box::new(move |value| {
                let mut seen = seen.lock().unwrap();
                if range.contains(&seen) {
                    downstream(value);
                }
                *seen += 1;
            }))
        })
    }

    /// `zip` with a third publisher: triples in lockstep, one per
    /// value from each side.
    pub fn zip3<U: Clone + Send + 'static, V: Clone + Send + 'static>(
        &self,
        second: AnyPublisher<U>,
        third: AnyPublisher<V>,
    ) -> AnyPublisher<(T, U, V)> {
        self.zip(second)
            .zip(third)
            .map(|((t, u), v)| (t, u, v))
    }

    /// `combineLatest` with a third publisher: a triple whenever
    /// any side delivers, once all three have delivered at least
    /// once.
    pub fn combine_latest3<U: Clone + Send + 'static, V: Clone + Send + 'static>(
        &self,
        second: AnyPublisher<U>,
        third: AnyPublisher<V>,
    ) -> AnyPublisher<(T, U, V)> {
        self.combine_latest(second)
            .combine_latest(third)
            .map(|((t, u), v)| (t, u, v))
    }

    /// `buffer(size: prefetch: whenFull:)`: hold up to `size`
    /// values and deliver them when `drain` runs. When the buffer
    /// is full, `DropOldest` drops the oldest buffered value and
    /// `DropNewest` drops the incoming value.
    pub fn buffer(&self, size: usize, policy: BufferPolicy) -> BufferedPublisher<T> {
        BufferedPublisher::new(self.clone(), size, policy)
    }
}

/// What a full buffer does with the next value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferPolicy {
    DropOldest,
    DropNewest,
}

/// A buffered publisher: subscribing starts the upstream and
/// buffers its values; `drain` delivers them in order. A
/// zero-size buffer drops every value.
pub struct BufferedPublisher<T: Clone + Send + 'static> {
    buffer: Arc<Mutex<VecDeque<T>>>,
    size: usize,
    policy: BufferPolicy,
    subscription: Option<AnyCancellable>,
}

impl<T: Clone + Send + 'static> BufferedPublisher<T> {
    fn new(upstream: AnyPublisher<T>, size: usize, policy: BufferPolicy) -> Self {
        let buffer: Arc<Mutex<VecDeque<T>>> = Arc::new(Mutex::new(VecDeque::new()));
        let sink_buffer = buffer.clone();
        let subscription = upstream.sink(move |value| {
            let mut buffer = sink_buffer.lock().unwrap();
            if size == 0 {
                return;
            }
            if buffer.len() >= size {
                match policy {
                    BufferPolicy::DropOldest => {
                        buffer.pop_front();
                    }
                    BufferPolicy::DropNewest => return,
                }
            }
            buffer.push_back(value);
        });
        Self {
            buffer,
            size,
            policy,
            subscription: Some(subscription),
        }
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn policy(&self) -> BufferPolicy {
        self.policy
    }

    /// How many values are buffered right now.
    pub fn buffered_len(&self) -> usize {
        self.buffer.lock().unwrap().len()
    }

    /// Deliver every buffered value to `receive`, in order, and
    /// empty the buffer.
    pub fn drain<F: Fn(T) + Send + 'static>(&self, receive: F) -> AnyCancellable {
        let values: Vec<T> = self.buffer.lock().unwrap().drain(..).collect();
        for value in values {
            receive(value);
        }
        AnyCancellable::new()
    }

    /// Cancel the upstream subscription; buffered values stay
    /// buffered until `drain` runs.
    pub fn cancel_upstream(&self) {
        if let Some(subscription) = &self.subscription {
            subscription.cancel();
        }
    }
}

/// Merge any number of publishers into one: every value from any
/// side is forwarded as it arrives.
pub fn merge_many<T: Clone + Send + 'static>(
    publishers: Vec<AnyPublisher<T>>,
) -> AnyPublisher<T> {
    AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
        let downstream = Arc::new(Mutex::new(downstream));
        let mut cancellables: Vec<AnyCancellable> = Vec::new();
        for publisher in &publishers {
            let downstream = downstream.clone();
            cancellables.push(publisher.sink(move |value| {
                downstream.lock().unwrap()(value);
            }));
        }
        // Cancelling the merged subscription cancels every side.
        let mut combined = AnyCancellable::new();
        for cancellable in cancellables {
            let next = AnyCancellable::combining(std::mem::replace(
                &mut combined,
                AnyCancellable::new(),
            ), cancellable);
            combined = next;
        }
        combined
    })
}

impl<T: Clone + Send + 'static> AnyPublisher<Result<T, CombineError>> {
    /// `mapError`: rewrite the failure side of a result-carrying
    /// publisher, values pass through untouched.
    pub fn map_error<F: Clone + Send + 'static, G: Fn(CombineError) -> F + Send + Sync + 'static>(
        &self,
        f: G,
    ) -> AnyPublisher<Result<T, F>> {
        let subscribe = self.subscribe.clone();
        let f = Arc::new(f);
        AnyPublisher::new(
            move |downstream: Box<dyn Fn(Result<T, F>) + Send + 'static>| {
                let f = f.clone();
                subscribe(Box::new(move |result| {
                    downstream(result.map_err(|e| f(e)));
                }))
            },
        )
    }

    /// `assertNoFailure`: unwrap result-carrying values, panicking
    /// on the first `Err`. Only for publishers the caller knows
    /// cannot fail; a failing publisher panics the subscriber.
    pub fn assert_no_failure(&self) -> AnyPublisher<T> {
        let subscribe = self.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            subscribe(Box::new(move |result| match result {
                Ok(value) => downstream(value),
                Err(err) => panic!("assertNoFailure saw a failure: {err:?}"),
            }))
        })
    }
}

impl<T: Clone + Send + 'static> AnyPublisher<T> {
    /// `setFailureType`: wrap every value in `Ok`, so a publisher
    /// that cannot fail carries the result type a failure-typed
    /// downstream expects.
    pub fn set_failure_type<E: Clone + Send + 'static>(&self) -> AnyPublisher<Result<T, E>> {
        self.map(|value| Ok::<T, E>(value))
    }
}

// ------------------------------------------------------------ schedulers

/// `TestScheduler`: a scheduler over a `ManualClock`. Work
/// scheduled with `schedule` runs at the current clock time when
/// `advance` passes it; `schedule_after` delays it. Nothing runs
/// on wall-clock time, so delivery is exact and repeatable.
#[derive(Clone)]
pub struct TestScheduler {
    inner: Arc<Mutex<TestSchedulerInner>>,
    clock: ManualClock,
}

struct TestSchedulerInner {
    queued: Vec<(u64, Box<dyn FnOnce() + Send>)>,
}

impl TestScheduler {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(TestSchedulerInner { queued: Vec::new() })),
            clock: ManualClock::new(),
        }
    }

    pub fn clock(&self) -> ManualClock {
        self.clock.clone()
    }

    /// Queue work for `ms` from now.
    pub fn schedule_after<F: FnOnce() + Send + 'static>(&self, ms: u64, work: F) {
        let due = self.clock.now_ms() + ms;
        self.inner.lock().unwrap().queued.push((due, Box::new(work)));
    }

    /// Move the clock forward and run every job whose time has
    /// come, earliest first.
    pub fn advance(&self, ms: u64) {
        self.clock.advance(ms);
        let now = self.clock.now_ms();
        let mut due: Vec<(u64, Box<dyn FnOnce() + Send>)> = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap();
            let mut kept = Vec::new();
            for (time, work) in inner.queued.drain(..) {
                if time <= now {
                    due.push((time, work));
                } else {
                    kept.push((time, work));
                }
            }
            inner.queued = kept;
        }
        due.sort_by_key(|(time, _)| *time);
        for (_, work) in due {
            work();
        }
    }

    /// Run every queued job now, whatever its time.
    pub fn run_all(&self) {
        let mut queued: Vec<(u64, Box<dyn FnOnce() + Send>)> =
            std::mem::take(&mut self.inner.lock().unwrap().queued);
        queued.sort_by_key(|(time, _)| *time);
        for (_, work) in queued {
            work();
        }
    }

    pub fn pending(&self) -> usize {
        self.inner.lock().unwrap().queued.len()
    }
}

impl Default for TestScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl Scheduler for TestScheduler {
    fn schedule<F: FnOnce() + Send + 'static>(&self, work: F) {
        self.schedule_after(0, work);
    }
}

/// `RunLoop` scheduler: work queues in order and runs when the
/// caller drives the loop with `run`. Nothing runs on its own.
#[derive(Clone, Default)]
pub struct RunLoopScheduler {
    queued: Arc<Mutex<VecDeque<Box<dyn FnOnce() + Send>>>>,
}

impl RunLoopScheduler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Run every queued job, in order.
    pub fn run(&self) {
        loop {
            let work = self.queued.lock().unwrap().pop_front();
            match work {
                Some(work) => work(),
                None => break,
            }
        }
    }

    pub fn pending(&self) -> usize {
        self.queued.lock().unwrap().len()
    }
}

impl Scheduler for RunLoopScheduler {
    fn schedule<F: FnOnce() + Send + 'static>(&self, work: F) {
        self.queued.lock().unwrap().push_back(Box::new(work));
    }
}

/// `OperationQueue` scheduler: work queues in FIFO order and runs
/// when the caller drains it with `run_all`. The recorded maximum
/// concurrency is validated but not simulated: this host runs one
/// job at a time, in order, like a serial queue.
#[derive(Clone)]
pub struct OperationQueueScheduler {
    queued: Arc<Mutex<VecDeque<Box<dyn FnOnce() + Send>>>>,
    max_concurrent_operations: usize,
}

impl OperationQueueScheduler {
    pub fn new(max_concurrent_operations: usize) -> Self {
        Self {
            queued: Arc::new(Mutex::new(VecDeque::new())),
            max_concurrent_operations: max_concurrent_operations.max(1),
        }
    }

    pub fn max_concurrent_operations(&self) -> usize {
        self.max_concurrent_operations
    }

    /// Run every queued job, in order.
    pub fn run_all(&self) {
        loop {
            let work = self.queued.lock().unwrap().pop_front();
            match work {
                Some(work) => work(),
                None => break,
            }
        }
    }

    pub fn pending(&self) -> usize {
        self.queued.lock().unwrap().len()
    }
}

impl Default for OperationQueueScheduler {
    fn default() -> Self {
        Self::new(1)
    }
}

impl Scheduler for OperationQueueScheduler {
    fn schedule<F: FnOnce() + Send + 'static>(&self, work: F) {
        self.queued.lock().unwrap().push_back(Box::new(work));
    }
}

// ------------------------------------------------------------ cancellation

impl AnyCancellable {
    /// `store(in:)`: move this cancellable into a set, so it is
    /// cancelled when the set is.
    pub fn store(self, set: &mut CancellableSet) {
        set.insert(self);
    }
}

impl CancellableSet {
    /// Cancel every item and drop them, so the set is empty again.
    pub fn cancel_and_clear(&mut self) {
        self.cancel_all();
        self.items.clear();
    }

    /// Drop the items that are already cancelled, keeping the
    /// live ones.
    pub fn remove_cancelled(&mut self) {
        self.items.retain(|item| !item.is_cancelled());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operators::sequence;
    use crate::{just, PassthroughSubject};

    fn collect<T: Clone + Send + 'static>(publisher: &AnyPublisher<T>) -> Vec<T> {
        let seen: Arc<Mutex<Vec<T>>> = Arc::new(Mutex::new(Vec::new()));
        let target = seen.clone();
        let _cancellable = publisher.sink(move |value| {
            target.lock().unwrap().push(value);
        });
        Arc::try_unwrap(seen).ok().unwrap().into_inner().unwrap()
    }

    #[test]
    fn compact_map_drops_nones() {
        let out = collect(
            &sequence(vec![1, 2, 3, 4])
                .compact_map(|v| if v % 2 == 0 { Some(v * 10) } else { None }),
        );
        assert_eq!(out, vec![20, 40]);
    }

    #[test]
    fn drop_first_while_prefix_and_prefix_while() {
        let values = vec![1, 2, 3, 4, 5];
        assert_eq!(collect(&sequence(values.clone()).drop_first(2)), vec![3, 4, 5]);
        assert_eq!(
            collect(&sequence(values.clone()).drop_while(|v| *v < 3)),
            vec![3, 4, 5]
        );
        assert_eq!(collect(&sequence(values.clone()).prefix(2)), vec![1, 2]);
        assert_eq!(
            collect(&sequence(values.clone()).prefix_while(|v| *v < 4)),
            vec![1, 2, 3]
        );
        // drop_while stops dropping once the predicate fails, even
        // if a later value would match again.
        assert_eq!(
            collect(&sequence(vec![1, 3, 2]).drop_while(|v| *v < 3)),
            vec![3, 2]
        );
    }

    #[test]
    fn ignore_output_and_handle_events() {
        let counted: Arc<Mutex<Vec<i32>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = counted.clone();
        let subscribed: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
        let sub_count = subscribed.clone();
        let out = collect(
            &sequence(vec![7, 8])
                .handle_events(
                    move |v| seen.lock().unwrap().push(*v),
                    move || *sub_count.lock().unwrap() += 1,
                )
                .ignore_output(),
        );
        assert_eq!(out, vec![(), ()]);
        assert_eq!(*counted.lock().unwrap(), vec![7, 8]);
        assert_eq!(*subscribed.lock().unwrap(), 1);
    }

    #[test]
    fn first_where_output_at_and_output_in() {
        let values = vec![10, 21, 30, 42, 50];
        assert_eq!(
            collect(&sequence(values.clone()).first_where(|v| *v > 20)),
            vec![21]
        );
        assert_eq!(collect(&sequence(values.clone()).output_at(3)), vec![42]);
        assert_eq!(
            collect(&sequence(values.clone()).output_in(1..4)),
            vec![21, 30, 42]
        );
        assert!(collect(&sequence(values).output_at(9)).is_empty());
    }

    #[test]
    fn zip3_and_combine_latest3() {
        let triples = collect(
            &sequence(vec![1, 2])
                .zip3(sequence(vec![10, 20]), sequence(vec![100, 200])),
        );
        assert_eq!(triples, vec![(1, 10, 100), (2, 20, 200)]);
        // `combineLatest` only emits once every side has delivered
        // at least once, and `sequence` delivers synchronously, so
        // the left side has already finished at 2 before the other
        // sides deliver.
        let latest = collect(
            &sequence(vec![1, 2])
                .combine_latest3(sequence(vec![10]), sequence(vec![100, 200])),
        );
        assert_eq!(latest, vec![(2, 10, 100), (2, 10, 200)]);
    }

    #[test]
    fn merge_many_forwards_every_side() {
        let merged = merge_many(vec![
            sequence(vec![1, 2]),
            sequence(vec![3]),
            sequence(vec![4, 5]),
        ]);
        let mut out = collect(&merged);
        out.sort();
        assert_eq!(out, vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn buffer_holds_until_drain_and_drops_by_policy() {
        let subject = PassthroughSubject::<i32>::new();
        let buffered = subject
            .erase_to_any_publisher()
            .buffer(3, BufferPolicy::DropOldest);
        subject.send(1);
        subject.send(2);
        subject.send(3);
        subject.send(4);
        assert_eq!(buffered.buffered_len(), 3);
        let seen: Arc<Mutex<Vec<i32>>> = Arc::new(Mutex::new(Vec::new()));
        let target = seen.clone();
        buffered.drain(move |v| target.lock().unwrap().push(v));
        assert_eq!(*seen.lock().unwrap(), vec![2, 3, 4]);
        assert_eq!(buffered.buffered_len(), 0);

        let subject2 = PassthroughSubject::<i32>::new();
        let buffered2 = subject2
            .erase_to_any_publisher()
            .buffer(2, BufferPolicy::DropNewest);
        subject2.send(1);
        subject2.send(2);
        subject2.send(3);
        let seen2: Arc<Mutex<Vec<i32>>> = Arc::new(Mutex::new(Vec::new()));
        let target2 = seen2.clone();
        buffered2.drain(move |v| target2.lock().unwrap().push(v));
        assert_eq!(*seen2.lock().unwrap(), vec![1, 2]);
    }

    #[test]
    fn map_error_set_failure_type_and_assert_no_failure() {
        let failing: AnyPublisher<Result<i32, CombineError>> =
            sequence(vec![1, 2]).try_map(|v| {
                if v == 2 {
                    Err(CombineError::Failed("nope".to_string()))
                } else {
                    Ok(v * 10)
                }
            });
        let mapped = failing.map_error(|_| "boom".to_string());
        let out = collect(&mapped);
        assert_eq!(
            out,
            vec![Ok(10), Err("boom".to_string())]
        );
        let ok_only = sequence(vec![21, 21]).set_failure_type::<CombineError>();
        let unwrapped = ok_only.assert_no_failure();
        assert_eq!(collect(&unwrapped), vec![21, 21]);
    }

    #[test]
    fn test_scheduler_runs_work_on_advance() {
        let scheduler = TestScheduler::new();
        let seen: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
        let a = seen.clone();
        let b = seen.clone();
        let c = seen.clone();
        scheduler.schedule_after(10, move || a.lock().unwrap().push("late"));
        scheduler.schedule_after(5, move || b.lock().unwrap().push("early"));
        scheduler.schedule(move || c.lock().unwrap().push("now"));
        assert_eq!(scheduler.pending(), 3);
        scheduler.advance(4);
        assert_eq!(*seen.lock().unwrap(), vec!["now"]);
        scheduler.advance(2);
        assert_eq!(*seen.lock().unwrap(), vec!["now", "early"]);
        scheduler.advance(10);
        assert_eq!(*seen.lock().unwrap(), vec!["now", "early", "late"]);
        assert_eq!(scheduler.pending(), 0);
        // receive_on through the test scheduler delivers on advance.
        let delivered: Arc<Mutex<Vec<i32>>> = Arc::new(Mutex::new(Vec::new()));
        let target = delivered.clone();
        let scheduler2 = TestScheduler::new();
        let _c = sequence(vec![21])
            .receive_on(scheduler2.clone())
            .sink(move |v| target.lock().unwrap().push(v));
        assert!(delivered.lock().unwrap().is_empty());
        scheduler2.advance(0);
        assert_eq!(*delivered.lock().unwrap(), vec![21]);
    }

    #[test]
    fn run_loop_and_operation_queue_schedulers() {
        let loop_scheduler = RunLoopScheduler::new();
        let seen: Arc<Mutex<Vec<i32>>> = Arc::new(Mutex::new(Vec::new()));
        let target = seen.clone();
        let _c = sequence(vec![1, 2])
            .receive_on(loop_scheduler.clone())
            .sink(move |v| target.lock().unwrap().push(v));
        assert_eq!(loop_scheduler.pending(), 2);
        assert!(seen.lock().unwrap().is_empty());
        loop_scheduler.run();
        assert_eq!(*seen.lock().unwrap(), vec![1, 2]);

        let queue = OperationQueueScheduler::new(4);
        assert_eq!(queue.max_concurrent_operations(), 4);
        let seen2: Arc<Mutex<Vec<i32>>> = Arc::new(Mutex::new(Vec::new()));
        let target2 = seen2.clone();
        let _c2 = sequence(vec![3, 4])
            .receive_on(queue.clone())
            .sink(move |v| target2.lock().unwrap().push(v));
        queue.run_all();
        assert_eq!(*seen2.lock().unwrap(), vec![3, 4]);
    }

    #[test]
    fn cancellable_store_and_clear() {
        let subject = PassthroughSubject::<i32>::new();
        let mut set = CancellableSet::new();
        subject.sink(|_| {}).store(&mut set);
        assert_eq!(set.len(), 1);
        let other = just(1).sink(|_| {});
        assert!(!other.is_cancelled());
        other.store(&mut set);
        assert_eq!(set.len(), 2);
        set.cancel_and_clear();
        assert_eq!(set.len(), 0);
        assert!(set.is_empty());

        let mut set2 = CancellableSet::new();
        let c1 = just(1).sink(|_| {});
        c1.cancel();
        c1.store(&mut set2);
        set2.insert(just(2).sink(|_| {}));
        assert_eq!(set2.len(), 2);
        set2.remove_cancelled();
        assert_eq!(set2.len(), 1);
    }
}
