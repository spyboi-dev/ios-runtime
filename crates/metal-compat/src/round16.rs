//! Round 16: ray-tracing acceleration structures, mesh-shading
//! pipelines, argument-buffer tier validation, and drawable
//! presentation timing.

use std::collections::{HashMap, HashSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round16Error {
    Acceleration(String),
    Mesh(String),
    ArgumentBuffer(String),
    Drawable(String),
}

impl fmt::Display for Round16Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round16Error::Acceleration(m) => write!(f, "acceleration structure: {m}"),
            Round16Error::Mesh(m) => write!(f, "mesh pipeline: {m}"),
            Round16Error::ArgumentBuffer(m) => write!(f, "argument buffer: {m}"),
            Round16Error::Drawable(m) => write!(f, "drawable: {m}"),
        }
    }
}

impl std::error::Error for Round16Error {}

pub type Round16Result<T> = Result<T, Round16Error>;

fn err_accel(msg: &str) -> Round16Error {
    Round16Error::Acceleration(msg.to_string())
}
fn err_mesh(msg: &str) -> Round16Error {
    Round16Error::Mesh(msg.to_string())
}
fn err_arg(msg: &str) -> Round16Error {
    Round16Error::ArgumentBuffer(msg.to_string())
}
fn err_drawable(msg: &str) -> Round16Error {
    Round16Error::Drawable(msg.to_string())
}

fn finite(v: f64) -> bool {
    v.is_finite()
}

