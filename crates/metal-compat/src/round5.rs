//! Round 5 additions (Milestone 77): texture views with channel
//! swizzling (RGBA permutations plus zero/one constant channels,
//! sampled nearest and bilinear through the swizzle), indirect
//! compute dispatch arguments (the 12-byte little-endian
//! MTLDispatchThreadgroupsIndirectArguments encoding, validated
//! against device limits and planned), render pipeline
//! reflection (vertex attributes, fragment outputs, and buffer
//! bindings with stages, derived from the pipeline descriptor
//! and the MSL kernel model), and hazard-tracked buffers
//! (writes mark dirty ranges; reads of unsynced ranges are
//! flagged until a sync clears them). No GPU work happens here;
//! everything runs over the existing CPU models.

use crate::msl::MslKernel;
use crate::round4::{RenderPipelineDesc, Texture2D};

#[derive(Debug, Clone, PartialEq)]
pub enum Round5Error {
    InvalidSwizzle(String),
    InvalidDispatch(String),
    InvalidBuffer(String),
    InvalidPipeline(String),
}

pub type Round5Result<T> = Result<T, Round5Error>;

// ---------- swizzled texture views ----------

/// One output channel of a swizzled view: a source channel, or
/// a constant zero/one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwizzleChannel5 {
    Red,
    Green,
    Blue,
    Alpha,
    Zero,
    One,
}

impl SwizzleChannel5 {
    fn pick(&self, px: [u8; 4]) -> u8 {
        match self {
            SwizzleChannel5::Red => px[0],
            SwizzleChannel5::Green => px[1],
            SwizzleChannel5::Blue => px[2],
            SwizzleChannel5::Alpha => px[3],
            SwizzleChannel5::Zero => 0,
            SwizzleChannel5::One => 255,
        }
    }
}

/// A view of a texture with a channel swizzle, the way
/// MTLTexture makeTextureView(withSwizzle:) presents it. The
/// view shares the source pixels; sampling reads through the
/// swizzle.
#[derive(Debug, Clone)]
pub struct SwizzledView5 {
    pub source: Texture2D,
    pub swizzle: [SwizzleChannel5; 4],
}

impl SwizzledView5 {
    pub fn new(source: Texture2D, swizzle: [SwizzleChannel5; 4]) -> Self {
        Self { source, swizzle }
    }

    /// The identity view: RGBA unchanged.
    pub fn identity(source: Texture2D) -> Self {
        Self::new(
            source,
            [
                SwizzleChannel5::Red,
                SwizzleChannel5::Green,
                SwizzleChannel5::Blue,
                SwizzleChannel5::Alpha,
            ],
        )
    }

    pub fn width(&self) -> u32 {
        self.source.width
    }

    pub fn height(&self) -> u32 {
        self.source.height
    }

    fn apply(&self, px: [u8; 4]) -> [u8; 4] {
        [
            self.swizzle[0].pick(px),
            self.swizzle[1].pick(px),
            self.swizzle[2].pick(px),
            self.swizzle[3].pick(px),
        ]
    }

    /// Nearest texel through the swizzle.
    pub fn texel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        self.source.pixel(x, y).map(|px| self.apply(px))
    }

    /// Bilinear sample through the swizzle. The source samples
    /// first, then the swizzle maps channels, so constant
    /// channels stay constant at every position.
    pub fn sample_bilinear(&self, u: f32, v: f32) -> [u8; 4] {
        self.apply(self.source.sample_bilinear(u, v))
    }

    /// Materialize the view as a new texture with the swizzle
    /// baked in.
    pub fn materialize(&self) -> Round5Result<Texture2D> {
        let mut pixels = Vec::with_capacity((self.width() * self.height() * 4) as usize);
        for y in 0..self.height() {
            for x in 0..self.width() {
                let px = self
                    .texel(x, y)
                    .ok_or_else(|| Round5Error::InvalidSwizzle("texel out of range".to_string()))?;
                pixels.extend_from_slice(&px);
            }
        }
        Texture2D::new(self.width(), self.height(), pixels)
            .map_err(|e| Round5Error::InvalidSwizzle(format!("materialize: {e:?}")))
    }

    /// True when the swizzle is a permutation of RGBA (no
    /// constants, no repeats): the view is lossless.
    pub fn is_permutation(&self) -> bool {
        let mut seen = [false; 4];
        for channel in &self.swizzle {
            let index = match channel {
                SwizzleChannel5::Red => 0,
                SwizzleChannel5::Green => 1,
                SwizzleChannel5::Blue => 2,
                SwizzleChannel5::Alpha => 3,
                SwizzleChannel5::Zero | SwizzleChannel5::One => return false,
            };
            if seen[index] {
                return false;
            }
            seen[index] = true;
        }
        true
    }
}

