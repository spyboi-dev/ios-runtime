//! WebKit round 3 (Milestone 69): a standalone navigation
//! history with snapshot restore, a page-load tracker over the
//! real `WKWebView`, a script-message router with named handlers,
//! a quota-enforcing wrapper over `WKWebsiteDataStore`, and a
//! concurrency-limited download queue over `WKDownload`.

use std::collections::HashMap;

use crate::datastore::{WebsiteDataRecord, WebsiteDataType, WKWebsiteDataStore};
use crate::download::{DownloadState, WKDownload};
use crate::{WKWebView, WKWebViewConfiguration, WebError};

// ---------------------------------------------------------------------
// Navigation round 3
// ---------------------------------------------------------------------

/// A back/forward history list. Visiting a new page truncates
/// any forward entries, the way a browser does.
#[derive(Debug, Default, Clone)]
pub struct NavigationHistory3 {
    entries: Vec<String>,
    index: Option<usize>,
}

impl NavigationHistory3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn visit(&mut self, url: &str) {
        if let Some(index) = self.index {
            self.entries.truncate(index + 1);
        }
        self.entries.push(url.to_string());
        self.index = Some(self.entries.len() - 1);
    }

    pub fn current(&self) -> Option<&str> {
        self.index.map(|index| self.entries[index].as_str())
    }

    pub fn current_index(&self) -> Option<usize> {
        self.index
    }

    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    pub fn can_go_back(&self) -> bool {
        matches!(self.index, Some(index) if index > 0)
    }

    pub fn can_go_forward(&self) -> bool {
        matches!(self.index, Some(index) if index + 1 < self.entries.len())
    }

    pub fn go_back(&mut self) -> Option<&str> {
        if self.can_go_back() {
            self.index = Some(self.index.unwrap() - 1);
        }
        self.current()
    }

    pub fn go_forward(&mut self) -> Option<&str> {
        if self.can_go_forward() {
            self.index = Some(self.index.unwrap() + 1);
        }
        self.current()
    }

    /// Jumps straight to an entry. Out-of-range indexes leave
    /// the history unchanged and return `None`.
    pub fn go_to(&mut self, index: usize) -> Option<&str> {
        if index >= self.entries.len() {
            return None;
        }
        self.index = Some(index);
        self.current()
    }

    /// Serializes the history as `index\nurl1\nurl2...` so it
    /// can be stored and restored across launches.
    pub fn snapshot(&self) -> String {
        let index = self.index.map(|i| i as i64).unwrap_or(-1);
        let mut out = index.to_string();
        for entry in &self.entries {
            out.push('\n');
            out.push_str(entry);
        }
        out
    }

    pub fn restore(snapshot: &str) -> Result<Self, WebError> {
        let mut lines = snapshot.lines();
        let first = lines
            .next()
            .ok_or_else(|| WebError::NavigationFailed("empty history snapshot".to_string()))?;
        let parsed: i64 = first
            .trim()
            .parse()
            .map_err(|_| WebError::NavigationFailed("bad history snapshot index".to_string()))?;
        let entries: Vec<String> = lines.map(|line| line.to_string()).collect();
        let index = if parsed < 0 {
            None
        } else {
            let index = parsed as usize;
            if index >= entries.len() {
                return Err(WebError::NavigationFailed(
                    "history snapshot index out of range".to_string(),
                ));
            }
            Some(index)
        };
        Ok(Self { entries, index })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedPage3 {
    pub url: String,
    pub title: String,
}

/// Loads pages into a real `WKWebView` and records each load's
/// URL and resulting title.
pub struct PageLoadTracker3 {
    webview: WKWebView,
    loaded: Vec<LoadedPage3>,
}

impl PageLoadTracker3 {
    pub fn new() -> Self {
        Self {
            webview: WKWebView::new(WKWebViewConfiguration::default()),
            loaded: Vec::new(),
        }
    }

    pub fn load_page(&mut self, url: &str, html: &str) -> &LoadedPage3 {
        self.webview.load_html_string(html, Some(url));
        self.loaded.push(LoadedPage3 {
            url: url.to_string(),
            title: self.webview.title().to_string(),
        });
        self.loaded.last().unwrap()
    }

    pub fn loaded(&self) -> &[LoadedPage3] {
        &self.loaded
    }

    pub fn load_count(&self) -> usize {
        self.loaded.len()
    }

    pub fn titles(&self) -> Vec<&str> {
        self.loaded.iter().map(|page| page.title.as_str()).collect()
    }

    pub fn current_url(&self) -> Option<&str> {
        self.webview.url()
    }

    pub fn can_go_back(&self) -> bool {
        self.webview.can_go_back()
    }
}

impl Default for PageLoadTracker3 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------
// Script messages round 3
// ---------------------------------------------------------------------

type MessageHandler3 = Box<dyn Fn(&str) -> String>;

/// Routes script messages to handlers by name. Each dispatch
/// returns the handler's reply string and is counted per name.
#[derive(Default)]
pub struct MessageRouter3 {
    handlers: HashMap<String, MessageHandler3>,
    counts: HashMap<String, usize>,
    replies: Vec<(String, String)>,
}

impl MessageRouter3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register<F: Fn(&str) -> String + 'static>(&mut self, name: &str, handler: F) {
        self.handlers.insert(name.to_string(), Box::new(handler));
    }

    pub fn unregister(&mut self, name: &str) -> bool {
        self.handlers.remove(name).is_some()
    }

    pub fn has_handler(&self, name: &str) -> bool {
        self.handlers.contains_key(name)
    }

    pub fn handler_count(&self) -> usize {
        self.handlers.len()
    }

    pub fn dispatch(&mut self, name: &str, body: &str) -> Result<String, WebError> {
        let handler = self.handlers.get(name).ok_or_else(|| {
            WebError::JavaScriptError(format!("no script message handler named {name}"))
        })?;
        let reply = handler(body);
        *self.counts.entry(name.to_string()).or_insert(0) += 1;
        self.replies.push((name.to_string(), reply.clone()));
        Ok(reply)
    }

    pub fn dispatch_count(&self, name: &str) -> usize {
        self.counts.get(name).copied().unwrap_or(0)
    }

    pub fn total_dispatches(&self) -> usize {
        self.counts.values().sum()
    }

    pub fn replies(&self) -> &[(String, String)] {
        &self.replies
    }
}

