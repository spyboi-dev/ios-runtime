//! Round 11: spring animation sampling, presentation value
//! interpolation across animation timing, replicator instance
//! accumulation, and shape layer dash spans.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round11Error {
    InvalidSpring(String),
    InvalidTiming(String),
    InvalidReplicator(String),
    InvalidDash(String),
}

impl fmt::Display for Round11Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round11Error::InvalidSpring(m) => write!(f, "invalid spring: {m}"),
            Round11Error::InvalidTiming(m) => write!(f, "invalid timing: {m}"),
            Round11Error::InvalidReplicator(m) => {
                write!(f, "invalid replicator: {m}")
            }
            Round11Error::InvalidDash(m) => write!(f, "invalid dash: {m}"),
        }
    }
}

impl std::error::Error for Round11Error {}

pub type Round11Result<T> = Result<T, Round11Error>;

fn err_spring(msg: &str) -> Round11Error {
    Round11Error::InvalidSpring(msg.to_string())
}

fn err_timing(msg: &str) -> Round11Error {
    Round11Error::InvalidTiming(msg.to_string())
}

fn err_repl(msg: &str) -> Round11Error {
    Round11Error::InvalidReplicator(msg.to_string())
}

fn err_dash(msg: &str) -> Round11Error {
    Round11Error::InvalidDash(msg.to_string())
}

// ---------------------------------------------------------------------
// Spring sampling (CASpringAnimation physics)
// ---------------------------------------------------------------------

/// A damped harmonic oscillator driving a value from `from` to
/// `to`, matching CASpringAnimation's mass, stiffness, damping,
/// and initial velocity. The solution is analytic in all three
/// damping regimes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring11 {
    pub mass: f64,
    pub stiffness: f64,
    pub damping: f64,
    pub initial_velocity: f64,
    pub from: f64,
    pub to: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DampingRegime11 {
    Under,
    Critical,
    Over,
}

impl Spring11 {
    pub fn validate11(&self) -> Round11Result<()> {
        if !(self.mass > 0.0) || !self.mass.is_finite() {
            return Err(err_spring("mass must be positive"));
        }
        if !(self.stiffness > 0.0) || !self.stiffness.is_finite() {
            return Err(err_spring("stiffness must be positive"));
        }
        if !(self.damping >= 0.0) || !self.damping.is_finite() {
            return Err(err_spring("damping must not be negative"));
        }
        if !self.initial_velocity.is_finite()
            || !self.from.is_finite()
            || !self.to.is_finite()
        {
            return Err(err_spring("values must be finite"));
        }
        Ok(())
    }

    /// Damping ratio zeta = c / (2 sqrt(k m)).
    pub fn damping_ratio11(&self) -> f64 {
        self.damping / (2.0 * (self.stiffness * self.mass).sqrt())
    }

    pub fn regime11(&self) -> DampingRegime11 {
        let zeta = self.damping_ratio11();
        if (zeta - 1.0).abs() < 1e-9 {
            DampingRegime11::Critical
        } else if zeta < 1.0 {
            DampingRegime11::Under
        } else {
            DampingRegime11::Over
        }
    }

    /// Position at time t (seconds from animation start). The
    /// oscillator solves m x'' + c x' + k (x - to) = 0 with
    /// x(0) = from and x'(0) = initial_velocity.
    pub fn sample11(&self, t: f64) -> Round11Result<f64> {
        self.validate11()?;
        if t < 0.0 || !t.is_finite() {
            return Err(err_spring("sample time must be finite and >= 0"));
        }
        Ok(self.position11(t))
    }

