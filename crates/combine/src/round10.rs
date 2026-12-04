//! Combine round 10 (Milestone 100): `Throttle10`, the
//! throttle operator with latest-value semantics (the
//! first value in a window emits at once when `latest`
//! is false, or at the window's end when true; values
//! arriving inside a window coalesce to the most
//! recent; a finishing upstream flushes the pending
//! latest value immediately); `CombineLatest10`, which
//! pairs the latest value from each of two upstreams
//! and emits on every new value once both sides have
//! produced; and `CollectByTime10`, which batches
//! values into arrays per time window with an optional
//! count cap that flushes early. All three run on a
//! caller-driven virtual clock with demand gates: an
//! emission only leaves when the subscriber has demand,
//! otherwise it waits (and, for throttle, keeps being
//! replaced by newer values).

/// A throttled stream over a virtual clock (ms).
#[derive(Debug)]
pub struct Throttle10<T> {
    interval: i64,
    latest: bool,
    window_end: Option<i64>,
    pending: Option<T>,
    demand: u64,
    finished: bool,
    emitted: u64,
    coalesced: u64,
}

impl<T> Throttle10<T> {
    pub fn new(interval_ms: i64, latest: bool) -> Self {
        Self {
            interval: interval_ms.max(0),
            latest,
            window_end: None,
            pending: None,
            demand: 0,
            finished: false,
            emitted: 0,
            coalesced: 0,
        }
    }

    pub fn request10(&mut self, demand: u64) {
        self.demand = self.demand.saturating_add(demand);
    }

    /// Offer a value at time `now`. Returns the value
    /// to emit downstream, if any.
    pub fn send10(&mut self, value: T, now: i64) -> Option<T> {
        if self.finished {
            return None;
        }
        match self.window_end {
            None => {
                // No open window: this value opens one.
                self.window_end = Some(now + self.interval);
                if self.latest {
                    self.pending = Some(value);
                    None
                } else if self.demand > 0 {
                    self.demand -= 1;
                    self.emitted += 1;
                    Some(value)
                } else {
                    self.pending = Some(value);
                    None
                }
            }
            Some(end) if now >= end => {
                // The window closed before this value:
                // flush any pending latest, then treat
                // this value as opening a new window.
                let flushed = self.take_pending10();
                self.window_end = Some(now + self.interval);
                if self.latest {
                    if self.pending.is_some() {
                        self.coalesced += 1;
                    }
                    self.pending = Some(value);
                    flushed
                } else if flushed.is_some() {
                    // The flushed value used the demand;
                    // this one becomes pending.
                    self.pending = Some(value);
                    flushed
                } else if self.demand > 0 {
                    self.demand -= 1;
                    self.emitted += 1;
                    Some(value)
                } else {
                    self.pending = Some(value);
                    None
                }
            }
            Some(_) => {
                // Inside the window: coalesce.
                if self.pending.is_some() {
                    self.coalesced += 1;
                }
                self.pending = Some(value);
                None
            }
        }
    }

    /// Advance the clock; emits the pending latest
    /// value when its window has closed.
    pub fn tick10(&mut self, now: i64) -> Option<T> {
        if self.finished {
            return None;
        }
        if let Some(end) = self.window_end {
            if now >= end {
                let out = self.take_pending10();
                if out.is_some() || self.pending.is_none() {
                    self.window_end = None;
                }
                return out;
            }
        }
        None
    }

    /// Finish the stream: a pending latest value
    /// flushes immediately (Combine's throttle sends
    /// the last value before completing).
    pub fn finish10(&mut self) -> Option<T> {
        self.finished = true;
        self.take_pending10()
    }

    fn take_pending10(&mut self) -> Option<T> {
        if self.demand == 0 {
            return None;
        }
        let value = self.pending.take()?;
        self.demand -= 1;
        self.emitted += 1;
        Some(value)
    }

    pub fn emitted_count10(&self) -> u64 {
        self.emitted
    }

    pub fn coalesced_count10(&self) -> u64 {
        self.coalesced
    }

    pub fn has_pending10(&self) -> bool {
        self.pending.is_some()
    }
}

/// Pairs the latest values of two upstreams.
#[derive(Debug, Default)]
pub struct CombineLatest10<A, B> {
    latest_a: Option<A>,
    latest_b: Option<B>,
    finished_a: bool,
    finished_b: bool,
    demand: u64,
    emitted: u64,
    dropped_no_demand: u64,
}

