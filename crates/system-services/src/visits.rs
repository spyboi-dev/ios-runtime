//! CoreLocation visits: `CLVisit`.
//!
//! Milestone 49. A visit is a stay at one coordinate between an
//! arrival and a departure time. The monitor records visits the
//! host pushes and answers range queries; there is no background
//! visit detection here, the host supplies the visits.

use crate::Location;

/// One visit: a coordinate, arrival and departure times in
/// seconds, and the horizontal accuracy in meters.
#[derive(Debug, Clone, PartialEq)]
pub struct CLVisit {
    pub coordinate: Location,
    pub arrival_time: f64,
    pub departure_time: f64,
    pub horizontal_accuracy: f64,
}

impl CLVisit {
    pub fn new(latitude: f64, longitude: f64, arrival_time: f64, departure_time: f64) -> Self {
        Self {
            coordinate: Location {
                latitude,
                longitude,
                altitude: 0.0,
                timestamp: arrival_time,
            },
            arrival_time,
            departure_time,
            horizontal_accuracy: 0.0,
        }
    }

    /// How long the visit lasted, in seconds.
    pub fn duration(&self) -> f64 {
        (self.departure_time - self.arrival_time).max(0.0)
    }
}

/// The visit monitor: visits the host records, in arrival
/// order.
#[derive(Debug, Default)]
pub struct CLVisitMonitor {
    visits: Vec<CLVisit>,
}

impl CLVisitMonitor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_visit(&mut self, visit: CLVisit) {
        self.visits.push(visit);
    }

    pub fn visits(&self) -> &[CLVisit] {
        &self.visits
    }

    /// Visits overlapping [start, end).
    pub fn visits_in_range(&self, start: f64, end: f64) -> Vec<&CLVisit> {
        self.visits
            .iter()
            .filter(|v| v.arrival_time < end && v.departure_time > start)
            .collect()
    }

    /// Total time spent in visits, in seconds.
    pub fn total_duration(&self) -> f64 {
        self.visits.iter().map(|v| v.duration()).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visit_duration_and_range_query() {
        let mut monitor = CLVisitMonitor::new();
        monitor.record_visit(CLVisit::new(37.3349, -122.0090, 100.0, 4600.0));
        monitor.record_visit(CLVisit::new(37.7749, -122.4194, 5000.0, 8600.0));
        assert_eq!(monitor.total_duration(), 8100.0);
        assert_eq!(monitor.visits_in_range(0.0, 1000.0).len(), 1);
        assert_eq!(monitor.visits_in_range(0.0, 9000.0).len(), 2);
        assert_eq!(monitor.visits_in_range(4600.0, 5000.0).len(), 0);
    }
}
