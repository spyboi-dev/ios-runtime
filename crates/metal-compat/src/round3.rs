// Metal round 7: compute round 2, render round 2, shaders round 2,
// textures round 2, buffers round 2, samplers round 2, depth/stencil
// round 2, pipeline round 2. Host-side records and CPU execution
// only; no GPU is involved.

use crate::msl::{MslError, MslKernel, MslProgram};
use crate::spirv::{compile_msl_to_spirv, validate_spirv, CompiledShaders};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Round3Error {
    InvalidThreadgroup(String),
    UnknownFunction(String),
    UnknownTexture(u32),
    UnknownBuffer(u32),
    UnknownPipeline(u64),
    InvalidDescriptor(String),
    CompileFailed(String),
}

impl std::fmt::Display for Round3Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Round3Error::InvalidThreadgroup(s) => write!(f, "invalid threadgroup: {s}"),
            Round3Error::UnknownFunction(s) => write!(f, "unknown function {s}"),
            Round3Error::UnknownTexture(t) => write!(f, "unknown texture {t}"),
            Round3Error::UnknownBuffer(b) => write!(f, "unknown buffer {b}"),
            Round3Error::UnknownPipeline(p) => write!(f, "unknown pipeline {p}"),
            Round3Error::InvalidDescriptor(s) => write!(f, "invalid descriptor: {s}"),
            Round3Error::CompileFailed(s) => write!(f, "compile failed: {s}"),
        }
    }
}

impl std::error::Error for Round3Error {}

pub type Round3Result<T> = Result<T, Round3Error>;

// ---------- compute round 2 ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadgroupSize {
    pub x: u32,
    pub y: u32,
    pub z: u32,
}

impl ThreadgroupSize {
    pub fn total_threads(&self) -> u64 {
        self.x as u64 * self.y as u64 * self.z as u64
    }
}

#[derive(Debug, Clone)]
pub struct ComputeDispatch {
    pub kernel: String,
    pub grid: ThreadgroupSize,
    pub threadgroup: ThreadgroupSize,
    pub buffers: Vec<u32>,
}

#[derive(Debug, Default)]
pub struct ComputePipeline {
    kernels: HashMap<String, MslKernel>,
    dispatches: Vec<ComputeDispatch>,
    dispatched_threads: u64,
}

impl ComputePipeline {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_kernel(&mut self, kernel: MslKernel) {
        self.kernels.insert(kernel.name.clone(), kernel);
    }

    pub fn dispatch(
        &mut self,
        kernel: &str,
        grid: ThreadgroupSize,
        threadgroup: ThreadgroupSize,
        buffers: Vec<u32>,
    ) -> Round3Result<()> {
        if !self.kernels.contains_key(kernel) {
            return Err(Round3Error::UnknownFunction(kernel.to_string()));
        }
        if threadgroup.total_threads() == 0 || threadgroup.total_threads() > 1024 {
            return Err(Round3Error::InvalidThreadgroup(
                "threadgroup must hold 1 to 1024 threads".to_string(),
            ));
        }
        if grid.x == 0 || grid.y == 0 || grid.z == 0 {
            return Err(Round3Error::InvalidThreadgroup(
                "grid dimensions must be positive".to_string(),
            ));
        }
        self.dispatched_threads += grid.total_threads() * threadgroup.total_threads();
        self.dispatches.push(ComputeDispatch {
            kernel: kernel.to_string(),
            grid,
            threadgroup,
            buffers,
        });
        Ok(())
    }

    pub fn dispatch_count(&self) -> usize {
        self.dispatches.len()
    }

    pub fn dispatched_threads(&self) -> u64 {
        self.dispatched_threads
    }
}

// ---------- render round 2: render passes ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadAction {
    Load,
    Clear,
    DontCare,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreAction {
    Store,
    DontCare,
}

#[derive(Debug, Clone)]
pub struct RenderAttachment {
    pub texture: u32,
    pub load: LoadAction,
    pub store: StoreAction,
    pub clear_color: [f32; 4],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawCall {
    Triangles { vertex_count: u32 },
    IndexedTriangles { index_count: u32 },
}

#[derive(Debug, Default)]
pub struct RenderPass {
    color_attachments: Vec<RenderAttachment>,
    depth_texture: Option<u32>,
    draws: Vec<DrawCall>,
    vertices_drawn: u64,
}

impl RenderPass {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_color_attachment(&mut self, attachment: RenderAttachment) {
        self.color_attachments.push(attachment);
    }