impl<A: Clone, B: Clone> CombineLatest10<A, B> {
    pub fn new() -> Self {
        Self {
            latest_a: None,
            latest_b: None,
            finished_a: false,
            finished_b: false,
            demand: 0,
            emitted: 0,
            dropped_no_demand: 0,
        }
    }

    pub fn request10(&mut self, demand: u64) {
        self.demand = self.demand.saturating_add(demand);
    }

    fn pair10(&mut self) -> Option<(A, B)> {
        let (a, b) = (self.latest_a.clone()?, self.latest_b.clone()?);
        if self.demand == 0 {
            self.dropped_no_demand += 1;
            return None;
        }
        self.demand -= 1;
        self.emitted += 1;
        Some((a, b))
    }

    pub fn send_a10(&mut self, value: A) -> Option<(A, B)> {
        if self.finished_a {
            return None;
        }
        self.latest_a = Some(value);
        self.pair10()
    }

    pub fn send_b10(&mut self, value: B) -> Option<(A, B)> {
        if self.finished_b {
            return None;
        }
        self.latest_b = Some(value);
        self.pair10()
    }

    /// Finish one side. The combined stream finishes
    /// when both sides finish, or immediately when a
    /// side finishes without ever producing a value
    /// (no pair can ever form).
    pub fn finish_a10(&mut self) -> bool {
        self.finished_a = true;
        self.is_finished10()
    }

    pub fn finish_b10(&mut self) -> bool {
        self.finished_b = true;
        self.is_finished10()
    }

    pub fn is_finished10(&self) -> bool {
        (self.finished_a && self.latest_a.is_none())
            || (self.finished_b && self.latest_b.is_none())
            || (self.finished_a && self.finished_b)
    }

    pub fn emitted_count10(&self) -> u64 {
        self.emitted
    }

    pub fn dropped_count10(&self) -> u64 {
        self.dropped_no_demand
    }
}

/// Batches values by time window (and optionally by
/// count, flushing early when the cap is hit).
#[derive(Debug)]
pub struct CollectByTime10<T> {
    interval: i64,
    max_count: Option<usize>,
    window_start: Option<i64>,
    buffer: Vec<T>,
    demand: u64,
    finished: bool,
    emitted_batches: u64,
    emitted_values: u64,
}

impl<T> CollectByTime10<T> {
    pub fn new(interval_ms: i64, max_count: Option<usize>) -> Self {
        Self {
            interval: interval_ms.max(1),
            max_count: max_count.filter(|c| *c > 0),
            window_start: None,
            buffer: Vec::new(),
            demand: 0,
            finished: false,
            emitted_batches: 0,
            emitted_values: 0,
        }
    }

    pub fn request10(&mut self, demand: u64) {
        self.demand = self.demand.saturating_add(demand);
    }

    fn flush10(&mut self) -> Option<Vec<T>> {
        if self.buffer.is_empty() || self.demand == 0 {
            return None;
        }
        self.demand -= 1;
        self.emitted_batches += 1;
        self.emitted_values += self.buffer.len() as u64;
        self.window_start = None;
        Some(std::mem::take(&mut self.buffer))
    }

    /// Add a value; returns a batch when the count cap
    /// flushes or the previous window had already
    /// closed.
    pub fn send10(&mut self, value: T, now: i64) -> Option<Vec<T>> {
        if self.finished {
            return None;
        }
        let mut out = None;
        if let Some(start) = self.window_start {
            if now >= start + self.interval {
                out = self.flush10();
            }
        }
        if self.window_start.is_none() {
            self.window_start = Some(now);
        }
        self.buffer.push(value);
        if let Some(cap) = self.max_count {
            if self.buffer.len() >= cap {
                let flushed = self.flush10();
                if out.is_none() {
                    out = flushed;
                }
            }
        }
        out
    }

    pub fn tick10(&mut self, now: i64) -> Option<Vec<T>> {
        if self.finished {
            return None;
        }
        if let Some(start) = self.window_start {
            if now >= start + self.interval {
                return self.flush10();
            }
        }
        None
    }

    /// Finish: the partial batch flushes.
    pub fn finish10(&mut self) -> Option<Vec<T>> {
        self.finished = true;
        self.flush10()
    }

    pub fn buffered_count10(&self) -> usize {
        self.buffer.len()
    }

    pub fn emitted_batches10(&self) -> u64 {
        self.emitted_batches
    }

