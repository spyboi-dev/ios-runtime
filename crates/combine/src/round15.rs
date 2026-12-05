//! Combine round 15 (Milestone 120):
//! `Future15`/`Promise15`, future/promise
//! resolution (single resolution wins, late
//! subscribers answered immediately, `map` and
//! `recover` chaining through the subscription,
//! cancellation refusing later resolution);
//! `PassthroughSubject15`, subject semantics
//! (values reach only current subscribers, no
//! replay, terminal events replayed to late
//! subscribers, subscription cancellation);
//! `Debounce15` and `Throttle15`, timing
//! operators on a caller clock (debounce
//! coalescing a burst into its last value,
//! throttle leading-edge emission with optional
//! trailing latest value); and `Zip15` /
//! `CombineLatest15`, pairing operators (zip
//! pairing nth with nth and finishing with the
//! shorter side, combineLatest emitting on
//! every input once both sides have values).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

// ---------------------------------------------------------------------
// Future / Promise
// ---------------------------------------------------------------------

/// The settled outcome of a future.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FutureOutcome15 {
    Value(i64),
    Failed(String),
    Cancelled,
}

/// Polling a future.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FuturePoll15 {
    Pending,
    Ready(FutureOutcome15),
}

type Subscriber15 = Box<dyn FnOnce(FutureOutcome15)>;

struct FutureInner15 {
    outcome: Option<FutureOutcome15>,
    subscribers: Vec<Subscriber15>,
}

/// A future over `i64` values: a read handle
/// whose outcome settles exactly once.
#[derive(Clone)]
pub struct Future15 {
    inner: Rc<RefCell<FutureInner15>>,
}

/// The write side of a future.
pub struct Promise15 {
    inner: Rc<RefCell<FutureInner15>>,
}

impl std::fmt::Debug for Future15 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Future15")
            .field("poll", &self.poll())
            .finish()
    }
}

impl std::fmt::Debug for Promise15 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Promise15")
            .field("settled", &self.inner.borrow().outcome.is_some())
            .finish()
    }
}

impl Future15 {
    /// A future/promise pair.
    pub fn pair() -> (Promise15, Future15) {
        let inner = Rc::new(RefCell::new(FutureInner15 {
            outcome: None,
            subscribers: Vec::new(),
        }));
        (
            Promise15 {
                inner: Rc::clone(&inner),
            },
            Future15 { inner },
        )
    }

    pub fn resolved(value: i64) -> Future15 {
        let (promise, future) = Self::pair();
        promise.resolve(value);
        future
    }

    pub fn failed(message: &str) -> Future15 {
        let (promise, future) = Self::pair();
        promise.reject(message);
        future
    }

    pub fn poll(&self) -> FuturePoll15 {
        match &self.inner.borrow().outcome {
            Some(outcome) => FuturePoll15::Ready(outcome.clone()),
            None => FuturePoll15::Pending,
        }
    }

    pub fn is_settled(&self) -> bool {
        self.inner.borrow().outcome.is_some()
    }

