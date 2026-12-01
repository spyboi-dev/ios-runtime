//! Combine round 2: the remaining publishers and operators.
//!
//! Publishers here carry values only: there is no failure or
//! completion channel, so `fail` and `empty` both deliver no
//! values, and the operators that need an end of stream
//! (`reduce`, `collect`, `count`, `first`, `last`,
//! `all_satisfy`, `contains`, `min`, `max`) emit from the values
//! delivered synchronously during the subscribe call. A subject
//! that delivers later never closes, so those operators see only
//! what arrived before subscribe returned. `try_map` and
//! `try_filter` return publishers of `Result<T, CombineError>`,
//! and `catch`, `replace_error`, and `retry` consume those.
//! Time-based operators (`debounce`, `throttle`, `delay`,
//! `timeout`) run on a caller-driven `ManualClock`: the test
//! advances the clock and calls `tick`, so delivery is exact
//! instead of wall-clock racy.

use super::{AnyCancellable, AnyPublisher, PassthroughSubject, Scheduler};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};

/// An error a `try_map` / `try_filter` step can produce, or a
/// `timeout` can deliver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CombineError {
    Failed(String),
    Timeout,
}

impl std::fmt::Display for CombineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed(message) => write!(f, "failed: {message}"),
            Self::Timeout => write!(f, "timed out"),
        }
    }
}

impl std::error::Error for CombineError {}

/// A caller-driven clock, in milliseconds. Tests advance it and
/// call `tick` on the timed publisher, so timing is exact.
#[derive(Clone)]
pub struct ManualClock {
    now_ms: Arc<Mutex<u64>>,
}

impl ManualClock {
    pub fn new() -> Self {
        Self {
            now_ms: Arc::new(Mutex::new(0)),
        }
    }

    pub fn now_ms(&self) -> u64 {
        *self.now_ms.lock().unwrap()
    }

    pub fn advance(&self, ms: u64) {
        *self.now_ms.lock().unwrap() += ms;
    }
}

impl Default for ManualClock {
    fn default() -> Self {
        Self::new()
    }
}

/// A publisher that delivers a failure immediately. This crate
/// has no failure channel, so it delivers no values at all.
pub fn fail<T: Clone + Send + 'static>() -> AnyPublisher<T> {
    AnyPublisher::new(|_downstream| AnyCancellable::new())
}

/// A publisher that completes immediately. With no completion
/// channel, that means it delivers no values.
pub fn empty<T: Clone + Send + 'static>() -> AnyPublisher<T> {
    AnyPublisher::new(|_downstream| AnyCancellable::new())
}

/// A publisher built by `factory` on every subscribe, so each
/// subscriber gets a fresh upstream.
pub fn deferred<T: Clone + Send + 'static, F: Fn() -> AnyPublisher<T> + Send + Sync + 'static>(
    factory: F,
) -> AnyPublisher<T> {
    let factory = Arc::new(factory);
    AnyPublisher::new(move |downstream| {
        let upstream = factory();
        upstream.sink(downstream)
    })
}

/// A publisher that delivers `values` in order, once, on
/// subscribe.
pub fn sequence<T: Clone + Send + 'static>(values: Vec<T>) -> AnyPublisher<T> {
    AnyPublisher::new(move |downstream| {
        for value in &values {
            downstream(value.clone());
        }
        AnyCancellable::new()
    })
}

/// A publisher that replays recorded values to every
/// subscriber, in order, on subscribe.
pub struct Record<T: Clone + Send + 'static> {
    values: Vec<T>,
}

impl<T: Clone + Send + 'static> Record<T> {
    pub fn new(values: Vec<T>) -> Self {
        Self { values }
    }

    pub fn values(&self) -> &[T] {
        &self.values
    }

    pub fn publisher(&self) -> AnyPublisher<T> {
        sequence(self.values.clone())
    }
}

