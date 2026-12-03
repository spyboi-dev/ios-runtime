//! WebKit round 9 (Milestone 96): navigation policy
//! decisions (WKNavigationDelegate's
//! decidePolicyForNavigationAction ordering: content
//! blockers first, then scheme handling, then the
//! app's delegate policy, with new-window actions
//! routed per configuration and every decision
//! journaled); the back-forward list as its own
//! structure (WKBackForwardList: forward truncation on
//! push, same-document entries, item and byte caps
//! with oldest-first pruning that never drops the
//! current item); content rule list compilation and
//! evaluation (WKContentRuleList JSON shape: triggers
//! with url-filter, resource-type, load-type, and
//! domain conditions; actions block, block-cookies,
//! css-display-none, ignore-previous-rules, and
//! make-https, applied in order); and autoplay policy
//! over the media engagement index (round 7 decided
//! from a caller-supplied score; this round computes
//! the score from playback statistics and layers
//! per-site policy overrides on top).

use std::collections::{BTreeMap, HashMap};

use crate::round7::{decide_autoplay7, site_of7, AutoplayContext7, AutoplayDecision7};
use crate::WebError;

fn nav_err(msg: String) -> WebError {
    WebError::NavigationFailed(msg)
}

// ---------------------------------------------------------------------
// Navigation policy decisions
// ---------------------------------------------------------------------

/// How a navigation was triggered, mirroring
/// WKNavigationType.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavType9 {
    LinkActivated,
    FormSubmitted,
    BackForward,
    Reload,
    FormResubmitted,
    Other,
}

/// What a navigation may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavDecision9 {
    Allow,
    Cancel,
    /// Hand the URL to the system (tel:, mailto:, and
    /// other non-web schemes).
    OpenExternally,
    /// Load in a new web view instead of this one.
    NewWindow,
    /// Turn the load into a download.
    Download,
}

/// Which stage produced the decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavStage9 {
    ContentBlocker,
    SchemePolicy,
    Delegate,
    Default,
}

/// One navigation action to decide on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavAction9 {
    pub url: String,
    pub nav_type: NavType9,
    pub is_main_frame: bool,
    /// The link targets a new window (`target=_blank`
    /// or a window.open call).
    pub targets_new_window: bool,
    /// A user gesture is active (a real click, not a
    /// script redirect).
    pub has_gesture: bool,
    /// The response is a download (Content-Disposition
    /// attachment or a type the view cannot display).
    pub is_download: bool,
}

impl NavAction9 {
    pub fn new(url: &str, nav_type: NavType9) -> Self {
        Self {
            url: url.to_string(),
            nav_type,
            is_main_frame: true,
            targets_new_window: false,
            has_gesture: false,
            is_download: false,
        }
    }
}

/// One journaled decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavJournalEntry9 {
    pub url: String,
    pub decision: NavDecision9,
    pub stage: NavStage9,
}

/// Schemes that always leave the web view.
pub const EXTERNAL_SCHEMES9: &[&str] = &["tel", "mailto", "sms", "facetime", "maps"];

/// The scheme of a URL (lowercased, without the colon).
pub fn url_scheme9(url: &str) -> Option<String> {
    let colon = url.find(':')?;
    let scheme = &url[..colon];
    if scheme.is_empty()
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return None;
    }
    Some(scheme.to_ascii_lowercase())
}

/// The navigation policy engine. Stages run in order:
/// a content-blocker verdict wins first; then scheme
/// policy (external schemes leave the view, unknown
/// schemes cancel unless the delegate allows them);
/// then the delegate rules (per-host allow/cancel and
/// a form-resubmission guard); then the defaults
/// (downloads become downloads, new-window targets
/// follow configuration, everything else allows).
/// Subframe navigations skip the delegate's new-window
/// handling: a subframe cannot open a window.
#[derive(Debug, Clone)]
pub struct NavPolicy9 {
    /// Hosts the delegate always cancels.
    pub cancel_hosts: Vec<String>,
    /// Hosts the delegate always allows (skipping the
    /// resubmission guard).
    pub allow_hosts: Vec<String>,
    /// Whether new-window targets open a new web view
    /// (true) or load in this one (false).
    pub new_window_opens: bool,
    /// Whether unknown schemes may load when the
    /// delegate has no rule for them.
    pub unknown_scheme_loads: bool,
    journal: Vec<NavJournalEntry9>,
}

