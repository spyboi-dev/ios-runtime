//! `CGPath`: move/line/curve/close subpaths, bounds, hit
//! testing, and rectangle set operations.
//!
//! Milestone 36. A path is a list of elements: move to, line
//! to, quadratic and cubic Bézier curves, close. Hit testing
//! and bounds flatten curves by subdivision, and filling uses
//! the even-odd rule, the way `CGPathFillRule.evenOdd` does.
//! Rectangle union and intersection operate on paths that are a
//! single rectangle: the result is a rectangle path, or `None`
//! for an empty intersection.

use crate::{CGContext, CGError, CGPoint, CGRect};

/// One element of a path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CGPathElement {
    MoveTo(CGPoint),
    LineTo(CGPoint),
    QuadCurveTo(CGPoint, CGPoint),
    CurveTo(CGPoint, CGPoint, CGPoint),
    ClosePath,
}

/// A mutable path, matching `CGMutablePath`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CGPath {
    elements: Vec<CGPathElement>,
    current_point: Option<CGPoint>,
}

impl CGPath {
    pub fn new() -> Self {
        Self::default()
    }

    /// A path holding exactly one rectangle.
    pub fn from_rect(rect: CGRect) -> Self {
        let mut path = Self::new();
        path.add_rect(rect);
        path
    }

    pub fn is_empty(&self) -> bool {
        self.elements.is_empty()
    }

    pub fn element_count(&self) -> usize {
        self.elements.len()
    }

    pub fn elements(&self) -> &[CGPathElement] {
        &self.elements
    }

    pub fn current_point(&self) -> Option<CGPoint> {
        self.current_point
    }

    pub fn move_to(&mut self, point: CGPoint) {
        self.elements.push(CGPathElement::MoveTo(point));
        self.current_point = Some(point);
    }

    pub fn add_line_to(&mut self, point: CGPoint) {
        if self.current_point.is_none() {
            self.move_to(CGPoint::new(0.0, 0.0));
        }
        self.elements.push(CGPathElement::LineTo(point));
        self.current_point = Some(point);
    }

    pub fn add_quad_curve_to(&mut self, control: CGPoint, end: CGPoint) {
        if self.current_point.is_none() {
            self.move_to(CGPoint::new(0.0, 0.0));
        }
        self.elements
            .push(CGPathElement::QuadCurveTo(control, end));
        self.current_point = Some(end);
    }

    pub fn add_curve_to(&mut self, control1: CGPoint, control2: CGPoint, end: CGPoint) {
        if self.current_point.is_none() {
            self.move_to(CGPoint::new(0.0, 0.0));
        }
        self.elements
            .push(CGPathElement::CurveTo(control1, control2, end));
        self.current_point = Some(end);
    }

    pub fn close(&mut self) {
        self.elements.push(CGPathElement::ClosePath);
        self.current_point = None;
    }

    /// Add a rectangle as a closed subpath.
    pub fn add_rect(&mut self, rect: CGRect) {
        self.move_to(rect.origin);
        self.add_line_to(CGPoint::new(rect.max_x(), rect.y()));
        self.add_line_to(CGPoint::new(rect.max_x(), rect.max_y()));
        self.add_line_to(CGPoint::new(rect.x(), rect.max_y()));
        self.close();
    }

    /// Add an ellipse inscribed in `rect`, as four cubic Béziers.
    /// The constant is the standard circle approximation (kappa).
    pub fn add_ellipse_in_rect(&mut self, rect: CGRect) {
        let kappa = 0.552_284_749_8f32;
        let cx = rect.center().x;
        let cy = rect.center().y;
        let rx = rect.width() / 2.0;
        let ry = rect.height() / 2.0;
        self.move_to(CGPoint::new(cx + rx, cy));
        self.add_curve_to(
            CGPoint::new(cx + rx, cy + kappa * ry),
            CGPoint::new(cx + kappa * rx, cy + ry),
            CGPoint::new(cx, cy + ry),
        );
        self.add_curve_to(
            CGPoint::new(cx - kappa * rx, cy + ry),
            CGPoint::new(cx - rx, cy + kappa * ry),
            CGPoint::new(cx - rx, cy),
        );
        self.add_curve_to(
            CGPoint::new(cx - rx, cy - kappa * ry),
            CGPoint::new(cx - kappa * rx, cy - ry),
            CGPoint::new(cx, cy - ry),
        );
        self.add_curve_to(
            CGPoint::new(cx + kappa * rx, cy - ry),
            CGPoint::new(cx + rx, cy - kappa * ry),
            CGPoint::new(cx + rx, cy),
        );
        self.close();
    }

