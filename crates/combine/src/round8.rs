//! Combine round 8 (Milestone 92): retry with exponential
//! backoff scheduling over the round 4 event channel.
//! Round 4's `retry4` resubscribes immediately; this round
//! spaces attempts out on the round 7 virtual scheduler:
//! each retry waits `initial * multiplier^(n-1)`, capped,
//! plus deterministic seeded jitter, and an optional
//! absolute deadline can refuse a retry that would start
//! too late. Values from every attempt pass through the
//! round 7 output gate, so downstream demand is honored
//! across attempts; a retryable failure is swallowed while
//! its retry is pending, and only the final failure (or a
//! non-retryable one) reaches downstream.

use crate::round4::{Demand4, Event4};
use crate::round7::{OutGate7, VirtualScheduler7};

/// Scheduler id of the single pending retry.
const RETRY_ID8: u64 = 1;

// ---------------------------------------------------------------------
// Backoff policy
// ---------------------------------------------------------------------

/// Exponential backoff parameters. Delays are in
/// milliseconds on the caller's clock. `multiplier_permille`
/// and `jitter_permille` are thousandths: 1000 is 1.0x.
/// `max_delay_ms` caps the exponential base; 0 means no
/// cap. `deadline_ms`, when set, is an absolute time on
/// the same clock: a retry is scheduled only when its
/// start time is at or before the deadline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackoffPolicy8 {
    pub initial_delay_ms: u64,
    pub multiplier_permille: u32,
    pub max_delay_ms: u64,
    pub max_retries: u32,
    pub jitter_permille: u32,
    pub seed: u64,
    pub deadline_ms: Option<u64>,
}

impl BackoffPolicy8 {
    pub fn new8(
        initial_delay_ms: u64,
        multiplier_permille: u32,
        max_delay_ms: u64,
        max_retries: u32,
        jitter_permille: u32,
        seed: u64,
        deadline_ms: Option<u64>,
    ) -> Self {
        Self {
            initial_delay_ms,
            multiplier_permille,
            max_delay_ms,
            max_retries,
            jitter_permille,
            seed,
            deadline_ms,
        }
    }

    /// Check the policy's invariants: with retries enabled
    /// the initial delay must be positive, the multiplier
    /// at least 1.0x, the cap (when set) at least the
    /// initial delay, and jitter at most 100% of the base.
    pub fn validate8(&self) -> Result<(), String> {
        if self.max_retries > 0 && self.initial_delay_ms == 0 {
            return Err("initial_delay_ms must be positive when max_retries > 0".to_string());
        }
        if self.multiplier_permille < 1000 {
            return Err("multiplier_permille must be at least 1000 (1.0x)".to_string());
        }
        if self.max_delay_ms != 0 && self.max_delay_ms < self.initial_delay_ms {
            return Err("max_delay_ms must be 0 (no cap) or at least initial_delay_ms".to_string());
        }
        if self.jitter_permille > 1000 {
            return Err("jitter_permille must be at most 1000 (100% of the base delay)".to_string());
        }
        Ok(())
    }

    fn cap8(&self) -> u128 {
        if self.max_delay_ms == 0 {
            u64::MAX as u128
        } else {
            self.max_delay_ms as u128
        }
    }

    /// The exponential base for a 1-based retry index,
    /// before jitter: `initial * multiplier^(index-1)`,
    /// capped at `max_delay_ms`. Index 0 yields 0.
    pub fn base_delay8(&self, retry_index: u32) -> u64 {
        if retry_index == 0 {
            return 0;
        }
        let cap = self.cap8();
        let multiplier = self.multiplier_permille.max(1000) as u128;
        let mut base = self.initial_delay_ms as u128;
        for _ in 1..retry_index {
            base = base.saturating_mul(multiplier) / 1000;
            if base >= cap {
                base = cap;
                break;
            }
        }
        base.min(cap) as u64
    }

