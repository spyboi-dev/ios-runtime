//! WebKit round 5 (Milestone 80): navigation policy
//! decisions for actions and responses (the
//! `WKNavigationDelegate` decision points, with download
//! and external-open outcomes beside allow/cancel),
//! cookie-store synchronization between the web view's
//! `WKHTTPCookieStore` and the native
//! `HttpCookieStorage` with revision-based conflict
//! resolution and deletion tombstones, script message
//! routing with per-handler origin policy, and the
//! back-forward list with per-item state and capacity
//! pruning. Round 4 covered the navigation state machine
//! and content rules; this round is the policy layer the
//! delegate answers with.

use std::collections::HashMap;

use networking::{HttpCookie, HttpCookieStorage};

use crate::cookies::WKHTTPCookieStore;
use crate::frames::WKFrameInfo;
use crate::messages::WKScriptMessage;
use crate::WebError;

// ---------------------------------------------------------------------
// Navigation policy
// ---------------------------------------------------------------------

/// `WKNavigationType`: why a navigation is happening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavKind5 {
    LinkActivated,
    FormSubmitted,
    BackForward,
    Reload,
    FormResubmitted,
    Other,
}

/// One navigation action presented for a policy decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavAction5 {
    pub kind: NavKind5,
    pub url: String,
    pub method: String,
    pub main_frame: bool,
    /// The target frame name; None means a new window
    /// (target="_blank" or window.open).
    pub target_frame: Option<String>,
    pub user_gesture: bool,
}

/// Why a decision came out the way it did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionReason5 {
    Allowed,
    /// The scheme is not one the web view loads.
    UnsupportedScheme,
    /// A new-window navigation while new windows are
    /// blocked.
    NewWindowBlocked,
    /// A form resubmission with no user gesture behind
    /// it needs confirmation first.
    ResubmissionNeedsGesture,
    /// Content-Disposition: attachment.
    Attachment,
    /// The MIME type cannot be shown in the web view.
    UnshowableMimeType,
    /// A 204/205 response carries no page to show.
    NoContent,
}

/// The policy outcome for one navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NavDecision5 {
    pub outcome: NavOutcome5,
    pub reason: DecisionReason5,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavOutcome5 {
    Allow,
    Cancel,
    Download,
    OpenExternal,
}

/// Policy configuration for `decide_action5` and
/// `decide_response5`.
#[derive(Debug, Clone)]
pub struct NavPolicy5 {
    /// Schemes the web view loads itself.
    pub loadable_schemes: Vec<String>,
    /// Schemes handed to the system when a main-frame
    /// link activation with a user gesture targets them.
    pub external_schemes: Vec<String>,
    pub block_new_windows: bool,
}

