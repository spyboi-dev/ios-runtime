//! CoreGraphics-compatible drawing: contexts, paths, colors, images,
//! gradients, and test-font metrics. Milestone 6.
//! Pixels live in an in-memory RGBA buffer; there is no GPU here.

pub mod bitmap;
pub mod colorspace;
pub mod data;
pub mod exif;
pub mod imagedestination;
pub mod imagesource;
pub mod path;
pub mod pattern;
pub mod pdf;
pub mod pdf_context;
pub mod round3;
pub mod round4;
pub mod round5;
pub mod round6;
pub mod round7;
pub mod round8;
pub mod round9;
pub mod round10;
pub mod round11;
pub mod round12;
pub mod round13;
pub mod round14;
pub mod round15;
pub mod round16;
pub mod round17;
pub mod shading;
pub mod text;

pub use bitmap::CGBitmapContext;
pub use colorspace::CGColorSpace;
pub use data::{CGDataConsumer, CGDataProvider};
pub use exif::{ExifData, ExifError};
pub use imagedestination::CGImageDestination;
pub use imagesource::{CGImageProperties, CGImageSource};
pub use path::{fill_path, CGPath, CGPathElement};
pub use pattern::{fill_rect_with_pattern, CGPattern};
pub use pdf::{CGPDFDocument, CGPDFPage};
pub use pdf_context::CGPDFContext;
pub use shading::CGShading;
pub use text::{CTFont, CTFramesetter, CTLine};

use std::fmt;

#[derive(Debug)]
pub enum CGError {
    InvalidSize { width: usize, height: usize },
    InvalidImageData { expected: usize, got: usize },
    OutOfBounds { x: usize, y: usize },
    InvalidPdf { reason: String },
    InvalidFont { reason: String },
    InvalidDestination { reason: String },
}

impl fmt::Display for CGError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSize { width, height } => {
                write!(f, "invalid context size {width}x{height}")
            }
            Self::InvalidImageData { expected, got } => {
                write!(f, "image data is {got} bytes, expected {expected}")
            }
            Self::OutOfBounds { x, y } => write!(f, "pixel ({x}, {y}) is outside the image"),
            Self::InvalidPdf { reason } => write!(f, "invalid PDF: {reason}"),
            Self::InvalidFont { reason } => write!(f, "invalid font: {reason}"),
            Self::InvalidDestination { reason } => {
                write!(f, "invalid image destination: {reason}")
            }
        }
    }
}

impl std::error::Error for CGError {}

/// Blend modes for painting onto existing pixels. `Normal` is
/// source-over, the previous behavior; the others combine the
/// source and backdrop colors per channel, then composite with
/// the source alpha.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CGBlendMode {
    Normal,
    Multiply,
    Screen,
    Overlay,
    /// Destination-out: the source alpha erases the backdrop,
    /// leaving its color where any alpha remains.
    Clear,
}

/// Blend `src` onto `dst` under `mode`. `Normal` is source-over;
/// the others combine the colors per channel first, then
/// composite with the source alpha. Over a transparent backdrop
/// the mode result is what the source color blends with black,
/// matching CoreGraphics.
fn blend_with_mode(dst: [u8; 4], src: [u8; 4], mode: CGBlendMode) -> [u8; 4] {
    if mode == CGBlendMode::Normal {
        return blend(dst, src);
    }
    let sa = src[3] as f32 / 255.0;
    if sa <= 0.0 {
        return dst;
    }
    if mode == CGBlendMode::Clear {
        let da = dst[3] as f32 / 255.0;
        let out_a = da * (1.0 - sa);
        if out_a <= 0.0 {
            return [0, 0, 0, 0];
        }
        return [dst[0], dst[1], dst[2], (out_a * 255.0).round() as u8];
    }
    let da = dst[3] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    let mut out = [0u8; 4];
    for i in 0..3 {
        let s = src[i] as f32 / 255.0;
        let d = dst[i] as f32 / 255.0;
        let m = match mode {
            CGBlendMode::Multiply => s * d,
            CGBlendMode::Screen => 1.0 - (1.0 - s) * (1.0 - d),
            CGBlendMode::Overlay => {
                if d < 0.5 {
                    2.0 * s * d
                } else {
                    1.0 - 2.0 * (1.0 - s) * (1.0 - d)
                }
            }
            CGBlendMode::Normal | CGBlendMode::Clear => unreachable!(),
        };
        let v = m * sa + d * da * (1.0 - sa);
        out[i] = (v / out_a.max(1e-6) * 255.0).clamp(0.0, 255.0).round() as u8;
    }
    out[3] = (out_a * 255.0).clamp(0.0, 255.0).round() as u8;
    out
}

#[derive(Debug, Clone, Copy, PartialEq)]

pub struct CGPoint {
    pub x: f32,
    pub y: f32,
}

impl CGPoint {
    pub fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CGSize {
    pub width: f32,
    pub height: f32,
}

impl CGSize {
    pub fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}


impl Default for CGPoint {
    fn default() -> Self {
        Self::new(0.0, 0.0)
    }
}

impl Default for CGSize {
    fn default() -> Self {
        Self::new(0.0, 0.0)
    }
}

impl Default for CGRect {
    fn default() -> Self {
        Self::new(0.0, 0.0, 0.0, 0.0)
    }
}

impl CGRect {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            origin: CGPoint::new(x, y),
            size: CGSize::new(width, height),
        }
    }

    pub fn x(&self) -> f32 {
        self.origin.x
    }

    pub fn y(&self) -> f32 {
        self.origin.y
    }

    pub fn width(&self) -> f32 {
        self.size.width
    }

    pub fn height(&self) -> f32 {
        self.size.height
    }

    pub fn max_x(&self) -> f32 {
        self.origin.x + self.size.width
    }

    pub fn max_y(&self) -> f32 {
        self.origin.y + self.size.height
    }

    pub fn center(&self) -> CGPoint {
        CGPoint::new(
            self.origin.x + self.size.width / 2.0,
            self.origin.y + self.size.height / 2.0,
        )
    }

    pub fn contains(&self, p: CGPoint) -> bool {
        p.x >= self.origin.x
            && p.x < self.max_x()
            && p.y >= self.origin.y
            && p.y < self.max_y()
    }

    pub fn intersects(&self, other: &CGRect) -> bool {
        self.origin.x < other.max_x()
            && other.origin.x < self.max_x()
            && self.origin.y < other.max_y()
            && other.origin.y < self.max_y()
    }
}

/// A 2D affine transform: `x' = a*x + c*y + tx`,
/// `y' = b*x + d*y + ty`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CGAffineTransform {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub tx: f32,
    pub ty: f32,
}

