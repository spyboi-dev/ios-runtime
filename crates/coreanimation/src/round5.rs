//! Round 5 additions (Milestone 81): keyframe animation with
//! paced and cubic calculation modes (paced segments last in
//! proportion to their value distance; cubic segments run a
//! Catmull-Rom spline through the values), additive animation
//! sampling (additive contributions sum onto a base value, with
//! cumulative repeats adding each cycle's delta), layer action
//! resolution through the delegate chain (layer actions, then
//! delegate, then style, then the default, with an explicit
//! suppress entry stopping the search), replicator instance
//! accumulation (the instance transform compounded per copy over
//! the real 4x4 matrix, with per-instance delays and color
//! offsets), and presentation-layer sampling (the in-flight
//! interpolated value of a layer property at a time, distinct
//! from the model value).

use crate::keyframe::TimingFunction;
use crate::{CAReplicatorLayer, CALayer};
use coregraphics::CGRect;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Round5Error {
    InvalidKeyframe(String),
    InvalidAction(String),
    InvalidReplicator(String),
}

pub type Round5Result<T> = Result<T, Round5Error>;

// ---------- keyframe modes ----------

/// How a keyframe animation moves between values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalcMode5 {
    /// Each segment interpolates linearly in time (after its
    /// timing function).
    Linear,
    /// Segment durations are proportional to the value distance
    /// they cover, so the value moves at a constant rate.
    Paced,
    /// Catmull-Rom spline through the values (the cubic mode).
    Cubic,
    /// Values jump at segment starts.
    Discrete,
}

/// A keyframe animation over f64 values with per-segment timing
/// functions and a calculation mode.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyframeAnim5 {
    pub values: Vec<f64>,
    pub key_times: Vec<f64>,
    pub timing_functions: Vec<TimingFunction>,
    pub mode: CalcMode5,
}

impl KeyframeAnim5 {
    pub fn new(values: Vec<f64>) -> Round5Result<Self> {
        if values.len() < 2 {
            return Err(Round5Error::InvalidKeyframe(
                "a keyframe animation needs at least two values".to_string(),
            ));
        }
        let n = values.len();
        let key_times = (0..n).map(|i| i as f64 / (n - 1) as f64).collect();
        Ok(Self {
            values,
            key_times,
            timing_functions: vec![TimingFunction::Linear; n - 1],
            mode: CalcMode5::Linear,
        })
    }

    pub fn with_key_times(mut self, key_times: Vec<f64>) -> Round5Result<Self> {
        if key_times.len() != self.values.len() {
            return Err(Round5Error::InvalidKeyframe(
                "key times must match the value count".to_string(),
            ));
        }
        if key_times.first() != Some(&0.0) || key_times.last() != Some(&1.0) {
            return Err(Round5Error::InvalidKeyframe(
                "key times must run from 0 to 1".to_string(),
            ));
        }
        if key_times.windows(2).any(|w| w[1] < w[0]) {
            return Err(Round5Error::InvalidKeyframe(
                "key times must not decrease".to_string(),
            ));
        }
        self.key_times = key_times;
        Ok(self)
    }

    pub fn with_timing_functions(
        mut self,
        timing_functions: Vec<TimingFunction>,
    ) -> Round5Result<Self> {
        if timing_functions.len() != self.values.len() - 1 {
            return Err(Round5Error::InvalidKeyframe(
                "one timing function per segment".to_string(),
            ));
        }
        self.timing_functions = timing_functions;
        Ok(self)
    }

    pub fn with_mode(mut self, mode: CalcMode5) -> Self {
        self.mode = mode;
        self
    }

    /// The effective key times: paced mode recomputes them from
    /// the value distances; other modes use the stored ones.
    pub fn effective_key_times(&self) -> Vec<f64> {
        if self.mode != CalcMode5::Paced {
            return self.key_times.clone();
        }
        let mut total = 0.0;
        let mut distances = Vec::with_capacity(self.values.len() - 1);
        for w in self.values.windows(2) {
            let d = (w[1] - w[0]).abs();
            distances.push(d);
            total += d;
        }
        if total == 0.0 {
            return self.key_times.clone();
        }
        let mut times = vec![0.0];
        let mut acc = 0.0;
        for d in distances {
            acc += d;
            times.push(acc / total);
        }
        times
    }

