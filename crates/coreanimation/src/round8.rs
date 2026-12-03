//! Round 8: CAShapeLayer dash-phase animation, CAEmitterCell
//! sub-emitter inheritance, nested CATransaction settings,
//! and layer mask chains.

use std::collections::BTreeMap;
use std::fmt;

use coregraphics::CGRect;

#[derive(Debug, Clone, PartialEq)]
pub enum Round8Error {
    InvalidDash(String),
    InvalidEmitter(String),
    InvalidTransaction(String),
    InvalidMask(String),
}

impl fmt::Display for Round8Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round8Error::InvalidDash(m) => write!(f, "invalid dash: {m}"),
            Round8Error::InvalidEmitter(m) => write!(f, "invalid emitter: {m}"),
            Round8Error::InvalidTransaction(m) => write!(f, "invalid transaction: {m}"),
            Round8Error::InvalidMask(m) => write!(f, "invalid mask: {m}"),
        }
    }
}

impl std::error::Error for Round8Error {}

pub type Round8Result<T> = Result<T, Round8Error>;

// ----------------------------------------------------------------
// CAShapeLayer stroke dash phase animation
// ----------------------------------------------------------------

/// A dash pattern ready for phase computation. Core Graphics
/// repeats an odd-length pattern twice so the on/off cycle
/// is even; the same rule is applied here.
#[derive(Debug, Clone, PartialEq)]
pub struct DashPattern8 {
    /// Even-length on/off lengths, odd inputs already doubled.
    pub lengths: Vec<f32>,
    /// Total length of one on/off cycle.
    pub cycle: f32,
}

pub fn dash_pattern8(pattern: &[f32]) -> Round8Result<DashPattern8> {
    if pattern.is_empty() {
        return Err(Round8Error::InvalidDash("empty pattern".to_string()));
    }
    for value in pattern {
        if !value.is_finite() || *value <= 0.0 {
            return Err(Round8Error::InvalidDash(format!(
                "dash length {value} is not positive"
            )));
        }
    }
    let mut lengths: Vec<f32> = pattern.to_vec();
    if lengths.len() % 2 == 1 {
        let doubled = lengths.clone();
        lengths.extend(doubled);
    }
    let cycle: f32 = lengths.iter().sum();
    Ok(DashPattern8 { lengths, cycle })
}

/// One painted dash interval along a path, in path-distance
/// units from the path start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DashInterval8 {
    pub start: f32,
    pub end: f32,
}

impl DashInterval8 {
    pub fn length(&self) -> f32 {
        self.end - self.start
    }
}

/// The on-intervals of a dash pattern at a given phase over
/// a path of `path_length`. The phase is the distance into
/// the pattern at the path start (CAShapeLayer's
/// `lineDashPhase`); phases wrap by the cycle length and
/// negative phases wrap forward.
pub fn dash_intervals8(
    pattern: &DashPattern8,
    phase: f32,
    path_length: f32,
) -> Round8Result<Vec<DashInterval8>> {
    if !path_length.is_finite() || path_length < 0.0 {
        return Err(Round8Error::InvalidDash(format!(
            "path length {path_length} is negative"
        )));
    }
    if !phase.is_finite() {
        return Err(Round8Error::InvalidDash("phase is not finite".to_string()));
    }
    let cycle = pattern.cycle;
    let mut offset = phase % cycle;
    if offset < 0.0 {
        offset += cycle;
    }
    // Find the pattern segment containing `offset`.
    let mut segment = 0usize;
    let mut segment_start = 0.0f32;
    while segment_start + pattern.lengths[segment] <= offset {
        segment_start += pattern.lengths[segment];
        segment += 1;
    }
    let mut intervals = Vec::new();
    let mut position = 0.0f32;
    let mut remaining_in_segment = segment_start + pattern.lengths[segment] - offset;
    let mut on = segment % 2 == 0;
    while position < path_length {
        let take = remaining_in_segment.min(path_length - position);
        if on && take > 0.0 {
            intervals.push(DashInterval8 {
                start: position,
                end: position + take,
            });
        }
        position += take;
        segment = (segment + 1) % pattern.lengths.len();
        remaining_in_segment = pattern.lengths[segment];
        on = segment % 2 == 0;
    }
    Ok(intervals)
}

