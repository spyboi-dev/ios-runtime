//! Metal-compatible API surface with a Vulkan translation record
//! and a CPU rasterizer that executes the recorded commands into
//! real pixels. Milestone 12: `rasterizer` draws the triangle the
//! translation records, and `vulkan` (x86_64 host only) runs the
//! same triangle through the lavapipe software Vulkan device and
//! compares pixels. No GPU is involved anywhere here.

pub mod advanced;
pub mod argument_encoder;
pub mod buffer_sync;
pub mod capture;
pub mod coherence;
pub mod compile_pool;
pub mod compute;
pub mod driver_floor;
pub mod encoders;
pub mod framebuffer_fetch;
pub mod metallib;
pub mod mps;
pub mod msl;
pub mod pipeline_cache;
pub mod render_pass;
pub mod rasterizer;
pub mod rgb8444;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod round5;
pub mod round6;
pub mod round7;
pub mod round8;
pub mod round9;
pub mod round10;
pub mod round11;
pub mod round12;
pub mod round13;
pub mod round14;
pub mod round15;
pub mod round16;
pub mod round17;
pub mod spirv;
pub mod states;
pub mod textures;
pub mod written_spans;
#[cfg(any(target_arch = "x86_64", target_os = "android"))]
pub mod vulkan;

pub use advanced::{
    tessellate_triangle, AdvancedMetalError, FunctionConstantValues,
    MTLAccelerationStructure, MTLArgumentBuffer, MTLIndirectCommandBuffer,
    MTLTessellationState, RayHit, TessellationPatchType,
};
pub use argument_encoder::{
    gpu_address, layout_argument_buffer, layout_argument_buffer_with_gate,
    reported_argument_buffers_tier, ArgumentBufferLayout, ArgumentDataType,
    ArgumentEncoderError, ArgumentEncoderResult, ArgumentResourceRef,
    MTLArgumentBuffersTier, MTLArgumentDescriptor, MTLArgumentEncoder,
    MTLResourceUsage, ResidentResource, TierReport, ARGUMENT_BUFFER_ALIGNMENT,
    ARGUMENT_BUFFER_OFFSET_ALIGNMENT, GPU_ADDRESS_SIZE,
};
pub use buffer_sync::{
    BufferSyncError, CompareCopyOutcome, CopyInDecision, CopyInReason, CopySyncTracker,
    CopyUseKind, SharedBlockSync,
};
pub use capture::{
    CapturedFrame, HeapAllocation, HeapAllocationKind, MTLCaptureManager,
    MTLHeap, HEAP_ALIGNMENT,
};
pub use compile_pool::{
    shared_compile_pool, CompileJobError, CompileJobKind, CompileOwnerId, CompilePool,
    CompilePoolError, DEFAULT_COMPILE_OWNER, DEFAULT_COMPILE_POOL_THREADS,
};
pub use compute::{
    compile_kernel_to_spirv, compile_kernel_to_spirv_with_constants,
    run_kernel_cpu, run_kernel_cpu_with_constants, ComputeError, COMPUTE_LOCAL_SIZE,
};
pub use encoders::{
    MTLBlitCommandEncoder, MTLComputeCommandEncoder, MTLFunction, MTLLibrary,
    MTLRenderCommandEncoder,
};
pub use framebuffer_fetch::{
    composite_card_pixel, f16_to_f32, f32_to_f16, framebuffer_fetch_capabilities,
    overlap_a_end, overlap_b_start, overlap_fetch_shaders, overlap_mix,
    overlap_vertex_bytes, plan_fetch, precision_notes, quantize_unorm8, render_card_cpu,
    render_overlap_cpu, rounded_card_coverage, rounded_card_push_constants,
    rounded_card_sdf, rounded_card_shaders, rounded_card_shaders_with_lowering,
    solid_color_shaders, FetchError, FetchLowering, FetchPlan, FetchRequest,
    FetchTargetFormat, FramebufferFetchCapabilities, PrecisionNote, RoundedCard,
    TileImageCaps, FETCH_BINDING, OVERLAP_A_COLOR, OVERLAP_B_COLOR,
};
pub use metallib::{
    parse_metallib, AirStage, CensusEntry, CensusStatus, MetallibCensus, MetallibError,
    MetallibFunction, MetallibLibrary, NameSource,
};
pub use mps::{gaussian_blur_rgba, histogram_rgba, sobel_rgba, MpsHistogram};
pub use msl::{MslError, MslKernel, MslProgram, Uniforms};
pub use driver_floor::{
    active_workarounds, apply_turnip_env_defaults, attempt_order,
    blend_factor_needs_dual_src_blend, check_draw_requirements, check_floor_table,
    check_floor_table_sets, core_features_to_enable, creation_extensions_to_enable,
    decide_driver,
    default_driver_record_path, evaluate_floor, evaluate_psb_gate, extension_placement,
    floor_table_check, placed_extensions, read_driver_selection, resolve_ca_async_env,
    resolve_tu_debug, resolve_turnip_loader, timing_mode, turnip_loader_path,
    write_driver_selection, ColorLogicOp, CoreFeaturesToEnable, CreationConditions,
    CreationExtension, DrawRefusal,
    DrawRequirements, DriverChoice, DriverDecision, DriverFeatures, DriverId, DriverIdentity,
    EffectiveDriver, ExtensionPlacement, FloorEvaluation, FloorFeature, FloorTableCheck,
    FloorTableDrift, FloorTableEntry, FloorTier, OptionalFeature, PipelineRefusal,
    PipelineRequirements, PsbFeature, PsbGateVerdict, TimingMode, VendorWorkaround,
    ADRENOTOOLS_FILE_NAME, CA_DISABLE_ASYNCHRONOUS, CREATION_EXTENSIONS, FLOOR_FEATURES,
    FLOOR_TABLE, KERNEL_WORKGROUP_SIZE, MIN_WORKGROUP_INVOCATIONS, OPTIONAL_FEATURES,
    PSB_FEATURES, TURNIP_DEBUG_DEFAULT, TURNIP_DRIVER_FILE_NAME, TURNIP_SHIM_FILE_NAME,
    VENDOR_WORKAROUNDS,
};

/// The process-wide driver verdict. On targets with the
/// Vulkan module this is the floor-gate outcome for the
/// shared device (`CpuFallback` when no driver cleared
/// the floor or no device exists). Targets without the
/// module have no GPU host, so rendering is on the CPU
/// rasterizer and the verdict is `CpuFallback`.
pub fn effective_driver() -> EffectiveDriver {
    #[cfg(any(target_arch = "x86_64", target_os = "android"))]
    {
        vulkan::effective_driver()
    }
    #[cfg(not(any(target_arch = "x86_64", target_os = "android")))]
    {
        EffectiveDriver::CpuFallback
    }
}
pub use pipeline_cache::{
    default_cache_path, default_keyed_cache_path, generation_path, inspect_generations,
    keyed_cache_path, prune_stale_generations, CacheFileInfo, DriverFingerprint,
    EntryValidity, GenerationInfo, PersistentPipelineCache, PruneReport, QuiesceOutcome,
    DEFAULT_QUIESCE_BUDGET, LEGACY_GENERATION_KEY,
};
pub use spirv::{
    compile_msl_to_spirv, compile_psb_probe, psb_emission_supported, push_constant_bytes,
    validate_spirv, CompiledShaders, SpirvError, PSB_PROBE_LOCAL_SIZE, PUSH_CONSTANT_SIZE,
};
pub use states::{
    make_render_pipeline_state, MTLCompareFunction, MTLDepthStencilDescriptor,
    MTLDepthStencilState, MTLRenderPipelineDescriptor, MTLSamplerAddressMode,
    MTLSamplerDescriptor, MTLSamplerMinMagFilter, MTLSamplerMipFilter, MTLSamplerState,
    MTLStencilDescriptor, MTLStencilOperation,
};
pub use rasterizer::{Framebuffer, SoftwareRenderer, Triangle, Vertex};
pub use rgb8444::{
    f32_to_unorm, planes_to_rgba32f, rgba32f_to_planes, unorm_to_f32, ConversionExecutor,
    ConversionResources, ConversionStats, LoadAction, Rgb8444Error, Rgb8444Pass,
    Rgb8444Texture, StoreAction, TextureUsage,
};
pub use textures::{
    biplanar_plane_descriptors, check_cpu_access, texture_capabilities, BiplanarFormat,
    CpuTextureOp, MTLBiplanarSurface, MTLPlaneDescriptor, MTLRegion, MTLStorageMode,
    MTLTextureDescriptor, StagingBuffer, StagingPool, SurfaceForm, TextureCapabilities,
    TextureError, STAGING_QUIET_PERIOD,
};
pub use coherence::{
    align_range, align_ranges, merge_ranges, BlockInfo, ByteRange, CoherenceTracker,
    SharedBlockId, SharedPlacement, SharedRange, SyncPlan, SyncStats, MAX_SYNC_RANGES,
    WHOLE_BLOCK,
};

use coregraphics::CGColor;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

#[derive(Debug)]
pub enum MetalError {
    InvalidSize { length: usize },
    OutOfBounds { offset: usize, length: usize },
    NotCommitted,
    UnknownPipeline(u32),
    UnknownFunction(String),
    AlreadyCapturing,
    NotCapturing,
    UnknownFrame(usize),
}

impl fmt::Display for MetalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSize { length } => write!(f, "invalid resource size {length}"),
            Self::OutOfBounds { offset, length } => {
                write!(f, "write at offset {offset} exceeds length {length}")
            }
            Self::NotCommitted => write!(f, "command buffer was not committed"),
            Self::UnknownPipeline(id) => write!(f, "unknown pipeline {id}"),
            Self::UnknownFunction(name) => {
                write!(f, "unknown shader function {name}")
            }
            Self::AlreadyCapturing => {
                write!(f, "a capture is already in progress")
            }
            Self::NotCapturing => write!(f, "no capture is in progress"),
            Self::UnknownFrame(i) => write!(f, "unknown captured frame {i}"),
        }
    }
}

