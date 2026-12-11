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
//! - Every extension device creation may enable is listed
//!   once in [`CREATION_EXTENSIONS`], and the floor table
//!   ([`FLOOR_TABLE`]) places each one: required, or
//!   optional with the degradation its absence causes. A
//!   test asserts the placed set equals the creation set
//!   exactly (round 37 adoption; metal2vulkan e49db8f,
//!   GPL oracle only), so an extension added to creation
//!   without a floor-table placement fails the test
//!   instead of drifting the table short.
//! - Physical storage buffers (PSB) are an upgrade path,
//!   never part of the floor: the PSB gate
//!   ([`evaluate_psb_gate`]) reads `bufferDeviceAddress`
//!   and physical-storage-buffer support from the queried
//!   features and produces a typed verdict naming what is
//!   missing. A green gate is what lets argument buffers
//!   carry GPU addresses the shader dereferences (Metal
//!   tier 2); a red gate keeps tier 1 with the named
//!   reason. Round 38 adoption (metal2vk opt-in 64-bit
//!   PSB mode, MIT oracle only).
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

/// Device features the floor gate and the PSB gate read.
/// `vulkan.rs` fills this from `VkPhysicalDeviceFeatures`,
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
    /// `bufferDeviceAddress` (Vulkan 1.2 core feature, or
    /// the `VK_KHR_buffer_device_address` /
    /// `VK_EXT_buffer_device_address` feature struct on
    /// pre-1.2 devices): shaders may dereference 64-bit
    /// buffer device addresses from
    /// `vkGetBufferDeviceAddress`. Half of the PSB gate;
    /// never part of the floor.
    pub buffer_device_address: bool,
    /// The SPIR-V physical-storage-buffer path is available:
    /// a buffer-device-address extension is advertised
    /// (KHR or EXT), or the device is Vulkan 1.2+ where
    /// the promotion carries it. The other half of the PSB
    /// gate; never part of the floor.
    pub physical_storage_buffer: bool,
}

impl DriverFeatures {
    /// Every floor feature present. Calibrated timestamps
    /// and the PSB features are not part of the floor and
    /// stay false here.
    pub fn full_floor() -> Self {
        Self {
            shader_int64: true,
            shader_output_layer: true,
            shader_output_viewport_index: true,
            large_points: true,
            calibrated_timestamps: false,
            buffer_device_address: false,
            physical_storage_buffer: false,
        }
    }

    /// Every floor feature and both PSB features present:
    /// the device description a tier 2 argument-buffer
    /// report needs.
    pub fn full_psb() -> Self {
        Self {
            buffer_device_address: true,
            physical_storage_buffer: true,
            ..Self::full_floor()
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
/// Calibrated timestamps and the PSB features never affect
/// the outcome.
pub fn evaluate_floor(features: &DriverFeatures) -> FloorEvaluation {
    FloorEvaluation {
        missing: FLOOR_FEATURES
            .iter()
            .copied()
            .filter(|f| !f.present(features))
            .collect(),
    }
}

/// One Vulkan device extension device creation may enable.
/// `vulkan.rs` builds its `enabled_extension_names` from
/// [`CREATION_EXTENSIONS`] only (through
/// [`creation_extensions_to_enable`]), so an extension that
/// is not listed here cannot be enabled, and one listed
/// here must be placed in [`FLOOR_TABLE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CreationExtension {
    /// `VK_EXT_calibrated_timestamps`, the original
    /// calibrated-timestamps extension.
    CalibratedTimestampsExt,
    /// `VK_KHR_calibrated_timestamps`, the KHR promotion.
    /// Creation enables at most one calibrated-timestamps
    /// extension, the EXT original first.
    CalibratedTimestampsKhr,
    /// `VK_KHR_buffer_device_address`, the KHR promotion
    /// of buffer device addresses. Creation enables at
    /// most one buffer-device-address extension, KHR
    /// first, and only when the `bufferDeviceAddress`
    /// feature is present.
    BufferDeviceAddressKhr,
    /// `VK_EXT_buffer_device_address`, the EXT original.
    BufferDeviceAddressExt,
}

impl CreationExtension {
    /// The Vulkan extension name, as device creation and
    /// the capability line spell it.
    pub fn name(self) -> &'static str {
        match self {
            Self::CalibratedTimestampsExt => "VK_EXT_calibrated_timestamps",
            Self::CalibratedTimestampsKhr => "VK_KHR_calibrated_timestamps",
            Self::BufferDeviceAddressKhr => "VK_KHR_buffer_device_address",
            Self::BufferDeviceAddressExt => "VK_EXT_buffer_device_address",
        }
    }
}

/// Every extension device creation may enable, in enable
/// order. This is the single creation-extensions source
/// list. There is no swapchain entry because creation
/// enables none (the Android loader provides the
/// swapchain; rendering is offscreen).
pub const CREATION_EXTENSIONS: [CreationExtension; 4] = [
    CreationExtension::CalibratedTimestampsExt,
    CreationExtension::CalibratedTimestampsKhr,
    CreationExtension::BufferDeviceAddressKhr,
    CreationExtension::BufferDeviceAddressExt,
];

/// Where one creation extension sits in the floor table:
/// what its absence costs. Only `Required` gates the
/// floor; every current entry is optional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionPlacement {
    /// Creation requires the extension; its absence fails
    /// the floor.
    Required,
    /// Optional timing: absence degrades GPU timestamps
    /// to [`TimingMode::Untimed`], never the floor.
    OptionalTiming,
    /// Optional physical storage buffers: absence (with
    /// no Vulkan 1.2 core promotion to carry the path)
    /// keeps argument buffers at tier 1, never the floor.
    OptionalPhysicalStorageBuffer,
}

