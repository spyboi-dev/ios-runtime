//! App environment round 4: the rules around an app's
//! sandbox edges.
//!
//! Four models, all caller-clocked and deterministic:
//!
//! * Background tasks with grace accounting. A task gets a
//!   budget; at the deadline its expiration handler is due,
//!   and it then has a grace window to finish. A task still
//!   running when grace runs out is force-expired, with the
//!   overrun recorded. Events come out in (time, phase)
//!   order: at one instant, a handler is always due before
//!   a force-expiration.
//! * App-group containers. A registry says which bundles
//!   belong to a group; the store lets members write files
//!   atomically (temp file plus rename) into the shared
//!   container and read each other's writes. Non-members
//!   are refused, and paths cannot escape the container.
//! * The open-URL center: scheme ownership (first
//!   registrant wins, conflicts counted) and universal-link
//!   domains, with a handoff record for every open attempt.
//! * The privacy center: one state machine per service.
//!   A request prompts only from `NotDetermined`, a missing
//!   or blank usage description fails the request outright,
//!   and `require` is the gate code checks before touching
//!   the service.

use crate::round3::parse_decoded_url;
use crate::EnvError;
use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

// ---------------------------------------------------------------------
// Background tasks with grace accounting
// ---------------------------------------------------------------------

/// Lifecycle of one background task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraceTaskState4 {
    /// Within its budget.
    Active,
    /// Past the deadline; the expiration handler is due and
    /// the grace window is running.
    InGrace,
    /// Ended by the app, in budget or in grace.
    Ended,
    /// Still running when grace ran out.
    ForceExpired,
}

/// One background task and its accounting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraceTask4 {
    pub id: u64,
    pub name: String,
    pub began_at: u64,
    pub budget_secs: u64,
    pub grace_secs: u64,
    pub state: GraceTaskState4,
    /// Seconds of grace consumed before ending (0 when the
    /// task ended in budget; the full grace when forced).
    pub grace_used_secs: u64,
    /// Seconds past the grace end when force-expired.
    pub overrun_secs: u64,
    pub ended_at: Option<u64>,
}

impl GraceTask4 {
    pub fn deadline(&self) -> u64 {
        self.began_at + self.budget_secs
    }

    pub fn grace_end(&self) -> u64 {
        self.deadline() + self.grace_secs
    }

    pub fn is_live(&self) -> bool {
        matches!(self.state, GraceTaskState4::Active | GraceTaskState4::InGrace)
    }
}

/// Something the clock did to a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraceEvent4 {
    /// The deadline passed: run the expiration handler now.
    ExpirationHandlerDue { id: u64, at: u64 },
    /// Grace ran out with the task still live.
    ForceExpired { id: u64, at: u64, overrun_secs: u64 },
}

impl GraceEvent4 {
    fn at(&self) -> u64 {
        match self {
            Self::ExpirationHandlerDue { at, .. } | Self::ForceExpired { at, .. } => *at,
        }
    }

    fn phase(&self) -> u8 {
        match self {
            Self::ExpirationHandlerDue { .. } => 0,
            Self::ForceExpired { .. } => 1,
        }
    }

    fn id(&self) -> u64 {
        match self {
            Self::ExpirationHandlerDue { id, .. } | Self::ForceExpired { id, .. } => *id,
        }
    }
}

/// How an `end` call landed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndOutcome4 {
    EndedInBudget,
    EndedInGrace { grace_used_secs: u64 },
    AlreadyForceExpired,
    UnknownTask,
}

/// Background tasks with budgets, expiration handlers, and
/// grace windows, on a caller-driven clock.
#[derive(Debug, Default)]
pub struct BackgroundGraceManager4 {
    now: u64,
    next_id: u64,
    tasks: Vec<GraceTask4>,
}

