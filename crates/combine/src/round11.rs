//! Combine round 11 (Milestone 104): `Debounce11`, the
//! debounce operator with an optional leading edge (a
//! burst emits its first value at once, then the last
//! value after the quiet period; a `max_wait` cap
//! forces a trailing emission even under a steady
//! stream); `FlatMap11`, flatMap with a
//! maximum-publishers cap (outer values beyond the cap
//! queue, inner completions free slots, and values
//! past the queue cap are dropped and counted);
//! `Retry11`, retry with exponential backoff and
//! caller-supplied jitter (non-retryable errors stop
//! at once, delays cap, success resets the attempt
//! count); and `ShareReplay11`, share with a replay
//! buffer (late subscribers replay the newest values,
//! the buffer trims to its cap, and a finished stream
//! replays then finishes). All run on a caller-driven
//! virtual clock with demand gates like round 10.

use std::collections::VecDeque;

// ---------------------------------------------------------------------
// Debounce
// ---------------------------------------------------------------------

/// Debounce over a virtual clock (ms). Trailing-only
/// by default: a value emits once no newer value has
/// arrived for `interval`. With `leading`, the first
/// value of a burst emits immediately and the last
/// value still emits at the burst's end if more
/// values followed. `max_wait` (0 = none) caps how
/// long a continuous burst can defer the trailing
/// emission.
#[derive(Debug)]
pub struct Debounce11<T> {
    interval: i64,
    leading: bool,
    max_wait: i64,
    pending: Option<T>,
    burst_start: Option<i64>,
    last_send: Option<i64>,
    leading_sent: bool,
    demand: u64,
    finished: bool,
    emitted: u64,
    replaced: u64,
}

impl<T> Debounce11<T> {
    pub fn new11(interval_ms: i64, leading: bool, max_wait_ms: i64) -> Self {
        Self {
            interval: interval_ms.max(0),
            leading,
            max_wait: max_wait_ms.max(0),
            pending: None,
            burst_start: None,
            last_send: None,
            leading_sent: false,
            demand: 0,
            finished: false,
            emitted: 0,
            replaced: 0,
        }
    }

    pub fn request11(&mut self, demand: u64) {
        self.demand = self.demand.saturating_add(demand);
    }

    pub fn emitted11(&self) -> u64 {
        self.emitted
    }

    pub fn replaced11(&self) -> u64 {
        self.replaced
    }

    fn due11(&self, now: i64) -> bool {
        let Some(last) = self.last_send else {
            return false;
        };
        if now - last >= self.interval {
            return true;
        }
        if self.max_wait > 0 {
            if let Some(start) = self.burst_start {
                if now - start >= self.max_wait {
                    return true;
                }
            }
        }
        false
    }

    fn take_pending11(&mut self) -> Option<T> {
        if self.pending.is_some() && self.demand > 0 {
            self.demand -= 1;
            self.emitted += 1;
            self.pending.take()
        } else {
            None
        }
    }

    /// Offer a value at `now`. Returns a value to emit
    /// downstream when one is due (a leading emission,
    /// or a trailing emission forced by `max_wait`).
    pub fn send11(&mut self, value: T, now: i64) -> Option<T> {
        if self.finished {
            return None;
        }
        // A quiet gap closes the previous burst first.
        let mut flushed = None;
        if self.pending.is_some() && self.due11(now) {
            flushed = self.take_pending11();
            if flushed.is_some() {
                self.burst_start = None;
                self.leading_sent = false;
            }
        }
        if self.burst_start.is_none() {
            self.burst_start = Some(now);
            self.leading_sent = false;
        }
        self.last_send = Some(now);
        if self.leading && !self.leading_sent && self.pending.is_none() {
            self.leading_sent = true;
            if self.demand > 0 {
                self.demand -= 1;
                self.emitted += 1;
                return flushed.or(Some(value));
            }
            // No demand: the leading value becomes the
            // pending trailing value.
            self.pending = Some(value);
            return flushed;
        }
        if self.pending.is_some() {
            self.replaced += 1;
        }
        self.pending = Some(value);
        flushed
    }