impl<T: Clone + Send + 'static> AnyPublisher<T> {
    /// Pair the nth value from each side, in order. A value
    /// waits until its partner arrives.
    pub fn zip<U: Clone + Send + 'static>(
        &self,
        other: AnyPublisher<U>,
    ) -> AnyPublisher<(T, U)> {
        let left_sub = self.subscribe.clone();
        let right_sub = other.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn((T, U)) + Send + 'static>| {
            let downstream = Arc::new(Mutex::new(downstream));
            let left_queue: Arc<Mutex<VecDeque<T>>> = Arc::new(Mutex::new(VecDeque::new()));
            let right_queue: Arc<Mutex<VecDeque<U>>> = Arc::new(Mutex::new(VecDeque::new()));
            let emit = {
                let downstream = downstream.clone();
                let left_queue = left_queue.clone();
                let right_queue = right_queue.clone();
                move || {
                    loop {
                        let pair = {
                            let mut left = left_queue.lock().unwrap();
                            let mut right = right_queue.lock().unwrap();
                            if left.is_empty() || right.is_empty() {
                                None
                            } else {
                                Some((
                                    left.pop_front().unwrap(),
                                    right.pop_front().unwrap(),
                                ))
                            }
                        };
                        match pair {
                            Some((l, r)) => downstream.lock().unwrap()((l, r)),
                            None => break,
                        }
                    }
                }
            };
            let left = {
                let left_queue = left_queue.clone();
                let emit = emit.clone();
                left_sub(Box::new(move |value| {
                    left_queue.lock().unwrap().push_back(value);
                    emit();
                }))
            };
            let right = {
                let right_queue = right_queue.clone();
                let emit = emit.clone();
                right_sub(Box::new(move |value| {
                    right_queue.lock().unwrap().push_back(value);
                    emit();
                }))
            };
            AnyCancellable::combining(left, right)
        })
    }

    /// Map each value to a publisher and merge all of them,
    /// forwarding values as they arrive.
    pub fn flat_map<U: Clone + Send + 'static, F: Fn(T) -> AnyPublisher<U> + Send + Sync + 'static>(
        &self,
        f: F,
    ) -> AnyPublisher<U> {
        let subscribe = self.subscribe.clone();
        let f = Arc::new(f);
        AnyPublisher::new(move |downstream: Box<dyn Fn(U) + Send + 'static>| {
            let downstream = Arc::new(Mutex::new(downstream));
            let inners: Arc<Mutex<Vec<AnyCancellable>>> = Arc::new(Mutex::new(Vec::new()));
            let outer = {
                let downstream = downstream.clone();
                let inners = inners.clone();
                let f = f.clone();
                subscribe(Box::new(move |value| {
                    let inner = f(value);
                    let c = inner.sink({
                        let downstream = downstream.clone();
                        move |v| downstream.lock().unwrap()(v)
                    });
                    inners.lock().unwrap().push(c);
                }))
            };
            let inners = inners.clone();
            AnyCancellable::with_cancel(move || {
                outer.cancel();
                for c in inners.lock().unwrap().drain(..) {
                    c.cancel();
                }
            })
        })
    }

    /// Fold values with a running total, emitting each
    /// intermediate result.
    pub fn scan<U: Clone + Send + 'static, F: Fn(U, T) -> U + Send + Sync + 'static>(
        &self,
        initial: U,
        f: F,
    ) -> AnyPublisher<U> {
        let subscribe = self.subscribe.clone();
        let f = Arc::new(f);
        AnyPublisher::new(move |downstream: Box<dyn Fn(U) + Send + 'static>| {
            let acc = Arc::new(Mutex::new(initial.clone()));
            let f = f.clone();
            subscribe(Box::new(move |value| {
                let next = {
                    let current = acc.lock().unwrap().clone();
                    f(current, value)
                };
                *acc.lock().unwrap() = next.clone();
                downstream(next);
            }))
        })
    }

    /// Fold all values delivered during the subscribe call into
    /// one value, emitted once when subscribe returns. Emits
    /// nothing when no value arrived: without a completion
    /// signal there is no moment to report an empty fold.
    pub fn reduce<U: Clone + Send + 'static, F: Fn(U, T) -> U + Send + Sync + 'static>(
        &self,
        initial: U,
        f: F,
    ) -> AnyPublisher<U> {
        let subscribe = self.subscribe.clone();
        let f = Arc::new(f);
        AnyPublisher::new(move |downstream: Box<dyn Fn(U) + Send + 'static>| {
            let acc = Arc::new(Mutex::new(initial.clone()));
            let seen = Arc::new(Mutex::new(false));
            let f = f.clone();
            let c = subscribe(Box::new({
                let acc = acc.clone();
                let seen = seen.clone();
                move |value| {
                    let next = {
                        let current = acc.lock().unwrap().clone();
                        f(current, value)
                    };
                    *acc.lock().unwrap() = next;
                    *seen.lock().unwrap() = true;
                }
            }));
            if *seen.lock().unwrap() {
                downstream(acc.lock().unwrap().clone());
            }
            AnyCancellable::with_upstream(c)
        })
    }

    /// Gather the values delivered during the subscribe call
    /// into one vector, emitted once when subscribe returns.
    /// Emits nothing when no value arrived.
    pub fn collect(&self) -> AnyPublisher<Vec<T>> {
        let subscribe = self.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(Vec<T>) + Send + 'static>| {
            let out: Arc<Mutex<Vec<T>>> = Arc::new(Mutex::new(Vec::new()));
            let c = subscribe(Box::new({
                let out = out.clone();
                move |value| out.lock().unwrap().push(value)
            }));
            let values = out.lock().unwrap().clone();
            if !values.is_empty() {
                downstream(values);
            }
            AnyCancellable::with_upstream(c)
        })
    }

    /// How many values arrived during the subscribe call,
    /// emitted once when subscribe returns.
    pub fn count(&self) -> AnyPublisher<usize> {
        let subscribe = self.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(usize) + Send + 'static>| {
            let count = Arc::new(Mutex::new(0usize));
            let c = subscribe(Box::new({
                let count = count.clone();
                move |_value| *count.lock().unwrap() += 1
            }));
            downstream(*count.lock().unwrap());
            AnyCancellable::with_upstream(c)
        })
    }

    /// The first value only; later values are ignored.
    pub fn first(&self) -> AnyPublisher<T> {
        let subscribe = self.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let done = Arc::new(AtomicBool::new(false));
            let c = subscribe(Box::new(move |value| {
                if !done.swap(true, Ordering::SeqCst) {
                    downstream(value);
                }
            }));
            AnyCancellable::with_upstream(c)
        })
    }

    /// The last value delivered during the subscribe call,
    /// emitted once when subscribe returns. Emits nothing when
    /// no value arrived.
    pub fn last(&self) -> AnyPublisher<T> {
        let subscribe = self.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let last: Arc<Mutex<Option<T>>> = Arc::new(Mutex::new(None));
            let c = subscribe(Box::new({
                let last = last.clone();
                move |value| *last.lock().unwrap() = Some(value)
            }));
            if let Some(value) = last.lock().unwrap().clone() {
                downstream(value);
            }
            AnyCancellable::with_upstream(c)
        })
    }

    /// Whether every value delivered during the subscribe call
    /// satisfied `predicate`, emitted once when subscribe
    /// returns. Vacuously true when no value arrived.
    pub fn all_satisfy<F: Fn(&T) -> bool + Send + Sync + 'static>(
        &self,
        predicate: F,
    ) -> AnyPublisher<bool> {
        let subscribe = self.subscribe.clone();
        let predicate = Arc::new(predicate);
        AnyPublisher::new(move |downstream: Box<dyn Fn(bool) + Send + 'static>| {
            let ok = Arc::new(Mutex::new(true));
            let c = subscribe(Box::new({
                let ok = ok.clone();
                let predicate = predicate.clone();
                move |value| {
                    if !predicate(&value) {
                        *ok.lock().unwrap() = false;
                    }
                }
            }));
            downstream(*ok.lock().unwrap());
            AnyCancellable::with_upstream(c)
        })
    }

    /// Whether `value` arrived: true on the first match, false
    /// when subscribe returns without one.
    pub fn contains(&self, value: T) -> AnyPublisher<bool>
    where
        T: PartialEq,
    {
        let subscribe = self.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(bool) + Send + 'static>| {
            let found = Arc::new(Mutex::new(false));
            let c = subscribe(Box::new({
                let found = found.clone();
                let value = value.clone();
                move |v| {
                    if v == value {
                        *found.lock().unwrap() = true;
                    }
                }
            }));
            // A match may have arrived before subscribe
            // returned; a late match after that cannot be seen,
            // because there is no completion signal.
            downstream(*found.lock().unwrap());
            AnyCancellable::with_upstream(c)
        })
    }

    /// The smallest value delivered during the subscribe call,
    /// emitted once when subscribe returns. Emits nothing when
    /// no value arrived.
    pub fn min(&self) -> AnyPublisher<T>
    where
        T: PartialOrd,
    {
        let subscribe = self.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let best: Arc<Mutex<Option<T>>> = Arc::new(Mutex::new(None));
            let c = subscribe(Box::new({
                let best = best.clone();
                move |value| {
                    let mut guard = best.lock().unwrap();
                    let replace = match &*guard {
                        None => true,
                        Some(current) => value < *current,
                    };
                    if replace {
                        *guard = Some(value);
                    }
                }
            }));
            if let Some(value) = best.lock().unwrap().clone() {
                downstream(value);
            }
            AnyCancellable::with_upstream(c)
        })
    }

    /// The largest value delivered during the subscribe call,
    /// emitted once when subscribe returns. Emits nothing when
    /// no value arrived.
    pub fn max(&self) -> AnyPublisher<T>
    where
        T: PartialOrd,
    {
        let subscribe = self.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let best: Arc<Mutex<Option<T>>> = Arc::new(Mutex::new(None));
            let c = subscribe(Box::new({
                let best = best.clone();
                move |value| {
                    let mut guard = best.lock().unwrap();
                    let replace = match &*guard {
                        None => true,
                        Some(current) => value > *current,
                    };
                    if replace {
                        *guard = Some(value);
                    }
                }
            }));
            if let Some(value) = best.lock().unwrap().clone() {
                downstream(value);
            }
            AnyCancellable::with_upstream(c)
        })
    }

    /// Drop a value equal to the one before it.
    pub fn remove_duplicates(&self) -> AnyPublisher<T>
    where
        T: PartialEq,
    {
        let subscribe = self.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let previous: Arc<Mutex<Option<T>>> = Arc::new(Mutex::new(None));
            subscribe(Box::new(move |value| {
                let mut guard = previous.lock().unwrap();
                if guard.as_ref() != Some(&value) {
                    *guard = Some(value.clone());
                    downstream(value);
                }
            }))
        })
    }

    /// Map with a fallible function: each value becomes
    /// `Ok(mapped)` or `Err(error)`.
    pub fn try_map<U: Clone + Send + 'static, F: Fn(T) -> Result<U, CombineError> + Send + Sync + 'static>(
        &self,
        f: F,
    ) -> AnyPublisher<Result<U, CombineError>> {
        let subscribe = self.subscribe.clone();
        let f = Arc::new(f);
        AnyPublisher::new(
            move |downstream: Box<dyn Fn(Result<U, CombineError>) + Send + 'static>| {
                let f = f.clone();
                subscribe(Box::new(move |value| {
                    downstream(f(value));
                }))
            },
        )
    }

    /// Keep a value only when `f` says yes; a failing check
    /// becomes `Err(error)` instead of dropping the value.
    pub fn try_filter<F: Fn(&T) -> Result<bool, CombineError> + Send + Sync + 'static>(
        &self,
        f: F,
    ) -> AnyPublisher<Result<T, CombineError>> {
        let subscribe = self.subscribe.clone();
        let f = Arc::new(f);
        AnyPublisher::new(
            move |downstream: Box<dyn Fn(Result<T, CombineError>) + Send + 'static>| {
                let f = f.clone();
                subscribe(Box::new(move |value| match f(&value) {
                    Ok(true) => downstream(Ok(value)),
                    Ok(false) => {}
                    Err(error) => downstream(Err(error)),
                }))
            },
        )
    }

    /// Deliver through `scheduler` instead of the publishing
    /// thread. The subscription itself is made on the calling
    /// thread: the subscribe closure is not `Send`, so it cannot
    /// be handed to a queue scheduler. With the immediate
    /// scheduler values arrive at once, as before.
    pub fn subscribe_on<S: Scheduler>(&self, scheduler: S) -> AnyPublisher<T> {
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

    /// Share one upstream subscription between all subscribers:
    /// the first subscriber starts the upstream, later ones
    /// join the same stream.
    pub fn share(&self) -> AnyPublisher<T> {
        let subscribe = self.subscribe.clone();
        let subscribers: Arc<Mutex<Vec<(u64, Arc<dyn Fn(T) + Send + Sync + 'static>)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let next_id = Arc::new(AtomicU64::new(1));
        let started = Arc::new(AtomicBool::new(false));
        let upstream_cancellable: Arc<Mutex<Option<AnyCancellable>>> =
            Arc::new(Mutex::new(None));
        // The latest value, replayed to a subscriber that joins
        // after it arrived.
        let latest: Arc<Mutex<Option<T>>> = Arc::new(Mutex::new(None));
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let id = next_id.fetch_add(1, Ordering::SeqCst);
            // Downstream is a plain box, not Sync, so it rides
            // behind a mutex: the stored closure only locks it.
            let downstream = Arc::new(Mutex::new(downstream));
            let subscriber: Arc<dyn Fn(T) + Send + Sync + 'static> =
                Arc::new(move |value| {
                    downstream.lock().unwrap()(value);
                });
            subscribers.lock().unwrap().push((id, subscriber.clone()));
            if let Some(value) = latest.lock().unwrap().clone() {
                subscriber(value);
            }
            if !started.swap(true, Ordering::SeqCst) {
                let subscribers = subscribers.clone();
                let latest = latest.clone();
                let c = subscribe(Box::new(move |value| {
                    *latest.lock().unwrap() = Some(value.clone());
                    for (_, sub) in subscribers.lock().unwrap().iter() {
                        sub(value.clone());
                    }
                }));
                *upstream_cancellable.lock().unwrap() = Some(c);
            }
            let subscribers = subscribers.clone();
            let upstream_cancellable = upstream_cancellable.clone();
            let started = started.clone();
            AnyCancellable::with_cancel(move || {
                subscribers.lock().unwrap().retain(|(i, _)| *i != id);
                if subscribers.lock().unwrap().is_empty() {
                    if let Some(c) = upstream_cancellable.lock().unwrap().take() {
                        c.cancel();
                    }
                    started.store(false, Ordering::SeqCst);
                }
            })
        })
    }

    /// Multicast through `subject`: values flow to the subject
    /// only after `connect` runs.
    pub fn multicast(
        &self,
        subject: PassthroughSubject<T>,
    ) -> ConnectablePublisher<T> {
        ConnectablePublisher {
            upstream: self.subscribe.clone(),
            subject,
            connected: Rc::new(Cell::new(false)),
            connection: Rc::new(RefCell::new(None)),
        }
    }

    /// Hold each value until the clock has advanced
    /// `duration_ms` past its arrival, then deliver the latest
    /// one. `tick` flushes what is due.
    pub fn debounce(&self, duration_ms: u64, clock: ManualClock) -> DebouncedPublisher<T> {
        DebouncedPublisher {
            upstream: self.subscribe.clone(),
            duration_ms,
            clock,
            pending: Arc::new(Mutex::new(None)),
            downstream: Arc::new(Mutex::new(None)),
            upstream_cancellable: Arc::new(Mutex::new(None)),
            subscribed: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Deliver at most one value per `duration_ms`. With
    /// `latest`, the newest value inside the window is delivered
    /// when the window ends; without it, values inside the
    /// window are dropped. `tick` flushes what is due.
    pub fn throttle(
        &self,
        duration_ms: u64,
        latest: bool,
        clock: ManualClock,
    ) -> ThrottledPublisher<T> {
        ThrottledPublisher {
            upstream: self.subscribe.clone(),
            duration_ms,
            latest,
            clock,
            last_delivered: Arc::new(Mutex::new(None)),
            pending: Arc::new(Mutex::new(None)),
            downstream: Arc::new(Mutex::new(None)),
            upstream_cancellable: Arc::new(Mutex::new(None)),
            subscribed: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Deliver each value `duration_ms` after it arrives.
    /// `tick` flushes what is due, in arrival order.
    pub fn delay(&self, duration_ms: u64, clock: ManualClock) -> DelayedPublisher<T> {
        DelayedPublisher {
            upstream: self.subscribe.clone(),
            duration_ms,
            clock,
            queue: Arc::new(Mutex::new(VecDeque::new())),
            downstream: Arc::new(Mutex::new(None)),
            upstream_cancellable: Arc::new(Mutex::new(None)),
            subscribed: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Error with `CombineError::Timeout` when no value arrives
    /// within `duration_ms` of the last one. Values pass through
    /// as `Ok`. `tick` checks the deadline.
    pub fn timeout(&self, duration_ms: u64, clock: ManualClock) -> TimeoutPublisher<T> {
        TimeoutPublisher {
            upstream: self.subscribe.clone(),
            duration_ms,
            clock,
            start_ms: Arc::new(Mutex::new(None)),
            last_value_ms: Arc::new(Mutex::new(None)),
            timed_out: Arc::new(Mutex::new(false)),
            downstream: Arc::new(Mutex::new(None)),
            upstream_cancellable: Arc::new(Mutex::new(None)),
            subscribed: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl<T: Clone + Send + 'static> AnyPublisher<AnyPublisher<T>> {
    /// Follow only the latest inner publisher: subscribing to
    /// a new inner cancels the previous one.
    pub fn switch_to_latest(&self) -> AnyPublisher<T> {
        let subscribe = self.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let downstream = Arc::new(Mutex::new(downstream));
            let current: Arc<Mutex<Option<AnyCancellable>>> = Arc::new(Mutex::new(None));
            let outer = {
                let downstream = downstream.clone();
                let current = current.clone();
                subscribe(Box::new(move |inner: AnyPublisher<T>| {
                    if let Some(old) = current.lock().unwrap().take() {
                        old.cancel();
                    }
                    let c = inner.sink({
                        let downstream = downstream.clone();
                        move |value| downstream.lock().unwrap()(value)
                    });
                    *current.lock().unwrap() = Some(c);
                }))
            };
            let current = current.clone();
            AnyCancellable::with_cancel(move || {
                outer.cancel();
                if let Some(c) = current.lock().unwrap().take() {
                    c.cancel();
                }
            })
        })
    }
}

impl<T: Clone + Send + 'static> AnyPublisher<Result<T, CombineError>> {
    /// On the first `Err`, subscribe to `fallback` and forward
    /// its values instead. Only an error delivered during the
    /// subscribe call switches to the fallback: an error that
    /// arrives later cannot, because there is no completion
    /// signal to act on.
    pub fn catch(&self, fallback: AnyPublisher<T>) -> AnyPublisher<T> {
        let subscribe = self.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let downstream = Arc::new(Mutex::new(downstream));
            let errored = Arc::new(AtomicBool::new(false));
            let c = subscribe(Box::new({
                let downstream = downstream.clone();
                let errored = errored.clone();
                move |result| match result {
                    Ok(value) => downstream.lock().unwrap()(value),
                    Err(_) => errored.store(true, Ordering::SeqCst),
                }
            }));
            if errored.load(Ordering::SeqCst) {
                let downstream = downstream.clone();
                let fallback_c = fallback.sink(move |value| {
                    downstream.lock().unwrap()(value);
                });
                return AnyCancellable::combining(c, fallback_c);
            }
            AnyCancellable::with_upstream(c)
        })
    }

    /// Replace any `Err` with `value`, so downstream only ever
    /// sees values.
    pub fn replace_error(&self, value: T) -> AnyPublisher<T> {
        let subscribe = self.subscribe.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let value = value.clone();
            subscribe(Box::new(move |result| match result {
                Ok(v) => downstream(v),
                Err(_) => downstream(value.clone()),
            }))
        })
    }

    /// Re-subscribe on `Err`, up to `times` retries. Only
    /// re-runnable upstreams (sequences, deferred publishers)
    /// can produce new values on retry: an error that arrives
    /// after subscribe returned cannot be retried, because
    /// there is no completion signal to act on.
    pub fn retry(&self, times: usize) -> AnyPublisher<Result<T, CombineError>> {
        let subscribe = self.subscribe.clone();
        AnyPublisher::new(
            move |downstream: Box<dyn Fn(Result<T, CombineError>) + Send + 'static>| {
                let downstream = Arc::new(Mutex::new(downstream));
                let remaining = Arc::new(Mutex::new(times));
                loop {
                    let retry = Arc::new(Mutex::new(false));
                    let retry2 = retry.clone();
                    let downstream2 = downstream.clone();
                    let remaining2 = remaining.clone();
                    let subscribe2 = subscribe.clone();
                    let c = subscribe2(Box::new(move |result| match result {
                        Ok(v) => downstream2.lock().unwrap()(Ok(v)),
                        Err(e) => {
                            let mut left = remaining2.lock().unwrap();
                            if *left > 0 {
                                *left -= 1;
                                *retry2.lock().unwrap() = true;
                            } else {
                                downstream2.lock().unwrap()(Err(e));
                            }
                        }
                    }));
                    if !*retry.lock().unwrap() {
                        break c;
                    }
                }
            },
        )
    }
}

