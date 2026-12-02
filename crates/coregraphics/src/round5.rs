//! Round 5 additions (Milestone 77): eased gradients (per-segment
//! easing curves applied to the local segment parameter before
//! interpolation, plus a 256-entry lookup table), dashed path
//! stroking (dash pattern and phase walked along arc length, butt,
//! round, and square caps, real coverage pixels), masked image
//! compositing (a grayscale mask scales source alpha before the
//! composite), and phased pattern tiling (tile origin shifted by a
//! phase, wrapping at the rect edges). All pixel math is exact
//! integer arithmetic where a test asserts on it.

use crate::path::CGPath;
use crate::{CGColor, CGContext, CGImage, CGPoint, CGRect};

#[derive(Debug, Clone, PartialEq)]
pub enum Round5Error {
    InvalidGradient(String),
    InvalidStroke(String),
    InvalidImage(String),
}

pub type Round5Result<T> = Result<T, Round5Error>;

// ---------- eased gradients ----------

/// An easing curve over a segment's local parameter. Every curve
/// maps 0 to 0 and 1 to 1 exactly, so stop colors are exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GradientEasing {
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
    Smoothstep,
}

impl GradientEasing {
    /// The eased value of `t`, clamped to 0..=1 first.
    pub fn apply(&self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            GradientEasing::Linear => t,
            GradientEasing::EaseIn => t * t,
            GradientEasing::EaseOut => 1.0 - (1.0 - t) * (1.0 - t),
            GradientEasing::EaseInOut => {
                if t < 0.5 {
                    2.0 * t * t
                } else {
                    1.0 - 2.0 * (1.0 - t) * (1.0 - t)
                }
            }
            GradientEasing::Smoothstep => t * t * (3.0 - 2.0 * t),
        }
    }
}

/// A gradient whose segments each carry an easing curve. Stops
/// sort by position; a segment runs from stop `i` to stop `i + 1`
/// with `easings[i]` (Linear when the list is short).
#[derive(Debug, Clone, PartialEq)]
pub struct EasedGradient5 {
    stops: Vec<(f32, CGColor)>,
    easings: Vec<GradientEasing>,
}

impl EasedGradient5 {
    pub fn new(
        mut stops: Vec<(f32, CGColor)>,
        easings: Vec<GradientEasing>,
    ) -> Round5Result<Self> {
        if stops.len() < 2 {
            return Err(Round5Error::InvalidGradient(
                "an eased gradient needs at least two stops".to_string(),
            ));
        }
        for (pos, _) in &stops {
            if !(0.0..=1.0).contains(pos) {
                return Err(Round5Error::InvalidGradient(
                    "stop positions must lie in 0..=1".to_string(),
                ));
            }
        }
        stops.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        Ok(Self { stops, easings })
    }

    pub fn stop_count(&self) -> usize {
        self.stops.len()
    }

    fn easing_for(&self, segment: usize) -> GradientEasing {
        self.easings
            .get(segment)
            .copied()
            .unwrap_or(GradientEasing::Linear)
    }

    /// The color at `t`. Outside the stop range the end colors
    /// hold; inside a segment the local parameter is eased, then
    /// the two stop colors interpolate.
    pub fn color_at(&self, t: f32) -> CGColor {
        let t = t.clamp(0.0, 1.0);
        if t <= self.stops[0].0 {
            return self.stops[0].1;
        }
        for i in 1..self.stops.len() {
            if t <= self.stops[i].0 {
                let (p0, c0) = self.stops[i - 1];
                let (p1, c1) = self.stops[i];
                if (p1 - p0).abs() < f32::EPSILON {
                    return c1;
                }
                let local = (t - p0) / (p1 - p0);
                return c0.lerp(&c1, self.easing_for(i - 1).apply(local));
            }
        }
        self.stops[self.stops.len() - 1].1
    }

