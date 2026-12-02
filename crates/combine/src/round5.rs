//! Combine round 5 (Milestone 80): a replay subject
//! with per-subscriber demand ledgers (values buffer
//! per subscriber when demand runs out and flush in
//! order on top-up), the zip and combine-latest
//! pairing operators over the round 4 event channel,
//! debounce and throttle on a caller-driven clock, and
//! the error-channel operators try-map, catch-to-sequence,
//! and map-error. Round 4 built the failure channel and
//! a single-consumer demand gate; this round is the
//! multi-subscriber and pairing layer over it.

use std::collections::VecDeque;

use crate::round4::{Demand4, Event4};

// ---------------------------------------------------------------------
// Replay subject with per-subscriber demand
// ---------------------------------------------------------------------

/// One subscriber's accounting in a `Subject5`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ledger5 {
    pub delivered: u64,
    pub buffered: usize,
    pub peak_buffered: usize,
    pub demand: Demand4,
    pub completed: bool,
}

struct Subscriber5<T> {
    demand: Demand4,
    buffer: VecDeque<T>,
    delivered: Vec<T>,
    peak_buffered: usize,
    completed: bool,
}

/// A subject that replays its last `replay` values to
/// each new subscriber and honors per-subscriber
/// demand: a value goes to a subscriber only while it
/// has demand; otherwise it waits in that subscriber's
/// buffer and flushes in order when demand is topped
/// up. Completion is delivered regardless of demand,
/// and a subscriber arriving after completion receives
/// the replay buffer (subject to its demand) followed
/// by the completion. Sends after completion are
/// dropped and counted.
pub struct Subject5<T: Clone> {
    replay: usize,
    history: VecDeque<T>,
    subscribers: Vec<Subscriber5<T>>,
    completed: bool,
    dropped_after_completion: u64,
}

impl<T: Clone> Subject5<T> {
    pub fn new(replay: usize) -> Self {
        Self {
            replay,
            history: VecDeque::new(),
            subscribers: Vec::new(),
            completed: false,
            dropped_after_completion: 0,
        }
    }

    /// Subscribe with an initial demand. Returns the
    /// subscriber id. The replay buffer is offered at
    /// once: what demand covers is delivered, the rest
    /// waits in the subscriber's buffer.
    pub fn subscribe(&mut self, demand: Demand4) -> usize {
        let mut sub = Subscriber5 {
            demand,
            buffer: VecDeque::new(),
            delivered: Vec::new(),
            peak_buffered: 0,
            completed: false,
        };
        for value in &self.history {
            Self::offer(&mut sub, value.clone());
        }
        if self.completed {
            sub.completed = true;
        }
        self.subscribers.push(sub);
        self.subscribers.len() - 1
    }

    fn offer(sub: &mut Subscriber5<T>, value: T) {
        if sub.demand.allows(1) {
            sub.demand = sub.demand.subtract(1);
            sub.delivered.push(value);
        } else {
            sub.buffer.push_back(value);
            sub.peak_buffered = sub.peak_buffered.max(sub.buffer.len());
        }
    }

    /// Send a value to every subscriber.
    pub fn send(&mut self, value: T) {
        if self.completed {
            self.dropped_after_completion += 1;
            return;
        }
        if self.replay > 0 {
            self.history.push_back(value.clone());
            while self.history.len() > self.replay {
                self.history.pop_front();
            }
        }
        for sub in &mut self.subscribers {
            Self::offer(sub, value.clone());
        }
    }

    /// Add demand for one subscriber and flush its
    /// buffer in order. Returns how many values the
    /// top-up delivered.
    pub fn request(&mut self, id: usize, demand: Demand4) -> usize {
        let Some(sub) = self.subscribers.get_mut(id) else {
            return 0;
        };
        sub.demand = sub.demand.add(demand);
        let mut flushed = 0;
        while sub.demand.allows(1) {
            let Some(value) = sub.buffer.pop_front() else {
                break;
            };
            sub.demand = sub.demand.subtract(1);
            sub.delivered.push(value);
            flushed += 1;
        }
        flushed
    }

