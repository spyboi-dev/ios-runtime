//! Round 10: render-pass load/store action planning,
//! compute threadgroup negotiation, BC block texture
//! decoding, and command-buffer error recovery.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round10Error {
    InvalidRenderPass(String),
    InvalidDispatch(String),
    InvalidTexture(String),
    InvalidCommandBuffer(String),
}

impl fmt::Display for Round10Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round10Error::InvalidRenderPass(m) => write!(f, "invalid render pass: {m}"),
            Round10Error::InvalidDispatch(m) => write!(f, "invalid dispatch: {m}"),
            Round10Error::InvalidTexture(m) => write!(f, "invalid texture: {m}"),
            Round10Error::InvalidCommandBuffer(m) => {
                write!(f, "invalid command buffer: {m}")
            }
        }
    }
}

impl std::error::Error for Round10Error {}

pub type Round10Result<T> = Result<T, Round10Error>;

fn err_pass(msg: &str) -> Round10Error {
    Round10Error::InvalidRenderPass(msg.to_string())
}

fn err_dispatch(msg: &str) -> Round10Error {
    Round10Error::InvalidDispatch(msg.to_string())
}

fn err_texture(msg: &str) -> Round10Error {
    Round10Error::InvalidTexture(msg.to_string())
}

fn err_buffer(msg: &str) -> Round10Error {
    Round10Error::InvalidCommandBuffer(msg.to_string())
}

// ----------------------------------------------------------------
// Render-pass load/store action planning
// ----------------------------------------------------------------

/// Renderable pixel formats with their byte sizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderFormat10 {
    R8Unorm,
    Rgba8Unorm,
    Bgra8Unorm,
    Rg16Float,
    Rgba16Float,
    R32Float,
    Depth32Float,
    Depth24UnormStencil8,
    Stencil8,
}

impl RenderFormat10 {
    pub fn bytes_per_pixel(&self) -> u32 {
        match self {
            RenderFormat10::R8Unorm | RenderFormat10::Stencil8 => 1,
            RenderFormat10::Rgba8Unorm | RenderFormat10::Bgra8Unorm => 4,
            RenderFormat10::Rg16Float => 4,
            RenderFormat10::Rgba16Float => 8,
            RenderFormat10::R32Float | RenderFormat10::Depth32Float => 4,
            RenderFormat10::Depth24UnormStencil8 => 4,
        }
    }

    pub fn is_depth(&self) -> bool {
        matches!(
            self,
            RenderFormat10::Depth32Float | RenderFormat10::Depth24UnormStencil8
        )
    }

