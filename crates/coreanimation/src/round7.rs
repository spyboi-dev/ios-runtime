//! Round 7 additions (Milestone 89): CATextLayer text layout
//! over grapheme clusters with alignment, justification, and
//! head/tail/middle/clip truncation under a line limit;
//! CAScrollLayer geometry with content insets, minimal
//! scroll-to-rect, paging snaps with velocity projection,
//! rubber-band resistance, and anchor preservation across
//! content-size changes; CAReplicatorLayer instance plans
//! with full affine frame transforms, per-instance color
//! offsets, depth ordering, and active/visible queries; and
//! animation-group timing with fractional repeats,
//! autoreverse cycles, fill modes, and completion events.

use crate::round5::{instance_color_offsets5, multiply_transform5};
use crate::{CAReplicatorLayer, CALayer, TextAlignment};
use coregraphics::{CGPoint, CGRect, CTFont};

#[derive(Debug, Clone, PartialEq)]
pub enum Round7Error {
    InvalidText(String),
    InvalidScroll(String),
    InvalidReplicator(String),
    InvalidTiming(String),
}

pub type Round7Result<T> = Result<T, Round7Error>;

// ---------- text layout ----------

/// How overflowing text is truncated on the last line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TruncationMode7 {
    Tail,
    Head,
    Middle,
    Clip,
}

/// Layout inputs for one text layer.
#[derive(Debug, Clone)]
pub struct TextLayoutConfig7 {
    pub width: f32,
    pub max_lines: Option<usize>,
    pub alignment: TextAlignment,
    pub truncation: TruncationMode7,
    pub line_height_multiple: f32,
}

impl TextLayoutConfig7 {
    pub fn new(width: f32) -> Self {
        Self {
            width,
            max_lines: None,
            alignment: TextAlignment::Left,
            truncation: TruncationMode7::Tail,
            line_height_multiple: 1.0,
        }
    }
}

/// One laid-out line.
#[derive(Debug, Clone, PartialEq)]
pub struct TextLine7 {
    pub text: String,
    pub width: f32,
    pub x_offset: f32,
    pub y: f32,
    pub baseline: f32,
    /// Extra space added between words on a justified line.
    pub word_gap_extra: f32,
    pub truncated: bool,
}

/// The result of laying out a string.
#[derive(Debug, Clone, PartialEq)]
pub struct TextLayout7 {
    pub lines: Vec<TextLine7>,
    pub line_height: f32,
    pub total_height: f32,
    pub widest_line: f32,
    pub truncated: bool,
    pub omitted_clusters: usize,
}

fn is_combining7(ch: char) -> bool {
    matches!(ch as u32,
        0x0300..=0x036f
        | 0x0483..=0x0489
        | 0x0591..=0x05bd
        | 0x0610..=0x061a
        | 0x064b..=0x065f
        | 0x0670
        | 0x06d6..=0x06dc
        | 0x0e31
        | 0x0e34..=0x0e3a
        | 0x0e47..=0x0e4e
        | 0x1ab0..=0x1aff
        | 0x1dc0..=0x1dff
        | 0x20d0..=0x20f0
        | 0xfe00..=0xfe0f
        | 0xfe20..=0xfe2f
        | 0x1f3fb..=0x1f3ff)
}

fn is_regional_indicator7(ch: char) -> bool {
    matches!(ch as u32, 0x1f1e6..=0x1f1ff)
}

/// Split text into grapheme clusters: combining marks,
/// variation selectors, emoji modifiers, ZWJ sequences, and
/// regional-indicator pairs stay with their base.
pub fn grapheme_clusters7(text: &str) -> Vec<String> {
    let mut clusters: Vec<String> = Vec::new();
    let mut ri_run = 0usize;
    let mut prev_was_zwj = false;
    for ch in text.chars() {
        let join = !clusters.is_empty()
            && (is_combining7(ch)
                || ch == '\u{200d}'
                || prev_was_zwj
                || (is_regional_indicator7(ch) && ri_run % 2 == 1));
        if join {
            clusters.last_mut().unwrap().push(ch);
        } else {
            clusters.push(ch.to_string());
        }
        if is_regional_indicator7(ch) {
            ri_run += 1;
        } else {
            ri_run = 0;
        }
        prev_was_zwj = ch == '\u{200d}';
    }
    clusters
}

fn cluster_width7(font: &CTFont, cluster: &str) -> f32 {
    let mut width = 0.0;
    for ch in cluster.chars() {
        if is_combining7(ch) || ch == '\u{200d}' {
            continue;
        }
        width += font.advance(ch);
    }
    width
}

fn measure_clusters7(font: &CTFont, clusters: &[String]) -> f32 {
    clusters.iter().map(|c| cluster_width7(font, c)).sum()
}

struct RawLine7 {
    clusters: Vec<String>,
    width: f32,
    start_cluster: usize,
}

