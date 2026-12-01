//! `CGBitmapContext` and the second round of `CGImage`
//! operations: cropping and masking. A bitmap context is a
//! `CGContext` that owns its pixels as a bitmap: the raw RGBA
//! bytes are readable, and the buffer snapshots into a `CGImage`.

use crate::{CGColor, CGContext, CGError, CGImage, CGRect};
use std::ops::{Deref, DerefMut};

/// A bitmap-backed drawing context. Drawing goes through the
/// inner `CGContext`; `data` exposes the raw RGBA bytes and
/// `image` snapshots them into a `CGImage`.
#[derive(Debug, Clone)]
pub struct CGBitmapContext {
    ctx: CGContext,
}

impl CGBitmapContext {
    /// A bitmap context of `width` x `height`, all pixels
    /// transparent black.
    pub fn new(width: usize, height: usize) -> Result<Self, CGError> {
        Ok(Self {
            ctx: CGContext::new(width, height)?,
        })
    }

    /// A bitmap context pre-filled with `color`.
    pub fn with_color(width: usize, height: usize, color: CGColor) -> Result<Self, CGError> {
        let mut ctx = CGBitmapContext::new(width, height)?;
        ctx.clear(color);
        Ok(ctx)
    }

    pub fn width(&self) -> usize {
        self.ctx.width
    }

    pub fn height(&self) -> usize {
        self.ctx.height
    }

    /// The raw RGBA bytes, row-major, top to bottom.
    pub fn data(&self) -> &[u8] {
        self.ctx.rgba_pixels()
    }

    /// The number of bytes in the bitmap: width * height * 4.
    pub fn bytes_per_row(&self) -> usize {
        self.ctx.width * 4
    }

    /// Snapshot the current pixels into an image.
    pub fn image(&self) -> CGImage {
        CGImage::from_context(&self.ctx)
    }

    /// Encode the current pixels as PNG bytes.
    pub fn to_png_bytes(&self) -> Vec<u8> {
        self.ctx.to_png_bytes()
    }
}

impl Deref for CGBitmapContext {
    type Target = CGContext;

    fn deref(&self) -> &CGContext {
        &self.ctx
    }
}

impl DerefMut for CGBitmapContext {
    fn deref_mut(&mut self) -> &mut CGContext {
        &mut self.ctx
    }
}

impl CGImage {
    /// A solid-color image.
    pub fn solid(width: usize, height: usize, color: CGColor) -> Result<Self, CGError> {
        if width == 0 || height == 0 {
            return Err(CGError::InvalidSize { width, height });
        }
        let rgba = color.to_rgba_u8();
        let mut pixels = vec![0u8; width * height * 4];
        for chunk in pixels.chunks_exact_mut(4) {
            chunk.copy_from_slice(&rgba);
        }
        Self::new(width, height, pixels)
    }

    /// The sub-image inside `rect`. The rect is clamped to the
    /// image bounds; a rect that misses the image entirely is an
    /// error.
    pub fn cropped(&self, rect: CGRect) -> Result<Self, CGError> {
        let x0 = rect.x().floor().max(0.0) as usize;
        let y0 = rect.y().floor().max(0.0) as usize;
        let x1 = (rect.max_x().ceil() as usize).min(self.width);
        let y1 = (rect.max_y().ceil() as usize).min(self.height);
        if x1 <= x0 || y1 <= y0 {
            return Err(CGError::InvalidSize {
                width: (x1 as isize - x0 as isize).max(0) as usize,
                height: (y1 as isize - y0 as isize).max(0) as usize,
            });
        }
        let width = x1 - x0;
        let height = y1 - y0;
        let mut pixels = Vec::with_capacity(width * height * 4);
        for y in y0..y1 {
            for x in x0..x1 {
                pixels.extend_from_slice(&self.pixel(x, y).unwrap_or([0, 0, 0, 0]));
            }
        }
        Self::new(width, height, pixels)
    }

