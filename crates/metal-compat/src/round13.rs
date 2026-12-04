//! Round 13: render pipeline blend state validation and
//! blending math, heap placement allocation, texture view
//! format reinterpretation, and command buffer completion
//! handler ordering.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round13Error {
    InvalidBlend(String),
    InvalidHeap(String),
    InvalidTextureView(String),
    InvalidCommandBuffer(String),
}

impl fmt::Display for Round13Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round13Error::InvalidBlend(m) => write!(f, "invalid blend state: {m}"),
            Round13Error::InvalidHeap(m) => write!(f, "invalid heap: {m}"),
            Round13Error::InvalidTextureView(m) => {
                write!(f, "invalid texture view: {m}")
            }
            Round13Error::InvalidCommandBuffer(m) => {
                write!(f, "invalid command buffer: {m}")
            }
        }
    }
}

impl std::error::Error for Round13Error {}

pub type Round13Result<T> = Result<T, Round13Error>;

fn err_heap(msg: &str) -> Round13Error {
    Round13Error::InvalidHeap(msg.to_string())
}

fn err_view(msg: &str) -> Round13Error {
    Round13Error::InvalidTextureView(msg.to_string())
}

fn err_cb(msg: &str) -> Round13Error {
    Round13Error::InvalidCommandBuffer(msg.to_string())
}

// ---------------------------------------------------------------------
// Blend state validation and blending math
// ---------------------------------------------------------------------

/// MTLBlendFactor equivalents. Source1 factors need dual-source
/// blending support on the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlendFactor13 {
    Zero,
    One,
    SourceColor,
    OneMinusSourceColor,
    SourceAlpha,
    OneMinusSourceAlpha,
    DestinationColor,
    OneMinusDestinationColor,
    DestinationAlpha,
    OneMinusDestinationAlpha,
    SourceAlphaSaturated,
    BlendColor,
    OneMinusBlendColor,
    BlendAlpha,
    OneMinusBlendAlpha,
    Source1Color,
    OneMinusSource1Color,
    Source1Alpha,
    OneMinusSource1Alpha,
}

impl BlendFactor13 {
    pub fn is_dual_source13(&self) -> bool {
        matches!(
            self,
            BlendFactor13::Source1Color
                | BlendFactor13::OneMinusSource1Color
                | BlendFactor13::Source1Alpha
                | BlendFactor13::OneMinusSource1Alpha
        )
    }
}

/// MTLBlendOperation equivalents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlendOp13 {
    Add,
    Subtract,
    ReverseSubtract,
    Min,
    Max,
}

/// One color attachment's blend state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlendState13 {
    pub enabled: bool,
    pub src_rgb: BlendFactor13,
    pub dst_rgb: BlendFactor13,
    pub rgb_op: BlendOp13,
    pub src_alpha: BlendFactor13,
    pub dst_alpha: BlendFactor13,
    pub alpha_op: BlendOp13,
    /// Color write mask bits: R=1, G=2, B=4, A=8.
    pub write_mask: u8,
    /// Constant blend color for BlendColor/BlendAlpha factors.
    pub blend_color: [f64; 4],
}

impl BlendState13 {
    /// The default attachment state: blending off, full write
    /// mask.
    pub fn replace13() -> Self {
        BlendState13 {
            enabled: false,
            src_rgb: BlendFactor13::One,
            dst_rgb: BlendFactor13::Zero,
            rgb_op: BlendOp13::Add,
            src_alpha: BlendFactor13::One,
            dst_alpha: BlendFactor13::Zero,
            alpha_op: BlendOp13::Add,
            write_mask: 0xF,
            blend_color: [0.0, 0.0, 0.0, 0.0],
        }
    }

    /// Standard source-over alpha blending.
    pub fn source_over13() -> Self {
        BlendState13 {
            enabled: true,
            src_rgb: BlendFactor13::SourceAlpha,
            dst_rgb: BlendFactor13::OneMinusSourceAlpha,
            rgb_op: BlendOp13::Add,
            src_alpha: BlendFactor13::One,
            dst_alpha: BlendFactor13::OneMinusSourceAlpha,
            alpha_op: BlendOp13::Add,
            write_mask: 0xF,
            blend_color: [0.0, 0.0, 0.0, 0.0],
        }
    }
}

