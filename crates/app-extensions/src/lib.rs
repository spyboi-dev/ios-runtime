//! App extensions: WidgetKit, BGTaskScheduler, Intents, PassKit.
//!
//! Milestone 23. Each one keeps real state and fails with a typed
//! error outside its state machine. Nothing here touches the
//! network, a device, or a payment network: timelines run on a
//! caller-driven clock, background tasks run no work, intents are
//! a table lookup, and payment authorization is a mock that
//! returns a fixed test token.
//!
//! Milestone 31 adds widget configurations (intent-based setup
//! with timeline reloads on change), Live Activities (ActivityKit
//! start/update/end), typed App Intent parameters, and
//! notification service and content extensions.
//!
//! Milestone 55 adds round 2: a WidgetKit reload center, a
//! BGTask request queue, INPerson/INInteraction/INVocabulary,
//! PassKit payment requests, extension items and contexts, Today
//! widget updates, photo editing requests, and the custom
//! keyboard text proxy.

pub mod activity;
pub mod background;
pub mod config;
pub mod extensions;
pub mod intents;
pub mod notifications;
pub mod passkit;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod widget;

pub use activity::{ActivityCenter, ActivityState, DismissalPolicy, LiveActivity};
pub use extensions::{
    ActionExtension, ActionExtensionCenter, ActionTransform, CustomKeyboard,
    CustomKeyboardCenter, PhotoAdjustment, PhotoEditingExtension, PhotoEditingExtensionCenter,
    ShareExtension, ShareExtensionCenter, ShareItemKind, SharedItem, TodayExtensionCenter,
    TodayWidget,
};
pub use background::{BGTask, BGTaskScheduler, BGTaskState};
pub use config::{ConfigurationCenter, WidgetConfiguration};
pub use intents::{
    AppIntent, AppIntentDefinition, AppIntentResponse, INIntent, INIntentResponse, IntentCenter,
    IntentParameterDef, IntentParameterType, IntentResponseCode, IntentValue,
};
pub use notifications::{
    ContentExtensionCenter, ContentExtensionView, NotificationContentExtension,
    NotificationServiceExtension, UNNotificationContent, UNNotificationRequest,
};
pub use passkit::{PKPass, PKPaymentAuthorizationViewController, PaymentAuthorizationResult};
pub use round2::{
    BGTaskRequest, BGTaskRequestQueue, ExtensionAttachment, ExtensionContext, ExtensionItem,
    ExtensionOutcome, INInteraction, INPerson, INVocabularyStringType,
    InteractionCenter, KeyboardProxy, NCUpdateResult, NCWidgetDisplayMode, PKPayment,
    PKPaymentAuthorizationController, PKPaymentAuthorizationState, PKPaymentRequest,
    PKPaymentSummaryItem, PhotoEditingRequest, TodayWidgetUpdater, WidgetCenter, WidgetFamily,
};
pub use round3::{
    BGAppRefreshTaskRequest, BGProcessingTaskRequest, BGTaskExpiration, ExtensionRequest,
    ExtensionRequestState, IntentParameterResolution, IntentParameterResolver,
    KeyboardInputMode, KeyboardModeCenter, NCWidgetController, PKPassLibrary, PKPaymentMethod,
    PKPaymentMethodType, PKPaymentToken, WidgetBundle, WidgetPreview, WidgetPreviewContext,
};
pub use round4::{
    BarcodeFormat4, BarcodePayload4, FamilyLayout4, IntentRouter4, PassField4, PassFields4,
    PaymentTotals4, ResponseCodeTable4, SchedulePlanner4, TaskWindow4, TimelinePlan4,
    response_code_name, response_is_terminal,
};
pub use widget::{TimelineEntry, TimelinePolicy, TimelineProvider, WidgetTimeline};

use std::fmt;

/// One error type for the app extensions. Every failure names the
/// state that refused the call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppExtensionError {
    InvalidInterval,
    UnknownTask(String),
    DuplicateTask(String),
    InvalidTransition {
        identifier: String,
        from: BGTaskState,
        action: &'static str,
    },
    UnknownIntent(String),
    InvalidPass(String),
    InvalidState { what: String },
    NotPresented,
    UnknownConfiguration(String),
    UnknownActivity(u32),
    UnknownCategory(String),
    MissingRequiredParameter(String),
    ParameterTypeMismatch {
        parameter: String,
        expected: &'static str,
    },
    ServiceExtensionExpired,
    UnknownExtension(String),
    DuplicateExtension(String),
    NoItems,
    UnsupportedItem {
        extension: String,
        kind: String,
    },
    UnsupportedAdjustment {
        extension: String,
        kind: String,
    },
    PhotoEdit(String),
    UnknownKeyboard(String),
}

