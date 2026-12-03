//! IPA loader round 8: WatchKit bundle discovery and
//! device-capability thinning variant selection.
//!
//! Nothing in the loader looks inside `Watch/`.
//! `discover_watch8` scans an opened archive the way
//! `extensions::find_extensions` scans `PlugIns/`: watch
//! apps under `Watch/<Name>.app`, their extensions under
//! `Watch/<Name>.app/PlugIns/*.appex`, embedded `.app`
//! bundles hiding in a watch app's `PlugIns`, and legacy
//! WatchKit extensions in the companion app's own
//! `PlugIns`. Each bundle's Info.plist is parsed and
//! classified (watch app by `WKApplication` or the legacy
//! `WKWatchKitApp`, watch extension by the
//! `com.apple.watchkit` extension point), then validated
//! against the companion bundle id: a watch app id must
//! sit under the companion id, a declared
//! `WKCompanionAppBundleIdentifier` must name the
//! companion, an extension id must sit under its watch
//! app, and a declared `WKAppBundleIdentifier` must name
//! that watch app. Problems are collected as issues;
//! a bundle with a missing or broken plist is reported,
//! not fatal.
//!
//! `select_variant8` extends `thinning` from a plain
//! family/arch/iOS filter to capability-based variant
//! selection: one binary slice (arm64e preferred when
//! the device supports it, then the highest minimum iOS
//! the device satisfies), asset and on-demand slices at
//! the device's screen scale (exact scale first, then
//! nearest higher, then highest lower — memory-tier-0
//! devices prefer the lower scale to save memory), GPU
//! floors honored, and every dropped slice carrying its
//! reason. Tie-breaks are by slice id, so selection is
//! deterministic for a given catalog.

use crate::thinning::{AppSlice, DeviceFamily, DeviceSpec, SliceArch};
use crate::{IpaArchive, IpaError};
use app_environment::plist::{parse_plist_dict, PlistValue};
use macho_parser::{MachOParser, Parser};
use std::collections::HashSet;

// ---------------------------------------------------------------------
// WatchKit discovery
// ---------------------------------------------------------------------

/// The WatchKit extension point identifier.
pub const WATCHKIT_EXTENSION_POINT8: &str = "com.apple.watchkit";

/// What a discovered Watch bundle is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchBundleKind8 {
    WatchApp,
    WatchExtension,
    /// An `.appex` inside a watch app whose extension
    /// point is not WatchKit (WidgetKit complications
    /// and friends live there legitimately).
    OtherExtension,
}

/// One bundle found under `Watch/` (or a legacy WatchKit
/// extension in the companion's `PlugIns`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchBundle8 {
    /// Bundle directory zip path, no trailing slash.
    pub path: String,
    /// Bundle directory name, e.g. `TestWatch.app`.
    pub name: String,
    pub kind: WatchBundleKind8,
    pub bundle_id: Option<String>,
    pub executable_name: Option<String>,
    /// True when the executable entry exists and parses
    /// as a Mach-O.
    pub binary_is_macho: bool,
    /// `WKApplication` is true (modern watch app).
    pub wk_application: bool,
    /// `WKWatchKitApp` is true (legacy WatchKit 1 app).
    pub wk_watchkit_app: bool,
    /// `WKCompanionAppBundleIdentifier`, when declared.
    pub companion_bundle_id: Option<String>,
    /// `WKAppBundleIdentifier` on an extension, when
    /// declared (top level or inside `NSExtension`).
    pub watch_app_bundle_id: Option<String>,
    pub extension_point: Option<String>,
    /// Zip path of the containing watch app, for
    /// extensions inside one.
    pub parent_watch_app: Option<String>,
}

/// One problem found in the Watch bundles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchIssue8 {
    MissingInfoPlist { path: String },
    InvalidInfoPlist { path: String, message: String },
    MissingBundleId { path: String },
    MissingExecutableKey { path: String },
    MissingExecutable { path: String, executable: String },
    ExecutableNotMachO { path: String, executable: String },
    /// A `.app` under `Watch/` with neither
    /// `WKApplication` nor `WKWatchKitApp` true.
    NotAWatchApp { path: String },
    /// Watch app id is not `<companion>.watchkitapp` and
    /// does not start with `<companion>.`.
    WatchAppBundleIdMismatch {
        bundle_id: String,
        companion: String,
    },
    /// Declared companion id names a different app.
    CompanionMismatch {
        bundle_id: String,
        declared_companion: String,
        companion: String,
    },
    /// A legacy WatchKit 1 app without
    /// `WKCompanionAppBundleIdentifier`.
    MissingCompanionKey { bundle_id: String },
    /// Extension id does not start with its watch app id
    /// plus a dot.
    ExtensionBundleIdMismatch {
        bundle_id: String,
        watch_app: String,
    },
    /// Declared `WKAppBundleIdentifier` names a different
    /// watch app.
    ExtensionWatchAppMismatch {
        bundle_id: String,
        declared_watch_app: String,
        watch_app: String,
    },
    /// An `.appex` with no extension point at all.
    MissingExtensionPoint { path: String },
    /// A watch extension with no watch app to extend.
    WatchExtensionWithoutWatchApp { path: String },
    /// An `.app` embedded in a watch app's `PlugIns`.
    EmbeddedWatchAppInPlugIns { path: String },
    MultipleWatchApps { count: usize },
}

/// The Watch discovery verdict for one archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchReport8 {
    pub companion_bundle_id: String,
    pub watch_apps: Vec<WatchBundle8>,
    pub watch_extensions: Vec<WatchBundle8>,
    pub other_extensions: Vec<WatchBundle8>,
    pub issues: Vec<WatchIssue8>,
}

impl WatchReport8 {
    pub fn has_watch_app8(&self) -> bool {
        !self.watch_apps.is_empty()
    }

    pub fn is_clean8(&self) -> bool {
        self.issues.is_empty()
    }

    /// The first watch app, when one exists.
    pub fn watch_app8(&self) -> Option<&WatchBundle8> {
        self.watch_apps.first()
    }
}

