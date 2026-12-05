//! Round 14: indirect command buffers, argument-buffer layout,
//! texture swizzle views, and fence synchronization ordering.

use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round14Error {
    Icb(String),
    ArgBuffer(String),
    Swizzle(String),
    Fence(String),
}

impl fmt::Display for Round14Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round14Error::Icb(m) => write!(f, "icb: {m}"),
            Round14Error::ArgBuffer(m) => write!(f, "argument buffer: {m}"),
            Round14Error::Swizzle(m) => write!(f, "swizzle: {m}"),
            Round14Error::Fence(m) => write!(f, "fence: {m}"),
        }
    }
}

impl std::error::Error for Round14Error {}

pub type Round14Result<T> = Result<T, Round14Error>;

fn err_icb(msg: &str) -> Round14Error {
    Round14Error::Icb(msg.to_string())
}
fn err_arg(msg: &str) -> Round14Error {
    Round14Error::ArgBuffer(msg.to_string())
}
fn err_swz(msg: &str) -> Round14Error {
    Round14Error::Swizzle(msg.to_string())
}
fn err_fence(msg: &str) -> Round14Error {
    Round14Error::Fence(msg.to_string())
}

// ---------------------------------------------------------------------
// Indirect command buffers (MTLIndirectCommandBuffer)

#[derive(Debug, Clone, PartialEq)]
pub enum IcbCommand14 {
    Draw {
        vertex_count: u32,
        instance_count: u32,
        pipeline: u32,
    },
    DrawIndexed {
        index_count: u32,
        instance_count: u32,
        pipeline: u32,
        index_buffer: u32,
    },
    Dispatch {
        threadgroups: [u32; 3],
        pipeline: u32,
    },
    /// Marks a slot that execution skips (reset state).
    Empty,
}

impl IcbCommand14 {
    fn validate(&self) -> Round14Result<()> {
        match self {
            IcbCommand14::Draw {
                vertex_count,
                instance_count,
                ..
            } => {
                if *vertex_count == 0 || *instance_count == 0 {
                    return Err(err_icb("draw with zero vertices or instances"));
                }
            }
            IcbCommand14::DrawIndexed {
                index_count,
                instance_count,
                ..
            } => {
                if *index_count == 0 || *instance_count == 0 {
                    return Err(err_icb("indexed draw with zero indices or instances"));
                }
            }
            IcbCommand14::Dispatch { threadgroups, .. } => {
                if threadgroups.contains(&0) {
                    return Err(err_icb("dispatch with a zero threadgroup dimension"));
                }
            }
            IcbCommand14::Empty => {}
        }
        Ok(())
    }
}

/// A fixed-capacity indirect command buffer. Commands are encoded
/// into slots, then executed by range from a render/compute encoder.
#[derive(Debug, Clone, PartialEq)]
pub struct IndirectCommandBuffer14 {
    slots: Vec<IcbCommand14>,
    /// Pipelines the buffer was created to accept; empty = any.
    allowed_pipelines: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IcbExecution14 {
    /// Commands actually executed (Empty slots skipped).
    pub executed: usize,
    pub draws: usize,
    pub dispatches: usize,
    /// Total vertices across draw commands (vertex_count * instances).
    pub vertices: u64,
    /// Total threadgroups across dispatches.
    pub threadgroups: u64,
}

impl IndirectCommandBuffer14 {
    pub fn new(capacity: usize) -> Round14Result<Self> {
        if capacity == 0 {
            return Err(err_icb("capacity must be at least 1"));
        }
        Ok(IndirectCommandBuffer14 {
            slots: vec![IcbCommand14::Empty; capacity],
            allowed_pipelines: Vec::new(),
        })
    }

