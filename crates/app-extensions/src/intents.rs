//! Intents: Siri shortcut intents and their responses.
//!
//! Milestone 23. An `INIntent` names an action and carries its
//! parameters; `IntentCenter` records which intents the app
//! handles and what each one returns, and logs donated intents.
//! Nothing here talks to Siri: handling is a table lookup the
//! caller fills in, and donation only appends to a list.

use super::AppExtensionError;
use std::collections::HashMap;

/// The outcome of handling an intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntentResponseCode {
    Success,
    ContinueInApp,
    Failure,
    NeedsValue,
    InProgress,
    Ready,
}

/// One intent: a name and its named parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct INIntent {
    pub name: String,
    pub parameters: Vec<(String, String)>,
}

impl INIntent {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            parameters: Vec::new(),
        }
    }

    /// Add a parameter, replacing any earlier value for the key.
    pub fn with_parameter(mut self, key: &str, value: &str) -> Self {
        if let Some(slot) = self
            .parameters
            .iter_mut()
            .find(|(k, _)| k == key)
        {
            slot.1 = value.to_string();
        } else {
            self.parameters.push((key.to_string(), value.to_string()));
        }
        self
    }

    /// A parameter value by key, if present.
    pub fn parameter(&self, key: &str) -> Option<&str> {
        self.parameters
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// What handling an intent returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct INIntentResponse {
    pub code: IntentResponseCode,
    pub message: String,
}

impl INIntentResponse {
    pub fn new(code: IntentResponseCode, message: &str) -> Self {
        Self {
            code,
            message: message.to_string(),
        }
    }
}

/// A typed App Intent parameter value.
#[derive(Debug, Clone, PartialEq)]
pub enum IntentValue {
    String(String),
    Integer(i64),
    Double(f64),
    Bool(bool),
}

/// The type of one App Intent parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntentParameterType {
    String,
    Integer,
    Double,
    Bool,
}

impl IntentParameterType {
    fn name(&self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Integer => "integer",
            Self::Double => "double",
            Self::Bool => "bool",
        }
    }
}

/// One parameter of an App Intent definition: its name, type,
/// whether it must be supplied, and its default when it is not.
#[derive(Debug, Clone, PartialEq)]
pub struct IntentParameterDef {
    pub name: String,
    pub ty: IntentParameterType,
    pub required: bool,
    pub default: Option<IntentValue>,
}

impl IntentParameterDef {
    pub fn new(name: &str, ty: IntentParameterType, required: bool) -> Self {
        Self {
            name: name.to_string(),
            ty,
            required,
            default: None,
        }
    }

    pub fn with_default(mut self, value: IntentValue) -> Self {
        self.default = Some(value);
        self
    }
}

/// The definition of an App Intent: its name and its typed
/// parameters. `build` validates supplied values against it.
#[derive(Debug, Clone, PartialEq)]
pub struct AppIntentDefinition {
    pub name: String,
    pub parameters: Vec<IntentParameterDef>,
}

impl AppIntentDefinition {
    pub fn new(name: &str, parameters: Vec<IntentParameterDef>) -> Self {
        Self {
            name: name.to_string(),
            parameters,
        }
    }

    /// Build an intent from supplied values: every required
    /// parameter must be present, every value must match its
    /// declared type, and defaults fill the rest.
    pub fn build(&self, values: Vec<(String, IntentValue)>) -> Result<AppIntent, AppExtensionError> {
        let mut built: Vec<(String, IntentValue)> = Vec::new();
        for def in &self.parameters {
            match values.iter().find(|(k, _)| k == &def.name) {
                Some((_, value)) => {
                    let ok = matches!(
                        (value, def.ty),
                        (IntentValue::String(_), IntentParameterType::String)
                            | (IntentValue::Integer(_), IntentParameterType::Integer)
                            | (IntentValue::Double(_), IntentParameterType::Double)
                            | (IntentValue::Bool(_), IntentParameterType::Bool)
                    );
                    if !ok {
                        return Err(AppExtensionError::ParameterTypeMismatch {
                            parameter: def.name.clone(),
                            expected: def.ty.name(),
                        });
                    }
                    built.push((def.name.clone(), value.clone()));
                }
                None => {
                    if let Some(default) = &def.default {
                        built.push((def.name.clone(), default.clone()));
                    } else if def.required {
                        return Err(AppExtensionError::MissingRequiredParameter(
                            def.name.clone(),
                        ));
                    }
                }
            }
        }
        Ok(AppIntent {
            name: self.name.clone(),
            values: built,
        })
    }
}

