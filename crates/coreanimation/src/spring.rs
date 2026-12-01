//! CASpringAnimation: a damped harmonic oscillator.
//!
//! The value follows real spring physics: mass, stiffness, and
//! damping give the natural frequency and damping ratio, and the
//! closed-form solution is evaluated at any time. Underdamped
//! springs overshoot and oscillate, critically damped springs
//! settle without overshoot, overdamped springs creep to the
//! target. `settle_time` scans for the first time the value and
//! the velocity are both within 0.001 of rest.

use super::{AnimationError, CALayer};

/// A spring animation over one f64 value.
#[derive(Debug, Clone)]
pub struct CASpringAnimation {
    pub key_path: String,
    pub from_value: f64,
    pub to_value: f64,
    pub mass: f64,
    pub stiffness: f64,
    pub damping: f64,
    pub initial_velocity: f64,
    pub duration: f64,
}

impl CASpringAnimation {
    pub fn new(
        key_path: &str,
        from_value: f64,
        to_value: f64,
        mass: f64,
        stiffness: f64,
        damping: f64,
        initial_velocity: f64,
    ) -> Result<Self, AnimationError> {
        match key_path {
            "opacity" | "cornerRadius" | "position.x" | "position.y" => {}
            other => return Err(AnimationError::UnknownKeyPath(other.to_string())),
        }
        if !(mass > 0.0) || !(stiffness > 0.0) || !(damping >= 0.0) {
            return Err(AnimationError::InvalidDuration(mass));
        }
        Ok(Self {
            key_path: key_path.to_string(),
            from_value,
            to_value,
            mass,
            stiffness,
            damping,
            initial_velocity,
            duration: 0.5,
        })
    }

    /// Nominal duration, for callers that need one. The physics
    /// does not stop at this time; the value keeps settling.
    pub fn with_duration(mut self, duration: f64) -> Result<Self, AnimationError> {
        if !(duration > 0.0) {
            return Err(AnimationError::InvalidDuration(duration));
        }
        self.duration = duration;
        Ok(self)
    }

    fn omega0(&self) -> f64 {
        (self.stiffness / self.mass).sqrt()
    }

    fn zeta(&self) -> f64 {
        self.damping / (2.0 * (self.stiffness * self.mass).sqrt())
    }

    /// Value at time `t` in seconds.
    pub fn value_at(&self, t: f64) -> f64 {
        let t = t.max(0.0);
        let w0 = self.omega0();
        let z = self.zeta();
        let a = self.from_value - self.to_value;
        let v0 = self.initial_velocity;
        if z < 1.0 {
            let wd = w0 * (1.0 - z * z).sqrt();
            let b = (v0 + z * w0 * a) / wd;
            let decay = (-z * w0 * t).exp();
            self.to_value + decay * (a * (wd * t).cos() + b * (wd * t).sin())
        } else if (z - 1.0).abs() < 1e-12 {
            self.to_value + (a + (v0 + w0 * a) * t) * (-w0 * t).exp()
        } else {
            let root = (z * z - 1.0).sqrt();
            let r1 = -w0 * (z - root);
            let r2 = -w0 * (z + root);
            let c2 = (v0 - r1 * a) / (r2 - r1);
            let c1 = a - c2;
            self.to_value + c1 * (r1 * t).exp() + c2 * (r2 * t).exp()
        }
    }

    /// Velocity at time `t`, by central difference (forward
    /// difference at the start, where there is no earlier time).
    pub fn velocity_at(&self, t: f64) -> f64 {
        let h = 1e-4;
        if t < h {
            (self.value_at(t + h) - self.value_at(t)) / h
        } else {
            (self.value_at(t + h) - self.value_at(t - h)) / (2.0 * h)
        }
    }

    /// True when the value is within 0.001 of the target and the
    /// velocity is within 0.001 of zero.
    pub fn settled(&self, t: f64) -> bool {
        (self.value_at(t) - self.to_value).abs() < 0.001
            && self.velocity_at(t).abs() < 0.001
    }

    /// First time the spring is settled and stays settled for the
    /// next 0.25 s, scanning to 10 s. None when it never settles
    /// in that window.
    pub fn settle_time(&self) -> Option<f64> {
        let mut t = 0.0;
        while t <= 10.0 {
            if self.settled(t) && self.settled(t + 0.25) {
                return Some(t);
            }
            t += 0.01;
        }
        None
    }

    /// Apply the value at time `t` to a layer.
    pub fn apply_to(&self, layer: &mut CALayer, t: f64) {
        let value = self.value_at(t);
        match self.key_path.as_str() {
            "opacity" => layer.set_opacity(value as f32),
            "cornerRadius" => layer.corner_radius = value as f32,
            "position.x" => layer.frame.origin.x = value as f32,
            "position.y" => layer.frame.origin.y = value as f32,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use coregraphics::CGRect;

    #[test]
    fn underdamped_overshoots_then_settles() {
        let spring =
            CASpringAnimation::new("position.x", 0.0, 21.0, 1.0, 100.0, 10.0, 0.0).unwrap();
        assert_eq!(spring.value_at(0.0), 0.0);
        // Overshoot: the value passes the target before settling.
        let mut max = 0.0f64;
        let mut t = 0.0;
        while t < 2.0 {
            max = max.max(spring.value_at(t));
            t += 0.01;
        }
        assert!(max > 21.0);
        let settle = spring.settle_time().expect("settles");
        // zeta = 0.5 decays as e^(-5t); reaching 0.001 takes
        // just over 2 s.
        assert!(settle < 3.0);
        assert!((spring.value_at(settle) - 21.0).abs() < 0.01);
    }

    #[test]
    fn critically_damped_never_overshoots() {
        // zeta = 1 when c = 2 * sqrt(k * m) = 20.
        let spring =
            CASpringAnimation::new("position.x", 0.0, 21.0, 1.0, 100.0, 20.0, 0.0).unwrap();
        let mut t = 0.0;
        while t < 5.0 {
            assert!(spring.value_at(t) <= 21.0 + 1e-9);
            t += 0.01;
        }
        assert!(spring.settle_time().is_some());
    }

    #[test]
    fn overdamped_creeps_to_target() {
        let spring =
            CASpringAnimation::new("position.x", 0.0, 21.0, 1.0, 100.0, 40.0, 0.0).unwrap();
        assert!(spring.value_at(1.0) < 21.0);
        assert!(spring.value_at(1.0) > 0.0);
        let settle = spring.settle_time().expect("settles");
        assert!((spring.value_at(settle) - 21.0).abs() < 0.01);
    }

    #[test]
    fn spring_with_initial_velocity() {
        let spring =
            CASpringAnimation::new("position.x", 0.0, 21.0, 1.0, 100.0, 10.0, 100.0).unwrap();
        assert!(spring.velocity_at(0.0) > 90.0);
        assert!(CASpringAnimation::new("position.x", 0.0, 21.0, 0.0, 100.0, 10.0, 0.0).is_err());
        assert!(CASpringAnimation::new("bogus", 0.0, 21.0, 1.0, 100.0, 10.0, 0.0).is_err());
    }

    #[test]
    fn apply_drives_layer() {
        let mut layer =
            CALayer::new(super::super::LayerId(1), "root", CGRect::new(0.0, 0.0, 100.0, 50.0));
        let spring =
            CASpringAnimation::new("opacity", 0.0, 1.0, 1.0, 100.0, 20.0, 0.0).unwrap();
        spring.apply_to(&mut layer, 5.0);
        assert!((layer.opacity - 1.0).abs() < 0.01);
    }
}
