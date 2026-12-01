//! App extensions round 3: widget bundles and previews,
//! processing and refresh task requests, intent parameter
//! resolution, the PassKit pass library, payment tokens and
//! methods, extension requests, Today widget content flags, and
//! keyboard input modes.
//!
//! Milestone 65. Everything is in-memory state: widget kinds
//! are a registry, task requests carry the conditions they
//! need, intent parameters resolve against caller-given values,
//! passes come from caller-given JSON, and extension requests
//! record their one outcome. No widget renders, no task runs,
//! no payment is charged, and nothing leaves the process.

use crate::{AppExtensionError, PKPass, WidgetFamily};
use std::collections::HashMap;

/// A widget bundle: the kinds it ships, each with the families
/// it supports.
#[derive(Debug, Default)]
pub struct WidgetBundle {
    kinds: HashMap<String, Vec<WidgetFamily>>,
}

impl WidgetBundle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_kind(&mut self, kind: &str, families: Vec<WidgetFamily>) {
        self.kinds.insert(kind.to_string(), families);
    }

    pub fn supports(&self, kind: &str, family: WidgetFamily) -> bool {
        self.kinds
            .get(kind)
            .map(|families| families.contains(&family))
            .unwrap_or(false)
    }

    pub fn kind_count(&self) -> usize {
        self.kinds.len()
    }

    pub fn kinds(&self) -> Vec<String> {
        let mut kinds: Vec<String> = self.kinds.keys().cloned().collect();
        kinds.sort();
        kinds
    }
}

/// A widget preview: the kind, the family, and the value the
/// preview entry shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidgetPreview {
    pub kind: String,
    pub family: WidgetFamily,
    pub value: String,
}

/// Preview contexts for widget kinds: a preview exists only for
/// a kind the bundle ships and a family that kind supports.
#[derive(Debug, Default)]
pub struct WidgetPreviewContext {
    previews: HashMap<(String, WidgetFamily), String>,
}

impl WidgetPreviewContext {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_preview(&mut self, kind: &str, family: WidgetFamily, value: &str) {
        self.previews
            .insert((kind.to_string(), family), value.to_string());
    }

    pub fn preview(&self, kind: &str, family: WidgetFamily) -> Result<WidgetPreview, AppExtensionError> {
        match self.previews.get(&(kind.to_string(), family)) {
            Some(value) => Ok(WidgetPreview {
                kind: kind.to_string(),
                family,
                value: value.clone(),
            }),
            None => Err(AppExtensionError::UnknownIntent(format!(
                "no preview for {kind} in family {family:?}"
            ))),
        }
    }
}

/// A background processing task request: the identifier, the
/// earliest time it may run on the caller-driven clock, and what
/// it needs from the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BGProcessingTaskRequest {
    pub identifier: String,
    pub earliest_begin: u64,
    pub requires_network: bool,
    pub requires_power: bool,
}

impl BGProcessingTaskRequest {
    pub fn new(identifier: &str, earliest_begin: u64) -> Self {
        Self {
            identifier: identifier.to_string(),
            earliest_begin,
            requires_network: false,
            requires_power: false,
        }
    }

    pub fn with_network(mut self) -> Self {
        self.requires_network = true;
        self
    }

    pub fn with_power(mut self) -> Self {
        self.requires_power = true;
        self
    }

    /// Eligible when the clock reached the earliest begin time
    /// and the device meets the request's needs.
    pub fn is_eligible(&self, now: u64, network_available: bool, power_connected: bool) -> bool {
        if now < self.earliest_begin {
            return false;
        }
        if self.requires_network && !network_available {
            return false;
        }
        if self.requires_power && !power_connected {
            return false;
        }
        true
    }
}

/// A background app refresh task request: the identifier and
/// the earliest time it may run. Due when the clock reaches it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BGAppRefreshTaskRequest {
    pub identifier: String,
    pub earliest_begin: u64,
}

impl BGAppRefreshTaskRequest {
    pub fn new(identifier: &str, earliest_begin: u64) -> Self {
        Self {
            identifier: identifier.to_string(),
            earliest_begin,
        }
    }

