//! More services round 4: Siri intent parameter schemas and
//! donation counting; CallKit provider report sequences and
//! call statistics; HomeKit room planning and characteristic
//! value ranges; CarPlay list paging and alert flows with
//! styled actions.
//!
//! Milestone 72. Each service stays a mock over in-memory
//! state: intents validate and handle against the handler's
//! own state, calls move through their states, accessories
//! take ranged values, and templates page and dismiss.
//! Nothing here talks to Siri, telephony, a home hub, or a car.

use crate::callkit::{CallProvider, CallState};
use crate::homekit::HMHomeManager;
use crate::round2::{CPAlertTemplate, CPListItem, CPListTemplate};
use crate::siri::{IntentKind, IntentResult, SiriHandler, SiriIntent};
use crate::ServicesError;
use std::collections::HashMap;

// ---------------------------------------------------------------- SiriKit

/// The value type a schema parameter expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParameterType4 {
    Text,
    Number,
    Bool,
}

/// One schema parameter: name, type, and whether it must be
/// present.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParameterSpec4 {
    pub name: String,
    pub value_type: ParameterType4,
    pub required: bool,
}

impl ParameterSpec4 {
    pub fn required(name: &str, value_type: ParameterType4) -> Self {
        Self {
            name: name.to_string(),
            value_type,
            required: true,
        }
    }

    pub fn optional(name: &str, value_type: ParameterType4) -> Self {
        Self {
            name: name.to_string(),
            value_type,
            required: false,
        }
    }

    fn check(&self, value: &str) -> Result<(), ServicesError> {
        let ok = match self.value_type {
            ParameterType4::Text => !value.is_empty(),
            ParameterType4::Number => value.parse::<f64>().is_ok(),
            ParameterType4::Bool => value == "true" || value == "false",
        };
        if ok {
            Ok(())
        } else {
            Err(ServicesError::InvalidState(format!(
                "parameter {} expects {:?}, got {value}",
                self.name, self.value_type
            )))
        }
    }
}

/// A parameter schema for one intent kind. The built-in
/// schemas mirror what `SiriHandler::handle` requires, plus
/// typed optional parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntentSchema4 {
    pub kind: IntentKind,
    pub parameters: Vec<ParameterSpec4>,
}

impl IntentSchema4 {
    pub fn new(kind: IntentKind, parameters: Vec<ParameterSpec4>) -> Self {
        Self { kind, parameters }
    }

    /// The schema for a built-in kind; `Custom` kinds carry no
    /// required parameters.
    pub fn builtin(kind: &IntentKind) -> Self {
        let parameters = match kind {
            IntentKind::StartWorkout => vec![
                ParameterSpec4::required("workout_type", ParameterType4::Text),
                ParameterSpec4::optional("duration_minutes", ParameterType4::Number),
            ],
            IntentKind::SendMessage => vec![
                ParameterSpec4::required("recipient", ParameterType4::Text),
                ParameterSpec4::required("message", ParameterType4::Text),
            ],
            IntentKind::SearchPhotos => vec![
                ParameterSpec4::required("query", ParameterType4::Text),
                ParameterSpec4::optional("limit", ParameterType4::Number),
            ],
            IntentKind::PlayMedia => vec![
                ParameterSpec4::required("media", ParameterType4::Text),
                ParameterSpec4::optional("shuffle", ParameterType4::Bool),
            ],
            IntentKind::GetDirections => vec![
                ParameterSpec4::required("destination", ParameterType4::Text),
                ParameterSpec4::optional("avoid_tolls", ParameterType4::Bool),
            ],
            IntentKind::Custom(_) => Vec::new(),
        };
        Self::new(kind.clone(), parameters)
    }

    /// Validate an intent against the schema: missing required
    /// parameters and mistyped values are errors. Parameters
    /// the schema does not name pass through.
    pub fn validate(&self, intent: &SiriIntent) -> Result<(), ServicesError> {
        if intent.kind != self.kind {
            return Err(ServicesError::InvalidState(format!(
                "schema for {:?} cannot validate {:?}",
                self.kind, intent.kind
            )));
        }
        for spec in &self.parameters {
            match intent.parameters.get(&spec.name) {
                Some(value) => spec.check(value)?,
                None if spec.required => {
                    return Err(ServicesError::MissingParameter(spec.name.clone()))
                }
                None => {}
            }
        }
        Ok(())
    }