    /// Advance the clock: emits the pending value when
    /// the quiet period (or `max_wait`) has elapsed.
    pub fn poll11(&mut self, now: i64) -> Option<T> {
        if self.finished {
            return None;
        }
        if self.pending.is_some() && self.due11(now) {
            let out = self.take_pending11();
            if out.is_some() {
                self.burst_start = None;
                self.leading_sent = false;
            }
            return out;
        }
        None
    }

    /// Upstream finished: flush any pending value at
    /// once (subject to demand) and close.
    pub fn finish11(&mut self) -> Option<T> {
        self.finished = true;
        self.take_pending11()
    }
}

// ---------------------------------------------------------------------
// FlatMap with max publishers
// ---------------------------------------------------------------------

/// flatMap with a cap on concurrent inner publishers.
/// Outer values arriving while every slot is busy
/// queue up to `queue_cap`; past that they are
/// dropped and counted. Inner values forward under
/// demand; an inner completion frees its slot and
/// starts the oldest queued outer value.
#[derive(Debug)]
pub struct FlatMap11<T> {
    max_publishers: usize,
    queue_cap: usize,
    active: VecDeque<u64>,
    queue: VecDeque<T>,
    next_inner: u64,
    outer_done: bool,
    demand: u64,
    forwarded: u64,
    dropped: u64,
    started: u64,
}

impl<T> FlatMap11<T> {
    pub fn new11(max_publishers: usize, queue_cap: usize) -> Self {
        Self {
            max_publishers: max_publishers.max(1),
            queue_cap,
            active: VecDeque::new(),
            queue: VecDeque::new(),
            next_inner: 1,
            outer_done: false,
            demand: 0,
            forwarded: 0,
            dropped: 0,
            started: 0,
        }
    }

    pub fn request11(&mut self, demand: u64) {
        self.demand = self.demand.saturating_add(demand);
    }

    pub fn active11(&self) -> usize {
        self.active.len()
    }

    pub fn queued11(&self) -> usize {
        self.queue.len()
    }

    pub fn dropped11(&self) -> u64 {
        self.dropped
    }

    pub fn forwarded11(&self) -> u64 {
        self.forwarded
    }

    pub fn started11(&self) -> u64 {
        self.started
    }

    /// True once the outer stream finished and every
    /// inner publisher completed.
    pub fn is_finished11(&self) -> bool {
        self.outer_done && self.active.is_empty() && self.queue.is_empty()
    }

    fn start_inner11(&mut self) -> u64 {
        let id = self.next_inner;
        self.next_inner += 1;
        self.active.push_back(id);
        self.started += 1;
        id
    }

    /// An outer value arrives. Returns the inner
    /// publisher id when a slot was free (the caller
    /// subscribes the inner stream under that id), or
    /// `None` when the value queued or was dropped.
    pub fn outer11(&mut self, value: T) -> Option<u64> {
        if self.outer_done {
            self.dropped += 1;
            return None;
        }
        if self.active.len() < self.max_publishers {
            Some(self.start_inner11())
        } else if self.queue.len() < self.queue_cap {
            self.queue.push_back(value);
            None
        } else {
            self.dropped += 1;
            None
        }
    }

    /// An inner publisher produced a value. Forwards
    /// it when demand allows; returns the value when
    /// forwarded.
    pub fn inner_value11(&mut self, inner: u64, value: T) -> Option<T> {
        if !self.active.contains(&inner) {
            return None;
        }
        if self.demand > 0 {
            self.demand -= 1;
            self.forwarded += 1;
            Some(value)
        } else {
            None
        }
    }

    /// An inner publisher completed. Frees its slot and
    /// starts the oldest queued outer value, returning
    /// the new inner id and the outer value it was
    /// started for.
    pub fn inner_done11(&mut self, inner: u64) -> Option<(u64, T)> {
        let position = self.active.iter().position(|id| *id == inner)?;
        self.active.remove(position);
        if let Some(value) = self.queue.pop_front() {
            let id = self.start_inner11();
            Some((id, value))
        } else {
            None
        }
    }

    pub fn outer_done11(&mut self) {
        self.outer_done = true;
    }
}

// ---------------------------------------------------------------------
// Retry with backoff
// ---------------------------------------------------------------------

/// What a failure decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetryDecision11 {
    /// Retry after this many ms.
    RetryAfter(i64),
    /// No more attempts.
    GiveUp,
}

