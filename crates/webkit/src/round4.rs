//! WebKit round 4 (Milestone 75): navigation state machine over
//! the real networking stack, script-message reply ordering,
//! content rule list compilation, and snapshot history.
//!
//! * [`NavigationMachine4`] drives a [`WKWebView`] through the
//!   provisional → committed → finished/failed states over the
//!   real `UrlSession` transport. It follows server redirects
//!   hop by hop (recording each one), consults a policy closure
//!   before every hop, supports `stop` during the provisional
//!   phase, and leaves the previous page current when a
//!   navigation fails. Cookies are attached from and stored to
//!   the view's cookie jar on every hop.
//! * [`ReplyRouter4`] delivers script messages posted by real
//!   JavaScript in posting order and correlates replies by
//!   sequence number. A handler may defer its reply; ordered
//!   replies surface only as a completed prefix, so a late reply
//!   never overtakes an earlier one.
//! * [`CompiledRuleList4`] compiles content rules (glob URL
//!   filters, resource types, load types, if/unless-domain
//!   conditions, ignore-previous-rules) into segment matchers.
//!   For rule sets without the round-4 conditions its decisions
//!   match `WKContentRuleList::evaluate` exactly; a test proves
//!   the equivalence over a corpus.
//! * [`SnapshotHistory4`] keeps a back/forward list of real page
//!   snapshots (URL, title, HTML, scroll offset, content hash).
//!   Back and forward restore from the snapshot without touching
//!   the transport; a byte budget evicts the oldest back entries
//!   first and never the current page.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use networking::{HttpCookie, HttpMethod, Url, UrlRequest, UrlSession};

use crate::content_rules::{ContentRule, ContentRuleAction, WKContentRuleList};
use crate::{NavigationPolicy, WebError, WKWebView, WKWebViewConfiguration};

// ---------------------------------------------------------------------
// Navigation state machine
// ---------------------------------------------------------------------

/// The phase of the current navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavState4 {
    Idle,
    Provisional,
    Committed,
    Finished,
    Failed,
}

/// One recorded navigation event, in firing order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavEvent4 {
    Started(String),
    Redirect { from: String, to: String, status: u16 },
    Committed(String),
    Finished(String),
    Failed(String, String),
    Stopped(String),
}

/// A navigation controller over a real web view and the real
/// networking stack. `begin` starts a provisional navigation
/// (policy checked, nothing fetched); `pump` performs the fetch,
/// following redirects; `stop` cancels a provisional navigation
/// before it fetches.
pub struct NavigationMachine4 {
    view: WKWebView,
    state: NavState4,
    events: Vec<NavEvent4>,
    progress_log: Vec<f64>,
    pending: Option<UrlRequest>,
    navigation_id: u32,
    max_redirects: usize,
    policy: Box<dyn Fn(&str) -> NavigationPolicy>,
}

impl NavigationMachine4 {
    pub fn new(configuration: WKWebViewConfiguration) -> Self {
        Self {
            view: WKWebView::new(configuration),
            state: NavState4::Idle,
            events: Vec::new(),
            progress_log: Vec::new(),
            pending: None,
            navigation_id: 0,
            max_redirects: 10,
            policy: Box::new(|_| NavigationPolicy::Allow),
        }
    }

    pub fn set_policy(&mut self, policy: Box<dyn Fn(&str) -> NavigationPolicy>) {
        self.policy = policy;
    }

    pub fn set_max_redirects(&mut self, max: usize) {
        self.max_redirects = max;
    }

    pub fn state(&self) -> NavState4 {
        self.state
    }

    pub fn events(&self) -> &[NavEvent4] {
        &self.events
    }

    pub fn progress_log(&self) -> &[f64] {
        &self.progress_log
    }

    pub fn navigation_id(&self) -> u32 {
        self.navigation_id
    }

    pub fn view(&self) -> &WKWebView {
        &self.view
    }

    pub fn view_mut(&mut self) -> &mut WKWebView {
        &mut self.view
    }

    fn request_url_string(request: &UrlRequest) -> String {
        format!(
            "{}://{}:{}{}",
            request.url.scheme,
            request.url.host,
            request.url.port,
            request.url.request_target()
        )
    }

    /// Start a provisional navigation. The policy closure is
    /// consulted first; a cancel fails the navigation before any
    /// fetch. Starting while another navigation is provisional
    /// or committed is an error.
    pub fn begin(&mut self, request: UrlRequest) -> Result<u32, WebError> {
        if matches!(self.state, NavState4::Provisional | NavState4::Committed) {
            return Err(WebError::NavigationFailed(
                "a navigation is already in progress".to_string(),
            ));
        }
        let url = Self::request_url_string(&request);
        self.navigation_id += 1;
        self.events.push(NavEvent4::Started(url.clone()));
        self.progress_log.push(0.0);
        if (self.policy)(&url) == NavigationPolicy::Cancel {
            let error = WebError::NavigationFailed(format!(
                "navigation to {url} cancelled by policy"
            ));
            self.events
                .push(NavEvent4::Failed(url, error.to_string()));
            self.state = NavState4::Failed;
            return Err(error);
        }
        self.pending = Some(request);
        self.state = NavState4::Provisional;
        Ok(self.navigation_id)
    }

    /// Cancel a provisional navigation. Returns false when there
    /// is nothing provisional to stop.
    pub fn stop(&mut self) -> bool {
        if self.state != NavState4::Provisional {
            return false;
        }
        if let Some(request) = self.pending.take() {
            let url = Self::request_url_string(&request);
            self.events.push(NavEvent4::Stopped(url));
        }
        self.state = NavState4::Failed;
        true
    }

