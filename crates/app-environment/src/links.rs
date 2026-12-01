//! NSUserActivity and Handoff, deep links, universal links.
//!
//! Milestone 30. Activities carry an activity type and user
//! info across devices through Handoff; deep links route a
//! custom-scheme URL to a screen; universal links open an
//! https URL in the app when its host is a verified applinks
//! domain. Verification here is a mock: a domain counts as
//! verified once it is registered and `verify` has run, since
//! there is no apple-app-site-association fetch on this VM.

use crate::EnvError;
use std::collections::HashMap;

/// An NSUserActivity: what the user is doing, in a form
/// another device can continue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NSUserActivity {
    pub activity_type: String,
    pub title: String,
    pub user_info: HashMap<String, String>,
    pub webpage_url: Option<String>,
    pub eligible_for_handoff: bool,
    pub eligible_for_search: bool,
}

impl NSUserActivity {
    pub fn new(activity_type: &str, title: &str) -> Self {
        Self {
            activity_type: activity_type.to_string(),
            title: title.to_string(),
            user_info: HashMap::new(),
            webpage_url: None,
            eligible_for_handoff: true,
            eligible_for_search: false,
        }
    }

    pub fn set_user_info(&mut self, key: &str, value: &str) {
        self.user_info.insert(key.to_string(), value.to_string());
    }

    pub fn user_info_value(&self, key: &str) -> Option<&str> {
        self.user_info.get(key).map(String::as_str)
    }
}

/// Handoff: one advertised activity at a time, as on a device.
/// `continue_user_activity` matches by activity type.
#[derive(Debug, Default)]
pub struct HandoffManager {
    pub current: Option<NSUserActivity>,
    pub continued: Vec<String>,
}

impl HandoffManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Advertise an activity for Handoff. Only activities
    /// eligible for Handoff are advertised.
    pub fn advertise(&mut self, activity: NSUserActivity) -> bool {
        if !activity.eligible_for_handoff {
            return false;
        }
        self.current = Some(activity);
        true
    }

    /// Continue an activity of `activity_type` with `user_info`.
    /// True when an activity of that type is advertised; the
    /// continued type is logged.
    pub fn continue_user_activity(
        &mut self,
        activity_type: &str,
        user_info: HashMap<String, String>,
    ) -> bool {
        let Some(current) = &self.current else {
            return false;
        };
        if current.activity_type != activity_type {
            return false;
        }
        let mut merged = current.clone();
        for (k, v) in user_info {
            merged.set_user_info(&k, &v);
        }
        self.continued.push(activity_type.to_string());
        self.current = Some(merged);
        true
    }

    pub fn stop_advertising(&mut self) {
        self.current = None;
    }
}

/// A parsed URL: scheme, host, path segments, query pairs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUrl {
    pub scheme: String,
    pub host: String,
    pub path: String,
    pub segments: Vec<String>,
    pub query: Vec<(String, String)>,
}

/// Parse `scheme://host/path?key=value&...`. Rejects URLs
/// without a scheme or without `://`.
pub fn parse_url(url: &str) -> Result<ParsedUrl, EnvError> {
    let (scheme, rest) = url.split_once("://").ok_or_else(|| {
        EnvError::BadUrl(format!("url {url} has no scheme"))
    })?;
    if scheme.is_empty() {
        return Err(EnvError::BadUrl(format!("url {url} has no scheme")));
    }
    let (authority_and_path, query) = match rest.split_once('?') {
        Some((before, after)) => (before, after),
        None => (rest, ""),
    };
    let (host, path) = match authority_and_path.split_once('/') {
        Some((host, path)) => (host, format!("/{path}")),
        None => (authority_and_path, "/".to_string()),
    };
    if host.is_empty() {
        return Err(EnvError::BadUrl(format!("url {url} has no host")));
    }
    let segments: Vec<String> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let mut query_pairs = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        match pair.split_once('=') {
            Some((k, v)) => query_pairs.push((k.to_string(), v.to_string())),
            None => query_pairs.push((pair.to_string(), String::new())),
        }
    }
    Ok(ParsedUrl {
        scheme: scheme.to_string(),
        host: host.to_string(),
        path,
        segments,
        query: query_pairs,
    })
}

