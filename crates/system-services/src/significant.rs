//! Significant location changes.
//!
//! Milestone 35. `startMonitoringSignificantLocationChanges`
//! wakes the app when the device moves a significant distance,
//! in practice a cell-tower change. The host delivers locations
//! through `deliver_update`; an update is recorded only when the
//! device moved at least 500 metres from the last recorded
//! location, or when it is the first update. Small moves are
//! dropped, which is the point of the API: it trades precision
//! for battery.

use crate::{Location, ServiceError};
use crate::regions::distance_meters;

/// Minimum movement for an update to count as significant.
pub const SIGNIFICANT_DISTANCE_M: f64 = 500.0;

/// Records significant location changes delivered by the host.
/// Needs location authorization to start.
pub struct SignificantChangeMonitor {
    authorized: bool,
    monitoring: bool,
    updates: Vec<Location>,
    last_recorded: Option<Location>,
}

impl SignificantChangeMonitor {
    pub fn new() -> Self {
        Self {
            authorized: false,
            monitoring: false,
            updates: Vec::new(),
            last_recorded: None,
        }
    }

    pub fn request_authorization(&mut self) {
        self.authorized = true;
    }

    pub fn start_monitoring(&mut self) -> Result<(), ServiceError> {
        if !self.authorized {
            return Err(ServiceError::NotAuthorized(
                "significant location changes need location authorization".to_string(),
            ));
        }
        self.monitoring = true;
        Ok(())
    }

    pub fn stop_monitoring(&mut self) {
        self.monitoring = false;
    }

    pub fn is_monitoring(&self) -> bool {
        self.monitoring
    }

    /// Deliver a location from the host. Records it when the
    /// device moved at least 500 metres from the last recorded
    /// location, or when it is the first update. Returns true
    /// when the update was recorded.
    pub fn deliver_update(&mut self, location: Location) -> bool {
        if !self.monitoring {
            return false;
        }
        let significant = match self.last_recorded {
            None => true,
            Some(last) => distance_meters(last, location) >= SIGNIFICANT_DISTANCE_M,
        };
        if significant {
            self.updates.push(location);
            self.last_recorded = Some(location);
            true
        } else {
            false
        }
    }

    pub fn updates(&self) -> &[Location] {
        &self.updates
    }
}

impl Default for SignificantChangeMonitor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TEST_LOCATION;

    fn loc(lat: f64, lon: f64) -> Location {
        Location {
            latitude: lat,
            longitude: lon,
            altitude: 0.0,
            timestamp: 0.0,
        }
    }

    #[test]
    fn small_moves_are_dropped_large_moves_recorded() {
        let mut monitor = SignificantChangeMonitor::new();
        assert!(matches!(
            monitor.start_monitoring(),
            Err(ServiceError::NotAuthorized(_))
        ));
        monitor.request_authorization();
        monitor.start_monitoring().unwrap();
        // First update always counts.
        assert!(monitor.deliver_update(TEST_LOCATION));
        assert_eq!(monitor.updates().len(), 1);
        // 100 metres away: not significant.
        let near = loc(37.3358, -122.0090);
        assert!(!monitor.deliver_update(near));
        assert_eq!(monitor.updates().len(), 1);
        // About 1.1 km north: significant.
        let far = loc(37.3449, -122.0090);
        assert!(monitor.deliver_update(far));
        assert_eq!(monitor.updates().len(), 2);
        assert_eq!(monitor.updates()[1], far);
    }

    #[test]
    fn updates_stop_when_monitoring_stops() {
        let mut monitor = SignificantChangeMonitor::new();
        monitor.request_authorization();
        monitor.start_monitoring().unwrap();
        monitor.stop_monitoring();
        assert!(!monitor.is_monitoring());
        assert!(!monitor.deliver_update(TEST_LOCATION));
        assert_eq!(monitor.updates().len(), 0);
    }
}
