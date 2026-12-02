//! App-environment round 5: scene delegate event ordering,
//! versioned state restoration, home-screen shortcut
//! routing, and notification category responses.
//!
//! `SceneManager` moves sessions between states and logs
//! strings; this round models the delegate contract on top
//! of it. `SceneLifecycle5` drives a real `SceneManager`
//! and records the `UISceneDelegate` callbacks in the
//! order UIKit delivers them — `willConnectTo` before
//! `sceneDidBecomeActive`, `sceneWillResignActive` before
//! `sceneDidEnterBackground`, `sceneWillEnterForeground`
//! before reactivation, `sceneDidDisconnect` last — and
//! refuses a transition whose callback sequence would be
//! illegal, so a test can assert the exact event stream a
//! scene delegate would observe.
//!
//! `RestorationArchive5` is the archive a scene writes for
//! state restoration: a versioned plist dict. Decoding an
//! older version migrates it (key renames, defaults for
//! keys added later, unknown keys dropped with a report),
//! and a newer version than the reader knows is refused
//! rather than half-read.
//!
//! `ShortcutRouter5` covers `UIApplicationShortcutItem`:
//! static items from Info.plist plus dynamic items the app
//! installs (capped at four, newest first), and launch
//! routing that records which shortcut launched the app.
//! `NotificationCenter5` covers `UNNotificationCategory`:
//! categories with actions (including text-input and
//! destructive), response routing by category and action
//! identifier, and the default/dismiss actions every
//! category carries.

use crate::plist::{parse_plist_dict, write_plist, PlistValue};
use crate::scenes::{SceneManager, SceneRole};
use crate::EnvError;
use std::collections::HashMap;

// ---------------------------------------------------------------------
// Scene delegate lifecycle
// ---------------------------------------------------------------------

/// One `UISceneDelegate` callback, in delivery terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneEvent5 {
    WillConnect,
    DidBecomeActive,
    WillResignActive,
    DidEnterBackground,
    WillEnterForeground,
    DidDisconnect,
}

impl SceneEvent5 {
    pub fn callback_name(&self) -> &'static str {
        match self {
            Self::WillConnect => "scene(_:willConnectTo:options:)",
            Self::DidBecomeActive => "sceneDidBecomeActive(_:)",
            Self::WillResignActive => "sceneWillResignActive(_:)",
            Self::DidEnterBackground => "sceneDidEnterBackground(_:)",
            Self::WillEnterForeground => "sceneWillEnterForeground(_:)",
            Self::DidDisconnect => "sceneDidDisconnect(_:)",
        }
    }
}

/// A recorded callback: which scene, what fired, and the
/// sequence number across all scenes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneCallback5 {
    pub scene_id: String,
    pub event: SceneEvent5,
    pub sequence: u64,
}

/// Drives a `SceneManager` and records delegate callbacks
/// in UIKit's delivery order.
#[derive(Debug, Default)]
pub struct SceneLifecycle5 {
    manager: SceneManager,
    callbacks: Vec<SceneCallback5>,
    next_sequence: u64,
}

impl SceneLifecycle5 {
    pub fn new() -> Self {
        Self::default()
    }

    fn record(&mut self, scene_id: &str, event: SceneEvent5) {
        self.next_sequence += 1;
        self.callbacks.push(SceneCallback5 {
            scene_id: scene_id.to_string(),
            event,
            sequence: self.next_sequence,
        });
    }

    pub fn manager(&self) -> &SceneManager {
        &self.manager
    }

    pub fn callbacks(&self) -> &[SceneCallback5] {
        &self.callbacks
    }

    pub fn callbacks_for(&self, scene_id: &str) -> Vec<SceneEvent5> {
        self.callbacks
            .iter()
            .filter(|c| c.scene_id == scene_id)
            .map(|c| c.event)
            .collect()
    }

    /// Create and connect a scene: willConnect, then
    /// didBecomeActive.
    pub fn connect(&mut self, role: SceneRole, configuration: &str) -> Result<String, EnvError> {
        let id = self.manager.create_session(role, configuration);
        self.manager.connect_session(&id)?;
        self.record(&id, SceneEvent5::WillConnect);
        self.record(&id, SceneEvent5::DidBecomeActive);
        Ok(id)
    }

