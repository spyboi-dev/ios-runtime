//! App extensions and entitlements inside an .ipa.
//!
//! App extensions live in `PlugIns/*.appex`: a bundle with its
//! own Info.plist (`NSExtension.NSExtensionPointIdentifier`
//! names the extension point, e.g. `com.apple.widgetkit-extension`)
//! and a Mach-O binary. The loader parses the extension's plist
//! and binary the same way it parses the main app, and records
//! which extension points the .ipa carries. It does not run
//! extension code; extension hosts are the app-extensions crate.
//!
//! Entitlements are the capabilities an app claims. A real app
//! carries them in its code signature; this loader reads the
//! bundle-side `Entitlements.plist` when one is present and
//! reports the capabilities it finds. No signature is verified.

use crate::{IpaArchive, IpaError};
use app_environment::plist::{parse_plist_dict, PlistValue};
use macho_parser::{MachOParser, Parser};

/// One app extension found in `PlugIns/*.appex`.
#[derive(Debug, Clone)]
pub struct AppExtension {
    /// Extension bundle name, e.g. `TestWidget.appex`.
    pub name: String,
    /// Zip path of the extension bundle.
    pub path: String,
    /// Extension point, e.g. `com.apple.widgetkit-extension`.
    /// None when the extension plist carries no point.
    pub extension_point: Option<String>,
    /// Bundle identifier of the extension, if its plist has one.
    pub bundle_id: Option<String>,
    /// True when the extension binary parses as a Mach-O.
    pub binary_is_macho: bool,
    /// True when the extension binary carries LC_CODE_SIGNATURE.
    pub code_signature_present: bool,
}

/// Scan an opened archive for app extensions and parse each
/// one's Info.plist and binary. Extensions whose binary is not
/// a Mach-O are reported with `binary_is_macho` false and do
/// not stop the scan.
pub fn find_extensions(archive: &IpaArchive, app_dir: &str) -> Result<Vec<AppExtension>, IpaError> {
    let mut out = Vec::new();
    for name in archive.names() {
        let Some(rest) = name.strip_prefix(app_dir) else {
            continue;
        };
        let Some(plug_rest) = rest.strip_prefix("PlugIns/") else {
            continue;
        };
        // PlugIns/<Name>.appex/<Name> is the extension binary.
        let Some((appex_dir, inner)) = plug_rest.split_once('/') else {
            continue;
        };
        if !appex_dir.ends_with(".appex") || inner.contains('/') {
            continue;
        }
        let stem = appex_dir.trim_end_matches(".appex");
        if inner != stem {
            continue;
        }
        let plist_path = format!("{app_dir}PlugIns/{appex_dir}/Info.plist");
        let (extension_point, bundle_id) = match archive.read(&plist_path)? {
            Some(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                match parse_plist_dict(&text) {
                    Ok(dict) => {
                        let point = dict
                            .iter()
                            .find(|(k, _)| k == "NSExtension")
                            .and_then(|(_, v)| v.dict_get("NSExtensionPointIdentifier"))
                            .and_then(|v| v.as_str().map(|s| s.to_string()));
                        let bundle_id = dict
                            .iter()
                            .find(|(k, _)| k == "CFBundleIdentifier")
                            .and_then(|(_, v)| v.as_str().map(|s| s.to_string()));
                        (point, bundle_id)
                    }
                    Err(_) => (None, None),
                }
            }
            None => (None, None),
        };
        let bytes = archive.read_required(name)?;
        let (binary_is_macho, code_signature_present) = match Parser::parse(&bytes) {
            Ok(parsed) => (
                true,
                parsed
                    .load_command_kinds
                    .contains(&crate::LC_CODE_SIGNATURE),
            ),
            Err(_) => (false, false),
        };
        out.push(AppExtension {
            name: appex_dir.to_string(),
            path: name.to_string(),
            extension_point,
            bundle_id,
            binary_is_macho,
            code_signature_present,
        });
    }
    Ok(out)
}

/// Entitlements parsed from a bundle-side `Entitlements.plist`.
/// Empty when the bundle carries none.
#[derive(Debug, Clone, Default)]
pub struct Entitlements {
    entries: Vec<(String, PlistValue)>,
}

