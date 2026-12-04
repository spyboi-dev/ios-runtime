//! WebKit round 13 (Milestone 112):
//! `NavigationPolicy13`, navigation-action policy
//! decisions (main-frame and subframe loads,
//! user-gesture requirements for new windows,
//! scheme allowlists, download conversion for
//! unhandled MIME types); `ScriptInjector13`,
//! user-script injection timing (document-start
//! and document-end scripts, main-frame-only
//! scoping, isolated-world separation, injection
//! order by registration); `TriggerMatcher13`,
//! content-blocker trigger matching (url-filter
//! substring and prefix/suffix patterns,
//! if-domain and unless-domain scoping,
//! resource-type and load-type conditions,
//! ignore-previous-rules ordering); and
//! `BfCache13`, the back-forward cache
//! (eligibility from unload handlers and
//! cache-control, capacity eviction of the
//! oldest entries, restore counting).

use std::collections::{HashMap, VecDeque};

// ---------------------------------------------------------------------
// Navigation policy
// ---------------------------------------------------------------------

/// What triggered the navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavigationType13 {
    LinkActivated,
    FormSubmitted,
    BackForward,
    Reload,
    FormResubmitted,
    Other,
}

/// The delegate's decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyDecision13 {
    Allow,
    Cancel,
    /// Convert the navigation into a download.
    Download,
    /// Hand the URL to the system (external app).
    OpenExternally,
}

/// One navigation action to decide on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigationAction13 {
    pub url: String,
    pub navigation_type: NavigationType13,
    /// True for the main frame, false for a
    /// subframe.
    pub main_frame: bool,
    /// The navigation targets a new window
    /// (target=_blank or window.open).
    pub new_window: bool,
    /// A user gesture is active.
    pub user_gesture: bool,
    /// MIME type of the response, when known
    /// (response policy phase).
    pub mime_type: Option<String>,
}

/// Why the decision came out as it did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyReason13 {
    Allowed,
    /// Scheme is not loadable in the web view.
    SchemeNotLoadable { scheme: String },
    /// A new-window navigation without a user
    /// gesture (popup blocking).
    PopupBlocked,
    /// The response MIME type is not displayable;
    /// the load becomes a download.
    UndisplayableMime { mime_type: String },
    /// Subframe form resubmission needs a gesture
    /// or an explicit reload.
    ResubmissionNeedsGesture,
    /// The scheme belongs to another app.
    ExternalScheme { scheme: String },
}

/// The policy engine. Decisions evaluate in
/// order: external schemes first, then scheme
/// loadability, popup blocking, resubmission,
/// MIME handling, allow.
#[derive(Debug)]
pub struct NavigationPolicy13 {
    /// Schemes the web view can load itself.
    loadable_schemes: Vec<String>,
    /// Schemes handed to the system.
    external_schemes: Vec<String>,
    /// MIME types the web view can display
    /// (prefix match, e.g. "text/", "image/").
    displayable_mime_prefixes: Vec<String>,
    /// Whether popup blocking is on.
    block_popups: bool,
}

impl NavigationPolicy13 {
    pub fn new() -> Self {
        Self {
            loadable_schemes: vec![
                "http".into(),
                "https".into(),
                "about".into(),
                "data".into(),
                "blob".into(),
            ],
            external_schemes: vec!["tel".into(), "mailto".into(), "sms".into(), "facetime".into()],
            displayable_mime_prefixes: vec![
                "text/".into(),
                "image/".into(),
                "application/pdf".into(),
                "application/xhtml+xml".into(),
            ],
            block_popups: true,
        }
    }

    pub fn set_block_popups(&mut self, block: bool) {
        self.block_popups = block;
    }

    pub fn add_loadable_scheme(&mut self, scheme: &str) {
        let scheme = scheme.to_ascii_lowercase();
        if !self.loadable_schemes.contains(&scheme) {
            self.loadable_schemes.push(scheme);
        }
    }

