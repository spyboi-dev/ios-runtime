//! CAAnimationGroup: several animations running together on one
//! layer. The group duration is the longest member duration;
//! each member runs on its own clock inside the group, so a short
//! member finishes early and holds its end value.

use super::{CABasicAnimation, CALayer};
use super::{CAKeyframeAnimation, CASpringAnimation};

/// One member of a group.
#[derive(Debug, Clone)]
pub enum GroupAnimation {
    Basic(CABasicAnimation),
    Keyframe(CAKeyframeAnimation),
    Spring(CASpringAnimation),
}

impl GroupAnimation {
    pub fn duration(&self) -> f64 {
        match self {
            Self::Basic(a) => a.duration,
            Self::Keyframe(a) => a.duration,
            Self::Spring(a) => a.duration,
        }
    }

    pub fn key_path(&self) -> &str {
        match self {
            Self::Basic(a) => &a.key_path,
            Self::Keyframe(a) => &a.key_path,
            Self::Spring(a) => &a.key_path,
        }
    }

    /// Apply this member at group time `t` in seconds. The member
    /// progress is `t / member duration`, clamped, so a member
    /// shorter than the group holds its end value after it ends.
    pub fn apply_to(&self, layer: &mut CALayer, t: f64) {
        match self {
            Self::Basic(a) => layer.apply_animation(a, (t / a.duration).clamp(0.0, 1.0)),
            Self::Keyframe(a) => a.apply_to(layer, (t / a.duration).clamp(0.0, 1.0)),
            Self::Spring(a) => a.apply_to(layer, t),
        }
    }
}

/// A group of animations sharing one layer and one timeline.
#[derive(Debug, Clone, Default)]
pub struct CAAnimationGroup {
    pub animations: Vec<GroupAnimation>,
    /// Repeat count; 0 means the group plays once.
    pub repeat_count: f32,
    /// Fill mode: "forwards" holds end values after the group ends.
    pub fill_mode: String,
}

impl CAAnimationGroup {
    pub fn new() -> Self {
        Self {
            animations: Vec::new(),
            repeat_count: 0.0,
            fill_mode: "removed".to_string(),
        }
    }

    pub fn add(&mut self, animation: GroupAnimation) {
        self.animations.push(animation);
    }

    pub fn animation_count(&self) -> usize {
        self.animations.len()
    }

    /// Longest member duration, 0 when the group is empty.
    pub fn duration(&self) -> f64 {
        self.animations
            .iter()
            .map(|a| a.duration())
            .fold(0.0, f64::max)
    }

    /// Apply every member at group time `t`.
    pub fn apply_to(&self, layer: &mut CALayer, t: f64) {
        for animation in &self.animations {
            animation.apply_to(layer, t);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.animations.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use coregraphics::CGRect;

    fn layer() -> CALayer {
        CALayer::new(
            super::super::LayerId(1),
            "root",
            CGRect::new(0.0, 0.0, 100.0, 50.0),
        )
    }

    #[test]
    fn group_duration_is_longest_member() {
        let mut group = CAAnimationGroup::new();
        assert!(group.is_empty());
        assert_eq!(group.duration(), 0.0);
        group.add(GroupAnimation::Basic(
            CABasicAnimation::new("opacity", 0.0, 1.0, 0.25).unwrap(),
        ));
        group.add(GroupAnimation::Keyframe(
            CAKeyframeAnimation::new("cornerRadius", vec![0.0, 4.0, 8.0], 0.5).unwrap(),
        ));
        assert_eq!(group.animation_count(), 2);
        assert_eq!(group.duration(), 0.5);
    }

    #[test]
    fn group_applies_members_on_their_own_clocks() {
        let mut group = CAAnimationGroup::new();
        group.add(GroupAnimation::Basic(
            CABasicAnimation::new("opacity", 0.0, 1.0, 0.25).unwrap(),
        ));
        group.add(GroupAnimation::Basic(
            CABasicAnimation::new("cornerRadius", 0.0, 8.0, 1.0).unwrap(),
        ));
        let mut l = layer();
        group.apply_to(&mut l, 0.25);
        assert_eq!(l.opacity, 1.0);
        assert_eq!(l.corner_radius, 2.0);
        group.apply_to(&mut l, 1.0);
        assert_eq!(l.opacity, 1.0);
        assert_eq!(l.corner_radius, 8.0);
    }

    #[test]
    fn group_with_spring_member() {
        let mut group = CAAnimationGroup::new();
        group.add(GroupAnimation::Spring(
            CASpringAnimation::new("opacity", 0.0, 1.0, 1.0, 100.0, 10.0, 0.0).unwrap(),
        ));
        assert_eq!(group.duration(), 0.5);
        let mut l = layer();
        group.apply_to(&mut l, 10.0);
        assert!((l.opacity - 1.0).abs() < 0.01);
    }
}
