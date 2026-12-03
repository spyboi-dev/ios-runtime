//! Round 9: texture swizzles, pipeline-library function
//! stitching, sparse texture page mapping, and indirect
//! command buffer compaction.

use std::collections::BTreeMap;
use std::fmt;

use crate::round7::{IndirectBindings7, IndirectCommandBuffer7, IndirectStats7};

#[derive(Debug, Clone, PartialEq)]
pub enum Round9Error {
    InvalidSwizzle(String),
    InvalidStitching(String),
    InvalidSparse(String),
    InvalidBuffer(String),
}

impl fmt::Display for Round9Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round9Error::InvalidSwizzle(m) => write!(f, "invalid swizzle: {m}"),
            Round9Error::InvalidStitching(m) => write!(f, "invalid stitching: {m}"),
            Round9Error::InvalidSparse(m) => write!(f, "invalid sparse texture: {m}"),
            Round9Error::InvalidBuffer(m) => write!(f, "invalid buffer: {m}"),
        }
    }
}

impl std::error::Error for Round9Error {}

pub type Round9Result<T> = Result<T, Round9Error>;

// ----------------------------------------------------------------
// MTLTextureSwizzleChannels
// ----------------------------------------------------------------

/// One output channel of a texture swizzle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwizzleChannel9 {
    Zero,
    One,
    Red,
    Green,
    Blue,
    Alpha,
}

impl SwizzleChannel9 {
    fn pick(&self, texel: [f32; 4]) -> f32 {
        match self {
            SwizzleChannel9::Zero => 0.0,
            SwizzleChannel9::One => 1.0,
            SwizzleChannel9::Red => texel[0],
            SwizzleChannel9::Green => texel[1],
            SwizzleChannel9::Blue => texel[2],
            SwizzleChannel9::Alpha => texel[3],
        }
    }

    /// The channel this channel reads after `inner` has
    /// been applied: composing swizzles.
    fn through(&self, inner: &TextureSwizzle9) -> SwizzleChannel9 {
        match self {
            SwizzleChannel9::Zero => SwizzleChannel9::Zero,
            SwizzleChannel9::One => SwizzleChannel9::One,
            SwizzleChannel9::Red => inner.red,
            SwizzleChannel9::Green => inner.green,
            SwizzleChannel9::Blue => inner.blue,
            SwizzleChannel9::Alpha => inner.alpha,
        }
    }
}

/// A texture swizzle: which source each output channel
/// reads. The default swizzle is identity (RGBA).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureSwizzle9 {
    pub red: SwizzleChannel9,
    pub green: SwizzleChannel9,
    pub blue: SwizzleChannel9,
    pub alpha: SwizzleChannel9,
}

impl Default for TextureSwizzle9 {
    fn default() -> Self {
        TextureSwizzle9 {
            red: SwizzleChannel9::Red,
            green: SwizzleChannel9::Green,
            blue: SwizzleChannel9::Blue,
            alpha: SwizzleChannel9::Alpha,
        }
    }
}

impl TextureSwizzle9 {
    pub fn new(
        red: SwizzleChannel9,
        green: SwizzleChannel9,
        blue: SwizzleChannel9,
        alpha: SwizzleChannel9,
    ) -> Self {
        TextureSwizzle9 {
            red,
            green,
            blue,
            alpha,
        }
    }

    pub fn is_identity(&self) -> bool {
        *self == TextureSwizzle9::default()
    }

    /// Apply the swizzle to one texel.
    pub fn apply9(&self, texel: [f32; 4]) -> [f32; 4] {
        [
            self.red.pick(texel),
            self.green.pick(texel),
            self.blue.pick(texel),
            self.alpha.pick(texel),
        ]
    }

    /// Compose: the result applies `inner` first, then
    /// `self`. Zero and One channels pass through.
    pub fn compose9(&self, inner: &TextureSwizzle9) -> TextureSwizzle9 {
        TextureSwizzle9 {
            red: self.red.through(inner),
            green: self.green.through(inner),
            blue: self.blue.through(inner),
            alpha: self.alpha.through(inner),
        }
    }

