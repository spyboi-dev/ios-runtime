//! Combine round 16 (Milestone 124):
//! `Multicast16`, multicasting one upstream
//! subscription across many downstream
//! subscribers (connect on the first
//! subscriber, disconnect when the count drops
//! to zero, upstream events fanned out);
//! `ReplaySubject16`, replaying the last N
//! values to late subscribers before live
//! delivery, with terminal events replayed
//! after the buffer; `Scan16`, accumulating
//! values through a reducer and emitting every
//! intermediate result; `TryMap16` and
//! `TryFilter16`, throwing transforms whose
//! first error terminates the stream as a
//! failure; `RemoveDuplicates16`, dropping
//! consecutive duplicates under a comparator;
//! `Collect16`, batching values by count or by
//! a caller-clock window.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

/// Events flowing through round 16 operators.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event16 {
    Value(i64),
    Finished,
    Failed(String),
}

type Sink16 = Rc<RefCell<Vec<Event16>>>;

// ---------------------------------------------------------------------
// Multicast
// ---------------------------------------------------------------------

/// A multicast connection over a manual upstream.
/// Subscribers register sinks; the upstream connects when
/// the first subscriber arrives and disconnects when the
/// last one cancels. Events sent upstream while
/// disconnected are dropped and counted.
#[derive(Debug, Default)]
pub struct Multicast16 {
    subscribers: Vec<(u64, Sink16)>,
    next_id: u64,
    connect_count: u64,
    disconnect_count: u64,
    dropped_while_disconnected: u64,
    terminated: Option<Event16>,
}

impl Multicast16 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Subscribe a sink. The first subscriber connects
    /// the upstream. A subscriber arriving after
    /// termination receives the terminal event at once.
    pub fn subscribe16(&mut self, sink: Sink16) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        if let Some(terminal) = &self.terminated {
            sink.borrow_mut().push(terminal.clone());
            return id;
        }
        if self.subscribers.is_empty() {
            self.connect_count += 1;
        }
        self.subscribers.push((id, sink));
        id
    }

    /// Cancel one subscription; the last cancellation
    /// disconnects the upstream.
    pub fn cancel16(&mut self, id: u64) -> bool {
        match self.subscribers.iter().position(|(s, _)| *s == id) {
            Some(pos) => {
                self.subscribers.remove(pos);
                if self.subscribers.is_empty() && self.terminated.is_none() {
                    self.disconnect_count += 1;
                }
                true
            }
            None => false,
        }
    }

    pub fn is_connected16(&self) -> bool {
        !self.subscribers.is_empty()
    }

    pub fn subscriber_count16(&self) -> usize {
        self.subscribers.len()
    }

    /// Deliver one upstream event to every subscriber.
    /// Terminal events end the stream: subscribers are
    /// released and later subscribers get the terminal
    /// event immediately.
    pub fn send16(&mut self, event: Event16) {
        if self.terminated.is_some() {
            return;
        }
        if self.subscribers.is_empty() {
            self.dropped_while_disconnected += 1;
            return;
        }
        for (_, sink) in &self.subscribers {
            sink.borrow_mut().push(event.clone());
        }
        if matches!(event, Event16::Finished | Event16::Failed(_)) {
            self.terminated = Some(event);
            self.subscribers.clear();
            self.disconnect_count += 1;
        }
    }

    pub fn connect_count16(&self) -> u64 {
        self.connect_count
    }

    pub fn disconnect_count16(&self) -> u64 {
        self.disconnect_count
    }

    pub fn dropped_while_disconnected16(&self) -> u64 {
        self.dropped_while_disconnected
    }
}

// ---------------------------------------------------------------------
// Replay subject
// ---------------------------------------------------------------------

/// A subject that buffers the last `capacity` values and
/// replays them, oldest first, to each new subscriber
/// before live delivery. Terminal events replay after
/// the buffered values.
#[derive(Debug)]
pub struct ReplaySubject16 {
    capacity: usize,
    buffer: VecDeque<i64>,
    subscribers: Vec<(u64, Sink16)>,
    next_id: u64,
    terminated: Option<Event16>,
    sent_values: u64,
}

impl ReplaySubject16 {
    pub fn new(capacity: usize) -> Self {
        ReplaySubject16 {
            capacity,
            buffer: VecDeque::new(),
            subscribers: Vec::new(),
            next_id: 0,
            terminated: None,
            sent_values: 0,
        }
    }

