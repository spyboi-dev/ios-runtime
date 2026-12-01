//! App environment round 2: drivers over the round-1 scene,
//! background-task, push, window, menu, clip, and shortcut
//! types.
//!
//! A scene lifecycle driver runs a session through its full
//! state machine, a background task runner starts tasks and
//! drives their budget to expiry, a push delivery log delivers
//! notifications and tracks the badge, a window scene manager
//! connects delegates to window scenes, a menu runner invokes
//! actions and counts them, a clip runner invokes clip URLs and
//! counts successes and refusals, and a shortcut donor donates
//! phrases and reads suggestions back in donation order.

use super::background::BackgroundTaskManager;
use super::clip::{AppClipExperience, AppClipManager};
use super::menus::UIMenu;
use super::push::{PushCenter, RichPushNotification};
use super::scenes::{SceneManager, SceneRole, SceneState, UISceneSession};
use super::shortcuts::{AppShortcut, AppShortcuts};
use super::windows::{UIWindowScene, UIWindowSceneDelegate};
use super::EnvError;

// ------------------------------------------------------------ scene lifecycle driver

/// Runs one scene session through its whole lifecycle and
/// records every state it visits: connect, foreground, activate,
/// deactivate, background, disconnect, destroy.
#[derive(Debug)]
pub struct SceneLifecycleDriver {
    pub manager: SceneManager,
    pub visited: Vec<SceneState>,
}

impl SceneLifecycleDriver {
    pub fn new() -> Self {
        Self {
            manager: SceneManager::new(),
            visited: Vec::new(),
        }
    }

    /// Run a fresh session through the full lifecycle. Returns
    /// the destroyed session. `connect` lands the session active
    /// and `foreground` only works from the background, so the
    /// run goes connect, deactivate, activate, deactivate,
    /// background, foreground, deactivate, background,
    /// disconnect, destroy.
    pub fn run_full_lifecycle(
        &mut self,
        role: SceneRole,
        configuration_name: &str,
    ) -> Result<UISceneSession, EnvError> {
        let id = self.manager.create_session(role, configuration_name);
        self.record(&id);
        self.manager.connect_session(&id)?;
        self.record(&id);
        self.manager.deactivate_session(&id)?;
        self.record(&id);
        self.manager.activate_session(&id)?;
        self.record(&id);
        self.manager.deactivate_session(&id)?;
        self.record(&id);
        self.manager.background_session(&id)?;
        self.record(&id);
        self.manager.foreground_session(&id)?;
        self.record(&id);
        self.manager.deactivate_session(&id)?;
        self.record(&id);
        self.manager.background_session(&id)?;
        self.record(&id);
        self.manager.disconnect_session(&id)?;
        self.record(&id);
        let session = self.manager.destroy_session(&id)?;
        self.visited.push(SceneState::Disconnected);
        Ok(session)
    }

    fn record(&mut self, id: &str) {
        if let Some(session) = self.manager.session(id) {
            self.visited.push(session.state);
        }
    }

    /// Active sessions right now, by id.
    pub fn active_session_ids(&self) -> Vec<String> {
        self.manager
            .active_sessions()
            .iter()
            .map(|s| s.id.clone())
            .collect()
    }
}

// ------------------------------------------------------------ background task runner

/// Starts background tasks and drives their budget. Ending a
/// task before its budget runs out keeps it out of the expired
/// list; driving past the budget fires its expiration handler.
pub struct BackgroundTaskRunner {
    pub manager: BackgroundTaskManager,
    pub ended: usize,
}

impl BackgroundTaskRunner {
    pub fn new() -> Self {
        Self {
            manager: BackgroundTaskManager::new(),
            ended: 0,
        }
    }

    pub fn with_budget_secs(secs: u64) -> Self {
        Self {
            manager: BackgroundTaskManager::new().with_budget_secs(secs),
            ended: 0,
        }
    }

    pub fn begin(&mut self, name: &str) -> u64 {
        self.manager.begin_background_task(name)
    }

    pub fn end(&mut self, id: u64) -> bool {
        let ended = self.manager.end_background_task(id);
        if ended {
            self.ended += 1;
        }
        ended
    }

    pub fn advance_time(&mut self, secs: u64) {
        self.manager.advance_time(secs);
    }

    pub fn expired_ids(&self) -> &[u64] {
        &self.manager.expired_task_ids
    }

    pub fn live_task_count(&self) -> usize {
        self.manager.live_tasks().len()
    }
}

// ------------------------------------------------------------ push delivery log

/// Delivers rich push notifications through a push center and
/// tracks the badge. Notifications with a badge set the app's
/// badge count; delivering without a badge leaves it alone.
#[derive(Debug)]
pub struct PushDeliveryLog {
    pub center: PushCenter,
}

impl PushDeliveryLog {
    pub fn new() -> Self {
        Self {
            center: PushCenter::new(),
        }
    }

    pub fn deliver(&mut self, notification: RichPushNotification) {
        self.center.deliver(notification);
    }

    pub fn deliver_badge(&mut self, title: &str, body: &str, badge: u32) {
        self.center
            .deliver(RichPushNotification::new(title, body).with_badge(badge));
    }

