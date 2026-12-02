//! Combine round 6 (Milestone 84): multicast with
//! connectable-publisher refcounting over the round 5
//! demand subject (the first subscriber connects the
//! upstream, the last unsubscribe disconnects it, and
//! values pushed while disconnected are dropped the
//! way a cold source drops them), and share-replay,
//! where the replay buffer survives disconnects so a
//! late subscriber still sees the recent values.
//! Round 4 built manual multicast over the value-only
//! model and round 5 the per-subscriber demand
//! subject; this round is the autoconnect layer over
//! the demand subject. The subject requests unlimited
//! demand from the upstream while connected, as
//! Combine subjects do; per-subscriber demand is
//! honored by the subject's buffering.

use std::collections::HashMap;

use crate::round4::Demand4;
use crate::round5::{Ledger5, Subject5};

/// Counters for one refcounted multicast. Every pushed
/// value is accounted: accepted while connected,
/// dropped while disconnected, or dropped after
/// completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MulticastStats6 {
    pub connections: u64,
    pub disconnections: u64,
    pub pushed: u64,
    pub accepted: u64,
    pub dropped_while_disconnected: u64,
    pub dropped_after_completion: u64,
}

impl MulticastStats6 {
    /// Every pushed value landed in exactly one bucket.
    pub fn reconciles(&self) -> bool {
        self.pushed
            == self.accepted + self.dropped_while_disconnected + self.dropped_after_completion
    }
}

/// `Publishers.Multicast` with autoconnect refcounting
/// over the round 5 subject: the upstream subscription
/// exists only while at least one subscriber is
/// attached. The upstream is push-driven here: `push`
/// is one upstream emission, delivered only while
/// connected. Unsubscribing freezes a subscriber's
/// delivered history; it receives nothing further.
pub struct RefcountedMulticast6<T: Clone> {
    subject: Subject5<T>,
    active: Vec<bool>,
    frozen: HashMap<usize, (Vec<T>, Ledger5)>,
    refcount: usize,
    stats: MulticastStats6,
}

impl<T: Clone> RefcountedMulticast6<T> {
    pub fn new() -> Self {
        Self::with_replay(0)
    }

    pub fn with_replay(replay: usize) -> Self {
        Self {
            subject: Subject5::new(replay),
            active: Vec::new(),
            frozen: HashMap::new(),
            refcount: 0,
            stats: MulticastStats6::default(),
        }
    }

    pub fn stats(&self) -> MulticastStats6 {
        self.stats
    }

    pub fn refcount(&self) -> usize {
        self.refcount
    }

    pub fn is_connected(&self) -> bool {
        self.refcount > 0 && !self.subject.is_completed()
    }

    pub fn is_completed(&self) -> bool {
        self.subject.is_completed()
    }

    /// The demand this subject requests from its
    /// upstream: unlimited while connected (Combine
    /// subjects request unlimited and buffer per
    /// subscriber), none while disconnected.
    pub fn upstream_demand(&self) -> Demand4 {
        if self.is_connected() {
            Demand4::Unlimited
        } else {
            Demand4::None
        }
    }

    /// Subscribe with an initial demand. The first
    /// subscriber connects the upstream. Returns the
    /// subscriber id.
    pub fn subscribe(&mut self, demand: Demand4) -> usize {
        let id = self.subject.subscribe(demand);
        if id >= self.active.len() {
            self.active.resize(id + 1, false);
        }
        self.active[id] = true;
        if self.refcount == 0 && !self.subject.is_completed() {
            self.stats.connections += 1;
        }
        self.refcount += 1;
        id
    }

    /// Unsubscribe: the subscriber's delivered history
    /// freezes and it receives nothing further. The
    /// last unsubscribe disconnects the upstream.
    /// Returns false for an unknown or already-removed
    /// subscriber.
    pub fn unsubscribe(&mut self, id: usize) -> bool {
        if !self.active.get(id).copied().unwrap_or(false) {
            return false;
        }
        self.active[id] = false;
        let delivered = self.subject.delivered(id).to_vec();
        if let Some(ledger) = self.subject.ledger(id) {
            self.frozen.insert(id, (delivered, ledger));
        }
        self.refcount -= 1;
        if self.refcount == 0 && !self.subject.is_completed() {
            self.stats.disconnections += 1;
        }
        true
    }