    /// Pack into 3 bits per channel (Zero=0, One=1, Red=2,
    /// Green=3, Blue=4, Alpha=5), red in the low bits.
    pub fn pack9(&self) -> u16 {
        fn bits(channel: SwizzleChannel9) -> u16 {
            match channel {
                SwizzleChannel9::Zero => 0,
                SwizzleChannel9::One => 1,
                SwizzleChannel9::Red => 2,
                SwizzleChannel9::Green => 3,
                SwizzleChannel9::Blue => 4,
                SwizzleChannel9::Alpha => 5,
            }
        }
        bits(self.red) | bits(self.green) << 3 | bits(self.blue) << 6 | bits(self.alpha) << 9
    }

    pub fn unpack9(packed: u16) -> Round9Result<TextureSwizzle9> {
        fn channel(bits: u16) -> Round9Result<SwizzleChannel9> {
            match bits {
                0 => Ok(SwizzleChannel9::Zero),
                1 => Ok(SwizzleChannel9::One),
                2 => Ok(SwizzleChannel9::Red),
                3 => Ok(SwizzleChannel9::Green),
                4 => Ok(SwizzleChannel9::Blue),
                5 => Ok(SwizzleChannel9::Alpha),
                other => Err(Round9Error::InvalidSwizzle(format!(
                    "channel code {other} is not defined"
                ))),
            }
        }
        Ok(TextureSwizzle9 {
            red: channel(packed & 0b111)?,
            green: channel((packed >> 3) & 0b111)?,
            blue: channel((packed >> 6) & 0b111)?,
            alpha: channel((packed >> 9) & 0b111)?,
        })
    }
}

/// Texture formats a swizzle can be validated against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwizzleFormat9 {
    /// One channel stored (R8, R16F, ...). Green, blue, and
    /// alpha read as 0, 0, 1 in a shader.
    SingleChannel,
    /// Two channels stored (RG).
    TwoChannel,
    /// Four channels stored (RGBA).
    FourChannel,
    /// Depth texture: only the red channel carries data.
    Depth,
}

/// Validate a swizzle for a format. Reading a channel the
/// format does not store is legal in Metal (it reads the
/// default), but for depth textures only red carries data,
/// so a swizzle that routes depth into alpha through a
/// stored-channel read is refused here to catch the common
/// mistake of sampling depth as color. For single-channel
/// formats, mapping green or blue from green/blue reads the
/// default 0; that is allowed but reported.
pub fn validate_swizzle9(
    swizzle: &TextureSwizzle9,
    format: SwizzleFormat9,
) -> Round9Result<Vec<String>> {
    let mut notes = Vec::new();
    let stored = match format {
        SwizzleFormat9::SingleChannel => [true, false, false, false],
        SwizzleFormat9::TwoChannel => [true, true, false, false],
        SwizzleFormat9::FourChannel => [true, true, true, true],
        SwizzleFormat9::Depth => [true, false, false, false],
    };
    let channels = [
        ("red", swizzle.red),
        ("green", swizzle.green),
        ("blue", swizzle.blue),
        ("alpha", swizzle.alpha),
    ];
    for (name, channel) in channels {
        let source = match channel {
            SwizzleChannel9::Red => Some(0),
            SwizzleChannel9::Green => Some(1),
            SwizzleChannel9::Blue => Some(2),
            SwizzleChannel9::Alpha => Some(3),
            SwizzleChannel9::Zero | SwizzleChannel9::One => None,
        };
        if let Some(index) = source {
            if !stored[index] {
                if format == SwizzleFormat9::Depth {
                    return Err(Round9Error::InvalidSwizzle(format!(
                        "output {name} reads an unstored channel of a depth texture"
                    )));
                }
                notes.push(format!(
                    "output {name} reads an unstored channel and will see the default"
                ));
            }
        }
    }
    Ok(notes)
}

/// Apply a swizzle to a slice of texels.
pub fn swizzle_texels9(texels: &[[f32; 4]], swizzle: &TextureSwizzle9) -> Vec<[f32; 4]> {
    texels.iter().map(|t| swizzle.apply9(*t)).collect()
}

// ----------------------------------------------------------------
// Pipeline library function stitching
// ----------------------------------------------------------------

/// The type of a stitched function's argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StitchArgType9 {
    Float,
    Float2,
    Float3,
    Float4,
    Texture,
    Sampler,
    Buffer,
}

