//! Round 4 additions (Milestone 68): paths round 3 (star paths,
//! perimeter and area over flattened subpaths, translate and
//! scale), images round 3 (blend modes, grayscale, invert,
//! channel histograms), text round 3 (deterministic character
//! advances, word wrap, middle truncation, justification
//! spacing), and PDF round 3 (page size classification, total
//! area, aspect ratios). All arithmetic is real; the text
//! advances are a fixed table, not a font.

use crate::path::CGPath;
use crate::{CGColor, CGPDFDocument, CGPathElement, CGPoint, CGRect};

#[derive(Debug, Clone, PartialEq)]
pub enum Round4Error {
    InvalidPath(String),
    InvalidImage(String),
    InvalidText(String),
}

pub type Round4Result<T> = Result<T, Round4Error>;

// ---------- paths round 3 ----------

/// A star polygon: `points` outer vertices alternating with
/// `points` inner vertices, first outer vertex at the top.
/// Closed. Needs at least 3 points and 0 < inner < outer.
pub fn star_path(
    center: CGPoint,
    outer_radius: f32,
    inner_radius: f32,
    points: usize,
) -> Round4Result<CGPath> {
    if points < 3 {
        return Err(Round4Error::InvalidPath(
            "a star needs at least 3 points".to_string(),
        ));
    }
    if outer_radius <= 0.0 || inner_radius <= 0.0 || inner_radius >= outer_radius {
        return Err(Round4Error::InvalidPath(
            "radii must satisfy 0 < inner < outer".to_string(),
        ));
    }
    let mut path = CGPath::new();
    let steps = points * 2;
    for i in 0..steps {
        let radius = if i % 2 == 0 { outer_radius } else { inner_radius };
        let angle = -std::f32::consts::FRAC_PI_2
            + (i as f32) * std::f32::consts::PI / (points as f32);
        let p = CGPoint::new(
            center.x + radius * angle.cos(),
            center.y + radius * angle.sin(),
        );
        if i == 0 {
            path.move_to(p);
        } else {
            path.add_line_to(p);
        }
    }
    path.close();
    Ok(path)
}

/// Total length of every flattened subpath. Closed subpaths
/// include their closing segment because flattening appends the
/// start point.
pub fn path_perimeter(path: &CGPath) -> f32 {
    let mut total = 0.0f32;
    for subpath in path.flattened_subpaths() {
        for pair in subpath.windows(2) {
            let dx = pair[1].x - pair[0].x;
            let dy = pair[1].y - pair[0].y;
            total += (dx * dx + dy * dy).sqrt();
        }
    }
    total
}

/// Total enclosed area over every flattened subpath (shoelace,
/// absolute value per subpath). Open subpaths are treated as
/// closed for the area computation.
pub fn path_area(path: &CGPath) -> f32 {
    let mut total = 0.0f32;
    for subpath in path.flattened_subpaths() {
        if subpath.len() < 3 {
            continue;
        }
        let mut sum = 0.0f32;
        for i in 0..subpath.len() {
            let a = subpath[i];
            let b = subpath[(i + 1) % subpath.len()];
            sum += a.x * b.y - b.x * a.y;
        }
        total += sum.abs() / 2.0;
    }
    total
}

fn map_path_points(path: &CGPath, f: impl Fn(CGPoint) -> CGPoint) -> CGPath {
    let mut out = CGPath::new();
    for element in path.elements() {
        match *element {
            CGPathElement::MoveTo(p) => out.move_to(f(p)),
            CGPathElement::LineTo(p) => out.add_line_to(f(p)),
            CGPathElement::QuadCurveTo(c, end) => out.add_quad_curve_to(f(c), f(end)),
            CGPathElement::CurveTo(c1, c2, end) => out.add_curve_to(f(c1), f(c2), f(end)),
            CGPathElement::ClosePath => out.close(),
        }
    }
    out
}

/// The same path shifted by (dx, dy), control points included.
pub fn translate_path(path: &CGPath, dx: f32, dy: f32) -> CGPath {
    map_path_points(path, |p| CGPoint::new(p.x + dx, p.y + dy))
}

/// The same path scaled about the origin, control points
/// included.
pub fn scale_path(path: &CGPath, sx: f32, sy: f32) -> CGPath {
    map_path_points(path, |p| CGPoint::new(p.x * sx, p.y * sy))
}

// ---------- images round 3 ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlendMode {
    Normal,
    Multiply,
    Screen,
}

fn check_rgba_pair(a: &[u8], b: &[u8]) -> Round4Result<()> {
    if a.len() != b.len() || a.len() % 4 != 0 {
        return Err(Round4Error::InvalidImage(
            "buffers must have equal RGBA length".to_string(),
        ));
    }
    Ok(())
}

