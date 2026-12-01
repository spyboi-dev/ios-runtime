//! CATiledLayer: a layer that draws in tiles.
//!
//! A tiled layer splits its content into square tiles and draws
//! only the tiles a rect needs, at the requested level of detail.
//! Each level halves the resolution: a tile at level `n` covers
//! `tile_size * 2^n` points. Drawing is recorded, not rendered:
//! `draw_tile` marks a tile drawn, and the layer remembers which
//! tiles are already drawn so a second request for the same tile
//! is a no-op.

use coregraphics::CGRect;

/// A tiled layer.
#[derive(Debug, Clone)]
pub struct CATiledLayer {
    pub tile_width: f64,
    pub tile_height: f64,
    pub levels_of_detail: u32,
    pub levels_of_detail_bias: u32,
    drawn: Vec<(u32, i32, i32)>,
}

impl CATiledLayer {
    pub fn new(tile_width: f64, tile_height: f64) -> Self {
        Self {
            tile_width,
            tile_height,
            levels_of_detail: 1,
            levels_of_detail_bias: 0,
            drawn: Vec::new(),
        }
    }

    pub fn with_levels(mut self, levels: u32, bias: u32) -> Self {
        self.levels_of_detail = levels.max(1);
        self.levels_of_detail_bias = bias;
        self
    }

    fn tile_span(&self, level: u32) -> (f64, f64) {
        let scale = 2f64.powi(level as i32);
        (self.tile_width * scale, self.tile_height * scale)
    }

    /// Tile indices covering `rect` at `level`, row-major (y
    /// first, then x). Empty when the rect has no area.
    pub fn tiles_covering(&self, rect: CGRect, level: u32) -> Vec<(i32, i32)> {
        if rect.size.width <= 0.0 || rect.size.height <= 0.0 {
            return Vec::new();
        }
        let (tw, th) = self.tile_span(level);
        let x = rect.origin.x as f64;
        let y = rect.origin.y as f64;
        let w = rect.size.width as f64;
        let h = rect.size.height as f64;
        let x0 = (x / tw).floor() as i32;
        let x1 = ((x + w) / tw).ceil() as i32 - 1;
        let y0 = (y / th).floor() as i32;
        let y1 = ((y + h) / th).ceil() as i32 - 1;
        let mut tiles = Vec::new();
        for y in y0..=y1 {
            for x in x0..=x1 {
                tiles.push((x, y));
            }
        }
        tiles
    }

    /// Mark a tile drawn. Returns true when it was newly drawn,
    /// false when it was already drawn.
    pub fn draw_tile(&mut self, level: u32, x: i32, y: i32) -> bool {
        if self.has_tile(level, x, y) {
            return false;
        }
        self.drawn.push((level, x, y));
        true
    }

    /// Draw every tile a rect needs at a level. Returns how many
    /// tiles were newly drawn.
    pub fn draw_rect(&mut self, rect: CGRect, level: u32) -> usize {
        let tiles = self.tiles_covering(rect, level);
        let mut drawn = 0;
        for (x, y) in tiles {
            if self.draw_tile(level, x, y) {
                drawn += 1;
            }
        }
        drawn
    }

    pub fn has_tile(&self, level: u32, x: i32, y: i32) -> bool {
        self.drawn.contains(&(level, x, y))
    }

    pub fn drawn_count(&self) -> usize {
        self.drawn.len()
    }

    pub fn drawn_tiles(&self) -> &[(u32, i32, i32)] {
        &self.drawn
    }

    pub fn clear_drawn(&mut self) {
        self.drawn.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_cover_a_rect() {
        let layer = CATiledLayer::new(256.0, 256.0);
        let tiles = layer.tiles_covering(CGRect::new(0.0, 0.0, 512.0, 256.0), 0);
        assert_eq!(tiles, vec![(0, 0), (1, 0)]);
        // A rect starting mid-tile covers the tiles it touches.
        let tiles = layer.tiles_covering(CGRect::new(200.0, 100.0, 100.0, 100.0), 0);
        assert_eq!(tiles, vec![(0, 0), (1, 0)]);
        // Level 1 doubles the tile span, so the same rect fits one tile.
        let tiles = layer.tiles_covering(CGRect::new(0.0, 0.0, 512.0, 256.0), 1);
        assert_eq!(tiles, vec![(0, 0)]);
        assert!(layer.tiles_covering(CGRect::new(0.0, 0.0, 0.0, 10.0), 0).is_empty());
    }

    #[test]
    fn draw_tile_is_idempotent() {
        let mut layer = CATiledLayer::new(256.0, 256.0);
        assert!(layer.draw_tile(0, 0, 0));
        assert!(!layer.draw_tile(0, 0, 0));
        assert_eq!(layer.drawn_count(), 1);
        assert_eq!(
            layer.draw_rect(CGRect::new(0.0, 0.0, 512.0, 256.0), 0),
            1
        );
        assert_eq!(layer.drawn_count(), 2);
        assert_eq!(
            layer.draw_rect(CGRect::new(0.0, 0.0, 512.0, 256.0), 0),
            0
        );
        layer.clear_drawn();
        assert_eq!(layer.drawn_count(), 0);
    }
}
