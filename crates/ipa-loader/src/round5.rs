//! IPA loader round 5: the provisioning profile and the
//! signature's own entitlements, mapped to runtime grants.
//!
//! Round 4 reads what the app declares in Info.plist and a
//! caller-supplied entitlements set. This round reads the
//! two places the declarations actually live in a shipped
//! IPA: `embedded.mobileprovision`, a CMS-signed plist
//! whose XML payload carries the profile (name, team,
//! expiration, provisioned devices, and the entitlements
//! the profile grants), and the entitlements blob inside
//! the main executable's code signature, read through
//! macho-loader round 5's superblob parser. The profile
//! parser locates the plist payload inside the CMS wrapper
//! the way `security cms -D` surfaces it; the CMS chain is
//! not verified, matching the runtime's stance on
//! signatures (recorded, not trusted).
//!
//! `profile_grants5` then answers what the profile allows:
//! whether it is expired at a caller-supplied time, whether
//! a device UDID is provisioned (or the profile is a
//! wildcard/distribution profile with no device list),
//! whether the application identifier matches the app's
//! bundle id (exact or `TEAMID.*` wildcard), and the
//! entitlements the runtime may honor. `signature_report5`
//! ties the executable's CodeDirectory to the profile:
//! ident, team, adhoc/hardened-runtime flags, designated
//! requirement verdict, and whether every code page still
//! hashes to its slot.

use crate::extensions::Entitlements;
use crate::IpaError;
use app_environment::plist::{parse_plist_dict, PlistValue};
use macho_loader::round5::{
    designated_requirement_met5, image_superblob5, parse_code_directory5, parse_requirements5,
    sha256_5, verify_all_code_pages5, RequirementContext5, CSSLOT_CODEDIRECTORY,
    CSSLOT_REQUIREMENTS,
};

fn get<'a>(dict: &'a [(String, PlistValue)], key: &str) -> Option<&'a PlistValue> {
    dict.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn get_string(dict: &[(String, PlistValue)], key: &str) -> Option<String> {
    get(dict, key).and_then(|v| v.as_str()).map(str::to_string)
}

