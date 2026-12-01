//! CoreText-compatible text layout on the test font.
//!
//! `CTFramesetter` breaks a string into lines at a width using the
//! `CGFont` advance metrics (0.6 * size per glyph, 0.3 * size per
//! space), so line breaks are deterministic. This is layout only:
//! drawing uses `CGContext::draw_text`.

use crate::{CGError, CGFont};

/// A CoreText font: name and point size, with the test-font
/// metrics from `CGFont`.
#[derive(Debug, Clone)]
pub struct CTFont {
    font: CGFont,
}

impl CTFont {
    pub fn new(name: &str, size: f32) -> Self {
        Self {
            font: CGFont::new(name, size),
        }
    }

    pub fn test_font(size: f32) -> Self {
        Self {
            font: CGFont::test_font(size),
        }
    }

    pub fn name(&self) -> &str {
        &self.font.name
    }

    pub fn size(&self) -> f32 {
        self.font.size
    }

    pub fn ascent(&self) -> f32 {
        self.font.ascent()
    }

    pub fn descent(&self) -> f32 {
        self.font.descent()
    }

    pub fn cap_height(&self) -> f32 {
        self.font.cap_height()
    }

    pub fn line_height(&self) -> f32 {
        self.font.line_height()
    }

    pub fn advance(&self, ch: char) -> f32 {
        self.font.advance(ch)
    }

    pub fn measure_text(&self, text: &str) -> f32 {
        self.font.measure_text(text)
    }
}

/// One laid-out line: its text, its width in points, and the
/// byte range it covers in the source string.
#[derive(Debug, Clone, PartialEq)]
pub struct CTLine {
    pub text: String,
    pub width: f32,
    pub range: (usize, usize),
}

impl CTLine {
    /// Truncate this line to `width` with an ellipsis: characters
    /// are dropped from the end until the text plus "…" fits.
    /// Returns the line unchanged when it already fits.
    pub fn truncated(&self, width: f32, font: &CTFont) -> String {
        if self.width <= width {
            return self.text.clone();
        }
        let ellipsis = font.advance('…');
        let mut kept = String::new();
        let mut w = 0.0;
        for ch in self.text.chars() {
            let adv = font.advance(ch);
            if w + adv + ellipsis > width {
                break;
            }
            w += adv;
            kept.push(ch);
        }
        while kept.ends_with(' ') {
            kept.pop();
        }
        kept.push('…');
        kept
    }
}

/// Breaks text into lines at a width.
#[derive(Debug, Clone)]
pub struct CTFramesetter {
    font: CTFont,
}

impl CTFramesetter {
    pub fn new(font: CTFont) -> Self {
        Self { font }
    }

    pub fn font(&self) -> &CTFont {
        &self.font
    }

    /// Break `text` into lines no wider than `width`. Words stay
    /// together when they fit; a word wider than the line is split
    /// across lines by character. Empty text yields no lines.
    /// Newlines in the text force a break.
    pub fn create_frame(&self, text: &str, width: f32) -> Result<Vec<CTLine>, CGError> {
        if width <= 0.0 {
            return Err(CGError::InvalidSize {
                width: 0,
                height: 0,
            });
        }
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let mut lines = Vec::new();
        for paragraph in text.split('\n') {
            lines.extend(self.break_paragraph(paragraph, width));
        }
        Ok(lines)
    }