    pub fn is_stencil(&self) -> bool {
        matches!(
            self,
            RenderFormat10::Stencil8 | RenderFormat10::Depth24UnormStencil8
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadAction10 {
    Load,
    Clear,
    DontCare,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreAction10 {
    Store,
    DontCare,
    MultisampleResolve,
    StoreAndMultisampleResolve,
}

/// One render-pass attachment with the facts planning
/// needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attachment10 {
    pub format: RenderFormat10,
    pub sample_count: u32,
    pub load_action: LoadAction10,
    pub store_action: StoreAction10,
    pub has_resolve_target: bool,
    /// A later pass reads this attachment (or its resolve
    /// target).
    pub used_later: bool,
    /// The attachment is presented to the display.
    pub presented: bool,
    /// The texture holds defined contents before the pass.
    pub has_prior_contents: bool,
}

impl Attachment10 {
    pub fn color10(format: RenderFormat10) -> Attachment10 {
        Attachment10 {
            format,
            sample_count: 1,
            load_action: LoadAction10::Clear,
            store_action: StoreAction10::Store,
            has_resolve_target: false,
            used_later: true,
            presented: false,
            has_prior_contents: false,
        }
    }
}

/// A planned render pass: effective store actions and the
/// tile-memory / bandwidth accounting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderPassPlan10 {
    pub color_store: Vec<StoreAction10>,
    pub depth_store: Option<StoreAction10>,
    pub stencil_store: Option<StoreAction10>,
    /// Bytes the pass holds in tile memory at full size.
    pub tile_bytes: u64,
    pub load_bytes: u64,
    pub store_bytes: u64,
    pub resolve_bytes: u64,
    pub total_bandwidth: u64,
    pub issues: Vec<String>,
}

fn plan_attachment10(
    attachment: &Attachment10,
    pixels: u64,
    label: &str,
    issues: &mut Vec<String>,
) -> (StoreAction10, u64, u64, u64) {
    let bpp = attachment.format.bytes_per_pixel() as u64;
    if !matches!(attachment.sample_count, 1 | 2 | 4 | 8 | 16) {
        issues.push(format!(
            "{label}: sample count {} is not a power of two up to 16",
            attachment.sample_count
        ));
    }
    let samples = attachment.sample_count.max(1) as u64;
    let load_bytes = match attachment.load_action {
        LoadAction10::Load => {
            if !attachment.has_prior_contents {
                issues.push(format!("{label}: load of uninitialized attachment"));
            }
            pixels * bpp * samples
        }
        _ => 0,
    };
    let resolve_family = matches!(
        attachment.store_action,
        StoreAction10::MultisampleResolve | StoreAction10::StoreAndMultisampleResolve
    );
    let mut effective = attachment.store_action;
    if resolve_family {
        if attachment.sample_count <= 1 {
            issues.push(format!(
                "{label}: multisample resolve with sample count {}",
                attachment.sample_count
            ));
            effective = StoreAction10::Store;
        } else if !attachment.has_resolve_target {
            issues.push(format!("{label}: multisample resolve without a target"));
            effective = StoreAction10::Store;
        }
    }
    if !attachment.used_later && !attachment.presented {
        effective = StoreAction10::DontCare;
    }
    let (store_bytes, resolve_bytes) = match effective {
        StoreAction10::Store => (pixels * bpp * samples, 0),
        StoreAction10::DontCare => (0, 0),
        StoreAction10::MultisampleResolve => (0, pixels * bpp),
        StoreAction10::StoreAndMultisampleResolve => (pixels * bpp * samples, pixels * bpp),
    };
    (effective, load_bytes, store_bytes, resolve_bytes)
}

/// Plan a render pass: attachments nobody reads later (and
/// that are not presented) store DontCare, resolve actions
/// are validated against sample counts and targets, and
/// tile memory plus load/store/resolve bandwidth are
/// totaled. A 32x32 tile over 64 KiB is flagged.
pub fn plan_render_pass10(
    width: u32,
    height: u32,
    colors: &[Attachment10],
    depth: Option<&Attachment10>,
    stencil: Option<&Attachment10>,
) -> Round10Result<RenderPassPlan10> {
    if width == 0 || height == 0 {
        return Err(err_pass("render target size is zero"));
    }
    if colors.is_empty() && depth.is_none() && stencil.is_none() {
        return Err(err_pass("render pass has no attachments"));
    }
    let pixels = width as u64 * height as u64;
    let mut issues = Vec::new();
    let mut tile_bytes = 0u64;
    let mut load_bytes = 0u64;
    let mut store_bytes = 0u64;
    let mut resolve_bytes = 0u64;
    let mut account = |attachment: &Attachment10, label: &str, issues: &mut Vec<String>| {
        tile_bytes += pixels
            * attachment.format.bytes_per_pixel() as u64
            * attachment.sample_count.max(1) as u64;
        let (effective, load, store, resolve) =
            plan_attachment10(attachment, pixels, label, issues);
        load_bytes += load;
        store_bytes += store;
        resolve_bytes += resolve;
        effective
    };
    let mut color_store = Vec::with_capacity(colors.len());
    for (i, attachment) in colors.iter().enumerate() {
        if attachment.format.is_depth() || attachment.format == RenderFormat10::Stencil8 {
            issues.push(format!("color {i}: depth/stencil format in color slot"));
        }
        color_store.push(account(attachment, &format!("color {i}"), &mut issues));
    }
    let depth_store = depth.map(|attachment| {
        if !attachment.format.is_depth() {
            issues.push("depth: format is not a depth format".to_string());
        }
        account(attachment, "depth", &mut issues)
    });
    let stencil_store = stencil.map(|attachment| {
        if !attachment.format.is_stencil() {
            issues.push("stencil: format is not a stencil format".to_string());
        }
        account(attachment, "stencil", &mut issues)
    });
    let tile_32 = tile_bytes * 1024 / pixels.max(1);
    if tile_32 > 64 * 1024 {
        issues.push(format!(
            "32x32 tile needs {tile_32} bytes, over the 64 KiB tile budget"
        ));
    }
    Ok(RenderPassPlan10 {
        color_store,
        depth_store,
        stencil_store,
        tile_bytes,
        load_bytes,
        store_bytes,
        resolve_bytes,
        total_bandwidth: load_bytes + store_bytes + resolve_bytes,
        issues,
    })
}

// ----------------------------------------------------------------
// Compute threadgroup negotiation
// ----------------------------------------------------------------

/// Device and pipeline limits for dispatch planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComputeLimits10 {
    pub max_threads_per_threadgroup: u32,
    pub execution_width: u32,
    pub max_threadgroup_memory: u32,
    pub static_memory: u32,
    pub memory_per_thread: u32,
    pub max_threadgroups_per_dimension: u32,
}

impl ComputeLimits10 {
    /// Threads one threadgroup may hold under both the
    /// thread cap and the memory cap.
    pub fn thread_cap10(&self) -> u32 {
        let mut cap = self.max_threads_per_threadgroup;
        if self.memory_per_thread > 0 {
            let usable = self.max_threadgroup_memory.saturating_sub(self.static_memory);
            cap = cap.min(usable / self.memory_per_thread);
        }
        cap
    }
}

/// A negotiated dispatch shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadgroupPlan10 {
    pub threadgroup: (u32, u32, u32),
    pub threadgroups: (u32, u32, u32),
    pub threads_per_threadgroup: u32,
    pub total_threads: u64,
    /// Threads spawned past the grid (uniform dispatch
    /// only; non-uniform dispatch spawns none).
    pub wasted_threads: u64,
    /// Threads per threadgroup against the cap, per mille.
    pub occupancy_permille: u32,
    pub non_uniform: bool,
}

