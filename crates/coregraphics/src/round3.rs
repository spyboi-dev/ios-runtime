// CoreGraphics round 6: paths round 2, patterns round 2, images
// round 2, text round 2, PDF round 2, colors round 2, gradients
// round 2, shadows round 2. Real pixel math on the CPU rasterizer;
// no GPU is involved.

use crate::{
    CGColor, CGContext, CGError, CGPath, CGPathElement, CGPDFDocument, CGPoint, CGRect, CGSize,
    CTFont,
};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Round3Error {
    InvalidPath(String),
    InvalidImage(String),
    InvalidGradient(String),
    OutOfBounds(String),
}

impl std::fmt::Display for Round3Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Round3Error::InvalidPath(s) => write!(f, "invalid path: {s}"),
            Round3Error::InvalidImage(s) => write!(f, "invalid image: {s}"),
            Round3Error::InvalidGradient(s) => write!(f, "invalid gradient: {s}"),
            Round3Error::OutOfBounds(s) => write!(f, "out of bounds: {s}"),
        }
    }
}

impl std::error::Error for Round3Error {}

pub type Round3Result<T> = Result<T, Round3Error>;

// ---------- paths round 2 ----------

/// Builds a CGPath arc from straight segments. `steps` is the
/// number of line segments; more steps follow the arc more closely.
pub fn arc_path(center: CGPoint, radius: f32, start: f32, end: f32, steps: usize) -> Round3Result<CGPath> {
    if radius <= 0.0 || steps == 0 {
        return Err(Round3Error::InvalidPath(
            "arc needs a positive radius and at least one step".to_string(),
        ));
    }
    let mut path = CGPath::new();
    for i in 0..=steps {
        let t = start + (end - start) * (i as f32 / steps as f32);
        let p = CGPoint::new(center.x + radius * t.cos(), center.y + radius * t.sin());
        if i == 0 {
            path.move_to(p);
        } else {
            path.add_line_to(p);
        }
    }
    Ok(path)
}

/// A rounded rectangle: four straight edges joined by quarter arcs.
pub fn rounded_rect_path(rect: CGRect, radius: f32) -> Round3Result<CGPath> {
    if radius < 0.0 || radius * 2.0 > rect.width().min(rect.height()) {
        return Err(Round3Error::InvalidPath(
            "corner radius must fit inside the rect".to_string(),
        ));
    }
    let mut path = CGPath::new();
    let x = rect.x();
    let y = rect.y();
    let w = rect.width();
    let h = rect.height();
    let r = radius;
    path.move_to(CGPoint::new(x + r, y));
    path.add_line_to(CGPoint::new(x + w - r, y));
    for i in 1..=4 {
        let t = -std::f32::consts::FRAC_PI_2 + (i as f32 / 4.0) * std::f32::consts::FRAC_PI_2;
        path.add_line_to(CGPoint::new(x + w - r + r * t.cos(), y + r + r * t.sin()));
    }
    path.add_line_to(CGPoint::new(x + w, y + h - r));
    for i in 1..=4 {
        let t = (i as f32 / 4.0) * std::f32::consts::FRAC_PI_2;
        path.add_line_to(CGPoint::new(x + w - r + r * t.cos(), y + h - r + r * t.sin()));
    }
    path.add_line_to(CGPoint::new(x + r, y + h));
    for i in 1..=4 {
        let t = std::f32::consts::FRAC_PI_2 + (i as f32 / 4.0) * std::f32::consts::FRAC_PI_2;
        path.add_line_to(CGPoint::new(x + r + r * t.cos(), y + h - r + r * t.sin()));
    }
    path.add_line_to(CGPoint::new(x, y + r));
    for i in 1..=4 {
        let t = std::f32::consts::PI + (i as f32 / 4.0) * std::f32::consts::FRAC_PI_2;
        path.add_line_to(CGPoint::new(x + r + r * t.cos(), y + r + r * t.sin()));
    }
    path.close();
    Ok(path)
}

