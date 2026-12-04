//! IPA round 12: Watch pairing compatibility.
//!
//! Round 8 discovers the Watch bundles inside an archive
//! and checks their bundle-identifier pairing. Discovery
//! says the bundles exist; it does not say whether the
//! pair can actually install and sync on a real
//! iPhone/Watch pair. That verdict needs facts round 8
//! does not carry: the two apps' marketing versions and
//! builds (App Store submission requires the watch app's
//! version to match its companion's), the watch app's
//! minimum watchOS against the paired iPhone's iOS
//! (watchOS 10 pairs only with iOS 17 and later, and so
//! on down the line), whether the watch app runs
//! independently of its companion
//! (`WKRunsIndependentlyOfCompanionApp`) and what that
//! forbids (a legacy WatchKit 1 app cannot), the shared
//! app groups and keychain groups both sides must be
//! entitled to before data can move between them, and
//! which extension points a watch app may carry at its
//! deployment floor (WidgetKit complications need
//! watchOS 9; a modern single-bundle watch app has no
//! separate WatchKit extension).
//!
//! `assess_watch_pairing12` takes round 8's report plus
//! caller-supplied pairing facts and a policy, and
//! collects every incompatibility instead of stopping at
//! the first. `required_ios_for_watchos12` encodes the
//! pairing matrix. `watch_pairing_facts12` reads the
//! version and independence facts out of Info.plist
//! dictionaries in the shape round 8 already parses.

use crate::round10::{BuildVersion10, Version10};
use crate::round8::{WatchBundleKind8, WatchReport8, WATCHKIT_EXTENSION_POINT8};
use app_environment::plist::PlistValue;
use std::collections::HashSet;

/// WidgetKit complication extension point.
pub const WIDGETKIT_EXTENSION_POINT12: &str = "com.apple.widgetkit-extension";
/// Intents extension point (Siri shortcuts on watch).
pub const INTENTS_EXTENSION_POINT12: &str = "com.apple.intents-service";
/// Notification content extension point.
pub const NOTIFICATION_CONTENT_POINT12: &str = "com.apple.usernotifications.content-extension";

/// The iOS release a watchOS release pairs with: watchOS
/// N requires iOS N+7 (watchOS 7 with iOS 14, watchOS 10
/// with iOS 17, watchOS 11 with iOS 18).
pub fn required_ios_for_watchos12(watchos: Version10) -> Version10 {
    Version10::new10(watchos.major + 7, 0, 0)
}

/// Pairing facts for the companion iOS app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompanionFacts12 {
    pub bundle_id: String,
    /// `CFBundleShortVersionString`.
    pub short_version: Option<Version10>,
    /// `CFBundleVersion`.
    pub build: Option<BuildVersion10>,
    pub minimum_ios: Option<Version10>,
    /// App-group identifiers from the entitlements.
    pub app_groups: Vec<String>,
    /// Expanded keychain access groups.
    pub keychain_groups: Vec<String>,
}

impl CompanionFacts12 {
    pub fn new12(bundle_id: &str) -> Self {
        Self {
            bundle_id: bundle_id.to_string(),
            short_version: None,
            build: None,
            minimum_ios: None,
            app_groups: Vec::new(),
            keychain_groups: Vec::new(),
        }
    }
}

/// Pairing facts for the watch app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchFacts12 {
    pub bundle_id: String,
    pub short_version: Option<Version10>,
    pub build: Option<BuildVersion10>,
    pub minimum_watchos: Option<Version10>,
    /// `WKRunsIndependentlyOfCompanionApp`.
    pub runs_independently: bool,
    pub app_groups: Vec<String>,
    pub keychain_groups: Vec<String>,
}

impl WatchFacts12 {
    pub fn new12(bundle_id: &str) -> Self {
        Self {
            bundle_id: bundle_id.to_string(),
            short_version: None,
            build: None,
            minimum_watchos: None,
            runs_independently: false,
            app_groups: Vec::new(),
            keychain_groups: Vec::new(),
        }
    }
}

