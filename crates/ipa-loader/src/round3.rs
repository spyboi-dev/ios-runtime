//! IPA loader round 3: the Info.plist surface rounds 1-2 did
//! not read — URL types, background modes, the scene
//! manifest, required device capabilities, minimum-OS gating
//! — plus embedded-framework discovery with versions,
//! extension-bundle validation against the extension's own
//! plist, and icon selection by real PNG dimensions.
//!
//! Everything parses the same plist and zip machinery the
//! loader already uses. Icon selection reads PNG headers
//! directly; asset-catalog icons (`CFBundleIconName` into
//! `Assets.car`) are reported by name only, because the
//! catalog format is not decoded here.

use crate::extensions::AppExtension;
use crate::{IpaArchive, IpaError};
use app_environment::plist::{parse_plist_dict, PlistValue};
use macho_parser::{find_build_version, MachOParser, Parser};

fn get<'a>(info: &'a [(String, PlistValue)], key: &str) -> Option<&'a PlistValue> {
    info.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn string_array(value: &PlistValue) -> Vec<String> {
    match value {
        PlistValue::Array(items) => items
            .iter()
            .filter_map(|item| item.as_str().map(|s| s.to_string()))
            .collect(),
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------
// CFBundleURLTypes
// ---------------------------------------------------------------------

/// `CFBundleURLRole`: whether the app edits or views the
/// content its schemes open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrlRole {
    Editor,
    Viewer,
    None,
    Unknown(String),
}

impl UrlRole {
    pub fn from_raw(raw: &str) -> Self {
        match raw {
            "Editor" => Self::Editor,
            "Viewer" => Self::Viewer,
            "None" => Self::None,
            other => Self::Unknown(other.to_string()),
        }
    }
}

/// One `CFBundleURLTypes` entry: a named group of URL
/// schemes the app handles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlType {
    pub name: Option<String>,
    pub schemes: Vec<String>,
    pub role: UrlRole,
}

impl UrlType {
    /// URL schemes are case-insensitive; matching folds case.
    pub fn handles_scheme(&self, scheme: &str) -> bool {
        self.schemes
            .iter()
            .any(|s| s.eq_ignore_ascii_case(scheme))
    }
}

/// Every `CFBundleURLTypes` entry in the plist, in order.
/// Entries without schemes are kept (they claim nothing).
pub fn url_types(info: &[(String, PlistValue)]) -> Vec<UrlType> {
    let Some(PlistValue::Array(entries)) = get(info, "CFBundleURLTypes") else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let PlistValue::Dict(_) = entry else {
                return None;
            };
            Some(UrlType {
                name: entry
                    .dict_get("CFBundleURLName")
                    .and_then(|v| v.as_str().map(|s| s.to_string())),
                schemes: entry
                    .dict_get("CFBundleURLSchemes")
                    .map(string_array)
                    .unwrap_or_default(),
                role: entry
                    .dict_get("CFBundleURLRole")
                    .and_then(|v| v.as_str())
                    .map(UrlRole::from_raw)
                    .unwrap_or(UrlRole::None),
            })
        })
        .collect()
}

/// The first URL type claiming `scheme`, if any.
pub fn url_type_for_scheme<'a>(types: &'a [UrlType], scheme: &str) -> Option<&'a UrlType> {
    types.iter().find(|t| t.handles_scheme(scheme))
}

// ---------------------------------------------------------------------
// UIBackgroundModes
// ---------------------------------------------------------------------

/// One `UIBackgroundModes` value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackgroundMode {
    Audio,
    Location,
    Voip,
    NewsstandContent,
    ExternalAccessory,
    BluetoothCentral,
    BluetoothPeripheral,
    Fetch,
    RemoteNotification,
    Processing,
    Unknown(String),
}

impl BackgroundMode {
    pub fn from_raw(raw: &str) -> Self {
        match raw {
            "audio" => Self::Audio,
            "location" => Self::Location,
            "voip" => Self::Voip,
            "newsstand-content" => Self::NewsstandContent,
            "external-accessory" => Self::ExternalAccessory,
            "bluetooth-central" => Self::BluetoothCentral,
            "bluetooth-peripheral" => Self::BluetoothPeripheral,
            "fetch" => Self::Fetch,
            "remote-notification" => Self::RemoteNotification,
            "processing" => Self::Processing,
            other => Self::Unknown(other.to_string()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Audio => "audio",
            Self::Location => "location",
            Self::Voip => "voip",
            Self::NewsstandContent => "newsstand-content",
            Self::ExternalAccessory => "external-accessory",
            Self::BluetoothCentral => "bluetooth-central",
            Self::BluetoothPeripheral => "bluetooth-peripheral",
            Self::Fetch => "fetch",
            Self::RemoteNotification => "remote-notification",
            Self::Processing => "processing",
            Self::Unknown(s) => s.as_str(),
        }
    }
}

pub fn background_modes(info: &[(String, PlistValue)]) -> Vec<BackgroundMode> {
    get(info, "UIBackgroundModes")
        .map(string_array)
        .unwrap_or_default()
        .iter()
        .map(|s| BackgroundMode::from_raw(s))
        .collect()
}

// ---------------------------------------------------------------------
// UIApplicationSceneManifest
// ---------------------------------------------------------------------

/// One scene configuration from the manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneConfiguration {
    pub name: String,
    pub delegate_class: Option<String>,
    pub storyboard: Option<String>,
}

/// The parsed `UIApplicationSceneManifest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneManifest {
    pub supports_multiple_scenes: bool,
    /// (role, configurations) pairs in plist order.
    pub configurations: Vec<(String, Vec<SceneConfiguration>)>,
}

