//! WKWebView-compatible web view.
//!
//! `WKWebView` loads pages through a `UrlSession` (mock in tests,
//! real HTTP or TLS in production), keeps back/forward history,
//! and records the `WKNavigationDelegate` callbacks it fires in
//! `events`. JavaScript runs in a Boa-backed `JSContext`:
//! `evaluate_javascript` returns the converted `JSValue`, and a
//! script error is `WebError::JavaScriptError`. There is no
//! rendering here; the view holds the loaded HTML and its title,
//! and drawing happens through CoreGraphics.

pub mod content_rules;
pub mod cookies;
pub mod datastore;
pub mod download;
pub mod frames;
pub mod messages;
pub mod pdf;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod round5;
pub mod round6;
pub mod round7;
pub mod round8;
pub mod round9;
pub mod round10;
pub mod round11;
pub mod round12;
pub mod round13;
pub mod round14;
pub mod round15;
pub mod round16;
pub mod schemes;

use javascriptcore::{JSError, JSValue, JsMessageQueue};
use messages::{ScriptMessageHandler, UserScriptInjectionTime};
use networking::{HttpCookie, HttpCookieStorage, Url, UrlRequest, UrlResponse, UrlSession};
use schemes::SchemeHandler;
use std::fmt;

pub use content_rules::{
    ContentRule, ContentRuleAction, ContentRuleError, WKContentRuleList, WKContentRuleListStore,
};
pub use cookies::{CookieStoreEvent, WKHTTPCookieStore};
pub use datastore::{WebsiteDataRecord, WebsiteDataType, WKWebsiteDataStore};
pub use download::{DownloadError, DownloadState, WKDownload};
pub use frames::{WKContentWorld, WKFrameInfo, WKProcessPool};
pub use javascriptcore::JSValue as JavaScriptValue;
pub use messages::{
    WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKUserScript,
};
pub use pdf::{PdfRect, PrintJob, WKPDFConfiguration};
pub use round2::{
    CookiePolicy, DataStoreSnapshot, DownloadManager, FrameTree, LoggedMessage,
    NavigationTracker, PdfReader, PolicyCookieStore, RuleSet, SchemeResponseBuilder,
    SchemeResponseCache, ScriptMessageLog, TrackedNavigation, UserContentWorlds, WorldScript,
};
pub use round4::{
    CompiledRuleList4, Delivery4, LoadType4, NavEvent4, NavState4, NavigationMachine4,
    PageSnapshot4, Reply4, ReplyRouter4, Rule4, RuleAction4, SnapshotHistory4,
};
pub use schemes::{
    RecordingSchemeHandler, SchemeResponse, SchemeTaskState, WKURLSchemeHandler,
    WKURLSchemeRegistry, WKURLSchemeTask,
};

/// `WKNavigationDelegate`: callbacks for the navigation stages.
/// The answer to a navigation policy decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavigationPolicy {
    Allow,
    Cancel,
}

/// The view also records the same stages in `events`; the delegate
/// is the hook guest code would implement. Round 2 adds the
/// policy decision and the redirect callback as default methods,
/// so existing delegates keep working: `load_request` and
/// `load_url_scheme` ask the delegate before loading, and a
/// Cancel fails the navigation with `NavigationFailed`.
pub trait WKNavigationDelegate {
    fn did_start_provisional_navigation(&mut self, url: &str);
    fn did_commit_navigation(&mut self, url: &str);
    fn did_finish_navigation(&mut self, url: &str);
    fn did_fail_navigation(&mut self, url: &str, error: &WebError);

    fn decide_policy_for_navigation_action(&mut self, _url: &str) -> NavigationPolicy {
        NavigationPolicy::Allow
    }

    fn did_receive_server_redirect(&mut self, _url: &str) {}
}

/// A `WKNavigationDelegate` that records every callback and
/// every policy decision, answering with a policy the test sets.
/// Tests use it to prove the view asked before loading.
#[derive(Debug, Default)]
pub struct RecordingNavigationDelegate {
    pub events: Vec<String>,
    pub decisions: Vec<(String, NavigationPolicy)>,
    pub policy: NavigationPolicy,
}

impl Default for NavigationPolicy {
    fn default() -> Self {
        Self::Allow
    }
}

impl RecordingNavigationDelegate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_policy(&mut self, policy: NavigationPolicy) {
        self.policy = policy;
    }
}

impl WKNavigationDelegate for RecordingNavigationDelegate {
    fn did_start_provisional_navigation(&mut self, url: &str) {
        self.events.push(format!("start:{url}"));
    }

    fn did_commit_navigation(&mut self, url: &str) {
        self.events.push(format!("commit:{url}"));
    }

    fn did_finish_navigation(&mut self, url: &str) {
        self.events.push(format!("finish:{url}"));
    }

    fn did_fail_navigation(&mut self, url: &str, _error: &WebError) {
        self.events.push(format!("fail:{url}"));
    }

    fn decide_policy_for_navigation_action(&mut self, url: &str) -> NavigationPolicy {
        self.decisions.push((url.to_string(), self.policy));
        self.policy
    }

    fn did_receive_server_redirect(&mut self, url: &str) {
        self.events.push(format!("redirect:{url}"));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebError {
    InvalidUrl(String),
    LoadFailed(networking::NetworkError),
    JavaScriptNotSupported,
    JavaScriptError(String),
    NavigationFailed(String),
}

impl fmt::Display for WebError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(u) => write!(f, "invalid URL: {u}"),
            Self::LoadFailed(e) => write!(f, "page load failed: {e}"),
            Self::JavaScriptNotSupported => {
                write!(f, "JavaScript is disabled in this web view configuration")
            }
            Self::JavaScriptError(m) => write!(f, "JavaScript error: {m}"),
            Self::NavigationFailed(m) => write!(f, "navigation failed: {m}"),
        }
    }
}

impl std::error::Error for WebError {}

impl From<networking::NetworkError> for WebError {
    fn from(e: networking::NetworkError) -> Self {
        WebError::LoadFailed(e)
    }
}

