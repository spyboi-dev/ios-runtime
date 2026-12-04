//! IPA round 11: App Clip bundle validation and
//! provisioning-profile renewal planning.
//!
//! Round 8 discovers Watch apps inside a bundle; App
//! Clips are the other embedded-bundle shape an IPA can
//! carry, and they install under rules of their own. A
//! clip's bundle identifier must extend its parent app's
//! (`com.example.app.clip` under `com.example.app`), the
//! clip needs iOS 14 or later, both clip and parent must
//! carry the `appclips:` associated-domain entitlement
//! for the invocation hosts, invocation URLs must be
//! HTTPS on a covered host, the clip must actually be
//! embedded in the parent bundle, and the clip's
//! uncompressed size must fit the App Clip budget.
//! `validate_app_clip11` collects every violation
//! instead of stopping at the first, the same shape as
//! the round 10 framework-compatibility report.
//!
//! The provisioning half plans around expiry. Round 5
//! answers "does this profile grant this install
//! today"; `plan_profile_renewal11` answers "when does
//! this profile stop granting it, and when should it be
//! renewed" — days remaining, the renewal window, and
//! the profile's total lifetime. `assess_device_cap11`
//! accounts provisioned devices against the development
//! cap with UDIDs normalized the round 7 way, so the
//! same device spelled two ways counts once.

use crate::round10::Version10;
use crate::round5::ProvisioningProfile5;
use crate::round7::{normalize_udid7, udid_is_valid7};

/// The App Clip uncompressed size budget (50 MB).
pub const APP_CLIP_SIZE_LIMIT11: u64 = 50 * 1024 * 1024;
/// App Clips require iOS 14.0 or later.
pub const APP_CLIP_MINIMUM_OS11: Version10 = Version10 {
    major: 14,
    minor: 0,
    patch: 0,
};
/// The default development-profile device cap.
pub const DEVELOPMENT_DEVICE_CAP11: usize = 100;
/// Seconds in a day, for renewal arithmetic.
pub const SECONDS_PER_DAY11: i64 = 86_400;

// ---------------------------------------------------------------------
// App Clip validation
// ---------------------------------------------------------------------

/// The clip-side facts validation needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppClipInput11 {
    pub bundle_id: String,
    pub minimum_os: Option<Version10>,
    /// Raw associated-domain entitlement entries, e.g.
    /// `appclips:example.com`.
    pub associated_domains: Vec<String>,
    /// Uncompressed size of the clip bundle, bytes.
    pub uncompressed_bytes: u64,
    /// Invocation URLs the clip answers for.
    pub invocation_urls: Vec<String>,
}

impl AppClipInput11 {
    pub fn new11(bundle_id: &str) -> Self {
        Self {
            bundle_id: bundle_id.to_string(),
            minimum_os: None,
            associated_domains: Vec::new(),
            uncompressed_bytes: 0,
            invocation_urls: Vec::new(),
        }
    }
}

/// The parent-app facts validation needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentAppInput11 {
    pub bundle_id: String,
    pub associated_domains: Vec<String>,
    /// Bundle identifiers of the clips embedded in the
    /// parent's `AppClips` folder.
    pub embedded_clip_bundle_ids: Vec<String>,
}

impl ParentAppInput11 {
    pub fn new11(bundle_id: &str) -> Self {
        Self {
            bundle_id: bundle_id.to_string(),
            associated_domains: Vec::new(),
            embedded_clip_bundle_ids: Vec::new(),
        }
    }
}

/// Validation knobs; the defaults are Apple's rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppClipPolicy11 {
    pub size_limit_bytes: u64,
    pub minimum_os_floor: Version10,
}

impl AppClipPolicy11 {
    pub fn apple11() -> Self {
        Self {
            size_limit_bytes: APP_CLIP_SIZE_LIMIT11,
            minimum_os_floor: APP_CLIP_MINIMUM_OS11,
        }
    }
}

impl Default for AppClipPolicy11 {
    fn default() -> Self {
        Self::apple11()
    }
}

