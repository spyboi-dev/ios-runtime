//! CoreMotion round 2: the pedometer and the motion activity
//! manager.
//!
//! Milestone 44. There is no motion hardware on this VM, so both
//! are caller-driven like the rest of this crate: the caller
//! pushes step events and activity updates, and queries aggregate
//! the pushed data over a time range. Device motion itself lives
//! in `lib.rs` since Milestone 19; this module adds the
//! quaternion form of `CMAttitude` there. Availability is
//! caller-set, never detected.

use crate::{CMAttitude, MotionError};

/// One pushed step event: steps and distance since the previous
/// event, plus floors climbed or descended.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PedometerEvent {
    pub at_unix: i64,
    pub steps: u64,
    pub distance_m: f64,
    pub floors_ascended: u32,
    pub floors_descended: u32,
}

/// Pedometer data over a time range: totals of the step events
/// inside it. Pace is seconds per meter over the range, when
/// the distance is positive.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CMPedometerData {
    pub start_unix: i64,
    pub end_unix: i64,
    pub number_of_steps: u64,
    pub distance_m: Option<f64>,
    pub floors_ascended: Option<u32>,
    pub floors_descended: Option<u32>,
    pub average_active_pace: Option<f64>,
}

/// The pedometer: caller-pushed step events, queried by range.
#[derive(Debug, Default)]
pub struct CMPedometer {
    step_counting_available: bool,
    distance_available: bool,
    floor_counting_available: bool,
    started: bool,
    from_unix: i64,
    events: Vec<PedometerEvent>,
}

impl CMPedometer {
    pub fn new() -> Self {
        Self::default()
    }

    /// The caller marks capabilities available: there is no
    /// hardware to ask, so availability is simulated.
    pub fn set_simulated_available(&mut self, capability: &str, available: bool) {
        match capability {
            "stepCounting" => self.step_counting_available = available,
            "distance" => self.distance_available = available,
            "floorCounting" => self.floor_counting_available = available,
            _ => {}
        }
    }

    pub fn is_step_counting_available(&self) -> bool {
        self.step_counting_available
    }

    pub fn is_distance_available(&self) -> bool {
        self.distance_available
    }

    pub fn is_floor_counting_available(&self) -> bool {
        self.floor_counting_available
    }

    pub fn start_pedometer_updates(&mut self, from_unix: i64) -> Result<(), MotionError> {
        if !self.step_counting_available {
            return Err(MotionError::NotAvailable("pedometer".to_string()));
        }
        if self.started {
            return Err(MotionError::AlreadyStarted("pedometer".to_string()));
        }
        self.started = true;
        self.from_unix = from_unix;
        Ok(())
    }

    pub fn stop_pedometer_updates(&mut self) {
        self.started = false;
    }

    pub fn is_started(&self) -> bool {
        self.started
    }

    /// Push a step event. Dropped while updates are stopped.
    pub fn push_steps(&mut self, event: PedometerEvent) {
        if self.started {
            self.events.push(event);
        }
    }

    /// Totals over `[from_unix, to_unix]`. Distance and floors
    /// are `None` when the caller never marked them available.
    pub fn query_pedometer_data(
        &self,
        from_unix: i64,
        to_unix: i64,
    ) -> Result<CMPedometerData, MotionError> {
        if !self.step_counting_available {
            return Err(MotionError::NotAvailable("pedometer".to_string()));
        }
        let mut steps = 0u64;
        let mut distance = 0.0f64;
        let mut up = 0u32;
        let mut down = 0u32;
        for event in self
            .events
            .iter()
            .filter(|e| e.at_unix >= from_unix && e.at_unix <= to_unix)
        {
            steps += event.steps;
            distance += event.distance_m;
            up += event.floors_ascended;
            down += event.floors_descended;
        }
        let pace = if self.distance_available && distance > 0.0 {
            Some((to_unix - from_unix).max(0) as f64 / distance)
        } else {
            None
        };
        Ok(CMPedometerData {
            start_unix: from_unix,
            end_unix: to_unix,
            number_of_steps: steps,
            distance_m: if self.distance_available {
                Some(distance)
            } else {
                None
            },
            floors_ascended: if self.floor_counting_available {
                Some(up)
            } else {
                None
            },
            floors_descended: if self.floor_counting_available {
                Some(down)
            } else {
                None
            },
            average_active_pace: pace,
        })
    }