    fn position11(&self, t: f64) -> f64 {
        let omega = (self.stiffness / self.mass).sqrt();
        let zeta = self.damping_ratio11();
        let y0 = self.from - self.to;
        let v0 = self.initial_velocity;
        let y = match self.regime11() {
            DampingRegime11::Under => {
                let wd = omega * (1.0 - zeta * zeta).sqrt();
                let decay = (-zeta * omega * t).exp();
                let a = y0;
                let b = (v0 + zeta * omega * y0) / wd;
                decay * (a * (wd * t).cos() + b * (wd * t).sin())
            }
            DampingRegime11::Critical => {
                let decay = (-omega * t).exp();
                decay * (y0 + (v0 + omega * y0) * t)
            }
            DampingRegime11::Over => {
                let s = omega * (zeta * zeta - 1.0).sqrt();
                let r1 = -zeta * omega + s;
                let r2 = -zeta * omega - s;
                let a = (v0 - r2 * y0) / (r1 - r2);
                let b = y0 - a;
                a * (r1 * t).exp() + b * (r2 * t).exp()
            }
        };
        self.to + y
    }

    /// Velocity at time t, by central difference on the analytic
    /// position (step 1e-6 s).
    pub fn velocity11(&self, t: f64) -> Round11Result<f64> {
        self.validate11()?;
        if t < 0.0 || !t.is_finite() {
            return Err(err_spring("sample time must be finite and >= 0"));
        }
        let h = 1e-6;
        let lo = if t > h { t - h } else { 0.0 };
        Ok((self.position11(t + h) - self.position11(lo)) / (t + h - lo))
    }

    /// First time the spring is settled: |x - to| stays within
    /// `epsilon` of the target range and |velocity| stays below
    /// `epsilon` per second, checked by scanning forward in
    /// 1 ms steps up to `max_time`. Returns None when the spring
    /// never settles in the window (an undamped spring).
    pub fn settling_time11(
        &self,
        epsilon: f64,
        max_time: f64,
    ) -> Round11Result<Option<f64>> {
        self.validate11()?;
        if !(epsilon > 0.0) || !(max_time > 0.0) {
            return Err(err_spring("epsilon and max_time must be positive"));
        }
        let range = (self.to - self.from).abs().max(1e-12);
        let step = 0.001;
        let mut t = 0.0;
        // The last time the spring was outside the band; settled
        // once a full second passes inside it.
        let mut last_outside: Option<f64> = None;
        while t <= max_time {
            let x = self.position11(t);
            let v = self.velocity11(t)?;
            let outside = (x - self.to).abs() > epsilon * range
                || v.abs() > epsilon * range;
            if outside {
                last_outside = Some(t);
            } else if let Some(out) = last_outside {
                if t - out >= 1.0 {
                    return Ok(Some(out + step));
                }
            } else if t >= 1.0 {
                return Ok(Some(0.0));
            }
            t += step;
        }
        Ok(None)
    }

    /// Peak overshoot past the target, as a fraction of the
    /// from-to range, with the time it occurs. Zero for critical
    /// and over-damped springs starting at rest.
    pub fn overshoot11(&self) -> Round11Result<(f64, f64)> {
        self.validate11()?;
        let range = self.to - self.from;
        if range.abs() < 1e-12 {
            return Ok((0.0, 0.0));
        }
        let step = 0.0005;
        let mut best = 0.0f64;
        let mut best_t = 0.0f64;
        let mut t = 0.0;
        while t <= 30.0 {
            let x = self.position11(t);
            let past = (x - self.to) / range;
            if past > best {
                best = past;
                best_t = t;
            }
            t += step;
        }
        Ok((best, best_t))
    }
}

// ---------------------------------------------------------------------
// Presentation value interpolation
// ---------------------------------------------------------------------

/// Fill behavior outside an animation's active interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillMode11 {
    Removed,
    Forwards,
    Backwards,
    Both,
}

/// Timing parameters of one animation on a layer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnimationTiming11 {
    pub begin_time: f64,
    pub duration: f64,
    /// Number of repeats; f64::INFINITY repeats forever. A
    /// fractional count ends mid-cycle.
    pub repeat_count: f64,
    pub autoreverses: bool,
    pub fill_mode: FillMode11,
    /// Playback rate multiplier; must be positive.
    pub speed: f64,
    /// Phase offset into the animation, in seconds of local time.
    pub time_offset: f64,
}

