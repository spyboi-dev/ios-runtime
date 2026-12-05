//! Media round 14: playback rate ramping.
//!
//! Changing playback rate abruptly (1.0 to 2.0, or into
//! reverse) sounds broken; players ramp the rate over a
//! short interval instead. A ramp moves the rate from its
//! current value to a target along an easing curve, and
//! the playback position advances by the integral of the
//! rate over time. `RateRamp14` schedules ramps on a
//! caller-driven clock and answers both questions
//! analytically: the rate at a time, and the position at
//! a time, integrating the linear and smoothstep curves
//! in closed form. Pausing freezes the position and the
//! ramp clock together; seeking moves the position
//! without disturbing the ramp; a ramp to zero ends in a
//! pause. `time_to_reach14` solves for the moment the
//! position crosses a target (the end of the item, a
//! chapter boundary) under the active ramp, so the
//! caller can schedule item advance exactly.

/// Easing curve a ramp follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RampCurve14 {
    Linear,
    /// Cubic smoothstep: slow at both ends.
    Smooth,
}

/// One scheduled ramp.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Ramp14 {
    /// Wall time the ramp starts.
    start: f64,
    /// Ramp duration in seconds (0 = instant).
    duration: f64,
    from: f64,
    to: f64,
    curve: RampCurve14,
}

impl Ramp14 {
    fn rate_at(&self, t: f64) -> f64 {
        if self.duration <= 0.0 || t >= self.start + self.duration {
            return self.to;
        }
        if t <= self.start {
            return self.from;
        }
        let u = (t - self.start) / self.duration;
        let eased = match self.curve {
            RampCurve14::Linear => u,
            RampCurve14::Smooth => u * u * (3.0 - 2.0 * u),
        };
        self.from + (self.to - self.from) * eased
    }

    /// Integral of the rate from `self.start` to `t`
    /// (clamped to the ramp window).
    fn integral_from_start(&self, t: f64) -> f64 {
        if self.duration <= 0.0 {
            // An instant ramp spans no time; travel after
            // it is the caller's `to * (t - end)` term.
            return 0.0;
        }
        let u = ((t - self.start) / self.duration).clamp(0.0, 1.0);
        let eased_integral = match self.curve {
            // ∫u du = u²/2
            RampCurve14::Linear => u * u / 2.0,
            // ∫(3u²-2u³) du = u³ - u⁴/2
            RampCurve14::Smooth => u * u * u - u * u * u * u / 2.0,
        };
        self.duration * (self.from * u + (self.to - self.from) * eased_integral)
    }
}

/// Rate-ramping playback position tracker. All ramp
/// math runs in effective time: wall time minus the
/// accumulated paused span, so pausing freezes the ramp
/// clock and resuming continues it exactly.
#[derive(Debug, Clone)]
pub struct RateRamp14 {
    /// Position (seconds into the item) at `anchor_time`.
    anchor_position: f64,
    /// Anchor in effective time.
    anchor_time: f64,
    /// Settled rate (the ramp target, or the rate before
    /// any ramp).
    base_rate: f64,
    ramp: Option<Ramp14>,
    paused: bool,
    pause_started: f64,
    /// Accumulated paused seconds (wall minus effective).
    offset: f64,
    item_duration: Option<f64>,
}

impl RateRamp14 {
    pub fn new14(position: f64, rate: f64, now: f64) -> Self {
        RateRamp14 {
            anchor_position: position,
            anchor_time: now,
            base_rate: rate,
            ramp: None,
            paused: false,
            pause_started: now,
            offset: 0.0,
            item_duration: None,
        }
    }

    pub fn set_item_duration14(&mut self, duration: Option<f64>) {
        self.item_duration = duration;
    }

    /// Effective time for a wall time: frozen while paused.
    fn eff14(&self, t: f64) -> f64 {
        if self.paused {
            self.pause_started - self.offset
        } else {
            t - self.offset
        }
    }

    /// Antiderivative of the rate function in effective
    /// time: `F(t) - F(a)` is the position change from
    /// effective time `a` to `t`.
    fn rate_integral14(&self, t: f64) -> f64 {
        match &self.ramp {
            None => self.base_rate * t,
            Some(ramp) => {
                if t <= ramp.start {
                    ramp.from * t
                } else {
                    let ramp_end = ramp.start + ramp.duration;
                    ramp.from * ramp.start
                        + ramp.integral_from_start(t)
                        + ramp.to * (t - ramp_end).max(0.0)
                }
            }
        }
    }

    /// The rate in effect at wall time `t`.
    pub fn rate_at14(&self, t: f64) -> f64 {
        if self.paused {
            return 0.0;
        }
        match &self.ramp {
            Some(ramp) => ramp.rate_at(self.eff14(t)),
            None => self.base_rate,
        }
    }

