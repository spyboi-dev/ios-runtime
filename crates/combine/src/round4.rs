//! Combine round 4 (Milestone 76): demand accounting with a
//! backpressure gate, event-carrying publishers with explicit
//! failure and completion, multicast connect/disconnect, and a
//! tolerance-coalescing timer on the caller-driven clock.
//!
//! The base model in this crate is value-only: `AnyPublisher<T>`
//! delivers `T` and has no failure channel. Round 4 adds the
//! event channel beside it instead of changing the base types:
//! `Event4<T, E>` carries a value, a finished completion, or a
//! failure, and `EventPublisher4` operators (`catch4`,
//! `replace_error4`, `retry4`) act on that channel the way
//! Combine's `catch`, `replaceError`, and `retry` act on
//! `Subscribers.Completion`. `Demand4` mirrors
//! `Subscribers.Demand`: `.none`, `.max(n)`, and `.unlimited`
//! with the same saturating arithmetic, and `DemandGate4` is a
//! subscriber that never delivers more than the outstanding
//! demand, buffering the rest.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::{AnyCancellable, AnyPublisher, PassthroughSubject};

/// `Subscribers.Demand`: how many more values a subscriber is
/// willing to receive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Demand4 {
    None,
    Max(u64),
    Unlimited,
}

impl Demand4 {
    pub fn none() -> Demand4 {
        Demand4::None
    }

    pub fn max(n: u64) -> Demand4 {
        if n == 0 {
            Demand4::None
        } else {
            Demand4::Max(n)
        }
    }

    pub fn unlimited() -> Demand4 {
        Demand4::Unlimited
    }

    /// Adding demand saturates; unlimited absorbs everything.
    pub fn add(self, other: Demand4) -> Demand4 {
        match (self, other) {
            (Demand4::Unlimited, _) | (_, Demand4::Unlimited) => Demand4::Unlimited,
            (Demand4::None, d) => d,
            (d, Demand4::None) => d,
            (Demand4::Max(a), Demand4::Max(b)) => Demand4::Max(a.saturating_add(b)),
        }
    }

    /// Demand left after `delivered` values went downstream.
    /// Unlimited demand never runs out.
    pub fn subtract(self, delivered: u64) -> Demand4 {
        match self {
            Demand4::Unlimited => Demand4::Unlimited,
            Demand4::None => Demand4::None,
            Demand4::Max(n) => Demand4::max(n.saturating_sub(delivered)),
        }
    }

    /// True when `n` more values may be delivered right now.
    pub fn allows(self, n: u64) -> bool {
        match self {
            Demand4::Unlimited => true,
            Demand4::None => n == 0,
            Demand4::Max(m) => n <= m,
        }
    }

    pub fn is_none(self) -> bool {
        matches!(self, Demand4::None)
    }

    pub fn is_unlimited(self) -> bool {
        matches!(self, Demand4::Unlimited)
    }

    /// Finite remaining demand; `None` means unlimited.
    pub fn remaining(self) -> Option<u64> {
        match self {
            Demand4::Unlimited => None,
            Demand4::None => Some(0),
            Demand4::Max(n) => Some(n),
        }
    }
}

/// One event on a failure-carrying stream: a value, a finished
/// completion, or a failure. After a terminal event
/// (`Finished` or `Failure`) the stream is over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event4<T, E> {
    Value(T),
    Finished,
    Failure(E),
}

impl<T, E> Event4<T, E> {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Event4::Finished | Event4::Failure(_))
    }

    pub fn value(self) -> Option<T> {
        match self {
            Event4::Value(v) => Some(v),
            _ => None,
        }
    }
}

type EventSink4<T, E> = Arc<dyn Fn(Event4<T, E>) + Send + Sync>;

/// A publisher of `Event4<T, E>`, the failure-carrying sibling
/// of `AnyPublisher<T>`. Subscribing returns a cancellable.
#[derive(Clone)]
pub struct EventPublisher4<T, E> {
    subscribe: Arc<dyn Fn(EventSink4<T, E>) -> AnyCancellable + Send + Sync>,
}

