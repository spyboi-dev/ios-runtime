//! App environment round 7: notification authorization
//! with provisional grants, legacy background-fetch
//! scheduling with rolling budgets, App Clip invocation
//! validation, and universal-link association matching
//! over `apple-app-site-association` components.
//!
//! `NotificationAuthorization7` models
//! `UNUserNotificationCenter` authorization the way the
//! system behaves: a provisional request is granted
//! without a prompt and delivers quietly to Notification
//! Center only; a full request prompts once from
//! `NotDetermined`; provisional authorization can be
//! upgraded through one prompt; critical alerts need the
//! entitlement or the option is stripped; ephemeral
//! authorization (App Clips) expires. Every state change
//! lands in a transition journal.
//!
//! `BackgroundFetchScheduler7` models
//! `setMinimumBackgroundFetchInterval`: the system, not
//! the app, picks launch times, so the scheduler combines
//! the app's minimum interval with a rolling 24-hour
//! budget (launch count and total runtime) and an
//! adaptive interval that shortens after new data and
//! backs off after no-data and failed fetches. Conditions
//! (network, power, thermal pressure) gate each launch.
//!
//! `ClipInvocationRegistry7` validates App Clip
//! invocations by source: QR and NFC payloads must be
//! https URLs on an associated domain, Siri invocations
//! need a registered intent, App Library invocations
//! need a listed experience; the longest matching URL
//! prefix wins, and oversized or expired experiences are
//! refused.
//!
//! `match_universal_link7` evaluates association-file
//! components in order — the first matching component
//! decides, and an `exclude` component wins over later
//! inclusions — with path patterns (`*`, `?`, segment
//! wildcards), query dictionaries, and fragment patterns,
//! mirroring the iOS 13+ `components` format.

use crate::clip::AppClipExperience;
use crate::round3::{parse_decoded_url, DecodedUrl};
use crate::EnvError;
use std::collections::HashMap;

// ---------------------------------------------------------------------
// Notification authorization
// ---------------------------------------------------------------------

/// Authorization status, mirroring `UNAuthorizationStatus`
/// plus the ephemeral App Clip grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationStatus7 {
    NotDetermined,
    Denied,
    Authorized,
    Provisional,
    Ephemeral,
}

/// Requested authorization options (`UNAuthorizationOptions`
/// subset).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NotificationOptions7 {
    pub alert: bool,
    pub badge: bool,
    pub sound: bool,
    pub car_play: bool,
    pub critical_alert: bool,
    pub provides_app_notification_settings: bool,
    pub provisional: bool,
    pub announcement: bool,
    pub time_sensitive: bool,
}

impl NotificationOptions7 {
    pub fn alert_badge_sound() -> Self {
        Self {
            alert: true,
            badge: true,
            sound: true,
            ..Self::default()
        }
    }

    pub fn provisional_only() -> Self {
        Self {
            alert: true,
            badge: true,
            sound: true,
            provisional: true,
            ..Self::default()
        }
    }
}

/// Per-option delivery settings after authorization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotificationSettings7 {
    pub alert: bool,
    pub badge: bool,
    pub sound: bool,
    pub critical_alert: bool,
    pub time_sensitive: bool,
    pub lock_screen: bool,
    pub notification_center: bool,
    pub banner: bool,
}

impl Default for NotificationSettings7 {
    fn default() -> Self {
        Self {
            alert: false,
            badge: false,
            sound: false,
            critical_alert: false,
            time_sensitive: false,
            lock_screen: false,
            notification_center: false,
            banner: false,
        }
    }
}

/// What a notification wants to do when delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationKind7 {
    Alert,
    Badge,
    Sound,
    Critical,
    TimeSensitive,
}

/// How one notification would be delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery7 {
    /// Banner, lock screen, and sound as settings allow.
    Full,
    /// Notification Center only, no banner or sound.
    Quiet,
    /// Not delivered.
    Dropped,
}

/// The outcome of a system prompt, supplied by the caller
/// (there is no system prompt on this runtime).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptOutcome7 {
    GrantFull,
    GrantProvisional,
    Deny,
}

/// One recorded authorization transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationTransition7 {
    pub sequence: u64,
    pub at: u64,
    pub from: NotificationStatus7,
    pub to: NotificationStatus7,
    pub reason: &'static str,
}

/// Notification authorization for one app.
#[derive(Debug, Clone)]
pub struct NotificationAuthorization7 {
    status: NotificationStatus7,
    settings: NotificationSettings7,
    has_critical_entitlement: bool,
    ephemeral_expires_at: Option<u64>,
    prompts: usize,
    transitions: Vec<NotificationTransition7>,
}

impl NotificationAuthorization7 {
    pub fn new(has_critical_entitlement: bool) -> Self {
        Self {
            status: NotificationStatus7::NotDetermined,
            settings: NotificationSettings7::default(),
            has_critical_entitlement,
            ephemeral_expires_at: None,
            prompts: 0,
            transitions: Vec::new(),
        }
    }

    pub fn status(&self) -> NotificationStatus7 {
        self.status
    }

    pub fn settings(&self) -> NotificationSettings7 {
        self.settings
    }

    pub fn prompts(&self) -> usize {
        self.prompts
    }

    pub fn transitions(&self) -> &[NotificationTransition7] {
        &self.transitions
    }