/// Total painted length of a dash pattern at a phase.
pub fn dash_coverage8(
    pattern: &DashPattern8,
    phase: f32,
    path_length: f32,
) -> Round8Result<f32> {
    Ok(dash_intervals8(pattern, phase, path_length)?
        .iter()
        .map(|i| i.length())
        .sum())
}

/// A dash-phase animation: the phase moves from `from` to
/// `to` over `duration` seconds, like a CABasicAnimation on
/// `lineDashPhase`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DashAnimation8 {
    pub from: f32,
    pub to: f32,
    pub duration: f64,
    pub autoreverses: bool,
    /// Repeat count; `f64::INFINITY` repeats forever.
    pub repeat_count: f64,
    /// Speed multiplier applied to elapsed time.
    pub speed: f64,
}

impl DashAnimation8 {
    pub fn validate(&self) -> Round8Result<()> {
        if !self.duration.is_finite() || self.duration <= 0.0 {
            return Err(Round8Error::InvalidDash(
                "duration must be positive".to_string(),
            ));
        }
        if self.repeat_count <= 0.0 || self.repeat_count.is_nan() {
            return Err(Round8Error::InvalidDash(
                "repeat count must be positive".to_string(),
            ));
        }
        if !self.speed.is_finite() || self.speed <= 0.0 {
            return Err(Round8Error::InvalidDash(
                "speed must be positive".to_string(),
            ));
        }
        Ok(())
    }

    /// The phase at elapsed time `t` (seconds since the
    /// animation's begin time). Before the begin time the
    /// phase is `from`; after a finite animation completes
    /// it holds the end value (the start value when the
    /// final cycle ran in reverse).
    pub fn phase_at8(&self, t: f64) -> Round8Result<f32> {
        self.validate()?;
        if t <= 0.0 {
            return Ok(self.from);
        }
        let scaled = t * self.speed;
        let cycle_span = if self.autoreverses {
            self.duration * 2.0
        } else {
            self.duration
        };
        let total = cycle_span * self.repeat_count;
        let local = if scaled >= total {
            // Hold the final value.
            if self.autoreverses && (self.repeat_count.fract() == 0.0) {
                return Ok(self.from);
            }
            return Ok(self.to);
        } else {
            scaled % cycle_span
        };
        let fraction = if self.autoreverses && local > self.duration {
            1.0 - (local - self.duration) / self.duration
        } else {
            local / self.duration
        };
        Ok(self.from + (self.to - self.from) * fraction as f32)
    }

    /// Sample the painted intervals at elapsed time `t`.
    pub fn sample8(
        &self,
        pattern: &DashPattern8,
        path_length: f32,
        t: f64,
    ) -> Round8Result<Vec<DashInterval8>> {
        dash_intervals8(pattern, self.phase_at8(t)?, path_length)
    }
}

// ----------------------------------------------------------------
// CAEmitterCell sub-emitter inheritance
// ----------------------------------------------------------------

/// An emitter cell with optional sub-emitter cells. A
/// sub-cell emits from its parent cell's particles.
#[derive(Debug, Clone, PartialEq)]
pub struct EmitterCell8 {
    pub name: String,
    /// Particles per second, before inheritance.
    pub birth_rate: f64,
    /// Seconds a particle lives.
    pub lifetime: f64,
    /// Starting speed in points per second.
    pub velocity: f64,
    /// Emission direction in radians.
    pub emission_longitude: f64,
    /// Spread around the direction, in radians.
    pub emission_range: f64,
    /// Particle scale multiplier.
    pub scale: f64,
    /// Particle color as RGBA multipliers.
    pub color: [f32; 4],
    pub sub_cells: Vec<EmitterCell8>,
}

impl EmitterCell8 {
    pub fn new(name: &str, birth_rate: f64, lifetime: f64, velocity: f64) -> Self {
        EmitterCell8 {
            name: name.to_string(),
            birth_rate,
            lifetime,
            velocity,
            emission_longitude: 0.0,
            emission_range: 0.0,
            scale: 1.0,
            color: [1.0, 1.0, 1.0, 1.0],
            sub_cells: Vec::new(),
        }
    }

