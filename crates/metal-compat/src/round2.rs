//! Metal round 6: argument buffers round 2, indirect buffers
//! round 2, tessellation round 2, ray tracing round 2.
//!
//! Milestone 60. These extend the round 1 types in `advanced.rs`
//! instead of replacing them: the argument buffer encoder adds
//! byte offsets and nested argument buffers with a 256-byte
//! aligned layout, the indirect encoder validates commands and
//! executes them into a log, the tessellator subdivides quad
//! patches, and the ray tracer builds a real BVH over the
//! triangles and runs the Moller-Trumbore test only against the
//! nodes the ray's box test reaches. The intersection math is
//! the same test `advanced.rs` runs flat; the BVH is the new
//! part, and a test proves it returns the same nearest hit as
//! the flat scan.

use super::advanced::RayHit;
use super::rasterizer::{Triangle, Vertex};
use super::MetalError;

/// The kind of resource an argument binding holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgKind {
    Buffer,
    Texture,
    Sampler,
    Constant,
}

impl ArgKind {
    fn code(self) -> u8 {
        match self {
            Self::Buffer => 0,
            Self::Texture => 1,
            Self::Sampler => 2,
            Self::Constant => 3,
        }
    }

    fn from_code(code: u8) -> Result<Self, MetalError> {
        match code {
            0 => Ok(Self::Buffer),
            1 => Ok(Self::Texture),
            2 => Ok(Self::Sampler),
            3 => Ok(Self::Constant),
            other => Err(MetalError::InvalidSize {
                length: other as usize,
            }),
        }
    }
}

/// One binding in an argument buffer round 2: an index, a
/// resource kind, the resource id, a byte offset into the
/// resource, and optional nested argument buffer bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgumentBinding2 {
    pub index: u32,
    pub kind: ArgKind,
    pub id: u32,
    pub offset: u64,
    pub nested: Option<Vec<u8>>,
}

/// An argument buffer encoder with offsets and nesting. The
/// encoded layout is: u32 binding count, then per binding index
/// u32, kind u8, id u32, offset u64, nested length u32, nested
/// bytes. The whole buffer is padded to a 256-byte multiple,
/// the Metal argument buffer alignment.
pub struct ArgumentBufferEncoder2;

impl ArgumentBufferEncoder2 {
    pub const ALIGNMENT: usize = 256;
    pub const MAX_BINDINGS: usize = 128;