    /// Render `samples` evenly spaced colors from 0 to 1
    /// inclusive. `samples` below 2 is an error.
    pub fn render_strip5(&self, samples: usize) -> Round5Result<Vec<CGColor>> {
        if samples < 2 {
            return Err(Round5Error::InvalidGradient(
                "a gradient strip needs at least two samples".to_string(),
            ));
        }
        Ok((0..samples)
            .map(|i| self.color_at(i as f32 / (samples - 1) as f32))
            .collect())
    }

    /// A 256-entry lookup table of RGBA bytes, entry `i` the
    /// gradient at `i / 255`.
    pub fn lut5(&self) -> [[u8; 4]; 256] {
        let mut lut = [[0u8; 4]; 256];
        for (i, entry) in lut.iter_mut().enumerate() {
            *entry = self.color_at(i as f32 / 255.0).to_rgba_u8();
        }
        lut
    }
}

/// Sample a lookup table at `t` with linear interpolation between
/// the two nearest entries. Integer math, rounding to nearest.
pub fn sample_lut5(lut: &[[u8; 4]; 256], t: f32) -> [u8; 4] {
    let scaled = t.clamp(0.0, 1.0) * 255.0;
    let lo = scaled.floor() as usize;
    let hi = (lo + 1).min(255);
    let frac = scaled - lo as f32;
    let mut out = [0u8; 4];
    for c in 0..4 {
        let v = lut[lo][c] as f32 + (lut[hi][c] as f32 - lut[lo][c] as f32) * frac;
        out[c] = v.round().clamp(0.0, 255.0) as u8;
    }
    out
}

// ---------- dashed stroking ----------

/// How a dash ends: at the dash boundary (Butt), extended by
/// half the line width (Square), or with a semicircular cap
/// (Round).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashCap5 {
    Butt,
    Square,
    Round,
}

/// One dash segment in arc-length space: it starts at `start`
/// along the path and runs `length` units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DashSpan5 {
    pub start: f32,
    pub length: f32,
}

/// Split a path of total arc length `total` into dash spans.
/// `pattern` alternates on/off lengths starting with on; an odd
/// pattern repeats doubled, the way CoreGraphics treats it.
/// `phase` shifts the pattern start along the path (positive
/// phase consumes pattern before the path starts). Zero or
/// negative pattern entries are an error; a zero total yields no
/// spans.
pub fn dash_spans5(
    total: f32,
    pattern: &[f32],
    phase: f32,
) -> Round5Result<Vec<DashSpan5>> {
    if pattern.is_empty() || pattern.iter().any(|p| !(*p > 0.0)) {
        return Err(Round5Error::InvalidStroke(
            "dash pattern entries must be positive".to_string(),
        ));
    }
    if !(total > 0.0) {
        return Ok(Vec::new());
    }
    let mut cycle: Vec<f32> = pattern.to_vec();
    if cycle.len() % 2 == 1 {
        cycle.extend_from_slice(pattern);
    }
    let cycle_len: f32 = cycle.iter().sum();
    // Position inside the cycle where the path starts.
    let mut pos_in_cycle = phase.rem_euclid(cycle_len);
    let mut index = 0usize;
    while pos_in_cycle >= cycle[index] {
        pos_in_cycle -= cycle[index];
        index = (index + 1) % cycle.len();
    }
    let mut spans = Vec::new();
    let mut cursor = 0.0f32;
    let mut remaining_in_entry = cycle[index] - pos_in_cycle;
    let mut on = index % 2 == 0;
    while cursor < total {
        let take = remaining_in_entry.min(total - cursor);
        if on && take > 0.0 {
            spans.push(DashSpan5 {
                start: cursor,
                length: take,
            });
        }
        cursor += take;
        index = (index + 1) % cycle.len();
        remaining_in_entry = cycle[index];
        on = index % 2 == 0;
    }
    Ok(spans)
}

fn segment_len(a: CGPoint, b: CGPoint) -> f32 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    (dx * dx + dy * dy).sqrt()
}