/// Validates a blend state against device capabilities.
/// Returns every issue found; an empty list means valid.
pub fn validate_blend13(state: &BlendState13, dual_source_supported: bool) -> Vec<String> {
    let mut issues = Vec::new();
    if state.write_mask & !0xF != 0 {
        issues.push("write mask has bits outside RGBA".to_string());
    }
    if !state
        .blend_color
        .iter()
        .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
    {
        issues.push("blend color component outside 0..=1".to_string());
    }
    if state.enabled {
        for (name, f) in [
            ("src_rgb", state.src_rgb),
            ("dst_rgb", state.dst_rgb),
            ("src_alpha", state.src_alpha),
            ("dst_alpha", state.dst_alpha),
        ] {
            if f.is_dual_source13() && !dual_source_supported {
                issues.push(format!(
                    "{name} uses dual-source blending the device lacks"
                ));
            }
        }
        // Min/Max ignore blend factors on most hardware; using
        // non-One/Zero factors with them is a portability trap.
        for (name, op, src, dst) in [
            ("rgb", state.rgb_op, state.src_rgb, state.dst_rgb),
            ("alpha", state.alpha_op, state.src_alpha, state.dst_alpha),
        ] {
            if matches!(op, BlendOp13::Min | BlendOp13::Max)
                && (src != BlendFactor13::One || dst != BlendFactor13::One)
            {
                issues.push(format!(
                    "{name} Min/Max ignores factors; set them to One"
                ));
            }
        }
    }
    issues
}

/// True when the state writes the source unchanged: blending
/// disabled, or enabled with One/Zero Add factors and a full
/// write mask.
pub fn blend_is_replace13(state: &BlendState13) -> bool {
    if state.write_mask != 0xF {
        return false;
    }
    if !state.enabled {
        return true;
    }
    state.src_rgb == BlendFactor13::One
        && state.dst_rgb == BlendFactor13::Zero
        && state.rgb_op == BlendOp13::Add
        && state.src_alpha == BlendFactor13::One
        && state.dst_alpha == BlendFactor13::Zero
        && state.alpha_op == BlendOp13::Add
}

fn factor_value13(
    f: BlendFactor13,
    src: [f64; 4],
    dst: [f64; 4],
    src1: [f64; 4],
    blend_color: [f64; 4],
    channel: usize,
    for_alpha: bool,
) -> f64 {
    let pick = |c: [f64; 4]| if for_alpha { c[3] } else { c[channel] };
    match f {
        BlendFactor13::Zero => 0.0,
        BlendFactor13::One => 1.0,
        BlendFactor13::SourceColor => pick(src),
        BlendFactor13::OneMinusSourceColor => 1.0 - pick(src),
        BlendFactor13::SourceAlpha => src[3],
        BlendFactor13::OneMinusSourceAlpha => 1.0 - src[3],
        BlendFactor13::DestinationColor => pick(dst),
        BlendFactor13::OneMinusDestinationColor => 1.0 - pick(dst),
        BlendFactor13::DestinationAlpha => dst[3],
        BlendFactor13::OneMinusDestinationAlpha => 1.0 - dst[3],
        BlendFactor13::SourceAlphaSaturated => {
            if for_alpha {
                1.0
            } else {
                src[3].min(1.0 - dst[3])
            }
        }
        BlendFactor13::BlendColor => pick(blend_color),
        BlendFactor13::OneMinusBlendColor => 1.0 - pick(blend_color),
        BlendFactor13::BlendAlpha => blend_color[3],
        BlendFactor13::OneMinusBlendAlpha => 1.0 - blend_color[3],
        BlendFactor13::Source1Color => pick(src1),
        BlendFactor13::OneMinusSource1Color => 1.0 - pick(src1),
        BlendFactor13::Source1Alpha => src1[3],
        BlendFactor13::OneMinusSource1Alpha => 1.0 - src1[3],
    }
}

fn apply_op13(op: BlendOp13, s: f64, d: f64) -> f64 {
    match op {
        BlendOp13::Add => s + d,
        BlendOp13::Subtract => s - d,
        BlendOp13::ReverseSubtract => d - s,
        BlendOp13::Min => s.min(d),
        BlendOp13::Max => s.max(d),
    }
}