// ---------------------------------------------------------------------
// Data store round 3: quota enforcement
// ---------------------------------------------------------------------

/// Wraps a `WKWebsiteDataStore` with a byte quota. Adding a
/// record evicts the oldest records (insertion order) until the
/// store is back under quota.
pub struct DataQuota3 {
    store: WKWebsiteDataStore,
    quota_bytes: u64,
    insertion_order: Vec<String>,
    evicted: Vec<String>,
}

impl DataQuota3 {
    pub fn new(quota_bytes: u64) -> Self {
        Self {
            store: WKWebsiteDataStore::default_store(),
            quota_bytes,
            insertion_order: Vec::new(),
            evicted: Vec::new(),
        }
    }

    pub fn quota_bytes(&self) -> u64 {
        self.quota_bytes
    }

    pub fn total_size_bytes(&self) -> u64 {
        self.store.total_size_bytes()
    }

    pub fn record_count(&self) -> usize {
        self.store.record_count()
    }

    pub fn usage_fraction(&self) -> f64 {
        if self.quota_bytes == 0 {
            return 0.0;
        }
        self.total_size_bytes() as f64 / self.quota_bytes as f64
    }

    pub fn evicted(&self) -> &[String] {
        &self.evicted
    }

    /// Adds a record, then evicts oldest-first until the total
    /// fits the quota. A single record larger than the quota is
    /// kept (evicting everything else first) rather than dropped.
    pub fn add_record(&mut self, record: WebsiteDataRecord) {
        self.insertion_order.push(record.display_name.clone());
        self.store.add_record(record);
        while self.total_size_bytes() > self.quota_bytes && self.insertion_order.len() > 1 {
            let oldest = self.insertion_order.remove(0);
            self.evict(&oldest);
            self.evicted.push(oldest);
        }
    }