/// Negotiate a threadgroup shape for a grid: the width
/// prefers a multiple of the execution width, dimensions
/// fill x then y then z under the thread cap, and the
/// threadgroup count is checked against the per-dimension
/// limit.
pub fn negotiate_threadgroups10(
    limits: &ComputeLimits10,
    grid: (u32, u32, u32),
    non_uniform: bool,
) -> Round10Result<ThreadgroupPlan10> {
    if grid.0 == 0 || grid.1 == 0 || grid.2 == 0 {
        return Err(err_dispatch("grid dimension is zero"));
    }
    if limits.execution_width == 0 {
        return Err(err_dispatch("execution width is zero"));
    }
    let cap = limits.thread_cap10();
    if cap == 0 {
        return Err(err_dispatch(
            "threadgroup memory leaves room for no threads",
        ));
    }
    let ew = limits.execution_width;
    // Width: largest multiple of the execution width that
    // fits the grid and the cap (at least one SIMD group
    // when the cap allows).
    let width_cap = cap.min(grid.0);
    let width = if width_cap >= ew {
        (width_cap / ew) * ew
    } else {
        width_cap
    }
    .max(1);
    let height_cap = (cap / width).min(grid.1);
    let height = height_cap.max(1);
    let depth_cap = (cap / (width * height)).min(grid.2);
    let depth = depth_cap.max(1);
    let threads_per_threadgroup = width * height * depth;
    let groups = (
        grid.0.div_ceil(width),
        grid.1.div_ceil(height),
        grid.2.div_ceil(depth),
    );
    for (dim, g) in [groups.0, groups.1, groups.2].iter().enumerate() {
        if *g > limits.max_threadgroups_per_dimension {
            return Err(err_dispatch(&format!(
                "dimension {dim} needs {g} threadgroups, over the limit {}",
                limits.max_threadgroups_per_dimension
            )));
        }
    }
    let grid_threads = grid.0 as u64 * grid.1 as u64 * grid.2 as u64;
    let spawned = groups.0 as u64
        * groups.1 as u64
        * groups.2 as u64
        * threads_per_threadgroup as u64;
    let wasted_threads = if non_uniform {
        0
    } else {
        spawned - grid_threads
    };
    Ok(ThreadgroupPlan10 {
        threadgroup: (width, height, depth),
        threadgroups: groups,
        threads_per_threadgroup,
        total_threads: grid_threads,
        wasted_threads,
        occupancy_permille: threads_per_threadgroup * 1000 / cap,
        non_uniform,
    })
}

// ----------------------------------------------------------------
// BC block texture decoding (BC1/BC3/BC4/BC5)
// ----------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BcFormat10 {
    Bc1,
    Bc3,
    Bc4,
    Bc5,
}

impl BcFormat10 {
    pub fn block_bytes(&self) -> usize {
        match self {
            BcFormat10::Bc1 | BcFormat10::Bc4 => 8,
            BcFormat10::Bc3 | BcFormat10::Bc5 => 16,
        }
    }
}

fn expand565_10(value: u16) -> [u8; 3] {
    let r5 = (value >> 11) & 0x1F;
    let g6 = (value >> 5) & 0x3F;
    let b5 = value & 0x1F;
    [
        ((r5 << 3) | (r5 >> 2)) as u8,
        ((g6 << 2) | (g6 >> 4)) as u8,
        ((b5 << 3) | (b5 >> 2)) as u8,
    ]
}

fn bc1_colors10(c0: u16, c1: u16, four_color: bool) -> [[u8; 4]; 4] {
    let a = expand565_10(c0);
    let b = expand565_10(c1);
    let mix = |wa: u32, wb: u32, div: u32| -> [u8; 3] {
        [
            ((a[0] as u32 * wa + b[0] as u32 * wb) / div) as u8,
            ((a[1] as u32 * wa + b[1] as u32 * wb) / div) as u8,
            ((a[2] as u32 * wa + b[2] as u32 * wb) / div) as u8,
        ]
    };
    if four_color {
        let c2 = mix(2, 1, 3);
        let c3 = mix(1, 2, 3);
        [
            [a[0], a[1], a[2], 255],
            [b[0], b[1], b[2], 255],
            [c2[0], c2[1], c2[2], 255],
            [c3[0], c3[1], c3[2], 255],
        ]
    } else {
        let c2 = mix(1, 1, 2);
        [
            [a[0], a[1], a[2], 255],
            [b[0], b[1], b[2], 255],
            [c2[0], c2[1], c2[2], 255],
            [0, 0, 0, 0],
        ]
    }
}