    pub fn subscribe16(&mut self, sink: Sink16) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        {
            let mut events = sink.borrow_mut();
            for value in &self.buffer {
                events.push(Event16::Value(*value));
            }
            if let Some(terminal) = &self.terminated {
                events.push(terminal.clone());
            }
        }
        if self.terminated.is_none() {
            self.subscribers.push((id, sink));
        }
        id
    }

    pub fn cancel16(&mut self, id: u64) -> bool {
        match self.subscribers.iter().position(|(s, _)| *s == id) {
            Some(pos) => {
                self.subscribers.remove(pos);
                true
            }
            None => false,
        }
    }

    pub fn send16(&mut self, event: Event16) {
        if self.terminated.is_some() {
            return;
        }
        match &event {
            Event16::Value(value) => {
                self.sent_values += 1;
                if self.capacity > 0 {
                    self.buffer.push_back(*value);
                    while self.buffer.len() > self.capacity {
                        self.buffer.pop_front();
                    }
                }
            }
            Event16::Finished | Event16::Failed(_) => {
                self.terminated = Some(event.clone());
            }
        }
        for (_, sink) in &self.subscribers {
            sink.borrow_mut().push(event.clone());
        }
        if self.terminated.is_some() {
            self.subscribers.clear();
        }
    }

    pub fn buffered16(&self) -> Vec<i64> {
        self.buffer.iter().copied().collect()
    }

    pub fn sent_values16(&self) -> u64 {
        self.sent_values
    }

    pub fn is_terminated16(&self) -> bool {
        self.terminated.is_some()
    }
}

// ---------------------------------------------------------------------
// Scan
// ---------------------------------------------------------------------

/// `scan`: folds values through a reducer starting from
/// a seed, emitting the accumulator after each value.
/// The seed itself is not emitted.
pub struct Scan16<F>
where
    F: FnMut(i64, i64) -> i64,
{
    accumulator: i64,
    reducer: F,
    sink: Sink16,
    terminated: bool,
}

impl<F> Scan16<F>
where
    F: FnMut(i64, i64) -> i64,
{
    pub fn new(seed: i64, reducer: F, sink: Sink16) -> Self {
        Scan16 {
            accumulator: seed,
            reducer,
            sink,
            terminated: false,
        }
    }

    pub fn send16(&mut self, event: Event16) {
        if self.terminated {
            return;
        }
        match event {
            Event16::Value(value) => {
                self.accumulator = (self.reducer)(self.accumulator, value);
                self.sink.borrow_mut().push(Event16::Value(self.accumulator));
            }
            terminal => {
                self.terminated = true;
                self.sink.borrow_mut().push(terminal);
            }
        }
    }

    pub fn accumulator16(&self) -> i64 {
        self.accumulator
    }
}

// ---------------------------------------------------------------------
// TryMap / TryFilter
// ---------------------------------------------------------------------

/// `tryMap`: the transform may fail; the first failure
/// terminates the stream with that failure and later
/// values are dropped.
pub struct TryMap16<F>
where
    F: FnMut(i64) -> Result<i64, String>,
{
    transform: F,
    sink: Sink16,
    terminated: bool,
    dropped_after_failure: u64,
}

impl<F> TryMap16<F>
where
    F: FnMut(i64) -> Result<i64, String>,
{
    pub fn new(transform: F, sink: Sink16) -> Self {
        TryMap16 {
            transform,
            sink,
            terminated: false,
            dropped_after_failure: 0,
        }
    }

    pub fn send16(&mut self, event: Event16) {
        if self.terminated {
            if matches!(event, Event16::Value(_)) {
                self.dropped_after_failure += 1;
            }
            return;
        }
        match event {
            Event16::Value(value) => match (self.transform)(value) {
                Ok(mapped) => self.sink.borrow_mut().push(Event16::Value(mapped)),
                Err(message) => {
                    self.terminated = true;
                    self.sink.borrow_mut().push(Event16::Failed(message));
                }
            },
            terminal => {
                self.terminated = true;
                self.sink.borrow_mut().push(terminal);
            }
        }
    }

    pub fn dropped_after_failure16(&self) -> u64 {
        self.dropped_after_failure
    }
}

/// `tryFilter`: the predicate may throw; a throw
/// terminates the stream as a failure.
pub struct TryFilter16<F>
where
    F: FnMut(i64) -> Result<bool, String>,
{
    predicate: F,
    sink: Sink16,
    terminated: bool,
    passed: u64,
    filtered: u64,
}