    pub fn is_active(&self, id: usize) -> bool {
        self.active.get(id).copied().unwrap_or(false)
    }

    /// One upstream emission. Delivered to subscribers
    /// only while connected; dropped (and counted)
    /// while disconnected or after completion.
    pub fn push(&mut self, value: T) {
        self.stats.pushed += 1;
        if self.subject.is_completed() {
            self.subject.send(value);
            self.stats.dropped_after_completion += 1;
        } else if self.refcount == 0 {
            self.stats.dropped_while_disconnected += 1;
        } else {
            self.stats.accepted += 1;
            self.subject.send(value);
        }
    }

    /// Complete the upstream: subscribers complete, the
    /// connection ends, and later subscribers complete
    /// immediately (with the replay buffer first, when
    /// replay is on).
    pub fn complete(&mut self) {
        if !self.subject.is_completed() {
            self.subject.send_completion();
            if self.refcount > 0 {
                self.stats.disconnections += 1;
            }
        }
    }

    /// Add demand for one subscriber and flush its
    /// buffer. Inactive subscribers flush nothing.
    pub fn request(&mut self, id: usize, demand: Demand4) -> usize {
        if !self.is_active(id) {
            return 0;
        }
        self.subject.request(id, demand)
    }

    /// Values delivered to a subscriber: live for
    /// active subscribers, frozen at unsubscribe time
    /// for removed ones.
    pub fn delivered(&self, id: usize) -> &[T] {
        if let Some((values, _)) = self.frozen.get(&id) {
            return values;
        }
        self.subject.delivered(id)
    }

    pub fn ledger(&self, id: usize) -> Option<Ledger5> {
        if let Some((_, ledger)) = self.frozen.get(&id) {
            return Some(ledger.clone());
        }
        self.subject.ledger(id)
    }

    /// Total values delivered across all subscribers,
    /// frozen histories included.
    pub fn total_delivered(&self) -> u64 {
        let mut total = 0u64;
        for id in 0..self.active.len() {
            total += self.delivered(id).len() as u64;
        }
        total
    }
}

impl<T: Clone> Default for RefcountedMulticast6<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// `share(replay:)` over the refcounted multicast: the
/// replay buffer lives in the subject, so it survives
/// disconnects — a subscriber arriving after a
/// reconnect still receives the recent values (subject
/// to its demand) before new ones.
pub struct ShareReplay6<T: Clone> {
    inner: RefcountedMulticast6<T>,
    replay: usize,
}

impl<T: Clone> ShareReplay6<T> {
    pub fn new(replay: usize) -> Self {
        Self {
            inner: RefcountedMulticast6::with_replay(replay),
            replay,
        }
    }

    pub fn replay(&self) -> usize {
        self.replay
    }

    pub fn subscribe(&mut self, demand: Demand4) -> usize {
        self.inner.subscribe(demand)
    }

    pub fn unsubscribe(&mut self, id: usize) -> bool {
        self.inner.unsubscribe(id)
    }

    pub fn push(&mut self, value: T) {
        self.inner.push(value)
    }

    pub fn complete(&mut self) {
        self.inner.complete()
    }

    pub fn request(&mut self, id: usize, demand: Demand4) -> usize {
        self.inner.request(id, demand)
    }

    pub fn delivered(&self, id: usize) -> &[T] {
        self.inner.delivered(id)
    }

    pub fn stats(&self) -> MulticastStats6 {
        self.inner.stats()
    }

