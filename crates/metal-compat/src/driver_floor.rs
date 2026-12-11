//! Vulkan driver floor gate and Turnip fallback selection.
//!
//! Some vendor Vulkan drivers sit below the floor the
//! Metal-to-Vulkan translation needs. The known case is the
//! Adreno 740 (Snapdragon 8 Gen 2): Qualcomm's driver lacks
//! `shaderInt64`, large point size, `shaderOutputLayer`, and
//! `shaderOutputViewportIndex`, so GPU rendering has to fall
//! back to the CPU rasterizer. Mesa's Turnip driver for the
//! same hardware clears the floor.
//!
//! Shape (iDroid PR #125 semantics, GPL-3.0 oracle only; see
//! `docs/reference/idroid.md`, round 7, and
//! `docs/reference/turnip-driver-fallback.md`):
//!
//! - The floor is evaluated explicitly from queried device
//!   features and produces a typed verdict naming every
//!   missing feature. Nothing is inferred from the device
//!   name.
//! - The floor has two tiers. The full floor requires every
//!   feature below plus at least
//!   [`MIN_WORKGROUP_INVOCATIONS`] compute workgroup
//!   invocations. The small floor drops `shaderOutputLayer`
//!   and keeps the same workgroup minimum: a device missing
//!   only layer output (the Mali-G78 / Pixel 6 shape) still
//!   GPU-renders every non-layered draw, while draws and
//!   pipelines that need layered rendering are refused typed
//!   ([`check_draw_requirements`]) instead of silently
//!   mis-rendering. Any other missing feature, or a workgroup
//!   limit under the minimum, is below both floors and falls
//!   back to the CPU rasterizer. (iDroid 4d6d72d, #346,
//!   GPL-3.0 oracle only; see `docs/reference/idroid.md`,
//!   round 26.)
//! - `VK_EXT_calibrated_timestamps` is optional, never part
//!   of the floor. Turnip on KGSL reads calibration through
//!   `IOCTL_KGSL_READ_CALIBRATED_TIMESTAMPS`, absent on some
//!   vendor kernels; without it, command buffers run untimed
//!   (host-clock frame pacing) instead of failing the floor.
//! - The driver that last passed the floor is persisted in a
//!   selection record (`gpu-driver` in the app files
//!   directory). Startup reads the record first and tries
//!   that driver before the other; a passing attempt rewrites
//!   the record. A device above the floor on its system
//!   driver is unchanged.
//! - Turnip loads in-process through libadrenotools, no
//!   root: a shim with soname `libvulkan.so.1` is opened
//!   before the runtime loads Vulkan, and the shim opens the
//!   system loader through libadrenotools so Android's loader
//!   still provides the swapchain. Bundling the Turnip
//!   binaries is a packaging step outside this module; the
//!   selection record and [`turnip_loader_path`] gate the
//!   attempt, so packaging only adds the `.so` files.
//! - `TU_DEBUG=noubwc` is the default on every device. The
//!   UBWC flag hint (`TPL1_DBG_ECO_CNTL1.TP_UBWC_FLAG_HINT`)
//!   must match across every driver on the device and the app
//!   cannot read the firmware's setting; uncompressed buffers
//!   do not depend on the hint, while Mesa's default corrupts
//!   cross-driver reads (diamond black dots under
//!   SurfaceFlinger compositing). A device with known
//!   firmware opts back in by setting `TU_DEBUG` itself; an
//!   existing value is never overwritten.
//!
//! This module is arch-independent and has no dependencies:
//! `vulkan.rs` queries the real device, converts the result
//! into [`DriverFeatures`], and drives the attempt loop.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// File name of the libadrenotools shim the Turnip load path
/// opens. The shim carries the Vulkan loader soname so the
/// runtime's loader resolution reaches it first; inside, it
/// opens the system loader through libadrenotools.
pub const TURNIP_SHIM_FILE_NAME: &str = "libvulkan.so.1";
/// File name of the Mesa Turnip driver binary the packaging
/// step ships (about 8.5 MB for Adreno 7xx builds).
pub const TURNIP_DRIVER_FILE_NAME: &str = "libvulkan_freedreno.so";
/// File name of the libadrenotools helper the shim links.
pub const ADRENOTOOLS_FILE_NAME: &str = "libadrenotools.so";

/// `TU_DEBUG` value applied before Turnip loads when the
/// environment does not already carry one.
pub const TURNIP_DEBUG_DEFAULT: &str = "noubwc";

/// Workgroup size the translation's compute kernels use.
/// A driver whose `maxComputeWorkGroupInvocations` is
/// under this cannot run the kernels at all; anything at
/// or above it renders, with larger guest dispatches
/// refused per dispatch instead of gating the whole GPU.
pub const KERNEL_WORKGROUP_SIZE: u32 = 64;

