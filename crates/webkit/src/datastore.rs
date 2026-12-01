//! Website data: `WKWebsiteDataStore`.
//!
//! Milestone 35. The data store records what a web view stored
//! for each site: cookies, local storage, cache, and IndexedDB,
//! each as a data record with a display name, its types, a size,
//! and a modification time on the caller-controlled clock. Fetch
//! filters by type; removal drops records of given types,
//! optionally only those modified since a time; `remove_all`
//! clears the store. The persistent store keeps records until
//! removed; the non-persistent store is per-session, which the
//! caller models by dropping it.

/// Kinds of website data a record can hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WebsiteDataType {
    Cookies,
    LocalStorage,
    Cache,
    IndexedDB,
}

impl WebsiteDataType {
    pub fn all() -> Vec<WebsiteDataType> {
        vec![
            WebsiteDataType::Cookies,
            WebsiteDataType::LocalStorage,
            WebsiteDataType::Cache,
            WebsiteDataType::IndexedDB,
        ]
    }
}

/// One site's stored data: its display name, the data kinds it
/// holds, how many bytes, and when it was last modified
/// (seconds since 1970, caller-controlled clock).
#[derive(Debug, Clone, PartialEq)]
pub struct WebsiteDataRecord {
    pub display_name: String,
    pub data_types: Vec<WebsiteDataType>,
    pub size_bytes: u64,
    pub modified: f64,
}

impl WebsiteDataRecord {
    pub fn new(
        display_name: &str,
        data_types: Vec<WebsiteDataType>,
        size_bytes: u64,
        modified: f64,
    ) -> Self {
        Self {
            display_name: display_name.to_string(),
            data_types,
            size_bytes,
            modified,
        }
    }

    pub fn has_type(&self, data_type: WebsiteDataType) -> bool {
        self.data_types.contains(&data_type)
    }
}

use crate::cookies::WKHTTPCookieStore;

/// `WKWebsiteDataStore`: the records a web view's browsing
/// data. `persistent` marks the default store; a
/// non-persistent store is dropped with its session. Round 2
/// adds the store's cookie store, total size, and lookup by
/// display name.
pub struct WKWebsiteDataStore {
    persistent: bool,
    records: Vec<WebsiteDataRecord>,
    cookie_store: WKHTTPCookieStore,
}

impl WKWebsiteDataStore {
    /// The default persistent store.
    pub fn default_store() -> Self {
        Self {
            persistent: true,
            records: Vec::new(),
            cookie_store: WKHTTPCookieStore::new(),
        }
    }

    /// A non-persistent store: data lives only while the store
    /// does.
    pub fn non_persistent() -> Self {
        Self {
            persistent: false,
            records: Vec::new(),
            cookie_store: WKHTTPCookieStore::new(),
        }
    }

    pub fn is_persistent(&self) -> bool {
        self.persistent
    }

    /// The store's cookie store: the cookies the views using
    /// this store share.
    pub fn http_cookie_store(&self) -> &WKHTTPCookieStore {
        &self.cookie_store
    }

    pub fn http_cookie_store_mut(&mut self) -> &mut WKHTTPCookieStore {
        &mut self.cookie_store
    }

    /// Total bytes across all records.
    pub fn total_size_bytes(&self) -> u64 {
        self.records.iter().map(|r| r.size_bytes).sum()
    }

    /// The record for one display name, if any.
    pub fn record_for_display_name(&self, name: &str) -> Option<&WebsiteDataRecord> {
        self.records.iter().find(|r| r.display_name == name)
    }

    pub fn add_record(&mut self, record: WebsiteDataRecord) {
        if let Some(existing) = self
            .records
            .iter_mut()
            .find(|r| r.display_name == record.display_name)
        {
            *existing = record;
        } else {
            self.records.push(record);
        }
    }

    /// Records holding any of the given data types, in the
    /// order they were added.
    pub fn fetch_data_records(&self, types: &[WebsiteDataType]) -> Vec<&WebsiteDataRecord> {
        self.records
            .iter()
            .filter(|r| types.iter().any(|t| r.has_type(*t)))
            .collect()
    }

    pub fn record_count(&self) -> usize {
        self.records.len()
    }