    fn transition(&mut self, to: NotificationStatus7, at: u64, reason: &'static str) {
        if self.status == to {
            return;
        }
        let from = self.status;
        self.status = to;
        self.transitions.push(NotificationTransition7 {
            sequence: self.transitions.len() as u64 + 1,
            at,
            from,
            to,
            reason,
        });
    }

    fn apply_granted_settings(&mut self, options: NotificationOptions7) {
        self.settings.alert = options.alert;
        self.settings.badge = options.badge;
        self.settings.sound = options.sound;
        self.settings.critical_alert = options.critical_alert && self.has_critical_entitlement;
        self.settings.time_sensitive = options.time_sensitive;
        self.settings.lock_screen = options.alert;
        self.settings.banner = options.alert;
        self.settings.notification_center = true;
    }

    /// Request authorization. From `NotDetermined`, a
    /// request carrying the provisional option is granted
    /// provisionally without a prompt; any other request
    /// prompts once and follows `outcome`. From any other
    /// state the current status returns unchanged and no
    /// prompt is counted.
    pub fn request7(
        &mut self,
        options: NotificationOptions7,
        outcome: PromptOutcome7,
        at: u64,
    ) -> NotificationStatus7 {
        if self.status != NotificationStatus7::NotDetermined {
            return self.status;
        }
        if options.provisional {
            self.apply_granted_settings(options);
            self.transition(
                NotificationStatus7::Provisional,
                at,
                "provisional request granted without prompt",
            );
            return self.status;
        }
        self.prompts += 1;
        match outcome {
            PromptOutcome7::GrantFull => {
                self.apply_granted_settings(options);
                self.transition(NotificationStatus7::Authorized, at, "prompt granted");
            }
            PromptOutcome7::GrantProvisional => {
                self.apply_granted_settings(options);
                self.transition(
                    NotificationStatus7::Provisional,
                    at,
                    "prompt granted provisionally",
                );
            }
            PromptOutcome7::Deny => {
                self.settings = NotificationSettings7::default();
                self.transition(NotificationStatus7::Denied, at, "prompt denied");
            }
        }
        self.status
    }

    /// Ask to upgrade provisional authorization to full.
    /// Prompts once; a denial turns notifications off.
    /// Returns false when not provisional.
    pub fn upgrade_from_provisional7(
        &mut self,
        outcome: PromptOutcome7,
        at: u64,
    ) -> bool {
        if self.status != NotificationStatus7::Provisional {
            return false;
        }
        self.prompts += 1;
        match outcome {
            PromptOutcome7::GrantFull => {
                self.transition(NotificationStatus7::Authorized, at, "provisional upgraded");
            }
            PromptOutcome7::GrantProvisional => {}
            PromptOutcome7::Deny => {
                self.settings = NotificationSettings7::default();
                self.transition(NotificationStatus7::Denied, at, "upgrade denied");
            }
        }
        true
    }

    /// Grant ephemeral authorization (an App Clip's
    /// temporary grant), expiring at `expires_at`.
    pub fn grant_ephemeral7(&mut self, options: NotificationOptions7, at: u64, expires_at: u64) {
        self.apply_granted_settings(options);
        self.ephemeral_expires_at = Some(expires_at);
        self.transition(NotificationStatus7::Ephemeral, at, "ephemeral grant");
    }

    /// Advance the clock: an expired ephemeral grant falls
    /// back to `NotDetermined`.
    pub fn tick7(&mut self, now: u64) {
        if self.status == NotificationStatus7::Ephemeral {
            if let Some(expires_at) = self.ephemeral_expires_at {
                if now >= expires_at {
                    self.ephemeral_expires_at = None;
                    self.settings = NotificationSettings7::default();
                    self.transition(
                        NotificationStatus7::NotDetermined,
                        now,
                        "ephemeral grant expired",
                    );
                }
            }
        }
    }

    /// The user changed a delivery setting in Settings.
    /// Settings changes do not move the authorization
    /// status; critical alerts stay off without the
    /// entitlement.
    pub fn set_setting7(&mut self, kind: NotificationKind7, enabled: bool) {
        match kind {
            NotificationKind7::Alert => {
                self.settings.alert = enabled;
                self.settings.banner = enabled;
                self.settings.lock_screen = enabled;
            }
            NotificationKind7::Badge => self.settings.badge = enabled,
            NotificationKind7::Sound => self.settings.sound = enabled,
            NotificationKind7::Critical => {
                self.settings.critical_alert = enabled && self.has_critical_entitlement
            }
            NotificationKind7::TimeSensitive => self.settings.time_sensitive = enabled,
        }
    }

    /// The user turned notifications off in Settings.
    pub fn revoke7(&mut self, at: u64) {
        if matches!(
            self.status,
            NotificationStatus7::Authorized
                | NotificationStatus7::Provisional
                | NotificationStatus7::Ephemeral
        ) {
            self.settings = NotificationSettings7::default();
            self.ephemeral_expires_at = None;
            self.transition(NotificationStatus7::Denied, at, "revoked in settings");
        }
    }

