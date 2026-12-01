//! More services round 2: Siri shortcuts, CallKit observers and
//! transactions, HomeKit action sets and triggers, and CarPlay
//! list, grid, and alert templates.
//!
//! Milestone 55. Each piece is a mock over in-memory state: a
//! shortcut runs when its phrase is invoked, a transaction
//! applies its call actions in order, an action set writes the
//! characteristics it names, and a template records the item the
//! user picked. Nothing here talks to Siri, telephony, a home
//! hub, or a car.

use crate::ServicesError;
use std::collections::HashMap;

/// A Siri shortcut: the phrase the user says and the intent it
/// runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiriShortcut {
    pub phrase: String,
    pub intent_name: String,
}

impl SiriShortcut {
    pub fn new(phrase: &str, intent_name: &str) -> Self {
        Self {
            phrase: phrase.to_string(),
            intent_name: intent_name.to_string(),
        }
    }
}

/// The shortcut center: registered shortcuts and how many times
/// each phrase was invoked.
#[derive(Debug, Default)]
pub struct ShortcutCenter {
    shortcuts: HashMap<String, SiriShortcut>,
    invocations: HashMap<String, u32>,
}

impl ShortcutCenter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a shortcut. Registering the same phrase twice
    /// replaces the intent and keeps the invocation count.
    pub fn register(&mut self, shortcut: SiriShortcut) {
        self.invocations
            .entry(shortcut.phrase.clone())
            .or_insert(0);
        self.shortcuts.insert(shortcut.phrase.clone(), shortcut);
    }

    /// Invoke the shortcut for a phrase. Unknown phrase is an
    /// error.
    pub fn invoke(&mut self, phrase: &str) -> Result<&SiriShortcut, ServicesError> {
        if !self.shortcuts.contains_key(phrase) {
            return Err(ServicesError::UnknownIntent(phrase.to_string()));
        }
        *self.invocations.get_mut(phrase).unwrap() += 1;
        Ok(self.shortcuts.get(phrase).unwrap())
    }

    pub fn invocation_count(&self, phrase: &str) -> u32 {
        self.invocations.get(phrase).copied().unwrap_or(0)
    }

    pub fn total_invocations(&self) -> u32 {
        self.invocations.values().sum()
    }
}

/// One observed call: its UUID, handle, and current state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedCall {
    pub uuid: String,
    pub handle: String,
    pub state: String,
}

/// Watches the calls a provider reports: the list and a log of
/// every state change.
#[derive(Debug, Default)]
pub struct CXCallObserver {
    calls: Vec<ObservedCall>,
    changes: Vec<String>,
}

impl CXCallObserver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn report(&mut self, uuid: &str, handle: &str, state: &str) {
        match self.calls.iter_mut().find(|c| c.uuid == uuid) {
            Some(call) => {
                call.state = state.to_string();
            }
            None => {
                self.calls.push(ObservedCall {
                    uuid: uuid.to_string(),
                    handle: handle.to_string(),
                    state: state.to_string(),
                });
            }
        }
        self.changes
            .push(format!("{uuid}:{state}"));
    }

    pub fn calls(&self) -> &[ObservedCall] {
        &self.calls
    }

    pub fn changes(&self) -> &[String] {
        &self.changes
    }
}

/// Provider configuration: the name shown for the app's calls,
/// whether video calls are supported, and the maximum number of
/// call groups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CXProviderConfiguration {
    pub localized_name: String,
    pub supports_video: bool,
    pub maximum_call_groups: u32,
}

impl CXProviderConfiguration {
    pub fn new(localized_name: &str) -> Self {
        Self {
            localized_name: localized_name.to_string(),
            supports_video: false,
            maximum_call_groups: 1,
        }
    }
}

/// One action in a call transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CXAction {
    StartCall { uuid: String, handle: String },
    AnswerCall { uuid: String },
    EndCall { uuid: String },
    HoldCall { uuid: String },
    ResumeCall { uuid: String },
}

/// A transaction: actions applied in order against a call
/// provider. The first action that fails stops the transaction
/// and reports the error; the actions before it stay applied.
#[derive(Debug, Clone, Default)]
pub struct CXTransaction {
    pub actions: Vec<CXAction>,
}

impl CXTransaction {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, action: CXAction) {
        self.actions.push(action);
    }
}

/// Runs transactions against a call provider and records the
/// actions it applied.
#[derive(Debug, Default)]
pub struct CXCallController {
    applied: Vec<CXAction>,
}

