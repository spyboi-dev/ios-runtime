//! UIScene sessions and state restoration.
//!
//! Milestone 30. A scene session is one window of the app: it
//! is created unattached, connects when its window appears,
//! moves between foreground and background, and is destroyed
//! when the window closes. State restoration saves a scene's
//! state under its restoration identifier so a later launch can
//! bring the scene back where it was.

use crate::plist::PlistValue;
use crate::EnvError;
use std::collections::HashMap;

/// Scene roles, matching `UISceneSession.Role`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneRole {
    WindowApplication,
    WindowExternalDisplay,
    CarTemplateApplication,
}

/// Scene lifecycle states, matching `UIScene.ActivationState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneState {
    Unattached,
    ForegroundInactive,
    ForegroundActive,
    Background,
    Disconnected,
}

/// One scene session.
#[derive(Debug, Clone)]
pub struct UISceneSession {
    pub id: String,
    pub role: SceneRole,
    pub state: SceneState,
    pub configuration_name: String,
    /// Restoration identifier, set when the scene opts into
    /// state restoration.
    pub restoration_identifier: Option<String>,
}

impl UISceneSession {
    pub fn is_active(&self) -> bool {
        self.state == SceneState::ForegroundActive
    }

    pub fn is_backgrounded(&self) -> bool {
        self.state == SceneState::Background
    }
}

/// Manages the app's scene sessions and their lifecycle log.
#[derive(Debug, Default)]
pub struct SceneManager {
    pub sessions: HashMap<String, UISceneSession>,
    pub log: Vec<String>,
    next_id: u64,
}

impl SceneManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a session. It starts unattached.
    pub fn create_session(&mut self, role: SceneRole, configuration_name: &str) -> String {
        self.next_id += 1;
        let id = format!("scene-{}", self.next_id);
        self.sessions.insert(
            id.clone(),
            UISceneSession {
                id: id.clone(),
                role,
                state: SceneState::Unattached,
                configuration_name: configuration_name.to_string(),
                restoration_identifier: None,
            },
        );
        self.log.push(format!("created {id}"));
        id
    }

    /// Connect an unattached session: it becomes foreground
    /// inactive, then active.
    pub fn connect_session(&mut self, id: &str) -> Result<(), EnvError> {
        let session = self
            .sessions
            .get_mut(id)
            .ok_or_else(|| EnvError::MissingKey(id.to_string()))?;
        if session.state != SceneState::Unattached {
            return Err(EnvError::InvalidState(format!(
                "scene {id} cannot connect from {:?}",
                session.state
            )));
        }
        session.state = SceneState::ForegroundInactive;
        self.log.push(format!("connected {id}"));
        session.state = SceneState::ForegroundActive;
        self.log.push(format!("activated {id}"));
        Ok(())
    }

    /// Send an active session to the background.
    pub fn background_session(&mut self, id: &str) -> Result<(), EnvError> {
        let session = self
            .sessions
            .get_mut(id)
            .ok_or_else(|| EnvError::MissingKey(id.to_string()))?;
        if session.state != SceneState::ForegroundActive
            && session.state != SceneState::ForegroundInactive
        {
            return Err(EnvError::InvalidState(format!(
                "scene {id} cannot background from {:?}",
                session.state
            )));
        }
        session.state = SceneState::Background;
        self.log.push(format!("backgrounded {id}"));
        Ok(())
    }

    /// Bring a backgrounded session to the foreground.
    pub fn foreground_session(&mut self, id: &str) -> Result<(), EnvError> {
        let session = self
            .sessions
            .get_mut(id)
            .ok_or_else(|| EnvError::MissingKey(id.to_string()))?;
        if session.state != SceneState::Background {
            return Err(EnvError::InvalidState(format!(
                "scene {id} cannot foreground from {:?}",
                session.state
            )));
        }
        session.state = SceneState::ForegroundInactive;
        self.log.push(format!("foregrounded {id}"));
        session.state = SceneState::ForegroundActive;
        self.log.push(format!("activated {id}"));
        Ok(())
    }

    /// Activate a foreground-inactive session: an incoming call
    /// ends, a system alert dismisses, and the scene becomes the
    /// active one.
    pub fn activate_session(&mut self, id: &str) -> Result<(), EnvError> {
        let session = self
            .sessions
            .get_mut(id)
            .ok_or_else(|| EnvError::MissingKey(id.to_string()))?;
        if session.state != SceneState::ForegroundInactive {
            return Err(EnvError::InvalidState(format!(
                "scene {id} cannot activate from {:?}",
                session.state
            )));
        }
        session.state = SceneState::ForegroundActive;
        self.log.push(format!("activated {id}"));
        Ok(())
    }

    /// Deactivate an active session: it stays in the foreground
    /// but stops receiving events, e.g. while a call comes in.
    pub fn deactivate_session(&mut self, id: &str) -> Result<(), EnvError> {
        let session = self
            .sessions
            .get_mut(id)
            .ok_or_else(|| EnvError::MissingKey(id.to_string()))?;
        if session.state != SceneState::ForegroundActive {
            return Err(EnvError::InvalidState(format!(
                "scene {id} cannot deactivate from {:?}",
                session.state
            )));
        }
        session.state = SceneState::ForegroundInactive;
        self.log.push(format!("deactivated {id}"));
        Ok(())
    }

    /// Disconnect a session (window closed). It stays listed
    /// until destroyed.
    pub fn disconnect_session(&mut self, id: &str) -> Result<(), EnvError> {
        let session = self
            .sessions
            .get_mut(id)
            .ok_or_else(|| EnvError::MissingKey(id.to_string()))?;
        if session.state == SceneState::Disconnected {
            return Err(EnvError::InvalidState(format!(
                "scene {id} is already disconnected"
            )));
        }
        session.state = SceneState::Disconnected;
        self.log.push(format!("disconnected {id}"));
        Ok(())
    }

    /// Destroy a disconnected session.
    pub fn destroy_session(&mut self, id: &str) -> Result<UISceneSession, EnvError> {
        let session = self
            .sessions
            .get(id)
            .ok_or_else(|| EnvError::MissingKey(id.to_string()))?;
        if session.state != SceneState::Disconnected {
            return Err(EnvError::InvalidState(format!(
                "scene {id} must disconnect before destroy, state is {:?}",
                session.state
            )));
        }
        let session = self.sessions.remove(id).unwrap();
        self.log.push(format!("destroyed {id}"));
        Ok(session)
    }

    /// Opt a session into state restoration.
    pub fn set_restoration_identifier(
        &mut self,
        id: &str,
        identifier: &str,
    ) -> Result<(), EnvError> {
        let session = self
            .sessions
            .get_mut(id)
            .ok_or_else(|| EnvError::MissingKey(id.to_string()))?;
        session.restoration_identifier = Some(identifier.to_string());
        Ok(())
    }

    pub fn session(&self, id: &str) -> Option<&UISceneSession> {
        self.sessions.get(id)
    }

    pub fn active_sessions(&self) -> Vec<&UISceneSession> {
        self.sessions
            .values()
            .filter(|s| s.is_active())
            .collect()
    }
}