/// A publisher shared through a subject: `connect` starts the
/// upstream, `disconnect` stops it, and `autoconnect` starts it
/// on the first subscribe.
pub struct ConnectablePublisher<T: Clone + Send + 'static> {
    upstream: Rc<dyn Fn(Box<dyn Fn(T) + Send + 'static>) -> AnyCancellable + 'static>,
    subject: PassthroughSubject<T>,
    connected: Rc<Cell<bool>>,
    connection: Rc<RefCell<Option<AnyCancellable>>>,
}

impl<T: Clone + Send + 'static> ConnectablePublisher<T> {
    /// Start the upstream into the subject. A second call while
    /// connected does nothing.
    pub fn connect(&self) {
        if self.connected.get() {
            return;
        }
        self.connected.set(true);
        let subject = self.subject.clone();
        let c = (self.upstream)(Box::new(move |value| subject.send(value)));
        *self.connection.borrow_mut() = Some(c);
    }

    /// Stop the upstream.
    pub fn disconnect(&self) {
        if let Some(c) = self.connection.borrow_mut().take() {
            c.cancel();
        }
        self.connected.set(false);
    }

    pub fn is_connected(&self) -> bool {
        self.connected.get()
    }

    /// The subject as a publisher, without starting the upstream.
    pub fn erase_to_any_publisher(&self) -> AnyPublisher<T> {
        self.subject.erase_to_any_publisher()
    }

    /// A publisher that connects on the first subscribe.
    pub fn autoconnect(&self) -> AnyPublisher<T> {
        let subject = self.subject.clone();
        let connected = self.connected.clone();
        let connection = self.connection.clone();
        let upstream = self.upstream.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            // Subscribe first: a synchronous upstream would
            // otherwise deliver into a subject with nobody
            // listening yet, and the values would be lost.
            let downstream = Arc::new(Mutex::new(downstream));
            let sink_c =
                subject.sink(move |value| downstream.lock().unwrap()(value));
            if !connected.get() {
                connected.set(true);
                let subject = subject.clone();
                let c = upstream(Box::new(move |value| subject.send(value)));
                *connection.borrow_mut() = Some(c);
            }
            sink_c
        })
    }
}

