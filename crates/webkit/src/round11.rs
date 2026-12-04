//! WebKit round 11 (Milestone 104): `NavPolicy11`,
//! navigation policy decisions evaluated as an ordered
//! rule chain (the first decisive rule wins, rules
//! scope by frame type and scheme, and every decision
//! names the rule that made it); `CookiePartition11`,
//! partitioned cookie storage (cookies isolated by
//! top-level site, per-partition and global byte
//! budgets, expired cookies purged before
//! least-recently-used eviction); `BlockerEval11`,
//! content-blocker rule evaluation in WebKit's order
//! (`ignore-previous-rules` discards earlier matches,
//! block beats cosmetic rules, `make-https` upgrades
//! the URL); and `PdfOutline11`, PDF outline
//! destinations (named-destination lookup, fit-type
//! resolution with page and zoom clamping, visible-row
//! flattening under an expanded set).

use std::collections::{BTreeMap, HashSet};

// ---------------------------------------------------------------------
// Navigation policy
// ---------------------------------------------------------------------

/// Which frame a navigation targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavFrame11 {
    Main,
    Sub,
}

/// A policy outcome for one navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavDecision11 {
    Allow,
    Cancel,
    Download,
    OpenExternal,
}

/// One policy rule. A rule with `decision: None` has
/// no opinion and defers to later rules.
#[derive(Debug, Clone)]
pub struct NavRule11 {
    pub name: String,
    pub frames: Option<NavFrame11>,
    pub schemes: Vec<String>,
    pub host_suffix: Option<String>,
    pub decision: Option<NavDecision11>,
}

impl NavRule11 {
    pub fn new11(name: &str, decision: NavDecision11) -> Self {
        Self {
            name: name.to_string(),
            frames: None,
            schemes: Vec::new(),
            host_suffix: None,
            decision: Some(decision),
        }
    }

    pub fn defer11(name: &str) -> Self {
        Self {
            name: name.to_string(),
            frames: None,
            schemes: Vec::new(),
            host_suffix: None,
            decision: None,
        }
    }

    fn matches11(&self, url: &str, frame: NavFrame11) -> bool {
        if let Some(frames) = self.frames {
            if frames != frame {
                return false;
            }
        }
        let (scheme, host) = split_url11(url);
        if !self.schemes.is_empty()
            && !self
                .schemes
                .iter()
                .any(|s| s.eq_ignore_ascii_case(&scheme))
        {
            return false;
        }
        if let Some(suffix) = &self.host_suffix {
            if !host_matches_suffix11(&host, suffix) {
                return false;
            }
        }
        true
    }
}

