//! Metal round 2: argument buffers, indirect command buffers,
//! function constants, tessellation, and ray tracing.
//!
//! Milestone 32. Argument buffers are real serialized binding
//! tables; indirect command buffers record draw and dispatch
//! commands and replay them into a real `MTLCommandBuffer`.
//! Function constants are real SPIR-V specialization constants
//! (`OpSpecConstant` with a SpecId) applied at pipeline
//! creation on lavapipe, and plain values on the CPU path.
//! Tessellation subdivides a triangle into real smaller
//! triangles on the CPU. Ray tracing is a flat triangle list
//! with a real Moller-Trumbore intersection test: the structure
//! is a mock (no BVH), the intersection math is not.

use super::rasterizer::{Triangle, Vertex};
use super::MTLCommandBuffer;
use std::collections::HashMap;
use std::fmt;

/// What can go wrong in the round-2 Metal APIs.
#[derive(Debug)]
pub enum AdvancedMetalError {
    UnknownConstant(String),
    EmptyBuffer,
    InvalidFactor(f32),
}

impl fmt::Display for AdvancedMetalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownConstant(n) => write!(f, "unknown function constant {n}"),
            Self::EmptyBuffer => write!(f, "argument buffer has no bindings"),
            Self::InvalidFactor(v) => write!(f, "invalid tessellation factor {v}"),
        }
    }
}

impl std::error::Error for AdvancedMetalError {}

// ---------------------------------------------------------------
// Argument buffers
// ---------------------------------------------------------------

/// One resource bound in an argument buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgumentResource {
    Buffer(u32),
    Texture(u32),
    Sampler(String),
}

/// One binding in an argument buffer: an index and a resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgumentBinding {
    pub index: u32,
    pub resource: ArgumentResource,
}

/// An argument buffer: a table of resource bindings. `encoded`
/// serializes the table to bytes (binding count, then per
/// binding index, kind, and id or name), so the host can check
/// exactly what the guest bound.
#[derive(Debug, Clone, Default)]
pub struct MTLArgumentBuffer {
    pub bindings: Vec<ArgumentBinding>,
}

impl MTLArgumentBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_buffer(&mut self, index: u32, buffer_id: u32) {
        self.set(index, ArgumentResource::Buffer(buffer_id));
    }

    pub fn set_texture(&mut self, index: u32, texture_id: u32) {
        self.set(index, ArgumentResource::Texture(texture_id));
    }

    pub fn set_sampler(&mut self, index: u32, sampler: &str) {
        self.set(index, ArgumentResource::Sampler(sampler.to_string()));
    }

    fn set(&mut self, index: u32, resource: ArgumentResource) {
        match self.bindings.iter_mut().find(|b| b.index == index) {
            Some(binding) => binding.resource = resource,
            None => self.bindings.push(ArgumentBinding { index, resource }),
        }
    }

    pub fn binding(&self, index: u32) -> Option<&ArgumentBinding> {
        self.bindings.iter().find(|b| b.index == index)
    }

    pub fn encoded(&self) -> Result<Vec<u8>, AdvancedMetalError> {
        if self.bindings.is_empty() {
            return Err(AdvancedMetalError::EmptyBuffer);
        }
        let mut sorted = self.bindings.clone();
        sorted.sort_by_key(|b| b.index);
        let mut out = Vec::new();
        out.extend_from_slice(&(sorted.len() as u32).to_le_bytes());
        for binding in sorted {
            out.extend_from_slice(&binding.index.to_le_bytes());
            match &binding.resource {
                ArgumentResource::Buffer(id) => {
                    out.push(0);
                    out.extend_from_slice(&id.to_le_bytes());
                }
                ArgumentResource::Texture(id) => {
                    out.push(1);
                    out.extend_from_slice(&id.to_le_bytes());
                }
                ArgumentResource::Sampler(name) => {
                    out.push(2);
                    out.extend_from_slice(&(name.len() as u32).to_le_bytes());
                    out.extend_from_slice(name.as_bytes());
                }
            }
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------
// Indirect command buffers
// ---------------------------------------------------------------

/// One recorded command in an indirect command buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndirectCommand {
    Draw { vertex_count: u32 },
    Dispatch { x: u32, y: u32, z: u32 },
}

/// An indirect command buffer: commands are recorded here and
/// replayed into a command buffer with `execute_into`. Nothing
/// executes on the GPU; the replay is what the host verifies.
#[derive(Debug, Clone, Default)]
pub struct MTLIndirectCommandBuffer {
    pub commands: Vec<IndirectCommand>,
}

impl MTLIndirectCommandBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn draw_primitives(&mut self, vertex_count: u32) {
        self.commands
            .push(IndirectCommand::Draw { vertex_count });
    }

    pub fn dispatch_threads(&mut self, x: u32, y: u32, z: u32) {
        self.commands.push(IndirectCommand::Dispatch { x, y, z });
    }

    pub fn command_count(&self) -> usize {
        self.commands.len()
    }

    pub fn reset(&mut self) {
        self.commands.clear();
    }

    /// Replay every recorded command into `buffer`, in order.
    pub fn execute_into(&self, buffer: &mut MTLCommandBuffer) {
        for command in &self.commands {
            match *command {
                IndirectCommand::Draw { vertex_count } => {
                    buffer.draw_primitives(vertex_count)
                }
                IndirectCommand::Dispatch { x, y, z } => buffer.dispatch_compute(x, y, z),
            }
        }
    }
}

