//! Round 13: keyframe path following, presentation-tree
//! interpolation, cubic timing-function solving, and replicator
//! layer tiling.

use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round13Error {
    Path(String),
    Tree(String),
    Timing(String),
    Replicator(String),
}

impl fmt::Display for Round13Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round13Error::Path(m) => write!(f, "path: {m}"),
            Round13Error::Tree(m) => write!(f, "tree: {m}"),
            Round13Error::Timing(m) => write!(f, "timing: {m}"),
            Round13Error::Replicator(m) => write!(f, "replicator: {m}"),
        }
    }
}

impl std::error::Error for Round13Error {}

pub type Round13Result<T> = Result<T, Round13Error>;

fn err_path(msg: &str) -> Round13Error {
    Round13Error::Path(msg.to_string())
}
fn err_tree(msg: &str) -> Round13Error {
    Round13Error::Tree(msg.to_string())
}
fn err_timing(msg: &str) -> Round13Error {
    Round13Error::Timing(msg.to_string())
}
fn err_rep(msg: &str) -> Round13Error {
    Round13Error::Replicator(msg.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pt13 {
    pub x: f64,
    pub y: f64,
}

impl Pt13 {
    pub fn new(x: f64, y: f64) -> Self {
        Pt13 { x, y }
    }
    fn dist(&self, other: &Pt13) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }
    fn lerp(&self, other: &Pt13, t: f64) -> Pt13 {
        Pt13::new(
            self.x + (other.x - self.x) * t,
            self.y + (other.y - self.y) * t,
        )
    }
}

// ---------------------------------------------------------------------
// Cubic timing functions (CAMediaTimingFunction)

/// Cubic Bezier timing curve with endpoints (0,0) and (1,1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CubicBezier13 {
    pub c1x: f64,
    pub c1y: f64,
    pub c2x: f64,
    pub c2y: f64,
}

impl CubicBezier13 {
    pub fn new(c1x: f64, c1y: f64, c2x: f64, c2y: f64) -> Round13Result<Self> {
        for v in [c1x, c1y, c2x, c2y] {
            if !v.is_finite() {
                return Err(err_timing("non-finite control point"));
            }
        }
        // x control points must stay in 0..=1 so x(t) is monotonic
        // and the inverse is well defined (CSS/CoreAnimation rule).
        if !(0.0..=1.0).contains(&c1x) || !(0.0..=1.0).contains(&c2x) {
            return Err(err_timing("x control points must be within 0..=1"));
        }
        Ok(CubicBezier13 { c1x, c1y, c2x, c2y })
    }

    pub fn linear() -> Self {
        CubicBezier13 {
            c1x: 0.0,
            c1y: 0.0,
            c2x: 1.0,
            c2y: 1.0,
        }
    }
    pub fn ease_in() -> Self {
        CubicBezier13 {
            c1x: 0.42,
            c1y: 0.0,
            c2x: 1.0,
            c2y: 1.0,
        }
    }
    pub fn ease_out() -> Self {
        CubicBezier13 {
            c1x: 0.0,
            c1y: 0.0,
            c2x: 0.58,
            c2y: 1.0,
        }
    }
    pub fn ease_in_out() -> Self {
        CubicBezier13 {
            c1x: 0.42,
            c1y: 0.0,
            c2x: 0.58,
            c2y: 1.0,
        }
    }
    pub fn default_curve() -> Self {
        CubicBezier13 {
            c1x: 0.25,
            c1y: 0.1,
            c2x: 0.25,
            c2y: 1.0,
        }
    }

    fn sample_x(&self, t: f64) -> f64 {
        let u = 1.0 - t;
        3.0 * u * u * t * self.c1x + 3.0 * u * t * t * self.c2x + t * t * t
    }
    fn sample_y(&self, t: f64) -> f64 {
        let u = 1.0 - t;
        3.0 * u * u * t * self.c1y + 3.0 * u * t * t * self.c2y + t * t * t
    }
    fn sample_dx(&self, t: f64) -> f64 {
        let u = 1.0 - t;
        3.0 * u * u * self.c1x + 6.0 * u * t * (self.c2x - self.c1x) + 3.0 * t * t * (1.0 - self.c2x)
    }