    /// Deterministic jitter for a retry index, in
    /// `[0, jitter_permille/1000 * base]`, from a seeded
    /// xorshift keyed by `(seed, index)`: the same policy
    /// always produces the same delays.
    fn jitter8(&self, retry_index: u32, base: u64) -> u64 {
        let max_jitter = (base as u128 * self.jitter_permille.min(1000) as u128 / 1000) as u64;
        if max_jitter == 0 {
            return 0;
        }
        let mut state = self
            .seed
            .wrapping_add(0x9E37_79B9_7F4A_7C15u64.wrapping_mul(retry_index as u64 + 1));
        if state == 0 {
            state = 0x2545_F491_4F6C_DD1D;
        }
        for _ in 0..3 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
        }
        state % (max_jitter + 1)
    }

    /// The full delay before a 1-based retry: the capped
    /// exponential base plus its jitter. The jitter rides
    /// on top of the cap, so the total can exceed
    /// `max_delay_ms` by up to the jitter bound.
    pub fn delay_for_retry8(&self, retry_index: u32) -> u64 {
        let base = self.base_delay8(retry_index);
        base.saturating_add(self.jitter8(retry_index, base))
    }
}

// ---------------------------------------------------------------------
// Retry state machine
// ---------------------------------------------------------------------

/// What the caller should do after a `start8`, `push8`, or
/// `advance8` call: begin attempt `attempt` (1-based), or
/// nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryAction8 {
    StartAttempt { attempt: u32 },
    None,
}

/// Retry with exponential backoff as a caller-driven state
/// machine. `start8` begins attempt 1. The caller feeds
/// the current attempt's events to `push8` and moves the
/// clock with `advance8`; when a retry comes due,
/// `advance8` answers `StartAttempt` and the caller runs
/// the next attempt, feeding its events to `push8` again.
/// A retryable failure with retries left (and room before
/// the deadline) is swallowed and its retry scheduled on
/// the virtual scheduler; any other failure is emitted
/// downstream and ends the stream. Values pass through
/// the output gate, so they wait for downstream demand
/// across attempts. Events pushed while a retry is
/// pending belong to the dead attempt and are dropped.
pub struct RetryBackoff8<T, E> {
    policy: BackoffPolicy8,
    retryable: Box<dyn Fn(&E) -> bool>,
    scheduler: VirtualScheduler7,
    gate: OutGate7<T, E>,
    started: bool,
    done: bool,
    cancelled: bool,
    waiting: bool,
    attempts_started: u32,
    retries_scheduled: u32,
    failures_seen: u32,
    next_retry_at: Option<u64>,
}

impl<T, E> RetryBackoff8<T, E> {
    /// Build the machine. The policy is assumed valid
    /// (see `BackoffPolicy8::validate8`); delay math
    /// clamps an undersized multiplier rather than
    /// shrinking delays.
    pub fn new8(policy: BackoffPolicy8, retryable: impl Fn(&E) -> bool + 'static) -> Self {
        Self {
            policy,
            retryable: Box::new(retryable),
            scheduler: VirtualScheduler7::new(),
            gate: OutGate7::new(),
            started: false,
            done: false,
            cancelled: false,
            waiting: false,
            attempts_started: 0,
            retries_scheduled: 0,
            failures_seen: 0,
            next_retry_at: None,
        }
    }

    pub fn policy8(&self) -> &BackoffPolicy8 {
        &self.policy
    }

    /// Add downstream demand; returns newly deliverable
    /// events. After cancellation nothing is delivered.
    pub fn request8(&mut self, demand: Demand4) -> Vec<Event4<T, E>> {
        if self.cancelled {
            return Vec::new();
        }
        self.gate.request(demand)
    }

    /// Begin attempt 1 at `now_ms`. A second start, or a
    /// start after cancellation or completion, does
    /// nothing.
    pub fn start8(&mut self, now_ms: u64) -> RetryAction8 {
        if self.started || self.cancelled || self.done {
            return RetryAction8::None;
        }
        self.started = true;
        self.attempts_started = 1;
        self.scheduler.advance(now_ms);
        RetryAction8::StartAttempt { attempt: 1 }
    }