    fn evict(&mut self, display_name: &str) {
        let survivors: Vec<WebsiteDataRecord> = self
            .store
            .fetch_data_records(&WebsiteDataType::all())
            .into_iter()
            .filter(|record| record.display_name != display_name)
            .map(|record| {
                WebsiteDataRecord::new(
                    &record.display_name,
                    record.data_types.clone(),
                    record.size_bytes,
                    record.modified,
                )
            })
            .collect();
        self.store.remove_all();
        for record in survivors {
            self.store.add_record(record);
        }
    }

    /// Total bytes of records carrying the given data type. A
    /// record with several types counts toward each.
    pub fn bytes_for_type(&self, data_type: WebsiteDataType) -> u64 {
        self.store
            .fetch_data_records(&[data_type])
            .iter()
            .map(|record| record.size_bytes)
            .sum()
    }

    pub fn record_names(&self) -> Vec<&str> {
        self.insertion_order.iter().map(|name| name.as_str()).collect()
    }
}

// ---------------------------------------------------------------------
// Downloads round 3: concurrency-limited queue
// ---------------------------------------------------------------------

/// Runs downloads with a concurrency limit. Each `tick` advances
/// every active download by the same byte count; finished
/// downloads free their slot for the next queued one.
pub struct DownloadQueue3 {
    max_concurrent: usize,
    active: Vec<WKDownload>,
    queued: Vec<WKDownload>,
    finished: Vec<String>,
    cancelled: Vec<String>,
}

impl DownloadQueue3 {
    pub fn new(max_concurrent: usize) -> Self {
        Self {
            max_concurrent: max_concurrent.max(1),
            active: Vec::new(),
            queued: Vec::new(),
            finished: Vec::new(),
            cancelled: Vec::new(),
        }
    }

    pub fn enqueue(&mut self, url: &str, destination: &str, total_bytes: u64) {
        let download = WKDownload::new(url, destination, total_bytes);
        if self.active.len() < self.max_concurrent {
            self.active.push(download);
        } else {
            self.queued.push(download);
        }
    }

    pub fn active_count(&self) -> usize {
        self.active.len()
    }

    pub fn queued_count(&self) -> usize {
        self.queued.len()
    }

    pub fn finished(&self) -> &[String] {
        &self.finished
    }

    pub fn cancelled(&self) -> &[String] {
        &self.cancelled
    }

    /// Advances every active download by `bytes`. Paused
    /// downloads hold their slot but do not advance.
    pub fn tick(&mut self, bytes: u64) {
        for download in &mut self.active {
            if download.state() == DownloadState::Running {
                let _ = download.advance(bytes);
            }
        }
        let mut still_active = Vec::new();
        for download in self.active.drain(..) {
            if download.state() == DownloadState::Finished {
                self.finished.push(download.url.clone());
            } else {
                still_active.push(download);
            }
        }
        self.active = still_active;
        while self.active.len() < self.max_concurrent && !self.queued.is_empty() {
            self.active.push(self.queued.remove(0));
        }
    }

    pub fn pause(&mut self, url: &str) -> bool {
        match self.active.iter_mut().find(|d| d.url == url) {
            Some(download) => download.pause().is_ok(),
            None => false,
        }
    }

    pub fn resume(&mut self, url: &str) -> bool {
        match self.active.iter_mut().find(|d| d.url == url) {
            Some(download) => download.resume().is_ok(),
            None => false,
        }
    }