    /// Playback position at wall time `t`, integrating
    /// the ramp analytically from the anchor.
    pub fn position_at14(&self, t: f64) -> f64 {
        let position = self.anchor_position
            + (self.rate_integral14(self.eff14(t)) - self.rate_integral14(self.anchor_time));
        match self.item_duration {
            Some(duration) => position.clamp(0.0, duration),
            None => position.max(0.0),
        }
    }

    /// Start a ramp to `target` over `duration` seconds
    /// beginning at `now`. The ramp starts from the rate
    /// in effect at `now`, so chained ramps are smooth.
    pub fn ramp_to14(&mut self, target: f64, duration: f64, curve: RampCurve14, now: f64) {
        let eff = self.eff14(now);
        let position = self.position_at14(now);
        let from = match &self.ramp {
            Some(ramp) => ramp.rate_at(eff),
            None => self.base_rate,
        };
        self.anchor_position = position;
        self.anchor_time = eff;
        self.base_rate = target;
        self.ramp = Some(Ramp14 {
            start: eff,
            duration: duration.max(0.0),
            from,
            to: target,
            curve,
        });
    }

    /// Set the rate instantly.
    pub fn set_rate14(&mut self, rate: f64, now: f64) {
        self.ramp_to14(rate, 0.0, RampCurve14::Linear, now);
    }

    /// Pause: position and ramp clock freeze.
    pub fn pause14(&mut self, now: f64) {
        if self.paused {
            return;
        }
        self.anchor_position = self.position_at14(now);
        self.anchor_time = self.eff14(now);
        self.paused = true;
        self.pause_started = now;
    }

    pub fn resume14(&mut self, now: f64) {
        if !self.paused {
            return;
        }
        self.offset += now - self.pause_started;
        self.paused = false;
    }

    pub fn is_paused14(&self) -> bool {
        self.paused
    }

    /// Seek to a position without disturbing the ramp.
    pub fn seek14(&mut self, position: f64, now: f64) {
        self.anchor_position = match self.item_duration {
            Some(duration) => position.clamp(0.0, duration),
            None => position.max(0.0),
        };
        self.anchor_time = self.eff14(now);
    }

    /// Whether a ramp is still in progress at `t`.
    pub fn ramping14(&self, t: f64) -> bool {
        match &self.ramp {
            Some(ramp) => !self.paused && self.eff14(t) < ramp.start + ramp.duration,
            None => false,
        }
    }

