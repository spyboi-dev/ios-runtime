//! Round 10: keyframe path pacing modes, continuous corner
//! curves, 3D transform decomposition, and additive animation
//! composition.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round10Error {
    InvalidKeyframes(String),
    InvalidCorner(String),
    InvalidTransform(String),
    InvalidAdditive(String),
}

impl fmt::Display for Round10Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round10Error::InvalidKeyframes(m) => write!(f, "invalid keyframes: {m}"),
            Round10Error::InvalidCorner(m) => write!(f, "invalid corner: {m}"),
            Round10Error::InvalidTransform(m) => write!(f, "invalid transform: {m}"),
            Round10Error::InvalidAdditive(m) => write!(f, "invalid additive: {m}"),
        }
    }
}

impl std::error::Error for Round10Error {}

pub type Round10Result<T> = Result<T, Round10Error>;

fn err_kf(msg: &str) -> Round10Error {
    Round10Error::InvalidKeyframes(msg.to_string())
}

fn err_corner(msg: &str) -> Round10Error {
    Round10Error::InvalidCorner(msg.to_string())
}

fn err_transform(msg: &str) -> Round10Error {
    Round10Error::InvalidTransform(msg.to_string())
}

fn err_add(msg: &str) -> Round10Error {
    Round10Error::InvalidAdditive(msg.to_string())
}

// ---------------------------------------------------------------------
// Keyframe pacing
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyframePacing10 {
    Linear,
    Discrete,
    Paced,
    Cubic,
}

fn check_key_times10(values_len: usize, key_times: &[f64]) -> Round10Result<()> {
    if values_len < 2 {
        return Err(err_kf("keyframe animation needs at least two values"));
    }
    if key_times.len() != values_len {
        return Err(err_kf("keyTimes count does not match values count"));
    }
    if (key_times[0] - 0.0).abs() > 1e-9 || (key_times[key_times.len() - 1] - 1.0).abs() > 1e-9 {
        return Err(err_kf("keyTimes must start at 0 and end at 1"));
    }
    for w in key_times.windows(2) {
        if w[1] < w[0] {
            return Err(err_kf("keyTimes must be non-decreasing"));
        }
    }
    Ok(())
}

fn segment10(key_times: &[f64], t: f64) -> (usize, f64) {
    let t = t.clamp(0.0, 1.0);
    for i in 0..key_times.len() - 1 {
        if t <= key_times[i + 1] || i == key_times.len() - 2 {
            let span = key_times[i + 1] - key_times[i];
            let frac = if span <= 0.0 { 1.0 } else { (t - key_times[i]) / span };
            return (i, frac.clamp(0.0, 1.0));
        }
    }
    (key_times.len() - 2, 1.0)
}

fn catmull10(p0: f64, p1: f64, p2: f64, p3: f64, t: f64) -> f64 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * p1)
        + (-p0 + p2) * t
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3)
}

/// Sample a scalar keyframe animation. Linear interpolates
/// piecewise; Discrete holds each value until the next key
/// time; Cubic runs a Catmull-Rom spline through the values
/// (endpoints duplicated). Paced needs point values and is
/// served by `sample_paced_points10`; asking for it here is
/// an error.
pub fn sample_keyframes10(
    values: &[f64],
    key_times: &[f64],
    pacing: KeyframePacing10,
    t: f64,
) -> Round10Result<f64> {
    check_key_times10(values.len(), key_times)?;
    if values.iter().any(|v| !v.is_finite()) {
        return Err(err_kf("keyframe value is not finite"));
    }
    let (i, frac) = segment10(key_times, t);
    Ok(match pacing {
        KeyframePacing10::Linear => values[i] + (values[i + 1] - values[i]) * frac,
        KeyframePacing10::Discrete => {
            // At an exact key time the new value already
            // holds: take the last index whose key time has
            // been reached.
            let t = t.clamp(0.0, 1.0);
            let idx = key_times
                .iter()
                .rposition(|kt| *kt <= t)
                .unwrap_or(0);
            values[idx]
        }
        KeyframePacing10::Cubic => {
            let p0 = if i == 0 { values[0] } else { values[i - 1] };
            let p3 = if i + 2 < values.len() { values[i + 2] } else { values[i + 1] };
            catmull10(p0, values[i], values[i + 1], p3, frac)
        }
        KeyframePacing10::Paced => {
            return Err(err_kf("paced mode needs point values; use sample_paced_points10"));
        }
    })
}

