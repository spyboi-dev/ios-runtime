//! Round 3: sensors round 3, attitude round 3, activity round 3,
//! recording round 3.
//!
//! The fusion layer drives a real `CMMotionManager` (updates
//! started, samples pushed, latest values read back), the
//! attitude tracker integrates gyro rates, the activity
//! classifier turns acceleration windows into
//! `CMMotionActivity` readings fed through the real activity
//! manager and log, and the session recorder segments
//! `MotionRecorder` samples by named markers. All data is still
//! caller-pushed: there is no motion hardware on this VM.

use crate::pedometer::{
    CMMotionActivity, CMMotionActivityConfidence, CMMotionActivityManager, CMMotionActivityType,
};
use crate::round2::{tilt_from_acceleration, MotionRecorder};
use crate::{
    CMAttitude, CMDeviceMotion, CMMotionManager, MotionError, Vector3,
};

// ----------------------------------------------------------------
// Sensors round 3: fusion over a real motion manager
// ----------------------------------------------------------------

/// One fused reading: gravity separated from user acceleration,
/// tilt from the gravity estimate, and a compass heading from
/// the magnetometer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FusedReading3 {
    pub gravity: Vector3,
    pub user_acceleration: Vector3,
    pub pitch: f64,
    pub roll: f64,
    pub heading_degrees: f64,
    pub timestamp: f64,
}

/// Fuses accelerometer, gyroscope, and magnetometer samples from
/// a `CMMotionManager` it owns. Gravity is a low-pass estimate
/// of the accelerometer stream (`alpha` weight on the newest
/// sample); user acceleration is what remains. Heading is
/// `atan2(y, x)` of the magnetic field in degrees, 0..360.
#[derive(Debug)]
pub struct SensorFusion3 {
    manager: CMMotionManager,
    alpha: f64,
    gravity: Option<Vector3>,
    readings: Vec<FusedReading3>,
}

impl SensorFusion3 {
    pub fn new(alpha: f64) -> Self {
        Self {
            manager: CMMotionManager::new(),
            alpha: alpha.clamp(0.0, 1.0),
            gravity: None,
            readings: Vec::new(),
        }
    }

    /// Mark all three sensors available and start their updates.
    pub fn start(&mut self) -> Result<(), MotionError> {
        for sensor in ["accelerometer", "gyro", "magnetometer"] {
            self.manager.set_simulated_available(sensor, true);
        }
        self.manager.start_accelerometer_updates()?;
        self.manager.start_gyro_updates()?;
        self.manager.start_magnetometer_updates()?;
        Ok(())
    }

    pub fn stop(&mut self) {
        self.manager.stop_accelerometer_updates();
        self.manager.stop_gyro_updates();
        self.manager.stop_magnetometer_updates();
    }

    pub fn manager(&self) -> &CMMotionManager {
        &self.manager
    }

    /// Push one sample set at the manager's current clock and
    /// fuse it. Returns the fused reading.
    pub fn push(
        &mut self,
        acceleration: Vector3,
        rotation_rate: Vector3,
        magnetic_field: Vector3,
    ) -> Result<FusedReading3, MotionError> {
        self.manager.push_accelerometer(acceleration);
        self.manager.push_gyro(rotation_rate);
        self.manager.push_magnetometer(magnetic_field);
        let accel = self.manager.accelerometer_data()?.acceleration;
        let field = self.manager.magnetometer_data()?.magnetic_field;
        let timestamp = self.manager.now();
        let gravity = match self.gravity {
            None => accel,
            Some(g) => (
                g.0 + self.alpha * (accel.0 - g.0),
                g.1 + self.alpha * (accel.1 - g.1),
                g.2 + self.alpha * (accel.2 - g.2),
            ),
        };
        self.gravity = Some(gravity);
        let user_acceleration = (
            accel.0 - gravity.0,
            accel.1 - gravity.1,
            accel.2 - gravity.2,
        );
        let (pitch, roll) = tilt_from_acceleration(gravity);
        let mut heading = field.1.atan2(field.0).to_degrees();
        if heading < 0.0 {
            heading += 360.0;
        }
        let reading = FusedReading3 {
            gravity,
            user_acceleration,
            pitch,
            roll,
            heading_degrees: heading,
            timestamp,
        };
        self.readings.push(reading);
        Ok(reading)
    }

