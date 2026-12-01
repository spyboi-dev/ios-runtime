//! CoreSpotlight and iCloud round 2: searchable item attribute
//! sets, search queries, index extension reindexing, key-value
//! change logs and key validation, shared group defaults backed
//! by a file, and group file presenters.
//!
//! Milestone 65. The attribute set matches words against its
//! own fields, queries run against the real inverted index, the
//! change log records caller-given sync reasons, group defaults
//! persist as `key=value` lines in the group container, and the
//! file presenter logs the changes the caller reports. No
//! Spotlight daemon or iCloud account is contacted.

use crate::{AppGroupContainer, CSSearchableIndex, CSSearchableItem, GroupError, SearchError};
use std::collections::HashMap;

/// The attribute set for a searchable item: content type, title,
// description, and keywords. Matching is case-insensitive word
/// matching against the joined fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CSSearchableItemAttributeSet {
    pub content_type: String,
    pub title: String,
    pub content_description: String,
    pub keywords: Vec<String>,
}

impl CSSearchableItemAttributeSet {
    pub fn new(content_type: &str, title: &str, content_description: &str) -> Self {
        Self {
            content_type: content_type.to_string(),
            title: title.to_string(),
            content_description: content_description.to_string(),
            keywords: Vec::new(),
        }
    }

    pub fn with_keywords(mut self, keywords: Vec<String>) -> Self {
        self.keywords = keywords;
        self
    }

    /// True when every word in the query appears in the title,
    /// the description, or a keyword.
    pub fn matches(&self, query: &str) -> bool {
        let haystack = format!(
            "{} {} {}",
            self.title,
            self.content_description,
            self.keywords.join(" ")
        )
        .to_lowercase();
        query
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .all(|word| haystack.contains(word))
    }
}

/// A search query: the query string, whether it was cancelled,
/// and the items it found. Starting runs the query against the
/// index and records the results.
#[derive(Debug, Default)]
pub struct CSSearchQuery {
    query: String,
    cancelled: bool,
    found: Vec<CSSearchableItem>,
}

impl CSSearchQuery {
    pub fn new(query: &str) -> Self {
        Self {
            query: query.to_string(),
            cancelled: false,
            found: Vec::new(),
        }
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn cancel(&mut self) {
        self.cancelled = true;
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    pub fn start(&mut self, index: &CSSearchableIndex) -> Result<(), SearchError> {
        if self.cancelled {
            self.found.clear();
            return Ok(());
        }
        self.found = index.search(&self.query)?;
        Ok(())
    }

    pub fn found_items(&self) -> &[CSSearchableItem] {
        &self.found
    }

    pub fn found_count(&self) -> usize {
        self.found.len()
    }
}

/// Index extension work: reindex everything already in the
/// index, and batch-index new items. Counts are what a test
/// asserts; the index itself does the work.
#[derive(Debug, Default)]
pub struct CSIndexExtension {
    reindexed: usize,
    batch_indexed: usize,
}

impl CSIndexExtension {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reindex every item in the index and return how many were
    /// reindexed.
    pub fn reindex_all(&mut self, index: &mut CSSearchableIndex) -> usize {
        let count = index.item_count();
        index.reindex();
        self.reindexed += count;
        count
    }

    pub fn batch_index(
        &mut self,
        index: &mut CSSearchableIndex,
        items: Vec<CSSearchableItem>,
    ) -> usize {
        let count = items.len();
        index.index_items(items);
        self.batch_indexed += count;
        count
    }

    pub fn reindexed_total(&self) -> usize {
        self.reindexed
    }

    pub fn batch_indexed_total(&self) -> usize {
        self.batch_indexed
    }
}

/// Why a key-value key changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KVSChangeReason {
    ServerChange,
    AccountChange,
    InitialSync,
}

/// One key-value change: the key, the reason, and the day it
/// was recorded on (days since the epoch, caller-driven).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KVSChange {
    pub key: String,
    pub reason: KVSChangeReason,
    pub day: u64,
}

/// A log of key-value changes, per key.
#[derive(Debug, Default)]
pub struct KVSChangeLog {
    changes: Vec<KVSChange>,
}

