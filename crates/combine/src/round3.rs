//! Combine round 3 (Milestone 69): window, pairwise,
//! enumerated, with-latest-from, sample, and key-based distinct
//! operators; timer, range, and cycle publishers; deadline and
//! coalescing schedulers; replay, relay, and filtered subjects.
//! The crate's publishers carry values only, so window emits
//! full windows and keeps a partial window buffered.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::{AnyCancellable, AnyPublisher, PassthroughSubject};

// ---------------------------------------------------------------------
// Operators round 3
// ---------------------------------------------------------------------

/// Groups values into fixed-size windows. A window emits when
/// it fills; a trailing partial window stays buffered because
/// the value-only model has no completion to flush it.
pub fn window3<T: Clone + Send + 'static>(
    source: AnyPublisher<T>,
    size: usize,
) -> AnyPublisher<Vec<T>> {
    let size = size.max(1);
    AnyPublisher::new(move |downstream: Box<dyn Fn(Vec<T>) + Send + 'static>| {
        let downstream = Arc::new(Mutex::new(downstream));
        let buffer: Arc<Mutex<Vec<T>>> = Arc::new(Mutex::new(Vec::new()));
        source.sink(move |value| {
            let full = {
                let mut buffer = buffer.lock().unwrap();
                buffer.push(value);
                if buffer.len() >= size {
                    Some(std::mem::take(&mut *buffer))
                } else {
                    None
                }
            };
            if let Some(window) = full {
                downstream.lock().unwrap()(window);
            }
        })
    })
}

/// Emits `(previous, current)` pairs from the second value on.
pub fn pairwise3<T: Clone + Send + 'static>(
    source: AnyPublisher<T>,
) -> AnyPublisher<(T, T)> {
    AnyPublisher::new(move |downstream: Box<dyn Fn((T, T)) + Send + 'static>| {
        let downstream = Arc::new(Mutex::new(downstream));
        let previous: Arc<Mutex<Option<T>>> = Arc::new(Mutex::new(None));
        source.sink(move |value| {
            let pair = {
                let mut previous = previous.lock().unwrap();
                let pair = previous
                    .as_ref()
                    .map(|prev| (prev.clone(), value.clone()));
                *previous = Some(value);
                pair
            };
            if let Some(pair) = pair {
                downstream.lock().unwrap()(pair);
            }
        })
    })
}

/// Pairs each value with its zero-based index.
pub fn enumerated3<T: Clone + Send + 'static>(
    source: AnyPublisher<T>,
) -> AnyPublisher<(usize, T)> {
    AnyPublisher::new(move |downstream: Box<dyn Fn((usize, T)) + Send + 'static>| {
        let downstream = Arc::new(Mutex::new(downstream));
        let counter = Arc::new(AtomicU64::new(0));
        source.sink(move |value| {
            let index = counter.fetch_add(1, Ordering::SeqCst) as usize;
            downstream.lock().unwrap()((index, value));
        })
    })
}

/// On each primary value, emits it paired with the secondary's
/// latest value. Primary values arriving before the secondary's
/// first value are dropped.
pub fn with_latest_from3<T: Clone + Send + 'static, U: Clone + Send + 'static>(
    primary: AnyPublisher<T>,
    secondary: AnyPublisher<U>,
) -> AnyPublisher<(T, U)> {
    AnyPublisher::new(move |downstream: Box<dyn Fn((T, U)) + Send + 'static>| {
        let downstream = Arc::new(Mutex::new(downstream));
        let latest: Arc<Mutex<Option<U>>> = Arc::new(Mutex::new(None));
        let latest_for_secondary = latest.clone();
        let secondary_sub = secondary.sink(move |value| {
            *latest_for_secondary.lock().unwrap() = Some(value);
        });
        let primary_sub = primary.sink(move |value| {
            let paired = latest.lock().unwrap().clone();
            if let Some(other) = paired {
                downstream.lock().unwrap()((value, other));
            }
        });
        AnyCancellable::combining(primary_sub, secondary_sub)
    })
}