    pub fn delivered_count(&self) -> usize {
        self.center.delivered.len()
    }

    pub fn badge_count(&self) -> u32 {
        self.center.badge_count
    }

    pub fn delivered_in_thread(&self, thread_id: &str) -> usize {
        self.center.delivered_in_thread(thread_id).len()
    }
}

// ------------------------------------------------------------ window scene manager

/// Connects a window scene delegate to window scenes built from
/// scene sessions, and drives them active and back. The delegate
/// log is the order lifecycle callbacks actually fired.
#[derive(Debug)]
pub struct WindowSceneManager {
    pub delegate: UIWindowSceneDelegate,
    pub scenes: Vec<UIWindowScene>,
}

impl WindowSceneManager {
    pub fn new() -> Self {
        Self {
            delegate: UIWindowSceneDelegate::new(),
            scenes: Vec::new(),
        }
    }

    /// Build a window scene for a session and connect it.
    pub fn connect(&mut self, session: &UISceneSession, size: (f64, f64)) -> usize {
        let scene = UIWindowScene::new(session, size);
        self.delegate.scene_did_connect(&scene);
        self.scenes.push(scene);
        self.scenes.len() - 1
    }

    pub fn activate(&mut self, index: usize) {
        if let Some(scene) = self.scenes.get_mut(index) {
            scene.activate();
            let scene = &self.scenes[index];
            self.delegate.scene_did_become_active(scene);
        }
    }

    pub fn deactivate(&mut self, index: usize) {
        if let Some(scene) = self.scenes.get_mut(index) {
            scene.deactivate();
            let scene = &self.scenes[index];
            self.delegate.scene_will_resign_active(scene);
        }
    }

    pub fn disconnect(&mut self, index: usize) {
        if index < self.scenes.len() {
            let scene = self.scenes.remove(index);
            self.delegate.scene_did_disconnect(&scene);
        }
    }

    pub fn active_count(&self) -> usize {
        self.scenes.iter().filter(|s| s.is_active()).count()
    }

    pub fn event_count(&self, prefix: &str) -> usize {
        self.delegate.event_count(prefix)
    }
}

// ------------------------------------------------------------ menu runner

/// Invokes actions in a menu by title and counts invocations.
/// A disabled action refuses to invoke; an unknown title is not
/// found at all.
#[derive(Debug)]
pub struct MenuRunner {
    pub menu: UIMenu,
    pub invocations: usize,
}

impl MenuRunner {
    pub fn new(menu: UIMenu) -> Self {
        Self {
            menu,
            invocations: 0,
        }
    }

    /// Invoke the action with this title. Returns true when it
    /// ran.
    pub fn invoke(&mut self, title: &str) -> bool {
        let ran = self.menu.invoke_action(title);
        if ran {
            self.invocations += 1;
        }
        ran
    }

    pub fn action_titles(&self) -> Vec<&str> {
        self.menu.titles()
    }

    pub fn find_action(&self, title: &str) -> Option<&super::menus::UIAction> {
        self.menu.find_action(title)
    }
}

// ------------------------------------------------------------ clip runner

/// Invokes app clips from URLs and counts what happened:
/// successful invocations, and refusals (wrong host, wrong
/// scheme, or no registered experience).
#[derive(Debug)]
pub struct ClipRunner {
    pub manager: AppClipManager,
    pub successes: usize,
    pub refusals: usize,
}

impl ClipRunner {
    pub fn new(associated_domains: Vec<String>) -> Self {
        Self {
            manager: AppClipManager::new(associated_domains),
            successes: 0,
            refusals: 0,
        }
    }

    pub fn register(&mut self, prefix: &str, experience: AppClipExperience) {
        self.manager.register(prefix, experience);
    }

    pub fn invoke(&mut self, url: &str) -> Result<String, EnvError> {
        match self.manager.invoke(url) {
            Ok(experience) => {
                self.successes += 1;
                Ok(experience.id.clone())
            }
            Err(err) => {
                self.refusals += 1;
                Err(err)
            }
        }
    }

    pub fn invocation_count(&self) -> usize {
        self.manager.invocations().len()
    }
}

// ------------------------------------------------------------ shortcut donor

/// Donates shortcut phrases and reads suggestions back. The most
/// donated phrase sorts first.
#[derive(Debug)]
pub struct ShortcutDonor {
    pub shortcuts: AppShortcuts,
}

impl ShortcutDonor {
    pub fn new(shortcuts: Vec<AppShortcut>) -> Self {
        Self {
            shortcuts: AppShortcuts::new(shortcuts),
        }
    }

    pub fn donate(&mut self, phrase: &str) -> Result<u32, super::shortcuts::ShortcutError> {
        self.shortcuts.donate(phrase)
    }

    /// Suggested phrases, most donated first.
    pub fn suggested_phrases(&self) -> Vec<String> {
        self.shortcuts
            .suggested_shortcuts()
            .iter()
            .map(|s| s.phrase.clone())
            .collect()
    }

