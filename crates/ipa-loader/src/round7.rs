//! IPA loader round 7: embedded-framework load-order
//! planning and provisioning-profile device matching.
//!
//! Round 3 discovers embedded frameworks with their
//! dependencies; nothing orders them. `plan_framework_load7`
//! walks the dependency closure from the main executable's
//! dependencies and produces the order dyld would load
//! them: dependencies first, stable in dependency order,
//! with weak dependencies allowed to stay missing.
//! Dependencies that name system frameworks, system
//! libraries, or HLE frameworks are classified instead of
//! reported missing; an `@rpath` framework dependency with
//! no matching embedded framework is a missing-dependency
//! issue, and a dependency cycle is reported with its
//! path. Embedded frameworks nothing reaches are listed
//! as present-but-unloaded (dyld loads them only on
//! `dlopen`), and duplicate framework identities are
//! flagged because dyld would pick one arbitrarily.
//!
//! `match_device7` is the device half of profile
//! evaluation, stricter than round 5's grant check: UDIDs
//! are normalized (case, hyphens, spaces) and validated
//! (40-hex legacy, 24-hex modern), duplicates and invalid
//! entries in `ProvisionedDevices` are reported, and the
//! device policy is named (enterprise all-devices,
//! explicit list, distribution with no list, or a
//! development profile — `get-task-allow` set — carrying
//! no devices, which covers nothing).
//! `assess_install7` combines expiry, application
//! identifier, and device matching into one verdict that
//! collects every reason instead of stopping at the
//! first failure.

use crate::round3::EmbeddedFramework;
use crate::round5::{application_id_covers5, ProvisioningProfile5};
use crate::HLE_FRAMEWORKS;
use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------
// Framework load-order planning
// ---------------------------------------------------------------------

/// One dependency edge: an install name plus whether the
/// link is weak (`LC_LOAD_WEAK_DYLIB`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameworkDependency7 {
    pub install_name: String,
    pub weak: bool,
}

impl FrameworkDependency7 {
    pub fn strong(install_name: &str) -> Self {
        Self {
            install_name: install_name.to_string(),
            weak: false,
        }
    }

    pub fn weak(install_name: &str) -> Self {
        Self {
            install_name: install_name.to_string(),
            weak: true,
        }
    }
}

/// A framework node for planning: the discovered framework
/// plus its dependency edges with weak flags. Discovery
/// records dependency names only, so `from_embedded7`
/// treats them as strong; callers with parsed load
/// commands can supply the weak flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameworkNode7 {
    pub framework: EmbeddedFramework,
    pub dependencies: Vec<FrameworkDependency7>,
}

impl FrameworkNode7 {
    pub fn from_embedded7(framework: EmbeddedFramework) -> Self {
        let dependencies = framework
            .dependencies
            .iter()
            .map(|name| FrameworkDependency7::strong(name))
            .collect();
        Self {
            framework,
            dependencies,
        }
    }

    pub fn with_dependencies7(
        framework: EmbeddedFramework,
        dependencies: Vec<FrameworkDependency7>,
    ) -> Self {
        Self {
            framework,
            dependencies,
        }
    }
}

/// How one dependency resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencyResolution7 {
    /// An embedded framework in the plan.
    Embedded(String),
    /// A system framework or library outside the IPA.
    System,
    /// A framework the runtime implements itself.
    Hle,
    /// An embedded-framework dependency with no match.
    Missing,
    /// A weak dependency with no match: tolerated.
    MissingWeak,
}

/// One dependency edge and its resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyEdge7 {
    pub from: String,
    pub install_name: String,
    pub weak: bool,
    pub resolution: DependencyResolution7,
}

/// One planned load step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameworkLoadStep7 {
    pub name: String,
    pub binary_path: String,
    /// Frameworks this step depends on, already loaded.
    pub depends_on: Vec<String>,
}