fn decode_bc1_block10(block: &[u8], four_color_forced: bool) -> Round10Result<[[u8; 4]; 16]> {
    if block.len() < 8 {
        return Err(err_texture("BC1 block truncated"));
    }
    let c0 = u16::from_le_bytes([block[0], block[1]]);
    let c1 = u16::from_le_bytes([block[2], block[3]]);
    let indices = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
    let colors = bc1_colors10(c0, c1, four_color_forced || c0 > c1);
    let mut out = [[0u8; 4]; 16];
    for (i, texel) in out.iter_mut().enumerate() {
        *texel = colors[((indices >> (i * 2)) & 0x3) as usize];
    }
    Ok(out)
}

/// Decode one BC1 block to 16 RGBA texels, row-major.
pub fn decode_bc1_10(block: &[u8]) -> Round10Result<[[u8; 4]; 16]> {
    decode_bc1_block10(block, false)
}

fn bc_alpha_table10(a0: u8, a1: u8) -> [u8; 8] {
    let (a0, a1) = (a0 as u32, a1 as u32);
    if a0 > a1 {
        [
            a0 as u8,
            a1 as u8,
            ((6 * a0 + a1) / 7) as u8,
            ((5 * a0 + 2 * a1) / 7) as u8,
            ((4 * a0 + 3 * a1) / 7) as u8,
            ((3 * a0 + 4 * a1) / 7) as u8,
            ((2 * a0 + 5 * a1) / 7) as u8,
            ((a0 + 6 * a1) / 7) as u8,
        ]
    } else {
        [
            a0 as u8,
            a1 as u8,
            ((4 * a0 + a1) / 5) as u8,
            ((3 * a0 + 2 * a1) / 5) as u8,
            ((2 * a0 + 3 * a1) / 5) as u8,
            ((a0 + 4 * a1) / 5) as u8,
            0,
            255,
        ]
    }
}

fn decode_bc_alpha_block10(block: &[u8]) -> Round10Result<[u8; 16]> {
    if block.len() < 8 {
        return Err(err_texture("BC alpha block truncated"));
    }
    let table = bc_alpha_table10(block[0], block[1]);
    let mut bits: u64 = 0;
    for i in 0..6 {
        bits |= (block[2 + i] as u64) << (i * 8);
    }
    let mut out = [0u8; 16];
    for (i, value) in out.iter_mut().enumerate() {
        *value = table[((bits >> (i * 3)) & 0x7) as usize];
    }
    Ok(out)
}

/// Decode one BC3 block: BC4-style alpha plus a BC1 color
/// block in forced four-color mode.
pub fn decode_bc3_10(block: &[u8]) -> Round10Result<[[u8; 4]; 16]> {
    if block.len() < 16 {
        return Err(err_texture("BC3 block truncated"));
    }
    let alphas = decode_bc_alpha_block10(&block[..8])?;
    let mut colors = decode_bc1_block10(&block[8..16], true)?;
    for (texel, alpha) in colors.iter_mut().zip(alphas.iter()) {
        texel[3] = *alpha;
    }
    Ok(colors)
}

/// Decode one BC4 block to red-channel texels.
pub fn decode_bc4_10(block: &[u8]) -> Round10Result<[[u8; 4]; 16]> {
    let reds = decode_bc_alpha_block10(block)?;
    let mut out = [[0u8; 4]; 16];
    for (texel, red) in out.iter_mut().zip(reds.iter()) {
        *texel = [*red, 0, 0, 255];
    }
    Ok(out)
}

/// Decode one BC5 block to red/green texels.
pub fn decode_bc5_10(block: &[u8]) -> Round10Result<[[u8; 4]; 16]> {
    if block.len() < 16 {
        return Err(err_texture("BC5 block truncated"));
    }
    let reds = decode_bc_alpha_block10(&block[..8])?;
    let greens = decode_bc_alpha_block10(&block[8..16])?;
    let mut out = [[0u8; 4]; 16];
    for (i, texel) in out.iter_mut().enumerate() {
        *texel = [reds[i], greens[i], 0, 255];
    }
    Ok(out)
}

