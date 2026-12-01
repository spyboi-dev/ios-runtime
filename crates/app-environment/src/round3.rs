//! App environment round 8: scene session restoration
//! archives, URL routing with decoded query parsing, home
//! screen shortcut handling, and background task expiration
//! ordering.
//!
//! Milestone 73. A restoration archive encodes a session's
//! role, configuration, restoration identifier, and user info
//! into a versioned string a later launch decodes back into a
//! live session; unknown versions are refused. The query
//! router percent-decodes path and query, keeps repeated
//! query keys, reads fragments, captures trailing wildcard
//! segments, and prefers specific routes over wildcards.
//! Shortcut handling keeps at most four dynamic items, lets a
//! dynamic item shadow a static one of the same type, and
//! consumes a launch shortcut exactly once. The expiration
//! scheduler fires background task expirations in deadline
//! order, earliest first, ties by begin order. Time is
//! caller-driven throughout.

use crate::plist::PlistValue;
use crate::scenes::{SceneManager, SceneRole};
use crate::EnvError;
use std::collections::HashMap;

// ------------------------------------------------------------ restoration archives

/// Archive format version written by this round.
pub const RESTORATION_ARCHIVE_VERSION: u32 = 1;

/// One archived scene session.
#[derive(Debug, Clone, PartialEq)]
pub struct ArchivedSession {
    pub role: SceneRole,
    pub configuration_name: String,
    pub restoration_identifier: String,
    pub user_info: Vec<(String, String)>,
}

fn role_name(role: SceneRole) -> &'static str {
    match role {
        SceneRole::WindowApplication => "window",
        SceneRole::WindowExternalDisplay => "external",
        SceneRole::CarTemplateApplication => "car",
    }
}

fn role_from_name(name: &str) -> Result<SceneRole, EnvError> {
    match name {
        "window" => Ok(SceneRole::WindowApplication),
        "external" => Ok(SceneRole::WindowExternalDisplay),
        "car" => Ok(SceneRole::CarTemplateApplication),
        other => Err(EnvError::InvalidState(format!(
            "unknown scene role in archive: {other}"
        ))),
    }
}