/// A problem found while planning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameworkPlanIssue7 {
    MissingDependency { from: String, install_name: String },
    DependencyCycle(Vec<String>),
    DuplicateFramework { name: String, count: usize },
    DuplicateInstallName { install_name: String, names: Vec<String> },
    MinimumOsTooNew {
        name: String,
        minimum_os: (u32, u32, u32),
        runtime_os: (u32, u32, u32),
    },
}

/// The load plan for an IPA's embedded frameworks.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FrameworkLoadPlan7 {
    /// Reachable frameworks in load order.
    pub order: Vec<FrameworkLoadStep7>,
    pub edges: Vec<DependencyEdge7>,
    /// Embedded frameworks nothing reachable depends on.
    pub unloaded: Vec<String>,
    pub issues: Vec<FrameworkPlanIssue7>,
    /// The highest minimum OS across the reachable set.
    pub effective_minimum_os: Option<(u32, u32, u32)>,
}

impl FrameworkLoadPlan7 {
    pub fn loadable(&self) -> bool {
        !self.issues.iter().any(|issue| {
            matches!(
                issue,
                FrameworkPlanIssue7::MissingDependency { .. }
                    | FrameworkPlanIssue7::DependencyCycle(_)
                    | FrameworkPlanIssue7::MinimumOsTooNew { .. }
            )
        })
    }

    pub fn ordered_names7(&self) -> Vec<&str> {
        self.order.iter().map(|step| step.name.as_str()).collect()
    }
}

/// The framework stem an install name refers to:
/// `@rpath/TestKit.framework/TestKit` -> `TestKit`,
/// `/usr/lib/libSystem.B.dylib` -> `libSystem.B`.
pub fn dependency_stem7(install_name: &str) -> String {
    if let Some(at) = install_name.find(".framework/") {
        let before = &install_name[..at];
        return before
            .rsplit('/')
            .next()
            .unwrap_or(before)
            .to_string();
    }
    install_name
        .rsplit('/')
        .next()
        .unwrap_or(install_name)
        .trim_end_matches(".dylib")
        .to_string()
}

fn is_system_dependency7(install_name: &str) -> bool {
    install_name.starts_with("/System/Library/")
        || install_name.starts_with("/usr/lib/")
        || install_name.starts_with("/System/iOSSupport/")
}

fn is_embedded_reference7(install_name: &str) -> bool {
    install_name.starts_with("@rpath/")
        || install_name.starts_with("@executable_path/")
        || install_name.starts_with("@loader_path/")
        || install_name.contains(".framework/")
}