// ---------- indirect dispatch ----------

/// MTLDispatchThreadgroupsIndirectArguments: three u32 counts,
/// 12 bytes, little-endian.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndirectArgs5 {
    pub groups_x: u32,
    pub groups_y: u32,
    pub groups_z: u32,
}

impl IndirectArgs5 {
    pub fn encode(&self) -> [u8; 12] {
        let mut out = [0u8; 12];
        out[0..4].copy_from_slice(&self.groups_x.to_le_bytes());
        out[4..8].copy_from_slice(&self.groups_y.to_le_bytes());
        out[8..12].copy_from_slice(&self.groups_z.to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Round5Result<Self> {
        if bytes.len() < 12 {
            return Err(Round5Error::InvalidDispatch(
                "indirect arguments need 12 bytes".to_string(),
            ));
        }
        let read = |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
        Ok(Self {
            groups_x: read(0),
            groups_y: read(4),
            groups_z: read(8),
        })
    }

    /// Total threadgroups across all dimensions.
    pub fn total_groups(&self) -> u64 {
        self.groups_x as u64 * self.groups_y as u64 * self.groups_z as u64
    }
}

/// Device limits an indirect dispatch validates against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispatchLimits5 {
    pub max_groups_per_dimension: u32,
    pub max_threads_per_group: u32,
}

impl Default for DispatchLimits5 {
    fn default() -> Self {
        // The limits every Apple GPU family reports at minimum.
        Self {
            max_groups_per_dimension: 65535,
            max_threads_per_group: 1024,
        }
    }
}

/// A validated indirect dispatch plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndirectPlan5 {
    pub args: IndirectArgs5,
    pub threads_per_group: u32,
    pub total_threads: u64,
}

/// Validate indirect arguments against the limits and plan the
/// dispatch. A zero in any dimension is invalid (Metal treats
/// it as a no-op dispatch the encoder rejects), as is a
/// threadgroup size of zero or above the limit.
pub fn plan_indirect5(
    args: IndirectArgs5,
    threads_per_group: u32,
    limits: DispatchLimits5,
) -> Round5Result<IndirectPlan5> {
    for (name, value) in [
        ("x", args.groups_x),
        ("y", args.groups_y),
        ("z", args.groups_z),
    ] {
        if value == 0 {
            return Err(Round5Error::InvalidDispatch(format!(
                "threadgroup count {name} must be positive"
            )));
        }
        if value > limits.max_groups_per_dimension {
            return Err(Round5Error::InvalidDispatch(format!(
                "threadgroup count {name} exceeds the device limit"
            )));
        }
    }
    if threads_per_group == 0 || threads_per_group > limits.max_threads_per_group {
        return Err(Round5Error::InvalidDispatch(
            "threads per group out of range".to_string(),
        ));
    }
    Ok(IndirectPlan5 {
        args,
        threads_per_group,
        total_threads: args.total_groups() * threads_per_group as u64,
    })
}

/// Read indirect arguments out of a buffer at a byte offset,
/// the way dispatchThreadgroups(indirectBuffer:) does. The
/// offset must be 4-byte aligned and the 12 bytes must fit.
pub fn read_indirect_args5(buffer: &[u8], offset: usize) -> Round5Result<IndirectArgs5> {
    if offset % 4 != 0 {
        return Err(Round5Error::InvalidDispatch(
            "indirect argument offset must be 4-byte aligned".to_string(),
        ));
    }
    if offset + 12 > buffer.len() {
        return Err(Round5Error::InvalidDispatch(
            "indirect arguments run past the buffer end".to_string(),
        ));
    }
    IndirectArgs5::decode(&buffer[offset..offset + 12])
}

// ---------- pipeline reflection ----------

/// Which shader stage a binding belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShaderStage5 {
    Vertex,
    Fragment,
    Kernel,
}

/// One reflected buffer binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BufferBinding5 {
    pub index: u32,
    pub name: String,
    pub stage: ShaderStage5,
    pub writable: bool,
}