    pub fn advance(&mut self, dt: f64) {
        self.manager.advance(dt);
    }

    pub fn reading_count(&self) -> usize {
        self.readings.len()
    }

    pub fn latest(&self) -> Option<FusedReading3> {
        self.readings.last().copied()
    }

    /// Largest user-acceleration magnitude across all readings.
    pub fn peak_user_acceleration(&self) -> f64 {
        self.readings
            .iter()
            .map(|r| magnitude(r.user_acceleration))
            .fold(0.0, f64::max)
    }
}

fn magnitude(v: Vector3) -> f64 {
    (v.0 * v.0 + v.1 * v.1 + v.2 * v.2).sqrt()
}

// ----------------------------------------------------------------
// Attitude round 3: gyro integration
// ----------------------------------------------------------------

/// Integrates gyroscope rotation rates into an attitude. Angles
/// wrap to (-pi, pi]; the unwrapped totals keep counting, so a
/// full turn reads as 2pi of travel even though the attitude
/// returns to its start.
#[derive(Debug, Clone)]
pub struct AttitudeTracker3 {
    attitude: CMAttitude,
    totals: Vector3,
    samples: usize,
}

impl Default for AttitudeTracker3 {
    fn default() -> Self {
        Self {
            attitude: CMAttitude {
                roll: 0.0,
                pitch: 0.0,
                yaw: 0.0,
            },
            totals: (0.0, 0.0, 0.0),
            samples: 0,
        }
    }
}

impl AttitudeTracker3 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Integrate one gyro sample over `dt` seconds.
    pub fn push(&mut self, rotation_rate: Vector3, dt: f64) {
        let (dx, dy, dz) = (
            rotation_rate.0 * dt,
            rotation_rate.1 * dt,
            rotation_rate.2 * dt,
        );
        self.totals.0 += dx;
        self.totals.1 += dy;
        self.totals.2 += dz;
        self.attitude.roll = wrap_angle(self.attitude.roll + dx);
        self.attitude.pitch = wrap_angle(self.attitude.pitch + dy);
        self.attitude.yaw = wrap_angle(self.attitude.yaw + dz);
        self.samples += 1;
    }

    pub fn attitude(&self) -> CMAttitude {
        self.attitude
    }

    /// Unwrapped rotation totals per axis, in radians.
    pub fn totals(&self) -> Vector3 {
        self.totals
    }

    pub fn sample_count(&self) -> usize {
        self.samples
    }

    /// Total rotation magnitude across all axes.
    pub fn total_rotation(&self) -> f64 {
        magnitude(self.totals)
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

fn wrap_angle(angle: f64) -> f64 {
    let tau = std::f64::consts::TAU;
    let mut wrapped = angle % tau;
    if wrapped > std::f64::consts::PI {
        wrapped -= tau;
    } else if wrapped <= -std::f64::consts::PI {
        wrapped += tau;
    }
    wrapped
}

// ----------------------------------------------------------------
// Activity round 3: classification from acceleration windows
// ----------------------------------------------------------------

/// Classifies windows of accelerometer magnitudes into motion
/// activities. A still device reads ~1 g with low variance;
/// walking adds moderate variance; running adds more. Confidence
/// reflects how far the variance sits from the nearest boundary.
#[derive(Debug, Clone, Copy)]
pub struct ActivityClassifier3 {
    pub walking_variance: f64,
    pub running_variance: f64,
}

impl Default for ActivityClassifier3 {
    fn default() -> Self {
        Self {
            walking_variance: 0.01,
            running_variance: 0.10,
        }
    }
}

impl ActivityClassifier3 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Mean and population variance of a magnitude window.
    pub fn window_stats(magnitudes: &[f64]) -> (f64, f64) {
        if magnitudes.is_empty() {
            return (0.0, 0.0);
        }
        let mean = magnitudes.iter().sum::<f64>() / magnitudes.len() as f64;
        let variance = magnitudes
            .iter()
            .map(|m| (m - mean) * (m - mean))
            .sum::<f64>()
            / magnitudes.len() as f64;
        (mean, variance)
    }

    pub fn classify(&self, magnitudes: &[f64]) -> (CMMotionActivityType, CMMotionActivityConfidence) {
        let (_, variance) = Self::window_stats(magnitudes);
        if variance < self.walking_variance {
            let confidence = if variance < self.walking_variance * 0.25 {
                CMMotionActivityConfidence::High
            } else {
                CMMotionActivityConfidence::Medium
            };
            (CMMotionActivityType::Stationary, confidence)
        } else if variance < self.running_variance {
            let mid = (self.walking_variance + self.running_variance) / 2.0;
            let confidence = if (variance - mid).abs() < (self.running_variance - mid) * 0.5 {
                CMMotionActivityConfidence::High
            } else {
                CMMotionActivityConfidence::Medium
            };
            (CMMotionActivityType::Walking, confidence)
        } else {
            let confidence = if variance > self.running_variance * 2.0 {
                CMMotionActivityConfidence::High
            } else {
                CMMotionActivityConfidence::Medium
            };
            (CMMotionActivityType::Running, confidence)
        }
    }

    /// Classify a window and push the reading through a real
    /// activity manager (which drops it while updates are
    /// stopped, exactly as the manager behaves on its own).
    pub fn classify_into(
        &self,
        manager: &mut CMMotionActivityManager,
        magnitudes: &[f64],
        at_unix: i64,
    ) -> CMMotionActivity {
        let (activity_type, confidence) = self.classify(magnitudes);
        let activity = CMMotionActivity {
            activity_type,
            confidence,
            start_unix: at_unix,
        };
        manager.push_activity(activity);
        activity
    }
}