impl KVSChangeLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, key: &str, reason: KVSChangeReason, day: u64) {
        self.changes.push(KVSChange {
            key: key.to_string(),
            reason,
            day,
        });
    }

    pub fn changes_for(&self, key: &str) -> Vec<&KVSChange> {
        self.changes.iter().filter(|c| c.key == key).collect()
    }

    pub fn latest_reason(&self, key: &str) -> Option<KVSChangeReason> {
        self.changes
            .iter()
            .rev()
            .find(|c| c.key == key)
            .map(|c| c.reason)
    }

    pub fn total(&self) -> usize {
        self.changes.len()
    }
}

/// Key validation for the key-value store: keys are non-empty,
/// at most 64 characters, and hold no control characters.
pub const KVS_MAX_KEY_LEN: usize = 64;

/// True when a key is valid for the key-value store.
pub fn is_valid_kvs_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= KVS_MAX_KEY_LEN && !key.chars().any(|c| c.is_control())
}

/// Shared defaults in an app group container, persisted as
/// `key=value` lines in a `group-defaults.txt` file inside the
/// container. Loading reads the file back.
#[derive(Debug)]
pub struct GroupDefaults {
    container: AppGroupContainer,
    values: HashMap<String, String>,
}

const GROUP_DEFAULTS_FILE: &str = "group-defaults.txt";

impl GroupDefaults {
    pub fn new(container: AppGroupContainer) -> Self {
        Self {
            container,
            values: HashMap::new(),
        }
    }

    pub fn set(&mut self, key: &str, value: &str) -> Result<(), GroupError> {
        self.values.insert(key.to_string(), value.to_string());
        self.persist()
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    pub fn remove(&mut self, key: &str) -> Result<(), GroupError> {
        self.values.remove(key);
        self.persist()
    }

    fn persist(&self) -> Result<(), GroupError> {
        let mut lines: Vec<String> = self
            .values
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        lines.sort();
        self.container
            .write_file(GROUP_DEFAULTS_FILE, lines.join("\n").as_bytes())
    }

    /// Load the persisted defaults from the container file.
    /// A missing file loads nothing and is not an error.
    pub fn load(container: AppGroupContainer) -> Result<Self, GroupError> {
        let mut defaults = Self::new(container);
        if defaults.container.file_exists(GROUP_DEFAULTS_FILE)? {
            let bytes = defaults.container.read_file(GROUP_DEFAULTS_FILE)?;
            let text = String::from_utf8_lossy(&bytes);
            for line in text.lines() {
                if let Some((key, value)) = line.split_once('=') {
                    defaults
                        .values
                        .insert(key.to_string(), value.to_string());
                }
            }
        }
        Ok(defaults)
    }
}

/// A group file presenter: it watches one file in the container
/// and logs the changes the caller reports for it.
#[derive(Debug, Default)]
pub struct GroupFilePresenter {
    file: String,
    changes: Vec<String>,
}

impl GroupFilePresenter {
    pub fn new(file: &str) -> Self {
        Self {
            file: file.to_string(),
            changes: Vec::new(),
        }
    }

    pub fn file(&self) -> &str {
        &self.file
    }

    pub fn note_changed(&mut self, description: &str) {
        self.changes.push(description.to_string());
    }

    pub fn changes(&self) -> &[String] {
        &self.changes
    }