fn plist_str8(dict: &[(String, PlistValue)], key: &str) -> Option<String> {
    dict.iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| v.as_str().map(|s| s.to_string()))
}

fn plist_bool8(dict: &[(String, PlistValue)], key: &str) -> bool {
    dict.iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| v.as_bool())
        .unwrap_or(false)
}

fn extension_point8(dict: &[(String, PlistValue)]) -> Option<String> {
    dict.iter()
        .find(|(k, _)| k == "NSExtension")
        .and_then(|(_, v)| v.dict_get("NSExtensionPointIdentifier"))
        .and_then(|v| v.as_str().map(|s| s.to_string()))
}

fn watch_app_id_key8(dict: &[(String, PlistValue)]) -> Option<String> {
    plist_str8(dict, "WKAppBundleIdentifier").or_else(|| {
        dict.iter()
            .find(|(k, _)| k == "NSExtension")
            .and_then(|(_, v)| v.dict_get("WKAppBundleIdentifier"))
            .and_then(|v| v.as_str().map(|s| s.to_string()))
    })
}

/// Read one bundle directory's Info.plist and executable
/// state. Plist problems become issues; archive read
/// failures (bad CRC, truncation) stay errors.
fn read_watch_bundle8(
    archive: &IpaArchive,
    bundle_dir: &str,
    kind_hint: WatchBundleKind8,
    parent_watch_app: Option<String>,
    issues: &mut Vec<WatchIssue8>,
) -> Result<WatchBundle8, IpaError> {
    let name = bundle_dir
        .rsplit('/')
        .next()
        .unwrap_or(bundle_dir)
        .to_string();
    let plist_path = format!("{bundle_dir}/Info.plist");
    let dict = match archive.read(&plist_path)? {
        Some(bytes) => match parse_plist_dict(&String::from_utf8_lossy(&bytes)) {
            Ok(dict) => Some(dict),
            Err(e) => {
                issues.push(WatchIssue8::InvalidInfoPlist {
                    path: bundle_dir.to_string(),
                    message: e.to_string(),
                });
                None
            }
        },
        None => {
            issues.push(WatchIssue8::MissingInfoPlist {
                path: bundle_dir.to_string(),
            });
            None
        }
    };
    let (bundle_id, executable_name, wk_application, wk_watchkit_app, companion, watch_app_id, point) =
        match &dict {
            Some(dict) => (
                plist_str8(dict, "CFBundleIdentifier"),
                plist_str8(dict, "CFBundleExecutable"),
                plist_bool8(dict, "WKApplication"),
                plist_bool8(dict, "WKWatchKitApp"),
                plist_str8(dict, "WKCompanionAppBundleIdentifier"),
                watch_app_id_key8(dict),
                extension_point8(dict),
            ),
            None => (None, None, false, false, None, None, None),
        };
    if dict.is_some() && bundle_id.is_none() {
        issues.push(WatchIssue8::MissingBundleId {
            path: bundle_dir.to_string(),
        });
    }
    let kind = match kind_hint {
        WatchBundleKind8::WatchApp => WatchBundleKind8::WatchApp,
        _ => {
            if point.as_deref() == Some(WATCHKIT_EXTENSION_POINT8) {
                WatchBundleKind8::WatchExtension
            } else {
                WatchBundleKind8::OtherExtension
            }
        }
    };
    let mut binary_is_macho = false;
    match &executable_name {
        Some(executable) => {
            let exec_path = format!("{bundle_dir}/{executable}");
            match archive.read(&exec_path)? {
                Some(bytes) => {
                    binary_is_macho = Parser::parse(&bytes).is_ok();
                    if !binary_is_macho {
                        issues.push(WatchIssue8::ExecutableNotMachO {
                            path: bundle_dir.to_string(),
                            executable: executable.clone(),
                        });
                    }
                }
                None => issues.push(WatchIssue8::MissingExecutable {
                    path: bundle_dir.to_string(),
                    executable: executable.clone(),
                }),
            }
        }
        None => {
            if dict.is_some() {
                issues.push(WatchIssue8::MissingExecutableKey {
                    path: bundle_dir.to_string(),
                });
            }
        }
    }
    Ok(WatchBundle8 {
        path: bundle_dir.to_string(),
        name,
        kind,
        bundle_id,
        executable_name,
        binary_is_macho,
        wk_application,
        wk_watchkit_app,
        companion_bundle_id: companion,
        watch_app_bundle_id: watch_app_id,
        extension_point: point,
        parent_watch_app,
    })
}

/// Distinct bundle directory names directly under
/// `prefix` ending in `suffix`, sorted.
fn bundle_dirs8(names: &[&str], prefix: &str, suffix: &str) -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    for name in names {
        let Some(rest) = name.strip_prefix(prefix) else {
            continue;
        };
        let Some((dir, _)) = rest.split_once('/') else {
            continue;
        };
        if dir.ends_with(suffix) && !dirs.contains(&dir.to_string()) {
            dirs.push(dir.to_string());
        }
    }
    dirs.sort();
    dirs
}

