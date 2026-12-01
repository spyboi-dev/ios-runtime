//! CoreAnimation round 2: players and drivers over the round-1
//! animation types.
//!
//! Everything here runs on a caller-driven clock: a keyframe
//! player repeats and reverses a `CAKeyframeAnimation`, a spring
//! sequence runs springs back to back, a timeline applies
//! scheduled group members to one layer, a metal presenter paces
//! drawables through `CAMetalLayer`, a tile cache caps what
//! `CATiledLayer` keeps drawn, an emitter burst fires particles
//! at once, a group sequencer chains groups, an interactive
//! transition drives a layer from a progress value, a replicator
//! animator steps instance transforms, a gradient animator moves
//! between two gradients, and a scroll pager snaps a
//! `CAScrollLayer` to pages.

use super::emitter::CAEmitterLayer;
use super::gradient::CAGradientLayer;
use super::group::{CAAnimationGroup, GroupAnimation};
use super::keyframe::CAKeyframeAnimation;
use super::metal_layer::CAMetalLayer;
use super::replicator::CAReplicatorLayer;
use super::scroll::CAScrollLayer;
use super::spring::CASpringAnimation;
use super::tiled::CATiledLayer;
use super::transition::CATransition;
use super::{AnimationError, CALayer};
use coregraphics::{CGColor, CGPoint, CGRect};
use metal_compat::{MTLDevice, MTLTexture};

// ------------------------------------------------------------ keyframe player

/// Plays a `CAKeyframeAnimation` with repeat, autoreverse, and
/// speed. Time is seconds since the player started; the caller
/// advances it.
#[derive(Debug, Clone)]
pub struct KeyframePlayer {
    pub animation: CAKeyframeAnimation,
    /// Extra repeats after the first play; 0 plays once.
    pub repeat_count: u32,
    pub autoreverses: bool,
    pub speed: f64,
}

impl KeyframePlayer {
    pub fn new(animation: CAKeyframeAnimation) -> Self {
        Self {
            animation,
            repeat_count: 0,
            autoreverses: false,
            speed: 1.0,
        }
    }

    pub fn with_repeat(mut self, repeat_count: u32) -> Self {
        self.repeat_count = repeat_count;
        self
    }

    pub fn with_autoreverses(mut self, autoreverses: bool) -> Self {
        self.autoreverses = autoreverses;
        self
    }

    pub fn with_speed(mut self, speed: f64) -> Self {
        self.speed = if speed > 0.0 { speed } else { 1.0 };
        self
    }

    /// Total play time including repeats.
    pub fn total_duration(&self) -> f64 {
        self.animation.duration * (self.repeat_count as f64 + 1.0)
    }

    /// Value at elapsed seconds. After the last cycle the value
    /// holds at the end (or the start, when the last cycle runs
    /// in reverse).
    pub fn value_at(&self, elapsed: f64) -> f64 {
        let scaled = (elapsed * self.speed).max(0.0);
        let cycle = self.animation.duration;
        let cycles = self.repeat_count as f64 + 1.0;
        let total = cycle * cycles;
        let clamped = scaled.min(total);
        let mut index = (clamped / cycle).floor() as u32;
        if index >= cycles as u32 {
            index = cycles as u32 - 1;
        }
        let mut local = (clamped - index as f64 * cycle) / cycle;
        if local >= 1.0 {
            local = 1.0;
        }
        if self.autoreverses && index % 2 == 1 {
            local = 1.0 - local;
        }
        self.animation.value_at(local)
    }

    /// Apply the player to a layer at elapsed seconds.
    pub fn apply_to(&self, layer: &mut CALayer, elapsed: f64) {
        let _ = self.animation.apply_to(layer, {
            let scaled = (elapsed * self.speed).max(0.0);
            let cycle = self.animation.duration;
            let cycles = self.repeat_count as f64 + 1.0;
            let total = cycle * cycles;
            let clamped = scaled.min(total);
            let mut index = (clamped / cycle).floor() as u32;
            if index >= cycles as u32 {
                index = cycles as u32 - 1;
            }
            let mut local = (clamped - index as f64 * cycle) / cycle;
            if local >= 1.0 {
                local = 1.0;
            }
            if self.autoreverses && index % 2 == 1 {
                local = 1.0 - local;
            }
            local
        });
    }
}

// ------------------------------------------------------------ spring sequence