    pub fn encode(bindings: &[ArgumentBinding2]) -> Result<Vec<u8>, MetalError> {
        if bindings.is_empty() || bindings.len() > Self::MAX_BINDINGS {
            return Err(MetalError::InvalidSize {
                length: bindings.len(),
            });
        }
        let mut sorted = bindings.to_vec();
        sorted.sort_by_key(|b| b.index);
        let mut out = Vec::new();
        out.extend_from_slice(&(sorted.len() as u32).to_le_bytes());
        for binding in &sorted {
            out.extend_from_slice(&binding.index.to_le_bytes());
            out.push(binding.kind.code());
            out.extend_from_slice(&binding.id.to_le_bytes());
            out.extend_from_slice(&binding.offset.to_le_bytes());
            match &binding.nested {
                Some(bytes) => {
                    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                    out.extend_from_slice(bytes);
                }
                None => out.extend_from_slice(&0u32.to_le_bytes()),
            }
        }
        let pad = Self::ALIGNMENT - (out.len() % Self::ALIGNMENT);
        if pad != Self::ALIGNMENT {
            out.extend(std::iter::repeat(0).take(pad));
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Vec<ArgumentBinding2>, MetalError> {
        if bytes.len() < 4 || bytes.len() % Self::ALIGNMENT != 0 {
            return Err(MetalError::InvalidSize {
                length: bytes.len(),
            });
        }
        let count = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        if count > Self::MAX_BINDINGS {
            return Err(MetalError::InvalidSize { length: count });
        }
        let mut offset = 4usize;
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            let need = 4 + 1 + 4 + 8 + 4;
            if offset + need > bytes.len() {
                return Err(MetalError::OutOfBounds {
                    offset,
                    length: bytes.len(),
                });
            }
            let index = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
            offset += 4;
            let kind = ArgKind::from_code(bytes[offset])?;
            offset += 1;
            let id = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
            offset += 4;
            let resource_offset =
                u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
            offset += 8;
            let nested_len =
                u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
            offset += 4;
            if offset + nested_len > bytes.len() {
                return Err(MetalError::OutOfBounds {
                    offset,
                    length: bytes.len(),
                });
            }
            let nested = if nested_len == 0 {
                None
            } else {
                Some(bytes[offset..offset + nested_len].to_vec())
            };
            offset += nested_len;
            out.push(ArgumentBinding2 {
                index,
                kind,
                id,
                offset: resource_offset,
                nested,
            });
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------
// Indirect command buffers round 2
// ---------------------------------------------------------------

/// One indirect command: a draw, a compute dispatch, or a
/// buffer-to-buffer copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndirectCommand2 {
    Draw {
        vertex_count: u32,
        instance_count: u32,
    },
    Dispatch {
        x: u32,
        y: u32,
        z: u32,
    },
    BlitCopy {
        src: u32,
        dst: u32,
        len: u64,
    },
}

impl IndirectCommand2 {
    fn opcode(&self) -> u8 {
        match self {
            Self::Draw { .. } => 0,
            Self::Dispatch { .. } => 1,
            Self::BlitCopy { .. } => 2,
        }
    }
}

/// An indirect command buffer that validates commands as they
/// are recorded and executes them into a caller-supplied log,
/// so the host can check exactly what ran, in order.
#[derive(Debug, Clone, Default)]
pub struct IndirectEncoder2 {
    commands: Vec<IndirectCommand2>,
}

impl IndirectEncoder2 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn draw(&mut self, vertex_count: u32, instance_count: u32) -> Result<(), MetalError> {
        if vertex_count == 0 || instance_count == 0 {
            return Err(MetalError::InvalidSize {
                length: vertex_count as usize,
            });
        }
        self.commands.push(IndirectCommand2::Draw {
            vertex_count,
            instance_count,
        });
        Ok(())
    }

    pub fn dispatch(&mut self, x: u32, y: u32, z: u32) -> Result<(), MetalError> {
        if x == 0 || y == 0 || z == 0 {
            return Err(MetalError::InvalidSize { length: x as usize });
        }
        self.commands.push(IndirectCommand2::Dispatch { x, y, z });
        Ok(())
    }

    pub fn blit_copy(&mut self, src: u32, dst: u32, len: u64) -> Result<(), MetalError> {
        if len == 0 {
            return Err(MetalError::InvalidSize { length: 0 });
        }
        self.commands.push(IndirectCommand2::BlitCopy { src, dst, len });
        Ok(())
    }

    pub fn command_count(&self) -> usize {
        self.commands.len()
    }

    pub fn commands(&self) -> &[IndirectCommand2] {
        &self.commands
    }

    pub fn reset(&mut self) {
        self.commands.clear();
    }

    /// Serialize the commands: opcode u8, then the fields in
    /// little-endian order.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for command in &self.commands {
            out.push(command.opcode());
            match command {
                IndirectCommand2::Draw {
                    vertex_count,
                    instance_count,
                } => {
                    out.extend_from_slice(&vertex_count.to_le_bytes());
                    out.extend_from_slice(&instance_count.to_le_bytes());
                }
                IndirectCommand2::Dispatch { x, y, z } => {
                    out.extend_from_slice(&x.to_le_bytes());
                    out.extend_from_slice(&y.to_le_bytes());
                    out.extend_from_slice(&z.to_le_bytes());
                }
                IndirectCommand2::BlitCopy { src, dst, len } => {
                    out.extend_from_slice(&src.to_le_bytes());
                    out.extend_from_slice(&dst.to_le_bytes());
                    out.extend_from_slice(&len.to_le_bytes());
                }
            }
        }
        out
    }