impl AnimationTiming11 {
    pub fn validate11(&self) -> Round11Result<()> {
        if !(self.duration > 0.0) || !self.duration.is_finite() {
            return Err(err_timing("duration must be positive"));
        }
        if !(self.repeat_count > 0.0) {
            return Err(err_timing("repeat_count must be positive"));
        }
        if !(self.speed > 0.0) || !self.speed.is_finite() {
            return Err(err_timing("speed must be positive"));
        }
        if !self.begin_time.is_finite() || !self.time_offset.is_finite() {
            return Err(err_timing("times must be finite"));
        }
        Ok(())
    }

    /// Total active span in parent time, or infinity.
    pub fn active_duration11(&self) -> f64 {
        if self.repeat_count.is_infinite() {
            f64::INFINITY
        } else {
            self.duration * self.repeat_count / self.speed
        }
    }

    /// Local progress in [0, 1] at parent time `t`, or None when
    /// the animation does not apply at that time (before begin
    /// without backwards fill, or after the end without forwards
    /// fill). Autoreversing folds odd cycles backwards.
    pub fn progress11(&self, t: f64) -> Round11Result<Option<f64>> {
        self.validate11()?;
        if !t.is_finite() {
            return Err(err_timing("time must be finite"));
        }
        let local = (t - self.begin_time) * self.speed + self.time_offset;
        if local < 0.0 {
            return Ok(match self.fill_mode {
                FillMode11::Backwards | FillMode11::Both => Some(0.0),
                _ => None,
            });
        }
        let total = self.duration * self.repeat_count;
        if local >= total && total.is_finite() {
            return Ok(match self.fill_mode {
                FillMode11::Forwards | FillMode11::Both => {
                    Some(self.end_progress11())
                }
                _ => None,
            });
        }
        Ok(Some(self.cycle_progress11(local)))
    }

    fn end_progress11(&self) -> f64 {
        // Progress at the exact end of the final (possibly
        // fractional) cycle.
        let total = self.duration * self.repeat_count;
        let cycles = (total / self.duration).floor();
        let frac = (total - cycles * self.duration) / self.duration;
        let cycle = if frac == 0.0 && cycles > 0.0 {
            cycles - 1.0
        } else {
            cycles
        };
        let within = if frac == 0.0 && cycles > 0.0 { 1.0 } else { frac };
        if self.autoreverses && (cycle as i64) % 2 != 0 {
            1.0 - within
        } else {
            within
        }
    }

    fn cycle_progress11(&self, local: f64) -> f64 {
        let cycle = (local / self.duration).floor();
        let within = (local - cycle * self.duration) / self.duration;
        if self.autoreverses && (cycle as i64) % 2 != 0 {
            1.0 - within
        } else {
            within
        }
    }
}

/// A scalar animation from `from` to `to` with linear timing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScalarAnimation11 {
    pub from: f64,
    pub to: f64,
    pub timing: AnimationTiming11,
}

/// The presentation value of a scalar property at parent time
/// `t`: the animation's interpolated value when it applies,
/// otherwise the model value.
pub fn presentation_value11(
    model: f64,
    animation: &ScalarAnimation11,
    t: f64,
) -> Round11Result<f64> {
    match animation.timing.progress11(t)? {
        Some(p) => Ok(animation.from + (animation.to - animation.from) * p),
        None => Ok(model),
    }
}

/// Presentation values for a stack of animations on one
/// property: later animations win while they apply (the
/// replace composition rule), falling back to earlier ones and
/// finally the model value.
pub fn presentation_stack11(
    model: f64,
    animations: &[ScalarAnimation11],
    t: f64,
) -> Round11Result<f64> {
    let mut value = model;
    for animation in animations {
        if let Some(p) = animation.timing.progress11(t)? {
            value = animation.from + (animation.to - animation.from) * p;
        }
    }
    Ok(value)
}

// ---------------------------------------------------------------------
// Replicator instance accumulation
// ---------------------------------------------------------------------

/// A 2D affine transform (a, b, c, d, tx, ty) as in
/// CGAffineTransform.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Affine11 {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
}