/// Blends one fragment: `src` (fragment output), `dst`
/// (framebuffer), `src1` (dual-source second output). The
/// write mask selects which channels update; masked-out
/// channels keep the destination value. Results clamp to
/// 0..=1 as they would in a normalized attachment.
pub fn blend_pixel13(
    state: &BlendState13,
    src: [f64; 4],
    dst: [f64; 4],
    src1: [f64; 4],
) -> [f64; 4] {
    let mut out = dst;
    for ch in 0..3 {
        if state.write_mask & (1 << ch) == 0 {
            continue;
        }
        out[ch] = if state.enabled {
            let s = src[ch]
                * factor_value13(
                    state.src_rgb,
                    src,
                    dst,
                    src1,
                    state.blend_color,
                    ch,
                    false,
                );
            let d = dst[ch]
                * factor_value13(
                    state.dst_rgb,
                    src,
                    dst,
                    src1,
                    state.blend_color,
                    ch,
                    false,
                );
            apply_op13(state.rgb_op, s, d).clamp(0.0, 1.0)
        } else {
            src[ch].clamp(0.0, 1.0)
        };
    }
    if state.write_mask & 0x8 != 0 {
        out[3] = if state.enabled {
            let s = src[3]
                * factor_value13(
                    state.src_alpha,
                    src,
                    dst,
                    src1,
                    state.blend_color,
                    3,
                    true,
                );
            let d = dst[3]
                * factor_value13(
                    state.dst_alpha,
                    src,
                    dst,
                    src1,
                    state.blend_color,
                    3,
                    true,
                );
            apply_op13(state.alpha_op, s, d).clamp(0.0, 1.0)
        } else {
            src[3].clamp(0.0, 1.0)
        };
    }
    out
}

// ---------------------------------------------------------------------
// Heap placement allocation
// ---------------------------------------------------------------------

/// A placement heap: resources are allocated at explicit
/// offsets with alignment requirements, freed back to a free
/// list that coalesces. Two resources may alias the same
/// offset when their lifetimes do not overlap; the heap tracks
/// live allocations so aliasing a live range is refused.
#[derive(Debug, Clone, PartialEq)]
pub struct Heap13 {
    pub size: u64,
    /// Free ranges as (offset, size), sorted by offset.
    free: Vec<(u64, u64)>,
    /// Live allocations as (offset, size).
    live: Vec<(u64, u64)>,
}

impl Heap13 {
    pub fn new13(size: u64) -> Round13Result<Self> {
        if size == 0 {
            return Err(err_heap("heap size must be positive"));
        }
        Ok(Heap13 {
            size,
            free: vec![(0, size)],
            live: Vec::new(),
        })
    }

    fn check_align13(align: u64) -> Round13Result<()> {
        if align == 0 || !align.is_power_of_two() || align > 65536 {
            return Err(err_heap("alignment must be a power of two up to 65536"));
        }
        Ok(())
    }

    /// Allocates `size` bytes at the first offset satisfying
    /// `align`, splitting the free range. Returns the offset.
    pub fn alloc13(&mut self, size: u64, align: u64) -> Round13Result<u64> {
        if size == 0 {
            return Err(err_heap("allocation size must be positive"));
        }
        Self::check_align13(align)?;
        for i in 0..self.free.len() {
            let (off, len) = self.free[i];
            let aligned = off.div_ceil(align) * align;
            let pad = aligned - off;
            if pad + size <= len {
                let mut rest = Vec::new();
                if pad > 0 {
                    rest.push((off, pad));
                }
                let tail = len - pad - size;
                if tail > 0 {
                    rest.push((aligned + size, tail));
                }
                self.free.splice(i..=i, rest);
                self.live.push((aligned, size));
                self.live.sort();
                return Ok(aligned);
            }
        }
        Err(err_heap("no free range fits the allocation"))
    }

    /// Allocates at an exact offset (placement), refusing
    /// misalignment, out-of-bounds, and overlap with live
    /// allocations or holes outside the free list.
    pub fn alloc_at13(&mut self, offset: u64, size: u64, align: u64) -> Round13Result<()> {
        if size == 0 {
            return Err(err_heap("allocation size must be positive"));
        }
        Self::check_align13(align)?;
        if offset % align != 0 {
            return Err(err_heap("offset does not satisfy alignment"));
        }
        if offset + size > self.size {
            return Err(err_heap("allocation exceeds heap size"));
        }
        for i in 0..self.free.len() {
            let (off, len) = self.free[i];
            if offset >= off && offset + size <= off + len {
                let mut rest = Vec::new();
                if offset > off {
                    rest.push((off, offset - off));
                }
                let tail_start = offset + size;
                if tail_start < off + len {
                    rest.push((tail_start, off + len - tail_start));
                }
                self.free.splice(i..=i, rest);
                self.live.push((offset, size));
                self.live.sort();
                return Ok(());
            }
        }
        Err(err_heap("offset range is not free"))
    }