/// Springs run back to back: each spring starts when the previous
/// one's nominal duration ends. The value at time `t` comes from
/// the spring active at `t`; past the last spring the value holds
/// at the last spring's end value.
#[derive(Debug, Clone)]
pub struct SpringSequence {
    pub springs: Vec<CASpringAnimation>,
}

impl SpringSequence {
    pub fn new(springs: Vec<CASpringAnimation>) -> Self {
        Self { springs }
    }

    pub fn total_duration(&self) -> f64 {
        self.springs.iter().map(|s| s.duration).sum()
    }

    pub fn value_at(&self, t: f64) -> f64 {
        if self.springs.is_empty() {
            return 0.0;
        }
        let mut start = 0.0;
        for spring in &self.springs {
            let end = start + spring.duration;
            if t < end {
                return spring.value_at(t - start);
            }
            start = end;
        }
        self.springs.last().unwrap().to_value
    }

    pub fn apply_to(&self, layer: &mut CALayer, t: f64) {
        if self.springs.is_empty() {
            return;
        }
        let mut start = 0.0;
        for spring in &self.springs {
            let end = start + spring.duration;
            if t < end {
                spring.apply_to(layer, t - start);
                return;
            }
            start = end;
        }
        self.springs.last().unwrap().apply_to(layer, start);
    }
}

// ------------------------------------------------------------ timeline

/// One scheduled animation on a layer.
#[derive(Debug, Clone)]
pub struct TimelineEntry {
    pub start: f64,
    pub animation: GroupAnimation,
}

/// A timeline applies scheduled group members to one layer as
/// caller-driven time advances. Each entry starts at its own
/// offset and runs on its own clock.
#[derive(Debug, Clone, Default)]
pub struct AnimationTimeline {
    pub entries: Vec<TimelineEntry>,
    pub time: f64,
    pub finished: usize,
}

impl AnimationTimeline {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, start: f64, animation: GroupAnimation) {
        self.entries.push(TimelineEntry { start, animation });
    }

    /// Advance by `dt` seconds and apply every active entry to
    /// the layer. Returns the number of entries that finished
    /// during this step.
    pub fn step(&mut self, layer: &mut CALayer, dt: f64) -> usize {
        self.time += dt;
        let mut finished_now = 0;
        for entry in &self.entries {
            let local = self.time - entry.start;
            if local < 0.0 {
                continue;
            }
            let duration = entry.animation.duration();
            if local >= duration {
                if local - dt < duration {
                    finished_now += 1;
                }
                entry.animation.apply_to(layer, duration);
            } else {
                entry.animation.apply_to(layer, local);
            }
        }
        self.finished += finished_now;
        finished_now
    }
}

// ------------------------------------------------------------ metal presenter

/// Paces drawables through a `CAMetalLayer`: each frame takes the
/// next drawable from the device and presents it. Presenting an
/// id twice counts as dropped, the way a real compositor drops a
/// re-presented frame. Timestamps are caller-driven seconds.
#[derive(Debug)]
pub struct MetalPresenter {
    pub layer: CAMetalLayer,
    pub device: MTLDevice,
    pub presented: usize,
    pub dropped: usize,
    present_times: Vec<f64>,
}

impl MetalPresenter {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            layer: CAMetalLayer::new(width, height),
            device: MTLDevice::default_device(),
            presented: 0,
            dropped: 0,
            present_times: Vec::new(),
        }
    }

    /// Render one frame: take a drawable and present it at `now`.
    /// Returns the drawable id.
    pub fn next_frame(&mut self, now: f64) -> Result<u32, metal_compat::MetalError> {
        let texture: MTLTexture = self.layer.next_drawable(&self.device)?;
        let id = texture.id;
        self.layer.present(id);
        self.presented += 1;
        self.present_times.push(now);
        Ok(id)
    }

    /// Present an id the caller already holds. A repeat present
    /// of the same id is dropped and counted.
    pub fn present(&mut self, id: u32, now: f64) -> bool {
        if self.layer.presented_frames().contains(&id) {
            self.dropped += 1;
            return false;
        }
        self.layer.present(id);
        self.presented += 1;
        self.present_times.push(now);
        true
    }

    /// Frames presented in the last second before `now`.
    pub fn frames_in_last_second(&self, now: f64) -> usize {
        self.present_times
            .iter()
            .filter(|t| **t >= now - 1.0 && **t <= now)
            .count()
    }
}

// ------------------------------------------------------------ tile cache