/// Key times that pace a point path at constant speed:
/// cumulative segment lengths over the total.
pub fn paced_key_times10(points: &[(f64, f64)]) -> Round10Result<Vec<f64>> {
    if points.len() < 2 {
        return Err(err_kf("paced path needs at least two points"));
    }
    let mut lengths = Vec::with_capacity(points.len() - 1);
    let mut total = 0.0;
    for w in points.windows(2) {
        let d = ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt();
        lengths.push(d);
        total += d;
    }
    if total <= 0.0 {
        return Err(err_kf("paced path has zero length"));
    }
    let mut out = vec![0.0];
    let mut acc = 0.0;
    for d in &lengths {
        acc += d;
        out.push(acc / total);
    }
    let last = out.len() - 1;
    out[last] = 1.0;
    Ok(out)
}

/// Sample a point path under any pacing mode. Paced ignores
/// the supplied key times and derives them from arc length;
/// Cubic splines each coordinate.
pub fn sample_points10(
    points: &[(f64, f64)],
    key_times: &[f64],
    pacing: KeyframePacing10,
    t: f64,
) -> Round10Result<(f64, f64)> {
    if points.iter().any(|p| !p.0.is_finite() || !p.1.is_finite()) {
        return Err(err_kf("keyframe point is not finite"));
    }
    let times;
    let times_ref: &[f64] = if pacing == KeyframePacing10::Paced {
        times = paced_key_times10(points)?;
        &times
    } else {
        check_key_times10(points.len(), key_times)?;
        key_times
    };
    let (i, frac) = segment10(times_ref, t);
    Ok(match pacing {
        KeyframePacing10::Linear | KeyframePacing10::Paced => (
            points[i].0 + (points[i + 1].0 - points[i].0) * frac,
            points[i].1 + (points[i + 1].1 - points[i].1) * frac,
        ),
        KeyframePacing10::Discrete => {
            let t = t.clamp(0.0, 1.0);
            let idx = times_ref
                .iter()
                .rposition(|kt| *kt <= t)
                .unwrap_or(0);
            points[idx]
        }
        KeyframePacing10::Cubic => {
            let p0 = if i == 0 { points[0] } else { points[i - 1] };
            let p3 = if i + 2 < points.len() { points[i + 2] } else { points[i + 1] };
            (
                catmull10(p0.0, points[i].0, points[i + 1].0, p3.0, frac),
                catmull10(p0.1, points[i].1, points[i + 1].1, p3.1, frac),
            )
        }
    })
}

// ---------------------------------------------------------------------
// Continuous corner curves
// ---------------------------------------------------------------------

/// The radius a continuous corner actually uses: the
/// requested radius clamped to half the smaller side.
pub fn continuous_corner_radius10(radius: f64, width: f64, height: f64) -> Round10Result<f64> {
    if !radius.is_finite() || !width.is_finite() || !height.is_finite() {
        return Err(err_corner("corner inputs must be finite"));
    }
    if width <= 0.0 || height <= 0.0 {
        return Err(err_corner("bounds must be positive"));
    }
    Ok(radius.clamp(0.0, width.min(height) / 2.0))
}

/// Points along one corner of a rounded rect. `continuous`
/// selects the squircle (superellipse exponent 4) curve
/// Apple uses for `.continuous` corners; otherwise a plain
/// circular arc. The corner is the top-left one of a rect
/// at the origin; points run from (0, radius) to (radius, 0)
/// in a y-down coordinate space.
pub fn corner_curve_points10(
    radius: f64,
    continuous: bool,
    segments: usize,
) -> Round10Result<Vec<(f64, f64)>> {
    if radius < 0.0 || !radius.is_finite() {
        return Err(err_corner("radius must be non-negative"));
    }
    if segments == 0 || segments > 512 {
        return Err(err_corner("segments outside 1..=512"));
    }
    let mut out = Vec::with_capacity(segments + 1);
    for i in 0..=segments {
        let t = i as f64 / segments as f64;
        // Parameterize by angle from 180deg to 270deg around
        // the corner center (radius, radius).
        let angle = std::f64::consts::PI + t * std::f64::consts::FRAC_PI_2;
        let (c, s) = (angle.cos(), angle.sin());
        let (x, y) = if continuous {
            // Superellipse |x/r|^n + |y/r|^n = 1 with n = 4:
            // scale the unit-circle point onto the curve.
            let n = 4.0;
            let denom = (c.abs().powf(n) + s.abs().powf(n)).powf(1.0 / n);
            let k = if denom == 0.0 { 1.0 } else { 1.0 / denom };
            (radius + radius * c * k, radius + radius * s * k)
        } else {
            (radius + radius * c, radius + radius * s)
        };
        out.push((x, y));
    }
    Ok(out)
}

