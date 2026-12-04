//! Mach-O loader round 12: platform auditing over every
//! `LC_BUILD_VERSION`, image-candidate selection, and an
//! embedded dylib/framework load planner.
//!
//! Round 7 assesses one image from the *first*
//! `LC_BUILD_VERSION` it finds, and round 5 resolves one
//! dependency name against one loader chain. Real bundles
//! need the layer above both: an image carrying two
//! build-version commands (a linker or packaging bug) must
//! not silently load on whichever came first; a fat
//! framework directory holds several slices and the loader
//! must pick the one slice whose platform, architecture,
//! and deployment target fit; and an app's embedded
//! frameworks form a graph whose load order, weak edges,
//! cycles, and install-name mismatches decide whether the
//! launch binds at all. The registry still lists shipped
//! dylib/framework loading as missing machinery; this round
//! builds the planning half of it.
//!
//! `build_versions12` parses every `LC_BUILD_VERSION` in
//! command order. `audit_platform12` classifies each
//! platform value (device/simulator, family), treats exact
//! duplicates as a warning and conflicting commands as a
//! violation with no effective build version, and validates
//! the surviving command through round 7.
//! `select_image_candidate12` ranks slice candidates for a
//! target and reports why each loser lost.
//! `plan_embedded_load12` walks the dependency graph from
//! the main executable: system paths are HLE-provided,
//! embedded names resolve through round 5's runpath search
//! with install-name and platform checks per candidate,
//! weak misses are recorded without failing the plan,
//! cycles are reported and broken for ordering, and the
//! result is a dependencies-first load order.

use crate::round5::{
    image_install_name5, image_rpaths5, resolve_dependency5, RpathImage5,
    LC_LOAD_DYLIB, LC_LOAD_UPWARD_DYLIB, LC_LOAD_WEAK_DYLIB, LC_REEXPORT_DYLIB,
};
use crate::round7::{
    validate_build_version7, DeploymentReport7, DeploymentTarget7, DeploymentViolation7,
};
use crate::LoaderError;
use macho_parser::round2::load_commands;
use macho_parser::round3::{
    platform_name, BuildToolVersion, BuildVersion, PLATFORM_BRIDGEOS,
    PLATFORM_DRIVERKIT, PLATFORM_FIRMWARE, PLATFORM_IOS, PLATFORM_IOSSIMULATOR,
    PLATFORM_MACCATALYST, PLATFORM_MACOS, PLATFORM_SEPOS, PLATFORM_TVOS, PLATFORM_TVOSSIMULATOR,
    PLATFORM_VISIONOS, PLATFORM_VISIONOSSIMULATOR, PLATFORM_WATCHOS, PLATFORM_WATCHOSSIMULATOR,
};
use macho_parser::LC_BUILD_VERSION;
use std::collections::{HashMap, HashSet};

fn meta_err12(msg: String) -> LoaderError {
    LoaderError::InvalidMetadata(msg)
}

// ---------------------------------------------------------------------
// Platform classification
// ---------------------------------------------------------------------

/// The product family a platform value belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformFamily12 {
    /// iOS, tvOS, watchOS, visionOS and their simulators.
    AppleMobile,
    /// macOS, Mac Catalyst, DriverKit.
    Mac,
    /// bridgeOS, firmware, sepOS: not app platforms.
    Firmware,
    /// A value `mach-o/loader.h` does not name.
    Unknown,
}

/// One classified `LC_BUILD_VERSION` platform value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformClass12 {
    pub raw: u32,
    pub name: Option<&'static str>,
    pub family: PlatformFamily12,
    /// True for the simulator variants.
    pub simulator: bool,
    /// The device platform a simulator value pairs with,
    /// or the value itself for device platforms.
    pub device_platform: u32,
}

impl PlatformClass12 {
    /// True when this platform can run on a target whose
    /// platform is `target_platform`: exact matches only.
    /// A simulator slice never satisfies a device target,
    /// and Mac Catalyst never satisfies iOS.
    pub fn satisfies12(&self, target_platform: u32) -> bool {
        self.raw == target_platform
    }

    /// True for a simulator value whose device platform is
    /// `target_platform` (the classic wrong-slice error).
    pub fn is_simulator_of12(&self, target_platform: u32) -> bool {
        self.simulator && self.device_platform == target_platform
    }
}

/// Classify one platform value.
pub fn classify_platform12(raw: u32) -> PlatformClass12 {
    let (family, simulator, device_platform) = match raw {
        PLATFORM_IOS => (PlatformFamily12::AppleMobile, false, PLATFORM_IOS),
        PLATFORM_IOSSIMULATOR => (PlatformFamily12::AppleMobile, true, PLATFORM_IOS),
        PLATFORM_TVOS => (PlatformFamily12::AppleMobile, false, PLATFORM_TVOS),
        PLATFORM_TVOSSIMULATOR => (PlatformFamily12::AppleMobile, true, PLATFORM_TVOS),
        PLATFORM_WATCHOS => (PlatformFamily12::AppleMobile, false, PLATFORM_WATCHOS),
        PLATFORM_WATCHOSSIMULATOR => (PlatformFamily12::AppleMobile, true, PLATFORM_WATCHOS),
        PLATFORM_VISIONOS => (PlatformFamily12::AppleMobile, false, PLATFORM_VISIONOS),
        PLATFORM_VISIONOSSIMULATOR => (PlatformFamily12::AppleMobile, true, PLATFORM_VISIONOS),
        PLATFORM_MACOS => (PlatformFamily12::Mac, false, PLATFORM_MACOS),
        PLATFORM_MACCATALYST => (PlatformFamily12::Mac, false, PLATFORM_MACOS),
        PLATFORM_DRIVERKIT => (PlatformFamily12::Mac, false, PLATFORM_MACOS),
        PLATFORM_BRIDGEOS | PLATFORM_FIRMWARE | PLATFORM_SEPOS => {
            (PlatformFamily12::Firmware, false, raw)
        }
        _ => (PlatformFamily12::Unknown, false, raw),
    };
    PlatformClass12 {
        raw,
        name: platform_name(raw),
        family,
        simulator,
        device_platform,
    }
}

/// The classified catalog of the fourteen named platform
/// values, in `mach-o/loader.h` order.
pub fn platform_catalog12() -> Vec<PlatformClass12> {
    (1..=14).map(classify_platform12).collect()
}