    /// Register a completion handler. A settled
    /// future calls it immediately.
    pub fn subscribe<F: FnOnce(FutureOutcome15) + 'static>(&self, handler: F) {
        let settled = self.inner.borrow().outcome.clone();
        match settled {
            Some(outcome) => handler(outcome),
            None => self.inner.borrow_mut().subscribers.push(Box::new(handler)),
        }
    }

    /// Transform a successful value; failures and
    /// cancellation pass through unchanged.
    pub fn map<F: Fn(i64) -> i64 + 'static>(&self, f: F) -> Future15 {
        let (promise, future) = Self::pair();
        self.subscribe(move |outcome| match outcome {
            FutureOutcome15::Value(v) => {
                promise.resolve(f(v));
            }
            FutureOutcome15::Failed(message) => {
                promise.reject(&message);
            }
            FutureOutcome15::Cancelled => {
                promise.cancel();
            }
        });
        future
    }

    /// Recover from a failure with a replacement
    /// value; successes pass through.
    pub fn recover<F: Fn(&str) -> i64 + 'static>(&self, f: F) -> Future15 {
        let (promise, future) = Self::pair();
        self.subscribe(move |outcome| match outcome {
            FutureOutcome15::Value(v) => {
                promise.resolve(v);
            }
            FutureOutcome15::Failed(message) => {
                promise.resolve(f(&message));
            }
            FutureOutcome15::Cancelled => {
                promise.cancel();
            }
        });
        future
    }

    /// Chain into another future: the returned
    /// future settles with the inner future's
    /// outcome.
    pub fn flat_map<F: Fn(i64) -> Future15 + 'static>(&self, f: F) -> Future15 {
        let (promise, future) = Self::pair();
        let promise = Rc::new(RefCell::new(Some(promise)));
        self.subscribe(move |outcome| match outcome {
            FutureOutcome15::Value(v) => {
                let inner = f(v);
                let promise = Rc::clone(&promise);
                inner.subscribe(move |inner_outcome| {
                    if let Some(p) = promise.borrow_mut().take() {
                        p.settle(inner_outcome);
                    }
                });
            }
            FutureOutcome15::Failed(message) => {
                if let Some(p) = promise.borrow_mut().take() {
                    p.reject(&message);
                }
            }
            FutureOutcome15::Cancelled => {
                if let Some(p) = promise.borrow_mut().take() {
                    p.cancel();
                }
            }
        });
        future
    }

    /// Cancel the future: subscribers observe
    /// cancellation and the promise can no longer
    /// resolve. Returns false when already settled.
    pub fn cancel(&self) -> bool {
        settle15(&self.inner, FutureOutcome15::Cancelled)
    }
}

fn settle15(inner: &Rc<RefCell<FutureInner15>>, outcome: FutureOutcome15) -> bool {
    let subscribers = {
        let mut guard = inner.borrow_mut();
        if guard.outcome.is_some() {
            return false;
        }
        guard.outcome = Some(outcome.clone());
        std::mem::take(&mut guard.subscribers)
    };
    for subscriber in subscribers {
        subscriber(outcome.clone());
    }
    true
}

impl Promise15 {
    pub fn settle(&self, outcome: FutureOutcome15) -> bool {
        settle15(&self.inner, outcome)
    }

    /// Resolve with a value. The first settlement
    /// wins; later calls return false.
    pub fn resolve(&self, value: i64) -> bool {
        self.settle(FutureOutcome15::Value(value))
    }

    pub fn reject(&self, message: &str) -> bool {
        self.settle(FutureOutcome15::Failed(message.to_string()))
    }

    pub fn cancel(&self) -> bool {
        self.settle(FutureOutcome15::Cancelled)
    }

    pub fn is_settled(&self) -> bool {
        self.inner.borrow().outcome.is_some()
    }
}

// ---------------------------------------------------------------------
// Passthrough subject
// ---------------------------------------------------------------------

/// Subject terminal events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubjectEvent15 {
    Value(i64),
    Finished,
    Failed(String),
}

/// A passthrough subject: values go to the
/// subscribers registered at send time and are
/// never replayed. After a terminal event,
/// late subscribers receive only the terminal
/// event, and further sends are dropped.
#[derive(Debug, Clone, Default)]
pub struct PassthroughSubject15 {
    subscribers: Vec<u64>,
    next_subscriber: u64,
    deliveries: Vec<(u64, SubjectEvent15)>,
    terminal: Option<SubjectEvent15>,
    pub dropped_after_terminal: u64,
}

impl PassthroughSubject15 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Subscribe; returns the subscription id.
    /// After termination the subscriber is
    /// answered with the terminal event at once
    /// and not retained.
    pub fn subscribe(&mut self) -> u64 {
        self.next_subscriber += 1;
        let id = self.next_subscriber;
        if let Some(terminal) = &self.terminal {
            let terminal = terminal.clone();
            self.deliveries.push((id, terminal));
        } else {
            self.subscribers.push(id);
        }
        id
    }

    pub fn cancel_subscription(&mut self, id: u64) -> bool {
        let before = self.subscribers.len();
        self.subscribers.retain(|s| *s != id);
        self.subscribers.len() != before
    }

    pub fn subscriber_count(&self) -> usize {
        self.subscribers.len()
    }

    pub fn send(&mut self, value: i64) {
        if self.terminal.is_some() {
            self.dropped_after_terminal += 1;
            return;
        }
        for id in &self.subscribers {
            self.deliveries.push((*id, SubjectEvent15::Value(value)));
        }
    }

    fn terminate(&mut self, event: SubjectEvent15) {
        if self.terminal.is_some() {
            self.dropped_after_terminal += 1;
            return;
        }
        for id in &self.subscribers {
            self.deliveries.push((*id, event.clone()));
        }
        self.subscribers.clear();
        self.terminal = Some(event);
    }

    pub fn send_finished(&mut self) {
        self.terminate(SubjectEvent15::Finished);
    }

    pub fn send_failure(&mut self, message: &str) {
        self.terminate(SubjectEvent15::Failed(message.to_string()));
    }

    pub fn is_terminated(&self) -> bool {
        self.terminal.is_some()
    }

    /// Every delivery, in order.
    pub fn deliveries(&self) -> &[(u64, SubjectEvent15)] {
        &self.deliveries
    }

    /// Values one subscriber received.
    pub fn values_for(&self, id: u64) -> Vec<i64> {
        self.deliveries
            .iter()
            .filter(|(subscriber, _)| *subscriber == id)
            .filter_map(|(_, event)| match event {
                SubjectEvent15::Value(v) => Some(*v),
                _ => None,
            })
            .collect()
    }
}