impl Default for NavPolicy9 {
    fn default() -> Self {
        Self::new()
    }
}

impl NavPolicy9 {
    pub fn new() -> Self {
        Self {
            cancel_hosts: Vec::new(),
            allow_hosts: Vec::new(),
            new_window_opens: true,
            unknown_scheme_loads: false,
            journal: Vec::new(),
        }
    }

    pub fn journal9(&self) -> &[NavJournalEntry9] {
        &self.journal
    }

    pub fn decisions9(&self) -> usize {
        self.journal.len()
    }

    fn host_of(url: &str) -> String {
        crate::round7::url_host7(url).unwrap_or_default()
    }

    /// Decide one navigation. `blocker_verdict` is the
    /// content rule list outcome for this load: `true`
    /// when a rule blocks it.
    pub fn decide9(&mut self, action: &NavAction9, blocker_verdict: bool) -> NavDecision9 {
        let (decision, stage) = self.decide_inner(action, blocker_verdict);
        self.journal.push(NavJournalEntry9 {
            url: action.url.clone(),
            decision,
            stage,
        });
        decision
    }

    fn decide_inner(
        &self,
        action: &NavAction9,
        blocker_verdict: bool,
    ) -> (NavDecision9, NavStage9) {
        if blocker_verdict {
            return (NavDecision9::Cancel, NavStage9::ContentBlocker);
        }
        let scheme = url_scheme9(&action.url).unwrap_or_default();
        if EXTERNAL_SCHEMES9.contains(&scheme.as_str()) {
            return (NavDecision9::OpenExternally, NavStage9::SchemePolicy);
        }
        let web_scheme = matches!(scheme.as_str(), "http" | "https" | "about" | "data" | "blob");
        if !web_scheme && !self.unknown_scheme_loads {
            return (NavDecision9::Cancel, NavStage9::SchemePolicy);
        }
        let host = Self::host_of(&action.url);
        if self.cancel_hosts.iter().any(|h| *h == host) {
            return (NavDecision9::Cancel, NavStage9::Delegate);
        }
        let delegate_allows = self.allow_hosts.iter().any(|h| *h == host);
        if action.nav_type == NavType9::FormResubmitted && !action.has_gesture && !delegate_allows
        {
            // A form resubmission without a gesture is a
            // reload loop or a script replay; cancel it.
            return (NavDecision9::Cancel, NavStage9::Delegate);
        }
        if action.is_download {
            return (NavDecision9::Download, NavStage9::Default);
        }
        if action.targets_new_window && action.is_main_frame {
            if self.new_window_opens {
                return (NavDecision9::NewWindow, NavStage9::Default);
            }
            return (NavDecision9::Allow, NavStage9::Default);
        }
        if delegate_allows {
            return (NavDecision9::Allow, NavStage9::Delegate);
        }
        (NavDecision9::Allow, NavStage9::Default)
    }
}

// ---------------------------------------------------------------------
// Back-forward list
// ---------------------------------------------------------------------

/// One back-forward list item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BfItem9 {
    pub url: String,
    pub title: String,
    /// Bytes of saved page state (scroll position,
    /// form data) charged against the byte cap.
    pub state_bytes: usize,
    /// Same-document navigations (fragment changes,
    /// history.pushState) push items that share the
    /// document.
    pub same_document: bool,
}

impl BfItem9 {
    pub fn new(url: &str, title: &str) -> Self {
        Self {
            url: url.to_string(),
            title: title.to_string(),
            state_bytes: 0,
            same_document: false,
        }
    }
}

/// The back-forward list with WebKit's shape: pushing
/// truncates forward items, the current item is never
/// pruned, and pruning drops the oldest items first
/// under an item cap and a state-byte cap.
#[derive(Debug, Clone)]
pub struct BackForwardList9 {
    items: Vec<BfItem9>,
    current: Option<usize>,
    max_items: usize,
    max_state_bytes: usize,
    pruned: u64,
}

