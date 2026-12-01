//! Window scenes, scene delegates, and the app delegate.
//!
//! Milestone 53. A `UIWindowScene` wraps one `UISceneSession`
//! with the window's size and orientation; its delegate records
//! the connect/activate/background callbacks in order, the same
//! way a real delegate observes them. `UIApplicationDelegate`
//! records launch, termination, memory warnings, opened URLs,
//! and handled shortcut items. Everything here is a mock: no
//! window is ever drawn, the state machine is what is tested.

use crate::scenes::{SceneRole, SceneState, UISceneSession};
use crate::EnvError;

/// Interface orientation of a window scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UIInterfaceOrientation {
    Portrait,
    PortraitUpsideDown,
    LandscapeLeft,
    LandscapeRight,
    Unknown,
}

/// One window scene: a session plus its window geometry.
#[derive(Debug, Clone)]
pub struct UIWindowScene {
    pub session_id: String,
    pub title: Option<String>,
    pub size: (f64, f64),
    pub orientation: UIInterfaceOrientation,
    pub activation_state: SceneState,
}

impl UIWindowScene {
    pub fn new(session: &UISceneSession, size: (f64, f64)) -> Self {
        Self {
            session_id: session.id.clone(),
            title: None,
            size,
            orientation: UIInterfaceOrientation::Portrait,
            activation_state: session.state,
        }
    }

    pub fn set_title(&mut self, title: impl Into<String>) {
        self.title = Some(title.into());
    }

    pub fn set_orientation(&mut self, orientation: UIInterfaceOrientation) {
        self.orientation = orientation;
    }

    pub fn resize(&mut self, size: (f64, f64)) {
        self.size = size;
    }

    pub fn activate(&mut self) {
        self.activation_state = SceneState::ForegroundActive;
    }

    pub fn deactivate(&mut self) {
        self.activation_state = SceneState::ForegroundInactive;
    }

    pub fn is_active(&self) -> bool {
        self.activation_state == SceneState::ForegroundActive
    }
}

/// The delegate of one window scene. Every callback appends to
/// `log` in the order it ran, so tests can assert the exact
/// lifecycle sequence.
#[derive(Debug, Default)]
pub struct UIWindowSceneDelegate {
    pub log: Vec<String>,
    pub coordinate_space_size: Option<(f64, f64)>,
}

impl UIWindowSceneDelegate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn scene_did_connect(&mut self, scene: &UIWindowScene) {
        self.log.push(format!("connect {}", scene.session_id));
        self.coordinate_space_size = Some(scene.size);
    }

    pub fn scene_did_disconnect(&mut self, scene: &UIWindowScene) {
        self.log.push(format!("disconnect {}", scene.session_id));
    }

    pub fn scene_did_become_active(&mut self, scene: &UIWindowScene) {
        self.log.push(format!("active {}", scene.session_id));
    }

    pub fn scene_will_resign_active(&mut self, scene: &UIWindowScene) {
        self.log.push(format!("resign {}", scene.session_id));
    }

    pub fn scene_will_enter_foreground(&mut self, scene: &UIWindowScene) {
        self.log.push(format!("foreground {}", scene.session_id));
    }

    pub fn scene_did_enter_background(&mut self, scene: &UIWindowScene) {
        self.log.push(format!("background {}", scene.session_id));
    }

    pub fn event_count(&self, prefix: &str) -> usize {
        self.log.iter().filter(|e| e.starts_with(prefix)).count()
    }
}

/// The generic scene delegate, for scenes that are not windows.
/// Same recorded-callback shape as the window delegate.
#[derive(Debug, Default)]
pub struct UISceneDelegate {
    pub log: Vec<String>,
}