impl<T: Clone + Send + Sync + 'static, E: Clone + Send + Sync + 'static> EventPublisher4<T, E> {
    pub fn new<F>(subscribe: F) -> EventPublisher4<T, E>
    where
        F: Fn(EventSink4<T, E>) -> AnyCancellable + Send + Sync + 'static,
    {
        EventPublisher4 {
            subscribe: Arc::new(subscribe),
        }
    }

    /// A publisher that sends `values` then finishes, on
    /// subscribe.
    pub fn sequence(values: Vec<T>) -> EventPublisher4<T, E> {
        EventPublisher4::new(move |sink| {
            for v in &values {
                sink(Event4::Value(v.clone()));
            }
            sink(Event4::Finished);
            AnyCancellable::new()
        })
    }

    /// A publisher that fails immediately on subscribe.
    pub fn fail(error: E) -> EventPublisher4<T, E> {
        EventPublisher4::new(move |sink| {
            sink(Event4::Failure(error.clone()));
            AnyCancellable::new()
        })
    }

    pub fn sink<F>(&self, receive: F) -> AnyCancellable
    where
        F: Fn(Event4<T, E>) + Send + Sync + 'static,
    {
        (self.subscribe)(Arc::new(receive))
    }

    /// Transform values; terminal events pass through untouched.
    pub fn map_value<U, F>(&self, transform: F) -> EventPublisher4<U, E>
    where
        U: Clone + Send + Sync + 'static,
        F: Fn(T) -> U + Clone + Send + Sync + 'static,
    {
        let upstream = self.clone();
        EventPublisher4::new(move |sink| {
            let transform = transform.clone();
            upstream.sink(move |event| match event {
                Event4::Value(v) => sink(Event4::Value(transform(v))),
                Event4::Finished => sink(Event4::Finished),
                Event4::Failure(e) => sink(Event4::Failure(e)),
            })
        })
    }

    /// `catch`: on failure, switch to the publisher the handler
    /// returns for that error and forward its events. A finished
    /// completion passes through; the handler never runs.
    pub fn catch4<F>(&self, handler: F) -> EventPublisher4<T, E>
    where
        F: Fn(E) -> EventPublisher4<T, E> + Clone + Send + Sync + 'static,
    {
        let upstream = self.clone();
        EventPublisher4::new(move |sink| {
            let handler = handler.clone();
            let fallback: Arc<Mutex<Option<AnyCancellable>>> = Arc::new(Mutex::new(None));
            let fallback_slot = fallback.clone();
            let sink_events = sink.clone();
            let upstream_cancel = upstream.sink(move |event| match event {
                Event4::Failure(e) => {
                    let sink_fb = sink_events.clone();
                    let cancel = handler(e).sink(move |ev| sink_fb(ev));
                    *fallback_slot.lock().unwrap() = Some(cancel);
                }
                other => sink_events(other),
            });
            AnyCancellable::with_cancel(move || {
                upstream_cancel.cancel();
                if let Some(c) = fallback.lock().unwrap().take() {
                    c.cancel();
                }
            })
        })
    }

    /// `replaceError(with:)`: a failure becomes one last value
    /// followed by a finished completion.
    pub fn replace_error4(&self, replacement: T) -> EventPublisher4<T, E> {
        let upstream = self.clone();
        EventPublisher4::new(move |sink| {
            let replacement = replacement.clone();
            upstream.sink(move |event| match event {
                Event4::Failure(_) => {
                    sink(Event4::Value(replacement.clone()));
                    sink(Event4::Finished);
                }
                other => sink(other),
            })
        })
    }
}

