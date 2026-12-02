//! Round 6 additions (Milestone 81): function-based shadings
//! (a CGFunction-style domain, range, and exponential or sampled
//! evaluation mapped along an axis), pattern-space transforms
//! (a tile sampled through an affine pattern matrix, the way
//! CGPattern's pattern space works), joined path stroking
//! (miter, bevel, and round joins with a miter limit, built as
//! real outline polygons and scan-filled), and matrix color
//! profiles (an ICC-style profile derived from primaries and a
//! white point, converting through XYZ with Bradford chromatic
//! adaptation between white points).

use crate::path::CGPath;
use crate::{CGAffineTransform, CGColor, CGContext, CGImage, CGPoint, CGRect};

#[derive(Debug, Clone, PartialEq)]
pub enum Round6Error {
    InvalidShading(String),
    InvalidPattern(String),
    InvalidStroke(String),
    InvalidProfile(String),
}

pub type Round6Result<T> = Result<T, Round6Error>;

// ---------- function-based shadings ----------

/// How a shading function evaluates its input. The exponential
/// form is the PDF Type 2 function: `C0 + t^N * (C1 - C0)` per
/// component. The sampled form linearly interpolates a table of
/// RGBA samples.
#[derive(Debug, Clone, PartialEq)]
pub enum ShadingFunction6 {
    Exponential { c0: [f32; 4], c1: [f32; 4], exponent: f32 },
    Sampled { table: Vec<[f32; 4]> },
}

impl ShadingFunction6 {
    /// Evaluate at `t` (already domain-mapped to 0..=1).
    pub fn evaluate(&self, t: f32) -> [f32; 4] {
        let t = t.clamp(0.0, 1.0);
        match self {
            ShadingFunction6::Exponential { c0, c1, exponent } => {
                let k = t.powf(*exponent);
                let mut out = [0.0f32; 4];
                for i in 0..4 {
                    out[i] = c0[i] + k * (c1[i] - c0[i]);
                }
                out
            }
            ShadingFunction6::Sampled { table } => {
                if table.len() == 1 {
                    return table[0];
                }
                let pos = t * (table.len() - 1) as f32;
                let i = (pos.floor() as usize).min(table.len() - 2);
                let frac = pos - i as f32;
                let mut out = [0.0f32; 4];
                for c in 0..4 {
                    out[c] = table[i][c] + frac * (table[i + 1][c] - table[i][c]);
                }
                out
            }
        }
    }
}

/// An axial shading whose color comes from a function over a
/// domain, clamped per component to a range. The axis parameter
/// is the projection of the point onto the axis; the domain maps
/// that parameter into the function's input, and `extend_start`/
/// `extend_end` decide whether colors continue past the axis
/// ends (the CGShading extend flags).
#[derive(Debug, Clone, PartialEq)]
pub struct FunctionShading6 {
    pub start: CGPoint,
    pub end: CGPoint,
    pub domain: (f32, f32),
    pub range: [(f32, f32); 4],
    pub function: ShadingFunction6,
    pub extend_start: bool,
    pub extend_end: bool,
}

impl FunctionShading6 {
    pub fn new(
        start: CGPoint,
        end: CGPoint,
        domain: (f32, f32),
        function: ShadingFunction6,
    ) -> Round6Result<Self> {
        if domain.1 <= domain.0 {
            return Err(Round6Error::InvalidShading(
                "domain must be increasing".to_string(),
            ));
        }
        if let ShadingFunction6::Sampled { table } = &function {
            if table.is_empty() {
                return Err(Round6Error::InvalidShading(
                    "sampled function needs at least one sample".to_string(),
                ));
            }
        }
        if let ShadingFunction6::Exponential { exponent, .. } = &function {
            if *exponent <= 0.0 {
                return Err(Round6Error::InvalidShading(
                    "exponent must be positive".to_string(),
                ));
            }
        }
        Ok(Self {
            start,
            end,
            domain,
            range: [(0.0, 1.0); 4],
            function,
            extend_start: true,
            extend_end: true,
        })
    }

    /// The axis parameter of a point: 0 at `start`, 1 at `end`.
    pub fn axis_parameter(&self, point: CGPoint) -> f32 {
        let ax = self.end.x - self.start.x;
        let ay = self.end.y - self.start.y;
        let len2 = ax * ax + ay * ay;
        if len2 == 0.0 {
            return 0.0;
        }
        ((point.x - self.start.x) * ax + (point.y - self.start.y) * ay) / len2
    }

