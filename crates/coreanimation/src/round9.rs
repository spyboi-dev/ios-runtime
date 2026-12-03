//! Round 9: CAMediaTiming conversion, presentation-tree
//! sampling at arbitrary times, shape path morphing by arc
//! length, and layer contents geometry.

use std::fmt;

use coregraphics::{CGRect, CGSize};

use crate::round3::TimingCurve;

#[derive(Debug, Clone, PartialEq)]
pub enum Round9Error {
    InvalidTiming(String),
    InvalidLayer(String),
    InvalidPath(String),
    InvalidContents(String),
}

impl fmt::Display for Round9Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round9Error::InvalidTiming(m) => write!(f, "invalid timing: {m}"),
            Round9Error::InvalidLayer(m) => write!(f, "invalid layer: {m}"),
            Round9Error::InvalidPath(m) => write!(f, "invalid path: {m}"),
            Round9Error::InvalidContents(m) => write!(f, "invalid contents: {m}"),
        }
    }
}

impl std::error::Error for Round9Error {}

pub type Round9Result<T> = Result<T, Round9Error>;

fn err_timing(msg: &str) -> Round9Error {
    Round9Error::InvalidTiming(msg.to_string())
}

fn err_layer(msg: &str) -> Round9Error {
    Round9Error::InvalidLayer(msg.to_string())
}

fn err_path(msg: &str) -> Round9Error {
    Round9Error::InvalidPath(msg.to_string())
}

fn err_contents(msg: &str) -> Round9Error {
    Round9Error::InvalidContents(msg.to_string())
}

// ----------------------------------------------------------------
// CAMediaTiming conversion
// ----------------------------------------------------------------

/// Fill behavior outside the active interval
/// (CAFillMode).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillMode9 {
    Removed,
    Forwards,
    Backwards,
    Both,
}

/// CAMediaTiming parameters. Parent time maps to local
/// time as `(parent - begin_time) * speed + time_offset`;
/// the active interval spans `active_duration9()` local
/// seconds starting at `time_offset`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MediaTiming9 {
    pub begin_time: f64,
    pub duration: f64,
    pub speed: f64,
    pub time_offset: f64,
    /// May be fractional or infinite.
    pub repeat_count: f64,
    /// Caps the active interval when set.
    pub repeat_duration: Option<f64>,
    pub autoreverses: bool,
    pub fill_mode: FillMode9,
}

impl MediaTiming9 {
    pub fn simple9(begin_time: f64, duration: f64) -> MediaTiming9 {
        MediaTiming9 {
            begin_time,
            duration,
            speed: 1.0,
            time_offset: 0.0,
            repeat_count: 1.0,
            repeat_duration: None,
            autoreverses: false,
            fill_mode: FillMode9::Removed,
        }
    }

    pub fn validate9(&self) -> Round9Result<()> {
        if !self.begin_time.is_finite() {
            return Err(err_timing("begin_time is not finite"));
        }
        if !self.duration.is_finite() || self.duration < 0.0 {
            return Err(err_timing("duration must be finite and non-negative"));
        }
        if !self.speed.is_finite() || self.speed < 0.0 {
            return Err(err_timing("speed must be finite and non-negative"));
        }
        if !self.time_offset.is_finite() || self.time_offset < 0.0 {
            return Err(err_timing("time_offset must be finite and non-negative"));
        }
        if self.repeat_count.is_nan() || self.repeat_count < 0.0 {
            return Err(err_timing("repeat_count must be non-negative"));
        }
        if let Some(rd) = self.repeat_duration {
            if !rd.is_finite() || rd <= 0.0 {
                return Err(err_timing("repeat_duration must be positive"));
            }
        }
        Ok(())
    }

    fn cycle_length9(&self) -> f64 {
        if self.autoreverses {
            self.duration * 2.0
        } else {
            self.duration
        }
    }

    /// Length of the active interval in local seconds.
    pub fn active_duration9(&self) -> f64 {
        if let Some(rd) = self.repeat_duration {
            return rd;
        }
        self.cycle_length9() * self.repeat_count
    }