    /// Execute every command into the log. Returns the number
    /// executed.
    pub fn execute(&self, log: &mut Vec<String>) -> usize {
        for command in &self.commands {
            match command {
                IndirectCommand2::Draw {
                    vertex_count,
                    instance_count,
                } => log.push(format!("draw {vertex_count} vertices x {instance_count}")),
                IndirectCommand2::Dispatch { x, y, z } => {
                    log.push(format!("dispatch {x}x{y}x{z}"))
                }
                IndirectCommand2::BlitCopy { src, dst, len } => {
                    log.push(format!("copy {len} bytes {src}->{dst}"))
                }
            }
        }
        self.commands.len()
    }
}

// ---------------------------------------------------------------
// Tessellation round 2
// ---------------------------------------------------------------

/// A quad patch tessellator. The subdivision count is the
/// ceiling of the largest edge or inside factor, clamped to
/// 1..=64, and the patch becomes a grid of n x n quads, each
/// split into two triangles, so 2n^2 triangles. Corner order is
/// bottom-left, bottom-right, top-right, top-left, and the
/// surface is bilinear in the patch parameters.
pub struct Tessellator2;

impl Tessellator2 {
    pub fn subdivisions(edge: [f32; 4], inside: [f32; 2]) -> usize {
        let max = edge
            .iter()
            .chain(inside.iter())
            .fold(0.0f32, |a, &b| a.max(b));
        (max.ceil() as usize).clamp(1, 64)
    }

    pub fn triangle_count_for(edge: [f32; 4], inside: [f32; 2]) -> usize {
        let n = Self::subdivisions(edge, inside);
        2 * n * n
    }

    pub fn tessellate_quad(
        corners: [[f32; 3]; 4],
        edge: [f32; 4],
        inside: [f32; 2],
    ) -> Vec<Triangle> {
        let n = Self::subdivisions(edge, inside);
        let point = |i: usize, j: usize| -> Vertex {
            let u = i as f32 / n as f32;
            let v = j as f32 / n as f32;
            // Bilinear: (1-u)(1-v) bl + u(1-v) br + uv tr + (1-u)v tl.
            let mut p = [0.0f32; 3];
            // Weights for bl, br, tr, tl in corner order.
            let weights = [
                (1.0 - u) * (1.0 - v),
                u * (1.0 - v),
                u * v,
                (1.0 - u) * v,
            ];
            for (k, corner) in corners.iter().enumerate() {
                for axis in 0..3 {
                    p[axis] += weights[k] * corner[axis];
                }
            }
            Vertex::new(p[0], p[1], p[2], [1.0, 0.0, 0.0, 1.0])
        };
        let mut out = Vec::with_capacity(2 * n * n);
        for j in 0..n {
            for i in 0..n {
                let a = point(i, j);
                let b = point(i + 1, j);
                let c = point(i + 1, j + 1);
                let d = point(i, j + 1);
                out.push(Triangle([a, b, c]));
                out.push(Triangle([a, c, d]));
            }
        }
        out
    }
}

// ---------------------------------------------------------------
// Ray tracing round 2
// ---------------------------------------------------------------

/// One BVH node: an axis-aligned bounding box, two children for
/// an inner node, or a list of triangle indices for a leaf.
#[derive(Debug, Clone)]
pub struct BvhNode {
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub left: Option<Box<BvhNode>>,
    pub right: Option<Box<BvhNode>>,
    pub tris: Vec<usize>,
}

impl BvhNode {
    pub fn is_leaf(&self) -> bool {
        self.left.is_none() && self.right.is_none()
    }

    pub fn depth(&self) -> usize {
        match (&self.left, &self.right) {
            (Some(l), Some(r)) => 1 + l.depth().max(r.depth()),
            _ => 1,
        }
    }
}

fn triangle_bounds(tri: &Triangle) -> ([f32; 3], [f32; 3]) {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for v in &tri.0 {
        let p = [v.x, v.y, v.z];
        for axis in 0..3 {
            min[axis] = min[axis].min(p[axis]);
            max[axis] = max[axis].max(p[axis]);
        }
    }
    (min, max)
}

fn union_bounds(a: ([f32; 3], [f32; 3]), b: ([f32; 3], [f32; 3])) -> ([f32; 3], [f32; 3]) {
    let mut min = [0.0; 3];
    let mut max = [0.0; 3];
    for axis in 0..3 {
        min[axis] = a.0[axis].min(b.0[axis]);
        max[axis] = a.1[axis].max(b.1[axis]);
    }
    (min, max)
}