// ----------------------------------------------------------------
// Recording round 3: marked sessions
// ----------------------------------------------------------------

/// One named segment of a recording session.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionSegment3 {
    pub name: String,
    pub sample_count: usize,
    pub peak_user_acceleration: f64,
    pub max_rotation_rate: f64,
}

/// A recording session: device-motion samples with named markers
/// dropped between them. Segments are the stretches of samples
/// between markers; each segment's statistics come from a real
/// `MotionRecorder` over that stretch.
#[derive(Debug, Default)]
pub struct MotionSession3 {
    recorder: MotionRecorder,
    markers: Vec<(String, usize)>, // (name, sample index where it starts)
}

impl MotionSession3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, motion: CMDeviceMotion) {
        self.recorder.push(motion);
    }

    /// Drop a named marker at the current sample count. Samples
    /// recorded after it belong to this marker's segment.
    pub fn mark(&mut self, name: &str) {
        self.markers.push((name.to_string(), self.recorder.count()));
    }

    pub fn sample_count(&self) -> usize {
        self.recorder.count()
    }

    pub fn marker_count(&self) -> usize {
        self.markers.len()
    }

    /// Segments in marker order. Samples before the first marker
    /// form an unnamed segment only when there are any.
    pub fn segments(&self) -> Vec<SessionSegment3> {
        let total = self.recorder.count();
        let mut bounds: Vec<(String, usize)> = Vec::new();
        if self.markers.first().is_none_or(|(_, at)| *at > 0) && total > 0 {
            bounds.push((String::new(), 0));
        }
        bounds.extend(self.markers.iter().cloned());
        let mut segments = Vec::new();
        for (i, (name, start)) in bounds.iter().enumerate() {
            let end = bounds.get(i + 1).map_or(total, |(_, at)| *at);
            let mut segment_recorder = MotionRecorder::new();
            for motion in self.recorder.samples_in_range(f64::MIN, f64::MAX)[*start..end].iter() {
                segment_recorder.push(*motion);
            }
            segments.push(SessionSegment3 {
                name: name.clone(),
                sample_count: segment_recorder.count(),
                peak_user_acceleration: segment_recorder.peak_user_acceleration(),
                max_rotation_rate: segment_recorder.max_rotation_rate(),
            });
        }
        segments
    }

    /// The segment with the highest peak user acceleration.
    pub fn most_intense_segment(&self) -> Option<SessionSegment3> {
        self.segments()
            .into_iter()
            .max_by(|a, b| {
                a.peak_user_acceleration
                    .partial_cmp(&b.peak_user_acceleration)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::round2::ActivityLog;

    fn motion(user_acceleration: Vector3, rotation_rate: Vector3, timestamp: f64) -> CMDeviceMotion {
        CMDeviceMotion {
            attitude: CMAttitude {
                roll: 0.0,
                pitch: 0.0,
                yaw: 0.0,
            },
            rotation_rate,
            gravity: (0.0, 0.0, -1.0),
            user_acceleration,
            magnetic_field: (20.0, 0.0, -40.0),
            timestamp,
        }
    }

    #[test]
    fn fusion_separates_gravity_and_computes_heading() {
        let mut fusion = SensorFusion3::new(0.5);
        fusion.start().unwrap();
        // Still device, gravity along -z, field pointing +x.
        let first = fusion
            .push((0.0, 0.0, -1.0), (0.0, 0.0, 0.0), (25.0, 0.0, -40.0))
            .unwrap();
        assert_eq!(first.gravity, (0.0, 0.0, -1.0));
        assert_eq!(first.user_acceleration, (0.0, 0.0, 0.0));
        assert_eq!(first.heading_degrees, 0.0);
        assert_eq!(first.pitch, 0.0);
        // Field along +y: heading 90. A jolt on x: half of it
        // lands in the gravity estimate at alpha 0.5.
        fusion.advance(0.1);
        let second = fusion
            .push((1.0, 0.0, -1.0), (0.0, 0.0, 0.0), (0.0, 25.0, -40.0))
            .unwrap();
        assert_eq!(second.gravity, (0.5, 0.0, -1.0));
        assert_eq!(second.user_acceleration, (0.5, 0.0, 0.0));
        assert_eq!(second.heading_degrees, 90.0);
        assert_eq!(fusion.reading_count(), 2);
        assert_eq!(fusion.peak_user_acceleration(), 0.5);
        assert_eq!(fusion.latest().unwrap().timestamp, 0.1);
    }

    #[test]
    fn fusion_requires_started_sensors() {
        let mut fusion = SensorFusion3::new(0.5);
        // Updates never started: the manager read fails typed.
        assert!(matches!(
            fusion.push((0.0, 0.0, -1.0), (0.0, 0.0, 0.0), (25.0, 0.0, -40.0)),
            Err(MotionError::NotStarted(_))
        ));
        fusion.start().unwrap();
        assert!(fusion.start().is_err()); // already started
    }

    #[test]
    fn attitude_tracker_integrates_and_wraps() {
        let mut tracker = AttitudeTracker3::new();
        // Yaw at 1 rad/s for 0.5 s, four times: 2 rad total.
        for _ in 0..4 {
            tracker.push((0.0, 0.0, 1.0), 0.5);
        }
        assert_eq!(tracker.sample_count(), 4);
        assert_eq!(tracker.attitude().yaw, 2.0);
        assert_eq!(tracker.totals(), (0.0, 0.0, 2.0));
        // Keep turning past pi: attitude wraps, totals do not.
        tracker.push((0.0, 0.0, 1.0), 2.0);
        let expected = 4.0 - std::f64::consts::TAU;
        assert!((tracker.attitude().yaw - expected).abs() < 1e-12);
        assert_eq!(tracker.totals().2, 4.0);
        assert_eq!(tracker.total_rotation(), 4.0);
        tracker.reset();
        assert_eq!(tracker.attitude().yaw, 0.0);
        assert_eq!(tracker.sample_count(), 0);
    }

    #[test]
    fn attitude_tracker_roll_and_pitch_axes() {
        let mut tracker = AttitudeTracker3::new();
        tracker.push((0.25, -0.5, 0.0), 2.0);
        assert_eq!(tracker.attitude().roll, 0.5);
        assert_eq!(tracker.attitude().pitch, -1.0);
        assert_eq!(tracker.totals(), (0.5, -1.0, 0.0));
    }

    #[test]
    fn classifier_stationary_walking_running() {
        let classifier = ActivityClassifier3::new();
        let still = [1.0, 1.0, 1.0, 1.0];
        assert_eq!(
            classifier.classify(&still),
            (
                CMMotionActivityType::Stationary,
                CMMotionActivityConfidence::High
            )
        );
        // Alternating 1.0/1.4: variance 0.04 -> walking.
        let walking = [1.0, 1.4, 1.0, 1.4];
        let (mean, variance) = ActivityClassifier3::window_stats(&walking);
        assert!((mean - 1.2).abs() < 1e-12);
        assert!((variance - 0.04).abs() < 1e-12);
        assert_eq!(
            classifier.classify(&walking).0,
            CMMotionActivityType::Walking
        );
        // Alternating 0.5/2.0: variance 0.5625 -> running, high.
        let running = [0.5, 2.0, 0.5, 2.0];
        assert_eq!(
            classifier.classify(&running),
            (
                CMMotionActivityType::Running,
                CMMotionActivityConfidence::High
            )
        );
    }

    #[test]
    fn classifier_feeds_manager_and_log() {
        let classifier = ActivityClassifier3::new();
        let mut manager = CMMotionActivityManager::new();
        manager.set_simulated_available(true);
        manager.start_activity_updates().unwrap();
        let walking = [1.0, 1.4, 1.0, 1.4];
        let still = [1.0, 1.0, 1.0, 1.0];
        classifier.classify_into(&mut manager, &walking, 100);
        classifier.classify_into(&mut manager, &walking, 200);
        classifier.classify_into(&mut manager, &still, 300);
        assert_eq!(manager.query_activity(0, 1000).len(), 3);
        let mut log = ActivityLog::new();
        log.record(&manager);
        assert_eq!(
            log.dominant_activity(0, 1000),
            Some(CMMotionActivityType::Walking)
        );
        assert_eq!(log.transitions(0, 1000), 1);
    }

    #[test]
    fn session_segments_by_markers() {
        let mut session = MotionSession3::new();
        session.record(motion((0.1, 0.0, 0.0), (0.0, 0.0, 0.0), 0.0));
        session.mark("warmup");
        session.record(motion((0.3, 0.0, 0.0), (1.0, 0.0, 0.0), 1.0));
        session.record(motion((0.4, 0.0, 0.0), (0.0, 2.0, 0.0), 2.0));
        session.mark("sprint");
        session.record(motion((0.0, 0.0, 1.5), (0.0, 0.0, 0.5), 3.0));
        assert_eq!(session.sample_count(), 4);
        assert_eq!(session.marker_count(), 2);
        let segments = session.segments();
        assert_eq!(segments.len(), 3);
        assert_eq!(segments[0].name, "");
        assert_eq!(segments[0].sample_count, 1);
        assert_eq!(segments[1].name, "warmup");
        assert_eq!(segments[1].sample_count, 2);
        assert_eq!(segments[1].peak_user_acceleration, 0.4);
        assert_eq!(segments[1].max_rotation_rate, 2.0);
        assert_eq!(segments[2].name, "sprint");
        assert_eq!(segments[2].peak_user_acceleration, 1.5);
        let intense = session.most_intense_segment().unwrap();
        assert_eq!(intense.name, "sprint");
    }

    #[test]
    fn session_without_markers_is_one_segment() {
        let mut session = MotionSession3::new();
        assert!(session.segments().is_empty());
        session.record(motion((0.2, 0.0, 0.0), (0.0, 0.0, 0.0), 0.0));
        let segments = session.segments();
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].sample_count, 1);
        assert_eq!(segments[0].peak_user_acceleration, 0.2);
    }
}