impl BackgroundGraceManager4 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn now(&self) -> u64 {
        self.now
    }

    /// Begin a task with a budget and a grace window after
    /// its deadline. Returns the task id.
    pub fn begin(&mut self, name: &str, budget_secs: u64, grace_secs: u64) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.tasks.push(GraceTask4 {
            id,
            name: name.to_string(),
            began_at: self.now,
            budget_secs,
            grace_secs,
            state: GraceTaskState4::Active,
            grace_used_secs: 0,
            overrun_secs: 0,
            ended_at: None,
        });
        id
    }

    /// End a task now. Ending in grace records how much
    /// grace was used; ending a force-expired task reports
    /// that instead of pretending it ended cleanly.
    pub fn end(&mut self, id: u64) -> EndOutcome4 {
        let now = self.now;
        let Some(task) = self.tasks.iter_mut().find(|t| t.id == id) else {
            return EndOutcome4::UnknownTask;
        };
        match task.state {
            GraceTaskState4::ForceExpired => EndOutcome4::AlreadyForceExpired,
            GraceTaskState4::Ended => EndOutcome4::EndedInBudget,
            GraceTaskState4::Active => {
                task.state = GraceTaskState4::Ended;
                task.ended_at = Some(now);
                EndOutcome4::EndedInBudget
            }
            GraceTaskState4::InGrace => {
                let used = now.saturating_sub(task.deadline());
                task.grace_used_secs = used;
                task.state = GraceTaskState4::Ended;
                task.ended_at = Some(now);
                EndOutcome4::EndedInGrace {
                    grace_used_secs: used,
                }
            }
        }
    }

    /// Move the clock to `to` (never backwards) and return
    /// every event the move produced, in (time, phase, id)
    /// order. A task whose deadline and grace end both fall
    /// inside the move produces both events, handler first.
    pub fn advance_to(&mut self, to: u64) -> Vec<GraceEvent4> {
        let to = to.max(self.now);
        let mut events = Vec::new();
        for task in &mut self.tasks {
            if task.state == GraceTaskState4::Active && to >= task.deadline() {
                task.state = GraceTaskState4::InGrace;
                events.push(GraceEvent4::ExpirationHandlerDue {
                    id: task.id,
                    at: task.deadline(),
                });
            }
            if task.state == GraceTaskState4::InGrace && to >= task.grace_end() {
                let overrun = to - task.grace_end();
                task.state = GraceTaskState4::ForceExpired;
                task.grace_used_secs = task.grace_secs;
                task.overrun_secs = overrun;
                task.ended_at = Some(task.grace_end());
                events.push(GraceEvent4::ForceExpired {
                    id: task.id,
                    at: task.grace_end(),
                    overrun_secs: overrun,
                });
            }
        }
        self.now = to;
        events.sort_by_key(|e| (e.at(), e.phase(), e.id()));
        events
    }

    pub fn task(&self, id: u64) -> Option<&GraceTask4> {
        self.tasks.iter().find(|t| t.id == id)
    }

    pub fn tasks(&self) -> &[GraceTask4] {
        &self.tasks
    }

    pub fn live_count(&self) -> usize {
        self.tasks.iter().filter(|t| t.is_live()).count()
    }

    /// Seconds until the deadline (negative once in grace,
    /// counting down the grace window instead is
    /// `grace_remaining`).
    pub fn time_remaining(&self, id: u64) -> Option<i64> {
        self.task(id)
            .filter(|t| t.is_live())
            .map(|t| t.deadline() as i64 - self.now as i64)
    }

    pub fn grace_remaining(&self, id: u64) -> Option<u64> {
        self.task(id)
            .filter(|t| t.state == GraceTaskState4::InGrace)
            .map(|t| t.grace_end().saturating_sub(self.now))
    }

    /// Total grace consumed across all tasks.
    pub fn total_grace_used_secs(&self) -> u64 {
        self.tasks.iter().map(|t| t.grace_used_secs).sum()
    }

    pub fn force_expired_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|t| t.state == GraceTaskState4::ForceExpired)
            .count()
    }
}

// ---------------------------------------------------------------------
// App-group containers
// ---------------------------------------------------------------------