impl Affine11 {
    pub fn identity11() -> Affine11 {
        Affine11 {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx: 0.0,
            ty: 0.0,
        }
    }

    pub fn translation11(x: f64, y: f64) -> Affine11 {
        Affine11 {
            tx: x,
            ty: y,
            ..Affine11::identity11()
        }
    }

    pub fn rotation11(angle: f64) -> Affine11 {
        Affine11 {
            a: angle.cos(),
            b: angle.sin(),
            c: -angle.sin(),
            d: angle.cos(),
            tx: 0.0,
            ty: 0.0,
        }
    }

    /// self ∘ other: apply other first, then self.
    pub fn concat11(&self, other: &Affine11) -> Affine11 {
        Affine11 {
            a: self.a * other.a + self.c * other.b,
            b: self.b * other.a + self.d * other.b,
            c: self.a * other.c + self.c * other.d,
            d: self.b * other.c + self.d * other.d,
            tx: self.a * other.tx + self.c * other.ty + self.tx,
            ty: self.b * other.tx + self.d * other.ty + self.ty,
        }
    }

    pub fn apply11(&self, x: f64, y: f64) -> (f64, f64) {
        (
            self.a * x + self.c * y + self.tx,
            self.b * x + self.d * y + self.ty,
        )
    }
}

/// CAReplicatorLayer parameters: instance count, per-instance
/// delay, the transform accumulated per instance, and per-instance
/// color offsets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Replicator11 {
    pub instance_count: usize,
    pub instance_delay: f64,
    pub instance_transform: Affine11,
    pub red_offset: f64,
    pub green_offset: f64,
    pub blue_offset: f64,
    pub alpha_offset: f64,
}

/// One replicated instance: its accumulated transform, begin
/// time, and color (RGBA, clamped to [0, 1]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReplicaInstance11 {
    pub index: usize,
    pub transform: Affine11,
    pub begin_time: f64,
    pub color: [f64; 4],
}

fn clamp01(v: f64) -> f64 {
    v.clamp(0.0, 1.0)
}

/// Expand a replicator into its instances. Instance i carries
/// the instance transform composed i times (instance 0 is the
/// identity), begins at base_begin + i * instance_delay, and
/// shifts the base color by i times the per-instance offsets.
pub fn replicate11(
    replicator: &Replicator11,
    base_begin: f64,
    base_color: [f64; 4],
) -> Round11Result<Vec<ReplicaInstance11>> {
    if replicator.instance_count == 0 {
        return Err(err_repl("instance_count must be at least 1"));
    }
    if replicator.instance_count > 4096 {
        return Err(err_repl("instance_count exceeds 4096"));
    }
    if !replicator.instance_delay.is_finite() || replicator.instance_delay < 0.0 {
        return Err(err_repl("instance_delay must be finite and >= 0"));
    }
    for offset in [
        replicator.red_offset,
        replicator.green_offset,
        replicator.blue_offset,
        replicator.alpha_offset,
    ] {
        if !offset.is_finite() {
            return Err(err_repl("color offsets must be finite"));
        }
    }
    let mut out: Vec<ReplicaInstance11> = Vec::new();
    let mut accumulated = Affine11::identity11();
    for i in 0..replicator.instance_count {
        let f = i as f64;
        out.push(ReplicaInstance11 {
            index: i,
            transform: accumulated,
            begin_time: base_begin + f * replicator.instance_delay,
            color: [
                clamp01(base_color[0] + f * replicator.red_offset),
                clamp01(base_color[1] + f * replicator.green_offset),
                clamp01(base_color[2] + f * replicator.blue_offset),
                clamp01(base_color[3] + f * replicator.alpha_offset),
            ],
        });
        accumulated = replicator.instance_transform.concat11(&accumulated);
    }
    Ok(out)
}

// ---------------------------------------------------------------------
// Shape layer dash spans
// ---------------------------------------------------------------------

/// One drawn dash span along a path, in path-length units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DashSpan11 {
    pub start: f64,
    pub end: f64,
}