    /// Foreground-active to background: willResignActive,
    /// then didEnterBackground.
    pub fn background(&mut self, id: &str) -> Result<(), EnvError> {
        self.manager.background_session(id)?;
        self.record(id, SceneEvent5::WillResignActive);
        self.record(id, SceneEvent5::DidEnterBackground);
        Ok(())
    }

    /// Background to foreground-active: willEnterForeground,
    /// then didBecomeActive.
    pub fn foreground(&mut self, id: &str) -> Result<(), EnvError> {
        self.manager.foreground_session(id)?;
        self.record(id, SceneEvent5::WillEnterForeground);
        self.record(id, SceneEvent5::DidBecomeActive);
        Ok(())
    }

    /// Temporary interruption (call banner, control
    /// center): willResignActive only.
    pub fn interrupt(&mut self, id: &str) -> Result<(), EnvError> {
        self.manager.deactivate_session(id)?;
        self.record(id, SceneEvent5::WillResignActive);
        Ok(())
    }

    /// End of an interruption: didBecomeActive again.
    pub fn resume(&mut self, id: &str) -> Result<(), EnvError> {
        self.manager.activate_session(id)?;
        self.record(id, SceneEvent5::DidBecomeActive);
        Ok(())
    }

    /// Disconnect: from the background, didDisconnect is
    /// the last callback; from active, resign and
    /// background fire first.
    pub fn disconnect(&mut self, id: &str) -> Result<(), EnvError> {
        let was_active = self
            .manager
            .session(id)
            .map(|s| s.is_active())
            .ok_or_else(|| EnvError::MissingKey(id.to_string()))?;
        if was_active {
            self.background(id)?;
        }
        self.manager.disconnect_session(id)?;
        self.record(id, SceneEvent5::DidDisconnect);
        Ok(())
    }

