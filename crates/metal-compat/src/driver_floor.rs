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
//! - The floor splits required from optional features
//!   (iDroid #163 semantics, round 19). Required features
//!   gate device creation; optional features
//!   (`robustImageAccess2`, `shaderClipDistance`,
//!   `shaderTessellationAndGeometryPointSize`,
//!   `multiViewport`, `vertexPipelineStoresAndAtomics`) do
//!   not gate the device: a Mali-class part missing some of
//!   them renders on GPU, and a pipeline that actually
//!   needs an absent optional feature is refused per
//!   pipeline with a typed error naming the feature (see
//!   [`PipelineRequirements`]). `VK_EXT_robustness2`
//!   `nullDescriptor` stays required. `logicOp` and
//!   `dualSrcBlend` are optional the same way: Mali-G720
//!   and Immortalis-G925 report neither, and treating them
//!   as required refused the device and dropped iOS
//!   rendering to the CPU. Without `logicOp`, Copy and
//!   NoOp color logic still translate (neither needs the
//!   feature) and every other logic operation refuses per
//!   pipeline; without `dualSrcBlend`, Source1 blend
//!   factors refuse per pipeline. Both features are
//!   enabled at creation exactly where the device reports
//!   them. (iDroid 965e64a, #770, GPL-3.0 oracle only;
//!   see `docs/reference/idroid.md`, round 49.)
//! - Required-feature misses split by what gates what. The
//!   full tier requires every required feature. The core
//!   floor (`shaderInt64`, `largePoints`, `nullDescriptor`,
//!   workgroup limit at or above [`KERNEL_WORKGROUP_SIZE`])
//!   gates the GPU
//!   path itself; the layer and viewport-index outputs
//!   gate only the draws that use them, so a device
//!   missing just those (the Mali-G78 / Pixel 6 shape)
//!   still GPU-renders everything else while layered or
//!   viewport-indexed draws refuse typed per draw
//!   ([`check_draw_requirements`]). A core miss falls back
//!   to the CPU rasterizer. (iDroid 4d6d72d, #346, GPL-3.0
//!   oracle only; see `docs/reference/idroid.md`, round
//!   26; core/per-draw split from the device-import round.)
//! - Vendor workarounds key on the
//!   `VkPhysicalDeviceDriverProperties` driver id alone
//!   (see [`VendorWorkaround`]), never on device name or
//!   vendor id: a workaround keyed looser runs on drivers
//!   that never had the defect.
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

/// Device features the floor gate and the PSB gate read.
/// `vulkan.rs` fills
/// this from `VkPhysicalDeviceFeatures`,
/// `VkPhysicalDeviceVulkan12Features` (or the
/// `VK_EXT_shader_viewport_index_layer` feature struct on
/// pre-1.2 devices), `VkPhysicalDeviceRobustness2FeaturesEXT`
/// when `VK_EXT_robustness2` is offered,
/// `VkPhysicalDeviceLimits`, and the device extension list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DriverFeatures {
    /// `VkPhysicalDeviceFeatures.shaderInt64`. Required.
    pub shader_int64: bool,
    /// `shaderOutputLayer` (Vulkan 1.2 core feature).
    /// Required.
    pub shader_output_layer: bool,
    /// `shaderOutputViewportIndex` (Vulkan 1.2 core feature).
    /// Required.
    pub shader_output_viewport_index: bool,
    /// `VkPhysicalDeviceFeatures.largePoints`: point size
    /// above 1.0, which Metal point primitives require.
    /// Required.
    pub large_points: bool,
    /// `VK_EXT_robustness2` `nullDescriptor`. Required: the
    /// translation binds null descriptors for unbound Metal
    /// resources, so a driver without it cannot render.
    /// Absent when the extension is not offered.
    pub null_descriptor: bool,
    /// `VK_EXT_robustness2` `robustImageAccess2`. Optional.
    pub robust_image_access2: bool,
    /// `VkPhysicalDeviceFeatures.shaderClipDistance`.
    /// Optional.
    pub shader_clip_distance: bool,
    /// `VkPhysicalDeviceFeatures`
    /// `shaderTessellationAndGeometryPointSize`. Optional.
    pub shader_tessellation_and_geometry_point_size: bool,
    /// `VkPhysicalDeviceFeatures.multiViewport`. Optional.
    pub multi_viewport: bool,
    /// `VkPhysicalDeviceFeatures`
    /// `vertexPipelineStoresAndAtomics`. Optional.
    pub vertex_pipeline_stores_and_atomics: bool,
    /// `VkPhysicalDeviceFeatures.logicOp`: color logic
    /// operations beyond Copy/NoOp. Optional: Mali-G720
    /// and Immortalis-G925 report it absent and still
    /// render; only pipelines whose logic operation needs
    /// it refuse (see [`ColorLogicOp`]).
    pub logic_op: bool,
    /// `VkPhysicalDeviceFeatures.dualSrcBlend`: Source1
    /// blend factors. Optional, same Mali shape; only
    /// pipelines using a Source1 factor refuse.
    pub dual_src_blend: bool,
    /// `VK_EXT_rasterization_order_attachment_access`
    /// color attachment access. Not a floor feature either
    /// way; it drives the in-place attachment-read barrier
    /// gate in `render_pass.rs`.
    pub rasterization_order_color_attachment_access: bool,
    /// `VkPhysicalDeviceLimits.maxComputeWorkGroupInvocations`.
    /// Zero (the default) means unqueried and counts as a
    /// shortfall: the gate never assumes a limit the driver
    /// did not report.
    pub max_compute_workgroup_invocations: u32,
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
    /// Every required and optional floor feature present,
    /// workgroup limit exactly at the floor minimum.
    /// Calibrated timestamps, rasterization-order access,
    /// and the PSB features are not part of the floor and
    /// stay false here.
    pub fn full_floor() -> Self {
        Self {
            shader_int64: true,
            shader_output_layer: true,
            shader_output_viewport_index: true,
            large_points: true,
            null_descriptor: true,
            robust_image_access2: true,
            shader_clip_distance: true,
            shader_tessellation_and_geometry_point_size: true,
            multi_viewport: true,
            vertex_pipeline_stores_and_atomics: true,
            logic_op: true,
            dual_src_blend: true,
            rasterization_order_color_attachment_access: false,
            max_compute_workgroup_invocations: MIN_WORKGROUP_INVOCATIONS,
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

/// One feature the translation floor requires. A driver
/// missing any of these cannot render; selection falls
/// back to Turnip or the CPU rasterizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloorFeature {
    ShaderInt64,
    ShaderOutputLayer,
    ShaderOutputViewportIndex,
    LargePoints,
    NullDescriptor,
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
            Self::NullDescriptor => "nullDescriptor",
        }
    }

    fn present(self, features: &DriverFeatures) -> bool {
        match self {
            Self::ShaderInt64 => features.shader_int64,
            Self::ShaderOutputLayer => features.shader_output_layer,
            Self::ShaderOutputViewportIndex => features.shader_output_viewport_index,
            Self::LargePoints => features.large_points,
            Self::NullDescriptor => features.null_descriptor,
        }
    }
}