impl Default for NavPolicy5 {
    fn default() -> Self {
        Self {
            loadable_schemes: ["http", "https", "about", "data", "blob"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            external_schemes: ["tel", "sms", "mailto", "facetime"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            block_new_windows: false,
        }
    }
}

fn scheme_of(url: &str) -> String {
    match url.split_once(':') {
        Some((scheme, _)) => scheme.to_ascii_lowercase(),
        None => String::new(),
    }
}

/// Decide policy for a navigation action, the way
/// `webView:decidePolicyForNavigationAction:` does:
/// schemes the web view cannot load open externally only
/// for a gestured main-frame link activation and cancel
/// otherwise; new windows cancel while blocked; a form
/// resubmission without a gesture cancels pending
/// confirmation.
pub fn decide_action5(policy: &NavPolicy5, action: &NavAction5) -> NavDecision5 {
    let scheme = scheme_of(&action.url);
    if !policy.loadable_schemes.iter().any(|s| s == &scheme) {
        let external = policy.external_schemes.iter().any(|s| s == &scheme)
            && action.main_frame
            && action.kind == NavKind5::LinkActivated
            && action.user_gesture;
        return NavDecision5 {
            outcome: if external {
                NavOutcome5::OpenExternal
            } else {
                NavOutcome5::Cancel
            },
            reason: DecisionReason5::UnsupportedScheme,
        };
    }
    if action.target_frame.is_none() && policy.block_new_windows {
        return NavDecision5 {
            outcome: NavOutcome5::Cancel,
            reason: DecisionReason5::NewWindowBlocked,
        };
    }
    if action.kind == NavKind5::FormResubmitted && !action.user_gesture {
        return NavDecision5 {
            outcome: NavOutcome5::Cancel,
            reason: DecisionReason5::ResubmissionNeedsGesture,
        };
    }
    NavDecision5 {
        outcome: NavOutcome5::Allow,
        reason: DecisionReason5::Allowed,
    }
}

/// One navigation response presented for a policy
/// decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavResponse5 {
    pub url: String,
    pub status: u16,
    pub mime_type: String,
    pub content_disposition: Option<String>,
    pub main_frame: bool,
}

/// Whether the web view can show a MIME type inline
/// (`WKNavigationResponse.canShowMIMEType`).
pub fn can_show_mime5(mime_type: &str) -> bool {
    let mime = mime_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        mime.as_str(),
        "text/html"
            | "text/plain"
            | "application/xhtml+xml"
            | "application/pdf"
            | "image/svg+xml"
            | "application/json"
            | "text/css"
            | "text/javascript"
            | "application/javascript"
    ) || mime.starts_with("image/")
        || mime.starts_with("audio/")
        || mime.starts_with("video/")
}

/// Decide policy for a navigation response, the way
/// `webView:decidePolicyForNavigationResponse:` does:
/// attachments and unshowable MIME types become
/// downloads, 204/205 responses cancel (no page
/// changes), everything else allows. Subframe responses
/// with unshowable types cancel instead of downloading,
/// since a download belongs to the main frame.
pub fn decide_response5(response: &NavResponse5) -> NavDecision5 {
    if response.status == 204 || response.status == 205 {
        return NavDecision5 {
            outcome: NavOutcome5::Cancel,
            reason: DecisionReason5::NoContent,
        };
    }
    let attachment = response
        .content_disposition
        .as_deref()
        .map(|d| d.trim_start().to_ascii_lowercase().starts_with("attachment"))
        .unwrap_or(false);
    if attachment {
        return NavDecision5 {
            outcome: if response.main_frame {
                NavOutcome5::Download
            } else {
                NavOutcome5::Cancel
            },
            reason: DecisionReason5::Attachment,
        };
    }
    if !can_show_mime5(&response.mime_type) {
        return NavDecision5 {
            outcome: if response.main_frame {
                NavOutcome5::Download
            } else {
                NavOutcome5::Cancel
            },
            reason: DecisionReason5::UnshowableMimeType,
        };
    }
    NavDecision5 {
        outcome: NavOutcome5::Allow,
        reason: DecisionReason5::Allowed,
    }
}

/// Counts decisions by outcome across a browsing
/// session.
#[derive(Debug, Clone, Default)]
pub struct PolicyLog5 {
    pub allowed: usize,
    pub cancelled: usize,
    pub downloads: usize,
    pub external: usize,
}

impl PolicyLog5 {
    pub fn record(&mut self, decision: NavDecision5) -> NavDecision5 {
        match decision.outcome {
            NavOutcome5::Allow => self.allowed += 1,
            NavOutcome5::Cancel => self.cancelled += 1,
            NavOutcome5::Download => self.downloads += 1,
            NavOutcome5::OpenExternal => self.external += 1,
        }
        decision
    }

    pub fn total(&self) -> usize {
        self.allowed + self.cancelled + self.downloads + self.external
    }
}

// ---------------------------------------------------------------------
// Cookie-store synchronization
// ---------------------------------------------------------------------

/// One cookie as the sync layer tracks it: the cookie,
/// the revision of the last write, and whether the last
/// write was a deletion (a tombstone, so the deletion
/// propagates instead of the cookie resurrecting from
/// the other store).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncCookie5 {
    pub cookie: HttpCookie,
    pub revision: u64,
    pub deleted: bool,
}

