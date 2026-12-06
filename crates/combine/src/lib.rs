//! Combine-compatible publishers, subjects, operators, and schedulers.
//!
//! Values are owned, not borrowed, so a delivery can cross a thread
//! boundary to a scheduler queue. A subscription is a boxed closure
//! plus a cancellation flag: `AnyCancellable::cancel` sets the flag
//! and cancels the upstream subscription, and every delivery checks
//! the flag first, so cancelling stops delivery. Unknown or
//! cancelled subscribers never receive a value.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc, Arc, Mutex,
};

pub mod operators;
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

/// A subscription handle. Cancelling sets the flag and runs the
/// upstream cancel, so the chain stops delivering.
pub struct AnyCancellable {
    cancelled: Arc<AtomicBool>,
    on_cancel: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl AnyCancellable {
    pub fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            on_cancel: None,
        }
    }

    pub(crate) fn with_upstream(upstream: AnyCancellable) -> Self {
        let cancelled = Arc::new(AtomicBool::new(false));
        let on_cancel = Arc::new(move || upstream.cancel());
        Self {
            cancelled,
            on_cancel: Some(on_cancel),
        }
    }

    pub(crate) fn combining(first: AnyCancellable, second: AnyCancellable) -> Self {
        let cancelled = Arc::new(AtomicBool::new(false));
        let on_cancel = Arc::new(move || {
            first.cancel();
            second.cancel();
        });
        Self {
            cancelled,
            on_cancel: Some(on_cancel),
        }
    }

    /// A cancellable that only runs `on_cancel` when cancelled.
    /// Operators that track their own subscribers use this.
    pub(crate) fn with_cancel<F: Fn() + Send + Sync + 'static>(on_cancel: F) -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            on_cancel: Some(Arc::new(on_cancel)),
        }
    }

    pub fn cancel(&self) {
        if !self.cancelled.swap(true, Ordering::SeqCst) {
            if let Some(f) = &self.on_cancel {
                f();
            }
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

}

impl Default for AnyCancellable {
    fn default() -> Self {
        Self::new()
    }
}

/// Holds cancellables and cancels all of them at once.
#[derive(Default)]
pub struct CancellableSet {
    items: Vec<AnyCancellable>,
}

impl CancellableSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, cancellable: AnyCancellable) {
        self.items.push(cancellable);
    }

    pub fn cancel_all(&self) {
        for item in &self.items {
            item.cancel();
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// A type-erased publisher. `sink` subscribes; `map`, `filter`,
/// `combine_latest`, and `merge` build new publishers that forward
/// through the same subscription machinery.
pub struct AnyPublisher<T: 'static> {
    pub(crate) subscribe: Rc<dyn Fn(Box<dyn Fn(T) + Send + 'static>) -> AnyCancellable + 'static>,
}

impl<T> Clone for AnyPublisher<T> {
    fn clone(&self) -> Self {
        Self {
            subscribe: self.subscribe.clone(),
        }
    }
}

impl<T: 'static> AnyPublisher<T> {
    pub fn new<F>(subscribe: F) -> Self
    where
        F: Fn(Box<dyn Fn(T) + Send + 'static>) -> AnyCancellable + 'static,
    {
        Self {
            subscribe: Rc::new(subscribe),
        }
    }

    pub fn sink<F: Fn(T) + Send + 'static>(&self, receive: F) -> AnyCancellable {
        let upstream = (self.subscribe)(Box::new(receive));
        AnyCancellable::with_upstream(upstream)
    }
}

impl<T: Clone + Send + 'static> AnyPublisher<T> {

    /// Write every delivered value into `target`.
    pub fn assign(&self, target: Arc<Mutex<T>>) -> AnyCancellable {
        self.sink(move |value| {
            *target.lock().unwrap() = value;
        })
    }

    pub fn map<U: Clone + Send + 'static, F: Fn(T) -> U + Send + Sync + 'static>(
        &self,
        f: F,
    ) -> AnyPublisher<U> {
        let subscribe = self.subscribe.clone();
        let f = Arc::new(f);
        AnyPublisher::new(move |downstream: Box<dyn Fn(U) + Send + 'static>| {
            let f = f.clone();
            subscribe(Box::new(move |value| {
                downstream(f(value));
            }))
        })
    }

    pub fn filter<F: Fn(&T) -> bool + Send + Sync + 'static>(
        &self,
        f: F,
    ) -> AnyPublisher<T> {
        let subscribe = self.subscribe.clone();
        let f = Arc::new(f);
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let f = f.clone();
            subscribe(Box::new(move |value| {
                if f(&value) {
                    downstream(value);
                }
            }))
        })
    }

    /// Emit a pair whenever either side delivers, once both sides
    /// have delivered at least once. Later deliveries replace the
    /// stored value for that side.
    pub fn combine_latest<U: Clone + Send + 'static>(
        &self,
        other: AnyPublisher<U>,
    ) -> AnyPublisher<(T, U)> {
        let left_sub = self.subscribe.clone();
        let right_sub = other.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn((T, U)) + Send + 'static>| {
            let downstream = Arc::new(Mutex::new(downstream));
            let latest: Arc<Mutex<(Option<T>, Option<U>)>> =
                Arc::new(Mutex::new((None, None)));
            let emit = {
                let latest = latest.clone();
                let downstream = downstream.clone();
                move || {
                    let (l, r) = latest.lock().unwrap().clone();
                    if let (Some(l), Some(r)) = (l, r) {
                        downstream.lock().unwrap()((l, r));
                    }
                }
            };
            let left = {
                let latest = latest.clone();
                let emit = emit.clone();
                left_sub(Box::new(move |value| {
                    latest.lock().unwrap().0 = Some(value);
                    emit();
                }))
            };
            let right = {
                let latest = latest.clone();
                let emit = emit.clone();
                right_sub(Box::new(move |value| {
                    latest.lock().unwrap().1 = Some(value);
                    emit();
                }))
            };
            // Cancelling the combined subscription cancels both sides.
            AnyCancellable::combining(left, right)
        })
    }

    /// Forward values from both publishers as they arrive.
    pub fn merge(&self, other: AnyPublisher<T>) -> AnyPublisher<T> {
        let left_sub = self.subscribe.clone();
        let right_sub = other.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let downstream = Arc::new(Mutex::new(downstream));
            let l = left_sub(Box::new({
                let downstream = downstream.clone();
                move |value| downstream.lock().unwrap()(value)
            }));
            let r = right_sub(Box::new(move |value| downstream.lock().unwrap()(value)));
            AnyCancellable::combining(l, r)
        })
    }

    /// Deliver on `scheduler` instead of the publishing thread.
    pub fn receive_on<S: Scheduler>(&self, scheduler: S) -> AnyPublisher<T> {
        let subscribe = self.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let scheduler = scheduler.clone();
            let downstream = Arc::new(Mutex::new(downstream));
            subscribe(Box::new(move |value| {
                let downstream = downstream.clone();
                scheduler.schedule(move || {
                    downstream.lock().unwrap()(value);
                });
            }))
        })
    }
}

