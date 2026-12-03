
//! Round 7 additions (Milestone 85): the depth-stencil
//! fragment test as a combined pipeline (depth clip or
//! clamp, per-face stencil compare with read and write
//! masks, the eight stencil operations with wrap and clamp
//! variants, depth bias with constant and slope-scaled
//! terms, and per-fragment outcomes with batch statistics),
//! indirect command buffers (fixed-slot encoding of draw,
//! indexed draw, and dispatch commands, validation against
//! bound buffer sizes, execution accounting, and range
//! reset), acceleration-structure build planning (a
//! binned-SAH BVH over AABBs with build statistics, refit
//! after instance movement, and a rebuild decision from the
//! cost ratio), and sparse texture tile mapping (per-mip
//! tile grids over 64 KiB pages, residency tracking with
//! double-map and unmap errors, and residency queries for a
//! texel footprint).

use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq)]
pub enum Round7Error {
    InvalidFragment(String),
    InvalidCommand(String),
    InvalidBvh(String),
    InvalidSparse(String),
}

pub type Round7Result<T> = Result<T, Round7Error>;

// ---------- depth-stencil fragment test ----------

/// A comparison function (MTLCompareFunction). The first
/// operand is the incoming value (fragment depth or stencil
/// reference), the second is the stored value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compare7 {
    Never,
    Less,
    Equal,
    LessEqual,
    Greater,
    NotEqual,
    GreaterEqual,
    Always,
}

impl Compare7 {
    pub fn test_f32(&self, incoming: f32, stored: f32) -> bool {
        match self {
            Self::Never => false,
            Self::Less => incoming < stored,
            Self::Equal => incoming == stored,
            Self::LessEqual => incoming <= stored,
            Self::Greater => incoming > stored,
            Self::NotEqual => incoming != stored,
            Self::GreaterEqual => incoming >= stored,
            Self::Always => true,
        }
    }

    pub fn test_u8(&self, incoming: u8, stored: u8) -> bool {
        match self {
            Self::Never => false,
            Self::Less => incoming < stored,
            Self::Equal => incoming == stored,
            Self::LessEqual => incoming <= stored,
            Self::Greater => incoming > stored,
            Self::NotEqual => incoming != stored,
            Self::GreaterEqual => incoming >= stored,
            Self::Always => true,
        }
    }
}

/// A stencil operation (MTLStencilOperation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StencilOp7 {
    Keep,
    Zero,
    Replace,
    IncrementClamp,
    DecrementClamp,
    Invert,
    IncrementWrap,
    DecrementWrap,
}

impl StencilOp7 {
    pub fn apply(&self, stored: u8, reference: u8) -> u8 {
        match self {
            Self::Keep => stored,
            Self::Zero => 0,
            Self::Replace => reference,
            Self::IncrementClamp => stored.saturating_add(1),
            Self::DecrementClamp => stored.saturating_sub(1),
            Self::Invert => !stored,
            Self::IncrementWrap => stored.wrapping_add(1),
            Self::DecrementWrap => stored.wrapping_sub(1),
        }
    }
}

/// Per-face stencil state (MTLStencilDescriptor).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StencilFace7 {
    pub compare: Compare7,
    pub fail_op: StencilOp7,
    pub depth_fail_op: StencilOp7,
    pub pass_op: StencilOp7,
    pub read_mask: u8,
    pub write_mask: u8,
}

impl StencilFace7 {
    pub fn new(compare: Compare7, pass_op: StencilOp7) -> Self {
        Self {
            compare,
            fail_op: StencilOp7::Keep,
            depth_fail_op: StencilOp7::Keep,
            pass_op,
            read_mask: 0xFF,
            write_mask: 0xFF,
        }
    }
}

/// How fragment depth outside [0, 1] is handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepthClipMode7 {
    Clip,
    Clamp,
}

/// A depth-stencil state (MTLDepthStencilState plus the
/// render-encoder depth bias).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DepthStencilState7 {
    pub depth_compare: Compare7,
    pub depth_write_enabled: bool,
    pub depth_bias: f32,
    pub depth_bias_slope_scale: f32,
    /// Clamps the magnitude of the total bias when nonzero.
    pub depth_bias_clamp: f32,
    pub depth_clip_mode: DepthClipMode7,
    pub stencil_enabled: bool,
    pub front_face: StencilFace7,
    pub back_face: StencilFace7,
}

impl DepthStencilState7 {
    pub fn new(depth_compare: Compare7) -> Self {
        let face = StencilFace7::new(Compare7::Always, StencilOp7::Keep);
        Self {
            depth_compare,
            depth_write_enabled: true,
            depth_bias: 0.0,
            depth_bias_slope_scale: 0.0,
            depth_bias_clamp: 0.0,
            depth_clip_mode: DepthClipMode7::Clip,
            stencil_enabled: false,
            front_face: face,
            back_face: face,
        }
    }

    /// The biased depth used for the depth test: depth plus
    /// the constant bias plus slope scale times the depth
    /// derivative magnitude, with the bias term clamped when
    /// a clamp is set.
    pub fn biased_depth(&self, depth: f32, derivative: f32) -> f32 {
        let mut bias = self.depth_bias + self.depth_bias_slope_scale * derivative.abs();
        if self.depth_bias_clamp > 0.0 {
            bias = bias.clamp(-self.depth_bias_clamp, self.depth_bias_clamp);
        }
        depth + bias
    }
}

/// One fragment entering the depth-stencil test.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fragment7 {
    pub x: u32,
    pub y: u32,
    pub depth: f32,
    pub stencil_reference: u8,
    pub front_facing: bool,
    /// Max |dz/dx|, |dz/dy| estimate for slope-scaled bias.
    pub depth_derivative: f32,
}

/// What happened to one fragment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FragmentOutcome7 {
    pub passed: bool,
    pub clipped: bool,
    pub stencil_failed: bool,
    pub depth_failed: bool,
    pub stencil_op_applied: bool,
    pub depth_written: bool,
    pub new_stencil: u8,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FragmentStats7 {
    pub tested: u64,
    pub passed: u64,
    pub clipped: u64,
    pub stencil_failed: u64,
    pub depth_failed: u64,
    pub stencil_ops_applied: u64,
    pub depth_writes: u64,
}

/// A depth and stencil attachment pair.
#[derive(Debug, Clone, PartialEq)]
pub struct DepthStencilBuffer7 {
    pub width: u32,
    pub height: u32,
    depth: Vec<f32>,
    stencil: Vec<u8>,
}