    pub fn decide(&self, action: &NavigationAction13) -> (PolicyDecision13, PolicyReason13) {
        let scheme = scheme_of13(&action.url);
        if self.external_schemes.contains(&scheme) {
            return (
                PolicyDecision13::OpenExternally,
                PolicyReason13::ExternalScheme { scheme },
            );
        }
        if !self.loadable_schemes.contains(&scheme) {
            return (
                PolicyDecision13::Cancel,
                PolicyReason13::SchemeNotLoadable { scheme },
            );
        }
        if self.block_popups && action.new_window && !action.user_gesture {
            return (PolicyDecision13::Cancel, PolicyReason13::PopupBlocked);
        }
        if action.navigation_type == NavigationType13::FormResubmitted
            && !action.user_gesture
            && action.main_frame
        {
            return (
                PolicyDecision13::Cancel,
                PolicyReason13::ResubmissionNeedsGesture,
            );
        }
        if let Some(mime) = &action.mime_type {
            let mime_lc = mime.to_ascii_lowercase();
            let displayable = self
                .displayable_mime_prefixes
                .iter()
                .any(|prefix| mime_lc.starts_with(prefix));
            if !displayable && action.main_frame {
                return (
                    PolicyDecision13::Download,
                    PolicyReason13::UndisplayableMime {
                        mime_type: mime.clone(),
                    },
                );
            }
        }
        (PolicyDecision13::Allow, PolicyReason13::Allowed)
    }
}

impl Default for NavigationPolicy13 {
    fn default() -> Self {
        Self::new()
    }
}

/// The scheme of a URL (before the first ':'), or
/// "" when there is none.
pub fn scheme_of13(url: &str) -> String {
    match url.find(':') {
        Some(idx) => url[..idx].to_ascii_lowercase(),
        None => String::new(),
    }
}

// ---------------------------------------------------------------------
// User-script injection
// ---------------------------------------------------------------------

/// When a user script runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InjectionTime13 {
    DocumentStart,
    DocumentEnd,
}

/// One registered user script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserScript13 {
    pub name: String,
    pub source: String,
    pub time: InjectionTime13,
    pub main_frame_only: bool,
    /// Content world: scripts in different worlds
    /// do not see each other's globals. The page
    /// world is "".
    pub world: String,
}

/// The injector: holds registered scripts and
/// produces the ordered script list for a frame
/// at a lifecycle point. Document-start scripts
/// run before page scripts; document-end scripts
/// run after parsing. Order within a phase is
/// registration order.
#[derive(Debug, Default)]
pub struct ScriptInjector13 {
    scripts: Vec<UserScript13>,
}

impl ScriptInjector13 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, script: UserScript13) {
        self.scripts.push(script);
    }

    /// Scripts to run for a frame at `time`.
    /// `main_frame` is true for the main frame.
    pub fn scripts_for(&self, time: InjectionTime13, main_frame: bool) -> Vec<&UserScript13> {
        self.scripts
            .iter()
            .filter(|s| s.time == time && (main_frame || !s.main_frame_only))
            .collect()
    }

    /// Scripts for one content world at a phase,
    /// for isolated-world execution.
    pub fn scripts_for_world(
        &self,
        time: InjectionTime13,
        main_frame: bool,
        world: &str,
    ) -> Vec<&UserScript13> {
        self.scripts_for(time, main_frame)
            .into_iter()
            .filter(|s| s.world == world)
            .collect()
    }

    /// Remove every script in a world (the page
    /// world "" cannot be cleared this way; it
    /// holds no registered scripts by convention,
    /// but clearing it is still refused so page
    /// scripts are never dropped by accident).
    pub fn remove_world(&mut self, world: &str) -> usize {
        if world.is_empty() {
            return 0;
        }
        let before = self.scripts.len();
        self.scripts.retain(|s| s.world != world);
        before - self.scripts.len()
    }

    pub fn len(&self) -> usize {
        self.scripts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.scripts.is_empty()
    }
}

// ---------------------------------------------------------------------
// Content-blocker trigger matching
// ---------------------------------------------------------------------