/// Historical full-tier workgroup reference (the Mali-G78
/// reports exactly 512). Kept for report wording; the tier
/// gate itself is [`KERNEL_WORKGROUP_SIZE`].
pub const MIN_WORKGROUP_INVOCATIONS: u32 = 512;

/// Device features the floor gate reads. `vulkan.rs` fills
/// this from `VkPhysicalDeviceFeatures`,
/// `VkPhysicalDeviceVulkan12Features` (or the
/// `VK_EXT_shader_viewport_index_layer` feature struct on
/// pre-1.2 devices), `VkPhysicalDeviceLimits`, and the
/// device extension list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DriverFeatures {
    /// `VkPhysicalDeviceFeatures.shaderInt64`.
    pub shader_int64: bool,
    /// `shaderOutputLayer` (Vulkan 1.2 core feature).
    pub shader_output_layer: bool,
    /// `shaderOutputViewportIndex` (Vulkan 1.2 core feature).
    pub shader_output_viewport_index: bool,
    /// `VkPhysicalDeviceFeatures.largePoints`: point size
    /// above 1.0, which Metal point primitives require.
    pub large_points: bool,
    /// `VkPhysicalDeviceLimits.maxComputeWorkGroupInvocations`.
    /// Zero (the default) means unqueried and counts as a
    /// shortfall: the gate never assumes a limit the driver
    /// did not report.
    pub max_compute_workgroup_invocations: u32,
    /// `VK_EXT_calibrated_timestamps` (or its KHR promotion)
    /// is present. Optional; see [`TimingMode`].
    pub calibrated_timestamps: bool,
}

impl DriverFeatures {
    /// Every floor feature present, workgroup limit exactly
    /// at the floor minimum. Calibrated timestamps are not
    /// part of the floor and stay false here.
    pub fn full_floor() -> Self {
        Self {
            shader_int64: true,
            shader_output_layer: true,
            shader_output_viewport_index: true,
            large_points: true,
            max_compute_workgroup_invocations: MIN_WORKGROUP_INVOCATIONS,
            calibrated_timestamps: false,
        }
    }
}

/// One feature the translation floor requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloorFeature {
    ShaderInt64,
    ShaderOutputLayer,
    ShaderOutputViewportIndex,
    LargePoints,
}

impl FloorFeature {
    /// The Vulkan feature name, as logs and the capability
    /// line spell it.
    pub fn name(self) -> &'static str {
        match self {
            Self::ShaderInt64 => "shaderInt64",
            Self::ShaderOutputLayer => "shaderOutputLayer",
            Self::ShaderOutputViewportIndex => "shaderOutputViewportIndex",
            Self::LargePoints => "largePoints",
        }
    }

    fn present(self, features: &DriverFeatures) -> bool {
        match self {
            Self::ShaderInt64 => features.shader_int64,
            Self::ShaderOutputLayer => features.shader_output_layer,
            Self::ShaderOutputViewportIndex => features.shader_output_viewport_index,
            Self::LargePoints => features.large_points,
        }
    }
}

/// The floor features, in report order.
pub const FLOOR_FEATURES: [FloorFeature; 4] = [
    FloorFeature::ShaderInt64,
    FloorFeature::ShaderOutputLayer,
    FloorFeature::ShaderOutputViewportIndex,
    FloorFeature::LargePoints,
];

/// Which floor tier a driver clears.
///
/// The floor splits in two. The core floor
/// (`shaderInt64`, `largePoints`, workgroup limit at or
/// above the kernel size) gates the GPU path itself: a
/// driver under it renders on the CPU. The layer and
/// viewport-index outputs gate only the draws that use
/// them: a driver missing just those renders everything
/// else on the GPU, and layered or viewport-indexed draws
/// refuse typed per draw (see [`check_draw_requirements`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloorTier {
    /// Every floor feature present: all GPU rendering is
    /// available.
    Full,
    /// Core floor met; `shaderOutputLayer` and/or
    /// `shaderOutputViewportIndex` missing: GPU rendering
    /// proceeds, draws needing a missing output refuse
    /// typed.
    Small,
    /// Core floor missed (`shaderInt64` or `largePoints`
    /// absent, or the workgroup limit under the kernel
    /// size): no GPU rendering, the CPU rasterizer takes
    /// over.
    BelowFloor,
}

impl FloorTier {
    /// Tier name for logs and the capability line.
    pub fn name(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Small => "small",
            Self::BelowFloor => "none",
        }
    }

    /// True when the GPU renders at all (full or small).
    pub fn gpu_usable(self) -> bool {
        self != Self::BelowFloor
    }
}