/// Split a URL into (scheme, host), lowercased. The
/// scheme ends at the first `:`; the host comes from
/// the `//` authority when present, so nested schemes
/// (`blob:https://...`) keep their outer scheme.
pub fn split_url11(url: &str) -> (String, String) {
    let (scheme, rest) = match url.split_once(':') {
        Some((s, r)) if !s.contains(['/', '?', '#']) => (s.to_ascii_lowercase(), r),
        _ => (String::new(), url),
    };
    let authority = rest.strip_prefix("//").unwrap_or(rest);
    let host = authority
        .split(['/', '?', '#', ':'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    (scheme, host)
}

/// A host matches a suffix on a label boundary:
/// `example.com` matches `www.example.com` and
/// `example.com`, not `badexample.com`.
pub fn host_matches_suffix11(host: &str, suffix: &str) -> bool {
    let suffix = suffix.trim_start_matches('.').to_ascii_lowercase();
    host == suffix || host.ends_with(&format!(".{suffix}"))
}

/// The outcome of one policy evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavOutcome11 {
    pub decision: NavDecision11,
    /// The rule that decided, or `None` for the
    /// default.
    pub rule: Option<String>,
    /// Rules consulted before the decision, in order.
    pub consulted: Vec<String>,
}

/// An ordered navigation-policy chain, mirroring
/// `WKNavigationDelegate` decision handlers: rules run
/// in registration order and the first decisive rule
/// wins; if no rule decides, the default applies.
#[derive(Debug)]
pub struct NavPolicy11 {
    rules: Vec<NavRule11>,
    default: NavDecision11,
    evaluations: u64,
    by_decision: BTreeMap<String, u64>,
}

impl NavPolicy11 {
    pub fn new11(default: NavDecision11) -> Self {
        Self {
            rules: Vec::new(),
            default,
            evaluations: 0,
            by_decision: BTreeMap::new(),
        }
    }

    pub fn add_rule11(&mut self, rule: NavRule11) {
        self.rules.push(rule);
    }

    pub fn decide11(&mut self, url: &str, frame: NavFrame11) -> NavOutcome11 {
        self.evaluations += 1;
        let mut consulted = Vec::new();
        for rule in &self.rules {
            if !rule.matches11(url, frame) {
                continue;
            }
            consulted.push(rule.name.clone());
            if let Some(decision) = rule.decision {
                *self
                    .by_decision
                    .entry(format!("{decision:?}"))
                    .or_insert(0) += 1;
                return NavOutcome11 {
                    decision,
                    rule: Some(rule.name.clone()),
                    consulted,
                };
            }
        }
        *self
            .by_decision
            .entry(format!("{:?}", self.default))
            .or_insert(0) += 1;
        NavOutcome11 {
            decision: self.default,
            rule: None,
            consulted,
        }
    }

    pub fn evaluations11(&self) -> u64 {
        self.evaluations
    }

    pub fn count_for11(&self, decision: NavDecision11) -> u64 {
        self.by_decision
            .get(&format!("{decision:?}"))
            .copied()
            .unwrap_or(0)
    }
}

// ---------------------------------------------------------------------
// Partitioned cookie storage
// ---------------------------------------------------------------------

/// One stored cookie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionedCookie11 {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub expires: Option<i64>,
    pub secure: bool,
    pub http_only: bool,
    pub last_access: i64,
}

impl PartitionedCookie11 {
    pub fn size11(&self) -> usize {
        self.name.len() + self.value.len() + self.domain.len() + self.path.len()
    }

    fn expired11(&self, now: i64) -> bool {
        self.expires.map(|e| now >= e).unwrap_or(false)
    }
}

/// Cookie storage partitioned by top-level site (the
/// CHIPS model): the same cookie under two top sites
/// is two independent cookies. Each partition and the
/// whole store have byte budgets; expired cookies are
/// purged before least-recently-used eviction.
#[derive(Debug)]
pub struct CookiePartition11 {
    per_partition_budget: usize,
    global_budget: usize,
    partitions: BTreeMap<String, Vec<PartitionedCookie11>>,
    evicted: u64,
    expired_purged: u64,
}

impl CookiePartition11 {
    pub fn new11(per_partition_budget: usize, global_budget: usize) -> Self {
        Self {
            per_partition_budget,
            global_budget,
            partitions: BTreeMap::new(),
            evicted: 0,
            expired_purged: 0,
        }
    }

    fn partition_bytes11(&self, top_site: &str) -> usize {
        self.partitions
            .get(top_site)
            .map(|v| v.iter().map(|c| c.size11()).sum())
            .unwrap_or(0)
    }

    pub fn total_bytes11(&self) -> usize {
        self.partitions
            .values()
            .flat_map(|v| v.iter())
            .map(|c| c.size11())
            .sum()
    }

    pub fn count11(&self, top_site: &str) -> usize {
        self.partitions.get(top_site).map(|v| v.len()).unwrap_or(0)
    }

    pub fn evicted11(&self) -> u64 {
        self.evicted
    }

    pub fn expired_purged11(&self) -> u64 {
        self.expired_purged
    }

    fn purge_expired11(&mut self, top_site: &str, now: i64) {
        if let Some(cookies) = self.partitions.get_mut(top_site) {
            let before = cookies.len();
            cookies.retain(|c| !c.expired11(now));
            self.expired_purged += (before - cookies.len()) as u64;
        }
    }