/// Counts the dashes a stroked path of this element count would
/// produce with the given dash pattern, cycling the pattern.
pub fn dash_segment_count(element_count: usize, pattern: &[f32]) -> usize {
    if pattern.is_empty() {
        return element_count;
    }
    let total: f32 = pattern.iter().sum();
    if total <= 0.0 {
        return element_count;
    }
    let mut count = 0;
    let mut remaining = element_count as f32;
    let mut phase = 0;
    while remaining > 0.0 {
        let dash = pattern[phase % pattern.len()];
        let take = dash.min(remaining);
        if phase % 2 == 0 && take > 0.0 {
            count += 1;
        }
        remaining -= take;
        phase += 1;
    }
    count
}

/// Winding rule point-in-polygon over the path's flattened points.
pub fn winding_contains(path: &CGPath, point: CGPoint) -> bool {
    let mut winding: i32 = 0;
    for subpath in path.flattened_subpaths() {
        for w in subpath.windows(2) {
            let a = w[0];
            let b = w[1];
            if a.y <= point.y {
                if b.y > point.y && is_left(a, b, point) > 0.0 {
                    winding += 1;
                }
            } else if b.y <= point.y && is_left(a, b, point) < 0.0 {
                winding -= 1;
            }
        }
    }
    winding != 0
}

fn is_left(a: CGPoint, b: CGPoint, p: CGPoint) -> f32 {
    (b.x - a.x) * (p.y - a.y) - (p.x - a.x) * (b.y - a.y)
}

/// Counts MoveTo elements, which is the subpath count.
pub fn subpath_count(path: &CGPath) -> usize {
    path.elements()
        .iter()
        .filter(|e| matches!(e, CGPathElement::MoveTo(_)))
        .count()
}

// ---------- patterns round 2 ----------

#[derive(Debug, Clone)]
pub struct PatternTile {
    pub tile: CGContext,
    pub phase: CGSize,
    pub spacing: CGSize,
}

impl PatternTile {
    pub fn new(tile_width: usize, tile_height: usize) -> Result<Self, CGError> {
        Ok(Self {
            tile: CGContext::new(tile_width, tile_height)?,
            phase: CGSize::new(0.0, 0.0),
            spacing: CGSize::new(0.0, 0.0),
        })
    }

    /// Stamps the tile across `rect`, honoring phase and spacing,
    /// and returns the number of stamps painted.
    pub fn stamp(&self, ctx: &mut CGContext, rect: CGRect) -> usize {
        let tw = self.tile.width as f32;
        let th = self.tile.height as f32;
        let step_x = tw + self.spacing.width;
        let step_y = th + self.spacing.height;
        if step_x <= 0.0 || step_y <= 0.0 {
            return 0;
        }
        let mut stamps = 0;
        let mut y = rect.y() + self.phase.height;
        while y < rect.y() + rect.height() {
            let mut x = rect.x() + self.phase.width;
            while x < rect.x() + rect.width() {
                let w = ((rect.x() + rect.width()) - x).min(tw) as usize;
                let h = ((rect.y() + rect.height()) - y).min(th) as usize;
                for dy in 0..h {
                    for dx in 0..w {
                        if let Some(px) = self.tile.pixel(dx, dy) {
                            ctx.set_pixel(x as usize + dx, y as usize + dy, CGColor::from_rgba_u8(px[0], px[1], px[2], px[3]));
                        }
                    }
                }
                stamps += 1;
                x += step_x;
            }
            y += step_y;
        }
        stamps
    }
}

// ---------- images round 2 ----------