/// A capacity-limited cache over `CATiledLayer`: drawing a tile
/// records it, and drawing past capacity evicts the oldest drawn
/// tile first.
#[derive(Debug)]
pub struct TileCache {
    pub layer: CATiledLayer,
    pub capacity: usize,
    drawn_order: Vec<(u32, i32, i32)>,
    pub evictions: usize,
}

impl TileCache {
    pub fn new(tile_width: f64, tile_height: f64, capacity: usize) -> Self {
        Self {
            layer: CATiledLayer::new(tile_width, tile_height),
            capacity: capacity.max(1),
            drawn_order: Vec::new(),
            evictions: 0,
        }
    }

    /// Draw a tile; returns true when the tile was newly drawn.
    pub fn draw(&mut self, level: u32, x: i32, y: i32) -> bool {
        if self.layer.has_tile(level, x, y) {
            return false;
        }
        self.layer.draw_tile(level, x, y);
        self.drawn_order.push((level, x, y));
        while self.drawn_order.len() > self.capacity {
            self.drawn_order.remove(0);
            self.evictions += 1;
        }
        true
    }

    pub fn cached_count(&self) -> usize {
        self.drawn_order.len()
    }

    pub fn cached_tiles(&self) -> &[(u32, i32, i32)] {
        &self.drawn_order
    }
}

// ------------------------------------------------------------ emitter burst

/// Fires a burst of particles from every cell at once: each cell
/// spawns at a burst rate for one short step, then returns to its
/// configured rate.
#[derive(Debug)]
pub struct EmitterBurst;

impl EmitterBurst {
    /// Spawn `count` particles per cell over `dt` seconds.
    /// Returns the total live particle count after the burst.
    pub fn fire(layer: &mut CAEmitterLayer, count: usize, dt: f64) -> usize {
        let dt = if dt > 0.0 { dt } else { 0.016 };
        let mut saved: Vec<f64> = Vec::new();
        for cell in layer.cells.iter_mut() {
            saved.push(cell.birth_rate);
            cell.birth_rate = count as f64 / dt;
        }
        layer.advance(dt);
        for (cell, rate) in layer.cells.iter_mut().zip(saved) {
            cell.birth_rate = rate;
        }
        layer.particle_count()
    }
}

// ------------------------------------------------------------ group sequencer

/// Chains animation groups: each group starts when the previous
/// one ends. The value at time `t` comes from the group active
/// at `t`; past the last group the final values hold.
#[derive(Debug, Clone, Default)]
pub struct GroupSequencer {
    pub groups: Vec<CAAnimationGroup>,
}

impl GroupSequencer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, group: CAAnimationGroup) {
        self.groups.push(group);
    }

    pub fn total_duration(&self) -> f64 {
        self.groups.iter().map(|g| g.duration()).sum()
    }

    pub fn apply_to(&self, layer: &mut CALayer, t: f64) {
        let mut start = 0.0;
        for group in &self.groups {
            let end = start + group.duration();
            if t < end {
                group.apply_to(layer, t - start);
                return;
            }
            start = end;
        }
        if let Some(last) = self.groups.last() {
            last.apply_to(layer, last.duration());
        }
    }
}

// ------------------------------------------------------------ interactive transition

/// Drives a layer from a progress value in [0, 1], the way an
/// interactive transition scrubbed by a gesture does. The layer
/// fades from `from_opacity` to `to_opacity` as progress moves.
#[derive(Debug, Clone)]
pub struct InteractiveTransition {
    pub transition: CATransition,
    pub from_opacity: f32,
    pub to_opacity: f32,
    pub progress: f64,
}

impl InteractiveTransition {
    pub fn new(transition: CATransition, from_opacity: f32, to_opacity: f32) -> Self {
        Self {
            transition,
            from_opacity,
            to_opacity,
            progress: 0.0,
        }
    }

    pub fn set_progress(&mut self, progress: f64) {
        self.progress = progress.clamp(0.0, 1.0);
    }

    pub fn finish(&mut self) {
        self.progress = 1.0;
    }

    pub fn cancel(&mut self) {
        self.progress = 0.0;
    }

    pub fn apply_to(&self, layer: &mut CALayer) {
        let p = self.progress as f32;
        layer.opacity = self.from_opacity + (self.to_opacity - self.from_opacity) * p;
    }

    /// The transition's own progress curve at the current progress.
    pub fn transition_progress(&self) -> f64 {
        self.transition.progress_at(self.progress)
    }
}

