//! App-environment round 9: strict multi-scene lifecycle,
//! app-group sharing rules, keychain access-group
//! resolution, and background-task expiration handling.
//!
//! Four models, all deterministic and caller-driven:
//!
//! * `SceneCoordinator9` is a stricter multi-scene
//!   lifecycle over the real `UISceneSession`/`SceneState`
//!   types. Each UIKit step is its own transition —
//!   connect, will-enter-foreground, did-become-active,
//!   will-resign-active, did-enter-background, disconnect,
//!   destroy — so backgrounding an active scene without
//!   resigning first is refused by name and leaves the
//!   state untouched. A focus policy decides whether one
//!   scene may be foreground-active at a time
//!   (`SingleActive9`) or several may (`MultiWindow9`).
//!   The app-level state is derived from the scene states
//!   after every transition, restoration requires a
//!   unique restoration identifier, and every accepted
//!   transition lands in a journal. Counting accepted
//!   transitions is `accepted_transition_count9` (the
//!   journal length): three scenes driven through
//!   connect, become-active, resign-active,
//!   enter-background, enter-foreground, become-active,
//!   resign-active under `MultiWindow9` produce exactly
//!   21 accepted transitions.
//! * `AppGroupSharing9` layers entitlement and membership
//!   rules over the real `AppGroupStore4`: a bundle may
//!   only join a group it declares in its entitlements,
//!   membership changes take effect immediately, files
//!   are written atomically through the store, paths
//!   cannot escape the container, and a sharing audit
//!   reports the files each member can see and the
//!   entitled bundles with no access.
//! * `KeychainStore9` resolves keychain access groups
//!   from entitlements: `$(AppIdentifierPrefix)` expands
//!   to the team prefix, the default group is the first
//!   entitled group (or the app identifier when none is
//!   declared), and add/update/delete/query all refuse a
//!   group the caller is not entitled to. Two app
//!   identities entitled to the same group share its
//!   items; a foreign team prefix never resolves. Values
//!   are plain test bytes; no real credentials are
//!   handled.
//! * `BgExpirationManager9` runs background tasks on a
//!   caller-driven clock with an expiration warning
//!   before the deadline, an expiration handler due
//!   exactly once at the deadline, a grace window for
//!   the handler to end the task, and force-end with
//!   overrun accounting after grace. Ending early
//!   cancels the warning and the handler; ending twice
//!   is refused. Every event, refusals included, is
//!   journaled, and tasks expire in deadline order.

use crate::round4::{app_group_id_is_valid4, AppGroupRegistry4, AppGroupStore4, GroupFile4};
use crate::round6::BgTaskKind6;
use crate::scenes::{RestorationStore, SceneRole, SceneState, UISceneSession};
use crate::plist::PlistValue;
use crate::{ApplicationState, EnvError};
use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

// ---------------------------------------------------------------------
// Scene lifecycle coordinator
// ---------------------------------------------------------------------

/// One scene lifecycle step, matching the `UISceneDelegate`
/// callback UIKit delivers for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneEvent9 {
    Connect9,
    WillEnterForeground9,
    DidBecomeActive9,
    WillResignActive9,
    DidEnterBackground9,
    Disconnect9,
    Destroy9,
}

impl SceneEvent9 {
    /// The delegate callback this step delivers.
    pub fn callback_name9(&self) -> &'static str {
        match self {
            Self::Connect9 => "scene(_:willConnectTo:options:)",
            Self::WillEnterForeground9 => "sceneWillEnterForeground(_:)",
            Self::DidBecomeActive9 => "sceneDidBecomeActive(_:)",
            Self::WillResignActive9 => "sceneWillResignActive(_:)",
            Self::DidEnterBackground9 => "sceneDidEnterBackground(_:)",
            Self::Disconnect9 => "sceneDidDisconnect(_:)",
            Self::Destroy9 => "application(_:didDiscardSceneSessions:)",
        }
    }

    /// Short event name used in refusal reasons.
    pub fn name9(&self) -> &'static str {
        match self {
            Self::Connect9 => "connect",
            Self::WillEnterForeground9 => "willEnterForeground",
            Self::DidBecomeActive9 => "didBecomeActive",
            Self::WillResignActive9 => "willResignActive",
            Self::DidEnterBackground9 => "didEnterBackground",
            Self::Disconnect9 => "disconnect",
            Self::Destroy9 => "destroy",
        }
    }
}

/// Whether more than one scene may be foreground-active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneFocusPolicy9 {
    /// One foreground-active scene at a time: activating a
    /// second scene while another is active is refused.
    SingleActive9,
    /// Several scenes may be foreground-active at once,
    /// the iPad multi-window arrangement.
    MultiWindow9,
}

/// App-level state derived from the scene states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppLevelState9 {
    /// No live scenes at all.
    NoScenes9,
    /// Scenes exist but none has connected yet.
    NotLaunched9,
    /// At least one scene is foreground-inactive and none
    /// is active.
    ForegroundInactive9,
    /// At least one scene is foreground-active.
    ForegroundActive9,
    /// Every connected scene is backgrounded or
    /// disconnected.
    Background9,
}

impl AppLevelState9 {
    /// The matching `UIApplicationState`: anything with no
    /// foreground scene reads as background, a
    /// not-yet-connected app as inactive.
    pub fn application_state9(&self) -> ApplicationState {
        match self {
            Self::ForegroundActive9 => ApplicationState::Active,
            Self::ForegroundInactive9 | Self::NotLaunched9 => ApplicationState::Inactive,
            Self::Background9 | Self::NoScenes9 => ApplicationState::Background,
        }
    }
}

/// Why a scene operation was refused. A refusal never
/// changes scene state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SceneRefusal9 {
    UnknownScene9(String),
    AlreadyDestroyed9(String),
    IllegalTransition9 {
        scene_id: String,
        event: SceneEvent9,
        from: SceneState,
    },
    AnotherSceneActive9 {
        scene_id: String,
        active_scene_id: String,
    },
    EmptyRestorationIdentifier9,
    DuplicateRestorationIdentifier9 {
        identifier: String,
        owner_scene_id: String,
    },
    MissingRestorationIdentifier9(String),
    RestorationNotAllowed9 {
        scene_id: String,
        from: SceneState,
    },
    RestorationTooLate9 {
        scene_id: String,
        from: SceneState,
    },
    NoSavedRestoration9(String),
}

impl SceneRefusal9 {
    /// Stable machine-readable reason name.
    pub fn reason9(&self) -> &'static str {
        match self {
            Self::UnknownScene9(_) => "unknown-scene",
            Self::AlreadyDestroyed9(_) => "already-destroyed",
            Self::IllegalTransition9 { .. } => "illegal-transition",
            Self::AnotherSceneActive9 { .. } => "another-scene-active",
            Self::EmptyRestorationIdentifier9 => "empty-restoration-identifier",
            Self::DuplicateRestorationIdentifier9 { .. } => "duplicate-restoration-identifier",
            Self::MissingRestorationIdentifier9(_) => "missing-restoration-identifier",
            Self::RestorationNotAllowed9 { .. } => "restoration-not-allowed",
            Self::RestorationTooLate9 { .. } => "restoration-too-late",
            Self::NoSavedRestoration9(_) => "no-saved-restoration",
        }
    }
}

impl fmt::Display for SceneRefusal9 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownScene9(id) => write!(f, "unknown scene {id}"),
            Self::AlreadyDestroyed9(id) => write!(f, "scene {id} was already destroyed"),
            Self::IllegalTransition9 { scene_id, event, from } => write!(
                f,
                "scene {scene_id} cannot {} from {from:?}",
                event.name9()
            ),
            Self::AnotherSceneActive9 { scene_id, active_scene_id } => write!(
                f,
                "scene {scene_id} cannot become active while {active_scene_id} is active"
            ),
            Self::EmptyRestorationIdentifier9 => {
                write!(f, "restoration identifier is empty")
            }
            Self::DuplicateRestorationIdentifier9 { identifier, owner_scene_id } => write!(
                f,
                "restoration identifier {identifier} already belongs to scene {owner_scene_id}"
            ),
            Self::MissingRestorationIdentifier9(id) => {
                write!(f, "scene {id} has no restoration identifier")
            }
            Self::RestorationNotAllowed9 { scene_id, from } => write!(
                f,
                "scene {scene_id} cannot save restoration state from {from:?}"
            ),
            Self::RestorationTooLate9 { scene_id, from } => write!(
                f,
                "scene {scene_id} cannot restore from {from:?}; restoration happens before activation"
            ),
            Self::NoSavedRestoration9(identifier) => {
                write!(f, "no restoration state saved under {identifier}")
            }
        }
    }
}

impl std::error::Error for SceneRefusal9 {}

impl From<SceneRefusal9> for EnvError {
    fn from(refusal: SceneRefusal9) -> Self {
        EnvError::InvalidState(refusal.to_string())
    }
}

/// One accepted scene transition: the journal entry and
/// the return value of a successful transition call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneTransition9 {
    pub sequence: u64,
    pub scene_id: String,
    pub event: SceneEvent9,
    pub from: SceneState,
    pub to: SceneState,
    pub callback: &'static str,
    pub app_level_after: AppLevelState9,
}

/// One refused scene transition, kept for inspection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneRefusalRecord9 {
    pub scene_id: String,
    pub event: SceneEvent9,
    pub refusal: SceneRefusal9,
}

/// A snapshot of one scene, live or destroyed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneSnapshot9 {
    pub id: String,
    pub role: SceneRole,
    pub state: SceneState,
    pub configuration_name: String,
    pub restoration_identifier: Option<String>,
    pub connected_once: bool,
    pub restored_count: u64,
    pub destroyed: bool,
}

#[derive(Debug, Clone)]
struct SceneRecord9 {
    session: UISceneSession,
    connected_once: bool,
    restored_count: u64,
    destroyed: bool,
}

impl SceneRecord9 {
    fn snapshot(&self) -> SceneSnapshot9 {
        SceneSnapshot9 {
            id: self.session.id.clone(),
            role: self.session.role,
            state: self.session.state,
            configuration_name: self.session.configuration_name.clone(),
            restoration_identifier: self.session.restoration_identifier.clone(),
            connected_once: self.connected_once,
            restored_count: self.restored_count,
            destroyed: self.destroyed,
        }
    }
}

/// Strict multi-scene lifecycle coordinator over real
/// `UISceneSession` records.
#[derive(Debug)]
pub struct SceneCoordinator9 {
    policy: SceneFocusPolicy9,
    records: Vec<SceneRecord9>,
    journal: Vec<SceneTransition9>,
    refusals: Vec<SceneRefusalRecord9>,
    restoration: RestorationStore,
    next_id: u64,
}

impl SceneCoordinator9 {
    /// A coordinator with the single-active focus policy.
    pub fn new() -> Self {
        Self::with_policy9(SceneFocusPolicy9::SingleActive9)
    }

    pub fn with_policy9(policy: SceneFocusPolicy9) -> Self {
        Self {
            policy,
            records: Vec::new(),
            journal: Vec::new(),
            refusals: Vec::new(),
            restoration: RestorationStore::new(),
            next_id: 0,
        }
    }

    pub fn policy9(&self) -> SceneFocusPolicy9 {
        self.policy
    }

    /// Create a scene session. It starts unattached;
    /// creation is not a transition and is not journaled.
    pub fn create_scene9(&mut self, role: SceneRole, configuration_name: &str) -> String {
        self.next_id += 1;
        let id = format!("scene-{}", self.next_id);
        self.records.push(SceneRecord9 {
            session: UISceneSession {
                id: id.clone(),
                role,
                state: SceneState::Unattached,
                configuration_name: configuration_name.to_string(),
                restoration_identifier: None,
            },
            connected_once: false,
            restored_count: 0,
            destroyed: false,
        });
        id
    }

    /// Create a scene already opted into state restoration.
    /// The identifier is validated before the scene
    /// exists, so a refusal creates nothing.
    pub fn create_scene_with_restoration9(
        &mut self,
        role: SceneRole,
        configuration_name: &str,
        restoration_identifier: &str,
    ) -> Result<String, SceneRefusal9> {
        self.check_restoration_identifier9(restoration_identifier, None)?;
        let id = self.create_scene9(role, configuration_name);
        self.set_restoration_identifier9(&id, restoration_identifier)?;
        Ok(id)
    }

    fn check_restoration_identifier9(
        &self,
        identifier: &str,
        excluding: Option<&str>,
    ) -> Result<(), SceneRefusal9> {
        if identifier.trim().is_empty() {
            return Err(SceneRefusal9::EmptyRestorationIdentifier9);
        }
        if let Some(owner) = self.records.iter().find(|r| {
            !r.destroyed
                && Some(r.session.id.as_str()) != excluding
                && r.session.restoration_identifier.as_deref() == Some(identifier)
        }) {
            return Err(SceneRefusal9::DuplicateRestorationIdentifier9 {
                identifier: identifier.to_string(),
                owner_scene_id: owner.session.id.clone(),
            });
        }
        Ok(())
    }

    /// Opt a scene into state restoration. Identifiers
    /// must be non-empty and unique across live scenes.
    pub fn set_restoration_identifier9(
        &mut self,
        scene_id: &str,
        identifier: &str,
    ) -> Result<(), SceneRefusal9> {
        let index = self.live_index9(scene_id)?;
        self.check_restoration_identifier9(identifier, Some(scene_id))?;
        self.records[index].session.restoration_identifier = Some(identifier.to_string());
        Ok(())
    }

    fn live_index9(&self, scene_id: &str) -> Result<usize, SceneRefusal9> {
        match self.records.iter().position(|r| r.session.id == scene_id) {
            Some(index) if !self.records[index].destroyed => Ok(index),
            Some(_) => Err(SceneRefusal9::AlreadyDestroyed9(scene_id.to_string())),
            None => Err(SceneRefusal9::UnknownScene9(scene_id.to_string())),
        }
    }

    /// The legal target state for `(from, event)`, if any.
    fn legal_target9(from: SceneState, event: SceneEvent9) -> Option<SceneState> {
        match (from, event) {
            // Connect covers first connection and reconnect
            // of a disconnected session.
            (SceneState::Unattached, SceneEvent9::Connect9) => {
                Some(SceneState::ForegroundInactive)
            }
            (SceneState::Disconnected, SceneEvent9::Connect9) => {
                Some(SceneState::ForegroundInactive)
            }
            (SceneState::Background, SceneEvent9::WillEnterForeground9) => {
                Some(SceneState::ForegroundInactive)
            }
            (SceneState::ForegroundInactive, SceneEvent9::DidBecomeActive9) => {
                Some(SceneState::ForegroundActive)
            }
            (SceneState::ForegroundActive, SceneEvent9::WillResignActive9) => {
                Some(SceneState::ForegroundInactive)
            }
            (SceneState::ForegroundInactive, SceneEvent9::DidEnterBackground9) => {
                Some(SceneState::Background)
            }
            (SceneState::Background, SceneEvent9::Disconnect9) => {
                Some(SceneState::Disconnected)
            }
            (SceneState::ForegroundInactive, SceneEvent9::Disconnect9) => {
                Some(SceneState::Disconnected)
            }
            (SceneState::Disconnected, SceneEvent9::Destroy9) => {
                Some(SceneState::Disconnected)
            }
            _ => None,
        }
    }

    fn record_refusal9(&mut self, scene_id: &str, event: SceneEvent9, refusal: &SceneRefusal9) {
        self.refusals.push(SceneRefusalRecord9 {
            scene_id: scene_id.to_string(),
            event,
            refusal: refusal.clone(),
        });
    }