    /// Complete the subject. Buffered values stay
    /// buffered (demand still governs them); the
    /// completion itself is not demand-gated.
    pub fn send_completion(&mut self) {
        self.completed = true;
        for sub in &mut self.subscribers {
            sub.completed = true;
        }
    }

    pub fn is_completed(&self) -> bool {
        self.completed
    }

    pub fn dropped_after_completion(&self) -> u64 {
        self.dropped_after_completion
    }

    pub fn subscriber_count(&self) -> usize {
        self.subscribers.len()
    }

    /// Values delivered to a subscriber so far.
    pub fn delivered(&self, id: usize) -> &[T] {
        self.subscribers
            .get(id)
            .map(|s| s.delivered.as_slice())
            .unwrap_or(&[])
    }

    pub fn ledger(&self, id: usize) -> Option<Ledger5> {
        self.subscribers.get(id).map(|s| Ledger5 {
            delivered: s.delivered.len() as u64,
            buffered: s.buffer.len(),
            peak_buffered: s.peak_buffered,
            demand: s.demand,
            completed: s.completed,
        })
    }
}

// ---------------------------------------------------------------------
// Pairing operators over the round 4 event channel
// ---------------------------------------------------------------------

/// `Publishers.Zip` as a state machine: the nth value
/// of the left stream pairs with the nth value of the
/// right stream. The output finishes when either side
/// finishes and every value that can pair has paired;
/// unpaired values on the other side are dropped. A
/// failure from either side fails the output at once.
pub struct Zip5<A, B, E> {
    left: VecDeque<A>,
    right: VecDeque<B>,
    left_done: bool,
    right_done: bool,
    finished: bool,
    failed: bool,
    _error: std::marker::PhantomData<E>,
}

impl<A, B, E> Default for Zip5<A, B, E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<A, B, E> Zip5<A, B, E> {
    pub fn new() -> Self {
        Self {
            left: VecDeque::new(),
            right: VecDeque::new(),
            left_done: false,
            right_done: false,
            finished: false,
            failed: false,
            _error: std::marker::PhantomData,
        }
    }

    fn drain(&mut self) -> Vec<Event4<(A, B), E>> {
        let mut out = Vec::new();
        while !self.left.is_empty() && !self.right.is_empty() {
            let a = self.left.pop_front().expect("checked");
            let b = self.right.pop_front().expect("checked");
            out.push(Event4::Value((a, b)));
        }
        let drained = (self.left_done && self.left.is_empty())
            || (self.right_done && self.right.is_empty());
        if drained && !self.failed && !self.finished {
            self.finished = true;
            self.left.clear();
            self.right.clear();
            out.push(Event4::Finished);
        }
        out
    }

    pub fn push_left(&mut self, event: Event4<A, E>) -> Vec<Event4<(A, B), E>> {
        if self.failed || self.finished {
            return Vec::new();
        }
        match event {
            Event4::Value(a) => {
                if !self.left_done {
                    self.left.push_back(a);
                }
                self.drain()
            }
            Event4::Finished => {
                self.left_done = true;
                self.drain()
            }
            Event4::Failure(e) => {
                self.failed = true;
                vec![Event4::Failure(e)]
            }
        }
    }

    pub fn push_right(&mut self, event: Event4<B, E>) -> Vec<Event4<(A, B), E>> {
        if self.failed || self.finished {
            return Vec::new();
        }
        match event {
            Event4::Value(b) => {
                if !self.right_done {
                    self.right.push_back(b);
                }
                self.drain()
            }
            Event4::Finished => {
                self.right_done = true;
                self.drain()
            }
            Event4::Failure(e) => {
                self.failed = true;
                vec![Event4::Failure(e)]
            }
        }
    }

