//! Combine round 14 (Milestone 116):
//! `RetryPolicy14`, retry scheduling with
//! exponential backoff and deterministic jitter
//! (delay doubling with a cap, retryable error
//! classification, attempt budgets, total-delay
//! accounting); `ShareReplay14`, share/multicast
//! semantics (one upstream subscription shared
//! by all subscribers, the last values replayed
//! to late subscribers, upstream torn down when
//! the subscriber count reaches zero unless
//! kept alive); `TimerDrift14`, timer tick
//! scheduling anchored to absolute deadlines
//! (missed ticks coalesced or caught up per
//! policy, drift measured against the ideal
//! schedule); and `OperatorChain14`, a small
//! operator composition evaluator (map, filter,
//! and scan stages applied in order, failures
//! short-circuiting downstream stages, error
//! mapping at the chain boundary).

use std::collections::VecDeque;

// ---------------------------------------------------------------------
// Retry policy
// ---------------------------------------------------------------------

/// Error classes a retry policy distinguishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retryable14 {
    /// Transient: timeouts, connection resets,
    /// 5xx responses.
    Transient,
    /// Permanent: validation, 4xx responses,
    /// decode failures.
    Permanent,
}

/// Why a retry was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetryRefusal14 {
    /// The error class is not retryable.
    PermanentError,
    /// The attempt budget is spent.
    BudgetExhausted { attempts: u32 },
    /// The total elapsed budget would be
    /// exceeded by the next delay.
    DeadlineExceeded { elapsed_ms: u64 },
}

/// Exponential backoff with jitter. The delay
/// for attempt n (1-based) is
/// `min(cap, base * 2^(n-1))`, jittered by a
/// deterministic pseudo-random factor in
/// [0.5, 1.0) seeded per policy so tests and
/// replays agree.
#[derive(Debug, Clone)]
pub struct RetryPolicy14 {
    pub base_ms: u64,
    pub cap_ms: u64,
    pub max_attempts: u32,
    pub deadline_ms: Option<u64>,
    seed: u64,
}

impl RetryPolicy14 {
    pub fn new(base_ms: u64, cap_ms: u64, max_attempts: u32, seed: u64) -> Self {
        Self {
            base_ms,
            cap_ms,
            max_attempts,
            deadline_ms: None,
            seed,
        }
    }

    pub fn with_deadline(mut self, deadline_ms: u64) -> Self {
        self.deadline_ms = Some(deadline_ms);
        self
    }

    /// The un-jittered backoff for an attempt.
    pub fn raw_delay(&self, attempt: u32) -> u64 {
        let shift = attempt.saturating_sub(1).min(20);
        self.base_ms
            .saturating_mul(1u64 << shift)
            .min(self.cap_ms)
    }

    fn jitter_factor(&self, attempt: u32) -> f64 {
        // splitmix64 over (seed, attempt)
        let mut z = self.seed ^ (attempt as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        0.5 + (z % 500) as f64 / 1000.0
    }

    /// The jittered delay before retry `attempt`
    /// (1 = first retry).
    pub fn delay_for(&self, attempt: u32) -> u64 {
        (self.raw_delay(attempt) as f64 * self.jitter_factor(attempt)) as u64
    }

    /// Decide whether another attempt may run
    /// after `attempts_done` failures totalling
    /// `elapsed_ms`. On success returns the
    /// delay to wait before the next attempt.
    pub fn next_delay(
        &self,
        attempts_done: u32,
        elapsed_ms: u64,
        error: Retryable14,
    ) -> Result<u64, RetryRefusal14> {
        if error == Retryable14::Permanent {
            return Err(RetryRefusal14::PermanentError);
        }
        if attempts_done >= self.max_attempts {
            return Err(RetryRefusal14::BudgetExhausted {
                attempts: attempts_done,
            });
        }
        let delay = self.delay_for(attempts_done + 1);
        if let Some(deadline) = self.deadline_ms {
            if elapsed_ms + delay > deadline {
                return Err(RetryRefusal14::DeadlineExceeded { elapsed_ms });
            }
        }
        Ok(delay)
    }

    /// The full delay schedule for the budget:
    /// one delay per retry.
    pub fn schedule(&self) -> Vec<u64> {
        (1..=self.max_attempts).map(|a| self.delay_for(a)).collect()
    }
}

// ---------------------------------------------------------------------
// Share / multicast with replay
// ---------------------------------------------------------------------

/// Events a shared publisher emits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareEvent14 {
    Value(i64),
    Finished,
    Failed(String),
}