/// Debounce: hold each value until the clock has advanced
/// `duration_ms` past its arrival, then deliver the latest one.
pub struct DebouncedPublisher<T: Clone + Send + 'static> {
    upstream: Rc<dyn Fn(Box<dyn Fn(T) + Send + 'static>) -> AnyCancellable + 'static>,
    duration_ms: u64,
    clock: ManualClock,
    pending: Arc<Mutex<Option<(u64, T)>>>,
    downstream: Arc<Mutex<Option<Box<dyn Fn(T) + Send + 'static>>>>,
    upstream_cancellable: Arc<Mutex<Option<AnyCancellable>>>,
    subscribed: Arc<AtomicBool>,
}

impl<T: Clone + Send + 'static> DebouncedPublisher<T> {
    pub fn sink<F: Fn(T) + Send + 'static>(&self, receive: F) -> AnyCancellable {
        *self.downstream.lock().unwrap() = Some(Box::new(receive));
        if !self.subscribed.swap(true, Ordering::SeqCst) {
            let pending = self.pending.clone();
            let clock = self.clock.clone();
            let duration_ms = self.duration_ms;
            let c = (self.upstream)(Box::new(move |value| {
                let deadline = clock.now_ms() + duration_ms;
                *pending.lock().unwrap() = Some((deadline, value));
            }));
            *self.upstream_cancellable.lock().unwrap() = Some(c);
        }
        let pending = self.pending.clone();
        let downstream = self.downstream.clone();
        let upstream_cancellable = self.upstream_cancellable.clone();
        let subscribed = self.subscribed.clone();
        AnyCancellable::with_cancel(move || {
            if let Some(c) = upstream_cancellable.lock().unwrap().take() {
                c.cancel();
            }
            *pending.lock().unwrap() = None;
            *downstream.lock().unwrap() = None;
            subscribed.store(false, Ordering::SeqCst);
        })
    }

    /// Deliver the pending value when its deadline has passed.
    pub fn tick(&self) {
        let now = self.clock.now_ms();
        let due = {
            let mut pending = self.pending.lock().unwrap();
            match &*pending {
                Some((deadline, _)) if now >= *deadline => pending.take(),
                _ => None,
            }
        };
        if let Some((_, value)) = due {
            if let Some(downstream) = self.downstream.lock().unwrap().as_ref() {
                downstream(value);
            }
        }
    }
}