    pub fn is_failed(&self) -> bool {
        self.failed
    }
}

/// `Publishers.CombineLatest` as a state machine: once
/// both sides have produced a value, every new value
/// emits the pair of the two latest. The output
/// finishes when both sides finish; a failure from
/// either side fails it at once.
pub struct CombineLatest5<A: Clone, B: Clone, E> {
    latest_left: Option<A>,
    latest_right: Option<B>,
    left_done: bool,
    right_done: bool,
    finished: bool,
    failed: bool,
    _error: std::marker::PhantomData<E>,
}

impl<A: Clone, B: Clone, E> Default for CombineLatest5<A, B, E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<A: Clone, B: Clone, E> CombineLatest5<A, B, E> {
    pub fn new() -> Self {
        Self {
            latest_left: None,
            latest_right: None,
            left_done: false,
            right_done: false,
            finished: false,
            failed: false,
            _error: std::marker::PhantomData,
        }
    }

    fn emit(&self) -> Vec<Event4<(A, B), E>> {
        match (&self.latest_left, &self.latest_right) {
            (Some(a), Some(b)) => vec![Event4::Value((a.clone(), b.clone()))],
            _ => Vec::new(),
        }
    }

    fn maybe_finish(&mut self) -> Vec<Event4<(A, B), E>> {
        if self.left_done && self.right_done && !self.failed && !self.finished {
            self.finished = true;
            vec![Event4::Finished]
        } else {
            Vec::new()
        }
    }

    pub fn push_left(&mut self, event: Event4<A, E>) -> Vec<Event4<(A, B), E>> {
        if self.failed || self.finished {
            return Vec::new();
        }
        match event {
            Event4::Value(a) => {
                if self.left_done {
                    return Vec::new();
                }
                self.latest_left = Some(a);
                self.emit()
            }
            Event4::Finished => {
                self.left_done = true;
                self.maybe_finish()
            }
            Event4::Failure(e) => {
                self.failed = true;
                vec![Event4::Failure(e)]
            }
        }
    }

    pub fn push_right(&mut self, event: Event4<B, E>) -> Vec<Event4<(A, B), E>> {
        if self.failed || self.finished {
            return Vec::new();
        }
        match event {
            Event4::Value(b) => {
                if self.right_done {
                    return Vec::new();
                }
                self.latest_right = Some(b);
                self.emit()
            }
            Event4::Finished => {
                self.right_done = true;
                self.maybe_finish()
            }
            Event4::Failure(e) => {
                self.failed = true;
                vec![Event4::Failure(e)]
            }
        }
    }
}

// ---------------------------------------------------------------------
// Debounce and throttle on a caller-driven clock
// ---------------------------------------------------------------------

/// `debounce(for:scheduler:)`: a value is emitted only
/// after the stream has been quiet for the interval.
/// A newer value replaces the pending one and restarts
/// the quiet period. Completion flushes the pending
/// value at once.
pub struct Debounce5<T> {
    interval_ms: u64,
    pending: Option<(T, u64)>,
    completed: bool,
}

impl<T> Debounce5<T> {
    pub fn new(interval_ms: u64) -> Self {
        Self {
            interval_ms,
            pending: None,
            completed: false,
        }
    }

    pub fn push(&mut self, value: T, now_ms: u64) {
        if !self.completed {
            self.pending = Some((value, now_ms));
        }
    }

    /// Emit the pending value when the quiet period has
    /// elapsed by `now_ms`.
    pub fn poll(&mut self, now_ms: u64) -> Option<T> {
        let due = self
            .pending
            .as_ref()
            .map(|(_, at)| now_ms >= at.saturating_add(self.interval_ms))
            .unwrap_or(false);
        if due {
            self.pending.take().map(|(v, _)| v)
        } else {
            None
        }
    }

    /// Complete the stream: the pending value flushes
    /// immediately, quiet period or not.
    pub fn complete(&mut self) -> Option<T> {
        self.completed = true;
        self.pending.take().map(|(v, _)| v)
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }
}