    /// Frees a live allocation, coalescing with neighbors.
    pub fn free13(&mut self, offset: u64) -> Round13Result<()> {
        let pos = self
            .live
            .iter()
            .position(|&(o, _)| o == offset)
            .ok_or_else(|| err_heap("free of unknown offset"))?;
        let (off, size) = self.live.remove(pos);
        self.free.push((off, size));
        self.free.sort();
        // Coalesce adjacent ranges.
        let mut merged: Vec<(u64, u64)> = Vec::new();
        for (o, s) in self.free.drain(..) {
            if let Some(last) = merged.last_mut() {
                if last.0 + last.1 == o {
                    last.1 += s;
                    continue;
                }
            }
            merged.push((o, s));
        }
        self.free = merged;
        Ok(())
    }

    pub fn used13(&self) -> u64 {
        self.live.iter().map(|&(_, s)| s).sum()
    }

    pub fn largest_free13(&self) -> u64 {
        self.free.iter().map(|&(_, s)| s).max().unwrap_or(0)
    }

    /// Fragmentation: 1 - largest_free / total_free. Zero
    /// when nothing is free or everything is one range.
    pub fn fragmentation13(&self) -> f64 {
        let total_free: u64 = self.free.iter().map(|&(_, s)| s).sum();
        if total_free == 0 {
            return 0.0;
        }
        1.0 - self.largest_free13() as f64 / total_free as f64
    }

    /// Whether a new allocation of `size`/`align` would fit
    /// anywhere right now.
    pub fn can_alloc13(&self, size: u64, align: u64) -> bool {
        if size == 0 || Self::check_align13(align).is_err() {
            return false;
        }
        self.free.iter().any(|&(off, len)| {
            let aligned = off.div_ceil(align) * align;
            aligned - off + size <= len
        })
    }
}

// ---------------------------------------------------------------------
// Texture view format reinterpretation
// ---------------------------------------------------------------------

/// Pixel formats with their bytes-per-pixel and family.
/// Views reinterpret texel bits, so a view format must have
/// the same bytes per pixel as the base format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat13 {
    R8Unorm,
    R8Uint,
    RG8Unorm,
    R16Float,
    R16Uint,
    RGBA8Unorm,
    RGBA8UnormSrgb,
    BGRA8Unorm,
    RGBA8Uint,
    R32Float,
    R32Uint,
    RG16Float,
    RGBA16Float,
    RGBA32Float,
    Depth32Float,
    Depth24Stencil8,
    BC1Rgba,
    BC7Rgba,
}

impl PixelFormat13 {
    pub fn bytes_per_pixel13(&self) -> u32 {
        match self {
            PixelFormat13::R8Unorm | PixelFormat13::R8Uint => 1,
            PixelFormat13::RG8Unorm
            | PixelFormat13::R16Float
            | PixelFormat13::R16Uint => 2,
            PixelFormat13::RGBA8Unorm
            | PixelFormat13::RGBA8UnormSrgb
            | PixelFormat13::BGRA8Unorm
            | PixelFormat13::RGBA8Uint
            | PixelFormat13::R32Float
            | PixelFormat13::R32Uint
            | PixelFormat13::Depth32Float
            | PixelFormat13::Depth24Stencil8 => 4,
            PixelFormat13::RG16Float => 4,
            PixelFormat13::RGBA16Float => 8,
            PixelFormat13::RGBA32Float => 16,
            PixelFormat13::BC1Rgba => 0, // block-compressed: 8 bytes per 4x4 block
            PixelFormat13::BC7Rgba => 0, // 16 bytes per 4x4 block
        }
    }

    pub fn is_depth13(&self) -> bool {
        matches!(
            self,
            PixelFormat13::Depth32Float | PixelFormat13::Depth24Stencil8
        )
    }

    pub fn is_compressed13(&self) -> bool {
        matches!(self, PixelFormat13::BC1Rgba | PixelFormat13::BC7Rgba)
    }

    pub fn block_bytes13(&self) -> u32 {
        match self {
            PixelFormat13::BC1Rgba => 8,
            PixelFormat13::BC7Rgba => 16,
            _ => 0,
        }
    }
}

/// Whether `view` may reinterpret a texture of format `base`.
/// Rules: compressed formats view only as themselves; depth
/// formats never view as color (or vice versa); otherwise the
/// bytes per pixel must match.
pub fn view_compatible13(base: PixelFormat13, view: PixelFormat13) -> bool {
    if base == view {
        return true;
    }
    if base.is_compressed13() || view.is_compressed13() {
        return false;
    }
    if base.is_depth13() != view.is_depth13() {
        return false;
    }
    base.bytes_per_pixel13() == view.bytes_per_pixel13()
}