impl BackForwardList9 {
    pub fn new(max_items: usize, max_state_bytes: usize) -> Self {
        Self {
            items: Vec::new(),
            current: None,
            max_items: max_items.max(1),
            max_state_bytes,
            pruned: 0,
        }
    }

    pub fn len9(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty9(&self) -> bool {
        self.items.is_empty()
    }

    pub fn current_index9(&self) -> Option<usize> {
        self.current
    }

    pub fn current_item9(&self) -> Option<&BfItem9> {
        self.current.and_then(|i| self.items.get(i))
    }

    pub fn back_count9(&self) -> usize {
        self.current.unwrap_or(0)
    }

    pub fn forward_count9(&self) -> usize {
        match self.current {
            Some(i) => self.items.len() - 1 - i,
            None => 0,
        }
    }

    pub fn pruned9(&self) -> u64 {
        self.pruned
    }

    pub fn state_bytes9(&self) -> usize {
        self.items.iter().map(|i| i.state_bytes).sum()
    }

    pub fn back_list9(&self) -> Vec<&BfItem9> {
        match self.current {
            Some(i) => self.items[..i].iter().collect(),
            None => Vec::new(),
        }
    }

    pub fn forward_list9(&self) -> Vec<&BfItem9> {
        match self.current {
            Some(i) => self.items[i + 1..].iter().collect(),
            None => Vec::new(),
        }
    }

    /// Push a navigation: forward items truncate, the
    /// new item becomes current, then caps prune.
    /// Pushing the current item's URL as a reload
    /// replaces it in place instead.
    pub fn push9(&mut self, item: BfItem9) {
        if let Some(cur) = self.current {
            if self.items[cur].url == item.url && !item.same_document {
                self.items[cur] = item;
                self.prune9();
                return;
            }
            self.items.truncate(cur + 1);
        }
        self.items.push(item);
        self.current = Some(self.items.len() - 1);
        self.prune9();
    }

    /// Replace the current item (history.replaceState,
    /// a redirect that should not add an entry).
    pub fn replace_current9(&mut self, item: BfItem9) -> bool {
        match self.current {
            Some(i) => {
                self.items[i] = item;
                true
            }
            None => false,
        }
    }

    pub fn go_back9(&mut self) -> Option<&BfItem9> {
        let i = self.current?;
        if i == 0 {
            return None;
        }
        self.current = Some(i - 1);
        self.current_item9()
    }

    pub fn go_forward9(&mut self) -> Option<&BfItem9> {
        let i = self.current?;
        if i + 1 >= self.items.len() {
            return None;
        }
        self.current = Some(i + 1);
        self.current_item9()
    }

    /// Jump to an absolute index; out of range returns
    /// `None` and moves nothing.
    pub fn go_to9(&mut self, index: usize) -> Option<&BfItem9> {
        if index >= self.items.len() {
            return None;
        }
        self.current = Some(index);
        self.current_item9()
    }

    fn prune9(&mut self) {
        loop {
            let over_items = self.items.len() > self.max_items;
            let over_bytes = self.state_bytes9() > self.max_state_bytes;
            if !over_items && !over_bytes {
                return;
            }
            let Some(cur) = self.current else { return };
            // Drop the oldest item that is not current;
            // when the current item is the oldest, drop
            // the newest forward item instead.
            if cur > 0 {
                self.items.remove(0);
                self.current = Some(cur - 1);
            } else if self.items.len() > 1 {
                self.items.pop();
            } else {
                return;
            }
            self.pruned += 1;
        }
    }
}

// ---------------------------------------------------------------------
// Content rule list compilation and evaluation
// ---------------------------------------------------------------------

/// A rule trigger: the URL filter plus optional
/// resource-type, load-type, and domain conditions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleTrigger9 {
    /// Glob over the URL (`*` matches any run), the
    /// same matching shape as the base content rules.
    pub url_filter: String,
    /// Resource types the rule applies to; empty means
    /// all.
    pub resource_types: Vec<String>,
    /// `Some(true)` first-party only, `Some(false)`
    /// third-party only, `None` both.
    pub first_party: Option<bool>,
    /// Domains the rule applies on (matches the domain
    /// or a subdomain). Mutually exclusive with
    /// `unless_domains`.
    pub if_domains: Vec<String>,
    pub unless_domains: Vec<String>,
}