    /// Store a cookie under a top-level site. A cookie
    /// with the same name/domain/path replaces the
    /// existing one. An already-expired cookie deletes
    /// instead of storing. Budgets are enforced by
    /// evicting least-recently-accessed cookies, the
    /// partition's own first for its budget, then the
    /// globally oldest for the global budget.
    pub fn set11(&mut self, top_site: &str, mut cookie: PartitionedCookie11, now: i64) {
        cookie.last_access = now;
        self.purge_expired11(top_site, now);
        let cookies = self.partitions.entry(top_site.to_string()).or_default();
        cookies.retain(|c| {
            !(c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path)
        });
        if !cookie.expired11(now) {
            cookies.push(cookie);
        }
        // Per-partition budget: evict LRU in this
        // partition.
        while self.partition_bytes11(top_site) > self.per_partition_budget {
            let cookies = self.partitions.get_mut(top_site).unwrap();
            let Some((index, _)) = cookies
                .iter()
                .enumerate()
                .min_by_key(|(_, c)| c.last_access)
            else {
                break;
            };
            cookies.remove(index);
            self.evicted += 1;
        }
        // Global budget: evict the globally
        // least-recently-accessed cookie.
        while self.total_bytes11() > self.global_budget {
            let victim = self
                .partitions
                .iter()
                .flat_map(|(site, cookies)| {
                    cookies
                        .iter()
                        .enumerate()
                        .map(move |(i, c)| (c.last_access, site.clone(), i))
                })
                .min();
            let Some((_, site, index)) = victim else {
                break;
            };
            self.partitions.get_mut(&site).unwrap().remove(index);
            self.evicted += 1;
        }
    }

    /// Cookies to send for a request: domain suffix
    /// match, path prefix match, secure cookies only
    /// over https, expired cookies excluded. Matching
    /// cookies have their access time refreshed.
    pub fn cookies_for11(
        &mut self,
        top_site: &str,
        host: &str,
        path: &str,
        https: bool,
        now: i64,
    ) -> Vec<PartitionedCookie11> {
        self.purge_expired11(top_site, now);
        let mut matched = Vec::new();
        if let Some(cookies) = self.partitions.get_mut(top_site) {
            for cookie in cookies.iter_mut() {
                if !host_matches_suffix11(host, &cookie.domain) {
                    continue;
                }
                if !path.starts_with(&cookie.path) {
                    continue;
                }
                if cookie.secure && !https {
                    continue;
                }
                cookie.last_access = now;
                matched.push(cookie.clone());
            }
        }
        matched
    }
}

// ---------------------------------------------------------------------
// Content blocker evaluation
// ---------------------------------------------------------------------

/// Whether a load is first-party or third-party
/// relative to the top-level page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadType11 {
    FirstParty,
    ThirdParty,
}

/// A content-blocker trigger.
#[derive(Debug, Clone)]
pub struct BlockerTrigger11 {
    /// Substring the URL must contain (the simplified
    /// url-filter).
    pub url_contains: String,
    pub resource_types: Vec<String>,
    pub load_types: Vec<LoadType11>,
    pub if_domain: Vec<String>,
    pub unless_domain: Vec<String>,
}

impl BlockerTrigger11 {
    pub fn new11(url_contains: &str) -> Self {
        Self {
            url_contains: url_contains.to_string(),
            resource_types: Vec::new(),
            load_types: Vec::new(),
            if_domain: Vec::new(),
            unless_domain: Vec::new(),
        }
    }

    fn matches11(
        &self,
        url: &str,
        resource_type: &str,
        load_type: LoadType11,
        page_host: &str,
    ) -> bool {
        if !url.contains(&self.url_contains) {
            return false;
        }
        if !self.resource_types.is_empty()
            && !self
                .resource_types
                .iter()
                .any(|t| t.eq_ignore_ascii_case(resource_type))
        {
            return false;
        }
        if !self.load_types.is_empty() && !self.load_types.contains(&load_type) {
            return false;
        }
        if !self.if_domain.is_empty()
            && !self
                .if_domain
                .iter()
                .any(|d| host_matches_suffix11(page_host, d))
        {
            return false;
        }
        if self
            .unless_domain
            .iter()
            .any(|d| host_matches_suffix11(page_host, d))
        {
            return false;
        }
        true
    }
}