    /// Drive one lifecycle step. Legal steps mutate the
    /// scene, append to the journal, and return the
    /// transition; illegal steps return a named refusal
    /// and change nothing.
    pub fn transition9(
        &mut self,
        scene_id: &str,
        event: SceneEvent9,
    ) -> Result<SceneTransition9, SceneRefusal9> {
        let index = match self.live_index9(scene_id) {
            Ok(index) => index,
            Err(refusal) => {
                self.record_refusal9(scene_id, event, &refusal);
                return Err(refusal);
            }
        };
        let from = self.records[index].session.state;
        let Some(to) = Self::legal_target9(from, event) else {
            let refusal = SceneRefusal9::IllegalTransition9 {
                scene_id: scene_id.to_string(),
                event,
                from,
            };
            self.record_refusal9(scene_id, event, &refusal);
            return Err(refusal);
        };
        if event == SceneEvent9::DidBecomeActive9
            && self.policy == SceneFocusPolicy9::SingleActive9
        {
            if let Some(other) = self.records.iter().find(|r| {
                !r.destroyed
                    && r.session.id != scene_id
                    && r.session.state == SceneState::ForegroundActive
            }) {
                let refusal = SceneRefusal9::AnotherSceneActive9 {
                    scene_id: scene_id.to_string(),
                    active_scene_id: other.session.id.clone(),
                };
                self.record_refusal9(scene_id, event, &refusal);
                return Err(refusal);
            }
        }
        self.records[index].session.state = to;
        if event == SceneEvent9::Connect9 {
            self.records[index].connected_once = true;
        }
        if event == SceneEvent9::Destroy9 {
            self.records[index].destroyed = true;
        }
        let transition = SceneTransition9 {
            sequence: self.journal.len() as u64 + 1,
            scene_id: scene_id.to_string(),
            event,
            from,
            to,
            callback: event.callback_name9(),
            app_level_after: self.app_level_state9(),
        };
        self.journal.push(transition.clone());
        Ok(transition)
    }

    pub fn connect9(&mut self, scene_id: &str) -> Result<SceneTransition9, SceneRefusal9> {
        self.transition9(scene_id, SceneEvent9::Connect9)
    }

    pub fn will_enter_foreground9(
        &mut self,
        scene_id: &str,
    ) -> Result<SceneTransition9, SceneRefusal9> {
        self.transition9(scene_id, SceneEvent9::WillEnterForeground9)
    }

    pub fn did_become_active9(
        &mut self,
        scene_id: &str,
    ) -> Result<SceneTransition9, SceneRefusal9> {
        self.transition9(scene_id, SceneEvent9::DidBecomeActive9)
    }

    pub fn will_resign_active9(
        &mut self,
        scene_id: &str,
    ) -> Result<SceneTransition9, SceneRefusal9> {
        self.transition9(scene_id, SceneEvent9::WillResignActive9)
    }

    pub fn did_enter_background9(
        &mut self,
        scene_id: &str,
    ) -> Result<SceneTransition9, SceneRefusal9> {
        self.transition9(scene_id, SceneEvent9::DidEnterBackground9)
    }

    pub fn disconnect9(&mut self, scene_id: &str) -> Result<SceneTransition9, SceneRefusal9> {
        self.transition9(scene_id, SceneEvent9::Disconnect9)
    }

    /// Destroy a disconnected scene. Returns its final
    /// snapshot; the scene is terminal afterwards.
    pub fn destroy9(&mut self, scene_id: &str) -> Result<SceneSnapshot9, SceneRefusal9> {
        self.transition9(scene_id, SceneEvent9::Destroy9)?;
        Ok(self.snapshot9(scene_id).expect("destroyed scene has a snapshot"))
    }

    /// Save restoration state for a scene. Requires a
    /// restoration identifier and a connected scene.
    pub fn save_restoration9(
        &mut self,
        scene_id: &str,
        values: Vec<(String, PlistValue)>,
    ) -> Result<(), SceneRefusal9> {
        let index = self.live_index9(scene_id)?;
        let record = &self.records[index];
        let Some(identifier) = record.session.restoration_identifier.clone() else {
            return Err(SceneRefusal9::MissingRestorationIdentifier9(
                scene_id.to_string(),
            ));
        };
        if matches!(
            record.session.state,
            SceneState::Unattached | SceneState::Disconnected
        ) {
            return Err(SceneRefusal9::RestorationNotAllowed9 {
                scene_id: scene_id.to_string(),
                from: record.session.state,
            });
        }
        self.restoration.save(&identifier, values);
        Ok(())
    }

    /// Restore saved state into a scene. Restoration
    /// happens while the scene is foreground-inactive,
    /// before it becomes active.
    pub fn restore_restoration9(
        &mut self,
        scene_id: &str,
    ) -> Result<Vec<(String, PlistValue)>, SceneRefusal9> {
        let index = self.live_index9(scene_id)?;
        let record = &self.records[index];
        let Some(identifier) = record.session.restoration_identifier.clone() else {
            return Err(SceneRefusal9::MissingRestorationIdentifier9(
                scene_id.to_string(),
            ));
        };
        if record.session.state != SceneState::ForegroundInactive {
            return Err(SceneRefusal9::RestorationTooLate9 {
                scene_id: scene_id.to_string(),
                from: record.session.state,
            });
        }
        let Some(values) = self.restoration.restore(&identifier) else {
            return Err(SceneRefusal9::NoSavedRestoration9(identifier));
        };
        let values = values.to_vec();
        self.records[index].restored_count += 1;
        Ok(values)
    }

    pub fn discard_restoration9(&mut self, scene_id: &str) -> Result<bool, SceneRefusal9> {
        let index = self.live_index9(scene_id)?;
        let Some(identifier) = self.records[index]
            .session
            .restoration_identifier
            .clone()
        else {
            return Err(SceneRefusal9::MissingRestorationIdentifier9(
                scene_id.to_string(),
            ));
        };
        Ok(self.restoration.discard(&identifier))
    }

    pub fn has_saved_restoration9(&self, scene_id: &str) -> bool {
        self.records
            .iter()
            .find(|r| r.session.id == scene_id && !r.destroyed)
            .and_then(|r| r.session.restoration_identifier.as_deref())
            .map(|identifier| self.restoration.restore(identifier).is_some())
            .unwrap_or(false)
    }

    /// App-level state derived from the live scenes.
    pub fn app_level_state9(&self) -> AppLevelState9 {
        let live: Vec<&SceneRecord9> = self.records.iter().filter(|r| !r.destroyed).collect();
        if live.is_empty() {
            return AppLevelState9::NoScenes9;
        }
        if live
            .iter()
            .any(|r| r.session.state == SceneState::ForegroundActive)
        {
            return AppLevelState9::ForegroundActive9;
        }
        if live
            .iter()
            .any(|r| r.session.state == SceneState::ForegroundInactive)
        {
            return AppLevelState9::ForegroundInactive9;
        }
        if live.iter().any(|r| {
            matches!(
                r.session.state,
                SceneState::Background | SceneState::Disconnected
            )
        }) {
            return AppLevelState9::Background9;
        }
        AppLevelState9::NotLaunched9
    }

    pub fn application_state9(&self) -> ApplicationState {
        self.app_level_state9().application_state9()
    }

    pub fn session9(&self, scene_id: &str) -> Option<&UISceneSession> {
        self.records
            .iter()
            .find(|r| r.session.id == scene_id && !r.destroyed)
            .map(|r| &r.session)
    }

    pub fn snapshot9(&self, scene_id: &str) -> Option<SceneSnapshot9> {
        self.records
            .iter()
            .find(|r| r.session.id == scene_id)
            .map(|r| r.snapshot())
    }

    pub fn state9(&self, scene_id: &str) -> Option<SceneState> {
        self.session9(scene_id).map(|s| s.state)
    }

    pub fn live_scene_ids9(&self) -> Vec<String> {
        self.records
            .iter()
            .filter(|r| !r.destroyed)
            .map(|r| r.session.id.clone())
            .collect()
    }

    pub fn active_scene_ids9(&self) -> Vec<String> {
        self.records
            .iter()
            .filter(|r| !r.destroyed && r.session.is_active())
            .map(|r| r.session.id.clone())
            .collect()
    }

    pub fn scenes_in_state9(&self, state: SceneState) -> Vec<String> {
        self.records
            .iter()
            .filter(|r| !r.destroyed && r.session.state == state)
            .map(|r| r.session.id.clone())
            .collect()
    }

    /// Every accepted transition, in order.
    pub fn journal9(&self) -> &[SceneTransition9] {
        &self.journal
    }

    pub fn journal_for9(&self, scene_id: &str) -> Vec<&SceneTransition9> {
        self.journal
            .iter()
            .filter(|t| t.scene_id == scene_id)
            .collect()
    }

    /// Accepted transitions so far. This is the counter a
    /// proof reads: drive legal steps and compare.
    pub fn accepted_transition_count9(&self) -> u64 {
        self.journal.len() as u64
    }

    pub fn refusals9(&self) -> &[SceneRefusalRecord9] {
        &self.refusals
    }

    pub fn refused_transition_count9(&self) -> u64 {
        self.refusals.len() as u64
    }
}

impl Default for SceneCoordinator9 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------
// App-group sharing
// ---------------------------------------------------------------------

/// Why an app-group operation was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppGroupRefusal9 {
    InvalidGroupId9 { group_id: String, detail: String },
    InvalidBundleId9 { bundle_id: String, detail: String },
    UnknownGroup9(String),
    GroupAlreadyRegistered9(String),
    NotEntitled9 { bundle_id: String, group_id: String },
    NotMember9 { bundle_id: String, group_id: String },
    AlreadyMember9 { bundle_id: String, group_id: String },
    EmptyPath9,
    PathEscape9(String),
    InvalidPath9 { path: String, detail: String },
    ReservedPath9(String),
    Store9(String),
}

impl AppGroupRefusal9 {
    pub fn reason9(&self) -> &'static str {
        match self {
            Self::InvalidGroupId9 { .. } => "invalid-group-id",
            Self::InvalidBundleId9 { .. } => "invalid-bundle-id",
            Self::UnknownGroup9(_) => "unknown-group",
            Self::GroupAlreadyRegistered9(_) => "group-already-registered",
            Self::NotEntitled9 { .. } => "not-entitled",
            Self::NotMember9 { .. } => "not-member",
            Self::AlreadyMember9 { .. } => "already-member",
            Self::EmptyPath9 => "empty-path",
            Self::PathEscape9(_) => "path-escape",
            Self::InvalidPath9 { .. } => "invalid-path",
            Self::ReservedPath9(_) => "reserved-path",
            Self::Store9(_) => "store-error",
        }
    }
}

impl fmt::Display for AppGroupRefusal9 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidGroupId9 { group_id, detail } => {
                write!(f, "invalid app group id {group_id}: {detail}")
            }
            Self::InvalidBundleId9 { bundle_id, detail } => {
                write!(f, "invalid bundle id {bundle_id}: {detail}")
            }
            Self::UnknownGroup9(group_id) => write!(f, "unknown app group {group_id}"),
            Self::GroupAlreadyRegistered9(group_id) => {
                write!(f, "app group {group_id} is already registered")
            }
            Self::NotEntitled9 { bundle_id, group_id } => {
                write!(f, "{bundle_id} does not declare app group {group_id} in its entitlements")
            }
            Self::NotMember9 { bundle_id, group_id } => {
                write!(f, "{bundle_id} is not a member of {group_id}")
            }
            Self::AlreadyMember9 { bundle_id, group_id } => {
                write!(f, "{bundle_id} is already a member of {group_id}")
            }
            Self::EmptyPath9 => write!(f, "empty path in app group container"),
            Self::PathEscape9(path) => {
                write!(f, "path escapes the app group container: {path}")
            }
            Self::InvalidPath9 { path, detail } => {
                write!(f, "invalid container path {path}: {detail}")
            }
            Self::ReservedPath9(path) => {
                write!(f, "path uses the reserved temp-file prefix: {path}")
            }
            Self::Store9(detail) => write!(f, "app group store error: {detail}"),
        }
    }
}

impl std::error::Error for AppGroupRefusal9 {}

impl From<AppGroupRefusal9> for EnvError {
    fn from(refusal: AppGroupRefusal9) -> Self {
        EnvError::InvalidState(refusal.to_string())
    }
}

fn valid_label9(label: &str) -> bool {
    !label.is_empty()
        && label.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && label.chars().last().is_some_and(|c| c.is_ascii_alphanumeric())
        && label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Validate an app-group identifier: the `group.` prefix
/// plus dot-separated labels. Stricter than the round 4
/// shape check, which it also has to pass.
pub fn validate_app_group_id9(group_id: &str) -> Result<(), AppGroupRefusal9> {
    let invalid = |detail: &str| AppGroupRefusal9::InvalidGroupId9 {
        group_id: group_id.to_string(),
        detail: detail.to_string(),
    };
    if !app_group_id_is_valid4(group_id) {
        return Err(invalid("missing group. prefix or bad label characters"));
    }
    let rest = group_id.strip_prefix("group.").expect("checked above");
    if rest.split('.').any(|label| !valid_label9(label)) {
        return Err(invalid("labels must start and end alphanumeric"));
    }
    if group_id.len() > 255 {
        return Err(invalid("identifier is longer than 255 characters"));
    }
    Ok(())
}

/// Validate a bundle identifier: at least two
/// dot-separated labels.
pub fn validate_bundle_id9(bundle_id: &str) -> Result<(), AppGroupRefusal9> {
    let invalid = |detail: &str| AppGroupRefusal9::InvalidBundleId9 {
        bundle_id: bundle_id.to_string(),
        detail: detail.to_string(),
    };
    let labels: Vec<&str> = bundle_id.split('.').collect();
    if labels.len() < 2 {
        return Err(invalid("bundle id needs at least two dot-separated labels"));
    }
    if labels.iter().any(|label| !valid_label9(label)) {
        return Err(invalid("labels must start and end alphanumeric"));
    }
    Ok(())
}

/// Validate a container-relative file path before it
/// reaches the store: no absolute paths, no `..`, no dot
/// segments, no backslashes, no reserved temp prefix.
pub fn validate_container_path9(path: &str) -> Result<(), AppGroupRefusal9> {
    if path.is_empty() {
        return Err(AppGroupRefusal9::EmptyPath9);
    }
    if path.contains('\0') {
        return Err(AppGroupRefusal9::InvalidPath9 {
            path: path.to_string(),
            detail: "path contains a NUL byte".to_string(),
        });
    }
    if path.contains('\\') {
        return Err(AppGroupRefusal9::InvalidPath9 {
            path: path.to_string(),
            detail: "backslashes are not path separators here".to_string(),
        });
    }
    if path.ends_with('/') {
        return Err(AppGroupRefusal9::InvalidPath9 {
            path: path.to_string(),
            detail: "path names a directory, not a file".to_string(),
        });
    }
    let mut saw_normal = false;
    for component in Path::new(path).components() {
        match component {
            Component::Normal(part) => {
                saw_normal = true;
                let part = part.to_string_lossy();
                if part.starts_with(".tmp-") {
                    return Err(AppGroupRefusal9::ReservedPath9(path.to_string()));
                }
            }
            Component::CurDir => {
                return Err(AppGroupRefusal9::InvalidPath9 {
                    path: path.to_string(),
                    detail: "dot segments are not allowed".to_string(),
                });
            }
            _ => return Err(AppGroupRefusal9::PathEscape9(path.to_string())),
        }
    }
    if !saw_normal {
        return Err(AppGroupRefusal9::EmptyPath9);
    }
    Ok(())
}

/// One recorded sharing event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SharingEvent9 {
    EntitlementsDeclared9 { groups: Vec<String> },
    GroupRegistered9 { members: Vec<String> },
    MemberAdded9,
    MemberRemoved9,
    Written9 { path: String, size: u64 },
    Read9 { path: String, found: bool },
    Deleted9 { path: String, existed: bool },
    Listed9 { count: usize },
    Denied9 { operation: &'static str, reason: String },
}

/// One sharing journal line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharingJournalEntry9 {
    pub sequence: u64,
    pub group_id: String,
    pub bundle_id: String,
    pub event: SharingEvent9,
}

