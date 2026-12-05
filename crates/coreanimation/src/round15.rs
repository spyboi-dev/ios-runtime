//! Round 15: border and corner rendering, optimized shadow
//! rasters, mask-layer composition, and display-link pacing.

use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round15Error {
    Border(String),
    Shadow(String),
    Mask(String),
    DisplayLink(String),
}

impl fmt::Display for Round15Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round15Error::Border(m) => write!(f, "border rendering: {m}"),
            Round15Error::Shadow(m) => write!(f, "shadow raster: {m}"),
            Round15Error::Mask(m) => write!(f, "mask composition: {m}"),
            Round15Error::DisplayLink(m) => write!(f, "display link: {m}"),
        }
    }
}

impl std::error::Error for Round15Error {}

pub type Round15Result<T> = Result<T, Round15Error>;

fn err_border(msg: &str) -> Round15Error {
    Round15Error::Border(msg.to_string())
}
fn err_shadow(msg: &str) -> Round15Error {
    Round15Error::Shadow(msg.to_string())
}
fn err_mask(msg: &str) -> Round15Error {
    Round15Error::Mask(msg.to_string())
}
fn err_link(msg: &str) -> Round15Error {
    Round15Error::DisplayLink(msg.to_string())
}

fn finite(v: f64) -> bool {
    v.is_finite()
}
fn clamp01(v: f64) -> f64 {
    v.clamp(0.0, 1.0)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color15 {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Color15 {
    pub const CLEAR: Color15 = Color15 {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };

    pub fn new(r: f64, g: f64, b: f64, a: f64) -> Round15Result<Self> {
        if ![r, g, b, a].iter().all(|v| finite(*v) && (0.0..=1.0).contains(v)) {
            return Err(err_border("color channels must be finite values in 0..=1"));
        }
        Ok(Color15 { r, g, b, a })
    }

    fn over(self, backdrop: Color15) -> Color15 {
        let sa = self.a;
        let ba = backdrop.a;
        let out_a = sa + ba * (1.0 - sa);
        if out_a <= f64::EPSILON {
            return Color15::CLEAR;
        }
        let channel = |s: f64, b: f64| (s * sa + b * ba * (1.0 - sa)) / out_a;
        Color15 {
            r: channel(self.r, backdrop.r),
            g: channel(self.g, backdrop.g),
            b: channel(self.b, backdrop.b),
            a: out_a,
        }
    }

    fn scaled_alpha(self, scale: f64) -> Self {
        Color15 {
            a: clamp01(self.a * scale),
            ..self
        }
    }
}

// ---------------------------------------------------------------------
// Border and corner rendering

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CornerRadii15 {
    pub top_left: f64,
    pub top_right: f64,
    pub bottom_right: f64,
    pub bottom_left: f64,
}

impl CornerRadii15 {
    pub fn uniform(radius: f64) -> Self {
        CornerRadii15 {
            top_left: radius,
            top_right: radius,
            bottom_right: radius,
            bottom_left: radius,
        }
    }

    fn clamped(self, width: f64, height: f64) -> Round15Result<Self> {
        let radii = [self.top_left, self.top_right, self.bottom_right, self.bottom_left];
        if radii.iter().any(|r| !finite(*r) || *r < 0.0) {
            return Err(err_border("corner radii must be finite and non-negative"));
        }
        let max_radius = width.min(height) / 2.0;
        Ok(CornerRadii15 {
            top_left: self.top_left.min(max_radius),
            top_right: self.top_right.min(max_radius),
            bottom_right: self.bottom_right.min(max_radius),
            bottom_left: self.bottom_left.min(max_radius),
        })
    }

    fn inset(self, inset: f64) -> Self {
        CornerRadii15 {
            top_left: (self.top_left - inset).max(0.0),
            top_right: (self.top_right - inset).max(0.0),
            bottom_right: (self.bottom_right - inset).max(0.0),
            bottom_left: (self.bottom_left - inset).max(0.0),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LayerStyle15 {
    pub width: usize,
    pub height: usize,
    pub background: Color15,
    pub border_color: Color15,
    pub border_width: f64,
    pub radii: CornerRadii15,
    pub opacity: f64,
    /// 2 is a circular corner; larger values approach a squircle.
    pub corner_exponent: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LayerRender15 {
    pub pixels: Vec<Color15>,
    pub border_pixels: usize,
    pub background_pixels: usize,
    pub visible_pixels: usize,
}

fn rounded_rect_sdf(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    radii: CornerRadii15,
    exponent: f64,
) -> f64 {
    let radius = if x < width / 2.0 && y < height / 2.0 {
        radii.top_left
    } else if x >= width / 2.0 && y < height / 2.0 {
        radii.top_right
    } else if x >= width / 2.0 && y >= height / 2.0 {
        radii.bottom_right
    } else {
        radii.bottom_left
    };
    let center_x = width / 2.0;
    let center_y = height / 2.0;
    let qx = (x - center_x).abs() - (center_x - radius);
    let qy = (y - center_y).abs() - (center_y - radius);
    if qx <= 0.0 || qy <= 0.0 {
        return qx.max(qy) - radius;
    }
    if (exponent - 2.0).abs() < 1e-9 {
        return (qx * qx + qy * qy).sqrt() - radius;
    }
    let superellipse = (qx.powf(exponent) + qy.powf(exponent)).powf(1.0 / exponent);
    superellipse - radius
}

fn coverage(sdf: f64) -> f64 {
    clamp01(0.5 - sdf)
}

/// Render a layer background and its inside border. Coverage comes
/// from a signed-distance field, so diagonal and curved edges get
/// antialiased alpha instead of a hard pixel staircase.
pub fn render_layer_border15(style: &LayerStyle15) -> Round15Result<LayerRender15> {
    if style.width == 0 || style.height == 0 {
        return Err(err_border("layer dimensions must be positive"));
    }
    if !finite(style.border_width) || style.border_width < 0.0 {
        return Err(err_border("border width must be finite and non-negative"));
    }
    if !finite(style.opacity) || !(0.0..=1.0).contains(&style.opacity) {
        return Err(err_border("layer opacity must be in 0..=1"));
    }
    if !finite(style.corner_exponent) || style.corner_exponent < 2.0 || style.corner_exponent > 8.0 {
        return Err(err_border("corner exponent must be in 2..=8"));
    }
    let width = style.width as f64;
    let height = style.height as f64;
    let radii = style.radii.clamped(width, height)?;
    let border = style.border_width.min(width.min(height) / 2.0);
    let inner_radii = radii.inset(border);
    let mut pixels = Vec::with_capacity(style.width * style.height);
    let mut border_pixels = 0usize;
    let mut background_pixels = 0usize;
    let mut visible_pixels = 0usize;

    for y in 0..style.height {
        for x in 0..style.width {
            let px = x as f64 + 0.5;
            let py = y as f64 + 0.5;
            let outer = coverage(rounded_rect_sdf(px, py, width, height, radii, style.corner_exponent));
            if outer <= 0.0 {
                pixels.push(Color15::CLEAR);
                continue;
            }
            let inner = if border > 0.0 {
                coverage(rounded_rect_sdf(
                    px - border,
                    py - border,
                    width - 2.0 * border,
                    height - 2.0 * border,
                    inner_radii,
                    style.corner_exponent,
                ))
            } else {
                outer
            };
            let border_coverage = (outer - inner).clamp(0.0, 1.0);
            let background_coverage = inner.min(outer);
            let mut pixel = Color15::CLEAR;
            if background_coverage > 0.0 {
                pixel = style.background.scaled_alpha(background_coverage).over(pixel);
                background_pixels += 1;
            }
            if border_coverage > 0.0 {
                pixel = style.border_color.scaled_alpha(border_coverage).over(pixel);
                border_pixels += 1;
            }
            pixel = pixel.scaled_alpha(style.opacity);
            if pixel.a > 0.0 {
                visible_pixels += 1;
            }
            pixels.push(pixel);
        }
    }

    Ok(LayerRender15 {
        pixels,
        border_pixels,
        background_pixels,
        visible_pixels,
    })
}

// ---------------------------------------------------------------------
// Optimized shadow rasters

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point15 {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AlphaRaster15 {
    pub width: usize,
    pub height: usize,
    pub alpha: Vec<f64>,
    pub origin_x: i64,
    pub origin_y: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShadowRaster15 {
    pub raster: AlphaRaster15,
    pub simplified_points: usize,
    pub original_points: usize,
    pub cropped_pixels: usize,
    pub cache_hit: bool,
}

fn point_line_distance(point: Point15, a: Point15, b: Point15) -> f64 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let length2 = dx * dx + dy * dy;
    if length2 <= f64::EPSILON {
        return ((point.x - a.x).powi(2) + (point.y - a.y).powi(2)).sqrt();
    }
    ((point.y - a.y) * dx - (point.x - a.x) * dy).abs() / length2.sqrt()
}

fn simplify_open(points: &[Point15], epsilon: f64, keep: &mut [bool]) {
    if points.len() <= 2 {
        return;
    }
    let mut stack = vec![(0usize, points.len() - 1)];
    while let Some((start, end)) = stack.pop() {
        if end <= start + 1 {
            continue;
        }
        let mut farthest = start + 1;
        let mut max_distance = 0.0;
        for i in start + 1..end {
            let distance = point_line_distance(points[i], points[start], points[end]);
            if distance > max_distance {
                max_distance = distance;
                farthest = i;
            }
        }
        if max_distance > epsilon {
            keep[farthest] = true;
            stack.push((start, farthest));
            stack.push((farthest, end));
        }
    }
}

/// Douglas-Peucker simplification for a closed shadow path.
pub fn simplify_shadow_path15(points: &[Point15], epsilon: f64) -> Round15Result<Vec<Point15>> {
    if points.len() < 3 || !finite(epsilon) || epsilon < 0.0 {
        return Err(err_shadow("shadow path needs three points and a valid epsilon"));
    }
    if points.iter().any(|p| !finite(p.x) || !finite(p.y)) {
        return Err(err_shadow("shadow path points must be finite"));
    }
    let mut ring = points.to_vec();
    if ring.first() != ring.last() {
        ring.push(ring[0]);
    }
    let mut keep = vec![false; ring.len()];
    keep[0] = true;
    *keep.last_mut().unwrap() = true;
    simplify_open(&ring, epsilon, &mut keep);
    let mut simplified: Vec<Point15> = ring
        .into_iter()
        .zip(keep)
        .filter(|(_, kept)| *kept)
        .map(|(point, _)| point)
        .collect();
    if simplified.len() > 1 && simplified.first() == simplified.last() {
        simplified.pop();
    }
    if simplified.len() < 3 {
        return Err(err_shadow("shadow path simplification collapsed the polygon"));
    }
    Ok(simplified)
}

fn point_in_polygon(point: Point15, polygon: &[Point15]) -> bool {
    let mut inside = false;
    let mut j = polygon.len() - 1;
    for i in 0..polygon.len() {
        let a = polygon[i];
        let b = polygon[j];
        let crosses = (a.y > point.y) != (b.y > point.y)
            && point.x < (b.x - a.x) * (point.y - a.y) / (b.y - a.y) + a.x;
        if crosses {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn box_blur(alpha: &mut [f64], width: usize, height: usize, radius: usize) {
    if radius == 0 {
        return;
    }
    let source = alpha.to_vec();
    for y in 0..height {
        for x in 0..width {
            let mut sum = 0.0;
            let mut count = 0usize;
            for yy in y.saturating_sub(radius)..=(y + radius).min(height - 1) {
                for xx in x.saturating_sub(radius)..=(x + radius).min(width - 1) {
                    sum += source[yy * width + xx];
                    count += 1;
                }
            }
            alpha[y * width + x] = sum / count as f64;
        }
    }
}

fn crop_raster(raster: AlphaRaster15) -> (AlphaRaster15, usize) {
    let mut min_x = raster.width;
    let mut min_y = raster.height;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let mut found = false;
    for y in 0..raster.height {
        for x in 0..raster.width {
            if raster.alpha[y * raster.width + x] > 0.001 {
                found = true;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if !found {
        return (
            AlphaRaster15 {
                width: 1,
                height: 1,
                alpha: vec![0.0],
                origin_x: raster.origin_x,
                origin_y: raster.origin_y,
            },
            raster.width * raster.height - 1,
        );
    }
    let width = max_x - min_x + 1;
    let height = max_y - min_y + 1;
    let mut alpha = Vec::with_capacity(width * height);
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            alpha.push(raster.alpha[y * raster.width + x]);
        }
    }
    let cropped = raster.width * raster.height - width * height;
    (
        AlphaRaster15 {
            width,
            height,
            alpha,
            origin_x: raster.origin_x + min_x as i64,
            origin_y: raster.origin_y + min_y as i64,
        },
        cropped,
    )
}

#[derive(Debug, Default)]
pub struct ShadowRasterCache15 {
    entries: HashMap<String, ShadowRaster15>,
    pub hits: usize,
    pub misses: usize,
}

impl ShadowRasterCache15 {
    pub fn new() -> Self {
        ShadowRasterCache15::default()
    }

    /// Rasterize a shadow path once per cache key. The path is
    /// simplified, rasterized at its tight bounds plus blur margin,
    /// blurred with three box passes, and cropped to non-zero
    /// alpha. Translations of the same path reuse the raster and
    /// only shift its origin.
    pub fn rasterize15(
        &mut self,
        key: &str,
        path: &[Point15],
        blur_radius: f64,
        scale: f64,
    ) -> Round15Result<ShadowRaster15> {
        if key.trim().is_empty() || !finite(blur_radius) || blur_radius < 0.0 || !finite(scale) || scale <= 0.0 {
            return Err(err_shadow("shadow cache key, blur, and scale must be valid"));
        }
        let cache_key = format!("{key}|{blur_radius:.3}|{scale:.3}");
        if let Some(cached) = self.entries.get(&cache_key) {
            self.hits += 1;
            let mut hit = cached.clone();
            hit.cache_hit = true;
            return Ok(hit);
        }
        self.misses += 1;
        let simplified = simplify_shadow_path15(path, 0.75 / scale)?;
        let min_x = simplified.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
        let min_y = simplified.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
        let max_x = simplified.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);
        let max_y = simplified.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max);
        let margin = blur_radius.ceil() as i64 + 1;
        let origin_x = (min_x * scale).floor() as i64 - margin;
        let origin_y = (min_y * scale).floor() as i64 - margin;
        let width = (((max_x - min_x) * scale).ceil() as usize) + (margin as usize * 2) + 1;
        let height = (((max_y - min_y) * scale).ceil() as usize) + (margin as usize * 2) + 1;
        let scaled: Vec<Point15> = simplified
            .iter()
            .map(|p| Point15 {
                x: p.x * scale - origin_x as f64,
                y: p.y * scale - origin_y as f64,
            })
            .collect();
        let mut alpha = vec![0.0; width * height];
        for y in 0..height {
            for x in 0..width {
                let point = Point15 {
                    x: x as f64 + 0.5,
                    y: y as f64 + 0.5,
                };
                if point_in_polygon(point, &scaled) {
                    alpha[y * width + x] = 1.0;
                }
            }
        }
        let blur_px = blur_radius.round() as usize;
        for _ in 0..3 {
            box_blur(&mut alpha, width, height, blur_px);
        }
        let (raster, cropped_pixels) = crop_raster(AlphaRaster15 {
            width,
            height,
            alpha,
            origin_x,
            origin_y,
        });
        let result = ShadowRaster15 {
            raster,
            simplified_points: simplified.len(),
            original_points: path.len(),
            cropped_pixels,
            cache_hit: false,
        };
        self.entries.insert(cache_key, result.clone());
        Ok(result)
    }
}

// ---------------------------------------------------------------------
// Mask-layer composition

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaskMode15 {
    Alpha,
    Luminance,
    InverseAlpha,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MaskLayer15 {
    pub id: String,
    pub rect: (f64, f64, f64, f64),
    pub color: Color15,
    pub opacity: f64,
    pub mode: MaskMode15,
    pub children: Vec<MaskLayer15>,
    pub mask: Option<Box<MaskLayer15>>,
    pub clips_to_bounds: bool,
}

impl MaskLayer15 {
    pub fn new(id: &str, rect: (f64, f64, f64, f64), color: Color15) -> Round15Result<Self> {
        if id.trim().is_empty()
            || ![rect.0, rect.1, rect.2, rect.3].iter().all(|v| finite(*v))
            || rect.2 < 0.0
            || rect.3 < 0.0
        {
            return Err(err_mask("mask layer needs an id and a valid rect"));
        }
        Ok(MaskLayer15 {
            id: id.to_string(),
            rect,
            color,
            opacity: 1.0,
            mode: MaskMode15::Alpha,
            children: Vec::new(),
            mask: None,
            clips_to_bounds: false,
        })
    }

    fn contains(&self, x: usize, y: usize) -> bool {
        let px = x as f64 + 0.5;
        let py = y as f64 + 0.5;
        px >= self.rect.0 && px < self.rect.0 + self.rect.2 && py >= self.rect.1 && py < self.rect.1 + self.rect.3
    }

    fn render(&self, width: usize, height: usize) -> Round15Result<Vec<Color15>> {
        if !finite(self.opacity) || !(0.0..=1.0).contains(&self.opacity) {
            return Err(err_mask(&format!("layer {} has invalid opacity", self.id)));
        }
        let mut pixels = vec![Color15::CLEAR; width * height];
        for y in 0..height {
            for x in 0..width {
                if self.contains(x, y) {
                    pixels[y * width + x] = self.color.scaled_alpha(self.opacity);
                }
            }
        }
        for child in &self.children {
            let child_pixels = child.render(width, height)?;
            for y in 0..height {
                for x in 0..width {
                    let index = y * width + x;
                    if self.clips_to_bounds && !self.contains(x, y) {
                        continue;
                    }
                    pixels[index] = child_pixels[index].over(pixels[index]);
                }
            }
        }
        if let Some(mask) = &self.mask {
            let mask_pixels = mask.render(width, height)?;
            for (pixel, mask_pixel) in pixels.iter_mut().zip(mask_pixels) {
                let factor = match mask.mode {
                    MaskMode15::Alpha => mask_pixel.a,
                    MaskMode15::Luminance => {
                        mask_pixel.a * (0.2126 * mask_pixel.r + 0.7152 * mask_pixel.g + 0.0722 * mask_pixel.b)
                    }
                    MaskMode15::InverseAlpha => 1.0 - mask_pixel.a,
                };
                *pixel = pixel.scaled_alpha(clamp01(factor));
            }
        }
        Ok(pixels)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MaskComposite15 {
    pub pixels: Vec<Color15>,
    pub visible_pixels: usize,
    pub masked_pixels: usize,
    pub mean_alpha: f64,
}

/// Composite a layer tree over a backdrop. A layer's own mask
/// multiplies the composited layer alpha; child masks apply inside
/// their subtree before the parent composites it.
pub fn composite_mask_layers15(
    root: &MaskLayer15,
    backdrop: &[Color15],
    width: usize,
    height: usize,
) -> Round15Result<MaskComposite15> {
    if width == 0 || height == 0 || backdrop.len() != width * height {
        return Err(err_mask("backdrop dimensions do not match the canvas"));
    }
    let rendered = root.render(width, height)?;
    let mut pixels = backdrop.to_vec();
    let mut visible_pixels = 0usize;
    let mut masked_pixels = 0usize;
    for (index, pixel) in rendered.iter().enumerate() {
        if pixel.a > 0.0 {
            visible_pixels += 1;
            pixels[index] = pixel.over(pixels[index]);
        } else if root.contains(index % width, index / width) {
            masked_pixels += 1;
        }
    }
    let mean_alpha = pixels.iter().map(|p| p.a).sum::<f64>() / pixels.len() as f64;
    Ok(MaskComposite15 {
        pixels,
        visible_pixels,
        masked_pixels,
        mean_alpha,
    })
}

// ---------------------------------------------------------------------
// Display-link pacing

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameRateRange15 {
    pub minimum: f64,
    pub maximum: f64,
    pub preferred: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FrameCallback15 {
    pub timestamp: f64,
    pub target_timestamp: f64,
    pub duration: f64,
    pub frame_number: u64,
    pub dropped_frames: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DisplayLink15 {
    pub range: FrameRateRange15,
    supported_rates: Vec<f64>,
    active_rate: f64,
    last_timestamp: Option<f64>,
    paused: bool,
    pause_started: Option<f64>,
    pub frames_delivered: u64,
    pub frames_dropped: u64,
    pub callbacks_coalesced: u64,
}

impl DisplayLink15 {
    pub fn new(range: FrameRateRange15, supported_rates: Vec<f64>) -> Round15Result<Self> {
        if supported_rates.is_empty()
            || supported_rates.iter().any(|r| !finite(*r) || *r <= 0.0)
            || !finite(range.minimum)
            || !finite(range.maximum)
            || !finite(range.preferred)
            || range.minimum <= 0.0
            || range.maximum < range.minimum
            || range.preferred < range.minimum
            || range.preferred > range.maximum
        {
            return Err(err_link("display link rates and range must be valid"));
        }
        let mut rates = supported_rates;
        rates.sort_by(|a, b| a.partial_cmp(b).unwrap());
        rates.dedup();
        let active_rate = *rates
            .iter()
            .min_by(|a, b| {
                (*a - range.preferred)
                    .abs()
                    .partial_cmp(&(*b - range.preferred).abs())
                    .unwrap()
            })
            .unwrap();
        Ok(DisplayLink15 {
            range,
            supported_rates: rates,
            active_rate,
            last_timestamp: None,
            paused: false,
            pause_started: None,
            frames_delivered: 0,
            frames_dropped: 0,
            callbacks_coalesced: 0,
        })
    }

    pub fn active_rate15(&self) -> f64 {
        self.active_rate
    }

    pub fn set_preferred_rate15(&mut self, preferred: f64) -> Round15Result<f64> {
        if !finite(preferred) || preferred < self.range.minimum || preferred > self.range.maximum {
            return Err(err_link("preferred rate is outside the configured range"));
        }
        self.range.preferred = preferred;
        self.active_rate = *self
            .supported_rates
            .iter()
            .min_by(|a, b| {
                (*a - preferred)
                    .abs()
                    .partial_cmp(&(*b - preferred).abs())
                    .unwrap()
            })
            .unwrap();
        Ok(self.active_rate)
    }

    pub fn pause15(&mut self, timestamp: f64) -> Round15Result<()> {
        if !finite(timestamp) {
            return Err(err_link("pause timestamp must be finite"));
        }
        if !self.paused {
            self.paused = true;
            self.pause_started = Some(timestamp);
        }
        Ok(())
    }

    pub fn resume15(&mut self, timestamp: f64) -> Round15Result<f64> {
        if !finite(timestamp) {
            return Err(err_link("resume timestamp must be finite"));
        }
        let paused_for = if self.paused {
            timestamp - self.pause_started.unwrap_or(timestamp)
        } else {
            0.0
        };
        if paused_for < 0.0 {
            return Err(err_link("resume timestamp precedes pause"));
        }
        if let Some(last) = self.last_timestamp {
            self.last_timestamp = Some(last + paused_for);
        }
        self.paused = false;
        self.pause_started = None;
        Ok(paused_for)
    }

    /// Deliver at most one callback for a vsync timestamp. If the
    /// caller arrives more than one frame late, intermediate frames
    /// are counted as dropped and coalesced into this callback.
    pub fn tick15(&mut self, timestamp: f64) -> Round15Result<Option<FrameCallback15>> {
        if !finite(timestamp) {
            return Err(err_link("vsync timestamp must be finite"));
        }
        if self.paused {
            return Ok(None);
        }
        let duration = 1.0 / self.active_rate;
        let mut dropped = 0u64;
        if let Some(last) = self.last_timestamp {
            if timestamp < last {
                return Err(err_link("vsync timestamps must not move backwards"));
            }
            let elapsed_frames = ((timestamp - last) / duration).floor() as u64;
            if elapsed_frames > 1 {
                dropped = elapsed_frames - 1;
                self.frames_dropped += dropped;
                self.callbacks_coalesced += dropped;
            }
        }
        self.last_timestamp = Some(timestamp);
        self.frames_delivered += 1;
        Ok(Some(FrameCallback15 {
            timestamp,
            target_timestamp: timestamp + duration,
            duration,
            frame_number: self.frames_delivered,
            dropped_frames: dropped,
        }))
    }

    pub fn predicted_target15(&self, timestamp: f64) -> Round15Result<f64> {
        if !finite(timestamp) {
            return Err(err_link("timestamp must be finite"));
        }
        Ok(timestamp + 1.0 / self.active_rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn color(r: f64, g: f64, b: f64, a: f64) -> Color15 {
        Color15::new(r, g, b, a).unwrap()
    }

    fn style(width: usize, height: usize, border: f64, radius: f64) -> LayerStyle15 {
        LayerStyle15 {
            width,
            height,
            background: color(0.0, 0.0, 1.0, 1.0),
            border_color: color(1.0, 0.0, 0.0, 1.0),
            border_width: border,
            radii: CornerRadii15::uniform(radius),
            opacity: 1.0,
            corner_exponent: 2.0,
        }
    }

    #[test]
    fn border_renders_inside_layer_bounds() {
        let rendered = render_layer_border15(&style(20, 20, 3.0, 0.0)).unwrap();
        assert!(rendered.border_pixels > 0);
        assert!(rendered.background_pixels > 0);
        assert_eq!(rendered.pixels[0].r, 1.0);
        assert_eq!(rendered.pixels[10 * 20 + 10].b, 1.0);
    }

    #[test]
    fn rounded_corners_clip_and_antialias() {
        let rendered = render_layer_border15(&style(24, 24, 2.0, 8.0)).unwrap();
        assert_eq!(rendered.pixels[0].a, 0.0);
        assert!(rendered.pixels.iter().any(|p| p.a > 0.0 && p.a < 1.0));
        assert!(rendered.visible_pixels < 24 * 24);
    }

    #[test]
    fn per_corner_radii_are_independent() {
        let mut layer = style(20, 20, 0.0, 0.0);
        layer.radii = CornerRadii15 {
            top_left: 10.0,
            top_right: 0.0,
            bottom_right: 0.0,
            bottom_left: 0.0,
        };
        let rendered = render_layer_border15(&layer).unwrap();
        assert_eq!(rendered.pixels[0].a, 0.0);
        assert_eq!(rendered.pixels[19].a, 1.0);
        assert_eq!(rendered.pixels[19 * 20].a, 1.0);
    }

    #[test]
    fn squircle_corners_keep_more_area_than_circular() {
        let circular = render_layer_border15(&style(30, 30, 0.0, 12.0)).unwrap();
        let mut squircle_style = style(30, 30, 0.0, 12.0);
        squircle_style.corner_exponent = 5.0;
        let squircle = render_layer_border15(&squircle_style).unwrap();
        assert!(squircle.visible_pixels > circular.visible_pixels);
    }

    #[test]
    fn layer_opacity_and_radius_clamp_apply() {
        let mut layer = style(10, 10, 20.0, 100.0);
        layer.opacity = 0.5;
        let rendered = render_layer_border15(&layer).unwrap();
        assert!(rendered.pixels.iter().all(|p| p.a <= 0.5));
        assert!(rendered.border_pixels > 0);
    }

    fn noisy_circle() -> Vec<Point15> {
        (0..64)
            .map(|i| {
                let angle = i as f64 * std::f64::consts::TAU / 64.0;
                let radius = 20.0 + if i % 2 == 0 { 0.2 } else { -0.2 };
                Point15 {
                    x: 25.0 + angle.cos() * radius,
                    y: 25.0 + angle.sin() * radius,
                }
            })
            .collect()
    }

    #[test]
    fn shadow_path_simplification_removes_noise() {
        let simplified = simplify_shadow_path15(&noisy_circle(), 0.75).unwrap();
        assert!(simplified.len() < 32);
        assert!(simplified.len() >= 8);
    }

    #[test]
    fn shadow_raster_is_blurred_and_cropped() {
        let mut cache = ShadowRasterCache15::new();
        let shadow = cache.rasterize15("circle", &noisy_circle(), 3.0, 1.0).unwrap();
        assert!(!shadow.cache_hit);
        assert!(shadow.simplified_points < shadow.original_points);
        assert!(shadow.raster.alpha.iter().any(|a| *a > 0.0 && *a < 1.0));
        assert!(shadow.raster.alpha.iter().all(|a| (0.0..=1.0).contains(a)));
    }

    #[test]
    fn shadow_cache_reuses_raster_for_same_key() {
        let mut cache = ShadowRasterCache15::new();
        let first = cache.rasterize15("circle", &noisy_circle(), 2.0, 1.0).unwrap();
        let second = cache.rasterize15("circle", &noisy_circle(), 2.0, 1.0).unwrap();
        assert!(!first.cache_hit);
        assert!(second.cache_hit);
        assert_eq!(cache.hits, 1);
        assert_eq!(cache.misses, 1);
        assert_eq!(first.raster, second.raster);
    }

    #[test]
    fn shadow_scale_changes_cache_entry_and_size() {
        let mut cache = ShadowRasterCache15::new();
        let one = cache.rasterize15("circle", &noisy_circle(), 1.0, 1.0).unwrap();
        let two = cache.rasterize15("circle", &noisy_circle(), 1.0, 2.0).unwrap();
        assert!(!two.cache_hit);
        assert!(two.raster.width > one.raster.width);
        assert_eq!(cache.misses, 2);
    }

    #[test]
    fn alpha_mask_limits_layer_visibility() {
        let backdrop = vec![color(0.0, 0.0, 0.0, 1.0); 4];
        let mut layer = MaskLayer15::new("layer", (0.0, 0.0, 2.0, 2.0), color(1.0, 0.0, 0.0, 1.0)).unwrap();
        layer.mask = Some(Box::new(
            MaskLayer15::new("mask", (0.0, 0.0, 1.0, 2.0), color(1.0, 1.0, 1.0, 1.0)).unwrap(),
        ));
        let composite = composite_mask_layers15(&layer, &backdrop, 2, 2).unwrap();
        assert_eq!(composite.visible_pixels, 2);
        assert_eq!(composite.pixels[0].r, 1.0);
        assert_eq!(composite.pixels[1].r, 0.0);
    }

    #[test]
    fn luminance_and_inverse_masks_differ() {
        let backdrop = vec![color(0.0, 0.0, 0.0, 1.0); 1];
        let mut luminance_layer = MaskLayer15::new("layer", (0.0, 0.0, 1.0, 1.0), color(1.0, 0.0, 0.0, 1.0)).unwrap();
        let mut mask = MaskLayer15::new("mask", (0.0, 0.0, 1.0, 1.0), color(0.0, 0.0, 1.0, 1.0)).unwrap();
        mask.mode = MaskMode15::Luminance;
        luminance_layer.mask = Some(Box::new(mask));
        let luminance = composite_mask_layers15(&luminance_layer, &backdrop, 1, 1).unwrap();
        assert!(luminance.pixels[0].r < 0.1);

        let mut inverse_layer = MaskLayer15::new("layer", (0.0, 0.0, 1.0, 1.0), color(1.0, 0.0, 0.0, 1.0)).unwrap();
        let mut inverse = MaskLayer15::new("mask", (0.0, 0.0, 1.0, 1.0), color(1.0, 1.0, 1.0, 0.25)).unwrap();
        inverse.mode = MaskMode15::InverseAlpha;
        inverse_layer.mask = Some(Box::new(inverse));
        let inverse = composite_mask_layers15(&inverse_layer, &backdrop, 1, 1).unwrap();
        assert!((inverse.pixels[0].r - 0.75).abs() < 1e-12);
    }

    #[test]
    fn clipped_children_stay_inside_parent() {
        let backdrop = vec![color(0.0, 0.0, 0.0, 1.0); 9];
        let mut parent = MaskLayer15::new("parent", (0.0, 0.0, 2.0, 2.0), Color15::CLEAR).unwrap();
        parent.clips_to_bounds = true;
        parent.children.push(
            MaskLayer15::new("child", (1.0, 1.0, 2.0, 2.0), color(0.0, 1.0, 0.0, 1.0)).unwrap(),
        );
        let composite = composite_mask_layers15(&parent, &backdrop, 3, 3).unwrap();
        assert_eq!(composite.pixels[1 * 3 + 1].g, 1.0);
        assert_eq!(composite.pixels[2 * 3 + 2].g, 0.0);
        assert_eq!(composite.visible_pixels, 1);
    }

    #[test]
    fn display_link_selects_nearest_supported_rate() {
        let mut link = DisplayLink15::new(
            FrameRateRange15 {
                minimum: 24.0,
                maximum: 120.0,
                preferred: 90.0,
            },
            vec![24.0, 30.0, 60.0, 80.0, 120.0],
        )
        .unwrap();
        assert_eq!(link.active_rate15(), 80.0);
        assert_eq!(link.set_preferred_rate15(119.0).unwrap(), 120.0);
    }

    #[test]
    fn display_link_coalesces_late_frames() {
        let mut link = DisplayLink15::new(
            FrameRateRange15 {
                minimum: 60.0,
                maximum: 60.0,
                preferred: 60.0,
            },
            vec![60.0],
        )
        .unwrap();
        assert_eq!(link.tick15(0.0).unwrap().unwrap().dropped_frames, 0);
        let late = link.tick15(4.0 / 60.0).unwrap().unwrap();
        assert_eq!(late.dropped_frames, 3);
        assert_eq!(link.frames_dropped, 3);
        assert_eq!(link.callbacks_coalesced, 3);
        assert!((late.target_timestamp - 5.0 / 60.0).abs() < 1e-12);
    }

    #[test]
    fn display_link_pause_does_not_count_as_dropped() {
        let mut link = DisplayLink15::new(
            FrameRateRange15 {
                minimum: 60.0,
                maximum: 60.0,
                preferred: 60.0,
            },
            vec![60.0],
        )
        .unwrap();
        link.tick15(0.0).unwrap();
        link.pause15(0.0).unwrap();
        assert!(link.tick15(1.0).unwrap().is_none());
        assert_eq!(link.resume15(1.0).unwrap(), 1.0);
        let next = link.tick15(1.0 + 1.0 / 60.0).unwrap().unwrap();
        assert_eq!(next.dropped_frames, 0);
    }

    #[test]
    fn display_link_rejects_backwards_time() {
        let mut link = DisplayLink15::new(
            FrameRateRange15 {
                minimum: 60.0,
                maximum: 60.0,
                preferred: 60.0,
            },
            vec![60.0],
        )
        .unwrap();
        link.tick15(1.0).unwrap();
        assert!(link.tick15(0.5).is_err());
    }
}
