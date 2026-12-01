//! CoreMotion round 4: pedometer history, activity summaries,
//! attitude tracking, sensor fusion helpers, and motion recording.
//!
//! Milestone 64. Everything here is caller-driven like the rest
//! of this crate: there is no motion hardware on this VM, so the
//! caller pushes step events, activity readings, and samples, and
//! these types aggregate what was pushed. The tilt estimate comes
//! from the accelerometer gravity vector alone, not from a real
//! sensor-fusion filter.

use crate::pedometer::{
    CMMotionActivity, CMMotionActivityManager, CMMotionActivityType, CMPedometer, PedometerEvent,
};
use crate::{CMAttitude, CMDeviceMotion, Vector3};

/// Step totals bucketed by UTC day, from the events a
/// `CMPedometer` recorded. A day is `at_unix / 86_400`.
#[derive(Debug, Default)]
pub struct StepHistory {
    events: Vec<PedometerEvent>,
}

impl StepHistory {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record the events a pedometer already collected.
    pub fn record(&mut self, pedometer: &CMPedometer) {
        self.events = pedometer.events_snapshot();
    }

    pub fn push(&mut self, event: PedometerEvent) {
        self.events.push(event);
    }

    fn day_of(at_unix: i64) -> i64 {
        at_unix.div_euclid(86_400)
    }

    /// Steps on one UTC day.
    pub fn daily_steps(&self, day_unix: i64) -> u64 {
        let day = Self::day_of(day_unix);
        self.events
            .iter()
            .filter(|e| Self::day_of(e.at_unix) == day)
            .map(|e| e.steps)
            .sum()
    }

    /// Steps in `[from_unix, to_unix]`.
    pub fn total_in_range(&self, from_unix: i64, to_unix: i64) -> u64 {
        self.events
            .iter()
            .filter(|e| e.at_unix >= from_unix && e.at_unix <= to_unix)
            .map(|e| e.steps)
            .sum()
    }

    /// The day with the most steps in the range, and its count.
    pub fn best_day(&self, from_unix: i64, to_unix: i64) -> Option<(i64, u64)> {
        let mut best: Option<(i64, u64)> = None;
        for event in self
            .events
            .iter()
            .filter(|e| e.at_unix >= from_unix && e.at_unix <= to_unix)
        {
            let day = Self::day_of(event.at_unix);
            let total = self.daily_steps(day * 86_400);
            if best.map_or(true, |(_, b)| total > b) {
                best = Some((day, total));
            }
        }
        best
    }

    /// Steps per minute over the window; zero when the window
    /// is empty.
    pub fn cadence(&self, from_unix: i64, to_unix: i64) -> f64 {
        let minutes = (to_unix - from_unix).max(0) as f64 / 60.0;
        if minutes <= 0.0 {
            return 0.0;
        }
        self.total_in_range(from_unix, to_unix) as f64 / minutes
    }
}

/// Activity counts per type over a time range, from the readings
/// a `CMMotionActivityManager` recorded.
#[derive(Debug, Default)]
pub struct ActivityLog {
    activities: Vec<CMMotionActivity>,
}

impl ActivityLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record the readings an activity manager already collected.
    pub fn record(&mut self, manager: &CMMotionActivityManager) {
        self.activities = manager.activities_snapshot();
    }

    pub fn push(&mut self, activity: CMMotionActivity) {
        self.activities.push(activity);
    }

    fn in_range(&self, from_unix: i64, to_unix: i64) -> Vec<CMMotionActivity> {
        self.activities
            .iter()
            .copied()
            .filter(|a| a.start_unix >= from_unix && a.start_unix <= to_unix)
            .collect()
    }

    /// Readings per activity type, in the enum's declaration
    /// order: Stationary, Walking, Running, Automotive, Cycling,
    /// Unknown.
    pub fn counts_by_type(&self, from_unix: i64, to_unix: i64) -> [usize; 6] {
        let mut counts = [0usize; 6];
        for activity in self.in_range(from_unix, to_unix) {
            counts[activity.activity_type as usize] += 1;
        }
        counts
    }

    /// The activity type with the most readings in the range.
    /// Ties go to the type listed first.
    pub fn dominant_activity(&self, from_unix: i64, to_unix: i64) -> Option<CMMotionActivityType> {
        let counts = self.counts_by_type(from_unix, to_unix);
        let mut best: Option<(usize, usize)> = None;
        for (i, &count) in counts.iter().enumerate() {
            if count > 0 && best.map_or(true, |(_, b)| count > b) {
                best = Some((i, count));
            }
        }
        best.map(|(i, _)| match i {
            0 => CMMotionActivityType::Stationary,
            1 => CMMotionActivityType::Walking,
            2 => CMMotionActivityType::Running,
            3 => CMMotionActivityType::Automotive,
            4 => CMMotionActivityType::Cycling,
            _ => CMMotionActivityType::Unknown,
        })
    }

    /// How many times the activity type changed between
    /// consecutive readings in the range.
    pub fn transitions(&self, from_unix: i64, to_unix: i64) -> usize {
        self.in_range(from_unix, to_unix)
            .windows(2)
            .filter(|w| w[0].activity_type != w[1].activity_type)
            .count()
    }
}