// ---------------------------------------------------------------------
// Debounce / throttle
// ---------------------------------------------------------------------

/// Debounce: a value is emitted only after the
/// input has been quiet for the interval. Each
/// new value replaces the pending one and
/// restarts the quiet period.
#[derive(Debug, Clone)]
pub struct Debounce15 {
    interval_ms: u64,
    pending: Option<(i64, u64)>,
    emitted: Vec<i64>,
    pub coalesced: u64,
}

impl Debounce15 {
    pub fn new(interval_ms: u64) -> Self {
        Self {
            interval_ms,
            pending: None,
            emitted: Vec::new(),
            coalesced: 0,
        }
    }

    pub fn send(&mut self, value: i64, now_ms: u64) {
        if self.pending.is_some() {
            self.coalesced += 1;
        }
        self.pending = Some((value, now_ms + self.interval_ms));
    }

    /// Emit the pending value when its quiet
    /// period has elapsed.
    pub fn poll(&mut self, now_ms: u64) -> Vec<i64> {
        match self.pending {
            Some((value, deadline)) if now_ms >= deadline => {
                self.pending = None;
                self.emitted.push(value);
                vec![value]
            }
            _ => Vec::new(),
        }
    }

    /// Emit the pending value immediately (the
    /// upstream finished).
    pub fn flush(&mut self) -> Vec<i64> {
        match self.pending.take() {
            Some((value, _)) => {
                self.emitted.push(value);
                vec![value]
            }
            None => Vec::new(),
        }
    }

    pub fn cancel_pending(&mut self) {
        self.pending = None;
    }

    pub fn emitted(&self) -> &[i64] {
        &self.emitted
    }

    pub fn pending_deadline(&self) -> Option<u64> {
        self.pending.map(|(_, deadline)| deadline)
    }
}

/// Throttle: the first value of a window emits
/// at once; later values in the window either
/// replace a trailing pending value (`latest`)
/// or drop. The trailing value emits when the
/// window ends.
#[derive(Debug, Clone)]
pub struct Throttle15 {
    interval_ms: u64,
    latest: bool,
    window_end: Option<u64>,
    pending: Option<i64>,
    emitted: Vec<i64>,
    pub dropped: u64,
}

impl Throttle15 {
    pub fn new(interval_ms: u64, latest: bool) -> Self {
        Self {
            interval_ms,
            latest,
            window_end: None,
            pending: None,
            emitted: Vec::new(),
            dropped: 0,
        }
    }

    fn emit(&mut self, value: i64, now_ms: u64) -> Vec<i64> {
        self.window_end = Some(now_ms + self.interval_ms);
        self.emitted.push(value);
        vec![value]
    }

    pub fn send(&mut self, value: i64, now_ms: u64) -> Vec<i64> {
        // A trailing value whose window has ended
        // emits first, opening a new window.
        let mut out = self.poll(now_ms);
        match self.window_end {
            None => out.extend(self.emit(value, now_ms)),
            Some(end) if now_ms >= end => out.extend(self.emit(value, now_ms)),
            Some(_) => {
                if self.latest {
                    if self.pending.is_some() {
                        self.dropped += 1;
                    }
                    self.pending = Some(value);
                } else {
                    self.dropped += 1;
                }
            }
        }
        out
    }

