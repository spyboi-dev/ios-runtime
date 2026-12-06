//! Round 17: PDF optional content groups, gradient mesh
//! shading, glyph outline extraction, and color space
//! conversion.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round17Error {
    OptionalContent(String),
    Mesh(String),
    Glyph(String),
    Color(String),
}

impl fmt::Display for Round17Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round17Error::OptionalContent(m) => write!(f, "optional content: {m}"),
            Round17Error::Mesh(m) => write!(f, "mesh shading: {m}"),
            Round17Error::Glyph(m) => write!(f, "glyph outline: {m}"),
            Round17Error::Color(m) => write!(f, "color space: {m}"),
        }
    }
}

impl std::error::Error for Round17Error {}

pub type Round17Result<T> = Result<T, Round17Error>;

fn err_oc(msg: &str) -> Round17Error {
    Round17Error::OptionalContent(msg.to_string())
}
fn err_mesh(msg: &str) -> Round17Error {
    Round17Error::Mesh(msg.to_string())
}
fn err_glyph(msg: &str) -> Round17Error {
    Round17Error::Glyph(msg.to_string())
}
fn err_color(msg: &str) -> Round17Error {
    Round17Error::Color(msg.to_string())
}

fn clamp01(v: f64) -> f64 {
    v.clamp(0.0, 1.0)
}