/// Plan the load order for `nodes` reachable from
/// `main_dependencies` (the main executable's dependency
/// edges) on a runtime presenting `runtime_os`.
pub fn plan_framework_load7(
    nodes: &[FrameworkNode7],
    main_dependencies: &[FrameworkDependency7],
    runtime_os: (u32, u32, u32),
) -> FrameworkLoadPlan7 {
    let mut plan = FrameworkLoadPlan7::default();

    // Index frameworks by every identity a dependency can
    // use: bundle name, stem, install name, bundle id.
    let mut by_name: HashMap<String, usize> = HashMap::new();
    let mut by_stem: HashMap<String, usize> = HashMap::new();
    let mut by_install_name: HashMap<String, Vec<usize>> = HashMap::new();
    let mut name_counts: HashMap<&str, usize> = HashMap::new();
    for (index, node) in nodes.iter().enumerate() {
        let framework = &node.framework;
        *name_counts.entry(framework.name.as_str()).or_insert(0) += 1;
        by_name.entry(framework.name.clone()).or_insert(index);
        let stem = framework.name.trim_end_matches(".framework").to_string();
        by_stem.entry(stem).or_insert(index);
        if let Some(install_name) = &framework.install_name {
            by_install_name
                .entry(install_name.clone())
                .or_default()
                .push(index);
        }
        if let Some(bundle_id) = &framework.bundle_id {
            by_stem.entry(bundle_id.clone()).or_insert(index);
        }
    }
    for (name, count) in &name_counts {
        if *count > 1 {
            plan.issues.push(FrameworkPlanIssue7::DuplicateFramework {
                name: name.to_string(),
                count: *count,
            });
        }
    }
    for (install_name, indexes) in &by_install_name {
        if indexes.len() > 1 {
            plan.issues.push(FrameworkPlanIssue7::DuplicateInstallName {
                install_name: install_name.clone(),
                names: indexes
                    .iter()
                    .map(|i| nodes[*i].framework.name.clone())
                    .collect(),
            });
        }
    }

    let resolve = |install_name: &str| -> DependencyResolution7 {
        if let Some(indexes) = by_install_name.get(install_name) {
            return DependencyResolution7::Embedded(
                nodes[indexes[0]].framework.name.clone(),
            );
        }
        let stem = dependency_stem7(install_name);
        if let Some(index) = by_stem.get(&stem) {
            return DependencyResolution7::Embedded(nodes[*index].framework.name.clone());
        }
        if let Some(index) = by_name.get(&format!("{stem}.framework")) {
            return DependencyResolution7::Embedded(nodes[*index].framework.name.clone());
        }
        if HLE_FRAMEWORKS.contains(&stem.as_str()) {
            return DependencyResolution7::Hle;
        }
        if is_system_dependency7(install_name) {
            return DependencyResolution7::System;
        }
        DependencyResolution7::Missing
    };

    // Depth-first postorder from the main executable's
    // dependencies: dependencies load before dependents,
    // and sibling order follows dependency order.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Mark {
        Visiting,
        Done,
    }
    let mut marks: HashMap<usize, Mark> = HashMap::new();
    let mut stack: Vec<usize> = Vec::new();
    let mut cycle: Option<Vec<String>> = None;

    fn visit(
        index: usize,
        nodes: &[FrameworkNode7],
        by_name: &HashMap<String, usize>,
        resolve: &dyn Fn(&str) -> DependencyResolution7,
        marks: &mut HashMap<usize, Mark>,
        stack: &mut Vec<usize>,
        plan: &mut FrameworkLoadPlan7,
        cycle: &mut Option<Vec<String>>,
    ) {
        match marks.get(&index) {
            Some(Mark::Done) => return,
            Some(Mark::Visiting) => {
                if cycle.is_none() {
                    let start = stack.iter().position(|i| *i == index).unwrap_or(0);
                    let mut path: Vec<String> = stack[start..]
                        .iter()
                        .map(|i| nodes[*i].framework.name.clone())
                        .collect();
                    path.push(nodes[index].framework.name.clone());
                    *cycle = Some(path);
                }
                return;
            }
            None => {}
        }
        marks.insert(index, Mark::Visiting);
        stack.push(index);
        let mut depends_on: Vec<String> = Vec::new();
        for dependency in &nodes[index].dependencies {
            let resolution = resolve(&dependency.install_name);
            let resolution = match (&resolution, dependency.weak) {
                (DependencyResolution7::Missing, true) => DependencyResolution7::MissingWeak,
                _ => resolution,
            };
            plan.edges.push(DependencyEdge7 {
                from: nodes[index].framework.name.clone(),
                install_name: dependency.install_name.clone(),
                weak: dependency.weak,
                resolution: resolution.clone(),
            });
            match resolution {
                DependencyResolution7::Embedded(name) => {
                    if !depends_on.contains(&name) {
                        depends_on.push(name.clone());
                    }
                    if let Some(child) = by_name.get(&name) {
                        visit(
                            *child, nodes, by_name, resolve, marks, stack, plan, cycle,
                        );
                    }
                }
                DependencyResolution7::Missing => {
                    plan.issues.push(FrameworkPlanIssue7::MissingDependency {
                        from: nodes[index].framework.name.clone(),
                        install_name: dependency.install_name.clone(),
                    });
                }
                _ => {}
            }
        }
        stack.pop();
        marks.insert(index, Mark::Done);
        plan.order.push(FrameworkLoadStep7 {
            name: nodes[index].framework.name.clone(),
            binary_path: nodes[index].framework.binary_path.clone(),
            depends_on,
        });
    }

    for dependency in main_dependencies {
        let resolution = resolve(&dependency.install_name);
        let resolution = match (&resolution, dependency.weak) {
            (DependencyResolution7::Missing, true) => DependencyResolution7::MissingWeak,
            _ => resolution,
        };
        plan.edges.push(DependencyEdge7 {
            from: "<main>".to_string(),
            install_name: dependency.install_name.clone(),
            weak: dependency.weak,
            resolution: resolution.clone(),
        });
        match resolution {
            DependencyResolution7::Embedded(name) => {
                if let Some(index) = by_name.get(&name) {
                    visit(
                        *index,
                        nodes,
                        &by_name,
                        &resolve,
                        &mut marks,
                        &mut stack,
                        &mut plan,
                        &mut cycle,
                    );
                }
            }
            DependencyResolution7::Missing => {
                if is_embedded_reference7(&dependency.install_name) {
                    plan.issues.push(FrameworkPlanIssue7::MissingDependency {
                        from: "<main>".to_string(),
                        install_name: dependency.install_name.clone(),
                    });
                }
            }
            _ => {}
        }
    }

    if let Some(path) = cycle {
        plan.issues.push(FrameworkPlanIssue7::DependencyCycle(path));
        plan.order.clear();
    }

    let loaded: HashSet<&str> = plan.order.iter().map(|s| s.name.as_str()).collect();
    for node in nodes {
        if !loaded.contains(node.framework.name.as_str()) {
            plan.unloaded.push(node.framework.name.clone());
        }
    }
    for step in &plan.order {
        if let Some(node) = nodes.iter().find(|n| n.framework.name == step.name) {
            if let Some(minimum_os) = node.framework.minimum_os {
                plan.effective_minimum_os = Some(match plan.effective_minimum_os {
                    Some(current) => current.max(minimum_os),
                    None => minimum_os,
                });
                if minimum_os > runtime_os {
                    plan.issues.push(FrameworkPlanIssue7::MinimumOsTooNew {
                        name: step.name.clone(),
                        minimum_os,
                        runtime_os,
                    });
                }
            }
        }
    }
    plan
}