    pub fn set_depth(&mut self, texture: u32) {
        self.depth_texture = Some(texture);
    }

    pub fn draw(&mut self, call: DrawCall) {
        match call {
            DrawCall::Triangles { vertex_count } => {
                self.vertices_drawn += vertex_count as u64
            }
            DrawCall::IndexedTriangles { index_count } => {
                self.vertices_drawn += index_count as u64
            }
        }
        self.draws.push(call);
    }

    pub fn attachment_count(&self) -> usize {
        self.color_attachments.len()
    }

    pub fn draw_count(&self) -> usize {
        self.draws.len()
    }

    pub fn vertices_drawn(&self) -> u64 {
        self.vertices_drawn
    }
}

// ---------- shaders round 2: library with SPIR-V validation ----------

#[derive(Debug, Default)]
pub struct ShaderLibrary {
    sources: HashMap<String, String>,
    compiled: HashMap<String, CompiledShaders>,
    specialization: HashMap<String, HashMap<u32, f32>>,
}

impl ShaderLibrary {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_source(&mut self, name: &str, source: &str) {
        self.sources.insert(name.to_string(), source.to_string());
    }

    pub fn set_specialization(&mut self, name: &str, id: u32, value: f32) {
        self.specialization
            .entry(name.to_string())
            .or_default()
            .insert(id, value);
    }

    pub fn specialization_for(&self, name: &str, id: u32) -> Option<f32> {
        self.specialization.get(name).and_then(|m| m.get(&id).copied())
    }

    /// Parses the named MSL source with the crate's MSL parser and
    /// compiles it to validated SPIR-V. Returns the compiled module.
    pub fn compile(&mut self, name: &str) -> Round3Result<()> {
        let source = self
            .sources
            .get(name)
            .ok_or(Round3Error::UnknownFunction(name.to_string()))?
            .clone();
        let program = MslProgram::parse(&source).map_err(|e: MslError| {
            Round3Error::CompileFailed(format!("{name}: {e}"))
        })?;
        let compiled = compile_msl_to_spirv(&program)
            .map_err(|e| Round3Error::CompileFailed(format!("{name}: {e}")))?;
        validate_spirv(&compiled.vertex)
            .map_err(|e| Round3Error::CompileFailed(format!("{name} vertex: {e}")))?;
        validate_spirv(&compiled.fragment)
            .map_err(|e| Round3Error::CompileFailed(format!("{name} fragment: {e}")))?;
        self.compiled.insert(name.to_string(), compiled);
        Ok(())
    }

    pub fn is_compiled(&self, name: &str) -> bool {
        self.compiled.contains_key(name)
    }

    pub fn compiled_count(&self) -> usize {
        self.compiled.len()
    }
}

// ---------- textures round 2 ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Rgba8Unorm,
    Bgra8Unorm,
    R32Float,
    Depth32Float,
}

