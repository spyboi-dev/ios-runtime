//! Real Vulkan rendering through the platform Vulkan loader.
//! The loader (`libvulkan.so` on Android, `libvulkan.so.1` on
//! Linux) is opened at runtime by ash, so there is no link-time
//! Vulkan dependency: on a target with no loader (qemu-aarch64)
//! device creation fails cleanly and callers fall back to the
//! CPU rasterizer. On Android the device is the real GPU; on
//! the x86_64 host it is lavapipe (llvmpipe), a CPU Vulkan
//! driver. Either way the same command blocks render into an
//! offscreen image copied to a host-visible buffer and read
//! back as RGBA8 pixels plus depth.
//!
//! Device creation runs the driver floor gate from
//! `driver_floor.rs`: the persisted working driver is tried
//! first, each attempt's features are evaluated against the
//! floor tiers (full; small when only the layer/viewport
//! outputs are missing, with those draws refused typed),
//! the first full-tier driver wins and is persisted, else
//! the first small-tier driver wins, and a below-floor
//! system driver retries through Mesa Turnip (loaded
//! in-process via libadrenotools) when the Turnip binaries
//! are packaged. When no attempted driver clears either
//! tier the device reports `EffectiveDriver::CpuFallback`
//! and `shared_device` withholds it, so rendering stays on
//! the CPU rasterizer.
//!
//! Device creation also runs the physical-storage-buffer
//! gate from `driver_floor.rs`: `bufferDeviceAddress` and
//! physical-storage-buffer support are queried with the
//! floor features, the enabled extension set derives from
//! the floor table (never hand-listed here), and the
//! capability report carries the typed PSB verdict. A green
//! gate enables `bufferDeviceAddress` and the PSB probe
//! (`run_psb_probe`) dereferences an encoded device address
//! for real; a red gate leaves argument buffers at tier 1
//! with the missing features named.

use ash::vk;
use std::collections::HashMap;
use std::ffi::CString;
use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::argument_encoder::{
    ArgumentDataType, MTLArgumentBuffersTier, MTLArgumentDescriptor, MTLArgumentEncoder,
};
use crate::driver_floor::{
    active_workarounds, apply_turnip_env_defaults, attempt_order, check_draw_requirements,
    core_features_to_enable, creation_extensions_to_enable, default_driver_record_path,
    evaluate_floor,
    evaluate_psb_gate, extension_placement, floor_table_check, read_driver_selection,
    timing_mode, turnip_loader_path, write_driver_selection, CreationConditions,
    CreationExtension, DrawRefusal, DrawRequirements, DriverChoice, DriverFeatures, DriverId,
    DriverIdentity, EffectiveDriver, ExtensionPlacement, FloorEvaluation, FloorTableEntry,
    FloorTier, PipelineRefusal, PipelineRequirements, PsbGateVerdict, TimingMode,
    CREATION_EXTENSIONS, FLOOR_TABLE,
};
use crate::render_pass::InPlaceAttachmentReadGate;
use crate::spirv::{compile_psb_probe, PSB_PROBE_LOCAL_SIZE};
use crate::MTLBuffer;
use crate::pipeline_cache::{
    default_cache_path, CheckpointOutcome, DriverFingerprint, GenerationInfo,
    PersistentPipelineCache, QuiesceOutcome, DEFAULT_QUIESCE_BUDGET,
};
use crate::framebuffer_fetch::{
    plan_fetch, precision_notes, FetchError, FetchPlan, FetchRequest, FetchTargetFormat,
    PrecisionNote, TileImageCaps, FETCH_BINDING,
};
use crate::rasterizer::{BlendState, DepthState};

const VERT_SPV: &[u8] = include_bytes!("../shaders/triangle.vert.spv");
const FRAG_SPV: &[u8] = include_bytes!("../shaders/triangle.frag.spv");

#[derive(Debug)]
pub enum VulkanError {
    LoadFailed(String),
    NoDevice,
    NoGraphicsQueue,
    NoMemoryType,
    /// One pipeline needs an optional floor feature the
    /// device lacks. The device stays usable; only this
    /// pipeline is refused.
    PipelineRefused(PipelineRefusal),
    /// A draw or pipeline the selected floor tier cannot
    /// render (layered rendering on the small tier). Typed
    /// so callers fall back for that work instead of the
    /// draw silently mis-rendering.
    DrawRefused(DrawRefusal),
    Vulkan(vk::Result),
}

impl fmt::Display for VulkanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LoadFailed(e) => write!(f, "failed to load Vulkan loader: {e}"),
            Self::NoDevice => write!(f, "no Vulkan physical device found"),
            Self::NoGraphicsQueue => write!(f, "no graphics queue family found"),
            Self::NoMemoryType => write!(f, "no suitable Vulkan memory type found"),
            Self::PipelineRefused(refusal) => write!(f, "{refusal}"),
            Self::DrawRefused(refusal) => write!(f, "{refusal}"),
            Self::Vulkan(r) => write!(f, "Vulkan error: {r:?}"),
        }
    }
}

impl From<PipelineRefusal> for VulkanError {
    fn from(refusal: PipelineRefusal) -> Self {
        Self::PipelineRefused(refusal)
    }
}

impl std::error::Error for VulkanError {}

impl From<vk::Result> for VulkanError {
    fn from(r: vk::Result) -> Self {
        Self::Vulkan(r)
    }
}

impl From<DrawRefusal> for VulkanError {
    fn from(r: DrawRefusal) -> Self {
        Self::DrawRefused(r)
    }
}

/// True when a SPIR-V module decorates a variable with the
/// `Layer` built-in (a shader output layer write). Scans
/// for `OpDecorate <id> BuiltIn Layer`: opcode 71,
/// decoration 11 (`BuiltIn`), built-in 9 (`Layer`). The
/// scan is word-exact on the decoration instruction, so
/// other built-ins and unrelated words never match.
fn spirv_uses_layer_output(words: &[u32]) -> bool {
    spirv_uses_builtin(words, 9)
}

/// True when the module decorates a variable with the
/// `ViewportIndex` built-in (SPIR-V BuiltIn 10), which
/// needs `shaderOutputViewportIndex`.
fn spirv_uses_viewport_index_output(words: &[u32]) -> bool {
    spirv_uses_builtin(words, 10)
}

fn spirv_uses_builtin(words: &[u32], builtin: u32) -> bool {
    const OP_DECORATE: u32 = 71;
    const DECORATION_BUILT_IN: u32 = 11;
    words.windows(4).any(|w| {
        w[0] & 0xffff == OP_DECORATE
            && w[0] >> 16 == 4
            && w[2] == DECORATION_BUILT_IN
            && w[3] == builtin
    })
}

/// True when the module declares the `Int64` capability
/// (OpCapability 17, operand 11), which needs
/// `shaderInt64`.
fn spirv_uses_int64(words: &[u32]) -> bool {
    const OP_CAPABILITY: u32 = 17;
    const CAPABILITY_INT64: u32 = 11;
    words
        .windows(2)
        .any(|w| w[0] & 0xffff == OP_CAPABILITY && w[0] >> 16 == 2 && w[1] == CAPABILITY_INT64)
}

/// Floor requirements a vertex+fragment pair declares, from
/// its SPIR-V: layer and viewport-index outputs, int64.
/// Point size is never emitted (triangle pipelines), so
/// `large_points` stays unneeded.
fn shader_requirements(vert_spv: &[u32], frag_spv: &[u32]) -> DrawRequirements {
    DrawRequirements {
        shader_output_layer: spirv_uses_layer_output(vert_spv)
            || spirv_uses_layer_output(frag_spv),
        layered_framebuffer: false,
        shader_output_viewport_index: spirv_uses_viewport_index_output(vert_spv)
            || spirv_uses_viewport_index_output(frag_spv),
        shader_int64: spirv_uses_int64(vert_spv) || spirv_uses_int64(frag_spv),
        large_points: false,
        workgroup_invocations: 0,
    }
}

fn spv_words(bytes: &[u8]) -> Vec<u32> {
    bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn find_memory_type(
    props: &vk::PhysicalDeviceMemoryProperties,
    type_bits: u32,
    flags: vk::MemoryPropertyFlags,
) -> Option<u32> {
    for i in 0..props.memory_type_count {
        if type_bits & (1 << i) != 0
            && props.memory_types[i as usize]
                .property_flags
                .contains(flags)
        {
            return Some(i);
        }
    }
    None
}

/// A host-visible memory type for Shared allocations, with
/// whether it is host-coherent. Coherent types win; when the
/// device offers none, allocation falls back to non-coherent
/// host-visible memory and the caller flushes CPU-written
/// ranges before GPU reads and invalidates GPU-written ranges
/// before CPU reads (see `coherence`). `None` only when the
/// device has no host-visible type for these bits at all.
fn find_host_visible_memory_type(
    props: &vk::PhysicalDeviceMemoryProperties,
    type_bits: u32,
) -> Option<(u32, bool)> {
    if let Some(index) = find_memory_type(
        props,
        type_bits,
        vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
    ) {
        return Some((index, true));
    }
    find_memory_type(props, type_bits, vk::MemoryPropertyFlags::HOST_VISIBLE)
        .map(|index| (index, false))
}

/// Depth attachment formats the scene renderer can use, in
/// preference order. Real GPUs vary here: Turnip/Adreno parts
/// in the field have shipped without a usable D32_SFLOAT
/// depth attachment, so the renderer walks this chain instead
/// of hard-requiring one format. Depth values cross passes as
/// f32 either way; the packed formats convert on upload and
/// readback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepthFormat {
    D32Sfloat,
    D32SfloatS8Uint,
    D24UnormS8Uint,
    D16Unorm,
}

impl DepthFormat {
    pub fn vk_format(self) -> vk::Format {
        match self {
            Self::D32Sfloat => vk::Format::D32_SFLOAT,
            Self::D32SfloatS8Uint => vk::Format::D32_SFLOAT_S8_UINT,
            Self::D24UnormS8Uint => vk::Format::D24_UNORM_S8_UINT,
            Self::D16Unorm => vk::Format::D16_UNORM,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::D32Sfloat => "D32_SFLOAT",
            Self::D32SfloatS8Uint => "D32_SFLOAT_S8_UINT",
            Self::D24UnormS8Uint => "D24_UNORM_S8_UINT",
            Self::D16Unorm => "D16_UNORM",
        }
    }

    /// Bytes per texel for depth-aspect buffer copies. The
    /// depth aspect of the packed formats copies as its depth
    /// component alone: 32-bit float for D32_SFLOAT_S8_UINT,
    /// depth in the low 24 bits of a 32-bit word for
    /// D24_UNORM_S8_UINT, 16-bit unorm for D16_UNORM.
    pub fn bytes_per_texel(self) -> usize {
        match self {
            Self::D16Unorm => 2,
            _ => 4,
        }
    }

    /// True when depth precision matches the f32 depth the
    /// CPU rasterizer carries between passes.
    fn full_precision(self) -> bool {
        matches!(self, Self::D32Sfloat | Self::D32SfloatS8Uint)
    }
}

/// Which depth formats a physical device can render into
/// (depth-stencil attachment with transfer in and out, the
/// operations the scene renderer performs).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DepthFormatSupport {
    pub d32_sfloat: bool,
    pub d32_sfloat_s8_uint: bool,
    pub d24_unorm_s8_uint: bool,
    pub d16_unorm: bool,
}

/// Pick the best usable depth format: D32_SFLOAT, then
/// D32_SFLOAT_S8_UINT, then D24_UNORM_S8_UINT, then
/// D16_UNORM. `None` means depth passes fall back to the
/// CPU rasterizer per draw.
pub fn select_depth_format(support: DepthFormatSupport) -> Option<DepthFormat> {
    if support.d32_sfloat {
        Some(DepthFormat::D32Sfloat)
    } else if support.d32_sfloat_s8_uint {
        Some(DepthFormat::D32SfloatS8Uint)
    } else if support.d24_unorm_s8_uint {
        Some(DepthFormat::D24UnormS8Uint)
    } else if support.d16_unorm {
        Some(DepthFormat::D16Unorm)
    } else {
        None
    }
}

/// Encode f32 depth values (already clamped by callers to
/// the framebuffer orientation they need) into the buffer
/// layout a depth-aspect copy expects for `format`.
fn encode_depth(format: DepthFormat, depth: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(depth.len() * format.bytes_per_texel());
    for &v in depth {
        let v = v.clamp(0.0, 1.0);
        match format {
            DepthFormat::D32Sfloat | DepthFormat::D32SfloatS8Uint => {
                out.extend_from_slice(&v.to_le_bytes());
            }
            DepthFormat::D24UnormS8Uint => {
                let q = (v * 16_777_215.0).round() as u32;
                out.extend_from_slice(&q.to_le_bytes());
            }
            DepthFormat::D16Unorm => {
                let q = (v * 65_535.0).round() as u16;
                out.extend_from_slice(&q.to_le_bytes());
            }
        }
    }
    out
}

/// Decode a depth-aspect copy readback into f32 depth.
fn decode_depth(format: DepthFormat, raw: &[u8], count: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; count];
    match format {
        DepthFormat::D32Sfloat | DepthFormat::D32SfloatS8Uint => {
            for (i, px) in out.iter_mut().enumerate() {
                let s = i * 4;
                if s + 4 <= raw.len() {
                    *px = f32::from_le_bytes([raw[s], raw[s + 1], raw[s + 2], raw[s + 3]]);
                }
            }
        }
        DepthFormat::D24UnormS8Uint => {
            for (i, px) in out.iter_mut().enumerate() {
                let s = i * 4;
                if s + 4 <= raw.len() {
                    let q = u32::from_le_bytes([raw[s], raw[s + 1], raw[s + 2], raw[s + 3]]);
                    *px = (q & 0x00ff_ffff) as f32 / 16_777_215.0;
                }
            }
        }
        DepthFormat::D16Unorm => {
            for (i, px) in out.iter_mut().enumerate() {
                let s = i * 2;
                if s + 2 <= raw.len() {
                    let q = u16::from_le_bytes([raw[s], raw[s + 1]]);
                    *px = q as f32 / 65_535.0;
                }
            }
        }
    }
    out
}

/// What the Vulkan path can do on this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuVerdict {
    /// Full path: 32-bit float depth on the GPU.
    Full,
    /// GPU path usable with a stated reduction (reduced
    /// depth precision, or depth passes on the CPU).
    Limited(String),
    /// No Vulkan device; everything renders on the CPU.
    Unavailable,
}

impl GpuVerdict {
    fn detail(&self) -> String {
        match self {
            Self::Full => "full".to_string(),
            Self::Limited(reason) => format!("limited:{reason}"),
            Self::Unavailable => "unavailable".to_string(),
        }
    }
}

/// Framebuffer-fetch support on the selected device:
/// which target formats can be sampled (the shadow path
/// needs a sampled shadow alongside color-attachment
/// use), whether rasterization-order color attachment
/// access is active (the read gate's barrier-skip
/// condition), and the tile-image caps (the coherent
/// in-place path). Only the implemented paths are
/// claimed: tile-image fetch where the caps hold,
/// shadow fetch of color attachment 0 otherwise.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FetchSupport {
    pub bgra8_sampled: bool,
    pub rgba16f_sampled: bool,
    pub rasterization_order_color: bool,
    pub tile: TileImageCaps,
}

impl FetchSupport {
    pub fn format_sampled(&self, format: FetchTargetFormat) -> bool {
        match format {
            FetchTargetFormat::Bgra8Unorm => self.bgra8_sampled,
            FetchTargetFormat::Rgba16Float => self.rgba16f_sampled,
        }
    }

    pub fn tile_caps(&self) -> TileImageCaps {
        self.tile
    }

    fn compact_token(&self) -> &'static str {
        let shadow = match (self.bgra8_sampled, self.rgba16f_sampled) {
            (true, true) => "shadow",
            (true, false) => "shadow-bgra8",
            (false, true) => "shadow-rgba16f",
            (false, false) => "none",
        };
        if self.tile.coherent_color_read() {
            match shadow {
                "shadow" => "tile+shadow",
                "shadow-bgra8" => "tile+shadow-bgra8",
                "shadow-rgba16f" => "tile+shadow-rgba16f",
                _ => "tile",
            }
        } else {
            shadow
        }
    }
}

/// Capability report for the selected Vulkan device: what
/// the launcher shows and what the Metal bridge logs once at
/// device creation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuCapabilityReport {
    pub device_name: String,
    /// (major, minor) of the physical device's Vulkan API.
    pub api_version: (u32, u32),
    pub depth_support: DepthFormatSupport,
    pub depth_format: Option<DepthFormat>,
    /// Features the floor gate read from the selected
    /// driver (the winning attempt, or the system attempt
    /// when no driver cleared the floor).
    pub features: DriverFeatures,
    /// Floor evaluation of `features`: missing-required
    /// gates the device, missing-optional refuses only
    /// pipelines that need those features.
    pub floor: FloorEvaluation,
    /// Driver identity from
    /// `VkPhysicalDeviceDriverProperties`. Vendor
    /// workarounds key on `driver_id` alone.
    pub driver_identity: DriverIdentity,
    /// Physical-storage-buffer gate evaluation of
    /// `features`: supported, or the missing features
    /// named. Argument-buffer tier reporting reads this.
    pub psb: PsbGateVerdict,
    /// The driver selection outcome: which driver renders,
    /// or `CpuFallback` when none cleared the floor.
    pub driver: EffectiveDriver,
    /// Calibrated timestamps when the extension is present,
    /// untimed otherwise. Never gates rendering.
    pub timing: TimingMode,
    /// Framebuffer-fetch support (tile-image and shadow
    /// paths; see `framebuffer_fetch`).
    pub fetch: FetchSupport,
    /// Creation extensions device creation enabled, in
    /// [`CREATION_EXTENSIONS`] order. Every entry is placed
    /// in [`FLOOR_TABLE`]; the completeness test keeps the
    /// placed set equal to the creation set.
    pub enabled_extensions: Vec<CreationExtension>,
    pub verdict: GpuVerdict,
}

impl GpuCapabilityReport {
    fn unavailable() -> Self {
        let features = DriverFeatures::default();
        Self {
            device_name: String::new(),
            api_version: (0, 0),
            depth_support: DepthFormatSupport::default(),
            depth_format: None,
            floor: evaluate_floor(&features),
            psb: evaluate_psb_gate(&features),
            features,
            driver_identity: DriverIdentity::default(),
            driver: EffectiveDriver::CpuFallback,
            timing: TimingMode::Untimed,
            fetch: FetchSupport::default(),
            enabled_extensions: Vec::new(),
            verdict: GpuVerdict::Unavailable,
        }
    }

    fn from_device(
        device_name: String,
        api_version: (u32, u32),
        depth_support: DepthFormatSupport,
        features: DriverFeatures,
        driver_identity: DriverIdentity,
        driver: EffectiveDriver,
        fetch: FetchSupport,
        enabled_extensions: Vec<CreationExtension>,
    ) -> Self {
        debug_assert!(
            enabled_extensions
                .iter()
                .all(|extension| CREATION_EXTENSIONS.contains(extension)),
            "enabled extension outside CREATION_EXTENSIONS"
        );
        debug_assert!(
            floor_table_check().is_complete(),
            "floor table drifted from the creation set"
        );
        let depth_format = select_depth_format(depth_support);
        let floor = evaluate_floor(&features);
        // Missing optional features never gate the device,
        // but the report names them distinctly from required
        // misses: pipelines needing them are refused.
        let optional_note = if floor.missing_optional.is_empty() {
            String::new()
        } else {
            format!(
                "; optional Vulkan features absent ({}), pipelines needing them are refused",
                floor.optional_missing_names()
            )
        };
        let verdict = if driver == EffectiveDriver::CpuFallback {
            GpuVerdict::Limited(format!(
                "below Vulkan floor (missing {}); CPU rendering",
                floor.missing_names()
            ))
        } else {
            // The small tier renders on the GPU; draws
            // needing a missing feature refuse typed. The
            // verdict names the missing features instead of
            // claiming full capability.
            let small = (floor.tier == FloorTier::Small).then(|| {
                format!(
                    "small Vulkan floor (missing {}); draws needing a missing feature are refused",
                    floor.missing_names()
                )
            });
            match depth_format {
                Some(f) if f.full_precision() => {
                    let mut reasons: Vec<String> = Vec::new();
                    if let Some(reason) = &small {
                        reasons.push(reason.clone());
                    }
                    if !optional_note.is_empty() {
                        reasons.push(format!(
                            "optional Vulkan features absent ({}); pipelines needing them are refused",
                            floor.optional_missing_names()
                        ));
                    }
                    if reasons.is_empty() {
                        GpuVerdict::Full
                    } else {
                        GpuVerdict::Limited(reasons.join("; "))
                    }
                }
                Some(f) => {
                    let depth = format!("depth precision reduced ({})", f.name());
                    let mut reasons: Vec<String> = Vec::new();
                    if let Some(reason) = &small {
                        reasons.push(reason.clone());
                    }
                    reasons.push(depth);
                    GpuVerdict::Limited(format!("{}{}", reasons.join("; "), optional_note))
                }
                None => {
                    let depth = "no depth attachment format; depth passes use CPU";
                    let mut reasons: Vec<String> = Vec::new();
                    if let Some(reason) = &small {
                        reasons.push(reason.clone());
                    }
                    reasons.push(depth.to_string());
                    GpuVerdict::Limited(format!("{}{}", reasons.join("; "), optional_note))
                }
            }
        };
        Self {
            device_name,
            api_version,
            depth_support,
            depth_format,
            floor,
            driver_identity,
            psb: evaluate_psb_gate(&features),
            timing: timing_mode(&features),
            features,
            driver,
            fetch,
            enabled_extensions,
            verdict,
        }
    }

    /// The floor table this report's enabled extensions
    /// were derived from: the placed set the completeness
    /// test holds equal to the creation set.
    pub fn floor_table(&self) -> &'static [FloorTableEntry] {
        &FLOOR_TABLE
    }

    /// The launcher's capability line, parsed by
    /// `GpuCheck.parse`:
    /// `device=<name>;vulkan=<major.minor>;d32=<0|1>;verdict=<ready|limited>`.
    /// The verdict is ready when the selected driver cleared
    /// either floor tier and a depth format is selected (the
    /// GPU renders depth, reduced precision included; on the
    /// small tier layered work is refused typed and `floor=`
    /// says `small:shaderOutputLayer`); limited when the
    /// driver is below both tiers with no Turnip fallback,
    /// or depth passes fall back to the CPU. Extra `depth=`,
    /// `detail=`, `floor=`, `tier=`, `optional=`, `driver=`,
    /// `driverid=`, `workarounds=`, `timing=`, `fetch=`,
    /// `roa=`, `tile=`, `ext=`, and `psb=` fields ride along
    /// for logs; the parser ignores unknown keys. `ext=`
    /// lists the enabled creation extensions by name,
    /// comma-joined, or `none`. `psb=` is the PSB gate
    /// verdict (`supported` or `missing:<features>`); it
    /// never affects the launcher verdict.
    pub fn compact(&self) -> String {
        let name = self.device_name.replace([';', '='], "/");
        let vulkan = match self.verdict {
            GpuVerdict::Unavailable => "none".to_string(),
            _ => format!("{}.{}", self.api_version.0, self.api_version.1),
        };
        let d32 = matches!(
            self.depth_format,
            Some(DepthFormat::D32Sfloat | DepthFormat::D32SfloatS8Uint)
        );
        let verdict = if self.depth_format.is_some() && self.driver != EffectiveDriver::CpuFallback
        {
            "ready"
        } else {
            "limited"
        };
        let format = self.depth_format.map(|f| f.name()).unwrap_or("none");
        let floor = match self.floor.tier {
            FloorTier::Full => "pass".to_string(),
            FloorTier::Small => format!("small:{}", self.floor.missing_names()),
            FloorTier::BelowFloor => format!("fail:{}", self.floor.missing_names()),
        };
        // Optional misses ride in their own field, distinct
        // from the required-miss `floor=fail:` list: the
        // device renders, individual pipelines refuse.
        let optional = if self.floor.missing_optional.is_empty() {
            "none".to_string()
        } else {
            format!("missing:{}", self.floor.optional_missing_names())
        };
        let workarounds = active_workarounds(&self.driver_identity);
        let workarounds = if workarounds.is_empty() {
            "none".to_string()
        } else {
            workarounds
                .iter()
                .map(|w| w.name())
                .collect::<Vec<_>>()
                .join(",")
        };
        let ext = if self.enabled_extensions.is_empty() {
            "none".to_string()
        } else {
            self.enabled_extensions
                .iter()
                .map(|e| e.name())
                .collect::<Vec<_>>()
                .join(",")
        };
        format!(
            "device={name};vulkan={vulkan};d32={};verdict={verdict};depth={format};detail={};floor={floor};tier={};optional={optional};driver={};driverid={};workarounds={workarounds};timing={};fetch={};roa={};tile={};ext={ext};psb={}",
            u8::from(d32),
            self.verdict.detail(),
            self.floor.tier.name(),
            self.driver.name(),
            self.driver_identity.driver_id.name(),
            self.timing.name(),
            self.fetch.compact_token(),
            u8::from(self.fetch.rasterization_order_color),
            u8::from(self.fetch.tile.coherent_color_read()),
            self.psb.verdict_line()
        )
    }
}

/// Capability report for the process-wide device, or an
/// Unavailable report when no Vulkan device exists. A
/// below-floor device still reports here (with its floor
/// detail) even though `shared_device` withholds it from
/// the render path.
pub fn capability_report() -> GpuCapabilityReport {
    match shared_device_raw() {
        Some(device) => device.capability_report().clone(),
        None => GpuCapabilityReport::unavailable(),
    }
}

/// The process-wide driver verdict: which driver renders,
/// or `CpuFallback` when no attempted driver cleared the
/// floor or no Vulkan device exists at all. Guest-process
/// setup keys CPU-path behavior (such as disabling Core
/// Animation's asynchronous layers) off this verdict.
pub fn effective_driver() -> EffectiveDriver {
    capability_report().driver
}

/// A host-visible storage buffer with a real device
/// address (`vkGetBufferDeviceAddress`). The address
/// stays valid while this value lives; dropping it
/// destroys the buffer and frees the allocation. Created
/// by `VulkanSoftwareDevice::create_device_address_buffer`
/// only under a green PSB gate.
pub struct DeviceAddressBuffer {
    device: ash::Device,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    /// The buffer's device address. Encoded PSB slots
    /// hold this value plus a byte offset.
    pub address: u64,
    /// Bytes of payload the buffer was created with.
    pub len: usize,
}

impl DeviceAddressBuffer {
    /// Overwrite the buffer's first `bytes.len()` bytes.
    pub fn write(&self, bytes: &[u8]) -> Result<(), VulkanError> {
        if bytes.len() > self.len.max(8) {
            return Err(VulkanError::LoadFailed(format!(
                "device-address buffer write of {} bytes past {}",
                bytes.len(),
                self.len
            )));
        }
        unsafe {
            let ptr = self.device.map_memory(
                self.memory,
                0,
                bytes.len() as u64,
                vk::MemoryMapFlags::empty(),
            )? as *mut u8;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            self.device.unmap_memory(self.memory);
        }
        Ok(())
    }
}

