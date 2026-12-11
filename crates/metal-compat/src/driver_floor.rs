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

/// Device features the floor gate reads. `vulkan.rs` fills
/// this from `VkPhysicalDeviceFeatures`,
/// `VkPhysicalDeviceVulkan12Features` (or the
/// `VK_EXT_shader_viewport_index_layer` feature struct on
/// pre-1.2 devices), and the device extension list.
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
    /// `VK_EXT_calibrated_timestamps` (or its KHR promotion)
    /// is present. Optional; see [`TimingMode`].
    pub calibrated_timestamps: bool,
}

impl DriverFeatures {
    /// Every floor feature present. Calibrated timestamps
    /// are not part of the floor and stay false here.
    pub fn full_floor() -> Self {
        Self {
            shader_int64: true,
            shader_output_layer: true,
            shader_output_viewport_index: true,
            large_points: true,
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

/// Typed result of evaluating one driver against the floor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FloorEvaluation {
    /// Floor features the driver lacks, in report order.
    /// Empty means the driver clears the floor.
    pub missing: Vec<FloorFeature>,
}

impl FloorEvaluation {
    pub fn meets_floor(&self) -> bool {
        self.missing.is_empty()
    }

    /// Comma-joined missing feature names for logs and the
    /// capability line; empty when the floor is met.
    pub fn missing_names(&self) -> String {
        self.missing
            .iter()
            .map(|f| f.name())
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// Evaluate `features` against the translation floor.
/// Calibrated timestamps never affect the outcome.
pub fn evaluate_floor(features: &DriverFeatures) -> FloorEvaluation {
    FloorEvaluation {
        missing: FLOOR_FEATURES
            .iter()
            .copied()
            .filter(|f| !f.present(features))
            .collect(),
    }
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
    /// No attempted driver cleared the floor (below-floor
    /// system driver and Turnip absent or also below the
    /// floor): rendering falls back to the CPU rasterizer.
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

/// Outcome of the driver selection: what renders, and what
/// the selection record should hold afterwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverDecision {
    pub effective: EffectiveDriver,
    /// The driver to persist as the working choice. `None`
    /// when no driver passed: a failing driver is never
    /// recorded, and an older record stays untouched so a
    /// later boot (new firmware, Turnip packaged) retries
    /// the same order.
    pub persist: Option<DriverChoice>,
}

/// Decide the effective driver from both evaluations,
/// honoring [`attempt_order`]: the first attempted driver
/// that clears the floor wins. `turnip` is `None` when the
/// Turnip binaries are not packaged or failed to load.
pub fn decide_driver(
    persisted: Option<DriverChoice>,
    system: &FloorEvaluation,
    turnip: Option<&FloorEvaluation>,
) -> DriverDecision {
    for choice in attempt_order(persisted) {
        let evaluation = match choice {
            DriverChoice::System => Some(system),
            DriverChoice::Turnip => turnip,
        };
        if let Some(evaluation) = evaluation {
            if evaluation.meets_floor() {
                return DriverDecision {
                    effective: choice.into(),
                    persist: Some(choice),
                };
            }
        }
    }
    DriverDecision {
        effective: EffectiveDriver::CpuFallback,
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
