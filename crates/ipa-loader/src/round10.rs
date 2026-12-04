//! IPA loader round 10: privacy-manifest required-reason
//! validation and embedded-framework version
//! compatibility.
//!
//! Round 4 reads the usage-description strings an app
//! declares in its `Info.plist`. This round reads the
//! other privacy declaration surface, the
//! `PrivacyInfo.xcprivacy` manifest: the
//! `NSPrivacyAccessedAPITypes` entries that name a
//! required-reason API category and the approved reason
//! codes for using it. `parse_privacy_manifest10` audits
//! the manifest's shape and its reason codes (each
//! category's approved list is the one Apple publishes
//! for required-reason APIs), and
//! `validate_required_reasons10` checks a manifest
//! against the categories an app actually uses,
//! collecting every missing declaration, every
//! declaration without an approved reason, and every
//! invalid reason instead of stopping at the first.
//!
//! The framework half answers the deployment question
//! round 3's discovery sets up: an embedded framework
//! whose minimum OS is newer than the app's deployment
//! target breaks the app on the oldest OS the app claims
//! to support. `check_framework_compatibility10` flags
//! each such framework (and, when a runtime OS is
//! supplied, each framework the runtime itself cannot
//! load), computes the effective minimum OS the bundle
//! really needs, and orders frameworks by version —
//! short version first, then build version compared
//! numerically component by component — so "newest" is
//! a defined answer, not a string sort.

use crate::round3::{minimum_os, EmbeddedFramework};
use crate::{IpaArchive, IpaError};
use app_environment::plist::{parse_plist_dict, PlistValue};
use std::cmp::Ordering;
use std::fmt;

// ---------------------------------------------------------------------
// Privacy manifest: accessed-API categories and reasons
// ---------------------------------------------------------------------

/// The privacy manifest file name inside a bundle.
pub const PRIVACY_MANIFEST_NAME10: &str = "PrivacyInfo.xcprivacy";
/// Manifest key holding the accessed-API declarations.
pub const NS_PRIVACY_ACCESSED_API_TYPES10: &str = "NSPrivacyAccessedAPITypes";
/// Per-entry key naming the accessed-API category.
pub const NS_PRIVACY_ACCESSED_API_TYPE10: &str = "NSPrivacyAccessedAPIType";
/// Per-entry key holding the reason codes.
pub const NS_PRIVACY_ACCESSED_API_TYPE_REASONS10: &str = "NSPrivacyAccessedAPITypeReasons";
/// Manifest key holding the tracking flag.
pub const NS_PRIVACY_TRACKING10: &str = "NSPrivacyTracking";
/// Manifest key holding the tracking domains.
pub const NS_PRIVACY_TRACKING_DOMAINS10: &str = "NSPrivacyTrackingDomains";
/// Manifest key holding the collected-data declarations.
pub const NS_PRIVACY_COLLECTED_DATA_TYPES10: &str = "NSPrivacyCollectedDataTypes";

/// A required-reason API category: an API family whose
/// use must be declared in the privacy manifest with at
/// least one approved reason code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccessedApiCategory10 {
    /// File timestamp APIs.
    FileTimestamp,
    /// System boot time APIs.
    SystemBootTime,
    /// Disk space APIs.
    DiskSpace,
    /// Active keyboards APIs.
    ActiveKeyboards,
    /// User defaults APIs.
    UserDefaults,
}

const FILE_TIMESTAMP_REASONS10: &[&str] = &["C617.1", "0A2A.1", "3B52.1", "DDA9.1"];
const SYSTEM_BOOT_TIME_REASONS10: &[&str] = &["35F9.1", "8FFB.1", "3D61.1"];
const DISK_SPACE_REASONS10: &[&str] = &["85F4.1", "E174.1", "7D9E.1", "B728.1"];
const ACTIVE_KEYBOARDS_REASONS10: &[&str] = &["3EC4.1", "54BD.1"];
const USER_DEFAULTS_REASONS10: &[&str] = &["CA92.1", "1C8F.1", "C56D.1", "AC6B.1"];

impl AccessedApiCategory10 {
    pub fn all10() -> [AccessedApiCategory10; 5] {
        [
            Self::FileTimestamp,
            Self::SystemBootTime,
            Self::DiskSpace,
            Self::ActiveKeyboards,
            Self::UserDefaults,
        ]
    }

    /// The manifest spelling, e.g.
    /// `NSPrivacyAccessedAPICategoryFileTimestamp`.
    pub fn name10(&self) -> &'static str {
        match self {
            Self::FileTimestamp => "NSPrivacyAccessedAPICategoryFileTimestamp",
            Self::SystemBootTime => "NSPrivacyAccessedAPICategorySystemBootTime",
            Self::DiskSpace => "NSPrivacyAccessedAPICategoryDiskSpace",
            Self::ActiveKeyboards => "NSPrivacyAccessedAPICategoryActiveKeyboards",
            Self::UserDefaults => "NSPrivacyAccessedAPICategoryUserDefaults",
        }
    }

    /// The category suffix without the manifest prefix,
    /// e.g. `FileTimestamp`.
    pub fn short_name10(&self) -> &'static str {
        match self {
            Self::FileTimestamp => "FileTimestamp",
            Self::SystemBootTime => "SystemBootTime",
            Self::DiskSpace => "DiskSpace",
            Self::ActiveKeyboards => "ActiveKeyboards",
            Self::UserDefaults => "UserDefaults",
        }
    }

    /// Parse a manifest category string. Exact and
    /// case-sensitive, as the manifest format is.
    pub fn parse10(raw: &str) -> Option<Self> {
        Self::all10().into_iter().find(|c| c.name10() == raw)
    }

    /// The reason codes approved for this category.
    pub fn approved_reasons10(&self) -> &'static [&'static str] {
        match self {
            Self::FileTimestamp => FILE_TIMESTAMP_REASONS10,
            Self::SystemBootTime => SYSTEM_BOOT_TIME_REASONS10,
            Self::DiskSpace => DISK_SPACE_REASONS10,
            Self::ActiveKeyboards => ACTIVE_KEYBOARDS_REASONS10,
            Self::UserDefaults => USER_DEFAULTS_REASONS10,
        }
    }

    pub fn approves10(&self, reason: &str) -> bool {
        self.approved_reasons10().contains(&reason)
    }
}

impl fmt::Display for AccessedApiCategory10 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.name10())
    }
}

/// The reason codes approved for `category`.
pub fn approved_reasons10(category: AccessedApiCategory10) -> &'static [&'static str] {
    category.approved_reasons10()
}

/// True when `reason` is an approved reason code for
/// `category`.
pub fn reason_is_approved10(category: AccessedApiCategory10, reason: &str) -> bool {
    category.approves10(reason)
}

/// The shape of a reason code: four uppercase hex
/// characters, a dot, then a revision number
/// (`C617.1`). A well-formed code can still be
/// unapproved for a category; a malformed code is
/// invalid everywhere.
pub fn reason_code_is_well_formed10(reason: &str) -> bool {
    let bytes = reason.as_bytes();
    if bytes.len() < 6 {
        return false;
    }
    if !bytes[..4]
        .iter()
        .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(b))
    {
        return false;
    }
    if bytes[4] != b'.' {
        return false;
    }
    let revision = &bytes[5..];
    !revision.is_empty() && revision.iter().all(|b| b.is_ascii_digit())
}

/// One `NSPrivacyAccessedAPITypes` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessedApiDeclaration10 {
    pub index: usize,
    /// The category string as written.
    pub category_raw: String,
    /// The parsed category, when the string names one.
    pub category: Option<AccessedApiCategory10>,
    pub reasons: Vec<String>,
}

impl AccessedApiDeclaration10 {
    /// Reasons that are approved for the parsed category.
    pub fn approved_reasons_present10(&self) -> Vec<&str> {
        match self.category {
            Some(category) => self
                .reasons
                .iter()
                .map(|r| r.as_str())
                .filter(|r| category.approves10(r))
                .collect(),
            None => Vec::new(),
        }
    }

    /// True when the declaration carries at least one
    /// approved reason for its category.
    pub fn has_approved_reason10(&self) -> bool {
        !self.approved_reasons_present10().is_empty()
    }

    /// Reasons that do not satisfy the declaration:
    /// malformed codes, and well-formed codes not
    /// approved for the category. For an unknown
    /// category every reason is listed (none can be
    /// approved for a category nobody named).
    pub fn invalid_reasons10(&self) -> Vec<&str> {
        self.reasons
            .iter()
            .map(|r| r.as_str())
            .filter(|r| match self.category {
                Some(category) => !category.approves10(r),
                None => true,
            })
            .collect()
    }
}