/// Whether a group id has the `group.` shape iOS requires.
pub fn app_group_id_is_valid4(group_id: &str) -> bool {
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

/// Which bundles belong to which app group. An extension
/// bundle only shares the container when it is listed as a
/// member; the host app's membership does not imply it.
#[derive(Debug, Default)]
pub struct AppGroupRegistry4 {
    groups: HashMap<String, Vec<String>>,
}

impl AppGroupRegistry4 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a group with its member bundle ids.
    /// Members are deduplicated, order preserved.
    pub fn register_group(
        &mut self,
        group_id: &str,
        members: &[&str],
    ) -> Result<(), EnvError> {
        if !app_group_id_is_valid4(group_id) {
            return Err(EnvError::InvalidState(format!(
                "invalid app group id {group_id}"
            )));
        }
        let mut deduped: Vec<String> = Vec::new();
        for member in members {
            if !deduped.iter().any(|m| m == member) {
                deduped.push(member.to_string());
            }
        }
        self.groups.insert(group_id.to_string(), deduped);
        Ok(())
    }

    pub fn add_member(&mut self, group_id: &str, bundle_id: &str) -> Result<(), EnvError> {
        let members = self
            .groups
            .get_mut(group_id)
            .ok_or_else(|| EnvError::InvalidState(format!("unknown app group {group_id}")))?;
        if !members.iter().any(|m| m == bundle_id) {
            members.push(bundle_id.to_string());
        }
        Ok(())
    }

    pub fn is_member(&self, group_id: &str, bundle_id: &str) -> bool {
        self.groups
            .get(group_id)
            .map(|members| members.iter().any(|m| m == bundle_id))
            .unwrap_or(false)
    }

    pub fn members(&self, group_id: &str) -> Vec<&str> {
        self.groups
            .get(group_id)
            .map(|members| members.iter().map(|m| m.as_str()).collect())
            .unwrap_or_default()
    }

    pub fn groups_for(&self, bundle_id: &str) -> Vec<&str> {
        let mut out: Vec<&str> = self
            .groups
            .iter()
            .filter(|(_, members)| members.iter().any(|m| m == bundle_id))
            .map(|(group_id, _)| group_id.as_str())
            .collect();
        out.sort();
        out
    }

    fn require_member(&self, group_id: &str, bundle_id: &str) -> Result<(), EnvError> {
        if self.is_member(group_id, bundle_id) {
            Ok(())
        } else {
            Err(EnvError::InvalidState(format!(
                "{bundle_id} is not a member of {group_id}"
            )))
        }
    }
}

/// One file in a group container listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupFile4 {
    /// Path relative to the container, `/`-joined.
    pub path: String,
    pub size: u64,
    /// FNV-1a 64-bit hash of the contents.
    pub hash: u64,
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Shared containers on disk under a caller-provided root:
/// one directory per group. Writes are atomic (a unique
/// temp file in the same directory, renamed over the
/// target), so a reader never sees a partial file.
#[derive(Debug)]
pub struct AppGroupStore4 {
    root: PathBuf,
    registry: AppGroupRegistry4,
    write_counter: u64,
}

impl AppGroupStore4 {
    pub fn new(root: PathBuf, registry: AppGroupRegistry4) -> Self {
        Self {
            root,
            registry,
            write_counter: 0,
        }
    }

    pub fn registry(&self) -> &AppGroupRegistry4 {
        &self.registry
    }

    pub fn registry_mut(&mut self) -> &mut AppGroupRegistry4 {
        &mut self.registry
    }

    fn container_dir(&self, group_id: &str) -> PathBuf {
        self.root.join(group_id)
    }

    /// Resolve `relative` inside the container, refusing
    /// absolute paths and anything that climbs out.
    fn resolve(&self, group_id: &str, relative: &str) -> Result<PathBuf, EnvError> {
        let path = Path::new(relative);
        let mut resolved = self.container_dir(group_id);
        let mut any = false;
        for component in path.components() {
            match component {
                Component::Normal(part) => {
                    resolved.push(part);
                    any = true;
                }
                Component::CurDir => {}
                _ => {
                    return Err(EnvError::InvalidState(format!(
                        "path escapes the app group container: {relative}"
                    )));
                }
            }
        }
        if !any {
            return Err(EnvError::InvalidState(format!(
                "empty path in app group container: {relative}"
            )));
        }
        Ok(resolved)
    }

    /// Atomically write `bytes` at `relative` in the group
    /// container, as `bundle_id`.
    pub fn write(
        &mut self,
        group_id: &str,
        bundle_id: &str,
        relative: &str,
        bytes: &[u8],
    ) -> Result<(), EnvError> {
        self.registry.require_member(group_id, bundle_id)?;
        let target = self.resolve(group_id, relative)?;
        let parent = target
            .parent()
            .ok_or_else(|| EnvError::InvalidState("container path has no parent".to_string()))?
            .to_path_buf();
        fs::create_dir_all(&parent)?;
        self.write_counter += 1;
        let temp = parent.join(format!(
            ".tmp-{}-{}",
            std::process::id(),
            self.write_counter
        ));
        fs::write(&temp, bytes)?;
        fs::rename(&temp, &target)?;
        Ok(())
    }