    /// How a notification of `kind` would be delivered now.
    pub fn delivery7(&self, kind: NotificationKind7) -> Delivery7 {
        match self.status {
            NotificationStatus7::NotDetermined | NotificationStatus7::Denied => Delivery7::Dropped,
            NotificationStatus7::Provisional => match kind {
                // Provisional delivery is quiet: Notification
                // Center only, whatever the settings say.
                NotificationKind7::Critical if self.settings.critical_alert => Delivery7::Full,
                _ => Delivery7::Quiet,
            },
            NotificationStatus7::Authorized | NotificationStatus7::Ephemeral => {
                let allowed = match kind {
                    NotificationKind7::Alert => self.settings.alert,
                    NotificationKind7::Badge => self.settings.badge,
                    NotificationKind7::Sound => self.settings.sound,
                    NotificationKind7::Critical => self.settings.critical_alert,
                    NotificationKind7::TimeSensitive => self.settings.time_sensitive,
                };
                if allowed {
                    Delivery7::Full
                } else if self.settings.notification_center {
                    Delivery7::Quiet
                } else {
                    Delivery7::Dropped
                }
            }
        }
    }
}

// ---------------------------------------------------------------------
// Background fetch scheduling
// ---------------------------------------------------------------------

/// What a background fetch found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchOutcome7 {
    NewData,
    NoData,
    Failed,
}

/// Device conditions at a scheduling decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchConditions7 {
    pub network: bool,
    pub low_power_mode: bool,
    pub thermal_pressure: bool,
}

impl FetchConditions7 {
    pub fn good() -> Self {
        Self {
            network: true,
            low_power_mode: false,
            thermal_pressure: false,
        }
    }
}

/// Why a fetch cannot launch now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchBlock7 {
    NeverInterval,
    NoNetwork,
    LowPowerMode,
    ThermalPressure,
    LaunchBudgetExhausted,
    RuntimeBudgetExhausted,
}

/// The scheduler's answer at one instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchDecision7 {
    Launch,
    WaitUntil(u64),
    Blocked(FetchBlock7),
}

/// One completed fetch in the rolling budget window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchRecord7 {
    pub launched_at: u64,
    pub outcome: FetchOutcome7,
    pub duration_secs: u64,
}

/// Legacy background-fetch scheduling: a minimum interval
/// from the app, a rolling 24-hour budget, and an
/// adaptive interval driven by fetch outcomes.
#[derive(Debug, Clone)]
pub struct BackgroundFetchScheduler7 {
    /// `None` is `UIApplicationBackgroundFetchIntervalNever`.
    minimum_interval_secs: Option<u64>,
    max_launches_per_day: usize,
    max_runtime_secs_per_day: u64,
    adaptive_interval_secs: u64,
    last_launch_at: Option<u64>,
    in_flight_since: Option<u64>,
    history: Vec<FetchRecord7>,
    launches: usize,
}

impl BackgroundFetchScheduler7 {
    /// The shortest interval the system model allows
    /// (`UIApplicationBackgroundFetchIntervalMinimum`).
    pub const SYSTEM_MINIMUM_SECS: u64 = 900;
    /// The longest adaptive interval (4 hours).
    pub const MAX_INTERVAL_SECS: u64 = 14_400;
    pub const DAY_SECS: u64 = 86_400;

    pub fn new(
        minimum_interval_secs: Option<u64>,
        max_launches_per_day: usize,
        max_runtime_secs_per_day: u64,
    ) -> Self {
        let adaptive = minimum_interval_secs
            .map(|m| m.max(Self::SYSTEM_MINIMUM_SECS))
            .unwrap_or(Self::SYSTEM_MINIMUM_SECS);
        Self {
            minimum_interval_secs,
            max_launches_per_day,
            max_runtime_secs_per_day,
            adaptive_interval_secs: adaptive,
            last_launch_at: None,
            in_flight_since: None,
            history: Vec::new(),
            launches: 0,
        }
    }

    pub fn adaptive_interval_secs(&self) -> u64 {
        self.adaptive_interval_secs
    }

    pub fn launches(&self) -> usize {
        self.launches
    }

    pub fn history(&self) -> &[FetchRecord7] {
        &self.history
    }

    fn prune(&mut self, now: u64) {
        self.history
            .retain(|record| now.saturating_sub(record.launched_at) < Self::DAY_SECS);
    }

    fn runtime_used(&self) -> u64 {
        self.history.iter().map(|r| r.duration_secs).sum()
    }

    /// The next instant a fetch may launch, ignoring
    /// device conditions and budgets.
    pub fn next_due7(&self) -> Option<u64> {
        self.minimum_interval_secs?;
        Some(match self.last_launch_at {
            Some(last) => last + self.adaptive_interval_secs,
            None => 0,
        })
    }

    /// Decide whether a fetch launches at `now`. A launch
    /// decision marks the fetch in flight; `complete7`
    /// closes it.
    pub fn poll7(&mut self, now: u64, conditions: FetchConditions7) -> FetchDecision7 {
        if self.minimum_interval_secs.is_none() {
            return FetchDecision7::Blocked(FetchBlock7::NeverInterval);
        }
        if self.in_flight_since.is_some() {
            return FetchDecision7::WaitUntil(now + self.adaptive_interval_secs);
        }
        let due = self.next_due7().unwrap_or(0);
        if now < due {
            return FetchDecision7::WaitUntil(due);
        }
        if !conditions.network {
            return FetchDecision7::Blocked(FetchBlock7::NoNetwork);
        }
        if conditions.low_power_mode {
            return FetchDecision7::Blocked(FetchBlock7::LowPowerMode);
        }
        if conditions.thermal_pressure {
            return FetchDecision7::Blocked(FetchBlock7::ThermalPressure);
        }
        self.prune(now);
        if self.history.len() >= self.max_launches_per_day {
            return FetchDecision7::Blocked(FetchBlock7::LaunchBudgetExhausted);
        }
        if self.runtime_used() >= self.max_runtime_secs_per_day {
            return FetchDecision7::Blocked(FetchBlock7::RuntimeBudgetExhausted);
        }
        self.in_flight_since = Some(now);
        self.last_launch_at = Some(now);
        self.launches += 1;
        FetchDecision7::Launch
    }

