//! Combine round 12 (Milestone 108): `Zip12`, the
//! zip operator with uneven completion (a finished
//! side's buffered values keep pairing until they
//! run out, then the zip finishes and drops the
//! other side's leftovers); `Timeout12`, the
//! timeout operator with scheduler slop (events
//! landing inside the slop window after the
//! deadline still count); `ScanReset12`, scan with
//! a reset signal and predicate resets; and
//! `Merge12`, merge with a cap on concurrent
//! upstream subscriptions and failure cancelling
//! every other publisher.

use std::collections::VecDeque;

// ---------------------------------------------------------------------
// Zip
// ---------------------------------------------------------------------

/// What a zip emission step produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZipEvent12<A, B> {
    Pair(A, B),
    Finished,
    Failed(String),
}

/// The zip operator as a demand-driven state
/// machine. Pairs form when both sides hold a
/// value and downstream demand remains. When one
/// side finishes, its buffered values keep
/// pairing with the other side's future values;
/// once they are exhausted the zip finishes.
#[derive(Debug)]
pub struct Zip12<A, B> {
    left: VecDeque<A>,
    right: VecDeque<B>,
    left_done: bool,
    right_done: bool,
    demand: u64,
    terminated: bool,
    dropped: u64,
}

impl<A, B> Zip12<A, B> {
    pub fn new12() -> Self {
        Zip12 {
            left: VecDeque::new(),
            right: VecDeque::new(),
            left_done: false,
            right_done: false,
            demand: 0,
            terminated: false,
            dropped: 0,
        }
    }

    pub fn add_demand12(&mut self, demand: u64) {
        self.demand = self.demand.saturating_add(demand);
    }

    pub fn is_terminated12(&self) -> bool {
        self.terminated
    }

    /// Values discarded because their side
    /// outlived the pairing.
    pub fn dropped12(&self) -> u64 {
        self.dropped
    }

    pub fn buffered12(&self) -> (usize, usize) {
        (self.left.len(), self.right.len())
    }

    fn finish_if_starved12(&mut self, events: &mut Vec<ZipEvent12<A, B>>) {
        if self.terminated {
            return;
        }
        let starved = (self.left_done && self.left.is_empty())
            || (self.right_done && self.right.is_empty());
        if starved {
            self.dropped += (self.left.len() + self.right.len()) as u64;
            self.left.clear();
            self.right.clear();
            self.terminated = true;
            events.push(ZipEvent12::Finished);
        }
    }

    fn drain12(&mut self, events: &mut Vec<ZipEvent12<A, B>>) {
        while self.demand > 0 && !self.left.is_empty() && !self.right.is_empty() {
            let a = self.left.pop_front().unwrap();
            let b = self.right.pop_front().unwrap();
            self.demand -= 1;
            events.push(ZipEvent12::Pair(a, b));
        }
        self.finish_if_starved12(events);
    }

    pub fn send_left12(&mut self, value: A) -> Vec<ZipEvent12<A, B>> {
        let mut events = Vec::new();
        if self.terminated {
            self.dropped += 1;
            return events;
        }
        self.left.push_back(value);
        self.drain12(&mut events);
        events
    }

    pub fn send_right12(&mut self, value: B) -> Vec<ZipEvent12<A, B>> {
        let mut events = Vec::new();
        if self.terminated {
            self.dropped += 1;
            return events;
        }
        self.right.push_back(value);
        self.drain12(&mut events);
        events
    }

    pub fn finish_left12(&mut self) -> Vec<ZipEvent12<A, B>> {
        let mut events = Vec::new();
        if !self.terminated {
            self.left_done = true;
            self.finish_if_starved12(&mut events);
        }
        events
    }

    pub fn finish_right12(&mut self) -> Vec<ZipEvent12<A, B>> {
        let mut events = Vec::new();
        if !self.terminated {
            self.right_done = true;
            self.finish_if_starved12(&mut events);
        }
        events
    }