/// One input of a stitched function: either a plain
/// argument or the result of another function.
#[derive(Debug, Clone, PartialEq)]
pub enum StitchInput9 {
    Argument { name: String, ty: StitchArgType9 },
    Function { name: String },
}

/// A function in a stitching graph: its declared argument
/// types and the inputs it consumes.
#[derive(Debug, Clone, PartialEq)]
pub struct StitchFunction9 {
    pub name: String,
    /// Declared argument types, in order.
    pub arguments: Vec<(String, StitchArgType9)>,
    pub inputs: Vec<StitchInput9>,
}

/// A validated stitching graph.
#[derive(Debug, Clone, PartialEq)]
pub struct StitchGraph9 {
    functions: BTreeMap<String, StitchFunction9>,
}

impl StitchGraph9 {
    /// Build and validate a stitching graph: every function
    /// reference must name a known function, argument inputs
    /// must match the function's declared arguments by name
    /// and type, and the reference graph must be acyclic.
    pub fn new9(functions: Vec<StitchFunction9>) -> Round9Result<StitchGraph9> {
        let mut map = BTreeMap::new();
        for function in functions {
            if map.insert(function.name.clone(), function).is_some() {
                return Err(Round9Error::InvalidStitching(
                    "duplicate function name".to_string(),
                ));
            }
        }
        for function in map.values() {
            let mut seen_args: Vec<&str> = Vec::new();
            for input in &function.inputs {
                match input {
                    StitchInput9::Argument { name, ty } => {
                        match function
                            .arguments
                            .iter()
                            .find(|(arg_name, _)| arg_name == name)
                        {
                            Some((_, declared)) if declared == ty => {}
                            Some(_) => {
                                return Err(Round9Error::InvalidStitching(format!(
                                    "function {} argument {name} has the wrong type",
                                    function.name
                                )))
                            }
                            None => {
                                return Err(Round9Error::InvalidStitching(format!(
                                    "function {} reads undeclared argument {name}",
                                    function.name
                                )))
                            }
                        }
                        if seen_args.contains(&name.as_str()) {
                            return Err(Round9Error::InvalidStitching(format!(
                                "function {} reads argument {name} twice",
                                function.name
                            )));
                        }
                        seen_args.push(name.as_str());
                    }
                    StitchInput9::Function { name } => {
                        if !map.contains_key(name) {
                            return Err(Round9Error::InvalidStitching(format!(
                                "function {} calls unknown function {name}",
                                function.name
                            )));
                        }
                    }
                }
            }
        }
        let graph = StitchGraph9 { functions: map };
        // Cycle check by depth-first search.
        let mut state: BTreeMap<String, u8> = BTreeMap::new();
        for name in graph.functions.keys() {
            graph.visit9(name, &mut state, &mut Vec::new())?;
        }
        Ok(graph)
    }

    fn visit9(
        &self,
        name: &str,
        state: &mut BTreeMap<String, u8>,
        stack: &mut Vec<String>,
    ) -> Round9Result<()> {
        match state.get(name).copied().unwrap_or(0) {
            2 => return Ok(()),
            1 => {
                let mut cycle: Vec<String> = stack.clone();
                cycle.push(name.to_string());
                return Err(Round9Error::InvalidStitching(format!(
                    "stitching cycle: {}",
                    cycle.join(" -> ")
                )));
            }
            _ => {}
        }
        state.insert(name.to_string(), 1);
        stack.push(name.to_string());
        if let Some(function) = self.functions.get(name) {
            for input in &function.inputs {
                if let StitchInput9::Function { name: callee } = input {
                    self.visit9(callee, state, stack)?;
                }
            }
        }
        stack.pop();
        state.insert(name.to_string(), 2);
        Ok(())
    }

    /// The stitching order for `root`: callees before
    /// callers, each function once, root last.
    pub fn stitch_order9(&self, root: &str) -> Round9Result<Vec<String>> {
        if !self.functions.contains_key(root) {
            return Err(Round9Error::InvalidStitching(format!(
                "unknown root function {root}"
            )));
        }
        let mut order: Vec<String> = Vec::new();
        fn walk(
            graph: &StitchGraph9,
            name: &str,
            order: &mut Vec<String>,
        ) {
            if order.iter().any(|n| n == name) {
                return;
            }
            if let Some(function) = graph.functions.get(name) {
                for input in &function.inputs {
                    if let StitchInput9::Function { name: callee } = input {
                        walk(graph, callee, order);
                    }
                }
            }
            order.push(name.to_string());
        }
        walk(self, root, &mut order);
        Ok(order)
    }

