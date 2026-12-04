//! Round 12: compute threadgroup size negotiation, indirect
//! command buffer encoding validation, texture swizzle
//! channels, and argument encoder layout.

use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round12Error {
    InvalidThreadgroup(String),
    InvalidIndirectCommands(String),
    InvalidSwizzle(String),
    InvalidArgumentEncoder(String),
}

impl fmt::Display for Round12Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round12Error::InvalidThreadgroup(m) => {
                write!(f, "invalid threadgroup: {m}")
            }
            Round12Error::InvalidIndirectCommands(m) => {
                write!(f, "invalid indirect commands: {m}")
            }
            Round12Error::InvalidSwizzle(m) => write!(f, "invalid swizzle: {m}"),
            Round12Error::InvalidArgumentEncoder(m) => {
                write!(f, "invalid argument encoder: {m}")
            }
        }
    }
}

impl std::error::Error for Round12Error {}

pub type Round12Result<T> = Result<T, Round12Error>;

fn err_tg(msg: &str) -> Round12Error {
    Round12Error::InvalidThreadgroup(msg.to_string())
}

fn err_icb(msg: &str) -> Round12Error {
    Round12Error::InvalidIndirectCommands(msg.to_string())
}

fn err_swz(msg: &str) -> Round12Error {
    Round12Error::InvalidSwizzle(msg.to_string())
}

fn err_arg(msg: &str) -> Round12Error {
    Round12Error::InvalidArgumentEncoder(msg.to_string())
}

// ---------------------------------------------------------------------
// Compute threadgroup negotiation
// ---------------------------------------------------------------------

/// A 3D threadgroup size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size3_12 {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
}

impl Size3_12 {
    pub fn new12(width: u32, height: u32, depth: u32) -> Size3_12 {
        Size3_12 {
            width,
            height,
            depth,
        }
    }

    pub fn total12(&self) -> u64 {
        self.width as u64 * self.height as u64 * self.depth as u64
    }
}

/// Pipeline and device limits a threadgroup size negotiates
/// against, mirroring MTLComputePipelineState's
/// maxTotalThreadsPerThreadgroup and threadExecutionWidth plus
/// the device threadgroup-memory cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadgroupLimits12 {
    pub max_total_threads: u32,
    pub thread_execution_width: u32,
    pub max_threadgroup_memory: u32,
    /// Threads resident per core for the occupancy estimate.
    pub max_threads_per_core: u32,
    /// Threadgroup memory resident per core for occupancy.
    pub max_memory_per_core: u32,
}

/// The negotiated threadgroup configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NegotiatedThreadgroup12 {
    pub size: Size3_12,
    pub total_threads: u32,
    /// Threadgroup memory the group needs: static allocation
    /// plus per-thread dynamic memory.
    pub threadgroup_memory: u32,
    /// Threadgroups resident per core under both caps.
    pub threadgroups_per_core: u32,
}