    pub fn validate(&self) -> Round8Result<()> {
        if !self.birth_rate.is_finite() || self.birth_rate < 0.0 {
            return Err(Round8Error::InvalidEmitter(format!(
                "cell {} birth rate {} is negative",
                self.name, self.birth_rate
            )));
        }
        if !self.lifetime.is_finite() || self.lifetime <= 0.0 {
            return Err(Round8Error::InvalidEmitter(format!(
                "cell {} lifetime {} is not positive",
                self.name, self.lifetime
            )));
        }
        if !self.velocity.is_finite() || self.velocity < 0.0 {
            return Err(Round8Error::InvalidEmitter(format!(
                "cell {} velocity {} is negative",
                self.name, self.velocity
            )));
        }
        if !self.scale.is_finite() || self.scale < 0.0 {
            return Err(Round8Error::InvalidEmitter(format!(
                "cell {} scale {} is negative",
                self.name, self.scale
            )));
        }
        for sub in &self.sub_cells {
            sub.validate()?;
        }
        Ok(())
    }
}

/// A cell flattened with its inherited values applied.
#[derive(Debug, Clone, PartialEq)]
pub struct EffectiveCell8 {
    /// Slash-joined path of cell names from the root.
    pub path: String,
    /// Birth rate after inheritance: a sub-cell emits from
    /// every live parent particle, so its effective rate is
    /// the parent's steady-state particle count (rate times
    /// lifetime) times its own rate, recursively.
    pub effective_birth_rate: f64,
    pub lifetime: f64,
    /// Velocity vector after inheritance: the parent's
    /// velocity vector plus this cell's speed along its own
    /// direction (parent direction plus its longitude).
    pub velocity: (f64, f64),
    pub speed: f64,
    pub direction: f64,
    /// Emission range widens by the parent's range.
    pub emission_range: f64,
    /// Scale multiplies down the chain.
    pub scale: f64,
    /// Color multiplies component-wise down the chain.
    pub color: [f32; 4],
    /// Expected live particles at steady state: effective
    /// rate times lifetime.
    pub steady_state_particles: f64,
}

/// Flatten a cell tree into effective cells, parents first.
/// `layer_birth_rate` is the emitter layer's rate multiplier
/// applied at the root.
pub fn effective_cells8(
    root: &EmitterCell8,
    layer_birth_rate: f64,
) -> Round8Result<Vec<EffectiveCell8>> {
    root.validate()?;
    if !layer_birth_rate.is_finite() || layer_birth_rate < 0.0 {
        return Err(Round8Error::InvalidEmitter(format!(
            "layer birth rate {layer_birth_rate} is negative"
        )));
    }
    let mut out = Vec::new();
    fn walk(
        cell: &EmitterCell8,
        path: &str,
        parent_particles: f64,
        parent_velocity: (f64, f64),
        parent_direction: f64,
        parent_range: f64,
        parent_scale: f64,
        parent_color: [f32; 4],
        out: &mut Vec<EffectiveCell8>,
    ) {
        let effective_rate = parent_particles * cell.birth_rate;
        let direction = parent_direction + cell.emission_longitude;
        let velocity = (
            parent_velocity.0 + cell.velocity * direction.cos(),
            parent_velocity.1 + cell.velocity * direction.sin(),
        );
        let speed = (velocity.0 * velocity.0 + velocity.1 * velocity.1).sqrt();
        let scale = parent_scale * cell.scale;
        let mut color = [0.0f32; 4];
        for i in 0..4 {
            color[i] = parent_color[i] * cell.color[i];
        }
        let range = parent_range + cell.emission_range;
        let steady = effective_rate * cell.lifetime;
        let full_path = if path.is_empty() {
            cell.name.clone()
        } else {
            format!("{path}/{}", cell.name)
        };
        out.push(EffectiveCell8 {
            path: full_path.clone(),
            effective_birth_rate: effective_rate,
            lifetime: cell.lifetime,
            velocity,
            speed,
            direction,
            emission_range: range,
            scale,
            color,
            steady_state_particles: steady,
        });
        for sub in &cell.sub_cells {
            walk(
                sub,
                &full_path,
                steady,
                velocity,
                direction,
                range,
                scale,
                color,
                out,
            );
        }
    }
    walk(
        root,
        "",
        layer_birth_rate,
        (0.0, 0.0),
        0.0,
        0.0,
        1.0,
        [1.0, 1.0, 1.0, 1.0],
        &mut out,
    );
    Ok(out)
}

