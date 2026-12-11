//! Guest foreground/background lifecycle driven by the
//! launcher's Home and return paths.
//!
//! The launcher classifies a completed Android back by
//! origin (see MainActivity): a back that did not start at
//! the left edge (right-edge gesture, navigation button, or
//! an origin the platform did not report) is Home, and a
//! left-edge back is a guest edge-back. Home moves the
//! guest through resign-active then enter-background with
//! its state preserved; returning to the guest moves it
//! through will-enter-foreground then did-become-active.
//! An edge-back never backgrounds the guest: it is a typed
//! guest event the navigation surface consumes.
//!
//! This module is the state machine only. Delivery to
//! guest code (app-delegate selectors, notifications, the
//! navigation pop) lives in `hle_dispatch`, and the JNI
//! surface lives in `lib.rs`. The machine is the single
//! source of truth for whether the guest is backgrounded,
//! so repeat Home presses and returns while already active
//! are no-ops that emit nothing.

/// Where the guest stands in the foreground cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestForegroundState {
    /// Foreground and active: the guest owns the screen.
    Active,
    /// Backgrounded by Home: state preserved, launcher
    /// showing.
    Backgrounded,
}

/// One lifecycle step delivered to the guest, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleEvent {
    WillResignActive,
    DidEnterBackground,
    WillEnterForeground,
    DidBecomeActive,
}

impl LifecycleEvent {
    /// The UIApplicationDelegate selector for this step.
    pub fn delegate_selector(self) -> &'static str {
        match self {
            LifecycleEvent::WillResignActive => "applicationWillResignActive:",
            LifecycleEvent::DidEnterBackground => "applicationDidEnterBackground:",
            LifecycleEvent::WillEnterForeground => "applicationWillEnterForeground:",
            LifecycleEvent::DidBecomeActive => "applicationDidBecomeActive:",
        }
    }

    /// The UIApplication notification posted for this step.
    pub fn notification_name(self) -> &'static str {
        match self {
            LifecycleEvent::WillResignActive => "UIApplicationWillResignActiveNotification",
            LifecycleEvent::DidEnterBackground => "UIApplicationDidEnterBackgroundNotification",
            LifecycleEvent::WillEnterForeground => "UIApplicationWillEnterForegroundNotification",
            LifecycleEvent::DidBecomeActive => "UIApplicationDidBecomeActiveNotification",
        }
    }
}

/// A completed left-edge back, as a typed guest event. The
/// sequence number orders edge-backs against each other;
/// `consumed` records whether the navigation surface
/// popped for it, so an edge-back at a navigation root is
/// a delivered-but-unconsumed event, not a silent drop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdgeBackEvent {
    pub sequence: u64,
    pub consumed: bool,
}

/// The lifecycle state machine for one guest session.
#[derive(Debug, Clone)]
pub struct GuestLifecycle {
    state: GuestForegroundState,
    edge_backs: Vec<EdgeBackEvent>,
    next_edge_back: u64,
}

impl Default for GuestLifecycle {
    fn default() -> Self {
        Self::new()
    }
}

impl GuestLifecycle {
    /// A freshly launched guest is foreground-active: the
    /// launch sequence already delivered did-become-active.
    pub const fn new() -> Self {
        Self {
            state: GuestForegroundState::Active,
            edge_backs: Vec::new(),
            next_edge_back: 1,
        }
    }

    pub fn state(&self) -> GuestForegroundState {
        self.state
    }

    pub fn is_backgrounded(&self) -> bool {
        self.state == GuestForegroundState::Backgrounded
    }

    /// Home: resign-active then enter-background, exactly
    /// once. A repeat Home while already backgrounded
    /// emits nothing.
    pub fn home(&mut self) -> Vec<LifecycleEvent> {
        match self.state {
            GuestForegroundState::Active => {
                self.state = GuestForegroundState::Backgrounded;
                vec![
                    LifecycleEvent::WillResignActive,
                    LifecycleEvent::DidEnterBackground,
                ]
            }
            GuestForegroundState::Backgrounded => Vec::new(),
        }
    }

    /// Return to the guest: will-enter-foreground then
    /// did-become-active. Returning while already active
    /// emits nothing.
    pub fn return_to_foreground(&mut self) -> Vec<LifecycleEvent> {
        match self.state {
            GuestForegroundState::Backgrounded => {
                self.state = GuestForegroundState::Active;
                vec![
                    LifecycleEvent::WillEnterForeground,
                    LifecycleEvent::DidBecomeActive,
                ]
            }
            GuestForegroundState::Active => Vec::new(),
        }
    }

    /// Record a completed left-edge back. The foreground
    /// state does not change; delivery decides consumption
    /// through `mark_edge_back_consumed`.
    pub fn edge_back(&mut self) -> EdgeBackEvent {
        let event = EdgeBackEvent {
            sequence: self.next_edge_back,
            consumed: false,
        };
        self.next_edge_back += 1;
        self.edge_backs.push(event);
        event
    }