/// Negotiate a threadgroup size. The width is rounded up to a
/// multiple of the thread execution width when the caller asks
/// for execution-width alignment; the total is then clamped to
/// the pipeline maximum by shrinking depth, then height, then
/// width (in execution-width steps when aligned). Threadgroup
/// memory is static plus per-thread dynamic; exceeding the cap
/// is refused rather than clamped, since the kernel would read
/// out of bounds. Occupancy is the minimum of the thread cap
/// and the memory cap per core.
pub fn negotiate_threadgroup12(
    desired: Size3_12,
    limits: &ThreadgroupLimits12,
    align_to_execution_width: bool,
    static_memory: u32,
    dynamic_memory_per_thread: u32,
) -> Round12Result<NegotiatedThreadgroup12> {
    if desired.width == 0 || desired.height == 0 || desired.depth == 0 {
        return Err(err_tg("threadgroup dimensions must be nonzero"));
    }
    if limits.max_total_threads == 0 || limits.thread_execution_width == 0 {
        return Err(err_tg("pipeline limits must be nonzero"));
    }
    if limits.thread_execution_width > limits.max_total_threads {
        return Err(err_tg(
            "execution width exceeds max total threads",
        ));
    }
    let step = if align_to_execution_width {
        limits.thread_execution_width
    } else {
        1
    };
    let mut size = desired;
    if align_to_execution_width {
        let w = limits.thread_execution_width;
        size.width = size.width.div_ceil(w) * w;
    }
    // Clamp total: depth first, then height, then width.
    while size.total12() > limits.max_total_threads as u64 && size.depth > 1 {
        size.depth -= 1;
    }
    while size.total12() > limits.max_total_threads as u64 && size.height > 1 {
        size.height -= 1;
    }
    while size.total12() > limits.max_total_threads as u64 && size.width > step {
        size.width -= step;
    }
    if size.total12() > limits.max_total_threads as u64 {
        return Err(err_tg(&format!(
            "cannot fit threadgroup under {} threads",
            limits.max_total_threads
        )));
    }
    let total = size.total12() as u32;
    let memory = static_memory
        .checked_add(
            dynamic_memory_per_thread
                .checked_mul(total)
                .ok_or_else(|| err_tg("threadgroup memory overflows"))?,
        )
        .ok_or_else(|| err_tg("threadgroup memory overflows"))?;
    if memory > limits.max_threadgroup_memory {
        return Err(err_tg(&format!(
            "threadgroup memory {memory} exceeds cap {}",
            limits.max_threadgroup_memory
        )));
    }
    let by_threads = if total == 0 {
        0
    } else {
        limits.max_threads_per_core / total
    };
    let by_memory = if memory == 0 {
        u32::MAX
    } else {
        limits.max_memory_per_core / memory
    };
    let per_core = by_threads.min(by_memory);
    if per_core == 0 {
        return Err(err_tg(
            "threadgroup cannot be resident on any core",
        ));
    }
    Ok(NegotiatedThreadgroup12 {
        size,
        total_threads: total,
        threadgroup_memory: memory,
        threadgroups_per_core: per_core,
    })
}

/// Threadgroup count for a grid of `grid` threads under a
/// negotiated size, rounding partial groups up per dimension.
pub fn threadgroup_count12(grid: Size3_12, size: Size3_12) -> Round12Result<Size3_12> {
    if size.width == 0 || size.height == 0 || size.depth == 0 {
        return Err(err_tg("threadgroup dimensions must be nonzero"));
    }
    Ok(Size3_12::new12(
        grid.width.div_ceil(size.width),
        grid.height.div_ceil(size.height),
        grid.depth.div_ceil(size.depth),
    ))
}

// ---------------------------------------------------------------------
// Indirect command buffer validation
// ---------------------------------------------------------------------

/// Command kinds an indirect command buffer can hold, matching
/// MTLIndirectCommandType bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndirectCommandType12 {
    Draw,
    DrawIndexed,
    DrawPatches,
    ConcurrentDispatch,
    ConcurrentDispatchThreads,
}

impl IndirectCommandType12 {
    fn is_render12(&self) -> bool {
        matches!(
            self,
            IndirectCommandType12::Draw
                | IndirectCommandType12::DrawIndexed
                | IndirectCommandType12::DrawPatches
        )
    }
}

/// One encoded indirect command: its kind, the pipeline it
/// binds, and buffer binding indexes it requires.
#[derive(Debug, Clone, PartialEq)]
pub struct IndirectCommand12 {
    pub kind: IndirectCommandType12,
    pub pipeline: u64,
    pub buffer_bindings: Vec<u32>,
    pub vertex_count: u32,
}

/// An indirect command buffer: fixed capacity, an allowed-kind
/// set from creation, and sparse encoded commands.
#[derive(Debug, Clone, PartialEq)]
pub struct IndirectCommandBuffer12 {
    capacity: usize,
    allowed: Vec<IndirectCommandType12>,
    commands: HashMap<usize, IndirectCommand12>,
}

impl IndirectCommandBuffer12 {
    pub fn new12(
        capacity: usize,
        allowed: &[IndirectCommandType12],
    ) -> Round12Result<IndirectCommandBuffer12> {
        if capacity == 0 {
            return Err(err_icb("capacity must be at least 1"));
        }
        if allowed.is_empty() {
            return Err(err_icb("no command types allowed"));
        }
        Ok(IndirectCommandBuffer12 {
            capacity,
            allowed: allowed.to_vec(),
            commands: HashMap::new(),
        })
    }

