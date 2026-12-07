//! Round 4 additions (Milestone 77): timed animation groups
//! (per-member begin-time offsets, fill modes, fractional repeat
//! counts, autoreverse, sampled exactly), a nested transaction
//! stack (duration inheritance, disable-actions instant applies,
//! completion blocks firing inner-first on commit), masked layer
//! rendering (a layer tree composited into a context with the
//! mask layer's alpha gating its parent), and spring overshoot
//! sampling (peak value and time, target crossings, settle time)
//! over the real spring physics.

use crate::{CABasicAnimation, CALayer, CASpringAnimation};
use coregraphics::{CGColor, CGContext, CGRect};

#[derive(Debug, Clone, PartialEq)]
pub enum Round4Error {
    InvalidTiming(String),
    InvalidTransaction(String),
    InvalidRender(String),
}

pub type Round4Result<T> = Result<T, Round4Error>;

// ---------- timed groups ----------

/// What a member contributes outside its active interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillMode4 {
    /// Nothing outside the active interval.
    Removed,
    /// The end value holds after the interval.
    Forwards,
    /// The start value shows before the interval.
    Backwards,
    /// Start value before, end value after.
    Both,
}

/// One timed member: an animation placed on the group timeline.
#[derive(Debug, Clone)]
pub enum TimedMember4 {
    Basic {
        animation: CABasicAnimation,
        begin_time: f64,
        repeat_count: f32,
        autoreverse: bool,
        fill_mode: FillMode4,
    },
    Spring {
        animation: CASpringAnimation,
        begin_time: f64,
        fill_mode: FillMode4,
    },
}

impl TimedMember4 {
    pub fn basic(
        animation: CABasicAnimation,
        begin_time: f64,
        repeat_count: f32,
        autoreverse: bool,
        fill_mode: FillMode4,
    ) -> Round4Result<Self> {
        if begin_time < 0.0 || !(repeat_count > 0.0) {
            return Err(Round4Error::InvalidTiming(
                "begin time must be non-negative and repeat count positive".to_string(),
            ));
        }
        Ok(Self::Basic {
            animation,
            begin_time,
            repeat_count,
            autoreverse,
            fill_mode,
        })
    }

    pub fn spring(
        animation: CASpringAnimation,
        begin_time: f64,
        fill_mode: FillMode4,
    ) -> Round4Result<Self> {
        if begin_time < 0.0 {
            return Err(Round4Error::InvalidTiming(
                "begin time must be non-negative".to_string(),
            ));
        }
        Ok(Self::Spring {
            animation,
            begin_time,
            fill_mode,
        })
    }

    pub fn key_path(&self) -> &str {
        match self {
            Self::Basic { animation, .. } => &animation.key_path,
            Self::Spring { animation, .. } => &animation.key_path,
        }
    }

    /// When the member's active interval ends on the group
    /// timeline. Springs run to their nominal duration.
    pub fn end_time(&self) -> f64 {
        match self {
            Self::Basic {
                animation,
                begin_time,
                repeat_count,
                ..
            } => begin_time + animation.duration * (*repeat_count as f64),
            Self::Spring {
                animation,
                begin_time,
                ..
            } => begin_time + animation.duration,
        }
    }

    fn start_value(&self) -> f64 {
        match self {
            Self::Basic { animation, .. } => animation.from_value,
            Self::Spring { animation, .. } => animation.from_value,
        }
    }

    fn end_value(&self) -> f64 {
        match self {
            Self::Basic {
                animation,
                repeat_count,
                autoreverse,
                ..
            } => {
                // A fractional repeat ends mid-cycle; the end
                // value is the value at that phase.
                let phase = (*repeat_count as f64).fract();
                let phase = if phase == 0.0 { 1.0 } else { phase };
                let cycle = (*repeat_count as f64).ceil() as u64;
                let reversed = *autoreverse && cycle % 2 == 0 && *repeat_count > 1.0;
                let p = if reversed { 1.0 - phase } else { phase };
                animation.value_at(p)
            }
            Self::Spring { animation, .. } => animation.value_at(animation.duration),
        }
    }