    /// Mark one recorded edge-back consumed (the navigation
    /// surface popped for it). Returns false for an unknown
    /// sequence.
    pub fn mark_edge_back_consumed(&mut self, sequence: u64) -> bool {
        match self.edge_backs.iter_mut().find(|e| e.sequence == sequence) {
            Some(event) => {
                event.consumed = true;
                true
            }
            None => false,
        }
    }

    /// Every edge-back recorded so far, in order.
    pub fn edge_backs(&self) -> &[EdgeBackEvent] {
        &self.edge_backs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_emits_resign_then_background_exactly_once() {
        let mut lifecycle = GuestLifecycle::new();
        let events = lifecycle.home();
        assert_eq!(
            events,
            vec![
                LifecycleEvent::WillResignActive,
                LifecycleEvent::DidEnterBackground,
            ]
        );
        assert!(lifecycle.is_backgrounded());
        // A repeat Home is a no-op: no second resign, no
        // second background.
        assert!(lifecycle.home().is_empty());
        assert!(lifecycle.is_backgrounded());
    }

    #[test]
    fn return_emits_foreground_then_active() {
        let mut lifecycle = GuestLifecycle::new();
        lifecycle.home();
        let events = lifecycle.return_to_foreground();
        assert_eq!(
            events,
            vec![
                LifecycleEvent::WillEnterForeground,
                LifecycleEvent::DidBecomeActive,
            ]
        );
        assert_eq!(lifecycle.state(), GuestForegroundState::Active);
        // Returning while already active emits nothing.
        assert!(lifecycle.return_to_foreground().is_empty());
    }

    #[test]
    fn home_return_home_cycles_cleanly() {
        let mut lifecycle = GuestLifecycle::new();
        assert_eq!(lifecycle.home().len(), 2);
        assert_eq!(lifecycle.return_to_foreground().len(), 2);
        assert_eq!(
            lifecycle.home(),
            vec![
                LifecycleEvent::WillResignActive,
                LifecycleEvent::DidEnterBackground,
            ]
        );
        assert!(lifecycle.is_backgrounded());
    }

    #[test]
    fn edge_back_does_not_background() {
        let mut lifecycle = GuestLifecycle::new();
        let event = lifecycle.edge_back();
        assert_eq!(event.sequence, 1);
        assert!(!event.consumed);
        assert_eq!(lifecycle.state(), GuestForegroundState::Active);
        assert!(!lifecycle.is_backgrounded());
        // Home still works after an edge-back, and the
        // edge-back stays recorded across the cycle.
        assert_eq!(lifecycle.home().len(), 2);
        assert_eq!(lifecycle.edge_backs().len(), 1);
        assert_eq!(lifecycle.return_to_foreground().len(), 2);
        assert_eq!(lifecycle.edge_backs().len(), 1);
    }

    #[test]
    fn edge_backs_sequence_and_consumption() {
        let mut lifecycle = GuestLifecycle::new();
        let first = lifecycle.edge_back();
        let second = lifecycle.edge_back();
        assert_eq!((first.sequence, second.sequence), (1, 2));
        assert!(lifecycle.mark_edge_back_consumed(first.sequence));
        assert!(!lifecycle.mark_edge_back_consumed(99));
        let recorded = lifecycle.edge_backs();
        assert!(recorded[0].consumed);
        assert!(!recorded[1].consumed);
        assert_eq!(lifecycle.state(), GuestForegroundState::Active);
    }

    #[test]
    fn event_names_match_uikit() {
        assert_eq!(
            LifecycleEvent::WillResignActive.delegate_selector(),
            "applicationWillResignActive:"
        );
        assert_eq!(
            LifecycleEvent::DidEnterBackground.delegate_selector(),
            "applicationDidEnterBackground:"
        );
        assert_eq!(
            LifecycleEvent::WillEnterForeground.delegate_selector(),
            "applicationWillEnterForeground:"
        );
        assert_eq!(
            LifecycleEvent::DidBecomeActive.delegate_selector(),
            "applicationDidBecomeActive:"
        );
        assert_eq!(
            LifecycleEvent::WillResignActive.notification_name(),
            "UIApplicationWillResignActiveNotification"
        );
        assert_eq!(
            LifecycleEvent::DidEnterBackground.notification_name(),
            "UIApplicationDidEnterBackgroundNotification"
        );
        assert_eq!(
            LifecycleEvent::WillEnterForeground.notification_name(),
            "UIApplicationWillEnterForegroundNotification"
        );
        assert_eq!(
            LifecycleEvent::DidBecomeActive.notification_name(),
            "UIApplicationDidBecomeActiveNotification"
        );
    }
}