/// Typed result of evaluating one driver against the floor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FloorEvaluation {
    /// Floor features the driver lacks against the full
    /// floor, in report order. Empty on the full tier;
    /// exactly `[ShaderOutputLayer]` on the small tier.
    pub missing: Vec<FloorFeature>,
    /// The tier the driver clears.
    pub tier: FloorTier,
    /// The workgroup limit the evaluation read, echoed so
    /// reports can name a shortfall without re-querying.
    pub max_compute_workgroup_invocations: u32,
}

impl FloorEvaluation {
    /// True only on the full tier.
    pub fn meets_floor(&self) -> bool {
        self.tier == FloorTier::Full
    }

    /// True when the driver clears either tier and the GPU
    /// renders (layered work still refused on the small
    /// tier).
    pub fn gpu_usable(&self) -> bool {
        self.tier.gpu_usable()
    }

    /// `(have, need)` when the workgroup limit is under the
    /// kernel workgroup size, else `None`.
    pub fn workgroup_shortfall(&self) -> Option<(u32, u32)> {
        (self.max_compute_workgroup_invocations < KERNEL_WORKGROUP_SIZE).then_some((
            self.max_compute_workgroup_invocations,
            KERNEL_WORKGROUP_SIZE,
        ))
    }

    /// True when `feature` is present on this driver.
    pub fn has(&self, feature: FloorFeature) -> bool {
        !self.missing.contains(&feature)
    }

    /// Comma-joined missing item names for logs and the
    /// capability line: the missing full-floor features,
    /// plus `maxComputeWorkGroupInvocations<64` when the
    /// workgroup limit falls under the kernel size. Empty
    /// only on the full tier.
    pub fn missing_names(&self) -> String {
        let mut names: Vec<String> = self.missing.iter().map(|f| f.name().to_string()).collect();
        if self.workgroup_shortfall().is_some() {
            names.push(format!(
                "maxComputeWorkGroupInvocations<{KERNEL_WORKGROUP_SIZE}"
            ));
        }
        names.join(",")
    }
}

/// Evaluate `features` against the floor tiers. Pure: the
/// verdict depends only on the feature set. Calibrated
/// timestamps never affect the outcome. Missing only the
/// layer/viewport outputs lands on the small tier
/// (per-draw refusals); missing a core feature
/// (`shaderInt64`, `largePoints`) or a workgroup limit
/// under the kernel size is below floor.
pub fn evaluate_floor(features: &DriverFeatures) -> FloorEvaluation {
    let missing: Vec<FloorFeature> = FLOOR_FEATURES
        .iter()
        .copied()
        .filter(|f| !f.present(features))
        .collect();
    let workgroups_ok = features.max_compute_workgroup_invocations >= KERNEL_WORKGROUP_SIZE;
    let core_ok = workgroups_ok
        && features.shader_int64
        && features.large_points;
    let tier = if missing.is_empty() && workgroups_ok {
        FloorTier::Full
    } else if core_ok {
        FloorTier::Small
    } else {
        FloorTier::BelowFloor
    };
    FloorEvaluation {
        missing,
        tier,
        max_compute_workgroup_invocations: features.max_compute_workgroup_invocations,
    }
}

/// What one draw, pipeline, or dispatch needs from the
/// floor. The current GPU paths render single-layer
/// framebuffers with shaders that use none of the floor
/// features, so they pass [`DrawRequirements::BASE`]; a
/// path that needs a feature declares it here and a driver
/// missing that feature refuses the draw typed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DrawRequirements {
    /// The shader writes the layer output
    /// (`shaderOutputLayer`, SPIR-V `Layer` built-in).
    pub shader_output_layer: bool,
    /// The framebuffer binds layered attachments (image
    /// array layers above 1, or a framebuffer layer count
    /// above 1).
    pub layered_framebuffer: bool,
    /// The shader writes the viewport-index output
    /// (`shaderOutputViewportIndex`, SPIR-V
    /// `ViewportIndex` built-in).
    pub shader_output_viewport_index: bool,
    /// The shader uses 64-bit integers (`shaderInt64`,
    /// SPIR-V `Int64` capability).
    pub shader_int64: bool,
    /// Point primitives larger than one pixel
    /// (`largePoints`).
    pub large_points: bool,
    /// Compute workgroup invocations the dispatch needs;
    /// 0 for non-compute work.
    pub workgroup_invocations: u32,
}

impl DrawRequirements {
    /// Base rendering the translation emits today: no
    /// floor feature needed.
    pub const BASE: Self = Self {
        shader_output_layer: false,
        layered_framebuffer: false,
        shader_output_viewport_index: false,
        shader_int64: false,
        large_points: false,
        workgroup_invocations: 0,
    };