fn break_lines7(font: &CTFont, clusters: &[String], width: f32) -> Vec<RawLine7> {
    let mut lines = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut current_width = 0.0f32;
    let mut current_start = 0usize;
    let mut last_break: Option<(usize, f32)> = None; // (cluster count, width)
    let mut i = 0usize;
    while i < clusters.len() {
        let cluster = &clusters[i];
        if cluster == "\n" {
            lines.push(RawLine7 {
                clusters: std::mem::take(&mut current),
                width: current_width,
                start_cluster: current_start,
            });
            current_width = 0.0;
            current_start = i + 1;
            last_break = None;
            i += 1;
            continue;
        }
        let w = cluster_width7(font, cluster);
        if !current.is_empty() && current_width + w > width {
            // Break at the last opportunity when one exists.
            match last_break {
                Some((count, _)) if count > 0 && count < current.len() => {
                    let rest: Vec<String> = current.drain(count..).collect();
                    let kept_width = measure_clusters7(font, &current);
                    lines.push(RawLine7 {
                        clusters: std::mem::take(&mut current),
                        width: kept_width,
                        start_cluster: current_start,
                    });
                    current_start += count;
                    current = rest;
                    current_width = measure_clusters7(font, &current);
                    last_break = None;
                    continue;
                }
                _ => {
                    lines.push(RawLine7 {
                        clusters: std::mem::take(&mut current),
                        width: current_width,
                        start_cluster: current_start,
                    });
                    current_width = 0.0;
                    current_start = i;
                    last_break = None;
                    continue;
                }
            }
        }
        current.push(cluster.clone());
        current_width += w;
        if cluster == " " || cluster == "-" {
            last_break = Some((current.len(), current_width));
        }
        i += 1;
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(RawLine7 {
            clusters: current,
            width: current_width,
            start_cluster: current_start,
        });
    }
    // Trim trailing spaces from each line's measured width and
    // text (they are consumed by the break).
    for line in &mut lines {
        while line.clusters.last().map(|c| c.as_str()) == Some(" ") {
            line.clusters.pop();
        }
        line.width = measure_clusters7(font, &line.clusters);
    }
    let only_one = lines.len() == 1;
    lines.retain(|l| !l.clusters.is_empty() || only_one);
    lines
}

fn truncate_line7(
    font: &CTFont,
    clusters: &[String],
    width: f32,
    mode: TruncationMode7,
) -> (String, f32, usize) {
    let ellipsis = "…".to_string();
    let ellipsis_w = cluster_width7(font, &ellipsis);
    match mode {
        TruncationMode7::Clip => {
            let mut kept: Vec<String> = Vec::new();
            let mut w = 0.0;
            for cluster in clusters {
                let cw = cluster_width7(font, cluster);
                if w + cw > width {
                    break;
                }
                w += cw;
                kept.push(cluster.clone());
            }
            let omitted = clusters.len() - kept.len();
            (kept.concat(), w, omitted)
        }
        TruncationMode7::Tail => {
            let mut kept: Vec<String> = Vec::new();
            let mut w = 0.0;
            for cluster in clusters {
                let cw = cluster_width7(font, cluster);
                if w + cw + ellipsis_w > width {
                    break;
                }
                w += cw;
                kept.push(cluster.clone());
            }
            while kept.last().map(|c| c.as_str()) == Some(" ") {
                kept.pop();
            }
            let omitted = clusters.len() - kept.len();
            kept.push(ellipsis);
            (kept.concat(), measure_clusters7(font, &kept), omitted)
        }
        TruncationMode7::Head => {
            let mut kept: Vec<String> = Vec::new();
            let mut w = 0.0;
            for cluster in clusters.iter().rev() {
                let cw = cluster_width7(font, cluster);
                if w + cw + ellipsis_w > width {
                    break;
                }
                w += cw;
                kept.push(cluster.clone());
            }
            kept.reverse();
            while kept.first().map(|c| c.as_str()) == Some(" ") {
                kept.remove(0);
            }
            let omitted = clusters.len() - kept.len();
            let mut out = vec![ellipsis];
            out.extend(kept);
            (out.concat(), measure_clusters7(font, &out), omitted)
        }
        TruncationMode7::Middle => {
            let budget = (width - ellipsis_w).max(0.0);
            let head_budget = budget / 2.0;
            let mut head: Vec<String> = Vec::new();
            let mut hw = 0.0;
            for cluster in clusters {
                let cw = cluster_width7(font, cluster);
                if hw + cw > head_budget {
                    break;
                }
                hw += cw;
                head.push(cluster.clone());
            }
            let tail_budget = budget - hw;
            let mut tail: Vec<String> = Vec::new();
            let mut tw = 0.0;
            for cluster in clusters.iter().skip(head.len()).rev() {
                let cw = cluster_width7(font, cluster);
                if tw + cw > tail_budget {
                    break;
                }
                tw += cw;
                tail.push(cluster.clone());
            }
            tail.reverse();
            let omitted = clusters.len() - head.len() - tail.len();
            let mut out = head;
            out.push(ellipsis);
            out.extend(tail);
            (out.concat(), measure_clusters7(font, &out), omitted)
        }
    }
}

/// Lay out `text` in `font` under `config`: grapheme-cluster
/// line breaking with word-boundary preference, alignment
/// offsets (justified lines spread their extra space over
/// word gaps, the last line stays left), and truncation of
/// the final line when a line limit cuts the text.
pub fn layout_text7(
    font: &CTFont,
    text: &str,
    config: &TextLayoutConfig7,
) -> Round7Result<TextLayout7> {
    let bad = |m: &str| Round7Error::InvalidText(m.to_string());
    if !(config.width > 0.0) || !config.width.is_finite() {
        return Err(bad("layout width must be positive"));
    }
    if !(config.line_height_multiple > 0.0) || !config.line_height_multiple.is_finite() {
        return Err(bad("line height multiple must be positive"));
    }
    if config.max_lines == Some(0) {
        return Err(bad("max lines must be at least 1"));
    }
    let line_height = font.line_height() * config.line_height_multiple;
    if text.is_empty() {
        return Ok(TextLayout7 {
            lines: Vec::new(),
            line_height,
            total_height: 0.0,
            widest_line: 0.0,
            truncated: false,
            omitted_clusters: 0,
        });
    }
    let clusters = grapheme_clusters7(text);
    let raw = break_lines7(font, &clusters, config.width);
    let limit = config.max_lines.unwrap_or(usize::MAX);
    let truncated = raw.len() > limit;
    let kept_count = raw.len().min(limit);
    let mut lines = Vec::new();
    let mut omitted = 0usize;
    for (index, raw_line) in raw.iter().take(kept_count).enumerate() {
        let is_last_kept = index + 1 == kept_count;
        let (text_out, width_out, line_truncated) = if truncated && is_last_kept {
            let rest = &clusters[raw_line.start_cluster..];
            let (t, w, o) = truncate_line7(font, rest, config.width, config.truncation);
            omitted = o;
            (t, w, true)
        } else {
            (raw_line.clusters.concat(), raw_line.width, false)
        };
        let gaps = text_out.matches(' ').count();
        let (x_offset, word_gap_extra) = match config.alignment {
            TextAlignment::Center => ((config.width - width_out) / 2.0, 0.0),
            TextAlignment::Right => (config.width - width_out, 0.0),
            TextAlignment::Justified if !is_last_kept && gaps > 0 => {
                (0.0, (config.width - width_out) / gaps as f32)
            }
            _ => (0.0, 0.0),
        };
        let y = index as f32 * line_height;
        lines.push(TextLine7 {
            text: text_out,
            width: width_out,
            x_offset,
            y,
            baseline: y + font.ascent(),
            word_gap_extra,
            truncated: line_truncated,
        });
    }
    let widest = lines.iter().map(|l| l.width).fold(0.0f32, f32::max);
    Ok(TextLayout7 {
        total_height: lines.len() as f32 * line_height,
        lines,
        line_height,
        widest_line: widest,
        truncated,
        omitted_clusters: omitted,
    })
}