impl RuleTrigger9 {
    pub fn new(url_filter: &str) -> Self {
        Self {
            url_filter: url_filter.to_string(),
            resource_types: Vec::new(),
            first_party: None,
            if_domains: Vec::new(),
            unless_domains: Vec::new(),
        }
    }
}

/// A rule action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleAction9 {
    Block,
    BlockCookies,
    CssDisplayNone(String),
    IgnorePreviousRules,
    MakeHttps,
}

/// One uncompiled rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleSpec9 {
    pub trigger: RuleTrigger9,
    pub action: RuleAction9,
}

/// A compile problem, named by rule index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleCompileError9 {
    pub rule_index: usize,
    pub problem: String,
}

/// A compiled rule list: rules validated up front so
/// evaluation never fails.
#[derive(Debug, Clone)]
pub struct CompiledRuleList9 {
    rules: Vec<RuleSpec9>,
}

impl CompiledRuleList9 {
    pub fn len9(&self) -> usize {
        self.rules.len()
    }

    pub fn is_empty9(&self) -> bool {
        self.rules.is_empty()
    }
}

/// Compile a rule list, collecting every problem:
/// empty URL filters, CSS actions without a selector,
/// and triggers naming both if-domains and
/// unless-domains.
pub fn compile_rule_list9(
    specs: Vec<RuleSpec9>,
) -> Result<CompiledRuleList9, Vec<RuleCompileError9>> {
    let mut errors = Vec::new();
    for (i, spec) in specs.iter().enumerate() {
        if spec.trigger.url_filter.trim().is_empty() {
            errors.push(RuleCompileError9 {
                rule_index: i,
                problem: "url-filter must not be empty".to_string(),
            });
        }
        if !spec.trigger.if_domains.is_empty() && !spec.trigger.unless_domains.is_empty() {
            errors.push(RuleCompileError9 {
                rule_index: i,
                problem: "if-domain and unless-domain are mutually exclusive".to_string(),
            });
        }
        if let RuleAction9::CssDisplayNone(selector) = &spec.action {
            if selector.trim().is_empty() {
                errors.push(RuleCompileError9 {
                    rule_index: i,
                    problem: "css-display-none needs a selector".to_string(),
                });
            }
        }
    }
    if errors.is_empty() {
        Ok(CompiledRuleList9 { rules: specs })
    } else {
        Err(errors)
    }
}

/// The result of evaluating a rule list against a load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleOutcome9 {
    pub blocked: bool,
    pub cookies_blocked: bool,
    pub css_selectors: Vec<String>,
    /// The URL after make-https rewrites.
    pub url: String,
    /// Indices of rules that matched, in order.
    pub matched: Vec<usize>,
}

fn domain_matches9(domain: &str, host: &str) -> bool {
    let domain = domain.trim_start_matches('*').trim_start_matches('.');
    host == domain || host.ends_with(&format!(".{domain}"))
}

/// Evaluate a compiled list against one load. Rules
/// apply in order: block and block-cookies latch,
/// CSS selectors accumulate, make-https rewrites the
/// URL for later rules and the outcome, and
/// ignore-previous-rules clears everything latched so
/// far (matching WebKit's semantics).
pub fn evaluate_rules9(
    list: &CompiledRuleList9,
    url: &str,
    resource_type: &str,
    top_level_url: &str,
) -> RuleOutcome9 {
    let host = crate::round7::url_host7(url).unwrap_or_default();
    let first_party = site_of7(url) == site_of7(top_level_url) && site_of7(url).is_some();
    let mut outcome = RuleOutcome9 {
        blocked: false,
        cookies_blocked: false,
        css_selectors: Vec::new(),
        url: url.to_string(),
        matched: Vec::new(),
    };
    for (i, rule) in list.rules.iter().enumerate() {
        let trigger = &rule.trigger;
        if !trigger.resource_types.is_empty()
            && !trigger.resource_types.iter().any(|t| t == resource_type)
        {
            continue;
        }
        if let Some(want_first) = trigger.first_party {
            if want_first != first_party {
                continue;
            }
        }
        if !trigger.if_domains.is_empty()
            && !trigger.if_domains.iter().any(|d| domain_matches9(d, &host))
        {
            continue;
        }
        if trigger
            .unless_domains
            .iter()
            .any(|d| domain_matches9(d, &host))
        {
            continue;
        }
        if !crate::content_rules::glob_match(&trigger.url_filter, &outcome.url) {
            continue;
        }
        outcome.matched.push(i);
        match &rule.action {
            RuleAction9::Block => outcome.blocked = true,
            RuleAction9::BlockCookies => outcome.cookies_blocked = true,
            RuleAction9::CssDisplayNone(selector) => {
                outcome.css_selectors.push(selector.clone())
            }
            RuleAction9::IgnorePreviousRules => {
                outcome.blocked = false;
                outcome.cookies_blocked = false;
                outcome.css_selectors.clear();
            }
            RuleAction9::MakeHttps => {
                if let Some(rest) = outcome.url.strip_prefix("http://") {
                    outcome.url = format!("https://{rest}");
                }
            }
        }
    }
    outcome
}