    /// Single-layer rendering (kept name for existing
    /// callers): same as [`DrawRequirements::BASE`].
    pub const NON_LAYERED: Self = Self::BASE;

    /// True when the draw needs layered rendering support.
    pub fn needs_layered_rendering(&self) -> bool {
        self.shader_output_layer || self.layered_framebuffer
    }
}

/// Typed refusal of a draw the selected driver cannot
/// render. The caller falls back (CPU rasterizer for that
/// work, or a named guest error) instead of the draw
/// silently mis-rendering without the missing feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawRefusal {
    /// Layered rendering was requested on a driver without
    /// `shaderOutputLayer`.
    LayeredRendering {
        tier: FloorTier,
        shader_output_layer: bool,
        layered_framebuffer: bool,
    },
    /// The draw needs a floor feature this driver lacks.
    MissingFeature {
        tier: FloorTier,
        feature: FloorFeature,
    },
    /// The dispatch needs more workgroup invocations than
    /// the driver allows.
    WorkgroupTooSmall { have: u32, need: u32 },
}

impl std::fmt::Display for DrawRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LayeredRendering {
                tier,
                shader_output_layer,
                layered_framebuffer,
            } => {
                let mut needs = Vec::new();
                if *shader_output_layer {
                    needs.push("shader output layer");
                }
                if *layered_framebuffer {
                    needs.push("layered framebuffer attachments");
                }
                write!(
                    f,
                    "layered rendering refused on {} GPU floor (missing shaderOutputLayer; draw needs {})",
                    tier.name(),
                    needs.join(" and ")
                )
            }
            Self::MissingFeature { tier, feature } => write!(
                f,
                "draw refused on {} GPU floor (missing {}; draw needs it)",
                tier.name(),
                feature.name()
            ),
            Self::WorkgroupTooSmall { have, need } => write!(
                f,
                "compute dispatch refused (needs {need} workgroup invocations, driver allows {have})"
            ),
        }
    }
}

impl std::error::Error for DrawRefusal {}

/// Gate one draw, pipeline, or dispatch on the evaluated
/// floor. A draw passes when every feature it declares is
/// present and its workgroup fits; anything else refuses
/// typed naming the missing piece. Below floor (workgroup
/// under the kernel size) compute refuses here too, so the
/// verdict stays typed if a caller reaches the GPU path.
pub fn check_draw_requirements(
    floor: &FloorEvaluation,
    requirements: DrawRequirements,
) -> Result<(), DrawRefusal> {
    if requirements.needs_layered_rendering() && !floor.has(FloorFeature::ShaderOutputLayer) {
        return Err(DrawRefusal::LayeredRendering {
            tier: floor.tier,
            shader_output_layer: requirements.shader_output_layer,
            layered_framebuffer: requirements.layered_framebuffer,
        });
    }
    for (needed, feature) in [
        (
            requirements.shader_output_viewport_index,
            FloorFeature::ShaderOutputViewportIndex,
        ),
        (requirements.shader_int64, FloorFeature::ShaderInt64),
        (requirements.large_points, FloorFeature::LargePoints),
    ] {
        if needed && !floor.has(feature) {
            return Err(DrawRefusal::MissingFeature {
                tier: floor.tier,
                feature,
            });
        }
    }
    if requirements.workgroup_invocations > floor.max_compute_workgroup_invocations {
        return Err(DrawRefusal::WorkgroupTooSmall {
            have: floor.max_compute_workgroup_invocations,
            need: requirements.workgroup_invocations,
        });
    }
    Ok(())
}

/// How GPU timestamps are handled on the selected driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimingMode {
    /// `VK_EXT_calibrated_timestamps` is available: GPU
    /// timestamps calibrate against the host clock domain.
    Calibrated,
    /// No calibrated timestamps: command buffers run
    /// untimed and frame pacing uses the host clock. This
    /// degrades timing precision; it never fails the floor
    /// or blocks rendering.
    Untimed,
}

impl TimingMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Calibrated => "calibrated",
            Self::Untimed => "untimed",
        }
    }
}

/// Timing mode for a driver with `features`. Missing
/// calibrated timestamps degrade to [`TimingMode::Untimed`].
pub fn timing_mode(features: &DriverFeatures) -> TimingMode {
    if features.calibrated_timestamps {
        TimingMode::Calibrated
    } else {
        TimingMode::Untimed
    }
}

/// A Vulkan driver the runtime can attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverChoice {
    /// The platform Vulkan loader and vendor driver.
    System,
    /// Mesa Turnip loaded in-process via libadrenotools.
    Turnip,
}