impl CGAffineTransform {
    pub fn identity() -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx: 0.0,
            ty: 0.0,
        }
    }

    pub fn translation(tx: f32, ty: f32) -> Self {
        Self {
            tx,
            ty,
            ..Self::identity()
        }
    }

    pub fn scale(sx: f32, sy: f32) -> Self {
        Self {
            a: sx,
            d: sy,
            ..Self::identity()
        }
    }

    pub fn rotation(angle: f32) -> Self {
        Self {
            a: angle.cos(),
            b: angle.sin(),
            c: -angle.sin(),
            d: angle.cos(),
            tx: 0.0,
            ty: 0.0,
        }
    }

    pub fn is_identity(&self) -> bool {
        *self == Self::identity()
    }

    /// Apply the transform to a point.
    pub fn apply(&self, p: CGPoint) -> CGPoint {
        CGPoint::new(
            self.a * p.x + self.c * p.y + self.tx,
            self.b * p.x + self.d * p.y + self.ty,
        )
    }

    /// `self.concat(other)` applies `other` first, then `self`,
    /// matching CoreGraphics.
    pub fn concat(&self, other: &Self) -> Self {
        Self {
            a: self.a * other.a + self.c * other.b,
            b: self.b * other.a + self.d * other.b,
            c: self.a * other.c + self.c * other.d,
            d: self.b * other.c + self.d * other.d,
            tx: self.a * other.tx + self.c * other.ty + self.tx,
            ty: self.b * other.tx + self.d * other.ty + self.ty,
        }
    }

    /// The inverse transform, or None when the matrix is
    /// singular.
    pub fn inverted(&self) -> Option<Self> {
        let det = self.a * self.d - self.b * self.c;
        if det.abs() < f32::EPSILON {
            return None;
        }
        Some(Self {
            a: self.d / det,
            b: -self.b / det,
            c: -self.c / det,
            d: self.a / det,
            tx: (self.c * self.ty - self.d * self.tx) / det,
            ty: (self.b * self.tx - self.a * self.ty) / det,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CGColor {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl CGColor {
    pub fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub fn rgb(r: f32, g: f32, b: f32) -> Self {
        Self::new(r, g, b, 1.0)
    }

    pub fn white() -> Self {
        Self::rgb(1.0, 1.0, 1.0)
    }

    pub fn black() -> Self {
        Self::rgb(0.0, 0.0, 0.0)
    }

    pub fn red() -> Self {
        Self::rgb(1.0, 0.0, 0.0)
    }

    pub fn green() -> Self {
        Self::rgb(0.0, 1.0, 0.0)
    }

    pub fn blue() -> Self {
        Self::rgb(0.0, 0.0, 1.0)
    }

    pub fn clear() -> Self {
        Self::new(0.0, 0.0, 0.0, 0.0)
    }

    pub fn from_rgba_u8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self::new(
            r as f32 / 255.0,
            g as f32 / 255.0,
            b as f32 / 255.0,
            a as f32 / 255.0,
        )
    }

    pub fn to_rgba_u8(&self) -> [u8; 4] {
        [
            (self.r.clamp(0.0, 1.0) * 255.0).round() as u8,
            (self.g.clamp(0.0, 1.0) * 255.0).round() as u8,
            (self.b.clamp(0.0, 1.0) * 255.0).round() as u8,
            (self.a.clamp(0.0, 1.0) * 255.0).round() as u8,
        ]
    }

    pub fn with_alpha(&self, a: f32) -> Self {
        Self::new(self.r, self.g, self.b, a)
    }

    pub fn lerp(&self, other: &CGColor, t: f32) -> CGColor {
        let t = t.clamp(0.0, 1.0);
        CGColor::new(
            self.r + (other.r - self.r) * t,
            self.g + (other.g - self.g) * t,
            self.b + (other.b - self.b) * t,
            self.a + (other.a - self.a) * t,
        )
    }
}

/// Separable box blur over an RGBA buffer, in place. Each pass
/// averages a `(2 * radius + 1)` window with edge clamping, in
/// f32, rounding only when writing back to bytes.
/// Separable Gaussian blur with sigma `sigma` and kernel
/// support `ceil(3 * sigma)`: samples beyond 3 sigma carry
/// under 0.5% weight and are dropped, so the halo ends there.
/// Edge samples clamp to the border pixel.
fn gaussian_blur(pixels: &mut [u8], width: usize, height: usize, sigma: f32) {
    if sigma <= 0.0 || width == 0 || height == 0 {
        return;
    }
    let support = (3.0 * sigma).ceil() as i32;
    let mut kernel: Vec<f32> = (-support..=support)
        .map(|k| (-(k as f32 * k as f32) / (2.0 * sigma * sigma)).exp())
        .collect();
    let total: f32 = kernel.iter().sum();
    for w in &mut kernel {
        *w /= total;
    }
    let mut scratch = vec![0f32; pixels.len()];
    // Horizontal pass.
    for y in 0..height {
        for x in 0..width {
            for c in 0..4 {
                let mut sum = 0.0f32;
                for (i, k) in (-support..=support).enumerate() {
                    let sx = (x as i32 + k).clamp(0, width as i32 - 1) as usize;
                    sum += pixels[(y * width + sx) * 4 + c] as f32 * kernel[i];
                }
                scratch[(y * width + x) * 4 + c] = sum;
            }
        }
    }
    // Vertical pass, writing back to bytes.
    for y in 0..height {
        for x in 0..width {
            for c in 0..4 {
                let mut sum = 0.0f32;
                for (i, k) in (-support..=support).enumerate() {
                    let sy = (y as i32 + k).clamp(0, height as i32 - 1) as usize;
                    sum += scratch[(sy * width + x) * 4 + c] * kernel[i];
                }
                pixels[(y * width + x) * 4 + c] = sum.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

/// Source-over blend of `src` onto `dst`, both RGBA bytes.
fn blend(dst: [u8; 4], src: [u8; 4]) -> [u8; 4] {
    let sa = src[3] as f32 / 255.0;
    if sa >= 1.0 {
        return src;
    }
    if sa <= 0.0 {
        return dst;
    }
    let da = dst[3] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    let mut out = [0u8; 4];
    for i in 0..3 {
        let v = (src[i] as f32 * sa + dst[i] as f32 * da * (1.0 - sa)) / out_a.max(1e-6);
        out[i] = v.clamp(0.0, 255.0).round() as u8;
    }
    out[3] = (out_a * 255.0).clamp(0.0, 255.0).round() as u8;
    out
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathOp {
    MoveTo(CGPoint),
    LineTo(CGPoint),
    Close,
}

/// One saved graphics state: everything `save_state` /
/// `restore_state` preserves.
#[derive(Debug, Clone)]
struct GraphicsState {
    fill_color: CGColor,
    stroke_color: CGColor,
    line_width: f32,
    blend_mode: CGBlendMode,
    ctm: CGAffineTransform,
    clip: Option<CGRect>,
    clip_rounded: Option<(CGRect, f32, u32)>,
}

/// A drawing context: an in-memory RGBA buffer plus the current
/// fill color, stroke color, line width, and path.
#[derive(Debug, Clone)]
pub struct CGContext {
    pub width: usize,
    pub height: usize,
    pixels: Vec<u8>,
    fill_color: CGColor,
    stroke_color: CGColor,
    line_width: f32,
    blend_mode: CGBlendMode,
    path: Vec<PathOp>,
    ctm: CGAffineTransform,
    clip: Option<CGRect>,
    /// Rounded-rect clip in device space: rect, corner
    /// radius, and a corner mask (bit 0 minX/minY, 1
    /// maxX/minY, 2 minX/maxY, 3 maxX/maxY; 0xF rounds all).
    clip_rounded: Option<(CGRect, f32, u32)>,
    state_stack: Vec<GraphicsState>,
}

impl CGContext {
    pub fn new(width: usize, height: usize) -> Result<Self, CGError> {
        if width == 0 || height == 0 || width > 8192 || height > 8192 {
            return Err(CGError::InvalidSize { width, height });
        }
        Ok(Self {
            width,
            height,
            pixels: vec![0; width * height * 4],
            fill_color: CGColor::black(),
            stroke_color: CGColor::black(),
            line_width: 1.0,
            blend_mode: CGBlendMode::Normal,
            path: Vec::new(),
            ctm: CGAffineTransform::identity(),
            clip: None,
            clip_rounded: None,
            state_stack: Vec::new(),
        })
    }

    // ------------------------------------------------------------
    // Graphics state: save / restore, clip, transform.
    // ------------------------------------------------------------

    /// Push the current graphics state (colors, line width,
    /// blend mode, transform, clip) onto the stack.
    pub fn save_state(&mut self) {
        self.state_stack.push(GraphicsState {
            fill_color: self.fill_color,
            stroke_color: self.stroke_color,
            line_width: self.line_width,
            blend_mode: self.blend_mode,
            ctm: self.ctm,
            clip: self.clip,
            clip_rounded: self.clip_rounded,
        });
    }

    /// Pop the last saved state. Restoring an empty stack is a
    /// no-op.
    pub fn restore_state(&mut self) {
        if let Some(state) = self.state_stack.pop() {
            self.fill_color = state.fill_color;
            self.stroke_color = state.stroke_color;
            self.line_width = state.line_width;
            self.blend_mode = state.blend_mode;
            self.ctm = state.ctm;
            self.clip = state.clip;
            self.clip_rounded = state.clip_rounded;
        }
    }

    /// How many states are saved on the stack.
    pub fn saved_state_count(&self) -> usize {
        self.state_stack.len()
    }

    /// The current transform matrix.
    pub fn ctm(&self) -> CGAffineTransform {
        self.ctm
    }

    /// Replace the current transform matrix.
    pub fn set_ctm(&mut self, ctm: CGAffineTransform) {
        self.ctm = ctm;
    }

    /// Concatenate `t` onto the current transform: `t` applies
    /// first, then the previous matrix.
    pub fn concat_ctm(&mut self, t: CGAffineTransform) {
        self.ctm = self.ctm.concat(&t);
    }

    /// Translate the current transform by (`tx`, `ty`).
    pub fn translate_ctm(&mut self, tx: f32, ty: f32) {
        self.concat_ctm(CGAffineTransform::translation(tx, ty));
    }

    /// Scale the current transform by (`sx`, `sy`).
    pub fn scale_ctm(&mut self, sx: f32, sy: f32) {
        self.concat_ctm(CGAffineTransform::scale(sx, sy));
    }

    /// Rotate the current transform by `angle` radians.
    pub fn rotate_ctm(&mut self, angle: f32) {
        self.concat_ctm(CGAffineTransform::rotation(angle));
    }

    /// Intersect the current clip with `rect`. A first clip
    /// replaces the (absent) clip.
    pub fn clip_to_rect(&mut self, rect: CGRect) {
        self.clip = Some(match self.clip {
            None => rect,
            Some(current) => {
                let x = current.x().max(rect.x());
                let y = current.y().max(rect.y());
                let max_x = current.max_x().min(rect.max_x());
                let max_y = current.max_y().min(rect.max_y());
                CGRect::new(x, y, (max_x - x).max(0.0), (max_y - y).max(0.0))
            }
        });
    }

    /// Intersect the current clip with `rect` given in user
    /// space (the rect is mapped through the current
    /// transform first).
    pub fn clip_to_user_rect(&mut self, rect: CGRect) {
        let device = self.transform_rect(rect);
        self.clip_to_rect(device);
    }

    /// Intersect the current clip with a rounded rect in
    /// device space. `corners` selects which corners round
    /// (bit 0 minX/minY, 1 maxX/minY, 2 minX/maxY, 3
    /// maxX/maxY). A second rounded clip keeps the tighter
    /// rect; when the rects differ the new radius wins,
    /// which matches nested same-rect layer clipping.
    pub fn clip_to_rounded_rect(&mut self, rect: CGRect, radius: f32, corners: u32) {
        self.clip_to_rect(rect);
        let radius = radius.max(0.0);
        self.clip_rounded = Some(match self.clip_rounded {
            None => (rect, radius, corners),
            Some((current, current_radius, current_corners)) => {
                let x = current.x().max(rect.x());
                let y = current.y().max(rect.y());
                let max_x = current.max_x().min(rect.max_x());
                let max_y = current.max_y().min(rect.max_y());
                let inter = CGRect::new(x, y, (max_x - x).max(0.0), (max_y - y).max(0.0));
                if (inter.x() - rect.x()).abs() < 0.01
                    && (inter.y() - rect.y()).abs() < 0.01
                    && (inter.width() - rect.width()).abs() < 0.01
                    && (inter.height() - rect.height()).abs() < 0.01
                {
                    (inter, radius, corners)
                } else if (inter.x() - current.x()).abs() < 0.01
                    && (inter.y() - current.y()).abs() < 0.01
                    && (inter.width() - current.width()).abs() < 0.01
                    && (inter.height() - current.height()).abs() < 0.01
                {
                    (inter, current_radius, current_corners)
                } else {
                    (inter, radius, corners)
                }
            }
        });
    }

    /// Rounded-rect clip from user space: the rect maps
    /// through the current transform and the radius scales
    /// by the transform's x scale.
    pub fn clip_to_user_rounded_rect(&mut self, rect: CGRect, radius: f32, corners: u32) {
        let device = self.transform_rect(rect);
        let scale = (self.ctm.a * self.ctm.a + self.ctm.b * self.ctm.b).sqrt();
        let scale = if scale > 0.0 && scale.is_finite() { scale } else { 1.0 };
        self.clip_to_rounded_rect(device, radius * scale, corners);
    }

    /// The current clip rect, if one is set.
    pub fn clip_rect(&self) -> Option<CGRect> {
        self.clip
    }

    /// Clear the clip, so drawing covers the whole context again.
    pub fn reset_clip(&mut self) {
        self.clip = None;
        self.clip_rounded = None;
    }

    /// The axis-aligned bounding box of `rect` under the current
    /// transform. Exact for translation and scale; a rotated
    /// rect paints its bounding box.
    fn transform_rect(&self, rect: CGRect) -> CGRect {
        let corners = [
            self.ctm.apply(rect.origin),
            self.ctm.apply(CGPoint::new(rect.max_x(), rect.y())),
            self.ctm.apply(CGPoint::new(rect.x(), rect.max_y())),
            self.ctm.apply(CGPoint::new(rect.max_x(), rect.max_y())),
        ];
        let min_x = corners.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
        let max_x = corners.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
        let min_y = corners.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
        let max_y = corners.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
        CGRect::new(min_x, min_y, max_x - min_x, max_y - min_y)
    }

    /// Map a device-space point back into user space through the
    /// inverse transform. Falls back to the point itself when the
    /// transform is singular.
    fn inverse_point(&self, p: CGPoint) -> CGPoint {
        self.ctm.inverted().map(|inv| inv.apply(p)).unwrap_or(p)
    }

    pub fn set_fill_color(&mut self, color: CGColor) {
        self.fill_color = color;
    }

    pub fn set_stroke_color(&mut self, color: CGColor) {
        self.stroke_color = color;
    }

    pub fn set_line_width(&mut self, width: f32) {
        self.line_width = width.max(1.0);
    }

    pub fn set_blend_mode(&mut self, mode: CGBlendMode) {
        self.blend_mode = mode;
    }

    pub fn blend_mode(&self) -> CGBlendMode {
        self.blend_mode
    }

    pub fn fill_color(&self) -> CGColor {
        self.fill_color
    }

    pub fn stroke_color(&self) -> CGColor {
        self.stroke_color
    }

    pub fn pixel(&self, x: usize, y: usize) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let off = (y * self.width + x) * 4;
        Some([
            self.pixels[off],
            self.pixels[off + 1],
            self.pixels[off + 2],
            self.pixels[off + 3],
        ])
    }

    /// True when the clip (rect or rounded) rejects the
    /// pixel at `(x, y)`. Every paint path must honor it,
    /// including shadow compositing: a clipped ancestor
    /// cuts a descendant's shadow at its bounds.
    fn pixel_clipped(&self, x: usize, y: usize) -> bool {
        if let Some(clip) = self.clip {
            if !clip.contains(CGPoint::new(x as f32 + 0.5, y as f32 + 0.5)) {
                return true;
            }
        }
        if let Some((rect, radius, corners)) = self.clip_rounded {
            if !Self::in_rounded_rect_corners(
                rect,
                radius,
                corners,
                x as f32 + 0.5,
                y as f32 + 0.5,
            ) {
                return true;
            }
        }
        false
    }

    pub fn set_pixel(&mut self, x: usize, y: usize, color: CGColor) {
        if x >= self.width || y >= self.height {
            return;
        }
        if self.pixel_clipped(x, y) {
            return;
        }
        let off = (y * self.width + x) * 4;
        let dst = [
            self.pixels[off],
            self.pixels[off + 1],
            self.pixels[off + 2],
            self.pixels[off + 3],
        ];
        let out = blend_with_mode(dst, color.to_rgba_u8(), self.blend_mode);
        self.pixels[off..off + 4].copy_from_slice(&out);
    }

    /// Fill `rect` with a radial gradient: the color at a pixel is
    /// the gradient at `(distance - start_radius) /
    /// (end_radius - start_radius)`, clamped to 0..=1.
    pub fn fill_radial_gradient(
        &mut self,
        rect: CGRect,
        gradient: &CGGradient,
        center: CGPoint,
        start_radius: f32,
        end_radius: f32,
    ) {
        let rect = self.transform_rect(rect);
        let center = self.ctm.apply(center);
        let scale = (self.ctm.a * self.ctm.a + self.ctm.b * self.ctm.b).sqrt();
        let start_radius = start_radius * scale;
        let end_radius = end_radius * scale;
        let x0 = rect.x().floor().max(0.0) as usize;
        let y0 = rect.y().floor().max(0.0) as usize;
        let x1 = (rect.max_x().ceil() as usize).min(self.width);
        let y1 = (rect.max_y().ceil() as usize).min(self.height);
        let span = (end_radius - start_radius).max(f32::EPSILON);
        for y in y0..y1 {
            for x in x0..x1 {
                let dx = x as f32 + 0.5 - center.x;
                let dy = y as f32 + 0.5 - center.y;
                let dist = (dx * dx + dy * dy).sqrt();
                let t = ((dist - start_radius) / span).clamp(0.0, 1.0);
                self.set_pixel(x, y, gradient.color_at(t));
            }
        }
    }

    /// Fill `rect` with the fill color, casting a shadow: the
    /// shadow is `shadow_color` at `rect` shifted by `offset`,
    /// Gaussian-blurred with sigma `blur_radius` (0 means no blur), composited
    /// under the rect.
    pub fn fill_rect_with_shadow(
        &mut self,
        rect: CGRect,
        offset: (f32, f32),
        blur_radius: f32,
        shadow_color: CGColor,
    ) {
        // Render the shadow into a scratch buffer so the blur never
        // touches pixels outside the shadow.
        let mut scratch = vec![0u8; self.width * self.height * 4];
        let shadow = CGRect::new(
            rect.x() + offset.0,
            rect.y() + offset.1,
            rect.width(),
            rect.height(),
        );
        let rgba = shadow_color.to_rgba_u8();
        let x0 = shadow.x().floor().max(0.0) as usize;
        let y0 = shadow.y().floor().max(0.0) as usize;
        let x1 = (shadow.max_x().ceil() as usize).min(self.width);
        let y1 = (shadow.max_y().ceil() as usize).min(self.height);
        for y in y0..y1 {
            for x in x0..x1 {
                let off = (y * self.width + x) * 4;
                scratch[off..off + 4].copy_from_slice(&rgba);
            }
        }
        // Shadow blur is a Gaussian with sigma equal to the
        // blur radius and kernel support out to 3 sigma, so
        // the halo fades over roughly three radii and pixels
        // beyond that stay untouched (neighbors show through).
        if blur_radius > 0.0 {
            gaussian_blur(&mut scratch, self.width, self.height, blur_radius);
        }
        for y in 0..self.height {
            for x in 0..self.width {
                let off = (y * self.width + x) * 4;
                let s = [
                    scratch[off],
                    scratch[off + 1],
                    scratch[off + 2],
                    scratch[off + 3],
                ];
                if s[3] == 0 || self.pixel_clipped(x, y) {
                    continue;
                }
                let dst = [
                    self.pixels[off],
                    self.pixels[off + 1],
                    self.pixels[off + 2],
                    self.pixels[off + 3],
                ];
                let out = blend(dst, s);
                self.pixels[off..off + 4].copy_from_slice(&out);
            }
        }
        self.fill_rect(rect);
    }

    pub fn clear(&mut self, color: CGColor) {
        let rgba = color.to_rgba_u8();
        for chunk in self.pixels.chunks_exact_mut(4) {
            chunk.copy_from_slice(&rgba);
        }
    }

    pub fn fill_rect(&mut self, rect: CGRect) {
        let color = self.fill_color;
        let rect = self.transform_rect(rect);
        let x0 = rect.x().floor().max(0.0) as usize;
        let y0 = rect.y().floor().max(0.0) as usize;
        let x1 = (rect.max_x().ceil() as usize).min(self.width);
        let y1 = (rect.max_y().ceil() as usize).min(self.height);
        for y in y0..y1 {
            for x in x0..x1 {
                self.set_pixel(x, y, color);
            }
        }
    }

    pub fn stroke_rect(&mut self, rect: CGRect) {
        // stroke_line applies the transform to its endpoints.
        let p0 = CGPoint::new(rect.x(), rect.y());
        let p1 = CGPoint::new(rect.max_x(), rect.y());
        let p2 = CGPoint::new(rect.max_x(), rect.max_y());
        let p3 = CGPoint::new(rect.x(), rect.max_y());
        self.stroke_line(p0, p1);
        self.stroke_line(p1, p2);
        self.stroke_line(p2, p3);
        self.stroke_line(p3, p0);
    }

    pub fn stroke_line(&mut self, from: CGPoint, to: CGPoint) {
        let from = self.ctm.apply(from);
        let to = self.ctm.apply(to);
        if !from.x.is_finite() || !from.y.is_finite() || !to.x.is_finite() || !to.y.is_finite() {
            return;
        }
        let color = self.stroke_color;
        let radius = (self.line_width / 2.0).ceil() as i32;
        // DDA over device pixels: Bresenham's integer error
        // terms break when a delta is below one pixel (the
        // minor axis never steps and the loop runs away).
        let dx = to.x - from.x;
        let dy = to.y - from.y;
        let steps = dx.abs().max(dy.abs()).ceil() as i32;
        let steps = steps.max(1);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let x = (from.x + dx * t).round() as i32;
            let y = (from.y + dy * t).round() as i32;
            for oy in -radius..=radius {
                for ox in -radius..=radius {
                    let px = x + ox;
                    let py = y + oy;
                    if px >= 0 && py >= 0 {
                        self.set_pixel(px as usize, py as usize, color);
                    }
                }
            }
        }
    }

    pub fn fill_ellipse(&mut self, rect: CGRect) {
        let color = self.fill_color;
        let rect = self.transform_rect(rect);
        let cx = rect.center().x;
        let cy = rect.center().y;
        let rx = rect.width() / 2.0;
        let ry = rect.height() / 2.0;
        if rx <= 0.0 || ry <= 0.0 {
            return;
        }
        let x0 = rect.x().floor().max(0.0) as usize;
        let y0 = rect.y().floor().max(0.0) as usize;
        let x1 = (rect.max_x().ceil() as usize).min(self.width);
        let y1 = (rect.max_y().ceil() as usize).min(self.height);
        for y in y0..y1 {
            for x in x0..x1 {
                let nx = (x as f32 + 0.5 - cx) / rx;
                let ny = (y as f32 + 0.5 - cy) / ry;
                if nx * nx + ny * ny <= 1.0 {
                    self.set_pixel(x, y, color);
                }
            }
        }
    }

    pub fn move_to(&mut self, p: CGPoint) {
        self.path.push(PathOp::MoveTo(p));
    }

    pub fn line_to(&mut self, p: CGPoint) {
        self.path.push(PathOp::LineTo(p));
    }

    pub fn close_path(&mut self) {
        self.path.push(PathOp::Close);
    }

    pub fn begin_path(&mut self) {
        self.path.clear();
    }

    /// Fill the current path with the even-odd rule, then clear it.
    pub fn fill_path(&mut self) {
        let mut points: Vec<CGPoint> = Vec::new();
        let mut start: Option<CGPoint> = None;
        for op in self.path.clone() {
            match op {
                PathOp::MoveTo(p) => {
                    if !points.is_empty() {
                        self.fill_polygon(&points);
                        points.clear();
                    }
                    start = Some(p);
                    points.push(p);
                }
                PathOp::LineTo(p) => points.push(p),
                PathOp::Close => {
                    if let Some(s) = start {
                        points.push(s);
                    }
                }
            }
        }
        if !points.is_empty() {
            self.fill_polygon(&points);
        }
        self.path.clear();
    }

    fn fill_polygon(&mut self, points: &[CGPoint]) {
        if points.len() < 3 {
            return;
        }
        let points: Vec<CGPoint> = points.iter().map(|p| self.ctm.apply(*p)).collect();
        let points = points.as_slice();
        let color = self.fill_color;
        let min_y = points.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
        let max_y = points.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
        let y0 = (min_y.floor().max(0.0) as usize).min(self.height);
        let y1 = (max_y.ceil() as usize).min(self.height);
        for y in y0..y1 {
            let scan = y as f32 + 0.5;
            let mut xs: Vec<f32> = Vec::new();
            for i in 0..points.len() {
                let a = points[i];
                let b = points[(i + 1) % points.len()];
                if (a.y <= scan && b.y > scan) || (b.y <= scan && a.y > scan) {
                    let t = (scan - a.y) / (b.y - a.y);
                    xs.push(a.x + t * (b.x - a.x));
                }
            }
            xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            for pair in xs.chunks_exact(2) {
                let x0 = (pair[0].floor().max(0.0) as usize).min(self.width);
                let x1 = (pair[1].ceil() as usize).min(self.width);
                for x in x0..x1 {
                    self.set_pixel(x, y, color);
                }
            }
        }
    }

    /// Stroke the current path with the stroke color, then clear it.
    pub fn stroke_path(&mut self) {
        let mut current: Option<CGPoint> = None;
        let mut start: Option<CGPoint> = None;
        for op in self.path.clone() {
            match op {
                PathOp::MoveTo(p) => {
                    current = Some(p);
                    start = Some(p);
                }
                PathOp::LineTo(p) => {
                    if let Some(c) = current {
                        self.stroke_line(c, p);
                    }
                    current = Some(p);
                }
                PathOp::Close => {
                    if let (Some(c), Some(s)) = (current, start) {
                        self.stroke_line(c, s);
                    }
                }
            }
        }
        self.path.clear();
    }

    /// Raw RGBA bytes, row-major, top to bottom.
    pub fn rgba_pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Draw text with the test font. Each non-space glyph is a
    /// filled block: width 70% of the advance, height the cap
    /// height, sitting on the baseline. `origin` is the top-left
    /// of the line box. Deterministic, so tests can assert pixels.
    /// Draw text with real glyph shapes from the embedded font.
    /// `origin` is the top-left of the text line in user space;
    /// the baseline sits one ascent below it. Glyphs rasterize
    /// at the size the current transform implies, so scaled
    /// contexts get sharp text, and coverage blends over the
    /// existing pixels.
    pub fn draw_text(&mut self, text: &str, origin: CGPoint, font: &CGFont, color: CGColor) {
        let baseline = origin.y + font.ascent();
        let sx = (self.ctm.a * self.ctm.a + self.ctm.b * self.ctm.b).sqrt();
        let sy = (self.ctm.c * self.ctm.c + self.ctm.d * self.ctm.d).sqrt();
        let sx = if sx > 0.0 && sx.is_finite() { sx } else { 1.0 };
        let sy = if sy > 0.0 && sy.is_finite() { sy } else { 1.0 };
        let px = font.size * sx;
        if !px.is_finite() || px <= 0.0 {
            return;
        }
        let px = px.min(2048.0);
        let mut pen_x = origin.x;
        for ch in text.chars() {
            let (metrics, coverage) = font.rasterize(ch, px);
            if metrics.width > 0 && metrics.height > 0 {
                // Glyph top-left in user space, then through the
                // transform into device pixels.
                let gx = pen_x + metrics.xmin as f32 / sx;
                let gy = baseline - (metrics.ymin + metrics.height as i32) as f32 / sy;
                let dev = self.ctm.apply(CGPoint::new(gx, gy));
                if !dev.x.is_finite() || !dev.y.is_finite() {
                    pen_x += metrics.advance_width / sx;
                    continue;
                }
                let x0 = dev.x.round().clamp(-100_000.0, 100_000.0) as i32;
                let y0 = dev.y.round().clamp(-100_000.0, 100_000.0) as i32;
                for row in 0..metrics.height {
                    for col in 0..metrics.width {
                        let cov = coverage[row * metrics.width + col];
                        if cov == 0 {
                            continue;
                        }
                        let dx = x0.saturating_add(col as i32);
                        let dy = y0.saturating_add(row as i32);
                        if dx < 0 || dy < 0 {
                            continue;
                        }
                        let alpha = color.a * (cov as f32 / 255.0);
                        self.set_pixel(dx as usize, dy as usize, color.with_alpha(alpha));
                    }
                }
            }
            pen_x += metrics.advance_width / sx;
        }
    }

    /// Point-in-rounded-rect test: inside the rect and within the
    /// corner radius of the nearest corner center.
    fn in_rounded_rect(rect: CGRect, radius: f32, x: f32, y: f32) -> bool {
        Self::in_rounded_rect_corners(rect, radius, 0xF, x, y)
    }

    /// Point-in-rounded-rect test with a corner mask: only
    /// masked corners round (bit 0 minX/minY, 1 maxX/minY,
    /// 2 minX/maxY, 3 maxX/maxY); unmasked corners stay
    /// square.
    fn in_rounded_rect_corners(rect: CGRect, radius: f32, corners: u32, x: f32, y: f32) -> bool {
        if x < rect.x() || x >= rect.max_x() || y < rect.y() || y >= rect.max_y() {
            return false;
        }
        let r = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
        if r <= 0.0 {
            return true;
        }
        let left = x < rect.x() + r;
        let right = x >= rect.max_x() - r;
        let top = y < rect.y() + r;
        let bottom = y >= rect.max_y() - r;
        let (cx, cy, rounded) = if left && top {
            (rect.x() + r, rect.y() + r, corners & 1 != 0)
        } else if right && top {
            (rect.max_x() - r, rect.y() + r, corners & 2 != 0)
        } else if left && bottom {
            (rect.x() + r, rect.max_y() - r, corners & 4 != 0)
        } else if right && bottom {
            (rect.max_x() - r, rect.max_y() - r, corners & 8 != 0)
        } else {
            return true;
        };
        if !rounded {
            return true;
        }
        let dx = x - cx;
        let dy = y - cy;
        dx * dx + dy * dy <= r * r
    }

    pub fn fill_rounded_rect(&mut self, rect: CGRect, radius: f32) {
        self.fill_rounded_rect_corners(rect, radius, 0xF);
    }

    /// Fill a rounded rect rounding only the masked corners.
    pub fn fill_rounded_rect_corners(&mut self, rect: CGRect, radius: f32, corners: u32) {
        let color = self.fill_color;
        let rect = self.transform_rect(rect);
        let scale = (self.ctm.a * self.ctm.a + self.ctm.b * self.ctm.b).sqrt();
        let scale = if scale > 0.0 && scale.is_finite() { scale } else { 1.0 };
        let radius = radius * scale;
        let x0 = rect.x().floor().max(0.0) as usize;
        let y0 = rect.y().floor().max(0.0) as usize;
        let x1 = (rect.max_x().ceil() as usize).min(self.width);
        let y1 = (rect.max_y().ceil() as usize).min(self.height);
        for y in y0..y1 {
            for x in x0..x1 {
                if Self::in_rounded_rect_corners(rect, radius, corners, x as f32 + 0.5, y as f32 + 0.5) {
                    self.set_pixel(x, y, color);
                }
            }
        }
    }

    /// Stroke a rounded rect with the stroke color and line width.
    pub fn stroke_rounded_rect(&mut self, rect: CGRect, radius: f32) {
        self.stroke_rounded_rect_corners(rect, radius, 0xF);
    }

    /// Stroke a rounded rect rounding only the masked corners.
    pub fn stroke_rounded_rect_corners(&mut self, rect: CGRect, radius: f32, corners: u32) {
        let color = self.stroke_color;
        let rect = self.transform_rect(rect);
        let scale = (self.ctm.a * self.ctm.a + self.ctm.b * self.ctm.b).sqrt();
        let scale = if scale > 0.0 && scale.is_finite() { scale } else { 1.0 };
        let radius = radius * scale;
        let lw = self.line_width * scale;
        let inner = CGRect::new(
            rect.x() + lw,
            rect.y() + lw,
            (rect.width() - 2.0 * lw).max(0.0),
            (rect.height() - 2.0 * lw).max(0.0),
        );
        let x0 = rect.x().floor().max(0.0) as usize;
        let y0 = rect.y().floor().max(0.0) as usize;
        let x1 = (rect.max_x().ceil() as usize).min(self.width);
        let y1 = (rect.max_y().ceil() as usize).min(self.height);
        for y in y0..y1 {
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                if Self::in_rounded_rect_corners(rect, radius, corners, px, py)
                    && !Self::in_rounded_rect_corners(inner, (radius - lw).max(0.0), corners, px, py)
                {
                    self.set_pixel(x, y, color);
                }
            }
        }
    }

    /// Draw an image into `rect`, nearest-neighbor scaled.
    pub fn draw_image(&mut self, image: &CGImage, rect: CGRect) {
        if image.width == 0 || image.height == 0 {
            return;
        }
        let rect = self.transform_rect(rect);
        let x0 = rect.x().floor().max(0.0) as usize;
        let y0 = rect.y().floor().max(0.0) as usize;
        let x1 = (rect.max_x().ceil() as usize).min(self.width);
        let y1 = (rect.max_y().ceil() as usize).min(self.height);
        for y in y0..y1 {
            for x in x0..x1 {
                let sx = ((x as f32 - rect.x()) / rect.width() * image.width as f32) as usize;
                let sy = ((y as f32 - rect.y()) / rect.height() * image.height as f32) as usize;
                if let Some(px) = image.pixel(sx.min(image.width - 1), sy.min(image.height - 1))
                {
                    self.set_pixel(x, y, CGColor::from_rgba_u8(px[0], px[1], px[2], px[3]));
                }
            }
        }
    }

    /// Encode the buffer as PNG bytes.
    pub fn to_png_bytes(&self) -> Vec<u8> {
        let img = image::RgbaImage::from_raw(self.width as u32, self.height as u32, self.pixels.clone())
            .expect("context pixels are a valid RGBA image");
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(
                &mut std::io::Cursor::new(&mut out),
                image::ImageFormat::Png,
            )
            .expect("PNG encode cannot fail on an in-memory buffer");
        out
    }

    /// Fill `rect` with a linear gradient. `horizontal` picks the axis.
    pub fn fill_linear_gradient(&mut self, rect: CGRect, gradient: &CGGradient, horizontal: bool) {
        // The gradient is sampled in user space, so a translated
        // or scaled context keeps the gradient attached to the rect.
        let device_rect = self.transform_rect(rect);
        let x0 = device_rect.x().floor().max(0.0) as usize;
        let y0 = device_rect.y().floor().max(0.0) as usize;
        let x1 = (device_rect.max_x().ceil() as usize).min(self.width);
        let y1 = (device_rect.max_y().ceil() as usize).min(self.height);
        for y in y0..y1 {
            for x in x0..x1 {
                // Sample at the pixel's top-left corner, matching
                // the pre-transform behavior under identity.
                let p = self.inverse_point(CGPoint::new(x as f32, y as f32));
                let t = if horizontal {
                    if rect.width() <= 0.0 {
                        0.0
                    } else {
                        (p.x - rect.x()) / rect.width()
                    }
                } else if rect.height() <= 0.0 {
                    0.0
                } else {
                    (p.y - rect.y()) / rect.height()
                };
                self.set_pixel(x, y, gradient.color_at(t));
            }
        }
    }

    /// Fill `rect` with a linear gradient running from
    /// `start` to `end` in unit coordinates of the rect
    /// (the CAGradientLayer axial model). Pixels project
    /// onto the start-to-end axis; t clamps to 0..=1.
    pub fn fill_linear_gradient_points(
        &mut self,
        rect: CGRect,
        gradient: &CGGradient,
        start: CGPoint,
        end: CGPoint,
    ) {
        let device_rect = self.transform_rect(rect);
        let x0 = device_rect.x().floor().max(0.0) as usize;
        let y0 = device_rect.y().floor().max(0.0) as usize;
        let x1 = (device_rect.max_x().ceil() as usize).min(self.width);
        let y1 = (device_rect.max_y().ceil() as usize).min(self.height);
        let ax = rect.x() + start.x * rect.width();
        let ay = rect.y() + start.y * rect.height();
        let bx = rect.x() + end.x * rect.width();
        let by = rect.y() + end.y * rect.height();
        let dx = bx - ax;
        let dy = by - ay;
        let len2 = dx * dx + dy * dy;
        for y in y0..y1 {
            for x in x0..x1 {
                let p = self.inverse_point(CGPoint::new(x as f32 + 0.5, y as f32 + 0.5));
                let t = if len2 <= f32::EPSILON {
                    0.0
                } else {
                    ((p.x - ax) * dx + (p.y - ay) * dy) / len2
                };
                self.set_pixel(x, y, gradient.color_at(t));
            }
        }
    }
}

/// An in-memory RGBA image.
#[derive(Debug, Clone, PartialEq)]
pub struct CGImage {
    pub width: usize,
    pub height: usize,
    pixels: Vec<u8>,
}

impl CGImage {
    pub fn new(width: usize, height: usize, pixels: Vec<u8>) -> Result<Self, CGError> {
        let expected = width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(4))
            .ok_or(CGError::InvalidImageData {
                expected: 0,
                got: pixels.len(),
            })?;
        if pixels.len() != expected {
            return Err(CGError::InvalidImageData {
                expected,
                got: pixels.len(),
            });
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    pub fn from_context(ctx: &CGContext) -> Self {
        let mut pixels = Vec::with_capacity(ctx.width * ctx.height * 4);
        for y in 0..ctx.height {
            for x in 0..ctx.width {
                pixels.extend_from_slice(&ctx.pixel(x, y).unwrap_or([0, 0, 0, 0]));
            }
        }
        Self {
            width: ctx.width,
            height: ctx.height,
            pixels,
        }
    }

    /// The sub-image inside a unit-coordinate rect (the
    /// CALayer contentsRect model). The rect clamps to the
    /// image; an empty intersection returns a clone.
    pub fn cropped_unit(&self, rect: CGRect) -> CGImage {
        if self.width == 0 || self.height == 0 {
            return self.clone();
        }
        let x0 = (rect.x() * self.width as f32).floor().max(0.0) as usize;
        let y0 = (rect.y() * self.height as f32).floor().max(0.0) as usize;
        let x1 = ((rect.x() + rect.width()) * self.width as f32)
            .ceil()
            .max(0.0) as usize;
        let y1 = ((rect.y() + rect.height()) * self.height as f32)
            .ceil()
            .max(0.0) as usize;
        let x1 = x1.min(self.width);
        let y1 = y1.min(self.height);
        if x1 <= x0 || y1 <= y0 {
            return self.clone();
        }
        let mut pixels = Vec::with_capacity((x1 - x0) * (y1 - y0) * 4);
        for y in y0..y1 {
            for x in x0..x1 {
                pixels.extend_from_slice(&self.pixel(x, y).unwrap_or([0, 0, 0, 0]));
            }
        }
        CGImage {
            width: x1 - x0,
            height: y1 - y0,
            pixels,
        }
    }

    pub fn pixel(&self, x: usize, y: usize) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let off = (y * self.width + x) * 4;
        Some([
            self.pixels[off],
            self.pixels[off + 1],
            self.pixels[off + 2],
            self.pixels[off + 3],
        ])
    }

    /// The raw RGBA pixels, row-major, top to bottom.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Decode PNG, JPEG, or GIF bytes (first frame) into an
    /// image. The format is sniffed from the bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, CGError> {
        let decoded = image::load_from_memory(bytes).map_err(|_| CGError::InvalidImageData {
            expected: 0,
            got: bytes.len(),
        })?;
        let rgba = decoded.to_rgba8();
        let (width, height) = (rgba.width() as usize, rgba.height() as usize);
        Self::new(width, height, rgba.into_raw())
    }

    /// Encode the image as JPEG bytes at `quality` (0.0..=1.0).
    /// JPEG has no alpha channel: pixels composite over white.
    pub fn to_jpeg_bytes(&self, quality: f32) -> Vec<u8> {
        let quality = (quality.clamp(0.0, 1.0) * 100.0).round() as u8;
        let mut rgb = Vec::with_capacity(self.width * self.height * 3);
        for px in self.pixels.chunks_exact(4) {
            let a = px[3] as f32 / 255.0;
            for channel in &px[0..3] {
                rgb.push((*channel as f32 * a + 255.0 * (1.0 - a)).round() as u8);
            }
        }
        let mut out = Vec::new();
        let mut encoder =
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.max(1));
        let _ = encoder.encode(
            &rgb,
            self.width as u32,
            self.height as u32,
            image::ExtendedColorType::Rgb8,
        );
        out
    }

    /// Encode the image as PNG bytes.
    pub fn to_png_bytes(&self) -> Vec<u8> {
        let img = image::RgbaImage::from_raw(self.width as u32, self.height as u32, self.pixels.clone())
            .expect("image pixels are a valid RGBA image");
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(
                &mut std::io::Cursor::new(&mut out),
                image::ImageFormat::Png,
            )
            .expect("PNG encode cannot fail on an in-memory buffer");
        out
    }
}

/// A color gradient: sorted stops of (position 0..=1, color).
#[derive(Debug, Clone)]
pub struct CGGradient {
    stops: Vec<(f32, CGColor)>,
}

impl CGGradient {
    pub fn new(mut stops: Vec<(f32, CGColor)>) -> Result<Self, CGError> {
        if stops.is_empty() {
            return Err(CGError::InvalidSize {
                width: 0,
                height: 0,
            });
        }
        stops.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        Ok(Self { stops })
    }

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
                return c0.lerp(&c1, (t - p0) / (p1 - p0));
            }
        }
        self.stops[self.stops.len() - 1].1
    }
}