    fn fail(&mut self, url: &str, error: WebError) -> WebError {
        self.events
            .push(NavEvent4::Failed(url.to_string(), error.to_string()));
        self.state = NavState4::Failed;
        self.pending = None;
        error
    }

    /// Perform the provisional navigation's fetch, following
    /// redirects hop by hop. On a 2xx the page commits into the
    /// view and the navigation finishes; on any failure the
    /// previous page stays current.
    pub fn pump(&mut self, session: &UrlSession) -> Result<NavState4, WebError> {
        let mut request = match self.pending.take() {
            Some(request) => request,
            None => {
                return Err(WebError::NavigationFailed(
                    "no provisional navigation to pump".to_string(),
                ))
            }
        };
        let mut hops = 0usize;
        loop {
            let url = Self::request_url_string(&request);
            if let Some(cookie_header) = self.view.cookie_storage().header_value_for_url(&request.url)
            {
                request = request.with_header("Cookie", &cookie_header);
            }
            let response = match session.data_task(&request) {
                Ok(response) => response,
                Err(e) => return Err(self.fail(&url, WebError::LoadFailed(e))),
            };
            for (name, value) in &response.headers {
                if name.eq_ignore_ascii_case("set-cookie") {
                    if let Some(cookie) = HttpCookie::parse_set_cookie(value, &request.url, 0) {
                        self.view.set_cookie(cookie);
                    }
                }
            }
            if (300..400).contains(&response.status) {
                let location = match response.header("Location") {
                    Some(location) => location.to_string(),
                    None => {
                        return Err(self.fail(
                            &url,
                            WebError::NavigationFailed(format!(
                                "HTTP {} without Location for {url}",
                                response.status
                            )),
                        ))
                    }
                };
                hops += 1;
                if hops > self.max_redirects {
                    return Err(self.fail(
                        &url,
                        WebError::NavigationFailed(format!(
                            "too many redirects (>{}) for {url}",
                            self.max_redirects
                        )),
                    ));
                }
                let next_url = match resolve_location4(&request.url, &location) {
                    Some(next) => next,
                    None => {
                        return Err(self.fail(
                            &url,
                            WebError::NavigationFailed(format!(
                                "bad redirect Location {location} for {url}"
                            )),
                        ))
                    }
                };
                let next_string = format!(
                    "{}://{}:{}{}",
                    next_url.scheme,
                    next_url.host,
                    next_url.port,
                    next_url.request_target()
                );
                self.events.push(NavEvent4::Redirect {
                    from: url.clone(),
                    to: next_string.clone(),
                    status: response.status,
                });
                if (self.policy)(&next_string) == NavigationPolicy::Cancel {
                    return Err(self.fail(
                        &next_string,
                        WebError::NavigationFailed(format!(
                            "navigation to {next_string} cancelled by policy"
                        )),
                    ));
                }
                request = redirect_request4(&request, next_url, response.status);
                continue;
            }
            if !(200..300).contains(&response.status) {
                return Err(self.fail(
                    &url,
                    WebError::NavigationFailed(format!(
                        "HTTP {} for {url}",
                        response.status
                    )),
                ));
            }
            self.state = NavState4::Committed;
            self.events.push(NavEvent4::Committed(url.clone()));
            self.progress_log.push(0.5);
            let html = response.body_string().unwrap_or_default();
            self.view.load_html_string(&html, Some(&url));
            self.state = NavState4::Finished;
            self.events.push(NavEvent4::Finished(url));
            self.progress_log.push(1.0);
            return Ok(self.state);
        }
    }

    /// `begin` + `pump` in one call.
    pub fn navigate(
        &mut self,
        session: &UrlSession,
        request: UrlRequest,
    ) -> Result<NavState4, WebError> {
        self.begin(request)?;
        self.pump(session)
    }
}

/// Resolve a redirect `Location` against the request URL:
/// absolute, root-relative, or directory-relative.
fn resolve_location4(base: &Url, location: &str) -> Option<Url> {
    if location.contains("://") {
        return Url::parse(location).ok();
    }
    let mut next = base.clone();
    if let Some(path) = location.strip_prefix('/') {
        next.path = format!("/{path}");
        next.query = None;
        return Some(next);
    }
    let dir_end = base.path.rfind('/')?;
    next.path = format!("{}{}", &base.path[..=dir_end], location);
    next.query = None;
    Some(next)
}

/// The follow-up request for a redirect hop: 303 always becomes
/// GET; 301/302 turn POST into GET; 307/308 keep method and body.
fn redirect_request4(request: &UrlRequest, url: Url, status: u16) -> UrlRequest {
    let keep_body = matches!(status, 307 | 308);
    let mut next = request.clone();
    next.url = url;
    if !keep_body && request.method != HttpMethod::Get {
        next.method = HttpMethod::Get;
        next.body = Vec::new();
    }
    next
}

// ---------------------------------------------------------------------
// Script message reply routing
// ---------------------------------------------------------------------

/// What a handler answers to a script message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply4 {
    /// Answer immediately.
    Now(String),
    /// Answer later, by completing the token.
    Later(u64),
    /// No reply.
    None,
}

/// One delivered (or undeliverable) script message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery4 {
    pub seq: u64,
    pub name: String,
    pub body: String,
    /// True when a router handler existed at delivery time.
    pub delivered: bool,
    /// True when the reply question is settled (answered now,
    /// answered later and completed, no reply, or undeliverable).
    pub resolved: bool,
    pub reply: Option<String>,
}