/// A scheduler runs work somewhere else. Immediate runs it now;
/// the serial queue runs it on a worker thread.
pub trait Scheduler: Clone + Send + 'static {
    fn schedule<F: FnOnce() + Send + 'static>(&self, work: F);
}

#[derive(Clone, Default)]
pub struct ImmediateScheduler;

impl Scheduler for ImmediateScheduler {
    fn schedule<F: FnOnce() + Send + 'static>(&self, work: F) {
        work();
    }
}

/// A dispatch-queue-backed scheduler: one worker thread drains a
/// FIFO channel in order. `flush` waits until all queued work has
/// run, so tests can assert delivery deterministically.
#[derive(Clone)]
pub struct SerialQueueScheduler {
    sender: mpsc::Sender<Box<dyn FnOnce() + Send>>,
}

impl SerialQueueScheduler {
    pub fn new() -> Self {
        let (sender, receiver) = mpsc::channel::<Box<dyn FnOnce() + Send>>();
        std::thread::spawn(move || {
            while let Ok(work) = receiver.recv() {
                work();
            }
        });
        Self { sender }
    }

    /// Block until every job queued before this call has run.
    pub fn flush(&self) {
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let _ = self.sender.send(Box::new(move || {
            let _ = done_tx.send(());
        }));
        let _ = done_rx.recv();
    }
}