/// Throttle: at most one value per `duration_ms`. With `latest`,
/// the newest value inside the window is delivered when the
/// window ends; without it, values inside the window are
/// dropped.
pub struct ThrottledPublisher<T: Clone + Send + 'static> {
    upstream: Rc<dyn Fn(Box<dyn Fn(T) + Send + 'static>) -> AnyCancellable + 'static>,
    duration_ms: u64,
    latest: bool,
    clock: ManualClock,
    last_delivered: Arc<Mutex<Option<u64>>>,
    pending: Arc<Mutex<Option<(u64, T)>>>,
    downstream: Arc<Mutex<Option<Box<dyn Fn(T) + Send + 'static>>>>,
    upstream_cancellable: Arc<Mutex<Option<AnyCancellable>>>,
    subscribed: Arc<AtomicBool>,
}

impl<T: Clone + Send + 'static> ThrottledPublisher<T> {
    pub fn sink<F: Fn(T) + Send + 'static>(&self, receive: F) -> AnyCancellable {
        *self.downstream.lock().unwrap() = Some(Box::new(receive));
        if !self.subscribed.swap(true, Ordering::SeqCst) {
            let last_delivered = self.last_delivered.clone();
            let pending = self.pending.clone();
            let downstream = self.downstream.clone();
            let clock = self.clock.clone();
            let duration_ms = self.duration_ms;
            let latest = self.latest;
            let c = (self.upstream)(Box::new(move |value| {
                let now = clock.now_ms();
                let due = match *last_delivered.lock().unwrap() {
                    None => true,
                    Some(last) => now - last >= duration_ms,
                };
                if due {
                    *last_delivered.lock().unwrap() = Some(now);
                    if let Some(d) = downstream.lock().unwrap().as_ref() {
                        d(value);
                    }
                } else if latest {
                    let deadline =
                        last_delivered.lock().unwrap().unwrap() + duration_ms;
                    *pending.lock().unwrap() = Some((deadline, value));
                }
            }));
            *self.upstream_cancellable.lock().unwrap() = Some(c);
        }
        let pending = self.pending.clone();
        let downstream = self.downstream.clone();
        let upstream_cancellable = self.upstream_cancellable.clone();
        let subscribed = self.subscribed.clone();
        AnyCancellable::with_cancel(move || {
            if let Some(c) = upstream_cancellable.lock().unwrap().take() {
                c.cancel();
            }
            *pending.lock().unwrap() = None;
            *downstream.lock().unwrap() = None;
            subscribed.store(false, Ordering::SeqCst);
        })
    }

    /// Deliver the pending latest value when its window ends.
    pub fn tick(&self) {
        let now = self.clock.now_ms();
        let due = {
            let mut pending = self.pending.lock().unwrap();
            match &*pending {
                Some((deadline, _)) if now >= *deadline => pending.take(),
                _ => None,
            }
        };
        if let Some((deadline, value)) = due {
            *self.last_delivered.lock().unwrap() = Some(deadline);
            if let Some(downstream) = self.downstream.lock().unwrap().as_ref() {
                downstream(value);
            }
        }
    }
}

/// Delay: deliver each value `duration_ms` after it arrives, in
/// arrival order.
pub struct DelayedPublisher<T: Clone + Send + 'static> {
    upstream: Rc<dyn Fn(Box<dyn Fn(T) + Send + 'static>) -> AnyCancellable + 'static>,
    duration_ms: u64,
    clock: ManualClock,
    queue: Arc<Mutex<VecDeque<(u64, T)>>>,
    downstream: Arc<Mutex<Option<Box<dyn Fn(T) + Send + 'static>>>>,
    upstream_cancellable: Arc<Mutex<Option<AnyCancellable>>>,
    subscribed: Arc<AtomicBool>,
}