    /// The flattened argument list of a stitched root: the
    /// root's own arguments first, then each callee's
    /// arguments in stitching order, deduplicated by name
    /// with type agreement checked.
    pub fn stitched_arguments9(
        &self,
        root: &str,
    ) -> Round9Result<Vec<(String, StitchArgType9)>> {
        let order = self.stitch_order9(root)?;
        let mut out: Vec<(String, StitchArgType9)> = Vec::new();
        // Root first, then callees in order.
        let mut sequence: Vec<&str> = vec![root];
        for name in &order {
            if name != root {
                sequence.push(name.as_str());
            }
        }
        for name in sequence {
            let function = &self.functions[name];
            for (arg_name, ty) in &function.arguments {
                match out.iter().find(|(n, _)| n == arg_name) {
                    Some((_, existing)) if existing != ty => {
                        return Err(Round9Error::InvalidStitching(format!(
                            "argument {arg_name} has conflicting types across the graph"
                        )))
                    }
                    Some(_) => {}
                    None => out.push((arg_name.clone(), *ty)),
                }
            }
        }
        Ok(out)
    }

    pub fn function_count9(&self) -> usize {
        self.functions.len()
    }
}

// ----------------------------------------------------------------
// Sparse texture page mapping
// ----------------------------------------------------------------

/// Sparse tile dimensions for a format class. Tile sizes
/// follow the usual 64 KiB page: the tile covers as many
/// texels as fit in 64 KiB at the format's bytes per texel,
/// arranged as a square where possible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SparseFormat9 {
    R8,
    Rgba8,
    Rgba16Float,
    Rgba32Float,
}

impl SparseFormat9 {
    pub fn bytes_per_texel(&self) -> u32 {
        match self {
            SparseFormat9::R8 => 1,
            SparseFormat9::Rgba8 => 4,
            SparseFormat9::Rgba16Float => 8,
            SparseFormat9::Rgba32Float => 16,
        }
    }

    /// Tile size in texels (width, height) for a 64 KiB page.
    pub fn tile_size9(&self) -> (u32, u32) {
        match self {
            SparseFormat9::R8 => (256, 256),
            SparseFormat9::Rgba8 => (128, 128),
            SparseFormat9::Rgba16Float => (128, 64),
            SparseFormat9::Rgba32Float => (64, 64),
        }
    }
}

/// The mip level dimensions of a texture.
pub fn mip_dimensions9(width: u32, height: u32, mip: u32) -> (u32, u32) {
    (
        (width >> mip).max(1),
        (height >> mip).max(1),
    )
}

/// Number of tiles covering one mip level.
pub fn tile_count9(width: u32, height: u32, mip: u32, format: SparseFormat9) -> (u32, u32) {
    let (w, h) = mip_dimensions9(width, height, mip);
    let (tw, th) = format.tile_size9();
    (w.div_ceil(tw), h.div_ceil(th))
}

/// One mapped tile: mip level and tile coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SparseTile9 {
    pub mip: u32,
    pub x: u32,
    pub y: u32,
}

/// A sparse texture allocator: maps and unmaps 64 KiB tiles
/// over a mip chain, tracking resident pages.
#[derive(Debug, Clone, PartialEq)]
pub struct SparseAllocator9 {
    pub width: u32,
    pub height: u32,
    pub mip_levels: u32,
    pub format: SparseFormat9,
    mapped: std::collections::BTreeSet<SparseTile9>,
    /// Pages ever mapped (for accounting).
    pub total_mapped: u64,
}

impl SparseAllocator9 {
    pub fn new9(
        width: u32,
        height: u32,
        mip_levels: u32,
        format: SparseFormat9,
    ) -> Round9Result<SparseAllocator9> {
        if width == 0 || height == 0 || mip_levels == 0 {
            return Err(Round9Error::InvalidSparse(
                "texture dimensions and mip levels must be positive".to_string(),
            ));
        }
        let max_levels = 32 - width.max(height).leading_zeros();
        if mip_levels > max_levels {
            return Err(Round9Error::InvalidSparse(format!(
                "{mip_levels} mip levels exceed the {max_levels} a {width}x{height} texture supports"
            )));
        }
        Ok(SparseAllocator9 {
            width,
            height,
            mip_levels,
            format,
            mapped: std::collections::BTreeSet::new(),
            total_mapped: 0,
        })
    }