/// Full rounded-rect outline (closed, y-down, origin at the
/// top-left), walking clockwise from the top edge.
pub fn rounded_rect_points10(
    width: f64,
    height: f64,
    radius: f64,
    continuous: bool,
    segments: usize,
) -> Round10Result<Vec<(f64, f64)>> {
    let r = continuous_corner_radius10(radius, width, height)?;
    let corner = corner_curve_points10(r, continuous, segments)?;
    // corner runs (0,r) -> (r,0). Walk clockwise from
    // (r, 0): top-right corner, bottom-right, bottom-left,
    // top-left, each by reflection of the base corner.
    let mut out = Vec::new();
    // Top-right: (width-r, 0) -> (width, r).
    for p in corner.iter().rev() {
        out.push((width - p.0, p.1));
    }
    // Bottom-right: (width, height-r) -> (width-r, height).
    for p in corner.iter() {
        out.push((width - p.0, height - p.1));
    }
    // Bottom-left: (r, height) -> (0, height-r).
    for p in corner.iter().rev() {
        out.push((p.0, height - p.1));
    }
    // Top-left: (0, r) -> (r, 0).
    for p in corner.iter() {
        out.push(*p);
    }
    Ok(out)
}

/// Shoelace area of a closed outline.
pub fn outline_area10(points: &[(f64, f64)]) -> f64 {
    let mut acc = 0.0;
    for i in 0..points.len() {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        acc += a.0 * b.1 - b.0 * a.1;
    }
    (acc / 2.0).abs()
}

// ---------------------------------------------------------------------
// 3D transform decomposition (CATransform3D layout)
// ---------------------------------------------------------------------

/// Row-major 4x4 in CATransform3D field order: m11..m14,
/// m21..m24, m31..m34, m41..m44. Points transform as
/// row vectors: p' = p * M, so translation lives in
/// m41..m43 and the perspective terms in m14/m24/m34.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mat4_10(pub [f64; 16]);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Decomposed10 {
    pub translation: (f64, f64, f64),
    /// Euler angles (x, y, z) in radians, applied X then Y
    /// then Z (row-vector order: Rx * Ry * Rz).
    pub rotation: (f64, f64, f64),
    pub scale: (f64, f64, f64),
    /// Perspective row (m14, m24, m34) after normalization.
    pub perspective: (f64, f64, f64),
}

impl Mat4_10 {
    pub fn identity10() -> Self {
        Mat4_10([1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0])
    }

    pub fn multiply10(&self, other: &Mat4_10) -> Mat4_10 {
        let a = &self.0;
        let b = &other.0;
        let mut out = [0.0; 16];
        for r in 0..4 {
            for c in 0..4 {
                let mut s = 0.0;
                for k in 0..4 {
                    s += a[r * 4 + k] * b[k * 4 + c];
                }
                out[r * 4 + c] = s;
            }
        }
        Mat4_10(out)
    }

    pub fn is_affine10(&self) -> bool {
        self.0[3].abs() < 1e-12 && self.0[7].abs() < 1e-12 && self.0[11].abs() < 1e-12
    }

    pub fn apply10(&self, p: (f64, f64, f64)) -> (f64, f64, f64) {
        let m = &self.0;
        let x = p.0 * m[0] + p.1 * m[4] + p.2 * m[8] + m[12];
        let y = p.0 * m[1] + p.1 * m[5] + p.2 * m[9] + m[13];
        let z = p.0 * m[2] + p.1 * m[6] + p.2 * m[10] + m[14];
        let w = p.0 * m[3] + p.1 * m[7] + p.2 * m[11] + m[15];
        if w != 0.0 && (w - 1.0).abs() > 1e-12 {
            (x / w, y / w, z / w)
        } else {
            (x, y, z)
        }
    }
}

fn rot_x10(a: f64) -> Mat4_10 {
    let (c, s) = (a.cos(), a.sin());
    Mat4_10([1.0, 0.0, 0.0, 0.0, 0.0, c, s, 0.0, 0.0, -s, c, 0.0, 0.0, 0.0, 0.0, 1.0])
}