/// Lay out a `CATextLayer`'s string with its font size and
/// alignment; the layer's `wrapped` flag decides whether a
/// line limit applies (unwrapped text is one line).
pub fn layout_text_layer7(
    layer: &crate::CATextLayer,
    width: f32,
    max_lines: Option<usize>,
    truncation: TruncationMode7,
) -> Round7Result<TextLayout7> {
    let font = CTFont::test_font(layer.font_size);
    let mut config = TextLayoutConfig7::new(width);
    config.alignment = layer.alignment;
    config.truncation = truncation;
    config.max_lines = if layer.wrapped { max_lines } else { Some(1) };
    layout_text7(&font, &layer.string, &config)
}

// ---------- scroll geometry ----------

/// Content insets for a scroll layer.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ScrollInsets7 {
    pub top: f32,
    pub left: f32,
    pub bottom: f32,
    pub right: f32,
}

/// Scroll geometry over a content size and viewport with
/// insets. Offsets follow the UIScrollView convention: the
/// minimum offset is (-left, -top), so content rests inside
/// the insets.
#[derive(Debug, Clone, PartialEq)]
pub struct ScrollGeometry7 {
    pub content_size: (f32, f32),
    pub viewport_size: (f32, f32),
    pub insets: ScrollInsets7,
    pub paging_enabled: bool,
}

impl ScrollGeometry7 {
    pub fn new(content_size: (f32, f32), viewport_size: (f32, f32)) -> Round7Result<Self> {
        let bad = |m: &str| Round7Error::InvalidScroll(m.to_string());
        if content_size.0 < 0.0 || content_size.1 < 0.0 {
            return Err(bad("content size cannot be negative"));
        }
        if viewport_size.0 <= 0.0 || viewport_size.1 <= 0.0 {
            return Err(bad("viewport size must be positive"));
        }
        Ok(Self {
            content_size,
            viewport_size,
            insets: ScrollInsets7::default(),
            paging_enabled: false,
        })
    }

    pub fn min_offset7(&self) -> CGPoint {
        CGPoint::new(-self.insets.left, -self.insets.top)
    }

    pub fn max_offset7(&self) -> CGPoint {
        let min = self.min_offset7();
        CGPoint::new(
            (self.content_size.0 - self.viewport_size.0 + self.insets.right).max(min.x),
            (self.content_size.1 - self.viewport_size.1 + self.insets.bottom).max(min.y),
        )
    }

    pub fn clamp_offset7(&self, offset: CGPoint) -> CGPoint {
        let min = self.min_offset7();
        let max = self.max_offset7();
        CGPoint::new(offset.x.clamp(min.x, max.x), offset.y.clamp(min.y, max.y))
    }

    /// The content rect visible at `offset`, intersected with
    /// the content bounds.
    pub fn visible_rect7(&self, offset: CGPoint) -> CGRect {
        let view = CGRect::new(offset.x, offset.y, self.viewport_size.0, self.viewport_size.1);
        let content = CGRect::new(0.0, 0.0, self.content_size.0, self.content_size.1);
        intersect7(view, content).unwrap_or(CGRect::new(offset.x, offset.y, 0.0, 0.0))
    }

    /// The smallest offset change that brings `rect` fully
    /// into view. A rect larger than the viewport aligns its
    /// minimum edge. Returns the new offset and the delta.
    pub fn scroll_to_rect7(&self, offset: CGPoint, rect: CGRect) -> (CGPoint, CGPoint) {
        let axis = |current: f32, rect_min: f32, rect_len: f32, viewport: f32| -> f32 {
            if rect_len >= viewport {
                rect_min
            } else if rect_min < current {
                rect_min
            } else if rect_min + rect_len > current + viewport {
                rect_min + rect_len - viewport
            } else {
                current
            }
        };
        let target = CGPoint::new(
            axis(offset.x, rect.x(), rect.width(), self.viewport_size.0),
            axis(offset.y, rect.y(), rect.height(), self.viewport_size.1),
        );
        let clamped = self.clamp_offset7(target);
        (
            clamped,
            CGPoint::new(clamped.x - offset.x, clamped.y - offset.y),
        )
    }

    pub fn page_count7(&self) -> (usize, usize) {
        let min = self.min_offset7();
        let max = self.max_offset7();
        let pages_x = (((max.x - min.x) / self.viewport_size.0).round() as usize) + 1;
        let pages_y = (((max.y - min.y) / self.viewport_size.1).round() as usize) + 1;
        (pages_x.max(1), pages_y.max(1))
    }

