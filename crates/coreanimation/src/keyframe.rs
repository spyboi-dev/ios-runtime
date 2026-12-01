//! CAKeyframeAnimation: interpolation through a list of values.
//!
//! A keyframe animation holds one value per keyframe and moves
//! between them over the duration. Key times default to evenly
//! spaced; each segment has its own timing function, defaulting
//! to linear. Discrete mode jumps between values with no
//! interpolation, the way `kCAAnimationDiscrete` does.

use super::{AnimationError, CALayer};

/// One segment timing function.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TimingFunction {
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
    /// Cubic Bezier (x1, y1, x2, y2), the CAMediaTimingFunction
    /// form. x is time, y is progress.
    Custom(f64, f64, f64, f64),
}

impl TimingFunction {
    /// Eased progress for normalized time `t` in [0, 1].
    pub fn ease(self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Linear => t,
            Self::EaseIn => t * t,
            Self::EaseOut => 1.0 - (1.0 - t) * (1.0 - t),
            Self::EaseInOut => {
                if t < 0.5 {
                    2.0 * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powi(2) / 2.0
                }
            }
            Self::Custom(x1, y1, x2, y2) => bezier_ease(x1, y1, x2, y2, t),
        }
    }
}

fn bezier_coord(p0: f64, p1: f64, p2: f64, p3: f64, t: f64) -> f64 {
    let u = 1.0 - t;
    u * u * u * p0 + 3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t * p3
}