    /// Validate one scene's callback stream against the
    /// legal order: connect first, disconnect last, resign
    /// before background, foreground before reactivation,
    /// no duplicate activations.
    pub fn validate_stream5(&self, scene_id: &str) -> Result<(), EnvError> {
        let events = self.callbacks_for(scene_id);
        #[derive(PartialEq)]
        enum Phase {
            Start,
            Active,
            Inactive,
            Background,
            Gone,
        }
        let mut phase = Phase::Start;
        for event in &events {
            phase = match (phase, event) {
                (Phase::Start, SceneEvent5::WillConnect) => Phase::Inactive,
                (Phase::Inactive, SceneEvent5::DidBecomeActive) => Phase::Active,
                (Phase::Active, SceneEvent5::WillResignActive) => Phase::Inactive,
                (Phase::Inactive, SceneEvent5::DidEnterBackground) => Phase::Background,
                (Phase::Background, SceneEvent5::WillEnterForeground) => Phase::Inactive,
                (Phase::Background, SceneEvent5::DidDisconnect) => Phase::Gone,
                (Phase::Inactive, SceneEvent5::DidDisconnect) => Phase::Gone,
                _ => {
                    return Err(EnvError::InvalidState(format!(
                        "scene {scene_id} callback {} out of order",
                        event.callback_name()
                    )))
                }
            };
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------
// State restoration archive
// ---------------------------------------------------------------------

/// The current archive format version.
pub const RESTORATION_VERSION5: i64 = 2;

/// One restoration archive: a versioned key/value state.
#[derive(Debug, Clone, PartialEq)]
pub struct RestorationArchive5 {
    pub version: i64,
    pub values: Vec<(String, PlistValue)>,
}

/// What migration did to an archive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationReport5 {
    pub from_version: i64,
    pub renamed: Vec<(String, String)>,
    pub defaulted: Vec<String>,
    pub dropped: Vec<String>,
}

impl RestorationArchive5 {
    pub fn new(values: Vec<(String, PlistValue)>) -> Self {
        Self {
            version: RESTORATION_VERSION5,
            values,
        }
    }

    /// Serialize to plist text with the version stamped in.
    pub fn encode(&self) -> String {
        let mut dict = vec![(
            "archiveVersion".to_string(),
            PlistValue::Integer(self.version),
        )];
        dict.extend(self.values.iter().cloned());
        write_plist(&PlistValue::Dict(dict))
    }

    /// Decode plist text. Archives older than the current
    /// version migrate: v1 `scrollOffset` becomes
    /// `contentOffset`, `selectedTab` gains a default of 0
    /// when absent, and keys the current format does not
    /// know are dropped and reported. A newer version is
    /// refused.
    pub fn decode(text: &str) -> Result<(Self, MigrationReport5), EnvError> {
        let dict = parse_plist_dict(text).map_err(EnvError::Plist)?;
        let version = dict
            .iter()
            .find(|(k, _)| k == "archiveVersion")
            .and_then(|(_, v)| match v {
                PlistValue::Integer(i) => Some(*i),
                _ => None,
            })
            .unwrap_or(1);
        if version > RESTORATION_VERSION5 {
            return Err(EnvError::InvalidState(format!(
                "restoration archive version {version} is newer than supported {RESTORATION_VERSION5}"
            )));
        }
        let known = ["contentOffset", "selectedTab", "searchText", "detailId"];
        let mut report = MigrationReport5 {
            from_version: version,
            ..Default::default()
        };
        let mut values: Vec<(String, PlistValue)> = Vec::new();
        for (key, value) in dict {
            if key == "archiveVersion" {
                continue;
            }
            let key = if version < 2 && key == "scrollOffset" {
                report.renamed.push(("scrollOffset".to_string(), "contentOffset".to_string()));
                "contentOffset".to_string()
            } else {
                key
            };
            if known.contains(&key.as_str()) {
                values.push((key, value));
            } else {
                report.dropped.push(key);
            }
        }
        if !values.iter().any(|(k, _)| k == "selectedTab") {
            values.push(("selectedTab".to_string(), PlistValue::Integer(0)));
            report.defaulted.push("selectedTab".to_string());
        }
        Ok((
            Self {
                version: RESTORATION_VERSION5,
                values,
            },
            report,
        ))
    }

    pub fn value(&self, key: &str) -> Option<&PlistValue> {
        self.values.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

// ---------------------------------------------------------------------
// Home-screen shortcuts
// ---------------------------------------------------------------------

/// One `UIApplicationShortcutItem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutItem5 {
    pub item_type: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub user_info: Vec<(String, String)>,
    /// Static items come from Info.plist and cannot be
    /// removed; dynamic ones are installed at runtime.
    pub is_static: bool,
}

/// The shortcut menu: at most four items shown, dynamic
/// items first (newest first), then static items.
#[derive(Debug, Default)]
pub struct ShortcutRouter5 {
    static_items: Vec<ShortcutItem5>,
    dynamic_items: Vec<ShortcutItem5>,
    launched_with: Option<ShortcutItem5>,
    handled: Vec<String>,
}

/// UIKit shows at most four shortcut items.
pub const MAX_SHORTCUT_ITEMS5: usize = 4;

impl ShortcutRouter5 {
    pub fn new(static_items: Vec<ShortcutItem5>) -> Self {
        Self {
            static_items,
            ..Default::default()
        }
    }

    /// Install dynamic items, replacing the previous set.
    pub fn set_dynamic_items(&mut self, items: Vec<ShortcutItem5>) {
        self.dynamic_items = items;
    }

    /// The menu as the home screen shows it.
    pub fn menu(&self) -> Vec<&ShortcutItem5> {
        let mut out: Vec<&ShortcutItem5> = self.dynamic_items.iter().collect();
        out.extend(self.static_items.iter());
        out.truncate(MAX_SHORTCUT_ITEMS5);
        out
    }

    /// Launch the app from a shortcut: the item is recorded
    /// as the launch shortcut and routed to the handler.
    pub fn launch_with(&mut self, item_type: &str) -> Result<&ShortcutItem5, EnvError> {
        let item = self
            .menu()
            .into_iter()
            .find(|i| i.item_type == item_type)
            .cloned()
            .ok_or_else(|| EnvError::MissingKey(format!("shortcut {item_type}")))?;
        self.handled.push(item.item_type.clone());
        self.launched_with = Some(item);
        Ok(self.launched_with.as_ref().unwrap())
    }

    pub fn launched_with(&self) -> Option<&ShortcutItem5> {
        self.launched_with.as_ref()
    }

    /// Item types routed to the handler, in order.
    pub fn handled_types(&self) -> &[String] {
        &self.handled
    }
}

// ---------------------------------------------------------------------
// Notification categories and responses
// ---------------------------------------------------------------------

/// One `UNNotificationAction`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationAction5 {
    pub identifier: String,
    pub title: String,
    pub destructive: bool,
    pub requires_auth: bool,
    pub opens_app: bool,
    /// Text-input actions carry a button title and
    /// placeholder.
    pub text_input: Option<(String, String)>,
}

impl NotificationAction5 {
    pub fn new(identifier: &str, title: &str) -> Self {
        Self {
            identifier: identifier.to_string(),
            title: title.to_string(),
            destructive: false,
            requires_auth: false,
            opens_app: false,
            text_input: None,
        }
    }

    pub fn text_input(identifier: &str, title: &str, button: &str, placeholder: &str) -> Self {
        let mut action = Self::new(identifier, title);
        action.text_input = Some((button.to_string(), placeholder.to_string()));
        action
    }
}

/// One `UNNotificationCategory`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationCategory5 {
    pub identifier: String,
    pub actions: Vec<NotificationAction5>,
    /// Whether dismissing counts as a response
    /// (`customDismissAction`).
    pub custom_dismiss: bool,
}

/// The default action identifier (tapping the notification).
pub const ACTION_DEFAULT5: &str = "com.apple.UNNotificationDefaultActionIdentifier";
/// The dismiss action identifier.
pub const ACTION_DISMISS5: &str = "com.apple.UNNotificationDismissActionIdentifier";

/// A routed notification response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationResponse5 {
    pub category: String,
    pub action: String,
    pub user_text: Option<String>,
    pub opens_app: bool,
}