/// The required floor features, in report order.
pub const FLOOR_FEATURES: [FloorFeature; 5] = [
    FloorFeature::ShaderInt64,
    FloorFeature::ShaderOutputLayer,
    FloorFeature::ShaderOutputViewportIndex,
    FloorFeature::LargePoints,
    FloorFeature::NullDescriptor,
];

/// One optional floor feature. Absence never gates the
/// device; it refuses only pipelines that need the feature
/// (see [`PipelineRequirements::check`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionalFeature {
    RobustImageAccess2,
    ShaderClipDistance,
    ShaderTessellationAndGeometryPointSize,
    MultiViewport,
    VertexPipelineStoresAndAtomics,
    LogicOp,
    DualSrcBlend,
}

impl OptionalFeature {
    /// The Vulkan feature name, as logs and the capability
    /// line spell it.
    pub fn name(self) -> &'static str {
        match self {
            Self::RobustImageAccess2 => "robustImageAccess2",
            Self::ShaderClipDistance => "shaderClipDistance",
            Self::ShaderTessellationAndGeometryPointSize => {
                "shaderTessellationAndGeometryPointSize"
            }
            Self::MultiViewport => "multiViewport",
            Self::VertexPipelineStoresAndAtomics => "vertexPipelineStoresAndAtomics",
            Self::LogicOp => "logicOp",
            Self::DualSrcBlend => "dualSrcBlend",
        }
    }

    pub fn present(self, features: &DriverFeatures) -> bool {
        match self {
            Self::RobustImageAccess2 => features.robust_image_access2,
            Self::ShaderClipDistance => features.shader_clip_distance,
            Self::ShaderTessellationAndGeometryPointSize => {
                features.shader_tessellation_and_geometry_point_size
            }
            Self::MultiViewport => features.multi_viewport,
            Self::VertexPipelineStoresAndAtomics => features.vertex_pipeline_stores_and_atomics,
            Self::LogicOp => features.logic_op,
            Self::DualSrcBlend => features.dual_src_blend,
        }
    }
}

/// One Vulkan device extension device creation may enable.
/// `vulkan.rs` builds its `enabled_extension_names` from
/// [`CREATION_EXTENSIONS`] only, so an extension that is
/// not listed here cannot be enabled, and one listed here
/// must be placed in [`FLOOR_TABLE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CreationExtension {
    /// `VK_EXT_calibrated_timestamps`, the original
    /// calibrated-timestamps extension.
    CalibratedTimestampsExt,
    /// `VK_KHR_calibrated_timestamps`, the KHR promotion.
    /// Creation enables at most one calibrated-timestamps
    /// extension, the EXT original first.
    CalibratedTimestampsKhr,
    /// `VK_EXT_rasterization_order_attachment_access`,
    /// enabled when rasterization-order color attachment
    /// access is present.
    RasterizationOrderAttachmentAccess,
    /// `VK_EXT_shader_tile_image`, enabled when the
    /// color-read feature is present.
    ShaderTileImage,
    /// `VK_EXT_robustness2`, enabled when offered; its
    /// features feed the floor evaluation
    /// (`robustImageAccess2` optional, `nullDescriptor`
    /// required).
    Robustness2,
    /// `VK_EXT_shader_viewport_index_layer`, enabled on
    /// pre-1.2 devices that offer it; its presence carries
    /// both output features (`shaderOutputLayer`,
    /// `shaderOutputViewportIndex`).
    ShaderViewportIndexLayer,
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
            Self::RasterizationOrderAttachmentAccess => {
                "VK_EXT_rasterization_order_attachment_access"
            }
            Self::ShaderTileImage => "VK_EXT_shader_tile_image",
            Self::Robustness2 => "VK_EXT_robustness2",
            Self::ShaderViewportIndexLayer => "VK_EXT_shader_viewport_index_layer",
            Self::BufferDeviceAddressKhr => "VK_KHR_buffer_device_address",
            Self::BufferDeviceAddressExt => "VK_EXT_buffer_device_address",
        }
    }
}

/// The optional floor features, in report order.
pub const OPTIONAL_FEATURES: [OptionalFeature; 7] = [
    OptionalFeature::RobustImageAccess2,
    OptionalFeature::ShaderClipDistance,
    OptionalFeature::ShaderTessellationAndGeometryPointSize,
    OptionalFeature::MultiViewport,
    OptionalFeature::VertexPipelineStoresAndAtomics,
    OptionalFeature::LogicOp,
    OptionalFeature::DualSrcBlend,
];