/// A deep link router: custom-scheme URL patterns with
/// `{name}` path parameters, e.g. `myapp://item/{id}`.
/// Matching returns the route name and the captured params.
#[derive(Debug, Default)]
pub struct UrlRouter {
    routes: Vec<(String, String)>,
}

impl UrlRouter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register `pattern` (e.g. `myapp://item/{id}`) under
    /// `name`. The scheme and host must match exactly; a
    /// `{param}` segment captures one path segment.
    pub fn register(&mut self, name: &str, pattern: &str) -> Result<(), EnvError> {
        let parsed = parse_url(pattern)?;
        let _ = parsed;
        self.routes.push((name.to_string(), pattern.to_string()));
        Ok(())
    }

    /// Match a URL against the registered routes, in order.
    pub fn route(&self, url: &str) -> Result<Option<(String, HashMap<String, String>)>, EnvError> {
        let parsed = parse_url(url)?;
        for (name, pattern) in &self.routes {
            let pattern_parsed = parse_url(pattern)?;
            if pattern_parsed.scheme != parsed.scheme || pattern_parsed.host != parsed.host {
                continue;
            }
            if pattern_parsed.segments.len() != parsed.segments.len() {
                continue;
            }
            let mut params = HashMap::new();
            let mut matched = true;
            for (want, got) in pattern_parsed.segments.iter().zip(&parsed.segments) {
                if let Some(param) = want
                    .strip_prefix('{')
                    .and_then(|s| s.strip_suffix('}'))
                {
                    params.insert(param.to_string(), got.clone());
                } else if want != got {
                    matched = false;
                    break;
                }
            }
            if matched {
                return Ok(Some((name.clone(), params)));
            }
        }
        Ok(None)
    }

    pub fn route_names(&self) -> Vec<&str> {
        self.routes.iter().map(|(n, _)| n.as_str()).collect()
    }
}

/// Associated domains for universal links: `applinks:host`
/// entries. A host counts as verified once registered and
/// `verify` has run; there is no live
/// apple-app-site-association fetch here.
#[derive(Debug, Default)]
pub struct AssociatedDomains {
    applinks: Vec<String>,
    verified: HashMap<String, bool>,
}

impl AssociatedDomains {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_applinks(&mut self, host: &str) {
        if !self.applinks.iter().any(|h| h == host) {
            self.applinks.push(host.to_string());
        }
    }

    /// Mock verification: a registered host verifies.
    pub fn verify(&mut self, host: &str) -> bool {
        if self.applinks.iter().any(|h| h == host) {
            self.verified.insert(host.to_string(), true);
            true
        } else {
            false
        }
    }

    pub fn is_verified(&self, host: &str) -> bool {
        self.verified.get(host).copied().unwrap_or(false)
    }