fn rot_y10(a: f64) -> Mat4_10 {
    let (c, s) = (a.cos(), a.sin());
    Mat4_10([c, 0.0, -s, 0.0, 0.0, 1.0, 0.0, 0.0, s, 0.0, c, 0.0, 0.0, 0.0, 0.0, 1.0])
}

fn rot_z10(a: f64) -> Mat4_10 {
    let (c, s) = (a.cos(), a.sin());
    Mat4_10([c, s, 0.0, 0.0, -s, c, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0])
}

/// Compose a transform from decomposed parts:
/// M = S * Rx * Ry * Rz * T * P in row-vector order
/// (scale first, then rotate, then translate, then
/// perspective). Perspective last keeps the upper 3x3 a
/// pure scaled rotation, which is what `decompose10`
/// relies on.
pub fn compose10(d: &Decomposed10) -> Mat4_10 {
    let scale = Mat4_10([
        d.scale.0, 0.0, 0.0, 0.0, 0.0, d.scale.1, 0.0, 0.0, 0.0, 0.0, d.scale.2, 0.0, 0.0, 0.0,
        0.0, 1.0,
    ]);
    let persp = Mat4_10([
        1.0, 0.0, 0.0, d.perspective.0, 0.0, 1.0, 0.0, d.perspective.1, 0.0, 0.0, 1.0,
        d.perspective.2, 0.0, 0.0, 0.0, 1.0,
    ]);
    let trans = Mat4_10([
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, d.translation.0,
        d.translation.1, d.translation.2, 1.0,
    ]);
    scale
        .multiply10(&rot_x10(d.rotation.0))
        .multiply10(&rot_y10(d.rotation.1))
        .multiply10(&rot_z10(d.rotation.2))
        .multiply10(&trans)
        .multiply10(&persp)
}

fn det3_10(m: &[[f64; 3]; 3]) -> f64 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}

/// Decompose a transform into translation, Euler rotation,
/// scale, and perspective. Skew is not modeled: a matrix
/// whose upper 3x3 is not a scaled rotation (within
/// tolerance) is refused. A negative determinant folds into
/// a negative x scale.
pub fn decompose10(m: &Mat4_10) -> Round10Result<Decomposed10> {
    let a = &m.0;
    if a.iter().any(|v| !v.is_finite()) {
        return Err(err_transform("matrix entry is not finite"));
    }
    if a[15].abs() < 1e-12 {
        return Err(err_transform("m44 is zero; matrix is singular"));
    }
    let n: Vec<f64> = a.iter().map(|v| v / a[15]).collect();
    let translation = (n[12], n[13], n[14]);
    let persp_col = [n[3], n[7], n[11]];
    // Rows of the upper 3x3 are the images of the basis
    // vectors (row-vector convention).
    let rows = [
        [n[0], n[1], n[2]],
        [n[4], n[5], n[6]],
        [n[8], n[9], n[10]],
    ];
    let mut scale = (
        (rows[0][0].powi(2) + rows[0][1].powi(2) + rows[0][2].powi(2)).sqrt(),
        (rows[1][0].powi(2) + rows[1][1].powi(2) + rows[1][2].powi(2)).sqrt(),
        (rows[2][0].powi(2) + rows[2][1].powi(2) + rows[2][2].powi(2)).sqrt(),
    );
    if scale.0 < 1e-12 || scale.1 < 1e-12 || scale.2 < 1e-12 {
        return Err(err_transform("matrix collapses an axis; cannot decompose"));
    }
    if det3_10(&rows) < 0.0 {
        scale.0 = -scale.0;
    }
    let r = [
        [rows[0][0] / scale.0, rows[0][1] / scale.0, rows[0][2] / scale.0],
        [rows[1][0] / scale.1, rows[1][1] / scale.1, rows[1][2] / scale.1],
        [rows[2][0] / scale.2, rows[2][1] / scale.2, rows[2][2] / scale.2],
    ];
    // Orthogonality check: skew shows up as non-orthogonal
    // normalized rows.
    for (i, j) in [(0usize, 1usize), (0, 2), (1, 2)] {
        let dot = r[i][0] * r[j][0] + r[i][1] * r[j][1] + r[i][2] * r[j][2];
        if dot.abs() > 1e-6 {
            return Err(err_transform("matrix carries skew; decomposition does not model skew"));
        }
    }
    // R = Rx * Ry * Rz (row-vector). With row-vector
    // matrices: R[0][2] = -sin(y) ... derive from the
    // product: Ry*Rz rows: [cy*cz, cy*sz, -sy], then Rx
    // mixes rows 2 and 3.
    // R =
    // [ cy*cz,            cy*sz,            -sy      ]
    // [ cx*sz... use direct extraction:
    let sy = (-r[0][2]).clamp(-1.0, 1.0);
    let y = sy.asin();
    let (x, z) = if y.cos().abs() > 1e-9 {
        // r[1][2] = cx*sy? From Rx*Ry*Rz: row1 (index1) =
        // [ -cx*sz + sx*sy*cz, cx*cz + sx*sy*sz, sx*cy ]
        // row2 = [ sx*sz + cx*sy*cz, -sx*cz + cx*sy*sz, cx*cy ]
        let x = r[1][2].atan2(r[2][2]);
        let z = r[0][1].atan2(r[0][0]);
        (x, z)
    } else {
        // Gimbal lock: fold z into x.
        let x = (-r[2][1]).atan2(r[1][1]);
        (x, 0.0)
    };
    // The perspective column of the composed matrix is
    // A3 * p where A3 = diag(scale) * R, so recover p with
    // the inverse: p_j = sum_i R[i][j] * col_i / scale_i.
    // The m44 normalization scaled translation and scale by
    // 1 / (1 + t.p); undo that factor afterwards (p itself
    // is unchanged by the normalization).
    let scales = [scale.0, scale.1, scale.2];
    let mut perspective = [0.0; 3];
    for j in 0..3 {
        let mut s = 0.0;
        for i in 0..3 {
            s += r[i][j] * persp_col[i] / scales[i];
        }
        perspective[j] = s;
    }
    let t_dot_p =
        translation.0 * perspective[0] + translation.1 * perspective[1] + translation.2 * perspective[2];
    let denom = 1.0 - t_dot_p;
    if denom.abs() < 1e-12 {
        return Err(err_transform("perspective makes the matrix singular at the origin"));
    }
    let w44 = 1.0 / denom;
    Ok(Decomposed10 {
        translation: (translation.0 * w44, translation.1 * w44, translation.2 * w44),
        rotation: (x, y, z),
        scale: (scale.0 * w44, scale.1 * w44, scale.2 * w44),
        perspective: (perspective[0], perspective[1], perspective[2]),
    })
}

