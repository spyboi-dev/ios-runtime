//! Coverage classification and hit census for the audit loop.
//!
//! Extraction (what an IPA references) lives in
//! `ipa_loader::audit`. This module answers the other half:
//! which of those references the runtime implements for real,
//! which fall back to bulk stubs, and — after a run — which
//! missing pieces the app actually used, counted. The census
//! is the worklist: real implementations get built in hit
//! order instead of by guessing.

use std::collections::HashMap;

use ipa_loader::audit::{ImageAudit, IpaAudit};
use objc_runtime::direct::BridgeCore;

use crate::hle_dispatch::CoverageProbe;

/// Whether a class has dispatch routing or is a placeholder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassCoverage {
    /// Registry or hand-written routing implements its methods.
    Routed,
    /// Registered with no routing: NSObject basics work,
    /// `alloc` returns a generic object, other selectors
    /// return zero and are counted in the census.
    Placeholder,
    /// Defined by the app itself; runs as guest code.
    GuestDefined,
}

/// Whether an imported symbol resolves to a real
/// implementation or to a bulk trap stub.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolCoverage {
    Real,
    BulkTrap,
}

/// One class in a coverage report.
#[derive(Debug, Clone)]
pub struct ClassReport {
    pub name: String,
    pub framework: String,
    pub coverage: ClassCoverage,
}

/// One selector in a coverage report.
#[derive(Debug, Clone)]
pub struct SelectorReport {
    pub selector: String,
    /// True when at least one class in the image that could
    /// receive it implements it. Selectors are not tied to a
    /// receiver statically, so this is "covered somewhere the
    /// image can reach": any imported or defined class (or its
    /// superclass chain) implements it.
    pub covered: bool,
}

/// One imported symbol in a coverage report.
#[derive(Debug, Clone)]
pub struct SymbolReport {
    pub name: String,
    pub library: String,
    pub weak: bool,
    pub coverage: SymbolCoverage,
}

/// Coverage for one image.
#[derive(Debug, Clone)]
pub struct ImageCoverage {
    pub image_name: String,
    pub classes: Vec<ClassReport>,
    pub selectors: Vec<SelectorReport>,
    pub symbols: Vec<SymbolReport>,
}

impl ImageCoverage {
    pub fn classes_routed(&self) -> usize {
        self.classes
            .iter()
            .filter(|c| c.coverage != ClassCoverage::Placeholder)
            .count()
    }

    pub fn selectors_covered(&self) -> usize {
        self.selectors.iter().filter(|s| s.covered).count()
    }

    pub fn symbols_real(&self) -> usize {
        self.symbols
            .iter()
            .filter(|s| s.coverage == SymbolCoverage::Real)
            .count()
    }
}

/// Coverage for a whole IPA.
#[derive(Debug, Clone)]
pub struct CoverageReport {
    pub bundle_id: String,
    pub bundle_name: String,
    pub version: String,
    pub images: Vec<ImageCoverage>,
}

/// Per-framework class coverage: (framework, routed, total).
pub fn framework_coverage(report: &CoverageReport) -> Vec<(String, usize, usize)> {
    let mut totals: HashMap<String, (usize, usize)> = HashMap::new();
    for image in &report.images {
        for class in &image.classes {
            let entry = totals.entry(class.framework.clone()).or_insert((0, 0));
            entry.1 += 1;
            if class.coverage != ClassCoverage::Placeholder {
                entry.0 += 1;
            }
        }
    }
    let mut out: Vec<(String, usize, usize)> = totals
        .into_iter()
        .map(|(framework, (routed, total))| (framework, routed, total))
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Framework a class belongs to, by registry membership first,
/// then by the conventional class-name prefix.
pub fn class_framework(probe: &CoverageProbe, name: &str) -> &'static str {
    if probe.is_uikit_class(name) {
        return "UIKit";
    }
    if probe.is_foundation_class(name) {
        return "Foundation";
    }
    framework_for_prefix(name)
}

