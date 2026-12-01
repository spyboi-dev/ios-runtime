//! WebKit round 7: message log and world-scoped scripts, scheme
//! response builder and cache, navigation tracker, cookie policy,
//! data-store audit, PDF outline, frame tree, rule sets, and a
//! download manager.
//!
//! Everything here builds on the types already in this crate: the
//! log records what `WKUserContentController` delivers, the cache
//! stores what `WKURLSchemeRegistry` serves, the tracker records
//! the `WKNavigation` ids `WKWebView` hands out, and the PDF
//! reader parses the bytes `WKPDFConfiguration` writes (page
//! objects are `/Type /Page ` with a trailing space, titles sit
//! in `(title) Tj` content streams).

use crate::content_rules::{ContentRuleAction, WKContentRuleList};
use crate::cookies::WKHTTPCookieStore;
use crate::datastore::{WebsiteDataType, WKWebsiteDataStore};
use crate::download::{DownloadError, DownloadState, WKDownload};
use crate::frames::WKFrameInfo;
use crate::messages::{WKScriptMessage, WKUserScript, UserScriptInjectionTime};
use crate::schemes::SchemeResponse;
use crate::WKUserContentController;
use networking::HttpCookie;
use std::collections::HashMap;

// ------------------------------------------------------------ messages

/// One delivered script message, with the caller-controlled time
/// it arrived and the world it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct LoggedMessage {
    pub name: String,
    pub body: String,
    pub world: String,
    pub at: u64,
}

/// `WKScriptMessageHandler` round 2: a log of every message a
/// handler saw, in arrival order, with per-name counts.
#[derive(Debug, Default)]
pub struct ScriptMessageLog {
    messages: Vec<LoggedMessage>,
}

impl ScriptMessageLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn log(&mut self, message: &WKScriptMessage, world: &str, at: u64) {
        self.messages.push(LoggedMessage {
            name: message.name.clone(),
            body: message.body.clone(),
            world: world.to_string(),
            at,
        });
    }

    pub fn messages(&self) -> &[LoggedMessage] {
        &self.messages
    }

    pub fn messages_for(&self, name: &str) -> Vec<&LoggedMessage> {
        self.messages.iter().filter(|m| m.name == name).collect()
    }

    pub fn count(&self) -> usize {
        self.messages.len()
    }

    pub fn count_for(&self, name: &str) -> usize {
        self.messages.iter().filter(|m| m.name == name).count()
    }
}

/// A user script scoped to one `WKContentWorld`: the script
/// itself plus the world it runs in.
#[derive(Debug, Clone)]
pub struct WorldScript {
    pub script: WKUserScript,
    pub world: String,
}

impl WorldScript {
    pub fn new(source: &str, injection_time: UserScriptInjectionTime, world: &str) -> Self {
        Self {
            script: WKUserScript::new(source, injection_time),
            world: world.to_string(),
        }
    }
}

/// World-scoped user scripts: each world keeps its own scripts,
/// so the page world and a named client world never share one.
#[derive(Debug, Default)]
pub struct UserContentWorlds {
    scripts: HashMap<String, Vec<WKUserScript>>,
}

impl UserContentWorlds {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_script(&mut self, script: WorldScript) {
        self.scripts
            .entry(script.world)
            .or_default()
            .push(script.script);
    }

