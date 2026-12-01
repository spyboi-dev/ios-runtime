//! Metal Performance Shaders on the CPU.
//!
//! `MPSImageGaussianBlur`, `MPSImageSobel`, and `MPSImageHistogram`
//! run as plain Rust over RGBA buffers. There is no GPU here and
//! no MPS device: the kernels are the same math MPS documents
//! (separable Gaussian, Sobel gradient magnitude, per-channel
//! histogram), computed on the CPU. Exact pixel values are
//! asserted in the tests.

use super::MetalError;

/// Validate an RGBA buffer for `width` x `height`.
fn check_pixels(width: usize, height: usize, pixels: &[u8]) -> Result<(), MetalError> {
    if width == 0 || height == 0 {
        return Err(MetalError::InvalidSize { length: 0 });
    }
    let expected = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(4))
        .ok_or(MetalError::InvalidSize { length: 0 })?;
    if pixels.len() != expected {
        return Err(MetalError::InvalidSize {
            length: pixels.len(),
        });
    }
    Ok(())
}

/// Separable Gaussian blur over an RGBA buffer. The kernel radius
/// is `ceil(3 * sigma)`; weights are `exp(-x^2 / 2 sigma^2)`,
/// normalized. Edges clamp to the nearest pixel. All four channels
/// blur, alpha included. Computation is f32 with one rounding at
/// the end.
pub fn gaussian_blur_rgba(
    width: usize,
    height: usize,
    pixels: &[u8],
    sigma: f32,
) -> Result<Vec<u8>, MetalError> {
    check_pixels(width, height, pixels)?;
    if !sigma.is_finite() || sigma <= 0.0 {
        return Err(MetalError::InvalidSize { length: 0 });
    }
    let radius = (3.0 * sigma).ceil() as usize;
    let mut weights = Vec::with_capacity(2 * radius + 1);
    let mut sum = 0.0f32;
    for i in -(radius as i32)..=(radius as i32) {
        let w = (-(i * i) as f32 / (2.0 * sigma * sigma)).exp();
        weights.push(w);
        sum += w;
    }
    for w in weights.iter_mut() {
        *w /= sum;
    }
    let at = |buf: &[f32], x: i32, y: i32, c: usize| -> f32 {
        let x = x.clamp(0, width as i32 - 1) as usize;
        let y = y.clamp(0, height as i32 - 1) as usize;
        buf[(y * width + x) * 4 + c]
    };
    // Horizontal pass into f32.
    let mut hpass = vec![0f32; pixels.len()];
    for y in 0..height {
        for x in 0..width {
            for c in 0..4 {
                let mut acc = 0.0f32;
                for (ki, w) in weights.iter().enumerate() {
                    let dx = ki as i32 - radius as i32;
                    let sx = (x as i32 + dx).clamp(0, width as i32 - 1) as usize;
                    acc += w * pixels[(y * width + sx) * 4 + c] as f32;
                }
                hpass[(y * width + x) * 4 + c] = acc;
            }
        }
    }
    // Vertical pass, rounding once at the end.
    let mut out = vec![0u8; pixels.len()];
    for y in 0..height {
        for x in 0..width {
            for c in 0..4 {
                let mut acc = 0.0f32;
                for (ki, w) in weights.iter().enumerate() {
                    let dy = ki as i32 - radius as i32;
                    acc += w * at(&hpass, x as i32, y as i32 + dy, c);
                }
                out[(y * width + x) * 4 + c] = acc.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Ok(out)
}

/// Sobel edge detection over an RGBA buffer. The image is reduced
/// to luminance first, then the 3x3 Sobel X and Y gradients are
/// combined as `min(255, sqrt(gx^2 + gy^2))`. Output is gray RGB
/// with alpha 255. Edges clamp to the nearest pixel.
pub fn sobel_rgba(width: usize, height: usize, pixels: &[u8]) -> Result<Vec<u8>, MetalError> {
    check_pixels(width, height, pixels)?;
    let lum = |x: i32, y: i32| -> f32 {
        let x = x.clamp(0, width as i32 - 1) as usize;
        let y = y.clamp(0, height as i32 - 1) as usize;
        let off = (y * width + x) * 4;
        0.299 * pixels[off] as f32 + 0.587 * pixels[off + 1] as f32 + 0.114 * pixels[off + 2] as f32
    };
    let mut out = vec![0u8; pixels.len()];
    for y in 0..height {
        for x in 0..width {
            let x = x as i32;
            let y = y as i32;
            let gx = -lum(x - 1, y - 1) + lum(x + 1, y - 1)
                - 2.0 * lum(x - 1, y)
                + 2.0 * lum(x + 1, y)
                - lum(x - 1, y + 1)
                + lum(x + 1, y + 1);
            let gy = -lum(x - 1, y - 1) - 2.0 * lum(x, y - 1) - lum(x + 1, y - 1)
                + lum(x - 1, y + 1)
                + 2.0 * lum(x, y + 1)
                + lum(x + 1, y + 1);
            let mag = (gx * gx + gy * gy).sqrt().min(255.0).round() as u8;
            let off = ((y as usize) * width + x as usize) * 4;
            out[off] = mag;
            out[off + 1] = mag;
            out[off + 2] = mag;
            out[off + 3] = 255;
        }
    }
    Ok(out)
}

/// Per-channel histogram: one count vector per channel, each
/// `bins` long. A value `v` lands in bin `v * bins / 256`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MpsHistogram {
    pub red: Vec<u32>,
    pub green: Vec<u32>,
    pub blue: Vec<u32>,
    pub alpha: Vec<u32>,
}

pub fn histogram_rgba(
    width: usize,
    height: usize,
    pixels: &[u8],
    bins: usize,
) -> Result<MpsHistogram, MetalError> {
    check_pixels(width, height, pixels)?;
    if bins == 0 || bins > 256 {
        return Err(MetalError::InvalidSize { length: bins });
    }
    let mut hist = MpsHistogram {
        red: vec![0; bins],
        green: vec![0; bins],
        blue: vec![0; bins],
        alpha: vec![0; bins],
    };
    for px in pixels.chunks_exact(4) {
        hist.red[px[0] as usize * bins / 256] += 1;
        hist.green[px[1] as usize * bins / 256] += 1;
        hist.blue[px[2] as usize * bins / 256] += 1;
        hist.alpha[px[3] as usize * bins / 256] += 1;
    }
    Ok(hist)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaussian_blur_spreads_a_single_white_pixel() {
        // 3x3, white center, black elsewhere, sigma 0.5, radius 2.
        // Kernel: k0 0.7866, k1 0.1065, k2 0.0003. Center after two
        // passes is 0.7866^2 * 255 = 158; edge-mid 21; corner 3.
        let mut pixels = vec![0u8; 3 * 3 * 4];
        for i in 0..9 {
            pixels[i * 4 + 3] = 255;
        }
        pixels[(1 * 3 + 1) * 4] = 255;
        pixels[(1 * 3 + 1) * 4 + 1] = 255;
        pixels[(1 * 3 + 1) * 4 + 2] = 255;
        let out = gaussian_blur_rgba(3, 3, &pixels, 0.5).unwrap();
        let px = |x: usize, y: usize| -> [u8; 4] {
            let off = (y * 3 + x) * 4;
            [out[off], out[off + 1], out[off + 2], out[off + 3]]
        };
        assert_eq!(px(1, 1), [158, 158, 158, 255]);
        assert_eq!(px(2, 1), [21, 21, 21, 255]);
        assert_eq!(px(0, 0), [3, 3, 3, 255]);
        assert_eq!(px(0, 1), [21, 21, 21, 255]);
    }

    #[test]
    fn gaussian_blur_rejects_bad_input() {
        assert!(gaussian_blur_rgba(2, 2, &[0; 15], 1.0).is_err());
        assert!(gaussian_blur_rgba(2, 2, &[0; 16], 0.0).is_err());
        assert!(gaussian_blur_rgba(0, 2, &[], 1.0).is_err());
    }

    #[test]
    fn sobel_finds_a_vertical_edge() {
        // Left half black, right half white.
        let mut pixels = vec![0u8; 4 * 4 * 4];
        for y in 0..4 {
            for x in 2..4 {
                let off = (y * 4 + x) * 4;
                pixels[off] = 255;
                pixels[off + 1] = 255;
                pixels[off + 2] = 255;
                pixels[off + 3] = 255;
            }
            for x in 0..2 {
                pixels[(y * 4 + x) * 4 + 3] = 255;
            }
        }
        let out = sobel_rgba(4, 4, &pixels).unwrap();
        let mag = |x: usize, y: usize| -> u8 {
            out[(y * 4 + x) * 4]
        };
        assert_eq!(mag(1, 1), 255);
        assert_eq!(mag(2, 1), 255);
        assert_eq!(mag(0, 1), 0);
        assert_eq!(mag(3, 1), 0);
        assert_eq!(mag(1, 0), 255);
        // Alpha is always 255.
        assert_eq!(out[(1 * 4 + 1) * 4 + 3], 255);
    }

    #[test]
    fn sobel_flat_image_is_zero() {
        let pixels = vec![128u8; 3 * 3 * 4];
        let out = sobel_rgba(3, 3, &pixels).unwrap();
        assert!(out.chunks_exact(4).all(|p| p[0] == 0 && p[3] == 255));
    }

    #[test]
    fn histogram_counts_per_channel() {
        let pixels = vec![
            0, 0, 0, 255, 255, 255, 255, 255, 128, 64, 32, 255, 255, 0, 128, 255,
        ];
        let h = histogram_rgba(2, 2, &pixels, 4).unwrap();
        assert_eq!(h.red, vec![1, 0, 1, 2]);
        assert_eq!(h.green, vec![2, 1, 0, 1]);
        assert_eq!(h.blue, vec![2, 0, 1, 1]);
        assert_eq!(h.alpha, vec![0, 0, 0, 4]);
        assert!(histogram_rgba(2, 2, &pixels, 0).is_err());
        assert!(histogram_rgba(2, 2, &pixels, 257).is_err());
    }
}