/// One App Clip rule violation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppClipIssue11 {
    /// The clip bundle id equals the parent's.
    BundleIdEqualsParent,
    /// The clip bundle id does not extend the parent's
    /// with a further component.
    BundleIdNotPrefixed { clip: String, parent: String },
    /// The clip declares no minimum OS.
    MissingMinimumOs,
    /// The clip's minimum OS is below the App Clip floor.
    MinimumOsBelowFloor { declared: Version10, floor: Version10 },
    /// The clip carries no `appclips:` domain at all.
    NoAppClipsDomain,
    /// The parent carries no `appclips:` domain covering
    /// this host.
    ParentDomainMissing { host: String },
    /// An invocation URL is not HTTPS.
    InvocationNotHttps { url: String },
    /// An invocation URL has no parseable host.
    InvocationHostUnparseable { url: String },
    /// An invocation host is covered by no `appclips:`
    /// domain on the clip.
    InvocationHostNotCovered { url: String, host: String },
    /// The clip is not embedded in the parent bundle.
    ClipNotEmbedded { clip: String },
    /// The clip exceeds the size budget.
    ClipTooLarge { bytes: u64, limit: u64 },
}

/// The validation outcome for one clip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppClipReport11 {
    pub clip_bundle_id: String,
    pub issues: Vec<AppClipIssue11>,
}

impl AppClipReport11 {
    /// True when no rule is violated.
    pub fn is_installable11(&self) -> bool {
        self.issues.is_empty()
    }
}

/// The host part of an `appclips:` entitlement entry, or
/// `None` for entries of other services.
pub fn appclips_domain_host11(entry: &str) -> Option<&str> {
    entry.strip_prefix("appclips:")
}

/// Every `appclips:` host in an entitlement list.
pub fn appclips_hosts11(domains: &[String]) -> Vec<&str> {
    domains
        .iter()
        .filter_map(|entry| appclips_domain_host11(entry))
        .collect()
}

/// Whether `host` is covered by one appclips domain
/// entry: an exact host matches itself, and a
/// `*.example.com` entry covers subdomains of
/// `example.com` but not `example.com` itself.
pub fn appclips_host_covered11(entry_host: &str, host: &str) -> bool {
    let entry = entry_host.to_ascii_lowercase();
    let host = host.to_ascii_lowercase();
    if let Some(suffix) = entry.strip_prefix("*.") {
        host.len() > suffix.len() + 1 && host.ends_with(suffix) && {
            let cut = host.len() - suffix.len();
            host.as_bytes()[cut - 1] == b'.'
        }
    } else {
        entry == host
    }
}

/// The host of an HTTPS invocation URL: scheme must be
/// `https`, the authority may carry a port, and the
/// host must be non-empty. Returns the lowercased host.
pub fn invocation_host11(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    let host = authority.split(':').next()?;
    if host.is_empty() || host.contains(char::is_whitespace) {
        return None;
    }
    Some(host.to_ascii_lowercase())
}

/// Whether an invocation URL is invocable under a set
/// of associated-domain entries: HTTPS, parseable host,
/// and covered by an `appclips:` entry.
pub fn app_clip_invocation_matches11(domains: &[String], url: &str) -> bool {
    let Some(host) = invocation_host11(url) else {
        return false;
    };
    appclips_hosts11(domains)
        .iter()
        .any(|entry| appclips_host_covered11(entry, &host))
}