    /// Validate, then handle through `handler`.
    pub fn handle(
        &self,
        handler: &mut SiriHandler,
        intent: &SiriIntent,
    ) -> Result<IntentResult, ServicesError> {
        self.validate(intent)?;
        handler.handle(intent)
    }
}

/// Donation counting: re-donating the same intent (kind plus
/// phrase) counts up instead of duplicating, and suggestions
/// come back most-donated first.
#[derive(Debug, Default)]
pub struct DonationCenter4 {
    counts: Vec<(SiriIntent, u32)>,
}

impl DonationCenter4 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn donate(&mut self, intent: SiriIntent) {
        if let Some((_, count)) = self.counts.iter_mut().find(|(existing, _)| {
            existing.kind == intent.kind
                && existing.suggested_invocation_phrase
                    == intent.suggested_invocation_phrase
        }) {
            *count += 1;
        } else {
            self.counts.push((intent, 1));
        }
    }

    pub fn donation_count(&self, intent: &SiriIntent) -> u32 {
        self.counts
            .iter()
            .find(|(existing, _)| {
                existing.kind == intent.kind
                    && existing.suggested_invocation_phrase
                        == intent.suggested_invocation_phrase
            })
            .map(|(_, count)| *count)
            .unwrap_or(0)
    }

    pub fn total_donations(&self) -> u32 {
        self.counts.iter().map(|(_, count)| count).sum()
    }

    /// The `limit` most-donated intents; ties keep donation
    /// order.
    pub fn suggestions(&self, limit: usize) -> Vec<&SiriIntent> {
        let mut ranked: Vec<(&SiriIntent, u32)> =
            self.counts.iter().map(|(i, c)| (i, *c)).collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1));
        ranked.into_iter().take(limit).map(|(i, _)| i).collect()
    }
}

// ---------------------------------------------------------------- CallKit

/// One provider report about a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallUpdate4 {
    Incoming { handle: String },
    Outgoing { handle: String },
    Answered,
    Held,
    Resumed,
    Ended,
}

/// A provider report session over `CallProvider`: reports go
/// through the provider's state machine and are logged in
/// order as (uuid, update) pairs.
#[derive(Debug, Default)]
pub struct ProviderSession4 {
    provider: CallProvider,
    log: Vec<(String, CallUpdate4)>,
}

impl ProviderSession4 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn report(&mut self, uuid: &str, update: CallUpdate4) -> Result<(), ServicesError> {
        match &update {
            CallUpdate4::Incoming { handle } => {
                self.provider.report_incoming(uuid, handle)?
            }
            CallUpdate4::Outgoing { handle } => {
                self.provider.report_outgoing(uuid, handle)?
            }
            CallUpdate4::Answered => self.provider.answer(uuid)?,
            CallUpdate4::Held => self.provider.hold(uuid)?,
            CallUpdate4::Resumed => self.provider.resume(uuid)?,
            CallUpdate4::Ended => self.provider.end(uuid)?,
        }
        self.log.push((uuid.to_string(), update));
        Ok(())
    }

    /// Advance a call's active duration.
    pub fn tick(&mut self, uuid: &str, seconds: u64) -> Result<(), ServicesError> {
        self.provider.tick(uuid, seconds)
    }

    pub fn report_count(&self) -> usize {
        self.log.len()
    }

    pub fn reports(&self) -> &[(String, CallUpdate4)] {
        &self.log
    }

    pub fn provider(&self) -> &CallProvider {
        &self.provider
    }

    /// The updates reported for one call, in order.
    pub fn updates_for(&self, uuid: &str) -> Vec<&CallUpdate4> {
        self.log
            .iter()
            .filter(|(id, _)| id == uuid)
            .map(|(_, update)| update)
            .collect()
    }
}

/// Call tallies over a provider's calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CallStats4 {
    pub total: usize,
    pub answered: usize,
    pub missed: usize,
    pub outgoing: usize,
    pub total_duration: u64,
}