impl CXCallController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn request_transaction(
        &mut self,
        transaction: &CXTransaction,
        provider: &mut crate::callkit::CallProvider,
    ) -> Result<(), ServicesError> {
        for action in &transaction.actions {
            let result = match action {
                CXAction::StartCall { uuid, handle } => {
                    provider.report_outgoing(uuid, handle)
                }
                CXAction::AnswerCall { uuid } => provider.answer(uuid),
                CXAction::EndCall { uuid } => provider.end(uuid),
                CXAction::HoldCall { uuid } => provider.hold(uuid),
                CXAction::ResumeCall { uuid } => provider.resume(uuid),
            };
            if let Err(e) = result {
                return Err(e);
            }
            self.applied.push(action.clone());
        }
        Ok(())
    }

    pub fn applied(&self) -> &[CXAction] {
        &self.applied
    }
}

/// One write an action set performs: the accessory, the
/// characteristic, and the value to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HMAction {
    pub accessory_name: String,
    pub characteristic: String,
    pub value: String,
}

impl HMAction {
    pub fn new(accessory_name: &str, characteristic: &str, value: &str) -> Self {
        Self {
            accessory_name: accessory_name.to_string(),
            characteristic: characteristic.to_string(),
            value: value.to_string(),
        }
    }
}

/// A named set of writes, run together.
#[derive(Debug, Clone, Default)]
pub struct HMActionSet {
    pub name: String,
    pub actions: Vec<HMAction>,
}

impl HMActionSet {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            actions: Vec::new(),
        }
    }

    pub fn add_action(&mut self, action: HMAction) {
        self.actions.push(action);
    }
}

/// A trigger: when enabled, firing it runs its action sets in
/// order. Firing a disabled trigger is an error.
#[derive(Debug, Clone)]
pub struct HMTrigger {
    pub name: String,
    pub action_sets: Vec<String>,
    pub enabled: bool,
    pub fire_count: u32,
}

impl HMTrigger {
    pub fn new(name: &str, action_sets: Vec<String>) -> Self {
        Self {
            name: name.to_string(),
            action_sets,
            enabled: true,
            fire_count: 0,
        }
    }
}

/// Home automation: action sets and triggers over a small
/// in-memory accessory state map (accessory name to
/// characteristic values). Executing an action set writes every
/// value it names; unknown accessories are an error.
#[derive(Debug, Default)]
pub struct HomeAutomationCenter {
    action_sets: HashMap<String, HMActionSet>,
    triggers: HashMap<String, HMTrigger>,
    state: HashMap<String, HashMap<String, String>>,
}

impl HomeAutomationCenter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_action_set(&mut self, set: HMActionSet) {
        self.action_sets.insert(set.name.clone(), set);
    }

    pub fn add_trigger(&mut self, trigger: HMTrigger) {
        self.triggers.insert(trigger.name.clone(), trigger);
    }

    pub fn set_enabled(&mut self, trigger: &str, enabled: bool) -> Result<(), ServicesError> {
        match self.triggers.get_mut(trigger) {
            Some(t) => {
                t.enabled = enabled;
                Ok(())
            }
            None => Err(ServicesError::InvalidState(format!(
                "unknown trigger: {trigger}"
            ))),
        }
    }

    /// Run one action set. Every write lands in the state map.
    pub fn execute_action_set(&mut self, name: &str) -> Result<u32, ServicesError> {
        let set = self
            .action_sets
            .get(name)
            .ok_or_else(|| ServicesError::InvalidState(format!("unknown action set: {name}")))?
            .clone();
        let mut written = 0;
        for action in &set.actions {
            self.state
                .entry(action.accessory_name.clone())
                .or_default()
                .insert(action.characteristic.clone(), action.value.clone());
            written += 1;
        }
        Ok(written)
    }

    /// Fire a trigger: runs its action sets in order and counts
    /// the fire. A disabled trigger is an error.
    pub fn fire_trigger(&mut self, name: &str) -> Result<u32, ServicesError> {
        let trigger = self
            .triggers
            .get(name)
            .ok_or_else(|| ServicesError::InvalidState(format!("unknown trigger: {name}")))?
            .clone();
        if !trigger.enabled {
            return Err(ServicesError::InvalidState(format!(
                "trigger disabled: {name}"
            )));
        }
        let mut written = 0;
        for set_name in &trigger.action_sets {
            written += self.execute_action_set(set_name)?;
        }
        self.triggers.get_mut(name).unwrap().fire_count += 1;
        Ok(written)
    }

    pub fn characteristic(&self, accessory: &str, name: &str) -> Option<&str> {
        self.state
            .get(accessory)
            .and_then(|m| m.get(name))
            .map(|s| s.as_str())
    }

    pub fn fire_count(&self, trigger: &str) -> u32 {
        self.triggers
            .get(trigger)
            .map(|t| t.fire_count)
            .unwrap_or(0)
    }
}

/// One row in a list template: text, optional detail, and
/// whether picking it is allowed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CPListItem {
    pub text: String,
    pub detail: Option<String>,
    pub enabled: bool,
}

impl CPListItem {
    pub fn new(text: &str) -> Self {
        Self {
            text: text.to_string(),
            detail: None,
            enabled: true,
        }
    }