impl DepthStencilBuffer7 {
    pub fn new(width: u32, height: u32, clear_depth: f32, clear_stencil: u8) -> Round7Result<Self> {
        if width == 0 || height == 0 {
            return Err(Round7Error::InvalidFragment(
                "attachment dimensions must be positive".to_string(),
            ));
        }
        let count = width as usize * height as usize;
        Ok(Self {
            width,
            height,
            depth: vec![clear_depth; count],
            stencil: vec![clear_stencil; count],
        })
    }

    pub fn depth_at(&self, x: u32, y: u32) -> Option<f32> {
        self.depth.get(y as usize * self.width as usize + x as usize).copied()
    }

    pub fn stencil_at(&self, x: u32, y: u32) -> Option<u8> {
        self.stencil.get(y as usize * self.width as usize + x as usize).copied()
    }

    fn write_stencil(&mut self, index: usize, face: &StencilFace7, op: StencilOp7, reference: u8) {
        let stored = self.stencil[index];
        let result = op.apply(stored, reference);
        self.stencil[index] = (result & face.write_mask) | (stored & !face.write_mask);
    }

    /// Run one fragment through the test in Metal's order:
    /// depth clip or clamp, stencil test, depth test with
    /// bias, then the pass operation and depth write.
    pub fn apply(
        &mut self,
        state: &DepthStencilState7,
        fragment: &Fragment7,
    ) -> Round7Result<FragmentOutcome7> {
        if fragment.x >= self.width || fragment.y >= self.height {
            return Err(Round7Error::InvalidFragment(format!(
                "fragment ({}, {}) outside the attachment",
                fragment.x, fragment.y
            )));
        }
        let index = fragment.y as usize * self.width as usize + fragment.x as usize;
        let mut outcome = FragmentOutcome7 {
            passed: false,
            clipped: false,
            stencil_failed: false,
            depth_failed: false,
            stencil_op_applied: false,
            depth_written: false,
            new_stencil: self.stencil[index],
        };
        // Depth clip/clamp.
        let mut depth = fragment.depth;
        if !(0.0..=1.0).contains(&depth) {
            match state.depth_clip_mode {
                DepthClipMode7::Clip => {
                    outcome.clipped = true;
                    return Ok(outcome);
                }
                DepthClipMode7::Clamp => depth = depth.clamp(0.0, 1.0),
            }
        }
        let face = if fragment.front_facing {
            &state.front_face
        } else {
            &state.back_face
        };
        // Stencil test.
        if state.stencil_enabled {
            let stored = self.stencil[index] & face.read_mask;
            let reference = fragment.stencil_reference & face.read_mask;
            if !face.compare.test_u8(reference, stored) {
                self.write_stencil(index, face, face.fail_op, fragment.stencil_reference);
                outcome.stencil_failed = true;
                outcome.stencil_op_applied = true;
                outcome.new_stencil = self.stencil[index];
                return Ok(outcome);
            }
        }
        // Depth test with bias.
        let biased = state.biased_depth(depth, fragment.depth_derivative);
        if !state.depth_compare.test_f32(biased, self.depth[index]) {
            if state.stencil_enabled {
                self.write_stencil(index, face, face.depth_fail_op, fragment.stencil_reference);
                outcome.stencil_op_applied = true;
            }
            outcome.depth_failed = true;
            outcome.new_stencil = self.stencil[index];
            return Ok(outcome);
        }
        // Pass: stencil pass op, then depth write.
        if state.stencil_enabled {
            self.write_stencil(index, face, face.pass_op, fragment.stencil_reference);
            outcome.stencil_op_applied = true;
        }
        if state.depth_write_enabled {
            self.depth[index] = depth;
            outcome.depth_written = true;
        }
        outcome.passed = true;
        outcome.new_stencil = self.stencil[index];
        Ok(outcome)
    }

    pub fn apply_batch(
        &mut self,
        state: &DepthStencilState7,
        fragments: &[Fragment7],
    ) -> Round7Result<FragmentStats7> {
        let mut stats = FragmentStats7::default();
        for fragment in fragments {
            let outcome = self.apply(state, fragment)?;
            stats.tested += 1;
            if outcome.passed {
                stats.passed += 1;
            }
            if outcome.clipped {
                stats.clipped += 1;
            }
            if outcome.stencil_failed {
                stats.stencil_failed += 1;
            }
            if outcome.depth_failed {
                stats.depth_failed += 1;
            }
            if outcome.stencil_op_applied {
                stats.stencil_ops_applied += 1;
            }
            if outcome.depth_written {
                stats.depth_writes += 1;
            }
        }
        Ok(stats)
    }
}

// ---------- indirect command buffers ----------

/// One indirect command (MTLIndirectCommandBuffer entries).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndirectCommand7 {
    Draw {
        vertex_start: u32,
        vertex_count: u32,
        instance_count: u32,
        base_instance: u32,
    },
    DrawIndexed {
        index_count: u32,
        instance_count: u32,
        index_start: u32,
        base_vertex: u32,
        base_instance: u32,
    },
    Dispatch {
        threadgroups: [u32; 3],
        threads_per_group: [u32; 3],
    },
}

const SLOT_BYTES7: usize = 32;
const KIND_EMPTY7: u32 = 0;
const KIND_DRAW7: u32 = 1;
const KIND_DRAW_INDEXED7: u32 = 2;
const KIND_DISPATCH7: u32 = 3;

/// Buffer bindings an indirect command buffer validates
/// against at execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndirectBindings7 {
    pub vertex_buffer_bytes: u64,
    pub vertex_stride: u64,
    pub index_buffer_bytes: u64,
    pub index_size: u64,
    pub max_threads_per_threadgroup: u32,
}