/// Files one member can see in one group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberVisibility9 {
    pub bundle_id: String,
    pub files: Vec<String>,
}

/// The sharing picture for one group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupAudit9 {
    pub group_id: String,
    pub members: Vec<String>,
    /// Every file in the container, sorted.
    pub files: Vec<String>,
    /// Files visible to each member with access. Group
    /// containers are shared whole, so every member with
    /// access sees every file.
    pub member_visibility: Vec<MemberVisibility9>,
    /// Bundles entitled to the group that cannot access
    /// it (not members, or membership without a current
    /// entitlement).
    pub members_with_no_access: Vec<String>,
    /// Files exist but no member can reach them.
    pub orphaned: bool,
}

/// The sharing picture for every registered group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharingAudit9 {
    pub groups: Vec<GroupAudit9>,
    pub total_files: usize,
    pub orphaned_files: usize,
}

/// Entitlement- and membership-gated sharing over the
/// real `AppGroupStore4`.
#[derive(Debug)]
pub struct AppGroupSharing9 {
    root: PathBuf,
    store: AppGroupStore4,
    entitlements: HashMap<String, Vec<String>>,
    /// Registered groups with their members, in
    /// registration order. Mirrors the store registry;
    /// removal rebuilds the registry from this list.
    groups: Vec<(String, Vec<String>)>,
    journal: Vec<SharingJournalEntry9>,
}

impl AppGroupSharing9 {
    pub fn new(root: PathBuf) -> Self {
        Self {
            store: AppGroupStore4::new(root.clone(), AppGroupRegistry4::new()),
            root,
            entitlements: HashMap::new(),
            groups: Vec::new(),
            journal: Vec::new(),
        }
    }

    pub fn root9(&self) -> &Path {
        &self.root
    }

    fn record9(&mut self, group_id: &str, bundle_id: &str, event: SharingEvent9) {
        self.journal.push(SharingJournalEntry9 {
            sequence: self.journal.len() as u64 + 1,
            group_id: group_id.to_string(),
            bundle_id: bundle_id.to_string(),
            event,
        });
    }

    fn deny9(
        &mut self,
        group_id: &str,
        bundle_id: &str,
        operation: &'static str,
        refusal: AppGroupRefusal9,
    ) -> AppGroupRefusal9 {
        self.record9(
            group_id,
            bundle_id,
            SharingEvent9::Denied9 {
                operation,
                reason: refusal.to_string(),
            },
        );
        refusal
    }

    /// Declare (or replace) the app groups a bundle lists
    /// in its entitlements. Replacing with a shorter list
    /// revokes access even for current members.
    pub fn declare_entitlements9(
        &mut self,
        bundle_id: &str,
        groups: &[&str],
    ) -> Result<(), AppGroupRefusal9> {
        validate_bundle_id9(bundle_id)?;
        let mut declared: Vec<String> = Vec::new();
        for group in groups {
            validate_app_group_id9(group)?;
            if !declared.iter().any(|g| g == group) {
                declared.push(group.to_string());
            }
        }
        self.entitlements
            .insert(bundle_id.to_string(), declared.clone());
        self.record9(
            "",
            bundle_id,
            SharingEvent9::EntitlementsDeclared9 { groups: declared },
        );
        Ok(())
    }

    pub fn entitled_groups9(&self, bundle_id: &str) -> Vec<String> {
        self.entitlements.get(bundle_id).cloned().unwrap_or_default()
    }

    pub fn is_entitled9(&self, bundle_id: &str, group_id: &str) -> bool {
        self.entitlements
            .get(bundle_id)
            .map(|groups| groups.iter().any(|g| g == group_id))
            .unwrap_or(false)
    }

    pub fn is_member9(&self, bundle_id: &str, group_id: &str) -> bool {
        self.store.registry().is_member(group_id, bundle_id)
    }

    pub fn members9(&self, group_id: &str) -> Vec<String> {
        self.store
            .registry()
            .members(group_id)
            .iter()
            .map(|m| m.to_string())
            .collect()
    }

    pub fn group_ids9(&self) -> Vec<String> {
        self.groups.iter().map(|(g, _)| g.clone()).collect()
    }

    /// Access needs both: membership and a current
    /// entitlement declaration.
    pub fn can_access9(&self, bundle_id: &str, group_id: &str) -> bool {
        self.is_member9(bundle_id, group_id) && self.is_entitled9(bundle_id, group_id)
    }

    fn group_index9(&self, group_id: &str) -> Option<usize> {
        self.groups.iter().position(|(g, _)| g == group_id)
    }

    fn require_access9(
        &self,
        group_id: &str,
        bundle_id: &str,
    ) -> Result<(), AppGroupRefusal9> {
        if self.group_index9(group_id).is_none() {
            return Err(AppGroupRefusal9::UnknownGroup9(group_id.to_string()));
        }
        if !self.is_member9(bundle_id, group_id) {
            return Err(AppGroupRefusal9::NotMember9 {
                bundle_id: bundle_id.to_string(),
                group_id: group_id.to_string(),
            });
        }
        if !self.is_entitled9(bundle_id, group_id) {
            return Err(AppGroupRefusal9::NotEntitled9 {
                bundle_id: bundle_id.to_string(),
                group_id: group_id.to_string(),
            });
        }
        Ok(())
    }

    /// Register a group. Every member must already
    /// declare the group in its entitlements; one
    /// unentitled member refuses the whole registration.
    pub fn register_group9(
        &mut self,
        group_id: &str,
        members: &[&str],
    ) -> Result<(), AppGroupRefusal9> {
        validate_app_group_id9(group_id)
            .map_err(|r| self.deny9(group_id, "", "register_group", r))?;
        if self.group_index9(group_id).is_some() {
            let refusal = AppGroupRefusal9::GroupAlreadyRegistered9(group_id.to_string());
            return Err(self.deny9(group_id, "", "register_group", refusal));
        }
        let mut deduped: Vec<String> = Vec::new();
        for member in members {
            validate_bundle_id9(member)
                .map_err(|r| self.deny9(group_id, member, "register_group", r))?;
            if !self.is_entitled9(member, group_id) {
                let refusal = AppGroupRefusal9::NotEntitled9 {
                    bundle_id: member.to_string(),
                    group_id: group_id.to_string(),
                };
                return Err(self.deny9(group_id, member, "register_group", refusal));
            }
            if !deduped.iter().any(|m| m == member) {
                deduped.push(member.to_string());
            }
        }
        let refs: Vec<&str> = deduped.iter().map(|m| m.as_str()).collect();
        self.store
            .registry_mut()
            .register_group(group_id, &refs)
            .map_err(|e| AppGroupRefusal9::Store9(e.to_string()))?;
        self.groups.push((group_id.to_string(), deduped.clone()));
        self.record9(
            group_id,
            "",
            SharingEvent9::GroupRegistered9 { members: deduped },
        );
        Ok(())
    }

    /// Add a member. The bundle must be entitled; access
    /// starts immediately, including to existing files.
    pub fn add_member9(
        &mut self,
        group_id: &str,
        bundle_id: &str,
    ) -> Result<(), AppGroupRefusal9> {
        validate_bundle_id9(bundle_id)
            .map_err(|r| self.deny9(group_id, bundle_id, "add_member", r))?;
        let Some(index) = self.group_index9(group_id) else {
            let refusal = AppGroupRefusal9::UnknownGroup9(group_id.to_string());
            return Err(self.deny9(group_id, bundle_id, "add_member", refusal));
        };
        if !self.is_entitled9(bundle_id, group_id) {
            let refusal = AppGroupRefusal9::NotEntitled9 {
                bundle_id: bundle_id.to_string(),
                group_id: group_id.to_string(),
            };
            return Err(self.deny9(group_id, bundle_id, "add_member", refusal));
        }
        if self.is_member9(bundle_id, group_id) {
            let refusal = AppGroupRefusal9::AlreadyMember9 {
                bundle_id: bundle_id.to_string(),
                group_id: group_id.to_string(),
            };
            return Err(self.deny9(group_id, bundle_id, "add_member", refusal));
        }
        self.store
            .registry_mut()
            .add_member(group_id, bundle_id)
            .map_err(|e| AppGroupRefusal9::Store9(e.to_string()))?;
        self.groups[index].1.push(bundle_id.to_string());
        self.record9(group_id, bundle_id, SharingEvent9::MemberAdded9);
        Ok(())
    }

    /// Remove a member. Access ends immediately; the
    /// group's files stay for the remaining members.
    pub fn remove_member9(
        &mut self,
        group_id: &str,
        bundle_id: &str,
    ) -> Result<(), AppGroupRefusal9> {
        let Some(index) = self.group_index9(group_id) else {
            let refusal = AppGroupRefusal9::UnknownGroup9(group_id.to_string());
            return Err(self.deny9(group_id, bundle_id, "remove_member", refusal));
        };
        if !self.is_member9(bundle_id, group_id) {
            let refusal = AppGroupRefusal9::NotMember9 {
                bundle_id: bundle_id.to_string(),
                group_id: group_id.to_string(),
            };
            return Err(self.deny9(group_id, bundle_id, "remove_member", refusal));
        }
        self.groups[index].1.retain(|m| m != bundle_id);
        self.rebuild_registry9();
        self.record9(group_id, bundle_id, SharingEvent9::MemberRemoved9);
        Ok(())
    }

    /// The round 4 registry has no removal; rebuild it
    /// from the mirrored group list and swap it in. The
    /// files on disk are untouched.
    fn rebuild_registry9(&mut self) {
        let mut registry = AppGroupRegistry4::new();
        for (group_id, members) in &self.groups {
            let refs: Vec<&str> = members.iter().map(|m| m.as_str()).collect();
            let _ = registry.register_group(group_id, &refs);
        }
        *self.store.registry_mut() = registry;
    }

    /// Atomically write through the real store.
    pub fn write9(
        &mut self,
        group_id: &str,
        bundle_id: &str,
        relative: &str,
        bytes: &[u8],
    ) -> Result<(), AppGroupRefusal9> {
        if let Err(refusal) = self.require_access9(group_id, bundle_id) {
            return Err(self.deny9(group_id, bundle_id, "write", refusal));
        }
        if let Err(refusal) = validate_container_path9(relative) {
            return Err(self.deny9(group_id, bundle_id, "write", refusal));
        }
        self.store
            .write(group_id, bundle_id, relative, bytes)
            .map_err(|e| AppGroupRefusal9::Store9(e.to_string()))?;
        self.record9(
            group_id,
            bundle_id,
            SharingEvent9::Written9 {
                path: relative.to_string(),
                size: bytes.len() as u64,
            },
        );
        Ok(())
    }

    pub fn read9(
        &mut self,
        group_id: &str,
        bundle_id: &str,
        relative: &str,
    ) -> Result<Option<Vec<u8>>, AppGroupRefusal9> {
        if let Err(refusal) = self.require_access9(group_id, bundle_id) {
            return Err(self.deny9(group_id, bundle_id, "read", refusal));
        }
        if let Err(refusal) = validate_container_path9(relative) {
            return Err(self.deny9(group_id, bundle_id, "read", refusal));
        }
        let found = self
            .store
            .read(group_id, bundle_id, relative)
            .map_err(|e| AppGroupRefusal9::Store9(e.to_string()))?;
        self.record9(
            group_id,
            bundle_id,
            SharingEvent9::Read9 {
                path: relative.to_string(),
                found: found.is_some(),
            },
        );
        Ok(found)
    }

    pub fn list9(
        &mut self,
        group_id: &str,
        bundle_id: &str,
    ) -> Result<Vec<GroupFile4>, AppGroupRefusal9> {
        if let Err(refusal) = self.require_access9(group_id, bundle_id) {
            return Err(self.deny9(group_id, bundle_id, "list", refusal));
        }
        let files = self
            .store
            .list(group_id, bundle_id)
            .map_err(|e| AppGroupRefusal9::Store9(e.to_string()))?;
        self.record9(
            group_id,
            bundle_id,
            SharingEvent9::Listed9 { count: files.len() },
        );
        Ok(files)
    }

    pub fn delete9(
        &mut self,
        group_id: &str,
        bundle_id: &str,
        relative: &str,
    ) -> Result<bool, AppGroupRefusal9> {
        if let Err(refusal) = self.require_access9(group_id, bundle_id) {
            return Err(self.deny9(group_id, bundle_id, "delete", refusal));
        }
        if let Err(refusal) = validate_container_path9(relative) {
            return Err(self.deny9(group_id, bundle_id, "delete", refusal));
        }
        let existed = self
            .store
            .delete(group_id, bundle_id, relative)
            .map_err(|e| AppGroupRefusal9::Store9(e.to_string()))?;
        self.record9(
            group_id,
            bundle_id,
            SharingEvent9::Deleted9 {
                path: relative.to_string(),
                existed,
            },
        );
        Ok(existed)
    }

    /// Every file a bundle can see, grouped by group.
    pub fn visible_files9(&self, bundle_id: &str) -> Vec<(String, Vec<String>)> {
        let mut out = Vec::new();
        for (group_id, _) in &self.groups {
            if self.can_access9(bundle_id, group_id) {
                out.push((group_id.clone(), self.scan_group_files9(group_id)));
            }
        }
        out
    }

    /// System-level file scan of one container. Used by
    /// the audit, which must report files even when no
    /// member remains to list them.
    fn scan_group_files9(&self, group_id: &str) -> Vec<String> {
        let dir = self.root.join(group_id);
        let mut out = Vec::new();
        if dir.exists() {
            scan_files9(&dir, &dir, &mut out);
        }
        out.sort();
        out
    }

    /// Audit every group: files, per-member visibility,
    /// entitled bundles with no access, and orphans.
    pub fn audit9(&self) -> SharingAudit9 {
        let mut groups = Vec::new();
        let mut total_files = 0;
        let mut orphaned_files = 0;
        for (group_id, members) in &self.groups {
            let files = self.scan_group_files9(group_id);
            total_files += files.len();
            let member_visibility: Vec<MemberVisibility9> = members
                .iter()
                .filter(|m| self.can_access9(m, group_id))
                .map(|m| MemberVisibility9 {
                    bundle_id: m.clone(),
                    files: files.clone(),
                })
                .collect();
            let orphaned = !files.is_empty() && member_visibility.is_empty();
            if orphaned {
                orphaned_files += files.len();
            }
            let mut no_access: Vec<String> = self
                .entitlements
                .iter()
                .filter(|(bundle, declared)| {
                    declared.iter().any(|g| g == group_id)
                        && !self.can_access9(bundle, group_id)
                })
                .map(|(bundle, _)| bundle.clone())
                .collect();
            for member in members {
                if !self.can_access9(member, group_id) && !no_access.contains(member) {
                    no_access.push(member.clone());
                }
            }
            no_access.sort();
            groups.push(GroupAudit9 {
                group_id: group_id.clone(),
                members: members.clone(),
                files,
                member_visibility,
                members_with_no_access: no_access,
                orphaned,
            });
        }
        SharingAudit9 {
            groups,
            total_files,
            orphaned_files,
        }
    }

    pub fn journal9(&self) -> &[SharingJournalEntry9] {
        &self.journal
    }

    pub fn denied_count9(&self) -> usize {
        self.journal
            .iter()
            .filter(|e| matches!(e.event, SharingEvent9::Denied9 { .. }))
            .count()
    }
}

fn scan_files9(base: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            scan_files9(base, &path, out);
        } else {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with(".tmp-") {
                continue;
            }
            let relative = path
                .strip_prefix(base)
                .unwrap_or(&path)
                .components()
                .map(|c| c.as_os_str().to_string_lossy().to_string())
                .collect::<Vec<_>>()
                .join("/");
            out.push(relative);
        }
    }
}

// ---------------------------------------------------------------------
// Keychain access-group resolution
// ---------------------------------------------------------------------

