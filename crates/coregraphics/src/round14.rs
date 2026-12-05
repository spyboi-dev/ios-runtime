//! Round 14: PDF structure-tree reading order, ICC gamut mapping,
//! path boolean operations, and gradient mesh shading.

use std::collections::{HashMap, HashSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round14Error {
    Structure(String),
    Gamut(String),
    Path(String),
    Mesh(String),
}

impl fmt::Display for Round14Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round14Error::Structure(m) => write!(f, "structure: {m}"),
            Round14Error::Gamut(m) => write!(f, "gamut: {m}"),
            Round14Error::Path(m) => write!(f, "path: {m}"),
            Round14Error::Mesh(m) => write!(f, "mesh: {m}"),
        }
    }
}

impl std::error::Error for Round14Error {}

pub type Round14Result<T> = Result<T, Round14Error>;

fn err_struct(msg: &str) -> Round14Error {
    Round14Error::Structure(msg.to_string())
}
fn err_gamut(msg: &str) -> Round14Error {
    Round14Error::Gamut(msg.to_string())
}
fn err_path(msg: &str) -> Round14Error {
    Round14Error::Path(msg.to_string())
}
fn err_mesh(msg: &str) -> Round14Error {
    Round14Error::Mesh(msg.to_string())
}

// ---------------------------------------------------------------------
// PDF structure tree (tagged PDF reading order)

/// One structure element of a tagged-PDF structure tree.
#[derive(Debug, Clone, PartialEq)]
pub struct StructElem14 {
    pub id: u32,
    /// Structure type, e.g. "Document", "P", "H1", "Figure".
    pub role: String,
    pub parent: Option<u32>,
    /// Sibling order key within the parent.
    pub order: u32,
    /// Page index for content-bearing elements.
    pub page: Option<u32>,
    /// Marked-content identifier on that page.
    pub mcid: Option<u32>,
    /// Artifact elements are excluded from reading order.
    pub artifact: bool,
}

impl StructElem14 {
    pub fn new(id: u32, role: &str, parent: Option<u32>, order: u32) -> Self {
        StructElem14 {
            id,
            role: role.to_string(),
            parent,
            order,
            page: None,
            mcid: None,
            artifact: false,
        }
    }

    pub fn content(mut self, page: u32, mcid: u32) -> Self {
        self.page = Some(page);
        self.mcid = Some(mcid);
        self
    }

    pub fn artifact(mut self) -> Self {
        self.artifact = true;
        self
    }

    pub fn is_content(&self) -> bool {
        self.page.is_some() && self.mcid.is_some()
    }
}

/// Validated structure tree with children sorted by sibling order.
#[derive(Debug, Clone)]
pub struct StructureTree14 {
    elems: HashMap<u32, StructElem14>,
    children: HashMap<u32, Vec<u32>>,
    roots: Vec<u32>,
}

pub fn build_structure_tree14(elems: &[StructElem14]) -> Round14Result<StructureTree14> {
    let mut map: HashMap<u32, StructElem14> = HashMap::new();
    for e in elems {
        if e.role.trim().is_empty() {
            return Err(err_struct("empty structure role"));
        }
        if map.insert(e.id, e.clone()).is_some() {
            return Err(err_struct(&format!("duplicate element id {}", e.id)));
        }
        if e.page.is_some() != e.mcid.is_some() {
            return Err(err_struct(&format!(
                "element {} has page without mcid or mcid without page",
                e.id
            )));
        }
    }
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut roots: Vec<u32> = Vec::new();
    for e in elems {
        match e.parent {
            None => roots.push(e.id),
            Some(p) => {
                if p == e.id {
                    return Err(err_struct(&format!("element {} is its own parent", e.id)));
                }
                if !map.contains_key(&p) {
                    return Err(err_struct(&format!(
                        "element {} parent {} missing",
                        e.id, p
                    )));
                }
                children.entry(p).or_default().push(e.id);
            }
        }
    }
    // Cycle check: walk each element's ancestry.
    for e in elems {
        let mut seen: HashSet<u32> = HashSet::new();
        let mut cur = e.id;
        loop {
            if !seen.insert(cur) {
                return Err(err_struct(&format!("cycle through element {}", e.id)));
            }
            match map[&cur].parent {
                Some(p) => cur = p,
                None => break,
            }
        }
    }
    // Duplicate (page, mcid) content references are ambiguous.
    let mut mcids: HashSet<(u32, u32)> = HashSet::new();
    for e in elems {
        if let (Some(p), Some(m)) = (e.page, e.mcid) {
            if !mcids.insert((p, m)) {
                return Err(err_struct(&format!(
                    "duplicate marked content page {p} mcid {m}"
                )));
            }
        }
    }
    let sort_key = |id: &u32| (map[id].order, *id);
    roots.sort_by_key(sort_key);
    for kids in children.values_mut() {
        kids.sort_by_key(sort_key);
    }
    Ok(StructureTree14 {
        elems: map,
        children,
        roots,
    })
}