impl ExtensionPlacement {
    /// Whether absence of an extension with this placement
    /// fails the floor.
    pub fn gates_floor(self) -> bool {
        matches!(self, Self::Required)
    }
}

/// One floor-table row: a creation extension and its
/// placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FloorTableEntry {
    pub extension: CreationExtension,
    pub placement: ExtensionPlacement,
}

/// The documented GPU floor table for extensions: one row
/// per [`CREATION_EXTENSIONS`] entry, in the same order.
/// Device creation and the capability report read their
/// placed set from here; the completeness test asserts
/// this set equals the creation set exactly.
pub const FLOOR_TABLE: [FloorTableEntry; 4] = [
    FloorTableEntry {
        extension: CreationExtension::CalibratedTimestampsExt,
        placement: ExtensionPlacement::OptionalTiming,
    },
    FloorTableEntry {
        extension: CreationExtension::CalibratedTimestampsKhr,
        placement: ExtensionPlacement::OptionalTiming,
    },
    FloorTableEntry {
        extension: CreationExtension::BufferDeviceAddressKhr,
        placement: ExtensionPlacement::OptionalPhysicalStorageBuffer,
    },
    FloorTableEntry {
        extension: CreationExtension::BufferDeviceAddressExt,
        placement: ExtensionPlacement::OptionalPhysicalStorageBuffer,
    },
];

/// The extensions the floor table places, in table order.
pub fn placed_extensions() -> impl Iterator<Item = CreationExtension> {
    FLOOR_TABLE.iter().map(|entry| entry.extension)
}

/// The floor-table placement of `extension`, or `None`
/// when the table does not place it.
pub fn extension_placement(extension: CreationExtension) -> Option<ExtensionPlacement> {
    FLOOR_TABLE
        .iter()
        .find(|entry| entry.extension == extension)
        .map(|entry| entry.placement)
}

/// How a floor table drifted from its creation list: the
/// three ways the sets can disagree, each named.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FloorTableDrift {
    /// Creation extensions with no floor-table row.
    pub unplaced: Vec<CreationExtension>,
    /// Floor-table rows naming an extension creation
    /// cannot enable.
    pub uncreated: Vec<CreationExtension>,
    /// Extensions appearing more than once in either list.
    pub duplicates: Vec<CreationExtension>,
}

impl FloorTableDrift {
    pub fn is_clean(&self) -> bool {
        self.unplaced.is_empty() && self.uncreated.is_empty() && self.duplicates.is_empty()
    }
}

/// Compare a creation list against a floor table. Clean
/// means the placed set equals the creation set exactly,
/// with no duplicates on either side.
pub fn check_floor_table_sets(
    creation: &[CreationExtension],
    table: &[FloorTableEntry],
) -> FloorTableDrift {
    let mut drift = FloorTableDrift::default();
    for (i, ext) in creation.iter().enumerate() {
        if creation[..i].contains(ext) && !drift.duplicates.contains(ext) {
            drift.duplicates.push(*ext);
        }
        if !table.iter().any(|entry| entry.extension == *ext)
            && !drift.unplaced.contains(ext)
        {
            drift.unplaced.push(*ext);
        }
    }
    for (i, entry) in table.iter().enumerate() {
        if table[..i].iter().any(|e| e.extension == entry.extension)
            && !drift.duplicates.contains(&entry.extension)
        {
            drift.duplicates.push(entry.extension);
        }
        if !creation.contains(&entry.extension) && !drift.uncreated.contains(&entry.extension) {
            drift.uncreated.push(entry.extension);
        }
    }
    drift
}

/// Check the shipped floor table against the shipped
/// creation list.
pub fn check_floor_table() -> FloorTableDrift {
    check_floor_table_sets(&CREATION_EXTENSIONS, &FLOOR_TABLE)
}