/// Validate one App Clip against its parent app,
/// collecting every rule violation.
pub fn validate_app_clip11(
    clip: &AppClipInput11,
    parent: &ParentAppInput11,
    policy: &AppClipPolicy11,
) -> AppClipReport11 {
    let mut issues = Vec::new();

    if clip.bundle_id == parent.bundle_id {
        issues.push(AppClipIssue11::BundleIdEqualsParent);
    } else {
        let prefix = format!("{}.", parent.bundle_id);
        if !clip.bundle_id.starts_with(&prefix) || clip.bundle_id.len() == prefix.len() {
            issues.push(AppClipIssue11::BundleIdNotPrefixed {
                clip: clip.bundle_id.clone(),
                parent: parent.bundle_id.clone(),
            });
        }
    }

    match &clip.minimum_os {
        None => issues.push(AppClipIssue11::MissingMinimumOs),
        Some(declared) => {
            if declared.to_tuple10() < policy.minimum_os_floor.to_tuple10() {
                issues.push(AppClipIssue11::MinimumOsBelowFloor {
                    declared: *declared,
                    floor: policy.minimum_os_floor,
                });
            }
        }
    }

    let clip_hosts = appclips_hosts11(&clip.associated_domains);
    if clip_hosts.is_empty() {
        issues.push(AppClipIssue11::NoAppClipsDomain);
    }
    let parent_hosts = appclips_hosts11(&parent.associated_domains);

    for url in &clip.invocation_urls {
        if !url.starts_with("https://") {
            issues.push(AppClipIssue11::InvocationNotHttps { url: url.clone() });
            continue;
        }
        let Some(host) = invocation_host11(url) else {
            issues.push(AppClipIssue11::InvocationHostUnparseable { url: url.clone() });
            continue;
        };
        if !clip_hosts
            .iter()
            .any(|entry| appclips_host_covered11(entry, &host))
        {
            issues.push(AppClipIssue11::InvocationHostNotCovered {
                url: url.clone(),
                host: host.clone(),
            });
        }
        if !parent_hosts
            .iter()
            .any(|entry| appclips_host_covered11(entry, &host))
        {
            issues.push(AppClipIssue11::ParentDomainMissing { host });
        }
    }

    if !parent
        .embedded_clip_bundle_ids
        .iter()
        .any(|id| id == &clip.bundle_id)
    {
        issues.push(AppClipIssue11::ClipNotEmbedded {
            clip: clip.bundle_id.clone(),
        });
    }

    if clip.uncompressed_bytes > policy.size_limit_bytes {
        issues.push(AppClipIssue11::ClipTooLarge {
            bytes: clip.uncompressed_bytes,
            limit: policy.size_limit_bytes,
        });
    }

    AppClipReport11 {
        clip_bundle_id: clip.bundle_id.clone(),
        issues,
    }
}

// ---------------------------------------------------------------------
// Provisioning renewal planning
// ---------------------------------------------------------------------

/// Where a profile stands against its expiry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenewalStatus11 {
    /// Comfortably inside its lifetime.
    Valid,
    /// Inside the renewal window: renew now.
    ExpiringSoon,
    /// Past expiry; installs under it are refused.
    Expired,
    /// The profile carries no parseable expiry.
    UnknownExpiry,
}

/// The renewal plan for one profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenewalPlan11 {
    pub status: RenewalStatus11,
    pub expires_unix: Option<i64>,
    /// Whole days remaining, rounded up so a profile
    /// expiring later today still counts as one day.
    /// Negative once expired (days since expiry, floored).
    pub days_remaining: Option<i64>,
    /// When the renewal window opens: `warn_days` before
    /// expiry.
    pub renewal_opens_unix: Option<i64>,
    /// Total lifetime from creation to expiry, in days.
    pub lifetime_days: Option<i64>,
    /// Age at `now`, in whole days, when creation is
    /// known.
    pub age_days: Option<i64>,
}

/// Plan renewal for `profile` at `now_unix`, with the
/// renewal window opening `warn_days` before expiry.
pub fn plan_profile_renewal11(
    profile: &ProvisioningProfile5,
    now_unix: i64,
    warn_days: i64,
) -> RenewalPlan11 {
    let age_days = profile
        .creation_unix
        .map(|created| (now_unix - created).div_euclid(SECONDS_PER_DAY11));
    let Some(expires) = profile.expiration_unix else {
        return RenewalPlan11 {
            status: RenewalStatus11::UnknownExpiry,
            expires_unix: None,
            days_remaining: None,
            renewal_opens_unix: None,
            lifetime_days: None,
            age_days,
        };
    };
    let remaining_seconds = expires - now_unix;
    let days_remaining = if remaining_seconds >= 0 {
        (remaining_seconds + SECONDS_PER_DAY11 - 1) / SECONDS_PER_DAY11
    } else {
        remaining_seconds.div_euclid(SECONDS_PER_DAY11)
    };
    let status = if remaining_seconds < 0 {
        RenewalStatus11::Expired
    } else if days_remaining <= warn_days {
        RenewalStatus11::ExpiringSoon
    } else {
        RenewalStatus11::Valid
    };
    RenewalPlan11 {
        status,
        expires_unix: Some(expires),
        days_remaining: Some(days_remaining),
        renewal_opens_unix: Some(expires - warn_days * SECONDS_PER_DAY11),
        lifetime_days: profile
            .creation_unix
            .map(|created| (expires - created).div_euclid(SECONDS_PER_DAY11)),
        age_days,
    }
}