fn get_string_array(dict: &[(String, PlistValue)], key: &str) -> Vec<String> {
    match get(dict, key) {
        Some(PlistValue::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

/// Days since the Unix epoch for a civil date (Howard
/// Hinnant's algorithm), for plist date parsing.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp as i64 + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Parse an ISO-8601 plist date (`2027-01-15T12:00:00Z`)
/// to Unix seconds.
pub fn parse_plist_date5(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    let num = |from: usize, len: usize| -> Option<i64> {
        text.get(from..from + len)?.parse().ok()
    };
    let year = num(0, 4)?;
    let month = num(5, 2)? as u32;
    let day = num(8, 2)? as u32;
    let hour = num(11, 2)?;
    let minute = num(14, 2)?;
    let second = num(17, 2)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86400 + hour * 3600 + minute * 60 + second)
}

/// A parsed `embedded.mobileprovision`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProvisioningProfile5 {
    pub name: String,
    pub team_id: Option<String>,
    pub team_name: Option<String>,
    pub app_id_name: Option<String>,
    /// `ExpirationDate` as Unix seconds, when parseable.
    pub expiration_unix: Option<i64>,
    pub creation_unix: Option<i64>,
    /// Provisioned device UDIDs; empty for distribution
    /// profiles.
    pub provisioned_devices: Vec<String>,
    /// `ProvisionsAllDevices` (enterprise).
    pub provisions_all_devices: bool,
    /// The profile's `Entitlements` dict.
    pub entitlements: Vec<(String, PlistValue)>,
}

impl ProvisioningProfile5 {
    /// The `application-identifier` entitlement
    /// (`TEAMID.bundle.id` or `TEAMID.*`).
    pub fn application_identifier(&self) -> Option<String> {
        get_string(&self.entitlements, "application-identifier")
    }

    pub fn aps_environment(&self) -> Option<String> {
        get_string(&self.entitlements, "aps-environment")
    }

    pub fn app_groups(&self) -> Vec<String> {
        get_string_array(&self.entitlements, "com.apple.security.application-groups")
    }

    pub fn keychain_groups(&self) -> Vec<String> {
        get_string_array(&self.entitlements, "keychain-access-groups")
    }

    pub fn get_task_allow(&self) -> bool {
        matches!(get(&self.entitlements, "get-task-allow"), Some(PlistValue::Bool(true)))
    }

    /// True when the profile's application identifier is a
    /// wildcard (`TEAMID.*`).
    pub fn is_wildcard(&self) -> bool {
        self.application_identifier()
            .map(|id| id.ends_with(".*"))
            .unwrap_or(false)
    }
}

/// Locate the plist XML payload inside a CMS-signed
/// profile and parse it. The payload runs from `<?xml`
/// (or `<plist`) to `</plist>`.
pub fn extract_profile_plist5(bytes: &[u8]) -> Result<String, IpaError> {
    let text = String::from_utf8_lossy(bytes);
    let start = text
        .find("<?xml")
        .or_else(|| text.find("<plist"))
        .ok_or_else(|| IpaError::InvalidPlist("no plist payload in profile".to_string()))?;
    let end = text[start..]
        .find("</plist>")
        .map(|i| start + i + "</plist>".len())
        .ok_or_else(|| IpaError::InvalidPlist("plist payload unterminated".to_string()))?;
    Ok(text[start..end].to_string())
}

/// Parse a provisioning profile from its raw bytes.
pub fn parse_provisioning5(bytes: &[u8]) -> Result<ProvisioningProfile5, IpaError> {
    let plist_text = extract_profile_plist5(bytes)?;
    let dict = parse_plist_dict(&plist_text)
        .map_err(|e| IpaError::InvalidPlist(e.to_string()))?;
    let entitlements = match get(&dict, "Entitlements") {
        Some(PlistValue::Dict(entries)) => entries.clone(),
        _ => Vec::new(),
    };
    Ok(ProvisioningProfile5 {
        name: get_string(&dict, "Name").unwrap_or_default(),
        team_id: get_string_array(&dict, "TeamIdentifier").into_iter().next(),
        team_name: get_string(&dict, "TeamName"),
        app_id_name: get_string(&dict, "AppIDName"),
        expiration_unix: get_string(&dict, "ExpirationDate")
            .and_then(|s| parse_plist_date5(&s)),
        creation_unix: get_string(&dict, "CreationDate")
            .and_then(|s| parse_plist_date5(&s)),
        provisioned_devices: get_string_array(&dict, "ProvisionedDevices"),
        provisions_all_devices: matches!(
            get(&dict, "ProvisionsAllDevices"),
            Some(PlistValue::Bool(true))
        ),
        entitlements,
    })
}

/// Why a profile does or does not cover an install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileVerdict5 {
    /// The profile covers this bundle id and device.
    Covered,
    /// Past `ExpirationDate`.
    Expired,
    /// The bundle id does not match the application
    /// identifier.
    BundleIdMismatch,
    /// The device is not in `ProvisionedDevices`.
    DeviceNotProvisioned,
    /// No application identifier to match against.
    MissingApplicationId,
}

/// What a profile grants at a moment in time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileGrants5 {
    pub verdict: ProfileVerdict5,
    /// Seconds until expiration (negative when expired).
    pub seconds_remaining: Option<i64>,
    pub aps_environment: Option<String>,
    pub app_groups: Vec<String>,
    pub keychain_groups: Vec<String>,
    pub get_task_allow: bool,
    pub wildcard: bool,
}

/// Whether `application-identifier` (`TEAMID.bundle.id` or
/// `TEAMID.*`) covers `bundle_id`.
pub fn application_id_covers5(application_id: &str, bundle_id: &str) -> bool {
    let Some((_, app_part)) = application_id.split_once('.') else {
        return false;
    };
    if app_part == "*" {
        return true;
    }
    if let Some(prefix) = app_part.strip_suffix(".*") {
        return bundle_id == prefix || bundle_id.starts_with(&format!("{prefix}."));
    }
    app_part == bundle_id
}

/// Evaluate a profile for a bundle id on a device at
/// `now_unix`. Distribution profiles (no device list, not
/// enterprise) cover any device; development profiles
/// cover only listed UDIDs.
pub fn profile_grants5(
    profile: &ProvisioningProfile5,
    bundle_id: &str,
    device_udid: Option<&str>,
    now_unix: i64,
) -> ProfileGrants5 {
    let seconds_remaining = profile.expiration_unix.map(|exp| exp - now_unix);
    let verdict = if seconds_remaining.map(|s| s <= 0).unwrap_or(false) {
        ProfileVerdict5::Expired
    } else {
        match profile.application_identifier() {
            None => ProfileVerdict5::MissingApplicationId,
            Some(app_id) if !application_id_covers5(&app_id, bundle_id) => {
                ProfileVerdict5::BundleIdMismatch
            }
            Some(_) => {
                let device_ok = profile.provisions_all_devices
                    || profile.provisioned_devices.is_empty()
                    || device_udid
                        .map(|udid| profile.provisioned_devices.iter().any(|d| d == udid))
                        .unwrap_or(false);
                if device_ok {
                    ProfileVerdict5::Covered
                } else {
                    ProfileVerdict5::DeviceNotProvisioned
                }
            }
        }
    };
    ProfileGrants5 {
        verdict,
        seconds_remaining,
        aps_environment: profile.aps_environment(),
        app_groups: profile.app_groups(),
        keychain_groups: profile.keychain_groups(),
        get_task_allow: profile.get_task_allow(),
        wildcard: profile.is_wildcard(),
    }
}