    /// The color at a point, or `None` past an axis end whose
    /// extend flag is off.
    pub fn color_at(&self, point: CGPoint) -> Option<CGColor> {
        let t = self.axis_parameter(point);
        if t < 0.0 && !self.extend_start {
            return None;
        }
        if t > 1.0 && !self.extend_end {
            return None;
        }
        let t = t.clamp(0.0, 1.0);
        let input = self.domain.0 + t * (self.domain.1 - self.domain.0);
        // The function input is normalized over the domain.
        let normalized = (input - self.domain.0) / (self.domain.1 - self.domain.0);
        let raw = self.function.evaluate(normalized);
        let mut out = [0.0f32; 4];
        for i in 0..4 {
            out[i] = raw[i].clamp(self.range[i].0, self.range[i].1);
        }
        Some(CGColor::new(out[0], out[1], out[2], out[3]))
    }

    /// Paint `rect` with the shading. Pixels past a non-extended
    /// end keep their previous color.
    pub fn fill_rect6(&self, ctx: &mut CGContext, rect: CGRect) {
        let x0 = rect.x().floor().max(0.0) as usize;
        let y0 = rect.y().floor().max(0.0) as usize;
        let x1 = (rect.max_x().ceil() as usize).min(ctx.width);
        let y1 = (rect.max_y().ceil() as usize).min(ctx.height);
        for y in y0..y1 {
            for x in x0..x1 {
                let p = CGPoint::new(x as f32 + 0.5, y as f32 + 0.5);
                if let Some(color) = self.color_at(p) {
                    ctx.set_pixel(x, y, color);
                }
            }
        }
    }
}

// ---------- pattern-space transforms ----------

/// Sample a pattern tile at a device point through a pattern
/// matrix: the point is mapped by the inverse matrix into
/// pattern space, wrapped into the tile, and read with nearest
/// sampling. A singular matrix is an error.
pub fn pattern_sample6(
    tile: &CGImage,
    matrix: &CGAffineTransform,
    point: CGPoint,
) -> Round6Result<[u8; 4]> {
    let inverse = matrix.inverted().ok_or_else(|| {
        Round6Error::InvalidPattern("pattern matrix is singular".to_string())
    })?;
    let p = inverse.apply(point);
    let tw = tile.width as f32;
    let th = tile.height as f32;
    let tx = p.x.rem_euclid(tw).floor() as usize;
    let ty = p.y.rem_euclid(th).floor() as usize;
    Ok(tile.pixel(tx, ty).unwrap_or([0, 0, 0, 0]))
}

/// Fill `rect` with a pattern tile placed by `matrix` (the
/// pattern space transform: pattern space is mapped into user
/// space by the matrix, so a scaled matrix makes bigger tiles
/// and a rotated one turns them).
pub fn fill_rect_pattern_transformed6(
    ctx: &mut CGContext,
    rect: CGRect,
    tile: &CGImage,
    matrix: &CGAffineTransform,
) -> Round6Result<()> {
    if tile.width == 0 || tile.height == 0 {
        return Err(Round6Error::InvalidPattern(
            "pattern tile is empty".to_string(),
        ));
    }
    let inverse = matrix.inverted().ok_or_else(|| {
        Round6Error::InvalidPattern("pattern matrix is singular".to_string())
    })?;
    let x0 = rect.x().floor().max(0.0) as usize;
    let y0 = rect.y().floor().max(0.0) as usize;
    let x1 = (rect.max_x().ceil() as usize).min(ctx.width);
    let y1 = (rect.max_y().ceil() as usize).min(ctx.height);
    for y in y0..y1 {
        for x in x0..x1 {
            let p = inverse.apply(CGPoint::new(x as f32 + 0.5, y as f32 + 0.5));
            let tx = p.x.rem_euclid(tile.width as f32).floor() as usize;
            let ty = p.y.rem_euclid(tile.height as f32).floor() as usize;
            let px = tile.pixel(tx, ty).unwrap_or([0, 0, 0, 0]);
            ctx.set_pixel(x, y, CGColor::from_rgba_u8(px[0], px[1], px[2], px[3]));
        }
    }
    Ok(())
}

// ---------- joined path stroking ----------

/// How two stroke segments meet at a vertex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineJoin6 {
    Miter,
    Bevel,
    Round,
}

fn sub(a: CGPoint, b: CGPoint) -> (f32, f32) {
    (a.x - b.x, a.y - b.y)
}

fn add(a: CGPoint, v: (f32, f32)) -> CGPoint {
    CGPoint::new(a.x + v.0, a.y + v.1)
}

fn scale(v: (f32, f32), s: f32) -> (f32, f32) {
    (v.0 * s, v.1 * s)
}

fn len(v: (f32, f32)) -> f32 {
    (v.0 * v.0 + v.1 * v.1).sqrt()
}

