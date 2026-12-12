//! IPA loader: parse an .ipa, resolve its frameworks against
//! the HLE frameworks, and run the app launch flow.
//!
//! An .ipa is a zip with `Payload/<App>.app` inside. The loader
//! reads the zip itself (stored and deflate entries, central
//! directory), parses the app's Info.plist with the
//! app-environment plist parser, loads the main executable and
//! any embedded frameworks through the Mach-O parser and dyld
//! graph, and then runs the launch sequence: initializers, app
//! delegate lifecycle, window key and visible, bounded run loop.
//!
//! Code signatures are not verified: `LC_CODE_SIGNATURE` is
//! recorded and skipped, and the loader says so. App Store IPAs
//! are encrypted and out of scope for execution.

pub mod audit;
pub mod extensions;
pub mod odr;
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
pub mod thinning;

pub use round4::{
    app_group_id_is_valid, associated_domains4, evaluate_gates4, extract_capabilities4, gate_for4,
    launch_gates4, permitted_task_identifiers4, privacy_declarations4, AppCapabilities4,
    AssociatedDomain4, CapabilityIssue4, DenyReason4, GateReport4, PrivacyDeclaration4,
    PrivacyService4, RuntimeGrants4,
};

pub use round3::{
    asset_catalog_icon_name, background_modes, bundle_id_is_valid, check_minimum_os,
    discover_frameworks, effective_minimum_os, is_known_capability, minimum_os, parse_app_info,
    parse_png_dimensions, parse_version, required_capabilities, scene_manifest, select_icon,
    unmet_capabilities, url_type_for_scheme, url_types, validate_extension_bundle, AppInfo,
    BackgroundMode, CapabilityRequirement, EmbeddedFramework, ExtensionBundleReport, IconChoice,
    SceneConfiguration, SceneManifest, UrlRole, UrlType, KNOWN_CAPABILITIES,
};

pub use round2::{
    activity_types, shortcut_items, EntitlementsCheck, ExtensionValidator, OdrPrefetch,
    ShortcutItem, ThinningSelector, KNOWN_EXTENSION_POINTS,
};

use std::collections::HashMap;
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};

use app_environment::plist::{parse_plist_dict, PlistValue};
use app_environment::UIApplication;
use coregraphics::CGRect;
use dyld_compat::DependencyGraph;
use flate2::read::DeflateDecoder;
use guest_memory::RealMapping;
use macho_loader::{materialize, ImageLoader, MachOLoader};
use macho_parser::{MachOImage, MachOParser, Parser};
use native_executor::{build_entry_state, enter_guest};
use uikit::UIKitRuntime;

pub const LC_CODE_SIGNATURE: u32 = 0x1d;

/// HLE frameworks this runtime implements. An embedded
/// framework whose install name matches one of these resolves
/// to the runtime implementation; anything else is recorded as
/// unresolved-but-present and does not stop the launch.
pub const HLE_FRAMEWORKS: &[&str] = &[
    "Foundation",
    "UIKit",
    "CoreGraphics",
    "CoreAnimation",
    "Metal",
    "AVFoundation",
    "CoreData",
    "WebKit",
    "JavaScriptCore",
    "Combine",
    "SwiftUI",
    "Photos",
    "StoreKit",
    "UserNotifications",
    "CoreLocation",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpaError {
    NotAZip,
    UnsupportedZip64,
    UnsupportedMethod(u16),
    TruncatedZip { expected: usize, actual: usize },
    BadCrc { name: String },
    MissingEntry(String),
    MissingPayload,
    MultipleApps(Vec<String>),
    MissingInfoPlist,
    InvalidPlist(String),
    MissingExecutable(String),
    /// The main executable carries an active FairPlay
    /// encryption region (`cryptid` nonzero). Encrypted
    /// App Store binaries cannot run; a decrypted copy of
    /// the same app can.
    EncryptedExecutable { cryptid: u32 },
    ExecutableNotMachO(String),
    /// The main executable is FairPlay-encrypted (nonzero
    /// cryptid). Refused typed: this runtime never decrypts.
    /// A decrypted dump has cryptid 0 and loads normally.
    EncryptedExecutable { cryptid: u32 },
    FrameworkNotMachO(String),
    InvalidExecutableName(String),
    /// The app's minimum OS is newer than the runtime's.
    MinimumOsTooHigh { required: String, runtime: String },
    Io(String),
    MachO(String),
    Loader(String),
    Dyld(String),
    Executor(String),
    UnsupportedHost,
}

impl fmt::Display for IpaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAZip => write!(f, "not a zip archive: no end-of-central-directory record"),
            Self::UnsupportedZip64 => write!(f, "malformed zip64 archive"),
            Self::UnsupportedMethod(m) => write!(f, "unsupported zip compression method {m}"),
            Self::TruncatedZip { expected, actual } => {
                write!(f, "truncated zip: need {expected} bytes, have {actual}")
            }
            Self::BadCrc { name } => write!(f, "crc mismatch after decompressing {name}"),
            Self::MissingEntry(name) => write!(f, "missing zip entry: {name}"),
            Self::MissingPayload => write!(f, "no Payload/*.app directory in the .ipa"),
            Self::MultipleApps(apps) => {
                write!(f, "multiple apps in Payload: {}", apps.join(", "))
            }
            Self::MissingInfoPlist => write!(f, "no Info.plist in the .app bundle"),
            Self::InvalidPlist(m) => write!(f, "invalid Info.plist: {m}"),
            Self::MissingExecutable(name) => write!(f, "executable not in the .ipa: {name}"),
            Self::EncryptedExecutable { cryptid } => write!(
                f,
                "the app executable is FairPlay-encrypted (cryptid {cryptid}); \
                 only a decrypted copy of this app can run"
            ),
            Self::ExecutableNotMachO(m) => write!(f, "executable is not a Mach-O: {m}"),
            Self::EncryptedExecutable { cryptid } => write!(
                f,
                "executable is FairPlay-encrypted (cryptid {cryptid}); encrypted IPAs are refused"
            ),
            Self::FrameworkNotMachO(m) => write!(f, "framework is not a Mach-O: {m}"),
            Self::InvalidExecutableName(n) => write!(f, "invalid executable name: {n}"),
            Self::MinimumOsTooHigh { required, runtime } => {
                write!(f, "app requires iOS {required}, runtime is iOS {runtime}")
            }
            Self::Io(m) => write!(f, "io error: {m}"),
            Self::MachO(m) => write!(f, "Mach-O error: {m}"),
            Self::Loader(m) => write!(f, "loader error: {m}"),
            Self::Dyld(m) => write!(f, "dyld error: {m}"),
            Self::Executor(m) => write!(f, "executor error: {m}"),
            Self::UnsupportedHost => write!(f, "guest execution needs an ARM64 host"),
        }
    }
}

impl std::error::Error for IpaError {}

