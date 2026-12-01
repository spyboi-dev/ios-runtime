//! `CADisplayLink`: a timer that fires once per display refresh.
//! The caller drives it with `tick`, since there is no real
//! display here: each tick advances the timestamp by the frame
//! duration and counts one frame. A paused or invalidated link
//! does not fire.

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
        if self.paused || self.invalidated {
            return None;
        }
        self.timestamp += self.duration();
        self.frames += 1;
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