    /// Complete the in-flight fetch: the outcome adapts
    /// the interval (new data shortens toward the minimum,
    /// no data doubles, failure quadruples, all clamped),
    /// and the runtime lands in the rolling budget.
    pub fn complete7(&mut self, outcome: FetchOutcome7, duration_secs: u64) -> bool {
        let Some(launched_at) = self.in_flight_since.take() else {
            return false;
        };
        self.history.push(FetchRecord7 {
            launched_at,
            outcome,
            duration_secs,
        });
        let floor = self
            .minimum_interval_secs
            .map(|m| m.max(Self::SYSTEM_MINIMUM_SECS))
            .unwrap_or(Self::SYSTEM_MINIMUM_SECS);
        self.adaptive_interval_secs = match outcome {
            FetchOutcome7::NewData => (self.adaptive_interval_secs / 2).max(floor),
            FetchOutcome7::NoData => {
                (self.adaptive_interval_secs * 2).min(Self::MAX_INTERVAL_SECS)
            }
            FetchOutcome7::Failed => {
                (self.adaptive_interval_secs * 4).min(Self::MAX_INTERVAL_SECS)
            }
        };
        true
    }
}

// ---------------------------------------------------------------------
// App Clip invocation validation
// ---------------------------------------------------------------------

/// How an App Clip invocation arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipSource7 {
    QrCode,
    Nfc,
    Url,
    Siri,
    AppLibrary,
}

/// One registered clip experience with its invocation
/// rules.
#[derive(Debug, Clone)]
pub struct ClipExperience7 {
    pub experience: AppClipExperience,
    /// URL path prefixes on associated domains.
    pub path_prefixes: Vec<String>,
    /// Siri intent identifiers that may invoke it.
    pub intents: Vec<String>,
    /// Download size in bytes.
    pub size_bytes: u64,
    /// Expiry (Unix seconds), when the experience lapses.
    pub expires_at: Option<u64>,
    /// Listed in the App Library.
    pub app_library_listed: bool,
}

/// A validated invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipInvocation7 {
    pub experience_id: String,
    pub source: ClipSource7,
    pub url: Option<String>,
    pub query: Vec<(String, String)>,
}

/// App Clip invocation validation over registered
/// experiences and associated domains.
#[derive(Debug, Default)]
pub struct ClipInvocationRegistry7 {
    associated_domains: Vec<String>,
    experiences: Vec<ClipExperience7>,
    invocations: Vec<ClipInvocation7>,
    max_size_bytes: u64,
}

impl ClipInvocationRegistry7 {
    /// The App Clip size budget this model enforces.
    pub const DEFAULT_MAX_SIZE_BYTES: u64 = 15 * 1024 * 1024;

    pub fn new(associated_domains: Vec<String>) -> Self {
        Self {
            associated_domains: associated_domains
                .iter()
                .map(|d| d.to_lowercase())
                .collect(),
            experiences: Vec::new(),
            invocations: Vec::new(),
            max_size_bytes: Self::DEFAULT_MAX_SIZE_BYTES,
        }
    }

    pub fn set_max_size_bytes(&mut self, max: u64) {
        self.max_size_bytes = max;
    }

    pub fn register7(&mut self, experience: ClipExperience7) {
        self.experiences.push(experience);
    }

    pub fn invocations(&self) -> &[ClipInvocation7] {
        &self.invocations
    }

    fn host_associated(&self, host: &str) -> bool {
        self.associated_domains.iter().any(|domain| {
            if let Some(suffix) = domain.strip_prefix("*.") {
                host.split_once('.')
                    .map(|(label, rest)| !label.is_empty() && rest == suffix)
                    .unwrap_or(false)
            } else {
                domain == host
            }
        })
    }

    fn check_experience(
        &self,
        experience: &ClipExperience7,
        now: u64,
    ) -> Result<(), EnvError> {
        if experience.size_bytes > self.max_size_bytes {
            return Err(EnvError::InvalidState(format!(
                "clip experience {} is {} bytes, over the {} byte budget",
                experience.experience.id, experience.size_bytes, self.max_size_bytes
            )));
        }
        if let Some(expires_at) = experience.expires_at {
            if now >= expires_at {
                return Err(EnvError::InvalidState(format!(
                    "clip experience {} expired",
                    experience.experience.id
                )));
            }
        }
        Ok(())
    }

    fn record(
        &mut self,
        experience: &ClipExperience7,
        source: ClipSource7,
        url: Option<String>,
        query: Vec<(String, String)>,
    ) -> ClipInvocation7 {
        let invocation = ClipInvocation7 {
            experience_id: experience.experience.id.clone(),
            source,
            url,
            query,
        };
        self.invocations.push(invocation.clone());
        invocation
    }