/// What happened on subscribe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscribeOutcome14 {
    /// Values replayed to the new subscriber.
    pub replayed: Vec<ShareEvent14>,
    /// Whether this subscription started the
    /// upstream.
    pub started_upstream: bool,
    /// Whether the stream already terminated;
    /// the replay carries the terminal event.
    pub already_terminated: bool,
}

/// Share semantics: the first subscriber starts
/// the upstream; later subscribers share it and
/// receive the last `replay_capacity` values at
/// once. When the subscriber count reaches
/// zero the upstream is torn down (unless
/// `keep_alive`), and the replay buffer clears.
/// A terminal event ends the stream for
/// everyone; subscribers arriving after
/// termination get the replay plus the terminal
/// event without restarting the upstream.
#[derive(Debug, Clone)]
pub struct ShareReplay14 {
    replay_capacity: usize,
    keep_alive: bool,
    buffer: VecDeque<ShareEvent14>,
    subscribers: usize,
    upstream_starts: u64,
    upstream_teardowns: u64,
    terminal: Option<ShareEvent14>,
}

impl ShareReplay14 {
    pub fn new(replay_capacity: usize, keep_alive: bool) -> Self {
        Self {
            replay_capacity,
            keep_alive,
            buffer: VecDeque::new(),
            subscribers: 0,
            upstream_starts: 0,
            upstream_teardowns: 0,
            terminal: None,
        }
    }

    pub fn subscribe(&mut self) -> SubscribeOutcome14 {
        if let Some(terminal) = &self.terminal {
            let mut replayed: Vec<ShareEvent14> = self.buffer.iter().cloned().collect();
            replayed.push(terminal.clone());
            return SubscribeOutcome14 {
                replayed,
                started_upstream: false,
                already_terminated: true,
            };
        }
        let started = self.subscribers == 0;
        if started {
            self.upstream_starts += 1;
        }
        self.subscribers += 1;
        SubscribeOutcome14 {
            replayed: self.buffer.iter().cloned().collect(),
            started_upstream: started,
            already_terminated: false,
        }
    }

    /// Deliver an upstream event to all current
    /// subscribers; returns the delivery count.
    /// Values enter the replay buffer (bounded);
    /// terminal events end the stream.
    pub fn emit(&mut self, event: ShareEvent14) -> usize {
        if self.terminal.is_some() {
            return 0;
        }
        match &event {
            ShareEvent14::Value(_) => {
                if self.replay_capacity > 0 {
                    self.buffer.push_back(event);
                    while self.buffer.len() > self.replay_capacity {
                        self.buffer.pop_front();
                    }
                }
            }
            ShareEvent14::Finished | ShareEvent14::Failed(_) => {
                self.terminal = Some(event);
                let delivered = self.subscribers;
                self.subscribers = 0;
                return delivered;
            }
        }
        self.subscribers
    }

    /// One subscriber leaves. Reaching zero
    /// tears the upstream down and clears the
    /// replay buffer unless keep-alive.
    pub fn unsubscribe(&mut self) {
        if self.subscribers == 0 {
            return;
        }
        self.subscribers -= 1;
        if self.subscribers == 0 && self.terminal.is_none() && !self.keep_alive {
            self.upstream_teardowns += 1;
            self.buffer.clear();
        }
    }

    pub fn subscribers(&self) -> usize {
        self.subscribers
    }

    pub fn upstream_starts(&self) -> u64 {
        self.upstream_starts
    }

    pub fn upstream_teardowns(&self) -> u64 {
        self.upstream_teardowns
    }

    pub fn buffered(&self) -> Vec<ShareEvent14> {
        self.buffer.iter().cloned().collect()
    }
}

// ---------------------------------------------------------------------
// Timer drift correction
// ---------------------------------------------------------------------

/// What to do when ticks were missed while the
/// consumer was busy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissedTickPolicy14 {
    /// Emit one tick for all missed deadlines.
    Coalesce,
    /// Emit one tick per missed deadline.
    CatchUp,
}