/// The entitlements embedded in an executable's code
/// signature, parsed. `None` when the image is unsigned
/// or carries no entitlements blob.
pub fn signature_entitlements5(executable: &[u8]) -> Result<Option<Entitlements>, IpaError> {
    let Some(superblob) = image_superblob5(executable)
        .map_err(|e| IpaError::InvalidPlist(format!("signature unreadable: {e}")))?
    else {
        return Ok(None);
    };
    let Some(blob) = superblob.entitlements(executable) else {
        return Ok(None);
    };
    // Entitlements blob: 8-byte header, then the plist
    // (XML form; DER form is reported, not decoded).
    let payload = &blob[8.min(blob.len())..];
    let text = String::from_utf8_lossy(payload);
    if !text.contains("<plist") {
        return Ok(None);
    }
    Ok(Some(Entitlements::parse(&text)?))
}

/// A signing report for one executable image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureReport5 {
    pub signed: bool,
    pub ident: Option<String>,
    pub team_id: Option<String>,
    pub adhoc: bool,
    pub hardened_runtime: bool,
    pub library_validation: bool,
    pub code_slots: u32,
    /// First code page whose hash does not match, when the
    /// image bytes were available to check.
    pub first_bad_page: Option<u32>,
    /// Designated requirement verdict, when a requirements
    /// blob exists.
    pub designated_requirement_met: Option<bool>,
    pub entitlement_keys: Vec<String>,
}