    pub fn emitted_values10(&self) -> u64 {
        self.emitted_values
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttle_first_value_emits_immediately() {
        let mut throttle = Throttle10::new(100, false);
        throttle.request10(10);
        assert_eq!(throttle.send10(1, 0), Some(1));
        assert_eq!(throttle.send10(2, 10), None);
        assert_eq!(throttle.send10(3, 20), None);
        assert_eq!(throttle.tick10(99), None);
        assert_eq!(throttle.tick10(100), Some(3));
        assert_eq!(throttle.coalesced_count10(), 1);
        assert_eq!(throttle.emitted_count10(), 2);
        // A fresh window opens on the next value.
        assert_eq!(throttle.send10(4, 150), Some(4));
    }

    #[test]
    fn throttle_latest_waits_for_window_end() {
        let mut throttle = Throttle10::new(100, true);
        throttle.request10(10);
        assert_eq!(throttle.send10(1, 0), None);
        assert_eq!(throttle.send10(2, 50), None);
        assert_eq!(throttle.tick10(100), Some(2));
        assert_eq!(throttle.coalesced_count10(), 1);
    }

    #[test]
    fn throttle_finish_flushes_pending() {
        let mut throttle = Throttle10::new(100, true);
        throttle.request10(10);
        assert_eq!(throttle.send10(7, 0), None);
        assert_eq!(throttle.finish10(), Some(7));
        assert_eq!(throttle.send10(8, 200), None);
    }

    #[test]
    fn throttle_respects_demand() {
        let mut throttle = Throttle10::new(100, false);
        assert_eq!(throttle.send10(1, 0), None); // no demand
        assert!(throttle.has_pending10());
        throttle.request10(1);
        assert_eq!(throttle.tick10(100), Some(1));
        // Newer values replace a demand-starved pending.
        assert_eq!(throttle.send10(2, 150), None);
        assert_eq!(throttle.send10(3, 160), None);
        throttle.request10(1);
        assert_eq!(throttle.tick10(250), Some(3));
        assert_eq!(throttle.coalesced_count10(), 1);
    }

    #[test]
    fn combine_latest_pairs() {
        let mut combined = CombineLatest10::<i32, &str>::new();
        combined.request10(10);
        assert_eq!(combined.send_a10(1), None);
        assert_eq!(combined.send_b10("a"), Some((1, "a")));
        assert_eq!(combined.send_a10(2), Some((2, "a")));
        assert_eq!(combined.send_b10("b"), Some((2, "b")));
        assert_eq!(combined.emitted_count10(), 3);
        assert!(!combined.finish_a10());
        // A can no longer send, but B still pairs.
        assert_eq!(combined.send_a10(3), None);
        assert_eq!(combined.send_b10("c"), Some((2, "c")));
        assert!(combined.finish_b10());
        assert!(combined.is_finished10());
    }

    #[test]
    fn combine_latest_empty_side_finishes() {
        let mut combined = CombineLatest10::<i32, i32>::new();
        combined.request10(10);
        assert!(combined.finish_a10()); // A never produced
        let mut starved = CombineLatest10::<i32, i32>::new();
        assert_eq!(starved.send_a10(1), None);
        assert_eq!(starved.send_b10(2), None); // no demand
        assert_eq!(starved.dropped_count10(), 1);
        starved.request10(1);
        assert_eq!(starved.send_b10(3), Some((1, 3)));
    }

    #[test]
    fn collect_by_time_windows() {
        let mut collect = CollectByTime10::new(100, None);
        collect.request10(10);
        assert_eq!(collect.send10(1, 0), None);
        assert_eq!(collect.send10(2, 50), None);
        assert_eq!(collect.tick10(100), Some(vec![1, 2]));
        assert_eq!(collect.send10(3, 120), None);
        assert_eq!(collect.finish10(), Some(vec![3]));
        assert_eq!(collect.emitted_batches10(), 2);
        assert_eq!(collect.emitted_values10(), 3);
    }

    #[test]
    fn collect_count_cap_flushes_early() {
        let mut collect = CollectByTime10::new(1000, Some(2));
        collect.request10(10);
        assert_eq!(collect.send10(1, 0), None);
        assert_eq!(collect.send10(2, 10), Some(vec![1, 2]));
        assert_eq!(collect.buffered_count10(), 0);
        // A value arriving after the window closed
        // flushes the old batch first.
        assert_eq!(collect.send10(3, 20), None);
        assert_eq!(collect.send10(4, 2000), Some(vec![3]));
        assert_eq!(collect.buffered_count10(), 1);
    }
}