impl CallStats4 {
    pub fn of(provider: &CallProvider) -> Self {
        let mut stats = CallStats4::default();
        for call in provider.calls.values() {
            stats.total += 1;
            stats.total_duration += call.duration;
            if call.outgoing {
                stats.outgoing += 1;
            }
            let answered = provider
                .reported
                .iter()
                .any(|entry| entry == &format!("answered {}", call.uuid));
            if answered {
                stats.answered += 1;
            } else if !call.outgoing && call.state == CallState::Ended {
                stats.missed += 1;
            }
        }
        stats
    }

    /// Mean duration of answered calls, in seconds.
    pub fn average_duration(&self) -> f64 {
        if self.answered == 0 {
            0.0
        } else {
            self.total_duration as f64 / self.answered as f64
        }
    }
}

// ---------------------------------------------------------------- HomeKit

/// Room planning over a home manager: move accessories
/// between rooms and summarize the layout.
pub struct RoomPlanner4;

impl RoomPlanner4 {
    /// Move an accessory to another room in the same home.
    pub fn move_accessory(
        manager: &mut HMHomeManager,
        home: &str,
        accessory: &str,
        to_room: &str,
    ) -> Result<(), ServicesError> {
        let home_ref = manager
            .homes
            .iter_mut()
            .find(|h| h.name == home)
            .ok_or_else(|| ServicesError::UnknownHome(home.to_string()))?;
        if !home_ref.rooms.iter().any(|r| r.name == to_room) {
            return Err(ServicesError::UnknownRoom(to_room.to_string()));
        }
        if !home_ref.accessories.iter().any(|a| a.name == accessory) {
            return Err(ServicesError::UnknownAccessory(accessory.to_string()));
        }
        for room in &mut home_ref.rooms {
            room.accessories.retain(|name| name != accessory);
        }
        let room = home_ref
            .rooms
            .iter_mut()
            .find(|r| r.name == to_room)
            .unwrap();
        room.accessories.push(accessory.to_string());
        Ok(())
    }

    pub fn room_of(manager: &HMHomeManager, home: &str, accessory: &str) -> Option<String> {
        let home_ref = manager.homes.iter().find(|h| h.name == home)?;
        home_ref
            .rooms
            .iter()
            .find(|r| r.accessories.iter().any(|name| name == accessory))
            .map(|r| r.name.clone())
    }

    /// Rooms in a home with no accessories.
    pub fn empty_rooms(manager: &HMHomeManager, home: &str) -> Vec<String> {
        match manager.homes.iter().find(|h| h.name == home) {
            Some(home_ref) => home_ref
                .rooms
                .iter()
                .filter(|r| r.accessories.is_empty())
                .map(|r| r.name.clone())
                .collect(),
            None => Vec::new(),
        }
    }

    /// Accessory counts by category in a home, sorted by
    /// category.
    pub fn category_counts(
        manager: &HMHomeManager,
        home: &str,
    ) -> Vec<(String, usize)> {
        let mut counts: HashMap<String, usize> = HashMap::new();
        if let Some(home_ref) = manager.homes.iter().find(|h| h.name == home) {
            for accessory in &home_ref.accessories {
                *counts.entry(accessory.category.clone()).or_insert(0) += 1;
            }
        }
        let mut out: Vec<(String, usize)> = counts.into_iter().collect();
        out.sort();
        out
    }
}

/// A numeric characteristic range: minimum, maximum, and step.
#[derive(Debug, Clone, PartialEq)]
pub struct CharacteristicSpec4 {
    pub name: String,
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

impl CharacteristicSpec4 {
    pub fn new(name: &str, min: f64, max: f64, step: f64) -> Self {
        Self {
            name: name.to_string(),
            min,
            max,
            step,
        }
    }

    /// Brightness: 0 to 100 in whole percent.
    pub fn brightness() -> Self {
        Self::new("brightness", 0.0, 100.0, 1.0)
    }

    /// Target temperature: 10 to 35 degrees in half steps.
    pub fn target_temperature() -> Self {
        Self::new("target_temperature", 10.0, 35.0, 0.5)
    }