    /// The member's value at group time `t`, or `None` when the
    /// fill mode contributes nothing there.
    pub fn sample4(&self, t: f64) -> Option<f64> {
        match self {
            Self::Basic {
                animation,
                begin_time,
                repeat_count,
                autoreverse,
                fill_mode,
            } => {
                let local = t - begin_time;
                let active = animation.duration * (*repeat_count as f64);
                if local < 0.0 {
                    return match fill_mode {
                        FillMode4::Backwards | FillMode4::Both => Some(self.start_value()),
                        _ => None,
                    };
                }
                if local >= active {
                    return match fill_mode {
                        FillMode4::Forwards | FillMode4::Both => Some(self.end_value()),
                        _ => None,
                    };
                }
                let cycle = (local / animation.duration).floor();
                let mut phase = (local - cycle * animation.duration) / animation.duration;
                if *autoreverse && (cycle as u64) % 2 == 1 {
                    phase = 1.0 - phase;
                }
                Some(animation.value_at(phase))
            }
            Self::Spring {
                animation,
                begin_time,
                fill_mode,
            } => {
                let local = t - begin_time;
                if local < 0.0 {
                    return match fill_mode {
                        FillMode4::Backwards | FillMode4::Both => Some(self.start_value()),
                        _ => None,
                    };
                }
                if local > animation.duration {
                    return match fill_mode {
                        FillMode4::Forwards | FillMode4::Both => Some(self.end_value()),
                        _ => None,
                    };
                }
                Some(animation.value_at(local))
            }
        }
    }
}

/// A group of timed members on one timeline.
#[derive(Debug, Clone, Default)]
pub struct TimedGroup4 {
    pub members: Vec<TimedMember4>,
}

impl TimedGroup4 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, member: TimedMember4) {
        self.members.push(member);
    }

    /// The group duration: the latest member end, 0 when empty.
    pub fn duration(&self) -> f64 {
        self.members.iter().map(|m| m.end_time()).fold(0.0, f64::max)
    }

    /// Every member's contribution at `t`, in member order.
    /// Later members win a shared key path when applied.
    pub fn sample4(&self, t: f64) -> Vec<(String, f64)> {
        self.members
            .iter()
            .filter_map(|m| m.sample4(t).map(|v| (m.key_path().to_string(), v)))
            .collect()
    }

    /// Apply the sampled values to a layer. Opacity and corner
    /// radius land on the layer; other key paths are recorded in
    /// the returned list only. Returns how many values applied.
    pub fn apply4(&self, layer: &mut CALayer, t: f64) -> usize {
        let mut applied = 0;
        for (key_path, value) in self.sample4(t) {
            match key_path.as_str() {
                "opacity" => {
                    layer.set_opacity(value as f32);
                    applied += 1;
                }
                "cornerRadius" => {
                    layer.corner_radius = value as f32;
                    applied += 1;
                }
                _ => {}
            }
        }
        applied
    }
}

// ---------- transaction stack ----------

#[derive(Debug, Clone)]
struct TransactionFrame4 {
    duration: f64,
    disable_actions: bool,
    completions: Vec<String>,
    animations: Vec<CABasicAnimation>,
    instant_applies: usize,
}

/// Nested CATransactions. `begin` pushes a frame (duration
/// inherits from the parent frame, or 0.25 at the root, when
/// `None`); `commit` pops it and fires its completion labels in
/// the order they were added, so nested completions fire
/// inner-first. Animations added while actions are disabled
/// count as instant applies instead of queueing.
#[derive(Debug, Default)]
pub struct TransactionStack4 {
    stack: Vec<TransactionFrame4>,
    fired: Vec<String>,
    instant_total: usize,
}