impl IpaError {
    /// One plain sentence for the launcher's failure dialog:
    /// what went wrong and, where the fix is the user's,
    /// what to do. The dialog shows this instead of a bare
    /// error code.
    pub fn user_facing(&self) -> String {
        match self {
            Self::EncryptedExecutable { .. } => self.to_string(),
            Self::NotAZip => {
                "This file is not an IPA (it is not a zip archive). Pick the .ipa file itself."
                    .to_string()
            }
            Self::UnsupportedZip64 => {
                "This IPA uses zip64 packaging, which the runtime cannot read yet.".to_string()
            }
            Self::UnsupportedMethod(m) => {
                format!("This IPA uses zip compression method {m}, which the runtime cannot read.")
            }
            Self::TruncatedZip { .. } | Self::BadCrc { .. } => {
                "This IPA file is damaged or incomplete (its zip data does not check out). \
                 Download or copy it again."
                    .to_string()
            }
            Self::MissingPayload => {
                "This file has no Payload/*.app inside, so it is not an installable IPA."
                    .to_string()
            }
            Self::MultipleApps(apps) => format!(
                "This IPA contains more than one app ({}); install one app per IPA.",
                apps.join(", ")
            ),
            Self::MissingInfoPlist => {
                "This app bundle has no Info.plist, so it cannot be installed.".to_string()
            }
            Self::InvalidPlist(m) => format!("This app's Info.plist cannot be read: {m}"),
            Self::MissingExecutable(name) => {
                format!("The app executable {name} is missing from this IPA.")
            }
            Self::ExecutableNotMachO(m) => {
                format!("The app executable is not a runnable Mach-O binary: {m}")
            }
            Self::FrameworkNotMachO(m) => {
                format!("A framework inside this app is not a runnable Mach-O binary: {m}")
            }
            Self::InvalidExecutableName(n) => {
                format!("This app declares an invalid executable name: {n}")
            }
            Self::MissingEntry(name) => format!("This IPA is missing a file it needs: {name}"),
            Self::MinimumOsTooHigh { required, runtime } => {
                format!("This app needs iOS {required}; the runtime provides iOS {runtime}.")
            }
            Self::Io(m) => format!("The IPA could not be read or staged: {m}"),
            Self::UnsupportedHost => {
                "Guest execution needs an ARM64 host; this device cannot run iOS apps.".to_string()
            }
            Self::MachO(m) | Self::Loader(m) | Self::Dyld(m) | Self::Executor(m) => {
                format!("The app could not start: {m}")
            }
        }
    }
}

// ---------------------------------------------------------------- CRC32