    pub fn is_connected(&self) -> bool {
        self.inner.is_connected()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refcount_connects_and_disconnects() {
        let mut multicast = RefcountedMulticast6::<i32>::new();
        assert!(!multicast.is_connected());
        multicast.push(0);
        assert_eq!(multicast.stats().dropped_while_disconnected, 1);

        let a = multicast.subscribe(Demand4::Unlimited);
        assert!(multicast.is_connected());
        assert_eq!(multicast.stats().connections, 1);
        multicast.push(1);
        multicast.push(2);
        let b = multicast.subscribe(Demand4::Unlimited);
        assert_eq!(multicast.stats().connections, 1, "no second connect");
        multicast.push(3);
        assert_eq!(multicast.delivered(a), &[1, 2, 3]);
        assert_eq!(multicast.delivered(b), &[3]);

        assert!(multicast.unsubscribe(a));
        assert!(!multicast.unsubscribe(a), "already removed");
        multicast.push(4);
        assert_eq!(multicast.delivered(a), &[1, 2, 3], "frozen at unsubscribe");
        assert_eq!(multicast.delivered(b), &[3, 4]);
        assert!(multicast.is_connected());

        assert!(multicast.unsubscribe(b));
        assert!(!multicast.is_connected());
        assert_eq!(multicast.stats().disconnections, 1);
        multicast.push(5);

        let c = multicast.subscribe(Demand4::Unlimited);
        assert_eq!(multicast.stats().connections, 2, "reconnect");
        multicast.push(6);
        assert_eq!(multicast.delivered(c), &[6], "missed values stay missed");
        let stats = multicast.stats();
        assert!(stats.reconciles());
        assert_eq!(stats.pushed, 7);
        assert_eq!(stats.accepted, 5);
        assert_eq!(stats.dropped_while_disconnected, 2);
    }

    #[test]
    fn demand_buffers_through_multicast() {
        let mut multicast = RefcountedMulticast6::<i32>::new();
        let slow = multicast.subscribe(Demand4::max(1));
        let fast = multicast.subscribe(Demand4::Unlimited);
        multicast.push(10);
        multicast.push(20);
        multicast.push(30);
        assert_eq!(multicast.delivered(slow), &[10]);
        assert_eq!(multicast.delivered(fast), &[10, 20, 30]);
        let ledger = multicast.ledger(slow).unwrap();
        assert_eq!(ledger.buffered, 2);
        assert_eq!(ledger.peak_buffered, 2);
        assert_eq!(multicast.upstream_demand(), Demand4::Unlimited);
        assert_eq!(multicast.request(slow, Demand4::max(2)), 2);
        assert_eq!(multicast.delivered(slow), &[10, 20, 30]);
        // Unsubscribed subscribers flush nothing.
        multicast.unsubscribe(slow);
        assert_eq!(multicast.request(slow, Demand4::Unlimited), 0);
    }

    #[test]
    fn completion_reaches_late_subscribers() {
        let mut multicast = RefcountedMulticast6::<i32>::with_replay(2);
        let a = multicast.subscribe(Demand4::Unlimited);
        multicast.push(1);
        multicast.push(2);
        multicast.complete();
        assert!(multicast.is_completed());
        assert!(!multicast.is_connected());
        assert!(multicast.ledger(a).unwrap().completed);
        multicast.push(3);
        assert_eq!(multicast.stats().dropped_after_completion, 1);
        assert!(multicast.stats().reconciles());

        let late = multicast.subscribe(Demand4::Unlimited);
        assert_eq!(multicast.delivered(late), &[1, 2], "replay before completion");
        assert!(multicast.ledger(late).unwrap().completed);
        assert_eq!(multicast.stats().connections, 1, "no reconnect after completion");
    }

    #[test]
    fn share_replay_survives_disconnect() {
        let mut share = ShareReplay6::<i32>::new(2);
        let a = share.subscribe(Demand4::Unlimited);
        share.push(1);
        share.push(2);
        share.push(3);
        assert_eq!(share.delivered(a), &[1, 2, 3]);
        share.unsubscribe(a);
        assert!(!share.is_connected());
        share.push(4);

        let b = share.subscribe(Demand4::max(1));
        assert!(share.is_connected());
        assert_eq!(share.delivered(b), &[2], "replay subject to demand");
        assert_eq!(share.request(b, Demand4::Unlimited), 1);
        assert_eq!(share.delivered(b), &[2, 3]);
        share.push(5);
        assert_eq!(share.delivered(b), &[2, 3, 5]);
        let stats = share.stats();
        assert_eq!(stats.connections, 2);
        assert_eq!(stats.dropped_while_disconnected, 1);
        assert!(stats.reconciles());
    }

    #[test]
    fn multicast_delivery_totals() {
        let mut multicast = RefcountedMulticast6::<u32>::new();
        let a = multicast.subscribe(Demand4::Unlimited);
        let b = multicast.subscribe(Demand4::Unlimited);
        for value in 0..21u32 {
            multicast.push(value);
        }
        assert_eq!(multicast.delivered(a).len(), 21);
        assert_eq!(multicast.delivered(b).len(), 21);
        assert_eq!(multicast.total_delivered(), 42);
        assert_eq!(multicast.stats().accepted, 21);
    }
}