/// The entitlement token that expands to the team prefix.
pub const APP_IDENTIFIER_PREFIX_TOKEN9: &str = "$(AppIdentifierPrefix)";
/// The team-identifier spelling of the same token.
pub const TEAM_IDENTIFIER_PREFIX_TOKEN9: &str = "$(TeamIdentifierPrefix)";

/// Why a keychain operation was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeychainRefusal9 {
    InvalidTeamPrefix9(String),
    InvalidBundleId9(String),
    InvalidAccessGroup9 { group: String, detail: String },
    ForeignTeamPrefix9 { group: String, team_prefix: String },
    NotEntitled9 { bundle_id: String, group: String },
    DuplicateItem9 { group: String, service: String, account: String },
    ItemNotFound9 { service: String, account: String },
    EmptyService9,
    EmptyAccount9,
}

impl KeychainRefusal9 {
    pub fn reason9(&self) -> &'static str {
        match self {
            Self::InvalidTeamPrefix9(_) => "invalid-team-prefix",
            Self::InvalidBundleId9(_) => "invalid-bundle-id",
            Self::InvalidAccessGroup9 { .. } => "invalid-access-group",
            Self::ForeignTeamPrefix9 { .. } => "foreign-team-prefix",
            Self::NotEntitled9 { .. } => "not-entitled",
            Self::DuplicateItem9 { .. } => "duplicate-item",
            Self::ItemNotFound9 { .. } => "item-not-found",
            Self::EmptyService9 => "empty-service",
            Self::EmptyAccount9 => "empty-account",
        }
    }

    /// Whether this refusal is an entitlement denial (as
    /// opposed to a lookup miss).
    pub fn is_denial9(&self) -> bool {
        !matches!(self, Self::ItemNotFound9 { .. })
    }
}

impl fmt::Display for KeychainRefusal9 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTeamPrefix9(prefix) => {
                write!(f, "invalid team prefix {prefix}: expected 10 uppercase alphanumeric characters")
            }
            Self::InvalidBundleId9(bundle_id) => write!(f, "invalid bundle id {bundle_id}"),
            Self::InvalidAccessGroup9 { group, detail } => {
                write!(f, "invalid keychain access group {group}: {detail}")
            }
            Self::ForeignTeamPrefix9 { group, team_prefix } => {
                write!(f, "access group {group} is not under team prefix {team_prefix}")
            }
            Self::NotEntitled9 { bundle_id, group } => {
                write!(f, "{bundle_id} is not entitled to keychain access group {group}")
            }
            Self::DuplicateItem9 { group, service, account } => {
                write!(f, "duplicate keychain item {service}/{account} in {group}")
            }
            Self::ItemNotFound9 { service, account } => {
                write!(f, "no keychain item {service}/{account} in the searched groups")
            }
            Self::EmptyService9 => write!(f, "keychain service is empty"),
            Self::EmptyAccount9 => write!(f, "keychain account is empty"),
        }
    }
}

impl std::error::Error for KeychainRefusal9 {}

impl From<KeychainRefusal9> for EnvError {
    fn from(refusal: KeychainRefusal9) -> Self {
        EnvError::InvalidState(refusal.to_string())
    }
}

/// Validate a team prefix (`AppIdentifierPrefix` without
/// its trailing dot): 10 uppercase alphanumeric
/// characters.
pub fn validate_team_prefix9(team_prefix: &str) -> Result<(), KeychainRefusal9> {
    if team_prefix.len() == 10
        && team_prefix
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        Ok(())
    } else {
        Err(KeychainRefusal9::InvalidTeamPrefix9(team_prefix.to_string()))
    }
}

/// Validate an expanded access group under a team
/// prefix: `<TEAM>.<label>.<label>...` with at least two
/// labels after the prefix and no wildcards.
pub fn validate_access_group9(group: &str, team_prefix: &str) -> Result<(), KeychainRefusal9> {
    validate_team_prefix9(team_prefix)?;
    let invalid = |detail: &str| KeychainRefusal9::InvalidAccessGroup9 {
        group: group.to_string(),
        detail: detail.to_string(),
    };
    let Some(rest) = group.strip_prefix(&format!("{team_prefix}.")) else {
        return Err(KeychainRefusal9::ForeignTeamPrefix9 {
            group: group.to_string(),
            team_prefix: team_prefix.to_string(),
        });
    };
    let labels: Vec<&str> = rest.split('.').collect();
    if labels.len() < 2 {
        return Err(invalid("access group needs at least two labels after the team prefix"));
    }
    if labels.iter().any(|label| !valid_label9(label)) {
        return Err(invalid("labels must start and end alphanumeric, no wildcards"));
    }
    Ok(())
}

/// Expand an entitlement access-group string: a leading
/// `$(AppIdentifierPrefix)` (or `$(TeamIdentifierPrefix)`)
/// becomes `<TEAM>.`; a literal group passes through.
/// The result is validated under the team prefix.
pub fn expand_access_group9(raw: &str, team_prefix: &str) -> Result<String, KeychainRefusal9> {
    validate_team_prefix9(team_prefix)?;
    let expanded = if let Some(rest) = raw.strip_prefix(APP_IDENTIFIER_PREFIX_TOKEN9) {
        format!("{team_prefix}.{}", rest.trim_start_matches('.'))
    } else if let Some(rest) = raw.strip_prefix(TEAM_IDENTIFIER_PREFIX_TOKEN9) {
        format!("{team_prefix}.{}", rest.trim_start_matches('.'))
    } else if raw.contains(APP_IDENTIFIER_PREFIX_TOKEN9)
        || raw.contains(TEAM_IDENTIFIER_PREFIX_TOKEN9)
    {
        return Err(KeychainRefusal9::InvalidAccessGroup9 {
            group: raw.to_string(),
            detail: "the prefix token is only valid at the start".to_string(),
        });
    } else {
        raw.to_string()
    };
    validate_access_group9(&expanded, team_prefix)?;
    Ok(expanded)
}

/// One app's keychain identity: bundle id, team prefix,
/// and its entitled access groups after expansion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppIdentity9 {
    pub bundle_id: String,
    pub team_prefix: String,
    entitled_groups: Vec<String>,
}

impl AppIdentity9 {
    /// Build an identity from raw entitlement strings.
    /// Every group is expanded and validated; one bad
    /// group refuses the identity.
    pub fn new9(
        bundle_id: &str,
        team_prefix: &str,
        raw_access_groups: &[&str],
    ) -> Result<Self, KeychainRefusal9> {
        validate_bundle_id9(bundle_id)
            .map_err(|_| KeychainRefusal9::InvalidBundleId9(bundle_id.to_string()))?;
        validate_team_prefix9(team_prefix)?;
        let mut entitled_groups: Vec<String> = Vec::new();
        for raw in raw_access_groups {
            let expanded = expand_access_group9(raw, team_prefix)?;
            if !entitled_groups.contains(&expanded) {
                entitled_groups.push(expanded);
            }
        }
        Ok(Self {
            bundle_id: bundle_id.to_string(),
            team_prefix: team_prefix.to_string(),
            entitled_groups,
        })
    }

    /// The app-identifier group used when no access
    /// groups are declared.
    pub fn app_identifier_group9(&self) -> String {
        format!("{}.{}", self.team_prefix, self.bundle_id)
    }

    /// The default group: the first entitled group, or
    /// the app identifier when none is declared.
    pub fn default_group9(&self) -> String {
        self.entitled_groups
            .first()
            .cloned()
            .unwrap_or_else(|| self.app_identifier_group9())
    }

    /// Groups this identity may touch, in search order.
    pub fn searchable_groups9(&self) -> Vec<String> {
        if self.entitled_groups.is_empty() {
            vec![self.app_identifier_group9()]
        } else {
            self.entitled_groups.clone()
        }
    }

    pub fn entitled_groups9(&self) -> &[String] {
        &self.entitled_groups
    }

    pub fn is_entitled_to9(&self, group: &str) -> bool {
        self.searchable_groups9().iter().any(|g| g == group)
    }

    /// Resolve a requested group: `None` means the
    /// default; `Some` is expanded, validated, and
    /// checked against the entitlements.
    pub fn resolve_group9(
        &self,
        requested: Option<&str>,
    ) -> Result<String, KeychainRefusal9> {
        match requested {
            None => Ok(self.default_group9()),
            Some(raw) => {
                let expanded = expand_access_group9(raw, &self.team_prefix)?;
                if self.is_entitled_to9(&expanded) {
                    Ok(expanded)
                } else {
                    Err(KeychainRefusal9::NotEntitled9 {
                        bundle_id: self.bundle_id.clone(),
                        group: expanded,
                    })
                }
            }
        }
    }
}

/// A keychain operation kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeychainOp9 {
    Add9,
    Update9,
    Query9,
    Delete9,
}

impl KeychainOp9 {
    pub fn name9(&self) -> &'static str {
        match self {
            Self::Add9 => "add",
            Self::Update9 => "update",
            Self::Query9 => "query",
            Self::Delete9 => "delete",
        }
    }
}

/// One stored keychain item. Values are test bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeychainItem9 {
    pub access_group: String,
    pub service: String,
    pub account: String,
    pub value: Vec<u8>,
    pub created_by: String,
    pub updated_by: String,
}

/// One recorded keychain operation, allowed or refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeychainJournalEntry9 {
    pub sequence: u64,
    pub bundle_id: String,
    pub operation: KeychainOp9,
    pub service: String,
    pub account: String,
    /// The resolved group, when resolution succeeded.
    pub access_group: Option<String>,
    /// True when entitlement checks passed (a lookup
    /// miss still counts as allowed).
    pub allowed: bool,
    pub reason: Option<String>,
}

/// Keychain items behind access-group entitlements.
#[derive(Debug, Default)]
pub struct KeychainStore9 {
    items: Vec<KeychainItem9>,
    journal: Vec<KeychainJournalEntry9>,
}

impl KeychainStore9 {
    pub fn new() -> Self {
        Self::default()
    }

    fn record9(
        &mut self,
        identity: &AppIdentity9,
        operation: KeychainOp9,
        service: &str,
        account: &str,
        access_group: Option<String>,
        allowed: bool,
        reason: Option<String>,
    ) {
        self.journal.push(KeychainJournalEntry9 {
            sequence: self.journal.len() as u64 + 1,
            bundle_id: identity.bundle_id.clone(),
            operation,
            service: service.to_string(),
            account: account.to_string(),
            access_group,
            allowed,
            reason,
        });
    }

    fn check_names9(
        &mut self,
        identity: &AppIdentity9,
        operation: KeychainOp9,
        service: &str,
        account: &str,
    ) -> Result<(), KeychainRefusal9> {
        let refusal = if service.is_empty() {
            Some(KeychainRefusal9::EmptyService9)
        } else if account.is_empty() {
            Some(KeychainRefusal9::EmptyAccount9)
        } else {
            None
        };
        match refusal {
            Some(refusal) => {
                self.record9(
                    identity,
                    operation,
                    service,
                    account,
                    None,
                    false,
                    Some(refusal.to_string()),
                );
                Err(refusal)
            }
            None => Ok(()),
        }
    }

    fn resolve_or_record9(
        &mut self,
        identity: &AppIdentity9,
        operation: KeychainOp9,
        service: &str,
        account: &str,
        group: Option<&str>,
    ) -> Result<String, KeychainRefusal9> {
        match identity.resolve_group9(group) {
            Ok(resolved) => Ok(resolved),
            Err(refusal) => {
                self.record9(
                    identity,
                    operation,
                    service,
                    account,
                    None,
                    false,
                    Some(refusal.to_string()),
                );
                Err(refusal)
            }
        }
    }

    fn find_index9(&self, group: &str, service: &str, account: &str) -> Option<usize> {
        self.items.iter().position(|item| {
            item.access_group == group && item.service == service && item.account == account
        })
    }

    /// Add an item. The group must be entitled; adding
    /// over an existing item is a duplicate refusal.
    pub fn add9(
        &mut self,
        identity: &AppIdentity9,
        service: &str,
        account: &str,
        value: &[u8],
        group: Option<&str>,
    ) -> Result<KeychainItem9, KeychainRefusal9> {
        self.check_names9(identity, KeychainOp9::Add9, service, account)?;
        let group = self.resolve_or_record9(identity, KeychainOp9::Add9, service, account, group)?;
        if self.find_index9(&group, service, account).is_some() {
            let refusal = KeychainRefusal9::DuplicateItem9 {
                group: group.clone(),
                service: service.to_string(),
                account: account.to_string(),
            };
            self.record9(
                identity,
                KeychainOp9::Add9,
                service,
                account,
                Some(group),
                false,
                Some(refusal.to_string()),
            );
            return Err(refusal);
        }
        let item = KeychainItem9 {
            access_group: group.clone(),
            service: service.to_string(),
            account: account.to_string(),
            value: value.to_vec(),
            created_by: identity.bundle_id.clone(),
            updated_by: identity.bundle_id.clone(),
        };
        self.items.push(item.clone());
        self.record9(identity, KeychainOp9::Add9, service, account, Some(group), true, None);
        Ok(item)
    }

    /// Update an existing item's value.
    pub fn update9(
        &mut self,
        identity: &AppIdentity9,
        service: &str,
        account: &str,
        value: &[u8],
        group: Option<&str>,
    ) -> Result<KeychainItem9, KeychainRefusal9> {
        self.check_names9(identity, KeychainOp9::Update9, service, account)?;
        let group =
            self.resolve_or_record9(identity, KeychainOp9::Update9, service, account, group)?;
        let Some(index) = self.find_index9(&group, service, account) else {
            let refusal = KeychainRefusal9::ItemNotFound9 {
                service: service.to_string(),
                account: account.to_string(),
            };
            self.record9(
                identity,
                KeychainOp9::Update9,
                service,
                account,
                Some(group),
                true,
                Some(refusal.to_string()),
            );
            return Err(refusal);
        };
        self.items[index].value = value.to_vec();
        self.items[index].updated_by = identity.bundle_id.clone();
        let item = self.items[index].clone();
        self.record9(identity, KeychainOp9::Update9, service, account, Some(group), true, None);
        Ok(item)
    }

    /// Query an item. With no group, every entitled
    /// group is searched in order (default first); with
    /// a group, that group must be entitled.
    pub fn query9(
        &mut self,
        identity: &AppIdentity9,
        service: &str,
        account: &str,
        group: Option<&str>,
    ) -> Result<KeychainItem9, KeychainRefusal9> {
        self.check_names9(identity, KeychainOp9::Query9, service, account)?;
        let groups = match group {
            Some(_) => vec![self.resolve_or_record9(
                identity,
                KeychainOp9::Query9,
                service,
                account,
                group,
            )?],
            None => identity.searchable_groups9(),
        };
        for candidate in &groups {
            if let Some(index) = self.find_index9(candidate, service, account) {
                let item = self.items[index].clone();
                self.record9(
                    identity,
                    KeychainOp9::Query9,
                    service,
                    account,
                    Some(candidate.clone()),
                    true,
                    None,
                );
                return Ok(item);
            }
        }
        let refusal = KeychainRefusal9::ItemNotFound9 {
            service: service.to_string(),
            account: account.to_string(),
        };
        self.record9(
            identity,
            KeychainOp9::Query9,
            service,
            account,
            None,
            true,
            Some(refusal.to_string()),
        );
        Err(refusal)
    }

    /// Delete an item and return it.
    pub fn delete9(
        &mut self,
        identity: &AppIdentity9,
        service: &str,
        account: &str,
        group: Option<&str>,
    ) -> Result<KeychainItem9, KeychainRefusal9> {
        self.check_names9(identity, KeychainOp9::Delete9, service, account)?;
        let group =
            self.resolve_or_record9(identity, KeychainOp9::Delete9, service, account, group)?;
        let Some(index) = self.find_index9(&group, service, account) else {
            let refusal = KeychainRefusal9::ItemNotFound9 {
                service: service.to_string(),
                account: account.to_string(),
            };
            self.record9(
                identity,
                KeychainOp9::Delete9,
                service,
                account,
                Some(group),
                true,
                Some(refusal.to_string()),
            );
            return Err(refusal);
        };
        let item = self.items.remove(index);
        self.record9(identity, KeychainOp9::Delete9, service, account, Some(group), true, None);
        Ok(item)
    }

