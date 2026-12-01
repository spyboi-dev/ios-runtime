//! More iOS services: SiriKit, CallKit, HomeKit, and CarPlay.
//!
//! Milestone 38. Each service is a mock over in-memory state:
//! intents are handled, calls move through their states, home
//! accessories toggle, and CarPlay templates stack. Nothing here
//! talks to Siri, telephony, a home hub, or a car; the services
//! are the record of what the app asked for, so apps that drive
//! them can run and be tested.
//!
//! Milestone 55 adds round 2: Siri shortcuts, CallKit observers
//! and transactions, HomeKit action sets and triggers, and
//! CarPlay list, grid, and alert templates.

pub mod callkit;
pub mod carplay;
pub mod homekit;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod siri;

pub use round2::{
    CPAlertTemplate, CPGridButton, CPGridTemplate, CPListItem, CPListSection, CPListTemplate,
    CXAction, CXCallController, CXCallObserver, CXProviderConfiguration, CXTransaction,
    HMAction, HMActionSet, HMTrigger, HomeAutomationCenter, ObservedCall, ShortcutCenter,
    SiriShortcut,
};
pub use round3::{
    CallDirectoryEntry, CallDirectoryExtension, CallDirectoryManager, CPInformationTemplate,
    CPMapTemplate, CPNowPlayingTemplate, CPSearchTemplate, DirectoryVerdict, FirmwareUpdate,
    HomeScene, HomeZone, IntentParameterResolution, IntentParameterResolver, SceneAction,
    VoiceShortcut, VoiceShortcutCenter,
};
pub use round4::{
    AlertAction4, AlertActionStyle4, AlertFlow4, CallStats4, CallUpdate4,
    CharacteristicSpec4, DonationCenter4, IntentSchema4, ListPager4, ListRow4,
    ParameterSpec4, ParameterType4, ProviderSession4, RoomPlanner4, apply_characteristic4,
};

use std::fmt;

/// Errors from the mock services.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServicesError {
    UnknownIntent(String),
    MissingParameter(String),
    UnknownCall(String),
    InvalidCallState(String),
    UnknownHome(String),
    UnknownRoom(String),
    UnknownAccessory(String),
    InvalidState(String),
}

impl fmt::Display for ServicesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownIntent(k) => write!(f, "unknown intent: {k}"),
            Self::MissingParameter(p) => write!(f, "missing intent parameter: {p}"),
            Self::UnknownCall(u) => write!(f, "unknown call: {u}"),
            Self::InvalidCallState(s) => write!(f, "invalid call state: {s}"),
            Self::UnknownHome(h) => write!(f, "unknown home: {h}"),
            Self::UnknownRoom(r) => write!(f, "unknown room: {r}"),
            Self::UnknownAccessory(a) => write!(f, "unknown accessory: {a}"),
            Self::InvalidState(s) => write!(f, "invalid state: {s}"),
        }
    }
}

impl std::error::Error for ServicesError {}

#[cfg(test)]
mod integration {
    use super::homekit::{HMAccessory, HMHomeManager};
    use super::siri::{IntentKind, SiriHandler, SiriIntent};

    #[test]
    fn toolbar_siri_homekit_returns_42() {
        // Toolbar with 42 items.
        let mut rt = uikit::UIKitRuntime::new();
        let items: Vec<uikit::UIBarButtonItem> = (0..42)
            .map(|i| uikit::UIBarButtonItem::new(format!("Item {i}")))
            .collect();
        let toolbar = rt
            .create_toolbar(
                coregraphics::CGRect::new(0.0, 0.0, 390.0, 44.0),
                items,
            )
            .unwrap();
        assert_eq!(rt.toolbars[&toolbar].items.len(), 42);

        // Siri: SearchPhotos over 42 photos finds the 21 tagged
        // "beach".
        let mut siri = SiriHandler::new();
        for i in 0..42 {
            let tag = if i % 2 == 0 { "beach" } else { "city" };
            siri.photos.push(format!("photo-{i}-{tag}"));
        }
        let intent = SiriIntent {
            kind: IntentKind::SearchPhotos,
            parameters: [("query".to_string(), "beach".to_string())]
                .into_iter()
                .collect(),
            suggested_invocation_phrase: "Show my beach photos".to_string(),
        };
        let result = siri.handle(&intent).unwrap();
        let found: u32 = result.values["result_count"].parse().unwrap();
        assert_eq!(found, 21);

        // HomeKit: toggle a lamp 21 times.
        let mut homes = HMHomeManager::new();
        homes.add_home("Home").unwrap();
        homes.add_room("Home", "Living Room").unwrap();
        homes
            .add_accessory(
                "Home",
                "Living Room",
                HMAccessory {
                    name: "Lamp".to_string(),
                    category: "Lightbulb".to_string(),
                    reachable: true,
                    on: false,
                    services: Vec::new(),
                    toggle_count: 0,
                },
            )
            .unwrap();
        for _ in 0..21 {
            homes.toggle_accessory("Home", "Lamp").unwrap();
        }
        let toggles = homes.accessory("Home", "Lamp").unwrap().toggle_count;
        assert_eq!(toggles, 21);

        assert_eq!(found + toggles, 42);
    }
}