/// Emits the primary's latest value when the trigger fires, but
/// only if a new primary value arrived since the last sample.
pub fn sample3<T: Clone + Send + 'static, U: Clone + Send + 'static>(
    primary: AnyPublisher<T>,
    trigger: AnyPublisher<U>,
) -> AnyPublisher<T> {
    AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
        let downstream = Arc::new(Mutex::new(downstream));
        let pending: Arc<Mutex<Option<T>>> = Arc::new(Mutex::new(None));
        let pending_for_primary = pending.clone();
        let primary_sub = primary.sink(move |value| {
            *pending_for_primary.lock().unwrap() = Some(value);
        });
        let trigger_sub = trigger.sink(move |_| {
            let sampled = pending.lock().unwrap().take();
            if let Some(value) = sampled {
                downstream.lock().unwrap()(value);
            }
        });
        AnyCancellable::combining(primary_sub, trigger_sub)
    })
}

/// Suppresses a value when its key equals the previous value's
/// key. Non-consecutive repeats pass.
pub fn distinct_by_key3<T: Clone + Send + 'static, K: PartialEq + Send + 'static>(
    source: AnyPublisher<T>,
    key: impl Fn(&T) -> K + Send + Sync + 'static,
) -> AnyPublisher<T> {
    let key = Arc::new(key);
    AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
        let downstream = Arc::new(Mutex::new(downstream));
        let key = key.clone();
        let last_key: Arc<Mutex<Option<K>>> = Arc::new(Mutex::new(None));
        source.sink(move |value| {
            let current = key(&value);
            let emit = {
                let mut last = last_key.lock().unwrap();
                let emit = last.as_ref() != Some(&current);
                *last = Some(current);
                emit
            };
            if emit {
                downstream.lock().unwrap()(value);
            }
        })
    })
}

// ---------------------------------------------------------------------
// Publishers round 3
// ---------------------------------------------------------------------

/// Emits a tick number (starting at 1) each time the accumulated
/// advanced time crosses an interval boundary. Time moves only
/// when `advance` is called.
pub struct TimerPublisher3 {
    subject: PassthroughSubject<u64>,
    interval_ms: u64,
    elapsed_ms: u64,
    ticks: u64,
}

impl TimerPublisher3 {
    pub fn new(interval_ms: u64) -> Self {
        Self {
            subject: PassthroughSubject::new(),
            interval_ms: interval_ms.max(1),
            elapsed_ms: 0,
            ticks: 0,
        }
    }

    pub fn publisher(&self) -> AnyPublisher<u64> {
        self.subject.erase_to_any_publisher()
    }

    pub fn sink<F: Fn(u64) + Send + Sync + 'static>(&self, receive: F) -> AnyCancellable {
        self.subject.sink(receive)
    }

    /// Advances the timer. Returns how many ticks fired.
    pub fn advance(&mut self, ms: u64) -> u64 {
        self.elapsed_ms += ms;
        let mut fired = 0;
        while self.elapsed_ms >= self.interval_ms {
            self.elapsed_ms -= self.interval_ms;
            self.ticks += 1;
            fired += 1;
            self.subject.send(self.ticks);
        }
        fired
    }

    pub fn tick_count(&self) -> u64 {
        self.ticks
    }

    pub fn ms_until_next_tick(&self) -> u64 {
        self.interval_ms - self.elapsed_ms
    }
}

/// Emits an arithmetic range on subscribe: `start`, then
/// `start + step`, while below `end` (above `end` for a
/// negative step).
pub struct RangePublisher3 {
    start: i64,
    end: i64,
    step: i64,
}

impl RangePublisher3 {
    pub fn new(start: i64, end: i64, step: i64) -> Self {
        Self {
            start,
            end,
            step: if step == 0 { 1 } else { step },
        }
    }

    pub fn values(&self) -> Vec<i64> {
        let mut values = Vec::new();
        let mut current = self.start;
        loop {
            let inside = if self.step > 0 {
                current < self.end
            } else {
                current > self.end
            };
            if !inside {
                break;
            }
            values.push(current);
            current += self.step;
        }
        values
    }

    pub fn publisher(&self) -> AnyPublisher<i64> {
        let values = self.values();
        AnyPublisher::new(move |downstream: Box<dyn Fn(i64) + Send + 'static>| {
            for value in &values {
                downstream(*value);
            }
            AnyCancellable::new()
        })
    }
}