    /// Every item an identity can see, sorted by group,
    /// service, account.
    pub fn items_visible_to9(&self, identity: &AppIdentity9) -> Vec<KeychainItem9> {
        let mut out: Vec<KeychainItem9> = self
            .items
            .iter()
            .filter(|item| identity.is_entitled_to9(&item.access_group))
            .cloned()
            .collect();
        out.sort_by(|a, b| {
            a.access_group
                .cmp(&b.access_group)
                .then(a.service.cmp(&b.service))
                .then(a.account.cmp(&b.account))
        });
        out
    }

    pub fn item_count9(&self) -> usize {
        self.items.len()
    }

    pub fn journal9(&self) -> &[KeychainJournalEntry9] {
        &self.journal
    }

    /// Operations refused on entitlement or validation
    /// grounds, with their reasons in the journal.
    pub fn denied_operations9(&self) -> Vec<&KeychainJournalEntry9> {
        self.journal.iter().filter(|e| !e.allowed).collect()
    }
}

// ---------------------------------------------------------------------
// Background-task expiration handling
// ---------------------------------------------------------------------

/// Where one background task stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BgTaskState9 {
    /// Within budget, warning not yet issued.
    Running9,
    /// Warning issued; the deadline is ahead.
    Warned9,
    /// Deadline passed: the expiration handler is due
    /// and the grace window is running.
    HandlerDue9,
    /// Ended by the app, before the deadline or in grace.
    Ended9,
    /// Still live when grace ran out.
    ForceEnded9,
}

impl BgTaskState9 {
    pub fn is_live9(&self) -> bool {
        matches!(self, Self::Running9 | Self::Warned9 | Self::HandlerDue9)
    }
}

/// One background task and its expiration accounting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BgTaskRecord9 {
    pub id: u64,
    pub name: String,
    pub began_at: u64,
    pub budget_secs: u64,
    pub warn_before_secs: u64,
    pub grace_secs: u64,
    pub warn_at: u64,
    pub deadline: u64,
    pub grace_end: u64,
    pub state: BgTaskState9,
    pub warned_at: Option<u64>,
    pub handler_due_at: Option<u64>,
    pub ended_at: Option<u64>,
    pub grace_used_secs: u64,
    /// Seconds the clock ran past the grace end before
    /// the force-end was observed.
    pub overrun_secs: u64,
    pub ended_before_expiration: bool,
}

/// One journaled background-task event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BgEvent9 {
    Began9 {
        budget_secs: u64,
        warn_at: u64,
        deadline: u64,
        grace_end: u64,
    },
    Warning9 {
        secs_remaining: u64,
    },
    HandlerDue9,
    Ended9 {
        in_grace: bool,
        grace_used_secs: u64,
    },
    ForceEnded9 {
        overrun_secs: u64,
    },
    EndRefused9 {
        reason: String,
    },
}

impl BgEvent9 {
    pub fn name9(&self) -> &'static str {
        match self {
            Self::Began9 { .. } => "began",
            Self::Warning9 { .. } => "warning",
            Self::HandlerDue9 => "handler-due",
            Self::Ended9 { .. } => "ended",
            Self::ForceEnded9 { .. } => "force-ended",
            Self::EndRefused9 { .. } => "end-refused",
        }
    }
}

/// One journal line: sequence, instant, task, event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BgJournalEntry9 {
    pub sequence: u64,
    pub at: u64,
    pub task_id: u64,
    pub event: BgEvent9,
}

/// How an accepted `end9` landed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BgEndOutcome9 {
    /// Ended before the deadline; the warning (if not
    /// yet issued) and the handler are cancelled.
    EndedBeforeExpiration9 { warned: bool },
    /// Ended inside the grace window after the handler
    /// came due.
    EndedInGrace9 { grace_used_secs: u64 },
}

/// Why a background-task operation was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BgRefusal9 {
    UnknownTask9(u64),
    DuplicateEnd9(u64),
    AlreadyForceEnded9(u64),
    InvalidBudget9,
    InvalidWarning9 { warn_before_secs: u64, budget_secs: u64 },
    InvalidName9,
}

impl BgRefusal9 {
    pub fn reason9(&self) -> &'static str {
        match self {
            Self::UnknownTask9(_) => "unknown-task",
            Self::DuplicateEnd9(_) => "duplicate-end",
            Self::AlreadyForceEnded9(_) => "already-force-ended",
            Self::InvalidBudget9 => "invalid-budget",
            Self::InvalidWarning9 { .. } => "invalid-warning",
            Self::InvalidName9 => "invalid-name",
        }
    }
}

impl fmt::Display for BgRefusal9 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownTask9(id) => write!(f, "unknown background task {id}"),
            Self::DuplicateEnd9(id) => write!(f, "background task {id} already ended"),
            Self::AlreadyForceEnded9(id) => {
                write!(f, "background task {id} was already force-ended")
            }
            Self::InvalidBudget9 => write!(f, "background task budget must be positive"),
            Self::InvalidWarning9 { warn_before_secs, budget_secs } => write!(
                f,
                "warning threshold {warn_before_secs}s must be between 1 and the {budget_secs}s budget"
            ),
            Self::InvalidName9 => write!(f, "background task name is empty"),
        }
    }
}

impl std::error::Error for BgRefusal9 {}

impl From<BgRefusal9> for EnvError {
    fn from(refusal: BgRefusal9) -> Self {
        EnvError::InvalidState(refusal.to_string())
    }
}

/// Background tasks with expiration warnings, handlers,
/// grace windows, and force-end accounting, on a
/// caller-driven clock.
#[derive(Debug, Default)]
pub struct BgExpirationManager9 {
    now: u64,
    next_id: u64,
    tasks: Vec<BgTaskRecord9>,
    journal: Vec<BgJournalEntry9>,
}