/// Pitch and roll from one accelerometer reading, treating the
/// reading as the gravity vector. Pitch is the rotation about
/// the y axis, roll about the x axis, both in radians.
pub fn tilt_from_acceleration(acceleration: Vector3) -> (f64, f64) {
    let (x, y, z) = acceleration;
    let pitch = (-x).atan2((y * y + z * z).sqrt());
    let roll = y.atan2((x * x + z * z).sqrt());
    (pitch, roll)
}

/// Counts shakes: an accelerometer sample whose magnitude is
/// more than 0.5 g away from 1 g, at most one per cooldown
/// window on the caller-driven clock.
#[derive(Debug)]
pub struct ShakeDetector {
    threshold_g: f64,
    cooldown_s: f64,
    last_shake_at: Option<f64>,
    count: u32,
}

impl ShakeDetector {
    pub fn new() -> Self {
        Self {
            threshold_g: 0.5,
            cooldown_s: 0.5,
            last_shake_at: None,
            count: 0,
        }
    }

    pub fn with_threshold(mut self, threshold_g: f64, cooldown_s: f64) -> Self {
        self.threshold_g = threshold_g;
        self.cooldown_s = cooldown_s;
        self
    }

    /// Push a sample at `timestamp`. Returns true when it counts
    /// as a new shake.
    pub fn push(&mut self, timestamp: f64, acceleration: Vector3) -> bool {
        let (x, y, z) = acceleration;
        let magnitude = (x * x + y * y + z * z).sqrt();
        if (magnitude - 1.0).abs() <= self.threshold_g {
            return false;
        }
        if let Some(last) = self.last_shake_at {
            if timestamp - last < self.cooldown_s {
                return false;
            }
        }
        self.last_shake_at = Some(timestamp);
        self.count += 1;
        true
    }

    pub fn shake_count(&self) -> u32 {
        self.count
    }
}

/// A moving average over the last N pushed attitudes.
#[derive(Debug)]
pub struct AttitudeSmoother {
    window: usize,
    attitudes: Vec<CMAttitude>,
    total_yaw_change: f64,
}

impl AttitudeSmoother {
    pub fn new(window: usize) -> Self {
        Self {
            window: window.max(1),
            attitudes: Vec::new(),
            total_yaw_change: 0.0,
        }
    }

    pub fn push(&mut self, attitude: CMAttitude) {
        if let Some(last) = self.attitudes.last() {
            self.total_yaw_change += (attitude.yaw - last.yaw).abs();
        }
        self.attitudes.push(attitude);
        if self.attitudes.len() > self.window {
            self.attitudes.remove(0);
        }
    }

    /// The mean of the attitudes currently in the window.
    pub fn smoothed(&self) -> Option<CMAttitude> {
        if self.attitudes.is_empty() {
            return None;
        }
        let n = self.attitudes.len() as f64;
        Some(CMAttitude {
            roll: self.attitudes.iter().map(|a| a.roll).sum::<f64>() / n,
            pitch: self.attitudes.iter().map(|a| a.pitch).sum::<f64>() / n,
            yaw: self.attitudes.iter().map(|a| a.yaw).sum::<f64>() / n,
        })
    }

    /// Sum of |yaw change| between consecutive pushed attitudes.
    pub fn total_yaw_change(&self) -> f64 {
        self.total_yaw_change
    }

    pub fn count(&self) -> usize {
        self.attitudes.len()
    }
}