/// The embedded font every CGFont rasterizes with: DejaVu Sans,
/// parsed once. Glyph shapes and advances are the real font's;
/// the CGFont name is recorded only. `from_bytes` still parses
/// the mock `TFNT` header (magic, big-endian u16 units-per-em,
/// big-endian u16 glyph count) for the mock-font API surface.
const DEJAVU_SANS: &[u8] = include_bytes!("../fonts/DejaVuSans.ttf");

fn embedded_font() -> &'static fontdue::Font {
    static FONT: std::sync::OnceLock<fontdue::Font> = std::sync::OnceLock::new();
    FONT.get_or_init(|| {
        fontdue::Font::from_bytes(DEJAVU_SANS, fontdue::FontSettings::default())
            .expect("embedded DejaVu Sans parses")
    })
}

/// Grow a coverage bitmap by `radius` pixels on every side:
/// each output pixel takes the max of its neighborhood. Used
/// to synthesize bold weights.
fn dilate_coverage(coverage: &[u8], width: usize, height: usize, radius: usize) -> Vec<u8> {
    let (nw, nh) = (width + radius * 2, height + radius * 2);
    let mut out = vec![0u8; nw * nh];
    for y in 0..nh {
        for x in 0..nw {
            let mut best = 0u8;
            for dy in 0..=(radius * 2) {
                for dx in 0..=(radius * 2) {
                    let sx = x as i32 + dx as i32 - radius as i32 - radius as i32;
                    let sy = y as i32 + dy as i32 - radius as i32 - radius as i32;
                    if sx >= 0 && sy >= 0 && (sx as usize) < width && (sy as usize) < height {
                        best = best.max(coverage[sy as usize * width + sx as usize]);
                    }
                }
            }
            out[y * nw + x] = best;
        }
    }
    out
}

