//! CATransition: a layer-content transition (fade, push, reveal,
//! move-in) with a direction and a progress window. The
//! transition records what the animation would do; it does not
//! composite pixels.

/// The kind of transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionType {
    Fade,
    Push,
    Reveal,
    MoveIn,
}

/// The direction a directional transition moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionSubtype {
    FromRight,
    FromLeft,
    FromTop,
    FromBottom,
}

/// A content transition between two layer states.
#[derive(Debug, Clone)]
pub struct CATransition {
    pub transition_type: TransitionType,
    pub subtype: Option<TransitionSubtype>,
    /// Seconds; must be positive.
    pub duration: f64,
    /// Normalized progress where the transition starts.
    pub start_progress: f64,
    /// Normalized progress where the transition ends.
    pub end_progress: f64,
}

impl CATransition {
    pub fn new(
        transition_type: TransitionType,
        duration: f64,
    ) -> Result<Self, super::AnimationError> {
        if !(duration > 0.0) {
            return Err(super::AnimationError::InvalidDuration(duration));
        }
        Ok(Self {
            transition_type,
            subtype: None,
            duration,
            start_progress: 0.0,
            end_progress: 1.0,
        })
    }

    pub fn with_subtype(mut self, subtype: TransitionSubtype) -> Self {
        self.subtype = Some(subtype);
        self
    }

    /// Progress window. Start must be below end, both in [0, 1].
    pub fn with_progress_window(
        mut self,
        start: f64,
        end: f64,
    ) -> Result<Self, super::AnimationError> {
        if !(0.0..=1.0).contains(&start)
            || !(0.0..=1.0).contains(&end)
            || start >= end
        {
            return Err(super::AnimationError::InvalidDuration(start));
        }
        self.start_progress = start;
        self.end_progress = end;
        Ok(self)
    }

    /// Directional transitions need a subtype; fade does not.
    pub fn is_valid(&self) -> bool {
        match self.transition_type {
            TransitionType::Fade => self.subtype.is_none(),
            _ => self.subtype.is_some(),
        }
    }

    /// Where the transition is at time `t` seconds, as a
    /// normalized progress in the transition window.
    pub fn progress_at(&self, t: f64) -> f64 {
        let p = (t / self.duration).clamp(0.0, 1.0);
        self.start_progress + (self.end_progress - self.start_progress) * p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fade_needs_no_subtype_push_needs_one() {
        let fade = CATransition::new(TransitionType::Fade, 0.3).unwrap();
        assert!(fade.is_valid());
        assert_eq!(fade.progress_at(0.15), 0.5);
        let push = CATransition::new(TransitionType::Push, 0.3).unwrap();
        assert!(!push.is_valid());
        let push = push.with_subtype(TransitionSubtype::FromRight);
        assert!(push.is_valid());
        assert_eq!(push.progress_at(0.3), 1.0);
        assert_eq!(push.progress_at(99.0), 1.0);
    }

    #[test]
    fn progress_window_and_bad_inputs() {
        let t = CATransition::new(TransitionType::Reveal, 1.0)
            .unwrap()
            .with_subtype(TransitionSubtype::FromBottom)
            .with_progress_window(0.2, 0.8)
            .unwrap();
        assert_eq!(t.progress_at(0.0), 0.2);
        assert_eq!(t.progress_at(0.5), 0.5);
        assert_eq!(t.progress_at(1.0), 0.8);
        assert!(CATransition::new(TransitionType::Fade, 0.0).is_err());
        assert!(CATransition::new(TransitionType::Fade, 0.3)
            .unwrap()
            .with_progress_window(0.8, 0.2)
            .is_err());
        assert!(CATransition::new(TransitionType::Fade, 0.3)
            .unwrap()
            .with_progress_window(-0.1, 0.5)
            .is_err());
    }
}