/// Nearest-neighbor resize of raw RGBA bytes.
pub fn resize_rgba(src: &[u8], src_w: usize, src_h: usize, dst_w: usize, dst_h: usize) -> Round3Result<Vec<u8>> {
    if src.len() != src_w * src_h * 4 || dst_w == 0 || dst_h == 0 {
        return Err(Round3Error::InvalidImage(
            "source bytes must match width x height x 4".to_string(),
        ));
    }
    let mut out = vec![0u8; dst_w * dst_h * 4];
    for y in 0..dst_h {
        for x in 0..dst_w {
            let sx = x * src_w / dst_w;
            let sy = y * src_h / dst_h;
            let s = (sy * src_w + sx) * 4;
            let d = (y * dst_w + x) * 4;
            out[d..d + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
    Ok(out)
}

/// Rotates raw RGBA bytes 90 degrees clockwise.
pub fn rotate_rgba_90(src: &[u8], w: usize, h: usize) -> Round3Result<Vec<u8>> {
    if src.len() != w * h * 4 {
        return Err(Round3Error::InvalidImage(
            "source bytes must match width x height x 4".to_string(),
        ));
    }
    let mut out = vec![0u8; src.len()];
    for y in 0..h {
        for x in 0..w {
            let s = (y * w + x) * 4;
            let dx = h - 1 - y;
            let dy = x;
            let d = (dy * h + dx) * 4;
            out[d..d + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
    Ok(out)
}

/// Flips raw RGBA bytes horizontally.
pub fn flip_rgba_horizontal(src: &[u8], w: usize, h: usize) -> Round3Result<Vec<u8>> {
    if src.len() != w * h * 4 {
        return Err(Round3Error::InvalidImage(
            "source bytes must match width x height x 4".to_string(),
        ));
    }
    let mut out = vec![0u8; src.len()];
    for y in 0..h {
        for x in 0..w {
            let s = (y * w + x) * 4;
            let d = (y * w + (w - 1 - x)) * 4;
            out[d..d + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
    Ok(out)
}

/// Crops raw RGBA bytes to a rect, clamping to the source bounds.
pub fn crop_rgba(src: &[u8], w: usize, h: usize, rect: CGRect) -> Round3Result<Vec<u8>> {
    if src.len() != w * h * 4 {
        return Err(Round3Error::InvalidImage(
            "source bytes must match width x height x 4".to_string(),
        ));
    }
    let x0 = (rect.x() as usize).min(w);
    let y0 = (rect.y() as usize).min(h);
    let x1 = ((rect.x() + rect.width()) as usize).min(w);
    let y1 = ((rect.y() + rect.height()) as usize).min(h);
    if x1 <= x0 || y1 <= y0 {
        return Err(Round3Error::OutOfBounds("crop rect is empty".to_string()));
    }
    let cw = x1 - x0;
    let ch = y1 - y0;
    let mut out = vec![0u8; cw * ch * 4];
    for y in 0..ch {
        let s = ((y0 + y) * w + x0) * 4;
        let d = y * cw * 4;
        out[d..d + cw * 4].copy_from_slice(&src[s..s + cw * 4]);
    }
    Ok(out)
}

// ---------- text round 2 ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlignment {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone)]
pub struct TextLine {
    pub text: String,
    pub width: f32,
}

#[derive(Debug, Clone)]
pub struct TextLayout {
    pub font: CTFont,
    pub line_spacing: f32,
    pub alignment: TextAlignment,
}

impl TextLayout {
    pub fn new(font: CTFont) -> Self {
        Self {
            font,
            line_spacing: 0.0,
            alignment: TextAlignment::Left,
        }
    }

    /// Greedy word wrap into lines no wider than `max_width`.
    /// A word longer than the width is split mid-word.
    pub fn wrap(&self, text: &str, max_width: f32) -> Vec<TextLine> {
        let mut lines: Vec<TextLine> = vec![];
        let mut current = String::new();
        let mut current_width = 0.0f32;
        let space_w = self.font.measure_text(" ");
        for word in text.split(' ') {
            let word_w = self.font.measure_text(word);
            if word_w > max_width {
                // Split the long word across lines.
                if !current.is_empty() {
                    lines.push(TextLine { text: std::mem::take(&mut current), width: current_width });
                }
                let mut chunk = String::new();
                let mut chunk_w = 0.0f32;
                for ch in word.chars() {
                    let cw = self.font.advance(ch);
                    if chunk_w + cw > max_width && !chunk.is_empty() {
                        lines.push(TextLine { text: std::mem::take(&mut chunk), width: chunk_w });
                        chunk_w = 0.0;
                    }
                    chunk.push(ch);
                    chunk_w += cw;
                }
                current = chunk;
                current_width = chunk_w;
                continue;
            }
            let extra = if current.is_empty() { 0.0 } else { space_w };
            if current_width + extra + word_w > max_width && !current.is_empty() {
                lines.push(TextLine { text: std::mem::take(&mut current), width: current_width });
                current_width = 0.0;
            }
            if !current.is_empty() {
                current.push(' ');
                current_width += space_w;
            }
            current.push_str(word);
            current_width += word_w;
        }
        if !current.is_empty() || lines.is_empty() {
            lines.push(TextLine { text: current, width: current_width });
        }
        lines
    }

    pub fn line_height(&self) -> f32 {
        self.font.line_height() + self.line_spacing
    }

    /// X offset of a line under the current alignment.
    pub fn line_offset(&self, line: &TextLine, max_width: f32) -> f32 {
        match self.alignment {
            TextAlignment::Left => 0.0,
            TextAlignment::Center => (max_width - line.width) / 2.0,
            TextAlignment::Right => max_width - line.width,
        }
    }

    /// Truncates with an ellipsis so the measured width fits.
    pub fn truncate(&self, text: &str, max_width: f32) -> String {
        let ellipsis = "\u{2026}";
        let ellipsis_w = self.font.measure_text(ellipsis);
        if self.font.measure_text(text) <= max_width {
            return text.to_string();
        }
        let mut out = String::new();
        let mut width = 0.0f32;
        for ch in text.chars() {
            let cw = self.font.advance(ch);
            if width + cw + ellipsis_w > max_width {
                break;
            }
            out.push(ch);
            width += cw;
        }
        out.push_str(ellipsis);
        out
    }
}

// ---------- PDF round 2 ----------

#[derive(Debug, Clone)]
pub struct PdfOutlineEntry {
    pub title: String,
    pub page: usize,
    pub children: Vec<PdfOutlineEntry>,
}

#[derive(Debug, Default)]
pub struct PdfOutline {
    entries: Vec<PdfOutlineEntry>,
}

impl PdfOutline {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, title: &str, page: usize) {
        self.entries.push(PdfOutlineEntry {
            title: title.to_string(),
            page,
            children: vec![],
        });
    }

    pub fn add_child(&mut self, parent_title: &str, title: &str, page: usize) -> bool {
        fn insert(entries: &mut [PdfOutlineEntry], parent: &str, title: &str, page: usize) -> bool {
            for e in entries.iter_mut() {
                if e.title == parent {
                    e.children.push(PdfOutlineEntry {
                        title: title.to_string(),
                        page,
                        children: vec![],
                    });
                    return true;
                }
                if insert(&mut e.children, parent, title, page) {
                    return true;
                }
            }
            false
        }
        insert(&mut self.entries, parent_title, title, page)
    }

    pub fn flatten(&self) -> Vec<(String, usize, usize)> {
        fn walk(entries: &[PdfOutlineEntry], depth: usize, out: &mut Vec<(String, usize, usize)>) {
            for e in entries {
                out.push((e.title.clone(), e.page, depth));
                walk(&e.children, depth + 1, out);
            }
        }
        let mut out = vec![];
        walk(&self.entries, 0, &mut out);
        out
    }

    pub fn page_labels(&self, doc: &CGPDFDocument) -> Vec<String> {
        (0..doc.page_count).map(|i| format!("{}", i + 1)).collect()
    }
}

pub fn pdf_page_count(doc: &CGPDFDocument) -> usize {
    doc.page_count
}

// ---------- colors round 2 ----------

/// Parses #RGB, #RRGGBB, and #RRGGBBAA hex strings.
pub fn color_from_hex(hex: &str) -> Round3Result<CGColor> {
    let hex = hex.strip_prefix('#').unwrap_or(hex);
    let parse = |s: &str| -> Round3Result<u8> {
        u8::from_str_radix(s, 16)
            .map_err(|_| Round3Error::InvalidGradient(format!("bad hex {hex}")))
    };
    match hex.len() {
        3 => {
            let r = parse(&hex[0..1])? * 17;
            let g = parse(&hex[1..2])? * 17;
            let b = parse(&hex[2..3])? * 17;
            Ok(CGColor::from_rgba_u8(r, g, b, 255))
        }
        6 => Ok(CGColor::from_rgba_u8(
            parse(&hex[0..2])?,
            parse(&hex[2..4])?,
            parse(&hex[4..6])?,
            255,
        )),
        8 => Ok(CGColor::from_rgba_u8(
            parse(&hex[0..2])?,
            parse(&hex[2..4])?,
            parse(&hex[4..6])?,
            parse(&hex[6..8])?,
        )),
        _ => Err(Round3Error::InvalidGradient(format!("bad hex {hex}"))),
    }
}

pub fn lighten(color: CGColor, amount: f32) -> CGColor {
    let [r, g, b, a] = color.to_rgba_u8();
    let mix = |c: u8| ((c as f32 + (255.0 - c as f32) * amount.clamp(0.0, 1.0)) as u8).min(255);
    CGColor::from_rgba_u8(mix(r), mix(g), mix(b), a)
}

pub fn darken(color: CGColor, amount: f32) -> CGColor {
    let [r, g, b, a] = color.to_rgba_u8();
    let mix = |c: u8| (c as f32 * (1.0 - amount.clamp(0.0, 1.0))) as u8;
    CGColor::from_rgba_u8(mix(r), mix(g), mix(b), a)
}

/// Named CSS colors, a small fixed table.
pub fn named_color(name: &str) -> Option<CGColor> {
    let table: HashMap<&str, (u8, u8, u8)> = [
        ("black", (0, 0, 0)),
        ("white", (255, 255, 255)),
        ("red", (255, 0, 0)),
        ("green", (0, 128, 0)),
        ("blue", (0, 0, 255)),
        ("yellow", (255, 255, 0)),
        ("orange", (255, 165, 0)),
        ("purple", (128, 0, 128)),
        ("gray", (128, 128, 128)),
    ]
    .into_iter()
    .collect();
    table
        .get(name)
        .map(|(r, g, b)| CGColor::from_rgba_u8(*r, *g, *b, 255))
}

// ---------- gradients round 2 ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GradientExtend {
    Pad,
    Reflect,
    Repeat,
}

#[derive(Debug, Clone)]
pub struct MultiStopGradient {
    pub stops: Vec<(f32, CGColor)>,
    pub extend: GradientExtend,
}

impl MultiStopGradient {
    pub fn new(mut stops: Vec<(f32, CGColor)>) -> Round3Result<Self> {
        if stops.len() < 2 {
            return Err(Round3Error::InvalidGradient(
                "a gradient needs at least two stops".to_string(),
            ));
        }
        stops.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        if stops.first().unwrap().0 < 0.0 || stops.last().unwrap().0 > 1.0 {
            return Err(Round3Error::InvalidGradient(
                "stop locations must sit in [0, 1]".to_string(),
            ));
        }
        Ok(Self {
            stops,
            extend: GradientExtend::Pad,
        })
    }

    pub fn color_at(&self, t: f32) -> CGColor {
        let t = match self.extend {
            GradientExtend::Pad => t.clamp(0.0, 1.0),
            GradientExtend::Reflect => {
                let m = t.rem_euclid(2.0);
                if m > 1.0 { 2.0 - m } else { m }
            }
            GradientExtend::Repeat => t.rem_euclid(1.0),
        };
        if t <= self.stops[0].0 {
            return self.stops[0].1;
        }
        for w in 0..self.stops.len() - 1 {
            let (t0, c0) = self.stops[w];
            let (t1, c1) = self.stops[w + 1];
            if t >= t0 && t <= t1 {
                let frac = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
                return c0.lerp(&c1, frac);
            }
        }
        self.stops.last().unwrap().1
    }

    pub fn fill_horizontal(&self, ctx: &mut CGContext, rect: CGRect) {
        let x0 = rect.x() as usize;
        let y0 = rect.y() as usize;
        let w = rect.width() as usize;
        let h = rect.height() as usize;
        for y in y0..y0 + h {
            for x in x0..x0 + w {
                let t = if w > 1 { (x - x0) as f32 / (w - 1) as f32 } else { 0.0 };
                ctx.set_pixel(x, y, self.color_at(t));
            }
        }
    }
}

// ---------- shadows round 2 ----------

#[derive(Debug, Clone, Copy)]
pub struct ShadowSpec {
    pub color: CGColor,
    pub offset: CGSize,
    pub blur_radius: f32,
    pub opacity: f32,
}

impl ShadowSpec {
    /// The rect the shadow covers, before blurring expands it.
    pub fn shadow_rect(&self, rect: CGRect) -> CGRect {
        CGRect::new(
            rect.x() + self.offset.width - self.blur_radius,
            rect.y() + self.offset.height - self.blur_radius,
            rect.width() + self.blur_radius * 2.0,
            rect.height() + self.blur_radius * 2.0,
        )
    }

    /// Box-blurs the alpha channel of `pixels` in place, radius
    /// in pixels. A radius of 0 leaves the image unchanged.
    pub fn blur_alpha(pixels: &mut [u8], width: usize, height: usize, radius: usize) {
        if radius == 0 || pixels.len() != width * height * 4 {
            return;
        }
        let mut alpha: Vec<u8> = pixels.iter().skip(3).step_by(4).copied().collect();
        let mut out = alpha.clone();
        for y in 0..height {
            for x in 0..width {
                let mut sum: u32 = 0;
                let mut count: u32 = 0;
                let y0 = y.saturating_sub(radius);
                let y1 = (y + radius).min(height - 1);
                let x0 = x.saturating_sub(radius);
                let x1 = (x + radius).min(width - 1);
                for yy in y0..=y1 {
                    for xx in x0..=x1 {
                        sum += alpha[yy * width + xx] as u32;
                        count += 1;
                    }
                }
                out[y * width + x] = (sum / count) as u8;
            }
        }
        alpha = out;
        for (i, a) in alpha.iter().enumerate() {
            pixels[i * 4 + 3] = *a;
        }
    }

    pub fn effective_color(&self) -> CGColor {
        self.color.with_alpha(self.opacity.clamp(0.0, 1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::test_pdf_two_pages;

    #[test]
    fn arc_path_endpoints() {
        let path = arc_path(CGPoint::new(0.0, 0.0), 10.0, 0.0, std::f32::consts::FRAC_PI_2, 4).unwrap();
        assert_eq!(path.element_count(), 5);
        let first = path.current_point().unwrap();
        assert!((first.x - 0.0).abs() < 0.01 && (first.y - 10.0).abs() < 0.01);
        assert!(arc_path(CGPoint::new(0.0, 0.0), 0.0, 0.0, 1.0, 4).is_err());
        assert!(arc_path(CGPoint::new(0.0, 0.0), 10.0, 0.0, 1.0, 0).is_err());
    }

    #[test]
    fn rounded_rect_is_closed_and_bounded() {
        let rect = CGRect::new(0.0, 0.0, 100.0, 50.0);
        let path = rounded_rect_path(rect, 10.0).unwrap();
        assert!(!path.is_empty());
        let bounds = path.bounds().unwrap();
        assert!((bounds.width() - 100.0).abs() < 0.01);
        assert!((bounds.height() - 50.0).abs() < 0.01);
        assert!(rounded_rect_path(rect, 30.0).is_err());
    }

    #[test]
    fn winding_contains_square() {
        let mut path = CGPath::new();
        path.move_to(CGPoint::new(0.0, 0.0));
        path.add_line_to(CGPoint::new(10.0, 0.0));
        path.add_line_to(CGPoint::new(10.0, 10.0));
        path.add_line_to(CGPoint::new(0.0, 10.0));
        path.close();
        assert!(winding_contains(&path, CGPoint::new(5.0, 5.0)));
        assert!(!winding_contains(&path, CGPoint::new(15.0, 5.0)));
        assert_eq!(subpath_count(&path), 1);
    }

    #[test]
    fn dash_segment_count_cycles_pattern() {
        assert_eq!(dash_segment_count(10, &[3.0, 2.0]), 2);
        assert_eq!(dash_segment_count(10, &[]), 10);
        assert_eq!(dash_segment_count(6, &[6.0, 1.0]), 1);
    }

    #[test]
    fn pattern_tile_stamps() {
        let mut tile = PatternTile::new(2, 2).unwrap();
        tile.tile.set_pixel(0, 0, CGColor::red());
        tile.tile.set_pixel(1, 0, CGColor::green());
        tile.tile.set_pixel(0, 1, CGColor::blue());
        tile.tile.set_pixel(1, 1, CGColor::white());
        let mut ctx = CGContext::new(4, 4).unwrap();
        let stamps = tile.stamp(&mut ctx, CGRect::new(0.0, 0.0, 4.0, 4.0));
        assert_eq!(stamps, 4);
        assert_eq!(ctx.pixel(0, 0).unwrap(), [255, 0, 0, 255]);
        assert_eq!(ctx.pixel(3, 3).unwrap(), [255, 255, 255, 255]);
        let mut spaced = PatternTile::new(2, 2).unwrap();
        spaced.spacing = CGSize::new(2.0, 2.0);
        let mut ctx2 = CGContext::new(4, 4).unwrap();
        assert_eq!(spaced.stamp(&mut ctx2, CGRect::new(0.0, 0.0, 4.0, 4.0)), 1);
    }

    #[test]
    fn image_resize_rotate_flip_crop() {
        // 2x1 image: red, green.
        let src = vec![255, 0, 0, 255, 0, 255, 0, 255];
        let big = resize_rgba(&src, 2, 1, 4, 2).unwrap();
        assert_eq!(big.len(), 32);
        assert_eq!(&big[0..4], &[255, 0, 0, 255]);
        assert_eq!(&big[8..12], &[0, 255, 0, 255]);
        let rot = rotate_rgba_90(&src, 2, 1).unwrap();
        assert_eq!(&rot[0..4], &[255, 0, 0, 255]);
        assert_eq!(&rot[4..8], &[0, 255, 0, 255]);
        let flip = flip_rgba_horizontal(&src, 2, 1).unwrap();
        assert_eq!(&flip[0..4], &[0, 255, 0, 255]);
        assert_eq!(&flip[4..8], &[255, 0, 0, 255]);
        let cropped = crop_rgba(&src, 2, 1, CGRect::new(1.0, 0.0, 5.0, 5.0)).unwrap();
        assert_eq!(cropped, vec![0, 255, 0, 255]);
        assert!(resize_rgba(&src, 2, 1, 0, 1).is_err());
        assert!(crop_rgba(&src, 2, 1, CGRect::new(5.0, 5.0, 1.0, 1.0)).is_err());
    }

    #[test]
    fn text_wrap_split_and_truncate() {
        let font = CTFont::test_font(10.0);
        let layout = TextLayout::new(font);
        let lines = layout.wrap("aa bb cc dd", 25.0);
        assert!(lines.len() >= 2, "lines: {}", lines.len());
        for line in &lines {
            assert!(line.width <= 25.0 + 0.01, "width {}", line.width);
        }
        let long = layout.wrap("aaaaaaaaaaaa", 15.0);
        assert!(long.len() >= 2);
        let mut centered = TextLayout::new(CTFont::test_font(10.0));
        centered.alignment = TextAlignment::Center;
        let line = TextLine { text: "ab".into(), width: 10.0 };
        assert_eq!(centered.line_offset(&line, 30.0), 10.0);
        let mut right = TextLayout::new(CTFont::test_font(10.0));
        right.alignment = TextAlignment::Right;
        assert_eq!(right.line_offset(&line, 30.0), 20.0);
        let truncated = layout.truncate("abcdefghij", 25.0);
        assert!(truncated.ends_with('\u{2026}'));
        assert!(layout.font.measure_text(&truncated) <= 25.0 + 0.01);
        assert_eq!(layout.line_height(), layout.font.line_height());
    }

    #[test]
    fn pdf_outline_flattens_and_labels() {
        let mut outline = PdfOutline::new();
        outline.add("Chapter 1", 0);
        outline.add("Chapter 2", 1);
        assert!(outline.add_child("Chapter 1", "Section 1.1", 0));
        assert!(!outline.add_child("Missing", "Section", 0));
        let flat = outline.flatten();
        assert_eq!(flat.len(), 3);
        assert_eq!(flat[1], ("Section 1.1".to_string(), 0, 1));
        let doc = CGPDFDocument::parse(test_pdf_two_pages().as_bytes()).unwrap();
        assert_eq!(pdf_page_count(&doc), 2);
        let labels = outline.page_labels(&doc);
        assert_eq!(labels.len(), pdf_page_count(&doc));
    }

    #[test]
    fn hex_and_named_colors() {
        assert_eq!(color_from_hex("#ff0000").unwrap().to_rgba_u8(), [255, 0, 0, 255]);
        assert_eq!(color_from_hex("#f00").unwrap().to_rgba_u8(), [255, 0, 0, 255]);
        assert_eq!(
            color_from_hex("#00ff0080").unwrap().to_rgba_u8(),
            [0, 255, 0, 128]
        );
        assert!(color_from_hex("#xyz").is_err());
        assert!(color_from_hex("#12345").is_err());
        assert_eq!(named_color("orange").unwrap().to_rgba_u8(), [255, 165, 0, 255]);
        assert_eq!(named_color("nope"), None);
        let red = CGColor::red();
        assert_eq!(lighten(red, 0.5).to_rgba_u8()[1], 127);
        assert_eq!(darken(red, 0.5).to_rgba_u8()[0], 127);
    }

    #[test]
    fn multi_stop_gradient_interpolates_and_extends() {
        let mut g = MultiStopGradient::new(vec![
            (0.0, CGColor::black()),
            (1.0, CGColor::white()),
        ])
        .unwrap();
        assert_eq!(g.color_at(0.0).to_rgba_u8(), [0, 0, 0, 255]);
        assert_eq!(g.color_at(1.0).to_rgba_u8(), [255, 255, 255, 255]);
        let mid = g.color_at(0.5).to_rgba_u8();
        assert!((mid[0] as i32 - 127).abs() <= 1);
        g.extend = GradientExtend::Repeat;
        assert_eq!(g.color_at(1.5).to_rgba_u8(), mid);
        g.extend = GradientExtend::Reflect;
        assert_eq!(g.color_at(1.5).to_rgba_u8(), mid);
        assert!(MultiStopGradient::new(vec![(0.0, CGColor::black())]).is_err());
        assert!(MultiStopGradient::new(vec![
            (0.0, CGColor::black()),
            (1.5, CGColor::white())
        ])
        .is_err());
        let mut ctx = CGContext::new(4, 1).unwrap();
        let g2 = MultiStopGradient::new(vec![
            (0.0, CGColor::black()),
            (1.0, CGColor::white()),
        ])
        .unwrap();
        g2.fill_horizontal(&mut ctx, CGRect::new(0.0, 0.0, 4.0, 1.0));
        assert_eq!(ctx.pixel(0, 0).unwrap(), [0, 0, 0, 255]);
        assert_eq!(ctx.pixel(3, 0).unwrap(), [255, 255, 255, 255]);
    }

    #[test]
    fn shadow_rect_and_blur() {
        let spec = ShadowSpec {
            color: CGColor::black(),
            offset: CGSize::new(2.0, 3.0),
            blur_radius: 4.0,
            opacity: 0.5,
        };
        let r = spec.shadow_rect(CGRect::new(10.0, 10.0, 20.0, 20.0));
        assert_eq!(r.x(), 8.0);
        assert_eq!(r.y(), 9.0);
        assert_eq!(r.width(), 28.0);
        assert_eq!(spec.effective_color().to_rgba_u8()[3], 128);
        let mut pixels = vec![0u8; 3 * 3 * 4];
        pixels[4 * 4 + 3] = 255;
        ShadowSpec::blur_alpha(&mut pixels, 3, 3, 1);
        assert!(pixels[4 * 4 + 3] < 255);
        assert!(pixels[0 * 4 + 3] > 0);
        let mut flat = vec![128u8; 2 * 2 * 4];
        ShadowSpec::blur_alpha(&mut flat, 2, 2, 0);
        assert_eq!(flat[3], 128);
    }
}