/// `retry`: resubscribe to a fresh publisher from `factory`
/// after a failure, up to `max_attempts` total attempts. Values
/// from failed attempts are forwarded as they arrive; the last
/// failure is delivered when attempts run out. A finished
/// completion ends the stream without retrying.
pub fn retry4<T, E, F>(factory: F, max_attempts: usize) -> EventPublisher4<T, E>
where
    T: Clone + Send + Sync + 'static,
    E: Clone + Send + Sync + 'static,
    F: Fn() -> EventPublisher4<T, E> + Clone + Send + Sync + 'static,
{
    fn attempt<T, E, F>(
        factory: F,
        sink: EventSink4<T, E>,
        attempts_left: Arc<Mutex<usize>>,
        current: Arc<Mutex<Option<AnyCancellable>>>,
    ) where
        T: Clone + Send + Sync + 'static,
        E: Clone + Send + Sync + 'static,
        F: Fn() -> EventPublisher4<T, E> + Clone + Send + Sync + 'static,
    {
        let publisher = factory();
        let current_slot = current.clone();
        let cancel = publisher.sink(move |event| match event {
            Event4::Failure(e) => {
                let retry = {
                    let mut left = attempts_left.lock().unwrap();
                    if *left > 1 {
                        *left -= 1;
                        true
                    } else {
                        false
                    }
                };
                if retry {
                    attempt(
                        factory.clone(),
                        sink.clone(),
                        attempts_left.clone(),
                        current_slot.clone(),
                    );
                } else {
                    sink(Event4::Failure(e));
                }
            }
            other => sink(other),
        });
        *current.lock().unwrap() = Some(cancel);
    }

    EventPublisher4::new(move |sink| {
        let attempts_left = Arc::new(Mutex::new(max_attempts.max(1)));
        let current: Arc<Mutex<Option<AnyCancellable>>> = Arc::new(Mutex::new(None));
        attempt(factory.clone(), sink, attempts_left, current.clone());
        AnyCancellable::with_cancel(move || {
            if let Some(c) = current.lock().unwrap().take() {
                c.cancel();
            }
        })
    })
}

struct EventSubjectInner4<T, E> {
    subscribers: Vec<(u64, EventSink4<T, E>)>,
    next_id: u64,
    terminal: Option<Event4<T, E>>,
    sent_values: u64,
    dropped_after_terminal: u64,
}

/// A subject on the event channel. Values sent after a terminal
/// event are dropped and counted; a subscriber that arrives
/// after the terminal event receives that event immediately
/// and nothing else, matching Combine's subject completion
/// semantics.
pub struct EventSubject4<T, E> {
    inner: Arc<Mutex<EventSubjectInner4<T, E>>>,
}

impl<T: Clone + Send + Sync + 'static, E: Clone + Send + Sync + 'static> EventSubject4<T, E> {
    pub fn new() -> EventSubject4<T, E> {
        EventSubject4 {
            inner: Arc::new(Mutex::new(EventSubjectInner4 {
                subscribers: Vec::new(),
                next_id: 0,
                terminal: None,
                sent_values: 0,
                dropped_after_terminal: 0,
            })),
        }
    }

    pub fn send(&self, value: T) -> bool {
        let sinks: Vec<EventSink4<T, E>> = {
            let mut inner = self.inner.lock().unwrap();
            if inner.terminal.is_some() {
                inner.dropped_after_terminal += 1;
                return false;
            }
            inner.sent_values += 1;
            inner.subscribers.iter().map(|(_, s)| s.clone()).collect()
        };
        for sink in sinks {
            sink(Event4::Value(value.clone()));
        }
        true
    }

    /// Send a terminal event. A `Value` here is rejected; a
    /// second terminal event is dropped and counted.
    pub fn send_completion(&self, event: Event4<T, E>) -> bool {
        if matches!(event, Event4::Value(_)) {
            return false;
        }
        let sinks: Vec<EventSink4<T, E>> = {
            let mut inner = self.inner.lock().unwrap();
            if inner.terminal.is_some() {
                inner.dropped_after_terminal += 1;
                return false;
            }
            inner.terminal = Some(event.clone());
            inner.subscribers.iter().map(|(_, s)| s.clone()).collect()
        };
        for sink in sinks {
            sink(event.clone());
        }
        true
    }