    /// The value at normalized progress `p` in 0..=1.
    pub fn value_at5(&self, p: f64) -> f64 {
        let p = p.clamp(0.0, 1.0);
        let times = self.effective_key_times();
        // Find the segment.
        let mut seg = times.len() - 2;
        for i in 0..times.len() - 1 {
            if p <= times[i + 1] {
                seg = i;
                break;
            }
        }
        let span = times[seg + 1] - times[seg];
        let local = if span <= 0.0 {
            1.0
        } else {
            (p - times[seg]) / span
        };
        match self.mode {
            CalcMode5::Discrete => {
                if p >= 1.0 {
                    *self.values.last().unwrap()
                } else {
                    self.values[seg]
                }
            }
            CalcMode5::Cubic => {
                let eased = self.timing_functions[seg].ease(local);
                self.cubic_value(seg, eased)
            }
            CalcMode5::Linear | CalcMode5::Paced => {
                let eased = self.timing_functions[seg].ease(local);
                let a = self.values[seg];
                let b = self.values[seg + 1];
                a + eased * (b - a)
            }
        }
    }

    fn cubic_value(&self, seg: usize, t: f64) -> f64 {
        let n = self.values.len();
        let p1 = self.values[seg];
        let p2 = self.values[seg + 1];
        // Catmull-Rom tangents from the neighboring values,
        // clamped at the ends.
        let p0 = if seg == 0 { p1 } else { self.values[seg - 1] };
        let p3 = if seg + 2 >= n { p2 } else { self.values[seg + 2] };
        let m1 = (p2 - p0) / 2.0;
        let m2 = (p3 - p1) / 2.0;
        let t2 = t * t;
        let t3 = t2 * t;
        (2.0 * t3 - 3.0 * t2 + 1.0) * p1
            + (t3 - 2.0 * t2 + t) * m1
            + (-2.0 * t3 + 3.0 * t2) * p2
            + (t3 - t2) * m2
    }
}

// ---------- additive animations ----------

/// One additive contribution: an animation whose value is added
/// to the base instead of replacing it.
#[derive(Debug, Clone, PartialEq)]
pub struct AdditiveAnim5 {
    pub animation: KeyframeAnim5,
    /// When true, each repeat cycle adds the animation's total
    /// delta again (CAAnimation.isCumulative).
    pub cumulative: bool,
    pub repeat_count: f64,
}

impl AdditiveAnim5 {
    /// The contribution at absolute time `t` for an animation
    /// of `duration` seconds starting at 0.
    pub fn contribution_at5(&self, t: f64, duration: f64) -> f64 {
        if duration <= 0.0 || t < 0.0 {
            return 0.0;
        }
        let cycles = t / duration;
        if cycles >= self.repeat_count {
            // Past the end: the final value holds (fill forwards
            // for additive contributions in this model). A
            // cumulative animation holds every completed cycle's
            // delta plus the value at the fractional stopping
            // point; an integral repeat count stops exactly on
            // the end value of its last cycle.
            let end = *self.animation.values.last().unwrap();
            if self.cumulative {
                let start = self.animation.values[0];
                let full = self.repeat_count.floor();
                let frac = self.repeat_count - full;
                if frac == 0.0 {
                    return full * (end - start);
                }
                return full * (end - start) + self.animation.value_at5(frac);
            }
            return end;
        }
        let cycle = cycles.floor();
        let local = cycles - cycle;
        let value = self.animation.value_at5(local);
        if self.cumulative {
            let start = self.animation.values[0];
            let end = *self.animation.values.last().unwrap();
            cycle * (end - start) + value
        } else {
            value
        }
    }
}

/// Sample a property with additive animations over a base
/// (model) value: base + every contribution.
pub fn sample_additive5(base: f64, animations: &[AdditiveAnim5], t: f64, duration: f64) -> f64 {
    base + animations
        .iter()
        .map(|a| a.contribution_at5(t, duration))
        .sum::<f64>()
}

// ---------- action resolution ----------

