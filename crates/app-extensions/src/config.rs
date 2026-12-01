//! Widget configurations: intent-based widget setup.
//!
//! Milestone 31. A `WidgetConfiguration` pairs a widget kind
//! with the intent that configures it (`IntentConfiguration` in
//! WidgetKit: the user picks values in the widget's intent, and
//! the widget renders from them). `ConfigurationCenter` holds
//! the registered kinds; updating a configuration records a
//! timeline reload for that kind, the way WidgetKit reloads a
//! widget's timelines when its configuration changes. Nothing
//! here renders a widget: the timeline provider owns that.

use super::{AppExtensionError, INIntent};
use std::collections::HashMap;

/// One widget configuration: a kind, display strings, and the
/// intent carrying the user's chosen values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidgetConfiguration {
    pub kind: String,
    pub display_name: String,
    pub description: String,
    pub intent: INIntent,
}

impl WidgetConfiguration {
    pub fn new(kind: &str, display_name: &str, description: &str, intent: INIntent) -> Self {
        Self {
            kind: kind.to_string(),
            display_name: display_name.to_string(),
            description: description.to_string(),
            intent,
        }
    }
}

/// The registry of widget configurations, plus a reload count
/// per kind. A reload count is what a test asserts; the host
/// performs the reload.
#[derive(Debug, Default)]
pub struct ConfigurationCenter {
    configurations: HashMap<String, WidgetConfiguration>,
    reloads: HashMap<String, u32>,
}

impl ConfigurationCenter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a configuration. Registering the same kind
    /// again replaces it.
    pub fn register(&mut self, configuration: WidgetConfiguration) {
        self.configurations
            .insert(configuration.kind.clone(), configuration);
    }

    /// The configuration for a kind, if one is registered.
    pub fn configuration(&self, kind: &str) -> Option<&WidgetConfiguration> {
        self.configurations.get(kind)
    }

    /// Registered kinds, in no particular order.
    pub fn kinds(&self) -> Vec<String> {
        self.configurations.keys().cloned().collect()
    }

    /// Replace a kind's intent and record a timeline reload for
    /// that kind. An unregistered kind is a typed error.
    pub fn update_configuration(
        &mut self,
        kind: &str,
        intent: INIntent,
    ) -> Result<(), AppExtensionError> {
        let configuration = self
            .configurations
            .get_mut(kind)
            .ok_or_else(|| AppExtensionError::UnknownConfiguration(kind.to_string()))?;
        configuration.intent = intent;
        *self.reloads.entry(kind.to_string()).or_insert(0) += 1;
        Ok(())
    }

    /// Timeline reloads recorded for a kind.
    pub fn reload_count(&self, kind: &str) -> u32 {
        self.reloads.get(kind).copied().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> WidgetConfiguration {
        WidgetConfiguration::new(
            "ScoreWidget",
            "Score",
            "Shows the score",
            INIntent::new("ScoreConfig").with_parameter("team", "home"),
        )
    }

    #[test]
    fn register_update_reloads_and_keeps_the_new_intent() {
        let mut center = ConfigurationCenter::new();
        center.register(config());
        assert_eq!(center.reload_count("ScoreWidget"), 0);
        assert_eq!(
            center.configuration("ScoreWidget").unwrap().intent.parameter("team"),
            Some("home")
        );
        center
            .update_configuration(
                "ScoreWidget",
                INIntent::new("ScoreConfig").with_parameter("team", "away"),
            )
            .unwrap();
        assert_eq!(center.reload_count("ScoreWidget"), 1);
        assert_eq!(
            center.configuration("ScoreWidget").unwrap().intent.parameter("team"),
            Some("away")
        );
        center
            .update_configuration(
                "ScoreWidget",
                INIntent::new("ScoreConfig").with_parameter("team", "home"),
            )
            .unwrap();
        assert_eq!(center.reload_count("ScoreWidget"), 2);
    }

    #[test]
    fn unknown_kind_is_an_error_and_kinds_list() {
        let mut center = ConfigurationCenter::new();
        assert_eq!(
            center.update_configuration("Missing", INIntent::new("X")),
            Err(AppExtensionError::UnknownConfiguration("Missing".to_string()))
        );
        assert_eq!(center.configuration("Missing"), None);
        center.register(config());
        assert_eq!(center.kinds(), vec!["ScoreWidget".to_string()]);
    }
}