impl Drop for DeviceAddressBuffer {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_buffer(self.buffer, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

/// Outcome of the physical-storage-buffer probe: the
/// kernel ran and read back, or the gate refused typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PsbProbeOutcome {
    /// The probe kernel dereferenced the encoded address:
    /// `output[i] = target[i] + i` over `target[i] = i*7+3`,
    /// so `output[i] = i*8+3`. `encoded_address` is the
    /// value the argument encoder wrote (device address +
    /// 16).
    Ran {
        output: Vec<u32>,
        encoded_address: u64,
    },
    /// The PSB gate is red on this device; the probe did
    /// not run and the verdict names the missing features.
    Skipped { gate: PsbGateVerdict },
}

/// Run the PSB probe on the shared device. No Vulkan
/// device at all skips with every gate feature missing.
pub fn psb_probe(count: usize) -> Result<PsbProbeOutcome, VulkanError> {
    match shared_device() {
        Some(device) => device.run_psb_probe(count),
        None => Ok(PsbProbeOutcome::Skipped {
            gate: PsbGateVerdict::unsupported(),
        }),
    }
}

fn query_depth_support(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
) -> DepthFormatSupport {
    let usable = |format: vk::Format| {
        let props = unsafe { instance.get_physical_device_format_properties(physical, format) };
        props.optimal_tiling_features.contains(
            vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT
                | vk::FormatFeatureFlags::TRANSFER_SRC
                | vk::FormatFeatureFlags::TRANSFER_DST,
        )
    };
    DepthFormatSupport {
        d32_sfloat: usable(vk::Format::D32_SFLOAT),
        d32_sfloat_s8_uint: usable(vk::Format::D32_SFLOAT_S8_UINT),
        d24_unorm_s8_uint: usable(vk::Format::D24_UNORM_S8_UINT),
        d16_unorm: usable(vk::Format::D16_UNORM),
    }
}

/// Whether an enumerated device-extension list offers
/// `name`.
fn extension_offered(extensions: &[vk::ExtensionProperties], name: &std::ffi::CStr) -> bool {
    extensions.iter().any(|ext| {
        ext.extension_name_as_c_str()
            .map(|n| n.to_bytes() == name.to_bytes())
            .unwrap_or(false)
    })
}

fn device_extensions(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
) -> Vec<vk::ExtensionProperties> {
    unsafe { instance.enumerate_device_extension_properties(physical) }.unwrap_or_default()
}

/// Vulkan format for a fetch target format.
fn fetch_vk_format(format: FetchTargetFormat) -> vk::Format {
    match format {
        FetchTargetFormat::Bgra8Unorm => vk::Format::B8G8R8A8_UNORM,
        FetchTargetFormat::Rgba16Float => vk::Format::R16G16B16A16_SFLOAT,
    }
}

/// Whether `format` can serve as a shadow-fetch target:
/// rendered into, sampled, and copied both ways, all in
/// optimal tiling (the operations the shadow path
/// performs).
fn fetch_format_sampled(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    format: FetchTargetFormat,
) -> bool {
    let props = unsafe {
        instance.get_physical_device_format_properties(physical, fetch_vk_format(format))
    };
    props.optimal_tiling_features.contains(
        vk::FormatFeatureFlags::COLOR_ATTACHMENT
            | vk::FormatFeatureFlags::SAMPLED_IMAGE
            | vk::FormatFeatureFlags::TRANSFER_SRC
            | vk::FormatFeatureFlags::TRANSFER_DST,
    )
}

/// The ash extension name for one creation extension. The
/// only ash-name mapping in the crate: exhaustive over
/// [`CreationExtension`], so a creation extension without
/// a name mapping does not compile, and a new creation
/// extension cannot be enabled until it is named here and
/// placed in the floor table. A test pins each ash name to
/// the floor-table name.
fn creation_extension_name(extension: CreationExtension) -> &'static std::ffi::CStr {
    match extension {
        CreationExtension::CalibratedTimestampsExt => vk::EXT_CALIBRATED_TIMESTAMPS_NAME,
        CreationExtension::CalibratedTimestampsKhr => vk::KHR_CALIBRATED_TIMESTAMPS_NAME,
        CreationExtension::RasterizationOrderAttachmentAccess => {
            vk::EXT_RASTERIZATION_ORDER_ATTACHMENT_ACCESS_NAME
        }
        CreationExtension::ShaderTileImage => vk::EXT_SHADER_TILE_IMAGE_NAME,
        CreationExtension::Robustness2 => vk::EXT_ROBUSTNESS2_NAME,
        CreationExtension::ShaderViewportIndexLayer => {
            vk::EXT_SHADER_VIEWPORT_INDEX_LAYER_NAME
        }
        CreationExtension::BufferDeviceAddressKhr => vk::KHR_BUFFER_DEVICE_ADDRESS_NAME,
        CreationExtension::BufferDeviceAddressExt => vk::EXT_BUFFER_DEVICE_ADDRESS_NAME,
    }
}