fn bezier_ease(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    // Solve x(t) = x by bisection, then return y(t). The curve
    // starts at (0, 0) and ends at (1, 1).
    let mut lo = 0.0;
    let mut hi = 1.0;
    for _ in 0..24 {
        let mid = (lo + hi) / 2.0;
        if bezier_coord(0.0, x1, x2, 1.0, mid) < x {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    bezier_coord(0.0, y1, y2, 1.0, (lo + hi) / 2.0)
}

/// How values are combined between keyframes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyframeCalculationMode {
    Linear,
    Discrete,
}

/// A keyframe animation over f64 values.
#[derive(Debug, Clone)]
pub struct CAKeyframeAnimation {
    pub key_path: String,
    pub values: Vec<f64>,
    pub key_times: Vec<f64>,
    pub timing_functions: Vec<TimingFunction>,
    pub calculation_mode: KeyframeCalculationMode,
    pub duration: f64,
}

impl CAKeyframeAnimation {
    pub fn new(
        key_path: &str,
        values: Vec<f64>,
        duration: f64,
    ) -> Result<Self, AnimationError> {
        if !(duration > 0.0) {
            return Err(AnimationError::InvalidDuration(duration));
        }
        if values.len() < 2 {
            return Err(AnimationError::InvalidDuration(duration));
        }
        match key_path {
            "opacity" | "cornerRadius" | "position.x" | "position.y" => {}
            other => return Err(AnimationError::UnknownKeyPath(other.to_string())),
        }
        let n = values.len();
        let key_times: Vec<f64> = (0..n).map(|i| i as f64 / (n - 1) as f64).collect();
        let timing_functions = vec![TimingFunction::Linear; n - 1];
        Ok(Self {
            key_path: key_path.to_string(),
            values,
            key_times,
            timing_functions,
            calculation_mode: KeyframeCalculationMode::Linear,
            duration,
        })
    }

    /// Key times must run 0.0 to 1.0, increasing, one per value.
    pub fn with_key_times(mut self, key_times: Vec<f64>) -> Result<Self, AnimationError> {
        if key_times.len() != self.values.len()
            || key_times.first() != Some(&0.0)
            || key_times.last() != Some(&1.0)
            || key_times.windows(2).any(|w| w[1] <= w[0])
        {
            return Err(AnimationError::InvalidDuration(self.duration));
        }
        self.key_times = key_times;
        Ok(self)
    }

    /// One timing function per segment.
    pub fn with_timing_functions(
        mut self,
        timing_functions: Vec<TimingFunction>,
    ) -> Result<Self, AnimationError> {
        if timing_functions.len() != self.values.len() - 1 {
            return Err(AnimationError::InvalidDuration(self.duration));
        }
        self.timing_functions = timing_functions;
        Ok(self)
    }

    pub fn with_calculation_mode(mut self, mode: KeyframeCalculationMode) -> Self {
        self.calculation_mode = mode;
        self
    }

    /// Value at normalized progress `p` in [0, 1].
    pub fn value_at(&self, p: f64) -> f64 {
        let p = p.clamp(0.0, 1.0);
        if p >= 1.0 {
            return *self.values.last().unwrap();
        }
        let segment = self
            .key_times
            .windows(2)
            .position(|w| p >= w[0] && p < w[1])
            .unwrap_or(self.values.len() - 2);
        if self.calculation_mode == KeyframeCalculationMode::Discrete {
            return self.values[segment];
        }
        let (t0, t1) = (self.key_times[segment], self.key_times[segment + 1]);
        let local = (p - t0) / (t1 - t0);
        let eased = self.timing_functions[segment].ease(local);
        self.values[segment] + (self.values[segment + 1] - self.values[segment]) * eased
    }

    /// Apply the value at progress `p` to a layer. position.x and
    /// position.y move the frame origin.
    pub fn apply_to(&self, layer: &mut CALayer, p: f64) {
        let value = self.value_at(p);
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

    fn layer() -> CALayer {
        CALayer::new(super::super::LayerId(1), "root", CGRect::new(0.0, 0.0, 100.0, 50.0))
    }

    #[test]
    fn keyframes_interpolate_evenly() {
        let anim = CAKeyframeAnimation::new("opacity", vec![0.0, 0.5, 1.0], 1.0).unwrap();
        assert_eq!(anim.value_at(0.0), 0.0);
        assert_eq!(anim.value_at(0.25), 0.25);
        assert_eq!(anim.value_at(0.5), 0.5);
        assert_eq!(anim.value_at(0.75), 0.75);
        assert_eq!(anim.value_at(1.0), 1.0);
        assert!(CAKeyframeAnimation::new("opacity", vec![1.0], 1.0).is_err());
        assert!(CAKeyframeAnimation::new("bogus", vec![0.0, 1.0], 1.0).is_err());
    }

    #[test]
    fn key_times_and_timing_functions() {
        let anim = CAKeyframeAnimation::new("opacity", vec![0.0, 1.0, 0.0], 2.0)
            .unwrap()
            .with_key_times(vec![0.0, 0.25, 1.0])
            .unwrap()
            .with_timing_functions(vec![TimingFunction::EaseIn, TimingFunction::Linear])
            .unwrap();
        // First segment eases in: at p = 0.125 (half the segment)
        // the value is 0.25, not 0.5.
        assert!((anim.value_at(0.125) - 0.25).abs() < 1e-9);
        assert_eq!(anim.value_at(0.25), 1.0);
        assert_eq!(anim.value_at(0.625), 0.5);
        assert!(CAKeyframeAnimation::new("opacity", vec![0.0, 1.0], 1.0)
            .unwrap()
            .with_key_times(vec![0.0, 0.5])
            .is_err());
    }

    #[test]
    fn discrete_mode_jumps() {
        let anim = CAKeyframeAnimation::new("opacity", vec![0.0, 0.5, 1.0], 1.0)
            .unwrap()
            .with_calculation_mode(KeyframeCalculationMode::Discrete);
        assert_eq!(anim.value_at(0.1), 0.0);
        assert_eq!(anim.value_at(0.6), 0.5);
        assert_eq!(anim.value_at(1.0), 1.0);
    }

    #[test]
    fn custom_bezier_ease_matches_ease_in_out() {
        // cubic-bezier(0.42, 0, 0.58, 1) is the easeInOut curve.
        let f = TimingFunction::Custom(0.42, 0.0, 0.58, 1.0);
        assert!((f.ease(0.0) - 0.0).abs() < 1e-9);
        assert!((f.ease(1.0) - 1.0).abs() < 1e-9);
        assert!((f.ease(0.5) - 0.5).abs() < 1e-6);
        assert!(f.ease(0.25) < 0.25);
        assert!(f.ease(0.75) > 0.75);
    }

    #[test]
    fn apply_moves_position() {
        let mut l = layer();
        let anim =
            CAKeyframeAnimation::new("position.x", vec![0.0, 42.0], 1.0).unwrap();
        anim.apply_to(&mut l, 0.5);
        assert_eq!(l.frame.origin.x, 21.0);
    }
}