/// Resource kinds a trigger can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceType13 {
    Document,
    Image,
    StyleSheet,
    Script,
    Font,
    Media,
    Raw,
    SvgDocument,
    Ping,
    Popup,
}

/// Load context of the resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadType13 {
    FirstParty,
    ThirdParty,
}

/// One content-blocker rule: a trigger and the
/// action to take when it matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockerRule13 {
    /// URL filter pattern: `*` wildcards at the
    /// ends and inside; matching is
    /// case-insensitive.
    pub url_filter: String,
    /// Only match on these document domains
    /// (empty = all).
    pub if_domains: Vec<String>,
    /// Never match on these document domains.
    pub unless_domains: Vec<String>,
    /// Only these resource types (empty = all).
    pub resource_types: Vec<ResourceType13>,
    /// Only this load type, when set.
    pub load_type: Option<LoadType13>,
    pub action: BlockerAction13,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockerAction13 {
    Block,
    BlockCookies,
    IgnorePreviousRules,
    CssDisplayNone,
    MakeHttps,
}

/// The outcome of evaluating a rule list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockerOutcome13 {
    pub blocked: bool,
    pub cookies_blocked: bool,
    pub css_selectors: Vec<String>,
    pub upgraded_https: bool,
    /// Index of the last matching rule.
    pub last_match: Option<usize>,
}

/// Evaluates rules in order. `IgnorePreviousRules`
/// discards every earlier match; later rules can
/// still match after it.
#[derive(Debug, Default)]
pub struct TriggerMatcher13 {
    rules: Vec<BlockerRule13>,
}

impl TriggerMatcher13 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_rule(&mut self, rule: BlockerRule13) {
        self.rules.push(rule);
    }

    pub fn evaluate(
        &self,
        url: &str,
        document_domain: &str,
        resource_type: ResourceType13,
        load_type: LoadType13,
    ) -> BlockerOutcome13 {
        let mut outcome = BlockerOutcome13 {
            blocked: false,
            cookies_blocked: false,
            css_selectors: Vec::new(),
            upgraded_https: false,
            last_match: None,
        };
        for (index, rule) in self.rules.iter().enumerate() {
            if !rule_matches13(rule, url, document_domain, resource_type, load_type) {
                continue;
            }
            outcome.last_match = Some(index);
            match rule.action {
                BlockerAction13::Block => outcome.blocked = true,
                BlockerAction13::BlockCookies => outcome.cookies_blocked = true,
                BlockerAction13::IgnorePreviousRules => {
                    outcome.blocked = false;
                    outcome.cookies_blocked = false;
                    outcome.css_selectors.clear();
                    outcome.upgraded_https = false;
                }
                BlockerAction13::CssDisplayNone => {
                    outcome.css_selectors.push(rule.url_filter.clone());
                }
                BlockerAction13::MakeHttps => outcome.upgraded_https = true,
            }
        }
        outcome
    }
}

fn rule_matches13(
    rule: &BlockerRule13,
    url: &str,
    document_domain: &str,
    resource_type: ResourceType13,
    load_type: LoadType13,
) -> bool {
    if !url_filter_matches13(&rule.url_filter, url) {
        return false;
    }
    if !rule.if_domains.is_empty()
        && !rule
            .if_domains
            .iter()
            .any(|d| domain_matches13(d, document_domain))
    {
        return false;
    }
    if rule
        .unless_domains
        .iter()
        .any(|d| domain_matches13(d, document_domain))
    {
        return false;
    }
    if !rule.resource_types.is_empty() && !rule.resource_types.contains(&resource_type) {
        return false;
    }
    if let Some(want) = rule.load_type {
        if want != load_type {
            return false;
        }
    }
    true
}

/// Domain match: exact, or a `*example.com`
/// pattern matching the domain and any subdomain.
pub fn domain_matches13(pattern: &str, domain: &str) -> bool {
    let pattern = pattern.to_ascii_lowercase();
    let domain = domain.to_ascii_lowercase();
    if let Some(suffix) = pattern.strip_prefix('*') {
        domain == suffix || domain.ends_with(&format!(".{suffix}"))
    } else {
        pattern == domain
    }
}