    pub fn find(&self, phrase: &str) -> Option<&AppShortcut> {
        self.shortcuts.find(phrase)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use super::super::menus::{UIAction, UIMenuElement};

    #[test]
    fn scene_lifecycle_driver_visits_every_state() {
        let mut driver = SceneLifecycleDriver::new();
        let session = driver
            .run_full_lifecycle(SceneRole::WindowApplication, "Default")
            .unwrap();
        assert_eq!(session.state, SceneState::Disconnected);
        assert_eq!(
            driver.visited,
            vec![
                SceneState::Unattached,
                SceneState::ForegroundActive,
                SceneState::ForegroundInactive,
                SceneState::ForegroundActive,
                SceneState::ForegroundInactive,
                SceneState::Background,
                SceneState::ForegroundActive,
                SceneState::ForegroundInactive,
                SceneState::Background,
                SceneState::Disconnected,
                SceneState::Disconnected,
            ]
        );
        assert!(driver.active_session_ids().is_empty());
    }

    #[test]
    fn background_task_runner_expires_tasks_past_budget() {
        let mut runner = BackgroundTaskRunner::with_budget_secs(30);
        let a = runner.begin("upload");
        let b = runner.begin("sync");
        assert_eq!(runner.live_task_count(), 2);
        runner.advance_time(10);
        assert_eq!(runner.manager.time_remaining(a), Some(20));
        assert!(runner.end(a));
        assert_eq!(runner.ended, 1);
        runner.advance_time(25);
        assert_eq!(runner.expired_ids(), &[b]);
        assert_eq!(runner.live_task_count(), 0);
        assert!(!runner.end(b));
    }

    #[test]
    fn push_delivery_log_tracks_badge_and_threads() {
        let mut log = PushDeliveryLog::new();
        log.deliver_badge("Hi", "Hello", 3);
        log.deliver(
            RichPushNotification::new("Reply", "Yes")
                .with_thread("chat-1")
                .with_badge(5),
        );
        log.deliver(RichPushNotification::new("Plain", "No badge").with_thread("chat-1"));
        assert_eq!(log.delivered_count(), 3);
        assert_eq!(log.badge_count(), 5);
        assert_eq!(log.delivered_in_thread("chat-1"), 2);
        assert_eq!(log.delivered_in_thread("other"), 0);
    }

    #[test]
    fn window_scene_manager_connects_and_activates() {
        let mut driver = SceneLifecycleDriver::new();
        let id = driver
            .manager
            .create_session(SceneRole::WindowApplication, "Default");
        let session = driver.manager.session(&id).unwrap().clone();
        let mut manager = WindowSceneManager::new();
        let index = manager.connect(&session, (390.0, 844.0));
        assert_eq!(manager.active_count(), 0);
        manager.activate(index);
        assert_eq!(manager.active_count(), 1);
        assert_eq!(manager.event_count("active"), 1);
        manager.deactivate(index);
        assert_eq!(manager.active_count(), 0);
        manager.disconnect(index);
        assert!(manager.scenes.is_empty());
        assert_eq!(manager.event_count("disconnect"), 1);
    }

    #[test]
    fn menu_runner_invokes_actions_and_counts() {
        let action = UIAction::new("Share").with_handler(|| {});
        let disabled = UIAction::new("Delete").disabled().with_handler(|| {});
        let menu = UIMenu::new(
            "Main",
            vec![
                UIMenuElement::Action(action),
                UIMenuElement::Action(disabled),
            ],
        );
        let mut runner = MenuRunner::new(menu);
        assert!(runner.invoke("Share"));
        assert_eq!(runner.invocations, 1);
        assert!(!runner.invoke("Delete"));
        assert!(!runner.invoke("Missing"));
        assert_eq!(runner.invocations, 1);
        assert_eq!(runner.action_titles(), vec!["Share", "Delete"]);
    }

    #[test]
    fn clip_runner_counts_successes_and_refusals() {
        let mut runner = ClipRunner::new(vec!["example.com".to_string()]);
        runner.register(
            "https://example.com/order",
            AppClipExperience::new("order", "Order", "Food", vec!["menu".to_string()]),
        );
        assert_eq!(
            runner.invoke("https://example.com/order/42").unwrap(),
            "order"
        );
        assert!(runner.invoke("https://other.com/order/42").is_err());
        assert!(runner.invoke("http://example.com/order/42").is_err());
        assert!(runner.invoke("https://example.com/unknown").is_err());
        assert_eq!(runner.successes, 1);
        assert_eq!(runner.refusals, 3);
        assert_eq!(runner.invocation_count(), 1);
    }

    #[test]
    fn shortcut_donor_sorts_by_donations() {
        let mut donor = ShortcutDonor::new(vec![
            AppShortcut::new("show my tasks", "ShowTasks", "My tasks"),
            AppShortcut::new("start a timer", "StartTimer", "Timer"),
        ]);
        donor.donate("start a timer").unwrap();
        donor.donate("start a timer").unwrap();
        donor.donate("show my tasks").unwrap();
        assert_eq!(
            donor.suggested_phrases(),
            vec!["start a timer", "show my tasks"]
        );
        assert!(donor.find("start a timer").is_some());
        assert!(donor.donate("unknown phrase").is_err());
    }
}
