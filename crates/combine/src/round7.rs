//! Combine round 7 (Milestone 88): scheduler-time
//! operators over the round 4 event channel. A
//! virtual scheduler with deadline-ordered actions
//! drives collect-by-time-or-count, timeout, delay,
//! measure-interval, and throttle; switch-to-latest
//! and capped flat-map flatten inner publishers with
//! cancellation of stale inners. Round 5 built
//! debounce and leading-edge throttle as value
//! shapers; this round puts time-based operators on
//! a scheduler with demand honored on every output:
//! values wait in each operator's output gate until
//! downstream demand covers them, while terminal
//! events pass ungated, as in Combine.

use std::collections::VecDeque;

use crate::round4::{Demand4, Event4};

// ---------------------------------------------------------------------
// Virtual scheduler
// ---------------------------------------------------------------------

/// A deterministic scheduler: actions are ids with
/// deadlines on a caller-driven clock. Advancing the
/// clock returns due ids in deadline order, ties
/// broken by scheduling order.
#[derive(Debug, Default)]
pub struct VirtualScheduler7 {
    now_ms: u64,
    next_seq: u64,
    pending: Vec<(u64, u64, u64)>, // (deadline, seq, id)
}

impl VirtualScheduler7 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn now(&self) -> u64 {
        self.now_ms
    }

    pub fn schedule(&mut self, id: u64, at_ms: u64) {
        self.next_seq += 1;
        self.pending.push((at_ms, self.next_seq, id));
    }

    pub fn schedule_after(&mut self, id: u64, delay_ms: u64) {
        self.schedule(id, self.now_ms.saturating_add(delay_ms));
    }

    pub fn cancel(&mut self, id: u64) -> bool {
        let before = self.pending.len();
        self.pending.retain(|(_, _, pending_id)| *pending_id != id);
        self.pending.len() != before
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn next_deadline(&self) -> Option<u64> {
        self.pending.iter().map(|(d, _, _)| *d).min()
    }

    /// Move the clock to `to_ms` (never backward) and
    /// return the ids that came due, in order.
    pub fn advance(&mut self, to_ms: u64) -> Vec<u64> {
        self.now_ms = self.now_ms.max(to_ms);
        let mut due: Vec<(u64, u64, u64)> = Vec::new();
        let mut kept: Vec<(u64, u64, u64)> = Vec::new();
        for entry in self.pending.drain(..) {
            if entry.0 <= self.now_ms {
                due.push(entry);
            } else {
                kept.push(entry);
            }
        }
        self.pending = kept;
        due.sort_by_key(|(deadline, seq, _)| (*deadline, *seq));
        due.into_iter().map(|(_, _, id)| id).collect()
    }
}

// ---------------------------------------------------------------------
// Output gate: demand-honored delivery
// ---------------------------------------------------------------------

/// Buffers an operator's output values and delivers
/// them only against downstream demand. Terminal
/// events are delivered as soon as every buffered
/// value ahead of them has been delivered.
#[derive(Debug)]
pub struct OutGate7<T, E> {
    demand: Demand4,
    buffer: VecDeque<Event4<T, E>>,
    terminated: bool,
}

impl<T, E> Default for OutGate7<T, E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, E> OutGate7<T, E> {
    pub fn new() -> Self {
        Self {
            demand: Demand4::None,
            buffer: VecDeque::new(),
            terminated: false,
        }
    }

    pub fn buffered(&self) -> usize {
        self.buffer.len()
    }

    pub fn is_terminated(&self) -> bool {
        self.terminated
    }

    /// Offer an event; returns what downstream may
    /// receive now.
    pub fn emit(&mut self, event: Event4<T, E>) -> Vec<Event4<T, E>> {
        if self.terminated {
            return Vec::new();
        }
        if event.is_terminal() {
            self.terminated = true;
        }
        self.buffer.push_back(event);
        self.drain()
    }

    /// Add demand; returns newly deliverable events.
    pub fn request(&mut self, demand: Demand4) -> Vec<Event4<T, E>> {
        self.demand = self.demand.add(demand);
        self.drain()
    }

    fn drain(&mut self) -> Vec<Event4<T, E>> {
        let mut out = Vec::new();
        loop {
            match self.buffer.front() {
                Some(Event4::Value(_)) => {
                    if !self.demand.allows(1) {
                        break;
                    }
                    self.demand = self.demand.subtract(1);
                    out.push(self.buffer.pop_front().unwrap());
                }
                Some(_) => {
                    out.push(self.buffer.pop_front().unwrap());
                }
                None => break,
            }
        }
        out
    }
}