    fn subscribe_sink(&self, sink: EventSink4<T, E>) -> AnyCancellable {
        let terminal = self.inner.lock().unwrap().terminal.clone();
        if let Some(event) = terminal {
            sink(event);
            return AnyCancellable::new();
        }
        let id = {
            let mut inner = self.inner.lock().unwrap();
            let id = inner.next_id;
            inner.next_id += 1;
            inner.subscribers.push((id, sink));
            id
        };
        let inner = self.inner.clone();
        AnyCancellable::with_cancel(move || {
            inner
                .lock()
                .unwrap()
                .subscribers
                .retain(|(sid, _)| *sid != id);
        })
    }

    pub fn sink<F>(&self, receive: F) -> AnyCancellable
    where
        F: Fn(Event4<T, E>) + Send + Sync + 'static,
    {
        self.subscribe_sink(Arc::new(receive))
    }

    pub fn publisher(&self) -> EventPublisher4<T, E> {
        let subject = EventSubject4 {
            inner: self.inner.clone(),
        };
        EventPublisher4::new(move |sink| subject.subscribe_sink(sink))
    }

    pub fn is_terminated(&self) -> bool {
        self.inner.lock().unwrap().terminal.is_some()
    }

    pub fn sent_values(&self) -> u64 {
        self.inner.lock().unwrap().sent_values
    }

    pub fn dropped_after_terminal(&self) -> u64 {
        self.inner.lock().unwrap().dropped_after_terminal
    }

    pub fn subscriber_count(&self) -> usize {
        self.inner.lock().unwrap().subscribers.len()
    }
}

impl<T: Clone + Send + Sync + 'static, E: Clone + Send + Sync + 'static> Default for EventSubject4<T, E> {
    fn default() -> Self {
        Self::new()
    }
}

struct GateInner4<T> {
    buffer: VecDeque<T>,
    demand: Demand4,
    subscribers: Vec<(u64, Arc<dyn Fn(T) + Send + Sync>)>,
    next_id: u64,
    received: u64,
    delivered: u64,
    peak_buffered: usize,
}

/// A demand-driven gate between a push-style source and its
/// subscribers. The gate subscribes to the source at once and
/// buffers what arrives; values move downstream only against
/// outstanding demand added with `request`. This is the
/// backpressure contract Combine publishers honor: never send
/// more than the subscriber asked for.
pub struct DemandGate4<T> {
    inner: Arc<Mutex<GateInner4<T>>>,
    _upstream: AnyCancellable,
}

impl<T: Clone + Send + 'static> DemandGate4<T> {
    pub fn new(source: AnyPublisher<T>) -> DemandGate4<T> {
        let inner = Arc::new(Mutex::new(GateInner4 {
            buffer: VecDeque::new(),
            demand: Demand4::None,
            subscribers: Vec::new(),
            next_id: 0,
            received: 0,
            delivered: 0,
            peak_buffered: 0,
        }));
        let gate = DemandGate4 {
            inner: inner.clone(),
            _upstream: AnyCancellable::new(),
        };
        let upstream = source.sink(move |value| {
            {
                let mut state = inner.lock().unwrap();
                state.received += 1;
                state.buffer.push_back(value);
                if state.buffer.len() > state.peak_buffered {
                    state.peak_buffered = state.buffer.len();
                }
            }
            DemandGate4::drain(&inner);
        });
        DemandGate4 {
            inner: gate.inner,
            _upstream: upstream,
        }
    }

    /// Deliver buffered values while demand allows, one at a
    /// time so a subscriber that requests more demand from
    /// inside its callback cannot deadlock the gate. Returns
    /// how many values went out.
    fn drain(inner: &Arc<Mutex<GateInner4<T>>>) -> usize {
        let mut sent = 0;
        loop {
            let next = {
                let mut state = inner.lock().unwrap();
                if !state.demand.allows(1) {
                    None
                } else {
                    state.buffer.pop_front().map(|value| {
                        state.demand = state.demand.subtract(1);
                        state.delivered += 1;
                        let sinks: Vec<Arc<dyn Fn(T) + Send + Sync>> =
                            state.subscribers.iter().map(|(_, s)| s.clone()).collect();
                        (value, sinks)
                    })
                }
            };
            let Some((value, sinks)) = next else {
                break;
            };
            sent += 1;
            for sink in sinks {
                sink(value.clone());
            }
        }
        sent
    }

    pub fn sink<F>(&self, receive: F) -> AnyCancellable
    where
        F: Fn(T) + Send + Sync + 'static,
    {
        let id = {
            let mut state = self.inner.lock().unwrap();
            let id = state.next_id;
            state.next_id += 1;
            state.subscribers.push((id, Arc::new(receive)));
            id
        };
        Self::drain(&self.inner);
        let inner = self.inner.clone();
        AnyCancellable::with_cancel(move || {
            inner
                .lock()
                .unwrap()
                .subscribers
                .retain(|(sid, _)| *sid != id);
        })
    }

    /// Add demand and deliver what it covers. Returns how many
    /// values this request released.
    pub fn request(&self, demand: Demand4) -> usize {
        {
            let mut state = self.inner.lock().unwrap();
            state.demand = state.demand.add(demand);
        }
        Self::drain(&self.inner)
    }

    pub fn buffered_count(&self) -> usize {
        self.inner.lock().unwrap().buffer.len()
    }

    pub fn received_count(&self) -> u64 {
        self.inner.lock().unwrap().received
    }

    pub fn delivered_count(&self) -> u64 {
        self.inner.lock().unwrap().delivered
    }

    pub fn peak_buffered(&self) -> usize {
        self.inner.lock().unwrap().peak_buffered
    }

    pub fn outstanding_demand(&self) -> Demand4 {
        self.inner.lock().unwrap().demand
    }
}

