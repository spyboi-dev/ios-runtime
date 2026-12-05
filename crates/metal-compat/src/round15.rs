//! Round 15: compute threadgroup sizing, render-pass attachment
//! lifetimes, sampler filtering, and blit execution.

use std::collections::{HashMap, HashSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round15Error {
    Compute(String),
    Pass(String),
    Sampler(String),
    Blit(String),
}

impl fmt::Display for Round15Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round15Error::Compute(m) => write!(f, "compute: {m}"),
            Round15Error::Pass(m) => write!(f, "render pass: {m}"),
            Round15Error::Sampler(m) => write!(f, "sampler: {m}"),
            Round15Error::Blit(m) => write!(f, "blit: {m}"),
        }
    }
}

impl std::error::Error for Round15Error {}

pub type Round15Result<T> = Result<T, Round15Error>;

fn err_compute(msg: &str) -> Round15Error {
    Round15Error::Compute(msg.to_string())
}
fn err_pass(msg: &str) -> Round15Error {
    Round15Error::Pass(msg.to_string())
}
fn err_sampler(msg: &str) -> Round15Error {
    Round15Error::Sampler(msg.to_string())
}
fn err_blit(msg: &str) -> Round15Error {
    Round15Error::Blit(msg.to_string())
}

fn ceil_div(a: u64, b: u64) -> u64 {
    a.div_ceil(b)
}

// ---------------------------------------------------------------------
// Compute pipeline threadgroup sizing

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadgroupShape15 {
    pub x: u32,
    pub y: u32,
    pub z: u32,
}