/// One emitted tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tick14 {
    /// 1-based tick number on the ideal
    /// schedule.
    pub number: u64,
    /// The ideal deadline (start + number *
    /// interval).
    pub deadline_ms: u64,
    /// How late the tick fired.
    pub lateness_ms: u64,
}

/// A timer anchored to absolute deadlines: tick
/// n is due at start + n * interval regardless
/// of when earlier ticks were processed, so
/// processing time never accumulates drift.
/// `poll` emits every tick due by `now_ms`
/// (coalesced or caught up per policy) and
/// reports each tick's lateness.
#[derive(Debug, Clone)]
pub struct TimerDrift14 {
    start_ms: u64,
    interval_ms: u64,
    policy: MissedTickPolicy14,
    next_tick: u64,
    max_lateness_ms: u64,
    emitted: u64,
}

impl TimerDrift14 {
    pub fn new(start_ms: u64, interval_ms: u64, policy: MissedTickPolicy14) -> Self {
        Self {
            start_ms,
            interval_ms: interval_ms.max(1),
            policy,
            next_tick: 1,
            max_lateness_ms: 0,
            emitted: 0,
        }
    }

    pub fn deadline_of(&self, tick: u64) -> u64 {
        self.start_ms + tick * self.interval_ms
    }

    /// Ticks due by `now_ms` that have not been
    /// emitted.
    pub fn due_count(&self, now_ms: u64) -> u64 {
        if now_ms < self.deadline_of(self.next_tick) {
            return 0;
        }
        let last_due = (now_ms - self.start_ms) / self.interval_ms;
        last_due + 1 - self.next_tick
    }

    pub fn poll(&mut self, now_ms: u64) -> Vec<Tick14> {
        let due = self.due_count(now_ms);
        if due == 0 {
            return Vec::new();
        }
        let mut ticks = Vec::new();
        match self.policy {
            MissedTickPolicy14::CatchUp => {
                for _ in 0..due {
                    let deadline = self.deadline_of(self.next_tick);
                    let lateness = now_ms - deadline;
                    self.max_lateness_ms = self.max_lateness_ms.max(lateness);
                    ticks.push(Tick14 {
                        number: self.next_tick,
                        deadline_ms: deadline,
                        lateness_ms: lateness,
                    });
                    self.next_tick += 1;
                    self.emitted += 1;
                }
            }
            MissedTickPolicy14::Coalesce => {
                let latest = self.next_tick + due - 1;
                let deadline = self.deadline_of(latest);
                let lateness = now_ms - deadline;
                self.max_lateness_ms = self.max_lateness_ms.max(lateness);
                ticks.push(Tick14 {
                    number: latest,
                    deadline_ms: deadline,
                    lateness_ms: lateness,
                });
                self.next_tick = latest + 1;
                self.emitted += 1;
            }
        }
        ticks
    }

    /// Milliseconds until the next tick is due.
    pub fn time_until_next(&self, now_ms: u64) -> u64 {
        self.deadline_of(self.next_tick).saturating_sub(now_ms)
    }

    pub fn max_lateness_ms(&self) -> u64 {
        self.max_lateness_ms
    }

    pub fn emitted(&self) -> u64 {
        self.emitted
    }
}

// ---------------------------------------------------------------------
// Operator chain composition
// ---------------------------------------------------------------------

/// One stage in an operator chain over i64
/// values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage14 {
    /// v -> v * factor + offset.
    Map { factor: i64, offset: i64 },
    /// Keep values >= threshold.
    FilterAtLeast { threshold: i64 },
    /// Running sum; emits the accumulator.
    Scan,
    /// Fail the chain when a value equals this.
    FailOn { value: i64, message: String },
}

/// The outcome of running a chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChainOutcome14 {
    Values(Vec<i64>),
    Failed { message: String, emitted_before_failure: Vec<i64> },
}

/// An ordered operator chain. Stages apply in
/// order; a failure stops the chain at that
/// input value, and values already emitted are
/// reported with the failure (downstream sees
/// the values, then the failure).
#[derive(Debug, Clone)]
pub struct OperatorChain14 {
    stages: Vec<Stage14>,
}

impl OperatorChain14 {
    pub fn new(stages: Vec<Stage14>) -> Self {
        Self { stages }
    }