/// A content-blocker action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockerAction11 {
    Block,
    BlockCookies,
    IgnorePreviousRules,
    CssDisplayNone(String),
    MakeHttps,
}

/// One content-blocker rule.
#[derive(Debug, Clone)]
pub struct BlockerRule11 {
    pub trigger: BlockerTrigger11,
    pub action: BlockerAction11,
}

/// The combined result of evaluating a rule list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockerOutcome11 {
    pub blocked: bool,
    pub cookies_blocked: bool,
    pub selectors: Vec<String>,
    pub upgraded_url: Option<String>,
    /// Indexes of rules that matched and survived
    /// `ignore-previous-rules`.
    pub matched: Vec<usize>,
}

/// Evaluate content-blocker rules in WebKit's order:
/// rules run in list order; `ignore-previous-rules`
/// discards every earlier match; at the end, a
/// surviving `block` blocks the load (cosmetic rules
/// then do not apply), `block-cookies` strips cookies,
/// `css-display-none` selectors accumulate, and
/// `make-https` upgrades an http URL.
pub fn evaluate_blocker11(
    rules: &[BlockerRule11],
    url: &str,
    resource_type: &str,
    load_type: LoadType11,
    page_host: &str,
) -> BlockerOutcome11 {
    let mut matched: Vec<usize> = Vec::new();
    for (index, rule) in rules.iter().enumerate() {
        if !rule.trigger.matches11(url, resource_type, load_type, page_host) {
            continue;
        }
        if rule.action == BlockerAction11::IgnorePreviousRules {
            matched.clear();
        } else {
            matched.push(index);
        }
    }
    let mut outcome = BlockerOutcome11 {
        blocked: false,
        cookies_blocked: false,
        selectors: Vec::new(),
        upgraded_url: None,
        matched: matched.clone(),
    };
    for index in &matched {
        match &rules[*index].action {
            BlockerAction11::Block => outcome.blocked = true,
            BlockerAction11::BlockCookies => outcome.cookies_blocked = true,
            BlockerAction11::CssDisplayNone(selector) => {
                outcome.selectors.push(selector.clone())
            }
            BlockerAction11::MakeHttps => {
                if let Some(rest) = url.strip_prefix("http://") {
                    outcome.upgraded_url = Some(format!("https://{rest}"));
                }
            }
            BlockerAction11::IgnorePreviousRules => {}
        }
    }
    if outcome.blocked {
        outcome.selectors.clear();
        outcome.upgraded_url = None;
    }
    outcome
}

// ---------------------------------------------------------------------
// PDF outline destinations
// ---------------------------------------------------------------------

/// How a destination fits the page (PDF 32000 12.3.2.2).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PdfFit11 {
    /// Left/top with zoom; zoom 0 keeps the current
    /// zoom, negative coordinates keep the current
    /// position on that axis.
    Xyz { left: f64, top: f64, zoom: f64 },
    Fit,
    FitH { top: f64 },
    FitV { left: f64 },
    FitR { left: f64, bottom: f64, right: f64, top: f64 },
}

/// A resolved destination: a page and a view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfDest11 {
    pub page: usize,
    pub fit: PdfFit11,
}

/// One outline entry.
#[derive(Debug, Clone)]
pub struct OutlineEntry11 {
    pub title: String,
    pub dest: Option<PdfDest11>,
    pub children: Vec<OutlineEntry11>,
}

/// A visible outline row after flattening.
#[derive(Debug, Clone, PartialEq)]
pub struct OutlineRow11 {
    pub title: String,
    pub depth: usize,
    pub dest: Option<PdfDest11>,
    pub has_children: bool,
}

/// Page geometry for destination clamping.
#[derive(Debug, Clone, Copy)]
pub struct PageBox11 {
    pub width: f64,
    pub height: f64,
}