    pub fn event_count(&self) -> usize {
        self.events.len()
    }

    /// A copy of the recorded step events, for aggregators like
    /// `StepHistory`.
    pub fn events_snapshot(&self) -> Vec<PedometerEvent> {
        self.events.clone()
    }
}

/// What the user is doing, as CoreMotion classifies it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CMMotionActivityType {
    Stationary,
    Walking,
    Running,
    Automotive,
    Cycling,
    Unknown,
}

/// One activity reading with its confidence and start time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CMMotionActivity {
    pub activity_type: CMMotionActivityType,
    pub confidence: CMMotionActivityConfidence,
    pub start_unix: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CMMotionActivityConfidence {
    Low,
    Medium,
    High,
}

/// The motion activity manager: caller-pushed activity
/// updates, queried by time range.
#[derive(Debug, Default)]
pub struct CMMotionActivityManager {
    available: bool,
    started: bool,
    activities: Vec<CMMotionActivity>,
}

impl CMMotionActivityManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_simulated_available(&mut self, available: bool) {
        self.available = available;
    }

    pub fn is_activity_available(&self) -> bool {
        self.available
    }

    pub fn start_activity_updates(&mut self) -> Result<(), MotionError> {
        if !self.available {
            return Err(MotionError::NotAvailable(
                "motion activity".to_string(),
            ));
        }
        if self.started {
            return Err(MotionError::AlreadyStarted(
                "motion activity".to_string(),
            ));
        }
        self.started = true;
        Ok(())
    }

    pub fn stop_activity_updates(&mut self) {
        self.started = false;
    }

    pub fn is_started(&self) -> bool {
        self.started
    }

    /// Push an activity reading. Dropped while updates are
    /// stopped.
    pub fn push_activity(&mut self, activity: CMMotionActivity) {
        if self.started {
            self.activities.push(activity);
        }
    }

    pub fn query_activity(&self, from_unix: i64, to_unix: i64) -> Vec<CMMotionActivity> {
        self.activities
            .iter()
            .copied()
            .filter(|a| a.start_unix >= from_unix && a.start_unix <= to_unix)
            .collect()
    }

    pub fn latest_activity(&self) -> Option<CMMotionActivity> {
        self.activities.last().copied()
    }

    /// A copy of the recorded activity readings, for aggregators
    /// like `ActivityLog`.
    pub fn activities_snapshot(&self) -> Vec<CMMotionActivity> {
        self.activities.clone()
    }
}