    /// A failure on either side fails the zip at
    /// once; buffers are dropped.
    pub fn fail12(&mut self, error: &str) -> Vec<ZipEvent12<A, B>> {
        let mut events = Vec::new();
        if !self.terminated {
            self.dropped += (self.left.len() + self.right.len()) as u64;
            self.left.clear();
            self.right.clear();
            self.terminated = true;
            events.push(ZipEvent12::Failed(error.to_string()));
        }
        events
    }

    /// Demand arriving late releases pairs that
    /// formed while demand was exhausted.
    pub fn request12(&mut self, demand: u64) -> Vec<ZipEvent12<A, B>> {
        self.add_demand12(demand);
        let mut events = Vec::new();
        if !self.terminated {
            self.drain12(&mut events);
        }
        events
    }
}

impl<A, B> Default for Zip12<A, B> {
    fn default() -> Self {
        Self::new12()
    }
}

// ---------------------------------------------------------------------
// Timeout with slop
// ---------------------------------------------------------------------

/// What a timeout does when it fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeoutAction12 {
    Fail,
    Finish,
}

/// What a timeout step produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimeoutEvent12<T> {
    Value(T),
    Finished,
    TimedOut,
    Failed(String),
}

/// The timeout operator over a caller clock. The
/// deadline is the last event time plus the
/// interval; the scheduler may run late by up to
/// `slop`, so the timeout fires only once the
/// clock passes deadline + slop, and an event
/// landing inside the slop window still counts
/// and resets the timer.
#[derive(Debug)]
pub struct Timeout12<T> {
    interval: u64,
    slop: u64,
    action: TimeoutAction12,
    deadline: Option<u64>,
    terminated: bool,
    _marker: std::marker::PhantomData<T>,
}

impl<T> Timeout12<T> {
    pub fn new12(interval: u64, slop: u64, action: TimeoutAction12) -> Self {
        Timeout12 {
            interval,
            slop,
            action,
            deadline: None,
            terminated: false,
            _marker: std::marker::PhantomData,
        }
    }

    /// Starts (or restarts) the timer at `now`.
    pub fn start12(&mut self, now: u64) {
        if !self.terminated {
            self.deadline = Some(now.saturating_add(self.interval));
        }
    }

    /// The time at which the timeout fires: the
    /// deadline plus slop.
    pub fn fire_time12(&self) -> Option<u64> {
        self.deadline.map(|d| d.saturating_add(self.slop))
    }

    pub fn is_terminated12(&self) -> bool {
        self.terminated
    }

    fn fire12(&mut self) -> TimeoutEvent12<T> {
        self.terminated = true;
        self.deadline = None;
        match self.action {
            TimeoutAction12::Fail => TimeoutEvent12::TimedOut,
            TimeoutAction12::Finish => TimeoutEvent12::Finished,
        }
    }

    fn overdue12(&self, now: u64) -> bool {
        match self.fire_time12() {
            Some(fire) => now > fire,
            None => false,
        }
    }

    /// An upstream value at `now`. Inside the slop
    /// window it still counts; past it, the
    /// timeout fires instead and the value is
    /// lost.
    pub fn value12(&mut self, value: T, now: u64) -> Vec<TimeoutEvent12<T>> {
        if self.terminated {
            return Vec::new();
        }
        if self.overdue12(now) {
            return vec![self.fire12()];
        }
        self.deadline = Some(now.saturating_add(self.interval));
        vec![TimeoutEvent12::Value(value)]
    }

    /// Advances the clock; fires the timeout when
    /// `now` passes deadline + slop.
    pub fn advance12(&mut self, now: u64) -> Vec<TimeoutEvent12<T>> {
        if self.terminated {
            return Vec::new();
        }
        if self.overdue12(now) {
            return vec![self.fire12()];
        }
        Vec::new()
    }