/// Shrink a coverage bitmap in place: each pixel takes the
/// min of its neighborhood. Used to synthesize light weights.
fn erode_coverage(coverage: &[u8], width: usize, height: usize, radius: usize) -> Vec<u8> {
    let r = radius as i32;
    let mut out = vec![0u8; width * height];
    for y in 0..height as i32 {
        for x in 0..width as i32 {
            let mut best = 255u8;
            for dy in -r..=r {
                for dx in -r..=r {
                    let (sx, sy) = (x + dx, y + dy);
                    let value = if sx >= 0 && sy >= 0 && (sx as usize) < width && (sy as usize) < height
                    {
                        coverage[sy as usize * width + sx as usize]
                    } else {
                        0
                    };
                    best = best.min(value);
                }
            }
            out[y as usize * width + x as usize] = best;
        }
    }
    out
}

/// Shear a coverage bitmap so the top leans right, like an
/// italic face. Returns the sheared bitmap and the extra
/// width it gained.
fn shear_coverage(coverage: &[u8], width: usize, height: usize) -> (Vec<u8>, usize) {
    let max_shift = ((height.saturating_sub(1)) as f32 * 0.25).ceil() as usize;
    let nw = width + max_shift;
    let mut out = vec![0u8; nw * height];
    for y in 0..height {
        let shift = (((height - 1 - y) as f32) * 0.25).round() as usize;
        for x in 0..width {
            out[y * nw + x + shift] = coverage[y * width + x];
        }
    }
    (out, max_shift)
}