/// Percent-encode a field so separators survive the archive.
fn encode_field(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn decode_field(value: &str) -> Result<String, EnvError> {
    percent_decode(value)
}

/// Encode archived sessions: one line per session,
/// `v1|role|configuration|restoration-id|k=v,k=v`.
pub fn encode_restoration_archive(sessions: &[ArchivedSession]) -> String {
    let mut lines = Vec::new();
    for session in sessions {
        let info = session
            .user_info
            .iter()
            .map(|(k, v)| format!("{}={}", encode_field(k), encode_field(v)))
            .collect::<Vec<_>>()
            .join(",");
        lines.push(format!(
            "v{RESTORATION_ARCHIVE_VERSION}|{}|{}|{}|{}",
            role_name(session.role),
            encode_field(&session.configuration_name),
            encode_field(&session.restoration_identifier),
            info
        ));
    }
    lines.join("\n")
}

/// Decode an archive. A line with an unknown version or role
/// is refused, not guessed at.
pub fn decode_restoration_archive(archive: &str) -> Result<Vec<ArchivedSession>, EnvError> {
    let mut sessions = Vec::new();
    for line in archive.lines() {
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('|').collect();
        if fields.len() != 5 {
            return Err(EnvError::InvalidState(format!(
                "bad restoration archive line: {line}"
            )));
        }
        let version = fields[0]
            .strip_prefix('v')
            .and_then(|v| v.parse::<u32>().ok())
            .ok_or_else(|| {
                EnvError::InvalidState(format!("bad restoration archive version: {}", fields[0]))
            })?;
        if version != RESTORATION_ARCHIVE_VERSION {
            return Err(EnvError::InvalidState(format!(
                "unsupported restoration archive version: {version}"
            )));
        }
        let mut user_info = Vec::new();
        if !fields[4].is_empty() {
            for pair in fields[4].split(',') {
                let (key, value) = pair.split_once('=').ok_or_else(|| {
                    EnvError::InvalidState(format!("bad restoration user info pair: {pair}"))
                })?;
                user_info.push((decode_field(key)?, decode_field(value)?));
            }
        }
        sessions.push(ArchivedSession {
            role: role_from_name(fields[1])?,
            configuration_name: decode_field(fields[2])?,
            restoration_identifier: decode_field(fields[3])?,
            user_info,
        });
    }
    Ok(sessions)
}

/// Archive every restorable session in a manager: those with
/// a restoration identifier. User info comes from the
/// caller's per-session state map.
pub fn archive_sessions(
    manager: &SceneManager,
    user_info: &HashMap<String, Vec<(String, String)>>,
) -> Vec<ArchivedSession> {
    let mut archived: Vec<ArchivedSession> = manager
        .sessions
        .values()
        .filter_map(|session| {
            let restoration_identifier = session.restoration_identifier.clone()?;
            Some(ArchivedSession {
                role: session.role,
                configuration_name: session.configuration_name.clone(),
                restoration_identifier,
                user_info: user_info.get(&session.id).cloned().unwrap_or_default(),
            })
        })
        .collect();
    archived.sort_by(|a, b| a.restoration_identifier.cmp(&b.restoration_identifier));
    archived
}

/// Restore archived sessions into a manager: each becomes a
/// fresh session carrying its role, configuration, and
/// restoration identifier, with its user info saved into the
/// returned state map keyed by the new session id.
pub fn restore_sessions(
    manager: &mut SceneManager,
    archived: &[ArchivedSession],
) -> HashMap<String, Vec<(String, String)>> {
    let mut restored_info = HashMap::new();
    for session in archived {
        let id = manager.create_session(session.role, &session.configuration_name);
        let _ = manager.set_restoration_identifier(&id, &session.restoration_identifier);
        restored_info.insert(id, session.user_info.clone());
    }
    restored_info
}

/// Convert archived user info to plist pairs for the
/// restoration store.
pub fn user_info_to_plist(info: &[(String, String)]) -> Vec<(String, PlistValue)> {
    info.iter()
        .map(|(k, v)| (k.clone(), PlistValue::String(v.clone())))
        .collect()
}

// ------------------------------------------------------------ URL routing

/// Percent-decode a URL component. `+` decodes to a space in
/// query components only when `plus_as_space` is set. Invalid
/// escapes are errors, not guesses.
pub fn percent_decode(value: &str) -> Result<String, EnvError> {
    percent_decode_with(value, false)
}

fn percent_decode_with(value: &str, plus_as_space: bool) -> Result<String, EnvError> {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err(EnvError::BadUrl(format!(
                        "truncated percent escape in {value}"
                    )));
                }
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).map_err(|_| {
                    EnvError::BadUrl(format!("bad percent escape in {value}"))
                })?;
                let byte = u8::from_str_radix(hex, 16).map_err(|_| {
                    EnvError::BadUrl(format!("bad percent escape in {value}"))
                })?;
                out.push(byte);
                i += 3;
            }
            b'+' if plus_as_space => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(out)
        .map_err(|_| EnvError::BadUrl(format!("decoded component is not UTF-8: {value}")))
}

/// A fully parsed URL: decoded scheme, host, segments, query
/// (repeated keys kept), and fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedUrl {
    pub scheme: String,
    pub host: String,
    pub segments: Vec<String>,
    pub query: Vec<(String, String)>,
    pub fragment: Option<String>,
}

impl DecodedUrl {
    /// Every value for a query key, in order.
    pub fn query_values(&self, key: &str) -> Vec<&str> {
        self.query
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .collect()
    }

    /// The first value for a query key.
    pub fn query_value(&self, key: &str) -> Option<&str> {
        self.query_values(key).into_iter().next()
    }