/// Whether the device's extension list offers one creation
/// extension, matched by its floor-table name.
fn device_offers_extension(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    extension: CreationExtension,
) -> bool {
    unsafe { instance.enumerate_device_extension_properties(physical) }
        .map(|extensions| {
            extensions.iter().any(|ext| {
                ext.extension_name_as_c_str()
                    .map(|n| n.to_bytes() == creation_extension_name(extension).to_bytes())
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

/// Whether the device offers rasterization-order color
/// attachment access (`VK_EXT_rasterization_order_
/// attachment_access`): extension present and the color
/// feature true. Read through `vkGetPhysicalDevice-
/// Features2`, so it needs a 1.1+ instance.
fn query_rasterization_order_color(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    instance_api_version: u32,
) -> bool {
    if instance_api_version < vk::make_api_version(0, 1, 1, 0) {
        return false;
    }
    let offered = device_offers_extension(
        instance,
        physical,
        CreationExtension::RasterizationOrderAttachmentAccess,
    );
    if !offered {
        return false;
    }
    let mut ro = vk::PhysicalDeviceRasterizationOrderAttachmentAccessFeaturesEXT::default();
    let mut features2 = vk::PhysicalDeviceFeatures2::default().push_next(&mut ro);
    unsafe { instance.get_physical_device_features2(physical, &mut features2) };
    ro.rasterization_order_color_attachment_access != vk::FALSE
}

/// Tile-image support (`VK_EXT_shader_tile_image`):
/// extension present, the color-read feature, and the
/// coherent-acceleration and helper-invocation
/// properties. Read through Features2/Properties2, so
/// it needs a 1.1+ instance; an absent extension
/// reports all-false caps and the shadow path serves.
fn query_shader_tile_image(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    instance_api_version: u32,
) -> TileImageCaps {
    let mut caps = TileImageCaps::default();
    if instance_api_version < vk::make_api_version(0, 1, 1, 0) {
        return caps;
    }
    caps.extension_present =
        device_offers_extension(instance, physical, CreationExtension::ShaderTileImage);
    if !caps.extension_present {
        return caps;
    }
    let mut features = vk::PhysicalDeviceShaderTileImageFeaturesEXT::default();
    let mut features2 = vk::PhysicalDeviceFeatures2::default().push_next(&mut features);
    unsafe { instance.get_physical_device_features2(physical, &mut features2) };
    caps.color_read_access = features.shader_tile_image_color_read_access != vk::FALSE;
    let mut properties = vk::PhysicalDeviceShaderTileImagePropertiesEXT::default();
    let mut properties2 = vk::PhysicalDeviceProperties2::default().push_next(&mut properties);
    unsafe { instance.get_physical_device_properties2(physical, &mut properties2) };
    caps.coherent_read_accelerated =
        properties.shader_tile_image_coherent_read_accelerated != vk::FALSE;
    caps.read_from_helper_invocation =
        properties.shader_tile_image_read_from_helper_invocation != vk::FALSE;
    caps
}

/// Which calibrated-timestamps extension the device offers:
/// the first creation extension placed as optional timing
/// that the device offers (the EXT original before its KHR
/// promotion, in [`CREATION_EXTENSIONS`] order). `None`
/// means command buffers run untimed (see
/// `TimingMode::Untimed`).
fn calibrated_timestamps_extension(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
) -> Option<&'static std::ffi::CStr> {
    CREATION_EXTENSIONS
        .iter()
        .copied()
        .filter(|extension| {
            extension_placement(*extension) == Some(ExtensionPlacement::OptionalTiming)
        })
        .find(|extension| device_offers_extension(instance, physical, *extension))
        .map(creation_extension_name)
}

/// The creation extensions the device offers, in
/// `CREATION_EXTENSIONS` order.
fn offered_creation_extensions(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
) -> Vec<CreationExtension> {
    CREATION_EXTENSIONS
        .iter()
        .copied()
        .filter(|ext| device_offers_extension(instance, physical, *ext))
        .collect()
}

/// Read the floor features from a physical device. The
/// core feature set carries `shaderInt64`, `largePoints`,
/// and the six core optional features
/// (`shaderClipDistance`,
/// `shaderTessellationAndGeometryPointSize`,
/// `multiViewport`, `vertexPipelineStoresAndAtomics`,
/// `logicOp`, `dualSrcBlend`).
/// `shaderOutputLayer` and `shaderOutputViewportIndex` come
/// from the Vulkan 1.2 feature struct on 1.2+ devices, and
/// on older devices from `VK_EXT_shader_viewport_index_layer`
/// presence (the extension's features are implicit: a
/// device offering the extension supports both outputs,
/// and enabling the extension enables them); the compute
/// workgroup limit comes from `VkPhysicalDeviceLimits`.
/// `robustImageAccess2` and `nullDescriptor` come from
/// `VkPhysicalDeviceRobustness2FeaturesEXT`, chained only
/// when `VK_EXT_robustness2` is offered; without the
/// extension both read absent. Rasterization-order color
/// access is chained the same way when its extension is
/// offered. `bufferDeviceAddress` comes from the Vulkan
/// 1.2 feature struct on 1.2+ devices and from the KHR/EXT
/// buffer-device-address feature struct pre-1.2;
/// physical-storage-buffer support rides the BDA
/// extension pre-1.2 and the core promotion from 1.2 on.
fn query_driver_features(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    instance_api_version: u32,
    device_api_version: u32,
) -> DriverFeatures {
    let core = unsafe { instance.get_physical_device_features(physical) };
    let extensions = device_extensions(instance, physical);
    let offered = offered_creation_extensions(instance, physical);
    let bda_offered = offered.contains(&CreationExtension::BufferDeviceAddressKhr)
        || offered.contains(&CreationExtension::BufferDeviceAddressExt);
    let api_12 = device_api_version >= vk::make_api_version(0, 1, 2, 0);
    let limits = unsafe { instance.get_physical_device_properties(physical) }.limits;
    let mut features = DriverFeatures {
        shader_int64: core.shader_int64 != vk::FALSE,
        large_points: core.large_points != vk::FALSE,
        shader_clip_distance: core.shader_clip_distance != vk::FALSE,
        shader_tessellation_and_geometry_point_size: core
            .shader_tessellation_and_geometry_point_size
            != vk::FALSE,
        multi_viewport: core.multi_viewport != vk::FALSE,
        vertex_pipeline_stores_and_atomics: core.vertex_pipeline_stores_and_atomics
            != vk::FALSE,
        logic_op: core.logic_op != vk::FALSE,
        dual_src_blend: core.dual_src_blend != vk::FALSE,
        max_compute_workgroup_invocations: limits.max_compute_work_group_invocations,
        calibrated_timestamps: extension_offered(
            &extensions,
            vk::EXT_CALIBRATED_TIMESTAMPS_NAME,
        ) || extension_offered(&extensions, vk::KHR_CALIBRATED_TIMESTAMPS_NAME),
        // The SPIR-V physical-storage-buffer path rides the
        // BDA extension pre-1.2 and the core promotion from
        // 1.2 on.
        physical_storage_buffer: bda_offered || api_12,
        ..DriverFeatures::default()
    };
    if instance_api_version >= vk::make_api_version(0, 1, 1, 0) {
        let read_v12 = device_api_version >= vk::make_api_version(0, 1, 2, 0);
        let read_robustness2 = extension_offered(&extensions, vk::EXT_ROBUSTNESS2_NAME);
        let read_raster_order = extension_offered(
            &extensions,
            vk::EXT_RASTERIZATION_ORDER_ATTACHMENT_ACCESS_NAME,
        );
        let mut v12 = vk::PhysicalDeviceVulkan12Features::default();
        let mut robustness2 = vk::PhysicalDeviceRobustness2FeaturesEXT::default();
        let mut raster_order =
            vk::PhysicalDeviceRasterizationOrderAttachmentAccessFeaturesEXT::default();
        let mut features2 = vk::PhysicalDeviceFeatures2::default();
        if read_v12 {
            features2 = features2.push_next(&mut v12);
        }
        if read_robustness2 {
            features2 = features2.push_next(&mut robustness2);
        }
        if read_raster_order {
            features2 = features2.push_next(&mut raster_order);
        }
        unsafe { instance.get_physical_device_features2(physical, &mut features2) };
        if read_v12 {
            features.shader_output_layer = v12.shader_output_layer != vk::FALSE;
            features.shader_output_viewport_index = v12.shader_output_viewport_index != vk::FALSE;
            features.buffer_device_address = v12.buffer_device_address != vk::FALSE;
        } else {
            if device_offers_extension(
                instance,
                physical,
                CreationExtension::ShaderViewportIndexLayer,
            ) {
                features.shader_output_layer = true;
                features.shader_output_viewport_index = true;
            }
            if bda_offered {
                // Pre-1.2: the BDA feature struct of
                // whichever extension the device offers
                // (KHR struct type is the core alias; EXT
                // has its own).
                if offered.contains(&CreationExtension::BufferDeviceAddressKhr) {
                    let mut bda = vk::PhysicalDeviceBufferDeviceAddressFeatures::default();
                    let mut features2 =
                        vk::PhysicalDeviceFeatures2::default().push_next(&mut bda);
                    unsafe {
                        instance.get_physical_device_features2(physical, &mut features2)
                    };
                    features.buffer_device_address = bda.buffer_device_address != vk::FALSE;
                } else {
                    let mut bda =
                        vk::PhysicalDeviceBufferDeviceAddressFeaturesEXT::default();
                    let mut features2 =
                        vk::PhysicalDeviceFeatures2::default().push_next(&mut bda);
                    unsafe {
                        instance.get_physical_device_features2(physical, &mut features2)
                    };
                    features.buffer_device_address = bda.buffer_device_address != vk::FALSE;
                }
            }
        }
        if read_robustness2 {
            features.robust_image_access2 = robustness2.robust_image_access2 != vk::FALSE;
            features.null_descriptor = robustness2.null_descriptor != vk::FALSE;
        }
        if read_raster_order {
            features.rasterization_order_color_attachment_access =
                raster_order.rasterization_order_color_attachment_access != vk::FALSE;
        }
    } else if device_offers_extension(
        instance,
        physical,
        CreationExtension::ShaderViewportIndexLayer,
    ) {
        features.shader_output_layer = true;
        features.shader_output_viewport_index = true;
    }
    features
}

/// Read the driver identity from
/// `VkPhysicalDeviceDriverProperties` (core in Vulkan 1.2,
/// `VK_KHR_driver_properties` before it) through a 1.1+
/// instance. Devices where the properties are not readable
/// report [`DriverId::UNKNOWN`], which matches no vendor
/// workaround.
fn query_driver_identity(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    instance_api_version: u32,
    device_api_version: u32,
) -> DriverIdentity {
    if instance_api_version < vk::make_api_version(0, 1, 1, 0) {
        return DriverIdentity::default();
    }
    let readable = device_api_version >= vk::make_api_version(0, 1, 2, 0)
        || extension_offered(
            &device_extensions(instance, physical),
            vk::KHR_DRIVER_PROPERTIES_NAME,
        );
    if !readable {
        return DriverIdentity::default();
    }
    let mut driver_props = vk::PhysicalDeviceDriverProperties::default();
    let mut properties2 = vk::PhysicalDeviceProperties2::default().push_next(&mut driver_props);
    unsafe { instance.get_physical_device_properties2(physical, &mut properties2) };
    DriverIdentity {
        driver_id: DriverId(driver_props.driver_id.as_raw() as u32),
        driver_name: driver_props
            .driver_name_as_c_str()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
    }
}

/// A Vulkan device on the platform driver. Picks a real GPU
/// (discrete, then integrated) when one enumerates, then a CPU
/// device (llvmpipe on the host), otherwise the first device.
/// A compiled Vulkan compute pipeline bundle, cached on the
/// device and reused across dispatches: shader module,
/// pipeline, pipeline layout, and the descriptor set layout
/// the pipeline layout was built from. All four handles are
/// owned by the cache and destroyed only with the device.
#[derive(Clone, Copy)]
struct CachedComputePipeline {
    module: vk::ShaderModule,
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
    set_layout: vk::DescriptorSetLayout,
}

/// Cache key for a compute pipeline bundle: the SPIR-V module
/// words, the storage-buffer binding count (the descriptor
/// set layout shape), and the specialization constants as
/// (spec id, value bits) in dispatch order. The same state
/// dispatched with a different function-constant set keys a
/// different bundle; repeat dispatches with the same set hit.
type ComputePipelineKey = (Vec<u32>, usize, Vec<(u32, u32)>);

pub struct VulkanSoftwareDevice {
    #[allow(dead_code)]
    entry: ash::Entry,
    instance: ash::Instance,
    physical: vk::PhysicalDevice,
    device: ash::Device,
    queue_family: u32,
    queue: vk::Queue,
    device_name: String,
    capability: GpuCapabilityReport,
    /// Serializes queue submissions: a Vulkan queue is
    /// externally synchronized.
    submit_lock: Mutex<()>,
    /// `nonCoherentAtomSize` for this physical device: the
    /// alignment unit for flush and invalidate ranges on
    /// non-coherent host-visible memory.
    non_coherent_atom_size: u64,
    /// Cumulative flush and invalidate calls this device has
    /// issued for non-coherent Shared memory. Coherent
    /// devices keep this at zero: no flush or invalidate
    /// call is ever made for coherent allocations.
    sync_stats: Mutex<crate::coherence::SyncStats>,
    /// Real pipeline cache seeded from the persisted blob;
    /// `vk::PipelineCache::null()` only when the driver
    /// refused to create one.
    pipeline_cache: vk::PipelineCache,
    /// On-disk persistence for `pipeline_cache`:
    /// generation-keyed by this driver's fingerprint, +25%
    /// growth-triggered atomic writes, bounded quiesce on
    /// stop, stale generations pruned (see
    /// `pipeline_cache.rs`).
    persistent_cache: Mutex<PersistentPipelineCache>,
    /// In-place attachment-read barrier gate (see
    /// `render_pass.rs`). Reset at every render-pass begin
    /// and at teardown; the framebuffer-fetch barrier site
    /// will consult it when that path lands.
    in_place_gate: Mutex<InPlaceAttachmentReadGate>,
    /// Compute pipeline bundles compiled on first dispatch
    /// and reused after, keyed by module + bindings +
    /// function constants. Dispatch used to recreate the
    /// shader module and `VkPipeline` on every call.
    compute_pipelines: Mutex<HashMap<ComputePipelineKey, CachedComputePipeline>>,
    /// Bundles actually created (cache misses). Repeat
    /// dispatches of a cached pipeline do not increment it.
    compute_pipelines_created: AtomicU64,
}

/// The process-wide Vulkan device, created on first use
/// (including a below-floor device kept for its capability
/// report). `None` when no loader or device is available.
fn shared_device_raw() -> Option<&'static VulkanSoftwareDevice> {
    static DEVICE: OnceLock<Option<VulkanSoftwareDevice>> = OnceLock::new();
    DEVICE
        .get_or_init(|| VulkanSoftwareDevice::new().ok())
        .as_ref()
}

/// The process-wide Vulkan device for rendering. `None`
/// when no loader or device is available (qemu, or
/// `IOS_RUNTIME_METAL_GPU=off` handled by callers) and when
/// the selected driver is below the translation floor with
/// no Turnip fallback (`EffectiveDriver::CpuFallback`);
/// callers fall back to the CPU rasterizer.
pub fn shared_device() -> Option<&'static VulkanSoftwareDevice> {
    shared_device_raw().filter(|device| device.effective_driver() != EffectiveDriver::CpuFallback)
}

impl VulkanSoftwareDevice {
    /// Create the device through the driver floor gate: try
    /// the persisted working driver first, evaluate each
    /// attempt against the floor tiers, persist and keep the
    /// first driver on the full tier. When no attempt reaches
    /// the full tier, the first small-tier attempt (in
    /// attempt order) wins and is persisted: it GPU-renders
    /// non-layered work with layered draws refused typed.
    /// When no attempt clears either tier, the last created
    /// device is returned with a `CpuFallback` report so the
    /// capability line can name the missing items;
    /// `shared_device` withholds it from rendering. Creation
    /// errors from every attempt surface the system
    /// attempt's error.
    pub fn new() -> Result<Self, VulkanError> {
        let record_path = default_driver_record_path();
        let persisted = read_driver_selection(&record_path);
        let turnip_path = turnip_loader_path();
        let mut small_floor: Option<(DriverChoice, Self)> = None;
        let mut below_floor: Option<Self> = None;
        let mut system_error: Option<VulkanError> = None;
        for choice in attempt_order(persisted) {
            match Self::try_driver(choice, turnip_path.as_deref()) {
                Ok(device) => match device.capability.floor.tier {
                    FloorTier::Full => {
                        // Best-effort: a failed record write
                        // costs one re-evaluation next boot,
                        // never a failed launch.
                        let _ = write_driver_selection(&record_path, choice);
                        return Ok(device);
                    }
                    FloorTier::Small => {
                        if small_floor.is_none() {
                            small_floor = Some((choice, device));
                        }
                    }
                    FloorTier::BelowFloor => {
                        below_floor = Some(device);
                    }
                },
                Err(error) => {
                    if choice == DriverChoice::System {
                        system_error = Some(error);
                    }
                }
            }
        }
        if let Some((choice, device)) = small_floor {
            let _ = write_driver_selection(&record_path, choice);
            return Ok(device);
        }
        match below_floor {
            Some(device) => Ok(device),
            None => Err(system_error.unwrap_or(VulkanError::NoDevice)),
        }
    }

    /// One driver attempt: load the entry for `choice`,
    /// create the device, and stamp the report with the
    /// floor evaluation and selection outcome. The Turnip
    /// attempt applies the `TU_DEBUG` default before opening
    /// the shim loader; without packaged Turnip binaries it
    /// fails cleanly and the loop moves on.
    fn try_driver(choice: DriverChoice, turnip_path: Option<&Path>) -> Result<Self, VulkanError> {
        let entry = match choice {
            DriverChoice::System => unsafe { ash::Entry::load() }
                .map_err(|e| VulkanError::LoadFailed(e.to_string()))?,
            DriverChoice::Turnip => {
                let path = turnip_path.ok_or_else(|| {
                    VulkanError::LoadFailed("Turnip driver not packaged".to_string())
                })?;
                apply_turnip_env_defaults();
                unsafe { ash::Entry::load_from(path) }
                    .map_err(|e| VulkanError::LoadFailed(e.to_string()))?
            }
        };
        Self::create_with_entry(entry, choice)
    }

    fn create_with_entry(entry: ash::Entry, choice: DriverChoice) -> Result<Self, VulkanError> {
        // Request the newest instance version the loader
        // offers, capped at 1.3: 1.1+ unlocks
        // vkGetPhysicalDeviceFeatures2 for the floor query.
        let loader_version = unsafe { entry.try_enumerate_instance_version() }
            .ok()
            .flatten()
            .unwrap_or_else(|| vk::make_api_version(0, 1, 0, 0));
        let instance_api_version = loader_version.min(vk::make_api_version(0, 1, 3, 0));
        let app_name = CString::new("ios-runtime").unwrap();
        let app_info = vk::ApplicationInfo::default()
            .application_name(&app_name)
            .api_version(instance_api_version);
        let create_info = vk::InstanceCreateInfo::default().application_info(&app_info);
        let instance = unsafe { entry.create_instance(&create_info, None) }?;
        let physicals = unsafe { instance.enumerate_physical_devices() }?;
        // Real GPUs first (Android), then CPU devices
        // (lavapipe on the host), then anything else.
        let rank = |p: vk::PhysicalDevice| {
            let props = unsafe { instance.get_physical_device_properties(p) };
            match props.device_type {
                vk::PhysicalDeviceType::DISCRETE_GPU => 0,
                vk::PhysicalDeviceType::INTEGRATED_GPU => 1,
                vk::PhysicalDeviceType::VIRTUAL_GPU => 2,
                vk::PhysicalDeviceType::CPU => 3,
                _ => 4,
            }
        };
        let physical = physicals
            .iter()
            .copied()
            .min_by_key(|&p| rank(p))
            .ok_or(VulkanError::NoDevice)?;
        let props = unsafe { instance.get_physical_device_properties(physical) };
        let device_name = props
            .device_name_as_c_str()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let families =
            unsafe { instance.get_physical_device_queue_family_properties(physical) };
        let queue_family = families
            .iter()
            .position(|f| f.queue_flags.contains(vk::QueueFlags::GRAPHICS))
            .ok_or(VulkanError::NoGraphicsQueue)? as u32;
        let features = query_driver_features(
            &instance,
            physical,
            instance_api_version,
            props.api_version,
        );
        let driver_identity = query_driver_identity(
            &instance,
            physical,
            instance_api_version,
            props.api_version,
        );
        let floor = evaluate_floor(&features);
        // Enable exactly the floor features the device
        // reports, required and optional alike; requesting
        // an absent feature fails device creation, and
        // shaders may only use what is enabled. Absent
        // optional features stay disabled and refuse only
        // the pipelines that need them. The enabled
        // extension set derives from the floor table.
        let enable = core_features_to_enable(&features);
        let enabled_features = vk::PhysicalDeviceFeatures::default()
            .shader_int64(enable.shader_int64)
            .large_points(enable.large_points)
            .shader_clip_distance(enable.shader_clip_distance)
            .shader_tessellation_and_geometry_point_size(
                enable.shader_tessellation_and_geometry_point_size,
            )
            .multi_viewport(enable.multi_viewport)
            .vertex_pipeline_stores_and_atomics(
                enable.vertex_pipeline_stores_and_atomics,
            )
            .logic_op(enable.logic_op)
            .dual_src_blend(enable.dual_src_blend);
        let mut enabled_v12 = vk::PhysicalDeviceVulkan12Features::default()
            .shader_output_layer(features.shader_output_layer)
            .shader_output_viewport_index(features.shader_output_viewport_index)
            .buffer_device_address(features.buffer_device_address);
        let extensions = device_extensions(&instance, physical);
        let robustness2_offered = extension_offered(&extensions, vk::EXT_ROBUSTNESS2_NAME);
        let mut enabled_robustness2 = vk::PhysicalDeviceRobustness2FeaturesEXT::default()
            .robust_image_access2(features.robust_image_access2)
            .null_descriptor(features.null_descriptor);
        let raster_order_offered = extension_offered(
            &extensions,
            vk::EXT_RASTERIZATION_ORDER_ATTACHMENT_ACCESS_NAME,
        );
        let mut enabled_raster_order =
            vk::PhysicalDeviceRasterizationOrderAttachmentAccessFeaturesEXT::default()
                .rasterization_order_color_attachment_access(
                    features.rasterization_order_color_attachment_access,
                );
        let rasterization_order_color =
            query_rasterization_order_color(&instance, physical, instance_api_version);
        let tile = query_shader_tile_image(&instance, physical, instance_api_version);
        let fetch_support = FetchSupport {
            bgra8_sampled: fetch_format_sampled(
                &instance,
                physical,
                FetchTargetFormat::Bgra8Unorm,
            ),
            rgba16f_sampled: fetch_format_sampled(
                &instance,
                physical,
                FetchTargetFormat::Rgba16Float,
            ),
            rasterization_order_color,
            tile,
        };
        // The tile extension is enabled only with its
        // color-read feature; coherent acceleration is a
        // property, read by the fetch plan, not a
        // feature to enable.
        let tile_enabled = tile.extension_present && tile.color_read_access;
        // Enablement derives from the floor table: each
        // listed extension is enabled exactly when its
        // placement condition holds, in list order. Nothing
        // outside CREATION_EXTENSIONS can be enabled.
        let offered = offered_creation_extensions(&instance, physical);
        let conditions = CreationConditions {
            rasterization_order_color,
            tile_color_read: tile_enabled,
            pre_1_2: props.api_version < vk::make_api_version(0, 1, 2, 0),
        };
        let enabled_extensions =
            creation_extensions_to_enable(&features, &offered, &conditions);
        let extension_names: Vec<*const std::ffi::c_char> = enabled_extensions
            .iter()
            .map(|extension| creation_extension_name(*extension).as_ptr())
            .collect();
        let mut tile_features = vk::PhysicalDeviceShaderTileImageFeaturesEXT::default()
            .shader_tile_image_color_read_access(tile_enabled);
        // Pre-1.2 BDA feature structs, chained only when
        // the matching extension enables (1.2+ carries the
        // feature in the Vulkan 1.2 struct above).
        let mut enabled_bda = vk::PhysicalDeviceBufferDeviceAddressFeatures::default()
            .buffer_device_address(true);
        let mut enabled_bda_ext = vk::PhysicalDeviceBufferDeviceAddressFeaturesEXT::default()
            .buffer_device_address(true);
        let priorities = [1.0f32];
        let queue_info = vk::DeviceQueueCreateInfo::default()
            .queue_family_index(queue_family)
            .queue_priorities(&priorities);
        let mut device_info = vk::DeviceCreateInfo::default()
            .queue_create_infos(std::slice::from_ref(&queue_info))
            .enabled_features(&enabled_features)
            .enabled_extension_names(&extension_names);
        if props.api_version >= vk::make_api_version(0, 1, 2, 0) {
            device_info = device_info.push_next(&mut enabled_v12);
        } else if enabled_extensions.contains(&CreationExtension::BufferDeviceAddressKhr) {
            device_info = device_info.push_next(&mut enabled_bda);
        } else if enabled_extensions.contains(&CreationExtension::BufferDeviceAddressExt) {
            device_info = device_info.push_next(&mut enabled_bda_ext);
        }
        if robustness2_offered {
            device_info = device_info.push_next(&mut enabled_robustness2);
        }
        if raster_order_offered {
            device_info = device_info.push_next(&mut enabled_raster_order);
        }
        if tile_enabled {
            device_info = device_info.push_next(&mut tile_features);
        }
        let device = unsafe { instance.create_device(physical, &device_info, None) }?;
        let queue = unsafe { device.get_device_queue(queue_family, 0) };
        // Either tier renders on this driver; the small tier
        // refuses layered work at draw time instead of
        // falling back to the CPU for every draw.
        let driver = if floor.gpu_usable() {
            EffectiveDriver::from(choice)
        } else {
            EffectiveDriver::CpuFallback
        };
        let capability = GpuCapabilityReport::from_device(
            device_name.clone(),
            (
                vk::api_version_major(props.api_version),
                vk::api_version_minor(props.api_version),
            ),
            query_depth_support(&instance, physical),
            features,
            driver_identity,
            driver,
            fetch_support,
            enabled_extensions,
        );
        // Seed a real pipeline cache from the persisted blob
        // so pipelines compiled by earlier runs (including
        // runs ended by SIGKILL) are reused instead of
        // recompiled. The blob is generation-keyed by this
        // driver's fingerprint (pipeline-cache UUID,
        // vendor/device, driver version), so a blob written
        // by the other driver (system vs Turnip fallback) is
        // never offered as initial data, and stale
        // generations are pruned around the open. A driver
        // refusal falls back to the null cache: rendering
        // still works, it just recompiles.
        let fingerprint = DriverFingerprint::new(
            props.pipeline_cache_uuid,
            props.vendor_id,
            props.device_id,
            props.driver_version,
        );
        let (persistent_cache, initial_data) =
            PersistentPipelineCache::open_keyed(default_cache_path(), &fingerprint);
        let cache_info =
            vk::PipelineCacheCreateInfo::default().initial_data(&initial_data);
        let pipeline_cache = unsafe { device.create_pipeline_cache(&cache_info, None) }
            .unwrap_or(vk::PipelineCache::null());
        Ok(Self {
            entry,
            instance,
            physical,
            device,
            queue_family,
            queue,
            device_name,
            capability,
            submit_lock: Mutex::new(()),
            non_coherent_atom_size: props.limits.non_coherent_atom_size.max(1),
            sync_stats: Mutex::new(crate::coherence::SyncStats::default()),
            pipeline_cache,
            persistent_cache: Mutex::new(persistent_cache),
            in_place_gate: Mutex::new(InPlaceAttachmentReadGate::new(
                features.rasterization_order_color_attachment_access,
            )),
            compute_pipelines: Mutex::new(HashMap::new()),
            compute_pipelines_created: AtomicU64::new(0),
        })
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// The device's `nonCoherentAtomSize`: flush and
    /// invalidate ranges align to this unit.
    pub fn non_coherent_atom_size(&self) -> u64 {
        self.non_coherent_atom_size
    }

    /// Cumulative flush and invalidate calls issued for
    /// non-coherent Shared memory on this device.
    pub fn sync_stats(&self) -> crate::coherence::SyncStats {
        *self.sync_stats.lock().unwrap()
    }

    /// Whether this device offers a host-coherent memory
    /// type usable for a buffer with `type_bits` requirements
    /// (any host-visible type when `type_bits` is all ones).
    /// `None` when no host-visible type exists at all.
    pub fn host_memory_coherent(&self, type_bits: u32) -> Option<bool> {
        let mem_props = unsafe {
            self.instance
                .get_physical_device_memory_properties(self.physical)
        };
        find_host_visible_memory_type(&mem_props, type_bits).map(|(_, coherent)| coherent)
    }

    /// Flush CPU-written `ranges` of a mapped allocation so
    /// GPU reads see them. A no-op (no Vulkan call) for
    /// coherent allocations and empty range sets; the memory
    /// must be mapped when this runs.
    fn flush_mapped_ranges(
        &self,
        memory: vk::DeviceMemory,
        alloc_size: u64,
        coherent: bool,
        ranges: &[crate::coherence::ByteRange],
    ) -> Result<(), VulkanError> {
        if coherent || ranges.is_empty() {
            return Ok(());
        }
        let aligned =
            crate::coherence::align_ranges(ranges, self.non_coherent_atom_size, alloc_size);
        if aligned.is_empty() {
            return Ok(());
        }
        let vk_ranges: Vec<vk::MappedMemoryRange> = aligned
            .iter()
            .map(|r| {
                vk::MappedMemoryRange::default()
                    .memory(memory)
                    .offset(r.offset)
                    .size(r.size)
            })
            .collect();
        unsafe { self.device.flush_mapped_memory_ranges(&vk_ranges) }?;
        let shared: Vec<crate::coherence::SharedRange> = aligned
            .iter()
            .map(|r| crate::coherence::SharedRange::new(0, r.offset, r.size))
            .collect();
        self.sync_stats.lock().unwrap().record_flush(&shared);
        Ok(())
    }

    /// Invalidate GPU-written `ranges` of a mapped
    /// allocation so CPU reads see them. Only ranges the GPU
    /// actually wrote belong here: read-only memory (a
    /// sampled texture's staging, an input buffer) is never
    /// invalidated. A no-op for coherent allocations and
    /// empty range sets; the memory must be mapped.
    fn invalidate_mapped_ranges(
        &self,
        memory: vk::DeviceMemory,
        alloc_size: u64,
        coherent: bool,
        ranges: &[crate::coherence::ByteRange],
    ) -> Result<(), VulkanError> {
        if coherent || ranges.is_empty() {
            return Ok(());
        }
        let aligned =
            crate::coherence::align_ranges(ranges, self.non_coherent_atom_size, alloc_size);
        if aligned.is_empty() {
            return Ok(());
        }
        let vk_ranges: Vec<vk::MappedMemoryRange> = aligned
            .iter()
            .map(|r| {
                vk::MappedMemoryRange::default()
                    .memory(memory)
                    .offset(r.offset)
                    .size(r.size)
            })
            .collect();
        unsafe { self.device.invalidate_mapped_memory_ranges(&vk_ranges) }?;
        let shared: Vec<crate::coherence::SharedRange> = aligned
            .iter()
            .map(|r| crate::coherence::SharedRange::new(0, r.offset, r.size))
            .collect();
        self.sync_stats
            .lock()
            .unwrap()
            .record_invalidate(&shared);
        Ok(())
    }

    pub fn capability_report(&self) -> &GpuCapabilityReport {
        &self.capability
    }

    /// Floor evaluation of the driver this device was
    /// created on.
    pub fn floor_evaluation(&self) -> &FloorEvaluation {
        &self.capability.floor
    }

    /// Floor tier of the driver this device was created on.
    pub fn floor_tier(&self) -> FloorTier {
        self.capability.floor.tier
    }

    /// Gate one draw or pipeline on this device's floor
    /// evaluation. Work needing a feature the driver lacks
    /// returns a typed [`VulkanError::DrawRefused`] so the
    /// caller falls back for that work instead of
    /// mis-rendering; base work proceeds on either tier.
    pub fn check_draw_requirements(
        &self,
        requirements: DrawRequirements,
    ) -> Result<(), VulkanError> {
        check_draw_requirements(self.floor_evaluation(), requirements).map_err(VulkanError::from)
    }

    /// The driver selection outcome for this device.
    pub fn effective_driver(&self) -> EffectiveDriver {
        self.capability.driver
    }

    /// Refuse a graphics pipeline whose shader modules or
    /// viewport count need an optional floor feature this
    /// device lacks. Called at every graphics pipeline
    /// creation entry point before any Vulkan object is
    /// created, so a refused pipeline costs no device work
    /// and the device stays usable for other pipelines.
    fn check_pipeline_requirements(
        &self,
        vert_spv: &[u32],
        frag_spv: &[u32],
        viewport_count: u32,
        blend_factor_codes: &[u32],
    ) -> Result<(), VulkanError> {
        PipelineRequirements::from_spirv(vert_spv, frag_spv, viewport_count)
            .with_blend_factor_codes(blend_factor_codes)
            .check(&self.capability.features)?;
        Ok(())
    }

    /// Mark a render pass beginning: the in-place
    /// attachment-read gate owes its load-to-first-read
    /// barrier again.
    fn note_render_pass_begin(&self) {
        if let Ok(mut gate) = self.in_place_gate.lock() {
            gate.begin_pass();
        }
    }

    /// Whether the next in-place attachment read must emit
    /// its in-pass barrier. The renderer has no in-place
    /// read path yet; framebuffer-fetch work calls this at
    /// its barrier site (see `render_pass.rs`).
    pub fn in_place_read_barrier_needed(&self) -> bool {
        self.in_place_gate
            .lock()
            .map(|mut gate| gate.should_emit_barrier())
            .unwrap_or(true)
    }

    /// Timestamp handling on this device: calibrated when
    /// the extension is present, untimed otherwise.
    pub fn timing_mode(&self) -> TimingMode {
        self.capability.timing
    }

    /// Framebuffer-fetch support on this device.
    pub fn fetch_support(&self) -> FetchSupport {
        self.capability.fetch
    }

    /// Physical-storage-buffer gate verdict for this
    /// device: supported, or the missing features named.
    pub fn psb_gate(&self) -> &PsbGateVerdict {
        &self.capability.psb
    }

    /// Extensions device creation enabled, derived from
    /// the floor table.
    pub fn enabled_extensions(&self) -> &[CreationExtension] {
        &self.capability.enabled_extensions
    }

    /// Create a host-visible storage buffer carrying
    /// `bytes`, with `SHADER_DEVICE_ADDRESS` usage, and
    /// return it with its device address
    /// (`vkGetBufferDeviceAddress`). The returned buffer
    /// owns the allocation: the address stays valid while
    /// it lives, which is what an encoded PSB slot needs.
    /// Callers must check the PSB gate first; on a device
    /// without `bufferDeviceAddress` the address query is
    /// not valid and this refuses.
    pub fn create_device_address_buffer(
        &self,
        bytes: &[u8],
    ) -> Result<DeviceAddressBuffer, VulkanError> {
        if !self.capability.psb.supported() {
            return Err(VulkanError::LoadFailed(format!(
                "physical storage buffer gate missing {}",
                self.capability.psb.missing_names()
            )));
        }
        let size = (bytes.len().max(8) as u64).next_multiple_of(8);
        let (buffer, memory) = self.create_host_buffer(
            size,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
        )?;
        let address_info = vk::BufferDeviceAddressInfo::default().buffer(buffer);
        let address = unsafe { self.device.get_buffer_device_address(&address_info) };
        if address == 0 {
            unsafe {
                self.device.destroy_buffer(buffer, None);
                self.device.free_memory(memory, None);
            }
            return Err(VulkanError::LoadFailed(
                "vkGetBufferDeviceAddress returned null".to_string(),
            ));
        }
        let owned = DeviceAddressBuffer {
            device: self.device.clone(),
            buffer,
            memory,
            address,
            len: bytes.len(),
        };
        owned.write(bytes)?;
        Ok(owned)
    }

    /// One host-visible, host-coherent buffer of `size`
    /// bytes with `usage`. The caller owns destruction.
    fn create_host_buffer(
        &self,
        size: u64,
        usage: vk::BufferUsageFlags,
    ) -> Result<(vk::Buffer, vk::DeviceMemory), VulkanError> {
        let mem_props = unsafe {
            self.instance
                .get_physical_device_memory_properties(self.physical)
        };
        let buffer_info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let buffer = unsafe { self.device.create_buffer(&buffer_info, None) }?;
        let req = unsafe { self.device.get_buffer_memory_requirements(buffer) };
        let mem_type = find_memory_type(
            &mem_props,
            req.memory_type_bits,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        )
        .ok_or(VulkanError::NoMemoryType)?;
        // Device-address allocations need the allocation
        // flagged when the usage asks for an address.
        let mut flags_info = vk::MemoryAllocateFlagsInfo::default()
            .flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
        let mut alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(req.size)
            .memory_type_index(mem_type);
        if usage.contains(vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS) {
            alloc = alloc.push_next(&mut flags_info);
        }
        let memory = unsafe { self.device.allocate_memory(&alloc, None) }?;
        unsafe { self.device.bind_buffer_memory(buffer, memory, 0) }?;
        Ok((buffer, memory))
    }

    /// Run the physical-storage-buffer probe: encode the
    /// target buffer's real device address (plus a 16-byte
    /// offset) into an argument buffer through
    /// `MTLArgumentEncoder`, dispatch the PSB probe kernel
    /// that dereferences the encoded address, and read the
    /// output back. `count` elements of `target[i] = i*7+3`
    /// sit behind 16 bytes of guard data; the kernel
    /// stores `target[i] + i`, so a correct run reads back
    /// `i*8+3`. When the PSB gate is red the probe skips
    /// typed, naming the missing features; no pipeline is
    /// created.
    pub fn run_psb_probe(&self, count: usize) -> Result<PsbProbeOutcome, VulkanError> {
        if !self.capability.psb.supported() {
            return Ok(PsbProbeOutcome::Skipped {
                gate: self.capability.psb.clone(),
            });
        }
        if count == 0 {
            return Err(VulkanError::LoadFailed(
                "PSB probe needs at least one element".to_string(),
            ));
        }
        let _guard = self.submit_lock.lock().unwrap_or_else(|e| e.into_inner());
        let device = &self.device;
        let local = PSB_PROBE_LOCAL_SIZE as usize;
        let padded = count.div_ceil(local) * local;
        let groups = (padded / local) as u32;

        // Target: 16 guard bytes, then padded u32 data.
        let mut target_bytes = Vec::with_capacity(16 + padded * 4);
        for _ in 0..4 {
            target_bytes.extend_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        }
        for i in 0..padded {
            target_bytes.extend_from_slice(&((i as u32) * 7 + 3).to_le_bytes());
        }
        let target = self.create_device_address_buffer(&target_bytes)?;

        // Encode the PSB slot through the argument encoder:
        // real device address + 16, at layout offset 0.
        let descriptors = [MTLArgumentDescriptor::new(
            0,
            ArgumentDataType::PhysicalStorageBuffer,
        )];
        let mut encoder = MTLArgumentEncoder::new_with_psb_gate(
            MTLArgumentBuffersTier::Tier2,
            &descriptors,
            self.capability.psb.clone(),
        )
        .map_err(|e| VulkanError::LoadFailed(format!("PSB encode refused: {e}")))?;
        let mtl_target = MTLBuffer::new(1, target_bytes.len())
            .map_err(|e| VulkanError::LoadFailed(format!("PSB target buffer: {e:?}")))?;
        encoder
            .set_physical_storage_buffer(&mtl_target, target.address, 16, 0)
            .map_err(|e| VulkanError::LoadFailed(format!("PSB encode refused: {e}")))?;
        let encoded_address = u64::from_le_bytes(
            encoder.contents()[0..8].try_into().unwrap(),
        );
        if encoded_address != target.address + 16 {
            return Err(VulkanError::LoadFailed(format!(
                "encoded PSB address {encoded_address:#x} != device address {:#x} + 16",
                target.address
            )));
        }

        // Argument buffer + output buffer as descriptors.
        let (arg_buffer, arg_memory) = self.create_host_buffer(
            encoder.encoded_length() as u64,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let (out_buffer, out_memory) = self.create_host_buffer(
            (padded * 4) as u64,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let write_host = |memory: vk::DeviceMemory, bytes: &[u8]| -> Result<(), VulkanError> {
            unsafe {
                let ptr = device.map_memory(
                    memory,
                    0,
                    bytes.len() as u64,
                    vk::MemoryMapFlags::empty(),
                )? as *mut u8;
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
                device.unmap_memory(memory);
            }
            Ok(())
        };
        write_host(arg_memory, encoder.contents())?;
        write_host(out_memory, &vec![0u8; padded * 4])?;

        let bindings: Vec<vk::DescriptorSetLayoutBinding> = (0..2)
            .map(|i| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(i)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::COMPUTE)
            })
            .collect();
        let layout_info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
        let set_layout = unsafe { device.create_descriptor_set_layout(&layout_info, None) }?;
        let pool_size = vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(2);
        let pool_info = vk::DescriptorPoolCreateInfo::default()
            .max_sets(1)
            .pool_sizes(std::slice::from_ref(&pool_size));
        let pool = unsafe { device.create_descriptor_pool(&pool_info, None) }?;
        let alloc_info = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(pool)
            .set_layouts(std::slice::from_ref(&set_layout));
        let set = unsafe { device.allocate_descriptor_sets(&alloc_info) }?[0];
        let buffer_infos = [
            vk::DescriptorBufferInfo::default()
                .buffer(arg_buffer)
                .offset(0)
                .range(encoder.encoded_length() as u64),
            vk::DescriptorBufferInfo::default()
                .buffer(out_buffer)
                .offset(0)
                .range((padded * 4) as u64),
        ];
        let writes: Vec<vk::WriteDescriptorSet> = buffer_infos
            .iter()
            .enumerate()
            .map(|(i, info)| {
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(i as u32)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(std::slice::from_ref(info))
            })
            .collect();
        unsafe { device.update_descriptor_sets(&writes, &[]) };

        let spv = compile_psb_probe()
            .map_err(|e| VulkanError::LoadFailed(format!("PSB probe SPIR-V: {e}")))?;
        let module = unsafe {
            device.create_shader_module(
                &vk::ShaderModuleCreateInfo::default().code(&spv),
                None,
            )
        }?;
        let entry_name = CString::new("main").unwrap();
        let stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(module)
            .name(&entry_name);
        let pipeline_layout_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(std::slice::from_ref(&set_layout));
        let pipeline_layout =
            unsafe { device.create_pipeline_layout(&pipeline_layout_info, None) }?;
        let pipeline_info = vk::ComputePipelineCreateInfo::default()
            .stage(stage)
            .layout(pipeline_layout);
        let pipelines = unsafe {
            device.create_compute_pipelines(
                self.pipeline_cache,
                std::slice::from_ref(&pipeline_info),
                None,
            )
        };
        let pipeline = match pipelines {
            Ok(p) => p.into_iter().next().unwrap(),
            Err((_, e)) => return Err(VulkanError::Vulkan(e)),
        };
        self.note_pipelines_created();

        let cmd_pool_info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(self.queue_family)
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        let cmd_pool = unsafe { device.create_command_pool(&cmd_pool_info, None) }?;
        let cmd_alloc = vk::CommandBufferAllocateInfo::default()
            .command_pool(cmd_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        let cmd = unsafe { device.allocate_command_buffers(&cmd_alloc) }?[0];
        let begin_info = vk::CommandBufferBeginInfo::default();
        unsafe {
            device.begin_command_buffer(cmd, &begin_info)?;
            device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, pipeline);
            device.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::COMPUTE,
                pipeline_layout,
                0,
                &[set],
                &[],
            );
            device.cmd_dispatch(cmd, groups, 1, 1);
            device.end_command_buffer(cmd)?;
        }
        let fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }?;
        let submit = vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&cmd));
        unsafe {
            device.queue_submit(self.queue, std::slice::from_ref(&submit), fence)?;
            device.wait_for_fences(std::slice::from_ref(&fence), true, u64::MAX)?;
        }
        let output = unsafe {
            let ptr = device.map_memory(
                out_memory,
                0,
                (count * 4) as u64,
                vk::MemoryMapFlags::empty(),
            )? as *const u8;
            let mut bytes = vec![0u8; count * 4];
            std::ptr::copy_nonoverlapping(ptr, bytes.as_mut_ptr(), count * 4);
            device.unmap_memory(out_memory);
            bytes
                .chunks_exact(4)
                .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect::<Vec<u32>>()
        };

        unsafe {
            device.destroy_fence(fence, None);
            device.free_command_buffers(cmd_pool, &[cmd]);
            device.destroy_command_pool(cmd_pool, None);
            device.destroy_pipeline(pipeline, None);
            device.destroy_pipeline_layout(pipeline_layout, None);
            device.destroy_shader_module(module, None);
            device.destroy_descriptor_pool(pool, None);
            device.destroy_descriptor_set_layout(set_layout, None);
            device.destroy_buffer(arg_buffer, None);
            device.free_memory(arg_memory, None);
            device.destroy_buffer(out_buffer, None);
            device.free_memory(out_memory, None);
        }
        Ok(PsbProbeOutcome::Ran {
            output,
            encoded_address,
        })
    }

    /// After a successful pipeline creation, offer the cache
    /// blob to the persistence layer; it writes immediately
    /// only when the blob grew by at least 25% since the
    /// last write, and records smaller growth for the idle
    /// checkpoint. The same pass polls the checkpoint with
    /// the blob already in hand: an elapsed quiet delay
    /// writes the pending tail here instead of waiting for
    /// a render-loop poll. Best-effort: a failed write
    /// costs a recompile next launch, never a failed frame.
    fn note_pipelines_created(&self) {
        if self.pipeline_cache == vk::PipelineCache::null() {
            return;
        }
        if let Ok(data) = unsafe { self.device.get_pipeline_cache_data(self.pipeline_cache) } {
            if let Ok(mut persistent) = self.persistent_cache.lock() {
                let _ = persistent.maybe_persist(&data);
                let _ = persistent.checkpoint_if_idle(&data);
            }
        }
    }

    /// Poll the pipeline-cache idle checkpoint: when
    /// sub-threshold growth has been quiet for its
    /// size-scaled delay, write it to the current
    /// generation's file. The due check runs before any
    /// `vkGetPipelineCacheData` call, so polling from the
    /// render loop costs a lock and a comparison until a
    /// checkpoint is actually due. Returns the outcome, or
    /// `None` when no real pipeline cache exists or the
    /// write failed (the growth stays pending for a later
    /// poll).
    pub fn checkpoint_pipeline_cache_if_idle(&self) -> Option<CheckpointOutcome> {
        if self.pipeline_cache == vk::PipelineCache::null() {
            return None;
        }
        {
            let persistent = self.persistent_cache.lock().ok()?;
            if persistent.unwritten_growth_bytes() == 0 {
                return Some(CheckpointOutcome::NoPendingGrowth);
            }
            if !persistent.checkpoint_due_at(persistent.now_ms()) {
                return Some(CheckpointOutcome::NotDue);
            }
        }
        let data =
            unsafe { self.device.get_pipeline_cache_data(self.pipeline_cache) }.ok()?;
        let mut persistent = self.persistent_cache.lock().ok()?;
        persistent.checkpoint_if_idle(&data).ok()
    }

    /// Final pipeline-cache write on app stop, bounded by
    /// `budget` (see `PersistentPipelineCache::quiesce`).
    /// Returns the write outcome, or `None` when no real
    /// pipeline cache exists. The process-wide device from
    /// `shared_device` never drops, so the app-stop path
    /// should call this (or `quiesce_pipeline_cache_default`)
    /// from its lifecycle handler.
    pub fn quiesce_pipeline_cache(&self, budget: Duration) -> Option<QuiesceOutcome> {
        if self.pipeline_cache == vk::PipelineCache::null() {
            return None;
        }
        let data =
            unsafe { self.device.get_pipeline_cache_data(self.pipeline_cache) }.ok()?;
        let mut persistent = self.persistent_cache.lock().ok()?;
        persistent.quiesce(&data, budget).ok()
    }

    /// `quiesce_pipeline_cache` with the default 2.5 s budget.
    pub fn quiesce_pipeline_cache_default(&self) -> Option<QuiesceOutcome> {
        self.quiesce_pipeline_cache(DEFAULT_QUIESCE_BUDGET)
    }

    /// Payload length of the last persisted pipeline-cache
    /// blob (0 when nothing has been written yet).
    pub fn pipeline_cache_persisted_len(&self) -> usize {
        self.persistent_cache
            .lock()
            .map(|p| p.last_written_len())
            .unwrap_or(0)
    }

    /// Generation key of the pipeline-cache file this
    /// device persists to (driver fingerprint: pipeline-
    /// cache UUID, vendor/device, driver version).
    pub fn pipeline_cache_generation_key(&self) -> Option<String> {
        self.persistent_cache
            .lock()
            .ok()
            .and_then(|p| p.generation_key())
    }

    /// Per-generation pipeline-cache report (keys, sizes,
    /// entry validity) for diagnostics; loads no payloads.
    pub fn inspect_pipeline_cache_generations(&self) -> Vec<GenerationInfo> {
        self.persistent_cache
            .lock()
            .map(|p| p.inspect_generations())
            .unwrap_or_default()
    }

    /// Render a triangle over a clear color with the built-in
    /// shaders and return the framebuffer as RGBA8 bytes,
    /// row-major from the top.
    pub fn render_triangle(
        &self,
        width: u32,
        height: u32,
        clear_color: [f32; 4],
        vertices: &[[f32; 2]; 3],
    ) -> Result<Vec<u8>, VulkanError> {
        self.render_with_spirv(
            width,
            height,
            clear_color,
            vertices,
            &spv_words(VERT_SPV),
            &spv_words(FRAG_SPV),
            &[],
        )
    }

    /// Render a triangle with caller-supplied SPIR-V modules and
    /// push-constant bytes. The modules must be real SPIR-V: they
    /// are loaded into shader modules here, so a bad module fails
    /// at pipeline creation. Push constants, when present, are
    /// laid out at offset 0 for both stages and must be a multiple
    /// of 4 bytes.
    pub fn render_with_spirv(
        &self,
        width: u32,
        height: u32,
        clear_color: [f32; 4],
        vertices: &[[f32; 2]; 3],
        vert_spv: &[u32],
        frag_spv: &[u32],
        push_constants: &[u8],
    ) -> Result<Vec<u8>, VulkanError> {
        if !push_constants.is_empty() && push_constants.len() % 4 != 0 {
            return Err(VulkanError::LoadFailed(
                "push constants must be a multiple of 4 bytes".to_string(),
            ));
        }
        // Per-pipeline optional-feature gate: a caller
        // module using clip distance, tessellation/geometry
        // point size, or vertex storage writes is refused
        // here on a device lacking that optional feature,
        // instead of the device being rejected wholesale.
        // This pipeline uses one viewport, so multiViewport
        // is never required.
        self.check_pipeline_requirements(vert_spv, frag_spv, 1, &[])?;
        // Floor gate before any pipeline work: shaders
        // using a feature this driver lacks refuse typed.
        // The framebuffer here is single-layer.
        self.check_draw_requirements(shader_requirements(vert_spv, frag_spv))?;
        let _guard = self.submit_lock.lock().unwrap_or_else(|e| e.into_inner());
        let device = &self.device;
        let format = vk::Format::R8G8B8A8_UNORM;
        let extent = vk::Extent3D {
            width,
            height,
            depth: 1,
        };

        let mem_props = unsafe {
            self.instance
                .get_physical_device_memory_properties(self.physical)
        };
        let image_info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(extent)
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let image = unsafe { device.create_image(&image_info, None) }?;
        let image_mem_req = unsafe { device.get_image_memory_requirements(image) };
        let image_mem_type = find_memory_type(
            &mem_props,
            image_mem_req.memory_type_bits,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        )
        .ok_or(VulkanError::NoMemoryType)?;
        let image_alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(image_mem_req.size)
            .memory_type_index(image_mem_type);
        let image_mem = unsafe { device.allocate_memory(&image_alloc, None) }?;
        unsafe { device.bind_image_memory(image, image_mem, 0) }?;

        let view_info = vk::ImageViewCreateInfo::default()
            .image(image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(format)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .level_count(1)
                    .layer_count(1),
            );
        let image_view = unsafe { device.create_image_view(&view_info, None) }?;

        let clear_value = vk::ClearValue {
            color: vk::ClearColorValue {
                float32: clear_color,
            },
        };
        let attachment = vk::AttachmentDescription::default()
            .format(format)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .final_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL);
        let color_ref = vk::AttachmentReference::default()
            .attachment(0)
            .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
        let subpass = vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(std::slice::from_ref(&color_ref));
        let render_pass_info = vk::RenderPassCreateInfo::default()
            .attachments(std::slice::from_ref(&attachment))
            .subpasses(std::slice::from_ref(&subpass));
        let render_pass = unsafe { device.create_render_pass(&render_pass_info, None) }?;
        let fb_info = vk::FramebufferCreateInfo::default()
            .render_pass(render_pass)
            .attachments(std::slice::from_ref(&image_view))
            .width(width)
            .height(height)
            .layers(1);
        let framebuffer = unsafe { device.create_framebuffer(&fb_info, None) }?;

        let vert_module = unsafe {
            device.create_shader_module(
                &vk::ShaderModuleCreateInfo::default().code(vert_spv),
                None,
            )
        }?;
        let frag_module = unsafe {
            device.create_shader_module(
                &vk::ShaderModuleCreateInfo::default().code(frag_spv),
                None,
            )
        }?;
        let entry_name = CString::new("main").unwrap();
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(vert_module)
                .name(&entry_name),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(frag_module)
                .name(&entry_name),
        ];
        let binding = vk::VertexInputBindingDescription::default()
            .binding(0)
            .stride(8)
            .input_rate(vk::VertexInputRate::VERTEX);
        let attribute = vk::VertexInputAttributeDescription::default()
            .location(0)
            .binding(0)
            .format(vk::Format::R32G32_SFLOAT)
            .offset(0);
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(std::slice::from_ref(&binding))
            .vertex_attribute_descriptions(std::slice::from_ref(&attribute));
        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::Viewport::default()
            .width(width as f32)
            .height(height as f32)
            .max_depth(1.0);
        let scissor = vk::Rect2D::default().extent(vk::Extent2D { width, height });
        let viewport_state = vk::PipelineViewportStateCreateInfo::default()
            .viewports(std::slice::from_ref(&viewport))
            .scissors(std::slice::from_ref(&scissor));
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let blend_attachment = vk::PipelineColorBlendAttachmentState::default()
            .color_write_mask(vk::ColorComponentFlags::RGBA);
        let blend = vk::PipelineColorBlendStateCreateInfo::default()
            .attachments(std::slice::from_ref(&blend_attachment));
        let push_range = vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
            .offset(0)
            .size(push_constants.len() as u32);
        let mut layout_info = vk::PipelineLayoutCreateInfo::default();
        if !push_constants.is_empty() {
            layout_info = layout_info.push_constant_ranges(std::slice::from_ref(&push_range));
        }
        let pipeline_layout = unsafe { device.create_pipeline_layout(&layout_info, None) }?;
        let pipeline_info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&input_assembly)
            .viewport_state(&viewport_state)
            .rasterization_state(&raster)
            .multisample_state(&multisample)
            .color_blend_state(&blend)
            .layout(pipeline_layout)
            .render_pass(render_pass)
            .subpass(0);
        let pipelines = unsafe {
            device.create_graphics_pipelines(
                self.pipeline_cache,
                std::slice::from_ref(&pipeline_info),
                None,
            )
        };
        let pipeline = match pipelines {
            Ok(p) => p.into_iter().next().unwrap(),
            Err((_, e)) => return Err(VulkanError::Vulkan(e)),
        };
        self.note_pipelines_created();

        let vertex_bytes: [u8; 24] = {
            let mut b = [0u8; 24];
            for (i, v) in vertices.iter().enumerate() {
                b[i * 8..i * 8 + 4].copy_from_slice(&v[0].to_le_bytes());
                b[i * 8 + 4..i * 8 + 8].copy_from_slice(&v[1].to_le_bytes());
            }
            b
        };
        let buffer_info = vk::BufferCreateInfo::default()
            .size(vertex_bytes.len() as u64)
            .usage(vk::BufferUsageFlags::VERTEX_BUFFER)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let vertex_buffer = unsafe { device.create_buffer(&buffer_info, None) }?;
        let vb_req = unsafe { device.get_buffer_memory_requirements(vertex_buffer) };
        let (vb_mem_type, vb_coherent) =
            find_host_visible_memory_type(&mem_props, vb_req.memory_type_bits)
                .ok_or(VulkanError::NoMemoryType)?;
        let vb_alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(vb_req.size)
            .memory_type_index(vb_mem_type);
        let vb_mem = unsafe { device.allocate_memory(&vb_alloc, None) }?;
        unsafe { device.bind_buffer_memory(vertex_buffer, vb_mem, 0) }?;
        unsafe {
            let ptr = device.map_memory(vb_mem, 0, vb_req.size, vk::MemoryMapFlags::empty())?
                as *mut u8;
            std::ptr::copy_nonoverlapping(vertex_bytes.as_ptr(), ptr, vertex_bytes.len());
            // The GPU reads the vertex bytes: flush exactly
            // the CPU-written range on non-coherent memory.
            let flushed = self.flush_mapped_ranges(
                vb_mem,
                vb_req.size,
                vb_coherent,
                &[crate::coherence::ByteRange::new(
                    0,
                    vertex_bytes.len() as u64,
                )],
            );
            device.unmap_memory(vb_mem);
            flushed?;
        }

        let staging_size = (width as u64) * (height as u64) * 4;
        let staging_info = vk::BufferCreateInfo::default()
            .size(staging_size)
            .usage(vk::BufferUsageFlags::TRANSFER_DST)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let staging_buffer = unsafe { device.create_buffer(&staging_info, None) }?;
        let st_req = unsafe { device.get_buffer_memory_requirements(staging_buffer) };
        let (st_mem_type, st_coherent) =
            find_host_visible_memory_type(&mem_props, st_req.memory_type_bits)
                .ok_or(VulkanError::NoMemoryType)?;
        let st_alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(st_req.size)
            .memory_type_index(st_mem_type);
        let staging_mem = unsafe { device.allocate_memory(&st_alloc, None) }?;
        unsafe { device.bind_buffer_memory(staging_buffer, staging_mem, 0) }?;

        let pool_info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(self.queue_family)
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        let pool = unsafe { device.create_command_pool(&pool_info, None) }?;
        let cmd_alloc = vk::CommandBufferAllocateInfo::default()
            .command_pool(pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        let cmd = unsafe { device.allocate_command_buffers(&cmd_alloc) }?[0];
        let begin_info = vk::CommandBufferBeginInfo::default();
        unsafe { device.begin_command_buffer(cmd, &begin_info) }?;
        let pass_info = vk::RenderPassBeginInfo::default()
            .render_pass(render_pass)
            .framebuffer(framebuffer)
            .render_area(vk::Rect2D::default().extent(vk::Extent2D { width, height }))
            .clear_values(std::slice::from_ref(&clear_value));
        self.note_render_pass_begin();
        unsafe {
            device.cmd_begin_render_pass(cmd, &pass_info, vk::SubpassContents::INLINE);
            device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
            if !push_constants.is_empty() {
                device.cmd_push_constants(
                    cmd,
                    pipeline_layout,
                    vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                    0,
                    push_constants,
                );
            }
            device.cmd_bind_vertex_buffers(cmd, 0, &[vertex_buffer], &[0]);
            device.cmd_draw(cmd, 3, 1, 0, 0);
            device.cmd_end_render_pass(cmd);
            let region = vk::BufferImageCopy::default()
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .layer_count(1),
                )
                .image_extent(extent);
            device.cmd_copy_image_to_buffer(
                cmd,
                image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                staging_buffer,
                std::slice::from_ref(&region),
            );
            device.end_command_buffer(cmd)?;
        }
        let fence_info = vk::FenceCreateInfo::default();
        let fence = unsafe { device.create_fence(&fence_info, None) }?;
        let submit = vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&cmd));
        unsafe {
            device.queue_submit(self.queue, std::slice::from_ref(&submit), fence)?;
            device.wait_for_fences(std::slice::from_ref(&fence), true, u64::MAX)?;
        }
        let pixels = unsafe {
            let ptr = device.map_memory(
                staging_mem,
                0,
                st_req.size,
                vk::MemoryMapFlags::empty(),
            )? as *const u8;
            // The GPU wrote exactly the copied image range:
            // invalidate only that range before reading it.
            let invalidated = self.invalidate_mapped_ranges(
                staging_mem,
                st_req.size,
                st_coherent,
                &[crate::coherence::ByteRange::new(0, staging_size)],
            );
            let out = match invalidated {
                Ok(()) => {
                    let mut out = vec![0u8; staging_size as usize];
                    std::ptr::copy_nonoverlapping(ptr, out.as_mut_ptr(), staging_size as usize);
                    Ok(out)
                }
                Err(e) => Err(e),
            };
            device.unmap_memory(staging_mem);
            out?
        };

        unsafe {
            device.destroy_fence(fence, None);
            device.free_command_buffers(pool, &[cmd]);
            device.destroy_command_pool(pool, None);
            device.destroy_buffer(staging_buffer, None);
            device.free_memory(staging_mem, None);
            device.destroy_buffer(vertex_buffer, None);
            device.free_memory(vb_mem, None);
            device.destroy_pipeline(pipeline, None);
            device.destroy_pipeline_layout(pipeline_layout, None);
            device.destroy_shader_module(vert_module, None);
            device.destroy_shader_module(frag_module, None);
            device.destroy_framebuffer(framebuffer, None);
            device.destroy_render_pass(render_pass, None);
            device.destroy_image_view(image_view, None);
            device.destroy_image(image, None);
            device.free_memory(image_mem, None);
        }
        Ok(pixels)
    }
}