fn check_rgba(src: &[u8]) -> Round4Result<()> {
    if src.len() % 4 != 0 {
        return Err(Round4Error::InvalidImage(
            "buffer length must be a multiple of 4".to_string(),
        ));
    }
    Ok(())
}

/// Blend `src` over `dst`, pixel by pixel. Normal composites
/// src over dst by src alpha. Multiply and Screen compute the
/// blended color, then mix it in by src alpha. The output alpha
/// is the standard over-composite alpha.
pub fn blend_rgba(dst: &[u8], src: &[u8], mode: BlendMode) -> Round4Result<Vec<u8>> {
    check_rgba_pair(dst, src)?;
    let mut out = Vec::with_capacity(dst.len());
    for (d, s) in dst.chunks_exact(4).zip(src.chunks_exact(4)) {
        let sa = s[3] as u32;
        let da = d[3] as u32;
        for c in 0..3 {
            let dc = d[c] as u32;
            let sc = s[c] as u32;
            let blended = match mode {
                BlendMode::Normal => sc,
                BlendMode::Multiply => dc * sc / 255,
                BlendMode::Screen => 255 - (255 - dc) * (255 - sc) / 255,
            };
            let mixed = (blended * sa + dc * (255 - sa)) / 255;
            out.push(mixed as u8);
        }
        let alpha = sa + da * (255 - sa) / 255;
        out.push(alpha as u8);
    }
    Ok(out)
}

/// Grayscale by integer luma (299R + 587G + 114B) / 1000. Alpha
/// is preserved.
pub fn grayscale_rgba(src: &[u8]) -> Round4Result<Vec<u8>> {
    check_rgba(src)?;
    let mut out = Vec::with_capacity(src.len());
    for px in src.chunks_exact(4) {
        let luma = (299 * px[0] as u32 + 587 * px[1] as u32 + 114 * px[2] as u32) / 1000;
        out.extend_from_slice(&[luma as u8, luma as u8, luma as u8, px[3]]);
    }
    Ok(out)
}

/// Invert the color channels; alpha is preserved.
pub fn invert_rgba(src: &[u8]) -> Round4Result<Vec<u8>> {
    check_rgba(src)?;
    let mut out = Vec::with_capacity(src.len());
    for px in src.chunks_exact(4) {
        out.extend_from_slice(&[255 - px[0], 255 - px[1], 255 - px[2], px[3]]);
    }
    Ok(out)
}

/// Per-channel value counts: [R, G, B, A], each 256 bins.
pub fn channel_histogram(src: &[u8]) -> Round4Result<[[u32; 256]; 4]> {
    check_rgba(src)?;
    let mut hist = [[0u32; 256]; 4];
    for px in src.chunks_exact(4) {
        for c in 0..4 {
            hist[c][px[c] as usize] += 1;
        }
    }
    Ok(hist)
}

/// The most common color in the image by exact RGBA match.
/// Ties resolve to the color seen first. `None` for an empty
/// image.
pub fn dominant_color(src: &[u8]) -> Round4Result<Option<CGColor>> {
    check_rgba(src)?;
    if src.is_empty() {
        return Ok(None);
    }
    let mut best: Option<([u8; 4], u32)> = None;
    for px in src.chunks_exact(4) {
        let key = [px[0], px[1], px[2], px[3]];
        let count = src
            .chunks_exact(4)
            .filter(|q| q[0] == key[0] && q[1] == key[1] && q[2] == key[2] && q[3] == key[3])
            .count() as u32;
        match best {
            Some((_, best_count)) if count <= best_count => {}
            _ => best = Some((key, count)),
        }
    }
    Ok(best.map(|(px, _)| {
        CGColor::new(
            px[0] as f32 / 255.0,
            px[1] as f32 / 255.0,
            px[2] as f32 / 255.0,
            px[3] as f32 / 255.0,
        )
    }))
}

// ---------- text round 3 ----------

/// Deterministic advance width for one character at `font_size`.
/// A fixed table, not a font: space is narrow, i/l/./,/! are
/// narrowest, m/w/M/W are widest, everything else is mid.
pub fn char_advance(c: char, font_size: f32) -> f32 {
    let factor = match c {
        ' ' => 0.30,
        'i' | 'l' | '.' | ',' | '!' | '\'' | '|' => 0.28,
        'm' | 'w' | 'M' | 'W' => 0.85,
        _ => 0.55,
    };
    factor * font_size
}

/// Total advance width of a string at `font_size`.
pub fn measure_text_width(text: &str, font_size: f32) -> f32 {
    text.chars().map(|c| char_advance(c, font_size)).sum()
}