// ---------------------------------------------------------------------
// Every LC_BUILD_VERSION, audited together
// ---------------------------------------------------------------------

/// Parse every `LC_BUILD_VERSION` command in the image,
/// in command order. Round 7's `find_build_version`
/// stops at the first; this keeps them all so conflicts
/// are visible.
pub fn build_versions12(data: &[u8]) -> Result<Vec<BuildVersion>, LoaderError> {
    let commands = load_commands(data)
        .map_err(|e| meta_err12(format!("load commands unreadable: {e}")))?;
    let mut out = Vec::new();
    for view in commands {
        if view.cmd != LC_BUILD_VERSION {
            continue;
        }
        if view.body.len() < 16 {
            return Err(meta_err12(format!(
                "LC_BUILD_VERSION body is {} bytes, need 16",
                view.body.len()
            )));
        }
        let word = |at: usize| u32::from_le_bytes(view.body[at..at + 4].try_into().unwrap());
        let ntools = word(12) as usize;
        if ntools > 1024 {
            return Err(meta_err12(format!(
                "LC_BUILD_VERSION claims {ntools} tools"
            )));
        }
        if view.body.len() < 16 + ntools * 8 {
            return Err(meta_err12(
                "LC_BUILD_VERSION tool entries run past the command".to_string(),
            ));
        }
        let mut tools = Vec::with_capacity(ntools);
        for i in 0..ntools {
            let at = 16 + i * 8;
            tools.push(BuildToolVersion {
                tool: word(at),
                version: word(at + 4),
            });
        }
        out.push(BuildVersion {
            platform: word(0),
            minos: word(4),
            sdk: word(8),
            tools,
        });
    }
    Ok(out)
}

/// A platform-audit finding. Violations block loading;
/// warnings do not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformIssue12 {
    /// No `LC_BUILD_VERSION` at all (the legacy
    /// `LC_VERSION_MIN_*` fallback is round 7's job; this
    /// audit only speaks for build-version commands).
    MissingBuildVersion,
    /// The same command repeated verbatim.
    DuplicateBuildVersion { count: usize },
    /// Two commands disagree on platform, minimum OS, or
    /// SDK. There is no effective build version.
    ConflictingBuildVersions { first: u32, other: u32 },
    /// A simulator slice presented to a device target.
    SimulatorForDeviceTarget { platform: u32, target: u32 },
    /// A firmware-family platform in an app image.
    FirmwarePlatform { platform: u32 },
    /// A round 7 violation on the effective command.
    Deployment(DeploymentViolation7),
}

/// The platform audit for one image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformAudit12 {
    /// Every build-version command found, in order.
    pub builds: Vec<BuildVersion>,
    /// Index of the effective command, when one survives.
    pub effective: Option<usize>,
    /// Classification of the effective platform.
    pub platform: Option<PlatformClass12>,
    /// Round 7's report on the effective command.
    pub deployment: Option<DeploymentReport7>,
    pub issues: Vec<PlatformIssue12>,
}

impl PlatformAudit12 {
    pub fn loadable12(&self) -> bool {
        self.effective.is_some()
            && !self.issues.iter().any(|issue| {
                matches!(
                    issue,
                    PlatformIssue12::MissingBuildVersion
                        | PlatformIssue12::ConflictingBuildVersions { .. }
                        | PlatformIssue12::SimulatorForDeviceTarget { .. }
                        | PlatformIssue12::FirmwarePlatform { .. }
                        | PlatformIssue12::Deployment(_)
                )
            })
    }

    pub fn effective_build12(&self) -> Option<&BuildVersion> {
        self.effective.and_then(|i| self.builds.get(i))
    }
}

/// Audit every build-version command in `data` against a
/// deployment target.
pub fn audit_platform12(
    data: &[u8],
    target: &DeploymentTarget7,
) -> Result<PlatformAudit12, LoaderError> {
    let builds = build_versions12(data)?;
    let mut issues = Vec::new();
    if builds.is_empty() {
        issues.push(PlatformIssue12::MissingBuildVersion);
        return Ok(PlatformAudit12 {
            builds,
            effective: None,
            platform: None,
            deployment: None,
            issues,
        });
    }
    let first = &builds[0];
    let mut conflict: Option<u32> = None;
    let mut duplicates = 0usize;
    for other in &builds[1..] {
        if other == first {
            duplicates += 1;
        } else if other.platform != first.platform
            || other.minos != first.minos
            || other.sdk != first.sdk
        {
            conflict = Some(other.platform);
        }
    }
    if duplicates > 0 {
        issues.push(PlatformIssue12::DuplicateBuildVersion {
            count: duplicates + 1,
        });
    }
    if let Some(other_platform) = conflict {
        issues.push(PlatformIssue12::ConflictingBuildVersions {
            first: first.platform,
            other: other_platform,
        });
        return Ok(PlatformAudit12 {
            builds,
            effective: None,
            platform: None,
            deployment: None,
            issues,
        });
    }
    let class = classify_platform12(first.platform);
    if class.is_simulator_of12(target.platform) {
        issues.push(PlatformIssue12::SimulatorForDeviceTarget {
            platform: first.platform,
            target: target.platform,
        });
    }
    if class.family == PlatformFamily12::Firmware {
        issues.push(PlatformIssue12::FirmwarePlatform {
            platform: first.platform,
        });
    }
    let deployment = validate_build_version7(first, target);
    for violation in &deployment.violations {
        // The simulator case is already named precisely;
        // round 7's generic mismatch would duplicate it.
        if matches!(violation, DeploymentViolation7::PlatformMismatch { .. })
            && class.is_simulator_of12(target.platform)
        {
            continue;
        }
        issues.push(PlatformIssue12::Deployment(violation.clone()));
    }
    Ok(PlatformAudit12 {
        builds,
        effective: Some(0),
        platform: Some(class),
        deployment: Some(deployment),
        issues,
    })
}

// ---------------------------------------------------------------------
// Image-candidate (slice) selection
// ---------------------------------------------------------------------

/// The architecture of one candidate slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch12 {
    Arm64,
    Arm64e,
    Arm64_32,
    X86_64,
    Other(u32),
}

impl Arch12 {
    /// Rank for an ARM64 target that may or may not accept
    /// pointer-authenticated code. Lower is better; `None`
    /// cannot run.
    fn rank12(&self, pointer_auth: bool) -> Option<u32> {
        match self {
            Arch12::Arm64e => Some(if pointer_auth { 0 } else { 1 }),
            Arch12::Arm64 => Some(if pointer_auth { 1 } else { 0 }),
            _ => None,
        }
    }
}