/// Slab test: does the ray pass through the box? A zero
/// direction component is handled by the inverse: dividing by
/// zero gives infinity, and the interval test still holds.
fn ray_hits_box(origin: [f32; 3], direction: [f32; 3], min: [f32; 3], max: [f32; 3]) -> bool {
    let mut t_min = f32::NEG_INFINITY;
    let mut t_max = f32::INFINITY;
    for axis in 0..3 {
        let inv = 1.0 / direction[axis];
        let mut t0 = (min[axis] - origin[axis]) * inv;
        let mut t1 = (max[axis] - origin[axis]) * inv;
        if inv < 0.0 {
            std::mem::swap(&mut t0, &mut t1);
        }
        t_min = t_min.max(t0);
        t_max = t_max.min(t1);
        if t_max < t_min {
            return false;
        }
    }
    t_max >= 0.0
}

/// Moller-Trumbore triangle intersection. Returns the distance
/// along the ray and the barycentric coordinates, or None.
fn intersect_triangle(origin: [f32; 3], direction: [f32; 3], tri: &Triangle) -> Option<(f32, f32, f32)> {
    let v0 = [tri.0[0].x, tri.0[0].y, tri.0[0].z];
    let v1 = [tri.0[1].x, tri.0[1].y, tri.0[1].z];
    let v2 = [tri.0[2].x, tri.0[2].y, tri.0[2].z];
    let e1 = [
        v1[0] - v0[0],
        v1[1] - v0[1],
        v1[2] - v0[2],
    ];
    let e2 = [
        v2[0] - v0[0],
        v2[1] - v0[1],
        v2[2] - v0[2],
    ];
    let p = [
        direction[1] * e2[2] - direction[2] * e2[1],
        direction[2] * e2[0] - direction[0] * e2[2],
        direction[0] * e2[1] - direction[1] * e2[0],
    ];
    let det = e1[0] * p[0] + e1[1] * p[1] + e1[2] * p[2];
    if det.abs() < 1e-8 {
        return None;
    }
    let inv_det = 1.0 / det;
    let t = [
        origin[0] - v0[0],
        origin[1] - v0[1],
        origin[2] - v0[2],
    ];
    let u = (t[0] * p[0] + t[1] * p[1] + t[2] * p[2]) * inv_det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = [
        t[1] * e1[2] - t[2] * e1[1],
        t[2] * e1[0] - t[0] * e1[2],
        t[0] * e1[1] - t[1] * e1[0],
    ];
    let v = (direction[0] * q[0] + direction[1] * q[1] + direction[2] * q[2]) * inv_det;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let dist = (e2[0] * q[0] + e2[1] * q[1] + e2[2] * q[2]) * inv_det;
    if dist <= 1e-8 {
        return None;
    }
    Some((dist, u, v))
}

/// A BVH over triangles: built by median split on the longest
/// axis, leaves hold at most 4 triangles. `trace` walks only
/// the nodes the ray's box test reaches and returns the same
/// nearest hit a flat scan would find.
#[derive(Debug, Default)]
pub struct RayTracer2 {
    triangles: Vec<Triangle>,
    root: Option<BvhNode>,
}