/// A connectable publisher: subscribers attach to an internal
/// subject, and the upstream source is subscribed only while
/// connected. `connect` starts the flow, `disconnect` cancels
/// the upstream subscription, and a later `connect` subscribes
/// again, matching `Publishers.Multicast` with `autoconnect`
/// left manual.
pub struct Multicast4<T: Clone + Send + 'static> {
    source: AnyPublisher<T>,
    subject: PassthroughSubject<T>,
    upstream: Mutex<Option<AnyCancellable>>,
    connections: AtomicU64,
}

impl<T: Clone + Send + 'static> Multicast4<T> {
    pub fn new(source: AnyPublisher<T>) -> Multicast4<T> {
        Multicast4 {
            source,
            subject: PassthroughSubject::new(),
            upstream: Mutex::new(None),
            connections: AtomicU64::new(0),
        }
    }

    /// Subscribe to the source. Returns false when already
    /// connected; the existing connection is left alone.
    pub fn connect(&self) -> bool {
        let mut upstream = self.upstream.lock().unwrap();
        if upstream.is_some() {
            return false;
        }
        let subject = self.subject.clone();
        let cancel = self.source.sink(move |value| subject.send(value));
        *upstream = Some(cancel);
        self.connections.fetch_add(1, Ordering::SeqCst);
        true
    }

    /// Cancel the upstream subscription. Subscribers stay
    /// attached and will receive values again on reconnect.
    /// Returns false when not connected.
    pub fn disconnect(&self) -> bool {
        match self.upstream.lock().unwrap().take() {
            Some(cancel) => {
                cancel.cancel();
                true
            }
            None => false,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.upstream.lock().unwrap().is_some()
    }

    pub fn connection_count(&self) -> u64 {
        self.connections.load(Ordering::SeqCst)
    }

    pub fn sink<F>(&self, receive: F) -> AnyCancellable
    where
        F: Fn(T) + Send + Sync + 'static,
    {
        self.subject.sink(receive)
    }

    pub fn publisher(&self) -> AnyPublisher<T> {
        self.subject.erase_to_any_publisher()
    }
}

/// One timer emission after tolerance coalescing: `index` is
/// the tick that fired, `coalesced` counts earlier due ticks
/// folded into this emission, `scheduled_ms` is the tick's
/// deadline, `delivered_ms` the clock time it went out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimerTick4 {
    pub index: u64,
    pub coalesced: u64,
    pub scheduled_ms: u64,
    pub delivered_ms: u64,
}