    /// Remove data of the given types. When `since` is given,
    /// only records modified at or after that time are removed.
    /// Returns how many records were removed.
    pub fn remove_data(
        &mut self,
        types: &[WebsiteDataType],
        since: Option<f64>,
    ) -> usize {
        let before = self.records.len();
        self.records.retain(|r| {
            let type_matches = types.iter().any(|t| r.has_type(*t));
            let time_matches = match since {
                Some(t) => r.modified >= t,
                None => true,
            };
            !(type_matches && time_matches)
        });
        before - self.records.len()
    }

    /// Remove every record. Returns how many were removed.
    pub fn remove_all(&mut self) -> usize {
        let count = self.records.len();
        self.records.clear();
        count
    }
}

impl Default for WKWebsiteDataStore {
    fn default() -> Self {
        Self::default_store()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(name: &str, types: Vec<WebsiteDataType>, modified: f64) -> WebsiteDataRecord {
        WebsiteDataRecord::new(name, types, 1024, modified)
    }

    #[test]
    fn fetch_filters_by_type() {
        let mut store = WKWebsiteDataStore::default_store();
        assert!(store.is_persistent());
        store.add_record(record(
            "example.com",
            vec![WebsiteDataType::Cookies, WebsiteDataType::Cache],
            1000.0,
        ));
        store.add_record(record(
            "other.com",
            vec![WebsiteDataType::LocalStorage],
            2000.0,
        ));
        let cookies = store.fetch_data_records(&[WebsiteDataType::Cookies]);
        assert_eq!(cookies.len(), 1);
        assert_eq!(cookies[0].display_name, "example.com");
        let storage = store.fetch_data_records(&[WebsiteDataType::LocalStorage]);
        assert_eq!(storage.len(), 1);
        assert_eq!(storage[0].display_name, "other.com");
        let none = store.fetch_data_records(&[WebsiteDataType::IndexedDB]);
        assert_eq!(none.len(), 0);
    }

    #[test]
    fn remove_data_by_type_and_time() {
        let mut store = WKWebsiteDataStore::default_store();
        store.add_record(record("a.com", vec![WebsiteDataType::Cookies], 1000.0));
        store.add_record(record("b.com", vec![WebsiteDataType::Cookies], 3000.0));
        store.add_record(record("c.com", vec![WebsiteDataType::Cache], 3000.0));
        // Only cookies modified at or after 2000 go.
        assert_eq!(
            store.remove_data(&[WebsiteDataType::Cookies], Some(2000.0)),
            1
        );
        assert_eq!(store.record_count(), 2);
        // All remaining cookies go, regardless of time.
        assert_eq!(store.remove_data(&[WebsiteDataType::Cookies], None), 1);
        assert_eq!(store.record_count(), 1);
        assert_eq!(store.fetch_data_records(&[WebsiteDataType::Cache]).len(), 1);
    }

    #[test]
    fn remove_all_clears_the_store() {
        let mut store = WKWebsiteDataStore::non_persistent();
        assert!(!store.is_persistent());
        store.add_record(record("a.com", WebsiteDataType::all(), 1000.0));
        store.add_record(record("b.com", WebsiteDataType::all(), 2000.0));
        assert_eq!(store.remove_all(), 2);
        assert_eq!(store.record_count(), 0);
    }

    #[test]
    fn cookie_store_total_size_and_lookup() {
        let mut store = WKWebsiteDataStore::default_store();
        assert_eq!(store.http_cookie_store().count(), 0);
        assert_eq!(store.total_size_bytes(), 0);
        store.add_record(record("a.com", vec![WebsiteDataType::Cookies], 1000.0));
        store.add_record(record("b.com", vec![WebsiteDataType::Cache], 2000.0));
        assert_eq!(store.total_size_bytes(), 2048);
        assert_eq!(
            store.record_for_display_name("b.com").unwrap().size_bytes,
            1024
        );
        assert!(store.record_for_display_name("c.com").is_none());
        store
            .http_cookie_store_mut()
            .set_cookie(networking::HttpCookie::new("id", "42", "a.com"));
        assert_eq!(store.http_cookie_store().count(), 1);
    }

    #[test]
    fn adding_a_record_for_a_known_site_replaces_it() {
        let mut store = WKWebsiteDataStore::default_store();
        store.add_record(record("a.com", vec![WebsiteDataType::Cookies], 1000.0));
        store.add_record(record(
            "a.com",
            vec![WebsiteDataType::Cookies, WebsiteDataType::Cache],
            2000.0,
        ));
        assert_eq!(store.record_count(), 1);
        assert_eq!(
            store.fetch_data_records(&[WebsiteDataType::Cache]).len(),
            1
        );
    }
}