/// Categories registered with the notification center and
/// the responses routed through them.
#[derive(Debug, Default)]
pub struct NotificationCenter5 {
    categories: HashMap<String, NotificationCategory5>,
    responses: Vec<NotificationResponse5>,
}

impl NotificationCenter5 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register categories, replacing the whole set (the
    /// `setNotificationCategories` contract).
    pub fn set_categories(&mut self, categories: Vec<NotificationCategory5>) {
        self.categories = categories
            .into_iter()
            .map(|c| (c.identifier.clone(), c))
            .collect();
    }

    pub fn category(&self, identifier: &str) -> Option<&NotificationCategory5> {
        self.categories.get(identifier)
    }

    /// Route a user response: the category must exist, the
    /// action must be one of its actions (or the default /
    /// dismiss actions), and a text-input action must carry
    /// the typed text.
    pub fn respond(
        &mut self,
        category: &str,
        action: &str,
        user_text: Option<&str>,
    ) -> Result<NotificationResponse5, EnvError> {
        let cat = self
            .categories
            .get(category)
            .ok_or_else(|| EnvError::MissingKey(format!("category {category}")))?;
        let opens_app = if action == ACTION_DEFAULT5 {
            true
        } else if action == ACTION_DISMISS5 {
            if !cat.custom_dismiss {
                return Err(EnvError::InvalidState(
                    "dismiss is not a response for this category".to_string(),
                ));
            }
            false
        } else {
            let found = cat
                .actions
                .iter()
                .find(|a| a.identifier == action)
                .ok_or_else(|| EnvError::MissingKey(format!("action {action}")))?;
            if found.text_input.is_some() && user_text.is_none() {
                return Err(EnvError::InvalidState(
                    "text-input action requires user text".to_string(),
                ));
            }
            found.opens_app
        };
        let response = NotificationResponse5 {
            category: category.to_string(),
            action: action.to_string(),
            user_text: user_text.map(str::to_string),
            opens_app,
        };
        self.responses.push(response.clone());
        Ok(response)
    }

    pub fn responses(&self) -> &[NotificationResponse5] {
        &self.responses
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_callbacks_fire_in_uikit_order() {
        let mut lifecycle = SceneLifecycle5::new();
        let id = lifecycle.connect(SceneRole::WindowApplication, "Default").unwrap();
        lifecycle.interrupt(&id).unwrap();
        lifecycle.resume(&id).unwrap();
        lifecycle.background(&id).unwrap();
        lifecycle.foreground(&id).unwrap();
        lifecycle.disconnect(&id).unwrap();
        assert_eq!(
            lifecycle.callbacks_for(&id),
            vec![
                SceneEvent5::WillConnect,
                SceneEvent5::DidBecomeActive,
                SceneEvent5::WillResignActive,
                SceneEvent5::DidBecomeActive,
                SceneEvent5::WillResignActive,
                SceneEvent5::DidEnterBackground,
                SceneEvent5::WillEnterForeground,
                SceneEvent5::DidBecomeActive,
                SceneEvent5::WillResignActive,
                SceneEvent5::DidEnterBackground,
                SceneEvent5::DidDisconnect,
            ]
        );
        lifecycle.validate_stream5(&id).unwrap();
        // Sequences are strictly increasing across scenes.
        let sequences: Vec<u64> = lifecycle.callbacks().iter().map(|c| c.sequence).collect();
        assert!(sequences.windows(2).all(|w| w[1] > w[0]));
    }

    #[test]
    fn illegal_scene_transition_is_refused() {
        let mut lifecycle = SceneLifecycle5::new();
        let id = lifecycle.connect(SceneRole::WindowApplication, "Default").unwrap();
        // Foreground from active is illegal.
        assert!(lifecycle.foreground(&id).is_err());
        lifecycle.background(&id).unwrap();
        // Background again is illegal.
        assert!(lifecycle.background(&id).is_err());
        lifecycle.validate_stream5(&id).unwrap();
    }

    #[test]
    fn restoration_archive_migrates_v1() {
        let v1 = "<plist version=\"1.0\"><dict>\
            <key>scrollOffset</key><real>120.5</real>\
            <key>searchText</key><string>shoes</string>\
            <key>legacyJunk</key><string>x</string>\
            </dict></plist>";
        let (archive, report) = RestorationArchive5::decode(v1).unwrap();
        assert_eq!(report.from_version, 1);
        assert_eq!(report.renamed, vec![("scrollOffset".to_string(), "contentOffset".to_string())]);
        assert_eq!(report.dropped, vec!["legacyJunk".to_string()]);
        assert_eq!(report.defaulted, vec!["selectedTab".to_string()]);
        assert_eq!(archive.value("contentOffset"), Some(&PlistValue::Real(120.5)));
        assert_eq!(archive.value("selectedTab"), Some(&PlistValue::Integer(0)));
        // Round-trip at the current version is stable.
        let (again, report2) = RestorationArchive5::decode(&archive.encode()).unwrap();
        assert_eq!(report2.from_version, 2);
        assert!(report2.renamed.is_empty());
        assert_eq!(again.values.len(), archive.values.len());
        // A newer version is refused.
        let v3 = "<plist version=\"1.0\"><dict><key>archiveVersion</key><integer>3</integer></dict></plist>";
        assert!(RestorationArchive5::decode(v3).is_err());
    }

    #[test]
    fn shortcut_menu_caps_and_routes() {
        let item = |t: &str, is_static: bool| ShortcutItem5 {
            item_type: t.to_string(),
            title: t.to_string(),
            subtitle: None,
            user_info: Vec::new(),
            is_static,
        };
        let mut router = ShortcutRouter5::new(vec![item("static.a", true), item("static.b", true)]);
        router.set_dynamic_items(vec![item("dyn.1", false), item("dyn.2", false), item("dyn.3", false)]);
        let menu: Vec<&str> = router.menu().iter().map(|i| i.item_type.as_str()).collect();
        assert_eq!(menu, vec!["dyn.1", "dyn.2", "dyn.3", "static.a"]);
        let launched = router.launch_with("dyn.2").unwrap();
        assert_eq!(launched.item_type, "dyn.2");
        assert_eq!(router.handled_types(), &["dyn.2".to_string()]);
        // static.b fell off the menu and cannot launch.
        assert!(router.launch_with("static.b").is_err());
    }

    #[test]
    fn notification_responses_route_by_category() {
        let mut center = NotificationCenter5::new();
        center.set_categories(vec![NotificationCategory5 {
            identifier: "message".to_string(),
            actions: vec![
                NotificationAction5::text_input("reply", "Reply", "Send", "Type a reply"),
                {
                    let mut a = NotificationAction5::new("delete", "Delete");
                    a.destructive = true;
                    a
                },
            ],
            custom_dismiss: true,
        }]);
        let reply = center.respond("message", "reply", Some("on my way")).unwrap();
        assert_eq!(reply.user_text.as_deref(), Some("on my way"));
        assert!(!reply.opens_app);
        // Text-input without text is refused.
        assert!(center.respond("message", "reply", None).is_err());
        // Default tap opens the app.
        let tap = center.respond("message", ACTION_DEFAULT5, None).unwrap();
        assert!(tap.opens_app);
        // Custom dismiss routes.
        center.respond("message", ACTION_DISMISS5, None).unwrap();
        // Unknown action and category are errors.
        assert!(center.respond("message", "nope", None).is_err());
        assert!(center.respond("nope", "reply", None).is_err());
        assert_eq!(center.responses().len(), 3);
    }
}