impl VulkanSoftwareDevice {
    /// Compute pipeline bundles actually created on this
    /// device (cache misses). A repeat dispatch of a cached
    /// module + constant set does not increment it.
    pub fn compute_pipelines_created(&self) -> u64 {
        self.compute_pipelines_created.load(Ordering::Relaxed)
    }

    /// Compute pipeline bundles currently cached for reuse.
    pub fn cached_compute_pipelines(&self) -> usize {
        self.compute_pipelines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// The cached bundle for this module, binding shape, and
    /// function-constant set, compiling it on first dispatch.
    /// Creation failure surfaces typed and caches nothing, so
    /// a later dispatch retries instead of reusing a broken
    /// bundle.
    fn cached_compute_pipeline(
        &self,
        compute_spv: &[u32],
        buffer_count: usize,
        constants: &[(u32, f32)],
    ) -> Result<CachedComputePipeline, VulkanError> {
        let key: ComputePipelineKey = (
            compute_spv.to_vec(),
            buffer_count,
            constants
                .iter()
                .map(|(id, value)| (*id, value.to_bits()))
                .collect(),
        );
        let mut cache = self
            .compute_pipelines
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(bundle) = cache.get(&key) {
            return Ok(*bundle);
        }
        let device = &self.device;
        let bindings: Vec<vk::DescriptorSetLayoutBinding> = (0..buffer_count)
            .map(|i| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(i as u32)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::COMPUTE)
            })
            .collect();
        let layout_info =
            vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
        let set_layout = unsafe { device.create_descriptor_set_layout(&layout_info, None) }?;
        // Partial bundles are torn down on any failure below;
        // nothing half-built enters the cache.
        let build = |device: &ash::Device| -> Result<CachedComputePipeline, VulkanError> {
            let module = unsafe {
                device.create_shader_module(
                    &vk::ShaderModuleCreateInfo::default().code(compute_spv),
                    None,
                )
            }?;
            let entry_name = CString::new("main").unwrap();
            let mut spec_data = Vec::new();
            let mut spec_entries = Vec::new();
            for (i, (id, value)) in constants.iter().enumerate() {
                spec_entries.push(
                    vk::SpecializationMapEntry::default()
                        .constant_id(*id)
                        .offset((i * 4) as u32)
                        .size(4),
                );
                spec_data.extend_from_slice(&value.to_le_bytes());
            }
            let spec_info = vk::SpecializationInfo::default()
                .map_entries(&spec_entries)
                .data(&spec_data);
            let stage = vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::COMPUTE)
                .module(module)
                .name(&entry_name)
                .specialization_info(&spec_info);
            let pipeline_layout_info = vk::PipelineLayoutCreateInfo::default()
                .set_layouts(std::slice::from_ref(&set_layout));
            let layout =
                match unsafe { device.create_pipeline_layout(&pipeline_layout_info, None) } {
                    Ok(layout) => layout,
                    Err(e) => {
                        unsafe { device.destroy_shader_module(module, None) };
                        return Err(VulkanError::Vulkan(e));
                    }
                };
            let pipeline_info = vk::ComputePipelineCreateInfo::default()
                .stage(stage)
                .layout(layout);
            let pipelines = unsafe {
                device.create_compute_pipelines(
                    self.pipeline_cache,
                    std::slice::from_ref(&pipeline_info),
                    None,
                )
            };
            let pipeline = match pipelines {
                Ok(p) => p.into_iter().next().unwrap(),
                Err((_, e)) => {
                    unsafe {
                        device.destroy_pipeline_layout(layout, None);
                        device.destroy_shader_module(module, None);
                    }
                    return Err(VulkanError::Vulkan(e));
                }
            };
            Ok(CachedComputePipeline {
                module,
                pipeline,
                layout,
                set_layout,
            })
        };
        let bundle = match build(device) {
            Ok(bundle) => bundle,
            Err(e) => {
                unsafe { device.destroy_descriptor_set_layout(set_layout, None) };
                return Err(e);
            }
        };
        cache.insert(key, bundle);
        self.compute_pipelines_created
            .fetch_add(1, Ordering::Relaxed);
        drop(cache);
        self.note_pipelines_created();
        Ok(bundle)
    }

    /// Dispatch a SPIR-V compute module on lavapipe and return
    /// the output buffer as floats. `inputs` are the read-only
    /// buffers in binding order; the output is one more buffer
    /// at the next binding, with `output_len` elements. Every
    /// input must hold exactly `output_len` floats.
    ///
    /// The buffers are padded up to a multiple of the kernel
    /// workgroup size (64), so threads past the count write
    /// into padding instead of out of bounds. The output buffer
    /// is host-visible (coherent when the device offers it,
    /// otherwise non-coherent with written-range flush and
    /// invalidate), so the values are readable
    /// once the queue fence signals. lavapipe is a CPU Vulkan
    /// driver: this is a real compute pipeline on software.
    pub fn dispatch_compute(
        &self,
        compute_spv: &[u32],
        inputs: &[&[f32]],
        output_len: usize,
    ) -> Result<Vec<f32>, VulkanError> {
        self.dispatch_compute_inner(compute_spv, inputs, output_len, &[])
    }

    /// Dispatch a compute module with function constants
    /// applied as SPIR-V specialization constants: `constants`
    /// is (spec id, value) pairs, and the value overrides the
    /// module default for that spec id at pipeline creation.
    pub fn dispatch_compute_with_constants(
        &self,
        compute_spv: &[u32],
        inputs: &[&[f32]],
        output_len: usize,
        constants: &[(u32, f32)],
    ) -> Result<Vec<f32>, VulkanError> {
        self.dispatch_compute_inner(compute_spv, inputs, output_len, constants)
    }

    /// Dispatch a compute module with every kernel buffer
    /// uploaded at its binding: `buffers` in binding order,
    /// `output_index` the writable buffer read back, `count`
    /// the thread count. Buffers may be longer than `count`;
    /// allocations pad up to a workgroup multiple so padded
    /// threads stay in bounds.
    pub fn dispatch_compute_buffers(
        &self,
        compute_spv: &[u32],
        buffers: &[&[f32]],
        output_index: usize,
        count: usize,
    ) -> Result<Vec<f32>, VulkanError> {
        self.dispatch_compute_buffers_inner(compute_spv, buffers, output_index, count, &[])
    }

    fn dispatch_compute_inner(
        &self,
        compute_spv: &[u32],
        inputs: &[&[f32]],
        output_len: usize,
        constants: &[(u32, f32)],
    ) -> Result<Vec<f32>, VulkanError> {
        if output_len == 0 {
            return Err(VulkanError::LoadFailed(
                "compute dispatch needs at least one output element".to_string(),
            ));
        }
        for input in inputs {
            if input.len() != output_len {
                return Err(VulkanError::LoadFailed(format!(
                    "compute input has {} elements, expected {output_len}",
                    input.len()
                )));
            }
        }
        let zeros = vec![0.0f32; output_len];
        let mut buffers: Vec<&[f32]> = inputs.to_vec();
        buffers.push(&zeros);
        self.dispatch_compute_buffers_inner(
            compute_spv,
            &buffers,
            inputs.len(),
            output_len,
            constants,
        )
    }

    fn dispatch_compute_buffers_inner(
        &self,
        compute_spv: &[u32],
        inputs: &[&[f32]],
        output_index: usize,
        output_len: usize,
        constants: &[(u32, f32)],
    ) -> Result<Vec<f32>, VulkanError> {
        use crate::compute::COMPUTE_LOCAL_SIZE;
        // Floor gate: the kernel workgroup and any int64 use
        // must fit this driver, refused typed otherwise.
        self.check_draw_requirements(DrawRequirements {
            shader_int64: spirv_uses_int64(compute_spv),
            workgroup_invocations: COMPUTE_LOCAL_SIZE,
            ..DrawRequirements::BASE
        })?;
        if output_len == 0 {
            return Err(VulkanError::LoadFailed(
                "compute dispatch needs at least one output element".to_string(),
            ));
        }
        if output_index >= inputs.len() {
            return Err(VulkanError::LoadFailed(format!(
                "compute output index {output_index} out of range"
            )));
        }
        for input in inputs {
            if input.len() < output_len {
                return Err(VulkanError::LoadFailed(format!(
                    "compute buffer has {} elements, expected at least {output_len}",
                    input.len()
                )));
            }
        }
        let _guard = self.submit_lock.lock().unwrap_or_else(|e| e.into_inner());
        let device = &self.device;
        let local = COMPUTE_LOCAL_SIZE as usize;
        let padded = output_len.div_ceil(local) * local;
        let groups = (padded / local) as u32;
        let buffer_count = inputs.len();
        let mem_props = unsafe {
            self.instance
                .get_physical_device_memory_properties(self.physical)
        };

        // One host-visible storage buffer per binding, padded.
        let mut buffers = Vec::new();
        let mut memories = Vec::new();
        let mut alloc_sizes = Vec::new();
        let mut coherences = Vec::new();
        let capacities: Vec<usize> = inputs
            .iter()
            .map(|input| input.len().max(padded))
            .collect();
        for slot in 0..buffer_count {
            let size = (capacities[slot] * 4) as u64;
            let buffer_info = vk::BufferCreateInfo::default()
                .size(size)
                .usage(vk::BufferUsageFlags::STORAGE_BUFFER)
                .sharing_mode(vk::SharingMode::EXCLUSIVE);
            let buffer = unsafe { device.create_buffer(&buffer_info, None) }?;
            let req = unsafe { device.get_buffer_memory_requirements(buffer) };
            let (mem_type, coherent) =
                find_host_visible_memory_type(&mem_props, req.memory_type_bits)
                    .ok_or(VulkanError::NoMemoryType)?;
            let alloc = vk::MemoryAllocateInfo::default()
                .allocation_size(req.size)
                .memory_type_index(mem_type);
            let memory = unsafe { device.allocate_memory(&alloc, None) }?;
            unsafe { device.bind_buffer_memory(buffer, memory, 0) }?;
            buffers.push(buffer);
            memories.push(memory);
            alloc_sizes.push(req.size);
            coherences.push(coherent);
        }
        // Fill every buffer; capacity past the input length
        // stays zero for padded threads.
        for (slot, input) in inputs.iter().enumerate() {
            let bytes: Vec<u8> = input
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .chain(std::iter::repeat(0u8).take((capacities[slot] - input.len()) * 4))
                .collect();
            unsafe {
                let ptr = device.map_memory(
                    memories[slot],
                    0,
                    alloc_sizes[slot],
                    vk::MemoryMapFlags::empty(),
                )? as *mut u8;
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
                // Flush the CPU-written range the GPU reads.
                // The output slot is written by the kernel, not
                // read as input, so its zero fill needs no
                // flush.
                let flushed = if slot == output_index {
                    Ok(())
                } else {
                    self.flush_mapped_ranges(
                        memories[slot],
                        alloc_sizes[slot],
                        coherences[slot],
                        &[crate::coherence::ByteRange::new(0, bytes.len() as u64)],
                    )
                };
                device.unmap_memory(memories[slot]);
                flushed?;
            }
        }

        // The pipeline bundle (shader module, VkPipeline,
        // layouts) compiles on first dispatch for this
        // module + binding shape + function-constant set and
        // is reused after; only the descriptor pool/set and
        // buffers are per-dispatch, since the buffers differ.
        let bundle = self.cached_compute_pipeline(compute_spv, buffer_count, constants)?;
        let set_layout = bundle.set_layout;
        let pool_size = vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(buffer_count as u32);
        let pool_info = vk::DescriptorPoolCreateInfo::default()
            .max_sets(1)
            .pool_sizes(std::slice::from_ref(&pool_size));
        let pool = unsafe { device.create_descriptor_pool(&pool_info, None) }?;
        let alloc_info = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(pool)
            .set_layouts(std::slice::from_ref(&set_layout));
        let set = unsafe { device.allocate_descriptor_sets(&alloc_info) }?[0];
        let buffer_infos: Vec<vk::DescriptorBufferInfo> = buffers
            .iter()
            .enumerate()
            .map(|(i, b)| {
                vk::DescriptorBufferInfo::default()
                    .buffer(*b)
                    .offset(0)
                    .range((capacities[i] * 4) as u64)
            })
            .collect();
        let writes: Vec<vk::WriteDescriptorSet> = buffer_infos
            .iter()
            .enumerate()
            .map(|(i, info)| {
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(i as u32)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(std::slice::from_ref(info))
            })
            .collect();
        unsafe { device.update_descriptor_sets(&writes, &[]) };

        let pool_info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(self.queue_family)
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        let cmd_pool = unsafe { device.create_command_pool(&pool_info, None) }?;
        let cmd_alloc = vk::CommandBufferAllocateInfo::default()
            .command_pool(cmd_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        let cmd = unsafe { device.allocate_command_buffers(&cmd_alloc) }?[0];
        let begin_info = vk::CommandBufferBeginInfo::default();
        unsafe {
            device.begin_command_buffer(cmd, &begin_info)?;
            device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, bundle.pipeline);
            device.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::COMPUTE,
                bundle.layout,
                0,
                &[set],
                &[],
            );
            device.cmd_dispatch(cmd, groups, 1, 1);
            device.end_command_buffer(cmd)?;
        }
        let fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }?;
        let submit = vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&cmd));
        unsafe {
            device.queue_submit(self.queue, std::slice::from_ref(&submit), fence)?;
            device.wait_for_fences(std::slice::from_ref(&fence), true, u64::MAX)?;
        }
        let out_index = output_index;
        let out_bytes = (output_len * 4) as u64;
        let out = unsafe {
            let ptr = device.map_memory(
                memories[out_index],
                0,
                alloc_sizes[out_index],
                vk::MemoryMapFlags::empty(),
            )? as *const u8;
            // The kernel wrote the output range; invalidate
            // exactly that range. Input buffers are read-only
            // for the kernel and are never invalidated.
            let invalidated = self.invalidate_mapped_ranges(
                memories[out_index],
                alloc_sizes[out_index],
                coherences[out_index],
                &[crate::coherence::ByteRange::new(0, out_bytes)],
            );
            let bytes = match invalidated {
                Ok(()) => {
                    let mut bytes = vec![0u8; output_len * 4];
                    std::ptr::copy_nonoverlapping(ptr, bytes.as_mut_ptr(), output_len * 4);
                    Ok(bytes)
                }
                Err(e) => Err(e),
            };
            device.unmap_memory(memories[out_index]);
            bytes?
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect()
        };

        unsafe {
            device.destroy_fence(fence, None);
            device.free_command_buffers(cmd_pool, &[cmd]);
            device.destroy_command_pool(cmd_pool, None);
            // The pipeline bundle stays in the device cache
            // for the next dispatch; only per-dispatch
            // objects are destroyed here.
            device.destroy_descriptor_pool(pool, None);
            for (buffer, memory) in buffers.iter().zip(memories.iter()) {
                device.destroy_buffer(*buffer, None);
                device.free_memory(*memory, None);
            }
        }
        Ok(out)
    }
}

/// One guest-Metal draw, generalized: the framebuffer starts
/// from `initial_rgba`/`initial_depth` (load action) or the
/// clear values, draws `vertex_count` vertices (indices
/// already expanded by the caller) with the compiled MSL
/// SPIR-V, and reads back color and depth in Metal
/// orientation (row 0 at the top, matching the CPU
/// rasterizer).
pub struct VulkanScene<'a> {
    pub width: u32,
    pub height: u32,
    pub initial_rgba: &'a [u8],
    pub clear: Option<[f32; 4]>,
    pub initial_depth: &'a [f32],
    pub depth_clear: Option<f32>,
    pub depth_state: DepthState,
    pub blend: Option<BlendState>,
    /// Packed vertices: `pos_components` floats of position,
    /// then a float4 attribute when `has_attr`.
    pub vertex_bytes: &'a [u8],
    pub vertex_count: u32,
    pub pos_components: u32,
    pub has_attr: bool,
    pub vert_spv: &'a [u32],
    pub frag_spv: &'a [u32],
    pub push_constants: &'a [u8],
    /// Fragment texture (width, height, RGBA8), sampled with
    /// nearest filtering and clamp-to-edge.
    pub texture: Option<(u32, u32, &'a [u8])>,
}

/// Readback of a rendered scene.
pub struct VulkanSceneOutput {
    pub rgba: Vec<u8>,
    pub depth: Vec<f32>,
}

fn vk_blend_factor(code: u32) -> vk::BlendFactor {
    match code {
        0 => vk::BlendFactor::ZERO,
        2 => vk::BlendFactor::SRC_COLOR,
        3 => vk::BlendFactor::ONE_MINUS_SRC_COLOR,
        4 => vk::BlendFactor::SRC_ALPHA,
        5 => vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
        6 => vk::BlendFactor::DST_COLOR,
        7 => vk::BlendFactor::ONE_MINUS_DST_COLOR,
        8 => vk::BlendFactor::DST_ALPHA,
        9 => vk::BlendFactor::ONE_MINUS_DST_ALPHA,
        // Source1 factors: only reach pipeline creation
        // where dualSrcBlend is reported and enabled; the
        // per-pipeline gate refuses them elsewhere.
        15 => vk::BlendFactor::SRC1_COLOR,
        16 => vk::BlendFactor::ONE_MINUS_SRC1_COLOR,
        17 => vk::BlendFactor::SRC1_ALPHA,
        18 => vk::BlendFactor::ONE_MINUS_SRC1_ALPHA,
        _ => vk::BlendFactor::ONE,
    }
}

fn vk_compare_op(code: u32) -> vk::CompareOp {
    match code {
        0 => vk::CompareOp::NEVER,
        1 => vk::CompareOp::LESS,
        2 => vk::CompareOp::EQUAL,
        3 => vk::CompareOp::LESS_OR_EQUAL,
        4 => vk::CompareOp::GREATER,
        5 => vk::CompareOp::NOT_EQUAL,
        6 => vk::CompareOp::GREATER_OR_EQUAL,
        _ => vk::CompareOp::ALWAYS,
    }
}

struct HostBuffer {
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    /// Allocation size in bytes (the memory requirements
    /// size, which bounds flush and invalidate ranges).
    alloc_size: u64,
    /// Whether the allocation's memory type is
    /// host-coherent. Non-coherent allocations flush
    /// CPU-written ranges and invalidate GPU-written ranges;
    /// coherent ones make no sync calls.
    coherent: bool,
}

impl VulkanSoftwareDevice {
    fn host_buffer(
        &self,
        size: u64,
        usage: vk::BufferUsageFlags,
    ) -> Result<HostBuffer, VulkanError> {
        let device = &self.device;
        let mem_props = unsafe {
            self.instance
                .get_physical_device_memory_properties(self.physical)
        };
        let info = vk::BufferCreateInfo::default()
            .size(size.max(4))
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let buffer = unsafe { device.create_buffer(&info, None) }?;
        let req = unsafe { device.get_buffer_memory_requirements(buffer) };
        let (mem_type, coherent) =
            find_host_visible_memory_type(&mem_props, req.memory_type_bits)
                .ok_or(VulkanError::NoMemoryType)?;
        let alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(req.size)
            .memory_type_index(mem_type);
        let memory = unsafe { device.allocate_memory(&alloc, None) }?;
        unsafe { device.bind_buffer_memory(buffer, memory, 0) }?;
        Ok(HostBuffer {
            buffer,
            memory,
            alloc_size: req.size,
            coherent,
        })
    }

    fn write_host_buffer(&self, hb: &HostBuffer, bytes: &[u8]) -> Result<(), VulkanError> {
        self.write_host_buffer_at(hb, 0, bytes)
    }