    /// Parent time at which the active interval ends
    /// (infinite when it never ends). The active local
    /// interval is `[time_offset, active_duration]`, so the
    /// offset eats into the span.
    pub fn end_time9(&self) -> f64 {
        let active = self.active_duration9();
        if self.speed == 0.0 || !active.is_finite() {
            return f64::INFINITY;
        }
        self.begin_time + (active - self.time_offset).max(0.0) / self.speed
    }

    fn cycle_position9(&self, local: f64) -> f64 {
        // `local` is seconds into the active interval.
        if self.duration == 0.0 {
            return 0.0;
        }
        let cycle = self.cycle_length9();
        let mut phase = local % cycle;
        if phase == 0.0 && local > 0.0 {
            // Exact cycle boundary shows the cycle's end
            // value, not the next cycle's start.
            phase = cycle;
        }
        if self.autoreverses && phase > self.duration {
            2.0 * self.duration - phase
        } else {
            phase
        }
    }

    /// The animation's position within `[0, duration]` at a
    /// parent time, or `None` when the animation does not
    /// apply (outside the active interval without fill).
    pub fn local_time9(&self, parent_time: f64) -> Option<f64> {
        if self.speed == 0.0 {
            // Frozen: local time is pinned at time_offset.
            if parent_time < self.begin_time
                && !matches!(self.fill_mode, FillMode9::Backwards | FillMode9::Both)
            {
                return None;
            }
            return Some(self.cycle_position9(self.time_offset));
        }
        let local = (parent_time - self.begin_time) * self.speed + self.time_offset;
        let active = self.active_duration9();
        if local < self.time_offset {
            match self.fill_mode {
                FillMode9::Backwards | FillMode9::Both => {
                    Some(self.cycle_position9(self.time_offset))
                }
                _ => None,
            }
        } else if local <= active {
            Some(self.cycle_position9(local))
        } else {
            match self.fill_mode {
                FillMode9::Forwards | FillMode9::Both => Some(self.cycle_position9(active)),
                _ => None,
            }
        }
    }

    /// Normalized progress in `[0, 1]` at a parent time.
    pub fn progress9(&self, parent_time: f64) -> Option<f64> {
        let position = self.local_time9(parent_time)?;
        if self.duration == 0.0 {
            return Some(1.0);
        }
        Some((position / self.duration).clamp(0.0, 1.0))
    }
}

// ----------------------------------------------------------------
// Presentation-tree sampling
// ----------------------------------------------------------------

/// Animatable layer values sampled for presentation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerValues9 {
    pub opacity: f32,
    /// Center position in parent coordinates.
    pub position: (f32, f32),
    pub scale: f32,
}