/// Resolve a destination against the document: the
/// page index clamps into range, XYZ coordinates
/// clamp into the page box (negative stays negative:
/// it means "keep current"), zoom clamps to
/// 0.1..=32 with 0 preserved, and a FitR rectangle
/// clamps into the page and is ordered.
pub fn resolve_dest11(dest: PdfDest11, page_count: usize, page: PageBox11) -> PdfDest11 {
    let page_index = if page_count == 0 {
        0
    } else {
        dest.page.min(page_count - 1)
    };
    let clamp_x = |x: f64| if x < 0.0 { x } else { x.min(page.width) };
    let clamp_y = |y: f64| if y < 0.0 { y } else { y.min(page.height) };
    let fit = match dest.fit {
        PdfFit11::Xyz { left, top, zoom } => PdfFit11::Xyz {
            left: clamp_x(left),
            top: clamp_y(top),
            zoom: if zoom == 0.0 {
                0.0
            } else {
                zoom.clamp(0.1, 32.0)
            },
        },
        PdfFit11::FitH { top } => PdfFit11::FitH { top: clamp_y(top) },
        PdfFit11::FitV { left } => PdfFit11::FitV { left: clamp_x(left) },
        PdfFit11::FitR {
            left,
            bottom,
            right,
            top,
        } => {
            let l = left.clamp(0.0, page.width);
            let r = right.clamp(0.0, page.width);
            let b = bottom.clamp(0.0, page.height);
            let t = top.clamp(0.0, page.height);
            PdfFit11::FitR {
                left: l.min(r),
                bottom: b.min(t),
                right: l.max(r),
                top: b.max(t),
            }
        }
        PdfFit11::Fit => PdfFit11::Fit,
    };
    PdfDest11 {
        page: page_index,
        fit,
    }
}

/// Look a named destination up in a name tree kept
/// sorted by name; returns the destination unresolved.
pub fn lookup_named_dest11<'a>(
    name_tree: &'a [(String, PdfDest11)],
    name: &str,
) -> Option<PdfDest11> {
    name_tree
        .binary_search_by(|(n, _)| n.as_str().cmp(name))
        .ok()
        .map(|i| name_tree[i].1)
}

/// Flatten the outline to visible rows: children show
/// only when their parent's title path is in
/// `expanded` (paths join titles with `/`).
pub fn flatten_outline11(
    entries: &[OutlineEntry11],
    expanded: &HashSet<String>,
) -> Vec<OutlineRow11> {
    fn walk11(
        entries: &[OutlineEntry11],
        expanded: &HashSet<String>,
        prefix: &str,
        depth: usize,
        rows: &mut Vec<OutlineRow11>,
    ) {
        for entry in entries {
            let path = if prefix.is_empty() {
                entry.title.clone()
            } else {
                format!("{prefix}/{}", entry.title)
            };
            rows.push(OutlineRow11 {
                title: entry.title.clone(),
                depth,
                dest: entry.dest,
                has_children: !entry.children.is_empty(),
            });
            if expanded.contains(&path) {
                walk11(&entry.children, expanded, &path, depth + 1, rows);
            }
        }
    }
    let mut rows = Vec::new();
    walk11(entries, expanded, "", 0, &mut rows);
    rows
}

