//! More services round 3: Siri intent parameter resolution and
//! voice shortcuts, CallKit call directories, HomeKit zones,
//! scenes and firmware updates, and CarPlay map, now-playing,
//! information, and search templates.
//!
//! Milestone 65. Everything is in-memory state: intent
//! parameters resolve against caller-given values, voice
//! shortcuts map phrases to intents, the call directory is a
//! caller-given number list, scenes record the actions they
//! would apply, firmware progress is caller-driven, and CarPlay
//! templates hold the lists the app handed them. Nothing here
//! talks to Siri, telephony, a home hub, or a car.

use crate::siri::IntentKind;
use crate::ServicesError;
use std::collections::HashMap;

/// How one intent parameter resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntentParameterResolution {
    Success(String),
    NeedsValue,
    Disambiguation(Vec<String>),
    ConfirmationRequired(String),
    Unsupported,
}

/// Resolves intent parameters against caller-given values: a
/// known value succeeds, a missing value needs one, and a value
/// with candidates asks for disambiguation.
#[derive(Debug, Default)]
pub struct IntentParameterResolver {
    values: HashMap<String, String>,
    candidates: HashMap<String, Vec<String>>,
}

impl IntentParameterResolver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_value(&mut self, parameter: &str, value: &str) {
        self.values
            .insert(parameter.to_string(), value.to_string());
    }

    pub fn set_candidates(&mut self, parameter: &str, candidates: Vec<String>) {
        self.candidates.insert(parameter.to_string(), candidates);
    }

    pub fn resolve(&self, parameter: &str) -> IntentParameterResolution {
        if let Some(value) = self.values.get(parameter) {
            return IntentParameterResolution::Success(value.clone());
        }
        if let Some(candidates) = self.candidates.get(parameter) {
            if candidates.len() == 1 {
                return IntentParameterResolution::Success(candidates[0].clone());
            }
            return IntentParameterResolution::Disambiguation(candidates.clone());
        }
        IntentParameterResolution::NeedsValue
    }
}

/// One voice shortcut: the phrase the user says and the intent
/// it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceShortcut {
    pub phrase: String,
    pub kind: IntentKind,
}

impl VoiceShortcut {
    pub fn new(phrase: &str, kind: IntentKind) -> Self {
        Self {
            phrase: phrase.to_string(),
            kind,
        }
    }
}

/// Voice shortcuts by phrase: add, remove, and invoke. Invoking
/// an unknown phrase is an error; invoking counts.
#[derive(Debug, Default)]
pub struct VoiceShortcutCenter {
    shortcuts: HashMap<String, VoiceShortcut>,
    invocations: HashMap<String, u32>,
}

impl VoiceShortcutCenter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, shortcut: VoiceShortcut) {
        self.invocations
            .entry(shortcut.phrase.clone())
            .or_insert(0);
        self.shortcuts.insert(shortcut.phrase.clone(), shortcut);
    }

    pub fn remove(&mut self, phrase: &str) -> bool {
        self.shortcuts.remove(phrase).is_some()
    }

    pub fn invoke(&mut self, phrase: &str) -> Result<&VoiceShortcut, ServicesError> {
        if !self.shortcuts.contains_key(phrase) {
            return Err(ServicesError::UnknownIntent(phrase.to_string()));
        }
        *self.invocations.get_mut(phrase).unwrap() += 1;
        Ok(self.shortcuts.get(phrase).unwrap())
    }

    pub fn invocation_count(&self, phrase: &str) -> u32 {
        self.invocations.get(phrase).copied().unwrap_or(0)
    }

    pub fn phrases(&self) -> Vec<String> {
        let mut phrases: Vec<String> = self.shortcuts.keys().cloned().collect();
        phrases.sort();
        phrases
    }
}

/// What a call directory says about a number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectoryVerdict {
    Block,
    Identify(String),
}

/// One call directory entry: a number and what to do with it.
/// Identify carries the label to show for the number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallDirectoryEntry {
    pub number: String,
    pub label: Option<String>,
    pub block: bool,
}

impl CallDirectoryEntry {
    pub fn block(number: &str) -> Self {
        Self {
            number: number.to_string(),
            label: None,
            block: true,
        }
    }

    pub fn identify(number: &str, label: &str) -> Self {
        Self {
            number: number.to_string(),
            label: Some(label.to_string()),
            block: false,
        }
    }
}

/// A call directory extension: the numbers it blocks or
/// identifies. Lookup is exact; unknown numbers get no verdict.
#[derive(Debug, Default)]
pub struct CallDirectoryExtension {
    entries: HashMap<String, CallDirectoryEntry>,
}