/// Every extension device creation may enable, in enable
/// order. This is the single creation-extensions source
/// list: required, optional, tile-image, and calibrated
/// timestamps entries all live here. There is no mesh or
/// swapchain entry because creation enables neither (the
/// Android loader provides the swapchain; rendering is
/// offscreen).
pub const CREATION_EXTENSIONS: [CreationExtension; 8] = [
    CreationExtension::CalibratedTimestampsExt,
    CreationExtension::CalibratedTimestampsKhr,
    CreationExtension::RasterizationOrderAttachmentAccess,
    CreationExtension::ShaderTileImage,
    CreationExtension::Robustness2,
    CreationExtension::ShaderViewportIndexLayer,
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
    /// Optional fetch barrier skip: absence leaves the
    /// framebuffer-fetch read gate to refresh the shadow
    /// with a barrier instead of skipping it.
    OptionalFetchBarrierSkip,
    /// Optional coherent fetch: absence leaves
    /// framebuffer fetch on the shadow-attachment path.
    OptionalFetchCoherent,
    /// Optional robustness features: absence leaves
    /// `robustImageAccess2` and `nullDescriptor` absent;
    /// the feature floor then refuses pipelines needing
    /// the former and fails the required tier on the
    /// latter.
    OptionalRobustness,
    /// Optional layer/viewport outputs: absence on a
    /// pre-1.2 device leaves `shaderOutputLayer` and
    /// `shaderOutputViewportIndex` absent; draws needing
    /// them refuse typed per draw.
    OptionalLayerViewport,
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
/// The floor gate and the capability report read their
/// placed set from here; the completeness test asserts
/// this set equals the creation set exactly.
pub const FLOOR_TABLE: [FloorTableEntry; 8] = [
    FloorTableEntry {
        extension: CreationExtension::CalibratedTimestampsExt,
        placement: ExtensionPlacement::OptionalTiming,
    },
    FloorTableEntry {
        extension: CreationExtension::CalibratedTimestampsKhr,
        placement: ExtensionPlacement::OptionalTiming,
    },
    FloorTableEntry {
        extension: CreationExtension::RasterizationOrderAttachmentAccess,
        placement: ExtensionPlacement::OptionalFetchBarrierSkip,
    },
    FloorTableEntry {
        extension: CreationExtension::ShaderTileImage,
        placement: ExtensionPlacement::OptionalFetchCoherent,
    },
    FloorTableEntry {
        extension: CreationExtension::Robustness2,
        placement: ExtensionPlacement::OptionalRobustness,
    },
    FloorTableEntry {
        extension: CreationExtension::ShaderViewportIndexLayer,
        placement: ExtensionPlacement::OptionalLayerViewport,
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

/// How a creation list and a floor table disagree. Empty
/// on every field means the placed set equals the
/// creation set exactly.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FloorTableCheck {
    /// Creation extensions with no floor-table row.
    pub unplaced: Vec<CreationExtension>,
    /// Floor-table rows naming an extension creation
    /// never enables.
    pub uncreated: Vec<CreationExtension>,
    /// Extensions listed more than once for creation.
    pub duplicate_creation: Vec<CreationExtension>,
    /// Extensions placed more than once in the table.
    pub duplicate_placed: Vec<CreationExtension>,
}

impl FloorTableCheck {
    pub fn is_complete(&self) -> bool {
        self.unplaced.is_empty()
            && self.uncreated.is_empty()
            && self.duplicate_creation.is_empty()
            && self.duplicate_placed.is_empty()
    }
}

/// Compare a creation list against a floor table as sets,
/// collecting every disagreement.
pub fn check_floor_table(
    creation: &[CreationExtension],
    table: &[FloorTableEntry],
) -> FloorTableCheck {
    let placed: Vec<CreationExtension> = table.iter().map(|entry| entry.extension).collect();
    let duplicates = |list: &[CreationExtension]| {
        let mut seen: Vec<CreationExtension> = Vec::new();
        let mut dup: Vec<CreationExtension> = Vec::new();
        for ext in list {
            if seen.contains(ext) {
                if !dup.contains(ext) {
                    dup.push(*ext);
                }
            } else {
                seen.push(*ext);
            }
        }
        dup
    };
    FloorTableCheck {
        unplaced: creation
            .iter()
            .copied()
            .filter(|ext| !placed.contains(ext))
            .collect(),
        uncreated: placed
            .iter()
            .copied()
            .filter(|ext| !creation.contains(ext))
            .collect(),
        duplicate_creation: duplicates(creation),
        duplicate_placed: duplicates(&placed),
    }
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
        if !table.iter().any(|entry| entry.extension == *ext) && !drift.unplaced.contains(ext) {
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

/// [`check_floor_table`] for the shipped lists.
pub fn floor_table_check() -> FloorTableCheck {
    check_floor_table(&CREATION_EXTENSIONS, &FLOOR_TABLE)
}

/// Typed result of evaluating one driver against the floor,
/// split by tier: missing-required gates the device,
/// missing-optional travels with the capability report and
/// refuses individual pipelines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FloorEvaluation {
    /// Required features the driver lacks, in report order.
    /// Empty means the driver clears the floor and renders.
    pub missing_required: Vec<FloorFeature>,
    /// Optional features the driver lacks, in report order.
    /// Never gates the device.
    pub missing_optional: Vec<OptionalFeature>,
    /// The tier the driver clears.
    pub tier: FloorTier,
    /// The workgroup limit the evaluation read, echoed so
    /// reports can name a shortfall without re-querying.
    pub max_compute_workgroup_invocations: u32,
}

/// Which floor tier a driver clears.
///
/// The floor splits in two. The core floor
/// (`shaderInt64`, `largePoints`, `nullDescriptor`,
/// workgroup limit at or above the kernel size) gates
/// the GPU path itself: a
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
    /// Core floor missed (`shaderInt64`, `largePoints`, or
    /// `nullDescriptor` absent, or the workgroup limit
    /// under the kernel size): no GPU rendering, the CPU
    /// rasterizer takes over.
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
        !self.missing_required.contains(&feature)
    }

    /// Comma-joined missing item names for logs and the
    /// capability line: the missing full-floor features,
    /// plus `maxComputeWorkGroupInvocations<64` when the
    /// workgroup limit falls under the kernel size. Empty
    /// only on the full tier.
    pub fn missing_names(&self) -> String {
        let mut names: Vec<String> = self
            .missing_required
            .iter()
            .map(|f| f.name().to_string())
            .collect();
        if self.workgroup_shortfall().is_some() {
            names.push(format!(
                "maxComputeWorkGroupInvocations<{KERNEL_WORKGROUP_SIZE}"
            ));
        }
        names.join(",")
    }

    /// Comma-joined missing-optional names, named distinctly
    /// from required misses; empty when every optional
    /// feature is present.
    pub fn optional_missing_names(&self) -> String {
        self.missing_optional
            .iter()
            .map(|f| f.name())
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// Evaluate `features` against the floor tiers. Pure: the
/// verdict depends only on the feature set. Calibrated
/// timestamps and rasterization-order access never affect
/// the outcome. Missing only the layer/viewport outputs
/// lands on the small tier (per-draw refusals); missing a
/// core feature (`shaderInt64`, `largePoints`,
/// `nullDescriptor`) or a workgroup limit under the
/// kernel size is below floor.
pub fn evaluate_floor(features: &DriverFeatures) -> FloorEvaluation {
    let missing_required: Vec<FloorFeature> = FLOOR_FEATURES
        .iter()
        .copied()
        .filter(|f| !f.present(features))
        .collect();
    let missing_optional: Vec<OptionalFeature> = OPTIONAL_FEATURES
        .iter()
        .copied()
        .filter(|f| !f.present(features))
        .collect();
    let workgroups_ok = features.max_compute_workgroup_invocations >= KERNEL_WORKGROUP_SIZE;
    // nullDescriptor is core: the translation binds null
    // descriptors for unbound resources on every draw, so
    // its absence cannot degrade per draw the way the
    // layer/viewport outputs do.
    let core_ok =
        workgroups_ok && features.shader_int64 && features.large_points && features.null_descriptor;
    let tier = if missing_required.is_empty() && workgroups_ok {
        FloorTier::Full
    } else if core_ok {
        FloorTier::Small
    } else {
        FloorTier::BelowFloor
    };
    FloorEvaluation {
        missing_required,
        missing_optional,
        tier,
        max_compute_workgroup_invocations: features.max_compute_workgroup_invocations,
    }
}

/// Optional features one pipeline needs. A pipeline whose
/// needs are all present creates normally on any
/// floor-clearing device; a pipeline needing an absent
/// optional feature is refused at creation instead of the
/// device being rejected wholesale.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PipelineRequirements {
    pub robust_image_access2: bool,
    pub shader_clip_distance: bool,
    pub shader_tessellation_and_geometry_point_size: bool,
    pub multi_viewport: bool,
    pub vertex_pipeline_stores_and_atomics: bool,
    /// The color-blend state sets a logic operation other
    /// than Copy/NoOp (see [`ColorLogicOp`]).
    pub logic_op: bool,
    /// A blend factor is a Source1 factor (guest
    /// `MTLBlendFactor` codes 15-18).
    pub dual_src_blend: bool,
}

impl PipelineRequirements {
    /// The optional features this pipeline needs, in report
    /// order.
    pub fn needed(&self) -> Vec<OptionalFeature> {
        OPTIONAL_FEATURES
            .iter()
            .copied()
            .filter(|f| match f {
                OptionalFeature::RobustImageAccess2 => self.robust_image_access2,
                OptionalFeature::ShaderClipDistance => self.shader_clip_distance,
                OptionalFeature::ShaderTessellationAndGeometryPointSize => {
                    self.shader_tessellation_and_geometry_point_size
                }
                OptionalFeature::MultiViewport => self.multi_viewport,
                OptionalFeature::VertexPipelineStoresAndAtomics => {
                    self.vertex_pipeline_stores_and_atomics
                }
                OptionalFeature::LogicOp => self.logic_op,
                OptionalFeature::DualSrcBlend => self.dual_src_blend,
            })
            .collect()
    }

    /// Refuse the pipeline when it needs an optional feature
    /// the device lacks. The refusal names every missing
    /// feature the pipeline needs.
    pub fn check(&self, features: &DriverFeatures) -> Result<(), PipelineRefusal> {
        let missing: Vec<OptionalFeature> = self
            .needed()
            .into_iter()
            .filter(|f| !f.present(features))
            .collect();
        if missing.is_empty() {
            Ok(())
        } else {
            Err(PipelineRefusal { missing })
        }
    }

    /// Derive requirements from a graphics pipeline's shader
    /// modules and viewport count:
    ///
    /// - `ClipDistance` SPIR-V capability (3) in either
    ///   module needs `shaderClipDistance`.
    /// - `TessellationPointSize` (23) or
    ///   `GeometryPointSize` (24) capability needs
    ///   `shaderTessellationAndGeometryPointSize`.
    /// - A vertex module that declares a storage-buffer or
    ///   storage-image variable and stores or atomically
    ///   updates through one needs
    ///   `vertexPipelineStoresAndAtomics`. The scan is
    ///   conservative: any store/atomic opcode alongside a
    ///   storage variable counts, so a vertex shader that
    ///   only reads storage is not refused.
    /// - More than one viewport needs `multiViewport`.
    ///
    /// `robustImageAccess2` has no SPIR-V signal; pipelines
    /// relying on out-of-bounds image reads returning zero
    /// set it directly. The current scene and triangle
    /// pipelines sample in-bounds with clamp-to-edge and
    /// leave it false. Malformed SPIR-V yields no
    /// requirements here; module creation rejects it later.
    pub fn from_spirv(vert_spv: &[u32], frag_spv: &[u32], viewport_count: u32) -> Self {
        let mut requirements = Self {
            multi_viewport: viewport_count > 1,
            ..Self::default()
        };
        for module in [vert_spv, frag_spv] {
            scan_spirv_capabilities(module, &mut requirements);
        }
        if spirv_vertex_stores(vert_spv) {
            requirements.vertex_pipeline_stores_and_atomics = true;
        }
        requirements
    }
}

/// One color logic operation, numbered as `VkLogicOp`.
/// Copy writes the source unchanged and NoOp keeps the
/// destination, so both translate without the `logicOp`
/// feature (Copy is plain replace, NoOp a zero write
/// mask); every other operation reads both operands and
/// needs the feature enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorLogicOp {
    Clear,
    And,
    AndReverse,
    Copy,
    AndInverted,
    NoOp,
    Xor,
    Or,
    Nor,
    Equivalent,
    Invert,
    OrReverse,
    CopyInverted,
    OrInverted,
    Nand,
    Set,
}

impl ColorLogicOp {
    /// The `VkLogicOp` value.
    pub fn vk_value(self) -> u32 {
        self as u32
    }

    /// Decode a `VkLogicOp` value; values past `Set` are
    /// not logic operations.
    pub fn from_vk_value(value: u32) -> Option<Self> {
        Some(match value {
            0 => Self::Clear,
            1 => Self::And,
            2 => Self::AndReverse,
            3 => Self::Copy,
            4 => Self::AndInverted,
            5 => Self::NoOp,
            6 => Self::Xor,
            7 => Self::Or,
            8 => Self::Nor,
            9 => Self::Equivalent,
            10 => Self::Invert,
            11 => Self::OrReverse,
            12 => Self::CopyInverted,
            13 => Self::OrInverted,
            14 => Self::Nand,
            15 => Self::Set,
            _ => return None,
        })
    }

    /// The operation name, as logs spell it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::And => "and",
            Self::AndReverse => "andReverse",
            Self::Copy => "copy",
            Self::AndInverted => "andInverted",
            Self::NoOp => "noOp",
            Self::Xor => "xor",
            Self::Or => "or",
            Self::Nor => "nor",
            Self::Equivalent => "equivalent",
            Self::Invert => "invert",
            Self::OrReverse => "orReverse",
            Self::CopyInverted => "copyInverted",
            Self::OrInverted => "orInverted",
            Self::Nand => "nand",
            Self::Set => "set",
        }
    }

    /// True when translating this operation needs the
    /// `logicOp` device feature: everything but Copy and
    /// NoOp.
    pub fn needs_logic_op_feature(self) -> bool {
        !matches!(self, Self::Copy | Self::NoOp)
    }
}