/// Where a resolved action came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionSource5 {
    Layer,
    Delegate,
    Style,
    Default,
}

/// The result of resolving an action for a key.
#[derive(Debug, Clone, PartialEq)]
pub enum Action5 {
    /// Run the named animation.
    Animate(String, ActionSource5),
    /// An explicit suppress entry (the NSNull action) stops the
    /// search: no animation runs.
    Suppressed(ActionSource5),
    /// Nothing registered anywhere; the default action applies.
    Default(String),
}

/// The four places an action can be registered, in search
/// order: the layer's own actions, the delegate's actions, the
/// style dictionary, and the built-in defaults. A value of
/// `None` in a map is the suppress entry.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ActionChain5 {
    pub layer_actions: HashMap<String, Option<String>>,
    pub delegate_actions: HashMap<String, Option<String>>,
    pub style_actions: HashMap<String, Option<String>>,
    pub defaults: HashMap<String, String>,
}

impl ActionChain5 {
    /// Build the chain for a real layer: its `actions` map is
    /// the first stop.
    pub fn for_layer(layer: &CALayer) -> Self {
        let mut chain = Self::default();
        for (key, action) in &layer.actions {
            chain.layer_actions.insert(key.clone(), Some(action.clone()));
        }
        chain
            .defaults
            .insert("onOrderIn".to_string(), "fadeIn".to_string());
        chain
            .defaults
            .insert("onOrderOut".to_string(), "fadeOut".to_string());
        chain
            .defaults
            .insert("sublayers".to_string(), "layout".to_string());
        chain
    }

    /// Resolve `key` through the chain. A suppress entry at any
    /// level stops the search there.
    pub fn resolve5(&self, key: &str) -> Action5 {
        let levels = [
            (&self.layer_actions, ActionSource5::Layer),
            (&self.delegate_actions, ActionSource5::Delegate),
            (&self.style_actions, ActionSource5::Style),
        ];
        for (map, source) in levels {
            if let Some(entry) = map.get(key) {
                return match entry {
                    Some(name) => Action5::Animate(name.clone(), source),
                    None => Action5::Suppressed(source),
                };
            }
        }
        match self.defaults.get(key) {
            Some(name) => Action5::Default(name.clone()),
            None => Action5::Suppressed(ActionSource5::Default),
        }
    }
}

// ---------- replicator accumulation ----------

/// Multiply two 4x4 matrices in the crate's column-major
/// layout (translation at indices 12, 13, 14).
pub fn multiply_transform5(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for col in 0..4 {
        for row in 0..4 {
            let mut sum = 0.0;
            for k in 0..4 {
                sum += a[k * 4 + row] * b[col * 4 + k];
            }
            out[col * 4 + row] = sum;
        }
    }
    out
}

/// The accumulated transform of each replicator instance:
/// instance `i` gets the instance transform raised to the `i`
/// power (instance 0 is the original, identity).
pub fn instance_transforms5(replicator: &CAReplicatorLayer) -> Vec<[f32; 16]> {
    let mut out = Vec::with_capacity(replicator.instance_count);
    let mut current = crate::identity_transform();
    for _ in 0..replicator.instance_count {
        out.push(current);
        current = multiply_transform5(&replicator.instance_transform, &current);
    }
    out
}

/// The frame of each instance with the full accumulated
/// transform applied to the source frame's origin and size
/// scaled by the transform's x/y basis lengths.
pub fn instance_frames5(replicator: &CAReplicatorLayer) -> Vec<CGRect> {
    let f = replicator.layer.frame;
    instance_transforms5(replicator)
        .iter()
        .map(|m| {
            let sx = (m[0] * m[0] + m[1] * m[1]).sqrt();
            let sy = (m[4] * m[4] + m[5] * m[5]).sqrt();
            CGRect::new(
                f.x() + m[12],
                f.y() + m[13],
                f.width() * sx,
                f.height() * sy,
            )
        })
        .collect()
}

/// The start delay of each instance: `i * instance_delay`.
pub fn instance_delays5(replicator: &CAReplicatorLayer) -> Vec<f64> {
    (0..replicator.instance_count)
        .map(|i| i as f64 * replicator.instance_delay)
        .collect()
}