    /// Encode a command at `index`. The kind must be in the
    /// allowed set, the pipeline must be nonzero, render
    /// commands need a nonzero vertex count, and buffer binding
    /// indexes must be unique within the command.
    pub fn encode12(
        &mut self,
        index: usize,
        command: IndirectCommand12,
    ) -> Round12Result<()> {
        if index >= self.capacity {
            return Err(err_icb(&format!(
                "command index {index} outside capacity {}",
                self.capacity
            )));
        }
        if !self.allowed.contains(&command.kind) {
            return Err(err_icb(&format!(
                "command type {:?} not allowed in this buffer",
                command.kind
            )));
        }
        if command.pipeline == 0 {
            return Err(err_icb("command binds no pipeline"));
        }
        if command.kind.is_render12() && command.vertex_count == 0 {
            return Err(err_icb("render command has zero vertices"));
        }
        let mut seen: Vec<u32> = Vec::new();
        for binding in &command.buffer_bindings {
            if seen.contains(binding) {
                return Err(err_icb(&format!(
                    "buffer binding {binding} bound twice"
                )));
            }
            seen.push(*binding);
        }
        self.commands.insert(index, command);
        Ok(())
    }

    pub fn reset12(&mut self, range: std::ops::Range<usize>) -> Round12Result<()> {
        if range.end > self.capacity || range.start > range.end {
            return Err(err_icb("reset range outside capacity"));
        }
        for index in range {
            self.commands.remove(&index);
        }
        Ok(())
    }

    pub fn encoded_count12(&self) -> usize {
        self.commands.len()
    }

    /// Validate an execution range: every index in the range
    /// must hold an encoded command, since executing an empty
    /// slot is undefined. Returns the commands in order.
    pub fn execute_range12(
        &self,
        range: std::ops::Range<usize>,
    ) -> Round12Result<Vec<&IndirectCommand12>> {
        if range.end > self.capacity || range.start > range.end {
            return Err(err_icb("execution range outside capacity"));
        }
        let mut out: Vec<&IndirectCommand12> = Vec::new();
        for index in range {
            match self.commands.get(&index) {
                Some(command) => out.push(command),
                None => {
                    return Err(err_icb(&format!(
                        "execution range covers empty slot {index}"
                    )))
                }
            }
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------
// Texture swizzle channels
// ---------------------------------------------------------------------

/// A swizzle source for one output channel, matching
/// MTLTextureSwizzle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwizzleSource12 {
    Red,
    Green,
    Blue,
    Alpha,
    Zero,
    One,
}

/// Per-channel swizzle for a texture view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureSwizzle12 {
    pub red: SwizzleSource12,
    pub green: SwizzleSource12,
    pub blue: SwizzleSource12,
    pub alpha: SwizzleSource12,
}

impl TextureSwizzle12 {
    pub fn identity12() -> TextureSwizzle12 {
        TextureSwizzle12 {
            red: SwizzleSource12::Red,
            green: SwizzleSource12::Green,
            blue: SwizzleSource12::Blue,
            alpha: SwizzleSource12::Alpha,
        }
    }

    pub fn is_identity12(&self) -> bool {
        *self == TextureSwizzle12::identity12()
    }

    fn sources12(&self) -> [SwizzleSource12; 4] {
        [self.red, self.green, self.blue, self.alpha]
    }
}

fn pick12(source: SwizzleSource12, texel: [f64; 4]) -> f64 {
    match source {
        SwizzleSource12::Red => texel[0],
        SwizzleSource12::Green => texel[1],
        SwizzleSource12::Blue => texel[2],
        SwizzleSource12::Alpha => texel[3],
        SwizzleSource12::Zero => 0.0,
        SwizzleSource12::One => 1.0,
    }
}

/// Apply a swizzle to an RGBA texel. Non-finite channels are
/// refused, since a NaN texel signals an upstream bug the
/// swizzle would hide.
pub fn apply_swizzle12(
    swizzle: &TextureSwizzle12,
    texel: [f64; 4],
) -> Round12Result<[f64; 4]> {
    for channel in texel {
        if !channel.is_finite() {
            return Err(err_swz("texel channel is not finite"));
        }
    }
    let sources = swizzle.sources12();
    Ok([
        pick12(sources[0], texel),
        pick12(sources[1], texel),
        pick12(sources[2], texel),
        pick12(sources[3], texel),
    ])
}

/// Compose two swizzles: the result applies `inner` first, then
/// `outer` (a view of a view). Zero and One sources pass
/// through composition unchanged.
pub fn compose_swizzle12(
    outer: &TextureSwizzle12,
    inner: &TextureSwizzle12,
) -> TextureSwizzle12 {
    let inner_sources = inner.sources12();
    let map = |source: SwizzleSource12| match source {
        SwizzleSource12::Red => inner_sources[0],
        SwizzleSource12::Green => inner_sources[1],
        SwizzleSource12::Blue => inner_sources[2],
        SwizzleSource12::Alpha => inner_sources[3],
        constant => constant,
    };
    TextureSwizzle12 {
        red: map(outer.red),
        green: map(outer.green),
        blue: map(outer.blue),
        alpha: map(outer.alpha),
    }
}

// ---------------------------------------------------------------------
// Argument encoder layout
// ---------------------------------------------------------------------

/// Argument kinds in an argument buffer layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgumentKind12 {
    Buffer,
    Texture,
    Sampler,
}