impl DriverChoice {
    pub fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Turnip => "turnip",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "system" => Some(Self::System),
            "turnip" => Some(Self::Turnip),
            _ => None,
        }
    }

    pub fn other(self) -> Self {
        match self {
            Self::System => Self::Turnip,
            Self::Turnip => Self::System,
        }
    }
}

/// The driver the runtime ends up rendering with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectiveDriver {
    System,
    Turnip,
    /// No attempted driver cleared either floor tier
    /// (below-floor system driver and Turnip absent or also
    /// below the floor): rendering falls back to the CPU
    /// rasterizer. A small-tier driver is not a CPU
    /// fallback: it renders non-layered work on the GPU.
    CpuFallback,
}

impl EffectiveDriver {
    pub fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Turnip => "turnip",
            Self::CpuFallback => "cpu",
        }
    }

    /// True when rendering stays on the CPU rasterizer
    /// because no attempted driver cleared the floor.
    pub fn is_cpu_fallback(self) -> bool {
        self == Self::CpuFallback
    }
}

impl From<DriverChoice> for EffectiveDriver {
    fn from(choice: DriverChoice) -> Self {
        match choice {
            DriverChoice::System => Self::System,
            DriverChoice::Turnip => Self::Turnip,
        }
    }
}

/// Startup attempt order: the persisted working driver
/// first, then the other. With no record, the system driver
/// goes first, so an above-floor device never touches
/// Turnip.
pub fn attempt_order(persisted: Option<DriverChoice>) -> [DriverChoice; 2] {
    match persisted {
        Some(choice) => [choice, choice.other()],
        None => [DriverChoice::System, DriverChoice::Turnip],
    }
}

/// Outcome of the driver selection: what renders, at which
/// tier, and what the selection record should hold
/// afterwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverDecision {
    pub effective: EffectiveDriver,
    /// Floor tier of the winning driver; `BelowFloor` on a
    /// CPU fallback.
    pub tier: FloorTier,
    /// The driver to persist as the working choice. `None`
    /// when no driver cleared either tier: a failing driver
    /// is never recorded, and an older record stays
    /// untouched so a later boot (new firmware, Turnip
    /// packaged) retries the same order.
    pub persist: Option<DriverChoice>,
}

/// Decide the effective driver from both evaluations,
/// honoring [`attempt_order`]: the first attempted driver
/// on the full tier wins; when no attempt reaches the full
/// tier, the first attempted small-tier driver wins (it
/// GPU-renders non-layered work, with layered draws refused
/// typed). `turnip` is `None` when the Turnip binaries are
/// not packaged or failed to load.
pub fn decide_driver(
    persisted: Option<DriverChoice>,
    system: &FloorEvaluation,
    turnip: Option<&FloorEvaluation>,
) -> DriverDecision {
    let evaluation = |choice: DriverChoice| match choice {
        DriverChoice::System => Some(system),
        DriverChoice::Turnip => turnip,
    };
    for choice in attempt_order(persisted) {
        if let Some(evaluation) = evaluation(choice) {
            if evaluation.tier == FloorTier::Full {
                return DriverDecision {
                    effective: choice.into(),
                    tier: FloorTier::Full,
                    persist: Some(choice),
                };
            }
        }
    }
    for choice in attempt_order(persisted) {
        if let Some(evaluation) = evaluation(choice) {
            if evaluation.tier == FloorTier::Small {
                return DriverDecision {
                    effective: choice.into(),
                    tier: FloorTier::Small,
                    persist: Some(choice),
                };
            }
        }
    }
    DriverDecision {
        effective: EffectiveDriver::CpuFallback,
        tier: FloorTier::BelowFloor,
        persist: None,
    }
}

/// Where the selection record lives when the caller does not
/// pick a path: `$IOS_RUNTIME_GPU_DRIVER`, else
/// `$IOS_RUNTIME_CACHE_DIR/gpu-driver`, else a file in the
/// system temp directory. The Android launcher should set
/// `IOS_RUNTIME_CACHE_DIR` to the app's files directory (the
/// same contract the pipeline cache uses) so the record
/// persists with the app's data.
pub fn default_driver_record_path() -> PathBuf {
    if let Ok(p) = std::env::var("IOS_RUNTIME_GPU_DRIVER") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    if let Ok(dir) = std::env::var("IOS_RUNTIME_CACHE_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("gpu-driver");
        }
    }
    std::env::temp_dir().join("ios-runtime-gpu-driver")
}

/// Read the persisted driver choice. The record holds one
/// `driver=<system|turnip>` line; a bare `system`/`turnip`
/// token line is accepted too, unknown lines are ignored,
/// and anything unreadable or unrecognized reads as no
/// record. A bad record costs one system-first attempt,
/// never a failed launch.
pub fn read_driver_selection(path: &Path) -> Option<DriverChoice> {
    let text = fs::read_to_string(path).ok()?;
    parse_driver_selection(&text)
}