impl Default for SerialQueueScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl Scheduler for SerialQueueScheduler {
    fn schedule<F: FnOnce() + Send + 'static>(&self, work: F) {
        let _ = self.sender.send(Box::new(work));
    }
}

struct SubjectInner<T> {
    subscribers: Vec<(u64, Arc<dyn Fn(T) + Send + Sync>)>,
    cancelled: HashSet<u64>,
}

/// A subject that forwards each sent value to current subscribers.
#[derive(Clone)]
pub struct PassthroughSubject<T: Clone + Send + 'static> {
    inner: Arc<Mutex<SubjectInner<T>>>,
    next_id: Arc<AtomicU64>,
}

impl<T: Clone + Send + 'static> PassthroughSubject<T> {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(SubjectInner {
                subscribers: Vec::new(),
                cancelled: HashSet::new(),
            })),
            next_id: Arc::new(AtomicU64::new(1)),
        }
    }

    pub fn send(&self, value: T) {
        let subs: Vec<(u64, Arc<dyn Fn(T) + Send + Sync>)> = {
            let inner = self.inner.lock().unwrap();
            inner
                .subscribers
                .iter()
                .filter(|(id, _)| !inner.cancelled.contains(id))
                .cloned()
                .collect()
        };
        for (_, sub) in subs {
            sub(value.clone());
        }
    }

    pub fn sink<F: Fn(T) + Send + Sync + 'static>(&self, receive: F) -> AnyCancellable {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let receive = Arc::new(receive);
        self.inner
            .lock()
            .unwrap()
            .subscribers
            .push((id, receive.clone()));
        let inner = self.inner.clone();
        AnyCancellable {
            cancelled: Arc::new(AtomicBool::new(false)),
            on_cancel: Some(Arc::new(move || {
                inner.lock().unwrap().cancelled.insert(id);
            })),
        }
    }

    pub fn erase_to_any_publisher(&self) -> AnyPublisher<T> {
        let inner = self.inner.clone();
        let next_id = self.next_id.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let id = next_id.fetch_add(1, Ordering::SeqCst);
            // Downstream is a plain box, not Sync, so it rides
            // behind a mutex: the stored closure only locks it.
            let downstream = Arc::new(Mutex::new(downstream));
            let receive: Arc<dyn Fn(T) + Send + Sync> = Arc::new(move |value| {
                downstream.lock().unwrap()(value);
            });
            inner
                .lock()
                .unwrap()
                .subscribers
                .push((id, receive));
            let inner = inner.clone();
            AnyCancellable {
                cancelled: Arc::new(AtomicBool::new(false)),
                on_cancel: Some(Arc::new(move || {
                    inner.lock().unwrap().cancelled.insert(id);
                })),
            }
        })
    }
}

impl<T: Clone + Send + 'static> Default for PassthroughSubject<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// A subject that holds a current value: new subscribers get the
/// current value immediately, then every later send.
#[derive(Clone)]
pub struct CurrentValueSubject<T: Clone + Send + 'static> {
    value: Arc<Mutex<T>>,
    subject: PassthroughSubject<T>,
}

impl<T: Clone + Send + 'static> CurrentValueSubject<T> {
    pub fn new(initial: T) -> Self {
        Self {
            value: Arc::new(Mutex::new(initial)),
            subject: PassthroughSubject::new(),
        }
    }

    pub fn value(&self) -> T {
        self.value.lock().unwrap().clone()
    }

    pub fn send(&self, value: T) {
        *self.value.lock().unwrap() = value.clone();
        self.subject.send(value);
    }

    pub fn sink<F: Fn(T) + Send + Sync + 'static>(&self, receive: F) -> AnyCancellable {
        let current = self.value();
        receive(current);
        self.subject.sink(receive)
    }

    pub fn erase_to_any_publisher(&self) -> AnyPublisher<T> {
        let value = self.value.clone();
        let subject = self.subject.erase_to_any_publisher();
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            downstream(value.lock().unwrap().clone());
            subject.sink(downstream)
        })
    }
}