fn cookie_key5(cookie: &HttpCookie) -> (String, String, String) {
    (
        cookie.name.clone(),
        cookie.domain.to_ascii_lowercase(),
        cookie.path.clone(),
    )
}

/// What one `sync` pass moved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncReport5 {
    pub copied_to_web: usize,
    pub copied_to_native: usize,
    pub conflicts: usize,
    pub deletions: usize,
}

/// Two-way sync between the web view's cookie store and
/// the native cookie storage. Each side's records carry
/// revisions; the higher revision wins a conflict, a
/// tombstone at the winning revision deletes on both
/// sides, and equal revisions with different values are
/// conflicts the web side wins (the page wrote last in
/// practice). After a sync both stores hold the same
/// live cookies.
#[derive(Debug, Clone, Default)]
pub struct CookieSync5 {
    web: HashMap<(String, String, String), SyncCookie5>,
    native: HashMap<(String, String, String), SyncCookie5>,
    next_revision: u64,
}

impl CookieSync5 {
    pub fn new() -> Self {
        Self::default()
    }

    fn bump(&mut self) -> u64 {
        self.next_revision += 1;
        self.next_revision
    }

    /// Record a cookie written on the web side.
    pub fn web_set(&mut self, cookie: HttpCookie) {
        let revision = self.bump();
        self.web.insert(
            cookie_key5(&cookie),
            SyncCookie5 {
                cookie,
                revision,
                deleted: false,
            },
        );
    }

    /// Record a cookie written on the native side.
    pub fn native_set(&mut self, cookie: HttpCookie) {
        let revision = self.bump();
        self.native.insert(
            cookie_key5(&cookie),
            SyncCookie5 {
                cookie,
                revision,
                deleted: false,
            },
        );
    }

    pub fn web_delete(&mut self, name: &str, domain: &str, path: &str) {
        let revision = self.bump();
        let key = (
            name.to_string(),
            domain.to_ascii_lowercase(),
            path.to_string(),
        );
        let cookie = self
            .web
            .get(&key)
            .map(|r| r.cookie.clone())
            .unwrap_or_else(|| HttpCookie::new(name, "", domain));
        self.web.insert(
            key,
            SyncCookie5 {
                cookie,
                revision,
                deleted: true,
            },
        );
    }

    pub fn native_delete(&mut self, name: &str, domain: &str, path: &str) {
        let revision = self.bump();
        let key = (
            name.to_string(),
            domain.to_ascii_lowercase(),
            path.to_string(),
        );
        let cookie = self
            .native
            .get(&key)
            .map(|r| r.cookie.clone())
            .unwrap_or_else(|| HttpCookie::new(name, "", domain));
        self.native.insert(
            key,
            SyncCookie5 {
                cookie,
                revision,
                deleted: true,
            },
        );
    }

    /// Load the web side from a real `WKHTTPCookieStore`.
    pub fn load_from_web_store(&mut self, store: &WKHTTPCookieStore) {
        for cookie in store.get_all_cookies() {
            self.web_set(cookie);
        }
    }

    /// Load the native side from a real
    /// `HttpCookieStorage`.
    pub fn load_from_native_storage(&mut self, storage: &HttpCookieStorage) {
        for cookie in storage.all_cookies() {
            self.native_set(cookie.clone());
        }
    }