    /// Invoke from a URL-bearing source (QR, NFC, URL):
    /// https on an associated domain, longest registered
    /// path prefix wins.
    pub fn invoke_url7(
        &mut self,
        source: ClipSource7,
        url: &str,
        now: u64,
    ) -> Result<ClipInvocation7, EnvError> {
        let parsed = parse_decoded_url(url)?;
        if parsed.scheme != "https" {
            return Err(EnvError::BadUrl(format!(
                "clip invocation needs https, got {}",
                parsed.scheme
            )));
        }
        if !self.host_associated(&parsed.host) {
            return Err(EnvError::InvalidState(format!(
                "host {} is not an associated domain",
                parsed.host
            )));
        }
        let path = format!("/{}", parsed.segments.join("/"));
        let mut best: Option<(&ClipExperience7, usize)> = None;
        for experience in &self.experiences {
            for prefix in &experience.path_prefixes {
                if path.starts_with(prefix.as_str()) {
                    let length = prefix.len();
                    if best.map(|(_, best_len)| length > best_len).unwrap_or(true) {
                        best = Some((experience, length));
                    }
                }
            }
        }
        let Some((experience, _)) = best else {
            return Err(EnvError::InvalidState(format!(
                "no clip experience for {url}"
            )));
        };
        let experience = experience.clone();
        self.check_experience(&experience, now)?;
        Ok(self.record(&experience, source, Some(url.to_string()), parsed.query))
    }

    /// Invoke from Siri by intent identifier.
    pub fn invoke_siri7(
        &mut self,
        intent: &str,
        now: u64,
    ) -> Result<ClipInvocation7, EnvError> {
        let Some(experience) = self
            .experiences
            .iter()
            .find(|e| e.intents.iter().any(|i| i == intent))
            .cloned()
        else {
            return Err(EnvError::InvalidState(format!(
                "no clip experience for intent {intent}"
            )));
        };
        self.check_experience(&experience, now)?;
        Ok(self.record(&experience, ClipSource7::Siri, None, Vec::new()))
    }

    /// Invoke from the App Library: only listed
    /// experiences may open this way.
    pub fn invoke_app_library7(
        &mut self,
        experience_id: &str,
        now: u64,
    ) -> Result<ClipInvocation7, EnvError> {
        let Some(experience) = self
            .experiences
            .iter()
            .find(|e| e.experience.id == experience_id)
            .cloned()
        else {
            return Err(EnvError::InvalidState(format!(
                "unknown clip experience {experience_id}"
            )));
        };
        if !experience.app_library_listed {
            return Err(EnvError::InvalidState(format!(
                "clip experience {experience_id} is not listed in the App Library"
            )));
        }
        self.check_experience(&experience, now)?;
        Ok(self.record(&experience, ClipSource7::AppLibrary, None, Vec::new()))
    }
}

// ---------------------------------------------------------------------
// Universal-link association matching
// ---------------------------------------------------------------------

/// One `components` entry of an association file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkComponent7 {
    /// Path pattern; `*` matches any run, `?` one
    /// character. `None` matches every path.
    pub path: Option<String>,
    /// Query entries that must all match (values are
    /// patterns; `*` matches anything).
    pub query: Vec<(String, String)>,
    /// Fragment pattern, when the component names one.
    pub fragment: Option<String>,
    /// `exclude: true`: a match blocks the link.
    pub exclude: bool,
    /// `mode: "percentEncoded"` compares against the raw
    /// URL; the default compares decoded segments.
    pub percent_encoded: bool,
}

/// One app's association detail: app ids plus components.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkDetail7 {
    pub app_ids: Vec<String>,
    pub components: Vec<LinkComponent7>,
}

/// An `apple-app-site-association` file, modeled.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssociationFile7 {
    pub details: Vec<LinkDetail7>,
}

/// The outcome of matching one URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkMatch7 {
    /// Open the app; `component` is the deciding index.
    Open { app_id: String, component: usize },
    /// An exclude component decided: stay in the browser.
    Excluded { app_id: String, component: usize },
    /// No component matched.
    NoMatch,
}

/// Validate an association file: app ids must read
/// `TEAMID.bundle.id`, components must not be empty
/// duplicates. Returns every problem found.
pub fn validate_association7(file: &AssociationFile7) -> Vec<String> {
    let mut problems = Vec::new();
    for (detail_index, detail) in file.details.iter().enumerate() {
        if detail.app_ids.is_empty() {
            problems.push(format!("detail {detail_index} has no app ids"));
        }
        for app_id in &detail.app_ids {
            let valid = app_id.split_once('.').map(|(team, bundle)| {
                team.len() == 10
                    && team.chars().all(|c| c.is_ascii_alphanumeric())
                    && !bundle.is_empty()
                    && bundle
                        .split('.')
                        .all(|segment| !segment.is_empty())
            });
            if valid != Some(true) {
                problems.push(format!("app id {app_id} is not TEAMID.bundle.id"));
            }
        }
        let mut seen: Vec<&LinkComponent7> = Vec::new();
        for component in &detail.components {
            if seen.contains(&component) {
                problems.push(format!(
                    "detail {detail_index} repeats a component"
                ));
            }
            seen.push(component);
        }
    }
    problems
}

fn pattern_matches7(pattern: &str, text: &str) -> bool {
    // Glob with `*` (any run) and `?` (one char), the
    // association-file pattern language.
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    fn go(pattern: &[char], text: &[char]) -> bool {
        match pattern.first() {
            None => text.is_empty(),
            Some('*') => {
                go(&pattern[1..], text)
                    || (!text.is_empty() && go(pattern, &text[1..]))
            }
            Some('?') => !text.is_empty() && go(&pattern[1..], &text[1..]),
            Some(c) => {
                !text.is_empty() && text[0] == *c && go(&pattern[1..], &text[1..])
            }
        }
    }
    go(&pattern, &text)
}

