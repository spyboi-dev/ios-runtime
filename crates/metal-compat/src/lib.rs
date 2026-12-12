//! Metal-compatible API surface with a Vulkan translation record
//! and a CPU rasterizer that executes the recorded commands into
//! real pixels. Milestone 12: `rasterizer` draws the triangle the
//! translation records, and `vulkan` (x86_64 host only) runs the
//! same triangle through the lavapipe software Vulkan device and
//! compares pixels. No GPU is involved anywhere here.

pub mod advanced;
pub mod argument_encoder;
pub mod capture;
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
#[cfg(any(target_arch = "x86_64", target_os = "android"))]
pub mod vulkan;

pub use advanced::{
    tessellate_triangle, AdvancedMetalError, FunctionConstantValues,
    MTLAccelerationStructure, MTLArgumentBuffer, MTLIndirectCommandBuffer,
    MTLTessellationState, RayHit, TessellationPatchType,
};
pub use argument_encoder::{
    gpu_address, layout_argument_buffer, ArgumentBufferLayout, ArgumentDataType,
    ArgumentEncoderError, ArgumentEncoderResult, ArgumentResourceRef,
    MTLArgumentBuffersTier, MTLArgumentDescriptor, MTLArgumentEncoder,
    MTLResourceUsage, ResidentResource, ARGUMENT_BUFFER_ALIGNMENT,
    ARGUMENT_BUFFER_OFFSET_ALIGNMENT, GPU_ADDRESS_SIZE,
};
pub use capture::{
    CapturedFrame, HeapAllocation, HeapAllocationKind, MTLCaptureManager,
    MTLHeap, HEAP_ALIGNMENT,
};
pub use compute::{
    compile_kernel_to_spirv, compile_kernel_to_spirv_with_constants,
    run_kernel_cpu, run_kernel_cpu_with_constants, ComputeError, COMPUTE_LOCAL_SIZE,
};
pub use encoders::{
    MTLBlitCommandEncoder, MTLFunction, MTLLibrary, MTLRenderCommandEncoder,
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
    active_workarounds, apply_turnip_env_defaults, attempt_order, check_draw_requirements,
    check_floor_table, decide_driver, default_driver_record_path, evaluate_floor,
    extension_placement, floor_table_check, placed_extensions, read_driver_selection,
    resolve_ca_async_env, resolve_tu_debug, resolve_turnip_loader, timing_mode,
    turnip_loader_path, write_driver_selection, CreationExtension, DrawRefusal,
    DrawRequirements, DriverChoice, DriverDecision, DriverFeatures, DriverId, DriverIdentity,
    EffectiveDriver, ExtensionPlacement, FloorEvaluation, FloorFeature, FloorTableCheck,
    FloorTableEntry, FloorTier, OptionalFeature, PipelineRefusal, PipelineRequirements,
    TimingMode, VendorWorkaround, ADRENOTOOLS_FILE_NAME, CA_DISABLE_ASYNCHRONOUS,
    CREATION_EXTENSIONS, FLOOR_FEATURES, FLOOR_TABLE, MIN_WORKGROUP_INVOCATIONS,
    OPTIONAL_FEATURES, TURNIP_DEBUG_DEFAULT, TURNIP_DRIVER_FILE_NAME, TURNIP_SHIM_FILE_NAME,
    VENDOR_WORKAROUNDS, KERNEL_WORKGROUP_SIZE,
};
