//! Round 12: layer mask compositing, transaction grouping
//! with completion blocks, animation speed ramping, and layer
//! border and shadow path geometry.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round12Error {
    InvalidMask(String),
    InvalidTransaction(String),
    InvalidSpeed(String),
    InvalidGeometry(String),
}

impl fmt::Display for Round12Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round12Error::InvalidMask(m) => write!(f, "invalid mask: {m}"),
            Round12Error::InvalidTransaction(m) => {
                write!(f, "invalid transaction: {m}")
            }
            Round12Error::InvalidSpeed(m) => write!(f, "invalid speed: {m}"),
            Round12Error::InvalidGeometry(m) => {
                write!(f, "invalid geometry: {m}")
            }
        }
    }
}

impl std::error::Error for Round12Error {}

pub type Round12Result<T> = Result<T, Round12Error>;

fn err_mask(msg: &str) -> Round12Error {
    Round12Error::InvalidMask(msg.to_string())
}

fn err_txn(msg: &str) -> Round12Error {
    Round12Error::InvalidTransaction(msg.to_string())
}

fn err_speed(msg: &str) -> Round12Error {
    Round12Error::InvalidSpeed(msg.to_string())
}

fn err_geom(msg: &str) -> Round12Error {
    Round12Error::InvalidGeometry(msg.to_string())
}

// ---------------------------------------------------------------------
// Layer mask compositing
// ---------------------------------------------------------------------

/// An alpha map over a rectangular grid, row-major, values in
/// 0..=1. A layer's contents and its mask are both alpha maps;
/// the mask's frame is positioned in the layer's coordinate
/// space by an origin offset.
#[derive(Debug, Clone, PartialEq)]
pub struct AlphaMap12 {
    pub width: usize,
    pub height: usize,
    pub alpha: Vec<f64>,
}

impl AlphaMap12 {
    pub fn new12(width: usize, height: usize, alpha: Vec<f64>) -> Round12Result<Self> {
        if width == 0 || height == 0 {
            return Err(err_mask("alpha map dimensions must be positive"));
        }
        if alpha.len() != width * height {
            return Err(err_mask("alpha map length does not match dimensions"));
        }
        if !alpha
            .iter()
            .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
        {
            return Err(err_mask("alpha value outside 0..=1"));
        }
        Ok(AlphaMap12 {
            width,
            height,
            alpha,
        })
    }

    pub fn solid12(width: usize, height: usize, value: f64) -> Round12Result<Self> {
        AlphaMap12::new12(width, height, vec![value; width * height])
    }

    pub fn at12(&self, x: usize, y: usize) -> f64 {
        if x >= self.width || y >= self.height {
            0.0
        } else {
            self.alpha[y * self.width + x]
        }
    }

    /// Total alpha mass (sum of all texels).
    pub fn mass12(&self) -> f64 {
        self.alpha.iter().sum()
    }
}

/// Composites a mask over layer contents: the result's alpha
/// at each texel is content alpha times mask alpha sampled at
/// the mask texel under that point. Points outside the mask's
/// frame are fully masked out (alpha 0), matching CALayer
/// mask semantics. The mask origin is in content texels and
/// may be negative.
pub fn composite_mask12(
    content: &AlphaMap12,
    mask: &AlphaMap12,
    mask_origin: (i64, i64),
) -> AlphaMap12 {
    let mut out = vec![0.0; content.width * content.height];
    for y in 0..content.height {
        for x in 0..content.width {
            let mx = x as i64 - mask_origin.0;
            let my = y as i64 - mask_origin.1;
            let m = if mx < 0 || my < 0 {
                0.0
            } else {
                mask.at12(mx as usize, my as usize)
            };
            out[y * content.width + x] = content.at12(x, y) * m;
        }
    }
    AlphaMap12 {
        width: content.width,
        height: content.height,
        alpha: out,
    }
}