    /// Solve x(t) = x for t: Newton iterations with a bisection
    /// fallback when the derivative vanishes or Newton escapes.
    pub fn solve_t13(&self, x: f64) -> Round13Result<f64> {
        if !x.is_finite() || !(0.0..=1.0).contains(&x) {
            return Err(err_timing("input fraction outside 0..=1"));
        }
        if x == 0.0 || x == 1.0 {
            return Ok(x);
        }
        let mut t = x;
        for _ in 0..8 {
            let err = self.sample_x(t) - x;
            if err.abs() < 1e-9 {
                return Ok(t);
            }
            let d = self.sample_dx(t);
            if d.abs() < 1e-9 {
                break;
            }
            t -= err / d;
            if !(0.0..=1.0).contains(&t) {
                break;
            }
        }
        let (mut lo, mut hi) = (0.0f64, 1.0f64);
        for _ in 0..64 {
            t = (lo + hi) / 2.0;
            let v = self.sample_x(t);
            if (v - x).abs() < 1e-12 {
                break;
            }
            if v < x {
                lo = t;
            } else {
                hi = t;
            }
        }
        Ok(t)
    }

    /// Eased output fraction for input fraction `x`.
    pub fn evaluate13(&self, x: f64) -> Round13Result<f64> {
        Ok(self.sample_y(self.solve_t13(x)?))
    }

    /// Instantaneous rate dy/dx at input fraction `x`.
    pub fn velocity13(&self, x: f64) -> Round13Result<f64> {
        let t = self.solve_t13(x)?;
        let dx = self.sample_dx(t);
        if dx.abs() < 1e-12 {
            return Ok(f64::INFINITY);
        }
        let u = 1.0 - t;
        let dy = 3.0 * u * u * self.c1y + 6.0 * u * t * (self.c2y - self.c1y)
            + 3.0 * t * t * (1.0 - self.c2y);
        Ok(dy / dx)
    }
}

// ---------------------------------------------------------------------
// Keyframe path following (CAKeyframeAnimation with a path)

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathMode13 {
    /// Constant speed: parameter is arc length.
    Paced,
    /// Equal time per segment regardless of length.
    Linear,
    /// Discrete: hold each vertex until its key time.
    Discrete,
}

#[derive(Debug, Clone, PartialEq)]
pub struct KeyframePath13 {
    pub points: Vec<Pt13>,
    /// Key times in 0..=1, same length as points, nondecreasing.
    /// Ignored for Paced mode (arc length drives timing).
    pub key_times: Vec<f64>,
    pub mode: PathMode13,
    pub closed: bool,
    seg_lengths: Vec<f64>,
    total_length: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathSample13 {
    pub position: Pt13,
    /// Tangent angle in radians (direction of travel).
    pub angle: f64,
    /// Segment index the sample falls in.
    pub segment: usize,
}

impl KeyframePath13 {
    pub fn new(
        points: Vec<Pt13>,
        key_times: Vec<f64>,
        mode: PathMode13,
        closed: bool,
    ) -> Round13Result<Self> {
        if points.len() < 2 {
            return Err(err_path("path needs at least 2 points"));
        }
        if key_times.len() != points.len() {
            return Err(err_path("key_times must match points"));
        }
        for p in &points {
            if !p.x.is_finite() || !p.y.is_finite() {
                return Err(err_path("non-finite path point"));
            }
        }
        for w in key_times.windows(2) {
            if w[1] < w[0] || !(0.0..=1.0).contains(&w[0]) {
                return Err(err_path("key_times must be nondecreasing within 0..=1"));
            }
        }
        if key_times[0] != 0.0 || *key_times.last().unwrap() != 1.0 {
            return Err(err_path("key_times must start at 0 and end at 1"));
        }
        let seg_count = if closed {
            points.len()
        } else {
            points.len() - 1
        };
        let mut seg_lengths = Vec::with_capacity(seg_count);
        for i in 0..seg_count {
            let a = points[i];
            let b = points[(i + 1) % points.len()];
            seg_lengths.push(a.dist(&b));
        }
        let total_length: f64 = seg_lengths.iter().sum();
        if total_length <= 0.0 {
            return Err(err_path("path has zero length"));
        }
        Ok(KeyframePath13 {
            points,
            key_times,
            mode,
            closed,
            seg_lengths,
            total_length,
        })
    }