    pub fn scripts_for_world(&self, world: &str) -> &[WKUserScript] {
        self.scripts.get(world).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn world_count(&self) -> usize {
        self.scripts.len()
    }

    pub fn script_count(&self) -> usize {
        self.scripts.values().map(Vec::len).sum()
    }

    /// Load the page-world scripts into a content controller.
    pub fn install_page_scripts(&self, controller: &mut WKUserContentController) {
        for script in self.scripts_for_world("page") {
            controller.add_user_script(WKUserScript::new(
                &script.source,
                script.injection_time,
            ));
        }
    }
}

// ------------------------------------------------------------ schemes

/// Build a scheme response piece by piece: status, headers,
/// then the body.
#[derive(Debug, Clone, Default)]
pub struct SchemeResponseBuilder {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl SchemeResponseBuilder {
    pub fn new(status: u16) -> Self {
        Self {
            status,
            ..Self::default()
        }
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    pub fn body(mut self, body: &[u8]) -> Self {
        self.body = body.to_vec();
        self
    }

    pub fn text(mut self, text: &str) -> Self {
        self.headers.push((
            "Content-Type".to_string(),
            "text/plain".to_string(),
        ));
        self.body = text.as_bytes().to_vec();
        self
    }

    pub fn build(self) -> SchemeResponse {
        SchemeResponse {
            status: self.status,
            headers: self.headers,
            body: self.body,
        }
    }
}

/// A cache over scheme responses, keyed by URL. Hits and misses
/// are counted; a miss stores the response the handler served.
#[derive(Debug, Default)]
pub struct SchemeResponseCache {
    entries: HashMap<String, SchemeResponse>,
    hits: u64,
    misses: u64,
}

impl SchemeResponseCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&mut self, url: &str) -> Option<&SchemeResponse> {
        if self.entries.contains_key(url) {
            self.hits += 1;
            self.entries.get(url)
        } else {
            self.misses += 1;
            None
        }
    }

    pub fn put(&mut self, url: &str, response: SchemeResponse) {
        self.entries.insert(url.to_string(), response);
    }

    pub fn hits(&self) -> u64 {
        self.hits
    }

    pub fn misses(&self) -> u64 {
        self.misses
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn invalidate(&mut self, url: &str) -> bool {
        self.entries.remove(url).is_some()
    }
}

// ------------------------------------------------------------ navigation

/// One recorded navigation: the id `WKWebView` assigned, the
/// URL, and the redirect chain that led to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedNavigation {
    pub id: u32,
    pub url: String,
    pub redirects: Vec<String>,
}

/// Navigation tracker: every navigation a view finished, with
/// its redirect chain, so a guest can ask where a load came from.
#[derive(Debug, Default)]
pub struct NavigationTracker {
    navigations: Vec<TrackedNavigation>,
}

impl NavigationTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, id: u32, url: &str, redirects: &[&str]) {
        self.navigations.push(TrackedNavigation {
            id,
            url: url.to_string(),
            redirects: redirects.iter().map(|s| s.to_string()).collect(),
        });
    }

    pub fn navigations(&self) -> &[TrackedNavigation] {
        &self.navigations
    }

    pub fn navigation_count(&self) -> usize {
        self.navigations.len()
    }

    pub fn redirects_for(&self, url: &str) -> Vec<&str> {
        self.navigations
            .iter()
            .find(|n| n.url == url)
            .map(|n| n.redirects.iter().map(String::as_str).collect())
            .unwrap_or_default()
    }

    pub fn redirect_count(&self, url: &str) -> usize {
        self.redirects_for(url).len()
    }

    pub fn last_url(&self) -> Option<&str> {
        self.navigations.last().map(|n| n.url.as_str())
    }
}

// ------------------------------------------------------------ cookies

/// What a cookie store does with a new cookie.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookiePolicy {
    AcceptAll,
    Never,
    OnlyFromMainDocument,
}

/// A cookie store with a policy: `Never` drops every cookie,
/// `OnlyFromMainDocument` drops third-party cookies (a cookie
/// whose domain is not a suffix of the main document host).
pub struct PolicyCookieStore {
    store: WKHTTPCookieStore,
    policy: CookiePolicy,
}

impl PolicyCookieStore {
    pub fn new(policy: CookiePolicy) -> Self {
        Self {
            store: WKHTTPCookieStore::new(),
            policy,
        }
    }

    pub fn policy(&self) -> CookiePolicy {
        self.policy
    }

    pub fn set_policy(&mut self, policy: CookiePolicy) {
        self.policy = policy;
    }

