//! Touch injection: Android touch events become UIResponder
//! touches on the hit-tested view.
//!
//! A down hit-tests the window's view tree and begins the touch
//! on the frontmost view. Moves go to the same view. An up ends
//! the touch and presses the button when the finger lifts on the
//! same view it went down on; lifting elsewhere cancels the tap,
//! as in UIKit.

use coregraphics::CGPoint;
use uikit::{UIKitError, UIKitRuntime, ViewId, WindowId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchPhase {
    Down,
    Move,
    Up,
    Cancel,
}

#[derive(Debug, Default)]
pub struct TouchInjector {
    down_view: Option<ViewId>,
}

impl TouchInjector {
    pub const fn new() -> Self {
        Self { down_view: None }
    }

    /// Inject one touch event at window coordinates `(x, y)`.
    /// Returns true when the event pressed a button.
    pub fn inject(
        &mut self,
        ui: &mut UIKitRuntime,
        window: WindowId,
        phase: TouchPhase,
        x: f32,
        y: f32,
    ) -> Result<bool, UIKitError> {
        match phase {
            TouchPhase::Down => {
                let root = ui.root_view(window)?;
                let hit = ui.hit_test(root, CGPoint::new(x, y));
                match hit {
                    Some(view) => {
                        ui.touches_began(view)?;
                        self.down_view = Some(view);
                    }
                    None => {
                        self.down_view = None;
                    }
                }
                Ok(false)
            }
            TouchPhase::Move => {
                if let Some(view) = self.down_view {
                    ui.touches_moved(view)?;
                }
                Ok(false)
            }
            TouchPhase::Cancel => {
                if let Some(view) = self.down_view.take() {
                    ui.touches_cancelled(view)?;
                }
                Ok(false)
            }
            TouchPhase::Up => {
                let down = self.down_view.take();
                match down {
                    Some(view) => {
                        ui.touches_ended(view)?;
                        let root = ui.root_view(window)?;
                        let up_hit = ui.hit_test(root, CGPoint::new(x, y));
                        if up_hit == Some(view) {
                            if let Some(button) = ui.buttons.get(&view) {
                                if button.enabled {
                                    ui.press_button(view)?;
                                    return Ok(true);
                                }
                            }
                        }
                        Ok(false)
                    }
                    None => Ok(false),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use coregraphics::{CGColor, CGRect};

    fn setup() -> (UIKitRuntime, WindowId, ViewId) {
        let mut ui = UIKitRuntime::new();
        let root = ui
            .create_view("UIView", CGRect::new(0.0, 0.0, 200.0, 200.0))
            .unwrap();
        ui.view_mut(root).unwrap().background_color = Some(CGColor::white());
        let button = ui
            .create_button(CGRect::new(10.0, 50.0, 80.0, 30.0), "Tap")
            .unwrap();
        ui.add_subview(root, button).unwrap();
        let vc = ui.create_controller("MainViewController");
        ui.controllers.get_mut(&vc).unwrap().load_view(root);
        let window = ui.create_window();
        ui.make_key_and_visible(window, vc).unwrap();
        (ui, window, button)
    }

    #[test]
    fn tap_on_button_presses_it() {
        let (mut ui, window, button) = setup();
        let mut touch = TouchInjector::new();
        assert!(!touch
            .inject(&mut ui, window, TouchPhase::Down, 50.0, 65.0)
            .unwrap());
        assert!(!touch
            .inject(&mut ui, window, TouchPhase::Move, 51.0, 65.0)
            .unwrap());
        assert!(touch
            .inject(&mut ui, window, TouchPhase::Up, 50.0, 65.0)
            .unwrap());
        assert_eq!(ui.buttons[&button].tap_count, 1);
        assert_eq!(
            ui.touch_log,
            vec![
                format!("touchesBegan:view {}", button.0),
                format!("touchesMoved:view {}", button.0),
                format!("touchesEnded:view {}", button.0),
            ]
        );
    }

    #[test]
    fn tap_outside_button_presses_nothing() {
        let (mut ui, window, button) = setup();
        let mut touch = TouchInjector::new();
        assert!(!touch
            .inject(&mut ui, window, TouchPhase::Down, 150.0, 150.0)
            .unwrap());
        assert!(!touch
            .inject(&mut ui, window, TouchPhase::Up, 150.0, 150.0)
            .unwrap());
        assert_eq!(ui.buttons[&button].tap_count, 0);
    }

    #[test]
    fn lifting_off_the_button_cancels_the_tap() {
        let (mut ui, window, button) = setup();
        let mut touch = TouchInjector::new();
        touch
            .inject(&mut ui, window, TouchPhase::Down, 50.0, 65.0)
            .unwrap();
        assert!(!touch
            .inject(&mut ui, window, TouchPhase::Up, 150.0, 150.0)
            .unwrap());
        assert_eq!(ui.buttons[&button].tap_count, 0);
    }

    #[test]
    fn tap_on_label_presses_nothing() {
        // The label sits at (10,10,100,30) above the button in
        // the launcher window; a tap there must not press.
        let (mut ui, window, button) = setup();
        let label = ui
            .create_label(CGRect::new(10.0, 10.0, 100.0, 30.0), "TestApp", 17.0)
            .unwrap();
        let root = ui.root_view(window).unwrap();
        ui.add_subview(root, label).unwrap();
        let mut touch = TouchInjector::new();
        touch
            .inject(&mut ui, window, TouchPhase::Down, 50.0, 25.0)
            .unwrap();
        assert!(!touch
            .inject(&mut ui, window, TouchPhase::Up, 50.0, 25.0)
            .unwrap());
        assert_eq!(ui.buttons[&button].tap_count, 0);
    }

    #[test]
    fn down_outside_up_inside_presses_nothing() {
        let (mut ui, window, button) = setup();
        let mut touch = TouchInjector::new();
        touch
            .inject(&mut ui, window, TouchPhase::Down, 150.0, 150.0)
            .unwrap();
        assert!(!touch
            .inject(&mut ui, window, TouchPhase::Up, 50.0, 65.0)
            .unwrap());
        assert_eq!(ui.buttons[&button].tap_count, 0);
    }

    #[test]
    fn cancel_presses_nothing() {
        let (mut ui, window, button) = setup();
        let mut touch = TouchInjector::new();
        touch
            .inject(&mut ui, window, TouchPhase::Down, 50.0, 65.0)
            .unwrap();
        assert!(!touch
            .inject(&mut ui, window, TouchPhase::Cancel, 50.0, 65.0)
            .unwrap());
        assert_eq!(ui.buttons[&button].tap_count, 0);
        assert_eq!(
            ui.touch_log.last().map(String::as_str),
            Some(format!("touchesCancelled:view {}", button.0).as_str())
        );
    }

    #[test]
    fn touch_on_unknown_window_errors() {
        let (mut ui, _window, _button) = setup();
        let mut touch = TouchInjector::new();
        assert!(touch
            .inject(&mut ui, WindowId(999), TouchPhase::Down, 50.0, 65.0)
            .is_err());
    }

    #[test]
    fn disabled_button_does_not_press() {
        let (mut ui, window, button) = setup();
        ui.buttons.get_mut(&button).unwrap().enabled = false;
        let mut touch = TouchInjector::new();
        touch
            .inject(&mut ui, window, TouchPhase::Down, 50.0, 65.0)
            .unwrap();
        assert!(!touch
            .inject(&mut ui, window, TouchPhase::Up, 50.0, 65.0)
            .unwrap());
        assert_eq!(ui.buttons[&button].tap_count, 0);
    }
}