/// A timer publisher with tolerance, on the caller-driven
/// clock. Ticks fall due every `interval_ms`; when the clock
/// jumps past several deadlines, due ticks whose deadlines sit
/// within one `tolerance_ms` window coalesce into a single
/// emission, the way a tolerant `Timer.publish` lets the
/// system batch wakeups. With zero tolerance every due tick
/// emits on its own.
pub struct TimerTolerance4 {
    subject: PassthroughSubject<TimerTick4>,
    interval_ms: u64,
    tolerance_ms: u64,
    now_ms: u64,
    next_deadline_ms: u64,
    next_index: u64,
    emitted: u64,
    coalesced: u64,
}

impl TimerTolerance4 {
    pub fn new(interval_ms: u64, tolerance_ms: u64) -> TimerTolerance4 {
        let interval_ms = interval_ms.max(1);
        TimerTolerance4 {
            subject: PassthroughSubject::new(),
            interval_ms,
            tolerance_ms,
            now_ms: 0,
            next_deadline_ms: interval_ms,
            next_index: 1,
            emitted: 0,
            coalesced: 0,
        }
    }

    /// Move the clock forward and emit the ticks that fell due,
    /// coalesced by tolerance windows. Returns the emissions.
    pub fn advance(&mut self, ms: u64) -> Vec<TimerTick4> {
        self.now_ms = self.now_ms.saturating_add(ms);
        let mut due: Vec<(u64, u64)> = Vec::new();
        while self.next_deadline_ms <= self.now_ms {
            due.push((self.next_index, self.next_deadline_ms));
            self.next_index += 1;
            self.next_deadline_ms = self.next_deadline_ms.saturating_add(self.interval_ms);
        }
        let mut emissions = Vec::new();
        let mut i = 0;
        while i < due.len() {
            let window_start = due[i].1;
            let mut j = i;
            while j + 1 < due.len() && due[j + 1].1 - window_start <= self.tolerance_ms {
                j += 1;
            }
            let (index, scheduled_ms) = due[j];
            let folded = (j - i) as u64;
            let tick = TimerTick4 {
                index,
                coalesced: folded,
                scheduled_ms,
                delivered_ms: self.now_ms,
            };
            self.coalesced += folded;
            self.emitted += 1;
            self.subject.send(tick);
            emissions.push(tick);
            i = j + 1;
        }
        emissions
    }

    pub fn sink<F>(&self, receive: F) -> AnyCancellable
    where
        F: Fn(TimerTick4) + Send + Sync + 'static,
    {
        self.subject.sink(receive)
    }

    pub fn publisher(&self) -> AnyPublisher<TimerTick4> {
        self.subject.erase_to_any_publisher()
    }

    pub fn now_ms(&self) -> u64 {
        self.now_ms
    }

    pub fn next_deadline_ms(&self) -> u64 {
        self.next_deadline_ms
    }

    pub fn emitted_count(&self) -> u64 {
        self.emitted
    }

    pub fn coalesced_count(&self) -> u64 {
        self.coalesced
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CurrentValueSubject;

    fn collector<T: Clone + Send + 'static>() -> (Arc<Mutex<Vec<T>>>, impl Fn(T) + Send + Sync) {
        let seen: Arc<Mutex<Vec<T>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_sink = seen.clone();
        (seen, move |v| seen_sink.lock().unwrap().push(v))
    }

    #[test]
    fn demand_arithmetic_saturates_and_absorbs() {
        assert_eq!(Demand4::max(0), Demand4::None);
        assert_eq!(Demand4::max(3).add(Demand4::max(4)), Demand4::max(7));
        assert_eq!(Demand4::None.add(Demand4::max(2)), Demand4::max(2));
        assert_eq!(
            Demand4::max(u64::MAX).add(Demand4::max(1)),
            Demand4::max(u64::MAX)
        );
        assert_eq!(Demand4::max(3).add(Demand4::unlimited()), Demand4::Unlimited);
        assert_eq!(Demand4::max(5).subtract(2), Demand4::max(3));
        assert_eq!(Demand4::max(5).subtract(9), Demand4::None);
        assert_eq!(Demand4::unlimited().subtract(100), Demand4::Unlimited);
        assert!(Demand4::max(2).allows(2));
        assert!(!Demand4::max(2).allows(3));
        assert!(Demand4::unlimited().allows(u64::MAX));
        assert_eq!(Demand4::unlimited().remaining(), None);
        assert_eq!(Demand4::None.remaining(), Some(0));
    }