// ---------------------------------------------------------------
// Function constants
// ---------------------------------------------------------------

/// Function constant values for a Metal function: a name, a
/// specialization id, and a float value. In Metal these are
/// `constant T name [[function_constant(id)]]`; here the kernel
/// source references the name and this table supplies the value.
#[derive(Debug, Clone, Default)]
pub struct FunctionConstantValues {
    pub values: HashMap<String, (u32, f32)>,
}

impl FunctionConstantValues {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_float(&mut self, name: &str, spec_id: u32, value: f32) {
        self.values
            .insert(name.to_string(), (spec_id, value));
    }

    pub fn get(&self, name: &str) -> Option<(u32, f32)> {
        self.values.get(name).copied()
    }

    /// The (spec id, value) pairs sorted by spec id, for
    /// pipeline creation.
    pub fn sorted_pairs(&self) -> Vec<(u32, f32)> {
        let mut pairs: Vec<(u32, f32)> =
            self.values.values().copied().collect();
        pairs.sort_by_key(|(id, _)| *id);
        pairs
    }
}

// ---------------------------------------------------------------
// Tessellation
// ---------------------------------------------------------------

/// Tessellation state: the patch kind and the factors that
/// decide how many subdivisions each edge gets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TessellationPatchType {
    Triangle,
    Quad,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MTLTessellationState {
    pub patch_type: TessellationPatchType,
    pub edge_factor: f32,
    pub inside_factor: f32,
}

impl MTLTessellationState {
    pub fn new(edge_factor: f32, inside_factor: f32) -> Self {
        Self {
            patch_type: TessellationPatchType::Triangle,
            edge_factor,
            inside_factor,
        }
    }

    /// The subdivision count per edge: the edge factor rounded
    /// up, clamped to 1..=8.
    pub fn subdivisions(&self) -> Result<usize, AdvancedMetalError> {
        if !(self.edge_factor > 0.0) || !self.edge_factor.is_finite() {
            return Err(AdvancedMetalError::InvalidFactor(self.edge_factor));
        }
        Ok((self.edge_factor.ceil() as usize).clamp(1, 8))
    }
}

fn lerp_vertex(a: &Vertex, b: &Vertex, c: &Vertex, u: f32, v: f32, w: f32) -> Vertex {
    let color = [
        a.color[0] * u + b.color[0] * v + c.color[0] * w,
        a.color[1] * u + b.color[1] * v + c.color[1] * w,
        a.color[2] * u + b.color[2] * v + c.color[2] * w,
        a.color[3] * u + b.color[3] * v + c.color[3] * w,
    ];
    Vertex::new(
        a.x * u + b.x * v + c.x * w,
        a.y * u + b.y * v + c.y * w,
        a.z * u + b.z * v + c.z * w,
        color,
    )
}