/// Greedy word wrap: words join a line while they fit in
/// `max_width`. A single word wider than the line stays whole on
/// its own line. Empty input gives no lines.
pub fn wrap_text(text: &str, max_width: f32, font_size: f32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        if current.is_empty() {
            current = word.to_string();
            continue;
        }
        let candidate = format!("{current} {word}");
        if measure_text_width(&candidate, font_size) <= max_width {
            current = candidate;
        } else {
            lines.push(std::mem::take(&mut current));
            current = word.to_string();
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// Truncate the middle of a string to at most `max_chars`
/// characters, marking the cut with an ellipsis. The left side
/// keeps the extra character when the split is odd. Strings
/// that fit come back unchanged.
pub fn truncate_middle(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_string();
    }
    if max_chars == 0 {
        return String::new();
    }
    if max_chars < 3 {
        return chars[..max_chars].iter().collect();
    }
    let keep = max_chars - 1;
    let left = keep / 2 + keep % 2;
    let right = keep / 2;
    let head: String = chars[..left].iter().collect();
    let tail: String = chars[chars.len() - right..].iter().collect();
    format!("{head}…{tail}")
}

/// Extra width to add to each inter-word gap so `line` spans
/// `target_width`. Zero when the line has no gaps or already
/// meets the target.
pub fn justify_spacing(line: &str, target_width: f32, font_size: f32) -> f32 {
    let gaps = line.matches(' ').count();
    if gaps == 0 {
        return 0.0;
    }
    let width = measure_text_width(line, font_size);
    if width >= target_width {
        return 0.0;
    }
    (target_width - width) / gaps as f32
}

// ---------- PDF round 3 ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageSize {
    Letter,
    Legal,
    A4,
    A5,
    Custom,
}

/// Classify a media box by its dimensions (points, ±2 tolerance,
/// either orientation).
pub fn classify_page_size(media_box: CGRect) -> PageSize {
    let w = media_box.width();
    let h = media_box.height();
    let (short, long) = if w <= h { (w, h) } else { (h, w) };
    let close = |a: f32, b: f32| (a - b).abs() <= 2.0;
    if close(short, 612.0) && close(long, 792.0) {
        PageSize::Letter
    } else if close(short, 612.0) && close(long, 1008.0) {
        PageSize::Legal
    } else if close(short, 595.0) && close(long, 842.0) {
        PageSize::A4
    } else if close(short, 420.0) && close(long, 595.0) {
        PageSize::A5
    } else {
        PageSize::Custom
    }
}

/// The classified size of every page, in order.
pub fn pdf_page_sizes(doc: &CGPDFDocument) -> Vec<PageSize> {
    let count = crate::round3::pdf_page_count(doc);
    (0..count)
        .filter_map(|i| doc.media_box(i))
        .map(classify_page_size)
        .collect()
}

/// Sum of every page's media box area, in square points.
pub fn pdf_total_area(doc: &CGPDFDocument) -> f32 {
    let count = crate::round3::pdf_page_count(doc);
    (0..count)
        .filter_map(|i| doc.media_box(i))
        .map(|b| b.width() * b.height())
        .sum()
}