    /// Store a cookie under the policy. Returns false when the
    /// policy refused it.
    pub fn set_cookie(&mut self, cookie: HttpCookie, main_document_host: &str) -> bool {
        let allowed = match self.policy {
            CookiePolicy::AcceptAll => true,
            CookiePolicy::Never => false,
            CookiePolicy::OnlyFromMainDocument => {
                main_document_host.ends_with(&cookie.domain)
                    || cookie.domain.ends_with(main_document_host)
            }
        };
        if allowed {
            self.store.set_cookie(cookie);
        }
        allowed
    }

    pub fn cookies(&self) -> Vec<HttpCookie> {
        self.store.get_all_cookies()
    }

    pub fn count(&self) -> usize {
        self.store.count()
    }
}

// ------------------------------------------------------------ datastore

/// A point-in-time view of a data store: record counts by type
/// and total size, so a guest can tell what changed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DataStoreSnapshot {
    pub counts: HashMap<String, usize>,
    pub total_size_bytes: u64,
}

impl DataStoreSnapshot {
    pub fn take(store: &WKWebsiteDataStore) -> Self {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for t in WebsiteDataType::all() {
            let n = store.fetch_data_records(&[t]).len();
            if n > 0 {
                counts.insert(format!("{t:?}"), n);
            }
        }
        Self {
            counts,
            total_size_bytes: store.total_size_bytes(),
        }
    }

    pub fn count_for(&self, data_type: WebsiteDataType) -> usize {
        self.counts
            .get(&format!("{data_type:?}"))
            .copied()
            .unwrap_or(0)
    }

    pub fn total_records(&self) -> usize {
        self.counts.values().sum()
    }

    /// How many records of each type the other snapshot added
    /// or removed, as (type, delta).
    pub fn diff(&self, other: &DataStoreSnapshot) -> Vec<(String, i64)> {
        let mut keys: Vec<&String> = self.counts.keys().chain(other.counts.keys()).collect();
        keys.sort();
        keys.dedup();
        keys.iter()
            .map(|k| {
                let a = self.counts.get(*k).copied().unwrap_or(0) as i64;
                let b = other.counts.get(*k).copied().unwrap_or(0) as i64;
                ((*k).clone(), b - a)
            })
            .filter(|(_, d)| *d != 0)
            .collect()
    }
}

// ------------------------------------------------------------ pdf

/// Read back a PDF `WKPDFConfiguration` wrote: page count from
/// the `/Type /Page ` objects and titles from the `(title) Tj`
/// content streams.
pub struct PdfReader;

impl PdfReader {
    pub fn page_count(bytes: &[u8]) -> usize {
        let text = String::from_utf8_lossy(bytes);
        text.matches("/Type /Page ").count()
    }

    pub fn titles(bytes: &[u8]) -> Vec<String> {
        let text = String::from_utf8_lossy(bytes);
        let mut titles = Vec::new();
        let mut rest: &str = &text;
        while let Some(open) = rest.find('(') {
            let after = &rest[open + 1..];
            match after.find(") Tj") {
                Some(close) => {
                    titles.push(after[..close].to_string());
                    rest = &after[close + 4..];
                }
                None => break,
            }
        }
        titles
    }

    pub fn is_pdf(bytes: &[u8]) -> bool {
        bytes.starts_with(b"%PDF-")
    }
}

// ------------------------------------------------------------ frames

/// The frame tree of one page: the main frame plus its
/// subframes, nested by parent URL.
#[derive(Debug, Default)]
pub struct FrameTree {
    main: Option<WKFrameInfo>,
    subframes: Vec<WKFrameInfo>,
}

impl FrameTree {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_main(&mut self, url: &str) {
        self.main = Some(WKFrameInfo::main_frame(url));
    }

    pub fn add_subframe(&mut self, url: &str, parent_url: &str) {
        self.subframes.push(WKFrameInfo::subframe(url, parent_url));
    }

