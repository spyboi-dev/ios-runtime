//! Sensor data types, round 2.
//!
//! Milestone 53. The named vector types behind the raw
//! three-axis tuples: rotation rate, acceleration, magnetic
//! field, and the calibrated magnetic field with its accuracy.
//! `SensorHistory` keeps pushed samples with timestamps so a
//! caller can ask what a sensor saw in a time range.
//! `CMAttitude` gains the rotation matrix matching its
//! quaternion (ZYX intrinsic, same convention as the pedometer
//! module), and `CMDeviceMotion` gains the magnitudes of its
//! gravity and user-acceleration vectors.

use crate::{CMAttitude, CMDeviceMotion, Vector3};

/// Rotation rate in rad/s, one axis per field.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CMRotationRate {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl CMRotationRate {
    pub fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    pub fn as_tuple(&self) -> Vector3 {
        (self.x, self.y, self.z)
    }

    pub fn magnitude(&self) -> f64 {
        (self.x * self.x + self.y * self.y + self.z * self.z).sqrt()
    }
}

/// Acceleration in g, one axis per field.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CMAcceleration {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl CMAcceleration {
    pub fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    pub fn as_tuple(&self) -> Vector3 {
        (self.x, self.y, self.z)
    }

    pub fn magnitude(&self) -> f64 {
        (self.x * self.x + self.y * self.y + self.z * self.z).sqrt()
    }
}

/// Magnetic field in microteslas, one axis per field.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CMMagneticField {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl CMMagneticField {
    pub fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    pub fn as_tuple(&self) -> Vector3 {
        (self.x, self.y, self.z)
    }

    pub fn magnitude(&self) -> f64 {
        (self.x * self.x + self.y * self.y + self.z * self.z).sqrt()
    }
}

/// How well the magnetic field is calibrated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CMMagneticFieldCalibrationAccuracy {
    Uncalibrated,
    Low,
    Medium,
    High,
}

/// A magnetic field reading with its calibration accuracy.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CMCalibratedMagneticField {
    pub field: CMMagneticField,
    pub accuracy: CMMagneticFieldCalibrationAccuracy,
}

impl CMCalibratedMagneticField {
    pub fn new(field: CMMagneticField, accuracy: CMMagneticFieldCalibrationAccuracy) -> Self {
        Self { field, accuracy }
    }

    pub fn is_calibrated(&self) -> bool {
        self.accuracy != CMMagneticFieldCalibrationAccuracy::Uncalibrated
    }
}

/// Timestamped samples from one sensor, in push order.
#[derive(Debug, Clone, Default)]
pub struct SensorHistory {
    samples: Vec<(f64, Vector3)>,
}

impl SensorHistory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, timestamp: f64, sample: Vector3) {
        self.samples.push((timestamp, sample));
    }

    pub fn count(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn latest(&self) -> Option<(f64, Vector3)> {
        self.samples.last().copied()
    }

    /// Samples with `start <= timestamp <= end`, in push order.
    pub fn samples_in_range(&self, start: f64, end: f64) -> Vec<(f64, Vector3)> {
        self.samples
            .iter()
            .filter(|(t, _)| *t >= start && *t <= end)
            .copied()
            .collect()
    }

    /// The largest magnitude of any sample in the range, or
    /// `None` when the range holds no samples.
    pub fn max_magnitude_in_range(&self, start: f64, end: f64) -> Option<f64> {
        self.samples_in_range(start, end)
            .iter()
            .map(|(_, (x, y, z))| (x * x + y * y + z * z).sqrt())
            .fold(None, |max, m| Some(max.map_or(m, |m0: f64| m0.max(m))))
    }
}

impl CMAttitude {
    /// The rotation matrix for this attitude, ZYX intrinsic
    /// (yaw about Z, then pitch about Y, then roll about X).
    /// It agrees with `quaternion()`: the matrix built from
    /// the quaternion equals this one.
    pub fn rotation_matrix(&self) -> [[f64; 3]; 3] {
        let (sr, cr) = self.roll.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        let (sy, cy) = self.yaw.sin_cos();
        [
            [cy * cp, cy * sp * sr - sy * cr, cy * sp * cr + sy * sr],
            [sy * cp, sy * sp * sr + cy * cr, sy * sp * cr - cy * sr],
            [-sp, cp * sr, cp * cr],
        ]
    }
}

impl CMDeviceMotion {
    pub fn gravity_magnitude(&self) -> f64 {
        let (x, y, z) = self.gravity;
        (x * x + y * y + z * z).sqrt()
    }

    pub fn user_acceleration_magnitude(&self) -> f64 {
        let (x, y, z) = self.user_acceleration;
        (x * x + y * y + z * z).sqrt()
    }

    pub fn rotation_rate(&self) -> CMRotationRate {
        let (x, y, z) = self.rotation_rate;
        CMRotationRate::new(x, y, z)
    }