#[derive(Debug, Clone)]

pub struct CGFont {
    pub name: String,
    pub size: f32,
    pub units_per_em: u16,
    pub glyph_count: u16,
    /// Weight on the UIFontWeight scale: -0.8 ultra light,
    /// 0 regular, 0.4 bold, 0.62 black. Rasterization dilates
    /// or erodes glyph coverage to match; metrics stay the
    /// face's real metrics.
    pub weight: f32,
    /// Italic: rasterization shears glyph coverage.
    pub italic: bool,
    /// Monospaced: every glyph advances 0.6 em.
    pub mono: bool,
    /// Tabular digits: digit glyphs share the `0` advance.
    pub mono_digits: bool,
    /// A real face parsed from font bytes, when loaded. The
    /// embedded DejaVu Sans is the fallback face.
    pub face: Option<std::sync::Arc<fontdue::Font>>,
}

impl PartialEq for CGFont {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.size == other.size
            && self.weight == other.weight
            && self.italic == other.italic
            && self.mono == other.mono
            && self.mono_digits == other.mono_digits
    }
}



impl CGFont {
    pub fn new(name: &str, size: f32) -> Self {
        Self {
            name: name.to_string(),
            size: size.max(1.0),
            units_per_em: 1000,
            glyph_count: 256,
            weight: 0.0,
            italic: false,
            mono: false,
            mono_digits: false,
            face: None,
        }
    }

    /// A font with weight, italic, and mono traits.
    pub fn styled(name: &str, size: f32, weight: f32, italic: bool, mono: bool, mono_digits: bool) -> Self {
        let mut font = Self::new(name, size);
        font.weight = weight;
        font.italic = italic;
        font.mono = mono;
        font.mono_digits = mono_digits;
        font
    }

    pub fn test_font(size: f32) -> Self {
        Self::new("TestFont", size)
    }

    /// The same font at another size.
    pub fn with_size(&self, size: f32) -> Self {
        let mut font = self.clone();
        font.size = size.max(1.0);
        font
    }

    /// The same font with weight, italic, and mono traits set.
    pub fn with_traits(&self, weight: f32, italic: bool, mono: bool) -> Self {
        let mut font = self.clone();
        font.weight = weight;
        font.italic = italic;
        font.mono = mono;
        font
    }