/// The color offset of each instance: the instance color's
/// components accumulated per copy (instance i adds the offset
/// i times), clamped to 0..=1. `None` when no instance color
/// is set.
pub fn instance_color_offsets5(
    replicator: &CAReplicatorLayer,
) -> Option<Vec<[f32; 4]>> {
    let color = replicator.instance_color?;
    let base = [color.r, color.g, color.b, color.a];
    Some(
        (0..replicator.instance_count)
            .map(|i| {
                let mut out = [0.0f32; 4];
                for c in 0..4 {
                    out[c] = (base[c] * i as f32).clamp(0.0, 1.0);
                }
                out
            })
            .collect(),
    )
}

// ---------- presentation sampling ----------

/// An in-flight animation on one property, for presentation
/// sampling.
#[derive(Debug, Clone, PartialEq)]
pub struct InFlight5 {
    pub key_path: String,
    pub from_value: f64,
    pub to_value: f64,
    pub begin_time: f64,
    pub duration: f64,
    pub timing: TimingFunction,
}

impl InFlight5 {
    /// The presentation value at time `t`: the model value
    /// before the begin time and after the end, the eased
    /// interpolation between.
    pub fn value_at5(&self, model_value: f64, t: f64) -> f64 {
        if t < self.begin_time {
            return model_value;
        }
        if self.duration <= 0.0 || t >= self.begin_time + self.duration {
            return self.to_value;
        }
        let p = (t - self.begin_time) / self.duration;
        let eased = self.timing.ease(p);
        self.from_value + eased * (self.to_value - self.from_value)
    }
}

/// Sample a layer's presentation opacity at time `t` given its
/// in-flight animations: the last animation on "opacity" wins;
/// without one the model opacity shows.
pub fn presentation_opacity5(layer: &CALayer, animations: &[InFlight5], t: f64) -> f64 {
    let mut value = layer.opacity as f64;
    for anim in animations {
        if anim.key_path == "opacity" {
            value = anim.value_at5(value, t);
        }
    }
    value
}