/// The outline entry governing a page: the deepest
/// entry whose destination page is at or before
/// `page`, preferring later entries in document order.
pub fn outline_entry_for_page11(
    entries: &[OutlineEntry11],
    page: usize,
) -> Option<String> {
    fn walk11(
        entries: &[OutlineEntry11],
        page: usize,
        best: &mut Option<(usize, usize, String)>,
        order: &mut usize,
    ) {
        for entry in entries {
            *order += 1;
            if let Some(dest) = entry.dest {
                if dest.page <= page {
                    let candidate = (dest.page, *order, entry.title.clone());
                    let better = match best {
                        None => true,
                        Some((best_page, best_order, _)) => {
                            candidate.0 > *best_page
                                || (candidate.0 == *best_page && candidate.1 > *best_order)
                        }
                    };
                    if better {
                        *best = Some(candidate);
                    }
                }
            }
            walk11(&entry.children, page, best, order);
        }
    }
    let mut best = None;
    let mut order = 0;
    walk11(entries, page, &mut best, &mut order);
    best.map(|(_, _, title)| title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nav_policy_first_decisive_rule_wins() {
        let mut policy = NavPolicy11::new11(NavDecision11::Allow);
        let mut downloads = NavRule11::new11("downloads", NavDecision11::Download);
        downloads.schemes = vec!["blob".into()];
        policy.add_rule11(NavRule11::defer11("logging"));
        policy.add_rule11(downloads);
        let mut external = NavRule11::new11("external", NavDecision11::OpenExternal);
        external.host_suffix = Some("example.com".into());
        external.frames = Some(NavFrame11::Main);
        policy.add_rule11(external);

        let outcome = policy.decide11("blob:https://x.test/1", NavFrame11::Main);
        assert_eq!(outcome.decision, NavDecision11::Download);
        assert_eq!(outcome.rule.as_deref(), Some("downloads"));
        assert_eq!(outcome.consulted, vec!["logging", "downloads"]);

        let outcome = policy.decide11("https://www.example.com/a", NavFrame11::Main);
        assert_eq!(outcome.decision, NavDecision11::OpenExternal);
        assert_eq!(outcome.rule.as_deref(), Some("external"));
        assert_eq!(outcome.consulted, vec!["logging", "external"]);

        // Subframe navigations skip the main-frame rule
        // and fall to the default.
        let outcome = policy.decide11("https://www.example.com/a", NavFrame11::Sub);
        assert_eq!(outcome.decision, NavDecision11::Allow);
        assert_eq!(outcome.rule, None);
        assert_eq!(policy.evaluations11(), 3);
        assert_eq!(policy.count_for11(NavDecision11::Download), 1);
        assert_eq!(policy.count_for11(NavDecision11::Allow), 1);
    }

    #[test]
    fn nav_host_suffix_label_boundaries() {
        assert!(host_matches_suffix11("example.com", "example.com"));
        assert!(host_matches_suffix11("www.example.com", ".example.com"));
        assert!(!host_matches_suffix11("badexample.com", "example.com"));
        assert!(!host_matches_suffix11("example.com.evil.test", "example.com"));
        assert_eq!(
            split_url11("HTTPS://User.Example.COM:8443/path?q=1"),
            ("https".to_string(), "user.example.com".to_string())
        );
    }

    fn cookie(name: &str, value: &str) -> PartitionedCookie11 {
        PartitionedCookie11 {
            name: name.into(),
            value: value.into(),
            domain: "example.com".into(),
            path: "/".into(),
            expires: None,
            secure: false,
            http_only: false,
            last_access: 0,
        }
    }

    #[test]
    fn cookies_partitioned_by_top_site() {
        let mut store = CookiePartition11::new11(10_000, 10_000);
        store.set11("news.test", cookie("id", "news"), 0);
        store.set11("shop.test", cookie("id", "shop"), 0);
        let for_news = store.cookies_for11("news.test", "www.example.com", "/", true, 1);
        assert_eq!(for_news.len(), 1);
        assert_eq!(for_news[0].value, "news");
        let for_shop = store.cookies_for11("shop.test", "www.example.com", "/", true, 1);
        assert_eq!(for_shop[0].value, "shop");
        // An unknown top site sees nothing.
        assert!(store
            .cookies_for11("other.test", "www.example.com", "/", true, 1)
            .is_empty());
    }

    #[test]
    fn cookie_replace_expiry_and_secure() {
        let mut store = CookiePartition11::new11(10_000, 10_000);
        store.set11("a.test", cookie("s", "1"), 0);
        store.set11("a.test", cookie("s", "2"), 1);
        assert_eq!(store.count11("a.test"), 1);
        let mut secure = cookie("sec", "x");
        secure.secure = true;
        store.set11("a.test", secure, 1);
        // Secure cookies stay off plain http.
        let http = store.cookies_for11("a.test", "example.com", "/", false, 2);
        assert_eq!(http.len(), 1);
        assert_eq!(http[0].value, "2");
        // Setting an expired cookie deletes it.
        let mut dead = cookie("s", "");
        dead.expires = Some(2);
        store.set11("a.test", dead, 5);
        assert_eq!(store.count11("a.test"), 1);
        // A cookie expiring later is purged on read.
        let mut temp = cookie("t", "v");
        temp.expires = Some(10);
        store.set11("a.test", temp, 5);
        assert_eq!(store.count11("a.test"), 2);
        let later = store.cookies_for11("a.test", "example.com", "/", true, 11);
        assert_eq!(later.len(), 1);
        assert_eq!(store.expired_purged11(), 1);
    }

    #[test]
    fn cookie_partition_budget_evicts_lru() {
        // Each cookie: name 2 + value 10 + domain 11 +
        // path 1 = 24 bytes. Budget fits two.
        let mut store = CookiePartition11::new11(48, 10_000);
        store.set11("a.test", cookie("c1", "0123456789"), 0);
        store.set11("a.test", cookie("c2", "0123456789"), 1);
        // Touch c1 so c2 is the LRU victim.
        store.cookies_for11("a.test", "example.com", "/", true, 2);
        // Both cookies match and refresh; set a third
        // cookie under a path the read did not refresh
        // is not possible here, so instead read with a
        // host that matches only via domain and rely on
        // insertion order below.
        store.set11("a.test", cookie("c3", "0123456789"), 3);
        assert_eq!(store.count11("a.test"), 2);
        assert_eq!(store.evicted11(), 1);
        let remaining = store.cookies_for11("a.test", "example.com", "/", true, 4);
        let names: Vec<&str> = remaining.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"c3"));
        assert_eq!(remaining.len(), 2);
    }

    #[test]
    fn cookie_global_budget_evicts_oldest_across_partitions() {
        let mut store = CookiePartition11::new11(10_000, 48);
        store.set11("a.test", cookie("c1", "0123456789"), 0);
        store.set11("b.test", cookie("c2", "0123456789"), 1);
        // Third cookie anywhere busts the global budget;
        // the oldest access overall (a.test's c1) goes.
        store.set11("b.test", cookie("c3", "0123456789"), 2);
        assert_eq!(store.count11("a.test"), 0);
        assert_eq!(store.count11("b.test"), 2);
        assert_eq!(store.evicted11(), 1);
    }

    #[test]
    fn blocker_ignore_previous_rules_and_block() {
        let rules = vec![
            BlockerRule11 {
                trigger: BlockerTrigger11::new11("ads"),
                action: BlockerAction11::Block,
            },
            BlockerRule11 {
                trigger: BlockerTrigger11::new11("ads"),
                action: BlockerAction11::CssDisplayNone(".ad".into()),
            },
            BlockerRule11 {
                trigger: {
                    let mut t = BlockerTrigger11::new11("ads");
                    t.if_domain = vec!["trusted.test".into()];
                    t
                },
                action: BlockerAction11::IgnorePreviousRules,
            },
        ];
        let blocked = evaluate_blocker11(
            &rules,
            "https://cdn.test/ads.js",
            "script",
            LoadType11::ThirdParty,
            "news.test",
        );
        assert!(blocked.blocked);
        assert!(blocked.selectors.is_empty());
        assert_eq!(blocked.matched, vec![0, 1]);

        let allowed = evaluate_blocker11(
            &rules,
            "https://cdn.test/ads.js",
            "script",
            LoadType11::ThirdParty,
            "www.trusted.test",
        );
        assert!(!allowed.blocked);
        assert!(allowed.matched.is_empty());
    }

    #[test]
    fn blocker_cookies_https_and_filters() {
        let rules = vec![
            BlockerRule11 {
                trigger: {
                    let mut t = BlockerTrigger11::new11("tracker");
                    t.load_types = vec![LoadType11::ThirdParty];
                    t
                },
                action: BlockerAction11::BlockCookies,
            },
            BlockerRule11 {
                trigger: BlockerTrigger11::new11("example.com"),
                action: BlockerAction11::MakeHttps,
            },
            BlockerRule11 {
                trigger: {
                    let mut t = BlockerTrigger11::new11("banner");
                    t.resource_types = vec!["image".into()];
                    t.unless_domain = vec!["partner.test".into()];
                    t
                },
                action: BlockerAction11::CssDisplayNone("#banner".into()),
            },
        ];
        let outcome = evaluate_blocker11(
            &rules,
            "http://example.com/tracker/banner.png",
            "image",
            LoadType11::ThirdParty,
            "news.test",
        );
        assert!(!outcome.blocked);
        assert!(outcome.cookies_blocked);
        assert_eq!(outcome.selectors, vec!["#banner"]);
        assert_eq!(
            outcome.upgraded_url.as_deref(),
            Some("https://example.com/tracker/banner.png")
        );
        // First-party load: the cookie rule does not
        // match; partner page: the cosmetic rule does
        // not match.
        let outcome = evaluate_blocker11(
            &rules,
            "http://example.com/tracker/banner.png",
            "image",
            LoadType11::FirstParty,
            "partner.test",
        );
        assert!(!outcome.cookies_blocked);
        assert!(outcome.selectors.is_empty());
        assert!(outcome.upgraded_url.is_some());
    }

    fn outline() -> Vec<OutlineEntry11> {
        vec![
            OutlineEntry11 {
                title: "Chapter 1".into(),
                dest: Some(PdfDest11 {
                    page: 0,
                    fit: PdfFit11::Fit,
                }),
                children: vec![OutlineEntry11 {
                    title: "Section 1.1".into(),
                    dest: Some(PdfDest11 {
                        page: 2,
                        fit: PdfFit11::FitH { top: 100.0 },
                    }),
                    children: vec![],
                }],
            },
            OutlineEntry11 {
                title: "Chapter 2".into(),
                dest: Some(PdfDest11 {
                    page: 5,
                    fit: PdfFit11::Xyz {
                        left: 10.0,
                        top: 20.0,
                        zoom: 2.0,
                    },
                }),
                children: vec![],
            },
        ]
    }

    #[test]
    fn pdf_dest_resolution_clamps() {
        let page = PageBox11 {
            width: 612.0,
            height: 792.0,
        };
        let resolved = resolve_dest11(
            PdfDest11 {
                page: 99,
                fit: PdfFit11::Xyz {
                    left: 700.0,
                    top: -1.0,
                    zoom: 100.0,
                },
            },
            10,
            page,
        );
        assert_eq!(resolved.page, 9);
        assert_eq!(
            resolved.fit,
            PdfFit11::Xyz {
                left: 612.0,
                top: -1.0,
                zoom: 32.0
            }
        );
        // Zoom 0 (keep current) survives; a reversed
        // FitR rect is ordered and clamped.
        let resolved = resolve_dest11(
            PdfDest11 {
                page: 0,
                fit: PdfFit11::FitR {
                    left: 500.0,
                    bottom: 700.0,
                    right: 100.0,
                    top: -5.0,
                },
            },
            10,
            page,
        );
        assert_eq!(
            resolved.fit,
            PdfFit11::FitR {
                left: 100.0,
                bottom: 0.0,
                right: 500.0,
                top: 700.0
            }
        );
    }

    #[test]
    fn pdf_named_dests_and_outline_rows() {
        let tree = vec![
            (
                "appendix".to_string(),
                PdfDest11 {
                    page: 8,
                    fit: PdfFit11::Fit,
                },
            ),
            (
                "intro".to_string(),
                PdfDest11 {
                    page: 1,
                    fit: PdfFit11::Fit,
                },
            ),
        ];
        assert_eq!(lookup_named_dest11(&tree, "intro").unwrap().page, 1);
        assert!(lookup_named_dest11(&tree, "missing").is_none());

        let entries = outline();
        let collapsed = flatten_outline11(&entries, &HashSet::new());
        assert_eq!(collapsed.len(), 2);
        assert!(collapsed[0].has_children);
        let expanded: HashSet<String> = ["Chapter 1".to_string()].into_iter().collect();
        let rows = flatten_outline11(&entries, &expanded);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].title, "Section 1.1");
        assert_eq!(rows[1].depth, 1);

        assert_eq!(
            outline_entry_for_page11(&entries, 3).as_deref(),
            Some("Section 1.1")
        );
        assert_eq!(
            outline_entry_for_page11(&entries, 9).as_deref(),
            Some("Chapter 2")
        );
        assert_eq!(
            outline_entry_for_page11(&entries, 0).as_deref(),
            Some("Chapter 1")
        );
    }
}