impl fmt::Display for AppExtensionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AppExtensionError::InvalidInterval => {
                write!(f, "timeline interval must not be zero")
            }
            AppExtensionError::UnknownTask(id) => {
                write!(f, "no background task {id}")
            }
            AppExtensionError::DuplicateTask(id) => {
                write!(f, "background task {id} is already registered")
            }
            AppExtensionError::InvalidTransition {
                identifier,
                from,
                action,
            } => write!(
                f,
                "cannot {action} background task {identifier} from state {from:?}"
            ),
            AppExtensionError::UnknownIntent(name) => {
                write!(f, "no handler for intent {name}")
            }
            AppExtensionError::InvalidPass(what) => {
                write!(f, "invalid pass: {what}")
            }
            AppExtensionError::InvalidState { what } => {
                write!(f, "invalid state: {what}")
            }
            AppExtensionError::NotPresented => {
                write!(f, "the sheet is not presented")
            }
            AppExtensionError::UnknownConfiguration(kind) => {
                write!(f, "no widget configuration for {kind}")
            }
            AppExtensionError::UnknownActivity(id) => {
                write!(f, "no live activity {id}")
            }
            AppExtensionError::UnknownCategory(category) => {
                write!(f, "no content extension for category {category}")
            }
            AppExtensionError::MissingRequiredParameter(name) => {
                write!(f, "missing required intent parameter {name}")
            }
            AppExtensionError::ParameterTypeMismatch {
                parameter,
                expected,
            } => {
                write!(
                    f,
                    "intent parameter {parameter} expects {expected}"
                )
            }
            AppExtensionError::ServiceExtensionExpired => {
                write!(f, "the service extension time expired")
            }
            AppExtensionError::UnknownExtension(name) => {
                write!(f, "no extension named {name}")
            }
            AppExtensionError::DuplicateExtension(name) => {
                write!(f, "extension {name} is already registered")
            }
            AppExtensionError::NoItems => {
                write!(f, "nothing to share")
            }
            AppExtensionError::UnsupportedItem { extension, kind } => {
                write!(f, "extension {extension} does not accept {kind} items")
            }
            AppExtensionError::UnsupportedAdjustment { extension, kind } => {
                write!(f, "extension {extension} does not support {kind}")
            }
            AppExtensionError::PhotoEdit(m) => {
                write!(f, "photo edit failed: {m}")
            }
            AppExtensionError::UnknownKeyboard(name) => {
                write!(f, "no keyboard named {name}")
            }
        }
    }
}

impl std::error::Error for AppExtensionError {}

/// Integration proof. Runs on host and under qemu-aarch64: no
/// trampoline is involved, so there is no reason to gate it to
/// aarch64 the way the guest-code proofs are.
#[cfg(test)]
mod integration {
    use super::*;
    use networking::{MockWebSocket, UrlSessionWebSocketTask, WebSocketMessage};
    use persistence::{
        Attribute, AttributeType, Entity, ManagedObjectContext, ManagedObjectModel, Predicate,
        Value,
    };
    use std::collections::HashMap;

    #[test]
    fn websocket_batch_delete_live_activity_returns_42() {
        // 1. A WebSocket task receives "21".
        let mut mock = MockWebSocket::new();
        mock.queue_message(WebSocketMessage::Text("21".to_string()));
        let mut task = UrlSessionWebSocketTask::new(Box::new(mock));
        task.resume();
        let ws_number = match task.receive().unwrap() {
            WebSocketMessage::Text(text) => text.parse::<i64>().unwrap(),
            other => panic!("expected a text message, got {other:?}"),
        };
        assert_eq!(ws_number, 21);

        // 2. CoreData: 42 records, a batch delete removes the 21
        // with keep=false.
        let model = ManagedObjectModel {
            entities: vec![Entity {
                name: "Item".to_string(),
                attributes: vec![
                    Attribute {
                        name: "n".to_string(),
                        ty: AttributeType::Integer,
                        optional: false,
                    },
                    Attribute {
                        name: "keep".to_string(),
                        ty: AttributeType::Bool,
                        optional: false,
                    },
                ],
                relationships: vec![],
            }],
        };
        let mut ctx = ManagedObjectContext::new(model);
        for i in 0..42 {
            ctx.insert(
                "Item",
                HashMap::from([
                    ("n".to_string(), Value::Integer(i)),
                    ("keep".to_string(), Value::Bool(i % 2 == 0)),
                ]),
            )
            .unwrap();
        }
        assert_eq!(ctx.count("Item"), 42);
        let deleted = ctx
            .batch_delete(
                "Item",
                Some(&Predicate::Eq("keep".to_string(), Value::Bool(false))),
            )
            .unwrap();
        assert_eq!(deleted, 21);
        assert_eq!(ctx.count("Item"), 21);

        // 3. A live activity updates its content state to 21.
        let mut center = ActivityCenter::new();
        let id = center.start(
            HashMap::from([("match".to_string(), "home-vs-away".to_string())]),
            HashMap::from([("score".to_string(), "0".to_string())]),
        );
        center
            .update(
                id,
                HashMap::from([("score".to_string(), "21".to_string())]),
            )
            .unwrap();
        let activity_value: i64 = center
            .activity(id)
            .unwrap()
            .content_state
            .get("score")
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(activity_value, 21);

        assert_eq!(ws_number + deleted as i64, 42);
    }
}
