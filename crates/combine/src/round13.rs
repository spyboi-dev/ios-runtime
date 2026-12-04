//! Combine round 13 (Milestone 112):
//! `DemandLedger13`, publisher backpressure
//! demand tracking (demand accumulates with
//! saturation, each emission spends one unit,
//! unbounded demand never depletes, demand
//! requested after cancellation is refused);
//! `ReplaySubject13`, a subject with a bounded
//! replay buffer (late subscribers receive the
//! buffered tail before live values, completion
//! replays then finishes, failure replays then
//! fails); `RunLoopScheduler13`, run-loop
//! scheduling (actions scheduled for a time run
//! in due order, ties by scheduling order,
//! repeating actions reschedule from their due
//! time, cancellation removes pending work);
//! and `CancellationTree13`, cancellation
//! propagation (cancelling a node cancels its
//! subtree depth-first, children registered
//! after cancellation cancel immediately,
//! double cancellation is a no-op).

use std::collections::VecDeque;

// ---------------------------------------------------------------------
// Backpressure demand
// ---------------------------------------------------------------------

/// Downstream demand: a finite count or
/// unbounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Demand13 {
    Finite(u64),
    Unbounded,
}

impl Demand13 {
    /// Add demand, saturating: finite demand
    /// saturates at u64::MAX, and adding anything
    /// to unbounded stays unbounded. Adding
    /// unbounded to finite yields unbounded.
    pub fn adding(self, other: Demand13) -> Demand13 {
        match (self, other) {
            (Demand13::Unbounded, _) | (_, Demand13::Unbounded) => Demand13::Unbounded,
            (Demand13::Finite(a), Demand13::Finite(b)) => {
                Demand13::Finite(a.saturating_add(b))
            }
        }
    }

    pub fn is_unbounded(self) -> bool {
        matches!(self, Demand13::Unbounded)
    }
}

/// Why a demand operation was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DemandError13 {
    /// The subscription is cancelled; demand is
    /// meaningless.
    Cancelled,
    /// The subscription already completed or
    /// failed.
    Terminated,
    /// An emission was attempted with no demand
    /// outstanding.
    NoDemand,
}

/// The demand ledger of one subscription.
/// Emissions spend finite demand one unit at a
/// time; unbounded demand never depletes.
/// Terminal events (completion, failure) do not
/// need demand, matching Combine semantics.
#[derive(Debug)]
pub struct DemandLedger13 {
    demand: Demand13,
    cancelled: bool,
    terminated: bool,
    emitted: u64,
    peak_outstanding: u64,
}

impl DemandLedger13 {
    pub fn new() -> Self {
        Self {
            demand: Demand13::Finite(0),
            cancelled: false,
            terminated: false,
            emitted: 0,
            peak_outstanding: 0,
        }
    }

    pub fn request(&mut self, more: Demand13) -> Result<Demand13, DemandError13> {
        if self.cancelled {
            return Err(DemandError13::Cancelled);
        }
        if self.terminated {
            return Err(DemandError13::Terminated);
        }
        self.demand = self.demand.adding(more);
        if let Demand13::Finite(n) = self.demand {
            self.peak_outstanding = self.peak_outstanding.max(n);
        }
        Ok(self.demand)
    }

    /// Spend one unit of demand for an emission.
    pub fn emit(&mut self) -> Result<(), DemandError13> {
        if self.cancelled {
            return Err(DemandError13::Cancelled);
        }
        if self.terminated {
            return Err(DemandError13::Terminated);
        }
        match self.demand {
            Demand13::Unbounded => {
                self.emitted += 1;
                Ok(())
            }
            Demand13::Finite(0) => Err(DemandError13::NoDemand),
            Demand13::Finite(n) => {
                self.demand = Demand13::Finite(n - 1);
                self.emitted += 1;
                Ok(())
            }
        }
    }

    /// Deliver a terminal event. Needs no demand.
    pub fn terminate(&mut self) {
        self.terminated = true;
    }

    pub fn cancel(&mut self) {
        self.cancelled = true;
    }

    pub fn outstanding(&self) -> Demand13 {
        self.demand
    }

    pub fn emitted(&self) -> u64 {
        self.emitted
    }