/// One problem found in a privacy manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrivacyManifestIssue10 {
    /// A top-level key the manifest format does not
    /// define.
    UnknownManifestKey { key: String },
    /// `NSPrivacyTracking` is not a bool.
    TrackingNotBool,
    /// `NSPrivacyTrackingDomains` is not an array.
    TrackingDomainsNotArray,
    /// A tracking-domain entry is not a string; skipped.
    TrackingDomainNotString { index: usize },
    /// A tracking-domain entry is empty.
    EmptyTrackingDomain { index: usize },
    /// A tracking domain repeats; kept once.
    DuplicateTrackingDomain { domain: String },
    /// Tracking is declared but no tracking domains are.
    TrackingWithoutDomains,
    /// `NSPrivacyCollectedDataTypes` is not an array.
    CollectedDataTypesNotArray,
    /// A collected-data entry is not a dict; skipped.
    CollectedDataEntryNotDict { index: usize },
    /// A collected-data entry without a
    /// `NSPrivacyCollectedDataType` string.
    MissingCollectedDataType { index: usize },
    /// `NSPrivacyAccessedAPITypes` is not an array.
    AccessedApiTypesNotArray,
    /// An accessed-API entry is not a dict; skipped.
    AccessedApiEntryNotDict { index: usize },
    /// A key in an accessed-API entry the format does
    /// not define.
    UnknownAccessedApiKey { index: usize, key: String },
    /// An accessed-API entry without
    /// `NSPrivacyAccessedAPIType`.
    MissingCategory { index: usize },
    /// `NSPrivacyAccessedAPIType` is not a string.
    CategoryNotString { index: usize },
    /// The category string names no required-reason
    /// category.
    UnknownCategory { index: usize, raw: String },
    /// The same category is declared twice.
    DuplicateCategory {
        first_index: usize,
        second_index: usize,
        category: AccessedApiCategory10,
    },
    /// An accessed-API entry without
    /// `NSPrivacyAccessedAPITypeReasons`.
    MissingReasons { index: usize, category_raw: String },
    /// `NSPrivacyAccessedAPITypeReasons` is not an
    /// array.
    ReasonsNotArray { index: usize, category_raw: String },
    /// A reason entry is not a string; skipped.
    ReasonNotString { index: usize, reason_index: usize },
    /// The reasons array is present but empty.
    EmptyReasons { index: usize, category_raw: String },
    /// A reason repeats inside one entry; kept once in
    /// the declaration's reason list.
    DuplicateReason { index: usize, reason: String },
    /// A reason code that is not four hex characters, a
    /// dot, and a revision.
    MalformedReasonCode { index: usize, reason: String },
    /// A well-formed reason code not approved for the
    /// entry's category.
    UnapprovedReasonCode {
        index: usize,
        category: AccessedApiCategory10,
        reason: String,
    },
}

/// The outcome of auditing one privacy manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivacyManifestReport10 {
    pub tracking: Option<bool>,
    pub tracking_domains: Vec<String>,
    /// `NSPrivacyCollectedDataType` names, in order.
    pub collected_data_types: Vec<String>,
    pub declarations: Vec<AccessedApiDeclaration10>,
    pub issues: Vec<PrivacyManifestIssue10>,
}

impl PrivacyManifestReport10 {
    pub fn is_clean10(&self) -> bool {
        self.issues.is_empty()
    }

    /// The first declaration of `category`, when present.
    pub fn declaration10(
        &self,
        category: AccessedApiCategory10,
    ) -> Option<&AccessedApiDeclaration10> {
        self.declarations
            .iter()
            .find(|d| d.category == Some(category))
    }

    /// Categories declared with a parseable category
    /// string, deduplicated, in declaration order.
    pub fn declared_categories10(&self) -> Vec<AccessedApiCategory10> {
        let mut out: Vec<AccessedApiCategory10> = Vec::new();
        for declaration in &self.declarations {
            if let Some(category) = declaration.category {
                if !out.contains(&category) {
                    out.push(category);
                }
            }
        }
        out
    }

    /// Declared categories carrying no approved reason.
    pub fn categories_missing_reasons10(&self) -> Vec<AccessedApiCategory10> {
        self.declared_categories10()
            .into_iter()
            .filter(|category| {
                !self
                    .declarations
                    .iter()
                    .filter(|d| d.category == Some(*category))
                    .any(|d| d.has_approved_reason10())
            })
            .collect()
    }

    /// Every invalid reason in the manifest as
    /// `(category_raw, reason)` pairs, in declaration
    /// order.
    pub fn invalid_reasons10(&self) -> Vec<(&str, &str)> {
        let mut out = Vec::new();
        for declaration in &self.declarations {
            for reason in declaration.invalid_reasons10() {
                out.push((declaration.category_raw.as_str(), reason));
            }
        }
        out
    }
}

const KNOWN_MANIFEST_KEYS10: &[&str] = &[
    NS_PRIVACY_TRACKING10,
    NS_PRIVACY_TRACKING_DOMAINS10,
    NS_PRIVACY_COLLECTED_DATA_TYPES10,
    NS_PRIVACY_ACCESSED_API_TYPES10,
];

fn dict_value10<'a>(dict: &'a [(String, PlistValue)], key: &str) -> Option<&'a PlistValue> {
    dict.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// Audit a privacy manifest given as a parsed plist
/// dict. Shape defects and reason-code defects are
/// collected as issues; declarations that parse are
/// kept whole so one bad entry does not hide the rest.
pub fn parse_privacy_manifest_dict10(
    dict: &[(String, PlistValue)],
) -> PrivacyManifestReport10 {
    let mut issues = Vec::new();
    for (key, _) in dict {
        if !KNOWN_MANIFEST_KEYS10.contains(&key.as_str()) {
            issues.push(PrivacyManifestIssue10::UnknownManifestKey { key: key.clone() });
        }
    }

    let tracking = match dict_value10(dict, NS_PRIVACY_TRACKING10) {
        None => None,
        Some(PlistValue::Bool(b)) => Some(*b),
        Some(_) => {
            issues.push(PrivacyManifestIssue10::TrackingNotBool);
            None
        }
    };

    let mut tracking_domains: Vec<String> = Vec::new();
    match dict_value10(dict, NS_PRIVACY_TRACKING_DOMAINS10) {
        None => {}
        Some(PlistValue::Array(items)) => {
            for (index, item) in items.iter().enumerate() {
                match item.as_str() {
                    None => issues.push(PrivacyManifestIssue10::TrackingDomainNotString {
                        index,
                    }),
                    Some(domain) if domain.trim().is_empty() => {
                        issues.push(PrivacyManifestIssue10::EmptyTrackingDomain { index })
                    }
                    Some(domain) => {
                        if tracking_domains.iter().any(|d| d == domain) {
                            issues.push(PrivacyManifestIssue10::DuplicateTrackingDomain {
                                domain: domain.to_string(),
                            });
                        } else {
                            tracking_domains.push(domain.to_string());
                        }
                    }
                }
            }
        }
        Some(_) => issues.push(PrivacyManifestIssue10::TrackingDomainsNotArray),
    }
    if tracking == Some(true) && tracking_domains.is_empty() {
        issues.push(PrivacyManifestIssue10::TrackingWithoutDomains);
    }

    let mut collected_data_types: Vec<String> = Vec::new();
    match dict_value10(dict, NS_PRIVACY_COLLECTED_DATA_TYPES10) {
        None => {}
        Some(PlistValue::Array(items)) => {
            for (index, item) in items.iter().enumerate() {
                let PlistValue::Dict(_) = item else {
                    issues.push(PrivacyManifestIssue10::CollectedDataEntryNotDict { index });
                    continue;
                };
                match item.dict_get("NSPrivacyCollectedDataType").and_then(|v| v.as_str()) {
                    Some(name) => collected_data_types.push(name.to_string()),
                    None => {
                        issues.push(PrivacyManifestIssue10::MissingCollectedDataType { index })
                    }
                }
            }
        }
        Some(_) => issues.push(PrivacyManifestIssue10::CollectedDataTypesNotArray),
    }

    let mut declarations: Vec<AccessedApiDeclaration10> = Vec::new();
    match dict_value10(dict, NS_PRIVACY_ACCESSED_API_TYPES10) {
        None => {}
        Some(PlistValue::Array(items)) => {
            for (index, item) in items.iter().enumerate() {
                let PlistValue::Dict(fields) = item else {
                    issues.push(PrivacyManifestIssue10::AccessedApiEntryNotDict { index });
                    continue;
                };
                for (key, _) in fields {
                    if key != NS_PRIVACY_ACCESSED_API_TYPE10
                        && key != NS_PRIVACY_ACCESSED_API_TYPE_REASONS10
                    {
                        issues.push(PrivacyManifestIssue10::UnknownAccessedApiKey {
                            index,
                            key: key.clone(),
                        });
                    }
                }
                let category_raw = match item.dict_get(NS_PRIVACY_ACCESSED_API_TYPE10) {
                    None => {
                        issues.push(PrivacyManifestIssue10::MissingCategory { index });
                        continue;
                    }
                    Some(PlistValue::String(s)) => s.clone(),
                    Some(_) => {
                        issues.push(PrivacyManifestIssue10::CategoryNotString { index });
                        continue;
                    }
                };
                let category = AccessedApiCategory10::parse10(&category_raw);
                if category.is_none() {
                    issues.push(PrivacyManifestIssue10::UnknownCategory {
                        index,
                        raw: category_raw.clone(),
                    });
                }
                let mut reasons: Vec<String> = Vec::new();
                match item.dict_get(NS_PRIVACY_ACCESSED_API_TYPE_REASONS10) {
                    None => issues.push(PrivacyManifestIssue10::MissingReasons {
                        index,
                        category_raw: category_raw.clone(),
                    }),
                    Some(PlistValue::Array(reason_items)) => {
                        if reason_items.is_empty() {
                            issues.push(PrivacyManifestIssue10::EmptyReasons {
                                index,
                                category_raw: category_raw.clone(),
                            });
                        }
                        for (reason_index, reason_item) in reason_items.iter().enumerate() {
                            match reason_item.as_str() {
                                None => issues.push(PrivacyManifestIssue10::ReasonNotString {
                                    index,
                                    reason_index,
                                }),
                                Some(reason) => {
                                    if reasons.iter().any(|r| r == reason) {
                                        issues.push(PrivacyManifestIssue10::DuplicateReason {
                                            index,
                                            reason: reason.to_string(),
                                        });
                                    } else {
                                        reasons.push(reason.to_string());
                                    }
                                }
                            }
                        }
                    }
                    Some(_) => issues.push(PrivacyManifestIssue10::ReasonsNotArray {
                        index,
                        category_raw: category_raw.clone(),
                    }),
                }
                for reason in &reasons {
                    if !reason_code_is_well_formed10(reason) {
                        issues.push(PrivacyManifestIssue10::MalformedReasonCode {
                            index,
                            reason: reason.clone(),
                        });
                    } else if let Some(parsed) = category {
                        if !parsed.approves10(reason) {
                            issues.push(PrivacyManifestIssue10::UnapprovedReasonCode {
                                index,
                                category: parsed,
                                reason: reason.clone(),
                            });
                        }
                    }
                }
                declarations.push(AccessedApiDeclaration10 {
                    index,
                    category_raw,
                    category,
                    reasons,
                });
            }
        }
        Some(_) => issues.push(PrivacyManifestIssue10::AccessedApiTypesNotArray),
    }
    for i in 0..declarations.len() {
        for j in (i + 1)..declarations.len() {
            if let (Some(a), Some(b)) = (declarations[i].category, declarations[j].category) {
                if a == b {
                    issues.push(PrivacyManifestIssue10::DuplicateCategory {
                        first_index: declarations[i].index,
                        second_index: declarations[j].index,
                        category: a,
                    });
                }
            }
        }
    }

    PrivacyManifestReport10 {
        tracking,
        tracking_domains,
        collected_data_types,
        declarations,
        issues,
    }
}

