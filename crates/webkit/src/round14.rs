//! WebKit round 14 (Milestone 116):
//! `CookieJar14`, cookie storage with SameSite
//! and partitioning rules (Lax/Strict/None
//! enforcement by request context, partitioned
//! cookies keyed by the top-level site, Secure
//! cookies withheld from plain HTTP, host-only
//! versus domain cookies, expiry); `FindInPage14`,
//! find-in-page matching (case and diacritic
//! folding, overlapping matches, next/previous
//! navigation wrapping around the document);
//! `DownloadQueue14`, a download queue with a
//! concurrency cap (queued downloads start as
//! slots free, byte-range resume offsets,
//! aggregate progress, per-download speed
//! estimates); and `PermissionGate14`, media
//! capture permission decisions (per-origin
//! camera/microphone grants, prompt-once
//! decisions persisted, subframe requests
//! inheriting the top frame's grant only when
//! the embedder allows it).

use std::collections::{HashMap, VecDeque};

// ---------------------------------------------------------------------
// Cookie storage with SameSite and partitioning
// ---------------------------------------------------------------------

/// SameSite attribute values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameSite14 {
    Strict,
    Lax,
    None,
}

/// One stored cookie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie14 {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub host_only: bool,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: SameSite14,
    /// Partition key (top-level site) for
    /// partitioned cookies; None is unpartitioned.
    pub partition: Option<String>,
    pub expires_at_ms: Option<u64>,
}

/// The request context a cookie decision is
/// made for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookieRequest14 {
    pub host: String,
    pub path: String,
    pub secure_transport: bool,
    /// The top-level site of the page making the
    /// request; equal to `host`'s site for
    /// first-party requests.
    pub top_level_site: String,
    pub top_level_navigation: bool,
    pub safe_method: bool,
}

/// Why a cookie was refused at set time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CookieSetError14 {
    /// SameSite=None requires Secure.
    NoneWithoutSecure,
    /// A partitioned cookie requires Secure and
    /// SameSite=None.
    PartitionRequiresSecureNone,
    /// The cookie's domain does not domain-match
    /// the setting host.
    DomainMismatch,
    /// A Secure cookie set from an insecure
    /// origin.
    SecureFromInsecure,
}

/// The site (registrable domain, reduced to the
/// last two labels) of a host.
pub fn site_of14(host: &str) -> String {
    let labels: Vec<&str> = host.rsplit('.').collect();
    if labels.len() <= 2 {
        return host.to_string();
    }
    format!("{}.{}", labels[1], labels[0])
}

/// Domain match: exact host, or the host ends
/// with the domain at a label boundary.
pub fn domain_matches14(host: &str, domain: &str) -> bool {
    host == domain || host.ends_with(&format!(".{domain}"))
}

/// Path match per RFC 6265 section 5.1.4.
pub fn path_matches14(request_path: &str, cookie_path: &str) -> bool {
    if request_path == cookie_path {
        return true;
    }
    if !request_path.starts_with(cookie_path) {
        return false;
    }
    cookie_path.ends_with('/') || request_path[cookie_path.len()..].starts_with('/')
}

/// The cookie jar. Set-time validation enforces
/// the modern rules; send-time selection applies
/// domain, path, Secure, expiry, SameSite, and
/// partition filtering, longest path first.
#[derive(Debug, Clone, Default)]
pub struct CookieJar14 {
    cookies: Vec<Cookie14>,
}

