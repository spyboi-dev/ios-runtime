//! Round 3 additions (Milestone 68): layers round 3 (a layer
//! tree with lookup, absolute frames, and preorder flattening),
//! animations round 3 (keyframe clips with loop modes and a
//! player), timing round 3 (cubic-bezier timing curves solved
//! by bisection, frame timestamps), and presentation round 3
//! (presented layer values at a time, frontmost hit testing).
//! Everything is computed in Rust on a caller-driven clock; no
//! GPU compositing happens here.

use crate::{CALayer, LayerId};
use coregraphics::{CGPoint, CGRect};

#[derive(Debug, Clone, PartialEq)]
pub enum Round3Error {
    InvalidClip(String),
    InvalidTiming(String),
}

pub type Round3Result<T> = Result<T, Round3Error>;

// ---------- layers round 3 ----------

/// A layer tree rooted at one layer. Sublayers nest through
/// `CALayer::sublayers`; later siblings draw on top.
#[derive(Debug, Clone)]
pub struct LayerTree {
    pub root: CALayer,
}

fn find_in<'a>(layer: &'a CALayer, id: LayerId) -> Option<&'a CALayer> {
    if layer.id == id {
        return Some(layer);
    }
    layer.sublayers.iter().find_map(|sub| find_in(sub, id))
}

fn find_in_mut<'a>(layer: &'a mut CALayer, id: LayerId) -> Option<&'a mut CALayer> {
    if layer.id == id {
        return Some(layer);
    }
    layer
        .sublayers
        .iter_mut()
        .find_map(|sub| find_in_mut(sub, id))
}

fn collect_ids(layer: &CALayer, out: &mut Vec<LayerId>) {
    out.push(layer.id);
    for sub in &layer.sublayers {
        collect_ids(sub, out);
    }
}

fn absolute_frame_in(layer: &CALayer, id: LayerId, origin: CGPoint) -> Option<CGRect> {
    let here = CGRect::new(
        origin.x + layer.frame.x(),
        origin.y + layer.frame.y(),
        layer.frame.width(),
        layer.frame.height(),
    );
    if layer.id == id {
        return Some(here);
    }
    let child_origin = CGPoint::new(here.x(), here.y());
    layer
        .sublayers
        .iter()
        .find_map(|sub| absolute_frame_in(sub, id, child_origin))
}

impl LayerTree {
    pub fn new(root: CALayer) -> Self {
        Self { root }
    }

    pub fn find(&self, id: LayerId) -> Option<&CALayer> {
        find_in(&self.root, id)
    }

    pub fn find_mut(&mut self, id: LayerId) -> Option<&mut CALayer> {
        find_in_mut(&mut self.root, id)
    }

    pub fn count(&self) -> usize {
        self.flatten_ids().len()
    }

    /// Every layer id in preorder (parent before children,
    /// siblings in order). Later ids draw on top of earlier
    /// ones.
    pub fn flatten_ids(&self) -> Vec<LayerId> {
        let mut out = Vec::new();
        collect_ids(&self.root, &mut out);
        out
    }

    /// The layer's frame in root coordinates: its own origin
    /// plus every ancestor's origin. `None` for an unknown id.
    pub fn absolute_frame(&self, id: LayerId) -> Option<CGRect> {
        absolute_frame_in(&self.root, id, CGPoint::new(0.0, 0.0))
    }

    /// Set a layer's hidden flag. Returns false for an unknown
    /// id.
    pub fn set_hidden(&mut self, id: LayerId, hidden: bool) -> bool {
        match self.find_mut(id) {
            Some(layer) => {
                layer.hidden = hidden;
                true
            }
            None => false,
        }
    }

    /// Set a layer's model opacity, clamped to 0..=1. Returns
    /// false for an unknown id.
    pub fn set_opacity(&mut self, id: LayerId, opacity: f32) -> bool {
        match self.find_mut(id) {
            Some(layer) => {
                layer.opacity = opacity.clamp(0.0, 1.0);
                true
            }
            None => false,
        }
    }
}

// ---------- animations round 3 ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopMode {
    Once,
    Loop,
    PingPong,
}

/// One animated scalar: keyframes of (time, value) with linear
/// interpolation between them. Times must start at 0 and
/// increase.
#[derive(Debug, Clone)]
pub struct AnimationClip {
    pub name: String,
    keyframes: Vec<(f32, f32)>,
    pub loop_mode: LoopMode,
}