/// Decode a BC-compressed image to RGBA texels, clipping
/// blocks at the right and bottom edges.
pub fn decode_bc_image10(
    format: BcFormat10,
    data: &[u8],
    width: u32,
    height: u32,
) -> Round10Result<Vec<[u8; 4]>> {
    if width == 0 || height == 0 {
        return Err(err_texture("image size is zero"));
    }
    let blocks_x = width.div_ceil(4) as usize;
    let blocks_y = height.div_ceil(4) as usize;
    let block_bytes = format.block_bytes();
    let needed = blocks_x * blocks_y * block_bytes;
    if data.len() < needed {
        return Err(err_texture(&format!(
            "image needs {needed} bytes, got {}",
            data.len()
        )));
    }
    let mut out = vec![[0u8; 4]; (width * height) as usize];
    for by in 0..blocks_y {
        for bx in 0..blocks_x {
            let at = (by * blocks_x + bx) * block_bytes;
            let block = &data[at..at + block_bytes];
            let texels = match format {
                BcFormat10::Bc1 => decode_bc1_10(block)?,
                BcFormat10::Bc3 => decode_bc3_10(block)?,
                BcFormat10::Bc4 => decode_bc4_10(block)?,
                BcFormat10::Bc5 => decode_bc5_10(block)?,
            };
            for ty in 0..4 {
                for tx in 0..4 {
                    let x = bx * 4 + tx;
                    let y = by * 4 + ty;
                    if x < width as usize && y < height as usize {
                        out[y * width as usize + x] = texels[ty * 4 + tx];
                    }
                }
            }
        }
    }
    Ok(out)
}

// ----------------------------------------------------------------
// Command-buffer error recovery
// ----------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandBufferState10 {
    NotEnqueued,
    Enqueued,
    Committed,
    Scheduled,
    Completed,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandError10 {
    OutOfMemory,
    InvalidResource(String),
    PageFault,
    Timeout,
    Internal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandKind10 {
    Draw,
    Dispatch,
    Blit,
    Copy,
}

/// One encoded command and the resources it references.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedCommand10 {
    pub name: String,
    pub kind: CommandKind10,
    pub resources: Vec<String>,
}

/// A command buffer with the MTLCommandBuffer lifecycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandBuffer10 {
    pub state: CommandBufferState10,
    pub commands: Vec<EncodedCommand10>,
    pub error: Option<CommandError10>,
}

impl CommandBuffer10 {
    pub fn new10() -> CommandBuffer10 {
        CommandBuffer10 {
            state: CommandBufferState10::NotEnqueued,
            commands: Vec::new(),
            error: None,
        }
    }

    pub fn encode10(&mut self, command: EncodedCommand10) -> Round10Result<()> {
        if self.state != CommandBufferState10::NotEnqueued {
            return Err(err_buffer("encoding after enqueue"));
        }
        self.commands.push(command);
        Ok(())
    }

    pub fn enqueue10(&mut self) -> Round10Result<()> {
        if self.state != CommandBufferState10::NotEnqueued {
            return Err(err_buffer("enqueue from wrong state"));
        }
        self.state = CommandBufferState10::Enqueued;
        Ok(())
    }

    pub fn commit10(&mut self) -> Round10Result<()> {
        if self.state != CommandBufferState10::Enqueued {
            return Err(err_buffer("commit before enqueue"));
        }
        self.state = CommandBufferState10::Committed;
        Ok(())
    }

    pub fn schedule10(&mut self) -> Round10Result<()> {
        if self.state != CommandBufferState10::Committed {
            return Err(err_buffer("schedule before commit"));
        }
        self.state = CommandBufferState10::Scheduled;
        Ok(())
    }

    pub fn complete10(&mut self, error: Option<CommandError10>) -> Round10Result<()> {
        if self.state != CommandBufferState10::Scheduled {
            return Err(err_buffer("completion before schedule"));
        }
        match error {
            None => self.state = CommandBufferState10::Completed,
            Some(e) => {
                self.state = CommandBufferState10::Error;
                self.error = Some(e);
            }
        }
        Ok(())
    }

    fn all_resources10(&self) -> Vec<String> {
        let mut resources: Vec<String> = Vec::new();
        for command in &self.commands {
            for resource in &command.resources {
                if !resources.contains(resource) {
                    resources.push(resource.clone());
                }
            }
        }
        resources
    }
}

/// How to recover from a command-buffer error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryPlan10 {
    pub retryable: bool,
    /// Indices of commands to drop before re-encoding.
    pub drop_commands: Vec<usize>,
    /// Resources whose residency must be revalidated.
    pub revalidate_resources: Vec<String>,
    pub reason: String,
}