/// Convenience wrapper over discovered frameworks: their
/// dependency names are treated as strong links.
pub fn plan_discovered_frameworks7(
    frameworks: Vec<EmbeddedFramework>,
    main_dependencies: &[FrameworkDependency7],
    runtime_os: (u32, u32, u32),
) -> FrameworkLoadPlan7 {
    let nodes: Vec<FrameworkNode7> = frameworks
        .into_iter()
        .map(FrameworkNode7::from_embedded7)
        .collect();
    plan_framework_load7(&nodes, main_dependencies, runtime_os)
}

// ---------------------------------------------------------------------
// Provisioning device matching
// ---------------------------------------------------------------------

/// The device policy a profile carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevicePolicy7 {
    /// `ProvisionsAllDevices` (enterprise).
    AllDevices,
    /// An explicit `ProvisionedDevices` list.
    ExplicitList,
    /// No list and no `get-task-allow`: distribution.
    Distribution,
    /// `get-task-allow` set but no devices: a development
    /// profile that covers nothing.
    DevelopmentWithoutDevices,
}

/// The outcome of matching one device against a profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceMatch7 {
    pub policy: DevicePolicy7,
    /// True when the device may install under the profile.
    pub covered: bool,
    /// The normalized UDID that was checked, when one was
    /// supplied and valid.
    pub normalized_device: Option<String>,
    /// The profile entry that matched, as written.
    pub matched_entry: Option<String>,
    /// Normalized UDIDs listed more than once.
    pub duplicate_devices: Vec<String>,
    /// Entries that are not valid UDIDs, as written.
    pub invalid_devices: Vec<String>,
    /// Why the device is not covered, when it is not.
    pub reason: Option<String>,
}