/// A texture view over a base texture: a format, a mip level
/// range, and an array slice range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureView13 {
    pub format: PixelFormat13,
    pub base_level: u32,
    pub level_count: u32,
    pub base_slice: u32,
    pub slice_count: u32,
}

/// Validates a view against its base texture's shape.
pub fn validate_view13(
    base_format: PixelFormat13,
    base_levels: u32,
    base_slices: u32,
    view: TextureView13,
) -> Round13Result<()> {
    if !view_compatible13(base_format, view.format) {
        return Err(err_view("view format cannot reinterpret base format"));
    }
    if view.level_count == 0 || view.slice_count == 0 {
        return Err(err_view("view ranges must be non-empty"));
    }
    if view.base_level + view.level_count > base_levels {
        return Err(err_view("view level range exceeds base texture"));
    }
    if view.base_slice + view.slice_count > base_slices {
        return Err(err_view("view slice range exceeds base texture"));
    }
    Ok(())
}

/// Reinterprets one texel's bytes under a view format. Both
/// formats must be 4-byte formats (the common reinterpretation
/// case); returns the texel as RGBA floats under the view's
/// interpretation.
pub fn reinterpret_texel13(
    base: PixelFormat13,
    view: PixelFormat13,
    bytes: [u8; 4],
) -> Round13Result<[f64; 4]> {
    if !view_compatible13(base, view) {
        return Err(err_view("view format cannot reinterpret base format"));
    }
    let bits = u32::from_le_bytes(bytes);
    let out = match view {
        PixelFormat13::RGBA8Unorm | PixelFormat13::RGBA8UnormSrgb => [
            bytes[0] as f64 / 255.0,
            bytes[1] as f64 / 255.0,
            bytes[2] as f64 / 255.0,
            bytes[3] as f64 / 255.0,
        ],
        PixelFormat13::BGRA8Unorm => [
            bytes[2] as f64 / 255.0,
            bytes[1] as f64 / 255.0,
            bytes[0] as f64 / 255.0,
            bytes[3] as f64 / 255.0,
        ],
        PixelFormat13::RGBA8Uint => [
            bytes[0] as f64,
            bytes[1] as f64,
            bytes[2] as f64,
            bytes[3] as f64,
        ],
        PixelFormat13::R32Float | PixelFormat13::Depth32Float => {
            [f32::from_bits(bits) as f64, 0.0, 0.0, 1.0]
        }
        PixelFormat13::R32Uint => [bits as f64, 0.0, 0.0, 1.0],
        PixelFormat13::RG16Float => {
            let lo = u16::from_le_bytes([bytes[0], bytes[1]]);
            let hi = u16::from_le_bytes([bytes[2], bytes[3]]);
            [f16_to_f64_13(lo), f16_to_f64_13(hi), 0.0, 1.0]
        }
        PixelFormat13::Depth24Stencil8 => {
            let depth = (bits & 0x00FF_FFFF) as f64 / 16_777_215.0;
            let stencil = (bits >> 24) as f64;
            [depth, stencil, 0.0, 1.0]
        }
        _ => return Err(err_view("texel reinterpretation needs a 4-byte format")),
    };
    Ok(out)
}

/// Converts an IEEE half float to f64.
pub fn f16_to_f64_13(bits: u16) -> f64 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = ((bits >> 10) & 0x1F) as i32;
    let frac = (bits & 0x3FF) as f64;
    if exp == 0 {
        sign * (frac / 1024.0) * (2f64).powi(-14)
    } else if exp == 31 {
        if frac == 0.0 {
            sign * f64::INFINITY
        } else {
            f64::NAN
        }
    } else {
        sign * (1.0 + frac / 1024.0) * (2f64).powi(exp - 15)
    }
}

// ---------------------------------------------------------------------
// Command buffer completion handler ordering
// ---------------------------------------------------------------------

/// MTLCommandBufferStatus equivalents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CbStatus13 {
    NotEnqueued,
    Enqueued,
    Committed,
    Scheduled,
    Completed,
    Error,
}

/// A command buffer with scheduled and completion handlers.
/// Handlers fire in registration order; registering a handler
/// after its stage has passed fires it immediately (recorded
/// in the log at registration time).
#[derive(Debug, Clone, PartialEq)]
pub struct CommandBuffer13 {
    pub status: CbStatus13,
    scheduled_handlers: Vec<String>,
    completion_handlers: Vec<String>,
    /// Handler names in firing order, with the stage that
    /// fired them.
    pub log: Vec<(String, CbStatus13)>,
    pub error: Option<String>,
}