impl TransactionStack4 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    pub fn begin(&mut self, duration: Option<f64>) {
        let inherited = self.stack.last().map(|f| f.duration).unwrap_or(0.25);
        self.stack.push(TransactionFrame4 {
            duration: duration.unwrap_or(inherited),
            disable_actions: false,
            completions: Vec::new(),
            animations: Vec::new(),
            instant_applies: 0,
        });
    }

    fn top_mut(&mut self) -> Round4Result<&mut TransactionFrame4> {
        self.stack
            .last_mut()
            .ok_or_else(|| Round4Error::InvalidTransaction("no open transaction".to_string()))
    }

    pub fn set_disable_actions(&mut self, disabled: bool) -> Round4Result<()> {
        self.top_mut()?.disable_actions = disabled;
        Ok(())
    }

    pub fn current_duration(&self) -> Option<f64> {
        self.stack.last().map(|f| f.duration)
    }

    pub fn add_completion(&mut self, label: &str) -> Round4Result<()> {
        self.top_mut()?.completions.push(label.to_string());
        Ok(())
    }

    /// Queue an animation on the open transaction, or count it
    /// as an instant apply when actions are disabled. Returns
    /// true when the animation queued.
    pub fn add_animation(&mut self, animation: CABasicAnimation) -> Round4Result<bool> {
        let frame = self.top_mut()?;
        if frame.disable_actions {
            frame.instant_applies += 1;
            self.instant_total += 1;
            Ok(false)
        } else {
            frame.animations.push(animation);
            Ok(true)
        }
    }

    /// Commit the open transaction: apply its queued animations
    /// at their end values to `layer`, fire its completions,
    /// and pop it. Returns the completion labels fired by this
    /// commit, in firing order.
    pub fn commit(&mut self, layer: &mut CALayer) -> Round4Result<Vec<String>> {
        let frame = self
            .stack
            .pop()
            .ok_or_else(|| Round4Error::InvalidTransaction("commit with no open transaction".to_string()))?;
        for animation in &frame.animations {
            layer.apply_animation(animation, 1.0);
        }
        self.fired.extend(frame.completions.iter().cloned());
        Ok(frame.completions)
    }

    /// Every completion label fired so far, in firing order.
    pub fn fired_completions(&self) -> &[String] {
        &self.fired
    }

    pub fn instant_applies(&self) -> usize {
        self.instant_total
    }
}

// ---------- masked rendering ----------

fn render_layer_into(ctx: &mut CGContext, layer: &CALayer, origin_x: f32, origin_y: f32) {
    if layer.hidden {
        return;
    }
    let frame = CGRect::new(
        origin_x + layer.frame.x(),
        origin_y + layer.frame.y(),
        layer.frame.width(),
        layer.frame.height(),
    );
    if let Some(color) = layer.background_color {
        let faded = color.with_alpha(color.a * layer.opacity);
        ctx.set_fill_color(faded);
        ctx.fill_rect(frame);
    }
    if let Some(contents) = &layer.contents {
        // Contents map into the layer frame by gravity:
        // resize stretches, resizeAspect fits centered,
        // resizeAspectFill fills centered (clipped to the
        // frame). Sampling is nearest-neighbor.
        let fw = frame.width();
        let fh = frame.height();
        let iw = contents.width as f32;
        let ih = contents.height as f32;
        if fw > 0.0 && fh > 0.0 && iw > 0.0 && ih > 0.0 {
            let (dw, dh) = match layer.contents_gravity.as_str() {
                "resizeAspect" => {
                    let s = (fw / iw).min(fh / ih);
                    (iw * s, ih * s)
                }
                "resizeAspectFill" => {
                    let s = (fw / iw).max(fh / ih);
                    (iw * s, ih * s)
                }
                _ => (fw, fh),
            };
            let dx0 = frame.x() + (fw - dw) / 2.0;
            let dy0 = frame.y() + (fh - dh) / 2.0;
            let px = contents.pixels();
            let x_start = dx0.floor() as i32;
            let y_start = dy0.floor() as i32;
            let x_end = (dx0 + dw).ceil() as i32;
            let y_end = (dy0 + dh).ceil() as i32;
            for dy in y_start..y_end {
                for dx in x_start..x_end {
                    let u = (dx as f32 + 0.5 - dx0) / dw;
                    let v = (dy as f32 + 0.5 - dy0) / dh;
                    if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                        continue;
                    }
                    let sx = ((u * iw) as usize).min(contents.width - 1);
                    let sy = ((v * ih) as usize).min(contents.height - 1);
                    let i = (sy * contents.width + sx) * 4;
                    let a = (px[i + 3] as f32 * layer.opacity).round() as u8;
                    if a == 0 || dx < 0 || dy < 0 {
                        continue;
                    }
                    ctx.set_pixel(
                        dx as usize,
                        dy as usize,
                        CGColor::from_rgba_u8(px[i], px[i + 1], px[i + 2], a),
                    );
                }
            }
        }
    }
    for sublayer in &layer.sublayers {
        render_layer_into(ctx, sublayer, frame.x(), frame.y());
    }
}