// ---------------------------------------------------------------------
// Collect by time or count
// ---------------------------------------------------------------------

/// Collects values into arrays, emitting when the
/// count reaches `max_count` or `interval_ms` passes
/// since the first value of the current collection,
/// whichever comes first. Finishing flushes a
/// non-empty collection before the completion; a
/// failure drops the pending collection.
pub struct CollectByTime7<T, E> {
    interval_ms: u64,
    max_count: usize,
    pending: Vec<T>,
    window_start: Option<u64>,
    gate: OutGate7<Vec<T>, E>,
    done: bool,
}

impl<T: Clone, E> CollectByTime7<T, E> {
    pub fn new(interval_ms: u64, max_count: usize) -> Self {
        Self {
            interval_ms,
            max_count: max_count.max(1),
            pending: Vec::new(),
            window_start: None,
            gate: OutGate7::new(),
            done: false,
        }
    }

    pub fn request(&mut self, demand: Demand4) -> Vec<Event4<Vec<T>, E>> {
        self.gate.request(demand)
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    fn flush(&mut self) -> Vec<Event4<Vec<T>, E>> {
        self.window_start = None;
        if self.pending.is_empty() {
            return Vec::new();
        }
        let collected = std::mem::take(&mut self.pending);
        self.gate.emit(Event4::Value(collected))
    }

    pub fn push(&mut self, event: Event4<T, E>, now_ms: u64) -> Vec<Event4<Vec<T>, E>> {
        if self.done {
            return Vec::new();
        }
        match event {
            Event4::Value(value) => {
                let mut out = Vec::new();
                if let Some(start) = self.window_start {
                    if now_ms >= start.saturating_add(self.interval_ms) {
                        out.extend(self.flush());
                    }
                }
                if self.window_start.is_none() {
                    self.window_start = Some(now_ms);
                }
                self.pending.push(value);
                if self.pending.len() >= self.max_count {
                    out.extend(self.flush());
                }
                out
            }
            Event4::Finished => {
                self.done = true;
                let mut out = self.flush();
                out.extend(self.gate.emit(Event4::Finished));
                out
            }
            Event4::Failure(error) => {
                self.done = true;
                self.pending.clear();
                self.window_start = None;
                self.gate.emit(Event4::Failure(error))
            }
        }
    }

    /// Advance the clock; a collection whose window
    /// has elapsed flushes.
    pub fn advance(&mut self, now_ms: u64) -> Vec<Event4<Vec<T>, E>> {
        if self.done {
            return Vec::new();
        }
        match self.window_start {
            Some(start) if now_ms >= start.saturating_add(self.interval_ms) => self.flush(),
            _ => Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------
// Timeout
// ---------------------------------------------------------------------

/// Fails with `timeout_error` when no value arrives
/// within `interval_ms` of the subscription start or
/// of the previous value. The clock starts at the
/// first `advance` or `push`.
pub struct Timeout7<T, E> {
    interval_ms: u64,
    timeout_error: E,
    deadline: Option<u64>,
    gate: OutGate7<T, E>,
    done: bool,
    timed_out: bool,
}

impl<T, E: Clone> Timeout7<T, E> {
    pub fn new(interval_ms: u64, timeout_error: E) -> Self {
        Self {
            interval_ms,
            timeout_error,
            deadline: None,
            gate: OutGate7::new(),
            done: false,
            timed_out: false,
        }
    }

    pub fn request(&mut self, demand: Demand4) -> Vec<Event4<T, E>> {
        self.gate.request(demand)
    }

    pub fn timed_out(&self) -> bool {
        self.timed_out
    }

    fn arm(&mut self, now_ms: u64) {
        self.deadline = Some(now_ms.saturating_add(self.interval_ms));
    }

    fn fire(&mut self) -> Vec<Event4<T, E>> {
        self.done = true;
        self.timed_out = true;
        self.gate.emit(Event4::Failure(self.timeout_error.clone()))
    }

    pub fn push(&mut self, event: Event4<T, E>, now_ms: u64) -> Vec<Event4<T, E>> {
        if self.done {
            return Vec::new();
        }
        if self.deadline.is_none() {
            self.arm(now_ms);
        }
        if let Some(deadline) = self.deadline {
            if now_ms > deadline {
                return self.fire();
            }
        }
        match event {
            Event4::Value(_) => {
                self.arm(now_ms);
                self.gate.emit(event)
            }
            terminal => {
                self.done = true;
                self.gate.emit(terminal)
            }
        }
    }

    pub fn advance(&mut self, now_ms: u64) -> Vec<Event4<T, E>> {
        if self.done {
            return Vec::new();
        }
        if self.deadline.is_none() {
            self.arm(now_ms);
            return Vec::new();
        }
        if now_ms > self.deadline.unwrap() {
            return self.fire();
        }
        Vec::new()
    }
}

// ---------------------------------------------------------------------
// Delay
// ---------------------------------------------------------------------

/// Delays values and the finished completion by
/// `interval_ms` on the scheduler. A failure passes
/// immediately and drops everything still delayed.
pub struct Delay7<T, E> {
    interval_ms: u64,
    scheduler: VirtualScheduler7,
    next_id: u64,
    held: Vec<(u64, Event4<T, E>)>,
    gate: OutGate7<T, E>,
    done: bool,
}

impl<T, E> Delay7<T, E> {
    pub fn new(interval_ms: u64) -> Self {
        Self {
            interval_ms,
            scheduler: VirtualScheduler7::new(),
            next_id: 0,
            held: Vec::new(),
            gate: OutGate7::new(),
            done: false,
        }
    }

    pub fn request(&mut self, demand: Demand4) -> Vec<Event4<T, E>> {
        self.gate.request(demand)
    }

    pub fn held_count(&self) -> usize {
        self.held.len()
    }

    pub fn push(&mut self, event: Event4<T, E>, now_ms: u64) -> Vec<Event4<T, E>> {
        if self.done {
            return Vec::new();
        }
        // Bring the scheduler clock to now so relative
        // scheduling is right, releasing anything due.
        let mut out = self.advance(now_ms);
        match event {
            Event4::Failure(_) => {
                self.done = true;
                self.held.clear();
                out.extend(self.gate.emit(event));
                out
            }
            event => {
                if event.is_terminal() {
                    self.done = true;
                }
                self.next_id += 1;
                let id = self.next_id;
                self.scheduler
                    .schedule(id, now_ms.saturating_add(self.interval_ms));
                self.held.push((id, event));
                out
            }
        }
    }

    pub fn advance(&mut self, now_ms: u64) -> Vec<Event4<T, E>> {
        let due = self.scheduler.advance(now_ms);
        let mut out = Vec::new();
        for id in due {
            if let Some(index) = self.held.iter().position(|(held_id, _)| *held_id == id) {
                let (_, event) = self.held.remove(index);
                out.extend(self.gate.emit(event));
            }
        }
        out
    }
}

// ---------------------------------------------------------------------
// Measure interval
// ---------------------------------------------------------------------

/// Emits each value with the milliseconds since the
/// previous value (or since the first push/advance
/// for the first value).
pub struct MeasureInterval7<T, E> {
    last_ms: Option<u64>,
    gate: OutGate7<(T, u64), E>,
    done: bool,
}

impl<T, E> Default for MeasureInterval7<T, E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, E> MeasureInterval7<T, E> {
    pub fn new() -> Self {
        Self {
            last_ms: None,
            gate: OutGate7::new(),
            done: false,
        }
    }

    pub fn request(&mut self, demand: Demand4) -> Vec<Event4<(T, u64), E>> {
        self.gate.request(demand)
    }

    pub fn push(&mut self, event: Event4<T, E>, now_ms: u64) -> Vec<Event4<(T, u64), E>> {
        if self.done {
            return Vec::new();
        }
        match event {
            Event4::Value(value) => {
                let elapsed = match self.last_ms {
                    Some(last) => now_ms.saturating_sub(last),
                    None => 0,
                };
                self.last_ms = Some(now_ms);
                self.gate.emit(Event4::Value((value, elapsed)))
            }
            Event4::Finished => {
                self.done = true;
                self.gate.emit(Event4::Finished)
            }
            Event4::Failure(error) => {
                self.done = true;
                self.gate.emit(Event4::Failure(error))
            }
        }
    }

    /// Start the clock without a value, so the first
    /// value measures from subscription time.
    pub fn start(&mut self, now_ms: u64) {
        if self.last_ms.is_none() {
            self.last_ms = Some(now_ms);
        }
    }
}

// ---------------------------------------------------------------------
// Throttle with latest semantics
// ---------------------------------------------------------------------

/// Combine's throttle: the first value emits at
/// once and opens a window. With `latest`, the
/// newest value received during the window emits at
/// the window's end (opening the next window); the
/// rest drop. Without it, values during the window
/// drop and the next value after the window emits
/// at once. Finishing flushes a held latest value
/// before the completion.
pub struct ThrottleLatest7<T, E> {
    interval_ms: u64,
    latest: bool,
    window_end: Option<u64>,
    held: Option<T>,
    dropped: u64,
    gate: OutGate7<T, E>,
    done: bool,
}

impl<T, E> ThrottleLatest7<T, E> {
    pub fn new(interval_ms: u64, latest: bool) -> Self {
        Self {
            interval_ms,
            latest,
            window_end: None,
            held: None,
            dropped: 0,
            gate: OutGate7::new(),
            done: false,
        }
    }

    pub fn request(&mut self, demand: Demand4) -> Vec<Event4<T, E>> {
        self.gate.request(demand)
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    fn close_window(&mut self, now_ms: u64) -> Vec<Event4<T, E>> {
        match self.window_end {
            Some(end) if now_ms >= end => {
                self.window_end = None;
                if self.latest {
                    if let Some(value) = self.held.take() {
                        self.window_end = Some(end.saturating_add(self.interval_ms));
                        return self.gate.emit(Event4::Value(value));
                    }
                } else if self.held.take().is_some() {
                    self.dropped += 1;
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    pub fn push(&mut self, event: Event4<T, E>, now_ms: u64) -> Vec<Event4<T, E>> {
        if self.done {
            return Vec::new();
        }
        let mut out = self.close_window(now_ms);
        match event {
            Event4::Value(value) => {
                if self.window_end.is_none() {
                    self.window_end = Some(now_ms.saturating_add(self.interval_ms));
                    out.extend(self.gate.emit(Event4::Value(value)));
                } else {
                    if self.held.is_some() {
                        self.dropped += 1;
                    }
                    self.held = Some(value);
                }
                out
            }
            Event4::Finished => {
                self.done = true;
                if self.latest {
                    if let Some(value) = self.held.take() {
                        out.extend(self.gate.emit(Event4::Value(value)));
                    }
                }
                out.extend(self.gate.emit(Event4::Finished));
                out
            }
            Event4::Failure(error) => {
                self.done = true;
                self.held = None;
                out.extend(self.gate.emit(Event4::Failure(error)));
                out
            }
        }
    }

    pub fn advance(&mut self, now_ms: u64) -> Vec<Event4<T, E>> {
        if self.done {
            return Vec::new();
        }
        self.close_window(now_ms)
    }
}

// ---------------------------------------------------------------------
// Switch to latest
// ---------------------------------------------------------------------

/// Switch-to-latest over inner publishers identified
/// by id. The outer stream emits inner ids; each new
/// id cancels the previous inner, whose later events
/// drop and count. Downstream finishes when the
/// outer stream has finished and the current inner
/// finishes (or when the outer finishes with no
/// inner active). A failure from the outer stream or
/// the current inner fails downstream at once.
pub struct SwitchToLatest7<T, E> {
    current_inner: Option<u64>,
    inner_finished: bool,
    outer_finished: bool,
    dropped_stale: u64,
    gate: OutGate7<T, E>,
    done: bool,
}

impl<T, E> Default for SwitchToLatest7<T, E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, E> SwitchToLatest7<T, E> {
    pub fn new() -> Self {
        Self {
            current_inner: None,
            inner_finished: true,
            outer_finished: false,
            dropped_stale: 0,
            gate: OutGate7::new(),
            done: false,
        }
    }

    pub fn request(&mut self, demand: Demand4) -> Vec<Event4<T, E>> {
        self.gate.request(demand)
    }

    pub fn current_inner(&self) -> Option<u64> {
        self.current_inner
    }

    pub fn dropped_stale(&self) -> u64 {
        self.dropped_stale
    }

    fn maybe_finish(&mut self) -> Vec<Event4<T, E>> {
        if self.outer_finished && self.inner_finished && !self.done {
            self.done = true;
            return self.gate.emit(Event4::Finished);
        }
        Vec::new()
    }

    /// An outer-stream event: a value names the new
    /// current inner.
    pub fn push_outer(&mut self, event: Event4<u64, E>) -> Vec<Event4<T, E>> {
        if self.done {
            return Vec::new();
        }
        match event {
            Event4::Value(inner_id) => {
                self.current_inner = Some(inner_id);
                self.inner_finished = false;
                Vec::new()
            }
            Event4::Finished => {
                self.outer_finished = true;
                self.maybe_finish()
            }
            Event4::Failure(error) => {
                self.done = true;
                self.gate.emit(Event4::Failure(error))
            }
        }
    }

    /// An event from inner publisher `inner_id`.
    pub fn push_inner(&mut self, inner_id: u64, event: Event4<T, E>) -> Vec<Event4<T, E>> {
        if self.done {
            return Vec::new();
        }
        if self.current_inner != Some(inner_id) {
            self.dropped_stale += 1;
            return Vec::new();
        }
        match event {
            Event4::Value(_) => self.gate.emit(event),
            Event4::Finished => {
                self.inner_finished = true;
                self.maybe_finish()
            }
            Event4::Failure(error) => {
                self.done = true;
                self.gate.emit(Event4::Failure(error))
            }
        }
    }
}

// ---------------------------------------------------------------------
// Flat-map with a publisher cap
// ---------------------------------------------------------------------

/// Flat-map with at most `max_publishers` inner
/// publishers active at once. Outer values past the
/// cap queue and start in order as inners finish.
/// Downstream finishes when the outer stream has
/// finished, the queue is empty, and every inner has
/// finished. A failure anywhere fails downstream.
pub struct FlatMap7<T, E> {
    max_publishers: usize,
    active: Vec<u64>,
    queued: VecDeque<u64>,
    outer_finished: bool,
    dropped_inactive: u64,
    gate: OutGate7<T, E>,
    done: bool,
}

impl<T, E> FlatMap7<T, E> {
    pub fn new(max_publishers: usize) -> Self {
        Self {
            max_publishers: max_publishers.max(1),
            active: Vec::new(),
            queued: VecDeque::new(),
            outer_finished: false,
            dropped_inactive: 0,
            gate: OutGate7::new(),
            done: false,
        }
    }

    pub fn request(&mut self, demand: Demand4) -> Vec<Event4<T, E>> {
        self.gate.request(demand)
    }

    pub fn active_inners(&self) -> &[u64] {
        &self.active
    }

    pub fn queued_count(&self) -> usize {
        self.queued.len()
    }

    pub fn dropped_inactive(&self) -> u64 {
        self.dropped_inactive
    }

    fn maybe_finish(&mut self) -> Vec<Event4<T, E>> {
        if self.outer_finished && self.active.is_empty() && self.queued.is_empty() && !self.done
        {
            self.done = true;
            return self.gate.emit(Event4::Finished);
        }
        Vec::new()
    }

    /// An outer-stream event: a value names a new
    /// inner publisher. Returns the ids that started
    /// (the new inner when under the cap).
    pub fn push_outer(&mut self, event: Event4<u64, E>) -> (Vec<u64>, Vec<Event4<T, E>>) {
        if self.done {
            return (Vec::new(), Vec::new());
        }
        match event {
            Event4::Value(inner_id) => {
                if self.active.len() < self.max_publishers {
                    self.active.push(inner_id);
                    (vec![inner_id], Vec::new())
                } else {
                    self.queued.push_back(inner_id);
                    (Vec::new(), Vec::new())
                }
            }
            Event4::Finished => {
                self.outer_finished = true;
                (Vec::new(), self.maybe_finish())
            }
            Event4::Failure(error) => {
                self.done = true;
                (Vec::new(), self.gate.emit(Event4::Failure(error)))
            }
        }
    }

    /// An event from inner publisher `inner_id`.
    /// Returns ids started from the queue when this
    /// inner finished.
    pub fn push_inner(
        &mut self,
        inner_id: u64,
        event: Event4<T, E>,
    ) -> (Vec<u64>, Vec<Event4<T, E>>) {
        if self.done {
            return (Vec::new(), Vec::new());
        }
        if !self.active.contains(&inner_id) {
            self.dropped_inactive += 1;
            return (Vec::new(), Vec::new());
        }
        match event {
            Event4::Value(_) => (Vec::new(), self.gate.emit(event)),
            Event4::Finished => {
                self.active.retain(|id| *id != inner_id);
                let mut started = Vec::new();
                while self.active.len() < self.max_publishers {
                    let Some(next) = self.queued.pop_front() else {
                        break;
                    };
                    self.active.push(next);
                    started.push(next);
                }
                let out = self.maybe_finish();
                (started, out)
            }
            Event4::Failure(error) => {
                self.done = true;
                (Vec::new(), self.gate.emit(Event4::Failure(error)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values7<T: Clone, E>(events: &[Event4<T, E>]) -> Vec<T> {
        events
            .iter()
            .filter_map(|e| match e {
                Event4::Value(v) => Some(v.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn virtual_scheduler_orders_and_cancels() {
        let mut scheduler = VirtualScheduler7::new();
        scheduler.schedule(3, 300);
        scheduler.schedule(1, 100);
        scheduler.schedule(2, 100);
        scheduler.schedule(4, 200);
        assert_eq!(scheduler.next_deadline(), Some(100));
        assert!(scheduler.cancel(4));
        assert!(!scheduler.cancel(99));
        assert_eq!(scheduler.advance(100), vec![1, 2]);
        assert_eq!(scheduler.advance(250), Vec::<u64>::new());
        assert_eq!(scheduler.now(), 250);
        assert_eq!(scheduler.advance(300), vec![3]);
        assert_eq!(scheduler.pending_count(), 0);
        // The clock never runs backward.
        scheduler.schedule_after(5, 10);
        assert_eq!(scheduler.advance(100), Vec::<u64>::new());
        assert_eq!(scheduler.now(), 300);
        assert_eq!(scheduler.advance(310), vec![5]);
    }

    #[test]
    fn collect_by_count_and_time() {
        let mut collect = CollectByTime7::<i32, String>::new(100, 3);
        collect.request(Demand4::unlimited());
        assert!(collect.push(Event4::Value(1), 0).is_empty());
        assert!(collect.push(Event4::Value(2), 10).is_empty());
        let out = collect.push(Event4::Value(3), 20);
        assert_eq!(values7(&out), vec![vec![1, 2, 3]]);
        // Time-based flush.
        collect.push(Event4::Value(4), 100);
        collect.push(Event4::Value(5), 150);
        assert!(collect.advance(199).is_empty());
        let out = collect.advance(200);
        assert_eq!(values7(&out), vec![vec![4, 5]]);
        // A value arriving after the window flushes the
        // old collection first.
        collect.push(Event4::Value(6), 300);
        let out = collect.push(Event4::Value(7), 450);
        assert_eq!(values7(&out), vec![vec![6]]);
        assert_eq!(collect.pending_count(), 1);
        // Finish flushes the remainder, then completes.
        let out = collect.push(Event4::Finished, 460);
        assert_eq!(values7(&out), vec![vec![7]]);
        assert!(matches!(out.last(), Some(Event4::Finished)));
    }

    #[test]
    fn collect_failure_drops_pending_and_demand_gates() {
        let mut collect = CollectByTime7::<i32, String>::new(100, 2);
        // No demand yet: the collection waits.
        collect.push(Event4::Value(1), 0);
        let out = collect.push(Event4::Value(2), 10);
        assert!(out.is_empty());
        let out = collect.request(Demand4::max(1));
        assert_eq!(values7(&out), vec![vec![1, 2]]);
        // Failure drops the pending collection.
        collect.push(Event4::Value(3), 20);
        let out = collect.push(Event4::Failure("boom".to_string()), 30);
        assert_eq!(out, vec![Event4::Failure("boom".to_string())]);
        assert_eq!(collect.pending_count(), 0);
    }

    #[test]
    fn timeout_fires_and_resets() {
        let mut timeout = Timeout7::<i32, String>::new(100, "timed out".to_string());
        timeout.request(Demand4::unlimited());
        timeout.advance(0);
        assert!(timeout.advance(100).is_empty());
        let out = timeout.push(Event4::Value(1), 100);
        assert_eq!(values7(&out), vec![1]);
        // The value reset the deadline to 200.
        assert!(timeout.advance(200).is_empty());
        let out = timeout.advance(201);
        assert_eq!(out, vec![Event4::Failure("timed out".to_string())]);
        assert!(timeout.timed_out());
        // Late values are ignored.
        assert!(timeout.push(Event4::Value(2), 202).is_empty());
        // A value arriving after the deadline times out
        // instead of delivering.
        let mut timeout = Timeout7::<i32, String>::new(50, "late".to_string());
        timeout.request(Demand4::unlimited());
        timeout.push(Event4::Value(1), 0);
        let out = timeout.push(Event4::Value(2), 51);
        assert_eq!(out, vec![Event4::Failure("late".to_string())]);
    }

    #[test]
    fn delay_shifts_values_and_finish_but_not_failure() {
        let mut delay = Delay7::<i32, String>::new(100);
        delay.request(Demand4::unlimited());
        assert!(delay.push(Event4::Value(1), 0).is_empty());
        assert!(delay.push(Event4::Value(2), 50).is_empty());
        assert_eq!(delay.held_count(), 2);
        assert!(delay.advance(99).is_empty());
        assert_eq!(values7(&delay.advance(100)), vec![1]);
        assert_eq!(values7(&delay.advance(150)), vec![2]);
        // Finished is delayed too.
        assert!(delay.push(Event4::Finished, 200).is_empty());
        let out = delay.advance(300);
        assert_eq!(out, vec![Event4::Finished]);
        // Failure passes at once and drops held values.
        let mut delay = Delay7::<i32, String>::new(100);
        delay.request(Demand4::unlimited());
        delay.push(Event4::Value(1), 0);
        let out = delay.push(Event4::Failure("now".to_string()), 10);
        assert_eq!(out, vec![Event4::Failure("now".to_string())]);
        assert_eq!(delay.held_count(), 0);
        assert!(delay.advance(500).is_empty());
    }

    #[test]
    fn measure_interval_reports_gaps() {
        let mut measure = MeasureInterval7::<i32, String>::new();
        measure.request(Demand4::unlimited());
        measure.start(1000);
        let out = measure.push(Event4::Value(1), 1100);
        assert_eq!(values7(&out), vec![(1, 100)]);
        let out = measure.push(Event4::Value(2), 1150);
        assert_eq!(values7(&out), vec![(2, 50)]);
        let out = measure.push(Event4::Value(3), 2000);
        assert_eq!(values7(&out), vec![(3, 850)]);
        // Without start, the first value measures 0.
        let mut measure = MeasureInterval7::<i32, String>::new();
        measure.request(Demand4::unlimited());
        let out = measure.push(Event4::Value(9), 500);
        assert_eq!(values7(&out), vec![(9, 0)]);
    }

    #[test]
    fn throttle_latest_true_emits_newest_at_window_end() {
        let mut throttle = ThrottleLatest7::<i32, String>::new(100, true);
        throttle.request(Demand4::unlimited());
        assert_eq!(values7(&throttle.push(Event4::Value(1), 0)), vec![1]);
        assert!(throttle.push(Event4::Value(2), 10).is_empty());
        assert!(throttle.push(Event4::Value(3), 20).is_empty());
        assert!(throttle.advance(99).is_empty());
        // At the window end the newest (3) emits and a
        // new window opens.
        assert_eq!(values7(&throttle.advance(100)), vec![3]);
        assert_eq!(throttle.dropped(), 1);
        assert!(throttle.push(Event4::Value(4), 150).is_empty());
        assert_eq!(values7(&throttle.advance(200)), vec![4]);
        // Finish flushes a held latest value.
        throttle.push(Event4::Value(5), 210);
        let out = throttle.push(Event4::Finished, 220);
        assert_eq!(values7(&out), vec![5]);
        assert!(matches!(out.last(), Some(Event4::Finished)));
    }

    #[test]
    fn throttle_latest_false_drops_window_values() {
        let mut throttle = ThrottleLatest7::<i32, String>::new(100, false);
        throttle.request(Demand4::unlimited());
        assert_eq!(values7(&throttle.push(Event4::Value(1), 0)), vec![1]);
        assert!(throttle.push(Event4::Value(2), 50).is_empty());
        assert!(throttle.advance(100).is_empty());
        assert_eq!(throttle.dropped(), 1);
        // After the window the next value emits at once.
        assert_eq!(values7(&throttle.push(Event4::Value(3), 110)), vec![3]);
    }

    #[test]
    fn switch_to_latest_drops_stale_inners() {
        let mut switch = SwitchToLatest7::<i32, String>::new();
        switch.request(Demand4::unlimited());
        switch.push_outer(Event4::Value(1));
        assert_eq!(values7(&switch.push_inner(1, Event4::Value(10))), vec![10]);
        // Switch to inner 2: inner 1 events now drop.
        switch.push_outer(Event4::Value(2));
        assert!(switch.push_inner(1, Event4::Value(11)).is_empty());
        assert_eq!(switch.dropped_stale(), 1);
        assert_eq!(values7(&switch.push_inner(2, Event4::Value(20))), vec![20]);
        // Outer finishing does not finish downstream
        // while the inner runs.
        assert!(switch.push_outer(Event4::Finished).is_empty());
        let out = switch.push_inner(2, Event4::Finished);
        assert_eq!(out, vec![Event4::Finished]);
    }

    #[test]
    fn switch_to_latest_failure_and_empty_outer() {
        // Outer finishes with no inner: downstream
        // finishes.
        let mut switch = SwitchToLatest7::<i32, String>::new();
        switch.request(Demand4::unlimited());
        assert_eq!(switch.push_outer(Event4::Finished), vec![Event4::Finished]);
        // Inner failure fails downstream.
        let mut switch = SwitchToLatest7::<i32, String>::new();
        switch.request(Demand4::unlimited());
        switch.push_outer(Event4::Value(7));
        let out = switch.push_inner(7, Event4::Failure("inner".to_string()));
        assert_eq!(out, vec![Event4::Failure("inner".to_string())]);
        // A stale inner's failure is dropped, not
        // delivered.
        let mut switch = SwitchToLatest7::<i32, String>::new();
        switch.request(Demand4::unlimited());
        switch.push_outer(Event4::Value(1));
        switch.push_outer(Event4::Value(2));
        assert!(switch
            .push_inner(1, Event4::Failure("stale".to_string()))
            .is_empty());
        assert_eq!(values7(&switch.push_inner(2, Event4::Value(5))), vec![5]);
    }

    #[test]
    fn flat_map_caps_and_queues_inners() {
        let mut flat = FlatMap7::<i32, String>::new(2);
        flat.request(Demand4::unlimited());
        let (started, _) = flat.push_outer(Event4::Value(1));
        assert_eq!(started, vec![1]);
        let (started, _) = flat.push_outer(Event4::Value(2));
        assert_eq!(started, vec![2]);
        let (started, _) = flat.push_outer(Event4::Value(3));
        assert!(started.is_empty());
        assert_eq!(flat.queued_count(), 1);
        assert_eq!(flat.active_inners(), &[1, 2]);
        // Values merge from both active inners.
        assert_eq!(values7(&flat.push_inner(2, Event4::Value(20)).1), vec![20]);
        assert_eq!(values7(&flat.push_inner(1, Event4::Value(10)).1), vec![10]);
        // Inner 3 has not started: its events drop.
        assert!(flat.push_inner(3, Event4::Value(30)).1.is_empty());
        assert_eq!(flat.dropped_inactive(), 1);
        // Inner 1 finishes: inner 3 starts.
        let (started, _) = flat.push_inner(1, Event4::Finished);
        assert_eq!(started, vec![3]);
        assert_eq!(values7(&flat.push_inner(3, Event4::Value(30)).1), vec![30]);
        // Outer finishes; downstream waits for inners.
        let (_, out) = flat.push_outer(Event4::Finished);
        assert!(out.is_empty());
        flat.push_inner(2, Event4::Finished);
        let (_, out) = flat.push_inner(3, Event4::Finished);
        assert_eq!(out, vec![Event4::Finished]);
    }

    #[test]
    fn out_gate_holds_values_until_demand() {
        let mut gate = OutGate7::<i32, String>::new();
        assert!(gate.emit(Event4::Value(1)).is_empty());
        assert!(gate.emit(Event4::Value(2)).is_empty());
        assert_eq!(gate.buffered(), 2);
        assert_eq!(values7(&gate.request(Demand4::max(1))), vec![1]);
        // Terminal events wait behind buffered values.
        assert!(gate.emit(Event4::Finished).is_empty());
        let out = gate.request(Demand4::max(1));
        assert_eq!(values7(&out), vec![2]);
        assert!(matches!(out.last(), Some(Event4::Finished)));
        // After termination, emits are ignored.
        assert!(gate.emit(Event4::Value(3)).is_empty());
    }
}