    /// A query value parsed as an integer.
    pub fn query_int(&self, key: &str) -> Option<i64> {
        self.query_value(key)?.parse().ok()
    }

    /// A query value parsed as a boolean (`true`/`1`/`yes`).
    pub fn query_bool(&self, key: &str) -> Option<bool> {
        match self.query_value(key)? {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        }
    }
}

/// Parse and decode a URL.
pub fn parse_decoded_url(url: &str) -> Result<DecodedUrl, EnvError> {
    let (before_fragment, fragment) = match url.split_once('#') {
        Some((before, after)) => (before, Some(percent_decode(after)?)),
        None => (url, None),
    };
    let (scheme, rest) = before_fragment.split_once("://").ok_or_else(|| {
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
        Some((host, path)) => (host, path),
        None => (authority_and_path, ""),
    };
    if host.is_empty() {
        return Err(EnvError::BadUrl(format!("url {url} has no host")));
    }
    let mut segments = Vec::new();
    for segment in path.split('/').filter(|s| !s.is_empty()) {
        segments.push(percent_decode(segment)?);
    }
    let mut query_pairs = Vec::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        match pair.split_once('=') {
            Some((k, v)) => query_pairs.push((
                percent_decode_with(k, true)?,
                percent_decode_with(v, true)?,
            )),
            None => query_pairs.push((percent_decode_with(pair, true)?, String::new())),
        }
    }
    Ok(DecodedUrl {
        scheme: scheme.to_lowercase(),
        host: host.to_lowercase(),
        segments,
        query: query_pairs,
        fragment,
    })
}

/// One matched route: its name, path captures, and the parsed
/// URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteMatch {
    pub name: String,
    pub params: HashMap<String, String>,
    pub url: DecodedUrl,
}

#[derive(Debug)]
struct Route {
    name: String,
    scheme: String,
    host: String,
    segments: Vec<String>,
    wildcard: bool,
}

/// A router over decoded URLs. Patterns are
/// `scheme://host/segment/{param}/...`; a trailing
/// `{name...}` captures the remaining segments joined by `/`.
/// Specific routes (more literal segments) match before
/// wildcard ones regardless of registration order.
#[derive(Debug, Default)]
pub struct QueryRouter {
    routes: Vec<Route>,
}