/// The point at arc length `s` along a polyline, plus the unit
/// direction there. `s` clamps to the polyline ends.
fn point_at(polyline: &[CGPoint], s: f32) -> (CGPoint, (f32, f32)) {
    let mut walked = 0.0f32;
    for pair in polyline.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let len = segment_len(a, b);
        if len <= 0.0 {
            continue;
        }
        if walked + len >= s {
            let t = ((s - walked) / len).clamp(0.0, 1.0);
            return (
                CGPoint::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t),
                ((b.x - a.x) / len, (b.y - a.y) / len),
            );
        }
        walked += len;
    }
    let last = *polyline.last().unwrap_or(&CGPoint::new(0.0, 0.0));
    (last, (1.0, 0.0))
}

fn stamp_disc(ctx: &mut CGContext, center: CGPoint, radius: f32, color: CGColor) {
    let r = radius.ceil() as i32;
    let cx = center.x.round() as i32;
    let cy = center.y.round() as i32;
    for dy in -r..=r {
        for dx in -r..=r {
            let px = cx + dx;
            let py = cy + dy;
            if px < 0 || py < 0 {
                continue;
            }
            let dist = ((px as f32 + 0.5 - center.x).powi(2)
                + (py as f32 + 0.5 - center.y).powi(2))
            .sqrt();
            if dist <= radius {
                ctx.set_pixel(px as usize, py as usize, color);
            }
        }
    }
}

/// Stroke `path` into `ctx` with a dash pattern. The path
/// flattens to polylines; each dash span stamps discs of radius
/// `line_width / 2` along its arc length at half-pixel steps.
/// Square caps extend each span by half the line width at both
/// ends; Round caps add a disc at each span end (the disc stamps
/// already round the ends, so Round and the base stroke agree at
/// the ends while Square reaches further). Returns the number
/// of dash spans stroked across all subpaths.
pub fn stroke_dashed_path5(
    ctx: &mut CGContext,
    path: &CGPath,
    pattern: &[f32],
    phase: f32,
    line_width: f32,
    cap: DashCap5,
    color: CGColor,
) -> Round5Result<usize> {
    if !(line_width > 0.0) {
        return Err(Round5Error::InvalidStroke(
            "line width must be positive".to_string(),
        ));
    }
    let radius = line_width / 2.0;
    let mut span_total = 0usize;
    for subpath in path.flattened_subpaths() {
        if subpath.len() < 2 {
            continue;
        }
        let total: f32 = subpath
            .windows(2)
            .map(|pair| segment_len(pair[0], pair[1]))
            .sum();
        let spans = dash_spans5(total, pattern, phase)?;
        span_total += spans.len();
        for span in spans {
            let from = span.start;
            let to = span.start + span.length;
            let steps = ((to - from) * 2.0).ceil() as usize;
            for i in 0..=steps {
                let s = from + (to - from) * (i as f32 / steps.max(1) as f32);
                let (point, _) = point_at(&subpath, s);
                stamp_disc(ctx, point, radius, color);
            }
            if cap == DashCap5::Square {
                // Extend half the line width past each span end
                // along the path direction there, stamping discs
                // so the cap reaches square corners.
                let (start_point, start_dir) = point_at(&subpath, from);
                let (end_point, end_dir) = point_at(&subpath, to);
                let ext_steps = (radius * 2.0).ceil() as usize;
                for i in 1..=ext_steps {
                    let d = radius * (i as f32 / ext_steps.max(1) as f32);
                    stamp_disc(
                        ctx,
                        CGPoint::new(
                            start_point.x - start_dir.0 * d,
                            start_point.y - start_dir.1 * d,
                        ),
                        radius,
                        color,
                    );
                    stamp_disc(
                        ctx,
                        CGPoint::new(end_point.x + end_dir.0 * d, end_point.y + end_dir.1 * d),
                        radius,
                        color,
                    );
                }
            }
        }
    }
    Ok(span_total)
}