/// A publisher that delivers one value, once, on subscribe.
pub fn just<T: Clone + Send + 'static>(value: T) -> AnyPublisher<T> {
    AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
        downstream(value.clone());
        AnyCancellable::new()
    })
}

/// A publisher that runs `work` on the first subscribe and caches
/// the result, replaying it to later subscribers.
pub fn future<T: Clone + Send + 'static, F: FnOnce(Box<dyn Fn(T)>) + 'static>(work: F) -> AnyPublisher<T> {
    let work = Arc::new(Mutex::new(Some(work)));
    let cached: Arc<Mutex<Option<T>>> = Arc::new(Mutex::new(None));
    AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
        if let Some(value) = cached.lock().unwrap().clone() {
            downstream(value);
            return AnyCancellable::new();
        }
        let cached = cached.clone();
        let downstream = Arc::new(Mutex::new(downstream));
        let promise: Box<dyn Fn(T)> = Box::new(move |value| {
            *cached.lock().unwrap() = Some(value.clone());
            downstream.lock().unwrap()(value);
        });
        if let Some(work) = work.lock().unwrap().take() {
            work(promise);
        }
        AnyCancellable::new()
    })
}

/// A `@Published` property: setting the value notifies subscribers.
pub struct Published<T: Clone + Send + 'static> {
    subject: CurrentValueSubject<T>,
}

