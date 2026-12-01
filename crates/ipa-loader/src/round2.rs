//! IPA loader round 2: thinning selection, ODR prefetch order,
//! extension-point validation, entitlement checks, and the
//! shortcut / activity declarations from the app Info.plist.
//!
//! Milestone 42 parses thinning catalogs, ODR tags, extensions,
//! and entitlements. This module answers the questions an app
//! install asks next: which single slice does this device take,
//! what downloads first, is this extension point one the system
//! knows, and what does the app claim it can do.

use crate::extensions::{AppExtension, Entitlements};
use crate::odr::{OdrTag, OnDemandResourceManager};
use crate::thinning::{DeviceSpec, ThinningCatalog};
use crate::IpaError;
use app_environment::plist::PlistValue;

/// Pick the one slice a device downloads. Among the slices
/// `ThinningCatalog::select` keeps, the best is the newest
/// minimum iOS the device still satisfies, breaking ties by
/// the largest slice (the most complete asset variant).
pub struct ThinningSelector;

impl ThinningSelector {
    pub fn select_best<'a>(
        catalog: &'a ThinningCatalog,
        device: &DeviceSpec,
    ) -> Option<&'a crate::thinning::AppSlice> {
        catalog
            .select(device)
            .into_iter()
            .max_by(|a, b| {
                a.min_ios
                    .cmp(&b.min_ios)
                    .then(a.size_bytes.cmp(&b.size_bytes))
            })
    }

    /// Bytes the device downloads, and bytes it drops, for the
    /// best slice only.
    pub fn best_sizes(catalog: &ThinningCatalog, device: &DeviceSpec) -> (u64, u64) {
        let total: u64 = catalog.slices().iter().map(|s| s.size_bytes).sum();
        match Self::select_best(catalog, device) {
            Some(best) => (best.size_bytes, total - best.size_bytes),
            None => (0, total),
        }
    }
}

/// Prefetch order for on-demand resources: biggest tags first,
/// so a slow download starts on the bytes that take longest.
/// Ties break by tag name so the order is stable.
pub struct OdrPrefetch;

impl OdrPrefetch {
    pub fn prefetch_order(tags: &[OdrTag]) -> Vec<&OdrTag> {
        let mut ordered: Vec<&OdrTag> = tags.iter().collect();
        ordered.sort_by(|a, b| {
            b.size_bytes.cmp(&a.size_bytes).then(a.name.cmp(&b.name))
        });
        ordered
    }

    pub fn total_bytes(tags: &[OdrTag]) -> u64 {
        tags.iter().map(|tag| tag.size_bytes).sum()
    }

    pub fn pending_bytes(manager: &OnDemandResourceManager, tags: &[OdrTag]) -> u64 {
        tags.iter()
            .filter(|tag| !manager.is_downloaded(&tag.name))
            .map(|tag| tag.size_bytes)
            .sum()
    }
}

/// Extension points the system knows. An extension whose point
/// is not in this list is rejected: the host would have nothing
/// to run it as.
pub const KNOWN_EXTENSION_POINTS: &[&str] = &[
    "com.apple.widgetkit-extension",
    "com.apple.share-services",
    "com.apple.services",
    "com.apple.ui-services",
    "com.apple.photo-editing",
    "com.apple.keyboard-service",
    "com.apple.usernotifications.service",
    "com.apple.usernotifications.content-extension",
    "com.apple.intents-service",
    "com.apple.intents-ui-service",
    "com.apple.appintents-extension",
    "com.apple.fileprovider-nonui",
    "com.apple.fileprovider-ui",
    "com.apple.callkit.call-directory",
    "com.apple.networkextension.packet-tunnel",
    "com.apple.networkextension.dns-proxy",
    "com.apple.networkextension.app-proxy",
    "com.apple.broadcast-services-upload",
    "com.apple.identitylookup.message-filter",
    "com.apple.Safari.content-blocker",
    "com.apple.Safari.web-extension",
    "com.apple.spotlight.index",
    "com.apple.watchkit",
    "com.apple.message-payload-provider",
    "com.apple.authentication-services-credential-provider",
    "com.apple.accessory-setup",
    "com.apple.device-activity.monitor",
    "com.apple.classkit.context",
];

