//! Round 11: blit copy validation, depth-stencil state
//! caching, tier-1 argument buffer encoding, and residency
//! set eviction under memory pressure.

use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round11Error {
    InvalidBlit(String),
    InvalidDepthStencil(String),
    InvalidArgumentBuffer(String),
    InvalidResidency(String),
}

impl fmt::Display for Round11Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round11Error::InvalidBlit(m) => write!(f, "invalid blit: {m}"),
            Round11Error::InvalidDepthStencil(m) => {
                write!(f, "invalid depth-stencil state: {m}")
            }
            Round11Error::InvalidArgumentBuffer(m) => {
                write!(f, "invalid argument buffer: {m}")
            }
            Round11Error::InvalidResidency(m) => write!(f, "invalid residency set: {m}"),
        }
    }
}

impl std::error::Error for Round11Error {}

pub type Round11Result<T> = Result<T, Round11Error>;

fn err_blit(msg: &str) -> Round11Error {
    Round11Error::InvalidBlit(msg.to_string())
}

fn err_ds(msg: &str) -> Round11Error {
    Round11Error::InvalidDepthStencil(msg.to_string())
}

fn err_ab(msg: &str) -> Round11Error {
    Round11Error::InvalidArgumentBuffer(msg.to_string())
}

fn err_res(msg: &str) -> Round11Error {
    Round11Error::InvalidResidency(msg.to_string())
}

// ---------------------------------------------------------------------
// Blit copy validation
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat11 {
    Rgba8Unorm,
    Bgra8Unorm,
    R16Float,
    Rgba16Float,
    R32Float,
    Depth32Float,
    Depth24Stencil8,
    Stencil8,
    Bc1,
    Bc3,
    Astc4x4,
}

impl PixelFormat11 {
    pub fn bytes_per_pixel11(&self) -> usize {
        match self {
            PixelFormat11::Rgba8Unorm | PixelFormat11::Bgra8Unorm => 4,
            PixelFormat11::R16Float => 2,
            PixelFormat11::Rgba16Float => 8,
            PixelFormat11::R32Float => 4,
            PixelFormat11::Depth32Float => 4,
            PixelFormat11::Depth24Stencil8 => 4,
            PixelFormat11::Stencil8 => 1,
            // Block formats: bytes per texel is fractional;
            // block math uses block_bytes11 instead.
            PixelFormat11::Bc1 => 0,
            PixelFormat11::Bc3 | PixelFormat11::Astc4x4 => 0,
        }
    }

    pub fn is_block_compressed11(&self) -> bool {
        matches!(self, PixelFormat11::Bc1 | PixelFormat11::Bc3 | PixelFormat11::Astc4x4)
    }

    pub fn block_bytes11(&self) -> usize {
        match self {
            PixelFormat11::Bc1 => 8,
            PixelFormat11::Bc3 | PixelFormat11::Astc4x4 => 16,
            _ => 0,
        }
    }

    pub fn is_depth11(&self) -> bool {
        matches!(self, PixelFormat11::Depth32Float | PixelFormat11::Depth24Stencil8)
    }

    pub fn is_stencil11(&self) -> bool {
        matches!(self, PixelFormat11::Depth24Stencil8 | PixelFormat11::Stencil8)
    }

