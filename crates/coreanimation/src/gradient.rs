//! CAGradientLayer: a layer that paints a color gradient. The
//! gradient is described (colors, stops, direction, type) and
//! sampled at a position; rasterizing it is the rasterizer's job.

use coregraphics::CGColor;

/// Gradient type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GradientType {
    Axial,
    Radial,
    Conic,
}

/// A gradient layer: colors at stops along a line, circle, or angle.
#[derive(Debug, Clone)]
pub struct CAGradientLayer {
    pub colors: Vec<CGColor>,
    /// One stop per color, increasing in [0, 1].
    pub locations: Vec<f32>,
    /// Start point in unit coordinates.
    pub start_point: (f32, f32),
    /// End point in unit coordinates.
    pub end_point: (f32, f32),
    pub gradient_type: GradientType,
}

impl CAGradientLayer {
    pub fn new(colors: Vec<CGColor>) -> Self {
        let n = colors.len().max(1);
        let locations: Vec<f32> = (0..n)
            .map(|i| i as f32 / (n.saturating_sub(1).max(1)) as f32)
            .collect();
        Self {
            colors,
            locations,
            start_point: (0.5, 0.0),
            end_point: (0.5, 1.0),
            gradient_type: GradientType::Axial,
        }
    }

    /// Locations must match the color count, run 0.0 to 1.0, and
    /// increase.
    pub fn set_locations(&mut self, locations: Vec<f32>) -> Result<(), super::AnimationError> {
        if locations.len() != self.colors.len()
            || locations.first() != Some(&0.0)
            || locations.last() != Some(&1.0)
            || locations.windows(2).any(|w| w[1] < w[0])
        {
            return Err(super::AnimationError::InvalidDuration(0.0));
        }
        self.locations = locations;
        Ok(())
    }

    /// The color at normalized position `t` along the gradient,
    /// linearly interpolated between the two surrounding stops.
    pub fn color_at(&self, t: f32) -> Option<CGColor> {
        if self.colors.is_empty() {
            return None;
        }
        let t = t.clamp(0.0, 1.0);
        if t >= 1.0 {
            return self.colors.last().cloned();
        }
        let seg = self
            .locations
            .windows(2)
            .position(|w| t >= w[0] && t < w[1])
            .unwrap_or(self.colors.len().saturating_sub(2));
        let (t0, t1) = (self.locations[seg], self.locations[seg + 1]);
        let local = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
        let a = self.colors[seg];
        let b = self.colors[seg + 1];
        Some(CGColor::new(
            a.r + (b.r - a.r) * local,
            a.g + (b.g - a.g) * local,
            a.b + (b.b - a.b) * local,
            a.a + (b.a - a.a) * local,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gradient_interpolates_between_stops() {
        let mut g = CAGradientLayer::new(vec![CGColor::black(), CGColor::white()]);
        assert_eq!(g.locations, vec![0.0, 1.0]);
        let mid = g.color_at(0.5).unwrap();
        assert!((mid.r - 0.5).abs() < 0.001);
        assert_eq!(g.color_at(0.0).unwrap(), CGColor::black());
        assert_eq!(g.color_at(1.0).unwrap(), CGColor::white());
        assert!(g.set_locations(vec![0.0, 0.5]).is_err());
        assert!(g.set_locations(vec![0.5, 1.0]).is_err());
        assert!(g.set_locations(vec![0.0, 0.5, 1.0]).is_err());
        let g3 = CAGradientLayer::new(vec![
            CGColor::black(),
            CGColor::red(),
            CGColor::white(),
        ]);
        let at_quarter = g3.color_at(0.25).unwrap();
        assert!((at_quarter.r - 0.5).abs() < 0.001);
        assert!((at_quarter.g - 0.0).abs() < 0.001);
    }
}