/// `throttle(for:scheduler:latest:)`: the first value
/// of a window emits at once; later values inside the
/// window are suppressed. With `latest`, the last
/// suppressed value emits when the window closes (via
/// `poll`); without it, suppressed values are dropped.
/// The window restarts from each emission.
pub struct Throttle5<T> {
    interval_ms: u64,
    latest: bool,
    window_end: Option<u64>,
    suppressed: Option<T>,
    suppressed_count: u64,
}

impl<T> Throttle5<T> {
    pub fn new(interval_ms: u64, latest: bool) -> Self {
        Self {
            interval_ms,
            latest,
            window_end: None,
            suppressed: None,
            suppressed_count: 0,
        }
    }

    /// Offer a value; returns it when it emits.
    pub fn push(&mut self, value: T, now_ms: u64) -> Option<T> {
        match self.window_end {
            Some(end) if now_ms < end => {
                self.suppressed_count += 1;
                if self.latest {
                    self.suppressed = Some(value);
                }
                None
            }
            _ => {
                self.window_end = Some(now_ms.saturating_add(self.interval_ms));
                self.suppressed = None;
                Some(value)
            }
        }
    }

    /// At or after the window end, emit the suppressed
    /// latest value (when `latest` is on) and open a
    /// new window from the emission time.
    pub fn poll(&mut self, now_ms: u64) -> Option<T> {
        let end = self.window_end?;
        if now_ms < end {
            return None;
        }
        self.window_end = None;
        let value = self.suppressed.take()?;
        self.window_end = Some(now_ms.saturating_add(self.interval_ms));
        Some(value)
    }

    pub fn suppressed_count(&self) -> u64 {
        self.suppressed_count
    }
}

// ---------------------------------------------------------------------
// Error-channel operators
// ---------------------------------------------------------------------

/// `tryMap`: the transform may fail; the first failure
/// becomes the stream's failure and later values are
/// dropped. An upstream failure passes through.
pub struct TryMap5<T, U, E, F: FnMut(T) -> Result<U, E>> {
    transform: F,
    terminated: bool,
    _types: std::marker::PhantomData<(T, U, E)>,
}

impl<T, U, E, F: FnMut(T) -> Result<U, E>> TryMap5<T, U, E, F> {
    pub fn new(transform: F) -> Self {
        Self {
            transform,
            terminated: false,
            _types: std::marker::PhantomData,
        }
    }

    pub fn push(&mut self, event: Event4<T, E>) -> Vec<Event4<U, E>> {
        if self.terminated {
            return Vec::new();
        }
        match event {
            Event4::Value(value) => match (self.transform)(value) {
                Ok(mapped) => vec![Event4::Value(mapped)],
                Err(e) => {
                    self.terminated = true;
                    vec![Event4::Failure(e)]
                }
            },
            Event4::Finished => {
                self.terminated = true;
                vec![Event4::Finished]
            }
            Event4::Failure(e) => {
                self.terminated = true;
                vec![Event4::Failure(e)]
            }
        }
    }
}

/// `catch` to a fixed recovery sequence: on failure,
/// the stream switches to the recovery values and then
/// finishes; the failure itself is swallowed and
/// counted. Values before the failure pass through.
pub struct Catch5<T: Clone, E> {
    recovery: Vec<T>,
    switched: bool,
    swallowed: u64,
    _error: std::marker::PhantomData<E>,
}

impl<T: Clone, E> Catch5<T, E> {
    pub fn new(recovery: Vec<T>) -> Self {
        Self {
            recovery,
            switched: false,
            swallowed: 0,
            _error: std::marker::PhantomData,
        }
    }