fn framework_for_prefix(name: &str) -> &'static str {
    // Longest-prefix table; checked in order.
    const TABLE: &[(&str, &str)] = &[
        ("AVAudio", "AVFoundation"),
        ("AVPlayer", "AVFoundation"),
        ("AVAsset", "AVFoundation"),
        ("AVCapture", "AVFoundation"),
        ("AV", "AVFoundation"),
        ("WK", "WebKit"),
        ("JS", "JavaScriptCore"),
        ("CA", "QuartzCore"),
        ("CG", "CoreGraphics"),
        ("CI", "CoreImage"),
        ("MTL", "Metal"),
        ("UI", "UIKit"),
        ("NS", "Foundation"),
        ("CF", "CoreFoundation"),
        ("MK", "MapKit"),
        ("CL", "CoreLocation"),
        ("EK", "EventKit"),
        ("CN", "Contacts"),
        ("PH", "Photos"),
        ("HK", "HealthKit"),
        ("CM", "CoreMotion"),
        ("CB", "CoreBluetooth"),
        ("NFC", "CoreNFC"),
        ("MP", "MediaPlayer"),
        ("ML", "CoreML"),
        ("SKPayment", "StoreKit"),
        ("SKProduct", "StoreKit"),
        ("SKStore", "StoreKit"),
        ("SKOverlay", "StoreKit"),
        ("SK", "SpriteKit"),
        ("SCN", "SceneKit"),
        ("GK", "GameCenter"),
        ("CK", "CloudKit"),
        ("IN", "Intents"),
        ("PK", "PassKit"),
        ("HM", "HomeKit"),
        ("CX", "CallKit"),
        ("CP", "CarPlay"),
        ("SF", "SafariServices"),
        ("MF", "MessageUI"),
        ("AS", "AdSupport"),
        ("LA", "LocalAuthentication"),
        ("CS", "CoreSpotlight"),
        ("NE", "NetworkExtension"),
        ("NW", "Network"),
        ("MC", "MultipeerConnectivity"),
        ("WCSession", "WatchConnectivity"),
        ("AR", "ARKit"),
        ("SC", "SceneKit"),
    ];
    for (prefix, framework) in TABLE {
        if name.starts_with(prefix) {
            return framework;
        }
    }
    "Other"
}

/// Classify every reference in an IPA audit.
pub fn coverage_report(audit: &IpaAudit) -> CoverageReport {
    let mut probe = CoverageProbe::new().expect("coverage probe bridge");
    let images = audit
        .images
        .iter()
        .map(|image| image_coverage(&mut probe, image))
        .collect();
    CoverageReport {
        bundle_id: audit.bundle_id.clone(),
        bundle_name: audit.bundle_name.clone(),
        version: audit.version.clone(),
        images,
    }
}