impl<T: Clone + Send + 'static> DelayedPublisher<T> {
    pub fn sink<F: Fn(T) + Send + 'static>(&self, receive: F) -> AnyCancellable {
        *self.downstream.lock().unwrap() = Some(Box::new(receive));
        if !self.subscribed.swap(true, Ordering::SeqCst) {
            let queue = self.queue.clone();
            let clock = self.clock.clone();
            let duration_ms = self.duration_ms;
            let c = (self.upstream)(Box::new(move |value| {
                let deadline = clock.now_ms() + duration_ms;
                queue.lock().unwrap().push_back((deadline, value));
            }));
            *self.upstream_cancellable.lock().unwrap() = Some(c);
        }
        let queue = self.queue.clone();
        let downstream = self.downstream.clone();
        let upstream_cancellable = self.upstream_cancellable.clone();
        let subscribed = self.subscribed.clone();
        AnyCancellable::with_cancel(move || {
            if let Some(c) = upstream_cancellable.lock().unwrap().take() {
                c.cancel();
            }
            queue.lock().unwrap().clear();
            *downstream.lock().unwrap() = None;
            subscribed.store(false, Ordering::SeqCst);
        })
    }

    /// Deliver every value whose deadline has passed, in order.
    pub fn tick(&self) {
        let now = self.clock.now_ms();
        loop {
            let next = {
                let mut queue = self.queue.lock().unwrap();
                match queue.front() {
                    Some((deadline, _)) if now >= *deadline => queue.pop_front(),
                    _ => None,
                }
            };
            match next {
                Some((_, value)) => {
                    if let Some(downstream) = self.downstream.lock().unwrap().as_ref() {
                        downstream(value);
                    }
                }
                None => break,
            }
        }
    }
}

/// Timeout: values pass through as `Ok`; when no value arrives
/// within `duration_ms` of the last one, `tick` delivers one
/// `Err(CombineError::Timeout)` and cancels the upstream.
pub struct TimeoutPublisher<T: Clone + Send + 'static> {
    upstream: Rc<dyn Fn(Box<dyn Fn(T) + Send + 'static>) -> AnyCancellable + 'static>,
    duration_ms: u64,
    clock: ManualClock,
    start_ms: Arc<Mutex<Option<u64>>>,
    last_value_ms: Arc<Mutex<Option<u64>>>,
    timed_out: Arc<Mutex<bool>>,
    downstream: Arc<Mutex<Option<Box<dyn Fn(Result<T, CombineError>) + Send + 'static>>>>,
    upstream_cancellable: Arc<Mutex<Option<AnyCancellable>>>,
    subscribed: Arc<AtomicBool>,
}