    pub fn with_pipelines(capacity: usize, pipelines: Vec<u32>) -> Round14Result<Self> {
        let mut icb = Self::new(capacity)?;
        icb.allowed_pipelines = pipelines;
        Ok(icb)
    }

    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    pub fn encode14(&mut self, slot: usize, command: IcbCommand14) -> Round14Result<()> {
        if slot >= self.slots.len() {
            return Err(err_icb(&format!("slot {slot} out of range")));
        }
        command.validate()?;
        let pipeline = match &command {
            IcbCommand14::Draw { pipeline, .. }
            | IcbCommand14::DrawIndexed { pipeline, .. }
            | IcbCommand14::Dispatch { pipeline, .. } => Some(*pipeline),
            IcbCommand14::Empty => None,
        };
        if let Some(p) = pipeline {
            if !self.allowed_pipelines.is_empty() && !self.allowed_pipelines.contains(&p) {
                return Err(err_icb(&format!(
                    "pipeline {p} not in the buffer's pipeline set"
                )));
            }
        }
        self.slots[slot] = command;
        Ok(())
    }

    pub fn get14(&self, slot: usize) -> Option<&IcbCommand14> {
        self.slots.get(slot)
    }

    /// Reset a range of slots back to Empty.
    pub fn reset14(&mut self, start: usize, count: usize) -> Round14Result<()> {
        if start + count > self.slots.len() {
            return Err(err_icb("reset range out of bounds"));
        }
        for s in &mut self.slots[start..start + count] {
            *s = IcbCommand14::Empty;
        }
        Ok(())
    }

    pub fn encoded_count14(&self) -> usize {
        self.slots
            .iter()
            .filter(|c| **c != IcbCommand14::Empty)
            .count()
    }

    /// Execute slots `start..start+count`, skipping Empty slots.
    pub fn execute14(&self, start: usize, count: usize) -> Round14Result<IcbExecution14> {
        if start + count > self.slots.len() {
            return Err(err_icb("execute range out of bounds"));
        }
        let mut exec = IcbExecution14 {
            executed: 0,
            draws: 0,
            dispatches: 0,
            vertices: 0,
            threadgroups: 0,
        };
        for cmd in &self.slots[start..start + count] {
            match cmd {
                IcbCommand14::Empty => {}
                IcbCommand14::Draw {
                    vertex_count,
                    instance_count,
                    ..
                } => {
                    exec.executed += 1;
                    exec.draws += 1;
                    exec.vertices += *vertex_count as u64 * *instance_count as u64;
                }
                IcbCommand14::DrawIndexed {
                    index_count,
                    instance_count,
                    ..
                } => {
                    exec.executed += 1;
                    exec.draws += 1;
                    exec.vertices += *index_count as u64 * *instance_count as u64;
                }
                IcbCommand14::Dispatch { threadgroups, .. } => {
                    exec.executed += 1;
                    exec.dispatches += 1;
                    exec.threadgroups +=
                        threadgroups.iter().map(|d| *d as u64).product::<u64>();
                }
            }
        }
        Ok(exec)
    }
}

// ---------------------------------------------------------------------
// Argument buffer layout (MTLArgumentEncoder)

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ArgType14 {
    Buffer { size: u64 },
    Texture,
    Sampler,
    /// Inline constant data (e.g. a float4).
    Constant { size: u64 },
    /// Nested argument buffer of the given byte size.
    ArgumentBuffer { size: u64 },
}

impl ArgType14 {
    /// Size in bytes of the encoded slot.
    pub fn slot_size(&self) -> u64 {
        match self {
            // GPU resource handles are 8-byte pointers in the
            // argument buffer on Apple GPUs.
            ArgType14::Buffer { .. } | ArgType14::Texture | ArgType14::Sampler => 8,
            ArgType14::Constant { size } | ArgType14::ArgumentBuffer { size } => *size,
        }
    }

    /// Alignment of the encoded slot.
    pub fn alignment(&self) -> u64 {
        match self {
            ArgType14::Buffer { .. } | ArgType14::Texture | ArgType14::Sampler => 8,
            ArgType14::Constant { size } => {
                // Constants align to their natural size, capped at 16.
                if *size >= 16 {
                    16
                } else if *size >= 8 {
                    8
                } else if *size >= 4 {
                    4
                } else if *size >= 2 {
                    2
                } else {
                    1
                }
            }
            ArgType14::ArgumentBuffer { .. } => 8,
        }
    }