    pub fn main_frame(&self) -> Option<&WKFrameInfo> {
        self.main.as_ref()
    }

    pub fn frame_count(&self) -> usize {
        self.subframes.len() + usize::from(self.main.is_some())
    }

    pub fn find_frame(&self, url: &str) -> Option<&WKFrameInfo> {
        if let Some(main) = &self.main {
            if main.url == url {
                return Some(main);
            }
        }
        self.subframes.iter().find(|f| f.url == url)
    }

    pub fn subframes_of(&self, parent_url: &str) -> Vec<&WKFrameInfo> {
        self.subframes
            .iter()
            .filter(|f| f.request_url == parent_url)
            .collect()
    }
}

// ------------------------------------------------------------ content rules

/// Several rule lists in priority order: the first list with a
/// matching rule decides, so a user list can override the
/// built-in one.
#[derive(Debug, Default)]
pub struct RuleSet {
    lists: Vec<WKContentRuleList>,
}

impl RuleSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_list(&mut self, list: WKContentRuleList) {
        self.lists.push(list);
    }

    pub fn list_count(&self) -> usize {
        self.lists.len()
    }

    pub fn evaluate(&self, url: &str, resource_type: &str) -> ContentRuleAction {
        for list in &self.lists {
            let action = list.evaluate(url, resource_type);
            if action != ContentRuleAction::Allow {
                return action;
            }
        }
        ContentRuleAction::Allow
    }

    pub fn blocks(&self, url: &str, resource_type: &str) -> bool {
        self.evaluate(url, resource_type) == ContentRuleAction::Block
    }
}

// ------------------------------------------------------------ download

/// Several downloads at once: total progress weighted by size,
/// per-download state, and a cancel-all.
#[derive(Debug, Default)]
pub struct DownloadManager {
    downloads: Vec<WKDownload>,
}