// ------------------------------------------------------------ replicator animator

/// Steps a replicator's instance transform: each instance is the
/// source frame translated by a per-instance offset that grows
/// with the step count, and delayed by `instance_delay` per copy.
#[derive(Debug, Clone)]
pub struct ReplicatorAnimator {
    pub layer: CAReplicatorLayer,
    pub step_x: f32,
    pub step_y: f32,
}

impl ReplicatorAnimator {
    pub fn new(layer: CAReplicatorLayer, step_x: f32, step_y: f32) -> Self {
        Self {
            layer,
            step_x,
            step_y,
        }
    }

    /// Frame of instance `i` after `steps` animation steps.
    pub fn instance_frame(&self, i: usize, steps: u32) -> Option<CGRect> {
        if i >= self.layer.instance_count {
            return None;
        }
        let base = self.layer.layer.frame;
        let shift = steps as f32;
        Some(CGRect::new(
            base.x() + (self.step_x * i as f32) + shift,
            base.y() + self.step_y * i as f32,
            base.width(),
            base.height(),
        ))
    }

    /// Delay before instance `i` starts, in seconds.
    pub fn instance_delay(&self, i: usize) -> f64 {
        self.layer.instance_delay * i as f64
    }

    pub fn set_instance_count(&mut self, count: usize) -> Result<(), AnimationError> {
        self.layer.set_instance_count(count)
    }
}

// ------------------------------------------------------------ gradient animator

/// Moves a gradient between two color sets over a duration.
/// Stops stay evenly spaced; colors interpolate channel by channel.
#[derive(Debug, Clone)]
pub struct GradientAnimator {
    pub layer: CAGradientLayer,
    pub from: Vec<CGColor>,
    pub to: Vec<CGColor>,
    pub duration: f64,
}

impl GradientAnimator {
    pub fn new(layer: CAGradientLayer, to: Vec<CGColor>, duration: f64) -> Self {
        let from = layer.colors.clone();
        Self {
            layer,
            from,
            to,
            duration: if duration > 0.0 { duration } else { 1.0 },
        }
    }

    /// Apply the interpolation at elapsed seconds and return the
    /// layer's mid-gradient color.
    pub fn apply_at(&mut self, elapsed: f64) -> Option<CGColor> {
        let p = (elapsed / self.duration).clamp(0.0, 1.0) as f32;
        let n = self.from.len().min(self.to.len());
        let mut colors = Vec::with_capacity(n);
        for i in 0..n {
            let a = self.from[i];
            let b = self.to[i];
            colors.push(CGColor::new(
                a.r + (b.r - a.r) * p,
                a.g + (b.g - a.g) * p,
                a.b + (b.b - a.b) * p,
                a.a + (b.a - a.a) * p,
            ));
        }
        self.layer.colors = colors;
        self.layer.color_at(0.5)
    }
}

// ------------------------------------------------------------ scroll pager

/// Snaps a scroll layer to pages: one page is one viewport tall
/// (vertical) or wide (horizontal). The current page is the
/// nearest page to the offset.
#[derive(Debug, Clone)]
pub struct ScrollPager {
    pub layer: CAScrollLayer,
    pub vertical: bool,
}

impl ScrollPager {
    pub fn new(layer: CAScrollLayer, vertical: bool) -> Self {
        Self { layer, vertical }
    }

    pub fn page_count(&self) -> usize {
        if self.vertical {
            (self.layer.content_size.1 / self.layer.viewport_size.1).ceil() as usize
        } else {
            (self.layer.content_size.0 / self.layer.viewport_size.0).ceil() as usize
        }
    }

    pub fn current_page(&self) -> usize {
        let (offset, size) = if self.vertical {
            (
                self.layer.scroll_offset.y,
                self.layer.viewport_size.1,
            )
        } else {
            (
                self.layer.scroll_offset.x,
                self.layer.viewport_size.0,
            )
        };
        (offset / size).round() as usize
    }