/// Delivers script messages posted by JavaScript in posting
/// order and correlates replies by sequence number. Ordered
/// replies surface only as a completed prefix: a deferred reply
/// holds back every later reply until it completes.
pub struct ReplyRouter4 {
    view: WKWebView,
    handlers: HashMap<String, Box<dyn FnMut(&str) -> Reply4>>,
    recorded: Rc<RefCell<Vec<(String, String)>>>,
    deliveries: Vec<Delivery4>,
    next_seq: u64,
    pending_tokens: HashMap<u64, usize>,
}

impl ReplyRouter4 {
    pub fn new(configuration: WKWebViewConfiguration) -> Self {
        Self {
            view: WKWebView::new(configuration),
            handlers: HashMap::new(),
            recorded: Rc::new(RefCell::new(Vec::new())),
            deliveries: Vec::new(),
            next_seq: 0,
            pending_tokens: HashMap::new(),
        }
    }

    /// Register a handler and wire
    /// `window.webkit.messageHandlers.<name>.postMessage` in the
    /// view's JS context.
    pub fn register<F: FnMut(&str) -> Reply4 + 'static>(&mut self, name: &str, handler: F) {
        let recorded = Rc::clone(&self.recorded);
        let wire_name = name.to_string();
        self.view.add_script_message_handler(
            name,
            Box::new(move |message| {
                recorded
                    .borrow_mut()
                    .push((wire_name.clone(), message.body.clone()));
                None
            }),
        );
        self.handlers.insert(name.to_string(), Box::new(handler));
    }

    /// Remove a router handler. The JS wiring stays, so messages
    /// posted afterwards are recorded as undeliverable.
    pub fn unregister(&mut self, name: &str) -> bool {
        self.handlers.remove(name).is_some()
    }

    pub fn view(&self) -> &WKWebView {
        &self.view
    }

    pub fn view_mut(&mut self) -> &mut WKWebView {
        &mut self.view
    }

    pub fn deliveries(&self) -> &[Delivery4] {
        &self.deliveries
    }

    /// Evaluate a script, then deliver everything it posted.
    pub fn post_script(&mut self, script: &str) -> Result<(), WebError> {
        self.view.evaluate_javascript(script)?;
        self.pump();
        Ok(())
    }

    /// Deliver every message JavaScript has posted since the
    /// last pump, in posting order. Returns the new deliveries.
    pub fn pump(&mut self) -> Vec<Delivery4> {
        self.view.drain_script_messages();
        let posted: Vec<(String, String)> = self.recorded.borrow_mut().drain(..).collect();
        let mut fresh = Vec::with_capacity(posted.len());
        for (name, body) in posted {
            let seq = self.next_seq;
            self.next_seq += 1;
            let delivery = match self.handlers.get_mut(&name) {
                Some(handler) => match handler(&body) {
                    Reply4::Now(reply) => Delivery4 {
                        seq,
                        name,
                        body,
                        delivered: true,
                        resolved: true,
                        reply: Some(reply),
                    },
                    Reply4::Later(token) => {
                        self.pending_tokens.insert(token, self.deliveries.len() + fresh.len());
                        Delivery4 {
                            seq,
                            name,
                            body,
                            delivered: true,
                            resolved: false,
                            reply: None,
                        }
                    }
                    Reply4::None => Delivery4 {
                        seq,
                        name,
                        body,
                        delivered: true,
                        resolved: true,
                        reply: None,
                    },
                },
                None => Delivery4 {
                    seq,
                    name,
                    body,
                    delivered: false,
                    resolved: true,
                    reply: None,
                },
            };
            fresh.push(delivery);
        }
        self.deliveries.extend(fresh.iter().cloned());
        fresh
    }

    /// Complete a deferred reply. Returns false for an unknown
    /// or already-completed token.
    pub fn complete(&mut self, token: u64, reply: &str) -> bool {
        let Some(index) = self.pending_tokens.remove(&token) else {
            return false;
        };
        let Some(delivery) = self.deliveries.get_mut(index) else {
            return false;
        };
        delivery.resolved = true;
        delivery.reply = Some(reply.to_string());
        true
    }

    /// The replies that may surface now, in sequence order: the
    /// longest prefix of deliveries whose reply question is
    /// settled, keeping only those with an actual reply.
    pub fn ordered_replies(&self) -> Vec<(u64, String)> {
        let mut out = Vec::new();
        for delivery in &self.deliveries {
            if !delivery.resolved {
                break;
            }
            if let Some(reply) = &delivery.reply {
                out.push((delivery.seq, reply.clone()));
            }
        }
        out
    }

    /// Whether every delivery's reply question is settled.
    pub fn all_resolved(&self) -> bool {
        self.deliveries.iter().all(|d| d.resolved)
    }
}

// ---------------------------------------------------------------------
// Compiled content rule lists
// ---------------------------------------------------------------------

/// What a matching round-4 rule does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleAction4 {
    Block,
    BlockCookies,
    Allow,
    /// Discard every decision made by earlier rules and keep
    /// evaluating. Never returned as a final decision.
    IgnorePreviousRules,
}

/// Whether a load is first-party or third-party relative to the
/// main document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadType4 {
    FirstParty,
    ThirdParty,
}

/// One round-4 content rule. Empty condition lists match
/// everything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule4 {
    pub url_filter: String,
    pub resource_types: Vec<String>,
    pub load_types: Vec<LoadType4>,
    pub if_domain: Vec<String>,
    pub unless_domain: Vec<String>,
    pub action: RuleAction4,
}