impl CookieJar14 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, cookie: Cookie14, setting_host: &str, secure_origin: bool) -> Result<(), CookieSetError14> {
        if cookie.same_site == SameSite14::None && !cookie.secure {
            return Err(CookieSetError14::NoneWithoutSecure);
        }
        if cookie.partition.is_some()
            && !(cookie.secure && cookie.same_site == SameSite14::None)
        {
            return Err(CookieSetError14::PartitionRequiresSecureNone);
        }
        if !domain_matches14(setting_host, &cookie.domain) {
            return Err(CookieSetError14::DomainMismatch);
        }
        if cookie.secure && !secure_origin {
            return Err(CookieSetError14::SecureFromInsecure);
        }
        // Replace any cookie with the same
        // identity (name, domain, path, partition).
        self.cookies.retain(|c| {
            !(c.name == cookie.name
                && c.domain == cookie.domain
                && c.path == cookie.path
                && c.partition == cookie.partition)
        });
        self.cookies.push(cookie);
        Ok(())
    }

    fn sendable(&self, cookie: &Cookie14, request: &CookieRequest14, now_ms: u64) -> bool {
        if let Some(expires) = cookie.expires_at_ms {
            if now_ms >= expires {
                return false;
            }
        }
        if cookie.host_only {
            if request.host != cookie.domain {
                return false;
            }
        } else if !domain_matches14(&request.host, &cookie.domain) {
            return false;
        }
        if !path_matches14(&request.path, &cookie.path) {
            return false;
        }
        if cookie.secure && !request.secure_transport {
            return false;
        }
        // Partitioned cookies travel only under
        // their partition's top-level site.
        if let Some(partition) = &cookie.partition {
            if *partition != request.top_level_site {
                return false;
            }
            return true;
        }
        let first_party = site_of14(&request.host) == request.top_level_site;
        match cookie.same_site {
            SameSite14::Strict => first_party,
            SameSite14::Lax => {
                first_party || (request.top_level_navigation && request.safe_method)
            }
            SameSite14::None => true,
        }
    }

    /// Cookies to send, longest path first (then
    /// earliest set), as `name=value` pairs.
    pub fn cookies_for(&self, request: &CookieRequest14, now_ms: u64) -> Vec<(String, String)> {
        let mut sendable: Vec<(usize, &Cookie14)> = self
            .cookies
            .iter()
            .enumerate()
            .filter(|(_, c)| self.sendable(c, request, now_ms))
            .collect();
        sendable.sort_by(|a, b| {
            b.1.path
                .len()
                .cmp(&a.1.path.len())
                .then(a.0.cmp(&b.0))
        });
        sendable
            .iter()
            .map(|(_, c)| (c.name.clone(), c.value.clone()))
            .collect()
    }

    /// The Cookie header value for a request.
    pub fn cookie_header(&self, request: &CookieRequest14, now_ms: u64) -> String {
        self.cookies_for(request, now_ms)
            .iter()
            .map(|(n, v)| format!("{n}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }

    pub fn count(&self) -> usize {
        self.cookies.len()
    }

    /// Drop expired cookies; returns how many
    /// were removed.
    pub fn purge_expired(&mut self, now_ms: u64) -> usize {
        let before = self.cookies.len();
        self.cookies
            .retain(|c| c.expires_at_ms.map(|e| now_ms < e).unwrap_or(true));
        before - self.cookies.len()
    }
}

// ---------------------------------------------------------------------
// Find in page
// ---------------------------------------------------------------------

/// Fold a character for matching: lowercase and
/// strip common Latin diacritics.
fn fold_char14(c: char) -> char {
    let lower = c.to_lowercase().next().unwrap_or(c);
    match lower {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
        'è' | 'é' | 'ê' | 'ë' => 'e',
        'ì' | 'í' | 'î' | 'ï' => 'i',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
        'ù' | 'ú' | 'û' | 'ü' => 'u',
        'ý' | 'ÿ' => 'y',
        'ñ' => 'n',
        'ç' => 'c',
        'ß' => 'ß',
        other => other,
    }
}

fn fold_text14(text: &str) -> Vec<char> {
    text.chars().map(fold_char14).collect()
}

/// One match: character offsets in the page
/// text (end exclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FindMatch14 {
    pub start: usize,
    pub end: usize,
}

/// Find-in-page over a text snapshot. Matching
/// is case and diacritic insensitive;
/// overlapping matches are all reported.
/// Navigation moves the active match forward or
/// backward with wrap-around.
#[derive(Debug, Clone)]
pub struct FindInPage14 {
    matches: Vec<FindMatch14>,
    active: Option<usize>,
}

impl FindInPage14 {
    pub fn search(page_text: &str, query: &str) -> Self {
        let haystack = fold_text14(page_text);
        let needle = fold_text14(query);
        let mut matches = Vec::new();
        if !needle.is_empty() && needle.len() <= haystack.len() {
            for start in 0..=(haystack.len() - needle.len()) {
                if haystack[start..start + needle.len()] == needle[..] {
                    matches.push(FindMatch14 {
                        start,
                        end: start + needle.len(),
                    });
                }
            }
        }
        let active = if matches.is_empty() { None } else { Some(0) };
        Self { matches, active }
    }

    pub fn matches(&self) -> &[FindMatch14] {
        &self.matches
    }

    pub fn active(&self) -> Option<FindMatch14> {
        self.active.map(|i| self.matches[i])
    }

    /// "3 of 12" style position: (active index
    /// 1-based, total).
    pub fn position(&self) -> Option<(usize, usize)> {
        self.active.map(|i| (i + 1, self.matches.len()))
    }

    pub fn next(&mut self) -> Option<FindMatch14> {
        let i = self.active?;
        self.active = Some((i + 1) % self.matches.len());
        self.active()
    }

    pub fn previous(&mut self) -> Option<FindMatch14> {
        let i = self.active?;
        self.active = Some((i + self.matches.len() - 1) % self.matches.len());
        self.active()
    }

    /// Activate the first match at or after a
    /// character offset (where the user is
    /// reading), wrapping to the first match.
    pub fn activate_from(&mut self, offset: usize) -> Option<FindMatch14> {
        if self.matches.is_empty() {
            return None;
        }
        let idx = self
            .matches
            .iter()
            .position(|m| m.start >= offset)
            .unwrap_or(0);
        self.active = Some(idx);
        self.active()
    }
}

// ---------------------------------------------------------------------
// Download queue
// ---------------------------------------------------------------------

/// Download lifecycle states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadState14 {
    Queued,
    Active,
    Paused,
    Complete,
    Failed,
    Cancelled,
}