impl AnimationClip {
    pub fn new(
        name: &str,
        keyframes: Vec<(f32, f32)>,
        loop_mode: LoopMode,
    ) -> Round3Result<Self> {
        if keyframes.is_empty() {
            return Err(Round3Error::InvalidClip(
                "a clip needs at least one keyframe".to_string(),
            ));
        }
        if keyframes[0].0 != 0.0 {
            return Err(Round3Error::InvalidClip(
                "the first keyframe must be at time 0".to_string(),
            ));
        }
        if keyframes.windows(2).any(|w| w[1].0 <= w[0].0) {
            return Err(Round3Error::InvalidClip(
                "keyframe times must increase".to_string(),
            ));
        }
        Ok(Self {
            name: name.to_string(),
            keyframes,
            loop_mode,
        })
    }

    pub fn duration(&self) -> f32 {
        self.keyframes.last().map(|k| k.0).unwrap_or(0.0)
    }

    fn local_time(&self, t: f32) -> f32 {
        let duration = self.duration();
        if duration <= 0.0 {
            return 0.0;
        }
        match self.loop_mode {
            LoopMode::Once => t.clamp(0.0, duration),
            LoopMode::Loop => t.rem_euclid(duration),
            LoopMode::PingPong => {
                let cycle = t.rem_euclid(duration * 2.0);
                if cycle <= duration {
                    cycle
                } else {
                    duration * 2.0 - cycle
                }
            }
        }
    }

    /// The clip's value at time `t`, after loop-mode mapping.
    pub fn sample(&self, t: f32) -> f32 {
        let local = self.local_time(t.max(0.0));
        let first = self.keyframes[0];
        if local <= first.0 {
            return first.1;
        }
        for pair in self.keyframes.windows(2) {
            let (t0, v0) = pair[0];
            let (t1, v1) = pair[1];
            if local <= t1 {
                let f = (local - t0) / (t1 - t0);
                return v0 + (v1 - v0) * f;
            }
        }
        self.keyframes.last().map(|k| k.1).unwrap_or(0.0)
    }
}

/// A set of clips on one caller-driven clock.
#[derive(Debug, Clone, Default)]
pub struct AnimationPlayer {
    clips: Vec<AnimationClip>,
    time: f32,
    playing: bool,
}

impl AnimationPlayer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_clip(&mut self, clip: AnimationClip) {
        self.clips.push(clip);
    }

    pub fn clip_count(&self) -> usize {
        self.clips.len()
    }

    pub fn time(&self) -> f32 {
        self.time
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn play(&mut self) {
        self.playing = true;
    }

    pub fn pause(&mut self) {
        self.playing = false;
    }

    /// Advance the clock by `dt` (only while playing) and sample
    /// every clip at the new time.
    pub fn advance(&mut self, dt: f32) -> Vec<(String, f32)> {
        if self.playing {
            self.time += dt.max(0.0);
        }
        self.sample_all()
    }

    pub fn sample_all(&self) -> Vec<(String, f32)> {
        self.clips
            .iter()
            .map(|clip| (clip.name.clone(), clip.sample(self.time)))
            .collect()
    }

    /// True when every clip is `Once` and the clock has reached
    /// each clip's duration. Looping clips never finish.
    pub fn is_finished(&self) -> bool {
        !self.clips.is_empty()
            && self
                .clips
                .iter()
                .all(|c| c.loop_mode == LoopMode::Once && self.time >= c.duration())
    }
}

// ---------- timing round 3 ----------

/// A cubic-bezier timing curve with control points (x1, y1) and
/// (x2, y2), endpoints (0, 0) and (1, 1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimingCurve {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
}

impl TimingCurve {
    pub fn new(x1: f32, y1: f32, x2: f32, y2: f32) -> Round3Result<Self> {
        if !(0.0..=1.0).contains(&x1) || !(0.0..=1.0).contains(&x2) {
            return Err(Round3Error::InvalidTiming(
                "control x values must lie in 0..=1".to_string(),
            ));
        }
        Ok(Self { x1, y1, x2, y2 })
    }

    pub fn linear() -> Self {
        Self {
            x1: 0.0,
            y1: 0.0,
            x2: 1.0,
            y2: 1.0,
        }
    }

    pub fn ease_in() -> Self {
        Self {
            x1: 0.42,
            y1: 0.0,
            x2: 1.0,
            y2: 1.0,
        }
    }

    pub fn ease_out() -> Self {
        Self {
            x1: 0.0,
            y1: 0.0,
            x2: 0.58,
            y2: 1.0,
        }
    }

    pub fn ease_in_out() -> Self {
        Self {
            x1: 0.42,
            y1: 0.0,
            x2: 0.58,
            y2: 1.0,
        }
    }

    fn bezier(p1: f32, p2: f32, t: f32) -> f32 {
        let u = 1.0 - t;
        3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t
    }