impl CommandBuffer13 {
    pub fn new13() -> Self {
        CommandBuffer13 {
            status: CbStatus13::NotEnqueued,
            scheduled_handlers: Vec::new(),
            completion_handlers: Vec::new(),
            log: Vec::new(),
            error: None,
        }
    }

    pub fn enqueue13(&mut self) -> Round13Result<()> {
        if self.status != CbStatus13::NotEnqueued {
            return Err(err_cb("enqueue after enqueue"));
        }
        self.status = CbStatus13::Enqueued;
        Ok(())
    }

    /// Commits the buffer. Committing a buffer that was never
    /// enqueued enqueues it first, as MTLCommandBuffer does.
    pub fn commit13(&mut self) -> Round13Result<()> {
        match self.status {
            CbStatus13::NotEnqueued | CbStatus13::Enqueued => {
                self.status = CbStatus13::Committed;
                Ok(())
            }
            _ => Err(err_cb("commit after commit")),
        }
    }

    pub fn add_scheduled_handler13(&mut self, name: &str) {
        if matches!(
            self.status,
            CbStatus13::Scheduled | CbStatus13::Completed | CbStatus13::Error
        ) {
            self.log.push((name.to_string(), self.status));
        } else {
            self.scheduled_handlers.push(name.to_string());
        }
    }

    pub fn add_completion_handler13(&mut self, name: &str) {
        if matches!(self.status, CbStatus13::Completed | CbStatus13::Error) {
            self.log.push((name.to_string(), self.status));
        } else {
            self.completion_handlers.push(name.to_string());
        }
    }

    /// Moves a committed buffer to Scheduled, firing scheduled
    /// handlers in registration order.
    pub fn schedule13(&mut self) -> Round13Result<()> {
        if self.status != CbStatus13::Committed {
            return Err(err_cb("schedule before commit"));
        }
        self.status = CbStatus13::Scheduled;
        for name in self.scheduled_handlers.drain(..) {
            self.log.push((name, CbStatus13::Scheduled));
        }
        Ok(())
    }

    /// Completes the buffer (successfully when `error` is
    /// None), firing completion handlers in registration order.
    /// Completion handlers fire on error too.
    pub fn complete13(&mut self, error: Option<String>) -> Round13Result<()> {
        if self.status != CbStatus13::Scheduled {
            return Err(err_cb("complete before schedule"));
        }
        self.status = if error.is_some() {
            CbStatus13::Error
        } else {
            CbStatus13::Completed
        };
        self.error = error;
        for name in self.completion_handlers.drain(..) {
            self.log.push((name, self.status));
        }
        Ok(())
    }

    /// Handler names in the order they fired.
    pub fn fired13(&self) -> Vec<&str> {
        self.log.iter().map(|(n, _)| n.as_str()).collect()
    }
}