/// Reflection over a render pipeline: the vertex attributes it
/// consumes, the fragment outputs it writes, and its buffer
/// bindings. Derived from the descriptor (attachments, sample
/// count, depth) and the kernel model (buffer names and
/// writability) the pipeline was built with.
#[derive(Debug, Clone, PartialEq)]
pub struct PipelineReflection5 {
    pub pipeline_name: String,
    pub vertex_attributes: Vec<String>,
    pub fragment_outputs: Vec<String>,
    pub buffer_bindings: Vec<BufferBinding5>,
    pub sample_count: u32,
    pub has_depth: bool,
}

/// Reflect a render pipeline. Vertex attributes are the
/// standard position/color/uv set the runtime's vertex stage
/// consumes; fragment outputs are one `colorN` per attachment
/// plus `depth` when a depth format is set; buffer bindings
/// come from the kernel model at the vertex stage, indexed in
/// declaration order.
pub fn reflect_pipeline5(
    desc: &RenderPipelineDesc,
    kernel: &MslKernel,
) -> Round5Result<PipelineReflection5> {
    if desc.color_attachments == 0 || desc.color_attachments > 8 {
        return Err(Round5Error::InvalidPipeline(
            "color attachments must be 1 to 8".to_string(),
        ));
    }
    let mut fragment_outputs: Vec<String> = (0..desc.color_attachments)
        .map(|i| format!("color{i}"))
        .collect();
    if desc.depth_format.is_some() {
        fragment_outputs.push("depth".to_string());
    }
    let buffer_bindings = kernel
        .buffers
        .iter()
        .enumerate()
        .map(|(i, buffer)| BufferBinding5 {
            index: i as u32,
            name: buffer.name.clone(),
            stage: ShaderStage5::Vertex,
            writable: buffer.writable,
        })
        .collect();
    Ok(PipelineReflection5 {
        pipeline_name: desc.name.clone(),
        vertex_attributes: vec![
            "position".to_string(),
            "color".to_string(),
            "uv".to_string(),
        ],
        fragment_outputs,
        buffer_bindings,
        sample_count: desc.sample_count,
        has_depth: desc.depth_format.is_some(),
    })
}

impl PipelineReflection5 {
    /// Bindings a stage can see.
    pub fn bindings_for_stage(&self, stage: ShaderStage5) -> Vec<&BufferBinding5> {
        self.buffer_bindings
            .iter()
            .filter(|b| b.stage == stage)
            .collect()
    }

    /// True when every fragment output has a matching
    /// attachment slot (color outputs only; depth is separate).
    pub fn outputs_match_attachments(&self, attachments: u32) -> bool {
        let colors = self
            .fragment_outputs
            .iter()
            .filter(|o| o.starts_with("color"))
            .count() as u32;
        colors == attachments
    }
}

// ---------- hazard-tracked buffers ----------

/// A byte buffer with hazard tracking, modeling MTLBuffer
/// contents updates: `write` marks the written range dirty;
/// `read` reports whether the range overlaps unsynced writes;
/// `sync` clears the dirty set (the didModifyRange / command
/// buffer completion point). Ranges merge on write.
#[derive(Debug, Clone)]
pub struct TrackedBuffer5 {
    bytes: Vec<u8>,
    dirty: Vec<(usize, usize)>,
    hazards: usize,
}

