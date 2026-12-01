//! NSRunLoop with NSTimer and input sources on a caller-driven
//! clock.
//!
//! The loop never sleeps or spins. The caller advances the
//! clock with `advance_to`, and timers whose fire date has
//! passed fire in fire-date order. Repeating timers reschedule
//! by their interval. Input sources are named slots the caller
//! fires by hand. Run-loop modes are recorded and returned but
//! do not filter timers: every timer fires in every mode.

use std::collections::HashMap;
use std::fmt;

/// A timer handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimerId(pub u64);

/// Run-loop modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunLoopMode {
    Default,
    Common,
    Tracking,
}

impl RunLoopMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Default => "kCFRunLoopDefaultMode",
            Self::Common => "kCFRunLoopCommonModes",
            Self::Tracking => "UITrackingRunLoopMode",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunLoopError {
    UnknownTimer(TimerId),
    UnknownSource(String),
}

impl fmt::Display for RunLoopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownTimer(id) => write!(f, "unknown timer {}", id.0),
            Self::UnknownSource(name) => write!(f, "unknown input source {name}"),
        }
    }
}

impl std::error::Error for RunLoopError {}

#[derive(Debug, Clone)]
struct Timer {
    id: TimerId,
    fire_date: f64,
    interval: f64,
    repeats: bool,
    valid: bool,
}

/// A run loop on a caller-controlled clock.
pub struct NSRunLoop {
    now: f64,
    mode: RunLoopMode,
    timers: HashMap<TimerId, Timer>,
    next_timer: u64,
    sources: HashMap<String, bool>,
    /// (timer, scheduled fire date) of every firing, in order.
    pub fired: Vec<(TimerId, f64)>,
    /// Input sources fired, in order.
    pub performed_sources: Vec<String>,
}

impl NSRunLoop {
    pub fn new() -> Self {
        Self {
            now: 0.0,
            mode: RunLoopMode::Default,
            timers: HashMap::new(),
            next_timer: 1,
            sources: HashMap::new(),
            fired: Vec::new(),
            performed_sources: Vec::new(),
        }
    }

    /// The loop's clock, seconds since the loop was created.
    pub fn now(&self) -> f64 {
        self.now
    }

    pub fn mode(&self) -> RunLoopMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: RunLoopMode) {
        self.mode = mode;
    }

    /// Schedule a timer. A repeating timer reschedules by
    /// `interval` after each firing; a one-shot timer fires once.
    pub fn schedule_timer(&mut self, fire_date: f64, interval: f64, repeats: bool) -> TimerId {
        let id = TimerId(self.next_timer);
        self.next_timer += 1;
        self.timers.insert(
            id,
            Timer {
                id,
                fire_date,
                interval,
                repeats,
                valid: true,
            },
        );
        id
    }

    /// Invalidate a timer so it never fires again. Returns true
    /// only when the timer was valid before this call.
    pub fn invalidate_timer(&mut self, id: TimerId) -> bool {
        match self.timers.get_mut(&id) {
            Some(timer) => {
                let was_valid = timer.valid;
                timer.valid = false;
                was_valid
            }
            None => false,
        }
    }

    pub fn is_timer_valid(&self, id: TimerId) -> Result<bool, RunLoopError> {
        match self.timers.get(&id) {
            Some(timer) => Ok(timer.valid),
            None => Err(RunLoopError::UnknownTimer(id)),
        }
    }

    /// Advance the clock to `t`, firing every due timer in
    /// fire-date order. A repeating timer fires once per advance
    /// and reschedules to its next interval.
    pub fn advance_to(&mut self, t: f64) {
        self.now = t;
        let mut due: Vec<(f64, TimerId)> = self
            .timers
            .values()
            .filter(|timer| timer.valid && timer.fire_date <= t)
            .map(|timer| (timer.fire_date, timer.id))
            .collect();
        due.sort_by(|a, b| {
            a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal)
        });
        for (fire_date, id) in due {
            let Some(timer) = self.timers.get_mut(&id) else {
                continue;
            };
            if !timer.valid || timer.fire_date != fire_date {
                continue;
            }
            self.fired.push((id, fire_date));
            if timer.repeats {
                timer.fire_date += timer.interval;
            } else {
                timer.valid = false;
            }
        }
    }

    /// Run the loop until `t`. Same as `advance_to`.
    pub fn run_until(&mut self, t: f64) {
        self.advance_to(t);
    }

    /// Register an input source by name.
    pub fn add_input_source(&mut self, name: &str) {
        self.sources.insert(name.to_string(), true);
    }

    pub fn remove_input_source(&mut self, name: &str) -> bool {
        self.sources.remove(name).is_some()
    }

    /// Fire a registered input source. Returns false for an
    /// unknown source.
    pub fn perform_source(&mut self, name: &str) -> bool {
        if !self.sources.contains_key(name) {
            return false;
        }
        self.performed_sources.push(name.to_string());
        true
    }
}

impl Default for NSRunLoop {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timers_fire_in_fire_date_order() {
        let mut run_loop = NSRunLoop::new();
        let late = run_loop.schedule_timer(10.0, 0.0, false);
        let early = run_loop.schedule_timer(5.0, 0.0, false);
        let mid = run_loop.schedule_timer(7.5, 0.0, false);
        run_loop.advance_to(6.0);
        assert_eq!(run_loop.fired, vec![(early, 5.0)]);
        assert_eq!(run_loop.now(), 6.0);
        run_loop.advance_to(10.0);
        assert_eq!(
            run_loop.fired,
            vec![(early, 5.0), (mid, 7.5), (late, 10.0)]
        );
        assert!(!run_loop.is_timer_valid(early).unwrap());
    }

    #[test]
    fn repeating_timer_reschedules_by_interval() {
        let mut run_loop = NSRunLoop::new();
        let timer = run_loop.schedule_timer(2.0, 3.0, true);
        run_loop.advance_to(10.0);
        assert_eq!(run_loop.fired, vec![(timer, 2.0)]);
        run_loop.advance_to(11.0);
        assert_eq!(run_loop.fired, vec![(timer, 2.0), (timer, 5.0)]);
        run_loop.advance_to(12.0);
        assert_eq!(
            run_loop.fired,
            vec![(timer, 2.0), (timer, 5.0), (timer, 8.0)]
        );
        assert!(run_loop.is_timer_valid(timer).unwrap());
        assert!(run_loop.invalidate_timer(timer));
        run_loop.advance_to(20.0);
        assert_eq!(run_loop.fired.len(), 3);
        assert!(!run_loop.invalidate_timer(timer));
        assert!(matches!(
            run_loop.is_timer_valid(TimerId(999)),
            Err(RunLoopError::UnknownTimer(_))
        ));
    }

    #[test]
    fn input_sources_fire_by_name_and_modes_are_recorded() {
        let mut run_loop = NSRunLoop::new();
        assert_eq!(run_loop.mode().as_str(), "kCFRunLoopDefaultMode");
        run_loop.set_mode(RunLoopMode::Tracking);
        assert_eq!(run_loop.mode(), RunLoopMode::Tracking);
        run_loop.add_input_source("socket");
        assert!(run_loop.perform_source("socket"));
        assert!(!run_loop.perform_source("missing"));
        assert_eq!(run_loop.performed_sources, vec!["socket".to_string()]);
        assert!(run_loop.remove_input_source("socket"));
        assert!(!run_loop.perform_source("socket"));
        run_loop.run_until(1.0);
        assert_eq!(run_loop.now(), 1.0);
    }
}