/// The miter ratio at a join: `1 / sin(theta / 2)` where theta
/// is the angle between the two segments. A straight join has
/// ratio 1; a hairpin's ratio grows without bound.
pub fn miter_ratio6(prev: CGPoint, vertex: CGPoint, next: CGPoint) -> f32 {
    let d1 = sub(vertex, prev);
    let d2 = sub(next, vertex);
    let (l1, l2) = (len(d1), len(d2));
    if l1 == 0.0 || l2 == 0.0 {
        return 1.0;
    }
    // The interior angle at the vertex is between -d1 and d2,
    // so its cosine is the negated direction cosine. A
    // straight join has interior angle 180 degrees and ratio
    // 1; a hairpin's interior angle approaches 0.
    let cos = -(d1.0 * d2.0 + d1.1 * d2.1) / (l1 * l2);
    let cos = cos.clamp(-1.0, 1.0);
    let sin_half = ((1.0 - cos) / 2.0).sqrt();
    if sin_half == 0.0 {
        return f32::INFINITY;
    }
    1.0 / sin_half
}

/// The join actually used at a vertex: a miter whose ratio
/// exceeds `miter_limit` falls back to bevel, the way
/// CGContextSetMiterLimit behaves.
pub fn effective_join6(
    prev: CGPoint,
    vertex: CGPoint,
    next: CGPoint,
    join: LineJoin6,
    miter_limit: f32,
) -> LineJoin6 {
    if join == LineJoin6::Miter && miter_ratio6(prev, vertex, next) > miter_limit {
        LineJoin6::Bevel
    } else {
        join
    }
}

/// Build the stroke outline of one open polyline: one polygon
/// per segment quad plus join fans at the vertices. Closed
/// subpaths (first point repeated at the end) get joins at the
/// seam too.
pub fn stroke_outline6(
    points: &[CGPoint],
    width: f32,
    join: LineJoin6,
    miter_limit: f32,
) -> Round6Result<Vec<Vec<CGPoint>>> {
    if points.len() < 2 {
        return Err(Round6Error::InvalidStroke(
            "a stroke needs at least two points".to_string(),
        ));
    }
    if width <= 0.0 {
        return Err(Round6Error::InvalidStroke(
            "stroke width must be positive".to_string(),
        ));
    }
    let half = width / 2.0;
    let closed = points.len() > 2 && points.first() == points.last();
    let pts: Vec<CGPoint> = if closed {
        points[..points.len() - 1].to_vec()
    } else {
        points.to_vec()
    };
    let n = pts.len();
    let seg_count = if closed { n } else { n - 1 };

    // Unit direction and left normal per segment.
    let mut dirs: Vec<(f32, f32)> = Vec::with_capacity(seg_count);
    let mut normals: Vec<(f32, f32)> = Vec::with_capacity(seg_count);
    for i in 0..seg_count {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let d = sub(b, a);
        let l = len(d);
        if l == 0.0 {
            return Err(Round6Error::InvalidStroke(
                "stroke segment has zero length".to_string(),
            ));
        }
        let u = scale(d, 1.0 / l);
        dirs.push(u);
        normals.push((-u.1, u.0));
    }

    let mut polygons: Vec<Vec<CGPoint>> = Vec::new();
    // Segment quads.
    for i in 0..seg_count {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let nv = scale(normals[i], half);
        polygons.push(vec![
            add(a, nv),
            add(b, nv),
            add(b, scale(nv, -1.0)),
            add(a, scale(nv, -1.0)),
        ]);
    }
    // Join fans at interior vertices (and the seam when closed).
    let join_vertices: Vec<usize> = if closed {
        (0..n).collect()
    } else {
        (1..n - 1).collect()
    };
    for v in join_vertices {
        let prev_seg = if v == 0 { seg_count - 1 } else { v - 1 };
        let next_seg = v % seg_count;
        let vertex = pts[v];
        let prev_pt = pts[(v + n - 1) % n];
        let next_pt = pts[(v + 1) % n];
        let eff = effective_join6(prev_pt, vertex, next_pt, join, miter_limit);
        let n1 = normals[prev_seg];
        let n2 = normals[next_seg];
        // The outer side of the turn gets the fan; the cross
        // product of the segment directions picks the side.
        let cross = dirs[prev_seg].0 * dirs[next_seg].1 - dirs[prev_seg].1 * dirs[next_seg].0;
        let side = if cross >= 0.0 { -1.0 } else { 1.0 };
        let p1 = add(vertex, scale(n1, side * half));
        let p2 = add(vertex, scale(n2, side * half));
        match eff {
            LineJoin6::Bevel => {
                polygons.push(vec![vertex, p1, p2]);
            }
            LineJoin6::Miter => {
                // Miter tip: offset along the bisector by
                // half / sin(theta/2).
                let bis = (n1.0 + n2.0, n1.1 + n2.1);
                let bl = len(bis);
                if bl == 0.0 {
                    polygons.push(vec![vertex, p1, p2]);
                } else {
                    let ratio = miter_ratio6(prev_pt, vertex, next_pt);
                    let tip = add(vertex, scale(bis, side * half * ratio / bl));
                    polygons.push(vec![vertex, p1, tip, p2]);
                }
            }
            LineJoin6::Round => {
                let steps = 8;
                let a1 = (side * n1.1).atan2(side * n1.0);
                let mut a2 = (side * n2.1).atan2(side * n2.0);
                // Walk the short way around the outer side.
                let mut delta = a2 - a1;
                while delta > std::f32::consts::PI {
                    delta -= 2.0 * std::f32::consts::PI;
                }
                while delta < -std::f32::consts::PI {
                    delta += 2.0 * std::f32::consts::PI;
                }
                a2 = a1 + delta;
                let mut fan = vec![vertex];
                for s in 0..=steps {
                    let a = a1 + (a2 - a1) * (s as f32 / steps as f32);
                    fan.push(CGPoint::new(
                        vertex.x + half * a.cos(),
                        vertex.y + half * a.sin(),
                    ));
                }
                polygons.push(fan);
            }
        }
    }
    Ok(polygons)
}