impl CallDirectoryExtension {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, entry: CallDirectoryEntry) {
        self.entries.insert(entry.number.clone(), entry);
    }

    pub fn remove(&mut self, number: &str) -> bool {
        self.entries.remove(number).is_some()
    }

    pub fn lookup(&self, number: &str) -> Option<DirectoryVerdict> {
        self.entries.get(number).map(|entry| {
            if entry.block {
                DirectoryVerdict::Block
            } else {
                DirectoryVerdict::Identify(entry.label.clone().unwrap_or_default())
            }
        })
    }

    pub fn blocked_count(&self) -> usize {
        self.entries.values().filter(|e| e.block).count()
    }

    pub fn identified_count(&self) -> usize {
        self.entries.values().filter(|e| !e.block).count()
    }
}

/// Manages a call directory extension: enabled state and how
/// many times it was reloaded. Reloading while disabled is an
/// error.
#[derive(Debug, Default)]
pub struct CallDirectoryManager {
    enabled: bool,
    reloads: u32,
}

impl CallDirectoryManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn reload_extension(&mut self) -> Result<u32, ServicesError> {
        if !self.enabled {
            return Err(ServicesError::InvalidState(
                "call directory extension is disabled".to_string(),
            ));
        }
        self.reloads += 1;
        Ok(self.reloads)
    }

    pub fn reloads(&self) -> u32 {
        self.reloads
    }
}

/// A HomeKit zone: a name and the rooms in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeZone {
    pub name: String,
    pub rooms: Vec<String>,
}

impl HomeZone {
    pub fn new(name: &str, rooms: Vec<String>) -> Self {
        Self {
            name: name.to_string(),
            rooms,
        }
    }

    pub fn contains_room(&self, room: &str) -> bool {
        self.rooms.iter().any(|r| r == room)
    }
}

/// One scene action: set a characteristic on an accessory in a
/// home to a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneAction {
    pub home: String,
    pub accessory: String,
    pub characteristic: String,
    pub value: String,
}

impl SceneAction {
    pub fn new(home: &str, accessory: &str, characteristic: &str, value: &str) -> Self {
        Self {
            home: home.to_string(),
            accessory: accessory.to_string(),
            characteristic: characteristic.to_string(),
            value: value.to_string(),
        }
    }
}

/// A HomeKit scene: a name and the actions activating it applies.
/// Activation returns the actions in order; the record is what
/// a test asserts, the home applies them.
#[derive(Debug, Clone)]
pub struct HomeScene {
    pub name: String,
    pub actions: Vec<SceneAction>,
    activations: u32,
}

impl HomeScene {
    pub fn new(name: &str, actions: Vec<SceneAction>) -> Self {
        Self {
            name: name.to_string(),
            actions,
            activations: 0,
        }
    }

    pub fn activate(&mut self) -> &[SceneAction] {
        self.activations += 1;
        &self.actions
    }

    pub fn activations(&self) -> u32 {
        self.activations
    }
}

/// A firmware update for one accessory: current and target
/// versions and caller-driven progress, clamped to 0..=1.
/// Complete only at 1.0.
#[derive(Debug, Clone)]
pub struct FirmwareUpdate {
    pub accessory: String,
    pub current_version: String,
    pub target_version: String,
    progress: f32,
}

impl FirmwareUpdate {
    pub fn new(accessory: &str, current_version: &str, target_version: &str) -> Self {
        Self {
            accessory: accessory.to_string(),
            current_version: current_version.to_string(),
            target_version: target_version.to_string(),
            progress: 0.0,
        }
    }

    pub fn advance(&mut self, fraction: f32) {
        self.progress = (self.progress + fraction).clamp(0.0, 1.0);
    }

    pub fn progress(&self) -> f32 {
        self.progress
    }

    pub fn is_complete(&self) -> bool {
        self.progress >= 1.0
    }
}

/// A CarPlay map template: buttons and a trip preview with an
/// origin, a destination, and an ETA in minutes.
#[derive(Debug, Default)]
pub struct CPMapTemplate {
    buttons: Vec<String>,
    trip_origin: Option<String>,
    trip_destination: Option<String>,
    trip_eta_mins: Option<u32>,
}

impl CPMapTemplate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_button(&mut self, title: &str) {
        self.buttons.push(title.to_string());
    }

    pub fn buttons(&self) -> &[String] {
        &self.buttons
    }

    pub fn start_trip_preview(&mut self, origin: &str, destination: &str, eta_mins: u32) {
        self.trip_origin = Some(origin.to_string());
        self.trip_destination = Some(destination.to_string());
        self.trip_eta_mins = Some(eta_mins);
    }

    pub fn trip_preview(&self) -> Option<(&str, &str, u32)> {
        match (&self.trip_origin, &self.trip_destination, self.trip_eta_mins) {
            (Some(origin), Some(destination), Some(eta)) => {
                Some((origin.as_str(), destination.as_str(), eta))
            }
            _ => None,
        }
    }
}