// ---------------------------------------------------------------------
// Ray-tracing acceleration structures

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vec3_16 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vec3_16 {
    pub fn new(x: f64, y: f64, z: f64) -> Round16Result<Self> {
        if ![x, y, z].iter().all(|v| finite(*v)) {
            return Err(err_accel("vector components must be finite"));
        }
        Ok(Vec3_16 { x, y, z })
    }

    fn add(self, other: Vec3_16) -> Vec3_16 {
        Vec3_16 {
            x: self.x + other.x,
            y: self.y + other.y,
            z: self.z + other.z,
        }
    }
    fn sub(self, other: Vec3_16) -> Vec3_16 {
        Vec3_16 {
            x: self.x - other.x,
            y: self.y - other.y,
            z: self.z - other.z,
        }
    }
    fn scale(self, s: f64) -> Vec3_16 {
        Vec3_16 {
            x: self.x * s,
            y: self.y * s,
            z: self.z * s,
        }
    }
    fn dot(self, other: Vec3_16) -> f64 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }
    fn cross(self, other: Vec3_16) -> Vec3_16 {
        Vec3_16 {
            x: self.y * other.z - self.z * other.y,
            y: self.z * other.x - self.x * other.z,
            z: self.x * other.y - self.y * other.x,
        }
    }
    fn length(self) -> f64 {
        self.dot(self).sqrt()
    }
    fn normalized(self) -> Round16Result<Vec3_16> {
        let length = self.length();
        if length <= f64::EPSILON {
            return Err(err_accel("cannot normalize a zero vector"));
        }
        Ok(self.scale(1.0 / length))
    }
    fn component(self, axis: usize) -> f64 {
        [self.x, self.y, self.z][axis]
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb16 {
    pub min: Vec3_16,
    pub max: Vec3_16,
}

impl Aabb16 {
    fn from_points(points: &[Vec3_16]) -> Aabb16 {
        let mut min = points[0];
        let mut max = points[0];
        for point in &points[1..] {
            min.x = min.x.min(point.x);
            min.y = min.y.min(point.y);
            min.z = min.z.min(point.z);
            max.x = max.x.max(point.x);
            max.y = max.y.max(point.y);
            max.z = max.z.max(point.z);
        }
        Aabb16 { min, max }
    }

    fn union(self, other: Aabb16) -> Aabb16 {
        Aabb16 {
            min: Vec3_16 {
                x: self.min.x.min(other.min.x),
                y: self.min.y.min(other.min.y),
                z: self.min.z.min(other.min.z),
            },
            max: Vec3_16 {
                x: self.max.x.max(other.max.x),
                y: self.max.y.max(other.max.y),
                z: self.max.z.max(other.max.z),
            },
        }
    }

    fn centroid(self) -> Vec3_16 {
        self.min.add(self.max).scale(0.5)
    }

    fn longest_axis(self) -> usize {
        let extents = [self.max.x - self.min.x, self.max.y - self.min.y, self.max.z - self.min.z];
        extents
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .map(|(axis, _)| axis)
            .unwrap()
    }

    fn ray_intersects(self, origin: Vec3_16, direction: Vec3_16, max_t: f64) -> bool {
        let mut t_min = 0.0f64;
        let mut t_max = max_t;
        for axis in 0..3 {
            let o = origin.component(axis);
            let d = direction.component(axis);
            let lo = self.min.component(axis);
            let hi = self.max.component(axis);
            if d.abs() <= f64::EPSILON {
                if o < lo || o > hi {
                    return false;
                }
                continue;
            }
            let mut t0 = (lo - o) / d;
            let mut t1 = (hi - o) / d;
            if t0 > t1 {
                std::mem::swap(&mut t0, &mut t1);
            }
            t_min = t_min.max(t0);
            t_max = t_max.min(t1);
            if t_max < t_min {
                return false;
            }
        }
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Triangle16 {
    pub vertices: [Vec3_16; 3],
    pub primitive_id: u32,
    pub mask: u32,
}

impl Triangle16 {
    fn bounds(self) -> Aabb16 {
        Aabb16::from_points(&self.vertices)
    }
    fn area(self) -> f64 {
        self.vertices[1]
            .sub(self.vertices[0])
            .cross(self.vertices[2].sub(self.vertices[0]))
            .length()
            / 2.0
    }
}

#[derive(Debug, Clone, PartialEq)]
enum BvhNode16 {
    Leaf {
        bounds: Aabb16,
        triangles: Vec<usize>,
    },
    Internal {
        bounds: Aabb16,
        left: Box<BvhNode16>,
        right: Box<BvhNode16>,
    },
}

impl BvhNode16 {
    fn bounds(&self) -> Aabb16 {
        match self {
            BvhNode16::Leaf { bounds, .. } | BvhNode16::Internal { bounds, .. } => *bounds,
        }
    }
    fn node_count(&self) -> usize {
        match self {
            BvhNode16::Leaf { .. } => 1,
            BvhNode16::Internal { left, right, .. } => 1 + left.node_count() + right.node_count(),
        }
    }
    fn depth(&self) -> usize {
        match self {
            BvhNode16::Leaf { .. } => 1,
            BvhNode16::Internal { left, right, .. } => 1 + left.depth().max(right.depth()),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AccelerationStructure16 {
    triangles: Vec<Triangle16>,
    root: BvhNode16,
    max_leaf_triangles: usize,
    pub refits: u64,
    pub rebuilds: u64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RayHit16 {
    pub distance: f64,
    pub primitive_id: u32,
    pub barycentric: (f64, f64),
    pub point: Vec3_16,
    pub nodes_visited: usize,
    pub triangles_tested: usize,
}

fn build_bvh(triangles: &[Triangle16], indices: &mut [usize], max_leaf: usize) -> BvhNode16 {
    let mut bounds = triangles[indices[0]].bounds();
    for index in &indices[1..] {
        bounds = bounds.union(triangles[*index].bounds());
    }
    if indices.len() <= max_leaf {
        return BvhNode16::Leaf {
            bounds,
            triangles: indices.to_vec(),
        };
    }
    let axis = bounds.longest_axis();
    indices.sort_by(|a, b| {
        triangles[*a]
            .bounds()
            .centroid()
            .component(axis)
            .partial_cmp(&triangles[*b].bounds().centroid().component(axis))
            .unwrap()
    });
    let middle = indices.len() / 2;
    let (left_indices, right_indices) = indices.split_at_mut(middle);
    let left = build_bvh(triangles, left_indices, max_leaf);
    let right = build_bvh(triangles, right_indices, max_leaf);
    BvhNode16::Internal {
        bounds: left.bounds().union(right.bounds()),
        left: Box::new(left),
        right: Box::new(right),
    }
}

fn refit_node(node: &mut BvhNode16, triangles: &[Triangle16]) {
    match node {
        BvhNode16::Leaf { bounds, triangles: indices } => {
            let mut updated = triangles[indices[0]].bounds();
            for index in &indices[1..] {
                updated = updated.union(triangles[*index].bounds());
            }
            *bounds = updated;
        }
        BvhNode16::Internal { bounds, left, right } => {
            refit_node(left, triangles);
            refit_node(right, triangles);
            *bounds = left.bounds().union(right.bounds());
        }
    }
}

fn intersect_triangle(
    triangle: Triangle16,
    origin: Vec3_16,
    direction: Vec3_16,
) -> Option<(f64, f64, f64)> {
    let edge1 = triangle.vertices[1].sub(triangle.vertices[0]);
    let edge2 = triangle.vertices[2].sub(triangle.vertices[0]);
    let p = direction.cross(edge2);
    let determinant = edge1.dot(p);
    if determinant.abs() <= 1e-12 {
        return None;
    }
    let inverse = 1.0 / determinant;
    let tvec = origin.sub(triangle.vertices[0]);
    let u = tvec.dot(p) * inverse;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = tvec.cross(edge1);
    let v = direction.dot(q) * inverse;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = edge2.dot(q) * inverse;
    if t <= 1e-9 {
        return None;
    }
    Some((t, u, v))
}

impl AccelerationStructure16 {
    pub fn build16(triangles: Vec<Triangle16>, max_leaf_triangles: usize) -> Round16Result<Self> {
        if triangles.is_empty() || max_leaf_triangles == 0 {
            return Err(err_accel("acceleration structure needs triangles and a positive leaf size"));
        }
        let mut ids = HashSet::new();
        for triangle in &triangles {
            if !ids.insert(triangle.primitive_id) {
                return Err(err_accel(&format!("duplicate primitive id {}", triangle.primitive_id)));
            }
            if triangle.area() <= 1e-12 {
                return Err(err_accel(&format!("degenerate triangle {}", triangle.primitive_id)));
            }
        }
        let mut indices: Vec<usize> = (0..triangles.len()).collect();
        let root = build_bvh(&triangles, &mut indices, max_leaf_triangles);
        Ok(AccelerationStructure16 {
            triangles,
            root,
            max_leaf_triangles,
            refits: 0,
            rebuilds: 1,
        })
    }

    pub fn node_count16(&self) -> usize {
        self.root.node_count()
    }

    pub fn depth16(&self) -> usize {
        self.root.depth()
    }

    pub fn bounds16(&self) -> Aabb16 {
        self.root.bounds()
    }

    pub fn estimated_bytes16(&self) -> usize {
        self.node_count16() * 64 + self.triangles.len() * 48
    }

    /// Refit bounds after vertex motion without changing topology.
    pub fn refit16(&mut self, moved: Vec<Triangle16>) -> Round16Result<()> {
        if moved.len() != self.triangles.len() {
            return Err(err_accel("refit triangle count changed; rebuild required"));
        }
        let old_ids: HashSet<u32> = self.triangles.iter().map(|t| t.primitive_id).collect();
        if moved.iter().any(|t| !old_ids.contains(&t.primitive_id) || t.area() <= 1e-12) {
            return Err(err_accel("refit needs the same non-degenerate primitives"));
        }
        let by_id: HashMap<u32, Triangle16> = moved.into_iter().map(|t| (t.primitive_id, t)).collect();
        for triangle in &mut self.triangles {
            *triangle = by_id[&triangle.primitive_id];
        }
        refit_node(&mut self.root, &self.triangles);
        self.refits += 1;
        Ok(())
    }

    pub fn rebuild16(&mut self) {
        let mut indices: Vec<usize> = (0..self.triangles.len()).collect();
        self.root = build_bvh(&self.triangles, &mut indices, self.max_leaf_triangles);
        self.rebuilds += 1;
    }

    pub fn intersect16(
        &self,
        origin: Vec3_16,
        direction: Vec3_16,
        max_distance: f64,
        mask: u32,
    ) -> Round16Result<Option<RayHit16>> {
        if !finite(max_distance) || max_distance <= 0.0 {
            return Err(err_accel("ray max distance must be positive and finite"));
        }
        let direction = direction.normalized()?;
        let mut best: Option<RayHit16> = None;
        let mut nodes_visited = 0usize;
        let mut triangles_tested = 0usize;
        let mut stack = vec![&self.root];
        while let Some(node) = stack.pop() {
            let limit = best.map(|hit| hit.distance).unwrap_or(max_distance);
            if !node.bounds().ray_intersects(origin, direction, limit) {
                continue;
            }
            nodes_visited += 1;
            match node {
                BvhNode16::Leaf { triangles, .. } => {
                    for index in triangles {
                        let triangle = self.triangles[*index];
                        if triangle.mask & mask == 0 {
                            continue;
                        }
                        triangles_tested += 1;
                        if let Some((distance, u, v)) = intersect_triangle(triangle, origin, direction) {
                            if distance <= limit {
                                best = Some(RayHit16 {
                                    distance,
                                    primitive_id: triangle.primitive_id,
                                    barycentric: (u, v),
                                    point: origin.add(direction.scale(distance)),
                                    nodes_visited: 0,
                                    triangles_tested: 0,
                                });
                            }
                        }
                    }
                }
                BvhNode16::Internal { left, right, .. } => {
                    stack.push(right);
                    stack.push(left);
                }
            }
        }
        if let Some(hit) = &mut best {
            hit.nodes_visited = nodes_visited;
            hit.triangles_tested = triangles_tested;
        }
        Ok(best)
    }
}

// ---------------------------------------------------------------------
// Mesh-shading pipelines

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrimitiveType16 {
    Point,
    Line,
    Triangle,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MeshPipeline16 {
    pub max_vertices_per_meshlet: usize,
    pub max_primitives_per_meshlet: usize,
    pub payload_bytes: usize,
    pub max_payload_bytes: usize,
    pub object_threads: u32,
    pub mesh_threads: u32,
    pub max_threads_per_group: u32,
    pub primitive_type: PrimitiveType16,
    pub amplification: u32,
    pub max_amplification: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Meshlet16 {
    pub vertices: Vec<u32>,
    pub triangles: Vec<[u32; 3]>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MeshPlan16 {
    pub meshlets: Vec<Meshlet16>,
    pub object_groups: usize,
    pub mesh_groups: usize,
    pub payload_bytes_total: usize,
    pub vertices_emitted: usize,
    pub primitives_emitted: usize,
}

impl MeshPipeline16 {
    pub fn validate16(&self) -> Round16Result<()> {
        if self.max_vertices_per_meshlet == 0
            || self.max_primitives_per_meshlet == 0
            || self.object_threads == 0
            || self.mesh_threads == 0
            || self.max_threads_per_group == 0
        {
            return Err(err_mesh("mesh pipeline limits must be positive"));
        }
        if self.payload_bytes > self.max_payload_bytes {
            return Err(err_mesh("object-to-mesh payload exceeds the pipeline limit"));
        }
        if self.object_threads > self.max_threads_per_group || self.mesh_threads > self.max_threads_per_group {
            return Err(err_mesh("shader thread count exceeds the threadgroup limit"));
        }
        if self.amplification == 0 || self.amplification > self.max_amplification {
            return Err(err_mesh("mesh amplification is outside the supported range"));
        }
        let indices_per_primitive = match self.primitive_type {
            PrimitiveType16::Point => 1,
            PrimitiveType16::Line => 2,
            PrimitiveType16::Triangle => 3,
        };
        if self.max_vertices_per_meshlet < indices_per_primitive {
            return Err(err_mesh("meshlet vertex limit cannot hold one primitive"));
        }
        Ok(())
    }

    /// Partition indexed triangles into meshlets. Triangles are
    /// admitted in input order while their distinct vertices and
    /// primitive count fit; a full meshlet is flushed and the next
    /// triangle starts a new one.
    pub fn partition16(&self, triangles: &[[u32; 3]]) -> Round16Result<MeshPlan16> {
        self.validate16()?;
        if triangles.is_empty() {
            return Err(err_mesh("mesh partition needs at least one triangle"));
        }
        let mut meshlets = Vec::new();
        let mut current_vertices: Vec<u32> = Vec::new();
        let mut current_set = HashSet::new();
        let mut current_triangles: Vec<[u32; 3]> = Vec::new();
        for triangle in triangles {
            if triangle[0] == triangle[1] || triangle[1] == triangle[2] || triangle[0] == triangle[2] {
                return Err(err_mesh("mesh triangle has a repeated vertex index"));
            }
            let new_vertices: Vec<u32> = triangle
                .iter()
                .copied()
                .filter(|vertex| !current_set.contains(vertex))
                .collect();
            if !current_triangles.is_empty()
                && (current_triangles.len() >= self.max_primitives_per_meshlet
                    || current_vertices.len() + new_vertices.len() > self.max_vertices_per_meshlet)
            {
                meshlets.push(Meshlet16 {
                    vertices: std::mem::take(&mut current_vertices),
                    triangles: std::mem::take(&mut current_triangles),
                });
                current_set.clear();
            }
            for vertex in triangle {
                if current_set.insert(*vertex) {
                    current_vertices.push(*vertex);
                }
            }
            current_triangles.push(*triangle);
        }
        if !current_triangles.is_empty() {
            meshlets.push(Meshlet16 {
                vertices: current_vertices,
                triangles: current_triangles,
            });
        }
        let vertices_emitted = meshlets.iter().map(|m| m.vertices.len()).sum();
        let primitives_emitted = meshlets.iter().map(|m| m.triangles.len()).sum::<usize>() * self.amplification as usize;
        Ok(MeshPlan16 {
            object_groups: meshlets.len(),
            mesh_groups: meshlets.len() * self.amplification as usize,
            payload_bytes_total: meshlets.len() * self.payload_bytes,
            vertices_emitted,
            primitives_emitted,
            meshlets,
        })
    }
}

// ---------------------------------------------------------------------
// Argument-buffer tiers

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgumentTier16 {
    Tier1,
    Tier2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgumentKind16 {
    Buffer,
    Texture,
    Sampler,
    TextureArray,
    NestedArgumentBuffer,
    IndirectCommandBuffer,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ArgumentEntry16 {
    pub index: u32,
    pub kind: ArgumentKind16,
    pub array_length: u32,
    pub buffer_offset: u64,
    pub resident: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ArgumentLayout16 {
    pub offsets: Vec<(u32, usize)>,
    pub encoded_bytes: usize,
    pub resource_count: usize,
    pub resident_resources: usize,
    pub issues: Vec<String>,
}

fn argument_slot_size(kind: ArgumentKind16) -> usize {
    match kind {
        ArgumentKind16::Buffer => 16,
        ArgumentKind16::Texture => 16,
        ArgumentKind16::Sampler => 8,
        ArgumentKind16::TextureArray => 16,
        ArgumentKind16::NestedArgumentBuffer => 16,
        ArgumentKind16::IndirectCommandBuffer => 16,
    }
}

fn align_up(value: usize, alignment: usize) -> usize {
    value.div_ceil(alignment) * alignment
}

/// Validate and lay out an argument buffer. Tier 1 rejects nested
/// argument buffers, texture arrays, and indirect command buffers;
/// every encoded resource must be resident, buffer offsets must be
/// 16-byte aligned, and indexes must be unique.
pub fn layout_argument_buffer16(
    tier: ArgumentTier16,
    entries: &[ArgumentEntry16],
    max_resources: usize,
) -> Round16Result<ArgumentLayout16> {
    if entries.is_empty() || max_resources == 0 {
        return Err(err_arg("argument buffer needs entries and a positive resource limit"));
    }
    let mut issues = Vec::new();
    let mut indexes = HashSet::new();
    let mut resource_count = 0usize;
    let mut resident_resources = 0usize;
    for entry in entries {
        if !indexes.insert(entry.index) {
            issues.push(format!("duplicate argument index {}", entry.index));
        }
        if entry.array_length == 0 {
            issues.push(format!("argument {} has an empty array", entry.index));
        }
        if tier == ArgumentTier16::Tier1 {
            match entry.kind {
                ArgumentKind16::NestedArgumentBuffer => {
                    issues.push(format!("argument {} nests an argument buffer on tier 1", entry.index))
                }
                ArgumentKind16::TextureArray => {
                    issues.push(format!("argument {} uses a texture array on tier 1", entry.index))
                }
                ArgumentKind16::IndirectCommandBuffer => {
                    issues.push(format!("argument {} uses an indirect command buffer on tier 1", entry.index))
                }
                _ => {}
            }
        }
        if entry.kind == ArgumentKind16::Buffer && entry.buffer_offset % 16 != 0 {
            issues.push(format!("argument {} buffer offset is not 16-byte aligned", entry.index));
        }
        resource_count += entry.array_length as usize;
        if entry.resident {
            resident_resources += entry.array_length as usize;
        } else {
            issues.push(format!("argument {} is not resident", entry.index));
        }
    }
    if resource_count > max_resources {
        issues.push(format!("resource count {resource_count} exceeds limit {max_resources}"));
    }
    let mut sorted = entries.to_vec();
    sorted.sort_by_key(|entry| entry.index);
    let mut offsets = Vec::new();
    let mut cursor = 0usize;
    for entry in &sorted {
        cursor = align_up(cursor, 16);
        offsets.push((entry.index, cursor));
        cursor += argument_slot_size(entry.kind) * entry.array_length as usize;
    }
    Ok(ArgumentLayout16 {
        offsets,
        encoded_bytes: align_up(cursor, 16),
        resource_count,
        resident_resources,
        issues,
    })
}

// ---------------------------------------------------------------------
// Drawable presentation timing

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawableState16 {
    Available,
    Acquired,
    Presented,
    Displayed,
    Released,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Drawable16 {
    pub id: u64,
    pub state: DrawableState16,
    pub acquired_at: f64,
    pub present_at: Option<f64>,
    pub displayed_at: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Presentation16 {
    pub drawable_id: u64,
    pub requested_at: f64,
    pub displayed_at: f64,
    pub latency: f64,
    pub missed_vsyncs: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DrawablePool16 {
    drawables: Vec<Drawable16>,
    refresh_hz: f64,
    timeout: f64,
    next_id: u64,
    pub acquisitions: u64,
    pub timeouts: u64,
    pub presentations: Vec<Presentation16>,
}

impl DrawablePool16 {
    pub fn new(pool_size: usize, refresh_hz: f64, timeout: f64) -> Round16Result<Self> {
        if pool_size == 0 || !finite(refresh_hz) || refresh_hz <= 0.0 || !finite(timeout) || timeout < 0.0 {
            return Err(err_drawable("drawable pool size, refresh rate, and timeout must be valid"));
        }
        let drawables = (0..pool_size)
            .map(|i| Drawable16 {
                id: i as u64 + 1,
                state: DrawableState16::Available,
                acquired_at: 0.0,
                present_at: None,
                displayed_at: None,
            })
            .collect();
        Ok(DrawablePool16 {
            drawables,
            refresh_hz,
            timeout,
            next_id: pool_size as u64 + 1,
            acquisitions: 0,
            timeouts: 0,
            presentations: Vec::new(),
        })
    }

    pub fn acquire16(&mut self, time: f64) -> Round16Result<Option<u64>> {
        if !finite(time) || time < 0.0 {
            return Err(err_drawable("acquire time must be finite and non-negative"));
        }
        self.release_displayed16(time);
        if let Some(drawable) = self
            .drawables
            .iter_mut()
            .find(|d| d.state == DrawableState16::Available)
        {
            drawable.state = DrawableState16::Acquired;
            drawable.acquired_at = time;
            drawable.present_at = None;
            drawable.displayed_at = None;
            self.acquisitions += 1;
            return Ok(Some(drawable.id));
        }
        let earliest_release = self
            .drawables
            .iter()
            .filter_map(|d| d.displayed_at)
            .fold(f64::INFINITY, f64::min);
        if earliest_release.is_finite() && earliest_release <= time + self.timeout {
            self.release_displayed16(earliest_release);
            return self.acquire16(earliest_release);
        }
        self.timeouts += 1;
        Ok(None)
    }

    pub fn present16(
        &mut self,
        drawable_id: u64,
        requested_at: f64,
        minimum_duration: f64,
    ) -> Round16Result<Presentation16> {
        if !finite(requested_at) || requested_at < 0.0 || !finite(minimum_duration) || minimum_duration < 0.0 {
            return Err(err_drawable("presentation times must be finite and non-negative"));
        }
        let drawable = self
            .drawables
            .iter_mut()
            .find(|d| d.id == drawable_id)
            .ok_or_else(|| err_drawable(&format!("unknown drawable {drawable_id}")))?;
        if drawable.state != DrawableState16::Acquired {
            return Err(err_drawable(&format!("drawable {drawable_id} is not acquired")));
        }
        let earliest = requested_at.max(drawable.acquired_at + minimum_duration);
        let period_for_vsync = 1.0 / self.refresh_hz;
        let displayed_at = ((earliest / period_for_vsync).floor() + 1.0) * period_for_vsync;
        let period = 1.0 / self.refresh_hz;
        let missed_vsyncs = ((displayed_at - requested_at) / period).floor() as u64;
        drawable.state = DrawableState16::Presented;
        drawable.present_at = Some(requested_at);
        drawable.displayed_at = Some(displayed_at);
        let presentation = Presentation16 {
            drawable_id,
            requested_at,
            displayed_at,
            latency: displayed_at - requested_at,
            missed_vsyncs,
        };
        self.presentations.push(presentation.clone());
        Ok(presentation)
    }

    pub fn release_displayed16(&mut self, time: f64) -> usize {
        let mut released = 0;
        for drawable in &mut self.drawables {
            if drawable.state == DrawableState16::Presented
                && drawable.displayed_at.is_some_and(|displayed| displayed <= time)
            {
                drawable.state = DrawableState16::Available;
                drawable.id = self.next_id;
                self.next_id += 1;
                released += 1;
            }
        }
        released
    }

    pub fn available16(&self) -> usize {
        self.drawables
            .iter()
            .filter(|d| d.state == DrawableState16::Available)
            .count()
    }

    pub fn mean_latency16(&self) -> f64 {
        if self.presentations.is_empty() {
            0.0
        } else {
            self.presentations.iter().map(|p| p.latency).sum::<f64>() / self.presentations.len() as f64
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(x: f64, y: f64, z: f64) -> Vec3_16 {
        Vec3_16::new(x, y, z).unwrap()
    }

    fn triangle(id: u32, x: f64, mask: u32) -> Triangle16 {
        Triangle16 {
            vertices: [v(x, 0.0, 0.0), v(x + 1.0, 0.0, 0.0), v(x, 1.0, 0.0)],
            primitive_id: id,
            mask,
        }
    }

    #[test]
    fn bvh_ray_hits_closest_triangle() {
        let structure = AccelerationStructure16::build16(
            vec![triangle(1, 0.0, 1), triangle(2, 3.0, 1), triangle(3, 6.0, 1)],
            1,
        )
        .unwrap();
        let hit = structure
            .intersect16(v(0.25, 0.25, -1.0), v(0.0, 0.0, 1.0), 10.0, 1)
            .unwrap()
            .unwrap();
        assert_eq!(hit.primitive_id, 1);
        assert!((hit.distance - 1.0).abs() < 1e-12);
        assert!(structure.node_count16() > 1);
        assert!(structure.depth16() >= 2);
    }

    #[test]
    fn bvh_mask_excludes_primitives() {
        let structure = AccelerationStructure16::build16(vec![triangle(1, 0.0, 1), triangle(2, 0.0, 2)], 2).unwrap();
        let hit = structure
            .intersect16(v(0.25, 0.25, -1.0), v(0.0, 0.0, 1.0), 10.0, 2)
            .unwrap()
            .unwrap();
        assert_eq!(hit.primitive_id, 2);
        assert!(structure
            .intersect16(v(0.25, 0.25, -1.0), v(0.0, 0.0, 1.0), 10.0, 4)
            .unwrap()
            .is_none());
    }

    #[test]
    fn bvh_miss_and_distance_limit_return_none() {
        let structure = AccelerationStructure16::build16(vec![triangle(1, 0.0, 1)], 1).unwrap();
        assert!(structure
            .intersect16(v(2.0, 2.0, -1.0), v(0.0, 0.0, 1.0), 10.0, 1)
            .unwrap()
            .is_none());
        assert!(structure
            .intersect16(v(0.25, 0.25, -1.0), v(0.0, 0.0, 1.0), 0.5, 1)
            .unwrap()
            .is_none());
    }

    #[test]
    fn bvh_refit_updates_bounds_without_rebuild() {
        let mut structure = AccelerationStructure16::build16(vec![triangle(1, 0.0, 1)], 1).unwrap();
        let nodes = structure.node_count16();
        structure.refit16(vec![triangle(1, 5.0, 1)]).unwrap();
        assert_eq!(structure.node_count16(), nodes);
        assert_eq!(structure.refits, 1);
        assert!(structure.bounds16().min.x >= 5.0);
        assert!(structure
            .intersect16(v(5.25, 0.25, -1.0), v(0.0, 0.0, 1.0), 10.0, 1)
            .unwrap()
            .is_some());
    }

    #[test]
    fn bvh_rejects_degenerate_and_duplicate_triangles() {
        let degenerate = Triangle16 {
            vertices: [v(0.0, 0.0, 0.0), v(1.0, 0.0, 0.0), v(2.0, 0.0, 0.0)],
            primitive_id: 1,
            mask: 1,
        };
        assert!(AccelerationStructure16::build16(vec![degenerate], 1).is_err());
        assert!(AccelerationStructure16::build16(vec![triangle(1, 0.0, 1), triangle(1, 2.0, 1)], 1).is_err());
    }

    fn pipeline() -> MeshPipeline16 {
        MeshPipeline16 {
            max_vertices_per_meshlet: 6,
            max_primitives_per_meshlet: 4,
            payload_bytes: 32,
            max_payload_bytes: 64,
            object_threads: 32,
            mesh_threads: 64,
            max_threads_per_group: 128,
            primitive_type: PrimitiveType16::Triangle,
            amplification: 2,
            max_amplification: 4,
        }
    }

    #[test]
    fn mesh_partition_respects_vertex_and_primitive_limits() {
        let triangles = vec![
            [0, 1, 2],
            [2, 1, 3],
            [4, 5, 6],
            [6, 5, 7],
            [8, 9, 10],
        ];
        let plan = pipeline().partition16(&triangles).unwrap();
        assert!(plan.meshlets.len() >= 2);
        assert!(plan.meshlets.iter().all(|m| m.vertices.len() <= 6));
        assert!(plan.meshlets.iter().all(|m| m.triangles.len() <= 4));
        assert_eq!(plan.mesh_groups, plan.meshlets.len() * 2);
        assert_eq!(plan.primitives_emitted, triangles.len() * 2);
    }

    #[test]
    fn mesh_pipeline_rejects_payload_and_thread_overflow() {
        let mut bad_payload = pipeline();
        bad_payload.payload_bytes = 128;
        assert!(bad_payload.partition16(&[[0, 1, 2]]).is_err());
        let mut bad_threads = pipeline();
        bad_threads.mesh_threads = 256;
        assert!(bad_threads.partition16(&[[0, 1, 2]]).is_err());
        assert!(pipeline().partition16(&[[0, 0, 1]]).is_err());
    }

    fn entry(index: u32, kind: ArgumentKind16) -> ArgumentEntry16 {
        ArgumentEntry16 {
            index,
            kind,
            array_length: 1,
            buffer_offset: 0,
            resident: true,
        }
    }

    #[test]
    fn tier1_rejects_nested_arrays_and_indirect_buffers() {
        let entries = vec![
            entry(0, ArgumentKind16::Buffer),
            entry(1, ArgumentKind16::NestedArgumentBuffer),
            entry(2, ArgumentKind16::TextureArray),
            entry(3, ArgumentKind16::IndirectCommandBuffer),
        ];
        let layout = layout_argument_buffer16(ArgumentTier16::Tier1, &entries, 16).unwrap();
        assert_eq!(layout.issues.len(), 3);
        let tier2 = layout_argument_buffer16(ArgumentTier16::Tier2, &entries, 16).unwrap();
        assert!(tier2.issues.is_empty());
    }

    #[test]
    fn argument_layout_aligns_offsets_and_counts_resources() {
        let mut texture_array = entry(2, ArgumentKind16::TextureArray);
        texture_array.array_length = 3;
        let entries = vec![texture_array, entry(0, ArgumentKind16::Buffer), entry(1, ArgumentKind16::Sampler)];
        let layout = layout_argument_buffer16(ArgumentTier16::Tier2, &entries, 16).unwrap();
        assert_eq!(layout.offsets, vec![(0, 0), (1, 16), (2, 32)]);
        assert_eq!(layout.resource_count, 5);
        assert_eq!(layout.resident_resources, 5);
        assert_eq!(layout.encoded_bytes, 80);
    }

    #[test]
    fn argument_layout_reports_alignment_residency_and_duplicates() {
        let mut bad_buffer = entry(0, ArgumentKind16::Buffer);
        bad_buffer.buffer_offset = 8;
        bad_buffer.resident = false;
        let entries = vec![bad_buffer, entry(0, ArgumentKind16::Texture)];
        let layout = layout_argument_buffer16(ArgumentTier16::Tier2, &entries, 1).unwrap();
        assert!(layout.issues.iter().any(|issue| issue.contains("duplicate")));
        assert!(layout.issues.iter().any(|issue| issue.contains("aligned")));
        assert!(layout.issues.iter().any(|issue| issue.contains("resident")));
        assert!(layout.issues.iter().any(|issue| issue.contains("exceeds")));
    }

    #[test]
    fn drawable_presentation_aligns_to_vsync() {
        let mut pool = DrawablePool16::new(3, 60.0, 0.1).unwrap();
        let drawable = pool.acquire16(0.0).unwrap().unwrap();
        let presentation = pool.present16(drawable, 0.001, 0.0).unwrap();
        assert!((presentation.displayed_at - 1.0 / 60.0).abs() < 1e-12);
        assert!(presentation.latency > 0.015);
        assert_eq!(pool.available16(), 2);
    }

    #[test]
    fn drawable_minimum_duration_can_skip_vsyncs() {
        let mut pool = DrawablePool16::new(3, 60.0, 0.1).unwrap();
        let drawable = pool.acquire16(0.0).unwrap().unwrap();
        let presentation = pool.present16(drawable, 0.0, 3.5 / 60.0).unwrap();
        assert!((presentation.displayed_at - 4.0 / 60.0).abs() < 1e-12);
        assert_eq!(presentation.missed_vsyncs, 4);
    }

    #[test]
    fn drawable_pool_releases_after_display() {
        let mut pool = DrawablePool16::new(1, 60.0, 0.0).unwrap();
        let drawable = pool.acquire16(0.0).unwrap().unwrap();
        pool.present16(drawable, 0.0, 0.0).unwrap();
        assert!(pool.acquire16(0.0).unwrap().is_none());
        assert_eq!(pool.timeouts, 1);
        assert_eq!(pool.release_displayed16(1.0 / 60.0), 1);
        assert!(pool.acquire16(1.0 / 60.0).unwrap().is_some());
    }

    #[test]
    fn drawable_pool_waits_within_timeout() {
        let mut pool = DrawablePool16::new(1, 60.0, 0.1).unwrap();
        let drawable = pool.acquire16(0.0).unwrap().unwrap();
        pool.present16(drawable, 0.0, 0.0).unwrap();
        assert!(pool.acquire16(0.0).unwrap().is_some());
        assert_eq!(pool.timeouts, 0);
    }

    #[test]
    fn drawable_rejects_double_present() {
        let mut pool = DrawablePool16::new(2, 60.0, 0.1).unwrap();
        let drawable = pool.acquire16(0.0).unwrap().unwrap();
        pool.present16(drawable, 0.0, 0.0).unwrap();
        assert!(pool.present16(drawable, 0.0, 0.0).is_err());
        assert!(pool.mean_latency16() > 0.0);
    }
}