/// Interpolate two decomposed transforms component-wise
/// (angles take the short way around).
pub fn interpolate10(a: &Decomposed10, b: &Decomposed10, t: f64) -> Decomposed10 {
    fn ang(a: f64, b: f64, t: f64) -> f64 {
        let mut d = b - a;
        while d > std::f64::consts::PI {
            d -= std::f64::consts::TAU;
        }
        while d < -std::f64::consts::PI {
            d += std::f64::consts::TAU;
        }
        a + d * t
    }
    fn l(a: f64, b: f64, t: f64) -> f64 {
        a + (b - a) * t
    }
    Decomposed10 {
        translation: (
            l(a.translation.0, b.translation.0, t),
            l(a.translation.1, b.translation.1, t),
            l(a.translation.2, b.translation.2, t),
        ),
        rotation: (
            ang(a.rotation.0, b.rotation.0, t),
            ang(a.rotation.1, b.rotation.1, t),
            ang(a.rotation.2, b.rotation.2, t),
        ),
        scale: (l(a.scale.0, b.scale.0, t), l(a.scale.1, b.scale.1, t), l(a.scale.2, b.scale.2, t)),
        perspective: (
            l(a.perspective.0, b.perspective.0, t),
            l(a.perspective.1, b.perspective.1, t),
            l(a.perspective.2, b.perspective.2, t),
        ),
    }
}

// ---------------------------------------------------------------------
// Additive animation composition
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdditiveLayer10 {
    pub delta: f64,
    pub weight: f64,
    pub enabled: bool,
}

/// Sum weighted additive deltas onto a base scalar value.
pub fn compose_additive_scalar10(base: f64, layers: &[AdditiveLayer10]) -> f64 {
    base + layers
        .iter()
        .filter(|l| l.enabled)
        .map(|l| l.delta * l.weight)
        .sum::<f64>()
}

/// Additive composition for points, sizes, and colors.
/// Colors clamp to 0..=1 per channel after summing.
pub fn compose_additive_point10(
    base: (f64, f64),
    layers: &[((f64, f64), f64, bool)],
) -> (f64, f64) {
    let mut out = base;
    for (d, w, on) in layers {
        if *on {
            out.0 += d.0 * w;
            out.1 += d.1 * w;
        }
    }
    out
}