    pub fn is_due(&self, now: u64) -> bool {
        now >= self.earliest_begin
    }
}

/// Expiration record: the task identifiers that expired, in
/// order. The handler runs no work; the record is what a test
/// asserts.
#[derive(Debug, Default)]
pub struct BGTaskExpiration {
    expired: Vec<String>,
}

impl BGTaskExpiration {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn expire(&mut self, identifier: &str) {
        self.expired.push(identifier.to_string());
    }

    pub fn expired(&self) -> &[String] {
        &self.expired
    }

    pub fn expired_count(&self) -> usize {
        self.expired.len()
    }
}

/// How one App Intent parameter resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntentParameterResolution {
    Success(String),
    NeedsValue,
    Disambiguation(Vec<String>),
    Unsupported,
}

/// Resolves App Intent parameters against caller-given values:
/// a known value succeeds, a value with candidates asks for
/// disambiguation, and anything else needs a value.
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

/// The PassKit pass library: passes by serial number.
#[derive(Debug, Default)]
pub struct PKPassLibrary {
    passes: HashMap<String, PKPass>,
}

impl PKPassLibrary {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, pass: PKPass) {
        self.passes.insert(pass.serial_number.clone(), pass);
    }

    pub fn remove(&mut self, serial: &str) -> bool {
        self.passes.remove(serial).is_some()
    }

    pub fn pass_with_serial(&self, serial: &str) -> Option<&PKPass> {
        self.passes.get(serial)
    }

    pub fn passes(&self) -> Vec<&PKPass> {
        let mut passes: Vec<&PKPass> = self.passes.values().collect();
        passes.sort_by(|a, b| a.serial_number.cmp(&b.serial_number));
        passes
    }

    pub fn pass_count(&self) -> usize {
        self.passes.len()
    }
}

/// A payment token: the transaction identifier and the payment
/// network it came from. No money moves; the token is the
/// record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PKPaymentToken {
    pub transaction_id: String,
    pub network: String,
}

impl PKPaymentToken {
    pub fn new(transaction_id: &str, network: &str) -> Self {
        Self {
            transaction_id: transaction_id.to_string(),
            network: network.to_string(),
        }
    }
}

/// A payment method: network, display name, and type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PKPaymentMethodType {
    Debit,
    Credit,
    Prepaid,
    Store,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PKPaymentMethod {
    pub network: String,
    pub display_name: String,
    pub method_type: PKPaymentMethodType,
}

impl PKPaymentMethod {
    pub fn new(network: &str, display_name: &str, method_type: PKPaymentMethodType) -> Self {
        Self {
            network: network.to_string(),
            display_name: display_name.to_string(),
            method_type,
        }
    }
}

/// An extension request: input items and one outcome. Completing
/// or cancelling twice is an error; the outcome is recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionRequestState {
    Pending,
    Completed,
    Cancelled,
}

#[derive(Debug)]
pub struct ExtensionRequest {
    input_items: Vec<String>,
    state: ExtensionRequestState,
}

impl ExtensionRequest {
    pub fn new(input_items: Vec<String>) -> Self {
        Self {
            input_items,
            state: ExtensionRequestState::Pending,
        }
    }

    pub fn input_items(&self) -> &[String] {
        &self.input_items
    }

    pub fn state(&self) -> ExtensionRequestState {
        self.state
    }

    pub fn complete(&mut self) -> Result<(), AppExtensionError> {
        if self.state != ExtensionRequestState::Pending {
            return Err(AppExtensionError::InvalidState {
                what: "extension request already finished".to_string(),
            });
        }
        self.state = ExtensionRequestState::Completed;
        Ok(())
    }

    pub fn cancel(&mut self) -> Result<(), AppExtensionError> {
        if self.state != ExtensionRequestState::Pending {
            return Err(AppExtensionError::InvalidState {
                what: "extension request already finished".to_string(),
            });
        }
        self.state = ExtensionRequestState::Cancelled;
        Ok(())
    }
}