fn parse_driver_selection(text: &str) -> Option<DriverChoice> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(value) = line.strip_prefix("driver=") {
            if let Some(choice) = DriverChoice::parse(value) {
                return Some(choice);
            }
            continue;
        }
        if let Some(choice) = DriverChoice::parse(line) {
            return Some(choice);
        }
    }
    None
}

/// Persist `choice` as the working driver. Atomic replace
/// (write `*.tmp`, fsync, rename, fsync the directory), so a
/// kill mid-write leaves either the old record or the new
/// one, never a torn file.
pub fn write_driver_selection(path: &Path, choice: DriverChoice) -> io::Result<()> {
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(".tmp");
    let tmp_path = PathBuf::from(tmp_name);
    {
        let mut file = File::create(&tmp_path)?;
        writeln!(file, "driver={}", choice.name())?;
        file.sync_all()?;
    }
    fs::rename(&tmp_path, path)?;
    fsync_dir(path);
    Ok(())
}

#[cfg(unix)]
fn fsync_dir(path: &Path) {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Ok(dir) = File::open(parent) {
                let _ = dir.sync_all();
            }
        }
    }
}

#[cfg(not(unix))]
fn fsync_dir(_path: &Path) {}

/// Resolve the Turnip shim to load: an explicit path wins,
/// else the shim name inside the app's native library
/// directory. Returns the path only when the file exists,
/// so an unpackaged build never attempts the Turnip load.
pub fn resolve_turnip_loader(
    explicit: Option<PathBuf>,
    native_lib_dir: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(path) = explicit {
        if path.is_file() {
            return Some(path);
        }
    }
    let candidate = native_lib_dir?.join(TURNIP_SHIM_FILE_NAME);
    candidate.is_file().then_some(candidate)
}