/// Total expected live particles across a cell tree.
pub fn steady_state_count8(root: &EmitterCell8, layer_birth_rate: f64) -> Round8Result<f64> {
    Ok(effective_cells8(root, layer_birth_rate)?
        .iter()
        .map(|c| c.steady_state_particles)
        .sum())
}

// ----------------------------------------------------------------
// Nested CATransaction settings
// ----------------------------------------------------------------

/// Timing function names a transaction can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimingFunction8 {
    Linear,
    EaseIn,
    EaseOut,
    EaseInEaseOut,
    Default,
}

/// The settings one transaction level carries.
#[derive(Debug, Clone, PartialEq)]
pub struct TransactionSettings8 {
    pub animation_duration: f64,
    pub timing: TimingFunction8,
    pub disable_actions: bool,
    /// Completion block identity, fired when this level
    /// commits.
    pub completion: Option<u64>,
}

impl Default for TransactionSettings8 {
    fn default() -> Self {
        TransactionSettings8 {
            animation_duration: 0.25,
            timing: TimingFunction8::Default,
            disable_actions: false,
            completion: None,
        }
    }
}

/// A stack of nested transactions. `begin` pushes a copy of
/// the current settings, so a nested transaction inherits
/// the outer one's duration, timing, and action disabling
/// until it sets its own; the completion block is not
/// inherited. `commit` pops one level and reports the
/// completion that fires. The implicit root transaction
/// always exists at depth 0.
#[derive(Debug, Clone, PartialEq)]
pub struct TransactionStack8 {
    levels: Vec<TransactionSettings8>,
    /// Completions fired so far, in firing order.
    pub fired_completions: Vec<u64>,
}

impl Default for TransactionStack8 {
    fn default() -> Self {
        TransactionStack8 {
            levels: vec![TransactionSettings8::default()],
            fired_completions: Vec::new(),
        }
    }
}

impl TransactionStack8 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Nesting depth: 0 is the implicit transaction.
    pub fn depth8(&self) -> usize {
        self.levels.len() - 1
    }

    pub fn begin8(&mut self) {
        let mut inherited = self.levels.last().cloned().unwrap_or_default();
        inherited.completion = None;
        self.levels.push(inherited);
    }

    /// Commit the innermost transaction. Returns the
    /// settings that were committed. Committing the implicit
    /// transaction is an error.
    pub fn commit8(&mut self) -> Round8Result<TransactionSettings8> {
        if self.levels.len() <= 1 {
            return Err(Round8Error::InvalidTransaction(
                "commit without a matching begin".to_string(),
            ));
        }
        let committed = self.levels.pop().unwrap();
        if let Some(id) = committed.completion {
            self.fired_completions.push(id);
        }
        Ok(committed)
    }

    /// Flush commits every open transaction, innermost
    /// first, and returns the completions fired by the
    /// flush in firing order.
    pub fn flush8(&mut self) -> Vec<u64> {
        let before = self.fired_completions.len();
        while self.levels.len() > 1 {
            let _ = self.commit8();
        }
        self.fired_completions[before..].to_vec()
    }

    pub fn current8(&self) -> &TransactionSettings8 {
        self.levels.last().unwrap()
    }

    pub fn set_animation_duration8(&mut self, duration: f64) -> Round8Result<()> {
        if !duration.is_finite() || duration < 0.0 {
            return Err(Round8Error::InvalidTransaction(format!(
                "duration {duration} is negative"
            )));
        }
        self.levels.last_mut().unwrap().animation_duration = duration;
        Ok(())
    }

    pub fn set_timing8(&mut self, timing: TimingFunction8) {
        self.levels.last_mut().unwrap().timing = timing;
    }

    pub fn set_disable_actions8(&mut self, disabled: bool) {
        self.levels.last_mut().unwrap().disable_actions = disabled;
    }

    pub fn set_completion8(&mut self, completion: Option<u64>) {
        self.levels.last_mut().unwrap().completion = completion;
    }

    /// Whether a property change animates implicitly: an
    /// explicit animation always runs; otherwise the change
    /// animates unless actions are disabled in the current
    /// transaction.
    pub fn should_animate8(&self, has_explicit_animation: bool) -> bool {
        if has_explicit_animation {
            return true;
        }
        !self.current8().disable_actions
    }

    /// The duration an implicit animation on the current
    /// transaction would use: the current settings' duration
    /// when actions are enabled, 0 when disabled.
    pub fn implicit_duration8(&self) -> f64 {
        if self.current8().disable_actions {
            0.0
        } else {
            self.current8().animation_duration
        }
    }
}