    /// CPU-write `bytes` at `offset`, flushing exactly that
    /// range on non-coherent memory so the GPU reads the new
    /// bytes. Coherent memory flushes nothing.
    fn write_host_buffer_at(
        &self,
        hb: &HostBuffer,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), VulkanError> {
        unsafe {
            let ptr = self.device.map_memory(
                hb.memory,
                0,
                hb.alloc_size,
                vk::MemoryMapFlags::empty(),
            )? as *mut u8;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.add(offset as usize), bytes.len());
            let flushed = self.flush_mapped_ranges(
                hb.memory,
                hb.alloc_size,
                hb.coherent,
                &[crate::coherence::ByteRange::new(
                    offset,
                    bytes.len() as u64,
                )],
            );
            self.device.unmap_memory(hb.memory);
            flushed?;
        }
        Ok(())
    }

    /// CPU-read `len` bytes of a GPU-written buffer,
    /// invalidating exactly the read range on non-coherent
    /// memory first. Callers read only ranges the GPU wrote
    /// (readback staging), so nothing read-only is ever
    /// invalidated through here.
    fn read_host_buffer(&self, hb: &HostBuffer, len: usize) -> Result<Vec<u8>, VulkanError> {
        self.read_host_buffer_range(hb, 0, len)
    }

    /// CPU-read the GPU-written range at `offset`,
    /// invalidating only that range. Ranges the GPU did not
    /// write are never invalidated.
    fn read_host_buffer_range(
        &self,
        hb: &HostBuffer,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>, VulkanError> {
        unsafe {
            let ptr = self.device.map_memory(
                hb.memory,
                0,
                hb.alloc_size,
                vk::MemoryMapFlags::empty(),
            )? as *const u8;
            let invalidated = self.invalidate_mapped_ranges(
                hb.memory,
                hb.alloc_size,
                hb.coherent,
                &[crate::coherence::ByteRange::new(offset, len as u64)],
            );
            let out = match invalidated {
                Ok(()) => {
                    let mut out = vec![0u8; len];
                    std::ptr::copy_nonoverlapping(
                        ptr.add(offset as usize),
                        out.as_mut_ptr(),
                        len,
                    );
                    Ok(out)
                }
                Err(e) => Err(e),
            };
            self.device.unmap_memory(hb.memory);
            out
        }
    }

    fn device_image(
        &self,
        width: u32,
        height: u32,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
    ) -> Result<(vk::Image, vk::DeviceMemory), VulkanError> {
        let device = &self.device;
        let mem_props = unsafe {
            self.instance
                .get_physical_device_memory_properties(self.physical)
        };
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let image = unsafe { device.create_image(&info, None) }?;
        let req = unsafe { device.get_image_memory_requirements(image) };
        let mem_type = find_memory_type(
            &mem_props,
            req.memory_type_bits,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        )
        .ok_or(VulkanError::NoMemoryType)?;
        let alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(req.size)
            .memory_type_index(mem_type);
        let memory = unsafe { device.allocate_memory(&alloc, None) }?;
        unsafe { device.bind_image_memory(image, memory, 0) }?;
        Ok((image, memory))
    }

    fn image_view(
        &self,
        image: vk::Image,
        format: vk::Format,
        aspect: vk::ImageAspectFlags,
    ) -> Result<vk::ImageView, VulkanError> {
        let info = vk::ImageViewCreateInfo::default()
            .image(image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(format)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(aspect)
                    .level_count(1)
                    .layer_count(1),
            );
        Ok(unsafe { self.device.create_image_view(&info, None) }?)
    }

    /// Render one generalized scene (see `VulkanScene`) and
    /// read back color and depth. Vulkan clip space is y-down
    /// where Metal's is y-up, so the readback rows are flipped
    /// to match the CPU rasterizer's orientation exactly.
    pub fn render_scene(&self, scene: &VulkanScene) -> Result<VulkanSceneOutput, VulkanError> {
        if !scene.push_constants.is_empty() && scene.push_constants.len() % 4 != 0 {
            return Err(VulkanError::LoadFailed(
                "push constants must be a multiple of 4 bytes".to_string(),
            ));
        }
        // Floor gate: the scene framebuffer is single-layer;
        // its shaders may still use a feature this driver
        // lacks, which refuses typed.
        self.check_draw_requirements(shader_requirements(scene.vert_spv, scene.frag_spv))?;
        let (width, height) = (scene.width.max(1), scene.height.max(1));
        let pixel_count = (width as usize) * (height as usize);
        if scene.initial_rgba.len() != pixel_count * 4
            || scene.initial_depth.len() != pixel_count
        {
            return Err(VulkanError::LoadFailed(
                "scene framebuffer sizes do not match dimensions".to_string(),
            ));
        }
        // Depth format: the best the device supports (see
        // select_depth_format). With none, the scene falls
        // back to the CPU rasterizer for this draw.
        // Per-pipeline optional-feature gate, as in
        // render_with_spirv: the scene pipeline uses one
        // viewport, no tessellation or geometry stage, and
        // samples its texture in-bounds with clamp-to-edge,
        // so only shader-declared needs (clip distance,
        // point-size capabilities, vertex storage writes)
        // can refuse it. A Source1 blend factor needs
        // dualSrcBlend the same way: refused per pipeline
        // on Mali-G720/Immortalis-G925, which report it
        // absent, instead of gating the device.
        let blend_factor_codes: [u32; 4] = match scene.blend {
            Some(b) => [b.src_rgb, b.dst_rgb, b.src_alpha, b.dst_alpha],
            None => [1, 0, 1, 0],
        };
        self.check_pipeline_requirements(
            scene.vert_spv,
            scene.frag_spv,
            1,
            &blend_factor_codes,
        )?;
        let depth_format = self.capability.depth_format.ok_or_else(|| {
            VulkanError::LoadFailed(
                "no Vulkan depth attachment format supported".to_string(),
            )
        })?;
        let vk_depth_format = depth_format.vk_format();
        let _guard = self.submit_lock.lock().unwrap_or_else(|e| e.into_inner());
        let device = &self.device;
        let color_format = vk::Format::R8G8B8A8_UNORM;

        // --- Images -------------------------------------------------
        let (color_image, color_mem) = self.device_image(
            width,
            height,
            color_format,
            vk::ImageUsageFlags::COLOR_ATTACHMENT
                | vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::TRANSFER_DST,
        )?;
        let color_view = self.image_view(color_image, color_format, vk::ImageAspectFlags::COLOR)?;
        let (depth_image, depth_mem) = self.device_image(
            width,
            height,
            vk_depth_format,
            vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT
                | vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::TRANSFER_DST,
        )?;
        let depth_view =
            self.image_view(depth_image, vk_depth_format, vk::ImageAspectFlags::DEPTH)?;

        // Sampled texture, when bound.
        let mut tex_resources: Option<(
            vk::Image,
            vk::DeviceMemory,
            vk::ImageView,
            vk::Sampler,
            vk::DescriptorSetLayout,
            vk::DescriptorPool,
            vk::DescriptorSet,
        )> = None;
        if let Some((tw, th, _)) = scene.texture {
            let (img, mem) = self.device_image(
                tw.max(1),
                th.max(1),
                color_format,
                vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            )?;
            let view = self.image_view(img, color_format, vk::ImageAspectFlags::COLOR)?;
            let sampler_info = vk::SamplerCreateInfo::default()
                .mag_filter(vk::Filter::NEAREST)
                .min_filter(vk::Filter::NEAREST)
                .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE);
            let sampler = unsafe { device.create_sampler(&sampler_info, None) }?;
            let binding = vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT);
            let set_layout = unsafe {
                device.create_descriptor_set_layout(
                    &vk::DescriptorSetLayoutCreateInfo::default()
                        .bindings(std::slice::from_ref(&binding)),
                    None,
                )
            }?;
            let pool_size = vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(1);
            let pool = unsafe {
                device.create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .max_sets(1)
                        .pool_sizes(std::slice::from_ref(&pool_size)),
                    None,
                )
            }?;
            let set = unsafe {
                device.allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(pool)
                        .set_layouts(std::slice::from_ref(&set_layout)),
                )
            }?[0];
            let image_info = vk::DescriptorImageInfo::default()
                .sampler(sampler)
                .image_view(view)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
            let write = vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .image_info(std::slice::from_ref(&image_info));
            unsafe { device.update_descriptor_sets(std::slice::from_ref(&write), &[]) };
            tex_resources = Some((img, mem, view, sampler, set_layout, pool, set));
        }

        // --- Render pass ---------------------------------------------
        let color_load = if scene.clear.is_some() {
            vk::AttachmentLoadOp::CLEAR
        } else {
            vk::AttachmentLoadOp::LOAD
        };
        let depth_load = if scene.depth_clear.is_some() {
            vk::AttachmentLoadOp::CLEAR
        } else {
            vk::AttachmentLoadOp::LOAD
        };
        let color_attachment = vk::AttachmentDescription::default()
            .format(color_format)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(color_load)
            .store_op(vk::AttachmentStoreOp::STORE)
            .initial_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .final_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL);
        let depth_attachment = vk::AttachmentDescription::default()
            .format(vk_depth_format)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(depth_load)
            .store_op(vk::AttachmentStoreOp::STORE)
            .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
            .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
            .initial_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL)
            .final_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL);
        let attachments = [color_attachment, depth_attachment];
        let color_ref = vk::AttachmentReference::default()
            .attachment(0)
            .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
        let depth_ref = vk::AttachmentReference::default()
            .attachment(1)
            .layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL);
        let subpass = vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(std::slice::from_ref(&color_ref))
            .depth_stencil_attachment(&depth_ref);
        let dependencies = [
            vk::SubpassDependency::default()
                .src_subpass(vk::SUBPASS_EXTERNAL)
                .dst_subpass(0)
                .src_stage_mask(
                    vk::PipelineStageFlags::TRANSFER
                        | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                        | vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS,
                )
                .dst_stage_mask(
                    vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                        | vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS,
                )
                .src_access_mask(
                    vk::AccessFlags::TRANSFER_WRITE
                        | vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                        | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                )
                .dst_access_mask(
                    vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                        | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                ),
            vk::SubpassDependency::default()
                .src_subpass(0)
                .dst_subpass(vk::SUBPASS_EXTERNAL)
                .src_stage_mask(
                    vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                        | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS,
                )
                .dst_stage_mask(vk::PipelineStageFlags::TRANSFER)
                .src_access_mask(
                    vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                        | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                )
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ),
        ];
        let render_pass = unsafe {
            device.create_render_pass(
                &vk::RenderPassCreateInfo::default()
                    .attachments(&attachments)
                    .subpasses(std::slice::from_ref(&subpass))
                    .dependencies(&dependencies),
                None,
            )
        }?;
        let fb_views = [color_view, depth_view];
        let framebuffer = unsafe {
            device.create_framebuffer(
                &vk::FramebufferCreateInfo::default()
                    .render_pass(render_pass)
                    .attachments(&fb_views)
                    .width(width)
                    .height(height)
                    .layers(1),
                None,
            )
        }?;

        // --- Pipeline -------------------------------------------------
        let vert_module = unsafe {
            device.create_shader_module(
                &vk::ShaderModuleCreateInfo::default().code(scene.vert_spv),
                None,
            )
        }?;
        let frag_module = unsafe {
            device.create_shader_module(
                &vk::ShaderModuleCreateInfo::default().code(scene.frag_spv),
                None,
            )
        }?;
        let entry_name = CString::new("main").unwrap();
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(vert_module)
                .name(&entry_name),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(frag_module)
                .name(&entry_name),
        ];
        let stride = (scene.pos_components + if scene.has_attr { 4 } else { 0 }) * 4;
        let binding = vk::VertexInputBindingDescription::default()
            .binding(0)
            .stride(stride)
            .input_rate(vk::VertexInputRate::VERTEX);
        let pos_format = match scene.pos_components {
            3 => vk::Format::R32G32B32_SFLOAT,
            4 => vk::Format::R32G32B32A32_SFLOAT,
            _ => vk::Format::R32G32_SFLOAT,
        };
        let mut attributes = vec![vk::VertexInputAttributeDescription::default()
            .location(0)
            .binding(0)
            .format(pos_format)
            .offset(0)];
        if scene.has_attr {
            attributes.push(
                vk::VertexInputAttributeDescription::default()
                    .location(1)
                    .binding(0)
                    .format(vk::Format::R32G32B32A32_SFLOAT)
                    .offset(scene.pos_components * 4),
            );
        }
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(std::slice::from_ref(&binding))
            .vertex_attribute_descriptions(&attributes);
        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::Viewport::default()
            .width(width as f32)
            .height(height as f32)
            .max_depth(1.0);
        let scissor = vk::Rect2D::default().extent(vk::Extent2D { width, height });
        let viewport_state = vk::PipelineViewportStateCreateInfo::default()
            .viewports(std::slice::from_ref(&viewport))
            .scissors(std::slice::from_ref(&scissor));
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(scene.depth_state.write)
            .depth_compare_op(vk_compare_op(scene.depth_state.compare));
        let blend_attachment = match scene.blend {
            Some(b) => vk::PipelineColorBlendAttachmentState::default()
                .blend_enable(true)
                .src_color_blend_factor(vk_blend_factor(b.src_rgb))
                .dst_color_blend_factor(vk_blend_factor(b.dst_rgb))
                .color_blend_op(vk::BlendOp::ADD)
                .src_alpha_blend_factor(vk_blend_factor(b.src_alpha))
                .dst_alpha_blend_factor(vk_blend_factor(b.dst_alpha))
                .alpha_blend_op(vk::BlendOp::ADD)
                .color_write_mask(vk::ColorComponentFlags::RGBA),
            None => vk::PipelineColorBlendAttachmentState::default()
                .color_write_mask(vk::ColorComponentFlags::RGBA),
        };
        let blend = vk::PipelineColorBlendStateCreateInfo::default()
            .attachments(std::slice::from_ref(&blend_attachment));
        let push_range = vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
            .offset(0)
            .size(scene.push_constants.len() as u32);
        let mut layout_info = vk::PipelineLayoutCreateInfo::default();
        if !scene.push_constants.is_empty() {
            layout_info = layout_info.push_constant_ranges(std::slice::from_ref(&push_range));
        }
        if let Some((_, _, _, _, set_layout, _, _)) = &tex_resources {
            layout_info = layout_info.set_layouts(std::slice::from_ref(set_layout));
        }
        let pipeline_layout = unsafe { device.create_pipeline_layout(&layout_info, None) }?;
        let pipeline_info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&input_assembly)
            .viewport_state(&viewport_state)
            .rasterization_state(&raster)
            .multisample_state(&multisample)
            .depth_stencil_state(&depth_stencil)
            .color_blend_state(&blend)
            .layout(pipeline_layout)
            .render_pass(render_pass)
            .subpass(0);
        let pipelines = unsafe {
            device.create_graphics_pipelines(
                self.pipeline_cache,
                std::slice::from_ref(&pipeline_info),
                None,
            )
        };
        let pipeline = match pipelines {
            Ok(p) => p.into_iter().next().unwrap(),
            Err((_, e)) => return Err(VulkanError::Vulkan(e)),
        };
        self.note_pipelines_created();

        // --- Buffers --------------------------------------------------
        let vertex_buffer = self.host_buffer(
            scene.vertex_bytes.len() as u64,
            vk::BufferUsageFlags::VERTEX_BUFFER,
        )?;
        if !scene.vertex_bytes.is_empty() {
            self.write_host_buffer(&vertex_buffer, scene.vertex_bytes)?;
        }
        let color_staging = self.host_buffer(
            (pixel_count * 4) as u64,
            vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST,
        )?;
        if scene.clear.is_none() {
            // Upload in Vulkan row order (flipped), matching
            // the readback flip, so loaded contents keep
            // their Metal orientation.
            let row = (width as usize) * 4;
            let mut flipped = vec![0u8; scene.initial_rgba.len()];
            for y in 0..height as usize {
                let src = y * row;
                let dst = (height as usize - 1 - y) * row;
                flipped[dst..dst + row].copy_from_slice(&scene.initial_rgba[src..src + row]);
            }
            self.write_host_buffer(&color_staging, &flipped)?;
        }
        let depth_staging = self.host_buffer(
            (pixel_count * depth_format.bytes_per_texel()) as u64,
            vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST,
        )?;
        if scene.depth_clear.is_none() {
            // Flip rows into Vulkan orientation, then encode
            // for the selected depth format.
            let mut flipped = vec![0.0f32; pixel_count];
            for y in 0..height as usize {
                for x in 0..width as usize {
                    let src = y * width as usize + x;
                    let dst = (height as usize - 1 - y) * width as usize + x;
                    flipped[dst] = scene.initial_depth[src];
                }
            }
            self.write_host_buffer(&depth_staging, &encode_depth(depth_format, &flipped))?;
        }
        let tex_staging = match scene.texture {
            Some((_, _, rgba)) => {
                let hb = self.host_buffer(
                    rgba.len() as u64,
                    vk::BufferUsageFlags::TRANSFER_SRC,
                )?;
                self.write_host_buffer(&hb, rgba)?;
                Some(hb)
            }
            None => None,
        };

        // --- Command buffer -------------------------------------------
        let pool = unsafe {
            device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(self.queue_family)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )
        }?;
        let cmd = unsafe {
            device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(1),
            )
        }?[0];
        let extent = vk::Extent3D {
            width,
            height,
            depth: 1,
        };
        let color_range = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1);
        let depth_range = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::DEPTH)
            .level_count(1)
            .layer_count(1);
        let barrier = |image: vk::Image,
                       range: vk::ImageSubresourceRange,
                       old: vk::ImageLayout,
                       new: vk::ImageLayout,
                       src_access: vk::AccessFlags,
                       dst_access: vk::AccessFlags| {
            vk::ImageMemoryBarrier::default()
                .image(image)
                .subresource_range(range)
                .old_layout(old)
                .new_layout(new)
                .src_access_mask(src_access)
                .dst_access_mask(dst_access)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        };
        unsafe {
            device.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())?;
            // Uploads: color and depth initial contents.
            let mut pre_barriers = Vec::new();
            if scene.clear.is_none() {
                pre_barriers.push(barrier(
                    color_image,
                    color_range,
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::AccessFlags::empty(),
                    vk::AccessFlags::TRANSFER_WRITE,
                ));
            } else {
                pre_barriers.push(barrier(
                    color_image,
                    color_range,
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                    vk::AccessFlags::empty(),
                    vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                ));
            }
            if scene.depth_clear.is_none() {
                pre_barriers.push(barrier(
                    depth_image,
                    depth_range,
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::AccessFlags::empty(),
                    vk::AccessFlags::TRANSFER_WRITE,
                ));
            } else {
                pre_barriers.push(barrier(
                    depth_image,
                    depth_range,
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                    vk::AccessFlags::empty(),
                    vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                ));
            }
            if let Some((img, _, _, _, _, _, _)) = &tex_resources {
                pre_barriers.push(barrier(
                    *img,
                    color_range,
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::AccessFlags::empty(),
                    vk::AccessFlags::TRANSFER_WRITE,
                ));
            }
            device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::TRANSFER
                    | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                    | vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &pre_barriers,
            );
            if scene.clear.is_none() {
                let region = vk::BufferImageCopy::default()
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(vk::ImageAspectFlags::COLOR)
                            .layer_count(1),
                    )
                    .image_extent(extent);
                device.cmd_copy_buffer_to_image(
                    cmd,
                    color_staging.buffer,
                    color_image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    std::slice::from_ref(&region),
                );
            }
            if scene.depth_clear.is_none() {
                let region = vk::BufferImageCopy::default()
                    .buffer_row_length(width)
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(vk::ImageAspectFlags::DEPTH)
                            .layer_count(1),
                    )
                    .image_extent(extent);
                device.cmd_copy_buffer_to_image(
                    cmd,
                    depth_staging.buffer,
                    depth_image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    std::slice::from_ref(&region),
                );
            }
            if let (Some((img, _, _, _, _, _, _)), Some(staging), Some((tw, th, _))) =
                (&tex_resources, &tex_staging, scene.texture)
            {
                let region = vk::BufferImageCopy::default()
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(vk::ImageAspectFlags::COLOR)
                            .layer_count(1),
                    )
                    .image_extent(vk::Extent3D {
                        width: tw.max(1),
                        height: th.max(1),
                        depth: 1,
                    });
                device.cmd_copy_buffer_to_image(
                    cmd,
                    staging.buffer,
                    *img,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    std::slice::from_ref(&region),
                );
            }
            let mut post_barriers = Vec::new();
            if scene.clear.is_none() {
                post_barriers.push(barrier(
                    color_image,
                    color_range,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                    vk::AccessFlags::TRANSFER_WRITE,
                    vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                ));
            }
            if scene.depth_clear.is_none() {
                post_barriers.push(barrier(
                    depth_image,
                    depth_range,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                    vk::AccessFlags::TRANSFER_WRITE,
                    vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                ));
            }
            if let Some((img, _, _, _, _, _, _)) = &tex_resources {
                post_barriers.push(barrier(
                    *img,
                    color_range,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    vk::AccessFlags::TRANSFER_WRITE,
                    vk::AccessFlags::SHADER_READ,
                ));
            }
            if !post_barriers.is_empty() {
                device.cmd_pipeline_barrier(
                    cmd,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                        | vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
                        | vk::PipelineStageFlags::FRAGMENT_SHADER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &post_barriers,
                );
            }
            let clear_values = [
                vk::ClearValue {
                    color: vk::ClearColorValue {
                        float32: scene.clear.unwrap_or([0.0, 0.0, 0.0, 0.0]),
                    },
                },
                vk::ClearValue {
                    depth_stencil: vk::ClearDepthStencilValue {
                        depth: scene.depth_clear.unwrap_or(1.0),
                        stencil: 0,
                    },
                },
            ];
            self.note_render_pass_begin();
            device.cmd_begin_render_pass(
                cmd,
                &vk::RenderPassBeginInfo::default()
                    .render_pass(render_pass)
                    .framebuffer(framebuffer)
                    .render_area(vk::Rect2D::default().extent(vk::Extent2D { width, height }))
                    .clear_values(&clear_values),
                vk::SubpassContents::INLINE,
            );
            device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
            if !scene.push_constants.is_empty() {
                device.cmd_push_constants(
                    cmd,
                    pipeline_layout,
                    vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                    0,
                    scene.push_constants,
                );
            }
            if let Some((_, _, _, _, _, _, set)) = &tex_resources {
                device.cmd_bind_descriptor_sets(
                    cmd,
                    vk::PipelineBindPoint::GRAPHICS,
                    pipeline_layout,
                    0,
                    std::slice::from_ref(set),
                    &[],
                );
            }
            if scene.vertex_count > 0 {
                device.cmd_bind_vertex_buffers(cmd, 0, &[vertex_buffer.buffer], &[0]);
                device.cmd_draw(cmd, scene.vertex_count, 1, 0, 0);
            }
            device.cmd_end_render_pass(cmd);
            let color_region = vk::BufferImageCopy::default()
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .layer_count(1),
                )
                .image_extent(extent);
            device.cmd_copy_image_to_buffer(
                cmd,
                color_image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                color_staging.buffer,
                std::slice::from_ref(&color_region),
            );
            let depth_region = vk::BufferImageCopy::default()
                .buffer_row_length(width)
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(vk::ImageAspectFlags::DEPTH)
                        .layer_count(1),
                )
                .image_extent(extent);
            device.cmd_copy_image_to_buffer(
                cmd,
                depth_image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                depth_staging.buffer,
                std::slice::from_ref(&depth_region),
            );
            device.end_command_buffer(cmd)?;
        }
        let fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }?;
        unsafe {
            device.queue_submit(
                self.queue,
                std::slice::from_ref(
                    &vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&cmd)),
                ),
                fence,
            )?;
            device.wait_for_fences(std::slice::from_ref(&fence), true, u64::MAX)?;
        }
        let raw_rgba = self.read_host_buffer(&color_staging, pixel_count * 4)?;
        let raw_depth =
            self.read_host_buffer(&depth_staging, pixel_count * depth_format.bytes_per_texel())?;

        unsafe {
            device.destroy_fence(fence, None);
            device.free_command_buffers(pool, &[cmd]);
            device.destroy_command_pool(pool, None);
            device.destroy_pipeline(pipeline, None);
            device.destroy_pipeline_layout(pipeline_layout, None);
            device.destroy_shader_module(vert_module, None);
            device.destroy_shader_module(frag_module, None);
            device.destroy_framebuffer(framebuffer, None);
            device.destroy_render_pass(render_pass, None);
            device.destroy_image_view(color_view, None);
            device.destroy_image(color_image, None);
            device.free_memory(color_mem, None);
            device.destroy_image_view(depth_view, None);
            device.destroy_image(depth_image, None);
            device.free_memory(depth_mem, None);
            for hb in [&vertex_buffer, &color_staging, &depth_staging] {
                device.destroy_buffer(hb.buffer, None);
                device.free_memory(hb.memory, None);
            }
            if let Some(hb) = &tex_staging {
                device.destroy_buffer(hb.buffer, None);
                device.free_memory(hb.memory, None);
            }
            if let Some((img, mem, view, sampler, set_layout, pool, _)) = tex_resources {
                device.destroy_descriptor_pool(pool, None);
                device.destroy_descriptor_set_layout(set_layout, None);
                device.destroy_sampler(sampler, None);
                device.destroy_image_view(view, None);
                device.destroy_image(img, None);
                device.free_memory(mem, None);
            }
        }

        // Flip rows into Metal orientation.
        let row = (width as usize) * 4;
        let mut rgba = vec![0u8; raw_rgba.len()];
        for y in 0..height as usize {
            let src = y * row;
            let dst = (height as usize - 1 - y) * row;
            rgba[dst..dst + row].copy_from_slice(&raw_rgba[src..src + row]);
        }
        let decoded = decode_depth(depth_format, &raw_depth, pixel_count);
        let mut depth = vec![0.0f32; pixel_count];
        for y in 0..height as usize {
            for x in 0..width as usize {
                depth[(height as usize - 1 - y) * width as usize + x] =
                    decoded[y * width as usize + x];
            }
        }
        Ok(VulkanSceneOutput { rgba, depth })
    }
}

/// One draw in a framebuffer-fetch scene. Vertex packing
/// matches `VulkanScene`: `pos_components` floats of
/// position, then a float4 attribute when `has_attr`.
pub struct FetchDraw<'a> {
    pub vert_spv: &'a [u32],
    pub frag_spv: &'a [u32],
    pub vertex_bytes: &'a [u8],
    pub vertex_count: u32,
    pub pos_components: u32,
    pub has_attr: bool,
    pub push_constants: &'a [u8],
    /// The fragment shader fetches color attachment 0.
    /// Under the shadow plan it reads the shadow at
    /// set 0, binding `FETCH_BINDING`, refreshed before
    /// this draw whenever an earlier draw wrote the
    /// attachment; under the tile-image plan it reads
    /// the attachment in place and no shadow work
    /// happens. The supplied fragment SPIR-V must
    /// match the plan the device caps select.
    pub fetches_attachment: bool,
    /// Scissor in Metal orientation (x, y from top, w,
    /// h); `None` draws the full target.
    pub scissor: Option<(u32, u32, u32, u32)>,
}

/// A multi-draw scene over one color attachment, with
/// framebuffer fetch served by the tile-image path
/// where the device caps allow it and from the
/// attachment shadow otherwise.
/// The attachment starts from `initial_rgba_f32` (RGBA
/// f32, row 0 at the top) or `clear`, draws run in
/// order, and the result reads back in `format`.
pub struct FetchScene<'a> {
    pub width: u32,
    pub height: u32,
    pub format: FetchTargetFormat,
    pub initial_rgba_f32: &'a [f32],
    pub clear: Option<[f32; 4]>,
    pub draws: &'a [FetchDraw<'a>],
    /// The guest request is a split fetch: refused typed
    /// when any draw fetches (split fetches stay in
    /// place; see `framebuffer_fetch::plan_fetch`).
    pub split_fetch: bool,
    /// Planes in the color attachment. Tile-image
    /// reads are single-plane; a multi-plane scene is
    /// refused typed when any draw fetches.
    pub attachment_planes: u32,
}