impl RayTracer2 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn build(&mut self, triangles: Vec<Triangle>) {
        self.triangles = triangles;
        let indices: Vec<usize> = (0..self.triangles.len()).collect();
        self.root = if indices.is_empty() {
            None
        } else {
            Some(self.build_node(&indices))
        };
    }

    fn build_node(&self, indices: &[usize]) -> BvhNode {
        let mut bounds = triangle_bounds(&self.triangles[indices[0]]);
        for &i in &indices[1..] {
            bounds = union_bounds(bounds, triangle_bounds(&self.triangles[i]));
        }
        if indices.len() <= 4 {
            return BvhNode {
                min: bounds.0,
                max: bounds.1,
                left: None,
                right: None,
                tris: indices.to_vec(),
            };
        }
        // Longest axis of the bounds.
        let mut axis = 0;
        let mut span = 0.0f32;
        for a in 0..3 {
            let s = bounds.1[a] - bounds.0[a];
            if s > span {
                span = s;
                axis = a;
            }
        }
        let mut sorted = indices.to_vec();
        sorted.sort_by(|&a, &b| {
            let ca = centroid(&self.triangles[a])[axis];
            let cb = centroid(&self.triangles[b])[axis];
            ca.partial_cmp(&cb).unwrap_or(std::cmp::Ordering::Equal)
        });
        let mid = sorted.len() / 2;
        let left = self.build_node(&sorted[..mid]);
        let right = self.build_node(&sorted[mid..]);
        BvhNode {
            min: bounds.0,
            max: bounds.1,
            left: Some(Box::new(left)),
            right: Some(Box::new(right)),
            tris: Vec::new(),
        }
    }

    pub fn triangle_count(&self) -> usize {
        self.triangles.len()
    }

    pub fn depth(&self) -> usize {
        self.root.as_ref().map(|r| r.depth()).unwrap_or(0)
    }

    pub fn trace(&self, origin: [f32; 3], direction: [f32; 3]) -> Option<RayHit> {
        let root = self.root.as_ref()?;
        let mut best: Option<RayHit> = None;
        self.trace_node(root, origin, direction, &mut best);
        best
    }

    fn trace_node(
        &self,
        node: &BvhNode,
        origin: [f32; 3],
        direction: [f32; 3],
        best: &mut Option<RayHit>,
    ) {
        if !ray_hits_box(origin, direction, node.min, node.max) {
            return;
        }
        if node.is_leaf() {
            for &i in &node.tris {
                if let Some((distance, u, v)) =
                    intersect_triangle(origin, direction, &self.triangles[i])
                {
                    let nearer = match best {
                        None => true,
                        Some(prev) => distance < prev.distance,
                    };
                    if nearer {
                        *best = Some(RayHit {
                            distance,
                            triangle_index: i,
                            u,
                            v,
                        });
                    }
                }
            }
            return;
        }
        if let Some(left) = &node.left {
            self.trace_node(left, origin, direction, best);
        }
        if let Some(right) = &node.right {
            self.trace_node(right, origin, direction, best);
        }
    }

    /// Any hit at all, for shadow rays.
    pub fn trace_shadow(&self, origin: [f32; 3], direction: [f32; 3]) -> bool {
        self.trace(origin, direction).is_some()
    }

    /// The flat scan from `advanced.rs`, for tests that prove
    /// the BVH returns the same nearest hit.
    pub fn trace_flat(&self, origin: [f32; 3], direction: [f32; 3]) -> Option<RayHit> {
        let mut best: Option<RayHit> = None;
        for (index, tri) in self.triangles.iter().enumerate() {
            if let Some((distance, u, v)) = intersect_triangle(origin, direction, tri) {
                let nearer = match best {
                    None => true,
                    Some(prev) => distance < prev.distance,
                };
                if nearer {
                    best = Some(RayHit {
                        distance,
                        triangle_index: index,
                        u,
                        v,
                    });
                }
            }
        }
        best
    }
}

