//! SiriKit: intent donations and handling.
//!
//! An app donates the intents it can run so Siri can suggest
//! them, and handles the ones Siri sends. Handling here is real
//! against the handler's own state: SearchPhotos searches the
//! handler's photo list, and every other intent checks its
//! required parameters and reports what it would do. Nothing
//! here talks to Siri.

use crate::ServicesError;
use std::collections::HashMap;

/// An intent the user can ask Siri to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntentKind {
    StartWorkout,
    SendMessage,
    SearchPhotos,
    PlayMedia,
    GetDirections,
    Custom(String),
}

/// One intent: its kind, string parameters, and the phrase the
/// user would say to invoke it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiriIntent {
    pub kind: IntentKind,
    pub parameters: HashMap<String, String>,
    pub suggested_invocation_phrase: String,
}

impl SiriIntent {
    pub fn new(kind: IntentKind) -> Self {
        Self {
            kind,
            parameters: HashMap::new(),
            suggested_invocation_phrase: String::new(),
        }
    }

    pub fn with_param(mut self, key: &str, value: &str) -> Self {
        self.parameters.insert(key.to_string(), value.to_string());
        self
    }

    pub fn with_phrase(mut self, phrase: &str) -> Self {
        self.suggested_invocation_phrase = phrase.to_string();
        self
    }
}

/// What handling an intent returns: a code (0 means handled)
/// and string result values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntentResult {
    pub code: i32,
    pub values: HashMap<String, String>,
}

/// A Siri intent handler: donated intents, a small photo library
/// that SearchPhotos searches, and a log of what was handled.
#[derive(Debug, Default)]
pub struct SiriHandler {
    pub donations: Vec<SiriIntent>,
    /// Photo identifiers SearchPhotos can find. A query matches
    /// a photo whose identifier contains the query text.
    pub photos: Vec<String>,
    /// (intent kind, result code) for every handled intent.
    pub handled: Vec<(IntentKind, i32)>,
}

impl SiriHandler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Donate an intent so Siri can suggest it later. Donating
    /// the same intent twice keeps both donations.
    pub fn donate(&mut self, intent: SiriIntent) {
        self.donations.push(intent);
    }

    fn required<'a>(intent: &'a SiriIntent, key: &str) -> Result<&'a str, ServicesError> {
        intent
            .parameters
            .get(key)
            .map(|s| s.as_str())
            .ok_or_else(|| ServicesError::MissingParameter(key.to_string()))
    }

    /// Handle an intent. Missing a required parameter is an
    /// error; a handled intent is logged with its result code.
    pub fn handle(&mut self, intent: &SiriIntent) -> Result<IntentResult, ServicesError> {
        let mut values: HashMap<String, String> = HashMap::new();
        match &intent.kind {
            IntentKind::StartWorkout => {
                let workout = Self::required(intent, "workout_type")?.to_string();
                values.insert("workout_type".to_string(), workout);
            }
            IntentKind::SendMessage => {
                let recipient = Self::required(intent, "recipient")?.to_string();
                let message = Self::required(intent, "message")?.to_string();
                values.insert("recipient".to_string(), recipient);
                values.insert("message".to_string(), message);
            }
            IntentKind::SearchPhotos => {
                let query = Self::required(intent, "query")?.to_string();
                let count = self.photos.iter().filter(|p| p.contains(&query)).count();
                values.insert("result_count".to_string(), count.to_string());
                values.insert("query".to_string(), query);
            }
            IntentKind::PlayMedia => {
                let media = Self::required(intent, "media")?.to_string();
                values.insert("media".to_string(), media);
            }
            IntentKind::GetDirections => {
                let destination = Self::required(intent, "destination")?.to_string();
                values.insert("destination".to_string(), destination);
            }
            IntentKind::Custom(name) => {
                if name.is_empty() {
                    return Err(ServicesError::UnknownIntent(String::new()));
                }
                values.insert("intent".to_string(), name.clone());
            }
        }
        let result = IntentResult { code: 0, values };
        self.handled.push((intent.kind.clone(), 0));
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn donate_and_handle_each_kind() {
        let mut handler = SiriHandler::new();
        let workout = SiriIntent::new(IntentKind::StartWorkout)
            .with_param("workout_type", "Running")
            .with_phrase("Start a run");
        handler.donate(workout.clone());
        assert_eq!(handler.donations.len(), 1);
        let result = handler.handle(&workout).unwrap();
        assert_eq!(result.code, 0);
        assert_eq!(result.values["workout_type"], "Running");

        let message = SiriIntent::new(IntentKind::SendMessage)
            .with_param("recipient", "Ana")
            .with_param("message", "On my way");
        let result = handler.handle(&message).unwrap();
        assert_eq!(result.values["recipient"], "Ana");

        let media = SiriIntent::new(IntentKind::PlayMedia).with_param("media", "Focus");
        assert_eq!(handler.handle(&media).unwrap().values["media"], "Focus");

        let directions = SiriIntent::new(IntentKind::GetDirections)
            .with_param("destination", "Home");
        assert_eq!(
            handler.handle(&directions).unwrap().values["destination"],
            "Home"
        );

        let custom = SiriIntent::new(IntentKind::Custom("WaterPlants".to_string()));
        assert_eq!(
            handler.handle(&custom).unwrap().values["intent"],
            "WaterPlants"
        );
        assert_eq!(handler.handled.len(), 5);
    }

    #[test]
    fn search_photos_counts_matches_and_missing_param_errors() {
        let mut handler = SiriHandler::new();
        handler.photos = vec![
            "photo-1-beach".to_string(),
            "photo-2-city".to_string(),
            "photo-3-beach".to_string(),
        ];
        let search = SiriIntent::new(IntentKind::SearchPhotos).with_param("query", "beach");
        assert_eq!(
            handler.handle(&search).unwrap().values["result_count"],
            "2"
        );
        let no_query = SiriIntent::new(IntentKind::SearchPhotos);
        assert!(matches!(
            handler.handle(&no_query),
            Err(ServicesError::MissingParameter(_))
        ));
        let empty = SiriIntent::new(IntentKind::Custom(String::new()));
        assert!(matches!(
            handler.handle(&empty),
            Err(ServicesError::UnknownIntent(_))
        ));
    }
}
