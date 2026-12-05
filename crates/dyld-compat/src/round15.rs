//! Round 15: symbol versioning checks, library validation
//! policies, and image notifier registration.
//!
//! Versioned references bind the way versioned ELF and
//! compatibility-version checks do: an unversioned reference
//! takes the default definition, an exact reference takes its
//! node or a newer definition that declares compatibility back
//! to it, and a minimum reference takes the smallest definition
//! at or above it. Library validation collects every violation
//! instead of stopping at the first: unresolved rpath, unsigned
//! or ad-hoc code under library validation, team mismatch,
//! wrong platform, and a minimum OS above the host. Image
//! notifiers replay the loaded images in load order at
//! registration, and a notifier registered during a delivery
//! receives its replay after that delivery completes.

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version15 {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version15 {
    pub fn new15(major: u32, minor: u32, patch: u32) -> Self {
        Self { major, minor, patch }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolDef15 {
    pub symbol: String,
    pub version: Version15,
    pub is_default: bool,
    pub compatible_from: Option<Version15>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionRef15 {
    Unversioned,
    Exact(Version15),
    Minimum(Version15),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolRef15 {
    pub symbol: String,
    pub requirement: VersionRef15,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindVia15 {
    Default,
    Highest,
    Exact,
    Compatible,
    Minimum,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution15 {
    pub symbol: String,
    pub bound_version: Version15,
    pub via: BindVia15,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionDiagnostic15 {
    MissingSymbol { symbol: String },
    MissingVersion { symbol: String, wanted: Version15 },
    IncompatibleVersion { symbol: String, wanted: Version15, found: Version15 },
    DuplicateDefault { symbol: String },
    DuplicateDefinition { symbol: String, version: Version15 },
}

#[derive(Debug, Default)]
pub struct SymbolVersion15 {
    defs: Vec<SymbolDef15>,
}

impl SymbolVersion15 {
    pub fn new15() -> Self {
        Self::default()
    }

    pub fn add_definition15(&mut self, def: SymbolDef15) -> Result<(), VersionDiagnostic15> {
        if def.is_default
            && self
                .defs
                .iter()
                .any(|d| d.symbol == def.symbol && d.is_default)
        {
            return Err(VersionDiagnostic15::DuplicateDefault {
                symbol: def.symbol.clone(),
            });
        }
        if self
            .defs
            .iter()
            .any(|d| d.symbol == def.symbol && d.version == def.version)
        {
            return Err(VersionDiagnostic15::DuplicateDefinition {
                symbol: def.symbol.clone(),
                version: def.version,
            });
        }
        self.defs.push(def);
        Ok(())
    }

    pub fn definition_count15(&self) -> usize {
        self.defs.len()
    }

    pub fn resolve15(&self, reference: &SymbolRef15) -> Result<Resolution15, VersionDiagnostic15> {
        let candidates: Vec<&SymbolDef15> = self
            .defs
            .iter()
            .filter(|d| d.symbol == reference.symbol)
            .collect();
        if candidates.is_empty() {
            return Err(VersionDiagnostic15::MissingSymbol {
                symbol: reference.symbol.clone(),
            });
        }
        let bound = |def: &SymbolDef15, via: BindVia15| Resolution15 {
            symbol: reference.symbol.clone(),
            bound_version: def.version,
            via,
        };
        match reference.requirement {
            VersionRef15::Unversioned => {
                if let Some(def) = candidates.iter().find(|d| d.is_default) {
                    Ok(bound(def, BindVia15::Default))
                } else {
                    let def = candidates
                        .iter()
                        .max_by_key(|d| d.version)
                        .expect("candidates non-empty");
                    Ok(bound(def, BindVia15::Highest))
                }
            }
            VersionRef15::Exact(wanted) => {
                if let Some(def) = candidates.iter().find(|d| d.version == wanted) {
                    return Ok(bound(def, BindVia15::Exact));
                }
                let compatible = candidates
                    .iter()
                    .filter(|d| {
                        d.compatible_from
                            .map(|from| from <= wanted && wanted <= d.version)
                            .unwrap_or(false)
                    })
                    .min_by_key(|d| d.version);
                if let Some(def) = compatible {
                    return Ok(bound(def, BindVia15::Compatible));
                }
                let greater = candidates
                    .iter()
                    .filter(|d| d.version > wanted)
                    .min_by_key(|d| d.version);
                match greater {
                    Some(def) => Err(VersionDiagnostic15::IncompatibleVersion {
                        symbol: reference.symbol.clone(),
                        wanted,
                        found: def.version,
                    }),
                    None => Err(VersionDiagnostic15::MissingVersion {
                        symbol: reference.symbol.clone(),
                        wanted,
                    }),
                }
            }
            VersionRef15::Minimum(wanted) => {
                let def = candidates
                    .iter()
                    .filter(|d| d.version >= wanted)
                    .min_by_key(|d| d.version);
                match def {
                    Some(def) => Ok(bound(def, BindVia15::Minimum)),
                    None => Err(VersionDiagnostic15::MissingVersion {
                        symbol: reference.symbol.clone(),
                        wanted,
                    }),
                }
            }
        }
    }

    pub fn resolve_all15(
        &self,
        references: &[SymbolRef15],
    ) -> (Vec<Resolution15>, Vec<VersionDiagnostic15>) {
        let mut resolutions = Vec::new();
        let mut diagnostics = Vec::new();
        for reference in references {
            match self.resolve15(reference) {
                Ok(resolution) => resolutions.push(resolution),
                Err(diagnostic) => diagnostics.push(diagnostic),
            }
        }
        (resolutions, diagnostics)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureKind15 {
    AppleSystem,
    SameTeam,
    AdHoc,
    Unsigned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryCandidate15 {
    pub requested_path: String,
    pub resolved_path: Option<String>,
    pub signature: SignatureKind15,
    pub team_id: Option<String>,
    pub platform: String,
    pub min_os: Version15,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationPolicy15 {
    pub host_platform: String,
    pub host_os: Version15,
    pub host_team_id: Option<String>,
    pub hardened_runtime: bool,
    pub allow_ad_hoc: bool,
    pub disable_library_validation: bool,
    pub system_prefixes: Vec<String>,
}

impl ValidationPolicy15 {
    pub fn new15(host_platform: &str, host_os: Version15) -> Self {
        Self {
            host_platform: host_platform.to_string(),
            host_os,
            host_team_id: None,
            hardened_runtime: true,
            allow_ad_hoc: false,
            disable_library_validation: false,
            system_prefixes: vec!["/System/".to_string(), "/usr/lib/".to_string()],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Violation15 {
    UnresolvedPath { path: String },
    UnsignedLibrary { path: String },
    AdHocNotAllowed { path: String },
    TeamMismatch { path: String },
    PlatformMismatch { path: String, expected: String, found: String },
    MinimumOsTooNew { path: String, required: Version15, host: Version15 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationReport15 {
    pub path: String,
    pub accepted: bool,
    pub violations: Vec<Violation15>,
}

pub struct LibraryValidation15;

impl LibraryValidation15 {
    pub fn validate15(
        policy: &ValidationPolicy15,
        candidate: &LibraryCandidate15,
    ) -> ValidationReport15 {
        let path = candidate.requested_path.clone();
        let mut violations = Vec::new();
        let resolved = match &candidate.resolved_path {
            Some(resolved) => Some(resolved.clone()),
            None => {
                violations.push(Violation15::UnresolvedPath { path: path.clone() });
                None
            }
        };
        let is_system = resolved
            .as_ref()
            .map(|r| policy.system_prefixes.iter().any(|p| r.starts_with(p)))
            .unwrap_or(false);
        let validation_active = policy.hardened_runtime && !policy.disable_library_validation;
        if !is_system && validation_active {
            match candidate.signature {
                SignatureKind15::Unsigned => {
                    violations.push(Violation15::UnsignedLibrary { path: path.clone() })
                }
                SignatureKind15::AdHoc => {
                    if !policy.allow_ad_hoc {
                        violations.push(Violation15::AdHocNotAllowed { path: path.clone() });
                    }
                }
                SignatureKind15::SameTeam => {
                    let matches = match (&candidate.team_id, &policy.host_team_id) {
                        (Some(team), Some(host)) => team == host,
                        _ => false,
                    };
                    if !matches {
                        violations.push(Violation15::TeamMismatch { path: path.clone() });
                    }
                }
                SignatureKind15::AppleSystem => {}
            }
        }
        if candidate.platform != policy.host_platform {
            violations.push(Violation15::PlatformMismatch {
                path: path.clone(),
                expected: policy.host_platform.clone(),
                found: candidate.platform.clone(),
            });
        }
        if candidate.min_os > policy.host_os {
            violations.push(Violation15::MinimumOsTooNew {
                path: path.clone(),
                required: candidate.min_os,
                host: policy.host_os,
            });
        }
        ValidationReport15 {
            accepted: violations.is_empty(),
            path,
            violations,
        }
    }

    pub fn validate_all15(
        policy: &ValidationPolicy15,
        candidates: &[LibraryCandidate15],
    ) -> Vec<ValidationReport15> {
        candidates
            .iter()
            .map(|candidate| Self::validate15(policy, candidate))
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageEvent15 {
    Add,
    Remove,
}

pub const IMAGE_EVENT_ADD15: u32 = 1;
pub const IMAGE_EVENT_REMOVE15: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageNotification15 {
    pub notifier: u64,
    pub event: ImageEvent15,
    pub image: String,
    pub replay: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifierFailure15 {
    pub notifier: u64,
    pub event: ImageEvent15,
    pub image: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dyld15Error {
    DuplicateImage { image: String },
    UnknownImage { image: String },
}

impl std::fmt::Display for Dyld15Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Dyld15Error {}

#[derive(Debug, Clone)]
struct Notifier15 {
    id: u64,
    events: u32,
    fail_on: Option<String>,
}

#[derive(Debug, Default)]
pub struct ImageNotifier15 {
    images: Vec<String>,
    notifiers: Vec<Notifier15>,
    next_id: u64,
    failures: Vec<NotifierFailure15>,
    delivering: bool,
    deferred_replays: Vec<ImageNotification15>,
}

impl ImageNotifier15 {
    pub fn new15() -> Self {
        Self::default()
    }

    pub fn images15(&self) -> &[String] {
        &self.images
    }

    pub fn failures15(&self) -> &[NotifierFailure15] {
        &self.failures
    }

    pub fn notifier_count15(&self) -> usize {
        self.notifiers.len()
    }

    pub fn register15(
        &mut self,
        events: u32,
        fail_on: Option<&str>,
    ) -> (u64, Vec<ImageNotification15>) {
        self.next_id += 1;
        let id = self.next_id;
        self.notifiers.push(Notifier15 {
            id,
            events,
            fail_on: fail_on.map(|f| f.to_string()),
        });
        let mut replay = Vec::new();
        if events & IMAGE_EVENT_ADD15 != 0 {
            for image in &self.images {
                replay.push(ImageNotification15 {
                    notifier: id,
                    event: ImageEvent15::Add,
                    image: image.clone(),
                    replay: true,
                });
            }
        }
        if self.delivering {
            self.deferred_replays.extend(replay);
            (id, Vec::new())
        } else {
            (id, replay)
        }
    }

    pub fn unregister15(&mut self, id: u64) -> bool {
        let before = self.notifiers.len();
        self.notifiers.retain(|n| n.id != id);
        self.notifiers.len() != before
    }

    fn deliver(
        &mut self,
        event: ImageEvent15,
        image: &str,
        hook: &mut dyn FnMut(&ImageNotification15, &mut ImageNotifier15),
    ) -> Vec<ImageNotification15> {
        let mask = match event {
            ImageEvent15::Add => IMAGE_EVENT_ADD15,
            ImageEvent15::Remove => IMAGE_EVENT_REMOVE15,
        };
        let snapshot: Vec<Notifier15> = self
            .notifiers
            .iter()
            .filter(|n| n.events & mask != 0)
            .cloned()
            .collect();
        let mut delivered = Vec::new();
        self.delivering = true;
        for notifier in snapshot {
            if notifier.fail_on.as_deref() == Some(image) {
                self.failures.push(NotifierFailure15 {
                    notifier: notifier.id,
                    event,
                    image: image.to_string(),
                });
                continue;
            }
            let notification = ImageNotification15 {
                notifier: notifier.id,
                event,
                image: image.to_string(),
                replay: false,
            };
            hook(&notification, self);
            delivered.push(notification);
        }
        self.delivering = false;
        delivered.extend(self.deferred_replays.drain(..));
        delivered
    }

    pub fn add_image15(&mut self, image: &str) -> Result<Vec<ImageNotification15>, Dyld15Error> {
        self.add_image_with_hook15(image, &mut |_, _| {})
    }

    pub fn add_image_with_hook15(
        &mut self,
        image: &str,
        hook: &mut dyn FnMut(&ImageNotification15, &mut ImageNotifier15),
    ) -> Result<Vec<ImageNotification15>, Dyld15Error> {
        if self.images.iter().any(|i| i == image) {
            return Err(Dyld15Error::DuplicateImage {
                image: image.to_string(),
            });
        }
        self.images.push(image.to_string());
        Ok(self.deliver(ImageEvent15::Add, image, hook))
    }

    pub fn add_images15(
        &mut self,
        images: &[&str],
    ) -> Result<Vec<ImageNotification15>, Dyld15Error> {
        let mut delivered = Vec::new();
        for image in images {
            delivered.extend(self.add_image15(image)?);
        }
        Ok(delivered)
    }

    pub fn remove_image15(
        &mut self,
        image: &str,
    ) -> Result<Vec<ImageNotification15>, Dyld15Error> {
        let index = self
            .images
            .iter()
            .position(|i| i == image)
            .ok_or_else(|| Dyld15Error::UnknownImage {
                image: image.to_string(),
            })?;
        self.images.remove(index);
        Ok(self.deliver(ImageEvent15::Remove, image, &mut |_, _| {}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(major: u32, minor: u32, patch: u32) -> Version15 {
        Version15::new15(major, minor, patch)
    }

    fn def(symbol: &str, version: Version15, is_default: bool) -> SymbolDef15 {
        SymbolDef15 {
            symbol: symbol.to_string(),
            version,
            is_default,
            compatible_from: None,
        }
    }

    fn versioned_table() -> SymbolVersion15 {
        let mut table = SymbolVersion15::new15();
        table.add_definition15(def("_foo", v(1, 0, 0), false)).unwrap();
        let mut newer = def("_foo", v(2, 1, 0), true);
        newer.compatible_from = Some(v(1, 5, 0));
        table.add_definition15(newer).unwrap();
        table.add_definition15(def("_bar", v(3, 0, 0), false)).unwrap();
        table
    }

    fn reference(symbol: &str, requirement: VersionRef15) -> SymbolRef15 {
        SymbolRef15 {
            symbol: symbol.to_string(),
            requirement,
        }
    }

    #[test]
    fn unversioned_reference_binds_the_default_definition() {
        let table = versioned_table();
        let resolution = table.resolve15(&reference("_foo", VersionRef15::Unversioned)).unwrap();
        assert_eq!((resolution.bound_version, resolution.via), (v(2, 1, 0), BindVia15::Default));
        let resolution = table.resolve15(&reference("_bar", VersionRef15::Unversioned)).unwrap();
        assert_eq!((resolution.bound_version, resolution.via), (v(3, 0, 0), BindVia15::Highest));
    }

    #[test]
    fn exact_reference_binds_its_node() {
        let table = versioned_table();
        let resolution = table
            .resolve15(&reference("_foo", VersionRef15::Exact(v(1, 0, 0))))
            .unwrap();
        assert_eq!((resolution.bound_version, resolution.via), (v(1, 0, 0), BindVia15::Exact));
    }

    #[test]
    fn exact_reference_binds_a_compatible_newer_definition() {
        let table = versioned_table();
        let resolution = table
            .resolve15(&reference("_foo", VersionRef15::Exact(v(1, 7, 0))))
            .unwrap();
        assert_eq!((resolution.bound_version, resolution.via), (v(2, 1, 0), BindVia15::Compatible));
    }

    #[test]
    fn exact_reference_without_compatibility_reports_incompatible() {
        let table = versioned_table();
        assert_eq!(
            table.resolve15(&reference("_foo", VersionRef15::Exact(v(1, 2, 0)))),
            Err(VersionDiagnostic15::IncompatibleVersion {
                symbol: "_foo".to_string(),
                wanted: v(1, 2, 0),
                found: v(2, 1, 0),
            })
        );
        assert_eq!(
            table.resolve15(&reference("_foo", VersionRef15::Exact(v(9, 0, 0)))),
            Err(VersionDiagnostic15::MissingVersion {
                symbol: "_foo".to_string(),
                wanted: v(9, 0, 0),
            })
        );
    }

    #[test]
    fn minimum_reference_binds_the_smallest_sufficient_definition() {
        let table = versioned_table();
        let resolution = table
            .resolve15(&reference("_foo", VersionRef15::Minimum(v(1, 5, 0))))
            .unwrap();
        assert_eq!((resolution.bound_version, resolution.via), (v(2, 1, 0), BindVia15::Minimum));
        let resolution = table
            .resolve15(&reference("_foo", VersionRef15::Minimum(v(0, 9, 0))))
            .unwrap();
        assert_eq!(resolution.bound_version, v(1, 0, 0));
        assert_eq!(
            table.resolve15(&reference("_foo", VersionRef15::Minimum(v(3, 0, 0)))),
            Err(VersionDiagnostic15::MissingVersion {
                symbol: "_foo".to_string(),
                wanted: v(3, 0, 0),
            })
        );
    }

    #[test]
    fn version_table_rejects_duplicate_defaults_and_definitions() {
        let mut table = versioned_table();
        assert_eq!(
            table.add_definition15(def("_foo", v(4, 0, 0), true)),
            Err(VersionDiagnostic15::DuplicateDefault { symbol: "_foo".to_string() })
        );
        assert_eq!(
            table.add_definition15(def("_bar", v(3, 0, 0), false)),
            Err(VersionDiagnostic15::DuplicateDefinition {
                symbol: "_bar".to_string(),
                version: v(3, 0, 0),
            })
        );
        assert_eq!(table.definition_count15(), 3);
    }

    #[test]
    fn resolve_all_collects_resolutions_and_diagnostics() {
        let table = versioned_table();
        let (resolutions, diagnostics) = table.resolve_all15(&[
            reference("_foo", VersionRef15::Unversioned),
            reference("_missing", VersionRef15::Unversioned),
            reference("_bar", VersionRef15::Exact(v(3, 0, 0))),
        ]);
        assert_eq!(resolutions.len(), 2);
        assert_eq!(
            diagnostics,
            vec![VersionDiagnostic15::MissingSymbol { symbol: "_missing".to_string() }]
        );
    }

    fn test_policy() -> ValidationPolicy15 {
        let mut policy = ValidationPolicy15::new15("ios", v(17, 0, 0));
        policy.host_team_id = Some("TEAM123".to_string());
        policy
    }

    fn candidate(path: &str, signature: SignatureKind15) -> LibraryCandidate15 {
        LibraryCandidate15 {
            requested_path: path.to_string(),
            resolved_path: Some(path.to_string()),
            signature,
            team_id: None,
            platform: "ios".to_string(),
            min_os: v(15, 0, 0),
        }
    }

    #[test]
    fn validation_accepts_system_and_same_team_libraries() {
        let policy = test_policy();
        let system = candidate("/System/Library/Frameworks/UIKit.framework/UIKit", SignatureKind15::Unsigned);
        assert!(LibraryValidation15::validate15(&policy, &system).accepted);
        let mut own = candidate("/private/var/containers/App/Frameworks/Kit.dylib", SignatureKind15::SameTeam);
        own.team_id = Some("TEAM123".to_string());
        assert!(LibraryValidation15::validate15(&policy, &own).accepted);
    }

    #[test]
    fn validation_refuses_unsigned_and_adhoc_under_library_validation() {
        let policy = test_policy();
        let unsigned = candidate("/tmp/evil.dylib", SignatureKind15::Unsigned);
        let report = LibraryValidation15::validate15(&policy, &unsigned);
        assert_eq!(report.violations, vec![Violation15::UnsignedLibrary { path: "/tmp/evil.dylib".to_string() }]);
        let adhoc = candidate("/tmp/adhoc.dylib", SignatureKind15::AdHoc);
        let report = LibraryValidation15::validate15(&policy, &adhoc);
        assert_eq!(report.violations, vec![Violation15::AdHocNotAllowed { path: "/tmp/adhoc.dylib".to_string() }]);
    }

    #[test]
    fn validation_entitlements_relax_signature_checks() {
        let mut policy = test_policy();
        policy.disable_library_validation = true;
        let unsigned = candidate("/tmp/evil.dylib", SignatureKind15::Unsigned);
        assert!(LibraryValidation15::validate15(&policy, &unsigned).accepted);
        let mut policy = test_policy();
        policy.allow_ad_hoc = true;
        let adhoc = candidate("/tmp/adhoc.dylib", SignatureKind15::AdHoc);
        assert!(LibraryValidation15::validate15(&policy, &adhoc).accepted);
        let mut policy = test_policy();
        policy.hardened_runtime = false;
        assert!(LibraryValidation15::validate15(&policy, &unsigned).accepted);
    }

    #[test]
    fn validation_collects_every_violation() {
        let policy = test_policy();
        let mut bad = candidate("@rpath/Bad.dylib", SignatureKind15::SameTeam);
        bad.resolved_path = None;
        bad.team_id = Some("OTHER".to_string());
        bad.platform = "macos".to_string();
        bad.min_os = v(18, 0, 0);
        let report = LibraryValidation15::validate15(&policy, &bad);
        assert!(!report.accepted);
        assert_eq!(report.violations.len(), 4);
        assert!(matches!(report.violations[0], Violation15::UnresolvedPath { .. }));
        assert!(matches!(report.violations[1], Violation15::TeamMismatch { .. }));
        assert!(matches!(report.violations[2], Violation15::PlatformMismatch { .. }));
        assert!(matches!(report.violations[3], Violation15::MinimumOsTooNew { .. }));
    }

    #[test]
    fn validation_resolves_rpath_before_checking_system_trust() {
        let policy = test_policy();
        let mut lib = candidate("@rpath/libSystem.B.dylib", SignatureKind15::Unsigned);
        lib.resolved_path = Some("/usr/lib/libSystem.B.dylib".to_string());
        assert!(LibraryValidation15::validate15(&policy, &lib).accepted);
        let reports = LibraryValidation15::validate_all15(&policy, &[lib]);
        assert_eq!(reports.len(), 1);
        assert!(reports[0].accepted);
    }

    #[test]
    fn notifier_registration_replays_loaded_images_in_order() {
        let mut notifier = ImageNotifier15::new15();
        notifier.add_image15("/usr/lib/libSystem.B.dylib").unwrap();
        notifier.add_image15("/System/Library/Frameworks/Foundation.framework/Foundation").unwrap();
        let (id, replay) = notifier.register15(IMAGE_EVENT_ADD15 | IMAGE_EVENT_REMOVE15, None);
        assert_eq!(replay.len(), 2);
        assert!(replay.iter().all(|n| n.replay && n.notifier == id));
        assert_eq!(replay[0].image, "/usr/lib/libSystem.B.dylib");
        assert_eq!(replay[1].image, "/System/Library/Frameworks/Foundation.framework/Foundation");
    }

    #[test]
    fn notifier_delivers_adds_and_removes_in_registration_order() {
        let mut notifier = ImageNotifier15::new15();
        let (a, _) = notifier.register15(IMAGE_EVENT_ADD15 | IMAGE_EVENT_REMOVE15, None);
        let (b, _) = notifier.register15(IMAGE_EVENT_ADD15, None);
        let delivered = notifier.add_image15("/tmp/A.dylib").unwrap();
        let ids: Vec<u64> = delivered.iter().map(|n| n.notifier).collect();
        assert_eq!(ids, vec![a, b]);
        let delivered = notifier.remove_image15("/tmp/A.dylib").unwrap();
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].event, ImageEvent15::Remove);
        assert!(notifier.images15().is_empty());
    }

    #[test]
    fn notifier_rejects_duplicate_adds_and_missing_removes() {
        let mut notifier = ImageNotifier15::new15();
        notifier.add_image15("/tmp/A.dylib").unwrap();
        assert_eq!(
            notifier.add_image15("/tmp/A.dylib"),
            Err(Dyld15Error::DuplicateImage { image: "/tmp/A.dylib".to_string() })
        );
        assert_eq!(
            notifier.remove_image15("/tmp/B.dylib"),
            Err(Dyld15Error::UnknownImage { image: "/tmp/B.dylib".to_string() })
        );
    }

    #[test]
    fn notifier_failure_does_not_block_other_notifiers() {
        let mut notifier = ImageNotifier15::new15();
        let (bad, _) = notifier.register15(IMAGE_EVENT_ADD15, Some("/tmp/Boom.dylib"));
        let (good, _) = notifier.register15(IMAGE_EVENT_ADD15, None);
        let delivered = notifier.add_image15("/tmp/Boom.dylib").unwrap();
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].notifier, good);
        assert_eq!(
            notifier.failures15(),
            [NotifierFailure15 { notifier: bad, event: ImageEvent15::Add, image: "/tmp/Boom.dylib".to_string() }]
        );
    }

    #[test]
    fn notifier_registered_during_delivery_replays_after_it() {
        let mut notifier = ImageNotifier15::new15();
        notifier.add_image15("/tmp/First.dylib").unwrap();
        notifier.register15(IMAGE_EVENT_ADD15, None);
        let mut registered = false;
        let delivered = notifier
            .add_image_with_hook15("/tmp/Second.dylib", &mut |n, notifier| {
                if !registered {
                    registered = true;
                    let (_, replay) = notifier.register15(IMAGE_EVENT_ADD15, None);
                    assert!(replay.is_empty());
                    assert_eq!(n.image, "/tmp/Second.dylib");
                }
            })
            .unwrap();
        assert_eq!(delivered.len(), 3);
        assert_eq!(delivered[0].image, "/tmp/Second.dylib");
        assert!(!delivered[0].replay);
        assert!(delivered[1].replay);
        assert_eq!(delivered[1].image, "/tmp/First.dylib");
        assert!(delivered[2].replay);
        assert_eq!(delivered[2].image, "/tmp/Second.dylib");
    }

    #[test]
    fn notifier_unregister_stops_future_deliveries() {
        let mut notifier = ImageNotifier15::new15();
        let (id, _) = notifier.register15(IMAGE_EVENT_ADD15, None);
        assert!(notifier.unregister15(id));
        assert!(!notifier.unregister15(id));
        assert!(notifier.add_image15("/tmp/A.dylib").unwrap().is_empty());
        let delivered = notifier.add_images15(&["/tmp/B.dylib", "/tmp/C.dylib"]).unwrap();
        assert!(delivered.is_empty());
        assert_eq!(notifier.images15().len(), 3);
        assert_eq!(notifier.notifier_count15(), 0);
    }
}
