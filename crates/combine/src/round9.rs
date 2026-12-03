//! Combine round 9 (Milestone 96): `share(replay:)`
//! multicasting with reference-counted upstream
//! connection, `debounce` on the round 7 virtual
//! scheduler, and `zip` pairing. Round 4's multicast
//! subject replayed nothing and never disconnected;
//! this round's share keeps a bounded replay buffer
//! for late subscribers, connects upstream on the
//! first subscriber, disconnects when the last one
//! leaves, and reconnects (with a cleared buffer) on
//! the next. Each subscriber drains through its own
//! round 7 output gate, so demand is honored per
//! subscriber. Debounce emits the latest value after
//! a quiet interval and flushes on finish; zip pairs
//! values from two sources in arrival order, buffering
//! whichever side runs ahead.

use std::collections::VecDeque;

use crate::round4::{Demand4, Event4};
use crate::round7::{OutGate7, VirtualScheduler7};

// ---------------------------------------------------------------------
// share(replay:)
// ---------------------------------------------------------------------

/// One subscriber's view of a shared publisher: its
/// own output gate plus the events delivered so far.
pub struct SharedSubscriber9<T, E> {
    gate: OutGate7<T, E>,
    active: bool,
}

impl<T, E> SharedSubscriber9<T, E> {
    pub fn is_active9(&self) -> bool {
        self.active
    }

    pub fn buffered9(&self) -> usize {
        self.gate.buffered()
    }
}

/// `share(replay:)` over an event source the caller
/// feeds. The upstream is "connected" while at least
/// one subscriber is active; `upstream_events9` counts
/// events accepted while connected (events offered
/// while disconnected drop, the way a disconnected
/// multicast subject ignores its upstream). The
/// replay buffer holds the last `replay` values plus
/// the terminal event once seen; a late subscriber
/// receives the buffer through its gate before live
/// events. When the last subscriber leaves, the
/// upstream disconnects and the buffer clears; the
/// next subscriber reconnects fresh. A terminal event
/// disconnects permanently: later subscribers get the
/// buffered replay and the terminal event, and no
/// reconnect happens.
pub struct ShareReplay9<T: Clone, E: Clone> {
    replay: usize,
    buffer: VecDeque<T>,
    terminal: Option<Event4<T, E>>,
    subscribers: Vec<SharedSubscriber9<T, E>>,
    connected: bool,
    connections: u64,
    upstream_events: u64,
    replayed_values: u64,
}

impl<T: Clone, E: Clone> ShareReplay9<T, E> {
    pub fn new(replay: usize) -> Self {
        Self {
            replay,
            buffer: VecDeque::new(),
            terminal: None,
            subscribers: Vec::new(),
            connected: false,
            connections: 0,
            upstream_events: 0,
            replayed_values: 0,
        }
    }

    pub fn is_connected9(&self) -> bool {
        self.connected
    }

    pub fn connections9(&self) -> u64 {
        self.connections
    }

    pub fn upstream_events9(&self) -> u64 {
        self.upstream_events
    }

    pub fn replayed_values9(&self) -> u64 {
        self.replayed_values
    }

    pub fn active_subscribers9(&self) -> usize {
        self.subscribers.iter().filter(|s| s.active).count()
    }

    pub fn buffered_values9(&self) -> usize {
        self.buffer.len()
    }

    /// Add a subscriber; returns its id and the events
    /// deliverable immediately (the replay buffer and
    /// any terminal event, against zero initial
    /// demand: values wait in the gate until
    /// `request9`, the terminal event delivers once
    /// the values ahead of it have).
    pub fn subscribe9(&mut self) -> (usize, Vec<Event4<T, E>>) {
        if !self.connected && self.terminal.is_none() {
            self.connected = true;
            self.connections += 1;
        }
        let mut gate = OutGate7::new();
        let mut out = Vec::new();
        for value in &self.buffer {
            self.replayed_values += 1;
            out.extend(gate.emit(Event4::Value(value.clone())));
        }
        if let Some(terminal) = &self.terminal {
            out.extend(gate.emit(terminal.clone()));
        }
        self.subscribers.push(SharedSubscriber9 { gate, active: true });
        (self.subscribers.len() - 1, out)
    }