/// Emits a fixed sequence `times` times on subscribe.
pub struct CyclePublisher3<T: Clone + Send + 'static> {
    values: Vec<T>,
    times: usize,
}

impl<T: Clone + Send + 'static> CyclePublisher3<T> {
    pub fn new(values: Vec<T>, times: usize) -> Self {
        Self { values, times }
    }

    pub fn total_count(&self) -> usize {
        self.values.len() * self.times
    }

    pub fn publisher(&self) -> AnyPublisher<T> {
        let values = self.values.clone();
        let times = self.times;
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            for _ in 0..times {
                for value in &values {
                    downstream(value.clone());
                }
            }
            AnyCancellable::new()
        })
    }
}

// ---------------------------------------------------------------------
// Schedulers round 3
// ---------------------------------------------------------------------

type ScheduledAction3 = Box<dyn FnOnce() + Send>;

/// Runs actions at absolute deadlines on a manual clock. Due
/// actions run in deadline order, ties by scheduling order.
#[derive(Default)]
pub struct DeadlineScheduler3 {
    now_ms: u64,
    next_sequence: u64,
    pending: Vec<(u64, u64, ScheduledAction3)>,
    ran: u64,
}

impl DeadlineScheduler3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn now_ms(&self) -> u64 {
        self.now_ms
    }

    pub fn schedule_at(&mut self, deadline_ms: u64, action: impl FnOnce() + Send + 'static) {
        self.pending
            .push((deadline_ms, self.next_sequence, Box::new(action)));
        self.next_sequence += 1;
    }

    pub fn schedule_after(&mut self, delay_ms: u64, action: impl FnOnce() + Send + 'static) {
        let deadline = self.now_ms + delay_ms;
        self.schedule_at(deadline, action);
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn ran_count(&self) -> u64 {
        self.ran
    }

    /// Advances the clock and runs every action whose deadline
    /// has passed. Returns how many ran.
    pub fn advance_to(&mut self, target_ms: u64) -> usize {
        self.now_ms = self.now_ms.max(target_ms);
        let mut due: Vec<(u64, u64, ScheduledAction3)> = Vec::new();
        let mut keep: Vec<(u64, u64, ScheduledAction3)> = Vec::new();
        for entry in self.pending.drain(..) {
            if entry.0 <= self.now_ms {
                due.push(entry);
            } else {
                keep.push(entry);
            }
        }
        self.pending = keep;
        due.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let count = due.len();
        for (_, _, action) in due {
            action();
            self.ran += 1;
        }
        count
    }

    pub fn advance(&mut self, ms: u64) -> usize {
        let target = self.now_ms + ms;
        self.advance_to(target)
    }

    pub fn run_all(&mut self) -> usize {
        self.advance_to(u64::MAX)
    }
}

/// Keeps at most one pending action per key: scheduling the
/// same key again replaces the earlier action. Actions run in
/// the order their keys were first scheduled.
#[derive(Default)]
pub struct CoalescingScheduler3 {
    order: Vec<String>,
    actions: std::collections::HashMap<String, ScheduledAction3>,
    replaced: u64,
}

impl CoalescingScheduler3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn schedule(&mut self, key: &str, action: impl FnOnce() + Send + 'static) {
        if self.actions.insert(key.to_string(), Box::new(action)).is_some() {
            self.replaced += 1;
        } else {
            self.order.push(key.to_string());
        }
    }

    pub fn pending_count(&self) -> usize {
        self.actions.len()
    }

    pub fn replaced_count(&self) -> u64 {
        self.replaced
    }

    pub fn run_all(&mut self) -> usize {
        let order = std::mem::take(&mut self.order);
        let mut count = 0;
        for key in order {
            if let Some(action) = self.actions.remove(&key) {
                action();
                count += 1;
            }
        }
        count
    }
}

// ---------------------------------------------------------------------
// Subjects round 3
// ---------------------------------------------------------------------

struct ReplayInner3<T> {
    buffer: Vec<T>,
    subscribers: Vec<(u64, Arc<dyn Fn(T) + Send + Sync>)>,
    cancelled: std::collections::HashSet<u64>,
}