    pub fn with_detail(mut self, detail: &str) -> Self {
        self.detail = Some(detail.to_string());
        self
    }
}

/// One section of a list template: a title and its rows.
#[derive(Debug, Clone, Default)]
pub struct CPListSection {
    pub title: String,
    pub items: Vec<CPListItem>,
}

impl CPListSection {
    pub fn new(title: &str, items: Vec<CPListItem>) -> Self {
        Self {
            title: title.to_string(),
            items,
        }
    }
}

/// A list template: sections of rows. Selecting a disabled row
/// is an error; selecting an enabled row records the pick.
#[derive(Debug, Default)]
pub struct CPListTemplate {
    pub title: String,
    sections: Vec<CPListSection>,
    selected: Vec<String>,
}

impl CPListTemplate {
    pub fn new(title: &str) -> Self {
        Self {
            title: title.to_string(),
            sections: Vec::new(),
            selected: Vec::new(),
        }
    }

    pub fn add_section(&mut self, section: CPListSection) {
        self.sections.push(section);
    }

    pub fn sections(&self) -> &[CPListSection] {
        &self.sections
    }

    pub fn item_count(&self) -> usize {
        self.sections.iter().map(|s| s.items.len()).sum()
    }

    pub fn select(&mut self, text: &str) -> Result<(), ServicesError> {
        let item = self
            .sections
            .iter()
            .flat_map(|s| s.items.iter())
            .find(|i| i.text == text);
        match item {
            Some(i) if i.enabled => {
                self.selected.push(text.to_string());
                Ok(())
            }
            Some(_) => Err(ServicesError::InvalidState(format!(
                "list item disabled: {text}"
            ))),
            None => Err(ServicesError::InvalidState(format!(
                "no list item: {text}"
            ))),
        }
    }

    pub fn selected(&self) -> &[String] {
        &self.selected
    }
}

/// One button on a grid template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CPGridButton {
    pub title: String,
    pub image_name: String,
}

impl CPGridButton {
    pub fn new(title: &str, image_name: &str) -> Self {
        Self {
            title: title.to_string(),
            image_name: image_name.to_string(),
        }
    }
}

/// A grid of buttons. Pressing a button records it.
#[derive(Debug, Default)]
pub struct CPGridTemplate {
    pub title: String,
    buttons: Vec<CPGridButton>,
    pressed: Vec<String>,
}

impl CPGridTemplate {
    pub fn new(title: &str) -> Self {
        Self {
            title: title.to_string(),
            buttons: Vec::new(),
            pressed: Vec::new(),
        }
    }

    pub fn add_button(&mut self, button: CPGridButton) {
        self.buttons.push(button);
    }

    pub fn buttons(&self) -> &[CPGridButton] {
        &self.buttons
    }

    pub fn press(&mut self, title: &str) -> Result<(), ServicesError> {
        if self.buttons.iter().any(|b| b.title == title) {
            self.pressed.push(title.to_string());
            Ok(())
        } else {
            Err(ServicesError::InvalidState(format!(
                "no grid button: {title}"
            )))
        }
    }

    pub fn pressed(&self) -> &[String] {
        &self.pressed
    }
}

/// An alert template: a title, message, and actions. Presenting
/// twice or dismissing before presenting is an error.
#[derive(Debug, Default)]
pub struct CPAlertTemplate {
    pub title: String,
    pub message: String,
    actions: Vec<String>,
    presented: bool,
    chosen: Option<String>,
}

impl CPAlertTemplate {
    pub fn new(title: &str, message: &str, actions: Vec<String>) -> Self {
        Self {
            title: title.to_string(),
            message: message.to_string(),
            actions,
            presented: false,
            chosen: None,
        }
    }

    pub fn actions(&self) -> &[String] {
        &self.actions
    }

    pub fn is_presented(&self) -> bool {
        self.presented
    }

    pub fn present(&mut self) -> Result<(), ServicesError> {
        if self.presented {
            return Err(ServicesError::InvalidState(
                "alert already presented".to_string(),
            ));
        }
        self.presented = true;
        Ok(())
    }

    /// Choose an action; choosing dismisses the alert.
    pub fn choose(&mut self, action: &str) -> Result<(), ServicesError> {
        if !self.presented {
            return Err(ServicesError::InvalidState(
                "alert not presented".to_string(),
            ));
        }
        if !self.actions.iter().any(|a| a == action) {
            return Err(ServicesError::InvalidState(format!(
                "no alert action: {action}"
            )));
        }
        self.chosen = Some(action.to_string());
        self.presented = false;
        Ok(())
    }

