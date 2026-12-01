//! `CGColorSpace`: sRGB, Display P3, and Gray, with conversion.
//!
//! Conversion goes through CIE XYZ (D65) with the standard
//! sRGB and Display P3 matrices, and the sRGB electro-optical
//! transfer function both ways. Out-of-gamut results clamp to
//! [0, 1] per channel. Gray is the Rec. 709 luma of the encoded
//! values, the same weights CoreGraphics uses for a gray
//! conversion of an RGB color.

use crate::CGColor;

/// The color space a `CGColor`'s components are in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CGColorSpace {
    Srgb,
    DisplayP3,
    Gray,
    GenericRgb,
}

impl CGColorSpace {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Srgb => "kCGColorSpaceSRGB",
            Self::DisplayP3 => "kCGColorSpaceDisplayP3",
            Self::Gray => "kCGColorSpaceGenericGrayGamma2_2",
            Self::GenericRgb => "kCGColorSpaceGenericRGB",
        }
    }

    /// Convert `color`, whose components are in `self`, into
    /// `to`. Gray input is treated as an achromatic color; gray
    /// output is the Rec. 709 luma.
    pub fn convert(&self, color: CGColor, to: CGColorSpace) -> CGColor {
        if *self == to {
            return color;
        }
        let (r, g, b) = match self {
            Self::Gray => (color.r, color.r, color.r),
            _ => (color.r, color.g, color.b),
        };
        match to {
            Self::Gray => {
                let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                CGColor::new(y, y, y, color.a)
            }
            Self::Srgb => {
                let (r, g, b) = match self {
                    Self::DisplayP3 => p3_to_srgb(r, g, b),
                    Self::GenericRgb => (r, g, b),
                    _ => (r, g, b),
                };
                CGColor::new(r, g, b, color.a)
            }
            Self::DisplayP3 => {
                let (r, g, b) = match self {
                    Self::Srgb | Self::GenericRgb => srgb_to_p3(r, g, b),
                    _ => (r, g, b),
                };
                CGColor::new(r, g, b, color.a)
            }
            Self::GenericRgb => CGColor::new(r, g, b, color.a),
        }
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

/// sRGB to Display P3 through XYZ (D65), standard matrices.
fn srgb_to_p3(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let (r, g, b) = (srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b));
    let x = 0.4124564 * r + 0.3575761 * g + 0.1804375 * b;
    let y = 0.2126729 * r + 0.7151522 * g + 0.0721750 * b;
    let z = 0.0193339 * r + 0.1191920 * g + 0.9503041 * b;
    // XYZ to Display P3 is the exact inverse of the P3 to XYZ
    // matrix used in `p3_to_srgb`, so the two directions round
    // trip.
    let rp = 2.4934973 * x - 0.9313838 * y - 0.4027109 * z;
    let gp = -0.8294893 * x + 1.7626642 * y + 0.0236248 * z;
    let bp = 0.0358459 * x - 0.0761724 * y + 0.9568845 * z;
    (
        clamp01(linear_to_srgb(rp)),
        clamp01(linear_to_srgb(gp)),
        clamp01(linear_to_srgb(bp)),
    )
}

/// Display P3 to sRGB through XYZ (D65), the inverse matrices.
fn p3_to_srgb(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let (r, g, b) = (srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b));
    let x = 0.4865709 * r + 0.2656677 * g + 0.1982173 * b;
    let y = 0.2289746 * r + 0.6917385 * g + 0.0792869 * b;
    let z = 0.0000000 * r + 0.0451134 * g + 1.0439444 * b;
    let rs = 3.2409699 * x - 1.5373832 * y - 0.4986108 * z;
    let gs = -0.9692436 * x + 1.8759675 * y + 0.0415551 * z;
    let bs = 0.0556301 * x - 0.2039770 * y + 1.0569715 * z;
    (
        clamp01(linear_to_srgb(rs)),
        clamp01(linear_to_srgb(gs)),
        clamp01(linear_to_srgb(bs)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    #[test]
    fn srgb_red_to_p3_matches_matrix() {
        let p3 = CGColorSpace::Srgb.convert(CGColor::red(), CGColorSpace::DisplayP3);
        assert!(close(p3.r, 0.9176));
        assert!(close(p3.g, 0.2003));
        assert!(close(p3.b, 0.1386));
        assert_eq!(p3.a, 1.0);
    }

    #[test]
    fn srgb_green_and_blue_to_p3() {
        let p3 = CGColorSpace::Srgb.convert(CGColor::green(), CGColorSpace::DisplayP3);
        assert!(close(p3.r, 0.4584));
        assert!(close(p3.g, 0.9853));
        assert!(close(p3.b, 0.2983));
        // Blue is out of the sRGB gamut edge in P3's green
        // channel, so the clamped result has no negative part.
        let p3 = CGColorSpace::Srgb.convert(CGColor::blue(), CGColorSpace::DisplayP3);
        assert!(close(p3.r, 0.0));
        assert!(close(p3.g, 0.0));
        assert!(close(p3.b, 0.9595));
    }

    #[test]
    fn srgb_white_stays_white_in_p3() {
        let p3 = CGColorSpace::Srgb.convert(CGColor::white(), CGColorSpace::DisplayP3);
        assert!(close(p3.r, 1.0));
        assert!(close(p3.g, 1.0));
        assert!(close(p3.b, 1.0));
    }

    #[test]
    fn p3_to_srgb_round_trip() {
        for c in [
            CGColor::red(),
            CGColor::green(),
            CGColor::blue(),
            CGColor::rgb(0.2, 0.4, 0.6),
            CGColor::rgb(1.0, 0.5, 0.25),
        ] {
            let p3 = CGColorSpace::Srgb.convert(c, CGColorSpace::DisplayP3);
            let back = CGColorSpace::DisplayP3.convert(p3, CGColorSpace::Srgb);
            assert!(close(back.r, c.r), "{c:?} -> {back:?}");
            assert!(close(back.g, c.g), "{c:?} -> {back:?}");
            assert!(close(back.b, c.b), "{c:?} -> {back:?}");
        }
    }

    #[test]
    fn gray_is_rec709_luma() {
        let gray = CGColorSpace::Srgb.convert(CGColor::red(), CGColorSpace::Gray);
        assert!(close(gray.r, 0.2126));
        assert_eq!(gray.r, gray.g);
        assert_eq!(gray.g, gray.b);
        let gray = CGColorSpace::Srgb.convert(CGColor::green(), CGColorSpace::Gray);
        assert!(close(gray.r, 0.7152));
        let white = CGColorSpace::Srgb.convert(CGColor::white(), CGColorSpace::Gray);
        assert!(close(white.r, 1.0));
        // Gray back to sRGB is achromatic.
        let back = CGColorSpace::Gray.convert(gray, CGColorSpace::Srgb);
        assert!(close(back.r, 0.7152));
        assert_eq!(back.r, back.g);
        assert_eq!(back.g, back.b);
    }

    #[test]
    fn same_space_is_identity() {
        let c = CGColor::rgb(0.3, 0.6, 0.9);
        assert_eq!(CGColorSpace::Srgb.convert(c, CGColorSpace::Srgb), c);
        assert_eq!(
            CGColorSpace::DisplayP3.convert(c, CGColorSpace::DisplayP3),
            c
        );
    }
}