    /// Add demand for one subscriber; returns newly
    /// deliverable events.
    pub fn request9(&mut self, subscriber: usize, demand: Demand4) -> Vec<Event4<T, E>> {
        match self.subscribers.get_mut(subscriber) {
            Some(sub) if sub.active => sub.gate.request(demand),
            _ => Vec::new(),
        }
    }

    /// Cancel one subscriber. When the last active
    /// subscriber leaves a non-terminated share, the
    /// upstream disconnects and the replay buffer
    /// clears.
    pub fn cancel9(&mut self, subscriber: usize) {
        if let Some(sub) = self.subscribers.get_mut(subscriber) {
            sub.active = false;
        }
        if self.active_subscribers9() == 0 && self.terminal.is_none() {
            self.connected = false;
            self.buffer.clear();
        }
    }

    /// Feed one upstream event. While disconnected the
    /// event drops. Returns per-subscriber deliveries
    /// for subscribers with something deliverable.
    pub fn upstream9(&mut self, event: Event4<T, E>) -> Vec<(usize, Vec<Event4<T, E>>)> {
        if !self.connected || self.terminal.is_some() {
            return Vec::new();
        }
        self.upstream_events += 1;
        match &event {
            Event4::Value(value) => {
                if self.replay > 0 {
                    self.buffer.push_back(value.clone());
                    while self.buffer.len() > self.replay {
                        self.buffer.pop_front();
                    }
                }
            }
            _ => {
                self.terminal = Some(event.clone());
                self.connected = false;
            }
        }
        let mut deliveries = Vec::new();
        for (id, sub) in self.subscribers.iter_mut().enumerate() {
            if !sub.active {
                continue;
            }
            let out = sub.gate.emit(event.clone());
            if !out.is_empty() {
                deliveries.push((id, out));
            }
        }
        deliveries
    }
}

// ---------------------------------------------------------------------
// debounce
// ---------------------------------------------------------------------

/// Scheduler id of the pending debounced value.
const DEBOUNCE_ID9: u64 = 9;

/// `debounce`: each value restarts the quiet timer;
/// when `interval_ms` passes with no newer value, the
/// latest value emits. Finishing flushes a pending
/// value before the completion; a failure drops the
/// pending value and passes immediately. Output is
/// demand-gated through the round 7 gate.
pub struct Debounce9<T, E> {
    interval_ms: u64,
    scheduler: VirtualScheduler7,
    pending: Option<T>,
    gate: OutGate7<T, E>,
    emitted: u64,
    dropped: u64,
}

impl<T, E> Debounce9<T, E> {
    pub fn new(interval_ms: u64) -> Self {
        Self {
            interval_ms,
            scheduler: VirtualScheduler7::new(),
            pending: None,
            gate: OutGate7::new(),
            emitted: 0,
            dropped: 0,
        }
    }

    pub fn emitted9(&self) -> u64 {
        self.emitted
    }

    pub fn dropped9(&self) -> u64 {
        self.dropped
    }

    pub fn has_pending9(&self) -> bool {
        self.pending.is_some()
    }