/// Compute the drawn spans of a dashed stroke over a path of
/// total length `path_length`, given a CAShapeLayer dash
/// pattern and phase. The pattern alternates drawn/gap lengths;
/// an odd-length pattern repeats twice per cycle (the standard
/// rule so the alternation survives the wrap). The phase shifts
/// the pattern start backwards along the path and wraps modulo
/// the pattern total. Zero-length drawn entries produce no span;
/// a pattern whose total is zero is refused.
pub fn dash_spans11(
    pattern: &[f64],
    phase: f64,
    path_length: f64,
) -> Round11Result<Vec<DashSpan11>> {
    if pattern.is_empty() {
        return Err(err_dash("dash pattern is empty"));
    }
    if !(path_length > 0.0) || !path_length.is_finite() {
        return Err(err_dash("path_length must be positive"));
    }
    if !phase.is_finite() {
        return Err(err_dash("phase must be finite"));
    }
    for entry in pattern {
        if *entry < 0.0 || !entry.is_finite() {
            return Err(err_dash("dash pattern entries must be finite and >= 0"));
        }
    }
    // Effective pattern: odd counts double so drawn/gap parity
    // holds across cycles.
    let effective: Vec<f64> = if pattern.len() % 2 == 1 {
        pattern.iter().chain(pattern.iter()).copied().collect()
    } else {
        pattern.to_vec()
    };
    let total: f64 = effective.iter().sum();
    if total <= 0.0 {
        return Err(err_dash("dash pattern total is zero"));
    }
    // Position within the pattern at path distance 0.
    let mut pos = phase.rem_euclid(total);
    // Find the pattern entry and remaining length at pos.
    let mut idx = 0usize;
    while pos >= effective[idx] {
        pos -= effective[idx];
        idx = (idx + 1) % effective.len();
    }
    let mut remaining_in_entry = effective[idx] - pos;
    let mut drawn = idx % 2 == 0;
    let mut cursor = 0.0f64;
    let mut spans: Vec<DashSpan11> = Vec::new();
    while cursor < path_length {
        let span_len = remaining_in_entry.min(path_length - cursor);
        if drawn && span_len > 0.0 {
            spans.push(DashSpan11 {
                start: cursor,
                end: cursor + span_len,
            });
        }
        cursor += span_len;
        idx = (idx + 1) % effective.len();
        drawn = idx % 2 == 0;
        remaining_in_entry = effective[idx];
        // Guard against zero-length entries spinning forever:
        // they advance idx without moving the cursor, and the
        // loop still terminates because idx cycles and a nonzero
        // entry exists.
    }
    Ok(spans)
}