    /// Merge both sides. Returns what moved.
    pub fn sync(&mut self) -> SyncReport5 {
        let mut report = SyncReport5::default();
        let mut keys: Vec<(String, String, String)> =
            self.web.keys().chain(self.native.keys()).cloned().collect();
        keys.sort();
        keys.dedup();
        for key in keys {
            let web = self.web.get(&key).cloned();
            let native = self.native.get(&key).cloned();
            let winner = match (&web, &native) {
                (Some(w), Some(n)) => {
                    if w.revision > n.revision {
                        Some((w.clone(), true))
                    } else if n.revision > w.revision {
                        Some((n.clone(), false))
                    } else if w.cookie != n.cookie || w.deleted != n.deleted {
                        report.conflicts += 1;
                        Some((w.clone(), true))
                    } else {
                        Some((w.clone(), true))
                    }
                }
                (Some(w), None) => Some((w.clone(), true)),
                (None, Some(n)) => Some((n.clone(), false)),
                (None, None) => None,
            };
            let Some((winner, from_web)) = winner else {
                continue;
            };
            if winner.deleted {
                let had_live = web.as_ref().map(|r| !r.deleted).unwrap_or(false)
                    || native.as_ref().map(|r| !r.deleted).unwrap_or(false);
                if had_live {
                    report.deletions += 1;
                }
                self.web.insert(key.clone(), winner.clone());
                self.native.insert(key, winner);
                continue;
            }
            match (web, native) {
                (Some(w), Some(n)) if w.cookie == winner.cookie && n.cookie == winner.cookie => {}
                _ => {
                    if from_web {
                        report.copied_to_native += 1;
                    } else {
                        report.copied_to_web += 1;
                    }
                }
            }
            self.web.insert(key.clone(), winner.clone());
            self.native.insert(key, winner);
        }
        report
    }

    /// Live cookies on the web side after sync, sorted
    /// by key for determinism.
    pub fn web_cookies(&self) -> Vec<HttpCookie> {
        live_cookies5(&self.web)
    }

    pub fn native_cookies(&self) -> Vec<HttpCookie> {
        live_cookies5(&self.native)
    }

    /// Write the merged web side back into a real
    /// `WKHTTPCookieStore`: live cookies are set,
    /// tombstones delete.
    pub fn apply_to_web_store(&self, store: &mut WKHTTPCookieStore) {
        for record in self.web.values() {
            if record.deleted {
                store.delete_cookie(
                    &record.cookie.name,
                    &record.cookie.domain,
                    &record.cookie.path,
                );
            } else {
                store.set_cookie(record.cookie.clone());
            }
        }
    }

    /// Write the merged native side back into a real
    /// `HttpCookieStorage`.
    pub fn apply_to_native_storage(&self, storage: &mut HttpCookieStorage) {
        for record in self.native.values() {
            if record.deleted {
                storage.delete_cookie(
                    &record.cookie.name,
                    &record.cookie.domain,
                    &record.cookie.path,
                );
            } else {
                storage.set_cookie(record.cookie.clone());
            }
        }
    }
}

fn live_cookies5(
    side: &HashMap<(String, String, String), SyncCookie5>,
) -> Vec<HttpCookie> {
    let mut cookies: Vec<HttpCookie> = side
        .values()
        .filter(|r| !r.deleted)
        .map(|r| r.cookie.clone())
        .collect();
    cookies.sort_by(|a, b| cookie_key5(a).cmp(&cookie_key5(b)));
    cookies
}

// ---------------------------------------------------------------------
// Script message routing with origin policy
// ---------------------------------------------------------------------

/// Who may post to one script message handler.
#[derive(Debug, Clone, Default)]
pub struct HandlerPolicy5 {
    /// Allowed security origins; empty allows any. An
    /// entry starting "*." matches any subdomain of the
    /// rest, and the bare domain itself.
    pub allowed_origins: Vec<String>,
    pub main_frame_only: bool,
    pub max_body_bytes: Option<usize>,
}

/// One delivered script message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery5 {
    pub handler: String,
    pub origin: String,
    pub main_frame: bool,
    pub body_bytes: usize,
}

/// Routes `WKScriptMessage`s to named handlers under a
/// per-handler origin policy: the posting frame's
/// security origin must be allowed, main-frame-only
/// handlers refuse subframe posts, and oversized bodies
/// are refused. Refusals are recorded with their reason;
/// deliveries carry the handler's reply back to the
/// caller.
#[derive(Debug, Clone, Default)]
pub struct ScriptMessageRouter5 {
    handlers: HashMap<String, HandlerPolicy5>,
    replies: HashMap<String, String>,
    delivered: Vec<Delivery5>,
    refused: Vec<(String, String)>,
}