/// The device pair the apps would install on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairingDevice12 {
    pub ios: Version10,
    pub watchos: Version10,
}

/// Pairing knobs; the defaults follow App Store and
/// pairing rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchPairingPolicy12 {
    /// The watch app's short version must equal the
    /// companion's (the submission rule).
    pub require_same_short_version: bool,
    /// Builds must also match exactly.
    pub require_same_build: bool,
    /// Lowest watchOS an independent watch app may
    /// deploy to (independence arrived with watchOS 7).
    pub independent_floor: Version10,
    /// Lowest watchOS a WidgetKit complication may
    /// deploy to (watchOS 9).
    pub widgetkit_floor: Version10,
    /// Every app group the watch app declares must also
    /// be entitled on the companion, or the shared
    /// container is one-sided.
    pub require_shared_app_groups: bool,
}

impl WatchPairingPolicy12 {
    pub fn standard12() -> Self {
        Self {
            require_same_short_version: true,
            require_same_build: false,
            independent_floor: Version10::new10(7, 0, 0),
            widgetkit_floor: Version10::new10(9, 0, 0),
            require_shared_app_groups: true,
        }
    }
}

impl Default for WatchPairingPolicy12 {
    fn default() -> Self {
        Self::standard12()
    }
}

/// One pairing incompatibility. Issues block the pair;
/// warnings (marked in the report) do not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchPairingIssue12 {
    /// Round 8 found no watch app to pair.
    NoWatchApp,
    /// Short versions differ (or one side declares none
    /// while the policy requires a match).
    ShortVersionMismatch {
        companion: Option<Version10>,
        watch: Option<Version10>,
    },
    /// Builds differ while the policy requires a match.
    BuildMismatch {
        companion: Option<BuildVersion10>,
        watch: Option<BuildVersion10>,
    },
    /// The watch build is older than the companion's:
    /// the pair ships a stale watch app.
    StaleWatchBuild {
        companion: BuildVersion10,
        watch: BuildVersion10,
    },
    /// The device's watchOS is below the watch app's
    /// floor.
    WatchOsBelowFloor { device: Version10, floor: Version10 },
    /// The device's iOS cannot pair with its watchOS.
    IosCannotPairWithWatchOs {
        ios: Version10,
        watchos: Version10,
        required_ios: Version10,
    },
    /// The device's iOS is below the companion's floor.
    IosBelowCompanionFloor { device: Version10, floor: Version10 },
    /// An independent watch app deploying below the
    /// independence floor.
    IndependentBelowFloor { floor: Version10, declared: Version10 },
    /// Independence declared on a legacy WatchKit 1 app.
    IndependentLegacyApp,
    /// A dependent watch app whose facts name a
    /// different companion than the report's.
    CompanionFactsMismatch { facts: String, report: String },
    /// An app group the watch app declares that the
    /// companion is not entitled to.
    AppGroupNotShared { group: String },
    /// An app-group identifier without the `group.`
    /// prefix.
    MalformedAppGroup { group: String, side: &'static str },
    /// A keychain group whose team prefix differs
    /// between the two sides.
    KeychainTeamMismatch { companion: String, watch: String },
    /// A keychain group the watch app declares that the
    /// companion does not, so items cannot sync.
    KeychainGroupNotShared { group: String },
    /// A modern single-bundle watch app carrying a
    /// separate WatchKit extension.
    ModernAppWithLegacyExtension { path: String },
    /// A legacy watch app with no WatchKit extension to
    /// run its code.
    LegacyAppWithoutExtension,
    /// A WidgetKit complication below its watchOS floor.
    WidgetKitBelowFloor { path: String, floor: Version10 },
    /// An extension point watch apps do not carry.
    UnknownExtensionPoint { path: String, point: String },
}