/// Total drawn length of a dash pattern over a path.
pub fn dash_drawn_length11(
    pattern: &[f64],
    phase: f64,
    path_length: f64,
) -> Round11Result<f64> {
    Ok(dash_spans11(pattern, phase, path_length)?
        .iter()
        .map(|s| s.end - s.start)
        .sum())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spring11() -> Spring11 {
        Spring11 {
            mass: 1.0,
            stiffness: 100.0,
            damping: 10.0,
            initial_velocity: 0.0,
            from: 0.0,
            to: 1.0,
        }
    }

    #[test]
    fn spring_endpoints_and_overshoot() {
        let spring = spring11();
        assert!((spring.sample11(0.0).unwrap() - 0.0).abs() < 1e-12);
        assert!((spring.sample11(5.0).unwrap() - 1.0).abs() < 1e-6);
        assert_eq!(spring.regime11(), DampingRegime11::Under);
        let (overshoot, peak_t) = spring.overshoot11().unwrap();
        assert!(overshoot > 0.1 && overshoot < 0.3);
        assert!(peak_t > 0.2 && peak_t < 0.5);
        assert!((spring.sample11(peak_t).unwrap() - (1.0 + overshoot)).abs() < 0.01);
    }

    #[test]
    fn spring_critical_and_over_do_not_overshoot() {
        let mut spring = spring11();
        spring.damping = 20.0; // zeta = 1
        assert_eq!(spring.regime11(), DampingRegime11::Critical);
        assert!(spring.overshoot11().unwrap().0 < 1e-9);
        spring.damping = 40.0;
        assert_eq!(spring.regime11(), DampingRegime11::Over);
        assert!(spring.overshoot11().unwrap().0 < 1e-9);
        assert!((spring.sample11(10.0).unwrap() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn spring_settling_time_and_undamped() {
        let spring = spring11();
        let settled = spring.settling_time11(0.001, 30.0).unwrap();
        assert!(settled.is_some());
        let t = settled.unwrap();
        assert!(t > 0.5 && t < 3.0);
        assert!((spring.sample11(t + 1.0).unwrap() - 1.0).abs() < 0.002);
        let mut undamped = spring11();
        undamped.damping = 0.0;
        assert_eq!(undamped.settling_time11(0.001, 5.0).unwrap(), None);
        let mut bad = spring11();
        bad.mass = 0.0;
        assert!(bad.sample11(0.0).is_err());
    }

    fn timing11() -> AnimationTiming11 {
        AnimationTiming11 {
            begin_time: 1.0,
            duration: 2.0,
            repeat_count: 1.0,
            autoreverses: false,
            fill_mode: FillMode11::Removed,
            speed: 1.0,
            time_offset: 0.0,
        }
    }

    #[test]
    fn presentation_applies_only_inside_interval() {
        let anim = ScalarAnimation11 {
            from: 0.0,
            to: 10.0,
            timing: timing11(),
        };
        assert_eq!(presentation_value11(99.0, &anim, 0.5).unwrap(), 99.0);
        assert_eq!(presentation_value11(99.0, &anim, 2.0).unwrap(), 5.0);
        assert_eq!(presentation_value11(99.0, &anim, 3.5).unwrap(), 99.0);
        let mut filled = anim;
        filled.timing.fill_mode = FillMode11::Both;
        assert_eq!(presentation_value11(99.0, &filled, 0.5).unwrap(), 0.0);
        assert_eq!(presentation_value11(99.0, &filled, 3.5).unwrap(), 10.0);
    }

    #[test]
    fn presentation_repeat_autoreverse_and_speed() {
        let mut timing = timing11();
        timing.repeat_count = 3.0;
        timing.autoreverses = true;
        timing.fill_mode = FillMode11::Forwards;
        let anim = ScalarAnimation11 {
            from: 0.0,
            to: 10.0,
            timing,
        };
        // t=2: local 1, cycle 0 -> 0.5. t=4: local 3, cycle 1
        // reversed -> 0.5. t=6: local 5, cycle 2 -> 0.5.
        assert_eq!(presentation_value11(0.0, &anim, 2.0).unwrap(), 5.0);
        assert_eq!(presentation_value11(0.0, &anim, 4.0).unwrap(), 5.0);
        assert_eq!(presentation_value11(0.0, &anim, 6.0).unwrap(), 5.0);
        // After 3 cycles the end progress is 1.0 (cycle 2 even).
        assert_eq!(presentation_value11(0.0, &anim, 100.0).unwrap(), 10.0);
        let mut fast = timing11();
        fast.speed = 2.0;
        let anim = ScalarAnimation11 {
            from: 0.0,
            to: 10.0,
            timing: fast,
        };
        assert_eq!(presentation_value11(0.0, &anim, 1.5).unwrap(), 5.0);
    }

    #[test]
    fn presentation_stack_later_wins() {
        let first = ScalarAnimation11 {
            from: 0.0,
            to: 10.0,
            timing: timing11(),
        };
        let mut second_timing = timing11();
        second_timing.begin_time = 2.0;
        let second = ScalarAnimation11 {
            from: 100.0,
            to: 200.0,
            timing: second_timing,
        };
        assert_eq!(
            presentation_stack11(7.0, &[first, second], 1.5).unwrap(),
            2.5
        );
        assert_eq!(
            presentation_stack11(7.0, &[first, second], 3.0).unwrap(),
            150.0
        );
        assert_eq!(
            presentation_stack11(7.0, &[first, second], 0.0).unwrap(),
            7.0
        );
    }

    #[test]
    fn replicator_accumulates_transform_delay_color() {
        let replicator = Replicator11 {
            instance_count: 4,
            instance_delay: 0.25,
            instance_transform: Affine11::translation11(10.0, 0.0),
            red_offset: -0.1,
            green_offset: 0.0,
            blue_offset: 0.2,
            alpha_offset: 0.0,
        };
        let instances = replicate11(&replicator, 1.0, [0.5, 0.5, 0.5, 1.0]).unwrap();
        assert_eq!(instances.len(), 4);
        assert_eq!(instances[0].transform.apply11(0.0, 0.0), (0.0, 0.0));
        assert_eq!(instances[3].transform.apply11(0.0, 0.0), (30.0, 0.0));
        assert_eq!(instances[2].begin_time, 1.5);
        assert!((instances[3].color[0] - 0.2).abs() < 1e-12);
        assert_eq!(instances[3].color[2], 1.0); // clamped
        let mut bad = replicator;
        bad.instance_count = 0;
        assert!(replicate11(&bad, 0.0, [0.0; 4]).is_err());
    }

    #[test]
    fn replicator_rotation_accumulates() {
        let quarter = std::f64::consts::FRAC_PI_2;
        let replicator = Replicator11 {
            instance_count: 5,
            instance_delay: 0.0,
            instance_transform: Affine11::rotation11(quarter),
            red_offset: 0.0,
            green_offset: 0.0,
            blue_offset: 0.0,
            alpha_offset: 0.0,
        };
        let instances = replicate11(&replicator, 0.0, [0.0; 4]).unwrap();
        let (x, y) = instances[1].transform.apply11(1.0, 0.0);
        assert!(x.abs() < 1e-12 && (y - 1.0).abs() < 1e-12);
        let (x, y) = instances[4].transform.apply11(1.0, 0.0);
        assert!((x - 1.0).abs() < 1e-12 && y.abs() < 1e-12);
    }

    #[test]
    fn dash_spans_basic_and_phase() {
        let spans = dash_spans11(&[4.0, 2.0], 0.0, 13.0).unwrap();
        assert_eq!(
            spans,
            vec![
                DashSpan11 { start: 0.0, end: 4.0 },
                DashSpan11 { start: 6.0, end: 10.0 },
                DashSpan11 { start: 12.0, end: 13.0 },
            ]
        );
        // Phase 5 starts inside the gap (4..6), so the first
        // span begins after 1 unit of gap.
        let spans = dash_spans11(&[4.0, 2.0], 5.0, 10.0).unwrap();
        assert_eq!(spans[0], DashSpan11 { start: 1.0, end: 5.0 });
        assert_eq!(dash_drawn_length11(&[4.0, 2.0], 0.0, 12.0).unwrap(), 8.0);
    }

    #[test]
    fn dash_odd_pattern_doubles_and_refusals() {
        // [3, 1, 2] doubles to [3,1,2,3,1,2]: drawn 3, gap 1,
        // drawn 2, gap 3, drawn 1, gap 2.
        let spans = dash_spans11(&[3.0, 1.0, 2.0], 0.0, 12.0).unwrap();
        assert_eq!(
            spans,
            vec![
                DashSpan11 { start: 0.0, end: 3.0 },
                DashSpan11 { start: 4.0, end: 6.0 },
                DashSpan11 { start: 9.0, end: 10.0 },
            ]
        );
        assert!(dash_spans11(&[], 0.0, 10.0).is_err());
        assert!(dash_spans11(&[0.0, 0.0], 0.0, 10.0).is_err());
        assert!(dash_spans11(&[1.0], 0.0, 0.0).is_err());
        // Negative phase wraps: -1 is 5 into the 6-unit
        // pattern, inside the gap, so the first span starts
        // after 1 unit of gap.
        let spans = dash_spans11(&[4.0, 2.0], -1.0, 6.0).unwrap();
        assert_eq!(spans[0], DashSpan11 { start: 1.0, end: 5.0 });
    }
}