    /// Wall time at which the position reaches `target`
    /// (searching forward from `now`), or `None` when the
    /// current rate never gets there. Solved by bisection
    /// over the analytic position curve, which is
    /// monotonic while the rate keeps one sign.
    pub fn time_to_reach14(&self, target: f64, now: f64) -> Option<f64> {
        if self.paused {
            return None;
        }
        let here = self.position_at14(now);
        if (here - target).abs() < 1e-9 {
            return Some(now);
        }
        let rate = self.rate_at14(now);
        let settled = self.base_rate;
        // Direction: moving toward the target now, or the
        // settled rate will carry us there.
        let toward = (target > here && (rate > 0.0 || settled > 0.0))
            || (target < here && (rate < 0.0 || settled < 0.0));
        if !toward {
            return None;
        }
        let mut lo = now;
        let mut hi = now + 1.0;
        // Grow the bracket until the target is crossed.
        for _ in 0..60 {
            let p = self.position_at14(hi);
            if (target > here && p >= target) || (target < here && p <= target) {
                break;
            }
            hi = now + (hi - now) * 2.0;
            if hi - now > 1e7 {
                return None;
            }
        }
        for _ in 0..80 {
            let mid = (lo + hi) / 2.0;
            let p = self.position_at14(mid);
            if (target > here && p < target) || (target < here && p > target) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Some((lo + hi) / 2.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close14(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn constant_rate_advances_linearly() {
        let player = RateRamp14::new14(10.0, 1.0, 0.0);
        assert!(close14(player.position_at14(5.0), 15.0));
        assert!(close14(player.rate_at14(5.0), 1.0));
    }

    #[test]
    fn linear_ramp_integrates_exactly() {
        let mut player = RateRamp14::new14(0.0, 1.0, 0.0);
        player.ramp_to14(2.0, 4.0, RampCurve14::Linear, 0.0);
        // Rate goes 1 -> 2 over 4s; integral = 4 * avg(1.5) = 6.
        assert!(close14(player.rate_at14(2.0), 1.5));
        assert!(close14(player.position_at14(4.0), 6.0));
        // After the ramp: 6 + 2*1 = 8.
        assert!(close14(player.position_at14(5.0), 8.0));
        assert!(!player.ramping14(5.0));
    }

    #[test]
    fn smooth_ramp_integrates_exactly() {
        let mut player = RateRamp14::new14(0.0, 0.0, 0.0);
        player.ramp_to14(1.0, 2.0, RampCurve14::Smooth, 0.0);
        // Smoothstep integral over the full ramp is half
        // the rectangle: 2 * 0.5 = 1.
        assert!(close14(player.position_at14(2.0), 1.0));
        // Midpoint rate is 0.5 for smoothstep too.
        assert!(close14(player.rate_at14(1.0), 0.5));
    }

    #[test]
    fn chained_ramp_starts_from_current_rate() {
        let mut player = RateRamp14::new14(0.0, 1.0, 0.0);
        player.ramp_to14(3.0, 4.0, RampCurve14::Linear, 0.0);
        // At t=2 the rate is 2; ramp back down to 1.
        player.ramp_to14(1.0, 2.0, RampCurve14::Linear, 2.0);
        assert!(close14(player.rate_at14(2.0), 2.0));
        assert!(close14(player.rate_at14(3.0), 1.5));
        // Position: first ramp 0..2 integral = 2*avg(1.5)=3;
        // second ramp 2..4 integral = 2*avg(1.5)=3; total 6.
        assert!(close14(player.position_at14(4.0), 6.0));
    }

    #[test]
    fn ramp_to_zero_ends_paused_in_place() {
        let mut player = RateRamp14::new14(0.0, 1.0, 0.0);
        player.ramp_to14(0.0, 2.0, RampCurve14::Linear, 0.0);
        assert!(close14(player.position_at14(2.0), 1.0));
        assert!(close14(player.position_at14(10.0), 1.0));
        assert!(close14(player.rate_at14(10.0), 0.0));
    }

    #[test]
    fn pause_freezes_position_and_ramp() {
        let mut player = RateRamp14::new14(0.0, 1.0, 0.0);
        player.ramp_to14(2.0, 4.0, RampCurve14::Linear, 0.0);
        player.pause14(2.0);
        assert!(player.is_paused14());
        // Integral of the 1 -> 2 ramp over [0, 2] is 2.5.
        assert!(close14(player.position_at14(100.0), 2.5));
        player.resume14(102.0);
        // Ramp resumes where it froze: rate 1.5 at 102.
        assert!(close14(player.rate_at14(102.0), 1.5));
        assert!(close14(player.position_at14(104.0), 6.0));
    }

    #[test]
    fn seek_keeps_the_ramp() {
        let mut player = RateRamp14::new14(0.0, 1.0, 0.0);
        player.ramp_to14(2.0, 4.0, RampCurve14::Linear, 0.0);
        player.seek14(50.0, 2.0);
        assert!(close14(player.position_at14(2.0), 50.0));
        assert!(close14(player.rate_at14(2.0), 1.5));
        // Remaining ramp 1.5 -> 2 over 2s: integral 3.5.
        assert!(close14(player.position_at14(4.0), 53.5));
    }

    #[test]
    fn position_clamps_to_item_duration() {
        let mut player = RateRamp14::new14(0.0, 2.0, 0.0);
        player.set_item_duration14(Some(10.0));
        assert!(close14(player.position_at14(100.0), 10.0));
    }

    #[test]
    fn reverse_rate_moves_backwards() {
        let mut player = RateRamp14::new14(30.0, 1.0, 0.0);
        player.ramp_to14(-1.0, 2.0, RampCurve14::Linear, 0.0);
        // Integral over ramp: 2 * avg(0) = 0.
        assert!(close14(player.position_at14(2.0), 30.0));
        assert!(close14(player.position_at14(12.0), 20.0));
    }

    #[test]
    fn time_to_reach_solves_under_ramp() {
        let mut player = RateRamp14::new14(0.0, 1.0, 0.0);
        player.ramp_to14(2.0, 4.0, RampCurve14::Linear, 0.0);
        // Position 6 is reached exactly at ramp end (t=4).
        let t = player.time_to_reach14(6.0, 0.0).unwrap();
        assert!(close14(t, 4.0));
        // Position 8 at t=5 (6 + 2*1).
        let t8 = player.time_to_reach14(8.0, 0.0).unwrap();
        assert!(close14(t8, 5.0));
    }

    #[test]
    fn time_to_reach_refuses_unreachable_targets() {
        let player = RateRamp14::new14(10.0, 1.0, 0.0);
        assert_eq!(player.time_to_reach14(5.0, 0.0), None);
        let mut paused = RateRamp14::new14(0.0, 1.0, 0.0);
        paused.pause14(0.0);
        assert_eq!(paused.time_to_reach14(5.0, 0.0), None);
    }

    #[test]
    fn instant_rate_change_applies_at_once() {
        let mut player = RateRamp14::new14(0.0, 1.0, 0.0);
        player.set_rate14(2.0, 3.0);
        assert!(close14(player.position_at14(3.0), 3.0));
        assert!(close14(player.position_at14(4.0), 5.0));
        assert!(!player.ramping14(4.0));
    }
}