    pub fn finish12(&mut self) -> Vec<TimeoutEvent12<T>> {
        if self.terminated {
            return Vec::new();
        }
        self.terminated = true;
        self.deadline = None;
        vec![TimeoutEvent12::Finished]
    }

    pub fn fail12(&mut self, error: &str) -> Vec<TimeoutEvent12<T>> {
        if self.terminated {
            return Vec::new();
        }
        self.terminated = true;
        self.deadline = None;
        vec![TimeoutEvent12::Failed(error.to_string())]
    }
}

// ---------------------------------------------------------------------
// Scan with reset
// ---------------------------------------------------------------------

/// What a scan step produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanEvent12<S> {
    Value(S),
    /// The accumulator reset to the seed.
    Reset(S),
    Finished,
    Failed(String),
}

/// Scan with a reset signal. Values accumulate
/// through the combiner and emit; a reset
/// restores the seed (emitting it when
/// configured), and a value matching the reset
/// predicate resets instead of accumulating.
/// Downstream demand gates emission; unmet
/// emissions queue in order.
#[derive(Debug)]
pub struct ScanReset12<S, T> {
    seed: S,
    state: S,
    emit_on_reset: bool,
    demand: u64,
    pending: VecDeque<ScanEvent12<S>>,
    terminated: bool,
    resets: u64,
    _marker: std::marker::PhantomData<T>,
}

impl<S: Clone, T> ScanReset12<S, T> {
    pub fn new12(seed: S, emit_on_reset: bool) -> Self {
        ScanReset12 {
            state: seed.clone(),
            seed,
            emit_on_reset,
            demand: 0,
            pending: VecDeque::new(),
            terminated: false,
            resets: 0,
            _marker: std::marker::PhantomData,
        }
    }

    pub fn state12(&self) -> &S {
        &self.state
    }

    pub fn resets12(&self) -> u64 {
        self.resets
    }

    pub fn is_terminated12(&self) -> bool {
        self.terminated
    }

    fn emit12(&mut self, event: ScanEvent12<S>, out: &mut Vec<ScanEvent12<S>>) {
        if self.demand > 0 {
            self.demand -= 1;
            out.push(event);
        } else {
            self.pending.push_back(event);
        }
    }

    pub fn request12(&mut self, demand: u64) -> Vec<ScanEvent12<S>> {
        self.demand = self.demand.saturating_add(demand);
        let mut out = Vec::new();
        while self.demand > 0 {
            match self.pending.pop_front() {
                Some(event) => {
                    self.demand -= 1;
                    out.push(event);
                }
                None => break,
            }
        }
        out
    }

    pub fn value12<F: Fn(&S, &T) -> S>(
        &mut self,
        value: T,
        combine: F,
    ) -> Vec<ScanEvent12<S>> {
        let mut out = Vec::new();
        if self.terminated {
            return out;
        }
        self.state = combine(&self.state, &value);
        let event = ScanEvent12::Value(self.state.clone());
        self.emit12(event, &mut out);
        out
    }

    /// A value matching the predicate resets the
    /// accumulator instead of accumulating; the
    /// value itself is consumed by the reset.
    pub fn value_or_reset12<F: Fn(&S, &T) -> S, P: Fn(&T) -> bool>(
        &mut self,
        value: T,
        combine: F,
        is_reset: P,
    ) -> Vec<ScanEvent12<S>> {
        if is_reset(&value) {
            return self.reset12();
        }
        self.value12(value, combine)
    }

    pub fn reset12(&mut self) -> Vec<ScanEvent12<S>> {
        let mut out = Vec::new();
        if self.terminated {
            return out;
        }
        self.state = self.seed.clone();
        self.resets += 1;
        if self.emit_on_reset {
            let event = ScanEvent12::Reset(self.state.clone());
            self.emit12(event, &mut out);
        }
        out
    }

    pub fn finish12(&mut self) -> Vec<ScanEvent12<S>> {
        if self.terminated {
            return Vec::new();
        }
        self.terminated = true;
        // Queued values flush ahead of the finish.
        let mut out: Vec<ScanEvent12<S>> = self.pending.drain(..).collect();
        out.push(ScanEvent12::Finished);
        out
    }