/// Plan recovery for a buffer in the Error state.
pub fn plan_recovery10(buffer: &CommandBuffer10) -> Round10Result<RecoveryPlan10> {
    if buffer.state != CommandBufferState10::Error {
        return Err(err_buffer("recovery planned outside the Error state"));
    }
    let error = buffer
        .error
        .as_ref()
        .ok_or_else(|| err_buffer("Error state without an error"))?;
    let plan = match error {
        CommandError10::OutOfMemory => RecoveryPlan10 {
            retryable: true,
            drop_commands: Vec::new(),
            revalidate_resources: buffer.all_resources10(),
            reason: "out of memory: shed resident resources, revalidate, retry".to_string(),
        },
        CommandError10::InvalidResource(name) => {
            let drop_commands: Vec<usize> = buffer
                .commands
                .iter()
                .enumerate()
                .filter(|(_, c)| c.resources.contains(name))
                .map(|(i, _)| i)
                .collect();
            let mut revalidate: Vec<String> = Vec::new();
            for (i, command) in buffer.commands.iter().enumerate() {
                if drop_commands.contains(&i) {
                    continue;
                }
                for resource in &command.resources {
                    if !revalidate.contains(resource) {
                        revalidate.push(resource.clone());
                    }
                }
            }
            RecoveryPlan10 {
                retryable: true,
                drop_commands,
                revalidate_resources: revalidate,
                reason: format!("invalid resource {name}: drop referencing commands, retry"),
            }
        }
        CommandError10::Timeout => RecoveryPlan10 {
            retryable: true,
            drop_commands: Vec::new(),
            revalidate_resources: buffer.all_resources10(),
            reason: "GPU timeout: revalidate residency and retry".to_string(),
        },
        CommandError10::PageFault => RecoveryPlan10 {
            retryable: false,
            drop_commands: Vec::new(),
            revalidate_resources: Vec::new(),
            reason: "page fault: device state is not recoverable".to_string(),
        },
        CommandError10::Internal => RecoveryPlan10 {
            retryable: false,
            drop_commands: Vec::new(),
            revalidate_resources: Vec::new(),
            reason: "internal error: device state is not recoverable".to_string(),
        },
    };
    Ok(plan)
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_pass_transient_and_bandwidth10() {
        let mut color = Attachment10::color10(RenderFormat10::Bgra8Unorm);
        color.presented = true;
        let mut depth = Attachment10::color10(RenderFormat10::Depth32Float);
        depth.used_later = false;
        let plan = plan_render_pass10(100, 100, &[color], Some(&depth), None).unwrap();
        assert_eq!(plan.color_store, vec![StoreAction10::Store]);
        // Unused depth stores DontCare: no store bandwidth.
        assert_eq!(plan.depth_store, Some(StoreAction10::DontCare));
        assert_eq!(plan.tile_bytes, 100 * 100 * 4 * 2);
        assert_eq!(plan.load_bytes, 0);
        assert_eq!(plan.store_bytes, 100 * 100 * 4);
        assert_eq!(plan.total_bandwidth, plan.store_bytes);
        assert!(plan.issues.is_empty(), "{:?}", plan.issues);
    }

    #[test]
    fn render_pass_resolve_rules10() {
        let mut color = Attachment10::color10(RenderFormat10::Rgba8Unorm);
        color.sample_count = 4;
        color.store_action = StoreAction10::MultisampleResolve;
        color.has_resolve_target = true;
        let plan = plan_render_pass10(64, 64, &[color], None, None).unwrap();
        assert_eq!(plan.color_store, vec![StoreAction10::MultisampleResolve]);
        assert_eq!(plan.store_bytes, 0);
        assert_eq!(plan.resolve_bytes, 64 * 64 * 4);
        assert_eq!(plan.tile_bytes, 64 * 64 * 4 * 4);

        // Resolve without a target downgrades to Store.
        color.has_resolve_target = false;
        let plan = plan_render_pass10(64, 64, &[color], None, None).unwrap();
        assert_eq!(plan.color_store, vec![StoreAction10::Store]);
        assert!(plan.issues.iter().any(|i| i.contains("without a target")));

        // Resolve at sample count 1 downgrades too.
        color.sample_count = 1;
        color.has_resolve_target = true;
        let plan = plan_render_pass10(64, 64, &[color], None, None).unwrap();
        assert_eq!(plan.color_store, vec![StoreAction10::Store]);
        assert!(plan.issues.iter().any(|i| i.contains("sample count")));

        // Load of an uninitialized attachment is flagged but
        // still charged.
        color.store_action = StoreAction10::Store;
        color.load_action = LoadAction10::Load;
        color.has_prior_contents = false;
        let plan = plan_render_pass10(64, 64, &[color], None, None).unwrap();
        assert_eq!(plan.load_bytes, 64 * 64 * 4);
        assert!(plan.issues.iter().any(|i| i.contains("uninitialized")));

        assert!(plan_render_pass10(0, 64, &[color], None, None).is_err());
        assert!(plan_render_pass10(64, 64, &[], None, None).is_err());
    }

    #[test]
    fn render_pass_tile_budget10() {
        // 4x RGBA16F at 4 samples: 32x32 tile = 128 KiB.
        let mut color = Attachment10::color10(RenderFormat10::Rgba16Float);
        color.sample_count = 4;
        let plan = plan_render_pass10(256, 256, &[color; 4], None, None).unwrap();
        assert!(plan.issues.iter().any(|i| i.contains("tile")), "{:?}", plan.issues);
        // One RGBA8 target fits easily.
        let color = Attachment10::color10(RenderFormat10::Rgba8Unorm);
        let plan = plan_render_pass10(256, 256, &[color], None, None).unwrap();
        assert!(plan.issues.is_empty());
    }

    fn limits10() -> ComputeLimits10 {
        ComputeLimits10 {
            max_threads_per_threadgroup: 256,
            execution_width: 32,
            max_threadgroup_memory: 32768,
            static_memory: 0,
            memory_per_thread: 0,
            max_threadgroups_per_dimension: 65535,
        }
    }

    #[test]
    fn threadgroup_negotiation10() {
        let plan = negotiate_threadgroups10(&limits10(), (1000, 1, 1), false).unwrap();
        assert_eq!(plan.threadgroup, (256, 1, 1));
        assert_eq!(plan.threadgroups, (4, 1, 1));
        assert_eq!(plan.wasted_threads, 24);
        assert_eq!(plan.occupancy_permille, 1000);

        let plan = negotiate_threadgroups10(&limits10(), (1000, 1, 1), true).unwrap();
        assert_eq!(plan.wasted_threads, 0);
        assert!(plan.non_uniform);

        // Width snaps to an execution-width multiple.
        let plan = negotiate_threadgroups10(&limits10(), (100, 100, 1), false).unwrap();
        assert_eq!(plan.threadgroup, (96, 2, 1));
        assert_eq!(plan.threads_per_threadgroup, 192);

        // Memory per thread caps the group at 128.
        let mut limits = limits10();
        limits.memory_per_thread = 64;
        limits.max_threadgroup_memory = 8192;
        assert_eq!(limits.thread_cap10(), 128);
        let plan = negotiate_threadgroups10(&limits, (512, 1, 1), false).unwrap();
        assert_eq!(plan.threadgroup, (128, 1, 1));
        assert_eq!(plan.threadgroups, (4, 1, 1));

        // 3D grid fills x, then y, then z.
        let plan = negotiate_threadgroups10(&limits10(), (64, 64, 64), false).unwrap();
        assert_eq!(plan.threadgroup, (64, 4, 1));
        assert_eq!(plan.threadgroups, (1, 16, 64));
    }

    #[test]
    fn threadgroup_errors10() {
        assert!(negotiate_threadgroups10(&limits10(), (0, 1, 1), false).is_err());
        let mut limits = limits10();
        limits.memory_per_thread = 64;
        limits.max_threadgroup_memory = 32;
        assert!(negotiate_threadgroups10(&limits, (8, 1, 1), false).is_err());
        let mut limits = limits10();
        limits.max_threadgroups_per_dimension = 2;
        assert!(negotiate_threadgroups10(&limits, (100000, 1, 1), false).is_err());
    }

    fn bc1_block10(c0: u16, c1: u16, indices: u32) -> [u8; 8] {
        let mut block = [0u8; 8];
        block[0..2].copy_from_slice(&c0.to_le_bytes());
        block[2..4].copy_from_slice(&c1.to_le_bytes());
        block[4..8].copy_from_slice(&indices.to_le_bytes());
        block
    }

    #[test]
    fn bc1_decode10() {
        // Red (0xF800) to blue (0x001F), four-color mode.
        let indices = 0b1110_0100_1110_0100_1110_0100_1110_0100u32;
        let texels = decode_bc1_10(&bc1_block10(0xF800, 0x001F, indices)).unwrap();
        assert_eq!(texels[0], [255, 0, 0, 255]);
        assert_eq!(texels[1], [0, 0, 255, 255]);
        assert_eq!(texels[2], [170, 0, 85, 255]);
        assert_eq!(texels[3], [85, 0, 170, 255]);
        // Three-color mode: index 3 is transparent.
        let texels = decode_bc1_10(&bc1_block10(0x0000, 0xFFFF, 0xFFFF_FFFF)).unwrap();
        assert_eq!(texels[0], [0, 0, 0, 0]);
        let texels = decode_bc1_10(&bc1_block10(0x0000, 0xFFFF, 0xAAAA_AAAA)).unwrap();
        assert_eq!(texels[0], [127, 127, 127, 255]);
        assert!(decode_bc1_10(&[0u8; 4]).is_err());
    }

    #[test]
    fn bc3_bc4_bc5_decode10() {
        // Alpha endpoints 255 -> 0: table index 2 = 218.
        let mut block = [0u8; 16];
        block[0] = 255;
        block[1] = 0;
        // Texel 0 uses index 2, the rest index 0.
        block[2] = 0b010;
        block[8..16].copy_from_slice(&bc1_block10(0xFFFF, 0x0000, 0));
        let texels = decode_bc3_10(&block).unwrap();
        assert_eq!(texels[0], [255, 255, 255, 218]);
        assert_eq!(texels[1], [255, 255, 255, 255]);
        // a0 < a1: index 6 is 0, index 7 is 255.
        let mut block = [0u8; 16];
        block[0] = 0;
        block[1] = 255;
        block[2] = 0b110; // texel 0 -> index 6
        block[8..16].copy_from_slice(&bc1_block10(0xFFFF, 0x0000, 0));
        let texels = decode_bc3_10(&block).unwrap();
        assert_eq!(texels[0][3], 0);

        let mut block = [0u8; 8];
        block[0] = 200;
        block[1] = 100;
        let texels = decode_bc4_10(&block).unwrap();
        assert_eq!(texels[0], [200, 0, 0, 255]);

        let mut block = [0u8; 16];
        block[0] = 10;
        block[8] = 20;
        let texels = decode_bc5_10(&block).unwrap();
        assert_eq!(texels[0], [10, 20, 0, 255]);
    }

    #[test]
    fn bc_image_decode10() {
        // 84x4 BC1 image = 21 blocks of solid red.
        let block = bc1_block10(0xF800, 0x001F, 0);
        let mut data = Vec::new();
        for _ in 0..21 {
            data.extend_from_slice(&block);
        }
        let pixels = decode_bc_image10(BcFormat10::Bc1, &data, 84, 4).unwrap();
        assert_eq!(pixels.len(), 84 * 4);
        assert!(pixels.iter().all(|p| *p == [255, 0, 0, 255]));
        // Edge clipping: 6x2 image from 2 blocks.
        let mut data = Vec::new();
        data.extend_from_slice(&bc1_block10(0xF800, 0x001F, 0));
        data.extend_from_slice(&bc1_block10(0x001F, 0xF800, 0));
        let pixels = decode_bc_image10(BcFormat10::Bc1, &data, 6, 2).unwrap();
        assert_eq!(pixels[0], [255, 0, 0, 255]);
        assert_eq!(pixels[5], [0, 0, 255, 255]);
        assert!(decode_bc_image10(BcFormat10::Bc1, &data[..8], 6, 2).is_err());
    }

    fn scheduled_buffer10() -> CommandBuffer10 {
        let mut buffer = CommandBuffer10::new10();
        buffer
            .encode10(EncodedCommand10 {
                name: "draw".to_string(),
                kind: CommandKind10::Draw,
                resources: vec!["vb".to_string(), "tex".to_string()],
            })
            .unwrap();
        buffer
            .encode10(EncodedCommand10 {
                name: "copy".to_string(),
                kind: CommandKind10::Copy,
                resources: vec!["tex".to_string()],
            })
            .unwrap();
        buffer.enqueue10().unwrap();
        buffer.commit10().unwrap();
        buffer.schedule10().unwrap();
        buffer
    }

    #[test]
    fn command_buffer_lifecycle10() {
        let mut buffer = CommandBuffer10::new10();
        assert!(buffer.commit10().is_err());
        assert!(buffer.schedule10().is_err());
        assert!(buffer.complete10(None).is_err());
        buffer.enqueue10().unwrap();
        assert!(buffer
            .encode10(EncodedCommand10 {
                name: "late".to_string(),
                kind: CommandKind10::Draw,
                resources: vec![],
            })
            .is_err());
        buffer.commit10().unwrap();
        buffer.schedule10().unwrap();
        buffer.complete10(None).unwrap();
        assert_eq!(buffer.state, CommandBufferState10::Completed);
        assert!(plan_recovery10(&buffer).is_err());
    }

    #[test]
    fn command_buffer_recovery10() {
        let mut buffer = scheduled_buffer10();
        buffer
            .complete10(Some(CommandError10::InvalidResource("tex".to_string())))
            .unwrap();
        let plan = plan_recovery10(&buffer).unwrap();
        assert!(plan.retryable);
        assert_eq!(plan.drop_commands, vec![0, 1]);
        assert!(plan.revalidate_resources.is_empty());

        let mut buffer = scheduled_buffer10();
        buffer
            .complete10(Some(CommandError10::InvalidResource("vb".to_string())))
            .unwrap();
        let plan = plan_recovery10(&buffer).unwrap();
        assert_eq!(plan.drop_commands, vec![0]);
        assert_eq!(plan.revalidate_resources, vec!["tex".to_string()]);

        let mut buffer = scheduled_buffer10();
        buffer.complete10(Some(CommandError10::OutOfMemory)).unwrap();
        let plan = plan_recovery10(&buffer).unwrap();
        assert!(plan.retryable);
        assert!(plan.drop_commands.is_empty());
        assert_eq!(plan.revalidate_resources.len(), 2);

        let mut buffer = scheduled_buffer10();
        buffer.complete10(Some(CommandError10::PageFault)).unwrap();
        let plan = plan_recovery10(&buffer).unwrap();
        assert!(!plan.retryable);
    }
}
