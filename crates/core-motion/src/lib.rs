//! CoreMotion: motion sensors and the altimeter.
//!
//! Milestone 19. `CMMotionManager` tracks accelerometer,
//! gyroscope, magnetometer, and device-motion data. There is no
//! motion hardware on this VM, so all data is caller-driven: the
//! caller pushes simulated samples and moves the clock with
//! `advance()`, and the manager reports the latest sample per
//! sensor. Availability is caller-set for the same reason; a
//! sensor the caller has not marked available cannot start, and
//! reading a sensor that has no sample yet is a typed error, not
//! a zero reading. `CMAltimeter` reports relative altitude and
//! pressure the same way.

pub mod pedometer;
pub mod round2;
pub mod round3;
pub mod sensors;

pub use round2::{
    ActivityLog, AttitudeSmoother, MotionRecorder, ShakeDetector, StepHistory,
    tilt_from_acceleration,
};

pub use round3::{
    ActivityClassifier3, AttitudeTracker3, FusedReading3, MotionSession3, SensorFusion3,
    SessionSegment3,
};

pub use sensors::{
    CMAcceleration, CMCalibratedMagneticField, CMMagneticField,
    CMMagneticFieldCalibrationAccuracy, CMRotationRate, SensorHistory,
};

use std::fmt;

/// One three-axis sample: x, y, z.
pub type Vector3 = (f64, f64, f64);

/// Accelerometer sample: acceleration in g, plus the time the
/// caller attached to it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CMAccelerometerData {
    pub acceleration: Vector3,
    pub timestamp: f64,
}

/// Gyroscope sample: rotation rate in rad/s.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CMGyroData {
    pub rotation_rate: Vector3,
    pub timestamp: f64,
}

/// Magnetometer sample: magnetic field in microteslas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CMMagnetometerData {
    pub magnetic_field: Vector3,
    pub timestamp: f64,
}

/// Device attitude: roll, pitch, yaw in radians.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CMAttitude {
    pub roll: f64,
    pub pitch: f64,
    pub yaw: f64,
}

/// Device-motion sample: attitude, rotation, gravity, and
/// user acceleration, all in device coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CMDeviceMotion {
    pub attitude: CMAttitude,
    pub rotation_rate: Vector3,
    pub gravity: Vector3,
    pub user_acceleration: Vector3,
    pub magnetic_field: Vector3,
    pub timestamp: f64,
}

/// Altimeter sample: altitude change in meters since the first
/// reading, and pressure in kPa.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CMAltitudeData {
    pub relative_altitude: f64,
    pub pressure: f64,
    pub timestamp: f64,
}

#[derive(Debug)]
pub enum MotionError {
    NotAvailable(String),
    NotStarted(String),
    NoData(String),
    AlreadyStarted(String),
}

impl fmt::Display for MotionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAvailable(s) => write!(f, "{s} is not available"),
            Self::NotStarted(s) => write!(f, "{s} updates are not started"),
            Self::NoData(s) => write!(f, "{s} has no sample yet"),
            Self::AlreadyStarted(s) => write!(f, "{s} updates are already started"),
        }
    }
}

impl std::error::Error for MotionError {}

/// The motion manager: which sensors are simulated as available,
/// which updates are running, and the latest sample per sensor.
#[derive(Debug, Default)]
pub struct CMMotionManager {
    clock: f64,
    accelerometer_available: bool,
    gyro_available: bool,
    magnetometer_available: bool,
    device_motion_available: bool,
    accelerometer_active: bool,
    gyro_active: bool,
    magnetometer_active: bool,
    device_motion_active: bool,
    accelerometer_interval: f64,
    gyro_interval: f64,
    magnetometer_interval: f64,
    device_motion_interval: f64,
    accelerometer_data: Option<CMAccelerometerData>,
    gyro_data: Option<CMGyroData>,
    magnetometer_data: Option<CMMagnetometerData>,
    device_motion: Option<CMDeviceMotion>,
}

impl CMMotionManager {
    pub fn new() -> Self {
        Self {
            accelerometer_interval: 0.1,
            gyro_interval: 0.1,
            magnetometer_interval: 0.1,
            device_motion_interval: 0.1,
            ..Default::default()
        }
    }

