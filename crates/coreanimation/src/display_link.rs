//! `CADisplayLink`: a timer that fires once per display refresh.
//! The caller drives it with `tick`, since there is no real
//! display here: each tick advances the timestamp by the frame
//! duration and counts one frame. A paused or invalidated link
//! does not fire.
//!
//! A refresh delivered late, after the host held it past one
//! or more grid ticks, is one callback that counts every tick
//! passed and stamps the grid tick (`advance_to`): the period
//! a guest derives as timestamp gap over frame gap then stays
//! the display's period across a stall, instead of stretching
//! by the stall. An early callback between ticks counts zero
//! frames and stamps its own time.

/// A display link firing at `preferred_frames_per_second` (60
/// by default, 0 means the display default, also 60 here).
#[derive(Debug, Clone)]
pub struct CADisplayLink {
    pub target: String,
    pub preferred_frames_per_second: u32,
    pub paused: bool,
    pub timestamp: f64,
    pub frames: u64,
    pub invalidated: bool,
}

impl CADisplayLink {
    pub fn new(target: &str) -> Self {
        Self {
            target: target.to_string(),
            preferred_frames_per_second: 60,
            paused: false,
            timestamp: 0.0,
            frames: 0,
            invalidated: false,
        }
    }

    /// Seconds between frames at the preferred rate.
    pub fn duration(&self) -> f64 {
        1.0 / self.effective_fps() as f64
    }

    /// The rate that actually applies: 0 means the 60 Hz
    /// display default.
    pub fn effective_fps(&self) -> u32 {
        if self.preferred_frames_per_second == 0 {
            60
        } else {
            self.preferred_frames_per_second
        }
    }

    /// Set the preferred rate. 0 means the display default; any
    /// other value clamps to 1..=240.
    pub fn set_preferred_frames_per_second(&mut self, fps: u32) {
        self.preferred_frames_per_second = if fps == 0 { 0 } else { fps.clamp(1, 240) };
    }

    /// One display refresh. Returns the frame number, or None
    /// when paused or invalidated.
    pub fn tick(&mut self) -> Option<u64> {
        self.advance(1)
    }

    /// `ticks` display refreshes delivered as one callback:
    /// the frame count advances by `ticks` and the timestamp
    /// by `ticks` durations. Returns the frame number, or
    /// None when paused or invalidated.
    pub fn advance(&mut self, ticks: u64) -> Option<u64> {
        if self.paused || self.invalidated {
            return None;
        }
        self.timestamp += self.duration() * ticks as f64;
        self.frames += ticks;
        Some(self.frames)
    }

    /// One callback accounting for `ticks` grid ticks,
    /// stamped at `timestamp` (the latest grid tick for a
    /// late delivery; the callback's own time with
    /// `ticks == 0` for an early one). The timestamp never
    /// moves backward. Returns the frame number, or None
    /// when paused or invalidated.
    pub fn advance_to(&mut self, ticks: u64, timestamp: f64) -> Option<u64> {
        if self.paused || self.invalidated {
            return None;
        }
        self.timestamp = timestamp.max(self.timestamp);
        self.frames += ticks;
        Some(self.frames)
    }

    /// Stop the link for good. A tick after this returns None.
    pub fn invalidate(&mut self) {
        self.invalidated = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_link_ticks_at_60hz() {
        let mut link = CADisplayLink::new("gameLoop");
        assert_eq!(link.duration(), 1.0 / 60.0);
        assert_eq!(link.tick(), Some(1));
        assert_eq!(link.tick(), Some(2));
        assert!((link.timestamp - 2.0 / 60.0).abs() < 1e-9);
        assert_eq!(link.frames, 2);
    }

    #[test]
    fn display_link_paused_and_invalidated_do_not_fire() {
        let mut link = CADisplayLink::new("gameLoop");
        link.paused = true;
        assert_eq!(link.tick(), None);
        assert_eq!(link.frames, 0);
        link.paused = false;
        assert_eq!(link.tick(), Some(1));
        link.invalidate();
        assert_eq!(link.tick(), None);
        assert_eq!(link.frames, 1);
        assert!(link.invalidated);
    }

    #[test]
    fn display_link_advance_counts_every_tick_passed() {
        let mut link = CADisplayLink::new("gameLoop");
        assert_eq!(link.tick(), Some(1));
        // One late callback accounting for 3 grid ticks,
        // stamped on the latest tick: frames and
        // timestamp both move by 3 periods, so the
        // derived period stays 1/60 across the stall.
        let stamp = 4.0 / 60.0;
        assert_eq!(link.advance_to(3, stamp), Some(4));
        assert_eq!(link.frames, 4);
        assert!((link.timestamp - stamp).abs() < 1e-9);
        let derived = (link.timestamp - 1.0 / 60.0) / 3.0;
        assert!((derived - 1.0 / 60.0).abs() < 1e-9);
        // Early callback between ticks: no frame counted,
        // timestamp takes the callback's own time, and
        // never moves backward.
        assert_eq!(link.advance_to(0, stamp + 0.004), Some(4));
        assert_eq!(link.frames, 4);
        assert!((link.timestamp - (stamp + 0.004)).abs() < 1e-9);
        assert_eq!(link.advance_to(1, stamp), Some(5));
        assert!((link.timestamp - (stamp + 0.004)).abs() < 1e-9);
    }

    #[test]
    fn display_link_advance_without_stamp() {
        let mut link = CADisplayLink::new("gameLoop");
        assert_eq!(link.advance(3), Some(3));
        assert!((link.timestamp - 3.0 / 60.0).abs() < 1e-9);
        link.paused = true;
        assert_eq!(link.advance(2), None);
        assert_eq!(link.advance_to(2, 1.0), None);
        assert_eq!(link.frames, 3);
    }

    #[test]
    fn display_link_rate_changes_duration() {
        let mut link = CADisplayLink::new("anim");
        link.set_preferred_frames_per_second(120);
        assert_eq!(link.duration(), 1.0 / 120.0);
        link.set_preferred_frames_per_second(0);
        assert_eq!(link.effective_fps(), 60);
        assert_eq!(link.duration(), 1.0 / 60.0);
        link.set_preferred_frames_per_second(1000);
        assert_eq!(link.effective_fps(), 240);
    }
}