impl Default for IndirectBindings7 {
    fn default() -> Self {
        Self {
            vertex_buffer_bytes: 0,
            vertex_stride: 0,
            index_buffer_bytes: 0,
            index_size: 4,
            max_threads_per_threadgroup: 1024,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IndirectStats7 {
    pub draws: u64,
    pub dispatches: u64,
    pub vertices: u64,
    pub threads: u64,
    pub empty_slots: u64,
}

/// An indirect command buffer with fixed 32-byte slots:
/// a kind word followed by seven argument words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndirectCommandBuffer7 {
    slots: Vec<Option<IndirectCommand7>>,
}

impl IndirectCommandBuffer7 {
    pub fn new(capacity: usize) -> Round7Result<Self> {
        if capacity == 0 {
            return Err(Round7Error::InvalidCommand(
                "command buffer capacity must be positive".to_string(),
            ));
        }
        Ok(Self {
            slots: vec![None; capacity],
        })
    }

    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    pub fn encode(&mut self, slot: usize, command: IndirectCommand7) -> Round7Result<()> {
        let entry = self.slots.get_mut(slot).ok_or_else(|| {
            Round7Error::InvalidCommand(format!("slot {slot} out of range"))
        })?;
        *entry = Some(command);
        Ok(())
    }

    pub fn command(&self, slot: usize) -> Option<IndirectCommand7> {
        self.slots.get(slot).copied().flatten()
    }

    /// Reset slots to empty (MTLIndirectCommandBuffer reset).
    pub fn reset(&mut self, range: std::ops::Range<usize>) -> Round7Result<()> {
        if range.end > self.slots.len() || range.start > range.end {
            return Err(Round7Error::InvalidCommand(format!(
                "reset range {range:?} out of bounds"
            )));
        }
        for slot in &mut self.slots[range] {
            *slot = None;
        }
        Ok(())
    }

    /// The encoded bytes: a capacity word, a reserved word,
    /// then 32-byte slots.
    pub fn bytes(&self) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(&(self.slots.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        for slot in &self.slots {
            let mut words = [0u32; 8];
            match slot {
                None => {}
                Some(IndirectCommand7::Draw {
                    vertex_start,
                    vertex_count,
                    instance_count,
                    base_instance,
                }) => {
                    words = [
                        KIND_DRAW7,
                        *vertex_start,
                        *vertex_count,
                        *instance_count,
                        *base_instance,
                        0,
                        0,
                        0,
                    ];
                }
                Some(IndirectCommand7::DrawIndexed {
                    index_count,
                    instance_count,
                    index_start,
                    base_vertex,
                    base_instance,
                }) => {
                    words = [
                        KIND_DRAW_INDEXED7,
                        *index_count,
                        *instance_count,
                        *index_start,
                        *base_vertex,
                        *base_instance,
                        0,
                        0,
                    ];
                }
                Some(IndirectCommand7::Dispatch {
                    threadgroups,
                    threads_per_group,
                }) => {
                    words = [
                        KIND_DISPATCH7,
                        threadgroups[0],
                        threadgroups[1],
                        threadgroups[2],
                        threads_per_group[0],
                        threads_per_group[1],
                        threads_per_group[2],
                        0,
                    ];
                }
            }
            for word in words {
                out.extend_from_slice(&word.to_le_bytes());
            }
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Round7Result<Self> {
        if bytes.len() < 8 {
            return Err(Round7Error::InvalidCommand(
                "command buffer bytes truncated".to_string(),
            ));
        }
        let word = |at: usize| -> u32 {
            u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
        };
        let capacity = word(0) as usize;
        if bytes.len() != 8 + capacity * SLOT_BYTES7 {
            return Err(Round7Error::InvalidCommand(
                "command buffer size does not match its capacity".to_string(),
            ));
        }
        let mut slots = Vec::new();
        for i in 0..capacity {
            let at = 8 + i * SLOT_BYTES7;
            let w: Vec<u32> = (0..8).map(|j| word(at + j * 4)).collect();
            let command = match w[0] {
                KIND_EMPTY7 => None,
                KIND_DRAW7 => Some(IndirectCommand7::Draw {
                    vertex_start: w[1],
                    vertex_count: w[2],
                    instance_count: w[3],
                    base_instance: w[4],
                }),
                KIND_DRAW_INDEXED7 => Some(IndirectCommand7::DrawIndexed {
                    index_count: w[1],
                    instance_count: w[2],
                    index_start: w[3],
                    base_vertex: w[4],
                    base_instance: w[5],
                }),
                KIND_DISPATCH7 => Some(IndirectCommand7::Dispatch {
                    threadgroups: [w[1], w[2], w[3]],
                    threads_per_group: [w[4], w[5], w[6]],
                }),
                other => {
                    return Err(Round7Error::InvalidCommand(format!(
                        "unknown command kind {other}"
                    )))
                }
            };
            slots.push(command);
        }
        Ok(Self { slots })
    }

    fn validate(
        &self,
        slot: usize,
        command: &IndirectCommand7,
        bindings: &IndirectBindings7,
    ) -> Round7Result<()> {
        match command {
            IndirectCommand7::Draw {
                vertex_start,
                vertex_count,
                ..
            } => {
                if bindings.vertex_stride == 0 {
                    return Err(Round7Error::InvalidCommand(format!(
                        "slot {slot}: draw without a vertex stride"
                    )));
                }
                let needed =
                    (*vertex_start as u64 + *vertex_count as u64) * bindings.vertex_stride;
                if needed > bindings.vertex_buffer_bytes {
                    return Err(Round7Error::InvalidCommand(format!(
                        "slot {slot}: draw needs {needed} vertex bytes, buffer has {}",
                        bindings.vertex_buffer_bytes
                    )));
                }
            }
            IndirectCommand7::DrawIndexed {
                index_count,
                index_start,
                ..
            } => {
                if bindings.index_size == 0 {
                    return Err(Round7Error::InvalidCommand(format!(
                        "slot {slot}: indexed draw without an index size"
                    )));
                }
                let needed = (*index_start as u64 + *index_count as u64) * bindings.index_size;
                if needed > bindings.index_buffer_bytes {
                    return Err(Round7Error::InvalidCommand(format!(
                        "slot {slot}: indexed draw needs {needed} index bytes, buffer has {}",
                        bindings.index_buffer_bytes
                    )));
                }
            }
            IndirectCommand7::Dispatch {
                threadgroups,
                threads_per_group,
            } => {
                if threadgroups.contains(&0) || threads_per_group.contains(&0) {
                    return Err(Round7Error::InvalidCommand(format!(
                        "slot {slot}: dispatch dimensions must be positive"
                    )));
                }
                let per_group: u64 = threads_per_group.iter().map(|v| *v as u64).product();
                if per_group > bindings.max_threads_per_threadgroup as u64 {
                    return Err(Round7Error::InvalidCommand(format!(
                        "slot {slot}: {per_group} threads per group exceeds the limit {}",
                        bindings.max_threads_per_threadgroup
                    )));
                }
            }
        }
        Ok(())
    }

    /// Validate every command against the bindings, then
    /// account the execution: draw and dispatch counts,
    /// total vertices, and total threads.
    pub fn execute(&self, bindings: &IndirectBindings7) -> Round7Result<IndirectStats7> {
        let mut stats = IndirectStats7::default();
        for (slot, command) in self.slots.iter().enumerate() {
            let Some(command) = command else {
                stats.empty_slots += 1;
                continue;
            };
            self.validate(slot, command, bindings)?;
            match command {
                IndirectCommand7::Draw {
                    vertex_count,
                    instance_count,
                    ..
                } => {
                    stats.draws += 1;
                    stats.vertices += *vertex_count as u64 * *instance_count as u64;
                }
                IndirectCommand7::DrawIndexed {
                    index_count,
                    instance_count,
                    ..
                } => {
                    stats.draws += 1;
                    stats.vertices += *index_count as u64 * *instance_count as u64;
                }
                IndirectCommand7::Dispatch {
                    threadgroups,
                    threads_per_group,
                } => {
                    stats.dispatches += 1;
                    let groups: u64 = threadgroups.iter().map(|v| *v as u64).product();
                    let per_group: u64 = threads_per_group.iter().map(|v| *v as u64).product();
                    stats.threads += groups * per_group;
                }
            }
        }
        Ok(stats)
    }
}

// ---------- BVH build planning ----------

/// An axis-aligned bounding box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb7 {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Aabb7 {
    pub fn new(min: [f32; 3], max: [f32; 3]) -> Round7Result<Self> {
        for axis in 0..3 {
            if min[axis] > max[axis] {
                return Err(Round7Error::InvalidBvh(format!(
                    "AABB min exceeds max on axis {axis}"
                )));
            }
        }
        Ok(Self { min, max })
    }

    pub fn around(center: [f32; 3], half: f32) -> Self {
        Self {
            min: [center[0] - half, center[1] - half, center[2] - half],
            max: [center[0] + half, center[1] + half, center[2] + half],
        }
    }

    pub fn union(&self, other: &Aabb7) -> Aabb7 {
        let mut min = [0.0; 3];
        let mut max = [0.0; 3];
        for axis in 0..3 {
            min[axis] = self.min[axis].min(other.min[axis]);
            max[axis] = self.max[axis].max(other.max[axis]);
        }
        Aabb7 { min, max }
    }

    pub fn surface_area(&self) -> f32 {
        let dx = (self.max[0] - self.min[0]).max(0.0);
        let dy = (self.max[1] - self.min[1]).max(0.0);
        let dz = (self.max[2] - self.min[2]).max(0.0);
        2.0 * (dx * dy + dy * dz + dz * dx)
    }

    pub fn centroid(&self) -> [f32; 3] {
        [
            (self.min[0] + self.max[0]) / 2.0,
            (self.min[1] + self.max[1]) / 2.0,
            (self.min[2] + self.max[2]) / 2.0,
        ]
    }

    pub fn contains(&self, other: &Aabb7) -> bool {
        (0..3).all(|axis| self.min[axis] <= other.min[axis] && other.max[axis] <= self.max[axis])
    }
}

#[derive(Debug, Clone, PartialEq)]
struct BvhNode7 {
    bounds: Aabb7,
    /// Child node indices for interior nodes; None for leaves.
    children: Option<(usize, usize)>,
    /// Primitive range for leaves.
    prim_start: usize,
    prim_count: usize,
    depth: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BvhStats7 {
    pub nodes: usize,
    pub leaves: usize,
    pub depth: usize,
    pub prims: usize,
    pub sah_cost: f64,
}

/// A binned-SAH BVH over primitive AABBs, planned the way a
/// Metal acceleration-structure build sizes its output:
/// node count, depth, SAH cost, compacted size, and a refit
/// path for moved instances.
#[derive(Debug, Clone, PartialEq)]
pub struct BvhPlanner7 {
    nodes: Vec<BvhNode7>,
    prim_order: Vec<usize>,
    build_cost: f64,
    max_leaf: usize,
}

const BVH_BINS7: usize = 16;

impl BvhPlanner7 {
    pub fn build(aabbs: &[Aabb7], max_leaf: usize) -> Round7Result<Self> {
        if aabbs.is_empty() {
            return Err(Round7Error::InvalidBvh(
                "a BVH needs at least one primitive".to_string(),
            ));
        }
        if max_leaf == 0 {
            return Err(Round7Error::InvalidBvh(
                "max_leaf must be positive".to_string(),
            ));
        }
        let mut planner = BvhPlanner7 {
            nodes: Vec::new(),
            prim_order: (0..aabbs.len()).collect(),
            build_cost: 0.0,
            max_leaf,
        };
        planner.build_node(aabbs, 0, aabbs.len(), 0);
        planner.build_cost = planner.sah_cost();
        Ok(planner)
    }

    fn build_node(&mut self, aabbs: &[Aabb7], start: usize, count: usize, depth: usize) -> usize {
        let mut bounds = aabbs[self.prim_order[start]];
        let mut centroid_bounds = Aabb7::around(aabbs[self.prim_order[start]].centroid(), 0.0);
        for i in start + 1..start + count {
            let aabb = aabbs[self.prim_order[i]];
            bounds = bounds.union(&aabb);
            centroid_bounds = centroid_bounds.union(&Aabb7::around(aabb.centroid(), 0.0));
        }
        let node_index = self.nodes.len();
        self.nodes.push(BvhNode7 {
            bounds,
            children: None,
            prim_start: start,
            prim_count: count,
            depth,
        });
        if count <= self.max_leaf {
            return node_index;
        }
        // Largest centroid extent axis.
        let extents = [
            centroid_bounds.max[0] - centroid_bounds.min[0],
            centroid_bounds.max[1] - centroid_bounds.min[1],
            centroid_bounds.max[2] - centroid_bounds.min[2],
        ];
        let axis = (0..3)
            .max_by(|a, b| extents[*a].partial_cmp(&extents[*b]).unwrap())
            .unwrap();
        if extents[axis] <= 0.0 {
            return node_index;
        }
        // Bin primitives by centroid along the axis.
        let cmin = centroid_bounds.min[axis];
        let scale = BVH_BINS7 as f32 / extents[axis];
        let mut bin_counts = [0usize; BVH_BINS7];
        let mut bin_bounds: Vec<Option<Aabb7>> = vec![None; BVH_BINS7];
        for i in start..start + count {
            let aabb = aabbs[self.prim_order[i]];
            let bin = (((aabb.centroid()[axis] - cmin) * scale) as usize).min(BVH_BINS7 - 1);
            bin_counts[bin] += 1;
            bin_bounds[bin] = Some(match bin_bounds[bin] {
                Some(existing) => existing.union(&aabb),
                None => aabb,
            });
        }
        // Evaluate splits between bins with the SAH.
        let parent_area = bounds.surface_area().max(f32::MIN_POSITIVE);
        let leaf_cost = count as f64;
        let mut best: Option<(usize, f64)> = None;
        for split in 1..BVH_BINS7 {
            let (mut left_bounds, mut right_bounds) = (None::<Aabb7>, None::<Aabb7>);
            let (mut left_count, mut right_count) = (0usize, 0usize);
            for bin in 0..split {
                if let Some(b) = bin_bounds[bin] {
                    left_bounds = Some(left_bounds.map(|e| e.union(&b)).unwrap_or(b));
                    left_count += bin_counts[bin];
                }
            }
            for bin in split..BVH_BINS7 {
                if let Some(b) = bin_bounds[bin] {
                    right_bounds = Some(right_bounds.map(|e| e.union(&b)).unwrap_or(b));
                    right_count += bin_counts[bin];
                }
            }
            let (Some(lb), Some(rb)) = (left_bounds, right_bounds) else {
                continue;
            };
            if left_count == 0 || right_count == 0 {
                continue;
            }
            let cost = 1.0
                + (left_count as f64 * lb.surface_area() as f64
                    + right_count as f64 * rb.surface_area() as f64)
                    / parent_area as f64;
            if best.map(|(_, c)| cost < c).unwrap_or(true) {
                best = Some((split, cost));
            }
        }
        let Some((split, split_cost)) = best else {
            return node_index;
        };
        if split_cost >= leaf_cost {
            return node_index;
        }
        // Partition primitives by bin.
        let mut mid = start;
        let mut i = start;
        let mut end = start + count;
        while i < end {
            let aabb = aabbs[self.prim_order[i]];
            let bin = (((aabb.centroid()[axis] - cmin) * scale) as usize).min(BVH_BINS7 - 1);
            if bin < split {
                self.prim_order.swap(i, mid);
                mid += 1;
                i += 1;
            } else {
                end -= 1;
                self.prim_order.swap(i, end);
            }
        }
        let left_count = mid - start;
        if left_count == 0 || left_count == count {
            return node_index;
        }
        let left = self.build_node(aabbs, start, left_count, depth + 1);
        let right = self.build_node(aabbs, mid, count - left_count, depth + 1);
        self.nodes[node_index].children = Some((left, right));
        self.nodes[node_index].prim_count = 0;
        node_index
    }

    fn sah_cost(&self) -> f64 {
        let root_area = self.nodes[0].bounds.surface_area().max(f32::MIN_POSITIVE) as f64;
        let mut cost = 0.0;
        for node in &self.nodes {
            let area_ratio = node.bounds.surface_area() as f64 / root_area;
            if node.children.is_some() {
                cost += area_ratio; // traversal
            } else {
                cost += area_ratio * node.prim_count as f64; // intersection
            }
        }
        cost
    }

    pub fn stats(&self) -> BvhStats7 {
        BvhStats7 {
            nodes: self.nodes.len(),
            leaves: self.nodes.iter().filter(|n| n.children.is_none()).count(),
            depth: self.nodes.iter().map(|n| n.depth).max().unwrap_or(0),
            prims: self.prim_order.len(),
            sah_cost: self.sah_cost(),
        }
    }

    pub fn root_bounds(&self) -> Aabb7 {
        self.nodes[0].bounds
    }

    /// Compacted size estimate: 64 bytes per node plus a
    /// 4-byte primitive reference each.
    pub fn compacted_size_bytes(&self) -> usize {
        self.nodes.len() * 64 + self.prim_order.len() * 4
    }

    /// Refit after primitives move: leaf bounds recomputed
    /// from the new AABBs, interior bounds unioned bottom-up
    /// (children always follow parents in the node list, so
    /// reverse order propagates correctly). Returns the new
    /// SAH cost.
    pub fn refit(&mut self, aabbs: &[Aabb7]) -> Round7Result<f64> {
        if aabbs.len() != self.prim_order.len() {
            return Err(Round7Error::InvalidBvh(
                "refit primitive count differs from the build".to_string(),
            ));
        }
        for index in (0..self.nodes.len()).rev() {
            let node = &self.nodes[index];
            let bounds = match node.children {
                None => {
                    let mut bounds = aabbs[self.prim_order[node.prim_start]];
                    for i in node.prim_start + 1..node.prim_start + node.prim_count {
                        bounds = bounds.union(&aabbs[self.prim_order[i]]);
                    }
                    bounds
                }
                Some((left, right)) => self.nodes[left].bounds.union(&self.nodes[right].bounds),
            };
            self.nodes[index].bounds = bounds;
        }
        Ok(self.sah_cost())
    }

    /// Whether this (refit) tree's cost exceeds `ratio`
    /// times the cost of a fresh build over the same
    /// geometry, the usual rebuild trigger. Comparing
    /// against a fresh build on the moved geometry is what
    /// makes the ratio meaningful: SAH costs normalize by
    /// root area, so comparing against the pre-move build
    /// cost hides the degradation.
    pub fn should_rebuild(&self, aabbs: &[Aabb7], ratio: f64) -> Round7Result<bool> {
        let fresh = BvhPlanner7::build(aabbs, self.max_leaf)?;
        Ok(self.sah_cost() > fresh.sah_cost() * ratio)
    }

    /// The SAH cost at build time.
    pub fn build_cost(&self) -> f64 {
        self.build_cost
    }
}

// ---------- sparse texture tiles ----------

/// Residency of a texel footprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Residency7 {
    pub needed: usize,
    pub resident: usize,
    pub missing: Vec<(u32, u32)>,
}

/// A sparse texture: per-mip tile grids over fixed-size
/// pages, with explicit tile mapping like Metal's sparse
/// resources.
#[derive(Debug, Clone, PartialEq)]
pub struct SparseTexture7 {
    pub width: u32,
    pub height: u32,
    pub mip_levels: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub bytes_per_pixel: u32,
    mapped: HashSet<(u32, u32, u32)>,
}

impl SparseTexture7 {
    pub fn new(
        width: u32,
        height: u32,
        mip_levels: u32,
        tile_width: u32,
        tile_height: u32,
        bytes_per_pixel: u32,
    ) -> Round7Result<Self> {
        if width == 0 || height == 0 || tile_width == 0 || tile_height == 0 {
            return Err(Round7Error::InvalidSparse(
                "texture and tile dimensions must be positive".to_string(),
            ));
        }
        if bytes_per_pixel == 0 {
            return Err(Round7Error::InvalidSparse(
                "bytes per pixel must be positive".to_string(),
            ));
        }
        let max_mips = 32 - width.max(height).leading_zeros();
        if mip_levels == 0 || mip_levels > max_mips {
            return Err(Round7Error::InvalidSparse(format!(
                "mip levels {mip_levels} outside 1..={max_mips}"
            )));
        }
        Ok(Self {
            width,
            height,
            mip_levels,
            tile_width,
            tile_height,
            bytes_per_pixel,
            mapped: HashSet::new(),
        })
    }

    /// Bytes in one tile page.
    pub fn page_bytes(&self) -> u64 {
        self.tile_width as u64 * self.tile_height as u64 * self.bytes_per_pixel as u64
    }

    pub fn mip_dimensions(&self, level: u32) -> Round7Result<(u32, u32)> {
        if level >= self.mip_levels {
            return Err(Round7Error::InvalidSparse(format!(
                "mip level {level} out of range"
            )));
        }
        Ok((
            (self.width >> level).max(1),
            (self.height >> level).max(1),
        ))
    }

    /// Tile grid (columns, rows) at a mip level. Mips smaller
    /// than one tile still occupy a single tile.
    pub fn tile_grid(&self, level: u32) -> Round7Result<(u32, u32)> {
        let (w, h) = self.mip_dimensions(level)?;
        Ok((
            w.div_ceil(self.tile_width),
            h.div_ceil(self.tile_height),
        ))
    }

    pub fn total_tiles(&self) -> usize {
        (0..self.mip_levels)
            .map(|level| {
                let (cols, rows) = self.tile_grid(level).unwrap();
                cols as usize * rows as usize
            })
            .sum()
    }

    pub fn total_bytes(&self) -> u64 {
        self.total_tiles() as u64 * self.page_bytes()
    }

    pub fn resident_tiles(&self) -> usize {
        self.mapped.len()
    }

    pub fn resident_bytes(&self) -> u64 {
        self.mapped.len() as u64 * self.page_bytes()
    }

    fn check_tile(&self, level: u32, col: u32, row: u32) -> Round7Result<()> {
        let (cols, rows) = self.tile_grid(level)?;
        if col >= cols || row >= rows {
            return Err(Round7Error::InvalidSparse(format!(
                "tile ({col}, {row}) outside the level {level} grid {cols}x{rows}"
            )));
        }
        Ok(())
    }

    pub fn map_tile(&mut self, level: u32, col: u32, row: u32) -> Round7Result<()> {
        self.check_tile(level, col, row)?;
        if !self.mapped.insert((level, col, row)) {
            return Err(Round7Error::InvalidSparse(format!(
                "tile ({col}, {row}) at level {level} is already mapped"
            )));
        }
        Ok(())
    }

    pub fn unmap_tile(&mut self, level: u32, col: u32, row: u32) -> Round7Result<()> {
        self.check_tile(level, col, row)?;
        if !self.mapped.remove(&(level, col, row)) {
            return Err(Round7Error::InvalidSparse(format!(
                "tile ({col}, {row}) at level {level} is not mapped"
            )));
        }
        Ok(())
    }

    pub fn is_mapped(&self, level: u32, col: u32, row: u32) -> bool {
        self.mapped.contains(&(level, col, row))
    }

    /// Tiles intersecting a texel rect at a mip level, with
    /// residency split into resident and missing.
    pub fn residency_for_rect(
        &self,
        level: u32,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Round7Result<Residency7> {
        let (cols, rows) = self.tile_grid(level)?;
        if width == 0 || height == 0 {
            return Ok(Residency7 {
                needed: 0,
                resident: 0,
                missing: Vec::new(),
            });
        }
        let col0 = x / self.tile_width;
        let row0 = y / self.tile_height;
        let col1 = ((x + width - 1) / self.tile_width).min(cols - 1);
        let row1 = ((y + height - 1) / self.tile_height).min(rows - 1);
        let mut missing = Vec::new();
        let mut resident = 0usize;
        for row in row0..=row1 {
            for col in col0..=col1 {
                if self.is_mapped(level, col, row) {
                    resident += 1;
                } else {
                    missing.push((col, row));
                }
            }
        }
        Ok(Residency7 {
            needed: resident + missing.len(),
            resident,
            missing,
        })
    }

    /// Map every tile a texel rect needs; returns how many
    /// were newly mapped.
    pub fn map_rect(
        &mut self,
        level: u32,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Round7Result<usize> {
        let residency = self.residency_for_rect(level, x, y, width, height)?;
        let count = residency.missing.len();
        for (col, row) in residency.missing {
            self.map_tile(level, col, row)?;
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fragment(x: u32, y: u32, depth: f32) -> Fragment7 {
        Fragment7 {
            x,
            y,
            depth,
            stencil_reference: 0,
            front_facing: true,
            depth_derivative: 0.0,
        }
    }

    #[test]
    fn depth_test_and_write() {
        let mut buffer = DepthStencilBuffer7::new(4, 4, 1.0, 0).unwrap();
        let state = DepthStencilState7::new(Compare7::Less);
        let outcome = buffer.apply(&state, &fragment(1, 1, 0.5)).unwrap();
        assert!(outcome.passed);
        assert!(outcome.depth_written);
        assert_eq!(buffer.depth_at(1, 1), Some(0.5));
        // A farther fragment fails against the stored depth.
        let outcome = buffer.apply(&state, &fragment(1, 1, 0.7)).unwrap();
        assert!(!outcome.passed);
        assert!(outcome.depth_failed);
        assert_eq!(buffer.depth_at(1, 1), Some(0.5));
        // Depth write disabled: passes but does not store.
        let mut no_write = state;
        no_write.depth_write_enabled = false;
        let outcome = buffer.apply(&no_write, &fragment(1, 1, 0.2)).unwrap();
        assert!(outcome.passed);
        assert!(!outcome.depth_written);
        assert_eq!(buffer.depth_at(1, 1), Some(0.5));
        assert!(buffer.apply(&state, &fragment(9, 0, 0.5)).is_err());
    }

    #[test]
    fn stencil_ops_masks_and_faces() {
        let mut buffer = DepthStencilBuffer7::new(2, 2, 1.0, 0).unwrap();
        let mut state = DepthStencilState7::new(Compare7::Always);
        state.stencil_enabled = true;
        state.front_face = StencilFace7::new(Compare7::Always, StencilOp7::Replace);
        let mut f = fragment(0, 0, 0.5);
        f.stencil_reference = 0x3C;
        let outcome = buffer.apply(&state, &f).unwrap();
        assert_eq!(outcome.new_stencil, 0x3C);

        // Write mask keeps the high nibble.
        state.front_face.write_mask = 0x0F;
        f.stencil_reference = 0xFF;
        let outcome = buffer.apply(&state, &f).unwrap();
        assert_eq!(outcome.new_stencil, 0x3F);

        // Stencil test failure applies the fail op.
        state.front_face = StencilFace7::new(Compare7::Equal, StencilOp7::Keep);
        state.front_face.fail_op = StencilOp7::Zero;
        f.stencil_reference = 0x01;
        let outcome = buffer.apply(&state, &f).unwrap();
        assert!(outcome.stencil_failed);
        assert_eq!(outcome.new_stencil, 0);

        // Depth failure applies the depth-fail op. Pixel
        // (0, 1) still holds the clear depth 1.0.
        let mut state = DepthStencilState7::new(Compare7::Less);
        state.stencil_enabled = true;
        state.front_face = StencilFace7::new(Compare7::Always, StencilOp7::Keep);
        state.front_face.depth_fail_op = StencilOp7::IncrementWrap;
        let outcome = buffer.apply(&state, &fragment(0, 1, 0.9)).unwrap();
        assert!(outcome.passed);
        let outcome = buffer.apply(&state, &fragment(0, 1, 0.95)).unwrap();
        assert!(outcome.depth_failed);
        assert_eq!(outcome.new_stencil, 1);

        // Back faces use the back descriptor.
        state.back_face = StencilFace7::new(Compare7::Always, StencilOp7::Invert);
        let mut back = fragment(1, 0, 0.5);
        back.front_facing = false;
        let outcome = buffer.apply(&state, &back).unwrap();
        assert_eq!(outcome.new_stencil, 0xFF);

        // Wrap vs clamp at the boundary.
        assert_eq!(StencilOp7::IncrementWrap.apply(255, 0), 0);
        assert_eq!(StencilOp7::IncrementClamp.apply(255, 0), 255);
        assert_eq!(StencilOp7::DecrementWrap.apply(0, 0), 255);
        assert_eq!(StencilOp7::DecrementClamp.apply(0, 0), 0);
    }

    #[test]
    fn depth_bias_and_clip_modes() {
        let mut buffer = DepthStencilBuffer7::new(2, 1, 0.5, 0).unwrap();
        let mut state = DepthStencilState7::new(Compare7::Less);
        // Without bias, depth 0.51 loses to stored 0.5.
        assert!(buffer.apply(&state, &fragment(0, 0, 0.51)).unwrap().depth_failed);
        // A negative bias of -0.02 makes the biased depth
        // 0.49, which passes; the stored depth is the
        // original 0.51.
        state.depth_bias = -0.02;
        let outcome = buffer.apply(&state, &fragment(0, 0, 0.51)).unwrap();
        assert!(outcome.passed);
        assert_eq!(buffer.depth_at(0, 0), Some(0.51));
        // Slope scale: bias = slope * derivative.
        state.depth_bias = 0.0;
        state.depth_bias_slope_scale = -1.0;
        let mut f = fragment(0, 0, 0.55);
        f.depth_derivative = 0.1;
        assert!(buffer.apply(&state, &f).unwrap().passed);
        // Bias clamp limits the bias magnitude.
        state.depth_bias_clamp = 0.03;
        assert!((state.biased_depth(0.55, 0.1) - 0.52).abs() < 1e-6);

        // Clip discards out-of-range depth; clamp keeps it.
        let mut state = DepthStencilState7::new(Compare7::Always);
        let outcome = buffer.apply(&state, &fragment(1, 0, 1.5)).unwrap();
        assert!(outcome.clipped);
        assert!(!outcome.passed);
        state.depth_clip_mode = DepthClipMode7::Clamp;
        let outcome = buffer.apply(&state, &fragment(1, 0, 1.5)).unwrap();
        assert!(outcome.passed);
        assert_eq!(buffer.depth_at(1, 0), Some(1.0));
    }

    #[test]
    fn fragment_batch_statistics() {
        let mut buffer = DepthStencilBuffer7::new(8, 1, 1.0, 0).unwrap();
        let mut state = DepthStencilState7::new(Compare7::Less);
        state.stencil_enabled = true;
        state.front_face = StencilFace7::new(Compare7::Always, StencilOp7::Replace);
        let fragments: Vec<Fragment7> = (0..21)
            .map(|i| {
                let mut f = fragment(i % 8, 0, 0.5);
                f.stencil_reference = 7;
                f
            })
            .collect();
        let stats = buffer.apply_batch(&state, &fragments).unwrap();
        assert_eq!(stats.tested, 21);
        assert_eq!(stats.stencil_ops_applied, 21);
        // First fragment per pixel passes; repeats at equal
        // depth fail the Less test.
        assert_eq!(stats.passed, 8);
        assert_eq!(stats.depth_failed, 13);
        assert_eq!(stats.depth_writes, 8);
    }

    #[test]
    fn indirect_buffer_encode_execute() {
        let mut buffer = IndirectCommandBuffer7::new(4).unwrap();
        buffer
            .encode(
                0,
                IndirectCommand7::Draw {
                    vertex_start: 0,
                    vertex_count: 36,
                    instance_count: 10,
                    base_instance: 0,
                },
            )
            .unwrap();
        buffer
            .encode(
                1,
                IndirectCommand7::DrawIndexed {
                    index_count: 6,
                    instance_count: 2,
                    index_start: 0,
                    base_vertex: 0,
                    base_instance: 0,
                },
            )
            .unwrap();
        buffer
            .encode(
                3,
                IndirectCommand7::Dispatch {
                    threadgroups: [4, 2, 1],
                    threads_per_group: [8, 8, 1],
                },
            )
            .unwrap();
        let bindings = IndirectBindings7 {
            vertex_buffer_bytes: 36 * 32,
            vertex_stride: 32,
            index_buffer_bytes: 6 * 4,
            index_size: 4,
            max_threads_per_threadgroup: 1024,
        };
        let stats = buffer.execute(&bindings).unwrap();
        assert_eq!(stats.draws, 2);
        assert_eq!(stats.dispatches, 1);
        assert_eq!(stats.vertices, 36 * 10 + 6 * 2);
        assert_eq!(stats.threads, 8 * 64);
        assert_eq!(stats.empty_slots, 1);

        // Encode/decode round trip.
        let decoded = IndirectCommandBuffer7::decode(&buffer.bytes()).unwrap();
        assert_eq!(decoded, buffer);
        assert_eq!(decoded.command(1), buffer.command(1));

        // Reset empties a range.
        let mut buffer = buffer;
        buffer.reset(0..2).unwrap();
        let stats = buffer.execute(&bindings).unwrap();
        assert_eq!(stats.draws, 0);
        assert_eq!(stats.empty_slots, 3);
        assert!(buffer.reset(0..9).is_err());
        assert!(buffer.encode(9, IndirectCommand7::Draw {
            vertex_start: 0,
            vertex_count: 1,
            instance_count: 1,
            base_instance: 0,
        }).is_err());
    }

    #[test]
    fn indirect_validation_rejects_overruns() {
        let mut buffer = IndirectCommandBuffer7::new(2).unwrap();
        buffer
            .encode(
                0,
                IndirectCommand7::Draw {
                    vertex_start: 10,
                    vertex_count: 100,
                    instance_count: 1,
                    base_instance: 0,
                },
            )
            .unwrap();
        let bindings = IndirectBindings7 {
            vertex_buffer_bytes: 100 * 16,
            vertex_stride: 16,
            ..Default::default()
        };
        let err = buffer.execute(&bindings).unwrap_err();
        assert!(format!("{err:?}").contains("slot 0"));

        buffer
            .encode(
                0,
                IndirectCommand7::Dispatch {
                    threadgroups: [1, 1, 1],
                    threads_per_group: [32, 32, 2],
                },
            )
            .unwrap();
        assert!(buffer.execute(&bindings).is_err());
        buffer
            .encode(
                0,
                IndirectCommand7::Dispatch {
                    threadgroups: [0, 1, 1],
                    threads_per_group: [1, 1, 1],
                },
            )
            .unwrap();
        assert!(buffer.execute(&bindings).is_err());
        assert!(IndirectCommandBuffer7::decode(&[1, 2, 3]).is_err());
    }

    fn clustered_aabbs() -> Vec<Aabb7> {
        let mut aabbs = Vec::new();
        for i in 0..16 {
            let x = (i % 4) as f32 * 2.0;
            let y = (i / 4) as f32 * 2.0;
            aabbs.push(Aabb7::around([x, y, 0.0], 0.5));
        }
        for i in 0..16 {
            let x = 100.0 + (i % 4) as f32 * 2.0;
            let y = (i / 4) as f32 * 2.0;
            aabbs.push(Aabb7::around([x, y, 0.0], 0.5));
        }
        aabbs
    }

    #[test]
    fn bvh_builds_and_refits() {
        let aabbs = clustered_aabbs();
        let mut bvh = BvhPlanner7::build(&aabbs, 4).unwrap();
        let stats = bvh.stats();
        assert_eq!(stats.prims, 32);
        assert!(stats.leaves >= 8, "{stats:?}");
        assert!(stats.depth >= 2 && stats.depth <= 6, "{stats:?}");
        assert!(stats.sah_cost < 32.0, "{stats:?}");
        // Root bounds contain every primitive.
        let root = bvh.root_bounds();
        for aabb in &aabbs {
            assert!(root.contains(aabb));
        }
        assert_eq!(bvh.compacted_size_bytes(), stats.nodes * 64 + 32 * 4);
        assert!(!bvh.should_rebuild(&aabbs, 1.5).unwrap());

        // Move the far cluster much farther away and spread
        // it: refit bounds must contain the moved prims and
        // the cost must rise enough to trigger a rebuild.
        let mut moved = aabbs.clone();
        for (i, aabb) in moved.iter_mut().enumerate().skip(16) {
            let spread = (i - 16) as f32 * 50.0;
            *aabb = Aabb7::around([1000.0 + spread, spread, spread], 0.5);
        }
        let cost = bvh.refit(&moved).unwrap();
        let root = bvh.root_bounds();
        for aabb in &moved {
            assert!(root.contains(aabb));
        }
        assert!(cost > stats.sah_cost);
        assert!(bvh.should_rebuild(&moved, 1.5).unwrap());
        assert!(bvh.refit(&aabbs[..4]).is_err());

        // Degenerate inputs.
        let single = BvhPlanner7::build(&[Aabb7::around([0.0; 3], 1.0)], 4).unwrap();
        assert_eq!(single.stats().nodes, 1);
        assert!(BvhPlanner7::build(&[], 4).is_err());
        assert!(Aabb7::new([1.0, 0.0, 0.0], [0.0, 1.0, 1.0]).is_err());
    }

    #[test]
    fn sparse_texture_mapping_and_residency() {
        // 1024x1024 RGBA8, 128x128 tiles (64 KiB pages), 5 mips.
        let mut texture = SparseTexture7::new(1024, 1024, 5, 128, 128, 4).unwrap();
        assert_eq!(texture.page_bytes(), 65536);
        assert_eq!(texture.tile_grid(0).unwrap(), (8, 8));
        assert_eq!(texture.tile_grid(3).unwrap(), (1, 1));
        assert_eq!(texture.total_tiles(), 64 + 16 + 4 + 1 + 1);
        assert_eq!(texture.resident_tiles(), 0);

        texture.map_tile(0, 0, 0).unwrap();
        assert!(texture.map_tile(0, 0, 0).is_err());
        assert!(texture.map_tile(0, 8, 0).is_err());
        assert!(texture.unmap_tile(0, 1, 0).is_err());
        assert_eq!(texture.resident_bytes(), 65536);

        // A 200x200 footprint at (100, 100) spans tiles
        // (0..2, 0..2): 9 tiles, 1 resident.
        let residency = texture.residency_for_rect(0, 100, 100, 200, 200).unwrap();
        assert_eq!(residency.needed, 9);
        assert_eq!(residency.resident, 1);
        assert_eq!(residency.missing.len(), 8);
        let mapped = texture.map_rect(0, 100, 100, 200, 200).unwrap();
        assert_eq!(mapped, 8);
        let residency = texture.residency_for_rect(0, 100, 100, 200, 200).unwrap();
        assert_eq!(residency.missing.len(), 0);

        texture.unmap_tile(0, 0, 0).unwrap();
        assert!(!texture.is_mapped(0, 0, 0));
        assert!(texture.tile_grid(9).is_err());
        assert!(SparseTexture7::new(1024, 1024, 12, 128, 128, 4).is_err());
    }
}