// ----------------------------------------------------------------
// Layer mask chains
// ----------------------------------------------------------------

/// One layer in a mask chain: its frame in the root
/// coordinate space and the alpha it contributes as a mask.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaskLayer8 {
    pub layer_id: u64,
    pub frame: CGRect,
    /// Mask alpha inside the frame, 0..1. Outside the frame
    /// the mask contributes 0.
    pub alpha: f32,
    /// The layer this layer masks, if it is itself a mask.
    /// Used for cycle detection.
    pub masks: Option<u64>,
}

fn rect_contains(frame: &CGRect, x: f32, y: f32) -> bool {
    x >= frame.origin.x
        && x < frame.origin.x + frame.size.width
        && y >= frame.origin.y
        && y < frame.origin.y + frame.size.height
}

fn rect_intersection(a: &CGRect, b: &CGRect) -> Option<CGRect> {
    let x = a.origin.x.max(b.origin.x);
    let y = a.origin.y.max(b.origin.y);
    let right = (a.origin.x + a.size.width).min(b.origin.x + b.size.width);
    let bottom = (a.origin.y + a.size.height).min(b.origin.y + b.size.height);
    if right <= x || bottom <= y {
        return None;
    }
    Some(CGRect::new(x, y, right - x, bottom - y))
}

/// A chain of masks applied to one layer: the layer's own
/// mask, that mask's mask, and so on. Masks compose by
/// multiplication of alpha and intersection of frames.
#[derive(Debug, Clone, PartialEq)]
pub struct MaskChain8 {
    /// The masked layer's frame.
    pub layer_frame: CGRect,
    /// Masks from the layer outward: index 0 masks the
    /// layer, index 1 masks index 0, and so on.
    pub masks: Vec<MaskLayer8>,
}

impl MaskChain8 {
    /// Validate the chain: alphas within 0..1, no layer
    /// masking itself directly or through the chain (a
    /// repeated layer id is a cycle).
    pub fn validate(&self) -> Round8Result<()> {
        let mut seen: Vec<u64> = Vec::new();
        for mask in &self.masks {
            if !(0.0..=1.0).contains(&mask.alpha) || !mask.alpha.is_finite() {
                return Err(Round8Error::InvalidMask(format!(
                    "mask {} alpha {} is outside 0..1",
                    mask.layer_id, mask.alpha
                )));
            }
            if seen.contains(&mask.layer_id) {
                return Err(Round8Error::InvalidMask(format!(
                    "mask chain cycles at layer {}",
                    mask.layer_id
                )));
            }
            if mask.masks == Some(mask.layer_id) {
                return Err(Round8Error::InvalidMask(format!(
                    "layer {} masks itself",
                    mask.layer_id
                )));
            }
            seen.push(mask.layer_id);
        }
        Ok(())
    }

    /// The region that can remain visible: the layer frame
    /// intersected with every mask frame. `None` when the
    /// intersection is empty.
    pub fn visible_rect8(&self) -> Round8Result<Option<CGRect>> {
        self.validate()?;
        let mut current = Some(self.layer_frame);
        for mask in &self.masks {
            current = match current {
                Some(rect) => rect_intersection(&rect, &mask.frame),
                None => None,
            };
            if current.is_none() {
                break;
            }
        }
        Ok(current)
    }

    /// Mask alpha at a point: the product of every mask's
    /// alpha at that point (0 outside any mask frame).
    pub fn alpha_at8(&self, x: f32, y: f32) -> Round8Result<f32> {
        self.validate()?;
        if !rect_contains(&self.layer_frame, x, y) {
            return Ok(0.0);
        }
        let mut alpha = 1.0f32;
        for mask in &self.masks {
            if rect_contains(&mask.frame, x, y) {
                alpha *= mask.alpha;
            } else {
                return Ok(0.0);
            }
        }
        Ok(alpha)
    }

    /// Composite a base alpha through the chain at a point.
    pub fn composite8(&self, base_alpha: f32, x: f32, y: f32) -> Round8Result<f32> {
        Ok(base_alpha.clamp(0.0, 1.0) * self.alpha_at8(x, y)?)
    }