    /// Feed one event from the current attempt at
    /// `now_ms`. Values and a finished completion pass
    /// through the gate; a finished completion ends the
    /// stream without retrying. A failure is swallowed
    /// and its retry scheduled when it is retryable,
    /// retries remain, and the retry would start at or
    /// before the deadline; otherwise the failure is
    /// emitted and the stream ends.
    pub fn push8(
        &mut self,
        event: Event4<T, E>,
        now_ms: u64,
    ) -> (Vec<Event4<T, E>>, RetryAction8) {
        if self.cancelled || self.done || !self.started || self.waiting {
            return (Vec::new(), RetryAction8::None);
        }
        match event {
            Event4::Value(_) => (self.gate.emit(event), RetryAction8::None),
            Event4::Finished => {
                self.done = true;
                (self.gate.emit(Event4::Finished), RetryAction8::None)
            }
            Event4::Failure(error) => {
                self.failures_seen += 1;
                let retry_index = self.retries_scheduled + 1;
                let fire_at = now_ms.saturating_add(self.policy.delay_for_retry8(retry_index));
                let before_deadline = self
                    .policy
                    .deadline_ms
                    .map_or(true, |deadline| fire_at <= deadline);
                if (self.retryable)(&error)
                    && self.retries_scheduled < self.policy.max_retries
                    && before_deadline
                {
                    self.retries_scheduled += 1;
                    self.waiting = true;
                    self.next_retry_at = Some(fire_at);
                    self.scheduler.schedule(RETRY_ID8, fire_at);
                    (Vec::new(), RetryAction8::None)
                } else {
                    self.done = true;
                    (self.gate.emit(Event4::Failure(error)), RetryAction8::None)
                }
            }
        }
    }

    /// Move the clock to `now_ms`. When the pending retry
    /// comes due, the next attempt starts: the attempt
    /// counter increments and `StartAttempt` is returned.
    /// No attempt starts before its due time.
    pub fn advance8(&mut self, now_ms: u64) -> (Vec<Event4<T, E>>, RetryAction8) {
        if self.cancelled || self.done || !self.started {
            return (Vec::new(), RetryAction8::None);
        }
        let due = self.scheduler.advance(now_ms);
        if self.waiting && due.contains(&RETRY_ID8) {
            self.waiting = false;
            self.next_retry_at = None;
            self.attempts_started += 1;
            return (
                Vec::new(),
                RetryAction8::StartAttempt {
                    attempt: self.attempts_started,
                },
            );
        }
        (Vec::new(), RetryAction8::None)
    }

    /// Stop everything: no further attempts start and no
    /// further events are delivered, including values
    /// already buffered in the gate.
    pub fn cancel8(&mut self) {
        self.cancelled = true;
        self.waiting = false;
        self.next_retry_at = None;
        self.scheduler.cancel(RETRY_ID8);
    }

    pub fn attempts_started8(&self) -> u32 {
        self.attempts_started
    }

    pub fn retries_scheduled8(&self) -> u32 {
        self.retries_scheduled
    }

    pub fn failures_seen8(&self) -> u32 {
        self.failures_seen
    }

    pub fn next_retry_at8(&self) -> Option<u64> {
        self.next_retry_at
    }

    pub fn is_done8(&self) -> bool {
        self.done || self.cancelled
    }