pub fn compose_additive_color10(
    base: (f64, f64, f64, f64),
    layers: &[((f64, f64, f64, f64), f64, bool)],
) -> (f64, f64, f64, f64) {
    let mut out = base;
    for (d, w, on) in layers {
        if *on {
            out.0 += d.0 * w;
            out.1 += d.1 * w;
            out.2 += d.2 * w;
            out.3 += d.3 * w;
        }
    }
    (
        out.0.clamp(0.0, 1.0),
        out.1.clamp(0.0, 1.0),
        out.2.clamp(0.0, 1.0),
        out.3.clamp(0.0, 1.0),
    )
}

/// Additive transform composition: each delta matrix
/// multiplies in order after the base (row-vector order),
/// weighted by interpolating the delta toward identity
/// through its decomposition.
pub fn compose_additive_transform10(
    base: &Mat4_10,
    layers: &[(Mat4_10, f64, bool)],
) -> Round10Result<Mat4_10> {
    let mut out = *base;
    let identity = Decomposed10 {
        translation: (0.0, 0.0, 0.0),
        rotation: (0.0, 0.0, 0.0),
        scale: (1.0, 1.0, 1.0),
        perspective: (0.0, 0.0, 0.0),
    };
    for (delta, weight, on) in layers {
        if !on {
            continue;
        }
        if (*weight - 1.0).abs() < 1e-12 {
            out = out.multiply10(delta);
        } else if weight.abs() < 1e-12 {
            continue;
        } else {
            let d = decompose10(delta)?;
            let partial = compose10(&interpolate10(&identity, &d, *weight));
            out = out.multiply10(&partial);
        }
    }
    Ok(out)
}

/// A stack of additive scalar animations sampled over time:
/// each layer contributes from its begin time for its
/// duration, easing linearly in and holding its final delta
/// only when `fills` is set.
#[derive(Debug, Clone, PartialEq)]
pub struct AdditiveStack10 {
    pub base: f64,
    pub layers: Vec<AdditiveAnim10>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdditiveAnim10 {
    pub begin: f64,
    pub duration: f64,
    pub delta: f64,
    pub fills: bool,
}

impl AdditiveStack10 {
    pub fn sample10(&self, t: f64) -> Round10Result<f64> {
        if !t.is_finite() {
            return Err(err_add("sample time is not finite"));
        }
        let mut out = self.base;
        for layer in &self.layers {
            if layer.duration <= 0.0 {
                return Err(err_add("additive animation duration must be positive"));
            }
            if t < layer.begin {
                continue;
            }
            let local = (t - layer.begin) / layer.duration;
            if local >= 1.0 {
                if layer.fills {
                    out += layer.delta;
                }
            } else {
                out += layer.delta * local;
            }
        }
        Ok(out)
    }