    /// Visible area weighted by mask alpha, sampled on a
    /// grid of `step` points over the visible rect. Returns
    /// (sampled alpha sum, sample count).
    pub fn sampled_coverage8(&self, step: f32) -> Round8Result<(f32, usize)> {
        if !step.is_finite() || step <= 0.0 {
            return Err(Round8Error::InvalidMask(
                "sample step must be positive".to_string(),
            ));
        }
        let rect = match self.visible_rect8()? {
            Some(rect) => rect,
            None => return Ok((0.0, 0)),
        };
        let mut sum = 0.0f32;
        let mut count = 0usize;
        let mut y = rect.origin.y + step / 2.0;
        while y < rect.origin.y + rect.size.height {
            let mut x = rect.origin.x + step / 2.0;
            while x < rect.origin.x + rect.size.width {
                sum += self.alpha_at8(x, y)?;
                count += 1;
                x += step;
            }
            y += step;
        }
        Ok((sum, count))
    }
}

/// Build mask chains for a set of layers from mask links:
/// `links` maps a layer id to the id of its mask. Following
/// the links from `layer_id` walks outward; a repeated id
/// is a cycle.
pub fn chain_for_layer8(
    layer_id: u64,
    frames: &BTreeMap<u64, (CGRect, f32)>,
    links: &BTreeMap<u64, u64>,
) -> Round8Result<MaskChain8> {
    let (layer_frame, _) = frames.get(&layer_id).ok_or_else(|| {
        Round8Error::InvalidMask(format!("layer {layer_id} has no frame"))
    })?;
    let mut masks = Vec::new();
    let mut seen: Vec<u64> = vec![layer_id];
    let mut current = layer_id;
    while let Some(mask_id) = links.get(&current) {
        if seen.contains(mask_id) {
            return Err(Round8Error::InvalidMask(format!(
                "mask links cycle at layer {mask_id}"
            )));
        }
        seen.push(*mask_id);
        let (frame, alpha) = frames.get(mask_id).ok_or_else(|| {
            Round8Error::InvalidMask(format!("mask layer {mask_id} has no frame"))
        })?;
        masks.push(MaskLayer8 {
            layer_id: *mask_id,
            frame: *frame,
            alpha: *alpha,
            masks: Some(current),
        });
        current = *mask_id;
    }
    let chain = MaskChain8 {
        layer_frame: *layer_frame,
        masks,
    };
    chain.validate()?;
    Ok(chain)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern() -> DashPattern8 {
        dash_pattern8(&[6.0, 4.0]).unwrap()
    }

    #[test]
    fn dash_pattern_doubles_odd_lengths() {
        let odd = dash_pattern8(&[5.0]).unwrap();
        assert_eq!(odd.lengths, vec![5.0, 5.0]);
        assert_eq!(odd.cycle, 10.0);
        let three = dash_pattern8(&[2.0, 1.0, 3.0]).unwrap();
        assert_eq!(three.lengths, vec![2.0, 1.0, 3.0, 2.0, 1.0, 3.0]);
        assert_eq!(three.cycle, 12.0);
        assert!(dash_pattern8(&[]).is_err());
        assert!(dash_pattern8(&[0.0]).is_err());
        assert!(dash_pattern8(&[-1.0, 2.0]).is_err());
    }

    #[test]
    fn dash_intervals_at_phases() {
        let p = pattern();
        let at_zero = dash_intervals8(&p, 0.0, 25.0).unwrap();
        assert_eq!(
            at_zero,
            vec![
                DashInterval8 {
                    start: 0.0,
                    end: 6.0
                },
                DashInterval8 {
                    start: 10.0,
                    end: 16.0
                },
                DashInterval8 {
                    start: 20.0,
                    end: 25.0
                },
            ]
        );
        // Phase 6 starts inside the off segment: first dash
        // begins after 4 units.
        let at_six = dash_intervals8(&p, 6.0, 20.0).unwrap();
        assert_eq!(at_six[0], DashInterval8 { start: 4.0, end: 10.0 });
        // Phase wraps by the cycle, negative phases wrap forward.
        assert_eq!(
            dash_intervals8(&p, 16.0, 20.0).unwrap(),
            dash_intervals8(&p, 6.0, 20.0).unwrap()
        );
        assert_eq!(
            dash_intervals8(&p, -4.0, 20.0).unwrap(),
            dash_intervals8(&p, 6.0, 20.0).unwrap()
        );
        assert_eq!(dash_coverage8(&p, 0.0, 25.0).unwrap(), 17.0);
    }

    #[test]
    fn dash_animation_phases() {
        let anim = DashAnimation8 {
            from: 0.0,
            to: 10.0,
            duration: 2.0,
            autoreverses: false,
            repeat_count: f64::INFINITY,
            speed: 1.0,
        };
        assert_eq!(anim.phase_at8(-1.0).unwrap(), 0.0);
        assert_eq!(anim.phase_at8(1.0).unwrap(), 5.0);
        assert_eq!(anim.phase_at8(3.0).unwrap(), 5.0);
        let reversing = DashAnimation8 {
            autoreverses: true,
            repeat_count: 1.0,
            ..anim
        };
        assert_eq!(reversing.phase_at8(3.0).unwrap(), 5.0);
        assert_eq!(reversing.phase_at8(4.0).unwrap(), 0.0);
        assert_eq!(reversing.phase_at8(9.0).unwrap(), 0.0);
        let finite = DashAnimation8 {
            repeat_count: 2.0,
            ..anim
        };
        assert_eq!(finite.phase_at8(9.0).unwrap(), 10.0);
        let fast = DashAnimation8 {
            speed: 2.0,
            ..anim
        };
        assert_eq!(fast.phase_at8(0.5).unwrap(), 5.0);
        let bad = DashAnimation8 {
            duration: 0.0,
            ..anim
        };
        assert!(bad.phase_at8(1.0).is_err());
        // Sampling moves the dashes: at t=1 the phase is 5.
        let sampled = anim.sample8(&pattern(), 20.0, 1.0).unwrap();
        assert_eq!(sampled[0], DashInterval8 { start: 0.0, end: 1.0 });
    }

    fn emitter_tree() -> EmitterCell8 {
        let mut spark = EmitterCell8::new("spark", 10.0, 0.5, 20.0);
        spark.emission_longitude = std::f64::consts::FRAC_PI_2;
        spark.scale = 0.5;
        spark.color = [1.0, 0.5, 0.25, 1.0];
        let mut flame = EmitterCell8::new("flame", 5.0, 2.0, 30.0);
        flame.emission_range = 0.4;
        flame.sub_cells.push(spark);
        flame
    }

    #[test]
    fn emitter_inheritance_flattens() {
        let cells = effective_cells8(&emitter_tree(), 1.0).unwrap();
        assert_eq!(cells.len(), 2);
        let flame = &cells[0];
        assert_eq!(flame.path, "flame");
        assert_eq!(flame.effective_birth_rate, 5.0);
        assert_eq!(flame.steady_state_particles, 10.0);
        let spark = &cells[1];
        assert_eq!(spark.path, "flame/spark");
        // 10 live parents * 10/s = 100/s effective.
        assert_eq!(spark.effective_birth_rate, 100.0);
        assert_eq!(spark.steady_state_particles, 50.0);
        // Velocity: parent (30, 0) plus own 20 along +y.
        assert!((spark.velocity.0 - 30.0).abs() < 1e-9);
        assert!((spark.velocity.1 - 20.0).abs() < 1e-9);
        assert_eq!(spark.scale, 0.5);
        assert_eq!(spark.color, [1.0, 0.5, 0.25, 1.0]);
        assert_eq!(steady_state_count8(&emitter_tree(), 1.0).unwrap(), 60.0);
        assert_eq!(steady_state_count8(&emitter_tree(), 2.0).unwrap(), 120.0);
        let mut bad = emitter_tree();
        bad.lifetime = 0.0;
        assert!(effective_cells8(&bad, 1.0).is_err());
    }

    #[test]
    fn nested_transactions_inherit_and_fire() {
        let mut stack = TransactionStack8::new();
        assert_eq!(stack.depth8(), 0);
        stack.set_animation_duration8(0.5).unwrap();
        stack.set_disable_actions8(true);
        stack.set_completion8(Some(1));
        stack.begin8();
        // Inherited: duration and disable carry in, completion does not.
        assert_eq!(stack.current8().animation_duration, 0.5);
        assert!(stack.current8().disable_actions);
        assert_eq!(stack.current8().completion, None);
        assert!(!stack.should_animate8(false));
        assert!(stack.should_animate8(true));
        assert_eq!(stack.implicit_duration8(), 0.0);
        stack.set_disable_actions8(false);
        stack.set_completion8(Some(2));
        let committed = stack.commit8().unwrap();
        assert_eq!(committed.completion, Some(2));
        assert_eq!(stack.fired_completions, vec![2]);
        // The outer transaction keeps its own settings.
        assert!(stack.current8().disable_actions);
        stack.begin8();
        stack.set_completion8(Some(3));
        let fired = stack.flush8();
        assert_eq!(fired, vec![3]);
        assert_eq!(stack.depth8(), 0);
        assert!(stack.commit8().is_err());
        assert!(stack.set_animation_duration8(-1.0).is_err());
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> CGRect {
        CGRect::new(x, y, w, h)
    }

    #[test]
    fn mask_chain_intersects_and_multiplies() {
        let chain = MaskChain8 {
            layer_frame: rect(0.0, 0.0, 100.0, 100.0),
            masks: vec![
                MaskLayer8 {
                    layer_id: 10,
                    frame: rect(10.0, 10.0, 80.0, 80.0),
                    alpha: 0.5,
                    masks: Some(1),
                },
                MaskLayer8 {
                    layer_id: 11,
                    frame: rect(20.0, 0.0, 60.0, 100.0),
                    alpha: 0.8,
                    masks: Some(10),
                },
            ],
        };
        let visible = chain.visible_rect8().unwrap().unwrap();
        assert_eq!(visible, rect(20.0, 10.0, 60.0, 80.0));
        assert_eq!(chain.alpha_at8(50.0, 50.0).unwrap(), 0.4);
        assert_eq!(chain.alpha_at8(15.0, 50.0).unwrap(), 0.0);
        assert_eq!(chain.composite8(0.5, 50.0, 50.0).unwrap(), 0.2);
        let (sum, count) = chain.sampled_coverage8(10.0).unwrap();
        assert_eq!(count, 48);
        assert!((sum - 48.0 * 0.4).abs() < 1e-4);
        // Disjoint masks hide everything.
        let hidden = MaskChain8 {
            layer_frame: rect(0.0, 0.0, 10.0, 10.0),
            masks: vec![MaskLayer8 {
                layer_id: 5,
                frame: rect(50.0, 50.0, 10.0, 10.0),
                alpha: 1.0,
                masks: Some(1),
            }],
        };
        assert_eq!(hidden.visible_rect8().unwrap(), None);
        // Cycles and bad alphas are refused.
        let cyclic = MaskChain8 {
            layer_frame: rect(0.0, 0.0, 10.0, 10.0),
            masks: vec![
                MaskLayer8 {
                    layer_id: 7,
                    frame: rect(0.0, 0.0, 10.0, 10.0),
                    alpha: 1.0,
                    masks: Some(1),
                },
                MaskLayer8 {
                    layer_id: 7,
                    frame: rect(0.0, 0.0, 10.0, 10.0),
                    alpha: 1.0,
                    masks: Some(7),
                },
            ],
        };
        assert!(cyclic.validate().is_err());
    }

    #[test]
    fn mask_chain_builds_from_links() {
        let mut frames = BTreeMap::new();
        frames.insert(1u64, (rect(0.0, 0.0, 100.0, 100.0), 1.0f32));
        frames.insert(2u64, (rect(0.0, 0.0, 50.0, 100.0), 0.5f32));
        frames.insert(3u64, (rect(0.0, 0.0, 100.0, 25.0), 1.0f32));
        let mut links = BTreeMap::new();
        links.insert(1u64, 2u64);
        links.insert(2u64, 3u64);
        let chain = chain_for_layer8(1, &frames, &links).unwrap();
        assert_eq!(chain.masks.len(), 2);
        assert_eq!(chain.visible_rect8().unwrap(), Some(rect(0.0, 0.0, 50.0, 25.0)));
        links.insert(3u64, 1u64);
        assert!(chain_for_layer8(1, &frames, &links).is_err());
        assert!(chain_for_layer8(99, &frames, &links).is_err());
    }
}