    pub fn fail12(&mut self, error: &str) -> Vec<ScanEvent12<S>> {
        if self.terminated {
            return Vec::new();
        }
        self.terminated = true;
        self.pending.clear();
        vec![ScanEvent12::Failed(error.to_string())]
    }
}

// ---------------------------------------------------------------------
// Merge
// ---------------------------------------------------------------------

/// What a merge step produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeEvent12<T> {
    Value(T),
    /// A queued publisher was subscribed because
    /// a slot freed.
    Subscribed(u32),
    Finished,
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PublisherState12 {
    Queued,
    Active,
    Done,
}

/// Merge with a cap on concurrent subscriptions.
/// Publishers past the cap queue; a finishing
/// publisher frees its slot for the next queued
/// one. The merge finishes when every publisher
/// has finished; a failure anywhere fails the
/// merge at once and cancels the rest (counted).
/// Downstream demand gates emission; values
/// arriving without demand buffer in one FIFO
/// and flush ahead of the finish.
#[derive(Debug)]
pub struct Merge12<T> {
    max_concurrent: usize,
    publishers: Vec<(u32, PublisherState12)>,
    demand: u64,
    buffer: VecDeque<T>,
    terminated: bool,
    cancelled: u64,
}

impl<T> Merge12<T> {
    pub fn new12(max_concurrent: usize) -> Self {
        Merge12 {
            max_concurrent: max_concurrent.max(1),
            publishers: Vec::new(),
            demand: 0,
            buffer: VecDeque::new(),
            terminated: false,
            cancelled: 0,
        }
    }

    pub fn is_terminated12(&self) -> bool {
        self.terminated
    }

    pub fn cancelled12(&self) -> u64 {
        self.cancelled
    }

    pub fn active12(&self) -> usize {
        self.publishers
            .iter()
            .filter(|(_, s)| *s == PublisherState12::Active)
            .count()
    }

    pub fn queued12(&self) -> usize {
        self.publishers
            .iter()
            .filter(|(_, s)| *s == PublisherState12::Queued)
            .count()
    }

    fn state_of12(&self, id: u32) -> Option<PublisherState12> {
        self.publishers
            .iter()
            .find(|(p, _)| *p == id)
            .map(|(_, s)| *s)
    }

    /// Adds a publisher: subscribed at once under
    /// the cap, queued past it.
    pub fn add_publisher12(&mut self, id: u32) -> Vec<MergeEvent12<T>> {
        let mut events = Vec::new();
        if self.terminated || self.state_of12(id).is_some() {
            return events;
        }
        if self.active12() < self.max_concurrent {
            self.publishers.push((id, PublisherState12::Active));
            events.push(MergeEvent12::Subscribed(id));
        } else {
            self.publishers.push((id, PublisherState12::Queued));
        }
        events
    }

    fn drain_buffer12(&mut self, events: &mut Vec<MergeEvent12<T>>) {
        while self.demand > 0 {
            match self.buffer.pop_front() {
                Some(value) => {
                    self.demand -= 1;
                    events.push(MergeEvent12::Value(value));
                }
                None => break,
            }
        }
    }

    pub fn request12(&mut self, demand: u64) -> Vec<MergeEvent12<T>> {
        self.demand = self.demand.saturating_add(demand);
        let mut events = Vec::new();
        if !self.terminated {
            self.drain_buffer12(&mut events);
        }
        events
    }

    /// A value from an active publisher. Values
    /// from queued or finished publishers are
    /// dropped (they were never subscribed).
    pub fn value12(&mut self, from: u32, value: T) -> Vec<MergeEvent12<T>> {
        let mut events = Vec::new();
        if self.terminated || self.state_of12(from) != Some(PublisherState12::Active) {
            return events;
        }
        if self.demand > 0 {
            self.demand -= 1;
            events.push(MergeEvent12::Value(value));
        } else {
            self.buffer.push_back(value);
        }
        events
    }

