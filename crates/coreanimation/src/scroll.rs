//! CAScrollLayer: a layer whose content is larger than its
//! bounds and scrolls. The scroll offset is tracked and clamped
//! to the content size; rendering the visible window is the
//! compositor's job.

use coregraphics::{CGPoint, CGRect};

/// Which directions the layer scrolls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollMode {
    None,
    Vertical,
    Horizontal,
    Both,
}

/// A scroll layer: a content rect and a viewport offset into it.
#[derive(Debug, Clone)]
pub struct CAScrollLayer {
    /// Full content size, in points.
    pub content_size: (f32, f32),
    /// Viewport size (the layer bounds), in points.
    pub viewport_size: (f32, f32),
    /// Current offset into the content.
    pub scroll_offset: CGPoint,
    pub scroll_mode: ScrollMode,
}

impl CAScrollLayer {
    pub fn new(content_size: (f32, f32), viewport_size: (f32, f32)) -> Self {
        Self {
            content_size,
            viewport_size,
            scroll_offset: CGPoint::new(0.0, 0.0),
            scroll_mode: ScrollMode::Both,
        }
    }

    fn max_offset(&self) -> (f32, f32) {
        (
            (self.content_size.0 - self.viewport_size.0).max(0.0),
            (self.content_size.1 - self.viewport_size.1).max(0.0),
        )
    }

    /// Scroll to an offset, clamped to the content and to the
    /// allowed directions.
    pub fn scroll_to(&mut self, offset: CGPoint) {
        let (max_x, max_y) = self.max_offset();
        let mut x = offset.x.clamp(0.0, max_x);
        let mut y = offset.y.clamp(0.0, max_y);
        match self.scroll_mode {
            ScrollMode::None => {
                x = 0.0;
                y = 0.0;
            }
            ScrollMode::Vertical => x = 0.0,
            ScrollMode::Horizontal => y = 0.0,
            ScrollMode::Both => {}
        }
        self.scroll_offset = CGPoint::new(x, y);
    }

    /// Scroll just enough to bring `rect` fully into view.
    pub fn scroll_rect_to_visible(&mut self, rect: CGRect) {
        let mut x = self.scroll_offset.x;
        let mut y = self.scroll_offset.y;
        if rect.x() < x {
            x = rect.x();
        } else if rect.x() + rect.width() > x + self.viewport_size.0 {
            x = rect.x() + rect.width() - self.viewport_size.0;
        }
        if rect.y() < y {
            y = rect.y();
        } else if rect.y() + rect.height() > y + self.viewport_size.1 {
            y = rect.y() + rect.height() - self.viewport_size.1;
        }
        self.scroll_to(CGPoint::new(x, y));
    }

    /// The visible window into the content.
    pub fn visible_rect(&self) -> CGRect {
        CGRect::new(
            self.scroll_offset.x,
            self.scroll_offset.y,
            self.viewport_size.0,
            self.viewport_size.1,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_clamps_and_reveals() {
        let mut s = CAScrollLayer::new((200.0, 400.0), (100.0, 100.0));
        s.scroll_to(CGPoint::new(500.0, 500.0));
        assert_eq!(s.scroll_offset.x, 100.0);
        assert_eq!(s.scroll_offset.y, 300.0);
        s.scroll_to(CGPoint::new(-10.0, -10.0));
        assert_eq!(s.scroll_offset.x, 0.0);
        assert_eq!(s.scroll_offset.y, 0.0);
        s.scroll_rect_to_visible(CGRect::new(150.0, 350.0, 20.0, 20.0));
        assert_eq!(s.scroll_offset.x, 70.0);
        assert_eq!(s.scroll_offset.y, 270.0);
        let vis = s.visible_rect();
        assert_eq!(vis.x(), 70.0);
        assert_eq!(vis.width(), 100.0);

        let mut v = CAScrollLayer::new((200.0, 400.0), (100.0, 100.0));
        v.scroll_mode = ScrollMode::Vertical;
        v.scroll_to(CGPoint::new(50.0, 50.0));
        assert_eq!(v.scroll_offset.x, 0.0);
        assert_eq!(v.scroll_offset.y, 50.0);
    }
}
