//! IPA loader round 15: thinning variant selection and
//! privacy-manifest validation.
//!
//! App thinning ships each device the slice built for
//! it. `select_thinning_variant15` scores the available
//! variants against the device: a variant must run on
//! the device's OS, match its CPU (an arm64e variant
//! never installs on plain arm64), carry its screen
//! scale, and support its GPU family. Among the
//! survivors the most specific variant wins (exact CPU
//! over universal, the highest minimum OS the device
//! still satisfies, an exact scale match), with the
//! smallest download breaking ties. Every dropped
//! variant is reported with its reason.
//!
//! Privacy manifests (`PrivacyInfo.xcprivacy`) declare
//! tracking, collected data types, and required-reason
//! API use. `validate_privacy_manifest15` collects
//! every defect: tracking without domains, malformed
//! or duplicated domains, unknown data types or
//! purposes, accessed-API categories without an
//! approved reason code, and categories the code uses
//! that the manifest never declares.
//! `validate_sdk_privacy15` checks third-party SDKs
//! against the list Apple requires to carry a signed
//! manifest.

/// CPU capability of a device or variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cpu15 {
    Arm64,
    Arm64e,
}

/// An OS version as (major, minor).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct OsVersion15(pub u32, pub u32);

/// The device a variant is selected for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceTraits15 {
    pub os: OsVersion15,
    pub cpu: Cpu15,
    /// Screen scale times 100 (300 = @3x).
    pub scale_x100: u32,
    pub gpu_family: String,
    pub is_ipad: bool,
}

/// One thinned variant of an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variant15 {
    pub id: String,
    pub min_os: OsVersion15,
    pub max_os: Option<OsVersion15>,
    /// `None` means the variant runs on either CPU.
    pub cpu: Option<Cpu15>,
    /// Scales carried, times 100. Empty means all.
    pub scales_x100: Vec<u32>,
    /// GPU families supported. Empty means all.
    pub gpu_families: Vec<String>,
    /// `None` means both idioms.
    pub ipad_only: Option<bool>,
    pub size_bytes: u64,
}

/// Why a variant was dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropReason15 {
    OsTooOld,
    OsTooNew,
    CpuMismatch,
    ScaleMissing,
    GpuUnsupported,
    IdiomMismatch,
}

/// The outcome of variant selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThinningSelection15 {
    pub variant_id: String,
    pub downloaded_bytes: u64,
    /// Bytes saved against the largest variant.
    pub saved_bytes: u64,
    pub dropped: Vec<(String, DropReason15)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThinningError15 {
    NoVariants,
    NoVariantFits { dropped: Vec<(String, DropReason15)> },
}

fn drop_reason15(v: &Variant15, d: &DeviceTraits15) -> Option<DropReason15> {
    if d.os < v.min_os {
        return Some(DropReason15::OsTooOld);
    }
    if let Some(max) = v.max_os {
        if d.os > max {
            return Some(DropReason15::OsTooNew);
        }
    }
    if let Some(cpu) = v.cpu {
        if cpu != d.cpu {
            return Some(DropReason15::CpuMismatch);
        }
    }
    if !v.scales_x100.is_empty() && !v.scales_x100.contains(&d.scale_x100) {
        return Some(DropReason15::ScaleMissing);
    }
    if !v.gpu_families.is_empty() && !v.gpu_families.iter().any(|g| g == &d.gpu_family) {
        return Some(DropReason15::GpuUnsupported);
    }
    if let Some(ipad_only) = v.ipad_only {
        if ipad_only != d.is_ipad {
            return Some(DropReason15::IdiomMismatch);
        }
    }
    None
}

/// Specificity score: exact CPU beats universal, an
/// exact scale set beats all-scales, a GPU restriction
/// that matches beats all-GPUs, an idiom-specific
/// variant beats a universal one, and a higher minimum
/// OS (closer to the device) beats a lower one.
fn specificity15(v: &Variant15, d: &DeviceTraits15) -> (u32, u32, u32, u32, OsVersion15) {
    (
        u32::from(v.cpu.is_some()),
        u32::from(!v.scales_x100.is_empty()),
        u32::from(!v.gpu_families.is_empty()),
        u32::from(v.ipad_only.is_some()),
        {
            let _ = d;
            v.min_os
        },
    )
}