/// URL filter match: `*` splits the pattern into
/// literal segments that must appear in order;
/// without a leading `*` the first segment must
/// anchor at the start, without a trailing `*`
/// the last segment must anchor at the end.
/// Case-insensitive.
pub fn url_filter_matches13(pattern: &str, url: &str) -> bool {
    let pattern = pattern.to_ascii_lowercase();
    let url = url.to_ascii_lowercase();
    let anchored_start = !pattern.starts_with('*');
    let anchored_end = !pattern.ends_with('*');
    let segments: Vec<&str> = pattern.split('*').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return true;
    }
    let mut pos = 0usize;
    for (i, segment) in segments.iter().enumerate() {
        match url[pos..].find(segment) {
            Some(found) => {
                let at = pos + found;
                if i == 0 && anchored_start && at != 0 {
                    return false;
                }
                if i == segments.len() - 1 && anchored_end && at + segment.len() != url.len() {
                    return false;
                }
                pos = at + segment.len();
            }
            None => return false,
        }
    }
    true
}

// ---------------------------------------------------------------------
// Back-forward cache
// ---------------------------------------------------------------------

/// Why a page cannot enter the back-forward
/// cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BfIneligible13 {
    /// The page registered an unload handler.
    UnloadHandler,
    /// Cache-Control: no-store.
    NoStore,
    /// The page was served over plain HTTP with
    /// credentials (authenticated pages are not
    /// cached).
    Authenticated,
    /// The page used WebSockets or other live
    /// connections that cannot be frozen.
    LiveConnection,
}

/// Facts about a page leaving the foreground.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BfPage13 {
    pub url: String,
    pub has_unload_handler: bool,
    pub no_store: bool,
    pub authenticated: bool,
    pub live_connection: bool,
    /// Serialized size of the frozen page.
    pub bytes: usize,
}

/// The back-forward cache: frozen pages keyed by
/// URL, capped by entry count and total bytes.
/// Eviction removes the least recently stored
/// entries. Restoring a page removes it (the
/// live page replaces the frozen copy).
#[derive(Debug)]
pub struct BfCache13 {
    entries: VecDeque<BfPage13>,
    max_entries: usize,
    max_bytes: usize,
    restores: u64,
    evictions: u64,
    refused: HashMap<String, BfIneligible13>,
}