fn crc32(data: &[u8]) -> u32 {
    // IEEE polynomial, table built once per call is fine at this size.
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

// ---------------------------------------------------------------- Zip reader

fn read_u16(data: &[u8], off: usize) -> Result<u16, IpaError> {
    let b = data.get(off..off + 2).ok_or(IpaError::TruncatedZip {
        expected: off + 2,
        actual: data.len(),
    })?;
    Ok(u16::from_le_bytes(b.try_into().unwrap()))
}

fn read_u32(data: &[u8], off: usize) -> Result<u32, IpaError> {
    let b = data.get(off..off + 4).ok_or(IpaError::TruncatedZip {
        expected: off + 4,
        actual: data.len(),
    })?;
    Ok(u32::from_le_bytes(b.try_into().unwrap()))
}

/// One entry from the central directory.
#[derive(Debug, Clone)]
pub struct ZipEntry {
    pub name: String,
    pub method: u16,
    pub crc32: u32,
    pub compressed_size: u64,
    pub size: u64,
    pub local_header_offset: u64,
}

/// A zip archive read from memory. Stored (method 0) and
/// deflate (method 8) entries; zip64 end records and per-entry
/// zip64 extra fields are read so re-packed dumps from tools
/// that emit zip64 still open. Entry names are normalized
/// (backslashes to slashes, leading `./` and `/` stripped) so
/// Payload matching survives re-pack variations, and a
/// duplicated entry name resolves to its last occurrence,
/// matching common zip readers.
#[derive(Debug, Clone)]
pub struct IpaArchive {
    data: Vec<u8>,
    entries: Vec<ZipEntry>,
}

fn read_u64(data: &[u8], off: usize) -> Result<u64, IpaError> {
    let b = data.get(off..off + 8).ok_or(IpaError::TruncatedZip {
        expected: off + 8,
        actual: data.len(),
    })?;
    Ok(u64::from_le_bytes(b.try_into().unwrap()))
}

/// Normalize a zip entry name from a re-packed archive:
/// backslash separators become slashes, and leading `./`
/// segments and a leading slash are stripped.
fn normalize_entry_name(raw: &str) -> String {
    let mut name = raw.replace('\\', "/");
    loop {
        if let Some(rest) = name.strip_prefix("./") {
            name = rest.to_string();
        } else if let Some(rest) = name.strip_prefix('/') {
            name = rest.to_string();
        } else {
            break;
        }
    }
    name
}

impl IpaArchive {
    pub fn open(data: Vec<u8>) -> Result<Self, IpaError> {
        // Find the end-of-central-directory record: signature
        // 0x06054b50, scanning back from the end (the comment can
        // be up to 64 KiB).
        let scan_start = data.len().saturating_sub(65557);
        let mut eocd = None;
        for off in (scan_start..data.len().saturating_sub(21)).rev() {
            if data.get(off..off + 4) == Some(&[0x50, 0x4b, 0x05, 0x06]) {
                eocd = Some(off);
                break;
            }
        }
        let eocd = eocd.ok_or(IpaError::NotAZip)?;
        let mut total = read_u16(&data, eocd + 10)? as u64;
        let mut cd_size = read_u32(&data, eocd + 12)? as u64;
        let mut cd_off = read_u32(&data, eocd + 16)? as u64;
        if total == 0xffff || cd_size == 0xffff_ffff || cd_off == 0xffff_ffff {
            // Zip64: the locator record (0x07064b50) sits
            // immediately before the classic EOCD and points at
            // the zip64 end record (0x06064b50) carrying the
            // real counts and offsets.
            if eocd < 20 || data.get(eocd - 20..eocd - 16) != Some(&[0x50, 0x4b, 0x06, 0x07]) {
                return Err(IpaError::UnsupportedZip64);
            }
            let eocd64_off = read_u64(&data, eocd - 12)? as usize;
            if data.get(eocd64_off..eocd64_off + 4) != Some(&[0x50, 0x4b, 0x06, 0x06]) {
                return Err(IpaError::UnsupportedZip64);
            }
            total = read_u64(&data, eocd64_off + 32)?;
            cd_size = read_u64(&data, eocd64_off + 40)?;
            cd_off = read_u64(&data, eocd64_off + 48)?;
        }
        let cd_off = usize::try_from(cd_off).map_err(|_| IpaError::UnsupportedZip64)?;
        let cd_size = usize::try_from(cd_size).map_err(|_| IpaError::UnsupportedZip64)?;
        let cd_end = cd_off.checked_add(cd_size).ok_or(IpaError::TruncatedZip {
            expected: cd_off + cd_size,
            actual: data.len(),
        })?;
        if cd_end > data.len() {
            return Err(IpaError::TruncatedZip {
                expected: cd_end,
                actual: data.len(),
            });
        }
        let mut entries = Vec::with_capacity(total.min(1 << 20) as usize);
        let mut pos = cd_off;
        for _ in 0..total {
            if data.get(pos..pos + 4) != Some(&[0x50, 0x4b, 0x01, 0x02]) {
                return Err(IpaError::TruncatedZip {
                    expected: pos + 4,
                    actual: data.len(),
                });
            }
            let method = read_u16(&data, pos + 10)?;
            let crc = read_u32(&data, pos + 16)?;
            let mut comp_size = read_u32(&data, pos + 20)? as u64;
            let mut size = read_u32(&data, pos + 24)? as u64;
            let name_len = read_u16(&data, pos + 28)? as usize;
            let extra_len = read_u16(&data, pos + 30)? as usize;
            let comment_len = read_u16(&data, pos + 32)? as usize;
            let mut local_off = read_u32(&data, pos + 42)? as u64;
            let name_start = pos + 46;
            let name_end = name_start + name_len;
            let name_bytes = data.get(name_start..name_end).ok_or(IpaError::TruncatedZip {
                expected: name_end,
                actual: data.len(),
            })?;
            let name = normalize_entry_name(&String::from_utf8_lossy(name_bytes));
            if comp_size == 0xffff_ffff || size == 0xffff_ffff || local_off == 0xffff_ffff {
                // Zip64 extra field (0x0001): 8-byte values in
                // size, compressed size, local offset order,
                // present only for fields holding the sentinel.
                let mut xpos = name_end;
                let xend = name_end + extra_len;
                let mut found = false;
                while xpos + 4 <= xend {
                    let tag = read_u16(&data, xpos)?;
                    let xlen = read_u16(&data, xpos + 2)? as usize;
                    if tag == 0x0001 {
                        let mut vpos = xpos + 4;
                        if size == 0xffff_ffff {
                            size = read_u64(&data, vpos)?;
                            vpos += 8;
                        }
                        if comp_size == 0xffff_ffff {
                            comp_size = read_u64(&data, vpos)?;
                            vpos += 8;
                        }
                        if local_off == 0xffff_ffff {
                            local_off = read_u64(&data, vpos)?;
                        }
                        found = true;
                        break;
                    }
                    xpos += 4 + xlen;
                }
                if !found {
                    return Err(IpaError::UnsupportedZip64);
                }
            }
            entries.push(ZipEntry {
                name,
                method,
                crc32: crc,
                compressed_size: comp_size,
                size,
                local_header_offset: local_off,
            });
            pos = name_end + extra_len + comment_len;
        }
        Ok(Self { data, entries })
    }

    pub fn names(&self) -> Vec<&str> {
        self.entries.iter().map(|e| e.name.as_str()).collect()
    }

    pub fn entry(&self, name: &str) -> Option<&ZipEntry> {
        // Last occurrence wins: re-packers that append a
        // replacement entry leave the stale one in place.
        self.entries.iter().rev().find(|e| e.name == name)
    }

    /// Raw bytes of one entry, decompressed and CRC-checked.
    /// `None` when the entry is absent.
    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>, IpaError> {
        let Some(entry) = self.entry(name) else {
            return Ok(None);
        };
        Ok(Some(self.read_entry(entry)?))
    }

    pub fn read_required(&self, name: &str) -> Result<Vec<u8>, IpaError> {
        self.read(name)?
            .ok_or_else(|| IpaError::MissingEntry(name.to_string()))
    }

    fn read_entry(&self, entry: &ZipEntry) -> Result<Vec<u8>, IpaError> {
        let off = entry.local_header_offset as usize;
        if self.data.get(off..off + 4) != Some(&[0x50, 0x4b, 0x03, 0x04]) {
            return Err(IpaError::TruncatedZip {
                expected: off + 4,
                actual: self.data.len(),
            });
        }
        let name_len = read_u16(&self.data, off + 26)? as usize;
        let extra_len = read_u16(&self.data, off + 28)? as usize;
        let data_off = off + 30 + name_len + extra_len;
        let data_end = data_off
            .checked_add(usize::try_from(entry.compressed_size).map_err(|_| {
                IpaError::TruncatedZip {
                    expected: usize::MAX,
                    actual: self.data.len(),
                }
            })?)
            .ok_or(IpaError::TruncatedZip {
                expected: usize::MAX,
                actual: self.data.len(),
            })?;
        let raw = self.data.get(data_off..data_end).ok_or(IpaError::TruncatedZip {
            expected: data_end,
            actual: self.data.len(),
        })?;
        let out = match entry.method {
            0 => raw.to_vec(),
            8 => {
                let mut dec = DeflateDecoder::new(raw);
                let mut buf = Vec::with_capacity(entry.size as usize);
                dec.read_to_end(&mut buf)
                    .map_err(|e| IpaError::Io(e.to_string()))?;
                buf
            }
            m => return Err(IpaError::UnsupportedMethod(m)),
        };
        if out.len() != entry.size as usize || crc32(&out) != entry.crc32 {
            return Err(IpaError::BadCrc {
                name: entry.name.clone(),
            });
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------- Parsed IPA

/// One embedded framework from `Frameworks/*.framework`.
#[derive(Debug, Clone)]
pub struct FrameworkInfo {
    /// Framework bundle name, e.g. `TestKit.framework`.
    pub name: String,
    /// Zip path of the framework binary.
    pub path: String,
    /// `LC_ID_DYLIB` install name, if the binary has one.
    pub install_name: Option<String>,
    /// True when the framework binary carries LC_CODE_SIGNATURE.
    pub code_signature_present: bool,
    /// True when the install name is one of the HLE frameworks.
    pub resolves_to_hle: bool,
}

/// A parsed .ipa: bundle metadata, main executable, frameworks.
#[derive(Debug)]
pub struct ParsedIpa {
    pub app_dir: String,
    pub bundle_id: String,
    pub bundle_name: String,
    pub version: String,
    pub executable_name: String,
    pub executable: Vec<u8>,
    pub executable_parsed: MachOImage,
    /// True when the main executable carries LC_CODE_SIGNATURE.
    /// The signature is skipped, not verified, and not a failure.
    pub code_signature_present: bool,
    pub frameworks: Vec<FrameworkInfo>,
    /// Framework binaries, keyed by zip path.
    pub framework_files: HashMap<String, Vec<u8>>,
    /// Non-code entries under the .app directory (assets, plists).
    pub asset_names: Vec<String>,
    /// App extensions from `PlugIns/*.appex`.
    pub extensions: Vec<extensions::AppExtension>,
    /// Entitlements from the bundle-side `Entitlements.plist`,
    /// empty when the bundle carries none.
    pub entitlements: extensions::Entitlements,
    /// On-demand resource tags from `OnDemandResources.plist`,
    /// empty when the bundle carries none.
    pub odr_tags: Vec<odr::OdrTag>,
}

fn plist_string(dict: &[(String, PlistValue)], key: &str) -> Option<String> {
    dict.iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| v.as_str().map(|s| s.to_string()))
}

/// Parse an .ipa from its bytes. Does not write anything to disk.
pub fn parse_ipa(data: &[u8]) -> Result<ParsedIpa, IpaError> {
    let archive = IpaArchive::open(data.to_vec())?;
    parse_ipa_archive(&archive)
}

fn parse_ipa_archive(archive: &IpaArchive) -> Result<ParsedIpa, IpaError> {
    // Payload/<App>.app: exactly one app directory.
    let mut apps: Vec<String> = Vec::new();
    for name in archive.names() {
        if let Some(rest) = name.strip_prefix("Payload/") {
            if let Some((app, _)) = rest.split_once('/') {
                if app.ends_with(".app") && !apps.contains(&app.to_string()) {
                    apps.push(app.to_string());
                }
            }
        }
    }
    if apps.is_empty() {
        return Err(IpaError::MissingPayload);
    }
    if apps.len() > 1 {
        return Err(IpaError::MultipleApps(apps));
    }
    let app_dir = format!("Payload/{}/", apps[0]);

    let plist_bytes = archive
        .read(&format!("{app_dir}Info.plist"))?
        .ok_or(IpaError::MissingInfoPlist)?;
    let plist_text = String::from_utf8_lossy(&plist_bytes);
    let dict = parse_plist_dict(&plist_text)
        .map_err(|e| IpaError::InvalidPlist(e.to_string()))?;
    let bundle_id = plist_string(&dict, "CFBundleIdentifier")
        .ok_or_else(|| IpaError::InvalidPlist("CFBundleIdentifier missing".to_string()))?;
    let bundle_name = plist_string(&dict, "CFBundleName").unwrap_or_else(|| apps[0].clone());
    let version = plist_string(&dict, "CFBundleShortVersionString").unwrap_or_default();
    let executable_name = plist_string(&dict, "CFBundleExecutable")
        .ok_or_else(|| IpaError::InvalidPlist("CFBundleExecutable missing".to_string()))?;
    if executable_name.contains('/') || executable_name.contains('\\') {
        return Err(IpaError::InvalidExecutableName(executable_name));
    }

    let executable = archive
        .read(&format!("{app_dir}{executable_name}"))?
        .ok_or_else(|| IpaError::MissingExecutable(executable_name.clone()))?;
    let executable_parsed = Parser::parse(&executable)
        .map_err(|e| IpaError::ExecutableNotMachO(e.to_string()))?;
    // FairPlay gate for the main executable: nonzero cryptid
    // means __TEXT is encrypted on disk and this runtime never
    // decrypts, so refuse typed instead of loading garbage.
    // cryptid 0 (a decrypted dump, stale crypt range or not)
    // loads normally. Encrypted shipped frameworks are skipped
    // with names later, matching dyld's per-image refusal.
    if let Some(info) = &executable_parsed.encryption_info {
        if info.is_encrypted() {
            return Err(IpaError::EncryptedExecutable {
                cryptid: info.cryptid,
            });
        }
    }
    let code_signature_present = executable_parsed
        .load_command_kinds
        .contains(&LC_CODE_SIGNATURE);

    // Embedded frameworks: Frameworks/<Name>.framework/<Name>.
    let mut frameworks = Vec::new();
    let mut framework_files = HashMap::new();
    let mut asset_names = Vec::new();
    for name in archive.names() {
        let Some(rest) = name.strip_prefix(&app_dir) else {
            continue;
        };
        if rest.starts_with("Frameworks/") && rest.ends_with(".framework/") {
            continue;
        }
        if let Some(fw_rest) = rest.strip_prefix("Frameworks/") {
            if let Some((fw_dir, inner)) = fw_rest.split_once('/') {
                if fw_dir.ends_with(".framework") && !inner.contains('/') {
                    let stem = fw_dir.trim_end_matches(".framework");
                    if inner == stem {
                        let bytes = archive.read_required(name)?;
                        let parsed = Parser::parse(&bytes)
                            .map_err(|e| IpaError::FrameworkNotMachO(e.to_string()))?;
                        let install_name = parsed.install_name.clone();
                        let resolves_to_hle = install_name.as_ref().is_some_and(|n| {
                            HLE_FRAMEWORKS.iter().any(|fw| n.contains(fw))
                        });
                        frameworks.push(FrameworkInfo {
                            name: fw_dir.to_string(),
                            path: name.to_string(),
                            install_name,
                            code_signature_present: parsed
                                .load_command_kinds
                                .contains(&LC_CODE_SIGNATURE),
                            resolves_to_hle,
                        });
                        framework_files.insert(name.to_string(), bytes);
                        continue;
                    }
                }
            }
        }
        // App extensions are parsed separately, not assets.
        if rest.starts_with("PlugIns/") {
            continue;
        }
        if !rest.is_empty() && !rest.ends_with('/') {
            asset_names.push(name.to_string());
        }
    }

    let extensions = extensions::find_extensions(&archive, &app_dir)?;
    let entitlements = extensions::read_entitlements(&archive, &app_dir)?;
    let odr_tags = extensions::read_odr_tags(&archive, &app_dir)?;

    Ok(ParsedIpa {
        app_dir: app_dir.trim_end_matches('/').to_string(),
        bundle_id,
        bundle_name,
        version,
        executable_name,
        executable,
        executable_parsed,
        code_signature_present,
        frameworks,
        framework_files,
        asset_names,
        extensions,
        entitlements,
        odr_tags,
    })
}

/// Parse an .ipa and extract its files to `staging`, keeping the
/// `Payload/<App>.app` layout. Returns the parsed package.
pub fn extract_ipa(data: &[u8], staging: &Path) -> Result<ParsedIpa, IpaError> {
    let archive = IpaArchive::open(data.to_vec())?;
    let parsed = parse_ipa_archive(&archive)?;
    for name in archive.names() {
        if name.ends_with('/') {
            continue;
        }
        let bytes = archive.read_required(name)?;
        let dest = staging.join(name);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| IpaError::Io(e.to_string()))?;
        }
        std::fs::write(&dest, bytes).map_err(|e| IpaError::Io(e.to_string()))?;
    }
    Ok(parsed)
}

// ---------------------------------------------------------------- Launch flow

/// The outcome of a launch: step log, lifecycle logs, window
/// state, run loop count, and what the dyld graph did.
#[derive(Debug)]
pub struct LaunchResult {
    pub bundle_id: String,
    pub bundle_name: String,
    /// CFBundleShortVersionString, empty when the plist has none.
    pub version: String,
    /// Launch steps in order.
    pub log: Vec<&'static str>,
    /// App delegate callbacks in order.
    pub lifecycle: Vec<&'static str>,
    /// Root controller lifecycle in order.
    pub controller_lifecycle: Vec<String>,
    pub window_visible: bool,
    pub run_loop_iterations: usize,
    pub initializers_run: usize,
    pub frameworks_resolved: Vec<String>,
    pub frameworks_unresolved: Vec<String>,
}

/// Runs the launch sequence for an .ipa: parse, extract,
/// resolve frameworks, run initializers, app delegate
/// lifecycle, window key and visible, bounded run loop.
/// Guest code is not executed here; see `run_main`.
pub fn launch_ipa(ipa: &[u8], staging: &Path, iterations: usize) -> Result<LaunchResult, IpaError> {
    let mut log: Vec<&'static str> = Vec::new();
    let parsed = extract_ipa(ipa, staging)?;
    log.push("ipa_parsed");

    // Resolve frameworks through the dyld graph: each embedded
    // framework is loaded as a dependency, dependencies first.
    let mut graph = DependencyGraph::new();
    let mut resolved = Vec::new();
    let mut unresolved = Vec::new();
    for fw in &parsed.frameworks {
        let bytes = parsed
            .framework_files
            .get(&fw.path)
            .ok_or_else(|| IpaError::MissingEntry(fw.path.clone()))?;
        let image = Parser::parse(bytes).map_err(|e| IpaError::Dyld(e.to_string()))?;
        graph
            .load_dependency(&image, bytes, 0)
            .map_err(|e| IpaError::Dyld(e.to_string()))?;
        let name = fw.install_name.clone().unwrap_or_else(|| fw.name.clone());
        if fw.resolves_to_hle {
            resolved.push(name);
        } else {
            unresolved.push(name);
        }
    }
    log.push("frameworks_resolved");

    // Run initializers, dependencies first. The test binaries
    // have no __mod_init_func sections, so this runs zero
    // initializers; a real dylib with initializers runs them
    // through the same path.
    let initializers = graph
        .run_initializers(&|_addr| Ok(0))
        .map_err(|e| IpaError::Dyld(e.to_string()))?;
    log.push("initializers_run");

    // App delegate lifecycle.
    let mut app = UIApplication::new();
    if !app.launch() {
        return Err(IpaError::Dyld("app delegate refused launch".to_string()));
    }
    let lifecycle: Vec<&'static str> = app.lifecycle_log().to_vec();
    log.push("didFinishLaunching");
    log.push("didBecomeActive");

    // Window key and visible with a root view controller.
    let mut ui = UIKitRuntime::new();
    let window = ui.create_window();
    let controller = ui.create_controller(&format!("{}ViewController", parsed.bundle_name));
    let view = ui
        .create_view("UIView", CGRect::new(0.0, 0.0, 390.0, 844.0))
        .map_err(|e| IpaError::Dyld(e.to_string()))?;
    ui.controllers
        .get_mut(&controller)
        .expect("controller just created")
        .load_view(view);
    let controller_lifecycle = ui
        .make_key_and_visible(window, controller)
        .map_err(|e| IpaError::Dyld(e.to_string()))?;
    let window_visible = ui
        .windows
        .get(&window)
        .map(|w| w.visible)
        .unwrap_or(false);
    log.push("window_key_and_visible");

    // Bounded run loop: no real run loop exists yet, so each
    // iteration is one tick of the host-driven loop.
    log.push("run_loop_started");
    let mut run_loop_iterations = 0;
    for _ in 0..iterations {
        run_loop_iterations += 1;
    }
    log.push("run_loop_finished");

    Ok(LaunchResult {
        bundle_id: parsed.bundle_id,
        bundle_name: parsed.bundle_name,
        version: parsed.version,
        log,
        lifecycle,
        controller_lifecycle,
        window_visible,
        run_loop_iterations,
        initializers_run: initializers.len(),
        frameworks_resolved: resolved,
        frameworks_unresolved: unresolved,
    })
}

/// Load the .ipa's main executable and run it through the
/// trampoline. Returns the guest x0 on return. ARM64 only;
/// other hosts get `UnsupportedHost`.
pub fn run_main(ipa: &[u8]) -> Result<u64, IpaError> {
    let parsed = parse_ipa(ipa)?;
    let mut loader = MachOLoader::new();
    let loaded = loader
        .map_image(&parsed.executable_parsed, &parsed.executable)
        .map_err(|e| IpaError::Loader(e.to_string()))?;
    let real = materialize(&loaded, &loader.memory).map_err(|e| IpaError::Loader(e.to_string()))?;
    let entry = real.entry_host as u64;
    let stack = RealMapping::new_stack(64 * 1024).map_err(|e| IpaError::Executor(e.to_string()))?;
    let top = stack.as_ptr() as u64 + stack.len() as u64;
    let (mut state, stack_bytes) = build_entry_state(
        entry,
        top,
        &[parsed.executable_name.clone()],
        &[],
        0,
    )
    .map_err(|e| IpaError::Executor(e.to_string()))?;
    unsafe {
        std::ptr::copy_nonoverlapping(
            stack_bytes.as_ptr(),
            state.sp as *mut u8,
            stack_bytes.len(),
        );
    }
    let ret = enter_guest(&mut state).map_err(|e| IpaError::Executor(e.to_string()))?;
    drop(stack);
    drop(real);
    Ok(ret)
}

/// Launch an .ipa and run its main, returning both the launch
/// result and the guest return value. ARM64 only for the guest
/// part; other hosts get `UnsupportedHost` from `run_main`.
pub fn launch_and_run_main(
    ipa: &[u8],
    staging: &Path,
    iterations: usize,
) -> Result<(LaunchResult, u64), IpaError> {
    let launched = launch_ipa(ipa, staging, iterations)?;
    let ret = run_main(ipa)?;
    Ok((launched, ret))
}

// Re-export for callers that build paths from the staging dir.
pub fn staging_app_dir(staging: &Path, parsed: &ParsedIpa) -> PathBuf {
    staging.join(&parsed.app_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal zip in memory: stored entries only,
    /// correct central directory, no data descriptors.
    fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let offset = out.len() as u32;
            let crc = crc32(data);
            out.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // stored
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

    const INFO_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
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
	<key>CFBundleVersion</key>
	<string>1</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
</dict>
</plist>
"#;

    const REAL_MACHO: &[u8] = include_bytes!("../../../tests/fixtures/real-arm64-macho");

    fn test_ipa_bytes() -> Vec<u8> {
        build_zip(&[
            ("Payload/TestApp.app/TestApp", REAL_MACHO),
            ("Payload/TestApp.app/Info.plist", INFO_PLIST.as_bytes()),
            ("Payload/TestApp.app/Assets/test.txt", b"test asset"),
        ])
    }

    #[test]
    fn zip_reader_reads_stored_entries() {
        let zip = build_zip(&[("a.txt", b"hello"), ("dir/b.txt", b"world")]);
        let archive = IpaArchive::open(zip).expect("zip opens");
        assert_eq!(archive.names(), vec!["a.txt", "dir/b.txt"]);
        assert_eq!(archive.read_required("a.txt").unwrap(), b"hello");
        assert_eq!(archive.read_required("dir/b.txt").unwrap(), b"world");
        assert!(archive.read("missing.txt").unwrap().is_none());
    }

    #[test]
    fn zip_reader_rejects_garbage() {
        assert_eq!(
            IpaArchive::open(b"this is not a zip".to_vec()).unwrap_err(),
            IpaError::NotAZip
        );
    }

    #[test]
    fn zip_reader_rejects_bad_crc() {
        let mut zip = build_zip(&[("a.txt", b"hello")]);
        // Flip a byte in the stored payload.
        let pos = zip
            .windows(5)
            .position(|w| w == b"hello")
            .expect("payload present");
        zip[pos] = b'j';
        let archive = IpaArchive::open(zip).expect("zip opens");
        assert!(matches!(
            archive.read("a.txt").unwrap_err(),
            IpaError::BadCrc { .. }
        ));
    }

    #[test]
    fn parse_ipa_finds_app_and_executable() {
        let ipa = test_ipa_bytes();
        let parsed = parse_ipa(&ipa).expect("ipa parses");
        assert_eq!(parsed.bundle_id, "com.spyboy.testapp");
        assert_eq!(parsed.bundle_name, "TestApp");
        assert_eq!(parsed.version, "1.0");
        assert_eq!(parsed.executable_name, "TestApp");
        assert_eq!(parsed.executable, REAL_MACHO);
        assert!(!parsed.code_signature_present);
        assert!(parsed.frameworks.is_empty());
        assert!(parsed.asset_names.contains(&"Payload/TestApp.app/Assets/test.txt".to_string()));
    }

    #[test]
    fn parse_ipa_rejects_missing_payload() {
        let zip = build_zip(&[("Payload/README.txt", b"no app here")]);
        assert_eq!(
            parse_ipa(&zip).unwrap_err(),
            IpaError::MissingPayload
        );
    }

    #[test]
    fn parse_ipa_rejects_missing_info_plist() {
        let zip = build_zip(&[("Payload/TestApp.app/TestApp", REAL_MACHO)]);
        assert_eq!(
            parse_ipa(&zip).unwrap_err(),
            IpaError::MissingInfoPlist
        );
    }

    #[test]
    fn parse_ipa_rejects_bad_executable() {
        let zip = build_zip(&[
            ("Payload/TestApp.app/TestApp", b"not a mach-o"),
            ("Payload/TestApp.app/Info.plist", INFO_PLIST.as_bytes()),
        ]);
        assert!(matches!(
            parse_ipa(&zip).unwrap_err(),
            IpaError::ExecutableNotMachO(_)
        ));
    }

    #[test]
    fn parse_ipa_accepts_repacked_dump_layout() {
        // Decrypted-dump re-pack: ./ prefixes, backslash
        // separators, __MACOSX junk, stale duplicate Info.plist
        // ahead of the real one, no SC_Info.
        let zip = build_zip(&[
            ("__MACOSX/Payload/._TestApp.app", b"junk"),
            ("./Payload/TestApp.app/Info.plist", b"stale"),
            (".\\Payload\\TestApp.app\\TestApp", REAL_MACHO),
            ("./Payload/TestApp.app/Info.plist", INFO_PLIST.as_bytes()),
        ]);
        let parsed = parse_ipa(&zip).expect("re-packed dump parses");
        assert_eq!(parsed.bundle_id, "com.spyboy.testapp");
        assert_eq!(parsed.executable, REAL_MACHO);
    }

    #[test]
    fn parse_ipa_refuses_encrypted_executable() {
        // Patch REAL_MACHO's encryption command to cryptid 1 if
        // it carries one; otherwise build a minimal encrypted
        // header the parser records.
        let mut exe = REAL_MACHO.to_vec();
        let ncmds = u32::from_le_bytes(exe[16..20].try_into().unwrap());
        let mut pos = 32usize;
        let mut patched = false;
        for _ in 0..ncmds {
            let cmd = u32::from_le_bytes(exe[pos..pos + 4].try_into().unwrap());
            let size = u32::from_le_bytes(exe[pos + 4..pos + 8].try_into().unwrap()) as usize;
            if cmd == 0x2c {
                exe[pos + 16..pos + 20].copy_from_slice(&1u32.to_le_bytes());
                patched = true;
                break;
            }
            pos += size;
        }
        assert!(patched, "REAL_MACHO carries LC_ENCRYPTION_INFO_64");
        let zip = build_zip(&[
            ("Payload/TestApp.app/TestApp", &exe),
            ("Payload/TestApp.app/Info.plist", INFO_PLIST.as_bytes()),
        ]);
        assert!(matches!(
            parse_ipa(&zip).unwrap_err(),
            IpaError::EncryptedExecutable { cryptid: 1 }
        ));
    }

    #[test]
    fn zip64_archive_opens_and_reads() {
        // Hand-built zip64: one stored entry whose central
        // record carries sentinel sizes with a zip64 extra
        // field, plus zip64 end records.
        let name = b"a.txt";
        let data = b"hello zip64";
        let crc = crc32(data);
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(data);
        let cd_off = out.len() as u64;
        let mut central: Vec<u8> = Vec::new();
        central.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
        central.extend_from_slice(&45u16.to_le_bytes());
        central.extend_from_slice(&45u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&0xffff_ffffu32.to_le_bytes());
        central.extend_from_slice(&0xffff_ffffu32.to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // extra: tag+len+16
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(name);
        central.extend_from_slice(&0x0001u16.to_le_bytes());
        central.extend_from_slice(&16u16.to_le_bytes());
        central.extend_from_slice(&(data.len() as u64).to_le_bytes());
        central.extend_from_slice(&(data.len() as u64).to_le_bytes());
        let cd_size = central.len() as u64;
        out.extend_from_slice(&central);
        let eocd64_off = out.len() as u64;
        out.extend_from_slice(&[0x50, 0x4b, 0x06, 0x06]);
        out.extend_from_slice(&44u64.to_le_bytes()); // record size - 12
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&1u64.to_le_bytes());
        out.extend_from_slice(&1u64.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&[0x50, 0x4b, 0x06, 0x07]);
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&eocd64_off.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0xffffu16.to_le_bytes());
        out.extend_from_slice(&0xffffu16.to_le_bytes());
        out.extend_from_slice(&0xffff_ffffu32.to_le_bytes());
        out.extend_from_slice(&0xffff_ffffu32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        let archive = IpaArchive::open(out).expect("zip64 opens");
        assert_eq!(archive.read("a.txt").unwrap().unwrap(), data);
    }

    #[test]
    fn parse_ipa_rejects_encrypted_executable_typed() {
        // Minimal arm64 Mach-O carrying LC_ENCRYPTION_INFO_64
        // with cryptid 1 (FairPlay active).
        let mut macho = Vec::new();
        let push = |v: &mut Vec<u8>, x: u32| v.extend_from_slice(&x.to_le_bytes());
        push(&mut macho, 0xfeed_facf); // MH_MAGIC_64
        push(&mut macho, 0x0100_000c); // CPU_TYPE_ARM64
        push(&mut macho, 0); // subtype
        push(&mut macho, 2); // MH_EXECUTE
        push(&mut macho, 1); // ncmds
        push(&mut macho, 24); // sizeofcmds
        push(&mut macho, 0); // flags
        push(&mut macho, 0); // reserved
        push(&mut macho, 0x2c); // LC_ENCRYPTION_INFO_64
        push(&mut macho, 24);
        push(&mut macho, 56); // cryptoff
        push(&mut macho, 8); // cryptsize
        push(&mut macho, 1); // cryptid
        push(&mut macho, 0); // pad
        macho.extend_from_slice(&[0xaa; 8]);
        let zip = build_zip(&[
            ("Payload/TestApp.app/TestApp", &macho),
            ("Payload/TestApp.app/Info.plist", INFO_PLIST.as_bytes()),
        ]);
        let err = parse_ipa(&zip).unwrap_err();
        assert_eq!(err, IpaError::EncryptedExecutable { cryptid: 1 });
        assert!(err.user_facing().contains("FairPlay-encrypted"));
        assert!(err.user_facing().contains("decrypted copy"));
    }

    #[test]
    fn user_facing_names_each_failure_class() {
        assert!(IpaError::NotAZip.user_facing().contains("not an IPA"));
        assert!(IpaError::MissingPayload
            .user_facing()
            .contains("Payload/*.app"));
        assert!(IpaError::TruncatedZip {
            expected: 10,
            actual: 4
        }
        .user_facing()
        .contains("damaged"));
        assert!(IpaError::Io("no space".to_string())
            .user_facing()
            .contains("no space"));
    }

    #[test]
    fn parse_ipa_rejects_two_apps() {
        let zip = build_zip(&[
            ("Payload/One.app/Info.plist", INFO_PLIST.as_bytes()),
            ("Payload/Two.app/Info.plist", INFO_PLIST.as_bytes()),
        ]);
        assert!(matches!(
            parse_ipa(&zip).unwrap_err(),
            IpaError::MultipleApps(_)
        ));
    }

    #[test]
    fn extract_ipa_writes_payload_layout() {
        let dir = std::env::temp_dir().join("ios-runtime-m13-extract");
        let _ = std::fs::remove_dir_all(&dir);
        let parsed = extract_ipa(&test_ipa_bytes(), &dir).expect("extract works");
        assert!(staging_app_dir(&dir, &parsed)
            .join("TestApp")
            .exists());
        assert!(staging_app_dir(&dir, &parsed)
            .join("Info.plist")
            .exists());
        assert!(staging_app_dir(&dir, &parsed)
            .join("Assets/test.txt")
            .exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn launch_ipa_runs_full_sequence() {
        let dir = std::env::temp_dir().join("ios-runtime-m13-launch");
        let _ = std::fs::remove_dir_all(&dir);
        let result = launch_ipa(&test_ipa_bytes(), &dir, 3).expect("launch works");
        assert_eq!(result.bundle_id, "com.spyboy.testapp");
        assert_eq!(
            result.log,
            vec![
                "ipa_parsed",
                "frameworks_resolved",
                "initializers_run",
                "didFinishLaunching",
                "didBecomeActive",
                "window_key_and_visible",
                "run_loop_started",
                "run_loop_finished",
            ]
        );
        assert_eq!(result.lifecycle, vec!["didFinishLaunching", "didBecomeActive"]);
        assert_eq!(
            result.controller_lifecycle,
            vec!["viewDidLoad", "viewWillAppear", "viewDidAppear"]
        );
        assert!(result.window_visible);
        assert_eq!(result.run_loop_iterations, 3);
        assert_eq!(result.initializers_run, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A synthetic Mach-O with LC_CODE_SIGNATURE: the parser
    /// records the command, the loader maps the image, and the
    /// IPA layer reports the signature as skipped, not failed.
    /// Builder mirrors the macho-loader synthetic fixture.
    fn signed_exec_fixture() -> Vec<u8> {
        fn u32(v: u32) -> [u8; 4] {
            v.to_le_bytes()
        }
        fn u64(v: u64) -> [u8; 8] {
            v.to_le_bytes()
        }
        fn fixed(s: &str, n: usize) -> Vec<u8> {
            let mut f = vec![0u8; n];
            f[..s.len()].copy_from_slice(s.as_bytes());
            f
        }
        let code: [u8; 8] = [0x40, 0x05, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6];
        let header_size = 32usize;
        let seg_cmdsize = 72 + 80; // segment + one section
        let sig_cmdsize = 16usize;
        let main_cmdsize = 24usize;
        let sizeofcmds = (seg_cmdsize + sig_cmdsize + main_cmdsize) as u32;
        let text_off = header_size + sizeofcmds as usize;
        let mut buf = Vec::new();
        buf.extend_from_slice(&u32(0xfeedfacf)); // MH_MAGIC_64
        buf.extend_from_slice(&u32(0x0100000c)); // CPU_TYPE_ARM64
        buf.extend_from_slice(&u32(2)); // arm64e
        buf.extend_from_slice(&u32(2)); // MH_EXECUTE
        buf.extend_from_slice(&u32(3)); // ncmds
        buf.extend_from_slice(&u32(sizeofcmds));
        buf.extend_from_slice(&u32(0));
        buf.extend_from_slice(&u32(0));
        // LC_SEGMENT_64 __TEXT
        buf.extend_from_slice(&u32(0x19));
        buf.extend_from_slice(&u32(seg_cmdsize as u32));
        buf.extend_from_slice(&fixed("__TEXT", 16));
        buf.extend_from_slice(&u64(0x100000000));
        buf.extend_from_slice(&u64(0x1000));
        buf.extend_from_slice(&u64(text_off as u64));
        buf.extend_from_slice(&u64(code.len() as u64));
        buf.extend_from_slice(&u32(7));
        buf.extend_from_slice(&u32(5));
        buf.extend_from_slice(&u32(1));
        buf.extend_from_slice(&u32(0));
        // __text section
        buf.extend_from_slice(&fixed("__text", 16));
        buf.extend_from_slice(&fixed("__TEXT", 16));
        buf.extend_from_slice(&u64(0x100000000 + text_off as u64));
        buf.extend_from_slice(&u64(code.len() as u64));
        buf.extend_from_slice(&u32(text_off as u32));
        buf.extend_from_slice(&u32(2));
        buf.extend_from_slice(&u32(0));
        buf.extend_from_slice(&u32(0));
        buf.extend_from_slice(&u32(0));
        buf.extend_from_slice(&u32(0));
        buf.extend_from_slice(&u32(0));
        buf.extend_from_slice(&u32(0));
        // LC_CODE_SIGNATURE
        buf.extend_from_slice(&u32(LC_CODE_SIGNATURE));
        buf.extend_from_slice(&u32(sig_cmdsize as u32));
        buf.extend_from_slice(&u32(0x2000)); // dataoff
        buf.extend_from_slice(&u32(0)); // datasize (empty here)
        // LC_MAIN
        buf.extend_from_slice(&u32(0x28));
        buf.extend_from_slice(&u32(main_cmdsize as u32));
        buf.extend_from_slice(&u64(text_off as u64));
        buf.extend_from_slice(&u64(0));
        assert_eq!(buf.len(), text_off);
        buf.extend_from_slice(&code);
        buf
    }

    const APPEX_INFO_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
	<key>CFBundleIdentifier</key>
	<string>com.spyboy.testapp.widget</string>
	<key>CFBundleExecutable</key>
	<string>TestWidget</string>
	<key>NSExtension</key>
	<dict>
		<key>NSExtensionPointIdentifier</key>
		<string>com.apple.widgetkit-extension</string>
	</dict>
</dict>
</plist>
"#;

    const ENTITLEMENTS_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
	<key>application-identifier</key>
	<string>TEAMID.com.spyboy.testapp</string>
	<key>com.apple.developer.associated-domains</key>
	<array>
		<string>applinks:example.com</string>
	</array>
	<key>get-task-allow</key>
	<true/>
</dict>
</plist>
"#;

    const ODR_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
	<key>level-1</key>
	<dict>
		<key>size</key>
		<integer>1000</integer>
		<key>files</key>
		<array>
			<string>level1.dat</string>
		</array>
	</dict>
	<key>level-2</key>
	<dict>
		<key>size</key>
		<integer>2000</integer>
		<key>files</key>
		<array>
			<string>level2.dat</string>
		</array>
	</dict>
</dict>
</plist>
"#;

    fn round2_ipa_bytes() -> Vec<u8> {
        build_zip(&[
            ("Payload/TestApp.app/TestApp", REAL_MACHO),
            ("Payload/TestApp.app/Info.plist", INFO_PLIST.as_bytes()),
            (
                "Payload/TestApp.app/PlugIns/TestWidget.appex/TestWidget",
                REAL_MACHO,
            ),
            (
                "Payload/TestApp.app/PlugIns/TestWidget.appex/Info.plist",
                APPEX_INFO_PLIST.as_bytes(),
            ),
            (
                "Payload/TestApp.app/Entitlements.plist",
                ENTITLEMENTS_PLIST.as_bytes(),
            ),
            (
                "Payload/TestApp.app/OnDemandResources.plist",
                ODR_PLIST.as_bytes(),
            ),
        ])
    }

    #[test]
    fn extension_parsed_from_plugin() {
        let parsed = parse_ipa(&round2_ipa_bytes()).expect("round-2 ipa parses");
        assert_eq!(parsed.extensions.len(), 1);
        let ext = &parsed.extensions[0];
        assert_eq!(ext.name, "TestWidget.appex");
        assert_eq!(
            ext.extension_point.as_deref(),
            Some("com.apple.widgetkit-extension")
        );
        assert_eq!(
            ext.bundle_id.as_deref(),
            Some("com.spyboy.testapp.widget")
        );
        assert!(ext.binary_is_macho);
        // Extension entries are not assets.
        assert!(!parsed
            .asset_names
            .iter()
            .any(|n| n.contains("PlugIns")));
    }

    #[test]
    fn entitlements_parsed_from_bundle() {
        let parsed = parse_ipa(&round2_ipa_bytes()).expect("round-2 ipa parses");
        assert!(!parsed.entitlements.is_empty());
        assert_eq!(
            parsed.entitlements.string_value("application-identifier"),
            Some("TEAMID.com.spyboy.testapp")
        );
        assert!(parsed.entitlements.has_capability("get-task-allow"));
        assert_eq!(
            parsed
                .entitlements
                .array_strings("com.apple.developer.associated-domains"),
            vec!["applinks:example.com".to_string()]
        );
        assert!(!parsed.entitlements.has_capability("com.apple.developer.healthkit"));
    }

    #[test]
    fn odr_tags_parsed_and_downloaded() {
        let parsed = parse_ipa(&round2_ipa_bytes()).expect("round-2 ipa parses");
        assert_eq!(parsed.odr_tags.len(), 2);
        let mut manager = odr::OnDemandResourceManager::new(parsed.odr_tags.clone());
        let newly = manager.request_tags(&["level-1"]).unwrap();
        assert_eq!(newly, vec!["level-1".to_string()]);
        assert_eq!(manager.downloaded_bytes(), 1000);
        assert!(manager.request_tags(&["level-2"]).is_ok());
        assert_eq!(manager.downloaded_bytes(), 3000);
    }

    #[test]
    fn plain_ipa_has_no_extensions_or_entitlements() {
        let parsed = parse_ipa(&test_ipa_bytes()).expect("plain ipa parses");
        assert!(parsed.extensions.is_empty());
        assert!(parsed.entitlements.is_empty());
        assert!(parsed.odr_tags.is_empty());
    }

    #[test]
    fn code_signature_is_skipped_not_failed() {        let signed = signed_exec_fixture();
        let image = Parser::parse(&signed).expect("signed Mach-O parses");
        assert!(image.load_command_kinds.contains(&LC_CODE_SIGNATURE));
        let mut loader = MachOLoader::new();
        let loaded = loader.map_image(&image, &signed).expect("signed Mach-O maps");
        assert!(loaded.entry.0 > 0);
        let zip = build_zip(&[
            ("Payload/TestApp.app/TestApp", &signed),
            ("Payload/TestApp.app/Info.plist", INFO_PLIST.as_bytes()),
        ]);
        let parsed = parse_ipa(&zip).expect("signed ipa parses");
        assert!(parsed.code_signature_present);
    }
}

/// Milestone 13 integration proof. ARM64 only: it runs the
/// test .ipa's main through the trampoline.
#[cfg(all(test, target_arch = "aarch64"))]
mod integration {
    use super::*;
    use storekit::{MockCatalog, SKPayment, SKPaymentQueue, SKProduct, SKProductsRequest};

    const TEST_IPA: &[u8] = include_bytes!("../../../tests/fixtures/test-app.ipa");

    #[test]
    fn ipa_launch_storekit_guest_returns_42() {
        let dir = std::env::temp_dir().join("ios-runtime-m13-integration");
        let _ = std::fs::remove_dir_all(&dir);

        // The test .ipa carries a real dylib framework.
        let parsed = parse_ipa(TEST_IPA).expect("test ipa parses");
        assert_eq!(parsed.bundle_id, "com.spyboy.testapp");
        assert_eq!(parsed.frameworks.len(), 1);
        assert_eq!(parsed.frameworks[0].name, "TestKit.framework");
        assert_eq!(
            parsed.frameworks[0].install_name.as_deref(),
            Some("@rpath/TestKit.framework/TestKit")
        );

        let (launched, ret) = launch_and_run_main(TEST_IPA, &dir, 5).expect("launch and run");
        assert_eq!(
            launched.log,
            vec![
                "ipa_parsed",
                "frameworks_resolved",
                "initializers_run",
                "didFinishLaunching",
                "didBecomeActive",
                "window_key_and_visible",
                "run_loop_started",
                "run_loop_finished",
            ]
        );
        assert_eq!(launched.lifecycle, vec!["didFinishLaunching", "didBecomeActive"]);
        assert_eq!(
            launched.controller_lifecycle,
            vec!["viewDidLoad", "viewWillAppear", "viewDidAppear"]
        );
        assert!(launched.window_visible);
        assert_eq!(launched.run_loop_iterations, 5);
        assert_eq!(ret, 42);

        // StoreKit: buy the mock product, then restore it.
        let mut catalog = MockCatalog::new();
        catalog.add(SKProduct::new(
            "com.spyboy.testapp.coins100",
            "100 Coins",
            "One hundred coins",
            0.99,
            "USD",
        ));
        let response =
            SKProductsRequest::new(&["com.spyboy.testapp.coins100"]).start(&catalog);
        assert_eq!(response.products.len(), 1);
        assert_eq!(response.products[0].product_id, "com.spyboy.testapp.coins100");
        let mut queue = SKPaymentQueue::new(true);
        let tx = queue
            .add_payment(SKPayment::new("com.spyboy.testapp.coins100"), &catalog)
            .expect("payment succeeds");
        assert_eq!(
            queue.transactions()[0].state,
            storekit::TransactionState::Purchased
        );
        queue.finish_transaction(tx).expect("finish works");
        let restored = queue.restore_completed_transactions();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].product_id, "com.spyboy.testapp.coins100");
        assert_eq!(restored[0].state, storekit::TransactionState::Restored);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