fn centroid(tri: &Triangle) -> [f32; 3] {
    let mut c = [0.0; 3];
    for v in &tri.0 {
        c[0] += v.x;
        c[1] += v.y;
        c[2] += v.z;
    }
    [c[0] / 3.0, c[1] / 3.0, c[2] / 3.0]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn red(x: f32, y: f32, z: f32) -> Vertex {
        Vertex::new(x, y, z, [1.0, 0.0, 0.0, 1.0])
    }

    #[test]
    fn argument_buffer_encode_decode_round_trips() {
        let bindings = vec![
            ArgumentBinding2 {
                index: 0,
                kind: ArgKind::Buffer,
                id: 7,
                offset: 128,
                nested: None,
            },
            ArgumentBinding2 {
                index: 2,
                kind: ArgKind::Texture,
                id: 3,
                offset: 0,
                nested: Some(vec![1, 2, 3, 4]),
            },
            ArgumentBinding2 {
                index: 1,
                kind: ArgKind::Constant,
                id: 0,
                offset: 16,
                nested: None,
            },
        ];
        let bytes = ArgumentBufferEncoder2::encode(&bindings).unwrap();
        assert_eq!(bytes.len() % 256, 0);
        let decoded = ArgumentBufferEncoder2::decode(&bytes).unwrap();
        // Decode returns bindings sorted by index.
        assert_eq!(decoded[0].index, 0);
        assert_eq!(decoded[0].kind, ArgKind::Buffer);
        assert_eq!(decoded[0].offset, 128);
        assert_eq!(decoded[1].kind, ArgKind::Constant);
        assert_eq!(decoded[2].nested, Some(vec![1, 2, 3, 4]));
        assert!(ArgumentBufferEncoder2::encode(&[]).is_err());
        assert!(ArgumentBufferEncoder2::decode(&[0u8; 100]).is_err());
    }

    #[test]
    fn indirect_encoder_validates_and_executes_in_order() {
        let mut enc = IndirectEncoder2::new();
        assert!(enc.draw(0, 1).is_err());
        assert!(enc.dispatch(0, 1, 1).is_err());
        assert!(enc.blit_copy(1, 2, 0).is_err());
        enc.draw(24, 2).unwrap();
        enc.dispatch(4, 1, 1).unwrap();
        enc.blit_copy(1, 2, 1024).unwrap();
        assert_eq!(enc.command_count(), 3);
        let bytes = enc.encode();
        assert_eq!(bytes[0], 0);
        let mut log = Vec::new();
        assert_eq!(enc.execute(&mut log), 3);
        assert_eq!(log[0], "draw 24 vertices x 2");
        assert_eq!(log[1], "dispatch 4x1x1");
        assert_eq!(log[2], "copy 1024 bytes 1->2");
        enc.reset();
        assert_eq!(enc.command_count(), 0);
    }

    #[test]
    fn tessellator_quad_counts_and_corners() {
        assert_eq!(
            Tessellator2::triangle_count_for([1.0, 1.0, 1.0, 1.0], [1.0, 1.0]),
            2
        );
        assert_eq!(
            Tessellator2::triangle_count_for([3.0, 2.0, 1.0, 1.0], [1.0, 1.0]),
            18
        );
        assert_eq!(
            Tessellator2::triangle_count_for([100.0, 1.0, 1.0, 1.0], [1.0, 1.0]),
            2 * 64 * 64
        );
        let corners = [
            [0.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [2.0, 2.0, 0.0],
            [0.0, 2.0, 0.0],
        ];
        let tris = Tessellator2::tessellate_quad(corners, [1.0, 1.0, 1.0, 1.0], [1.0, 1.0]);
        assert_eq!(tris.len(), 2);
        // First triangle covers the bottom-left corner.
        assert_eq!(tris[0].0[0].x, 0.0);
        assert_eq!(tris[0].0[0].y, 0.0);
        // The second triangle reaches the top-right corner.
        assert_eq!(tris[1].0[1].x, 2.0);
        assert_eq!(tris[1].0[1].y, 2.0);
    }

    #[test]
    fn ray_tracer_bvh_matches_flat_scan() {
        // A grid of 21 triangles in the z=0 plane.
        let mut tris = Vec::new();
        for i in 0..7 {
            for j in 0..3 {
                let x = i as f32;
                let y = j as f32;
                tris.push(Triangle([
                    red(x, y, 0.0),
                    red(x + 1.0, y, 0.0),
                    red(x, y + 1.0, 0.0),
                ]));
            }
        }
        let mut tracer = RayTracer2::new();
        tracer.build(tris);
        assert_eq!(tracer.triangle_count(), 21);
        assert!(tracer.depth() > 1);
        let origin = [3.25, 1.25, -5.0];
        let direction = [0.0, 0.0, 1.0];
        let hit = tracer.trace(origin, direction).expect("hit");
        let flat = tracer.trace_flat(origin, direction).expect("flat hit");
        assert_eq!(hit.triangle_index, flat.triangle_index);
        assert!((hit.distance - 5.0).abs() < 1e-4);
        assert!(tracer.trace_shadow(origin, direction));
        // A ray that misses everything.
        assert!(tracer.trace([100.0, 100.0, -5.0], direction).is_none());
        assert!(!tracer.trace_shadow([100.0, 100.0, -5.0], direction));
    }
}