/// Render `layer` (with sublayers) into `ctx`, gated by its
/// mask: the layer renders into a scratch context, the mask
/// renders into another, and the scratch alpha scales by the
/// mask alpha per pixel before compositing. A layer without a
/// mask renders directly. Returns the number of pixels whose
/// final alpha was nonzero.
pub fn render_layer_masked4(ctx: &mut CGContext, layer: &CALayer) -> Round4Result<usize> {
    let width = ctx.width;
    let height = ctx.height;
    let Some(mask) = &layer.mask else {
        render_layer_into(ctx, layer, 0.0, 0.0);
        return Ok(count_opaque(ctx, width, height));
    };
    let mut scratch = CGContext::new(width, height)
        .map_err(|e| Round4Error::InvalidRender(format!("scratch context: {e:?}")))?;
    scratch.clear(CGColor::clear());
    render_layer_into(&mut scratch, layer, 0.0, 0.0);
    let mut mask_ctx = CGContext::new(width, height)
        .map_err(|e| Round4Error::InvalidRender(format!("mask context: {e:?}")))?;
    mask_ctx.clear(CGColor::clear());
    render_layer_into(&mut mask_ctx, mask, layer.frame.x(), layer.frame.y());
    let mut painted = 0usize;
    for y in 0..height {
        for x in 0..width {
            let src = scratch.pixel(x, y).unwrap_or([0, 0, 0, 0]);
            let m = mask_ctx.pixel(x, y).unwrap_or([0, 0, 0, 0]);
            let alpha = (src[3] as u32 * m[3] as u32 + 127) / 255;
            if alpha == 0 {
                continue;
            }
            painted += 1;
            ctx.set_pixel(
                x,
                y,
                CGColor::from_rgba_u8(src[0], src[1], src[2], alpha as u8),
            );
        }
    }
    Ok(painted)
}

fn count_opaque(ctx: &CGContext, width: usize, height: usize) -> usize {
    let mut count = 0;
    for y in 0..height {
        for x in 0..width {
            if ctx.pixel(x, y).map(|p| p[3]).unwrap_or(0) > 0 {
                count += 1;
            }
        }
    }
    count
}

// ---------- spring sampling ----------

/// Overshoot analysis over a spring's real physics, sampled at
/// 1 ms steps.
pub struct SpringSampler4;

impl SpringSampler4 {
    /// The peak excursion past the target: (peak value, time).
    /// `None` when the spring never passes its target (critically
    /// damped or overdamped from rest).
    pub fn overshoot4(spring: &CASpringAnimation, horizon: f64) -> Option<(f64, f64)> {
        let direction = (spring.to_value - spring.from_value).signum();
        if direction == 0.0 {
            return None;
        }
        let steps = (horizon * 1000.0) as usize;
        let mut best: Option<(f64, f64)> = None;
        for i in 0..=steps {
            let t = i as f64 / 1000.0;
            let value = spring.value_at(t);
            let past = (value - spring.to_value) * direction;
            if past > 0.0 && best.map(|(b, _)| past > (b - spring.to_value) * direction).unwrap_or(true) {
                best = Some((value, t));
            }
        }
        best
    }