impl Default for CommandBuffer13 {
    fn default() -> Self {
        Self::new13()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_over_blending_math() {
        let state = BlendState13::source_over13();
        let out = blend_pixel13(
            &state,
            [1.0, 0.0, 0.0, 0.5],
            [0.0, 0.0, 1.0, 1.0],
            [0.0; 4],
        );
        assert_eq!(out, [0.5, 0.0, 0.5, 1.0]);
        // Opaque source replaces.
        let out = blend_pixel13(
            &state,
            [0.2, 0.4, 0.6, 1.0],
            [0.9, 0.9, 0.9, 0.9],
            [0.0; 4],
        );
        assert_eq!(out, [0.2, 0.4, 0.6, 1.0]);
        // Transparent source keeps destination.
        let out = blend_pixel13(
            &state,
            [1.0, 1.0, 1.0, 0.0],
            [0.3, 0.3, 0.3, 0.7],
            [0.0; 4],
        );
        assert_eq!(out, [0.3, 0.3, 0.3, 0.7]);
    }

    #[test]
    fn blend_ops_clamp_and_mask() {
        let mut state = BlendState13::replace13();
        state.enabled = true;
        state.dst_rgb = BlendFactor13::One;
        state.rgb_op = BlendOp13::Subtract;
        let out = blend_pixel13(&state, [0.2, 0.2, 0.2, 1.0], [0.9, 0.9, 0.9, 1.0], [0.0; 4]);
        assert_eq!(out[0], 0.0);
        state.rgb_op = BlendOp13::ReverseSubtract;
        let out = blend_pixel13(&state, [0.2, 0.2, 0.2, 1.0], [0.9, 0.9, 0.9, 1.0], [0.0; 4]);
        assert!((out[0] - 0.7).abs() < 1e-9);
        state.rgb_op = BlendOp13::Max;
        let out = blend_pixel13(&state, [0.2, 0.8, 0.2, 1.0], [0.9, 0.1, 0.9, 1.0], [0.0; 4]);
        assert_eq!(out[..3], [0.9, 0.8, 0.9]);
        // Write mask R|B only: G and A keep destination.
        state.write_mask = 0b0101;
        state.rgb_op = BlendOp13::Add;
        let out = blend_pixel13(&state, [1.0, 1.0, 1.0, 0.0], [0.1, 0.2, 0.3, 0.4], [0.0; 4]);
        assert_eq!(out, [1.0, 0.2, 1.0, 0.4]);
    }

    #[test]
    fn blend_validation_and_replace_detection() {
        assert!(blend_is_replace13(&BlendState13::replace13()));
        assert!(!blend_is_replace13(&BlendState13::source_over13()));
        let mut state = BlendState13::replace13();
        state.enabled = true;
        assert!(blend_is_replace13(&state));
        state.write_mask = 0x7;
        assert!(!blend_is_replace13(&state));

        let mut dual = BlendState13::source_over13();
        dual.src_rgb = BlendFactor13::Source1Color;
        assert_eq!(validate_blend13(&dual, false).len(), 1);
        assert!(validate_blend13(&dual, true).is_empty());

        let mut minmax = BlendState13::source_over13();
        minmax.rgb_op = BlendOp13::Min;
        let issues = validate_blend13(&minmax, true);
        assert_eq!(issues.len(), 1);
        minmax.src_rgb = BlendFactor13::One;
        minmax.dst_rgb = BlendFactor13::One;
        assert!(validate_blend13(&minmax, true).is_empty());

        let mut bad = BlendState13::replace13();
        bad.write_mask = 0x1F;
        assert_eq!(validate_blend13(&bad, true).len(), 1);
    }

    #[test]
    fn heap_placement_and_coalescing() {
        let mut heap = Heap13::new13(4096).unwrap();
        assert_eq!(heap.alloc13(100, 256).unwrap(), 0);
        assert_eq!(heap.alloc13(100, 256).unwrap(), 256);
        assert_eq!(heap.used13(), 200);
        heap.free13(0).unwrap();
        // First fit reuses the hole at 0.
        assert_eq!(heap.alloc13(50, 16).unwrap(), 0);
        assert_eq!(heap.largest_free13(), 4096 - 356);
        heap.free13(256).unwrap();
        heap.free13(0).unwrap();
        // Everything coalesced back into one range.
        assert_eq!(heap.largest_free13(), 4096);
        assert_eq!(heap.fragmentation13(), 0.0);
        assert_eq!(heap.used13(), 0);
    }

    #[test]
    fn heap_refusals_and_fragmentation() {
        let mut heap = Heap13::new13(1024).unwrap();
        heap.alloc_at13(0, 256, 16).unwrap();
        heap.alloc_at13(512, 256, 16).unwrap();
        assert!(heap.alloc_at13(128, 256, 16).is_err()); // overlaps live
        assert!(heap.alloc_at13(300, 64, 256).is_err()); // misaligned
        assert!(heap.alloc_at13(1000, 64, 16).is_err()); // out of bounds
        assert!(heap.alloc13(0, 16).is_err());
        assert!(heap.alloc13(64, 3).is_err()); // not power of two
        assert!(heap.free13(999).is_err());
        // Free: [256,512) and [768,1024): two 256 ranges.
        assert!((heap.fragmentation13() - 0.5).abs() < 1e-9);
        assert!(heap.can_alloc13(256, 256));
        assert!(!heap.can_alloc13(512, 16));
        assert!(heap.alloc13(512, 16).is_err());
    }

    #[test]
    fn texture_view_compatibility_rules() {
        use PixelFormat13::*;
        assert!(view_compatible13(RGBA8Unorm, RGBA8UnormSrgb));
        assert!(view_compatible13(RGBA8Unorm, R32Float));
        assert!(view_compatible13(RGBA8Unorm, RG16Float));
        assert!(view_compatible13(R32Float, R32Uint));
        assert!(!view_compatible13(R8Unorm, RGBA8Unorm));
        assert!(!view_compatible13(Depth32Float, R32Float));
        assert!(!view_compatible13(R32Float, Depth32Float));
        assert!(view_compatible13(Depth32Float, Depth24Stencil8));
        assert!(!view_compatible13(BC1Rgba, BC7Rgba));
        assert!(view_compatible13(BC1Rgba, BC1Rgba));
        assert!(!view_compatible13(RGBA16Float, RGBA32Float));
    }

    #[test]
    fn texel_reinterpretation() {
        use PixelFormat13::*;
        let bytes = [255, 128, 0, 255];
        let bgra = reinterpret_texel13(RGBA8Unorm, BGRA8Unorm, bytes).unwrap();
        assert_eq!(bgra, [0.0, 128.0 / 255.0, 1.0, 1.0]);
        let uint = reinterpret_texel13(RGBA8Unorm, R32Uint, bytes).unwrap();
        assert_eq!(uint[0], u32::from_le_bytes(bytes) as f64);
        let rg = reinterpret_texel13(RGBA8Unorm, RG16Float, [0x00, 0x3C, 0x00, 0x40]).unwrap();
        assert_eq!(rg, [1.0, 2.0, 0.0, 1.0]);
        let ds = reinterpret_texel13(Depth24Stencil8, Depth24Stencil8, [0x00, 0x00, 0x80, 0x05]).unwrap();
        assert!((ds[0] - 0.5).abs() < 0.001);
        assert_eq!(ds[1], 5.0);
        assert!(reinterpret_texel13(R8Unorm, RGBA8Unorm, bytes).is_err());
        assert_eq!(f16_to_f64_13(0x3C00), 1.0);
        assert_eq!(f16_to_f64_13(0xC000), -2.0);
        assert_eq!(f16_to_f64_13(0x0000), 0.0);
    }

    #[test]
    fn view_range_validation() {
        use PixelFormat13::*;
        let view = TextureView13 {
            format: RGBA8UnormSrgb,
            base_level: 1,
            level_count: 3,
            base_slice: 0,
            slice_count: 2,
        };
        assert!(validate_view13(RGBA8Unorm, 4, 2, view).is_ok());
        assert!(validate_view13(RGBA8Unorm, 3, 2, view).is_err());
        assert!(validate_view13(RGBA8Unorm, 4, 1, view).is_err());
        let empty = TextureView13 {
            level_count: 0,
            ..view
        };
        assert!(validate_view13(RGBA8Unorm, 4, 2, empty).is_err());
        let bad_fmt = TextureView13 {
            format: R8Unorm,
            ..view
        };
        assert!(validate_view13(RGBA8Unorm, 4, 2, bad_fmt).is_err());
    }

    #[test]
    fn command_buffer_handler_ordering() {
        let mut cb = CommandBuffer13::new13();
        cb.add_scheduled_handler13("s1");
        cb.add_completion_handler13("c1");
        cb.add_scheduled_handler13("s2");
        cb.add_completion_handler13("c2");
        cb.commit13().unwrap(); // auto-enqueues
        assert_eq!(cb.status, CbStatus13::Committed);
        cb.schedule13().unwrap();
        assert_eq!(cb.fired13(), vec!["s1", "s2"]);
        cb.complete13(None).unwrap();
        assert_eq!(cb.fired13(), vec!["s1", "s2", "c1", "c2"]);
        // Late registration fires immediately.
        cb.add_completion_handler13("late");
        assert_eq!(cb.fired13(), vec!["s1", "s2", "c1", "c2", "late"]);
        cb.add_scheduled_handler13("late-s");
        assert_eq!(cb.fired13().last(), Some(&"late-s"));
    }

    #[test]
    fn command_buffer_error_and_transitions() {
        let mut cb = CommandBuffer13::new13();
        assert!(cb.schedule13().is_err());
        assert!(cb.complete13(None).is_err());
        cb.enqueue13().unwrap();
        assert!(cb.enqueue13().is_err());
        cb.commit13().unwrap();
        assert!(cb.commit13().is_err());
        cb.add_completion_handler13("done");
        cb.schedule13().unwrap();
        cb.complete13(Some("gpu timeout".to_string())).unwrap();
        assert_eq!(cb.status, CbStatus13::Error);
        assert_eq!(cb.error.as_deref(), Some("gpu timeout"));
        // Completion handlers fire on error too.
        assert_eq!(cb.fired13(), vec!["done"]);
        assert!(cb.complete13(None).is_err());
    }
}