    pub fn peak_outstanding(&self) -> u64 {
        self.peak_outstanding
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    pub fn is_terminated(&self) -> bool {
        self.terminated
    }
}

impl Default for DemandLedger13 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------
// Replay subject
// ---------------------------------------------------------------------

/// What a subscriber receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayEvent13<T> {
    Value(T),
    Finished,
    Failed(String),
}

/// A subject that replays the last `capacity`
/// values to each new subscriber before live
/// values. A capacity of 0 replays nothing
/// (passthrough behavior). After completion, new
/// subscribers get the replay then Finished;
/// after failure, the replay then the failure.
/// Sends after a terminal event are ignored.
#[derive(Debug)]
pub struct ReplaySubject13<T: Clone> {
    buffer: VecDeque<T>,
    capacity: usize,
    terminal: Option<ReplayEvent13<T>>,
    subscribers: Vec<u64>,
    next_subscriber: u64,
    delivered: u64,
}

impl<T: Clone> ReplaySubject13<T> {
    pub fn new(capacity: usize) -> Self {
        Self {
            buffer: VecDeque::new(),
            capacity,
            terminal: None,
            subscribers: Vec::new(),
            next_subscriber: 1,
            delivered: 0,
        }
    }

    /// Subscribe: returns the subscriber id and
    /// the events to deliver immediately (the
    /// replay tail, plus the terminal event when
    /// the subject already ended).
    pub fn subscribe(&mut self) -> (u64, Vec<ReplayEvent13<T>>) {
        let id = self.next_subscriber;
        self.next_subscriber += 1;
        let mut events: Vec<ReplayEvent13<T>> =
            self.buffer.iter().cloned().map(ReplayEvent13::Value).collect();
        self.delivered += events.len() as u64;
        match &self.terminal {
            Some(terminal) => events.push(terminal.clone()),
            None => self.subscribers.push(id),
        }
        (id, events)
    }

    /// Send a value: buffered (dropping the
    /// oldest past capacity) and delivered to
    /// every live subscriber. Returns the
    /// subscriber ids that receive it. Ignored
    /// after a terminal event.
    pub fn send(&mut self, value: T) -> Vec<u64> {
        if self.terminal.is_some() {
            return Vec::new();
        }
        if self.capacity > 0 {
            self.buffer.push_back(value);
            while self.buffer.len() > self.capacity {
                self.buffer.pop_front();
            }
        }
        self.delivered += self.subscribers.len() as u64;
        self.subscribers.clone()
    }

    pub fn finish(&mut self) -> Vec<u64> {
        if self.terminal.is_some() {
            return Vec::new();
        }
        self.terminal = Some(ReplayEvent13::Finished);
        std::mem::take(&mut self.subscribers)
    }

    pub fn fail(&mut self, error: String) -> Vec<u64> {
        if self.terminal.is_some() {
            return Vec::new();
        }
        self.terminal = Some(ReplayEvent13::Failed(error));
        std::mem::take(&mut self.subscribers)
    }

    pub fn unsubscribe(&mut self, id: u64) {
        self.subscribers.retain(|s| *s != id);
    }

    pub fn buffered(&self) -> usize {
        self.buffer.len()
    }

    pub fn live_subscribers(&self) -> usize {
        self.subscribers.len()
    }

    pub fn delivered(&self) -> u64 {
        self.delivered
    }

    pub fn is_terminated(&self) -> bool {
        self.terminal.is_some()
    }
}

// ---------------------------------------------------------------------
// Run-loop scheduler
// ---------------------------------------------------------------------

/// One scheduled action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledAction13 {
    pub id: u64,
    pub due_ms: u64,
    /// Repeat interval; None for one-shot.
    pub interval_ms: Option<u64>,
    /// Scheduling order, for tie-breaking.
    pub sequence: u64,
}

/// A run-loop scheduler on a caller-driven clock.
/// `advance` runs every action due at or before
/// the new time, in due order with scheduling
/// order breaking ties. Repeating actions
/// reschedule from their due time (not the run
/// time), so a late advance fires them once per
/// missed period, each at its own due time.
#[derive(Debug)]
pub struct RunLoopScheduler13 {
    now_ms: u64,
    pending: Vec<ScheduledAction13>,
    next_id: u64,
    next_sequence: u64,
    executed: u64,
}

impl RunLoopScheduler13 {
    pub fn new() -> Self {
        Self {
            now_ms: 0,
            pending: Vec::new(),
            next_id: 1,
            next_sequence: 0,
            executed: 0,
        }
    }