    fn promote12(&mut self, events: &mut Vec<MergeEvent12<T>>) {
        while self.active12() < self.max_concurrent {
            match self
                .publishers
                .iter_mut()
                .find(|(_, s)| *s == PublisherState12::Queued)
            {
                Some((id, state)) => {
                    *state = PublisherState12::Active;
                    events.push(MergeEvent12::Subscribed(*id));
                }
                None => break,
            }
        }
    }

    fn finish_if_all_done12(&mut self, events: &mut Vec<MergeEvent12<T>>) {
        if self.terminated {
            return;
        }
        if self
            .publishers
            .iter()
            .all(|(_, s)| *s == PublisherState12::Done)
        {
            // Buffered values flush ahead of the
            // finish; nothing is lost at completion.
            while let Some(value) = self.buffer.pop_front() {
                events.push(MergeEvent12::Value(value));
            }
            self.terminated = true;
            events.push(MergeEvent12::Finished);
        }
    }

    /// A publisher finished: its slot passes to
    /// the next queued publisher; the merge
    /// finishes when all are done.
    pub fn finish_publisher12(&mut self, id: u32) -> Vec<MergeEvent12<T>> {
        let mut events = Vec::new();
        if self.terminated {
            return events;
        }
        if let Some((_, state)) = self.publishers.iter_mut().find(|(p, _)| *p == id) {
            if *state == PublisherState12::Done {
                return events;
            }
            *state = PublisherState12::Done;
        } else {
            return events;
        }
        self.promote12(&mut events);
        self.finish_if_all_done12(&mut events);
        events
    }