/// A subject that buffers the last `capacity` values and replays
/// them to each new subscriber before live values.
pub struct ReplaySubject3<T: Clone + Send + 'static> {
    capacity: usize,
    inner: Arc<Mutex<ReplayInner3<T>>>,
    next_id: Arc<AtomicU64>,
}

impl<T: Clone + Send + 'static> ReplaySubject3<T> {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            inner: Arc::new(Mutex::new(ReplayInner3 {
                buffer: Vec::new(),
                subscribers: Vec::new(),
                cancelled: std::collections::HashSet::new(),
            })),
            next_id: Arc::new(AtomicU64::new(1)),
        }
    }

    pub fn send(&self, value: T) {
        let subs: Vec<Arc<dyn Fn(T) + Send + Sync>> = {
            let mut inner = self.inner.lock().unwrap();
            inner.buffer.push(value.clone());
            if inner.buffer.len() > self.capacity {
                let excess = inner.buffer.len() - self.capacity;
                inner.buffer.drain(..excess);
            }
            inner
                .subscribers
                .iter()
                .filter(|(id, _)| !inner.cancelled.contains(id))
                .map(|(_, sub)| sub.clone())
                .collect()
        };
        for sub in subs {
            sub(value.clone());
        }
    }

    pub fn sink<F: Fn(T) + Send + Sync + 'static>(&self, receive: F) -> AnyCancellable {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let receive: Arc<dyn Fn(T) + Send + Sync> = Arc::new(receive);
        let replay: Vec<T> = {
            let mut inner = self.inner.lock().unwrap();
            inner.subscribers.push((id, receive.clone()));
            inner.buffer.clone()
        };
        for value in replay {
            receive(value);
        }
        let inner = self.inner.clone();
        AnyCancellable::with_cancel(move || {
            inner.lock().unwrap().cancelled.insert(id);
        })
    }

    pub fn buffered(&self) -> Vec<T> {
        self.inner.lock().unwrap().buffer.clone()
    }

    pub fn publisher(&self) -> AnyPublisher<T> {
        let inner = self.inner.clone();
        let next_id = self.next_id.clone();
        AnyPublisher::new(move |downstream: Box<dyn Fn(T) + Send + 'static>| {
            let id = next_id.fetch_add(1, Ordering::SeqCst);
            let downstream = Arc::new(Mutex::new(downstream));
            let receive: Arc<dyn Fn(T) + Send + Sync> = Arc::new(move |value| {
                downstream.lock().unwrap()(value);
            });
            let replay: Vec<T> = {
                let mut inner = inner.lock().unwrap();
                inner.subscribers.push((id, receive.clone()));
                inner.buffer.clone()
            };
            for value in replay {
                receive(value);
            }
            let inner = inner.clone();
            AnyCancellable::with_cancel(move || {
                inner.lock().unwrap().cancelled.insert(id);
            })
        })
    }
}

/// Forwards sent values through a transform into a target
/// subject.
pub struct RelaySubject3<T: Clone + Send + 'static, U: Clone + Send + 'static> {
    target: PassthroughSubject<U>,
    transform: Arc<dyn Fn(T) -> U + Send + Sync>,
    forwarded: Arc<AtomicU64>,
}

impl<T: Clone + Send + 'static, U: Clone + Send + 'static> RelaySubject3<T, U> {
    pub fn new<F: Fn(T) -> U + Send + Sync + 'static>(transform: F) -> Self {
        Self {
            target: PassthroughSubject::new(),
            transform: Arc::new(transform),
            forwarded: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn send(&self, value: T) {
        self.forwarded.fetch_add(1, Ordering::SeqCst);
        self.target.send((self.transform)(value));
    }

    pub fn publisher(&self) -> AnyPublisher<U> {
        self.target.erase_to_any_publisher()
    }

    pub fn sink<F: Fn(U) + Send + Sync + 'static>(&self, receive: F) -> AnyCancellable {
        self.target.sink(receive)
    }

    pub fn forwarded_count(&self) -> u64 {
        self.forwarded.load(Ordering::SeqCst)
    }
}

/// Forwards only values passing a predicate; dropped values are
/// counted.
pub struct FilteredSubject3<T: Clone + Send + 'static> {
    target: PassthroughSubject<T>,
    predicate: Arc<dyn Fn(&T) -> bool + Send + Sync>,
    dropped: Arc<AtomicU64>,
}