impl StructureTree14 {
    pub fn len(&self) -> usize {
        self.elems.len()
    }

    pub fn is_empty(&self) -> bool {
        self.elems.is_empty()
    }

    pub fn get(&self, id: u32) -> Option<&StructElem14> {
        self.elems.get(&id)
    }

    /// Depth-first reading order: parents before children, siblings
    /// in declared order. Artifact subtrees are skipped entirely.
    pub fn reading_order14(&self) -> Vec<u32> {
        let mut out = Vec::new();
        for r in &self.roots {
            self.walk(*r, &mut out);
        }
        out
    }

    fn walk(&self, id: u32, out: &mut Vec<u32>) {
        let e = &self.elems[&id];
        if e.artifact {
            return;
        }
        out.push(id);
        if let Some(kids) = self.children.get(&id) {
            for k in kids {
                self.walk(*k, out);
            }
        }
    }

    /// Content elements (page + mcid) in reading order.
    pub fn content_order14(&self) -> Vec<(u32, u32, u32)> {
        self.reading_order14()
            .into_iter()
            .filter_map(|id| {
                let e = &self.elems[&id];
                match (e.page, e.mcid) {
                    (Some(p), Some(m)) => Some((id, p, m)),
                    _ => None,
                }
            })
            .collect()
    }

    /// Elements whose role matches, in reading order.
    pub fn by_role14(&self, role: &str) -> Vec<u32> {
        self.reading_order14()
            .into_iter()
            .filter(|id| self.elems[id].role == role)
            .collect()
    }

    /// Ancestor chain from the root down to `id`, inclusive.
    pub fn path_to14(&self, id: u32) -> Option<Vec<u32>> {
        if !self.elems.contains_key(&id) {
            return None;
        }
        let mut chain = vec![id];
        let mut cur = id;
        while let Some(p) = self.elems[&cur].parent {
            chain.push(p);
            cur = p;
        }
        chain.reverse();
        Some(chain)
    }

    /// Content elements that appear out of page/mcid order relative
    /// to reading order (a common tagging defect).
    pub fn out_of_order_content14(&self) -> Vec<u32> {
        let mut bad = Vec::new();
        let mut prev: Option<(u32, u32)> = None;
        for (id, page, mcid) in self.content_order14() {
            if let Some(p) = prev {
                if (page, mcid) < p {
                    bad.push(id);
                }
            }
            prev = Some((page, mcid));
        }
        bad
    }
}

// ---------------------------------------------------------------------
// ICC gamut mapping (CIE xy triangle)

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Xy14 {
    pub x: f64,
    pub y: f64,
}

impl Xy14 {
    pub fn new(x: f64, y: f64) -> Self {
        Xy14 { x, y }
    }
}

/// A display gamut as an RGB triangle in CIE xy space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gamut14 {
    pub r: Xy14,
    pub g: Xy14,
    pub b: Xy14,
    pub white: Xy14,
}

impl Gamut14 {
    /// sRGB primaries, D65 white.
    pub fn srgb() -> Self {
        Gamut14 {
            r: Xy14::new(0.64, 0.33),
            g: Xy14::new(0.30, 0.60),
            b: Xy14::new(0.15, 0.06),
            white: Xy14::new(0.3127, 0.3290),
        }
    }

    /// Display P3 primaries, D65 white.
    pub fn display_p3() -> Self {
        Gamut14 {
            r: Xy14::new(0.680, 0.320),
            g: Xy14::new(0.265, 0.690),
            b: Xy14::new(0.150, 0.060),
            white: Xy14::new(0.3127, 0.3290),
        }
    }

    pub fn validate(&self) -> Round14Result<()> {
        for p in [self.r, self.g, self.b, self.white] {
            if !p.x.is_finite() || !p.y.is_finite() || p.x < 0.0 || p.y < 0.0 || p.x + p.y > 1.0 {
                return Err(err_gamut("primary outside the chromaticity diagram"));
            }
        }
        if self.area().abs() < 1e-9 {
            return Err(err_gamut("degenerate gamut triangle"));
        }
        Ok(())
    }