    /// Scroll to page `page`, clamped to the last page.
    pub fn snap_to_page(&mut self, page: usize) {
        let last = self.page_count().saturating_sub(1);
        let page = page.min(last);
        if self.vertical {
            let y = page as f32 * self.layer.viewport_size.1;
            self.layer
                .scroll_to(CGPoint::new(self.layer.scroll_offset.x, y));
        } else {
            let x = page as f32 * self.layer.viewport_size.0;
            self.layer
                .scroll_to(CGPoint::new(x, self.layer.scroll_offset.y));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use coregraphics::{CGColor, CGRect};
    use super::super::{CABasicAnimation, CALayer, LayerId};

    fn layer() -> CALayer {
        CALayer::new(LayerId(1), "test", CGRect::new(0.0, 0.0, 100.0, 100.0))
    }

    #[test]
    fn keyframe_player_repeats_and_reverses() {
        let anim = CAKeyframeAnimation::new("opacity", vec![0.0, 1.0], 2.0).unwrap();
        let player = KeyframePlayer::new(anim)
            .with_repeat(1)
            .with_autoreverses(true);
        assert_eq!(player.total_duration(), 4.0);
        assert!((player.value_at(0.0) - 0.0).abs() < 1e-9);
        assert!((player.value_at(1.0) - 0.5).abs() < 1e-9);
        assert!((player.value_at(2.0) - 1.0).abs() < 1e-9);
        // Second cycle runs in reverse: halfway back to 0.5.
        assert!((player.value_at(3.0) - 0.5).abs() < 1e-9);
        assert!((player.value_at(4.0) - 0.0).abs() < 1e-9);
        // Past the end the value holds.
        assert!((player.value_at(9.0) - 0.0).abs() < 1e-9);
    }

    #[test]
    fn spring_sequence_runs_springs_back_to_back() {
        let a = CASpringAnimation::new("opacity", 0.0, 1.0, 1.0, 100.0, 10.0, 0.0)
            .unwrap()
            .with_duration(1.0)
            .unwrap();
        let b = CASpringAnimation::new("opacity", 1.0, 0.0, 1.0, 100.0, 10.0, 0.0)
            .unwrap()
            .with_duration(1.0)
            .unwrap();
        let seq = SpringSequence::new(vec![a, b]);
        assert_eq!(seq.total_duration(), 2.0);
        assert!((seq.value_at(0.0) - 0.0).abs() < 1e-9);
        // Second spring starts at 1.0.
        assert!((seq.value_at(1.0) - 1.0).abs() < 1e-9);
        assert!((seq.value_at(2.0) - 0.0).abs() < 1e-9);
    }

    #[test]
    fn timeline_applies_scheduled_entries() {
        let mut timeline = AnimationTimeline::new();
        let basic = CABasicAnimation::new("opacity", 0.0, 1.0, 1.0).unwrap();
        timeline.add(0.0, GroupAnimation::Basic(basic));
        let key = CAKeyframeAnimation::new("cornerRadius", vec![0.0, 8.0], 1.0).unwrap();
        timeline.add(1.0, GroupAnimation::Keyframe(key));
        let mut l = layer();
        timeline.step(&mut l, 0.5);
        assert!((l.opacity - 0.5).abs() < 1e-6);
        let finished = timeline.step(&mut l, 1.0);
        assert_eq!(finished, 1);
        assert!((l.opacity - 1.0).abs() < 1e-6);
        timeline.step(&mut l, 1.0);
        assert!((l.corner_radius - 8.0).abs() < 1e-6);
        assert_eq!(timeline.finished, 2);
    }

    #[test]
    fn metal_presenter_paces_frames_and_drops_repeats() {
        let mut presenter = MetalPresenter::new(64, 64);
        let first = presenter.next_frame(0.0).unwrap();
        let second = presenter.next_frame(0.5).unwrap();
        assert_ne!(first, second);
        assert_eq!(presenter.presented, 2);
        assert!(!presenter.present(first, 0.6));
        assert_eq!(presenter.dropped, 1);
        assert_eq!(presenter.frames_in_last_second(0.6), 2);
        assert_eq!(presenter.frames_in_last_second(1.5), 1);
    }

    #[test]
    fn tile_cache_evicts_oldest_first() {
        let mut cache = TileCache::new(64.0, 64.0, 2);
        assert!(cache.draw(0, 0, 0));
        assert!(cache.draw(0, 1, 0));
        assert!(!cache.draw(0, 0, 0));
        assert!(cache.draw(0, 2, 0));
        assert_eq!(cache.evictions, 1);
        assert_eq!(cache.cached_count(), 2);
        assert_eq!(cache.cached_tiles(), &[(0, 1, 0), (0, 2, 0)]);
    }

    #[test]
    fn emitter_burst_fires_all_cells_at_once() {
        use super::super::emitter::{CAEmitterCell, CAEmitterLayer};
        let mut emitter_layer = CAEmitterLayer::new();
        emitter_layer.add_cell(CAEmitterCell::new("spark", 0.0, 1.0, 10.0));
        emitter_layer.add_cell(CAEmitterCell::new("smoke", 0.0, 1.0, 5.0));
        let live = EmitterBurst::fire(&mut emitter_layer, 21, 0.1);
        assert_eq!(live, 42);
        assert_eq!(emitter_layer.cells[0].birth_rate, 0.0);
    }

    #[test]
    fn group_sequencer_chains_groups() {
        let mut g1 = CAAnimationGroup::new();
        g1.add(GroupAnimation::Basic(
            CABasicAnimation::new("opacity", 0.0, 1.0, 1.0).unwrap(),
        ));
        let mut g2 = CAAnimationGroup::new();
        g2.add(GroupAnimation::Basic(
            CABasicAnimation::new("opacity", 1.0, 0.0, 1.0).unwrap(),
        ));
        let mut seq = GroupSequencer::new();
        seq.add(g1);
        seq.add(g2);
        assert_eq!(seq.total_duration(), 2.0);
        let mut l = layer();
        seq.apply_to(&mut l, 0.5);
        assert!((l.opacity - 0.5).abs() < 1e-6);
        seq.apply_to(&mut l, 1.5);
        assert!((l.opacity - 0.5).abs() < 1e-6);
        seq.apply_to(&mut l, 5.0);
        assert!((l.opacity - 0.0).abs() < 1e-6);
    }

    #[test]
    fn interactive_transition_scrubs_opacity() {
        use super::super::transition::{CATransition, TransitionType};
        let transition = CATransition::new(TransitionType::Fade, 0.5).unwrap();
        let mut driver = InteractiveTransition::new(transition, 1.0, 0.0);
        let mut l = layer();
        driver.set_progress(0.5);
        driver.apply_to(&mut l);
        assert!((l.opacity - 0.5).abs() < 1e-6);
        driver.finish();
        driver.apply_to(&mut l);
        assert!((l.opacity - 0.0).abs() < 1e-6);
        driver.cancel();
        driver.apply_to(&mut l);
        assert!((l.opacity - 1.0).abs() < 1e-6);
    }

    #[test]
    fn replicator_animator_steps_instances() {
        let source = layer();
        let mut rep = CAReplicatorLayer::new(source);
        rep.set_instance_count(3).unwrap();
        rep.instance_delay = 0.25;
        let animator = ReplicatorAnimator::new(rep, 10.0, 0.0);
        let frame = animator.instance_frame(2, 1).unwrap();
        assert!((frame.x() - 21.0).abs() < 1e-6);
        assert!((animator.instance_delay(2) - 0.5).abs() < 1e-9);
        assert!(animator.instance_frame(3, 0).is_none());
    }

    #[test]
    fn gradient_animator_interpolates_colors() {
        let from = vec![CGColor::new(0.0, 0.0, 0.0, 1.0), CGColor::new(1.0, 1.0, 1.0, 1.0)];
        let to = vec![CGColor::new(1.0, 0.0, 0.0, 1.0), CGColor::new(0.0, 0.0, 1.0, 1.0)];
        let layer = CAGradientLayer::new(from);
        let mut animator = GradientAnimator::new(layer, to, 2.0);
        let mid = animator.apply_at(1.0).unwrap();
        // Halfway: colors are (0.5,0,0) and (0.5,0.5,1); the
        // mid-gradient sample averages them.
        assert!((mid.r - 0.5).abs() < 1e-6);
        assert!((mid.g - 0.25).abs() < 1e-6);
        assert!((mid.b - 0.5).abs() < 1e-6);
        let end = animator.apply_at(2.0).unwrap();
        assert!((end.r - 0.5).abs() < 1e-6);
        assert!((end.b - 0.5).abs() < 1e-6);
    }

    #[test]
    fn scroll_pager_snaps_to_pages() {
        let scroll = CAScrollLayer::new((100.0, 900.0), (100.0, 300.0));
        let mut pager = ScrollPager::new(scroll, true);
        assert_eq!(pager.page_count(), 3);
        pager.snap_to_page(2);
        assert_eq!(pager.current_page(), 2);
        pager.snap_to_page(9);
        assert_eq!(pager.current_page(), 2);
        pager.snap_to_page(0);
        assert_eq!(pager.current_page(), 0);
    }
}