/// True when a guest `MTLBlendFactor` code is a Source1
/// factor (`Source1Color`, `OneMinusSource1Color`,
/// `Source1Alpha`, `OneMinusSource1Alpha`, codes 15-18),
/// which needs the `dualSrcBlend` device feature.
pub fn blend_factor_needs_dual_src_blend(code: u32) -> bool {
    (15..=18).contains(&code)
}

impl PipelineRequirements {
    /// Fold a color-blend state's logic operation into the
    /// requirements: Copy and NoOp add nothing, every
    /// other operation needs `logicOp`.
    pub fn with_logic_op(mut self, op: ColorLogicOp) -> Self {
        if op.needs_logic_op_feature() {
            self.logic_op = true;
        }
        self
    }

    /// Fold guest `MTLBlendFactor` codes into the
    /// requirements: any Source1 factor needs
    /// `dualSrcBlend`.
    pub fn with_blend_factor_codes(mut self, codes: &[u32]) -> Self {
        if codes.iter().copied().any(blend_factor_needs_dual_src_blend) {
            self.dual_src_blend = true;
        }
        self
    }
}

/// The `VkPhysicalDeviceFeatures` fields device creation
/// enables for a device reporting `features`: exactly the
/// floor features the device reports, required and
/// optional alike. Requesting an absent feature fails
/// device creation, and shaders may only use what is
/// enabled, so an absent optional feature (`logicOp` and
/// `dualSrcBlend` on Mali-G720/Immortalis-G925) stays
/// disabled and refuses only the pipelines that need it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CoreFeaturesToEnable {
    pub shader_int64: bool,
    pub large_points: bool,
    pub shader_clip_distance: bool,
    pub shader_tessellation_and_geometry_point_size: bool,
    pub multi_viewport: bool,
    pub vertex_pipeline_stores_and_atomics: bool,
    pub logic_op: bool,
    pub dual_src_blend: bool,
}