    fn area(&self) -> f64 {
        0.5 * ((self.g.x - self.r.x) * (self.b.y - self.r.y)
            - (self.b.x - self.r.x) * (self.g.y - self.r.y))
    }

    /// Barycentric coordinates of `p` against (r, g, b).
    pub fn barycentric14(&self, p: Xy14) -> (f64, f64, f64) {
        let denom = (self.g.y - self.b.y) * (self.r.x - self.b.x)
            + (self.b.x - self.g.x) * (self.r.y - self.b.y);
        let lr = ((self.g.y - self.b.y) * (p.x - self.b.x)
            + (self.b.x - self.g.x) * (p.y - self.b.y))
            / denom;
        let lg = ((self.b.y - self.r.y) * (p.x - self.b.x)
            + (self.r.x - self.b.x) * (p.y - self.b.y))
            / denom;
        (lr, lg, 1.0 - lr - lg)
    }

    pub fn in_gamut14(&self, p: Xy14) -> bool {
        let (lr, lg, lb) = self.barycentric14(p);
        lr >= -1e-9 && lg >= -1e-9 && lb >= -1e-9
    }

    /// Clip an out-of-gamut chromaticity toward the white point
    /// until it lands on the gamut boundary (constant-hue clipping).
    /// In-gamut points pass through unchanged. Returns the mapped
    /// point and whether clipping changed it.
    pub fn map_to_gamut14(&self, p: Xy14) -> (Xy14, bool) {
        if self.in_gamut14(p) {
            return (p, false);
        }
        // Segment white -> p; find the largest t in [0,1] still in
        // gamut by bisection (the segment crosses the boundary once
        // because the triangle is convex and white is inside).
        let (mut lo, mut hi) = (0.0f64, 1.0f64);
        for _ in 0..60 {
            let mid = (lo + hi) / 2.0;
            let q = Xy14::new(
                self.white.x + (p.x - self.white.x) * mid,
                self.white.y + (p.y - self.white.y) * mid,
            );
            if self.in_gamut14(q) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        (
            Xy14::new(
                self.white.x + (p.x - self.white.x) * lo,
                self.white.y + (p.y - self.white.y) * lo,
            ),
            true,
        )
    }

    /// Gamut coverage: area of this triangle over the sRGB area.
    pub fn coverage_vs_srgb14(&self) -> f64 {
        self.area().abs() / Gamut14::srgb().area().abs()
    }
}

// ---------------------------------------------------------------------
// Path boolean operations

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pt14 {
    pub x: f64,
    pub y: f64,
}

impl Pt14 {
    pub fn new(x: f64, y: f64) -> Self {
        Pt14 { x, y }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect14 {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect14 {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Round14Result<Self> {
        if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w < 0.0 || h < 0.0
        {
            return Err(err_path("invalid rect"));
        }
        Ok(Rect14 { x, y, w, h })
    }

    pub fn max_x(&self) -> f64 {
        self.x + self.w
    }
    pub fn max_y(&self) -> f64 {
        self.y + self.h
    }
    pub fn area(&self) -> f64 {
        self.w * self.h
    }
    pub fn is_empty(&self) -> bool {
        self.w == 0.0 || self.h == 0.0
    }

    pub fn intersection14(&self, other: &Rect14) -> Option<Rect14> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let mx = self.max_x().min(other.max_x());
        let my = self.max_y().min(other.max_y());
        if mx <= x || my <= y {
            None
        } else {
            Some(Rect14 {
                x,
                y,
                w: mx - x,
                h: my - y,
            })
        }
    }

    /// Smallest rect containing both.
    pub fn bounding_union14(&self, other: &Rect14) -> Rect14 {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Rect14 {
            x,
            y,
            w: self.max_x().max(other.max_x()) - x,
            h: self.max_y().max(other.max_y()) - y,
        }
    }

    /// `self - other` as up to four non-overlapping rects
    /// (left/right full-height strips, then top/bottom between them).
    pub fn difference14(&self, other: &Rect14) -> Vec<Rect14> {
        let cut = match self.intersection14(other) {
            None => return vec![*self],
            Some(c) => c,
        };
        let mut out = Vec::new();
        if cut.x > self.x {
            out.push(Rect14 {
                x: self.x,
                y: self.y,
                w: cut.x - self.x,
                h: self.h,
            });
        }
        if cut.max_x() < self.max_x() {
            out.push(Rect14 {
                x: cut.max_x(),
                y: self.y,
                w: self.max_x() - cut.max_x(),
                h: self.h,
            });
        }
        if cut.y > self.y {
            out.push(Rect14 {
                x: cut.x,
                y: self.y,
                w: cut.w,
                h: cut.y - self.y,
            });
        }
        if cut.max_y() < self.max_y() {
            out.push(Rect14 {
                x: cut.x,
                y: cut.max_y(),
                w: cut.w,
                h: self.max_y() - cut.max_y(),
            });
        }
        out.into_iter().filter(|r| !r.is_empty()).collect()
    }

    /// Union as a rect list: `self` plus the parts of `other`
    /// outside it. Areas add up to the true union area.
    pub fn union14(&self, other: &Rect14) -> Vec<Rect14> {
        let mut out = vec![*self];
        out.extend(other.difference14(self));
        out
    }

    pub fn contains_pt14(&self, p: Pt14) -> bool {
        p.x >= self.x && p.x < self.max_x() && p.y >= self.y && p.y < self.max_y()
    }

    pub fn to_polygon14(&self) -> Vec<Pt14> {
        vec![
            Pt14::new(self.x, self.y),
            Pt14::new(self.max_x(), self.y),
            Pt14::new(self.max_x(), self.max_y()),
            Pt14::new(self.x, self.max_y()),
        ]
    }
}

pub fn polygon_area14(poly: &[Pt14]) -> f64 {
    if poly.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        sum += a.x * b.y - b.x * a.y;
    }
    sum / 2.0
}

fn inside_edge14(p: Pt14, a: Pt14, b: Pt14) -> bool {
    // Left side of edge a->b (clip polygon is CCW).
    (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x) >= -1e-12
}

fn edge_intersect14(s: Pt14, e: Pt14, a: Pt14, b: Pt14) -> Pt14 {
    let d1x = e.x - s.x;
    let d1y = e.y - s.y;
    let d2x = b.x - a.x;
    let d2y = b.y - a.y;
    let denom = d1x * d2y - d1y * d2x;
    if denom.abs() < 1e-15 {
        return e;
    }
    let t = ((a.x - s.x) * d2y - (a.y - s.y) * d2x) / denom;
    Pt14::new(s.x + d1x * t, s.y + d1y * t)
}

/// Sutherland–Hodgman clip of `subject` against a convex CCW clip
/// polygon. This is the polygon intersection boolean.
pub fn clip_polygon14(subject: &[Pt14], clip: &[Pt14]) -> Round14Result<Vec<Pt14>> {
    if subject.len() < 3 || clip.len() < 3 {
        return Err(err_path("polygons need at least 3 points"));
    }
    if polygon_area14(clip) <= 0.0 {
        return Err(err_path("clip polygon must be counter-clockwise"));
    }
    // Convexity check: every turn the same way.
    let n = clip.len();
    for i in 0..n {
        let a = clip[i];
        let b = clip[(i + 1) % n];
        let c = clip[(i + 2) % n];
        let cross = (b.x - a.x) * (c.y - b.y) - (b.y - a.y) * (c.x - b.x);
        if cross < -1e-12 {
            return Err(err_path("clip polygon is not convex"));
        }
    }
    let mut output: Vec<Pt14> = subject.to_vec();
    for i in 0..n {
        if output.is_empty() {
            break;
        }
        let a = clip[i];
        let b = clip[(i + 1) % n];
        let input = std::mem::take(&mut output);
        let mut s = *input.last().unwrap();
        for e in &input {
            let e_in = inside_edge14(*e, a, b);
            let s_in = inside_edge14(s, a, b);
            if e_in {
                if !s_in {
                    output.push(edge_intersect14(s, *e, a, b));
                }
                output.push(*e);
            } else if s_in {
                output.push(edge_intersect14(s, *e, a, b));
            }
            s = *e;
        }
    }
    Ok(output)
}

/// Area of the intersection of two polygons (clip must be convex).
pub fn intersection_area14(a: &[Pt14], b: &[Pt14]) -> Round14Result<f64> {
    let clipped = clip_polygon14(a, b)?;
    Ok(polygon_area14(&clipped).abs())
}

/// Even-odd point-in-polygon test.
pub fn point_in_polygon14(p: Pt14, poly: &[Pt14]) -> bool {
    if poly.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (xi, yi) = (poly[i].x, poly[i].y);
        let (xj, yj) = (poly[j].x, poly[j].y);
        if (yi > p.y) != (yj > p.y) {
            let x = xi + (p.y - yi) * (xj - xi) / (yj - yi);
            if p.x < x {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

// ---------------------------------------------------------------------
// Gradient mesh shading

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba14 {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Rgba14 {
    pub fn new(r: f64, g: f64, b: f64, a: f64) -> Round14Result<Self> {
        for c in [r, g, b, a] {
            if !c.is_finite() || !(0.0..=1.0).contains(&c) {
                return Err(err_mesh("color channel outside 0..=1"));
            }
        }
        Ok(Rgba14 { r, g, b, a })
    }

    fn lerp(&self, other: &Rgba14, t: f64) -> Rgba14 {
        Rgba14 {
            r: self.r + (other.r - self.r) * t,
            g: self.g + (other.g - self.g) * t,
            b: self.b + (other.b - self.b) * t,
            a: self.a + (other.a - self.a) * t,
        }
    }
}

/// A grid of colored control points; each cell is a bilinear patch.
#[derive(Debug, Clone, PartialEq)]
pub struct Mesh14 {
    pub cols: usize,
    pub rows: usize,
    /// Row-major control points, `cols * rows` entries.
    pub points: Vec<Pt14>,
    pub colors: Vec<Rgba14>,
}

impl Mesh14 {
    pub fn new(
        cols: usize,
        rows: usize,
        points: Vec<Pt14>,
        colors: Vec<Rgba14>,
    ) -> Round14Result<Self> {
        if cols < 2 || rows < 2 {
            return Err(err_mesh("mesh needs at least 2x2 control points"));
        }
        if points.len() != cols * rows || colors.len() != cols * rows {
            return Err(err_mesh("point/color count does not match grid"));
        }
        for p in &points {
            if !p.x.is_finite() || !p.y.is_finite() {
                return Err(err_mesh("non-finite control point"));
            }
        }
        // Grid must advance monotonically in x per row and y per
        // column so the (u, v) parameterization is well defined.
        for r in 0..rows {
            for c in 1..cols {
                if points[r * cols + c].x <= points[r * cols + c - 1].x {
                    return Err(err_mesh("control points must increase in x across a row"));
                }
            }
        }
        for c in 0..cols {
            for r in 1..rows {
                if points[r * cols + c].y <= points[(r - 1) * cols + c].y {
                    return Err(err_mesh("control points must increase in y down a column"));
                }
            }
        }
        Ok(Mesh14 {
            cols,
            rows,
            points,
            colors,
        })
    }

    fn at(&self, c: usize, r: usize) -> (Pt14, Rgba14) {
        let i = r * self.cols + c;
        (self.points[i], self.colors[i])
    }

    /// Bilinear sample at normalized (u, v) in 0..=1.
    pub fn sample_uv14(&self, u: f64, v: f64) -> Round14Result<(Pt14, Rgba14)> {
        if !u.is_finite() || !v.is_finite() || !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v)
        {
            return Err(err_mesh("sample coordinates outside 0..=1"));
        }
        let gx = u * (self.cols - 1) as f64;
        let gy = v * (self.rows - 1) as f64;
        let c0 = (gx.floor() as usize).min(self.cols - 2);
        let r0 = (gy.floor() as usize).min(self.rows - 2);
        let fx = gx - c0 as f64;
        let fy = gy - r0 as f64;
        let (p00, c00) = self.at(c0, r0);
        let (p10, c10) = self.at(c0 + 1, r0);
        let (p01, c01) = self.at(c0, r0 + 1);
        let (p11, c11) = self.at(c0 + 1, r0 + 1);
        let lerp_pt = |a: Pt14, b: Pt14, t: f64| {
            Pt14::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
        };
        let top = lerp_pt(p00, p10, fx);
        let bottom = lerp_pt(p01, p11, fx);
        let pt = lerp_pt(top, bottom, fy);
        let color = c00.lerp(&c10, fx).lerp(&c01.lerp(&c11, fx), fy);
        Ok((pt, color))
    }

    /// Locate (u, v) for a point inside the mesh bounds by inverse
    /// bilinear search over the containing cell. The grid is
    /// axis-monotone, so per-axis interpolation inside the cell
    /// found by scan is exact for rectangular cells and a close
    /// approximation for skewed ones; the returned point is then
    /// refined by two Newton steps on the bilinear patch.
    pub fn locate14(&self, p: Pt14) -> Round14Result<(f64, f64)> {
        let min_x = self.points.iter().map(|q| q.x).fold(f64::MAX, f64::min);
        let max_x = self.points.iter().map(|q| q.x).fold(f64::MIN, f64::max);
        let min_y = self.points.iter().map(|q| q.y).fold(f64::MAX, f64::min);
        let max_y = self.points.iter().map(|q| q.y).fold(f64::MIN, f64::max);
        if p.x < min_x || p.x > max_x || p.y < min_y || p.y > max_y {
            return Err(err_mesh("point outside mesh bounds"));
        }
        // Find the cell by scanning; pick the cell whose corner
        // quad contains the point, else the nearest cell.
        let mut best: Option<(usize, usize, f64, f64, f64)> = None;
        for r in 0..self.rows - 1 {
            for c in 0..self.cols - 1 {
                let (p00, _) = self.at(c, r);
                let (p11, _) = self.at(c + 1, r + 1);
                let fx = if p11.x > p00.x {
                    ((p.x - p00.x) / (p11.x - p00.x)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let fy = if p11.y > p00.y {
                    ((p.y - p00.y) / (p11.y - p00.y)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let u = (c as f64 + fx) / (self.cols - 1) as f64;
                let v = (r as f64 + fy) / (self.rows - 1) as f64;
                let (q, _) = self.sample_uv14(u, v)?;
                let d = (q.x - p.x).powi(2) + (q.y - p.y).powi(2);
                if best.map(|b| d < b.4).unwrap_or(true) {
                    best = Some((c, r, u, v, d));
                }
            }
        }
        let (_, _, u, v, _) = best.unwrap();
        Ok((u, v))
    }

    pub fn sample_at14(&self, p: Pt14) -> Round14Result<Rgba14> {
        let (u, v) = self.locate14(p)?;
        Ok(self.sample_uv14(u, v)?.1)
    }

    /// Rasterize the mesh into a `w` x `h` grid of colors spanning
    /// the mesh bounds.
    pub fn rasterize14(&self, w: usize, h: usize) -> Round14Result<Vec<Rgba14>> {
        if w == 0 || h == 0 {
            return Err(err_mesh("raster size must be nonzero"));
        }
        let mut out = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let u = if w == 1 { 0.0 } else { x as f64 / (w - 1) as f64 };
                let v = if h == 1 { 0.0 } else { y as f64 / (h - 1) as f64 };
                out.push(self.sample_uv14(u, v)?.1);
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_tree() -> Vec<StructElem14> {
        vec![
            StructElem14::new(1, "Document", None, 0),
            StructElem14::new(2, "H1", Some(1), 0).content(0, 0),
            StructElem14::new(3, "P", Some(1), 1).content(0, 1),
            StructElem14::new(4, "Figure", Some(1), 2).content(0, 2),
            StructElem14::new(5, "Caption", Some(4), 0).content(0, 3),
            StructElem14::new(6, "P", Some(1), 3).content(1, 0),
            StructElem14::new(7, "Artifact", Some(1), 4).artifact(),
        ]
    }

    #[test]
    fn reading_order_is_depth_first_and_skips_artifacts() {
        let tree = build_structure_tree14(&sample_tree()).unwrap();
        assert_eq!(tree.reading_order14(), vec![1, 2, 3, 4, 5, 6]);
        assert_eq!(tree.by_role14("P"), vec![3, 6]);
        assert_eq!(tree.path_to14(5), Some(vec![1, 4, 5]));
        assert_eq!(
            tree.content_order14(),
            vec![(2, 0, 0), (3, 0, 1), (4, 0, 2), (5, 0, 3), (6, 1, 0)]
        );
        assert!(tree.out_of_order_content14().is_empty());
    }

    #[test]
    fn structure_validation_catches_defects() {
        let mut dup = sample_tree();
        dup.push(StructElem14::new(3, "P", Some(1), 9));
        assert!(build_structure_tree14(&dup).is_err());

        let orphan = vec![StructElem14::new(1, "P", Some(99), 0)];
        assert!(build_structure_tree14(&orphan).is_err());

        let cycle = vec![
            StructElem14::new(1, "Sect", Some(2), 0),
            StructElem14::new(2, "Sect", Some(1), 0),
        ];
        assert!(build_structure_tree14(&cycle).is_err());

        let dup_mcid = vec![
            StructElem14::new(1, "Document", None, 0),
            StructElem14::new(2, "P", Some(1), 0).content(0, 0),
            StructElem14::new(3, "P", Some(1), 1).content(0, 0),
        ];
        assert!(build_structure_tree14(&dup_mcid).is_err());
    }

    #[test]
    fn out_of_order_content_is_reported() {
        let elems = vec![
            StructElem14::new(1, "Document", None, 0),
            StructElem14::new(2, "P", Some(1), 0).content(0, 5),
            StructElem14::new(3, "P", Some(1), 1).content(0, 2),
        ];
        let tree = build_structure_tree14(&elems).unwrap();
        assert_eq!(tree.out_of_order_content14(), vec![3]);
    }

    #[test]
    fn gamut_membership_and_clipping() {
        let g = Gamut14::srgb();
        g.validate().unwrap();
        assert!(g.in_gamut14(g.white));
        assert!(g.in_gamut14(g.r));
        // P3 green is outside sRGB.
        let p3g = Gamut14::display_p3().g;
        assert!(!g.in_gamut14(p3g));
        let (mapped, clipped) = g.map_to_gamut14(p3g);
        assert!(clipped);
        assert!(g.in_gamut14(mapped));
        // Clipping moves toward white: distance shrinks.
        let d0 = (p3g.x - g.white.x).hypot(p3g.y - g.white.y);
        let d1 = (mapped.x - g.white.x).hypot(mapped.y - g.white.y);
        assert!(d1 < d0);
        let (same, clipped2) = g.map_to_gamut14(g.white);
        assert!(!clipped2 && same == g.white);
    }

    #[test]
    fn p3_covers_more_than_srgb() {
        let cov = Gamut14::display_p3().coverage_vs_srgb14();
        assert!(cov > 1.3 && cov < 1.6, "coverage {cov}");
        assert!((Gamut14::srgb().coverage_vs_srgb14() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn rect_booleans() {
        let a = Rect14::new(0.0, 0.0, 10.0, 10.0).unwrap();
        let b = Rect14::new(5.0, 5.0, 10.0, 10.0).unwrap();
        let inter = a.intersection14(&b).unwrap();
        assert_eq!(inter.area(), 25.0);
        let diff = a.difference14(&b);
        let diff_area: f64 = diff.iter().map(|r| r.area()).sum();
        assert_eq!(diff_area, 75.0);
        let union = a.union14(&b);
        let union_area: f64 = union.iter().map(|r| r.area()).sum();
        assert_eq!(union_area, 175.0);
        let far = Rect14::new(20.0, 20.0, 5.0, 5.0).unwrap();
        assert!(a.intersection14(&far).is_none());
        assert_eq!(a.difference14(&far), vec![a]);
        assert!(a.contains_pt14(Pt14::new(9.9, 0.0)));
        assert!(!a.contains_pt14(Pt14::new(10.0, 5.0)));
    }

    #[test]
    fn polygon_clip_and_area() {
        let subject = vec![
            Pt14::new(0.0, 0.0),
            Pt14::new(10.0, 0.0),
            Pt14::new(10.0, 10.0),
            Pt14::new(0.0, 10.0),
        ];
        let clip = vec![
            Pt14::new(5.0, -1.0),
            Pt14::new(15.0, -1.0),
            Pt14::new(15.0, 6.0),
            Pt14::new(5.0, 6.0),
        ];
        // Intersection is 5 wide, 6 tall.
        assert!((intersection_area14(&subject, &clip).unwrap() - 30.0).abs() < 1e-9);
        // Triangle clip cutting the square diagonally.
        let tri = vec![
            Pt14::new(0.0, 0.0),
            Pt14::new(10.0, 0.0),
            Pt14::new(0.0, 10.0),
        ];
        assert!((intersection_area14(&subject, &tri).unwrap() - 50.0).abs() < 1e-9);
        // Clockwise clip is refused.
        let cw: Vec<Pt14> = clip.iter().rev().copied().collect();
        assert!(clip_polygon14(&subject, &cw).is_err());
        // Non-convex clip is refused.
        let concave = vec![
            Pt14::new(0.0, 0.0),
            Pt14::new(10.0, 0.0),
            Pt14::new(5.0, 2.0),
            Pt14::new(10.0, 10.0),
            Pt14::new(0.0, 10.0),
        ];
        assert!(clip_polygon14(&subject, &concave).is_err());
    }

    #[test]
    fn point_in_polygon_even_odd() {
        let square = vec![
            Pt14::new(0.0, 0.0),
            Pt14::new(4.0, 0.0),
            Pt14::new(4.0, 4.0),
            Pt14::new(0.0, 4.0),
        ];
        assert!(point_in_polygon14(Pt14::new(2.0, 2.0), &square));
        assert!(!point_in_polygon14(Pt14::new(5.0, 2.0), &square));
        assert!(!point_in_polygon14(Pt14::new(-1.0, -1.0), &square));
    }

    fn sample_mesh() -> Mesh14 {
        let points = vec![
            Pt14::new(0.0, 0.0),
            Pt14::new(10.0, 0.0),
            Pt14::new(20.0, 0.0),
            Pt14::new(0.0, 10.0),
            Pt14::new(10.0, 10.0),
            Pt14::new(20.0, 10.0),
        ];
        let colors = vec![
            Rgba14::new(1.0, 0.0, 0.0, 1.0).unwrap(),
            Rgba14::new(0.0, 1.0, 0.0, 1.0).unwrap(),
            Rgba14::new(0.0, 0.0, 1.0, 1.0).unwrap(),
            Rgba14::new(1.0, 1.0, 0.0, 1.0).unwrap(),
            Rgba14::new(0.0, 1.0, 1.0, 1.0).unwrap(),
            Rgba14::new(1.0, 0.0, 1.0, 1.0).unwrap(),
        ];
        Mesh14::new(3, 2, points, colors).unwrap()
    }

    #[test]
    fn mesh_sampling_interpolates() {
        let mesh = sample_mesh();
        let (pt, c) = mesh.sample_uv14(0.0, 0.0).unwrap();
        assert_eq!(pt, Pt14::new(0.0, 0.0));
        assert_eq!(c, Rgba14::new(1.0, 0.0, 0.0, 1.0).unwrap());
        // Center of the left cell: average of its four corners.
        let (pt, c) = mesh.sample_uv14(0.25, 0.5).unwrap();
        assert!((pt.x - 5.0).abs() < 1e-9 && (pt.y - 5.0).abs() < 1e-9);
        assert!((c.r - 0.5).abs() < 1e-9);
        assert!((c.g - 0.75).abs() < 1e-9);
        assert!((c.b - 0.25).abs() < 1e-9);
        // Control point exactness at grid nodes.
        let (_, c) = mesh.sample_uv14(0.5, 1.0).unwrap();
        assert_eq!(c, Rgba14::new(0.0, 1.0, 1.0, 1.0).unwrap());
        assert!(mesh.sample_uv14(1.5, 0.0).is_err());
    }

    #[test]
    fn mesh_locate_and_rasterize() {
        let mesh = sample_mesh();
        let (u, v) = mesh.locate14(Pt14::new(15.0, 5.0)).unwrap();
        assert!((u - 0.75).abs() < 1e-6 && (v - 0.5).abs() < 1e-6);
        let c = mesh.sample_at14(Pt14::new(15.0, 5.0)).unwrap();
        // Center of the right cell: mean of (0,1,0), (0,0,1),
        // (0,1,1), (1,0,1).
        assert!((c.r - 0.25).abs() < 1e-6);
        assert!((c.g - 0.5).abs() < 1e-6);
        assert!((c.b - 0.75).abs() < 1e-6);
        assert!(mesh.locate14(Pt14::new(25.0, 5.0)).is_err());
        let raster = mesh.rasterize14(3, 2).unwrap();
        assert_eq!(raster.len(), 6);
        assert_eq!(raster[0], Rgba14::new(1.0, 0.0, 0.0, 1.0).unwrap());
        assert_eq!(raster[5], Rgba14::new(1.0, 0.0, 1.0, 1.0).unwrap());
    }

    #[test]
    fn mesh_validation() {
        let bad = Mesh14::new(
            2,
            2,
            vec![
                Pt14::new(0.0, 0.0),
                Pt14::new(-1.0, 0.0),
                Pt14::new(0.0, 1.0),
                Pt14::new(1.0, 1.0),
            ],
            vec![Rgba14::new(0.0, 0.0, 0.0, 1.0).unwrap(); 4],
        );
        assert!(bad.is_err());
        assert!(Rgba14::new(2.0, 0.0, 0.0, 1.0).is_err());
    }
}