    /// Handle an https universal link. Returns the app path
    /// (e.g. `/item/21`) when the host is a verified applinks
    /// domain, `None` for a non-universal https URL, and an
    /// error for a non-https URL or an unverified host.
    pub fn handle_universal_link(&self, url: &str) -> Result<Option<String>, EnvError> {
        let parsed = parse_url(url)?;
        if parsed.scheme != "https" {
            return Err(EnvError::BadUrl(format!(
                "universal links need https, got {}",
                parsed.scheme
            )));
        }
        if !self.applinks.iter().any(|h| h == &parsed.host) {
            return Ok(None);
        }
        if !self.is_verified(&parsed.host) {
            return Err(EnvError::InvalidState(format!(
                "host {} is not verified for universal links",
                parsed.host
            )));
        }
        Ok(Some(parsed.path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_activity_carries_user_info() {
        let mut activity = NSUserActivity::new("com.spyboy.browse", "Browsing");
        activity.set_user_info("item", "21");
        activity.webpage_url = Some("https://example.com/item/21".to_string());
        assert_eq!(activity.user_info_value("item"), Some("21"));
        assert_eq!(activity.user_info_value("missing"), None);
        assert!(activity.eligible_for_handoff);
    }

    #[test]
    fn handoff_advertises_and_continues_matching_activity() {
        let mut handoff = HandoffManager::new();
        let activity = NSUserActivity::new("com.spyboy.browse", "Browsing");
        assert!(handoff.advertise(activity));
        assert!(handoff.continue_user_activity(
            "com.spyboy.browse",
            HashMap::from([("item".to_string(), "21".to_string())])
        ));
        assert_eq!(handoff.continued, vec!["com.spyboy.browse".to_string()]);
        assert_eq!(
            handoff.current.as_ref().unwrap().user_info_value("item"),
            Some("21")
        );
        // A different type does not continue.
        assert!(!handoff.continue_user_activity("com.spyboy.other", HashMap::new()));
        // An ineligible activity is not advertised.
        let mut hidden = NSUserActivity::new("com.spyboy.hidden", "Hidden");
        hidden.eligible_for_handoff = false;
        assert!(!handoff.advertise(hidden));
        assert!(handoff.current.is_some());
        handoff.stop_advertising();
        assert!(handoff.current.is_none());
        assert!(!handoff.continue_user_activity("com.spyboy.browse", HashMap::new()));
    }

    #[test]
    fn url_router_matches_params_in_order() {
        let mut router = UrlRouter::new();
        router.register("item", "myapp://item/{id}").unwrap();
        router.register("search", "myapp://search").unwrap();
        let (name, params) = router.route("myapp://item/21").unwrap().unwrap();
        assert_eq!(name, "item");
        assert_eq!(params.get("id"), Some(&"21".to_string()));
        let (name, params) = router.route("myapp://search").unwrap().unwrap();
        assert_eq!(name, "search");
        assert!(params.is_empty());
        assert_eq!(router.route("myapp://other").unwrap(), None);
        assert_eq!(router.route("otherapp://item/21").unwrap(), None);
        assert!(matches!(
            router.route("noscheme"),
            Err(EnvError::BadUrl(_))
        ));
    }

    #[test]
    fn url_parser_splits_scheme_host_path_query() {
        let parsed = parse_url("https://example.com/item/21?tab=info&x=").unwrap();
        assert_eq!(parsed.scheme, "https");
        assert_eq!(parsed.host, "example.com");
        assert_eq!(parsed.path, "/item/21");
        assert_eq!(parsed.segments, vec!["item".to_string(), "21".to_string()]);
        assert_eq!(
            parsed.query,
            vec![
                ("tab".to_string(), "info".to_string()),
                ("x".to_string(), String::new()),
            ]
        );
        assert!(matches!(parse_url("example.com/x"), Err(EnvError::BadUrl(_))));
        assert!(matches!(parse_url("://x"), Err(EnvError::BadUrl(_))));
    }

    #[test]
    fn universal_links_need_verified_applinks_host() {
        let mut domains = AssociatedDomains::new();
        domains.register_applinks("example.com");
        // Registered but not verified: handling errors.
        assert!(matches!(
            domains.handle_universal_link("https://example.com/item/21"),
            Err(EnvError::InvalidState(_))
        ));
        assert!(domains.verify("example.com"));
        assert!(domains.is_verified("example.com"));
        assert_eq!(
            domains.handle_universal_link("https://example.com/item/21").unwrap(),
            Some("/item/21".to_string())
        );
        // A host that is not applinks at all is not universal.
        assert_eq!(
            domains.handle_universal_link("https://other.com/item/21").unwrap(),
            None
        );
        // Universal links are https only.
        assert!(matches!(
            domains.handle_universal_link("http://example.com/item/21"),
            Err(EnvError::BadUrl(_))
        ));
        // An unregistered host does not verify.
        assert!(!domains.verify("other.com"));
    }
}