    pub fn is_cancelled8(&self) -> bool {
        self.cancelled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy8() -> BackoffPolicy8 {
        BackoffPolicy8::new8(100, 2000, 1000, 3, 0, 42, None)
    }

    fn machine8(policy: BackoffPolicy8) -> RetryBackoff8<i32, String> {
        let mut machine = RetryBackoff8::new8(policy, |e: &String| e.starts_with("retry"));
        machine.request8(Demand4::unlimited());
        machine
    }

    #[test]
    fn delay_grows_and_caps() {
        let policy = BackoffPolicy8::new8(100, 2000, 250, 5, 0, 1, None);
        assert_eq!(policy.delay_for_retry8(0), 0);
        assert_eq!(policy.delay_for_retry8(1), 100);
        assert_eq!(policy.delay_for_retry8(2), 200);
        assert_eq!(policy.delay_for_retry8(3), 250);
        assert_eq!(policy.delay_for_retry8(4), 250);
        assert_eq!(policy.base_delay8(3), 250);
        // A 1.0x multiplier holds the delay flat.
        let flat = BackoffPolicy8::new8(50, 1000, 0, 5, 0, 1, None);
        assert_eq!(flat.delay_for_retry8(3), 50);
        // A 1.5x multiplier compounds in permille steps.
        let half = BackoffPolicy8::new8(100, 1500, 0, 5, 0, 1, None);
        assert_eq!(half.delay_for_retry8(2), 150);
        assert_eq!(half.delay_for_retry8(3), 225);
    }

    #[test]
    fn jitter_is_deterministic_and_bounded() {
        let policy = BackoffPolicy8::new8(100, 2000, 0, 6, 500, 42, None);
        let same = BackoffPolicy8::new8(100, 2000, 0, 6, 500, 42, None);
        let other_seed = BackoffPolicy8::new8(100, 2000, 0, 6, 500, 7, None);
        let mut differs = false;
        for index in 1..=6u32 {
            let delay = policy.delay_for_retry8(index);
            assert_eq!(delay, same.delay_for_retry8(index));
            let base = policy.base_delay8(index);
            assert!(delay >= base, "delay {delay} below base {base}");
            assert!(
                delay <= base + base / 2,
                "delay {delay} above jitter bound for base {base}"
            );
            if delay != other_seed.delay_for_retry8(index) {
                differs = true;
            }
        }
        assert!(differs, "different seeds should give different jitter");
        // Zero jitter is exactly the base.
        let plain = BackoffPolicy8::new8(100, 2000, 0, 6, 0, 42, None);
        for index in 1..=4u32 {
            assert_eq!(plain.delay_for_retry8(index), plain.base_delay8(index));
        }
    }

    #[test]
    fn policy_validation_rejects_bad_shapes() {
        assert!(policy8().validate8().is_ok());
        assert!(BackoffPolicy8::new8(0, 2000, 1000, 3, 0, 1, None)
            .validate8()
            .is_err());
        // Zero initial delay is fine with no retries.
        assert!(BackoffPolicy8::new8(0, 2000, 1000, 0, 0, 1, None)
            .validate8()
            .is_ok());
        assert!(BackoffPolicy8::new8(100, 999, 1000, 3, 0, 1, None)
            .validate8()
            .is_err());
        assert!(BackoffPolicy8::new8(100, 2000, 50, 3, 0, 1, None)
            .validate8()
            .is_err());
        assert!(BackoffPolicy8::new8(100, 2000, 1000, 3, 1001, 1, None)
            .validate8()
            .is_err());
    }

    #[test]
    fn retry_succeeds_after_failures_with_timing() {
        let mut machine = machine8(policy8());
        assert_eq!(machine.start8(0), RetryAction8::StartAttempt { attempt: 1 });
        assert_eq!(machine.start8(0), RetryAction8::None);
        // Attempt 1 fails at 10: retry 1 waits 100ms.
        let (out, action) = machine.push8(Event4::Failure("retry me".to_string()), 10);
        assert!(out.is_empty());
        assert_eq!(action, RetryAction8::None);
        assert_eq!(machine.next_retry_at8(), Some(110));
        assert_eq!(machine.retries_scheduled8(), 1);
        assert_eq!(machine.attempts_started8(), 1);
        // No attempt before the due time.
        let (_, action) = machine.advance8(109);
        assert_eq!(action, RetryAction8::None);
        let (_, action) = machine.advance8(110);
        assert_eq!(action, RetryAction8::StartAttempt { attempt: 2 });
        assert_eq!(machine.next_retry_at8(), None);
        // Attempt 2 fails at 120: retry 2 waits 200ms.
        let (out, _) = machine.push8(Event4::Failure("retry again".to_string()), 120);
        assert!(out.is_empty());
        assert_eq!(machine.next_retry_at8(), Some(320));
        let (_, action) = machine.advance8(320);
        assert_eq!(action, RetryAction8::StartAttempt { attempt: 3 });
        // Attempt 3 succeeds.
        let (out, _) = machine.push8(Event4::Value(7), 330);
        assert_eq!(out, vec![Event4::Value(7)]);
        let (out, _) = machine.push8(Event4::Finished, 340);
        assert_eq!(out, vec![Event4::Finished]);
        assert!(machine.is_done8());
        assert_eq!(machine.attempts_started8(), 3);
        assert_eq!(machine.retries_scheduled8(), 2);
        assert_eq!(machine.failures_seen8(), 2);
    }

    #[test]
    fn non_retryable_failure_passes_immediately() {
        let mut machine = machine8(policy8());
        machine.start8(0);
        let (out, action) = machine.push8(Event4::Failure("fatal".to_string()), 5);
        assert_eq!(out, vec![Event4::Failure("fatal".to_string())]);
        assert_eq!(action, RetryAction8::None);
        assert!(machine.is_done8());
        assert_eq!(machine.retries_scheduled8(), 0);
        assert_eq!(machine.next_retry_at8(), None);
        // The stream is over: later events drop.
        let (out, _) = machine.push8(Event4::Value(1), 6);
        assert!(out.is_empty());
    }

    #[test]
    fn retries_exhausted_emits_last_failure() {
        let mut machine = machine8(BackoffPolicy8::new8(100, 1000, 0, 1, 0, 1, None));
        machine.start8(0);
        let (out, _) = machine.push8(Event4::Failure("retry first".to_string()), 0);
        assert!(out.is_empty());
        let (_, action) = machine.advance8(100);
        assert_eq!(action, RetryAction8::StartAttempt { attempt: 2 });
        let (out, _) = machine.push8(Event4::Failure("retry last".to_string()), 110);
        assert_eq!(out, vec![Event4::Failure("retry last".to_string())]);
        assert!(machine.is_done8());
        assert_eq!(machine.attempts_started8(), 2);
        assert_eq!(machine.failures_seen8(), 2);
        // Zero retries: the first failure is final.
        let mut machine = machine8(BackoffPolicy8::new8(100, 1000, 0, 0, 0, 1, None));
        machine.start8(0);
        let (out, _) = machine.push8(Event4::Failure("retry never".to_string()), 0);
        assert_eq!(out, vec![Event4::Failure("retry never".to_string())]);
    }

    #[test]
    fn deadline_blocks_late_retry() {
        let policy = BackoffPolicy8::new8(100, 1000, 0, 3, 0, 1, Some(150));
        let mut machine = machine8(policy);
        machine.start8(0);
        // Failing at 100 would retry at 200, past the
        // deadline: the failure is emitted instead.
        let (out, _) = machine.push8(Event4::Failure("retry late".to_string()), 100);
        assert_eq!(out, vec![Event4::Failure("retry late".to_string())]);
        assert!(machine.is_done8());
        // Failing at 50 retries at 150, exactly at the
        // deadline: allowed.
        let policy = BackoffPolicy8::new8(100, 1000, 0, 3, 0, 1, Some(150));
        let mut machine = machine8(policy);
        machine.start8(0);
        let (out, _) = machine.push8(Event4::Failure("retry in time".to_string()), 50);
        assert!(out.is_empty());
        assert_eq!(machine.next_retry_at8(), Some(150));
        let (_, action) = machine.advance8(150);
        assert_eq!(action, RetryAction8::StartAttempt { attempt: 2 });
    }

    #[test]
    fn cancel_during_wait_stops_everything() {
        let mut machine = machine8(policy8());
        machine.start8(0);
        let (out, _) = machine.push8(Event4::Value(1), 1);
        assert_eq!(out, vec![Event4::Value(1)]);
        machine.push8(Event4::Failure("retry me".to_string()), 10);
        assert_eq!(machine.next_retry_at8(), Some(110));
        machine.cancel8();
        assert!(machine.is_done8());
        assert!(machine.is_cancelled8());
        assert_eq!(machine.next_retry_at8(), None);
        let (out, action) = machine.advance8(10_000);
        assert!(out.is_empty());
        assert_eq!(action, RetryAction8::None);
        assert_eq!(machine.attempts_started8(), 1);
        let (out, _) = machine.push8(Event4::Value(2), 10_001);
        assert!(out.is_empty());
        assert!(machine.request8(Demand4::unlimited()).is_empty());
    }

    #[test]
    fn demand_gates_values_across_attempts() {
        let mut machine = RetryBackoff8::<i32, String>::new8(policy8(), |_| true);
        machine.start8(0);
        // No demand: the value buffers in the gate.
        let (out, _) = machine.push8(Event4::Value(1), 1);
        assert!(out.is_empty());
        let out = machine.request8(Demand4::max(1));
        assert_eq!(out, vec![Event4::Value(1)]);
        // Demand exhausted again; a swallowed failure
        // does not disturb the buffered value.
        let (out, _) = machine.push8(Event4::Value(2), 2);
        assert!(out.is_empty());
        let (out, _) = machine.push8(Event4::Failure("flaky".to_string()), 3);
        assert!(out.is_empty());
        let (_, action) = machine.advance8(103);
        assert_eq!(action, RetryAction8::StartAttempt { attempt: 2 });
        let (out, _) = machine.push8(Event4::Value(3), 104);
        assert!(out.is_empty());
        // Fresh demand releases both attempts' values in
        // order.
        let out = machine.request8(Demand4::unlimited());
        assert_eq!(out, vec![Event4::Value(2), Event4::Value(3)]);
    }

    #[test]
    fn finished_passes_without_retry() {
        let mut machine = machine8(policy8());
        machine.start8(0);
        let (out, _) = machine.push8(Event4::Value(9), 1);
        assert_eq!(out, vec![Event4::Value(9)]);
        let (out, action) = machine.push8(Event4::Finished, 2);
        assert_eq!(out, vec![Event4::Finished]);
        assert_eq!(action, RetryAction8::None);
        assert!(machine.is_done8());
        assert_eq!(machine.retries_scheduled8(), 0);
        assert_eq!(machine.failures_seen8(), 0);
        let (_, action) = machine.advance8(1000);
        assert_eq!(action, RetryAction8::None);
    }

    #[test]
    fn events_during_wait_and_before_start_drop() {
        let mut machine = machine8(policy8());
        // Before start: nothing is accepted.
        let (out, _) = machine.push8(Event4::Value(1), 0);
        assert!(out.is_empty());
        machine.start8(0);
        machine.push8(Event4::Failure("retry me".to_string()), 10);
        // The dead attempt's stray events drop while the
        // retry is pending, and do not count as failures.
        let (out, _) = machine.push8(Event4::Value(2), 20);
        assert!(out.is_empty());
        let (out, _) = machine.push8(Event4::Failure("retry stray".to_string()), 21);
        assert!(out.is_empty());
        assert_eq!(machine.failures_seen8(), 1);
        let (_, action) = machine.advance8(110);
        assert_eq!(action, RetryAction8::StartAttempt { attempt: 2 });
        let (out, _) = machine.push8(Event4::Value(3), 111);
        assert_eq!(out, vec![Event4::Value(3)]);
    }
}