fn image_coverage(probe: &mut CoverageProbe, image: &ImageAudit) -> ImageCoverage {
    let defined: Vec<&str> = image
        .defined_classes
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    let mut classes: Vec<ClassReport> = Vec::new();
    for name in &image.imported_classes {
        classes.push(ClassReport {
            framework: class_framework(probe, name).to_string(),
            coverage: if probe.class_routed(name) {
                ClassCoverage::Routed
            } else {
                ClassCoverage::Placeholder
            },
            name: name.clone(),
        });
    }
    for class in &image.defined_classes {
        classes.push(ClassReport {
            framework: "App".to_string(),
            coverage: ClassCoverage::GuestDefined,
            name: class.name.clone(),
        });
    }
    classes.sort_by(|a, b| a.name.cmp(&b.name));

    // Selector coverage: covered when any class the image can
    // reach implements it. Guest-defined classes implement
    // their own method lists.
    let guest_methods: Vec<&str> = image
        .defined_classes
        .iter()
        .flat_map(|c| {
            c.instance_methods
                .iter()
                .chain(c.class_methods.iter())
                .map(|m| m.as_str())
        })
        .collect();
    let reachable: Vec<&str> = image
        .imported_classes
        .iter()
        .map(|c| c.as_str())
        .chain(defined.iter().copied())
        .collect();
    let selectors = image
        .selectors
        .iter()
        .map(|selector| {
            let covered = guest_methods.contains(&selector.as_str())
                || reachable
                    .iter()
                    .any(|class| probe.selector_covered(class, selector));
            SelectorReport {
                selector: selector.clone(),
                covered,
            }
        })
        .collect();

    let symbols = image
        .undefined
        .iter()
        .map(|symbol| SymbolReport {
            coverage: if probe.symbol_real(&symbol.name) {
                SymbolCoverage::Real
            } else {
                SymbolCoverage::BulkTrap
            },
            name: symbol.name.clone(),
            library: symbol.library.clone(),
            weak: symbol.weak,
        })
        .collect();

    ImageCoverage {
        image_name: image.image_name.clone(),
        classes,
        selectors,
        symbols,
    }
}

/// One (class, selector) dispatch count from a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CensusEntry {
    pub class: String,
    pub selector: String,
    pub count: u64,
    pub implemented: bool,
}

/// Coverage of one framework's registry surface.
#[derive(Debug, Clone, Default)]
pub struct FrameworkCoverage {
    pub framework: String,
    pub classes_real: usize,
    pub classes_stub: usize,
    pub selectors_real: usize,
    pub selectors_stub: usize,
    pub functions_real: usize,
    pub functions_stub: usize,
    pub constants_real: usize,
    pub constants_stub: usize,
    pub swift_types: usize,
    pub swift_functions: usize,
}

impl FrameworkCoverage {
    pub fn real(&self) -> usize {
        self.classes_real + self.selectors_real + self.functions_real + self.constants_real
    }

    pub fn stub(&self) -> usize {
        // Swift surface counts as stub: no per-symbol real
        // detection for Swift yet, so it belongs in the
        // denominator (System is Swift-only and would
        // otherwise read 0/0).
        self.classes_stub
            + self.selectors_stub
            + self.functions_stub
            + self.constants_stub
            + self.swift_types
            + self.swift_functions
    }

    pub fn total(&self) -> usize {
        self.real() + self.stub()
    }

    /// Percentage of the framework surface with a real
    /// implementation. The rest exists as bulk stubs.
    pub fn real_percent(&self) -> f64 {
        if self.total() == 0 {
            0.0
        } else {
            100.0 * self.real() as f64 / self.total() as f64
        }
    }
}

/// Coverage of the whole API registry: per framework and
/// overall. The registry is the SDK surface unioned with
/// classes/selectors the runtime registries know beyond the
/// SDK snapshot (newer-OS APIs implemented in milestone
/// rounds). "Stub" means the entry exists through the bulk
/// mechanism: placeholder class, zero-return selector, trap
/// function, or zeroed data slot. Nothing in the registry is
/// missing: every entry binds.
#[derive(Debug, Clone, Default)]
pub struct RegistryCoverage {
    pub frameworks: Vec<FrameworkCoverage>,
    pub overall_real_percent: f64,
    pub runtime_only_classes: usize,
    pub runtime_only_selectors: usize,
    /// Implementation wave order: (framework, third-party
    /// demand, score). Score is demand weighted by the
    /// stub share, so high-demand low-coverage frameworks
    /// come first.
    pub wave_order: Vec<(String, usize, f64)>,
    /// Darling Pocket cross-check: (framework, our real %,
    /// lacking entirely). Lacking means absent from the
    /// registry or with no real entries at all.
    pub darling_crosscheck: Vec<(String, f64, bool)>,
}