/// Subdivide a triangle into `n` x `n` small triangles on the
/// CPU, where `n` comes from the tessellation state. Grid point
/// P(i, j) is A + (i/n)(B-A) + (j/n)(C-A); each grid cell yields
/// one up triangle and, except on the hypotenuse, one down
/// triangle. The result covers the original triangle exactly.
pub fn tessellate_triangle(
    triangle: &Triangle,
    state: &MTLTessellationState,
) -> Result<Vec<Triangle>, AdvancedMetalError> {
    let n = state.subdivisions()? as i32;
    let a = &triangle.0[0];
    let b = &triangle.0[1];
    let c = &triangle.0[2];
    let point = |i: i32, j: i32| -> Vertex {
        let fi = i as f32 / n as f32;
        let fj = j as f32 / n as f32;
        lerp_vertex(a, b, c, 1.0 - fi - fj, fi, fj)
    };
    let mut out = Vec::with_capacity((n * n) as usize);
    for row in 0..n {
        for col in 0..(n - row) {
            out.push(Triangle([
                point(row, col),
                point(row + 1, col),
                point(row, col + 1),
            ]));
            if row + col + 1 < n {
                out.push(Triangle([
                    point(row + 1, col),
                    point(row + 1, col + 1),
                    point(row, col + 1),
                ]));
            }
        }
    }
    debug_assert_eq!(out.len(), (n * n) as usize);
    Ok(out)
}

// ---------------------------------------------------------------
// Ray tracing
// ---------------------------------------------------------------

/// One ray hit: the distance along the ray, the triangle hit,
/// and the barycentric coordinates of the hit point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RayHit {
    pub distance: f32,
    pub triangle_index: usize,
    pub u: f32,
    pub v: f32,
}

/// An acceleration structure: a flat list of triangles. This is
/// a mock in the sense that there is no BVH; the intersection
/// test itself is the real Moller-Trumbore test, run against
/// every triangle, and the nearest hit wins.
#[derive(Debug, Clone, Default)]
pub struct MTLAccelerationStructure {
    pub triangles: Vec<Triangle>,
}

impl MTLAccelerationStructure {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn build(&mut self, triangles: Vec<Triangle>) {
        self.triangles = triangles;
    }

    pub fn triangle_count(&self) -> usize {
        self.triangles.len()
    }

    /// Intersect a ray with the structure. The direction is used
    /// as given, so `distance` is in units of the direction
    /// vector. Returns the nearest hit, or None.
    pub fn intersect(
        &self,
        origin: [f32; 3],
        direction: [f32; 3],
    ) -> Option<RayHit> {
        let mut best: Option<RayHit> = None;
        for (index, triangle) in self.triangles.iter().enumerate() {
            if let Some(hit) = intersect_triangle(origin, direction, triangle) {
                let nearer = match best {
                    None => true,
                    Some(prev) => hit.distance < prev.distance,
                };
                if nearer {
                    best = Some(RayHit {
                        distance: hit.distance,
                        triangle_index: index,
                        u: hit.u,
                        v: hit.v,
                    });
                }
            }
        }
        best
    }
}

