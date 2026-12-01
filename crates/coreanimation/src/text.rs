//! CATextLayer: a layer that draws a string. The text, font,
//! size, color, and alignment are recorded; glyph layout is the
//! text system's job, not this layer's.

use coregraphics::CGColor;

/// Horizontal text alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlignment {
    Left,
    Center,
    Right,
    Justified,
    Natural,
}

/// A text layer: a string plus its drawing attributes.
#[derive(Debug, Clone)]
pub struct CATextLayer {
    pub string: String,
    pub font_size: f32,
    pub foreground_color: Option<CGColor>,
    pub alignment: TextAlignment,
    /// Wrap lines at the layer width instead of truncating.
    pub wrapped: bool,
    /// Truncate the tail with an ellipsis when not wrapped.
    pub truncation: bool,
}

impl CATextLayer {
    pub fn new(string: &str) -> Self {
        Self {
            string: string.to_string(),
            font_size: 17.0,
            foreground_color: None,
            alignment: TextAlignment::Natural,
            wrapped: false,
            truncation: true,
        }
    }

    /// Font size must be positive.
    pub fn set_font_size(&mut self, size: f32) -> Result<(), super::AnimationError> {
        if !(size > 0.0) {
            return Err(super::AnimationError::InvalidDuration(size as f64));
        }
        self.font_size = size;
        Ok(())
    }

    /// Estimated line count for a width, using a rough average
    /// glyph width of 0.5 em. Only an estimate: real layout needs
    /// a font.
    pub fn estimated_lines(&self, width: f32) -> usize {
        if width <= 0.0 || self.string.is_empty() {
            return if self.string.is_empty() { 0 } else { 1 };
        }
        let glyph_w = self.font_size * 0.5;
        let chars_per_line = (width / glyph_w).max(1.0) as usize;
        let chars = self.string.chars().count();
        if self.wrapped {
            chars.div_ceil(chars_per_line).max(1)
        } else {
            1
        }
    }

    /// The string as drawn when truncated to one line at `width`.
    pub fn truncated_string(&self, width: f32) -> String {
        if self.wrapped || !self.truncation {
            return self.string.clone();
        }
        let glyph_w = self.font_size * 0.5;
        let max_chars = ((width / glyph_w) as usize).saturating_sub(1);
        let chars: Vec<char> = self.string.chars().collect();
        if chars.len() <= max_chars {
            self.string.clone()
        } else {
            let mut s: String = chars.iter().take(max_chars).collect();
            s.push('…');
            s
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_layer_lines_and_truncation() {
        let mut t = CATextLayer::new("Hello, world");
        assert!(t.set_font_size(0.0).is_err());
        t.set_font_size(10.0).unwrap();
        assert_eq!(t.estimated_lines(100.0), 1);
        t.wrapped = true;
        assert_eq!(t.estimated_lines(25.0), 3);
        t.wrapped = false;
        assert_eq!(t.truncated_string(25.0), "Hell…");
        assert_eq!(t.truncated_string(1000.0), "Hello, world");
        let empty = CATextLayer::new("");
        assert_eq!(empty.estimated_lines(100.0), 0);
    }
}