impl From<JSError> for WebError {
    fn from(e: JSError) -> Self {
        WebError::JavaScriptError(e.message)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavigationState {
    Committed,
    Finished,
    Failed,
}

#[derive(Debug, Clone)]
pub struct WKNavigation {
    pub id: u32,
    pub url: String,
    pub state: NavigationState,
}

/// `WKPreferences`: the JavaScript and window preferences of a
/// web view configuration.
#[derive(Debug, Clone)]
pub struct WKPreferences {
    pub java_script_enabled: bool,
    pub java_script_can_open_windows_automatically: bool,
}

impl Default for WKPreferences {
    fn default() -> Self {
        Self {
            java_script_enabled: true,
            java_script_can_open_windows_automatically: false,
        }
    }
}

/// `WKWebViewConfiguration`: process pool, preferences, and
/// playback flags for a web view. Views that share a
/// `process_pool_id` share a process pool; each id is just a
/// label here, since there is no real web process.
#[derive(Debug, Clone)]
pub struct WKWebViewConfiguration {
    pub java_script_enabled: bool,
    pub allows_inline_media_playback: bool,
    /// Process pool identifier. 0 is the default pool.
    pub process_pool_id: u64,
    pub preferences: WKPreferences,
}

impl Default for WKWebViewConfiguration {
    fn default() -> Self {
        Self {
            java_script_enabled: true,
            allows_inline_media_playback: false,
            process_pool_id: 0,
            preferences: WKPreferences::default(),
        }
    }
}

/// `WKUIDelegate`: the JavaScript dialogs a page can raise.
/// The view records the same calls in `ui_events`; the delegate
/// is the hook guest code would implement. Confirm returns
/// whether the user accepted; prompt returns the typed text.
pub trait WKUIDelegate {
    fn run_java_script_alert_panel(&mut self, message: &str);
    fn run_java_script_confirm_panel(&mut self, message: &str) -> bool;
    fn run_java_script_text_input_panel(&mut self, prompt: &str, default_text: &str) -> String;
}

/// A `WKUIDelegate` that records every dialog and answers with
/// canned values: confirm accepts, prompt returns the default
/// text. Tests use it to prove the view called the delegate.
#[derive(Debug, Default)]
pub struct RecordingUIDelegate {
    pub alerts: Vec<String>,
    pub confirms: Vec<String>,
    pub prompts: Vec<(String, String)>,
}

impl WKUIDelegate for RecordingUIDelegate {
    fn run_java_script_alert_panel(&mut self, message: &str) {
        self.alerts.push(message.to_string());
    }

    fn run_java_script_confirm_panel(&mut self, message: &str) -> bool {
        self.confirms.push(message.to_string());
        true
    }

    fn run_java_script_text_input_panel(&mut self, prompt: &str, default_text: &str) -> String {
        self.prompts
            .push((prompt.to_string(), default_text.to_string()));
        default_text.to_string()
    }
}

#[derive(Debug, Clone)]
struct HistoryEntry {
    url: String,
    html: String,
    title: String,
}

/// Extract the text inside the first `<title>...</title>` in
/// `html`, case-insensitive on the tag. Returns "" when there is
/// no title element.
pub fn extract_title(html: &str) -> String {
    let lower = html.to_lowercase();
    let start = match lower.find("<title>") {
        Some(i) => i + "<title>".len(),
        None => return String::new(),
    };
    let end = match lower[start..].find("</title>") {
        Some(i) => start + i,
        None => return String::new(),
    };
    html[start..end].trim().to_string()
}

/// A web view: loaded HTML, title, history, and the delegate
/// callbacks it fired, in order. The JavaScript context lives as
/// long as the view, so scripts share globals across calls.
/// User scripts, scheme handlers, the navigation delegate, and the
/// cookie jar live on the view too.
pub struct WKWebView {
    pub configuration: WKWebViewConfiguration,
    url: Option<String>,
    html: String,
    title: String,
    loading: bool,
    estimated_progress: f64,
    back_stack: Vec<HistoryEntry>,
    forward_stack: Vec<HistoryEntry>,
    last_request: Option<UrlRequest>,
    /// `WKNavigationDelegate` callbacks, in the order they fired.
    pub events: Vec<String>,
    next_navigation: u32,
    js_context: javascriptcore::JSContext,
    content_controller: WKUserContentController,
    scheme_registry: WKURLSchemeRegistry,
    navigation_delegate: Option<Box<dyn WKNavigationDelegate>>,
    ui_delegate: Option<Box<dyn WKUIDelegate>>,
    /// UI dialog calls, in order: `alert:<message>`,
    /// `confirm:<message>`, `prompt:<prompt>=<default>`.
    pub ui_events: Vec<String>,
    cookie_jar: HttpCookieStorage,
    message_queue: JsMessageQueue,
    /// (handler name, reply) for every script message delivered,
    /// in delivery order.
    message_replies: Vec<(String, String)>,
    custom_user_agent: Option<String>,
    allows_back_forward_navigation_gestures: bool,
}

impl fmt::Debug for WKWebView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WKWebView")
            .field("url", &self.url)
            .field("title", &self.title)
            .field("loading", &self.loading)
            .field("estimated_progress", &self.estimated_progress)
            .field("events", &self.events)
            .field("content_controller", &self.content_controller)
            .field("scheme_registry", &self.scheme_registry)
            .finish_non_exhaustive()
    }
}

impl WKWebView {
    pub fn new(configuration: WKWebViewConfiguration) -> Self {
        let message_queue = JsMessageQueue::new();
        let mut js_context = javascriptcore::JSContext::new();
        // Boa has no browser globals: point `window` at the global
        // object so page code can use `window.webkit...`.
        let _ = js_context.evaluate_script("globalThis.window = globalThis;");
        // The bridge page code calls: `__wk_post_message(name, body)`.
        // Registration cannot fail on a fresh context; ignore the
        // result rather than making construction fallible.
        let _ = js_context.register_message_sink("__wk_post_message", &message_queue);
        Self {
            configuration,
            url: None,
            html: String::new(),
            title: String::new(),
            loading: false,
            estimated_progress: 0.0,
            back_stack: Vec::new(),
            forward_stack: Vec::new(),
            last_request: None,
            events: Vec::new(),
            next_navigation: 1,
            js_context,
            content_controller: WKUserContentController::new(),
            scheme_registry: WKURLSchemeRegistry::new(),
            navigation_delegate: None,
            ui_delegate: None,
            ui_events: Vec::new(),
            cookie_jar: HttpCookieStorage::new(),
            message_queue,
            message_replies: Vec::new(),
            custom_user_agent: None,
            allows_back_forward_navigation_gestures: false,
        }
    }

    pub fn content_controller(&self) -> &WKUserContentController {
        &self.content_controller
    }

    pub fn content_controller_mut(&mut self) -> &mut WKUserContentController {
        &mut self.content_controller
    }

    pub fn scheme_registry(&self) -> &WKURLSchemeRegistry {
        &self.scheme_registry
    }

    /// Register a custom scheme handler. `load_request` consults
    /// the registry first, so a handler can also intercept http(s).
    pub fn register_url_scheme_handler(&mut self, scheme: &str, handler: SchemeHandler) {
        self.scheme_registry.register(scheme, handler);
    }

    pub fn set_navigation_delegate(&mut self, delegate: Box<dyn WKNavigationDelegate>) {
        self.navigation_delegate = Some(delegate);
    }

    pub fn set_ui_delegate(&mut self, delegate: Box<dyn WKUIDelegate>) {
        self.ui_delegate = Some(delegate);
    }

    /// Raise a JavaScript alert through the UI delegate and
    /// record it. With no delegate, the call is only recorded.
    pub fn run_alert(&mut self, message: &str) {
        self.ui_events.push(format!("alert:{message}"));
        if let Some(delegate) = self.ui_delegate.as_mut() {
            delegate.run_java_script_alert_panel(message);
        }
    }

    /// Raise a JavaScript confirm through the UI delegate and
    /// record it. Returns the delegate's answer, true when no
    /// delegate is set.
    pub fn run_confirm(&mut self, message: &str) -> bool {
        self.ui_events.push(format!("confirm:{message}"));
        match self.ui_delegate.as_mut() {
            Some(delegate) => delegate.run_java_script_confirm_panel(message),
            None => true,
        }
    }

    /// Raise a JavaScript prompt through the UI delegate and
    /// record it. Returns the delegate's answer, the default
    /// text when no delegate is set.
    pub fn run_prompt(&mut self, prompt: &str, default_text: &str) -> String {
        self.ui_events
            .push(format!("prompt:{prompt}={default_text}"));
        match self.ui_delegate.as_mut() {
            Some(delegate) => delegate.run_java_script_text_input_panel(prompt, default_text),
            None => default_text.to_string(),
        }
    }

    pub fn cookie_storage(&self) -> &HttpCookieStorage {
        &self.cookie_jar
    }

    pub fn set_cookie(&mut self, cookie: HttpCookie) {
        self.cookie_jar.set_cookie(cookie);
    }

    /// Replies recorded for delivered script messages, in order.
    pub fn script_message_replies(&self) -> &[(String, String)] {
        &self.message_replies
    }

    /// Register a script message handler and wire
    /// `window.webkit.messageHandlers.<name>.postMessage` in the JS
    /// context. Names that are not valid JS identifiers are
    /// registered but not wired; their messages can only arrive
    /// through the queue.
    pub fn add_script_message_handler(&mut self, name: &str, handler: ScriptMessageHandler) {
        self.content_controller
            .add_script_message_handler(name, handler);
        if is_js_identifier(name) {
            let wiring = format!(
                "window.webkit = window.webkit || {{}}; window.webkit.messageHandlers = window.webkit.messageHandlers || {{}}; window.webkit.messageHandlers.{name} = {{ postMessage: function(body) {{ return __wk_post_message(\"{name}\", body); }} }};"
            );
            let _ = self.js_context.evaluate_script(&wiring);
        }
    }