fn origin_allowed5(allowed: &[String], origin: &str) -> bool {
    if allowed.is_empty() {
        return true;
    }
    let origin = origin.to_ascii_lowercase();
    allowed.iter().any(|entry| {
        let entry = entry.to_ascii_lowercase();
        if let Some(domain) = entry.strip_prefix("*.") {
            origin == domain || origin.ends_with(&format!(".{domain}"))
        } else {
            origin == entry
        }
    })
}

impl ScriptMessageRouter5 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_handler(&mut self, name: &str, policy: HandlerPolicy5, reply: Option<&str>) {
        self.handlers.insert(name.to_string(), policy);
        if let Some(reply) = reply {
            self.replies.insert(name.to_string(), reply.to_string());
        }
    }

    pub fn remove_handler(&mut self, name: &str) -> bool {
        self.replies.remove(name);
        self.handlers.remove(name).is_some()
    }

    /// Post a message from `frame`. Returns the
    /// handler's reply when one is registered.
    pub fn post(
        &mut self,
        message: &WKScriptMessage,
        frame: &WKFrameInfo,
    ) -> Result<Option<String>, WebError> {
        let Some(policy) = self.handlers.get(&message.name).cloned() else {
            let reason = format!("no handler named {:?}", message.name);
            self.refused.push((message.name.clone(), reason.clone()));
            return Err(WebError::NavigationFailed(reason));
        };
        if policy.main_frame_only && !frame.main_frame {
            let reason = format!("handler {:?} accepts main-frame posts only", message.name);
            self.refused.push((message.name.clone(), reason.clone()));
            return Err(WebError::NavigationFailed(reason));
        }
        if !origin_allowed5(&policy.allowed_origins, &frame.security_origin) {
            let reason = format!(
                "origin {:?} may not post to {:?}",
                frame.security_origin, message.name
            );
            self.refused.push((message.name.clone(), reason.clone()));
            return Err(WebError::NavigationFailed(reason));
        }
        if let Some(max) = policy.max_body_bytes {
            if message.body.len() > max {
                let reason = format!(
                    "body of {} bytes exceeds the {max}-byte limit for {:?}",
                    message.body.len(),
                    message.name
                );
                self.refused.push((message.name.clone(), reason.clone()));
                return Err(WebError::NavigationFailed(reason));
            }
        }
        self.delivered.push(Delivery5 {
            handler: message.name.clone(),
            origin: frame.security_origin.clone(),
            main_frame: frame.main_frame,
            body_bytes: message.body.len(),
        });
        Ok(self.replies.get(&message.name).cloned())
    }

    pub fn delivered(&self) -> &[Delivery5] {
        &self.delivered
    }

    pub fn refused(&self) -> &[(String, String)] {
        &self.refused
    }

    pub fn delivery_count(&self, handler: &str) -> usize {
        self.delivered.iter().filter(|d| d.handler == handler).count()
    }
}

// ---------------------------------------------------------------------
// Back-forward list
// ---------------------------------------------------------------------

/// One `WKBackForwardListItem`: the page plus the state
/// restored when the user returns to it.
#[derive(Debug, Clone, PartialEq)]
pub struct BFItem5 {
    pub url: String,
    pub title: String,
    pub scroll_y: f64,
    pub form_state: Vec<(String, String)>,
}

impl BFItem5 {
    pub fn new(url: &str, title: &str) -> Self {
        Self {
            url: url.to_string(),
            title: title.to_string(),
            scroll_y: 0.0,
            form_state: Vec::new(),
        }
    }
}

/// The `WKBackForwardList`: back items, the current
/// item, and forward items. A new navigation truncates
/// the forward list; a server redirect replaces the
/// current item instead of pushing; capacity pruning
/// drops the oldest back items but never the current
/// one. Item state (scroll, form fields) is saved into
/// the item being left, the way the real list restores
/// it on return.
#[derive(Debug, Clone)]
pub struct BackForwardList5 {
    items: Vec<BFItem5>,
    current: Option<usize>,
    capacity: usize,
}