    /// The page an offset sits on (nearest page origin).
    pub fn page_index7(&self, offset: CGPoint) -> (usize, usize) {
        let min = self.min_offset7();
        let (pages_x, pages_y) = self.page_count7();
        let px = (((offset.x - min.x) / self.viewport_size.0).round() as i64)
            .clamp(0, pages_x as i64 - 1) as usize;
        let py = (((offset.y - min.y) / self.viewport_size.1).round() as i64)
            .clamp(0, pages_y as i64 - 1) as usize;
        (px, py)
    }

    /// Where paging settles: the offset is projected by
    /// velocity over a quarter second of deceleration, then
    /// snapped to the nearest page.
    pub fn snap_offset7(&self, offset: CGPoint, velocity: CGPoint) -> CGPoint {
        if !self.paging_enabled {
            return self.clamp_offset7(offset);
        }
        let projected = CGPoint::new(offset.x + velocity.x * 0.25, offset.y + velocity.y * 0.25);
        let (px, py) = self.page_index7(projected);
        let min = self.min_offset7();
        self.clamp_offset7(CGPoint::new(
            min.x + px as f32 * self.viewport_size.0,
            min.y + py as f32 * self.viewport_size.1,
        ))
    }

    /// The displayed offset while dragging past the bounds:
    /// overscroll compresses with the standard rubber-band
    /// curve f(x) = (x * d * 0.55) / (d + 0.55 * x).
    pub fn rubber_band7(&self, offset: CGPoint) -> CGPoint {
        let min = self.min_offset7();
        let max = self.max_offset7();
        let axis = |value: f32, lo: f32, hi: f32, dimension: f32| -> f32 {
            if value < lo {
                let excess = lo - value;
                lo - (excess * dimension * 0.55) / (dimension + 0.55 * excess)
            } else if value > hi {
                let excess = value - hi;
                hi + (excess * dimension * 0.55) / (dimension + 0.55 * excess)
            } else {
                value
            }
        };
        CGPoint::new(
            axis(offset.x, min.x, max.x, self.viewport_size.0),
            axis(offset.y, min.y, max.y, self.viewport_size.1),
        )
    }

    /// The offset after the content size changes that keeps
    /// the content point at `anchor` (a 0..=1 fraction of the
    /// old content) at the same viewport position.
    pub fn offset_preserving_anchor7(
        &self,
        offset: CGPoint,
        new_content_size: (f32, f32),
        anchor: (f32, f32),
    ) -> CGPoint {
        let viewport_pos_x = anchor.0 * self.content_size.0 - offset.x;
        let viewport_pos_y = anchor.1 * self.content_size.1 - offset.y;
        let mut next = self.clone();
        next.content_size = new_content_size;
        next.clamp_offset7(CGPoint::new(
            anchor.0 * new_content_size.0 - viewport_pos_x,
            anchor.1 * new_content_size.1 - viewport_pos_y,
        ))
    }
}

fn intersect7(a: CGRect, b: CGRect) -> Option<CGRect> {
    let x = a.x().max(b.x());
    let y = a.y().max(b.y());
    let r = a.max_x().min(b.max_x());
    let t = a.max_y().min(b.max_y());
    if r <= x || t <= y {
        None
    } else {
        Some(CGRect::new(x, y, r - x, t - y))
    }
}

// ---------- replicator plans ----------

/// One planned replicator instance.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplicatorInstance7 {
    pub index: usize,
    pub transform: [f32; 16],
    /// Axis-aligned bounds of the transformed source frame.
    pub frame: CGRect,
    pub delay: f64,
    pub start_time: f64,
    pub end_time: f64,
    pub color: [f32; 4],
    pub depth: f32,
}

/// A full replicator plan: every instance with its frame,
/// timing, color, and draw order.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplicatorPlan7 {
    pub instances: Vec<ReplicatorInstance7>,
    /// Instance indices in draw order (back to front).
    pub draw_order: Vec<usize>,
    pub total_delay: f64,
}

fn transform_point7(m: &[f32; 16], x: f32, y: f32) -> (f32, f32) {
    (
        m[0] * x + m[4] * y + m[12],
        m[1] * x + m[5] * y + m[13],
    )
}

/// Plan a replicator layer's instances. Frames come from
/// transforming all four source-frame corners through the
/// accumulated instance transform (so rotation and shear are
/// reflected in the bounds, not just translation and scale).
/// Colors accumulate the instance color offsets onto the
/// source layer's background color. With `preserves_depth`,
/// draw order sorts by accumulated z; otherwise instances
/// draw in index order.
pub fn plan_replicator7(
    replicator: &CAReplicatorLayer,
    source_duration: f64,
) -> Round7Result<ReplicatorPlan7> {
    let bad = |m: &str| Round7Error::InvalidReplicator(m.to_string());
    if replicator.instance_count == 0 {
        return Err(bad("instance count must be at least 1"));
    }
    if !(source_duration > 0.0) || !source_duration.is_finite() {
        return Err(bad("source duration must be positive"));
    }
    if replicator.instance_delay < 0.0 || !replicator.instance_delay.is_finite() {
        return Err(bad("instance delay cannot be negative"));
    }
    let frame = replicator.layer.frame;
    let offsets = instance_color_offsets5(replicator);
    let base_color = replicator
        .layer
        .background_color
        .map(|c| [c.r, c.g, c.b, c.a])
        .unwrap_or([1.0, 1.0, 1.0, 1.0]);
    let mut instances = Vec::with_capacity(replicator.instance_count);
    let mut current = crate::identity_transform();
    for index in 0..replicator.instance_count {
        let corners = [
            (0.0, 0.0),
            (frame.width(), 0.0),
            (frame.width(), frame.height()),
            (0.0, frame.height()),
        ];
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for (cx, cy) in corners {
            let (tx, ty) = transform_point7(&current, cx, cy);
            min_x = min_x.min(frame.x() + tx);
            min_y = min_y.min(frame.y() + ty);
            max_x = max_x.max(frame.x() + tx);
            max_y = max_y.max(frame.y() + ty);
        }
        let color = match &offsets {
            Some(all) => {
                let offset = all[index];
                [
                    (base_color[0] + offset[0]).clamp(0.0, 1.0),
                    (base_color[1] + offset[1]).clamp(0.0, 1.0),
                    (base_color[2] + offset[2]).clamp(0.0, 1.0),
                    (base_color[3] + offset[3]).clamp(0.0, 1.0),
                ]
            }
            None => base_color,
        };
        let delay = index as f64 * replicator.instance_delay;
        instances.push(ReplicatorInstance7 {
            index,
            transform: current,
            frame: CGRect::new(min_x, min_y, max_x - min_x, max_y - min_y),
            delay,
            start_time: delay,
            end_time: delay + source_duration,
            color,
            depth: current[14],
        });
        current = multiply_transform5(&replicator.instance_transform, &current);
    }
    let mut draw_order: Vec<usize> = (0..instances.len()).collect();
    if replicator.preserves_depth {
        draw_order.sort_by(|&a, &b| {
            instances[a]
                .depth
                .partial_cmp(&instances[b].depth)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.cmp(&b))
        });
    }
    Ok(ReplicatorPlan7 {
        total_delay: replicator.total_delay(),
        instances,
        draw_order,
    })
}