/// Parse and audit `PrivacyInfo.xcprivacy` text.
pub fn parse_privacy_manifest10(text: &str) -> Result<PrivacyManifestReport10, IpaError> {
    let dict = parse_plist_dict(text).map_err(|e| IpaError::InvalidPlist(e.to_string()))?;
    Ok(parse_privacy_manifest_dict10(&dict))
}

/// Read and audit the app bundle's `PrivacyInfo.xcprivacy`;
/// `None` when the bundle carries none.
pub fn read_privacy_manifest10(
    archive: &IpaArchive,
    app_dir: &str,
) -> Result<Option<PrivacyManifestReport10>, IpaError> {
    let prefix = if app_dir.ends_with('/') {
        app_dir.to_string()
    } else {
        format!("{app_dir}/")
    };
    match archive.read(&format!("{prefix}{PRIVACY_MANIFEST_NAME10}"))? {
        Some(bytes) => Ok(Some(parse_privacy_manifest10(
            &String::from_utf8_lossy(&bytes),
        )?)),
        None => Ok(None),
    }
}

/// Read the privacy manifest of every embedded framework
/// that carries one, as `(framework bundle name,
/// report)` pairs in framework-name order. Flat and
/// `Versions/` layouts are both searched, with
/// `Resources/` as a fallback location.
pub fn read_framework_privacy_manifests10(
    archive: &IpaArchive,
    app_dir: &str,
) -> Result<Vec<(String, PrivacyManifestReport10)>, IpaError> {
    let prefix = if app_dir.ends_with('/') {
        app_dir.to_string()
    } else {
        format!("{app_dir}/")
    };
    let mut framework_dirs: Vec<String> = Vec::new();
    for name in archive.names() {
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        let Some(fw_rest) = rest.strip_prefix("Frameworks/") else {
            continue;
        };
        let Some((fw_dir, _)) = fw_rest.split_once('/') else {
            continue;
        };
        if fw_dir.ends_with(".framework") && !framework_dirs.iter().any(|d| d == fw_dir) {
            framework_dirs.push(fw_dir.to_string());
        }
    }
    framework_dirs.sort();
    let mut out = Vec::new();
    for fw_dir in framework_dirs {
        let base = format!("{prefix}Frameworks/{fw_dir}/");
        for candidate in [
            format!("{base}{PRIVACY_MANIFEST_NAME10}"),
            format!("{base}Versions/A/{PRIVACY_MANIFEST_NAME10}"),
            format!("{base}Versions/Current/{PRIVACY_MANIFEST_NAME10}"),
            format!("{base}Resources/{PRIVACY_MANIFEST_NAME10}"),
            format!("{base}Versions/A/Resources/{PRIVACY_MANIFEST_NAME10}"),
            format!("{base}Versions/Current/Resources/{PRIVACY_MANIFEST_NAME10}"),
        ] {
            if let Some(bytes) = archive.read(&candidate)? {
                let report = parse_privacy_manifest10(&String::from_utf8_lossy(&bytes))?;
                out.push((fw_dir.clone(), report));
                break;
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------
// Required-reason validation against actual use
// ---------------------------------------------------------------------

/// One way a manifest fails the categories an app uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequiredReasonIssue10 {
    /// A used category with no declaration at all.
    MissingDeclaration { category: AccessedApiCategory10 },
    /// A used category declared without any approved
    /// reason.
    DeclaredWithoutApprovedReason { category: AccessedApiCategory10 },
    /// An invalid reason on a used category's
    /// declaration.
    InvalidReasonForUsedCategory {
        category: AccessedApiCategory10,
        reason: String,
    },
    /// A declared category the app does not use.
    /// Recorded, but it does not by itself make the
    /// manifest unsatisfied.
    UnusedDeclaration { category: AccessedApiCategory10 },
    /// A used-category name that names no category
    /// (from the by-name entry point).
    UnknownUsedCategory { raw: String },
}

/// The outcome of checking a manifest against the
/// categories an app uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequiredReasonReport10 {
    /// Used categories, deduplicated, in caller order.
    pub used: Vec<AccessedApiCategory10>,
    /// Used-category names that named no category.
    pub used_unknown: Vec<String>,
    /// Used categories declared with an approved reason.
    pub satisfied: Vec<AccessedApiCategory10>,
    /// Used categories with no declaration.
    pub missing_declarations: Vec<AccessedApiCategory10>,
    /// Used categories declared without an approved
    /// reason.
    pub missing_reasons: Vec<AccessedApiCategory10>,
    /// Invalid reasons on used categories, as
    /// `(category, reason)` pairs.
    pub invalid_reasons: Vec<(AccessedApiCategory10, String)>,
    /// Declared categories the app does not use.
    pub unused_declarations: Vec<AccessedApiCategory10>,
    pub issues: Vec<RequiredReasonIssue10>,
}

impl RequiredReasonReport10 {
    /// True when every used category is declared with
    /// an approved reason and no used declaration
    /// carries an invalid reason. Unused declarations
    /// do not affect satisfaction.
    pub fn is_satisfied10(&self) -> bool {
        self.missing_declarations.is_empty()
            && self.missing_reasons.is_empty()
            && self.invalid_reasons.is_empty()
            && self.used_unknown.is_empty()
    }

    pub fn is_clean10(&self) -> bool {
        self.issues.is_empty()
    }
}

fn validate_required_reasons_inner10(
    manifest: &PrivacyManifestReport10,
    used: Vec<AccessedApiCategory10>,
    used_unknown: Vec<String>,
) -> RequiredReasonReport10 {
    let mut issues = Vec::new();
    for raw in &used_unknown {
        issues.push(RequiredReasonIssue10::UnknownUsedCategory { raw: raw.clone() });
    }
    let mut satisfied = Vec::new();
    let mut missing_declarations = Vec::new();
    let mut missing_reasons = Vec::new();
    let mut invalid_reasons: Vec<(AccessedApiCategory10, String)> = Vec::new();
    for category in &used {
        let declarations: Vec<&AccessedApiDeclaration10> = manifest
            .declarations
            .iter()
            .filter(|d| d.category == Some(*category))
            .collect();
        if declarations.is_empty() {
            missing_declarations.push(*category);
            issues.push(RequiredReasonIssue10::MissingDeclaration {
                category: *category,
            });
            continue;
        }
        for declaration in &declarations {
            for reason in declaration.invalid_reasons10() {
                invalid_reasons.push((*category, reason.to_string()));
                issues.push(RequiredReasonIssue10::InvalidReasonForUsedCategory {
                    category: *category,
                    reason: reason.to_string(),
                });
            }
        }
        if declarations.iter().any(|d| d.has_approved_reason10()) {
            satisfied.push(*category);
        } else {
            missing_reasons.push(*category);
            issues.push(RequiredReasonIssue10::DeclaredWithoutApprovedReason {
                category: *category,
            });
        }
    }
    let mut unused_declarations = Vec::new();
    for category in manifest.declared_categories10() {
        if !used.contains(&category) {
            unused_declarations.push(category);
            issues.push(RequiredReasonIssue10::UnusedDeclaration { category });
        }
    }
    RequiredReasonReport10 {
        used,
        used_unknown,
        satisfied,
        missing_declarations,
        missing_reasons,
        invalid_reasons,
        unused_declarations,
        issues,
    }
}

/// Check `manifest` against the required-reason
/// categories an app uses. Every gap is collected:
/// used categories with no declaration, used categories
/// declared without an approved reason, and invalid
/// reasons on used declarations.
pub fn validate_required_reasons10(
    manifest: &PrivacyManifestReport10,
    used: &[AccessedApiCategory10],
) -> RequiredReasonReport10 {
    let mut deduped: Vec<AccessedApiCategory10> = Vec::new();
    for category in used {
        if !deduped.contains(category) {
            deduped.push(*category);
        }
    }
    validate_required_reasons_inner10(manifest, deduped, Vec::new())
}

/// `validate_required_reasons10` by manifest category
/// name; names that name no category are collected as
/// unknown instead of being silently dropped.
pub fn validate_required_reasons_for_names10(
    manifest: &PrivacyManifestReport10,
    used_names: &[&str],
) -> RequiredReasonReport10 {
    let mut used: Vec<AccessedApiCategory10> = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    for name in used_names {
        match AccessedApiCategory10::parse10(name) {
            Some(category) => {
                if !used.contains(&category) {
                    used.push(category);
                }
            }
            None => {
                if !unknown.iter().any(|u| u == name) {
                    unknown.push((*name).to_string());
                }
            }
        }
    }
    validate_required_reasons_inner10(manifest, used, unknown)
}

// ---------------------------------------------------------------------
// Versions and framework compatibility
// ---------------------------------------------------------------------

/// A dotted OS / marketing version: major, minor,
/// patch. Ordering is lexicographic by component, the
/// order deployment-target comparisons use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version10 {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version10 {
    pub fn new10(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Parse `15`, `15.0`, or `15.0.1`. Missing
    /// components are zero; empty components, extra
    /// components, whitespace, and non-numeric text are
    /// errors.
    pub fn parse10(text: &str) -> Result<Self, IpaError> {
        let malformed = || IpaError::InvalidPlist(format!("malformed version: {text}"));
        if text.is_empty() || text.trim() != text {
            return Err(malformed());
        }
        let mut parts = [0u32; 3];
        let mut count = 0usize;
        for piece in text.split('.') {
            if count >= 3 || piece.is_empty() || !piece.bytes().all(|b| b.is_ascii_digit()) {
                return Err(malformed());
            }
            parts[count] = piece.parse::<u32>().map_err(|_| malformed())?;
            count += 1;
        }
        if count == 0 {
            return Err(malformed());
        }
        Ok(Self::new10(parts[0], parts[1], parts[2]))
    }

    pub fn from_tuple10(tuple: (u32, u32, u32)) -> Self {
        Self::new10(tuple.0, tuple.1, tuple.2)
    }

    pub fn to_tuple10(&self) -> (u32, u32, u32) {
        (self.major, self.minor, self.patch)
    }

    pub fn is_zero10(&self) -> bool {
        *self == Self::new10(0, 0, 0)
    }

    /// True when this version is at least `required`.
    pub fn at_least10(&self, required: Version10) -> bool {
        *self >= required
    }

    /// The higher of the two versions.
    pub fn max10(self, other: Version10) -> Version10 {
        self.max(other)
    }
}

impl fmt::Display for Version10 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Parse a dotted version into a `Version10`.
pub fn parse_version10(text: &str) -> Result<Version10, IpaError> {
    Version10::parse10(text)
}

/// A build version (`CFBundleVersion`): dotted numeric
/// components of any count up to eight, compared
/// numerically component by component with missing
/// components read as zero, so `1.10` outranks `1.9`
/// and `45` equals `45.0`. Equality follows the
/// ordering, so trailing zero components do not make
/// two spellings of one build unequal.
#[derive(Debug, Clone)]
pub struct BuildVersion10 {
    pub components: Vec<u32>,
}

impl BuildVersion10 {
    pub fn parse10(text: &str) -> Result<Self, IpaError> {
        let malformed = || IpaError::InvalidPlist(format!("malformed build version: {text}"));
        if text.is_empty() || text.trim() != text {
            return Err(malformed());
        }
        let mut components = Vec::new();
        for piece in text.split('.') {
            if components.len() >= 8
                || piece.is_empty()
                || !piece.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(malformed());
            }
            components.push(piece.parse::<u32>().map_err(|_| malformed())?);
        }
        if components.is_empty() {
            return Err(malformed());
        }
        Ok(Self { components })
    }

    fn component10(&self, index: usize) -> u32 {
        self.components.get(index).copied().unwrap_or(0)
    }
}

impl Ord for BuildVersion10 {
    fn cmp(&self, other: &Self) -> Ordering {
        let len = self.components.len().max(other.components.len());
        for index in 0..len {
            match self.component10(index).cmp(&other.component10(index)) {
                Ordering::Equal => continue,
                order => return order,
            }
        }
        Ordering::Equal
    }
}

impl PartialOrd for BuildVersion10 {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for BuildVersion10 {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for BuildVersion10 {}

impl fmt::Display for BuildVersion10 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts: Vec<String> = self.components.iter().map(|c| c.to_string()).collect();
        write!(f, "{}", parts.join("."))
    }
}

/// Parse a build version string.
pub fn parse_build_version10(text: &str) -> Result<BuildVersion10, IpaError> {
    BuildVersion10::parse10(text)
}

/// One embedded framework as the compatibility checker
/// sees it: a name, an effective minimum OS, and the
/// raw marketing and build version strings (parsed by
/// the checker, so malformed strings surface as issues
/// instead of being dropped upstream).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameworkVersionInput10 {
    pub name: String,
    pub minimum_os: Option<(u32, u32, u32)>,
    pub version: Option<String>,
    pub build: Option<String>,
}