/// One argument descriptor: its index in the argument buffer,
/// kind, and array length (1 for a single argument).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArgumentDescriptor12 {
    pub index: u32,
    pub kind: ArgumentKind12,
    pub array_length: u32,
}

/// Bytes per argument slot in the encoded buffer: every
/// argument (buffer pointer, texture handle, sampler handle)
/// occupies one 8-byte slot.
pub const ARGUMENT_SLOT_BYTES12: usize = 8;

/// A computed argument encoder layout: total encoded length and
/// the byte offset of each descriptor's first slot.
#[derive(Debug, Clone, PartialEq)]
pub struct ArgumentLayout12 {
    pub encoded_length: usize,
    pub offsets: HashMap<u32, usize>,
}

/// Compute the layout for a descriptor set. Descriptors are laid
/// out in index order; indexes must be unique and array lengths
/// nonzero. The encoded length is the slot count times 8,
/// rounded up to the 16-byte alignment argument buffers
/// require.
pub fn argument_layout12(
    descriptors: &[ArgumentDescriptor12],
) -> Round12Result<ArgumentLayout12> {
    if descriptors.is_empty() {
        return Err(err_arg("no argument descriptors"));
    }
    let mut sorted: Vec<ArgumentDescriptor12> = descriptors.to_vec();
    sorted.sort_by_key(|d| d.index);
    let mut offsets: HashMap<u32, usize> = HashMap::new();
    let mut slot = 0usize;
    for descriptor in &sorted {
        if descriptor.array_length == 0 {
            return Err(err_arg(&format!(
                "argument {} has zero array length",
                descriptor.index
            )));
        }
        if offsets.insert(descriptor.index, slot * ARGUMENT_SLOT_BYTES12).is_some() {
            return Err(err_arg(&format!(
                "duplicate argument index {}",
                descriptor.index
            )));
        }
        slot += descriptor.array_length as usize;
    }
    let raw = slot * ARGUMENT_SLOT_BYTES12;
    let encoded_length = raw.div_ceil(16) * 16;
    Ok(ArgumentLayout12 {
        encoded_length,
        offsets,
    })
}

/// Encode argument values (one u64 handle per slot) into a
/// zeroed buffer of the layout's encoded length. `values` maps
/// argument index to its slot values; a missing index leaves
/// zero slots, and a value list longer than the array length is
/// refused.
pub fn encode_arguments12(
    descriptors: &[ArgumentDescriptor12],
    values: &HashMap<u32, Vec<u64>>,
) -> Round12Result<Vec<u8>> {
    let layout = argument_layout12(descriptors)?;
    let mut buffer = vec![0u8; layout.encoded_length];
    for descriptor in descriptors {
        let offset = layout.offsets[&descriptor.index];
        if let Some(slots) = values.get(&descriptor.index) {
            if slots.len() > descriptor.array_length as usize {
                return Err(err_arg(&format!(
                    "argument {} got {} values for array length {}",
                    descriptor.index,
                    slots.len(),
                    descriptor.array_length
                )));
            }
            for (i, value) in slots.iter().enumerate() {
                let at = offset + i * ARGUMENT_SLOT_BYTES12;
                buffer[at..at + 8].copy_from_slice(&value.to_le_bytes());
            }
        }
    }
    Ok(buffer)
}