impl CMAttitude {
    /// The attitude as a quaternion (w, x, y, z), from
    /// roll/pitch/yaw with the ZYX intrinsic convention: yaw
    /// about z, then pitch about y, then roll about x.
    pub fn quaternion(&self) -> (f64, f64, f64, f64) {
        let (cr, sr) = ((self.roll / 2.0).cos(), (self.roll / 2.0).sin());
        let (cp, sp) = ((self.pitch / 2.0).cos(), (self.pitch / 2.0).sin());
        let (cy, sy) = ((self.yaw / 2.0).cos(), (self.yaw / 2.0).sin());
        (
            cr * cp * cy + sr * sp * sy,
            sr * cp * cy - cr * sp * sy,
            cr * sp * cy + sr * cp * sy,
            cr * cp * sy - sr * sp * cy,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pedometer_aggregates_events_in_range() {
        let mut pedometer = CMPedometer::new();
        assert!(pedometer.start_pedometer_updates(0).is_err());
        pedometer.set_simulated_available("stepCounting", true);
        pedometer.set_simulated_available("distance", true);
        pedometer.set_simulated_available("floorCounting", true);
        pedometer.start_pedometer_updates(0).unwrap();
        assert!(pedometer.start_pedometer_updates(0).is_err());
        for (at, steps) in [(10, 100u64), (70, 200), (130, 300)] {
            pedometer.push_steps(PedometerEvent {
                at_unix: at,
                steps,
                distance_m: steps as f64 * 0.7,
                floors_ascended: 1,
                floors_descended: 0,
            });
        }
        let data = pedometer.query_pedometer_data(0, 100).unwrap();
        assert_eq!(data.number_of_steps, 300);
        assert_eq!(data.distance_m, Some(210.0));
        assert_eq!(data.floors_ascended, Some(2));
        assert_eq!(data.floors_descended, Some(0));
        // 100 seconds over 210 meters.
        assert!((data.average_active_pace.unwrap() - 100.0 / 210.0).abs() < 1e-12);
        let all = pedometer.query_pedometer_data(0, 200).unwrap();
        assert_eq!(all.number_of_steps, 600);
        assert_eq!(pedometer.event_count(), 3);
        pedometer.stop_pedometer_updates();
        pedometer.push_steps(PedometerEvent {
            at_unix: 150,
            steps: 999,
            distance_m: 0.0,
            floors_ascended: 0,
            floors_descended: 0,
        });
        assert_eq!(pedometer.event_count(), 3);
    }

    #[test]
    fn pedometer_hides_unavailable_capabilities() {
        let mut pedometer = CMPedometer::new();
        pedometer.set_simulated_available("stepCounting", true);
        pedometer.start_pedometer_updates(0).unwrap();
        pedometer.push_steps(PedometerEvent {
            at_unix: 5,
            steps: 21,
            distance_m: 14.7,
            floors_ascended: 2,
            floors_descended: 1,
        });
        let data = pedometer.query_pedometer_data(0, 10).unwrap();
        assert_eq!(data.number_of_steps, 21);
        assert_eq!(data.distance_m, None);
        assert_eq!(data.floors_ascended, None);
        assert_eq!(data.average_active_pace, None);
        // No step counting at all: the query is an error.
        let bare = CMPedometer::new();
        assert!(bare.query_pedometer_data(0, 10).is_err());
    }

    #[test]
    fn activity_manager_records_and_queries() {
        let mut manager = CMMotionActivityManager::new();
        assert!(manager.start_activity_updates().is_err());
        manager.set_simulated_available(true);
        manager.start_activity_updates().unwrap();
        manager.push_activity(CMMotionActivity {
            activity_type: CMMotionActivityType::Walking,
            confidence: CMMotionActivityConfidence::High,
            start_unix: 10,
        });
        manager.push_activity(CMMotionActivity {
            activity_type: CMMotionActivityType::Running,
            confidence: CMMotionActivityConfidence::Medium,
            start_unix: 70,
        });
        manager.push_activity(CMMotionActivity {
            activity_type: CMMotionActivityType::Stationary,
            confidence: CMMotionActivityConfidence::Low,
            start_unix: 130,
        });
        let found = manager.query_activity(0, 100);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].activity_type, CMMotionActivityType::Walking);
        assert_eq!(found[1].activity_type, CMMotionActivityType::Running);
        assert_eq!(
            manager.latest_activity().unwrap().activity_type,
            CMMotionActivityType::Stationary
        );
        manager.stop_activity_updates();
        manager.push_activity(CMMotionActivity {
            activity_type: CMMotionActivityType::Cycling,
            confidence: CMMotionActivityConfidence::High,
            start_unix: 200,
        });
        assert!(manager.query_activity(0, 300).len() == 3);
    }

    #[test]
    fn attitude_quaternion_is_unit_for_zero_rotation() {
        let attitude = CMAttitude {
            roll: 0.0,
            pitch: 0.0,
            yaw: 0.0,
        };
        assert_eq!(attitude.quaternion(), (1.0, 0.0, 0.0, 0.0));
        // A 180-degree yaw flips x and y.
        let attitude = CMAttitude {
            roll: 0.0,
            pitch: 0.0,
            yaw: std::f64::consts::PI,
        };
        let (w, x, y, z) = attitude.quaternion();
        assert!(w.abs() < 1e-12);
        assert!(x.abs() < 1e-12);
        assert!(y.abs() < 1e-12);
        assert!((z - 1.0).abs() < 1e-12);
    }
}