impl PixelFormat {
    pub fn bytes_per_pixel(&self) -> usize {
        match self {
            PixelFormat::Rgba8Unorm | PixelFormat::Bgra8Unorm => 4,
            PixelFormat::R32Float | PixelFormat::Depth32Float => 4,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TextureDesc {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub mip_levels: u32,
    pub usage: u32,
}

impl TextureDesc {
    pub fn bytes(&self) -> u64 {
        let mut total = 0u64;
        let (mut w, mut h) = (self.width, self.height);
        for _ in 0..self.mip_levels.max(1) {
            total += w as u64 * h as u64 * self.format.bytes_per_pixel() as u64;
            w = (w / 2).max(1);
            h = (h / 2).max(1);
        }
        total
    }
}

#[derive(Debug, Default)]
pub struct TextureAtlas {
    next: u32,
    textures: HashMap<u32, TextureDesc>,
}

impl TextureAtlas {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create(&mut self, desc: TextureDesc) -> Round3Result<u32> {
        if desc.width == 0 || desc.height == 0 {
            return Err(Round3Error::InvalidDescriptor(
                "texture dimensions must be positive".to_string(),
            ));
        }
        if desc.mip_levels == 0 {
            return Err(Round3Error::InvalidDescriptor(
                "texture needs at least one mip level".to_string(),
            ));
        }
        self.next += 1;
        let id = self.next;
        self.textures.insert(id, desc);
        Ok(id)
    }

    pub fn describe(&self, id: u32) -> Round3Result<&TextureDesc> {
        self.textures.get(&id).ok_or(Round3Error::UnknownTexture(id))
    }

    pub fn total_bytes(&self) -> u64 {
        self.textures.values().map(|d| d.bytes()).sum()
    }
}

// ---------- buffers round 2: pool with hazard tracking ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferUsage {
    Vertex,
    Index,
    Uniform,
    Storage,
}

#[derive(Debug, Clone)]
pub struct PooledBuffer {
    pub id: u32,
    pub size: u64,
    pub usage: BufferUsage,
    pub writes: u64,
    pub reads: u64,
}

#[derive(Debug, Default)]
pub struct BufferPool {
    next: u32,
    buffers: HashMap<u32, PooledBuffer>,
    allocated: u64,
}

impl BufferPool {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn allocate(&mut self, size: u64, usage: BufferUsage) -> Round3Result<u32> {
        if size == 0 {
            return Err(Round3Error::InvalidDescriptor(
                "buffer size must be positive".to_string(),
            ));
        }
        // Metal requires 256-byte alignment for buffer offsets.
        let aligned = size.div_ceil(256) * 256;
        self.next += 1;
        let id = self.next;
        self.buffers.insert(
            id,
            PooledBuffer {
                id,
                size: aligned,
                usage,
                writes: 0,
                reads: 0,
            },
        );
        self.allocated += aligned;
        Ok(id)
    }

    pub fn write(&mut self, id: u32) -> Round3Result<()> {
        let buf = self.buffers.get_mut(&id).ok_or(Round3Error::UnknownBuffer(id))?;
        buf.writes += 1;
        Ok(())
    }

    pub fn read(&mut self, id: u32) -> Round3Result<()> {
        let buf = self.buffers.get_mut(&id).ok_or(Round3Error::UnknownBuffer(id))?;
        buf.reads += 1;
        Ok(())
    }

    /// A read-after-write hazard exists when a buffer was written
    /// more recently than it was read.
    pub fn has_hazard(&self, id: u32) -> Round3Result<bool> {
        let buf = self.buffers.get(&id).ok_or(Round3Error::UnknownBuffer(id))?;
        Ok(buf.writes > buf.reads)
    }

    pub fn free(&mut self, id: u32) -> Round3Result<()> {
        let buf = self.buffers.remove(&id).ok_or(Round3Error::UnknownBuffer(id))?;
        self.allocated -= buf.size;
        Ok(())
    }

    pub fn allocated_bytes(&self) -> u64 {
        self.allocated
    }
}

// ---------- samplers round 2: descriptor cache ----------

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SamplerKey {
    pub min_filter: u8,
    pub mag_filter: u8,
    pub address_u: u8,
    pub address_v: u8,
    pub max_anisotropy: u8,
}

#[derive(Debug, Default)]
pub struct SamplerTable {
    cache: HashMap<SamplerKey, u32>,
    next: u32,
}

impl SamplerTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the cached sampler id for this descriptor, creating
    /// one only when the exact descriptor has not been seen.
    pub fn sampler_for(&mut self, key: SamplerKey) -> u32 {
        if let Some(id) = self.cache.get(&key) {
            return *id;
        }
        self.next += 1;
        let id = self.next;
        self.cache.insert(key, id);
        id
    }

    pub fn cached_count(&self) -> usize {
        self.cache.len()
    }
}

// ---------- depth/stencil round 2: state cache ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DepthStencilKey {
    pub depth_compare: u8,
    pub depth_write: bool,
    pub stencil_enabled: bool,
    pub stencil_ref: u32,
}

#[derive(Debug, Default)]
pub struct DepthStencilCache {
    cache: HashMap<DepthStencilKey, u32>,
    next: u32,
    hits: u64,
    misses: u64,
}

