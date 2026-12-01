//! App Shortcuts: the phrases a user speaks or types to run
//! an app intent, and the donations that teach Siri the phrases.
//! A shortcut pairs a phrase with an intent name; donating it
//! records that the user ran the intent, so the phrase shows up
//! as a suggestion. There is no Siri here, only the record of
//! what was donated and suggested.

/// One app shortcut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppShortcut {
    /// Spoken phrase, e.g. `Order my usual`.
    pub phrase: String,
    /// Intent the phrase runs, e.g. `OrderIntent`.
    pub intent: String,
    /// Short title shown in Shortcuts.
    pub title: String,
    /// How many times the intent was donated.
    pub donations: u32,
}

impl AppShortcut {
    pub fn new(phrase: &str, intent: &str, title: &str) -> Self {
        Self {
            phrase: phrase.to_string(),
            intent: intent.to_string(),
            title: title.to_string(),
            donations: 0,
        }
    }
}

/// Errors from shortcut operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutError {
    /// No shortcut with this phrase is registered.
    UnknownPhrase(String),
}

impl std::fmt::Display for ShortcutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownPhrase(p) => write!(f, "no app shortcut for phrase {p}"),
        }
    }
}

impl std::error::Error for ShortcutError {}

/// Registry for one app's shortcuts.
#[derive(Debug, Default)]
pub struct AppShortcuts {
    shortcuts: Vec<AppShortcut>,
    /// Phrases suggested, in donation order.
    suggestions: Vec<String>,
}

impl AppShortcuts {
    pub fn new(shortcuts: Vec<AppShortcut>) -> Self {
        Self {
            shortcuts,
            suggestions: Vec::new(),
        }
    }

    pub fn shortcuts(&self) -> &[AppShortcut] {
        &self.shortcuts
    }

    pub fn suggestions(&self) -> &[String] {
        &self.suggestions
    }

    /// Find a shortcut by its phrase.
    pub fn find(&self, phrase: &str) -> Option<&AppShortcut> {
        self.shortcuts.iter().find(|s| s.phrase == phrase)
    }

    /// Donate a shortcut: the user ran its intent, so the
    /// phrase becomes a suggestion. Returns the donation count.
    pub fn donate(&mut self, phrase: &str) -> Result<u32, ShortcutError> {
        let Some(shortcut) = self.shortcuts.iter_mut().find(|s| s.phrase == phrase) else {
            return Err(ShortcutError::UnknownPhrase(phrase.to_string()));
        };
        shortcut.donations += 1;
        if !self.suggestions.iter().any(|s| s == phrase) {
            self.suggestions.push(phrase.to_string());
        }
        Ok(shortcut.donations)
    }

    /// Shortcuts donated at least once, most donated first.
    pub fn suggested_shortcuts(&self) -> Vec<&AppShortcut> {
        let mut donated: Vec<&AppShortcut> =
            self.shortcuts.iter().filter(|s| s.donations > 0).collect();
        donated.sort_by_key(|s| std::cmp::Reverse(s.donations));
        donated
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shortcuts() -> AppShortcuts {
        AppShortcuts::new(vec![
            AppShortcut::new("Order my usual", "OrderIntent", "Order usual"),
            AppShortcut::new("Show my tickets", "TicketsIntent", "My tickets"),
        ])
    }

    #[test]
    fn donate_records_suggestion() {
        let mut s = shortcuts();
        assert_eq!(s.donate("Order my usual").unwrap(), 1);
        assert_eq!(s.donate("Order my usual").unwrap(), 2);
        assert_eq!(s.suggestions(), &["Order my usual".to_string()]);
        assert_eq!(s.find("Order my usual").unwrap().donations, 2);
    }

    #[test]
    fn donate_unknown_phrase_fails() {
        let mut s = shortcuts();
        assert_eq!(
            s.donate("Play music").unwrap_err(),
            ShortcutError::UnknownPhrase("Play music".to_string())
        );
        assert!(s.suggestions().is_empty());
    }

    #[test]
    fn suggested_shortcuts_most_donated_first() {
        let mut s = shortcuts();
        s.donate("Show my tickets").unwrap();
        s.donate("Order my usual").unwrap();
        s.donate("Order my usual").unwrap();
        let suggested = s.suggested_shortcuts();
        assert_eq!(suggested.len(), 2);
        assert_eq!(suggested[0].phrase, "Order my usual");
        assert_eq!(suggested[1].phrase, "Show my tickets");
    }
}