    #[test]
    fn gate_buffers_until_demand_arrives() {
        let subject = PassthroughSubject::<i32>::new();
        let gate = DemandGate4::new(subject.erase_to_any_publisher());
        let (seen, sink) = collector::<i32>();
        let _c = gate.sink(sink);
        for v in 1..=5 {
            subject.send(v);
        }
        assert_eq!(gate.delivered_count(), 0);
        assert_eq!(gate.buffered_count(), 5);
        assert_eq!(gate.peak_buffered(), 5);
        assert_eq!(gate.request(Demand4::max(2)), 2);
        assert_eq!(*seen.lock().unwrap(), vec![1, 2]);
        assert_eq!(gate.outstanding_demand(), Demand4::None);
        subject.send(6);
        assert_eq!(gate.delivered_count(), 2);
        assert_eq!(gate.request(Demand4::max(10)), 4);
        assert_eq!(*seen.lock().unwrap(), vec![1, 2, 3, 4, 5, 6]);
        assert_eq!(gate.outstanding_demand(), Demand4::max(6));
        assert_eq!(gate.received_count(), 6);
    }

    #[test]
    fn gate_unlimited_demand_drains_everything() {
        let subject = CurrentValueSubject::new(10);
        let gate = DemandGate4::new(subject.erase_to_any_publisher());
        let (seen, sink) = collector::<i32>();
        let _c = gate.sink(sink);
        assert_eq!(gate.request(Demand4::unlimited()), 1);
        subject.send(11);
        subject.send(12);
        assert_eq!(*seen.lock().unwrap(), vec![10, 11, 12]);
        assert_eq!(gate.buffered_count(), 0);
        assert!(gate.outstanding_demand().is_unlimited());
    }

    #[test]
    fn event_subject_terminal_semantics() {
        let subject = EventSubject4::<i32, String>::new();
        let (seen, sink) = collector::<Event4<i32, String>>();
        let _c = subject.sink(sink);
        assert!(subject.send(1));
        assert!(subject.send(2));
        assert!(subject.send_completion(Event4::Failure("boom".to_string())));
        assert!(!subject.send(3));
        assert!(!subject.send_completion(Event4::Finished));
        assert_eq!(subject.dropped_after_terminal(), 2);
        assert_eq!(subject.sent_values(), 2);
        assert_eq!(
            *seen.lock().unwrap(),
            vec![
                Event4::Value(1),
                Event4::Value(2),
                Event4::Failure("boom".to_string())
            ]
        );
        // A late subscriber gets the terminal event at once.
        let (late, late_sink) = collector::<Event4<i32, String>>();
        let _c2 = subject.sink(late_sink);
        assert_eq!(*late.lock().unwrap(), vec![Event4::Failure("boom".to_string())]);
        assert_eq!(subject.subscriber_count(), 1);
    }

    #[test]
    fn catch_switches_to_fallback_on_failure() {
        let subject = EventSubject4::<i32, String>::new();
        let caught = subject.publisher().catch4(|e| {
            assert_eq!(e, "bad");
            EventPublisher4::sequence(vec![99])
        });
        let (seen, sink) = collector::<Event4<i32, String>>();
        let _c = caught.sink(sink);
        subject.send(1);
        subject.send_completion(Event4::Failure("bad".to_string()));
        assert_eq!(
            *seen.lock().unwrap(),
            vec![Event4::Value(1), Event4::Value(99), Event4::Finished]
        );
    }

    #[test]
    fn replace_error_emits_value_then_finished() {
        let failing = EventPublisher4::<i32, String>::fail("nope".to_string());
        let replaced = failing.replace_error4(7);
        let (seen, sink) = collector::<Event4<i32, String>>();
        let _c = replaced.sink(sink);
        assert_eq!(*seen.lock().unwrap(), vec![Event4::Value(7), Event4::Finished]);
    }