/// One slice candidate for selection: a fat-binary slice
/// or one framework binary among several.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageCandidate12 {
    pub path: String,
    pub arch: Arch12,
    pub platform: u32,
    pub min_os: (u32, u32, u32),
    pub sdk: (u32, u32, u32),
    pub byte_len: u64,
}

impl ImageCandidate12 {
    pub fn new12(path: &str, arch: Arch12, platform: u32) -> Self {
        Self {
            path: path.to_string(),
            arch,
            platform,
            min_os: (15, 0, 0),
            sdk: (18, 0, 0),
            byte_len: 0,
        }
    }

    pub fn versions12(mut self, min_os: (u32, u32, u32), sdk: (u32, u32, u32)) -> Self {
        self.min_os = min_os;
        self.sdk = sdk;
        self
    }
}

/// Why one candidate lost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CandidateRejection12 {
    WrongPlatform { platform: u32 },
    SimulatorSlice,
    UnsupportedArch,
    RequiresNewerOs { min_os: (u32, u32, u32) },
    SdkBeforeMinOs,
    ZeroVersion,
    /// Eligible, but another candidate ranked higher.
    Outranked { winner: String },
}

/// The selection verdict over a candidate set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateSelection12 {
    /// How many candidates were examined.
    pub examined: usize,
    /// Path of the winning candidate, when one fits.
    pub winner: Option<String>,
    /// Every loser with its reason, in input order.
    pub rejected: Vec<(String, CandidateRejection12)>,
}

impl CandidateSelection12 {
    pub fn rejection_for12(&self, path: &str) -> Option<&CandidateRejection12> {
        self.rejected
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, reason)| reason)
    }
}

/// Select the slice a target should load: exact platform,
/// runnable architecture (arm64e first when the target
/// accepts pointer authentication), minimum OS the target
/// satisfies, then the closest minimum OS, the newest
/// SDK, and the smallest image as tie-breaks.
pub fn select_image_candidate12(
    candidates: &[ImageCandidate12],
    target: &DeploymentTarget7,
    pointer_auth: bool,
) -> CandidateSelection12 {
    let mut rejected: Vec<(String, CandidateRejection12)> = Vec::new();
    let mut eligible: Vec<(usize, &ImageCandidate12, u32)> = Vec::new();
    for (index, candidate) in candidates.iter().enumerate() {
        let class = classify_platform12(candidate.platform);
        let reason = if class.is_simulator_of12(target.platform) {
            Some(CandidateRejection12::SimulatorSlice)
        } else if !class.satisfies12(target.platform) {
            Some(CandidateRejection12::WrongPlatform {
                platform: candidate.platform,
            })
        } else if candidate.min_os == (0, 0, 0) || candidate.sdk == (0, 0, 0) {
            Some(CandidateRejection12::ZeroVersion)
        } else if candidate.sdk < candidate.min_os {
            Some(CandidateRejection12::SdkBeforeMinOs)
        } else if candidate.min_os > target.os {
            Some(CandidateRejection12::RequiresNewerOs {
                min_os: candidate.min_os,
            })
        } else {
            None
        };
        if let Some(reason) = reason {
            rejected.push((candidate.path.clone(), reason));
            continue;
        }
        match candidate.arch.rank12(pointer_auth) {
            Some(rank) => eligible.push((index, candidate, rank)),
            None => rejected.push((candidate.path.clone(), CandidateRejection12::UnsupportedArch)),
        }
    }
    eligible.sort_by(|a, b| {
        a.2.cmp(&b.2)
            .then_with(|| b.1.min_os.cmp(&a.1.min_os))
            .then_with(|| b.1.sdk.cmp(&a.1.sdk))
            .then_with(|| a.1.byte_len.cmp(&b.1.byte_len))
            .then_with(|| a.1.path.cmp(&b.1.path))
            .then_with(|| a.0.cmp(&b.0))
    });
    let winner = eligible.first().map(|(_, c, _)| c.path.clone());
    if let Some(winner_path) = &winner {
        for (_, candidate, _) in &eligible[1..] {
            rejected.push((
                candidate.path.clone(),
                CandidateRejection12::Outranked {
                    winner: winner_path.clone(),
                },
            ));
        }
    }
    // Keep rejections in input order for stable reports.
    let order: HashMap<&str, usize> = candidates
        .iter()
        .enumerate()
        .map(|(i, c)| (c.path.as_str(), i))
        .collect();
    rejected.sort_by_key(|(path, _)| order.get(path.as_str()).copied().unwrap_or(usize::MAX));
    CandidateSelection12 {
        examined: candidates.len(),
        winner,
        rejected,
    }
}

// ---------------------------------------------------------------------
// Embedded load planning
// ---------------------------------------------------------------------

/// How one dependency edge was declared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencyKind12 {
    Normal,
    Weak,
    Reexport,
    Upward,
}

/// One dependency edge with its declared kind. Round 5
/// keeps only the weak flag; the planner needs reexport
/// and upward edges too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyEdge12 {
    pub install_name: String,
    pub kind: DependencyKind12,
}

impl DependencyEdge12 {
    pub fn is_weak12(&self) -> bool {
        self.kind == DependencyKind12::Weak
    }
}

/// Every dependency edge of an image, with kinds, in
/// command order.
pub fn image_dependency_edges12(data: &[u8]) -> Result<Vec<DependencyEdge12>, LoaderError> {
    let commands = load_commands(data)
        .map_err(|e| meta_err12(format!("load commands unreadable: {e}")))?;
    let mut out = Vec::new();
    for view in commands {
        let kind = match view.cmd {
            LC_LOAD_DYLIB => DependencyKind12::Normal,
            LC_LOAD_WEAK_DYLIB => DependencyKind12::Weak,
            LC_REEXPORT_DYLIB => DependencyKind12::Reexport,
            LC_LOAD_UPWARD_DYLIB => DependencyKind12::Upward,
            _ => continue,
        };
        // dylib_command name offset is body[0..4]; the
        // string sits at that offset from the command start.
        if view.body.len() < 4 {
            continue;
        }
        let offset = u32::from_le_bytes(view.body[0..4].try_into().unwrap()) as usize;
        let Some(bytes) = view.body.get(offset.saturating_sub(8)..) else {
            continue;
        };
        let Some(end) = bytes.iter().position(|&b| b == 0) else {
            continue;
        };
        out.push(DependencyEdge12 {
            install_name: String::from_utf8_lossy(&bytes[..end]).into_owned(),
            kind,
        });
    }
    Ok(out)
}