/// Frameworks Darling Pocket covers (PR #1468), cross-checked
/// against our registry.
pub const DARLING_FRAMEWORKS: &[&str] = &[
    "UserNotifications",
    "StoreKit",
    "AuthenticationServices",
    "SpriteKit",
    "BackgroundTasks",
    "OpenGLES",
    "AudioToolbox",
    "CoreImage",
    "AVKit",
];

pub fn registry_coverage(probe: &mut CoverageProbe) -> RegistryCoverage {
    use std::collections::{HashMap, HashSet};
    let covered = probe.covered_selector_set();
    let mut by_framework: HashMap<String, FrameworkCoverage> = HashMap::new();
    fn entry<'a>(
        map: &'a mut HashMap<String, FrameworkCoverage>,
        framework: &str,
    ) -> &'a mut FrameworkCoverage {
        map.entry(framework.to_string())
            .or_insert_with(|| FrameworkCoverage {
                framework: framework.to_string(),
                ..Default::default()
            })
    }

    let mut registry_classes: HashSet<&str> = HashSet::new();
    for (framework, name, _) in api_registry::CLASSES {
        registry_classes.insert(name);
        let fw = entry(&mut by_framework, framework);
        if probe.class_routed(name) {
            fw.classes_real += 1;
        } else {
            fw.classes_stub += 1;
        }
    }
    let mut registry_selectors: HashSet<(&str, &str)> = HashSet::new();
    for (framework, owner, selector, _) in api_registry::SELECTORS {
        registry_selectors.insert((owner, selector));
        let fw = entry(&mut by_framework, framework);
        if covered.contains(&(owner.to_string(), selector.to_string())) {
            fw.selectors_real += 1;
        } else {
            fw.selectors_stub += 1;
        }
    }
    for (library, symbol) in api_registry::FUNCTIONS {
        let fw = entry(&mut by_framework, library);
        if probe.symbol_real(symbol) {
            fw.functions_real += 1;
        } else {
            fw.functions_stub += 1;
        }
    }
    for (framework, symbol) in api_registry::CONSTANTS {
        let fw = entry(&mut by_framework, framework);
        if probe.symbol_real(symbol) {
            fw.constants_real += 1;
        } else {
            fw.constants_stub += 1;
        }
    }
    for (framework, _, _) in api_registry::SWIFT_TYPES {
        entry(&mut by_framework, framework).swift_types += 1;
    }
    for (framework, _) in api_registry::SWIFT_FUNCTIONS {
        entry(&mut by_framework, framework).swift_functions += 1;
    }

    // Runtime union: classes/selectors the runtime knows
    // beyond the SDK snapshot count as real registry entries.
    let mut runtime_only_classes = 0usize;
    for name in probe.runtime_classes() {
        if !registry_classes.contains(name.as_str()) {
            runtime_only_classes += 1;
            let framework = class_framework(probe, &name);
            let fw = entry(&mut by_framework, framework);
            if probe.class_routed(&name) {
                fw.classes_real += 1;
            } else {
                fw.classes_stub += 1;
            }
        }
    }
    let mut runtime_only_selectors = 0usize;
    for (class, selector) in &covered {
        if registry_selectors.contains(&(class.as_str(), selector.as_str())) {
            continue;
        }
        // Inherited implementations are not union additions:
        // if a registry ancestor already lists this selector,
        // that entry carries the count. Without this, the
        // NSObject basics would count once per subclass.
        let mut ancestor = probe.superclass_of(class);
        let mut inherited = false;
        for _ in 0..32 {
            let Some(name) = ancestor else { break };
            if registry_selectors.contains(&(name.as_str(), selector.as_str())) {
                inherited = true;
                break;
            }
            ancestor = probe.superclass_of(&name);
        }
        if inherited {
            continue;
        }
        runtime_only_selectors += 1;
        let framework = class_framework(probe, class);
        entry(&mut by_framework, framework).selectors_real += 1;
    }

    let mut frameworks: Vec<FrameworkCoverage> = by_framework.into_values().collect();
    frameworks.sort_by(|a, b| a.framework.cmp(&b.framework));
    let real: usize = frameworks.iter().map(|f| f.real()).sum();
    let total: usize = frameworks.iter().map(|f| f.total()).sum();

    // Wave order from third-party demand weighted by stub
    // share: the frameworks real libraries need most, where
    // we are weakest, come first.
    let mut wave_order: Vec<(String, usize, f64)> = api_registry::framework_demand()
        .into_iter()
        .map(|(framework, demand)| {
            let stub_share = frameworks
                .iter()
                .find(|f| f.framework == framework)
                .map(|f| {
                    if f.total() == 0 {
                        1.0
                    } else {
                        f.stub() as f64 / f.total() as f64
                    }
                })
                .unwrap_or(1.0);
            (
                framework.to_string(),
                demand,
                demand as f64 * stub_share,
            )
        })
        .collect();
    wave_order.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));

    let darling_crosscheck: Vec<(String, f64, bool)> = DARLING_FRAMEWORKS
        .iter()
        .map(|framework| {
            let found = frameworks.iter().find(|f| f.framework == *framework);
            match found {
                Some(fw) => (
                    framework.to_string(),
                    fw.real_percent(),
                    fw.real() == 0,
                ),
                None => (framework.to_string(), 0.0, true),
            }
        })
        .collect();

    RegistryCoverage {
        frameworks,
        overall_real_percent: if total == 0 {
            0.0
        } else {
            100.0 * real as f64 / total as f64
        },
        runtime_only_classes,
        runtime_only_selectors,
        wave_order,
        darling_crosscheck,
    }
}