/// Retry with exponential backoff: the delay for
/// attempt `n` (1-based) is `min(cap, base * 2^(n-1))`
/// plus jitter. Jitter comes from the caller as a
/// fraction in `0.0..=1.0` of the computed delay, so
/// tests stay deterministic. Errors the caller's
/// predicate marks non-retryable stop at once.
#[derive(Debug)]
pub struct Retry11 {
    max_retries: u32,
    base_ms: i64,
    cap_ms: i64,
    attempts: u32,
    total_delay: i64,
    gave_up: bool,
}

impl Retry11 {
    pub fn new11(max_retries: u32, base_ms: i64, cap_ms: i64) -> Self {
        Self {
            max_retries,
            base_ms: base_ms.max(0),
            cap_ms: cap_ms.max(0),
            attempts: 0,
            total_delay: 0,
            gave_up: false,
        }
    }

    pub fn attempts11(&self) -> u32 {
        self.attempts
    }

    pub fn total_delay11(&self) -> i64 {
        self.total_delay
    }

    pub fn gave_up11(&self) -> bool {
        self.gave_up
    }

    /// The backoff delay for the next retry (attempt
    /// `attempts + 1`) before jitter.
    pub fn next_delay11(&self) -> i64 {
        let shift = self.attempts.min(30);
        let grown = self.base_ms.saturating_mul(1i64 << shift);
        grown.min(self.cap_ms)
    }

    /// Record a failure. `retryable` is the caller's
    /// classification; `jitter_fraction` in `0.0..=1.0`
    /// scales the jitter added on top of the backoff.
    pub fn fail11(&mut self, retryable: bool, jitter_fraction: f64) -> RetryDecision11 {
        if self.gave_up {
            return RetryDecision11::GiveUp;
        }
        if !retryable || self.attempts >= self.max_retries {
            self.gave_up = true;
            return RetryDecision11::GiveUp;
        }
        let base = self.next_delay11();
        let jitter = (base as f64 * jitter_fraction.clamp(0.0, 1.0)) as i64;
        let delay = base + jitter;
        self.attempts += 1;
        self.total_delay += delay;
        RetryDecision11::RetryAfter(delay)
    }

    /// A success resets the attempt count.
    pub fn succeed11(&mut self) {
        self.attempts = 0;
        self.gave_up = false;
    }
}

// ---------------------------------------------------------------------
// Share with replay
// ---------------------------------------------------------------------

/// What a joining subscriber receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replay11<T> {
    pub values: Vec<T>,
    pub finished: bool,
}

/// `share` with a replay buffer: the newest
/// `replay_count` values are kept; a subscriber
/// joining late replays them before live values. The
/// buffer trims from the front. Upstream is
/// "connected" while at least one subscriber is
/// attached; values sent while disconnected are
/// buffered only when `buffer_while_disconnected` is
/// set (the replay-subject behavior), otherwise they
/// are dropped and counted.
#[derive(Debug)]
pub struct ShareReplay11<T: Clone> {
    replay_count: usize,
    buffer_while_disconnected: bool,
    buffer: VecDeque<T>,
    subscribers: usize,
    finished: bool,
    dropped_disconnected: u64,
    delivered: u64,
}

impl<T: Clone> ShareReplay11<T> {
    pub fn new11(replay_count: usize, buffer_while_disconnected: bool) -> Self {
        Self {
            replay_count,
            buffer_while_disconnected,
            buffer: VecDeque::new(),
            subscribers: 0,
            finished: false,
            dropped_disconnected: 0,
            delivered: 0,
        }
    }

    pub fn subscribers11(&self) -> usize {
        self.subscribers
    }

    pub fn buffered11(&self) -> usize {
        self.buffer.len()
    }

    pub fn dropped_disconnected11(&self) -> u64 {
        self.dropped_disconnected
    }

    pub fn delivered11(&self) -> u64 {
        self.delivered
    }

    pub fn is_connected11(&self) -> bool {
        self.subscribers > 0
    }

    /// Attach a subscriber; returns the replay it
    /// receives before live values.
    pub fn subscribe11(&mut self) -> Replay11<T> {
        self.subscribers += 1;
        Replay11 {
            values: self.buffer.iter().cloned().collect(),
            finished: self.finished,
        }
    }