impl DepthStencilCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn state_for(&mut self, key: DepthStencilKey) -> u32 {
        if let Some(id) = self.cache.get(&key) {
            self.hits += 1;
            return *id;
        }
        self.misses += 1;
        self.next += 1;
        let id = self.next;
        self.cache.insert(key, id);
        id
    }

    pub fn stats(&self) -> (u64, u64) {
        (self.hits, self.misses)
    }
}

// ---------- pipeline round 2: descriptor-hash cache ----------

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PipelineDesc {
    pub vertex_function: String,
    pub fragment_function: String,
    pub sample_count: u32,
    pub color_format: u8,
}

#[derive(Debug, Default)]
pub struct PipelineCache {
    cache: HashMap<PipelineDesc, u64>,
    next: u64,
    hits: u64,
    misses: u64,
}

impl PipelineCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn pipeline_for(&mut self, desc: PipelineDesc) -> Round3Result<u64> {
        if desc.vertex_function.is_empty() || desc.fragment_function.is_empty() {
            return Err(Round3Error::InvalidDescriptor(
                "pipeline needs both a vertex and a fragment function".to_string(),
            ));
        }
        if let Some(id) = self.cache.get(&desc) {
            self.hits += 1;
            return Ok(*id);
        }
        self.misses += 1;
        self.next += 1;
        let id = self.next;
        self.cache.insert(desc, id);
        Ok(id)
    }

    pub fn stats(&self) -> (u64, u64) {
        (self.hits, self.misses)
    }

    pub fn cached_count(&self) -> usize {
        self.cache.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kernel(name: &str) -> MslKernel {
        // Minimal kernel: one writable buffer, one assignment.
        let source = format!(
            "kernel void {name}(device float *out [[buffer(0)]], uint gid [[thread_position_in_grid]]) {{ out[gid] = 1.0; }}"
        );
        MslKernel::parse(&source).expect("kernel parses")
    }

    #[test]
    fn compute_dispatch_counts_threads() {
        let mut pipe = ComputePipeline::new();
        pipe.register_kernel(kernel("add_one"));
        assert_eq!(
            pipe.dispatch("missing", ThreadgroupSize { x: 1, y: 1, z: 1 }, ThreadgroupSize { x: 64, y: 1, z: 1 }, vec![]),
            Err(Round3Error::UnknownFunction("missing".to_string()))
        );
        assert!(pipe
            .dispatch(
                "add_one",
                ThreadgroupSize { x: 1, y: 1, z: 1 },
                ThreadgroupSize { x: 0, y: 1, z: 1 },
                vec![]
            )
            .is_err());
        assert!(pipe
            .dispatch(
                "add_one",
                ThreadgroupSize { x: 1, y: 1, z: 1 },
                ThreadgroupSize { x: 2048, y: 1, z: 1 },
                vec![]
            )
            .is_err());
        pipe.dispatch(
            "add_one",
            ThreadgroupSize { x: 2, y: 1, z: 1 },
            ThreadgroupSize { x: 64, y: 1, z: 1 },
            vec![1],
        )
        .unwrap();
        assert_eq!(pipe.dispatch_count(), 1);
        assert_eq!(pipe.dispatched_threads(), 128);
    }

    #[test]
    fn render_pass_draws_and_attachments() {
        let mut pass = RenderPass::new();
        pass.add_color_attachment(RenderAttachment {
            texture: 1,
            load: LoadAction::Clear,
            store: StoreAction::Store,
            clear_color: [0.0, 0.0, 0.0, 1.0],
        });
        pass.set_depth(2);
        pass.draw(DrawCall::Triangles { vertex_count: 3 });
        pass.draw(DrawCall::IndexedTriangles { index_count: 6 });
        assert_eq!(pass.attachment_count(), 1);
        assert_eq!(pass.draw_count(), 2);
        assert_eq!(pass.vertices_drawn(), 9);
    }

    #[test]
    fn shader_library_compiles_msl_to_valid_spirv() {
        let mut lib = ShaderLibrary::new();
        let source = "vertex float4 vmain(float2 position [[position]]) { return float4(position.x, position.y, 0.0, 1.0); } \
                      fragment float4 fmain(float4 in [[stage_in]], constant float4 *color [[buffer(0)]], constant float4 *color2 [[buffer(1)]]) { return color; }";
        lib.add_source("red", source);
        lib.set_specialization("red", 0, 3.0);
        assert_eq!(lib.specialization_for("red", 0), Some(3.0));
        lib.compile("red").unwrap();
        assert!(lib.is_compiled("red"));
        assert_eq!(lib.compiled_count(), 1);
        assert_eq!(
            lib.compile("missing"),
            Err(Round3Error::UnknownFunction("missing".to_string()))
        );
        lib.add_source("bad", "this is not msl");
        assert!(lib.compile("bad").is_err());
    }

    #[test]
    fn texture_mip_bytes() {
        let mut atlas = TextureAtlas::new();
        let id = atlas
            .create(TextureDesc {
                width: 64,
                height: 64,
                format: PixelFormat::Rgba8Unorm,
                mip_levels: 3,
                usage: 1,
            })
            .unwrap();
        // 64x64x4 + 32x32x4 + 16x16x4 = 16384 + 4096 + 1024.
        assert_eq!(atlas.describe(id).unwrap().bytes(), 21504);
        assert_eq!(atlas.total_bytes(), 21504);
        assert!(atlas
            .create(TextureDesc {
                width: 0,
                height: 8,
                format: PixelFormat::Rgba8Unorm,
                mip_levels: 1,
                usage: 0,
            })
            .is_err());
        assert!(matches!(
            atlas.describe(99),
            Err(Round3Error::UnknownTexture(99))
        ));
    }

    #[test]
    fn buffer_pool_alignment_and_hazards() {
        let mut pool = BufferPool::new();
        let id = pool.allocate(100, BufferUsage::Vertex).unwrap();
        assert_eq!(pool.allocated_bytes(), 256);
        assert!(!pool.has_hazard(id).unwrap());
        pool.write(id).unwrap();
        assert!(pool.has_hazard(id).unwrap());
        pool.read(id).unwrap();
        assert!(!pool.has_hazard(id).unwrap());
        pool.free(id).unwrap();
        assert_eq!(pool.allocated_bytes(), 0);
        assert_eq!(pool.write(id), Err(Round3Error::UnknownBuffer(id)));
        assert!(pool.allocate(0, BufferUsage::Index).is_err());
    }

    #[test]
    fn sampler_table_deduplicates() {
        let mut table = SamplerTable::new();
        let key = SamplerKey {
            min_filter: 1,
            mag_filter: 1,
            address_u: 0,
            address_v: 0,
            max_anisotropy: 1,
        };
        let a = table.sampler_for(key.clone());
        let b = table.sampler_for(key.clone());
        assert_eq!(a, b);
        let other = SamplerKey { max_anisotropy: 8, ..key };
        assert_ne!(table.sampler_for(other), a);
        assert_eq!(table.cached_count(), 2);
    }

    #[test]
    fn depth_stencil_cache_hits_and_misses() {
        let mut cache = DepthStencilCache::new();
        let key = DepthStencilKey {
            depth_compare: 3,
            depth_write: true,
            stencil_enabled: false,
            stencil_ref: 0,
        };
        let a = cache.state_for(key);
        let b = cache.state_for(key);
        assert_eq!(a, b);
        assert_eq!(cache.stats(), (1, 1));
    }

    #[test]
    fn pipeline_cache_hits_and_misses() {
        let mut cache = PipelineCache::new();
        let desc = PipelineDesc {
            vertex_function: "vs".to_string(),
            fragment_function: "fs".to_string(),
            sample_count: 1,
            color_format: 70,
        };
        let a = cache.pipeline_for(desc.clone()).unwrap();
        let b = cache.pipeline_for(desc.clone()).unwrap();
        assert_eq!(a, b);
        assert_eq!(cache.stats(), (1, 1));
        assert_eq!(cache.cached_count(), 1);
        let bad = PipelineDesc {
            vertex_function: "".to_string(),
            fragment_function: "fs".to_string(),
            sample_count: 1,
            color_format: 70,
        };
        assert!(cache.pipeline_for(bad).is_err());
    }
}