    #[test]
    fn retry_resubscribes_until_success() {
        let attempts = Arc::new(Mutex::new(0usize));
        let attempts_factory = attempts.clone();
        let publisher = retry4(
            move || {
                let mut n = attempts_factory.lock().unwrap();
                *n += 1;
                if *n < 3 {
                    EventPublisher4::fail(format!("attempt {n}"))
                } else {
                    EventPublisher4::sequence(vec![42])
                }
            },
            5,
        );
        let (seen, sink) = collector::<Event4<i32, String>>();
        let _c = publisher.sink(sink);
        assert_eq!(*attempts.lock().unwrap(), 3);
        assert_eq!(
            *seen.lock().unwrap(),
            vec![Event4::Value(42), Event4::Finished]
        );
    }

    #[test]
    fn retry_gives_up_after_max_attempts() {
        let attempts = Arc::new(Mutex::new(0usize));
        let attempts_factory = attempts.clone();
        let publisher = retry4(
            move || {
                *attempts_factory.lock().unwrap() += 1;
                EventPublisher4::<i32, String>::fail("always".to_string())
            },
            3,
        );
        let (seen, sink) = collector::<Event4<i32, String>>();
        let _c = publisher.sink(sink);
        assert_eq!(*attempts.lock().unwrap(), 3);
        assert_eq!(
            *seen.lock().unwrap(),
            vec![Event4::Failure("always".to_string())]
        );
    }

    #[test]
    fn multicast_connect_disconnect_reconnect() {
        let subject = PassthroughSubject::<i32>::new();
        let multicast = Multicast4::new(subject.erase_to_any_publisher());
        let (seen, sink) = collector::<i32>();
        let _c = multicast.sink(sink);
        subject.send(1);
        assert!(seen.lock().unwrap().is_empty());
        assert!(multicast.connect());
        assert!(!multicast.connect());
        subject.send(2);
        assert_eq!(*seen.lock().unwrap(), vec![2]);
        assert!(multicast.disconnect());
        assert!(!multicast.disconnect());
        subject.send(3);
        assert_eq!(*seen.lock().unwrap(), vec![2]);
        assert!(multicast.connect());
        subject.send(4);
        assert_eq!(*seen.lock().unwrap(), vec![2, 4]);
        assert_eq!(multicast.connection_count(), 2);
        assert!(multicast.is_connected());
    }

    #[test]
    fn timer_tolerance_coalesces_due_ticks() {
        let mut timer = TimerTolerance4::new(100, 150);
        let emissions = timer.advance(350);
        // Deadlines 100, 200, 300 fall due. 200 sits within the
        // 150ms window opened at 100 and folds into it; 300 is
        // outside and emits on its own.
        assert_eq!(emissions.len(), 2);
        assert_eq!(emissions[0].index, 2);
        assert_eq!(emissions[0].coalesced, 1);
        assert_eq!(emissions[0].scheduled_ms, 200);
        assert_eq!(emissions[0].delivered_ms, 350);
        assert_eq!(emissions[1].index, 3);
        assert_eq!(emissions[1].coalesced, 0);
        assert_eq!(timer.emitted_count(), 2);
        assert_eq!(timer.coalesced_count(), 1);
        assert_eq!(timer.next_deadline_ms(), 400);
        let next = timer.advance(50);
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].index, 4);
        assert_eq!(next[0].coalesced, 0);
    }

    #[test]
    fn timer_zero_tolerance_emits_every_tick() {
        let mut timer = TimerTolerance4::new(100, 0);
        let (seen, sink) = collector::<TimerTick4>();
        let _c = timer.sink(sink);
        let emissions = timer.advance(1000);
        assert_eq!(emissions.len(), 10);
        assert_eq!(seen.lock().unwrap().len(), 10);
        assert_eq!(timer.coalesced_count(), 0);
        assert_eq!(emissions[9].index, 10);
        assert!(timer.advance(50).is_empty());
    }
}