/// One queued download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Download14 {
    pub id: u64,
    pub url: String,
    pub total_bytes: Option<u64>,
    pub received_bytes: u64,
    pub state: DownloadState14,
    /// Byte offset a resume request asks for.
    pub resume_offset: u64,
    pub started_at_ms: Option<u64>,
    pub last_progress_ms: Option<u64>,
    pub speed_bps: u64,
}

impl Download14 {
    pub fn progress(&self) -> Option<f64> {
        self.total_bytes
            .filter(|t| *t > 0)
            .map(|t| self.received_bytes as f64 / t as f64)
    }

    /// Estimated seconds remaining at the
    /// current speed; None when unknown.
    pub fn eta_seconds(&self) -> Option<u64> {
        let total = self.total_bytes?;
        if self.speed_bps == 0 || self.received_bytes >= total {
            return None;
        }
        Some((total - self.received_bytes) / self.speed_bps)
    }
}

/// A download queue with a concurrency cap.
/// Queued downloads start in FIFO order as
/// slots free (completion, failure, cancel, or
/// pause). Paused downloads resume from their
/// received offset. Speed is an EWMA of
/// per-interval rates.
#[derive(Debug, Clone)]
pub struct DownloadQueue14 {
    downloads: Vec<Download14>,
    queue: VecDeque<u64>,
    next_id: u64,
    max_concurrent: usize,
}

impl DownloadQueue14 {
    pub fn new(max_concurrent: usize) -> Self {
        Self {
            downloads: Vec::new(),
            queue: VecDeque::new(),
            next_id: 1,
            max_concurrent: max_concurrent.max(1),
        }
    }

    fn active_count(&self) -> usize {
        self.downloads
            .iter()
            .filter(|d| d.state == DownloadState14::Active)
            .count()
    }

    fn pump(&mut self, now_ms: u64) {
        while self.active_count() < self.max_concurrent {
            let Some(id) = self.queue.pop_front() else {
                break;
            };
            if let Some(d) = self.downloads.iter_mut().find(|d| d.id == id) {
                if d.state == DownloadState14::Queued {
                    d.state = DownloadState14::Active;
                    d.started_at_ms = Some(now_ms);
                    d.last_progress_ms = Some(now_ms);
                }
            }
        }
    }

