//! Drag step state machine (SwiftOpenUI PR #397).
//!
//! A drag counts only moves with the button down. Taking
//! mouse capture makes the OS deliver a move at the real
//! cursor position with no button flag; treating it as a
//! drag step fires onChanged at wherever the cursor
//! happens to be. The guest analogue is a move delivered
//! without an active touch-down, for example after a
//! recognizer takes over the touch stream. Such a move
//! produces no drag step and must not poison the drag's
//! tracked locations: the next real move still steps,
//! with its translation measured from the drag start.

use coregraphics::CGPoint;

/// One delivered drag step: the `onChanged` payload.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragStep {
    /// Where the drag started.
    pub start_location: CGPoint,
    /// The current point of this step.
    pub location: CGPoint,
    /// `location - start_location`.
    pub translation: CGPoint,
}

/// Host drag state machine. Feed it down/move/up events;
/// moves carry whether a touch/button is actively down
/// for that move.
#[derive(Debug, Clone, Default)]
pub struct DragTracker {
    active: bool,
    start: CGPoint,
    last: CGPoint,
    steps: usize,
}

impl DragTracker {
    pub const fn new() -> Self {
        Self {
            active: false,
            start: CGPoint { x: 0.0, y: 0.0 },
            last: CGPoint { x: 0.0, y: 0.0 },
            steps: 0,
        }
    }

    /// A touch/button went down: a drag session starts.
    pub fn on_down(&mut self, point: CGPoint) {
        self.active = true;
        self.start = point;
        self.last = point;
        self.steps = 0;
    }

    /// A move arrived. Returns the drag step to deliver,
    /// or `None` when the move does not count: no active
    /// touch-down, or this move arrived without the
    /// button/touch flag. A buttonless move changes no
    /// tracked location, so the next real move steps from
    /// the drag start as if the stray move never arrived.
    pub fn on_move(&mut self, point: CGPoint, button_down: bool) -> Option<DragStep> {
        if !self.active || !button_down {
            return None;
        }
        self.last = point;
        self.steps += 1;
        Some(DragStep {
            start_location: self.start,
            location: point,
            translation: CGPoint::new(point.x - self.start.x, point.y - self.start.y),
        })
    }

    /// The touch/button went up: the session ends. Moves
    /// after this produce no steps until the next down.
    pub fn on_up(&mut self) {
        self.active = false;
    }

    /// The touch was cancelled (or a recognizer took the
    /// stream over and ended this drag): the session ends.
    pub fn on_cancel(&mut self) {
        self.active = false;
    }

    /// True between a down and its up/cancel.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Drag steps delivered in the current session.
    pub fn steps(&self) -> usize {
        self.steps
    }

    /// The last counted move location (buttonless moves
    /// never move this).
    pub fn last_location(&self) -> CGPoint {
        self.last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttonless_move_mid_drag_steps_nothing_then_real_move_steps() {
        let mut drag = DragTracker::new();
        drag.on_down(CGPoint::new(10.0, 10.0));
        // Capture delivers a move at the real cursor with
        // no button flag: no onChanged, no location change.
        assert!(drag.on_move(CGPoint::new(300.0, 200.0), false).is_none());
        assert_eq!(drag.steps(), 0);
        assert_eq!(drag.last_location(), CGPoint::new(10.0, 10.0));
        // The real step after it still counts, translated
        // from the drag start, not the stray cursor point.
        let step = drag.on_move(CGPoint::new(25.0, 18.0), true).unwrap();
        assert_eq!(step.translation, CGPoint::new(15.0, 8.0));
        assert_eq!(drag.steps(), 1);
    }

    #[test]
    fn move_without_touch_down_steps_nothing() {
        let mut drag = DragTracker::new();
        assert!(drag.on_move(CGPoint::new(5.0, 5.0), true).is_none());
        drag.on_down(CGPoint::new(0.0, 0.0));
        drag.on_up();
        assert!(drag.on_move(CGPoint::new(5.0, 5.0), true).is_none());
        drag.on_down(CGPoint::new(0.0, 0.0));
        drag.on_cancel();
        assert!(drag.on_move(CGPoint::new(5.0, 5.0), true).is_none());
        assert_eq!(drag.steps(), 0);
    }
}