    pub fn unsubscribe11(&mut self) {
        self.subscribers = self.subscribers.saturating_sub(1);
    }

    /// Send a value. Returns how many subscribers it
    /// was delivered to live.
    pub fn send11(&mut self, value: T) -> usize {
        if self.finished {
            return 0;
        }
        if self.subscribers == 0 && !self.buffer_while_disconnected {
            self.dropped_disconnected += 1;
            return 0;
        }
        self.buffer.push_back(value);
        while self.buffer.len() > self.replay_count {
            self.buffer.pop_front();
        }
        self.delivered += self.subscribers as u64;
        self.subscribers
    }

    /// Finish the stream. The buffer stays available
    /// for late subscribers, who replay then finish.
    pub fn finish11(&mut self) {
        self.finished = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debounce_trailing_only() {
        let mut debounce = Debounce11::new11(100, false, 0);
        debounce.request11(10);
        assert_eq!(debounce.send11("a", 0), None);
        assert_eq!(debounce.send11("b", 50), None);
        assert_eq!(debounce.send11("c", 120), None);
        assert_eq!(debounce.poll11(200), None);
        assert_eq!(debounce.poll11(220), Some("c"));
        assert_eq!(debounce.emitted11(), 1);
        assert_eq!(debounce.replaced11(), 2);
        // A later burst emits again.
        assert_eq!(debounce.send11("d", 500), None);
        assert_eq!(debounce.poll11(600), Some("d"));
        assert_eq!(debounce.emitted11(), 2);
    }

    #[test]
    fn debounce_leading_edge() {
        let mut debounce = Debounce11::new11(100, true, 0);
        debounce.request11(10);
        // First value of the burst emits at once.
        assert_eq!(debounce.send11(1, 0), Some(1));
        assert_eq!(debounce.send11(2, 30), None);
        assert_eq!(debounce.send11(3, 60), None);
        // The burst's last value emits after the quiet
        // period.
        assert_eq!(debounce.poll11(160), Some(3));
        // A single-value burst emits only the leading
        // value, no trailing duplicate.
        assert_eq!(debounce.send11(4, 500), Some(4));
        assert_eq!(debounce.poll11(700), None);
        assert_eq!(debounce.emitted11(), 3);
    }

    #[test]
    fn debounce_max_wait_forces_emission() {
        let mut debounce = Debounce11::new11(100, false, 250);
        debounce.request11(10);
        debounce.send11(1, 0);
        debounce.send11(2, 90);
        debounce.send11(3, 180);
        // Quiet period has not elapsed (last send 180),
        // but max_wait from burst start (0) forces it.
        assert_eq!(debounce.poll11(250), Some(3));
        // The next burst starts fresh.
        debounce.send11(4, 260);
        assert_eq!(debounce.poll11(360), Some(4));
    }

    #[test]
    fn debounce_demand_and_finish() {
        let mut debounce = Debounce11::new11(100, false, 0);
        debounce.send11(1, 0);
        // No demand: the due value waits.
        assert_eq!(debounce.poll11(200), None);
        debounce.request11(1);
        assert_eq!(debounce.poll11(200), Some(1));
        debounce.send11(2, 300);
        debounce.request11(1);
        // Finish flushes immediately.
        assert_eq!(debounce.finish11(), Some(2));
        assert_eq!(debounce.send11(3, 400), None);
    }

    #[test]
    fn flatmap_caps_and_queues() {
        let mut flat = FlatMap11::new11(2, 1);
        flat.request11(10);
        let first = flat.outer11(1).unwrap();
        let second = flat.outer11(2).unwrap();
        // Both slots busy: the next outer queues.
        assert_eq!(flat.outer11(3), None);
        assert_eq!(flat.queued11(), 1);
        // Past the queue cap: dropped.
        assert_eq!(flat.outer11(4), None);
        assert_eq!(flat.dropped11(), 1);
        assert_eq!(flat.inner_value11(first, 10), Some(10));
        assert_eq!(flat.inner_value11(second, 20), Some(20));
        // Completing the first inner starts the queued
        // outer value.
        let (third, value) = flat.inner_done11(first).unwrap();
        assert_eq!(value, 3);
        assert_eq!(flat.active11(), 2);
        assert_eq!(flat.inner_value11(third, 30), Some(30));
        assert_eq!(flat.forwarded11(), 3);
        assert_eq!(flat.started11(), 3);
    }

    #[test]
    fn flatmap_finish_and_demand() {
        let mut flat = FlatMap11::new11(1, 2);
        let inner = flat.outer11(1).unwrap();
        // No demand: inner values do not forward.
        assert_eq!(flat.inner_value11(inner, 5), None);
        flat.request11(1);
        assert_eq!(flat.inner_value11(inner, 5), Some(5));
        flat.outer_done11();
        assert!(!flat.is_finished11());
        assert_eq!(flat.inner_done11(inner), None);
        assert!(flat.is_finished11());
        // Outer values after finish drop.
        assert_eq!(flat.outer11(2), None);
        assert_eq!(flat.dropped11(), 1);
    }

    #[test]
    fn retry_backoff_schedule() {
        let mut retry = Retry11::new11(3, 100, 1000);
        assert_eq!(retry.fail11(true, 0.0), RetryDecision11::RetryAfter(100));
        assert_eq!(retry.fail11(true, 0.5), RetryDecision11::RetryAfter(300));
        assert_eq!(retry.fail11(true, 0.0), RetryDecision11::RetryAfter(400));
        assert_eq!(retry.fail11(true, 0.0), RetryDecision11::GiveUp);
        assert!(retry.gave_up11());
        assert_eq!(retry.attempts11(), 3);
        assert_eq!(retry.total_delay11(), 800);
        // Success resets.
        retry.succeed11();
        assert_eq!(retry.attempts11(), 0);
        assert_eq!(retry.fail11(true, 0.0), RetryDecision11::RetryAfter(100));
    }

    #[test]
    fn retry_cap_and_non_retryable() {
        let mut retry = Retry11::new11(10, 100, 250);
        assert_eq!(retry.fail11(true, 0.0), RetryDecision11::RetryAfter(100));
        assert_eq!(retry.fail11(true, 0.0), RetryDecision11::RetryAfter(200));
        assert_eq!(retry.fail11(true, 0.0), RetryDecision11::RetryAfter(250));
        assert_eq!(retry.fail11(true, 1.0), RetryDecision11::RetryAfter(500));
        assert_eq!(retry.fail11(false, 0.0), RetryDecision11::GiveUp);
        assert_eq!(retry.attempts11(), 4);
    }

    #[test]
    fn share_replay_for_late_subscribers() {
        let mut share = ShareReplay11::new11(2, false);
        let first = share.subscribe11();
        assert!(first.values.is_empty());
        assert_eq!(share.send11(1), 1);
        share.send11(2);
        share.send11(3);
        // Buffer holds the newest two.
        assert_eq!(share.buffered11(), 2);
        let late = share.subscribe11();
        assert_eq!(late.values, vec![2, 3]);
        assert!(!late.finished);
        assert_eq!(share.send11(4), 2);
        assert_eq!(share.delivered11(), 5);
    }

    #[test]
    fn share_disconnected_behavior() {
        let mut share = ShareReplay11::new11(3, false);
        // No subscribers and no disconnected buffering:
        // values drop.
        assert_eq!(share.send11(1), 0);
        assert_eq!(share.dropped_disconnected11(), 1);
        assert_eq!(share.buffered11(), 0);
        share.subscribe11();
        share.send11(2);
        share.unsubscribe11();
        assert!(!share.is_connected11());
        share.send11(3);
        assert_eq!(share.dropped_disconnected11(), 2);
        // With disconnected buffering, values wait for
        // the next subscriber.
        let mut buffering = ShareReplay11::new11(3, true);
        buffering.send11(7);
        buffering.send11(8);
        let replay = buffering.subscribe11();
        assert_eq!(replay.values, vec![7, 8]);
    }

    #[test]
    fn share_finish_replays_then_finishes() {
        let mut share = ShareReplay11::new11(2, true);
        share.send11("a");
        share.send11("b");
        share.finish11();
        let replay = share.subscribe11();
        assert_eq!(replay.values, vec!["a", "b"]);
        assert!(replay.finished);
        assert_eq!(share.send11("c"), 0);
    }
}