    fn check_tile(&self, tile: SparseTile9) -> Round9Result<()> {
        if tile.mip >= self.mip_levels {
            return Err(Round9Error::InvalidSparse(format!(
                "mip {} is outside {} levels",
                tile.mip, self.mip_levels
            )));
        }
        let (tiles_x, tiles_y) = tile_count9(self.width, self.height, tile.mip, self.format);
        if tile.x >= tiles_x || tile.y >= tiles_y {
            return Err(Round9Error::InvalidSparse(format!(
                "tile ({}, {}) is outside the {}x{} tile grid at mip {}",
                tile.x, tile.y, tiles_x, tiles_y, tile.mip
            )));
        }
        Ok(())
    }

    /// Map one tile. Mapping an already-mapped tile is an
    /// error.
    pub fn map_tile9(&mut self, tile: SparseTile9) -> Round9Result<()> {
        self.check_tile(tile)?;
        if !self.mapped.insert(tile) {
            return Err(Round9Error::InvalidSparse(format!(
                "tile ({}, {}) at mip {} is already mapped",
                tile.x, tile.y, tile.mip
            )));
        }
        self.total_mapped += 1;
        Ok(())
    }

    /// Unmap one tile. Unmapping an unmapped tile is an
    /// error.
    pub fn unmap_tile9(&mut self, tile: SparseTile9) -> Round9Result<()> {
        self.check_tile(tile)?;
        if !self.mapped.remove(&tile) {
            return Err(Round9Error::InvalidSparse(format!(
                "tile ({}, {}) at mip {} is not mapped",
                tile.x, tile.y, tile.mip
            )));
        }
        Ok(())
    }