/// How an IPA's references sit against the registry: every
/// referenced class/selector/symbol that the registry knows
/// binds (real or stub); references outside the registry are
/// private or newer-OS APIs, still bulk-bound by name.
#[derive(Debug, Clone, Default)]
pub struct RegistryMembership {
    pub classes_in: usize,
    pub classes_outside: Vec<String>,
    pub selectors_in: usize,
    pub selectors_outside: Vec<String>,
    pub symbols_in: usize,
    pub symbols_outside: Vec<String>,
}

pub fn registry_membership(audit: &IpaAudit) -> RegistryMembership {
    use std::collections::HashSet;
    let known_selectors: HashSet<&str> = api_registry::SELECTORS
        .iter()
        .map(|(_, _, selector, _)| *selector)
        .collect();
    let mut membership = RegistryMembership::default();
    for image in &audit.images {
        for class in &image.imported_classes {
            if api_registry::is_registered_class(class) {
                membership.classes_in += 1;
            } else {
                membership.classes_outside.push(class.clone());
            }
        }
        for selector in &image.selectors {
            if known_selectors.contains(selector.as_str()) {
                membership.selectors_in += 1;
            } else {
                membership.selectors_outside.push(selector.clone());
            }
        }
        for symbol in &image.undefined {
            let class_symbol = symbol
                .name
                .strip_prefix("_OBJC_CLASS_$_")
                .or_else(|| symbol.name.strip_prefix("_OBJC_METACLASS_$_"));
            let known = match class_symbol {
                Some(class) => api_registry::is_registered_class(class),
                None => api_registry::symbol_kind(&symbol.name).is_some(),
            };
            if known {
                membership.symbols_in += 1;
            } else {
                membership.symbols_outside.push(symbol.name.clone());
            }
        }
    }
    membership.classes_outside.sort();
    membership.classes_outside.dedup();
    membership.selectors_outside.sort();
    membership.selectors_outside.dedup();
    membership.symbols_outside.sort();
    membership.symbols_outside.dedup();
    membership
}