impl TrackedBuffer5 {
    pub fn new(length: usize) -> Round5Result<Self> {
        if length == 0 {
            return Err(Round5Error::InvalidBuffer(
                "buffer length must be positive".to_string(),
            ));
        }
        Ok(Self {
            bytes: vec![0u8; length],
            dirty: Vec::new(),
            hazards: 0,
        })
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    fn check_range(&self, offset: usize, len: usize) -> Round5Result<()> {
        if offset + len > self.bytes.len() {
            return Err(Round5Error::InvalidBuffer(
                "range runs past the buffer end".to_string(),
            ));
        }
        Ok(())
    }

    /// Write bytes at `offset` and mark the range dirty.
    pub fn write(&mut self, offset: usize, data: &[u8]) -> Round5Result<()> {
        self.check_range(offset, data.len())?;
        self.bytes[offset..offset + data.len()].copy_from_slice(data);
        self.mark_dirty(offset, offset + data.len());
        Ok(())
    }

    fn mark_dirty(&mut self, start: usize, end: usize) {
        if start >= end {
            return;
        }
        self.dirty.push((start, end));
        self.dirty.sort();
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for range in self.dirty.drain(..) {
            if let Some(last) = merged.last_mut() {
                if range.0 <= last.1 {
                    last.1 = last.1.max(range.1);
                    continue;
                }
            }
            merged.push(range);
        }
        self.dirty = merged;
    }

    /// Read bytes at `offset`. Returns the bytes and whether
    /// the read touched unsynced writes (a hazard). Hazards
    /// accumulate in `hazard_count`.
    pub fn read(&mut self, offset: usize, len: usize) -> Round5Result<(Vec<u8>, bool)> {
        self.check_range(offset, len)?;
        let hazard = self
            .dirty
            .iter()
            .any(|(start, end)| offset < *end && *start < offset + len);
        if hazard {
            self.hazards += 1;
        }
        Ok((self.bytes[offset..offset + len].to_vec(), hazard))
    }

    /// Mark every dirty range synced.
    pub fn sync(&mut self) {
        self.dirty.clear();
    }

    pub fn dirty_ranges(&self) -> &[(usize, usize)] {
        &self.dirty
    }

    pub fn dirty_bytes(&self) -> usize {
        self.dirty.iter().map(|(s, e)| e - s).sum()
    }

    pub fn hazard_count(&self) -> usize {
        self.hazards
    }

    /// Store indirect dispatch arguments at `offset` (through
    /// the tracked write path) and read them back.
    pub fn store_indirect_args(&mut self, offset: usize, args: IndirectArgs5) -> Round5Result<()> {
        self.write(offset, &args.encode())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::msl::MslKernel;
    use crate::round3::PixelFormat;

    fn texture() -> Texture2D {
        // 2x2: red, green / blue, white.
        Texture2D::new(
            2,
            2,
            vec![
                255, 0, 0, 255, //
                0, 255, 0, 255, //
                0, 0, 255, 255, //
                255, 255, 255, 255,
            ],
        )
        .unwrap()
    }

    #[test]
    fn swizzle_permutation_swaps_channels() {
        let view = SwizzledView5::new(
            texture(),
            [
                SwizzleChannel5::Blue,
                SwizzleChannel5::Green,
                SwizzleChannel5::Red,
                SwizzleChannel5::Alpha,
            ],
        );
        assert!(view.is_permutation());
        assert_eq!(view.texel(0, 0), Some([0, 0, 255, 255]));
        assert_eq!(view.texel(1, 1), Some([255, 255, 255, 255]));
        assert_eq!(view.texel(2, 0), None);
        let baked = view.materialize().unwrap();
        assert_eq!(baked.pixel(0, 0), Some([0, 0, 255, 255]));
        assert_eq!(baked.pixel(0, 1), Some([255, 0, 0, 255]));
    }

    #[test]
    fn swizzle_constants_stay_constant_when_sampling() {
        let view = SwizzledView5::new(
            texture(),
            [
                SwizzleChannel5::Red,
                SwizzleChannel5::Zero,
                SwizzleChannel5::Zero,
                SwizzleChannel5::One,
            ],
        );
        assert!(!view.is_permutation());
        let center = view.sample_bilinear(0.5, 0.5);
        assert_eq!(center[1], 0);
        assert_eq!(center[2], 0);
        assert_eq!(center[3], 255);
        // Red channel at the center averages the four texels:
        // (255+0+0+255)/4 = 127.5 -> 128.
        assert_eq!(center[0], 128);
        let identity = SwizzledView5::identity(texture());
        assert!(identity.is_permutation());
        assert_eq!(identity.texel(1, 0), Some([0, 255, 0, 255]));
    }

    #[test]
    fn indirect_args_encode_decode_round_trip() {
        let args = IndirectArgs5 {
            groups_x: 0x0102_0304,
            groups_y: 5,
            groups_z: 6,
        };
        let bytes = args.encode();
        assert_eq!(&bytes[0..4], &[0x04, 0x03, 0x02, 0x01]);
        assert_eq!(IndirectArgs5::decode(&bytes).unwrap(), args);
        assert_eq!(args.total_groups(), 0x0102_0304u64 * 30);
        assert!(IndirectArgs5::decode(&bytes[..8]).is_err());
        // Read from a buffer at an aligned offset.
        let mut buffer = vec![0u8; 32];
        buffer[16..28].copy_from_slice(&bytes);
        assert_eq!(read_indirect_args5(&buffer, 16).unwrap(), args);
        assert!(read_indirect_args5(&buffer, 18).is_err());
        assert!(read_indirect_args5(&buffer, 24).is_err());
    }

    #[test]
    fn indirect_plan_validates_limits() {
        let limits = DispatchLimits5::default();
        let plan = plan_indirect5(
            IndirectArgs5 { groups_x: 4, groups_y: 3, groups_z: 2 },
            64,
            limits,
        )
        .unwrap();
        assert_eq!(plan.total_threads, 4 * 3 * 2 * 64);
        assert!(plan_indirect5(IndirectArgs5 { groups_x: 0, groups_y: 1, groups_z: 1 }, 64, limits).is_err());
        assert!(plan_indirect5(
            IndirectArgs5 { groups_x: 65536, groups_y: 1, groups_z: 1 },
            64,
            limits
        )
        .is_err());
        assert!(plan_indirect5(IndirectArgs5 { groups_x: 1, groups_y: 1, groups_z: 1 }, 0, limits).is_err());
        assert!(plan_indirect5(IndirectArgs5 { groups_x: 1, groups_y: 1, groups_z: 1 }, 2048, limits).is_err());
    }

    fn kernel() -> MslKernel {
        MslKernel::parse(
            "kernel void shade(device const float *positions [[buffer(0)]], device float *output [[buffer(1)]], uint id [[thread_position_in_grid]]) {\n                output[id] = positions[id];\n            }",
        )
        .unwrap()
    }

    #[test]
    fn pipeline_reflection_derives_outputs_and_bindings() {
        let desc = RenderPipelineDesc {
            name: "main".to_string(),
            vertex_fn: "vs".to_string(),
            fragment_fn: "fs".to_string(),
            color_attachments: 2,
            sample_count: 4,
            depth_format: Some(PixelFormat::Depth32Float),
        };
        let reflection = reflect_pipeline5(&desc, &kernel()).unwrap();
        assert_eq!(reflection.vertex_attributes, ["position", "color", "uv"]);
        assert_eq!(reflection.fragment_outputs, ["color0", "color1", "depth"]);
        assert!(reflection.has_depth);
        assert_eq!(reflection.sample_count, 4);
        assert!(reflection.outputs_match_attachments(2));
        assert!(!reflection.outputs_match_attachments(1));
        let vertex = reflection.bindings_for_stage(ShaderStage5::Vertex);
        assert_eq!(vertex.len(), 2);
        assert_eq!(vertex[0].name, "positions");
        assert!(!vertex[0].writable);
        assert!(vertex[1].writable);
        assert_eq!(reflection.bindings_for_stage(ShaderStage5::Fragment).len(), 0);

        let bad = RenderPipelineDesc { color_attachments: 0, ..desc.clone() };
        assert!(reflect_pipeline5(&bad, &kernel()).is_err());
    }

    #[test]
    fn tracked_buffer_merges_dirty_ranges_and_flags_hazards() {
        let mut buffer = TrackedBuffer5::new(64).unwrap();
        buffer.write(8, &[1, 2, 3, 4]).unwrap();
        buffer.write(12, &[5, 6]).unwrap();
        // Adjacent writes merge into one range 8..14.
        assert_eq!(buffer.dirty_ranges(), &[(8, 14)]);
        buffer.write(32, &[9]).unwrap();
        assert_eq!(buffer.dirty_ranges(), &[(8, 14), (32, 33)]);
        assert_eq!(buffer.dirty_bytes(), 7);

        let (bytes, hazard) = buffer.read(10, 2).unwrap();
        assert_eq!(bytes, vec![3, 4]);
        assert!(hazard);
        let (_, clean) = buffer.read(16, 4).unwrap();
        assert!(!clean);
        assert_eq!(buffer.hazard_count(), 1);

        buffer.sync();
        assert!(buffer.dirty_ranges().is_empty());
        let (_, hazard) = buffer.read(10, 2).unwrap();
        assert!(!hazard);

        assert!(buffer.write(63, &[1, 2]).is_err());
        assert!(buffer.read(64, 1).is_err());
        assert!(TrackedBuffer5::new(0).is_err());
    }

    #[test]
    fn tracked_buffer_stores_indirect_args() {
        let mut buffer = TrackedBuffer5::new(64).unwrap();
        let args = IndirectArgs5 { groups_x: 7, groups_y: 8, groups_z: 9 };
        buffer.store_indirect_args(16, args).unwrap();
        assert_eq!(buffer.dirty_ranges(), &[(16, 28)]);
        let (bytes, hazard) = buffer.read(16, 12).unwrap();
        assert!(hazard);
        assert_eq!(IndirectArgs5::decode(&bytes).unwrap(), args);
        buffer.sync();
        let plan = plan_indirect5(args, 32, DispatchLimits5::default()).unwrap();
        assert_eq!(plan.total_threads, 7 * 8 * 9 * 32);
    }
}