/// Saved restoration state, keyed by restoration identifier.
/// Values are plist values so a saved state can be written
/// out with the plist writer.
#[derive(Debug, Default)]
pub struct RestorationStore {
    saved: HashMap<String, Vec<(String, PlistValue)>>,
}

impl RestorationStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Save a scene's state under its restoration identifier.
    pub fn save(&mut self, identifier: &str, state: Vec<(String, PlistValue)>) {
        self.saved.insert(identifier.to_string(), state);
    }

    /// Restore a scene's state. `None` when nothing was saved.
    pub fn restore(&self, identifier: &str) -> Option<&[(String, PlistValue)]> {
        self.saved.get(identifier).map(Vec::as_slice)
    }

    /// One saved value by key.
    pub fn value(&self, identifier: &str, key: &str) -> Option<&PlistValue> {
        self.saved
            .get(identifier)?
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    /// Drop a saved state, as after a successful restore.
    pub fn discard(&mut self, identifier: &str) -> bool {
        self.saved.remove(identifier).is_some()
    }

    pub fn saved_identifiers(&self) -> Vec<&str> {
        self.saved.keys().map(String::as_str).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_session_lifecycle_connect_to_destroy() {
        let mut manager = SceneManager::new();
        let id = manager.create_session(SceneRole::WindowApplication, "Default");
        assert_eq!(manager.session(&id).unwrap().state, SceneState::Unattached);
        manager.connect_session(&id).unwrap();
        assert!(manager.session(&id).unwrap().is_active());
        manager.background_session(&id).unwrap();
        assert!(manager.session(&id).unwrap().is_backgrounded());
        manager.foreground_session(&id).unwrap();
        assert!(manager.session(&id).unwrap().is_active());
        manager.disconnect_session(&id).unwrap();
        assert_eq!(
            manager.session(&id).unwrap().state,
            SceneState::Disconnected
        );
        let destroyed = manager.destroy_session(&id).unwrap();
        assert_eq!(destroyed.id, id);
        assert!(manager.session(&id).is_none());
        assert_eq!(
            manager.log,
            vec![
                format!("created {id}"),
                format!("connected {id}"),
                format!("activated {id}"),
                format!("backgrounded {id}"),
                format!("foregrounded {id}"),
                format!("activated {id}"),
                format!("disconnected {id}"),
                format!("destroyed {id}"),
            ]
        );
    }

    #[test]
    fn activate_and_deactivate_walk_the_foreground_states() {
        let mut manager = SceneManager::new();
        let id = manager.create_session(SceneRole::WindowApplication, "Default");
        manager.connect_session(&id).unwrap();
        assert_eq!(
            manager.session(&id).unwrap().state,
            SceneState::ForegroundActive
        );
        // An incoming call deactivates; when it ends, the scene
        // activates again. Backgrounding from inactive works too.
        manager.deactivate_session(&id).unwrap();
        assert_eq!(
            manager.session(&id).unwrap().state,
            SceneState::ForegroundInactive
        );
        manager.activate_session(&id).unwrap();
        assert!(manager.session(&id).unwrap().is_active());
        manager.deactivate_session(&id).unwrap();
        manager.background_session(&id).unwrap();
        assert!(manager.session(&id).unwrap().is_backgrounded());
    }

    #[test]
    fn activate_and_deactivate_reject_wrong_states() {
        let mut manager = SceneManager::new();
        let id = manager.create_session(SceneRole::WindowApplication, "Default");
        assert!(matches!(
            manager.activate_session(&id),
            Err(EnvError::InvalidState(_))
        ));
        assert!(matches!(
            manager.deactivate_session(&id),
            Err(EnvError::InvalidState(_))
        ));
        manager.connect_session(&id).unwrap();
        assert!(matches!(
            manager.activate_session(&id),
            Err(EnvError::InvalidState(_))
        ));
    }

    #[test]
    fn scene_session_rejects_invalid_transitions() {
        let mut manager = SceneManager::new();
        let id = manager.create_session(SceneRole::WindowApplication, "Default");
        // Cannot background before connecting.
        assert!(matches!(
            manager.background_session(&id),
            Err(EnvError::InvalidState(_))
        ));
        // Cannot destroy before disconnecting.
        manager.connect_session(&id).unwrap();
        assert!(matches!(
            manager.destroy_session(&id),
            Err(EnvError::InvalidState(_))
        ));
        // Unknown session.
        assert!(matches!(
            manager.connect_session("scene-99"),
            Err(EnvError::MissingKey(_))
        ));
        // Double disconnect.
        manager.disconnect_session(&id).unwrap();
        assert!(matches!(
            manager.disconnect_session(&id),
            Err(EnvError::InvalidState(_))
        ));
    }

    #[test]
    fn restoration_store_saves_and_restores_state() {
        let mut store = RestorationStore::new();
        store.save(
            "main",
            vec![
                ("selectedRow".to_string(), PlistValue::Integer(21)),
                ("title".to_string(), PlistValue::String("Items".to_string())),
            ],
        );
        assert_eq!(
            store.value("main", "selectedRow"),
            Some(&PlistValue::Integer(21))
        );
        assert_eq!(
            store.value("main", "title"),
            Some(&PlistValue::String("Items".to_string()))
        );
        assert_eq!(store.value("main", "missing"), None);
        assert_eq!(store.restore("other"), None);
        assert_eq!(store.saved_identifiers(), vec!["main"]);
        assert!(store.discard("main"));
        assert!(!store.discard("main"));
        assert_eq!(store.restore("main"), None);
    }

    #[test]
    fn scene_restoration_identifier_round_trip() {
        let mut manager = SceneManager::new();
        let id = manager.create_session(SceneRole::WindowApplication, "Default");
        manager.set_restoration_identifier(&id, "main").unwrap();
        assert_eq!(
            manager.session(&id).unwrap().restoration_identifier,
            Some("main".to_string())
        );
        let mut store = RestorationStore::new();
        store.save("main", vec![("row".to_string(), PlistValue::Integer(21))]);
        assert_eq!(
            store.value("main", "row"),
            Some(&PlistValue::Integer(21))
        );
        assert_eq!(manager.active_sessions().len(), 0);
        manager.connect_session(&id).unwrap();
        assert_eq!(manager.active_sessions().len(), 1);
    }
}