impl Entitlements {
    /// Parse entitlements from plist text. An empty dict is a
    /// valid result; a malformed plist is an error.
    pub fn parse(text: &str) -> Result<Self, IpaError> {
        let entries = parse_plist_dict(text).map_err(|e| IpaError::InvalidPlist(e.to_string()))?;
        Ok(Self { entries })
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn keys(&self) -> Vec<&str> {
        self.entries.iter().map(|(k, _)| k.as_str()).collect()
    }

    pub fn value(&self, key: &str) -> Option<&PlistValue> {
        self.entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    /// True when the entitlement is present and, for a bool,
    /// true. A present non-bool value counts as granted.
    pub fn has_capability(&self, key: &str) -> bool {
        match self.value(key) {
            Some(PlistValue::Bool(b)) => *b,
            Some(_) => true,
            None => false,
        }
    }

    pub fn bool_value(&self, key: &str) -> Option<bool> {
        self.value(key).and_then(|v| v.as_bool())
    }

    pub fn string_value(&self, key: &str) -> Option<&str> {
        self.value(key).and_then(|v| v.as_str())
    }

    pub fn array_strings(&self, key: &str) -> Vec<String> {
        match self.value(key) {
            Some(PlistValue::Array(items)) => items
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// Read `Entitlements.plist` from the app bundle when present.
/// Missing file means no entitlements, not an error.
pub fn read_entitlements(archive: &IpaArchive, app_dir: &str) -> Result<Entitlements, IpaError> {
    let path = format!("{app_dir}Entitlements.plist");
    match archive.read(&path)? {
        Some(bytes) => Entitlements::parse(&String::from_utf8_lossy(&bytes)),
        None => Ok(Entitlements::default()),
    }
}

/// Read on-demand resource tags from `OnDemandResources.plist`
/// in the app bundle when present. The plist maps a tag name to
/// a dict with `size` (integer bytes) and `files` (array of
/// strings). Missing file means no tags.
pub fn read_odr_tags(archive: &IpaArchive, app_dir: &str) -> Result<Vec<crate::odr::OdrTag>, IpaError> {
    let path = format!("{app_dir}OnDemandResources.plist");
    let Some(bytes) = archive.read(&path)? else {
        return Ok(Vec::new());
    };
    let dict = parse_plist_dict(&String::from_utf8_lossy(&bytes))
        .map_err(|e| IpaError::InvalidPlist(e.to_string()))?;
    let mut tags = Vec::new();
    for (name, value) in &dict {
        let size = value
            .dict_get("size")
            .and_then(|v| v.as_int())
            .unwrap_or(0) as u64;
        let files = match value.dict_get("files") {
            Some(PlistValue::Array(items)) => items
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect(),
            _ => Vec::new(),
        };
        tags.push(crate::odr::OdrTag::new(name, size, files));
    }
    Ok(tags)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTITLEMENTS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>application-identifier</key>
    <string>TEAMID.com.spyboy.testapp</string>
    <key>com.apple.developer.associated-domains</key>
    <array>
        <string>applinks:example.com</string>
        <string>applinks:spyboy.dev</string>
    </array>
    <key>get-task-allow</key>
    <true/>
    <key>com.apple.developer.push-notifications</key>
    <false/>
</dict>
</plist>
"#;

    #[test]
    fn entitlements_parse_and_check() {
        let ent = Entitlements::parse(ENTITLEMENTS).unwrap();
        assert!(!ent.is_empty());
        assert_eq!(
            ent.string_value("application-identifier"),
            Some("TEAMID.com.spyboy.testapp")
        );
        assert!(ent.has_capability("get-task-allow"));
        assert!(!ent.has_capability("com.apple.developer.push-notifications"));
        assert!(!ent.has_capability("com.apple.developer.healthkit"));
        assert_eq!(
            ent.array_strings("com.apple.developer.associated-domains"),
            vec!["applinks:example.com".to_string(), "applinks:spyboy.dev".to_string()]
        );
        assert_eq!(ent.bool_value("get-task-allow"), Some(true));
    }

    #[test]
    fn entitlements_empty_when_no_entries() {
        let ent = Entitlements::parse("<plist version=\"1.0\"><dict></dict></plist>").unwrap();
        assert!(ent.is_empty());
        assert!(!ent.has_capability("anything"));
    }
}
