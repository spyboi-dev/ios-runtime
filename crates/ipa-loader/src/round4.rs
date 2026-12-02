//! IPA loader round 4: the capability surface an app
//! declares, extracted from Info.plist and entitlements and
//! mapped to the gates the runtime enforces.
//!
//! Round 3 reads URL types, background modes, capabilities,
//! and minimum OS. This round reads the declarations that
//! decide what the app may touch at runtime: privacy usage
//! descriptions (`NSCameraUsageDescription` and family),
//! app groups and associated domains from entitlements,
//! the push environment, HealthKit and iCloud container
//! entitlements, keychain access groups, and the
//! `BGTaskSchedulerPermittedIdentifiers` a processing
//! background mode needs. Extraction is structural: a
//! usage description that is present but empty, an app
//! group id without the `group.` prefix, a malformed
//! associated domain, or a HealthKit entitlement with no
//! health usage description is reported as an issue, not
//! silently dropped. `evaluate_gates4` then answers, for a
//! set of runtime grants, which declared services the app
//! may use and which are denied, with the reason.

use crate::extensions::Entitlements;
use crate::round3::{
    background_modes, required_capabilities, url_types, BackgroundMode, CapabilityRequirement,
    UrlType,
};
use crate::IpaError;
use app_environment::plist::PlistValue;
use std::collections::HashSet;

fn get<'a>(info: &'a [(String, PlistValue)], key: &str) -> Option<&'a PlistValue> {
    info.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

// ---------------------------------------------------------------------
// Privacy usage descriptions
// ---------------------------------------------------------------------

/// A privacy-protected service an app can declare a usage
/// description for. The runtime gates each one separately.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrivacyService4 {
    Camera,
    Microphone,
    PhotoLibrary,
    PhotoLibraryAdd,
    LocationWhenInUse,
    LocationAlways,
    Contacts,
    Calendars,
    Reminders,
    HealthShare,
    HealthUpdate,
    Motion,
    Bluetooth,
    FaceId,
    SpeechRecognition,
    LocalNetwork,
    Tracking,
    MusicLibrary,
    HomeKit,
    Nfc,
    Siri,
}

impl PrivacyService4 {
    /// Every service, in declaration-table order.
    pub fn all() -> [PrivacyService4; 21] {
        [
            Self::Camera,
            Self::Microphone,
            Self::PhotoLibrary,
            Self::PhotoLibraryAdd,
            Self::LocationWhenInUse,
            Self::LocationAlways,
            Self::Contacts,
            Self::Calendars,
            Self::Reminders,
            Self::HealthShare,
            Self::HealthUpdate,
            Self::Motion,
            Self::Bluetooth,
            Self::FaceId,
            Self::SpeechRecognition,
            Self::LocalNetwork,
            Self::Tracking,
            Self::MusicLibrary,
            Self::HomeKit,
            Self::Nfc,
            Self::Siri,
        ]
    }

    /// The Info.plist key that declares this service.
    pub fn usage_key(self) -> &'static str {
        match self {
            Self::Camera => "NSCameraUsageDescription",
            Self::Microphone => "NSMicrophoneUsageDescription",
            Self::PhotoLibrary => "NSPhotoLibraryUsageDescription",
            Self::PhotoLibraryAdd => "NSPhotoLibraryAddUsageDescription",
            Self::LocationWhenInUse => "NSLocationWhenInUseUsageDescription",
            Self::LocationAlways => "NSLocationAlwaysAndWhenInUseUsageDescription",
            Self::Contacts => "NSContactsUsageDescription",
            Self::Calendars => "NSCalendarsUsageDescription",
            Self::Reminders => "NSRemindersUsageDescription",
            Self::HealthShare => "NSHealthShareUsageDescription",
            Self::HealthUpdate => "NSHealthUpdateUsageDescription",
            Self::Motion => "NSMotionUsageDescription",
            Self::Bluetooth => "NSBluetoothAlwaysUsageDescription",
            Self::FaceId => "NSFaceIDUsageDescription",
            Self::SpeechRecognition => "NSSpeechRecognitionUsageDescription",
            Self::LocalNetwork => "NSLocalNetworkUsageDescription",
            Self::Tracking => "NSUserTrackingUsageDescription",
            Self::MusicLibrary => "NSAppleMusicUsageDescription",
            Self::HomeKit => "NSHomeKitUsageDescription",
            Self::Nfc => "NFCReaderUsageDescription",
            Self::Siri => "NSSiriUsageDescription",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Camera => "camera",
            Self::Microphone => "microphone",
            Self::PhotoLibrary => "photo library",
            Self::PhotoLibraryAdd => "photo library add",
            Self::LocationWhenInUse => "location when in use",
            Self::LocationAlways => "location always",
            Self::Contacts => "contacts",
            Self::Calendars => "calendars",
            Self::Reminders => "reminders",
            Self::HealthShare => "health share",
            Self::HealthUpdate => "health update",
            Self::Motion => "motion",
            Self::Bluetooth => "bluetooth",
            Self::FaceId => "face id",
            Self::SpeechRecognition => "speech recognition",
            Self::LocalNetwork => "local network",
            Self::Tracking => "tracking",
            Self::MusicLibrary => "music library",
            Self::HomeKit => "homekit",
            Self::Nfc => "nfc",
            Self::Siri => "siri",
        }
    }
}