// ---------------------------------------------------------------------
// PDF optional content groups (ISO 32000-2 section 8.11)

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OcUsage17 {
    View,
    Print,
    Export,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OptionalContentGroup17 {
    pub id: String,
    pub name: String,
    pub default_on: bool,
    pub usage: Vec<OcUsage17>,
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum VisibilityExpr17 {
    Group(String),
    And(Vec<VisibilityExpr17>),
    Or(Vec<VisibilityExpr17>),
    Not(Box<VisibilityExpr17>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcMembership17 {
    pub groups: Vec<String>,
    pub expression: Option<VisibilityExpr17>,
}

#[derive(Debug, Clone, Default)]
pub struct OcConfiguration17 {
    groups: BTreeMap<String, OptionalContentGroup17>,
    order: Vec<String>,
    overrides: BTreeMap<String, bool>,
}

impl OcConfiguration17 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_group17(&mut self, group: OptionalContentGroup17) -> Round17Result<()> {
        if group.id.is_empty() {
            return Err(err_oc("group id must not be empty"));
        }
        if self.groups.contains_key(&group.id) {
            return Err(err_oc("duplicate group id"));
        }
        let id = group.id.clone();
        self.order.push(id.clone());
        self.groups.insert(id, group);
        Ok(())
    }

    pub fn set_state17(&mut self, id: &str, on: bool) -> Round17Result<()> {
        let group = self
            .groups
            .get(id)
            .ok_or_else(|| err_oc("unknown group"))?;
        if group.locked {
            return Err(err_oc("group is locked"));
        }
        self.overrides.insert(id.to_string(), on);
        Ok(())
    }

    pub fn group_on17(&self, id: &str) -> Round17Result<bool> {
        let group = self
            .groups
            .get(id)
            .ok_or_else(|| err_oc("unknown group"))?;
        Ok(self.overrides.get(id).copied().unwrap_or(group.default_on))
    }

    pub fn eval_expression17(&self, expr: &VisibilityExpr17) -> Round17Result<bool> {
        match expr {
            VisibilityExpr17::Group(id) => self.group_on17(id),
            VisibilityExpr17::And(parts) => {
                if parts.is_empty() {
                    return Err(err_oc("empty And expression"));
                }
                for part in parts {
                    if !self.eval_expression17(part)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            VisibilityExpr17::Or(parts) => {
                if parts.is_empty() {
                    return Err(err_oc("empty Or expression"));
                }
                for part in parts {
                    if self.eval_expression17(part)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            VisibilityExpr17::Not(inner) => Ok(!self.eval_expression17(inner)?),
        }
    }

    pub fn membership_visible17(&self, membership: &OcMembership17) -> Round17Result<bool> {
        if let Some(expr) = &membership.expression {
            return self.eval_expression17(expr);
        }
        if membership.groups.is_empty() {
            return Ok(true);
        }
        for id in &membership.groups {
            if self.group_on17(id)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn visible_for_usage17(&self, usage: OcUsage17) -> Vec<String> {
        self.order
            .iter()
            .filter(|id| {
                let group = &self.groups[*id];
                group.usage.contains(&usage)
                    && self.overrides.get(*id).copied().unwrap_or(group.default_on)
            })
            .cloned()
            .collect()
    }

    pub fn render_layers17(
        &self,
        layers: &[(String, OcMembership17)],
    ) -> Round17Result<Vec<String>> {
        let mut visible = Vec::new();
        for (name, membership) in layers {
            if self.membership_visible17(membership)? {
                visible.push(name.clone());
            }
        }
        Ok(visible)
    }

    pub fn group_ids17(&self) -> Vec<String> {
        self.order.clone()
    }
}

// ---------------------------------------------------------------------
// Gradient mesh shading (PDF shading types 6 and 7)

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshPoint17 {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshColor17 {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

fn cubic_bernstein17(t: f64) -> [f64; 4] {
    let u = 1.0 - t;
    [
        u * u * u,
        3.0 * u * u * t,
        3.0 * u * t * t,
        t * t * t,
    ]
}

#[derive(Debug, Clone, PartialEq)]
pub struct TensorPatch17 {
    pub points: [[MeshPoint17; 4]; 4],
    pub colors: [MeshColor17; 4],
}

impl TensorPatch17 {
    pub fn validate17(&self) -> Round17Result<()> {
        for row in &self.points {
            for p in row {
                if !p.x.is_finite() || !p.y.is_finite() {
                    return Err(err_mesh("patch point is not finite"));
                }
            }
        }
        for c in &self.colors {
            if ![c.r, c.g, c.b].iter().all(|v| v.is_finite()) {
                return Err(err_mesh("patch color is not finite"));
            }
        }
        Ok(())
    }

    pub fn point_at17(&self, u: f64, v: f64) -> Round17Result<MeshPoint17> {
        if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
            return Err(err_mesh("patch parameters outside 0..=1"));
        }
        let bu = cubic_bernstein17(u);
        let bv = cubic_bernstein17(v);
        let mut x = 0.0;
        let mut y = 0.0;
        for (i, row) in self.points.iter().enumerate() {
            for (j, p) in row.iter().enumerate() {
                let w = bv[i] * bu[j];
                x += w * p.x;
                y += w * p.y;
            }
        }
        Ok(MeshPoint17 { x, y })
    }

    pub fn color_at17(&self, u: f64, v: f64) -> Round17Result<MeshColor17> {
        if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
            return Err(err_mesh("patch parameters outside 0..=1"));
        }
        let top = lerp_color17(self.colors[0], self.colors[1], u);
        let bottom = lerp_color17(self.colors[3], self.colors[2], u);
        Ok(lerp_color17(top, bottom, v))
    }

    pub fn rasterize17(&self, width: usize, height: usize) -> Round17Result<Vec<MeshColor17>> {
        if width == 0 || height == 0 {
            return Err(err_mesh("raster size must be nonzero"));
        }
        self.validate17()?;
        let mut pixels = Vec::with_capacity(width * height);
        for row in 0..height {
            let v = if height == 1 {
                0.5
            } else {
                row as f64 / (height - 1) as f64
            };
            for col in 0..width {
                let u = if width == 1 {
                    0.5
                } else {
                    col as f64 / (width - 1) as f64
                };
                pixels.push(self.color_at17(u, v)?);
            }
        }
        Ok(pixels)
    }

    pub fn bounds17(&self) -> (MeshPoint17, MeshPoint17) {
        let mut min = MeshPoint17 {
            x: f64::INFINITY,
            y: f64::INFINITY,
        };
        let mut max = MeshPoint17 {
            x: f64::NEG_INFINITY,
            y: f64::NEG_INFINITY,
        };
        for row in &self.points {
            for p in row {
                min.x = min.x.min(p.x);
                min.y = min.y.min(p.y);
                max.x = max.x.max(p.x);
                max.y = max.y.max(p.y);
            }
        }
        (min, max)
    }
}

fn lerp_color17(a: MeshColor17, b: MeshColor17, t: f64) -> MeshColor17 {
    MeshColor17 {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MeshShading17 {
    pub patches: Vec<TensorPatch17>,
}

impl MeshShading17 {
    pub fn validate17(&self) -> Round17Result<()> {
        if self.patches.is_empty() {
            return Err(err_mesh("mesh has no patches"));
        }
        for patch in &self.patches {
            patch.validate17()?;
        }
        for pair in self.patches.windows(2) {
            let left_edge = [
                pair[0].points[0][3],
                pair[0].points[1][3],
                pair[0].points[2][3],
                pair[0].points[3][3],
            ];
            let right_edge = [
                pair[1].points[0][0],
                pair[1].points[1][0],
                pair[1].points[2][0],
                pair[1].points[3][0],
            ];
            if left_edge != right_edge {
                return Err(err_mesh("adjacent patches do not share an edge"));
            }
        }
        Ok(())
    }

    pub fn sample17(&self, patch: usize, u: f64, v: f64) -> Round17Result<MeshColor17> {
        self.validate17()?;
        let patch = self
            .patches
            .get(patch)
            .ok_or_else(|| err_mesh("patch index out of range"))?;
        patch.color_at17(u, v)
    }
}

// ---------------------------------------------------------------------
// Glyph outline extraction (quadratic outlines, TrueType style)

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GlyphSegment17 {
    MoveTo(MeshPoint17),
    LineTo(MeshPoint17),
    QuadTo(MeshPoint17, MeshPoint17),
    Close,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GlyphOutline17 {
    pub segments: Vec<GlyphSegment17>,
    pub advance: f64,
    pub units_per_em: f64,
}

fn quad_at17(p0: MeshPoint17, p1: MeshPoint17, p2: MeshPoint17, t: f64) -> MeshPoint17 {
    let u = 1.0 - t;
    MeshPoint17 {
        x: u * u * p0.x + 2.0 * u * t * p1.x + t * t * p2.x,
        y: u * u * p0.y + 2.0 * u * t * p1.y + t * t * p2.y,
    }
}

fn dist17(a: MeshPoint17, b: MeshPoint17) -> f64 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt()
}

impl GlyphOutline17 {
    pub fn validate17(&self) -> Round17Result<()> {
        if self.units_per_em <= 0.0 {
            return Err(err_glyph("units per em must be positive"));
        }
        if self.advance < 0.0 {
            return Err(err_glyph("advance must not be negative"));
        }
        let mut open = false;
        let mut any = false;
        for segment in &self.segments {
            match segment {
                GlyphSegment17::MoveTo(p) => {
                    if open {
                        return Err(err_glyph("move inside open contour"));
                    }
                    if !p.x.is_finite() || !p.y.is_finite() {
                        return Err(err_glyph("point is not finite"));
                    }
                    open = true;
                    any = true;
                }
                GlyphSegment17::LineTo(p) | GlyphSegment17::QuadTo(p, _) => {
                    if !open {
                        return Err(err_glyph("draw outside contour"));
                    }
                    if !p.x.is_finite() || !p.y.is_finite() {
                        return Err(err_glyph("point is not finite"));
                    }
                }
                GlyphSegment17::Close => {
                    if !open {
                        return Err(err_glyph("close without contour"));
                    }
                    open = false;
                }
            }
        }
        if open {
            return Err(err_glyph("contour left open"));
        }
        if !any {
            return Err(err_glyph("glyph has no contours"));
        }
        Ok(())
    }

    pub fn flatten17(&self, tolerance: f64) -> Round17Result<Vec<Vec<MeshPoint17>>> {
        if tolerance <= 0.0 {
            return Err(err_glyph("tolerance must be positive"));
        }
        self.validate17()?;
        let mut contours: Vec<Vec<MeshPoint17>> = Vec::new();
        let mut current: Vec<MeshPoint17> = Vec::new();
        let mut cursor = MeshPoint17 { x: 0.0, y: 0.0 };
        let mut start = cursor;
        for segment in &self.segments {
            match *segment {
                GlyphSegment17::MoveTo(p) => {
                    start = p;
                    cursor = p;
                    current = vec![p];
                }
                GlyphSegment17::LineTo(p) => {
                    current.push(p);
                    cursor = p;
                }
                GlyphSegment17::QuadTo(control, end) => {
                    flatten_quad17(cursor, control, end, tolerance, 0, &mut current);
                    cursor = end;
                }
                GlyphSegment17::Close => {
                    if current.last() != Some(&start) {
                        current.push(start);
                    }
                    contours.push(std::mem::take(&mut current));
                }
            }
        }
        Ok(contours)
    }

    pub fn bounds17(&self) -> Round17Result<(MeshPoint17, MeshPoint17)> {
        let contours = self.flatten17(0.25)?;
        let mut min = MeshPoint17 {
            x: f64::INFINITY,
            y: f64::INFINITY,
        };
        let mut max = MeshPoint17 {
            x: f64::NEG_INFINITY,
            y: f64::NEG_INFINITY,
        };
        for contour in &contours {
            for p in contour {
                min.x = min.x.min(p.x);
                min.y = min.y.min(p.y);
                max.x = max.x.max(p.x);
                max.y = max.y.max(p.y);
            }
        }
        Ok((min, max))
    }

    pub fn signed_area17(&self) -> Round17Result<f64> {
        let contours = self.flatten17(0.25)?;
        let mut total = 0.0;
        for contour in &contours {
            let mut area = 0.0;
            for pair in contour.windows(2) {
                area += pair[0].x * pair[1].y - pair[1].x * pair[0].y;
            }
            total += area / 2.0;
        }
        Ok(total)
    }

    pub fn contains17(&self, point: MeshPoint17) -> Round17Result<bool> {
        let contours = self.flatten17(0.25)?;
        let mut winding: i32 = 0;
        for contour in &contours {
            for pair in contour.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                if a.y <= point.y {
                    if b.y > point.y && is_left17(a, b, point) > 0.0 {
                        winding += 1;
                    }
                } else if b.y <= point.y && is_left17(a, b, point) < 0.0 {
                    winding -= 1;
                }
            }
        }
        Ok(winding != 0)
    }

    pub fn scaled_advance17(&self, font_size: f64) -> Round17Result<f64> {
        if font_size < 0.0 {
            return Err(err_glyph("font size must not be negative"));
        }
        self.validate17()?;
        Ok(self.advance * font_size / self.units_per_em)
    }
}

fn is_left17(a: MeshPoint17, b: MeshPoint17, p: MeshPoint17) -> f64 {
    (b.x - a.x) * (p.y - a.y) - (p.x - a.x) * (b.y - a.y)
}

fn flatten_quad17(
    p0: MeshPoint17,
    p1: MeshPoint17,
    p2: MeshPoint17,
    tolerance: f64,
    depth: usize,
    out: &mut Vec<MeshPoint17>,
) {
    let mid = quad_at17(p0, p1, p2, 0.5);
    let chord_mid = MeshPoint17 {
        x: (p0.x + p2.x) / 2.0,
        y: (p0.y + p2.y) / 2.0,
    };
    if depth >= 16 || dist17(mid, chord_mid) <= tolerance {
        out.push(p2);
        return;
    }
    let left_control = MeshPoint17 {
        x: (p0.x + p1.x) / 2.0,
        y: (p0.y + p1.y) / 2.0,
    };
    let right_control = MeshPoint17 {
        x: (p1.x + p2.x) / 2.0,
        y: (p1.y + p2.y) / 2.0,
    };
    flatten_quad17(p0, left_control, mid, tolerance, depth + 1, out);
    flatten_quad17(mid, right_control, p2, tolerance, depth + 1, out);
}

// ---------------------------------------------------------------------
// Color space conversion

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgb17 {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Xyz17 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lab17 {
    pub l: f64,
    pub a: f64,
    pub b: f64,
}

pub fn srgb_to_linear17(v: f64) -> f64 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

pub fn linear_to_srgb17(v: f64) -> f64 {
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

pub fn srgb_to_xyz17(rgb: Rgb17) -> Xyz17 {
    let r = srgb_to_linear17(rgb.r);
    let g = srgb_to_linear17(rgb.g);
    let b = srgb_to_linear17(rgb.b);
    Xyz17 {
        x: 0.4124 * r + 0.3576 * g + 0.1805 * b,
        y: 0.2126 * r + 0.7152 * g + 0.0722 * b,
        z: 0.0193 * r + 0.1192 * g + 0.9505 * b,
    }
}

pub fn xyz_to_srgb17(xyz: Xyz17) -> Rgb17 {
    let r = 3.2406 * xyz.x - 1.5372 * xyz.y - 0.4986 * xyz.z;
    let g = -0.9689 * xyz.x + 1.8758 * xyz.y + 0.0415 * xyz.z;
    let b = 0.0557 * xyz.x - 0.2040 * xyz.y + 1.0570 * xyz.z;
    Rgb17 {
        r: linear_to_srgb17(r),
        g: linear_to_srgb17(g),
        b: linear_to_srgb17(b),
    }
}

const D65: Xyz17 = Xyz17 {
    x: 0.95047,
    y: 1.0,
    z: 1.08883,
};

fn lab_f17(t: f64) -> f64 {
    if t > 0.008_856 {
        t.cbrt()
    } else {
        7.787 * t + 16.0 / 116.0
    }
}

fn lab_f_inv17(t: f64) -> f64 {
    if t > 0.206_893 {
        t * t * t
    } else {
        (t - 16.0 / 116.0) / 7.787
    }
}

pub fn xyz_to_lab17(xyz: Xyz17) -> Lab17 {
    let fx = lab_f17(xyz.x / D65.x);
    let fy = lab_f17(xyz.y / D65.y);
    let fz = lab_f17(xyz.z / D65.z);
    Lab17 {
        l: 116.0 * fy - 16.0,
        a: 500.0 * (fx - fy),
        b: 200.0 * (fy - fz),
    }
}

pub fn lab_to_xyz17(lab: Lab17) -> Xyz17 {
    let fy = (lab.l + 16.0) / 116.0;
    let fx = fy + lab.a / 500.0;
    let fz = fy - lab.b / 200.0;
    Xyz17 {
        x: D65.x * lab_f_inv17(fx),
        y: D65.y * lab_f_inv17(fy),
        z: D65.z * lab_f_inv17(fz),
    }
}

pub fn srgb_to_lab17(rgb: Rgb17) -> Lab17 {
    xyz_to_lab17(srgb_to_xyz17(rgb))
}

pub fn lab_to_srgb17(lab: Lab17) -> Rgb17 {
    xyz_to_srgb17(lab_to_xyz17(lab))
}

pub fn in_srgb_gamut17(rgb: Rgb17) -> bool {
    [rgb.r, rgb.g, rgb.b]
        .iter()
        .all(|v| (0.0..=1.0).contains(v))
}

pub fn clamp_to_gamut17(rgb: Rgb17) -> Rgb17 {
    Rgb17 {
        r: clamp01(rgb.r),
        g: clamp01(rgb.g),
        b: clamp01(rgb.b),
    }
}

pub fn delta_e_76_17(a: Lab17, b: Lab17) -> f64 {
    ((a.l - b.l).powi(2) + (a.a - b.a).powi(2) + (a.b - b.b).powi(2)).sqrt()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WhitePoint17 {
    pub xyz: Xyz17,
}

pub fn bradford_adapt17(xyz: Xyz17, source: WhitePoint17, dest: WhitePoint17) -> Xyz17 {
    let src_cone = xyz_to_cone17(source.xyz);
    let dst_cone = xyz_to_cone17(dest.xyz);
    let cone = xyz_to_cone17(xyz);
    let adapted = [
        cone[0] * dst_cone[0] / src_cone[0],
        cone[1] * dst_cone[1] / src_cone[1],
        cone[2] * dst_cone[2] / src_cone[2],
    ];
    cone_to_xyz17(adapted)
}

fn xyz_to_cone17(xyz: Xyz17) -> [f64; 3] {
    [
        0.8951 * xyz.x + 0.2664 * xyz.y - 0.1614 * xyz.z,
        -0.7502 * xyz.x + 1.7135 * xyz.y + 0.0367 * xyz.z,
        0.0389 * xyz.x - 0.0685 * xyz.y + 1.0296 * xyz.z,
    ]
}

fn cone_to_xyz17(cone: [f64; 3]) -> Xyz17 {
    Xyz17 {
        x: 0.9869929 * cone[0] - 0.1470543 * cone[1] + 0.1599627 * cone[2],
        y: 0.4323053 * cone[0] + 0.5183603 * cone[1] + 0.0492912 * cone[2],
        z: -0.0085287 * cone[0] + 0.0400428 * cone[1] + 0.9684867 * cone[2],
    }
}

pub fn convert_rgb_checked17(rgb: Rgb17) -> Round17Result<Lab17> {
    if ![rgb.r, rgb.g, rgb.b].iter().all(|v| v.is_finite()) {
        return Err(err_color("rgb component is not finite"));
    }
    Ok(srgb_to_lab17(clamp_to_gamut17(rgb)))
}

pub fn distinct_colors17(colors: &[Rgb17]) -> BTreeSet<(i64, i64, i64)> {
    colors
        .iter()
        .map(|c| {
            (
                (c.r * 255.0).round() as i64,
                (c.g * 255.0).round() as i64,
                (c.b * 255.0).round() as i64,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(id: &str, on: bool) -> OptionalContentGroup17 {
        OptionalContentGroup17 {
            id: id.into(),
            name: id.into(),
            default_on: on,
            usage: vec![OcUsage17::View, OcUsage17::Print],
            locked: false,
        }
    }

    fn config() -> OcConfiguration17 {
        let mut cfg = OcConfiguration17::new();
        cfg.add_group17(group("annotations", true)).unwrap();
        cfg.add_group17(group("watermark", false)).unwrap();
        cfg.add_group17(group("form", true)).unwrap();
        cfg
    }

    #[test]
    fn oc_defaults_and_overrides() {
        let mut cfg = config();
        assert!(cfg.group_on17("annotations").unwrap());
        assert!(!cfg.group_on17("watermark").unwrap());
        cfg.set_state17("watermark", true).unwrap();
        assert!(cfg.group_on17("watermark").unwrap());
        assert!(cfg.group_on17("nope").is_err());
    }

    #[test]
    fn oc_locked_group_refuses_state_change() {
        let mut cfg = OcConfiguration17::new();
        let mut locked = group("base", true);
        locked.locked = true;
        cfg.add_group17(locked).unwrap();
        assert!(cfg.set_state17("base", false).is_err());
        assert!(cfg.group_on17("base").unwrap());
    }

    #[test]
    fn oc_visibility_expressions() {
        let cfg = config();
        let expr = VisibilityExpr17::And(vec![
            VisibilityExpr17::Group("annotations".into()),
            VisibilityExpr17::Not(Box::new(VisibilityExpr17::Group("watermark".into()))),
        ]);
        assert!(cfg.eval_expression17(&expr).unwrap());
        let expr = VisibilityExpr17::Or(vec![
            VisibilityExpr17::Group("watermark".into()),
            VisibilityExpr17::Group("form".into()),
        ]);
        assert!(cfg.eval_expression17(&expr).unwrap());
        assert!(cfg
            .eval_expression17(&VisibilityExpr17::And(vec![]))
            .is_err());
    }

    #[test]
    fn oc_membership_and_rendering() {
        let mut cfg = config();
        let layers = vec![
            (
                "notes".to_string(),
                OcMembership17 {
                    groups: vec!["annotations".into()],
                    expression: None,
                },
            ),
            (
                "stamp".to_string(),
                OcMembership17 {
                    groups: vec!["watermark".into()],
                    expression: None,
                },
            ),
            (
                "always".to_string(),
                OcMembership17 {
                    groups: vec![],
                    expression: None,
                },
            ),
        ];
        assert_eq!(cfg.render_layers17(&layers).unwrap(), ["notes", "always"]);
        cfg.set_state17("watermark", true).unwrap();
        assert_eq!(
            cfg.render_layers17(&layers).unwrap(),
            ["notes", "stamp", "always"]
        );
        assert_eq!(
            cfg.visible_for_usage17(OcUsage17::Print),
            ["annotations", "watermark", "form"]
        );
        assert!(cfg.visible_for_usage17(OcUsage17::Export).is_empty());
    }

    fn flat_patch() -> TensorPatch17 {
        let mut points = [[MeshPoint17 { x: 0.0, y: 0.0 }; 4]; 4];
        for (i, row) in points.iter_mut().enumerate() {
            for (j, p) in row.iter_mut().enumerate() {
                *p = MeshPoint17 {
                    x: j as f64 * 10.0,
                    y: i as f64 * 10.0,
                };
            }
        }
        TensorPatch17 {
            points,
            colors: [
                MeshColor17 { r: 1.0, g: 0.0, b: 0.0 },
                MeshColor17 { r: 0.0, g: 1.0, b: 0.0 },
                MeshColor17 { r: 0.0, g: 0.0, b: 1.0 },
                MeshColor17 { r: 1.0, g: 1.0, b: 1.0 },
            ],
        }
    }

    #[test]
    fn mesh_point_interpolation() {
        let patch = flat_patch();
        let center = patch.point_at17(0.5, 0.5).unwrap();
        assert!((center.x - 15.0).abs() < 1e-9);
        assert!((center.y - 15.0).abs() < 1e-9);
        let corner = patch.point_at17(1.0, 1.0).unwrap();
        assert_eq!(corner, MeshPoint17 { x: 30.0, y: 30.0 });
        assert!(patch.point_at17(1.5, 0.0).is_err());
        let (min, max) = patch.bounds17();
        assert_eq!(min, MeshPoint17 { x: 0.0, y: 0.0 });
        assert_eq!(max, MeshPoint17 { x: 30.0, y: 30.0 });
    }

    #[test]
    fn mesh_color_interpolation_and_raster() {
        let patch = flat_patch();
        let tl = patch.color_at17(0.0, 0.0).unwrap();
        assert_eq!(tl, MeshColor17 { r: 1.0, g: 0.0, b: 0.0 });
        let mid = patch.color_at17(0.5, 0.5).unwrap();
        assert!((mid.r - 0.5).abs() < 1e-9);
        assert!((mid.g - 0.5).abs() < 1e-9);
        assert!((mid.b - 0.5).abs() < 1e-9);
        let pixels = patch.rasterize17(4, 4).unwrap();
        assert_eq!(pixels.len(), 16);
        assert_eq!(pixels[0], tl);
        assert!(patch.rasterize17(0, 4).is_err());
    }

    #[test]
    fn mesh_shared_edge_validation() {
        let first = flat_patch();
        let mut second = flat_patch();
        for row in second.points.iter_mut() {
            for p in row.iter_mut() {
                p.x += 30.0;
            }
        }
        let shading = MeshShading17 {
            patches: vec![first.clone(), second],
        };
        assert!(shading.validate17().is_ok());
        let mut broken = flat_patch();
        broken.points[1][0].y += 1.0;
        let shading = MeshShading17 {
            patches: vec![first, broken],
        };
        assert!(shading.validate17().is_err());
        assert!(MeshShading17 { patches: vec![] }.validate17().is_err());
    }

    fn square_glyph() -> GlyphOutline17 {
        GlyphOutline17 {
            segments: vec![
                GlyphSegment17::MoveTo(MeshPoint17 { x: 0.0, y: 0.0 }),
                GlyphSegment17::LineTo(MeshPoint17 { x: 100.0, y: 0.0 }),
                GlyphSegment17::LineTo(MeshPoint17 { x: 100.0, y: 100.0 }),
                GlyphSegment17::LineTo(MeshPoint17 { x: 0.0, y: 100.0 }),
                GlyphSegment17::Close,
            ],
            advance: 120.0,
            units_per_em: 1000.0,
        }
    }

    #[test]
    fn glyph_flatten_bounds_area() {
        let glyph = square_glyph();
        let contours = glyph.flatten17(0.5).unwrap();
        assert_eq!(contours.len(), 1);
        assert_eq!(contours[0].len(), 5);
        let (min, max) = glyph.bounds17().unwrap();
        assert_eq!(min, MeshPoint17 { x: 0.0, y: 0.0 });
        assert_eq!(max, MeshPoint17 { x: 100.0, y: 100.0 });
        assert!((glyph.signed_area17().unwrap() - 10_000.0).abs() < 1e-9);
        assert!((glyph.scaled_advance17(16.0).unwrap() - 1.92).abs() < 1e-9);
    }

    #[test]
    fn glyph_curve_flattening_and_containment() {
        let glyph = GlyphOutline17 {
            segments: vec![
                GlyphSegment17::MoveTo(MeshPoint17 { x: 0.0, y: 0.0 }),
                GlyphSegment17::QuadTo(
                    MeshPoint17 { x: 50.0, y: 100.0 },
                    MeshPoint17 { x: 100.0, y: 0.0 },
                ),
                GlyphSegment17::Close,
            ],
            advance: 100.0,
            units_per_em: 1000.0,
        };
        let contours = glyph.flatten17(0.5).unwrap();
        assert!(contours[0].len() > 4);
        assert!(glyph.contains17(MeshPoint17 { x: 50.0, y: 10.0 }).unwrap());
        assert!(!glyph.contains17(MeshPoint17 { x: 50.0, y: 90.0 }).unwrap());
        let (_, max) = glyph.bounds17().unwrap();
        assert!(max.y > 49.0 && max.y <= 50.0);
    }

    #[test]
    fn glyph_validation_refusals() {
        let mut glyph = square_glyph();
        glyph.segments.pop();
        assert!(glyph.validate17().is_err());
        let glyph = GlyphOutline17 {
            segments: vec![GlyphSegment17::LineTo(MeshPoint17 { x: 0.0, y: 0.0 })],
            advance: 0.0,
            units_per_em: 1000.0,
        };
        assert!(glyph.validate17().is_err());
        assert!(square_glyph().flatten17(0.0).is_err());
    }

    #[test]
    fn srgb_lab_round_trip() {
        let rgb = Rgb17 {
            r: 0.25,
            g: 0.5,
            b: 0.75,
        };
        let lab = srgb_to_lab17(rgb);
        let back = lab_to_srgb17(lab);
        assert!((back.r - rgb.r).abs() < 0.01);
        assert!((back.g - rgb.g).abs() < 0.01);
        assert!((back.b - rgb.b).abs() < 0.01);
        let white = srgb_to_lab17(Rgb17 { r: 1.0, g: 1.0, b: 1.0 });
        assert!((white.l - 100.0).abs() < 0.1);
        assert!(white.a.abs() < 0.1 && white.b.abs() < 0.1);
        let black = srgb_to_lab17(Rgb17 { r: 0.0, g: 0.0, b: 0.0 });
        assert!(black.l.abs() < 1e-9);
    }

    #[test]
    fn color_gamut_and_delta_e() {
        assert!(in_srgb_gamut17(Rgb17 { r: 0.5, g: 0.5, b: 0.5 }));
        assert!(!in_srgb_gamut17(Rgb17 { r: 1.2, g: 0.5, b: 0.5 }));
        let clamped = clamp_to_gamut17(Rgb17 { r: 1.2, g: -0.1, b: 0.5 });
        assert_eq!(clamped, Rgb17 { r: 1.0, g: 0.0, b: 0.5 });
        let a = Lab17 { l: 50.0, a: 0.0, b: 0.0 };
        let b = Lab17 { l: 53.0, a: 4.0, b: 0.0 };
        assert!((delta_e_76_17(a, b) - 5.0).abs() < 1e-9);
        assert!(convert_rgb_checked17(Rgb17 {
            r: f64::NAN,
            g: 0.0,
            b: 0.0
        })
        .is_err());
    }

    #[test]
    fn bradford_adaptation_moves_white() {
        let d50 = WhitePoint17 {
            xyz: Xyz17 {
                x: 0.96422,
                y: 1.0,
                z: 0.82521,
            },
        };
        let d65 = WhitePoint17 { xyz: D65 };
        let adapted = bradford_adapt17(d50.xyz, d50, d65);
        assert!((adapted.x - D65.x).abs() < 0.01);
        assert!((adapted.y - D65.y).abs() < 0.01);
        assert!((adapted.z - D65.z).abs() < 0.01);
        let same = bradford_adapt17(d65.xyz, d65, d65);
        assert!((same.x - D65.x).abs() < 0.01);
    }

    #[test]
    fn distinct_color_counting() {
        let colors = [
            Rgb17 { r: 1.0, g: 0.0, b: 0.0 },
            Rgb17 { r: 1.0, g: 0.0, b: 0.0 },
            Rgb17 { r: 0.0, g: 1.0, b: 0.0 },
        ];
        assert_eq!(distinct_colors17(&colors).len(), 2);
    }
}