/// Derive the core feature enablement from the queried
/// device features. Pure, so the enable-where-reported
/// rule is testable without a device.
pub fn core_features_to_enable(features: &DriverFeatures) -> CoreFeaturesToEnable {
    CoreFeaturesToEnable {
        shader_int64: features.shader_int64,
        large_points: features.large_points,
        shader_clip_distance: features.shader_clip_distance,
        shader_tessellation_and_geometry_point_size: features
            .shader_tessellation_and_geometry_point_size,
        multi_viewport: features.multi_viewport,
        vertex_pipeline_stores_and_atomics: features.vertex_pipeline_stores_and_atomics,
        logic_op: features.logic_op,
        dual_src_blend: features.dual_src_blend,
    }
}

/// Typed refusal of one pipeline on a device missing an
/// optional feature the pipeline needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineRefusal {
    /// Needed optional features the device lacks, in report
    /// order. Never empty.
    pub missing: Vec<OptionalFeature>,
}

impl PipelineRefusal {
    /// Comma-joined names of the missing features.
    pub fn missing_names(&self) -> String {
        self.missing
            .iter()
            .map(|f| f.name())
            .collect::<Vec<_>>()
            .join(",")
    }
}

impl std::fmt::Display for PipelineRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "pipeline refused: device lacks optional Vulkan feature(s) {}",
            self.missing_names()
        )
    }
}

impl std::error::Error for PipelineRefusal {}

/// SPIR-V opcode `OpCapability`.
const SPIRV_OP_CAPABILITY: u32 = 17;
/// SPIR-V opcode `OpVariable`.
const SPIRV_OP_VARIABLE: u32 = 59;
/// SPIR-V opcode `OpStore`.
const SPIRV_OP_STORE: u32 = 62;
/// SPIR-V opcode `OpImageWrite`.
const SPIRV_OP_IMAGE_WRITE: u32 = 98;
/// SPIR-V atomic opcodes run `OpAtomicLoad` (227) through
/// `OpAtomicIAdd` and peers (238).
const SPIRV_OP_ATOMIC_FIRST: u32 = 227;
const SPIRV_OP_ATOMIC_LAST: u32 = 238;
/// SPIR-V storage class `Image` (storage image).
const SPIRV_STORAGE_IMAGE: u32 = 11;
/// SPIR-V storage class `StorageBuffer`.
const SPIRV_STORAGE_BUFFER: u32 = 12;

/// Walk a SPIR-V module's instructions, calling `visit`
/// with (opcode, operands). Stops at the first malformed
/// instruction; a bad module is rejected at shader-module
/// creation, not here.
fn walk_spirv(module: &[u32], mut visit: impl FnMut(u32, &[u32])) {
    if module.first() != Some(&0x0723_0203) {
        return;
    }
    let mut index = 5; // magic, version, generator, bound, schema
    while index < module.len() {
        let word = module[index];
        let word_count = (word >> 16) as usize;
        let opcode = word & 0xffff;
        if word_count == 0 || index + word_count > module.len() {
            return;
        }
        visit(opcode, &module[index + 1..index + word_count]);
        index += word_count;
    }
}

fn scan_spirv_capabilities(module: &[u32], requirements: &mut PipelineRequirements) {
    walk_spirv(module, |opcode, operands| {
        if opcode == SPIRV_OP_CAPABILITY {
            match operands.first() {
                // Capability ClipDistance.
                Some(3) => requirements.shader_clip_distance = true,
                // Capabilities TessellationPointSize,
                // GeometryPointSize.
                Some(23) | Some(24) => {
                    requirements.shader_tessellation_and_geometry_point_size = true
                }
                _ => {}
            }
        }
    });
}

fn spirv_vertex_stores(module: &[u32]) -> bool {
    let mut has_storage_variable = false;
    let mut has_store = false;
    walk_spirv(module, |opcode, operands| {
        match opcode {
            SPIRV_OP_VARIABLE => {
                // Operands: result type, result id, storage
                // class.
                if matches!(
                    operands.get(2),
                    Some(&SPIRV_STORAGE_IMAGE) | Some(&SPIRV_STORAGE_BUFFER)
                ) {
                    has_storage_variable = true;
                }
            }
            SPIRV_OP_STORE | SPIRV_OP_IMAGE_WRITE => has_store = true,
            SPIRV_OP_ATOMIC_FIRST..=SPIRV_OP_ATOMIC_LAST => has_store = true,
            _ => {}
        }
    });
    has_storage_variable && has_store
}