impl FrameworkVersionInput10 {
    pub fn new10(
        name: &str,
        minimum_os: Option<(u32, u32, u32)>,
        version: Option<&str>,
        build: Option<&str>,
    ) -> Self {
        Self {
            name: name.to_string(),
            minimum_os,
            version: version.map(|v| v.to_string()),
            build: build.map(|b| b.to_string()),
        }
    }

    /// Lift a discovered embedded framework (round 3)
    /// into a checker input.
    pub fn from_embedded10(framework: &EmbeddedFramework) -> Self {
        Self {
            name: framework.name.clone(),
            minimum_os: framework.minimum_os,
            version: framework.version.clone(),
            build: framework.build.clone(),
        }
    }
}

/// One problem found while checking framework
/// compatibility.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameworkCompatIssue10 {
    /// The app plist carries no deployment target; the
    /// check ran against 0.0.0, so no framework can
    /// exceed it. Only the plist-driven entry point
    /// raises this.
    MissingAppDeploymentTarget,
    /// An input with an empty (or all-whitespace) name.
    EmptyFrameworkName { index: usize },
    /// The same framework name appears again.
    DuplicateFramework { name: String, count: usize },
    /// A framework with no known minimum OS: its
    /// compatibility cannot be shown.
    MissingFrameworkMinOs { name: String },
    /// The framework's minimum OS is newer than the
    /// app's deployment target: the app cannot launch
    /// on the oldest OS it claims to support.
    FrameworkMinOsExceedsAppTarget {
        name: String,
        framework_min_os: Version10,
        app_target: Version10,
    },
    /// The framework's minimum OS is newer than the
    /// runtime OS: the runtime cannot load it at all.
    FrameworkMinOsExceedsRuntime {
        name: String,
        framework_min_os: Version10,
        runtime_os: Version10,
    },
    /// No marketing version string.
    MissingFrameworkVersion { name: String },
    /// A marketing version string that does not parse.
    MalformedFrameworkVersion { name: String, raw: String },
    /// A build version string that does not parse.
    MalformedBuildVersion { name: String, raw: String },
}

/// One framework after checking: parsed versions and
/// the two compatibility verdicts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameworkCompatEntry10 {
    pub name: String,
    pub minimum_os: Option<Version10>,
    pub version: Option<Version10>,
    pub build: Option<BuildVersion10>,
    /// The framework loads on the app's deployment
    /// target. Unknown minimum OS reads as compatible
    /// here and is flagged separately as an issue: the
    /// entry cannot be shown incompatible.
    pub compatible_with_app_target: bool,
    /// The framework loads on the runtime OS; `None`
    /// when no runtime OS was supplied.
    pub compatible_with_runtime: Option<bool>,
}

impl FrameworkCompatEntry10 {
    /// True when the framework is known to load in both
    /// checks that ran.
    pub fn is_compatible10(&self) -> bool {
        self.compatible_with_app_target && self.compatible_with_runtime.unwrap_or(true)
    }
}