/// Device-motion samples recorded for later queries.
#[derive(Debug, Default)]
pub struct MotionRecorder {
    samples: Vec<CMDeviceMotion>,
}

impl MotionRecorder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, motion: CMDeviceMotion) {
        self.samples.push(motion);
    }

    pub fn count(&self) -> usize {
        self.samples.len()
    }

    /// The largest user-acceleration magnitude recorded.
    pub fn peak_user_acceleration(&self) -> f64 {
        self.samples
            .iter()
            .map(|s| {
                let (x, y, z) = s.user_acceleration;
                (x * x + y * y + z * z).sqrt()
            })
            .fold(0.0, f64::max)
    }

    /// The mean gravity vector across all samples.
    pub fn average_gravity(&self) -> Option<Vector3> {
        if self.samples.is_empty() {
            return None;
        }
        let n = self.samples.len() as f64;
        Some((
            self.samples.iter().map(|s| s.gravity.0).sum::<f64>() / n,
            self.samples.iter().map(|s| s.gravity.1).sum::<f64>() / n,
            self.samples.iter().map(|s| s.gravity.2).sum::<f64>() / n,
        ))
    }

    /// Samples whose timestamp falls in `[start, end]`.
    pub fn samples_in_range(&self, start: f64, end: f64) -> Vec<CMDeviceMotion> {
        self.samples
            .iter()
            .copied()
            .filter(|s| s.timestamp >= start && s.timestamp <= end)
            .collect()
    }

    /// The largest rotation-rate magnitude recorded.
    pub fn max_rotation_rate(&self) -> f64 {
        self.samples
            .iter()
            .map(|s| {
                let (x, y, z) = s.rotation_rate;
                (x * x + y * y + z * z).sqrt()
            })
            .fold(0.0, f64::max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pedometer::{CMMotionActivityConfidence, PedometerEvent};

    fn step_event(at_unix: i64, steps: u64) -> PedometerEvent {
        PedometerEvent {
            at_unix,
            steps,
            distance_m: steps as f64 * 0.7,
            floors_ascended: 0,
            floors_descended: 0,
        }
    }

    fn activity(activity_type: CMMotionActivityType, start_unix: i64) -> CMMotionActivity {
        CMMotionActivity {
            activity_type,
            confidence: CMMotionActivityConfidence::High,
            start_unix,
        }
    }

    #[test]
    fn step_history_buckets_days_and_finds_best() {
        let mut history = StepHistory::new();
        history.push(step_event(1_700_000_000, 100));
        history.push(step_event(1_700_000_600, 50));
        history.push(step_event(1_700_086_400, 300));
        assert_eq!(history.daily_steps(1_700_000_000), 150);
        assert_eq!(history.daily_steps(1_700_086_400), 300);
        assert_eq!(history.total_in_range(1_700_000_000, 1_700_086_400), 450);
        let (day, steps) = history.best_day(1_700_000_000, 1_700_086_400).unwrap();
        assert_eq!(steps, 300);
        assert_eq!(day, 1_700_086_400 / 86_400);
        // 150 steps over 10 minutes is 15 steps per minute.
        assert!((history.cadence(1_700_000_000, 1_700_000_600) - 15.0).abs() < 1e-9);
        assert_eq!(history.cadence(1_700_000_000, 1_700_000_000), 0.0);
    }

    #[test]
    fn step_history_records_from_pedometer() {
        let mut pedometer = CMPedometer::new();
        pedometer.set_simulated_available("stepCounting", true);
        pedometer.start_pedometer_updates(1_700_000_000).unwrap();
        for i in 0..21 {
            pedometer.push_steps(step_event(1_700_000_000 + i * 60, 10));
        }
        let mut history = StepHistory::new();
        history.record(&pedometer);
        assert_eq!(history.total_in_range(1_700_000_000, 1_700_001_260), 210);
    }

    #[test]
    fn activity_log_counts_dominant_and_transitions() {
        let mut log = ActivityLog::new();
        log.push(activity(CMMotionActivityType::Walking, 100));
        log.push(activity(CMMotionActivityType::Walking, 200));
        log.push(activity(CMMotionActivityType::Running, 300));
        log.push(activity(CMMotionActivityType::Stationary, 400));
        log.push(activity(CMMotionActivityType::Stationary, 500));
        log.push(activity(CMMotionActivityType::Stationary, 600));
        assert_eq!(log.counts_by_type(0, 1000), [3, 2, 1, 0, 0, 0]);
        assert_eq!(
            log.dominant_activity(0, 1000),
            Some(CMMotionActivityType::Stationary)
        );
        assert_eq!(log.transitions(0, 1000), 2);
        assert_eq!(log.dominant_activity(0, 250), Some(CMMotionActivityType::Walking));
        assert_eq!(log.dominant_activity(5000, 6000), None);
    }

    #[test]
    fn tilt_from_flat_and_tilted_acceleration() {
        let (pitch, roll) = tilt_from_acceleration((0.0, 0.0, -1.0));
        assert!((pitch - 0.0).abs() < 1e-9);
        assert!((roll - 0.0).abs() < 1e-9);
        // Gravity pointing along +x: pitched -90 degrees.
        let (pitch, roll) = tilt_from_acceleration((1.0, 0.0, 0.0));
        assert!((pitch + std::f64::consts::FRAC_PI_2).abs() < 1e-9);
        assert!((roll - 0.0).abs() < 1e-9);
        // Gravity pointing along +y: rolled 90 degrees.
        let (pitch, roll) = tilt_from_acceleration((0.0, 1.0, 0.0));
        assert!((pitch - 0.0).abs() < 1e-9);
        assert!((roll - std::f64::consts::FRAC_PI_2).abs() < 1e-9);
    }

    #[test]
    fn shake_detector_counts_with_cooldown() {
        let mut detector = ShakeDetector::new();
        assert!(!detector.push(0.0, (0.0, 0.0, -1.0)));
        assert!(detector.push(1.0, (2.0, 0.0, 0.0)));
        assert_eq!(detector.shake_count(), 1);
        // Inside the 0.5 s cooldown: not a new shake.
        assert!(!detector.push(1.2, (2.0, 0.0, 0.0)));
        assert_eq!(detector.shake_count(), 1);
        assert!(detector.push(1.6, (0.0, 2.0, 0.0)));
        assert_eq!(detector.shake_count(), 2);
    }

    #[test]
    fn attitude_smoother_averages_and_tracks_yaw() {
        let mut smoother = AttitudeSmoother::new(3);
        smoother.push(CMAttitude { roll: 0.0, pitch: 0.0, yaw: 0.0 });
        smoother.push(CMAttitude { roll: 0.3, pitch: 0.0, yaw: 0.3 });
        smoother.push(CMAttitude { roll: 0.6, pitch: 0.0, yaw: 0.6 });
        let smoothed = smoother.smoothed().unwrap();
        assert!((smoothed.roll - 0.3).abs() < 1e-9);
        assert!((smoothed.yaw - 0.3).abs() < 1e-9);
        assert!((smoother.total_yaw_change() - 0.6).abs() < 1e-9);
        // The window holds 3: pushing a fourth drops the first.
        smoother.push(CMAttitude { roll: 0.9, pitch: 0.0, yaw: 0.9 });
        assert_eq!(smoother.count(), 3);
        assert!((smoother.smoothed().unwrap().roll - 0.6).abs() < 1e-9);
        assert!((smoother.total_yaw_change() - 0.9).abs() < 1e-9);
    }

    #[test]
    fn motion_recorder_peaks_and_ranges() {
        let mut recorder = MotionRecorder::new();
        for i in 0..5 {
            recorder.push(CMDeviceMotion {
                attitude: CMAttitude { roll: 0.0, pitch: 0.0, yaw: 0.0 },
                rotation_rate: (0.1 * i as f64, 0.0, 0.0),
                gravity: (0.0, 0.0, -1.0),
                user_acceleration: (0.1 * i as f64, 0.0, 0.0),
                magnetic_field: (0.0, 0.0, 0.0),
                timestamp: i as f64,
            });
        }
        assert_eq!(recorder.count(), 5);
        assert!((recorder.peak_user_acceleration() - 0.4).abs() < 1e-9);
        assert!((recorder.max_rotation_rate() - 0.4).abs() < 1e-9);
        assert_eq!(recorder.average_gravity(), Some((0.0, 0.0, -1.0)));
        assert_eq!(recorder.samples_in_range(1.0, 3.0).len(), 3);
        assert!(MotionRecorder::new().average_gravity().is_none());
    }
}