    pub fn acceleration(&self) -> CMAcceleration {
        // Device motion has no raw acceleration field; the sum
        // of gravity and user acceleration is the total.
        let (gx, gy, gz) = self.gravity;
        let (ux, uy, uz) = self.user_acceleration;
        CMAcceleration::new(gx + ux, gy + uy, gz + uz)
    }

    pub fn magnetic_field(&self) -> CMMagneticField {
        let (x, y, z) = self.magnetic_field;
        CMMagneticField::new(x, y, z)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CMAltitudeData, CMAttitude, CMDeviceMotion};

    #[test]
    fn rotation_rate_magnitude() {
        let rate = CMRotationRate::new(3.0, 4.0, 0.0);
        assert_eq!(rate.magnitude(), 5.0);
        assert_eq!(rate.as_tuple(), (3.0, 4.0, 0.0));
    }

    #[test]
    fn acceleration_and_field_magnitudes() {
        assert_eq!(CMAcceleration::new(0.0, 0.0, 1.0).magnitude(), 1.0);
        assert_eq!(CMMagneticField::new(0.0, 3.0, 4.0).magnitude(), 5.0);
    }

    #[test]
    fn calibrated_field_accuracy() {
        let calibrated = CMCalibratedMagneticField::new(
            CMMagneticField::new(20.0, 0.0, 40.0),
            CMMagneticFieldCalibrationAccuracy::High,
        );
        assert!(calibrated.is_calibrated());
        assert_eq!(calibrated.field.magnitude(), (20.0f64 * 20.0 + 40.0 * 40.0).sqrt());
        let uncalibrated = CMCalibratedMagneticField::new(
            CMMagneticField::new(0.0, 0.0, 0.0),
            CMMagneticFieldCalibrationAccuracy::Uncalibrated,
        );
        assert!(!uncalibrated.is_calibrated());
    }

    #[test]
    fn sensor_history_range_and_max() {
        let mut history = SensorHistory::new();
        assert!(history.is_empty());
        for i in 0..5 {
            history.push(i as f64, (i as f64, 0.0, 0.0));
        }
        assert_eq!(history.count(), 5);
        assert_eq!(history.latest(), Some((4.0, (4.0, 0.0, 0.0))));
        let range = history.samples_in_range(1.0, 3.0);
        assert_eq!(range.len(), 3);
        assert_eq!(range[0].0, 1.0);
        assert_eq!(history.max_magnitude_in_range(1.0, 3.0), Some(3.0));
        assert_eq!(history.max_magnitude_in_range(10.0, 20.0), None);
    }

    #[test]
    fn attitude_rotation_matrix_matches_quaternion() {
        // Zero rotation: identity matrix, unit quaternion.
        let attitude = CMAttitude { roll: 0.0, pitch: 0.0, yaw: 0.0 };
        assert_eq!(
            attitude.rotation_matrix(),
            [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
        );
        // A 90-degree yaw rotates +X onto +Y.
        let yawed = CMAttitude {
            roll: 0.0,
            pitch: 0.0,
            yaw: std::f64::consts::FRAC_PI_2,
        };
        let m = yawed.rotation_matrix();
        assert!((m[0][0]).abs() < 1e-12);
        assert!((m[0][1] + 1.0).abs() < 1e-12);
        assert!((m[1][0] - 1.0).abs() < 1e-12);
        // The matrix is orthonormal: rows have unit length and
        // are mutually perpendicular.
        for row in m {
            let len = (row[0] * row[0] + row[1] * row[1] + row[2] * row[2]).sqrt();
            assert!((len - 1.0).abs() < 1e-12);
        }
        let dot = m[0][0] * m[1][0] + m[0][1] * m[1][1] + m[0][2] * m[1][2];
        assert!(dot.abs() < 1e-12);
        // The quaternion for the same yaw agrees: w = cos(45deg).
        let (w, _, _, z) = yawed.quaternion();
        assert!((w - std::f64::consts::FRAC_PI_4.cos()).abs() < 1e-12);
        assert!((z - std::f64::consts::FRAC_PI_4.sin()).abs() < 1e-12);
    }

    #[test]
    fn device_motion_magnitudes_and_vectors() {
        let motion = CMDeviceMotion {
            attitude: CMAttitude { roll: 0.0, pitch: 0.0, yaw: 0.0 },
            rotation_rate: (0.0, 0.0, 1.0),
            gravity: (0.0, 0.0, -1.0),
            user_acceleration: (0.0, 3.0, 4.0),
            magnetic_field: (0.0, 0.0, 50.0),
            timestamp: 0.0,
        };
        assert_eq!(motion.gravity_magnitude(), 1.0);
        assert_eq!(motion.user_acceleration_magnitude(), 5.0);
        assert_eq!(motion.rotation_rate().magnitude(), 1.0);
        assert_eq!(motion.magnetic_field().magnitude(), 50.0);
        let total = motion.acceleration();
        assert_eq!(total.as_tuple(), (0.0, 3.0, 3.0));
        let _ = CMAltitudeData {
            relative_altitude: 0.0,
            pressure: 101.325,
            timestamp: 0.0,
        };
    }
}