/// Sample a layer's presentation frame origin x at time `t`
/// from in-flight "position.x" animations.
pub fn presentation_position_x5(layer: &CALayer, animations: &[InFlight5], t: f64) -> f64 {
    let mut value = layer.frame.x() as f64;
    for anim in animations {
        if anim.key_path == "position.x" {
            value = anim.value_at5(value, t);
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LayerId;
    use coregraphics::CGColor;

    #[test]
    fn paced_mode_moves_at_constant_rate() {
        // Values 0 -> 10 -> 11: the first segment covers 10 of
        // the 11 total distance, so it takes 10/11 of the time.
        let anim = KeyframeAnim5::new(vec![0.0, 10.0, 11.0])
            .unwrap()
            .with_mode(CalcMode5::Paced);
        let times = anim.effective_key_times();
        assert!((times[1] - 10.0 / 11.0).abs() < 1e-9);
        // At p = 5/11 the value is 5 (half the distance at a
        // constant rate), where linear mode would give 10 * (10/11).
        assert!((anim.value_at5(5.0 / 11.0) - 5.0).abs() < 1e-9);
        let linear = KeyframeAnim5::new(vec![0.0, 10.0, 11.0]).unwrap();
        assert!((linear.value_at5(5.0 / 11.0) - 100.0 / 11.0).abs() < 1e-9);
        // Ends exact in both modes.
        assert_eq!(anim.value_at5(0.0), 0.0);
        assert_eq!(anim.value_at5(1.0), 11.0);
    }

    #[test]
    fn cubic_mode_passes_through_values_smoothly() {
        let anim = KeyframeAnim5::new(vec![0.0, 10.0, 0.0, 10.0])
            .unwrap()
            .with_mode(CalcMode5::Cubic);
        // Keyframe values are exact at key times.
        assert_eq!(anim.value_at5(0.0), 0.0);
        assert!((anim.value_at5(1.0 / 3.0) - 10.0).abs() < 1e-9);
        assert!((anim.value_at5(2.0 / 3.0) - 0.0).abs() < 1e-9);
        assert_eq!(anim.value_at5(1.0), 10.0);
        // Midpoint of segment 1 (10 -> 0 with neighbors 0 and
        // 10): Catmull-Rom gives 5.0 by symmetry.
        assert!((anim.value_at5(0.5) - 5.0).abs() < 1e-9);
        // Cubic overshoots where linear cannot: segment 0
        // (0 -> 10, next neighbor 0) stays under 10 at t=0.5:
        // Hermite with m1 = (10-0)/2 = 5, m2 = (0-0)/2 = 0:
        // value = 0.5*0 + 0.125*5 + 0.5*10 - 0.125*0 = 5.625.
        assert!((anim.value_at5(1.0 / 6.0) - 5.625).abs() < 1e-9);
    }

    #[test]
    fn per_segment_timing_functions_apply() {
        let anim = KeyframeAnim5::new(vec![0.0, 10.0, 20.0])
            .unwrap()
            .with_timing_functions(vec![TimingFunction::EaseIn, TimingFunction::Linear])
            .unwrap();
        // Segment 0 midpoint with EaseIn: 10 * 0.25 = 2.5.
        assert!((anim.value_at5(0.25) - 2.5).abs() < 1e-9);
        // Segment 1 midpoint linear: 15.
        assert!((anim.value_at5(0.75) - 15.0).abs() < 1e-9);
        // Discrete jumps.
        let discrete = KeyframeAnim5::new(vec![1.0, 2.0, 3.0])
            .unwrap()
            .with_mode(CalcMode5::Discrete);
        assert_eq!(discrete.value_at5(0.4), 1.0);
        assert_eq!(discrete.value_at5(0.6), 2.0);
        assert_eq!(discrete.value_at5(1.0), 3.0);
        // Bad key times error.
        assert!(KeyframeAnim5::new(vec![0.0, 1.0])
            .unwrap()
            .with_key_times(vec![0.0, 0.5])
            .is_err());
    }

    #[test]
    fn additive_and_cumulative_sampling() {
        let anim = KeyframeAnim5::new(vec![0.0, 10.0]).unwrap();
        let plain = AdditiveAnim5 {
            animation: anim.clone(),
            cumulative: false,
            repeat_count: 3.0,
        };
        let cumulative = AdditiveAnim5 {
            animation: anim,
            cumulative: true,
            repeat_count: 3.0,
        };
        // t = 2.5 of duration 1: cycle 2, local 0.5.
        assert!((plain.contribution_at5(2.5, 1.0) - 5.0).abs() < 1e-9);
        // Cumulative adds 2 full deltas (20) plus 5.
        assert!((cumulative.contribution_at5(2.5, 1.0) - 25.0).abs() < 1e-9);
        // Past the end (3 cycles): plain holds 10, cumulative
        // holds 3 * 10 = 30.
        assert!((plain.contribution_at5(9.0, 1.0) - 10.0).abs() < 1e-9);
        assert!((cumulative.contribution_at5(9.0, 1.0) - 30.0).abs() < 1e-9);
        // Base + both contributions.
        let total = sample_additive5(100.0, &[plain, cumulative], 2.5, 1.0);
        assert!((total - 130.0).abs() < 1e-9);
    }

    #[test]
    fn action_chain_resolves_in_order() {
        let mut layer = CALayer::new(LayerId(1), "root", CGRect::new(0.0, 0.0, 10.0, 10.0));
        layer.set_action("onOrderIn", "slideIn");
        let mut chain = ActionChain5::for_layer(&layer);
        // Layer wins over the default.
        assert_eq!(
            chain.resolve5("onOrderIn"),
            Action5::Animate("slideIn".to_string(), ActionSource5::Layer)
        );
        // Default applies when nothing is registered.
        assert_eq!(
            chain.resolve5("onOrderOut"),
            Action5::Default("fadeOut".to_string())
        );
        // Delegate suppress stops the search before style.
        chain.delegate_actions.insert("onOrderOut".to_string(), None);
        chain
            .style_actions
            .insert("onOrderOut".to_string(), Some("zoomOut".to_string()));
        assert_eq!(
            chain.resolve5("onOrderOut"),
            Action5::Suppressed(ActionSource5::Delegate)
        );
        // Style is reached when layer and delegate are silent.
        chain
            .style_actions
            .insert("backgroundColor".to_string(), Some("tint".to_string()));
        assert_eq!(
            chain.resolve5("backgroundColor"),
            Action5::Animate("tint".to_string(), ActionSource5::Style)
        );
        // Unknown key with no default: suppressed at Default.
        assert_eq!(
            chain.resolve5("nonsense"),
            Action5::Suppressed(ActionSource5::Default)
        );
    }

    #[test]
    fn replicator_instances_accumulate() {
        let layer = CALayer::new(LayerId(2), "dot", CGRect::new(0.0, 0.0, 10.0, 10.0));
        let mut rep = CAReplicatorLayer::new(layer);
        rep.set_instance_count(4).unwrap();
        rep.instance_delay = 0.25;
        // Translate by (5, 0) and scale x by 2 per instance.
        let mut m = crate::identity_transform();
        m[0] = 2.0;
        m[12] = 5.0;
        rep.instance_transform = m;
        rep.instance_color = Some(CGColor::new(0.1, 0.0, 0.0, 0.0));

        let transforms = instance_transforms5(&rep);
        assert_eq!(transforms.len(), 4);
        // Instance 2: scale 4, translation 5 + 2*5 = 15.
        assert!((transforms[2][0] - 4.0).abs() < 1e-6);
        assert!((transforms[2][12] - 15.0).abs() < 1e-6);
        // Instance 3: scale 8, translation 5 + 10 + 20 = 35.
        assert!((transforms[3][0] - 8.0).abs() < 1e-6);
        assert!((transforms[3][12] - 35.0).abs() < 1e-6);

        let frames = instance_frames5(&rep);
        assert!((frames[1].x() - 5.0).abs() < 1e-6);
        assert!((frames[1].width() - 20.0).abs() < 1e-6);
        assert!((frames[3].x() - 35.0).abs() < 1e-6);
        assert!((frames[3].width() - 80.0).abs() < 1e-6);

        assert_eq!(instance_delays5(&rep), vec![0.0, 0.25, 0.5, 0.75]);
        let offsets = instance_color_offsets5(&rep).unwrap();
        assert!((offsets[3][0] - 0.3).abs() < 1e-6);
        assert_eq!(offsets[0], [0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn presentation_sampling_tracks_in_flight_values() {
        let mut layer = CALayer::new(LayerId(3), "card", CGRect::new(0.0, 0.0, 10.0, 10.0));
        layer.opacity = 1.0;
        let anims = vec![InFlight5 {
            key_path: "opacity".to_string(),
            from_value: 1.0,
            to_value: 0.0,
            begin_time: 2.0,
            duration: 2.0,
            timing: TimingFunction::Linear,
        }];
        // Before begin: model value.
        assert!((presentation_opacity5(&layer, &anims, 1.0) - 1.0).abs() < 1e-9);
        // Mid-flight: 0.5.
        assert!((presentation_opacity5(&layer, &anims, 3.0) - 0.5).abs() < 1e-9);
        // After end: the to-value holds even though the model
        // still says 1.0.
        assert!((presentation_opacity5(&layer, &anims, 9.0) - 0.0).abs() < 1e-9);
        // Eased sampling: EaseIn at p=0.5 gives 0.25 progress.
        let eased = vec![InFlight5 {
            key_path: "position.x".to_string(),
            from_value: 0.0,
            to_value: 100.0,
            begin_time: 0.0,
            duration: 1.0,
            timing: TimingFunction::EaseIn,
        }];
        assert!((presentation_position_x5(&layer, &eased, 0.5) - 25.0).abs() < 1e-9);
    }

    #[test]
    fn matrix_multiply_composes_translations() {
        let mut a = crate::identity_transform();
        a[12] = 3.0;
        a[13] = 4.0;
        let mut b = crate::identity_transform();
        b[12] = 10.0;
        // a * b applies b first, then a: total (13, 4).
        let c = multiply_transform5(&a, &b);
        assert!((c[12] - 13.0).abs() < 1e-6);
        assert!((c[13] - 4.0).abs() < 1e-6);
    }
}