    fn is_resource(&self) -> bool {
        matches!(
            self,
            ArgType14::Buffer { .. } | ArgType14::Texture | ArgType14::Sampler
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ArgEntry14 {
    pub index: u32,
    pub name: String,
    pub ty: ArgType14,
    pub array_length: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ArgLayout14 {
    pub entries: Vec<ArgEntry14>,
    offsets: HashMap<u32, u64>,
    pub total_size: u64,
    pub resource_count: usize,
}

fn align_up(v: u64, align: u64) -> u64 {
    if align <= 1 {
        v
    } else {
        v.div_ceil(align) * align
    }
}

pub fn layout_argument_buffer14(entries: &[ArgEntry14]) -> Round14Result<ArgLayout14> {
    if entries.is_empty() {
        return Err(err_arg("argument buffer with no entries"));
    }
    let mut seen: Vec<u32> = Vec::new();
    for e in entries {
        if seen.contains(&e.index) {
            return Err(err_arg(&format!("duplicate argument index {}", e.index)));
        }
        seen.push(e.index);
        if e.array_length == 0 {
            return Err(err_arg(&format!("argument {} has zero array length", e.index)));
        }
        if let ArgType14::Constant { size } | ArgType14::ArgumentBuffer { size } = e.ty {
            if size == 0 {
                return Err(err_arg(&format!("argument {} has zero size", e.index)));
            }
        }
    }
    // Entries are laid out in index order.
    let mut sorted: Vec<ArgEntry14> = entries.to_vec();
    sorted.sort_by_key(|e| e.index);
    let mut offsets = HashMap::new();
    let mut cursor = 0u64;
    let mut resource_count = 0usize;
    for e in &sorted {
        cursor = align_up(cursor, e.ty.alignment());
        offsets.insert(e.index, cursor);
        cursor += e.ty.slot_size() * e.array_length as u64;
        if e.ty.is_resource() {
            resource_count += e.array_length as usize;
        }
    }
    // Total size rounds up to 16 (argument buffers are 16-aligned).
    let total_size = align_up(cursor, 16);
    Ok(ArgLayout14 {
        entries: sorted,
        offsets,
        total_size,
        resource_count,
    })
}

impl ArgLayout14 {
    pub fn offset14(&self, index: u32) -> Option<u64> {
        self.offsets.get(&index).copied()
    }

    /// Byte offset of array element `element` of argument `index`.
    pub fn element_offset14(&self, index: u32, element: u32) -> Round14Result<u64> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.index == index)
            .ok_or_else(|| err_arg(&format!("no argument at index {index}")))?;
        if element >= entry.array_length {
            return Err(err_arg(&format!(
                "element {element} past array length {}",
                entry.array_length
            )));
        }
        Ok(self.offsets[&index] + entry.ty.slot_size() * element as u64)
    }

    /// Bytes wasted on alignment padding.
    pub fn padding_bytes14(&self) -> u64 {
        let used: u64 = self
            .entries
            .iter()
            .map(|e| e.ty.slot_size() * e.array_length as u64)
            .sum();
        self.total_size - used
    }
}

// ---------------------------------------------------------------------
// Texture swizzle views (MTLTextureSwizzle)

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SwizzleChannel14 {
    Red,
    Green,
    Blue,
    Alpha,
    Zero,
    One,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextureSwizzle14 {
    pub r: SwizzleChannel14,
    pub g: SwizzleChannel14,
    pub b: SwizzleChannel14,
    pub a: SwizzleChannel14,
}

impl TextureSwizzle14 {
    pub fn identity() -> Self {
        TextureSwizzle14 {
            r: SwizzleChannel14::Red,
            g: SwizzleChannel14::Green,
            b: SwizzleChannel14::Blue,
            a: SwizzleChannel14::Alpha,
        }
    }

    /// Single-channel texture expanded to luminance-style RGBA.
    pub fn red_to_rgba() -> Self {
        TextureSwizzle14 {
            r: SwizzleChannel14::Red,
            g: SwizzleChannel14::Red,
            b: SwizzleChannel14::Red,
            a: SwizzleChannel14::One,
        }
    }

    /// BGRA byte order presented as RGBA.
    pub fn bgra_to_rgba() -> Self {
        TextureSwizzle14 {
            r: SwizzleChannel14::Blue,
            g: SwizzleChannel14::Green,
            b: SwizzleChannel14::Red,
            a: SwizzleChannel14::Alpha,
        }
    }

    fn pick(&self, ch: SwizzleChannel14, texel: [f64; 4]) -> f64 {
        match ch {
            SwizzleChannel14::Red => texel[0],
            SwizzleChannel14::Green => texel[1],
            SwizzleChannel14::Blue => texel[2],
            SwizzleChannel14::Alpha => texel[3],
            SwizzleChannel14::Zero => 0.0,
            SwizzleChannel14::One => 1.0,
        }
    }

    pub fn apply14(&self, texel: [f64; 4]) -> [f64; 4] {
        [
            self.pick(self.r, texel),
            self.pick(self.g, texel),
            self.pick(self.b, texel),
            self.pick(self.a, texel),
        ]
    }

    /// Compose: apply `self`, then `next`.
    pub fn then14(&self, next: &TextureSwizzle14) -> TextureSwizzle14 {
        let map = |ch: SwizzleChannel14| match ch {
            SwizzleChannel14::Red => self.r,
            SwizzleChannel14::Green => self.g,
            SwizzleChannel14::Blue => self.b,
            SwizzleChannel14::Alpha => self.a,
            SwizzleChannel14::Zero => SwizzleChannel14::Zero,
            SwizzleChannel14::One => SwizzleChannel14::One,
        };
        TextureSwizzle14 {
            r: map(next.r),
            g: map(next.g),
            b: map(next.b),
            a: map(next.a),
        }
    }

    /// Inverse swizzle when this one is a permutation of RGBA
    /// (each source channel used exactly once).
    pub fn inverse14(&self) -> Option<TextureSwizzle14> {
        let srcs = [self.r, self.g, self.b, self.a];
        let channels = [
            SwizzleChannel14::Red,
            SwizzleChannel14::Green,
            SwizzleChannel14::Blue,
            SwizzleChannel14::Alpha,
        ];
        let mut inv = [SwizzleChannel14::Zero; 4];
        for (out_pos, src) in srcs.iter().enumerate() {
            let src_pos = channels.iter().position(|c| c == src)?;
            if inv[src_pos] != SwizzleChannel14::Zero {
                return None;
            }
            inv[src_pos] = channels[out_pos];
        }
        Some(TextureSwizzle14 {
            r: inv[0],
            g: inv[1],
            b: inv[2],
            a: inv[3],
        })
    }

    /// A swizzle view is legal on a texture with `channels`
    /// stored channels only if it never reads a channel the
    /// format does not have (missing channels read as 0/1 in
    /// Metal only for alpha; here we follow the strict rule that
    /// sampling beyond the format's channels is refused, except
    /// alpha which defaults to 1).
    pub fn validate_for_channels14(&self, channels: u32) -> Round14Result<()> {
        if !(1..=4).contains(&channels) {
            return Err(err_swz("channel count outside 1..=4"));
        }
        for ch in [self.r, self.g, self.b, self.a] {
            let needed = match ch {
                SwizzleChannel14::Red => 1,
                SwizzleChannel14::Green => 2,
                SwizzleChannel14::Blue => 3,
                SwizzleChannel14::Alpha => 4,
                SwizzleChannel14::Zero | SwizzleChannel14::One => 0,
            };
            // Alpha reads are allowed on any format (defaults to 1).
            if ch != SwizzleChannel14::Alpha && needed > channels {
                return Err(err_swz(&format!(
                    "swizzle reads channel {needed} of a {channels}-channel texture"
                )));
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------
// Fence synchronization ordering (MTLFence / MTLEvent)

#[derive(Debug, Clone, PartialEq)]
pub struct FenceTracker14 {
    /// Current signaled value per fence.
    values: HashMap<u32, u64>,
    /// Highest value any producer has promised to signal.
    promised: HashMap<u32, u64>,
    /// Wait edges: (waiting fence, fence waited on, value).
    waits: Vec<(u32, u32, u64)>,
}

impl Default for FenceTracker14 {
    fn default() -> Self {
        Self::new()
    }
}

impl FenceTracker14 {
    pub fn new() -> Self {
        FenceTracker14 {
            values: HashMap::new(),
            promised: HashMap::new(),
            waits: Vec::new(),
        }
    }

    pub fn value14(&self, fence: u32) -> u64 {
        self.values.get(&fence).copied().unwrap_or(0)
    }

    /// Record that a producer will signal `fence` up to `value`.
    pub fn promise14(&mut self, fence: u32, value: u64) -> Round14Result<()> {
        let cur = self.promised.get(&fence).copied().unwrap_or(0);
        if value < cur {
            return Err(err_fence("promise below an earlier promise"));
        }
        self.promised.insert(fence, value);
        Ok(())
    }

    /// Signal `fence` to `value`. Values only move forward, and a
    /// signal may not exceed the promised value when one exists.
    pub fn signal14(&mut self, fence: u32, value: u64) -> Round14Result<()> {
        let cur = self.value14(fence);
        if value < cur {
            return Err(err_fence(&format!(
                "fence {fence} signal {value} below current {cur}"
            )));
        }
        if let Some(p) = self.promised.get(&fence) {
            if value > *p {
                return Err(err_fence(&format!(
                    "fence {fence} signal {value} exceeds promised {p}"
                )));
            }
        }
        self.values.insert(fence, value);
        Ok(())
    }

    /// True when `fence` has reached at least `value`.
    pub fn is_satisfied14(&self, fence: u32, value: u64) -> bool {
        self.value14(fence) >= value
    }

    /// Register a wait: work gated on `waiter` may proceed only
    /// after `fence` reaches `value`. A wait on a value beyond
    /// the promised maximum (when promised) can never complete
    /// and is refused as a deadlock.
    pub fn wait14(&mut self, waiter: u32, fence: u32, value: u64) -> Round14Result<()> {
        if waiter == fence {
            return Err(err_fence("a fence cannot wait on itself"));
        }
        if let Some(p) = self.promised.get(&fence) {
            if value > *p {
                return Err(err_fence(&format!(
                    "wait for fence {fence} value {value} exceeds promised {p}: deadlock"
                )));
            }
        }
        // Cycle check over wait edges (waiter -> fence).
        if self.reaches(fence, waiter) {
            return Err(err_fence("wait would create a dependency cycle"));
        }
        self.waits.push((waiter, fence, value));
        Ok(())
    }

    fn reaches(&self, from: u32, target: u32) -> bool {
        let mut stack = vec![from];
        let mut seen: Vec<u32> = Vec::new();
        while let Some(n) = stack.pop() {
            if n == target {
                return true;
            }
            if seen.contains(&n) {
                continue;
            }
            seen.push(n);
            for (w, f, _) in &self.waits {
                if *w == n {
                    stack.push(*f);
                }
            }
        }
        false
    }

    /// Waits whose fence value has been reached.
    pub fn satisfied_waits14(&self) -> Vec<(u32, u32, u64)> {
        self.waits
            .iter()
            .filter(|(_, f, v)| self.is_satisfied14(*f, *v))
            .copied()
            .collect()
    }

    /// Waits still blocking.
    pub fn pending_waits14(&self) -> Vec<(u32, u32, u64)> {
        self.waits
            .iter()
            .filter(|(_, f, v)| !self.is_satisfied14(*f, *v))
            .copied()
            .collect()
    }

    /// Fences that may proceed: every wait gating them is satisfied
    /// (fences with no waits always may).
    pub fn ready14(&self, fence: u32) -> bool {
        self.waits
            .iter()
            .filter(|(w, _, _)| *w == fence)
            .all(|(_, f, v)| self.is_satisfied14(*f, *v))
    }

    /// Topological order of fences by wait edges (dependencies
    /// first). Cycles are impossible by construction.
    pub fn order14(&self) -> Vec<u32> {
        let mut nodes: Vec<u32> = Vec::new();
        for (w, f, _) in &self.waits {
            if !nodes.contains(w) {
                nodes.push(*w);
            }
            if !nodes.contains(f) {
                nodes.push(*f);
            }
        }
        let mut order: Vec<u32> = Vec::new();
        let mut remaining = nodes.clone();
        while !remaining.is_empty() {
            let mut progressed = false;
            let mut i = 0;
            while i < remaining.len() {
                let n = remaining[i];
                let deps_done = self
                    .waits
                    .iter()
                    .filter(|(w, _, _)| *w == n)
                    .all(|(_, f, _)| order.contains(f));
                if deps_done {
                    order.push(n);
                    remaining.remove(i);
                    progressed = true;
                } else {
                    i += 1;
                }
            }
            if !progressed {
                break;
            }
        }
        order
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icb_encode_execute_reset() {
        let mut icb = IndirectCommandBuffer14::new(8).unwrap();
        icb.encode14(
            0,
            IcbCommand14::Draw {
                vertex_count: 3,
                instance_count: 2,
                pipeline: 1,
            },
        )
        .unwrap();
        icb.encode14(
            2,
            IcbCommand14::Dispatch {
                threadgroups: [4, 4, 1],
                pipeline: 2,
            },
        )
        .unwrap();
        icb.encode14(
            3,
            IcbCommand14::DrawIndexed {
                index_count: 6,
                instance_count: 1,
                pipeline: 1,
                index_buffer: 7,
            },
        )
        .unwrap();
        assert_eq!(icb.encoded_count14(), 3);
        let exec = icb.execute14(0, 8).unwrap();
        assert_eq!(exec.executed, 3);
        assert_eq!(exec.draws, 2);
        assert_eq!(exec.dispatches, 1);
        assert_eq!(exec.vertices, 3 * 2 + 6);
        assert_eq!(exec.threadgroups, 16);
        // Subrange execution skips the dispatch.
        let exec = icb.execute14(0, 2).unwrap();
        assert_eq!(exec.executed, 1);
        icb.reset14(2, 2).unwrap();
        assert_eq!(icb.encoded_count14(), 1);
        assert!(icb.execute14(6, 4).is_err());
        assert!(icb
            .encode14(
                8,
                IcbCommand14::Draw {
                    vertex_count: 1,
                    instance_count: 1,
                    pipeline: 1
                }
            )
            .is_err());
        assert!(icb
            .encode14(
                1,
                IcbCommand14::Draw {
                    vertex_count: 0,
                    instance_count: 1,
                    pipeline: 1
                }
            )
            .is_err());
    }

    #[test]
    fn icb_pipeline_restriction() {
        let mut icb = IndirectCommandBuffer14::with_pipelines(4, vec![10, 20]).unwrap();
        assert!(icb
            .encode14(
                0,
                IcbCommand14::Dispatch {
                    threadgroups: [1, 1, 1],
                    pipeline: 99
                }
            )
            .is_err());
        icb.encode14(
            0,
            IcbCommand14::Dispatch {
                threadgroups: [1, 1, 1],
                pipeline: 10,
            },
        )
        .unwrap();
    }

    #[test]
    fn argument_buffer_layout_aligns_and_counts() {
        let entries = vec![
            ArgEntry14 {
                index: 0,
                name: "vertices".into(),
                ty: ArgType14::Buffer { size: 1024 },
                array_length: 1,
            },
            ArgEntry14 {
                index: 1,
                name: "scale".into(),
                ty: ArgType14::Constant { size: 4 },
                array_length: 1,
            },
            ArgEntry14 {
                index: 2,
                name: "textures".into(),
                ty: ArgType14::Texture,
                array_length: 3,
            },
            ArgEntry14 {
                index: 3,
                name: "params".into(),
                ty: ArgType14::Constant { size: 16 },
                array_length: 1,
            },
        ];
        let layout = layout_argument_buffer14(&entries).unwrap();
        assert_eq!(layout.offset14(0), Some(0));
        assert_eq!(layout.offset14(1), Some(8));
        // Texture array aligns to 8 after the 4-byte constant.
        assert_eq!(layout.offset14(2), Some(16));
        assert_eq!(layout.element_offset14(2, 2).unwrap(), 32);
        assert_eq!(layout.offset14(3), Some(48));
        assert_eq!(layout.total_size, 64);
        assert_eq!(layout.resource_count, 4);
        assert_eq!(layout.padding_bytes14(), 64 - (8 + 4 + 24 + 16));
        assert!(layout.element_offset14(2, 3).is_err());
        assert!(layout_argument_buffer14(&[]).is_err());
    }

    #[test]
    fn argument_buffer_layout_refuses_duplicates() {
        let dup = vec![
            ArgEntry14 {
                index: 0,
                name: "a".into(),
                ty: ArgType14::Texture,
                array_length: 1,
            },
            ArgEntry14 {
                index: 0,
                name: "b".into(),
                ty: ArgType14::Sampler,
                array_length: 1,
            },
        ];
        assert!(layout_argument_buffer14(&dup).is_err());
    }

    #[test]
    fn swizzle_apply_compose_inverse() {
        let texel = [0.1, 0.2, 0.3, 0.4];
        assert_eq!(TextureSwizzle14::identity().apply14(texel), texel);
        assert_eq!(
            TextureSwizzle14::bgra_to_rgba().apply14(texel),
            [0.3, 0.2, 0.1, 0.4]
        );
        assert_eq!(
            TextureSwizzle14::red_to_rgba().apply14(texel),
            [0.1, 0.1, 0.1, 1.0]
        );
        // BGRA->RGBA is its own inverse.
        let inv = TextureSwizzle14::bgra_to_rgba().inverse14().unwrap();
        assert_eq!(inv, TextureSwizzle14::bgra_to_rgba());
        // Composition matches sequential application.
        let a = TextureSwizzle14::bgra_to_rgba();
        let b = TextureSwizzle14 {
            r: SwizzleChannel14::Alpha,
            g: SwizzleChannel14::Red,
            b: SwizzleChannel14::Zero,
            a: SwizzleChannel14::One,
        };
        assert_eq!(a.then14(&b).apply14(texel), b.apply14(a.apply14(texel)));
        // Non-permutation swizzles have no inverse.
        assert!(TextureSwizzle14::red_to_rgba().inverse14().is_none());
    }

    #[test]
    fn swizzle_channel_validation() {
        // Reading blue from a 1-channel texture is refused.
        assert!(TextureSwizzle14::identity()
            .validate_for_channels14(1)
            .is_err());
        // Red-to-RGBA reads only red: legal on R8.
        TextureSwizzle14::red_to_rgba()
            .validate_for_channels14(1)
            .unwrap();
        // Alpha reads default to 1 on any format.
        let alpha_only = TextureSwizzle14 {
            r: SwizzleChannel14::Alpha,
            g: SwizzleChannel14::Alpha,
            b: SwizzleChannel14::Alpha,
            a: SwizzleChannel14::One,
        };
        alpha_only.validate_for_channels14(1).unwrap();
    }

    #[test]
    fn fence_signal_wait_lifecycle() {
        let mut fences = FenceTracker14::new();
        fences.promise14(1, 10).unwrap();
        fences.wait14(2, 1, 5).unwrap();
        assert!(!fences.ready14(2));
        assert_eq!(fences.pending_waits14().len(), 1);
        fences.signal14(1, 3).unwrap();
        assert!(!fences.is_satisfied14(1, 5));
        fences.signal14(1, 5).unwrap();
        assert!(fences.ready14(2));
        assert_eq!(fences.satisfied_waits14().len(), 1);
        // Signals never go backward or past the promise.
        assert!(fences.signal14(1, 4).is_err());
        assert!(fences.signal14(1, 11).is_err());
    }

    #[test]
    fn fence_deadlocks_and_cycles_refused() {
        let mut fences = FenceTracker14::new();
        fences.promise14(1, 4).unwrap();
        // Waiting past the promised maximum can never complete.
        assert!(fences.wait14(2, 1, 5).is_err());
        fences.wait14(2, 1, 4).unwrap();
        // 1 waiting on 2 would close a cycle.
        assert!(fences.wait14(1, 2, 1).is_err());
        assert!(fences.wait14(1, 1, 1).is_err());
        fences.wait14(3, 2, 1).unwrap();
        assert_eq!(fences.order14(), vec![1, 2, 3]);
    }
}
