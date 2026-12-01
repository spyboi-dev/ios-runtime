//! NSUbiquitousKeyValueStore: a key-value store with mock sync
//! between two store instances. Two stores created by `pair`
//! share a hub; `synchronize` pushes the store's changed keys
//! to the hub and pulls keys other stores pushed since its last
//! sync. Each key carries a version, so the last writer wins,
//! and a removal is a tombstone that deletes the key from the
//! other store on its next sync. No iCloud account is
//! contacted and nothing leaves this process.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

#[derive(Debug, Default)]
struct Hub {
    /// Key -> (value, version).
    values: HashMap<String, (String, u64)>,
    /// Key -> version of the removal.
    removed: HashMap<String, u64>,
    clock: u64,
}

/// A key-value store that syncs with its pair through a shared
/// hub.
#[derive(Debug)]
pub struct NSUbiquitousKeyValueStore {
    hub: Arc<Mutex<Hub>>,
    local: HashMap<String, String>,
    dirty: HashSet<String>,
    /// Hub clock at this store's last sync.
    last_seen: u64,
}

impl NSUbiquitousKeyValueStore {
    fn with_hub(hub: Arc<Mutex<Hub>>) -> Self {
        Self {
            hub,
            local: HashMap::new(),
            dirty: HashSet::new(),
            last_seen: 0,
        }
    }

    /// Create two stores that sync with each other.
    pub fn pair() -> (Self, Self) {
        let hub = Arc::new(Mutex::new(Hub::default()));
        (
            Self::with_hub(hub.clone()),
            Self::with_hub(hub),
        )
    }

    /// Set a key. The change syncs on the next `synchronize`.
    pub fn set(&mut self, key: &str, value: &str) {
        self.local.insert(key.to_string(), value.to_string());
        self.dirty.insert(key.to_string());
    }

    /// Read a key from this store's local copy.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.local.get(key).map(String::as_str)
    }

    /// Remove a key. The removal syncs on the next
    /// `synchronize`.
    pub fn remove(&mut self, key: &str) {
        self.local.remove(key);
        self.dirty.insert(key.to_string());
    }

    /// All local pairs, sorted by key.
    pub fn dictionary_representation(&self) -> Vec<(String, String)> {
        let mut pairs: Vec<(String, String)> = self
            .local
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        pairs.sort();
        pairs
    }

    /// Push this store's changed keys to the hub and pull keys
    /// other stores pushed since the last sync.
    pub fn synchronize(&mut self) {
        let dirty: Vec<String> = self.dirty.drain().collect();
        let mut hub = self.hub.lock().unwrap();
        for key in dirty {
            let version = hub.clock + 1;
            hub.clock = version;
            if let Some(value) = self.local.get(&key).cloned() {
                hub.values.insert(key.clone(), (value, version));
                hub.removed.remove(&key);
            } else {
                hub.values.remove(&key);
                hub.removed.insert(key, version);
            }
        }
        let last_seen = self.last_seen;
        for (key, (value, version)) in hub.values.iter() {
            if *version > last_seen {
                self.local.insert(key.clone(), value.clone());
            }
        }
        for (key, version) in hub.removed.iter() {
            if *version > last_seen {
                self.local.remove(key);
            }
        }
        self.last_seen = hub.clock;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_pushes_and_pulls_between_stores() {
        let (mut a, mut b) = NSUbiquitousKeyValueStore::pair();
        a.set("theme", "dark");
        a.synchronize();
        assert_eq!(b.get("theme"), None);
        b.synchronize();
        assert_eq!(b.get("theme"), Some("dark"));
    }

    #[test]
    fn last_writer_wins() {
        let (mut a, mut b) = NSUbiquitousKeyValueStore::pair();
        a.set("count", "1");
        a.synchronize();
        b.synchronize();
        b.set("count", "2");
        b.synchronize();
        a.synchronize();
        assert_eq!(a.get("count"), Some("2"));
        assert_eq!(b.get("count"), Some("2"));
    }

    #[test]
    fn removal_syncs_to_the_other_store() {
        let (mut a, mut b) = NSUbiquitousKeyValueStore::pair();
        a.set("temp", "x");
        a.synchronize();
        b.synchronize();
        assert_eq!(b.get("temp"), Some("x"));
        a.remove("temp");
        a.synchronize();
        b.synchronize();
        assert_eq!(b.get("temp"), None);
    }

    #[test]
    fn unsynced_changes_stay_local() {
        let (mut a, mut b) = NSUbiquitousKeyValueStore::pair();
        a.set("draft", "hello");
        assert_eq!(a.get("draft"), Some("hello"));
        assert_eq!(b.get("draft"), None);
        b.synchronize();
        assert_eq!(b.get("draft"), None);
    }

    #[test]
    fn dictionary_representation_is_sorted() {
        let (mut a, _) = NSUbiquitousKeyValueStore::pair();
        a.set("b", "2");
        a.set("a", "1");
        assert_eq!(
            a.dictionary_representation(),
            vec![
                ("a".to_string(), "1".to_string()),
                ("b".to_string(), "2".to_string()),
            ]
        );
    }
}
