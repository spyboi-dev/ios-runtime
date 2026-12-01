//! ATTrackingManager: App Tracking Transparency. The status starts
//! NotDetermined; the first request resolves it to a caller-set
//! outcome (Authorized by default). Later requests return the
//! decided status without changing it.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackingStatus {
    NotDetermined,
    Restricted,
    Denied,
    Authorized,
}

pub struct TrackingManager {
    status: TrackingStatus,
    next_outcome: TrackingStatus,
    history: Vec<TrackingStatus>,
}

impl TrackingManager {
    pub fn new() -> Self {
        Self {
            status: TrackingStatus::NotDetermined,
            next_outcome: TrackingStatus::Authorized,
            history: Vec::new(),
        }
    }

    /// Every status a request resolved to, in order.
    pub fn request_history(&self) -> &[TrackingStatus] {
        &self.history
    }

    /// Forget the decision, back to NotDetermined, so the next
    /// request asks again.
    pub fn reset_authorization(&mut self) {
        self.status = TrackingStatus::NotDetermined;
    }

    pub fn status(&self) -> TrackingStatus {
        self.status
    }

    /// The outcome the next first request resolves to. Tests use
    /// this to drive the Denied and Restricted paths.
    pub fn set_next_outcome(&mut self, outcome: TrackingStatus) {
        self.next_outcome = outcome;
    }

    pub fn request_tracking_authorization(&mut self) -> TrackingStatus {
        if self.status == TrackingStatus::NotDetermined {
            self.status = self.next_outcome;
            self.history.push(self.status);
        }
        self.status
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_request_authorizes_and_second_keeps_it() {
        let mut m = TrackingManager::new();
        assert_eq!(m.status(), TrackingStatus::NotDetermined);
        assert_eq!(
            m.request_tracking_authorization(),
            TrackingStatus::Authorized
        );
        assert_eq!(
            m.request_tracking_authorization(),
            TrackingStatus::Authorized
        );
    }

    #[test]
    fn denied_outcome_sticks() {
        let mut m = TrackingManager::new();
        m.set_next_outcome(TrackingStatus::Denied);
        assert_eq!(m.request_tracking_authorization(), TrackingStatus::Denied);
        assert_eq!(m.request_tracking_authorization(), TrackingStatus::Denied);
    }

    #[test]
    fn restricted_outcome() {
        let mut m = TrackingManager::new();
        m.set_next_outcome(TrackingStatus::Restricted);
        assert_eq!(
            m.request_tracking_authorization(),
            TrackingStatus::Restricted
        );
    }
}