/// Which creation extensions device creation enables for
/// a device with `features` offering `offered` (the
/// device's extension list, as creation extensions). The
/// result is in [`CREATION_EXTENSIONS`] order:
///
/// - Calibrated timestamps: the first optional-timing
///   entry offered (EXT before KHR), at most one.
/// - Buffer device address: the first
///   optional-physical-storage-buffer entry offered (KHR
///   before EXT), at most one, and only when the
///   `bufferDeviceAddress` feature is present. On Vulkan
///   1.2+ devices the core promotion carries the feature
///   with no extension; enabling an offered extension
///   alongside it is harmless and keeps one enablement
///   path.
pub fn creation_extensions_to_enable(
    features: &DriverFeatures,
    offered: &[CreationExtension],
) -> Vec<CreationExtension> {
    let mut enabled = Vec::new();
    let mut timing_taken = false;
    let mut psb_taken = false;
    for ext in CREATION_EXTENSIONS {
        if !offered.contains(&ext) {
            continue;
        }
        match extension_placement(ext) {
            Some(ExtensionPlacement::OptionalTiming) => {
                if !timing_taken {
                    enabled.push(ext);
                    timing_taken = true;
                }
            }
            Some(ExtensionPlacement::OptionalPhysicalStorageBuffer) => {
                if features.buffer_device_address && !psb_taken {
                    enabled.push(ext);
                    psb_taken = true;
                }
            }
            Some(ExtensionPlacement::Required) => enabled.push(ext),
            None => {}
        }
    }
    enabled
}

/// One feature the physical-storage-buffer gate requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PsbFeature {
    /// `bufferDeviceAddress`: 64-bit buffer device
    /// addresses are dereferenceable in shaders.
    BufferDeviceAddress,
    /// Physical storage buffer support: the SPIR-V
    /// `PhysicalStorageBuffer` path is available (BDA
    /// extension advertised, or Vulkan 1.2+ core).
    PhysicalStorageBuffer,
}

impl PsbFeature {
    /// The feature name, as logs and the capability line
    /// spell it.
    pub fn name(self) -> &'static str {
        match self {
            Self::BufferDeviceAddress => "bufferDeviceAddress",
            Self::PhysicalStorageBuffer => "physicalStorageBuffer",
        }
    }

    fn present(self, features: &DriverFeatures) -> bool {
        match self {
            Self::BufferDeviceAddress => features.buffer_device_address,
            Self::PhysicalStorageBuffer => features.physical_storage_buffer,
        }
    }
}

/// The PSB gate features, in report order.
pub const PSB_FEATURES: [PsbFeature; 2] = [
    PsbFeature::BufferDeviceAddress,
    PsbFeature::PhysicalStorageBuffer,
];

/// Typed result of evaluating one device against the
/// physical-storage-buffer gate. This is the verdict
/// argument-buffer tier reporting reads: supported is
/// one half of tier 2 (the other half is SPIR-V PSB
/// emission); anything missing keeps tier 1 with the
/// missing features named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PsbGateVerdict {
    /// Gate features the device lacks, in report order.
    /// Empty means the gate passes.
    pub missing: Vec<PsbFeature>,
}

impl PsbGateVerdict {
    /// A verdict with every gate feature missing: the
    /// device description for a target with no Vulkan
    /// device at all.
    pub fn unsupported() -> Self {
        Self {
            missing: PSB_FEATURES.to_vec(),
        }
    }

    pub fn supported(&self) -> bool {
        self.missing.is_empty()
    }

    /// Comma-joined missing feature names for logs and
    /// the capability line; empty when the gate passes.
    pub fn missing_names(&self) -> String {
        self.missing
            .iter()
            .map(|f| f.name())
            .collect::<Vec<_>>()
            .join(",")
    }

    /// The one-line verdict: `supported`, or
    /// `missing:<names>`.
    pub fn verdict_line(&self) -> String {
        if self.supported() {
            "supported".to_string()
        } else {
            format!("missing:{}", self.missing_names())
        }
    }
}

