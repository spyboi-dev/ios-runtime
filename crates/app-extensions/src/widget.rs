//! WidgetKit: timeline entries on a caller-driven clock.
//!
//! Milestone 23. A `TimelineProvider` hands out timelines whose
//! entries sit at fixed intervals from the current clock time.
//! The clock is caller-driven, like the clocks in AVFoundation
//! and MediaPlayer: the provider never reads the wall clock, so
//! a test controls exactly which entries come out. `reload_all_timelines`
//! only records that a reload was requested; the host reloads
//! timelines on its own schedule, which this crate does not run.

use super::AppExtensionError;

/// One timeline entry: a date in seconds and the value the widget
/// shows at that date.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineEntry {
    pub date: u64,
    pub value: String,
}

/// When the system should ask for a fresh timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimelinePolicy {
    /// Ask again after the last entry's date.
    AtEnd,
    /// Ask again at this date.
    After(u64),
    /// Never ask again.
    Never,
}

/// A timeline: entries in date order plus a reload policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidgetTimeline {
    entries: Vec<TimelineEntry>,
    policy: TimelinePolicy,
}

impl WidgetTimeline {
    pub fn entries(&self) -> &[TimelineEntry] {
        &self.entries
    }

    pub fn policy(&self) -> TimelinePolicy {
        self.policy
    }

    /// The entry in force at `date`, if any: the latest entry
    /// whose date is not after it.
    pub fn entry_at(&self, date: u64) -> Option<&TimelineEntry> {
        self.entries
            .iter()
            .rev()
            .find(|e| e.date <= date)
    }
}

/// Provides timelines at a fixed interval from the current clock.
#[derive(Debug)]
pub struct TimelineProvider {
    interval_secs: u64,
    now: u64,
    reloads: u32,
}

/// Entries per timeline. Three is enough to prove the interval
/// stepping without building a long list.
pub const TIMELINE_ENTRIES: usize = 3;

impl TimelineProvider {
    /// A zero interval would produce three entries at the same
    /// date, so it is an error.
    pub fn new(interval_secs: u64) -> Result<Self, AppExtensionError> {
        if interval_secs == 0 {
            return Err(AppExtensionError::InvalidInterval);
        }
        Ok(Self {
            interval_secs,
            now: 0,
            reloads: 0,
        })
    }

    /// Move the clock. Entries are generated from this time.
    pub fn set_clock(&mut self, now: u64) {
        self.now = now;
    }

    pub fn now(&self) -> u64 {
        self.now
    }

    /// A timeline starting at the current clock: entries at now,
    /// now + interval, now + 2 * interval, with values
    /// `start_value`, `start_value + 1`, `start_value + 2`. The
    /// policy asks for a fresh timeline after the last entry.
    pub fn timeline(&self, start_value: i64) -> WidgetTimeline {
        let entries = (0..TIMELINE_ENTRIES)
            .map(|i| TimelineEntry {
                date: self.now + i as u64 * self.interval_secs,
                value: (start_value + i as i64).to_string(),
            })
            .collect();
        WidgetTimeline {
            entries,
            policy: TimelinePolicy::After(
                self.now + TIMELINE_ENTRIES as u64 * self.interval_secs,
            ),
        }
    }

    /// Record a reload request. The count is what a test asserts;
    /// the host performs the reload.
    pub fn reload_all_timelines(&mut self) {
        self.reloads += 1;
    }

    pub fn reloads(&self) -> u32 {
        self.reloads
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_step_by_the_interval_with_incrementing_values() {
        let mut provider = TimelineProvider::new(60).unwrap();
        provider.set_clock(1000);
        let timeline = provider.timeline(21);
        assert_eq!(timeline.entries().len(), 3);
        assert_eq!(timeline.entries()[0].date, 1000);
        assert_eq!(timeline.entries()[1].date, 1060);
        assert_eq!(timeline.entries()[2].date, 1120);
        assert_eq!(timeline.entries()[0].value, "21");
        assert_eq!(timeline.entries()[1].value, "22");
        assert_eq!(timeline.entries()[2].value, "23");
        assert_eq!(timeline.policy(), TimelinePolicy::After(1180));
    }

    #[test]
    fn entry_at_returns_the_entry_in_force() {
        let mut provider = TimelineProvider::new(60).unwrap();
        provider.set_clock(1000);
        let timeline = provider.timeline(21);
        assert_eq!(timeline.entry_at(999), None);
        assert_eq!(timeline.entry_at(1000).unwrap().value, "21");
        assert_eq!(timeline.entry_at(1059).unwrap().value, "21");
        assert_eq!(timeline.entry_at(1060).unwrap().value, "22");
        assert_eq!(timeline.entry_at(9999).unwrap().value, "23");
    }

    #[test]
    fn reloads_are_counted_and_the_clock_moves_the_timeline() {
        let mut provider = TimelineProvider::new(60).unwrap();
        provider.set_clock(1000);
        assert_eq!(provider.reloads(), 0);
        provider.reload_all_timelines();
        provider.reload_all_timelines();
        assert_eq!(provider.reloads(), 2);
        provider.set_clock(2000);
        let timeline = provider.timeline(7);
        assert_eq!(timeline.entries()[0].date, 2000);
        assert_eq!(timeline.entries()[0].value, "7");
    }

    #[test]
    fn zero_interval_is_an_error() {
        assert!(TimelineProvider::new(0).is_err());
    }
}