impl std::error::Error for MetalError {}

/// Vulkan-style buffer creation descriptor (record only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VkBufferCreateInfo {
    pub size: u64,
    pub usage: u32,
}

pub const VK_BUFFER_USAGE_VERTEX: u32 = 0x01;
pub const VK_BUFFER_USAGE_UNIFORM: u32 = 0x02;
pub const VK_BUFFER_USAGE_STORAGE: u32 = 0x04;

/// Vulkan-style image creation descriptor (record only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VkImageCreateInfo {
    pub width: u32,
    pub height: u32,
    pub format: String,
    pub usage: u32,
}

pub const VK_IMAGE_USAGE_COLOR_ATTACHMENT: u32 = 0x01;
pub const VK_IMAGE_USAGE_SAMPLED: u32 = 0x02;

/// One recorded Vulkan command in a translated render pass.
#[derive(Debug, Clone, PartialEq)]
pub enum VulkanCommand {
    BeginRenderPass { clear_color: [f32; 4] },
    ClearColor { clear_color: [f32; 4] },
    BindPipeline { pipeline_id: u32 },
    BindVertexBuffer { buffer_id: u32 },
    Draw { vertex_count: u32, first_vertex: u32 },
    DispatchCompute {
        group_count_x: u32,
        group_count_y: u32,
        group_count_z: u32,
    },
    EndRenderPass,
    CopyBufferToImage { buffer_id: u32, image_id: u32 },
    CopyBuffer {
        src_buffer: u32,
        dst_buffer: u32,
        size: u64,
    },
    FillBuffer {
        buffer_id: u32,
        value: u8,
        length: usize,
    },
    CopyTexture {
        src_texture: u32,
        dst_texture: u32,
    },
    SetViewport {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    },
    SetScissor {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    },
    DrawIndexed {
        index_count: u32,
        first_index: u32,
    },
    /// A staging-pool copy between CPU bytes and a texture,
    /// submitted with the work's own submission.
    StagingCopy {
        texture_id: u32,
        upload: bool,
        size: u64,
    },
    /// A Managed-storage synchronize step.
    SynchronizeTexture { texture_id: u32 },
}

/// A Vulkan backend: anything that accepts recorded commands.
pub trait VulkanBackend {
    fn record(&mut self, cmd: VulkanCommand);
    fn commands(&self) -> &[VulkanCommand];
}

/// The recording backend used by the tests and the integration proof.
#[derive(Debug, Default)]
pub struct RecordingBackend {
    commands: Vec<VulkanCommand>,
}

impl VulkanBackend for RecordingBackend {
    fn record(&mut self, cmd: VulkanCommand) {
        self.commands.push(cmd);
    }

    fn commands(&self) -> &[VulkanCommand] {
        &self.commands
    }
}

impl RecordingBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.commands.clear();
    }
}

/// Feature sets this device claims. These are capability
/// queries only: the runtime renders and computes in software,
/// so a set being listed means the API surface is present, not
/// that a GPU backs it.
pub const FEATURE_SETS: &[&str] = &[
    "iOS_GPUFamily1_v1",
    "iOS_GPUFamily1_v2",
    "iOS_GPUFamily1_v3",
    "iOS_GPUFamily1_v4",
    "iOS_GPUFamily2_v1",
    "iOS_GPUFamily3_v1",
    "iOS_GPUFamily4_v1",
    "iOS_GPUFamily5_v1",
];

#[derive(Debug, Clone)]
pub struct MTLDevice {
    pub name: String,
    pub vendor: String,
    pub supports_family: u32,
    /// Physical-storage-buffer gate verdict for this
    /// device, read from the Vulkan capability report at
    /// device creation. Tier reporting and PSB argument
    /// encoding read it.
    pub psb_gate: PsbGateVerdict,
}

impl MTLDevice {
    pub fn default_device() -> Self {
        Self {
            name: "ios-runtime-vulkan".to_string(),
            vendor: "Vulkan".to_string(),
            supports_family: 1,
            psb_gate: Self::queried_psb_gate(),
        }
    }

    /// A device with an explicit PSB gate verdict: the
    /// shape tests use for a device description with or
    /// without `bufferDeviceAddress`.
    pub fn with_psb_gate(psb_gate: PsbGateVerdict) -> Self {
        Self {
            name: "ios-runtime-vulkan".to_string(),
            vendor: "Vulkan".to_string(),
            supports_family: 1,
            psb_gate,
        }
    }

    /// The PSB gate verdict of the process-wide Vulkan
    /// device. Targets without the Vulkan module (and
    /// hosts with no Vulkan device) report every gate
    /// feature missing.
    fn queried_psb_gate() -> PsbGateVerdict {
        #[cfg(any(target_arch = "x86_64", target_os = "android"))]
        {
            vulkan::capability_report().psb
        }
        #[cfg(not(any(target_arch = "x86_64", target_os = "android")))]
        {
            PsbGateVerdict::unsupported()
        }
    }