    pub fn change_count(&self) -> usize {
        self.changes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NSUbiquitousKeyValueStore;

    #[test]
    fn attribute_set_matches_words_in_title_description_keywords() {
        let attrs = CSSearchableItemAttributeSet::new(
            "public.text",
            "Holiday photos",
            "Pictures from the beach trip",
        )
        .with_keywords(vec!["beach".to_string(), "summer".to_string()]);
        assert!(attrs.matches("holiday"));
        assert!(attrs.matches("beach trip"));
        assert!(attrs.matches("SUMMER"));
        assert!(!attrs.matches("mountain"));
        assert!(!attrs.matches("beach mountain"));
    }

    #[test]
    fn search_query_finds_indexed_items_and_cancels() {
        let mut index = CSSearchableIndex::new();
        let items: Vec<CSSearchableItem> = (0..21)
            .map(|i| {
                CSSearchableItem::new(
                    &format!("item-{i:02}"),
                    &format!("Spotlight note {i}"),
                    "searchable test content",
                )
            })
            .collect();
        index.index_items(items);
        let mut query = CSSearchQuery::new("spotlight");
        assert!(query.start(&index).is_ok());
        assert_eq!(query.found_count(), 21);
        let mut cancelled = CSSearchQuery::new("spotlight");
        cancelled.cancel();
        assert!(cancelled.start(&index).is_ok());
        assert_eq!(cancelled.found_count(), 0);
        let mut empty = CSSearchQuery::new("   ");
        assert!(empty.start(&index).is_err());
    }

    #[test]
    fn index_extension_reindexes_and_batch_indexes() {
        let mut index = CSSearchableIndex::new();
        index.index_items(vec![CSSearchableItem::new(
            "item-00",
            "First",
            "content",
        )]);
        let mut extension = CSIndexExtension::new();
        assert_eq!(extension.reindex_all(&mut index), 1);
        let batch: Vec<CSSearchableItem> = (1..6)
            .map(|i| CSSearchableItem::new(&format!("item-{i:02}"), "Batch", "content"))
            .collect();
        assert_eq!(extension.batch_index(&mut index, batch), 5);
        assert_eq!(index.item_count(), 6);
        assert_eq!(extension.reindexed_total(), 1);
        assert_eq!(extension.batch_indexed_total(), 5);
    }

    #[test]
    fn kvs_change_log_records_reason_per_key() {
        let mut log = KVSChangeLog::new();
        log.record("theme", KVSChangeReason::InitialSync, 20_000);
        log.record("theme", KVSChangeReason::ServerChange, 20_001);
        log.record("volume", KVSChangeReason::AccountChange, 20_001);
        assert_eq!(log.total(), 3);
        assert_eq!(log.changes_for("theme").len(), 2);
        assert_eq!(
            log.latest_reason("theme"),
            Some(KVSChangeReason::ServerChange)
        );
        assert_eq!(
            log.latest_reason("volume"),
            Some(KVSChangeReason::AccountChange)
        );
        assert_eq!(log.latest_reason("missing"), None);
        let _store = NSUbiquitousKeyValueStore::pair();
    }

    #[test]
    fn kvs_key_validation() {
        assert!(is_valid_kvs_key("theme"));
        assert!(!is_valid_kvs_key(""));
        assert!(!is_valid_kvs_key(&"k".repeat(65)));
        assert!(is_valid_kvs_key(&"k".repeat(64)));
        assert!(!is_valid_kvs_key("bad\nkey"));
    }

    #[test]
    fn group_defaults_persist_to_file_and_load_back() {
        let group_id = format!("group.test.{}", std::process::id());
        let container = AppGroupContainer::new(&group_id).unwrap();
        let mut defaults = GroupDefaults::new(container);
        defaults.set("theme", "dark").unwrap();
        defaults.set("volume", "21").unwrap();
        assert_eq!(defaults.get("theme"), Some("dark"));
        let container2 = AppGroupContainer::new(&group_id).unwrap();
        let loaded = GroupDefaults::load(container2).unwrap();
        assert_eq!(loaded.get("theme"), Some("dark"));
        assert_eq!(loaded.get("volume"), Some("21"));
        let mut loaded = loaded;
        loaded.remove("volume").unwrap();
        assert_eq!(loaded.get("volume"), None);
        let container3 = AppGroupContainer::new(&group_id).unwrap();
        let reloaded = GroupDefaults::load(container3).unwrap();
        assert_eq!(reloaded.get("theme"), Some("dark"));
        assert_eq!(reloaded.get("volume"), None);
    }

    #[test]
    fn group_file_presenter_logs_changes() {
        let mut presenter = GroupFilePresenter::new("notes.txt");
        assert_eq!(presenter.file(), "notes.txt");
        presenter.note_changed("content changed");
        presenter.note_changed("moved");
        assert_eq!(presenter.change_count(), 2);
        assert_eq!(presenter.changes()[0], "content changed");
    }
}