impl LayerValues9 {
    pub fn new(opacity: f32, position: (f32, f32), scale: f32) -> LayerValues9 {
        LayerValues9 {
            opacity,
            position,
            scale,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimProperty9 {
    Opacity,
    PositionX,
    PositionY,
    Scale,
}

/// One property animation on a layer.
#[derive(Debug, Clone, PartialEq)]
pub struct PropertyAnim9 {
    pub property: AnimProperty9,
    pub from: f32,
    pub to: f32,
    pub timing: MediaTiming9,
    pub curve: TimingCurve,
}

/// A layer with model values, animations, and children.
#[derive(Debug, Clone, PartialEq)]
pub struct AnimLayer9 {
    pub name: String,
    pub size: (f32, f32),
    pub model: LayerValues9,
    pub animations: Vec<PropertyAnim9>,
    pub children: Vec<AnimLayer9>,
}

impl AnimLayer9 {
    pub fn new(name: &str, size: (f32, f32), model: LayerValues9) -> AnimLayer9 {
        AnimLayer9 {
            name: name.to_string(),
            size,
            model,
            animations: Vec::new(),
            children: Vec::new(),
        }
    }

    pub fn validate9(&self) -> Round9Result<()> {
        if self.size.0 < 0.0 || self.size.1 < 0.0 {
            return Err(err_layer(&format!("layer {} has negative size", self.name)));
        }
        for anim in &self.animations {
            anim.timing.validate9()?;
        }
        for child in &self.children {
            child.validate9()?;
        }
        Ok(())
    }
}

/// Presentation values of one layer at time `t`: model
/// values overridden by each applying animation in order.
pub fn sample_layer9(layer: &AnimLayer9, t: f64) -> LayerValues9 {
    let mut values = layer.model;
    for anim in &layer.animations {
        if let Some(progress) = anim.timing.progress9(t) {
            let eased = anim.curve.evaluate(progress as f32) as f32;
            let value = anim.from + (anim.to - anim.from) * eased;
            match anim.property {
                AnimProperty9::Opacity => values.opacity = value,
                AnimProperty9::PositionX => values.position.0 = value,
                AnimProperty9::PositionY => values.position.1 = value,
                AnimProperty9::Scale => values.scale = value,
            }
        }
    }
    values
}

/// Sample every layer in the tree at time `t`, preorder.
pub fn sample_tree9(root: &AnimLayer9, t: f64) -> Vec<(String, LayerValues9)> {
    let mut out = Vec::new();
    sample_tree_into9(root, t, &mut out);
    out
}

fn sample_tree_into9(layer: &AnimLayer9, t: f64, out: &mut Vec<(String, LayerValues9)>) {
    out.push((layer.name.clone(), sample_layer9(layer, t)));
    for child in &layer.children {
        sample_tree_into9(child, t, out);
    }
}

/// Frame of a layer from presentation values: position is
/// the center (anchorPoint 0.5, 0.5), size scales about it.
pub fn presentation_frame9(values: &LayerValues9, size: (f32, f32), parent_origin: (f32, f32)) -> CGRect {
    let width = size.0 * values.scale;
    let height = size.1 * values.scale;
    CGRect::new(
        parent_origin.0 + values.position.0 - width / 2.0,
        parent_origin.1 + values.position.1 - height / 2.0,
        width,
        height,
    )
}

/// Deepest frontmost layer whose presentation frame at time
/// `t` contains `point` (root coordinates). Children are
/// tested frontmost-first (last child on top).
pub fn hit_test_tree9(root: &AnimLayer9, t: f64, point: (f32, f32)) -> Option<String> {
    hit_test_into9(root, t, point, (0.0, 0.0))
}

fn hit_test_into9(
    layer: &AnimLayer9,
    t: f64,
    point: (f32, f32),
    parent_origin: (f32, f32),
) -> Option<String> {
    let values = sample_layer9(layer, t);
    let frame = presentation_frame9(&values, layer.size, parent_origin);
    let inside = point.0 >= frame.origin.x
        && point.0 < frame.origin.x + frame.size.width
        && point.1 >= frame.origin.y
        && point.1 < frame.origin.y + frame.size.height;
    if !inside {
        return None;
    }
    let origin = (frame.origin.x, frame.origin.y);
    for child in layer.children.iter().rev() {
        if let Some(hit) = hit_test_into9(child, t, point, origin) {
            return Some(hit);
        }
    }
    Some(layer.name.clone())
}

// ----------------------------------------------------------------
// Path morphing by arc length
// ----------------------------------------------------------------

/// Total length of a polyline; closed paths include the
/// closing segment.
pub fn polyline_length9(points: &[(f32, f32)], closed: bool) -> f32 {
    if points.len() < 2 {
        return 0.0;
    }
    let mut total = 0.0f32;
    for pair in points.windows(2) {
        total += dist9(pair[0], pair[1]);
    }
    if closed {
        total += dist9(points[points.len() - 1], points[0]);
    }
    total
}

fn dist9(a: (f32, f32), b: (f32, f32)) -> f32 {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    (dx * dx + dy * dy).sqrt()
}

/// The point at arc-length fraction `fraction` (0..1)
/// along a polyline.
pub fn point_at_fraction9(points: &[(f32, f32)], closed: bool, fraction: f32) -> Round9Result<(f32, f32)> {
    if points.len() < 2 {
        return Err(err_path("polyline needs at least 2 points"));
    }
    if !(0.0..=1.0).contains(&fraction) {
        return Err(err_path("fraction outside 0..1"));
    }
    let total = polyline_length9(points, closed);
    if total == 0.0 {
        return Ok(points[0]);
    }
    let target = fraction * total;
    let segments = if closed { points.len() } else { points.len() - 1 };
    let mut walked = 0.0f32;
    for i in 0..segments {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        let seg = dist9(a, b);
        if walked + seg >= target {
            let f = if seg == 0.0 { 0.0 } else { (target - walked) / seg };
            return Ok((a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f));
        }
        walked += seg;
    }
    Ok(if closed { points[0] } else { points[points.len() - 1] })
}

/// Resample a polyline to `count` points spaced uniformly
/// by arc length. Open paths include both endpoints;
/// closed paths space points around the loop without
/// duplicating the start.
pub fn resample_polyline9(
    points: &[(f32, f32)],
    closed: bool,
    count: usize,
) -> Round9Result<Vec<(f32, f32)>> {
    if count < 2 {
        return Err(err_path("resample count must be at least 2"));
    }
    if points.len() < 2 {
        return Err(err_path("polyline needs at least 2 points"));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let fraction = if closed {
            i as f32 / count as f32
        } else {
            i as f32 / (count - 1) as f32
        };
        out.push(point_at_fraction9(points, closed, fraction)?);
    }
    Ok(out)
}

/// Morph between two polylines: both are resampled to
/// `count` arc-length-uniform points, then interpolated
/// pointwise at `t` (0 = `a`, 1 = `b`).
pub fn morph_paths9(
    a: &[(f32, f32)],
    b: &[(f32, f32)],
    closed: bool,
    count: usize,
    t: f32,
) -> Round9Result<Vec<(f32, f32)>> {
    if !(0.0..=1.0).contains(&t) {
        return Err(err_path("morph t outside 0..1"));
    }
    let ra = resample_polyline9(a, closed, count)?;
    let rb = resample_polyline9(b, closed, count)?;
    Ok(ra
        .iter()
        .zip(rb.iter())
        .map(|(pa, pb)| (pa.0 + (pb.0 - pa.0) * t, pa.1 + (pb.1 - pa.1) * t))
        .collect())
}

// ----------------------------------------------------------------
// Layer contents geometry
// ----------------------------------------------------------------

/// CALayerContentsGravity subset. Coordinates are
/// unflipped (y up): Top aligns to the max-Y edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentsGravity9 {
    Resize,
    ResizeAspect,
    ResizeAspectFill,
    Center,
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// The rect contents are drawn into for a gravity mode.
/// ResizeAspectFill may overflow the bounds.
pub fn contents_draw_rect9(
    bounds: CGRect,
    contents: CGSize,
    gravity: ContentsGravity9,
) -> Round9Result<CGRect> {
    if bounds.size.width < 0.0 || bounds.size.height < 0.0 {
        return Err(err_contents("bounds size is negative"));
    }
    if contents.width <= 0.0 || contents.height <= 0.0 {
        return Err(err_contents("contents size must be positive"));
    }
    let (bw, bh) = (bounds.size.width, bounds.size.height);
    let (cw, ch) = (contents.width, contents.height);
    let (ox, oy) = (bounds.origin.x, bounds.origin.y);
    let rect = match gravity {
        ContentsGravity9::Resize => bounds,
        ContentsGravity9::ResizeAspect | ContentsGravity9::ResizeAspectFill => {
            let scale = if gravity == ContentsGravity9::ResizeAspect {
                (bw / cw).min(bh / ch)
            } else {
                (bw / cw).max(bh / ch)
            };
            let w = cw * scale;
            let h = ch * scale;
            CGRect::new(ox + (bw - w) / 2.0, oy + (bh - h) / 2.0, w, h)
        }
        ContentsGravity9::Center => {
            CGRect::new(ox + (bw - cw) / 2.0, oy + (bh - ch) / 2.0, cw, ch)
        }
        ContentsGravity9::Top => CGRect::new(ox + (bw - cw) / 2.0, oy + bh - ch, cw, ch),
        ContentsGravity9::Bottom => CGRect::new(ox + (bw - cw) / 2.0, oy, cw, ch),
        ContentsGravity9::Left => CGRect::new(ox, oy + (bh - ch) / 2.0, cw, ch),
        ContentsGravity9::Right => CGRect::new(ox + bw - cw, oy + (bh - ch) / 2.0, cw, ch),
        ContentsGravity9::TopLeft => CGRect::new(ox, oy + bh - ch, cw, ch),
        ContentsGravity9::TopRight => CGRect::new(ox + bw - cw, oy + bh - ch, cw, ch),
        ContentsGravity9::BottomLeft => CGRect::new(ox, oy, cw, ch),
        ContentsGravity9::BottomRight => CGRect::new(ox + bw - cw, oy, cw, ch),
    };
    Ok(rect)
}

/// Nine-part slicing rects for `contentsCenter` (unit
/// coordinates over the contents). Returns (source rects
/// in contents space, destination rects in bounds space),
/// ordered row-major from bottom-left: BL, B, BR, L, C, R,
/// TL, T, TR. Corners keep their size; edges stretch along
/// one axis; the center stretches along both.
pub fn slice_rects9(
    bounds: CGRect,
    contents: CGSize,
    center: CGRect,
) -> Round9Result<([CGRect; 9], [CGRect; 9])> {
    if contents.width <= 0.0 || contents.height <= 0.0 {
        return Err(err_contents("contents size must be positive"));
    }
    if bounds.size.width < 0.0 || bounds.size.height < 0.0 {
        return Err(err_contents("bounds size is negative"));
    }
    let (cx, cy) = (center.origin.x, center.origin.y);
    let (cw, ch) = (center.size.width, center.size.height);
    if cx < 0.0 || cy < 0.0 || cw <= 0.0 || ch <= 0.0 || cx + cw > 1.0 || cy + ch > 1.0 {
        return Err(err_contents("contentsCenter outside unit square"));
    }
    let left = cx * contents.width;
    let right = contents.width - (cx + cw) * contents.width;
    let bottom = cy * contents.height;
    let top = contents.height - (cy + ch) * contents.height;
    if left + right > bounds.size.width || bottom + top > bounds.size.height {
        return Err(err_contents("bounds smaller than fixed slice edges"));
    }
    let src_x = [0.0, left, left + cw * contents.width];
    let src_w = [left, cw * contents.width, right];
    let src_y = [0.0, bottom, bottom + ch * contents.height];
    let src_h = [bottom, ch * contents.height, top];
    let dst_x = [
        bounds.origin.x,
        bounds.origin.x + left,
        bounds.origin.x + bounds.size.width - right,
    ];
    let dst_w = [
        left,
        bounds.size.width - left - right,
        right,
    ];
    let dst_y = [
        bounds.origin.y,
        bounds.origin.y + bottom,
        bounds.origin.y + bounds.size.height - top,
    ];
    let dst_h = [
        bottom,
        bounds.size.height - bottom - top,
        top,
    ];
    let mut source = [CGRect::new(0.0, 0.0, 0.0, 0.0); 9];
    let mut dest = [CGRect::new(0.0, 0.0, 0.0, 0.0); 9];
    for row in 0..3 {
        for col in 0..3 {
            let i = row * 3 + col;
            source[i] = CGRect::new(src_x[col], src_y[row], src_w[col], src_h[row]);
            dest[i] = CGRect::new(dst_x[col], dst_y[row], dst_w[col], dst_h[row]);
        }
    }
    Ok((source, dest))
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn close9(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn media_timing_basic_cycle9() {
        let timing = MediaTiming9::simple9(10.0, 2.0);
        assert_eq!(timing.local_time9(9.0), None);
        assert!(close9(timing.local_time9(10.0).unwrap(), 0.0));
        assert!(close9(timing.local_time9(11.0).unwrap(), 1.0));
        assert!(close9(timing.local_time9(12.0).unwrap(), 2.0));
        assert_eq!(timing.local_time9(12.5), None);
        assert!(close9(timing.progress9(11.0).unwrap(), 0.5));
        assert!(close9(timing.end_time9(), 12.0));
        assert!(close9(timing.active_duration9(), 2.0));
    }

    #[test]
    fn media_timing_fill_modes9() {
        let mut timing = MediaTiming9::simple9(10.0, 2.0);
        timing.fill_mode = FillMode9::Backwards;
        assert!(close9(timing.local_time9(0.0).unwrap(), 0.0));
        assert_eq!(timing.local_time9(13.0), None);
        timing.fill_mode = FillMode9::Forwards;
        assert_eq!(timing.local_time9(0.0), None);
        assert!(close9(timing.local_time9(99.0).unwrap(), 2.0));
        timing.fill_mode = FillMode9::Both;
        assert!(close9(timing.local_time9(0.0).unwrap(), 0.0));
        assert!(close9(timing.local_time9(99.0).unwrap(), 2.0));
    }

    #[test]
    fn media_timing_repeats_and_autoreverse9() {
        let mut timing = MediaTiming9::simple9(0.0, 2.0);
        timing.repeat_count = 2.5;
        assert!(close9(timing.active_duration9(), 5.0));
        // Third cycle, halfway: position 1.0.
        assert!(close9(timing.local_time9(5.0).unwrap(), 1.0));
        // Exact cycle boundary shows the cycle end.
        assert!(close9(timing.local_time9(4.0).unwrap(), 2.0));
        timing.fill_mode = FillMode9::Forwards;
        assert!(close9(timing.local_time9(50.0).unwrap(), 1.0));

        let mut timing = MediaTiming9::simple9(0.0, 2.0);
        timing.autoreverses = true;
        timing.repeat_count = 2.0;
        assert!(close9(timing.active_duration9(), 8.0));
        assert!(close9(timing.local_time9(1.0).unwrap(), 1.0));
        assert!(close9(timing.local_time9(3.0).unwrap(), 1.0)); // mirrored
        assert!(close9(timing.local_time9(4.0).unwrap(), 0.0)); // cycle end = start value
        assert!(close9(timing.local_time9(6.0).unwrap(), 2.0));
        assert!(close9(timing.local_time9(8.0).unwrap(), 0.0));
    }

    #[test]
    fn media_timing_speed_offset_and_repeat_duration9() {
        let mut timing = MediaTiming9::simple9(10.0, 4.0);
        timing.speed = 2.0;
        timing.time_offset = 1.0;
        // At begin, local position is the offset.
        assert!(close9(timing.local_time9(10.0).unwrap(), 1.0));
        // 0.5 parent seconds at speed 2 = 1 local second.
        assert!(close9(timing.local_time9(10.5).unwrap(), 2.0));
        // Active span: (4 - 1) / 2 = 1.5 parent seconds.
        assert!(close9(timing.end_time9(), 11.5));
        assert!(close9(timing.local_time9(11.5).unwrap(), 4.0));
        assert_eq!(timing.local_time9(12.5), None);

        let mut timing = MediaTiming9::simple9(0.0, 2.0);
        timing.repeat_count = f64::INFINITY;
        timing.repeat_duration = Some(7.0);
        assert!(close9(timing.active_duration9(), 7.0));
        assert!(close9(timing.local_time9(6.5).unwrap(), 0.5));
        assert_eq!(timing.local_time9(7.5), None);

        let mut timing = MediaTiming9::simple9(5.0, 2.0);
        timing.speed = 0.0;
        timing.time_offset = 0.5;
        assert_eq!(timing.local_time9(4.0), None);
        assert!(close9(timing.local_time9(5.0).unwrap(), 0.5));
        assert!(close9(timing.local_time9(1000.0).unwrap(), 0.5));
        assert_eq!(timing.end_time9(), f64::INFINITY);
    }

    #[test]
    fn media_timing_validation9() {
        let mut timing = MediaTiming9::simple9(0.0, 1.0);
        assert!(timing.validate9().is_ok());
        timing.duration = -1.0;
        assert!(timing.validate9().is_err());
        timing.duration = 1.0;
        timing.speed = -0.5;
        assert!(timing.validate9().is_err());
        timing.speed = 1.0;
        timing.repeat_duration = Some(0.0);
        assert!(timing.validate9().is_err());
        timing.repeat_duration = None;
        timing.repeat_count = -1.0;
        assert!(timing.validate9().is_err());
    }

    fn sample_tree_fixture9() -> AnimLayer9 {
        let mut root = AnimLayer9::new(
            "root",
            (200.0, 200.0),
            LayerValues9::new(1.0, (100.0, 100.0), 1.0),
        );
        let mut card = AnimLayer9::new(
            "card",
            (80.0, 40.0),
            LayerValues9::new(0.0, (100.0, 100.0), 1.0),
        );
        card.animations.push(PropertyAnim9 {
            property: AnimProperty9::Opacity,
            from: 0.0,
            to: 1.0,
            timing: MediaTiming9::simple9(1.0, 2.0),
            curve: TimingCurve::linear(),
        });
        card.animations.push(PropertyAnim9 {
            property: AnimProperty9::PositionX,
            from: 100.0,
            to: 160.0,
            timing: MediaTiming9::simple9(1.0, 2.0),
            curve: TimingCurve::ease_in(),
        });
        let badge = AnimLayer9::new(
            "badge",
            (20.0, 20.0),
            LayerValues9::new(1.0, (70.0, 10.0), 1.0),
        );
        card.children.push(badge);
        root.children.push(card);
        root
    }

    #[test]
    fn presentation_sampling9() {
        let root = sample_tree_fixture9();
        root.validate9().unwrap();
        // Before the animation: model values.
        let at0 = sample_tree9(&root, 0.5);
        assert_eq!(at0.len(), 3);
        assert_eq!(at0[1].0, "card");
        assert_eq!(at0[1].1.opacity, 0.0);
        // Midway: linear opacity 0.5, eased position < 130.
        let at2 = sample_tree9(&root, 2.0);
        assert!((at2[1].1.opacity - 0.5).abs() < 1e-6);
        assert!(at2[1].1.position.0 > 100.0 && at2[1].1.position.0 < 130.0);
        // After: removed fill returns to model values.
        let at9 = sample_tree9(&root, 9.0);
        assert_eq!(at9[1].1.opacity, 0.0);
        assert_eq!(at9[1].1.position.0, 100.0);
    }

    #[test]
    fn presentation_hit_testing9() {
        let root = sample_tree_fixture9();
        // At t=0 the card sits at (100,100) size 80x40 in a
        // 200x200 root centered at (100,100): frame x 60..140
        // relative to root origin (0,0)... root frame origin
        // is (0,0), card frame (60,80)-(140,120).
        assert_eq!(hit_test_tree9(&root, 0.0, (100.0, 100.0)).as_deref(), Some("card"));
        // Badge: center (70,10) in card space -> root space
        // (130, 90); frame (120,80)-(140,100).
        assert_eq!(hit_test_tree9(&root, 0.0, (130.0, 90.0)).as_deref(), Some("badge"));
        // Outside everything.
        assert_eq!(hit_test_tree9(&root, 0.0, (500.0, 500.0)), None);
        // Root-only area.
        assert_eq!(hit_test_tree9(&root, 0.0, (10.0, 10.0)).as_deref(), Some("root"));
        // At t=3 the card has moved to x=160 (end of anim,
        // still applying at the boundary): frame x 120..200.
        assert_eq!(hit_test_tree9(&root, 3.0, (190.0, 100.0)).as_deref(), Some("card"));
        assert_eq!(hit_test_tree9(&root, 3.0, (70.0, 100.0)).as_deref(), Some("root"));
    }

    #[test]
    fn path_morphing9() {
        let square = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        assert_eq!(polyline_length9(&square, true), 40.0);
        assert_eq!(polyline_length9(&square, false), 30.0);
        assert_eq!(point_at_fraction9(&square, true, 0.125).unwrap(), (5.0, 0.0));
        assert_eq!(point_at_fraction9(&square, true, 0.5).unwrap(), (10.0, 10.0));
        let resampled = resample_polyline9(&square, true, 4).unwrap();
        assert_eq!(resampled, square);
        let diamond = vec![(5.0, -5.0), (15.0, 5.0), (5.0, 15.0), (-5.0, 5.0)];
        let mid = morph_paths9(&square, &diamond, true, 4, 0.5).unwrap();
        assert_eq!(mid[0], (2.5, -2.5));
        assert_eq!(mid[1], (12.5, 2.5));
        let at0 = morph_paths9(&square, &diamond, true, 4, 0.0).unwrap();
        assert_eq!(at0, square);
        let at1 = morph_paths9(&square, &diamond, true, 4, 1.0).unwrap();
        assert_eq!(at1, diamond);
        // Open path resampling keeps endpoints.
        let line = vec![(0.0, 0.0), (30.0, 0.0)];
        let resampled = resample_polyline9(&line, false, 4).unwrap();
        assert_eq!(
            resampled,
            vec![(0.0, 0.0), (10.0, 0.0), (20.0, 0.0), (30.0, 0.0)]
        );
        assert!(morph_paths9(&square, &diamond, true, 4, 1.5).is_err());
        assert!(resample_polyline9(&square, true, 1).is_err());
        assert!(point_at_fraction9(&square, true, -0.1).is_err());
    }

    #[test]
    fn contents_geometry9() {
        let bounds = CGRect::new(0.0, 0.0, 200.0, 100.0);
        let contents = CGSize::new(50.0, 50.0);
        let fit = contents_draw_rect9(bounds, contents, ContentsGravity9::ResizeAspect).unwrap();
        assert_eq!(fit, CGRect::new(50.0, 0.0, 100.0, 100.0));
        let fill =
            contents_draw_rect9(bounds, contents, ContentsGravity9::ResizeAspectFill).unwrap();
        assert_eq!(fill, CGRect::new(0.0, -50.0, 200.0, 200.0));
        let center = contents_draw_rect9(bounds, contents, ContentsGravity9::Center).unwrap();
        assert_eq!(center, CGRect::new(75.0, 25.0, 50.0, 50.0));
        let top = contents_draw_rect9(bounds, contents, ContentsGravity9::Top).unwrap();
        assert_eq!(top, CGRect::new(75.0, 50.0, 50.0, 50.0));
        let bottom_left =
            contents_draw_rect9(bounds, contents, ContentsGravity9::BottomLeft).unwrap();
        assert_eq!(bottom_left, CGRect::new(0.0, 0.0, 50.0, 50.0));
        let resize = contents_draw_rect9(bounds, contents, ContentsGravity9::Resize).unwrap();
        assert_eq!(resize, bounds);
        assert!(contents_draw_rect9(bounds, CGSize::new(0.0, 10.0), ContentsGravity9::Center)
            .is_err());
    }

    #[test]
    fn contents_slicing9() {
        let bounds = CGRect::new(0.0, 0.0, 200.0, 100.0);
        let contents = CGSize::new(100.0, 100.0);
        // Center quarter of the contents stretches.
        let center = CGRect::new(0.25, 0.25, 0.5, 0.5);
        let (source, dest) = slice_rects9(bounds, contents, center).unwrap();
        // Bottom-left corner keeps its 25x25 size.
        assert_eq!(source[0], CGRect::new(0.0, 0.0, 25.0, 25.0));
        assert_eq!(dest[0], CGRect::new(0.0, 0.0, 25.0, 25.0));
        // Center: 50x50 source -> 150x50 dest.
        assert_eq!(source[4], CGRect::new(25.0, 25.0, 50.0, 50.0));
        assert_eq!(dest[4], CGRect::new(25.0, 25.0, 150.0, 50.0));
        // Top-right corner anchored at the far edges.
        assert_eq!(source[8], CGRect::new(75.0, 75.0, 25.0, 25.0));
        assert_eq!(dest[8], CGRect::new(175.0, 75.0, 25.0, 25.0));
        // Dest rects tile the bounds exactly.
        let area: f32 = dest.iter().map(|r| r.size.width * r.size.height).sum();
        assert_eq!(area, 200.0 * 100.0);
        // Invalid centers refused.
        assert!(slice_rects9(bounds, contents, CGRect::new(0.9, 0.0, 0.5, 0.5)).is_err());
        assert!(slice_rects9(bounds, contents, CGRect::new(0.0, 0.0, 0.0, 0.5)).is_err());
        // Bounds smaller than the fixed edges refused.
        let tiny = CGRect::new(0.0, 0.0, 40.0, 100.0);
        assert!(slice_rects9(tiny, contents, center).is_err());
    }
}