    /// The caller marks a sensor available: there is no hardware
    /// to ask, so availability is simulated, never detected.
    pub fn set_simulated_available(&mut self, sensor: &str, available: bool) {
        match sensor {
            "accelerometer" => self.accelerometer_available = available,
            "gyro" => self.gyro_available = available,
            "magnetometer" => self.magnetometer_available = available,
            "deviceMotion" => self.device_motion_available = available,
            _ => {}
        }
    }

    pub fn is_accelerometer_available(&self) -> bool {
        self.accelerometer_available
    }

    pub fn is_gyro_available(&self) -> bool {
        self.gyro_available
    }

    pub fn is_magnetometer_available(&self) -> bool {
        self.magnetometer_available
    }

    pub fn is_device_motion_available(&self) -> bool {
        self.device_motion_available
    }

    pub fn is_accelerometer_active(&self) -> bool {
        self.accelerometer_active
    }

    pub fn is_gyro_active(&self) -> bool {
        self.gyro_active
    }

    pub fn is_magnetometer_active(&self) -> bool {
        self.magnetometer_active
    }

    pub fn is_device_motion_active(&self) -> bool {
        self.device_motion_active
    }

    /// Move the caller-driven clock forward.
    pub fn advance(&mut self, dt: f64) {
        self.clock += dt;
    }

    pub fn now(&self) -> f64 {
        self.clock
    }

    pub fn accelerometer_update_interval(&self) -> f64 {
        self.accelerometer_interval
    }

    pub fn set_accelerometer_update_interval(&mut self, interval: f64) {
        self.accelerometer_interval = interval;
    }

    pub fn gyro_update_interval(&self) -> f64 {
        self.gyro_interval
    }

    pub fn set_gyro_update_interval(&mut self, interval: f64) {
        self.gyro_interval = interval;
    }

    pub fn magnetometer_update_interval(&self) -> f64 {
        self.magnetometer_interval
    }

    pub fn set_magnetometer_update_interval(&mut self, interval: f64) {
        self.magnetometer_interval = interval;
    }

    pub fn device_motion_update_interval(&self) -> f64 {
        self.device_motion_interval
    }

    pub fn set_device_motion_update_interval(&mut self, interval: f64) {
        self.device_motion_interval = interval;
    }

    pub fn start_accelerometer_updates(&mut self) -> Result<(), MotionError> {
        if !self.accelerometer_available {
            return Err(MotionError::NotAvailable("accelerometer".to_string()));
        }
        if self.accelerometer_active {
            return Err(MotionError::AlreadyStarted("accelerometer".to_string()));
        }
        self.accelerometer_active = true;
        Ok(())
    }

    pub fn stop_accelerometer_updates(&mut self) {
        self.accelerometer_active = false;
    }

    pub fn start_gyro_updates(&mut self) -> Result<(), MotionError> {
        if !self.gyro_available {
            return Err(MotionError::NotAvailable("gyro".to_string()));
        }
        if self.gyro_active {
            return Err(MotionError::AlreadyStarted("gyro".to_string()));
        }
        self.gyro_active = true;
        Ok(())
    }

    pub fn stop_gyro_updates(&mut self) {
        self.gyro_active = false;
    }

    pub fn start_magnetometer_updates(&mut self) -> Result<(), MotionError> {
        if !self.magnetometer_available {
            return Err(MotionError::NotAvailable("magnetometer".to_string()));
        }
        if self.magnetometer_active {
            return Err(MotionError::AlreadyStarted("magnetometer".to_string()));
        }
        self.magnetometer_active = true;
        Ok(())
    }

    pub fn stop_magnetometer_updates(&mut self) {
        self.magnetometer_active = false;
    }

    pub fn start_device_motion_updates(&mut self) -> Result<(), MotionError> {
        if !self.device_motion_available {
            return Err(MotionError::NotAvailable("device motion".to_string()));
        }
        if self.device_motion_active {
            return Err(MotionError::AlreadyStarted("device motion".to_string()));
        }
        self.device_motion_active = true;
        Ok(())
    }

    pub fn stop_device_motion_updates(&mut self) {
        self.device_motion_active = false;
    }