    fn break_paragraph(&self, paragraph: &str, width: f32) -> Vec<CTLine> {
        let mut lines = Vec::new();
        let mut current = String::new();
        let mut current_width = 0.0f32;
        let mut current_start = 0usize;
        let mut offset = 0usize;
        // `split_inclusive(' ')` keeps the trailing space on each
        // word, so widths and byte offsets stay exact.
        for word in paragraph.split_inclusive(' ') {
            let word_width = self.font.measure_text(word);
            if !current.is_empty() && current_width + word_width > width {
                lines.push(CTLine {
                    text: current.clone(),
                    width: current_width,
                    range: (current_start, offset),
                });
                current.clear();
                current_width = 0.0;
                current_start = offset;
            }
            if word_width > width {
                // Split the long word across lines by character.
                let mut rest = word;
                let mut rest_offset = offset;
                while !rest.is_empty() {
                    let mut take = 0usize;
                    let mut w = 0.0f32;
                    for ch in rest.chars() {
                        let adv = self.font.advance(ch);
                        if current_width + w + adv > width && (take > 0 || !current.is_empty())
                        {
                            break;
                        }
                        w += adv;
                        take += ch.len_utf8();
                    }
                    if take == 0 {
                        take = rest.chars().next().unwrap().len_utf8();
                    }
                    let (head, tail) = rest.split_at(take);
                    current.push_str(head);
                    current_width += self.font.measure_text(head);
                    rest = tail;
                    rest_offset += take;
                    if !rest.is_empty() {
                        lines.push(CTLine {
                            text: current.clone(),
                            width: current_width,
                            range: (current_start, rest_offset),
                        });
                        current.clear();
                        current_width = 0.0;
                        current_start = rest_offset;
                    }
                }
            } else {
                current.push_str(word);
                current_width += word_width;
            }
            offset += word.len();
        }
        if !current.is_empty() || paragraph.is_empty() {
            lines.push(CTLine {
                text: current,
                width: current_width,
                range: (current_start, offset),
            });
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font() -> CTFont {
        CTFont::test_font(10.0)
    }

    #[test]
    fn breaks_on_word_boundaries() {
        // Width fits "hello " plus half of "world", so the
        // second word wraps. Widths come from the font itself.
        let f = font();
        let w_hello = f.measure_text("hello ");
        let w_world = f.measure_text("world");
        let fs = CTFramesetter::new(font());
        let lines = fs
            .create_frame("hello world", w_hello + w_world / 2.0)
            .unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "hello ");
        assert_eq!(lines[0].width, w_hello);
        assert_eq!(lines[1].text, "world");
        assert_eq!(lines[1].width, w_world);
        assert_eq!(lines[0].range, (0, 6));
        assert_eq!(lines[1].range, (6, 11));
    }

    #[test]
    fn sentence_breaks_into_three_lines() {
        // Width fits "hello world " and "this is a " but neither
        // with the next word appended.
        let f = font();
        let width = f
            .measure_text("hello world ")
            .max(f.measure_text("this is a "))
            + 0.5;
        assert!(f.measure_text("hello world this ") > width);
        assert!(f.measure_text("this is a test") > width);
        let fs = CTFramesetter::new(font());
        let lines = fs
            .create_frame("hello world this is a test", width)
            .unwrap();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].text, "hello world ");
        assert_eq!(lines[1].text, "this is a ");
        assert_eq!(lines[2].text, "test");
    }

    #[test]
    fn one_line_when_it_fits() {
        let f = font();
        let width = f.measure_text("hello world");
        let fs = CTFramesetter::new(font());
        let lines = fs.create_frame("hello world", width).unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "hello world");
        assert_eq!(lines[0].width, width);
    }

    #[test]
    fn long_word_splits_by_character() {
        // Width fits "abc" plus a sliver, so the word splits
        // into greedy per-character lines.
        let f = font();
        let width = f.measure_text("abc") + 0.1;
        let fs = CTFramesetter::new(font());
        let lines = fs.create_frame("abcdefghij", width).unwrap();
        assert_eq!(lines[0].text, "abc");
        // Every line fits the width, and the lines reassemble
        // the original word.
        for line in &lines {
            assert!(line.width <= width + 0.001, "line {:?} overflows", line.text);
        }
        let joined: String = lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(joined, "abcdefghij");
        assert!(lines.len() >= 3);
    }

    #[test]
    fn newlines_force_breaks_and_empty_is_empty() {
        let fs = CTFramesetter::new(font());
        let lines = fs.create_frame("ab\ncd", 100.0).unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "ab");
        assert_eq!(lines[1].text, "cd");
        assert!(fs.create_frame("", 100.0).unwrap().is_empty());
        assert!(fs.create_frame("ab", 0.0).is_err());
    }

    #[test]
    fn truncation_keeps_ellipsis_inside_width() {
        let fs = CTFramesetter::new(font());
        let lines = fs.create_frame("hello world", 100.0).unwrap();
        assert_eq!(lines.len(), 1);
        let line = &lines[0];
        assert_eq!(line.truncated(100.0, &font()), "hello world");
        // Width 40: "hell…" is 24 + 6 = 30, "hello…" is 30 + 6 = 36.
        assert_eq!(line.truncated(40.0, &font()), "hello…");
        assert_eq!(line.truncated(30.0, &font()), "hell…");
        // A width narrower than the ellipsis still yields "…".
        assert_eq!(line.truncated(3.0, &font()), "…");
    }
}