impl<F> TryFilter16<F>
where
    F: FnMut(i64) -> Result<bool, String>,
{
    pub fn new(predicate: F, sink: Sink16) -> Self {
        TryFilter16 {
            predicate,
            sink,
            terminated: false,
            passed: 0,
            filtered: 0,
        }
    }

    pub fn send16(&mut self, event: Event16) {
        if self.terminated {
            return;
        }
        match event {
            Event16::Value(value) => match (self.predicate)(value) {
                Ok(true) => {
                    self.passed += 1;
                    self.sink.borrow_mut().push(Event16::Value(value));
                }
                Ok(false) => {
                    self.filtered += 1;
                }
                Err(message) => {
                    self.terminated = true;
                    self.sink.borrow_mut().push(Event16::Failed(message));
                }
            },
            terminal => {
                self.terminated = true;
                self.sink.borrow_mut().push(terminal);
            }
        }
    }

    pub fn passed16(&self) -> u64 {
        self.passed
    }

    pub fn filtered16(&self) -> u64 {
        self.filtered
    }
}

// ---------------------------------------------------------------------
// RemoveDuplicates
// ---------------------------------------------------------------------

/// Drops consecutive duplicates under a comparator over
/// the last emitted value.
pub struct RemoveDuplicates16<F>
where
    F: FnMut(i64, i64) -> bool,
{
    comparator: F,
    last_emitted: Option<i64>,
    sink: Sink16,
    terminated: bool,
    dropped: u64,
}

impl<F> RemoveDuplicates16<F>
where
    F: FnMut(i64, i64) -> bool,
{
    pub fn new(comparator: F, sink: Sink16) -> Self {
        RemoveDuplicates16 {
            comparator,
            last_emitted: None,
            sink,
            terminated: false,
            dropped: 0,
        }
    }

    pub fn send16(&mut self, event: Event16) {
        if self.terminated {
            return;
        }
        match event {
            Event16::Value(value) => {
                let duplicate = match self.last_emitted {
                    Some(last) => (self.comparator)(last, value),
                    None => false,
                };
                if duplicate {
                    self.dropped += 1;
                } else {
                    self.last_emitted = Some(value);
                    self.sink.borrow_mut().push(Event16::Value(value));
                }
            }
            terminal => {
                self.terminated = true;
                self.sink.borrow_mut().push(terminal);
            }
        }
    }

    pub fn dropped16(&self) -> u64 {
        self.dropped
    }
}

// ---------------------------------------------------------------------
// Collect
// ---------------------------------------------------------------------

/// Batches emitted by `Collect16` are delivered as
/// vectors to a batch sink.
pub type BatchSink16 = Rc<RefCell<Vec<Vec<i64>>>>;

/// `collect`: groups values into batches of `count`, or
/// flushes a partial batch when the caller clock passes
/// the window opened by the batch's first value. A
/// finish flushes the partial batch; a failure discards
/// it.
#[derive(Debug)]
pub struct Collect16 {
    count: usize,
    window: Option<u64>,
    batch: Vec<i64>,
    batch_opened_at: Option<u64>,
    sink: BatchSink16,
    events: Sink16,
    terminated: bool,
}

impl Collect16 {
    pub fn new(count: usize, window: Option<u64>, sink: BatchSink16, events: Sink16) -> Self {
        Collect16 {
            count: count.max(1),
            window,
            batch: Vec::new(),
            batch_opened_at: None,
            sink,
            events,
            terminated: false,
        }
    }

    fn flush(&mut self) {
        if !self.batch.is_empty() {
            self.sink.borrow_mut().push(std::mem::take(&mut self.batch));
            self.batch_opened_at = None;
        }
    }

    pub fn send16(&mut self, event: Event16, now: u64) {
        if self.terminated {
            return;
        }
        match event {
            Event16::Value(value) => {
                if self.batch.is_empty() {
                    self.batch_opened_at = Some(now);
                }
                self.batch.push(value);
                if self.batch.len() >= self.count {
                    self.flush();
                }
            }
            Event16::Finished => {
                self.flush();
                self.terminated = true;
                self.events.borrow_mut().push(Event16::Finished);
            }
            Event16::Failed(message) => {
                self.batch.clear();
                self.batch_opened_at = None;
                self.terminated = true;
                self.events.borrow_mut().push(Event16::Failed(message));
            }
        }
    }

    /// Advance the clock: flushes the open batch when its
    /// window has elapsed. Returns whether a batch went
    /// out.
    pub fn tick16(&mut self, now: u64) -> bool {
        if self.terminated {
            return false;
        }
        match (self.window, self.batch_opened_at) {
            (Some(window), Some(opened)) if now >= opened + window => {
                self.flush();
                true
            }
            _ => false,
        }
    }