    /// The face glyphs rasterize from.
    fn face(&self) -> &fontdue::Font {
        match &self.face {
            Some(face) => face,
            None => embedded_font(),
        }
    }

    /// Load a font from bytes: a real TrueType/OpenType face
    /// when the bytes parse as one, else the mock `TFNT`
    /// header (magic, u16 units-per-em, u16 glyph count, both
    /// big-endian).
    pub fn from_bytes(name: &str, size: f32, bytes: &[u8]) -> Result<Self, CGError> {
        if let Ok(face) = fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()) {
            let mut font = Self::new(name, size);
            font.face = Some(std::sync::Arc::new(face));
            return Ok(font);
        }
        if bytes.len() < 8 || &bytes[0..4] != b"TFNT" {
            return Err(CGError::InvalidFont {
                reason: "missing TFNT magic".to_string(),
            });
        }
        let units_per_em = u16::from_be_bytes([bytes[4], bytes[5]]);
        let glyph_count = u16::from_be_bytes([bytes[6], bytes[7]]);
        if units_per_em == 0 || glyph_count == 0 {
            return Err(CGError::InvalidFont {
                reason: "zero units-per-em or glyph count".to_string(),
            });
        }
        Ok(Self {
            name: name.to_string(),
            size: size.max(1.0),
            units_per_em,
            glyph_count,
            weight: 0.0,
            italic: false,
            mono: false,
            mono_digits: false,
            face: None,
        })
    }

    /// Advance of one glyph id at this size. Glyph 32 is the
    /// space; any other id in range advances 0.6 em. An id past
    /// the glyph count has no advance.
    pub fn glyph_advance(&self, glyph_id: u16) -> f32 {
        if glyph_id >= self.glyph_count {
            return 0.0;
        }
        if glyph_id == 32 {
            0.3 * self.size
        } else {
            0.6 * self.size
        }
    }

    pub fn ascent(&self) -> f32 {
        self.face()
            .horizontal_line_metrics(self.size)
            .map(|m| m.ascent)
            .unwrap_or(0.8 * self.size)
    }

    pub fn descent(&self) -> f32 {
        self.face()
            .horizontal_line_metrics(self.size)
            .map(|m| -m.descent)
            .unwrap_or(0.2 * self.size)
    }

    pub fn cap_height(&self) -> f32 {
        let height = self.face().metrics('H', self.size).height as f32;
        if height > 0.0 {
            height
        } else {
            0.7 * self.size
        }
    }

    pub fn x_height(&self) -> f32 {
        let height = self.face().metrics('x', self.size).height as f32;
        if height > 0.0 {
            height
        } else {
            0.5 * self.size
        }
    }

    pub fn line_height(&self) -> f32 {
        self.face()
            .horizontal_line_metrics(self.size)
            .map(|m| m.new_line_size)
            .unwrap_or(self.size)
    }

    pub fn advance(&self, ch: char) -> f32 {
        if self.mono {
            return 0.6 * self.size;
        }
        if self.mono_digits && ch.is_ascii_digit() {
            return self.face().metrics('0', self.size).advance_width;
        }
        self.face().metrics(ch, self.size).advance_width
    }

    pub fn measure_text(&self, text: &str) -> f32 {
        text.chars().map(|c| self.advance(c)).sum()
    }

    /// Rasterize one glyph at `px` pixels per em. Returns the
    /// glyph metrics and a coverage bitmap, row-major, top row
    /// first, one byte per pixel. Weight dilates or erodes
    /// the coverage, italic shears it, and mono centers the
    /// glyph in a 0.6 em advance.
    pub fn rasterize(&self, ch: char, px: f32) -> (fontdue::Metrics, Vec<u8>) {
        let px = px.max(1.0);
        let (mut metrics, mut coverage) = self.face().rasterize(ch, px);
        if metrics.width > 0 && metrics.height > 0 {
            if self.weight > 0.05 {
                let radius = ((px * self.weight * 0.06).round() as i32).clamp(1, 2) as usize;
                coverage = dilate_coverage(&coverage, metrics.width, metrics.height, radius);
                metrics.xmin -= radius as i32;
                metrics.ymin -= radius as i32;
                metrics.width += radius * 2;
                metrics.height += radius * 2;
            } else if self.weight < -0.05 {
                let radius = ((px * -self.weight * 0.04).round() as i32).clamp(1, 2) as usize;
                coverage = erode_coverage(&coverage, metrics.width, metrics.height, radius);
            }
            if self.italic {
                let (sheared, extra) =
                    shear_coverage(&coverage, metrics.width, metrics.height);
                coverage = sheared;
                metrics.width += extra;
            }
        }
        if self.mono {
            let target = 0.6 * px;
            let shift = ((target - metrics.advance_width) / 2.0).round() as i32;
            metrics.xmin += shift;
            metrics.advance_width = target;
        } else if self.mono_digits && ch.is_ascii_digit() {
            metrics.advance_width = self.face().metrics('0', px).advance_width;
        }
        (metrics, coverage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_fill_sets_exact_pixels() {
        let mut ctx = CGContext::new(10, 10).unwrap();
        ctx.clear(CGColor::white());
        ctx.set_fill_color(CGColor::red());
        ctx.fill_rect(CGRect::new(2.0, 2.0, 4.0, 4.0));
        assert_eq!(ctx.pixel(3, 3), Some([255, 0, 0, 255]));
        assert_eq!(ctx.pixel(0, 0), Some([255, 255, 255, 255]));
        assert_eq!(ctx.pixel(6, 6), Some([255, 255, 255, 255]));
    }

    #[test]
    fn rect_and_point_geometry() {
        let r = CGRect::new(10.0, 20.0, 30.0, 40.0);
        assert_eq!(r.center(), CGPoint::new(25.0, 40.0));
        assert!(r.contains(CGPoint::new(15.0, 25.0)));
        assert!(!r.contains(CGPoint::new(45.0, 25.0)));
        assert!(r.intersects(&CGRect::new(35.0, 55.0, 10.0, 10.0)));
        assert!(!r.intersects(&CGRect::new(50.0, 70.0, 10.0, 10.0)));
    }

    #[test]
    fn stroke_line_draws_endpoints() {
        let mut ctx = CGContext::new(10, 10).unwrap();
        ctx.clear(CGColor::white());
        ctx.set_stroke_color(CGColor::black());
        ctx.stroke_line(CGPoint::new(0.0, 0.0), CGPoint::new(9.0, 0.0));
        assert_eq!(ctx.pixel(0, 0), Some([0, 0, 0, 255]));
        assert_eq!(ctx.pixel(9, 0), Some([0, 0, 0, 255]));
        assert_eq!(ctx.pixel(5, 5), Some([255, 255, 255, 255]));
    }

    #[test]
    fn ellipse_fills_center_not_corner() {
        let mut ctx = CGContext::new(10, 10).unwrap();
        ctx.clear(CGColor::white());
        ctx.set_fill_color(CGColor::blue());
        ctx.fill_ellipse(CGRect::new(0.0, 0.0, 10.0, 10.0));
        assert_eq!(ctx.pixel(5, 5), Some([0, 0, 255, 255]));
        assert_eq!(ctx.pixel(0, 0), Some([255, 255, 255, 255]));
    }

    #[test]
    fn path_triangle_fills_inside() {
        let mut ctx = CGContext::new(10, 10).unwrap();
        ctx.clear(CGColor::white());
        ctx.set_fill_color(CGColor::green());
        ctx.move_to(CGPoint::new(0.0, 9.0));
        ctx.line_to(CGPoint::new(9.0, 9.0));
        ctx.line_to(CGPoint::new(5.0, 0.0));
        ctx.close_path();
        ctx.fill_path();
        assert_eq!(ctx.pixel(5, 8), Some([0, 255, 0, 255]));
        assert_eq!(ctx.pixel(0, 0), Some([255, 255, 255, 255]));
    }

    #[test]
    fn gradient_endpoints_match_stops() {
        let g = CGGradient::new(vec![(0.0, CGColor::black()), (1.0, CGColor::white())]).unwrap();
        assert_eq!(g.color_at(0.0).to_rgba_u8(), [0, 0, 0, 255]);
        assert_eq!(g.color_at(1.0).to_rgba_u8(), [255, 255, 255, 255]);
        assert_eq!(g.color_at(0.5).to_rgba_u8(), [128, 128, 128, 255]);
        let mut ctx = CGContext::new(4, 1).unwrap();
        ctx.fill_linear_gradient(CGRect::new(0.0, 0.0, 4.0, 1.0), &g, true);
        assert_eq!(ctx.pixel(0, 0), Some([0, 0, 0, 255]));
        assert_eq!(ctx.pixel(3, 0), Some([191, 191, 191, 255]));
    }

    #[test]
    fn image_round_trips_context_pixels() {
        let mut ctx = CGContext::new(2, 2).unwrap();
        ctx.clear(CGColor::red());
        let img = CGImage::from_context(&ctx);
        assert_eq!(img.width, 2);
        assert_eq!(img.pixel(1, 1), Some([255, 0, 0, 255]));
        assert!(CGImage::new(2, 2, vec![0; 15]).is_err());
    }

    #[test]
    fn test_font_metrics_come_from_embedded_font() {
        let font = CGFont::test_font(20.0);
        assert!(font.ascent() > font.descent());
        assert!(font.descent() > 0.0);
        assert!(font.cap_height() < font.ascent());
        assert!(font.cap_height() > font.size * 0.5);
        assert!(font.line_height() > font.size);
        // Real advances: wider letters measure wider, a space
        // adds width, and metrics scale with the point size.
        assert!(font.measure_text("ab") > font.measure_text("a"));
        assert!(font.measure_text("W") > font.measure_text("i"));
        assert!(font.measure_text("a b") > font.measure_text("ab"));
        assert!(font.advance(' ') < font.advance('m'));
        assert!(CGFont::test_font(20.0).ascent() > CGFont::test_font(10.0).ascent());
    }

    #[test]
    fn zero_size_context_is_rejected() {
        assert!(CGContext::new(0, 10).is_err());
        assert!(CGContext::new(10, 0).is_err());
    }

    #[test]
    fn draw_text_paints_real_glyphs() {
        // A real "H" has two stems with a white counter between
        // them; a solid block glyph could not produce the gap.
        let mut ctx = CGContext::new(80, 50).unwrap();
        ctx.clear(CGColor::white());
        let font = CGFont::test_font(34.0);
        ctx.draw_text("H", CGPoint::new(10.0, 5.0), &font, CGColor::black());
        // Column ink over the glyph's top rows only: the H
        // crossbar fills the counter at mid-height, so a
        // full-height column scan would miss the gap.
        let top_row = (0..50)
            .find(|&y| (0..80).any(|x| ctx.pixel(x, y).map(|p| p[0] < 128).unwrap_or(false)))
            .expect("glyph paints some row");
        let dark_in_column = |ctx: &CGContext, x: usize| {
            (top_row..top_row + 5)
                .any(|y| ctx.pixel(x, y).map(|p| p[0] < 128).unwrap_or(false))
        };
        let first_dark = (0..80).find(|&x| dark_in_column(&ctx, x));
        let gap = first_dark.and_then(|f| ((f + 1)..80).find(|&x| !dark_in_column(&ctx, x)));
        let second_dark = gap.and_then(|g| ((g + 1)..80).find(|&x| dark_in_column(&ctx, x)));
        assert!(first_dark.is_some(), "left stem paints");
        assert!(gap.is_some(), "counter stays white");
        assert!(second_dark.is_some(), "right stem paints");
        let dark_total = (0..80)
            .flat_map(|x| (0..50).map(move |y| (x, y)))
            .filter(|&(x, y)| ctx.pixel(x, y).map(|p| p[0] < 128).unwrap_or(false))
            .count();
        assert!(dark_total > 50, "glyph has real ink, got {dark_total}");
        // Far from the text the canvas stays white.
        assert_eq!(ctx.pixel(75, 45), Some([255, 255, 255, 255]));

        // A space advances the cursor without painting: "H H"
        // paints two separated clusters.
        let mut ctx2 = CGContext::new(120, 50).unwrap();
        ctx2.clear(CGColor::white());
        ctx2.draw_text("H H", CGPoint::new(10.0, 5.0), &font, CGColor::black());
        let clusters = {
            let mut count = 0;
            let mut in_cluster = false;
            for x in 0..120 {
                let dark = dark_in_column(&ctx2, x);
                if dark && !in_cluster {
                    count += 1;
                }
                in_cluster = dark;
            }
            count
        };
        assert!(clusters >= 3, "two H glyphs with stems, got {clusters} clusters");
    }

    #[test]
    fn rounded_rect_clips_corners() {
        let mut ctx = CGContext::new(20, 20).unwrap();
        ctx.clear(CGColor::white());
        ctx.set_fill_color(CGColor::red());
        ctx.fill_rounded_rect(CGRect::new(0.0, 0.0, 20.0, 20.0), 6.0);
        assert_eq!(ctx.pixel(10, 10), Some([255, 0, 0, 255]));
        assert_eq!(ctx.pixel(0, 0), Some([255, 255, 255, 255]));
        assert_eq!(ctx.pixel(10, 0), Some([255, 0, 0, 255]));
        ctx.set_stroke_color(CGColor::blue());
        ctx.set_line_width(2.0);
        ctx.stroke_rounded_rect(CGRect::new(0.0, 0.0, 20.0, 20.0), 6.0);
        assert_eq!(ctx.pixel(10, 0), Some([0, 0, 255, 255]));
        assert_eq!(ctx.pixel(10, 3), Some([255, 0, 0, 255]));
    }

    #[test]
    fn draw_image_scales_nearest_neighbor() {
        let mut ctx = CGContext::new(4, 4).unwrap();
        ctx.clear(CGColor::white());
        let img = CGImage::new(2, 2, vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255]).unwrap();
        ctx.draw_image(&img, CGRect::new(0.0, 0.0, 4.0, 4.0));
        assert_eq!(ctx.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(ctx.pixel(3, 0), Some([0, 255, 0, 255]));
        assert_eq!(ctx.pixel(0, 3), Some([0, 0, 255, 255]));
    }

    #[test]
    fn blend_modes_combine_channels() {
        // Multiply: red over green is black; red over white is red.
        let mut ctx = CGContext::new(2, 1).unwrap();
        ctx.clear(CGColor::green());
        ctx.set_blend_mode(CGBlendMode::Multiply);
        ctx.set_fill_color(CGColor::red());
        ctx.fill_rect(CGRect::new(0.0, 0.0, 1.0, 1.0));
        assert_eq!(ctx.pixel(0, 0), Some([0, 0, 0, 255]));
        ctx.clear(CGColor::white());
        ctx.fill_rect(CGRect::new(0.0, 0.0, 1.0, 1.0));
        assert_eq!(ctx.pixel(0, 0), Some([255, 0, 0, 255]));
        // Screen: red over green is yellow.
        ctx.clear(CGColor::green());
        ctx.set_blend_mode(CGBlendMode::Screen);
        ctx.fill_rect(CGRect::new(0.0, 0.0, 1.0, 1.0));
        assert_eq!(ctx.pixel(0, 0), Some([255, 255, 0, 255]));
        // Overlay: red over green stays green; red over mid gray
        // pushes red to full and the other channels to ~0.
        ctx.clear(CGColor::green());
        ctx.set_blend_mode(CGBlendMode::Overlay);
        ctx.fill_rect(CGRect::new(0.0, 0.0, 1.0, 1.0));
        assert_eq!(ctx.pixel(0, 0), Some([0, 255, 0, 255]));
        ctx.clear(CGColor::from_rgba_u8(128, 128, 128, 255));
        ctx.fill_rect(CGRect::new(0.0, 0.0, 1.0, 1.0));
        assert_eq!(ctx.pixel(0, 0), Some([255, 1, 1, 255]));
        // Normal mode is unchanged: opaque red covers green.
        ctx.set_blend_mode(CGBlendMode::Normal);
        ctx.clear(CGColor::green());
        ctx.fill_rect(CGRect::new(0.0, 0.0, 1.0, 1.0));
        assert_eq!(ctx.pixel(0, 0), Some([255, 0, 0, 255]));
        // The untouched pixel keeps the backdrop in every mode.
        assert_eq!(ctx.pixel(1, 0), Some([0, 255, 0, 255]));
        // Clear erases: an opaque source removes the backdrop,
        // a half-alpha source halves its alpha.
        ctx.set_blend_mode(CGBlendMode::Clear);
        ctx.set_fill_color(CGColor::white());
        ctx.fill_rect(CGRect::new(0.0, 0.0, 1.0, 1.0));
        assert_eq!(ctx.pixel(0, 0), Some([0, 0, 0, 0]));
        ctx.set_fill_color(CGColor::new(1.0, 1.0, 1.0, 0.5));
        ctx.fill_rect(CGRect::new(1.0, 0.0, 1.0, 1.0));
        let erased = ctx.pixel(1, 0).unwrap();
        assert_eq!(&erased[..3], &[0, 255, 0]);
        assert!((erased[3] as i32 - 128).abs() <= 1, "alpha {}", erased[3]);
    }

    #[test]
    fn radial_gradient_interpolates_by_distance() {
        let g = CGGradient::new(vec![(0.0, CGColor::black()), (1.0, CGColor::white())]).unwrap();
        let mut ctx = CGContext::new(5, 5).unwrap();
        ctx.fill_radial_gradient(
            CGRect::new(0.0, 0.0, 5.0, 5.0),
            &g,
            CGPoint::new(2.5, 2.5),
            0.0,
            2.0,
        );
        // Center pixel: distance 0, t 0, black.
        assert_eq!(ctx.pixel(2, 2), Some([0, 0, 0, 255]));
        // One step out: distance 1, t 0.5.
        assert_eq!(ctx.pixel(3, 2), Some([128, 128, 128, 255]));
        // Two steps out: distance 2, t 1, white; the corner clamps.
        assert_eq!(ctx.pixel(4, 2), Some([255, 255, 255, 255]));
        assert_eq!(ctx.pixel(4, 4), Some([255, 255, 255, 255]));
    }

    #[test]
    fn shadow_without_blur_is_exact() {
        let mut ctx = CGContext::new(8, 8).unwrap();
        ctx.clear(CGColor::white());
        ctx.set_fill_color(CGColor::red());
        let shadow = CGColor::new(0.0, 0.0, 0.0, 0.5);
        ctx.fill_rect_with_shadow(CGRect::new(1.0, 1.0, 2.0, 2.0), (2.0, 2.0), 0.0, shadow);
        // Rect itself is red.
        assert_eq!(ctx.pixel(1, 1), Some([255, 0, 0, 255]));
        // Shadow-only pixel: black at 0.5 over white is 127 gray.
        assert_eq!(ctx.pixel(3, 3), Some([127, 127, 127, 255]));
        // Untouched corner stays white.
        assert_eq!(ctx.pixel(7, 7), Some([255, 255, 255, 255]));
    }

    #[test]
    fn shadow_with_blur_spreads_and_fades() {
        let mut ctx = CGContext::new(8, 8).unwrap();
        ctx.clear(CGColor::white());
        ctx.set_fill_color(CGColor::red());
        let shadow = CGColor::new(0.0, 0.0, 0.0, 0.5);
        ctx.fill_rect_with_shadow(CGRect::new(1.0, 1.0, 2.0, 2.0), (2.0, 0.0), 1.0, shadow);
        // The shadow covers x=3,4 and y=1,2 at alpha 128. The
        // blur is Gaussian with sigma 1 (kernel support 3):
        // horizontal alpha at x=3,4 is 128*(0.399+0.242)=82,
        // the vertical pass keeps 0.641 of it on rows 1 and 2,
        // so alpha 53 over white is 202 gray.
        assert_eq!(ctx.pixel(3, 1), Some([202, 202, 202, 255]));
        assert_eq!(ctx.pixel(4, 1), Some([202, 202, 202, 255]));
        assert_eq!(ctx.pixel(4, 2), Some([202, 202, 202, 255]));
        // One pixel past the shadow edge: alpha 24, 231 gray.
        assert_eq!(ctx.pixel(5, 1), Some([231, 231, 231, 255]));
        // Two pixels past the edge the halo is faint (alpha 5):
        // the neighbor shows through at 250 gray.
        assert_eq!(ctx.pixel(6, 1), Some([250, 250, 250, 255]));
        // At 3 sigma past the edge the halo rounds to zero and
        // the backdrop stays white.
        assert_eq!(ctx.pixel(7, 1), Some([255, 255, 255, 255]));
        // The rect itself is still solid red.
        assert_eq!(ctx.pixel(1, 1), Some([255, 0, 0, 255]));
    }

    #[test]
    fn png_bytes_are_a_valid_png() {
        use image::GenericImageView;
        let mut ctx = CGContext::new(2, 2).unwrap();
        ctx.clear(CGColor::red());
        let bytes = ctx.to_png_bytes();
        assert_eq!(&bytes[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert_eq!(decoded.width(), 2);
        assert_eq!(decoded.height(), 2);
        assert_eq!(decoded.get_pixel(1, 1), image::Rgba([255, 0, 0, 255]));
        let img = CGImage::from_context(&ctx);
        assert_eq!(img.to_png_bytes(), bytes);
    }

    #[test]
    fn affine_transform_applies_and_inverts() {
        let t = CGAffineTransform::translation(10.0, 20.0);
        assert_eq!(t.apply(CGPoint::new(1.0, 2.0)), CGPoint::new(11.0, 22.0));
        let s = CGAffineTransform::scale(2.0, 3.0);
        assert_eq!(s.apply(CGPoint::new(1.0, 2.0)), CGPoint::new(2.0, 6.0));
        let r = CGAffineTransform::rotation(std::f32::consts::FRAC_PI_2);
        let p = r.apply(CGPoint::new(1.0, 0.0));
        assert!(p.x.abs() < 0.001 && (p.y - 1.0).abs() < 0.001);
        // concat applies the second transform first.
        let both = t.concat(&s);
        assert_eq!(both.apply(CGPoint::new(1.0, 1.0)), CGPoint::new(12.0, 23.0));
        let inv = both.inverted().unwrap();
        let back = inv.apply(both.apply(CGPoint::new(3.0, 4.0)));
        assert!((back.x - 3.0).abs() < 0.001 && (back.y - 4.0).abs() < 0.001);
        assert!(CGAffineTransform::scale(0.0, 1.0).inverted().is_none());
        assert!(CGAffineTransform::identity().is_identity());
    }

    #[test]
    fn save_restore_round_trips_graphics_state() {
        let mut ctx = CGContext::new(4, 4).unwrap();
        ctx.set_fill_color(CGColor::red());
        ctx.save_state();
        assert_eq!(ctx.saved_state_count(), 1);
        ctx.set_fill_color(CGColor::blue());
        ctx.translate_ctm(2.0, 0.0);
        ctx.clip_to_rect(CGRect::new(0.0, 0.0, 2.0, 2.0));
        ctx.restore_state();
        assert_eq!(ctx.saved_state_count(), 0);
        assert_eq!(ctx.fill_color(), CGColor::red());
        assert!(ctx.ctm().is_identity());
        assert_eq!(ctx.clip_rect(), None);
        // Restoring an empty stack is a no-op, not a panic.
        ctx.restore_state();
        assert_eq!(ctx.fill_color(), CGColor::red());
    }

    #[test]
    fn clip_rect_rejects_pixels_outside() {
        let mut ctx = CGContext::new(4, 4).unwrap();
        ctx.set_fill_color(CGColor::red());
        ctx.clip_to_rect(CGRect::new(1.0, 1.0, 2.0, 2.0));
        ctx.fill_rect(CGRect::new(0.0, 0.0, 4.0, 4.0));
        assert_eq!(ctx.pixel(0, 0).unwrap(), [0, 0, 0, 0]);
        assert_eq!(ctx.pixel(1, 1).unwrap(), [255, 0, 0, 255]);
        assert_eq!(ctx.pixel(2, 2).unwrap(), [255, 0, 0, 255]);
        assert_eq!(ctx.pixel(3, 3).unwrap(), [0, 0, 0, 0]);
        // A second clip intersects with the first.
        ctx.clip_to_rect(CGRect::new(2.0, 2.0, 2.0, 2.0));
        assert_eq!(ctx.clip_rect().unwrap(), CGRect::new(2.0, 2.0, 1.0, 1.0));
        ctx.reset_clip();
        assert_eq!(ctx.clip_rect(), None);
    }

    #[test]
    fn translate_and_scale_move_the_fill() {
        let mut ctx = CGContext::new(6, 2).unwrap();
        ctx.set_fill_color(CGColor::red());
        ctx.translate_ctm(2.0, 0.0);
        ctx.fill_rect(CGRect::new(0.0, 0.0, 2.0, 2.0));
        assert_eq!(ctx.pixel(0, 0).unwrap(), [0, 0, 0, 0]);
        assert_eq!(ctx.pixel(2, 0).unwrap(), [255, 0, 0, 255]);
        assert_eq!(ctx.pixel(3, 1).unwrap(), [255, 0, 0, 255]);
        assert_eq!(ctx.pixel(4, 0).unwrap(), [0, 0, 0, 0]);

        let mut ctx = CGContext::new(6, 2).unwrap();
        ctx.set_fill_color(CGColor::red());
        ctx.scale_ctm(2.0, 2.0);
        ctx.fill_rect(CGRect::new(0.0, 0.0, 2.0, 1.0));
        assert_eq!(ctx.pixel(3, 1).unwrap(), [255, 0, 0, 255]);
        assert_eq!(ctx.pixel(4, 0).unwrap(), [0, 0, 0, 0]);
    }

    #[test]
    fn gradient_follows_the_transform() {
        let gradient = CGGradient::new(vec![(0.0, CGColor::black()), (1.0, CGColor::white())]).unwrap();
        let mut ctx = CGContext::new(6, 1).unwrap();
        ctx.translate_ctm(2.0, 0.0);
        ctx.fill_linear_gradient(CGRect::new(0.0, 0.0, 4.0, 1.0), &gradient, true);
        // Pixels left of the translated rect stay clear; the
        // gradient starts at the translated origin.
        assert_eq!(ctx.pixel(0, 0).unwrap(), [0, 0, 0, 0]);
        assert_eq!(ctx.pixel(2, 0).unwrap(), [0, 0, 0, 255]);
        assert_eq!(ctx.pixel(5, 0).unwrap(), [191, 191, 191, 255]);
    }

    #[test]
    fn mock_font_loads_from_bytes() {
        let mut bytes = b"TFNT".to_vec();
        bytes.extend_from_slice(&1000u16.to_be_bytes());
        bytes.extend_from_slice(&256u16.to_be_bytes());
        let font = CGFont::from_bytes("Mock", 16.0, &bytes).unwrap();
        assert_eq!(font.units_per_em, 1000);
        assert_eq!(font.glyph_count, 256);
        assert!((font.glyph_advance(65) - 9.6).abs() < 0.01);
        assert!((font.glyph_advance(32) - 4.8).abs() < 0.01);
        assert_eq!(font.glyph_advance(300), 0.0);
        assert!(CGFont::from_bytes("Mock", 16.0, b"NOPE").is_err());
        assert!(CGFont::from_bytes("Mock", 16.0, b"TFNT\0\0\0\0").is_err());
    }

    #[test]
    fn bold_weight_dilates_glyph_ink() {
        let regular = CGFont::new("System", 20.0);
        let bold = regular.with_traits(0.4, false, false);
        let ink = |font: &CGFont| -> u64 {
            let (_, coverage) = font.rasterize('H', 40.0);
            coverage.iter().map(|c| *c as u64).sum()
        };
        assert!(ink(&bold) > ink(&regular));
        let light = regular.with_traits(-0.4, false, false);
        assert!(ink(&light) < ink(&regular));
        // Metrics stay the face's: weight does not change the
        // advance, only the ink.
        assert!((bold.advance('H') - regular.advance('H')).abs() < 0.01);
    }

    #[test]
    fn italic_shears_and_mono_centers() {
        let regular = CGFont::new("System", 20.0);
        let italic = regular.with_traits(0.0, true, false);
        let (plain, _) = regular.rasterize('H', 40.0);
        let (slanted, _) = italic.rasterize('H', 40.0);
        assert!(slanted.width > plain.width);
        let mono = regular.with_traits(0.0, false, true);
        assert!((mono.advance('i') - mono.advance('W')).abs() < 0.01);
        assert!((mono.advance('i') - 12.0).abs() < 0.01);
        let digits = CGFont {
            mono_digits: true,
            ..regular.clone()
        };
        assert!((digits.advance('1') - digits.advance('8')).abs() < 0.01);
    }

    #[test]
    fn x_height_is_below_cap_height() {
        let font = CGFont::new("System", 20.0);
        assert!(font.x_height() > 0.0);
        assert!(font.x_height() < font.cap_height());
        assert!(font.cap_height() < font.ascent());
    }

    #[test]
    fn image_decodes_jpeg_and_png_round_trip() {
        let image = CGImage::new(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 255]).unwrap();
        let png = image.to_png_bytes();
        let decoded = CGImage::from_bytes(&png).unwrap();
        assert_eq!(decoded.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(decoded.pixel(1, 0), Some([0, 0, 255, 255]));
        let jpeg = image.to_jpeg_bytes(0.9);
        assert_eq!(&jpeg[0..2], &[0xFF, 0xD8]);
        let from_jpeg = CGImage::from_bytes(&jpeg).unwrap();
        assert_eq!((from_jpeg.width, from_jpeg.height), (2, 1));
        assert!(CGImage::from_bytes(b"not an image").is_err());
        assert_eq!(image.pixels().len(), 8);
    }

    #[test]
    fn real_ttf_bytes_load_as_a_face() {
        let font = CGFont::from_bytes("DejaVu", 16.0, DEJAVU_SANS).unwrap();
        assert!(font.face.is_some());
        assert!(font.measure_text("Hello") > 30.0);
    }

    #[test]
    fn rounded_clip_cuts_corners() {
        let mut ctx = CGContext::new(40, 40).unwrap();
        ctx.set_fill_color(CGColor::from_rgba_u8(255, 255, 255, 255));
        ctx.fill_rect(CGRect::new(0.0, 0.0, 40.0, 40.0));
        ctx.save_state();
        ctx.clip_to_rounded_rect(CGRect::new(0.0, 0.0, 40.0, 40.0), 12.0, 0xF);
        ctx.set_fill_color(CGColor::from_rgba_u8(0, 200, 0, 255));
        ctx.fill_rect(CGRect::new(0.0, 0.0, 40.0, 40.0));
        ctx.restore_state();
        // Corner pixel stays white; center and edge-center
        // pixels take the clipped fill.
        assert_eq!(ctx.pixel(1, 1), Some([255, 255, 255, 255]));
        assert_eq!(ctx.pixel(20, 20), Some([0, 200, 0, 255]));
        assert_eq!(ctx.pixel(20, 1), Some([0, 200, 0, 255]));
        // Restore brings the plain rect clip back.
        ctx.set_fill_color(CGColor::from_rgba_u8(0, 0, 200, 255));
        ctx.fill_rect(CGRect::new(0.0, 0.0, 4.0, 4.0));
        assert_eq!(ctx.pixel(1, 1), Some([0, 0, 200, 255]));
    }

    #[test]
    fn masked_corners_round_only_selected() {
        let mut ctx = CGContext::new(40, 40).unwrap();
        ctx.set_fill_color(CGColor::from_rgba_u8(255, 0, 0, 255));
        // Only the top-left corner (bit 0) rounds.
        ctx.fill_rounded_rect_corners(CGRect::new(0.0, 0.0, 40.0, 40.0), 12.0, 1);
        assert_eq!(ctx.pixel(1, 1), Some([0, 0, 0, 0]));
        assert_eq!(ctx.pixel(38, 1), Some([255, 0, 0, 255]));
        assert_eq!(ctx.pixel(1, 38), Some([255, 0, 0, 255]));
    }

    #[test]
    fn gradient_points_project_onto_axis() {
        let mut ctx = CGContext::new(100, 10).unwrap();
        let gradient = CGGradient::new(vec![
            (0.0, CGColor::from_rgba_u8(0, 0, 255, 255)),
            (1.0, CGColor::from_rgba_u8(255, 255, 0, 255)),
        ])
        .unwrap();
        ctx.fill_linear_gradient_points(
            CGRect::new(0.0, 0.0, 100.0, 10.0),
            &gradient,
            CGPoint::new(0.0, 0.5),
            CGPoint::new(1.0, 0.5),
        );
        let mid = ctx.pixel(50, 5).unwrap();
        assert!(mid[0] > 100 && mid[0] < 160, "mid red {mid:?}");
        assert!(mid[2] > 100 && mid[2] < 160, "mid blue {mid:?}");
        let left = ctx.pixel(1, 5).unwrap();
        assert!(left[2] > 240, "left blue {left:?}");
    }
}