    /// Deliver every message JS posted since the last drain to its
    /// handler, recording replies. Returns the (message, reply)
    /// pairs in delivery order.
    pub fn drain_script_messages(&mut self) -> Vec<(WKScriptMessage, Option<String>)> {
        let queued = self.message_queue.drain();
        let mut out = Vec::with_capacity(queued.len());
        for (name, body) in queued {
            let message = WKScriptMessage { name, body };
            let reply = self.content_controller.deliver(&message);
            if let Some(r) = &reply {
                self.message_replies
                    .push((message.name.clone(), r.clone()));
            }
            out.push((message, reply));
        }
        out
    }

    fn run_user_scripts(&mut self, time: UserScriptInjectionTime) {
        let sources: Vec<String> = self
            .content_controller
            .scripts_at(time)
            .iter()
            .map(|s| s.source.clone())
            .collect();
        for source in sources {
            // A failing user script does not fail the load; real
            // WebKit reports it to the console and keeps going.
            let _ = self.js_context.evaluate_script(&source);
        }
        self.drain_script_messages();
    }

    fn delegate_start(&mut self, url: &str) {
        if let Some(d) = self.navigation_delegate.as_mut() {
            d.did_start_provisional_navigation(url);
        }
    }

    fn delegate_commit(&mut self, url: &str) {
        if let Some(d) = self.navigation_delegate.as_mut() {
            d.did_commit_navigation(url);
        }
    }

    fn delegate_finish(&mut self, url: &str) {
        if let Some(d) = self.navigation_delegate.as_mut() {
            d.did_finish_navigation(url);
        }
    }

    fn delegate_fail(&mut self, url: &str, error: &WebError) {
        if let Some(d) = self.navigation_delegate.as_mut() {
            d.did_fail_navigation(url, error);
        }
    }

    /// Ask the navigation delegate whether to load `url`.
    /// No delegate means Allow.
    fn navigation_policy(&mut self, url: &str) -> NavigationPolicy {
        match self.navigation_delegate.as_mut() {
            Some(d) => d.decide_policy_for_navigation_action(url),
            None => NavigationPolicy::Allow,
        }
    }