    /// Parse and check a value against the range and step.
    pub fn validate(&self, value: &str) -> Result<f64, ServicesError> {
        let parsed: f64 = value.parse().map_err(|_| {
            ServicesError::InvalidState(format!(
                "characteristic {} expects a number, got {value}",
                self.name
            ))
        })?;
        if parsed < self.min || parsed > self.max {
            return Err(ServicesError::InvalidState(format!(
                "characteristic {} value {parsed} outside {}..={}",
                self.name, self.min, self.max
            )));
        }
        if self.step > 0.0 {
            let steps = ((parsed - self.min) / self.step).round();
            if ((self.min + steps * self.step) - parsed).abs() > 1e-9 {
                return Err(ServicesError::InvalidState(format!(
                    "characteristic {} value {parsed} is not on step {}",
                    self.name, self.step
                )));
            }
        }
        Ok(parsed)
    }
}

/// Apply a ranged characteristic value to an accessory. The
/// accessory must be reachable and carry the characteristic.
pub fn apply_characteristic4(
    manager: &mut HMHomeManager,
    home: &str,
    accessory: &str,
    spec: &CharacteristicSpec4,
    value: &str,
) -> Result<f64, ServicesError> {
    let parsed = spec.validate(value)?;
    let home_ref = manager
        .homes
        .iter_mut()
        .find(|h| h.name == home)
        .ok_or_else(|| ServicesError::UnknownHome(home.to_string()))?;
    let accessory_ref = home_ref
        .accessories
        .iter_mut()
        .find(|a| a.name == accessory)
        .ok_or_else(|| ServicesError::UnknownAccessory(accessory.to_string()))?;
    if !accessory_ref.reachable {
        return Err(ServicesError::InvalidState(format!(
            "accessory {accessory} is unreachable"
        )));
    }
    let characteristic = accessory_ref
        .services
        .iter_mut()
        .flat_map(|s| s.characteristics.iter_mut())
        .find(|c| c.name == spec.name)
        .ok_or_else(|| {
            ServicesError::InvalidState(format!(
                "accessory {accessory} has no characteristic {}",
                spec.name
            ))
        })?;
    characteristic.value = format!("{parsed}");
    Ok(parsed)
}

// ---------------------------------------------------------------- CarPlay

/// One row of a paged list: a section header or an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListRow4 {
    Header(String),
    Item(CPListItem),
}

/// Paging over a list template: sections flatten into rows
/// (header, then its items), and pages slice the rows.
#[derive(Debug, Clone)]
pub struct ListPager4 {
    rows: Vec<ListRow4>,
    page_size: usize,
}

impl ListPager4 {
    pub fn new(template: &CPListTemplate, page_size: usize) -> Self {
        let mut rows = Vec::new();
        for section in template.sections() {
            rows.push(ListRow4::Header(section.title.clone()));
            for item in &section.items {
                rows.push(ListRow4::Item(item.clone()));
            }
        }
        Self {
            rows,
            page_size: page_size.max(1),
        }
    }

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn page_count(&self) -> usize {
        self.rows.len().div_ceil(self.page_size)
    }

    /// Page `page` (0-based); empty past the end.
    pub fn page(&self, page: usize) -> Vec<ListRow4> {
        self.rows
            .iter()
            .skip(page * self.page_size)
            .take(self.page_size)
            .cloned()
            .collect()
    }

    /// The item at a global row index. Headers and out-of-range
    /// indices are errors; disabled items refuse selection.
    pub fn select_row(&self, index: usize) -> Result<&CPListItem, ServicesError> {
        match self.rows.get(index) {
            Some(ListRow4::Item(item)) if item.enabled => Ok(item),
            Some(ListRow4::Item(item)) => Err(ServicesError::InvalidState(format!(
                "list item disabled: {}",
                item.text
            ))),
            Some(ListRow4::Header(title)) => Err(ServicesError::InvalidState(format!(
                "row {index} is a section header: {title}"
            ))),
            None => Err(ServicesError::InvalidState(format!(
                "no list row at index {index}"
            ))),
        }
    }
}