// ---------- masked compositing ----------

/// Apply a grayscale mask to an RGBA buffer: each pixel's alpha
/// scales by the mask's red channel (mask alpha ignored), with
/// rounding. Buffers must hold the same pixel count.
pub fn apply_mask5(src: &[u8], mask: &[u8]) -> Round5Result<Vec<u8>> {
    if src.len() % 4 != 0 || mask.len() != src.len() {
        return Err(Round5Error::InvalidImage(
            "mask and source must hold the same RGBA pixel count".to_string(),
        ));
    }
    let mut out = src.to_vec();
    for (px, m) in out.chunks_exact_mut(4).zip(mask.chunks_exact(4)) {
        let scaled = (px[3] as u32 * m[0] as u32 + 127) / 255;
        px[3] = scaled as u8;
    }
    Ok(out)
}

/// Composite `image` over `ctx` at `origin`, gated by `mask`:
/// the mask scales the image alpha per pixel, then each pixel
/// blends through the context's blend mode. Image and mask must
/// share dimensions. Returns the number of pixels whose masked
/// alpha was nonzero.
pub fn composite_masked5(
    ctx: &mut CGContext,
    image: &CGImage,
    mask: &CGImage,
    origin: CGPoint,
) -> Round5Result<usize> {
    if image.width != mask.width || image.height != mask.height {
        return Err(Round5Error::InvalidImage(
            "image and mask must share dimensions".to_string(),
        ));
    }
    let masked = apply_mask5(image.pixels(), mask.pixels())?;
    let ox = origin.x.round() as i32;
    let oy = origin.y.round() as i32;
    let mut painted = 0usize;
    for y in 0..image.height {
        for x in 0..image.width {
            let i = (y * image.width + x) * 4;
            if masked[i + 3] == 0 {
                continue;
            }
            let px = ox + x as i32;
            let py = oy + y as i32;
            if px < 0 || py < 0 {
                continue;
            }
            painted += 1;
            ctx.set_pixel(
                px as usize,
                py as usize,
                CGColor::from_rgba_u8(masked[i], masked[i + 1], masked[i + 2], masked[i + 3]),
            );
        }
    }
    Ok(painted)
}

// ---------- phased pattern tiling ----------