    /// Read a file a member wrote. `None` when absent.
    pub fn read(
        &self,
        group_id: &str,
        bundle_id: &str,
        relative: &str,
    ) -> Result<Option<Vec<u8>>, EnvError> {
        self.registry.require_member(group_id, bundle_id)?;
        let target = self.resolve(group_id, relative)?;
        match fs::read(&target) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(EnvError::Io(e)),
        }
    }

    /// Delete a file. False when it was not there.
    pub fn delete(
        &self,
        group_id: &str,
        bundle_id: &str,
        relative: &str,
    ) -> Result<bool, EnvError> {
        self.registry.require_member(group_id, bundle_id)?;
        let target = self.resolve(group_id, relative)?;
        match fs::remove_file(&target) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(EnvError::Io(e)),
        }
    }

    /// Every file in the container, sorted by path, with
    /// sizes and content hashes. Temp files from in-flight
    /// writes are not listed.
    pub fn list(&self, group_id: &str, bundle_id: &str) -> Result<Vec<GroupFile4>, EnvError> {
        self.registry.require_member(group_id, bundle_id)?;
        let dir = self.container_dir(group_id);
        let mut out = Vec::new();
        if dir.exists() {
            collect_files(&dir, &dir, &mut out)?;
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }
}

fn collect_files(base: &Path, dir: &Path, out: &mut Vec<GroupFile4>) -> Result<(), EnvError> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_files(base, &path, out)?;
        } else {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with(".tmp-") {
                continue;
            }
            let bytes = fs::read(&path)?;
            let relative = path
                .strip_prefix(base)
                .unwrap_or(&path)
                .components()
                .map(|c| c.as_os_str().to_string_lossy().to_string())
                .collect::<Vec<_>>()
                .join("/");
            out.push(GroupFile4 {
                path: relative,
                size: bytes.len() as u64,
                hash: fnv1a(&bytes),
            });
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Open-URL center
// ---------------------------------------------------------------------

/// How a handoff found its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffVia4 {
    UrlScheme,
    UniversalLink,
    Unrouted,
}

/// One open-URL attempt, delivered or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffRecord4 {
    pub sequence: u64,
    pub url: String,
    pub source_bundle: String,
    pub target_bundle: Option<String>,
    pub via: HandoffVia4,
    pub delivered: bool,
}

#[derive(Debug, Clone)]
struct DomainClaim4 {
    bundle_id: String,
    pattern: String,
    path_prefixes: Vec<String>,
}

impl DomainClaim4 {
    fn matches(&self, host: &str, path: &str) -> bool {
        let host_matches = if let Some(suffix) = self.pattern.strip_prefix("*.") {
            match host.split_once('.') {
                Some((label, rest)) => {
                    !label.is_empty() && rest.eq_ignore_ascii_case(suffix)
                }
                None => false,
            }
        } else {
            self.pattern.eq_ignore_ascii_case(host)
        };
        if !host_matches {
            return false;
        }
        self.path_prefixes.is_empty()
            || self
                .path_prefixes
                .iter()
                .any(|prefix| path.starts_with(prefix.as_str()))
    }
}

/// Scheme ownership and universal-link routing, with a
/// record of every handoff.
#[derive(Debug, Default)]
pub struct OpenUrlCenter4 {
    schemes: HashMap<String, String>,
    domains: Vec<DomainClaim4>,
    records: Vec<HandoffRecord4>,
    scheme_conflicts: usize,
}