/// Readback of a fetch scene.
#[derive(Debug)]
pub struct FetchSceneOutput {
    /// Encoded texels in the scene format, row 0 at the
    /// top.
    pub encoded: Vec<u8>,
    /// The same pixels decoded to RGBA f32.
    pub rgba_f32: Vec<f32>,
    /// Shadow refreshes performed (one per fetching draw
    /// that followed a write).
    pub shadow_refreshes: u32,
    /// Refresh barriers the read gate emitted vs skipped
    /// (skips happen only under rasterization-order
    /// access, after the first read).
    pub barriers_emitted: u32,
    pub barriers_skipped: u32,
    /// The plan that served the scene's fetches.
    pub plan: FetchPlan,
    /// Fetching draws served by tile-image reads (the
    /// plan is `TileImage`); zero under the shadow
    /// plan, where `shadow_refreshes` counts instead.
    pub tile_image_reads: u32,
    /// Precision notes recorded for the served plan:
    /// the shadow path records
    /// `UnorderedFetchWithinDraw`; tile-image reads
    /// record none.
    pub precision_notes: Vec<PrecisionNote>,
}

impl VulkanSoftwareDevice {
    /// Render a fetch scene: draws run in order over
    /// one color attachment. Under the tile-image plan
    /// a fetching draw reads the attachment in place
    /// in the same pass segment: no copy, no barrier,
    /// coherent in rasterization order, so it sees
    /// earlier fragments of its own draw as well as
    /// earlier draws. Under the shadow plan, before a
    /// fetching draw whose shadow is stale, the
    /// attachment copies into the sampled shadow and
    /// the draw fetches the shadow, so it sees every
    /// earlier draw's writes. Refusals are typed
    /// (`FetchError`): a target that cannot be sampled
    /// (shadow plan), a split fetch, or a multi-plane
    /// attachment never renders with substituted data.
    pub fn render_fetch_scene(&self, scene: &FetchScene) -> Result<FetchSceneOutput, FetchError> {
        let (width, height) = (scene.width.max(1), scene.height.max(1));
        let pixel_count = (width as usize) * (height as usize);
        if scene.initial_rgba_f32.len() != pixel_count * 4 {
            return Err(FetchError::InvalidScene(
                "initial framebuffer size does not match dimensions".to_string(),
            ));
        }
        for draw in scene.draws {
            if !draw.push_constants.is_empty() && draw.push_constants.len() % 4 != 0 {
                return Err(FetchError::InvalidScene(
                    "push constants must be a multiple of 4 bytes".to_string(),
                ));
            }
            let stride = (draw.pos_components + if draw.has_attr { 4 } else { 0 }) * 4;
            if draw.vertex_bytes.len() < (draw.vertex_count as usize) * (stride as usize) {
                return Err(FetchError::InvalidScene(
                    "vertex bytes shorter than vertex count".to_string(),
                ));
            }
        }
        let any_fetch = scene.draws.iter().any(|d| d.fetches_attachment);
        let plan = if any_fetch {
            plan_fetch(&FetchRequest {
                attachment: 0,
                depth_stencil: false,
                split: scene.split_fetch,
                target_can_be_sampled: self.capability.fetch.format_sampled(scene.format),
                format: scene.format,
                planes: scene.attachment_planes,
                tile: self.capability.fetch.tile_caps(),
                ordinary_texture_read: false,
            })?
        } else {
            FetchPlan::NoFetch
        };
        let tile_plan = plan == FetchPlan::TileImage;
        let shadow_plan = plan == FetchPlan::Shadow;
        let vk_err = |e: VulkanError| FetchError::Vulkan(e.to_string());
        let _guard = self.submit_lock.lock().unwrap_or_else(|e| e.into_inner());
        let device = &self.device;
        let format = fetch_vk_format(scene.format);
        let bpp = scene.format.bytes_per_texel();
        let extent = vk::Extent3D {
            width,
            height,
            depth: 1,
        };
        let color_range = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1);
        let barrier = |image: vk::Image,
                       old: vk::ImageLayout,
                       new: vk::ImageLayout,
                       src_access: vk::AccessFlags,
                       dst_access: vk::AccessFlags| {
            vk::ImageMemoryBarrier::default()
                .image(image)
                .subresource_range(color_range)
                .old_layout(old)
                .new_layout(new)
                .src_access_mask(src_access)
                .dst_access_mask(dst_access)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        };

        // --- Images -------------------------------------------------
        let (color_image, color_mem) = self
            .device_image(
                width,
                height,
                format,
                vk::ImageUsageFlags::COLOR_ATTACHMENT
                    | vk::ImageUsageFlags::TRANSFER_SRC
                    | vk::ImageUsageFlags::TRANSFER_DST,
            )
            .map_err(vk_err)?;
        let color_view = self
            .image_view(color_image, format, vk::ImageAspectFlags::COLOR)
            .map_err(vk_err)?;
        // Shadow resources exist only under the shadow
        // plan. The tile-image plan reads the attachment
        // in place: no shadow image, no descriptor.
        let (shadow_image, shadow_mem) = if shadow_plan {
            self.device_image(
                width,
                height,
                format,
                vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            )
            .map_err(vk_err)?
        } else {
            (vk::Image::null(), vk::DeviceMemory::null())
        };
        let shadow_view = if shadow_plan {
            self.image_view(shadow_image, format, vk::ImageAspectFlags::COLOR)
                .map_err(vk_err)?
        } else {
            vk::ImageView::null()
        };

        // Shadow descriptor: sampled image at FETCH_BINDING.
        let fetch_binding = vk::DescriptorSetLayoutBinding::default()
            .binding(FETCH_BINDING)
            .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT);
        let set_layout = unsafe {
            device.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default()
                    .bindings(std::slice::from_ref(&fetch_binding)),
                None,
            )
        }
        .map_err(|e| FetchError::Vulkan(format!("{e:?}")))?;
        let pool_size = vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::SAMPLED_IMAGE)
            .descriptor_count(1);
        let desc_pool = unsafe {
            device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(std::slice::from_ref(&pool_size)),
                None,
            )
        }
        .map_err(|e| FetchError::Vulkan(format!("{e:?}")))?;
        let desc_set = unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(desc_pool)
                    .set_layouts(std::slice::from_ref(&set_layout)),
            )
        }
        .map_err(|e| FetchError::Vulkan(format!("{e:?}")))?[0];
        if shadow_plan {
            let shadow_info = vk::DescriptorImageInfo::default()
                .image_view(shadow_view)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
            let write = vk::WriteDescriptorSet::default()
                .dst_set(desc_set)
                .dst_binding(FETCH_BINDING)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .image_info(std::slice::from_ref(&shadow_info));
            unsafe { device.update_descriptor_sets(std::slice::from_ref(&write), &[]) };
        }

        // --- Render passes (CLEAR first, LOAD after) ----------------
        let make_pass = |load: vk::AttachmentLoadOp| -> Result<vk::RenderPass, FetchError> {
            let attachment = vk::AttachmentDescription::default()
                .format(format)
                .samples(vk::SampleCountFlags::TYPE_1)
                .load_op(load)
                .store_op(vk::AttachmentStoreOp::STORE)
                .initial_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .final_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL);
            let color_ref = vk::AttachmentReference::default()
                .attachment(0)
                .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
            let subpass = vk::SubpassDescription::default()
                .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
                .color_attachments(std::slice::from_ref(&color_ref));
            let mut dependencies = vec![
                vk::SubpassDependency::default()
                    .src_subpass(vk::SUBPASS_EXTERNAL)
                    .dst_subpass(0)
                    .src_stage_mask(
                        vk::PipelineStageFlags::TRANSFER
                            | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                    )
                    .dst_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
                    .src_access_mask(
                        vk::AccessFlags::TRANSFER_WRITE | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                    )
                    .dst_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE),
                vk::SubpassDependency::default()
                    .src_subpass(0)
                    .dst_subpass(vk::SUBPASS_EXTERNAL)
                    .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
                    .dst_stage_mask(vk::PipelineStageFlags::TRANSFER)
                    .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                    .dst_access_mask(vk::AccessFlags::TRANSFER_READ),
            ];
            if tile_plan {
                // In-pass feedback ordering for tile-image
                // reads: a by-region self-dependency from
                // color-attachment writes to fragment
                // tile reads, the same shape in-pass
                // attachment feedback uses. Coherent
                // tile reads themselves need no barrier
                // between draws; this dependency is the
                // pass-level ordering the feedback loop
                // requires, declared once.
                dependencies.push(
                    vk::SubpassDependency::default()
                        .src_subpass(0)
                        .dst_subpass(0)
                        .src_stage_mask(
                            vk::PipelineStageFlags::FRAGMENT_SHADER
                                | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                        )
                        .dst_stage_mask(vk::PipelineStageFlags::FRAGMENT_SHADER)
                        .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                        .dst_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_READ)
                        .dependency_flags(vk::DependencyFlags::BY_REGION),
                );
            }
            unsafe {
                device.create_render_pass(
                    &vk::RenderPassCreateInfo::default()
                        .attachments(std::slice::from_ref(&attachment))
                        .subpasses(std::slice::from_ref(&subpass))
                        .dependencies(&dependencies),
                    None,
                )
            }
            .map_err(|e| FetchError::Vulkan(format!("{e:?}")))
        };
        let clear_pass = make_pass(vk::AttachmentLoadOp::CLEAR)?;
        let load_pass = make_pass(vk::AttachmentLoadOp::LOAD)?;
        let make_fb = |pass: vk::RenderPass| -> Result<vk::Framebuffer, FetchError> {
            unsafe {
                device.create_framebuffer(
                    &vk::FramebufferCreateInfo::default()
                        .render_pass(pass)
                        .attachments(std::slice::from_ref(&color_view))
                        .width(width)
                        .height(height)
                        .layers(1),
                    None,
                )
            }
            .map_err(|e| FetchError::Vulkan(format!("{e:?}")))
        };
        let clear_fb = make_fb(clear_pass)?;
        let load_fb = make_fb(load_pass)?;

        // --- Pipelines, one per draw --------------------------------
        struct DrawResources {
            pipeline: vk::Pipeline,
            layout: vk::PipelineLayout,
            vert_module: vk::ShaderModule,
            frag_module: vk::ShaderModule,
            vertex_buffer: HostBuffer,
        }
        let mut draw_resources: Vec<DrawResources> = Vec::new();
        let entry_name = CString::new("main").unwrap();
        for draw in scene.draws {
            let vert_module = unsafe {
                device.create_shader_module(
                    &vk::ShaderModuleCreateInfo::default().code(draw.vert_spv),
                    None,
                )
            }
            .map_err(|e| FetchError::Vulkan(format!("{e:?}")))?;
            let frag_module = unsafe {
                device.create_shader_module(
                    &vk::ShaderModuleCreateInfo::default().code(draw.frag_spv),
                    None,
                )
            }
            .map_err(|e| FetchError::Vulkan(format!("{e:?}")))?;
            let stages = [
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::VERTEX)
                    .module(vert_module)
                    .name(&entry_name),
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::FRAGMENT)
                    .module(frag_module)
                    .name(&entry_name),
            ];
            let stride = (draw.pos_components + if draw.has_attr { 4 } else { 0 }) * 4;
            let binding = vk::VertexInputBindingDescription::default()
                .binding(0)
                .stride(stride)
                .input_rate(vk::VertexInputRate::VERTEX);
            let pos_format = match draw.pos_components {
                3 => vk::Format::R32G32B32_SFLOAT,
                4 => vk::Format::R32G32B32A32_SFLOAT,
                _ => vk::Format::R32G32_SFLOAT,
            };
            let mut attributes = vec![vk::VertexInputAttributeDescription::default()
                .location(0)
                .binding(0)
                .format(pos_format)
                .offset(0)];
            if draw.has_attr {
                attributes.push(
                    vk::VertexInputAttributeDescription::default()
                        .location(1)
                        .binding(0)
                        .format(vk::Format::R32G32B32A32_SFLOAT)
                        .offset(draw.pos_components * 4),
                );
            }
            let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
                .vertex_binding_descriptions(std::slice::from_ref(&binding))
                .vertex_attribute_descriptions(&attributes);
            let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
                .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
            let viewport = vk::Viewport::default()
                .width(width as f32)
                .height(height as f32)
                .max_depth(1.0);
            let scissor = vk::Rect2D::default().extent(vk::Extent2D { width, height });
            let viewport_state = vk::PipelineViewportStateCreateInfo::default()
                .viewports(std::slice::from_ref(&viewport))
                .scissors(std::slice::from_ref(&scissor));
            let raster = vk::PipelineRasterizationStateCreateInfo::default()
                .polygon_mode(vk::PolygonMode::FILL)
                .cull_mode(vk::CullModeFlags::NONE)
                .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
                .line_width(1.0);
            let multisample = vk::PipelineMultisampleStateCreateInfo::default()
                .rasterization_samples(vk::SampleCountFlags::TYPE_1);
            let depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default()
                .depth_test_enable(false)
                .depth_write_enable(false);
            let blend_attachment = vk::PipelineColorBlendAttachmentState::default()
                .color_write_mask(vk::ColorComponentFlags::RGBA);
            let blend = vk::PipelineColorBlendStateCreateInfo::default()
                .attachments(std::slice::from_ref(&blend_attachment));
            let dynamic_states = [vk::DynamicState::SCISSOR];
            let dynamic =
                vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
            let push_range = vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
                .offset(0)
                .size(draw.push_constants.len() as u32);
            let mut layout_info = vk::PipelineLayoutCreateInfo::default();
            if !draw.push_constants.is_empty() {
                layout_info = layout_info.push_constant_ranges(std::slice::from_ref(&push_range));
            }
            if draw.fetches_attachment && shadow_plan {
                layout_info = layout_info.set_layouts(std::slice::from_ref(&set_layout));
            }
            let layout = unsafe { device.create_pipeline_layout(&layout_info, None) }
                .map_err(|e| FetchError::Vulkan(format!("{e:?}")))?;
            let pipeline_info = vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport_state)
                .rasterization_state(&raster)
                .multisample_state(&multisample)
                .depth_stencil_state(&depth_stencil)
                .color_blend_state(&blend)
                .dynamic_state(&dynamic)
                .layout(layout)
                .render_pass(load_pass)
                .subpass(0);
            let pipeline = unsafe {
                device.create_graphics_pipelines(
                    self.pipeline_cache,
                    std::slice::from_ref(&pipeline_info),
                    None,
                )
            }
            .map_err(|(_, e)| FetchError::Vulkan(format!("{e:?}")))?
            .into_iter()
            .next()
            .unwrap();
            self.note_pipelines_created();
            let vertex_buffer = self
                .host_buffer(
                    draw.vertex_bytes.len() as u64,
                    vk::BufferUsageFlags::VERTEX_BUFFER,
                )
                .map_err(vk_err)?;
            if !draw.vertex_bytes.is_empty() {
                self.write_host_buffer(&vertex_buffer, draw.vertex_bytes)
                    .map_err(vk_err)?;
            }
            draw_resources.push(DrawResources {
                pipeline,
                layout,
                vert_module,
                frag_module,
                vertex_buffer,
            });
        }

        // --- Staging --------------------------------------------------
        let staging = self
            .host_buffer(
                (pixel_count * bpp) as u64,
                vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST,
            )
            .map_err(vk_err)?;
        if scene.clear.is_none() {
            // Encode the initial framebuffer in Vulkan row
            // order (flipped), matching the readback flip.
            let mut encoded = vec![0u8; pixel_count * bpp];
            for y in 0..height as usize {
                for x in 0..width as usize {
                    let src = y * width as usize + x;
                    let dst = (height as usize - 1 - y) * width as usize + x;
                    let px = [
                        scene.initial_rgba_f32[src * 4],
                        scene.initial_rgba_f32[src * 4 + 1],
                        scene.initial_rgba_f32[src * 4 + 2],
                        scene.initial_rgba_f32[src * 4 + 3],
                    ];
                    encoded[dst * bpp..dst * bpp + bpp]
                        .copy_from_slice(&scene.format.encode_pixel(px)[..bpp]);
                }
            }
            self.write_host_buffer(&staging, &encoded).map_err(vk_err)?;
        }

        // --- Command buffer -------------------------------------------
        let pool = unsafe {
            device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(self.queue_family)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )
        }
        .map_err(|e| FetchError::Vulkan(format!("{e:?}")))?;
        let cmd = unsafe {
            device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(1),
            )
        }
        .map_err(|e| FetchError::Vulkan(format!("{e:?}")))?[0];

        let mut gate =
            InPlaceAttachmentReadGate::new(self.capability.fetch.rasterization_order_color);
        gate.begin_pass();
        let mut shadow_refreshes = 0u32;
        let mut barriers_emitted = 0u32;
        let mut barriers_skipped = 0u32;
        let mut tile_image_reads = 0u32;
        let mut shadow_stale = true;
        let mut shadow_layout = vk::ImageLayout::UNDEFINED;
        let mut in_pass = false;
        let mut first_segment = true;

        unsafe {
            device
                .begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())
                .map_err(|e| FetchError::Vulkan(format!("{e:?}")))?;
            // Initial contents.
            if scene.clear.is_none() {
                device.cmd_pipeline_barrier(
                    cmd,
                    vk::PipelineStageFlags::TOP_OF_PIPE,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    std::slice::from_ref(&barrier(
                        color_image,
                        vk::ImageLayout::UNDEFINED,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        vk::AccessFlags::empty(),
                        vk::AccessFlags::TRANSFER_WRITE,
                    )),
                );
                let region = vk::BufferImageCopy::default()
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(vk::ImageAspectFlags::COLOR)
                            .layer_count(1),
                    )
                    .image_extent(extent);
                device.cmd_copy_buffer_to_image(
                    cmd,
                    staging.buffer,
                    color_image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    std::slice::from_ref(&region),
                );
                device.cmd_pipeline_barrier(
                    cmd,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    std::slice::from_ref(&barrier(
                        color_image,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                        vk::AccessFlags::TRANSFER_WRITE,
                        vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                    )),
                );
            } else {
                device.cmd_pipeline_barrier(
                    cmd,
                    vk::PipelineStageFlags::TOP_OF_PIPE,
                    vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    std::slice::from_ref(&barrier(
                        color_image,
                        vk::ImageLayout::UNDEFINED,
                        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                        vk::AccessFlags::empty(),
                        vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                    )),
                );
            }

            let begin_segment = |cmd: vk::CommandBuffer,
                                 first_segment: bool,
                                 device: &ash::Device| {
                let (pass, fb) = if first_segment && scene.clear.is_some() {
                    (clear_pass, clear_fb)
                } else {
                    (load_pass, load_fb)
                };
                let clear_value = vk::ClearValue {
                    color: vk::ClearColorValue {
                        float32: scene.clear.unwrap_or([0.0, 0.0, 0.0, 0.0]),
                    },
                };
                device.cmd_begin_render_pass(
                    cmd,
                    &vk::RenderPassBeginInfo::default()
                        .render_pass(pass)
                        .framebuffer(fb)
                        .render_area(vk::Rect2D::default().extent(vk::Extent2D { width, height }))
                        .clear_values(std::slice::from_ref(&clear_value)),
                    vk::SubpassContents::INLINE,
                );
            };

            if scene.draws.is_empty() {
                begin_segment(cmd, first_segment, device);
                device.cmd_end_render_pass(cmd);
            }
            for (draw, res) in scene.draws.iter().zip(draw_resources.iter()) {
                if draw.fetches_attachment && tile_plan {
                    // Tile-image read: the draw stays in
                    // the current pass segment and reads
                    // the attachment in place. No pass
                    // end, no copy, no barrier, no
                    // descriptor bind.
                    tile_image_reads += 1;
                }
                if draw.fetches_attachment && shadow_plan {
                    if in_pass {
                        device.cmd_end_render_pass(cmd);
                        in_pass = false;
                    }
                    if shadow_stale {
                        // Shadow refresh: the attachment (in
                        // TRANSFER_SRC_OPTIMAL after the
                        // segment pass, or freshly uploaded
                        // for the first segment) copies into
                        // the shadow. The read gate decides
                        // the in-pass barrier around the
                        // read: first read emits, later
                        // reads skip under rasterization
                        // order. The copy itself always
                        // runs; it is the data movement the
                        // barrier orders.
                        if gate.should_emit_barrier() {
                            barriers_emitted += 1;
                            let mem = vk::MemoryBarrier::default()
                                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                                .dst_access_mask(vk::AccessFlags::TRANSFER_READ);
                            device.cmd_pipeline_barrier(
                                cmd,
                                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                                vk::PipelineStageFlags::TRANSFER,
                                vk::DependencyFlags::empty(),
                                std::slice::from_ref(&mem),
                                &[],
                                &[],
                            );
                        } else {
                            barriers_skipped += 1;
                        }
                        if first_segment && scene.clear.is_none() {
                            // No segment pass ran yet: the
                            // attachment sits in
                            // COLOR_ATTACHMENT_OPTIMAL after
                            // the upload. Move it to
                            // TRANSFER_SRC for the copy.
                            device.cmd_pipeline_barrier(
                                cmd,
                                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                                vk::PipelineStageFlags::TRANSFER,
                                vk::DependencyFlags::empty(),
                                &[],
                                &[],
                                std::slice::from_ref(&barrier(
                                    color_image,
                                    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                                    vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                                    vk::AccessFlags::TRANSFER_READ,
                                )),
                            );
                        }
                        if first_segment && scene.clear.is_some() {
                            // The clear has not run: run the
                            // clear segment first so the
                            // shadow captures the cleared
                            // attachment.
                            begin_segment(cmd, true, device);
                            device.cmd_end_render_pass(cmd);
                            first_segment = false;
                        }
                        let (src_stage, src_access) = if shadow_layout == vk::ImageLayout::UNDEFINED
                        {
                            (
                                vk::PipelineStageFlags::TOP_OF_PIPE,
                                vk::AccessFlags::empty(),
                            )
                        } else {
                            (
                                vk::PipelineStageFlags::FRAGMENT_SHADER,
                                vk::AccessFlags::SHADER_READ,
                            )
                        };
                        device.cmd_pipeline_barrier(
                            cmd,
                            src_stage,
                            vk::PipelineStageFlags::TRANSFER,
                            vk::DependencyFlags::empty(),
                            &[],
                            &[],
                            std::slice::from_ref(&barrier(
                                shadow_image,
                                shadow_layout,
                                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                                src_access,
                                vk::AccessFlags::TRANSFER_WRITE,
                            )),
                        );
                        let copy = vk::ImageCopy::default()
                            .src_subresource(
                                vk::ImageSubresourceLayers::default()
                                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                                    .layer_count(1),
                            )
                            .dst_subresource(
                                vk::ImageSubresourceLayers::default()
                                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                                    .layer_count(1),
                            )
                            .extent(extent);
                        device.cmd_copy_image(
                            cmd,
                            color_image,
                            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                            shadow_image,
                            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                            std::slice::from_ref(&copy),
                        );
                        device.cmd_pipeline_barrier(
                            cmd,
                            vk::PipelineStageFlags::TRANSFER,
                            vk::PipelineStageFlags::FRAGMENT_SHADER
                                | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                            vk::DependencyFlags::empty(),
                            &[],
                            &[],
                            &[
                                barrier(
                                    shadow_image,
                                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                                    vk::AccessFlags::TRANSFER_WRITE,
                                    vk::AccessFlags::SHADER_READ,
                                ),
                                barrier(
                                    color_image,
                                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                                    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                                    vk::AccessFlags::TRANSFER_READ,
                                    vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                                ),
                            ],
                        );
                        shadow_layout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
                        shadow_stale = false;
                        shadow_refreshes += 1;
                    }
                }
                if !in_pass {
                    begin_segment(cmd, first_segment, device);
                    in_pass = true;
                    first_segment = false;
                }
                device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, res.pipeline);
                if !draw.push_constants.is_empty() {
                    device.cmd_push_constants(
                        cmd,
                        res.layout,
                        vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                        0,
                        draw.push_constants,
                    );
                }
                if draw.fetches_attachment && shadow_plan {
                    device.cmd_bind_descriptor_sets(
                        cmd,
                        vk::PipelineBindPoint::GRAPHICS,
                        res.layout,
                        0,
                        std::slice::from_ref(&desc_set),
                        &[],
                    );
                }
                let scissor = match draw.scissor {
                    Some((x, y, w, h)) => vk::Rect2D::default()
                        .offset(vk::Offset2D {
                            x: x.min(width) as i32,
                            y: height.saturating_sub(y.saturating_add(h)) as i32,
                        })
                        .extent(vk::Extent2D {
                            width: w.min(width.saturating_sub(x)),
                            height: h.min(height.saturating_sub(y)),
                        }),
                    None => vk::Rect2D::default().extent(vk::Extent2D { width, height }),
                };
                device.cmd_set_scissor(cmd, 0, std::slice::from_ref(&scissor));
                if draw.vertex_count > 0 {
                    device.cmd_bind_vertex_buffers(
                        cmd,
                        0,
                        std::slice::from_ref(&res.vertex_buffer.buffer),
                        &[0],
                    );
                    device.cmd_draw(cmd, draw.vertex_count, 1, 0, 0);
                    // The draw wrote the attachment: the
                    // next fetch refreshes the shadow.
                    shadow_stale = true;
                }
            }
            if in_pass {
                device.cmd_end_render_pass(cmd);
            }
            let region = vk::BufferImageCopy::default()
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .layer_count(1),
                )
                .image_extent(extent);
            device.cmd_copy_image_to_buffer(
                cmd,
                color_image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                staging.buffer,
                std::slice::from_ref(&region),
            );
            device
                .end_command_buffer(cmd)
                .map_err(|e| FetchError::Vulkan(format!("{e:?}")))?;
        }
        let fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }
            .map_err(|e| FetchError::Vulkan(format!("{e:?}")))?;
        unsafe {
            device
                .queue_submit(
                    self.queue,
                    std::slice::from_ref(
                        &vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&cmd)),
                    ),
                    fence,
                )
                .map_err(|e| FetchError::Vulkan(format!("{e:?}")))?;
            device
                .wait_for_fences(std::slice::from_ref(&fence), true, u64::MAX)
                .map_err(|e| FetchError::Vulkan(format!("{e:?}")))?;
        }
        let raw = self
            .read_host_buffer(&staging, pixel_count * bpp)
            .map_err(vk_err)?;

        unsafe {
            device.destroy_fence(fence, None);
            device.free_command_buffers(pool, &[cmd]);
            device.destroy_command_pool(pool, None);
            for res in draw_resources {
                device.destroy_pipeline(res.pipeline, None);
                device.destroy_pipeline_layout(res.layout, None);
                device.destroy_shader_module(res.vert_module, None);
                device.destroy_shader_module(res.frag_module, None);
                device.destroy_buffer(res.vertex_buffer.buffer, None);
                device.free_memory(res.vertex_buffer.memory, None);
            }
            device.destroy_buffer(staging.buffer, None);
            device.free_memory(staging.memory, None);
            device.destroy_framebuffer(clear_fb, None);
            device.destroy_framebuffer(load_fb, None);
            device.destroy_render_pass(clear_pass, None);
            device.destroy_render_pass(load_pass, None);
            device.destroy_descriptor_pool(desc_pool, None);
            device.destroy_descriptor_set_layout(set_layout, None);
            if shadow_plan {
                device.destroy_image_view(shadow_view, None);
                device.destroy_image(shadow_image, None);
                device.free_memory(shadow_mem, None);
            }
            device.destroy_image_view(color_view, None);
            device.destroy_image(color_image, None);
            device.free_memory(color_mem, None);
        }

        // Flip rows into Metal orientation and decode.
        let row = width as usize * bpp;
        let mut encoded = vec![0u8; raw.len()];
        for y in 0..height as usize {
            let src = y * row;
            let dst = (height as usize - 1 - y) * row;
            encoded[dst..dst + row].copy_from_slice(&raw[src..src + row]);
        }
        let mut rgba_f32 = vec![0.0f32; pixel_count * 4];
        for i in 0..pixel_count {
            let px = scene.format.decode_pixel(&encoded[i * bpp..i * bpp + bpp]);
            rgba_f32[i * 4..i * 4 + 4].copy_from_slice(&px);
        }
        Ok(FetchSceneOutput {
            encoded,
            rgba_f32,
            shadow_refreshes,
            barriers_emitted,
            barriers_skipped,
            plan,
            tile_image_reads,
            precision_notes: precision_notes(plan).to_vec(),
        })
    }
}