    pub fn active_count10(&self, t: f64) -> usize {
        self.layers
            .iter()
            .filter(|l| t >= l.begin && t < l.begin + l.duration)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyframes_linear_and_discrete() {
        let values = [0.0, 10.0, 30.0];
        let times = [0.0, 0.25, 1.0];
        assert_eq!(sample_keyframes10(&values, &times, KeyframePacing10::Linear, 0.125).unwrap(), 5.0);
        assert_eq!(sample_keyframes10(&values, &times, KeyframePacing10::Linear, 0.625).unwrap(), 20.0);
        assert_eq!(sample_keyframes10(&values, &times, KeyframePacing10::Discrete, 0.24).unwrap(), 0.0);
        assert_eq!(sample_keyframes10(&values, &times, KeyframePacing10::Discrete, 0.25).unwrap(), 10.0);
        assert_eq!(sample_keyframes10(&values, &times, KeyframePacing10::Discrete, 1.0).unwrap(), 30.0);
        assert!(sample_keyframes10(&values, &[0.0, 0.5], KeyframePacing10::Linear, 0.5).is_err());
        assert!(sample_keyframes10(&values, &[0.1, 0.5, 1.0], KeyframePacing10::Linear, 0.5).is_err());
        assert!(sample_keyframes10(&values, &times, KeyframePacing10::Paced, 0.5).is_err());
    }

    #[test]
    fn keyframes_cubic_passes_through_values() {
        let values = [0.0, 10.0, 10.0, 20.0];
        let times = [0.0, 1.0 / 3.0, 2.0 / 3.0, 1.0];
        for (t, want) in [(0.0, 0.0), (1.0 / 3.0, 10.0), (2.0 / 3.0, 10.0), (1.0, 20.0)] {
            let got = sample_keyframes10(&values, &times, KeyframePacing10::Cubic, t).unwrap();
            assert!((got - want).abs() < 1e-9, "t={t} got {got} want {want}");
        }
        // Between the two 10s the spline stays near 10.
        let mid = sample_keyframes10(&values, &times, KeyframePacing10::Cubic, 0.5).unwrap();
        assert!((mid - 10.0).abs() < 1.5);
    }

    #[test]
    fn paced_points_move_at_constant_speed() {
        // Segment lengths 3 and 4: paced key time at 3/7.
        let points = [(0.0, 0.0), (3.0, 0.0), (3.0, 4.0)];
        let times = paced_key_times10(&points).unwrap();
        assert!((times[1] - 3.0 / 7.0).abs() < 1e-12);
        let half = sample_points10(&points, &[], KeyframePacing10::Paced, 0.5).unwrap();
        // At t=0.5 the arc position is 3.5: 0.5 into segment 2.
        assert!((half.0 - 3.0).abs() < 1e-9 && (half.1 - 0.5).abs() < 1e-9);
        // Linear pacing with even key times moves faster on
        // the long segment.
        let lin = sample_points10(&points, &[0.0, 0.5, 1.0], KeyframePacing10::Linear, 0.5).unwrap();
        assert_eq!(lin, (3.0, 0.0));
    }

    #[test]
    fn corner_radius_clamps_and_curve_endpoints() {
        assert_eq!(continuous_corner_radius10(30.0, 100.0, 40.0).unwrap(), 20.0);
        assert_eq!(continuous_corner_radius10(-5.0, 100.0, 40.0).unwrap(), 0.0);
        let circ = corner_curve_points10(10.0, false, 8).unwrap();
        assert_eq!(circ.len(), 9);
        assert!((circ[0].0).abs() < 1e-9 && (circ[0].1 - 10.0).abs() < 1e-9);
        assert!((circ[8].0 - 10.0).abs() < 1e-9 && (circ[8].1).abs() < 1e-9);
        let cont = corner_curve_points10(10.0, true, 8).unwrap();
        // The continuous corner bulges closer to the corner
        // point (0,0) than the circle at 45 degrees.
        let mid_c = circ[4];
        let mid_s = cont[4];
        assert!(mid_s.0 < mid_c.0 && mid_s.1 < mid_c.1);
    }

    #[test]
    fn rounded_rect_area_orders() {
        let circ = rounded_rect_points10(100.0, 100.0, 20.0, false, 16).unwrap();
        let cont = rounded_rect_points10(100.0, 100.0, 20.0, true, 16).unwrap();
        let a_circ = outline_area10(&circ);
        let a_cont = outline_area10(&cont);
        // Continuous corners keep more area than circular.
        assert!(a_cont > a_circ);
        assert!(a_circ < 10000.0 && a_cont < 10000.0);
        // Circular area matches 10000 - 4*(400 - pi*100).
        let want = 10000.0 - 4.0 * (400.0 - std::f64::consts::PI * 100.0);
        assert!((a_circ - want).abs() < 5.0, "got {a_circ} want {want}");
    }

    fn sample_decomposed10() -> Decomposed10 {
        Decomposed10 {
            translation: (10.0, -4.0, 2.5),
            rotation: (0.3, -0.2, 0.5),
            scale: (2.0, 0.5, 1.5),
            perspective: (0.0, 0.0, -0.001),
        }
    }

    #[test]
    fn transform_round_trips() {
        let d = sample_decomposed10();
        let m = compose10(&d);
        let back = decompose10(&m).unwrap();
        assert!((back.translation.0 - 10.0).abs() < 1e-9);
        assert!((back.translation.1 + 4.0).abs() < 1e-9);
        assert!((back.scale.0 - 2.0).abs() < 1e-9);
        assert!((back.scale.1 - 0.5).abs() < 1e-9);
        assert!((back.scale.2 - 1.5).abs() < 1e-9);
        assert!((back.rotation.0 - 0.3).abs() < 1e-9);
        assert!((back.rotation.1 + 0.2).abs() < 1e-9);
        assert!((back.rotation.2 - 0.5).abs() < 1e-9);
        assert!((back.perspective.2 + 0.001).abs() < 1e-12);
        let m2 = compose10(&back);
        for i in 0..16 {
            assert!((m.0[i] - m2.0[i]).abs() < 1e-9, "entry {i}");
        }
    }

    #[test]
    fn transform_apply_and_affine() {
        let m = compose10(&sample_decomposed10());
        assert!(!m.is_affine10());
        let t_only = compose10(&Decomposed10 {
            translation: (5.0, 6.0, 7.0),
            rotation: (0.0, 0.0, 0.0),
            scale: (1.0, 1.0, 1.0),
            perspective: (0.0, 0.0, 0.0),
        });
        assert!(t_only.is_affine10());
        assert_eq!(t_only.apply10((1.0, 2.0, 3.0)), (6.0, 8.0, 10.0));
        // Skew is refused.
        let mut skewed = Mat4_10::identity10();
        skewed.0[1] = 0.5;
        assert!(decompose10(&skewed).is_err());
        // Mirrored x folds into negative scale.
        let mirror = compose10(&Decomposed10 {
            translation: (0.0, 0.0, 0.0),
            rotation: (0.0, 0.0, 0.0),
            scale: (-1.0, 1.0, 1.0),
            perspective: (0.0, 0.0, 0.0),
        });
        let back = decompose10(&mirror).unwrap();
        assert!(back.scale.0 < 0.0);
    }

    #[test]
    fn transform_interpolation_takes_short_angle() {
        let a = Decomposed10 {
            translation: (0.0, 0.0, 0.0),
            rotation: (0.0, 0.0, 3.0),
            scale: (1.0, 1.0, 1.0),
            perspective: (0.0, 0.0, 0.0),
        };
        let b = Decomposed10 { rotation: (0.0, 0.0, -3.0), ..a };
        let mid = interpolate10(&a, &b, 0.5);
        // Short way from 3.0 to -3.0 passes through pi.
        assert!((mid.rotation.2.abs() - std::f64::consts::PI).abs() < 1e-9);
    }

    #[test]
    fn additive_scalar_point_color() {
        let layers = [
            AdditiveLayer10 { delta: 10.0, weight: 0.5, enabled: true },
            AdditiveLayer10 { delta: 4.0, weight: 1.0, enabled: false },
            AdditiveLayer10 { delta: -2.0, weight: 2.0, enabled: true },
        ];
        assert_eq!(compose_additive_scalar10(100.0, &layers), 101.0);
        let p = compose_additive_point10((1.0, 2.0), &[((3.0, -1.0), 0.5, true), ((9.0, 9.0), 1.0, false)]);
        assert_eq!(p, (2.5, 1.5));
        let c = compose_additive_color10(
            (0.9, 0.1, 0.5, 1.0),
            &[((0.5, -0.5, 0.0, 0.5), 1.0, true)],
        );
        assert_eq!(c, (1.0, 0.0, 0.5, 1.0));
    }

    #[test]
    fn additive_transform_and_stack() {
        let base = Mat4_10::identity10();
        let shift = compose10(&Decomposed10 {
            translation: (10.0, 0.0, 0.0),
            rotation: (0.0, 0.0, 0.0),
            scale: (1.0, 1.0, 1.0),
            perspective: (0.0, 0.0, 0.0),
        });
        let half = compose_additive_transform10(&base, &[(shift, 0.5, true)]).unwrap();
        assert_eq!(half.apply10((0.0, 0.0, 0.0)), (5.0, 0.0, 0.0));
        let full = compose_additive_transform10(&base, &[(shift, 1.0, true), (shift, 1.0, false)]).unwrap();
        assert_eq!(full.apply10((0.0, 0.0, 0.0)), (10.0, 0.0, 0.0));

        let stack = AdditiveStack10 {
            base: 50.0,
            layers: vec![
                AdditiveAnim10 { begin: 0.0, duration: 2.0, delta: 20.0, fills: true },
                AdditiveAnim10 { begin: 1.0, duration: 1.0, delta: -10.0, fills: false },
            ],
        };
        assert_eq!(stack.sample10(0.0).unwrap(), 50.0);
        assert_eq!(stack.sample10(1.0).unwrap(), 60.0);
        assert_eq!(stack.sample10(1.5).unwrap(), 60.0);
        assert_eq!(stack.sample10(3.0).unwrap(), 70.0);
        assert_eq!(stack.active_count10(1.5), 2);
        assert_eq!(stack.active_count10(3.0), 0);
    }
}
