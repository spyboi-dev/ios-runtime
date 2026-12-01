//! CAShapeLayer: a layer that draws a CGPath with a fill and a
//! stroke. The path is stored and its bounds reported; rasterizing
//! it is the rasterizer's job, not this layer's.

use coregraphics::{CGColor, CGPath};
use super::CALayer;

/// Fill rule for the path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillRule {
    NonZero,
    EvenOdd,
}

/// Line join style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineJoin {
    Miter,
    Round,
    Bevel,
}

/// Line cap style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineCap {
    Butt,
    Round,
    Square,
}

/// A shape layer: a path plus fill and stroke paint.
#[derive(Debug, Clone)]
pub struct CAShapeLayer {
    pub layer: CALayer,
    pub path: Option<CGPath>,
    pub fill_color: Option<CGColor>,
    pub stroke_color: Option<CGColor>,
    pub line_width: f32,
    pub fill_rule: FillRule,
    pub line_join: LineJoin,
    pub line_cap: LineCap,
    /// Dash pattern: alternating on/off lengths in points.
    pub line_dash_pattern: Vec<f32>,
}

impl CAShapeLayer {
    pub fn new(layer: CALayer) -> Self {
        Self {
            layer,
            path: None,
            fill_color: None,
            stroke_color: None,
            line_width: 1.0,
            fill_rule: FillRule::NonZero,
            line_join: LineJoin::Miter,
            line_cap: LineCap::Butt,
            line_dash_pattern: Vec::new(),
        }
    }

    pub fn set_path(&mut self, path: CGPath) {
        self.path = Some(path);
    }

    /// Bounds of the path, if one is set.
    pub fn path_bounds(&self) -> Option<coregraphics::CGRect> {
        self.path.as_ref().and_then(|p| p.bounds())
    }

    /// Line width must be non-negative.
    pub fn set_line_width(&mut self, width: f32) -> Result<(), super::AnimationError> {
        if width < 0.0 {
            return Err(super::AnimationError::InvalidDuration(width as f64));
        }
        self.line_width = width;
        Ok(())
    }

    /// Dash entries must be positive lengths.
    pub fn set_dash_pattern(&mut self, pattern: Vec<f32>) -> Result<(), super::AnimationError> {
        if pattern.iter().any(|v| *v <= 0.0) {
            return Err(super::AnimationError::InvalidDuration(0.0));
        }
        self.line_dash_pattern = pattern;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::LayerId;
    use coregraphics::{CGPoint, CGRect};

    fn layer() -> CALayer {
        CALayer::new(LayerId(1), "shape", CGRect::new(0.0, 0.0, 100.0, 100.0))
    }

    #[test]
    fn path_bounds_and_paint() {
        let mut shape = CAShapeLayer::new(layer());
        assert!(shape.path_bounds().is_none());
        let mut path = CGPath::new();
        path.move_to(CGPoint::new(10.0, 10.0));
        path.add_line_to(CGPoint::new(50.0, 10.0));
        path.add_line_to(CGPoint::new(50.0, 40.0));
        path.close();
        shape.set_path(path);
        let bounds = shape.path_bounds().unwrap();
        assert_eq!(bounds.width(), 40.0);
        assert_eq!(bounds.height(), 30.0);
        shape.fill_color = Some(CGColor::red());
        shape.stroke_color = Some(CGColor::black());
        assert!(shape.set_line_width(-1.0).is_err());
        shape.set_line_width(2.0).unwrap();
        assert!(shape.set_dash_pattern(vec![4.0, 0.0]).is_err());
        shape.set_dash_pattern(vec![4.0, 2.0]).unwrap();
        assert_eq!(shape.line_dash_pattern, vec![4.0, 2.0]);
    }
}