/// Build the signing report for an executable: superblob,
/// CodeDirectory, page verification over the image bytes,
/// and the designated requirement evaluated against the
/// directory's own facts.
pub fn signature_report5(executable: &[u8]) -> Result<SignatureReport5, IpaError> {
    let Some(superblob) = image_superblob5(executable)
        .map_err(|e| IpaError::InvalidPlist(format!("signature unreadable: {e}")))?
    else {
        return Ok(SignatureReport5 {
            signed: false,
            ident: None,
            team_id: None,
            adhoc: false,
            hardened_runtime: false,
            library_validation: false,
            code_slots: 0,
            first_bad_page: None,
            designated_requirement_met: None,
            entitlement_keys: Vec::new(),
        });
    };
    let cd_blob = superblob
        .blob(executable, CSSLOT_CODEDIRECTORY)
        .ok_or_else(|| IpaError::InvalidPlist("signature has no CodeDirectory".to_string()))?;
    let cd = parse_code_directory5(cd_blob)
        .map_err(|e| IpaError::InvalidPlist(format!("CodeDirectory unreadable: {e}")))?;
    let first_bad_page = verify_all_code_pages5(&cd, cd_blob, executable)
        .map_err(|e| IpaError::InvalidPlist(format!("page verification failed: {e}")))?;
    let entitlement_keys = signature_entitlements5(executable)?
        .map(|e| e.keys().iter().map(|k| k.to_string()).collect::<Vec<_>>())
        .unwrap_or_default();
    let designated_requirement_met = match superblob.blob(executable, CSSLOT_REQUIREMENTS) {
        Some(req_blob) => {
            let requirements = parse_requirements5(req_blob)
                .map_err(|e| IpaError::InvalidPlist(format!("requirements unreadable: {e}")))?;
            let ctx = RequirementContext5 {
                ident: cd.ident.clone(),
                apple_anchor: false,
                apple_generic_anchor: false,
                platform: cd.platform,
                entitlement_keys: entitlement_keys.clone(),
                cd_hash: Some(sha256_5(cd_blob)),
            };
            designated_requirement_met5(&requirements, &ctx)
                .map_err(|e| IpaError::InvalidPlist(format!("requirement eval failed: {e}")))?
        }
        None => None,
    };
    Ok(SignatureReport5 {
        signed: true,
        ident: Some(cd.ident.clone()),
        team_id: cd.team_id.clone(),
        adhoc: cd.is_adhoc(),
        hardened_runtime: cd.has_hardened_runtime(),
        library_validation: cd.flags & macho_loader::round5::CS_REQUIRE_LV != 0,
        code_slots: cd.n_code_slots,
        first_bad_page,
        designated_requirement_met,
        entitlement_keys,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile_bytes() -> Vec<u8> {
        let plist = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
<key>Name</key><string>Example Development</string>
<key>TeamIdentifier</key><array><string>ABCDE12345</string></array>
<key>TeamName</key><string>Example Inc</string>
<key>AppIDName</key><string>Example App</string>
<key>CreationDate</key><string>2026-01-01T00:00:00Z</string>
<key>ExpirationDate</key><string>2027-01-01T00:00:00Z</string>
<key>ProvisionedDevices</key><array><string>00008101-0011223344556677</string><string>00008101-8899AABBCCDDEEFF</string></array>
<key>Entitlements</key>
<dict>
<key>application-identifier</key><string>ABCDE12345.com.example.app</string>
<key>aps-environment</key><string>development</string>
<key>com.apple.security.application-groups</key><array><string>group.com.example.app</string></array>
<key>keychain-access-groups</key><array><string>ABCDE12345.com.example.app</string></array>
<key>get-task-allow</key><true/>
</dict>
</dict>
</plist>"#;
        // CMS wrapper junk around the payload.
        let mut bytes = vec![0x30, 0x82, 0x10, 0x00, 0x06, 0x09, 0x2a];
        bytes.extend_from_slice(plist.as_bytes());
        bytes.extend_from_slice(&[0x31, 0x82, 0x02, 0x00]);
        bytes
    }

    #[test]
    fn profile_parses_through_cms_wrapper() {
        let profile = parse_provisioning5(&profile_bytes()).unwrap();
        assert_eq!(profile.name, "Example Development");
        assert_eq!(profile.team_id.as_deref(), Some("ABCDE12345"));
        assert_eq!(profile.provisioned_devices.len(), 2);
        assert_eq!(
            profile.application_identifier().as_deref(),
            Some("ABCDE12345.com.example.app")
        );
        assert!(profile.get_task_allow());
        assert_eq!(profile.app_groups(), vec!["group.com.example.app"]);
        // 2027-01-01T00:00:00Z
        assert_eq!(profile.expiration_unix, Some(1_798_761_600));
        assert_eq!(parse_plist_date5("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_plist_date5("2000-02-29T12:00:00Z"), Some(951_825_600));
    }

    #[test]
    fn profile_grants_cover_matching_install() {
        let profile = parse_provisioning5(&profile_bytes()).unwrap();
        let now = 1_767_225_600; // 2026-01-01
        let grants = profile_grants5(
            &profile,
            "com.example.app",
            Some("00008101-0011223344556677"),
            now,
        );
        assert_eq!(grants.verdict, ProfileVerdict5::Covered);
        assert_eq!(grants.seconds_remaining, Some(31_536_000));
        assert_eq!(grants.aps_environment.as_deref(), Some("development"));
        assert!(grants.get_task_allow);
        assert!(!grants.wildcard);

        let wrong_device = profile_grants5(&profile, "com.example.app", Some("0000-XXXX"), now);
        assert_eq!(wrong_device.verdict, ProfileVerdict5::DeviceNotProvisioned);

        let wrong_bundle = profile_grants5(
            &profile,
            "com.other.app",
            Some("00008101-0011223344556677"),
            now,
        );
        assert_eq!(wrong_bundle.verdict, ProfileVerdict5::BundleIdMismatch);

        let expired = profile_grants5(
            &profile,
            "com.example.app",
            Some("00008101-0011223344556677"),
            1_798_761_600,
        );
        assert_eq!(expired.verdict, ProfileVerdict5::Expired);
    }

    #[test]
    fn wildcard_application_id_covers_sub_bundles() {
        assert!(application_id_covers5("ABCDE12345.*", "com.anything.app"));
        assert!(application_id_covers5("ABCDE12345.com.example.*", "com.example.app"));
        assert!(application_id_covers5("ABCDE12345.com.example.*", "com.example"));
        assert!(!application_id_covers5("ABCDE12345.com.example.*", "com.examplex.app"));
        assert!(application_id_covers5("ABCDE12345.com.example.app", "com.example.app"));
        assert!(!application_id_covers5("ABCDE12345.com.example.app", "com.example.app2"));
        assert!(!application_id_covers5("nodot", "com.example.app"));
    }

    #[test]
    fn profile_without_payload_is_an_error() {
        assert!(parse_provisioning5(b"\x30\x82\x00\x00").is_err());
        assert!(extract_profile_plist5(b"no plist here").is_err());
    }
}