    pub fn poll(&mut self, now_ms: u64) -> Vec<i64> {
        match (self.window_end, self.pending) {
            (Some(end), Some(value)) if now_ms >= end => {
                self.pending = None;
                self.emit(value, now_ms)
            }
            _ => Vec::new(),
        }
    }

    pub fn emitted(&self) -> &[i64] {
        &self.emitted
    }
}

// ---------------------------------------------------------------------
// Zip / combineLatest
// ---------------------------------------------------------------------

/// Zip: pairs the nth value of each side. The
/// output finishes when either side finishes
/// and its queued values are exhausted.
#[derive(Debug, Clone, Default)]
pub struct Zip15 {
    queue_a: VecDeque<i64>,
    queue_b: VecDeque<i64>,
    finished_a: bool,
    finished_b: bool,
    failure: Option<String>,
    emitted: Vec<(i64, i64)>,
}

impl Zip15 {
    pub fn new() -> Self {
        Self::default()
    }

    fn drain(&mut self) -> Vec<(i64, i64)> {
        let mut out = Vec::new();
        while !self.queue_a.is_empty() && !self.queue_b.is_empty() {
            let pair = (
                self.queue_a.pop_front().unwrap(),
                self.queue_b.pop_front().unwrap(),
            );
            self.emitted.push(pair);
            out.push(pair);
        }
        out
    }

    pub fn send_a(&mut self, value: i64) -> Vec<(i64, i64)> {
        if self.failure.is_some() || self.finished_a {
            return Vec::new();
        }
        self.queue_a.push_back(value);
        self.drain()
    }

    pub fn send_b(&mut self, value: i64) -> Vec<(i64, i64)> {
        if self.failure.is_some() || self.finished_b {
            return Vec::new();
        }
        self.queue_b.push_back(value);
        self.drain()
    }

    pub fn finish_a(&mut self) {
        self.finished_a = true;
    }

    pub fn finish_b(&mut self) {
        self.finished_b = true;
    }

    pub fn fail(&mut self, message: &str) {
        if self.failure.is_none() {
            self.failure = Some(message.to_string());
        }
    }

    /// Zip is finished when a side finished and
    /// can no longer pair (its queue is empty),
    /// or on failure.
    pub fn is_finished(&self) -> bool {
        self.failure.is_some()
            || (self.finished_a && self.queue_a.is_empty())
            || (self.finished_b && self.queue_b.is_empty())
    }

    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    pub fn emitted(&self) -> &[(i64, i64)] {
        &self.emitted
    }
}

/// CombineLatest: once both sides have produced
/// a value, every new value emits a pair with
/// the other side's latest. Finishes when both
/// sides finish; a failure on either side fails
/// the output at once.
#[derive(Debug, Clone, Default)]
pub struct CombineLatest15 {
    latest_a: Option<i64>,
    latest_b: Option<i64>,
    finished_a: bool,
    finished_b: bool,
    failure: Option<String>,
    emitted: Vec<(i64, i64)>,
}

impl CombineLatest15 {
    pub fn new() -> Self {
        Self::default()
    }

    fn maybe_emit(&mut self) -> Vec<(i64, i64)> {
        match (self.latest_a, self.latest_b) {
            (Some(a), Some(b)) => {
                self.emitted.push((a, b));
                vec![(a, b)]
            }
            _ => Vec::new(),
        }
    }

    pub fn send_a(&mut self, value: i64) -> Vec<(i64, i64)> {
        if self.failure.is_some() || self.finished_a {
            return Vec::new();
        }
        self.latest_a = Some(value);
        self.maybe_emit()
    }

    pub fn send_b(&mut self, value: i64) -> Vec<(i64, i64)> {
        if self.failure.is_some() || self.finished_b {
            return Vec::new();
        }
        self.latest_b = Some(value);
        self.maybe_emit()
    }

    pub fn finish_a(&mut self) {
        self.finished_a = true;
    }

    pub fn finish_b(&mut self) {
        self.finished_b = true;
    }

    pub fn fail(&mut self, message: &str) {
        if self.failure.is_none() {
            self.failure = Some(message.to_string());
        }
    }

