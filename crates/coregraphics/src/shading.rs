//! `CGShading`: axial and radial gradients painted into a
//! context. `color_at` interpolates the two endpoint colors, and
//! `fill_rect` paints every pixel of a rect with the color at
//! its position along the gradient, so the result is real pixels
//! a test can read back.

use crate::{CGColor, CGContext, CGPoint, CGRect};

/// An axial (linear) or radial gradient between two colors.
#[derive(Debug, Clone, PartialEq)]
pub struct CGShading {
    /// The gradient axis for an axial shading.
    pub start: CGPoint,
    /// The gradient axis end for an axial shading.
    pub end: CGPoint,
    /// The center of the inner circle for a radial shading.
    pub start_center: CGPoint,
    /// The center of the outer circle for a radial shading.
    pub end_center: CGPoint,
    /// The inner circle radius for a radial shading.
    pub start_radius: f32,
    /// The outer circle radius for a radial shading.
    pub end_radius: f32,
    /// The color at `t = 0`.
    pub start_color: CGColor,
    /// The color at `t = 1`.
    pub end_color: CGColor,
    /// True for radial, false for axial.
    pub radial: bool,
}

impl CGShading {
    /// An axial shading from `start` to `end`.
    pub fn axial(start: CGPoint, end: CGPoint, start_color: CGColor, end_color: CGColor) -> Self {
        Self {
            start,
            end,
            start_center: start,
            end_center: end,
            start_radius: 0.0,
            end_radius: 0.0,
            start_color,
            end_color,
            radial: false,
        }
    }

    /// A radial shading from the inner circle
    /// (`start_center`, `start_radius`) to the outer circle
    /// (`end_center`, `end_radius`).
    pub fn radial(
        start_center: CGPoint,
        start_radius: f32,
        end_center: CGPoint,
        end_radius: f32,
        start_color: CGColor,
        end_color: CGColor,
    ) -> Self {
        Self {
            start: start_center,
            end: end_center,
            start_center,
            end_center,
            start_radius,
            end_radius,
            start_color,
            end_color,
            radial: true,
        }
    }

    /// The color at position `t` along the gradient, clamped to
    /// `[0, 1]`.
    pub fn color_at(&self, t: f32) -> CGColor {
        self.start_color.lerp(&self.end_color, t.clamp(0.0, 1.0))
    }

    /// The gradient position of `point`: along the axis for an
    /// axial shading, the radius ratio for a radial one.
    pub fn position_of(&self, point: CGPoint) -> f32 {
        if self.radial {
            let dx = point.x - self.start_center.x;
            let dy = point.y - self.start_center.y;
            let dist = (dx * dx + dy * dy).sqrt();
            let span = self.end_radius - self.start_radius;
            if span.abs() < f32::EPSILON {
                return 0.0;
            }
            ((dist - self.start_radius) / span).clamp(0.0, 1.0)
        } else {
            let ax = self.end.x - self.start.x;
            let ay = self.end.y - self.start.y;
            let len2 = ax * ax + ay * ay;
            if len2 < f32::EPSILON {
                return 0.0;
            }
            let px = point.x - self.start.x;
            let py = point.y - self.start.y;
            ((px * ax + py * ay) / len2).clamp(0.0, 1.0)
        }
    }

    /// Paint `rect` in `ctx` with the gradient, one pixel at a
    /// time. Pixels outside the context are skipped.
    pub fn fill_rect(&self, ctx: &mut CGContext, rect: CGRect) {
        let x0 = rect.x().max(0.0) as usize;
        let y0 = rect.y().max(0.0) as usize;
        let x1 = (rect.x() + rect.width()).min(ctx.width as f32) as usize;
        let y1 = (rect.y() + rect.height()).min(ctx.height as f32) as usize;
        for y in y0..y1 {
            for x in x0..x1 {
                let point = CGPoint::new(x as f32 + 0.5, y as f32 + 0.5);
                let t = self.position_of(point);
                ctx.set_pixel(x, y, self.color_at(t));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axial_color_at_interpolates() {
        let shading = CGShading::axial(
            CGPoint::new(0.0, 0.0),
            CGPoint::new(10.0, 0.0),
            CGColor::black(),
            CGColor::white(),
        );
        assert_eq!(shading.color_at(0.0), CGColor::black());
        assert_eq!(shading.color_at(1.0), CGColor::white());
        let mid = shading.color_at(0.5);
        assert!((mid.r - 0.5).abs() < 0.001);
        assert!((mid.g - 0.5).abs() < 0.001);
        assert_eq!(shading.color_at(-1.0), CGColor::black());
        assert_eq!(shading.color_at(2.0), CGColor::white());
    }

    #[test]
    fn axial_position_projects_onto_the_axis() {
        let shading = CGShading::axial(
            CGPoint::new(0.0, 0.0),
            CGPoint::new(10.0, 0.0),
            CGColor::black(),
            CGColor::white(),
        );
        assert_eq!(shading.position_of(CGPoint::new(0.0, 5.0)), 0.0);
        assert_eq!(shading.position_of(CGPoint::new(5.0, 5.0)), 0.5);
        assert_eq!(shading.position_of(CGPoint::new(10.0, 0.0)), 1.0);
        assert_eq!(shading.position_of(CGPoint::new(20.0, 0.0)), 1.0);
    }

    #[test]
    fn axial_fill_rect_paints_real_pixels() {
        let shading = CGShading::axial(
            CGPoint::new(0.0, 0.0),
            CGPoint::new(4.0, 0.0),
            CGColor::black(),
            CGColor::white(),
        );
        let mut ctx = CGContext::new(4, 1).unwrap();
        shading.fill_rect(&mut ctx, CGRect::new(0.0, 0.0, 4.0, 1.0));
        let left = ctx.pixel(0, 0).unwrap();
        let right = ctx.pixel(3, 0).unwrap();
        assert!(left[0] < 100);
        assert!(right[0] > 200);
        assert!(left[0] < right[0]);
    }

    #[test]
    fn radial_color_at_follows_the_radius() {
        let shading = CGShading::radial(
            CGPoint::new(5.0, 5.0),
            0.0,
            CGPoint::new(5.0, 5.0),
            5.0,
            CGColor::white(),
            CGColor::black(),
        );
        assert_eq!(shading.position_of(CGPoint::new(5.0, 5.0)), 0.0);
        assert_eq!(shading.position_of(CGPoint::new(7.5, 5.0)), 0.5);
        assert_eq!(shading.position_of(CGPoint::new(10.0, 5.0)), 1.0);
        let mut ctx = CGContext::new(11, 11).unwrap();
        shading.fill_rect(&mut ctx, CGRect::new(0.0, 0.0, 11.0, 11.0));
        let center = ctx.pixel(5, 5).unwrap();
        let edge = ctx.pixel(10, 5).unwrap();
        assert!(center[0] > 200);
        assert!(edge[0] < 50);
    }
}