/// Today widget content flags: which widget identifiers have
/// content to show.
#[derive(Debug, Default)]
pub struct NCWidgetController {
    has_content: HashMap<String, bool>,
}

impl NCWidgetController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_has_content(&mut self, identifier: &str, has_content: bool) {
        self.has_content
            .insert(identifier.to_string(), has_content);
    }

    pub fn has_content(&self, identifier: &str) -> bool {
        self.has_content.get(identifier).copied().unwrap_or(false)
    }

    pub fn widgets_with_content(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .has_content
            .iter()
            .filter(|(_, has)| **has)
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids
    }
}

/// A keyboard input mode: language and layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyboardInputMode {
    pub language: String,
    pub layout: String,
}

impl KeyboardInputMode {
    pub fn new(language: &str, layout: &str) -> Self {
        Self {
            language: language.to_string(),
            layout: layout.to_string(),
        }
    }
}

/// Available keyboard input modes and the active one. Setting
/// an unlisted mode active is an error.
#[derive(Debug, Default)]
pub struct KeyboardModeCenter {
    modes: Vec<KeyboardInputMode>,
    active: Option<String>,
}

impl KeyboardModeCenter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_mode(&mut self, mode: KeyboardInputMode) {
        if !self.modes.iter().any(|m| m.language == mode.language) {
            self.modes.push(mode);
        }
    }

    pub fn set_active(&mut self, language: &str) -> Result<(), AppExtensionError> {
        if !self.modes.iter().any(|m| m.language == language) {
            return Err(AppExtensionError::InvalidState {
                what: format!("no keyboard input mode for {language}"),
            });
        }
        self.active = Some(language.to_string());
        Ok(())
    }

    pub fn active(&self) -> Option<&KeyboardInputMode> {
        let language = self.active.as_ref()?;
        self.modes.iter().find(|m| &m.language == language)
    }

    pub fn mode_count(&self) -> usize {
        self.modes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASS_JSON: &str = r#"{
        "description": "Boarding pass",
        "organizationName": "Spyboy Air",
        "passTypeIdentifier": "pass.com.spyboy.air",
        "serialNumber": "SN-42",
        "barcode": {"format": "PKBarcodeFormatQR", "message": "SN-42"}
    }"#;

    #[test]
    fn widget_bundle_family_support_and_kinds() {
        let mut bundle = WidgetBundle::new();
        bundle.add_kind(
            "stats",
            vec![WidgetFamily::Small, WidgetFamily::Medium],
        );
        bundle.add_kind("clock", vec![WidgetFamily::AccessoryCircular]);
        assert!(bundle.supports("stats", WidgetFamily::Medium));
        assert!(!bundle.supports("stats", WidgetFamily::Large));
        assert!(!bundle.supports("ghost", WidgetFamily::Small));
        assert_eq!(bundle.kind_count(), 2);
        assert_eq!(bundle.kinds(), vec!["clock", "stats"]);
    }

    #[test]
    fn widget_preview_context_requires_registered_preview() {
        let mut context = WidgetPreviewContext::new();
        context.set_preview("stats", WidgetFamily::Small, "21");
        let preview = context.preview("stats", WidgetFamily::Small).unwrap();
        assert_eq!(preview.value, "21");
        assert!(context.preview("stats", WidgetFamily::Medium).is_err());
        assert!(context.preview("ghost", WidgetFamily::Small).is_err());
    }

    #[test]
    fn processing_task_eligibility_needs_time_and_device() {
        let request = BGProcessingTaskRequest::new("com.spyboy.sync", 1000)
            .with_network()
            .with_power();
        assert!(!request.is_eligible(999, true, true));
        assert!(!request.is_eligible(1000, false, true));
        assert!(!request.is_eligible(1000, true, false));
        assert!(request.is_eligible(1000, true, true));
        let plain = BGProcessingTaskRequest::new("com.spyboy.plain", 0);
        assert!(plain.is_eligible(0, false, false));
    }

    #[test]
    fn app_refresh_task_due_at_earliest_begin() {
        let request = BGAppRefreshTaskRequest::new("com.spyboy.refresh", 500);
        assert!(!request.is_due(499));
        assert!(request.is_due(500));
        let mut expiration = BGTaskExpiration::new();
        expiration.expire("com.spyboy.refresh");
        expiration.expire("com.spyboy.sync");
        assert_eq!(expiration.expired_count(), 2);
        assert_eq!(
            expiration.expired(),
            &["com.spyboy.refresh".to_string(), "com.spyboy.sync".to_string()]
        );
    }

    #[test]
    fn intent_parameter_resolver_success_disambiguation_needs_value() {
        let mut resolver = IntentParameterResolver::new();
        resolver.set_value("title", "Workout");
        resolver.set_candidates(
            "playlist",
            vec!["Morning".to_string(), "Evening".to_string()],
        );
        assert_eq!(
            resolver.resolve("title"),
            IntentParameterResolution::Success("Workout".to_string())
        );
        assert_eq!(
            resolver.resolve("playlist"),
            IntentParameterResolution::Disambiguation(vec![
                "Morning".to_string(),
                "Evening".to_string()
            ])
        );
        assert_eq!(
            resolver.resolve("missing"),
            IntentParameterResolution::NeedsValue
        );
    }

    #[test]
    fn pass_library_add_remove_and_lookup() {
        let mut library = PKPassLibrary::new();
        let pass = PKPass::from_json(PASS_JSON).unwrap();
        assert_eq!(pass.serial_number, "SN-42");
        library.add(pass);
        assert_eq!(library.pass_count(), 1);
        assert!(library.pass_with_serial("SN-42").is_some());
        assert!(library.pass_with_serial("SN-99").is_none());
        assert_eq!(library.passes().len(), 1);
        assert!(library.remove("SN-42"));
        assert!(!library.remove("SN-42"));
        assert_eq!(library.pass_count(), 0);

        let token = PKPaymentToken::new("txn-1", "Visa");
        assert_eq!(token.transaction_id, "txn-1");
        let method = PKPaymentMethod::new("Visa", "Visa •• 4242", PKPaymentMethodType::Credit);
        assert_eq!(method.method_type, PKPaymentMethodType::Credit);
    }

    #[test]
    fn extension_request_completes_or_cancels_once() {
        let mut request =
            ExtensionRequest::new(vec!["photo.jpg".to_string(), "note.txt".to_string()]);
        assert_eq!(request.input_items().len(), 2);
        assert_eq!(request.state(), ExtensionRequestState::Pending);
        assert!(request.complete().is_ok());
        assert_eq!(request.state(), ExtensionRequestState::Completed);
        assert!(request.complete().is_err());
        assert!(request.cancel().is_err());

        let mut cancelled = ExtensionRequest::new(vec![]);
        assert!(cancelled.cancel().is_ok());
        assert_eq!(cancelled.state(), ExtensionRequestState::Cancelled);
    }

    #[test]
    fn widget_controller_content_flags_and_keyboard_modes() {
        let mut controller = NCWidgetController::new();
        controller.set_has_content("com.spyboy.today", true);
        controller.set_has_content("com.spyboy.empty", false);
        assert!(controller.has_content("com.spyboy.today"));
        assert!(!controller.has_content("com.spyboy.empty"));
        assert!(!controller.has_content("com.spyboy.ghost"));
        assert_eq!(
            controller.widgets_with_content(),
            vec!["com.spyboy.today".to_string()]
        );

        let mut center = KeyboardModeCenter::new();
        center.add_mode(KeyboardInputMode::new("en-US", "QWERTY"));
        center.add_mode(KeyboardInputMode::new("hi", "Devanagari"));
        center.add_mode(KeyboardInputMode::new("en-US", "QWERTY"));
        assert_eq!(center.mode_count(), 2);
        assert!(center.set_active("hi").is_ok());
        assert_eq!(center.active().unwrap().layout, "Devanagari");
        assert!(center.set_active("fr").is_err());
    }
}