/// An alert action's style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertActionStyle4 {
    Default,
    Cancel,
    Destructive,
}

/// One styled alert action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlertAction4 {
    pub title: String,
    pub style: AlertActionStyle4,
}

impl AlertAction4 {
    pub fn new(title: &str, style: AlertActionStyle4) -> Self {
        Self {
            title: title.to_string(),
            style,
        }
    }
}

/// An alert flow over `CPAlertTemplate` with styled actions:
/// at most one Cancel action, and dismissing without a choice
/// requires one.
#[derive(Debug)]
pub struct AlertFlow4 {
    alert: CPAlertTemplate,
    actions: Vec<AlertAction4>,
}

impl AlertFlow4 {
    pub fn new(
        title: &str,
        message: &str,
        actions: Vec<AlertAction4>,
    ) -> Result<Self, ServicesError> {
        if actions.is_empty() {
            return Err(ServicesError::InvalidState(
                "alert needs at least one action".to_string(),
            ));
        }
        if actions
            .iter()
            .filter(|a| a.style == AlertActionStyle4::Cancel)
            .count()
            > 1
        {
            return Err(ServicesError::InvalidState(
                "alert has more than one Cancel action".to_string(),
            ));
        }
        let titles: Vec<String> = actions.iter().map(|a| a.title.clone()).collect();
        Ok(Self {
            alert: CPAlertTemplate::new(title, message, titles),
            actions,
        })
    }

    pub fn present(&mut self) -> Result<(), ServicesError> {
        self.alert.present()
    }

    pub fn is_presented(&self) -> bool {
        self.alert.is_presented()
    }

    /// Choose an action by title; returns its style.
    pub fn choose(&mut self, title: &str) -> Result<AlertActionStyle4, ServicesError> {
        let style = self
            .actions
            .iter()
            .find(|a| a.title == title)
            .map(|a| a.style)
            .ok_or_else(|| {
                ServicesError::InvalidState(format!("no alert action: {title}"))
            })?;
        self.alert.choose(title)?;
        Ok(style)
    }

    /// Dismiss through the Cancel action. An alert with no
    /// Cancel action refuses.
    pub fn cancel(&mut self) -> Result<(), ServicesError> {
        let title = self
            .actions
            .iter()
            .find(|a| a.style == AlertActionStyle4::Cancel)
            .map(|a| a.title.clone())
            .ok_or_else(|| {
                ServicesError::InvalidState("alert has no Cancel action".to_string())
            })?;
        self.alert.choose(&title)
    }