impl Drop for VulkanSoftwareDevice {
    fn drop(&mut self) {
        // Teardown resets the in-place barrier gate, so no
        // skipped barrier state outlives the device.
        if let Ok(mut gate) = self.in_place_gate.lock() {
            gate.teardown();
        }
        unsafe {
            self.device.device_wait_idle().ok();
        }
        // Bounded final write before the cache handle goes
        // away; the growth-triggered writes during the run
        // already cover the SIGKILL case.
        self.quiesce_pipeline_cache_default();
        // Cached compute bundles die with the device; the
        // wait-idle above means no dispatch still uses them.
        if let Ok(mut cache) = self.compute_pipelines.lock() {
            for bundle in cache.drain().map(|(_, bundle)| bundle) {
                unsafe {
                    self.device.destroy_pipeline(bundle.pipeline, None);
                    self.device.destroy_pipeline_layout(bundle.layout, None);
                    self.device.destroy_shader_module(bundle.module, None);
                    self.device
                        .destroy_descriptor_set_layout(bundle.set_layout, None);
                }
            }
        }
        unsafe {
            if self.pipeline_cache != vk::PipelineCache::null() {
                self.device
                    .destroy_pipeline_cache(self.pipeline_cache, None);
            }
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rasterizer::{render_metal_triangle, test_triangle};

    fn pixel(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let off = ((y * width + x) * 4) as usize;
        [
            pixels[off],
            pixels[off + 1],
            pixels[off + 2],
            pixels[off + 3],
        ]
    }

    fn memory_props(types: &[vk::MemoryPropertyFlags]) -> vk::PhysicalDeviceMemoryProperties {
        let mut props = vk::PhysicalDeviceMemoryProperties::default();
        props.memory_type_count = types.len() as u32;
        for (i, flags) in types.iter().enumerate() {
            props.memory_types[i].property_flags = *flags;
        }
        props
    }

    #[test]
    fn host_visible_selection_prefers_coherent_then_falls_back() {
        use vk::MemoryPropertyFlags as F;
        let all_bits = 0b1111;
        // Coherent present: chosen, reported coherent.
        let props = memory_props(&[F::DEVICE_LOCAL, F::HOST_VISIBLE, F::HOST_VISIBLE | F::HOST_COHERENT]);
        assert_eq!(
            find_host_visible_memory_type(&props, all_bits),
            Some((2, true))
        );
        // No coherent type: non-coherent host-visible fallback.
        let props = memory_props(&[F::DEVICE_LOCAL, F::HOST_VISIBLE]);
        assert_eq!(
            find_host_visible_memory_type(&props, all_bits),
            Some((1, false))
        );
        // Type bits exclude the coherent type: fallback applies.
        let props = memory_props(&[F::HOST_VISIBLE | F::HOST_COHERENT, F::HOST_VISIBLE]);
        assert_eq!(
            find_host_visible_memory_type(&props, 0b10),
            Some((1, false))
        );
        // No host-visible type at all: no allocation path.
        let props = memory_props(&[F::DEVICE_LOCAL]);
        assert_eq!(find_host_visible_memory_type(&props, all_bits), None);
    }

    /// Forced non-coherent roundtrip on the real device:
    /// lavapipe memory is coherent, but flush and invalidate
    /// calls are legal on it, so treating the allocations as
    /// non-coherent exercises the exact Vulkan calls a
    /// non-coherent device would take. Verifies partial-range
    /// flush and invalidate exactness through the sync
    /// counters, zero invalidation for a read-only buffer,
    /// and readback correctness after a partial GPU write.
    /// Skips (with a printed reason) when no Vulkan device
    /// enumerates.
    #[test]
    fn noncoherent_written_range_roundtrip_on_device() {
        let dev = match VulkanSoftwareDevice::new() {
            Ok(dev) => dev,
            Err(e) => {
                eprintln!("skipping noncoherent roundtrip: no Vulkan device: {e}");
                return;
            }
        };
        let atom = dev.non_coherent_atom_size();
        let size = 4096u64;
        let usage = vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST;
        let mut src = dev.host_buffer(size, usage).expect("src host buffer");
        let mut dst = dev.host_buffer(size, usage).expect("dst host buffer");
        // Force the non-coherent path: same memory, but every
        // sync call now goes through flush/invalidate.
        src.coherent = false;
        dst.coherent = false;

        let before = dev.sync_stats();
        // CPU writes the full src pattern, then rewrites a
        // partial range; each write flushes only its range.
        let pattern: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        dev.write_host_buffer(&src, &pattern).expect("write src");
        let patch = vec![0xABu8; 100];
        dev.write_host_buffer_at(&src, 1000, &patch)
            .expect("patch src");
        // dst starts zeroed by the CPU (flushed), so the
        // partial GPU copy below is observable.
        dev.write_host_buffer(&dst, &vec![0u8; size as usize])
            .expect("zero dst");
        let after_writes = dev.sync_stats();
        let partial_flush = crate::coherence::align_range(
            crate::coherence::ByteRange::new(1000, 100),
            atom,
            src.alloc_size,
        );
        assert_eq!(after_writes.flush_calls - before.flush_calls, 3);
        assert_eq!(
            after_writes.flush_bytes - before.flush_bytes,
            size + partial_flush.size + size,
            "flush bytes must cover exactly the written ranges (atom {atom})"
        );
        assert_eq!(after_writes.invalidate_calls, before.invalidate_calls);

        // GPU copies only bytes 512..1536 from src to dst.
        let device = &dev.device;
        let pool = unsafe {
            device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(dev.queue_family)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )
        }
        .expect("command pool");
        let cmd = unsafe {
            device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(1),
            )
        }
        .expect("command buffer")[0];
        unsafe {
            device
                .begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())
                .expect("begin");
            device.cmd_copy_buffer(
                cmd,
                src.buffer,
                dst.buffer,
                &[vk::BufferCopy::default()
                    .src_offset(512)
                    .dst_offset(512)
                    .size(1024)],
            );
            device.end_command_buffer(cmd).expect("end");
            let fence = device
                .create_fence(&vk::FenceCreateInfo::default(), None)
                .expect("fence");
            device
                .queue_submit(
                    dev.queue,
                    &[vk::SubmitInfo::default().command_buffers(&[cmd])],
                    fence,
                )
                .expect("submit");
            device
                .wait_for_fences(&[fence], true, u64::MAX)
                .expect("fence wait");
            device.destroy_fence(fence, None);
        }

        // Read back only the GPU-written span: invalidates
        // exactly that range, once.
        let span = dev
            .read_host_buffer_range(&dst, 512, 1024)
            .expect("read dst span");
        let after_read = dev.sync_stats();
        let span_invalidate = crate::coherence::align_range(
            crate::coherence::ByteRange::new(512, 1024),
            atom,
            dst.alloc_size,
        );
        assert_eq!(after_read.invalidate_calls - before.invalidate_calls, 1);
        assert_eq!(
            after_read.invalidate_bytes - before.invalidate_bytes,
            span_invalidate.size,
            "invalidate covers only the GPU-written span (atom {atom})"
        );
        // Readback correctness after the partial write: the
        // copied span matches src, including the CPU patch at
        // 1000..1100, visible only because its range was
        // flushed before the copy.
        for (j, &byte) in span.iter().enumerate() {
            let i = 512 + j;
            let expected = if (1000..1100).contains(&i) {
                0xAB
            } else {
                pattern[i]
            };
            assert_eq!(byte, expected, "byte {i}");
        }
        // Outside the span the GPU wrote nothing: the CPU's
        // own flushed zeros are still there, and reading them
        // needs no invalidate. Read them with a raw map to
        // prove no invalidate call is spent on unwritten
        // ranges.
        let outside = unsafe {
            let ptr = device.map_memory(dst.memory, 0, dst.alloc_size, vk::MemoryMapFlags::empty())
                .expect("map dst") as *const u8;
            let mut head = vec![0u8; 512];
            let mut tail = vec![0u8; (size - 1536) as usize];
            std::ptr::copy_nonoverlapping(ptr, head.as_mut_ptr(), head.len());
            std::ptr::copy_nonoverlapping(ptr.add(1536), tail.as_mut_ptr(), tail.len());
            device.unmap_memory(dst.memory);
            (head, tail)
        };
        assert!(outside.0.iter().all(|&b| b == 0), "head stays zero");
        assert!(outside.1.iter().all(|&b| b == 0), "tail stays zero");
        assert_eq!(dev.sync_stats().invalidate_calls, after_read.invalidate_calls);