impl SceneManifest {
    pub fn configurations_for(&self, role: &str) -> &[SceneConfiguration] {
        self.configurations
            .iter()
            .find(|(r, _)| r == role)
            .map(|(_, configs)| configs.as_slice())
            .unwrap_or(&[])
    }

    /// The configuration the system picks for a role when the
    /// app does not name one: the first declared.
    pub fn default_configuration(&self, role: &str) -> Option<&SceneConfiguration> {
        self.configurations_for(role).first()
    }
}

pub fn scene_manifest(info: &[(String, PlistValue)]) -> Option<SceneManifest> {
    let manifest = get(info, "UIApplicationSceneManifest")?;
    let supports_multiple_scenes = manifest
        .dict_get("UIApplicationSupportsMultipleScenes")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mut configurations = Vec::new();
    if let Some(PlistValue::Dict(roles)) = manifest.dict_get("UISceneConfigurations") {
        for (role, value) in roles {
            let mut configs = Vec::new();
            if let PlistValue::Array(items) = value {
                for item in items {
                    let Some(name) = item
                        .dict_get("UISceneConfigurationName")
                        .and_then(|v| v.as_str())
                    else {
                        continue;
                    };
                    configs.push(SceneConfiguration {
                        name: name.to_string(),
                        delegate_class: item
                            .dict_get("UISceneDelegateClassName")
                            .and_then(|v| v.as_str().map(|s| s.to_string())),
                        storyboard: item
                            .dict_get("UISceneStoryboardFile")
                            .and_then(|v| v.as_str().map(|s| s.to_string())),
                    });
                }
            }
            configurations.push((role.clone(), configs));
        }
    }
    Some(SceneManifest {
        supports_multiple_scenes,
        configurations,
    })
}

// ---------------------------------------------------------------------
// UIRequiredDeviceCapabilities
// ---------------------------------------------------------------------

/// One required-device-capability entry. In the array form
/// every entry is required; in the dict form the bool says
/// whether the capability must be present or must be absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityRequirement {
    pub name: String,
    pub required: bool,
}

/// Capability names iOS documents for
/// `UIRequiredDeviceCapabilities`.
pub const KNOWN_CAPABILITIES: &[&str] = &[
    "accelerometer",
    "arm64",
    "armv7",
    "armv7s",
    "auto-focus-camera",
    "bluetooth-le",
    "camera-flash",
    "front-facing-camera",
    "gamekit",
    "gps",
    "gyroscope",
    "healthkit",
    "location-services",
    "magnetometer",
    "metal",
    "microphone",
    "nfc",
    "opengles-1",
    "opengles-2",
    "opengles-3",
    "peer-peer",
    "sms",
    "still-camera",
    "telephony",
    "video-camera",
    "wifi",
];

pub fn is_known_capability(name: &str) -> bool {
    KNOWN_CAPABILITIES.contains(&name)
}