/// Width over height for one page. `None` when the page has no
/// media box or zero height.
pub fn page_aspect_ratio(doc: &CGPDFDocument, index: usize) -> Option<f32> {
    let b = doc.media_box(index)?;
    if b.height() == 0.0 {
        return None;
    }
    Some(b.width() / b.height())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::test_pdf_two_pages;

    #[test]
    fn star_path_has_two_vertices_per_point() {
        let star = star_path(CGPoint::new(50.0, 50.0), 40.0, 16.0, 5).unwrap();
        // 1 move + 9 lines + 1 close.
        assert_eq!(star.element_count(), 11);
        let bounds = star.bounds().unwrap();
        // Outer vertices at -18 and 198 degrees bound the width:
        // 2 * 40 * cos(18°) = 76.08. Height runs from the top
        // vertex to the 54/126-degree pair: 40 * (1 + sin(54°))
        // = 72.36.
        assert!((bounds.width() - 76.08).abs() < 0.5);
        assert!((bounds.height() - 72.36).abs() < 0.5);
        assert!(star_path(CGPoint::new(0.0, 0.0), 10.0, 20.0, 5).is_err());
        assert!(star_path(CGPoint::new(0.0, 0.0), 10.0, 5.0, 2).is_err());
    }

    #[test]
    fn square_perimeter_and_area_are_exact() {
        let square = CGPath::from_rect(CGRect::new(0.0, 0.0, 10.0, 10.0));
        assert_eq!(path_perimeter(&square), 40.0);
        assert_eq!(path_area(&square), 100.0);
    }

    #[test]
    fn translate_and_scale_move_bounds() {
        let square = CGPath::from_rect(CGRect::new(0.0, 0.0, 10.0, 10.0));
        let moved = translate_path(&square, 5.0, 7.0);
        let b = moved.bounds().unwrap();
        assert_eq!((b.x(), b.y(), b.width(), b.height()), (5.0, 7.0, 10.0, 10.0));
        let scaled = scale_path(&square, 2.0, 3.0);
        let b = scaled.bounds().unwrap();
        assert_eq!((b.width(), b.height()), (20.0, 30.0));
        assert_eq!(path_area(&scaled), 600.0);
    }

    #[test]
    fn blend_modes_compute_exact_pixels() {
        let dst = [200u8, 100, 50, 255];
        let src = [100u8, 200, 50, 255];
        // Multiply: 200*100/255 = 78, 100*200/255 = 78, 50*50/255 = 9.
        assert_eq!(
            blend_rgba(&dst, &src, BlendMode::Multiply).unwrap(),
            vec![78, 78, 9, 255]
        );
        // Screen: 255-55*155/255 = 222, 255-155*55/255 = 222,
        // 255-205*205/255 = 91.
        assert_eq!(
            blend_rgba(&dst, &src, BlendMode::Screen).unwrap(),
            vec![222, 222, 91, 255]
        );
        // Normal with half alpha: (100*128 + 200*127)/255 = 149.
        let half = [100u8, 200, 50, 128];
        let out = blend_rgba(&dst, &half, BlendMode::Normal).unwrap();
        assert_eq!(out[0], 149);
        assert_eq!(out[3], 255);
        assert!(blend_rgba(&dst, &[0u8; 3], BlendMode::Normal).is_err());
    }

    #[test]
    fn grayscale_invert_histogram_and_dominant() {
        let img = [255u8, 0, 0, 255, 255, 0, 0, 255, 0, 0, 255, 128];
        let gray = grayscale_rgba(&img).unwrap();
        // Red luma: 299*255/1000 = 76. Blue luma: 114*255/1000 = 29.
        assert_eq!(&gray[0..4], &[76, 76, 76, 255]);
        assert_eq!(&gray[8..12], &[29, 29, 29, 128]);
        let inv = invert_rgba(&img).unwrap();
        assert_eq!(&inv[0..4], &[0, 255, 255, 255]);
        let hist = channel_histogram(&img).unwrap();
        assert_eq!(hist[0][255], 2);
        assert_eq!(hist[2][255], 1);
        assert_eq!(hist[3][255], 2);
        let dom = dominant_color(&img).unwrap().unwrap();
        assert_eq!((dom.r, dom.g, dom.b, dom.a), (1.0, 0.0, 0.0, 1.0));
        assert!(dominant_color(&[]).unwrap().is_none());
    }

    #[test]
    fn text_measure_wrap_truncate_justify() {
        // "im" at size 10: 0.28*10 + 0.85*10 = 11.3.
        assert!((measure_text_width("im", 10.0) - 11.3).abs() < 0.001);
        // "aa bb" at size 10: each word 11.0, space 3.0 → 25.0.
        let lines = wrap_text("aa bb cc", 25.0, 10.0);
        assert_eq!(lines, vec!["aa bb".to_string(), "cc".to_string()]);
        assert!(wrap_text("", 25.0, 10.0).is_empty());
        assert_eq!(truncate_middle("abcdefghij", 5), "ab…ij");
        assert_eq!(truncate_middle("abc", 5), "abc");
        assert_eq!(truncate_middle("abcdef", 2), "ab");
        // "aa bb" width 25 at size 10, target 35, one gap → 10.
        assert_eq!(justify_spacing("aa bb", 35.0, 10.0), 10.0);
        assert_eq!(justify_spacing("aa", 35.0, 10.0), 0.0);
    }

    #[test]
    fn pdf_sizes_area_and_aspect() {
        assert_eq!(
            classify_page_size(CGRect::new(0.0, 0.0, 612.0, 792.0)),
            PageSize::Letter
        );
        assert_eq!(
            classify_page_size(CGRect::new(0.0, 0.0, 842.0, 595.0)),
            PageSize::A4
        );
        assert_eq!(
            classify_page_size(CGRect::new(0.0, 0.0, 100.0, 100.0)),
            PageSize::Custom
        );
        let doc = CGPDFDocument::parse(test_pdf_two_pages().as_bytes()).unwrap();
        // Page 1 is Letter (612x792); page 2 is 300x400.
        assert_eq!(pdf_page_sizes(&doc), vec![PageSize::Letter, PageSize::Custom]);
        assert_eq!(pdf_total_area(&doc), 612.0 * 792.0 + 300.0 * 400.0);
        let ratio = page_aspect_ratio(&doc, 0).unwrap();
        assert!((ratio - 612.0 / 792.0).abs() < 0.001);
        assert!(page_aspect_ratio(&doc, 9).is_none());
    }
}