    /// Formats a blit may copy between without conversion:
    /// identical formats, plus the RGBA8/BGRA8 pair (same
    /// layout, channel order is the caller's concern in a
    /// raw copy).
    pub fn blit_compatible11(&self, other: &PixelFormat11) -> bool {
        if self == other {
            return true;
        }
        matches!(
            (self, other),
            (PixelFormat11::Rgba8Unorm, PixelFormat11::Bgra8Unorm)
                | (PixelFormat11::Bgra8Unorm, PixelFormat11::Rgba8Unorm)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextureDesc11 {
    pub format: PixelFormat11,
    pub width: u32,
    pub height: u32,
    pub mip_levels: u32,
    pub sample_count: u32,
}

impl TextureDesc11 {
    pub fn mip_dims11(&self, level: u32) -> (u32, u32) {
        (
            (self.width >> level).max(1),
            (self.height >> level).max(1),
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BlitPlan11 {
    pub bytes: usize,
    pub rows: usize,
}

/// Validate a buffer-to-buffer copy: both ranges in bounds,
/// offsets and size 4-byte aligned (Metal blit requirement
/// for buffer copies).
pub fn plan_buffer_copy11(
    src_len: usize,
    dst_len: usize,
    src_offset: usize,
    dst_offset: usize,
    size: usize,
) -> Round11Result<BlitPlan11> {
    if size == 0 {
        return Err(err_blit("copy size is zero"));
    }
    if src_offset % 4 != 0 || dst_offset % 4 != 0 || size % 4 != 0 {
        return Err(err_blit("buffer copy offsets and size must be 4-byte aligned"));
    }
    if src_offset + size > src_len {
        return Err(err_blit("source range past end of buffer"));
    }
    if dst_offset + size > dst_len {
        return Err(err_blit("destination range past end of buffer"));
    }
    Ok(BlitPlan11 { bytes: size, rows: 1 })
}

/// Validate a texture-to-texture copy of one region at one
/// mip level. Multisample sources must resolve, not blit;
/// depth and stencil textures copy only to matching kinds.
pub fn plan_texture_copy11(
    src: &TextureDesc11,
    dst: &TextureDesc11,
    src_level: u32,
    dst_level: u32,
    origin: (u32, u32),
    size: (u32, u32),
) -> Round11Result<BlitPlan11> {
    if src_level >= src.mip_levels || dst_level >= dst.mip_levels {
        return Err(err_blit("mip level past the texture's level count"));
    }
    if src.sample_count > 1 {
        return Err(err_blit("multisample source needs a resolve, not a blit copy"));
    }
    if dst.sample_count > 1 {
        return Err(err_blit("cannot blit into a multisample texture"));
    }
    if !src.format.blit_compatible11(&dst.format) {
        return Err(err_blit("pixel formats are not blit compatible"));
    }
    if src.format.is_depth11() != dst.format.is_depth11()
        || src.format.is_stencil11() != dst.format.is_stencil11()
    {
        return Err(err_blit("depth/stencil kinds do not match"));
    }
    let (sw, sh) = src.mip_dims11(src_level);
    let (dw, dh) = dst.mip_dims11(dst_level);
    if origin.0 + size.0 > sw || origin.1 + size.1 > sh {
        return Err(err_blit("source region past the mip level bounds"));
    }
    if size.0 > dw || size.1 > dh {
        return Err(err_blit("copy size past the destination mip level bounds"));
    }
    if size.0 == 0 || size.1 == 0 {
        return Err(err_blit("copy size is zero"));
    }
    let bytes = if src.format.is_block_compressed11() {
        let blocks_x = (size.0 as usize).div_ceil(4);
        let blocks_y = (size.1 as usize).div_ceil(4);
        blocks_x * blocks_y * src.format.block_bytes11()
    } else {
        size.0 as usize * size.1 as usize * src.format.bytes_per_pixel11()
    };
    Ok(BlitPlan11 { bytes, rows: size.1 as usize })
}

/// Validate a buffer-to-texture upload: bytesPerRow must
/// cover a full row (block rows for compressed formats),
/// the image must fit the buffer, and the region must sit
/// inside the mip level.
pub fn plan_buffer_to_texture11(
    buffer_len: usize,
    buffer_offset: usize,
    bytes_per_row: usize,
    dst: &TextureDesc11,
    level: u32,
    size: (u32, u32),
) -> Round11Result<BlitPlan11> {
    if level >= dst.mip_levels {
        return Err(err_blit("mip level past the texture's level count"));
    }
    if dst.sample_count > 1 {
        return Err(err_blit("cannot upload into a multisample texture"));
    }
    let (dw, dh) = dst.mip_dims11(level);
    if size.0 > dw || size.1 > dh || size.0 == 0 || size.1 == 0 {
        return Err(err_blit("upload size past the mip level bounds"));
    }
    let (min_row, rows) = if dst.format.is_block_compressed11() {
        (
            (size.0 as usize).div_ceil(4) * dst.format.block_bytes11(),
            (size.1 as usize).div_ceil(4),
        )
    } else {
        (size.0 as usize * dst.format.bytes_per_pixel11(), size.1 as usize)
    };
    if bytes_per_row < min_row {
        return Err(err_blit("bytesPerRow smaller than one row of texels"));
    }
    let needed = bytes_per_row * (rows - 1) + min_row;
    if buffer_offset + needed > buffer_len {
        return Err(err_blit("image data past end of buffer"));
    }
    Ok(BlitPlan11 { bytes: needed, rows })
}

/// Validate a buffer fill: range in bounds and 4-byte
/// aligned (fillBuffer writes a byte value but Metal still
/// requires aligned ranges on the blit path modeled here).
pub fn plan_buffer_fill11(
    buffer_len: usize,
    offset: usize,
    size: usize,
) -> Round11Result<BlitPlan11> {
    if size == 0 {
        return Err(err_blit("fill size is zero"));
    }
    if offset % 4 != 0 || size % 4 != 0 {
        return Err(err_blit("fill range must be 4-byte aligned"));
    }
    if offset + size > buffer_len {
        return Err(err_blit("fill range past end of buffer"));
    }
    Ok(BlitPlan11 { bytes: size, rows: 1 })
}

// ---------------------------------------------------------------------
// Depth-stencil state caching
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompareFunc11 {
    Never,
    Less,
    Equal,
    LessEqual,
    Greater,
    NotEqual,
    GreaterEqual,
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StencilOp11 {
    Keep,
    Zero,
    Replace,
    IncrementClamp,
    DecrementClamp,
    Invert,
    IncrementWrap,
    DecrementWrap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StencilFace11 {
    pub compare: CompareFunc11,
    pub fail: StencilOp11,
    pub depth_fail: StencilOp11,
    pub pass: StencilOp11,
    pub read_mask: u8,
    pub write_mask: u8,
}

impl StencilFace11 {
    pub fn disabled11() -> Self {
        StencilFace11 {
            compare: CompareFunc11::Always,
            fail: StencilOp11::Keep,
            depth_fail: StencilOp11::Keep,
            pass: StencilOp11::Keep,
            read_mask: 0xFF,
            write_mask: 0xFF,
        }
    }

    fn is_noop11(&self) -> bool {
        self.compare == CompareFunc11::Always
            && self.fail == StencilOp11::Keep
            && self.depth_fail == StencilOp11::Keep
            && self.pass == StencilOp11::Keep
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DepthStencilDesc11 {
    pub depth_compare: CompareFunc11,
    pub depth_write: bool,
    pub front: StencilFace11,
    pub back: StencilFace11,
}

/// Validate a descriptor against the attachment formats it
/// will run with: stencil operations need a stencil
/// attachment, depth tests need a depth attachment, and a
/// fully no-op state is flagged so callers can skip the
/// pipeline bind.
pub fn validate_depth_stencil11(
    desc: &DepthStencilDesc11,
    has_depth: bool,
    has_stencil: bool,
) -> Round11Result<bool> {
    let stencil_active = !desc.front.is_noop11() || !desc.back.is_noop11();
    if stencil_active && !has_stencil {
        return Err(err_ds("stencil operations without a stencil attachment"));
    }
    let depth_active = desc.depth_compare != CompareFunc11::Always || desc.depth_write;
    if depth_active && !has_depth {
        return Err(err_ds("depth test or write without a depth attachment"));
    }
    Ok(!depth_active && !stencil_active)
}

/// An LRU cache of compiled depth-stencil states keyed by
/// descriptor. Ids are stable while an entry lives; an
/// evicted descriptor compiles again under a fresh id.
#[derive(Debug)]
pub struct DepthStencilCache11 {
    capacity: usize,
    next_id: u64,
    entries: HashMap<DepthStencilDesc11, (u64, u64)>,
    tick: u64,
    pub hits: usize,
    pub misses: usize,
    pub evictions: usize,
}

impl DepthStencilCache11 {
    pub fn new11(capacity: usize) -> Round11Result<Self> {
        if capacity == 0 {
            return Err(err_ds("cache capacity is zero"));
        }
        Ok(DepthStencilCache11 {
            capacity,
            next_id: 1,
            entries: HashMap::new(),
            tick: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
        })
    }

    pub fn get_or_create11(&mut self, desc: &DepthStencilDesc11) -> u64 {
        self.tick += 1;
        if let Some((id, used)) = self.entries.get_mut(desc) {
            *used = self.tick;
            self.hits += 1;
            return *id;
        }
        self.misses += 1;
        if self.entries.len() >= self.capacity {
            let victim = self
                .entries
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(k, _)| *k);
            if let Some(v) = victim {
                self.entries.remove(&v);
                self.evictions += 1;
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        self.entries.insert(*desc, (id, self.tick));
        id
    }

    pub fn len11(&self) -> usize {
        self.entries.len()
    }
}

// ---------------------------------------------------------------------
// Tier-1 argument buffer encoding
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArgKind11 {
    Buffer,
    Texture,
    Sampler,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArgSlot11 {
    pub index: u32,
    pub kind: ArgKind11,
    pub required: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgBinding11 {
    Buffer { address: u64, length: u32, offset: u32 },
    Texture { handle: u64 },
    Sampler { handle: u64 },
}

impl ArgBinding11 {
    fn kind11(&self) -> ArgKind11 {
        match self {
            ArgBinding11::Buffer { .. } => ArgKind11::Buffer,
            ArgBinding11::Texture { .. } => ArgKind11::Texture,
            ArgBinding11::Sampler { .. } => ArgKind11::Sampler,
        }
    }
}

/// Tier-1 limits: at most 31 buffer slots and 128 total
/// resource slots in this model.
pub const TIER1_MAX_BUFFERS11: usize = 31;
pub const TIER1_MAX_RESOURCES11: usize = 128;

fn slot_size11(kind: ArgKind11) -> usize {
    match kind {
        // address u64 + length u32 + offset u32
        ArgKind11::Buffer => 16,
        ArgKind11::Texture | ArgKind11::Sampler => 8,
    }
}

/// Byte offset of every slot in a layout, in layout order.
/// Slots pack in index order, each aligned to 8 bytes.
pub fn argument_buffer_layout11(slots: &[ArgSlot11]) -> Round11Result<Vec<(u32, usize)>> {
    if slots.len() > TIER1_MAX_RESOURCES11 {
        return Err(err_ab("layout past the tier-1 resource limit"));
    }
    let buffers = slots.iter().filter(|s| s.kind == ArgKind11::Buffer).count();
    if buffers > TIER1_MAX_BUFFERS11 {
        return Err(err_ab("layout past the tier-1 buffer limit"));
    }
    let mut seen = std::collections::HashSet::new();
    for s in slots {
        if !seen.insert((s.index, s.kind)) {
            return Err(err_ab("duplicate argument slot"));
        }
    }
    let mut ordered: Vec<&ArgSlot11> = slots.iter().collect();
    ordered.sort_by_key(|s| s.index);
    let mut out = Vec::with_capacity(ordered.len());
    let mut offset = 0usize;
    for s in ordered {
        offset = offset.div_ceil(8) * 8;
        out.push((s.index, offset));
        offset += slot_size11(s.kind);
    }
    Ok(out)
}

pub fn argument_buffer_size11(slots: &[ArgSlot11]) -> Round11Result<usize> {
    let layout = argument_buffer_layout11(slots)?;
    let mut size = 0usize;
    for (index, offset) in &layout {
        let slot = slots.iter().find(|s| s.index == *index).unwrap();
        size = size.max(offset + slot_size11(slot.kind));
    }
    Ok(size.div_ceil(8) * 8)
}

/// Encode bindings into an argument buffer image. Required
/// slots must be bound, bindings must match slot kinds, and
/// buffer bindings need a nonzero address with the offset
/// inside the length.
pub fn encode_argument_buffer11(
    slots: &[ArgSlot11],
    bindings: &[(u32, ArgBinding11)],
) -> Round11Result<Vec<u8>> {
    let layout = argument_buffer_layout11(slots)?;
    let size = argument_buffer_size11(slots)?;
    let offsets: HashMap<u32, usize> = layout.into_iter().collect();
    let mut image = vec![0u8; size];
    let mut bound: std::collections::HashSet<u32> = std::collections::HashSet::new();
    for (index, binding) in bindings {
        let slot = slots
            .iter()
            .find(|s| s.index == *index)
            .ok_or_else(|| err_ab("binding for an unknown slot"))?;
        if slot.kind != binding.kind11() {
            return Err(err_ab("binding kind does not match the slot"));
        }
        if !bound.insert(*index) {
            return Err(err_ab("slot bound twice"));
        }
        let at = offsets[index];
        match binding {
            ArgBinding11::Buffer { address, length, offset } => {
                if *address == 0 {
                    return Err(err_ab("buffer binding with a null address"));
                }
                if offset >= length && *length > 0 {
                    return Err(err_ab("buffer offset past the bound length"));
                }
                image[at..at + 8].copy_from_slice(&address.to_le_bytes());
                image[at + 8..at + 12].copy_from_slice(&length.to_le_bytes());
                image[at + 12..at + 16].copy_from_slice(&offset.to_le_bytes());
            }
            ArgBinding11::Texture { handle } | ArgBinding11::Sampler { handle } => {
                if *handle == 0 {
                    return Err(err_ab("resource binding with a null handle"));
                }
                image[at..at + 8].copy_from_slice(&handle.to_le_bytes());
            }
        }
    }
    for slot in slots {
        if slot.required && !bound.contains(&slot.index) {
            return Err(err_ab("required argument slot is unbound"));
        }
    }
    Ok(image)
}

/// Read one binding back out of an encoded image.
pub fn decode_argument_buffer11(
    slots: &[ArgSlot11],
    image: &[u8],
    index: u32,
) -> Round11Result<Option<ArgBinding11>> {
    let layout = argument_buffer_layout11(slots)?;
    let slot = slots
        .iter()
        .find(|s| s.index == index)
        .ok_or_else(|| err_ab("decode for an unknown slot"))?;
    let at = layout
        .iter()
        .find(|(i, _)| *i == index)
        .map(|(_, o)| *o)
        .unwrap();
    if at + slot_size11(slot.kind) > image.len() {
        return Err(err_ab("image too small for the layout"));
    }
    Ok(match slot.kind {
        ArgKind11::Buffer => {
            let address = u64::from_le_bytes(image[at..at + 8].try_into().unwrap());
            if address == 0 {
                None
            } else {
                Some(ArgBinding11::Buffer {
                    address,
                    length: u32::from_le_bytes(image[at + 8..at + 12].try_into().unwrap()),
                    offset: u32::from_le_bytes(image[at + 12..at + 16].try_into().unwrap()),
                })
            }
        }
        ArgKind11::Texture => {
            let handle = u64::from_le_bytes(image[at..at + 8].try_into().unwrap());
            if handle == 0 {
                None
            } else {
                Some(ArgBinding11::Texture { handle })
            }
        }
        ArgKind11::Sampler => {
            let handle = u64::from_le_bytes(image[at..at + 8].try_into().unwrap());
            if handle == 0 {
                None
            } else {
                Some(ArgBinding11::Sampler { handle })
            }
        }
    })
}

// ---------------------------------------------------------------------
// Residency set eviction
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PressureLevel11 {
    Normal,
    Warning,
    Critical,
}

impl PressureLevel11 {
    /// Fraction of the set's byte budget that may stay
    /// resident at this pressure level.
    pub fn budget_fraction11(&self) -> f64 {
        match self {
            PressureLevel11::Normal => 1.0,
            PressureLevel11::Warning => 0.6,
            PressureLevel11::Critical => 0.25,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct ResidentAlloc11 {
    id: u64,
    bytes: usize,
    priority: u8,
    pinned: bool,
    last_used: u64,
    resident: bool,
}

/// A residency set over a byte budget. Eviction takes the
/// lowest priority first, then least recently used, and
/// never touches pinned allocations; if pinned bytes alone
/// exceed the budget the shortfall is reported.
#[derive(Debug)]
pub struct ResidencySet11 {
    budget: usize,
    allocs: Vec<ResidentAlloc11>,
    tick: u64,
    pub evictions: usize,
}

impl ResidencySet11 {
    pub fn new11(budget: usize) -> Round11Result<Self> {
        if budget == 0 {
            return Err(err_res("residency budget is zero"));
        }
        Ok(ResidencySet11 { budget, allocs: Vec::new(), tick: 0, evictions: 0 })
    }

    pub fn add11(&mut self, id: u64, bytes: usize, priority: u8, pinned: bool) -> Round11Result<()> {
        if bytes == 0 {
            return Err(err_res("allocation of zero bytes"));
        }
        if self.allocs.iter().any(|a| a.id == id) {
            return Err(err_res("duplicate allocation id"));
        }
        self.tick += 1;
        self.allocs.push(ResidentAlloc11 {
            id,
            bytes,
            priority,
            pinned,
            last_used: self.tick,
            resident: true,
        });
        Ok(())
    }

    pub fn touch11(&mut self, id: u64) -> Round11Result<()> {
        self.tick += 1;
        let tick = self.tick;
        let alloc = self
            .allocs
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or_else(|| err_res("touch of an unknown allocation"))?;
        alloc.last_used = tick;
        alloc.resident = true;
        Ok(())
    }

    pub fn resident_bytes11(&self) -> usize {
        self.allocs.iter().filter(|a| a.resident).map(|a| a.bytes).sum()
    }

    pub fn is_resident11(&self, id: u64) -> bool {
        self.allocs.iter().any(|a| a.id == id && a.resident)
    }

    /// Evict until resident bytes fit the budget scaled by
    /// the pressure level. Returns evicted ids in eviction
    /// order and the remaining overage (nonzero only when
    /// pinned allocations alone exceed the target).
    pub fn evict_to_budget11(&mut self, pressure: PressureLevel11) -> (Vec<u64>, usize) {
        let target = (self.budget as f64 * pressure.budget_fraction11()) as usize;
        let mut evicted = Vec::new();
        loop {
            if self.resident_bytes11() <= target {
                break;
            }
            let victim = self
                .allocs
                .iter()
                .filter(|a| a.resident && !a.pinned)
                .min_by_key(|a| (a.priority, a.last_used))
                .map(|a| a.id);
            match victim {
                Some(id) => {
                    let alloc = self.allocs.iter_mut().find(|a| a.id == id).unwrap();
                    alloc.resident = false;
                    self.evictions += 1;
                    evicted.push(id);
                }
                None => break,
            }
        }
        let overage = self.resident_bytes11().saturating_sub(target);
        (evicted, overage)
    }

    /// Make an evicted allocation resident again, evicting
    /// others under Normal pressure if the budget demands.
    pub fn make_resident11(&mut self, id: u64) -> Round11Result<Vec<u64>> {
        self.touch11(id)?;
        let (evicted, _) = self.evict_to_budget11(PressureLevel11::Normal);
        Ok(evicted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_copy_validation() {
        assert_eq!(plan_buffer_copy11(1024, 1024, 0, 0, 256).unwrap().bytes, 256);
        assert!(plan_buffer_copy11(1024, 1024, 2, 0, 256).is_err());
        assert!(plan_buffer_copy11(1024, 1024, 0, 0, 0).is_err());
        assert!(plan_buffer_copy11(1024, 1024, 900, 0, 256).is_err());
        assert!(plan_buffer_copy11(1024, 1024, 0, 900, 256).is_err());
        assert_eq!(plan_buffer_fill11(512, 128, 64).unwrap().bytes, 64);
        assert!(plan_buffer_fill11(512, 500, 64).is_err());
    }

    fn tex11(format: PixelFormat11, w: u32, h: u32) -> TextureDesc11 {
        TextureDesc11 { format, width: w, height: h, mip_levels: 4, sample_count: 1 }
    }

    #[test]
    fn texture_copy_validation() {
        let src = tex11(PixelFormat11::Rgba8Unorm, 256, 256);
        let dst = tex11(PixelFormat11::Bgra8Unorm, 256, 256);
        let plan = plan_texture_copy11(&src, &dst, 0, 0, (0, 0), (64, 32)).unwrap();
        assert_eq!(plan.bytes, 64 * 32 * 4);
        assert_eq!(plan.rows, 32);
        // Past the mip bounds.
        assert!(plan_texture_copy11(&src, &dst, 0, 0, (200, 0), (64, 32)).is_err());
        // Level past the count.
        assert!(plan_texture_copy11(&src, &dst, 4, 0, (0, 0), (8, 8)).is_err());
        // Multisample source.
        let mut msaa = src;
        msaa.sample_count = 4;
        assert!(plan_texture_copy11(&msaa, &dst, 0, 0, (0, 0), (8, 8)).is_err());
        // Depth into color.
        let depth = tex11(PixelFormat11::Depth32Float, 256, 256);
        assert!(plan_texture_copy11(&depth, &dst, 0, 0, (0, 0), (8, 8)).is_err());
        // Block-compressed byte count.
        let bc = tex11(PixelFormat11::Bc3, 64, 64);
        let plan = plan_texture_copy11(&bc, &bc, 0, 0, (0, 0), (10, 6)).unwrap();
        assert_eq!(plan.bytes, 3 * 2 * 16);
    }

    #[test]
    fn buffer_to_texture_validation() {
        let dst = tex11(PixelFormat11::Rgba8Unorm, 64, 64);
        let plan = plan_buffer_to_texture11(64 * 64 * 4, 0, 256, &dst, 0, (64, 64)).unwrap();
        assert_eq!(plan.bytes, 64 * 64 * 4);
        // Row pitch too small.
        assert!(plan_buffer_to_texture11(1 << 20, 0, 128, &dst, 0, (64, 64)).is_err());
        // Padded rows fit a bigger buffer.
        let padded = plan_buffer_to_texture11(512 * 64, 0, 512, &dst, 0, (64, 64)).unwrap();
        assert_eq!(padded.bytes, 512 * 63 + 256);
        // Buffer too small for the image.
        assert!(plan_buffer_to_texture11(1024, 0, 256, &dst, 0, (64, 64)).is_err());
    }

    fn desc11(compare: CompareFunc11, write: bool) -> DepthStencilDesc11 {
        DepthStencilDesc11 {
            depth_compare: compare,
            depth_write: write,
            front: StencilFace11::disabled11(),
            back: StencilFace11::disabled11(),
        }
    }

    #[test]
    fn depth_stencil_validation() {
        let noop = desc11(CompareFunc11::Always, false);
        assert!(validate_depth_stencil11(&noop, false, false).unwrap());
        let depth = desc11(CompareFunc11::Less, true);
        assert!(!validate_depth_stencil11(&depth, true, false).unwrap());
        assert!(validate_depth_stencil11(&depth, false, false).is_err());
        let mut stencil = noop;
        stencil.front.pass = StencilOp11::Replace;
        assert!(validate_depth_stencil11(&stencil, false, false).is_err());
        assert!(!validate_depth_stencil11(&stencil, false, true).unwrap());
    }

    #[test]
    fn depth_stencil_cache_lru() {
        let mut cache = DepthStencilCache11::new11(2).unwrap();
        let a = desc11(CompareFunc11::Less, true);
        let b = desc11(CompareFunc11::LessEqual, true);
        let c = desc11(CompareFunc11::Greater, false);
        let id_a = cache.get_or_create11(&a);
        let id_b = cache.get_or_create11(&b);
        assert_ne!(id_a, id_b);
        // Touch a so b is the LRU victim.
        assert_eq!(cache.get_or_create11(&a), id_a);
        let id_c = cache.get_or_create11(&c);
        assert_eq!(cache.evictions, 1);
        assert_eq!(cache.len11(), 2);
        // b compiles again under a fresh id.
        let id_b2 = cache.get_or_create11(&b);
        assert_ne!(id_b2, id_b);
        assert_ne!(id_b2, id_c);
        assert_eq!(cache.hits, 1);
        assert_eq!(cache.misses, 4);
    }

    fn slots11() -> Vec<ArgSlot11> {
        vec![
            ArgSlot11 { index: 0, kind: ArgKind11::Buffer, required: true },
            ArgSlot11 { index: 1, kind: ArgKind11::Texture, required: true },
            ArgSlot11 { index: 2, kind: ArgKind11::Sampler, required: false },
            ArgSlot11 { index: 3, kind: ArgKind11::Buffer, required: false },
        ]
    }

    #[test]
    fn argument_buffer_round_trip() {
        let slots = slots11();
        assert_eq!(argument_buffer_size11(&slots).unwrap(), 48);
        let image = encode_argument_buffer11(
            &slots,
            &[
                (0, ArgBinding11::Buffer { address: 0x1000, length: 256, offset: 16 }),
                (1, ArgBinding11::Texture { handle: 42 }),
            ],
        )
        .unwrap();
        assert_eq!(image.len(), 48);
        assert_eq!(
            decode_argument_buffer11(&slots, &image, 0).unwrap(),
            Some(ArgBinding11::Buffer { address: 0x1000, length: 256, offset: 16 })
        );
        assert_eq!(
            decode_argument_buffer11(&slots, &image, 1).unwrap(),
            Some(ArgBinding11::Texture { handle: 42 })
        );
        assert_eq!(decode_argument_buffer11(&slots, &image, 2).unwrap(), None);
        // Layout offsets: buffer 0 at 0 (16 bytes), texture at
        // 16, sampler at 24, buffer 3 at 32.
        let layout = argument_buffer_layout11(&slots).unwrap();
        assert_eq!(layout, vec![(0, 0), (1, 16), (2, 24), (3, 32)]);
    }

    #[test]
    fn argument_buffer_refusals() {
        let slots = slots11();
        // Missing required texture.
        assert!(encode_argument_buffer11(
            &slots,
            &[(0, ArgBinding11::Buffer { address: 1, length: 8, offset: 0 })],
        )
        .is_err());
        // Kind mismatch.
        assert!(encode_argument_buffer11(
            &slots,
            &[(0, ArgBinding11::Texture { handle: 1 }), (1, ArgBinding11::Texture { handle: 2 })],
        )
        .is_err());
        // Null address and offset past length.
        assert!(encode_argument_buffer11(
            &slots,
            &[
                (0, ArgBinding11::Buffer { address: 0, length: 8, offset: 0 }),
                (1, ArgBinding11::Texture { handle: 2 }),
            ],
        )
        .is_err());
        assert!(encode_argument_buffer11(
            &slots,
            &[
                (0, ArgBinding11::Buffer { address: 1, length: 8, offset: 8 }),
                (1, ArgBinding11::Texture { handle: 2 }),
            ],
        )
        .is_err());
        // Tier-1 buffer limit.
        let many: Vec<ArgSlot11> = (0..32)
            .map(|i| ArgSlot11 { index: i, kind: ArgKind11::Buffer, required: false })
            .collect();
        assert!(argument_buffer_layout11(&many).is_err());
    }

    #[test]
    fn residency_eviction_order() {
        let mut set = ResidencySet11::new11(1000).unwrap();
        set.add11(1, 400, 5, false).unwrap();
        set.add11(2, 400, 1, false).unwrap();
        set.add11(3, 400, 5, false).unwrap();
        // Warning: target 600. Lowest priority (id 2) goes
        // first, then the older of the priority-5 pair (id 1).
        let (evicted, overage) = set.evict_to_budget11(PressureLevel11::Warning);
        assert_eq!(evicted, vec![2, 1]);
        assert_eq!(overage, 0);
        assert!(set.is_resident11(3));
        assert_eq!(set.resident_bytes11(), 400);
        // Touch id 1 back in; Normal target 1000 fits 800.
        let back = set.make_resident11(1).unwrap();
        assert!(back.is_empty());
        assert_eq!(set.resident_bytes11(), 800);
        // Critical: target 250. Id 3 is older than id 1 now.
        let (evicted, _) = set.evict_to_budget11(PressureLevel11::Critical);
        assert_eq!(evicted, vec![3, 1]);
        assert_eq!(set.resident_bytes11(), 0);
    }

    #[test]
    fn residency_pinned_overage() {
        let mut set = ResidencySet11::new11(1000).unwrap();
        set.add11(1, 800, 0, true).unwrap();
        set.add11(2, 400, 0, false).unwrap();
        let (evicted, overage) = set.evict_to_budget11(PressureLevel11::Critical);
        assert_eq!(evicted, vec![2]);
        // Pinned 800 alone exceeds the 250 target.
        assert_eq!(overage, 550);
        assert!(set.is_resident11(1));
        assert!(set.add11(1, 10, 0, false).is_err());
        assert!(set.touch11(99).is_err());
    }
}