impl BgExpirationManager9 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn now9(&self) -> u64 {
        self.now
    }

    fn record9(&mut self, at: u64, task_id: u64, event: BgEvent9) -> BgJournalEntry9 {
        let entry = BgJournalEntry9 {
            sequence: self.journal.len() as u64 + 1,
            at,
            task_id,
            event,
        };
        self.journal.push(entry.clone());
        entry
    }

    /// Begin a task: it warns `warn_before_secs` before
    /// its deadline, the handler comes due at the
    /// deadline, and grace runs `grace_secs` past it.
    pub fn begin9(
        &mut self,
        name: &str,
        budget_secs: u64,
        warn_before_secs: u64,
        grace_secs: u64,
    ) -> Result<u64, BgRefusal9> {
        if name.is_empty() {
            return Err(BgRefusal9::InvalidName9);
        }
        if budget_secs == 0 {
            return Err(BgRefusal9::InvalidBudget9);
        }
        if warn_before_secs == 0 || warn_before_secs >= budget_secs {
            return Err(BgRefusal9::InvalidWarning9 {
                warn_before_secs,
                budget_secs,
            });
        }
        self.next_id += 1;
        let id = self.next_id;
        let deadline = self.now + budget_secs;
        let task = BgTaskRecord9 {
            id,
            name: name.to_string(),
            began_at: self.now,
            budget_secs,
            warn_before_secs,
            grace_secs,
            warn_at: deadline - warn_before_secs,
            deadline,
            grace_end: deadline + grace_secs,
            state: BgTaskState9::Running9,
            warned_at: None,
            handler_due_at: None,
            ended_at: None,
            grace_used_secs: 0,
            overrun_secs: 0,
            ended_before_expiration: false,
        };
        let began = BgEvent9::Began9 {
            budget_secs,
            warn_at: task.warn_at,
            deadline: task.deadline,
            grace_end: task.grace_end,
        };
        let now = self.now;
        self.tasks.push(task);
        self.record9(now, id, began);
        Ok(id)
    }

    /// Begin a task with the budget a `BgTaskKind6`
    /// carries (30s app refresh, 600s processing).
    pub fn begin_with_kind9(
        &mut self,
        name: &str,
        kind: BgTaskKind6,
        warn_before_secs: u64,
        grace_secs: u64,
    ) -> Result<u64, BgRefusal9> {
        self.begin9(
            name,
            kind.expiration_budget_secs() as u64,
            warn_before_secs,
            grace_secs,
        )
    }

    /// End a task now. Ending before the deadline cancels
    /// the pending warning and handler; ending in grace
    /// records the grace used. A second end, an end
    /// after force-end, and an unknown id are refused
    /// and journaled.
    pub fn end9(&mut self, id: u64) -> Result<BgEndOutcome9, BgRefusal9> {
        let now = self.now;
        let Some(index) = self.tasks.iter().position(|t| t.id == id) else {
            let refusal = BgRefusal9::UnknownTask9(id);
            self.record9(
                now,
                id,
                BgEvent9::EndRefused9 {
                    reason: refusal.to_string(),
                },
            );
            return Err(refusal);
        };
        let outcome = match self.tasks[index].state {
            BgTaskState9::Ended9 => {
                let refusal = BgRefusal9::DuplicateEnd9(id);
                self.record9(
                    now,
                    id,
                    BgEvent9::EndRefused9 {
                        reason: refusal.to_string(),
                    },
                );
                return Err(refusal);
            }
            BgTaskState9::ForceEnded9 => {
                let refusal = BgRefusal9::AlreadyForceEnded9(id);
                self.record9(
                    now,
                    id,
                    BgEvent9::EndRefused9 {
                        reason: refusal.to_string(),
                    },
                );
                return Err(refusal);
            }
            BgTaskState9::Running9 => BgEndOutcome9::EndedBeforeExpiration9 { warned: false },
            BgTaskState9::Warned9 => BgEndOutcome9::EndedBeforeExpiration9 { warned: true },
            BgTaskState9::HandlerDue9 => BgEndOutcome9::EndedInGrace9 {
                grace_used_secs: now.saturating_sub(self.tasks[index].deadline),
            },
        };
        let (in_grace, grace_used) = match outcome {
            BgEndOutcome9::EndedBeforeExpiration9 { .. } => (false, 0),
            BgEndOutcome9::EndedInGrace9 { grace_used_secs } => (true, grace_used_secs),
        };
        let task = &mut self.tasks[index];
        task.state = BgTaskState9::Ended9;
        task.ended_at = Some(now);
        task.grace_used_secs = grace_used;
        task.ended_before_expiration = !in_grace;
        self.record9(
            now,
            id,
            BgEvent9::Ended9 {
                in_grace,
                grace_used_secs: grace_used,
            },
        );
        Ok(outcome)
    }

    /// Move the clock to `to` (never backwards) and
    /// return the journal entries the move produced.
    /// Events fire at their scheduled instants, ordered
    /// by instant, then phase (warning, handler,
    /// force-end), then deadline, then task id — so
    /// tasks expire in deadline order and a handler is
    /// always due before its force-end.
    pub fn advance_to9(&mut self, to: u64) -> Vec<BgJournalEntry9> {
        let to = to.max(self.now);
        #[derive(Clone, Copy)]
        enum Planned9 {
            Warning,
            HandlerDue,
            ForceEnd,
        }
        // (at, phase, deadline, id, planned)
        let mut planned: Vec<(u64, u8, u64, u64, Planned9)> = Vec::new();
        for task in &self.tasks {
            let mut state = task.state;
            if state == BgTaskState9::Running9 && to >= task.warn_at {
                planned.push((task.warn_at, 0, task.deadline, task.id, Planned9::Warning));
                state = BgTaskState9::Warned9;
            }
            if state == BgTaskState9::Warned9 && to >= task.deadline {
                planned.push((task.deadline, 1, task.deadline, task.id, Planned9::HandlerDue));
                state = BgTaskState9::HandlerDue9;
            }
            if state == BgTaskState9::HandlerDue9 && to >= task.grace_end {
                planned.push((task.grace_end, 2, task.deadline, task.id, Planned9::ForceEnd));
            }
        }
        planned.sort_by_key(|(at, phase, deadline, id, _)| (*at, *phase, *deadline, *id));
        self.now = to;
        let mut produced = Vec::new();
        for (at, _, _, id, action) in planned {
            let Some(index) = self.tasks.iter().position(|t| t.id == id) else {
                continue;
            };
            let event = match action {
                Planned9::Warning => {
                    let task = &mut self.tasks[index];
                    task.state = BgTaskState9::Warned9;
                    task.warned_at = Some(at);
                    BgEvent9::Warning9 {
                        secs_remaining: task.deadline - at,
                    }
                }
                Planned9::HandlerDue => {
                    let task = &mut self.tasks[index];
                    task.state = BgTaskState9::HandlerDue9;
                    task.handler_due_at = Some(at);
                    BgEvent9::HandlerDue9
                }
                Planned9::ForceEnd => {
                    let task = &mut self.tasks[index];
                    let overrun = to - task.grace_end;
                    task.state = BgTaskState9::ForceEnded9;
                    task.grace_used_secs = task.grace_secs;
                    task.overrun_secs = overrun;
                    task.ended_at = Some(task.grace_end);
                    BgEvent9::ForceEnded9 {
                        overrun_secs: overrun,
                    }
                }
            };
            produced.push(self.record9(at, id, event));
        }
        produced
    }

    pub fn advance_by9(&mut self, secs: u64) -> Vec<BgJournalEntry9> {
        self.advance_to9(self.now + secs)
    }

    pub fn task9(&self, id: u64) -> Option<&BgTaskRecord9> {
        self.tasks.iter().find(|t| t.id == id)
    }

    pub fn tasks9(&self) -> &[BgTaskRecord9] {
        &self.tasks
    }

    pub fn journal9(&self) -> &[BgJournalEntry9] {
        &self.journal
    }

    pub fn live_count9(&self) -> usize {
        self.tasks.iter().filter(|t| t.state.is_live9()).count()
    }

    pub fn warned_count9(&self) -> usize {
        self.journal
            .iter()
            .filter(|e| matches!(e.event, BgEvent9::Warning9 { .. }))
            .count()
    }

    pub fn handler_due_count9(&self) -> usize {
        self.journal
            .iter()
            .filter(|e| matches!(e.event, BgEvent9::HandlerDue9))
            .count()
    }

    pub fn force_ended_count9(&self) -> usize {
        self.tasks
            .iter()
            .filter(|t| t.state == BgTaskState9::ForceEnded9)
            .count()
    }

    pub fn total_overrun_secs9(&self) -> u64 {
        self.tasks.iter().map(|t| t.overrun_secs).sum()
    }

    pub fn total_grace_used_secs9(&self) -> u64 {
        self.tasks.iter().map(|t| t.grace_used_secs).sum()
    }

    /// Seconds until the deadline for a live task
    /// (negative once the handler is due).
    pub fn time_remaining9(&self, id: u64) -> Option<i64> {
        self.task9(id)
            .filter(|t| t.state.is_live9())
            .map(|t| t.deadline as i64 - self.now as i64)
    }

    pub fn grace_remaining9(&self, id: u64) -> Option<u64> {
        self.task9(id)
            .filter(|t| t.state == BgTaskState9::HandlerDue9)
            .map(|t| t.grace_end.saturating_sub(self.now))
    }

    /// The next instant at which any live task warns,
    /// comes due, or force-ends.
    pub fn next_event_at9(&self) -> Option<u64> {
        self.tasks
            .iter()
            .filter(|t| t.state.is_live9())
            .map(|t| match t.state {
                BgTaskState9::Running9 => t.warn_at,
                BgTaskState9::Warned9 => t.deadline,
                _ => t.grace_end,
            })
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    // -----------------------------------------------------------------
    // Scene lifecycle
    // -----------------------------------------------------------------

    #[test]
    fn scene_full_cycle_journal_and_app_level() {
        let mut coordinator = SceneCoordinator9::new();
        assert_eq!(coordinator.app_level_state9(), AppLevelState9::NoScenes9);
        let scene = coordinator.create_scene9(SceneRole::WindowApplication, "Default");
        assert_eq!(coordinator.app_level_state9(), AppLevelState9::NotLaunched9);
        assert_eq!(coordinator.state9(&scene), Some(SceneState::Unattached));

        coordinator.connect9(&scene).unwrap();
        assert_eq!(coordinator.state9(&scene), Some(SceneState::ForegroundInactive));
        assert_eq!(coordinator.app_level_state9(), AppLevelState9::ForegroundInactive9);
        assert_eq!(coordinator.application_state9(), ApplicationState::Inactive);

        coordinator.did_become_active9(&scene).unwrap();
        assert_eq!(coordinator.app_level_state9(), AppLevelState9::ForegroundActive9);
        assert_eq!(coordinator.application_state9(), ApplicationState::Active);

        coordinator.will_resign_active9(&scene).unwrap();
        coordinator.did_enter_background9(&scene).unwrap();
        assert_eq!(coordinator.app_level_state9(), AppLevelState9::Background9);
        assert_eq!(coordinator.application_state9(), ApplicationState::Background);

        coordinator.will_enter_foreground9(&scene).unwrap();
        coordinator.did_become_active9(&scene).unwrap();
        coordinator.will_resign_active9(&scene).unwrap();
        coordinator.did_enter_background9(&scene).unwrap();
        coordinator.disconnect9(&scene).unwrap();
        let snapshot = coordinator.destroy9(&scene).unwrap();
        assert!(snapshot.destroyed);
        assert_eq!(snapshot.state, SceneState::Disconnected);
        assert!(snapshot.connected_once);
        assert_eq!(coordinator.app_level_state9(), AppLevelState9::NoScenes9);

        let callbacks: Vec<&str> = coordinator.journal9().iter().map(|t| t.callback).collect();
        assert_eq!(
            callbacks,
            vec![
                "scene(_:willConnectTo:options:)",
                "sceneDidBecomeActive(_:)",
                "sceneWillResignActive(_:)",
                "sceneDidEnterBackground(_:)",
                "sceneWillEnterForeground(_:)",
                "sceneDidBecomeActive(_:)",
                "sceneWillResignActive(_:)",
                "sceneDidEnterBackground(_:)",
                "sceneDidDisconnect(_:)",
                "application(_:didDiscardSceneSessions:)",
            ]
        );
        assert_eq!(coordinator.accepted_transition_count9(), 10);
        let sequences: Vec<u64> = coordinator.journal9().iter().map(|t| t.sequence).collect();
        assert_eq!(sequences, (1..=10).collect::<Vec<_>>());
        // Each entry records the app level after its step.
        assert_eq!(
            coordinator.journal9()[3].app_level_after,
            AppLevelState9::Background9
        );
    }

    #[test]
    fn scene_illegal_transitions_refused_and_state_unchanged() {
        let mut coordinator = SceneCoordinator9::new();
        let scene = coordinator.create_scene9(SceneRole::WindowApplication, "Default");
        // Become active before connecting.
        let refusal = coordinator.did_become_active9(&scene).unwrap_err();
        assert_eq!(refusal.reason9(), "illegal-transition");
        assert!(matches!(
            refusal,
            SceneRefusal9::IllegalTransition9 {
                event: SceneEvent9::DidBecomeActive9,
                from: SceneState::Unattached,
                ..
            }
        ));
        assert_eq!(coordinator.state9(&scene), Some(SceneState::Unattached));
        assert_eq!(coordinator.accepted_transition_count9(), 0);

        coordinator.connect9(&scene).unwrap();
        coordinator.did_become_active9(&scene).unwrap();
        // Backgrounding an active scene without resigning.
        assert!(matches!(
            coordinator.did_enter_background9(&scene),
            Err(SceneRefusal9::IllegalTransition9 {
                event: SceneEvent9::DidEnterBackground9,
                from: SceneState::ForegroundActive,
                ..
            })
        ));
        // Destroy and disconnect from active are illegal too.
        assert!(coordinator.destroy9(&scene).is_err());
        assert!(coordinator.disconnect9(&scene).is_err());
        assert!(coordinator.will_enter_foreground9(&scene).is_err());
        assert_eq!(coordinator.state9(&scene), Some(SceneState::ForegroundActive));
        assert_eq!(coordinator.accepted_transition_count9(), 2);
        assert_eq!(coordinator.refused_transition_count9(), 5);
        // Unknown scene.
        assert!(matches!(
            coordinator.connect9("scene-99"),
            Err(SceneRefusal9::UnknownScene9(_))
        ));
        // Double connect.
        assert!(coordinator.connect9(&scene).is_err());
        assert_eq!(coordinator.state9(&scene), Some(SceneState::ForegroundActive));
    }

    #[test]
    fn scene_single_active_policy_refuses_second_activation() {
        let mut coordinator = SceneCoordinator9::new();
        assert_eq!(coordinator.policy9(), SceneFocusPolicy9::SingleActive9);
        let first = coordinator.create_scene9(SceneRole::WindowApplication, "Default");
        let second = coordinator.create_scene9(SceneRole::WindowApplication, "Default");
        coordinator.connect9(&first).unwrap();
        coordinator.connect9(&second).unwrap();
        coordinator.did_become_active9(&first).unwrap();
        let refusal = coordinator.did_become_active9(&second).unwrap_err();
        assert_eq!(refusal.reason9(), "another-scene-active");
        assert!(matches!(
            refusal,
            SceneRefusal9::AnotherSceneActive9 { ref active_scene_id, .. }
                if active_scene_id == &first
        ));
        assert_eq!(coordinator.state9(&second), Some(SceneState::ForegroundInactive));
        assert_eq!(coordinator.active_scene_ids9(), vec![first.clone()]);
        // Once the first resigns, the second may activate.
        coordinator.will_resign_active9(&first).unwrap();
        coordinator.did_become_active9(&second).unwrap();
        assert_eq!(coordinator.active_scene_ids9(), vec![second]);
    }

    #[test]
    fn scene_multi_window_policy_allows_two_active() {
        let mut coordinator = SceneCoordinator9::with_policy9(SceneFocusPolicy9::MultiWindow9);
        let first = coordinator.create_scene9(SceneRole::WindowApplication, "Default");
        let second = coordinator.create_scene9(SceneRole::WindowExternalDisplay, "External");
        for scene in [&first, &second] {
            coordinator.connect9(scene).unwrap();
            coordinator.did_become_active9(scene).unwrap();
        }
        assert_eq!(coordinator.active_scene_ids9().len(), 2);
        assert_eq!(coordinator.app_level_state9(), AppLevelState9::ForegroundActive9);
        assert_eq!(coordinator.scenes_in_state9(SceneState::ForegroundActive).len(), 2);
    }

    #[test]
    fn scene_app_level_derives_from_all_scenes() {
        let mut coordinator = SceneCoordinator9::new();
        let first = coordinator.create_scene9(SceneRole::WindowApplication, "Default");
        let second = coordinator.create_scene9(SceneRole::WindowApplication, "Default");
        coordinator.connect9(&first).unwrap();
        coordinator.connect9(&second).unwrap();
        // Second backgrounds; first keeps the app foreground.
        coordinator.did_enter_background9(&second).unwrap();
        assert_eq!(coordinator.app_level_state9(), AppLevelState9::ForegroundInactive9);
        // First backgrounds too: the app is backgrounded.
        coordinator.did_enter_background9(&first).unwrap();
        assert_eq!(coordinator.app_level_state9(), AppLevelState9::Background9);
        // First returns and activates.
        coordinator.will_enter_foreground9(&first).unwrap();
        assert_eq!(coordinator.app_level_state9(), AppLevelState9::ForegroundInactive9);
        coordinator.did_become_active9(&first).unwrap();
        assert_eq!(coordinator.app_level_state9(), AppLevelState9::ForegroundActive9);
        // Both disconnect: still background, not "no scenes".
        coordinator.will_resign_active9(&first).unwrap();
        coordinator.did_enter_background9(&first).unwrap();
        coordinator.disconnect9(&first).unwrap();
        coordinator.disconnect9(&second).unwrap();
        assert_eq!(coordinator.app_level_state9(), AppLevelState9::Background9);
        coordinator.destroy9(&first).unwrap();
        coordinator.destroy9(&second).unwrap();
        assert_eq!(coordinator.app_level_state9(), AppLevelState9::NoScenes9);
        assert_eq!(coordinator.live_scene_ids9().len(), 0);
    }

    #[test]
    fn scene_restoration_needs_identifier_and_right_moment() {
        let mut coordinator = SceneCoordinator9::new();
        let scene = coordinator.create_scene9(SceneRole::WindowApplication, "Default");
        coordinator.connect9(&scene).unwrap();
        // No identifier yet.
        assert!(matches!(
            coordinator.save_restoration9(&scene, vec![]),
            Err(SceneRefusal9::MissingRestorationIdentifier9(_))
        ));
        // Empty and duplicate identifiers are refused.
        assert!(matches!(
            coordinator.set_restoration_identifier9(&scene, "  "),
            Err(SceneRefusal9::EmptyRestorationIdentifier9)
        ));
        coordinator.set_restoration_identifier9(&scene, "main").unwrap();
        let other = coordinator.create_scene9(SceneRole::WindowApplication, "Default");
        assert!(matches!(
            coordinator.set_restoration_identifier9(&other, "main"),
            Err(SceneRefusal9::DuplicateRestorationIdentifier9 { .. })
        ));
        // Save while foreground-inactive, then activate:
        // restoring after activation is too late.
        coordinator
            .save_restoration9(
                &scene,
                vec![("selectedRow".to_string(), PlistValue::Integer(21))],
            )
            .unwrap();
        assert!(coordinator.has_saved_restoration9(&scene));
        coordinator.did_become_active9(&scene).unwrap();
        assert!(matches!(
            coordinator.restore_restoration9(&scene),
            Err(SceneRefusal9::RestorationTooLate9 { .. })
        ));
        // Background, disconnect, reconnect: restore works
        // in the foreground-inactive window.
        coordinator.will_resign_active9(&scene).unwrap();
        coordinator.did_enter_background9(&scene).unwrap();
        coordinator.disconnect9(&scene).unwrap();
        coordinator.connect9(&scene).unwrap();
        let values = coordinator.restore_restoration9(&scene).unwrap();
        assert_eq!(values, vec![("selectedRow".to_string(), PlistValue::Integer(21))]);
        assert_eq!(coordinator.snapshot9(&scene).unwrap().restored_count, 1);
        // Discard consumes the saved state.
        assert!(coordinator.discard_restoration9(&scene).unwrap());
        assert!(matches!(
            coordinator.restore_restoration9(&scene),
            Err(SceneRefusal9::NoSavedRestoration9(_))
        ));
        // A scene created with restoration validates up front.
        assert!(coordinator
            .create_scene_with_restoration9(SceneRole::WindowApplication, "Default", "main")
            .is_err());
        let third = coordinator
            .create_scene_with_restoration9(SceneRole::WindowApplication, "Default", "detail")
            .unwrap();
        assert_eq!(
            coordinator.session9(&third).unwrap().restoration_identifier.as_deref(),
            Some("detail")
        );
    }

    #[test]
    fn scene_destroy_is_terminal_and_reconnect_is_legal() {
        let mut coordinator = SceneCoordinator9::new();
        let scene = coordinator.create_scene9(SceneRole::WindowApplication, "Default");
        coordinator.connect9(&scene).unwrap();
        coordinator.did_enter_background9(&scene).unwrap();
        coordinator.disconnect9(&scene).unwrap();
        // A disconnected session can reconnect.
        coordinator.connect9(&scene).unwrap();
        assert_eq!(coordinator.state9(&scene), Some(SceneState::ForegroundInactive));
        coordinator.disconnect9(&scene).unwrap();
        coordinator.destroy9(&scene).unwrap();
        assert!(coordinator.session9(&scene).is_none());
        assert!(matches!(
            coordinator.connect9(&scene),
            Err(SceneRefusal9::AlreadyDestroyed9(_))
        ));
        assert!(matches!(
            coordinator.destroy9(&scene),
            Err(SceneRefusal9::AlreadyDestroyed9(_))
        ));
        assert_eq!(coordinator.journal_for9(&scene).len(), 6);
    }

    #[test]
    fn scene_twenty_one_accepted_transitions() {
        // The bridge-proof recipe: three scenes, seven
        // legal steps each, multi-window policy.
        let mut coordinator = SceneCoordinator9::with_policy9(SceneFocusPolicy9::MultiWindow9);
        let steps = [
            SceneEvent9::Connect9,
            SceneEvent9::DidBecomeActive9,
            SceneEvent9::WillResignActive9,
            SceneEvent9::DidEnterBackground9,
            SceneEvent9::WillEnterForeground9,
            SceneEvent9::DidBecomeActive9,
            SceneEvent9::WillResignActive9,
        ];
        for _ in 0..3 {
            let scene = coordinator.create_scene9(SceneRole::WindowApplication, "Default");
            for step in steps {
                coordinator.transition9(&scene, step).unwrap();
            }
        }
        assert_eq!(coordinator.accepted_transition_count9(), 21);
        assert_eq!(coordinator.journal9().len(), 21);
        assert_eq!(coordinator.refused_transition_count9(), 0);
        let sequences: Vec<u64> = coordinator.journal9().iter().map(|t| t.sequence).collect();
        assert_eq!(sequences, (1..=21).collect::<Vec<_>>());
        assert_eq!(coordinator.app_level_state9(), AppLevelState9::ForegroundInactive9);
    }

    // -----------------------------------------------------------------
    // App-group sharing
    // -----------------------------------------------------------------

    static TEMP_COUNTER9: AtomicU64 = AtomicU64::new(0);

    struct TempRoot9(PathBuf);

    impl TempRoot9 {
        fn new(name: &str) -> Self {
            let n = TEMP_COUNTER9.fetch_add(1, Ordering::SeqCst);
            let base = std::env::var_os("TMPDIR")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir);
            let root = base.join(format!(
                "ios-runtime-round9-{name}-{}-{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for TempRoot9 {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const GROUP9: &str = "group.com.spyboy.shared";
    const APP9: &str = "com.spyboy.app";
    const WIDGET9: &str = "com.spyboy.app.widget";
    const OUTSIDER9: &str = "com.other.app";

    fn sharing_with_group9(root: PathBuf) -> AppGroupSharing9 {
        let mut sharing = AppGroupSharing9::new(root);
        sharing.declare_entitlements9(APP9, &[GROUP9]).unwrap();
        sharing.declare_entitlements9(WIDGET9, &[GROUP9]).unwrap();
        sharing.declare_entitlements9(OUTSIDER9, &[GROUP9]).unwrap();
        sharing.register_group9(GROUP9, &[APP9, WIDGET9]).unwrap();
        sharing
    }

    #[test]
    fn app_group_id_and_bundle_validation() {
        assert!(validate_app_group_id9("group.com.spyboy.shared").is_ok());
        assert!(validate_app_group_id9("group.ABCDE12345.shared").is_ok());
        for bad in [
            "com.spyboy.shared",
            "group.",
            "group.com..shared",
            "group.com.spy boy",
            "group.-bad.shared",
            "group.com.shared-",
            "group.com.shared!",
            "",
        ] {
            let refusal = validate_app_group_id9(bad).unwrap_err();
            assert_eq!(refusal.reason9(), "invalid-group-id", "{bad}");
        }
        assert!(validate_bundle_id9("com.spyboy.app").is_ok());
        for bad in ["app", "com..app", "com.-app", ""] {
            assert_eq!(
                validate_bundle_id9(bad).unwrap_err().reason9(),
                "invalid-bundle-id",
                "{bad}"
            );
        }
    }

    #[test]
    fn app_group_registration_requires_entitlement() {
        let root = TempRoot9::new("register");
        let mut sharing = AppGroupSharing9::new(root.0.clone());
        sharing.declare_entitlements9(APP9, &[GROUP9]).unwrap();
        // The widget never declared the group.
        let refusal = sharing.register_group9(GROUP9, &[APP9, WIDGET9]).unwrap_err();
        assert_eq!(refusal.reason9(), "not-entitled");
        assert!(sharing.group_ids9().is_empty());
        sharing.declare_entitlements9(WIDGET9, &[GROUP9]).unwrap();
        sharing.register_group9(GROUP9, &[APP9, WIDGET9]).unwrap();
        assert_eq!(sharing.members9(GROUP9), vec![APP9, WIDGET9]);
        // Registering twice is refused.
        assert_eq!(
            sharing.register_group9(GROUP9, &[APP9]).unwrap_err().reason9(),
            "group-already-registered"
        );
        // Bad group id and bad entitlement declarations.
        assert!(sharing.register_group9("shared", &[APP9]).is_err());
        assert!(sharing.declare_entitlements9(APP9, &["shared"]).is_err());
        assert!(sharing.declare_entitlements9("app", &[GROUP9]).is_err());
    }

    #[test]
    fn app_group_members_share_files_through_real_store() {
        let root = TempRoot9::new("share");
        let mut sharing = sharing_with_group9(root.0.clone());
        sharing
            .write9(GROUP9, APP9, "state/counter.txt", b"41")
            .unwrap();
        // The file is really on disk in the container.
        let on_disk = root.0.join(GROUP9).join("state/counter.txt");
        assert_eq!(fs::read(&on_disk).unwrap(), b"41");
        // The other member reads it.
        assert_eq!(
            sharing.read9(GROUP9, WIDGET9, "state/counter.txt").unwrap(),
            Some(b"41".to_vec())
        );
        // An entitled non-member is refused both ways.
        assert_eq!(
            sharing.read9(GROUP9, OUTSIDER9, "state/counter.txt").unwrap_err().reason9(),
            "not-member"
        );
        assert_eq!(
            sharing.write9(GROUP9, OUTSIDER9, "x.txt", b"1").unwrap_err().reason9(),
            "not-member"
        );
        assert_eq!(sharing.denied_count9(), 2);
        // Unknown group.
        assert_eq!(
            sharing.read9("group.com.spyboy.nope", APP9, "x.txt").unwrap_err().reason9(),
            "unknown-group"
        );
        // Missing file reads as None, not an error.
        assert_eq!(sharing.read9(GROUP9, APP9, "missing.txt").unwrap(), None);
    }

    #[test]
    fn app_group_membership_changes_take_effect_immediately() {
        let root = TempRoot9::new("membership");
        let mut sharing = sharing_with_group9(root.0.clone());
        sharing.write9(GROUP9, APP9, "shared.txt", b"data").unwrap();
        // The outsider joins and can read existing files.
        sharing.add_member9(GROUP9, OUTSIDER9).unwrap();
        assert_eq!(
            sharing.read9(GROUP9, OUTSIDER9, "shared.txt").unwrap(),
            Some(b"data".to_vec())
        );
        // Duplicate add is refused.
        assert_eq!(
            sharing.add_member9(GROUP9, OUTSIDER9).unwrap_err().reason9(),
            "already-member"
        );
        // Removal revokes access at once; files remain.
        sharing.remove_member9(GROUP9, OUTSIDER9).unwrap();
        assert_eq!(
            sharing.read9(GROUP9, OUTSIDER9, "shared.txt").unwrap_err().reason9(),
            "not-member"
        );
        assert_eq!(
            sharing.read9(GROUP9, APP9, "shared.txt").unwrap(),
            Some(b"data".to_vec())
        );
        assert_eq!(
            sharing.remove_member9(GROUP9, OUTSIDER9).unwrap_err().reason9(),
            "not-member"
        );
        // Re-adding restores access.
        sharing.add_member9(GROUP9, OUTSIDER9).unwrap();
        assert!(sharing.can_access9(OUTSIDER9, GROUP9));
        // Revoking the entitlement blocks even a member.
        sharing.declare_entitlements9(OUTSIDER9, &[]).unwrap();
        assert!(sharing.is_member9(OUTSIDER9, GROUP9));
        assert!(!sharing.can_access9(OUTSIDER9, GROUP9));
        assert_eq!(
            sharing.read9(GROUP9, OUTSIDER9, "shared.txt").unwrap_err().reason9(),
            "not-entitled"
        );
        sharing.declare_entitlements9(OUTSIDER9, &[GROUP9]).unwrap();
        assert!(sharing.can_access9(OUTSIDER9, GROUP9));
    }

    #[test]
    fn app_group_paths_cannot_escape_the_container() {
        let root = TempRoot9::new("paths");
        let mut sharing = sharing_with_group9(root.0.clone());
        assert_eq!(
            sharing.write9(GROUP9, APP9, "../escape.txt", b"1").unwrap_err().reason9(),
            "path-escape"
        );
        assert_eq!(
            sharing.write9(GROUP9, APP9, "/abs.txt", b"1").unwrap_err().reason9(),
            "path-escape"
        );
        assert_eq!(
            sharing.write9(GROUP9, APP9, "a/../../b.txt", b"1").unwrap_err().reason9(),
            "path-escape"
        );
        assert_eq!(
            sharing.write9(GROUP9, APP9, "", b"1").unwrap_err().reason9(),
            "empty-path"
        );
        assert_eq!(
            sharing.write9(GROUP9, APP9, ".tmp-1-2", b"1").unwrap_err().reason9(),
            "reserved-path"
        );
        assert_eq!(
            sharing.write9(GROUP9, APP9, "a\\b.txt", b"1").unwrap_err().reason9(),
            "invalid-path"
        );
        assert_eq!(
            sharing.write9(GROUP9, APP9, "./x.txt", b"1").unwrap_err().reason9(),
            "invalid-path"
        );
        // Nothing landed outside or inside the container.
        assert!(!root.0.join("escape.txt").exists());
        assert!(sharing.list9(GROUP9, APP9).unwrap().is_empty());
        assert_eq!(sharing.denied_count9(), 7);
    }

    #[test]
    fn app_group_containers_are_isolated_per_group() {
        let root = TempRoot9::new("isolation");
        let other_group = "group.com.spyboy.other";
        let mut sharing = AppGroupSharing9::new(root.0.clone());
        sharing.declare_entitlements9(APP9, &[GROUP9, other_group]).unwrap();
        sharing.declare_entitlements9(WIDGET9, &[GROUP9]).unwrap();
        sharing.register_group9(GROUP9, &[APP9, WIDGET9]).unwrap();
        sharing.register_group9(other_group, &[APP9]).unwrap();
        sharing.write9(GROUP9, APP9, "same.txt", b"shared-group").unwrap();
        sharing.write9(other_group, APP9, "same.txt", b"other-group").unwrap();
        assert_eq!(
            sharing.read9(GROUP9, WIDGET9, "same.txt").unwrap(),
            Some(b"shared-group".to_vec())
        );
        assert_eq!(
            sharing.read9(other_group, APP9, "same.txt").unwrap(),
            Some(b"other-group".to_vec())
        );
        // The widget is not in the other group.
        assert_eq!(
            sharing.read9(other_group, WIDGET9, "same.txt").unwrap_err().reason9(),
            "not-member"
        );
        let visible = sharing.visible_files9(WIDGET9);
        assert_eq!(visible, vec![(GROUP9.to_string(), vec!["same.txt".to_string()])]);
    }

    #[test]
    fn app_group_atomic_overwrite_list_and_delete() {
        let root = TempRoot9::new("atomic");
        let mut sharing = sharing_with_group9(root.0.clone());
        sharing.write9(GROUP9, APP9, "b.txt", b"second").unwrap();
        sharing.write9(GROUP9, WIDGET9, "a.txt", b"first").unwrap();
        // Overwrite replaces atomically; the listing shows
        // one entry with the new size.
        sharing.write9(GROUP9, APP9, "a.txt", b"first-v2").unwrap();
        let listing = sharing.list9(GROUP9, APP9).unwrap();
        assert_eq!(listing.len(), 2);
        assert_eq!(listing[0].path, "a.txt");
        assert_eq!(listing[0].size, 8);
        assert_eq!(listing[1].path, "b.txt");
        assert_eq!(
            sharing.read9(GROUP9, WIDGET9, "a.txt").unwrap(),
            Some(b"first-v2".to_vec())
        );
        assert!(sharing.delete9(GROUP9, APP9, "a.txt").unwrap());
        assert!(!sharing.delete9(GROUP9, APP9, "a.txt").unwrap());
        assert_eq!(sharing.list9(GROUP9, APP9).unwrap().len(), 1);
    }

    #[test]
    fn app_group_audit_reports_visibility_and_orphans() {
        let root = TempRoot9::new("audit");
        let mut sharing = sharing_with_group9(root.0.clone());
        sharing.write9(GROUP9, APP9, "a.txt", b"1").unwrap();
        sharing.write9(GROUP9, WIDGET9, "dir/b.txt", b"22").unwrap();
        let audit = sharing.audit9();
        assert_eq!(audit.total_files, 2);
        assert_eq!(audit.orphaned_files, 0);
        let group = &audit.groups[0];
        assert_eq!(group.files, vec!["a.txt", "dir/b.txt"]);
        assert_eq!(group.member_visibility.len(), 2);
        for visibility in &group.member_visibility {
            assert_eq!(visibility.files, group.files);
        }
        // The outsider is entitled but not a member.
        assert_eq!(group.members_with_no_access, vec![OUTSIDER9.to_string()]);
        assert!(!group.orphaned);
        // Remove every member: the files are orphaned.
        sharing.remove_member9(GROUP9, APP9).unwrap();
        sharing.remove_member9(GROUP9, WIDGET9).unwrap();
        let audit = sharing.audit9();
        let group = &audit.groups[0];
        assert!(group.orphaned);
        assert_eq!(audit.orphaned_files, 2);
        assert!(group.member_visibility.is_empty());
        assert_eq!(group.files, vec!["a.txt", "dir/b.txt"]);
        assert_eq!(group.members_with_no_access.len(), 3);
    }

    // -----------------------------------------------------------------
    // Keychain access groups
    // -----------------------------------------------------------------

    const TEAM9: &str = "ABCDE12345";
    const SHARED_GROUP9: &str = "ABCDE12345.com.spyboy.shared";

    fn identity_a9() -> AppIdentity9 {
        AppIdentity9::new9(
            APP9,
            TEAM9,
            &[
                "$(AppIdentifierPrefix)com.spyboy.app",
                "$(AppIdentifierPrefix)com.spyboy.shared",
            ],
        )
        .unwrap()
    }

    fn identity_b9() -> AppIdentity9 {
        AppIdentity9::new9(
            WIDGET9,
            TEAM9,
            &[
                "$(AppIdentifierPrefix)com.spyboy.app.widget",
                "$(AppIdentifierPrefix)com.spyboy.shared",
            ],
        )
        .unwrap()
    }

    fn identity_c9() -> AppIdentity9 {
        AppIdentity9::new9(OUTSIDER9, TEAM9, &["$(AppIdentifierPrefix)com.other.app"]).unwrap()
    }

    #[test]
    fn keychain_prefix_expansion_and_validation() {
        assert_eq!(
            expand_access_group9("$(AppIdentifierPrefix)com.spyboy.shared", TEAM9).unwrap(),
            SHARED_GROUP9
        );
        assert_eq!(
            expand_access_group9("$(TeamIdentifierPrefix)com.spyboy.shared", TEAM9).unwrap(),
            SHARED_GROUP9
        );
        assert_eq!(
            expand_access_group9(SHARED_GROUP9, TEAM9).unwrap(),
            SHARED_GROUP9
        );
        // Token alone, token mid-string, foreign prefix,
        // one label, empty label, wildcard.
        assert_eq!(
            expand_access_group9("$(AppIdentifierPrefix)", TEAM9).unwrap_err().reason9(),
            "invalid-access-group"
        );
        assert_eq!(
            expand_access_group9("com.$(AppIdentifierPrefix)shared", TEAM9)
                .unwrap_err()
                .reason9(),
            "invalid-access-group"
        );
        assert_eq!(
            expand_access_group9("ZZZZZ99999.com.spyboy.shared", TEAM9)
                .unwrap_err()
                .reason9(),
            "foreign-team-prefix"
        );
        assert_eq!(
            expand_access_group9("ABCDE12345.shared", TEAM9).unwrap_err().reason9(),
            "invalid-access-group"
        );
        assert_eq!(
            expand_access_group9("ABCDE12345.com..shared", TEAM9).unwrap_err().reason9(),
            "invalid-access-group"
        );
        assert_eq!(
            expand_access_group9("ABCDE12345.com.*", TEAM9).unwrap_err().reason9(),
            "invalid-access-group"
        );
        // Team prefix shape.
        assert!(validate_team_prefix9(TEAM9).is_ok());
        assert_eq!(
            validate_team_prefix9("SHORT").unwrap_err().reason9(),
            "invalid-team-prefix"
        );
        assert_eq!(
            validate_team_prefix9("abcde12345").unwrap_err().reason9(),
            "invalid-team-prefix"
        );
        // A bad group refuses the whole identity.
        assert!(AppIdentity9::new9(APP9, TEAM9, &["$(AppIdentifierPrefix)shared"]).is_err());
        assert!(AppIdentity9::new9("app", TEAM9, &[]).is_err());
    }

    #[test]
    fn keychain_default_group_and_fallback() {
        let a = identity_a9();
        assert_eq!(a.default_group9(), "ABCDE12345.com.spyboy.app");
        assert_eq!(
            a.searchable_groups9(),
            vec!["ABCDE12345.com.spyboy.app", SHARED_GROUP9]
        );
        // No declared groups: the app identifier is the
        // default and the only searchable group.
        let bare = AppIdentity9::new9("com.spyboy.bare", TEAM9, &[]).unwrap();
        assert_eq!(bare.default_group9(), "ABCDE12345.com.spyboy.bare");
        assert_eq!(bare.searchable_groups9(), vec!["ABCDE12345.com.spyboy.bare"]);
        assert!(bare.is_entitled_to9("ABCDE12345.com.spyboy.bare"));
        assert!(!bare.is_entitled_to9(SHARED_GROUP9));
        // Resolution expands tokens and checks entitlement.
        assert_eq!(
            a.resolve_group9(Some("$(AppIdentifierPrefix)com.spyboy.shared")).unwrap(),
            SHARED_GROUP9
        );
        assert_eq!(a.resolve_group9(None).unwrap(), a.default_group9());
    }

    #[test]
    fn keychain_crud_in_default_group() {
        let mut store = KeychainStore9::new();
        let a = identity_a9();
        let item = store.add9(&a, "svc", "token", b"test-1", None).unwrap();
        assert_eq!(item.access_group, "ABCDE12345.com.spyboy.app");
        assert_eq!(item.created_by, APP9);
        assert_eq!(
            store.query9(&a, "svc", "token", None).unwrap().value,
            b"test-1".to_vec()
        );
        // Duplicate add, missing update.
        assert_eq!(
            store.add9(&a, "svc", "token", b"again", None).unwrap_err().reason9(),
            "duplicate-item"
        );
        assert_eq!(
            store.update9(&a, "svc", "missing", b"x", None).unwrap_err().reason9(),
            "item-not-found"
        );
        let updated = store.update9(&a, "svc", "token", b"test-2", None).unwrap();
        assert_eq!(updated.value, b"test-2".to_vec());
        // Empty names.
        assert_eq!(
            store.add9(&a, "", "token", b"x", None).unwrap_err().reason9(),
            "empty-service"
        );
        assert_eq!(
            store.add9(&a, "svc", "", b"x", None).unwrap_err().reason9(),
            "empty-account"
        );
        // Delete returns the item; afterwards it is gone.
        let deleted = store.delete9(&a, "svc", "token", None).unwrap();
        assert_eq!(deleted.value, b"test-2".to_vec());
        assert_eq!(
            store.query9(&a, "svc", "token", None).unwrap_err().reason9(),
            "item-not-found"
        );
        assert_eq!(
            store.delete9(&a, "svc", "token", None).unwrap_err().reason9(),
            "item-not-found"
        );
        assert_eq!(store.item_count9(), 0);
    }

    #[test]
    fn keychain_denied_operations_report_reasons() {
        let mut store = KeychainStore9::new();
        let c = identity_c9();
        // C is not entitled to the shared group.
        let refusal = store
            .add9(&c, "svc", "token", b"x", Some(SHARED_GROUP9))
            .unwrap_err();
        assert_eq!(refusal.reason9(), "not-entitled");
        assert!(refusal.is_denial9());
        assert_eq!(
            store.query9(&c, "svc", "token", Some(SHARED_GROUP9)).unwrap_err().reason9(),
            "not-entitled"
        );
        assert_eq!(
            store.delete9(&c, "svc", "token", Some(SHARED_GROUP9)).unwrap_err().reason9(),
            "not-entitled"
        );
        let denied = store.denied_operations9();
        assert_eq!(denied.len(), 3);
        assert!(denied
            .iter()
            .all(|e| e.reason.as_deref().is_some_and(|r| r.contains("not entitled"))));
        assert_eq!(denied[0].operation, KeychainOp9::Add9);
        assert_eq!(store.item_count9(), 0);
        // A lookup miss in entitled groups is not a denial.
        assert_eq!(
            store.query9(&c, "svc", "token", None).unwrap_err().reason9(),
            "item-not-found"
        );
        assert_eq!(store.denied_operations9().len(), 3);
    }

    #[test]
    fn keychain_shared_group_visibility_between_apps() {
        let mut store = KeychainStore9::new();
        let a = identity_a9();
        let b = identity_b9();
        let c = identity_c9();
        store
            .add9(&a, "svc", "shared-token", b"from-a", Some(SHARED_GROUP9))
            .unwrap();
        // B finds it through a search across its groups.
        let found = store.query9(&b, "svc", "shared-token", None).unwrap();
        assert_eq!(found.access_group, SHARED_GROUP9);
        assert_eq!(found.value, b"from-a".to_vec());
        // B updates it; A sees the new value.
        store
            .update9(&b, "svc", "shared-token", b"from-b", Some(SHARED_GROUP9))
            .unwrap();
        assert_eq!(
            store.query9(&a, "svc", "shared-token", Some(SHARED_GROUP9)).unwrap().value,
            b"from-b".to_vec()
        );
        // C searches its own groups and finds nothing;
        // naming the shared group is a denial.
        assert_eq!(
            store.query9(&c, "svc", "shared-token", None).unwrap_err().reason9(),
            "item-not-found"
        );
        assert_eq!(
            store.query9(&c, "svc", "shared-token", Some(SHARED_GROUP9)).unwrap_err().reason9(),
            "not-entitled"
        );
        // Visibility lists agree.
        assert_eq!(store.items_visible_to9(&a).len(), 1);
        assert_eq!(store.items_visible_to9(&b).len(), 1);
        assert_eq!(store.items_visible_to9(&c).len(), 0);
        // B deletes the shared item; A loses it too.
        store.delete9(&b, "svc", "shared-token", Some(SHARED_GROUP9)).unwrap();
        assert_eq!(
            store.query9(&a, "svc", "shared-token", None).unwrap_err().reason9(),
            "item-not-found"
        );
    }

    #[test]
    fn keychain_search_order_and_foreign_team() {
        let mut store = KeychainStore9::new();
        let a = identity_a9();
        // Same service/account in the default and shared
        // groups: the default (first entitled) wins a
        // group-less query.
        store.add9(&a, "svc", "token", b"own", None).unwrap();
        store
            .add9(&a, "svc", "token", b"shared", Some(SHARED_GROUP9))
            .unwrap();
        assert_eq!(
            store.query9(&a, "svc", "token", None).unwrap().value,
            b"own".to_vec()
        );
        assert_eq!(
            store.query9(&a, "svc", "token", Some(SHARED_GROUP9)).unwrap().value,
            b"shared".to_vec()
        );
        // A foreign team's identically named group is a
        // different group, and naming ours is refused.
        let foreign = AppIdentity9::new9(
            "com.spyboy.foreign",
            "ZZZZZ99999",
            &["$(AppIdentifierPrefix)com.spyboy.shared"],
        )
        .unwrap();
        assert_eq!(
            foreign.default_group9(),
            "ZZZZZ99999.com.spyboy.shared"
        );
        assert_eq!(
            store.query9(&foreign, "svc", "token", Some(SHARED_GROUP9)).unwrap_err().reason9(),
            "foreign-team-prefix"
        );
        assert_eq!(
            store.query9(&foreign, "svc", "token", None).unwrap_err().reason9(),
            "item-not-found"
        );
        assert_eq!(store.items_visible_to9(&foreign).len(), 0);
    }

    // -----------------------------------------------------------------
    // Background-task expiration
    // -----------------------------------------------------------------

    fn event_names9(entries: &[BgJournalEntry9]) -> Vec<&'static str> {
        entries.iter().map(|e| e.event.name9()).collect()
    }

    #[test]
    fn bg_begin_validation() {
        let mut manager = BgExpirationManager9::new();
        assert_eq!(
            manager.begin9("", 30, 5, 10).unwrap_err().reason9(),
            "invalid-name"
        );
        assert_eq!(
            manager.begin9("task", 0, 5, 10).unwrap_err().reason9(),
            "invalid-budget"
        );
        assert_eq!(
            manager.begin9("task", 30, 0, 10).unwrap_err().reason9(),
            "invalid-warning"
        );
        assert_eq!(
            manager.begin9("task", 30, 30, 10).unwrap_err().reason9(),
            "invalid-warning"
        );
        assert_eq!(manager.live_count9(), 0);
        assert!(manager.journal9().is_empty());
    }

    #[test]
    fn bg_warning_then_handler_then_grace_end() {
        let mut manager = BgExpirationManager9::new();
        let task = manager.begin9("upload", 30, 5, 10).unwrap();
        let record = manager.task9(task).unwrap();
        assert_eq!(record.warn_at, 25);
        assert_eq!(record.deadline, 30);
        assert_eq!(record.grace_end, 40);
        assert_eq!(manager.next_event_at9(), Some(25));
        // Nothing before the warning instant.
        assert!(manager.advance_to9(24).is_empty());
        let produced = manager.advance_to9(25);
        assert_eq!(event_names9(&produced), vec!["warning"]);
        assert_eq!(produced[0].at, 25);
        assert_eq!(
            produced[0].event,
            BgEvent9::Warning9 { secs_remaining: 5 }
        );
        assert_eq!(manager.task9(task).unwrap().state, BgTaskState9::Warned9);
        assert_eq!(manager.time_remaining9(task), Some(5));
        assert_eq!(manager.next_event_at9(), Some(30));
        // The warning fires exactly once.
        assert!(manager.advance_to9(29).is_empty());
        // The handler comes due at the deadline, once.
        let produced = manager.advance_to9(30);
        assert_eq!(event_names9(&produced), vec!["handler-due"]);
        assert_eq!(manager.task9(task).unwrap().state, BgTaskState9::HandlerDue9);
        assert_eq!(manager.grace_remaining9(task), Some(10));
        assert!(manager.advance_to9(35).is_empty());
        // Ending in grace records the grace used.
        assert_eq!(
            manager.end9(task).unwrap(),
            BgEndOutcome9::EndedInGrace9 { grace_used_secs: 5 }
        );
        assert_eq!(manager.task9(task).unwrap().state, BgTaskState9::Ended9);
        assert_eq!(manager.task9(task).unwrap().ended_at, Some(35));
        assert!(manager.advance_to9(100).is_empty());
        assert_eq!(manager.handler_due_count9(), 1);
        assert_eq!(manager.warned_count9(), 1);
        assert_eq!(
            event_names9(manager.journal9()),
            vec!["began", "warning", "handler-due", "ended"]
        );
    }

    #[test]
    fn bg_force_end_after_grace_with_overrun() {
        let mut manager = BgExpirationManager9::new();
        let task = manager.begin9("sync", 30, 5, 10).unwrap();
        let produced = manager.advance_to9(55);
        assert_eq!(
            event_names9(&produced),
            vec!["warning", "handler-due", "force-ended"]
        );
        assert_eq!(
            produced.iter().map(|e| e.at).collect::<Vec<_>>(),
            vec![25, 30, 40]
        );
        assert_eq!(
            produced[2].event,
            BgEvent9::ForceEnded9 { overrun_secs: 15 }
        );
        let record = manager.task9(task).unwrap();
        assert_eq!(record.state, BgTaskState9::ForceEnded9);
        assert_eq!(record.grace_used_secs, 10);
        assert_eq!(record.overrun_secs, 15);
        assert_eq!(record.ended_at, Some(40));
        assert_eq!(manager.force_ended_count9(), 1);
        assert_eq!(manager.total_overrun_secs9(), 15);
        assert_eq!(manager.total_grace_used_secs9(), 10);
        // Ending after force-end is refused and journaled.
        assert_eq!(
            manager.end9(task).unwrap_err().reason9(),
            "already-force-ended"
        );
        assert_eq!(manager.journal9().last().unwrap().event.name9(), "end-refused");
        // Nothing fires twice.
        assert!(manager.advance_to9(100).is_empty());
        assert_eq!(manager.handler_due_count9(), 1);
    }

    #[test]
    fn bg_end_before_expiration_cancels_warning_and_handler() {
        let mut manager = BgExpirationManager9::new();
        let early = manager.begin9("early", 30, 5, 10).unwrap();
        manager.advance_to9(10);
        assert_eq!(
            manager.end9(early).unwrap(),
            BgEndOutcome9::EndedBeforeExpiration9 { warned: false }
        );
        assert!(manager.task9(early).unwrap().ended_before_expiration);
        // A second task ends after its warning but before
        // the deadline: the handler is still cancelled.
        let warned = manager.begin9("warned", 30, 5, 10).unwrap();
        let produced = manager.advance_to9(35);
        assert_eq!(event_names9(&produced), vec!["warning"]);
        assert_eq!(
            manager.end9(warned).unwrap(),
            BgEndOutcome9::EndedBeforeExpiration9 { warned: true }
        );
        assert!(manager.advance_to9(200).is_empty());
        assert_eq!(manager.handler_due_count9(), 0);
        assert_eq!(manager.live_count9(), 0);
    }

    #[test]
    fn bg_duplicate_and_unknown_ends_refused() {
        let mut manager = BgExpirationManager9::new();
        let task = manager.begin9("quick", 30, 5, 10).unwrap();
        manager.end9(task).unwrap();
        assert_eq!(
            manager.end9(task).unwrap_err().reason9(),
            "duplicate-end"
        );
        assert_eq!(
            manager.end9(999).unwrap_err().reason9(),
            "unknown-task"
        );
        let refusals: Vec<&BgJournalEntry9> = manager
            .journal9()
            .iter()
            .filter(|e| e.event.name9() == "end-refused")
            .collect();
        assert_eq!(refusals.len(), 2);
        assert_eq!(manager.task9(task).unwrap().state, BgTaskState9::Ended9);
    }

    #[test]
    fn bg_multiple_tasks_expire_in_deadline_order() {
        let mut manager = BgExpirationManager9::new();
        let slow = manager.begin9("slow", 30, 2, 5).unwrap();
        let fast = manager.begin9("fast", 10, 2, 5).unwrap();
        let mid = manager.begin9("mid", 20, 2, 5).unwrap();
        let produced = manager.advance_to9(100);
        let handler_order: Vec<u64> = produced
            .iter()
            .filter(|e| e.event.name9() == "handler-due")
            .map(|e| e.task_id)
            .collect();
        assert_eq!(handler_order, vec![fast, mid, slow]);
        let force_order: Vec<u64> = produced
            .iter()
            .filter(|e| e.event.name9() == "force-ended")
            .map(|e| e.task_id)
            .collect();
        assert_eq!(force_order, vec![fast, mid, slow]);
        // Journal instants never go backwards.
        let times: Vec<u64> = produced.iter().map(|e| e.at).collect();
        assert!(times.windows(2).all(|w| w[1] >= w[0]));
        assert_eq!(manager.force_ended_count9(), 3);
        assert_eq!(manager.handler_due_count9(), 3);
        assert_eq!(manager.warned_count9(), 3);
    }

    #[test]
    fn bg_zero_grace_handler_precedes_force_end() {
        let mut manager = BgExpirationManager9::new();
        let task = manager.begin9("tight", 10, 3, 0).unwrap();
        let produced = manager.advance_to9(12);
        assert_eq!(
            event_names9(&produced),
            vec!["warning", "handler-due", "force-ended"]
        );
        assert_eq!(produced[1].at, 10);
        assert_eq!(produced[2].at, 10);
        assert_eq!(
            produced[2].event,
            BgEvent9::ForceEnded9 { overrun_secs: 2 }
        );
        assert_eq!(manager.task9(task).unwrap().grace_used_secs, 0);
    }

    #[test]
    fn bg_kind_budgets_and_clock_rules() {
        let mut manager = BgExpirationManager9::new();
        let refresh = manager
            .begin_with_kind9("refresh", BgTaskKind6::AppRefresh, 5, 5)
            .unwrap();
        assert_eq!(manager.task9(refresh).unwrap().deadline, 30);
        let processing = manager
            .begin_with_kind9(
                "process",
                BgTaskKind6::Processing {
                    requires_network: true,
                    requires_power: false,
                },
                60,
                30,
            )
            .unwrap();
        assert_eq!(manager.task9(processing).unwrap().deadline, 600);
        assert_eq!(manager.next_event_at9(), Some(25));
        // advance_by and a backwards advance_to.
        let produced = manager.advance_by9(25);
        assert_eq!(event_names9(&produced), vec!["warning"]);
        assert_eq!(manager.now9(), 25);
        assert!(manager.advance_to9(3).is_empty());
        assert_eq!(manager.now9(), 25);
        assert_eq!(manager.time_remaining9(refresh), Some(5));
        assert_eq!(manager.time_remaining9(999), None);
    }

    // -----------------------------------------------------------------
    // Cross-area composition
    // -----------------------------------------------------------------

    #[test]
    fn scene_backgrounding_then_bg_task_expiration() {
        let mut coordinator = SceneCoordinator9::new();
        let scene = coordinator.create_scene9(SceneRole::WindowApplication, "Default");
        coordinator.connect9(&scene).unwrap();
        coordinator.did_become_active9(&scene).unwrap();
        coordinator.will_resign_active9(&scene).unwrap();
        coordinator.did_enter_background9(&scene).unwrap();
        assert_eq!(coordinator.application_state9(), ApplicationState::Background);
        // Backgrounded: begin a task and let it warn and
        // come due, then foreground and end it in grace.
        let mut manager = BgExpirationManager9::new();
        let task = manager.begin9("finish-upload", 30, 5, 20).unwrap();
        let produced = manager.advance_to9(32);
        assert_eq!(event_names9(&produced), vec!["warning", "handler-due"]);
        coordinator.will_enter_foreground9(&scene).unwrap();
        coordinator.did_become_active9(&scene).unwrap();
        assert_eq!(
            manager.end9(task).unwrap(),
            BgEndOutcome9::EndedInGrace9 { grace_used_secs: 2 }
        );
        assert_eq!(coordinator.application_state9(), ApplicationState::Active);
        assert_eq!(coordinator.accepted_transition_count9(), 6);
    }
}