/// One declared usage description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivacyDeclaration4 {
    pub service: PrivacyService4,
    /// The purpose string, trimmed. Empty when the key is
    /// present but blank or not a string.
    pub purpose: String,
    /// The key exists in the plist at all.
    pub declared: bool,
}

impl PrivacyDeclaration4 {
    /// A declaration the system would prompt with: present
    /// and non-empty.
    pub fn is_promptable(&self) -> bool {
        self.declared && !self.purpose.is_empty()
    }
}

/// Every privacy declaration in the plist, one per service
/// whose key is present. A key present with a blank or
/// non-string value still produces a declaration (with an
/// empty purpose) so the issue is visible.
pub fn privacy_declarations4(info: &[(String, PlistValue)]) -> Vec<PrivacyDeclaration4> {
    let mut out = Vec::new();
    for service in PrivacyService4::all() {
        if let Some(value) = get(info, service.usage_key()) {
            out.push(PrivacyDeclaration4 {
                service,
                purpose: value
                    .as_str()
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default(),
                declared: true,
            });
        }
    }
    out
}

// ---------------------------------------------------------------------
// Entitlement-backed capabilities
// ---------------------------------------------------------------------

/// One `com.apple.developer.associated-domains` entry:
/// `applinks:example.com`, `webcredentials:*.example.com`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssociatedDomain4 {
    pub mode: String,
    pub domain: String,
    /// The raw entry, for reporting.
    pub raw: String,
}

impl AssociatedDomain4 {
    /// Whether this entry claims `host` for universal links:
    /// applinks mode, exact host, or a `*.` wildcard matching
    /// exactly one leading label.
    pub fn claims_host(&self, host: &str) -> bool {
        if self.mode != "applinks" {
            return false;
        }
        if let Some(suffix) = self.domain.strip_prefix("*.") {
            match host.split_once('.') {
                Some((label, rest)) => !label.is_empty() && rest.eq_ignore_ascii_case(suffix),
                None => false,
            }
        } else {
            self.domain.eq_ignore_ascii_case(host)
        }
    }
}