    /// Apply `mask` as an alpha mask: the mask must be the same
    /// size, and each output pixel keeps its RGB with its alpha
    /// multiplied by the mask pixel's alpha.
    pub fn masked(&self, mask: &CGImage) -> Result<Self, CGError> {
        if mask.width != self.width || mask.height != self.height {
            return Err(CGError::InvalidImageData {
                expected: self.width * self.height * 4,
                got: mask.width * mask.height * 4,
            });
        }
        let mut pixels = Vec::with_capacity(self.width * self.height * 4);
        for y in 0..self.height {
            for x in 0..self.width {
                let src = self.pixel(x, y).unwrap();
                let m = mask.pixel(x, y).unwrap();
                let alpha = (src[3] as u32 * m[3] as u32 / 255) as u8;
                pixels.extend_from_slice(&[src[0], src[1], src[2], alpha]);
            }
        }
        Self::new(self.width, self.height, pixels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn red() -> CGColor {
        CGColor::red()
    }

    #[test]
    fn bitmap_context_starts_transparent_and_draws() {
        let mut bmp = CGBitmapContext::new(4, 4).unwrap();
        assert_eq!(bmp.data().len(), 4 * 4 * 4);
        assert_eq!(bmp.bytes_per_row(), 16);
        assert_eq!(bmp.pixel(0, 0).unwrap(), [0, 0, 0, 0]);
        bmp.set_fill_color(red());
        bmp.fill_rect(CGRect::new(1.0, 1.0, 2.0, 2.0));
        assert_eq!(bmp.pixel(1, 1).unwrap(), [255, 0, 0, 255]);
        assert_eq!(bmp.pixel(0, 0).unwrap(), [0, 0, 0, 0]);
        let img = bmp.image();
        assert_eq!(img.width, 4);
        assert_eq!(img.pixel(2, 2).unwrap(), [255, 0, 0, 255]);
        assert!(!bmp.to_png_bytes().is_empty());
    }

    #[test]
    fn bitmap_context_with_color_fills() {
        let bmp = CGBitmapContext::with_color(2, 2, CGColor::blue()).unwrap();
        assert_eq!(bmp.pixel(1, 1).unwrap(), [0, 0, 255, 255]);
        assert!(CGBitmapContext::new(0, 4).is_err());
    }

    #[test]
    fn image_cropped_keeps_the_right_pixels() {
        let mut ctx = CGContext::new(4, 4).unwrap();
        ctx.set_fill_color(red());
        ctx.fill_rect(CGRect::new(2.0, 1.0, 2.0, 2.0));
        let img = CGImage::from_context(&ctx);
        let crop = img.cropped(CGRect::new(2.0, 1.0, 2.0, 2.0)).unwrap();
        assert_eq!(crop.width, 2);
        assert_eq!(crop.height, 2);
        assert_eq!(crop.pixel(0, 0).unwrap(), [255, 0, 0, 255]);
        // Clamped to the image edge.
        let edge = img.cropped(CGRect::new(3.0, 3.0, 5.0, 5.0)).unwrap();
        assert_eq!((edge.width, edge.height), (1, 1));
        assert!(img.cropped(CGRect::new(10.0, 10.0, 2.0, 2.0)).is_err());
    }

    #[test]
    fn image_masked_multiplies_alpha() {
        let src = CGImage::solid(2, 1, red()).unwrap();
        let mut mask_pixels = vec![0u8; 2 * 1 * 4];
        mask_pixels[3] = 255; // first pixel fully opaque
        mask_pixels[7] = 128; // second pixel half opaque
        let mask = CGImage::new(2, 1, mask_pixels).unwrap();
        let out = src.masked(&mask).unwrap();
        assert_eq!(out.pixel(0, 0).unwrap(), [255, 0, 0, 255]);
        assert_eq!(out.pixel(1, 0).unwrap(), [255, 0, 0, 128]);
        let wrong = CGImage::solid(3, 1, red()).unwrap();
        assert!(src.masked(&wrong).is_err());
    }

    #[test]
    fn solid_image_is_uniform() {
        let img = CGImage::solid(3, 2, CGColor::green()).unwrap();
        assert_eq!(img.pixel(2, 1).unwrap(), [0, 255, 0, 255]);
        assert!(CGImage::solid(0, 2, CGColor::green()).is_err());
    }
}
