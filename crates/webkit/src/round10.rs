//! WebKit round 10 (Milestone 100): JavaScript bridge
//! message-handler routing (WKScriptMessageHandler:
//! named handlers registered per content world, main-
//! frame-only handlers refusing subframe messages, reply
//! handlers with caller-clock timeouts, message-body
//! validation against the JSON value shapes WebKit
//! allows); find-in-page match counting with wrapping
//! next/previous navigation; PDF viewer page layout
//! (continuous-scroll offsets, fit-to-width scaling,
//! visible-page computation, zoom anchoring); and web
//! view snapshot capture planning (rect clamping to the
//! content bounds, scale factors, tiling when a snapshot
//! exceeds the maximum texture size). Clocks are
//! caller-driven so tests are deterministic.

use std::collections::BTreeMap;

use crate::WebError;

fn bridge_err(message: impl Into<String>) -> WebError {
    WebError::JavaScriptError(message.into())
}

// ---------------------------------------------------------------------
// Script message handler routing
// ---------------------------------------------------------------------

/// A message body value, restricted to the shapes
/// WebKit delivers to script message handlers.
#[derive(Debug, Clone, PartialEq)]
pub enum MessageBody10 {
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
    Array(Vec<MessageBody10>),
    Object(Vec<(String, MessageBody10)>),
}

impl MessageBody10 {
    /// Nesting depth; WebKit refuses pathologically
    /// deep bodies rather than recursing forever.
    pub fn depth10(&self) -> usize {
        match self {
            MessageBody10::Array(items) => {
                1 + items.iter().map(|i| i.depth10()).max().unwrap_or(0)
            }
            MessageBody10::Object(pairs) => {
                1 + pairs.iter().map(|(_, v)| v.depth10()).max().unwrap_or(0)
            }
            _ => 0,
        }
    }

    pub fn is_valid10(&self) -> bool {
        if self.depth10() > 32 {
            return false;
        }
        match self {
            MessageBody10::Number(n) => n.is_finite(),
            MessageBody10::Array(items) => items.iter().all(|i| i.is_valid10()),
            MessageBody10::Object(pairs) => pairs.iter().all(|(_, v)| v.is_valid10()),
            _ => true,
        }
    }
}

/// One registered script message handler.
#[derive(Debug, Clone)]
struct Handler10 {
    world: String,
    main_frame_only: bool,
    accepts_replies: bool,
    delivered: u64,
    refused: u64,
}

/// A pending reply expectation for one message.
#[derive(Debug, Clone)]
struct PendingReply10 {
    handler: String,
    deadline: i64,
}

/// Routes script messages to registered handlers.
#[derive(Debug, Default)]
pub struct ScriptMessageRouter10 {
    handlers: BTreeMap<String, Handler10>,
    pending: BTreeMap<u64, PendingReply10>,
    next_id: u64,
    replies: u64,
    timeouts: u64,
}