impl DownloadManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, download: WKDownload) {
        self.downloads.push(download);
    }

    pub fn downloads(&self) -> &[WKDownload] {
        &self.downloads
    }

    pub fn count(&self) -> usize {
        self.downloads.len()
    }

    pub fn completed_count(&self) -> usize {
        self.downloads
            .iter()
            .filter(|d| d.state() == DownloadState::Finished)
            .count()
    }

    /// Overall progress: downloaded bytes over total bytes
    /// across every download. Empty manager reports 1.0.
    pub fn total_progress(&self) -> f64 {
        let total: u64 = self.downloads.iter().map(|d| d.total_bytes).sum();
        if total == 0 {
            return 1.0;
        }
        let done: u64 = self.downloads.iter().map(|d| d.downloaded_bytes()).sum();
        done as f64 / total as f64
    }

    pub fn advance(&mut self, index: usize, bytes: u64) -> Result<(), DownloadError> {
        self.downloads
            .get_mut(index)
            .ok_or(DownloadError::NotRunning)?
            .advance(bytes)
    }

    pub fn cancel_all(&mut self) {
        for d in &mut self.downloads {
            d.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content_rules::{ContentRule, ContentRuleAction};
    use crate::datastore::WebsiteDataRecord;
    use crate::pdf::WKPDFConfiguration;
    use crate::PdfRect;

    fn cookie(name: &str, domain: &str) -> HttpCookie {
        HttpCookie {
            name: name.to_string(),
            value: "v".to_string(),
            domain: domain.to_string(),
            path: "/".to_string(),
            expires: None,
            secure: false,
            http_only: false,
        }
    }

    #[test]
    fn message_log_records_and_filters_by_name() {
        let mut log = ScriptMessageLog::new();
        log.log(
            &WKScriptMessage {
                name: "bridge".to_string(),
                body: "21".to_string(),
            },
            "page",
            100,
        );
        log.log(
            &WKScriptMessage {
                name: "other".to_string(),
                body: "x".to_string(),
            },
            "page",
            101,
        );
        log.log(
            &WKScriptMessage {
                name: "bridge".to_string(),
                body: "42".to_string(),
            },
            "client",
            102,
        );
        assert_eq!(log.count(), 3);
        assert_eq!(log.count_for("bridge"), 2);
        assert_eq!(log.messages_for("bridge")[1].body, "42");
        assert_eq!(log.messages_for("bridge")[1].world, "client");
        assert_eq!(log.messages()[0].at, 100);
    }

    #[test]
    fn world_scripts_stay_separate_and_install_page_world() {
        let mut worlds = UserContentWorlds::new();
        worlds.add_script(WorldScript::new(
            "page()",
            UserScriptInjectionTime::AtDocumentStart,
            "page",
        ));
        worlds.add_script(WorldScript::new(
            "client()",
            UserScriptInjectionTime::AtDocumentEnd,
            "client",
        ));
        assert_eq!(worlds.world_count(), 2);
        assert_eq!(worlds.script_count(), 2);
        assert_eq!(worlds.scripts_for_world("page").len(), 1);
        assert_eq!(worlds.scripts_for_world("client").len(), 1);
        let mut controller = WKUserContentController::new();
        worlds.install_page_scripts(&mut controller);
        assert_eq!(controller.user_script_count(), 1);
    }

    #[test]
    fn scheme_response_builder_and_cache_hit_miss() {
        let response = SchemeResponseBuilder::new(200)
            .header("X-Test", "yes")
            .text("hello")
            .build();
        assert_eq!(response.status, 200);
        assert_eq!(response.body_string(), "hello");
        assert!(response
            .headers
            .iter()
            .any(|(k, v)| k == "Content-Type" && v == "text/plain"));

        let mut cache = SchemeResponseCache::new();
        assert!(cache.get("app://home").is_none());
        assert_eq!(cache.misses(), 1);
        cache.put("app://home", response);
        assert!(cache.get("app://home").is_some());
        assert_eq!(cache.hits(), 1);
        assert_eq!(cache.len(), 1);
        assert!(cache.invalidate("app://home"));
        assert!(cache.is_empty());
    }

    #[test]
    fn navigation_tracker_records_redirect_chains() {
        let mut tracker = NavigationTracker::new();
        tracker.record(1, "https://example.com/a", &[]);
        tracker.record(
            2,
            "https://example.com/b",
            &["https://short.example/x", "https://example.com/a"],
        );
        assert_eq!(tracker.navigation_count(), 2);
        assert_eq!(tracker.redirect_count("https://example.com/b"), 2);
        assert_eq!(tracker.redirects_for("https://example.com/b")[0], "https://short.example/x");
        assert_eq!(tracker.last_url(), Some("https://example.com/b"));
        assert!(tracker.redirects_for("https://example.com/a").is_empty());
    }

    #[test]
    fn cookie_policy_blocks_third_party_and_never() {
        let mut never = PolicyCookieStore::new(CookiePolicy::Never);
        assert!(!never.set_cookie(cookie("a", "example.com"), "example.com"));
        assert_eq!(never.count(), 0);

        let mut main_only = PolicyCookieStore::new(CookiePolicy::OnlyFromMainDocument);
        assert!(main_only.set_cookie(cookie("a", "example.com"), "example.com"));
        assert!(!main_only.set_cookie(cookie("b", "tracker.example"), "example.com"));
        assert_eq!(main_only.count(), 1);
        assert_eq!(main_only.cookies()[0].name, "a");
    }

    #[test]
    fn datastore_snapshot_diff_counts_changes() {
        let mut store = WKWebsiteDataStore::default_store();
        let before = DataStoreSnapshot::take(&store);
        assert_eq!(before.total_records(), 0);
        store.add_record(WebsiteDataRecord::new(
            "example.com",
            vec![WebsiteDataType::Cookies],
            100,
            1_700_000_000.0,
        ));
        store.add_record(WebsiteDataRecord::new(
            "other.example",
            vec![WebsiteDataType::Cache],
            200,
            1_700_000_000.0,
        ));
        let after = DataStoreSnapshot::take(&store);
        assert_eq!(after.total_records(), 2);
        assert_eq!(after.total_size_bytes, 300);
        assert_eq!(after.count_for(WebsiteDataType::Cookies), 1);
        let diff = before.diff(&after);
        assert_eq!(diff.len(), 2);
        assert!(diff.iter().all(|(_, d)| *d == 1));
    }

    #[test]
    fn pdf_reader_reads_back_pages_and_titles() {
        let config = WKPDFConfiguration::new(PdfRect::letter());
        let bytes = config.create_pdf_with_titles(&["One", "Two", "Three"]);
        assert!(PdfReader::is_pdf(&bytes));
        assert_eq!(PdfReader::page_count(&bytes), 3);
        assert_eq!(PdfReader::titles(&bytes), vec!["One", "Two", "Three"]);
        let empty = config.create_pdf("", 0);
        assert_eq!(PdfReader::page_count(&empty), 0);
        assert!(PdfReader::titles(&empty).is_empty());
    }

    #[test]
    fn frame_tree_finds_frames_and_children() {
        let mut tree = FrameTree::new();
        tree.set_main("https://example.com/");
        tree.add_subframe("https://example.com/frame1", "https://example.com/");
        tree.add_subframe("https://ads.example/x", "https://example.com/");
        tree.add_subframe("https://example.com/frame1/nested", "https://example.com/frame1");
        assert_eq!(tree.frame_count(), 4);
        assert!(tree.find_frame("https://ads.example/x").is_some());
        assert!(tree.find_frame("https://missing.example/").is_none());
        assert_eq!(tree.subframes_of("https://example.com/").len(), 2);
        assert_eq!(tree.subframes_of("https://example.com/frame1").len(), 1);
        assert!(tree.main_frame().unwrap().is_main_frame());
    }

    #[test]
    fn rule_set_first_list_wins() {
        let user = WKContentRuleList::new(
            "user",
            vec![ContentRule::new("*ads*", ContentRuleAction::Block)],
        )
        .unwrap();
        let builtin = WKContentRuleList::new(
            "builtin",
            vec![ContentRule::new("*", ContentRuleAction::BlockCookies)],
        )
        .unwrap();
        let mut set = RuleSet::new();
        set.add_list(user);
        set.add_list(builtin);
        assert_eq!(set.list_count(), 2);
        assert!(set.blocks("https://ads.example/x", "script"));
        assert_eq!(
            set.evaluate("https://example.com/", "script"),
            ContentRuleAction::BlockCookies
        );
        assert_eq!(
            set.evaluate("https://example.com/", "image"),
            ContentRuleAction::BlockCookies
        );
    }

    #[test]
    fn download_manager_weights_progress_and_cancels() {
        let mut manager = DownloadManager::new();
        assert_eq!(manager.total_progress(), 1.0);
        let mut first = WKDownload::new("https://example.com/a", "/tmp/a", 100);
        first.advance(50).unwrap();
        let mut second = WKDownload::new("https://example.com/b", "/tmp/b", 300);
        second.advance(300).unwrap();
        assert_eq!(second.state(), DownloadState::Finished);
        manager.add(first);
        manager.add(second);
        assert_eq!(manager.count(), 2);
        assert_eq!(manager.completed_count(), 1);
        assert!((manager.total_progress() - 0.875).abs() < 1e-9);
        manager.advance(0, 50).unwrap();
        assert_eq!(manager.completed_count(), 2);
        assert_eq!(manager.total_progress(), 1.0);
        // A third download is still running: cancel_all cancels
        // it and leaves the finished ones finished.
        manager.add(WKDownload::new("https://example.com/c", "/tmp/c", 50));
        manager.cancel_all();
        assert_eq!(manager.downloads()[2].state(), DownloadState::Cancelled);
        assert_eq!(manager.completed_count(), 2);
        assert_eq!(manager.downloads()[0].state(), DownloadState::Finished);
    }
}