impl Rule4 {
    pub fn new(url_filter: &str, action: RuleAction4) -> Self {
        Self {
            url_filter: url_filter.to_string(),
            resource_types: Vec::new(),
            load_types: Vec::new(),
            if_domain: Vec::new(),
            unless_domain: Vec::new(),
            action,
        }
    }

    pub fn for_resource_type(mut self, resource_type: &str) -> Self {
        self.resource_types.push(resource_type.to_string());
        self
    }

    pub fn for_load_type(mut self, load_type: LoadType4) -> Self {
        self.load_types.push(load_type);
        self
    }

    pub fn if_domain(mut self, domain: &str) -> Self {
        self.if_domain.push(domain.to_string());
        self
    }

    pub fn unless_domain(mut self, domain: &str) -> Self {
        self.unless_domain.push(domain.to_string());
        self
    }
}

/// A glob compiled into literal segments separated by stars.
#[derive(Debug, Clone)]
struct CompiledGlob4 {
    /// Literal runs between stars, in order. An empty first run
    /// means the pattern starts with a star; an empty last run
    /// means it ends with one.
    segments: Vec<String>,
}

impl CompiledGlob4 {
    fn compile(pattern: &str) -> Self {
        let mut segments = Vec::new();
        let mut current = String::new();
        let mut chars = pattern.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '*' {
                while chars.peek() == Some(&'*') {
                    chars.next();
                }
                segments.push(std::mem::take(&mut current));
            } else {
                current.push(c);
            }
        }
        segments.push(current);
        Self { segments }
    }

    fn matches(&self, text: &str) -> bool {
        let mut pos = 0usize;
        let last = self.segments.len() - 1;
        for (index, segment) in self.segments.iter().enumerate() {
            if segment.is_empty() {
                continue;
            }
            if index == 0 {
                // Anchored prefix.
                if !text[pos..].starts_with(segment.as_str()) {
                    return false;
                }
                pos += segment.len();
            } else if index == last {
                // Anchored suffix, after everything consumed so far.
                return text.len() >= pos + segment.len() && text.ends_with(segment.as_str());
            } else {
                match text[pos..].find(segment.as_str()) {
                    Some(found) => pos += found + segment.len(),
                    None => return false,
                }
            }
        }
        // No anchored suffix: the pattern ended with a star (or
        // was a single literal, handled by the index-0 arm when
        // it is also the last segment).
        if self.segments.len() == 1 {
            return pos == text.len();
        }
        true
    }
}

struct CompiledRule4 {
    glob: CompiledGlob4,
    rule: Rule4,
}

/// A compiled round-4 rule list. Evaluation is in rule order:
/// the first matching rule decides, except that a matching
/// ignore-previous-rules rule resets the decision to Allow and
/// evaluation continues with the rules after it.
pub struct CompiledRuleList4 {
    rules: Vec<CompiledRule4>,
}

impl CompiledRuleList4 {
    pub fn compile(rules: Vec<Rule4>) -> Result<Self, WebError> {
        for rule in &rules {
            if rule.url_filter.is_empty() {
                return Err(WebError::NavigationFailed(
                    "content rule filter must not be empty".to_string(),
                ));
            }
            for domain in rule.if_domain.iter().chain(rule.unless_domain.iter()) {
                if domain.is_empty() || domain.contains("://") || domain.contains('/') {
                    return Err(WebError::NavigationFailed(format!(
                        "invalid rule domain {domain}"
                    )));
                }
            }
        }
        Ok(Self {
            rules: rules
                .into_iter()
                .map(|rule| CompiledRule4 {
                    glob: CompiledGlob4::compile(&rule.url_filter),
                    rule,
                })
                .collect(),
        })
    }

    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    fn rule_matches(rule: &CompiledRule4, url: &str, resource_type: &str, load_type: LoadType4) -> bool {
        let r = &rule.rule;
        if !r.resource_types.is_empty() && !r.resource_types.iter().any(|t| t == resource_type) {
            return false;
        }
        if !r.load_types.is_empty() && !r.load_types.contains(&load_type) {
            return false;
        }
        if !r.if_domain.is_empty() || !r.unless_domain.is_empty() {
            let host = Url::parse(url).map(|u| u.host).unwrap_or_default();
            if !r.if_domain.is_empty() && !r.if_domain.iter().any(|d| domain_suffix4(d, &host)) {
                return false;
            }
            if r.unless_domain.iter().any(|d| domain_suffix4(d, &host)) {
                return false;
            }
        }
        rule.glob.matches(url)
    }

    /// The decision for a load: the first matching rule after
    /// the last matching ignore-previous-rules rule decides.
    /// An ignore-previous-rules match discards every decision
    /// made by rules before it, so evaluation cannot stop at
    /// the first block. Allow when nothing decides.
    pub fn evaluate(&self, url: &str, resource_type: &str, load_type: LoadType4) -> RuleAction4 {
        let mut decision = RuleAction4::Allow;
        let mut decided = false;
        for rule in &self.rules {
            if !Self::rule_matches(rule, url, resource_type, load_type) {
                continue;
            }
            match rule.rule.action {
                RuleAction4::IgnorePreviousRules => {
                    decision = RuleAction4::Allow;
                    decided = false;
                }
                action => {
                    if !decided {
                        decision = action;
                        decided = true;
                    }
                }
            }
        }
        decision
    }
}