impl UISceneDelegate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn scene_will_connect(&mut self, session_id: &str) {
        self.log.push(format!("willConnect {session_id}"));
    }

    pub fn scene_did_disconnect(&mut self, session_id: &str) {
        self.log.push(format!("didDisconnect {session_id}"));
    }

    pub fn scene_did_become_active(&mut self, session_id: &str) {
        self.log.push(format!("didBecomeActive {session_id}"));
    }

    pub fn scene_will_resign_active(&mut self, session_id: &str) {
        self.log.push(format!("willResignActive {session_id}"));
    }

    pub fn scene_will_enter_foreground(&mut self, session_id: &str) {
        self.log.push(format!("willEnterForeground {session_id}"));
    }

    pub fn scene_did_enter_background(&mut self, session_id: &str) {
        self.log.push(format!("didEnterBackground {session_id}"));
    }
}

/// The configuration a scene session was created from.
#[derive(Debug, Clone)]
pub struct UISceneConfiguration {
    pub name: String,
    pub role: SceneRole,
    pub delegate_class: String,
}

impl UISceneConfiguration {
    pub fn new(name: impl Into<String>, role: SceneRole) -> Self {
        Self {
            name: name.into(),
            role,
            delegate_class: "SceneDelegate".to_string(),
        }
    }

    pub fn with_delegate_class(mut self, class: impl Into<String>) -> Self {
        self.delegate_class = class.into();
        self
    }
}

/// How a shortcut icon is drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UIApplicationShortcutIcon {
    SystemImage(String),
    TemplateImage(String),
    Contact,
}

/// One Home Screen quick action.
#[derive(Debug, Clone)]
pub struct UIApplicationShortcutItem {
    pub item_type: String,
    pub localized_title: String,
    pub localized_subtitle: Option<String>,
    pub icon: Option<UIApplicationShortcutIcon>,
    pub user_info: Vec<(String, String)>,
}