impl ScriptMessageRouter10 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a handler in a content world. Handler
    /// names must be valid JavaScript identifiers, as
    /// `window.webkit.messageHandlers.<name>` requires.
    pub fn register10(
        &mut self,
        name: &str,
        world: &str,
        main_frame_only: bool,
        accepts_replies: bool,
    ) -> Result<(), WebError> {
        if !is_js_identifier10(name) {
            return Err(bridge_err(format!(
                "handler name {name:?} is not a JavaScript identifier"
            )));
        }
        if self.handlers.contains_key(name) {
            return Err(bridge_err(format!("handler {name} already registered")));
        }
        self.handlers.insert(
            name.to_string(),
            Handler10 {
                world: world.to_string(),
                main_frame_only,
                accepts_replies,
                delivered: 0,
                refused: 0,
            },
        );
        Ok(())
    }

    pub fn unregister10(&mut self, name: &str) -> bool {
        self.handlers.remove(name).is_some()
    }

    /// Deliver a message. Returns the message id when
    /// the handler accepts replies (a reply is then
    /// expected before `now + reply_timeout`), or 0 for
    /// fire-and-forget handlers.
    pub fn post_message10(
        &mut self,
        name: &str,
        world: &str,
        is_main_frame: bool,
        body: &MessageBody10,
        now: i64,
        reply_timeout: i64,
    ) -> Result<u64, WebError> {
        let handler = match self.handlers.get_mut(name) {
            Some(handler) => handler,
            None => return Err(bridge_err(format!("no handler named {name}"))),
        };
        if handler.world != world {
            handler.refused += 1;
            return Err(bridge_err(format!(
                "handler {name} lives in world {}, not {world}",
                handler.world
            )));
        }
        if handler.main_frame_only && !is_main_frame {
            handler.refused += 1;
            return Err(bridge_err(format!(
                "handler {name} refuses subframe messages"
            )));
        }
        if !body.is_valid10() {
            handler.refused += 1;
            return Err(bridge_err("message body is not a valid bridge value"));
        }
        handler.delivered += 1;
        if handler.accepts_replies {
            self.next_id += 1;
            let id = self.next_id;
            self.pending.insert(
                id,
                PendingReply10 {
                    handler: name.to_string(),
                    deadline: now + reply_timeout.max(0),
                },
            );
            Ok(id)
        } else {
            Ok(0)
        }
    }

    /// Answer a pending message. Replying twice, or to
    /// an unknown id, is refused.
    pub fn reply10(&mut self, message_id: u64, now: i64) -> Result<String, WebError> {
        match self.pending.remove(&message_id) {
            Some(pending) => {
                if now > pending.deadline {
                    self.timeouts += 1;
                    return Err(bridge_err(format!(
                        "reply to message {message_id} arrived after its deadline"
                    )));
                }
                self.replies += 1;
                Ok(pending.handler)
            }
            None => Err(bridge_err(format!(
                "no pending message with id {message_id}"
            ))),
        }
    }

    /// Expire pending replies whose deadline passed;
    /// returns how many timed out.
    pub fn expire_replies10(&mut self, now: i64) -> usize {
        let expired: Vec<u64> = self
            .pending
            .iter()
            .filter(|(_, p)| now > p.deadline)
            .map(|(id, _)| *id)
            .collect();
        let count = expired.len();
        for id in expired {
            self.pending.remove(&id);
        }
        self.timeouts += count as u64;
        count
    }

    pub fn delivered10(&self, name: &str) -> u64 {
        self.handlers.get(name).map(|h| h.delivered).unwrap_or(0)
    }

    pub fn refused10(&self, name: &str) -> u64 {
        self.handlers.get(name).map(|h| h.refused).unwrap_or(0)
    }

    pub fn pending_count10(&self) -> usize {
        self.pending.len()
    }

    pub fn reply_count10(&self) -> u64 {
        self.replies
    }

    pub fn timeout_count10(&self) -> u64 {
        self.timeouts
    }
}