    pub fn chosen(&self) -> Option<&str> {
        self.chosen.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_center_invokes_by_phrase_and_counts() {
        let mut center = ShortcutCenter::new();
        center.register(SiriShortcut::new("Play focus", "PlayMedia"));
        center.register(SiriShortcut::new("Start a run", "StartWorkout"));
        assert_eq!(
            center.invoke("Play focus").unwrap().intent_name,
            "PlayMedia"
        );
        center.invoke("Play focus").unwrap();
        assert_eq!(center.invocation_count("Play focus"), 2);
        assert_eq!(center.total_invocations(), 2);
        assert!(center.invoke("Unknown phrase").is_err());
    }

    #[test]
    fn call_observer_tracks_states_and_controller_runs_transactions() {
        let mut observer = CXCallObserver::new();
        observer.report("call-1", "Ana", "incoming");
        observer.report("call-1", "Ana", "active");
        observer.report("call-2", "Ben", "outgoing");
        assert_eq!(observer.calls().len(), 2);
        assert_eq!(
            observer.changes(),
            &["call-1:incoming", "call-1:active", "call-2:outgoing"]
        );

        let config = CXProviderConfiguration::new("SpyPhone");
        assert_eq!(config.localized_name, "SpyPhone");
        assert!(!config.supports_video);

        let mut provider = crate::callkit::CallProvider::new();
        let mut controller = CXCallController::new();
        let mut tx = CXTransaction::new();
        tx.add(CXAction::StartCall {
            uuid: "call-1".to_string(),
            handle: "Ana".to_string(),
        });
        tx.add(CXAction::AnswerCall {
            uuid: "call-1".to_string(),
        });
        tx.add(CXAction::HoldCall {
            uuid: "call-1".to_string(),
        });
        tx.add(CXAction::ResumeCall {
            uuid: "call-1".to_string(),
        });
        tx.add(CXAction::EndCall {
            uuid: "call-1".to_string(),
        });
        controller.request_transaction(&tx, &mut provider).unwrap();
        assert_eq!(controller.applied().len(), 5);
        assert!(provider.call("call-1").is_none() || provider.active_calls().is_empty());

        // A transaction stops at the first failing action.
        let mut bad = CXTransaction::new();
        bad.add(CXAction::EndCall {
            uuid: "call-missing".to_string(),
        });
        assert!(controller.request_transaction(&bad, &mut provider).is_err());
    }

    #[test]
    fn action_sets_write_and_triggers_fire_in_order() {
        let mut center = HomeAutomationCenter::new();
        let mut evening = HMActionSet::new("Evening");
        evening.add_action(HMAction::new("Lamp", "Brightness", "80"));
        evening.add_action(HMAction::new("Lamp", "On", "true"));
        center.add_action_set(evening);
        let mut morning = HMActionSet::new("Morning");
        morning.add_action(HMAction::new("Lamp", "Brightness", "100"));
        center.add_action_set(morning);
        center.add_trigger(HMTrigger::new(
            "Sunset",
            vec!["Evening".to_string(), "Morning".to_string()],
        ));
        assert_eq!(center.fire_trigger("Sunset").unwrap(), 3);
        assert_eq!(center.characteristic("Lamp", "Brightness"), Some("100"));
        assert_eq!(center.characteristic("Lamp", "On"), Some("true"));
        assert_eq!(center.fire_count("Sunset"), 1);
        center.set_enabled("Sunset", false).unwrap();
        assert!(center.fire_trigger("Sunset").is_err());
        assert!(center.execute_action_set("Missing").is_err());
    }

    #[test]
    fn list_template_selects_and_grid_and_alert_record_picks() {
        let mut list = CPListTemplate::new("Playlists");
        list.add_section(CPListSection::new(
            "Favorites",
            vec![
                CPListItem::new("Focus"),
                CPListItem::new("Sleep").with_detail("8 hours"),
            ],
        ));
        list.add_section(CPListSection::new(
            "Recent",
            vec![CPListItem {
                text: "Gone".to_string(),
                detail: None,
                enabled: false,
            }],
        ));
        assert_eq!(list.item_count(), 3);
        list.select("Sleep").unwrap();
        assert_eq!(list.selected(), &["Sleep"]);
        assert!(list.select("Gone").is_err());
        assert!(list.select("Missing").is_err());

        let mut grid = CPGridTemplate::new("Apps");
        grid.add_button(CPGridButton::new("Maps", "map"));
        grid.add_button(CPGridButton::new("Music", "music"));
        grid.press("Music").unwrap();
        assert_eq!(grid.pressed(), &["Music"]);
        assert!(grid.press("Missing").is_err());

        let mut alert = CPAlertTemplate::new(
            "End navigation?",
            "The route will stop.",
            vec!["End".to_string(), "Cancel".to_string()],
        );
        assert!(alert.choose("End").is_err());
        alert.present().unwrap();
        alert.choose("End").unwrap();
        assert_eq!(alert.chosen(), Some("End"));
        assert!(!alert.is_presented());
    }
}
