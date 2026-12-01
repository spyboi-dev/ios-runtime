//! CoreImage: `CIImage`, `CIFilter`, `CIContext`.
//!
//! Filters run on the CPU over RGBA8 buffers, one pixel at a
//! time, with integer or fixed f32 math so the results are exact
//! and assertable: color invert, sepia tone, a box blur standing
//! in for Gaussian blur, and exposure adjust. Alpha is never
//! changed by the color filters; the blur averages it with the
//! color channels. There is no GPU and no Metal path here: the
//! rasterizer in `metal-compat` is where pixels go to the screen,
//! and `CIContext` hands it a `CGImage`.

use crate::MediaFrameworksError;
use coregraphics::CGImage;

/// An image a filter can run on: a `CGImage` with RGBA8 pixels.
#[derive(Debug, Clone)]
pub struct CIImage {
    image: CGImage,
}

impl CIImage {
    pub fn from_cg_image(image: CGImage) -> Self {
        Self { image }
    }

    pub fn from_rgba(
        width: usize,
        height: usize,
        pixels: Vec<u8>,
    ) -> Result<Self, MediaFrameworksError> {
        let image = CGImage::new(width, height, pixels)
            .map_err(|e| MediaFrameworksError::InvalidImage(e.to_string()))?;
        Ok(Self { image })
    }

    pub fn width(&self) -> usize {
        self.image.width
    }

    pub fn height(&self) -> usize {
        self.image.height
    }

    pub fn pixel(&self, x: usize, y: usize) -> Option<[u8; 4]> {
        self.image.pixel(x, y)
    }

    pub fn into_cg_image(self) -> CGImage {
        self.image
    }

    pub fn as_cg_image(&self) -> &CGImage {
        &self.image
    }

    /// Run `filter` on this image and return the result.
    pub fn applying_filter(&self, filter: &CIFilter) -> Result<CIImage, MediaFrameworksError> {
        filter.apply(self)
    }
}

/// A CoreImage filter. `CISepiaTone` blends the sepia result
/// with the original by `intensity` (0.0 leaves the image
/// untouched, 1.0 is full sepia). `CIGaussianBlur` is a box blur
/// with radius `radius` rounded to an integer and clamped to
/// 0..=3; radius 0 is the identity. `CIExposureAdjust` scales
/// each channel by 2^`ev` and clamps.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CIFilter {
    ColorInvert,
    SepiaTone { intensity: f32 },
    GaussianBlur { radius: f32 },
    ExposureAdjust { ev: f32 },
}

impl CIFilter {
    /// The CoreImage filter name, as `CIFilter filterWithName:`
    /// takes it.
    pub fn name(&self) -> &'static str {
        match self {
            Self::ColorInvert => "CIColorInvert",
            Self::SepiaTone { .. } => "CISepiaTone",
            Self::GaussianBlur { .. } => "CIGaussianBlur",
            Self::ExposureAdjust { .. } => "CIExposureAdjust",
        }
    }

    /// Look a filter up by its CoreImage name, with default
    /// parameters. Unknown names are a typed error.
    pub fn from_name(name: &str) -> Result<Self, MediaFrameworksError> {
        match name {
            "CIColorInvert" => Ok(Self::ColorInvert),
            "CISepiaTone" => Ok(Self::SepiaTone { intensity: 1.0 }),
            "CIGaussianBlur" => Ok(Self::GaussianBlur { radius: 1.0 }),
            "CIExposureAdjust" => Ok(Self::ExposureAdjust { ev: 0.0 }),
            other => Err(MediaFrameworksError::UnknownFilter(other.to_string())),
        }
    }

    /// Apply the filter and return a new image.
    pub fn apply(&self, image: &CIImage) -> Result<CIImage, MediaFrameworksError> {
        let width = image.width();
        let height = image.height();
        let mut pixels = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                let px = image.pixel(x, y).unwrap_or([0, 0, 0, 0]);
                let out = match self {
                    Self::ColorInvert => [
                        255 - px[0],
                        255 - px[1],
                        255 - px[2],
                        px[3],
                    ],
                    Self::SepiaTone { intensity } => {
                        let t = intensity.clamp(0.0, 1.0);
                        let r = px[0] as f32;
                        let g = px[1] as f32;
                        let b = px[2] as f32;
                        let sepia = [
                            (0.393 * r + 0.769 * g + 0.189 * b).round(),
                            (0.349 * r + 0.686 * g + 0.168 * b).round(),
                            (0.272 * r + 0.534 * g + 0.131 * b).round(),
                        ];
                        [
                            (r + (sepia[0] - r) * t).round().clamp(0.0, 255.0) as u8,
                            (g + (sepia[1] - g) * t).round().clamp(0.0, 255.0) as u8,
                            (b + (sepia[2] - b) * t).round().clamp(0.0, 255.0) as u8,
                            px[3],
                        ]
                    }
                    Self::GaussianBlur { radius } => {
                        let rad = radius.round().clamp(0.0, 3.0) as i32;
                        if rad == 0 {
                            px
                        } else {
                            blur_pixel(image, x, y, rad)
                        }
                    }
                    Self::ExposureAdjust { ev } => {
                        let scale = 2f32.powf(*ev);
                        [
                            (px[0] as f32 * scale).round().clamp(0.0, 255.0) as u8,
                            (px[1] as f32 * scale).round().clamp(0.0, 255.0) as u8,
                            (px[2] as f32 * scale).round().clamp(0.0, 255.0) as u8,
                            px[3],
                        ]
                    }
                };
                pixels.extend_from_slice(&out);
            }
        }
        CIImage::from_rgba(width, height, pixels)
    }
}