    pub fn run(&self, inputs: &[i64]) -> ChainOutcome14 {
        let mut emitted = Vec::new();
        let mut scan_acc = 0i64;
        for input in inputs {
            let mut value = *input;
            let mut keep = true;
            for stage in &self.stages {
                match stage {
                    Stage14::Map { factor, offset } => {
                        value = value * factor + offset;
                    }
                    Stage14::FilterAtLeast { threshold } => {
                        if value < *threshold {
                            keep = false;
                            break;
                        }
                    }
                    Stage14::Scan => {
                        scan_acc += value;
                        value = scan_acc;
                    }
                    Stage14::FailOn { value: bad, message } => {
                        if value == *bad {
                            return ChainOutcome14::Failed {
                                message: message.clone(),
                                emitted_before_failure: emitted,
                            };
                        }
                    }
                }
            }
            if keep {
                emitted.push(value);
            }
        }
        ChainOutcome14::Values(emitted)
    }

    /// Map a failure message at the chain
    /// boundary (the `mapError` operator): the
    /// values and failure position are preserved,
    /// only the message changes.
    pub fn run_mapped(&self, inputs: &[i64], map_error: impl Fn(&str) -> String) -> ChainOutcome14 {
        match self.run(inputs) {
            ChainOutcome14::Values(v) => ChainOutcome14::Values(v),
            ChainOutcome14::Failed {
                message,
                emitted_before_failure,
            } => ChainOutcome14::Failed {
                message: map_error(&message),
                emitted_before_failure,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_backoff_doubles_to_cap() {
        let policy = RetryPolicy14::new(100, 1_000, 5, 42);
        assert_eq!(policy.raw_delay(1), 100);
        assert_eq!(policy.raw_delay(2), 200);
        assert_eq!(policy.raw_delay(3), 400);
        assert_eq!(policy.raw_delay(4), 800);
        assert_eq!(policy.raw_delay(5), 1_000);
        // Jitter keeps delays within [50%, 100%)
        // of the raw delay.
        for attempt in 1..=5 {
            let d = policy.delay_for(attempt);
            let raw = policy.raw_delay(attempt);
            assert!(d >= raw / 2 && d < raw, "attempt {attempt}: {d} vs {raw}");
        }
        // Same seed, same schedule.
        let again = RetryPolicy14::new(100, 1_000, 5, 42);
        assert_eq!(policy.schedule(), again.schedule());
    }

    #[test]
    fn retry_budget_and_deadline_refuse() {
        let policy = RetryPolicy14::new(100, 1_000, 2, 7).with_deadline(250);
        assert!(policy.next_delay(0, 0, Retryable14::Transient).is_ok());
        assert_eq!(
            policy.next_delay(2, 0, Retryable14::Transient),
            Err(RetryRefusal14::BudgetExhausted { attempts: 2 })
        );
        assert_eq!(
            policy.next_delay(0, 0, Retryable14::Permanent),
            Err(RetryRefusal14::PermanentError)
        );
        // Elapsed 240 + any delay >= 50 exceeds
        // the 250 deadline.
        assert!(matches!(
            policy.next_delay(0, 240, Retryable14::Transient),
            Err(RetryRefusal14::DeadlineExceeded { .. })
        ));
    }

    #[test]
    fn share_starts_upstream_once_and_replays() {
        let mut share = ShareReplay14::new(2, false);
        let first = share.subscribe();
        assert!(first.started_upstream);
        assert!(first.replayed.is_empty());
        assert_eq!(share.emit(ShareEvent14::Value(1)), 1);
        assert_eq!(share.emit(ShareEvent14::Value(2)), 1);
        assert_eq!(share.emit(ShareEvent14::Value(3)), 1);
        let late = share.subscribe();
        assert!(!late.started_upstream);
        // Only the last two values replay.
        assert_eq!(
            late.replayed,
            vec![ShareEvent14::Value(2), ShareEvent14::Value(3)]
        );
        assert_eq!(share.emit(ShareEvent14::Value(4)), 2);
        assert_eq!(share.upstream_starts(), 1);
    }

    #[test]
    fn share_tears_down_at_zero_subscribers() {
        let mut share = ShareReplay14::new(3, false);
        share.subscribe();
        share.emit(ShareEvent14::Value(9));
        share.unsubscribe();
        assert_eq!(share.upstream_teardowns(), 1);
        assert!(share.buffered().is_empty());
        // A new subscriber restarts the upstream
        // with an empty replay.
        let again = share.subscribe();
        assert!(again.started_upstream);
        assert!(again.replayed.is_empty());
        assert_eq!(share.upstream_starts(), 2);
    }

    #[test]
    fn share_keep_alive_holds_the_buffer() {
        let mut share = ShareReplay14::new(3, true);
        share.subscribe();
        share.emit(ShareEvent14::Value(9));
        share.unsubscribe();
        assert_eq!(share.upstream_teardowns(), 0);
        let again = share.subscribe();
        assert_eq!(again.replayed, vec![ShareEvent14::Value(9)]);
    }

    #[test]
    fn share_terminal_reaches_late_subscribers() {
        let mut share = ShareReplay14::new(2, false);
        share.subscribe();
        share.emit(ShareEvent14::Value(1));
        assert_eq!(share.emit(ShareEvent14::Finished), 1);
        assert_eq!(share.subscribers(), 0);
        let late = share.subscribe();
        assert!(late.already_terminated);
        assert_eq!(
            late.replayed,
            vec![ShareEvent14::Value(1), ShareEvent14::Finished]
        );
        // No further emissions after termination.
        assert_eq!(share.emit(ShareEvent14::Value(2)), 0);
    }

    #[test]
    fn timer_anchors_to_absolute_deadlines() {
        let mut timer = TimerDrift14::new(0, 100, MissedTickPolicy14::CatchUp);
        assert_eq!(timer.poll(50), vec![]);
        let ticks = timer.poll(250);
        assert_eq!(ticks.len(), 2);
        assert_eq!(
            ticks[0],
            Tick14 { number: 1, deadline_ms: 100, lateness_ms: 150 }
        );
        assert_eq!(
            ticks[1],
            Tick14 { number: 2, deadline_ms: 200, lateness_ms: 50 }
        );
        // Processing time does not shift later
        // deadlines.
        assert_eq!(timer.time_until_next(250), 50);
        assert_eq!(timer.poll(300).len(), 1);
        assert_eq!(timer.max_lateness_ms(), 150);
    }

    #[test]
    fn timer_coalesces_missed_ticks() {
        let mut timer = TimerDrift14::new(1_000, 100, MissedTickPolicy14::Coalesce);
        let ticks = timer.poll(1_450);
        assert_eq!(ticks.len(), 1);
        assert_eq!(
            ticks[0],
            Tick14 { number: 4, deadline_ms: 1_400, lateness_ms: 50 }
        );
        assert_eq!(timer.due_count(1_450), 0);
        assert_eq!(timer.emitted(), 1);
    }

    #[test]
    fn chain_applies_stages_in_order() {
        let chain = OperatorChain14::new(vec![
            Stage14::Map { factor: 2, offset: 1 },
            Stage14::FilterAtLeast { threshold: 5 },
            Stage14::Scan,
        ]);
        // 1->3 (filtered), 2->5, 3->7; scan: 5, 12.
        assert_eq!(
            chain.run(&[1, 2, 3]),
            ChainOutcome14::Values(vec![5, 12])
        );
    }

    #[test]
    fn chain_failure_short_circuits_with_prior_values() {
        let chain = OperatorChain14::new(vec![
            Stage14::Map { factor: 1, offset: 0 },
            Stage14::FailOn {
                value: 13,
                message: "unlucky".to_string(),
            },
        ]);
        assert_eq!(
            chain.run(&[1, 2, 13, 4]),
            ChainOutcome14::Failed {
                message: "unlucky".to_string(),
                emitted_before_failure: vec![1, 2]
            }
        );
        assert_eq!(
            chain.run_mapped(&[13], |m| format!("mapped: {m}")),
            ChainOutcome14::Failed {
                message: "mapped: unlucky".to_string(),
                emitted_before_failure: vec![]
            }
        );
    }

    #[test]
    fn chain_scan_accumulates_across_inputs() {
        let chain = OperatorChain14::new(vec![Stage14::Scan]);
        assert_eq!(
            chain.run(&[1, 2, 3, 4]),
            ChainOutcome14::Values(vec![1, 3, 6, 10])
        );
    }
}