/// `domain` matches `host` exactly or as a parent domain.
fn domain_suffix4(domain: &str, host: &str) -> bool {
    let domain = domain.trim_start_matches('.').to_lowercase();
    let host = host.to_lowercase();
    host == domain || host.ends_with(&format!(".{domain}"))
}

/// Convert a round-4 rule set with no round-4 conditions into
/// the reference `WKContentRuleList` form, for equivalence
/// checks. Returns None when a rule uses a round-4 condition.
pub fn reference_rule_list4(rules: &[Rule4]) -> Option<WKContentRuleList> {
    let mut converted = Vec::with_capacity(rules.len());
    for rule in rules {
        if !rule.load_types.is_empty()
            || !rule.if_domain.is_empty()
            || !rule.unless_domain.is_empty()
            || rule.resource_types.len() > 1
            || rule.action == RuleAction4::IgnorePreviousRules
        {
            return None;
        }
        let action = match rule.action {
            RuleAction4::Block => ContentRuleAction::Block,
            RuleAction4::BlockCookies => ContentRuleAction::BlockCookies,
            RuleAction4::Allow => ContentRuleAction::Allow,
            RuleAction4::IgnorePreviousRules => return None,
        };
        let mut content_rule = ContentRule::new(&rule.url_filter, action);
        if let Some(resource_type) = rule.resource_types.first() {
            content_rule = content_rule.for_resource_type(resource_type);
        }
        converted.push(content_rule);
    }
    WKContentRuleList::new("round4-reference", converted).ok()
}

// ---------------------------------------------------------------------
// Snapshot history
// ---------------------------------------------------------------------