// ---------------------------------------------------------------------
// Autoplay policy over the media engagement index
// ---------------------------------------------------------------------

/// Playback statistics for one origin, the inputs to
/// the media engagement index.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlaybackStats9 {
    pub visits: u64,
    /// Playbacks of at least 7 seconds with audio and
    /// a player at least 200x140 (the MEI "significant"
    /// playback).
    pub significant: u64,
    /// Playbacks the user explicitly started.
    pub user_started: u64,
}

/// The media engagement index: significant playbacks
/// over visits, in permille. An origin needs at least
/// 5 visits before the index means anything; below
/// that it reads 0.
pub fn media_engagement_index9(stats: &PlaybackStats9) -> u32 {
    if stats.visits < 5 {
        return 0;
    }
    ((stats.significant.min(stats.visits) * 1000) / stats.visits) as u32
}

/// Per-site autoplay override.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiteAutoplay9 {
    Default,
    Allow,
    Block,
}

/// Autoplay policy: per-site overrides first, then the
/// round 7 decision with the engagement score computed
/// from playback statistics. A Block override still
/// lets muted playback start (the user asked for no
/// sound, not no motion); an Allow override permits
/// audible playback without a gesture.
#[derive(Debug, Default)]
pub struct AutoplayPolicy9 {
    stats: HashMap<String, PlaybackStats9>,
    overrides: BTreeMap<String, SiteAutoplay9>,
    decisions: u64,
    allowed: u64,
    muted_only: u64,
    blocked: u64,
}

impl AutoplayPolicy9 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_visit9(&mut self, origin: &str) {
        self.stats.entry(origin.to_string()).or_default().visits += 1;
    }

    /// Record one playback: `seconds` long, audible or
    /// not, in a player of `width`x`height`.
    pub fn record_playback9(
        &mut self,
        origin: &str,
        seconds: u64,
        audible: bool,
        width: u32,
        height: u32,
        user_started: bool,
    ) {
        let stats = self.stats.entry(origin.to_string()).or_default();
        if user_started {
            stats.user_started += 1;
        }
        if seconds >= 7 && audible && width >= 200 && height >= 140 {
            stats.significant += 1;
        }
    }

    pub fn set_override9(&mut self, origin: &str, policy: SiteAutoplay9) {
        self.overrides.insert(origin.to_string(), policy);
    }

    pub fn engagement9(&self, origin: &str) -> u32 {
        self.stats
            .get(origin)
            .map(media_engagement_index9)
            .unwrap_or(0)
    }

    pub fn decisions9(&self) -> u64 {
        self.decisions
    }

    pub fn allowed9(&self) -> u64 {
        self.allowed
    }

    pub fn muted_only9(&self) -> u64 {
        self.muted_only
    }

    pub fn blocked9(&self) -> u64 {
        self.blocked
    }

    /// Decide autoplay for media on `origin`.
    pub fn decide9(
        &mut self,
        origin: &str,
        muted: bool,
        has_user_gesture: bool,
        has_audio: bool,
    ) -> AutoplayDecision7 {
        self.decisions += 1;
        let decision = match self.overrides.get(origin).copied().unwrap_or(SiteAutoplay9::Default)
        {
            SiteAutoplay9::Allow => AutoplayDecision7::Allow,
            SiteAutoplay9::Block => {
                if has_audio && !muted {
                    AutoplayDecision7::AllowMutedOnly
                } else {
                    AutoplayDecision7::Allow
                }
            }
            SiteAutoplay9::Default => decide_autoplay7(&AutoplayContext7 {
                muted,
                has_user_gesture,
                engagement: self.engagement9(origin) as f64 / 1000.0,
                allow_listed: false,
                has_audio,
            }),
        };
        match decision {
            AutoplayDecision7::Allow => self.allowed += 1,
            AutoplayDecision7::AllowMutedOnly => self.muted_only += 1,
            AutoplayDecision7::Block => self.blocked += 1,
        }
        decision
    }
}