/// A CarPlay now-playing template: an up-next list and the index
/// of the track playing. Advancing past the end stays on the
/// last track.
#[derive(Debug, Default)]
pub struct CPNowPlayingTemplate {
    up_next: Vec<String>,
    current: usize,
}

impl CPNowPlayingTemplate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_up_next(&mut self, tracks: Vec<String>) {
        self.up_next = tracks;
        self.current = 0;
    }

    pub fn current_track(&self) -> Option<&str> {
        self.up_next.get(self.current).map(String::as_str)
    }

    pub fn next_track(&mut self) -> Option<&str> {
        if self.current + 1 < self.up_next.len() {
            self.current += 1;
        }
        self.current_track()
    }

    pub fn up_next_count(&self) -> usize {
        self.up_next.len()
    }
}

/// A CarPlay information template: a title, key/value items, and
/// actions. Selecting an action returns its title; an unknown
/// index is an error.
#[derive(Debug, Default)]
pub struct CPInformationTemplate {
    title: String,
    items: Vec<(String, String)>,
    actions: Vec<String>,
    selected: Vec<String>,
}

impl CPInformationTemplate {
    pub fn new(title: &str) -> Self {
        Self {
            title: title.to_string(),
            items: Vec::new(),
            actions: Vec::new(),
            selected: Vec::new(),
        }
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn add_item(&mut self, key: &str, value: &str) {
        self.items.push((key.to_string(), value.to_string()));
    }

    pub fn add_action(&mut self, title: &str) {
        self.actions.push(title.to_string());
    }

    pub fn select_action(&mut self, index: usize) -> Result<&str, ServicesError> {
        match self.actions.get(index) {
            Some(action) => {
                self.selected.push(action.clone());
                Ok(self.selected.last().unwrap().as_str())
            }
            None => Err(ServicesError::InvalidState(format!(
                "no information action at index {index}"
            ))),
        }
    }

    pub fn selected_actions(&self) -> &[String] {
        &self.selected
    }
}

/// A CarPlay search template: the query and the results the app
/// handed it. Selecting a result returns it; an unknown index
/// is an error.
#[derive(Debug, Default)]
pub struct CPSearchTemplate {
    query: String,
    results: Vec<String>,
    selected: Vec<String>,
}

impl CPSearchTemplate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn search(&mut self, query: &str, results: Vec<String>) {
        self.query = query.to_string();
        self.results = results;
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn results(&self) -> &[String] {
        &self.results
    }

    pub fn select(&mut self, index: usize) -> Result<&str, ServicesError> {
        match self.results.get(index) {
            Some(result) => {
                self.selected.push(result.clone());
                Ok(self.selected.last().unwrap().as_str())
            }
            None => Err(ServicesError::InvalidState(format!(
                "no search result at index {index}"
            ))),
        }
    }