    pub fn enqueue(&mut self, url: &str, total_bytes: Option<u64>, now_ms: u64) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.downloads.push(Download14 {
            id,
            url: url.to_string(),
            total_bytes,
            received_bytes: 0,
            state: DownloadState14::Queued,
            resume_offset: 0,
            started_at_ms: None,
            last_progress_ms: None,
            speed_bps: 0,
        });
        self.queue.push_back(id);
        self.pump(now_ms);
        id
    }

    /// Record received bytes for an active
    /// download; completes it when the total is
    /// reached and frees the slot.
    pub fn progress(&mut self, id: u64, bytes: u64, now_ms: u64) -> bool {
        let mut completed = false;
        if let Some(d) = self.downloads.iter_mut().find(|d| d.id == id) {
            if d.state != DownloadState14::Active {
                return false;
            }
            if let Some(last) = d.last_progress_ms {
                let elapsed = now_ms.saturating_sub(last);
                if elapsed > 0 {
                    let rate = bytes * 1000 / elapsed;
                    d.speed_bps = if d.speed_bps == 0 {
                        rate
                    } else {
                        (d.speed_bps * 3 + rate) / 4
                    };
                }
            }
            d.received_bytes += bytes;
            d.last_progress_ms = Some(now_ms);
            if let Some(total) = d.total_bytes {
                if d.received_bytes >= total {
                    d.received_bytes = total;
                    d.state = DownloadState14::Complete;
                    completed = true;
                }
            }
        } else {
            return false;
        }
        if completed {
            self.pump(now_ms);
        }
        true
    }

    pub fn pause(&mut self, id: u64, now_ms: u64) -> bool {
        let mut paused = false;
        if let Some(d) = self.downloads.iter_mut().find(|d| d.id == id) {
            if d.state == DownloadState14::Active {
                d.state = DownloadState14::Paused;
                d.resume_offset = d.received_bytes;
                paused = true;
            }
        }
        if paused {
            self.pump(now_ms);
        }
        paused
    }

    /// Resume a paused download from its byte
    /// offset; it re-enters the queue.
    pub fn resume(&mut self, id: u64, now_ms: u64) -> bool {
        if let Some(d) = self.downloads.iter_mut().find(|d| d.id == id) {
            if d.state == DownloadState14::Paused {
                d.state = DownloadState14::Queued;
                self.queue.push_back(id);
                self.pump(now_ms);
                return true;
            }
        }
        false
    }

    pub fn cancel(&mut self, id: u64, now_ms: u64) -> bool {
        let mut cancelled = false;
        if let Some(d) = self.downloads.iter_mut().find(|d| d.id == id) {
            if !matches!(
                d.state,
                DownloadState14::Complete | DownloadState14::Cancelled
            ) {
                d.state = DownloadState14::Cancelled;
                cancelled = true;
            }
        }
        self.queue.retain(|q| *q != id);
        if cancelled {
            self.pump(now_ms);
        }
        cancelled
    }

    pub fn fail(&mut self, id: u64, now_ms: u64) -> bool {
        let mut failed = false;
        if let Some(d) = self.downloads.iter_mut().find(|d| d.id == id) {
            if d.state == DownloadState14::Active {
                d.state = DownloadState14::Failed;
                d.resume_offset = d.received_bytes;
                failed = true;
            }
        }
        if failed {
            self.pump(now_ms);
        }
        failed
    }

    pub fn get(&self, id: u64) -> Option<&Download14> {
        self.downloads.iter().find(|d| d.id == id)
    }

    /// Aggregate progress over downloads with
    /// known totals (received / total).
    pub fn aggregate_progress(&self) -> Option<f64> {
        let mut received = 0u64;
        let mut total = 0u64;
        for d in &self.downloads {
            if let Some(t) = d.total_bytes {
                received += d.received_bytes;
                total += t;
            }
        }
        if total == 0 {
            None
        } else {
            Some(received as f64 / total as f64)
        }
    }
}

// ---------------------------------------------------------------------
// Media capture permission gate
// ---------------------------------------------------------------------

/// Capture devices a page can request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaptureDevice14 {
    Camera,
    Microphone,
}

/// A stored permission decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionDecision14 {
    Granted,
    Denied,
}

/// What the gate says for a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionVerdict14 {
    Allow,
    Deny,
    /// Ask the user; the answer should be
    /// recorded with `record`.
    Prompt,
}

/// Per-origin capture permissions. Decisions
/// persist per (origin, device). A subframe
/// request needs the top frame's origin to hold
/// the grant as well, unless the embedder
/// delegates the permission to the subframe's
/// origin explicitly.
#[derive(Debug, Clone, Default)]
pub struct PermissionGate14 {
    decisions: HashMap<(String, CaptureDevice14), PermissionDecision14>,
}