/// Box blur of one pixel: the average of the (2r+1)^2
/// neighborhood, with edge pixels replicated past the border.
/// Integer math, rounded half up: `(sum + count / 2) / count`.
fn blur_pixel(image: &CIImage, x: usize, y: usize, radius: i32) -> [u8; 4] {
    let width = image.width() as i32;
    let height = image.height() as i32;
    let mut sum = [0u32; 4];
    let mut count = 0u32;
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let sx = (x as i32 + dx).clamp(0, width - 1) as usize;
            let sy = (y as i32 + dy).clamp(0, height - 1) as usize;
            let px = image.pixel(sx, sy).unwrap_or([0, 0, 0, 0]);
            for c in 0..4 {
                sum[c] += px[c] as u32;
            }
            count += 1;
        }
    }
    [
        ((sum[0] + count / 2) / count) as u8,
        ((sum[1] + count / 2) / count) as u8,
        ((sum[2] + count / 2) / count) as u8,
        ((sum[3] + count / 2) / count) as u8,
    ]
}

/// A rendering context: applies a filter and hands back a
/// `CGImage` the rasterizer can draw.
#[derive(Debug, Default)]
pub struct CIContext;

impl CIContext {
    pub fn new() -> Self {
        Self
    }

    pub fn render(
        &self,
        filter: &CIFilter,
        image: &CIImage,
    ) -> Result<CGImage, MediaFrameworksError> {
        Ok(filter.apply(image)?.into_cg_image())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: usize, height: usize, px: [u8; 4]) -> CIImage {
        let mut pixels = Vec::with_capacity(width * height * 4);
        for _ in 0..width * height {
            pixels.extend_from_slice(&px);
        }
        CIImage::from_rgba(width, height, pixels).unwrap()
    }

    #[test]
    fn invert_flips_rgb_and_keeps_alpha() {
        let image = solid(1, 1, [10, 20, 30, 128]);
        let out = CIFilter::ColorInvert.apply(&image).unwrap();
        assert_eq!(out.pixel(0, 0), Some([245, 235, 225, 128]));
        assert_eq!(CIFilter::ColorInvert.name(), "CIColorInvert");
    }