/// Applies a chain of masks in order (a mask that is itself
/// masked): each mask composites over the running result.
pub fn apply_mask_chain12(
    content: &AlphaMap12,
    masks: &[(&AlphaMap12, (i64, i64))],
) -> AlphaMap12 {
    let mut cur = content.clone();
    for (mask, origin) in masks {
        cur = composite_mask12(&cur, mask, *origin);
    }
    cur
}

/// The bounding box of texels with alpha above `threshold`,
/// as (min_x, min_y, max_x, max_y) inclusive, or None when
/// nothing survives.
pub fn alpha_bounds12(map: &AlphaMap12, threshold: f64) -> Option<(usize, usize, usize, usize)> {
    let mut found: Option<(usize, usize, usize, usize)> = None;
    for y in 0..map.height {
        for x in 0..map.width {
            if map.at12(x, y) > threshold {
                found = Some(match found {
                    None => (x, y, x, y),
                    Some((x0, y0, x1, y1)) => {
                        (x0.min(x), y0.min(y), x1.max(x), y1.max(y))
                    }
                });
            }
        }
    }
    found
}

/// The fraction of the content's alpha mass that survives the
/// mask: masked mass over content mass. Empty content reads
/// as fully surviving (1.0) since nothing was lost.
pub fn mask_coverage12(content: &AlphaMap12, masked: &AlphaMap12) -> f64 {
    let total = content.mass12();
    if total <= 0.0 {
        return 1.0;
    }
    masked.mass12() / total
}

/// Counts texels whose alpha is at least `threshold`.
pub fn count_opaque12(map: &AlphaMap12, threshold: f64) -> usize {
    map.alpha.iter().filter(|&&v| v >= threshold).count()
}

// ---------------------------------------------------------------------
// Transaction grouping with completion blocks
// ---------------------------------------------------------------------

/// One open transaction: the animations added inside it (by
/// end time) and its completion block, if any.
#[derive(Debug, Clone, PartialEq)]
struct Txn12 {
    animations: Vec<f64>, // end times
    completion: Option<String>,
    disable_actions: bool,
}

/// A CATransaction-style stack. Transactions nest; a
/// completion block fires when every animation added to its
/// transaction (and nested transactions committed into it) has
/// finished, i.e. at the latest animation end time. Committing
/// an inner transaction folds its animations into the parent,
/// so the parent's completion waits for them too. Animations
/// added while actions are disabled apply immediately and do
/// not hold the completion.
#[derive(Debug, Clone, PartialEq)]
pub struct TransactionStack12 {
    stack: Vec<Txn12>,
    /// Completions waiting for their fire time: (time, name,
    /// sequence) in commit order.
    pending: Vec<(f64, String, u64)>,
    seq: u64,
    pub immediate_applied: u64,
}

impl TransactionStack12 {
    pub fn new12() -> Self {
        TransactionStack12 {
            stack: Vec::new(),
            pending: Vec::new(),
            seq: 0,
            immediate_applied: 0,
        }
    }

    pub fn depth12(&self) -> usize {
        self.stack.len()
    }

    pub fn begin12(&mut self) {
        self.stack.push(Txn12 {
            animations: Vec::new(),
            completion: None,
            disable_actions: false,
        });
    }

    /// Begins a transaction with actions disabled: animations
    /// added inside apply immediately.
    pub fn begin_disabled12(&mut self) {
        self.stack.push(Txn12 {
            animations: Vec::new(),
            completion: None,
            disable_actions: true,
        });
    }

    pub fn set_completion12(&mut self, name: &str) -> Round12Result<()> {
        let txn = self
            .stack
            .last_mut()
            .ok_or_else(|| err_txn("set completion with no open transaction"))?;
        txn.completion = Some(name.to_string());
        Ok(())
    }

    /// Adds an animation ending at `end_time` to the innermost
    /// transaction. With no open transaction the animation
    /// belongs to an implicit transaction that commits at once.
    pub fn add_animation12(&mut self, end_time: f64) -> Round12Result<()> {
        if !end_time.is_finite() {
            return Err(err_txn("animation end time must be finite"));
        }
        match self.stack.last_mut() {
            None => {
                self.immediate_applied += 1;
                Ok(())
            }
            Some(txn) => {
                if txn.disable_actions {
                    self.immediate_applied += 1;
                } else {
                    txn.animations.push(end_time);
                }
                Ok(())
            }
        }
    }