    /// A failure anywhere fails the merge and
    /// cancels every other live publisher.
    pub fn fail_publisher12(&mut self, id: u32, error: &str) -> Vec<MergeEvent12<T>> {
        let mut events = Vec::new();
        if self.terminated || self.state_of12(id) != Some(PublisherState12::Active) {
            return events;
        }
        self.cancelled += self
            .publishers
            .iter()
            .filter(|(p, s)| *p != id && *s != PublisherState12::Done)
            .count() as u64;
        self.buffer.clear();
        self.terminated = true;
        events.push(MergeEvent12::Failed(error.to_string()));
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // -- Zip --

    #[test]
    fn zip_pairs_in_order() {
        let mut zip = Zip12::<i32, char>::new12();
        zip.add_demand12(10);
        assert!(zip.send_left12(1).is_empty());
        assert_eq!(zip.send_right12('a'), vec![ZipEvent12::Pair(1, 'a')]);
        zip.send_right12('b');
        assert_eq!(zip.send_left12(2), vec![ZipEvent12::Pair(2, 'b')]);
    }

    #[test]
    fn zip_uneven_completion_drops_leftovers() {
        let mut zip = Zip12::<i32, i32>::new12();
        zip.add_demand12(10);
        zip.send_left12(1);
        zip.send_left12(2);
        zip.send_left12(3);
        zip.send_right12(10);
        // Left finishes with 2,3 buffered; they
        // still pair with future right values.
        assert!(zip.finish_left12().is_empty());
        assert_eq!(zip.send_right12(20), vec![ZipEvent12::Pair(2, 20)]);
        // Pairing the last buffered left value
        // starves the finished side: the zip
        // finishes in the same step.
        assert_eq!(
            zip.send_right12(30),
            vec![ZipEvent12::Pair(3, 30), ZipEvent12::Finished]
        );
        assert!(zip.is_terminated12());
        // Late values are dropped and counted.
        assert!(zip.send_right12(40).is_empty());
        assert_eq!(zip.dropped12(), 1);
    }

    #[test]
    fn zip_empty_side_finishes_immediately() {
        let mut zip = Zip12::<i32, i32>::new12();
        zip.add_demand12(10);
        zip.send_left12(1);
        assert_eq!(zip.finish_right12(), vec![ZipEvent12::Finished]);
        assert_eq!(zip.dropped12(), 1);
    }

    #[test]
    fn zip_demand_gates_pairs() {
        let mut zip = Zip12::<i32, i32>::new12();
        zip.send_left12(1);
        zip.send_right12(2);
        assert_eq!(zip.buffered12(), (1, 1));
        assert_eq!(zip.request12(1), vec![ZipEvent12::Pair(1, 2)]);
    }

    #[test]
    fn zip_failure_is_immediate() {
        let mut zip = Zip12::<i32, i32>::new12();
        zip.add_demand12(10);
        zip.send_left12(1);
        assert_eq!(zip.fail12("boom"), vec![ZipEvent12::Failed("boom".to_string())]);
        assert!(zip.send_right12(2).is_empty());
        assert_eq!(zip.dropped12(), 2);
    }

    // -- Timeout --

    #[test]
    fn timeout_value_resets_deadline() {
        let mut timeout = Timeout12::<i32>::new12(100, 0, TimeoutAction12::Fail);
        timeout.start12(0);
        assert_eq!(timeout.value12(1, 90), vec![TimeoutEvent12::Value(1)]);
        assert_eq!(timeout.fire_time12(), Some(190));
        assert!(timeout.advance12(190).is_empty());
        assert_eq!(timeout.advance12(191), vec![TimeoutEvent12::TimedOut]);
        assert!(timeout.is_terminated12());
    }

    #[test]
    fn timeout_slop_window_accepts_late_events() {
        let mut timeout = Timeout12::<i32>::new12(100, 50, TimeoutAction12::Fail);
        timeout.start12(0);
        assert_eq!(timeout.fire_time12(), Some(150));
        // 120 is past the deadline but inside slop.
        assert_eq!(timeout.value12(1, 120), vec![TimeoutEvent12::Value(1)]);
        assert_eq!(timeout.fire_time12(), Some(270));
        // Past deadline + slop the value is lost.
        assert_eq!(timeout.value12(2, 271), vec![TimeoutEvent12::TimedOut]);
    }

    #[test]
    fn timeout_finish_mode_and_upstream_finish() {
        let mut timeout = Timeout12::<i32>::new12(100, 10, TimeoutAction12::Finish);
        timeout.start12(0);
        assert_eq!(timeout.advance12(200), vec![TimeoutEvent12::Finished]);
        let mut timeout = Timeout12::<i32>::new12(100, 10, TimeoutAction12::Fail);
        timeout.start12(0);
        assert_eq!(timeout.finish12(), vec![TimeoutEvent12::Finished]);
        assert!(timeout.advance12(10_000).is_empty());
        assert_eq!(timeout.fire_time12(), None);
    }

    #[test]
    fn timeout_failure_passes_through() {
        let mut timeout = Timeout12::<i32>::new12(100, 10, TimeoutAction12::Finish);
        timeout.start12(0);
        assert_eq!(timeout.fail12("net"), vec![TimeoutEvent12::Failed("net".to_string())]);
        assert!(timeout.value12(1, 10).is_empty());
    }

    // -- Scan with reset --

    #[test]
    fn scan_accumulates_and_resets() {
        let mut scan = ScanReset12::<i32, i32>::new12(0, true);
        scan.request12(10);
        assert_eq!(scan.value12(5, |s, v| s + v), vec![ScanEvent12::Value(5)]);
        assert_eq!(scan.value12(3, |s, v| s + v), vec![ScanEvent12::Value(8)]);
        assert_eq!(scan.reset12(), vec![ScanEvent12::Reset(0)]);
        assert_eq!(scan.value12(2, |s, v| s + v), vec![ScanEvent12::Value(2)]);
        assert_eq!(scan.resets12(), 1);
    }

    #[test]
    fn scan_predicate_reset_consumes_value() {
        let mut scan = ScanReset12::<i32, i32>::new12(100, false);
        scan.request12(10);
        assert_eq!(scan.value_or_reset12(5, |s, v| s + v, |v| *v < 0), vec![ScanEvent12::Value(105)]);
        // Negative value resets silently (no emit).
        assert!(scan.value_or_reset12(-1, |s, v| s + v, |v| *v < 0).is_empty());
        assert_eq!(*scan.state12(), 100);
        assert_eq!(scan.value_or_reset12(1, |s, v| s + v, |v| *v < 0), vec![ScanEvent12::Value(101)]);
    }

    #[test]
    fn scan_demand_queues_emissions() {
        let mut scan = ScanReset12::<i32, i32>::new12(0, true);
        assert!(scan.value12(1, |s, v| s + v).is_empty());
        assert!(scan.value12(2, |s, v| s + v).is_empty());
        assert_eq!(
            scan.request12(1),
            vec![ScanEvent12::Value(1)]
        );
        // Finish flushes the queue first.
        assert_eq!(
            scan.finish12(),
            vec![ScanEvent12::Value(3), ScanEvent12::Finished]
        );
    }

    #[test]
    fn scan_failure_drops_queue() {
        let mut scan = ScanReset12::<i32, i32>::new12(0, true);
        scan.value12(1, |s, v| s + v);
        assert_eq!(scan.fail12("bad"), vec![ScanEvent12::Failed("bad".to_string())]);
        assert!(scan.request12(5).is_empty());
    }

    // -- Merge --

    #[test]
    fn merge_interleaves_and_finishes_when_all_done() {
        let mut merge = Merge12::<i32>::new12(4);
        merge.add_publisher12(1);
        merge.add_publisher12(2);
        merge.request12(10);
        assert_eq!(merge.value12(1, 10), vec![MergeEvent12::Value(10)]);
        assert_eq!(merge.value12(2, 20), vec![MergeEvent12::Value(20)]);
        assert!(merge.finish_publisher12(1).is_empty());
        assert_eq!(merge.finish_publisher12(2), vec![MergeEvent12::Finished]);
    }

    #[test]
    fn merge_cap_queues_publishers() {
        let mut merge = Merge12::<i32>::new12(1);
        assert_eq!(merge.add_publisher12(1), vec![MergeEvent12::Subscribed(1)]);
        assert!(merge.add_publisher12(2).is_empty());
        assert_eq!(merge.queued12(), 1);
        // Values from a queued publisher are dropped.
        merge.request12(10);
        assert!(merge.value12(2, 99).is_empty());
        // Finishing publisher 1 subscribes 2.
        assert_eq!(merge.finish_publisher12(1), vec![MergeEvent12::Subscribed(2)]);
        assert_eq!(merge.value12(2, 7), vec![MergeEvent12::Value(7)]);
    }

    #[test]
    fn merge_failure_cancels_others() {
        let mut merge = Merge12::<i32>::new12(3);
        merge.add_publisher12(1);
        merge.add_publisher12(2);
        merge.add_publisher12(3);
        merge.finish_publisher12(3);
        assert_eq!(
            merge.fail_publisher12(1, "x"),
            vec![MergeEvent12::Failed("x".to_string())]
        );
        // Publisher 2 cancelled; 3 was already done.
        assert_eq!(merge.cancelled12(), 1);
        assert!(merge.value12(2, 1).is_empty());
    }

    #[test]
    fn merge_demand_buffers_values() {
        let mut merge = Merge12::<i32>::new12(2);
        merge.add_publisher12(1);
        assert!(merge.value12(1, 5).is_empty());
        assert!(merge.value12(1, 6).is_empty());
        assert_eq!(merge.request12(1), vec![MergeEvent12::Value(5)]);
        // Finish flushes the buffered tail.
        assert_eq!(
            merge.finish_publisher12(1),
            vec![MergeEvent12::Value(6), MergeEvent12::Finished]
        );
    }
}
