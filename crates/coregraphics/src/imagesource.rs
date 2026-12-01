//! `CGImageSource`: image metadata, frames, and thumbnails.
//!
//! Milestone 36. An image source wraps encoded image bytes: it
//! reports the frame count (1 for a still PNG), the image
//! properties (width, height, color model), and decodes frames
//! and thumbnails on demand. Decoding uses the `image` crate,
//! the same decoder the photos crate uses. A thumbnail is a
//! nearest-neighbor downscale of the full frame, so its pixels
//! are exact samples of the source, not an interpolated blur.

use crate::{CGError, CGImage};

/// Metadata for one frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CGImageProperties {
    pub width: usize,
    pub height: usize,
    /// Color model string, e.g. `RGB` or `Gray`.
    pub color_model: String,
    /// Bits per component.
    pub bits_per_component: u8,
}

impl CGImageProperties {
    pub fn pixel_count(&self) -> usize {
        self.width * self.height
    }
}

/// An image source over encoded bytes. PNG is decoded; other
/// formats are a typed error, the way the photos crate treats
/// JPEG.
pub struct CGImageSource {
    bytes: Vec<u8>,
    properties: CGImageProperties,
}

impl CGImageSource {
    /// Create a source from PNG bytes. The header is parsed now
    /// so properties are available without decoding the pixels.
    pub fn from_png_bytes(bytes: &[u8]) -> Result<Self, CGError> {
        let properties = read_png_properties(bytes)?;
        Ok(Self {
            bytes: bytes.to_vec(),
            properties,
        })
    }

    /// Number of frames: 1 for a still PNG.
    pub fn frame_count(&self) -> usize {
        1
    }

    pub fn properties(&self) -> &CGImageProperties {
        &self.properties
    }

    /// Properties for frame `index`. Only frame 0 exists.
    pub fn properties_at_index(&self, index: usize) -> Option<&CGImageProperties> {
        if index == 0 {
            Some(&self.properties)
        } else {
            None
        }
    }

    /// Decode frame `index` into a `CGImage`. Only frame 0
    /// exists.
    pub fn image_at_index(&self, index: usize) -> Result<CGImage, CGError> {
        if index != 0 {
            return Err(CGError::InvalidImageData {
                expected: 1,
                got: index,
            });
        }
        decode_png(&self.bytes)
    }

    /// A thumbnail of frame 0, scaled to fit inside
    /// `max_dimension` on its longest side, keeping the aspect
    /// ratio. A source already smaller than the limit is returned
    /// at full size. Pixels are nearest-neighbor samples, so a
    /// solid-color source stays exactly that color.
    pub fn thumbnail(&self, max_dimension: usize) -> Result<CGImage, CGError> {
        let full = self.image_at_index(0)?;
        let longest = full.width.max(full.height);
        if longest <= max_dimension || max_dimension == 0 {
            return Ok(full);
        }
        let scale = max_dimension as f32 / longest as f32;
        let width = ((full.width as f32 * scale).round() as usize).max(1);
        let height = ((full.height as f32 * scale).round() as usize).max(1);
        let mut pixels = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                let sx = ((x as f32 / scale) as usize).min(full.width - 1);
                let sy = ((y as f32 / scale) as usize).min(full.height - 1);
                pixels.extend_from_slice(&full.pixel(sx, sy).unwrap_or([0, 0, 0, 0]));
            }
        }
        CGImage::new(width, height, pixels)
    }
}

/// Read the PNG IHDR chunk: width, height, bit depth, color
/// type. The header is 8 signature bytes plus a 25-byte IHDR
/// chunk (length, type, 13 data bytes, CRC).
fn read_png_properties(bytes: &[u8]) -> Result<CGImageProperties, CGError> {
    const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    let invalid = || CGError::InvalidImageData {
        expected: 33,
        got: bytes.len(),
    };
    if bytes.len() < 33 || bytes[..8] != *SIGNATURE {
        return Err(invalid());
    }
    if &bytes[12..16] != b"IHDR" {
        return Err(invalid());
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap()) as usize;
    let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap()) as usize;
    let bit_depth = bytes[24];
    let color_type = bytes[25];
    if width == 0 || height == 0 {
        return Err(invalid());
    }
    let color_model = match color_type {
        0 => "Gray",
        2 => "RGB",
        3 => "Palette",
        4 => "GrayAlpha",
        6 => "RGB",
        _ => return Err(invalid()),
    };
    Ok(CGImageProperties {
        width,
        height,
        color_model: color_model.to_string(),
        bits_per_component: bit_depth,
    })
}

fn decode_png(bytes: &[u8]) -> Result<CGImage, CGError> {
    let decoded = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map_err(|_| CGError::InvalidImageData {
            expected: 0,
            got: bytes.len(),
        })?;
    let rgba = decoded.to_rgba8();
    CGImage::new(
        rgba.width() as usize,
        rgba.height() as usize,
        rgba.into_raw(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CGColor, CGContext, CGRect};

    fn test_png() -> Vec<u8> {
        let mut ctx = CGContext::new(4, 2).unwrap();
        ctx.set_fill_color(CGColor::red());
        ctx.fill_rect(CGRect::new(0.0, 0.0, 2.0, 2.0));
        ctx.set_fill_color(CGColor::blue());
        ctx.fill_rect(CGRect::new(2.0, 0.0, 2.0, 2.0));
        ctx.to_png_bytes()
    }

    #[test]
    fn properties_come_from_the_ihdr_chunk() {
        let source = CGImageSource::from_png_bytes(&test_png()).unwrap();
        assert_eq!(source.frame_count(), 1);
        assert_eq!(source.properties().width, 4);
        assert_eq!(source.properties().height, 2);
        assert_eq!(source.properties().color_model, "RGB");
        assert_eq!(source.properties().pixel_count(), 8);
        assert!(source.properties_at_index(0).is_some());
        assert!(source.properties_at_index(1).is_none());
    }

    #[test]
    fn image_at_index_decodes_exact_pixels() {
        let source = CGImageSource::from_png_bytes(&test_png()).unwrap();
        let image = source.image_at_index(0).unwrap();
        assert_eq!(image.width, 4);
        assert_eq!(image.height, 2);
        assert_eq!(image.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(image.pixel(3, 1), Some([0, 0, 255, 255]));
        assert!(source.image_at_index(1).is_err());
    }

    #[test]
    fn thumbnail_downscales_keeping_aspect() {
        let source = CGImageSource::from_png_bytes(&test_png()).unwrap();
        let thumb = source.thumbnail(2).unwrap();
        assert_eq!(thumb.width, 2);
        assert_eq!(thumb.height, 1);
        assert_eq!(thumb.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(thumb.pixel(1, 0), Some([0, 0, 255, 255]));
        // Already smaller than the limit: full size back.
        let full = source.thumbnail(100).unwrap();
        assert_eq!(full.width, 4);
        assert_eq!(full.height, 2);
    }

    #[test]
    fn garbage_bytes_are_rejected() {
        assert!(CGImageSource::from_png_bytes(b"not a png").is_err());
        assert!(CGImageSource::from_png_bytes(&[]).is_err());
    }
}