/// FNV-1a 64-bit hash, for snapshot integrity.
fn fnv1a4(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// One page snapshot in the history list.
#[derive(Debug, Clone, PartialEq)]
pub struct PageSnapshot4 {
    pub url: String,
    pub title: String,
    pub html: String,
    pub scroll_y: f64,
    pub hash: u64,
}

impl PageSnapshot4 {
    fn capture(url: &str, title: &str, html: &str) -> Self {
        Self {
            url: url.to_string(),
            title: title.to_string(),
            html: html.to_string(),
            scroll_y: 0.0,
            hash: fnv1a4(html.as_bytes()),
        }
    }

    fn verify(&self) -> bool {
        self.hash == fnv1a4(self.html.as_bytes())
    }
}

/// A back/forward list of page snapshots over a real web view.
/// Navigations go through the view's real load path; back and
/// forward restore snapshots without touching the transport. A
/// byte budget evicts the oldest back entries first, then the
/// oldest forward entries, and never the current page.
pub struct SnapshotHistory4 {
    view: WKWebView,
    back: Vec<PageSnapshot4>,
    current: Option<PageSnapshot4>,
    forward: Vec<PageSnapshot4>,
    byte_budget: usize,
}

impl SnapshotHistory4 {
    pub fn new(configuration: WKWebViewConfiguration, byte_budget: usize) -> Self {
        Self {
            view: WKWebView::new(configuration),
            back: Vec::new(),
            current: None,
            forward: Vec::new(),
            byte_budget,
        }
    }

    pub fn view(&self) -> &WKWebView {
        &self.view
    }

    pub fn current(&self) -> Option<&PageSnapshot4> {
        self.current.as_ref()
    }

    pub fn back_len(&self) -> usize {
        self.back.len()
    }

    pub fn forward_len(&self) -> usize {
        self.forward.len()
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// Total snapshot bytes across back, current, and forward.
    pub fn total_bytes(&self) -> usize {
        let current = self.current.as_ref().map(|s| s.html.len()).unwrap_or(0);
        current
            + self.back.iter().map(|s| s.html.len()).sum::<usize>()
            + self.forward.iter().map(|s| s.html.len()).sum::<usize>()
    }

    /// Record the current page's scroll offset.
    pub fn set_scroll(&mut self, y: f64) {
        if let Some(current) = self.current.as_mut() {
            current.scroll_y = y;
        }
    }

    fn capture_current(&mut self) {
        let url = self.view.url().unwrap_or_default().to_string();
        let title = self.view.title().to_string();
        let html = self.view.html().to_string();
        self.current = Some(PageSnapshot4::capture(&url, &title, &html));
    }

    fn enforce_budget(&mut self) {
        while self.total_bytes() > self.byte_budget {
            if !self.back.is_empty() {
                self.back.remove(0);
            } else if !self.forward.is_empty() {
                self.forward.remove(0);
            } else {
                break;
            }
        }
    }

    /// Navigate to a request through the view's real load path
    /// and snapshot the result. A failed navigation changes
    /// nothing in the history.
    pub fn navigate(
        &mut self,
        session: &UrlSession,
        request: &UrlRequest,
    ) -> Result<(), WebError> {
        self.view.load_request(session, request)?;
        if let Some(previous) = self.current.take() {
            self.back.push(previous);
        }
        self.forward.clear();
        self.capture_current();
        self.enforce_budget();
        Ok(())
    }

    fn restore(&mut self, snapshot: PageSnapshot4) -> Result<(), WebError> {
        if !snapshot.verify() {
            return Err(WebError::NavigationFailed(
                "snapshot integrity check failed".to_string(),
            ));
        }
        self.view
            .load_html_string(&snapshot.html, Some(&snapshot.url));
        self.current = Some(snapshot);
        Ok(())
    }

    /// Go back one snapshot. No transport is touched.
    pub fn back(&mut self) -> Result<bool, WebError> {
        let Some(snapshot) = self.back.pop() else {
            return Ok(false);
        };
        if let Some(current) = self.current.take() {
            self.forward.push(current);
        }
        self.restore(snapshot)?;
        Ok(true)
    }

    /// Go forward one snapshot. No transport is touched.
    pub fn forward(&mut self) -> Result<bool, WebError> {
        let Some(snapshot) = self.forward.pop() else {
            return Ok(false);
        };
        if let Some(current) = self.current.take() {
            self.back.push(current);
        }
        self.restore(snapshot)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use networking::{MockTransport, Transport, UrlResponse};
    use std::sync::Arc;

    fn session_with(transport: MockTransport) -> (UrlSession, Arc<MockTransport>) {
        let transport = Arc::new(transport);
        (UrlSession::new(transport.clone() as Arc<dyn Transport>), transport)
    }

    fn page(title: &str, body: &str) -> UrlResponse {
        UrlResponse {
            status: 200,
            headers: Vec::new(),
            body: format!("<html><head><title>{title}</title></head><body>{body}</body></html>")
                .into_bytes(),
        }
    }

    fn page_with_header(title: &str, body: &str, name: &str, value: &str) -> UrlResponse {
        let mut response = page(title, body);
        response
            .headers
            .push((name.to_string(), value.to_string()));
        response
    }

    fn get(url: &str) -> UrlRequest {
        UrlRequest::get(url).unwrap()
    }

    #[test]
    fn navigation_machine_records_start_commit_finish_in_order() {
        let (session, _transport) = session_with(MockTransport::new().with_response(
            HttpMethod::Get,
            "http://example.com:80/home",
            page("Home", "hello"),
        ));
        let mut machine = NavigationMachine4::new(WKWebViewConfiguration::default());
        let state = machine
            .navigate(&session, get("http://example.com/home"))
            .unwrap();
        assert_eq!(state, NavState4::Finished);
        assert_eq!(
            machine.events(),
            &[
                NavEvent4::Started("http://example.com:80/home".to_string()),
                NavEvent4::Committed("http://example.com:80/home".to_string()),
                NavEvent4::Finished("http://example.com:80/home".to_string()),
            ]
        );
        assert_eq!(machine.progress_log(), &[0.0, 0.5, 1.0]);
        assert_eq!(machine.view().title(), "Home");
        assert_eq!(machine.navigation_id(), 1);
    }

    #[test]
    fn navigation_machine_follows_redirects_and_records_hops() {
        let (session, transport) = session_with(
            MockTransport::new()
                .with_response(
                    HttpMethod::Get,
                    "http://example.com:80/old",
                    UrlResponse {
                        status: 302,
                        headers: vec![("Location".to_string(), "/new".to_string())],
                        body: Vec::new(),
                    },
                )
                .with_response(
                    HttpMethod::Get,
                    "http://example.com:80/new",
                    page("New", "moved"),
                ),
        );
        let mut machine = NavigationMachine4::new(WKWebViewConfiguration::default());
        machine
            .navigate(&session, get("http://example.com/old"))
            .unwrap();
        assert_eq!(
            machine.events(),
            &[
                NavEvent4::Started("http://example.com:80/old".to_string()),
                NavEvent4::Redirect {
                    from: "http://example.com:80/old".to_string(),
                    to: "http://example.com:80/new".to_string(),
                    status: 302,
                },
                NavEvent4::Committed("http://example.com:80/new".to_string()),
                NavEvent4::Finished("http://example.com:80/new".to_string()),
            ]
        );
        assert_eq!(machine.view().title(), "New");
        assert_eq!(transport.requests().len(), 2);
    }

    #[test]
    fn navigation_machine_failure_keeps_previous_page() {
        let (session, _transport) = session_with(
            MockTransport::new()
                .with_response(
                    HttpMethod::Get,
                    "http://example.com:80/good",
                    page("Good", "ok"),
                )
                .with_response(
                    HttpMethod::Get,
                    "http://example.com:80/missing",
                    UrlResponse {
                        status: 404,
                        headers: Vec::new(),
                        body: b"nope".to_vec(),
                    },
                ),
        );
        let mut machine = NavigationMachine4::new(WKWebViewConfiguration::default());
        machine
            .navigate(&session, get("http://example.com/good"))
            .unwrap();
        let error = machine
            .navigate(&session, get("http://example.com/missing"))
            .unwrap_err();
        assert!(matches!(error, WebError::NavigationFailed(_)));
        assert_eq!(machine.state(), NavState4::Failed);
        assert_eq!(machine.view().title(), "Good");
        assert!(matches!(
            machine.events().last(),
            Some(NavEvent4::Failed(url, _)) if url == "http://example.com:80/missing"
        ));
    }

    #[test]
    fn navigation_machine_stop_cancels_provisional_without_fetching() {
        let (session, transport) = session_with(MockTransport::new().with_response(
            HttpMethod::Get,
            "http://example.com:80/home",
            page("Home", "hello"),
        ));
        let mut machine = NavigationMachine4::new(WKWebViewConfiguration::default());
        machine.begin(get("http://example.com/home")).unwrap();
        assert_eq!(machine.state(), NavState4::Provisional);
        assert!(machine.stop());
        assert_eq!(machine.state(), NavState4::Failed);
        assert!(machine.pump(&session).is_err());
        assert!(transport.requests().is_empty());
        assert!(matches!(
            machine.events().last(),
            Some(NavEvent4::Stopped(url)) if url == "http://example.com:80/home"
        ));
        assert!(!machine.stop());
    }

    #[test]
    fn navigation_machine_policy_cancel_blocks_the_fetch() {
        let (session, transport) = session_with(MockTransport::new().with_response(
            HttpMethod::Get,
            "http://blocked.example:80/x",
            page("X", "x"),
        ));
        let mut machine = NavigationMachine4::new(WKWebViewConfiguration::default());
        machine.set_policy(Box::new(|url| {
            if url.contains("blocked.example") {
                NavigationPolicy::Cancel
            } else {
                NavigationPolicy::Allow
            }
        }));
        assert!(machine
            .navigate(&session, get("http://blocked.example/x"))
            .is_err());
        assert!(transport.requests().is_empty());
        assert_eq!(machine.state(), NavState4::Failed);
    }

    #[test]
    fn navigation_machine_carries_cookies_across_hops() {
        let (session, transport) = session_with(
            MockTransport::new()
                .with_response(
                    HttpMethod::Get,
                    "http://example.com:80/login",
                    page_with_header("Login", "in", "Set-Cookie", "sid=abc; Path=/"),
                )
                .with_response(
                    HttpMethod::Get,
                    "http://example.com:80/account",
                    page("Account", "me"),
                ),
        );
        let mut machine = NavigationMachine4::new(WKWebViewConfiguration::default());
        machine
            .navigate(&session, get("http://example.com/login"))
            .unwrap();
        machine
            .navigate(&session, get("http://example.com/account"))
            .unwrap();
        let requests = transport.requests();
        assert_eq!(requests.len(), 2);
        let cookie = requests[1]
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("cookie"))
            .map(|(_, value)| value.as_str());
        assert_eq!(cookie, Some("sid=abc"));
    }

    #[test]
    fn reply_router_delivers_in_posting_order_with_replies() {
        let mut router = ReplyRouter4::new(WKWebViewConfiguration::default());
        router.register("echo", |body| Reply4::Now(format!("echo:{body}")));
        router.register("upper", |body| Reply4::Now(body.to_uppercase()));
        router
            .post_script(
                "window.webkit.messageHandlers.echo.postMessage('one'); \
                 window.webkit.messageHandlers.upper.postMessage('two'); \
                 window.webkit.messageHandlers.echo.postMessage('three');",
            )
            .unwrap();
        let deliveries = router.deliveries();
        assert_eq!(deliveries.len(), 3);
        assert_eq!(deliveries[0].body, "one");
        assert_eq!(deliveries[1].body, "two");
        assert_eq!(deliveries[2].body, "three");
        assert_eq!(
            router.ordered_replies(),
            vec![
                (0, "echo:one".to_string()),
                (1, "TWO".to_string()),
                (2, "echo:three".to_string()),
            ]
        );
        assert!(router.all_resolved());
    }

    #[test]
    fn reply_router_later_reply_holds_back_later_replies() {
        let mut router = ReplyRouter4::new(WKWebViewConfiguration::default());
        router.register("slow", |_| Reply4::Later(7));
        router.register("fast", |body| Reply4::Now(format!("fast:{body}")));
        router
            .post_script(
                "window.webkit.messageHandlers.slow.postMessage('a'); \
                 window.webkit.messageHandlers.fast.postMessage('b');",
            )
            .unwrap();
        assert!(!router.all_resolved());
        assert!(router.ordered_replies().is_empty());
        assert!(router.complete(7, "slow:a"));
        assert!(!router.complete(7, "again"));
        assert_eq!(
            router.ordered_replies(),
            vec![(0, "slow:a".to_string()), (1, "fast:b".to_string())]
        );
        assert!(router.all_resolved());
    }

    #[test]
    fn reply_router_records_undeliverable_messages() {
        let mut router = ReplyRouter4::new(WKWebViewConfiguration::default());
        router.register("gone", |_| Reply4::Now("here".to_string()));
        router.register("kept", |body| Reply4::Now(format!("kept:{body}")));
        assert!(router.unregister("gone"));
        router
            .post_script(
                "window.webkit.messageHandlers.gone.postMessage('x'); \
                 window.webkit.messageHandlers.kept.postMessage('y');",
            )
            .unwrap();
        let deliveries = router.deliveries();
        assert_eq!(deliveries.len(), 2);
        assert!(!deliveries[0].delivered);
        assert!(deliveries[1].delivered);
        assert_eq!(router.ordered_replies(), vec![(1, "kept:y".to_string())]);
    }

    #[test]
    fn compiled_rules_match_reference_evaluate() {
        let rules = vec![
            Rule4::new("*ads.example.com*", RuleAction4::Block),
            Rule4::new("*.png", RuleAction4::BlockCookies).for_resource_type("image"),
            Rule4::new("*example.com/ok*", RuleAction4::Allow),
            Rule4::new("*tracker*", RuleAction4::Block),
        ];
        let compiled = CompiledRuleList4::compile(rules.clone()).unwrap();
        let reference = reference_rule_list4(&rules).unwrap();
        let corpus = [
            ("http://ads.example.com/banner.js", "script"),
            ("http://cdn.example.com/logo.png", "image"),
            ("http://cdn.example.com/logo.png", "script"),
            ("http://example.com/ok/page", "document"),
            ("http://example.com/tracker.js", "script"),
            ("http://example.com/index.html", "document"),
            ("http://sub.ads.example.com/x", "image"),
        ];
        for (url, resource_type) in corpus {
            let want = match reference.evaluate(url, resource_type) {
                ContentRuleAction::Block => RuleAction4::Block,
                ContentRuleAction::BlockCookies => RuleAction4::BlockCookies,
                ContentRuleAction::Allow => RuleAction4::Allow,
            };
            assert_eq!(
                compiled.evaluate(url, resource_type, LoadType4::FirstParty),
                want,
                "url {url} type {resource_type}"
            );
        }
    }

    #[test]
    fn compiled_rules_ignore_previous_and_domain_conditions() {
        let rules = vec![
            Rule4::new("*ads.example.com*", RuleAction4::Block),
            Rule4::new("*good.ads.example.com*", RuleAction4::IgnorePreviousRules),
            Rule4::new("*tracker*", RuleAction4::BlockCookies).for_load_type(LoadType4::ThirdParty),
            Rule4::new("*cdn*", RuleAction4::Allow).if_domain("example.com"),
            Rule4::new("*", RuleAction4::Block).unless_domain("good.ads.example.com"),
        ];
        let compiled = CompiledRuleList4::compile(rules).unwrap();
        // Rule 1 blocks the ads host.
        assert_eq!(
            compiled.evaluate("http://ads.example.com/x.js", "script", LoadType4::FirstParty),
            RuleAction4::Block
        );
        // Rule 2 resets rule 1's block for the good subdomain,
        // and rule 5 spares it: the load is allowed. Without
        // rule 2 this URL would be blocked by rule 1.
        assert_eq!(
            compiled.evaluate(
                "http://good.ads.example.com/x.js",
                "script",
                LoadType4::FirstParty
            ),
            RuleAction4::Allow
        );
        // Third-party trackers get cookies blocked by rule 3.
        assert_eq!(
            compiled.evaluate("http://tracker.other.net/x.js", "script", LoadType4::ThirdParty),
            RuleAction4::BlockCookies
        );
        // First-party trackers skip rule 3 and hit rule 5.
        assert_eq!(
            compiled.evaluate("http://tracker.other.net/x.js", "script", LoadType4::FirstParty),
            RuleAction4::Block
        );
        // Rule 4 allows the CDN only under example.com.
        assert_eq!(
            compiled.evaluate("http://cdn.example.com/lib.js", "script", LoadType4::FirstParty),
            RuleAction4::Allow
        );
        assert_eq!(
            compiled.evaluate("http://cdn.other.net/lib.js", "script", LoadType4::FirstParty),
            RuleAction4::Block
        );
        // Compile rejects an empty filter and a domain with a scheme.
        assert!(CompiledRuleList4::compile(vec![Rule4::new("", RuleAction4::Block)]).is_err());
        assert!(CompiledRuleList4::compile(vec![
            Rule4::new("*", RuleAction4::Block).if_domain("http://x.example")
        ])
        .is_err());
    }

    #[test]
    fn snapshot_history_restores_without_network() {
        let (session, transport) = session_with(
            MockTransport::new()
                .with_response(
                    HttpMethod::Get,
                    "http://example.com:80/a",
                    page("A", "first"),
                )
                .with_response(
                    HttpMethod::Get,
                    "http://example.com:80/b",
                    page("B", "second"),
                )
                .with_response(
                    HttpMethod::Get,
                    "http://example.com:80/c",
                    page("C", "third"),
                ),
        );
        let mut history = SnapshotHistory4::new(WKWebViewConfiguration::default(), 1_000_000);
        history
            .navigate(&session, &get("http://example.com/a"))
            .unwrap();
        history.set_scroll(120.0);
        history
            .navigate(&session, &get("http://example.com/b"))
            .unwrap();
        assert_eq!(transport.requests().len(), 2);
        assert!(history.back().unwrap());
        assert_eq!(history.view().title(), "A");
        assert_eq!(history.current().unwrap().scroll_y, 120.0);
        assert_eq!(transport.requests().len(), 2);
        assert!(history.forward().unwrap());
        assert_eq!(history.view().title(), "B");
        assert_eq!(transport.requests().len(), 2);
        // A fresh navigation truncates the forward list.
        assert!(history.back().unwrap());
        history
            .navigate(&session, &get("http://example.com/c"))
            .unwrap();
        assert_eq!(history.forward_len(), 0);
        assert_eq!(history.view().title(), "C");
        assert_eq!(transport.requests().len(), 3);
        assert!(!history.forward().unwrap());
    }

    #[test]
    fn snapshot_history_budget_evicts_oldest_back_entries() {
        let body = "x".repeat(200);
        let (session, _transport) = session_with(
            MockTransport::new()
                .with_response(
                    HttpMethod::Get,
                    "http://example.com:80/1",
                    page("One", &body),
                )
                .with_response(
                    HttpMethod::Get,
                    "http://example.com:80/2",
                    page("Two", &body),
                )
                .with_response(
                    HttpMethod::Get,
                    "http://example.com:80/3",
                    page("Three", &body),
                ),
        );
        // Each page is ~250 bytes of HTML; a 600-byte budget
        // holds the current page plus one back entry.
        let mut history = SnapshotHistory4::new(WKWebViewConfiguration::default(), 600);
        history
            .navigate(&session, &get("http://example.com/1"))
            .unwrap();
        history
            .navigate(&session, &get("http://example.com/2"))
            .unwrap();
        history
            .navigate(&session, &get("http://example.com/3"))
            .unwrap();
        assert_eq!(history.view().title(), "Three");
        assert_eq!(history.back_len(), 1);
        assert!(history.total_bytes() <= 600);
        assert!(history.back().unwrap());
        assert_eq!(history.view().title(), "Two");
        assert!(!history.can_go_back());
    }
}