/// Aggregate a run's dispatch log and bulk-trap hits into
/// count-ordered worklists. Missing entries come first in
/// `missing_by_use` order: highest count is the next real
/// implementation to build.
pub fn census_from_core(core: &BridgeCore) -> (Vec<CensusEntry>, Vec<(String, u64)>) {
    let counts: HashMap<(String, String, bool), u64> = core
        .dispatch_counts
        .iter()
        .map(|((class_id, selector_id, ok), count)| {
            (
                (
                    core.intern_name(*class_id).to_string(),
                    core.intern_name(*selector_id).to_string(),
                    *ok,
                ),
                *count,
            )
        })
        .collect();
    let mut census: Vec<CensusEntry> = counts
        .into_iter()
        .map(|((class, selector, implemented), count)| CensusEntry {
            class,
            selector,
            count,
            implemented,
        })
        .collect();
    census.sort_by(|a, b| b.count.cmp(&a.count).then(a.selector.cmp(&b.selector)));
    let mut traps: Vec<(String, u64)> = core
        .bulk_trap_hits
        .iter()
        .map(|(name, count)| (name.clone(), *count))
        .collect();
    traps.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    (census, traps)
}

/// The missing-by-use worklist: unimplemented selectors and
/// trapped symbols, most-used first.
pub fn missing_by_use(
    census: &[CensusEntry],
    traps: &[(String, u64)],
) -> Vec<(String, u64)> {
    let mut out: Vec<(String, u64)> = census
        .iter()
        .filter(|entry| !entry.implemented)
        .map(|entry| (format!("[{} {}]", entry.class, entry.selector), entry.count))
        .collect();
    out.extend(traps.iter().cloned());
    out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framework_prefixes_classify() {
        let probe = CoverageProbe::new().unwrap();
        assert_eq!(class_framework(&probe, "WKWebView"), "WebKit");
        assert_eq!(class_framework(&probe, "AVPlayer"), "AVFoundation");
        assert_eq!(class_framework(&probe, "CAGradientLayer"), "QuartzCore");
        assert_eq!(class_framework(&probe, "SKPaymentQueue"), "StoreKit");
        assert_eq!(class_framework(&probe, "SKNode"), "SpriteKit");
        assert_eq!(class_framework(&probe, "UILabel"), "UIKit");
        assert_eq!(class_framework(&probe, "NSString"), "Foundation");
        assert_eq!(class_framework(&probe, "ZZWidget"), "Other");
    }

    #[test]
    fn coverage_classifies_real_and_bulk_symbols() {
        let mut probe = CoverageProbe::new().unwrap();
        assert!(probe.symbol_real("_objc_msgSend"));
        assert!(probe.symbol_real("_UIApplicationMain"));
        assert!(probe.symbol_real("_OBJC_CLASS_$_UILabel"));
        assert!(!probe.symbol_real("_definitely_not_a_real_symbol_xyz"));
        assert!(probe.class_routed("UILabel"));
        assert!(!probe.class_routed("AVPlayer"));
        assert!(probe.selector_covered("UILabel", "setText:"));
        assert!(probe.selector_covered("NSObject", "description"));
        assert!(!probe.selector_covered("AVPlayer", "play"));
    }

    #[test]
    fn registry_coverage_reports_frameworks() {
        let mut probe = CoverageProbe::new().unwrap();
        let coverage = registry_coverage(&mut probe);
        // The runtime union alone guarantees UIKit/Foundation
        // entries even before the SDK tables are generated.
        assert!(coverage
            .frameworks
            .iter()
            .any(|f| f.framework == "UIKit" && f.total() > 0));
        assert!(coverage
            .frameworks
            .iter()
            .any(|f| f.framework == "Foundation" && f.total() > 0));
        assert!(coverage.overall_real_percent > 0.0);
        assert!(coverage.overall_real_percent <= 100.0);
        let uikit = coverage
            .frameworks
            .iter()
            .find(|f| f.framework == "UIKit")
            .unwrap();
        assert!(uikit.classes_real > 0);
        assert!(uikit.selectors_real > 0);
    }
}