impl ReplicatorPlan7 {
    /// Instances active at time `t` (start <= t < end).
    pub fn active_at7(&self, t: f64) -> Vec<usize> {
        self.instances
            .iter()
            .filter(|i| t >= i.start_time && t < i.end_time)
            .map(|i| i.index)
            .collect()
    }

    /// Instances whose frames intersect `viewport`.
    pub fn visible_in7(&self, viewport: CGRect) -> Vec<usize> {
        self.instances
            .iter()
            .filter(|i| intersect7(i.frame, viewport).is_some())
            .map(|i| i.index)
            .collect()
    }
}

// ---------- animation-group timing ----------

/// One timed member of an animation group. `repeat_count` is
/// the total number of plays (1 = once, fractional counts
/// end mid-cycle, `f64::INFINITY` repeats forever).
#[derive(Debug, Clone, PartialEq)]
pub struct GroupMember7 {
    pub key_path: String,
    pub begin_offset: f64,
    pub duration: f64,
    pub repeat_count: f64,
    pub autoreverses: bool,
    pub fill_before: bool,
    pub fill_after: bool,
    pub speed: f64,
}

impl GroupMember7 {
    pub fn new(key_path: &str, begin_offset: f64, duration: f64) -> Self {
        Self {
            key_path: key_path.to_string(),
            begin_offset,
            duration,
            repeat_count: 1.0,
            autoreverses: false,
            fill_before: false,
            fill_after: false,
            speed: 1.0,
        }
    }

    /// The member's span on the group timeline.
    pub fn span7(&self) -> f64 {
        self.duration * self.repeat_count / self.speed
    }

    pub fn end7(&self) -> f64 {
        self.begin_offset + self.span7()
    }

    fn validate(&self) -> Round7Result<()> {
        let bad = |m: &str| Round7Error::InvalidTiming(m.to_string());
        if !(self.duration > 0.0) || !self.duration.is_finite() {
            return Err(bad("member duration must be positive"));
        }
        if self.begin_offset < 0.0 || !self.begin_offset.is_finite() {
            return Err(bad("member begin offset cannot be negative"));
        }
        if !(self.repeat_count > 0.0) {
            return Err(bad("member repeat count must be positive"));
        }
        if !(self.speed > 0.0) || !self.speed.is_finite() {
            return Err(bad("member speed must be positive"));
        }
        Ok(())
    }

    /// Progress at group-local time `t`, or `None` when the
    /// member is inactive and no fill applies.
    pub fn progress_at7(&self, t: f64) -> Option<(f64, u64)> {
        let local = (t - self.begin_offset) * self.speed;
        if local < 0.0 {
            return if self.fill_before { Some((0.0, 0)) } else { None };
        }
        let span = self.duration * self.repeat_count;
        if local >= span {
            if !self.fill_after {
                return None;
            }
            let cycles = self.repeat_count.ceil() as u64;
            let progress = if self.repeat_count.fract() == 0.0 {
                if self.autoreverses && (self.repeat_count as u64) % 2 == 0 {
                    0.0
                } else {
                    1.0
                }
            } else {
                let cycle = self.repeat_count.floor() as u64;
                let frac = self.repeat_count.fract();
                if self.autoreverses && cycle % 2 == 1 {
                    1.0 - frac
                } else {
                    frac
                }
            };
            return Some((progress, cycles.saturating_sub(1)));
        }
        let cycle = (local / self.duration).floor() as u64;
        let frac = (local - cycle as f64 * self.duration) / self.duration;
        let progress = if self.autoreverses && cycle % 2 == 1 {
            1.0 - frac
        } else {
            frac
        };
        Some((progress, cycle))
    }
}

/// A member's sampled state at one instant.
#[derive(Debug, Clone, PartialEq)]
pub struct MemberSample7 {
    pub index: usize,
    pub key_path: String,
    pub active: bool,
    pub progress: Option<f64>,
    pub cycle: u64,
}

/// A group completion event on the group timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupEvent7 {
    pub time: f64,
    pub member: Option<usize>,
    pub group_end: bool,
}

/// An animation group with its own timing: begin time, an
/// optional explicit duration, repeats, autoreverse, speed,
/// and fill behavior.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupTimeline7 {
    pub members: Vec<GroupMember7>,
    pub begin_time: f64,
    pub duration: Option<f64>,
    pub repeat_count: f64,
    pub autoreverses: bool,
    pub speed: f64,
    pub fill_before: bool,
    pub fill_after: bool,
}