    pub fn feature_sets(&self) -> Vec<&'static str> {
        FEATURE_SETS.to_vec()
    }

    pub fn supports_feature_set(&self, name: &str) -> bool {
        FEATURE_SETS.contains(&name)
    }

    pub fn supports_family(&self, family: u32) -> bool {
        family <= self.supports_family
    }

    /// The argument-buffer tier this device advertises
    /// (`argumentBuffersSupport`): tier 2 only when the PSB
    /// capability gate passes and SPIR-V
    /// physical-storage-buffer emission is available, so
    /// encoded GPU addresses are dereferenced for real.
    /// Otherwise tier 1; `argument_buffers_tier_report`
    /// names the reason. See `argument_encoder`.
    pub fn argument_buffers_support(&self) -> MTLArgumentBuffersTier {
        self.argument_buffers_tier_report().tier
    }

    /// The tier report behind `argument_buffers_support`:
    /// the tier plus, at tier 1, every blocking cause
    /// named (missing gate features, missing emission).
    pub fn argument_buffers_tier_report(&self) -> TierReport {
        reported_argument_buffers_tier(&self.psb_gate, spirv::psb_emission_supported())
    }

    /// An argument encoder at this device's tier under its
    /// PSB gate verdict (`newArgumentEncoderWithArguments:`
    /// shape). PSB descriptors encode only on a tier 2
    /// device with a green gate.
    pub fn new_argument_encoder(
        &self,
        descriptors: &[MTLArgumentDescriptor],
    ) -> ArgumentEncoderResult<MTLArgumentEncoder> {
        MTLArgumentEncoder::new_with_psb_gate(
            self.argument_buffers_support(),
            descriptors,
            self.psb_gate.clone(),
        )
    }

    pub fn new_buffer(&self, id: u32, length: usize) -> Result<MTLBuffer, MetalError> {
        MTLBuffer::new(id, length)
    }

    pub fn new_texture(
        &self,
        id: u32,
        width: u32,
        height: u32,
        format: &str,
    ) -> Result<MTLTexture, MetalError> {
        MTLTexture::new(id, width, height, format)
    }

    pub fn new_texture_with_descriptor(
        &self,
        id: u32,
        descriptor: &MTLTextureDescriptor,
    ) -> Result<MTLTexture, TextureError> {
        MTLTexture::with_descriptor(id, descriptor)
    }

    /// A biplanar video-frame surface. Without format-modifier
    /// support it degrades to the copy form (Private-backed
    /// planes) instead of failing creation.
    pub fn new_biplanar_surface(
        &self,
        id: u32,
        format: BiplanarFormat,
        width: u32,
        height: u32,
        storage_mode: MTLStorageMode,
        format_modifier_supported: bool,
    ) -> Result<MTLBiplanarSurface, TextureError> {
        MTLBiplanarSurface::new(
            id,
            format,
            width,
            height,
            storage_mode,
            format_modifier_supported,
        )
    }

    /// Honest texture capability statement: biplanar support
    /// is descriptor + CPU-access semantics, with no GPU
    /// biplanar sampling claimed.
    pub fn texture_capabilities(&self) -> TextureCapabilities {
        texture_capabilities()
    }

    pub fn new_command_queue(&self) -> MTLCommandQueue {
        MTLCommandQueue {
            device_name: self.name.clone(),
            next_buffer_id: 1,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MTLBuffer {
    pub id: u32,
    pub length: usize,
    pub usage: u32,
    pub storage_mode: MTLStorageMode,
    shared_placement: Option<coherence::SharedPlacement>,
    data: Vec<u8>,
}

impl MTLBuffer {
    pub fn new(id: u32, length: usize) -> Result<Self, MetalError> {
        if length == 0 {
            return Err(MetalError::InvalidSize { length });
        }
        Ok(Self {
            id,
            length,
            usage: VK_BUFFER_USAGE_VERTEX,
            storage_mode: MTLStorageMode::Shared,
            shared_placement: None,
            data: vec![0; length],
        })
    }

    pub fn with_usage(mut self, usage: u32) -> Self {
        self.usage = usage;
        self
    }

    pub fn with_storage_mode(mut self, mode: MTLStorageMode) -> Self {
        self.storage_mode = mode;
        self
    }

    /// Place this buffer inside a Shared heap block at
    /// `offset`. Coherence tracking then records writes
    /// against the heap block instead of the buffer's own
    /// block.
    pub fn place_in_shared_block(&mut self, block: coherence::SharedBlockId, offset: u64) {
        self.shared_placement = Some(coherence::SharedPlacement { block, offset });
    }

    /// The Shared block this buffer's bytes live in: its heap
    /// block when placed, otherwise its own block (its id).
    /// `None` for non-Shared storage: Private and Memoryless
    /// buffers are GPU-only, and Managed buffers reconcile
    /// through `synchronize`, so none of them take part in
    /// written-range coherence.
    pub fn shared_block(&self) -> Option<coherence::SharedBlockId> {
        if self.storage_mode != MTLStorageMode::Shared {
            return None;
        }
        Some(
            self.shared_placement
                .map_or(self.id, |placement| placement.block),
        )
    }

    /// The whole buffer as a range in its Shared block.
    pub fn shared_range(&self) -> Option<coherence::SharedRange> {
        let block = self.shared_block()?;
        let offset = self.shared_placement.map_or(0, |p| p.offset);
        Some(coherence::SharedRange::new(
            block,
            offset,
            self.length as u64,
        ))
    }

    /// A subrange of the buffer in its Shared block.
    pub fn shared_subrange(
        &self,
        offset: usize,
        size: usize,
    ) -> Option<coherence::SharedRange> {
        self.shared_range()
            .map(|range| range.subrange(offset as u64, size as u64))
    }

    pub fn write(&mut self, offset: usize, bytes: &[u8]) -> Result<(), MetalError> {
        let end = offset.checked_add(bytes.len()).ok_or(MetalError::OutOfBounds {
            offset,
            length: self.length,
        })?;
        if end > self.length {
            return Err(MetalError::OutOfBounds {
                offset,
                length: self.length,
            });
        }
        self.data[offset..end].copy_from_slice(bytes);
        Ok(())
    }

    pub fn contents(&self) -> &[u8] {
        &self.data
    }

    pub fn descriptor(&self) -> VkBufferCreateInfo {
        VkBufferCreateInfo {
            size: self.length as u64,
            usage: self.usage,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MTLPixelFormat(pub String);

impl MTLPixelFormat {
    pub fn rgba8_unorm() -> Self {
        Self("VK_FORMAT_R8G8B8A8_UNORM".to_string())
    }

    pub fn bgra8_unorm() -> Self {
        Self("VK_FORMAT_B8G8R8A8_UNORM".to_string())
    }
}

#[derive(Debug, Clone)]
pub struct MTLTexture {
    pub id: u32,
    pub width: u32,
    pub height: u32,
    pub pixel_format: MTLPixelFormat,
    pub storage_mode: MTLStorageMode,
    bytes_per_texel: usize,
    pixels: Vec<u8>,
    synchronize_count: u64,
    needs_synchronize: bool,
    staging_submissions: u64,
    shared_placement: Option<coherence::SharedPlacement>,
    /// Host-write announcement state of the Shared block
    /// backing this texture (see `buffer_sync`). Meaningful
    /// only for Shared textures.
    shared_block: SharedBlockSync,
}

impl MTLTexture {
    pub fn new(id: u32, width: u32, height: u32, format: &str) -> Result<Self, MetalError> {
        if width == 0 || height == 0 {
            return Err(MetalError::InvalidSize {
                length: (width as usize) * (height as usize),
            });
        }
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(MetalError::InvalidSize { length: 0 })?;
        Ok(Self {
            id,
            width,
            height,
            pixel_format: MTLPixelFormat(format.to_string()),
            storage_mode: MTLStorageMode::Shared,
            bytes_per_texel: 4,
            pixels: vec![0; len],
            synchronize_count: 0,
            needs_synchronize: false,
            staging_submissions: 0,
            shared_placement: None,
            shared_block: SharedBlockSync::new(),
        })
    }

    /// Create from a descriptor carrying an explicit storage
    /// mode. Memoryless textures keep no backing store in the
    /// host model beyond the tile-sized record; CPU access to
    /// them refuses typed either way.
    pub fn with_descriptor(
        id: u32,
        descriptor: &MTLTextureDescriptor,
    ) -> Result<Self, TextureError> {
        if descriptor.width == 0 || descriptor.height == 0 || descriptor.bytes_per_texel == 0 {
            return Err(TextureError::InvalidSize {
                width: descriptor.width,
                height: descriptor.height,
            });
        }
        let len = (descriptor.width as usize)
            .checked_mul(descriptor.height as usize)
            .and_then(|n| n.checked_mul(descriptor.bytes_per_texel))
            .ok_or(TextureError::InvalidSize {
                width: descriptor.width,
                height: descriptor.height,
            })?;
        Ok(Self {
            id,
            width: descriptor.width,
            height: descriptor.height,
            pixel_format: MTLPixelFormat(descriptor.pixel_format.clone()),
            storage_mode: descriptor.storage_mode,
            bytes_per_texel: descriptor.bytes_per_texel,
            pixels: vec![0; len],
            synchronize_count: 0,
            needs_synchronize: false,
            staging_submissions: 0,
            shared_placement: None,
            shared_block: SharedBlockSync::new(),
        })
    }

    pub fn bytes_per_texel(&self) -> usize {
        self.bytes_per_texel
    }

    /// Place this texture directly in a Shared heap block at
    /// `offset`. Coherence tracking then records writes
    /// against the heap block at that offset instead of the
    /// texture's own block.
    pub fn place_in_shared_block(&mut self, block: coherence::SharedBlockId, offset: u64) {
        self.shared_placement = Some(coherence::SharedPlacement { block, offset });
    }

    /// The Shared block this texture's bytes live in: its heap
    /// block when placed, otherwise its own block (its id).
    /// `None` unless the storage mode is Shared; Managed
    /// textures reconcile through `synchronize` and Private
    /// or Memoryless textures have no CPU-visible copy.
    pub fn shared_block(&self) -> Option<coherence::SharedBlockId> {
        if self.storage_mode != MTLStorageMode::Shared {
            return None;
        }
        Some(
            self.shared_placement
                .map_or(self.id, |placement| placement.block),
        )
    }

    /// The whole texture as a range in its Shared block.
    pub fn shared_range(&self) -> Option<coherence::SharedRange> {
        let block = self.shared_block()?;
        let offset = self.shared_placement.map_or(0, |p| p.offset);
        Some(coherence::SharedRange::new(
            block,
            offset,
            self.pixels.len() as u64,
        ))
    }

    /// One region as a range in the Shared block: the
    /// contiguous span from the region's first byte to its
    /// last, which covers every byte the region touches.
    pub fn shared_region_range(
        &self,
        region: MTLRegion,
    ) -> Option<coherence::SharedRange> {
        let whole = self.shared_range()?;
        if region.width == 0 || region.height == 0 {
            return Some(coherence::SharedRange::new(whole.block, whole.offset, 0));
        }
        let pitch = self.width as u64 * self.bytes_per_texel as u64;
        let first = region.y as u64 * pitch + region.x as u64 * self.bytes_per_texel as u64;
        let last = (region.y as u64 + region.height as u64 - 1) * pitch
            + (region.x as u64 + region.width as u64) * self.bytes_per_texel as u64;
        Some(whole.subrange(first, last.saturating_sub(first)))
    }

    /// CPU write of one region. Private and Memoryless
    /// textures refuse typed; Managed writes mark the texture
    /// dirty until `synchronize` records the reconcile step.
    pub fn replace_region(
        &mut self,
        region: MTLRegion,
        bytes: &[u8],
        bytes_per_row: usize,
    ) -> Result<(), TextureError> {
        check_cpu_access(self.storage_mode, CpuTextureOp::ReplaceRegion)?;
        let before = (self.storage_mode == MTLStorageMode::Shared).then(|| self.pixels.clone());
        let pitch = self.width as usize * self.bytes_per_texel;
        textures::copy_into_region(
            &mut self.pixels,
            pitch,
            self.bytes_per_texel,
            self.width,
            self.height,
            region,
            bytes,
            bytes_per_row,
        )?;
        if self.storage_mode.requires_synchronize() {
            self.needs_synchronize = true;
        }
        if let Some(before) = before {
            let changed = before != self.pixels;
            self.shared_block.note_host_write(changed);
        }
        Ok(())
    }

    /// Begin an announced host write to this texture's
    /// Shared block (`announce_host_writes`); pair with
    /// `host_writes_done`. See `buffer_sync`.
    pub fn announce_host_writes(&mut self) {
        self.shared_block.announce_host_writes();
    }

    /// End an announced host write (`host_writes_done`).
    /// `replace_region` writes inside the bracket decide
    /// whether the bytes changed.
    pub fn host_writes_done(&mut self) {
        self.shared_block.host_writes_done();
    }

    /// Record a GPU fill of this texture's Shared block.
    /// Does not mark it host-dirty; the next announced-mode
    /// texture read copies in once.
    pub fn note_gpu_fill(&mut self) {
        self.shared_block.note_gpu_fill();
    }

    pub fn shared_block_sync(&self) -> &SharedBlockSync {
        &self.shared_block
    }

    pub fn shared_block_sync_mut(&mut self) -> &mut SharedBlockSync {
        &mut self.shared_block
    }

    /// Copy-in decision for one texture read over this
    /// texture's Shared block. Non-Shared textures have no
    /// Shared block to copy in from and never copy in here.
    pub fn texture_over_shared_read(&mut self) -> CopyInDecision {
        if self.storage_mode != MTLStorageMode::Shared {
            return CopyInDecision {
                copy_in: false,
                reason: CopyInReason::NotShared,
            };
        }
        self.shared_block.texture_read()
    }

    /// CPU read of one region, with the same typed refusals.
    pub fn get_bytes(
        &self,
        region: MTLRegion,
        out: &mut [u8],
        bytes_per_row: usize,
    ) -> Result<(), TextureError> {
        check_cpu_access(self.storage_mode, CpuTextureOp::GetBytes)?;
        let pitch = self.width as usize * self.bytes_per_texel;
        textures::copy_out_of_region(
            &self.pixels,
            pitch,
            self.bytes_per_texel,
            self.width,
            self.height,
            region,
            out,
            bytes_per_row,
        )
    }

    /// `replace_region` through the staging pool: bytes land
    /// in a pooled staging buffer first, then copy in under
    /// the work's own submission (counted on the pool), with
    /// no command-buffer-ended signal assumed.
    pub fn replace_region_via_staging(
        &mut self,
        pool: &StagingPool,
        region: MTLRegion,
        bytes: &[u8],
        bytes_per_row: usize,
    ) -> Result<(), TextureError> {
        check_cpu_access(self.storage_mode, CpuTextureOp::ReplaceRegion)?;
        let mut staging = pool.acquire(bytes.len());
        staging.data[..bytes.len()].copy_from_slice(bytes);
        pool.note_submission();
        self.staging_submissions += 1;
        let result = self.replace_region(region, &staging.data, bytes_per_row);
        pool.release(staging);
        result
    }

    /// `get_bytes` through the staging pool, symmetric to
    /// `replace_region_via_staging`.
    pub fn get_bytes_via_staging(
        &self,
        pool: &StagingPool,
        region: MTLRegion,
        out: &mut [u8],
        bytes_per_row: usize,
    ) -> Result<(), TextureError> {
        check_cpu_access(self.storage_mode, CpuTextureOp::GetBytes)?;
        let mut staging = pool.acquire(out.len());
        pool.note_submission();
        let result = self.get_bytes(region, &mut staging.data, bytes_per_row);
        if result.is_ok() {
            out.copy_from_slice(&staging.data[..out.len()]);
        }
        pool.release(staging);
        result
    }

    /// Record the Managed synchronize step (`didModifyRange` /
    /// `synchronizeResource`): the CPU copy is reconciled and
    /// the dirty mark clears. On Shared textures this is a
    /// recorded no-op; on Private/Memoryless there is no CPU
    /// copy to reconcile, and the call still records.
    pub fn synchronize(&mut self) {
        self.synchronize_count += 1;
        self.needs_synchronize = false;
    }

    pub fn synchronize_count(&self) -> u64 {
        self.synchronize_count
    }

    pub fn needs_synchronize(&self) -> bool {
        self.needs_synchronize
    }

    pub fn staging_submissions(&self) -> u64 {
        self.staging_submissions
    }

    pub fn set_pixel(&mut self, x: u32, y: u32, color: CGColor) {
        if x >= self.width || y >= self.height {
            return;
        }
        let off = ((y * self.width + x) * 4) as usize;
        self.pixels[off..off + 4].copy_from_slice(&color.to_rgba_u8());
    }

    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let off = ((y * self.width + x) * 4) as usize;
        Some([
            self.pixels[off],
            self.pixels[off + 1],
            self.pixels[off + 2],
            self.pixels[off + 3],
        ])
    }

    pub fn descriptor(&self) -> VkImageCreateInfo {
        VkImageCreateInfo {
            width: self.width,
            height: self.height,
            format: self.pixel_format.0.clone(),
            usage: VK_IMAGE_USAGE_COLOR_ATTACHMENT | VK_IMAGE_USAGE_SAMPLED,
        }
    }

    /// Overwrite the texture's pixels with raw RGBA bytes.
    /// Fewer bytes than the texture holds leaves the rest
    /// untouched; more bytes than it holds is an error.
    pub fn write_raw(&mut self, bytes: &[u8]) -> Result<(), MetalError> {
        if bytes.len() > self.pixels.len() {
            return Err(MetalError::OutOfBounds {
                offset: self.pixels.len(),
                length: bytes.len(),
            });
        }
        self.pixels[..bytes.len()].copy_from_slice(bytes);
        Ok(())
    }

    pub fn raw_pixels(&self) -> &[u8] {
        &self.pixels
    }
}

#[derive(Debug, Clone)]
pub struct MTLRenderPipelineState {
    pub id: u32,
    pub label: String,
    pub vertex_function: String,
    pub fragment_function: String,
    pub color_attachment_format: MTLPixelFormat,
}

impl MTLRenderPipelineState {
    pub fn new(
        id: u32,
        label: &str,
        vertex_function: &str,
        fragment_function: &str,
    ) -> Self {
        Self {
            id,
            label: label.to_string(),
            vertex_function: vertex_function.to_string(),
            fragment_function: fragment_function.to_string(),
            color_attachment_format: MTLPixelFormat::bgra8_unorm(),
        }
    }
}

/// Canonical function-constant set: (name, spec id, value
/// bits) sorted by name, so two sets with the same entries
/// key the same cached module regardless of insertion order.
type FunctionConstantKey = Vec<(String, u32, u32)>;

fn function_constant_key(constants: &FunctionConstantValues) -> FunctionConstantKey {
    let mut key: FunctionConstantKey = constants
        .values
        .iter()
        .map(|(name, (spec_id, value))| (name.clone(), *spec_id, value.to_bits()))
        .collect();
    key.sort();
    key
}

/// Compiled modules for one compute pipeline state, keyed by
/// function-constant set. Shared across clones of the state,
/// so a cloned handle dispatches against the same cache.
#[derive(Debug, Default)]
struct ComputePipelineCache {
    modules: HashMap<FunctionConstantKey, Arc<Vec<u32>>>,
    /// Compile attempts (successful or not) this state has
    /// paid. Creation never increments it; the first dispatch
    /// for a constant set does, repeats do not.
    compiles: u64,
}

/// A compute pipeline state: an MSL kernel plus its function
/// constants, compiled to a real SPIR-V compute module lazily
/// at first dispatch (`prepare_dispatch`), not at creation.
///
/// Guests eagerly create compute pipeline states they may
/// never dispatch; compiling each one at creation pays full
/// MSL-to-SPIR-V (and, downstream, Vulkan pipeline) cost for
/// dead states. Creation therefore stores the inputs and does
/// no compile work. The first dispatch for a given
/// function-constant set compiles once and caches the module
/// on the state; repeat dispatches reuse it. A kernel that
/// cannot compile surfaces its typed `ComputeError` at that
/// first dispatch instead of at creation, and is not cached,
/// so a later dispatch reports the same error rather than
/// silently succeeding. Render pipeline states stay eager:
/// they carry no compile work here and draw paths are
/// unchanged. On the host the compiled module dispatches on
/// lavapipe through `VulkanSoftwareDevice::dispatch_compute`.
#[derive(Debug, Clone)]
pub struct MTLComputePipelineState {
    pub id: u32,
    pub label: String,
    pub kernel_name: String,
    kernel: MslKernel,
    constants: FunctionConstantValues,
    /// Owning guest process for the compile pool's
    /// per-owner fairness cap at first dispatch.
    owner: CompileOwnerId,
    cache: Arc<Mutex<ComputePipelineCache>>,
}

impl MTLComputePipelineState {
    /// Create a state without compiling, under the default
    /// compile-pool owner. Always succeeds: a kernel that
    /// cannot compile errors typed at first dispatch
    /// (`prepare_dispatch`), not here.
    pub fn new(id: u32, label: &str, kernel: &MslKernel) -> Result<Self, ComputeError> {
        Self::new_for_owner(DEFAULT_COMPILE_OWNER, id, label, kernel)
    }

    /// Like [`Self::new`], tagged with the guest process that
    /// owns the pipeline so the compile pool's fairness cap
    /// applies per process when the first dispatch compiles.
    pub fn new_for_owner(
        owner: CompileOwnerId,
        id: u32,
        label: &str,
        kernel: &MslKernel,
    ) -> Result<Self, ComputeError> {
        Ok(Self::deferred(
            owner,
            id,
            label,
            kernel,
            FunctionConstantValues::new(),
        ))
    }

    /// A compute pipeline with function constants: the kernel
    /// compiles with specialization constants at first
    /// dispatch, and the values are applied at dispatch time
    /// through
    /// `VulkanSoftwareDevice::dispatch_compute_with_constants`.
    /// Like `new`, creation does no compile work.
    pub fn with_function_constants(
        id: u32,
        label: &str,
        kernel: &MslKernel,
        constants: &FunctionConstantValues,
    ) -> Result<(Self, Vec<(u32, f32)>), ComputeError> {
        Self::with_function_constants_for_owner(
            DEFAULT_COMPILE_OWNER,
            id,
            label,
            kernel,
            constants,
        )
    }

    /// Like [`Self::with_function_constants`], tagged with the
    /// owning guest process for the compile pool's fairness cap.
    pub fn with_function_constants_for_owner(
        owner: CompileOwnerId,
        id: u32,
        label: &str,
        kernel: &MslKernel,
        constants: &FunctionConstantValues,
    ) -> Result<(Self, Vec<(u32, f32)>), ComputeError> {
        let pipeline = Self::deferred(owner, id, label, kernel, constants.clone());
        Ok((pipeline, constants.sorted_pairs()))
    }

    fn deferred(
        owner: CompileOwnerId,
        id: u32,
        label: &str,
        kernel: &MslKernel,
        constants: FunctionConstantValues,
    ) -> Self {
        Self {
            id,
            label: label.to_string(),
            kernel_name: kernel.name.clone(),
            kernel: kernel.clone(),
            constants,
            owner,
            cache: Arc::new(Mutex::new(ComputePipelineCache::default())),
        }
    }

    pub fn kernel(&self) -> &MslKernel {
        &self.kernel
    }

    pub fn function_constants(&self) -> &FunctionConstantValues {
        &self.constants
    }

    /// Compile attempts this state has paid so far. Zero for
    /// a state that was created but never dispatched.
    pub fn compile_count(&self) -> u64 {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .compiles
    }

    /// Whether the state's own constant set is already
    /// compiled. Never triggers a compile.
    pub fn is_compiled(&self) -> bool {
        self.compiled_spirv().is_some()
    }

    /// The compiled module for the state's own constant set,
    /// if a dispatch already compiled it. Never triggers a
    /// compile; `None` for a never-dispatched state.
    pub fn compiled_spirv(&self) -> Option<Arc<Vec<u32>>> {
        let key = function_constant_key(&self.constants);
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .modules
            .get(&key)
            .cloned()
    }

    /// First-dispatch preparation with the state's own
    /// function constants: compile once, cache, and return
    /// the SPIR-V module. Repeat calls return the cached
    /// module without recompiling. A kernel that cannot
    /// compile returns its typed `ComputeError` here.
    pub fn prepare_dispatch(&self) -> Result<Arc<Vec<u32>>, ComputeError> {
        self.prepare_dispatch_with_constants(&self.constants)
    }

    /// First-dispatch preparation for an explicit
    /// function-constant set, cached per set on this state:
    /// a different set compiles separately, the same set
    /// reuses its module.
    pub fn prepare_dispatch_with_constants(
        &self,
        constants: &FunctionConstantValues,
    ) -> Result<Arc<Vec<u32>>, ComputeError> {
        let key = function_constant_key(constants);
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(module) = cache.modules.get(&key) {
            return Ok(module.clone());
        }
        cache.compiles += 1;
        // The compile runs on a shared-pool worker under
        // the per-owner cap, so a bursting owner queues
        // instead of holding every thread.
        let kernel = self.kernel.clone();
        let constants = constants.clone();
        let module = Arc::new(shared_compile_pool().submit_blocking(
            self.owner,
            CompileJobKind::Pipeline,
            move || {
                compile_kernel_to_spirv_with_constants(&kernel, &constants)
                    .map_err(ComputeError::from)
            },
        )?);
        cache.modules.insert(key, module.clone());
        Ok(module)
    }
}

#[derive(Debug, Clone)]
pub struct MTLRenderPassDescriptor {
    pub clear_color: [f32; 4],
    pub load_action: String,
    /// The color attachment's range in its Shared block, when
    /// the attachment is a Shared texture.
    pub color_attachment: Option<coherence::SharedRange>,
    /// Whether a color attachment is bound at all. A bound
    /// non-Shared attachment records no Shared write; only a
    /// pass with no bound attachment records an unbound
    /// write for coherence purposes.
    pub attachment_bound: bool,
}

impl MTLRenderPassDescriptor {
    pub fn new(clear_color: [f32; 4]) -> Self {
        Self {
            clear_color,
            load_action: "clear".to_string(),
            color_attachment: None,
            attachment_bound: false,
        }
    }

    /// Bind `texture` as the color attachment. A Shared
    /// attachment records a bound write of its range at pass
    /// begin (plus a bound read when the load action loads);
    /// a non-Shared attachment binds the pass without
    /// entering Shared coherence tracking.
    pub fn with_color_attachment(mut self, texture: &MTLTexture) -> Self {
        self.color_attachment = texture.shared_range();
        self.attachment_bound = true;
        self
    }
}

#[derive(Debug)]
pub struct MTLCommandQueue {
    pub device_name: String,
    next_buffer_id: u32,
}

impl MTLCommandQueue {
    pub fn make_command_buffer(&mut self) -> MTLCommandBuffer {
        self.next_buffer_id += 1;
        MTLCommandBuffer {
            backend: RecordingBackend::new(),
            committed: false,
            resident: Vec::new(),
            coherence: coherence::CoherenceTracker::new(),
            placements: std::collections::BTreeMap::new(),
        }
    }
}

/// A command buffer: Metal calls record Vulkan commands.
///
/// The buffer also carries the written-range coherence
/// record (`coherence` module): every explicit write site
/// (blits, render and compute passes, buffer slots,
/// `use_resource` with write access) records the Shared
/// ranges it writes, on coherent and non-coherent devices
/// alike, so completion sync on non-coherent host-visible
/// memory flushes and invalidates only the ranges that were
/// actually touched.
#[derive(Debug)]
pub struct MTLCommandBuffer {
    backend: RecordingBackend,
    committed: bool,
    resident: Vec<ResidentResource>,
    coherence: coherence::CoherenceTracker,
    /// Declared Shared placements by resource id, for
    /// resolving `use_resource` and replayed commands to
    /// heap blocks. Standalone resources resolve to their
    /// own block (their id) without a declaration.
    placements: std::collections::BTreeMap<u32, coherence::SharedRange>,
}

impl MTLCommandBuffer {
    pub fn begin_render_pass(&mut self, descriptor: &MTLRenderPassDescriptor) {
        self.coherence.encoder_opened();
        if descriptor.attachment_bound {
            if let Some(range) = descriptor.color_attachment {
                if descriptor.load_action == "load" {
                    self.coherence.record_read(range);
                }
                self.coherence.record_write(range);
            }
        } else {
            self.coherence.record_unbound_write();
        }
        self.backend.record(VulkanCommand::BeginRenderPass {
            clear_color: descriptor.clear_color,
        });
        self.backend.record(VulkanCommand::ClearColor {
            clear_color: descriptor.clear_color,
        });
    }

    pub fn set_render_pipeline(&mut self, pipeline: &MTLRenderPipelineState) {
        self.backend.record(VulkanCommand::BindPipeline {
            pipeline_id: pipeline.id,
        });
    }

    pub fn set_vertex_buffer(&mut self, buffer: &MTLBuffer) {
        self.note_buffer_placement(buffer);
        if let Some(range) = buffer.shared_range() {
            self.coherence.record_read(range);
        }
        self.backend.record(VulkanCommand::BindVertexBuffer {
            buffer_id: buffer.id,
        });
    }

    pub fn draw_primitives(&mut self, vertex_count: u32) {
        if self.coherence.open_encoders() == 0 {
            self.coherence.record_unbound_write();
        }
        self.backend.record(VulkanCommand::Draw {
            vertex_count,
            first_vertex: 0,
        });
    }

    /// Record a compute dispatch with no bound slots known to
    /// this buffer: the dispatch reads and writes unbound.
    /// Bound dispatches go through the compute encoder, which
    /// records its slots exactly.
    pub fn dispatch_compute(&mut self, x: u32, y: u32, z: u32) {
        self.coherence.record_unbound_read();
        self.coherence.record_unbound_write();
        self.backend.record(VulkanCommand::DispatchCompute {
            group_count_x: x,
            group_count_y: y,
            group_count_z: z,
        });
    }

    pub fn end_render_pass(&mut self) {
        self.coherence.encoder_closed();
        self.backend.record(VulkanCommand::EndRenderPass);
    }

    pub fn commit(&mut self) {
        self.committed = true;
        self.coherence.set_committed();
    }

    /// Record one raw translated command, as a capture replay
    /// does. Normal Metal calls go through the typed methods
    /// above; this exists so a replay reproduces the exact
    /// command list, including commands the typed methods emit
    /// in pairs. Coherence recording follows the command: a
    /// replayed copy writes its destination block, a replayed
    /// pass with no attachment on record writes unbound.
    pub fn replay_command(&mut self, cmd: VulkanCommand) {
        self.record_command_coherence(&cmd);
        self.backend.record(cmd);
    }

    /// Record a translated command without coherence
    /// recording. Encoders use this when they record the
    /// exact Shared ranges themselves (the command forms do
    /// not carry blit offsets).
    pub(crate) fn record_translated(&mut self, cmd: VulkanCommand) {
        self.backend.record(cmd);
    }

    fn record_command_coherence(&mut self, cmd: &VulkanCommand) {
        match cmd {
            VulkanCommand::BeginRenderPass { .. } => {
                self.coherence.encoder_opened();
                self.coherence.record_unbound_write();
            }
            VulkanCommand::EndRenderPass => self.coherence.encoder_closed(),
            VulkanCommand::BindVertexBuffer { buffer_id } => {
                if let Some(range) = self.resolve_shared_range(ArgumentResourceRef::Buffer {
                    id: *buffer_id,
                    offset: 0,
                }) {
                    self.coherence.record_read(range);
                }
            }
            VulkanCommand::Draw { .. } | VulkanCommand::DrawIndexed { .. } => {
                if self.coherence.open_encoders() == 0 {
                    self.coherence.record_unbound_write();
                }
            }
            VulkanCommand::DispatchCompute { .. } => {
                self.coherence.record_unbound_read();
                self.coherence.record_unbound_write();
            }
            VulkanCommand::CopyBuffer {
                src_buffer,
                dst_buffer,
                size,
            } => {
                if let Some(range) = self.resolve_shared_range(ArgumentResourceRef::Buffer {
                    id: *src_buffer,
                    offset: 0,
                }) {
                    self.coherence
                        .record_read(range.subrange(0, *size));
                }
                if let Some(range) = self.resolve_shared_range(ArgumentResourceRef::Buffer {
                    id: *dst_buffer,
                    offset: 0,
                }) {
                    self.coherence
                        .record_write(range.subrange(0, *size));
                }
            }
            VulkanCommand::FillBuffer {
                buffer_id, length, ..
            } => {
                if let Some(range) = self.resolve_shared_range(ArgumentResourceRef::Buffer {
                    id: *buffer_id,
                    offset: 0,
                }) {
                    self.coherence
                        .record_write(range.subrange(0, *length as u64));
                }
            }
            VulkanCommand::CopyBufferToImage {
                buffer_id,
                image_id,
            } => {
                if let Some(range) = self.resolve_shared_range(ArgumentResourceRef::Buffer {
                    id: *buffer_id,
                    offset: 0,
                }) {
                    self.coherence.record_read(range);
                }
                if let Some(range) =
                    self.resolve_shared_range(ArgumentResourceRef::Texture { id: *image_id })
                {
                    self.coherence.record_write(range);
                }
            }
            VulkanCommand::CopyTexture {
                src_texture,
                dst_texture,
            } => {
                if let Some(range) =
                    self.resolve_shared_range(ArgumentResourceRef::Texture { id: *src_texture })
                {
                    self.coherence.record_read(range);
                }
                if let Some(range) =
                    self.resolve_shared_range(ArgumentResourceRef::Texture { id: *dst_texture })
                {
                    self.coherence.record_write(range);
                }
            }
            VulkanCommand::StagingCopy {
                texture_id,
                upload,
                size,
            } => {
                if let Some(range) =
                    self.resolve_shared_range(ArgumentResourceRef::Texture { id: *texture_id })
                {
                    let range = range.subrange(0, *size);
                    if *upload {
                        self.coherence.record_write(range);
                    } else {
                        self.coherence.record_read(range);
                    }
                }
            }
            VulkanCommand::ClearColor { .. }
            | VulkanCommand::BindPipeline { .. }
            | VulkanCommand::SetViewport { .. }
            | VulkanCommand::SetScissor { .. }
            | VulkanCommand::SynchronizeTexture { .. } => {}
        }
    }

    /// Resolve a resource reference to its Shared range: the
    /// declared placement when one is on record (heap-placed
    /// resources), otherwise the resource's own block at the
    /// reference offset, whole-block sized. Samplers carry no
    /// memory and resolve to `None`.
    pub fn resolve_shared_range(
        &self,
        resource: ArgumentResourceRef,
    ) -> Option<coherence::SharedRange> {
        let (id, offset) = match resource {
            ArgumentResourceRef::Buffer { id, offset } => (id, offset as u64),
            ArgumentResourceRef::ArgumentBuffer { id, offset } => (id, offset as u64),
            ArgumentResourceRef::Texture { id } => (id, 0),
            ArgumentResourceRef::Sampler { .. } => return None,
        };
        match self.placements.get(&id) {
            Some(range) => Some(range.subrange(offset, coherence::WHOLE_BLOCK)),
            None => Some(coherence::SharedRange::new(
                id,
                offset,
                coherence::WHOLE_BLOCK,
            )),
        }
    }

    /// Declare where resource `id` sits in a Shared block, so
    /// `use_resource` and replayed commands resolve to the
    /// heap block instead of the resource's own block.
    pub fn declare_shared_placement(&mut self, id: u32, range: coherence::SharedRange) {
        self.placements.insert(id, range);
    }

    pub(crate) fn note_buffer_placement(&mut self, buffer: &MTLBuffer) {
        if let Some(range) = buffer.shared_range() {
            self.placements.insert(buffer.id, range);
        }
    }

    pub(crate) fn note_texture_placement(&mut self, texture: &MTLTexture) {
        if let Some(range) = texture.shared_range() {
            self.placements.insert(texture.id, range);
        }
    }

    /// Record a Shared read at an explicit read site.
    pub fn record_shared_read(&mut self, range: coherence::SharedRange) {
        self.coherence.record_read(range);
    }

    /// Record a Shared write at an explicit write site.
    pub fn record_shared_write(&mut self, range: coherence::SharedRange) {
        self.coherence.record_write(range);
    }

    /// Record a write whose target block is unknown.
    pub fn record_unbound_write(&mut self) {
        self.coherence.record_unbound_write();
    }

    /// Record a read whose source block is unknown.
    pub fn record_unbound_read(&mut self) {
        self.coherence.record_unbound_read();
    }

    pub fn note_encoder_opened(&mut self) {
        self.coherence.encoder_opened();
    }

    pub fn note_encoder_closed(&mut self) {
        self.coherence.encoder_closed();
    }

    /// Whether this command buffer may read Shared memory
    /// outside its recorded read set. Conservative: `true`
    /// while committed, while an encoder is open, or after
    /// an unbound read.
    pub fn reads_unbound(&self) -> bool {
        self.coherence.reads_unbound()
    }

    /// Whether this command buffer may write Shared memory
    /// outside its recorded written set. Conservative:
    /// `true` while committed, while an encoder is open, or
    /// after an unbound write.
    pub fn writes_unbound(&self) -> bool {
        self.coherence.writes_unbound()
    }

    /// Whether this command buffer wrote Shared block `id`.
    /// Conservative while committed, while an encoder is
    /// open, or after an unbound write; otherwise exact.
    pub fn wrote_block(&self, id: coherence::SharedBlockId) -> bool {
        self.coherence.wrote_block(id)
    }

    /// Declare that this command buffer reads Shared block
    /// `id`. The block joins the read set for flush planning
    /// and invalidates nothing unless also written.
    pub fn declare_read_block(&mut self, id: coherence::SharedBlockId) {
        self.coherence.declare_read_block(id);
    }

    /// Recorded written ranges for `id`, merged and sorted.
    /// Recording is append-only; the merge runs on read and
    /// is cached until the next record for the block.
    pub fn written_ranges(&self, id: coherence::SharedBlockId) -> Vec<coherence::ByteRange> {
        self.coherence.written_ranges(id)
    }

    /// Recorded read ranges for `id`, merged and sorted,
    /// cached like `written_ranges`.
    pub fn read_ranges(&self, id: coherence::SharedBlockId) -> Vec<coherence::ByteRange> {
        self.coherence.read_ranges(id)
    }

    /// The coherence record behind the queries and plans.
    pub fn coherence_tracker(&self) -> &coherence::CoherenceTracker {
        &self.coherence
    }

    /// Invalidate ranges for `id` on a non-coherent device:
    /// only ranges this command buffer wrote (the whole block
    /// after an unbound write). Empty for coherent blocks and
    /// for blocks only read.
    pub fn invalidate_plan_for(
        &self,
        id: coherence::SharedBlockId,
        atom: u64,
        info: Option<coherence::BlockInfo>,
    ) -> Vec<coherence::SharedRange> {
        self.coherence.invalidate_plan_for(id, atom, info)
    }

    /// Flush ranges for `cpu_written` on a non-coherent
    /// device: only the parts this command buffer reads.
    pub fn flush_plan(
        &self,
        cpu_written: &[coherence::SharedRange],
        atom: u64,
        block_info: impl Fn(coherence::SharedBlockId) -> Option<coherence::BlockInfo>,
    ) -> Vec<coherence::SharedRange> {
        self.coherence.flush_plan(cpu_written, atom, block_info)
    }

    /// The full flush and invalidate plan for this command
    /// buffer on a non-coherent device.
    pub fn sync_plan(
        &self,
        cpu_written: &[coherence::SharedRange],
        atom: u64,
        block_info: impl Fn(coherence::SharedBlockId) -> Option<coherence::BlockInfo>,
    ) -> coherence::SyncPlan {
        self.coherence.sync_plan(cpu_written, atom, block_info)
    }

    /// A blit encoder borrowing this buffer. It performs the
    /// copies on the host resources and records the matching
    /// Vulkan commands.
    pub fn blit_command_encoder(&mut self) -> encoders::MTLBlitCommandEncoder<'_> {
        encoders::MTLBlitCommandEncoder::new(self)
    }

    /// A render encoder borrowing this buffer. It begins the
    /// render pass from the descriptor at once.
    pub fn render_command_encoder(
        &mut self,
        descriptor: &MTLRenderPassDescriptor,
    ) -> encoders::MTLRenderCommandEncoder<'_> {
        encoders::MTLRenderCommandEncoder::new(self, descriptor)
    }

    /// A compute encoder borrowing this buffer. Buffer and
    /// texture slots bound writable record Shared writes at
    /// dispatch; read slots record reads.
    pub fn compute_command_encoder(&mut self) -> encoders::MTLComputeCommandEncoder<'_> {
        encoders::MTLComputeCommandEncoder::new(self)
    }

    pub fn is_committed(&self) -> bool {
        self.committed
    }

    /// Declare a resource resident for this command buffer
    /// (the record behind `useResource:usage:`). Declaring
    /// the same resource twice keeps the wider usage:
    /// ReadWrite wins over Read or Write. The declaration is
    /// also a coherence site: write access records a Shared
    /// write of the resource's block range, read access
    /// records a read and declares the block read.
    pub fn use_resource(&mut self, resource: ArgumentResourceRef, usage: MTLResourceUsage) {
        match self.resident.iter_mut().find(|r| r.resource == resource) {
            Some(existing) => {
                if existing.usage != usage {
                    existing.usage = MTLResourceUsage::ReadWrite;
                }
            }
            None => self.resident.push(ResidentResource { resource, usage }),
        }
        if let Some(range) = self.resolve_shared_range(resource) {
            match usage {
                MTLResourceUsage::Read => {
                    self.coherence.record_read(range);
                    self.coherence.declare_read_block(range.block);
                }
                MTLResourceUsage::Write => self.coherence.record_write(range),
                MTLResourceUsage::ReadWrite => {
                    self.coherence.record_read(range);
                    self.coherence.record_write(range);
                }
            }
        }
    }

    /// Every residency declaration recorded on this buffer,
    /// in declaration order.
    pub fn resident_resources(&self) -> &[ResidentResource] {
        &self.resident
    }

    pub fn is_resident(&self, resource: ArgumentResourceRef) -> bool {
        self.resident.iter().any(|r| r.resource == resource)
    }

    pub fn commands(&self) -> &[VulkanCommand] {
        self.backend.commands()
    }
}

/// Translate one triangle render pass: clear, bind pipeline and
/// vertex buffer, draw three vertices, end the pass.
pub fn translate_triangle(
    buffer: &mut MTLCommandBuffer,
    pipeline: &MTLRenderPipelineState,
    vertex_buffer: &MTLBuffer,
    clear_color: [f32; 4],
) {
    let descriptor = MTLRenderPassDescriptor::new(clear_color);
    buffer.begin_render_pass(&descriptor);
    buffer.set_render_pipeline(pipeline);
    buffer.set_vertex_buffer(vertex_buffer);
    buffer.draw_primitives(3);
    buffer.end_render_pass();
    buffer.commit();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_creates_buffer_and_texture_with_vulkan_descriptors() {
        let device = MTLDevice::default_device();
        let buffer = device.new_buffer(1, 48).unwrap();
        assert_eq!(
            buffer.descriptor(),
            VkBufferCreateInfo {
                size: 48,
                usage: VK_BUFFER_USAGE_VERTEX
            }
        );
        assert!(device.new_buffer(2, 0).is_err());
        let mut texture = device
            .new_texture(1, 2, 2, "VK_FORMAT_B8G8R8A8_UNORM")
            .unwrap();
        assert_eq!(
            texture.descriptor(),
            VkImageCreateInfo {
                width: 2,
                height: 2,
                format: "VK_FORMAT_B8G8R8A8_UNORM".to_string(),
                usage: VK_IMAGE_USAGE_COLOR_ATTACHMENT | VK_IMAGE_USAGE_SAMPLED,
            }
        );
        texture.set_pixel(0, 0, CGColor::red());
        assert_eq!(texture.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(texture.pixel(5, 5), None);
    }

    #[test]
    fn buffer_write_is_bounds_checked() {
        let mut buffer = MTLBuffer::new(1, 4).unwrap();
        buffer.write(0, &[1, 2, 3, 4]).unwrap();
        assert_eq!(buffer.contents(), &[1, 2, 3, 4]);
        assert!(buffer.write(3, &[1, 2]).is_err());
    }

    #[test]
    fn triangle_translates_to_recorded_vulkan_commands() {
        let device = MTLDevice::default_device();
        let pipeline = MTLRenderPipelineState::new(7, "triangle", "vertex_main", "fragment_main");
        let buffer = device.new_buffer(1, 36).unwrap();
        let mut queue = device.new_command_queue();
        let mut cmd = queue.make_command_buffer();
        translate_triangle(&mut cmd, &pipeline, &buffer, [0.0, 0.0, 0.0, 1.0]);
        assert!(cmd.is_committed());
        assert_eq!(
            cmd.commands(),
            &[
                VulkanCommand::BeginRenderPass {
                    clear_color: [0.0, 0.0, 0.0, 1.0]
                },
                VulkanCommand::ClearColor {
                    clear_color: [0.0, 0.0, 0.0, 1.0]
                },
                VulkanCommand::BindPipeline { pipeline_id: 7 },
                VulkanCommand::BindVertexBuffer { buffer_id: 1 },
                VulkanCommand::Draw {
                    vertex_count: 3,
                    first_vertex: 0
                },
                VulkanCommand::EndRenderPass,
            ]
        );
    }

    #[test]
    fn pipeline_state_carries_shader_names() {
        let pipeline = MTLRenderPipelineState::new(3, "p", "vs", "fs");
        assert_eq!(pipeline.vertex_function, "vs");
        assert_eq!(pipeline.fragment_function, "fs");
        assert_eq!(
            pipeline.color_attachment_format,
            MTLPixelFormat::bgra8_unorm()
        );
    }
}

/// Integration proof. AArch64 only: the trampoline is compiled out
/// on x86_64, and this test is excluded there. Renders a Metal
/// triangle to a framebuffer, plays a sine buffer to the WAV sink,
/// and runs guest code returning 42.
#[cfg(all(test, target_arch = "aarch64"))]
mod integration {
    use super::*;
    use avfoundation::audio_output::{
        sine_wave, AudioOutputBridge, WavFileSink,
    };
    use guest_memory::RealMapping;
    use native_executor::{enter_guest, GuestState};

    const GUEST_42: &[u8] = &[0x40, 0x05, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6];
    // mov x0, #21; ret (21 << 5 = 0x2a0, same shift as GUEST_42)
    const GUEST_21: &[u8] = &[0xa0, 0x02, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6];

    #[test]
    fn msl_spirv_swift_builder_semaphore_returns_42() {
        use darwin_kernel::sync::DarwinSemaphore;
        use darwin_kernel::DarwinLayer;
        use msl::{render_msl_triangle, MslProgram};
        use spirv::{compile_msl_to_spirv, validate_spirv};
        use std::sync::{Arc, Mutex};
        use swift_runtime::wrappers::ArrayBuilder;

        // 1. MSL -> SPIR-V: the compiled modules validate, and the
        // same program renders a red triangle through the CPU
        // rasterizer (lavapipe is x86_64-only, so the Vulkan side
        // is proven by the host test, not here).
        let source = r#"
            vertex float4 vmain(float2 position [[position]], constant float2 *scale [[buffer(0)]]) {
                return float4(position.x * scale.x, position.y * scale.y, 0.0, 1.0);
            }
            fragment float4 fmain(float4 in [[stage_in]], constant float4 *color [[buffer(0)]], constant float4 *color2 [[buffer(1)]]) {
                return color;
            }
        "#;
        let program = MslProgram::parse(source).unwrap();
        let compiled = compile_msl_to_spirv(&program).unwrap();
        validate_spirv(&compiled.vertex).unwrap();
        validate_spirv(&compiled.fragment).unwrap();
        let uniforms = Uniforms {
            scale: [2.0, 2.0],
            color: [1.0, 0.0, 0.0, 1.0],
            ..Uniforms::default()
        };
        let fb = render_msl_triangle(64, 64, &program, &uniforms, [0.0, 0.0, 1.0, 1.0])
            .unwrap();
        assert_eq!(fb.pixel(32, 32), Some([255, 0, 0, 255]));

        // 2. A Swift result builder builds a list of 21 items.
        let items = ArrayBuilder::build_array(vec![
            ArrayBuilder::build_block((1..=10).collect::<Vec<i64>>()),
            ArrayBuilder::build_optional(Some(11)),
            ArrayBuilder::build_either(
                Some(vec![12, 13, 14, 15, 16, 17, 18, 19, 20, 21]),
                None,
            ),
        ]);
        assert_eq!(items.len(), 21);

        // 3. A Darwin semaphore gates the flow: the guest pthread
        // runs `mov x0, #21; ret`, the main thread joins it, and
        // only then signals the semaphore. A worker thread blocked
        // on the semaphore computes the sum once released, so the
        // 42 cannot be produced before the guest thread returns.
        let sem = DarwinSemaphore::new(0);
        let exec = RealMapping::new_exec(GUEST_21).unwrap();
        let start = exec.as_ptr() as u64;
        let mut layer = DarwinLayer::new();
        let thread = layer.pthread_create(None, start, 0).unwrap();
        let items_len = items.len() as u64;
        let guest_slot = Arc::new(Mutex::new(None::<u64>));
        let guest_slot2 = Arc::clone(&guest_slot);
        let total = Arc::new(Mutex::new(None::<u64>));
        let total2 = Arc::clone(&total);
        let sem2 = sem.clone();
        let worker = std::thread::spawn(move || {
            sem2.wait();
            let guest = guest_slot2
                .lock()
                .unwrap()
                .expect("guest result was stored before the signal");
            *total2.lock().unwrap() = Some(items_len + guest);
        });
        let guest_result = layer.pthread_join(thread).unwrap();
        assert_eq!(guest_result, 21);
        *guest_slot.lock().unwrap() = Some(guest_result);
        sem.signal();
        worker.join().unwrap();
        let total = total.lock().unwrap().expect("worker computed the sum");
        assert_eq!(total, 42);
    }

    #[test]
    fn milestone_28_integration_returns_42() {
        use compute::{compile_kernel_to_spirv, run_kernel_cpu};
        use darwin_kernel::DarwinLayer;
        use msl::MslKernel;
        use spirv::validate_spirv;
        use spotlight_icloud::{CSSearchableIndex, CSSearchableItem};
        use uikit::UIKitRuntime;

        // 1. A compute kernel adds two arrays to 42. The kernel
        // also compiles to a real SPIR-V compute module that
        // validates here; the lavapipe dispatch of the same
        // module is proven by the host test, since Vulkan is
        // x86_64-only.
        let add_source = r#"
            kernel void add_arrays(device const float *a [[buffer(0)]], device const float *b [[buffer(1)]], device float *out [[buffer(2)]], uint gid [[thread_position_in_grid]]) {
                out[gid] = a[gid] + b[gid];
            }
        "#;
        let add_kernel = MslKernel::parse(add_source).unwrap();
        let spv = compile_kernel_to_spirv(&add_kernel).unwrap();
        validate_spirv(&spv).unwrap();
        let a = [10.0f32, 11.0];
        let b = [11.0f32, 10.0];
        let added = run_kernel_cpu(&add_kernel, &[("a", &a), ("b", &b)], 2).unwrap();
        assert_eq!(added, vec![21.0, 21.0]);
        assert_eq!(added.iter().sum::<f32>(), 42.0);

        // The square kernel runs on the CPU too, with exact
        // values.
        let square_source = r#"
            kernel void square(device const float *a [[buffer(0)]], device float *out [[buffer(1)]], uint gid [[thread_position_in_grid]]) {
                out[gid] = a[gid] * a[gid];
            }
        "#;
        let square_kernel = MslKernel::parse(square_source).unwrap();
        validate_spirv(&compile_kernel_to_spirv(&square_kernel).unwrap()).unwrap();
        let base = [1.0f32, 2.0, 3.0, 4.0];
        let squared = run_kernel_cpu(&square_kernel, &[("a", &base)], 4).unwrap();
        assert_eq!(squared, vec![1.0, 4.0, 9.0, 16.0]);

        // 2. A picker with 42 rows selects row 21.
        let mut rt = UIKitRuntime::new();
        let rows: Vec<String> = (0..42).map(|n| n.to_string()).collect();
        let picker = rt.create_picker(vec![rows]).unwrap();
        rt.select_picker_row(picker, 21, 0).unwrap();
        let picked = rt.pickers[&picker].selected_row(0).unwrap();
        assert_eq!(picked, 21);
        assert_eq!(
            rt.pickers[&picker].delegate_events,
            vec!["didSelectRow 21 inComponent 0: 21".to_string()]
        );

        // 3. A spotlight search finds 21 of 42 indexed items.
        let mut index = CSSearchableIndex::new();
        let items: Vec<CSSearchableItem> = (0..42)
            .map(|n| {
                if n % 2 == 0 {
                    CSSearchableItem::new(
                        &format!("item-{n}"),
                        &format!("Answer {n}"),
                        "the answer is here",
                    )
                } else {
                    CSSearchableItem::new(
                        &format!("item-{n}"),
                        &format!("Note {n}"),
                        "something else entirely",
                    )
                }
            })
            .collect();
        index.index_items(items);
        assert_eq!(index.item_count(), 42);
        let found = index.search("answer").unwrap();
        assert_eq!(found.len(), 21);

        // 4. The guest returns 21 through the trampoline, and
        // the flow returns 42: the picked row plus the guest
        // result, gated on the kernel sum and the search count.
        let exec = RealMapping::new_exec(GUEST_21).unwrap();
        let start = exec.as_ptr() as u64;
        let mut layer = DarwinLayer::new();
        let thread = layer.pthread_create(None, start, 0).unwrap();
        let guest = layer.pthread_join(thread).unwrap();
        assert_eq!(guest, 21);
        assert_eq!(picked as u64 + guest, 42);
    }

    #[test]
    fn render_triangle_and_audio_returns_42() {
        let fb =
            rasterizer::render_metal_triangle(64, 64, [0.0, 0.0, 1.0, 1.0]).unwrap();
        assert_eq!(fb.pixel(32, 32), Some([255, 0, 0, 255]));
        assert_eq!(fb.pixel(0, 0), Some([0, 0, 255, 255]));

        let samples = sine_wave(440.0, 44100, 1, 1.0, 0.8);
        assert_eq!(samples.len(), 44100);
        let path = std::env::temp_dir().join("ios-runtime-m12-sine.wav");
        let mut bridge = AudioOutputBridge::new(44100, 1, WavFileSink::new(1)).unwrap();
        bridge.create().unwrap();
        bridge.start().unwrap();
        bridge.write_samples(&samples).unwrap();
        bridge.stop().unwrap();
        let info = bridge.into_sink().finish_wav(&path, 44100, 1).unwrap();
        assert_eq!(info.sample_count, 44100);
        assert!((info.duration - 1.0).abs() < 1e-9);
        assert!(info.peak > 20000);

        let exec = RealMapping::new_exec(GUEST_42).unwrap();
        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let mut state = GuestState {
            regs: [0; 31],
            sp: top,
            pc: exec.as_ptr() as u64,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let ret = enter_guest(&mut state).expect("guest code runs");
        assert_eq!(ret, 42);
    }

    #[test]
    fn syscall_capture_regex_returns_42() {
        use darwin_kernel::syscalls::{
            enc_add_imm, enc_b_cond, enc_blr, enc_cmp_rr, enc_ldr_literal,
            enc_movz, enc_pop_lr, enc_push_lr, enc_ret, SyscallBridge,
            SYSCALL_SENTINEL,
        };
        use darwin_kernel::{
            DarwinCompat, DarwinLayer, MAP_ANON, MAP_PRIVATE, SYS_MMAP,
            VM_PROT_READ, VM_PROT_WRITE,
        };
        use swift_runtime::regex::SwiftRegex;

        // Guest code builder: instructions plus a literal pool,
        // the same shape as the syscall bridge's own test.
        struct GuestCode {
            words: Vec<u32>,
            lits: Vec<(usize, u32, u64)>,
        }
        impl GuestCode {
            fn new() -> Self {
                Self {
                    words: Vec::new(),
                    lits: Vec::new(),
                }
            }
            fn emit(&mut self, word: u32) {
                self.words.push(word);
            }
            fn ldr(&mut self, reg: u32, value: u64) {
                let idx = self.words.len();
                self.words.push(enc_ldr_literal(reg, 0));
                self.lits.push((idx, reg, value));
            }
            /// Call the syscall stub, then check for the
            /// sentinel: on a match, restore x30 from the
            /// prologue save and return to the host.
            fn call_syscall(&mut self, stub_addr: u64) {
                self.ldr(17, stub_addr);
                self.emit(enc_blr(17));
                self.ldr(9, SYSCALL_SENTINEL);
                self.emit(enc_cmp_rr(0, 9));
                self.emit(enc_b_cond(1, 12));
                self.emit(enc_pop_lr());
                self.emit(enc_ret());
            }
            fn finish(mut self) -> Vec<u8> {
                while self.words.len() % 2 != 0 {
                    self.words.push(0xd503_201f); // nop
                }
                let code_bytes = self.words.len() * 4;
                for (i, (idx, reg, _)) in self.lits.iter().enumerate() {
                    let pool_off = code_bytes + i * 8;
                    let rel = pool_off as i32 - (*idx as i32) * 4;
                    self.words[*idx] = enc_ldr_literal(*reg, rel);
                }
                let mut bytes = Vec::new();
                for w in &self.words {
                    bytes.extend_from_slice(&w.to_le_bytes());
                }
                for (_, _, value) in &self.lits {
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
                bytes
            }
        }

        // 1. Guest syscall: write "21" to fd 1, then getpid, add
        // 20, and return 21. getpid itself returns 1, the guest
        // pid; the +20 is guest arithmetic, stated here so the 21
        // is not mistaken for the pid.
        let mut bridge = SyscallBridge::new().unwrap();
        let stub_addr = bridge.stub_addr();
        let mut layer = DarwinLayer::new();
        let buf = layer
            .syscall(
                SYS_MMAP,
                &[
                    0,
                    0x1000,
                    (VM_PROT_READ | VM_PROT_WRITE) as u64,
                    (MAP_PRIVATE | MAP_ANON) as u64,
                    u64::MAX,
                    0,
                ],
            )
            .unwrap();
        unsafe {
            std::ptr::copy_nonoverlapping(b"21".as_ptr(), buf as *mut u8, 2);
        }
        let mut code = GuestCode::new();
        code.emit(enc_push_lr());
        // write(1, buf, 2)
        code.emit(enc_movz(0, 1));
        code.ldr(1, buf);
        code.emit(enc_movz(2, 2));
        code.emit(enc_movz(16, 4)); // SYS_WRITE
        code.call_syscall(stub_addr);
        // getpid()
        code.emit(enc_movz(16, 20)); // SYS_GETPID
        code.call_syscall(stub_addr);
        code.emit(enc_add_imm(0, 0, 20));
        code.emit(enc_pop_lr());
        code.emit(enc_ret());
        let bytes = code.finish();
        let exec = RealMapping::new_exec(&bytes).unwrap();
        let code_base = exec.as_ptr() as u64;
        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let entry = GuestState {
            regs: [0; 31],
            sp: top,
            pc: code_base,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let guest = bridge.run(&mut layer, entry).unwrap();
        assert_eq!(guest, 21);
        assert_eq!(bridge.calls(), 2);
        assert_eq!(layer.stdout_captured(), b"21");
        assert!(bridge.last_error().is_none());

        // 2. A capture replays 21 commands: three triangle
        // passes (6 commands each) plus three compute dispatches.
        let device = MTLDevice::default_device();
        let pipeline = MTLRenderPipelineState::new(
            7,
            "triangle",
            "vertex_main",
            "fragment_main",
        );
        let buffer = device.new_buffer(1, 36).unwrap();
        let mut queue = device.new_command_queue();
        let mut cmd = queue.make_command_buffer();
        for _ in 0..3 {
            translate_triangle(&mut cmd, &pipeline, &buffer, [0.0, 0.0, 0.0, 1.0]);
        }
        cmd.dispatch_compute(1, 1, 1);
        cmd.dispatch_compute(2, 1, 1);
        cmd.dispatch_compute(3, 1, 1);
        cmd.commit();
        assert_eq!(cmd.commands().len(), 21);
        let mut manager = MTLCaptureManager::new();
        manager.start_capture("m37").unwrap();
        manager.capture_command_buffer(&cmd).unwrap();
        let frame = manager.stop_capture().unwrap();
        assert_eq!(frame.commands.len(), 21);
        let mut replayed = queue.make_command_buffer();
        manager.replay_frame_into(0, &mut replayed).unwrap();
        assert_eq!(replayed.commands(), cmd.commands());

        // 3. A regex matches 21 of 42 strings.
        let re = SwiftRegex::new(r"^pass-\d+$").unwrap();
        let strings: Vec<String> = (0..21)
            .map(|n| format!("pass-{n}"))
            .chain((0..21).map(|n| format!("fail-{n}")))
            .collect();
        let matched = strings
            .iter()
            .filter(|s| re.matches_string(s))
            .count();
        assert_eq!(matched, 21);

        // 4. The flow returns 42: the guest result plus the
        // regex count, gated on the capture replay.
        assert_eq!(guest as usize + matched, 42);
    }
}