    pub fn now_ms(&self) -> u64 {
        self.now_ms
    }

    /// Schedule a one-shot action `delay_ms` from
    /// now. Returns its id.
    pub fn schedule(&mut self, delay_ms: u64) -> u64 {
        self.schedule_at(self.now_ms + delay_ms, None)
    }

    /// Schedule a repeating action first due
    /// `delay_ms` from now, then every
    /// `interval_ms`.
    pub fn schedule_repeating(&mut self, delay_ms: u64, interval_ms: u64) -> u64 {
        self.schedule_at(self.now_ms + delay_ms, Some(interval_ms.max(1)))
    }

    fn schedule_at(&mut self, due_ms: u64, interval_ms: Option<u64>) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        self.pending.push(ScheduledAction13 {
            id,
            due_ms,
            interval_ms,
            sequence,
        });
        id
    }

    /// Cancel a pending action. Returns whether
    /// it was pending.
    pub fn cancel(&mut self, id: u64) -> bool {
        let before = self.pending.len();
        self.pending.retain(|a| a.id != id);
        self.pending.len() != before
    }

    /// Advance the clock to `to_ms`, executing due
    /// actions. Returns the executed action ids in
    /// execution order. Moving the clock backwards
    /// is a no-op.
    pub fn advance(&mut self, to_ms: u64) -> Vec<u64> {
        if to_ms < self.now_ms {
            return Vec::new();
        }
        let mut ran = Vec::new();
        loop {
            let next = self
                .pending
                .iter()
                .filter(|a| a.due_ms <= to_ms)
                .min_by(|a, b| {
                    a.due_ms
                        .cmp(&b.due_ms)
                        .then(a.sequence.cmp(&b.sequence))
                })
                .cloned();
            let Some(action) = next else { break };
            self.pending.retain(|a| a.id != action.id);
            ran.push(action.id);
            self.executed += 1;
            if let Some(interval) = action.interval_ms {
                let mut rescheduled = action.clone();
                rescheduled.due_ms += interval;
                rescheduled.sequence = self.next_sequence;
                self.next_sequence += 1;
                self.pending.push(rescheduled);
            }
        }
        self.now_ms = to_ms;
        ran
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Due time of the next action, if any.
    pub fn next_due_ms(&self) -> Option<u64> {
        self.pending.iter().map(|a| a.due_ms).min()
    }

    pub fn executed(&self) -> u64 {
        self.executed
    }
}

impl Default for RunLoopScheduler13 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------
// Cancellation propagation
// ---------------------------------------------------------------------

/// One node in the cancellation tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancelNode13 {
    pub id: u64,
    pub parent: Option<u64>,
    pub cancelled: bool,
}

/// A tree of cancellables. Cancelling a node
/// cancels its whole subtree depth-first
/// (children before the node itself, matching
/// teardown order). A child added under an
/// already-cancelled parent is cancelled
/// immediately. Cancelling twice is a no-op.
#[derive(Debug)]
pub struct CancellationTree13 {
    nodes: Vec<CancelNode13>,
    next_id: u64,
    cancel_order: Vec<u64>,
}

impl CancellationTree13 {
    pub fn new() -> Self {
        Self {
            nodes: Vec::new(),
            next_id: 1,
            cancel_order: Vec::new(),
        }
    }

    /// Add a node under `parent` (None for a
    /// root). Returns the new id and whether it
    /// was cancelled immediately because an
    /// ancestor is already cancelled. An unknown
    /// parent is treated as a root.
    pub fn add(&mut self, parent: Option<u64>) -> (u64, bool) {
        let id = self.next_id;
        self.next_id += 1;
        let parent_known = parent
            .map(|p| self.nodes.iter().any(|n| n.id == p))
            .unwrap_or(false);
        let effective_parent = if parent_known { parent } else { None };
        let cancelled_now = effective_parent
            .map(|p| self.is_cancelled(p))
            .unwrap_or(false);
        self.nodes.push(CancelNode13 {
            id,
            parent: effective_parent,
            cancelled: cancelled_now,
        });
        if cancelled_now {
            self.cancel_order.push(id);
        }
        (id, cancelled_now)
    }

    /// Cancel a node and its subtree. Returns the
    /// ids cancelled by this call in cancellation
    /// order (descendants first).
    pub fn cancel(&mut self, id: u64) -> Vec<u64> {
        let mut order = Vec::new();
        self.cancel_subtree(id, &mut order);
        self.cancel_order.extend(order.iter().copied());
        order
    }