    #[test]
    fn sepia_matches_the_standard_matrix() {
        // White: the matrix sums exceed 255 on red and green,
        // so they clamp; blue lands at 239.
        let white = solid(1, 1, [255, 255, 255, 255]);
        let out = CIFilter::SepiaTone { intensity: 1.0 }
            .apply(&white)
            .unwrap();
        assert_eq!(out.pixel(0, 0), Some([255, 255, 239, 255]));
        // Red: 0.393*255 = 100, 0.349*255 = 89, 0.272*255 = 69.
        let red = solid(1, 1, [255, 0, 0, 255]);
        let out = CIFilter::SepiaTone { intensity: 1.0 }
            .apply(&red)
            .unwrap();
        assert_eq!(out.pixel(0, 0), Some([100, 89, 69, 255]));
        // Green: 0.769*255 = 196, 0.686*255 = 175, 0.534*255 = 136.
        let green = solid(1, 1, [0, 255, 0, 255]);
        let out = CIFilter::SepiaTone { intensity: 1.0 }
            .apply(&green)
            .unwrap();
        assert_eq!(out.pixel(0, 0), Some([196, 175, 136, 255]));
        // Half intensity blends the sepia result with the original.
        let out = CIFilter::SepiaTone { intensity: 0.5 }
            .apply(&red)
            .unwrap();
        assert_eq!(out.pixel(0, 0), Some([178, 45, 35, 255]));
        // Zero intensity is the identity.
        let out = CIFilter::SepiaTone { intensity: 0.0 }
            .apply(&red)
            .unwrap();
        assert_eq!(out.pixel(0, 0), Some([255, 0, 0, 255]));
    }

    #[test]
    fn blur_averages_the_neighborhood() {
        // 3x3, all (100, 100, 100, 255) except the center (200,
        // 200, 200, 255). Every pixel's neighborhood sums to
        // 1000 over 9 samples, so every pixel becomes 111.
        let mut pixels = Vec::with_capacity(3 * 3 * 4);
        for _ in 0..9 {
            pixels.extend_from_slice(&[100, 100, 100, 255]);
        }
        pixels[16] = 200;
        pixels[17] = 200;
        pixels[18] = 200;
        let image = CIImage::from_rgba(3, 3, pixels).unwrap();
        let out = CIFilter::GaussianBlur { radius: 1.0 }
            .apply(&image)
            .unwrap();
        for y in 0..3 {
            for x in 0..3 {
                assert_eq!(out.pixel(x, y), Some([111, 111, 111, 255]));
            }
        }
        // Radius 0 is the identity.
        let out = CIFilter::GaussianBlur { radius: 0.0 }
            .apply(&image)
            .unwrap();
        assert_eq!(out.pixel(1, 1), Some([200, 200, 200, 255]));
        assert_eq!(out.pixel(0, 0), Some([100, 100, 100, 255]));
    }

    #[test]
    fn exposure_scales_and_clamps() {
        let image = solid(1, 1, [100, 50, 200, 255]);
        let out = CIFilter::ExposureAdjust { ev: 1.0 }
            .apply(&image)
            .unwrap();
        assert_eq!(out.pixel(0, 0), Some([200, 100, 255, 255]));
        let out = CIFilter::ExposureAdjust { ev: -1.0 }
            .apply(&image)
            .unwrap();
        assert_eq!(out.pixel(0, 0), Some([50, 25, 100, 255]));
    }

    #[test]
    fn filter_lookup_by_name_and_context_render() {
        assert_eq!(
            CIFilter::from_name("CIColorInvert").unwrap(),
            CIFilter::ColorInvert
        );
        assert_eq!(
            CIFilter::from_name("CISepiaTone").unwrap(),
            CIFilter::SepiaTone { intensity: 1.0 }
        );
        assert!(matches!(
            CIFilter::from_name("CINotAFilter"),
            Err(MediaFrameworksError::UnknownFilter(_))
        ));
        let ctx = CIContext::new();
        let image = solid(2, 2, [10, 20, 30, 255]);
        let rendered = ctx.render(&CIFilter::ColorInvert, &image).unwrap();
        assert_eq!(rendered.pixel(1, 1), Some([245, 235, 225, 255]));
        assert_eq!(rendered.width, 2);
    }

    #[test]
    fn bad_image_size_is_an_error() {
        assert!(matches!(
            CIImage::from_rgba(2, 2, vec![0u8; 15]),
            Err(MediaFrameworksError::InvalidImage(_))
        ));
    }
}