    /// Commits the innermost transaction at wall time `now`.
    /// Its animations fold into the parent; its completion is
    /// scheduled at the latest animation end (or `now` when it
    /// has none). Returns the scheduled fire time when a
    /// completion block exists.
    pub fn commit12(&mut self, now: f64) -> Round12Result<Option<f64>> {
        let txn = self
            .stack
            .pop()
            .ok_or_else(|| err_txn("commit with no open transaction"))?;
        let fire = txn
            .animations
            .iter()
            .fold(now, |acc, &t| acc.max(t));
        if let Some(parent) = self.stack.last_mut() {
            parent.animations.extend(txn.animations.iter().copied());
        }
        match txn.completion {
            Some(name) => {
                self.seq += 1;
                self.pending.push((fire, name, self.seq));
                Ok(Some(fire))
            }
            None => Ok(None),
        }
    }

    /// Flushes: commits every open transaction, innermost
    /// first, at wall time `now`.
    pub fn flush12(&mut self, now: f64) -> Round12Result<()> {
        while !self.stack.is_empty() {
            self.commit12(now)?;
        }
        Ok(())
    }

    /// Fires every completion scheduled at or before `now`,
    /// returning their names in fire order (earliest first,
    /// commit order breaking ties).
    pub fn fire_due12(&mut self, now: f64) -> Vec<String> {
        let mut due: Vec<(f64, String, u64)> = Vec::new();
        let mut keep: Vec<(f64, String, u64)> = Vec::new();
        for item in self.pending.drain(..) {
            if item.0 <= now {
                due.push(item);
            } else {
                keep.push(item);
            }
        }
        self.pending = keep;
        due.sort_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.2.cmp(&b.2))
        });
        due.into_iter().map(|(_, name, _)| name).collect()
    }

    pub fn pending_count12(&self) -> usize {
        self.pending.len()
    }
}

impl Default for TransactionStack12 {
    fn default() -> Self {
        Self::new12()
    }
}

// ---------------------------------------------------------------------
// Animation speed ramping
// ---------------------------------------------------------------------

/// A layer speed ramp: speed moves from `from` to `to` over
/// `duration` wall seconds starting at `begin`, following an
/// easing curve, then holds at `to`. Layer local time is the
/// integral of speed over wall time plus the layer's offset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpeedRamp12 {
    pub begin: f64,
    pub duration: f64,
    pub from: f64,
    pub to: f64,
    pub ease: Ease12,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ease12 {
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
}

impl Ease12 {
    pub fn apply12(&self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Ease12::Linear => t,
            Ease12::EaseIn => t * t,
            Ease12::EaseOut => 1.0 - (1.0 - t) * (1.0 - t),
            Ease12::EaseInOut => {
                if t < 0.5 {
                    2.0 * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powi(2) / 2.0
                }
            }
        }
    }

    /// Integral of the easing curve from 0 to t.
    pub fn integral12(&self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Ease12::Linear => t * t / 2.0,
            Ease12::EaseIn => t * t * t / 3.0,
            Ease12::EaseOut => t * t - t * t * t / 3.0,
            Ease12::EaseInOut => {
                if t < 0.5 {
                    2.0 * t * t * t / 3.0
                } else {
                    let u = -2.0 * t + 2.0;
                    t + u * u * u / 12.0 - 0.5
                }
            }
        }
    }
}

impl SpeedRamp12 {
    pub fn new12(
        begin: f64,
        duration: f64,
        from: f64,
        to: f64,
        ease: Ease12,
    ) -> Round12Result<Self> {
        if !begin.is_finite() || !duration.is_finite() || duration < 0.0 {
            return Err(err_speed("ramp begin/duration must be finite, duration >= 0"));
        }
        if !from.is_finite() || !to.is_finite() || from < 0.0 || to < 0.0 {
            return Err(err_speed("speeds must be finite and non-negative"));
        }
        Ok(SpeedRamp12 {
            begin,
            duration,
            from,
            to,
            ease,
        })
    }