    fn cancel_subtree(&mut self, id: u64, order: &mut Vec<u64>) {
        let children: Vec<u64> = self
            .nodes
            .iter()
            .filter(|n| n.parent == Some(id))
            .map(|n| n.id)
            .collect();
        for child in children {
            self.cancel_subtree(child, order);
        }
        if let Some(node) = self.nodes.iter_mut().find(|n| n.id == id) {
            if !node.cancelled {
                node.cancelled = true;
                order.push(id);
            }
        }
    }

    pub fn is_cancelled(&self, id: u64) -> bool {
        self.nodes
            .iter()
            .find(|n| n.id == id)
            .map(|n| n.cancelled)
            .unwrap_or(false)
    }

    /// Every id ever cancelled, in the order the
    /// cancellations landed.
    pub fn cancel_order(&self) -> &[u64] {
        &self.cancel_order
    }

    pub fn live_count(&self) -> usize {
        self.nodes.iter().filter(|n| !n.cancelled).count()
    }
}

impl Default for CancellationTree13 {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demand_accumulates_and_spends() {
        let mut ledger = DemandLedger13::new();
        assert_eq!(ledger.emit(), Err(DemandError13::NoDemand));
        ledger.request(Demand13::Finite(3)).unwrap();
        ledger.emit().unwrap();
        ledger.emit().unwrap();
        assert_eq!(ledger.outstanding(), Demand13::Finite(1));
        assert_eq!(ledger.emitted(), 2);
        ledger.request(Demand13::Finite(2)).unwrap();
        assert_eq!(ledger.outstanding(), Demand13::Finite(3));
        assert_eq!(ledger.peak_outstanding(), 3);
    }

    #[test]
    fn demand_saturates_and_unbounded_never_depletes() {
        let mut ledger = DemandLedger13::new();
        ledger.request(Demand13::Finite(u64::MAX)).unwrap();
        ledger.request(Demand13::Finite(10)).unwrap();
        assert_eq!(ledger.outstanding(), Demand13::Finite(u64::MAX));
        let mut unbounded = DemandLedger13::new();
        unbounded.request(Demand13::Unbounded).unwrap();
        for _ in 0..100 {
            unbounded.emit().unwrap();
        }
        assert_eq!(unbounded.outstanding(), Demand13::Unbounded);
        assert_eq!(unbounded.emitted(), 100);
        // Finite plus unbounded is unbounded.
        let mut mixed = DemandLedger13::new();
        mixed.request(Demand13::Finite(5)).unwrap();
        assert_eq!(
            mixed.request(Demand13::Unbounded).unwrap(),
            Demand13::Unbounded
        );
    }

    #[test]
    fn demand_refused_after_cancel_and_termination() {
        let mut ledger = DemandLedger13::new();
        ledger.request(Demand13::Finite(1)).unwrap();
        ledger.cancel();
        assert_eq!(ledger.request(Demand13::Finite(1)), Err(DemandError13::Cancelled));
        assert_eq!(ledger.emit(), Err(DemandError13::Cancelled));

        let mut done = DemandLedger13::new();
        done.terminate();
        assert_eq!(
            done.request(Demand13::Finite(1)),
            Err(DemandError13::Terminated)
        );
        assert_eq!(done.emit(), Err(DemandError13::Terminated));
    }

    #[test]
    fn replay_late_subscriber_gets_tail() {
        let mut subject = ReplaySubject13::new(2);
        let (first, initial) = subject.subscribe();
        assert!(initial.is_empty());
        assert_eq!(subject.send(1), vec![first]);
        subject.send(2);
        subject.send(3);
        let (_, replay) = subject.subscribe();
        assert_eq!(
            replay,
            vec![ReplayEvent13::Value(2), ReplayEvent13::Value(3)]
        );
        assert_eq!(subject.buffered(), 2);
    }