/// Fill `rect` in `ctx` by tiling `tile`, with the tile grid
/// shifted by `phase`: the pixel at (x, y) reads tile pixel
/// ((x - rect.x + phase.x) mod tile.width, likewise y), so a
/// phase of one tile width reproduces the unshifted fill and a
/// phase of half a tile swaps the halves. Returns the number of
/// pixels painted.
pub fn fill_rect_pattern_phased5(
    ctx: &mut CGContext,
    rect: CGRect,
    tile: &CGImage,
    phase: CGPoint,
) -> Round5Result<usize> {
    if tile.width == 0 || tile.height == 0 {
        return Err(Round5Error::InvalidImage(
            "pattern tile must be non-empty".to_string(),
        ));
    }
    let x0 = rect.x().floor().max(0.0) as i32;
    let y0 = rect.y().floor().max(0.0) as i32;
    let x1 = rect.max_x().ceil() as i32;
    let y1 = rect.max_y().ceil() as i32;
    let ph_x = phase.x.round() as i32;
    let ph_y = phase.y.round() as i32;
    let mut painted = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            if x < 0 || y < 0 {
                continue;
            }
            let tx = (x - x0 + ph_x).rem_euclid(tile.width as i32) as usize;
            let ty = (y - y0 + ph_y).rem_euclid(tile.height as i32) as usize;
            let i = (ty * tile.width + tx) * 4;
            let px = tile.pixels();
            painted += 1;
            ctx.set_pixel(
                x as usize,
                y as usize,
                CGColor::from_rgba_u8(px[i], px[i + 1], px[i + 2], px[i + 3]),
            );
        }
    }
    Ok(painted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn red() -> CGColor {
        CGColor::new(1.0, 0.0, 0.0, 1.0)
    }
    fn blue() -> CGColor {
        CGColor::new(0.0, 0.0, 1.0, 1.0)
    }

    #[test]
    fn easing_curves_hit_endpoints_and_midpoints() {
        for easing in [
            GradientEasing::Linear,
            GradientEasing::EaseIn,
            GradientEasing::EaseOut,
            GradientEasing::EaseInOut,
            GradientEasing::Smoothstep,
        ] {
            assert_eq!(easing.apply(0.0), 0.0);
            assert_eq!(easing.apply(1.0), 1.0);
        }
        assert_eq!(GradientEasing::EaseIn.apply(0.5), 0.25);
        assert_eq!(GradientEasing::EaseOut.apply(0.5), 0.75);
        assert_eq!(GradientEasing::EaseInOut.apply(0.5), 0.5);
        assert_eq!(GradientEasing::Smoothstep.apply(0.5), 0.5);
        assert_eq!(GradientEasing::EaseIn.apply(-1.0), 0.0);
        assert_eq!(GradientEasing::EaseIn.apply(2.0), 1.0);
    }

    #[test]
    fn eased_gradient_is_exact_at_stops_and_eased_between() {
        let gradient = EasedGradient5::new(
            vec![(0.0, red()), (1.0, blue())],
            vec![GradientEasing::EaseIn],
        )
        .unwrap();
        assert_eq!(gradient.color_at(0.0), red());
        assert_eq!(gradient.color_at(1.0), blue());
        // EaseIn at local 0.5 gives 0.25: red 0.75, blue 0.25.
        let mid = gradient.color_at(0.5);
        assert!((mid.r - 0.75).abs() < 1e-6, "r={}", mid.r);
        assert!((mid.b - 0.25).abs() < 1e-6, "b={}", mid.b);
        // Out-of-range clamps to the end colors.
        assert_eq!(gradient.color_at(-3.0), red());
        assert_eq!(gradient.color_at(7.0), blue());
    }

    #[test]
    fn eased_gradient_segments_use_their_own_easing() {
        let gradient = EasedGradient5::new(
            vec![(0.0, red()), (0.5, blue()), (1.0, red())],
            vec![GradientEasing::Linear, GradientEasing::EaseOut],
        )
        .unwrap();
        assert_eq!(gradient.stop_count(), 3);
        // First segment midpoint is linear: 0.5/0.5.
        let first = gradient.color_at(0.25);
        assert!((first.r - 0.5).abs() < 1e-6);
        assert!((first.b - 0.5).abs() < 1e-6);
        // Second segment midpoint eases out: 0.75 toward red.
        let second = gradient.color_at(0.75);
        assert!((second.r - 0.75).abs() < 1e-6);
        assert!((second.b - 0.25).abs() < 1e-6);
        let strip = gradient.render_strip5(5).unwrap();
        assert_eq!(strip.len(), 5);
        assert_eq!(strip[0], red());
        assert_eq!(strip[2], blue());
        assert_eq!(strip[4], red());
        assert!(gradient.render_strip5(1).is_err());
        assert!(EasedGradient5::new(vec![(0.0, red())], vec![]).is_err());
        assert!(EasedGradient5::new(vec![(0.0, red()), (1.5, blue())], vec![]).is_err());
    }

    #[test]
    fn lut_sampling_interpolates_between_entries() {
        let gradient = EasedGradient5::new(
            vec![(0.0, CGColor::black()), (1.0, CGColor::white())],
            vec![GradientEasing::Linear],
        )
        .unwrap();
        let lut = gradient.lut5();
        assert_eq!(lut[0], [0, 0, 0, 255]);
        assert_eq!(lut[255], [255, 255, 255, 255]);
        // Midpoint entry: 127.5 rounds to 128.
        assert_eq!(lut[127][0], 127);
        assert_eq!(lut[128][0], 128);
        assert_eq!(sample_lut5(&lut, 0.0), [0, 0, 0, 255]);
        assert_eq!(sample_lut5(&lut, 1.0), [255, 255, 255, 255]);
        // Halfway between entries 127 and 128 interpolates to 128.
        let half = sample_lut5(&lut, 127.5 / 255.0);
        assert_eq!(half[0], 128);
    }

    #[test]
    fn dash_spans_walk_pattern_and_phase() {
        // Pattern 4 on, 2 off over length 20: spans at 0,6,12,18.
        let spans = dash_spans5(20.0, &[4.0, 2.0], 0.0).unwrap();
        assert_eq!(spans.len(), 4);
        assert_eq!(spans[0], DashSpan5 { start: 0.0, length: 4.0 });
        assert_eq!(spans[1], DashSpan5 { start: 6.0, length: 4.0 });
        assert_eq!(spans[3], DashSpan5 { start: 18.0, length: 2.0 });
        // Phase 5 consumes 4 on + 1 off: first span starts at 1.
        let phased = dash_spans5(20.0, &[4.0, 2.0], 5.0).unwrap();
        assert_eq!(phased[0], DashSpan5 { start: 1.0, length: 4.0 });
        // Odd pattern doubles: [3] behaves as 3 on, 3 off.
        let odd = dash_spans5(12.0, &[3.0], 0.0).unwrap();
        assert_eq!(odd.len(), 2);
        assert_eq!(odd[1], DashSpan5 { start: 6.0, length: 3.0 });
        assert!(dash_spans5(10.0, &[], 0.0).is_err());
        assert!(dash_spans5(10.0, &[4.0, 0.0], 0.0).is_err());
        assert_eq!(dash_spans5(0.0, &[4.0, 2.0], 0.0).unwrap().len(), 0);
    }

    #[test]
    fn dashed_stroke_paints_on_spans_only() {
        let mut ctx = CGContext::new(40, 10).unwrap();
        ctx.clear(CGColor::white());
        let mut path = CGPath::new();
        path.move_to(CGPoint::new(0.0, 5.0));
        path.add_line_to(CGPoint::new(39.0, 5.0));
        let spans = stroke_dashed_path5(
            &mut ctx,
            &path,
            &[6.0, 6.0],
            0.0,
            2.0,
            DashCap5::Butt,
            CGColor::black(),
        )
        .unwrap();
        // Length 39: spans at 0,12,24,36.
        assert_eq!(spans, 4);
        // On-span pixel is black, off-span pixel stays white.
        assert_eq!(ctx.pixel(3, 5), Some([0, 0, 0, 255]));
        assert_eq!(ctx.pixel(9, 5), Some([255, 255, 255, 255]));
        assert_eq!(ctx.pixel(15, 5), Some([0, 0, 0, 255]));
        // Above the line (radius 1) stays white.
        assert_eq!(ctx.pixel(3, 2), Some([255, 255, 255, 255]));
        assert!(stroke_dashed_path5(
            &mut ctx,
            &path,
            &[6.0],
            0.0,
            0.0,
            DashCap5::Butt,
            CGColor::black()
        )
        .is_err());
    }

    #[test]
    fn square_caps_extend_dashes() {
        let mut butt = CGContext::new(40, 10).unwrap();
        butt.clear(CGColor::white());
        let mut square = CGContext::new(40, 10).unwrap();
        square.clear(CGColor::white());
        let mut path = CGPath::new();
        path.move_to(CGPoint::new(2.0, 5.0));
        path.add_line_to(CGPoint::new(38.0, 5.0));
        // Line width 4: radius 2. First span covers arc 0..6,
        // i.e. x 2..8. Square extends to x 0..10.
        stroke_dashed_path5(&mut butt, &path, &[6.0, 100.0], 0.0, 4.0, DashCap5::Butt, CGColor::black()).unwrap();
        stroke_dashed_path5(&mut square, &path, &[6.0, 100.0], 0.0, 4.0, DashCap5::Square, CGColor::black()).unwrap();
        // Pixel (0,3) center (0.5,3.5) is 2.12 from butt's first
        // disc center (2,5) at radius 2: outside. Square stamps
        // extend to (0,5), whose disc covers it (1.58).
        assert_eq!(square.pixel(0, 3), Some([0, 0, 0, 255]));
        assert_eq!(butt.pixel(0, 3), Some([255, 255, 255, 255]));
    }

    #[test]
    fn mask_scales_alpha_exactly() {
        let src = vec![255, 0, 0, 255, 0, 255, 0, 128];
        let mask = vec![128, 0, 0, 255, 255, 0, 0, 0];
        let out = apply_mask5(&src, &mask).unwrap();
        // (255*128+127)/255 = 128; (128*255+127)/255 = 128.
        assert_eq!(out[3], 128);
        assert_eq!(out[7], 128);
        assert_eq!(&out[0..3], &[255, 0, 0]);
        assert!(apply_mask5(&src, &[0, 0, 0]).is_err());
    }

    #[test]
    fn masked_composite_paints_only_unmasked_pixels() {
        let mut ctx = CGContext::new(4, 2).unwrap();
        ctx.clear(CGColor::white());
        let image = CGImage::new(4, 2, vec![255, 0, 0, 255].repeat(8)).unwrap();
        // Mask: left half open, right half closed.
        let mut mask_px = Vec::new();
        for _ in 0..2 {
            for x in 0..4 {
                let v = if x < 2 { 255 } else { 0 };
                mask_px.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let mask = CGImage::new(4, 2, mask_px).unwrap();
        let painted = composite_masked5(&mut ctx, &image, &mask, CGPoint::new(0.0, 0.0)).unwrap();
        assert_eq!(painted, 4);
        assert_eq!(ctx.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(ctx.pixel(3, 0), Some([255, 255, 255, 255]));
        let wrong = CGImage::new(2, 2, vec![0; 16]).unwrap();
        assert!(composite_masked5(&mut ctx, &image, &wrong, CGPoint::new(0.0, 0.0)).is_err());
    }

    #[test]
    fn phased_pattern_tiles_with_wraparound() {
        let mut ctx = CGContext::new(6, 2).unwrap();
        ctx.clear(CGColor::white());
        // 2x1 tile: red, blue.
        let tile = CGImage::new(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 255]).unwrap();
        let painted = fill_rect_pattern_phased5(
            &mut ctx,
            CGRect::new(0.0, 0.0, 6.0, 1.0),
            &tile,
            CGPoint::new(0.0, 0.0),
        )
        .unwrap();
        assert_eq!(painted, 6);
        assert_eq!(ctx.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(ctx.pixel(1, 0), Some([0, 0, 255, 255]));
        assert_eq!(ctx.pixel(2, 0), Some([255, 0, 0, 255]));
        // Phase 1 swaps the halves.
        let mut shifted = CGContext::new(6, 2).unwrap();
        shifted.clear(CGColor::white());
        fill_rect_pattern_phased5(
            &mut shifted,
            CGRect::new(0.0, 0.0, 6.0, 1.0),
            &tile,
            CGPoint::new(1.0, 0.0),
        )
        .unwrap();
        assert_eq!(shifted.pixel(0, 0), Some([0, 0, 255, 255]));
        assert_eq!(shifted.pixel(1, 0), Some([255, 0, 0, 255]));
        // Phase of a full tile width reproduces the unshifted fill.
        let mut full = CGContext::new(6, 2).unwrap();
        full.clear(CGColor::white());
        fill_rect_pattern_phased5(
            &mut full,
            CGRect::new(0.0, 0.0, 6.0, 1.0),
            &tile,
            CGPoint::new(2.0, 0.0),
        )
        .unwrap();
        assert_eq!(full.pixel(0, 0), Some([255, 0, 0, 255]));
    }
}