impl QueryRouter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, name: &str, pattern: &str) -> Result<(), EnvError> {
        let parsed = parse_decoded_url(pattern)?;
        let wildcard = parsed
            .segments
            .last()
            .is_some_and(|s| s.starts_with('{') && s.ends_with("...}"));
        self.routes.push(Route {
            name: name.to_string(),
            scheme: parsed.scheme,
            host: parsed.host,
            segments: parsed.segments,
            wildcard,
        });
        Ok(())
    }

    fn literal_count(route: &Route) -> usize {
        route
            .segments
            .iter()
            .filter(|s| !s.starts_with('{'))
            .count()
    }

    /// Match a URL. Among matching routes the one with the
    /// most literal segments wins; ties go to the earliest
    /// registration.
    pub fn route(&self, url: &str) -> Result<Option<RouteMatch>, EnvError> {
        let parsed = parse_decoded_url(url)?;
        let mut best: Option<(usize, usize, HashMap<String, String>)> = None;
        for (index, route) in self.routes.iter().enumerate() {
            if route.scheme != parsed.scheme || route.host != parsed.host {
                continue;
            }
            let mut params = HashMap::new();
            let matched = if route.wildcard {
                let fixed = &route.segments[..route.segments.len() - 1];
                if parsed.segments.len() < fixed.len() {
                    false
                } else {
                    let mut ok = true;
                    for (want, got) in fixed.iter().zip(&parsed.segments) {
                        if let Some(param) = want
                            .strip_prefix('{')
                            .and_then(|s| s.strip_suffix('}'))
                        {
                            params.insert(param.to_string(), got.clone());
                        } else if want != got {
                            ok = false;
                            break;
                        }
                    }
                    if ok {
                        let name = route.segments.last().unwrap();
                        let param = name
                            .strip_prefix('{')
                            .and_then(|s| s.strip_suffix("...}"))
                            .unwrap_or("");
                        params.insert(
                            param.to_string(),
                            parsed.segments[fixed.len()..].join("/"),
                        );
                    }
                    ok
                }
            } else {
                if route.segments.len() != parsed.segments.len() {
                    false
                } else {
                    let mut ok = true;
                    for (want, got) in route.segments.iter().zip(&parsed.segments) {
                        if let Some(param) = want
                            .strip_prefix('{')
                            .and_then(|s| s.strip_suffix('}'))
                        {
                            params.insert(param.to_string(), got.clone());
                        } else if want != got {
                            ok = false;
                            break;
                        }
                    }
                    ok
                }
            };
            if matched {
                // Most literal segments wins; at the same count an
                // exact-length route beats a wildcard route, then
                // earliest registration wins.
                let score = Self::literal_count(route);
                let exact = !route.wildcard;
                let better = match &best {
                    None => true,
                    Some((best_score, best_index, _)) => {
                        let best_exact = !self.routes[*best_index].wildcard;
                        score > *best_score
                            || (score == *best_score
                                && ((exact && !best_exact)
                                    || (exact == best_exact && index < *best_index)))
                    }
                };
                if better {
                    best = Some((score, index, params));
                }
            }
        }
        Ok(best.map(|(_, index, params)| RouteMatch {
            name: self.routes[index].name.clone(),
            params,
            url: parsed,
        }))
    }

    pub fn route_count(&self) -> usize {
        self.routes.len()
    }
}

// ------------------------------------------------------------ shortcuts

/// `UIApplicationShortcutItem`: one home-screen shortcut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UIApplicationShortcutItem {
    pub item_type: String,
    pub localized_title: String,
    pub localized_subtitle: Option<String>,
    pub user_info: HashMap<String, String>,
}

impl UIApplicationShortcutItem {
    pub fn new(item_type: &str, title: &str) -> Self {
        Self {
            item_type: item_type.to_string(),
            localized_title: title.to_string(),
            localized_subtitle: None,
            user_info: HashMap::new(),
        }
    }
}

/// The result of handling a shortcut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutOutcome {
    pub item_type: String,
    pub action: String,
}

/// Handles home-screen shortcuts. Static items come from the
/// app's Info.plist; dynamic items are set at runtime, at
/// most four, and a dynamic item shadows a static one of the
/// same type. A launch shortcut is consumed once.
#[derive(Debug, Default)]
pub struct ShortcutHandler {
    static_items: Vec<UIApplicationShortcutItem>,
    dynamic_items: Vec<UIApplicationShortcutItem>,
    handlers: HashMap<String, String>,
    launch_shortcut: Option<UIApplicationShortcutItem>,
    pub handled: Vec<ShortcutOutcome>,
}

pub const MAX_DYNAMIC_SHORTCUTS: usize = 4;

impl ShortcutHandler {
    pub fn new(static_items: Vec<UIApplicationShortcutItem>) -> Self {
        Self {
            static_items,
            ..Self::default()
        }
    }

    /// Register the action a shortcut type performs.
    pub fn register_handler(&mut self, item_type: &str, action: &str) {
        self.handlers
            .insert(item_type.to_string(), action.to_string());
    }

    /// Replace the dynamic items. More than four is refused;
    /// the previous set stays in place.
    pub fn set_dynamic_items(
        &mut self,
        items: Vec<UIApplicationShortcutItem>,
    ) -> Result<(), EnvError> {
        if items.len() > MAX_DYNAMIC_SHORTCUTS {
            return Err(EnvError::InvalidState(format!(
                "too many dynamic shortcuts: {} (max {MAX_DYNAMIC_SHORTCUTS})",
                items.len()
            )));
        }
        self.dynamic_items = items;
        Ok(())
    }

