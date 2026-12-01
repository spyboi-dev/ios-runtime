//! `CGPattern`: tiled pattern fills.
//!
//! Milestone 36. A pattern is a tile: a fixed-size cell the
//! caller paints once with a callback, then the context repeats
//! across a rectangle. The callback receives a fresh context
//! exactly the tile's size and paints into it; `tile_image`
//! renders that once, and `fill_rect_with_pattern` stamps the
//! tile over the target rect, clipping to the context bounds.
//! A pattern with a zero-sized tile is rejected, matching the
//! way CoreGraphics rejects a degenerate pattern.

use crate::{CGContext, CGError, CGImage, CGRect};

/// A pattern: one tile, painted by a callback.
pub struct CGPattern {
    pub tile_width: usize,
    pub tile_height: usize,
    draw: Box<dyn Fn(&mut CGContext)>,
}

impl CGPattern {
    /// Create a pattern. The tile must be at least 1x1 and at
    /// most 4096 on a side.
    pub fn new(
        tile_width: usize,
        tile_height: usize,
        draw: Box<dyn Fn(&mut CGContext)>,
    ) -> Result<Self, CGError> {
        if tile_width == 0
            || tile_height == 0
            || tile_width > 4096
            || tile_height > 4096
        {
            return Err(CGError::InvalidSize {
                width: tile_width,
                height: tile_height,
            });
        }
        Ok(Self {
            tile_width,
            tile_height,
            draw,
        })
    }

    /// Render the tile once, by running the callback into a
    /// tile-sized context.
    pub fn tile_image(&self) -> CGImage {
        let mut ctx = CGContext::new(self.tile_width, self.tile_height)
            .expect("tile size was validated at creation");
        (self.draw)(&mut ctx);
        CGImage::from_context(&ctx)
    }
}

/// Fill `rect` with `pattern`, tiling from the rect's origin.
/// Partial tiles at the far edges are clipped by the context.
pub fn fill_rect_with_pattern(ctx: &mut CGContext, rect: CGRect, pattern: &CGPattern) {
    let tile = pattern.tile_image();
    let tw = pattern.tile_width as f32;
    let th = pattern.tile_height as f32;
    let mut ty = rect.y();
    while ty < rect.max_y() {
        let mut tx = rect.x();
        while tx < rect.max_x() {
            let tile_rect = CGRect::new(tx, ty, tw, th);
            ctx.draw_image(&tile, tile_rect);
            tx += tw;
        }
        ty += th;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CGColor;

    fn checker_tile() -> CGPattern {
        CGPattern::new(2, 2, Box::new(|ctx: &mut CGContext| {
            ctx.set_fill_color(CGColor::red());
            ctx.fill_rect(CGRect::new(0.0, 0.0, 1.0, 1.0));
            ctx.fill_rect(CGRect::new(1.0, 1.0, 1.0, 1.0));
            ctx.set_fill_color(CGColor::blue());
            ctx.fill_rect(CGRect::new(1.0, 0.0, 1.0, 1.0));
            ctx.fill_rect(CGRect::new(0.0, 1.0, 1.0, 1.0));
        }))
        .unwrap()
    }

    #[test]
    fn tile_image_renders_the_callback_once() {
        let pattern = checker_tile();
        let tile = pattern.tile_image();
        assert_eq!(tile.width, 2);
        assert_eq!(tile.height, 2);
        assert_eq!(tile.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(tile.pixel(1, 0), Some([0, 0, 255, 255]));
        assert_eq!(tile.pixel(0, 1), Some([0, 0, 255, 255]));
        assert_eq!(tile.pixel(1, 1), Some([255, 0, 0, 255]));
    }

    #[test]
    fn fill_repeats_the_tile_across_the_rect() {
        let mut ctx = CGContext::new(6, 4).unwrap();
        let pattern = checker_tile();
        fill_rect_with_pattern(&mut ctx, CGRect::new(0.0, 0.0, 6.0, 4.0), &pattern);
        // Tile repeats every 2 pixels in both axes.
        assert_eq!(ctx.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(ctx.pixel(2, 0), Some([255, 0, 0, 255]));
        assert_eq!(ctx.pixel(3, 1), Some([255, 0, 0, 255]));
        assert_eq!(ctx.pixel(1, 2), Some([0, 0, 255, 255]));
        assert_eq!(ctx.pixel(5, 3), Some([255, 0, 0, 255]));
    }

    #[test]
    fn fill_clips_to_the_rect_and_the_context() {
        let mut ctx = CGContext::new(4, 4).unwrap();
        let pattern = checker_tile();
        fill_rect_with_pattern(&mut ctx, CGRect::new(1.0, 1.0, 2.0, 2.0), &pattern);
        assert_eq!(ctx.pixel(0, 0), Some([0, 0, 0, 0]));
        assert_eq!(ctx.pixel(1, 1), Some([255, 0, 0, 255]));
        assert_eq!(ctx.pixel(2, 2), Some([255, 0, 0, 255]));
        assert_eq!(ctx.pixel(3, 3), Some([0, 0, 0, 0]));
    }

    #[test]
    fn zero_sized_tile_is_rejected() {
        assert!(CGPattern::new(0, 2, Box::new(|_| {})).is_err());
        assert!(CGPattern::new(2, 0, Box::new(|_| {})).is_err());
    }
}