    pub fn pending16(&self) -> usize {
        self.batch.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_sink16() -> Sink16 {
        Rc::new(RefCell::new(Vec::new()))
    }

    fn values(sink: &Sink16) -> Vec<i64> {
        sink.borrow()
            .iter()
            .filter_map(|e| match e {
                Event16::Value(v) => Some(*v),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn multicast_connects_on_first_subscriber() {
        let mut multi = Multicast16::new();
        multi.send16(Event16::Value(1));
        assert_eq!(multi.dropped_while_disconnected16(), 1);
        let a = new_sink16();
        let b = new_sink16();
        let id_a = multi.subscribe16(a.clone());
        assert_eq!(multi.connect_count16(), 1);
        let id_b = multi.subscribe16(b.clone());
        assert_eq!(multi.connect_count16(), 1, "second subscriber shares the connection");
        multi.send16(Event16::Value(2));
        assert_eq!(values(&a), vec![2]);
        assert_eq!(values(&b), vec![2]);
        assert!(multi.cancel16(id_a));
        assert!(multi.is_connected16());
        multi.send16(Event16::Value(3));
        assert_eq!(values(&a), vec![2]);
        assert_eq!(values(&b), vec![2, 3]);
        assert!(multi.cancel16(id_b));
        assert!(!multi.is_connected16());
        assert_eq!(multi.disconnect_count16(), 1);
        // A new subscriber reconnects.
        let c = new_sink16();
        multi.subscribe16(c.clone());
        assert_eq!(multi.connect_count16(), 2);
        multi.send16(Event16::Finished);
        assert_eq!(c.borrow().last(), Some(&Event16::Finished));
        // Late subscribers get the terminal event at once.
        let d = new_sink16();
        multi.subscribe16(d.clone());
        assert_eq!(d.borrow().as_slice(), &[Event16::Finished]);
    }

    #[test]
    fn replay_subject_replays_last_n() {
        let mut subject = ReplaySubject16::new(2);
        subject.send16(Event16::Value(1));
        subject.send16(Event16::Value(2));
        subject.send16(Event16::Value(3));
        assert_eq!(subject.buffered16(), vec![2, 3]);
        let late = new_sink16();
        subject.subscribe16(late.clone());
        assert_eq!(values(&late), vec![2, 3]);
        subject.send16(Event16::Value(4));
        assert_eq!(values(&late), vec![2, 3, 4]);
        subject.send16(Event16::Finished);
        // After termination: buffer then terminal event.
        let later = new_sink16();
        subject.subscribe16(later.clone());
        assert_eq!(
            later.borrow().as_slice(),
            &[Event16::Value(3), Event16::Value(4), Event16::Finished]
        );
        assert_eq!(subject.sent_values16(), 4);
    }

    #[test]
    fn replay_subject_zero_capacity() {
        let mut subject = ReplaySubject16::new(0);
        subject.send16(Event16::Value(1));
        let sink = new_sink16();
        subject.subscribe16(sink.clone());
        assert!(values(&sink).is_empty());
        subject.send16(Event16::Value(2));
        assert_eq!(values(&sink), vec![2]);
    }

    #[test]
    fn replay_subject_cancel_stops_delivery() {
        let mut subject = ReplaySubject16::new(3);
        let sink = new_sink16();
        let id = subject.subscribe16(sink.clone());
        subject.send16(Event16::Value(1));
        assert!(subject.cancel16(id));
        subject.send16(Event16::Value(2));
        assert_eq!(values(&sink), vec![1]);
        assert!(!subject.cancel16(id));
    }

    #[test]
    fn scan_emits_running_accumulation() {
        let sink = new_sink16();
        let mut scan = Scan16::new(100, |acc, v| acc + v, sink.clone());
        for v in [1, 2, 3] {
            scan.send16(Event16::Value(v));
        }
        assert_eq!(values(&sink), vec![101, 103, 106]);
        assert_eq!(scan.accumulator16(), 106);
        scan.send16(Event16::Finished);
        scan.send16(Event16::Value(10));
        assert_eq!(values(&sink), vec![101, 103, 106]);
        assert_eq!(sink.borrow().last(), Some(&Event16::Finished));
    }

    #[test]
    fn try_map_failure_terminates() {
        let sink = new_sink16();
        let mut map = TryMap16::new(
            |v| {
                if v < 0 {
                    Err(format!("negative {v}"))
                } else {
                    Ok(v * 10)
                }
            },
            sink.clone(),
        );
        map.send16(Event16::Value(1));
        map.send16(Event16::Value(-2));
        map.send16(Event16::Value(3));
        assert_eq!(
            sink.borrow().as_slice(),
            &[Event16::Value(10), Event16::Failed("negative -2".to_string())]
        );
        assert_eq!(map.dropped_after_failure16(), 1);
    }

    #[test]
    fn try_filter_throw_terminates() {
        let sink = new_sink16();
        let mut filter = TryFilter16::new(
            |v| {
                if v == 13 {
                    Err("unlucky".to_string())
                } else {
                    Ok(v % 2 == 0)
                }
            },
            sink.clone(),
        );
        for v in [1, 2, 3, 4, 13, 6] {
            filter.send16(Event16::Value(v));
        }
        assert_eq!(
            sink.borrow().as_slice(),
            &[
                Event16::Value(2),
                Event16::Value(4),
                Event16::Failed("unlucky".to_string())
            ]
        );
        assert_eq!(filter.passed16(), 2);
        assert_eq!(filter.filtered16(), 2);
    }

    #[test]
    fn remove_duplicates_consecutive_only() {
        let sink = new_sink16();
        let mut dedupe = RemoveDuplicates16::new(|a, b| a == b, sink.clone());
        for v in [1, 1, 2, 2, 2, 1, 3, 3] {
            dedupe.send16(Event16::Value(v));
        }
        assert_eq!(values(&sink), vec![1, 2, 1, 3]);
        assert_eq!(dedupe.dropped16(), 4);
    }

    #[test]
    fn remove_duplicates_custom_comparator() {
        let sink = new_sink16();
        // Same parity counts as a duplicate.
        let mut dedupe = RemoveDuplicates16::new(|a, b| a % 2 == b % 2, sink.clone());
        for v in [1, 3, 2, 4, 5] {
            dedupe.send16(Event16::Value(v));
        }
        assert_eq!(values(&sink), vec![1, 2, 5]);
    }

    #[test]
    fn collect_by_count_and_finish() {
        let batches: BatchSink16 = Rc::new(RefCell::new(Vec::new()));
        let events = new_sink16();
        let mut collect = Collect16::new(3, None, batches.clone(), events.clone());
        for v in 1..=7 {
            collect.send16(Event16::Value(v), 0);
        }
        assert_eq!(batches.borrow().as_slice(), &[vec![1, 2, 3], vec![4, 5, 6]]);
        assert_eq!(collect.pending16(), 1);
        collect.send16(Event16::Finished, 0);
        assert_eq!(batches.borrow().as_slice(), &[vec![1, 2, 3], vec![4, 5, 6], vec![7]]);
        assert_eq!(events.borrow().as_slice(), &[Event16::Finished]);
    }

    #[test]
    fn collect_by_window_and_failure_discards() {
        let batches: BatchSink16 = Rc::new(RefCell::new(Vec::new()));
        let events = new_sink16();
        let mut collect = Collect16::new(10, Some(100), batches.clone(), events.clone());
        collect.send16(Event16::Value(1), 0);
        collect.send16(Event16::Value(2), 50);
        assert!(!collect.tick16(99));
        assert!(collect.tick16(100));
        assert_eq!(batches.borrow().as_slice(), &[vec![1, 2]]);
        // A new batch opens its own window.
        collect.send16(Event16::Value(3), 150);
        assert!(!collect.tick16(200));
        collect.send16(Event16::Failed("boom".into()), 210);
        assert_eq!(batches.borrow().len(), 1, "failure discards the partial batch");
        assert_eq!(events.borrow().as_slice(), &[Event16::Failed("boom".to_string())]);
    }

    #[test]
    fn operators_compose_scan_then_dedupe() {
        // scan into a dedupe stage through a shared sink
        // chain: feed scan output events into dedupe.
        let middle = new_sink16();
        let mut scan = Scan16::new(0, |acc, v| acc + v, middle.clone());
        let out = new_sink16();
        let mut dedupe = RemoveDuplicates16::new(|a, b| a == b, out.clone());
        for v in [1, 0, 2, 0, 3] {
            scan.send16(Event16::Value(v));
        }
        let scanned: Vec<Event16> = middle.borrow().clone();
        for event in scanned {
            dedupe.send16(event);
        }
        assert_eq!(values(&out), vec![1, 3, 6]);
    }
}