    /// Flatten the path into subpaths of points, subdividing
    /// curves into straight segments. Quadratic curves get 8
    /// segments, cubic curves 16.
    pub fn flattened_subpaths(&self) -> Vec<Vec<CGPoint>> {
        let mut subpaths: Vec<Vec<CGPoint>> = Vec::new();
        let mut current: Vec<CGPoint> = Vec::new();
        let mut start: Option<CGPoint> = None;
        let mut pen: Option<CGPoint> = None;
        for element in &self.elements {
            match *element {
                CGPathElement::MoveTo(p) => {
                    if !current.is_empty() {
                        subpaths.push(std::mem::take(&mut current));
                    }
                    current.push(p);
                    start = Some(p);
                    pen = Some(p);
                }
                CGPathElement::LineTo(p) => {
                    current.push(p);
                    pen = Some(p);
                }
                CGPathElement::QuadCurveTo(c, end) => {
                    let from = pen.unwrap_or(c);
                    for i in 1..=8 {
                        let t = i as f32 / 8.0;
                        current.push(quad_point(from, c, end, t));
                    }
                    pen = Some(end);
                }
                CGPathElement::CurveTo(c1, c2, end) => {
                    let from = pen.unwrap_or(c1);
                    for i in 1..=16 {
                        let t = i as f32 / 16.0;
                        current.push(cubic_point(from, c1, c2, end, t));
                    }
                    pen = Some(end);
                }
                CGPathElement::ClosePath => {
                    if let Some(s) = start {
                        if current.last() != Some(&s) {
                            current.push(s);
                        }
                    }
                    if !current.is_empty() {
                        subpaths.push(std::mem::take(&mut current));
                    }
                    pen = None;
                    start = None;
                }
            }
        }
        if !current.is_empty() {
            subpaths.push(current);
        }
        subpaths
    }

    /// The smallest rectangle holding every flattened point.
    /// `None` for an empty path.
    pub fn bounds(&self) -> Option<CGRect> {
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut any = false;
        for subpath in self.flattened_subpaths() {
            for p in subpath {
                any = true;
                min_x = min_x.min(p.x);
                min_y = min_y.min(p.y);
                max_x = max_x.max(p.x);
                max_y = max_y.max(p.y);
            }
        }
        if !any {
            return None;
        }
        Some(CGRect::new(min_x, min_y, max_x - min_x, max_y - min_y))
    }

    /// Even-odd hit test: a point is inside when a ray from it
    /// crosses the flattened path an odd number of times.
    pub fn contains_point(&self, point: CGPoint) -> bool {
        let mut crossings = 0usize;
        for subpath in self.flattened_subpaths() {
            for edge in subpath.windows(2) {
                let (a, b) = (edge[0], edge[1]);
                let crosses = (a.y > point.y) != (b.y > point.y)
                    && point.x
                        < (b.x - a.x) * (point.y - a.y) / (b.y - a.y) + a.x;
                if crosses {
                    crossings += 1;
                }
            }
        }
        crossings % 2 == 1
    }