    /// Push a simulated accelerometer sample. Only stored while
    /// updates are running; otherwise it is dropped.
    pub fn push_accelerometer(&mut self, acceleration: Vector3) {
        if self.accelerometer_active {
            self.accelerometer_data = Some(CMAccelerometerData {
                acceleration,
                timestamp: self.clock,
            });
        }
    }

    pub fn push_gyro(&mut self, rotation_rate: Vector3) {
        if self.gyro_active {
            self.gyro_data = Some(CMGyroData {
                rotation_rate,
                timestamp: self.clock,
            });
        }
    }

    pub fn push_magnetometer(&mut self, magnetic_field: Vector3) {
        if self.magnetometer_active {
            self.magnetometer_data = Some(CMMagnetometerData {
                magnetic_field,
                timestamp: self.clock,
            });
        }
    }

    pub fn push_device_motion(&mut self, motion: CMDeviceMotion) {
        if self.device_motion_active {
            let mut motion = motion;
            motion.timestamp = self.clock;
            self.device_motion = Some(motion);
        }
    }

    pub fn accelerometer_data(&self) -> Result<CMAccelerometerData, MotionError> {
        if !self.accelerometer_active {
            return Err(MotionError::NotStarted("accelerometer".to_string()));
        }
        self.accelerometer_data
            .ok_or_else(|| MotionError::NoData("accelerometer".to_string()))
    }

    pub fn gyro_data(&self) -> Result<CMGyroData, MotionError> {
        if !self.gyro_active {
            return Err(MotionError::NotStarted("gyro".to_string()));
        }
        self.gyro_data
            .ok_or_else(|| MotionError::NoData("gyro".to_string()))
    }

    pub fn magnetometer_data(&self) -> Result<CMMagnetometerData, MotionError> {
        if !self.magnetometer_active {
            return Err(MotionError::NotStarted("magnetometer".to_string()));
        }
        self.magnetometer_data
            .ok_or_else(|| MotionError::NoData("magnetometer".to_string()))
    }

    pub fn device_motion(&self) -> Result<CMDeviceMotion, MotionError> {
        if !self.device_motion_active {
            return Err(MotionError::NotStarted("device motion".to_string()));
        }
        self.device_motion
            .ok_or_else(|| MotionError::NoData("device motion".to_string()))
    }
}

/// The altimeter: relative altitude and pressure from
/// caller-pushed samples.
#[derive(Debug, Default)]
pub struct CMAltimeter {
    clock: f64,
    available: bool,
    active: bool,
    baseline_pressure: Option<f64>,
    latest: Option<CMAltitudeData>,
}

impl CMAltimeter {
    pub fn new() -> Self {
        Self::default()
    }

    /// The caller marks the altimeter available: there is no
    /// barometer to ask, so availability is simulated.
    pub fn set_simulated_available(&mut self, available: bool) {
        self.available = available;
    }