/// A built App Intent: a name and its validated values.
#[derive(Debug, Clone, PartialEq)]
pub struct AppIntent {
    pub name: String,
    pub values: Vec<(String, IntentValue)>,
}

impl AppIntent {
    /// A value by parameter name, if supplied.
    pub fn value(&self, name: &str) -> Option<&IntentValue> {
        self.values
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v)
    }
}

/// What handling an App Intent returned, including the result
/// values the intent produced.
#[derive(Debug, Clone, PartialEq)]
pub struct AppIntentResponse {
    pub code: IntentResponseCode,
    pub message: String,
    pub result_values: Vec<(String, IntentValue)>,
}

impl AppIntentResponse {
    pub fn new(code: IntentResponseCode, message: &str) -> Self {
        Self {
            code,
            message: message.to_string(),
            result_values: Vec::new(),
        }
    }

    pub fn with_result(mut self, name: &str, value: IntentValue) -> Self {
        self.result_values.push((name.to_string(), value));
        self
    }
}

/// The intent registry: handlers plus the donation log.
#[derive(Debug, Default)]
pub struct IntentCenter {
    handlers: HashMap<String, IntentResponseCode>,
    donated: Vec<INIntent>,
    app_intent_responses: HashMap<String, AppIntentResponse>,
}

impl IntentCenter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register what handling an intent named `name` returns.
    /// Registering twice replaces the earlier code.
    pub fn register(&mut self, name: &str, code: IntentResponseCode) {
        self.handlers.insert(name.to_string(), code);
    }

    /// Donate an intent: record that the user performed it, so
    /// Siri can suggest it later.
    pub fn donate(&mut self, intent: INIntent) {
        self.donated.push(intent);
    }

    /// Donated intents, in donation order.
    pub fn donated(&self) -> &[INIntent] {
        &self.donated
    }

    /// Handle an intent through the registered table. An intent
    /// with no handler is a typed error, not a silent success.
    pub fn handle(&self, intent: &INIntent) -> Result<INIntentResponse, AppExtensionError> {
        let code = self
            .handlers
            .get(&intent.name)
            .copied()
            .ok_or_else(|| AppExtensionError::UnknownIntent(intent.name.clone()))?;
        Ok(INIntentResponse::new(
            code,
            &format!("handled {}", intent.name),
        ))
    }

    /// Register what handling an App Intent named `name`
    /// returns. Registering twice replaces the earlier response.
    pub fn register_app_intent(&mut self, name: &str, response: AppIntentResponse) {
        self.app_intent_responses
            .insert(name.to_string(), response);
    }

    /// Handle an App Intent through the registered table. An
    /// intent with no registered response is a typed error.
    pub fn handle_app_intent(
        &self,
        intent: &AppIntent,
    ) -> Result<AppIntentResponse, AppExtensionError> {
        self.app_intent_responses
            .get(&intent.name)
            .cloned()
            .ok_or_else(|| AppExtensionError::UnknownIntent(intent.name.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registered_intent_returns_its_code() {
        let mut center = IntentCenter::new();
        center.register("SendMessage", IntentResponseCode::Success);
        center.register("OpenTab", IntentResponseCode::ContinueInApp);
        let intent = INIntent::new("SendMessage").with_parameter("text", "hello");
        assert_eq!(intent.parameter("text"), Some("hello"));
        assert_eq!(intent.parameter("missing"), None);
        let response = center.handle(&intent).unwrap();
        assert_eq!(response.code, IntentResponseCode::Success);
        assert_eq!(response.message, "handled SendMessage");
        let open = center.handle(&INIntent::new("OpenTab")).unwrap();
        assert_eq!(open.code, IntentResponseCode::ContinueInApp);
    }

    #[test]
    fn unregistered_intent_is_an_error() {
        let center = IntentCenter::new();
        let err = center.handle(&INIntent::new("PlaySong")).unwrap_err();
        assert_eq!(err, AppExtensionError::UnknownIntent("PlaySong".to_string()));
    }

    #[test]
    fn donation_logs_intents_in_order() {
        let mut center = IntentCenter::new();
        center.donate(INIntent::new("SendMessage").with_parameter("text", "hi"));
        center.donate(INIntent::new("OpenTab"));
        assert_eq!(center.donated().len(), 2);
        assert_eq!(center.donated()[0].name, "SendMessage");
        assert_eq!(center.donated()[1].name, "OpenTab");
    }

    #[test]
    fn parameter_replacement_keeps_one_value_per_key() {
        let intent = INIntent::new("SendMessage")
            .with_parameter("text", "one")
            .with_parameter("text", "two");
        assert_eq!(intent.parameters.len(), 1);
        assert_eq!(intent.parameter("text"), Some("two"));
    }

    fn order_definition() -> AppIntentDefinition {
        AppIntentDefinition::new(
            "OrderCoffee",
            vec![
                IntentParameterDef::new("size", IntentParameterType::String, true),
                IntentParameterDef::new("shots", IntentParameterType::Integer, false)
                    .with_default(IntentValue::Integer(1)),
                IntentParameterDef::new("iced", IntentParameterType::Bool, false),
            ],
        )
    }

    #[test]
    fn app_intent_build_validates_required_and_types() {
        let def = order_definition();
        let intent = def
            .build(vec![(
                "size".to_string(),
                IntentValue::String("large".to_string()),
            )])
            .unwrap();
        assert_eq!(
            intent.value("size"),
            Some(&IntentValue::String("large".to_string()))
        );
        // The default fills the optional parameter.
        assert_eq!(intent.value("shots"), Some(&IntentValue::Integer(1)));
        assert_eq!(intent.value("iced"), None);
        // A missing required parameter is an error.
        assert_eq!(
            def.build(vec![]),
            Err(AppExtensionError::MissingRequiredParameter(
                "size".to_string()
            ))
        );
        // A wrong type is an error.
        assert_eq!(
            def.build(vec![("size".to_string(), IntentValue::Integer(2))]),
            Err(AppExtensionError::ParameterTypeMismatch {
                parameter: "size".to_string(),
                expected: "string",
            })
        );
    }

    #[test]
    fn app_intent_handle_returns_the_registered_response() {
        let def = order_definition();
        let intent = def
            .build(vec![
                ("size".to_string(), IntentValue::String("large".to_string())),
                ("shots".to_string(), IntentValue::Integer(2)),
            ])
            .unwrap();
        let mut center = IntentCenter::new();
        assert_eq!(
            center.handle_app_intent(&intent),
            Err(AppExtensionError::UnknownIntent("OrderCoffee".to_string()))
        );
        center.register_app_intent(
            "OrderCoffee",
            AppIntentResponse::new(IntentResponseCode::Success, "ordered")
                .with_result("price", IntentValue::Double(4.5)),
        );
        let response = center.handle_app_intent(&intent).unwrap();
        assert_eq!(response.code, IntentResponseCode::Success);
        assert_eq!(
            response.result_values,
            vec![("price".to_string(), IntentValue::Double(4.5))]
        );
    }
}