/// Normalize a UDID for comparison: uppercase, with
/// hyphens and spaces removed.
pub fn normalize_udid7(udid: &str) -> String {
    udid.chars()
        .filter(|c| *c != '-' && !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// A UDID is valid when its normalized form is 40 hex
/// digits (legacy) or 24 hex digits (modern
/// `XXXXXXXX-XXXXXXXXXXXXXXXX`).
pub fn udid_is_valid7(udid: &str) -> bool {
    let normalized = normalize_udid7(udid);
    (normalized.len() == 40 || normalized.len() == 24)
        && normalized.chars().all(|c| c.is_ascii_hexdigit())
}

/// The device policy of a profile.
pub fn device_policy7(profile: &ProvisioningProfile5) -> DevicePolicy7 {
    if profile.provisions_all_devices {
        DevicePolicy7::AllDevices
    } else if !profile.provisioned_devices.is_empty() {
        DevicePolicy7::ExplicitList
    } else if profile.get_task_allow() {
        DevicePolicy7::DevelopmentWithoutDevices
    } else {
        DevicePolicy7::Distribution
    }
}

/// Match `device_udid` against the profile's device
/// policy, reporting list hygiene problems alongside.
pub fn match_device7(
    profile: &ProvisioningProfile5,
    device_udid: Option<&str>,
) -> DeviceMatch7 {
    let policy = device_policy7(profile);
    let mut seen: HashSet<String> = HashSet::new();
    let mut duplicate_devices: Vec<String> = Vec::new();
    let mut invalid_devices: Vec<String> = Vec::new();
    let mut normalized_entries: Vec<(String, &str)> = Vec::new();
    for entry in &profile.provisioned_devices {
        if !udid_is_valid7(entry) {
            invalid_devices.push(entry.clone());
            continue;
        }
        let normalized = normalize_udid7(entry);
        if !seen.insert(normalized.clone()) {
            if !duplicate_devices.contains(&normalized) {
                duplicate_devices.push(normalized.clone());
            }
            continue;
        }
        normalized_entries.push((normalized, entry.as_str()));
    }

    let mut result = DeviceMatch7 {
        policy,
        covered: false,
        normalized_device: None,
        matched_entry: None,
        duplicate_devices,
        invalid_devices,
        reason: None,
    };
    match policy {
        DevicePolicy7::AllDevices | DevicePolicy7::Distribution => {
            result.covered = true;
            if let Some(udid) = device_udid {
                if udid_is_valid7(udid) {
                    result.normalized_device = Some(normalize_udid7(udid));
                }
            }
        }
        DevicePolicy7::DevelopmentWithoutDevices => {
            result.reason = Some(
                "development profile (get-task-allow) provisions no devices".to_string(),
            );
        }
        DevicePolicy7::ExplicitList => match device_udid {
            None => {
                result.reason = Some("no device UDID supplied".to_string());
            }
            Some(udid) if !udid_is_valid7(udid) => {
                result.reason = Some(format!("device UDID {udid} is not a valid UDID"));
            }
            Some(udid) => {
                let normalized = normalize_udid7(udid);
                result.normalized_device = Some(normalized.clone());
                match normalized_entries
                    .iter()
                    .find(|(entry, _)| *entry == normalized)
                {
                    Some((_, written)) => {
                        result.covered = true;
                        result.matched_entry = Some(written.to_string());
                    }
                    None => {
                        result.reason = Some(format!(
                            "device {normalized} is not in ProvisionedDevices"
                        ));
                    }
                }
            }
        },
    }
    result
}

/// One reason an install is not covered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallBlocker7 {
    Expired { expired_seconds_ago: i64 },
    MissingApplicationId,
    BundleIdMismatch { application_id: String, bundle_id: String },
    DeviceNotCovered(String),
}

/// The combined install assessment for one profile,
/// bundle, device, and moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallAssessment7 {
    pub covered: bool,
    pub blockers: Vec<InstallBlocker7>,
    pub warnings: Vec<String>,
    pub device: DeviceMatch7,
    pub seconds_remaining: Option<i64>,
}