/// Evaluate `features` against the physical-storage-buffer
/// gate. The floor features never affect the outcome.
pub fn evaluate_psb_gate(features: &DriverFeatures) -> PsbGateVerdict {
    PsbGateVerdict {
        missing: PSB_FEATURES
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
    fn psb_gate_names_each_missing_feature() {
        let full = DriverFeatures::full_psb();
        assert!(evaluate_psb_gate(&full).supported());
        assert_eq!(evaluate_psb_gate(&full).verdict_line(), "supported");
        // PSB features never affect the floor.
        assert!(evaluate_floor(&full).meets_floor());

        for (feature, features) in [
            (
                PsbFeature::BufferDeviceAddress,
                DriverFeatures {
                    buffer_device_address: false,
                    ..full
                },
            ),
            (
                PsbFeature::PhysicalStorageBuffer,
                DriverFeatures {
                    physical_storage_buffer: false,
                    ..full
                },
            ),
        ] {
            let verdict = evaluate_psb_gate(&features);
            assert!(!verdict.supported());
            assert_eq!(verdict.missing, vec![feature]);
            assert_eq!(verdict.missing_names(), feature.name());
            assert_eq!(
                verdict.verdict_line(),
                format!("missing:{}", feature.name())
            );
        }

        // A floor-only device description (no PSB features
        // queried) fails the gate with both named.
        let floor_only = evaluate_psb_gate(&DriverFeatures::full_floor());
        assert_eq!(
            floor_only.missing,
            vec![
                PsbFeature::BufferDeviceAddress,
                PsbFeature::PhysicalStorageBuffer
            ]
        );
        assert_eq!(
            floor_only.verdict_line(),
            "missing:bufferDeviceAddress,physicalStorageBuffer"
        );
        assert_eq!(PsbGateVerdict::unsupported(), floor_only);
    }

    #[test]
    fn floor_table_places_every_creation_extension() {
        let drift = check_floor_table();
        assert!(drift.is_clean(), "floor table drift: {drift:?}");
        assert_eq!(
            placed_extensions().collect::<Vec<_>>(),
            CREATION_EXTENSIONS.to_vec()
        );
        for ext in CREATION_EXTENSIONS {
            assert!(extension_placement(ext).is_some(), "{ext:?} unplaced");
        }
        // No current entry gates the floor.
        for entry in FLOOR_TABLE {
            assert!(!entry.placement.gates_floor());
        }
    }

    #[test]
    fn floor_table_check_catches_drift() {
        // Unplaced: a creation extension with no table row.
        let short_table = &FLOOR_TABLE[..3];
        let drift = check_floor_table_sets(&CREATION_EXTENSIONS, short_table);
        assert_eq!(drift.unplaced, vec![CreationExtension::BufferDeviceAddressExt]);
        assert!(drift.uncreated.is_empty() && drift.duplicates.is_empty());

        // Uncreated: a table row creation cannot enable.
        let drift = check_floor_table_sets(&CREATION_EXTENSIONS[..3], &FLOOR_TABLE);
        assert_eq!(drift.uncreated, vec![CreationExtension::BufferDeviceAddressExt]);

        // Duplicates on either side.
        let mut dup_table = FLOOR_TABLE.to_vec();
        dup_table.push(FLOOR_TABLE[0]);
        let drift = check_floor_table_sets(&CREATION_EXTENSIONS, &dup_table);
        assert_eq!(drift.duplicates, vec![CreationExtension::CalibratedTimestampsExt]);
        let mut dup_creation = CREATION_EXTENSIONS.to_vec();
        dup_creation.push(CreationExtension::BufferDeviceAddressKhr);
        let drift = check_floor_table_sets(&dup_creation, &FLOOR_TABLE);
        assert_eq!(drift.duplicates, vec![CreationExtension::BufferDeviceAddressKhr]);
    }

    #[test]
    fn creation_enablement_derives_from_the_table() {
        let all = CREATION_EXTENSIONS.to_vec();
        // Both promotions offered: EXT timing first, KHR
        // buffer-device-address first, creation order kept.
        assert_eq!(
            creation_extensions_to_enable(&DriverFeatures::full_psb(), &all),
            vec![
                CreationExtension::CalibratedTimestampsExt,
                CreationExtension::BufferDeviceAddressKhr,
            ]
        );
        // No bufferDeviceAddress feature: no BDA extension
        // enables, timing still does.
        assert_eq!(
            creation_extensions_to_enable(&DriverFeatures::full_floor(), &all),
            vec![CreationExtension::CalibratedTimestampsExt]
        );
        // KHR-only offers enable the KHR entries.
        let khr_only = vec![
            CreationExtension::CalibratedTimestampsKhr,
            CreationExtension::BufferDeviceAddressKhr,
        ];
        assert_eq!(
            creation_extensions_to_enable(&DriverFeatures::full_psb(), &khr_only),
            khr_only
        );
        // EXT-only BDA offer enables the EXT entry.
        assert_eq!(
            creation_extensions_to_enable(
                &DriverFeatures::full_psb(),
                &[CreationExtension::BufferDeviceAddressExt]
            ),
            vec![CreationExtension::BufferDeviceAddressExt]
        );
        // Nothing offered enables nothing.
        assert!(creation_extensions_to_enable(&DriverFeatures::full_psb(), &[]).is_empty());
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