    /// The eased progress for input progress `x` (clamped to
    /// 0..=1). Solves the bezier parameter by bisection, then
    /// reads y.
    pub fn evaluate(&self, x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        if x == 0.0 || x == 1.0 {
            return x;
        }
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        let mut t = x;
        for _ in 0..32 {
            t = (lo + hi) / 2.0;
            let bx = Self::bezier(self.x1, self.x2, t);
            if bx < x {
                lo = t;
            } else {
                hi = t;
            }
        }
        Self::bezier(self.y1, self.y2, t)
    }
}

/// Frame timestamps from 0 to `duration` inclusive at `fps`.
pub fn frame_timestamps(duration: f32, fps: f32) -> Round3Result<Vec<f32>> {
    if fps <= 0.0 {
        return Err(Round3Error::InvalidTiming(
            "fps must be positive".to_string(),
        ));
    }
    if duration < 0.0 {
        return Err(Round3Error::InvalidTiming(
            "duration must not be negative".to_string(),
        ));
    }
    let frames = (duration * fps).floor() as usize;
    Ok((0..=frames).map(|i| i as f32 / fps).collect())
}

/// Round `t` to the nearest frame time at `fps`.
pub fn snap_to_frame(t: f32, fps: f32) -> f32 {
    if fps <= 0.0 {
        return t;
    }
    (t * fps).round() / fps
}

// ---------- presentation round 3 ----------

/// One layer's presented state at a moment in time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PresentedLayer {
    pub id: LayerId,
    pub frame: CGRect,
    pub opacity: f32,
    pub hidden: bool,
}

/// An opacity animation bound to one layer.
#[derive(Debug, Clone)]
pub struct OpacityAnimation {
    pub layer_id: LayerId,
    pub clip: AnimationClip,
}

/// Present the whole tree at time `t`: each layer's absolute
/// frame, and its opacity multiplied by any opacity animation
/// bound to it (clamped to 0..=1). Order is preorder, so later
/// entries draw on top.
pub fn present_tree(
    tree: &LayerTree,
    animations: &[OpacityAnimation],
    t: f32,
) -> Vec<PresentedLayer> {
    tree.flatten_ids()
        .into_iter()
        .filter_map(|id| {
            let layer = tree.find(id)?;
            let frame = tree.absolute_frame(id)?;
            let mut opacity = layer.opacity;
            if let Some(anim) = animations.iter().find(|a| a.layer_id == id) {
                opacity *= anim.clip.sample(t);
            }
            Some(PresentedLayer {
                id,
                frame,
                opacity: opacity.clamp(0.0, 1.0),
                hidden: layer.hidden,
            })
        })
        .collect()
}