/// Parse `UIRequiredDeviceCapabilities` in either form.
pub fn required_capabilities(info: &[(String, PlistValue)]) -> Vec<CapabilityRequirement> {
    match get(info, "UIRequiredDeviceCapabilities") {
        Some(PlistValue::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str())
            .map(|name| CapabilityRequirement {
                name: name.to_string(),
                required: true,
            })
            .collect(),
        Some(PlistValue::Dict(pairs)) => pairs
            .iter()
            .map(|(name, value)| CapabilityRequirement {
                name: name.clone(),
                required: value.as_bool().unwrap_or(true),
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Capabilities the app requires that `available` does not
/// provide, plus capabilities the app forbids (dict form,
/// `false`) that `available` does provide. Empty means the
/// device can run the app.
pub fn unmet_capabilities(
    requirements: &[CapabilityRequirement],
    available: &[&str],
) -> Vec<String> {
    let mut unmet = Vec::new();
    for req in requirements {
        let present = available.contains(&req.name.as_str());
        if req.required && !present {
            unmet.push(req.name.clone());
        } else if !req.required && present {
            unmet.push(req.name.clone());
        }
    }
    unmet
}

// ---------------------------------------------------------------------
// Minimum OS
// ---------------------------------------------------------------------

/// Parse a dotted version ("15", "15.0", "15.0.1") into
/// (major, minor, patch). Missing parts are 0; anything else
/// is a typed error.
pub fn parse_version(text: &str) -> Result<(u32, u32, u32), IpaError> {
    let mut parts = [0u32; 3];
    let mut count = 0;
    for piece in text.split('.') {
        if count >= 3 || piece.is_empty() {
            return Err(IpaError::InvalidPlist(format!(
                "malformed version: {text}"
            )));
        }
        parts[count] = piece.parse::<u32>().map_err(|_| {
            IpaError::InvalidPlist(format!("malformed version: {text}"))
        })?;
        count += 1;
    }
    if count == 0 {
        return Err(IpaError::InvalidPlist(format!(
            "malformed version: {text}"
        )));
    }
    Ok((parts[0], parts[1], parts[2]))
}

/// The plist's minimum OS (`MinimumOSVersion`, falling back
/// to `LSMinimumSystemVersion`).
pub fn minimum_os(info: &[(String, PlistValue)]) -> Result<Option<(u32, u32, u32)>, IpaError> {
    let raw = get(info, "MinimumOSVersion")
        .or_else(|| get(info, "LSMinimumSystemVersion"))
        .and_then(|v| v.as_str());
    match raw {
        Some(text) => Ok(Some(parse_version(text)?)),
        None => Ok(None),
    }
}

/// Gate an app on the runtime's OS version: an app whose
/// minimum OS is newer than the runtime is refused with a
/// typed error naming both versions.
pub fn check_minimum_os(
    info: &[(String, PlistValue)],
    runtime_os: (u32, u32, u32),
) -> Result<(), IpaError> {
    if let Some(required) = minimum_os(info)? {
        if required > runtime_os {
            return Err(IpaError::MinimumOsTooHigh {
                required: format!("{}.{}.{}", required.0, required.1, required.2),
                runtime: format!("{}.{}.{}", runtime_os.0, runtime_os.1, runtime_os.2),
            });
        }
    }
    Ok(())
}

/// The effective minimum OS of an app: the higher of the
/// plist's `MinimumOSVersion` and the executable's
/// `LC_BUILD_VERSION` minos. dyld enforces the binary's; the
/// store enforces the plist's; the app needs both satisfied.
pub fn effective_minimum_os(
    info: &[(String, PlistValue)],
    executable: &[u8],
) -> Result<Option<(u32, u32, u32)>, IpaError> {
    let plist_min = minimum_os(info)?;
    let binary_min = find_build_version(executable)
        .map_err(|e| IpaError::MachO(e.to_string()))?
        .map(|build| build.min_os());
    Ok(match (plist_min, binary_min) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    })
}

/// Bundle identifiers are reverse-DNS: dot-separated
/// segments of letters, digits, and hyphens, no empty
/// segment, at least one dot.
pub fn bundle_id_is_valid(bundle_id: &str) -> bool {
    if bundle_id.is_empty() || !bundle_id.contains('.') {
        return false;
    }
    bundle_id.split('.').all(|segment| {
        !segment.is_empty()
            && segment
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

// ---------------------------------------------------------------------
// Embedded frameworks with versions
// ---------------------------------------------------------------------

/// One embedded framework, discovered with its versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedFramework {
    /// Framework bundle name, e.g. `TestKit.framework`.
    pub name: String,
    /// Zip path of the framework binary.
    pub binary_path: String,
    /// `CFBundleIdentifier` of the framework's own plist.
    pub bundle_id: Option<String>,
    /// `CFBundleShortVersionString` of the framework plist.
    pub version: Option<String>,
    /// `CFBundleVersion` of the framework plist.
    pub build: Option<String>,
    /// Effective minimum OS: the higher of the framework
    /// plist's and the binary's `LC_BUILD_VERSION` minos.
    pub minimum_os: Option<(u32, u32, u32)>,
    /// `LC_ID_DYLIB` install name of the binary.
    pub install_name: Option<String>,
    /// Install names the binary depends on.
    pub dependencies: Vec<String>,
    /// True when the binary sits in a `Versions/` layout
    /// rather than flat in the `.framework` directory.
    pub versioned_layout: bool,
}

fn framework_plist(
    archive: &IpaArchive,
    framework_dir: &str,
) -> Result<Vec<(String, PlistValue)>, IpaError> {
    for candidate in [
        format!("{framework_dir}Info.plist"),
        format!("{framework_dir}Versions/A/Resources/Info.plist"),
        format!("{framework_dir}Versions/Current/Resources/Info.plist"),
        format!("{framework_dir}Resources/Info.plist"),
    ] {
        if let Some(bytes) = archive.read(&candidate)? {
            let text = String::from_utf8_lossy(&bytes);
            return parse_plist_dict(&text)
                .map_err(|e| IpaError::InvalidPlist(e.to_string()));
        }
    }
    Ok(Vec::new())
}

/// Discover embedded frameworks under `Frameworks/`, flat and
/// `Versions/` layouts, with each framework's plist versions
/// and binary dependencies. A framework binary that does not
/// parse as Mach-O is a typed error, matching `parse_ipa`.
pub fn discover_frameworks(
    archive: &IpaArchive,
    app_dir: &str,
) -> Result<Vec<EmbeddedFramework>, IpaError> {
    let app_dir = if app_dir.ends_with('/') {
        app_dir.to_string()
    } else {
        format!("{app_dir}/")
    };
    let mut out: Vec<EmbeddedFramework> = Vec::new();
    for name in archive.names() {
        let Some(rest) = name.strip_prefix(&app_dir) else {
            continue;
        };
        let Some(fw_rest) = rest.strip_prefix("Frameworks/") else {
            continue;
        };
        let Some((fw_dir, inner)) = fw_rest.split_once('/') else {
            continue;
        };
        if !fw_dir.ends_with(".framework") {
            continue;
        }
        let stem = fw_dir.trim_end_matches(".framework");
        // Flat: Frameworks/X.framework/X
        // Versioned: Frameworks/X.framework/Versions/A/X or
        // Versions/Current/X
        let is_binary = inner == stem
            || {
                let parts: Vec<&str> = inner.split('/').collect();
                parts.len() == 3
                    && parts[0] == "Versions"
                    && (parts[1] == "A" || parts[1] == "Current")
                    && parts[2] == stem
            };
        let versioned_layout = is_binary && inner != stem;
        if !is_binary {
            continue;
        }
        if out.iter().any(|fw| fw.name == fw_dir) {
            continue;
        }
        let bytes = archive.read_required(name)?;
        let parsed = Parser::parse(&bytes)
            .map_err(|e| IpaError::FrameworkNotMachO(e.to_string()))?;
        let framework_dir = format!("{app_dir}Frameworks/{fw_dir}/");
        let plist = framework_plist(archive, &framework_dir)?;
        let plist_min = minimum_os(&plist)?;
        let binary_min = find_build_version(&bytes)
            .map_err(|e| IpaError::MachO(e.to_string()))?
            .map(|build| build.min_os());
        out.push(EmbeddedFramework {
            name: fw_dir.to_string(),
            binary_path: name.to_string(),
            bundle_id: get(&plist, "CFBundleIdentifier")
                .and_then(|v| v.as_str().map(|s| s.to_string())),
            version: get(&plist, "CFBundleShortVersionString")
                .and_then(|v| v.as_str().map(|s| s.to_string())),
            build: get(&plist, "CFBundleVersion")
                .and_then(|v| v.as_str().map(|s| s.to_string())),
            minimum_os: match (plist_min, binary_min) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            },
            install_name: parsed.install_name.clone(),
            dependencies: parsed
                .dependencies
                .iter()
                .map(|dep| dep.name.clone())
                .collect(),
            versioned_layout,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

// ---------------------------------------------------------------------
// Extension bundle validation
// ---------------------------------------------------------------------

/// The result of validating one extension bundle against its
/// own Info.plist and the host app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionBundleReport {
    pub name: String,
    /// The appex carries an Info.plist that parses.
    pub plist_parses: bool,
    /// `NSExtension.NSExtensionPointIdentifier` is present.
    pub point_declared: bool,
    /// The point in the plist matches the scanned extension.
    pub point_matches: bool,
    /// The extension bundle id is the app bundle id plus a
    /// suffix, as iOS requires.
    pub bundle_id_prefixed: bool,
    /// `CFBundleExecutable` names a file in the bundle that
    /// parses as Mach-O.
    pub executable_ok: bool,
    /// The extension's minimum OS does not exceed the app's
    /// (when both declare one).
    pub minimum_os_ok: bool,
    /// Human-readable problems, empty when every check passes.
    pub issues: Vec<String>,
}

impl ExtensionBundleReport {
    pub fn is_valid(&self) -> bool {
        self.issues.is_empty()
    }
}

/// Validate one extension bundle: its plist parses, declares
/// the scanned extension point, carries a bundle id prefixed
/// by the app's, names an executable that parses as Mach-O,
/// and does not require a newer OS than the app.
pub fn validate_extension_bundle(
    archive: &IpaArchive,
    app_dir: &str,
    app_bundle_id: &str,
    app_minimum_os: Option<(u32, u32, u32)>,
    extension: &AppExtension,
) -> Result<ExtensionBundleReport, IpaError> {
    let app_dir = if app_dir.ends_with('/') {
        app_dir.to_string()
    } else {
        format!("{app_dir}/")
    };
    let appex_dir = format!("{app_dir}PlugIns/{}/", extension.name);
    let mut issues = Vec::new();

    let plist_bytes = archive.read(&format!("{appex_dir}Info.plist"))?;
    let (plist_parses, dict) = match plist_bytes {
        Some(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            match parse_plist_dict(&text) {
                Ok(dict) => (true, dict),
                Err(e) => {
                    issues.push(format!("Info.plist does not parse: {e}"));
                    (false, Vec::new())
                }
            }
        }
        None => {
            issues.push("extension bundle has no Info.plist".to_string());
            (false, Vec::new())
        }
    };

    let point = get(&dict, "NSExtension")
        .and_then(|v| v.dict_get("NSExtensionPointIdentifier"))
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let point_declared = point.is_some();
    if plist_parses && !point_declared {
        issues.push("NSExtensionPointIdentifier missing".to_string());
    }
    let point_matches = point == extension.extension_point;
    if point_declared && !point_matches {
        issues.push("extension point does not match the scanned bundle".to_string());
    }

    let bundle_id = get(&dict, "CFBundleIdentifier")
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let bundle_id_prefixed = bundle_id
        .as_ref()
        .map(|id| {
            id.len() > app_bundle_id.len() + 1
                && id.starts_with(app_bundle_id)
                && id.as_bytes()[app_bundle_id.len()] == b'.'
        })
        .unwrap_or(false);
    if plist_parses && !bundle_id_prefixed {
        issues.push("extension bundle id is not prefixed by the app bundle id".to_string());
    }

    let executable_ok = match get(&dict, "CFBundleExecutable").and_then(|v| v.as_str()) {
        Some(exe) if !exe.contains('/') => {
            match archive.read(&format!("{appex_dir}{exe}"))? {
                Some(bytes) => Parser::parse(&bytes).is_ok(),
                None => false,
            }
        }
        _ => false,
    };
    if plist_parses && !executable_ok {
        issues.push("CFBundleExecutable missing or not a Mach-O".to_string());
    }

    let ext_minimum_os = minimum_os(&dict)?;
    let minimum_os_ok = match (ext_minimum_os, app_minimum_os) {
        (Some(ext), Some(app)) => ext <= app,
        _ => true,
    };
    if !minimum_os_ok {
        issues.push("extension requires a newer OS than the app".to_string());
    }

    Ok(ExtensionBundleReport {
        name: extension.name.clone(),
        plist_parses,
        point_declared,
        point_matches,
        bundle_id_prefixed,
        executable_ok,
        minimum_os_ok,
        issues,
    })
}

// ---------------------------------------------------------------------
// Icon selection
// ---------------------------------------------------------------------

/// Pixel dimensions from a PNG header (signature + IHDR).
/// `None` when the bytes are not a PNG with an IHDR first.
pub fn parse_png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if bytes.len() < 24 || bytes[0..8] != SIGNATURE {
        return None;
    }
    if &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height))
}

/// The chosen app icon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconChoice {
    pub path: String,
    pub width: u32,
    pub height: u32,
    /// Scale from the file name suffix (@2x = 2, @3x = 3,
    /// no suffix = 1).
    pub scale: u32,
}

fn icon_file_bases(info: &[(String, PlistValue)]) -> Vec<String> {
    let mut bases = Vec::new();
    if let Some(primary) = get(info, "CFBundleIcons")
        .and_then(|v| v.dict_get("CFBundlePrimaryIcon"))
    {
        if let Some(files) = primary.dict_get("CFBundleIconFiles") {
            bases.extend(string_array(files));
        }
    }
    if let Some(files) = get(info, "CFBundleIconFiles") {
        bases.extend(string_array(files));
    }
    bases
}

/// The asset-catalog icon name (`CFBundleIconName`), when
/// the app uses one. Catalog renditions are not decoded
/// here, so this is a name only.
pub fn asset_catalog_icon_name(info: &[(String, PlistValue)]) -> Option<String> {
    get(info, "CFBundleIcons")
        .and_then(|v| v.dict_get("CFBundlePrimaryIcon"))
        .and_then(|v| v.dict_get("CFBundleIconName"))
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .or_else(|| {
            get(info, "CFBundleIconName").and_then(|v| v.as_str().map(|s| s.to_string()))
        })
}

fn icon_scale(file_name: &str) -> u32 {
    if file_name.contains("@3x") {
        3
    } else if file_name.contains("@2x") {
        2
    } else {
        1
    }
}

/// Pick the app's icon: among the files the plist names
/// (`CFBundleIconFiles`, with `@2x`/`@3x`/`~ipad` variants),
/// the largest by pixel area; ties go to the higher scale,
/// then the lexicographically first path. Files that are not
/// PNGs are skipped.
pub fn select_icon(
    info: &[(String, PlistValue)],
    archive: &IpaArchive,
    app_dir: &str,
) -> Result<Option<IconChoice>, IpaError> {
    let app_dir = if app_dir.ends_with('/') {
        app_dir.to_string()
    } else {
        format!("{app_dir}/")
    };
    let bases = icon_file_bases(info);
    if bases.is_empty() {
        return Ok(None);
    }
    let mut best: Option<IconChoice> = None;
    for name in archive.names() {
        let Some(rest) = name.strip_prefix(&app_dir) else {
            continue;
        };
        if rest.contains('/') || !rest.to_lowercase().ends_with(".png") {
            continue;
        }
        let stem = rest.trim_end_matches(".png").trim_end_matches(".PNG");
        let matches_base = bases.iter().any(|base| {
            stem == base
                || stem.starts_with(&format!("{base}@"))
                || stem.starts_with(&format!("{base}~"))
        });
        if !matches_base {
            continue;
        }
        let Some(bytes) = archive.read(name)? else {
            continue;
        };
        let Some((width, height)) = parse_png_dimensions(&bytes) else {
            continue;
        };
        let choice = IconChoice {
            path: name.to_string(),
            width,
            height,
            scale: icon_scale(rest),
        };
        let better = match &best {
            None => true,
            Some(current) => {
                let area = width as u64 * height as u64;
                let current_area = current.width as u64 * current.height as u64;
                area > current_area
                    || (area == current_area && choice.scale > current.scale)
                    || (area == current_area
                        && choice.scale == current.scale
                        && choice.path < current.path)
            }
        };
        if better {
            best = Some(choice);
        }
    }
    Ok(best)
}

// ---------------------------------------------------------------------
// Aggregate
// ---------------------------------------------------------------------

/// The round-3 Info.plist surface in one value, for the
/// launch path to consume without re-reading the plist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    pub url_types: Vec<UrlType>,
    pub background_modes: Vec<BackgroundMode>,
    pub scene_manifest: Option<SceneManifest>,
    pub capabilities: Vec<CapabilityRequirement>,
    pub minimum_os: Option<(u32, u32, u32)>,
    pub asset_catalog_icon: Option<String>,
}

pub fn parse_app_info(info: &[(String, PlistValue)]) -> Result<AppInfo, IpaError> {
    Ok(AppInfo {
        url_types: url_types(info),
        background_modes: background_modes(info),
        scene_manifest: scene_manifest(info),
        capabilities: required_capabilities(info),
        minimum_os: minimum_os(info)?,
        asset_catalog_icon: asset_catalog_icon_name(info),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_ipa;

    fn crc32(data: &[u8]) -> u32 {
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

    fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let offset = out.len() as u32;
            let crc = crc32(data);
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

    fn push_u32(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    /// A minimal arm64 Mach-O dylib: header, LC_ID_DYLIB,
    /// LC_BUILD_VERSION (iOS, minos 15.0), one __TEXT segment.
    fn macho_dylib(install_name: &str, minos: (u32, u32, u32)) -> Vec<u8> {
        let mut id_cmd = Vec::new();
        push_u32(&mut id_cmd, 0xd); // LC_ID_DYLIB
        let name_padded = (install_name.len() + 1 + 7) / 8 * 8;
        push_u32(&mut id_cmd, (24 + name_padded) as u32);
        push_u32(&mut id_cmd, 24); // name offset
        push_u32(&mut id_cmd, 0); // timestamp
        push_u32(&mut id_cmd, 0x10000); // current version 1.0.0
        push_u32(&mut id_cmd, 0x10000); // compatibility 1.0.0
        id_cmd.extend_from_slice(install_name.as_bytes());
        id_cmd.push(0);
        while id_cmd.len() < 24 + name_padded {
            id_cmd.push(0);
        }
        let mut build_cmd = Vec::new();
        push_u32(&mut build_cmd, 0x32); // LC_BUILD_VERSION
        push_u32(&mut build_cmd, 24);
        push_u32(&mut build_cmd, 2); // PLATFORM_IOS
        push_u32(&mut build_cmd, (minos.0 << 16) | (minos.1 << 8) | minos.2);
        push_u32(&mut build_cmd, (18 << 16) | (2 << 8));
        push_u32(&mut build_cmd, 0); // ntools
        let mut seg_cmd = Vec::new();
        push_u32(&mut seg_cmd, 0x19); // LC_SEGMENT_64
        push_u32(&mut seg_cmd, 72);
        let mut segname = [0u8; 16];
        segname[..6].copy_from_slice(b"__TEXT");
        seg_cmd.extend_from_slice(&segname);
        seg_cmd.extend_from_slice(&0u64.to_le_bytes()); // vmaddr
        seg_cmd.extend_from_slice(&0x4000u64.to_le_bytes()); // vmsize
        seg_cmd.extend_from_slice(&0u64.to_le_bytes()); // fileoff
        seg_cmd.extend_from_slice(&0u64.to_le_bytes()); // filesize
        push_u32(&mut seg_cmd, 5); // maxprot r-x
        push_u32(&mut seg_cmd, 5); // initprot r-x
        push_u32(&mut seg_cmd, 0); // nsects
        push_u32(&mut seg_cmd, 0); // flags
        let sizeofcmds = (id_cmd.len() + build_cmd.len() + seg_cmd.len()) as u32;
        let mut buf = Vec::new();
        push_u32(&mut buf, 0xfeed_facf);
        push_u32(&mut buf, 0x0100_000c);
        push_u32(&mut buf, 0);
        push_u32(&mut buf, 6); // MH_DYLIB
        push_u32(&mut buf, 3);
        push_u32(&mut buf, sizeofcmds);
        push_u32(&mut buf, 0);
        push_u32(&mut buf, 0);
        buf.extend_from_slice(&id_cmd);
        buf.extend_from_slice(&build_cmd);
        buf.extend_from_slice(&seg_cmd);
        buf
    }

    const APP_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
	<key>CFBundleIdentifier</key>
	<string>com.spyboy.testapp</string>
	<key>CFBundleName</key>
	<string>TestApp</string>
	<key>CFBundleExecutable</key>
	<string>TestApp</string>
	<key>CFBundleShortVersionString</key>
	<string>1.0</string>
	<key>MinimumOSVersion</key>
	<string>15.0</string>
	<key>CFBundleURLTypes</key>
	<array>
		<dict>
			<key>CFBundleURLName</key>
			<string>com.spyboy.testapp.links</string>
			<key>CFBundleURLSchemes</key>
			<array>
				<string>spytest</string>
				<string>spytest-alt</string>
			</array>
			<key>CFBundleURLRole</key>
			<string>Editor</string>
		</dict>
		<dict>
			<key>CFBundleURLSchemes</key>
			<array>
				<string>viewer-scheme</string>
			</array>
			<key>CFBundleURLRole</key>
			<string>Viewer</string>
		</dict>
	</array>
	<key>UIBackgroundModes</key>
	<array>
		<string>audio</string>
		<string>fetch</string>
		<string>remote-notification</string>
		<string>custom-mode</string>
	</array>
	<key>UIApplicationSceneManifest</key>
	<dict>
		<key>UIApplicationSupportsMultipleScenes</key>
		<true/>
		<key>UISceneConfigurations</key>
		<dict>
			<key>UIWindowSceneSessionRoleApplication</key>
			<array>
				<dict>
					<key>UISceneConfigurationName</key>
					<string>Default Configuration</string>
					<key>UISceneDelegateClassName</key>
					<string>SceneDelegate</string>
					<key>UISceneStoryboardFile</key>
					<string>Main</string>
				</dict>
				<dict>
					<key>UISceneConfigurationName</key>
					<string>Alt Configuration</string>
				</dict>
			</array>
		</dict>
	</dict>
	<key>UIRequiredDeviceCapabilities</key>
	<dict>
		<key>arm64</key>
		<true/>
		<key>metal</key>
		<true/>
		<key>nfc</key>
		<false/>
	</dict>
	<key>CFBundleIcons</key>
	<dict>
		<key>CFBundlePrimaryIcon</key>
		<dict>
			<key>CFBundleIconFiles</key>
			<array>
				<string>AppIcon60x60</string>
			</array>
			<key>CFBundleIconName</key>
			<string>AppIcon</string>
		</dict>
	</dict>
</dict>
</plist>
"#;

    fn app_info() -> Vec<(String, PlistValue)> {
        parse_plist_dict(APP_PLIST).expect("plist parses")
    }

    #[test]
    fn url_types_parse_and_match_case_insensitively() {
        let info = app_info();
        let types = url_types(&info);
        assert_eq!(types.len(), 2);
        assert_eq!(types[0].name.as_deref(), Some("com.spyboy.testapp.links"));
        assert_eq!(types[0].role, UrlRole::Editor);
        assert!(types[0].handles_scheme("SPYTEST"));
        assert_eq!(
            url_type_for_scheme(&types, "viewer-scheme").map(|t| t.role.clone()),
            Some(UrlRole::Viewer)
        );
        assert!(url_type_for_scheme(&types, "https").is_none());
    }

    #[test]
    fn background_modes_and_scene_manifest_parse() {
        let info = app_info();
        let modes = background_modes(&info);
        assert_eq!(
            modes,
            vec![
                BackgroundMode::Audio,
                BackgroundMode::Fetch,
                BackgroundMode::RemoteNotification,
                BackgroundMode::Unknown("custom-mode".to_string()),
            ]
        );
        assert_eq!(modes[3].as_str(), "custom-mode");
        let manifest = scene_manifest(&info).expect("manifest present");
        assert!(manifest.supports_multiple_scenes);
        let configs = manifest.configurations_for("UIWindowSceneSessionRoleApplication");
        assert_eq!(configs.len(), 2);
        let default = manifest
            .default_configuration("UIWindowSceneSessionRoleApplication")
            .expect("default exists");
        assert_eq!(default.name, "Default Configuration");
        assert_eq!(default.delegate_class.as_deref(), Some("SceneDelegate"));
        assert_eq!(default.storyboard.as_deref(), Some("Main"));
        assert!(manifest.configurations_for("Nope").is_empty());
    }

    #[test]
    fn capabilities_gate_against_device() {
        let info = app_info();
        let reqs = required_capabilities(&info);
        assert_eq!(reqs.len(), 3);
        assert!(is_known_capability("metal"));
        assert!(!is_known_capability("warp-drive"));
        // Device with arm64 + metal, no nfc: all satisfied.
        assert!(unmet_capabilities(&reqs, &["arm64", "metal"]).is_empty());
        // Device without metal: metal unmet.
        assert_eq!(
            unmet_capabilities(&reqs, &["arm64"]),
            vec!["metal".to_string()]
        );
        // Device WITH nfc: the dict form forbids it.
        assert_eq!(
            unmet_capabilities(&reqs, &["arm64", "metal", "nfc"]),
            vec!["nfc".to_string()]
        );
        // Array form: everything listed is required.
        let array_info = parse_plist_dict(
            "<plist><dict><key>UIRequiredDeviceCapabilities</key><array><string>arm64</string></array></dict></plist>",
        )
        .expect("plist parses");
        let reqs = required_capabilities(&array_info);
        assert_eq!(reqs[0], CapabilityRequirement { name: "arm64".to_string(), required: true });
    }

    #[test]
    fn minimum_os_gates_and_effective_takes_the_higher() {
        let info = app_info();
        assert_eq!(minimum_os(&info).unwrap(), Some((15, 0, 0)));
        assert!(check_minimum_os(&info, (18, 0, 0)).is_ok());
        assert!(check_minimum_os(&info, (15, 0, 0)).is_ok());
        match check_minimum_os(&info, (14, 7, 0)) {
            Err(IpaError::MinimumOsTooHigh { required, runtime }) => {
                assert_eq!(required, "15.0.0");
                assert_eq!(runtime, "14.7.0");
            }
            other => panic!("expected MinimumOsTooHigh, got {other:?}"),
        }
        assert_eq!(parse_version("16").unwrap(), (16, 0, 0));
        assert_eq!(parse_version("16.4.1").unwrap(), (16, 4, 1));
        assert!(parse_version("16.x").is_err());
        assert!(parse_version("").is_err());
        // Binary says 16.0, plist says 15.0: effective is 16.0.
        let exe = macho_dylib("@rpath/TestApp", (16, 0, 0));
        assert_eq!(
            effective_minimum_os(&info, &exe).unwrap(),
            Some((16, 0, 0))
        );
        assert!(bundle_id_is_valid("com.spyboy.testapp"));
        assert!(bundle_id_is_valid("in.spytube.app"));
        assert!(!bundle_id_is_valid("nodots"));
        assert!(!bundle_id_is_valid("com..app"));
        assert!(!bundle_id_is_valid("com.spy boy.app"));
        assert!(!bundle_id_is_valid(""));
    }

    fn png_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        out.extend_from_slice(&13u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&[8, 6, 0, 0, 0]);
        out.extend_from_slice(&[0, 0, 0, 0]); // CRC, not checked
        out
    }

    #[test]
    fn icon_selection_picks_largest_png() {
        let exe = macho_dylib("@rpath/TestApp", (15, 0, 0));
        let ipa = build_zip(&[
            ("Payload/TestApp.app/Info.plist", APP_PLIST.as_bytes()),
            ("Payload/TestApp.app/TestApp", &exe),
            ("Payload/TestApp.app/AppIcon60x60.png", &png_bytes(60, 60)),
            ("Payload/TestApp.app/AppIcon60x60@2x.png", &png_bytes(120, 120)),
            ("Payload/TestApp.app/AppIcon60x60@3x.png", &png_bytes(180, 180)),
            ("Payload/TestApp.app/Other@3x.png", &png_bytes(1024, 1024)),
            ("Payload/TestApp.app/AppIcon60x60~ipad.png", b"not a png"),
        ]);
        let archive = IpaArchive::open(ipa).expect("archive opens");
        let info = app_info();
        let choice = select_icon(&info, &archive, "Payload/TestApp.app")
            .expect("select runs")
            .expect("icon chosen");
        assert_eq!(choice.width, 180);
        assert_eq!(choice.scale, 3);
        assert_eq!(choice.path, "Payload/TestApp.app/AppIcon60x60@3x.png");
        assert_eq!(asset_catalog_icon_name(&info).as_deref(), Some("AppIcon"));
        assert_eq!(parse_png_dimensions(&png_bytes(29, 29)), Some((29, 29)));
        assert_eq!(parse_png_dimensions(b"nope"), None);
        assert_eq!(parse_png_dimensions(&[0x89, b'P']), None);
    }

    #[test]
    fn frameworks_discovered_with_versions_and_layouts() {
        let exe = macho_dylib("@rpath/TestApp", (15, 0, 0));
        let kit = macho_dylib("@rpath/TestKit.framework/TestKit", (15, 0, 0));
        let kit_plist = r#"<plist><dict>
			<key>CFBundleIdentifier</key><string>com.spyboy.testkit</string>
			<key>CFBundleShortVersionString</key><string>2.3</string>
			<key>CFBundleVersion</key><string>45</string>
			<key>MinimumOSVersion</key><string>14.0</string>
		</dict></plist>"#;
        let deep = macho_dylib("@rpath/DeepKit.framework/DeepKit", (16, 0, 0));
        let ipa = build_zip(&[
            ("Payload/TestApp.app/Info.plist", APP_PLIST.as_bytes()),
            ("Payload/TestApp.app/TestApp", &exe),
            ("Payload/TestApp.app/Frameworks/TestKit.framework/TestKit", &kit),
            ("Payload/TestApp.app/Frameworks/TestKit.framework/Info.plist", kit_plist.as_bytes()),
            ("Payload/TestApp.app/Frameworks/DeepKit.framework/Versions/A/DeepKit", &deep),
        ]);
        let archive = IpaArchive::open(ipa).expect("archive opens");
        let frameworks = discover_frameworks(&archive, "Payload/TestApp.app").expect("discovers");
        assert_eq!(frameworks.len(), 2);
        let deep_fw = &frameworks[0];
        assert_eq!(deep_fw.name, "DeepKit.framework");
        assert!(deep_fw.versioned_layout);
        assert_eq!(deep_fw.minimum_os, Some((16, 0, 0)));
        let kit_fw = &frameworks[1];
        assert_eq!(kit_fw.name, "TestKit.framework");
        assert!(!kit_fw.versioned_layout);
        assert_eq!(kit_fw.bundle_id.as_deref(), Some("com.spyboy.testkit"));
        assert_eq!(kit_fw.version.as_deref(), Some("2.3"));
        assert_eq!(kit_fw.build.as_deref(), Some("45"));
        // Binary minos 15.0 beats plist 14.0.
        assert_eq!(kit_fw.minimum_os, Some((15, 0, 0)));
        assert_eq!(
            kit_fw.install_name.as_deref(),
            Some("@rpath/TestKit.framework/TestKit")
        );
        // parse_ipa still sees the flat framework the old way.
        let parsed = parse_ipa(&build_zip(&[
            ("Payload/TestApp.app/Info.plist", APP_PLIST.as_bytes()),
            ("Payload/TestApp.app/TestApp", &exe),
            ("Payload/TestApp.app/Frameworks/TestKit.framework/TestKit", &kit),
        ]))
        .expect("ipa parses");
        assert_eq!(parsed.frameworks.len(), 1);
    }

    #[test]
    fn extension_bundle_validates_against_its_plist() {
        let exe = macho_dylib("@rpath/TestApp", (15, 0, 0));
        let ext_exe = macho_dylib("@rpath/TestWidget", (15, 0, 0));
        let ext_plist = r#"<plist><dict>
			<key>CFBundleIdentifier</key><string>com.spyboy.testapp.widget</string>
			<key>CFBundleExecutable</key><string>TestWidget</string>
			<key>MinimumOSVersion</key><string>15.0</string>
			<key>NSExtension</key>
			<dict>
				<key>NSExtensionPointIdentifier</key>
				<string>com.apple.widgetkit-extension</string>
			</dict>
		</dict></plist>"#;
        let bad_plist = r#"<plist><dict>
			<key>CFBundleIdentifier</key><string>com.other.widget</string>
			<key>CFBundleExecutable</key><string>Missing</string>
			<key>MinimumOSVersion</key><string>17.0</string>
		</dict></plist>"#;
        let ipa = build_zip(&[
            ("Payload/TestApp.app/Info.plist", APP_PLIST.as_bytes()),
            ("Payload/TestApp.app/TestApp", &exe),
            ("Payload/TestApp.app/PlugIns/TestWidget.appex/Info.plist", ext_plist.as_bytes()),
            ("Payload/TestApp.app/PlugIns/TestWidget.appex/TestWidget", &ext_exe),
            ("Payload/TestApp.app/PlugIns/BadWidget.appex/Info.plist", bad_plist.as_bytes()),
            ("Payload/TestApp.app/PlugIns/BadWidget.appex/BadWidget", &ext_exe),
        ]);
        let archive = IpaArchive::open(ipa).expect("archive opens");
        let extensions = crate::extensions::find_extensions(&archive, "Payload/TestApp.app/")
            .expect("scan runs");
        assert_eq!(extensions.len(), 2);
        let good = extensions.iter().find(|e| e.name == "TestWidget.appex").unwrap();
        let report = validate_extension_bundle(
            &archive,
            "Payload/TestApp.app",
            "com.spyboy.testapp",
            Some((15, 0, 0)),
            good,
        )
        .expect("validates");
        assert!(report.is_valid(), "issues: {:?}", report.issues);
        assert!(report.point_matches && report.bundle_id_prefixed && report.executable_ok);
        let bad = extensions.iter().find(|e| e.name == "BadWidget.appex").unwrap();
        let report = validate_extension_bundle(
            &archive,
            "Payload/TestApp.app",
            "com.spyboy.testapp",
            Some((15, 0, 0)),
            bad,
        )
        .expect("validates");
        assert!(!report.is_valid());
        assert!(!report.point_declared);
        assert!(!report.bundle_id_prefixed);
        assert!(!report.executable_ok);
        assert!(!report.minimum_os_ok);
        assert_eq!(report.issues.len(), 4);
    }

    #[test]
    fn app_info_aggregate_reads_everything_once() {
        let info = app_info();
        let app = parse_app_info(&info).expect("parses");
        assert_eq!(app.url_types.len(), 2);
        assert_eq!(app.background_modes.len(), 4);
        assert!(app.scene_manifest.is_some());
        assert_eq!(app.capabilities.len(), 3);
        assert_eq!(app.minimum_os, Some((15, 0, 0)));
        assert_eq!(app.asset_catalog_icon.as_deref(), Some("AppIcon"));
        // An empty plist yields empty collections, not errors.
        let empty = parse_app_info(&[]).expect("parses");
        assert!(empty.url_types.is_empty());
        assert!(empty.scene_manifest.is_none());
        assert_eq!(empty.minimum_os, None);
    }
}