    /// The items the home screen shows: dynamic items first,
    /// then static items not shadowed by a dynamic type.
    pub fn visible_items(&self) -> Vec<&UIApplicationShortcutItem> {
        let dynamic_types: Vec<&str> = self
            .dynamic_items
            .iter()
            .map(|item| item.item_type.as_str())
            .collect();
        let mut items: Vec<&UIApplicationShortcutItem> = self.dynamic_items.iter().collect();
        items.extend(
            self.static_items
                .iter()
                .filter(|item| !dynamic_types.contains(&item.item_type.as_str())),
        );
        items
    }

    /// Handle a shortcut by type. Unknown types and types
    /// with no registered handler are errors.
    pub fn handle(&mut self, item_type: &str) -> Result<ShortcutOutcome, EnvError> {
        let known = self
            .visible_items()
            .iter()
            .any(|item| item.item_type == item_type);
        if !known {
            return Err(EnvError::MissingKey(item_type.to_string()));
        }
        let action = self.handlers.get(item_type).cloned().ok_or_else(|| {
            EnvError::InvalidState(format!("no handler for shortcut {item_type}"))
        })?;
        let outcome = ShortcutOutcome {
            item_type: item_type.to_string(),
            action,
        };
        self.handled.push(outcome.clone());
        Ok(outcome)
    }

    /// Record the shortcut the app was launched with.
    pub fn set_launch_shortcut(&mut self, item: UIApplicationShortcutItem) {
        self.launch_shortcut = Some(item);
    }

    /// Consume the launch shortcut: handle it and clear it, so
    /// it fires exactly once. Returns None when the app was
    /// not launched from a shortcut.
    pub fn consume_launch_shortcut(&mut self) -> Option<Result<ShortcutOutcome, EnvError>> {
        let item = self.launch_shortcut.take()?;
        Some(self.handle(&item.item_type))
    }
}

// ------------------------------------------------------------ expiration ordering

/// One background task with its own deadline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledBackgroundTask {
    pub id: u64,
    pub name: String,
    /// Caller-clock deadline.
    pub deadline: u64,
    pub began_order: u64,
}

/// Fires background task expirations in deadline order. Each
/// task carries its own budget; when time advances, tasks
/// expire earliest-deadline first, ties by begin order. An
/// expired task is removed, matching the rule that the
/// expiration handler must end the task.
#[derive(Debug, Default)]
pub struct ExpirationScheduler {
    tasks: HashMap<u64, ScheduledBackgroundTask>,
    next_id: u64,
    next_order: u64,
    now: u64,
    pub expired_ids: Vec<u64>,
    pub log: Vec<String>,
}