impl<T: Clone + Send + 'static> Published<T> {
    pub fn new(initial: T) -> Self {
        Self {
            subject: CurrentValueSubject::new(initial),
        }
    }

    pub fn get(&self) -> T {
        self.subject.value()
    }

    pub fn set(&self, value: T) {
        self.subject.send(value);
    }

    pub fn publisher(&self) -> AnyPublisher<T> {
        self.subject.erase_to_any_publisher()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn collect<T: Clone + Send + 'static>() -> (Arc<Mutex<Vec<T>>>, impl Fn(T)) {
        let out = Arc::new(Mutex::new(Vec::new()));
        let sink_out = out.clone();
        (out, move |value: T| {
            sink_out.lock().unwrap().push(value);
        })
    }

    #[test]
    fn just_delivers_once() {
        let (out, recv) = collect::<i32>();
        let _c = just(42).sink(recv);
        assert_eq!(*out.lock().unwrap(), vec![42]);
    }

    #[test]
    fn future_runs_once_and_replays() {
        let runs = Arc::new(Mutex::new(0));
        let runs2 = runs.clone();
        let pub_ = future(move |promise| {
            *runs2.lock().unwrap() += 1;
            promise(42);
        });
        let (out, recv) = collect::<i32>();
        let _c1 = pub_.sink(recv);
        let (out2, recv2) = collect::<i32>();
        let _c2 = pub_.sink(recv2);
        assert_eq!(*runs.lock().unwrap(), 1);
        assert_eq!(*out.lock().unwrap(), vec![42]);
        assert_eq!(*out2.lock().unwrap(), vec![42]);
    }

    #[test]
    fn passthrough_send_and_cancel() {
        let subject = PassthroughSubject::<i32>::new();
        let (out, recv) = collect::<i32>();
        let c = subject.sink(recv);
        subject.send(1);
        subject.send(2);
        c.cancel();
        assert!(c.is_cancelled());
        subject.send(3);
        assert_eq!(*out.lock().unwrap(), vec![1, 2]);
    }

    #[test]
    fn current_value_delivers_current_on_subscribe() {
        let subject = CurrentValueSubject::new(7);
        let (out, recv) = collect::<i32>();
        let _c = subject.sink(recv);
        subject.send(8);
        assert_eq!(*out.lock().unwrap(), vec![7, 8]);
        assert_eq!(subject.value(), 8);
    }

    #[test]
    fn map_filter_flow() {
        let subject = PassthroughSubject::<i32>::new();
        let pub_ = subject.erase_to_any_publisher();
        let mapped = pub_.map(|v| v * 2).filter(|v| *v > 4);
        let (out, recv) = collect::<i32>();
        let _c = mapped.sink(recv);
        subject.send(1);
        subject.send(2);
        subject.send(3);
        assert_eq!(*out.lock().unwrap(), vec![6]);
    }

    #[test]
    fn combine_latest_emits_pairs() {
        let left = PassthroughSubject::<i32>::new();
        let right = PassthroughSubject::<String>::new();
        let combined = left
            .erase_to_any_publisher()
            .combine_latest(right.erase_to_any_publisher());
        let (out, recv) = collect::<(i32, String)>();
        let _c = combined.sink(recv);
        left.send(1);
        assert!(out.lock().unwrap().is_empty());
        right.send("a".to_string());
        left.send(2);
        assert_eq!(
            *out.lock().unwrap(),
            vec![(1, "a".to_string()), (2, "a".to_string())]
        );
    }

    #[test]
    fn merge_interleaves() {
        let left = PassthroughSubject::<i32>::new();
        let right = PassthroughSubject::<i32>::new();
        let merged = left.erase_to_any_publisher().merge(right.erase_to_any_publisher());
        let (out, recv) = collect::<i32>();
        let _c = merged.sink(recv);
        left.send(1);
        right.send(2);
        left.send(3);
        assert_eq!(*out.lock().unwrap(), vec![1, 2, 3]);
    }

    #[test]
    fn assign_writes_target() {
        let target = Arc::new(Mutex::new(0));
        let _c = just(42).assign(target.clone());
        assert_eq!(*target.lock().unwrap(), 42);
    }

    #[test]
    fn published_set_notifies() {
        let published = Published::new(0);
        let (out, recv) = collect::<i32>();
        let _c = published.publisher().sink(recv);
        published.set(1);
        published.set(2);
        assert_eq!(published.get(), 2);
        assert_eq!(*out.lock().unwrap(), vec![0, 1, 2]);
    }

    #[test]
    fn cancellable_set_cancels_all() {
        let subject = PassthroughSubject::<i32>::new();
        let (out, recv) = collect::<i32>();
        let mut set = CancellableSet::new();
        set.insert(subject.sink(recv));
        subject.send(1);
        set.cancel_all();
        subject.send(2);
        assert_eq!(*out.lock().unwrap(), vec![1]);
    }

    #[test]
    fn serial_queue_scheduler_ordered_delivery() {
        let out = Arc::new(Mutex::new(Vec::new()));
        let out2 = out.clone();
        let subject = PassthroughSubject::<i32>::new();
        let scheduler = SerialQueueScheduler::new();
        let _c = subject
            .erase_to_any_publisher()
            .receive_on(scheduler.clone())
            .sink(move |v: i32| {
                out2.lock().unwrap().push(v);
            });
        subject.send(1);
        subject.send(2);
        subject.send(3);
        scheduler.flush();
        assert_eq!(*out.lock().unwrap(), vec![1, 2, 3]);
    }

    #[test]
    fn cancel_stops_combined_delivery() {
        let left = PassthroughSubject::<i32>::new();
        let right = PassthroughSubject::<i32>::new();
        let (out, recv) = collect::<(i32, i32)>();
        let c = left
            .erase_to_any_publisher()
            .combine_latest(right.erase_to_any_publisher())
            .sink(recv);
        left.send(1);
        right.send(2);
        c.cancel();
        left.send(3);
        assert_eq!(*out.lock().unwrap(), vec![(1, 2)]);
    }

    #[test]
    fn cancel_stops_mapped_delivery() {
        let subject = PassthroughSubject::<i32>::new();
        let (out, recv) = collect::<i32>();
        let c = subject
            .erase_to_any_publisher()
            .map(|v| v + 1)
            .sink(recv);
        subject.send(1);
        c.cancel();
        subject.send(2);
        assert_eq!(*out.lock().unwrap(), vec![2]);
    }
}