impl OpenUrlCenter4 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Claim URL schemes for an app. Schemes are
    /// case-insensitive; the first registrant keeps a
    /// scheme and later claims count as conflicts. Returns
    /// the schemes this call actually claimed.
    pub fn register_schemes(&mut self, bundle_id: &str, schemes: &[&str]) -> Vec<String> {
        let mut claimed = Vec::new();
        for scheme in schemes {
            let folded = scheme.to_lowercase();
            match self.schemes.get(&folded) {
                Some(owner) if owner != bundle_id => {
                    self.scheme_conflicts += 1;
                }
                Some(_) => claimed.push(folded),
                None => {
                    self.schemes.insert(folded.clone(), bundle_id.to_string());
                    claimed.push(folded);
                }
            }
        }
        claimed
    }

    /// Release a scheme claim. False when the caller does
    /// not own it.
    pub fn unregister_scheme(&mut self, bundle_id: &str, scheme: &str) -> bool {
        let folded = scheme.to_lowercase();
        if self.schemes.get(&folded).map(|o| o.as_str()) == Some(bundle_id) {
            self.schemes.remove(&folded);
            true
        } else {
            false
        }
    }

    /// Claim a universal-link domain, exact or `*.`-prefixed,
    /// optionally limited to path prefixes.
    pub fn register_domain(&mut self, bundle_id: &str, pattern: &str, path_prefixes: &[&str]) {
        self.domains.push(DomainClaim4 {
            bundle_id: bundle_id.to_string(),
            pattern: pattern.to_lowercase(),
            path_prefixes: path_prefixes.iter().map(|p| p.to_string()).collect(),
        });
    }

    pub fn scheme_owner(&self, scheme: &str) -> Option<&str> {
        self.schemes.get(&scheme.to_lowercase()).map(|s| s.as_str())
    }

    pub fn scheme_conflicts(&self) -> usize {
        self.scheme_conflicts
    }

    /// Open `url` from `source_bundle`. http(s) URLs route
    /// through universal-link claims first (an exact-host
    /// claim beats a wildcard); other schemes route through
    /// scheme ownership. Every attempt is recorded.
    pub fn open(&mut self, url: &str, source_bundle: &str) -> HandoffRecord4 {
        let (target, via) = self.route(url);
        let record = HandoffRecord4 {
            sequence: self.records.len() as u64 + 1,
            url: url.to_string(),
            source_bundle: source_bundle.to_string(),
            target_bundle: target.clone(),
            via,
            delivered: target.is_some(),
        };
        self.records.push(record.clone());
        record
    }

    fn route(&self, url: &str) -> (Option<String>, HandoffVia4) {
        let scheme = url
            .split_once(':')
            .map(|(s, _)| s.to_lowercase())
            .unwrap_or_default();
        if scheme == "http" || scheme == "https" {
            if let Ok(parsed) = parse_decoded_url(url) {
                if !parsed.host.is_empty() {
                    let path = format!("/{}", parsed.segments.join("/"));
                    let host = parsed.host.as_str();
                    let exact = self
                        .domains
                        .iter()
                        .find(|c| !c.pattern.starts_with("*.") && c.matches(host, &path));
                    let wildcard = self
                        .domains
                        .iter()
                        .find(|c| c.pattern.starts_with("*.") && c.matches(host, &path));
                    if let Some(claim) = exact.or(wildcard) {
                        return (Some(claim.bundle_id.clone()), HandoffVia4::UniversalLink);
                    }
                }
            }
            return (None, HandoffVia4::Unrouted);
        }
        match self.schemes.get(&scheme) {
            Some(owner) => (Some(owner.clone()), HandoffVia4::UrlScheme),
            None => (None, HandoffVia4::Unrouted),
        }
    }

    pub fn records(&self) -> &[HandoffRecord4] {
        &self.records
    }

    pub fn delivered_count(&self) -> usize {
        self.records.iter().filter(|r| r.delivered).count()
    }

    pub fn records_for(&self, bundle_id: &str) -> Vec<&HandoffRecord4> {
        self.records
            .iter()
            .filter(|r| r.target_bundle.as_deref() == Some(bundle_id))
            .collect()
    }
}

// ---------------------------------------------------------------------
// Privacy center
// ---------------------------------------------------------------------

/// A privacy-protected service. Mirrors the usage
/// descriptions an app declares in Info.plist.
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
}

/// Authorization state for one service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivacyState4 {
    NotDetermined,
    Authorized,
    Denied,
    Restricted,
    Limited,
}

impl PrivacyState4 {
    /// Whether the gate passes: full or limited access.
    pub fn allows_access(self) -> bool {
        matches!(self, Self::Authorized | Self::Limited)
    }
}

/// One recorded state transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrivacyTransition4 {
    pub service: PrivacyService4,
    pub from: PrivacyState4,
    pub to: PrivacyState4,
}

/// The per-service authorization state machines for one
/// app, fed by its declared usage descriptions.
#[derive(Debug, Default)]
pub struct PrivacyCenter4 {
    purposes: HashMap<PrivacyService4, String>,
    states: HashMap<PrivacyService4, PrivacyState4>,
    prompts: usize,
    transitions: Vec<PrivacyTransition4>,
}