/// A `VkDriverId` value from
/// `VkPhysicalDeviceDriverProperties`. Vendor workarounds
/// key on this and nothing looser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverId(pub u32);

impl DriverId {
    /// No driver properties were readable (pre-1.2 device
    /// without `VK_KHR_driver_properties`, or the query
    /// failed). 0 is not a valid `VkDriverId`, so it never
    /// matches a workaround.
    pub const UNKNOWN: Self = Self(0);
    pub const QUALCOMM_PROPRIETARY: Self = Self(8);
    pub const ARM_PROPRIETARY: Self = Self(9);
    pub const MESA_LLVMPIPE: Self = Self(13);
    pub const MESA_TURNIP: Self = Self(18);

    /// Stable log spelling for the capability line.
    pub fn name(self) -> String {
        match self {
            Self::UNKNOWN => "unknown".to_string(),
            Self::QUALCOMM_PROPRIETARY => "qualcomm-proprietary".to_string(),
            Self::ARM_PROPRIETARY => "arm-proprietary".to_string(),
            Self::MESA_LLVMPIPE => "mesa-llvmpipe".to_string(),
            Self::MESA_TURNIP => "mesa-turnip".to_string(),
            Self(value) => format!("driver-id-{value}"),
        }
    }
}

/// The selected driver's identity: the driver id the
/// workaround guard keys on, plus the driver name for logs
/// only. The name never selects a workaround.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverIdentity {
    pub driver_id: DriverId,
    pub driver_name: String,
}

impl Default for DriverIdentity {
    fn default() -> Self {
        Self {
            driver_id: DriverId::UNKNOWN,
            driver_name: String::new(),
        }
    }
}

/// A vendor-driver workaround, scoped to exactly one
/// driver id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VendorWorkaround {
    /// Adreno 840 FlexRender two-subpass own-inputs
    /// workaround. Applies only under the Qualcomm
    /// proprietary driver; Turnip on the same silicon does
    /// not have the defect.
    Adreno840FlexRenderTwoSubpass,
}

impl VendorWorkaround {
    pub fn name(self) -> &'static str {
        match self {
            Self::Adreno840FlexRenderTwoSubpass => "adreno840-flexrender-two-subpass",
        }
    }

    /// The only driver id this workaround may run under.
    pub fn required_driver_id(self) -> DriverId {
        match self {
            Self::Adreno840FlexRenderTwoSubpass => DriverId::QUALCOMM_PROPRIETARY,
        }
    }

    /// Whether the workaround applies to `identity`. Keys
    /// on the driver id alone: device name and vendor id
    /// are never consulted, so the same silicon under
    /// Turnip (or an unknown driver) does not get the
    /// workaround.
    pub fn applies_to(self, identity: &DriverIdentity) -> bool {
        identity.driver_id == self.required_driver_id()
    }
}

/// Every workaround, in report order.
pub const VENDOR_WORKAROUNDS: [VendorWorkaround; 1] =
    [VendorWorkaround::Adreno840FlexRenderTwoSubpass];

/// Workarounds active for `identity`, in report order.
pub fn active_workarounds(identity: &DriverIdentity) -> Vec<VendorWorkaround> {
    VENDOR_WORKAROUNDS
        .iter()
        .copied()
        .filter(|w| w.applies_to(identity))
        .collect()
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
/// Creation conditions the feature set alone does not
/// carry: queried extension-feature states and the device
/// API level, read by `vulkan.rs` at creation time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CreationConditions {
    /// Rasterization-order color attachment access is
    /// present (extension offered and feature true).
    pub rasterization_order_color: bool,
    /// The tile-image color-read feature is present.
    pub tile_color_read: bool,
    /// The device is pre-Vulkan-1.2, so the layer/viewport
    /// outputs ride the extension instead of core.
    pub pre_1_2: bool,
}