/// One image the planner knows about: the main executable
/// or an embedded dylib/framework binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedImage12 {
    /// Bundle-relative path, e.g.
    /// `/App.app/Frameworks/Foo.framework/Foo`.
    pub path: String,
    /// `LC_ID_DYLIB`, when the image declares one.
    pub install_name: Option<String>,
    pub rpaths: Vec<String>,
    pub dependencies: Vec<DependencyEdge12>,
    /// Platform audit verdict for this image.
    pub platform_loadable: bool,
    pub platform: Option<u32>,
}

impl EmbeddedImage12 {
    /// Read the planning facts out of one image's bytes.
    pub fn from_bytes12(
        path: &str,
        data: &[u8],
        target: &DeploymentTarget7,
    ) -> Result<Self, LoaderError> {
        let audit = audit_platform12(data, target)?;
        Ok(Self {
            path: path.to_string(),
            install_name: image_install_name5(data)?,
            rpaths: image_rpaths5(data)?,
            dependencies: image_dependency_edges12(data)?,
            platform_loadable: audit.loadable12(),
            platform: audit.platform.map(|p| p.raw),
        })
    }
}

/// How one dependency edge resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EdgeResolution12 {
    /// A system path the HLE layer provides.
    SystemProvided,
    /// An embedded image, by path.
    Embedded { path: String },
    /// An upward edge satisfied by the main executable.
    UpwardToMain,
    /// A weak edge with no embedded image: recorded, not
    /// fatal.
    WeakMissing,
    /// A strong edge nothing satisfies.
    Missing,
}

/// One resolved (or unresolved) dependency edge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedEdge12 {
    pub from: String,
    pub install_name: String,
    pub kind: DependencyKind12,
    pub resolution: EdgeResolution12,
    /// Runpath candidates tried, in order.
    pub candidates: Vec<String>,
}

/// A load-plan finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadPlanIssue12 {
    MissingDependency { from: String, install_name: String },
    WeakDependencyMissing { from: String, install_name: String },
    /// The file found at a candidate path declares a
    /// different install name than the edge asked for.
    InstallNameMismatch {
        from: String,
        install_name: String,
        found_path: String,
        declared: String,
    },
    /// Two embedded images declare the same install name.
    DuplicateInstallName { install_name: String, paths: Vec<String> },
    /// An embedded image failed its platform audit.
    PlatformIncompatible { path: String, platform: Option<u32> },
    /// A dependency cycle; ordering breaks the back-edge.
    Cycle { members: Vec<String> },
    /// The main executable path was not in the image set.
    MainNotFound { path: String },
}

/// The embedded load plan for one app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedLoadPlan12 {
    /// Dependencies-first load order (the main executable
    /// is not listed; it loads first by definition).
    pub load_order: Vec<String>,
    pub edges: Vec<PlannedEdge12>,
    pub issues: Vec<LoadPlanIssue12>,
}

impl EmbeddedLoadPlan12 {
    /// True when every strong edge resolved to a loadable
    /// embedded image or a system path.
    pub fn is_loadable12(&self) -> bool {
        !self.issues.iter().any(|issue| {
            matches!(
                issue,
                LoadPlanIssue12::MissingDependency { .. }
                    | LoadPlanIssue12::PlatformIncompatible { .. }
                    | LoadPlanIssue12::MainNotFound { .. }
            )
        })
    }

    pub fn embedded_count12(&self) -> usize {
        self.edges
            .iter()
            .filter(|e| matches!(e.resolution, EdgeResolution12::Embedded { .. }))
            .count()
    }

    pub fn system_count12(&self) -> usize {
        self.edges
            .iter()
            .filter(|e| e.resolution == EdgeResolution12::SystemProvided)
            .count()
    }

    pub fn weak_missing_count12(&self) -> usize {
        self.edges
            .iter()
            .filter(|e| e.resolution == EdgeResolution12::WeakMissing)
            .count()
    }
}

fn is_system_path12(install_name: &str) -> bool {
    install_name.starts_with("/System/Library/")
        || install_name.starts_with("/usr/lib/")
        || install_name.starts_with("/Library/Frameworks/")
}