impl ExpirationScheduler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn now(&self) -> u64 {
        self.now
    }

    /// Begin a task with its own budget in seconds.
    pub fn begin(&mut self, name: &str, budget_secs: u64) -> u64 {
        self.next_id += 1;
        self.next_order += 1;
        let id = self.next_id;
        self.tasks.insert(
            id,
            ScheduledBackgroundTask {
                id,
                name: name.to_string(),
                deadline: self.now + budget_secs,
                began_order: self.next_order,
            },
        );
        self.log.push(format!("began {id} ({name})"));
        id
    }

    /// End a task before it expires.
    pub fn end(&mut self, id: u64) -> bool {
        match self.tasks.remove(&id) {
            Some(task) => {
                self.log.push(format!("ended {id} ({})", task.name));
                true
            }
            None => false,
        }
    }

    /// Seconds left for a live task.
    pub fn time_remaining(&self, id: u64) -> Option<u64> {
        self.tasks
            .get(&id)
            .map(|task| task.deadline.saturating_sub(self.now))
    }

    /// Advance the clock. Returns the ids that expired, in
    /// deadline order (earliest first, ties by begin order).
    pub fn advance_time(&mut self, secs: u64) -> Vec<u64> {
        self.now += secs;
        let mut expiring: Vec<ScheduledBackgroundTask> = self
            .tasks
            .values()
            .filter(|task| task.deadline <= self.now)
            .cloned()
            .collect();
        expiring.sort_by_key(|task| (task.deadline, task.began_order));
        let mut expired = Vec::new();
        for task in expiring {
            self.tasks.remove(&task.id);
            self.expired_ids.push(task.id);
            self.log.push(format!(
                "expiration handler fired for {} ({})",
                task.id, task.name
            ));
            expired.push(task.id);
        }
        expired
    }

    /// Live tasks in expiration order: the order their
    /// handlers would fire if time ran out now.
    pub fn expiration_order(&self) -> Vec<u64> {
        let mut tasks: Vec<&ScheduledBackgroundTask> = self.tasks.values().collect();
        tasks.sort_by_key(|task| (task.deadline, task.began_order));
        tasks.iter().map(|task| task.id).collect()
    }

    pub fn live_count(&self) -> usize {
        self.tasks.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restoration_archive_round_trips() {
        let archived = vec![
            ArchivedSession {
                role: SceneRole::WindowApplication,
                configuration_name: "Default Configuration".to_string(),
                restoration_identifier: "main-window".to_string(),
                user_info: vec![
                    ("scroll".to_string(), "120|5".to_string()),
                    ("title".to_string(), "A,B=C".to_string()),
                ],
            },
            ArchivedSession {
                role: SceneRole::CarTemplateApplication,
                configuration_name: "Car".to_string(),
                restoration_identifier: "car".to_string(),
                user_info: Vec::new(),
            },
        ];
        let encoded = encode_restoration_archive(&archived);
        let decoded = decode_restoration_archive(&encoded).unwrap();
        assert_eq!(decoded, archived);
        // Unknown versions and roles are refused.
        assert!(decode_restoration_archive("v9|window|Cfg|id|").is_err());
        assert!(decode_restoration_archive("v1|spaceship|Cfg|id|").is_err());
        assert!(decode_restoration_archive("v1|window|Cfg").is_err());
    }

    #[test]
    fn sessions_archive_and_restore() {
        let mut manager = SceneManager::new();
        let first = manager.create_session(SceneRole::WindowApplication, "Default");
        manager
            .set_restoration_identifier(&first, "main")
            .unwrap();
        let _unrestorable = manager.create_session(SceneRole::WindowApplication, "Default");
        let mut info = HashMap::new();
        info.insert(
            first.clone(),
            vec![("tab".to_string(), "3".to_string())],
        );
        let archived = archive_sessions(&manager, &info);
        assert_eq!(archived.len(), 1);
        assert_eq!(archived[0].restoration_identifier, "main");
        let mut fresh = SceneManager::new();
        let restored = restore_sessions(&mut fresh, &archived);
        assert_eq!(fresh.sessions.len(), 1);
        let (new_id, new_info) = restored.iter().next().unwrap();
        assert_eq!(
            fresh.session(new_id).unwrap().restoration_identifier.as_deref(),
            Some("main")
        );
        assert_eq!(new_info[0], ("tab".to_string(), "3".to_string()));
        let plist = user_info_to_plist(new_info);
        assert_eq!(plist[0].1, PlistValue::String("3".to_string()));
    }

    #[test]
    fn decoded_url_parses_query_and_fragment() {
        let url = parse_decoded_url(
            "myapp://item/42/hello%20world?tag=a&tag=b+plus&count=7&flag=yes#section%201",
        )
        .unwrap();
        assert_eq!(url.scheme, "myapp");
        assert_eq!(url.host, "item");
        assert_eq!(url.segments, vec!["42", "hello world"]);
        assert_eq!(url.query_values("tag"), vec!["a", "b plus"]);
        assert_eq!(url.query_int("count"), Some(7));
        assert_eq!(url.query_bool("flag"), Some(true));
        assert_eq!(url.fragment.as_deref(), Some("section 1"));
        assert!(parse_decoded_url("myapp://item/%zz").is_err());
        assert!(parse_decoded_url("myapp://item/%2").is_err());
        assert!(parse_decoded_url("no-scheme").is_err());
    }

    #[test]
    fn query_router_prefers_specific_and_captures_wildcard() {
        let mut router = QueryRouter::new();
        router.register("files", "myapp://files/{path...}").unwrap();
        router.register("file-one", "myapp://files/{id}").unwrap();
        router
            .register("item", "myapp://item/{id}?unused=1")
            .unwrap();
        // One segment: the specific route wins over wildcard.
        let matched = router.route("myapp://files/42").unwrap().unwrap();
        assert_eq!(matched.name, "file-one");
        assert_eq!(matched.params["id"], "42");
        // Many segments: wildcard captures the rest.
        let matched = router
            .route("myapp://files/a/b/c?download=true")
            .unwrap()
            .unwrap();
        assert_eq!(matched.name, "files");
        assert_eq!(matched.params["path"], "a/b/c");
        assert_eq!(matched.url.query_bool("download"), Some(true));
        assert!(router.route("myapp://other/1").unwrap().is_none());
        assert_eq!(router.route_count(), 3);
    }

    #[test]
    fn shortcuts_shadow_and_consume_once() {
        let mut handler = ShortcutHandler::new(vec![
            UIApplicationShortcutItem::new("com.example.new", "New"),
            UIApplicationShortcutItem::new("com.example.search", "Search"),
        ]);
        handler.register_handler("com.example.new", "open-composer");
        handler.register_handler("com.example.search", "open-search");
        handler
            .set_dynamic_items(vec![UIApplicationShortcutItem::new(
                "com.example.search",
                "Search Recent",
            )])
            .unwrap();
        let visible = handler.visible_items();
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0].localized_title, "Search Recent");
        // Five dynamic items exceed the limit and change nothing.
        let five: Vec<UIApplicationShortcutItem> = (0..5)
            .map(|i| UIApplicationShortcutItem::new(&format!("t{i}"), "T"))
            .collect();
        assert!(handler.set_dynamic_items(five).is_err());
        assert_eq!(handler.visible_items().len(), 2);
        let outcome = handler.handle("com.example.new").unwrap();
        assert_eq!(outcome.action, "open-composer");
        assert!(matches!(
            handler.handle("com.example.missing"),
            Err(EnvError::MissingKey(_))
        ));
        // Launch shortcut fires once.
        handler.set_launch_shortcut(UIApplicationShortcutItem::new("com.example.search", "S"));
        let consumed = handler.consume_launch_shortcut().unwrap().unwrap();
        assert_eq!(consumed.action, "open-search");
        assert!(handler.consume_launch_shortcut().is_none());
        assert_eq!(handler.handled.len(), 2);
    }

    #[test]
    fn expirations_fire_in_deadline_order() {
        let mut scheduler = ExpirationScheduler::new();
        let slow = scheduler.begin("slow", 30);
        let fast = scheduler.begin("fast", 5);
        let medium = scheduler.begin("medium", 10);
        let also_fast = scheduler.begin("also-fast", 5);
        assert_eq!(
            scheduler.expiration_order(),
            vec![fast, also_fast, medium, slow]
        );
        // End one before it expires.
        assert!(scheduler.end(medium));
        let expired = scheduler.advance_time(5);
        assert_eq!(expired, vec![fast, also_fast]);
        assert_eq!(scheduler.time_remaining(slow), Some(25));
        let expired = scheduler.advance_time(30);
        assert_eq!(expired, vec![slow]);
        assert_eq!(scheduler.live_count(), 0);
        assert_eq!(scheduler.expired_ids, vec![fast, also_fast, slow]);
        assert!(!scheduler.end(fast));
    }
}