/// The Turnip shim for this process: `$IOS_RUNTIME_TURNIP_LOADER`
/// when set, else `$IOS_RUNTIME_NATIVE_LIB_DIR/libvulkan.so.1`.
/// The launcher sets the native library directory to the
/// app's `nativeLibraryDir`; the packaging step drops
/// `libvulkan.so.1` (shim), `libvulkan_freedreno.so`
/// (Turnip), and `libadrenotools.so` there.
pub fn turnip_loader_path() -> Option<PathBuf> {
    let explicit = std::env::var_os("IOS_RUNTIME_TURNIP_LOADER")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let native_lib_dir = std::env::var_os("IOS_RUNTIME_NATIVE_LIB_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    resolve_turnip_loader(explicit, native_lib_dir)
}

/// The `TU_DEBUG` value Turnip should run with: an existing
/// non-empty value wins (per-device UBWC opt-in where the
/// firmware hint is known), otherwise `noubwc`.
pub fn resolve_tu_debug(existing: Option<&str>) -> String {
    match existing {
        Some(value) if !value.trim().is_empty() => value.to_string(),
        _ => TURNIP_DEBUG_DEFAULT.to_string(),
    }
}

/// Apply the Turnip environment defaults. Call before the
/// Turnip loader is opened; Mesa reads `TU_DEBUG` at driver
/// initialization. An existing `TU_DEBUG` is left untouched.
pub fn apply_turnip_env_defaults() {
    let resolved = resolve_tu_debug(std::env::var("TU_DEBUG").ok().as_deref());
    std::env::set_var("TU_DEBUG", resolved);
}

/// Guest environment variable that keeps Core Animation
/// off its asynchronous layer path.
pub const CA_DISABLE_ASYNCHRONOUS: &str = "CA_DISABLE_ASYNCHRONOUS";

/// The `CA_DISABLE_ASYNCHRONOUS` value for a guest process
/// environment, or `None` when the variable stays unset.
///
/// On the CPU rendering path, Core Animation's asynchronous
/// layers can abort the compositor on a Home transition
/// (`retain_surface` / `push_surface`, timing-dependent),
/// so a `CpuFallback` verdict defaults the variable to
/// `1`. A GPU verdict (system or Turnip) sets nothing. An
/// explicit same-name override from the guest environment
/// configuration wins over the default in both directions:
/// `0` on the CPU path re-enables asynchronous layers, `1`
/// on a GPU path disables them. (iDroid 77df9aa semantics,
/// GPL-3.0 oracle only; see `docs/reference/idroid.md`,
/// round 16.)
pub fn resolve_ca_async_env(
    driver: EffectiveDriver,
    explicit_override: Option<&str>,
) -> Option<String> {
    if let Some(value) = explicit_override {
        return Some(value.to_string());
    }
    driver.is_cpu_fallback().then(|| "1".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floor_names_each_missing_feature() {
        let full = DriverFeatures::full_floor();
        assert!(evaluate_floor(&full).meets_floor());

        for (feature, features) in [
            (
                FloorFeature::ShaderInt64,
                DriverFeatures {
                    shader_int64: false,
                    ..full
                },
            ),
            (
                FloorFeature::ShaderOutputLayer,
                DriverFeatures {
                    shader_output_layer: false,
                    ..full
                },
            ),
            (
                FloorFeature::ShaderOutputViewportIndex,
                DriverFeatures {
                    shader_output_viewport_index: false,
                    ..full
                },
            ),
            (
                FloorFeature::LargePoints,
                DriverFeatures {
                    large_points: false,
                    ..full
                },
            ),
        ] {
            let evaluation = evaluate_floor(&features);
            assert!(!evaluation.meets_floor());
            assert_eq!(evaluation.missing, vec![feature]);
            assert_eq!(evaluation.missing_names(), feature.name());
        }
    }

    #[test]
    fn small_floor_tier_matrix() {
        let full = DriverFeatures::full_floor();
        let full_eval = evaluate_floor(&full);
        assert_eq!(full_eval.tier, FloorTier::Full);
        assert!(full_eval.meets_floor());
        assert!(full_eval.gpu_usable());
        assert_eq!(full_eval.workgroup_shortfall(), None);
        assert_eq!(full_eval.missing_names(), "");

        // The Mali-G78 shape: layer output missing, exactly
        // 512 workgroup invocations. Small tier: GPU renders
        // non-layered work, full floor not met.
        let mali = DriverFeatures {
            shader_output_layer: false,
            max_compute_workgroup_invocations: 512,
            ..full
        };
        let mali_eval = evaluate_floor(&mali);
        assert_eq!(mali_eval.tier, FloorTier::Small);
        assert!(!mali_eval.meets_floor());
        assert!(mali_eval.gpu_usable());
        assert_eq!(mali_eval.missing, vec![FloorFeature::ShaderOutputLayer]);
        assert_eq!(mali_eval.missing_names(), "shaderOutputLayer");
        assert_eq!(mali_eval.workgroup_shortfall(), None);

        // Under the 64-wide kernel size is below floor too,
        // with or without layer output, and the shortfall is
        // named. 511 invocations clears the kernel-size bar:
        // the 512 figure is a report reference, not the gate.
        for layer in [false, true] {
            let short = DriverFeatures {
                shader_output_layer: layer,
                max_compute_workgroup_invocations: 63,
                ..full
            };
            let eval = evaluate_floor(&short);
            assert_eq!(eval.tier, FloorTier::BelowFloor);
            assert!(!eval.gpu_usable());
            assert_eq!(eval.workgroup_shortfall(), Some((63, 64)));
            assert!(eval
                .missing_names()
                .contains("maxComputeWorkGroupInvocations<64"));
        }
        let five_eleven = DriverFeatures {
            max_compute_workgroup_invocations: 511,
            ..full
        };
        assert_eq!(evaluate_floor(&five_eleven).tier, FloorTier::Full);

        // Any other missing feature is below the small floor
        // even at 512 invocations with layer output present.
        let no_int64 = DriverFeatures {
            shader_int64: false,
            max_compute_workgroup_invocations: 512,
            ..full
        };
        let eval = evaluate_floor(&no_int64);
        assert_eq!(eval.tier, FloorTier::BelowFloor);
        assert_eq!(eval.missing, vec![FloorFeature::ShaderInt64]);
        assert_eq!(eval.missing_names(), "shaderInt64");

        // Layer missing plus one more feature: below, both
        // named.
        let two_missing = DriverFeatures {
            shader_output_layer: false,
            large_points: false,
            max_compute_workgroup_invocations: 1024,
            ..full
        };
        let eval = evaluate_floor(&two_missing);
        assert_eq!(eval.tier, FloorTier::BelowFloor);
        assert_eq!(eval.missing_names(), "shaderOutputLayer,largePoints");

        // Unqueried workgroup limit (default 0) never clears
        // a tier.
        let unqueried = DriverFeatures {
            max_compute_workgroup_invocations: 0,
            ..full
        };
        assert_eq!(evaluate_floor(&unqueried).tier, FloorTier::BelowFloor);
    }

    #[test]
    fn layered_draws_refused_typed_under_small_floor() {
        let layered_shader = DrawRequirements {
            shader_output_layer: true,
            ..DrawRequirements::BASE
        };
        let layered_framebuffer = DrawRequirements {
            layered_framebuffer: true,
            ..DrawRequirements::BASE
        };
        let full = evaluate_floor(&DriverFeatures::full_floor());
        let small = evaluate_floor(&DriverFeatures {
            shader_output_layer: false,
            ..DriverFeatures::full_floor()
        });
        assert_eq!(small.tier, FloorTier::Small);
        let below = evaluate_floor(&DriverFeatures {
            shader_int64: false,
            shader_output_layer: false,
            ..DriverFeatures::full_floor()
        });
        assert_eq!(below.tier, FloorTier::BelowFloor);

        // Small tier: layered work refused typed, naming the
        // missing feature and the need; non-layered proceeds.
        for requirements in [layered_shader, layered_framebuffer] {
            let refusal = check_draw_requirements(&small, requirements)
                .expect_err("layered draw under small floor must refuse");
            assert_eq!(
                refusal,
                DrawRefusal::LayeredRendering {
                    tier: FloorTier::Small,
                    shader_output_layer: requirements.shader_output_layer,
                    layered_framebuffer: requirements.layered_framebuffer,
                }
            );
            let text = refusal.to_string();
            assert!(text.contains("shaderOutputLayer"), "{text}");
            assert!(text.contains("small"), "{text}");
        }
        assert_eq!(
            check_draw_requirements(&small, DrawRequirements::NON_LAYERED),
            Ok(())
        );

        // Full tier: layered work proceeds.
        assert_eq!(check_draw_requirements(&full, layered_shader), Ok(()));
        assert_eq!(
            check_draw_requirements(&full, layered_framebuffer),
            Ok(())
        );

        // Below floor: layered work refuses typed as well;
        // the tier name keeps the verdict honest.
        let refusal = check_draw_requirements(&below, layered_shader)
            .expect_err("layered draw below floor must refuse");
        assert!(refusal.to_string().contains("none"), "{refusal}");
    }

    #[test]
    fn calibrated_timestamps_never_gate_the_floor() {
        let without = DriverFeatures::full_floor();
        assert!(evaluate_floor(&without).meets_floor());
        assert_eq!(timing_mode(&without), TimingMode::Untimed);

        let with = DriverFeatures {
            calibrated_timestamps: true,
            ..without
        };
        assert!(evaluate_floor(&with).meets_floor());
        assert_eq!(timing_mode(&with), TimingMode::Calibrated);
    }

    #[test]
    fn driver_choice_round_trips() {
        for choice in [DriverChoice::System, DriverChoice::Turnip] {
            assert_eq!(DriverChoice::parse(choice.name()), Some(choice));
            assert_eq!(choice.other().other(), choice);
        }
        assert_eq!(DriverChoice::parse(" Turnip "), Some(DriverChoice::Turnip));
        assert_eq!(DriverChoice::parse("mali"), None);
    }

    #[test]
    fn record_parse_is_tolerant() {
        assert_eq!(
            parse_driver_selection("driver=turnip\n"),
            Some(DriverChoice::Turnip)
        );
        assert_eq!(
            parse_driver_selection("# note\ndevice=Adreno 740\ndriver=system\n"),
            Some(DriverChoice::System)
        );
        assert_eq!(
            parse_driver_selection("turnip\n"),
            Some(DriverChoice::Turnip)
        );
        assert_eq!(parse_driver_selection("driver=bogus\n"), None);
        assert_eq!(parse_driver_selection(""), None);
    }

    #[test]
    fn tu_debug_default_yields_to_existing_value() {
        assert_eq!(resolve_tu_debug(None), "noubwc");
        assert_eq!(resolve_tu_debug(Some("")), "noubwc");
        assert_eq!(resolve_tu_debug(Some("  ")), "noubwc");
        assert_eq!(resolve_tu_debug(Some("ubwc")), "ubwc");
    }

    #[test]
    fn ca_async_env_defaults_on_only_for_cpu_fallback() {
        assert_eq!(
            resolve_ca_async_env(EffectiveDriver::CpuFallback, None).as_deref(),
            Some("1")
        );
        assert_eq!(resolve_ca_async_env(EffectiveDriver::System, None), None);
        assert_eq!(resolve_ca_async_env(EffectiveDriver::Turnip, None), None);
    }

    #[test]
    fn ca_async_env_override_wins_in_both_directions() {
        assert_eq!(
            resolve_ca_async_env(EffectiveDriver::CpuFallback, Some("0")).as_deref(),
            Some("0")
        );
        assert_eq!(
            resolve_ca_async_env(EffectiveDriver::System, Some("1")).as_deref(),
            Some("1")
        );
        assert_eq!(
            resolve_ca_async_env(EffectiveDriver::Turnip, Some("1")).as_deref(),
            Some("1")
        );
    }
}