/// The frontmost presented layer containing `point`: the last
/// matching entry in presentation order that is not hidden and
/// has visible opacity.
pub fn hit_test_presented(presented: &[PresentedLayer], point: CGPoint) -> Option<LayerId> {
    presented
        .iter()
        .rev()
        .find(|p| {
            !p.hidden
                && p.opacity > 0.01
                && point.x >= p.frame.x()
                && point.x < p.frame.max_x()
                && point.y >= p.frame.y()
                && point.y < p.frame.max_y()
        })
        .map(|p| p.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(id: u32, x: f32, y: f32, w: f32, h: f32) -> CALayer {
        CALayer::new(LayerId(id), "layer", CGRect::new(x, y, w, h))
    }

    fn sample_tree() -> LayerTree {
        let mut root = layer(1, 0.0, 0.0, 200.0, 200.0);
        let mut child = layer(2, 10.0, 20.0, 50.0, 50.0);
        child.sublayers.push(layer(3, 5.0, 5.0, 10.0, 10.0));
        root.sublayers.push(child);
        root.sublayers.push(layer(4, 100.0, 100.0, 50.0, 50.0));
        LayerTree::new(root)
    }

    #[test]
    fn tree_lookup_flatten_and_absolute_frames() {
        let tree = sample_tree();
        assert_eq!(tree.count(), 4);
        assert_eq!(
            tree.flatten_ids(),
            vec![LayerId(1), LayerId(2), LayerId(3), LayerId(4)]
        );
        assert!(tree.find(LayerId(3)).is_some());
        assert!(tree.find(LayerId(9)).is_none());
        let f = tree.absolute_frame(LayerId(3)).unwrap();
        assert_eq!((f.x(), f.y(), f.width(), f.height()), (15.0, 25.0, 10.0, 10.0));
        assert!(tree.absolute_frame(LayerId(9)).is_none());
    }

    #[test]
    fn tree_mutations_report_unknown_ids() {
        let mut tree = sample_tree();
        assert!(tree.set_hidden(LayerId(4), true));
        assert!(tree.find(LayerId(4)).unwrap().hidden);
        assert!(!tree.set_hidden(LayerId(9), true));
        assert!(tree.set_opacity(LayerId(2), 1.5));
        assert_eq!(tree.find(LayerId(2)).unwrap().opacity, 1.0);
    }

    #[test]
    fn clip_sampling_and_loop_modes() {
        let clip = AnimationClip::new(
            "fade",
            vec![(0.0, 0.0), (1.0, 10.0), (2.0, 0.0)],
            LoopMode::Once,
        )
        .unwrap();
        assert_eq!(clip.sample(0.5), 5.0);
        assert_eq!(clip.sample(1.5), 5.0);
        assert_eq!(clip.sample(99.0), 0.0);

        let looping = AnimationClip::new(
            "spin",
            vec![(0.0, 0.0), (2.0, 10.0)],
            LoopMode::Loop,
        )
        .unwrap();
        assert_eq!(looping.sample(3.0), 5.0);
        assert_eq!(looping.sample(4.0), 0.0);

        let ping = AnimationClip::new(
            "bob",
            vec![(0.0, 0.0), (2.0, 10.0)],
            LoopMode::PingPong,
        )
        .unwrap();
        assert_eq!(ping.sample(3.0), 5.0);
        assert_eq!(ping.sample(4.0), 0.0);
        assert_eq!(ping.sample(5.0), 5.0);

        assert!(AnimationClip::new("bad", vec![(1.0, 0.0)], LoopMode::Once).is_err());
        assert!(AnimationClip::new("bad", vec![], LoopMode::Once).is_err());
    }

    #[test]
    fn player_advances_and_finishes() {
        let mut player = AnimationPlayer::new();
        player.add_clip(
            AnimationClip::new("a", vec![(0.0, 0.0), (2.0, 4.0)], LoopMode::Once).unwrap(),
        );
        // Paused: advance does not move the clock.
        let values = player.advance(1.0);
        assert_eq!(values, vec![("a".to_string(), 0.0)]);
        player.play();
        let values = player.advance(1.0);
        assert_eq!(values, vec![("a".to_string(), 2.0)]);
        assert!(!player.is_finished());
        player.advance(1.0);
        assert!(player.is_finished());
    }

    #[test]
    fn timing_curves_hit_endpoints_and_midpoints() {
        let linear = TimingCurve::linear();
        assert_eq!(linear.evaluate(0.0), 0.0);
        assert_eq!(linear.evaluate(1.0), 1.0);
        assert!((linear.evaluate(0.3) - 0.3).abs() < 0.001);

        let in_out = TimingCurve::ease_in_out();
        assert!((in_out.evaluate(0.5) - 0.5).abs() < 0.001);

        // Ease-in lags, ease-out leads, at the midpoint.
        assert!(TimingCurve::ease_in().evaluate(0.5) < 0.5);
        assert!(TimingCurve::ease_out().evaluate(0.5) > 0.5);
        assert!(TimingCurve::new(1.5, 0.0, 0.5, 1.0).is_err());
    }

    #[test]
    fn frame_timestamps_and_snapping() {
        let stamps = frame_timestamps(1.0, 4.0).unwrap();
        assert_eq!(stamps, vec![0.0, 0.25, 0.5, 0.75, 1.0]);
        assert!(frame_timestamps(1.0, 0.0).is_err());
        assert_eq!(snap_to_frame(0.3, 4.0), 0.25);
        assert_eq!(snap_to_frame(0.4, 4.0), 0.5);
    }

    #[test]
    fn presentation_applies_opacity_and_hit_tests_frontmost() {
        let tree = sample_tree();
        let anims = vec![OpacityAnimation {
            layer_id: LayerId(4),
            clip: AnimationClip::new("fade4", vec![(0.0, 1.0), (1.0, 0.0)], LoopMode::Once)
                .unwrap(),
        }];
        let presented = present_tree(&tree, &anims, 0.5);
        assert_eq!(presented.len(), 4);
        let four = presented.iter().find(|p| p.id == LayerId(4)).unwrap();
        assert_eq!(four.opacity, 0.5);
        // Point inside layer 3 (15..25, 25..35) also inside 2 and 1:
        // frontmost is 3.
        assert_eq!(
            hit_test_presented(&presented, CGPoint::new(20.0, 30.0)),
            Some(LayerId(3))
        );
        // Point inside layer 4 only.
        assert_eq!(
            hit_test_presented(&presented, CGPoint::new(120.0, 120.0)),
            Some(LayerId(4))
        );
        // Outside everything.
        assert_eq!(hit_test_presented(&presented, CGPoint::new(500.0, 500.0)), None);
        // At t=1 layer 4 is fully transparent, so the root wins.
        let presented = present_tree(&tree, &anims, 1.0);
        assert_eq!(
            hit_test_presented(&presented, CGPoint::new(120.0, 120.0)),
            Some(LayerId(1))
        );
    }
}