/// The pairing verdict for one companion/watch pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchPairingReport12 {
    pub issues: Vec<WatchPairingIssue12>,
    pub warnings: Vec<WatchPairingIssue12>,
    /// App groups both sides are entitled to, sorted.
    pub shared_app_groups: Vec<String>,
    /// Keychain groups both sides are entitled to, sorted.
    pub shared_keychain_groups: Vec<String>,
    /// The iOS release the watch app's floor pairs with.
    pub required_ios_for_watch_floor: Option<Version10>,
}

impl WatchPairingReport12 {
    pub fn is_compatible12(&self) -> bool {
        self.issues.is_empty()
    }
}

fn team_prefix12(group: &str) -> Option<&str> {
    let (prefix, _) = group.split_once('.')?;
    (prefix.len() == 10 && prefix.chars().all(|c| c.is_ascii_alphanumeric())).then_some(prefix)
}

fn shared12(a: &[String], b: &[String]) -> Vec<String> {
    let b_set: HashSet<&str> = b.iter().map(|s| s.as_str()).collect();
    let mut shared: Vec<String> = a
        .iter()
        .filter(|g| b_set.contains(g.as_str()))
        .cloned()
        .collect();
    shared.sort();
    shared.dedup();
    shared
}

/// Assess whether a discovered watch app can pair with
/// its companion on a device pair. `device` may be
/// `None` for a submission-time check, which skips the
/// device-floor rules and keeps the bundle rules.
pub fn assess_watch_pairing12(
    report: &WatchReport8,
    companion: &CompanionFacts12,
    watch: &WatchFacts12,
    device: Option<PairingDevice12>,
    policy: &WatchPairingPolicy12,
) -> WatchPairingReport12 {
    let mut issues: Vec<WatchPairingIssue12> = Vec::new();
    let mut warnings: Vec<WatchPairingIssue12> = Vec::new();

    let Some(watch_app) = report.watch_app8() else {
        issues.push(WatchPairingIssue12::NoWatchApp);
        return WatchPairingReport12 {
            issues,
            warnings,
            shared_app_groups: Vec::new(),
            shared_keychain_groups: Vec::new(),
            required_ios_for_watch_floor: watch
                .minimum_watchos
                .map(required_ios_for_watchos12),
        };
    };

    if companion.bundle_id != report.companion_bundle_id {
        issues.push(WatchPairingIssue12::CompanionFactsMismatch {
            facts: companion.bundle_id.clone(),
            report: report.companion_bundle_id.clone(),
        });
    }

    // Version synchronization.
    if policy.require_same_short_version && companion.short_version != watch.short_version {
        issues.push(WatchPairingIssue12::ShortVersionMismatch {
            companion: companion.short_version,
            watch: watch.short_version,
        });
    }
    match (&companion.build, &watch.build) {
        (Some(companion_build), Some(watch_build)) => {
            if policy.require_same_build && companion_build != watch_build {
                issues.push(WatchPairingIssue12::BuildMismatch {
                    companion: Some(companion_build.clone()),
                    watch: Some(watch_build.clone()),
                });
            } else if watch_build < companion_build {
                warnings.push(WatchPairingIssue12::StaleWatchBuild {
                    companion: companion_build.clone(),
                    watch: watch_build.clone(),
                });
            }
        }
        _ => {
            if policy.require_same_build {
                issues.push(WatchPairingIssue12::BuildMismatch {
                    companion: companion.build.clone(),
                    watch: watch.build.clone(),
                });
            }
        }
    }

    // Independence rules.
    if watch.runs_independently {
        if watch_app.wk_watchkit_app && !watch_app.wk_application {
            issues.push(WatchPairingIssue12::IndependentLegacyApp);
        }
        if let Some(floor) = watch.minimum_watchos {
            if floor < policy.independent_floor {
                issues.push(WatchPairingIssue12::IndependentBelowFloor {
                    floor: policy.independent_floor,
                    declared: floor,
                });
            }
        }
    }

    // Device floors and the pairing matrix.
    if let Some(device) = device {
        if let Some(floor) = watch.minimum_watchos {
            if device.watchos < floor {
                issues.push(WatchPairingIssue12::WatchOsBelowFloor {
                    device: device.watchos,
                    floor,
                });
            }
        }
        if let Some(floor) = companion.minimum_ios {
            if device.ios < floor {
                issues.push(WatchPairingIssue12::IosBelowCompanionFloor {
                    device: device.ios,
                    floor,
                });
            }
        }
        let required = required_ios_for_watchos12(device.watchos);
        if device.ios < required {
            issues.push(WatchPairingIssue12::IosCannotPairWithWatchOs {
                ios: device.ios,
                watchos: device.watchos,
                required_ios: required,
            });
        }
    }

    // Shared containers and keychain.
    for group in &companion.app_groups {
        if !group.starts_with("group.") {
            issues.push(WatchPairingIssue12::MalformedAppGroup {
                group: group.clone(),
                side: "companion",
            });
        }
    }
    for group in &watch.app_groups {
        if !group.starts_with("group.") {
            issues.push(WatchPairingIssue12::MalformedAppGroup {
                group: group.clone(),
                side: "watch",
            });
        } else if policy.require_shared_app_groups && !companion.app_groups.contains(group) {
            issues.push(WatchPairingIssue12::AppGroupNotShared {
                group: group.clone(),
            });
        }
    }
    let companion_teams: HashSet<&str> = companion
        .keychain_groups
        .iter()
        .filter_map(|g| team_prefix12(g))
        .collect();
    for group in &watch.keychain_groups {
        if let Some(team) = team_prefix12(group) {
            if !companion_teams.is_empty() && !companion_teams.contains(team) {
                issues.push(WatchPairingIssue12::KeychainTeamMismatch {
                    companion: companion_teams.iter().next().copied().unwrap_or("").to_string(),
                    watch: team.to_string(),
                });
            }
        }
        if !companion.keychain_groups.contains(group) {
            warnings.push(WatchPairingIssue12::KeychainGroupNotShared {
                group: group.clone(),
            });
        }
    }

    // Extension expectations at the deployment floor.
    let legacy_app = watch_app.wk_watchkit_app && !watch_app.wk_application;
    let has_watchkit_extension = report
        .watch_extensions
        .iter()
        .any(|e| e.kind == WatchBundleKind8::WatchExtension);
    if legacy_app && !has_watchkit_extension {
        issues.push(WatchPairingIssue12::LegacyAppWithoutExtension);
    }
    for extension in report
        .watch_extensions
        .iter()
        .chain(report.other_extensions.iter())
    {
        match extension.extension_point.as_deref() {
            Some(WATCHKIT_EXTENSION_POINT8) => {
                if !legacy_app {
                    issues.push(WatchPairingIssue12::ModernAppWithLegacyExtension {
                        path: extension.path.clone(),
                    });
                }
            }
            Some(WIDGETKIT_EXTENSION_POINT12) => {
                if let Some(floor) = watch.minimum_watchos {
                    if floor < policy.widgetkit_floor {
                        issues.push(WatchPairingIssue12::WidgetKitBelowFloor {
                            path: extension.path.clone(),
                            floor: policy.widgetkit_floor,
                        });
                    }
                }
            }
            Some(INTENTS_EXTENSION_POINT12) | Some(NOTIFICATION_CONTENT_POINT12) => {}
            Some(point) => {
                warnings.push(WatchPairingIssue12::UnknownExtensionPoint {
                    path: extension.path.clone(),
                    point: point.to_string(),
                });
            }
            None => {}
        }
    }

    WatchPairingReport12 {
        shared_app_groups: shared12(&companion.app_groups, &watch.app_groups),
        shared_keychain_groups: shared12(&companion.keychain_groups, &watch.keychain_groups),
        required_ios_for_watch_floor: watch.minimum_watchos.map(required_ios_for_watchos12),
        issues,
        warnings,
    }
}