impl ThreadgroupShape15 {
    pub fn total(&self) -> u32 {
        self.x * self.y * self.z
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ComputeKernel15 {
    pub simd_width: u32,
    pub max_threads_per_group: u32,
    pub max_threadgroup_memory: u64,
    pub registers_per_thread: u32,
    pub static_threadgroup_memory: u64,
    pub dynamic_memory_per_thread: u64,
    pub max_threads_per_core: u32,
    pub max_registers_per_core: u32,
    pub threadgroup_memory_per_core: u64,
    pub max_groups_per_core: u32,
}

impl Default for ComputeKernel15 {
    fn default() -> Self {
        ComputeKernel15 {
            simd_width: 32,
            max_threads_per_group: 1024,
            max_threadgroup_memory: 32 * 1024,
            registers_per_thread: 32,
            static_threadgroup_memory: 0,
            dynamic_memory_per_thread: 0,
            max_threads_per_core: 2048,
            max_registers_per_core: 65536,
            threadgroup_memory_per_core: 64 * 1024,
            max_groups_per_core: 32,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ComputePlan15 {
    pub shape: ThreadgroupShape15,
    pub groups: [u64; 3],
    pub total_groups: u64,
    pub launched_threads: u64,
    pub active_threads: u64,
    pub wasted_threads: u64,
    pub groups_per_core: u32,
    pub resident_threads_per_core: u32,
    pub occupancy: f64,
    pub threadgroup_memory: u64,
}

fn occupancy_for(kernel: &ComputeKernel15, shape: ThreadgroupShape15) -> Option<(u32, u32, u64)> {
    let threads = shape.total();
    if threads == 0 || threads > kernel.max_threads_per_group {
        return None;
    }
    let memory = kernel
        .static_threadgroup_memory
        .checked_add(kernel.dynamic_memory_per_thread.checked_mul(threads as u64)?)?;
    if memory > kernel.max_threadgroup_memory {
        return None;
    }
    let mut groups = kernel.max_groups_per_core;
    groups = groups.min(kernel.max_threads_per_core / threads);
    if kernel.registers_per_thread > 0 {
        groups = groups.min(kernel.max_registers_per_core / (kernel.registers_per_thread * threads));
    }
    if memory > 0 {
        groups = groups.min((kernel.threadgroup_memory_per_core / memory) as u32);
    }
    if groups == 0 {
        return None;
    }
    Some((groups, groups * threads, memory))
}

/// Choose a threadgroup shape for a grid. The search prefers the
/// highest resident-thread occupancy, then the least launched-thread
/// waste, then the widest x dimension.
pub fn plan_compute15(kernel: &ComputeKernel15, grid: [u64; 3]) -> Round15Result<ComputePlan15> {
    if kernel.simd_width == 0 || kernel.max_threads_per_group == 0 {
        return Err(err_compute("kernel thread limits must be positive"));
    }
    if grid.contains(&0) {
        return Err(err_compute("compute grid dimensions must be positive"));
    }
    let active_threads = grid.iter().product::<u64>();
    let mut best: Option<ComputePlan15> = None;
    let mut x = kernel.simd_width;
    while x <= kernel.max_threads_per_group {
        for y in [1u32, 2, 4, 8, 16, 32] {
            for z in [1u32, 2, 4, 8] {
                let shape = ThreadgroupShape15 { x, y, z };
                if shape.total() > kernel.max_threads_per_group {
                    continue;
                }
                let Some((groups_per_core, resident, memory)) = occupancy_for(kernel, shape) else {
                    continue;
                };
                let groups = [
                    ceil_div(grid[0], x as u64),
                    ceil_div(grid[1], y as u64),
                    ceil_div(grid[2], z as u64),
                ];
                let total_groups = groups.iter().product::<u64>();
                let launched = total_groups * shape.total() as u64;
                let candidate = ComputePlan15 {
                    shape,
                    groups,
                    total_groups,
                    launched_threads: launched,
                    active_threads,
                    wasted_threads: launched - active_threads,
                    groups_per_core,
                    resident_threads_per_core: resident,
                    occupancy: resident as f64 / kernel.max_threads_per_core as f64,
                    threadgroup_memory: memory,
                };
                let better = match &best {
                    None => true,
                    Some(current) => {
                        candidate.resident_threads_per_core > current.resident_threads_per_core
                            || (candidate.resident_threads_per_core == current.resident_threads_per_core
                                && (candidate.wasted_threads < current.wasted_threads
                                    || (candidate.wasted_threads == current.wasted_threads
                                        && candidate.shape.x > current.shape.x)))
                    }
                };
                if better {
                    best = Some(candidate);
                }
            }
        }
        x += kernel.simd_width;
    }
    best.ok_or_else(|| err_compute("no threadgroup shape fits the kernel limits"))
}

pub fn indirect_groups15(plan: &ComputePlan15) -> [u32; 3] {
    [
        plan.groups[0].min(u32::MAX as u64) as u32,
        plan.groups[1].min(u32::MAX as u64) as u32,
        plan.groups[2].min(u32::MAX as u64) as u32,
    ]
}

// ---------------------------------------------------------------------
// Render-pass attachment lifetimes and transient aliasing

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadAction15 {
    Load,
    Clear,
    DontCare,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreAction15 {
    Store,
    Discard,
    Resolve,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Attachment15 {
    pub id: String,
    pub bytes: u64,
    pub transient: bool,
    pub initial_contents: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AttachmentUse15 {
    pub attachment: String,
    pub load: LoadAction15,
    pub store: StoreAction15,
    pub resolve_target: Option<String>,
}

impl AttachmentUse15 {
    pub fn new(attachment: &str, load: LoadAction15, store: StoreAction15) -> Self {
        AttachmentUse15 {
            attachment: attachment.to_string(),
            load,
            store,
            resolve_target: None,
        }
    }

    pub fn resolving(mut self, target: &str) -> Self {
        self.store = StoreAction15::Resolve;
        self.resolve_target = Some(target.to_string());
        self
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RenderPass15 {
    pub id: String,
    pub uses: Vec<AttachmentUse15>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AttachmentAllocation15 {
    pub attachment: String,
    pub slot: Option<usize>,
    pub first_pass: Option<usize>,
    pub last_pass: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RenderPassPlan15 {
    pub allocations: Vec<AttachmentAllocation15>,
    pub transient_slots: Vec<u64>,
    pub peak_transient_bytes: u64,
    pub unaliased_transient_bytes: u64,
    pub load_bytes: u64,
    pub store_bytes: u64,
    pub resolve_bytes: u64,
}

pub fn plan_render_passes15(
    attachments: &[Attachment15],
    passes: &[RenderPass15],
) -> Round15Result<RenderPassPlan15> {
    let mut by_id: HashMap<&str, &Attachment15> = HashMap::new();
    for attachment in attachments {
        if attachment.id.trim().is_empty() || attachment.bytes == 0 {
            return Err(err_pass("attachment needs an id and positive size"));
        }
        if by_id.insert(&attachment.id, attachment).is_some() {
            return Err(err_pass(&format!("duplicate attachment {}", attachment.id)));
        }
    }
    let mut pass_ids = HashSet::new();
    let mut contents: HashMap<&str, bool> = attachments
        .iter()
        .map(|a| (a.id.as_str(), a.initial_contents))
        .collect();
    let mut first: HashMap<&str, usize> = HashMap::new();
    let mut last: HashMap<&str, usize> = HashMap::new();
    let mut load_bytes = 0u64;
    let mut store_bytes = 0u64;
    let mut resolve_bytes = 0u64;

    for (pass_index, pass) in passes.iter().enumerate() {
        if pass.id.trim().is_empty() || !pass_ids.insert(pass.id.clone()) {
            return Err(err_pass("render pass ids must be unique and non-empty"));
        }
        let mut used = HashSet::new();
        let mut resolved_targets = Vec::new();
        for usage in &pass.uses {
            let attachment = by_id
                .get(usage.attachment.as_str())
                .ok_or_else(|| err_pass(&format!("unknown attachment {}", usage.attachment)))?;
            if !used.insert(usage.attachment.clone()) {
                return Err(err_pass(&format!(
                    "pass {} uses attachment {} twice",
                    pass.id, usage.attachment
                )));
            }
            first.entry(&attachment.id).or_insert(pass_index);
            last.insert(&attachment.id, pass_index);
            if usage.load == LoadAction15::Load {
                if !contents[attachment.id.as_str()] {
                    return Err(err_pass(&format!(
                        "pass {} loads uninitialized attachment {}",
                        pass.id, attachment.id
                    )));
                }
                load_bytes += attachment.bytes;
            }
            match usage.store {
                StoreAction15::Store => {
                    store_bytes += attachment.bytes;
                    contents.insert(&attachment.id, true);
                }
                StoreAction15::Discard => {
                    contents.insert(&attachment.id, false);
                }
                StoreAction15::Resolve => {
                    let target_id = usage
                        .resolve_target
                        .as_deref()
                        .ok_or_else(|| err_pass("resolve store has no target"))?;
                    let target = by_id
                        .get(target_id)
                        .ok_or_else(|| err_pass(&format!("unknown resolve target {target_id}")))?;
                    if target.id == attachment.id {
                        return Err(err_pass("resolve target is the source attachment"));
                    }
                    first.entry(&target.id).or_insert(pass_index);
                    last.insert(&target.id, pass_index);
                    resolve_bytes += target.bytes;
                    store_bytes += target.bytes;
                    resolved_targets.push(target.id.as_str());
                    contents.insert(&attachment.id, false);
                }
            }
        }
        for target in resolved_targets {
            contents.insert(target, true);
        }
    }

    // First-fit aliasing over pass lifetimes. Lifetimes that touch
    // in the same pass overlap; a slot frees after its last pass.
    let mut transient: Vec<&Attachment15> = attachments
        .iter()
        .filter(|a| a.transient && first.contains_key(a.id.as_str()))
        .collect();
    transient.sort_by_key(|a| (first[a.id.as_str()], last[a.id.as_str()], a.id.clone()));
    let mut slots: Vec<(u64, usize)> = Vec::new(); // (bytes, last pass)
    let mut slot_by_id: HashMap<&str, usize> = HashMap::new();
    for attachment in transient {
        let start = first[attachment.id.as_str()];
        let end = last[attachment.id.as_str()];
        let mut chosen = None;
        for (slot, (_, slot_last)) in slots.iter_mut().enumerate() {
            if *slot_last < start {
                chosen = Some(slot);
                break;
            }
        }
        let slot = match chosen {
            Some(slot) => {
                slots[slot].0 = slots[slot].0.max(attachment.bytes);
                slots[slot].1 = end;
                slot
            }
            None => {
                slots.push((attachment.bytes, end));
                slots.len() - 1
            }
        };
        slot_by_id.insert(&attachment.id, slot);
    }

    let allocations = attachments
        .iter()
        .map(|a| AttachmentAllocation15 {
            attachment: a.id.clone(),
            slot: slot_by_id.get(a.id.as_str()).copied(),
            first_pass: first.get(a.id.as_str()).copied(),
            last_pass: last.get(a.id.as_str()).copied(),
        })
        .collect();
    let transient_slots: Vec<u64> = slots.into_iter().map(|(bytes, _)| bytes).collect();
    Ok(RenderPassPlan15 {
        allocations,
        peak_transient_bytes: transient_slots.iter().sum(),
        unaliased_transient_bytes: attachments
            .iter()
            .filter(|a| a.transient && first.contains_key(a.id.as_str()))
            .map(|a| a.bytes)
            .sum(),
        transient_slots,
        load_bytes,
        store_bytes,
        resolve_bytes,
    })
}

// ---------------------------------------------------------------------
// Sampler filtering, mip selection, anisotropy, and shadow compare

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressMode15 {
    ClampToEdge,
    Repeat,
    MirrorRepeat,
    ClampToBorder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter15 {
    Nearest,
    Linear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compare15 {
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Equal,
    NotEqual,
    Always,
    Never,
}

impl Compare15 {
    fn passes(&self, reference: f32, depth: f32) -> bool {
        match self {
            Compare15::Less => reference < depth,
            Compare15::LessEqual => reference <= depth,
            Compare15::Greater => reference > depth,
            Compare15::GreaterEqual => reference >= depth,
            Compare15::Equal => reference == depth,
            Compare15::NotEqual => reference != depth,
            Compare15::Always => true,
            Compare15::Never => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Texture15 {
    pub width: u32,
    pub height: u32,
    pub levels: Vec<Vec<[f32; 4]>>,
}

impl Texture15 {
    pub fn new(width: u32, height: u32, levels: Vec<Vec<[f32; 4]>>) -> Round15Result<Self> {
        if width == 0 || height == 0 || levels.is_empty() {
            return Err(err_sampler("texture needs positive dimensions and a base level"));
        }
        for (level, pixels) in levels.iter().enumerate() {
            let w = (width >> level).max(1) as usize;
            let h = (height >> level).max(1) as usize;
            if pixels.len() != w * h {
                return Err(err_sampler("texture mip level has the wrong texel count"));
            }
            if pixels.iter().flatten().any(|v| !v.is_finite()) {
                return Err(err_sampler("texture texels must be finite"));
            }
        }
        Ok(Texture15 { width, height, levels })
    }

    fn level_size(&self, level: usize) -> (u32, u32) {
        (
            (self.width >> level).max(1),
            (self.height >> level).max(1),
        )
    }

    fn texel(&self, level: usize, x: u32, y: u32) -> [f32; 4] {
        let (w, _) = self.level_size(level);
        self.levels[level][y as usize * w as usize + x as usize]
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sampler15 {
    pub min_filter: Filter15,
    pub mag_filter: Filter15,
    pub mip_filter: Option<Filter15>,
    pub address_s: AddressMode15,
    pub address_t: AddressMode15,
    pub lod_bias: f32,
    pub min_lod: f32,
    pub max_lod: f32,
    pub max_anisotropy: u32,
    pub border: [f32; 4],
    pub compare: Option<Compare15>,
}

impl Default for Sampler15 {
    fn default() -> Self {
        Sampler15 {
            min_filter: Filter15::Linear,
            mag_filter: Filter15::Linear,
            mip_filter: Some(Filter15::Linear),
            address_s: AddressMode15::ClampToEdge,
            address_t: AddressMode15::ClampToEdge,
            lod_bias: 0.0,
            min_lod: 0.0,
            max_lod: 100.0,
            max_anisotropy: 1,
            border: [0.0; 4],
            compare: None,
        }
    }
}

impl Sampler15 {
    fn validate(&self) -> Round15Result<()> {
        if ![self.lod_bias, self.min_lod, self.max_lod].iter().all(|v| v.is_finite())
            || self.min_lod < 0.0
            || self.max_lod < self.min_lod
        {
            return Err(err_sampler("sampler LOD range is invalid"));
        }
        if self.max_anisotropy == 0 || self.max_anisotropy > 16 {
            return Err(err_sampler("max anisotropy must be within 1..=16"));
        }
        if self.border.iter().any(|v| !v.is_finite()) {
            return Err(err_sampler("border color must be finite"));
        }
        Ok(())
    }

    fn map_coord(coord: i32, size: u32, mode: AddressMode15) -> Option<u32> {
        let size_i = size as i32;
        match mode {
            AddressMode15::ClampToEdge => Some(coord.clamp(0, size_i - 1) as u32),
            AddressMode15::Repeat => Some(coord.rem_euclid(size_i) as u32),
            AddressMode15::MirrorRepeat => {
                if size == 1 {
                    return Some(0);
                }
                let period = 2 * size_i;
                let m = coord.rem_euclid(period);
                Some(if m < size_i { m } else { period - 1 - m } as u32)
            }
            AddressMode15::ClampToBorder => {
                if coord < 0 || coord >= size_i {
                    None
                } else {
                    Some(coord as u32)
                }
            }
        }
    }

    fn fetch(&self, texture: &Texture15, level: usize, x: i32, y: i32) -> [f32; 4] {
        let (w, h) = texture.level_size(level);
        match (
            Self::map_coord(x, w, self.address_s),
            Self::map_coord(y, h, self.address_t),
        ) {
            (Some(x), Some(y)) => texture.texel(level, x, y),
            _ => self.border,
        }
    }

    fn sample_level(&self, texture: &Texture15, level: usize, u: f32, v: f32, filter: Filter15) -> [f32; 4] {
        let (w, h) = texture.level_size(level);
        match filter {
            Filter15::Nearest => {
                let x = (u * w as f32).floor() as i32;
                let y = (v * h as f32).floor() as i32;
                self.fetch(texture, level, x, y)
            }
            Filter15::Linear => {
                let x = u * w as f32 - 0.5;
                let y = v * h as f32 - 0.5;
                let x0 = x.floor() as i32;
                let y0 = y.floor() as i32;
                let fx = x - x0 as f32;
                let fy = y - y0 as f32;
                let mut out = [0.0; 4];
                for (dx, dy, weight) in [
                    (0, 0, (1.0 - fx) * (1.0 - fy)),
                    (1, 0, fx * (1.0 - fy)),
                    (0, 1, (1.0 - fx) * fy),
                    (1, 1, fx * fy),
                ] {
                    let texel = self.fetch(texture, level, x0 + dx, y0 + dy);
                    for channel in 0..4 {
                        out[channel] += texel[channel] * weight;
                    }
                }
                out
            }
        }
    }

    pub fn lod15(&self, texture: &Texture15, derivatives: [f32; 4]) -> Round15Result<f32> {
        self.validate()?;
        if derivatives.iter().any(|v| !v.is_finite()) {
            return Err(err_sampler("texture derivatives must be finite"));
        }
        let rho_x = ((derivatives[0] * texture.width as f32).powi(2)
            + (derivatives[1] * texture.height as f32).powi(2))
        .sqrt();
        let rho_y = ((derivatives[2] * texture.width as f32).powi(2)
            + (derivatives[3] * texture.height as f32).powi(2))
        .sqrt();
        let rho = rho_x.max(rho_y);
        let lod = if rho <= 0.0 { 0.0 } else { rho.log2() } + self.lod_bias;
        Ok(lod.clamp(self.min_lod, self.max_lod.min((texture.levels.len() - 1) as f32)))
    }

    fn sample_lod(&self, texture: &Texture15, u: f32, v: f32, lod: f32) -> [f32; 4] {
        if lod <= 0.0 {
            return self.sample_level(texture, 0, u, v, self.mag_filter);
        }
        let max_level = texture.levels.len() - 1;
        match self.mip_filter {
            None => self.sample_level(texture, 0, u, v, self.min_filter),
            Some(Filter15::Nearest) => {
                let level = (lod.round() as usize).min(max_level);
                self.sample_level(texture, level, u, v, self.min_filter)
            }
            Some(Filter15::Linear) => {
                let low = (lod.floor() as usize).min(max_level);
                let high = (low + 1).min(max_level);
                let fraction = lod - lod.floor();
                let a = self.sample_level(texture, low, u, v, self.min_filter);
                let b = self.sample_level(texture, high, u, v, self.min_filter);
                let mut out = [0.0; 4];
                for channel in 0..4 {
                    out[channel] = a[channel] * (1.0 - fraction) + b[channel] * fraction;
                }
                out
            }
        }
    }

    /// Sample with derivatives `(dudx, dvdx, dudy, dvdy)`.
    /// Anisotropic sampling averages taps along the major axis at
    /// the minor-axis LOD.
    pub fn sample15(&self, texture: &Texture15, u: f32, v: f32, derivatives: [f32; 4]) -> Round15Result<[f32; 4]> {
        if !u.is_finite() || !v.is_finite() {
            return Err(err_sampler("texture coordinates must be finite"));
        }
        let lod = self.lod15(texture, derivatives)?;
        let rho_x = ((derivatives[0] * texture.width as f32).powi(2)
            + (derivatives[1] * texture.height as f32).powi(2))
        .sqrt();
        let rho_y = ((derivatives[2] * texture.width as f32).powi(2)
            + (derivatives[3] * texture.height as f32).powi(2))
        .sqrt();
        let major = rho_x.max(rho_y);
        let minor = rho_x.min(rho_y);
        if self.max_anisotropy <= 1 || minor <= 0.0 || major <= minor {
            return Ok(self.sample_lod(texture, u, v, lod));
        }
        let taps = ((major / minor).ceil() as u32).clamp(2, self.max_anisotropy);
        let minor_lod = (minor.log2() + self.lod_bias)
            .clamp(self.min_lod, self.max_lod.min((texture.levels.len() - 1) as f32));
        let (major_u, major_v) = if rho_x >= rho_y {
            (derivatives[0], derivatives[1])
        } else {
            (derivatives[2], derivatives[3])
        };
        let mut out = [0.0; 4];
        for tap in 0..taps {
            let offset = (tap as f32 + 0.5) / taps as f32 - 0.5;
            let sample = self.sample_lod(texture, u + major_u * offset, v + major_v * offset, minor_lod);
            for channel in 0..4 {
                out[channel] += sample[channel] / taps as f32;
            }
        }
        Ok(out)
    }

    /// 2x2 percentage-closer shadow filtering over the red channel.
    pub fn compare_sample15(
        &self,
        texture: &Texture15,
        u: f32,
        v: f32,
        reference: f32,
        derivatives: [f32; 4],
    ) -> Round15Result<f32> {
        let compare = self
            .compare
            .ok_or_else(|| err_sampler("sampler has no compare function"))?;
        let lod = self.lod15(texture, derivatives)?;
        let level = (lod.round() as usize).min(texture.levels.len() - 1);
        let (w, h) = texture.level_size(level);
        let x = u * w as f32 - 0.5;
        let y = v * h as f32 - 0.5;
        let x0 = x.floor() as i32;
        let y0 = y.floor() as i32;
        let mut passed = 0.0;
        for dy in 0..2 {
            for dx in 0..2 {
                let depth = self.fetch(texture, level, x0 + dx, y0 + dy)[0];
                if compare.passes(reference, depth) {
                    passed += 0.25;
                }
            }
        }
        Ok(passed)
    }
}

// ---------------------------------------------------------------------
// Blit execution over buffers and textures

#[derive(Debug, Clone, PartialEq)]
pub struct BlitLevel15 {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BlitTexture15 {
    pub bytes_per_pixel: u32,
    pub levels: Vec<BlitLevel15>,
}

impl BlitTexture15 {
    fn level_bytes(&self, level: &BlitLevel15) -> usize {
        level.width as usize * level.height as usize * level.depth as usize * self.bytes_per_pixel as usize
    }

    fn validate(&self) -> Round15Result<()> {
        if self.bytes_per_pixel == 0 || self.levels.is_empty() {
            return Err(err_blit("blit texture needs pixels and a base level"));
        }
        for level in &self.levels {
            if level.width == 0 || level.height == 0 || level.depth == 0 || level.pixels.len() != self.level_bytes(level) {
                return Err(err_blit("blit texture level size mismatch"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum BlitOp15 {
    CopyBuffer {
        src: u32,
        src_offset: usize,
        dst: u32,
        dst_offset: usize,
        size: usize,
    },
    FillBuffer {
        buffer: u32,
        offset: usize,
        size: usize,
        value: u8,
    },
    CopyTexture {
        src: u32,
        src_level: usize,
        src_origin: [u32; 3],
        dst: u32,
        dst_level: usize,
        dst_origin: [u32; 3],
        size: [u32; 3],
    },
    FillTexture {
        texture: u32,
        level: usize,
        origin: [u32; 3],
        size: [u32; 3],
        value: u8,
    },
    GenerateMipmaps {
        texture: u32,
    },
}

impl BlitOp15 {
    fn reads(&self) -> Vec<(bool, u32)> {
        match self {
            BlitOp15::CopyBuffer { src, .. } => vec![(false, *src)],
            BlitOp15::CopyTexture { src, .. } => vec![(true, *src)],
            BlitOp15::GenerateMipmaps { texture } => vec![(true, *texture)],
            _ => Vec::new(),
        }
    }

    fn writes(&self) -> Vec<(bool, u32)> {
        match self {
            BlitOp15::CopyBuffer { dst, .. } => vec![(false, *dst)],
            BlitOp15::FillBuffer { buffer, .. } => vec![(false, *buffer)],
            BlitOp15::CopyTexture { dst, .. } => vec![(true, *dst)],
            BlitOp15::FillTexture { texture, .. } => vec![(true, *texture)],
            BlitOp15::GenerateMipmaps { texture } => vec![(true, *texture)],
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BlitStats15 {
    pub operations: usize,
    pub bytes_copied: u64,
    pub bytes_filled: u64,
    pub hazards: usize,
    pub mip_levels_generated: usize,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BlitEngine15 {
    pub buffers: HashMap<u32, Vec<u8>>,
    pub textures: HashMap<u32, BlitTexture15>,
}

impl BlitEngine15 {
    pub fn add_buffer15(&mut self, id: u32, bytes: Vec<u8>) -> Round15Result<()> {
        if self.buffers.insert(id, bytes).is_some() {
            return Err(err_blit("duplicate blit buffer"));
        }
        Ok(())
    }

    pub fn add_texture15(&mut self, id: u32, texture: BlitTexture15) -> Round15Result<()> {
        texture.validate()?;
        if self.textures.insert(id, texture).is_some() {
            return Err(err_blit("duplicate blit texture"));
        }
        Ok(())
    }

    fn region_offsets(
        texture: &BlitTexture15,
        level_index: usize,
        origin: [u32; 3],
        size: [u32; 3],
    ) -> Round15Result<Vec<usize>> {
        let level = texture
            .levels
            .get(level_index)
            .ok_or_else(|| err_blit("blit texture level out of range"))?;
        if size.contains(&0)
            || origin[0] + size[0] > level.width
            || origin[1] + size[1] > level.height
            || origin[2] + size[2] > level.depth
        {
            return Err(err_blit("blit texture region exceeds the level"));
        }
        let bpp = texture.bytes_per_pixel as usize;
        let mut offsets = Vec::new();
        for z in 0..size[2] {
            for y in 0..size[1] {
                for x in 0..size[0] {
                    let index = (((origin[2] + z) * level.height + origin[1] + y) * level.width
                        + origin[0] + x) as usize
                        * bpp;
                    offsets.push(index);
                }
            }
        }
        Ok(offsets)
    }

    fn apply_op(&mut self, op: &BlitOp15, stats: &mut BlitStats15) -> Round15Result<()> {
        match op {
            BlitOp15::CopyBuffer {
                src,
                src_offset,
                dst,
                dst_offset,
                size,
            } => {
                if *size == 0 {
                    return Err(err_blit("buffer copy size must be positive"));
                }
                let source = self
                    .buffers
                    .get(src)
                    .ok_or_else(|| err_blit("unknown source buffer"))?;
                let end = src_offset
                    .checked_add(*size)
                    .ok_or_else(|| err_blit("buffer copy range overflows"))?;
                if end > source.len() {
                    return Err(err_blit("buffer copy source range exceeds the buffer"));
                }
                let bytes = source[*src_offset..end].to_vec();
                let dest = self
                    .buffers
                    .get_mut(dst)
                    .ok_or_else(|| err_blit("unknown destination buffer"))?;
                let dest_end = dst_offset
                    .checked_add(*size)
                    .ok_or_else(|| err_blit("buffer copy range overflows"))?;
                if dest_end > dest.len() {
                    return Err(err_blit("buffer copy destination range exceeds the buffer"));
                }
                dest[*dst_offset..dest_end].copy_from_slice(&bytes);
                stats.bytes_copied += *size as u64;
            }
            BlitOp15::FillBuffer {
                buffer,
                offset,
                size,
                value,
            } => {
                if *size == 0 {
                    return Err(err_blit("buffer fill size must be positive"));
                }
                let bytes = self
                    .buffers
                    .get_mut(buffer)
                    .ok_or_else(|| err_blit("unknown fill buffer"))?;
                let end = offset.checked_add(*size).ok_or_else(|| err_blit("buffer fill range overflows"))?;
                if end > bytes.len() {
                    return Err(err_blit("buffer fill range exceeds the buffer"));
                }
                bytes[*offset..end].fill(*value);
                stats.bytes_filled += *size as u64;
            }
            BlitOp15::CopyTexture {
                src,
                src_level,
                src_origin,
                dst,
                dst_level,
                dst_origin,
                size,
            } => {
                let source = self
                    .textures
                    .get(src)
                    .ok_or_else(|| err_blit("unknown source texture"))?
                    .clone();
                let dest_bpp = self
                    .textures
                    .get(dst)
                    .ok_or_else(|| err_blit("unknown destination texture"))?
                    .bytes_per_pixel;
                if source.bytes_per_pixel != dest_bpp {
                    return Err(err_blit("texture copy pixel sizes differ"));
                }
                let src_offsets = Self::region_offsets(&source, *src_level, *src_origin, *size)?;
                let dest = self.textures.get(dst).unwrap().clone();
                let dst_offsets = Self::region_offsets(&dest, *dst_level, *dst_origin, *size)?;
                let bpp = source.bytes_per_pixel as usize;
                let bytes: Vec<Vec<u8>> = src_offsets
                    .iter()
                    .map(|offset| source.levels[*src_level].pixels[*offset..*offset + bpp].to_vec())
                    .collect();
                let dest = self.textures.get_mut(dst).unwrap();
                for (offset, pixel) in dst_offsets.iter().zip(bytes) {
                    dest.levels[*dst_level].pixels[*offset..*offset + bpp].copy_from_slice(&pixel);
                }
                stats.bytes_copied += (src_offsets.len() * bpp) as u64;
            }
            BlitOp15::FillTexture {
                texture,
                level,
                origin,
                size,
                value,
            } => {
                let tex = self
                    .textures
                    .get_mut(texture)
                    .ok_or_else(|| err_blit("unknown fill texture"))?;
                let offsets = Self::region_offsets(tex, *level, *origin, *size)?;
                let bpp = tex.bytes_per_pixel as usize;
                for offset in &offsets {
                    tex.levels[*level].pixels[*offset..*offset + bpp].fill(*value);
                }
                stats.bytes_filled += (offsets.len() * bpp) as u64;
            }
            BlitOp15::GenerateMipmaps { texture } => {
                let tex = self
                    .textures
                    .get_mut(texture)
                    .ok_or_else(|| err_blit("unknown mip texture"))?;
                let mut levels = vec![tex.levels[0].clone()];
                while levels.last().unwrap().width > 1
                    || levels.last().unwrap().height > 1
                    || levels.last().unwrap().depth > 1
                {
                    let prev = levels.last().unwrap().clone();
                    let width = (prev.width / 2).max(1);
                    let height = (prev.height / 2).max(1);
                    let depth = (prev.depth / 2).max(1);
                    let bpp = tex.bytes_per_pixel as usize;
                    let mut pixels = vec![0u8; width as usize * height as usize * depth as usize * bpp];
                    for z in 0..depth {
                        for y in 0..height {
                            for x in 0..width {
                                let out = ((z * height + y) * width + x) as usize * bpp;
                                for channel in 0..bpp {
                                    let mut sum = 0u32;
                                    let mut count = 0u32;
                                    for dz in 0..2 {
                                        for dy in 0..2 {
                                            for dx in 0..2 {
                                                let sx = (x * 2 + dx).min(prev.width - 1);
                                                let sy = (y * 2 + dy).min(prev.height - 1);
                                                let sz = (z * 2 + dz).min(prev.depth - 1);
                                                let index = ((sz * prev.height + sy) * prev.width + sx) as usize * bpp + channel;
                                                sum += prev.pixels[index] as u32;
                                                count += 1;
                                            }
                                        }
                                    }
                                    pixels[out + channel] = ((sum + count / 2) / count) as u8;
                                }
                            }
                        }
                    }
                    levels.push(BlitLevel15 {
                        width,
                        height,
                        depth,
                        pixels,
                    });
                }
                stats.mip_levels_generated += levels.len() - 1;
                tex.levels = levels;
            }
        }
        Ok(())
    }

    /// Execute a blit batch atomically. A failing operation leaves
    /// every buffer and texture unchanged. A hazard is an operation
    /// reading a resource written earlier in the same batch.
    pub fn execute15(&mut self, ops: &[BlitOp15]) -> Round15Result<BlitStats15> {
        let mut next = self.clone();
        let mut stats = BlitStats15 {
            operations: 0,
            bytes_copied: 0,
            bytes_filled: 0,
            hazards: 0,
            mip_levels_generated: 0,
        };
        let mut written: HashSet<(bool, u32)> = HashSet::new();
        for op in ops {
            if op.reads().iter().any(|resource| written.contains(resource)) {
                stats.hazards += 1;
            }
            next.apply_op(op, &mut stats)?;
            stats.operations += 1;
            written.extend(op.writes());
        }
        *self = next;
        Ok(stats)
    }
}

// ---------------------------------------------------------------------
// Tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_plan_reaches_full_occupancy() {
        let kernel = ComputeKernel15::default();
        let plan = plan_compute15(&kernel, [1344, 1, 1]).unwrap();
        assert_eq!(plan.total_groups, 21);
        assert_eq!(plan.occupancy, 1.0);
        assert_eq!(plan.active_threads, 1344);
        assert_eq!(plan.wasted_threads, 0);
        assert_eq!(indirect_groups15(&plan), [21, 1, 1]);
    }

    #[test]
    fn compute_plan_respects_memory_and_register_limits() {
        let mut kernel = ComputeKernel15::default();
        kernel.registers_per_thread = 128;
        kernel.static_threadgroup_memory = 16 * 1024;
        kernel.dynamic_memory_per_thread = 16;
        let plan = plan_compute15(&kernel, [1000, 10, 1]).unwrap();
        assert!(plan.threadgroup_memory <= kernel.max_threadgroup_memory);
        assert!(plan.resident_threads_per_core <= kernel.max_threads_per_core);
        assert!(plan.wasted_threads < plan.launched_threads);
        kernel.max_threadgroup_memory = 1;
        assert!(plan_compute15(&kernel, [1, 1, 1]).is_err());
    }

    fn attachment(id: &str, bytes: u64, transient: bool, initial: bool) -> Attachment15 {
        Attachment15 {
            id: id.to_string(),
            bytes,
            transient,
            initial_contents: initial,
        }
    }

    #[test]
    fn render_pass_plan_aliases_non_overlapping_transients() {
        let attachments = vec![
            attachment("color", 100, false, false),
            attachment("temp_a", 80, true, false),
            attachment("temp_b", 120, true, false),
            attachment("resolved", 100, false, false),
        ];
        let passes = vec![
            RenderPass15 {
                id: "first".into(),
                uses: vec![
                    AttachmentUse15::new("temp_a", LoadAction15::Clear, StoreAction15::Store),
                    AttachmentUse15::new("color", LoadAction15::Clear, StoreAction15::Store),
                ],
            },
            RenderPass15 {
                id: "second".into(),
                uses: vec![
                    AttachmentUse15::new("temp_a", LoadAction15::Load, StoreAction15::Discard),
                    AttachmentUse15::new("color", LoadAction15::Load, StoreAction15::Resolve).resolving("resolved"),
                ],
            },
            RenderPass15 {
                id: "third".into(),
                uses: vec![AttachmentUse15::new("temp_b", LoadAction15::Clear, StoreAction15::Discard)],
            },
        ];
        let plan = plan_render_passes15(&attachments, &passes).unwrap();
        assert_eq!(plan.transient_slots, vec![120]);
        assert_eq!(plan.peak_transient_bytes, 120);
        assert_eq!(plan.unaliased_transient_bytes, 200);
        assert_eq!(plan.load_bytes, 180);
        assert_eq!(plan.resolve_bytes, 100);
    }

    #[test]
    fn render_pass_plan_rejects_load_after_discard() {
        let attachments = vec![attachment("temp", 10, true, false)];
        let passes = vec![
            RenderPass15 {
                id: "write".into(),
                uses: vec![AttachmentUse15::new("temp", LoadAction15::Clear, StoreAction15::Discard)],
            },
            RenderPass15 {
                id: "read".into(),
                uses: vec![AttachmentUse15::new("temp", LoadAction15::Load, StoreAction15::Store)],
            },
        ];
        assert!(plan_render_passes15(&attachments, &passes).is_err());
    }

    fn texture() -> Texture15 {
        Texture15::new(
            2,
            2,
            vec![
                vec![
                    [1.0, 0.0, 0.0, 1.0],
                    [0.0, 1.0, 0.0, 1.0],
                    [0.0, 0.0, 1.0, 1.0],
                    [1.0, 1.0, 1.0, 1.0],
                ],
                vec![[0.5, 0.5, 0.5, 1.0]],
            ],
        )
        .unwrap()
    }

    #[test]
    fn sampler_address_modes_and_border() {
        let tex = texture();
        let mut sampler = Sampler15 {
            mag_filter: Filter15::Nearest,
            address_s: AddressMode15::Repeat,
            address_t: AddressMode15::Repeat,
            ..Sampler15::default()
        };
        assert_eq!(sampler.sample15(&tex, 1.1, 0.1, [0.0; 4]).unwrap()[0], 1.0);
        sampler.address_s = AddressMode15::ClampToBorder;
        sampler.border = [0.25, 0.0, 0.0, 1.0];
        assert_eq!(sampler.sample15(&tex, 1.1, 0.1, [0.0; 4]).unwrap()[0], 0.25);
        sampler.address_s = AddressMode15::MirrorRepeat;
        assert_eq!(sampler.sample15(&tex, 1.9, 0.1, [0.0; 4]).unwrap()[0], 1.0);
    }

    #[test]
    fn sampler_mip_blend_and_lod_clamp() {
        let tex = texture();
        let sampler = Sampler15::default();
        let sample = sampler.sample15(&tex, 0.25, 0.25, [0.75, 0.0, 0.0, 0.75]).unwrap();
        assert!(sample[0] > 0.5 && sample[0] < 0.75);
        assert_eq!(sampler.lod15(&tex, [10.0, 0.0, 0.0, 10.0]).unwrap(), 1.0);
        let biased = Sampler15 {
            lod_bias: -10.0,
            ..Sampler15::default()
        };
        assert_eq!(biased.lod15(&tex, [1.0, 0.0, 0.0, 1.0]).unwrap(), 0.0);
    }

    #[test]
    fn sampler_anisotropy_averages_major_axis_taps() {
        let tex = Texture15::new(
            4,
            1,
            vec![vec![
                [0.0, 0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0, 1.0],
                [0.0, 0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0, 1.0],
            ]],
        )
        .unwrap();
        let sampler = Sampler15 {
            max_anisotropy: 4,
            ..Sampler15::default()
        };
        let sample = sampler.sample15(&tex, 0.5, 0.5, [1.0, 0.0, 0.0, 0.25]).unwrap();
        assert!(sample[0] > 0.4 && sample[0] < 0.6);
    }

    #[test]
    fn sampler_compare_pcf_counts_passing_taps() {
        let tex = Texture15::new(
            2,
            2,
            vec![vec![
                [0.25, 0.0, 0.0, 1.0],
                [0.75, 0.0, 0.0, 1.0],
                [0.5, 0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0, 1.0],
            ]],
        )
        .unwrap();
        let sampler = Sampler15 {
            compare: Some(Compare15::LessEqual),
            ..Sampler15::default()
        };
        assert_eq!(sampler.compare_sample15(&tex, 0.5, 0.5, 0.5, [0.0; 4]).unwrap(), 0.75);
        assert!(Sampler15::default().compare_sample15(&tex, 0.5, 0.5, 0.5, [0.0; 4]).is_err());
    }

    fn blit_engine() -> BlitEngine15 {
        let mut engine = BlitEngine15::default();
        engine.add_buffer15(1, vec![1, 2, 3, 4, 5, 6]).unwrap();
        engine.add_buffer15(2, vec![0; 6]).unwrap();
        engine
            .add_texture15(
                7,
                BlitTexture15 {
                    bytes_per_pixel: 1,
                    levels: vec![BlitLevel15 {
                        width: 2,
                        height: 2,
                        depth: 1,
                        pixels: vec![0, 40, 80, 120],
                    }],
                },
            )
            .unwrap();
        engine
    }

    #[test]
    fn blit_buffer_copy_uses_snapshot_and_counts_hazards() {
        let mut engine = blit_engine();
        let stats = engine
            .execute15(&[
                BlitOp15::CopyBuffer {
                    src: 1,
                    src_offset: 0,
                    dst: 1,
                    dst_offset: 2,
                    size: 4,
                },
                BlitOp15::CopyBuffer {
                    src: 1,
                    src_offset: 0,
                    dst: 2,
                    dst_offset: 0,
                    size: 6,
                },
            ])
            .unwrap();
        assert_eq!(engine.buffers[&1], vec![1, 2, 1, 2, 3, 4]);
        assert_eq!(engine.buffers[&2], vec![1, 2, 1, 2, 3, 4]);
        assert_eq!(stats.hazards, 1);
        assert_eq!(stats.bytes_copied, 10);
    }

    #[test]
    fn blit_batch_is_atomic_on_failure() {
        let mut engine = blit_engine();
        let before = engine.clone();
        let result = engine.execute15(&[
            BlitOp15::FillBuffer {
                buffer: 2,
                offset: 0,
                size: 2,
                value: 9,
            },
            BlitOp15::CopyBuffer {
                src: 1,
                src_offset: 5,
                dst: 2,
                dst_offset: 0,
                size: 2,
            },
        ]);
        assert!(result.is_err());
        assert_eq!(engine, before);
    }

    #[test]
    fn blit_generates_mipmaps_by_box_filter() {
        let mut engine = blit_engine();
        let stats = engine
            .execute15(&[BlitOp15::GenerateMipmaps { texture: 7 }])
            .unwrap();
        assert_eq!(stats.mip_levels_generated, 1);
        assert_eq!(engine.textures[&7].levels[1].pixels, vec![60]);
    }

    #[test]
    fn blit_texture_fill_and_copy_regions() {
        let mut engine = blit_engine();
        engine
            .add_texture15(
                8,
                BlitTexture15 {
                    bytes_per_pixel: 1,
                    levels: vec![BlitLevel15 {
                        width: 2,
                        height: 2,
                        depth: 1,
                        pixels: vec![0; 4],
                    }],
                },
            )
            .unwrap();
        let stats = engine
            .execute15(&[
                BlitOp15::FillTexture {
                    texture: 7,
                    level: 0,
                    origin: [1, 0, 0],
                    size: [1, 2, 1],
                    value: 200,
                },
                BlitOp15::CopyTexture {
                    src: 7,
                    src_level: 0,
                    src_origin: [0, 0, 0],
                    dst: 8,
                    dst_level: 0,
                    dst_origin: [0, 0, 0],
                    size: [2, 2, 1],
                },
            ])
            .unwrap();
        assert_eq!(engine.textures[&8].levels[0].pixels, vec![0, 200, 80, 200]);
        assert_eq!(stats.bytes_filled, 2);
        assert_eq!(stats.bytes_copied, 4);
        assert_eq!(stats.hazards, 1);
    }
}