fn is_js_identifier10(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' || c == '$' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

// ---------------------------------------------------------------------
// Find in page
// ---------------------------------------------------------------------

/// Find-in-page state over one document's text.
#[derive(Debug)]
pub struct FindInPage10 {
    matches: Vec<(usize, usize)>, // (start, end) byte ranges
    current: Option<usize>,
    wraps: u64,
}

impl FindInPage10 {
    /// Search `text` for `query`. Matches never overlap:
    /// scanning resumes after each match's end.
    pub fn search10(text: &str, query: &str, case_sensitive: bool, whole_word: bool) -> Self {
        let mut matches = Vec::new();
        if !query.is_empty() {
            let haystack = if case_sensitive {
                text.to_string()
            } else {
                text.to_ascii_lowercase()
            };
            let needle = if case_sensitive {
                query.to_string()
            } else {
                query.to_ascii_lowercase()
            };
            let bytes = haystack.as_bytes();
            let mut from = 0usize;
            while let Some(found) = haystack[from..].find(&needle) {
                let start = from + found;
                let end = start + needle.len();
                let word_ok = if whole_word {
                    let before_ok = start == 0 || !is_word_byte10(bytes[start - 1]);
                    let after_ok = end >= bytes.len() || !is_word_byte10(bytes[end]);
                    before_ok && after_ok
                } else {
                    true
                };
                if word_ok {
                    matches.push((start, end));
                    from = end;
                } else {
                    from = start + 1;
                }
            }
        }
        Self {
            current: if matches.is_empty() { None } else { Some(0) },
            matches,
            wraps: 0,
        }
    }

    pub fn match_count10(&self) -> usize {
        self.matches.len()
    }

    /// 1-based position of the current match, for the
    /// "3 of 12" label. 0 when there are no matches.
    pub fn current_position10(&self) -> usize {
        self.current.map(|c| c + 1).unwrap_or(0)
    }

    pub fn current_range10(&self) -> Option<(usize, usize)> {
        self.current.and_then(|c| self.matches.get(c).copied())
    }

    /// Move to the next match, wrapping to the first
    /// after the last.
    pub fn next10(&mut self) -> Option<(usize, usize)> {
        let current = self.current?;
        if current + 1 >= self.matches.len() {
            self.current = Some(0);
            self.wraps += 1;
        } else {
            self.current = Some(current + 1);
        }
        self.current_range10()
    }

    /// Move to the previous match, wrapping to the last
    /// before the first.
    pub fn previous10(&mut self) -> Option<(usize, usize)> {
        let current = self.current?;
        if current == 0 {
            self.current = Some(self.matches.len() - 1);
            self.wraps += 1;
        } else {
            self.current = Some(current - 1);
        }
        self.current_range10()
    }

    /// Jump to the first match at or after `offset`
    /// (where the user's selection sits), wrapping if
    /// every match is before it.
    pub fn jump_to_offset10(&mut self, offset: usize) -> Option<(usize, usize)> {
        if self.matches.is_empty() {
            return None;
        }
        match self.matches.iter().position(|(start, _)| *start >= offset) {
            Some(index) => self.current = Some(index),
            None => {
                self.current = Some(0);
                self.wraps += 1;
            }
        }
        self.current_range10()
    }

    pub fn wrap_count10(&self) -> u64 {
        self.wraps
    }
}

fn is_word_byte10(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

// ---------------------------------------------------------------------
// PDF viewer page layout
// ---------------------------------------------------------------------

/// One PDF page's size in points.
#[derive(Debug, Clone, Copy)]
pub struct PdfPage10 {
    pub width: f64,
    pub height: f64,
}

/// Continuous-scroll PDF layout: pages stacked with a
/// fixed gap, scaled to a viewport width.
#[derive(Debug)]
pub struct PdfLayout10 {
    pages: Vec<PdfPage10>,
    gap: f64,
    scale: f64,
}

impl PdfLayout10 {
    pub fn new(pages: Vec<PdfPage10>, gap: f64) -> Self {
        Self {
            pages,
            gap: gap.max(0.0),
            scale: 1.0,
        }
    }

    /// Fit the widest page to the viewport width.
    pub fn fit_to_width10(&mut self, viewport_width: f64) {
        let widest = self
            .pages
            .iter()
            .map(|p| p.width)
            .fold(0.0f64, f64::max);
        if widest > 0.0 && viewport_width > 0.0 {
            self.scale = viewport_width / widest;
        }
    }

    pub fn set_scale10(&mut self, scale: f64) {
        if scale > 0.0 {
            self.scale = scale;
        }
    }

    pub fn scale10(&self) -> f64 {
        self.scale
    }

    /// Y offset of a page's top edge in scaled points.
    pub fn page_offset10(&self, page: usize) -> Option<f64> {
        if page >= self.pages.len() {
            return None;
        }
        let mut y = 0.0;
        for p in &self.pages[..page] {
            y += p.height * self.scale + self.gap;
        }
        Some(y)
    }

    pub fn total_height10(&self) -> f64 {
        if self.pages.is_empty() {
            return 0.0;
        }
        let pages: f64 = self.pages.iter().map(|p| p.height * self.scale).sum();
        pages + self.gap * (self.pages.len() - 1) as f64
    }

    /// Pages intersecting the viewport
    /// `[scroll_y, scroll_y + viewport_height)`.
    pub fn visible_pages10(&self, scroll_y: f64, viewport_height: f64) -> Vec<usize> {
        let bottom = scroll_y + viewport_height;
        let mut visible = Vec::new();
        let mut y = 0.0;
        for (index, page) in self.pages.iter().enumerate() {
            let page_bottom = y + page.height * self.scale;
            if page_bottom > scroll_y && y < bottom {
                visible.push(index);
            }
            y = page_bottom + self.gap;
        }
        visible
    }

    /// The page containing a scroll offset (the page
    /// indicator's answer), clamped to the document.
    pub fn page_at_offset10(&self, scroll_y: f64) -> Option<usize> {
        if self.pages.is_empty() {
            return None;
        }
        let mut y = 0.0;
        for (index, page) in self.pages.iter().enumerate() {
            let page_bottom = y + page.height * self.scale;
            if scroll_y < page_bottom + self.gap / 2.0 {
                return Some(index);
            }
            y = page_bottom + self.gap;
        }
        Some(self.pages.len() - 1)
    }

    /// Scroll offset that keeps `anchor_y` (a point in
    /// the old scale) at the same viewport position
    /// after zooming to `new_scale`.
    pub fn zoom_anchor_offset10(&self, scroll_y: f64, anchor_viewport_y: f64, new_scale: f64) -> f64 {
        if self.scale <= 0.0 || new_scale <= 0.0 {
            return scroll_y;
        }
        let document_y = scroll_y + anchor_viewport_y;
        let ratio = new_scale / self.scale;
        // Gap does not scale, so scale only the page
        // content portion approximately: pages above the
        // anchor contribute their scaled heights.
        let mut old_y = 0.0;
        let mut new_y = 0.0;
        for page in &self.pages {
            let old_bottom = old_y + page.height * self.scale;
            if document_y <= old_bottom {
                let within = document_y - old_y;
                new_y += within * ratio;
                return (new_y - anchor_viewport_y).max(0.0);
            }
            new_y += page.height * new_scale + self.gap;
            old_y = old_bottom + self.gap;
        }
        (new_y - anchor_viewport_y).max(0.0)
    }
}

// ---------------------------------------------------------------------
// Snapshot capture planning
// ---------------------------------------------------------------------

/// A planned snapshot tile in content coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapshotTile10 {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// A snapshot plan: the clamped rect, the output pixel
/// size, and the tiles needed to capture it.
#[derive(Debug, Clone)]
pub struct SnapshotPlan10 {
    pub rect: SnapshotTile10,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub tiles: Vec<SnapshotTile10>,
    pub after_screen_updates: bool,
}

/// Plan a snapshot of `rect` (content points) inside
/// content of `content_width` x `content_height`, at
/// `scale`, tiling so no tile exceeds `max_texture`
/// pixels on either axis.
pub fn plan_snapshot10(
    rect: SnapshotTile10,
    content_width: f64,
    content_height: f64,
    scale: f64,
    max_texture: u32,
    after_screen_updates: bool,
) -> Result<SnapshotPlan10, WebError> {
    if scale <= 0.0 {
        return Err(bridge_err("snapshot scale must be positive"));
    }
    if max_texture == 0 {
        return Err(bridge_err("max texture size must be positive"));
    }
    // Clamp the rect to the content bounds.
    let x = rect.x.clamp(0.0, content_width);
    let y = rect.y.clamp(0.0, content_height);
    let width = rect.width.min(content_width - x);
    let height = rect.height.min(content_height - y);
    if width <= 0.0 || height <= 0.0 {
        return Err(bridge_err("snapshot rect does not intersect the content"));
    }
    let clamped = SnapshotTile10 {
        x,
        y,
        width,
        height,
    };
    let pixel_width = (width * scale).ceil() as u32;
    let pixel_height = (height * scale).ceil() as u32;
    let tile_points = max_texture as f64 / scale;
    let mut tiles = Vec::new();
    let mut ty = y;
    while ty < y + height {
        let th = tile_points.min(y + height - ty);
        let mut tx = x;
        while tx < x + width {
            let tw = tile_points.min(x + width - tx);
            tiles.push(SnapshotTile10 {
                x: tx,
                y: ty,
                width: tw,
                height: th,
            });
            tx += tw;
        }
        ty += th;
    }
    Ok(SnapshotPlan10 {
        rect: clamped,
        pixel_width,
        pixel_height,
        tiles,
        after_screen_updates,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handler_registration_and_delivery() {
        let mut router = ScriptMessageRouter10::new();
        router.register10("appBridge", "page", true, true).unwrap();
        assert!(router.register10("appBridge", "page", true, true).is_err());
        assert!(router.register10("9bad", "page", true, true).is_err());
        let id = router
            .post_message10(
                "appBridge",
                "page",
                true,
                &MessageBody10::Text("hello".into()),
                100,
                500,
            )
            .unwrap();
        assert_eq!(id, 1);
        assert_eq!(router.delivered10("appBridge"), 1);
        assert_eq!(router.reply10(id, 200).unwrap(), "appBridge");
        assert_eq!(router.reply_count10(), 1);
        assert!(router.reply10(id, 200).is_err()); // double reply
    }

    #[test]
    fn handler_refusals() {
        let mut router = ScriptMessageRouter10::new();
        router.register10("mainOnly", "page", true, false).unwrap();
        router.register10("isolated", "ext", false, false).unwrap();
        // Subframe message to a main-frame-only handler.
        assert!(router
            .post_message10("mainOnly", "page", false, &MessageBody10::Null, 0, 10)
            .is_err());
        // Wrong world.
        assert!(router
            .post_message10("isolated", "page", true, &MessageBody10::Null, 0, 10)
            .is_err());
        // Non-finite numbers are not valid bridge values.
        assert!(router
            .post_message10(
                "mainOnly",
                "page",
                true,
                &MessageBody10::Number(f64::NAN),
                0,
                10
            )
            .is_err());
        assert_eq!(router.refused10("mainOnly"), 2);
        assert_eq!(router.refused10("isolated"), 1);
        // Fire-and-forget returns 0.
        let id = router
            .post_message10("mainOnly", "page", true, &MessageBody10::Bool(true), 0, 10)
            .unwrap();
        assert_eq!(id, 0);
    }

    #[test]
    fn reply_timeouts_expire() {
        let mut router = ScriptMessageRouter10::new();
        router.register10("h", "page", false, true).unwrap();
        let a = router
            .post_message10("h", "page", true, &MessageBody10::Null, 0, 100)
            .unwrap();
        let _b = router
            .post_message10("h", "page", true, &MessageBody10::Null, 0, 1000)
            .unwrap();
        assert_eq!(router.expire_replies10(150), 1);
        assert_eq!(router.pending_count10(), 1);
        assert_eq!(router.timeout_count10(), 1);
        // Late reply to the expired id is unknown now.
        assert!(router.reply10(a, 160).is_err());
    }

    #[test]
    fn body_depth_validation() {
        let mut deep = MessageBody10::Null;
        for _ in 0..40 {
            deep = MessageBody10::Array(vec![deep]);
        }
        assert!(!deep.is_valid10());
        let shallow = MessageBody10::Object(vec![(
            "a".into(),
            MessageBody10::Array(vec![MessageBody10::Number(1.5)]),
        )]);
        assert!(shallow.is_valid10());
    }

    #[test]
    fn find_counts_and_wraps() {
        let mut find = FindInPage10::search10("the cat sat on the mat", "the", false, false);
        assert_eq!(find.match_count10(), 2);
        assert_eq!(find.current_position10(), 1);
        assert_eq!(find.current_range10(), Some((0, 3)));
        assert_eq!(find.next10(), Some((15, 18)));
        assert_eq!(find.next10(), Some((0, 3))); // wraps
        assert_eq!(find.wrap_count10(), 1);
        assert_eq!(find.previous10(), Some((15, 18))); // wraps back
        assert_eq!(find.wrap_count10(), 2);
    }

    #[test]
    fn find_whole_word_and_case() {
        let text = "Cat catalog CAT catapult";
        let find = FindInPage10::search10(text, "cat", false, true);
        assert_eq!(find.match_count10(), 2);
        let find = FindInPage10::search10(text, "Cat", true, true);
        assert_eq!(find.match_count10(), 1);
        let mut find = FindInPage10::search10("a b a b a", "a", true, true);
        assert_eq!(find.jump_to_offset10(4), Some((4, 5)));
        assert_eq!(find.jump_to_offset10(9), Some((0, 1)));
        assert_eq!(find.wrap_count10(), 1);
        let empty = FindInPage10::search10("hello", "", false, false);
        assert_eq!(empty.match_count10(), 0);
        assert_eq!(empty.current_position10(), 0);
    }

    #[test]
    fn pdf_layout_offsets_and_visibility() {
        let mut layout = PdfLayout10::new(
            vec![
                PdfPage10 { width: 612.0, height: 792.0 },
                PdfPage10 { width: 612.0, height: 792.0 },
                PdfPage10 { width: 300.0, height: 400.0 },
            ],
            10.0,
        );
        assert_eq!(layout.page_offset10(1), Some(802.0));
        assert_eq!(layout.total_height10(), 792.0 * 2.0 + 400.0 + 20.0);
        assert_eq!(layout.visible_pages10(0.0, 800.0), vec![0]);
        assert_eq!(layout.visible_pages10(790.0, 100.0), vec![0, 1]);
        assert_eq!(layout.page_at_offset10(900.0), Some(1));
        assert_eq!(layout.page_at_offset10(99_999.0), Some(2));
        layout.fit_to_width10(306.0);
        assert_eq!(layout.scale10(), 0.5);
        assert_eq!(layout.page_offset10(1), Some(406.0));
    }

    #[test]
    fn pdf_zoom_anchor_keeps_position() {
        let layout = PdfLayout10::new(
            vec![
                PdfPage10 { width: 100.0, height: 200.0 },
                PdfPage10 { width: 100.0, height: 200.0 },
            ],
            0.0,
        );
        // Anchor at document y=300 (mid page 2), 50pt
        // into the viewport; zoom to 2x.
        let new_scroll = layout.zoom_anchor_offset10(250.0, 50.0, 2.0);
        assert_eq!(new_scroll, 550.0);
    }

    #[test]
    fn snapshot_clamps_and_tiles() {
        let plan = plan_snapshot10(
            SnapshotTile10 { x: -10.0, y: 0.0, width: 500.0, height: 300.0 },
            400.0,
            300.0,
            2.0,
            256,
            true,
        )
        .unwrap();
        assert_eq!(plan.rect.x, 0.0);
        assert_eq!(plan.rect.width, 400.0);
        assert_eq!(plan.pixel_width, 800);
        assert_eq!(plan.pixel_height, 600);
        // 128pt tiles: ceil(400/128)=4 across, ceil(300/128)=3 down.
        assert_eq!(plan.tiles.len(), 12);
        assert!(plan.after_screen_updates);
        let small = plan_snapshot10(
            SnapshotTile10 { x: 0.0, y: 0.0, width: 100.0, height: 100.0 },
            400.0,
            300.0,
            1.0,
            4096,
            false,
        )
        .unwrap();
        assert_eq!(small.tiles.len(), 1);
        assert!(plan_snapshot10(
            SnapshotTile10 { x: 500.0, y: 0.0, width: 10.0, height: 10.0 },
            400.0,
            300.0,
            1.0,
            4096,
            false,
        )
        .is_err());
    }
}