impl PermissionGate14 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, origin: &str, device: CaptureDevice14, decision: PermissionDecision14) {
        self.decisions.insert((origin.to_string(), device), decision);
    }

    pub fn revoke(&mut self, origin: &str, device: CaptureDevice14) {
        self.decisions.remove(&(origin.to_string(), device));
    }

    /// Decide a request from `origin`. When the
    /// request comes from a subframe
    /// (`top_origin` differs), the top frame
    /// must hold a grant too, or the embedder
    /// must have delegated (`delegated`).
    pub fn decide(
        &self,
        origin: &str,
        device: CaptureDevice14,
        top_origin: Option<&str>,
        delegated: bool,
    ) -> PermissionVerdict14 {
        let own = self.decisions.get(&(origin.to_string(), device));
        match own {
            Some(PermissionDecision14::Denied) => return PermissionVerdict14::Deny,
            Some(PermissionDecision14::Granted) => {}
            None => return PermissionVerdict14::Prompt,
        }
        if let Some(top) = top_origin {
            if top != origin && !delegated {
                return match self.decisions.get(&(top.to_string(), device)) {
                    Some(PermissionDecision14::Granted) => PermissionVerdict14::Allow,
                    Some(PermissionDecision14::Denied) => PermissionVerdict14::Deny,
                    None => PermissionVerdict14::Prompt,
                };
            }
        }
        PermissionVerdict14::Allow
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie(name: &str, domain: &str) -> Cookie14 {
        Cookie14 {
            name: name.to_string(),
            value: "v".to_string(),
            domain: domain.to_string(),
            host_only: false,
            path: "/".to_string(),
            secure: true,
            http_only: false,
            same_site: SameSite14::Lax,
            partition: None,
            expires_at_ms: None,
        }
    }

    fn request(host: &str, top_site: &str) -> CookieRequest14 {
        CookieRequest14 {
            host: host.to_string(),
            path: "/".to_string(),
            secure_transport: true,
            top_level_site: top_site.to_string(),
            top_level_navigation: false,
            safe_method: true,
        }
    }

    #[test]
    fn site_and_domain_matching() {
        assert_eq!(site_of14("www.example.com"), "example.com");
        assert_eq!(site_of14("example.com"), "example.com");
        assert!(domain_matches14("www.example.com", "example.com"));
        assert!(!domain_matches14("badexample.com", "example.com"));
        assert!(path_matches14("/account/settings", "/account"));
        assert!(!path_matches14("/accountant", "/account"));
        assert!(path_matches14("/account/", "/account/"));
    }

    #[test]
    fn set_time_rules_are_enforced() {
        let mut jar = CookieJar14::new();
        let mut c = cookie("a", "example.com");
        c.same_site = SameSite14::None;
        c.secure = false;
        assert_eq!(
            jar.set(c, "example.com", true),
            Err(CookieSetError14::NoneWithoutSecure)
        );
        let mut p = cookie("b", "example.com");
        p.partition = Some("news.example".to_string());
        assert_eq!(
            jar.set(p, "example.com", true),
            Err(CookieSetError14::PartitionRequiresSecureNone)
        );
        let foreign = cookie("c", "other.example");
        assert_eq!(
            jar.set(foreign, "example.com", true),
            Err(CookieSetError14::DomainMismatch)
        );
        let secure = cookie("d", "example.com");
        assert_eq!(
            jar.set(secure, "example.com", false),
            Err(CookieSetError14::SecureFromInsecure)
        );
    }

    #[test]
    fn same_site_rules_gate_third_party_sends() {
        let mut jar = CookieJar14::new();
        let mut strict = cookie("strict", "tracker.example");
        strict.same_site = SameSite14::Strict;
        jar.set(strict, "tracker.example", true).unwrap();
        jar.set(cookie("lax", "tracker.example"), "tracker.example", true).unwrap();
        let mut none = cookie("none", "tracker.example");
        none.same_site = SameSite14::None;
        jar.set(none, "tracker.example", true).unwrap();

        // Third-party subresource on news.example:
        // only None travels.
        let sub = request("tracker.example", "news.example");
        let names: Vec<String> = jar
            .cookies_for(&sub, 0)
            .iter()
            .map(|(n, _)| n.clone())
            .collect();
        assert_eq!(names, vec!["none".to_string()]);

        // Top-level safe navigation: Lax joins.
        let mut nav = request("tracker.example", "news.example");
        nav.top_level_navigation = true;
        let names: Vec<String> = jar
            .cookies_for(&nav, 0)
            .iter()
            .map(|(n, _)| n.clone())
            .collect();
        assert!(names.contains(&"lax".to_string()));
        assert!(!names.contains(&"strict".to_string()));

        // First-party: all three.
        let first = request("tracker.example", "tracker.example");
        assert_eq!(jar.cookies_for(&first, 0).len(), 3);
    }

    #[test]
    fn partitioned_cookies_stay_in_their_partition() {
        let mut jar = CookieJar14::new();
        let mut p = cookie("part", "tracker.example");
        p.same_site = SameSite14::None;
        p.partition = Some("news.example".to_string());
        jar.set(p, "tracker.example", true).unwrap();
        let in_partition = request("tracker.example", "news.example");
        assert_eq!(jar.cookies_for(&in_partition, 0).len(), 1);
        let other = request("tracker.example", "shop.example");
        assert_eq!(jar.cookies_for(&other, 0).len(), 0);
    }

    #[test]
    fn secure_host_only_and_expiry_filter_sends() {
        let mut jar = CookieJar14::new();
        let mut c = cookie("s", "example.com");
        c.host_only = true;
        c.expires_at_ms = Some(1_000);
        jar.set(c, "example.com", true).unwrap();
        let mut insecure = request("example.com", "example.com");
        insecure.secure_transport = false;
        assert_eq!(jar.cookies_for(&insecure, 0).len(), 0);
        let subdomain = request("www.example.com", "example.com");
        assert_eq!(jar.cookies_for(&subdomain, 0).len(), 0);
        let exact = request("example.com", "example.com");
        assert_eq!(jar.cookies_for(&exact, 500).len(), 1);
        assert_eq!(jar.cookies_for(&exact, 1_500).len(), 0);
        assert_eq!(jar.purge_expired(1_500), 1);
        assert_eq!(jar.count(), 0);
    }

    #[test]
    fn cookie_header_orders_longest_path_first() {
        let mut jar = CookieJar14::new();
        jar.set(cookie("root", "example.com"), "example.com", true).unwrap();
        let mut deep = cookie("deep", "example.com");
        deep.path = "/account".to_string();
        jar.set(deep, "example.com", true).unwrap();
        let mut req = request("example.com", "example.com");
        req.path = "/account/settings".to_string();
        assert_eq!(jar.cookie_header(&req, 0), "deep=v; root=v");
    }

    #[test]
    fn find_matches_fold_case_and_diacritics() {
        let find = FindInPage14::search("Café CAFÉ cafe", "café");
        assert_eq!(find.matches().len(), 3);
        assert_eq!(find.position(), Some((1, 3)));
        assert_eq!(find.active(), Some(FindMatch14 { start: 0, end: 4 }));
    }

    #[test]
    fn find_reports_overlapping_matches() {
        let find = FindInPage14::search("aaaa", "aa");
        assert_eq!(find.matches().len(), 3);
        assert_eq!(find.matches()[1], FindMatch14 { start: 1, end: 3 });
    }

    #[test]
    fn find_navigation_wraps() {
        let mut find = FindInPage14::search("a b a b a", "a");
        assert_eq!(find.matches().len(), 3);
        find.next();
        find.next();
        assert_eq!(find.position(), Some((3, 3)));
        find.next();
        assert_eq!(find.position(), Some((1, 3)));
        find.previous();
        assert_eq!(find.position(), Some((3, 3)));
        assert_eq!(
            find.activate_from(3),
            Some(FindMatch14 { start: 4, end: 5 })
        );
    }

    #[test]
    fn find_empty_query_matches_nothing() {
        let mut find = FindInPage14::search("text", "");
        assert!(find.matches().is_empty());
        assert_eq!(find.next(), None);
        assert_eq!(find.position(), None);
    }

    #[test]
    fn download_queue_respects_concurrency_cap() {
        let mut queue = DownloadQueue14::new(2);
        let a = queue.enqueue("https://x/a", Some(100), 0);
        let b = queue.enqueue("https://x/b", Some(100), 0);
        let c = queue.enqueue("https://x/c", Some(100), 0);
        assert_eq!(queue.get(a).unwrap().state, DownloadState14::Active);
        assert_eq!(queue.get(b).unwrap().state, DownloadState14::Active);
        assert_eq!(queue.get(c).unwrap().state, DownloadState14::Queued);
        queue.progress(a, 100, 1_000);
        assert_eq!(queue.get(a).unwrap().state, DownloadState14::Complete);
        assert_eq!(queue.get(c).unwrap().state, DownloadState14::Active);
    }

    #[test]
    fn download_pause_resume_keeps_offset() {
        let mut queue = DownloadQueue14::new(1);
        let a = queue.enqueue("https://x/a", Some(100), 0);
        let b = queue.enqueue("https://x/b", Some(100), 0);
        queue.progress(a, 40, 1_000);
        assert!(queue.pause(a, 1_000));
        assert_eq!(queue.get(a).unwrap().resume_offset, 40);
        // The slot frees for b.
        assert_eq!(queue.get(b).unwrap().state, DownloadState14::Active);
        assert!(queue.resume(a, 2_000));
        assert_eq!(queue.get(a).unwrap().state, DownloadState14::Queued);
        queue.progress(b, 100, 3_000);
        assert_eq!(queue.get(a).unwrap().state, DownloadState14::Active);
        queue.progress(a, 60, 4_000);
        assert_eq!(queue.get(a).unwrap().state, DownloadState14::Complete);
    }

    #[test]
    fn download_speed_and_eta() {
        let mut queue = DownloadQueue14::new(1);
        let a = queue.enqueue("https://x/a", Some(10_000), 0);
        queue.progress(a, 1_000, 1_000);
        let d = queue.get(a).unwrap();
        assert_eq!(d.speed_bps, 1_000);
        assert_eq!(d.eta_seconds(), Some(9));
        assert_eq!(d.progress(), Some(0.1));
        assert_eq!(queue.aggregate_progress(), Some(0.1));
    }

    #[test]
    fn download_cancel_and_fail_free_slots() {
        let mut queue = DownloadQueue14::new(1);
        let a = queue.enqueue("https://x/a", Some(10), 0);
        let b = queue.enqueue("https://x/b", Some(10), 0);
        let c = queue.enqueue("https://x/c", Some(10), 0);
        assert!(queue.cancel(b, 0));
        assert!(queue.fail(a, 0));
        assert_eq!(queue.get(c).unwrap().state, DownloadState14::Active);
        assert!(!queue.cancel(c, 0) == false);
        assert_eq!(queue.get(c).unwrap().state, DownloadState14::Cancelled);
    }

    #[test]
    fn permission_gate_prompts_then_remembers() {
        let mut gate = PermissionGate14::new();
        assert_eq!(
            gate.decide("https://meet.example", CaptureDevice14::Camera, None, false),
            PermissionVerdict14::Prompt
        );
        gate.record(
            "https://meet.example",
            CaptureDevice14::Camera,
            PermissionDecision14::Granted,
        );
        assert_eq!(
            gate.decide("https://meet.example", CaptureDevice14::Camera, None, false),
            PermissionVerdict14::Allow
        );
        // Microphone is a separate decision.
        assert_eq!(
            gate.decide("https://meet.example", CaptureDevice14::Microphone, None, false),
            PermissionVerdict14::Prompt
        );
        gate.revoke("https://meet.example", CaptureDevice14::Camera);
        assert_eq!(
            gate.decide("https://meet.example", CaptureDevice14::Camera, None, false),
            PermissionVerdict14::Prompt
        );
    }

    #[test]
    fn permission_gate_subframes_need_top_frame_grant() {
        let mut gate = PermissionGate14::new();
        gate.record(
            "https://embed.example",
            CaptureDevice14::Camera,
            PermissionDecision14::Granted,
        );
        // Top frame has not decided: prompt.
        assert_eq!(
            gate.decide(
                "https://embed.example",
                CaptureDevice14::Camera,
                Some("https://news.example"),
                false
            ),
            PermissionVerdict14::Prompt
        );
        // Delegation lets the subframe's own
        // grant stand.
        assert_eq!(
            gate.decide(
                "https://embed.example",
                CaptureDevice14::Camera,
                Some("https://news.example"),
                true
            ),
            PermissionVerdict14::Allow
        );
        gate.record(
            "https://news.example",
            CaptureDevice14::Camera,
            PermissionDecision14::Denied,
        );
        assert_eq!(
            gate.decide(
                "https://embed.example",
                CaptureDevice14::Camera,
                Some("https://news.example"),
                false
            ),
            PermissionVerdict14::Deny
        );
    }
}