pub fn creation_extensions_to_enable(
    features: &DriverFeatures,
    offered: &[CreationExtension],
    conditions: &CreationConditions,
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
            Some(ExtensionPlacement::OptionalFetchBarrierSkip) => {
                if conditions.rasterization_order_color {
                    enabled.push(ext);
                }
            }
            Some(ExtensionPlacement::OptionalFetchCoherent) => {
                if conditions.tile_color_read {
                    enabled.push(ext);
                }
            }
            Some(ExtensionPlacement::OptionalRobustness) => enabled.push(ext),
            Some(ExtensionPlacement::OptionalLayerViewport) => {
                if conditions.pre_1_2 {
                    enabled.push(ext);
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
            (
                FloorFeature::NullDescriptor,
                DriverFeatures {
                    null_descriptor: false,
                    ..full
                },
            ),
        ] {
            let evaluation = evaluate_floor(&features);
            assert!(!evaluation.meets_floor());
            assert_eq!(evaluation.missing_required, vec![feature]);
            assert_eq!(evaluation.missing_names(), feature.name());
            assert!(evaluation.missing_optional.is_empty());
        }
    }

    /// The Mali-G715 shape from iDroid #163: every required
    /// feature present, some optional ones absent. The
    /// device meets the floor and renders; the optional
    /// misses are named distinctly.
    fn mali_features() -> DriverFeatures {
        DriverFeatures {
            robust_image_access2: false,
            shader_clip_distance: false,
            shader_tessellation_and_geometry_point_size: false,
            multi_viewport: false,
            vertex_pipeline_stores_and_atomics: false,
            ..DriverFeatures::full_floor()
        }
    }

    #[test]
    fn mali_shape_meets_floor_with_named_optional_misses() {
        let evaluation = evaluate_floor(&mali_features());
        assert!(evaluation.meets_floor());
        assert!(evaluation.missing_required.is_empty());
        assert_eq!(evaluation.missing_names(), "");
        assert_eq!(evaluation.missing_optional, OPTIONAL_FEATURES[..5].to_vec());
        assert_eq!(
            evaluation.optional_missing_names(),
            "robustImageAccess2,shaderClipDistance,\
             shaderTessellationAndGeometryPointSize,multiViewport,\
             vertexPipelineStoresAndAtomics"
        );
    }

    #[test]
    fn each_optional_absence_meets_floor_individually() {
        let full = DriverFeatures::full_floor();
        for (feature, features) in [
            (
                OptionalFeature::RobustImageAccess2,
                DriverFeatures {
                    robust_image_access2: false,
                    ..full
                },
            ),
            (
                OptionalFeature::ShaderClipDistance,
                DriverFeatures {
                    shader_clip_distance: false,
                    ..full
                },
            ),
            (
                OptionalFeature::ShaderTessellationAndGeometryPointSize,
                DriverFeatures {
                    shader_tessellation_and_geometry_point_size: false,
                    ..full
                },
            ),
            (
                OptionalFeature::MultiViewport,
                DriverFeatures {
                    multi_viewport: false,
                    ..full
                },
            ),
            (
                OptionalFeature::VertexPipelineStoresAndAtomics,
                DriverFeatures {
                    vertex_pipeline_stores_and_atomics: false,
                    ..full
                },
            ),
            (
                OptionalFeature::LogicOp,
                DriverFeatures {
                    logic_op: false,
                    ..full
                },
            ),
            (
                OptionalFeature::DualSrcBlend,
                DriverFeatures {
                    dual_src_blend: false,
                    ..full
                },
            ),
        ] {
            let evaluation = evaluate_floor(&features);
            assert!(evaluation.meets_floor(), "{}", feature.name());
            assert_eq!(evaluation.missing_optional, vec![feature]);
            assert_eq!(evaluation.optional_missing_names(), feature.name());
        }
    }

    #[test]
    fn null_descriptor_absence_fails_required() {
        // Everything else present, optional tier included:
        // nullDescriptor alone gates the device.
        let features = DriverFeatures {
            null_descriptor: false,
            ..DriverFeatures::full_floor()
        };
        let evaluation = evaluate_floor(&features);
        assert!(!evaluation.meets_floor());
        assert_eq!(
            evaluation.missing_required,
            vec![FloorFeature::NullDescriptor]
        );
        assert_eq!(evaluation.missing_names(), "nullDescriptor");
    }

    #[test]
    fn pipeline_refusal_names_the_absent_optional_feature() {
        let mali = mali_features();

        // A pipeline needing nothing optional creates fine
        // on the Mali shape.
        assert_eq!(PipelineRequirements::default().check(&mali), Ok(()));

        // A clip-distance pipeline is refused, naming the
        // feature, while the device itself stays usable.
        let clip = PipelineRequirements {
            shader_clip_distance: true,
            ..PipelineRequirements::default()
        };
        let refusal = clip.check(&mali).unwrap_err();
        assert_eq!(refusal.missing, vec![OptionalFeature::ShaderClipDistance]);
        assert_eq!(
            refusal.to_string(),
            "pipeline refused: device lacks optional Vulkan feature(s) shaderClipDistance"
        );

        // Multiple needs name every absent one, in report
        // order, and pass once the features are present.
        let broad = PipelineRequirements {
            robust_image_access2: true,
            multi_viewport: true,
            vertex_pipeline_stores_and_atomics: true,
            ..PipelineRequirements::default()
        };
        assert_eq!(
            broad.check(&mali).unwrap_err().missing,
            vec![
                OptionalFeature::RobustImageAccess2,
                OptionalFeature::MultiViewport,
                OptionalFeature::VertexPipelineStoresAndAtomics,
            ]
        );
        assert_eq!(broad.check(&DriverFeatures::full_floor()), Ok(()));
    }

    /// Minimal SPIR-V module: header plus the given
    /// (opcode, operands) instructions.
    fn spirv_module(instructions: &[(u32, &[u32])]) -> Vec<u32> {
        let mut words = vec![0x0723_0203, 0x0001_0000, 0, 16, 0];
        for (opcode, operands) in instructions {
            words.push((((operands.len() + 1) as u32) << 16) | opcode);
            words.extend_from_slice(operands);
        }
        words
    }

    #[test]
    fn spirv_scan_derives_pipeline_requirements() {
        let plain_vert = spirv_module(&[(SPIRV_OP_CAPABILITY, &[1])]);
        let plain_frag = spirv_module(&[(SPIRV_OP_CAPABILITY, &[1])]);
        let plain = PipelineRequirements::from_spirv(&plain_vert, &plain_frag, 1);
        assert_eq!(plain, PipelineRequirements::default());

        // ClipDistance capability in the fragment module.
        let clip_frag = spirv_module(&[(SPIRV_OP_CAPABILITY, &[3])]);
        assert!(PipelineRequirements::from_spirv(&plain_vert, &clip_frag, 1).shader_clip_distance);

        // GeometryPointSize capability.
        let geom_vert = spirv_module(&[(SPIRV_OP_CAPABILITY, &[24])]);
        assert!(
            PipelineRequirements::from_spirv(&geom_vert, &plain_frag, 1)
                .shader_tessellation_and_geometry_point_size
        );

        // Vertex storage variable plus a store: stores and
        // atomics. The variable alone (read-only use) does
        // not need the feature.
        let store_vert = spirv_module(&[
            (SPIRV_OP_VARIABLE, &[2, 3, SPIRV_STORAGE_BUFFER]),
            (SPIRV_OP_STORE, &[3, 4]),
        ]);
        assert!(
            PipelineRequirements::from_spirv(&store_vert, &plain_frag, 1)
                .vertex_pipeline_stores_and_atomics
        );
        let read_vert = spirv_module(&[(SPIRV_OP_VARIABLE, &[2, 3, SPIRV_STORAGE_BUFFER])]);
        assert!(
            !PipelineRequirements::from_spirv(&read_vert, &plain_frag, 1)
                .vertex_pipeline_stores_and_atomics
        );

        // Two viewports need multiViewport; malformed SPIR-V
        // yields no requirements (module creation rejects
        // it later).
        assert!(PipelineRequirements::from_spirv(&plain_vert, &plain_frag, 2).multi_viewport);
        assert_eq!(
            PipelineRequirements::from_spirv(&[0], &[0], 1),
            PipelineRequirements::default()
        );
    }

    #[test]
    fn workaround_keys_on_driver_id_alone() {
        let workaround = VendorWorkaround::Adreno840FlexRenderTwoSubpass;
        let qualcomm = DriverIdentity {
            driver_id: DriverId::QUALCOMM_PROPRIETARY,
            driver_name: "Qualcomm Technologies Inc. Adreno Vulkan Driver".to_string(),
        };
        assert!(workaround.applies_to(&qualcomm));
        assert_eq!(active_workarounds(&qualcomm), vec![workaround]);

        // Same silicon, same marketing name, Turnip driver
        // id: no workaround. The name is never consulted.
        let turnip = DriverIdentity {
            driver_id: DriverId::MESA_TURNIP,
            driver_name: "Adreno 840".to_string(),
        };
        assert!(!workaround.applies_to(&turnip));
        assert!(active_workarounds(&turnip).is_empty());

        // Unknown identity never matches.
        assert!(!workaround.applies_to(&DriverIdentity::default()));
        assert_eq!(DriverId::UNKNOWN.name(), "unknown");
        assert_eq!(DriverId(99).name(), "driver-id-99");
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
        assert_eq!(mali_eval.missing_required, vec![FloorFeature::ShaderOutputLayer]);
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
        assert_eq!(eval.missing_required, vec![FloorFeature::ShaderInt64]);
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
    fn floor_table_places_every_creation_extension_exactly_once() {
        let check = floor_table_check();
        assert!(
            check.is_complete(),
            "floor table drifted from the creation set: unplaced={:?} uncreated={:?} \
             duplicate_creation={:?} duplicate_placed={:?}",
            check.unplaced, check.uncreated, check.duplicate_creation, check.duplicate_placed
        );
        // The placed set equals the creation set exactly:
        // same extensions, same names, same count.
        let mut placed: Vec<&str> = placed_extensions().map(|e| e.name()).collect();
        let mut creation: Vec<&str> = CREATION_EXTENSIONS.iter().map(|e| e.name()).collect();
        placed.sort_unstable();
        creation.sort_unstable();
        assert_eq!(placed, creation);
        assert_eq!(FLOOR_TABLE.len(), CREATION_EXTENSIONS.len());
        for extension in CREATION_EXTENSIONS {
            let placement = extension_placement(extension)
                .unwrap_or_else(|| panic!("{} has no floor-table placement", extension.name()));
            assert!(
                !placement.gates_floor(),
                "{} is placed as floor-gating; no creation extension gates the floor",
                extension.name()
            );
        }
        assert_eq!(
            extension_placement(CreationExtension::CalibratedTimestampsExt),
            Some(ExtensionPlacement::OptionalTiming)
        );
        assert_eq!(
            extension_placement(CreationExtension::CalibratedTimestampsKhr),
            Some(ExtensionPlacement::OptionalTiming)
        );
        assert_eq!(
            extension_placement(CreationExtension::RasterizationOrderAttachmentAccess),
            Some(ExtensionPlacement::OptionalFetchBarrierSkip)
        );
        assert_eq!(
            extension_placement(CreationExtension::ShaderTileImage),
            Some(ExtensionPlacement::OptionalFetchCoherent)
        );
    }

    #[test]
    fn unplaced_creation_extension_fails_the_floor_table_check() {
        // An extension creation may enable that the floor
        // table never placed: the tile-image entry added
        // to creation against a table that stops at
        // rasterization-order access.
        let short_table = &FLOOR_TABLE[..3];
        let check = check_floor_table(&CREATION_EXTENSIONS, short_table);
        assert!(!check.is_complete());
        assert_eq!(check.unplaced, CREATION_EXTENSIONS[3..].to_vec());
        assert!(check.uncreated.is_empty());

        // The mirror drift: a placed extension creation no
        // longer enables.
        let short_creation = &CREATION_EXTENSIONS[..3];
        let check = check_floor_table(short_creation, &FLOOR_TABLE);
        assert!(!check.is_complete());
        assert_eq!(check.uncreated, CREATION_EXTENSIONS[3..].to_vec());
        assert!(check.unplaced.is_empty());

        // Duplicates on either side are drift too.
        let dup_creation = [
            CreationExtension::ShaderTileImage,
            CreationExtension::ShaderTileImage,
        ];
        let check = check_floor_table(&dup_creation, &FLOOR_TABLE[3..]);
        assert!(!check.is_complete());
        assert_eq!(
            check.duplicate_creation,
            vec![CreationExtension::ShaderTileImage]
        );
        let dup_table = [FLOOR_TABLE[3], FLOOR_TABLE[3]];
        let check = check_floor_table(&CREATION_EXTENSIONS[3..], &dup_table);
        assert!(!check.is_complete());
        assert_eq!(
            check.duplicate_placed,
            vec![CreationExtension::ShaderTileImage]
        );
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
        let drift = floor_table_check();
        assert!(drift.is_complete(), "floor table drift: {drift:?}");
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
        assert_eq!(drift.unplaced, CREATION_EXTENSIONS[3..].to_vec());
        assert!(drift.uncreated.is_empty() && drift.duplicates.is_empty());

        // Uncreated: a table row creation cannot enable.
        let drift = check_floor_table_sets(&CREATION_EXTENSIONS[..3], &FLOOR_TABLE);
        assert_eq!(drift.uncreated, CREATION_EXTENSIONS[3..].to_vec());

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
            creation_extensions_to_enable(
                &DriverFeatures::full_psb(),
                &all,
                &CreationConditions::default()
            ),
            vec![
                CreationExtension::CalibratedTimestampsExt,
                CreationExtension::Robustness2,
                CreationExtension::BufferDeviceAddressKhr,
            ]
        );
        // No bufferDeviceAddress feature: no BDA extension
        // enables, timing still does.
        assert_eq!(
            creation_extensions_to_enable(
                &DriverFeatures::full_floor(),
                &all,
                &CreationConditions::default()
            ),
            vec![
                CreationExtension::CalibratedTimestampsExt,
                CreationExtension::Robustness2,
            ]
        );
        // KHR-only offers enable the KHR entries.
        let khr_only = vec![
            CreationExtension::CalibratedTimestampsKhr,
            CreationExtension::BufferDeviceAddressKhr,
        ];
        assert_eq!(
            creation_extensions_to_enable(
                &DriverFeatures::full_psb(),
                &khr_only,
                &CreationConditions::default()
            ),
            khr_only
        );
        // EXT-only BDA offer enables the EXT entry.
        assert_eq!(
            creation_extensions_to_enable(
                &DriverFeatures::full_psb(),
                &[CreationExtension::BufferDeviceAddressExt],
                &CreationConditions::default()
            ),
            vec![CreationExtension::BufferDeviceAddressExt]
        );
        // Nothing offered enables nothing.
        assert!(creation_extensions_to_enable(
            &DriverFeatures::full_psb(),
            &[],
            &CreationConditions::default()
        )
        .is_empty());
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