    pub fn is_relative_altitude_available(&self) -> bool {
        self.available
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn advance(&mut self, dt: f64) {
        self.clock += dt;
    }

    pub fn start_relative_altitude_updates(&mut self) -> Result<(), MotionError> {
        if !self.available {
            return Err(MotionError::NotAvailable("altimeter".to_string()));
        }
        if self.active {
            return Err(MotionError::AlreadyStarted("altimeter".to_string()));
        }
        self.active = true;
        self.baseline_pressure = None;
        Ok(())
    }

    pub fn stop_relative_altitude_updates(&mut self) {
        self.active = false;
    }

    /// Push a simulated pressure reading in kPa. The first
    /// reading sets the baseline; later ones report altitude
    /// from the pressure difference at 8.43 m per hPa (1 kPa is
    /// 10 hPa, so 84.3 m per kPa).
    pub fn push_pressure(&mut self, pressure_kpa: f64) {
        if !self.active {
            return;
        }
        match self.baseline_pressure {
            None => {
                self.baseline_pressure = Some(pressure_kpa);
                self.latest = Some(CMAltitudeData {
                    relative_altitude: 0.0,
                    pressure: pressure_kpa,
                    timestamp: self.clock,
                });
            }
            Some(baseline) => {
                let relative_altitude = (baseline - pressure_kpa) * 84.3;
                self.latest = Some(CMAltitudeData {
                    relative_altitude,
                    pressure: pressure_kpa,
                    timestamp: self.clock,
                });
            }
        }
    }

    pub fn altitude_data(&self) -> Result<CMAltitudeData, MotionError> {
        if !self.active {
            return Err(MotionError::NotStarted("altimeter".to_string()));
        }
        self.latest
            .ok_or_else(|| MotionError::NoData("altimeter".to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motion_manager_requires_availability_and_start() {
        let mut manager = CMMotionManager::new();
        assert!(manager.start_accelerometer_updates().is_err());
        manager.set_simulated_available("accelerometer", true);
        assert!(manager.accelerometer_data().is_err());
        manager.start_accelerometer_updates().unwrap();
        assert!(manager.start_accelerometer_updates().is_err());
        assert!(manager.accelerometer_data().is_err());
        manager.push_accelerometer((0.0, 0.0, -1.0));
        let data = manager.accelerometer_data().unwrap();
        assert_eq!(data.acceleration, (0.0, 0.0, -1.0));
        assert_eq!(data.timestamp, 0.0);
        manager.advance(0.5);
        manager.push_accelerometer((0.1, 0.0, -1.0));
        assert_eq!(manager.accelerometer_data().unwrap().timestamp, 0.5);
        manager.stop_accelerometer_updates();
        assert!(manager.accelerometer_data().is_err());
        // Samples pushed while stopped are dropped.
        manager.push_accelerometer((1.0, 1.0, 1.0));
        manager.start_accelerometer_updates().unwrap();
        assert_eq!(
            manager.accelerometer_data().unwrap().acceleration,
            (0.1, 0.0, -1.0)
        );
    }

    #[test]
    fn motion_manager_tracks_gyro_magnetometer_and_device_motion() {
        let mut manager = CMMotionManager::new();
        manager.set_simulated_available("gyro", true);
        manager.set_simulated_available("magnetometer", true);
        manager.set_simulated_available("deviceMotion", true);
        manager.start_gyro_updates().unwrap();
        manager.start_magnetometer_updates().unwrap();
        manager.start_device_motion_updates().unwrap();
        manager.push_gyro((0.1, 0.2, 0.3));
        manager.push_magnetometer((20.0, 5.0, -40.0));
        manager.push_device_motion(CMDeviceMotion {
            attitude: CMAttitude {
                roll: 0.1,
                pitch: 0.2,
                yaw: 0.3,
            },
            rotation_rate: (0.1, 0.2, 0.3),
            gravity: (0.0, 0.0, -1.0),
            user_acceleration: (0.05, 0.0, 0.0),
            magnetic_field: (20.0, 5.0, -40.0),
            timestamp: 99.0,
        });
        assert_eq!(manager.gyro_data().unwrap().rotation_rate, (0.1, 0.2, 0.3));
        assert_eq!(
            manager.magnetometer_data().unwrap().magnetic_field,
            (20.0, 5.0, -40.0)
        );
        let motion = manager.device_motion().unwrap();
        assert_eq!(motion.attitude.pitch, 0.2);
        assert_eq!(motion.user_acceleration, (0.05, 0.0, 0.0));
        // push_device_motion stamps the manager clock, not the
        // value the caller put in the struct.
        assert_eq!(motion.timestamp, 0.0);
        manager.set_gyro_update_interval(0.05);
        assert_eq!(manager.gyro_update_interval(), 0.05);
    }

    #[test]
    fn altimeter_reports_altitude_from_pressure_drop() {
        let mut altimeter = CMAltimeter::new();
        assert!(altimeter.start_relative_altitude_updates().is_err());
        altimeter.set_simulated_available(true);
        altimeter.start_relative_altitude_updates().unwrap();
        assert!(altimeter.altitude_data().is_err());
        altimeter.push_pressure(101.3);
        assert_eq!(altimeter.altitude_data().unwrap().relative_altitude, 0.0);
        altimeter.advance(1.0);
        altimeter.push_pressure(101.2);
        let data = altimeter.altitude_data().unwrap();
        assert!((data.relative_altitude - 8.43).abs() < 1e-9);
        assert_eq!(data.timestamp, 1.0);
        altimeter.stop_relative_altitude_updates();
        assert!(altimeter.altitude_data().is_err());
    }
}