/// Order two checked frameworks by version: marketing
/// version first (a missing version sorts before any
/// present one), then build version, then name, so
/// the order is total and deterministic.
pub fn compare_framework_versions10(
    a: &FrameworkCompatEntry10,
    b: &FrameworkCompatEntry10,
) -> Ordering {
    a.version
        .cmp(&b.version)
        .then_with(|| a.build.cmp(&b.build))
        .then_with(|| a.name.cmp(&b.name))
}

/// The outcome of a framework compatibility check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameworkCompatReport10 {
    pub app_target: Version10,
    pub runtime_os: Option<Version10>,
    pub entries: Vec<FrameworkCompatEntry10>,
    /// The OS floor the bundle really needs: the app
    /// target raised by every framework minimum OS.
    pub effective_minimum_os: Version10,
    pub issues: Vec<FrameworkCompatIssue10>,
}

impl FrameworkCompatReport10 {
    pub fn is_clean10(&self) -> bool {
        self.issues.is_empty()
    }

    /// True when no framework is known to exceed the
    /// app target or the runtime. Missing or malformed
    /// metadata does not by itself break compatibility;
    /// it is reported in `issues`.
    pub fn is_compatible10(&self) -> bool {
        !self.issues.iter().any(|i| {
            matches!(
                i,
                FrameworkCompatIssue10::FrameworkMinOsExceedsAppTarget { .. }
                    | FrameworkCompatIssue10::FrameworkMinOsExceedsRuntime { .. }
            )
        })
    }

    pub fn entry10(&self, name: &str) -> Option<&FrameworkCompatEntry10> {
        self.entries.iter().find(|e| e.name == name)
    }

    /// Names of frameworks known not to load, in entry
    /// order.
    pub fn incompatible_frameworks10(&self) -> Vec<&str> {
        self.entries
            .iter()
            .filter(|e| !e.is_compatible10())
            .map(|e| e.name.as_str())
            .collect()
    }

    /// Entries ordered oldest-to-newest by
    /// `compare_framework_versions10`.
    pub fn frameworks_by_version10(&self) -> Vec<&FrameworkCompatEntry10> {
        let mut entries: Vec<&FrameworkCompatEntry10> = self.entries.iter().collect();
        entries.sort_by(|a, b| compare_framework_versions10(a, b));
        entries
    }

    /// The newest framework by version order, when any
    /// entry carries a parseable version.
    pub fn newest_framework10(&self) -> Option<&FrameworkCompatEntry10> {
        self.entries
            .iter()
            .filter(|e| e.version.is_some())
            .max_by(|a, b| compare_framework_versions10(a, b))
    }

    /// How far the frameworks raise the floor above the
    /// app target, in major/minor/patch terms of the
    /// effective floor: `None` when the floor is the
    /// app target itself.
    pub fn raised_floor10(&self) -> Option<Version10> {
        if self.effective_minimum_os > self.app_target {
            Some(self.effective_minimum_os)
        } else {
            None
        }
    }
}

/// Check embedded frameworks against the app's
/// deployment target and, when supplied, the runtime
/// OS. Every framework is judged and every problem
/// collected; the report's effective minimum OS is the
/// floor the whole bundle needs.
pub fn check_framework_compatibility10(
    app_target: Version10,
    runtime_os: Option<Version10>,
    inputs: &[FrameworkVersionInput10],
) -> FrameworkCompatReport10 {
    let mut issues = Vec::new();
    let mut entries: Vec<FrameworkCompatEntry10> = Vec::with_capacity(inputs.len());
    let mut effective = app_target;

    let mut name_counts: Vec<(&str, usize)> = Vec::new();
    for input in inputs {
        match name_counts.iter_mut().find(|(name, _)| *name == input.name) {
            Some((_, count)) => *count += 1,
            None => name_counts.push((input.name.as_str(), 1)),
        }
    }
    for (name, count) in &name_counts {
        if *count > 1 {
            issues.push(FrameworkCompatIssue10::DuplicateFramework {
                name: (*name).to_string(),
                count: *count,
            });
        }
    }

    for (index, input) in inputs.iter().enumerate() {
        if input.name.trim().is_empty() {
            issues.push(FrameworkCompatIssue10::EmptyFrameworkName { index });
        }
        let minimum_os = input.minimum_os.map(Version10::from_tuple10);
        match minimum_os {
            None => issues.push(FrameworkCompatIssue10::MissingFrameworkMinOs {
                name: input.name.clone(),
            }),
            Some(min_os) => {
                effective = effective.max10(min_os);
                if min_os > app_target {
                    issues.push(FrameworkCompatIssue10::FrameworkMinOsExceedsAppTarget {
                        name: input.name.clone(),
                        framework_min_os: min_os,
                        app_target,
                    });
                }
                if let Some(runtime) = runtime_os {
                    if min_os > runtime {
                        issues.push(FrameworkCompatIssue10::FrameworkMinOsExceedsRuntime {
                            name: input.name.clone(),
                            framework_min_os: min_os,
                            runtime_os: runtime,
                        });
                    }
                }
            }
        }
        let version = match &input.version {
            None => {
                issues.push(FrameworkCompatIssue10::MissingFrameworkVersion {
                    name: input.name.clone(),
                });
                None
            }
            Some(raw) => match Version10::parse10(raw) {
                Ok(parsed) => Some(parsed),
                Err(_) => {
                    issues.push(FrameworkCompatIssue10::MalformedFrameworkVersion {
                        name: input.name.clone(),
                        raw: raw.clone(),
                    });
                    None
                }
            },
        };
        let build = match &input.build {
            None => None,
            Some(raw) => match BuildVersion10::parse10(raw) {
                Ok(parsed) => Some(parsed),
                Err(_) => {
                    issues.push(FrameworkCompatIssue10::MalformedBuildVersion {
                        name: input.name.clone(),
                        raw: raw.clone(),
                    });
                    None
                }
            },
        };
        entries.push(FrameworkCompatEntry10 {
            name: input.name.clone(),
            minimum_os,
            version,
            build,
            compatible_with_app_target: minimum_os.map_or(true, |min| min <= app_target),
            compatible_with_runtime: runtime_os
                .map(|runtime| minimum_os.map_or(true, |min| min <= runtime)),
        });
    }

    FrameworkCompatReport10 {
        app_target,
        runtime_os,
        entries,
        effective_minimum_os: effective,
        issues,
    }
}

/// Check discovered embedded frameworks (round 3)
/// against an app target and optional runtime OS, both
/// as version tuples.
pub fn check_embedded_frameworks10(
    app_target: (u32, u32, u32),
    runtime_os: Option<(u32, u32, u32)>,
    frameworks: &[EmbeddedFramework],
) -> FrameworkCompatReport10 {
    let inputs: Vec<FrameworkVersionInput10> =
        frameworks.iter().map(FrameworkVersionInput10::from_embedded10).collect();
    check_framework_compatibility10(
        Version10::from_tuple10(app_target),
        runtime_os.map(Version10::from_tuple10),
        &inputs,
    )
}