/// Pick the thinned variant for a device.
pub fn select_thinning_variant15(
    variants: &[Variant15],
    device: &DeviceTraits15,
) -> Result<ThinningSelection15, ThinningError15> {
    if variants.is_empty() {
        return Err(ThinningError15::NoVariants);
    }
    let mut dropped = Vec::new();
    let mut fitting: Vec<&Variant15> = Vec::new();
    for v in variants {
        match drop_reason15(v, device) {
            Some(reason) => dropped.push((v.id.clone(), reason)),
            None => fitting.push(v),
        }
    }
    if fitting.is_empty() {
        return Err(ThinningError15::NoVariantFits { dropped });
    }
    fitting.sort_by(|a, b| {
        specificity15(b, device)
            .cmp(&specificity15(a, device))
            .then(a.size_bytes.cmp(&b.size_bytes))
            .then(a.id.cmp(&b.id))
    });
    let chosen = fitting[0];
    let largest = variants.iter().map(|v| v.size_bytes).max().unwrap_or(0);
    Ok(ThinningSelection15 {
        variant_id: chosen.id.clone(),
        downloaded_bytes: chosen.size_bytes,
        saved_bytes: largest.saturating_sub(chosen.size_bytes),
        dropped,
    })
}

/// One collected-data declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectedData15 {
    pub data_type: String,
    pub linked_to_user: bool,
    pub used_for_tracking: bool,
    pub purposes: Vec<String>,
}

/// One required-reason API declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiUse15 {
    pub category: String,
    pub reasons: Vec<String>,
}

/// A privacy manifest.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PrivacyManifest15 {
    pub tracking: bool,
    pub tracking_domains: Vec<String>,
    pub collected: Vec<CollectedData15>,
    pub accessed_apis: Vec<ApiUse15>,
}

/// A privacy-manifest defect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrivacyIssue15 {
    TrackingWithoutDomains,
    TrackingDomainMalformed { domain: String },
    TrackingDomainDuplicate { domain: String },
    TrackingWithoutCollectedData,
    CollectedDataForTrackingButTrackingOff { data_type: String },
    UnknownDataType { data_type: String },
    DuplicateDataType { data_type: String },
    NoPurposes { data_type: String },
    UnknownPurpose { data_type: String, purpose: String },
    UnknownApiCategory { category: String },
    NoReasonsDeclared { category: String },
    UnapprovedReason { category: String, reason: String },
    UsedCategoryNotDeclared { category: String },
    DeclaredCategoryUnused { category: String },
    SdkManifestMissing { sdk: String },
    SdkSignatureMissing { sdk: String },
}

/// Data types Apple accepts in a manifest.
pub const KNOWN_DATA_TYPES15: &[&str] = &[
    "Name",
    "EmailAddress",
    "PhoneNumber",
    "PhysicalAddress",
    "UserID",
    "DeviceID",
    "PreciseLocation",
    "CoarseLocation",
    "Health",
    "Fitness",
    "PhotosorVideos",
    "AudioData",
    "GameplayContent",
    "CustomerSupport",
    "OtherUserContent",
    "BrowsingHistory",
    "SearchHistory",
    "PurchaseHistory",
    "ProductInteraction",
    "AdvertisingData",
    "CrashData",
    "PerformanceData",
    "OtherDiagnosticData",
    "OtherDataTypes",
];

/// Purposes Apple accepts for collected data.
pub const KNOWN_PURPOSES15: &[&str] = &[
    "ThirdPartyAdvertising",
    "DeveloperAdvertising",
    "Analytics",
    "ProductPersonalization",
    "AppFunctionality",
    "OtherPurposes",
];

