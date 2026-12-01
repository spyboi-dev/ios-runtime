//! CSSearchableIndex: index items, search by query, delete
//! items, reindex. A query is a list of words; an item matches
//! when every query word appears as a substring of one of the
//! item's words (case-insensitive). The match runs through an
//! inverted index of lowercase words to item identifiers,
//! rebuilt on reindex.

use std::collections::{HashMap, HashSet};
use std::fmt;

/// What can go wrong searching.
#[derive(Debug, PartialEq, Eq)]
pub enum SearchError {
    /// The query has no words in it.
    EmptyQuery,
}

impl fmt::Display for SearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyQuery => write!(f, "search query is empty"),
        }
    }
}

impl std::error::Error for SearchError {}

/// One searchable item: a stable identifier plus the title and
/// content the query matches against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CSSearchableItem {
    pub identifier: String,
    pub title: String,
    pub content: String,
}

impl CSSearchableItem {
    pub fn new(identifier: &str, title: &str, content: &str) -> Self {
        Self {
            identifier: identifier.to_string(),
            title: title.to_string(),
            content: content.to_string(),
        }
    }
}

/// Split text into lowercase words on anything that is not a
/// letter or a digit.
fn words_of(text: &str) -> HashSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_string())
        .collect()
}

/// The searchable index.
#[derive(Debug, Default)]
pub struct CSSearchableIndex {
    items: HashMap<String, CSSearchableItem>,
    /// Lowercase word -> identifiers of items containing it.
    inverted: HashMap<String, HashSet<String>>,
}

impl CSSearchableIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Index items, replacing any item with the same identifier.
    pub fn index_items(&mut self, items: Vec<CSSearchableItem>) {
        for item in items {
            self.index_one(item);
        }
    }

    fn index_one(&mut self, item: CSSearchableItem) {
        if let Some(old) = self.items.get(&item.identifier).cloned() {
            self.remove_from_index(&item.identifier, &old);
        }
        self.add_to_index(&item);
        self.items.insert(item.identifier.clone(), item);
    }

    fn add_to_index(&mut self, item: &CSSearchableItem) {
        for word in words_of(&format!("{} {}", item.title, item.content)) {
            self.inverted
                .entry(word)
                .or_default()
                .insert(item.identifier.clone());
        }
    }

    fn remove_from_index(&mut self, id: &str, item: &CSSearchableItem) {
        for word in words_of(&format!("{} {}", item.title, item.content)) {
            if let Some(ids) = self.inverted.get_mut(&word) {
                ids.remove(id);
                if ids.is_empty() {
                    self.inverted.remove(&word);
                }
            }
        }
    }

    /// Search for items matching every word in `query`.
    /// Results are sorted by identifier, so the order is
    /// stable.
    pub fn search(&self, query: &str) -> Result<Vec<CSSearchableItem>, SearchError> {
        let words: Vec<String> = query
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(|w| w.to_string())
            .collect();
        if words.is_empty() {
            return Err(SearchError::EmptyQuery);
        }
        let mut candidates: Option<HashSet<String>> = None;
        for word in &words {
            let mut hits: HashSet<String> = HashSet::new();
            for (vocab, ids) in &self.inverted {
                if vocab.contains(word.as_str()) {
                    hits.extend(ids.iter().cloned());
                }
            }
            candidates = Some(match candidates {
                None => hits,
                Some(prev) => prev.intersection(&hits).cloned().collect(),
            });
        }
        let mut found: Vec<CSSearchableItem> = candidates
            .unwrap_or_default()
            .iter()
            .filter_map(|id| self.items.get(id))
            .cloned()
            .collect();
        found.sort_by(|a, b| a.identifier.cmp(&b.identifier));
        Ok(found)
    }

    /// Delete items by identifier. Unknown identifiers are
    /// ignored.
    pub fn delete_items(&mut self, identifiers: &[String]) {
        for id in identifiers {
            if let Some(item) = self.items.remove(id) {
                self.remove_from_index(id, &item);
            }
        }
    }

    /// Delete every item.
    pub fn delete_all(&mut self) {
        self.items.clear();
        self.inverted.clear();
    }

    /// Rebuild the inverted index from the items. The results
    /// are unchanged; this is the recovery path after a corrupt
    /// or stale index.
    pub fn reindex(&mut self) {
        self.inverted.clear();
        let items: Vec<CSSearchableItem> = self.items.values().cloned().collect();
        for item in &items {
            self.add_to_index(item);
        }
    }

    /// How many items are indexed.
    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    /// Look up one item by identifier.
    pub fn get(&self, identifier: &str) -> Option<&CSSearchableItem> {
        self.items.get(identifier)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_index() -> CSSearchableIndex {
        let mut index = CSSearchableIndex::new();
        index.index_items(vec![
            CSSearchableItem::new("1", "The Answer", "forty two is the answer"),
            CSSearchableItem::new("2", "Question", "what is the answer to life"),
            CSSearchableItem::new("3", "Shopping", "buy milk and bread"),
        ]);
        index
    }

    #[test]
    fn search_matches_case_insensitively() {
        let index = sample_index();
        let found = index.search("ANSWER").unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].identifier, "1");
        assert_eq!(found[1].identifier, "2");
    }

    #[test]
    fn search_requires_every_word() {
        let index = sample_index();
        let found = index.search("answer life").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].identifier, "2");
        assert!(index.search("answer zebra").unwrap().is_empty());
    }

    #[test]
    fn search_matches_word_substrings() {
        let index = sample_index();
        let found = index.search("ans").unwrap();
        assert_eq!(found.len(), 2);
    }

    #[test]
    fn delete_removes_items_from_results() {
        let mut index = sample_index();
        index.delete_items(&["1".to_string(), "missing".to_string()]);
        assert_eq!(index.item_count(), 2);
        let found = index.search("answer").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].identifier, "2");
    }

    #[test]
    fn reindex_keeps_results() {
        let mut index = sample_index();
        index.reindex();
        assert_eq!(index.search("answer").unwrap().len(), 2);
        assert_eq!(index.search("milk").unwrap().len(), 1);
    }

    #[test]
    fn empty_query_is_an_error() {
        let index = sample_index();
        assert_eq!(index.search("   "), Err(SearchError::EmptyQuery));
        assert_eq!(index.search(""), Err(SearchError::EmptyQuery));
    }

    #[test]
    fn reindexing_an_item_replaces_it() {
        let mut index = sample_index();
        index.index_items(vec![CSSearchableItem::new(
            "3",
            "Shopping",
            "buy cheese instead",
        )]);
        assert!(index.search("milk").unwrap().is_empty());
        assert_eq!(index.search("cheese").unwrap().len(), 1);
    }
}