/// Assess an install against every profile rule at once:
/// expiry, application identifier, and device policy.
/// Warnings cover a profile created in the future and
/// device-list hygiene problems.
pub fn assess_install7(
    profile: &ProvisioningProfile5,
    bundle_id: &str,
    device_udid: Option<&str>,
    now_unix: i64,
) -> InstallAssessment7 {
    let mut blockers: Vec<InstallBlocker7> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let seconds_remaining = profile.expiration_unix.map(|exp| exp - now_unix);
    if let Some(remaining) = seconds_remaining {
        if remaining <= 0 {
            blockers.push(InstallBlocker7::Expired {
                expired_seconds_ago: -remaining,
            });
        }
    }
    if let Some(created) = profile.creation_unix {
        if created > now_unix {
            warnings.push(format!(
                "profile creation date is {} seconds in the future",
                created - now_unix
            ));
        }
    }
    match profile.application_identifier() {
        None => blockers.push(InstallBlocker7::MissingApplicationId),
        Some(application_id) => {
            if !application_id_covers5(&application_id, bundle_id) {
                blockers.push(InstallBlocker7::BundleIdMismatch {
                    application_id,
                    bundle_id: bundle_id.to_string(),
                });
            }
        }
    }
    let device = match_device7(profile, device_udid);
    if !device.covered {
        blockers.push(InstallBlocker7::DeviceNotCovered(
            device
                .reason
                .clone()
                .unwrap_or_else(|| "device not covered".to_string()),
        ));
    }
    if !device.duplicate_devices.is_empty() {
        warnings.push(format!(
            "ProvisionedDevices lists {} duplicate UDID(s)",
            device.duplicate_devices.len()
        ));
    }
    if !device.invalid_devices.is_empty() {
        warnings.push(format!(
            "ProvisionedDevices lists {} invalid UDID(s)",
            device.invalid_devices.len()
        ));
    }
    InstallAssessment7 {
        covered: blockers.is_empty(),
        blockers,
        warnings,
        device,
        seconds_remaining,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn framework(
        name: &str,
        install_name: &str,
        dependencies: &[&str],
        minimum_os: Option<(u32, u32, u32)>,
    ) -> EmbeddedFramework {
        EmbeddedFramework {
            name: name.to_string(),
            binary_path: format!("Payload/App.app/Frameworks/{name}/{}", name.trim_end_matches(".framework")),
            bundle_id: Some(format!("com.example.{}", name.trim_end_matches(".framework"))),
            version: Some("1.0".to_string()),
            build: Some("1".to_string()),
            minimum_os,
            install_name: Some(install_name.to_string()),
            dependencies: dependencies.iter().map(|d| d.to_string()).collect(),
            versioned_layout: false,
        }
    }

    fn node(
        name: &str,
        install_name: &str,
        dependencies: Vec<FrameworkDependency7>,
        minimum_os: Option<(u32, u32, u32)>,
    ) -> FrameworkNode7 {
        FrameworkNode7::with_dependencies7(
            framework(name, install_name, &[], minimum_os),
            dependencies,
        )
    }

    #[test]
    fn load_order_is_dependencies_first() {
        let nodes = vec![
            node(
                "Top.framework",
                "@rpath/Top.framework/Top",
                vec![
                    FrameworkDependency7::strong("@rpath/Mid.framework/Mid"),
                    FrameworkDependency7::strong("/System/Library/Frameworks/Foundation.framework/Foundation"),
                ],
                Some((16, 0, 0)),
            ),
            node(
                "Mid.framework",
                "@rpath/Mid.framework/Mid",
                vec![FrameworkDependency7::strong("@rpath/Leaf.framework/Leaf")],
                Some((15, 0, 0)),
            ),
            node("Leaf.framework", "@rpath/Leaf.framework/Leaf", vec![], Some((15, 0, 0))),
            node("Unused.framework", "@rpath/Unused.framework/Unused", vec![], None),
        ];
        let plan = plan_framework_load7(
            &nodes,
            &[FrameworkDependency7::strong("@rpath/Top.framework/Top")],
            (18, 0, 0),
        );
        assert!(plan.loadable(), "{:?}", plan.issues);
        assert_eq!(
            plan.ordered_names7(),
            vec!["Leaf.framework", "Mid.framework", "Top.framework"]
        );
        assert_eq!(plan.unloaded, vec!["Unused.framework".to_string()]);
        assert_eq!(plan.effective_minimum_os, Some((16, 0, 0)));
        assert_eq!(plan.order[2].depends_on, vec!["Mid.framework".to_string()]);
        assert!(plan.edges.iter().any(|e| matches!(
            e.resolution,
            DependencyResolution7::Hle
        )));
    }

    #[test]
    fn missing_and_weak_dependencies_are_classified() {
        let nodes = vec![node(
            "App.framework",
            "@rpath/App.framework/App",
            vec![
                FrameworkDependency7::strong("@rpath/Gone.framework/Gone"),
                FrameworkDependency7::weak("@rpath/Maybe.framework/Maybe"),
                FrameworkDependency7::strong("/usr/lib/libSystem.B.dylib"),
            ],
            None,
        )];
        let plan = plan_framework_load7(
            &nodes,
            &[FrameworkDependency7::strong("@rpath/App.framework/App")],
            (18, 0, 0),
        );
        assert!(!plan.loadable());
        assert!(plan.issues.iter().any(|i| matches!(
            i,
            FrameworkPlanIssue7::MissingDependency { install_name, .. }
                if install_name.contains("Gone")
        )));
        assert!(plan.edges.iter().any(|e| matches!(
            e.resolution,
            DependencyResolution7::MissingWeak
        )));
        assert!(plan.edges.iter().any(|e| matches!(
            e.resolution,
            DependencyResolution7::System
        )));
    }

    #[test]
    fn dependency_cycles_are_reported_with_paths() {
        let nodes = vec![
            node(
                "A.framework",
                "@rpath/A.framework/A",
                vec![FrameworkDependency7::strong("@rpath/B.framework/B")],
                None,
            ),
            node(
                "B.framework",
                "@rpath/B.framework/B",
                vec![FrameworkDependency7::strong("@rpath/A.framework/A")],
                None,
            ),
        ];
        let plan = plan_framework_load7(
            &nodes,
            &[FrameworkDependency7::strong("@rpath/A.framework/A")],
            (18, 0, 0),
        );
        assert!(!plan.loadable());
        assert!(plan.order.is_empty());
        assert!(plan.issues.iter().any(|i| matches!(
            i,
            FrameworkPlanIssue7::DependencyCycle(path)
                if path.first() == path.last() && path.len() == 3
        )));
    }

    #[test]
    fn minimum_os_and_duplicates_are_flagged() {
        let nodes = vec![
            node(
                "New.framework",
                "@rpath/New.framework/New",
                vec![],
                Some((19, 0, 0)),
            ),
            node(
                "New.framework",
                "@rpath/New.framework/New",
                vec![],
                Some((19, 0, 0)),
            ),
        ];
        let plan = plan_framework_load7(
            &nodes,
            &[FrameworkDependency7::strong("@rpath/New.framework/New")],
            (18, 0, 0),
        );
        assert!(!plan.loadable());
        assert!(plan.issues.iter().any(|i| matches!(
            i,
            FrameworkPlanIssue7::MinimumOsTooNew { .. }
        )));
        assert!(plan.issues.iter().any(|i| matches!(
            i,
            FrameworkPlanIssue7::DuplicateFramework { count: 2, .. }
        )));
        assert!(plan.issues.iter().any(|i| matches!(
            i,
            FrameworkPlanIssue7::DuplicateInstallName { .. }
        )));
    }

    fn profile(devices: Vec<&str>, all: bool, get_task_allow: bool) -> ProvisioningProfile5 {
        let mut entitlements = vec![(
            "application-identifier".to_string(),
            crate::PlistValue::String("TEAM123456.com.example.app".to_string()),
        )];
        if get_task_allow {
            entitlements.push((
                "get-task-allow".to_string(),
                crate::PlistValue::Bool(true),
            ));
        }
        ProvisioningProfile5 {
            name: "Test".to_string(),
            team_id: Some("TEAM123456".to_string()),
            team_name: None,
            app_id_name: None,
            expiration_unix: Some(2_000_000_000),
            creation_unix: Some(1_700_000_000),
            provisioned_devices: devices.iter().map(|d| d.to_string()).collect(),
            provisions_all_devices: all,
            entitlements,
        }
    }

    #[test]
    fn device_matching_normalizes_and_validates() {
        let p = profile(
            vec!["00008101-0011223344556677", "000081010011223344556677", "bogus"],
            false,
            true,
        );
        let matched = match_device7(&p, Some("00008101 0011223344556677"));
        assert!(matched.covered);
        assert_eq!(matched.policy, DevicePolicy7::ExplicitList);
        assert_eq!(
            matched.matched_entry.as_deref(),
            Some("00008101-0011223344556677")
        );
        assert_eq!(matched.duplicate_devices.len(), 1);
        assert_eq!(matched.invalid_devices, vec!["bogus".to_string()]);

        let missed = match_device7(&p, Some("00008101-8899AABBCCDDEEFF"));
        assert!(!missed.covered);
        assert!(missed.reason.unwrap().contains("not in ProvisionedDevices"));

        let invalid = match_device7(&p, Some("not-a-udid"));
        assert!(!invalid.covered);
        assert!(invalid.reason.unwrap().contains("not a valid UDID"));
    }

    #[test]
    fn device_policies_cover_and_refuse() {
        let enterprise = profile(vec![], true, false);
        assert!(match_device7(&enterprise, None).covered);
        assert_eq!(
            match_device7(&enterprise, None).policy,
            DevicePolicy7::AllDevices
        );

        let distribution = profile(vec![], false, false);
        assert!(match_device7(&distribution, Some("00008101-0011223344556677")).covered);

        let dev_empty = profile(vec![], false, true);
        let result = match_device7(&dev_empty, Some("00008101-0011223344556677"));
        assert!(!result.covered);
        assert_eq!(result.policy, DevicePolicy7::DevelopmentWithoutDevices);
    }

    #[test]
    fn install_assessment_collects_every_blocker() {
        let mut p = profile(vec!["00008101-0011223344556677"], false, true);
        p.expiration_unix = Some(1_600_000_000);
        let assessment = assess_install7(
            &p,
            "com.other.app",
            Some("00008101-8899AABBCCDDEEFF"),
            1_700_000_000,
        );
        assert!(!assessment.covered);
        assert_eq!(assessment.blockers.len(), 3);
        assert!(assessment
            .blockers
            .iter()
            .any(|b| matches!(b, InstallBlocker7::Expired { .. })));
        assert!(assessment
            .blockers
            .iter()
            .any(|b| matches!(b, InstallBlocker7::BundleIdMismatch { .. })));
        assert!(assessment
            .blockers
            .iter()
            .any(|b| matches!(b, InstallBlocker7::DeviceNotCovered(_))));

        let ok = assess_install7(
            &profile(vec!["00008101-0011223344556677"], false, true),
            "com.example.app",
            Some("000081010011223344556677"),
            1_700_000_000,
        );
        assert!(ok.covered, "{:?}", ok.blockers);
        assert_eq!(ok.seconds_remaining, Some(300_000_000));
    }

    #[test]
    fn udid_validation_accepts_both_formats() {
        assert!(udid_is_valid7("00008101-0011223344556677"));
        assert!(udid_is_valid7("a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4"));
        assert!(!udid_is_valid7("00008101-001122334455667"));
        assert!(!udid_is_valid7("zzzzzzzz-0011223344556677"));
        assert_eq!(
            normalize_udid7("00008101-0011223344556677"),
            "000081010011223344556677"
        );
    }
}