fn point_in_polygon(p: CGPoint, polygon: &[CGPoint]) -> bool {
    // Even-odd ray cast.
    let mut inside = false;
    let n = polygon.len();
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = (polygon[i].x, polygon[i].y);
        let (xj, yj) = (polygon[j].x, polygon[j].y);
        if (yi > p.y) != (yj > p.y) {
            let x_at = xi + (p.y - yi) * (xj - xi) / (yj - yi);
            if p.x < x_at {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

/// Stroke `path` into the context with the given join style:
/// the outline polygons are scan-filled by pixel centers.
pub fn stroke_path_joined6(
    ctx: &mut CGContext,
    path: &CGPath,
    width: f32,
    join: LineJoin6,
    miter_limit: f32,
) -> Round6Result<()> {
    let color = ctx.stroke_color();
    for subpath in path.flattened_subpaths() {
        if subpath.len() < 2 {
            continue;
        }
        let polygons = stroke_outline6(&subpath, width, join, miter_limit)?;
        // Scan the union bounding box of the outlines.
        let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
        let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        for poly in &polygons {
            for p in poly {
                min_x = min_x.min(p.x);
                min_y = min_y.min(p.y);
                max_x = max_x.max(p.x);
                max_y = max_y.max(p.y);
            }
        }
        let x0 = min_x.floor().max(0.0) as usize;
        let y0 = min_y.floor().max(0.0) as usize;
        let x1 = (max_x.ceil() as usize).min(ctx.width);
        let y1 = (max_y.ceil() as usize).min(ctx.height);
        for y in y0..y1 {
            for x in x0..x1 {
                let p = CGPoint::new(x as f32 + 0.5, y as f32 + 0.5);
                if polygons.iter().any(|poly| point_in_polygon(p, poly)) {
                    ctx.set_pixel(x, y, color);
                }
            }
        }
    }
    Ok(())
}

// ---------- matrix color profiles ----------

/// CIE xy chromaticity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chromaticity6 {
    pub x: f32,
    pub y: f32,
}

/// An ICC-style matrix profile: RGB primaries and a white point
/// as chromaticities, plus a gamma TRC. The RGB-to-XYZ matrix
/// is derived from the primaries and white point the standard
/// way (scale the primaries so they sum to the white).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MatrixProfile6 {
    pub red: Chromaticity6,
    pub green: Chromaticity6,
    pub blue: Chromaticity6,
    pub white: Chromaticity6,
    pub gamma: f32,
}

fn xy_to_xyz(c: Chromaticity6) -> [f32; 3] {
    [c.x / c.y, 1.0, (1.0 - c.x - c.y) / c.y]
}

impl MatrixProfile6 {
    /// The sRGB profile (D65).
    pub fn srgb() -> Self {
        Self {
            red: Chromaticity6 { x: 0.64, y: 0.33 },
            green: Chromaticity6 { x: 0.30, y: 0.60 },
            blue: Chromaticity6 { x: 0.15, y: 0.06 },
            white: Chromaticity6 {
                x: 0.3127,
                y: 0.3290,
            },
            gamma: 2.2,
        }
    }

    /// Display P3 primaries with the D65 white.
    pub fn display_p3() -> Self {
        Self {
            red: Chromaticity6 { x: 0.680, y: 0.320 },
            green: Chromaticity6 { x: 0.265, y: 0.690 },
            blue: Chromaticity6 { x: 0.150, y: 0.060 },
            white: Chromaticity6 {
                x: 0.3127,
                y: 0.3290,
            },
            gamma: 2.2,
        }
    }

    /// The 3x3 RGB-to-XYZ matrix (rows are X, Y, Z).
    pub fn rgb_to_xyz_matrix(&self) -> Round6Result<[[f32; 3]; 3]> {
        let r = xy_to_xyz(self.red);
        let g = xy_to_xyz(self.green);
        let b = xy_to_xyz(self.blue);
        let w = xy_to_xyz(self.white);
        // Solve M * S = W where M has the primaries as columns.
        let m = [
            [r[0], g[0], b[0]],
            [r[1], g[1], b[1]],
            [r[2], g[2], b[2]],
        ];
        let inv = invert3(m).ok_or_else(|| {
            Round6Error::InvalidProfile("primaries are degenerate".to_string())
        })?;
        let s = apply3(inv, w);
        Ok([
            [m[0][0] * s[0], m[0][1] * s[1], m[0][2] * s[2]],
            [m[1][0] * s[0], m[1][1] * s[1], m[1][2] * s[2]],
            [m[2][0] * s[0], m[2][1] * s[1], m[2][2] * s[2]],
        ])
    }

    /// Encoded RGB (0..=1, gamma applied) to CIE XYZ.
    pub fn to_xyz(&self, rgb: [f32; 3]) -> Round6Result<[f32; 3]> {
        let m = self.rgb_to_xyz_matrix()?;
        let lin = [
            rgb[0].clamp(0.0, 1.0).powf(self.gamma),
            rgb[1].clamp(0.0, 1.0).powf(self.gamma),
            rgb[2].clamp(0.0, 1.0).powf(self.gamma),
        ];
        Ok(apply3(m, lin))
    }

    /// CIE XYZ to encoded RGB, clamped to the gamut.
    pub fn from_xyz(&self, xyz: [f32; 3]) -> Round6Result<[f32; 3]> {
        let m = self.rgb_to_xyz_matrix()?;
        let inv = invert3(m).ok_or_else(|| {
            Round6Error::InvalidProfile("profile matrix is singular".to_string())
        })?;
        let lin = apply3(inv, xyz);
        let inv_gamma = 1.0 / self.gamma;
        Ok([
            lin[0].max(0.0).powf(inv_gamma).clamp(0.0, 1.0),
            lin[1].max(0.0).powf(inv_gamma).clamp(0.0, 1.0),
            lin[2].max(0.0).powf(inv_gamma).clamp(0.0, 1.0),
        ])
    }
}

fn apply3(m: [[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

fn invert3(m: [[f32; 3]; 3]) -> Option<[[f32; 3]; 3]> {
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv_det = 1.0 / det;
    Some([
        [
            (m[1][1] * m[2][2] - m[1][2] * m[2][1]) * inv_det,
            (m[0][2] * m[2][1] - m[0][1] * m[2][2]) * inv_det,
            (m[0][1] * m[1][2] - m[0][2] * m[1][1]) * inv_det,
        ],
        [
            (m[1][2] * m[2][0] - m[1][0] * m[2][2]) * inv_det,
            (m[0][0] * m[2][2] - m[0][2] * m[2][0]) * inv_det,
            (m[0][2] * m[1][0] - m[0][0] * m[1][2]) * inv_det,
        ],
        [
            (m[1][0] * m[2][1] - m[1][1] * m[2][0]) * inv_det,
            (m[0][1] * m[2][0] - m[0][0] * m[2][1]) * inv_det,
            (m[0][0] * m[1][1] - m[0][1] * m[1][0]) * inv_det,
        ],
    ])
}

/// Bradford chromatic adaptation from one white point to
/// another, applied to XYZ.
pub fn adapt_xyz6(xyz: [f32; 3], from: Chromaticity6, to: Chromaticity6) -> [f32; 3] {
    const BRADFORD: [[f32; 3]; 3] = [
        [0.8951, 0.2664, -0.1614],
        [-0.7502, 1.7135, 0.0367],
        [0.0389, -0.0685, 1.0296],
    ];
    let src = apply3(BRADFORD, xy_to_xyz(from));
    let dst = apply3(BRADFORD, xy_to_xyz(to));
    let cone = apply3(BRADFORD, xyz);
    let scaled = [
        cone[0] * dst[0] / src[0],
        cone[1] * dst[1] / src[1],
        cone[2] * dst[2] / src[2],
    ];
    let inv = invert3(BRADFORD).expect("Bradford matrix is invertible");
    apply3(inv, scaled)
}

/// Convert a color between two matrix profiles: decode with
/// the source, adapt white points, encode with the target.
pub fn convert_profile6(
    color: CGColor,
    from: &MatrixProfile6,
    to: &MatrixProfile6,
) -> Round6Result<CGColor> {
    let xyz = from.to_xyz([color.r, color.g, color.b])?;
    let adapted = if from.white == to.white {
        xyz
    } else {
        adapt_xyz6(xyz, from.white, to.white)
    };
    let rgb = to.from_xyz(adapted)?;
    Ok(CGColor::new(rgb[0], rgb[1], rgb[2], color.a))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shading() -> FunctionShading6 {
        FunctionShading6::new(
            CGPoint::new(0.0, 0.0),
            CGPoint::new(10.0, 0.0),
            (0.0, 1.0),
            ShadingFunction6::Exponential {
                c0: [0.0, 0.0, 0.0, 1.0],
                c1: [1.0, 0.5, 0.0, 1.0],
                exponent: 2.0,
            },
        )
        .unwrap()
    }

    #[test]
    fn exponential_shading_evaluates_exactly() {
        let s = shading();
        // t = 0.5 -> t^2 = 0.25 -> r 0.25, g 0.125.
        let c = s.color_at(CGPoint::new(5.0, 3.0)).unwrap();
        assert!((c.r - 0.25).abs() < 1e-6);
        assert!((c.g - 0.125).abs() < 1e-6);
        assert_eq!(c.b, 0.0);
        // Ends are exact.
        assert_eq!(s.color_at(CGPoint::new(0.0, 0.0)).unwrap().r, 0.0);
        assert_eq!(s.color_at(CGPoint::new(10.0, 0.0)).unwrap().r, 1.0);
    }

    #[test]
    fn sampled_shading_interpolates_and_range_clamps() {
        let mut s = FunctionShading6::new(
            CGPoint::new(0.0, 0.0),
            CGPoint::new(4.0, 0.0),
            (0.0, 1.0),
            ShadingFunction6::Sampled {
                table: vec![[0.0, 0.0, 0.0, 1.0], [1.0, 2.0, 0.0, 1.0]],
            },
        )
        .unwrap();
        s.range[1] = (0.0, 0.75);
        let c = s.color_at(CGPoint::new(2.0, 0.0)).unwrap();
        assert!((c.r - 0.5).abs() < 1e-6);
        // g would be 1.0 at the midpoint; the range clamps it.
        assert!((c.g - 0.75).abs() < 1e-6);
    }

    #[test]
    fn shading_extend_flags_gate_the_ends() {
        let mut s = shading();
        assert!(s.color_at(CGPoint::new(-5.0, 0.0)).is_some());
        s.extend_start = false;
        assert!(s.color_at(CGPoint::new(-5.0, 0.0)).is_none());
        assert!(s.color_at(CGPoint::new(5.0, 0.0)).is_some());
        // fill_rect6 leaves non-extended pixels untouched.
        let mut ctx = CGContext::new(20, 4).unwrap();
        s.fill_rect6(&mut ctx, CGRect::new(0.0, 0.0, 20.0, 4.0));
        // Axis runs 0..10; x=15 is past the end with extend on.
        assert_eq!(ctx.pixel(15, 0).unwrap()[0], 255);
    }

    #[test]
    fn pattern_transform_scales_and_rotates() {
        // 2x2 tile: red, green / blue, white.
        let tile = CGImage::new(
            2,
            2,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, //
                0, 0, 255, 255, 255, 255, 255, 255,
            ],
        )
        .unwrap();
        // Identity: device (0.5, 0.5) -> red; (1.5, 0.5) -> green.
        let id = CGAffineTransform::identity();
        assert_eq!(
            pattern_sample6(&tile, &id, CGPoint::new(0.5, 0.5)).unwrap(),
            [255, 0, 0, 255]
        );
        assert_eq!(
            pattern_sample6(&tile, &id, CGPoint::new(1.5, 0.5)).unwrap(),
            [0, 255, 0, 255]
        );
        // Scale by 2: the tile covers 4x4 device pixels, so
        // (2.5, 0.5) is pattern x = 1.25 -> green.
        let scaled = CGAffineTransform::scale(2.0, 2.0);
        assert_eq!(
            pattern_sample6(&tile, &scaled, CGPoint::new(2.5, 0.5)).unwrap(),
            [0, 255, 0, 255]
        );
        assert_eq!(
            pattern_sample6(&tile, &scaled, CGPoint::new(0.5, 2.5)).unwrap(),
            [0, 0, 255, 255]
        );
        // Wraparound: x = 4.5 under identity wraps to tile x 0.
        assert_eq!(
            pattern_sample6(&tile, &id, CGPoint::new(4.5, 0.5)).unwrap(),
            [255, 0, 0, 255]
        );
        // Singular matrix errors.
        let singular = CGAffineTransform::scale(0.0, 1.0);
        assert!(pattern_sample6(&tile, &singular, CGPoint::new(0.0, 0.0)).is_err());
    }

    #[test]
    fn pattern_fill_paints_transformed_pixels() {
        let tile = CGImage::new(1, 2, vec![255, 0, 0, 255, 0, 0, 255, 255]).unwrap();
        let mut ctx = CGContext::new(4, 4).unwrap();
        // Rotate 90 degrees: pattern rows become device columns.
        let rot = CGAffineTransform::rotation(std::f32::consts::FRAC_PI_2);
        fill_rect_pattern_transformed6(&mut ctx, CGRect::new(0.0, 0.0, 4.0, 4.0), &tile, &rot)
            .unwrap();
        // Device (0.5, 0.5): inverse-rotated to pattern (0.5, -0.5)
        // -> wraps to tile y=1 (blue row is index 1? tile is 1x2:
        // row 0 red, row 1 blue). y=-0.5 wraps to 1.5 -> row 1.
        assert_eq!(ctx.pixel(0, 0).unwrap(), [0, 0, 255, 255]);
        // Device (3.5, 0.5): pattern (0.5, -3.5) -> wraps to 0.5
        // -> row 0 red.
        assert_eq!(ctx.pixel(3, 0).unwrap(), [255, 0, 0, 255]);
    }

    #[test]
    fn miter_ratio_and_limit_fallback() {
        // Right angle: sin(45deg) -> ratio sqrt(2).
        let r = miter_ratio6(
            CGPoint::new(0.0, 0.0),
            CGPoint::new(10.0, 0.0),
            CGPoint::new(10.0, 10.0),
        );
        assert!((r - std::f32::consts::SQRT_2).abs() < 1e-5);
        // Straight line: ratio 1.
        let straight = miter_ratio6(
            CGPoint::new(0.0, 0.0),
            CGPoint::new(5.0, 0.0),
            CGPoint::new(10.0, 0.0),
        );
        assert!((straight - 1.0).abs() < 1e-5);
        // Sharp hairpin exceeds the default limit of 10.
        let hairpin = effective_join6(
            CGPoint::new(0.0, 0.0),
            CGPoint::new(10.0, 0.0),
            CGPoint::new(1.0, 1.0),
            LineJoin6::Miter,
            10.0,
        );
        assert_eq!(hairpin, LineJoin6::Bevel);
    }

    #[test]
    fn miter_spike_covers_pixels_bevel_cuts() {
        // An L path: right then down. The outer corner at (10, 2)
        // region: with width 4 the miter tip reaches (12, -2)
        // territory; bevel cuts the corner at the segment edges.
        let mut path = CGPath::new();
        path.move_to(CGPoint::new(2.0, 6.0));
        path.add_line_to(CGPoint::new(12.0, 6.0));
        path.add_line_to(CGPoint::new(12.0, 16.0));

        let mut miter_ctx = CGContext::new(20, 20).unwrap();
        miter_ctx.set_stroke_color(CGColor::black());
        stroke_path_joined6(&mut miter_ctx, &path, 4.0, LineJoin6::Miter, 10.0).unwrap();
        // Pixel (13, 5): center (13.5, 5.5) is inside the miter
        // triangle (tip at (14, 4)) but outside both segment
        // quads (horizontal quad ends at x=12, vertical at y>=6
        // covers x 10..14 for y>=6; y=5.5 is above it).
        assert_eq!(miter_ctx.pixel(13, 5).unwrap(), [0, 0, 0, 255]);

        let mut bevel_ctx = CGContext::new(20, 20).unwrap();
        bevel_ctx.set_stroke_color(CGColor::black());
        stroke_path_joined6(&mut bevel_ctx, &path, 4.0, LineJoin6::Bevel, 10.0).unwrap();
        assert_eq!(bevel_ctx.pixel(13, 5).unwrap(), [0, 0, 0, 0]);
        // Both cover the segment bodies.
        assert_eq!(bevel_ctx.pixel(6, 6).unwrap(), [0, 0, 0, 255]);
        assert_eq!(miter_ctx.pixel(12, 12).unwrap(), [0, 0, 0, 255]);

        // Round join covers part of the corner arc.
        let mut round_ctx = CGContext::new(20, 20).unwrap();
        round_ctx.set_stroke_color(CGColor::black());
        stroke_path_joined6(&mut round_ctx, &path, 4.0, LineJoin6::Round, 10.0).unwrap();
        // (13, 6) center (13.5, 6.5): distance from vertex
        // (12, 6) is sqrt(1.5^2 + 0.5^2) = 1.58 < 2 -> inside.
        assert_eq!(round_ctx.pixel(13, 6).unwrap(), [0, 0, 0, 255]);
        // (13, 5) center (13.5, 5.5): distance sqrt(2.5) = 1.58
        // also inside the round fan radius 2... the fan covers
        // the quadrant between the two outer normals, which
        // includes this point.
        assert_eq!(round_ctx.pixel(13, 5).unwrap(), [0, 0, 0, 255]);
    }

    #[test]
    fn stroke_outline_geometry_is_exact() {
        // Horizontal segment then vertical: outline has 2 quads
        // and 1 join polygon.
        let pts = vec![
            CGPoint::new(0.0, 0.0),
            CGPoint::new(10.0, 0.0),
            CGPoint::new(10.0, 10.0),
        ];
        let polys = stroke_outline6(&pts, 2.0, LineJoin6::Miter, 10.0).unwrap();
        assert_eq!(polys.len(), 3);
        // The miter polygon's tip: vertex (10,0), outer side is
        // +y? Segment 1 goes +x (normal (0,1)), segment 2 goes
        // +y (normal (-1,0)). Cross = 1*1 - 0*0 = 1 > 0, so the
        // outer side is -1: tip at (10 + 1, 0 - 1) = (11, -1).
        let join_poly = &polys[2];
        assert!(join_poly.contains(&CGPoint::new(11.0, -1.0)));
        // Zero-length segment errors.
        let bad = vec![CGPoint::new(0.0, 0.0), CGPoint::new(0.0, 0.0)];
        assert!(stroke_outline6(&bad, 2.0, LineJoin6::Bevel, 10.0).is_err());
    }

    #[test]
    fn srgb_profile_matrix_matches_published_values() {
        let p = MatrixProfile6::srgb();
        let m = p.rgb_to_xyz_matrix().unwrap();
        // Published sRGB D65 matrix (linear): first row
        // 0.4124 0.3576 0.1805; second 0.2126 0.7152 0.0722.
        assert!((m[0][0] - 0.4124).abs() < 0.002);
        assert!((m[0][1] - 0.3576).abs() < 0.002);
        assert!((m[1][0] - 0.2126).abs() < 0.002);
        assert!((m[1][1] - 0.7152).abs() < 0.002);
        assert!((m[1][2] - 0.0722).abs() < 0.002);
        // White maps to the D65 white point.
        let w = p.to_xyz([1.0, 1.0, 1.0]).unwrap();
        assert!((w[0] - 0.9505).abs() < 0.002);
        assert!((w[1] - 1.0).abs() < 0.002);
        assert!((w[2] - 1.0890).abs() < 0.002);
    }

    #[test]
    fn profile_round_trip_and_cross_conversion() {
        let srgb = MatrixProfile6::srgb();
        let p3 = MatrixProfile6::display_p3();
        // Round trip inside one profile is exact.
        let c = CGColor::new(0.25, 0.5, 0.75, 1.0);
        let back = convert_profile6(c, &srgb, &srgb).unwrap();
        assert!((back.r - 0.25).abs() < 1e-4);
        assert!((back.g - 0.5).abs() < 1e-4);
        assert!((back.b - 0.75).abs() < 1e-4);
        // sRGB red in P3: P3 red is more saturated, so the sRGB
        // red lands inside the P3 gamut with r < 1 and small g, b.
        let red_in_p3 = convert_profile6(CGColor::red(), &srgb, &p3).unwrap();
        assert!(red_in_p3.r > 0.9 && red_in_p3.r < 1.0);
        assert!(red_in_p3.g > 0.0 && red_in_p3.g < 0.25);
        assert!(red_in_p3.b > 0.0 && red_in_p3.b < 0.25);
        // White stays white across profiles sharing D65.
        let white = convert_profile6(CGColor::white(), &srgb, &p3).unwrap();
        assert!((white.r - 1.0).abs() < 1e-3);
        assert!((white.g - 1.0).abs() < 1e-3);
        assert!((white.b - 1.0).abs() < 1e-3);
    }

    #[test]
    fn bradford_adaptation_moves_white() {
        // D65 white adapted to D50 lands on the D50 white point.
        let d65 = Chromaticity6 {
            x: 0.3127,
            y: 0.3290,
        };
        let d50 = Chromaticity6 {
            x: 0.3457,
            y: 0.3585,
        };
        let adapted = adapt_xyz6(xy_to_xyz(d65), d65, d50);
        let want = xy_to_xyz(d50);
        for i in 0..3 {
            assert!((adapted[i] - want[i]).abs() < 1e-4, "component {i}");
        }
    }
}