pub struct ExtensionValidator;

impl ExtensionValidator {
    pub fn is_known(point: &str) -> bool {
        KNOWN_EXTENSION_POINTS.contains(&point)
    }

    /// An extension is usable when its point is known, its
    /// binary parses as a Mach-O, and it has a bundle id.
    pub fn validate(ext: &AppExtension) -> Result<(), IpaError> {
        let Some(point) = ext.extension_point.as_deref() else {
            return Err(IpaError::InvalidPlist(format!(
                "extension {} has no extension point",
                ext.name
            )));
        };
        if !Self::is_known(point) {
            return Err(IpaError::InvalidPlist(format!(
                "unknown extension point {point}"
            )));
        }
        if !ext.binary_is_macho {
            return Err(IpaError::InvalidPlist(format!(
                "extension {} binary is not a Mach-O",
                ext.name
            )));
        }
        if ext.bundle_id.is_none() {
            return Err(IpaError::InvalidPlist(format!(
                "extension {} has no bundle identifier",
                ext.name
            )));
        }
        Ok(())
    }
}

/// Capability checks over parsed entitlements. The values are
/// claims from the bundle-side plist; nothing here verifies a
/// signature, and a missing entitlement is a plain absence.
pub struct EntitlementsCheck;

impl EntitlementsCheck {
    pub fn application_identifier(ent: &Entitlements) -> Option<&str> {
        ent.string_value("application-identifier")
    }

    pub fn aps_environment(ent: &Entitlements) -> Option<&str> {
        ent.string_value("aps-environment")
    }

    pub fn get_task_allow(ent: &Entitlements) -> bool {
        ent.bool_value("get-task-allow").unwrap_or(false)
    }

    pub fn app_groups(ent: &Entitlements) -> Vec<String> {
        ent.array_strings("com.apple.security.application-groups")
    }

    pub fn associated_domains(ent: &Entitlements) -> Vec<String> {
        ent.array_strings("com.apple.developer.associated-domains")
    }

    pub fn keychain_access_groups(ent: &Entitlements) -> Vec<String> {
        ent.array_strings("keychain-access-groups")
    }
}

/// One `UIApplicationShortcutItem` from the app Info.plist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutItem {
    pub item_type: String,
    pub title: String,
    pub subtitle: Option<String>,
}

fn dict_get<'a>(dict: &'a [(String, PlistValue)], key: &str) -> Option<&'a PlistValue> {
    dict.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// Shortcut items declared in the app Info.plist. Items
/// without a type or a title are skipped, not fatal.
pub fn shortcut_items(info: &[(String, PlistValue)]) -> Vec<ShortcutItem> {
    let Some(PlistValue::Array(items)) = dict_get(info, "UIApplicationShortcutItems") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let PlistValue::Dict(dict) = item else {
            continue;
        };
        let (Some(item_type), Some(title)) = (
            dict_get(dict, "UIApplicationShortcutItemType").and_then(|v| v.as_str()),
            dict_get(dict, "UIApplicationShortcutItemTitle").and_then(|v| v.as_str()),
        ) else {
            continue;
        };
        out.push(ShortcutItem {
            item_type: item_type.to_string(),
            title: title.to_string(),
            subtitle: dict_get(dict, "UIApplicationShortcutItemSubtitle")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
        });
    }
    out
}