    /// Feed one upstream event at the scheduler's
    /// current time.
    pub fn on_event9(&mut self, event: Event4<T, E>) -> Vec<Event4<T, E>> {
        match event {
            Event4::Value(value) => {
                if self.pending.replace(value).is_some() {
                    self.dropped += 1;
                }
                self.scheduler.cancel(DEBOUNCE_ID9);
                self.scheduler.schedule_after(DEBOUNCE_ID9, self.interval_ms);
                Vec::new()
            }
            Event4::Finished => {
                let mut out = Vec::new();
                if let Some(value) = self.pending.take() {
                    self.emitted += 1;
                    out.extend(self.gate.emit(Event4::Value(value)));
                }
                self.scheduler.cancel(DEBOUNCE_ID9);
                out.extend(self.gate.emit(Event4::Finished));
                out
            }
            Event4::Failure(error) => {
                if self.pending.take().is_some() {
                    self.dropped += 1;
                }
                self.scheduler.cancel(DEBOUNCE_ID9);
                self.gate.emit(Event4::Failure(error))
            }
        }
    }

    /// Advance the clock; a due timer emits the pending
    /// value.
    pub fn advance9(&mut self, to_ms: u64) -> Vec<Event4<T, E>> {
        let due = self.scheduler.advance(to_ms);
        let mut out = Vec::new();
        if due.contains(&DEBOUNCE_ID9) {
            if let Some(value) = self.pending.take() {
                self.emitted += 1;
                out.extend(self.gate.emit(Event4::Value(value)));
            }
        }
        out
    }

    pub fn request9(&mut self, demand: Demand4) -> Vec<Event4<T, E>> {
        self.gate.request(demand)
    }
}

// ---------------------------------------------------------------------
// zip
// ---------------------------------------------------------------------

/// `zip`: pairs the nth value of the left source with
/// the nth of the right. Whichever side runs ahead
/// buffers; a pair emits when both sides have a value
/// and downstream demand allows. The zip finishes when
/// either side finishes and its buffered values can no
/// longer pair (the other side's surplus drops); a
/// failure on either side fails the zip immediately.
pub struct Zip9<A, B, E> {
    left: VecDeque<A>,
    right: VecDeque<B>,
    left_finished: bool,
    right_finished: bool,
    gate: OutGate7<(A, B), E>,
    pairs: u64,
    dropped: u64,
}

impl<A, B, E> Zip9<A, B, E> {
    pub fn new() -> Self {
        Self {
            left: VecDeque::new(),
            right: VecDeque::new(),
            left_finished: false,
            right_finished: false,
            gate: OutGate7::new(),
            pairs: 0,
            dropped: 0,
        }
    }

    pub fn pairs9(&self) -> u64 {
        self.pairs
    }

    pub fn dropped9(&self) -> u64 {
        self.dropped
    }

    pub fn buffered9(&self) -> (usize, usize) {
        (self.left.len(), self.right.len())
    }

    pub fn on_left9(&mut self, event: Event4<A, E>) -> Vec<Event4<(A, B), E>> {
        match event {
            Event4::Value(value) => {
                self.left.push_back(value);
                self.drain_pairs9()
            }
            Event4::Finished => {
                self.left_finished = true;
                self.finish_if_done9()
            }
            Event4::Failure(error) => self.gate.emit(Event4::Failure(error)),
        }
    }

    pub fn on_right9(&mut self, event: Event4<B, E>) -> Vec<Event4<(A, B), E>> {
        match event {
            Event4::Value(value) => {
                self.right.push_back(value);
                self.drain_pairs9()
            }
            Event4::Finished => {
                self.right_finished = true;
                self.finish_if_done9()
            }
            Event4::Failure(error) => self.gate.emit(Event4::Failure(error)),
        }
    }

    pub fn request9(&mut self, demand: Demand4) -> Vec<Event4<(A, B), E>> {
        self.gate.request(demand)
    }

    fn drain_pairs9(&mut self) -> Vec<Event4<(A, B), E>> {
        let mut out = Vec::new();
        while !self.left.is_empty() && !self.right.is_empty() {
            let a = self.left.pop_front().unwrap();
            let b = self.right.pop_front().unwrap();
            self.pairs += 1;
            out.extend(self.gate.emit(Event4::Value((a, b))));
        }
        out.extend(self.finish_if_done9());
        out
    }