impl UIApplicationShortcutItem {
    pub fn new(item_type: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            item_type: item_type.into(),
            localized_title: title.into(),
            localized_subtitle: None,
            icon: None,
            user_info: Vec::new(),
        }
    }

    pub fn with_subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.localized_subtitle = Some(subtitle.into());
        self
    }

    pub fn with_icon(mut self, icon: UIApplicationShortcutIcon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn user_info_value(&self, key: &str) -> Option<&str> {
        self.user_info
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// The app delegate: launch, termination, memory warnings,
/// opened URLs, and shortcut handling, all recorded.
#[derive(Debug, Default)]
pub struct UIApplicationDelegate {
    pub log: Vec<String>,
    pub shortcut_items: Vec<UIApplicationShortcutItem>,
    pub handled_shortcuts: Vec<String>,
    pub launched: bool,
}

impl UIApplicationDelegate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn did_finish_launching(&mut self) -> bool {
        self.launched = true;
        self.log.push("didFinishLaunching".to_string());
        true
    }

    pub fn will_terminate(&mut self) {
        self.log.push("willTerminate".to_string());
        self.launched = false;
    }

    pub fn did_receive_memory_warning(&mut self) {
        self.log.push("didReceiveMemoryWarning".to_string());
    }

    pub fn open_url(&mut self, url: &str) -> Result<bool, EnvError> {
        if url.is_empty() {
            return Err(EnvError::BadUrl(url.to_string()));
        }
        self.log.push(format!("openURL {url}"));
        Ok(true)
    }

    pub fn register_shortcut(&mut self, item: UIApplicationShortcutItem) {
        self.shortcut_items.push(item);
    }

    /// Handle a shortcut by type. Returns false when no
    /// registered item has that type.
    pub fn handle_shortcut(&mut self, item_type: &str) -> bool {
        if self
            .shortcut_items
            .iter()
            .any(|i| i.item_type == item_type)
        {
            self.handled_shortcuts.push(item_type.to_string());
            self.log.push(format!("shortcut {item_type}"));
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenes::{SceneManager, SceneRole};

    fn window_scene() -> (UIWindowScene, UISceneSession) {
        let mut manager = SceneManager::new();
        let id = manager.create_session(SceneRole::WindowApplication, "Default");
        manager.connect_session(&id).unwrap();
        let session = manager.sessions.get(&id).unwrap().clone();
        (UIWindowScene::new(&session, (390.0, 844.0)), session)
    }

    #[test]
    fn window_scene_activates_and_resizes() {
        let (mut scene, _) = window_scene();
        assert_eq!(scene.size, (390.0, 844.0));
        assert_eq!(scene.orientation, UIInterfaceOrientation::Portrait);
        scene.activate();
        assert!(scene.is_active());
        scene.set_orientation(UIInterfaceOrientation::LandscapeLeft);
        scene.resize((844.0, 390.0));
        assert_eq!(scene.size, (844.0, 390.0));
        scene.deactivate();
        assert!(!scene.is_active());
    }

    #[test]
    fn window_scene_delegate_records_lifecycle_in_order() {
        let (mut scene, _) = window_scene();
        let mut delegate = UIWindowSceneDelegate::new();
        delegate.scene_did_connect(&scene);
        scene.activate();
        delegate.scene_did_become_active(&scene);
        delegate.scene_will_resign_active(&scene);
        scene.deactivate();
        delegate.scene_did_enter_background(&scene);
        delegate.scene_did_disconnect(&scene);
        assert_eq!(
            delegate.log,
            vec![
                format!("connect {}", scene.session_id),
                format!("active {}", scene.session_id),
                format!("resign {}", scene.session_id),
                format!("background {}", scene.session_id),
                format!("disconnect {}", scene.session_id),
            ]
        );
        assert_eq!(delegate.event_count("active"), 1);
        assert_eq!(delegate.coordinate_space_size, Some((390.0, 844.0)));
    }

    #[test]
    fn scene_delegate_records_generic_callbacks() {
        let mut delegate = UISceneDelegate::new();
        delegate.scene_will_connect("s1");
        delegate.scene_did_become_active("s1");
        delegate.scene_will_resign_active("s1");
        delegate.scene_will_enter_foreground("s1");
        delegate.scene_did_enter_background("s1");
        delegate.scene_did_disconnect("s1");
        assert_eq!(delegate.log.len(), 6);
        assert_eq!(delegate.log[0], "willConnect s1");
        assert_eq!(delegate.log[5], "didDisconnect s1");
    }

    #[test]
    fn scene_configuration_carries_role_and_delegate() {
        let config = UISceneConfiguration::new("Default", SceneRole::WindowApplication)
            .with_delegate_class("MySceneDelegate");
        assert_eq!(config.name, "Default");
        assert_eq!(config.role, SceneRole::WindowApplication);
        assert_eq!(config.delegate_class, "MySceneDelegate");
    }

    #[test]
    fn app_delegate_launch_shortcut_and_termination() {
        let mut delegate = UIApplicationDelegate::new();
        assert!(delegate.did_finish_launching());
        assert!(delegate.launched);
        let item = UIApplicationShortcutItem::new("com.spyboy.new", "New note")
            .with_subtitle("Start a note")
            .with_icon(UIApplicationShortcutIcon::SystemImage(
                "square.and.pencil".to_string(),
            ));
        delegate.register_shortcut(item);
        assert!(delegate.handle_shortcut("com.spyboy.new"));
        assert!(!delegate.handle_shortcut("com.spyboy.missing"));
        assert_eq!(delegate.handled_shortcuts, vec!["com.spyboy.new"]);
        assert!(delegate.open_url("myapp://item/21").unwrap());
        assert!(delegate.open_url("").is_err());
        delegate.did_receive_memory_warning();
        delegate.will_terminate();
        assert!(!delegate.launched);
        assert_eq!(delegate.log[0], "didFinishLaunching");
        assert_eq!(delegate.log.last().unwrap(), "willTerminate");
    }

    #[test]
    fn shortcut_item_user_info_lookup() {
        let mut item = UIApplicationShortcutItem::new("com.spyboy.open", "Open");
        item.user_info.push(("id".to_string(), "21".to_string()));
        assert_eq!(item.user_info_value("id"), Some("21"));
        assert_eq!(item.user_info_value("missing"), None);
    }
}