    pub fn is_finished(&self) -> bool {
        self.failure.is_some() || (self.finished_a && self.finished_b)
    }

    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    pub fn emitted(&self) -> &[(i64, i64)] {
        &self.emitted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn future_first_resolution_wins() {
        let (promise, future) = Future15::pair();
        assert_eq!(future.poll(), FuturePoll15::Pending);
        assert!(promise.resolve(42));
        assert!(!promise.resolve(7));
        assert!(!promise.reject("late"));
        assert_eq!(
            future.poll(),
            FuturePoll15::Ready(FutureOutcome15::Value(42))
        );
    }

    #[test]
    fn future_subscribers_called_once_and_late_immediately() {
        let (promise, future) = Future15::pair();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let seen2 = Rc::clone(&seen);
        future.subscribe(move |outcome| seen2.borrow_mut().push(outcome));
        promise.resolve(3);
        assert_eq!(seen.borrow().len(), 1);
        let seen3 = Rc::clone(&seen);
        future.subscribe(move |outcome| seen3.borrow_mut().push(outcome));
        assert_eq!(seen.borrow().len(), 2);
        assert_eq!(seen.borrow()[1], FutureOutcome15::Value(3));
    }

    #[test]
    fn future_map_and_recover_chain() {
        let (promise, future) = Future15::pair();
        let mapped = future.map(|v| v * 2 + 1);
        assert_eq!(mapped.poll(), FuturePoll15::Pending);
        promise.resolve(10);
        assert_eq!(
            mapped.poll(),
            FuturePoll15::Ready(FutureOutcome15::Value(21))
        );
        let recovered = Future15::failed("boom").recover(|e| e.len() as i64);
        assert_eq!(
            recovered.poll(),
            FuturePoll15::Ready(FutureOutcome15::Value(4))
        );
        let passthrough = Future15::resolved(5).recover(|_| 99);
        assert_eq!(
            passthrough.poll(),
            FuturePoll15::Ready(FutureOutcome15::Value(5))
        );
    }

    #[test]
    fn future_flat_map_follows_inner() {
        let (promise, future) = Future15::pair();
        let chained = future.flat_map(|v| Future15::resolved(v + 100));
        promise.resolve(1);
        assert_eq!(
            chained.poll(),
            FuturePoll15::Ready(FutureOutcome15::Value(101))
        );
        let failed = Future15::resolved(1).flat_map(|_| Future15::failed("inner"));
        assert_eq!(
            failed.poll(),
            FuturePoll15::Ready(FutureOutcome15::Failed("inner".to_string()))
        );
    }

    #[test]
    fn future_cancellation_refuses_resolution() {
        let (promise, future) = Future15::pair();
        let mapped = future.map(|v| v + 1);
        assert!(future.cancel());
        assert!(!future.cancel());
        assert!(!promise.resolve(1));
        assert_eq!(
            mapped.poll(),
            FuturePoll15::Ready(FutureOutcome15::Cancelled)
        );
        // Recover does not resurrect a cancelled
        // future.
        let recovered = future.recover(|_| 0);
        assert_eq!(
            recovered.poll(),
            FuturePoll15::Ready(FutureOutcome15::Cancelled)
        );
    }

    #[test]
    fn passthrough_delivers_only_to_current_subscribers() {
        let mut subject = PassthroughSubject15::new();
        let a = subject.subscribe();
        subject.send(1);
        let b = subject.subscribe();
        subject.send(2);
        assert_eq!(subject.values_for(a), vec![1, 2]);
        // No replay for the late subscriber.
        assert_eq!(subject.values_for(b), vec![2]);
        assert!(subject.cancel_subscription(a));
        subject.send(3);
        assert_eq!(subject.values_for(a), vec![1, 2]);
        assert_eq!(subject.values_for(b), vec![2, 3]);
        assert_eq!(subject.subscriber_count(), 1);
    }

    #[test]
    fn passthrough_terminal_replays_to_late_subscribers() {
        let mut subject = PassthroughSubject15::new();
        let a = subject.subscribe();
        subject.send(1);
        subject.send_finished();
        subject.send(2);
        assert_eq!(subject.dropped_after_terminal, 1);
        assert_eq!(subject.values_for(a), vec![1]);
        let late = subject.subscribe();
        assert_eq!(subject.values_for(late), vec![]);
        assert!(subject
            .deliveries()
            .contains(&(late, SubjectEvent15::Finished)));
        assert_eq!(subject.subscriber_count(), 0);
        subject.send_failure("ignored");
        assert_eq!(subject.dropped_after_terminal, 2);
    }

    #[test]
    fn debounce_coalesces_burst_to_last_value() {
        let mut debounce = Debounce15::new(100);
        debounce.send(1, 0);
        debounce.send(2, 50);
        debounce.send(3, 90);
        assert_eq!(debounce.poll(150), vec![]);
        assert_eq!(debounce.poll(190), vec![3]);
        assert_eq!(debounce.coalesced, 2);
        assert_eq!(debounce.emitted(), &[3]);
        debounce.send(4, 200);
        assert_eq!(debounce.flush(), vec![4]);
        debounce.send(5, 300);
        debounce.cancel_pending();
        assert_eq!(debounce.poll(1_000), vec![]);
    }

    #[test]
    fn throttle_leading_and_trailing_latest() {
        let mut throttle = Throttle15::new(100, true);
        assert_eq!(throttle.send(1, 0), vec![1]);
        assert_eq!(throttle.send(2, 30), vec![]);
        assert_eq!(throttle.send(3, 60), vec![]);
        assert_eq!(throttle.dropped, 1);
        assert_eq!(throttle.poll(100), vec![3]);
        assert_eq!(throttle.send(4, 150), vec![]);
        assert_eq!(throttle.poll(200), vec![4]);
        assert_eq!(throttle.emitted(), &[1, 3, 4]);
    }

    #[test]
    fn throttle_drop_mode_discards_in_window() {
        let mut throttle = Throttle15::new(100, false);
        assert_eq!(throttle.send(1, 0), vec![1]);
        assert_eq!(throttle.send(2, 50), vec![]);
        assert_eq!(throttle.poll(150), vec![]);
        assert_eq!(throttle.send(3, 150), vec![3]);
        assert_eq!(throttle.dropped, 1);
        assert_eq!(throttle.emitted(), &[1, 3]);
    }

    #[test]
    fn zip_pairs_nth_with_nth() {
        let mut zip = Zip15::new();
        assert_eq!(zip.send_a(1), vec![]);
        assert_eq!(zip.send_a(2), vec![]);
        assert_eq!(zip.send_b(10), vec![(1, 10)]);
        assert_eq!(zip.send_b(20), vec![(2, 20)]);
        assert_eq!(zip.send_b(30), vec![]);
        assert_eq!(zip.send_a(3), vec![(3, 30)]);
        assert_eq!(zip.emitted(), &[(1, 10), (2, 20), (3, 30)]);
    }

    #[test]
    fn zip_finishes_with_shorter_side() {
        let mut zip = Zip15::new();
        zip.send_a(1);
        zip.send_a(2);
        zip.finish_a();
        // A still has queued values to pair.
        assert!(!zip.is_finished());
        zip.send_b(10);
        assert!(!zip.is_finished());
        zip.send_b(20);
        assert!(zip.is_finished());
        // Further sends pair nothing.
        assert_eq!(zip.send_b(30), vec![]);
        let mut failed = Zip15::new();
        failed.send_a(1);
        failed.fail("boom");
        assert!(failed.is_finished());
        assert_eq!(failed.failure(), Some("boom"));
        assert_eq!(failed.send_b(1), vec![]);
    }

    #[test]
    fn combine_latest_emits_on_every_input_after_both() {
        let mut latest = CombineLatest15::new();
        assert_eq!(latest.send_a(1), vec![]);
        assert_eq!(latest.send_b(10), vec![(1, 10)]);
        assert_eq!(latest.send_a(2), vec![(2, 10)]);
        assert_eq!(latest.send_b(20), vec![(2, 20)]);
        latest.finish_a();
        assert!(!latest.is_finished());
        // B can still emit against A's last value.
        assert_eq!(latest.send_b(30), vec![(2, 30)]);
        latest.finish_b();
        assert!(latest.is_finished());
        assert_eq!(latest.emitted(), &[(1, 10), (2, 10), (2, 20), (2, 30)]);
    }

    #[test]
    fn combine_latest_failure_is_immediate() {
        let mut latest = CombineLatest15::new();
        latest.send_a(1);
        latest.fail("down");
        assert!(latest.is_finished());
        assert_eq!(latest.send_b(2), vec![]);
        assert_eq!(latest.failure(), Some("down"));
    }
}