    pub fn chosen(&self) -> Option<&str> {
        self.alert.chosen()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::homekit::{HMAccessory, HMCharacteristic, HMService};
    use crate::round2::CPListSection;

    #[test]
    fn intent_schema_validates_types_and_required() {
        let schema = IntentSchema4::builtin(&IntentKind::PlayMedia);
        let good = SiriIntent::new(IntentKind::PlayMedia)
            .with_param("media", "jazz")
            .with_param("shuffle", "true");
        assert!(schema.validate(&good).is_ok());
        let missing = SiriIntent::new(IntentKind::PlayMedia);
        assert_eq!(
            schema.validate(&missing),
            Err(ServicesError::MissingParameter("media".to_string()))
        );
        let mistyped = SiriIntent::new(IntentKind::PlayMedia)
            .with_param("media", "jazz")
            .with_param("shuffle", "yes");
        assert!(schema.validate(&mistyped).is_err());
        let wrong_kind = SiriIntent::new(IntentKind::SendMessage);
        assert!(schema.validate(&wrong_kind).is_err());

        let mut handler = SiriHandler::new();
        let result = schema.handle(&mut handler, &good).unwrap();
        assert_eq!(result.code, 0);
        assert_eq!(handler.handled.len(), 1);
    }

    #[test]
    fn donation_center_counts_and_ranks() {
        let mut center = DonationCenter4::new();
        let workout = SiriIntent::new(IntentKind::StartWorkout)
            .with_param("workout_type", "run")
            .with_phrase("start my run");
        center.donate(workout.clone());
        center.donate(workout.clone());
        center.donate(
            SiriIntent::new(IntentKind::PlayMedia)
                .with_param("media", "jazz")
                .with_phrase("play jazz"),
        );
        assert_eq!(center.donation_count(&workout), 2);
        assert_eq!(center.total_donations(), 3);
        let suggestions = center.suggestions(1);
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].kind, IntentKind::StartWorkout);
    }

    #[test]
    fn provider_session_reports_in_order_and_rejects_bad_steps() {
        let mut session = ProviderSession4::new();
        session
            .report(
                "c1",
                CallUpdate4::Incoming {
                    handle: "+1 555".to_string(),
                },
            )
            .unwrap();
        // Hold before answer is an illegal transition.
        assert!(session.report("c1", CallUpdate4::Held).is_err());
        session.report("c1", CallUpdate4::Answered).unwrap();
        session.tick("c1", 30).unwrap();
        session.report("c1", CallUpdate4::Held).unwrap();
        session.report("c1", CallUpdate4::Resumed).unwrap();
        session.report("c1", CallUpdate4::Ended).unwrap();
        assert_eq!(session.report_count(), 5);
        assert_eq!(session.updates_for("c1").len(), 5);
        assert_eq!(session.provider().call("c1").unwrap().duration, 30);
    }

    #[test]
    fn call_stats_tally_answered_missed_and_duration() {
        let mut session = ProviderSession4::new();
        session
            .report(
                "c1",
                CallUpdate4::Incoming {
                    handle: "ada".to_string(),
                },
            )
            .unwrap();
        session.report("c1", CallUpdate4::Answered).unwrap();
        session.tick("c1", 60).unwrap();
        session.report("c1", CallUpdate4::Ended).unwrap();
        session
            .report(
                "c2",
                CallUpdate4::Incoming {
                    handle: "alan".to_string(),
                },
            )
            .unwrap();
        session.report("c2", CallUpdate4::Ended).unwrap();
        session
            .report(
                "c3",
                CallUpdate4::Outgoing {
                    handle: "grace".to_string(),
                },
            )
            .unwrap();
        session.report("c3", CallUpdate4::Answered).unwrap();
        session.tick("c3", 30).unwrap();
        session.report("c3", CallUpdate4::Ended).unwrap();

        let stats = CallStats4::of(session.provider());
        assert_eq!(stats.total, 3);
        assert_eq!(stats.answered, 2);
        assert_eq!(stats.missed, 1);
        assert_eq!(stats.outgoing, 1);
        assert_eq!(stats.total_duration, 90);
        assert_eq!(stats.average_duration(), 45.0);
    }

    fn home_with_lamp() -> HMHomeManager {
        let mut manager = HMHomeManager::new();
        manager.add_home("house").unwrap();
        manager.add_room("house", "kitchen").unwrap();
        manager.add_room("house", "bedroom").unwrap();
        manager.add_room("house", "attic").unwrap();
        let lamp = HMAccessory {
            name: "lamp".to_string(),
            category: "Lightbulb".to_string(),
            reachable: true,
            on: false,
            services: vec![HMService {
                name: "light".to_string(),
                characteristics: vec![
                    HMCharacteristic {
                        name: "brightness".to_string(),
                        value: "50".to_string(),
                    },
                    HMCharacteristic {
                        name: "target_temperature".to_string(),
                        value: "21".to_string(),
                    },
                ],
            }],
            toggle_count: 0,
        };
        manager.add_accessory("house", "kitchen", lamp).unwrap();
        manager
    }

    #[test]
    fn room_planner_moves_and_summarizes() {
        let mut manager = home_with_lamp();
        assert_eq!(
            RoomPlanner4::room_of(&manager, "house", "lamp").as_deref(),
            Some("kitchen")
        );
        RoomPlanner4::move_accessory(&mut manager, "house", "lamp", "bedroom").unwrap();
        assert_eq!(
            RoomPlanner4::room_of(&manager, "house", "lamp").as_deref(),
            Some("bedroom")
        );
        assert_eq!(
            RoomPlanner4::empty_rooms(&manager, "house"),
            vec!["kitchen".to_string(), "attic".to_string()]
        );
        assert_eq!(
            RoomPlanner4::category_counts(&manager, "house"),
            vec![("Lightbulb".to_string(), 1)]
        );
        assert!(RoomPlanner4::move_accessory(&mut manager, "house", "lamp", "garage").is_err());
        assert!(RoomPlanner4::move_accessory(&mut manager, "house", "ghost", "attic").is_err());
    }

    #[test]
    fn characteristic_ranges_validate_and_apply() {
        let brightness = CharacteristicSpec4::brightness();
        assert_eq!(brightness.validate("80").unwrap(), 80.0);
        assert!(brightness.validate("101").is_err());
        assert!(brightness.validate("loud").is_err());
        let temperature = CharacteristicSpec4::target_temperature();
        assert_eq!(temperature.validate("21.5").unwrap(), 21.5);
        assert!(temperature.validate("21.3").is_err());

        let mut manager = home_with_lamp();
        let applied =
            apply_characteristic4(&mut manager, "house", "lamp", &brightness, "80").unwrap();
        assert_eq!(applied, 80.0);
        assert_eq!(
            manager
                .accessory("house", "lamp")
                .unwrap()
                .characteristic("brightness"),
            Some("80")
        );
        assert!(
            apply_characteristic4(&mut manager, "house", "lamp", &brightness, "101").is_err()
        );
        let missing = CharacteristicSpec4::new("humidity", 0.0, 100.0, 1.0);
        assert!(apply_characteristic4(&mut manager, "house", "lamp", &missing, "40").is_err());
    }

    #[test]
    fn list_pager_pages_rows_and_selects() {
        let mut template = CPListTemplate::new("Places");
        template.add_section(CPListSection::new(
            "Near",
            vec![CPListItem::new("Cafe"), CPListItem::new("Library")],
        ));
        let mut closed = CPListItem::new("Closed Shop");
        closed.enabled = false;
        template.add_section(CPListSection::new("Far", vec![closed]));
        let pager = ListPager4::new(&template, 2);
        // Rows: header, Cafe, Library, header, Closed Shop.
        assert_eq!(pager.row_count(), 5);
        assert_eq!(pager.page_count(), 3);
        assert_eq!(pager.page(0).len(), 2);
        assert_eq!(pager.page(2).len(), 1);
        assert!(pager.page(3).is_empty());
        assert_eq!(pager.select_row(1).unwrap().text, "Cafe");
        assert!(pager.select_row(0).is_err());
        assert!(pager.select_row(4).is_err());
        assert!(pager.select_row(9).is_err());
    }

    #[test]
    fn alert_flow_styles_and_cancel() {
        let mut flow = AlertFlow4::new(
            "Delete?",
            "This cannot be undone.",
            vec![
                AlertAction4::new("Cancel", AlertActionStyle4::Cancel),
                AlertAction4::new("Delete", AlertActionStyle4::Destructive),
            ],
        )
        .unwrap();
        flow.present().unwrap();
        assert_eq!(
            flow.choose("Delete").unwrap(),
            AlertActionStyle4::Destructive
        );
        assert_eq!(flow.chosen(), Some("Delete"));
        assert!(!flow.is_presented());

        let mut cancellable = AlertFlow4::new(
            "Leave?",
            "Unsaved changes.",
            vec![
                AlertAction4::new("Stay", AlertActionStyle4::Cancel),
                AlertAction4::new("Leave", AlertActionStyle4::Default),
            ],
        )
        .unwrap();
        cancellable.present().unwrap();
        cancellable.cancel().unwrap();
        assert_eq!(cancellable.chosen(), Some("Stay"));

        let mut no_cancel = AlertFlow4::new(
            "Done",
            "All set.",
            vec![AlertAction4::new("OK", AlertActionStyle4::Default)],
        )
        .unwrap();
        no_cancel.present().unwrap();
        assert!(no_cancel.cancel().is_err());
        assert!(AlertFlow4::new("Empty", "", Vec::new()).is_err());
        assert!(AlertFlow4::new(
            "Two cancels",
            "",
            vec![
                AlertAction4::new("A", AlertActionStyle4::Cancel),
                AlertAction4::new("B", AlertActionStyle4::Cancel),
            ],
        )
        .is_err());
    }
}