/// Activity types the app declares for Handoff and Spotlight.
pub fn activity_types(info: &[(String, PlistValue)]) -> Vec<String> {
    match dict_get(info, "NSUserActivityTypes") {
        Some(PlistValue::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thinning::{AppSlice, DeviceFamily, SliceArch};
    use crate::{parse_ipa, IpaArchive};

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

    /// Minimal stored-entry zip, same shape as the loader tests.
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
	<key>UIApplicationShortcutItems</key>
	<array>
		<dict>
			<key>UIApplicationShortcutItemType</key>
			<string>com.spyboy.testapp.new</string>
			<key>UIApplicationShortcutItemTitle</key>
			<string>New</string>
			<key>UIApplicationShortcutItemSubtitle</key>
			<string>Start fresh</string>
		</dict>
		<dict>
			<key>UIApplicationShortcutItemType</key>
			<string>com.spyboy.testapp.open</string>
			<key>UIApplicationShortcutItemTitle</key>
			<string>Open</string>
		</dict>
	</array>
	<key>NSUserActivityTypes</key>
	<array>
		<string>com.spyboy.testapp.view</string>
		<string>com.spyboy.testapp.edit</string>
	</array>
</dict>
</plist>
"#;

    const ENTITLEMENTS_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>application-identifier</key>
	<string>TEAMID.com.spyboy.testapp</string>
	<key>aps-environment</key>
	<string>development</string>
	<key>get-task-allow</key>
	<true/>
	<key>com.apple.security.application-groups</key>
	<array>
		<string>group.com.spyboy.testapp</string>
	</array>
	<key>com.apple.developer.associated-domains</key>
	<array>
		<string>applinks:spytube.in</string>
	</array>
</dict>
</plist>
"#;

    const WIDGET_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleIdentifier</key>
	<string>com.spyboy.testapp.widget</string>
	<key>CFBundleName</key>
	<string>TestWidget</string>
	<key>NSExtension</key>
	<dict>
		<key>NSExtensionPointIdentifier</key>
		<string>com.apple.widgetkit-extension</string>
	</dict>
</dict>
</plist>
"#;

    const ODR_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>level-1</key>
	<dict>
		<key>size</key>
		<integer>300</integer>
		<key>files</key>
		<array>
			<string>level1.dat</string>
		</array>
	</dict>
	<key>level-2</key>
	<dict>
		<key>size</key>
		<integer>100</integer>
		<key>files</key>
		<array>
			<string>level2.dat</string>
		</array>
	</dict>
</dict>
</plist>
"#;

    const REAL_MACHO: &[u8] = include_bytes!("../../../tests/fixtures/real-arm64-macho");

    fn rich_ipa_bytes() -> Vec<u8> {
        build_zip(&[
            ("Payload/TestApp.app/TestApp", REAL_MACHO),
            ("Payload/TestApp.app/Info.plist", INFO_PLIST.as_bytes()),
            (
                "Payload/TestApp.app/Entitlements.plist",
                ENTITLEMENTS_PLIST.as_bytes(),
            ),
            (
                "Payload/TestApp.app/PlugIns/TestWidget.appex/TestWidget",
                REAL_MACHO,
            ),
            (
                "Payload/TestApp.app/PlugIns/TestWidget.appex/Info.plist",
                WIDGET_PLIST.as_bytes(),
            ),
            (
                "Payload/TestApp.app/OnDemandResources.plist",
                ODR_PLIST.as_bytes(),
            ),
        ])
    }

    #[test]
    fn thinning_selector_picks_newest_compatible_slice() {
        let catalog = ThinningCatalog::new(vec![
            AppSlice::new("iphone-16", DeviceFamily::IPhone, SliceArch::Arm64, (16, 0), 100),
            AppSlice::new("iphone-18", DeviceFamily::IPhone, SliceArch::Arm64, (18, 0), 200),
            AppSlice::new("iphone-19", DeviceFamily::IPhone, SliceArch::Arm64, (19, 0), 300),
            AppSlice::new("ipad-18", DeviceFamily::IPad, SliceArch::Arm64, (18, 0), 400),
        ]);
        let device = DeviceSpec::iphone_18();
        let best = ThinningSelector::select_best(&catalog, &device).expect("a slice fits");
        assert_eq!(best.id, "iphone-18");
        assert_eq!(ThinningSelector::best_sizes(&catalog, &device), (200, 800));
        assert!(ThinningSelector::select_best(
            &catalog,
            &DeviceSpec::new(DeviceFamily::IPhone, SliceArch::Arm64, (15, 0))
        )
        .is_none());
    }

    #[test]
    fn odr_prefetch_orders_biggest_first() {
        let tags = vec![
            OdrTag::new("small", 100, vec!["a".to_string()]),
            OdrTag::new("big", 300, vec!["b".to_string()]),
            OdrTag::new("mid", 200, vec!["c".to_string()]),
        ];
        let order = OdrPrefetch::prefetch_order(&tags);
        assert_eq!(order[0].name, "big");
        assert_eq!(order[1].name, "mid");
        assert_eq!(order[2].name, "small");
        assert_eq!(OdrPrefetch::total_bytes(&tags), 600);
        let manager = OnDemandResourceManager::new(tags.clone());
        assert_eq!(OdrPrefetch::pending_bytes(&manager, &tags), 600);
    }

    #[test]
    fn rich_ipa_parses_extensions_entitlements_and_odr() {
        let parsed = parse_ipa(&rich_ipa_bytes()).expect("rich ipa parses");
        assert_eq!(parsed.extensions.len(), 1);
        assert_eq!(
            parsed.extensions[0].extension_point.as_deref(),
            Some("com.apple.widgetkit-extension")
        );
        assert!(parsed.extensions[0].binary_is_macho);
        assert_eq!(parsed.entitlements.keys().len(), 5);
        assert_eq!(parsed.odr_tags.len(), 2);
    }

    #[test]
    fn extension_validator_accepts_known_point() {
        let parsed = parse_ipa(&rich_ipa_bytes()).expect("rich ipa parses");
        assert!(ExtensionValidator::validate(&parsed.extensions[0]).is_ok());
        assert!(ExtensionValidator::is_known("com.apple.widgetkit-extension"));
        assert!(!ExtensionValidator::is_known("com.apple.made-up"));
    }

    #[test]
    fn extension_validator_rejects_unknown_point() {
        let mut ext = parse_ipa(&rich_ipa_bytes())
            .expect("rich ipa parses")
            .extensions
            .into_iter()
            .next()
            .unwrap();
        ext.extension_point = Some("com.apple.made-up".to_string());
        assert!(ExtensionValidator::validate(&ext).is_err());
    }

    #[test]
    fn entitlements_check_reads_capabilities() {
        let parsed = parse_ipa(&rich_ipa_bytes()).expect("rich ipa parses");
        let ent = &parsed.entitlements;
        assert_eq!(
            EntitlementsCheck::application_identifier(ent),
            Some("TEAMID.com.spyboy.testapp")
        );
        assert_eq!(EntitlementsCheck::aps_environment(ent), Some("development"));
        assert!(EntitlementsCheck::get_task_allow(ent));
        assert_eq!(
            EntitlementsCheck::app_groups(ent),
            vec!["group.com.spyboy.testapp"]
        );
        assert_eq!(
            EntitlementsCheck::associated_domains(ent),
            vec!["applinks:spytube.in"]
        );
    }

    #[test]
    fn shortcut_items_and_activity_types_from_info_plist() {
        let archive = IpaArchive::open(rich_ipa_bytes()).expect("zip opens");
        let info = archive
            .read_required("Payload/TestApp.app/Info.plist")
            .expect("info plist present");
        let dict = app_environment::plist::parse_plist_dict(
            &String::from_utf8_lossy(&info),
        )
        .expect("info plist parses");
        let shortcuts = shortcut_items(&dict);
        assert_eq!(shortcuts.len(), 2);
        assert_eq!(shortcuts[0].item_type, "com.spyboy.testapp.new");
        assert_eq!(shortcuts[0].subtitle.as_deref(), Some("Start fresh"));
        assert_eq!(shortcuts[1].subtitle, None);
        assert_eq!(
            activity_types(&dict),
            vec!["com.spyboy.testapp.view", "com.spyboy.testapp.edit"]
        );
    }

    #[test]
    fn shortcut_items_empty_without_declaration() {
        assert!(shortcut_items(&[]).is_empty());
        assert!(activity_types(&[]).is_empty());
    }
}