fn intersect_triangle(
    origin: [f32; 3],
    direction: [f32; 3],
    triangle: &Triangle,
) -> Option<RayHit> {
    let v0 = triangle.0[0];
    let v1 = triangle.0[1];
    let v2 = triangle.0[2];
    let e1 = [v1.x - v0.x, v1.y - v0.y, v1.z - v0.z];
    let e2 = [v2.x - v0.x, v2.y - v0.y, v2.z - v0.z];
    let p = cross(direction, e2);
    let det = dot(e1, p);
    if det.abs() < 1e-8 {
        return None;
    }
    let inv_det = 1.0 / det;
    let t = [
        origin[0] - v0.x,
        origin[1] - v0.y,
        origin[2] - v0.z,
    ];
    let u = dot(t, p) * inv_det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(t, e1);
    let v = dot(direction, q) * inv_det;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let distance = dot(e2, q) * inv_det;
    if distance <= 1e-6 {
        return None;
    }
    Some(RayHit {
        distance,
        triangle_index: 0,
        u,
        v,
    })
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rasterizer::test_triangle;
    use crate::VulkanCommand;

    #[test]
    fn argument_buffer_encodes_bindings_sorted_by_index() {
        let mut buf = MTLArgumentBuffer::new();
        buf.set_texture(2, 7);
        buf.set_buffer(0, 42);
        buf.set_sampler(1, "linear");
        buf.set_buffer(0, 43);
        assert_eq!(
            buf.binding(0).unwrap().resource,
            ArgumentResource::Buffer(43)
        );
        let bytes = buf.encoded().unwrap();
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 3);
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 0);
        assert_eq!(bytes[8], 0);
        assert_eq!(
            u32::from_le_bytes(bytes[9..13].try_into().unwrap()),
            43
        );
        assert!(matches!(MTLArgumentBuffer::new().encoded(), Err(_)));
    }

    #[test]
    fn indirect_command_buffer_replays_in_order() {
        let mut icb = MTLIndirectCommandBuffer::new();
        icb.draw_primitives(3);
        icb.dispatch_threads(2, 1, 1);
        icb.draw_primitives(6);
        assert_eq!(icb.command_count(), 3);
        let mut queue = crate::MTLCommandQueue {
            device_name: "test".to_string(),
            next_buffer_id: 0,
        };
        let mut buffer = queue.make_command_buffer();
        icb.execute_into(&mut buffer);
        assert_eq!(
            buffer.commands(),
            &[
                VulkanCommand::Draw {
                    vertex_count: 3,
                    first_vertex: 0
                },
                VulkanCommand::DispatchCompute {
                    group_count_x: 2,
                    group_count_y: 1,
                    group_count_z: 1
                },
                VulkanCommand::Draw {
                    vertex_count: 6,
                    first_vertex: 0
                },
            ]
        );
        icb.reset();
        assert_eq!(icb.command_count(), 0);
    }

    #[test]
    fn tessellation_subdivides_into_n_squared_triangles() {
        let state = MTLTessellationState::new(2.0, 2.0);
        let tris = tessellate_triangle(&test_triangle(), &state).unwrap();
        assert_eq!(tris.len(), 4);
        // Every subdivided vertex lies on the original triangle:
        // its barycentric weights sum to 1 and stay in range.
        for tri in &tris {
            for v in &tri.0 {
                assert!(v.x >= -0.5 && v.x <= 0.5);
                assert!(v.y >= -0.5 && v.y <= 0.5);
            }
        }
        let one = MTLTessellationState::new(1.0, 1.0);
        let single = tessellate_triangle(&test_triangle(), &one).unwrap();
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].0[0].x, test_triangle().0[0].x);
        assert!(matches!(
            MTLTessellationState::new(0.0, 1.0).subdivisions(),
            Err(_)
        ));
        assert_eq!(MTLTessellationState::new(100.0, 1.0).subdivisions().unwrap(), 8);
    }

    #[test]
    fn ray_tracing_hits_the_triangle_and_misses_beside_it() {
        let mut accel = MTLAccelerationStructure::new();
        let mut tri = test_triangle();
        // Move the triangle to z = -2 so the ray travels.
        for v in tri.0.iter_mut() {
            v.z = -2.0;
        }
        accel.build(vec![tri]);
        assert_eq!(accel.triangle_count(), 1);
        let hit = accel.intersect([0.0, 0.0, 0.0], [0.0, 0.0, -1.0]).unwrap();
        assert_eq!(hit.triangle_index, 0);
        assert!((hit.distance - 2.0).abs() < 1e-5);
        assert!(accel.intersect([2.0, 0.0, 0.0], [0.0, 0.0, -1.0]).is_none());
        assert!(accel.intersect([0.0, 0.0, 0.0], [0.0, 0.0, 1.0]).is_none());
        assert!(accel.intersect([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]).is_none());
    }

    #[test]
    fn ray_tracing_returns_the_nearest_of_two_triangles() {
        let mut accel = MTLAccelerationStructure::new();
        let mut near = test_triangle();
        let mut far = test_triangle();
        for v in near.0.iter_mut() {
            v.z = -1.0;
        }
        for v in far.0.iter_mut() {
            v.z = -3.0;
        }
        accel.build(vec![far, near]);
        let hit = accel.intersect([0.0, 0.0, 0.0], [0.0, 0.0, -1.0]).unwrap();
        assert_eq!(hit.triangle_index, 1);
        assert!((hit.distance - 1.0).abs() < 1e-5);
    }
}