        unsafe {
            device.free_command_buffers(pool, &[cmd]);
            device.destroy_command_pool(pool, None);
            device.destroy_buffer(src.buffer, None);
            device.free_memory(src.memory, None);
            device.destroy_buffer(dst.buffer, None);
            device.free_memory(dst.memory, None);
        }
        eprintln!(
            "noncoherent roundtrip: atom={atom} flush_calls={} flush_bytes={} invalidate_calls={} invalidate_bytes={} partial_flush_bytes={}",
            after_read.flush_calls - before.flush_calls,
            after_read.flush_bytes - before.flush_bytes,
            after_read.invalidate_calls - before.invalidate_calls,
            after_read.invalidate_bytes - before.invalidate_bytes,
            partial_flush.size,
        );
    }

    #[test]
    fn lavapipe_enumerates_and_renders_triangle() {
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        assert!(
            dev.device_name().contains("llvmpipe") || dev.device_name().contains("lavapipe"),
            "unexpected device: {}",
            dev.device_name()
        );
        let tri = test_triangle();
        let verts = [
            [tri.0[0].x, tri.0[0].y],
            [tri.0[1].x, tri.0[1].y],
            [tri.0[2].x, tri.0[2].y],
        ];
        let pixels = dev
            .render_triangle(64, 64, [0.0, 0.0, 1.0, 1.0], &verts)
            .expect("lavapipe renders");
        assert_eq!(pixels.len(), 64 * 64 * 4);
        assert_eq!(pixel(&pixels, 64, 32, 32), [255, 0, 0, 255]);
        assert_eq!(pixel(&pixels, 64, 0, 0), [0, 0, 255, 255]);
        assert_eq!(pixel(&pixels, 64, 63, 63), [0, 0, 255, 255]);
    }

    #[test]
    fn msl_compiled_to_spirv_renders_on_lavapipe() {
        use crate::msl::{render_msl_triangle, MslProgram};
        use crate::spirv::{compile_msl_to_spirv, push_constant_bytes, validate_spirv};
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
        let uniforms = crate::Uniforms {
            scale: [2.0, 2.0],
            color: [1.0, 0.0, 0.0, 1.0],
            ..crate::Uniforms::default()
        };
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        let tri = test_triangle();
        let verts = [
            [tri.0[0].x, tri.0[0].y],
            [tri.0[1].x, tri.0[1].y],
            [tri.0[2].x, tri.0[2].y],
        ];
        let vk_pixels = dev
            .render_with_spirv(
                64,
                64,
                [0.0, 0.0, 1.0, 1.0],
                &verts,
                &compiled.vertex,
                &compiled.fragment,
                &push_constant_bytes(&uniforms),
            )
            .expect("lavapipe renders compiled MSL");
        // The triangle is scaled to the framebuffer edges, so the
        // Vulkan Y flip shows at the corners: the Vulkan top-left
        // corner is a triangle vertex (red) while the CPU
        // rasterizer's top-left is clear (blue). The center agrees
        // and the red counts agree, which is the real comparison.
        assert_eq!(pixel(&vk_pixels, 64, 32, 32), [255, 0, 0, 255]);
        assert_eq!(pixel(&vk_pixels, 64, 0, 63), [0, 0, 255, 255]);
        let cpu = render_msl_triangle(64, 64, &program, &uniforms, [0.0, 0.0, 1.0, 1.0])
            .unwrap();
        assert_eq!(pixel(&vk_pixels, 64, 32, 32), cpu.pixel(32, 32).unwrap());
        assert_eq!(cpu.pixel(0, 0), Some([0, 0, 255, 255]));
        let vk_red = vk_pixels
            .chunks_exact(4)
            .filter(|p| *p == [255, 0, 0, 255])
            .count();
        let cpu_red = cpu
            .pixels()
            .chunks_exact(4)
            .filter(|p| *p == [255, 0, 0, 255])
            .count();
        let diff = vk_red.abs_diff(cpu_red);
        assert!(
            diff * 100 / cpu_red.max(1) < 5,
            "red pixel counts differ too much: vulkan {vk_red}, cpu {cpu_red}"
        );
    }

    #[test]
    fn compute_add_kernel_dispatches_on_lavapipe() {
        use crate::compute::compile_kernel_to_spirv;
        use crate::msl::MslKernel;
        use crate::spirv::validate_spirv;
        let source = r#"
            kernel void add_arrays(device const float *a [[buffer(0)]], device const float *b [[buffer(1)]], device float *out [[buffer(2)]], uint gid [[thread_position_in_grid]]) {
                out[gid] = a[gid] + b[gid];
            }
        "#;
        let kernel = MslKernel::parse(source).unwrap();
        let spv = compile_kernel_to_spirv(&kernel).unwrap();
        validate_spirv(&spv).unwrap();
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        let a = [1.0f32, 2.0, 3.0, 4.0];
        let b = [10.0f32, 20.0, 30.0, 40.0];
        let out = dev
            .dispatch_compute(&spv, &[&a, &b], 4)
            .expect("lavapipe dispatches the add kernel");
        assert_eq!(out, vec![11.0, 22.0, 33.0, 44.0]);
    }

    #[test]
    fn compute_square_kernel_dispatches_on_lavapipe() {
        use crate::compute::{compile_kernel_to_spirv, run_kernel_cpu};
        use crate::msl::MslKernel;
        use crate::spirv::validate_spirv;
        let source = r#"
            kernel void square(device const float *a [[buffer(0)]], device float *out [[buffer(1)]], uint gid [[thread_position_in_grid]]) {
                out[gid] = a[gid] * a[gid];
            }
        "#;
        let kernel = MslKernel::parse(source).unwrap();
        let spv = compile_kernel_to_spirv(&kernel).unwrap();
        validate_spirv(&spv).unwrap();
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        let a = [1.0f32, 2.0, 3.0, 4.0, 5.0];
        let out = dev
            .dispatch_compute(&spv, &[&a], 5)
            .expect("lavapipe dispatches the square kernel");
        assert_eq!(out, vec![1.0, 4.0, 9.0, 16.0, 25.0]);
        // The CPU executor agrees, including on a count that is
        // not a multiple of the workgroup size.
        let cpu = run_kernel_cpu(&kernel, &[("a", &a)], 5).unwrap();
        assert_eq!(cpu, out);
    }

    #[test]
    fn compute_scale_kernel_applies_function_constant_on_lavapipe() {
        use crate::advanced::FunctionConstantValues;
        use crate::compute::compile_kernel_to_spirv_with_constants;
        use crate::msl::MslKernel;
        use crate::spirv::validate_spirv;
        let source = r#"
            kernel void scale(device const float *a [[buffer(0)]], device float *out [[buffer(1)]], uint gid [[thread_position_in_grid]]) {
                out[gid] = a[gid] * kScale;
            }
        "#;
        let kernel = MslKernel::parse(source).unwrap();
        let mut constants = FunctionConstantValues::new();
        constants.set_float("kScale", 0, 2.0);
        let spv = compile_kernel_to_spirv_with_constants(&kernel, &constants).unwrap();
        validate_spirv(&spv).unwrap();
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        let a = [1.0f32, 2.0, 3.0, 4.0];
        // The pipeline applies 3.0, overriding the module's 2.0.
        let out = dev
            .dispatch_compute_with_constants(&spv, &[&a], 4, &[(0, 3.0)])
            .expect("lavapipe dispatches the scale kernel");
        assert_eq!(out, vec![3.0, 6.0, 9.0, 12.0]);
        // With no override the module default applies.
        let out = dev
            .dispatch_compute(&spv, &[&a], 4)
            .expect("lavapipe dispatches with the default constant");
        assert_eq!(out, vec![2.0, 4.0, 6.0, 8.0]);
    }

    #[test]
    fn compute_dispatch_reuses_cached_pipeline_bundle() {
        use crate::advanced::FunctionConstantValues;
        use crate::compute::compile_kernel_to_spirv_with_constants;
        use crate::msl::MslKernel;
        let source = r#"
            kernel void scale(device const float *a [[buffer(0)]], device float *out [[buffer(1)]], uint gid [[thread_position_in_grid]]) {
                out[gid] = a[gid] * kScale;
            }
        "#;
        let kernel = MslKernel::parse(source).unwrap();
        let mut constants = FunctionConstantValues::new();
        constants.set_float("kScale", 0, 2.0);
        let spv = compile_kernel_to_spirv_with_constants(&kernel, &constants).unwrap();
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        let a = [1.0f32, 2.0, 3.0, 4.0];

        // First dispatch compiles the bundle once.
        let before = dev.compute_pipelines_created();
        let out = dev.dispatch_compute(&spv, &[&a], 4).unwrap();
        assert_eq!(out, vec![2.0, 4.0, 6.0, 8.0]);
        assert_eq!(dev.compute_pipelines_created(), before + 1);
        assert_eq!(dev.cached_compute_pipelines(), 1);

        // Repeat dispatch reuses it: zero new pipelines.
        let out = dev.dispatch_compute(&spv, &[&a], 4).unwrap();
        assert_eq!(out, vec![2.0, 4.0, 6.0, 8.0]);
        assert_eq!(dev.compute_pipelines_created(), before + 1);

        // A different function-constant set compiles its own
        // bundle, then reuses that one too.
        let out = dev
            .dispatch_compute_with_constants(&spv, &[&a], 4, &[(0, 3.0)])
            .unwrap();
        assert_eq!(out, vec![3.0, 6.0, 9.0, 12.0]);
        assert_eq!(dev.compute_pipelines_created(), before + 2);
        assert_eq!(dev.cached_compute_pipelines(), 2);
        let out = dev
            .dispatch_compute_with_constants(&spv, &[&a], 4, &[(0, 3.0)])
            .unwrap();
        assert_eq!(out, vec![3.0, 6.0, 9.0, 12.0]);
        assert_eq!(dev.compute_pipelines_created(), before + 2);
    }

    #[test]
    fn vulkan_and_cpu_rasterizer_agree_on_triangle() {
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        let tri = test_triangle();
        let verts = [
            [tri.0[0].x, tri.0[0].y],
            [tri.0[1].x, tri.0[1].y],
            [tri.0[2].x, tri.0[2].y],
        ];
        let vk_pixels = dev
            .render_triangle(64, 64, [0.0, 0.0, 1.0, 1.0], &verts)
            .expect("lavapipe renders");
        let cpu = render_metal_triangle(64, 64, [0.0, 0.0, 1.0, 1.0]).unwrap();
        assert_eq!(pixel(&vk_pixels, 64, 32, 32), cpu.pixel(32, 32).unwrap());
        assert_eq!(pixel(&vk_pixels, 64, 0, 0), cpu.pixel(0, 0).unwrap());
        let vk_red = vk_pixels
            .chunks_exact(4)
            .filter(|p| *p == [255, 0, 0, 255])
            .count();
        let cpu_red = cpu
            .pixels()
            .chunks_exact(4)
            .filter(|p| *p == [255, 0, 0, 255])
            .count();
        let diff = vk_red.abs_diff(cpu_red);
        assert!(
            diff * 100 / cpu_red.max(1) < 5,
            "red pixel counts differ too much: vulkan {vk_red}, cpu {cpu_red}"
        );
    }

    // --- Generalized scene vs CPU rasterizer -------------------

    use crate::msl::{MslProgram, SampledTexture, Uniforms};
    use crate::rasterizer::{BlendState, DepthState, Framebuffer, Triangle, Vertex};
    use crate::spirv::{compile_msl_to_spirv, push_constant_bytes};

    const SCENE_W: u32 = 64;
    const SCENE_H: u32 = 64;

    /// Render one draw on the CPU rasterizer exactly the way
    /// the guest bridge does, returning the framebuffer.
    fn cpu_scene(
        program: &MslProgram,
        uniforms: &Uniforms,
        verts: &[([f32; 4], [f32; 4])],
        initial_rgba: &[u8],
        clear: Option<[f32; 4]>,
        initial_depth: &[f32],
        depth_clear: Option<f32>,
        depth_state: DepthState,
        blend: Option<BlendState>,
        texture: Option<(u32, u32, &[u8])>,
    ) -> Framebuffer {
        let mut fb = Framebuffer::from_rgba_depth(
            SCENE_W,
            SCENE_H,
            initial_rgba.to_vec(),
            initial_depth.to_vec(),
        )
        .unwrap();
        if let Some(c) = clear {
            let saved = fb.depth().to_vec();
            fb.clear(c);
            fb = Framebuffer::from_rgba_depth(SCENE_W, SCENE_H, fb.pixels().to_vec(), saved)
                .unwrap();
        }
        if let Some(dc) = depth_clear {
            fb.clear_depth(dc);
        }
        let sampled = texture.map(|(tw, th, rgba)| SampledTexture {
            width: tw,
            height: th,
            rgba,
        });
        for tri in verts.chunks_exact(3) {
            let mut out = [Vertex::new(0.0, 0.0, 0.0, [1.0; 4]); 3];
            for (i, (pos, attr)) in tri.iter().enumerate() {
                let (clip, varying) = program.run_vertex_full(*pos, *attr, uniforms).unwrap();
                let w = if clip[3] == 0.0 { 1.0 } else { clip[3] };
                out[i] = Vertex::new(clip[0] / w, clip[1] / w, clip[2] / w, varying);
            }
            fb.draw_triangle_with_state(
                &Triangle(out),
                &|varying| {
                    program
                        .run_fragment_tex(varying, uniforms, sampled.as_ref())
                        .unwrap()
                },
                blend,
                depth_state,
            );
        }
        fb
    }

    /// Render the same draw through the Vulkan scene path.
    fn vulkan_scene(
        dev: &VulkanSoftwareDevice,
        program: &MslProgram,
        uniforms: &Uniforms,
        verts: &[([f32; 4], [f32; 4])],
        initial_rgba: &[u8],
        clear: Option<[f32; 4]>,
        initial_depth: &[f32],
        depth_clear: Option<f32>,
        depth_state: DepthState,
        blend: Option<BlendState>,
        texture: Option<(u32, u32, &[u8])>,
    ) -> VulkanSceneOutput {
        let shaders = compile_msl_to_spirv(program).unwrap();
        let (pos_comp, has_attr) = program.vertex_layout();
        let mut vertex_bytes = Vec::new();
        for (pos, attr) in verts {
            for i in 0..pos_comp {
                vertex_bytes.extend_from_slice(&pos[i].to_le_bytes());
            }
            if has_attr {
                for v in attr {
                    vertex_bytes.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        dev.render_scene(&VulkanScene {
            width: SCENE_W,
            height: SCENE_H,
            initial_rgba,
            clear,
            initial_depth,
            depth_clear,
            depth_state,
            blend,
            vertex_bytes: &vertex_bytes,
            vertex_count: verts.len() as u32,
            pos_components: pos_comp as u32,
            has_attr,
            vert_spv: &shaders.vertex,
            frag_spv: &shaders.fragment,
            push_constants: &push_constant_bytes(uniforms),
            texture,
        })
        .expect("vulkan scene renders")
    }

    fn blank(clear: [f32; 4]) -> (Vec<u8>, Vec<f32>) {
        let n = (SCENE_W * SCENE_H) as usize;
        let rgba: [u8; 4] = clear.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
        (rgba.repeat(n), vec![1.0; n])
    }

    fn assert_scene_agrees(vk: &VulkanSceneOutput, cpu: &Framebuffer, points: &[(u32, u32)]) {
        for &(x, y) in points {
            let v = pixel(&vk.rgba, SCENE_W, x, y);
            let c = cpu.pixel(x, y).unwrap();
            for i in 0..4 {
                assert!(
                    (v[i] as i32 - c[i] as i32).abs() <= 2,
                    "pixel ({x},{y}) channel {i}: vulkan {v:?} vs cpu {c:?}"
                );
            }
        }
        let agree = vk
            .rgba
            .chunks_exact(4)
            .zip(cpu.pixels().chunks_exact(4))
            .filter(|(v, c)| v.iter().zip(c.iter()).all(|(a, b)| (*a as i32 - *b as i32).abs() <= 2))
            .count();
        let total = (SCENE_W * SCENE_H) as usize;
        if agree * 100 / total < 98 {
            let mut shown = 0;
            for y in 0..SCENE_H {
                for x in 0..SCENE_W {
                    let v = pixel(&vk.rgba, SCENE_W, x, y);
                    let c = cpu.pixel(x, y).unwrap();
                    if v.iter().zip(c.iter()).any(|(a, b)| (*a as i32 - *b as i32).abs() > 2)
                        && shown < 12
                    {
                        eprintln!("mismatch ({x},{y}): vulkan {v:?} cpu {c:?}");
                        shown += 1;
                    }
                }
            }
        }
        assert!(
            agree * 100 / total >= 98,
            "only {agree}/{total} pixels agree"
        );
    }

    #[test]
    fn scene_triangle_matches_cpu() {
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        let program = MslProgram::parse(
            "vertex float4 vmain(float2 position [[position]], constant float2 *scale [[buffer(0)]]) { \
             return float4(position.x * scale.x, position.y * scale.y, 0.0, 1.0); } \
             fragment float4 fmain(float4 in [[stage_in]], constant float4 *color [[buffer(0)]]) { return color; }",
        )
        .unwrap();
        let uniforms = Uniforms {
            scale: [1.0, 1.0],
            color: [1.0, 0.0, 0.0, 1.0],
            ..Uniforms::default()
        };
        let verts = [
            ([-0.5, -0.5, 0.0, 1.0], [1.0; 4]),
            ([0.5, -0.5, 0.0, 1.0], [1.0; 4]),
            ([0.0, 0.5, 0.0, 1.0], [1.0; 4]),
        ];
        let (rgba, depth) = blank([0.0, 0.0, 0.0, 0.0]);
        let vk = vulkan_scene(
            &dev, &program, &uniforms, &verts, &rgba, Some([0.0, 0.0, 1.0, 1.0]), &depth,
            Some(1.0), DepthState::LEGACY, None, None,
        );
        let cpu = cpu_scene(
            &program, &uniforms, &verts, &rgba, Some([0.0, 0.0, 1.0, 1.0]), &depth, Some(1.0),
            DepthState::LEGACY, None, None,
        );
        assert_eq!(pixel(&vk.rgba, SCENE_W, 32, 32), [255, 0, 0, 255]);
        assert_eq!(pixel(&vk.rgba, SCENE_W, 0, 0), [0, 0, 255, 255]);
        assert_scene_agrees(&vk, &cpu, &[(32, 32), (0, 0), (32, 20), (20, 40)]);
    }

    #[test]
    fn scene_attribute_interpolation_matches_cpu() {
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        let program = MslProgram::parse(
            "vertex float4 vmain(float3 position [[position]], float4 tint [[attribute(0)]]) { \
             return float4(position.x, position.y, position.z, 1.0); } \
             fragment float4 fmain(float4 in [[stage_in]]) { return in; }",
        )
        .unwrap();
        let verts = [
            ([-0.75, -0.75, 0.0, 1.0], [1.0, 0.0, 0.0, 1.0]),
            ([0.75, -0.75, 0.0, 1.0], [0.0, 1.0, 0.0, 1.0]),
            ([0.0, 0.75, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]),
        ];
        let (rgba, depth) = blank([0.0, 0.0, 0.0, 0.0]);
        let vk = vulkan_scene(
            &dev, &program, &Uniforms::default(), &verts, &rgba, Some([0.0, 0.0, 0.0, 1.0]),
            &depth, Some(1.0), DepthState::LEGACY, None, None,
        );
        let cpu = cpu_scene(
            &program, &Uniforms::default(), &verts, &rgba, Some([0.0, 0.0, 0.0, 1.0]), &depth,
            Some(1.0), DepthState::LEGACY, None, None,
        );
        assert_scene_agrees(&vk, &cpu, &[(32, 32), (16, 48), (48, 48), (32, 16)]);
        let center = pixel(&vk.rgba, SCENE_W, 32, 32);
        assert!(center[0] > 40 && center[1] > 40 && center[2] > 40, "{center:?}");
    }

    #[test]
    fn scene_texture_sampling_matches_cpu() {
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        let program = MslProgram::parse(
            "vertex float4 vmain(float2 position [[position]], float4 uv [[attribute(0)]]) { \
             return float4(position.x, position.y, 0.0, 1.0); } \
             fragment float4 fmain(float4 in [[stage_in]], texture2d<float> tex [[texture(0)]], sampler s [[sampler(0)]]) { \
             return tex.sample(s, in.xy); }",
        )
        .unwrap();
        // 2x2 texels: red, green / blue, white (row 0 first).
        let tex_rgba: [u8; 16] = [
            255, 0, 0, 255, 0, 255, 0, 255, //
            0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let quad = [
            ([-1.0, -1.0, 0.0, 1.0], [0.0, 1.0, 0.0, 1.0]),
            ([1.0, -1.0, 0.0, 1.0], [1.0, 1.0, 0.0, 1.0]),
            ([1.0, 1.0, 0.0, 1.0], [1.0, 0.0, 0.0, 1.0]),
            ([-1.0, -1.0, 0.0, 1.0], [0.0, 1.0, 0.0, 1.0]),
            ([1.0, 1.0, 0.0, 1.0], [1.0, 0.0, 0.0, 1.0]),
            ([-1.0, 1.0, 0.0, 1.0], [0.0, 0.0, 0.0, 1.0]),
        ];
        let (rgba, depth) = blank([0.0, 0.0, 0.0, 0.0]);
        let tex = Some((2, 2, tex_rgba.as_slice()));
        let vk = vulkan_scene(
            &dev, &program, &Uniforms::default(), &quad, &rgba, Some([0.0, 0.0, 0.0, 1.0]),
            &depth, Some(1.0), DepthState::LEGACY, None, tex,
        );
        let cpu = cpu_scene(
            &program, &Uniforms::default(), &quad, &rgba, Some([0.0, 0.0, 0.0, 1.0]), &depth,
            Some(1.0), DepthState::LEGACY, None, tex,
        );
        assert_eq!(pixel(&vk.rgba, SCENE_W, 16, 16), [255, 0, 0, 255]);
        assert_eq!(pixel(&vk.rgba, SCENE_W, 48, 16), [0, 255, 0, 255]);
        assert_eq!(pixel(&vk.rgba, SCENE_W, 16, 48), [0, 0, 255, 255]);
        assert_eq!(pixel(&vk.rgba, SCENE_W, 48, 48), [255, 255, 255, 255]);
        assert_scene_agrees(&vk, &cpu, &[(16, 16), (48, 16), (16, 48), (48, 48)]);
    }

    #[test]
    fn scene_blend_and_depth_match_cpu() {
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        let program = MslProgram::parse(
            "vertex float4 vmain(float3 position [[position]]) { \
             return float4(position.x, position.y, position.z, 1.0); } \
             fragment float4 fmain(float4 in [[stage_in]], constant float4 *color [[buffer(0)]]) { return color; }",
        )
        .unwrap();
        let blend = BlendState {
            src_rgb: 4,
            dst_rgb: 5,
            src_alpha: 1,
            dst_alpha: 5,
        };
        let depth_state = DepthState {
            compare: 1,
            write: true,
        };
        let tri = |z: f32| {
            [
                ([-0.5, -0.5, z, 1.0], [1.0; 4]),
                ([0.5, -0.5, z, 1.0], [1.0; 4]),
                ([0.0, 0.5, z, 1.0], [1.0; 4]),
            ]
        };
        let (rgba, depth) = blank([0.0, 0.0, 0.0, 0.0]);
        // Pass 1: half-alpha red over blue clear, blended.
        let red = Uniforms {
            color: [1.0, 0.0, 0.0, 0.5],
            ..Uniforms::default()
        };
        let vk1 = vulkan_scene(
            &dev, &program, &red, &tri(0.5), &rgba, Some([0.0, 0.0, 1.0, 1.0]), &depth,
            Some(1.0), depth_state, Some(blend), None,
        );
        let cpu1 = cpu_scene(
            &program, &red, &tri(0.5), &rgba, Some([0.0, 0.0, 1.0, 1.0]), &depth, Some(1.0),
            depth_state, Some(blend), None,
        );
        // Half-alpha red over blue: [128, 0, 128] up to
        // UNORM rounding (lavapipe gives 127 on blue).
        let blended = pixel(&vk1.rgba, SCENE_W, 32, 32);
        assert!(
            (blended[0] as i32 - 128).abs() <= 1
                && blended[1] == 0
                && (blended[2] as i32 - 128).abs() <= 1
                && blended[3] == 255,
            "{blended:?}"
        );
        assert_scene_agrees(&vk1, &cpu1, &[(32, 32), (0, 0)]);
        // Pass 2: green farther (z 0.75) must lose the depth
        // test against pass 1's depth; nearer (z 0.25) wins.
        let green = Uniforms {
            color: [0.0, 1.0, 0.0, 1.0],
            ..Uniforms::default()
        };
        let vk_far = vulkan_scene(
            &dev, &program, &green, &tri(0.75), &vk1.rgba, None, &vk1.depth, None,
            depth_state, None, None,
        );
        assert_eq!(pixel(&vk_far.rgba, SCENE_W, 32, 32), blended);
        let vk_near = vulkan_scene(
            &dev, &program, &green, &tri(0.25), &vk1.rgba, None, &vk1.depth, None,
            depth_state, None, None,
        );
        assert_eq!(pixel(&vk_near.rgba, SCENE_W, 32, 32), [0, 255, 0, 255]);
        let cpu_near = cpu_scene(
            &program, &green, &tri(0.25), cpu1.pixels(), None, cpu1.depth(), None,
            depth_state, None, None,
        );
        assert_scene_agrees(&vk_near, &cpu_near, &[(32, 32), (0, 0), (32, 20)]);
    }

    #[test]
    fn compute_buffers_dispatch_matches_cpu_kernel() {
        use crate::compute::compile_kernel_to_spirv;
        use crate::msl::MslKernel;
        let source = "kernel void add_arrays(device const float *a [[buffer(0)]], device const float *b [[buffer(1)]], device float *out [[buffer(2)]], uint gid [[thread_position_in_grid]]) { out[gid] = a[gid] + b[gid]; }";
        let kernel = MslKernel::parse(source).unwrap();
        let spv = compile_kernel_to_spirv(&kernel).unwrap();
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        let a: Vec<f32> = (0..100).map(|i| i as f32).collect();
        let b: Vec<f32> = (0..100).map(|i| (i * 2) as f32).collect();
        let out_init = vec![0.0f32; 128];
        let out = dev
            .dispatch_compute_buffers(&spv, &[&a, &b, &out_init], 2, 100)
            .expect("vulkan compute dispatch");
        assert_eq!(out.len(), 100);
        for i in 0..100 {
            assert_eq!(out[i], (i * 3) as f32, "index {i}");
        }
    }

    #[test]
    fn depth_format_chain_prefers_d32_then_falls_back() {
        let all = DepthFormatSupport {
            d32_sfloat: true,
            d32_sfloat_s8_uint: true,
            d24_unorm_s8_uint: true,
            d16_unorm: true,
        };
        assert_eq!(select_depth_format(all), Some(DepthFormat::D32Sfloat));
        let no_d32 = DepthFormatSupport {
            d32_sfloat: false,
            ..all
        };
        assert_eq!(
            select_depth_format(no_d32),
            Some(DepthFormat::D32SfloatS8Uint)
        );
        let only_packed = DepthFormatSupport {
            d32_sfloat: false,
            d32_sfloat_s8_uint: false,
            ..all
        };
        assert_eq!(
            select_depth_format(only_packed),
            Some(DepthFormat::D24UnormS8Uint)
        );
        let only_d16 = DepthFormatSupport {
            d16_unorm: true,
            ..DepthFormatSupport::default()
        };
        assert_eq!(select_depth_format(only_d16), Some(DepthFormat::D16Unorm));
        assert_eq!(select_depth_format(DepthFormatSupport::default()), None);
    }

    #[test]
    fn depth_encode_decode_roundtrips_per_format() {
        let values = [0.0f32, 0.25, 0.5, 0.75, 1.0];
        for format in [
            DepthFormat::D32Sfloat,
            DepthFormat::D32SfloatS8Uint,
            DepthFormat::D24UnormS8Uint,
            DepthFormat::D16Unorm,
        ] {
            let raw = encode_depth(format, &values);
            assert_eq!(raw.len(), values.len() * format.bytes_per_texel());
            let back = decode_depth(format, &raw, values.len());
            let tolerance = match format {
                DepthFormat::D24UnormS8Uint => 1.0 / 16_777_215.0,
                DepthFormat::D16Unorm => 1.0 / 65_535.0,
                _ => 0.0,
            };
            for (want, got) in values.iter().zip(back.iter()) {
                assert!(
                    (want - got).abs() <= tolerance,
                    "{format:?}: want {want}, got {got}"
                );
            }
        }
    }

    #[test]
    fn capability_verdicts_and_compact_shape() {
        let above_floor = DriverFeatures {
            calibrated_timestamps: true,
            ..DriverFeatures::full_floor()
        };
        let full = GpuCapabilityReport::from_device(
            "Test GPU".to_string(),
            (1, 3),
            DepthFormatSupport {
                d32_sfloat: true,
                ..DepthFormatSupport::default()
            },
            above_floor,
            DriverIdentity {
                driver_id: DriverId::QUALCOMM_PROPRIETARY,
                driver_name: "Qualcomm".to_string(),
            },
            EffectiveDriver::System,
            FetchSupport::default(),
            vec![CreationExtension::CalibratedTimestampsExt],
        );
        assert_eq!(full.verdict, GpuVerdict::Full);
        assert_eq!(
            full.compact(),
            "device=Test GPU;vulkan=1.3;d32=1;verdict=ready;depth=D32_SFLOAT;detail=full;floor=pass;tier=full;optional=none;driver=system;driverid=qualcomm-proprietary;workarounds=adreno840-flexrender-two-subpass;timing=calibrated;fetch=none;roa=0;tile=0;ext=VK_EXT_calibrated_timestamps;psb=missing:bufferDeviceAddress,physicalStorageBuffer"
        );

        let packed = GpuCapabilityReport::from_device(
            "Test GPU".to_string(),
            (1, 1),
            DepthFormatSupport {
                d24_unorm_s8_uint: true,
                ..DepthFormatSupport::default()
            },
            DriverFeatures::full_floor(),
            DriverIdentity::default(),
            EffectiveDriver::System,
            FetchSupport::default(),
            Vec::new(),
        );
        assert!(matches!(packed.verdict, GpuVerdict::Limited(_)));
        let packed_compact = packed.compact();
        // Reduced depth precision still renders on the GPU:
        // the launcher verdict is ready, d32 reads 0. Missing
        // calibrated timestamps read as untimed, not limited.
        assert!(packed_compact.contains("vulkan=1.1;d32=0;verdict=ready;"));
        assert!(packed_compact.contains("depth=D24_UNORM_S8_UINT;"));
        assert!(packed_compact.contains("detail=limited:depth precision reduced"));
        assert!(packed_compact
            .contains("floor=pass;tier=full;optional=none;driver=system;driverid=unknown;workarounds=none;timing=untimed"));

        let none = GpuCapabilityReport::from_device(
            "Test GPU".to_string(),
            (1, 0),
            DepthFormatSupport::default(),
            DriverFeatures::full_floor(),
            DriverIdentity::default(),
            EffectiveDriver::System,
            FetchSupport::default(),
            Vec::new(),
        );
        assert_eq!(none.depth_format, None);
        assert!(none
            .compact()
            .contains("vulkan=1.0;d32=0;verdict=limited;depth=none;"));

        let unavailable = GpuCapabilityReport::unavailable();
        assert_eq!(unavailable.verdict, GpuVerdict::Unavailable);
        assert!(unavailable
            .compact()
            .contains("vulkan=none;d32=0;verdict=limited;depth=none;detail=unavailable"));
    }

    #[test]
    fn below_floor_report_names_missing_features_and_limits() {
        // The Adreno 740 vendor-driver shape: every floor
        // feature absent, depth support present. The floor
        // gate, not depth, decides the verdict.
        let below_floor = DriverFeatures {
            calibrated_timestamps: true,
            ..DriverFeatures::default()
        };
        let report = GpuCapabilityReport::from_device(
            "Adreno 740".to_string(),
            (1, 3),
            DepthFormatSupport {
                d32_sfloat: true,
                ..DepthFormatSupport::default()
            },
            below_floor,
            DriverIdentity::default(),
            EffectiveDriver::CpuFallback,
            FetchSupport::default(),
            vec![CreationExtension::CalibratedTimestampsExt],
        );
        assert!(!report.floor.meets_floor());
        assert_eq!(report.floor.tier, FloorTier::BelowFloor);
        // Default features also carry an unqueried (0)
        // workgroup limit, named as a shortfall.
        assert_eq!(
            report.floor.missing_names(),
            "shaderInt64,shaderOutputLayer,shaderOutputViewportIndex,largePoints,nullDescriptor,maxComputeWorkGroupInvocations<64"
        );
        assert!(matches!(report.verdict, GpuVerdict::Limited(_)));
        let compact = report.compact();
        assert!(compact.contains("verdict=limited;"));
        assert!(compact.contains("detail=limited:below Vulkan floor (missing shaderInt64"));
        assert!(compact.contains(
            "floor=fail:shaderInt64,shaderOutputLayer,shaderOutputViewportIndex,largePoints,nullDescriptor,maxComputeWorkGroupInvocations<64;tier=none;optional=missing:robustImageAccess2,shaderClipDistance,shaderTessellationAndGeometryPointSize,multiViewport,vertexPipelineStoresAndAtomics,logicOp,dualSrcBlend;driver=cpu;driverid=unknown;workarounds=none;timing=calibrated"
        ));

        // The same device through Turnip (floor cleared,
        // calibrated timestamps absent on the KGSL path)
        // renders on the GPU, untimed.
        let turnip = GpuCapabilityReport::from_device(
            "Adreno 740".to_string(),
            (1, 3),
            DepthFormatSupport {
                d32_sfloat: true,
                ..DepthFormatSupport::default()
            },
            DriverFeatures::full_floor(),
            DriverIdentity {
                driver_id: DriverId::MESA_TURNIP,
                driver_name: "turnip".to_string(),
            },
            EffectiveDriver::Turnip,
            FetchSupport::default(),
            Vec::new(),
        );
        assert_eq!(turnip.verdict, GpuVerdict::Full);
        assert!(turnip.compact().contains(
            "verdict=ready;depth=D32_SFLOAT;detail=full;floor=pass;tier=full;optional=none;driver=turnip;driverid=mesa-turnip;workarounds=none;timing=untimed"
        ));
    }

    #[test]
    fn mali_report_renders_with_optional_misses_named() {
        // The Mali shape: required tier complete, optional
        // tier absent. The device renders on GPU (verdict
        // ready), the floor passes, and the optional misses
        // are named in their own field and in the detail.
        let mali = DriverFeatures {
            robust_image_access2: false,
            shader_clip_distance: false,
            shader_tessellation_and_geometry_point_size: false,
            multi_viewport: false,
            vertex_pipeline_stores_and_atomics: false,
            ..DriverFeatures::full_floor()
        };
        let report = GpuCapabilityReport::from_device(
            "Mali-G715".to_string(),
            (1, 3),
            DepthFormatSupport {
                d32_sfloat: true,
                ..DepthFormatSupport::default()
            },
            mali,
            DriverIdentity {
                driver_id: DriverId::ARM_PROPRIETARY,
                driver_name: "ARM".to_string(),
            },
            EffectiveDriver::System,
            FetchSupport::default(),
            Vec::new(),
        );
        assert!(report.floor.meets_floor());
        assert!(matches!(report.verdict, GpuVerdict::Limited(_)));
        let compact = report.compact();
        assert!(compact.contains("verdict=ready;"), "{compact}");
        assert!(compact.contains("floor=pass;optional=missing:robustImageAccess2,shaderClipDistance,shaderTessellationAndGeometryPointSize,multiViewport,vertexPipelineStoresAndAtomics;"), "{compact}");
        assert!(compact.contains("detail=limited:optional Vulkan features absent (robustImageAccess2"), "{compact}");
        assert!(compact.contains("driverid=arm-proprietary;workarounds=none;"), "{compact}");

    }

    #[test]
    fn small_floor_report_distinguishes_tier_and_stays_ready() {
        // The Mali-G78 shape: layer output missing, 512
        // workgroup invocations, depth support present. The
        // GPU renders non-layered work, so the launcher
        // verdict is ready, but the report names the small
        // tier and the layered refusal instead of claiming
        // full capability.
        let mali = DriverFeatures {
            shader_output_layer: false,
            max_compute_workgroup_invocations: 512,
            ..DriverFeatures::full_floor()
        };
        let report = GpuCapabilityReport::from_device(
            "Mali-G78".to_string(),
            (1, 3),
            DepthFormatSupport {
                d32_sfloat: true,
                ..DepthFormatSupport::default()
            },
            mali,
            DriverIdentity::default(),
            EffectiveDriver::System,
            FetchSupport::default(),
            Vec::new(),
        );
        assert_eq!(report.floor.tier, FloorTier::Small);
        assert!(report.floor.gpu_usable());
        assert!(!report.floor.meets_floor());
        assert_eq!(report.floor.missing_names(), "shaderOutputLayer");
        let compact = report.compact();
        assert!(compact.contains("verdict=ready;"), "{compact}");
        assert!(
            compact.contains(
                "detail=limited:small Vulkan floor (missing shaderOutputLayer); draws needing a missing feature are refused"
            ),
            "{compact}"
        );
        assert!(
            compact.contains("floor=small:shaderOutputLayer;tier=small;optional=none;driver=system;"),
            "{compact}"
        );
    }

    #[test]
    fn adreno_618_shape_ready_on_small_tier() {
        // The device behind the 2026-12-12 "GPU limited"
        // report: Snapdragon 720G, Adreno 618, Vulkan 1.1.
        // Core floor present (shaderInt64, largePoints,
        // D32 depth); the 1.2 output features absent and
        // VK_EXT_shader_viewport_index_layer not offered.
        // The verdict is ready on the small tier, layered
        // draws refuse typed, and the missing features are
        // named for the GPU card.
        let features = DriverFeatures {
            shader_output_layer: false,
            shader_output_viewport_index: false,
            max_compute_workgroup_invocations: 256,
            ..DriverFeatures::full_floor()
        };
        let report = GpuCapabilityReport::from_device(
            "Adreno 618".to_string(),
            (1, 1),
            DepthFormatSupport {
                d32_sfloat: true,
                ..DepthFormatSupport::default()
            },
            features,
            DriverIdentity::default(),
            EffectiveDriver::System,
            FetchSupport::default(),
            Vec::new(),
        );
        assert_eq!(report.floor.tier, FloorTier::Small);
        assert!(report.floor.gpu_usable());
        let compact = report.compact();
        assert!(compact.contains("verdict=ready;"), "{compact}");
        assert!(compact.contains("depth=D32_SFLOAT;"), "{compact}");
        assert!(compact.contains("tier=small;"), "{compact}");
        assert!(
            compact.contains("floor=small:shaderOutputLayer,shaderOutputViewportIndex;"),
            "{compact}"
        );
        // Layered and viewport-indexed draws refuse typed;
        // base draws proceed.
        assert!(check_draw_requirements(
            &report.floor,
            DrawRequirements::BASE
        )
        .is_ok());
        assert!(matches!(
            check_draw_requirements(
                &report.floor,
                DrawRequirements {
                    shader_output_layer: true,
                    ..DrawRequirements::BASE
                }
            ),
            Err(DrawRefusal::LayeredRendering { .. })
        ));
        assert!(matches!(
            check_draw_requirements(
                &report.floor,
                DrawRequirements {
                    shader_output_viewport_index: true,
                    ..DrawRequirements::BASE
                }
            ),
            Err(DrawRefusal::MissingFeature {
                feature: crate::FloorFeature::ShaderOutputViewportIndex,
                ..
            })
        ));
    }

    #[test]
    fn viewport_index_layer_extension_shape_full_ready() {
        // Same 1.1 device with VK_EXT_shader_viewport_index_layer
        // offered: query_driver_features reads both outputs
        // as present, so the floor clears in full.
        let features = DriverFeatures {
            max_compute_workgroup_invocations: 256,
            ..DriverFeatures::full_floor()
        };
        let report = GpuCapabilityReport::from_device(
            "Adreno 618".to_string(),
            (1, 1),
            DepthFormatSupport {
                d32_sfloat: true,
                ..DepthFormatSupport::default()
            },
            features,
            DriverIdentity::default(),
            EffectiveDriver::System,
            FetchSupport::default(),
            Vec::new(),
        );
        assert_eq!(report.floor.tier, FloorTier::Full);
        assert_eq!(report.verdict, GpuVerdict::Full);
        assert!(report.compact().contains("verdict=ready;"));
        assert!(report.compact().contains("tier=full;"));
    }

    #[test]
    fn spirv_feature_scans_match_only_their_feature() {
        // OpDecorate %id BuiltIn ViewportIndex: (4<<16)|71, id, 11, 10.
        let viewport = [(4 << 16) | 71, 7, 11, 10];
        assert!(spirv_uses_viewport_index_output(&viewport));
        assert!(!spirv_uses_layer_output(&viewport));
        // OpCapability Int64: (2<<16)|17, 11.
        let int64 = [(2 << 16) | 17, 11];
        assert!(spirv_uses_int64(&int64));
        // OpCapability Shader (1) is not int64.
        let shader = [(2 << 16) | 17, 1];
        assert!(!spirv_uses_int64(&shader));
        assert!(!spirv_uses_int64(&spv_words(VERT_SPV)));
        assert!(!spirv_uses_viewport_index_output(&spv_words(FRAG_SPV)));
    }

    #[test]
    fn spirv_layer_output_scan_matches_only_layer_decoration() {
        // OpDecorate %id BuiltIn Layer: (4<<16)|71, id, 11, 9.
        let layer = [(4 << 16) | 71, 7, 11, 9];
        assert!(spirv_uses_layer_output(&layer));
        // BuiltIn ViewportIndex (10) is not layer output.
        let viewport = [(4 << 16) | 71, 7, 11, 10];
        assert!(!spirv_uses_layer_output(&viewport));
        // A non-BuiltIn decoration (Location, 30) never matches.
        let location = [(4 << 16) | 71, 7, 30, 9];
        assert!(!spirv_uses_layer_output(&location));
        // Built-in shaders in this crate write no layer output.
        assert!(!spirv_uses_layer_output(&spv_words(VERT_SPV)));
        assert!(!spirv_uses_layer_output(&spv_words(FRAG_SPV)));
        assert!(!spirv_uses_layer_output(&[]));
    }

    #[test]
    fn capability_report_extensions_derive_from_the_creation_list() {
        // Every creation extension has an ash name spelling
        // its floor-table name, so the name creation enables
        // and the name the table places cannot drift apart.
        for extension in CREATION_EXTENSIONS {
            assert_eq!(
                creation_extension_name(extension).to_str().unwrap(),
                extension.name(),
                "{}: ash name differs from the floor-table name",
                extension.name()
            );
            assert!(
                extension_placement(extension).is_some(),
                "{} has no floor-table placement",
                extension.name()
            );
        }
        assert!(floor_table_check().is_complete());

        let report = GpuCapabilityReport::from_device(
            "Test GPU".to_string(),
            (1, 3),
            DepthFormatSupport {
                d32_sfloat: true,
                ..DepthFormatSupport::default()
            },
            DriverFeatures::full_floor(),
            DriverIdentity::default(),
            EffectiveDriver::System,
            FetchSupport::default(),
            CREATION_EXTENSIONS.to_vec(),
        );
        assert_eq!(report.enabled_extensions, CREATION_EXTENSIONS.to_vec());
        assert_eq!(report.floor_table().len(), CREATION_EXTENSIONS.len());
        let compact = report.compact();
        for extension in CREATION_EXTENSIONS {
            assert!(
                compact.contains(extension.name()),
                "capability line misses {}: {compact}",
                extension.name()
            );
        }
        assert!(compact.contains(
            "ext=VK_EXT_calibrated_timestamps,VK_KHR_calibrated_timestamps,\
             VK_EXT_rasterization_order_attachment_access,VK_EXT_shader_tile_image,\
             VK_EXT_robustness2,VK_EXT_shader_viewport_index_layer,\
             VK_KHR_buffer_device_address,VK_EXT_buffer_device_address"
        ));

        let unavailable = GpuCapabilityReport::unavailable();
        assert!(unavailable.enabled_extensions.is_empty());
        assert!(unavailable.compact().contains("ext=none"));
    }

    #[test]
    fn lavapipe_capability_report_is_full_d32() {
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        let report = dev.capability_report();
        assert!(!report.device_name.is_empty());
        assert!(report.api_version.0 >= 1);
        assert_eq!(report.depth_format, Some(DepthFormat::D32Sfloat));
        // Full when lavapipe also carries the optional tier;
        // otherwise the limited verdict names the optional
        // misses while the required floor still passes.
        if report.floor.missing_optional.is_empty() {
            assert_eq!(report.verdict, GpuVerdict::Full);
        } else {
            assert!(matches!(report.verdict, GpuVerdict::Limited(_)));
        }
        // Lavapipe clears the translation floor on the system
        // driver; the timing mode follows the extension.
        assert!(
            report.floor.meets_floor(),
            "lavapipe missing floor features: {}",
            report.floor.missing_names()
        );
        assert_eq!(report.driver, EffectiveDriver::System);
        assert_eq!(dev.effective_driver(), EffectiveDriver::System);
        assert_eq!(dev.timing_mode(), timing_mode(&report.features));
        // The enabled set comes from the creation list and
        // every enabled extension is placed; enablement
        // follows the queried conditions exactly.
        assert!(floor_table_check().is_complete());
        for extension in &report.enabled_extensions {
            assert!(CREATION_EXTENSIONS.contains(extension));
            assert!(extension_placement(*extension).is_some());
        }
        let enabled = |extension: CreationExtension| {
            report.enabled_extensions.contains(&extension)
        };
        assert_eq!(
            enabled(CreationExtension::CalibratedTimestampsExt)
                || enabled(CreationExtension::CalibratedTimestampsKhr),
            report.timing == TimingMode::Calibrated
        );
        assert!(
            !(enabled(CreationExtension::CalibratedTimestampsExt)
                && enabled(CreationExtension::CalibratedTimestampsKhr)),
            "creation enables at most one calibrated-timestamps extension"
        );
        assert_eq!(
            enabled(CreationExtension::RasterizationOrderAttachmentAccess),
            report.fetch.rasterization_order_color
        );
        assert_eq!(
            enabled(CreationExtension::ShaderTileImage),
            report.fetch.tile.extension_present && report.fetch.tile.color_read_access
        );
    }

    #[test]
    fn creation_extension_ash_names_match_floor_table() {
        for ext in CREATION_EXTENSIONS {
            assert_eq!(
                creation_extension_name(ext).to_bytes(),
                ext.name().as_bytes(),
                "{ext:?}"
            );
        }
        assert!(crate::driver_floor::floor_table_check().is_complete());
    }

    #[test]
    fn psb_verdict_rides_the_capability_report() {
        let report = GpuCapabilityReport::from_device(
            "Test GPU".to_string(),
            (1, 3),
            DepthFormatSupport {
                d32_sfloat: true,
                ..DepthFormatSupport::default()
            },
            DriverFeatures::full_psb(),
            DriverIdentity::default(),
            EffectiveDriver::System,
            FetchSupport::default(),
            vec![CreationExtension::BufferDeviceAddressKhr],
        );
        assert!(report.psb.supported());
        assert!(report
            .compact()
            .contains("ext=VK_KHR_buffer_device_address;psb=supported"));
        // The floor table the report exposes places every
        // enabled extension.
        for ext in &report.enabled_extensions {
            assert!(report
                .floor_table()
                .iter()
                .any(|entry| entry.extension == *ext));
        }
    }

    #[test]
    fn psb_probe_dereferences_encoded_address_on_lavapipe() {
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        let report = dev.capability_report();
        // The report's PSB verdict is the gate evaluation of
        // its own features, and every enabled extension is
        // a creation extension.
        assert_eq!(report.psb, evaluate_psb_gate(&report.features));
        for ext in dev.enabled_extensions() {
            assert!(CREATION_EXTENSIONS.contains(ext));
        }
        match dev.run_psb_probe(64).expect("PSB probe runs or skips typed") {
            PsbProbeOutcome::Ran {
                output,
                encoded_address,
            } => {
                assert!(report.psb.supported());
                assert_ne!(encoded_address, 0);
                assert_eq!(encoded_address % 8, 0);
                let expected: Vec<u32> = (0..64u32).map(|i| i * 8 + 3).collect();
                assert_eq!(output, expected);
                eprintln!(
                    "psb probe: ran on {} (encoded address {encoded_address:#x})",
                    report.device_name
                );
            }
            PsbProbeOutcome::Skipped { gate } => {
                // Typed skip: the gate names the missing
                // feature and matches the report.
                assert!(!gate.supported());
                assert_eq!(gate, report.psb);
                eprintln!(
                    "psb probe: skipped on {} (missing {})",
                    report.device_name,
                    gate.missing_names()
                );
            }
        }
    }
}