    pub fn selected(&self) -> &[String] {
        &self.selected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intent_parameter_resolution_success_needs_value_disambiguation() {
        let mut resolver = IntentParameterResolver::new();
        resolver.set_value("workout_type", "Running");
        resolver.set_candidates("playlist", vec!["Morning".to_string(), "Evening".to_string()]);
        resolver.set_candidates("device", vec!["Phone".to_string()]);
        assert_eq!(
            resolver.resolve("workout_type"),
            IntentParameterResolution::Success("Running".to_string())
        );
        assert_eq!(
            resolver.resolve("device"),
            IntentParameterResolution::Success("Phone".to_string())
        );
        assert_eq!(
            resolver.resolve("playlist"),
            IntentParameterResolution::Disambiguation(vec![
                "Morning".to_string(),
                "Evening".to_string()
            ])
        );
        assert_eq!(
            resolver.resolve("recipient"),
            IntentParameterResolution::NeedsValue
        );
    }

    #[test]
    fn voice_shortcut_center_invoke_by_phrase() {
        let mut center = VoiceShortcutCenter::new();
        center.add(VoiceShortcut::new("play my workout", IntentKind::PlayMedia));
        center.add(VoiceShortcut::new("directions home", IntentKind::GetDirections));
        assert!(center.invoke("play my workout").is_ok());
        assert!(center.invoke("play my workout").is_ok());
        assert!(center.invoke("unknown phrase").is_err());
        assert_eq!(center.invocation_count("play my workout"), 2);
        assert_eq!(center.invocation_count("directions home"), 0);
        assert_eq!(center.phrases(), vec!["directions home", "play my workout"]);
        assert!(center.remove("directions home"));
        assert!(!center.remove("directions home"));
    }

    #[test]
    fn call_directory_blocks_identifies_and_counts() {
        let mut directory = CallDirectoryExtension::new();
        directory.add(CallDirectoryEntry::block("+1-555-0100"));
        directory.add(CallDirectoryEntry::identify("+1-555-0101", "Mom"));
        directory.add(CallDirectoryEntry::identify("+1-555-0102", "Work"));
        assert_eq!(directory.lookup("+1-555-0100"), Some(DirectoryVerdict::Block));
        assert_eq!(
            directory.lookup("+1-555-0101"),
            Some(DirectoryVerdict::Identify("Mom".to_string()))
        );
        assert_eq!(directory.lookup("+1-555-0199"), None);
        assert_eq!(directory.blocked_count(), 1);
        assert_eq!(directory.identified_count(), 2);
        assert!(directory.remove("+1-555-0102"));
        assert_eq!(directory.identified_count(), 1);
    }

    #[test]
    fn call_directory_manager_reload_needs_enabled() {
        let mut manager = CallDirectoryManager::new();
        assert!(manager.reload_extension().is_err());
        manager.set_enabled(true);
        assert_eq!(manager.reload_extension().unwrap(), 1);
        assert_eq!(manager.reload_extension().unwrap(), 2);
        assert_eq!(manager.reloads(), 2);
    }

    #[test]
    fn scene_activates_actions_in_order() {
        let mut scene = HomeScene::new(
            "Good night",
            vec![
                SceneAction::new("Home", "Lamp", "On", "false"),
                SceneAction::new("Home", "Lock", "Locked", "true"),
            ],
        );
        let applied = scene.activate();
        assert_eq!(applied.len(), 2);
        assert_eq!(applied[0].accessory, "Lamp");
        assert_eq!(applied[1].characteristic, "Locked");
        assert_eq!(scene.activations(), 1);
        let zone = HomeZone::new("Upstairs", vec!["Bedroom".to_string(), "Bath".to_string()]);
        assert!(zone.contains_room("Bedroom"));
        assert!(!zone.contains_room("Kitchen"));
    }

    #[test]
    fn firmware_update_progress_clamps_and_completes() {
        let mut update = FirmwareUpdate::new("Lamp", "1.0", "1.1");
        assert!(!update.is_complete());
        update.advance(0.6);
        assert!((update.progress() - 0.6).abs() < f32::EPSILON);
        update.advance(0.9);
        assert_eq!(update.progress(), 1.0);
        assert!(update.is_complete());
        update.advance(-2.0);
        assert_eq!(update.progress(), 0.0);
    }

    #[test]
    fn map_template_trip_preview_and_buttons() {
        let mut template = CPMapTemplate::new();
        assert!(template.trip_preview().is_none());
        template.add_button("Overview");
        template.add_button("Mute");
        template.start_trip_preview("Home", "Office", 21);
        assert_eq!(template.buttons().len(), 2);
        assert_eq!(
            template.trip_preview(),
            Some(("Home", "Office", 21))
        );
    }

    #[test]
    fn now_playing_advances_and_stays_on_last_track() {
        let mut template = CPNowPlayingTemplate::new();
        template.set_up_next(vec![
            "Track A".to_string(),
            "Track B".to_string(),
            "Track C".to_string(),
        ]);
        assert_eq!(template.current_track(), Some("Track A"));
        assert_eq!(template.next_track(), Some("Track B"));
        assert_eq!(template.next_track(), Some("Track C"));
        assert_eq!(template.next_track(), Some("Track C"));
        assert_eq!(template.up_next_count(), 3);
    }

    #[test]
    fn information_and_search_templates_select() {
        let mut info = CPInformationTemplate::new("Trip details");
        info.add_item("Distance", "21 km");
        info.add_action("Start");
        info.add_action("Cancel");
        assert_eq!(info.select_action(0).unwrap(), "Start");
        assert!(info.select_action(5).is_err());
        assert_eq!(info.selected_actions(), vec!["Start"]);

        let mut search = CPSearchTemplate::new();
        search.search(
            "coffee",
            vec!["Cafe A".to_string(), "Cafe B".to_string()],
        );
        assert_eq!(search.query(), "coffee");
        assert_eq!(search.select(1).unwrap(), "Cafe B");
        assert!(search.select(9).is_err());
        assert_eq!(search.selected(), vec!["Cafe B"]);
    }
}