    pub fn push(&mut self, event: Event4<T, E>) -> Vec<Event4<T, E>> {
        if self.switched {
            return Vec::new();
        }
        match event {
            Event4::Value(value) => vec![Event4::Value(value)],
            Event4::Finished => vec![Event4::Finished],
            Event4::Failure(_) => {
                self.switched = true;
                self.swallowed += 1;
                let mut out: Vec<Event4<T, E>> =
                    self.recovery.iter().cloned().map(Event4::Value).collect();
                out.push(Event4::Finished);
                out
            }
        }
    }

    pub fn swallowed_failures(&self) -> u64 {
        self.swallowed
    }
}

/// `mapError`: values and finishes pass through; a
/// failure is transformed into the new error type.
pub struct MapError5<T, E, F: FnMut(E) -> G, G> {
    transform: F,
    _types: std::marker::PhantomData<(T, E, G)>,
}

impl<T, E, F: FnMut(E) -> G, G> MapError5<T, E, F, G> {
    pub fn new(transform: F) -> Self {
        Self {
            transform,
            _types: std::marker::PhantomData,
        }
    }

    pub fn push(&mut self, event: Event4<T, E>) -> Vec<Event4<T, G>> {
        match event {
            Event4::Value(value) => vec![Event4::Value(value)],
            Event4::Finished => vec![Event4::Finished],
            Event4::Failure(e) => vec![Event4::Failure((self.transform)(e))],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subject_replay_and_per_subscriber_demand() {
        let mut subject = Subject5::<i32>::new(2);
        subject.send(1);
        subject.send(2);
        subject.send(3);
        // Replay holds the last two: 2, 3.
        let a = subject.subscribe(Demand4::max(1));
        assert_eq!(subject.delivered(a), &[2]);
        let ledger = subject.ledger(a).unwrap();
        assert_eq!(ledger.buffered, 1);
        assert_eq!(ledger.peak_buffered, 1);
        // A live send buffers behind the replayed value.
        subject.send(4);
        assert_eq!(subject.ledger(a).unwrap().buffered, 2);
        // Top-up flushes in order.
        assert_eq!(subject.request(a, Demand4::max(2)), 2);
        assert_eq!(subject.delivered(a), &[2, 3, 4]);
        // A second subscriber with unlimited demand gets
        // the replay at once; the first is unaffected.
        let b = subject.subscribe(Demand4::unlimited());
        assert_eq!(subject.delivered(b), &[3, 4]);
        subject.send(5);
        assert_eq!(subject.delivered(b), &[3, 4, 5]);
        assert_eq!(subject.delivered(a), &[2, 3, 4]);
        // Completion is not demand-gated; sends after it
        // drop and count.
        subject.send_completion();
        assert!(subject.ledger(a).unwrap().completed);
        subject.send(6);
        assert_eq!(subject.dropped_after_completion(), 1);
        // Buffered values still flush on demand after
        // completion.
        assert_eq!(subject.request(a, Demand4::max(1)), 1);
        assert_eq!(subject.delivered(a), &[2, 3, 4, 5]);
    }

    #[test]
    fn zip_pairs_nth_values_and_finishes_on_drain() {
        let mut zip = Zip5::<i32, &'static str, &'static str>::new();
        assert!(zip.push_left(Event4::Value(1)).is_empty());
        assert!(zip.push_left(Event4::Value(2)).is_empty());
        let out = zip.push_right(Event4::Value("a"));
        assert_eq!(out, vec![Event4::Value((1, "a"))]);
        // Left finishes with one unpaired value (2): the
        // output waits for a partner.
        assert!(zip.push_left(Event4::Finished).is_empty());
        let out = zip.push_right(Event4::Value("b"));
        assert_eq!(
            out,
            vec![Event4::Value((2, "b")), Event4::Finished]
        );
        // Further pushes after the finish pair nothing.
        assert!(zip.push_right(Event4::Value("c")).is_empty());
    }

    #[test]
    fn zip_failure_is_immediate() {
        let mut zip = Zip5::<i32, i32, &'static str>::new();
        zip.push_left(Event4::Value(1));
        let out = zip.push_right(Event4::Failure("boom"));
        assert_eq!(out, vec![Event4::Failure("boom")]);
        assert!(zip.is_failed());
        assert!(zip.push_left(Event4::Value(2)).is_empty());
    }

    #[test]
    fn combine_latest_emits_pairs_of_latest() {
        let mut cl = CombineLatest5::<i32, &'static str, &'static str>::new();
        assert!(cl.push_left(Event4::Value(1)).is_empty());
        assert_eq!(
            cl.push_right(Event4::Value("a")),
            vec![Event4::Value((1, "a"))]
        );
        assert_eq!(
            cl.push_left(Event4::Value(2)),
            vec![Event4::Value((2, "a"))]
        );
        // One side finishing does not finish the output.
        assert!(cl.push_left(Event4::Finished).is_empty());
        assert_eq!(
            cl.push_right(Event4::Value("b")),
            vec![Event4::Value((2, "b"))]
        );
        assert_eq!(cl.push_right(Event4::Finished), vec![Event4::Finished]);
    }

    #[test]
    fn debounce_waits_for_quiet_and_flushes_on_complete() {
        let mut debounce = Debounce5::new(100);
        debounce.push("a", 0);
        debounce.push("b", 50);
        assert_eq!(debounce.poll(149), None);
        assert_eq!(debounce.poll(150), Some("b"));
        assert_eq!(debounce.poll(200), None);
        debounce.push("c", 300);
        assert!(debounce.has_pending());
        assert_eq!(debounce.complete(), Some("c"));
        debounce.push("d", 400);
        assert!(!debounce.has_pending());
    }

    #[test]
    fn throttle_leading_edge_with_and_without_latest() {
        let mut throttle = Throttle5::new(100, true);
        assert_eq!(throttle.push("a", 0), Some("a"));
        assert_eq!(throttle.push("b", 50), None);
        assert_eq!(throttle.push("c", 80), None);
        assert_eq!(throttle.suppressed_count(), 2);
        assert_eq!(throttle.poll(99), None);
        // The latest suppressed value emits at window end
        // and opens a new window.
        assert_eq!(throttle.poll(100), Some("c"));
        assert_eq!(throttle.push("d", 150), None);
        assert_eq!(throttle.poll(200), Some("d"));

        let mut dropping = Throttle5::new(100, false);
        assert_eq!(dropping.push("a", 0), Some("a"));
        assert_eq!(dropping.push("b", 50), None);
        assert_eq!(dropping.poll(100), None);
        assert_eq!(dropping.push("c", 100), Some("c"));
    }

    #[test]
    fn try_map_catch_and_map_error() {
        let mut try_map = TryMap5::new(|n: i32| {
            if n < 0 {
                Err("negative")
            } else {
                Ok(n * 2)
            }
        });
        assert_eq!(
            try_map.push(Event4::Value(3)),
            vec![Event4::Value(6)]
        );
        assert_eq!(
            try_map.push(Event4::Value(-1)),
            vec![Event4::Failure("negative")]
        );
        assert!(try_map.push(Event4::Value(4)).is_empty());

        let mut catch = Catch5::<i32, &'static str>::new(vec![90, 91]);
        assert_eq!(catch.push(Event4::Value(1)), vec![Event4::Value(1)]);
        assert_eq!(
            catch.push(Event4::Failure("x")),
            vec![Event4::Value(90), Event4::Value(91), Event4::Finished]
        );
        assert_eq!(catch.swallowed_failures(), 1);
        assert!(catch.push(Event4::Value(2)).is_empty());

        let mut map_error = MapError5::new(|e: &'static str| format!("wrapped: {e}"));
        assert_eq!(
            map_error.push(Event4::<i32, _>::Failure("x")),
            vec![Event4::Failure("wrapped: x".to_string())]
        );
        assert_eq!(
            map_error.push(Event4::<i32, _>::Value(5)),
            vec![Event4::Value(5)]
        );
    }
}