/// How a profile's device list stands against the cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceCapKind11 {
    /// A development profile with a device list and a
    /// cap to measure against.
    Capped,
    /// An enterprise profile provisioning all devices.
    Unlimited,
    /// A distribution profile: no device list applies.
    NotApplicable,
}

/// Device-cap accounting for one profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCapReport11 {
    pub kind: DeviceCapKind11,
    /// Distinct valid devices after normalization.
    pub provisioned: usize,
    /// Entries that normalize to a device already
    /// counted.
    pub duplicates: usize,
    /// Entries that are not valid UDIDs at all.
    pub invalid: usize,
    pub cap: usize,
    /// Devices that can still be added (`cap -
    /// provisioned`, floored at zero).
    pub headroom: usize,
    pub over_cap: bool,
}

/// Account a profile's provisioned devices against
/// `cap`. Enterprise profiles are unlimited and
/// distribution profiles (no device list, not
/// enterprise) do not apply; both still report their
/// raw counts.
pub fn assess_device_cap11(profile: &ProvisioningProfile5, cap: usize) -> DeviceCapReport11 {
    let mut seen: Vec<String> = Vec::new();
    let mut duplicates = 0usize;
    let mut invalid = 0usize;
    for udid in &profile.provisioned_devices {
        if !udid_is_valid7(udid) {
            invalid += 1;
            continue;
        }
        let normalized = normalize_udid7(udid);
        if seen.contains(&normalized) {
            duplicates += 1;
        } else {
            seen.push(normalized);
        }
    }
    let provisioned = seen.len();
    let kind = if profile.provisions_all_devices {
        DeviceCapKind11::Unlimited
    } else if profile.provisioned_devices.is_empty() {
        DeviceCapKind11::NotApplicable
    } else {
        DeviceCapKind11::Capped
    };
    let over_cap = kind == DeviceCapKind11::Capped && provisioned > cap;
    DeviceCapReport11 {
        kind,
        provisioned,
        duplicates,
        invalid,
        cap,
        headroom: cap.saturating_sub(provisioned),
        over_cap,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good_clip11() -> AppClipInput11 {
        AppClipInput11 {
            bundle_id: "com.example.app.clip".to_string(),
            minimum_os: Some(Version10::new10(15, 0, 0)),
            associated_domains: vec!["appclips:example.com".to_string()],
            uncompressed_bytes: 8 * 1024 * 1024,
            invocation_urls: vec!["https://example.com/order".to_string()],
        }
    }

    fn good_parent11() -> ParentAppInput11 {
        ParentAppInput11 {
            bundle_id: "com.example.app".to_string(),
            associated_domains: vec!["appclips:example.com".to_string()],
            embedded_clip_bundle_ids: vec!["com.example.app.clip".to_string()],
        }
    }

    #[test]
    fn app_clip_well_formed_pair_installs() {
        let report = validate_app_clip11(
            &good_clip11(),
            &good_parent11(),
            &AppClipPolicy11::apple11(),
        );
        assert!(report.is_installable11(), "{:?}", report.issues);
        assert_eq!(report.clip_bundle_id, "com.example.app.clip");
    }

    #[test]
    fn app_clip_bundle_id_must_extend_parent() {
        let mut clip = good_clip11();
        clip.bundle_id = "com.other.clip".to_string();
        let report = validate_app_clip11(&clip, &good_parent11(), &AppClipPolicy11::apple11());
        assert!(report.issues.contains(&AppClipIssue11::BundleIdNotPrefixed {
            clip: "com.other.clip".to_string(),
            parent: "com.example.app".to_string(),
        }));
        // A prefix without a further component is not an
        // extension: "com.example.appx" shares text but
        // not a component boundary.
        clip.bundle_id = "com.example.appx".to_string();
        let report = validate_app_clip11(&clip, &good_parent11(), &AppClipPolicy11::apple11());
        assert!(report
            .issues
            .iter()
            .any(|i| matches!(i, AppClipIssue11::BundleIdNotPrefixed { .. })));
        clip.bundle_id = "com.example.app".to_string();
        let report = validate_app_clip11(&clip, &good_parent11(), &AppClipPolicy11::apple11());
        assert!(report
            .issues
            .contains(&AppClipIssue11::BundleIdEqualsParent));
    }

    #[test]
    fn app_clip_minimum_os_floor() {
        let mut clip = good_clip11();
        clip.minimum_os = Some(Version10::new10(13, 5, 0));
        let report = validate_app_clip11(&clip, &good_parent11(), &AppClipPolicy11::apple11());
        assert!(report.issues.contains(&AppClipIssue11::MinimumOsBelowFloor {
            declared: Version10::new10(13, 5, 0),
            floor: APP_CLIP_MINIMUM_OS11,
        }));
        clip.minimum_os = None;
        let report = validate_app_clip11(&clip, &good_parent11(), &AppClipPolicy11::apple11());
        assert!(report.issues.contains(&AppClipIssue11::MissingMinimumOs));
        clip.minimum_os = Some(Version10::new10(14, 0, 0));
        let report = validate_app_clip11(&clip, &good_parent11(), &AppClipPolicy11::apple11());
        assert!(report.is_installable11(), "{:?}", report.issues);
    }

    #[test]
    fn app_clip_invocation_coverage_rules() {
        // Wildcard covers subdomains, not the apex.
        assert!(appclips_host_covered11("*.example.com", "shop.example.com"));
        assert!(!appclips_host_covered11("*.example.com", "example.com"));
        assert!(appclips_host_covered11("example.com", "EXAMPLE.com"));
        assert!(!appclips_host_covered11("example.com", "shop.example.com"));
        assert!(!appclips_host_covered11("example.com", "notexample.com"));

        let domains = vec!["appclips:*.example.com".to_string()];
        assert!(app_clip_invocation_matches11(
            &domains,
            "https://shop.example.com/cart?x=1"
        ));
        assert!(!app_clip_invocation_matches11(
            &domains,
            "https://example.com/cart"
        ));
        assert!(!app_clip_invocation_matches11(
            &domains,
            "http://shop.example.com/cart"
        ));
        // Ports and userinfo do not change the host.
        assert_eq!(
            invocation_host11("https://user@Example.com:8443/a"),
            Some("example.com".to_string())
        );
        assert_eq!(invocation_host11("https:///path"), None);
    }

    #[test]
    fn app_clip_collects_every_violation() {
        let clip = AppClipInput11 {
            bundle_id: "com.example.app.clip".to_string(),
            minimum_os: Some(Version10::new10(16, 0, 0)),
            associated_domains: vec!["applinks:example.com".to_string()],
            uncompressed_bytes: APP_CLIP_SIZE_LIMIT11 + 1,
            invocation_urls: vec![
                "http://example.com/insecure".to_string(),
                "https://uncovered.example.org/x".to_string(),
            ],
        };
        let mut parent = good_parent11();
        parent.associated_domains.clear();
        parent.embedded_clip_bundle_ids.clear();
        let report = validate_app_clip11(&clip, &parent, &AppClipPolicy11::apple11());
        assert!(report.issues.contains(&AppClipIssue11::NoAppClipsDomain));
        assert!(report.issues.contains(&AppClipIssue11::InvocationNotHttps {
            url: "http://example.com/insecure".to_string(),
        }));
        assert!(report
            .issues
            .contains(&AppClipIssue11::InvocationHostNotCovered {
                url: "https://uncovered.example.org/x".to_string(),
                host: "uncovered.example.org".to_string(),
            }));
        assert!(report
            .issues
            .contains(&AppClipIssue11::ParentDomainMissing {
                host: "uncovered.example.org".to_string(),
            }));
        assert!(report.issues.contains(&AppClipIssue11::ClipNotEmbedded {
            clip: "com.example.app.clip".to_string(),
        }));
        assert!(report.issues.contains(&AppClipIssue11::ClipTooLarge {
            bytes: APP_CLIP_SIZE_LIMIT11 + 1,
            limit: APP_CLIP_SIZE_LIMIT11,
        }));
        assert!(!report.is_installable11());
    }

    fn profile11(
        created: Option<i64>,
        expires: Option<i64>,
        devices: Vec<String>,
        all_devices: bool,
    ) -> ProvisioningProfile5 {
        ProvisioningProfile5 {
            name: "Test".to_string(),
            team_id: Some("TEAMID1234".to_string()),
            team_name: None,
            app_id_name: None,
            expiration_unix: expires,
            creation_unix: created,
            provisioned_devices: devices,
            provisions_all_devices: all_devices,
            entitlements: Vec::new(),
        }
    }

    #[test]
    fn renewal_plan_statuses_and_windows() {
        let day = SECONDS_PER_DAY11;
        let created = 1_700_000_000;
        let expires = created + 365 * day;
        let profile = profile11(Some(created), Some(expires), Vec::new(), false);

        // 100 days in: valid, 265 days remain.
        let plan = plan_profile_renewal11(&profile, created + 100 * day, 30);
        assert_eq!(plan.status, RenewalStatus11::Valid);
        assert_eq!(plan.days_remaining, Some(265));
        assert_eq!(plan.lifetime_days, Some(365));
        assert_eq!(plan.age_days, Some(100));
        assert_eq!(plan.renewal_opens_unix, Some(expires - 30 * day));

        // 20 days before expiry: inside the window.
        let plan = plan_profile_renewal11(&profile, expires - 20 * day, 30);
        assert_eq!(plan.status, RenewalStatus11::ExpiringSoon);
        assert_eq!(plan.days_remaining, Some(20));

        // Expiring later today still counts one day.
        let plan = plan_profile_renewal11(&profile, expires - 3600, 30);
        assert_eq!(plan.days_remaining, Some(1));
        assert_eq!(plan.status, RenewalStatus11::ExpiringSoon);

        // Two days past expiry.
        let plan = plan_profile_renewal11(&profile, expires + 2 * day, 30);
        assert_eq!(plan.status, RenewalStatus11::Expired);
        assert_eq!(plan.days_remaining, Some(-2));

        // No expiry recorded.
        let plan = plan_profile_renewal11(
            &profile11(Some(created), None, Vec::new(), false),
            created,
            30,
        );
        assert_eq!(plan.status, RenewalStatus11::UnknownExpiry);
        assert_eq!(plan.days_remaining, None);
        assert_eq!(plan.age_days, Some(0));
    }

    fn udid11(n: u32) -> String {
        format!("{n:040x}")
    }

    #[test]
    fn device_cap_counts_distinct_valid_devices() {
        let devices = vec![
            udid11(1),
            udid11(2),
            // Same device as udid11(1), spelled with dashes
            // and capitals.
            "00000000000000000000-00000000000000000001".to_string(),
            "not-a-udid".to_string(),
        ];
        let profile = profile11(None, None, devices, false);
        let report = assess_device_cap11(&profile, DEVELOPMENT_DEVICE_CAP11);
        assert_eq!(report.kind, DeviceCapKind11::Capped);
        assert_eq!(report.provisioned, 2);
        assert_eq!(report.duplicates, 1);
        assert_eq!(report.invalid, 1);
        assert_eq!(report.headroom, 98);
        assert!(!report.over_cap);
    }

    #[test]
    fn device_cap_over_limit_and_kinds() {
        let devices: Vec<String> = (0..101).map(udid11).collect();
        let profile = profile11(None, None, devices, false);
        let report = assess_device_cap11(&profile, DEVELOPMENT_DEVICE_CAP11);
        assert_eq!(report.provisioned, 101);
        assert!(report.over_cap);
        assert_eq!(report.headroom, 0);

        // Enterprise: unlimited even with a device list.
        let profile = profile11(None, None, vec![udid11(7)], true);
        let report = assess_device_cap11(&profile, DEVELOPMENT_DEVICE_CAP11);
        assert_eq!(report.kind, DeviceCapKind11::Unlimited);
        assert!(!report.over_cap);

        // Distribution: no device list applies.
        let profile = profile11(None, None, Vec::new(), false);
        let report = assess_device_cap11(&profile, DEVELOPMENT_DEVICE_CAP11);
        assert_eq!(report.kind, DeviceCapKind11::NotApplicable);
        assert_eq!(report.provisioned, 0);
    }
}