/// Discover and validate the Watch bundles of one
/// archive. `app_dir` is the companion `.app` zip path,
/// with or without a trailing slash;
/// `companion_bundle_id` is the companion app's
/// `CFBundleIdentifier` the Watch bundles must pair with.
pub fn discover_watch8(
    archive: &IpaArchive,
    app_dir: &str,
    companion_bundle_id: &str,
) -> Result<WatchReport8, IpaError> {
    let app_dir = if app_dir.ends_with('/') {
        app_dir.to_string()
    } else {
        format!("{app_dir}/")
    };
    let names = archive.names();
    let mut issues = Vec::new();
    let mut watch_apps = Vec::new();
    let mut watch_extensions = Vec::new();
    let mut other_extensions = Vec::new();

    let watch_prefix = format!("{app_dir}Watch/");
    for app_name in bundle_dirs8(&names, &watch_prefix, ".app") {
        let app_path = format!("{watch_prefix}{app_name}");
        let app = read_watch_bundle8(
            archive,
            &app_path,
            WatchBundleKind8::WatchApp,
            None,
            &mut issues,
        )?;
        // Extensions and embedded apps in this watch app's PlugIns.
        let plugins_prefix = format!("{app_path}/PlugIns/");
        for appex_name in bundle_dirs8(&names, &plugins_prefix, ".appex") {
            let appex_path = format!("{plugins_prefix}{appex_name}");
            let ext = read_watch_bundle8(
                archive,
                &appex_path,
                WatchBundleKind8::OtherExtension,
                Some(app_path.clone()),
                &mut issues,
            )?;
            match ext.kind {
                WatchBundleKind8::WatchExtension => watch_extensions.push(ext),
                _ => other_extensions.push(ext),
            }
        }
        for embedded_name in bundle_dirs8(&names, &plugins_prefix, ".app") {
            let embedded_path = format!("{plugins_prefix}{embedded_name}");
            issues.push(WatchIssue8::EmbeddedWatchAppInPlugIns {
                path: embedded_path.clone(),
            });
            let embedded = read_watch_bundle8(
                archive,
                &embedded_path,
                WatchBundleKind8::WatchApp,
                Some(app_path.clone()),
                &mut issues,
            )?;
            watch_apps.push(embedded);
        }
        watch_apps.push(app);
    }

    // Legacy WatchKit extensions in the companion's PlugIns.
    let companion_plugins = format!("{app_dir}PlugIns/");
    for appex_name in bundle_dirs8(&names, &companion_plugins, ".appex") {
        let appex_path = format!("{companion_plugins}{appex_name}");
        let ext = read_watch_bundle8(
            archive,
            &appex_path,
            WatchBundleKind8::OtherExtension,
            None,
            &mut issues,
        )?;
        if ext.kind == WatchBundleKind8::WatchExtension {
            watch_extensions.push(ext);
        }
    }

    watch_apps.sort_by(|a, b| a.path.cmp(&b.path));
    watch_extensions.sort_by(|a, b| a.path.cmp(&b.path));
    other_extensions.sort_by(|a, b| a.path.cmp(&b.path));

    let top_level_apps = watch_apps
        .iter()
        .filter(|a| a.parent_watch_app.is_none())
        .count();
    if top_level_apps > 1 {
        issues.push(WatchIssue8::MultipleWatchApps {
            count: top_level_apps,
        });
    }

    for app in &watch_apps {
        if !app.wk_application && !app.wk_watchkit_app {
            issues.push(WatchIssue8::NotAWatchApp {
                path: app.path.clone(),
            });
        }
        if let Some(bundle_id) = &app.bundle_id {
            let expected = format!("{companion_bundle_id}.watchkitapp");
            let under_companion = bundle_id
                .strip_prefix(companion_bundle_id)
                .is_some_and(|rest| rest.starts_with('.'));
            if bundle_id != &expected && !under_companion {
                issues.push(WatchIssue8::WatchAppBundleIdMismatch {
                    bundle_id: bundle_id.clone(),
                    companion: companion_bundle_id.to_string(),
                });
            }
            match &app.companion_bundle_id {
                Some(declared) if declared != companion_bundle_id => {
                    issues.push(WatchIssue8::CompanionMismatch {
                        bundle_id: bundle_id.clone(),
                        declared_companion: declared.clone(),
                        companion: companion_bundle_id.to_string(),
                    });
                }
                None if app.wk_watchkit_app => {
                    issues.push(WatchIssue8::MissingCompanionKey {
                        bundle_id: bundle_id.clone(),
                    });
                }
                _ => {}
            }
        }
    }

    let watch_app_ids: Vec<&str> = watch_apps
        .iter()
        .filter_map(|a| a.bundle_id.as_deref())
        .collect();
    for ext in watch_extensions.iter().chain(other_extensions.iter()) {
        if ext.extension_point.is_none() {
            issues.push(WatchIssue8::MissingExtensionPoint {
                path: ext.path.clone(),
            });
        }
        if ext.kind != WatchBundleKind8::WatchExtension {
            continue;
        }
        let parent_id = ext
            .parent_watch_app
            .as_ref()
            .and_then(|parent| watch_apps.iter().find(|a| &a.path == parent))
            .and_then(|a| a.bundle_id.clone());
        let paired_id = parent_id.or_else(|| watch_app_ids.first().map(|s| s.to_string()));
        match paired_id {
            None => issues.push(WatchIssue8::WatchExtensionWithoutWatchApp {
                path: ext.path.clone(),
            }),
            Some(watch_app_id) => {
                if let Some(bundle_id) = &ext.bundle_id {
                    let under = bundle_id
                        .strip_prefix(&watch_app_id)
                        .is_some_and(|rest| rest.starts_with('.'));
                    if !under {
                        issues.push(WatchIssue8::ExtensionBundleIdMismatch {
                            bundle_id: bundle_id.clone(),
                            watch_app: watch_app_id.clone(),
                        });
                    }
                    if let Some(declared) = &ext.watch_app_bundle_id {
                        if declared != &watch_app_id {
                            issues.push(WatchIssue8::ExtensionWatchAppMismatch {
                                bundle_id: bundle_id.clone(),
                                declared_watch_app: declared.clone(),
                                watch_app: watch_app_id.clone(),
                            });
                        }
                    }
                }
            }
        }
    }

    Ok(WatchReport8 {
        companion_bundle_id: companion_bundle_id.to_string(),
        watch_apps,
        watch_extensions,
        other_extensions,
        issues,
    })
}

// ---------------------------------------------------------------------
// Capability-based thinning variant selection
// ---------------------------------------------------------------------

/// What a variant slice carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VariantKind8 {
    Binary,
    AssetCatalog,
    OnDemand,
}

/// One thinnable variant of an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantSlice8 {
    pub id: String,
    pub family: DeviceFamily,
    pub min_ios: (u16, u16),
    pub required_arch: SliceArch,
    /// Screen scale x100 (300 = @3x); `None` is
    /// scale-agnostic.
    pub scale_x100: Option<u32>,
    pub min_gpu_family: u32,
    pub size_bytes: u64,
    pub kind: VariantKind8,
}