fn component_matches7(
    component: &LinkComponent7,
    parsed: &DecodedUrl,
    raw_url: &str,
) -> bool {
    if let Some(path_pattern) = &component.path {
        let matched = if component.percent_encoded {
            let raw_path = raw_url
                .split_once("://")
                .map(|(_, rest)| rest)
                .and_then(|rest| rest.split_once('/').map(|(_, p)| p))
                .unwrap_or("");
            let raw_path = raw_path.split(['?', '#']).next().unwrap_or("");
            pattern_matches7(path_pattern, &format!("/{raw_path}"))
        } else {
            let path = format!("/{}", parsed.segments.join("/"));
            pattern_matches7(path_pattern, &path)
        };
        if !matched {
            return false;
        }
    }
    for (key, value_pattern) in &component.query {
        let values = parsed.query_values(key);
        if !values.iter().any(|v| pattern_matches7(value_pattern, v)) {
            return false;
        }
    }
    if let Some(fragment_pattern) = &component.fragment {
        match &parsed.fragment {
            Some(fragment) if pattern_matches7(fragment_pattern, fragment) => {}
            _ => return false,
        }
    }
    true
}

/// Match `url` against the association file for
/// `bundle_id` (`TEAMID.bundle.id` app ids are matched by
/// their bundle part). Components decide in order; the
/// first match opens or excludes.
pub fn match_universal_link7(
    file: &AssociationFile7,
    bundle_id: &str,
    url: &str,
) -> Result<LinkMatch7, EnvError> {
    let parsed = parse_decoded_url(url)?;
    if parsed.scheme != "https" {
        return Err(EnvError::BadUrl(format!(
            "universal links need https, got {}",
            parsed.scheme
        )));
    }
    for detail in &file.details {
        let Some(app_id) = detail.app_ids.iter().find(|app_id| {
            app_id
                .split_once('.')
                .map(|(_, bundle)| bundle == bundle_id)
                .unwrap_or(false)
        }) else {
            continue;
        };
        for (index, component) in detail.components.iter().enumerate() {
            if component_matches7(component, &parsed, url) {
                return Ok(if component.exclude {
                    LinkMatch7::Excluded {
                        app_id: app_id.clone(),
                        component: index,
                    }
                } else {
                    LinkMatch7::Open {
                        app_id: app_id.clone(),
                        component: index,
                    }
                });
            }
        }
        return Ok(LinkMatch7::NoMatch);
    }
    Ok(LinkMatch7::NoMatch)
}