    /// The rectangle this path is, when it is exactly one
    /// rectangle subpath. `None` otherwise.
    pub fn as_rect(&self) -> Option<CGRect> {
        if self.elements.len() != 5 {
            return None;
        }
        match (
            self.elements[0],
            self.elements[1],
            self.elements[2],
            self.elements[3],
            self.elements[4],
        ) {
            (
                CGPathElement::MoveTo(origin),
                CGPathElement::LineTo(p1),
                CGPathElement::LineTo(p2),
                CGPathElement::LineTo(p3),
                CGPathElement::ClosePath,
            ) => {
                let rect = CGRect::new(
                    origin.x.min(p2.x),
                    origin.y.min(p2.y),
                    (p2.x - origin.x).abs(),
                    (p2.y - origin.y).abs(),
                );
                if p1 == CGPoint::new(rect.max_x(), rect.y())
                    && p3 == CGPoint::new(rect.x(), rect.max_y())
                {
                    Some(rect)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Union of two rectangle paths, as a rectangle path.
    /// `None` when either path is not a rectangle.
    pub fn rect_union(&self, other: &CGPath) -> Option<CGPath> {
        let a = self.as_rect()?;
        let b = other.as_rect()?;
        Some(CGPath::from_rect(CGRect::new(
            a.x().min(b.x()),
            a.y().min(b.y()),
            a.max_x().max(b.max_x()) - a.x().min(b.x()),
            a.max_y().max(b.max_y()) - a.y().min(b.y()),
        )))
    }

    /// Intersection of two rectangle paths, as a rectangle path.
    /// `None` when either path is not a rectangle or the two do
    /// not overlap.
    pub fn rect_intersection(&self, other: &CGPath) -> Option<CGPath> {
        let a = self.as_rect()?;
        let b = other.as_rect()?;
        let x = a.x().max(b.x());
        let y = a.y().max(b.y());
        let max_x = a.max_x().min(b.max_x());
        let max_y = a.max_y().min(b.max_y());
        if max_x <= x || max_y <= y {
            return None;
        }
        Some(CGPath::from_rect(CGRect::new(x, y, max_x - x, max_y - y)))
    }
}

fn quad_point(from: CGPoint, control: CGPoint, end: CGPoint, t: f32) -> CGPoint {
    let u = 1.0 - t;
    CGPoint::new(
        u * u * from.x + 2.0 * u * t * control.x + t * t * end.x,
        u * u * from.y + 2.0 * u * t * control.y + t * t * end.y,
    )
}

fn cubic_point(
    from: CGPoint,
    c1: CGPoint,
    c2: CGPoint,
    end: CGPoint,
    t: f32,
) -> CGPoint {
    let u = 1.0 - t;
    CGPoint::new(
        u * u * u * from.x
            + 3.0 * u * u * t * c1.x
            + 3.0 * u * t * t * c2.x
            + t * t * t * end.x,
        u * u * u * from.y
            + 3.0 * u * u * t * c1.y
            + 3.0 * u * t * t * c2.y
            + t * t * t * end.y,
    )
}

/// Fill a path into a context, even-odd rule, with the
/// context's current fill color. Path coordinates are user
/// space: the context transform maps them to device pixels,
/// and each device pixel is tested at its user-space center.
pub fn fill_path(ctx: &mut CGContext, path: &CGPath) -> Result<(), CGError> {
    let Some(bounds) = path.bounds() else {
        return Ok(());
    };
    let ctm = ctx.ctm();
    let Some(inverse) = ctm.inverted() else {
        return Ok(());
    };
    let corners = [
        ctm.apply(CGPoint::new(bounds.x(), bounds.y())),
        ctm.apply(CGPoint::new(bounds.max_x(), bounds.y())),
        ctm.apply(CGPoint::new(bounds.x(), bounds.max_y())),
        ctm.apply(CGPoint::new(bounds.max_x(), bounds.max_y())),
    ];
    let min_x = corners.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
    let min_y = corners.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
    let max_x = corners.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
    let max_y = corners.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
    let color = ctx.fill_color();
    let x0 = min_x.floor().max(0.0) as usize;
    let y0 = min_y.floor().max(0.0) as usize;
    let x1 = (max_x.ceil() as usize).min(ctx.width);
    let y1 = (max_y.ceil() as usize).min(ctx.height);
    for y in y0..y1 {
        for x in x0..x1 {
            let user = inverse.apply(CGPoint::new(x as f32 + 0.5, y as f32 + 0.5));
            if path.contains_point(user) {
                ctx.set_pixel(x, y, color);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CGColor;

    #[test]
    fn rect_path_bounds_and_hit_test() {
        let path = CGPath::from_rect(CGRect::new(10.0, 20.0, 30.0, 40.0));
        assert_eq!(path.bounds(), Some(CGRect::new(10.0, 20.0, 30.0, 40.0)));
        assert!(path.contains_point(CGPoint::new(15.0, 25.0)));
        assert!(!path.contains_point(CGPoint::new(5.0, 25.0)));
        assert!(!path.contains_point(CGPoint::new(45.0, 25.0)));
        assert_eq!(path.as_rect(), Some(CGRect::new(10.0, 20.0, 30.0, 40.0)));
    }

    #[test]
    fn triangle_hit_test_uses_even_odd() {
        let mut path = CGPath::new();
        path.move_to(CGPoint::new(0.0, 0.0));
        path.add_line_to(CGPoint::new(10.0, 0.0));
        path.add_line_to(CGPoint::new(5.0, 10.0));
        path.close();
        assert!(path.contains_point(CGPoint::new(5.0, 3.0)));
        assert!(!path.contains_point(CGPoint::new(9.0, 9.0)));
        assert_eq!(path.bounds(), Some(CGRect::new(0.0, 0.0, 10.0, 10.0)));
    }

    #[test]
    fn cubic_curve_flattens_and_bounds_cover_it() {
        let mut path = CGPath::new();
        path.move_to(CGPoint::new(0.0, 0.0));
        path.add_curve_to(
            CGPoint::new(0.0, 10.0),
            CGPoint::new(10.0, 10.0),
            CGPoint::new(10.0, 0.0),
        );
        let bounds = path.bounds().unwrap();
        assert!(bounds.max_y() > 0.0 && bounds.max_y() <= 10.0);
        assert_eq!(bounds.x(), 0.0);
        assert_eq!(bounds.max_x(), 10.0);
        // The flattened curve has 16 segments plus the move point.
        assert_eq!(path.flattened_subpaths()[0].len(), 17);
    }

    #[test]
    fn ellipse_path_is_closed_and_centered() {
        let mut path = CGPath::new();
        path.add_ellipse_in_rect(CGRect::new(0.0, 0.0, 20.0, 10.0));
        let bounds = path.bounds().unwrap();
        assert!((bounds.x() - 0.0).abs() < 0.01);
        assert!((bounds.max_x() - 20.0).abs() < 0.01);
        assert!((bounds.max_y() - 10.0).abs() < 0.01);
        assert!(path.contains_point(CGPoint::new(10.0, 5.0)));
        assert!(!path.contains_point(CGPoint::new(1.0, 1.0)));
    }

    #[test]
    fn rect_union_and_intersection() {
        let a = CGPath::from_rect(CGRect::new(0.0, 0.0, 10.0, 10.0));
        let b = CGPath::from_rect(CGRect::new(5.0, 5.0, 10.0, 10.0));
        assert_eq!(
            a.rect_union(&b).unwrap().as_rect(),
            Some(CGRect::new(0.0, 0.0, 15.0, 15.0))
        );
        assert_eq!(
            a.rect_intersection(&b).unwrap().as_rect(),
            Some(CGRect::new(5.0, 5.0, 5.0, 5.0))
        );
        let far = CGPath::from_rect(CGRect::new(50.0, 50.0, 10.0, 10.0));
        assert!(a.rect_intersection(&far).is_none());
        let mut triangle = CGPath::new();
        triangle.move_to(CGPoint::new(0.0, 0.0));
        triangle.add_line_to(CGPoint::new(1.0, 0.0));
        triangle.add_line_to(CGPoint::new(0.0, 1.0));
        triangle.close();
        assert!(a.rect_union(&triangle).is_none());
    }

    #[test]
    fn fill_path_paints_inside_only() {
        let mut ctx = CGContext::new(20, 20).unwrap();
        ctx.set_fill_color(CGColor::new(1.0, 0.0, 0.0, 1.0));
        let path = CGPath::from_rect(CGRect::new(5.0, 5.0, 10.0, 10.0));
        fill_path(&mut ctx, &path).unwrap();
        assert_eq!(ctx.pixel(10, 10), Some([255, 0, 0, 255]));
        assert_eq!(ctx.pixel(0, 0), Some([0, 0, 0, 0]));
        assert_eq!(ctx.pixel(19, 19), Some([0, 0, 0, 0]));
    }

    #[test]
    fn fill_path_paints_through_the_transform() {
        // Path coordinates are user space: under a 3x
        // transform a 2..6 user rect lands on device pixels
        // 6..18, not 2..6.
        let mut ctx = CGContext::new(30, 30).unwrap();
        ctx.scale_ctm(3.0, 3.0);
        ctx.set_fill_color(CGColor::new(1.0, 0.0, 0.0, 1.0));
        let path = CGPath::from_rect(CGRect::new(2.0, 2.0, 4.0, 4.0));
        fill_path(&mut ctx, &path).unwrap();
        assert_eq!(ctx.pixel(10, 10), Some([255, 0, 0, 255]));
        assert_eq!(ctx.pixel(17, 17), Some([255, 0, 0, 255]));
        assert_eq!(ctx.pixel(3, 3), Some([0, 0, 0, 0]));
        assert_eq!(ctx.pixel(20, 20), Some([0, 0, 0, 0]));
    }
}