    /// Attach cookies from the view's jar to a request, unless the
    /// request already carries a Cookie header.
    fn attach_cookies(&self, request: &UrlRequest) -> UrlRequest {
        if request
            .headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("cookie"))
        {
            return request.clone();
        }
        match self.cookie_jar.header_value_for_url(&request.url) {
            Some(value) => request.clone().with_header("Cookie", &value),
            None => request.clone(),
        }
    }

    pub fn url(&self) -> Option<&str> {
        self.url.as_deref()
    }

    /// The main frame of the loaded page, or `None` when nothing
    /// is loaded.
    pub fn frame_info(&self) -> Option<WKFrameInfo> {
        self.url.as_deref().map(WKFrameInfo::main_frame)
    }

    /// The process pool this view belongs to, by the id in its
    /// configuration.
    pub fn process_pool(&self) -> WKProcessPool {
        WKProcessPool::new(self.configuration.process_pool_id)
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn html(&self) -> &str {
        &self.html
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn estimated_progress(&self) -> f64 {
        self.estimated_progress
    }

    pub fn can_go_back(&self) -> bool {
        !self.back_stack.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward_stack.is_empty()
    }

    pub fn custom_user_agent(&self) -> Option<&str> {
        self.custom_user_agent.as_deref()
    }

    pub fn set_custom_user_agent(&mut self, agent: Option<String>) {
        self.custom_user_agent = agent;
    }

    pub fn allows_back_forward_navigation_gestures(&self) -> bool {
        self.allows_back_forward_navigation_gestures
    }

    pub fn set_allows_back_forward_navigation_gestures(&mut self, allows: bool) {
        self.allows_back_forward_navigation_gestures = allows;
    }

    /// Stop a load in progress. A load that already finished is
    /// a no-op.
    pub fn stop_loading(&mut self) {
        if self.loading {
            self.loading = false;
            self.events.push("loadingStopped".to_string());
        }
    }

    /// The back-forward list as URLs, oldest first: the back
    /// stack, the current page, then the forward stack in the
    /// order going forward would visit them.
    pub fn back_forward_list(&self) -> Vec<String> {
        let mut out: Vec<String> = self.back_stack.iter().map(|e| e.url.clone()).collect();
        if let Some(url) = &self.url {
            out.push(url.clone());
        }
        out.extend(self.forward_stack.iter().rev().map(|e| e.url.clone()));
        out
    }

    /// Jump to an entry of the back-forward list by index.
    /// Returns `None` when the index is out of range; the
    /// current page is unchanged then.
    pub fn go_to_back_forward_list_item(&mut self, index: usize) -> Option<WKNavigation> {
        let mut entries: Vec<HistoryEntry> = self.back_stack.clone();
        let current = self.current_entry()?;
        entries.push(current);
        entries.extend(self.forward_stack.iter().rev().cloned());
        let entry = entries.get(index)?.clone();
        self.back_stack = entries[..index].to_vec();
        // Forward stack pops from the end, so store the later
        // entries reversed: the next entry forward is on top.
        self.forward_stack = entries[index + 1..].iter().rev().cloned().collect();
        let url = entry.url.clone();
        self.url = Some(entry.url);
        self.html = entry.html;
        self.title = entry.title;
        self.loading = false;
        self.estimated_progress = 1.0;
        self.events.push("didFinishNavigation".to_string());
        self.delegate_finish(&url);
        self.run_user_scripts(UserScriptInjectionTime::AtDocumentStart);
        self.run_user_scripts(UserScriptInjectionTime::AtDocumentEnd);
        Some(WKNavigation {
            id: self.next_nav_id(),
            url,
            state: NavigationState::Finished,
        })
    }

    /// Load raw bytes. `text/html` is treated as an HTML string;
    /// any other MIME type is stored as text with no title. No
    /// network is involved.
    pub fn load_data(
        &mut self,
        data: &[u8],
        mime_type: &str,
        base_url: Option<&str>,
    ) -> WKNavigation {
        if mime_type == "text/html" {
            return self.load_html_string(&String::from_utf8_lossy(data), base_url);
        }
        self.loading = true;
        self.estimated_progress = 0.0;
        self.events
            .push("didStartProvisionalNavigation".to_string());
        let url = base_url.unwrap_or("about:blank").to_string();
        self.delegate_start(&url);
        if let Some(entry) = self.current_entry() {
            self.back_stack.push(entry);
        }
        self.forward_stack.clear();
        self.run_user_scripts(UserScriptInjectionTime::AtDocumentStart);
        // Not HTML: keep the bytes as text and clear the title.
        let nav = self.finish_load(url, String::from_utf8_lossy(data).into_owned());
        self.title = String::new();
        nav
    }

    fn next_nav_id(&mut self) -> u32 {
        let id = self.next_navigation;
        self.next_navigation += 1;
        id
    }

    fn current_entry(&self) -> Option<HistoryEntry> {
        self.url.as_ref().map(|u| HistoryEntry {
            url: u.clone(),
            html: self.html.clone(),
            title: self.title.clone(),
        })
    }

    fn fail_load(&mut self, url: &str, error: WebError) -> WebError {
        self.loading = false;
        self.events.push("didFailNavigation".to_string());
        self.delegate_fail(url, &error);
        error
    }

    fn finish_load(&mut self, url: String, html: String) -> WKNavigation {
        self.url = Some(url.clone());
        self.html = html.clone();
        self.title = extract_title(&html);
        self.loading = false;
        self.estimated_progress = 1.0;
        self.events.push("didCommitNavigation".to_string());
        self.delegate_commit(&url);
        self.events.push("didFinishNavigation".to_string());
        self.delegate_finish(&url);
        let nav = WKNavigation {
            id: self.next_nav_id(),
            url,
            state: NavigationState::Finished,
        };
        self.run_user_scripts(UserScriptInjectionTime::AtDocumentEnd);
        nav
    }

    /// Shared tail of a scheme load: push history, run start
    /// scripts, store cookies, then finish. A non-2xx status fails
    /// the navigation and the previous page stays loaded.
    fn load_scheme_response(
        &mut self,
        url_string: String,
        response: SchemeResponse,
    ) -> Result<WKNavigation, WebError> {
        if !(200..300).contains(&response.status) {
            return Err(self.fail_load(
                &url_string,
                WebError::NavigationFailed(format!(
                    "HTTP {} for {url_string}",
                    response.status
                )),
            ));
        }
        if let Some(url) = scheme_url_for_cookies(&url_string) {
            self.cookie_jar.set_cookies_from_response(
                &UrlResponse {
                    status: response.status,
                    headers: response.headers.clone(),
                    body: response.body.clone(),
                },
                &url,
            );
        }
        if let Some(entry) = self.current_entry() {
            self.back_stack.push(entry);
        }
        self.forward_stack.clear();
        self.run_user_scripts(UserScriptInjectionTime::AtDocumentStart);
        Ok(self.finish_load(url_string, response.body_string()))
    }

    /// Load a URL served by a registered scheme handler. Fails with
    /// `NavigationFailed` when no handler is registered for the
    /// URL's scheme. `load_request` is the entry point for http(s);
    /// this one is for schemes `Url::parse` rejects, like "app://".
    pub fn load_url_scheme(&mut self, url: &str) -> Result<WKNavigation, WebError> {
        self.loading = true;
        self.estimated_progress = 0.0;
        self.events
            .push("didStartProvisionalNavigation".to_string());
        self.delegate_start(url);
        if self.navigation_policy(url) == NavigationPolicy::Cancel {
            return Err(self.fail_load(
                url,
                WebError::NavigationFailed(format!(
                    "navigation to {url} cancelled by delegate"
                )),
            ));
        }
        let response = match self.scheme_registry.serve(url) {
            Some(Ok(r)) => r,
            Some(Err(e)) => return Err(self.fail_load(url, e)),
            None => {
                return Err(self.fail_load(
                    url,
                    WebError::NavigationFailed(format!("no scheme handler for {url}")),
                ));
            }
        };
        self.load_scheme_response(url.to_string(), response)
    }

    /// Load a request through the session. A non-2xx status fails
    /// the navigation and fires `didFailNavigation`; the previous
    /// page stays loaded. A registered scheme handler answers
    /// first, before the session is consulted.
    pub fn load_request(
        &mut self,
        session: &UrlSession,
        request: &UrlRequest,
    ) -> Result<WKNavigation, WebError> {
        let url_string = format!(
            "{}://{}:{}{}",
            request.url.scheme,
            request.url.host,
            request.url.port,
            request.url.request_target()
        );
        self.loading = true;
        self.estimated_progress = 0.0;
        self.events
            .push("didStartProvisionalNavigation".to_string());
        self.delegate_start(&url_string);
        if self.navigation_policy(&url_string) == NavigationPolicy::Cancel {
            return Err(self.fail_load(
                &url_string,
                WebError::NavigationFailed(format!(
                    "navigation to {url_string} cancelled by delegate"
                )),
            ));
        }
        if self.scheme_registry.has_scheme(&request.url.scheme) {
            let response = match self.scheme_registry.serve(&url_string) {
                Some(Ok(r)) => r,
                Some(Err(e)) => return Err(self.fail_load(&url_string, e)),
                None => {
                    return Err(self.fail_load(
                        &url_string,
                        WebError::NavigationFailed(format!(
                            "no scheme handler for {url_string}"
                        )),
                    ));
                }
            };
            return self.load_scheme_response(url_string, response);
        }
        let request = self.attach_cookies(request);
        let response: UrlResponse = match session.data_task(&request) {
            Ok(r) => r,
            Err(e) => return Err(self.fail_load(&url_string, WebError::LoadFailed(e))),
        };
        if !(200..300).contains(&response.status) {
            return Err(self.fail_load(
                &url_string,
                WebError::NavigationFailed(format!(
                    "HTTP {} for {url_string}",
                    response.status
                )),
            ));
        }
        self.cookie_jar
            .set_cookies_from_response(&response, &request.url);
        let html = response.body_string().unwrap_or_default();
        if let Some(entry) = self.current_entry() {
            self.back_stack.push(entry);
        }
        self.forward_stack.clear();
        self.last_request = Some(request.clone());
        self.run_user_scripts(UserScriptInjectionTime::AtDocumentStart);
        Ok(self.finish_load(url_string, html))
    }

    /// Load an HTML string. No network is involved.
    pub fn load_html_string(
        &mut self,
        html: &str,
        base_url: Option<&str>,
    ) -> WKNavigation {
        self.loading = true;
        self.estimated_progress = 0.0;
        self.events
            .push("didStartProvisionalNavigation".to_string());
        let url = base_url.unwrap_or("about:blank").to_string();
        self.delegate_start(&url);
        if let Some(entry) = self.current_entry() {
            self.back_stack.push(entry);
        }
        self.forward_stack.clear();
        self.run_user_scripts(UserScriptInjectionTime::AtDocumentStart);
        self.finish_load(url, html.to_string())
    }

    /// Reload the last request. Fails when nothing was ever loaded
    /// from the network.
    pub fn reload(
        &mut self,
        session: &UrlSession,
    ) -> Result<WKNavigation, WebError> {
        let request = self.last_request.clone().ok_or_else(|| {
            WebError::NavigationFailed("nothing to reload".to_string())
        })?;
        // Reload replaces the current page, it does not add a
        // history entry, so drop the entry `load_request` would push.
        let back_len = self.back_stack.len();
        let nav = self.load_request(session, &request)?;
        if self.back_stack.len() > back_len {
            self.back_stack.pop();
        }
        Ok(nav)
    }

    /// Go back in history. Returns `None` when there is no page
    /// behind the current one. The restored page runs its document
    /// scripts again, the way a real reload from history does.
    pub fn go_back(&mut self) -> Option<WKNavigation> {
        let entry = self.back_stack.pop()?;
        if let Some(current) = self.current_entry() {
            self.forward_stack.push(current);
        }
        let url = entry.url.clone();
        self.url = Some(entry.url);
        self.html = entry.html;
        self.title = entry.title;
        self.loading = false;
        self.estimated_progress = 1.0;
        self.events.push("didFinishNavigation".to_string());
        self.delegate_finish(&url);
        self.run_user_scripts(UserScriptInjectionTime::AtDocumentStart);
        self.run_user_scripts(UserScriptInjectionTime::AtDocumentEnd);
        Some(WKNavigation {
            id: self.next_nav_id(),
            url,
            state: NavigationState::Finished,
        })
    }

    /// Go forward in history. Returns `None` when there is no page
    /// ahead of the current one.
    pub fn go_forward(&mut self) -> Option<WKNavigation> {
        let entry = self.forward_stack.pop()?;
        if let Some(current) = self.current_entry() {
            self.back_stack.push(current);
        }
        let url = entry.url.clone();
        self.url = Some(entry.url);
        self.html = entry.html;
        self.title = entry.title;
        self.loading = false;
        self.estimated_progress = 1.0;
        self.events.push("didFinishNavigation".to_string());
        self.delegate_finish(&url);
        self.run_user_scripts(UserScriptInjectionTime::AtDocumentStart);
        self.run_user_scripts(UserScriptInjectionTime::AtDocumentEnd);
        Some(WKNavigation {
            id: self.next_nav_id(),
            url,
            state: NavigationState::Finished,
        })
    }

    /// Evaluate JavaScript in the view's context and return the
    /// converted result. Returns `JavaScriptNotSupported` when
    /// `java_script_enabled` is false, and `JavaScriptError` when
    /// the script throws or fails to parse. Messages the script
    /// posted are delivered to their handlers before returning.
    pub fn evaluate_javascript(&mut self, script: &str) -> Result<JSValue, WebError> {
        if !self.configuration.java_script_enabled {
            return Err(WebError::JavaScriptNotSupported);
        }
        let result = self.js_context.evaluate_script(script);
        self.drain_script_messages();
        result.map_err(WebError::from)
    }

    /// Find-in-page: byte offsets of every non-overlapping
    /// case-insensitive match of `query` in the loaded HTML, in
    /// document order. An empty query matches nothing.
    pub fn find_in_page(&self, query: &str) -> Vec<usize> {
        if query.is_empty() {
            return Vec::new();
        }
        let haystack = self.html.to_lowercase();
        let needle = query.to_lowercase();
        let mut offsets = Vec::new();
        let mut from = 0;
        while let Some(pos) = haystack[from..].find(&needle) {
            let offset = from + pos;
            offsets.push(offset);
            from = offset + needle.len();
        }
        offsets
    }

    /// How many matches `find_in_page` reports for `query`.
    pub fn find_match_count(&self, query: &str) -> usize {
        self.find_in_page(query).len()
    }

    /// Print the loaded page: a mock print job whose page count
    /// is one page per 2000 characters of HTML, at least one.
    /// The job records the page title; nothing is sent to a
    /// printer.
    pub fn print_page(&self) -> PrintJob {
        let pages = (self.html.len() + 1999) / 2000;
        PrintJob {
            title: self.title.clone(),
            page_count: pages.max(1),
        }
    }

    /// Print the loaded page to PDF with the given
    /// configuration: one PDF page per print page.
    pub fn print_to_pdf(&self, configuration: WKPDFConfiguration) -> Vec<u8> {
        configuration.create_pdf(&self.title, self.print_page().page_count)
    }
}

/// A valid JS identifier: starts with a letter, `_`, or `$`, then
/// letters, digits, `_`, or `$`. Used before interpolating a
/// handler name into the `postMessage` wiring snippet.
fn is_js_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' || c == '$' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// Build a `Url` from a scheme URL string for the cookie jar only.
/// `Url::parse` rejects custom schemes, so this splits the string
/// by hand; it is never used to fetch anything.
fn scheme_url_for_cookies(url: &str) -> Option<Url> {
    let (scheme, rest) = url.split_once("://")?;
    let (host, path) = match rest.split_once('/') {
        Some((h, p)) => (h, format!("/{p}")),
        None => (rest, "/".to_string()),
    };
    if host.is_empty() {
        return None;
    }
    let (path, query) = match path.split_once('?') {
        Some((p, q)) => (p.to_string(), Some(q.to_string())),
        None => (path, None),
    };
    Some(Url {
        scheme: scheme.to_string(),
        host: host.to_string(),
        port: 80,
        path,
        query,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use networking::{HttpMethod, MockTransport, Transport, Url, UrlRequest, UrlResponse};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    fn html_page(title: &str, body: &str) -> String {
        format!("<html><head><title>{title}</title></head><body>{body}</body></html>")
    }

    fn mock_session() -> UrlSession {
        let transport = MockTransport::new()
            .with_response(
                HttpMethod::Get,
                "http://example.com/page",
                UrlResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: html_page("Example", "hello").into_bytes(),
                },
            )
            .with_response(
                HttpMethod::Get,
                "http://example.com/other",
                UrlResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: html_page("Other", "second").into_bytes(),
                },
            );
        UrlSession::new(Arc::new(transport))
    }

    #[test]
    fn configuration_carries_pool_and_preferences() {
        let mut config = WKWebViewConfiguration::default();
        assert_eq!(config.process_pool_id, 0);
        assert!(config.preferences.java_script_enabled);
        assert!(!config.preferences.java_script_can_open_windows_automatically);
        config.process_pool_id = 7;
        config.preferences.java_script_can_open_windows_automatically = true;
        let view = WKWebView::new(config);
        assert_eq!(view.configuration.process_pool_id, 7);
        assert!(view
            .configuration
            .preferences
            .java_script_can_open_windows_automatically);
        let other = WKWebView::new(WKWebViewConfiguration::default());
        assert_eq!(other.configuration.process_pool_id, 0);
    }

    #[test]
    fn ui_delegate_records_alerts_confirms_prompts() {
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        view.set_ui_delegate(Box::new(RecordingUIDelegate::default()));
        view.run_alert("hello");
        assert!(view.run_confirm("are you sure?"));
        assert_eq!(view.run_prompt("name?", "spyboy"), "spyboy");
        assert_eq!(
            view.ui_events,
            vec![
                "alert:hello".to_string(),
                "confirm:are you sure?".to_string(),
                "prompt:name?=spyboy".to_string(),
            ]
        );
    }

    #[test]
    fn ui_dialogs_without_delegate_use_defaults() {
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        view.run_alert("hello");
        assert!(view.run_confirm("ok?"));
        assert_eq!(view.run_prompt("name?", "anon"), "anon");
        assert_eq!(view.ui_events.len(), 3);
    }

    #[test]
    fn load_html_string_sets_title_and_progress() {
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        let nav = view.load_html_string(&html_page("Answer", "42"), None);
        assert_eq!(nav.state, NavigationState::Finished);
        assert_eq!(view.title(), "Answer");
        assert_eq!(view.estimated_progress(), 1.0);
        assert!(!view.is_loading());
        assert_eq!(view.url(), Some("about:blank"));
        assert_eq!(
            view.events,
            vec!["didStartProvisionalNavigation", "didCommitNavigation", "didFinishNavigation"]
        );
    }

    #[test]
    fn extract_title_handles_missing_and_mixed_case() {
        assert_eq!(extract_title("<TITLE>Hi</TITLE>"), "Hi");
        assert_eq!(extract_title("<html><body>no title</body></html>"), "");
        assert_eq!(extract_title("<title>  Spaced  </title>"), "Spaced");
    }

    #[test]
    fn load_request_fetches_title_and_history() {
        let session = mock_session();
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        let nav = view
            .load_request(
                &session,
                &UrlRequest::get("http://example.com/page").unwrap(),
            )
            .unwrap();
        assert_eq!(nav.state, NavigationState::Finished);
        assert_eq!(view.title(), "Example");
        assert_eq!(view.estimated_progress(), 1.0);
        assert!(!view.can_go_back());
        view.load_request(
            &session,
            &UrlRequest::get("http://example.com/other").unwrap(),
        )
        .unwrap();
        assert_eq!(view.title(), "Other");
        assert!(view.can_go_back());
        assert!(!view.can_go_forward());
    }

    #[test]
    fn back_and_forward_restore_pages() {
        let session = mock_session();
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        view.load_request(
            &session,
            &UrlRequest::get("http://example.com/page").unwrap(),
        )
        .unwrap();
        view.load_request(
            &session,
            &UrlRequest::get("http://example.com/other").unwrap(),
        )
        .unwrap();
        let back = view.go_back().unwrap();
        assert_eq!(view.title(), "Example");
        assert_eq!(back.url, "http://example.com:80/page");
        assert!(view.can_go_forward());
        let fwd = view.go_forward().unwrap();
        assert_eq!(view.title(), "Other");
        assert_eq!(fwd.url, "http://example.com:80/other");
        assert!(view.go_forward().is_none());
    }

    #[test]
    fn failed_load_keeps_current_page() {
        let session = mock_session();
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        view.load_request(
            &session,
            &UrlRequest::get("http://example.com/page").unwrap(),
        )
        .unwrap();
        let err = view
            .load_request(
                &session,
                &UrlRequest::get("http://example.com/missing").unwrap(),
            )
            .unwrap_err();
        assert!(matches!(err, WebError::NavigationFailed(_)));
        assert_eq!(view.title(), "Example");
        assert!(view.events.contains(&"didFailNavigation".to_string()));
        assert!(!view.is_loading());
    }

    #[test]
    fn reload_refetches_without_adding_history() {
        let session = mock_session();
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        view.load_request(
            &session,
            &UrlRequest::get("http://example.com/page").unwrap(),
        )
        .unwrap();
        view.load_request(
            &session,
            &UrlRequest::get("http://example.com/other").unwrap(),
        )
        .unwrap();
        view.reload(&session).unwrap();
        assert_eq!(view.title(), "Other");
        assert!(view.can_go_back());
        view.go_back().unwrap();
        assert_eq!(view.title(), "Example");
        assert!(!view.can_go_back());
    }

    #[test]
    fn reload_with_no_page_fails() {
        let session = mock_session();
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        assert!(matches!(
            view.reload(&session),
            Err(WebError::NavigationFailed(_))
        ));
    }

    #[test]
    fn evaluate_javascript_returns_values() {
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        assert_eq!(
            view.evaluate_javascript("21 + 21").unwrap(),
            JSValue::Number(42.0)
        );
        assert_eq!(
            view.evaluate_javascript("'answer: ' + 42").unwrap(),
            JSValue::String("answer: 42".to_string())
        );
        assert_eq!(
            view.evaluate_javascript("function f(x) { return x * 2; } f(21);")
                .unwrap(),
            JSValue::Number(42.0)
        );
        // The context lives as long as the view: globals persist.
        view.evaluate_javascript("var answer = 42;").unwrap();
        assert_eq!(
            view.evaluate_javascript("answer").unwrap(),
            JSValue::Number(42.0)
        );
    }

    #[test]
    fn evaluate_javascript_errors() {
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        let err = view
            .evaluate_javascript("throw new Error('boom')")
            .unwrap_err();
        assert!(matches!(err, WebError::JavaScriptError(_)));
        let mut disabled = WKWebView::new(WKWebViewConfiguration {
            java_script_enabled: false,
            ..WKWebViewConfiguration::default()
        });
        assert_eq!(
            disabled.evaluate_javascript("1 + 1"),
            Err(WebError::JavaScriptNotSupported)
        );
    }

    struct RecordingDelegate {
        calls: Rc<RefCell<Vec<String>>>,
    }

    impl WKNavigationDelegate for RecordingDelegate {
        fn did_start_provisional_navigation(&mut self, url: &str) {
            self.calls
                .borrow_mut()
                .push(format!("start:{url}"));
        }

        fn did_commit_navigation(&mut self, url: &str) {
            self.calls.borrow_mut().push(format!("commit:{url}"));
        }

        fn did_finish_navigation(&mut self, url: &str) {
            self.calls.borrow_mut().push(format!("finish:{url}"));
        }

        fn did_fail_navigation(&mut self, url: &str, _error: &WebError) {
            self.calls.borrow_mut().push(format!("fail:{url}"));
        }
    }

    #[test]
    fn navigation_delegate_fires_in_order() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        view.set_navigation_delegate(Box::new(RecordingDelegate {
            calls: calls.clone(),
        }));
        view.load_html_string(&html_page("Answer", "42"), Some("https://example.com/a"));
        assert_eq!(
            *calls.borrow(),
            vec![
                "start:https://example.com/a",
                "commit:https://example.com/a",
                "finish:https://example.com/a",
            ]
        );
        assert_eq!(
            view.events,
            vec![
                "didStartProvisionalNavigation",
                "didCommitNavigation",
                "didFinishNavigation"
            ]
        );

        // A failed load fires the failure callback and keeps the page.
        let session = mock_session();
        let err = view
            .load_request(
                &session,
                &UrlRequest::get("http://example.com/missing").unwrap(),
            )
            .unwrap_err();
        assert!(matches!(err, WebError::NavigationFailed(_)));
        assert_eq!(view.title(), "Answer");
        assert!(calls.borrow().last().unwrap().starts_with("fail:"));
        assert!(view.events.contains(&"didFailNavigation".to_string()));
    }

    #[test]
    fn navigation_policy_cancel_blocks_the_load() {
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        let delegate = Rc::new(RefCell::new(RecordingNavigationDelegate::new()));
        delegate
            .borrow_mut()
            .set_policy(NavigationPolicy::Cancel);
        let delegate2 = delegate.clone();
        view.set_navigation_delegate(Box::new(PolicyDelegate { inner: delegate2 }));
        let session = mock_session();
        let err = view
            .load_request(
                &session,
                &UrlRequest::get("http://example.com/page").unwrap(),
            )
            .unwrap_err();
        assert!(matches!(err, WebError::NavigationFailed(_)));
        assert_eq!(view.url(), None);
        assert_eq!(delegate.borrow().decisions.len(), 1);
        assert_eq!(
            delegate.borrow().decisions[0].1,
            NavigationPolicy::Cancel
        );
        assert!(delegate
            .borrow()
            .events
            .iter()
            .any(|e| e.starts_with("fail:")));
    }

    struct PolicyDelegate {
        inner: Rc<RefCell<RecordingNavigationDelegate>>,
    }

    impl WKNavigationDelegate for PolicyDelegate {
        fn did_start_provisional_navigation(&mut self, url: &str) {
            self.inner
                .borrow_mut()
                .did_start_provisional_navigation(url);
        }

        fn did_commit_navigation(&mut self, url: &str) {
            self.inner.borrow_mut().did_commit_navigation(url);
        }

        fn did_finish_navigation(&mut self, url: &str) {
            self.inner.borrow_mut().did_finish_navigation(url);
        }

        fn did_fail_navigation(&mut self, url: &str, error: &WebError) {
            self.inner.borrow_mut().did_fail_navigation(url, error);
        }

        fn decide_policy_for_navigation_action(&mut self, url: &str) -> NavigationPolicy {
            self.inner
                .borrow_mut()
                .decide_policy_for_navigation_action(url)
        }
    }

    #[test]
    fn back_forward_list_jump_and_load_data() {
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        view.load_html_string(&html_page("One", "1"), Some("https://example.com/1"));
        view.load_html_string(&html_page("Two", "2"), Some("https://example.com/2"));
        view.load_html_string(&html_page("Three", "3"), Some("https://example.com/3"));
        assert_eq!(
            view.back_forward_list(),
            vec![
                "https://example.com/1".to_string(),
                "https://example.com/2".to_string(),
                "https://example.com/3".to_string(),
            ]
        );
        view.go_back();
        assert_eq!(view.title(), "Two");
        assert_eq!(
            view.back_forward_list(),
            vec![
                "https://example.com/1".to_string(),
                "https://example.com/2".to_string(),
                "https://example.com/3".to_string(),
            ]
        );
        let nav = view.go_to_back_forward_list_item(0).unwrap();
        assert_eq!(nav.url, "https://example.com/1");
        assert_eq!(view.title(), "One");
        assert!(view.can_go_forward());
        assert!(view.go_to_back_forward_list_item(99).is_none());
        assert_eq!(view.title(), "One");

        let nav = view.load_data(b"<html><head><title>Data</title></head></html>", "text/html", Some("https://example.com/data"));
        assert_eq!(nav.state, NavigationState::Finished);
        assert_eq!(view.title(), "Data");
        let nav = view.load_data(b"\x89PNG", "image/png", Some("https://example.com/img.png"));
        assert_eq!(nav.state, NavigationState::Finished);
        assert_eq!(view.title(), "");
    }

    #[test]
    fn stop_loading_and_view_flags() {
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        view.set_custom_user_agent(Some("TestAgent/1.0".to_string()));
        assert_eq!(view.custom_user_agent(), Some("TestAgent/1.0"));
        view.set_allows_back_forward_navigation_gestures(true);
        assert!(view.allows_back_forward_navigation_gestures());
        assert!(!view.is_loading());
        view.stop_loading();
        assert!(!view.events.contains(&"loadingStopped".to_string()));
        view.load_html_string(&html_page("One", "1"), Some("https://example.com/1"));
        assert!(!view.is_loading());
    }

    #[test]
    fn script_message_handler_receives_post_message() {
        let received = Rc::new(RefCell::new(Vec::new()));
        let seen = received.clone();
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        view.add_script_message_handler(
            "answer",
            Box::new(move |m| {
                seen.borrow_mut().push(m.body.clone());
                Some(format!("got {}", m.body))
            }),
        );
        view.evaluate_javascript(
            "window.webkit.messageHandlers.answer.postMessage('21')",
        )
        .unwrap();
        assert_eq!(*received.borrow(), vec!["21".to_string()]);
        assert_eq!(
            view.script_message_replies(),
            &[("answer".to_string(), "got 21".to_string())]
        );
        // A second post without a handler for the name is dropped.
        view.evaluate_javascript(
            "window.webkit.messageHandlers.ghost.postMessage('x')",
        )
        .unwrap_err();
    }

    #[test]
    fn user_scripts_run_at_start_and_end_of_load() {
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        view.content_controller_mut().add_user_script(WKUserScript::new(
            "var __started = 21;",
            UserScriptInjectionTime::AtDocumentStart,
        ));
        view.content_controller_mut().add_user_script(WKUserScript::new(
            "var __finished = __started + 21;",
            UserScriptInjectionTime::AtDocumentEnd,
        ));
        view.load_html_string(&html_page("Scripts", "body"), None);
        assert_eq!(
            view.evaluate_javascript("__started").unwrap(),
            JSValue::Number(21.0)
        );
        assert_eq!(
            view.evaluate_javascript("__finished").unwrap(),
            JSValue::Number(42.0)
        );
    }

    #[test]
    fn custom_scheme_loads_canned_page() {
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        view.register_url_scheme_handler(
            "app",
            Box::new(|url| {
                if url == "app://answer" {
                    Ok(SchemeResponse::html(
                        200,
                        "<html><head><title>Answer</title></head><body>42</body></html>",
                    ))
                } else {
                    Err(WebError::NavigationFailed("no such page".to_string()))
                }
            }),
        );
        let nav = view.load_url_scheme("app://answer").unwrap();
        assert_eq!(nav.state, NavigationState::Finished);
        assert_eq!(view.title(), "Answer");
        assert_eq!(view.url(), Some("app://answer"));
        assert_eq!(
            view.events,
            vec![
                "didStartProvisionalNavigation",
                "didCommitNavigation",
                "didFinishNavigation"
            ]
        );
        let err = view.load_url_scheme("app://missing").unwrap_err();
        assert!(matches!(err, WebError::NavigationFailed(_)));
        assert_eq!(view.title(), "Answer");
        assert!(view.events.contains(&"didFailNavigation".to_string()));
        let err = view.load_url_scheme("unknown://x").unwrap_err();
        assert!(matches!(err, WebError::NavigationFailed(_)));
    }

    #[test]
    fn scheme_handler_intercepts_http_load() {
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        view.register_url_scheme_handler(
            "http",
            Box::new(|_| {
                Ok(SchemeResponse::html(
                    200,
                    "<html><head><title>Intercepted</title></head><body>hi</body></html>",
                ))
            }),
        );
        // The session has no response for this URL and would 404.
        let session = UrlSession::new(Arc::new(MockTransport::new()));
        view.load_request(
            &session,
            &UrlRequest::get("http://example.com/page").unwrap(),
        )
        .unwrap();
        assert_eq!(view.title(), "Intercepted");
    }

    /// A transport that answers every request with one response and
    /// records the headers of the last request it saw.
    struct RecordingTransport {
        response: UrlResponse,
        last_headers: Arc<Mutex<Vec<(String, String)>>>,
    }

    impl Transport for RecordingTransport {
        fn send(&self, request: &UrlRequest) -> Result<UrlResponse, networking::NetworkError> {
            *self.last_headers.lock().unwrap() = request.headers.clone();
            Ok(self.response.clone())
        }
    }

    #[test]
    fn cookies_round_trip_through_web_view() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let transport = RecordingTransport {
            response: UrlResponse {
                status: 200,
                headers: vec![(
                    "Set-Cookie".to_string(),
                    "session=abc; Path=/".to_string(),
                )],
                body: html_page("Cookied", "hi").into_bytes(),
            },
            last_headers: seen.clone(),
        };
        let session = UrlSession::new(Arc::new(transport));
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        view.load_request(
            &session,
            &UrlRequest::get("http://example.com/page").unwrap(),
        )
        .unwrap();
        let url = Url::parse("http://example.com/other").unwrap();
        assert_eq!(
            view.cookie_storage().header_value_for_url(&url),
            Some("session=abc".to_string())
        );
        // The next request sends the stored cookie.
        view.load_request(
            &session,
            &UrlRequest::get("http://example.com/other").unwrap(),
        )
        .unwrap();
        let headers = seen.lock().unwrap();
        assert!(headers
            .iter()
            .any(|(n, v)| n == "Cookie" && v == "session=abc"));
    }

    #[test]
    fn find_in_page_counts_case_insensitive_matches() {
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        view.load_html_string(
            &html_page("Answer", "The answer is 42. Answer again: ANSWER."),
            None,
        );
        // "answer" appears in the title once and in the body
        // three times (answer, Answer, ANSWER).
        assert_eq!(view.find_match_count("answer"), 4);
        assert_eq!(view.find_match_count("ANSWER"), 4);
        assert_eq!(view.find_match_count("42"), 1);
        assert_eq!(view.find_match_count("missing"), 0);
        assert_eq!(view.find_match_count(""), 0);
        let offsets = view.find_in_page("answer");
        assert_eq!(offsets.len(), 4);
        assert!(offsets.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn print_page_counts_pages_from_html_length() {
        let mut view = WKWebView::new(WKWebViewConfiguration::default());
        view.load_html_string(&html_page("Short", "hi"), None);
        let job = view.print_page();
        assert_eq!(job.title, "Short");
        assert_eq!(job.page_count, 1);
        let long_body = "x".repeat(5000);
        view.load_html_string(&html_page("Long", &long_body), None);
        let job = view.print_page();
        assert_eq!(job.page_count, 3);
        // Printing to PDF produces one PDF page per print page.
        let pdf = view.print_to_pdf(WKPDFConfiguration::default());
        let text = String::from_utf8(pdf).unwrap();
        assert!(text.starts_with("%PDF-1.4\n"));
        assert!(text.contains("/Count 3"));
    }
}

/// Integration proof. AArch64 only: the trampoline is compiled out
/// on x86_64, and this test is excluded there. A web view loads an
/// HTML page titled "Answer", a navigation controller pushes two
/// view controllers, a real TLS fetch to a local server returns
/// 200, and guest code returns 42 through the trampoline. The TLS
/// fetch uses a local rustls server with a self-signed certificate
/// the client trusts as an extra root: no DNS is involved, so it
/// runs under qemu-aarch64, where a static binary cannot resolve
/// hostnames.
#[cfg(all(test, target_arch = "aarch64"))]
mod integration {
    use super::*;
    use coregraphics::{CTFont, CTFramesetter, CGRect};
    use guest_memory::RealMapping;
    use metal_compat::mps::gaussian_blur_rgba;
    use native_executor::{enter_guest, GuestState};
    use networking::{TcpTransport, UrlRequest, UrlSession};
    use std::cell::RefCell;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::thread;
    use uikit::UIKitRuntime;

    const GUEST_42: &[u8] = &[0x40, 0x05, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6];

    /// Local TLS server with the self-signed fixtures. Serves one
    /// request with a 200 and "42", then exits.
    fn spawn_tls_server() -> u16 {
        let cert_der = include_bytes!("../tests/fixtures/cert.der").to_vec();
        let key_der = include_bytes!("../tests/fixtures/key.der").to_vec();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let cert = rustls::pki_types::CertificateDer::from(cert_der);
            let key = rustls::pki_types::PrivateKeyDer::Pkcs8(key_der.into());
            let config = rustls::ServerConfig::builder()
                .with_no_client_auth()
                .with_single_cert(vec![cert], key)
                .unwrap();
            let (mut socket, _) = listener.accept().unwrap();
            let mut conn = rustls::ServerConnection::new(Arc::new(config)).unwrap();
            let mut tls = rustls::Stream::new(&mut conn, &mut socket);
            let mut buf = [0u8; 1024];
            let _ = tls.read(&mut buf);
            let _ = tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n42");
        });
        port
    }

    #[test]
    fn webview_nav_https_guest_returns_42() {
        // 1. Web view loads an HTML page titled "Answer".
        let mut web = WKWebView::new(WKWebViewConfiguration::default());
        let nav = web.load_html_string(
            "<html><head><title>Answer</title></head><body>42</body></html>",
            Some("https://example.com/answer"),
        );
        assert_eq!(nav.state, NavigationState::Finished);
        assert_eq!(web.title(), "Answer");
        assert_eq!(web.estimated_progress(), 1.0);

        // 2. Navigation controller pushes two view controllers.
        let mut rt = UIKitRuntime::new();
        let root_view = rt
            .create_view("UIView", CGRect::new(0.0, 0.0, 200.0, 200.0))
            .unwrap();
        let root = rt.create_controller("RootViewController");
        rt.controllers.get_mut(&root).unwrap().load_view(root_view);
        let nav_controller = rt.create_navigation_controller(root).unwrap();
        let second_view = rt
            .create_view("UIView", CGRect::new(0.0, 0.0, 200.0, 200.0))
            .unwrap();
        let second = rt.create_controller("DetailViewController");
        rt.controllers
            .get_mut(&second)
            .unwrap()
            .load_view(second_view);
        rt.push_view_controller(nav_controller, second).unwrap();
        assert_eq!(rt.nav_controllers[&nav_controller].depth(), 2);
        assert_eq!(
            rt.nav_controllers[&nav_controller].top(),
            Some(second)
        );

        // 3. Real TLS fetch to the local server returns 200 "42".
        let port = spawn_tls_server();
        let cert_der = include_bytes!("../tests/fixtures/cert.der").to_vec();
        let transport = TcpTransport::with_extra_root(cert_der).unwrap();
        let session = UrlSession::new(Arc::new(transport));
        let response = session
            .data_task(
                &UrlRequest::get(&format!("https://127.0.0.1:{port}/answer")).unwrap(),
            )
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body_string().unwrap(), "42");

        // 4. Guest code returns 42 through the trampoline.
        let exec = RealMapping::new_exec(GUEST_42).unwrap();
        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let mut state = GuestState {
            regs: [0; 31],
            sp: top,
            pc: exec.as_ptr() as u64,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let ret = enter_guest(&mut state).expect("guest code runs");
        assert_eq!(ret, 42);
    }

    /// Milestone 26: a web view loads a custom-scheme page, a
    /// document-start user script sets a value, page JS posts it
    /// back through a message handler, CoreText lays out three
    /// lines, an MPS blur runs, and guest code returns 42.
    #[test]
    fn custom_scheme_message_coretext_mps_returns_42() {
        // 1. Custom scheme serves the page; a document-start script
        // sets `injected` before the load finishes.
        let mut web = WKWebView::new(WKWebViewConfiguration::default());
        web.register_url_scheme_handler(
            "app",
            Box::new(|_| {
                Ok(SchemeResponse::html(
                    200,
                    "<html><head><title>Answer</title></head><body>42</body></html>",
                ))
            }),
        );
        web.content_controller_mut().add_user_script(WKUserScript::new(
            "var injected = 21;",
            UserScriptInjectionTime::AtDocumentStart,
        ));
        let received = Rc::new(RefCell::new(Vec::new()));
        let seen = received.clone();
        web.add_script_message_handler(
            "answer",
            Box::new(move |m| {
                seen.borrow_mut().push(m.body.clone());
                Some("ok".to_string())
            }),
        );
        let nav = web.load_url_scheme("app://answer").unwrap();
        assert_eq!(nav.state, NavigationState::Finished);
        assert_eq!(web.title(), "Answer");

        // 2. The injected value reads back as 21.
        assert_eq!(
            web.evaluate_javascript("injected").unwrap(),
            JSValue::Number(21.0)
        );

        // 3. Page JS posts "21" to the handler.
        web.evaluate_javascript(
            "window.webkit.messageHandlers.answer.postMessage('21')",
        )
        .unwrap();
        assert_eq!(*received.borrow(), vec!["21".to_string()]);
        assert_eq!(
            web.script_message_replies(),
            &[("answer".to_string(), "ok".to_string())]
        );

        // 4. CoreText breaks the sentence into three lines. The
        // width comes from the font itself: it fits "hello
        // world " and "this is a " but neither with the next
        // word appended.
        let font = CTFont::test_font(10.0);
        let width = font
            .measure_text("hello world ")
            .max(font.measure_text("this is a "))
            + 0.5;
        assert!(font.measure_text("hello world this ") > width);
        assert!(font.measure_text("this is a test") > width);
        let fs = CTFramesetter::new(font);
        let lines = fs
            .create_frame("hello world this is a test", width)
            .unwrap();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].text, "hello world ");
        assert_eq!(lines[1].text, "this is a ");
        assert_eq!(lines[2].text, "test");

        // 5. An MPS Gaussian blur of a single white pixel has its
        // center at 158.
        let mut pixels = vec![0u8; 3 * 3 * 4];
        for i in 0..9 {
            pixels[i * 4 + 3] = 255;
        }
        pixels[(1 * 3 + 1) * 4] = 255;
        pixels[(1 * 3 + 1) * 4 + 1] = 255;
        pixels[(1 * 3 + 1) * 4 + 2] = 255;
        let blurred = gaussian_blur_rgba(3, 3, &pixels, 0.5).unwrap();
        assert_eq!(blurred[(1 * 3 + 1) * 4], 158);

        // 6. Guest code returns 42 through the trampoline.
        let exec = RealMapping::new_exec(GUEST_42).unwrap();
        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let mut state = GuestState {
            regs: [0; 31],
            sp: top,
            pc: exec.as_ptr() as u64,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let ret = enter_guest(&mut state).expect("guest code runs");
        assert_eq!(ret, 42);
    }

    /// Milestone 35: 21 weak references to one object all zero
    /// when it deallocates, 21 monitored regions all fire an
    /// enter event for one location update, and a content rule
    /// list blocks 21 of 42 requests. The zeroed weak refs plus
    /// the region enters return 42.
    #[test]
    fn weak_region_content_blocker_returns_42() {
        use objc_runtime::weak::{WeakRef, WeakRegistry};
        use system_services::{
            CLCircularRegion, RegionEventKind, RegionMonitor, TEST_LOCATION,
        };

        // 1. 21 weak references to one object, all zeroed by one
        // dealloc.
        let mut registry = WeakRegistry::new();
        let id = registry.alloc(21);
        let refs: Vec<WeakRef> = (0..21).map(|_| registry.weak(id)).collect();
        assert!(refs.iter().all(|w| registry.read(*w) == Some(21)));
        registry.dealloc(id);
        let zeroed = refs.iter().filter(|w| registry.read(**w).is_none()).count();
        assert_eq!(zeroed, 21);

        // 2. 21 regions centered on the same point all fire an
        // enter event for one location update.
        let mut monitor = RegionMonitor::new();
        monitor.request_authorization();
        for i in 0..21 {
            monitor
                .start_monitoring(
                    CLCircularRegion::new(&format!("r{i}"), TEST_LOCATION, 100.0).unwrap(),
                )
                .unwrap();
        }
        monitor.update_location(TEST_LOCATION);
        let enters = monitor.take_events();
        assert_eq!(enters.len(), 21);
        assert!(enters
            .iter()
            .all(|e| e.kind == RegionEventKind::DidEnter));

        // 3. A content rule list blocks the 21 ad requests of 42.
        let list = WKContentRuleList::new(
            "ads",
            vec![ContentRule::new(
                "*://*.ads.example.com/*",
                ContentRuleAction::Block,
            )],
        )
        .unwrap();
        let mut blocked = 0;
        for i in 0..42 {
            let url = if i % 2 == 0 {
                format!("https://cdn.ads.example.com/banner{i}.png")
            } else {
                format!("https://example.com/page{i}")
            };
            if list.blocks(&url, "image") {
                blocked += 1;
            }
        }
        assert_eq!(blocked, 21);

        assert_eq!(zeroed + enters.len(), 42);
    }
}