impl<T: Clone + Send + 'static> TimeoutPublisher<T> {
    pub fn sink<F: Fn(Result<T, CombineError>) + Send + 'static>(
        &self,
        receive: F,
    ) -> AnyCancellable {
        *self.downstream.lock().unwrap() = Some(Box::new(receive));
        if !self.subscribed.swap(true, Ordering::SeqCst) {
            let now = self.clock.now_ms();
            *self.start_ms.lock().unwrap() = Some(now);
            let last_value_ms = self.last_value_ms.clone();
            let downstream = self.downstream.clone();
            let timed_out = self.timed_out.clone();
            let clock = self.clock.clone();
            let c = (self.upstream)(Box::new(move |value| {
                *last_value_ms.lock().unwrap() = Some(clock.now_ms());
                if !*timed_out.lock().unwrap() {
                    if let Some(d) = downstream.lock().unwrap().as_ref() {
                        d(Ok(value));
                    }
                }
            }));
            *self.upstream_cancellable.lock().unwrap() = Some(c);
        }
        let downstream = self.downstream.clone();
        let upstream_cancellable = self.upstream_cancellable.clone();
        let subscribed = self.subscribed.clone();
        AnyCancellable::with_cancel(move || {
            if let Some(c) = upstream_cancellable.lock().unwrap().take() {
                c.cancel();
            }
            *downstream.lock().unwrap() = None;
            subscribed.store(false, Ordering::SeqCst);
        })
    }

    /// Deliver the timeout error when the deadline passes with
    /// no value. Only once.
    pub fn tick(&self) {
        if *self.timed_out.lock().unwrap() {
            return;
        }
        let Some(start) = *self.start_ms.lock().unwrap() else {
            return;
        };
        let last = self.last_value_ms.lock().unwrap().unwrap_or(start);
        if self.clock.now_ms() - last >= self.duration_ms {
            *self.timed_out.lock().unwrap() = true;
            if let Some(c) = self.upstream_cancellable.lock().unwrap().take() {
                c.cancel();
            }
            if let Some(downstream) = self.downstream.lock().unwrap().as_ref() {
                downstream(Err(CombineError::Timeout));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{just, PassthroughSubject};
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
    fn fail_and_empty_deliver_nothing() {
        let (out, recv) = collect::<i32>();
        let _c = fail::<i32>().sink(recv);
        assert!(out.lock().unwrap().is_empty());
        let (out2, recv2) = collect::<i32>();
        let _c2 = empty::<i32>().sink(recv2);
        assert!(out2.lock().unwrap().is_empty());
    }

    #[test]
    fn deferred_builds_fresh_upstream_per_subscriber() {
        let runs = Arc::new(Mutex::new(0));
        let runs2 = runs.clone();
        let pub_ = deferred(move || {
            *runs2.lock().unwrap() += 1;
            just(21)
        });
        let (out, recv) = collect::<i32>();
        let _c1 = pub_.sink(recv);
        let (out2, recv2) = collect::<i32>();
        let _c2 = pub_.sink(recv2);
        assert_eq!(*runs.lock().unwrap(), 2);
        assert_eq!(*out.lock().unwrap(), vec![21]);
        assert_eq!(*out2.lock().unwrap(), vec![21]);
    }

    #[test]
    fn sequence_and_record_replay() {
        let (out, recv) = collect::<i32>();
        let _c = sequence(vec![1, 2, 3]).sink(recv);
        assert_eq!(*out.lock().unwrap(), vec![1, 2, 3]);
        let record = Record::new(vec![4, 5]);
        let (out2, recv2) = collect::<i32>();
        let _c2 = record.publisher().sink(recv2);
        let (out3, recv3) = collect::<i32>();
        let _c3 = record.publisher().sink(recv3);
        assert_eq!(*out2.lock().unwrap(), vec![4, 5]);
        assert_eq!(*out3.lock().unwrap(), vec![4, 5]);
        assert_eq!(record.values(), &[4, 5]);
    }

    #[test]
    fn zip_pairs_in_order() {
        let left = sequence(vec![1, 2, 3]);
        let right = sequence(vec![10, 20]);
        let (out, recv) = collect::<(i32, i32)>();
        let _c = left.zip(right).sink(recv);
        assert_eq!(*out.lock().unwrap(), vec![(1, 10), (2, 20)]);
    }

    #[test]
    fn switch_to_latest_follows_new_inner() {
        // A subject cannot hold publishers: a publisher is not
        // Send, so the outer here is built by hand, registering
        // its downstream in a shared list the test drives.
        let inners: Arc<
            Mutex<Vec<Box<dyn Fn(AnyPublisher<i32>) + Send + 'static>>>,
        > = Arc::new(Mutex::new(Vec::new()));
        let outer = AnyPublisher::new({
            let inners = inners.clone();
            move |downstream| {
                inners.lock().unwrap().push(downstream);
                AnyCancellable::new()
            }
        });
        let switched = outer.switch_to_latest();
        let (out, recv) = collect::<i32>();
        let _c = switched.sink(recv);
        let first = PassthroughSubject::<i32>::new();
        let second = PassthroughSubject::<i32>::new();
        let emit = |inner: AnyPublisher<i32>| {
            for sub in inners.lock().unwrap().iter() {
                sub(inner.clone());
            }
        };
        emit(first.erase_to_any_publisher());
        first.send(1);
        emit(second.erase_to_any_publisher());
        first.send(2);
        second.send(3);
        assert_eq!(*out.lock().unwrap(), vec![1, 3]);
    }

    #[test]
    fn flat_map_merges_inners() {
        let (out, recv) = collect::<i32>();
        let _c = sequence(vec![1, 2])
            .flat_map(|v| just(v * 10))
            .sink(recv);
        assert_eq!(*out.lock().unwrap(), vec![10, 20]);
    }

    #[test]
    fn scan_emits_running_totals() {
        let (out, recv) = collect::<i32>();
        let _c = sequence(vec![1, 2, 3]).scan(0, |acc, v| acc + v).sink(recv);
        assert_eq!(*out.lock().unwrap(), vec![1, 3, 6]);
    }

    #[test]
    fn reduce_collect_count_first_last() {
        let (out, recv) = collect::<i32>();
        let _c = sequence(vec![1, 2, 3]).reduce(0, |acc, v| acc + v).sink(recv);
        assert_eq!(*out.lock().unwrap(), vec![6]);
        let (out2, recv2) = collect::<Vec<i32>>();
        let _c2 = sequence(vec![1, 2, 3]).collect().sink(recv2);
        assert_eq!(*out2.lock().unwrap(), vec![vec![1, 2, 3]]);
        let (out3, recv3) = collect::<usize>();
        let _c3 = sequence(vec![1, 2, 3]).count().sink(recv3);
        assert_eq!(*out3.lock().unwrap(), vec![3]);
        let (out4, recv4) = collect::<i32>();
        let _c4 = sequence(vec![7, 8, 9]).first().sink(recv4);
        assert_eq!(*out4.lock().unwrap(), vec![7]);
        let (out5, recv5) = collect::<i32>();
        let _c5 = sequence(vec![7, 8, 9]).last().sink(recv5);
        assert_eq!(*out5.lock().unwrap(), vec![9]);
    }

    #[test]
    fn reduce_and_collect_emit_nothing_on_empty() {
        let (out, recv) = collect::<i32>();
        let _c = empty::<i32>().reduce(0, |acc, v| acc + v).sink(recv);
        assert!(out.lock().unwrap().is_empty());
        let (out2, recv2) = collect::<Vec<i32>>();
        let _c2 = empty::<i32>().collect().sink(recv2);
        assert!(out2.lock().unwrap().is_empty());
        let (out3, recv3) = collect::<usize>();
        let _c3 = empty::<i32>().count().sink(recv3);
        assert_eq!(*out3.lock().unwrap(), vec![0]);
    }

    #[test]
    fn all_satisfy_contains_min_max() {
        let (out, recv) = collect::<bool>();
        let _c = sequence(vec![2, 4, 6]).all_satisfy(|v| v % 2 == 0).sink(recv);
        assert_eq!(*out.lock().unwrap(), vec![true]);
        let (out2, recv2) = collect::<bool>();
        let _c2 = sequence(vec![2, 3, 6]).all_satisfy(|v| v % 2 == 0).sink(recv2);
        assert_eq!(*out2.lock().unwrap(), vec![false]);
        let (out3, recv3) = collect::<bool>();
        let _c3 = sequence(vec![1, 2, 3]).contains(2).sink(recv3);
        assert_eq!(*out3.lock().unwrap(), vec![true]);
        let (out4, recv4) = collect::<bool>();
        let _c4 = sequence(vec![1, 2, 3]).contains(9).sink(recv4);
        assert_eq!(*out4.lock().unwrap(), vec![false]);
        let (out5, recv5) = collect::<i32>();
        let _c5 = sequence(vec![3, 1, 2]).min().sink(recv5);
        assert_eq!(*out5.lock().unwrap(), vec![1]);
        let (out6, recv6) = collect::<i32>();
        let _c6 = sequence(vec![3, 1, 2]).max().sink(recv6);
        assert_eq!(*out6.lock().unwrap(), vec![3]);
    }

    #[test]
    fn remove_duplicates_drops_consecutive_repeats() {
        let (out, recv) = collect::<i32>();
        let _c = sequence(vec![1, 1, 2, 2, 2, 3, 1]).remove_duplicates().sink(recv);
        assert_eq!(*out.lock().unwrap(), vec![1, 2, 3, 1]);
    }

    #[test]
    fn try_map_filter_catch_replace_retry() {
        let (out, recv) = collect::<Result<i32, CombineError>>();
        let _c = sequence(vec![2, 0, 4])
            .try_map(|v| {
                if v == 0 {
                    Err(CombineError::Failed("zero".to_string()))
                } else {
                    Ok(21 / v)
                }
            })
            .sink(recv);
        assert_eq!(
            *out.lock().unwrap(),
            vec![
                Ok(10),
                Err(CombineError::Failed("zero".to_string())),
                Ok(5)
            ]
        );
        let (out2, recv2) = collect::<Result<i32, CombineError>>();
        let _c2 = sequence(vec![1, 2, 3])
            .try_filter(|v| {
                if *v == 2 {
                    Err(CombineError::Failed("two".to_string()))
                } else {
                    Ok(*v > 1)
                }
            })
            .sink(recv2);
        assert_eq!(
            *out2.lock().unwrap(),
            vec![Err(CombineError::Failed("two".to_string())), Ok(3)]
        );
        let (out3, recv3) = collect::<i32>();
        let _c3 = sequence(vec![1, 0])
            .try_map(|v| {
                if v == 0 {
                    Err(CombineError::Failed("zero".to_string()))
                } else {
                    Ok(v)
                }
            })
            .catch(just(21))
            .sink(recv3);
        assert_eq!(*out3.lock().unwrap(), vec![1, 21]);
        let (out4, recv4) = collect::<i32>();
        let _c4 = sequence(vec![1, 0])
            .try_map(|v| {
                if v == 0 {
                    Err(CombineError::Failed("zero".to_string()))
                } else {
                    Ok(v)
                }
            })
            .replace_error(42)
            .sink(recv4);
        assert_eq!(*out4.lock().unwrap(), vec![1, 42]);
        let attempts = Arc::new(Mutex::new(0));
        let attempts2 = attempts.clone();
        let flaky = deferred(move || {
            let mut n = attempts2.lock().unwrap();
            *n += 1;
            if *n < 3 {
                sequence(vec![Err(CombineError::Failed("flaky".to_string()))])
            } else {
                sequence(vec![Ok(21)])
            }
        });
        let (out5, recv5) = collect::<Result<i32, CombineError>>();
        let _c5 = flaky.retry(3).sink(recv5);
        assert_eq!(*out5.lock().unwrap(), vec![Ok(21)]);
        assert_eq!(*attempts.lock().unwrap(), 3);
    }

    #[test]
    fn debounce_delivers_latest_after_quiet_period() {
        let clock = ManualClock::new();
        let subject = PassthroughSubject::<i32>::new();
        let debounced = subject.erase_to_any_publisher().debounce(100, clock.clone());
        let (out, recv) = collect::<i32>();
        let _c = debounced.sink(recv);
        subject.send(1);
        clock.advance(50);
        debounced.tick();
        assert!(out.lock().unwrap().is_empty());
        subject.send(2);
        clock.advance(60);
        debounced.tick();
        assert!(out.lock().unwrap().is_empty());
        clock.advance(50);
        debounced.tick();
        assert_eq!(*out.lock().unwrap(), vec![2]);
    }

    #[test]
    fn throttle_latest_and_drop_modes() {
        let clock = ManualClock::new();
        let subject = PassthroughSubject::<i32>::new();
        let throttled = subject
            .erase_to_any_publisher()
            .throttle(100, true, clock.clone());
        let (out, recv) = collect::<i32>();
        let _c = throttled.sink(recv);
        subject.send(1);
        subject.send(2);
        subject.send(3);
        assert_eq!(*out.lock().unwrap(), vec![1]);
        clock.advance(100);
        throttled.tick();
        assert_eq!(*out.lock().unwrap(), vec![1, 3]);

        let clock2 = ManualClock::new();
        let subject2 = PassthroughSubject::<i32>::new();
        let throttled2 = subject2
            .erase_to_any_publisher()
            .throttle(100, false, clock2.clone());
        let (out2, recv2) = collect::<i32>();
        let _c2 = throttled2.sink(recv2);
        subject2.send(1);
        subject2.send(2);
        assert_eq!(*out2.lock().unwrap(), vec![1]);
        clock2.advance(100);
        throttled2.tick();
        assert_eq!(*out2.lock().unwrap(), vec![1]);
        subject2.send(4);
        assert_eq!(*out2.lock().unwrap(), vec![1, 4]);
    }

    #[test]
    fn delay_holds_values_in_order() {
        let clock = ManualClock::new();
        let subject = PassthroughSubject::<i32>::new();
        let delayed = subject.erase_to_any_publisher().delay(50, clock.clone());
        let (out, recv) = collect::<i32>();
        let _c = delayed.sink(recv);
        subject.send(1);
        subject.send(2);
        clock.advance(49);
        delayed.tick();
        assert!(out.lock().unwrap().is_empty());
        clock.advance(1);
        delayed.tick();
        assert_eq!(*out.lock().unwrap(), vec![1, 2]);
    }

    #[test]
    fn timeout_errors_when_quiet_and_passes_values() {
        let clock = ManualClock::new();
        let subject = PassthroughSubject::<i32>::new();
        let timed = subject.erase_to_any_publisher().timeout(100, clock.clone());
        let (out, recv) = collect::<Result<i32, CombineError>>();
        let _c = timed.sink(recv);
        subject.send(21);
        clock.advance(99);
        timed.tick();
        assert_eq!(*out.lock().unwrap(), vec![Ok(21)]);
        clock.advance(1);
        timed.tick();
        assert_eq!(
            *out.lock().unwrap(),
            vec![Ok(21), Err(CombineError::Timeout)]
        );
        clock.advance(100);
        timed.tick();
        assert_eq!(out.lock().unwrap().len(), 2);
    }

    #[test]
    fn subscribe_on_immediate_runs_at_once() {
        use super::super::ImmediateScheduler;
        let (out, recv) = collect::<i32>();
        let _c = just(42)
            .subscribe_on(ImmediateScheduler)
            .sink(recv);
        assert_eq!(*out.lock().unwrap(), vec![42]);
    }

    #[test]
    fn share_subscribes_upstream_once() {
        let runs = Arc::new(Mutex::new(0));
        let runs2 = runs.clone();
        let pub_ = deferred(move || {
            *runs2.lock().unwrap() += 1;
            just(21)
        })
        .share();
        let (out, recv) = collect::<i32>();
        let _c1 = pub_.sink(recv);
        let (out2, recv2) = collect::<i32>();
        let _c2 = pub_.sink(recv2);
        assert_eq!(*runs.lock().unwrap(), 1);
        assert_eq!(*out.lock().unwrap(), vec![21]);
        assert_eq!(*out2.lock().unwrap(), vec![21]);
    }

    #[test]
    fn multicast_connects_and_autoconnects() {
        let subject = PassthroughSubject::<i32>::new();
        let pub_ = sequence(vec![1, 2, 3]);
        let connectable = pub_.multicast(subject);
        assert!(!connectable.is_connected());
        let (out, recv) = collect::<i32>();
        let _c = connectable.erase_to_any_publisher().sink(recv);
        connectable.connect();
        assert!(connectable.is_connected());
        assert_eq!(*out.lock().unwrap(), vec![1, 2, 3]);
        connectable.disconnect();
        assert!(!connectable.is_connected());

        let subject2 = PassthroughSubject::<i32>::new();
        let connectable2 = sequence(vec![7, 8]).multicast(subject2);
        let (out2, recv2) = collect::<i32>();
        let _c2 = connectable2.autoconnect().sink(recv2);
        assert_eq!(*out2.lock().unwrap(), vec![7, 8]);
        assert!(connectable2.is_connected());
    }

    #[test]
    fn combine_error_displays() {
        assert_eq!(
            CombineError::Failed("x".to_string()).to_string(),
            "failed: x"
        );
        assert_eq!(CombineError::Timeout.to_string(), "timed out");
    }
}