/// Required-reason API categories and their approved
/// reason codes.
pub fn approved_reasons15(category: &str) -> Option<&'static [&'static str]> {
    match category {
        "FileTimestamp" => Some(&["DDA9.1", "C617.1", "3B52.1", "0A2A.1"]),
        "SystemBootTime" => Some(&["35F9.1", "8FFB.1", "3D61.1"]),
        "DiskSpace" => Some(&["85F4.1", "E174.1", "7D9E.1", "B728.1"]),
        "ActiveKeyboard" => Some(&["54BD.1", "3EC4.1"]),
        "UserDefaults" => Some(&["CA92.1", "1C8F.1", "C56D.1", "AC6B.1"]),
        _ => None,
    }
}

fn valid_domain15(domain: &str) -> bool {
    if domain.is_empty() || domain.len() > 253 {
        return false;
    }
    if domain.starts_with('.') || domain.ends_with('.') || domain.contains("..") {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    labels.iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

/// Validate a privacy manifest against the API
/// categories the code actually uses. Every defect is
/// collected; an empty result means the manifest is
/// clean.
pub fn validate_privacy_manifest15(
    manifest: &PrivacyManifest15,
    used_categories: &[&str],
) -> Vec<PrivacyIssue15> {
    let mut issues = Vec::new();
    if manifest.tracking && manifest.tracking_domains.is_empty() {
        issues.push(PrivacyIssue15::TrackingWithoutDomains);
    }
    let mut seen_domains: Vec<&str> = Vec::new();
    for domain in &manifest.tracking_domains {
        if !valid_domain15(domain) {
            issues.push(PrivacyIssue15::TrackingDomainMalformed {
                domain: domain.clone(),
            });
        }
        if seen_domains.contains(&domain.as_str()) {
            issues.push(PrivacyIssue15::TrackingDomainDuplicate {
                domain: domain.clone(),
            });
        } else {
            seen_domains.push(domain);
        }
    }
    let any_tracking_data = manifest.collected.iter().any(|c| c.used_for_tracking);
    if manifest.tracking && !any_tracking_data {
        issues.push(PrivacyIssue15::TrackingWithoutCollectedData);
    }
    let mut seen_types: Vec<&str> = Vec::new();
    for entry in &manifest.collected {
        if !KNOWN_DATA_TYPES15.contains(&entry.data_type.as_str()) {
            issues.push(PrivacyIssue15::UnknownDataType {
                data_type: entry.data_type.clone(),
            });
        }
        if seen_types.contains(&entry.data_type.as_str()) {
            issues.push(PrivacyIssue15::DuplicateDataType {
                data_type: entry.data_type.clone(),
            });
        } else {
            seen_types.push(&entry.data_type);
        }
        if entry.purposes.is_empty() {
            issues.push(PrivacyIssue15::NoPurposes {
                data_type: entry.data_type.clone(),
            });
        }
        for purpose in &entry.purposes {
            if !KNOWN_PURPOSES15.contains(&purpose.as_str()) {
                issues.push(PrivacyIssue15::UnknownPurpose {
                    data_type: entry.data_type.clone(),
                    purpose: purpose.clone(),
                });
            }
        }
        if entry.used_for_tracking && !manifest.tracking {
            issues.push(PrivacyIssue15::CollectedDataForTrackingButTrackingOff {
                data_type: entry.data_type.clone(),
            });
        }
    }
    let mut declared: Vec<&str> = Vec::new();
    for api in &manifest.accessed_apis {
        declared.push(&api.category);
        match approved_reasons15(&api.category) {
            None => issues.push(PrivacyIssue15::UnknownApiCategory {
                category: api.category.clone(),
            }),
            Some(approved) => {
                if api.reasons.is_empty() {
                    issues.push(PrivacyIssue15::NoReasonsDeclared {
                        category: api.category.clone(),
                    });
                }
                for reason in &api.reasons {
                    if !approved.contains(&reason.as_str()) {
                        issues.push(PrivacyIssue15::UnapprovedReason {
                            category: api.category.clone(),
                            reason: reason.clone(),
                        });
                    }
                }
            }
        }
    }
    for used in used_categories {
        if !declared.contains(used) {
            issues.push(PrivacyIssue15::UsedCategoryNotDeclared {
                category: used.to_string(),
            });
        }
    }
    for api in &manifest.accessed_apis {
        if !used_categories.contains(&api.category.as_str()) {
            issues.push(PrivacyIssue15::DeclaredCategoryUnused {
                category: api.category.clone(),
            });
        }
    }
    issues
}

/// A third-party SDK embedded in the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sdk15 {
    pub name: String,
    pub has_manifest: bool,
    pub signed: bool,
}

/// SDKs Apple requires to ship a signed privacy
/// manifest (a representative subset).
pub const MANIFEST_REQUIRED_SDKS15: &[&str] = &[
    "AFNetworking",
    "Alamofire",
    "FirebaseCore",
    "GoogleSignIn",
    "SDWebImage",
    "SnapKit",
    "Kingfisher",
    "RxSwift",
];

/// Check embedded SDKs against the manifest-required
/// list. SDKs not on the list need neither a manifest
/// nor a signature.
pub fn validate_sdk_privacy15(sdks: &[Sdk15]) -> Vec<PrivacyIssue15> {
    let mut issues = Vec::new();
    for sdk in sdks {
        if MANIFEST_REQUIRED_SDKS15.contains(&sdk.name.as_str()) {
            if !sdk.has_manifest {
                issues.push(PrivacyIssue15::SdkManifestMissing {
                    sdk: sdk.name.clone(),
                });
            }
            if !sdk.signed {
                issues.push(PrivacyIssue15::SdkSignatureMissing {
                    sdk: sdk.name.clone(),
                });
            }
        }
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device15() -> DeviceTraits15 {
        DeviceTraits15 {
            os: OsVersion15(17, 2),
            cpu: Cpu15::Arm64e,
            scale_x100: 300,
            gpu_family: "A17".into(),
            is_ipad: false,
        }
    }

    fn variant15(id: &str, size: u64) -> Variant15 {
        Variant15 {
            id: id.into(),
            min_os: OsVersion15(15, 0),
            max_os: None,
            cpu: None,
            scales_x100: vec![],
            gpu_families: vec![],
            ipad_only: None,
            size_bytes: size,
        }
    }

    #[test]
    fn exact_variant_beats_universal() {
        let mut exact = variant15("exact", 80);
        exact.cpu = Some(Cpu15::Arm64e);
        exact.scales_x100 = vec![300];
        exact.min_os = OsVersion15(17, 0);
        let universal = variant15("universal", 100);
        let sel = select_thinning_variant15(&[universal, exact], &device15()).unwrap();
        assert_eq!(sel.variant_id, "exact");
        assert_eq!(sel.downloaded_bytes, 80);
        assert_eq!(sel.saved_bytes, 20);
        assert!(sel.dropped.is_empty());
    }

    #[test]
    fn arm64e_variant_never_fits_plain_arm64() {
        let mut device = device15();
        device.cpu = Cpu15::Arm64;
        let mut e = variant15("e", 50);
        e.cpu = Some(Cpu15::Arm64e);
        let plain = variant15("plain", 90);
        let sel = select_thinning_variant15(&[e, plain], &device).unwrap();
        assert_eq!(sel.variant_id, "plain");
        assert_eq!(
            sel.dropped,
            vec![("e".to_string(), DropReason15::CpuMismatch)]
        );
    }

    #[test]
    fn os_window_and_scale_drops_are_named() {
        let mut too_new = variant15("new", 10);
        too_new.min_os = OsVersion15(18, 0);
        let mut too_old = variant15("old", 10);
        too_old.max_os = Some(OsVersion15(16, 0));
        let mut wrong_scale = variant15("scale", 10);
        wrong_scale.scales_x100 = vec![200];
        let fits = variant15("fits", 40);
        let sel =
            select_thinning_variant15(&[too_new, too_old, wrong_scale, fits], &device15())
                .unwrap();
        assert_eq!(sel.variant_id, "fits");
        assert_eq!(sel.dropped.len(), 3);
        assert!(sel
            .dropped
            .contains(&("new".to_string(), DropReason15::OsTooOld)));
        assert!(sel
            .dropped
            .contains(&("old".to_string(), DropReason15::OsTooNew)));
        assert!(sel
            .dropped
            .contains(&("scale".to_string(), DropReason15::ScaleMissing)));
    }

    #[test]
    fn gpu_and_idiom_drops_are_named() {
        let mut gpu = variant15("gpu", 10);
        gpu.gpu_families = vec!["A15".into()];
        let mut pad = variant15("pad", 10);
        pad.ipad_only = Some(true);
        let fits = variant15("fits", 30);
        let sel = select_thinning_variant15(&[gpu, pad, fits], &device15()).unwrap();
        assert!(sel
            .dropped
            .contains(&("gpu".to_string(), DropReason15::GpuUnsupported)));
        assert!(sel
            .dropped
            .contains(&("pad".to_string(), DropReason15::IdiomMismatch)));
    }

    #[test]
    fn no_fitting_variant_reports_every_drop() {
        let mut e = variant15("e", 10);
        e.cpu = Some(Cpu15::Arm64e);
        let mut device = device15();
        device.cpu = Cpu15::Arm64;
        match select_thinning_variant15(&[e], &device) {
            Err(ThinningError15::NoVariantFits { dropped }) => {
                assert_eq!(dropped.len(), 1);
            }
            other => panic!("expected NoVariantFits, got {other:?}"),
        }
        assert_eq!(
            select_thinning_variant15(&[], &device),
            Err(ThinningError15::NoVariants)
        );
    }

    #[test]
    fn ties_break_on_smaller_download() {
        let a = variant15("a", 90);
        let b = variant15("b", 60);
        let sel = select_thinning_variant15(&[a, b], &device15()).unwrap();
        assert_eq!(sel.variant_id, "b");
        assert_eq!(sel.saved_bytes, 30);
    }

    fn clean_manifest15() -> PrivacyManifest15 {
        PrivacyManifest15 {
            tracking: true,
            tracking_domains: vec!["tracker.example.com".into()],
            collected: vec![CollectedData15 {
                data_type: "DeviceID".into(),
                linked_to_user: true,
                used_for_tracking: true,
                purposes: vec!["ThirdPartyAdvertising".into()],
            }],
            accessed_apis: vec![ApiUse15 {
                category: "UserDefaults".into(),
                reasons: vec!["CA92.1".into()],
            }],
        }
    }

    #[test]
    fn clean_manifest_has_no_issues() {
        let issues = validate_privacy_manifest15(&clean_manifest15(), &["UserDefaults"]);
        assert!(issues.is_empty(), "{issues:?}");
    }

    #[test]
    fn tracking_defects_are_collected() {
        let mut m = clean_manifest15();
        m.tracking_domains = vec![];
        let issues = validate_privacy_manifest15(&m, &["UserDefaults"]);
        assert!(issues.contains(&PrivacyIssue15::TrackingWithoutDomains));
        m.tracking_domains = vec!["bad_domain".into(), "ok.example.com".into(), "ok.example.com".into()];
        let issues = validate_privacy_manifest15(&m, &["UserDefaults"]);
        assert!(issues.contains(&PrivacyIssue15::TrackingDomainMalformed {
            domain: "bad_domain".into()
        }));
        assert!(issues.contains(&PrivacyIssue15::TrackingDomainDuplicate {
            domain: "ok.example.com".into()
        }));
        m.collected[0].used_for_tracking = false;
        let issues = validate_privacy_manifest15(&m, &["UserDefaults"]);
        assert!(issues.contains(&PrivacyIssue15::TrackingWithoutCollectedData));
    }

    #[test]
    fn tracking_data_with_tracking_off_is_flagged() {
        let mut m = clean_manifest15();
        m.tracking = false;
        m.tracking_domains = vec![];
        let issues = validate_privacy_manifest15(&m, &["UserDefaults"]);
        assert!(issues.contains(&PrivacyIssue15::CollectedDataForTrackingButTrackingOff {
            data_type: "DeviceID".into()
        }));
    }

    #[test]
    fn collected_data_defects_are_collected() {
        let mut m = clean_manifest15();
        m.collected.push(CollectedData15 {
            data_type: "DeviceID".into(),
            linked_to_user: false,
            used_for_tracking: false,
            purposes: vec![],
        });
        m.collected.push(CollectedData15 {
            data_type: "Fingerprint".into(),
            linked_to_user: false,
            used_for_tracking: false,
            purposes: vec!["Spying".into()],
        });
        let issues = validate_privacy_manifest15(&m, &["UserDefaults"]);
        assert!(issues.contains(&PrivacyIssue15::DuplicateDataType {
            data_type: "DeviceID".into()
        }));
        assert!(issues.contains(&PrivacyIssue15::NoPurposes {
            data_type: "DeviceID".into()
        }));
        assert!(issues.contains(&PrivacyIssue15::UnknownDataType {
            data_type: "Fingerprint".into()
        }));
        assert!(issues.contains(&PrivacyIssue15::UnknownPurpose {
            data_type: "Fingerprint".into(),
            purpose: "Spying".into()
        }));
    }

    #[test]
    fn api_reason_defects_are_collected() {
        let mut m = clean_manifest15();
        m.accessed_apis = vec![
            ApiUse15 {
                category: "DiskSpace".into(),
                reasons: vec!["ZZ99.9".into()],
            },
            ApiUse15 {
                category: "FileTimestamp".into(),
                reasons: vec![],
            },
            ApiUse15 {
                category: "Clipboard".into(),
                reasons: vec!["X".into()],
            },
        ];
        let issues = validate_privacy_manifest15(&m, &["DiskSpace", "SystemBootTime"]);
        assert!(issues.contains(&PrivacyIssue15::UnapprovedReason {
            category: "DiskSpace".into(),
            reason: "ZZ99.9".into()
        }));
        assert!(issues.contains(&PrivacyIssue15::NoReasonsDeclared {
            category: "FileTimestamp".into()
        }));
        assert!(issues.contains(&PrivacyIssue15::UnknownApiCategory {
            category: "Clipboard".into()
        }));
        assert!(issues.contains(&PrivacyIssue15::UsedCategoryNotDeclared {
            category: "SystemBootTime".into()
        }));
        assert!(issues.contains(&PrivacyIssue15::DeclaredCategoryUnused {
            category: "FileTimestamp".into()
        }));
    }

    #[test]
    fn approved_reasons_are_per_category() {
        assert!(approved_reasons15("UserDefaults")
            .unwrap()
            .contains(&"CA92.1"));
        assert!(!approved_reasons15("DiskSpace")
            .unwrap()
            .contains(&"CA92.1"));
        assert!(approved_reasons15("Nope").is_none());
    }

    #[test]
    fn sdk_privacy_checks_required_list_only() {
        let sdks = vec![
            Sdk15 {
                name: "Alamofire".into(),
                has_manifest: false,
                signed: false,
            },
            Sdk15 {
                name: "SDWebImage".into(),
                has_manifest: true,
                signed: true,
            },
            Sdk15 {
                name: "TinyLib".into(),
                has_manifest: false,
                signed: false,
            },
        ];
        let issues = validate_sdk_privacy15(&sdks);
        assert_eq!(issues.len(), 2);
        assert!(issues.contains(&PrivacyIssue15::SdkManifestMissing {
            sdk: "Alamofire".into()
        }));
        assert!(issues.contains(&PrivacyIssue15::SdkSignatureMissing {
            sdk: "Alamofire".into()
        }));
    }
}