/// Decode one argument's slot values back out of an encoded
/// buffer.
pub fn decode_argument12(
    descriptors: &[ArgumentDescriptor12],
    buffer: &[u8],
    index: u32,
) -> Round12Result<Vec<u64>> {
    let layout = argument_layout12(descriptors)?;
    if buffer.len() < layout.encoded_length {
        return Err(err_arg("buffer shorter than the encoded length"));
    }
    let descriptor = descriptors
        .iter()
        .find(|d| d.index == index)
        .ok_or_else(|| err_arg(&format!("unknown argument index {index}")))?;
    let offset = layout.offsets[&index];
    let mut out: Vec<u64> = Vec::new();
    for i in 0..descriptor.array_length as usize {
        let at = offset + i * ARGUMENT_SLOT_BYTES12;
        let bytes: [u8; 8] = buffer[at..at + 8]
            .try_into()
            .map_err(|_| err_arg("slot read out of bounds"))?;
        out.push(u64::from_le_bytes(bytes));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits12() -> ThreadgroupLimits12 {
        ThreadgroupLimits12 {
            max_total_threads: 1024,
            thread_execution_width: 32,
            max_threadgroup_memory: 32768,
            max_threads_per_core: 2048,
            max_memory_per_core: 65536,
        }
    }

    #[test]
    fn threadgroup_aligns_and_clamps() {
        let negotiated = negotiate_threadgroup12(
            Size3_12::new12(100, 8, 1),
            &limits12(),
            true,
            1024,
            0,
        )
        .unwrap();
        // Width rounds 100 -> 128, total 1024 fits exactly.
        assert_eq!(negotiated.size.width, 128);
        assert_eq!(negotiated.total_threads, 1024);
        assert_eq!(negotiated.threadgroups_per_core, 2);
        let clamped = negotiate_threadgroup12(
            Size3_12::new12(64, 64, 4),
            &limits12(),
            false,
            0,
            0,
        )
        .unwrap();
        assert!(clamped.total_threads <= 1024);
        assert_eq!(clamped.size.depth, 1);
        assert_eq!(clamped.size.height, 16);
    }

    #[test]
    fn threadgroup_memory_and_occupancy() {
        let negotiated = negotiate_threadgroup12(
            Size3_12::new12(256, 1, 1),
            &limits12(),
            true,
            8192,
            32,
        )
        .unwrap();
        assert_eq!(negotiated.threadgroup_memory, 8192 + 32 * 256);
        // Memory cap per core: 65536 / 16384 = 4; threads: 8.
        assert_eq!(negotiated.threadgroups_per_core, 4);
        assert!(negotiate_threadgroup12(
            Size3_12::new12(256, 1, 1),
            &limits12(),
            true,
            32768,
            1,
        )
        .is_err());
        assert!(negotiate_threadgroup12(
            Size3_12::new12(0, 1, 1),
            &limits12(),
            true,
            0,
            0,
        )
        .is_err());
    }

    #[test]
    fn threadgroup_count_rounds_up() {
        let count =
            threadgroup_count12(Size3_12::new12(1000, 500, 3), Size3_12::new12(256, 1, 1))
                .unwrap();
        assert_eq!(count, Size3_12::new12(4, 500, 3));
    }

    fn draw12() -> IndirectCommand12 {
        IndirectCommand12 {
            kind: IndirectCommandType12::Draw,
            pipeline: 7,
            buffer_bindings: vec![0, 1],
            vertex_count: 3,
        }
    }

    #[test]
    fn icb_encode_execute_reset() {
        let mut icb = IndirectCommandBuffer12::new12(
            4,
            &[IndirectCommandType12::Draw, IndirectCommandType12::DrawIndexed],
        )
        .unwrap();
        icb.encode12(0, draw12()).unwrap();
        icb.encode12(1, draw12()).unwrap();
        assert_eq!(icb.encoded_count12(), 2);
        let commands = icb.execute_range12(0..2).unwrap();
        assert_eq!(commands.len(), 2);
        assert!(icb.execute_range12(0..3).is_err());
        icb.reset12(1..2).unwrap();
        assert_eq!(icb.encoded_count12(), 1);
        assert!(icb.execute_range12(0..2).is_err());
    }

    #[test]
    fn icb_refusals() {
        let mut icb =
            IndirectCommandBuffer12::new12(2, &[IndirectCommandType12::Draw]).unwrap();
        let mut dispatch = draw12();
        dispatch.kind = IndirectCommandType12::ConcurrentDispatch;
        assert!(icb.encode12(0, dispatch).is_err());
        assert!(icb.encode12(2, draw12()).is_err());
        let mut no_pipeline = draw12();
        no_pipeline.pipeline = 0;
        assert!(icb.encode12(0, no_pipeline).is_err());
        let mut dup = draw12();
        dup.buffer_bindings = vec![1, 1];
        assert!(icb.encode12(0, dup).is_err());
        let mut empty = draw12();
        empty.vertex_count = 0;
        assert!(icb.encode12(0, empty).is_err());
    }

    #[test]
    fn swizzle_apply_and_compose() {
        let swap_rb = TextureSwizzle12 {
            red: SwizzleSource12::Blue,
            green: SwizzleSource12::Green,
            blue: SwizzleSource12::Red,
            alpha: SwizzleSource12::One,
        };
        let out = apply_swizzle12(&swap_rb, [0.1, 0.2, 0.3, 0.4]).unwrap();
        assert_eq!(out, [0.3, 0.2, 0.1, 1.0]);
        let composed = compose_swizzle12(&swap_rb, &swap_rb);
        assert_eq!(composed.red, SwizzleSource12::Red);
        assert_eq!(composed.blue, SwizzleSource12::Blue);
        assert_eq!(composed.alpha, SwizzleSource12::One);
        assert!(TextureSwizzle12::identity12().is_identity12());
        assert!(apply_swizzle12(&swap_rb, [f64::NAN, 0.0, 0.0, 0.0]).is_err());
    }

    #[test]
    fn argument_layout_offsets_and_alignment() {
        let descriptors = vec![
            ArgumentDescriptor12 {
                index: 2,
                kind: ArgumentKind12::Texture,
                array_length: 1,
            },
            ArgumentDescriptor12 {
                index: 0,
                kind: ArgumentKind12::Buffer,
                array_length: 3,
            },
            ArgumentDescriptor12 {
                index: 1,
                kind: ArgumentKind12::Sampler,
                array_length: 1,
            },
        ];
        let layout = argument_layout12(&descriptors).unwrap();
        assert_eq!(layout.offsets[&0], 0);
        assert_eq!(layout.offsets[&1], 24);
        assert_eq!(layout.offsets[&2], 32);
        // 5 slots = 40 bytes, aligned up to 48.
        assert_eq!(layout.encoded_length, 48);
        let dup = vec![
            ArgumentDescriptor12 {
                index: 0,
                kind: ArgumentKind12::Buffer,
                array_length: 1,
            },
            ArgumentDescriptor12 {
                index: 0,
                kind: ArgumentKind12::Texture,
                array_length: 1,
            },
        ];
        assert!(argument_layout12(&dup).is_err());
    }

    #[test]
    fn argument_encode_decode_round_trip() {
        let descriptors = vec![
            ArgumentDescriptor12 {
                index: 0,
                kind: ArgumentKind12::Buffer,
                array_length: 2,
            },
            ArgumentDescriptor12 {
                index: 1,
                kind: ArgumentKind12::Texture,
                array_length: 1,
            },
        ];
        let mut values: HashMap<u32, Vec<u64>> = HashMap::new();
        values.insert(0, vec![0xDEAD, 0xBEEF]);
        values.insert(1, vec![42]);
        let buffer = encode_arguments12(&descriptors, &values).unwrap();
        assert_eq!(decode_argument12(&descriptors, &buffer, 0).unwrap(), vec![0xDEAD, 0xBEEF]);
        assert_eq!(decode_argument12(&descriptors, &buffer, 1).unwrap(), vec![42]);
        let mut too_many: HashMap<u32, Vec<u64>> = HashMap::new();
        too_many.insert(1, vec![1, 2]);
        assert!(encode_arguments12(&descriptors, &too_many).is_err());
        assert!(decode_argument12(&descriptors, &buffer, 9).is_err());
    }
}