fn plist_string12(dict: &[(String, PlistValue)], key: &str) -> Option<String> {
    dict.iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| v.as_str().map(|s| s.to_string()))
}

fn plist_bool12(dict: &[(String, PlistValue)], key: &str) -> bool {
    dict.iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| v.as_bool())
        .unwrap_or(false)
}

/// Read pairing facts out of the two Info.plist
/// dictionaries: bundle ids, short versions, builds, the
/// watch app's `MinimumOSVersion` and independence flag,
/// and the companion's `MinimumOSVersion`. Entitlement
/// groups are not in the plists; the caller fills those
/// in from the signing facts.
pub fn watch_pairing_facts12(
    companion_dict: &[(String, PlistValue)],
    watch_dict: &[(String, PlistValue)],
) -> (CompanionFacts12, WatchFacts12) {
    let version = |dict: &[(String, PlistValue)], key: &str| {
        plist_string12(dict, key).and_then(|text| Version10::parse10(&text).ok())
    };
    let build = |dict: &[(String, PlistValue)]| {
        plist_string12(dict, "CFBundleVersion")
            .and_then(|text| BuildVersion10::parse10(&text).ok())
    };
    let companion = CompanionFacts12 {
        bundle_id: plist_string12(companion_dict, "CFBundleIdentifier").unwrap_or_default(),
        short_version: version(companion_dict, "CFBundleShortVersionString"),
        build: build(companion_dict),
        minimum_ios: version(companion_dict, "MinimumOSVersion"),
        app_groups: Vec::new(),
        keychain_groups: Vec::new(),
    };
    let watch = WatchFacts12 {
        bundle_id: plist_string12(watch_dict, "CFBundleIdentifier").unwrap_or_default(),
        short_version: version(watch_dict, "CFBundleShortVersionString"),
        build: build(watch_dict),
        minimum_watchos: version(watch_dict, "MinimumOSVersion"),
        runs_independently: plist_bool12(watch_dict, "WKRunsIndependentlyOfCompanionApp"),
        app_groups: Vec::new(),
        keychain_groups: Vec::new(),
    };
    (companion, watch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::round8::{WatchBundle8, WatchBundleKind8};

    fn bundle12(kind: WatchBundleKind8, modern: bool, point: Option<&str>) -> WatchBundle8 {
        WatchBundle8 {
            path: match kind {
                WatchBundleKind8::WatchApp => "Payload/App.app/Watch/Watch.app".to_string(),
                _ => "Payload/App.app/Watch/Watch.app/PlugIns/Ext.appex".to_string(),
            },
            name: "Watch.app".to_string(),
            kind,
            bundle_id: Some("com.example.app.watchkitapp".to_string()),
            executable_name: Some("Watch".to_string()),
            binary_is_macho: true,
            wk_application: modern,
            wk_watchkit_app: !modern,
            companion_bundle_id: Some("com.example.app".to_string()),
            watch_app_bundle_id: None,
            extension_point: point.map(|p| p.to_string()),
            parent_watch_app: None,
        }
    }

    fn report12(modern: bool, extensions: Vec<WatchBundle8>) -> WatchReport8 {
        let mut watch_extensions = Vec::new();
        let mut other_extensions = Vec::new();
        for extension in extensions {
            if extension.kind == WatchBundleKind8::WatchExtension {
                watch_extensions.push(extension);
            } else {
                other_extensions.push(extension);
            }
        }
        WatchReport8 {
            companion_bundle_id: "com.example.app".to_string(),
            watch_apps: vec![bundle12(WatchBundleKind8::WatchApp, modern, None)],
            watch_extensions,
            other_extensions,
            issues: Vec::new(),
        }
    }

    fn facts12() -> (CompanionFacts12, WatchFacts12) {
        let mut companion = CompanionFacts12::new12("com.example.app");
        companion.short_version = Some(Version10::new10(2, 4, 0));
        companion.build = Some(BuildVersion10::parse10("240").unwrap());
        companion.minimum_ios = Some(Version10::new10(16, 0, 0));
        companion.app_groups = vec!["group.com.example.shared".to_string()];
        companion.keychain_groups = vec!["ABCDE12345.com.example.shared".to_string()];
        let mut watch = WatchFacts12::new12("com.example.app.watchkitapp");
        watch.short_version = Some(Version10::new10(2, 4, 0));
        watch.build = Some(BuildVersion10::parse10("240").unwrap());
        watch.minimum_watchos = Some(Version10::new10(10, 0, 0));
        watch.app_groups = vec!["group.com.example.shared".to_string()];
        watch.keychain_groups = vec!["ABCDE12345.com.example.shared".to_string()];
        (companion, watch)
    }

    #[test]
    fn pairing_matrix_maps_watchos_to_ios() {
        assert_eq!(required_ios_for_watchos12(Version10::new10(7, 0, 0)), Version10::new10(14, 0, 0));
        assert_eq!(required_ios_for_watchos12(Version10::new10(10, 0, 0)), Version10::new10(17, 0, 0));
        assert_eq!(required_ios_for_watchos12(Version10::new10(11, 0, 0)), Version10::new10(18, 0, 0));
    }

    #[test]
    fn a_matched_pair_is_compatible() {
        let (companion, watch) = facts12();
        let device = PairingDevice12 {
            ios: Version10::new10(17, 0, 0),
            watchos: Version10::new10(10, 0, 0),
        };
        let verdict = assess_watch_pairing12(
            &report12(true, vec![]),
            &companion,
            &watch,
            Some(device),
            &WatchPairingPolicy12::standard12(),
        );
        assert!(verdict.is_compatible12(), "issues: {:?}", verdict.issues);
        assert_eq!(verdict.shared_app_groups, vec!["group.com.example.shared".to_string()]);
        assert_eq!(verdict.shared_keychain_groups.len(), 1);
        assert_eq!(verdict.required_ios_for_watch_floor, Some(Version10::new10(17, 0, 0)));
    }

    #[test]
    fn version_and_build_sync_rules_fire() {
        let (mut companion, mut watch) = facts12();
        watch.short_version = Some(Version10::new10(2, 3, 0));
        watch.build = Some(BuildVersion10::parse10("230").unwrap());
        let verdict = assess_watch_pairing12(
            &report12(true, vec![]),
            &companion,
            &watch,
            None,
            &WatchPairingPolicy12::standard12(),
        );
        assert!(!verdict.is_compatible12());
        assert!(verdict.issues.iter().any(|i| matches!(
            i,
            WatchPairingIssue12::ShortVersionMismatch { .. }
        )));
        // The stale build is a warning under the standard policy.
        assert!(verdict.warnings.iter().any(|i| matches!(
            i,
            WatchPairingIssue12::StaleWatchBuild { .. }
        )));

        companion.build = Some(BuildVersion10::parse10("241").unwrap());
        let mut policy = WatchPairingPolicy12::standard12();
        policy.require_same_build = true;
        policy.require_same_short_version = false;
        let verdict = assess_watch_pairing12(&report12(true, vec![]), &companion, &watch, None, &policy);
        assert!(verdict.issues.iter().any(|i| matches!(
            i,
            WatchPairingIssue12::BuildMismatch { .. }
        )));
    }

    #[test]
    fn device_floors_and_pairing_matrix_block_installs() {
        let (companion, watch) = facts12();
        // watchOS 10 device with iOS 16: cannot pair.
        let device = PairingDevice12 {
            ios: Version10::new10(16, 0, 0),
            watchos: Version10::new10(10, 0, 0),
        };
        let verdict = assess_watch_pairing12(
            &report12(true, vec![]),
            &companion,
            &watch,
            Some(device),
            &WatchPairingPolicy12::standard12(),
        );
        assert!(verdict.issues.iter().any(|i| matches!(
            i,
            WatchPairingIssue12::IosCannotPairWithWatchOs { required_ios, .. }
                if *required_ios == Version10::new10(17, 0, 0)
        )));
        // watchOS 9 device: below the watch app's floor.
        let device = PairingDevice12 {
            ios: Version10::new10(17, 0, 0),
            watchos: Version10::new10(9, 0, 0),
        };
        let verdict = assess_watch_pairing12(
            &report12(true, vec![]),
            &companion,
            &watch,
            Some(device),
            &WatchPairingPolicy12::standard12(),
        );
        assert!(verdict.issues.iter().any(|i| matches!(
            i,
            WatchPairingIssue12::WatchOsBelowFloor { .. }
        )));
    }

    #[test]
    fn independence_rules_block_legacy_and_old_floors() {
        let (companion, mut watch) = facts12();
        watch.runs_independently = true;
        watch.minimum_watchos = Some(Version10::new10(6, 0, 0));
        let verdict = assess_watch_pairing12(
            &report12(false, vec![bundle12(
                WatchBundleKind8::WatchExtension,
                false,
                Some(WATCHKIT_EXTENSION_POINT8),
            )]),
            &companion,
            &watch,
            None,
            &WatchPairingPolicy12::standard12(),
        );
        assert!(verdict.issues.contains(&WatchPairingIssue12::IndependentLegacyApp));
        assert!(verdict.issues.iter().any(|i| matches!(
            i,
            WatchPairingIssue12::IndependentBelowFloor { .. }
        )));

        // A modern independent app at watchOS 10 is clean.
        watch.minimum_watchos = Some(Version10::new10(10, 0, 0));
        let verdict = assess_watch_pairing12(
            &report12(true, vec![]),
            &companion,
            &watch,
            None,
            &WatchPairingPolicy12::standard12(),
        );
        assert!(verdict.is_compatible12(), "issues: {:?}", verdict.issues);
    }

    #[test]
    fn shared_container_and_keychain_rules_fire() {
        let (mut companion, mut watch) = facts12();
        watch.app_groups = vec![
            "group.com.example.shared".to_string(),
            "group.com.example.watchonly".to_string(),
            "com.example.notagroup".to_string(),
        ];
        watch.keychain_groups = vec!["ZZZZZ99999.com.example.other".to_string()];
        companion.keychain_groups = vec!["ABCDE12345.com.example.shared".to_string()];
        let verdict = assess_watch_pairing12(
            &report12(true, vec![]),
            &companion,
            &watch,
            None,
            &WatchPairingPolicy12::standard12(),
        );
        assert!(verdict.issues.contains(&WatchPairingIssue12::AppGroupNotShared {
            group: "group.com.example.watchonly".to_string(),
        }));
        assert!(verdict.issues.iter().any(|i| matches!(
            i,
            WatchPairingIssue12::MalformedAppGroup { side: "watch", .. }
        )));
        assert!(verdict.issues.iter().any(|i| matches!(
            i,
            WatchPairingIssue12::KeychainTeamMismatch { .. }
        )));
        assert!(verdict.warnings.iter().any(|i| matches!(
            i,
            WatchPairingIssue12::KeychainGroupNotShared { .. }
        )));
        assert_eq!(verdict.shared_app_groups, vec!["group.com.example.shared".to_string()]);
        assert!(verdict.shared_keychain_groups.is_empty());
    }

    #[test]
    fn extension_expectations_follow_the_app_shape() {
        let (companion, mut watch) = facts12();
        // Modern app + separate WatchKit extension: invalid.
        let verdict = assess_watch_pairing12(
            &report12(true, vec![bundle12(
                WatchBundleKind8::WatchExtension,
                true,
                Some(WATCHKIT_EXTENSION_POINT8),
            )]),
            &companion,
            &watch,
            None,
            &WatchPairingPolicy12::standard12(),
        );
        assert!(verdict.issues.iter().any(|i| matches!(
            i,
            WatchPairingIssue12::ModernAppWithLegacyExtension { .. }
        )));
        // Legacy app with no extension: nothing runs.
        let verdict = assess_watch_pairing12(
            &report12(false, vec![]),
            &companion,
            &watch,
            None,
            &WatchPairingPolicy12::standard12(),
        );
        assert!(verdict.issues.contains(&WatchPairingIssue12::LegacyAppWithoutExtension));
        // WidgetKit complication below watchOS 9.
        watch.minimum_watchos = Some(Version10::new10(8, 0, 0));
        let verdict = assess_watch_pairing12(
            &report12(true, vec![bundle12(
                WatchBundleKind8::OtherExtension,
                true,
                Some(WIDGETKIT_EXTENSION_POINT12),
            )]),
            &companion,
            &watch,
            None,
            &WatchPairingPolicy12::standard12(),
        );
        assert!(verdict.issues.iter().any(|i| matches!(
            i,
            WatchPairingIssue12::WidgetKitBelowFloor { .. }
        )));
        // Unknown points warn; known watch points pass.
        watch.minimum_watchos = Some(Version10::new10(10, 0, 0));
        let verdict = assess_watch_pairing12(
            &report12(true, vec![
                bundle12(WatchBundleKind8::OtherExtension, true, Some(INTENTS_EXTENSION_POINT12)),
                bundle12(WatchBundleKind8::OtherExtension, true, Some("com.example.custom")),
            ]),
            &companion,
            &watch,
            None,
            &WatchPairingPolicy12::standard12(),
        );
        assert!(verdict.is_compatible12(), "issues: {:?}", verdict.issues);
        assert_eq!(verdict.warnings.len(), 1);
    }

    #[test]
    fn no_watch_app_and_facts_mismatch_are_named() {
        let (mut companion, watch) = facts12();
        let empty = WatchReport8 {
            companion_bundle_id: "com.example.app".to_string(),
            watch_apps: Vec::new(),
            watch_extensions: Vec::new(),
            other_extensions: Vec::new(),
            issues: Vec::new(),
        };
        let verdict = assess_watch_pairing12(
            &empty,
            &companion,
            &watch,
            None,
            &WatchPairingPolicy12::standard12(),
        );
        assert_eq!(verdict.issues, vec![WatchPairingIssue12::NoWatchApp]);

        companion.bundle_id = "com.example.other".to_string();
        let verdict = assess_watch_pairing12(
            &report12(true, vec![]),
            &companion,
            &watch,
            None,
            &WatchPairingPolicy12::standard12(),
        );
        assert!(verdict.issues.iter().any(|i| matches!(
            i,
            WatchPairingIssue12::CompanionFactsMismatch { .. }
        )));
    }

    #[test]
    fn facts_read_out_of_plist_dictionaries() {
        let text = |value: &str| PlistValue::String(value.to_string());
        let companion_dict = vec![
            ("CFBundleIdentifier".to_string(), text("com.example.app")),
            ("CFBundleShortVersionString".to_string(), text("3.1")),
            ("CFBundleVersion".to_string(), text("310")),
            ("MinimumOSVersion".to_string(), text("17.0")),
        ];
        let watch_dict = vec![
            ("CFBundleIdentifier".to_string(), text("com.example.app.watchkitapp")),
            ("CFBundleShortVersionString".to_string(), text("3.1")),
            ("CFBundleVersion".to_string(), text("310")),
            ("MinimumOSVersion".to_string(), text("10.0")),
            ("WKRunsIndependentlyOfCompanionApp".to_string(), PlistValue::Bool(true)),
        ];
        let (companion, watch) = watch_pairing_facts12(&companion_dict, &watch_dict);
        assert_eq!(companion.short_version, Some(Version10::new10(3, 1, 0)));
        assert_eq!(companion.minimum_ios, Some(Version10::new10(17, 0, 0)));
        assert_eq!(watch.minimum_watchos, Some(Version10::new10(10, 0, 0)));
        assert!(watch.runs_independently);
        let verdict = assess_watch_pairing12(
            &report12(true, vec![]),
            &companion,
            &watch,
            Some(PairingDevice12 {
                ios: Version10::new10(17, 0, 0),
                watchos: Version10::new10(10, 0, 0),
            }),
            &WatchPairingPolicy12::standard12(),
        );
        assert!(verdict.is_compatible12(), "issues: {:?}", verdict.issues);
    }
}