impl VariantSlice8 {
    pub fn new8(
        id: &str,
        family: DeviceFamily,
        min_ios: (u16, u16),
        required_arch: SliceArch,
        scale_x100: Option<u32>,
        min_gpu_family: u32,
        size_bytes: u64,
        kind: VariantKind8,
    ) -> Self {
        Self {
            id: id.to_string(),
            family,
            min_ios,
            required_arch,
            scale_x100,
            min_gpu_family,
            size_bytes,
            kind,
        }
    }

    pub fn binary8(
        id: &str,
        family: DeviceFamily,
        min_ios: (u16, u16),
        required_arch: SliceArch,
        size_bytes: u64,
    ) -> Self {
        Self::new8(id, family, min_ios, required_arch, None, 0, size_bytes, VariantKind8::Binary)
    }

    pub fn asset8(
        id: &str,
        family: DeviceFamily,
        min_ios: (u16, u16),
        scale_x100: Option<u32>,
        size_bytes: u64,
    ) -> Self {
        Self::new8(
            id,
            family,
            min_ios,
            SliceArch::Arm64,
            scale_x100,
            0,
            size_bytes,
            VariantKind8::AssetCatalog,
        )
    }

    /// Lift a round-2 `AppSlice` into a variant slice.
    pub fn from_app_slice8(slice: &AppSlice, kind: VariantKind8) -> Self {
        Self {
            id: slice.id.clone(),
            family: slice.family,
            min_ios: slice.min_ios,
            required_arch: slice.arch,
            scale_x100: None,
            min_gpu_family: 0,
            size_bytes: slice.size_bytes,
            kind,
        }
    }
}

/// The device asking for variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceCapabilities8 {
    pub family: DeviceFamily,
    pub arch: SliceArch,
    pub ios: (u16, u16),
    pub screen_scale_x100: u32,
    pub gpu_family: u32,
    pub supports_arm64e: bool,
    /// 0 is the most memory-constrained tier; asset
    /// scale fallback prefers lower scales there.
    pub memory_tier: u32,
}

impl DeviceCapabilities8 {
    pub fn new8(
        family: DeviceFamily,
        arch: SliceArch,
        ios: (u16, u16),
        screen_scale_x100: u32,
        gpu_family: u32,
        supports_arm64e: bool,
        memory_tier: u32,
    ) -> Self {
        Self {
            family,
            arch,
            ios,
            screen_scale_x100,
            gpu_family,
            supports_arm64e,
            memory_tier,
        }
    }

    pub fn from_device_spec8(
        spec: &DeviceSpec,
        screen_scale_x100: u32,
        gpu_family: u32,
        memory_tier: u32,
    ) -> Self {
        Self {
            family: spec.family,
            arch: spec.arch,
            ios: spec.ios,
            screen_scale_x100,
            gpu_family,
            supports_arm64e: spec.arch == SliceArch::Arm64e,
            memory_tier,
        }
    }

    pub fn arm64e_capable8(&self) -> bool {
        self.supports_arm64e || self.arch == SliceArch::Arm64e
    }
}

/// Why one slice was dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropReason8 {
    WrongFamily,
    RequiresNewerIos { min_ios: (u16, u16), device_ios: (u16, u16) },
    ArchUnsupported { required: SliceArch },
    GpuTooOld { required: u32, device: u32 },
    ScaleNotChosen { slice_scale: u32, chosen_scale: u32 },
    BinaryNotChosen { chosen_id: String },
}

/// One dropped slice and its reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DroppedSlice8 {
    pub id: String,
    pub reason: DropReason8,
}

/// One problem with the selection as a whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VariantIssue8 {
    EmptyCatalog,
    NoBinaryInCatalog,
    NoCompatibleBinary,
    NoCompatibleAssets,
    DuplicateSliceId { id: String },
}

/// The selection verdict for one device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantSelection8 {
    pub binary: Option<VariantSlice8>,
    /// Kept slices (binary included), sorted by id.
    pub kept: Vec<VariantSlice8>,
    /// Dropped slices, sorted by id.
    pub dropped: Vec<DroppedSlice8>,
    pub issues: Vec<VariantIssue8>,
    pub chosen_scale_x100: Option<u32>,
    pub total_kept_bytes: u64,
    pub total_dropped_bytes: u64,
}

impl VariantSelection8 {
    pub fn is_installable8(&self) -> bool {
        self.binary.is_some()
    }

    pub fn kept_ids8(&self) -> Vec<&str> {
        self.kept.iter().map(|s| s.id.as_str()).collect()
    }

    pub fn drop_reason8(&self, id: &str) -> Option<&DropReason8> {
        self.dropped.iter().find(|d| d.id == id).map(|d| &d.reason)
    }
}

/// The first incompatibility of a slice, in precedence
/// order: family, iOS, architecture, GPU.
fn incompatibility8(slice: &VariantSlice8, device: &DeviceCapabilities8) -> Option<DropReason8> {
    if slice.family != device.family {
        return Some(DropReason8::WrongFamily);
    }
    if slice.min_ios > device.ios {
        return Some(DropReason8::RequiresNewerIos {
            min_ios: slice.min_ios,
            device_ios: device.ios,
        });
    }
    if slice.required_arch == SliceArch::Arm64e && !device.arm64e_capable8() {
        return Some(DropReason8::ArchUnsupported {
            required: slice.required_arch,
        });
    }
    if slice.min_gpu_family > device.gpu_family {
        return Some(DropReason8::GpuTooOld {
            required: slice.min_gpu_family,
            device: device.gpu_family,
        });
    }
    None
}