impl GroupTimeline7 {
    pub fn new(members: Vec<GroupMember7>) -> Round7Result<Self> {
        let group = Self {
            members,
            begin_time: 0.0,
            duration: None,
            repeat_count: 1.0,
            autoreverses: false,
            speed: 1.0,
            fill_before: false,
            fill_after: false,
        };
        group.validate()?;
        Ok(group)
    }

    fn validate(&self) -> Round7Result<()> {
        let bad = |m: &str| Round7Error::InvalidTiming(m.to_string());
        if self.members.is_empty() {
            return Err(bad("a group needs at least one member"));
        }
        for member in &self.members {
            member.validate()?;
        }
        if !(self.repeat_count > 0.0) {
            return Err(bad("group repeat count must be positive"));
        }
        if !(self.speed > 0.0) || !self.speed.is_finite() {
            return Err(bad("group speed must be positive"));
        }
        if let Some(duration) = self.duration {
            if !(duration > 0.0) || !duration.is_finite() {
                return Err(bad("group duration must be positive"));
            }
        }
        Ok(())
    }

    /// One cycle's length on the group timeline: the explicit
    /// duration, or the latest member end.
    pub fn cycle_duration7(&self) -> f64 {
        self.duration.unwrap_or_else(|| {
            self.members.iter().map(|m| m.end7()).fold(0.0, f64::max)
        })
    }

    /// The group's total span in parent time.
    pub fn total_span7(&self) -> f64 {
        self.cycle_duration7() * self.repeat_count / self.speed
    }

    fn phase_at(&self, global_t: f64) -> Option<f64> {
        let local = (global_t - self.begin_time) * self.speed;
        let cycle_len = self.cycle_duration7();
        if local < 0.0 {
            return if self.fill_before { Some(0.0) } else { None };
        }
        let total = cycle_len * self.repeat_count;
        if local >= total {
            if !self.fill_after {
                return None;
            }
            let end_phase = if self.repeat_count.fract() == 0.0 {
                if self.autoreverses && (self.repeat_count as u64) % 2 == 0 {
                    0.0
                } else {
                    cycle_len
                }
            } else {
                let cycle = self.repeat_count.floor() as u64;
                let frac = self.repeat_count.fract() * cycle_len;
                if self.autoreverses && cycle % 2 == 1 {
                    cycle_len - frac
                } else {
                    frac
                }
            };
            return Some(end_phase);
        }
        let cycle = (local / cycle_len).floor() as u64;
        let mut phase = local - cycle as f64 * cycle_len;
        if self.autoreverses && cycle % 2 == 1 {
            phase = cycle_len - phase;
        }
        Some(phase)
    }

    /// Sample every member at parent time `t`. `None` when
    /// the group itself is inactive and no fill applies.
    pub fn sample_at7(&self, global_t: f64) -> Option<Vec<MemberSample7>> {
        let phase = self.phase_at(global_t)?;
        Some(
            self.members
                .iter()
                .enumerate()
                .map(|(index, member)| {
                    let sampled = member.progress_at7(phase);
                    MemberSample7 {
                        index,
                        key_path: member.key_path.clone(),
                        active: sampled.is_some(),
                        progress: sampled.map(|(p, _)| p),
                        cycle: sampled.map(|(_, c)| c).unwrap_or(0),
                    }
                })
                .collect(),
        )
    }

    /// Completion events within the first group cycle:
    /// member ends and the group end, ordered by time then
    /// member index.
    pub fn completion_events7(&self) -> Vec<GroupEvent7> {
        let cycle_len = self.cycle_duration7();
        let mut events: Vec<GroupEvent7> = self
            .members
            .iter()
            .enumerate()
            .filter(|(_, m)| m.end7() <= cycle_len && m.end7().is_finite())
            .map(|(index, m)| GroupEvent7 {
                time: m.end7(),
                member: Some(index),
                group_end: false,
            })
            .collect();
        events.push(GroupEvent7 {
            time: cycle_len,
            member: None,
            group_end: true,
        });
        events.sort_by(|a, b| {
            a.time
                .partial_cmp(&b.time)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.group_end.cmp(&b.group_end))
                .then(a.member.cmp(&b.member))
        });
        events
    }
}