fn valid_domain(domain: &str) -> bool {
    let domain = domain.strip_prefix("*.").unwrap_or(domain);
    !domain.is_empty()
        && domain.contains('.')
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

/// Parse associated-domain entries. Malformed entries are
/// kept with an empty domain so the caller can report them.
pub fn associated_domains4(entries: &[String]) -> Vec<AssociatedDomain4> {
    entries
        .iter()
        .map(|raw| match raw.split_once(':') {
            Some((mode, domain)) => AssociatedDomain4 {
                mode: mode.to_string(),
                domain: domain.to_string(),
                raw: raw.clone(),
            },
            None => AssociatedDomain4 {
                mode: String::new(),
                domain: String::new(),
                raw: raw.clone(),
            },
        })
        .collect()
}

/// Whether an app group id is well-formed: the `group.`
/// prefix plus dot-separated alphanumeric/hyphen segments.
pub fn app_group_id_is_valid(group_id: &str) -> bool {
    let Some(rest) = group_id.strip_prefix("group.") else {
        return false;
    };
    !rest.is_empty()
        && rest.split('.').all(|segment| {
            !segment.is_empty()
                && segment
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

/// The `BGTaskSchedulerPermittedIdentifiers` an app may
/// schedule processing tasks under.
pub fn permitted_task_identifiers4(info: &[(String, PlistValue)]) -> Vec<String> {
    match get(info, "BGTaskSchedulerPermittedIdentifiers") {
        Some(PlistValue::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str().map(|s| s.to_string()))
            .collect(),
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------
// Aggregate capability surface
// ---------------------------------------------------------------------

/// One problem found while extracting capabilities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapabilityIssue4 {
    /// A usage description key is present but blank or not
    /// a string: the system cannot prompt with it.
    EmptyPurpose { service: PrivacyService4 },
    /// An app group id without the `group.` shape.
    InvalidAppGroup { group_id: String },
    /// An associated-domain entry that does not parse.
    MalformedAssociatedDomain { raw: String },
    /// The HealthKit entitlement is granted but neither
    /// health usage description is declared.
    HealthKitWithoutUsageDescription,
    /// The `processing` background mode without any
    /// permitted task identifier.
    ProcessingWithoutTaskIdentifiers,
    /// The `remote-notification` background mode without an
    /// `aps-environment` entitlement.
    RemoteNotificationWithoutPushEntitlement,
    /// A duplicated app group or task identifier (kept
    /// once in the extracted lists).
    Duplicate { value: String },
}

/// Everything the app declares it may touch, in one value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppCapabilities4 {
    pub privacy: Vec<PrivacyDeclaration4>,
    pub app_groups: Vec<String>,
    pub associated_domains: Vec<AssociatedDomain4>,
    /// `aps-environment`: `development` or `production`.
    pub push_environment: Option<String>,
    pub healthkit_entitled: bool,
    pub icloud_containers: Vec<String>,
    pub keychain_access_groups: Vec<String>,
    pub permitted_task_identifiers: Vec<String>,
    pub background_modes: Vec<BackgroundMode>,
    pub url_types: Vec<UrlType>,
    pub required_capabilities: Vec<CapabilityRequirement>,
    pub issues: Vec<CapabilityIssue4>,
}

fn dedupe(values: Vec<String>, issues: &mut Vec<CapabilityIssue4>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for value in values {
        if seen.insert(value.clone()) {
            out.push(value);
        } else {
            issues.push(CapabilityIssue4::Duplicate { value });
        }
    }
    out
}

/// Extract the capability surface from Info.plist entries
/// and entitlements (empty entitlements when the bundle
/// carries none).
pub fn extract_capabilities4(
    info: &[(String, PlistValue)],
    entitlements: &Entitlements,
) -> AppCapabilities4 {
    let mut issues = Vec::new();

    let privacy = privacy_declarations4(info);
    for declaration in &privacy {
        if declaration.declared && declaration.purpose.is_empty() {
            issues.push(CapabilityIssue4::EmptyPurpose {
                service: declaration.service,
            });
        }
    }

    let raw_groups = entitlements.array_strings("com.apple.security.application-groups");
    for group_id in &raw_groups {
        if !app_group_id_is_valid(group_id) {
            issues.push(CapabilityIssue4::InvalidAppGroup {
                group_id: group_id.clone(),
            });
        }
    }
    let app_groups = dedupe(raw_groups, &mut issues);

    let associated_domains = associated_domains4(
        &entitlements.array_strings("com.apple.developer.associated-domains"),
    );
    for domain in &associated_domains {
        if domain.mode.is_empty() || !valid_domain(&domain.domain) {
            issues.push(CapabilityIssue4::MalformedAssociatedDomain {
                raw: domain.raw.clone(),
            });
        }
    }

    let push_environment = entitlements
        .string_value("aps-environment")
        .map(|s| s.to_string());
    let healthkit_entitled = entitlements.has_capability("com.apple.developer.healthkit");
    let has_health_usage = privacy.iter().any(|d| {
        matches!(
            d.service,
            PrivacyService4::HealthShare | PrivacyService4::HealthUpdate
        ) && d.is_promptable()
    });
    if healthkit_entitled && !has_health_usage {
        issues.push(CapabilityIssue4::HealthKitWithoutUsageDescription);
    }

    let permitted_task_identifiers = dedupe(permitted_task_identifiers4(info), &mut issues);
    let modes = background_modes(info);
    if modes.contains(&BackgroundMode::Processing) && permitted_task_identifiers.is_empty() {
        issues.push(CapabilityIssue4::ProcessingWithoutTaskIdentifiers);
    }
    if modes.contains(&BackgroundMode::RemoteNotification) && push_environment.is_none() {
        issues.push(CapabilityIssue4::RemoteNotificationWithoutPushEntitlement);
    }

    AppCapabilities4 {
        privacy,
        app_groups,
        associated_domains,
        push_environment,
        healthkit_entitled,
        icloud_containers: entitlements
            .array_strings("com.apple.developer.icloud-container-identifiers"),
        keychain_access_groups: entitlements.array_strings("keychain-access-groups"),
        permitted_task_identifiers,
        background_modes: modes,
        url_types: url_types(info),
        required_capabilities: required_capabilities(info),
        issues,
    }
}

impl AppCapabilities4 {
    /// The declaration for one service, when declared.
    pub fn declaration(&self, service: PrivacyService4) -> Option<&PrivacyDeclaration4> {
        self.privacy.iter().find(|d| d.service == service)
    }

    /// URL schemes the app claims, deduplicated, case-folded.
    pub fn url_schemes(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for url_type in &self.url_types {
            for scheme in &url_type.schemes {
                let folded = scheme.to_lowercase();
                if seen.insert(folded.clone()) {
                    out.push(folded);
                }
            }
        }
        out
    }

    /// The associated domain claiming `host`, if any.
    pub fn domain_claiming(&self, host: &str) -> Option<&AssociatedDomain4> {
        self.associated_domains
            .iter()
            .find(|domain| domain.claims_host(host))
    }

    /// Whether the app may schedule a processing task under
    /// `identifier`.
    pub fn may_schedule_task(&self, identifier: &str) -> bool {
        self.background_modes.contains(&BackgroundMode::Processing)
            && self
                .permitted_task_identifiers
                .iter()
                .any(|id| id == identifier)
    }
}

// ---------------------------------------------------------------------
// Gate evaluation
// ---------------------------------------------------------------------

/// What the runtime grants: services the user authorized
/// and device capabilities present.
#[derive(Debug, Clone, Default)]
pub struct RuntimeGrants4 {
    pub authorized_services: HashSet<PrivacyService4>,
    pub available_capabilities: Vec<String>,
}

/// Why a declared service is denied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DenyReason4 {
    /// No usage description: the app never declared it.
    NotDeclared,
    /// Declared with a blank purpose: cannot prompt.
    EmptyPurpose,
    /// Declared and promptable, but not authorized.
    NotAuthorized,
}

/// The gate verdict over one app's declared surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateReport4 {
    /// Declared, promptable, and authorized services.
    pub allowed: Vec<PrivacyService4>,
    /// Declared services that are denied, with reasons.
    pub denied: Vec<(PrivacyService4, DenyReason4)>,
    /// Required device capabilities the runtime lacks (or
    /// forbids but has), by name.
    pub unmet_capabilities: Vec<String>,
    /// Background modes the app may run: modes whose own
    /// gate passes (processing needs a permitted identifier,
    /// remote-notification needs the push entitlement,
    /// location needs a location declaration).
    pub allowed_background_modes: Vec<BackgroundMode>,
}

impl GateReport4 {
    /// Whether one service passes its gate.
    pub fn allows(&self, service: PrivacyService4) -> bool {
        self.allowed.contains(&service)
    }

    /// Whether every required capability is met.
    pub fn device_can_run(&self) -> bool {
        self.unmet_capabilities.is_empty()
    }
}

/// Evaluate every declared privacy service against the
/// grants, plus the device-capability and background-mode
/// gates. Services the app never declared are not listed:
/// they are denied by `NotDeclared` when asked about
/// through `gate_for4`.
pub fn evaluate_gates4(caps: &AppCapabilities4, grants: &RuntimeGrants4) -> GateReport4 {
    let mut allowed = Vec::new();
    let mut denied = Vec::new();
    for declaration in &caps.privacy {
        if !declaration.is_promptable() {
            denied.push((declaration.service, DenyReason4::EmptyPurpose));
        } else if grants.authorized_services.contains(&declaration.service) {
            allowed.push(declaration.service);
        } else {
            denied.push((declaration.service, DenyReason4::NotAuthorized));
        }
    }

    let available: Vec<&str> = grants
        .available_capabilities
        .iter()
        .map(|s| s.as_str())
        .collect();
    let unmet_capabilities =
        crate::round3::unmet_capabilities(&caps.required_capabilities, &available);

    let location_declared = caps
        .declaration(PrivacyService4::LocationWhenInUse)
        .map(|d| d.is_promptable())
        .unwrap_or(false)
        || caps
            .declaration(PrivacyService4::LocationAlways)
            .map(|d| d.is_promptable())
            .unwrap_or(false);
    let mut allowed_background_modes = Vec::new();
    for mode in &caps.background_modes {
        let passes = match mode {
            BackgroundMode::Processing => !caps.permitted_task_identifiers.is_empty(),
            BackgroundMode::RemoteNotification => caps.push_environment.is_some(),
            BackgroundMode::Location => location_declared,
            _ => true,
        };
        if passes && !allowed_background_modes.contains(mode) {
            allowed_background_modes.push(mode.clone());
        }
    }

    GateReport4 {
        allowed,
        denied,
        unmet_capabilities,
        allowed_background_modes,
    }
}

/// The gate for one service, declared or not.
pub fn gate_for4(
    caps: &AppCapabilities4,
    grants: &RuntimeGrants4,
    service: PrivacyService4,
) -> Result<(), DenyReason4> {
    match caps.declaration(service) {
        None => Err(DenyReason4::NotDeclared),
        Some(declaration) if !declaration.is_promptable() => Err(DenyReason4::EmptyPurpose),
        Some(_) if grants.authorized_services.contains(&service) => Ok(()),
        Some(_) => Err(DenyReason4::NotAuthorized),
    }
}

/// Extract and gate in one step, for the launch path.
pub fn launch_gates4(
    info: &[(String, PlistValue)],
    entitlements: &Entitlements,
    grants: &RuntimeGrants4,
) -> Result<(AppCapabilities4, GateReport4), IpaError> {
    let caps = extract_capabilities4(info, entitlements);
    let report = evaluate_gates4(&caps, grants);
    Ok((caps, report))
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_environment::plist::parse_plist_dict;

    const INFO: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key>
    <string>com.spyboy.testapp</string>
    <key>NSCameraUsageDescription</key>
    <string>Scan codes</string>
    <key>NSPhotoLibraryUsageDescription</key>
    <string>Pick photos</string>
    <key>NSMicrophoneUsageDescription</key>
    <string>   </string>
    <key>NSHealthShareUsageDescription</key>
    <string>Read workouts</string>
    <key>UIBackgroundModes</key>
    <array>
        <string>processing</string>
        <string>remote-notification</string>
        <string>location</string>
    </array>
    <key>BGTaskSchedulerPermittedIdentifiers</key>
    <array>
        <string>com.spyboy.testapp.refresh</string>
        <string>com.spyboy.testapp.refresh</string>
    </array>
    <key>CFBundleURLTypes</key>
    <array>
        <dict>
            <key>CFBundleURLSchemes</key>
            <array><string>SpyBoy</string></array>
        </dict>
    </array>
    <key>UIRequiredDeviceCapabilities</key>
    <array>
        <string>arm64</string>
        <string>metal</string>
    </array>
</dict>
</plist>
"#;

    const ENTITLEMENTS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
    <key>com.apple.security.application-groups</key>
    <array>
        <string>group.com.spyboy.shared</string>
        <string>com.spyboy.notagroup</string>
    </array>
    <key>com.apple.developer.associated-domains</key>
    <array>
        <string>applinks:example.com</string>
        <string>applinks:*.spyboy.dev</string>
        <string>broken-entry</string>
    </array>
    <key>aps-environment</key>
    <string>production</string>
    <key>com.apple.developer.healthkit</key>
    <true/>
    <key>com.apple.developer.icloud-container-identifiers</key>
    <array><string>iCloud.com.spyboy.testapp</string></array>
    <key>keychain-access-groups</key>
    <array><string>TEAMID.com.spyboy.testapp</string></array>
</dict>
</plist>
"#;

    fn caps() -> AppCapabilities4 {
        let info = parse_plist_dict(INFO).unwrap();
        let entitlements = Entitlements::parse(ENTITLEMENTS).unwrap();
        extract_capabilities4(&info, &entitlements)
    }

    #[test]
    fn extraction_reads_the_declared_surface() {
        let caps = caps();
        assert_eq!(caps.privacy.len(), 4);
        assert_eq!(
            caps.declaration(PrivacyService4::Camera).unwrap().purpose,
            "Scan codes"
        );
        assert!(!caps
            .declaration(PrivacyService4::Microphone)
            .unwrap()
            .is_promptable());
        assert_eq!(caps.app_groups.len(), 2);
        assert_eq!(caps.push_environment.as_deref(), Some("production"));
        assert!(caps.healthkit_entitled);
        assert_eq!(caps.icloud_containers, vec!["iCloud.com.spyboy.testapp"]);
        assert_eq!(caps.keychain_access_groups.len(), 1);
        assert_eq!(
            caps.permitted_task_identifiers,
            vec!["com.spyboy.testapp.refresh"]
        );
        assert!(caps.may_schedule_task("com.spyboy.testapp.refresh"));
        assert!(!caps.may_schedule_task("com.spyboy.other"));
        assert_eq!(caps.url_schemes(), vec!["spyboy"]);
        // Issues: blank microphone purpose, bad group id,
        // malformed domain, duplicate task identifier.
        assert!(caps.issues.contains(&CapabilityIssue4::EmptyPurpose {
            service: PrivacyService4::Microphone
        }));
        assert!(caps.issues.contains(&CapabilityIssue4::InvalidAppGroup {
            group_id: "com.spyboy.notagroup".to_string()
        }));
        assert!(caps
            .issues
            .contains(&CapabilityIssue4::MalformedAssociatedDomain {
                raw: "broken-entry".to_string()
            }));
        assert!(caps.issues.contains(&CapabilityIssue4::Duplicate {
            value: "com.spyboy.testapp.refresh".to_string()
        }));
        // HealthKit has a usage description, so no issue there.
        assert!(!caps
            .issues
            .contains(&CapabilityIssue4::HealthKitWithoutUsageDescription));
    }

    #[test]
    fn associated_domains_claim_hosts() {
        let caps = caps();
        assert!(caps.domain_claiming("example.com").is_some());
        assert!(caps.domain_claiming("EXAMPLE.COM").is_some());
        assert!(caps.domain_claiming("app.spyboy.dev").is_some());
        // The wildcard covers one label, not two, not none.
        assert!(caps.domain_claiming("a.b.spyboy.dev").is_none());
        assert!(caps.domain_claiming("spyboy.dev").is_none());
        assert!(caps.domain_claiming("other.com").is_none());
        assert!(app_group_id_is_valid("group.com.spyboy.shared"));
        assert!(!app_group_id_is_valid("com.spyboy.shared"));
        assert!(!app_group_id_is_valid("group."));
        assert!(!app_group_id_is_valid("group.com..spyboy"));
    }

    #[test]
    fn gates_allow_authorized_and_deny_the_rest() {
        let caps = caps();
        let mut grants = RuntimeGrants4::default();
        grants
            .authorized_services
            .insert(PrivacyService4::Camera);
        grants
            .authorized_services
            .insert(PrivacyService4::Microphone);
        grants.available_capabilities = vec!["arm64".to_string()];
        let report = evaluate_gates4(&caps, &grants);
        assert_eq!(report.allowed, vec![PrivacyService4::Camera]);
        assert!(report.denied.contains(&(
            PrivacyService4::Microphone,
            DenyReason4::EmptyPurpose
        )));
        assert!(report.denied.contains(&(
            PrivacyService4::PhotoLibrary,
            DenyReason4::NotAuthorized
        )));
        assert_eq!(report.unmet_capabilities, vec!["metal"]);
        assert!(!report.device_can_run());
        // Processing and remote-notification pass their gates;
        // location has no usage description, so it does not.
        assert!(report
            .allowed_background_modes
            .contains(&BackgroundMode::Processing));
        assert!(report
            .allowed_background_modes
            .contains(&BackgroundMode::RemoteNotification));
        assert!(!report
            .allowed_background_modes
            .contains(&BackgroundMode::Location));
        assert_eq!(
            gate_for4(&caps, &grants, PrivacyService4::Contacts),
            Err(DenyReason4::NotDeclared)
        );
        assert_eq!(gate_for4(&caps, &grants, PrivacyService4::Camera), Ok(()));
    }

    #[test]
    fn missing_entitlements_surface_issues() {
        let info = parse_plist_dict(INFO).unwrap();
        let caps = extract_capabilities4(&info, &Entitlements::default());
        assert!(caps
            .issues
            .contains(&CapabilityIssue4::RemoteNotificationWithoutPushEntitlement));
        assert!(!caps.healthkit_entitled);
        assert!(caps.app_groups.is_empty());
        let report = evaluate_gates4(&caps, &RuntimeGrants4::default());
        assert!(!report
            .allowed_background_modes
            .contains(&BackgroundMode::RemoteNotification));
    }
}