impl<T: Clone + Send + 'static> FilteredSubject3<T> {
    pub fn new<F: Fn(&T) -> bool + Send + Sync + 'static>(predicate: F) -> Self {
        Self {
            target: PassthroughSubject::new(),
            predicate: Arc::new(predicate),
            dropped: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Returns true when the value passed the filter.
    pub fn send(&self, value: T) -> bool {
        if (self.predicate)(&value) {
            self.target.send(value);
            true
        } else {
            self.dropped.fetch_add(1, Ordering::SeqCst);
            false
        }
    }

    pub fn publisher(&self) -> AnyPublisher<T> {
        self.target.erase_to_any_publisher()
    }

    pub fn sink<F: Fn(T) + Send + Sync + 'static>(&self, receive: F) -> AnyCancellable {
        self.target.sink(receive)
    }

    pub fn dropped_count(&self) -> u64 {
        self.dropped.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect<T: Clone + Send + 'static>(
        publisher: &AnyPublisher<T>,
    ) -> (Arc<Mutex<Vec<T>>>, AnyCancellable) {
        let values: Arc<Mutex<Vec<T>>> = Arc::new(Mutex::new(Vec::new()));
        let sink_values = values.clone();
        let cancellable = publisher.sink(move |value| {
            sink_values.lock().unwrap().push(value);
        });
        (values, cancellable)
    }

    #[test]
    fn window_and_pairwise_operators() {
        let subject = PassthroughSubject::<i32>::new();
        let (windows, _keep) = collect(&window3(subject.erase_to_any_publisher(), 3));
        for value in 1..=7 {
            subject.send(value);
        }
        assert_eq!(
            *windows.lock().unwrap(),
            vec![vec![1, 2, 3], vec![4, 5, 6]]
        );

        let subject = PassthroughSubject::<i32>::new();
        let (pairs, _keep) = collect(&pairwise3(subject.erase_to_any_publisher()));
        for value in [10, 20, 30] {
            subject.send(value);
        }
        assert_eq!(*pairs.lock().unwrap(), vec![(10, 20), (20, 30)]);
    }

    #[test]
    fn enumerated_and_distinct_operators() {
        let subject = PassthroughSubject::<&str>::new();
        let (indexed, _keep) = collect(&enumerated3(subject.erase_to_any_publisher()));
        subject.send("a");
        subject.send("b");
        assert_eq!(*indexed.lock().unwrap(), vec![(0, "a"), (1, "b")]);

        let subject = PassthroughSubject::<i32>::new();
        let (distinct, _keep) = collect(&distinct_by_key3(
            subject.erase_to_any_publisher(),
            |value: &i32| value / 10,
        ));
        for value in [1, 5, 12, 19, 25, 3] {
            subject.send(value);
        }
        assert_eq!(*distinct.lock().unwrap(), vec![1, 12, 25, 3]);
    }

    #[test]
    fn with_latest_from_and_sample() {
        let primary = PassthroughSubject::<i32>::new();
        let secondary = PassthroughSubject::<&str>::new();
        let (paired, _keep) = collect(&with_latest_from3(
            primary.erase_to_any_publisher(),
            secondary.erase_to_any_publisher(),
        ));
        primary.send(1);
        assert!(paired.lock().unwrap().is_empty());
        secondary.send("x");
        primary.send(2);
        secondary.send("y");
        primary.send(3);
        assert_eq!(*paired.lock().unwrap(), vec![(2, "x"), (3, "y")]);

        let source = PassthroughSubject::<i32>::new();
        let trigger = PassthroughSubject::<()>::new();
        let (sampled, _keep) = collect(&sample3(
            source.erase_to_any_publisher(),
            trigger.erase_to_any_publisher(),
        ));
        trigger.send(());
        source.send(1);
        source.send(2);
        trigger.send(());
        trigger.send(());
        source.send(3);
        trigger.send(());
        assert_eq!(*sampled.lock().unwrap(), vec![2, 3]);
    }

    #[test]
    fn timer_range_and_cycle_publishers() {
        let mut timer = TimerPublisher3::new(100);
        let (ticks, _keep) = collect(&timer.publisher());
        assert_eq!(timer.advance(50), 0);
        assert_eq!(timer.ms_until_next_tick(), 50);
        assert_eq!(timer.advance(250), 3);
        assert_eq!(*ticks.lock().unwrap(), vec![1, 2, 3]);
        assert_eq!(timer.tick_count(), 3);

        let range = RangePublisher3::new(0, 10, 3);
        assert_eq!(range.values(), vec![0, 3, 6, 9]);
        let (values, _keep) = collect(&range.publisher());
        assert_eq!(*values.lock().unwrap(), vec![0, 3, 6, 9]);
        assert_eq!(RangePublisher3::new(5, 0, -2).values(), vec![5, 3, 1]);

        let cycle = CyclePublisher3::new(vec!["a", "b"], 3);
        assert_eq!(cycle.total_count(), 6);
        let (values, _keep) = collect(&cycle.publisher());
        assert_eq!(*values.lock().unwrap(), vec!["a", "b", "a", "b", "a", "b"]);
    }

    #[test]
    fn deadline_scheduler_order() {
        let log: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
        let mut scheduler = DeadlineScheduler3::new();
        let entry = |name: &'static str, log: &Arc<Mutex<Vec<&'static str>>>| {
            let log = log.clone();
            move || log.lock().unwrap().push(name)
        };
        scheduler.schedule_at(300, entry("late", &log));
        scheduler.schedule_at(100, entry("early", &log));
        scheduler.schedule_after(100, entry("same-time", &log));
        assert_eq!(scheduler.pending_count(), 3);
        assert_eq!(scheduler.advance_to(150), 2);
        assert_eq!(*log.lock().unwrap(), vec!["early", "same-time"]);
        assert_eq!(scheduler.pending_count(), 1);
        assert_eq!(scheduler.advance(200), 1);
        assert_eq!(*log.lock().unwrap(), vec!["early", "same-time", "late"]);
        assert_eq!(scheduler.ran_count(), 3);
        assert_eq!(scheduler.now_ms(), 350);
    }

    #[test]
    fn coalescing_scheduler_replaces() {
        let log: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let mut scheduler = CoalescingScheduler3::new();
        let log_a = log.clone();
        scheduler.schedule("save", move || log_a.lock().unwrap().push("old".into()));
        let log_b = log.clone();
        scheduler.schedule("load", move || log_b.lock().unwrap().push("load".into()));
        let log_c = log.clone();
        scheduler.schedule("save", move || log_c.lock().unwrap().push("new".into()));
        assert_eq!(scheduler.pending_count(), 2);
        assert_eq!(scheduler.replaced_count(), 1);
        assert_eq!(scheduler.run_all(), 2);
        assert_eq!(*log.lock().unwrap(), vec!["new".to_string(), "load".to_string()]);
        assert_eq!(scheduler.pending_count(), 0);
    }

    #[test]
    fn replay_subject_replays_buffer() {
        let subject = ReplaySubject3::<i32>::new(2);
        subject.send(1);
        subject.send(2);
        subject.send(3);
        assert_eq!(subject.buffered(), vec![2, 3]);
        let (values, _keep) = collect(&subject.publisher());
        assert_eq!(*values.lock().unwrap(), vec![2, 3]);
        subject.send(4);
        assert_eq!(*values.lock().unwrap(), vec![2, 3, 4]);
        let (late, _keep) = collect(&subject.publisher());
        assert_eq!(*late.lock().unwrap(), vec![3, 4]);
    }

    #[test]
    fn relay_and_filtered_subjects() {
        let relay = RelaySubject3::<i32, String>::new(|value| format!("n={value}"));
        let (values, _keep) = collect(&relay.publisher());
        relay.send(7);
        relay.send(8);
        assert_eq!(*values.lock().unwrap(), vec!["n=7".to_string(), "n=8".to_string()]);
        assert_eq!(relay.forwarded_count(), 2);

        let filtered = FilteredSubject3::<i32>::new(|value| value % 2 == 0);
        let (values, _keep) = collect(&filtered.publisher());
        assert!(filtered.send(2));
        assert!(!filtered.send(3));
        assert!(filtered.send(4));
        assert_eq!(*values.lock().unwrap(), vec![2, 4]);
        assert_eq!(filtered.dropped_count(), 1);
    }
}