    /// Map every tile covering a texel rectangle at one mip
    /// level. Returns the number of newly mapped tiles;
    /// already-mapped tiles in the rectangle are skipped.
    pub fn map_region9(
        &mut self,
        mip: u32,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Round9Result<usize> {
        if width == 0 || height == 0 {
            return Err(Round9Error::InvalidSparse(
                "region must not be empty".to_string(),
            ));
        }
        let (mip_w, mip_h) = mip_dimensions9(self.width, self.height, mip);
        if x + width > mip_w || y + height > mip_h {
            return Err(Round9Error::InvalidSparse(format!(
                "region ({x}, {y}, {width}x{height}) exceeds mip {mip} size {mip_w}x{mip_h}"
            )));
        }
        let (tw, th) = self.format.tile_size9();
        let first_x = x / tw;
        let last_x = (x + width - 1) / tw;
        let first_y = y / th;
        let last_y = (y + height - 1) / th;
        let mut newly = 0usize;
        for ty in first_y..=last_y {
            for tx in first_x..=last_x {
                let tile = SparseTile9 {
                    mip,
                    x: tx,
                    y: ty,
                };
                if self.mapped.insert(tile) {
                    newly += 1;
                    self.total_mapped += 1;
                }
            }
        }
        Ok(newly)
    }

    pub fn is_mapped9(&self, tile: SparseTile9) -> bool {
        self.mapped.contains(&tile)
    }

    /// The tile containing a texel.
    pub fn tile_at9(&self, mip: u32, x: u32, y: u32) -> Round9Result<SparseTile9> {
        let (tw, th) = self.format.tile_size9();
        let tile = SparseTile9 {
            mip,
            x: x / tw,
            y: y / th,
        };
        self.check_tile(tile)?;
        Ok(tile)
    }

    pub fn resident_tiles9(&self) -> usize {
        self.mapped.len()
    }

    /// Resident bytes: 64 KiB per mapped tile.
    pub fn resident_bytes9(&self) -> u64 {
        self.mapped.len() as u64 * 65536
    }

    /// Total tiles across the whole mip chain.
    pub fn total_tiles9(&self) -> u64 {
        let mut total = 0u64;
        for mip in 0..self.mip_levels {
            let (x, y) = tile_count9(self.width, self.height, mip, self.format);
            total += x as u64 * y as u64;
        }
        total
    }

    /// Resident fraction of the full mip chain, 0..1.
    pub fn residency_fraction9(&self) -> f64 {
        let total = self.total_tiles9();
        if total == 0 {
            0.0
        } else {
            self.mapped.len() as f64 / total as f64
        }
    }
}

// ----------------------------------------------------------------
// Indirect command buffer compaction
// ----------------------------------------------------------------

/// The result of compacting an indirect command buffer.
#[derive(Debug, Clone, PartialEq)]
pub struct CompactedIcb9 {
    pub buffer: IndirectCommandBuffer7,
    /// Commands kept.
    pub kept: usize,
    /// Empty slots removed.
    pub removed: usize,
}

/// Compact an indirect command buffer: non-empty commands
/// keep their relative order and move to the front; the
/// new capacity is the kept count. Execution statistics
/// are unchanged.
pub fn compact_icb9(source: &IndirectCommandBuffer7) -> Round9Result<CompactedIcb9> {
    let mut commands = Vec::new();
    for slot in 0..source.capacity() {
        if let Some(command) = source.command(slot) {
            commands.push(command);
        }
    }
    let kept = commands.len();
    let removed = source.capacity() - kept;
    let mut buffer = IndirectCommandBuffer7::new(kept.max(1))
        .map_err(|e| Round9Error::InvalidBuffer(format!("{e:?}")))?;
    for (slot, command) in commands.into_iter().enumerate() {
        buffer
            .encode(slot, command)
            .map_err(|e| Round9Error::InvalidBuffer(format!("{e:?}")))?;
    }
    Ok(CompactedIcb9 {
        buffer,
        kept,
        removed,
    })
}

/// Execute a compacted buffer and check the statistics
/// match the source buffer's execution.
pub fn execute_compacted9(
    source: &IndirectCommandBuffer7,
    compacted: &CompactedIcb9,
    bindings: &IndirectBindings7,
) -> Round9Result<IndirectStats7> {
    let before = source
        .execute(bindings)
        .map_err(|e| Round9Error::InvalidBuffer(format!("{e:?}")))?;
    let after = compacted
        .buffer
        .execute(bindings)
        .map_err(|e| Round9Error::InvalidBuffer(format!("{e:?}")))?;
    // Work statistics must match exactly; empty slots drop
    // by the number compaction removed.
    if before.draws != after.draws
        || before.dispatches != after.dispatches
        || before.vertices != after.vertices
        || before.threads != after.threads
        || before.empty_slots != after.empty_slots + compacted.removed as u64
    {
        return Err(Round9Error::InvalidBuffer(
            "compaction changed execution statistics".to_string(),
        ));
    }
    Ok(after)
}

/// Occupancy of an indirect command buffer: filled slots
/// over capacity.
pub fn icb_occupancy9(buffer: &IndirectCommandBuffer7) -> (usize, usize) {
    let filled = (0..buffer.capacity())
        .filter(|slot| buffer.command(*slot).is_some())
        .count();
    (filled, buffer.capacity())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::round7::IndirectCommand7;

    #[test]
    fn swizzle_applies_and_composes() {
        let bgr = TextureSwizzle9::new(
            SwizzleChannel9::Blue,
            SwizzleChannel9::Green,
            SwizzleChannel9::Red,
            SwizzleChannel9::Alpha,
        );
        assert_eq!(bgr.apply9([1.0, 2.0, 3.0, 4.0]), [3.0, 2.0, 1.0, 4.0]);
        assert!(TextureSwizzle9::default().is_identity());
        // Compose: swap twice is identity.
        assert!(bgr.compose9(&bgr).is_identity());
        // Zero/One pass through composition.
        let alpha_one = TextureSwizzle9::new(
            SwizzleChannel9::Red,
            SwizzleChannel9::Green,
            SwizzleChannel9::Blue,
            SwizzleChannel9::One,
        );
        let composed = alpha_one.compose9(&bgr);
        assert_eq!(composed.alpha, SwizzleChannel9::One);
        assert_eq!(composed.red, SwizzleChannel9::Blue);
        // Composition agrees with applying both in sequence.
        let texel = [0.1f32, 0.2, 0.3, 0.4];
        assert_eq!(
            composed.apply9(texel),
            alpha_one.apply9(bgr.apply9(texel))
        );
    }

    #[test]
    fn swizzle_pack_round_trips() {
        let swizzle = TextureSwizzle9::new(
            SwizzleChannel9::Alpha,
            SwizzleChannel9::Zero,
            SwizzleChannel9::One,
            SwizzleChannel9::Green,
        );
        assert_eq!(TextureSwizzle9::unpack9(swizzle.pack9()).unwrap(), swizzle);
        assert!(TextureSwizzle9::unpack9(0b111).is_err());
        let texels = swizzle_texels9(&[[1.0, 2.0, 3.0, 4.0]], &swizzle);
        assert_eq!(texels, vec![[4.0, 0.0, 1.0, 2.0]]);
    }

    #[test]
    fn swizzle_validation_notes_unstored_reads() {
        let identity = TextureSwizzle9::default();
        assert!(validate_swizzle9(&identity, SwizzleFormat9::FourChannel)
            .unwrap()
            .is_empty());
        let notes = validate_swizzle9(&identity, SwizzleFormat9::SingleChannel).unwrap();
        assert_eq!(notes.len(), 3);
        assert!(validate_swizzle9(&identity, SwizzleFormat9::Depth).is_err());
        let depth_ok = TextureSwizzle9::new(
            SwizzleChannel9::Red,
            SwizzleChannel9::Red,
            SwizzleChannel9::Red,
            SwizzleChannel9::One,
        );
        assert!(validate_swizzle9(&depth_ok, SwizzleFormat9::Depth)
            .unwrap()
            .is_empty());
    }

    fn stitch_graph() -> StitchGraph9 {
        let sample = StitchFunction9 {
            name: "sample".to_string(),
            arguments: vec![
                ("tex".to_string(), StitchArgType9::Texture),
                ("smp".to_string(), StitchArgType9::Sampler),
            ],
            inputs: vec![
                StitchInput9::Argument {
                    name: "tex".to_string(),
                    ty: StitchArgType9::Texture,
                },
                StitchInput9::Argument {
                    name: "smp".to_string(),
                    ty: StitchArgType9::Sampler,
                },
            ],
        };
        let blur = StitchFunction9 {
            name: "blur".to_string(),
            arguments: vec![("radius".to_string(), StitchArgType9::Float)],
            inputs: vec![
                StitchInput9::Function {
                    name: "sample".to_string(),
                },
                StitchInput9::Argument {
                    name: "radius".to_string(),
                    ty: StitchArgType9::Float,
                },
            ],
        };
        let main = StitchFunction9 {
            name: "main".to_string(),
            arguments: vec![("gain".to_string(), StitchArgType9::Float)],
            inputs: vec![
                StitchInput9::Function {
                    name: "blur".to_string(),
                },
                StitchInput9::Argument {
                    name: "gain".to_string(),
                    ty: StitchArgType9::Float,
                },
            ],
        };
        StitchGraph9::new9(vec![main, blur, sample]).unwrap()
    }

    #[test]
    fn stitching_orders_callees_first() {
        let graph = stitch_graph();
        assert_eq!(graph.function_count9(), 3);
        assert_eq!(
            graph.stitch_order9("main").unwrap(),
            vec!["sample", "blur", "main"]
        );
        let args = graph.stitched_arguments9("main").unwrap();
        assert_eq!(
            args,
            vec![
                ("gain".to_string(), StitchArgType9::Float),
                ("tex".to_string(), StitchArgType9::Texture),
                ("smp".to_string(), StitchArgType9::Sampler),
                ("radius".to_string(), StitchArgType9::Float),
            ]
        );
        assert!(graph.stitch_order9("nope").is_err());
    }

    #[test]
    fn stitching_refuses_cycles_and_bad_refs() {
        let a = StitchFunction9 {
            name: "a".to_string(),
            arguments: vec![],
            inputs: vec![StitchInput9::Function {
                name: "b".to_string(),
            }],
        };
        let b = StitchFunction9 {
            name: "b".to_string(),
            arguments: vec![],
            inputs: vec![StitchInput9::Function {
                name: "a".to_string(),
            }],
        };
        assert!(StitchGraph9::new9(vec![a, b]).is_err());
        let unknown = StitchFunction9 {
            name: "u".to_string(),
            arguments: vec![],
            inputs: vec![StitchInput9::Function {
                name: "ghost".to_string(),
            }],
        };
        assert!(StitchGraph9::new9(vec![unknown]).is_err());
        let wrong_type = StitchFunction9 {
            name: "w".to_string(),
            arguments: vec![("x".to_string(), StitchArgType9::Float)],
            inputs: vec![StitchInput9::Argument {
                name: "x".to_string(),
                ty: StitchArgType9::Texture,
            }],
        };
        assert!(StitchGraph9::new9(vec![wrong_type]).is_err());
    }

    #[test]
    fn sparse_tiles_map_and_account() {
        assert_eq!(SparseFormat9::Rgba8.tile_size9(), (128, 128));
        assert_eq!(mip_dimensions9(512, 256, 2), (128, 64));
        assert_eq!(tile_count9(512, 512, 0, SparseFormat9::Rgba8), (4, 4));
        let mut sparse = SparseAllocator9::new9(512, 512, 3, SparseFormat9::Rgba8).unwrap();
        // 16 + 4 + 1 tiles across the chain.
        assert_eq!(sparse.total_tiles9(), 21);
        sparse
            .map_tile9(SparseTile9 {
                mip: 0,
                x: 1,
                y: 2,
            })
            .unwrap();
        assert!(sparse
            .map_tile9(SparseTile9 {
                mip: 0,
                x: 1,
                y: 2
            })
            .is_err());
        assert_eq!(sparse.resident_bytes9(), 65536);
        // A 200x200 region at the origin covers 4 tiles, one
        // of which (1,1)... (1,2) is outside; all 4 are new.
        let newly = sparse.map_region9(0, 0, 0, 200, 200).unwrap();
        assert_eq!(newly, 4);
        assert_eq!(sparse.resident_tiles9(), 5);
        assert!((sparse.residency_fraction9() - 5.0 / 21.0).abs() < 1e-9);
        let tile = sparse.tile_at9(0, 130, 5).unwrap();
        assert_eq!(
            tile,
            SparseTile9 {
                mip: 0,
                x: 1,
                y: 0
            }
        );
        sparse.unmap_tile9(tile).unwrap();
        assert!(sparse.unmap_tile9(tile).is_err());
        assert!(sparse
            .map_tile9(SparseTile9 {
                mip: 3,
                x: 0,
                y: 0
            })
            .is_err());
        assert!(sparse.map_region9(0, 500, 0, 100, 10).is_err());
        assert!(SparseAllocator9::new9(64, 64, 20, SparseFormat9::R8).is_err());
    }

    #[test]
    fn icb_compaction_preserves_execution() {
        let mut buffer = IndirectCommandBuffer7::new(6).unwrap();
        buffer
            .encode(
                1,
                IndirectCommand7::Draw {
                    vertex_start: 0,
                    vertex_count: 3,
                    instance_count: 2,
                    base_instance: 0,
                },
            )
            .unwrap();
        buffer
            .encode(
                4,
                IndirectCommand7::Dispatch {
                    threadgroups: [2, 1, 1],
                    threads_per_group: [64, 1, 1],
                },
            )
            .unwrap();
        assert_eq!(icb_occupancy9(&buffer), (2, 6));
        let compacted = compact_icb9(&buffer).unwrap();
        assert_eq!(compacted.kept, 2);
        assert_eq!(compacted.removed, 4);
        assert_eq!(compacted.buffer.capacity(), 2);
        let bindings = IndirectBindings7 {
            vertex_buffer_bytes: 4096,
            vertex_stride: 16,
            index_buffer_bytes: 0,
            index_size: 2,
            max_threads_per_threadgroup: 256,
        };
        let stats = execute_compacted9(&buffer, &compacted, &bindings).unwrap();
        assert_eq!(stats.draws, 1);
        assert_eq!(stats.dispatches, 1);
        assert_eq!(stats.vertices, 6);
        assert_eq!(stats.threads, 128);
        assert_eq!(stats.empty_slots, 0);
        // An empty buffer compacts to the minimum capacity.
        let empty = IndirectCommandBuffer7::new(3).unwrap();
        let compacted = compact_icb9(&empty).unwrap();
        assert_eq!(compacted.kept, 0);
        assert_eq!(compacted.removed, 3);
    }
}