impl BackForwardList5 {
    pub fn new(capacity: usize) -> Self {
        Self {
            items: Vec::new(),
            current: None,
            capacity: capacity.max(1),
        }
    }

    pub fn current(&self) -> Option<&BFItem5> {
        self.current.and_then(|i| self.items.get(i))
    }

    pub fn current_index(&self) -> Option<usize> {
        self.current
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn can_go_back(&self) -> bool {
        self.current.map(|i| i > 0).unwrap_or(false)
    }

    pub fn can_go_forward(&self) -> bool {
        self.current
            .map(|i| i + 1 < self.items.len())
            .unwrap_or(false)
    }

    pub fn back_list(&self) -> &[BFItem5] {
        match self.current {
            Some(i) => &self.items[..i],
            None => &[],
        }
    }

    pub fn forward_list(&self) -> &[BFItem5] {
        match self.current {
            Some(i) => &self.items[i + 1..],
            None => &[],
        }
    }

    /// Save scroll and form state into the current item
    /// before leaving it.
    pub fn save_current_state(&mut self, scroll_y: f64, form_state: Vec<(String, String)>) {
        if let Some(item) = self.current.and_then(|i| self.items.get_mut(i)) {
            item.scroll_y = scroll_y;
            item.form_state = form_state;
        }
    }

    /// Navigate to a new page: forward items are
    /// truncated, the item is pushed, and capacity
    /// pruning drops the oldest back items.
    pub fn push(&mut self, item: BFItem5) {
        if let Some(i) = self.current {
            self.items.truncate(i + 1);
        }
        self.items.push(item);
        self.current = Some(self.items.len() - 1);
        while self.items.len() > self.capacity {
            self.items.remove(0);
            if let Some(i) = self.current {
                self.current = Some(i - 1);
            }
        }
    }

    /// A server redirect: the current item's URL is
    /// replaced, no new item is pushed.
    pub fn replace_current(&mut self, url: &str, title: &str) {
        match self.current.and_then(|i| self.items.get_mut(i)) {
            Some(item) => {
                item.url = url.to_string();
                item.title = title.to_string();
            }
            None => self.push(BFItem5::new(url, title)),
        }
    }

    pub fn go_back(&mut self) -> Option<&BFItem5> {
        let i = self.current?;
        if i == 0 {
            return None;
        }
        self.current = Some(i - 1);
        self.current()
    }

    pub fn go_forward(&mut self) -> Option<&BFItem5> {
        let i = self.current?;
        if i + 1 >= self.items.len() {
            return None;
        }
        self.current = Some(i + 1);
        self.current()
    }

    pub fn go_to(&mut self, index: usize) -> Result<&BFItem5, WebError> {
        if index >= self.items.len() {
            return Err(WebError::NavigationFailed(format!(
                "back-forward index {index} is outside 0..{}",
                self.items.len()
            )));
        }
        self.current = Some(index);
        Ok(self.current().expect("index checked"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(kind: NavKind5, url: &str) -> NavAction5 {
        NavAction5 {
            kind,
            url: url.to_string(),
            method: "GET".into(),
            main_frame: true,
            target_frame: Some("_self".into()),
            user_gesture: true,
        }
    }

    #[test]
    fn action_policy_schemes_windows_and_resubmission() {
        let policy = NavPolicy5::default();
        let d = decide_action5(&policy, &action(NavKind5::LinkActivated, "https://a.example/"));
        assert_eq!(d.outcome, NavOutcome5::Allow);
        // tel: from a gestured main-frame link opens
        // externally.
        let d = decide_action5(&policy, &action(NavKind5::LinkActivated, "tel:+15551234"));
        assert_eq!(d.outcome, NavOutcome5::OpenExternal);
        // The same scheme from a subframe cancels.
        let mut sub = action(NavKind5::LinkActivated, "tel:+15551234");
        sub.main_frame = false;
        assert_eq!(decide_action5(&policy, &sub).outcome, NavOutcome5::Cancel);
        // An unknown scheme cancels even with a gesture.
        let d = decide_action5(&policy, &action(NavKind5::LinkActivated, "weird://x"));
        assert_eq!(d.outcome, NavOutcome5::Cancel);
        assert_eq!(d.reason, DecisionReason5::UnsupportedScheme);
        // New windows cancel while blocked.
        let mut blocked = NavPolicy5::default();
        blocked.block_new_windows = true;
        let mut blank = action(NavKind5::LinkActivated, "https://a.example/");
        blank.target_frame = None;
        let d = decide_action5(&blocked, &blank);
        assert_eq!(d.outcome, NavOutcome5::Cancel);
        assert_eq!(d.reason, DecisionReason5::NewWindowBlocked);
        assert_eq!(decide_action5(&policy, &blank).outcome, NavOutcome5::Allow);
        // A resubmission needs a gesture.
        let mut resub = action(NavKind5::FormResubmitted, "https://a.example/submit");
        resub.user_gesture = false;
        assert_eq!(
            decide_action5(&policy, &resub).reason,
            DecisionReason5::ResubmissionNeedsGesture
        );
        resub.user_gesture = true;
        assert_eq!(decide_action5(&policy, &resub).outcome, NavOutcome5::Allow);
    }

    #[test]
    fn response_policy_downloads_and_no_content() {
        let html = NavResponse5 {
            url: "https://a.example/".into(),
            status: 200,
            mime_type: "text/html; charset=utf-8".into(),
            content_disposition: None,
            main_frame: true,
        };
        assert_eq!(decide_response5(&html).outcome, NavOutcome5::Allow);
        let mut attachment = html.clone();
        attachment.content_disposition = Some("attachment; filename=\"x.zip\"".into());
        let d = decide_response5(&attachment);
        assert_eq!(d.outcome, NavOutcome5::Download);
        assert_eq!(d.reason, DecisionReason5::Attachment);
        attachment.main_frame = false;
        assert_eq!(decide_response5(&attachment).outcome, NavOutcome5::Cancel);
        let mut zip = html.clone();
        zip.mime_type = "application/zip".into();
        assert_eq!(decide_response5(&zip).outcome, NavOutcome5::Download);
        let mut no_content = html.clone();
        no_content.status = 204;
        let d = decide_response5(&no_content);
        assert_eq!(d.outcome, NavOutcome5::Cancel);
        assert_eq!(d.reason, DecisionReason5::NoContent);
        assert!(can_show_mime5("image/png"));
        assert!(can_show_mime5("application/pdf"));
        assert!(!can_show_mime5("application/octet-stream"));
    }

    fn cookie(name: &str, value: &str) -> HttpCookie {
        HttpCookie::new(name, value, "example.com")
    }

    #[test]
    fn cookie_sync_copies_conflicts_and_tombstones() {
        let mut sync = CookieSync5::new();
        sync.web_set(cookie("a", "web"));
        sync.native_set(cookie("b", "native"));
        let report = sync.sync();
        assert_eq!(report.copied_to_native, 1);
        assert_eq!(report.copied_to_web, 1);
        assert_eq!(sync.web_cookies().len(), 2);
        assert_eq!(sync.native_cookies().len(), 2);
        // A newer native write wins the next sync.
        sync.native_set(cookie("a", "native-new"));
        let report = sync.sync();
        assert_eq!(report.copied_to_web, 1);
        let a = sync
            .web_cookies()
            .into_iter()
            .find(|c| c.name == "a")
            .unwrap();
        assert_eq!(a.value, "native-new");
        // A web deletion propagates and does not
        // resurrect.
        sync.web_delete("a", "example.com", "/");
        let report = sync.sync();
        assert_eq!(report.deletions, 1);
        assert!(sync.web_cookies().iter().all(|c| c.name != "a"));
        assert!(sync.native_cookies().iter().all(|c| c.name != "a"));
        let report = sync.sync();
        assert_eq!(report.deletions, 0);
        assert_eq!(sync.web_cookies().len(), 1);
    }

    #[test]
    fn cookie_sync_bridges_real_stores() {
        let mut web_store = WKHTTPCookieStore::new();
        web_store.set_cookie(cookie("from-web", "1"));
        let mut native_storage = HttpCookieStorage::new();
        native_storage.set_cookie(cookie("from-native", "2"));
        let mut sync = CookieSync5::new();
        sync.load_from_web_store(&web_store);
        sync.load_from_native_storage(&native_storage);
        sync.sync();
        sync.apply_to_web_store(&mut web_store);
        sync.apply_to_native_storage(&mut native_storage);
        assert_eq!(web_store.count(), 2);
        assert_eq!(native_storage.all_cookies().len(), 2);
    }

    fn frame(origin: &str, main_frame: bool) -> WKFrameInfo {
        WKFrameInfo {
            main_frame,
            url: format!("{origin}/page"),
            security_origin: origin.to_string(),
            request_url: format!("{origin}/page"),
        }
    }

    #[test]
    fn script_router_origin_and_frame_policy() {
        let mut router = ScriptMessageRouter5::new();
        router.add_handler(
            "pay",
            HandlerPolicy5 {
                allowed_origins: vec!["*.example.com".into()],
                main_frame_only: true,
                max_body_bytes: Some(16),
            },
            Some("ok"),
        );
        let msg = |body: &str| WKScriptMessage {
            name: "pay".into(),
            body: body.to_string(),
        };
        // Subdomain of an allowed wildcard, main frame:
        // delivered with the reply.
        let reply = router.post(&msg("{}"), &frame("https://shop.example.com", true));
        assert_eq!(reply.unwrap(), Some("ok".to_string()));
        // Subframe post refused.
        assert!(router
            .post(&msg("{}"), &frame("https://shop.example.com", false))
            .is_err());
        // Foreign origin refused.
        assert!(router
            .post(&msg("{}"), &frame("https://evil.test", true))
            .is_err());
        // Oversized body refused.
        assert!(router
            .post(&msg(&"x".repeat(17)), &frame("https://example.com", true))
            .is_err());
        // Unknown handler refused.
        let unknown = WKScriptMessage {
            name: "nope".into(),
            body: String::new(),
        };
        assert!(router
            .post(&unknown, &frame("https://example.com", true))
            .is_err());
        assert_eq!(router.delivery_count("pay"), 1);
        assert_eq!(router.refused().len(), 4);
    }

    #[test]
    fn back_forward_list_state_truncation_and_pruning() {
        let mut list = BackForwardList5::new(3);
        list.push(BFItem5::new("https://a.example/1", "One"));
        list.save_current_state(120.0, vec![("q".into(), "rust".into())]);
        list.push(BFItem5::new("https://a.example/2", "Two"));
        list.push(BFItem5::new("https://a.example/3", "Three"));
        assert_eq!(list.back_list().len(), 2);
        // Going back restores the saved state.
        let back = list.go_back().unwrap().clone();
        assert_eq!(back.url, "https://a.example/2");
        let back = list.go_back().unwrap().clone();
        assert_eq!(back.scroll_y, 120.0);
        assert_eq!(back.form_state, vec![("q".to_string(), "rust".to_string())]);
        assert!(!list.can_go_back());
        assert!(list.can_go_forward());
        // A new navigation from here truncates the
        // forward list.
        list.push(BFItem5::new("https://a.example/4", "Four"));
        assert_eq!(list.len(), 2);
        assert!(!list.can_go_forward());
        // Redirect replaces instead of pushing.
        list.replace_current("https://a.example/4-final", "Four Final");
        assert_eq!(list.len(), 2);
        assert_eq!(list.current().unwrap().url, "https://a.example/4-final");
        // Capacity prunes the oldest back item.
        list.push(BFItem5::new("https://a.example/5", "Five"));
        list.push(BFItem5::new("https://a.example/6", "Six"));
        assert_eq!(list.len(), 3);
        assert_eq!(list.back_list()[0].url, "https://a.example/4-final");
        // go_to validates the index.
        assert!(list.go_to(3).is_err());
        assert_eq!(list.go_to(0).unwrap().url, "https://a.example/4-final");
    }
}