    /// How many times the value crosses the target in
    /// (0, horizon].
    pub fn target_crossings4(spring: &CASpringAnimation, horizon: f64) -> usize {
        let steps = (horizon * 1000.0) as usize;
        let mut crossings = 0;
        let mut previous = spring.value_at(0.0) - spring.to_value;
        for i in 1..=steps {
            let current = spring.value_at(i as f64 / 1000.0) - spring.to_value;
            if (previous < 0.0 && current >= 0.0) || (previous > 0.0 && current <= 0.0) {
                crossings += 1;
            }
            previous = current;
        }
        crossings
    }

    /// The first time after which the value stays within
    /// `epsilon` of the target through `horizon`. `None` when
    /// it never settles inside the horizon.
    pub fn settle_time4(spring: &CASpringAnimation, epsilon: f64, horizon: f64) -> Option<f64> {
        let steps = (horizon * 1000.0) as usize;
        let mut last_outside: Option<usize> = None;
        for i in 0..=steps {
            let t = i as f64 / 1000.0;
            if (spring.value_at(t) - spring.to_value).abs() > epsilon {
                last_outside = Some(i);
            }
        }
        match last_outside {
            None => Some(0.0),
            Some(i) if i < steps => Some((i + 1) as f64 / 1000.0),
            Some(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LayerId;

    fn layer() -> CALayer {
        CALayer::new(LayerId(1), "root", CGRect::new(0.0, 0.0, 100.0, 50.0))
    }

    fn basic(from: f64, to: f64, duration: f64) -> CABasicAnimation {
        CABasicAnimation::new("opacity", from, to, duration).unwrap()
    }

    #[test]
    fn timed_member_fill_modes_and_begin_offset() {
        let member = TimedMember4::basic(basic(0.0, 1.0, 2.0), 1.0, 1.0, false, FillMode4::Both).unwrap();
        assert_eq!(member.sample4(0.5), Some(0.0));
        assert_eq!(member.sample4(2.0), Some(0.5));
        assert_eq!(member.sample4(3.5), Some(1.0));
        assert_eq!(member.end_time(), 3.0);

        let removed = TimedMember4::basic(basic(0.0, 1.0, 2.0), 1.0, 1.0, false, FillMode4::Removed).unwrap();
        assert_eq!(removed.sample4(0.5), None);
        assert_eq!(removed.sample4(2.0), Some(0.5));
        assert_eq!(removed.sample4(3.5), None);

        let forwards = TimedMember4::basic(basic(0.0, 1.0, 2.0), 1.0, 1.0, false, FillMode4::Forwards).unwrap();
        assert_eq!(forwards.sample4(0.5), None);
        assert_eq!(forwards.sample4(3.5), Some(1.0));

        assert!(TimedMember4::basic(basic(0.0, 1.0, 2.0), -1.0, 1.0, false, FillMode4::Both).is_err());
        assert!(TimedMember4::basic(basic(0.0, 1.0, 2.0), 0.0, 0.0, false, FillMode4::Both).is_err());
    }

    #[test]
    fn timed_member_repeats_and_autoreverses() {
        // Duration 1, repeat 2.5, autoreverse: cycle 0 forward,
        // cycle 1 reversed, cycle 2 forward half.
        let member = TimedMember4::basic(basic(0.0, 10.0, 1.0), 0.0, 2.5, true, FillMode4::Forwards).unwrap();
        assert_eq!(member.sample4(0.25), Some(2.5));
        assert_eq!(member.sample4(1.25), Some(7.5));
        assert_eq!(member.sample4(2.25), Some(2.5));
        // Ends mid-cycle-2 at phase 0.5: value 5 holds.
        assert_eq!(member.sample4(9.0), Some(5.0));
        assert_eq!(member.end_time(), 2.5);

        let plain = TimedMember4::basic(basic(0.0, 10.0, 1.0), 0.0, 3.0, false, FillMode4::Forwards).unwrap();
        assert_eq!(plain.sample4(1.5), Some(5.0));
        assert_eq!(plain.sample4(9.0), Some(10.0));
    }

    #[test]
    fn timed_group_samples_and_applies() {
        let mut group = TimedGroup4::new();
        group.add(TimedMember4::basic(basic(0.0, 1.0, 1.0), 0.0, 1.0, false, FillMode4::Forwards).unwrap());
        group.add(
            TimedMember4::basic(
                CABasicAnimation::new("cornerRadius", 0.0, 8.0, 2.0).unwrap(),
                0.5,
                1.0,
                false,
                FillMode4::Backwards,
            )
            .unwrap(),
        );
        assert_eq!(group.duration(), 2.5);
        let at_zero = group.sample4(0.0);
        assert_eq!(at_zero.len(), 2);
        assert_eq!(at_zero[0], ("opacity".to_string(), 0.0));
        assert_eq!(at_zero[1], ("cornerRadius".to_string(), 0.0));
        let mut layer = layer();
        let applied = group.apply4(&mut layer, 1.5);
        assert_eq!(applied, 2);
        assert_eq!(layer.opacity, 1.0);
        assert_eq!(layer.corner_radius, 4.0);
    }

    #[test]
    fn spring_member_samples_physics() {
        let spring = CASpringAnimation::new("opacity", 0.0, 1.0, 1.0, 100.0, 5.0, 0.0)
            .unwrap()
            .with_duration(2.0)
            .unwrap();
        let member = TimedMember4::spring(spring.clone(), 0.5, FillMode4::Forwards).unwrap();
        assert_eq!(member.sample4(0.25), None);
        let at_one = member.sample4(1.5).unwrap();
        assert!((at_one - spring.value_at(1.0)).abs() < 1e-12);
        let held = member.sample4(9.0).unwrap();
        assert!((held - spring.value_at(2.0)).abs() < 1e-12);
        assert_eq!(member.end_time(), 2.5);
    }

    #[test]
    fn transaction_stack_nests_and_fires_inner_first() {
        let mut stack = TransactionStack4::new();
        assert!(stack.commit(&mut layer()).is_err());
        stack.begin(None);
        assert_eq!(stack.current_duration(), Some(0.25));
        stack.add_completion("outer-a").unwrap();
        stack.begin(Some(1.0));
        assert_eq!(stack.current_duration(), Some(1.0));
        stack.add_completion("inner-a").unwrap();
        stack.add_completion("inner-b").unwrap();
        stack.begin(None);
        // Inherits the parent's 1.0.
        assert_eq!(stack.current_duration(), Some(1.0));
        stack.add_completion("innermost").unwrap();
        assert_eq!(stack.depth(), 3);
        let fired = stack.commit(&mut layer()).unwrap();
        assert_eq!(fired, vec!["innermost".to_string()]);
        let fired = stack.commit(&mut layer()).unwrap();
        assert_eq!(fired, vec!["inner-a".to_string(), "inner-b".to_string()]);
        stack.add_completion("outer-b").unwrap();
        let fired = stack.commit(&mut layer()).unwrap();
        assert_eq!(fired, vec!["outer-a".to_string(), "outer-b".to_string()]);
        assert_eq!(
            stack.fired_completions(),
            ["innermost", "inner-a", "inner-b", "outer-a", "outer-b"]
        );
        assert_eq!(stack.depth(), 0);
    }

    #[test]
    fn transaction_disable_actions_counts_instant_applies() {
        let mut stack = TransactionStack4::new();
        stack.begin(None);
        assert!(stack.add_animation(basic(0.0, 1.0, 1.0)).unwrap());
        stack.set_disable_actions(true).unwrap();
        assert!(!stack.add_animation(basic(0.0, 0.5, 1.0)).unwrap());
        assert_eq!(stack.instant_applies(), 1);
        let mut layer = layer();
        stack.commit(&mut layer).unwrap();
        // Only the queued animation applied (end value 1.0).
        assert_eq!(layer.opacity, 1.0);
        assert!(stack.add_animation(basic(0.0, 1.0, 1.0)).is_err());
    }

    #[test]
    fn masked_render_gates_by_mask_alpha() {
        let mut ctx = CGContext::new(8, 4).unwrap();
        ctx.clear(CGColor::white());
        let mut layer = CALayer::new(LayerId(1), "masked", CGRect::new(0.0, 0.0, 8.0, 4.0));
        layer.background_color = Some(CGColor::red());
        // Mask covers the left half only.
        let mut mask = CALayer::new(LayerId(2), "mask", CGRect::new(0.0, 0.0, 4.0, 4.0));
        mask.background_color = Some(CGColor::black());
        layer.set_mask(Some(mask));
        let painted = render_layer_masked4(&mut ctx, &layer).unwrap();
        assert_eq!(painted, 16);
        assert_eq!(ctx.pixel(1, 1), Some([255, 0, 0, 255]));
        assert_eq!(ctx.pixel(6, 1), Some([255, 255, 255, 255]));
    }

    #[test]
    fn unmasked_render_draws_tree_with_opacity() {
        let mut ctx = CGContext::new(8, 4).unwrap();
        ctx.clear(CGColor::white());
        let mut layer = CALayer::new(LayerId(1), "root", CGRect::new(0.0, 0.0, 8.0, 4.0));
        layer.background_color = Some(CGColor::blue());
        let mut child = CALayer::new(LayerId(2), "child", CGRect::new(2.0, 1.0, 2.0, 2.0));
        child.background_color = Some(CGColor::red());
        child.set_opacity(0.5);
        layer.add_sublayer(child);
        let painted = render_layer_masked4(&mut ctx, &layer).unwrap();
        assert_eq!(painted, 32);
        // Child pixel: red at 0.5 over blue = (128, 0, 128).
        let px = ctx.pixel(2, 1).unwrap();
        assert!((px[0] as i32 - 128).abs() <= 1, "r={}", px[0]);
        assert!((px[2] as i32 - 128).abs() <= 1, "b={}", px[2]);
        assert_eq!(ctx.pixel(0, 0), Some([0, 0, 255, 255]));
    }

    #[test]
    fn spring_overshoot_and_settle() {
        // Underdamped: zeta = 5 / (2*sqrt(100)) = 0.25.
        let spring = CASpringAnimation::new("opacity", 0.0, 1.0, 1.0, 100.0, 5.0, 0.0).unwrap();
        let (peak, peak_time) = SpringSampler4::overshoot4(&spring, 3.0).unwrap();
        assert!(peak > 1.0, "peak={peak}");
        assert!(peak_time > 0.0 && peak_time < 1.0, "t={peak_time}");
        assert!(SpringSampler4::target_crossings4(&spring, 3.0) >= 2);
        let settle = SpringSampler4::settle_time4(&spring, 0.01, 5.0).unwrap();
        assert!(settle > peak_time && settle < 5.0, "settle={settle}");
        // The value at settle stays within epsilon afterwards.
        assert!((spring.value_at(settle + 0.5) - 1.0).abs() <= 0.01);

        // Critically damped (damping = 2*sqrt(k*m) = 20): no
        // overshoot, exactly one approach, settles sooner.
        let critical = CASpringAnimation::new("opacity", 0.0, 1.0, 1.0, 100.0, 20.0, 0.0).unwrap();
        assert!(SpringSampler4::overshoot4(&critical, 3.0).is_none());
        let critical_settle = SpringSampler4::settle_time4(&critical, 0.01, 5.0).unwrap();
        assert!(critical_settle < settle);
    }
}