/// Plan the embedded load graph rooted at the main
/// executable. Resolution follows round 5's runpath
/// search (loader chain, in order), then checks each
/// existing candidate's declared install name and
/// platform verdict: a candidate that declares a
/// different install name is skipped with the mismatch
/// recorded, and the next candidate is tried.
pub fn plan_embedded_load12(main_path: &str, images: &[EmbeddedImage12]) -> EmbeddedLoadPlan12 {
    let mut issues: Vec<LoadPlanIssue12> = Vec::new();
    let by_path: HashMap<&str, &EmbeddedImage12> =
        images.iter().map(|i| (i.path.as_str(), i)).collect();
    if !by_path.contains_key(main_path) {
        issues.push(LoadPlanIssue12::MainNotFound {
            path: main_path.to_string(),
        });
        return EmbeddedLoadPlan12 {
            load_order: Vec::new(),
            edges: Vec::new(),
            issues,
        };
    }
    // Duplicate install names make resolution ambiguous;
    // name them once, then resolve by path as usual.
    let mut by_install: HashMap<&str, Vec<&str>> = HashMap::new();
    for image in images {
        if let Some(name) = &image.install_name {
            by_install.entry(name.as_str()).or_default().push(image.path.as_str());
        }
    }
    let mut duplicate_names: Vec<&str> = by_install
        .iter()
        .filter(|(_, paths)| paths.len() > 1)
        .map(|(name, _)| *name)
        .collect();
    duplicate_names.sort();
    for name in duplicate_names {
        let mut paths: Vec<String> = by_install[name].iter().map(|p| p.to_string()).collect();
        paths.sort();
        issues.push(LoadPlanIssue12::DuplicateInstallName {
            install_name: name.to_string(),
            paths,
        });
    }

    let main_install = by_path[main_path].install_name.clone();
    let mut edges: Vec<PlannedEdge12> = Vec::new();
    let mut load_order: Vec<String> = Vec::new();
    let mut state: HashMap<&str, u8> = HashMap::new(); // 1 = on stack, 2 = done
    let mut reported_cycles: HashSet<String> = HashSet::new();

    fn visit12<'a>(
        path: &'a str,
        stack: &mut Vec<&'a str>,
        by_path: &HashMap<&'a str, &'a EmbeddedImage12>,
        main_path: &str,
        main_install: &Option<String>,
        edges: &mut Vec<PlannedEdge12>,
        load_order: &mut Vec<String>,
        state: &mut HashMap<&'a str, u8>,
        issues: &mut Vec<LoadPlanIssue12>,
        reported_cycles: &mut HashSet<String>,
    ) {
        state.insert(path, 1);
        stack.push(path);
        let image = by_path[path];
        // Round 5's loader chain: the images that loaded
        // this one, nearest first.
        let loaders: Vec<String> = stack[..stack.len() - 1]
            .iter()
            .rev()
            .map(|p| p.to_string())
            .collect();
        let loader_image = RpathImage5 {
            path: image.path.clone(),
            rpaths: image.rpaths.clone(),
            loaders,
        };
        let rpath_images: Vec<RpathImage5> = stack
            .iter()
            .map(|p| {
                let img = by_path[p];
                RpathImage5 {
                    path: img.path.clone(),
                    rpaths: img.rpaths.clone(),
                    loaders: Vec::new(),
                }
            })
            .collect();
        for dependency in &image.dependencies {
            let name = dependency.install_name.as_str();
            if is_system_path12(name) {
                edges.push(PlannedEdge12 {
                    from: path.to_string(),
                    install_name: name.to_string(),
                    kind: dependency.kind,
                    resolution: EdgeResolution12::SystemProvided,
                    candidates: vec![name.to_string()],
                });
                continue;
            }
            if dependency.kind == DependencyKind12::Upward
                && (name == main_path || main_install.as_deref() == Some(name))
            {
                edges.push(PlannedEdge12 {
                    from: path.to_string(),
                    install_name: name.to_string(),
                    kind: dependency.kind,
                    resolution: EdgeResolution12::UpwardToMain,
                    candidates: vec![main_path.to_string()],
                });
                continue;
            }
            let (candidates, _) = resolve_dependency5(
                name,
                &loader_image,
                &rpath_images,
                main_path,
                &|candidate| by_path.contains_key(candidate),
            );
            // Walk the candidates in try order: the first
            // existing image whose declared install name
            // matches the edge (or declares none) wins.
            let mut winner: Option<&EmbeddedImage12> = None;
            let mut mismatches: Vec<(&EmbeddedImage12, String)> = Vec::new();
            for candidate in &candidates {
                let Some(found) = by_path.get(candidate.as_str()) else {
                    continue;
                };
                match &found.install_name {
                    Some(declared) if declared != name => {
                        mismatches.push((found, declared.clone()));
                    }
                    _ => {
                        winner = Some(found);
                        break;
                    }
                }
            }
            for (found, declared) in &mismatches {
                issues.push(LoadPlanIssue12::InstallNameMismatch {
                    from: path.to_string(),
                    install_name: name.to_string(),
                    found_path: found.path.clone(),
                    declared: declared.clone(),
                });
            }
            match winner {
                Some(found) => {
                    edges.push(PlannedEdge12 {
                        from: path.to_string(),
                        install_name: name.to_string(),
                        kind: dependency.kind,
                        resolution: EdgeResolution12::Embedded {
                            path: found.path.clone(),
                        },
                        candidates: candidates.clone(),
                    });
                    if !found.platform_loadable {
                        issues.push(LoadPlanIssue12::PlatformIncompatible {
                            path: found.path.clone(),
                            platform: found.platform,
                        });
                    }
                    match state.get(found.path.as_str()).copied().unwrap_or(0) {
                        0 => visit12(
                            found.path.as_str(),
                            stack,
                            by_path,
                            main_path,
                            main_install,
                            edges,
                            load_order,
                            state,
                            issues,
                            reported_cycles,
                        ),
                        1 => {
                            // Back-edge: report the cycle once.
                            let start = stack
                                .iter()
                                .position(|p| *p == found.path.as_str())
                                .unwrap_or(0);
                            let members: Vec<String> =
                                stack[start..].iter().map(|p| p.to_string()).collect();
                            let key = members.join(">");
                            if reported_cycles.insert(key) {
                                issues.push(LoadPlanIssue12::Cycle { members });
                            }
                        }
                        _ => {}
                    }
                }
                None => {
                    if dependency.is_weak12() {
                        issues.push(LoadPlanIssue12::WeakDependencyMissing {
                            from: path.to_string(),
                            install_name: name.to_string(),
                        });
                        edges.push(PlannedEdge12 {
                            from: path.to_string(),
                            install_name: name.to_string(),
                            kind: dependency.kind,
                            resolution: EdgeResolution12::WeakMissing,
                            candidates: candidates.clone(),
                        });
                    } else {
                        issues.push(LoadPlanIssue12::MissingDependency {
                            from: path.to_string(),
                            install_name: name.to_string(),
                        });
                        edges.push(PlannedEdge12 {
                            from: path.to_string(),
                            install_name: name.to_string(),
                            kind: dependency.kind,
                            resolution: EdgeResolution12::Missing,
                            candidates: candidates.clone(),
                        });
                    }
                }
            }
        }
        stack.pop();
        state.insert(path, 2);
        if path != main_path {
            load_order.push(path.to_string());
        }
    }

    let mut stack: Vec<&str> = Vec::new();
    visit12(
        main_path,
        &mut stack,
        &by_path,
        main_path,
        &main_install,
        &mut edges,
        &mut load_order,
        &mut state,
        &mut issues,
        &mut reported_cycles,
    );
    EmbeddedLoadPlan12 {
        load_order,
        edges,
        issues,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::round5::image_dependencies5;
    use macho_parser::round3::encode_version;

    fn push32(out: &mut Vec<u8>, value: u32) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    fn padded_command(cmd: u32, body: &[u8]) -> Vec<u8> {
        let cmdsize = (8 + body.len()).div_ceil(8) * 8;
        let mut out = Vec::new();
        push32(&mut out, cmd);
        push32(&mut out, cmdsize as u32);
        out.extend_from_slice(body);
        out.resize(cmdsize, 0);
        out
    }

    fn build_version_command(platform: u32, min_os: (u32, u32, u32), sdk: (u32, u32, u32)) -> Vec<u8> {
        let mut body = Vec::new();
        push32(&mut body, platform);
        push32(&mut body, encode_version(min_os.0, min_os.1, min_os.2));
        push32(&mut body, encode_version(sdk.0, sdk.1, sdk.2));
        push32(&mut body, 0); // ntools
        padded_command(LC_BUILD_VERSION, &body)
    }

    fn string_command(cmd: u32, header_words: usize, text: &str) -> Vec<u8> {
        let offset = 8 + header_words * 4;
        let mut body = Vec::new();
        push32(&mut body, offset as u32);
        for _ in 1..header_words {
            push32(&mut body, 0);
        }
        body.extend_from_slice(text.as_bytes());
        body.push(0);
        padded_command(cmd, &body)
    }

    fn macho12(commands: Vec<Vec<u8>>) -> Vec<u8> {
        let sizeofcmds: usize = commands.iter().map(|c| c.len()).sum();
        let mut out = Vec::new();
        push32(&mut out, 0xfeed_facf);
        push32(&mut out, 0x0100_000c);
        push32(&mut out, 0);
        push32(&mut out, 6);
        push32(&mut out, commands.len() as u32);
        push32(&mut out, sizeofcmds as u32);
        push32(&mut out, 0);
        push32(&mut out, 0);
        for command in commands {
            out.extend_from_slice(&command);
        }
        out
    }

    fn ios_image12(
        install_name: Option<&str>,
        rpaths: &[&str],
        deps: &[(u32, &str)],
    ) -> Vec<u8> {
        let mut commands = vec![build_version_command(PLATFORM_IOS, (15, 0, 0), (18, 0, 0))];
        if let Some(name) = install_name {
            commands.push(string_command(crate::round5::LC_ID_DYLIB, 4, name));
        }
        for rpath in rpaths {
            commands.push(string_command(crate::round5::LC_RPATH, 1, rpath));
        }
        for (cmd, name) in deps {
            commands.push(string_command(*cmd, 4, name));
        }
        macho12(commands)
    }

    #[test]
    fn platform_catalog_classifies_all_fourteen() {
        let catalog = platform_catalog12();
        assert_eq!(catalog.len(), 14);
        assert_eq!(catalog[1].name, Some("iOS"));
        assert!(catalog[6].simulator);
        assert_eq!(catalog[6].device_platform, PLATFORM_IOS);
        assert_eq!(catalog[4].family, PlatformFamily12::Firmware);
        assert_eq!(classify_platform12(99).family, PlatformFamily12::Unknown);
        assert!(classify_platform12(PLATFORM_IOS).satisfies12(PLATFORM_IOS));
        assert!(!classify_platform12(PLATFORM_IOSSIMULATOR).satisfies12(PLATFORM_IOS));
        assert!(!classify_platform12(PLATFORM_MACCATALYST).satisfies12(PLATFORM_IOS));
        assert!(classify_platform12(PLATFORM_IOSSIMULATOR).is_simulator_of12(PLATFORM_IOS));
    }

    #[test]
    fn audit_accepts_a_clean_ios_image() {
        let data = ios_image12(None, &[], &[]);
        let audit = audit_platform12(&data, &DeploymentTarget7::ios_runtime7()).unwrap();
        assert!(audit.loadable12());
        assert_eq!(audit.builds.len(), 1);
        assert_eq!(audit.effective_build12().unwrap().min_os(), (15, 0, 0));
        assert_eq!(audit.platform.unwrap().family, PlatformFamily12::AppleMobile);
    }

    #[test]
    fn audit_flags_conflicting_build_versions() {
        let data = macho12(vec![
            build_version_command(PLATFORM_IOS, (15, 0, 0), (18, 0, 0)),
            build_version_command(PLATFORM_IOS, (16, 0, 0), (18, 0, 0)),
        ]);
        let audit = audit_platform12(&data, &DeploymentTarget7::ios_runtime7()).unwrap();
        assert!(!audit.loadable12());
        assert_eq!(audit.effective, None);
        assert!(audit.issues.iter().any(|i| matches!(
            i,
            PlatformIssue12::ConflictingBuildVersions { .. }
        )));
        // build_versions12 keeps both, unlike find_build_version.
        assert_eq!(build_versions12(&data).unwrap().len(), 2);
        assert_eq!(
            macho_parser::round3::decode_version(build_versions12(&data).unwrap()[1].minos),
            (16, 0, 0)
        );
    }

    #[test]
    fn audit_tolerates_exact_duplicates_with_a_warning() {
        let command = build_version_command(PLATFORM_IOS, (15, 0, 0), (18, 0, 0));
        let data = macho12(vec![command.clone(), command]);
        let audit = audit_platform12(&data, &DeploymentTarget7::ios_runtime7()).unwrap();
        assert!(audit.loadable12());
        assert!(audit.issues.contains(&PlatformIssue12::DuplicateBuildVersion { count: 2 }));
    }

    #[test]
    fn audit_names_simulator_and_firmware_slices() {
        let sim = macho12(vec![build_version_command(
            PLATFORM_IOSSIMULATOR,
            (15, 0, 0),
            (18, 0, 0),
        )]);
        let audit = audit_platform12(&sim, &DeploymentTarget7::ios_runtime7()).unwrap();
        assert!(!audit.loadable12());
        assert!(audit.issues.contains(&PlatformIssue12::SimulatorForDeviceTarget {
            platform: PLATFORM_IOSSIMULATOR,
            target: PLATFORM_IOS,
        }));
        // No duplicate generic mismatch beside the precise issue.
        assert!(!audit.issues.iter().any(|i| matches!(
            i,
            PlatformIssue12::Deployment(DeploymentViolation7::PlatformMismatch { .. })
        )));

        let firmware = macho12(vec![build_version_command(
            PLATFORM_BRIDGEOS,
            (15, 0, 0),
            (18, 0, 0),
        )]);
        let audit = audit_platform12(&firmware, &DeploymentTarget7::ios_runtime7()).unwrap();
        assert!(!audit.loadable12());
        assert!(audit.issues.contains(&PlatformIssue12::FirmwarePlatform {
            platform: PLATFORM_BRIDGEOS,
        }));
    }

    #[test]
    fn audit_reports_missing_and_newer_os() {
        let bare = macho12(vec![]);
        let audit = audit_platform12(&bare, &DeploymentTarget7::ios_runtime7()).unwrap();
        assert_eq!(audit.issues, vec![PlatformIssue12::MissingBuildVersion]);

        let newer = macho12(vec![build_version_command(PLATFORM_IOS, (19, 0, 0), (19, 0, 0))]);
        let audit = audit_platform12(&newer, &DeploymentTarget7::ios_runtime7()).unwrap();
        assert!(!audit.loadable12());
        assert!(audit.issues.iter().any(|i| matches!(
            i,
            PlatformIssue12::Deployment(DeploymentViolation7::RequiresNewerOs { .. })
        )));
    }

    #[test]
    fn candidate_selection_picks_the_fitting_slice() {
        let target = DeploymentTarget7::ios_runtime7();
        let candidates = vec![
            ImageCandidate12::new12("sim", Arch12::Arm64, PLATFORM_IOSSIMULATOR),
            ImageCandidate12::new12("x86", Arch12::X86_64, PLATFORM_IOS),
            ImageCandidate12::new12("old", Arch12::Arm64, PLATFORM_IOS).versions12((14, 0, 0), (17, 0, 0)),
            ImageCandidate12::new12("new", Arch12::Arm64, PLATFORM_IOS).versions12((16, 0, 0), (18, 0, 0)),
            ImageCandidate12::new12("future", Arch12::Arm64, PLATFORM_IOS).versions12((19, 0, 0), (19, 0, 0)),
            ImageCandidate12::new12("mac", Arch12::Arm64, PLATFORM_MACOS),
        ];
        let selection = select_image_candidate12(&candidates, &target, false);
        assert_eq!(selection.examined, 6);
        assert_eq!(selection.winner.as_deref(), Some("new"));
        assert_eq!(
            selection.rejection_for12("sim"),
            Some(&CandidateRejection12::SimulatorSlice)
        );
        assert_eq!(
            selection.rejection_for12("x86"),
            Some(&CandidateRejection12::UnsupportedArch)
        );
        assert!(matches!(
            selection.rejection_for12("future"),
            Some(CandidateRejection12::RequiresNewerOs { .. })
        ));
        assert!(matches!(
            selection.rejection_for12("old"),
            Some(CandidateRejection12::Outranked { .. })
        ));
    }

    #[test]
    fn candidate_selection_prefers_arm64e_only_with_pointer_auth() {
        let target = DeploymentTarget7::ios_runtime7();
        let candidates = vec![
            ImageCandidate12::new12("arm64", Arch12::Arm64, PLATFORM_IOS),
            ImageCandidate12::new12("arm64e", Arch12::Arm64e, PLATFORM_IOS),
        ];
        assert_eq!(
            select_image_candidate12(&candidates, &target, true).winner.as_deref(),
            Some("arm64e")
        );
        assert_eq!(
            select_image_candidate12(&candidates, &target, false).winner.as_deref(),
            Some("arm64")
        );
        // No fitting candidate: winner is None, not a guess.
        let none = select_image_candidate12(
            &[ImageCandidate12::new12("mac", Arch12::Arm64, PLATFORM_MACOS)],
            &target,
            true,
        );
        assert_eq!(none.winner, None);
    }

    #[test]
    fn dependency_edges_keep_their_kinds() {
        let data = ios_image12(
            Some("@rpath/Foo.framework/Foo"),
            &["@loader_path/Frameworks"],
            &[
                (LC_LOAD_DYLIB, "@rpath/Bar.framework/Bar"),
                (LC_LOAD_WEAK_DYLIB, "@rpath/Weak.framework/Weak"),
                (LC_REEXPORT_DYLIB, "@rpath/Baz.framework/Baz"),
                (LC_LOAD_UPWARD_DYLIB, "@rpath/App"),
            ],
        );
        let edges = image_dependency_edges12(&data).unwrap();
        assert_eq!(edges.len(), 4);
        assert_eq!(edges[0].kind, DependencyKind12::Normal);
        assert!(edges[1].is_weak12());
        assert_eq!(edges[2].kind, DependencyKind12::Reexport);
        assert_eq!(edges[3].kind, DependencyKind12::Upward);
        // Round 5's view agrees on names and weakness.
        let round5 = image_dependencies5(&data).unwrap();
        assert_eq!(round5.len(), 4);
        assert_eq!(round5[1].install_name, edges[1].install_name);
    }

    fn planned_app12() -> (String, Vec<EmbeddedImage12>) {
        let target = DeploymentTarget7::ios_runtime7();
        let main = ios_image12(
            None,
            &["@executable_path/Frameworks"],
            &[
                (LC_LOAD_DYLIB, "@rpath/Foo.framework/Foo"),
                (LC_LOAD_DYLIB, "/System/Library/Frameworks/UIKit.framework/UIKit"),
                (LC_LOAD_WEAK_DYLIB, "@rpath/Maybe.framework/Maybe"),
            ],
        );
        let foo = ios_image12(
            Some("@rpath/Foo.framework/Foo"),
            &["@loader_path/.."],
            &[(LC_LOAD_DYLIB, "@rpath/Bar.framework/Bar")],
        );
        let bar = ios_image12(Some("@rpath/Bar.framework/Bar"), &[], &[]);
        let images = vec![
            EmbeddedImage12::from_bytes12("/App.app/App", &main, &target).unwrap(),
            EmbeddedImage12::from_bytes12("/App.app/Frameworks/Foo.framework/Foo", &foo, &target)
                .unwrap(),
            EmbeddedImage12::from_bytes12("/App.app/Frameworks/Bar.framework/Bar", &bar, &target)
                .unwrap(),
        ];
        ("/App.app/App".to_string(), images)
    }

    #[test]
    fn load_plan_orders_dependencies_first() {
        let (main, images) = planned_app12();
        let plan = plan_embedded_load12(&main, &images);
        assert!(plan.is_loadable12(), "issues: {:?}", plan.issues);
        assert_eq!(
            plan.load_order,
            vec![
                "/App.app/Frameworks/Bar.framework/Bar".to_string(),
                "/App.app/Frameworks/Foo.framework/Foo".to_string(),
            ]
        );
        assert_eq!(plan.system_count12(), 1);
        assert_eq!(plan.embedded_count12(), 2);
        assert_eq!(plan.weak_missing_count12(), 1);
    }

    #[test]
    fn load_plan_fails_on_a_missing_strong_dependency() {
        let target = DeploymentTarget7::ios_runtime7();
        let main = ios_image12(
            None,
            &["@executable_path/Frameworks"],
            &[(LC_LOAD_DYLIB, "@rpath/Gone.framework/Gone")],
        );
        let images = vec![EmbeddedImage12::from_bytes12("/App.app/App", &main, &target).unwrap()];
        let plan = plan_embedded_load12("/App.app/App", &images);
        assert!(!plan.is_loadable12());
        assert!(plan.issues.iter().any(|i| matches!(
            i,
            LoadPlanIssue12::MissingDependency { .. }
        )));
        assert_eq!(plan.edges[0].resolution, EdgeResolution12::Missing);
        assert!(!plan.edges[0].candidates.is_empty());
    }

    #[test]
    fn load_plan_skips_install_name_mismatches() {
        let target = DeploymentTarget7::ios_runtime7();
        let main = ios_image12(
            None,
            &["@executable_path/Frameworks", "@executable_path/Alt"],
            &[(LC_LOAD_DYLIB, "@rpath/Foo.framework/Foo")],
        );
        // The first candidate declares a different name;
        // the second matches and must win.
        let impostor = ios_image12(Some("@rpath/Other.framework/Other"), &[], &[]);
        let real = ios_image12(Some("@rpath/Foo.framework/Foo"), &[], &[]);
        let images = vec![
            EmbeddedImage12::from_bytes12("/App.app/App", &main, &target).unwrap(),
            EmbeddedImage12::from_bytes12("/App.app/Frameworks/Foo.framework/Foo", &impostor, &target)
                .unwrap(),
            EmbeddedImage12::from_bytes12("/App.app/Alt/Foo.framework/Foo", &real, &target).unwrap(),
        ];
        let plan = plan_embedded_load12("/App.app/App", &images);
        assert!(plan.is_loadable12(), "issues: {:?}", plan.issues);
        assert_eq!(plan.load_order, vec!["/App.app/Alt/Foo.framework/Foo".to_string()]);
        assert!(plan.issues.iter().any(|i| matches!(
            i,
            LoadPlanIssue12::InstallNameMismatch { .. }
        )));
    }

    #[test]
    fn load_plan_reports_cycles_and_duplicates() {
        let target = DeploymentTarget7::ios_runtime7();
        let main = ios_image12(
            None,
            &["@executable_path/Frameworks"],
            &[(LC_LOAD_DYLIB, "@rpath/A.framework/A")],
        );
        let a = ios_image12(
            Some("@rpath/A.framework/A"),
            &["@loader_path/.."],
            &[(LC_LOAD_DYLIB, "@rpath/B.framework/B")],
        );
        let b = ios_image12(
            Some("@rpath/B.framework/B"),
            &["@loader_path/.."],
            &[(LC_LOAD_DYLIB, "@rpath/A.framework/A")],
        );
        let b_copy = ios_image12(Some("@rpath/B.framework/B"), &[], &[]);
        let images = vec![
            EmbeddedImage12::from_bytes12("/App.app/App", &main, &target).unwrap(),
            EmbeddedImage12::from_bytes12("/App.app/Frameworks/A.framework/A", &a, &target).unwrap(),
            EmbeddedImage12::from_bytes12("/App.app/Frameworks/B.framework/B", &b, &target).unwrap(),
            EmbeddedImage12::from_bytes12("/App.app/Frameworks/B2.framework/B", &b_copy, &target)
                .unwrap(),
        ];
        let plan = plan_embedded_load12("/App.app/App", &images);
        // Cycles load (dyld allows them) but are reported.
        assert!(plan.is_loadable12(), "issues: {:?}", plan.issues);
        assert!(plan.issues.iter().any(|i| matches!(i, LoadPlanIssue12::Cycle { .. })));
        assert!(plan.issues.iter().any(|i| matches!(
            i,
            LoadPlanIssue12::DuplicateInstallName { .. }
        )));
        assert_eq!(plan.load_order.len(), 2);
    }

    #[test]
    fn load_plan_rejects_platform_incompatible_images() {
        let target = DeploymentTarget7::ios_runtime7();
        let main = ios_image12(
            None,
            &["@executable_path/Frameworks"],
            &[(LC_LOAD_DYLIB, "@rpath/Foo.framework/Foo")],
        );
        let sim_foo = macho12(vec![
            build_version_command(PLATFORM_IOSSIMULATOR, (15, 0, 0), (18, 0, 0)),
            string_command(crate::round5::LC_ID_DYLIB, 4, "@rpath/Foo.framework/Foo"),
        ]);
        let images = vec![
            EmbeddedImage12::from_bytes12("/App.app/App", &main, &target).unwrap(),
            EmbeddedImage12::from_bytes12("/App.app/Frameworks/Foo.framework/Foo", &sim_foo, &target)
                .unwrap(),
        ];
        let plan = plan_embedded_load12("/App.app/App", &images);
        assert!(!plan.is_loadable12());
        assert!(plan.issues.iter().any(|i| matches!(
            i,
            LoadPlanIssue12::PlatformIncompatible { platform: Some(PLATFORM_IOSSIMULATOR), .. }
        )));
    }

    #[test]
    fn load_plan_satisfies_upward_edges_from_main() {
        let target = DeploymentTarget7::ios_runtime7();
        let main = ios_image12(
            Some("@rpath/App"),
            &["@executable_path/Frameworks"],
            &[(LC_LOAD_DYLIB, "@rpath/Plugin.framework/Plugin")],
        );
        let plugin = ios_image12(
            Some("@rpath/Plugin.framework/Plugin"),
            &[],
            &[(LC_LOAD_UPWARD_DYLIB, "@rpath/App")],
        );
        let images = vec![
            EmbeddedImage12::from_bytes12("/App.app/App", &main, &target).unwrap(),
            EmbeddedImage12::from_bytes12(
                "/App.app/Frameworks/Plugin.framework/Plugin",
                &plugin,
                &target,
            )
            .unwrap(),
        ];
        let plan = plan_embedded_load12("/App.app/App", &images);
        assert!(plan.is_loadable12(), "issues: {:?}", plan.issues);
        assert!(plan
            .edges
            .iter()
            .any(|e| e.resolution == EdgeResolution12::UpwardToMain));
    }

    #[test]
    fn load_plan_without_main_reports_it() {
        let plan = plan_embedded_load12("/App.app/App", &[]);
        assert!(!plan.is_loadable12());
        assert_eq!(
            plan.issues,
            vec![LoadPlanIssue12::MainNotFound {
                path: "/App.app/App".to_string()
            }]
        );
    }
}