/// Group matched URLs by outcome, for association audits.
pub fn audit_links7(
    file: &AssociationFile7,
    bundle_id: &str,
    urls: &[&str],
) -> HashMap<&'static str, usize> {
    let mut counts: HashMap<&'static str, usize> = HashMap::new();
    for url in urls {
        let key = match match_universal_link7(file, bundle_id, url) {
            Ok(LinkMatch7::Open { .. }) => "open",
            Ok(LinkMatch7::Excluded { .. }) => "excluded",
            Ok(LinkMatch7::NoMatch) => "no_match",
            Err(_) => "error",
        };
        *counts.entry(key).or_insert(0) += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provisional_grant_needs_no_prompt_and_delivers_quietly() {
        let mut auth = NotificationAuthorization7::new(false);
        let status = auth.request7(
            NotificationOptions7::provisional_only(),
            PromptOutcome7::Deny,
            100,
        );
        assert_eq!(status, NotificationStatus7::Provisional);
        assert_eq!(auth.prompts(), 0);
        assert_eq!(auth.delivery7(NotificationKind7::Alert), Delivery7::Quiet);
        assert_eq!(auth.delivery7(NotificationKind7::Sound), Delivery7::Quiet);
        assert_eq!(auth.transitions().len(), 1);
    }

    #[test]
    fn full_request_prompts_once_and_settings_gate_delivery() {
        let mut auth = NotificationAuthorization7::new(false);
        let status = auth.request7(
            NotificationOptions7::alert_badge_sound(),
            PromptOutcome7::GrantFull,
            100,
        );
        assert_eq!(status, NotificationStatus7::Authorized);
        assert_eq!(auth.prompts(), 1);
        assert_eq!(auth.delivery7(NotificationKind7::Alert), Delivery7::Full);
        // A second request does not prompt again.
        auth.request7(
            NotificationOptions7::alert_badge_sound(),
            PromptOutcome7::Deny,
            200,
        );
        assert_eq!(auth.prompts(), 1);
        assert_eq!(auth.status(), NotificationStatus7::Authorized);
        auth.set_setting7(NotificationKind7::Sound, false);
        assert_eq!(auth.delivery7(NotificationKind7::Sound), Delivery7::Quiet);
        assert_eq!(auth.delivery7(NotificationKind7::Alert), Delivery7::Full);
        auth.revoke7(300);
        assert_eq!(auth.status(), NotificationStatus7::Denied);
        assert_eq!(auth.delivery7(NotificationKind7::Alert), Delivery7::Dropped);
        assert_eq!(auth.transitions().len(), 2);
    }

    #[test]
    fn provisional_upgrade_and_denial_paths() {
        let mut auth = NotificationAuthorization7::new(false);
        auth.request7(
            NotificationOptions7::provisional_only(),
            PromptOutcome7::GrantFull,
            100,
        );
        assert!(auth.upgrade_from_provisional7(PromptOutcome7::GrantFull, 200));
        assert_eq!(auth.status(), NotificationStatus7::Authorized);
        assert_eq!(auth.prompts(), 1);
        assert_eq!(auth.delivery7(NotificationKind7::Alert), Delivery7::Full);

        let mut denied = NotificationAuthorization7::new(false);
        denied.request7(
            NotificationOptions7::provisional_only(),
            PromptOutcome7::GrantFull,
            100,
        );
        assert!(denied.upgrade_from_provisional7(PromptOutcome7::Deny, 200));
        assert_eq!(denied.status(), NotificationStatus7::Denied);
        assert_eq!(denied.delivery7(NotificationKind7::Alert), Delivery7::Dropped);
        assert!(!denied.upgrade_from_provisional7(PromptOutcome7::GrantFull, 300));
    }

    #[test]
    fn critical_alerts_need_the_entitlement_and_ephemeral_expires() {
        let options = NotificationOptions7 {
            critical_alert: true,
            ..NotificationOptions7::alert_badge_sound()
        };
        let mut without = NotificationAuthorization7::new(false);
        without.request7(options, PromptOutcome7::GrantFull, 0);
        assert_eq!(without.delivery7(NotificationKind7::Critical), Delivery7::Quiet);
        without.set_setting7(NotificationKind7::Critical, true);
        assert_eq!(without.delivery7(NotificationKind7::Critical), Delivery7::Quiet);

        let mut with = NotificationAuthorization7::new(true);
        with.request7(options, PromptOutcome7::GrantFull, 0);
        assert_eq!(with.delivery7(NotificationKind7::Critical), Delivery7::Full);

        let mut clip = NotificationAuthorization7::new(false);
        clip.grant_ephemeral7(NotificationOptions7::alert_badge_sound(), 100, 200);
        assert_eq!(clip.status(), NotificationStatus7::Ephemeral);
        clip.tick7(199);
        assert_eq!(clip.status(), NotificationStatus7::Ephemeral);
        clip.tick7(200);
        assert_eq!(clip.status(), NotificationStatus7::NotDetermined);
        assert_eq!(clip.delivery7(NotificationKind7::Alert), Delivery7::Dropped);
    }

    #[test]
    fn background_fetch_adapts_interval_and_respects_budgets() {
        let mut scheduler = BackgroundFetchScheduler7::new(Some(0), 3, 90);
        assert_eq!(scheduler.adaptive_interval_secs(), 900);
        assert_eq!(
            scheduler.poll7(0, FetchConditions7::good()),
            FetchDecision7::Launch
        );
        assert!(scheduler.complete7(FetchOutcome7::NoData, 30));
        assert_eq!(scheduler.adaptive_interval_secs(), 1800);
        assert_eq!(
            scheduler.poll7(1000, FetchConditions7::good()),
            FetchDecision7::WaitUntil(1800)
        );
        assert_eq!(
            scheduler.poll7(1800, FetchConditions7::good()),
            FetchDecision7::Launch
        );
        assert!(scheduler.complete7(FetchOutcome7::NewData, 30));
        assert_eq!(scheduler.adaptive_interval_secs(), 900);
        assert_eq!(
            scheduler.poll7(2700, FetchConditions7::good()),
            FetchDecision7::Launch
        );
        assert!(scheduler.complete7(FetchOutcome7::Failed, 30));
        assert_eq!(scheduler.adaptive_interval_secs(), 3600);
        // Three launches and 90 runtime seconds spent: both
        // budgets are exhausted inside the day window.
        assert_eq!(
            scheduler.poll7(6300, FetchConditions7::good()),
            FetchDecision7::Blocked(FetchBlock7::LaunchBudgetExhausted)
        );
        // A day later the window has rolled.
        assert_eq!(
            scheduler.poll7(6300 + 86_400, FetchConditions7::good()),
            FetchDecision7::Launch
        );
    }

    #[test]
    fn background_fetch_blocks_on_conditions_and_never() {
        let mut never = BackgroundFetchScheduler7::new(None, 10, 600);
        assert_eq!(
            never.poll7(0, FetchConditions7::good()),
            FetchDecision7::Blocked(FetchBlock7::NeverInterval)
        );
        let mut scheduler = BackgroundFetchScheduler7::new(Some(900), 10, 600);
        let mut conditions = FetchConditions7::good();
        conditions.network = false;
        assert_eq!(
            scheduler.poll7(0, conditions),
            FetchDecision7::Blocked(FetchBlock7::NoNetwork)
        );
        conditions.network = true;
        conditions.low_power_mode = true;
        assert_eq!(
            scheduler.poll7(0, conditions),
            FetchDecision7::Blocked(FetchBlock7::LowPowerMode)
        );
        conditions.low_power_mode = false;
        conditions.thermal_pressure = true;
        assert_eq!(
            scheduler.poll7(0, conditions),
            FetchDecision7::Blocked(FetchBlock7::ThermalPressure)
        );
        assert_eq!(scheduler.launches(), 0);
    }

    fn clip_registry() -> ClipInvocationRegistry7 {
        let mut registry = ClipInvocationRegistry7::new(vec![
            "example.com".to_string(),
            "*.shops.example.com".to_string(),
        ]);
        registry.register7(ClipExperience7 {
            experience: AppClipExperience::new("menu", "Order", "Food", vec![]),
            path_prefixes: vec!["/clip".to_string()],
            intents: vec!["OrderIntent".to_string()],
            size_bytes: 1024,
            expires_at: None,
            app_library_listed: true,
        });
        registry.register7(ClipExperience7 {
            experience: AppClipExperience::new("menu-vip", "VIP", "Food", vec![]),
            path_prefixes: vec!["/clip/vip".to_string()],
            intents: vec![],
            size_bytes: 1024,
            expires_at: Some(500),
            app_library_listed: false,
        });
        registry
    }

    #[test]
    fn clip_invocations_validate_source_and_prefix() {
        let mut registry = clip_registry();
        let invoked = registry
            .invoke_url7(
                ClipSource7::QrCode,
                "https://example.com/clip/vip?table=4",
                100,
            )
            .unwrap();
        // The longest prefix wins over the general one.
        assert_eq!(invoked.experience_id, "menu-vip");
        assert_eq!(invoked.query, vec![("table".to_string(), "4".to_string())]);

        let invoked = registry
            .invoke_url7(ClipSource7::Nfc, "https://a.shops.example.com/clip", 100)
            .unwrap();
        assert_eq!(invoked.experience_id, "menu");

        assert!(registry
            .invoke_url7(ClipSource7::Url, "http://example.com/clip", 100)
            .is_err());
        assert!(registry
            .invoke_url7(ClipSource7::Url, "https://other.com/clip", 100)
            .is_err());
        assert!(registry
            .invoke_url7(ClipSource7::Url, "https://example.com/other", 100)
            .is_err());
        // The VIP experience expired at 500.
        assert!(registry
            .invoke_url7(ClipSource7::Url, "https://example.com/clip/vip", 600)
            .is_err());
    }

    #[test]
    fn clip_siri_and_library_sources_are_gated() {
        let mut registry = clip_registry();
        assert_eq!(
            registry.invoke_siri7("OrderIntent", 100).unwrap().experience_id,
            "menu"
        );
        assert!(registry.invoke_siri7("UnknownIntent", 100).is_err());
        assert_eq!(
            registry.invoke_app_library7("menu", 100).unwrap().experience_id,
            "menu"
        );
        assert!(registry.invoke_app_library7("menu-vip", 100).is_err());
        assert_eq!(registry.invocations().len(), 2);
    }

    fn association() -> AssociationFile7 {
        AssociationFile7 {
            details: vec![LinkDetail7 {
                app_ids: vec!["TEAM123456.com.example.app".to_string()],
                components: vec![
                    LinkComponent7 {
                        path: Some("/admin/*".to_string()),
                        exclude: true,
                        ..LinkComponent7::default()
                    },
                    LinkComponent7 {
                        path: Some("/item/*".to_string()),
                        query: vec![("ref".to_string(), "app".to_string())],
                        ..LinkComponent7::default()
                    },
                    LinkComponent7 {
                        path: Some("/item/*".to_string()),
                        ..LinkComponent7::default()
                    },
                    LinkComponent7 {
                        fragment: Some("share-*".to_string()),
                        ..LinkComponent7::default()
                    },
                ],
            }],
        }
    }

    #[test]
    fn universal_links_match_components_in_order() {
        let file = association();
        assert_eq!(
            match_universal_link7(&file, "com.example.app", "https://example.com/item/42?ref=app")
                .unwrap(),
            LinkMatch7::Open {
                app_id: "TEAM123456.com.example.app".to_string(),
                component: 1
            }
        );
        assert_eq!(
            match_universal_link7(&file, "com.example.app", "https://example.com/item/42")
                .unwrap(),
            LinkMatch7::Open {
                app_id: "TEAM123456.com.example.app".to_string(),
                component: 2
            }
        );
        assert_eq!(
            match_universal_link7(&file, "com.example.app", "https://example.com/admin/panel")
                .unwrap(),
            LinkMatch7::Excluded {
                app_id: "TEAM123456.com.example.app".to_string(),
                component: 0
            }
        );
        assert_eq!(
            match_universal_link7(&file, "com.example.app", "https://example.com/page#share-9")
                .unwrap(),
            LinkMatch7::Open {
                app_id: "TEAM123456.com.example.app".to_string(),
                component: 3
            }
        );
        assert_eq!(
            match_universal_link7(&file, "com.example.app", "https://example.com/page").unwrap(),
            LinkMatch7::NoMatch
        );
        assert_eq!(
            match_universal_link7(&file, "com.other.app", "https://example.com/item/1").unwrap(),
            LinkMatch7::NoMatch
        );
        assert!(match_universal_link7(&file, "com.example.app", "http://example.com/item/1").is_err());
    }

    #[test]
    fn association_validation_and_audit() {
        let file = association();
        assert!(validate_association7(&file).is_empty());
        let bad = AssociationFile7 {
            details: vec![LinkDetail7 {
                app_ids: vec!["not-a-team-id".to_string()],
                components: vec![
                    LinkComponent7::default(),
                    LinkComponent7::default(),
                ],
            }],
        };
        let problems = validate_association7(&bad);
        assert_eq!(problems.len(), 2);

        let counts = audit_links7(
            &file,
            "com.example.app",
            &[
                "https://example.com/item/1",
                "https://example.com/admin/x",
                "https://example.com/nope",
                "http://example.com/item/1",
            ],
        );
        assert_eq!(counts.get("open"), Some(&1));
        assert_eq!(counts.get("excluded"), Some(&1));
        assert_eq!(counts.get("no_match"), Some(&1));
        assert_eq!(counts.get("error"), Some(&1));
    }
}