    pub fn total_length13(&self) -> f64 {
        self.total_length
    }

    fn segment_at_distance(&self, d: f64) -> (usize, f64) {
        let mut acc = 0.0;
        for (i, len) in self.seg_lengths.iter().enumerate() {
            if d <= acc + len || i == self.seg_lengths.len() - 1 {
                let local = if *len > 0.0 {
                    ((d - acc) / len).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                return (i, local);
            }
            acc += len;
        }
        (self.seg_lengths.len() - 1, 1.0)
    }

    fn sample_segment(&self, seg: usize, local: f64) -> PathSample13 {
        let a = self.points[seg];
        let b = self.points[(seg + 1) % self.points.len()];
        let angle = (b.y - a.y).atan2(b.x - a.x);
        PathSample13 {
            position: a.lerp(&b, local),
            angle,
            segment: seg,
        }
    }

    /// Sample the path at animation fraction `t` (0..=1), applying
    /// the timing curve first when given.
    pub fn sample13(
        &self,
        t: f64,
        timing: Option<&CubicBezier13>,
    ) -> Round13Result<PathSample13> {
        if !t.is_finite() || !(0.0..=1.0).contains(&t) {
            return Err(err_path("sample fraction outside 0..=1"));
        }
        let frac = match timing {
            Some(c) => c.evaluate13(t)?,
            None => t,
        };
        match self.mode {
            PathMode13::Paced => {
                let (seg, local) = self.segment_at_distance(frac * self.total_length);
                Ok(self.sample_segment(seg, local))
            }
            PathMode13::Linear => {
                // Find the key-time span containing frac.
                let n = self.key_times.len();
                let mut seg = n - 2;
                for i in 0..n - 1 {
                    if frac <= self.key_times[i + 1] || i == n - 2 {
                        seg = i;
                        break;
                    }
                }
                let span = self.key_times[seg + 1] - self.key_times[seg];
                let local = if span > 0.0 {
                    ((frac - self.key_times[seg]) / span).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                Ok(self.sample_segment(seg, local))
            }
            PathMode13::Discrete => {
                let mut idx = 0;
                for (i, kt) in self.key_times.iter().enumerate() {
                    if frac >= *kt {
                        idx = i;
                    }
                }
                let seg = idx.min(self.seg_lengths.len() - 1);
                let mut s = self.sample_segment(seg, 0.0);
                s.position = self.points[idx];
                Ok(s)
            }
        }
    }

    /// Sample `count` evenly spaced points (paced by mode).
    pub fn samples13(&self, count: usize) -> Round13Result<Vec<PathSample13>> {
        if count < 2 {
            return Err(err_path("need at least 2 samples"));
        }
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            out.push(self.sample13(i as f64 / (count - 1) as f64, None)?);
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------
// Presentation-tree interpolation

#[derive(Debug, Clone, PartialEq)]
pub struct LayerNode13 {
    pub id: u32,
    pub position: Pt13,
    pub opacity: f64,
    pub scale: f64,
    pub rotation: f64,
    pub children: Vec<LayerNode13>,
}

impl LayerNode13 {
    pub fn new(id: u32, position: Pt13) -> Self {
        LayerNode13 {
            id,
            position,
            opacity: 1.0,
            scale: 1.0,
            rotation: 0.0,
            children: Vec::new(),
        }
    }

    pub fn with_children(mut self, children: Vec<LayerNode13>) -> Self {
        self.children = children;
        self
    }

    fn flatten(&self, out: &mut HashMap<u32, LayerNode13>) -> Round13Result<()> {
        if out.insert(self.id, self.clone()).is_some() {
            return Err(err_tree(&format!("duplicate layer id {}", self.id)));
        }
        for c in &self.children {
            c.flatten(out)?;
        }
        Ok(())
    }

    pub fn node_count13(&self) -> usize {
        1 + self.children.iter().map(|c| c.node_count13()).sum::<usize>()
    }

    /// World position of a node: sum of positions up the tree.
    pub fn world_position13(&self, id: u32) -> Option<Pt13> {
        fn find(node: &LayerNode13, id: u32, acc: Pt13) -> Option<Pt13> {
            let here = Pt13::new(acc.x + node.position.x, acc.y + node.position.y);
            if node.id == id {
                return Some(here);
            }
            node.children.iter().find_map(|c| find(c, id, here))
        }
        find(self, id, Pt13::new(0.0, 0.0))
    }
}

fn lerp_f64(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Shortest-arc angle interpolation (radians).
pub fn lerp_angle13(a: f64, b: f64, t: f64) -> f64 {
    let mut d = (b - a) % (2.0 * std::f64::consts::PI);
    if d > std::f64::consts::PI {
        d -= 2.0 * std::f64::consts::PI;
    } else if d < -std::f64::consts::PI {
        d += 2.0 * std::f64::consts::PI;
    }
    a + d * t
}

#[derive(Debug, Clone, PartialEq)]
pub struct TreeInterp13 {
    pub tree: LayerNode13,
    /// Node ids present in `to` but not `from` (fade/scale in).
    pub added: Vec<u32>,
    /// Node ids present in `from` but not `to` (fade/scale out).
    pub removed: Vec<u32>,
}

/// Interpolate two layer trees at fraction `t`. Structure follows
/// `to`; nodes only in `from` are kept (attached under their `to`
/// parent when it survives) with opacity fading out, nodes only in
/// `to` fade in from zero opacity and their final position.
pub fn interpolate_tree13(
    from: &LayerNode13,
    to: &LayerNode13,
    t: f64,
) -> Round13Result<TreeInterp13> {
    if !t.is_finite() || !(0.0..=1.0).contains(&t) {
        return Err(err_tree("interpolation fraction outside 0..=1"));
    }
    let mut from_map = HashMap::new();
    from.flatten(&mut from_map)?;
    let mut to_map = HashMap::new();
    to.flatten(&mut to_map)?;

    let mut added: Vec<u32> = to_map
        .keys()
        .filter(|id| !from_map.contains_key(id))
        .copied()
        .collect();
    added.sort_unstable();
    let mut removed: Vec<u32> = from_map
        .keys()
        .filter(|id| !to_map.contains_key(id))
        .copied()
        .collect();
    removed.sort_unstable();

    fn build(
        node: &LayerNode13,
        from_map: &HashMap<u32, LayerNode13>,
        t: f64,
    ) -> LayerNode13 {
        let mut out = node.clone();
        match from_map.get(&node.id) {
            Some(f) => {
                out.position = f.position.lerp(&node.position, t);
                out.opacity = lerp_f64(f.opacity, node.opacity, t);
                out.scale = lerp_f64(f.scale, node.scale, t);
                out.rotation = lerp_angle13(f.rotation, node.rotation, t);
            }
            None => {
                out.opacity = node.opacity * t;
                out.scale = lerp_f64(0.5, node.scale, t);
            }
        }
        out.children = node
            .children
            .iter()
            .map(|c| build(c, from_map, t))
            .collect();
        out
    }

    let mut tree = build(to, &from_map, t);

    // Removed nodes: re-attach under their from-parent if that
    // parent survives in `to`, fading out. Nested removed nodes
    // keep their from-structure.
    fn attach_removed(
        tree: &mut LayerNode13,
        from_node: &LayerNode13,
        to_ids: &HashMap<u32, LayerNode13>,
        t: f64,
    ) {
        for child in &from_node.children {
            if to_ids.contains_key(&child.id) {
                attach_removed(tree, child, to_ids, t);
            } else if let Some(parent) = find_mut(tree, from_node.id) {
                let mut fading = child.clone();
                fn fade(n: &mut LayerNode13, t: f64) {
                    n.opacity *= 1.0 - t;
                    for c in &mut n.children {
                        fade(c, t);
                    }
                }
                fade(&mut fading, t);
                parent.children.push(fading);
            }
        }
    }
    fn find_mut<'a>(node: &'a mut LayerNode13, id: u32) -> Option<&'a mut LayerNode13> {
        if node.id == id {
            return Some(node);
        }
        for c in &mut node.children {
            if let Some(found) = find_mut(c, id) {
                return Some(found);
            }
        }
        None
    }
    attach_removed(&mut tree, from, &to_map, t);

    Ok(TreeInterp13 {
        tree,
        added,
        removed,
    })
}

// ---------------------------------------------------------------------
// Replicator layer tiling (CAReplicatorLayer)

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InstanceTransform13 {
    pub dx: f64,
    pub dy: f64,
    pub rotation: f64,
    pub scale: f64,
}

impl InstanceTransform13 {
    pub fn identity() -> Self {
        InstanceTransform13 {
            dx: 0.0,
            dy: 0.0,
            rotation: 0.0,
            scale: 1.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Replicator13 {
    pub instance_count: usize,
    /// Per-instance transform increment.
    pub step: InstanceTransform13,
    /// Per-instance alpha multiplier (compounds).
    pub alpha_step: f64,
    /// Per-instance color offset added per channel (compounds).
    pub color_step: [f64; 4],
    /// Per-instance animation delay in seconds.
    pub delay_step: f64,
    /// Preserve depth ordering by instance index (3D mode).
    pub preserves_depth: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReplicaInstance13 {
    pub index: usize,
    pub transform: InstanceTransform13,
    pub alpha: f64,
    pub color_offset: [f64; 4],
    /// Local animation time for this instance.
    pub local_time: f64,
    /// Whether the instance's animation has started.
    pub started: bool,
}

impl Replicator13 {
    pub fn new(instance_count: usize, step: InstanceTransform13) -> Round13Result<Self> {
        if instance_count == 0 {
            return Err(err_rep("instance count must be at least 1"));
        }
        Ok(Replicator13 {
            instance_count,
            step,
            alpha_step: 1.0,
            color_step: [0.0; 4],
            delay_step: 0.0,
            preserves_depth: false,
        })
    }

    pub fn validate(&self) -> Round13Result<()> {
        if !(0.0..=1.0).contains(&self.alpha_step) || !self.alpha_step.is_finite() {
            return Err(err_rep("alpha step outside 0..=1"));
        }
        if self.delay_step < 0.0 || !self.delay_step.is_finite() {
            return Err(err_rep("delay step must be non-negative"));
        }
        for c in self.color_step {
            if !c.is_finite() {
                return Err(err_rep("non-finite color step"));
            }
        }
        Ok(())
    }

    /// Instance `i`'s accumulated transform: translation and
    /// rotation add, scale multiplies (CAReplicatorLayer applies
    /// the instance transform repeatedly).
    pub fn instance_transform13(&self, i: usize) -> InstanceTransform13 {
        InstanceTransform13 {
            dx: self.step.dx * i as f64,
            dy: self.step.dy * i as f64,
            rotation: self.step.rotation * i as f64,
            scale: self.step.scale.powi(i as i32),
        }
    }

    pub fn instance_alpha13(&self, i: usize) -> f64 {
        self.alpha_step.powi(i as i32)
    }

    /// All instances at global time `time` for an animation of
    /// `duration` seconds (looping local time per instance).
    pub fn instances_at13(
        &self,
        time: f64,
        duration: f64,
    ) -> Round13Result<Vec<ReplicaInstance13>> {
        self.validate()?;
        if !time.is_finite() || time < 0.0 || duration <= 0.0 || !duration.is_finite() {
            return Err(err_rep("invalid time or duration"));
        }
        let mut out = Vec::with_capacity(self.instance_count);
        for i in 0..self.instance_count {
            let local_raw = time - self.delay_step * i as f64;
            let started = local_raw >= 0.0;
            let local_time = if started {
                local_raw % duration
            } else {
                0.0
            };
            out.push(ReplicaInstance13 {
                index: i,
                transform: self.instance_transform13(i),
                alpha: self.instance_alpha13(i),
                color_offset: [
                    self.color_step[0] * i as f64,
                    self.color_step[1] * i as f64,
                    self.color_step[2] * i as f64,
                    self.color_step[3] * i as f64,
                ],
                local_time,
                started,
            });
        }
        Ok(out)
    }

    /// Total time until the last instance finishes its first loop.
    pub fn full_cycle_time13(&self, duration: f64) -> f64 {
        duration + self.delay_step * (self.instance_count - 1) as f64
    }

    /// Grid tiling helper: lay instances out in `cols` columns
    /// with the given cell size, overriding the step transform.
    pub fn grid_instances13(
        &self,
        cols: usize,
        cell_w: f64,
        cell_h: f64,
    ) -> Round13Result<Vec<ReplicaInstance13>> {
        if cols == 0 || cell_w <= 0.0 || cell_h <= 0.0 {
            return Err(err_rep("invalid grid"));
        }
        let mut out = Vec::with_capacity(self.instance_count);
        for i in 0..self.instance_count {
            let col = i % cols;
            let row = i / cols;
            out.push(ReplicaInstance13 {
                index: i,
                transform: InstanceTransform13 {
                    dx: col as f64 * cell_w,
                    dy: row as f64 * cell_h,
                    rotation: self.step.rotation * i as f64,
                    scale: self.step.scale.powi(i as i32),
                },
                alpha: self.instance_alpha13(i),
                color_offset: [0.0; 4],
                local_time: 0.0,
                started: true,
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timing_curves_hit_endpoints_and_midpoints() {
        for c in [
            CubicBezier13::linear(),
            CubicBezier13::ease_in(),
            CubicBezier13::ease_out(),
            CubicBezier13::ease_in_out(),
            CubicBezier13::default_curve(),
        ] {
            assert_eq!(c.evaluate13(0.0).unwrap(), 0.0);
            assert_eq!(c.evaluate13(1.0).unwrap(), 1.0);
        }
        assert!((CubicBezier13::linear().evaluate13(0.37).unwrap() - 0.37).abs() < 1e-6);
        // ease-in-out is symmetric: midpoint maps to 0.5.
        assert!((CubicBezier13::ease_in_out().evaluate13(0.5).unwrap() - 0.5).abs() < 1e-6);
        // ease-in starts slow, ease-out starts fast.
        assert!(CubicBezier13::ease_in().evaluate13(0.25).unwrap() < 0.25);
        assert!(CubicBezier13::ease_out().evaluate13(0.25).unwrap() > 0.25);
        assert!(CubicBezier13::new(-0.1, 0.0, 1.0, 1.0).is_err());
        assert!(CubicBezier13::ease_in().evaluate13(1.5).is_err());
    }

    #[test]
    fn timing_solver_is_accurate_and_monotonic() {
        let c = CubicBezier13::new(0.1, 0.9, 0.9, 0.1).unwrap();
        let mut prev = -1.0;
        for i in 0..=20 {
            let x = i as f64 / 20.0;
            let t = c.solve_t13(x).unwrap();
            assert!((c.sample_x(t) - x).abs() < 1e-9, "x={x}");
            let y = c.evaluate13(x).unwrap();
            assert!(y >= prev);
            prev = y;
        }
        // Velocity at the midpoint of ease-in-out is above 1.
        assert!(CubicBezier13::ease_in_out().velocity13(0.5).unwrap() > 1.0);
        assert!((CubicBezier13::linear().velocity13(0.5).unwrap() - 1.0).abs() < 1e-6);
    }

    fn square_path(mode: PathMode13) -> KeyframePath13 {
        KeyframePath13::new(
            vec![
                Pt13::new(0.0, 0.0),
                Pt13::new(10.0, 0.0),
                Pt13::new(10.0, 10.0),
                Pt13::new(0.0, 10.0),
            ],
            vec![0.0, 0.25, 0.75, 1.0],
            mode,
            true,
        )
        .unwrap()
    }

    #[test]
    fn paced_path_moves_at_constant_speed() {
        let path = square_path(PathMode13::Paced);
        assert_eq!(path.total_length13(), 40.0);
        // Quarter of the perimeter = end of segment 0.
        let s = path.sample13(0.25, None).unwrap();
        assert!((s.position.x - 10.0).abs() < 1e-9 && s.position.y.abs() < 1e-9);
        // Halfway around the closed square.
        let s = path.sample13(0.5, None).unwrap();
        assert!((s.position.x - 10.0).abs() < 1e-9 && (s.position.y - 10.0).abs() < 1e-9);
        // Tangent on the first segment points +x.
        let s = path.sample13(0.1, None).unwrap();
        assert!(s.angle.abs() < 1e-9);
        // Equal time steps cover equal arc length.
        let samples = path.samples13(5).unwrap();
        for w in samples.windows(2) {
            let d = w[0].position.dist(&w[1].position);
            assert!((d - 10.0).abs() < 1e-9, "step {d}");
        }
    }

    #[test]
    fn linear_and_discrete_modes_follow_key_times() {
        let lin = square_path(PathMode13::Linear);
        // t=0.5 sits halfway through the 0.25..0.75 span (segment 1).
        let s = lin.sample13(0.5, None).unwrap();
        assert_eq!(s.segment, 1);
        assert!((s.position.y - 5.0).abs() < 1e-9);
        assert!((s.angle - std::f64::consts::FRAC_PI_2).abs() < 1e-9);

        let disc = square_path(PathMode13::Discrete);
        let s = disc.sample13(0.3, None).unwrap();
        assert_eq!(s.position, Pt13::new(10.0, 0.0));
        // At 0.9 the last key time passed is 0.75: vertex 2 holds.
        let s = disc.sample13(0.9, None).unwrap();
        assert_eq!(s.position, Pt13::new(10.0, 10.0));
        let s = disc.sample13(1.0, None).unwrap();
        assert_eq!(s.position, Pt13::new(0.0, 10.0));
    }

    #[test]
    fn path_with_timing_curve() {
        let path = square_path(PathMode13::Paced);
        let ease = CubicBezier13::ease_in();
        // Ease-in at t=0.5 gives a fraction below 0.5: still on
        // segment 1 (x=10 edge) but below its midpoint.
        let s = path.sample13(0.5, Some(&ease)).unwrap();
        assert!(s.position.y < 10.0);
        assert!(path.sample13(1.2, None).is_err());
        assert!(KeyframePath13::new(
            vec![Pt13::new(0.0, 0.0)],
            vec![0.0],
            PathMode13::Paced,
            false
        )
        .is_err());
    }

    #[test]
    fn tree_interpolation_matches_by_id() {
        let from = LayerNode13::new(1, Pt13::new(0.0, 0.0)).with_children(vec![
            LayerNode13::new(2, Pt13::new(10.0, 0.0)),
            LayerNode13::new(3, Pt13::new(20.0, 0.0)),
        ]);
        let mut to_child = LayerNode13::new(2, Pt13::new(30.0, 40.0));
        to_child.opacity = 0.5;
        to_child.rotation = std::f64::consts::PI;
        let to = LayerNode13::new(1, Pt13::new(0.0, 0.0)).with_children(vec![
            to_child,
            LayerNode13::new(4, Pt13::new(5.0, 5.0)),
        ]);
        let mid = interpolate_tree13(&from, &to, 0.5).unwrap();
        assert_eq!(mid.added, vec![4]);
        assert_eq!(mid.removed, vec![3]);
        let c2 = &mid.tree.children[0];
        assert_eq!(c2.position, Pt13::new(20.0, 20.0));
        assert!((c2.opacity - 0.75).abs() < 1e-9);
        assert!((c2.rotation - std::f64::consts::FRAC_PI_2).abs() < 1e-9);
        // Added node fades in; removed node stays, fading out.
        let c4 = mid.tree.children.iter().find(|c| c.id == 4).unwrap();
        assert!((c4.opacity - 0.5).abs() < 1e-9);
        let c3 = mid.tree.children.iter().find(|c| c.id == 3).unwrap();
        assert!((c3.opacity - 0.5).abs() < 1e-9);
        // At t=1 the removed node is fully transparent.
        let end = interpolate_tree13(&from, &to, 1.0).unwrap();
        let c3 = end.tree.children.iter().find(|c| c.id == 3).unwrap();
        assert_eq!(c3.opacity, 0.0);
        assert_eq!(end.tree.world_position13(2), Some(Pt13::new(30.0, 40.0)));
    }

    #[test]
    fn angle_lerp_takes_shortest_arc() {
        let a = 350.0f64.to_radians();
        let b = 10.0f64.to_radians();
        let mid = lerp_angle13(a, b, 0.5);
        assert!((mid - 360.0f64.to_radians()).abs() < 1e-9);
    }

    #[test]
    fn replicator_instances_accumulate() {
        let mut rep = Replicator13::new(
            5,
            InstanceTransform13 {
                dx: 10.0,
                dy: 0.0,
                rotation: 0.1,
                scale: 0.9,
            },
        )
        .unwrap();
        rep.alpha_step = 0.8;
        rep.delay_step = 0.25;
        let instances = rep.instances_at13(1.0, 2.0).unwrap();
        assert_eq!(instances.len(), 5);
        assert_eq!(instances[0].transform.dx, 0.0);
        assert_eq!(instances[4].transform.dx, 40.0);
        assert!((instances[4].transform.scale - 0.9f64.powi(4)).abs() < 1e-12);
        assert!((instances[2].alpha - 0.64).abs() < 1e-12);
        // Instance 4 starts at t=1.0 exactly.
        assert!(instances[4].started);
        assert_eq!(instances[4].local_time, 0.0);
        assert!((instances[1].local_time - 0.75).abs() < 1e-12);
        // Before its delay, an instance has not started.
        let early = rep.instances_at13(0.1, 2.0).unwrap();
        assert!(!early[1].started);
        assert_eq!(rep.full_cycle_time13(2.0), 3.0);
    }

    #[test]
    fn replicator_grid_layout() {
        let rep = Replicator13::new(7, InstanceTransform13::identity()).unwrap();
        let grid = rep.grid_instances13(3, 10.0, 20.0).unwrap();
        assert_eq!(grid[4].transform.dx, 10.0);
        assert_eq!(grid[4].transform.dy, 20.0);
        assert_eq!(grid[6].transform.dx, 0.0);
        assert_eq!(grid[6].transform.dy, 40.0);
        assert!(rep.grid_instances13(0, 10.0, 10.0).is_err());
        assert!(Replicator13::new(0, InstanceTransform13::identity()).is_err());
    }
}