impl PrivacyCenter4 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Declare a service with its usage-description purpose.
    /// A blank purpose is stored as blank: requests for it
    /// fail, which is what the system does with an empty
    /// usage description.
    pub fn declare(&mut self, service: PrivacyService4, purpose: &str) {
        self.purposes.insert(service, purpose.trim().to_string());
    }

    pub fn purpose(&self, service: PrivacyService4) -> Option<&str> {
        self.purposes.get(&service).map(|s| s.as_str())
    }

    pub fn state(&self, service: PrivacyService4) -> PrivacyState4 {
        self.states
            .get(&service)
            .copied()
            .unwrap_or(PrivacyState4::NotDetermined)
    }

    fn transition(&mut self, service: PrivacyService4, to: PrivacyState4) {
        let from = self.state(service);
        if from != to {
            self.states.insert(service, to);
            self.transitions.push(PrivacyTransition4 { service, from, to });
        }
    }

    /// Request authorization. Prompts only from
    /// `NotDetermined` (the prompt is counted); a service
    /// with no declaration or a blank purpose errors
    /// without prompting or changing state. From any other
    /// state the current state returns unchanged.
    pub fn request(
        &mut self,
        service: PrivacyService4,
        user_grants: bool,
    ) -> Result<PrivacyState4, EnvError> {
        match self.purposes.get(&service) {
            Some(purpose) if !purpose.is_empty() => {}
            _ => {
                return Err(EnvError::InvalidState(format!(
                    "missing usage description {}",
                    service.usage_key()
                )));
            }
        }
        if self.state(service) != PrivacyState4::NotDetermined {
            return Ok(self.state(service));
        }
        self.prompts += 1;
        let next = if user_grants {
            PrivacyState4::Authorized
        } else {
            PrivacyState4::Denied
        };
        self.transition(service, next);
        Ok(next)
    }

    /// Grant limited access (the photo library's limited
    /// mode): prompts from `NotDetermined` like a request,
    /// or downgrades `Authorized` to `Limited`.
    pub fn request_limited(
        &mut self,
        service: PrivacyService4,
    ) -> Result<PrivacyState4, EnvError> {
        match self.purposes.get(&service) {
            Some(purpose) if !purpose.is_empty() => {}
            _ => {
                return Err(EnvError::InvalidState(format!(
                    "missing usage description {}",
                    service.usage_key()
                )));
            }
        }
        match self.state(service) {
            PrivacyState4::NotDetermined => {
                self.prompts += 1;
                self.transition(service, PrivacyState4::Limited);
            }
            PrivacyState4::Authorized => {
                self.transition(service, PrivacyState4::Limited);
            }
            _ => {}
        }
        Ok(self.state(service))
    }

    /// The gate code checks before using a service.
    pub fn require(&self, service: PrivacyService4) -> Result<(), EnvError> {
        let state = self.state(service);
        if state.allows_access() {
            Ok(())
        } else {
            Err(EnvError::InvalidState(format!(
                "{} not authorized ({state:?})",
                service.usage_key()
            )))
        }
    }

    /// The user turned the service off in Settings.
    pub fn revoke(&mut self, service: PrivacyService4) {
        if self.state(service).allows_access() {
            self.transition(service, PrivacyState4::Denied);
        }
    }

    /// A restriction (parental controls, MDM) applies.
    pub fn restrict(&mut self, service: PrivacyService4) {
        self.transition(service, PrivacyState4::Restricted);
    }

    /// Reset to `NotDetermined`: the next request prompts
    /// again.
    pub fn reset(&mut self, service: PrivacyService4) {
        self.transition(service, PrivacyState4::NotDetermined);
    }

    pub fn prompt_count(&self) -> usize {
        self.prompts
    }

    pub fn transitions(&self) -> &[PrivacyTransition4] {
        &self.transitions
    }

    /// Services whose gate currently passes.
    pub fn authorized_services(&self) -> Vec<PrivacyService4> {
        PrivacyService4::all()
            .into_iter()
            .filter(|s| self.state(*s).allows_access())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grace_events_come_in_time_then_phase_order() {
        let mut manager = BackgroundGraceManager4::new();
        let a = manager.begin("upload", 10, 5);
        let b = manager.begin("sync", 20, 0);
        let c = manager.begin("index", 10, 30);
        // At t=12: a and c hit their deadline at 10.
        let events = manager.advance_to(12);
        assert_eq!(
            events,
            vec![
                GraceEvent4::ExpirationHandlerDue { id: a, at: 10 },
                GraceEvent4::ExpirationHandlerDue { id: c, at: 10 },
            ]
        );
        assert_eq!(manager.grace_remaining(a), Some(3));
        assert_eq!(manager.time_remaining(b), Some(8));
        // c ends in grace, using 2 seconds of it.
        assert_eq!(
            manager.end(c),
            EndOutcome4::EndedInGrace { grace_used_secs: 2 }
        );
        // At t=25: a force-expires at 15 (10 overrun), b's
        // handler is due at 20 and its zero grace expires at
        // the same instant, handler first.
        let events = manager.advance_to(25);
        assert_eq!(
            events,
            vec![
                GraceEvent4::ForceExpired {
                    id: a,
                    at: 15,
                    overrun_secs: 10
                },
                GraceEvent4::ExpirationHandlerDue { id: b, at: 20 },
                GraceEvent4::ForceExpired {
                    id: b,
                    at: 20,
                    overrun_secs: 5
                },
            ]
        );
        assert_eq!(manager.end(a), EndOutcome4::AlreadyForceExpired);
        assert_eq!(manager.end(999), EndOutcome4::UnknownTask);
        assert_eq!(manager.force_expired_count(), 2);
        assert_eq!(manager.total_grace_used_secs(), 5 + 0 + 2);
        assert_eq!(manager.live_count(), 0);
        // The clock never runs backwards.
        assert!(manager.advance_to(3).is_empty());
        assert_eq!(manager.now(), 25);
    }

    #[test]
    fn tasks_ending_in_budget_use_no_grace() {
        let mut manager = BackgroundGraceManager4::new();
        let id = manager.begin("quick", 30, 10);
        manager.advance_to(5);
        assert_eq!(manager.end(id), EndOutcome4::EndedInBudget);
        assert_eq!(manager.task(id).unwrap().grace_used_secs, 0);
        assert_eq!(manager.task(id).unwrap().ended_at, Some(5));
        assert!(manager.advance_to(100).is_empty());
    }

    #[test]
    fn app_group_members_share_and_others_are_refused() {
        let root = std::env::temp_dir().join(format!(
            "ios-runtime-group-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let mut registry = AppGroupRegistry4::new();
        registry
            .register_group(
                "group.com.spyboy.shared",
                &["com.spyboy.app", "com.spyboy.app.widget"],
            )
            .unwrap();
        assert!(registry
            .register_group("com.spyboy.bad", &["com.spyboy.app"])
            .is_err());
        let mut store = AppGroupStore4::new(root.clone(), registry);
        store
            .write(
                "group.com.spyboy.shared",
                "com.spyboy.app",
                "state/counter.txt",
                b"41",
            )
            .unwrap();
        // The extension member reads the app's write.
        assert_eq!(
            store
                .read("group.com.spyboy.shared", "com.spyboy.app.widget", "state/counter.txt")
                .unwrap(),
            Some(b"41".to_vec())
        );
        // A non-member is refused both ways.
        assert!(store
            .read("group.com.spyboy.shared", "com.other.app", "state/counter.txt")
            .is_err());
        assert!(store
            .write("group.com.spyboy.shared", "com.other.app", "x.txt", b"1")
            .is_err());
        // Paths cannot escape the container.
        assert!(store
            .write("group.com.spyboy.shared", "com.spyboy.app", "../escape.txt", b"1")
            .is_err());
        assert!(store
            .write("group.com.spyboy.shared", "com.spyboy.app", "/abs.txt", b"1")
            .is_err());
        // Atomic overwrite: the listing shows one file, new hash.
        store
            .write("group.com.spyboy.shared", "com.spyboy.app.widget", "state/counter.txt", b"42")
            .unwrap();
        let listing = store
            .list("group.com.spyboy.shared", "com.spyboy.app")
            .unwrap();
        assert_eq!(listing.len(), 1);
        assert_eq!(listing[0].path, "state/counter.txt");
        assert_eq!(listing[0].size, 2);
        assert_eq!(listing[0].hash, fnv1a(b"42"));
        assert!(store
            .delete("group.com.spyboy.shared", "com.spyboy.app", "state/counter.txt")
            .unwrap());
        assert!(!store
            .delete("group.com.spyboy.shared", "com.spyboy.app", "state/counter.txt")
            .unwrap());
        assert_eq!(
            store.registry().groups_for("com.spyboy.app.widget"),
            vec!["group.com.spyboy.shared"]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn open_url_routes_schemes_and_universal_links() {
        let mut center = OpenUrlCenter4::new();
        let claimed = center.register_schemes("com.spyboy.app", &["SpyBoy", "spyboy-notes"]);
        assert_eq!(claimed, vec!["spyboy", "spyboy-notes"]);
        // First registrant keeps the scheme.
        let claimed = center.register_schemes("com.other.app", &["spyboy", "other"]);
        assert_eq!(claimed, vec!["other"]);
        assert_eq!(center.scheme_conflicts(), 1);
        center.register_domain("com.spyboy.app", "*.spyboy.dev", &["/open"]);
        center.register_domain("com.spyboy.app", "example.com", &[]);

        let record = center.open("spyboy://note/7", "com.browser");
        assert_eq!(record.target_bundle.as_deref(), Some("com.spyboy.app"));
        assert_eq!(record.via, HandoffVia4::UrlScheme);
        assert!(record.delivered);

        let record = center.open("https://app.spyboy.dev/open/7", "com.mail");
        assert_eq!(record.via, HandoffVia4::UniversalLink);
        assert_eq!(record.target_bundle.as_deref(), Some("com.spyboy.app"));
        // Outside the claimed path prefix: unrouted.
        let record = center.open("https://app.spyboy.dev/private", "com.mail");
        assert!(!record.delivered);
        assert_eq!(record.via, HandoffVia4::Unrouted);
        // Unknown scheme: recorded, not delivered.
        let record = center.open("nope://x", "com.mail");
        assert!(!record.delivered);
        assert_eq!(center.records().len(), 4);
        assert_eq!(center.delivered_count(), 2);
        assert_eq!(center.records_for("com.spyboy.app").len(), 2);
        assert_eq!(center.records()[0].sequence, 1);
        // Releasing frees the scheme for another app.
        assert!(center.unregister_scheme("com.spyboy.app", "SPYBOY"));
        center.register_schemes("com.other.app", &["spyboy"]);
        assert_eq!(center.scheme_owner("spyboy"), Some("com.other.app"));
    }

    #[test]
    fn privacy_requests_prompt_once_and_gates_hold() {
        let mut center = PrivacyCenter4::new();
        // Undeclared: request fails, no prompt, no state change.
        assert!(center.request(PrivacyService4::Camera, true).is_err());
        assert_eq!(center.prompt_count(), 0);
        // Blank purpose: same failure.
        center.declare(PrivacyService4::Camera, "  ");
        assert!(center.request(PrivacyService4::Camera, true).is_err());
        assert_eq!(center.state(PrivacyService4::Camera), PrivacyState4::NotDetermined);
        // Declared properly: prompt, grant.
        center.declare(PrivacyService4::Camera, "Scan codes");
        assert_eq!(
            center.request(PrivacyService4::Camera, true).unwrap(),
            PrivacyState4::Authorized
        );
        assert_eq!(center.prompt_count(), 1);
        assert!(center.require(PrivacyService4::Camera).is_ok());
        // Second request: no new prompt.
        assert_eq!(
            center.request(PrivacyService4::Camera, false).unwrap(),
            PrivacyState4::Authorized
        );
        assert_eq!(center.prompt_count(), 1);
        // Denial sticks without prompting again.
        center.declare(PrivacyService4::Microphone, "Voice notes");
        assert_eq!(
            center.request(PrivacyService4::Microphone, false).unwrap(),
            PrivacyState4::Denied
        );
        assert_eq!(
            center.request(PrivacyService4::Microphone, true).unwrap(),
            PrivacyState4::Denied
        );
        assert_eq!(center.prompt_count(), 2);
        assert!(center.require(PrivacyService4::Microphone).is_err());
        // Limited passes the gate; revoke denies; reset re-prompts.
        center.declare(PrivacyService4::PhotoLibrary, "Pick photos");
        assert_eq!(
            center.request_limited(PrivacyService4::PhotoLibrary).unwrap(),
            PrivacyState4::Limited
        );
        assert!(center.require(PrivacyService4::PhotoLibrary).is_ok());
        center.revoke(PrivacyService4::PhotoLibrary);
        assert_eq!(center.state(PrivacyService4::PhotoLibrary), PrivacyState4::Denied);
        center.reset(PrivacyService4::PhotoLibrary);
        assert_eq!(
            center.request(PrivacyService4::PhotoLibrary, true).unwrap(),
            PrivacyState4::Authorized
        );
        // Restricted returns without a prompt.
        center.declare(PrivacyService4::Contacts, "Find friends");
        center.restrict(PrivacyService4::Contacts);
        let prompts = center.prompt_count();
        assert_eq!(
            center.request(PrivacyService4::Contacts, true).unwrap(),
            PrivacyState4::Restricted
        );
        assert_eq!(center.prompt_count(), prompts);
        assert_eq!(
            center.authorized_services(),
            vec![PrivacyService4::Camera, PrivacyService4::PhotoLibrary]
        );
        assert!(!center.transitions().is_empty());
    }
}