    /// Instantaneous speed at wall time `wall`.
    pub fn speed_at12(&self, wall: f64) -> f64 {
        if wall <= self.begin {
            return self.from;
        }
        if self.duration == 0.0 || wall >= self.begin + self.duration {
            return self.to;
        }
        let t = (wall - self.begin) / self.duration;
        self.from + (self.to - self.from) * self.ease.apply12(t)
    }

    /// Layer time accumulated from the ramp's begin to `wall`:
    /// the integral of speed over that span. Before begin the
    /// layer runs at `from`; after the ramp it runs at `to`.
    pub fn layer_time12(&self, wall: f64) -> f64 {
        if wall <= self.begin {
            return self.from * wall;
        }
        let ramp_end = self.begin + self.duration;
        let pre = self.from * self.begin;
        if self.duration == 0.0 {
            return pre + self.to * (wall - self.begin);
        }
        if wall >= ramp_end {
            let ramp_area = self.duration
                * (self.from
                    + (self.to - self.from) * self.ease.integral12(1.0));
            return pre + ramp_area + self.to * (wall - ramp_end);
        }
        let t = (wall - self.begin) / self.duration;
        pre + self.duration
            * (self.from * t + (self.to - self.from) * self.ease.integral12(t))
    }

    /// Wall time at which the layer reaches `target` layer
    /// time, by bisection over the monotonic layer-time curve.
    /// Refused when the target is unreachable (final speed 0
    /// and target past the ramp's total).
    pub fn wall_time_for12(&self, target: f64) -> Round12Result<f64> {
        if !target.is_finite() {
            return Err(err_speed("target layer time must be finite"));
        }
        if self.to == 0.0 {
            let total = self.layer_time12(self.begin + self.duration);
            if target > total {
                return Err(err_speed("layer time unreachable: speed ends at 0"));
            }
        }
        let mut lo = self.begin.min(0.0);
        let mut hi = (self.begin + self.duration).max(1.0);
        while self.layer_time12(hi) < target {
            hi = hi * 2.0 + 1.0;
            if hi > 1e12 {
                return Err(err_speed("layer time unreachable"));
            }
        }
        for _ in 0..80 {
            let mid = (lo + hi) / 2.0;
            if self.layer_time12(mid) < target {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Ok((lo + hi) / 2.0)
    }
}

// ---------------------------------------------------------------------
// Border and shadow path geometry
// ---------------------------------------------------------------------

/// A rectangle in layer coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect12 {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect12 {
    pub fn new12(x: f64, y: f64, w: f64, h: f64) -> Round12Result<Self> {
        if ![x, y, w, h].iter().all(|v| v.is_finite()) || w < 0.0 || h < 0.0 {
            return Err(err_geom("rect must be finite with non-negative size"));
        }
        Ok(Rect12 { x, y, w, h })
    }

    pub fn inset12(&self, dx: f64, dy: f64) -> Rect12 {
        Rect12 {
            x: self.x + dx,
            y: self.y + dy,
            w: (self.w - 2.0 * dx).max(0.0),
            h: (self.h - 2.0 * dy).max(0.0),
        }
    }

    pub fn offset12(&self, dx: f64, dy: f64) -> Rect12 {
        Rect12 {
            x: self.x + dx,
            y: self.y + dy,
            w: self.w,
            h: self.h,
        }
    }

    pub fn union12(&self, other: Rect12) -> Rect12 {
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = (self.x + self.w).max(other.x + other.w);
        let y1 = (self.y + self.h).max(other.y + other.h);
        Rect12 {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }

    pub fn contains12(&self, px: f64, py: f64) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

/// Path segments for border and shadow outlines. Arcs are
/// quarter circles at rounded corners, described by center
/// and radius with start/end angles in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathSeg12 {
    Move(f64, f64),
    Line(f64, f64),
    Arc {
        cx: f64,
        cy: f64,
        r: f64,
        start_deg: f64,
        end_deg: f64,
    },
    Close,
}

fn clamp_radius12(rect: Rect12, radius: f64) -> f64 {
    radius.max(0.0).min(rect.w.min(rect.h) / 2.0)
}

/// The rounded-rect outline path for a rect and corner radius,
/// clockwise from the top edge. Angles use screen coordinates
/// (y down): 0 degrees points +x, 90 degrees points +y.
pub fn rounded_rect_path12(rect: Rect12, corner_radius: f64) -> Vec<PathSeg12> {
    let r = clamp_radius12(rect, corner_radius);
    let (x, y, w, h) = (rect.x, rect.y, rect.w, rect.h);
    if r <= 0.0 {
        return vec![
            PathSeg12::Move(x, y),
            PathSeg12::Line(x + w, y),
            PathSeg12::Line(x + w, y + h),
            PathSeg12::Line(x, y + h),
            PathSeg12::Close,
        ];
    }
    vec![
        PathSeg12::Move(x + r, y),
        PathSeg12::Line(x + w - r, y),
        PathSeg12::Arc {
            cx: x + w - r,
            cy: y + r,
            r,
            start_deg: -90.0,
            end_deg: 0.0,
        },
        PathSeg12::Line(x + w, y + h - r),
        PathSeg12::Arc {
            cx: x + w - r,
            cy: y + h - r,
            r,
            start_deg: 0.0,
            end_deg: 90.0,
        },
        PathSeg12::Line(x + r, y + h),
        PathSeg12::Arc {
            cx: x + r,
            cy: y + h - r,
            r,
            start_deg: 90.0,
            end_deg: 180.0,
        },
        PathSeg12::Line(x, y + r),
        PathSeg12::Arc {
            cx: x + r,
            cy: y + r,
            r,
            start_deg: 180.0,
            end_deg: 270.0,
        },
        PathSeg12::Close,
    ]
}

/// The border stroke path: the rounded rect inset by half the
/// border width (the stroke centers on the path), with the
/// corner radius reduced by the same inset.
pub fn border_path12(
    rect: Rect12,
    corner_radius: f64,
    border_width: f64,
) -> Round12Result<Vec<PathSeg12>> {
    if !border_width.is_finite() || border_width < 0.0 {
        return Err(err_geom("border width must be non-negative"));
    }
    if border_width > rect.w.min(rect.h) {
        return Err(err_geom("border width exceeds layer size"));
    }
    let half = border_width / 2.0;
    let inset = rect.inset12(half, half);
    let r = (clamp_radius12(rect, corner_radius) - half).max(0.0);
    Ok(rounded_rect_path12(inset, r))
}

/// The shadow outline: the layer's rounded rect translated by
/// the shadow offset and expanded by the shadow radius (the
/// blur spread), with corner radius grown by the same amount.
pub fn shadow_path12(
    rect: Rect12,
    corner_radius: f64,
    offset: (f64, f64),
    shadow_radius: f64,
) -> Round12Result<Vec<PathSeg12>> {
    if !shadow_radius.is_finite() || shadow_radius < 0.0 {
        return Err(err_geom("shadow radius must be non-negative"));
    }
    if !offset.0.is_finite() || !offset.1.is_finite() {
        return Err(err_geom("shadow offset must be finite"));
    }
    let moved = rect.offset12(offset.0, offset.1).inset12(-shadow_radius, -shadow_radius);
    let r = clamp_radius12(rect, corner_radius) + shadow_radius;
    Ok(rounded_rect_path12(moved, r))
}

/// Bounds covering both the layer and its shadow.
pub fn shadow_bounds12(
    rect: Rect12,
    offset: (f64, f64),
    shadow_radius: f64,
) -> Round12Result<Rect12> {
    if !shadow_radius.is_finite() || shadow_radius < 0.0 {
        return Err(err_geom("shadow radius must be non-negative"));
    }
    let shadow = rect
        .offset12(offset.0, offset.1)
        .inset12(-shadow_radius, -shadow_radius);
    Ok(rect.union12(shadow))
}

/// Approximate path length: lines by distance, arcs by
/// radius times swept angle.
pub fn path_length12(path: &[PathSeg12]) -> f64 {
    let mut total = 0.0;
    let mut cur = (0.0, 0.0);
    let mut start = (0.0, 0.0);
    for seg in path {
        match *seg {
            PathSeg12::Move(x, y) => {
                cur = (x, y);
                start = (x, y);
            }
            PathSeg12::Line(x, y) => {
                total += (x - cur.0).hypot(y - cur.1);
                cur = (x, y);
            }
            PathSeg12::Arc {
                cx,
                cy,
                r,
                start_deg,
                end_deg,
            } => {
                let sweep = (end_deg - start_deg).abs().to_radians();
                total += r * sweep;
                let end = end_deg.to_radians();
                cur = (cx + r * end.cos(), cy + r * end.sin());
            }
            PathSeg12::Close => {
                total += (start.0 - cur.0).hypot(start.1 - cur.1);
                cur = start;
            }
        }
    }
    total
}

/// Whether a point lies inside a rounded rect (the shape
/// border and shadow paths outline).
pub fn rounded_rect_contains12(rect: Rect12, corner_radius: f64, px: f64, py: f64) -> bool {
    if !rect.contains12(px, py) {
        return false;
    }
    let r = clamp_radius12(rect, corner_radius);
    if r <= 0.0 {
        return true;
    }
    let cx = if px < rect.x + r {
        rect.x + r
    } else if px > rect.x + rect.w - r {
        rect.x + rect.w - r
    } else {
        return true;
    };
    let cy = if py < rect.y + r {
        rect.y + r
    } else if py > rect.y + rect.h - r {
        rect.y + rect.h - r
    } else {
        return true;
    };
    (px - cx).hypot(py - cy) <= r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_composite_scales_and_clips() {
        let content = AlphaMap12::solid12(4, 4, 1.0).unwrap();
        let mask = AlphaMap12::new12(2, 2, vec![1.0, 0.5, 0.5, 0.0]).unwrap();
        let out = composite_mask12(&content, &mask, (1, 1));
        assert_eq!(out.at12(1, 1), 1.0);
        assert_eq!(out.at12(2, 1), 0.5);
        assert_eq!(out.at12(1, 2), 0.5);
        assert_eq!(out.at12(2, 2), 0.0);
        // Outside the mask frame everything is masked out.
        assert_eq!(out.at12(0, 0), 0.0);
        assert_eq!(out.at12(3, 3), 0.0);
        assert!((mask_coverage12(&content, &out) - 0.125).abs() < 1e-9);
        assert_eq!(count_opaque12(&out, 0.5), 3);
        assert_eq!(count_opaque12(&out, 1.0), 1);
    }

    #[test]
    fn mask_chain_and_bounds() {
        let content = AlphaMap12::solid12(6, 4, 0.8).unwrap();
        let m1 = AlphaMap12::solid12(4, 4, 0.5).unwrap();
        let m2 = AlphaMap12::solid12(2, 2, 1.0).unwrap();
        let out = apply_mask_chain12(&content, &[(&m1, (1, 0)), (&m2, (2, 1))]);
        // Only the 2x2 window of m2 survives, at 0.8 * 0.5 * 1.
        assert_eq!(alpha_bounds12(&out, 0.0), Some((2, 1, 3, 2)));
        assert!((out.at12(2, 1) - 0.4).abs() < 1e-9);
        assert_eq!(out.at12(1, 0), 0.0);
        assert_eq!(count_opaque12(&out, 0.4), 4);
        // A mask that kills everything leaves no bounds.
        let dead = AlphaMap12::solid12(6, 4, 0.0).unwrap();
        let out2 = composite_mask12(&content, &dead, (0, 0));
        assert_eq!(alpha_bounds12(&out2, 0.0), None);
        assert_eq!(mask_coverage12(&content, &out2), 0.0);
    }

    #[test]
    fn mask_validation_refusals() {
        assert!(AlphaMap12::new12(2, 2, vec![1.0]).is_err());
        assert!(AlphaMap12::new12(1, 1, vec![1.5]).is_err());
        assert!(AlphaMap12::new12(0, 1, vec![]).is_err());
        assert!(AlphaMap12::solid12(2, 2, -0.1).is_err());
    }

    #[test]
    fn transactions_fold_and_fire_in_order() {
        let mut tx = TransactionStack12::new12();
        tx.begin12();
        tx.set_completion12("outer").unwrap();
        tx.add_animation12(5.0).unwrap();
        tx.begin12();
        tx.set_completion12("inner").unwrap();
        tx.add_animation12(3.0).unwrap();
        assert_eq!(tx.depth12(), 2);
        let fire = tx.commit12(1.0).unwrap();
        assert_eq!(fire, Some(3.0));
        let fire = tx.commit12(1.0).unwrap();
        assert_eq!(fire, Some(5.0));
        assert_eq!(tx.pending_count12(), 2);
        assert!(tx.fire_due12(2.0).is_empty());
        assert_eq!(tx.fire_due12(3.0), vec!["inner".to_string()]);
        assert_eq!(tx.fire_due12(5.0), vec!["outer".to_string()]);
        assert_eq!(tx.pending_count12(), 0);
    }

    #[test]
    fn transaction_completion_waits_for_nested_animations() {
        let mut tx = TransactionStack12::new12();
        tx.begin12();
        tx.set_completion12("outer").unwrap();
        tx.begin12();
        tx.add_animation12(9.0).unwrap();
        tx.commit12(0.0).unwrap();
        // The inner animation folded into the outer transaction.
        let fire = tx.commit12(0.0).unwrap();
        assert_eq!(fire, Some(9.0));
        assert!(tx.fire_due12(8.0).is_empty());
        assert_eq!(tx.fire_due12(9.0), vec!["outer".to_string()]);
    }

    #[test]
    fn disabled_actions_apply_immediately() {
        let mut tx = TransactionStack12::new12();
        tx.begin_disabled12();
        tx.set_completion12("now").unwrap();
        tx.add_animation12(100.0).unwrap();
        assert_eq!(tx.immediate_applied, 1);
        let fire = tx.commit12(2.0).unwrap();
        assert_eq!(fire, Some(2.0));
        assert_eq!(tx.fire_due12(2.0), vec!["now".to_string()]);
        // No open transaction: animations are implicit.
        tx.add_animation12(50.0).unwrap();
        assert_eq!(tx.immediate_applied, 2);
        assert!(tx.commit12(0.0).is_err());
        assert!(tx.set_completion12("x").is_err());
    }

    #[test]
    fn flush_commits_everything_innermost_first() {
        let mut tx = TransactionStack12::new12();
        tx.begin12();
        tx.set_completion12("a").unwrap();
        tx.begin12();
        tx.set_completion12("b").unwrap();
        tx.add_animation12(4.0).unwrap();
        tx.flush12(1.0).unwrap();
        assert_eq!(tx.depth12(), 0);
        // Both fire at 4.0 (b's animation folded into a); commit
        // order breaks the tie: b committed first.
        assert_eq!(
            tx.fire_due12(4.0),
            vec!["b".to_string(), "a".to_string()]
        );
    }

    #[test]
    fn linear_speed_ramp_integrates() {
        let ramp = SpeedRamp12::new12(0.0, 2.0, 1.0, 3.0, Ease12::Linear).unwrap();
        assert_eq!(ramp.speed_at12(0.0), 1.0);
        assert_eq!(ramp.speed_at12(1.0), 2.0);
        assert_eq!(ramp.speed_at12(2.0), 3.0);
        assert_eq!(ramp.speed_at12(10.0), 3.0);
        assert!((ramp.layer_time12(2.0) - 4.0).abs() < 1e-9);
        assert!((ramp.layer_time12(4.0) - 10.0).abs() < 1e-9);
        let wall = ramp.wall_time_for12(10.0).unwrap();
        assert!((wall - 4.0).abs() < 1e-6);
        let wall = ramp.wall_time_for12(4.0).unwrap();
        assert!((wall - 2.0).abs() < 1e-6);
    }

    #[test]
    fn eased_ramps_and_unreachable_targets() {
        assert!((Ease12::EaseOut.integral12(1.0) - 2.0 / 3.0).abs() < 1e-9);
        assert!((Ease12::EaseInOut.integral12(1.0) - 0.5).abs() < 1e-9);
        assert!((Ease12::EaseInOut.integral12(0.5) - 1.0 / 12.0).abs() < 1e-9);
        assert!((Ease12::EaseIn.integral12(1.0) - 1.0 / 3.0).abs() < 1e-9);

        let ramp = SpeedRamp12::new12(0.0, 3.0, 0.0, 2.0, Ease12::EaseIn).unwrap();
        assert!((ramp.layer_time12(3.0) - 2.0).abs() < 1e-9);
        assert!((ramp.speed_at12(1.5) - 0.5).abs() < 1e-9);

        // Speed ramps to zero: layer time past the total is
        // unreachable.
        let stop = SpeedRamp12::new12(0.0, 2.0, 2.0, 0.0, Ease12::Linear).unwrap();
        assert!((stop.layer_time12(2.0) - 2.0).abs() < 1e-9);
        assert!(stop.wall_time_for12(3.0).is_err());
        assert!(stop.wall_time_for12(2.0).is_ok());

        assert!(SpeedRamp12::new12(0.0, -1.0, 1.0, 2.0, Ease12::Linear).is_err());
        assert!(SpeedRamp12::new12(0.0, 1.0, -1.0, 2.0, Ease12::Linear).is_err());
    }

    #[test]
    fn border_path_insets_by_half_width() {
        let rect = Rect12::new12(0.0, 0.0, 100.0, 50.0).unwrap();
        let path = border_path12(rect, 10.0, 4.0).unwrap();
        assert_eq!(path[0], PathSeg12::Move(10.0, 2.0));
        let len = path_length12(&path);
        let expected = 80.0 * 2.0 + 30.0 * 2.0 + 2.0 * std::f64::consts::PI * 8.0;
        assert!((len - expected).abs() < 0.01, "{len} vs {expected}");
        assert!(border_path12(rect, 10.0, 60.0).is_err());
        assert!(border_path12(rect, 10.0, -1.0).is_err());
        // Zero radius degenerates to a plain rect outline.
        let path = border_path12(rect, 0.0, 0.0).unwrap();
        assert!((path_length12(&path) - 300.0).abs() < 1e-9);
    }

    #[test]
    fn shadow_geometry_and_containment() {
        let rect = Rect12::new12(0.0, 0.0, 100.0, 50.0).unwrap();
        let bounds = shadow_bounds12(rect, (5.0, 10.0), 8.0).unwrap();
        assert_eq!(
            bounds,
            Rect12 {
                x: -3.0,
                y: 0.0,
                w: 116.0,
                h: 68.0
            }
        );
        let path = shadow_path12(rect, 10.0, (5.0, 10.0), 8.0).unwrap();
        assert_eq!(path[0], PathSeg12::Move(15.0, 2.0));

        assert!(rounded_rect_contains12(rect, 10.0, 50.0, 25.0));
        assert!(rounded_rect_contains12(rect, 10.0, 0.0, 25.0));
        assert!(!rounded_rect_contains12(rect, 10.0, 1.0, 1.0));
        assert!(!rounded_rect_contains12(rect, 10.0, 101.0, 25.0));
        assert!(rounded_rect_contains12(rect, 0.0, 1.0, 1.0));
        // Radius clamps to half the smaller side.
        assert!(rounded_rect_contains12(rect, 1000.0, 50.0, 25.0));
        assert!(!rounded_rect_contains12(rect, 1000.0, 2.0, 2.0));
    }
}