/// Check discovered embedded frameworks against the app
/// plist's own deployment target (`MinimumOSVersion`,
/// falling back to `LSMinimumSystemVersion`). A plist
/// with no deployment target checks against 0.0.0 and
/// says so in the report's issues; a malformed target
/// is an error, matching round 3.
pub fn app_framework_compatibility10(
    info: &[(String, PlistValue)],
    runtime_os: Option<(u32, u32, u32)>,
    frameworks: &[EmbeddedFramework],
) -> Result<FrameworkCompatReport10, IpaError> {
    let target = minimum_os(info)?;
    let mut report = check_embedded_frameworks10(
        target.unwrap_or((0, 0, 0)),
        runtime_os,
        frameworks,
    );
    if target.is_none() {
        report
            .issues
            .insert(0, FrameworkCompatIssue10::MissingAppDeploymentTarget);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    // ------------------------- privacy fixtures -------------------------

    const VALID_MANIFEST10: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
	<key>NSPrivacyTracking</key>
	<true/>
	<key>NSPrivacyTrackingDomains</key>
	<array>
		<string>tracker.example.com</string>
	</array>
	<key>NSPrivacyCollectedDataTypes</key>
	<array>
		<dict>
			<key>NSPrivacyCollectedDataType</key>
			<string>NSPrivacyCollectedDataTypeEmailAddress</string>
			<key>NSPrivacyCollectedDataTypeLinked</key>
			<true/>
			<key>NSPrivacyCollectedDataTypeTracking</key>
			<false/>
			<key>NSPrivacyCollectedDataTypePurposes</key>
			<array>
				<string>NSPrivacyCollectedDataTypePurposeAppFunctionality</string>
			</array>
		</dict>
	</array>
	<key>NSPrivacyAccessedAPITypes</key>
	<array>
		<dict>
			<key>NSPrivacyAccessedAPIType</key>
			<string>NSPrivacyAccessedAPICategoryUserDefaults</string>
			<key>NSPrivacyAccessedAPITypeReasons</key>
			<array>
				<string>CA92.1</string>
			</array>
		</dict>
		<dict>
			<key>NSPrivacyAccessedAPIType</key>
			<string>NSPrivacyAccessedAPICategoryFileTimestamp</string>
			<key>NSPrivacyAccessedAPITypeReasons</key>
			<array>
				<string>C617.1</string>
				<string>3B52.1</string>
			</array>
		</dict>
	</array>
</dict>
</plist>
"#;

    fn manifest10(text: &str) -> PrivacyManifestReport10 {
        parse_privacy_manifest10(text).expect("manifest parses")
    }

    #[test]
    fn valid_manifest_parses_clean() {
        let report = manifest10(VALID_MANIFEST10);
        assert!(report.is_clean10(), "{:?}", report.issues);
        assert_eq!(report.tracking, Some(true));
        assert_eq!(report.tracking_domains, vec!["tracker.example.com"]);
        assert_eq!(
            report.collected_data_types,
            vec!["NSPrivacyCollectedDataTypeEmailAddress"]
        );
        assert_eq!(report.declarations.len(), 2);
        assert_eq!(
            report.declared_categories10(),
            vec![
                AccessedApiCategory10::UserDefaults,
                AccessedApiCategory10::FileTimestamp
            ]
        );
        let defaults = report
            .declaration10(AccessedApiCategory10::UserDefaults)
            .expect("declaration");
        assert!(defaults.has_approved_reason10());
        assert_eq!(defaults.approved_reasons_present10(), vec!["CA92.1"]);
        assert!(defaults.invalid_reasons10().is_empty());
        assert!(report.categories_missing_reasons10().is_empty());
        assert!(report.invalid_reasons10().is_empty());
        assert!(parse_privacy_manifest10("not a plist").is_err());
    }

    #[test]
    fn reason_codes_are_checked_per_category() {
        // Every approved code is well-formed, and no code
        // is approved for two categories.
        let mut seen: HashSet<&str> = HashSet::new();
        for category in AccessedApiCategory10::all10() {
            assert!(!category.approved_reasons10().is_empty());
            for code in category.approved_reasons10() {
                assert!(reason_code_is_well_formed10(code), "{code}");
                assert!(seen.insert(code), "code {code} approved twice");
                assert!(reason_is_approved10(category, code));
            }
            assert_eq!(
                AccessedApiCategory10::parse10(category.name10()),
                Some(category)
            );
        }
        assert!(reason_code_is_well_formed10("0A2A.1"));
        assert!(reason_code_is_well_formed10("ABCD.12"));
        assert!(!reason_code_is_well_formed10("ca92.1")); // lowercase
        assert!(!reason_code_is_well_formed10("CA92")); // no revision
        assert!(!reason_code_is_well_formed10("CA92.")); // empty revision
        assert!(!reason_code_is_well_formed10("CA9.1")); // short head
        assert!(!reason_code_is_well_formed10("CA92.1.2"));
        assert!(!reason_code_is_well_formed10(""));
        // A UserDefaults code is not a DiskSpace code.
        assert!(!reason_is_approved10(
            AccessedApiCategory10::DiskSpace,
            "CA92.1"
        ));
        assert_eq!(
            AccessedApiCategory10::parse10("NSPrivacyAccessedAPICategoryUserDefaults"),
            Some(AccessedApiCategory10::UserDefaults)
        );
        assert_eq!(AccessedApiCategory10::parse10("UserDefaults"), None);
    }

    #[test]
    fn manifest_reason_defects_are_collected() {
        let text = r#"<plist version="1.0">
<dict>
	<key>NSPrivacyAccessedAPITypes</key>
	<array>
		<dict>
			<key>NSPrivacyAccessedAPIType</key>
			<string>NSPrivacyAccessedAPICategoryDiskSpace</string>
			<key>NSPrivacyAccessedAPITypeReasons</key>
			<array>
				<string>CA92.1</string>
				<string>not-a-code</string>
				<string>CA92.1</string>
				<integer>7</integer>
			</array>
		</dict>
		<dict>
			<key>NSPrivacyAccessedAPIType</key>
			<string>NSPrivacyAccessedAPICategoryDiskSpace</string>
			<key>NSPrivacyAccessedAPITypeReasons</key>
			<array>
				<string>E174.1</string>
			</array>
		</dict>
		<dict>
			<key>NSPrivacyAccessedAPIType</key>
			<string>NSPrivacyAccessedAPICategorySystemBootTime</string>
		</dict>
		<dict>
			<key>NSPrivacyAccessedAPIType</key>
			<string>NSPrivacyAccessedAPICategoryMystery</string>
			<key>NSPrivacyAccessedAPITypeReasons</key>
			<array>
				<string>ABCD.1</string>
			</array>
			<key>NSPrivacyBogusKey</key>
			<string>x</string>
		</dict>
		<dict>
			<key>NSPrivacyAccessedAPITypeReasons</key>
			<array>
				<string>3EC4.1</string>
			</array>
		</dict>
		<string>not-a-dict</string>
	</array>
	<key>NSPrivacyBogusTop</key>
	<string>x</string>
</dict>
</plist>
"#;
        let report = manifest10(text);
        let has = |pred: &dyn Fn(&PrivacyManifestIssue10) -> bool| report.issues.iter().any(pred);
        // CA92.1 is well-formed but belongs to UserDefaults.
        assert!(has(&|i| matches!(
            i,
            PrivacyManifestIssue10::UnapprovedReasonCode { index: 0, category: AccessedApiCategory10::DiskSpace, reason } if reason == "CA92.1"
        )));
        assert!(has(&|i| matches!(
            i,
            PrivacyManifestIssue10::MalformedReasonCode { index: 0, reason } if reason == "not-a-code"
        )));
        assert!(has(&|i| matches!(
            i,
            PrivacyManifestIssue10::DuplicateReason { index: 0, reason } if reason == "CA92.1"
        )));
        assert!(has(&|i| matches!(
            i,
            PrivacyManifestIssue10::ReasonNotString { index: 0, reason_index: 3 }
        )));
        assert!(has(&|i| matches!(
            i,
            PrivacyManifestIssue10::DuplicateCategory { first_index: 0, second_index: 1, category: AccessedApiCategory10::DiskSpace }
        )));
        assert!(has(&|i| matches!(
            i,
            PrivacyManifestIssue10::MissingReasons { index: 2, .. }
        )));
        assert!(has(&|i| matches!(
            i,
            PrivacyManifestIssue10::UnknownCategory { index: 3, .. }
        )));
        assert!(has(&|i| matches!(
            i,
            PrivacyManifestIssue10::UnknownAccessedApiKey { index: 3, key } if key == "NSPrivacyBogusKey"
        )));
        assert!(has(&|i| matches!(
            i,
            PrivacyManifestIssue10::MissingCategory { index: 4 }
        )));
        assert!(has(&|i| matches!(
            i,
            PrivacyManifestIssue10::AccessedApiEntryNotDict { index: 5 }
        )));
        assert!(has(&|i| matches!(
            i,
            PrivacyManifestIssue10::UnknownManifestKey { key } if key == "NSPrivacyBogusTop"
        )));
        // The second DiskSpace declaration carries an
        // approved reason, so the category is not missing
        // reasons overall; SystemBootTime is.
        assert_eq!(
            report.categories_missing_reasons10(),
            vec![AccessedApiCategory10::SystemBootTime]
        );
        // Invalid reasons are collectable with their raw
        // category names.
        let invalid = report.invalid_reasons10();
        assert!(invalid.contains(&("NSPrivacyAccessedAPICategoryDiskSpace", "CA92.1")));
        assert!(invalid.contains(&("NSPrivacyAccessedAPICategoryMystery", "ABCD.1")));
    }

    #[test]
    fn manifest_shape_defects() {
        let text = r#"<plist version="1.0">
<dict>
	<key>NSPrivacyTracking</key>
	<string>yes</string>
	<key>NSPrivacyTrackingDomains</key>
	<array>
		<string>tracker.example.com</string>
		<string>tracker.example.com</string>
		<string></string>
		<integer>3</integer>
	</array>
	<key>NSPrivacyCollectedDataTypes</key>
	<string>nope</string>
	<key>NSPrivacyAccessedAPITypes</key>
	<dict>
		<key>NSPrivacyAccessedAPIType</key>
		<string>NSPrivacyAccessedAPICategoryUserDefaults</string>
	</dict>
</dict>
</plist>
"#;
        let report = manifest10(text);
        let has = |pred: &dyn Fn(&PrivacyManifestIssue10) -> bool| report.issues.iter().any(pred);
        assert!(has(&|i| matches!(i, PrivacyManifestIssue10::TrackingNotBool)));
        assert!(has(&|i| matches!(
            i,
            PrivacyManifestIssue10::DuplicateTrackingDomain { domain } if domain == "tracker.example.com"
        )));
        assert!(has(&|i| matches!(
            i,
            PrivacyManifestIssue10::EmptyTrackingDomain { index: 2 }
        )));
        assert!(has(&|i| matches!(
            i,
            PrivacyManifestIssue10::TrackingDomainNotString { index: 3 }
        )));
        assert!(has(&|i| matches!(
            i,
            PrivacyManifestIssue10::CollectedDataTypesNotArray
        )));
        assert!(has(&|i| matches!(
            i,
            PrivacyManifestIssue10::AccessedApiTypesNotArray
        )));
        assert_eq!(report.tracking_domains, vec!["tracker.example.com"]);
        assert!(report.declarations.is_empty());

        // Tracking declared with no domains at all.
        let report = manifest10(
            "<plist version=\"1.0\"><dict><key>NSPrivacyTracking</key><true/></dict></plist>",
        );
        assert!(report.issues.iter().any(|i| matches!(
            i,
            PrivacyManifestIssue10::TrackingWithoutDomains
        )));
        // An empty manifest is clean: no declarations,
        // no tracking claim.
        let report = manifest10("<plist version=\"1.0\"><dict></dict></plist>");
        assert!(report.is_clean10(), "{:?}", report.issues);
    }

    #[test]
    fn required_reasons_satisfied_and_missing() {
        let report = manifest10(VALID_MANIFEST10);
        let verdict = validate_required_reasons10(
            &report,
            &[
                AccessedApiCategory10::UserDefaults,
                AccessedApiCategory10::FileTimestamp,
                AccessedApiCategory10::UserDefaults,
            ],
        );
        assert!(verdict.is_satisfied10(), "{:?}", verdict.issues);
        assert!(verdict.is_clean10());
        assert_eq!(verdict.used.len(), 2, "used list is deduplicated");
        assert_eq!(verdict.satisfied.len(), 2);

        // DiskSpace is used but not declared; FileTimestamp
        // is declared but unused here.
        let verdict = validate_required_reasons10(
            &report,
            &[
                AccessedApiCategory10::UserDefaults,
                AccessedApiCategory10::DiskSpace,
            ],
        );
        assert!(!verdict.is_satisfied10());
        assert_eq!(
            verdict.missing_declarations,
            vec![AccessedApiCategory10::DiskSpace]
        );
        assert_eq!(
            verdict.unused_declarations,
            vec![AccessedApiCategory10::FileTimestamp]
        );
        assert!(verdict.issues.iter().any(|i| matches!(
            i,
            RequiredReasonIssue10::MissingDeclaration { category: AccessedApiCategory10::DiskSpace }
        )));
        assert!(verdict.issues.iter().any(|i| matches!(
            i,
            RequiredReasonIssue10::UnusedDeclaration { category: AccessedApiCategory10::FileTimestamp }
        )));

        // By name, with an unknown name collected.
        let verdict = validate_required_reasons_for_names10(
            &report,
            &[
                "NSPrivacyAccessedAPICategoryUserDefaults",
                "NSPrivacyAccessedAPICategoryNope",
            ],
        );
        assert!(!verdict.is_satisfied10());
        assert_eq!(verdict.used_unknown, vec!["NSPrivacyAccessedAPICategoryNope"]);
        assert_eq!(verdict.satisfied, vec![AccessedApiCategory10::UserDefaults]);
    }

    #[test]
    fn required_reasons_declared_without_approved_reason() {
        let text = r#"<plist version="1.0">
<dict>
	<key>NSPrivacyAccessedAPITypes</key>
	<array>
		<dict>
			<key>NSPrivacyAccessedAPIType</key>
			<string>NSPrivacyAccessedAPICategoryActiveKeyboards</string>
			<key>NSPrivacyAccessedAPITypeReasons</key>
			<array>
				<string>CA92.1</string>
			</array>
		</dict>
		<dict>
			<key>NSPrivacyAccessedAPIType</key>
			<string>NSPrivacyAccessedAPICategorySystemBootTime</string>
			<key>NSPrivacyAccessedAPITypeReasons</key>
			<array>
			</array>
		</dict>
	</array>
</dict>
</plist>
"#;
        let report = manifest10(text);
        let verdict = validate_required_reasons10(
            &report,
            &[
                AccessedApiCategory10::ActiveKeyboards,
                AccessedApiCategory10::SystemBootTime,
            ],
        );
        assert!(!verdict.is_satisfied10());
        assert_eq!(
            verdict.missing_reasons,
            vec![
                AccessedApiCategory10::ActiveKeyboards,
                AccessedApiCategory10::SystemBootTime
            ]
        );
        assert_eq!(
            verdict.invalid_reasons,
            vec![(AccessedApiCategory10::ActiveKeyboards, "CA92.1".to_string())]
        );
        assert!(verdict.issues.iter().any(|i| matches!(
            i,
            RequiredReasonIssue10::DeclaredWithoutApprovedReason { category: AccessedApiCategory10::ActiveKeyboards }
        )));
        assert!(verdict.issues.iter().any(|i| matches!(
            i,
            RequiredReasonIssue10::InvalidReasonForUsedCategory { category: AccessedApiCategory10::ActiveKeyboards, reason } if reason == "CA92.1"
        )));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            PrivacyManifestIssue10::EmptyReasons { index: 1, .. }
        )));
    }

    // ------------------------- archive fixtures -------------------------

    fn build_zip10(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let offset = out.len() as u32;
            let crc = crate::crc32(data);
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

    #[test]
    fn manifests_read_from_archive() {
        let zip = build_zip10(&[
            (
                "Payload/TestApp.app/PrivacyInfo.xcprivacy",
                VALID_MANIFEST10.as_bytes(),
            ),
            (
                "Payload/TestApp.app/Frameworks/Kit.framework/PrivacyInfo.xcprivacy",
                VALID_MANIFEST10.as_bytes(),
            ),
            (
                "Payload/TestApp.app/Frameworks/Deep.framework/Versions/A/Resources/PrivacyInfo.xcprivacy",
                VALID_MANIFEST10.as_bytes(),
            ),
            ("Payload/TestApp.app/Info.plist", b"<plist/>"),
        ]);
        let archive = IpaArchive::open(zip).expect("zip opens");
        let app = read_privacy_manifest10(&archive, "Payload/TestApp.app")
            .expect("read runs")
            .expect("manifest present");
        assert!(app.is_clean10(), "{:?}", app.issues);
        let frameworks =
            read_framework_privacy_manifests10(&archive, "Payload/TestApp.app/").expect("read runs");
        let names: Vec<&str> = frameworks.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, vec!["Deep.framework", "Kit.framework"]);

        let bare = IpaArchive::open(build_zip10(&[(
            "Payload/TestApp.app/Info.plist",
            b"<plist/>",
        )]))
        .expect("zip opens");
        assert!(read_privacy_manifest10(&bare, "Payload/TestApp.app")
            .expect("read runs")
            .is_none());
        assert!(read_framework_privacy_manifests10(&bare, "Payload/TestApp.app")
            .expect("read runs")
            .is_empty());
    }

    // ------------------------- versions -------------------------

    #[test]
    fn version_parsing_and_ordering() {
        assert_eq!(parse_version10("15").unwrap(), Version10::new10(15, 0, 0));
        assert_eq!(parse_version10("15.0").unwrap(), Version10::new10(15, 0, 0));
        assert_eq!(parse_version10("16.4.1").unwrap().to_tuple10(), (16, 4, 1));
        assert_eq!(Version10::new10(16, 4, 1).to_string(), "16.4.1");
        assert!(parse_version10("").is_err());
        assert!(parse_version10("16.x").is_err());
        assert!(parse_version10("16.4.1.2").is_err());
        assert!(parse_version10("16..1").is_err());
        assert!(parse_version10(" 16.0").is_err());
        assert!(parse_version10("16.0 ").is_err());
        assert!(parse_version10("-1.0").is_err());
        assert!(Version10::new10(16, 0, 0) > Version10::new10(15, 9, 9));
        assert!(Version10::new10(15, 1, 0) > Version10::new10(15, 0, 9));
        assert!(Version10::new10(15, 0, 0).at_least10(Version10::new10(15, 0, 0)));
        assert!(Version10::new10(0, 0, 0).is_zero10());
        assert_eq!(
            Version10::new10(15, 0, 0).max10(Version10::new10(16, 2, 0)),
            Version10::new10(16, 2, 0)
        );
    }

    #[test]
    fn build_version_ordering_is_numeric() {
        let a = parse_build_version10("1.9").unwrap();
        let b = parse_build_version10("1.10").unwrap();
        assert!(b > a, "numeric components, not string order");
        assert_eq!(
            parse_build_version10("45").unwrap(),
            parse_build_version10("45.0.0").unwrap()
        );
        assert!(parse_build_version10("45.1").unwrap() > parse_build_version10("45").unwrap());
        assert_eq!(parse_build_version10("2024.11.3").unwrap().to_string(), "2024.11.3");
        assert!(parse_build_version10("").is_err());
        assert!(parse_build_version10("1.a").is_err());
        assert!(parse_build_version10("1..2").is_err());
        assert!(parse_build_version10("1.2.3.4.5.6.7.8.9").is_err());
    }

    fn input10(
        name: &str,
        minimum_os: Option<(u32, u32, u32)>,
        version: Option<&str>,
        build: Option<&str>,
    ) -> FrameworkVersionInput10 {
        FrameworkVersionInput10::new10(name, minimum_os, version, build)
    }

    #[test]
    fn compatible_frameworks_are_clean() {
        let report = check_framework_compatibility10(
            Version10::new10(15, 0, 0),
            Some(Version10::new10(18, 0, 0)),
            &[
                input10("Kit.framework", Some((15, 0, 0)), Some("2.3"), Some("45")),
                input10("Deep.framework", Some((14, 0, 0)), Some("1.0.1"), Some("7")),
            ],
        );
        assert!(report.is_clean10(), "{:?}", report.issues);
        assert!(report.is_compatible10());
        assert_eq!(report.effective_minimum_os, Version10::new10(15, 0, 0));
        assert_eq!(report.raised_floor10(), None);
        assert!(report.incompatible_frameworks10().is_empty());
        assert_eq!(
            report.entry10("Kit.framework").map(|e| e.version),
            Some(Some(Version10::new10(2, 3, 0)))
        );
        assert_eq!(
            report
                .entry10("Kit.framework")
                .and_then(|e| e.compatible_with_runtime),
            Some(true)
        );
    }

    #[test]
    fn framework_above_app_target_raises_the_floor() {
        let report = check_framework_compatibility10(
            Version10::new10(15, 0, 0),
            Some(Version10::new10(18, 0, 0)),
            &[
                input10("Kit.framework", Some((15, 0, 0)), Some("2.3"), Some("45")),
                input10("New.framework", Some((16, 4, 0)), Some("3.0"), Some("1")),
                input10("Future.framework", Some((19, 0, 0)), Some("4.0"), Some("1")),
            ],
        );
        assert!(!report.is_compatible10());
        assert_eq!(report.effective_minimum_os, Version10::new10(19, 0, 0));
        assert_eq!(report.raised_floor10(), Some(Version10::new10(19, 0, 0)));
        assert_eq!(
            report.incompatible_frameworks10(),
            vec!["New.framework", "Future.framework"]
        );
        let has = |pred: &dyn Fn(&FrameworkCompatIssue10) -> bool| report.issues.iter().any(pred);
        assert!(has(&|i| matches!(
            i,
            FrameworkCompatIssue10::FrameworkMinOsExceedsAppTarget { name, framework_min_os, app_target }
                if name == "New.framework" && *framework_min_os == Version10::new10(16, 4, 0) && *app_target == Version10::new10(15, 0, 0)
        )));
        // Future.framework also exceeds the runtime;
        // New.framework does not.
        assert!(has(&|i| matches!(
            i,
            FrameworkCompatIssue10::FrameworkMinOsExceedsRuntime { name, .. } if name == "Future.framework"
        )));
        assert!(!has(&|i| matches!(
            i,
            FrameworkCompatIssue10::FrameworkMinOsExceedsRuntime { name, .. } if name == "New.framework"
        )));
        let future = report.entry10("Future.framework").expect("entry");
        assert!(!future.compatible_with_app_target);
        assert_eq!(future.compatible_with_runtime, Some(false));
        // Without a runtime, only the app-target gate runs.
        let report = check_framework_compatibility10(
            Version10::new10(15, 0, 0),
            None,
            &[input10("New.framework", Some((16, 0, 0)), Some("3.0"), None)],
        );
        assert_eq!(
            report.entry10("New.framework").and_then(|e| e.compatible_with_runtime),
            None
        );
        assert!(!report.issues.iter().any(|i| matches!(
            i,
            FrameworkCompatIssue10::FrameworkMinOsExceedsRuntime { .. }
        )));
    }

    #[test]
    fn framework_metadata_defects_are_collected() {
        let report = check_framework_compatibility10(
            Version10::new10(15, 0, 0),
            None,
            &[
                input10("Kit.framework", None, Some("2.x"), Some("build-1")),
                input10("Kit.framework", Some((15, 0, 0)), None, None),
                input10("  ", Some((15, 0, 0)), Some("1.0"), None),
            ],
        );
        let has = |pred: &dyn Fn(&FrameworkCompatIssue10) -> bool| report.issues.iter().any(pred);
        assert!(has(&|i| matches!(
            i,
            FrameworkCompatIssue10::DuplicateFramework { name, count: 2 } if name == "Kit.framework"
        )));
        assert!(has(&|i| matches!(
            i,
            FrameworkCompatIssue10::MissingFrameworkMinOs { name } if name == "Kit.framework"
        )));
        assert!(has(&|i| matches!(
            i,
            FrameworkCompatIssue10::MalformedFrameworkVersion { raw, .. } if raw == "2.x"
        )));
        assert!(has(&|i| matches!(
            i,
            FrameworkCompatIssue10::MalformedBuildVersion { raw, .. } if raw == "build-1"
        )));
        assert!(has(&|i| matches!(
            i,
            FrameworkCompatIssue10::MissingFrameworkVersion { .. }
        )));
        assert!(has(&|i| matches!(
            i,
            FrameworkCompatIssue10::EmptyFrameworkName { index: 2 }
        )));
        // Metadata defects alone do not break compatibility:
        // nothing is known to exceed the target.
        assert!(report.is_compatible10());
        assert!(!report.is_clean10());
        assert_eq!(report.effective_minimum_os, Version10::new10(15, 0, 0));
        // The malformed-version entry carries no version.
        assert_eq!(report.entries[0].version, None);
        assert_eq!(report.entries[0].build, None);
    }

    #[test]
    fn framework_version_ordering_picks_the_newest() {
        let report = check_framework_compatibility10(
            Version10::new10(15, 0, 0),
            None,
            &[
                input10("B.framework", Some((15, 0, 0)), Some("2.3"), Some("9")),
                input10("A.framework", Some((15, 0, 0)), Some("2.3"), Some("10")),
                input10("C.framework", Some((15, 0, 0)), Some("2.10"), Some("1")),
                input10("D.framework", Some((15, 0, 0)), None, None),
            ],
        );
        let ordered: Vec<&str> = report
            .frameworks_by_version10()
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        // Missing version first, then 2.3 build 9, 2.3
        // build 10 (numeric), then 2.10.
        assert_eq!(
            ordered,
            vec!["D.framework", "B.framework", "A.framework", "C.framework"]
        );
        assert_eq!(
            report.newest_framework10().map(|e| e.name.as_str()),
            Some("C.framework")
        );
        // Direct comparison: build breaks a version tie,
        // name breaks a build tie.
        let a = report.entry10("A.framework").expect("entry");
        let b = report.entry10("B.framework").expect("entry");
        assert_eq!(compare_framework_versions10(a, b), Ordering::Greater);
        assert_eq!(compare_framework_versions10(b, a), Ordering::Less);
        assert_eq!(compare_framework_versions10(a, a), Ordering::Equal);
    }

    #[test]
    fn embedded_and_plist_entry_points() {
        let frameworks = vec![
            EmbeddedFramework {
                name: "Kit.framework".to_string(),
                binary_path: "Payload/TestApp.app/Frameworks/Kit.framework/Kit".to_string(),
                bundle_id: Some("com.example.kit".to_string()),
                version: Some("2.3".to_string()),
                build: Some("45".to_string()),
                minimum_os: Some((16, 0, 0)),
                install_name: Some("@rpath/Kit.framework/Kit".to_string()),
                dependencies: Vec::new(),
                versioned_layout: false,
            },
            EmbeddedFramework {
                name: "Deep.framework".to_string(),
                binary_path: "Payload/TestApp.app/Frameworks/Deep.framework/Deep".to_string(),
                bundle_id: None,
                version: Some("1.0".to_string()),
                build: None,
                minimum_os: Some((14, 0, 0)),
                install_name: None,
                dependencies: Vec::new(),
                versioned_layout: true,
            },
        ];
        let report = check_embedded_frameworks10((15, 0, 0), Some((18, 0, 0)), &frameworks);
        assert!(!report.is_compatible10());
        assert_eq!(report.incompatible_frameworks10(), vec!["Kit.framework"]);
        assert_eq!(report.effective_minimum_os, Version10::new10(16, 0, 0));

        // The plist-driven entry point takes the target
        // from MinimumOSVersion.
        let info = parse_plist_dict(
            "<plist version=\"1.0\"><dict><key>MinimumOSVersion</key><string>16.0</string></dict></plist>",
        )
        .expect("plist parses");
        let report = app_framework_compatibility10(&info, None, &frameworks).expect("check runs");
        assert!(report.is_compatible10(), "{:?}", report.issues);
        assert_eq!(report.app_target, Version10::new10(16, 0, 0));

        // No target in the plist: checked against 0.0.0
        // and flagged, not silently assumed.
        let report = app_framework_compatibility10(&[], None, &frameworks).expect("check runs");
        assert_eq!(report.app_target, Version10::new10(0, 0, 0));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            FrameworkCompatIssue10::MissingAppDeploymentTarget
        )));
        assert_eq!(report.effective_minimum_os, Version10::new10(16, 0, 0));

        // A malformed plist target is an error.
        let bad = parse_plist_dict(
            "<plist version=\"1.0\"><dict><key>MinimumOSVersion</key><string>soon</string></dict></plist>",
        )
        .expect("plist parses");
        assert!(app_framework_compatibility10(&bad, None, &frameworks).is_err());
    }
}