    fn finish_if_done9(&mut self) -> Vec<Event4<(A, B), E>> {
        let left_done = self.left_finished && self.left.is_empty();
        let right_done = self.right_finished && self.right.is_empty();
        if (left_done || right_done) && !self.gate.is_terminated() {
            self.dropped += (self.left.len() + self.right.len()) as u64;
            self.left.clear();
            self.right.clear();
            return self.gate.emit(Event4::Finished);
        }
        Vec::new()
    }
}

impl<A, B, E> Default for Zip9<A, B, E> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values<T, E>(events: Vec<Event4<T, E>>) -> Vec<T> {
        events.into_iter().filter_map(|e| e.value()).collect()
    }

    #[test]
    fn share_connects_once_and_replays() {
        let mut share: ShareReplay9<i32, String> = ShareReplay9::new(2);
        // Disconnected: upstream events drop.
        assert!(share.upstream9(Event4::Value(0)).is_empty());
        assert_eq!(share.upstream_events9(), 0);
        let (a, _) = share.subscribe9();
        assert!(share.is_connected9());
        assert_eq!(share.connections9(), 1);
        share.request9(a, Demand4::unlimited());
        let deliveries = share.upstream9(Event4::Value(1));
        assert_eq!(values(deliveries[0].1.clone()), vec![1]);
        share.upstream9(Event4::Value(2));
        share.upstream9(Event4::Value(3));
        // Buffer holds the last two.
        assert_eq!(share.buffered_values9(), 2);
        // A second subscriber does not reconnect and
        // gets the replay through its gate.
        let (b, _) = share.subscribe9();
        assert_eq!(share.connections9(), 1);
        let replayed = share.request9(b, Demand4::unlimited());
        assert_eq!(values(replayed), vec![2, 3]);
        assert_eq!(share.replayed_values9(), 2);
        // Live events reach both.
        let deliveries = share.upstream9(Event4::Value(4));
        assert_eq!(deliveries.len(), 2);
    }

    #[test]
    fn share_disconnect_clears_and_reconnects() {
        let mut share: ShareReplay9<i32, String> = ShareReplay9::new(3);
        let (a, _) = share.subscribe9();
        share.request9(a, Demand4::unlimited());
        share.upstream9(Event4::Value(1));
        share.cancel9(a);
        assert!(!share.is_connected9());
        assert_eq!(share.buffered_values9(), 0);
        // Reconnect: fresh connection, no replay.
        let (b, _) = share.subscribe9();
        assert_eq!(share.connections9(), 2);
        assert!(share.request9(b, Demand4::unlimited()).is_empty());
        share.upstream9(Event4::Value(9));
        let deliveries = share.upstream9(Event4::Finished);
        assert_eq!(deliveries.len(), 1);
        assert!(matches!(deliveries[0].1[0], Event4::Finished));
        // Terminal is permanent: late subscribers get
        // replay plus finish, no new connection.
        let (c, _) = share.subscribe9();
        assert_eq!(share.connections9(), 2);
        let late = share.request9(c, Demand4::unlimited());
        assert_eq!(late.len(), 2);
        assert_eq!(late[0].clone().value(), Some(9));
        assert!(matches!(late[1], Event4::Finished));
    }

    #[test]
    fn share_demand_is_per_subscriber() {
        let mut share: ShareReplay9<i32, String> = ShareReplay9::new(0);
        let (a, _) = share.subscribe9();
        let (b, _) = share.subscribe9();
        share.request9(a, Demand4::max(1));
        let deliveries = share.upstream9(Event4::Value(1));
        // Only a had demand.
        assert_eq!(deliveries.len(), 1);
        assert_eq!(deliveries[0].0, a);
        let deliveries = share.upstream9(Event4::Value(2));
        assert!(deliveries.is_empty());
        // b's gate buffered both values.
        assert_eq!(values(share.request9(b, Demand4::unlimited())), vec![1, 2]);
        assert_eq!(share.active_subscribers9(), 2);
    }

    #[test]
    fn debounce_emits_after_quiet() {
        let mut debounce: Debounce9<i32, String> = Debounce9::new(100);
        debounce.request9(Demand4::unlimited());
        assert!(debounce.on_event9(Event4::Value(1)).is_empty());
        assert!(debounce.advance9(50).is_empty());
        // A newer value restarts the timer and drops 1.
        debounce.on_event9(Event4::Value(2));
        assert_eq!(debounce.dropped9(), 1);
        assert!(debounce.advance9(149).is_empty());
        assert_eq!(values(debounce.advance9(150)), vec![2]);
        assert_eq!(debounce.emitted9(), 1);
        assert!(!debounce.has_pending9());
    }

    #[test]
    fn debounce_finish_flushes_failure_drops() {
        let mut debounce: Debounce9<i32, String> = Debounce9::new(100);
        debounce.request9(Demand4::unlimited());
        debounce.on_event9(Event4::Value(5));
        let out = debounce.on_event9(Event4::Finished);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].clone().value(), Some(5));
        assert!(matches!(out[1], Event4::Finished));

        let mut failing: Debounce9<i32, String> = Debounce9::new(100);
        failing.request9(Demand4::unlimited());
        failing.on_event9(Event4::Value(5));
        let out = failing.on_event9(Event4::Failure("boom".to_string()));
        assert_eq!(out.len(), 1);
        assert!(matches!(out[0], Event4::Failure(_)));
        assert_eq!(failing.dropped9(), 1);
        assert_eq!(failing.emitted9(), 0);
    }

    #[test]
    fn zip_pairs_in_order() {
        let mut zip: Zip9<i32, &'static str, String> = Zip9::new();
        zip.request9(Demand4::unlimited());
        assert!(zip.on_left9(Event4::Value(1)).is_empty());
        assert!(zip.on_left9(Event4::Value(2)).is_empty());
        assert_eq!(zip.buffered9(), (2, 0));
        let out = zip.on_right9(Event4::Value("a"));
        assert_eq!(values(out), vec![(1, "a")]);
        let out = zip.on_right9(Event4::Value("b"));
        assert_eq!(values(out), vec![(2, "b")]);
        assert_eq!(zip.pairs9(), 2);
    }

    #[test]
    fn zip_finishes_when_a_side_exhausts() {
        let mut zip: Zip9<i32, i32, String> = Zip9::new();
        zip.request9(Demand4::unlimited());
        zip.on_left9(Event4::Value(1));
        zip.on_left9(Event4::Value(2));
        zip.on_right9(Event4::Value(10));
        // Left finishes with one unpaired value; the
        // pair for (2, ?) can still form, so no finish
        // yet.
        assert!(zip.on_left9(Event4::Finished).is_empty());
        let out = zip.on_right9(Event4::Value(20));
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].clone().value(), Some((2, 20)));
        assert!(matches!(out[1], Event4::Finished));
        // Surplus on the other side drops at finish.
        let mut zip2: Zip9<i32, i32, String> = Zip9::new();
        zip2.request9(Demand4::unlimited());
        zip2.on_right9(Event4::Value(1));
        zip2.on_right9(Event4::Value(2));
        let out = zip2.on_left9(Event4::Finished);
        assert_eq!(out.len(), 1);
        assert!(matches!(out[0], Event4::Finished));
        assert_eq!(zip2.dropped9(), 2);
    }

    #[test]
    fn zip_failure_passes_immediately() {
        let mut zip: Zip9<i32, i32, String> = Zip9::new();
        zip.request9(Demand4::unlimited());
        zip.on_left9(Event4::Value(1));
        let out = zip.on_right9(Event4::Failure("nope".to_string()));
        assert_eq!(out.len(), 1);
        assert!(matches!(out[0], Event4::Failure(_)));
        assert_eq!(zip.pairs9(), 0);
    }
}