    /// Cancels a download wherever it sits. Cancelling an active
    /// download frees its slot on the next tick.
    pub fn cancel(&mut self, url: &str) -> bool {
        if let Some(index) = self.queued.iter().position(|d| d.url == url) {
            self.queued.remove(index);
            self.cancelled.push(url.to_string());
            return true;
        }
        if let Some(index) = self.active.iter().position(|d| d.url == url) {
            let mut download = self.active.remove(index);
            download.cancel();
            self.cancelled.push(url.to_string());
            while self.active.len() < self.max_concurrent && !self.queued.is_empty() {
                self.active.push(self.queued.remove(0));
            }
            return true;
        }
        false
    }

    pub fn is_idle(&self) -> bool {
        self.active.is_empty() && self.queued.is_empty()
    }

    /// Mean progress across active and finished downloads.
    pub fn overall_progress(&self) -> f64 {
        let total = self.active.len() + self.finished.len();
        if total == 0 {
            return 0.0;
        }
        let active_sum: f64 = self.active.iter().map(|d| d.progress()).sum();
        (active_sum + self.finished.len() as f64) / total as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_history_back_forward_and_truncate() {
        let mut history = NavigationHistory3::new();
        assert_eq!(history.current(), None);
        assert!(!history.can_go_back());
        history.visit("https://a.example");
        history.visit("https://b.example");
        history.visit("https://c.example");
        assert_eq!(history.current(), Some("https://c.example"));
        assert_eq!(history.go_back(), Some("https://b.example"));
        assert_eq!(history.go_back(), Some("https://a.example"));
        assert_eq!(history.go_back(), Some("https://a.example"));
        assert!(history.can_go_forward());
        history.visit("https://d.example");
        assert_eq!(history.entries(), ["https://a.example", "https://d.example"]);
        assert!(!history.can_go_forward());
        assert_eq!(history.go_to(0), Some("https://a.example"));
        assert_eq!(history.go_to(9), None);
        assert_eq!(history.current_index(), Some(0));
    }

    #[test]
    fn navigation_history_snapshot_round_trip() {
        let mut history = NavigationHistory3::new();
        history.visit("https://a.example");
        history.visit("https://b.example");
        history.go_back();
        let snapshot = history.snapshot();
        let restored = NavigationHistory3::restore(&snapshot).unwrap();
        assert_eq!(restored.entries(), history.entries());
        assert_eq!(restored.current(), Some("https://a.example"));
        assert!(restored.can_go_forward());
        assert!(NavigationHistory3::restore("").is_err());
        assert!(NavigationHistory3::restore("5\nhttps://a.example").is_err());
        let empty = NavigationHistory3::restore("-1").unwrap();
        assert_eq!(empty.current(), None);
    }

    #[test]
    fn page_load_tracker_records_titles() {
        let mut tracker = PageLoadTracker3::new();
        tracker.load_page(
            "https://example.com/one",
            "<html><head><title>One</title></head><body>1</body></html>",
        );
        tracker.load_page(
            "https://example.com/two",
            "<html><head><title>Two</title></head><body>2</body></html>",
        );
        assert_eq!(tracker.load_count(), 2);
        assert_eq!(tracker.titles(), vec!["One", "Two"]);
        assert_eq!(tracker.current_url(), Some("https://example.com/two"));
        assert!(tracker.can_go_back());
    }

    #[test]
    fn message_router_dispatch_and_counts() {
        let mut router = MessageRouter3::new();
        router.register("echo", |body| format!("echo:{body}"));
        router.register("upper", |body| body.to_uppercase());
        assert_eq!(router.handler_count(), 2);
        assert!(router.has_handler("echo"));
        assert_eq!(router.dispatch("echo", "hi").unwrap(), "echo:hi");
        assert_eq!(router.dispatch("upper", "hi").unwrap(), "HI");
        assert_eq!(router.dispatch("echo", "again").unwrap(), "echo:again");
        assert_eq!(router.dispatch_count("echo"), 2);
        assert_eq!(router.dispatch_count("upper"), 1);
        assert_eq!(router.total_dispatches(), 3);
        assert_eq!(router.replies().len(), 3);
        assert!(router.dispatch("missing", "x").is_err());
        assert!(router.unregister("upper"));
        assert!(!router.has_handler("upper"));
        assert!(!router.unregister("upper"));
    }

    #[test]
    fn data_quota_evicts_oldest() {
        let mut quota = DataQuota3::new(100);
        quota.add_record(WebsiteDataRecord::new(
            "a.example",
            vec![WebsiteDataType::Cookies],
            40,
            1.0,
        ));
        quota.add_record(WebsiteDataRecord::new(
            "b.example",
            vec![WebsiteDataType::Cache],
            40,
            2.0,
        ));
        assert_eq!(quota.total_size_bytes(), 80);
        assert!(quota.evicted().is_empty());
        quota.add_record(WebsiteDataRecord::new(
            "c.example",
            vec![WebsiteDataType::Cookies, WebsiteDataType::LocalStorage],
            40,
            3.0,
        ));
        assert_eq!(quota.evicted(), ["a.example"]);
        assert_eq!(quota.total_size_bytes(), 80);
        assert_eq!(quota.record_count(), 2);
        assert_eq!(quota.record_names(), vec!["b.example", "c.example"]);
        assert_eq!(quota.bytes_for_type(WebsiteDataType::Cookies), 40);
        assert_eq!(quota.bytes_for_type(WebsiteDataType::Cache), 40);
        assert!((quota.usage_fraction() - 0.8).abs() < 1e-9);
    }

    #[test]
    fn data_quota_keeps_oversized_single_record() {
        let mut quota = DataQuota3::new(10);
        quota.add_record(WebsiteDataRecord::new(
            "big.example",
            vec![WebsiteDataType::IndexedDB],
            500,
            1.0,
        ));
        assert_eq!(quota.record_count(), 1);
        assert_eq!(quota.total_size_bytes(), 500);
        assert!(quota.evicted().is_empty());
    }

    #[test]
    fn download_queue_concurrency_and_completion() {
        let mut queue = DownloadQueue3::new(2);
        queue.enqueue("https://example.com/1", "/tmp/1", 100);
        queue.enqueue("https://example.com/2", "/tmp/2", 100);
        queue.enqueue("https://example.com/3", "/tmp/3", 50);
        assert_eq!(queue.active_count(), 2);
        assert_eq!(queue.queued_count(), 1);
        queue.tick(50);
        assert_eq!(queue.active_count(), 2);
        assert!(queue.finished().is_empty());
        queue.tick(50);
        assert_eq!(queue.finished().len(), 2);
        assert_eq!(queue.active_count(), 1);
        assert_eq!(queue.queued_count(), 0);
        queue.tick(50);
        assert_eq!(queue.finished().len(), 3);
        assert!(queue.is_idle());
        assert_eq!(queue.overall_progress(), 1.0);
    }

    #[test]
    fn download_queue_pause_and_cancel() {
        let mut queue = DownloadQueue3::new(1);
        queue.enqueue("https://example.com/a", "/tmp/a", 100);
        queue.enqueue("https://example.com/b", "/tmp/b", 100);
        assert!(queue.pause("https://example.com/a"));
        queue.tick(100);
        assert!(queue.finished().is_empty());
        assert_eq!(queue.active_count(), 1);
        assert!(queue.cancel("https://example.com/b"));
        assert_eq!(queue.cancelled(), ["https://example.com/b"]);
        assert!(queue.resume("https://example.com/a"));
        queue.tick(100);
        assert_eq!(queue.finished(), ["https://example.com/a"]);
        assert!(queue.is_idle());
        assert!(!queue.cancel("https://example.com/nope"));
    }
}