/// Pick the asset scale for a device: exact match first,
/// then (normal tiers) nearest higher then highest
/// lower; memory tier 0 swaps the fallback order.
fn choose_scale8(scales: &[u32], device: &DeviceCapabilities8) -> Option<u32> {
    if scales.is_empty() {
        return None;
    }
    let target = device.screen_scale_x100;
    if scales.contains(&target) {
        return Some(target);
    }
    let higher = scales.iter().filter(|s| **s > target).min().copied();
    let lower = scales.iter().filter(|s| **s < target).max().copied();
    if device.memory_tier == 0 {
        lower.or(higher)
    } else {
        higher.or(lower)
    }
}

/// Select the variant slices one device keeps from a
/// catalog. Exactly one binary is chosen when a
/// compatible one exists; asset and on-demand slices are
/// kept at the chosen scale plus scale-agnostic ones.
/// Every other slice is dropped with its reason.
pub fn select_variant8(
    catalog: &[VariantSlice8],
    device: &DeviceCapabilities8,
) -> VariantSelection8 {
    let mut issues = Vec::new();
    let mut dropped: Vec<DroppedSlice8> = Vec::new();
    if catalog.is_empty() {
        issues.push(VariantIssue8::EmptyCatalog);
    }
    let mut seen_ids: HashSet<&str> = HashSet::new();
    for slice in catalog {
        if !seen_ids.insert(slice.id.as_str()) {
            issues.push(VariantIssue8::DuplicateSliceId {
                id: slice.id.clone(),
            });
        }
    }

    // Binary: compatible candidates ranked arm64e-first
    // (when capable), then highest min_ios, then id.
    let binaries: Vec<&VariantSlice8> = catalog
        .iter()
        .filter(|s| s.kind == VariantKind8::Binary)
        .collect();
    if binaries.is_empty() && !catalog.is_empty() {
        issues.push(VariantIssue8::NoBinaryInCatalog);
    }
    let mut binary_candidates: Vec<&VariantSlice8> = binaries
        .iter()
        .filter(|s| incompatibility8(s, device).is_none())
        .copied()
        .collect();
    binary_candidates.sort_by(|a, b| {
        let arch_rank = |s: &VariantSlice8| match s.required_arch {
            SliceArch::Arm64e => 0,
            SliceArch::Arm64 => 1,
        };
        arch_rank(a)
            .cmp(&arch_rank(b))
            .then_with(|| b.min_ios.cmp(&a.min_ios))
            .then_with(|| a.id.cmp(&b.id))
    });
    let chosen_binary = binary_candidates.first().copied();
    if chosen_binary.is_none() && !binaries.is_empty() {
        issues.push(VariantIssue8::NoCompatibleBinary);
    }

    // Non-binary scale choice over compatible slices.
    let non_binary: Vec<&VariantSlice8> = catalog
        .iter()
        .filter(|s| s.kind != VariantKind8::Binary)
        .collect();
    let mut scales: Vec<u32> = non_binary
        .iter()
        .filter(|s| incompatibility8(s, device).is_none())
        .filter_map(|s| s.scale_x100)
        .collect();
    scales.sort_unstable();
    scales.dedup();
    let chosen_scale = choose_scale8(&scales, device);
    let any_asset_kept = non_binary.iter().any(|s| {
        incompatibility8(s, device).is_none()
            && match (s.scale_x100, chosen_scale) {
                (None, _) => true,
                (Some(scale), Some(chosen)) => scale == chosen,
                (Some(_), None) => false,
            }
    });
    if !non_binary.is_empty() && !any_asset_kept {
        issues.push(VariantIssue8::NoCompatibleAssets);
    }

    let mut kept: Vec<VariantSlice8> = Vec::new();
    for slice in catalog {
        match slice.kind {
            VariantKind8::Binary => {
                if let Some(reason) = incompatibility8(slice, device) {
                    dropped.push(DroppedSlice8 {
                        id: slice.id.clone(),
                        reason,
                    });
                } else if chosen_binary.is_some_and(|c| std::ptr::eq(c, slice)) {
                    kept.push(slice.clone());
                } else {
                    dropped.push(DroppedSlice8 {
                        id: slice.id.clone(),
                        reason: DropReason8::BinaryNotChosen {
                            chosen_id: chosen_binary
                                .map(|c| c.id.clone())
                                .unwrap_or_default(),
                        },
                    });
                }
            }
            VariantKind8::AssetCatalog | VariantKind8::OnDemand => {
                if let Some(reason) = incompatibility8(slice, device) {
                    dropped.push(DroppedSlice8 {
                        id: slice.id.clone(),
                        reason,
                    });
                } else {
                    match (slice.scale_x100, chosen_scale) {
                        (None, _) => kept.push(slice.clone()),
                        (Some(scale), Some(chosen)) if scale == chosen => {
                            kept.push(slice.clone())
                        }
                        (Some(scale), Some(chosen)) => dropped.push(DroppedSlice8 {
                            id: slice.id.clone(),
                            reason: DropReason8::ScaleNotChosen {
                                slice_scale: scale,
                                chosen_scale: chosen,
                            },
                        }),
                        (Some(_), None) => kept.push(slice.clone()),
                    }
                }
            }
        }
    }

    kept.sort_by(|a, b| a.id.cmp(&b.id));
    dropped.sort_by(|a, b| a.id.cmp(&b.id));
    let total_kept_bytes: u64 = kept.iter().map(|s| s.size_bytes).sum();
    let total_catalog_bytes: u64 = catalog.iter().map(|s| s.size_bytes).sum();
    VariantSelection8 {
        binary: chosen_binary.cloned(),
        kept,
        dropped,
        issues,
        chosen_scale_x100: chosen_scale,
        total_kept_bytes,
        total_dropped_bytes: total_catalog_bytes.saturating_sub(total_kept_bytes),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crc32_8(data: &[u8]) -> u32 {
        let mut table = [0u32; 256];
        for i in 0..256u32 {
            let mut c = i;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xedb88320 ^ (c >> 1) } else { c >> 1 };
            }
            table[i as usize] = c;
        }
        let mut crc = 0xffff_ffffu32;
        for &b in data {
            crc = table[((crc ^ b as u32) & 0xff) as usize] ^ (crc >> 8);
        }
        crc ^ 0xffff_ffff
    }

    fn build_zip8(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let offset = out.len() as u32;
            let crc = crc32_8(data);
            out.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(data);
            central.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd_off = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    const REAL_MACHO8: &[u8] = include_bytes!("../../../tests/fixtures/real-arm64-macho");
    const COMPANION8: &str = "com.spyboy.testapp";
    const APP_DIR8: &str = "Payload/TestApp.app";

    fn plist8(pairs: &[(&str, &str)]) -> String {
        let mut out = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n<dict>\n",
        );
        for (key, value_xml) in pairs {
            out.push_str(&format!("<key>{key}</key>\n{value_xml}\n"));
        }
        out.push_str("</dict>\n</plist>\n");
        out
    }

    fn s8(value: &str) -> String {
        format!("<string>{value}</string>")
    }

    fn companion_entries8() -> Vec<(String, Vec<u8>)> {
        vec![
            (
                format!("{APP_DIR8}/Info.plist"),
                plist8(&[
                    ("CFBundleIdentifier", &s8(COMPANION8)),
                    ("CFBundleExecutable", &s8("TestApp")),
                ])
                .into_bytes(),
            ),
            (format!("{APP_DIR8}/TestApp"), REAL_MACHO8.to_vec()),
        ]
    }

    fn watch_app_plist8(bundle_id: &str, companion: Option<&str>, modern: bool) -> String {
        let mut pairs: Vec<(&str, String)> = vec![
            ("CFBundleIdentifier", s8(bundle_id)),
            ("CFBundleExecutable", s8("TestWatch")),
            (
                if modern { "WKApplication" } else { "WKWatchKitApp" },
                "<true/>".to_string(),
            ),
        ];
        if let Some(companion) = companion {
            pairs.push(("WKCompanionAppBundleIdentifier", s8(companion)));
        }
        let refs: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (*k, v.as_str())).collect();
        plist8(&refs)
    }

    fn watch_ext_plist8(bundle_id: &str, watch_app_id: Option<&str>) -> String {
        let mut pairs: Vec<(&str, String)> = vec![
            ("CFBundleIdentifier", s8(bundle_id)),
            ("CFBundleExecutable", s8("TestWatchExt")),
            (
                "NSExtension",
                format!(
                    "<dict><key>NSExtensionPointIdentifier</key>{}</dict>",
                    s8(WATCHKIT_EXTENSION_POINT8)
                ),
            ),
        ];
        if let Some(watch_app_id) = watch_app_id {
            pairs.push(("WKAppBundleIdentifier", s8(watch_app_id)));
        }
        let refs: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (*k, v.as_str())).collect();
        plist8(&refs)
    }

    fn watch_entries8(watch_plist: String, ext_plist: Option<String>) -> Vec<(String, Vec<u8>)> {
        let mut entries = companion_entries8();
        entries.push((
            format!("{APP_DIR8}/Watch/TestWatch.app/Info.plist"),
            watch_plist.into_bytes(),
        ));
        entries.push((
            format!("{APP_DIR8}/Watch/TestWatch.app/TestWatch"),
            REAL_MACHO8.to_vec(),
        ));
        if let Some(ext_plist) = ext_plist {
            entries.push((
                format!("{APP_DIR8}/Watch/TestWatch.app/PlugIns/TestWatchExt.appex/Info.plist"),
                ext_plist.into_bytes(),
            ));
            entries.push((
                format!("{APP_DIR8}/Watch/TestWatch.app/PlugIns/TestWatchExt.appex/TestWatchExt"),
                REAL_MACHO8.to_vec(),
            ));
        }
        entries
    }

    fn discover8(entries: Vec<(String, Vec<u8>)>) -> WatchReport8 {
        let refs: Vec<(&str, &[u8])> = entries
            .iter()
            .map(|(name, data)| (name.as_str(), data.as_slice()))
            .collect();
        let archive = IpaArchive::open(build_zip8(&refs)).expect("zip opens");
        discover_watch8(&archive, APP_DIR8, COMPANION8).expect("discovery runs")
    }

    #[test]
    fn discovers_clean_watch_app_and_extension() {
        let report = discover8(watch_entries8(
            watch_app_plist8("com.spyboy.testapp.watchkitapp", Some(COMPANION8), true),
            Some(watch_ext_plist8(
                "com.spyboy.testapp.watchkitapp.watchkitextension",
                Some("com.spyboy.testapp.watchkitapp"),
            )),
        ));
        assert!(report.is_clean8(), "{:?}", report.issues);
        assert!(report.has_watch_app8());
        let app = report.watch_app8().expect("watch app");
        assert_eq!(app.bundle_id.as_deref(), Some("com.spyboy.testapp.watchkitapp"));
        assert!(app.wk_application);
        assert!(app.binary_is_macho);
        assert_eq!(report.watch_extensions.len(), 1);
        let ext = &report.watch_extensions[0];
        assert_eq!(ext.extension_point.as_deref(), Some(WATCHKIT_EXTENSION_POINT8));
        assert_eq!(
            ext.parent_watch_app.as_deref(),
            Some("Payload/TestApp.app/Watch/TestWatch.app")
        );
        assert!(report.other_extensions.is_empty());
    }

    #[test]
    fn flags_watch_app_id_and_companion_mismatch() {
        let report = discover8(watch_entries8(
            watch_app_plist8("com.other.watch", Some("com.other.app"), true),
            None,
        ));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            WatchIssue8::WatchAppBundleIdMismatch { bundle_id, .. } if bundle_id == "com.other.watch"
        )));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            WatchIssue8::CompanionMismatch { declared_companion, .. } if declared_companion == "com.other.app"
        )));
    }

    #[test]
    fn flags_extension_prefix_and_wkapp_mismatch() {
        let report = discover8(watch_entries8(
            watch_app_plist8("com.spyboy.testapp.watchkitapp", Some(COMPANION8), true),
            Some(watch_ext_plist8(
                "com.spyboy.other.ext",
                Some("com.spyboy.other.watchkitapp"),
            )),
        ));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            WatchIssue8::ExtensionBundleIdMismatch { bundle_id, .. } if bundle_id == "com.spyboy.other.ext"
        )));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            WatchIssue8::ExtensionWatchAppMismatch { declared_watch_app, .. }
                if declared_watch_app == "com.spyboy.other.watchkitapp"
        )));
    }

    #[test]
    fn legacy_watchkit_app_needs_companion_key_modern_does_not() {
        let legacy = discover8(watch_entries8(
            watch_app_plist8("com.spyboy.testapp.watchkitapp", None, false),
            None,
        ));
        assert!(legacy.issues.iter().any(|i| matches!(
            i,
            WatchIssue8::MissingCompanionKey { .. }
        )));

        let modern = discover8(watch_entries8(
            watch_app_plist8("com.spyboy.testapp.watchkitapp", None, true),
            None,
        ));
        assert!(modern.is_clean8(), "{:?}", modern.issues);
    }

    #[test]
    fn flags_missing_plist_and_missing_executable() {
        let mut entries = companion_entries8();
        entries.push((
            format!("{APP_DIR8}/Watch/NoPlist.app/NoPlist"),
            REAL_MACHO8.to_vec(),
        ));
        entries.push((
            format!("{APP_DIR8}/Watch/NoExec.app/Info.plist"),
            watch_app_plist8("com.spyboy.testapp.watchkitapp", Some(COMPANION8), true)
                .into_bytes(),
        ));
        let report = discover8(entries);
        assert!(report.issues.iter().any(|i| matches!(
            i,
            WatchIssue8::MissingInfoPlist { path } if path.ends_with("NoPlist.app")
        )));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            WatchIssue8::MissingExecutable { path, .. } if path.ends_with("NoExec.app")
        )));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            WatchIssue8::MultipleWatchApps { count: 2 }
        )));
    }

    #[test]
    fn no_watch_content_is_clean_and_empty() {
        let report = discover8(companion_entries8());
        assert!(!report.has_watch_app8());
        assert!(report.watch_extensions.is_empty());
        assert!(report.is_clean8(), "{:?}", report.issues);
    }

    #[test]
    fn detects_embedded_app_and_orphan_watch_extension() {
        // Embedded .app inside the watch app's PlugIns.
        let mut entries = watch_entries8(
            watch_app_plist8("com.spyboy.testapp.watchkitapp", Some(COMPANION8), true),
            None,
        );
        entries.push((
            format!("{APP_DIR8}/Watch/TestWatch.app/PlugIns/Inner.app/Info.plist"),
            plist8(&[
                ("CFBundleIdentifier", &s8("com.spyboy.testapp.watchkitapp.inner")),
                ("CFBundleExecutable", &s8("Inner")),
                ("WKApplication", "<true/>"),
            ])
            .into_bytes(),
        ));
        entries.push((
            format!("{APP_DIR8}/Watch/TestWatch.app/PlugIns/Inner.app/Inner"),
            REAL_MACHO8.to_vec(),
        ));
        let report = discover8(entries);
        assert_eq!(report.watch_apps.len(), 2);
        assert!(report.issues.iter().any(|i| matches!(
            i,
            WatchIssue8::EmbeddedWatchAppInPlugIns { path } if path.ends_with("Inner.app")
        )));
        assert!(!report.issues.iter().any(|i| matches!(
            i,
            WatchIssue8::MultipleWatchApps { .. }
        )));

        // Legacy watch extension in companion PlugIns, no watch app.
        let mut entries = companion_entries8();
        entries.push((
            format!("{APP_DIR8}/PlugIns/TestWatchExt.appex/Info.plist"),
            watch_ext_plist8("com.spyboy.testapp.watchkitextension", None).into_bytes(),
        ));
        entries.push((
            format!("{APP_DIR8}/PlugIns/TestWatchExt.appex/TestWatchExt"),
            REAL_MACHO8.to_vec(),
        ));
        let report = discover8(entries);
        assert_eq!(report.watch_extensions.len(), 1);
        assert!(report.issues.iter().any(|i| matches!(
            i,
            WatchIssue8::WatchExtensionWithoutWatchApp { .. }
        )));
    }

    fn device8(ios: (u16, u16), scale: u32, arm64e: bool, memory_tier: u32) -> DeviceCapabilities8 {
        DeviceCapabilities8::new8(
            DeviceFamily::IPhone,
            if arm64e { SliceArch::Arm64e } else { SliceArch::Arm64 },
            ios,
            scale,
            3,
            arm64e,
            memory_tier,
        )
    }

    fn binary_catalog8() -> Vec<VariantSlice8> {
        vec![
            VariantSlice8::binary8("bin-arm64-15", DeviceFamily::IPhone, (15, 0), SliceArch::Arm64, 1000),
            VariantSlice8::binary8("bin-arm64e-16", DeviceFamily::IPhone, (16, 0), SliceArch::Arm64e, 1100),
            VariantSlice8::binary8("bin-arm64e-17", DeviceFamily::IPhone, (17, 0), SliceArch::Arm64e, 1200),
        ]
    }

    #[test]
    fn prefers_arm64e_and_highest_min_ios() {
        let catalog = binary_catalog8();
        let sel = select_variant8(&catalog, &device8((17, 0), 300, true, 1));
        assert_eq!(sel.binary.as_ref().map(|b| b.id.as_str()), Some("bin-arm64e-17"));
        assert!(matches!(
            sel.drop_reason8("bin-arm64e-16"),
            Some(DropReason8::BinaryNotChosen { .. })
        ));

        let sel = select_variant8(&catalog, &device8((16, 0), 300, true, 1));
        assert_eq!(sel.binary.as_ref().map(|b| b.id.as_str()), Some("bin-arm64e-16"));
        assert!(matches!(
            sel.drop_reason8("bin-arm64e-17"),
            Some(DropReason8::RequiresNewerIos { .. })
        ));
    }

    #[test]
    fn falls_back_to_arm64_without_arm64e_support() {
        let catalog = binary_catalog8();
        let sel = select_variant8(&catalog, &device8((17, 0), 300, false, 1));
        assert_eq!(sel.binary.as_ref().map(|b| b.id.as_str()), Some("bin-arm64-15"));
        assert!(matches!(
            sel.drop_reason8("bin-arm64e-17"),
            Some(DropReason8::ArchUnsupported { required: SliceArch::Arm64e })
        ));
    }

    #[test]
    fn no_compatible_binary_is_an_issue() {
        let catalog = vec![
            VariantSlice8::binary8("bin-ios19", DeviceFamily::IPhone, (19, 0), SliceArch::Arm64, 1000),
            VariantSlice8::binary8("bin-ipad", DeviceFamily::IPad, (15, 0), SliceArch::Arm64, 1000),
        ];
        let sel = select_variant8(&catalog, &device8((17, 0), 300, true, 1));
        assert!(!sel.is_installable8());
        assert!(sel.issues.contains(&VariantIssue8::NoCompatibleBinary));
        assert!(matches!(
            sel.drop_reason8("bin-ios19"),
            Some(DropReason8::RequiresNewerIos { .. })
        ));
        assert!(matches!(
            sel.drop_reason8("bin-ipad"),
            Some(DropReason8::WrongFamily)
        ));
        assert_eq!(sel.total_kept_bytes, 0);
        assert_eq!(sel.total_dropped_bytes, 2000);
    }

    fn asset_catalog8() -> Vec<VariantSlice8> {
        vec![
            VariantSlice8::binary8("bin", DeviceFamily::IPhone, (15, 0), SliceArch::Arm64, 1000),
            VariantSlice8::asset8("assets-200", DeviceFamily::IPhone, (15, 0), Some(200), 200),
            VariantSlice8::asset8("assets-300", DeviceFamily::IPhone, (15, 0), Some(300), 300),
            VariantSlice8::asset8("assets-400", DeviceFamily::IPhone, (15, 0), Some(400), 400),
            VariantSlice8::asset8("assets-any", DeviceFamily::IPhone, (15, 0), None, 50),
        ]
    }

    #[test]
    fn asset_scale_exact_then_higher_then_lower() {
        let catalog = asset_catalog8();
        let sel = select_variant8(&catalog, &device8((17, 0), 300, true, 1));
        assert_eq!(sel.chosen_scale_x100, Some(300));
        assert_eq!(sel.kept_ids8(), vec!["assets-300", "assets-any", "bin"]);
        assert!(matches!(
            sel.drop_reason8("assets-200"),
            Some(DropReason8::ScaleNotChosen { slice_scale: 200, chosen_scale: 300 })
        ));

        // 250: nearest higher is 300 on a normal tier,
        // highest lower is 200 on memory tier 0.
        let sel = select_variant8(&catalog, &device8((17, 0), 250, true, 1));
        assert_eq!(sel.chosen_scale_x100, Some(300));
        let sel = select_variant8(&catalog, &device8((17, 0), 250, true, 0));
        assert_eq!(sel.chosen_scale_x100, Some(200));

        // 500: nothing higher, highest lower wins.
        let sel = select_variant8(&catalog, &device8((17, 0), 500, true, 1));
        assert_eq!(sel.chosen_scale_x100, Some(400));
    }

    #[test]
    fn gpu_drops_totals_and_id_tie_break() {
        let catalog = vec![
            VariantSlice8::binary8("b-bin", DeviceFamily::IPhone, (16, 0), SliceArch::Arm64e, 1000),
            VariantSlice8::binary8("a-bin", DeviceFamily::IPhone, (16, 0), SliceArch::Arm64e, 900),
            VariantSlice8::new8(
                "assets-gpu5",
                DeviceFamily::IPhone,
                (15, 0),
                SliceArch::Arm64,
                Some(300),
                5,
                500,
                VariantKind8::AssetCatalog,
            ),
            VariantSlice8::new8(
                "odr-level1",
                DeviceFamily::IPhone,
                (15, 0),
                SliceArch::Arm64,
                Some(300),
                0,
                700,
                VariantKind8::OnDemand,
            ),
            VariantSlice8::new8(
                "odr-level1-200",
                DeviceFamily::IPhone,
                (15, 0),
                SliceArch::Arm64,
                Some(200),
                0,
                600,
                VariantKind8::OnDemand,
            ),
        ];
        let sel = select_variant8(&catalog, &device8((17, 0), 300, true, 1));
        // Same arch and min_ios: the smaller id wins.
        assert_eq!(sel.binary.as_ref().map(|b| b.id.as_str()), Some("a-bin"));
        assert!(matches!(
            sel.drop_reason8("b-bin"),
            Some(DropReason8::BinaryNotChosen { chosen_id }) if chosen_id == "a-bin"
        ));
        assert!(matches!(
            sel.drop_reason8("assets-gpu5"),
            Some(DropReason8::GpuTooOld { required: 5, device: 3 })
        ));
        assert!(sel.kept_ids8().contains(&"odr-level1"));
        assert!(matches!(
            sel.drop_reason8("odr-level1-200"),
            Some(DropReason8::ScaleNotChosen { .. })
        ));
        assert_eq!(sel.total_kept_bytes, 900 + 700);
        assert_eq!(sel.total_dropped_bytes, 1000 + 500 + 600);
        assert!(sel.issues.is_empty(), "{:?}", sel.issues);
    }

    #[test]
    fn empty_and_binary_less_catalogs_are_issues() {
        let sel = select_variant8(&[], &device8((17, 0), 300, true, 1));
        assert!(sel.issues.contains(&VariantIssue8::EmptyCatalog));
        assert!(!sel.is_installable8());

        let catalog = vec![VariantSlice8::asset8(
            "assets-300",
            DeviceFamily::IPhone,
            (15, 0),
            Some(300),
            300,
        )];
        let sel = select_variant8(&catalog, &device8((17, 0), 300, true, 1));
        assert!(sel.issues.contains(&VariantIssue8::NoBinaryInCatalog));
        assert_eq!(sel.kept_ids8(), vec!["assets-300"]);
    }
}