// Keep CALayer referenced for plan callers.
#[allow(dead_code)]
fn layer_frame7(layer: &CALayer) -> CGRect {
    layer.frame
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{translation_transform, CATextLayer, LayerId};
    use coregraphics::CGColor;

    fn font() -> CTFont {
        CTFont::test_font(10.0)
    }

    #[test]
    fn grapheme_clusters_hold_combining_marks() {
        let clusters = grapheme_clusters7("e\u{301}clair \u{1f1fa}\u{1f1f8}!");
        assert_eq!(clusters[0], "e\u{301}");
        assert_eq!(clusters.len(), 9);
        // The combining cluster measures one glyph wide.
        let layout = layout_text7(&font(), "e\u{301}e\u{301}", &TextLayoutConfig7::new(100.0)).unwrap();
        assert_eq!(layout.lines[0].width, font().advance('e') * 2.0);
    }

    #[test]
    fn wrapping_alignment_and_justification() {
        let text = "hello world this is a test";
        let width = font().measure_text("hello world ") + 0.5;
        let mut config = TextLayoutConfig7::new(width);
        let layout = layout_text7(&font(), text, &config).unwrap();
        assert!(layout.lines.len() >= 2);
        assert_eq!(layout.lines[0].text, "hello world");
        assert_eq!(layout.lines[0].x_offset, 0.0);
        assert_eq!(layout.lines[1].y, layout.line_height);
        config.alignment = TextAlignment::Center;
        let centered = layout_text7(&font(), text, &config).unwrap();
        assert!((centered.lines[0].x_offset - (width - centered.lines[0].width) / 2.0).abs() < 0.001);
        config.alignment = TextAlignment::Justified;
        let justified = layout_text7(&font(), text, &config).unwrap();
        assert!(justified.lines[0].word_gap_extra > 0.0);
        // The last line is not justified.
        assert_eq!(justified.lines.last().unwrap().word_gap_extra, 0.0);
    }

    #[test]
    fn truncation_modes_under_a_line_limit() {
        let text = "alpha beta gamma delta epsilon zeta";
        let width = font().measure_text("alpha beta ") + 0.5;
        for (mode, check) in [
            (TruncationMode7::Tail, "…"),
            (TruncationMode7::Head, "…"),
            (TruncationMode7::Middle, "…"),
            (TruncationMode7::Clip, ""),
        ] {
            let mut config = TextLayoutConfig7::new(width);
            config.max_lines = Some(2);
            config.truncation = mode;
            let layout = layout_text7(&font(), text, &config).unwrap();
            assert_eq!(layout.lines.len(), 2);
            assert!(layout.truncated);
            assert!(layout.omitted_clusters > 0);
            let last = layout.lines.last().unwrap();
            assert!(last.truncated);
            assert!(last.width <= width + 0.001, "{mode:?} line overflows: {}", last.width);
            if !check.is_empty() {
                assert!(last.text.contains(check), "{mode:?}: {}", last.text);
            }
            match mode {
                TruncationMode7::Tail => assert!(last.text.ends_with('…')),
                TruncationMode7::Head => assert!(last.text.starts_with('…')),
                TruncationMode7::Middle => {
                    let pos = last.text.find('…').unwrap();
                    assert!(pos > 0 && pos + '…'.len_utf8() < last.text.len());
                }
                TruncationMode7::Clip => assert!(!last.text.contains('…')),
            }
        }
    }

    #[test]
    fn text_layer_layout_and_long_words() {
        let mut layer = CATextLayer::new("abcdefghij");
        layer.set_font_size(10.0).unwrap();
        let layout = layout_text_layer7(&layer, font().measure_text("abc") + 0.1, None, TruncationMode7::Tail).unwrap();
        // Unwrapped layers truncate to one line.
        assert_eq!(layout.lines.len(), 1);
        assert!(layout.truncated);
        layer.wrapped = true;
        let layout = layout_text_layer7(&layer, font().measure_text("abc") + 0.1, None, TruncationMode7::Tail).unwrap();
        assert!(layout.lines.len() >= 3);
        assert!(!layout.truncated);
        assert!(layout_text7(&font(), "x", &TextLayoutConfig7::new(0.0)).is_err());
    }

    #[test]
    fn scroll_clamps_with_insets() {
        let mut geo = ScrollGeometry7::new((200.0, 400.0), (100.0, 100.0)).unwrap();
        geo.insets = ScrollInsets7 { top: 10.0, left: 5.0, bottom: 20.0, right: 15.0 };
        assert_eq!(geo.min_offset7(), CGPoint::new(-5.0, -10.0));
        assert_eq!(geo.max_offset7(), CGPoint::new(115.0, 320.0));
        assert_eq!(geo.clamp_offset7(CGPoint::new(-100.0, 999.0)), CGPoint::new(-5.0, 320.0));
        let visible = geo.visible_rect7(CGPoint::new(-5.0, -10.0));
        assert_eq!(visible, CGRect::new(0.0, 0.0, 95.0, 90.0));
        // Content smaller than the viewport pins at the inset.
        let small = ScrollGeometry7::new((50.0, 50.0), (100.0, 100.0)).unwrap();
        assert_eq!(small.max_offset7(), CGPoint::new(0.0, 0.0));
        assert!(ScrollGeometry7::new((10.0, 10.0), (0.0, 10.0)).is_err());
    }

    #[test]
    fn scroll_to_rect_minimal_and_oversized() {
        let geo = ScrollGeometry7::new((400.0, 400.0), (100.0, 100.0)).unwrap();
        // Already visible: no movement.
        let (offset, delta) = geo.scroll_to_rect7(CGPoint::new(50.0, 50.0), CGRect::new(60.0, 60.0, 20.0, 20.0));
        assert_eq!(offset, CGPoint::new(50.0, 50.0));
        assert_eq!(delta, CGPoint::new(0.0, 0.0));
        // Below-right: align the far edges.
        let (offset, _) = geo.scroll_to_rect7(CGPoint::new(0.0, 0.0), CGRect::new(150.0, 350.0, 20.0, 20.0));
        assert_eq!(offset, CGPoint::new(70.0, 270.0));
        // Larger than the viewport: align the minimum edge.
        let (offset, _) = geo.scroll_to_rect7(CGPoint::new(0.0, 0.0), CGRect::new(120.0, 120.0, 300.0, 300.0));
        assert_eq!(offset, CGPoint::new(120.0, 120.0));
    }

    #[test]
    fn paging_snap_and_rubber_band() {
        let mut geo = ScrollGeometry7::new((300.0, 100.0), (100.0, 100.0)).unwrap();
        geo.paging_enabled = true;
        assert_eq!(geo.page_count7(), (3, 1));
        assert_eq!(geo.page_index7(CGPoint::new(140.0, 0.0)), (1, 0));
        // No velocity: snap to the nearest page.
        assert_eq!(geo.snap_offset7(CGPoint::new(140.0, 0.0), CGPoint::new(0.0, 0.0)), CGPoint::new(100.0, 0.0));
        // Strong forward velocity projects onto page 2.
        assert_eq!(geo.snap_offset7(CGPoint::new(140.0, 0.0), CGPoint::new(400.0, 0.0)), CGPoint::new(200.0, 0.0));
        // Rubber band compresses overscroll and is the
        // identity inside the bounds.
        let banded = geo.rubber_band7(CGPoint::new(-100.0, 0.0));
        assert!(banded.x < 0.0 && banded.x > -100.0);
        assert_eq!(geo.rubber_band7(CGPoint::new(50.0, 0.0)), CGPoint::new(50.0, 0.0));
    }

    #[test]
    fn anchor_preservation_across_resize() {
        let geo = ScrollGeometry7::new((200.0, 200.0), (100.0, 100.0)).unwrap();
        // Anchor at the content center sits at viewport x=50
        // when offset is 50; doubling the content keeps it
        // there: new offset = 200 - 50 = 150, clamped to 300.
        let offset = geo.offset_preserving_anchor7(CGPoint::new(50.0, 50.0), (400.0, 400.0), (0.5, 0.5));
        assert_eq!(offset, CGPoint::new(150.0, 150.0));
    }

    fn replicator(count: usize) -> CAReplicatorLayer {
        let mut layer = CALayer::new(LayerId(1), "src", CGRect::new(0.0, 0.0, 10.0, 20.0));
        layer.background_color = Some(CGColor::new(0.2, 0.2, 0.2, 1.0));
        let mut rep = CAReplicatorLayer::new(layer);
        rep.set_instance_count(count).unwrap();
        rep
    }

    #[test]
    fn replicator_plan_transforms_frames() {
        let mut rep = replicator(3);
        rep.instance_delay = 0.1;
        rep.instance_transform = translation_transform(10.0, 0.0);
        let plan = plan_replicator7(&rep, 1.0).unwrap();
        assert_eq!(plan.instances.len(), 3);
        assert_eq!(plan.instances[2].frame.x(), 20.0);
        assert_eq!(plan.instances[2].frame.width(), 10.0);
        assert_eq!(plan.total_delay, 0.2);
        assert_eq!(plan.active_at7(0.15), vec![0, 1]);
        assert_eq!(plan.active_at7(1.05), vec![1, 2]);
        assert_eq!(plan.visible_in7(CGRect::new(15.0, 0.0, 10.0, 20.0)), vec![1, 2]);
    }

    #[test]
    fn replicator_rotation_and_depth_order() {
        let mut rep = replicator(2);
        // 90-degree rotation about z: x' = -y, y' = x.
        let mut m = crate::identity_transform();
        m[0] = 0.0;
        m[1] = 1.0;
        m[4] = -1.0;
        m[5] = 0.0;
        m[14] = -5.0;
        rep.instance_transform = m;
        rep.preserves_depth = true;
        rep.instance_color = Some(CGColor::new(0.5, 0.0, 0.0, 0.0));
        let plan = plan_replicator7(&rep, 1.0).unwrap();
        // Instance 1 is the 10x20 frame rotated: 20 wide, 10
        // tall, extending to negative x.
        let frame = plan.instances[1].frame;
        assert_eq!((frame.width(), frame.height()), (20.0, 10.0));
        assert_eq!(frame.x(), -20.0);
        // Depth -5 sorts before depth 0.
        assert_eq!(plan.draw_order, vec![1, 0]);
        // Color offsets accumulate and clamp.
        assert_eq!(plan.instances[1].color[0], 0.7);
        assert!(plan_replicator7(&rep, 0.0).is_err());
    }

    #[test]
    fn group_member_repeat_and_autoreverse() {
        let mut member = GroupMember7::new("opacity", 0.0, 1.0);
        member.repeat_count = 2.5;
        member.autoreverses = true;
        member.fill_after = true;
        assert_eq!(member.progress_at7(0.25), Some((0.25, 0)));
        // Second cycle runs backwards.
        assert_eq!(member.progress_at7(1.25), Some((0.75, 1)));
        // Third cycle forward, ends at 2.5 mid-cycle.
        assert_eq!(member.progress_at7(2.25), Some((0.25, 2)));
        assert_eq!(member.progress_at7(3.0), Some((0.5, 2)));
        member.fill_after = false;
        assert_eq!(member.progress_at7(3.0), None);
        // Even integer repeats with autoreverse end at 0.
        member.repeat_count = 2.0;
        member.fill_after = true;
        assert_eq!(member.progress_at7(2.0), Some((0.0, 1)));
        // Fill before.
        let mut early = GroupMember7::new("x", 1.0, 1.0);
        assert_eq!(early.progress_at7(0.5), None);
        early.fill_before = true;
        assert_eq!(early.progress_at7(0.5), Some((0.0, 0)));
    }

    #[test]
    fn group_timeline_cycles_and_events() {
        let mut a = GroupMember7::new("opacity", 0.0, 1.0);
        a.fill_after = true;
        let mut b = GroupMember7::new("cornerRadius", 0.5, 2.0);
        b.fill_after = true;
        let mut group = GroupTimeline7::new(vec![a, b]).unwrap();
        assert_eq!(group.cycle_duration7(), 2.5);
        assert_eq!(group.total_span7(), 2.5);
        let samples = group.sample_at7(0.75).unwrap();
        assert_eq!(samples[0].progress, Some(0.75));
        assert_eq!(samples[1].progress, Some(0.125));
        // Past the end without fill: inactive.
        assert!(group.sample_at7(3.0).is_none());
        group.fill_after = true;
        let samples = group.sample_at7(3.0).unwrap();
        assert_eq!(samples[0].progress, Some(1.0));
        assert_eq!(samples[1].progress, Some(1.0));
        // Group repeat with autoreverse: second cycle runs
        // backwards, so t=3.0 (0.5 into cycle 2) samples
        // phase 2.0.
        group.repeat_count = 2.0;
        group.autoreverses = true;
        let samples = group.sample_at7(3.0).unwrap();
        assert_eq!(samples[1].progress, Some(0.75));
        let events = group.completion_events7();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0].member, Some(0));
        assert_eq!(events[0].time, 1.0);
        assert!(events[2].group_end);
        assert_eq!(events[2].time, 2.5);
        assert!(GroupTimeline7::new(vec![]).is_err());
        assert!(GroupTimeline7::new(vec![GroupMember7::new("x", 0.0, 0.0)]).is_err());
    }
}