/// A navigation the policy cancelled, as an error for
/// callers that surface policy failures.
pub fn cancelled_error9(url: &str) -> WebError {
    nav_err(format!("navigation to {url} cancelled by policy"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_stages_run_in_order() {
        let mut policy = NavPolicy9::new();
        policy.cancel_hosts = vec!["blocked.example".to_string()];
        policy.allow_hosts = vec!["trusted.example".to_string()];
        // Blocker beats everything.
        let mut action = NavAction9::new("https://trusted.example/", NavType9::LinkActivated);
        assert_eq!(policy.decide9(&action, true), NavDecision9::Cancel);
        assert_eq!(policy.journal9()[0].stage, NavStage9::ContentBlocker);
        // External scheme leaves the view.
        action.url = "tel:+15551234".to_string();
        assert_eq!(
            policy.decide9(&action, false),
            NavDecision9::OpenExternally
        );
        // Unknown scheme cancels by default.
        action.url = "weird://x".to_string();
        assert_eq!(policy.decide9(&action, false), NavDecision9::Cancel);
        // Delegate cancel host.
        action.url = "https://blocked.example/page".to_string();
        assert_eq!(policy.decide9(&action, false), NavDecision9::Cancel);
        assert_eq!(policy.journal9()[3].stage, NavStage9::Delegate);
        // Form resubmission without a gesture cancels;
        // with one it allows.
        action.url = "https://shop.example/checkout".to_string();
        action.nav_type = NavType9::FormResubmitted;
        assert_eq!(policy.decide9(&action, false), NavDecision9::Cancel);
        action.has_gesture = true;
        assert_eq!(policy.decide9(&action, false), NavDecision9::Allow);
        // Trusted host skips the resubmission guard.
        action.url = "https://trusted.example/pay".to_string();
        action.has_gesture = false;
        assert_eq!(policy.decide9(&action, false), NavDecision9::Allow);
        assert_eq!(policy.journal9()[6].stage, NavStage9::Delegate);
        assert_eq!(policy.decisions9(), 7);
    }

    #[test]
    fn new_window_and_download_defaults() {
        let mut policy = NavPolicy9::new();
        let mut action = NavAction9::new("https://example.com/", NavType9::LinkActivated);
        action.targets_new_window = true;
        assert_eq!(policy.decide9(&action, false), NavDecision9::NewWindow);
        // A subframe cannot open a window.
        action.is_main_frame = false;
        assert_eq!(policy.decide9(&action, false), NavDecision9::Allow);
        // Configured to load in place.
        policy.new_window_opens = false;
        action.is_main_frame = true;
        assert_eq!(policy.decide9(&action, false), NavDecision9::Allow);
        // Downloads win over new-window handling.
        policy.new_window_opens = true;
        action.is_download = true;
        assert_eq!(policy.decide9(&action, false), NavDecision9::Download);
        assert_eq!(url_scheme9("HTTPS://x").as_deref(), Some("https"));
        assert_eq!(url_scheme9("/relative"), None);
    }

    #[test]
    fn back_forward_push_truncates_and_moves() {
        let mut list = BackForwardList9::new(100, usize::MAX);
        list.push9(BfItem9::new("https://a.example/", "A"));
        list.push9(BfItem9::new("https://b.example/", "B"));
        list.push9(BfItem9::new("https://c.example/", "C"));
        assert_eq!(list.back_count9(), 2);
        assert_eq!(list.go_back9().unwrap().title, "B");
        assert_eq!(list.go_back9().unwrap().title, "A");
        assert!(list.go_back9().is_none());
        assert_eq!(list.forward_count9(), 2);
        // Pushing from the middle truncates forward items.
        list.push9(BfItem9::new("https://d.example/", "D"));
        assert_eq!(list.len9(), 2);
        assert_eq!(list.current_item9().unwrap().title, "D");
        assert_eq!(list.forward_count9(), 0);
        // Reload replaces in place.
        list.push9(BfItem9::new("https://d.example/", "D2"));
        assert_eq!(list.len9(), 2);
        assert_eq!(list.current_item9().unwrap().title, "D2");
        // Same-document push adds an entry.
        let mut frag = BfItem9::new("https://d.example/#x", "D2");
        frag.same_document = true;
        list.push9(frag);
        assert_eq!(list.len9(), 3);
        assert_eq!(list.go_to9(0).unwrap().title, "A");
        assert!(list.go_to9(9).is_none());
        assert_eq!(list.current_index9(), Some(0));
    }

    #[test]
    fn back_forward_pruning_keeps_current() {
        let mut list = BackForwardList9::new(3, usize::MAX);
        for i in 0..5 {
            list.push9(BfItem9::new(&format!("https://x.example/{i}"), "t"));
        }
        assert_eq!(list.len9(), 3);
        assert_eq!(list.pruned9(), 2);
        assert_eq!(list.current_item9().unwrap().url, "https://x.example/4");
        assert_eq!(list.back_list9()[0].url, "https://x.example/2");
        // Byte cap prunes too.
        let mut bytes = BackForwardList9::new(100, 250);
        for i in 0..4 {
            let mut item = BfItem9::new(&format!("https://y.example/{i}"), "t");
            item.state_bytes = 100;
            bytes.push9(item);
        }
        assert_eq!(bytes.len9(), 2);
        assert_eq!(bytes.state_bytes9(), 200);
        assert_eq!(bytes.current_item9().unwrap().url, "https://y.example/3");
        // Current at the front: forward items prune.
        let mut front = BackForwardList9::new(2, usize::MAX);
        front.push9(BfItem9::new("https://z.example/1", "1"));
        front.push9(BfItem9::new("https://z.example/2", "2"));
        front.go_back9();
        front.replace_current9(BfItem9::new("https://z.example/1b", "1b"));
        assert_eq!(front.current_item9().unwrap().title, "1b");
        assert_eq!(front.len9(), 2);
    }

    fn spec(filter: &str, action: RuleAction9) -> RuleSpec9 {
        RuleSpec9 {
            trigger: RuleTrigger9::new(filter),
            action,
        }
    }

    #[test]
    fn rule_compile_collects_problems() {
        let mut both_domains = spec("*", RuleAction9::Block);
        both_domains.trigger.if_domains = vec!["a.example".to_string()];
        both_domains.trigger.unless_domains = vec!["b.example".to_string()];
        let specs = vec![
            spec("", RuleAction9::Block),
            spec("*", RuleAction9::CssDisplayNone("  ".to_string())),
            both_domains,
        ];
        let errors = compile_rule_list9(specs).unwrap_err();
        assert_eq!(errors.len(), 3);
        assert_eq!(errors[0].rule_index, 0);
        assert_eq!(errors[2].rule_index, 2);
        let ok = compile_rule_list9(vec![spec("*", RuleAction9::Block)]).unwrap();
        assert_eq!(ok.len9(), 1);
    }

    #[test]
    fn rule_evaluation_order_and_rewrites() {
        let mut css = spec("*tracker*", RuleAction9::CssDisplayNone(".ad".to_string()));
        css.trigger.resource_types = vec!["script".to_string()];
        let mut third_party_block = spec("*tracker*", RuleAction9::Block);
        third_party_block.trigger.first_party = Some(false);
        let specs = vec![
            spec("http://*", RuleAction9::MakeHttps),
            css,
            third_party_block,
            spec("*example.com/ok*", RuleAction9::IgnorePreviousRules),
        ];
        let list = compile_rule_list9(specs).unwrap();
        // Third-party tracker script: https rewrite,
        // CSS, and block all apply.
        let outcome = evaluate_rules9(
            &list,
            "http://tracker.example/ad.js",
            "script",
            "https://news.example/",
        );
        assert!(outcome.blocked);
        assert_eq!(outcome.css_selectors, vec![".ad".to_string()]);
        assert_eq!(outcome.url, "https://tracker.example/ad.js");
        assert_eq!(outcome.matched, vec![0, 1, 2]);
        // First-party: the third-party block skips.
        let outcome = evaluate_rules9(
            &list,
            "http://tracker.example/ad.js",
            "script",
            "https://tracker.example/",
        );
        assert!(!outcome.blocked);
        assert_eq!(outcome.matched, vec![0, 1]);
        // ignore-previous-rules clears the block.
        let outcome = evaluate_rules9(
            &list,
            "https://tracker.example.com/ok",
            "document",
            "https://news.example/",
        );
        assert!(!outcome.blocked);
        assert_eq!(outcome.matched, vec![2, 3]);
    }

    #[test]
    fn rule_domain_conditions() {
        let mut only = spec("*", RuleAction9::BlockCookies);
        only.trigger.if_domains = vec!["*.example.com".to_string()];
        let mut except = spec("*", RuleAction9::Block);
        except.trigger.unless_domains = vec!["safe.example.com".to_string()];
        let list = compile_rule_list9(vec![only, except]).unwrap();
        let outcome = evaluate_rules9(
            &list,
            "https://ads.example.com/x",
            "image",
            "https://news.example/",
        );
        assert!(outcome.cookies_blocked);
        assert!(outcome.blocked);
        let outcome = evaluate_rules9(
            &list,
            "https://safe.example.com/x",
            "image",
            "https://news.example/",
        );
        assert!(outcome.cookies_blocked);
        assert!(!outcome.blocked);
        let outcome = evaluate_rules9(
            &list,
            "https://other.org/x",
            "image",
            "https://news.example/",
        );
        assert!(!outcome.cookies_blocked);
        assert!(outcome.blocked);
    }

    #[test]
    fn engagement_index_needs_visits() {
        let mut stats = PlaybackStats9 {
            visits: 4,
            significant: 4,
            user_started: 0,
        };
        assert_eq!(media_engagement_index9(&stats), 0);
        stats.visits = 10;
        stats.significant = 7;
        assert_eq!(media_engagement_index9(&stats), 700);
        stats.significant = 20;
        assert_eq!(media_engagement_index9(&stats), 1000);
    }

    #[test]
    fn autoplay_policy_layers_overrides() {
        let mut policy = AutoplayPolicy9::new();
        // No history: audible autoplay is muted-only.
        assert_eq!(
            policy.decide9("https://video.example", false, false, true),
            AutoplayDecision7::AllowMutedOnly
        );
        // Build engagement: 10 visits, 8 significant.
        for _ in 0..10 {
            policy.record_visit9("https://video.example");
        }
        for _ in 0..8 {
            policy.record_playback9("https://video.example", 30, true, 640, 360, false);
        }
        // Short or tiny playbacks do not count.
        policy.record_playback9("https://video.example", 3, true, 640, 360, false);
        policy.record_playback9("https://video.example", 30, true, 100, 80, false);
        assert_eq!(policy.engagement9("https://video.example"), 800);
        assert_eq!(
            policy.decide9("https://video.example", false, false, true),
            AutoplayDecision7::Allow
        );
        // A Block override mutes audible autoplay but
        // lets muted media play.
        policy.set_override9("https://video.example", SiteAutoplay9::Block);
        assert_eq!(
            policy.decide9("https://video.example", false, false, true),
            AutoplayDecision7::AllowMutedOnly
        );
        assert_eq!(
            policy.decide9("https://video.example", true, false, true),
            AutoplayDecision7::Allow
        );
        // An Allow override permits a fresh origin.
        policy.set_override9("https://fresh.example", SiteAutoplay9::Allow);
        assert_eq!(
            policy.decide9("https://fresh.example", false, false, true),
            AutoplayDecision7::Allow
        );
        assert_eq!(policy.decisions9(), 5);
        assert_eq!(policy.allowed9(), 3);
        assert_eq!(policy.muted_only9(), 2);
        assert_eq!(policy.blocked9(), 0);
    }
}