    #[test]
    fn replay_after_finish_and_failure() {
        let mut subject = ReplaySubject13::new(3);
        subject.send(1);
        let notified = subject.finish();
        assert!(notified.is_empty());
        let (_, events) = subject.subscribe();
        assert_eq!(
            events,
            vec![ReplayEvent13::Value(1), ReplayEvent13::Finished]
        );
        // Sends after finish are ignored.
        assert!(subject.send(2).is_empty());
        assert_eq!(subject.buffered(), 1);

        let mut failed = ReplaySubject13::new(1);
        failed.send(9);
        failed.fail("boom".into());
        let (_, events) = failed.subscribe();
        assert_eq!(
            events,
            vec![
                ReplayEvent13::Value(9),
                ReplayEvent13::Failed("boom".into())
            ]
        );
        assert!(failed.is_terminated());
    }

    #[test]
    fn replay_zero_capacity_is_passthrough() {
        let mut subject = ReplaySubject13::new(0);
        let (sub, _) = subject.subscribe();
        assert_eq!(subject.send(5), vec![sub]);
        let (_, replay) = subject.subscribe();
        assert!(replay.is_empty());
        subject.unsubscribe(sub);
        assert_eq!(subject.live_subscribers(), 1);
    }

    #[test]
    fn scheduler_runs_in_due_then_sequence_order() {
        let mut scheduler = RunLoopScheduler13::new();
        let late = scheduler.schedule(100);
        let early = scheduler.schedule(50);
        let tie = scheduler.schedule(50);
        assert_eq!(scheduler.next_due_ms(), Some(50));
        let ran = scheduler.advance(50);
        assert_eq!(ran, vec![early, tie]);
        assert_eq!(scheduler.pending_count(), 1);
        let ran = scheduler.advance(100);
        assert_eq!(ran, vec![late]);
        assert_eq!(scheduler.executed(), 3);
    }

    #[test]
    fn scheduler_repeating_catches_up_missed_periods() {
        let mut scheduler = RunLoopScheduler13::new();
        let id = scheduler.schedule_repeating(10, 10);
        // Jump to 35: periods at 10, 20, 30 fire.
        let ran = scheduler.advance(35);
        assert_eq!(ran, vec![id, id, id]);
        assert_eq!(scheduler.next_due_ms(), Some(40));
        assert!(scheduler.cancel(id));
        assert!(!scheduler.cancel(id));
        assert!(scheduler.advance(100).is_empty());
    }

    #[test]
    fn scheduler_backwards_advance_is_noop() {
        let mut scheduler = RunLoopScheduler13::new();
        scheduler.schedule(10);
        assert!(scheduler.advance(5).is_empty());
        assert!(scheduler.advance(3).is_empty());
        assert_eq!(scheduler.now_ms(), 5);
    }

    #[test]
    fn cancellation_subtree_depth_first() {
        let mut tree = CancellationTree13::new();
        let (root, _) = tree.add(None);
        let (child, _) = tree.add(Some(root));
        let (grandchild, _) = tree.add(Some(child));
        let (sibling, _) = tree.add(Some(root));
        let order = tree.cancel(root);
        // Descendants cancel before their parents.
        let pos = |id: u64| order.iter().position(|x| *x == id).unwrap();
        assert!(pos(grandchild) < pos(child));
        assert!(pos(child) < pos(root));
        assert!(pos(sibling) < pos(root));
        assert_eq!(tree.live_count(), 0);
        // Double cancel is a no-op.
        assert!(tree.cancel(root).is_empty());
    }

    #[test]
    fn cancellation_child_of_cancelled_cancels_immediately() {
        let mut tree = CancellationTree13::new();
        let (root, _) = tree.add(None);
        tree.cancel(root);
        let (late_child, cancelled_now) = tree.add(Some(root));
        assert!(cancelled_now);
        assert!(tree.is_cancelled(late_child));
        assert_eq!(tree.cancel_order().last(), Some(&late_child));
        // Unknown parent becomes a root, live.
        let (orphan, cancelled_now) = tree.add(Some(9999));
        assert!(!cancelled_now);
        assert!(!tree.is_cancelled(orphan));
    }

    #[test]
    fn cancellation_partial_subtree_leaves_siblings() {
        let mut tree = CancellationTree13::new();
        let (root, _) = tree.add(None);
        let (a, _) = tree.add(Some(root));
        let (b, _) = tree.add(Some(root));
        let (a_child, _) = tree.add(Some(a));
        let order = tree.cancel(a);
        assert_eq!(order, vec![a_child, a]);
        assert!(tree.is_cancelled(a_child));
        assert!(!tree.is_cancelled(b));
        assert!(!tree.is_cancelled(root));
        assert_eq!(tree.live_count(), 2);
    }
}