impl BfCache13 {
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            max_entries: max_entries.max(1),
            max_bytes,
            restores: 0,
            evictions: 0,
            refused: HashMap::new(),
        }
    }

    /// Eligibility verdict for a page, without
    /// storing it.
    pub fn eligibility(page: &BfPage13) -> Result<(), BfIneligible13> {
        if page.has_unload_handler {
            return Err(BfIneligible13::UnloadHandler);
        }
        if page.no_store {
            return Err(BfIneligible13::NoStore);
        }
        if page.authenticated {
            return Err(BfIneligible13::Authenticated);
        }
        if page.live_connection {
            return Err(BfIneligible13::LiveConnection);
        }
        Ok(())
    }

    /// Freeze a page into the cache. Ineligible
    /// pages are refused with the reason recorded.
    /// A page larger than the whole byte budget is
    /// refused as NoStore-equivalent (recorded
    /// under UnloadHandler's sibling: it simply
    /// does not fit, reported as NoStore).
    pub fn store(&mut self, page: BfPage13) -> Result<(), BfIneligible13> {
        if let Err(reason) = Self::eligibility(&page) {
            self.refused.insert(page.url.clone(), reason.clone());
            return Err(reason);
        }
        if page.bytes > self.max_bytes {
            self.refused
                .insert(page.url.clone(), BfIneligible13::NoStore);
            return Err(BfIneligible13::NoStore);
        }
        self.entries.retain(|e| e.url != page.url);
        self.entries.push_back(page);
        while self.entries.len() > self.max_entries || self.total_bytes() > self.max_bytes {
            self.entries.pop_front();
            self.evictions += 1;
        }
        Ok(())
    }

    /// Restore a frozen page (back/forward
    /// navigation). The entry is consumed.
    pub fn restore(&mut self, url: &str) -> Option<BfPage13> {
        let pos = self.entries.iter().position(|e| e.url == url)?;
        self.restores += 1;
        self.entries.remove(pos)
    }

    pub fn contains(&self, url: &str) -> bool {
        self.entries.iter().any(|e| e.url == url)
    }

    pub fn total_bytes(&self) -> usize {
        self.entries.iter().map(|e| e.bytes).sum()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn restores(&self) -> u64 {
        self.restores
    }

    pub fn evictions(&self) -> u64 {
        self.evictions
    }

    pub fn refusal_reason(&self, url: &str) -> Option<&BfIneligible13> {
        self.refused.get(url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(url: &str) -> NavigationAction13 {
        NavigationAction13 {
            url: url.to_string(),
            navigation_type: NavigationType13::LinkActivated,
            main_frame: true,
            new_window: false,
            user_gesture: true,
            mime_type: None,
        }
    }

    #[test]
    fn policy_allows_https_and_external_schemes() {
        let policy = NavigationPolicy13::new();
        assert_eq!(
            policy.decide(&action("https://example.com/")),
            (PolicyDecision13::Allow, PolicyReason13::Allowed)
        );
        let (decision, reason) = policy.decide(&action("tel:+15551234567"));
        assert_eq!(decision, PolicyDecision13::OpenExternally);
        assert!(matches!(reason, PolicyReason13::ExternalScheme { .. }));
    }

    #[test]
    fn policy_cancels_unknown_scheme() {
        let policy = NavigationPolicy13::new();
        let (decision, reason) = policy.decide(&action("ftp://example.com/file"));
        assert_eq!(decision, PolicyDecision13::Cancel);
        assert_eq!(
            reason,
            PolicyReason13::SchemeNotLoadable {
                scheme: "ftp".into()
            }
        );
    }

    #[test]
    fn policy_blocks_popups_without_gesture() {
        let mut policy = NavigationPolicy13::new();
        let mut popup = action("https://ads.example/");
        popup.new_window = true;
        popup.user_gesture = false;
        assert_eq!(
            policy.decide(&popup),
            (PolicyDecision13::Cancel, PolicyReason13::PopupBlocked)
        );
        popup.user_gesture = true;
        assert_eq!(policy.decide(&popup).0, PolicyDecision13::Allow);
        policy.set_block_popups(false);
        popup.user_gesture = false;
        assert_eq!(policy.decide(&popup).0, PolicyDecision13::Allow);
    }

    #[test]
    fn policy_downloads_undisplayable_main_frame_mime() {
        let policy = NavigationPolicy13::new();
        let mut download = action("https://example.com/file.zip");
        download.mime_type = Some("application/zip".into());
        assert_eq!(policy.decide(&download).0, PolicyDecision13::Download);
        // Subframe loads of the same type are not
        // converted to downloads by this policy.
        download.main_frame = false;
        assert_eq!(policy.decide(&download).0, PolicyDecision13::Allow);
        let mut page = action("https://example.com/");
        page.mime_type = Some("text/html; charset=utf-8".into());
        assert_eq!(policy.decide(&page).0, PolicyDecision13::Allow);
    }

    #[test]
    fn policy_resubmission_needs_gesture() {
        let policy = NavigationPolicy13::new();
        let mut resubmit = action("https://example.com/submit");
        resubmit.navigation_type = NavigationType13::FormResubmitted;
        resubmit.user_gesture = false;
        assert_eq!(
            policy.decide(&resubmit),
            (
                PolicyDecision13::Cancel,
                PolicyReason13::ResubmissionNeedsGesture
            )
        );
        resubmit.user_gesture = true;
        assert_eq!(policy.decide(&resubmit).0, PolicyDecision13::Allow);
    }

    fn script(name: &str, time: InjectionTime13, main_only: bool, world: &str) -> UserScript13 {
        UserScript13 {
            name: name.to_string(),
            source: format!("/* {name} */"),
            time,
            main_frame_only: main_only,
            world: world.to_string(),
        }
    }

    #[test]
    fn injector_phases_and_frame_scoping() {
        let mut injector = ScriptInjector13::new();
        injector.add(script("early", InjectionTime13::DocumentStart, false, "ext"));
        injector.add(script("late", InjectionTime13::DocumentEnd, true, "ext"));
        injector.add(script("early-main", InjectionTime13::DocumentStart, true, "ext"));
        let start_main: Vec<&str> = injector
            .scripts_for(InjectionTime13::DocumentStart, true)
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(start_main, vec!["early", "early-main"]);
        let start_sub: Vec<&str> = injector
            .scripts_for(InjectionTime13::DocumentStart, false)
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(start_sub, vec!["early"]);
        assert_eq!(
            injector
                .scripts_for(InjectionTime13::DocumentEnd, false)
                .len(),
            0
        );
    }

    #[test]
    fn injector_worlds_are_isolated() {
        let mut injector = ScriptInjector13::new();
        injector.add(script("a", InjectionTime13::DocumentStart, false, "ext-a"));
        injector.add(script("b", InjectionTime13::DocumentStart, false, "ext-b"));
        assert_eq!(
            injector
                .scripts_for_world(InjectionTime13::DocumentStart, true, "ext-a")
                .len(),
            1
        );
        assert_eq!(injector.remove_world("ext-a"), 1);
        assert_eq!(injector.len(), 1);
        assert_eq!(injector.remove_world(""), 0);
    }

    fn rule(filter: &str, action: BlockerAction13) -> BlockerRule13 {
        BlockerRule13 {
            url_filter: filter.to_string(),
            if_domains: Vec::new(),
            unless_domains: Vec::new(),
            resource_types: Vec::new(),
            load_type: None,
            action,
        }
    }

    #[test]
    fn blocker_url_filter_anchoring() {
        assert!(url_filter_matches13(
            "https://ads.example/*",
            "https://ads.example/banner.js"
        ));
        assert!(!url_filter_matches13(
            "https://ads.example/*",
            "https://other.example/?u=https://ads.example/"
        ));
        assert!(url_filter_matches13(
            "*tracking*",
            "https://x.example/tracking/pixel"
        ));
        assert!(url_filter_matches13("*.gif", "https://x.example/a.GIF"));
        assert!(!url_filter_matches13("*.gif", "https://x.example/a.gif?x=1"));
    }

    #[test]
    fn blocker_domain_and_type_scoping() {
        let mut matcher = TriggerMatcher13::new();
        let mut scoped = rule("*ads*", BlockerAction13::Block);
        scoped.if_domains = vec!["*news.example".into()];
        scoped.resource_types = vec![ResourceType13::Script];
        matcher.add_rule(scoped);
        let hit = matcher.evaluate(
            "https://cdn.example/ads.js",
            "www.news.example",
            ResourceType13::Script,
            LoadType13::ThirdParty,
        );
        assert!(hit.blocked);
        let wrong_domain = matcher.evaluate(
            "https://cdn.example/ads.js",
            "blog.example",
            ResourceType13::Script,
            LoadType13::ThirdParty,
        );
        assert!(!wrong_domain.blocked);
        let wrong_type = matcher.evaluate(
            "https://cdn.example/ads.js",
            "www.news.example",
            ResourceType13::Image,
            LoadType13::ThirdParty,
        );
        assert!(!wrong_type.blocked);
    }

    #[test]
    fn blocker_ignore_previous_rules() {
        let mut matcher = TriggerMatcher13::new();
        matcher.add_rule(rule("*tracker*", BlockerAction13::Block));
        let mut ignore = rule("*tracker*", BlockerAction13::IgnorePreviousRules);
        ignore.unless_domains = vec!["bank.example".into()];
        matcher.add_rule(ignore);
        let allowed = matcher.evaluate(
            "https://t.example/tracker.js",
            "shop.example",
            ResourceType13::Script,
            LoadType13::ThirdParty,
        );
        assert!(!allowed.blocked);
        assert_eq!(allowed.last_match, Some(1));
        let blocked = matcher.evaluate(
            "https://t.example/tracker.js",
            "bank.example",
            ResourceType13::Script,
            LoadType13::ThirdParty,
        );
        assert!(blocked.blocked);
        assert_eq!(blocked.last_match, Some(0));
    }

    #[test]
    fn blocker_cookie_and_https_actions() {
        let mut matcher = TriggerMatcher13::new();
        matcher.add_rule(rule("*", BlockerAction13::BlockCookies));
        matcher.add_rule(rule("http://*", BlockerAction13::MakeHttps));
        let outcome = matcher.evaluate(
            "http://example.com/page",
            "example.com",
            ResourceType13::Document,
            LoadType13::FirstParty,
        );
        assert!(outcome.cookies_blocked);
        assert!(outcome.upgraded_https);
        assert!(!outcome.blocked);
    }

    fn page(url: &str, bytes: usize) -> BfPage13 {
        BfPage13 {
            url: url.to_string(),
            has_unload_handler: false,
            no_store: false,
            authenticated: false,
            live_connection: false,
            bytes,
        }
    }

    #[test]
    fn bfcache_store_restore_consumes() {
        let mut cache = BfCache13::new(3, 1_000_000);
        cache.store(page("https://a.example/", 100)).unwrap();
        assert!(cache.contains("https://a.example/"));
        let restored = cache.restore("https://a.example/").unwrap();
        assert_eq!(restored.bytes, 100);
        assert!(!cache.contains("https://a.example/"));
        assert_eq!(cache.restores(), 1);
        assert!(cache.restore("https://a.example/").is_none());
    }

    #[test]
    fn bfcache_eligibility_refusals() {
        let mut cache = BfCache13::new(3, 1_000_000);
        let mut unload = page("https://a.example/", 10);
        unload.has_unload_handler = true;
        assert_eq!(
            cache.store(unload),
            Err(BfIneligible13::UnloadHandler)
        );
        let mut no_store = page("https://b.example/", 10);
        no_store.no_store = true;
        assert_eq!(cache.store(no_store), Err(BfIneligible13::NoStore));
        assert_eq!(
            cache.refusal_reason("https://b.example/"),
            Some(&BfIneligible13::NoStore)
        );
        let mut live = page("https://c.example/", 10);
        live.live_connection = true;
        assert_eq!(
            cache.store(live),
            Err(BfIneligible13::LiveConnection)
        );
        assert!(cache.is_empty());
    }

    #[test]
    fn bfcache_eviction_by_count_and_bytes() {
        let mut cache = BfCache13::new(2, 1_000_000);
        cache.store(page("https://a.example/", 10)).unwrap();
        cache.store(page("https://b.example/", 10)).unwrap();
        cache.store(page("https://c.example/", 10)).unwrap();
        assert!(!cache.contains("https://a.example/"));
        assert_eq!(cache.evictions(), 1);

        let mut by_bytes = BfCache13::new(10, 100);
        by_bytes.store(page("https://a.example/", 60)).unwrap();
        by_bytes.store(page("https://b.example/", 60)).unwrap();
        assert!(!by_bytes.contains("https://a.example/"));
        assert_eq!(by_bytes.total_bytes(), 60);
        // A page larger than the whole budget is
        // refused, not stored-then-evicted.
        assert_eq!(
            by_bytes.store(page("https://big.example/", 101)),
            Err(BfIneligible13::NoStore)
        );
    }

    #[test]
    fn bfcache_restore_replaces_same_url() {
        let mut cache = BfCache13::new(3, 1_000_000);
        cache.store(page("https://a.example/", 10)).unwrap();
        cache.store(page("https://a.example/", 20)).unwrap();
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.total_bytes(), 20);
    }
}
