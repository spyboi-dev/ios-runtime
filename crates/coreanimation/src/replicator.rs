//! CAReplicatorLayer: draws one layer many times, each copy
//! transformed, delayed, and tinted relative to the previous one.
//! The copies are computed, not composited: `instance_frames`
//! returns where each copy lands.

use coregraphics::{CGColor, CGRect};
use super::{identity_transform, CALayer};

/// A replicator layer wrapping a source layer.
#[derive(Debug, Clone)]
pub struct CAReplicatorLayer {
    pub layer: CALayer,
    /// Number of copies, including the original.
    pub instance_count: usize,
    /// Delay in seconds between copies.
    pub instance_delay: f64,
    /// Transform applied once per copy, compounded.
    pub instance_transform: [f32; 16],
    /// Color multiplied into each copy.
    pub instance_color: Option<CGColor>,
    /// Whether copies fade out along the chain.
    pub preserves_depth: bool,
}

impl CAReplicatorLayer {
    pub fn new(layer: CALayer) -> Self {
        Self {
            layer,
            instance_count: 1,
            instance_delay: 0.0,
            instance_transform: identity_transform(),
            instance_color: None,
            preserves_depth: false,
        }
    }

    /// Instance count must be at least 1.
    pub fn set_instance_count(&mut self, count: usize) -> Result<(), super::AnimationError> {
        if count == 0 {
            return Err(super::AnimationError::InvalidDuration(0.0));
        }
        self.instance_count = count;
        Ok(())
    }

    /// Total delay from the first copy to the last.
    pub fn total_delay(&self) -> f64 {
        self.instance_delay * (self.instance_count.saturating_sub(1)) as f64
    }

    /// The frame of each copy: the source frame translated by the
    /// instance transform's x/y offset compounded per copy.
    pub fn instance_frames(&self) -> Vec<CGRect> {
        let dx = self.instance_transform[12];
        let dy = self.instance_transform[13];
        (0..self.instance_count)
            .map(|i| {
                let f = self.layer.frame;
                CGRect::new(
                    f.x() + dx * i as f32,
                    f.y() + dy * i as f32,
                    f.width(),
                    f.height(),
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::translation_transform;

    fn layer() -> CALayer {
        CALayer::new(crate::LayerId(1), "src", CGRect::new(0.0, 0.0, 10.0, 10.0))
    }

    #[test]
    fn copies_translate_and_delay() {
        let mut rep = CAReplicatorLayer::new(layer());
        assert!(rep.set_instance_count(0).is_err());
        rep.set_instance_count(3).unwrap();
        rep.instance_delay = 0.1;
        rep.instance_transform = translation_transform(10.0, 0.0);
        assert_eq!(rep.total_delay(), 0.2);
        let frames = rep.instance_frames();
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].x(), 0.0);
        assert_eq!(frames[1].x(), 10.0);
        assert_eq!(frames[2].x(), 20.0);
        assert_eq!(frames[2].width(), 10.0);
    }
}
