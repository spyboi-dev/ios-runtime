//! WebKit round 8 (Milestone 92): service workers
//! (registration scopes bounded by the script
//! directory or a Service-Worker-Allowed header,
//! install/waiting/active lifecycle, client control
//! and claim); Cache Storage (Cache and CacheStorage
//! with Vary-aware matching and the put refusals);
//! push subscriptions (permission, application
//! server key validation, endpoint rotation, delivery
//! acknowledgement); and credential mediation
//! (password, federated, and public-key credentials
//! under silent/optional/required mediation, with
//! exact-origin isolation for passwords and
//! registrable-domain-suffix checks for public-key
//! relying party ids).

use crate::round7::site_of7;
use crate::WebError;

fn sec_err(msg: &str) -> WebError {
    WebError::NavigationFailed(format!("SecurityError: {msg}"))
}

fn invalid_err(msg: &str) -> WebError {
    WebError::InvalidUrl(msg.to_string())
}

// ---------------------------------------------------------------------
// URL helpers
// ---------------------------------------------------------------------

/// A parsed absolute URL: scheme and host lowercased,
/// host without brackets, effective port, path
/// ("/" when absent), and query without fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Parsed8 {
    scheme: String,
    host: String,
    port: u16,
    path: String,
    query: Option<String>,
}

fn default_port8(scheme: &str) -> u16 {
    if scheme == "https" || scheme == "wss" {
        443
    } else {
        80
    }
}

fn parse8(raw: &str) -> Option<Parsed8> {
    let (scheme_raw, rest) = raw.split_once("://")?;
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme.is_empty()
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
    {
        return None;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let remainder = &rest[authority_end..];
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let (host, port) = if let Some(stripped) = host_port.strip_prefix('[') {
        let close = stripped.find(']')?;
        let host = stripped[..close].to_ascii_lowercase();
        let after = &stripped[close + 1..];
        let port = if after.is_empty() {
            default_port8(&scheme)
        } else if let Some(p) = after.strip_prefix(':') {
            p.parse::<u16>().ok()?
        } else {
            return None;
        };
        (host, port)
    } else {
        match host_port.rsplit_once(':') {
            Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => {
                (h.to_ascii_lowercase(), p.parse::<u16>().ok()?)
            }
            _ => (host_port.to_ascii_lowercase(), default_port8(&scheme)),
        }
    };
    if host.is_empty() {
        return None;
    }
    let (path, query) = if let Some(path_rest) = remainder.strip_prefix('/') {
        let full = format!("/{path_rest}");
        let no_fragment = full.split('#').next().unwrap_or(&full);
        match no_fragment.split_once('?') {
            Some((p, q)) => (p.to_string(), Some(q.to_string())),
            None => (no_fragment.to_string(), None),
        }
    } else if let Some(q) = remainder.strip_prefix('?') {
        (
            "/".to_string(),
            Some(q.split('#').next().unwrap_or(q).to_string()),
        )
    } else {
        ("/".to_string(), None)
    };
    Some(Parsed8 {
        scheme,
        host,
        port,
        path,
        query,
    })
}

fn host_display8(host: &str) -> String {
    if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

/// An origin: scheme, host, and effective port.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Origin8 {
    scheme: String,
    host: String,
    port: u16,
}

impl Origin8 {
    fn from_parsed(parsed: &Parsed8) -> Self {
        Self {
            scheme: parsed.scheme.clone(),
            host: parsed.host.clone(),
            port: parsed.port,
        }
    }

    fn display8(&self) -> String {
        if self.port == default_port8(&self.scheme) {
            format!("{}://{}", self.scheme, host_display8(&self.host))
        } else {
            format!(
                "{}://{}:{}",
                self.scheme,
                host_display8(&self.host),
                self.port
            )
        }
    }
}

fn is_local_host8(host: &str) -> bool {
    host == "localhost" || host == "127.0.0.1" || host == "::1"
}

/// Secure context for service workers and credentials:
/// https anywhere, http only on a local host.
fn is_secure8(parsed: &Parsed8) -> bool {
    parsed.scheme == "https" || (parsed.scheme == "http" && is_local_host8(&parsed.host))
}

/// Canonical path: leading slash, dot segments
/// resolved, repeated slashes collapsed, no trailing
/// slash except the root itself.
fn normalize_path8(raw: &str) -> String {
    let no_fragment = raw.split('#').next().unwrap_or(raw);
    let path = no_fragment.split('?').next().unwrap_or(no_fragment);
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    if segments.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", segments.join("/"))
    }
}

/// The directory of a canonical path: everything up
/// to the last slash. "/app/sw.js" -> "/app",
/// "/sw.js" -> "/".
fn directory8(path: &str) -> String {
    let canonical = normalize_path8(path);
    match canonical.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(index) => canonical[..index].to_string(),
    }
}

/// Whether `path` is `prefix` or sits under it on a
/// segment boundary: "/app" covers "/app" and
/// "/app/x" but not "/apple". Both inputs are
/// canonicalized first.
fn path_within8(path: &str, prefix: &str) -> bool {
    let path = normalize_path8(path);
    let prefix = normalize_path8(prefix);
    if prefix == "/" {
        return true;
    }
    path == prefix || path.starts_with(&format!("{prefix}/"))
}

/// Path normalization for cache keys: dot segments
/// resolved but a trailing slash preserved, so "/a"
/// and "/a/" stay distinct URLs.
fn normalize_url_path8(path: &str) -> String {
    let trailing = path.ends_with('/') || path.ends_with("/.") || path.ends_with("/..");
    let canonical = normalize_path8(path);
    if trailing && canonical != "/" {
        format!("{canonical}/")
    } else {
        canonical
    }
}

/// Canonical URL string for cache comparison: scheme,
/// host, and port normalized, fragment stripped, and
/// the query stripped when `ignore_search` is set.
fn canonical_url8(raw: &str, ignore_search: bool) -> Option<String> {
    let parsed = parse8(raw)?;
    let mut out = format!(
        "{}://{}:{}{}",
        parsed.scheme,
        host_display8(&parsed.host),
        parsed.port,
        normalize_url_path8(&parsed.path)
    );
    if !ignore_search {
        if let Some(query) = &parsed.query {
            out.push('?');
            out.push_str(query);
        }
    }
    Some(out)
}

// ---------------------------------------------------------------------
// Service workers
// ---------------------------------------------------------------------

/// The lifecycle state of a service worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerState8 {
    Installing,
    Waiting,
    Active,
    Redundant,
}

/// A snapshot of a service worker registration. The
/// `script_url`, `script_hash`, and `generation`
/// describe the newest worker; `state` is Waiting
/// while a newer worker waits behind the active one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registration8 {
    pub scope: String,
    pub script_url: String,
    pub state: WorkerState8,
    pub generation: u64,
    pub script_hash: u64,
    pub active_generation: Option<u64>,
    pub waiting_generation: Option<u64>,
}

#[derive(Debug, Clone)]
struct Worker8 {
    script_url: String,
    hash: u64,
    generation: u64,
}

#[derive(Debug, Clone)]
struct SwEntry8 {
    origin: Origin8,
    scope_path: String,
    active: Option<Worker8>,
    waiting: Option<Worker8>,
    next_generation: u64,
}

impl SwEntry8 {
    fn scope_url8(&self) -> String {
        if self.scope_path == "/" {
            format!("{}/", self.origin.display8())
        } else {
            format!("{}{}/", self.origin.display8(), self.scope_path)
        }
    }

    fn snapshot8(&self) -> Registration8 {
        let newest = self
            .waiting
            .as_ref()
            .or(self.active.as_ref())
            .expect("a registration always holds a worker");
        Registration8 {
            scope: self.scope_url8(),
            script_url: newest.script_url.clone(),
            state: if self.waiting.is_some() {
                WorkerState8::Waiting
            } else {
                WorkerState8::Active
            },
            generation: newest.generation,
            script_hash: newest.hash,
            active_generation: self.active.as_ref().map(|w| w.generation),
            waiting_generation: self.waiting.as_ref().map(|w| w.generation),
        }
    }
}

#[derive(Debug, Clone)]
struct Client8 {
    id: String,
    url: String,
    controller: Option<(Origin8, String)>,
}

/// The service worker registry: registrations keyed
/// by origin and scope path, plus the clients they
/// control.
#[derive(Debug, Default)]
pub struct ServiceWorkerRegistry8 {
    entries: Vec<SwEntry8>,
    clients: Vec<Client8>,
    scope_matches: u64,
    redundant_workers: u64,
}

impl ServiceWorkerRegistry8 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn registration_count8(&self) -> usize {
        self.entries.len()
    }

    /// Successful `match_scope8` lookups so far.
    pub fn scope_matches8(&self) -> u64 {
        self.scope_matches
    }

    /// Workers replaced by a newer activation.
    pub fn redundant_workers8(&self) -> u64 {
        self.redundant_workers
    }

    /// Register a service worker. The script must be
    /// in a secure context; the scope defaults to the
    /// script's directory and may not exceed the max
    /// scope (the script directory, or a broader
    /// same-origin `Service-Worker-Allowed` prefix).
    /// A first registration activates immediately; a
    /// changed script installs a waiting worker.
    pub fn register8(
        &mut self,
        script_url: &str,
        scope: Option<&str>,
        service_worker_allowed: Option<&str>,
        script_hash: u64,
    ) -> Result<Registration8, WebError> {
        self.register_impl8(script_url, scope, service_worker_allowed, script_hash, false)
    }

    /// Register with skip-waiting: a changed script
    /// activates immediately instead of waiting.
    pub fn register8_with_skip_waiting(
        &mut self,
        script_url: &str,
        scope: Option<&str>,
        service_worker_allowed: Option<&str>,
        script_hash: u64,
    ) -> Result<Registration8, WebError> {
        self.register_impl8(script_url, scope, service_worker_allowed, script_hash, true)
    }

    fn register_impl8(
        &mut self,
        script_url: &str,
        scope: Option<&str>,
        service_worker_allowed: Option<&str>,
        script_hash: u64,
        skip_waiting: bool,
    ) -> Result<Registration8, WebError> {
        let script = parse8(script_url)
            .ok_or_else(|| invalid_err(&format!("invalid script URL: {script_url}")))?;
        if !is_secure8(&script) {
            return Err(sec_err(
                "service worker script must be https or http on a local host",
            ));
        }
        let origin = Origin8::from_parsed(&script);
        let script_dir = directory8(&script.path);
        let script_url_normalized = format!(
            "{}{}{}",
            origin.display8(),
            normalize_url_path8(&script.path),
            match &script.query {
                Some(q) => format!("?{q}"),
                None => String::new(),
            }
        );

        // Max scope: the script directory, broadened by
        // a same-origin Service-Worker-Allowed prefix
        // that contains the script directory.
        let mut max_scope = script_dir.clone();
        if let Some(allowed) = service_worker_allowed {
            let allowed_path = self.resolve_scope_path8(allowed, &origin, &script_dir)?;
            if path_within8(&script_dir, &allowed_path) {
                max_scope = allowed_path;
            }
        }

        let scope_path = match scope {
            None => script_dir.clone(),
            Some("") => script_dir.clone(),
            Some(requested) => self.resolve_scope_path8(requested, &origin, &script_dir)?,
        };
        if !path_within8(&scope_path, &max_scope) {
            return Err(sec_err(&format!(
                "scope {scope_path} is not within the max scope {max_scope}"
            )));
        }

        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|e| e.origin == origin && e.scope_path == scope_path)
        {
            let newest = entry
                .waiting
                .as_ref()
                .or(entry.active.as_ref())
                .expect("a registration always holds a worker");
            if newest.script_url == script_url_normalized && newest.hash == script_hash {
                return Ok(entry.snapshot8());
            }
            let generation = entry.next_generation;
            entry.next_generation += 1;
            let worker = Worker8 {
                script_url: script_url_normalized,
                hash: script_hash,
                generation,
            };
            if skip_waiting || entry.active.is_none() {
                if entry.active.is_some() {
                    self.redundant_workers += 1;
                }
                entry.active = Some(worker);
                entry.waiting = None;
            } else {
                entry.waiting = Some(worker);
            }
            return Ok(entry.snapshot8());
        }

        let entry = SwEntry8 {
            origin,
            scope_path,
            active: Some(Worker8 {
                script_url: script_url_normalized,
                hash: script_hash,
                generation: 1,
            }),
            waiting: None,
            next_generation: 2,
        };
        let snapshot = entry.snapshot8();
        self.entries.push(entry);
        Ok(snapshot)
    }

    /// Resolve a scope or Service-Worker-Allowed value
    /// to a canonical path on the script's origin.
    /// Absolute URLs must be same-origin; relative
    /// values resolve against the script directory.
    fn resolve_scope_path8(
        &self,
        value: &str,
        origin: &Origin8,
        script_dir: &str,
    ) -> Result<String, WebError> {
        if value.contains("://") {
            let parsed = parse8(value)
                .ok_or_else(|| invalid_err(&format!("invalid scope URL: {value}")))?;
            if Origin8::from_parsed(&parsed) != *origin {
                return Err(sec_err("scope must be same-origin with the script"));
            }
            Ok(normalize_path8(&parsed.path))
        } else if value.starts_with('/') {
            Ok(normalize_path8(value))
        } else {
            let base = if script_dir == "/" {
                "/".to_string()
            } else {
                format!("{script_dir}/")
            };
            Ok(normalize_path8(&format!("{base}{value}")))
        }
    }

    /// Find a registration by scope, given as a full
    /// scope URL or a bare path.
    fn resolve_entry8(&self, scope: &str) -> Option<usize> {
        if scope.contains("://") {
            let parsed = parse8(scope)?;
            let origin = Origin8::from_parsed(&parsed);
            let path = normalize_path8(&parsed.path);
            self.entries
                .iter()
                .position(|e| e.origin == origin && e.scope_path == path)
        } else {
            let path = normalize_path8(scope);
            self.entries.iter().position(|e| e.scope_path == path)
        }
    }

    pub fn registration8(&self, scope: &str) -> Option<Registration8> {
        self.resolve_entry8(scope)
            .map(|index| self.entries[index].snapshot8())
    }

    /// Promote the waiting worker of a registration;
    /// the old active worker becomes redundant.
    /// Returns false when there is no waiting worker.
    pub fn activate_waiting8(&mut self, scope: &str) -> bool {
        let Some(index) = self.resolve_entry8(scope) else {
            return false;
        };
        let entry = &mut self.entries[index];
        match entry.waiting.take() {
            Some(worker) => {
                if entry.active.is_some() {
                    self.redundant_workers += 1;
                }
                entry.active = Some(worker);
                true
            }
            None => false,
        }
    }

    /// Skip waiting: activate the waiting worker now.
    pub fn skip_waiting8(&mut self, scope: &str) -> bool {
        self.activate_waiting8(scope)
    }

    fn find_match8(&self, parsed: &Parsed8) -> Option<usize> {
        let origin = Origin8::from_parsed(parsed);
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                entry.origin == origin
                    && entry.active.is_some()
                    && path_within8(&parsed.path, &entry.scope_path)
            })
            .max_by_key(|(_, entry)| entry.scope_path.len())
            .map(|(index, _)| index)
    }

    /// The registration controlling a URL: the longest
    /// matching scope with an active worker, same
    /// origin, on a segment boundary.
    pub fn match_scope8(&mut self, url: &str) -> Option<Registration8> {
        let parsed = parse8(url)?;
        let index = self.find_match8(&parsed)?;
        self.scope_matches += 1;
        Some(self.entries[index].snapshot8())
    }

    /// Record a client navigation: the client becomes
    /// controlled by the matching active registration,
    /// if any. Returns the controlling registration.
    pub fn navigate_client8(&mut self, client_id: &str, url: &str) -> Option<Registration8> {
        let controller = parse8(url).and_then(|parsed| {
            self.find_match8(&parsed).map(|index| {
                let entry = &self.entries[index];
                (entry.origin.clone(), entry.scope_path.clone())
            })
        });
        if let Some(client) = self.clients.iter_mut().find(|c| c.id == client_id) {
            client.url = url.to_string();
            client.controller = controller.clone();
        } else {
            self.clients.push(Client8 {
                id: client_id.to_string(),
                url: url.to_string(),
                controller: controller.clone(),
            });
        }
        controller.and_then(|(origin, path)| {
            self.entries
                .iter()
                .find(|e| e.origin == origin && e.scope_path == path)
                .map(|e| e.snapshot8())
        })
    }

    /// Take control of in-scope clients that have no
    /// controller yet. Returns how many were claimed.
    pub fn clients_claim8(&mut self, scope: &str) -> usize {
        let Some(index) = self.resolve_entry8(scope) else {
            return 0;
        };
        let entry = &self.entries[index];
        if entry.active.is_none() {
            return 0;
        }
        let key = (entry.origin.clone(), entry.scope_path.clone());
        let mut claimed = 0;
        for client in self.clients.iter_mut() {
            if client.controller.is_some() {
                continue;
            }
            let Some(parsed) = parse8(&client.url) else {
                continue;
            };
            if Origin8::from_parsed(&parsed) == key.0 && path_within8(&parsed.path, &key.1) {
                client.controller = Some(key.clone());
                claimed += 1;
            }
        }
        claimed
    }

    pub fn controller_for8(&self, client_id: &str) -> Option<Registration8> {
        let client = self.clients.iter().find(|c| c.id == client_id)?;
        let (origin, path) = client.controller.as_ref()?;
        self.entries
            .iter()
            .find(|e| e.origin == *origin && e.scope_path == *path && e.active.is_some())
            .map(|e| e.snapshot8())
    }

    /// Remove a registration and uncontrol its clients.
    pub fn unregister8(&mut self, scope: &str) -> bool {
        let Some(index) = self.resolve_entry8(scope) else {
            return false;
        };
        let entry = self.entries.remove(index);
        let key = (entry.origin, entry.scope_path);
        for client in self.clients.iter_mut() {
            if client.controller.as_ref() == Some(&key) {
                client.controller = None;
            }
        }
        true
    }
}

// ---------------------------------------------------------------------
// Cache Storage
// ---------------------------------------------------------------------

/// A request as stored in a cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheRequest8 {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
}

impl CacheRequest8 {
    pub fn new(method: &str, url: &str) -> Self {
        Self {
            method: method.to_string(),
            url: url.to_string(),
            headers: Vec::new(),
        }
    }

    pub fn get(url: &str) -> Self {
        Self::new("GET", url)
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    pub fn header8(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// A response as stored in a cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheResponse8 {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl CacheResponse8 {
    pub fn new(status: u16, body: Vec<u8>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body,
        }
    }

    pub fn text(status: u16, body: &str) -> Self {
        Self::new(status, body.as_bytes().to_vec())
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    pub fn header8(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn body_string8(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Options for cache matching.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MatchOptions8 {
    pub ignore_search: bool,
    pub ignore_method: bool,
    pub ignore_vary: bool,
}

impl MatchOptions8 {
    pub fn new() -> Self {
        Self::default()
    }
}

/// The normalized value of a header: every value for
/// the name (case-insensitive), trimmed and joined
/// with ", ". `None` when the header is absent.
pub fn normalized_header_value8(headers: &[(String, String)], name: &str) -> Option<String> {
    let values: Vec<&str> = headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
        .collect();
    if values.is_empty() {
        None
    } else {
        Some(values.join(", "))
    }
}

/// The Vary field names of a response: lowercased,
/// comma-split across every Vary header, duplicates
/// collapsed. A "*" token is kept as "*".
pub fn vary_names8(response: &CacheResponse8) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for (name, value) in &response.headers {
        if !name.eq_ignore_ascii_case("vary") {
            continue;
        }
        for token in value.split(',') {
            let token = token.trim().to_ascii_lowercase();
            if !token.is_empty() && !names.contains(&token) {
                names.push(token);
            }
        }
    }
    names
}

fn method_matches8(query_method: &str, stored_method: &str, ignore_method: bool) -> bool {
    if ignore_method {
        return true;
    }
    let query = query_method.trim().to_ascii_uppercase();
    let stored = stored_method.trim().to_ascii_uppercase();
    query == stored || (query == "HEAD" && stored == "GET")
}

/// Whether a query request satisfies a stored
/// response's Vary header against the stored request.
fn vary_matches8(
    response: &CacheResponse8,
    stored_request: &CacheRequest8,
    query_request: &CacheRequest8,
) -> bool {
    for name in vary_names8(response) {
        if name == "*" {
            return false;
        }
        let stored_value = normalized_header_value8(&stored_request.headers, &name);
        let query_value = normalized_header_value8(&query_request.headers, &name);
        if stored_value != query_value {
            return false;
        }
    }
    true
}

#[derive(Debug, Clone)]
struct StoredEntry8 {
    request: CacheRequest8,
    response: CacheResponse8,
}

fn entry_matches8(entry: &StoredEntry8, query: &CacheRequest8, options: &MatchOptions8) -> bool {
    let stored_url = canonical_url8(&entry.request.url, options.ignore_search);
    let query_url = canonical_url8(&query.url, options.ignore_search);
    if stored_url.is_none() || stored_url != query_url {
        return false;
    }
    if !method_matches8(&query.method, &entry.request.method, options.ignore_method) {
        return false;
    }
    if !options.ignore_vary && !vary_matches8(&entry.response, &entry.request, query) {
        return false;
    }
    true
}

/// One named cache: request/response pairs in
/// insertion order.
#[derive(Debug, Clone)]
pub struct Cache8 {
    name: String,
    entries: Vec<StoredEntry8>,
}

impl Cache8 {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            entries: Vec::new(),
        }
    }

    pub fn name8(&self) -> &str {
        &self.name
    }

    pub fn len8(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty8(&self) -> bool {
        self.entries.is_empty()
    }

    /// Store a response for a request. Refuses
    /// non-GET requests, 206 responses, `Vary: *`
    /// responses, and non-http(s) URLs. An entry the
    /// new request would match is replaced, so Vary
    /// variants of one URL coexist.
    pub fn put8(
        &mut self,
        request: CacheRequest8,
        response: CacheResponse8,
    ) -> Result<(), WebError> {
        if !request.method.trim().eq_ignore_ascii_case("GET") {
            return Err(sec_err("Cache.put only accepts GET requests"));
        }
        if response.status == 206 {
            return Err(sec_err("Cache.put refuses 206 Partial Content responses"));
        }
        if vary_names8(&response).iter().any(|n| n == "*") {
            return Err(sec_err("Cache.put refuses Vary: * responses"));
        }
        let parsed = parse8(&request.url)
            .ok_or_else(|| invalid_err(&format!("invalid cache URL: {}", request.url)))?;
        if parsed.scheme != "http" && parsed.scheme != "https" {
            return Err(sec_err("Cache.put only accepts http(s) URLs"));
        }
        let mut request = request;
        if let Some(hash) = request.url.find('#') {
            request.url.truncate(hash);
        }
        let new_key = canonical_url8(&request.url, false);
        self.entries.retain(|entry| {
            !(canonical_url8(&entry.request.url, false) == new_key
                && vary_matches8(&entry.response, &entry.request, &request))
        });
        self.entries.push(StoredEntry8 { request, response });
        Ok(())
    }

    /// The first stored response matching the query
    /// request under the options.
    pub fn match8(
        &self,
        request: &CacheRequest8,
        options: &MatchOptions8,
    ) -> Option<CacheResponse8> {
        self.entries
            .iter()
            .find(|entry| entry_matches8(entry, request, options))
            .map(|entry| entry.response.clone())
    }

    /// Remove every entry matching the request.
    /// Returns true when anything was removed.
    pub fn delete8(&mut self, request: &CacheRequest8, options: &MatchOptions8) -> bool {
        let before = self.entries.len();
        self.entries
            .retain(|entry| !entry_matches8(entry, request, options));
        self.entries.len() != before
    }

    /// The stored requests, in insertion order.
    pub fn keys8(&self) -> Vec<CacheRequest8> {
        self.entries.iter().map(|e| e.request.clone()).collect()
    }
}

/// Cache Storage: named caches in creation order.
#[derive(Debug, Default)]
pub struct CacheStorage8 {
    caches: Vec<Cache8>,
}

impl CacheStorage8 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Open a cache by name, creating it when absent.
    pub fn open8(&mut self, name: &str) -> &mut Cache8 {
        if let Some(index) = self.caches.iter().position(|c| c.name == name) {
            return &mut self.caches[index];
        }
        self.caches.push(Cache8::new(name));
        self.caches.last_mut().expect("just pushed")
    }

    pub fn has8(&self, name: &str) -> bool {
        self.caches.iter().any(|c| c.name == name)
    }

    pub fn delete8(&mut self, name: &str) -> bool {
        let before = self.caches.len();
        self.caches.retain(|c| c.name != name);
        self.caches.len() != before
    }

    /// Cache names in creation order.
    pub fn keys8(&self) -> Vec<String> {
        self.caches.iter().map(|c| c.name.clone()).collect()
    }

    /// Match across all caches in creation order; the
    /// first cache with a hit wins.
    pub fn match8(
        &self,
        request: &CacheRequest8,
        options: &MatchOptions8,
    ) -> Option<CacheResponse8> {
        self.caches
            .iter()
            .find_map(|cache| cache.match8(request, options))
    }
}

// ---------------------------------------------------------------------
// Push
// ---------------------------------------------------------------------

/// The push permission state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PushPermission8 {
    #[default]
    Default,
    Granted,
    Denied,
}

/// A push subscription: its endpoint, the
/// application server key it was created with, and
/// its expiration time in milliseconds, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushSubscription8 {
    pub endpoint: String,
    pub application_server_key: Vec<u8>,
    pub expiration_time: Option<u64>,
    pub created_ms: u64,
}

/// One delivered push message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushDelivery8 {
    pub id: u64,
    pub endpoint: String,
    pub payload: Vec<u8>,
    pub delivered_ms: u64,
    pub acked: bool,
}

/// Push delivery counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PushStats8 {
    pub delivered: u64,
    pub acked: u64,
    pub pending: u64,
    pub rotations: u64,
}

fn validate_server_key8(key: &[u8]) -> Result<(), WebError> {
    if key.len() != 65 || key.first() != Some(&0x04) {
        return Err(sec_err(
            "application server key must be a 65-byte uncompressed P-256 point",
        ));
    }
    Ok(())
}

/// The push manager: one subscription, its
/// deliveries, and endpoint rotation.
#[derive(Debug, Default)]
pub struct PushManager8 {
    permission: PushPermission8,
    subscription: Option<PushSubscription8>,
    endpoint_counter: u64,
    invalidated_endpoints: Vec<String>,
    deliveries: Vec<PushDelivery8>,
    next_delivery_id: u64,
    rotations: u64,
}

impl PushManager8 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_permission8(&mut self, permission: PushPermission8) {
        self.permission = permission;
    }

    pub fn permission8(&self) -> PushPermission8 {
        self.permission
    }

    pub fn subscription8(&self) -> Option<&PushSubscription8> {
        self.subscription.as_ref()
    }

    fn next_endpoint8(&mut self) -> String {
        self.endpoint_counter += 1;
        format!("https://push.example/sub/{}", self.endpoint_counter)
    }

    /// Subscribe. Requires granted permission and
    /// `user_visible_only`; the key must be a 65-byte
    /// uncompressed point. Subscribing again with the
    /// same key returns the existing subscription;
    /// a different key is refused until unsubscribe
    /// or rotation.
    pub fn subscribe8(
        &mut self,
        application_server_key: &[u8],
        user_visible_only: bool,
        now_ms: u64,
    ) -> Result<PushSubscription8, WebError> {
        if self.permission != PushPermission8::Granted {
            return Err(sec_err("push permission is not granted"));
        }
        if !user_visible_only {
            return Err(sec_err("only user-visible push subscriptions are supported"));
        }
        validate_server_key8(application_server_key)?;
        if let Some(existing) = &self.subscription {
            if existing.application_server_key == application_server_key {
                return Ok(existing.clone());
            }
            return Err(sec_err(
                "already subscribed with a different application server key",
            ));
        }
        let endpoint = self.next_endpoint8();
        let subscription = PushSubscription8 {
            endpoint,
            application_server_key: application_server_key.to_vec(),
            expiration_time: None,
            created_ms: now_ms,
        };
        self.subscription = Some(subscription.clone());
        Ok(subscription)
    }

    pub fn unsubscribe8(&mut self) -> bool {
        match self.subscription.take() {
            Some(subscription) => {
                self.invalidated_endpoints.push(subscription.endpoint);
                true
            }
            None => false,
        }
    }

    /// Rotate the application server key: the
    /// subscription moves to a fresh endpoint and the
    /// old endpoint stops being valid.
    pub fn rotate_key8(
        &mut self,
        new_key: &[u8],
        now_ms: u64,
    ) -> Result<PushSubscription8, WebError> {
        validate_server_key8(new_key)?;
        let Some(current) = self.subscription.clone() else {
            return Err(sec_err("no subscription to rotate"));
        };
        self.invalidated_endpoints.push(current.endpoint.clone());
        let endpoint = self.next_endpoint8();
        self.rotations += 1;
        let subscription = PushSubscription8 {
            endpoint,
            application_server_key: new_key.to_vec(),
            expiration_time: current.expiration_time,
            created_ms: now_ms,
        };
        self.subscription = Some(subscription.clone());
        Ok(subscription)
    }

    pub fn is_endpoint_valid8(&self, endpoint: &str) -> bool {
        self.subscription
            .as_ref()
            .map(|s| s.endpoint == endpoint)
            .unwrap_or(false)
            && !self.invalidated_endpoints.iter().any(|e| e == endpoint)
    }

    pub fn set_expiration8(&mut self, expiration_time: Option<u64>) -> bool {
        match &mut self.subscription {
            Some(subscription) => {
                subscription.expiration_time = expiration_time;
                true
            }
            None => false,
        }
    }

    pub fn is_expired8(&self, now_ms: u64) -> bool {
        self.subscription
            .as_ref()
            .and_then(|s| s.expiration_time)
            .map(|expiry| now_ms >= expiry)
            .unwrap_or(false)
    }

    /// Deliver a push message to the current
    /// subscription. Refuses when unsubscribed,
    /// expired, or the payload is empty.
    pub fn deliver8(&mut self, payload: &[u8], now_ms: u64) -> Result<PushDelivery8, WebError> {
        let Some(subscription) = &self.subscription else {
            return Err(sec_err("no push subscription"));
        };
        if self.is_expired8(now_ms) {
            return Err(sec_err("push subscription has expired"));
        }
        if payload.is_empty() {
            return Err(sec_err("push payload must not be empty"));
        }
        self.next_delivery_id += 1;
        let delivery = PushDelivery8 {
            id: self.next_delivery_id,
            endpoint: subscription.endpoint.clone(),
            payload: payload.to_vec(),
            delivered_ms: now_ms,
            acked: false,
        };
        self.deliveries.push(delivery.clone());
        Ok(delivery)
    }

    /// Acknowledge a delivery. Returns true only on
    /// the pending-to-acked transition.
    pub fn ack8(&mut self, id: u64) -> bool {
        match self.deliveries.iter_mut().find(|d| d.id == id) {
            Some(delivery) if !delivery.acked => {
                delivery.acked = true;
                true
            }
            _ => false,
        }
    }

    pub fn stats8(&self) -> PushStats8 {
        let delivered = self.deliveries.len() as u64;
        let acked = self.deliveries.iter().filter(|d| d.acked).count() as u64;
        PushStats8 {
            delivered,
            acked,
            pending: delivered - acked,
            rotations: self.rotations,
        }
    }
}

// ---------------------------------------------------------------------
// Credential mediation
// ---------------------------------------------------------------------

/// A stored credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Credential8 {
    Password {
        id: String,
        password: String,
        origin: String,
    },
    Federated {
        id: String,
        provider: String,
        origin: String,
    },
    PublicKey {
        id: String,
        origin: String,
        rp_id: String,
    },
}

impl Credential8 {
    pub fn id8(&self) -> &str {
        match self {
            Self::Password { id, .. } | Self::Federated { id, .. } | Self::PublicKey { id, .. } => {
                id
            }
        }
    }

    pub fn origin8(&self) -> &str {
        match self {
            Self::Password { origin, .. }
            | Self::Federated { origin, .. }
            | Self::PublicKey { origin, .. } => origin,
        }
    }

    fn kind8(&self) -> &'static str {
        match self {
            Self::Password { .. } => "password",
            Self::Federated { .. } => "federated",
            Self::PublicKey { .. } => "public-key",
        }
    }

    fn with_origin8(self, origin: String) -> Self {
        match self {
            Self::Password { id, password, .. } => Self::Password {
                id,
                password,
                origin,
            },
            Self::Federated { id, provider, .. } => Self::Federated {
                id,
                provider,
                origin,
            },
            Self::PublicKey { id, rp_id, .. } => Self::PublicKey { id, origin, rp_id },
        }
    }
}

/// How much user mediation a credential request
/// allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mediation8 {
    Silent,
    Optional,
    Required,
}

/// A credential request: which credential types the
/// origin accepts, under which mediation, and the
/// credential the user picked when mediation already
/// happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialRequest8 {
    pub origin: String,
    pub mediation: Mediation8,
    pub password: bool,
    pub federated_providers: Vec<String>,
    pub public_key_rp_id: Option<String>,
    pub user_selected_id: Option<String>,
}

impl CredentialRequest8 {
    pub fn new(origin: &str, mediation: Mediation8) -> Self {
        Self {
            origin: origin.to_string(),
            mediation,
            password: false,
            federated_providers: Vec::new(),
            public_key_rp_id: None,
            user_selected_id: None,
        }
    }
}

/// The outcome of a credential request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialOutcome8 {
    Selected(Credential8),
    NeedsMediation(Vec<Credential8>),
    None,
    Refused(String),
}

fn canonical_origin8(origin: &str) -> Option<String> {
    parse8(origin).map(|parsed| Origin8::from_parsed(&parsed).display8())
}

/// Whether `rp_id` is a registrable-domain suffix
/// of `host`: the host itself, or a suffix that
/// still contains the registrable domain (so a bare
/// public suffix like "com" never qualifies).
fn rp_suffix_valid8(rp_id: &str, host: &str) -> bool {
    let rp = rp_id.trim_end_matches('.').to_ascii_lowercase();
    if rp.is_empty() {
        return false;
    }
    if rp == host {
        return true;
    }
    if !host.ends_with(&format!(".{rp}")) {
        return false;
    }
    let Some(site) = site_of7(&format!("https://{}", host_display8(host))) else {
        return false;
    };
    rp == site || rp.ends_with(&format!(".{site}"))
}

fn host_within_rp8(host: &str, rp_id: &str) -> bool {
    let rp = rp_id.trim_end_matches('.').to_ascii_lowercase();
    host == rp || host.ends_with(&format!(".{rp}"))
}

/// The credential mediator: a credential store plus
/// the mediation rules for handing credentials out.
#[derive(Debug, Default)]
pub struct CredentialMediator8 {
    credentials: Vec<Credential8>,
}

impl CredentialMediator8 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len8(&self) -> usize {
        self.credentials.len()
    }

    pub fn is_empty8(&self) -> bool {
        self.credentials.is_empty()
    }

    /// Store a credential. The origin must be secure
    /// (https, or http on a local host) and the id
    /// non-empty. Storing the same kind and id for an
    /// origin replaces the earlier credential. The
    /// stored origin is canonicalized to
    /// scheme+host+port.
    pub fn store8(&mut self, credential: Credential8) -> Result<(), WebError> {
        let parsed = parse8(credential.origin8())
            .ok_or_else(|| invalid_err(&format!("invalid origin: {}", credential.origin8())))?;
        if !is_secure8(&parsed) {
            return Err(sec_err("credentials require a secure origin"));
        }
        if credential.id8().trim().is_empty() {
            return Err(sec_err("credential id must not be empty"));
        }
        let origin = Origin8::from_parsed(&parsed).display8();
        let credential = credential.with_origin8(origin);
        self.credentials.retain(|existing| {
            !(existing.kind8() == credential.kind8()
                && existing.id8() == credential.id8()
                && existing.origin8() == credential.origin8()
                && match (existing, &credential) {
                    (
                        Credential8::Federated { provider: a, .. },
                        Credential8::Federated { provider: b, .. },
                    ) => a == b,
                    _ => true,
                })
        });
        self.credentials.push(credential);
        Ok(())
    }

    fn candidates8(&self, request: &CredentialRequest8, parsed: &Parsed8) -> Vec<Credential8> {
        let request_origin = Origin8::from_parsed(parsed).display8();
        self.credentials
            .iter()
            .filter(|credential| match credential {
                Credential8::Password { origin, .. } => {
                    request.password && canonical_origin8(origin).as_deref() == Some(&request_origin)
                }
                Credential8::Federated {
                    provider, origin, ..
                } => {
                    canonical_origin8(origin).as_deref() == Some(&request_origin)
                        && request
                            .federated_providers
                            .iter()
                            .any(|p| p.trim_end_matches('/') == provider.trim_end_matches('/'))
                }
                Credential8::PublicKey { origin, rp_id, .. } => {
                    let Some(request_rp) = &request.public_key_rp_id else {
                        return false;
                    };
                    let rp = request_rp.trim_end_matches('.').to_ascii_lowercase();
                    if rp_id.trim_end_matches('.').to_ascii_lowercase() != rp {
                        return false;
                    }
                    if !rp_suffix_valid8(&rp, &parsed.host) {
                        return false;
                    }
                    match parse8(origin) {
                        Some(cred_parsed) => host_within_rp8(&cred_parsed.host, &rp),
                        None => false,
                    }
                }
            })
            .cloned()
            .collect()
    }

    /// Resolve a credential request. Password and
    /// federated credentials match on exact origin;
    /// public-key credentials match on the relying
    /// party id, which must be a registrable-domain
    /// suffix of the request origin's host. Silent
    /// mediation selects only a lone candidate;
    /// optional mediation selects a lone candidate or
    /// the user's pick; required mediation always
    /// needs the user's pick.
    pub fn get8(&self, request: &CredentialRequest8) -> CredentialOutcome8 {
        let Some(parsed) = parse8(&request.origin) else {
            return CredentialOutcome8::Refused(format!("invalid origin: {}", request.origin));
        };
        if !is_secure8(&parsed) {
            return CredentialOutcome8::Refused(
                "credential requests require a secure origin".to_string(),
            );
        }
        let candidates = self.candidates8(request, &parsed);
        if candidates.is_empty() {
            return CredentialOutcome8::None;
        }
        let selected = request.user_selected_id.as_ref().and_then(|id| {
            candidates
                .iter()
                .find(|c| c.id8() == id)
                .cloned()
        });
        match request.mediation {
            Mediation8::Silent => {
                if candidates.len() == 1 {
                    CredentialOutcome8::Selected(candidates.into_iter().next().expect("one"))
                } else {
                    CredentialOutcome8::None
                }
            }
            Mediation8::Optional => {
                if let Some(credential) = selected {
                    CredentialOutcome8::Selected(credential)
                } else if candidates.len() == 1 {
                    CredentialOutcome8::Selected(candidates.into_iter().next().expect("one"))
                } else {
                    CredentialOutcome8::NeedsMediation(candidates)
                }
            }
            Mediation8::Required => match selected {
                Some(credential) => CredentialOutcome8::Selected(credential),
                None => CredentialOutcome8::NeedsMediation(candidates),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ----- service workers -----

    #[test]
    fn sw_default_scope_and_activation() {
        let mut registry = ServiceWorkerRegistry8::new();
        let registration = registry
            .register8("https://example.com/app/sw.js", None, None, 11)
            .unwrap();
        assert_eq!(registration.scope, "https://example.com/app/");
        assert_eq!(registration.state, WorkerState8::Active);
        assert_eq!(registration.generation, 1);
        assert_eq!(registration.active_generation, Some(1));
        assert_eq!(registration.waiting_generation, None);
        // Root script defaults to the root scope.
        let root = registry
            .register8("https://example.com/sw.js", None, None, 12)
            .unwrap();
        assert_eq!(root.scope, "https://example.com/");
        // Matching: under the scope yes, outside no.
        let matched = registry
            .match_scope8("https://example.com/app/page")
            .unwrap();
        assert_eq!(matched.scope, "https://example.com/app/");
        assert_eq!(registry.scope_matches8(), 1);
        assert!(registry
            .match_scope8("https://other.example/app/page")
            .is_none());
        assert_eq!(registry.scope_matches8(), 1);
    }

    #[test]
    fn sw_scope_beyond_max_refused_allowed_header_broadens() {
        let mut registry = ServiceWorkerRegistry8::new();
        // Scope "/" is broader than the script
        // directory "/app": refused without the header.
        assert!(registry
            .register8("https://example.com/app/sw.js", Some("/"), None, 1)
            .is_err());
        // A narrower scope inside the directory is fine.
        let narrow = registry
            .register8("https://example.com/app/sw.js", Some("/app/sub/"), None, 1)
            .unwrap();
        assert_eq!(narrow.scope, "https://example.com/app/sub/");
        // Service-Worker-Allowed: / broadens the max
        // scope to the root.
        let broad = registry
            .register8("https://example.com/app/sw.js", Some("/"), Some("/"), 1)
            .unwrap();
        assert_eq!(broad.scope, "https://example.com/");
        // A cross-origin allowed value is refused, as
        // is a cross-origin scope.
        assert!(registry
            .register8(
                "https://example.com/app/sw.js",
                Some("/"),
                Some("https://evil.example/"),
                1,
            )
            .is_err());
        assert!(registry
            .register8(
                "https://example.com/app/sw.js",
                Some("https://evil.example/app/"),
                None,
                1,
            )
            .is_err());
        // An allowed value that does not contain the
        // script directory does not broaden anything.
        assert!(registry
            .register8(
                "https://example.com/app/sw.js",
                Some("/other/"),
                Some("/other/"),
                1,
            )
            .is_err());
    }

    #[test]
    fn sw_insecure_script_refused_localhost_ok() {
        let mut registry = ServiceWorkerRegistry8::new();
        assert!(registry
            .register8("http://example.com/sw.js", None, None, 1)
            .is_err());
        assert!(registry
            .register8("ftp://example.com/sw.js", None, None, 1)
            .is_err());
        assert!(registry
            .register8("http://localhost:8080/sw.js", None, None, 1)
            .is_ok());
        assert!(registry
            .register8("http://127.0.0.1/sw.js", None, None, 1)
            .is_ok());
        assert!(registry
            .register8("http://[::1]:3000/sw.js", None, None, 1)
            .is_ok());
        assert!(registry.register8("not a url", None, None, 1).is_err());
    }

    #[test]
    fn sw_longest_scope_match_and_segment_boundary() {
        let mut registry = ServiceWorkerRegistry8::new();
        registry
            .register8("https://example.com/app/sw.js", None, None, 1)
            .unwrap();
        registry
            .register8("https://example.com/app/admin/sw.js", None, None, 1)
            .unwrap();
        let matched = registry
            .match_scope8("https://example.com/app/admin/users")
            .unwrap();
        assert_eq!(matched.scope, "https://example.com/app/admin/");
        let matched = registry
            .match_scope8("https://example.com/app/page")
            .unwrap();
        assert_eq!(matched.scope, "https://example.com/app/");
        // Segment boundary: "/app" must not cover
        // "/apple" even without a trailing slash.
        let mut registry = ServiceWorkerRegistry8::new();
        registry
            .register8("https://example.com/app/sw.js", Some("/app"), None, 1)
            .unwrap();
        assert!(registry
            .match_scope8("https://example.com/apple")
            .is_none());
        assert!(registry
            .match_scope8("https://example.com/app")
            .is_some());
        assert!(registry
            .match_scope8("https://example.com/app/x")
            .is_some());
        // Scope normalization: query and fragment are
        // dropped, dot segments resolved.
        let normalized = registry
            .register8(
                "https://example.com/app/sw.js",
                Some("/app/../app/?x=1#frag"),
                None,
                1,
            )
            .unwrap();
        assert_eq!(normalized.scope, "https://example.com/app/");
    }

    #[test]
    fn sw_lifecycle_waiting_then_activate() {
        let mut registry = ServiceWorkerRegistry8::new();
        let first = registry
            .register8("https://example.com/app/sw.js", None, None, 100)
            .unwrap();
        assert_eq!(first.generation, 1);
        // Same script and hash: a no-op.
        let again = registry
            .register8("https://example.com/app/sw.js", None, None, 100)
            .unwrap();
        assert_eq!(again.generation, 1);
        assert_eq!(again.state, WorkerState8::Active);
        // Changed hash: a waiting worker, old stays
        // active and keeps controlling clients.
        let updated = registry
            .register8("https://example.com/app/sw.js", None, None, 200)
            .unwrap();
        assert_eq!(updated.state, WorkerState8::Waiting);
        assert_eq!(updated.generation, 2);
        assert_eq!(updated.active_generation, Some(1));
        assert_eq!(updated.waiting_generation, Some(2));
        let controller = registry
            .navigate_client8("c1", "https://example.com/app/page")
            .unwrap();
        assert_eq!(controller.active_generation, Some(1));
        // Activation promotes the waiting worker.
        assert!(registry.activate_waiting8("https://example.com/app/"));
        let after = registry.registration8("/app/").unwrap();
        assert_eq!(after.state, WorkerState8::Active);
        assert_eq!(after.generation, 2);
        assert_eq!(after.active_generation, Some(2));
        assert_eq!(registry.redundant_workers8(), 1);
        assert!(!registry.activate_waiting8("/app/"));
    }

    #[test]
    fn sw_skip_waiting_promotes_immediately() {
        let mut registry = ServiceWorkerRegistry8::new();
        registry
            .register8("https://example.com/sw.js", None, None, 1)
            .unwrap();
        let updated = registry
            .register8_with_skip_waiting("https://example.com/sw.js", None, None, 2)
            .unwrap();
        assert_eq!(updated.state, WorkerState8::Active);
        assert_eq!(updated.generation, 2);
        assert_eq!(registry.redundant_workers8(), 1);
        // The skip_waiting8 method promotes a waiting
        // worker the same way.
        registry
            .register8("https://example.com/sw.js", None, None, 3)
            .unwrap();
        assert_eq!(
            registry.registration8("/").unwrap().state,
            WorkerState8::Waiting
        );
        assert!(registry.skip_waiting8("/"));
        assert_eq!(registry.registration8("/").unwrap().generation, 3);
    }

    #[test]
    fn sw_clients_claim_and_unregister() {
        let mut registry = ServiceWorkerRegistry8::new();
        // A client navigated before registration is
        // uncontrolled.
        assert!(registry
            .navigate_client8("c1", "https://example.com/app/page")
            .is_none());
        registry
            .register8("https://example.com/app/sw.js", None, None, 1)
            .unwrap();
        assert!(registry.controller_for8("c1").is_none());
        // Claim takes the in-scope uncontrolled client.
        assert_eq!(registry.clients_claim8("/app/"), 1);
        assert_eq!(
            registry.controller_for8("c1").unwrap().scope,
            "https://example.com/app/"
        );
        // New navigations are controlled directly.
        assert!(registry
            .navigate_client8("c2", "https://example.com/app/other")
            .is_some());
        // An out-of-scope client is not claimed.
        registry.navigate_client8("c3", "https://example.com/blog/post");
        assert_eq!(registry.clients_claim8("/app/"), 0);
        // Unregister uncontrols its clients.
        assert!(registry.unregister8("https://example.com/app/"));
        assert!(registry.controller_for8("c1").is_none());
        assert!(registry.controller_for8("c2").is_none());
        assert!(registry
            .match_scope8("https://example.com/app/page")
            .is_none());
        assert!(!registry.unregister8("/app/"));
    }

    // ----- cache storage -----

    fn cache_req(url: &str) -> CacheRequest8 {
        CacheRequest8::get(url)
    }

    #[test]
    fn cache_put_refusals() {
        let mut cache = Cache8::new("v1");
        // Non-GET request.
        assert!(cache
            .put8(
                CacheRequest8::new("POST", "https://example.com/a"),
                CacheResponse8::text(200, "x"),
            )
            .is_err());
        // 206 response.
        assert!(cache
            .put8(cache_req("https://example.com/a"), CacheResponse8::text(206, "x"))
            .is_err());
        // Vary: * response.
        assert!(cache
            .put8(
                cache_req("https://example.com/a"),
                CacheResponse8::text(200, "x").with_header("Vary", "*"),
            )
            .is_err());
        // Non-http(s) URL.
        assert!(cache
            .put8(cache_req("ftp://example.com/a"), CacheResponse8::text(200, "x"))
            .is_err());
        assert!(cache.is_empty8());
        // A plain GET/200 stores.
        cache
            .put8(cache_req("https://example.com/a"), CacheResponse8::text(200, "x"))
            .unwrap();
        assert_eq!(cache.len8(), 1);
    }

    #[test]
    fn cache_match_replace_and_delete() {
        let mut cache = Cache8::new("v1");
        let options = MatchOptions8::new();
        cache
            .put8(cache_req("https://example.com/a"), CacheResponse8::text(200, "one"))
            .unwrap();
        let hit = cache.match8(&cache_req("https://example.com/a"), &options).unwrap();
        assert_eq!(hit.body_string8(), "one");
        assert!(cache
            .match8(&cache_req("https://example.com/missing"), &options)
            .is_none());
        // Putting the same key replaces the entry.
        cache
            .put8(cache_req("https://example.com/a"), CacheResponse8::text(200, "two"))
            .unwrap();
        assert_eq!(cache.len8(), 1);
        assert_eq!(
            cache
                .match8(&cache_req("https://example.com/a"), &options)
                .unwrap()
                .body_string8(),
            "two"
        );
        assert_eq!(cache.keys8().len(), 1);
        assert!(cache.delete8(&cache_req("https://example.com/a"), &options));
        assert!(!cache.delete8(&cache_req("https://example.com/a"), &options));
        assert!(cache.is_empty8());
    }

    #[test]
    fn cache_vary_matching() {
        let mut cache = Cache8::new("v1");
        let options = MatchOptions8::new();
        let english = CacheRequest8::get("https://example.com/page")
            .with_header("Accept-Language", "en");
        cache
            .put8(
                english.clone(),
                CacheResponse8::text(200, "hello").with_header("Vary", "Accept-Language"),
            )
            .unwrap();
        // Same Vary value hits, different misses, a
        // missing header misses.
        assert!(cache.match8(&english, &options).is_some());
        let french = CacheRequest8::get("https://example.com/page")
            .with_header("accept-language", "fr");
        assert!(cache.match8(&french, &options).is_none());
        assert!(cache
            .match8(&cache_req("https://example.com/page"), &options)
            .is_none());
        // ignore_vary skips the comparison.
        let ignoring = MatchOptions8 {
            ignore_vary: true,
            ..Default::default()
        };
        assert!(cache.match8(&french, &ignoring).is_some());
        // A second Vary variant coexists with the first.
        cache
            .put8(
                french.clone(),
                CacheResponse8::text(200, "bonjour").with_header("Vary", "Accept-Language"),
            )
            .unwrap();
        assert_eq!(cache.len8(), 2);
        assert_eq!(
            cache.match8(&english, &options).unwrap().body_string8(),
            "hello"
        );
        assert_eq!(
            cache.match8(&french, &options).unwrap().body_string8(),
            "bonjour"
        );
        // Missing equals missing: a stored request
        // without the Vary header matches a query
        // without it, but not one carrying it.
        let mut cache = Cache8::new("v2");
        cache
            .put8(
                cache_req("https://example.com/x"),
                CacheResponse8::text(200, "plain").with_header("Vary", "X-Mode"),
            )
            .unwrap();
        assert!(cache.match8(&cache_req("https://example.com/x"), &options).is_some());
        let with_mode = CacheRequest8::get("https://example.com/x").with_header("X-Mode", "a");
        assert!(cache.match8(&with_mode, &options).is_none());
        // Repeated header values join with ", " and
        // Vary names dedupe case-insensitively.
        let mut cache = Cache8::new("v3");
        let multi = CacheRequest8::get("https://example.com/m")
            .with_header("Accept", "text/html")
            .with_header("Accept", " application/json ");
        cache
            .put8(
                multi,
                CacheResponse8::text(200, "m").with_header("Vary", "accept, Accept"),
            )
            .unwrap();
        let joined = CacheRequest8::get("https://example.com/m")
            .with_header("Accept", "text/html, application/json");
        assert!(cache.match8(&joined, &options).is_some());
    }

    #[test]
    fn cache_ignore_options_and_head() {
        let mut cache = Cache8::new("v1");
        cache
            .put8(
                cache_req("https://example.com/a?x=1"),
                CacheResponse8::text(200, "q"),
            )
            .unwrap();
        let strict = MatchOptions8::new();
        // Query differs: miss strictly, hit ignoring
        // the search part. Fragments never matter.
        assert!(cache
            .match8(&cache_req("https://example.com/a?x=2"), &strict)
            .is_none());
        let ignore_search = MatchOptions8 {
            ignore_search: true,
            ..Default::default()
        };
        assert!(cache
            .match8(&cache_req("https://example.com/a?x=2"), &ignore_search)
            .is_some());
        assert!(cache
            .match8(&cache_req("https://example.com/a?x=1#section"), &strict)
            .is_some());
        // HEAD matches a stored GET; POST does not
        // unless the method is ignored.
        assert!(cache
            .match8(
                &CacheRequest8::new("HEAD", "https://example.com/a?x=1"),
                &strict,
            )
            .is_some());
        assert!(cache
            .match8(
                &CacheRequest8::new("POST", "https://example.com/a?x=1"),
                &strict,
            )
            .is_none());
        let ignore_method = MatchOptions8 {
            ignore_method: true,
            ..Default::default()
        };
        assert!(cache
            .match8(
                &CacheRequest8::new("POST", "https://example.com/a?x=1"),
                &ignore_method,
            )
            .is_some());
    }

    #[test]
    fn cache_storage_order_and_delete() {
        let mut storage = CacheStorage8::new();
        let options = MatchOptions8::new();
        storage
            .open8("v1")
            .put8(cache_req("https://example.com/a"), CacheResponse8::text(200, "first"))
            .unwrap();
        storage
            .open8("v2")
            .put8(cache_req("https://example.com/a"), CacheResponse8::text(200, "second"))
            .unwrap();
        assert_eq!(storage.keys8(), vec!["v1".to_string(), "v2".to_string()]);
        assert!(storage.has8("v1"));
        // Creation order: v1 answers first.
        assert_eq!(
            storage
                .match8(&cache_req("https://example.com/a"), &options)
                .unwrap()
                .body_string8(),
            "first"
        );
        // Reopening returns the same cache.
        assert_eq!(storage.open8("v1").len8(), 1);
        assert!(storage.delete8("v1"));
        assert!(!storage.has8("v1"));
        assert_eq!(
            storage
                .match8(&cache_req("https://example.com/a"), &options)
                .unwrap()
                .body_string8(),
            "second"
        );
        assert!(!storage.delete8("v1"));
    }

    // ----- push -----

    fn server_key8(seed: u8) -> Vec<u8> {
        let mut key = vec![0x04];
        key.extend(std::iter::repeat(seed).take(64));
        key
    }

    #[test]
    fn push_permission_and_key_validation() {
        let mut manager = PushManager8::new();
        // Permission not granted yet.
        assert!(manager.subscribe8(&server_key8(1), true, 1000).is_err());
        manager.set_permission8(PushPermission8::Denied);
        assert!(manager.subscribe8(&server_key8(1), true, 1000).is_err());
        manager.set_permission8(PushPermission8::Granted);
        // Silent push is not offered.
        assert!(manager.subscribe8(&server_key8(1), false, 1000).is_err());
        // Key must be 65 bytes with the 0x04 prefix.
        assert!(manager.subscribe8(&server_key8(1)[..64], true, 1000).is_err());
        let mut compressed = server_key8(1);
        compressed[0] = 0x02;
        assert!(manager.subscribe8(&compressed, true, 1000).is_err());
        let subscription = manager.subscribe8(&server_key8(1), true, 1000).unwrap();
        assert_eq!(subscription.endpoint, "https://push.example/sub/1");
        assert_eq!(subscription.application_server_key, server_key8(1));
        assert_eq!(subscription.expiration_time, None);
        // Same key again returns the same subscription;
        // a different key is refused.
        let again = manager.subscribe8(&server_key8(1), true, 2000).unwrap();
        assert_eq!(again.endpoint, subscription.endpoint);
        assert!(manager.subscribe8(&server_key8(2), true, 2000).is_err());
    }

    #[test]
    fn push_delivery_ack_and_stats() {
        let mut manager = PushManager8::new();
        manager.set_permission8(PushPermission8::Granted);
        // No subscription: delivery refused.
        assert!(manager.deliver8(b"hi", 1000).is_err());
        manager.subscribe8(&server_key8(1), true, 1000).unwrap();
        assert!(manager.deliver8(b"", 1000).is_err());
        let first = manager.deliver8(b"hello", 1100).unwrap();
        assert_eq!(first.id, 1);
        assert_eq!(first.endpoint, "https://push.example/sub/1");
        let second = manager.deliver8(b"again", 1200).unwrap();
        assert_eq!(second.id, 2);
        assert!(manager.ack8(first.id));
        assert!(!manager.ack8(first.id));
        assert!(!manager.ack8(999));
        let stats = manager.stats8();
        assert_eq!(stats.delivered, 2);
        assert_eq!(stats.acked, 1);
        assert_eq!(stats.pending, 1);
        // After unsubscribe, deliveries stop.
        assert!(manager.unsubscribe8());
        assert!(manager.deliver8(b"late", 1300).is_err());
        assert!(!manager.unsubscribe8());
    }

    #[test]
    fn push_rotation_and_expiry() {
        let mut manager = PushManager8::new();
        manager.set_permission8(PushPermission8::Granted);
        // Rotation needs a subscription and a valid key.
        assert!(manager.rotate_key8(&server_key8(2), 1000).is_err());
        let subscription = manager.subscribe8(&server_key8(1), true, 1000).unwrap();
        assert!(manager.rotate_key8(&[0x04; 10], 1100).is_err());
        let rotated = manager.rotate_key8(&server_key8(2), 1100).unwrap();
        assert_eq!(rotated.endpoint, "https://push.example/sub/2");
        assert_eq!(rotated.application_server_key, server_key8(2));
        assert!(!manager.is_endpoint_valid8(&subscription.endpoint));
        assert!(manager.is_endpoint_valid8(&rotated.endpoint));
        assert_eq!(manager.stats8().rotations, 1);
        // Deliveries go to the new endpoint.
        let delivery = manager.deliver8(b"ping", 1200).unwrap();
        assert_eq!(delivery.endpoint, "https://push.example/sub/2");
        // Expiry cuts off delivery at the deadline.
        assert!(manager.set_expiration8(Some(2000)));
        assert!(!manager.is_expired8(1999));
        assert!(manager.is_expired8(2000));
        assert!(manager.deliver8(b"late", 2000).is_err());
        assert!(manager.deliver8(b"ontime", 1999).is_ok());
    }

    // ----- credential mediation -----

    fn password_cred(id: &str, origin: &str) -> Credential8 {
        Credential8::Password {
            id: id.to_string(),
            password: "secret".to_string(),
            origin: origin.to_string(),
        }
    }

    fn password_request(origin: &str, mediation: Mediation8) -> CredentialRequest8 {
        let mut request = CredentialRequest8::new(origin, mediation);
        request.password = true;
        request
    }

    #[test]
    fn credential_silent_single_and_multiple() {
        let mut mediator = CredentialMediator8::new();
        mediator
            .store8(password_cred("alice", "https://example.com"))
            .unwrap();
        // One candidate: silent mediation selects it.
        let outcome = mediator.get8(&password_request("https://example.com", Mediation8::Silent));
        assert!(matches!(outcome, CredentialOutcome8::Selected(_)));
        // Two candidates: silent mediation yields
        // nothing rather than asking.
        mediator
            .store8(password_cred("bob", "https://example.com"))
            .unwrap();
        let outcome = mediator.get8(&password_request("https://example.com", Mediation8::Silent));
        assert_eq!(outcome, CredentialOutcome8::None);
    }

    #[test]
    fn credential_optional_and_required() {
        let mut mediator = CredentialMediator8::new();
        mediator
            .store8(password_cred("alice", "https://example.com"))
            .unwrap();
        mediator
            .store8(password_cred("bob", "https://example.com"))
            .unwrap();
        // Optional with two candidates needs mediation.
        let outcome =
            mediator.get8(&password_request("https://example.com", Mediation8::Optional));
        match outcome {
            CredentialOutcome8::NeedsMediation(candidates) => assert_eq!(candidates.len(), 2),
            other => panic!("expected NeedsMediation, got {other:?}"),
        }
        // The user's pick resolves it.
        let mut request = password_request("https://example.com", Mediation8::Optional);
        request.user_selected_id = Some("bob".to_string());
        match mediator.get8(&request) {
            CredentialOutcome8::Selected(credential) => assert_eq!(credential.id8(), "bob"),
            other => panic!("expected Selected, got {other:?}"),
        }
        // Required needs the pick even with one
        // candidate.
        let mut mediator = CredentialMediator8::new();
        mediator
            .store8(password_cred("alice", "https://example.com"))
            .unwrap();
        let outcome =
            mediator.get8(&password_request("https://example.com", Mediation8::Required));
        assert!(matches!(outcome, CredentialOutcome8::NeedsMediation(_)));
        let mut request = password_request("https://example.com", Mediation8::Required);
        request.user_selected_id = Some("alice".to_string());
        assert!(matches!(
            mediator.get8(&request),
            CredentialOutcome8::Selected(_)
        ));
        // Optional with one candidate selects it, and
        // with zero candidates yields None.
        let outcome =
            mediator.get8(&password_request("https://example.com", Mediation8::Optional));
        assert!(matches!(outcome, CredentialOutcome8::Selected(_)));
        let outcome =
            mediator.get8(&password_request("https://empty.example", Mediation8::Optional));
        assert_eq!(outcome, CredentialOutcome8::None);
    }

    #[test]
    fn credential_cross_origin_and_insecure_refused() {
        let mut mediator = CredentialMediator8::new();
        mediator
            .store8(password_cred("alice", "https://example.com"))
            .unwrap();
        // Passwords never cross origins: another host,
        // a subdomain, another scheme, or another port
        // all miss.
        for origin in [
            "https://evil.example",
            "https://sub.example.com",
            "https://example.com:8443",
        ] {
            let outcome = mediator.get8(&password_request(origin, Mediation8::Optional));
            assert_eq!(outcome, CredentialOutcome8::None, "origin {origin}");
        }
        // The default port is the same origin.
        let outcome = mediator.get8(&password_request(
            "https://example.com:443",
            Mediation8::Silent,
        ));
        assert!(matches!(outcome, CredentialOutcome8::Selected(_)));
        // Insecure origins are refused outright, at
        // request time and at store time.
        let outcome = mediator.get8(&password_request("http://example.com", Mediation8::Silent));
        assert!(matches!(outcome, CredentialOutcome8::Refused(_)));
        assert!(mediator
            .store8(password_cred("mallory", "http://example.com"))
            .is_err());
        // Empty password ids are refused; localhost
        // over http is a secure origin.
        assert!(mediator.store8(password_cred("", "https://example.com")).is_err());
        mediator
            .store8(password_cred("dev", "http://localhost:3000"))
            .unwrap();
        let outcome = mediator.get8(&password_request(
            "http://localhost:3000",
            Mediation8::Silent,
        ));
        assert!(matches!(outcome, CredentialOutcome8::Selected(_)));
    }

    #[test]
    fn credential_public_key_rp_suffix() {
        let mut mediator = CredentialMediator8::new();
        mediator
            .store8(Credential8::PublicKey {
                id: "key1".to_string(),
                origin: "https://login.example.com".to_string(),
                rp_id: "example.com".to_string(),
            })
            .unwrap();
        let mut request = CredentialRequest8::new("https://app.example.com", Mediation8::Silent);
        request.public_key_rp_id = Some("example.com".to_string());
        // The rp id is a registrable-domain suffix of
        // the request host, and the credential's
        // origin sits under the same rp.
        assert!(matches!(
            mediator.get8(&request),
            CredentialOutcome8::Selected(_)
        ));
        // A bare public suffix is not a valid rp id.
        request.public_key_rp_id = Some("com".to_string());
        assert_eq!(mediator.get8(&request), CredentialOutcome8::None);
        // An unrelated rp id matches nothing.
        request.public_key_rp_id = Some("other.example".to_string());
        assert_eq!(mediator.get8(&request), CredentialOutcome8::None);
        // The credential's rp id must equal the
        // requested one.
        request.public_key_rp_id = Some("app.example.com".to_string());
        assert_eq!(mediator.get8(&request), CredentialOutcome8::None);
        // Two-label public suffixes: example.co.uk is
        // registrable, co.uk is not.
        mediator
            .store8(Credential8::PublicKey {
                id: "key2".to_string(),
                origin: "https://www.example.co.uk".to_string(),
                rp_id: "example.co.uk".to_string(),
            })
            .unwrap();
        let mut request =
            CredentialRequest8::new("https://shop.example.co.uk", Mediation8::Silent);
        request.public_key_rp_id = Some("example.co.uk".to_string());
        assert!(matches!(
            mediator.get8(&request),
            CredentialOutcome8::Selected(_)
        ));
        request.public_key_rp_id = Some("co.uk".to_string());
        assert_eq!(mediator.get8(&request), CredentialOutcome8::None);
    }

    #[test]
    fn credential_federated_provider_filter() {
        let mut mediator = CredentialMediator8::new();
        mediator
            .store8(Credential8::Federated {
                id: "alice".to_string(),
                provider: "https://accounts.example.com".to_string(),
                origin: "https://example.com".to_string(),
            })
            .unwrap();
        mediator
            .store8(password_cred("alice-pw", "https://example.com"))
            .unwrap();
        // Only the listed provider is a candidate; the
        // password credential is excluded because the
        // request does not ask for passwords.
        let mut request = CredentialRequest8::new("https://example.com", Mediation8::Silent);
        request.federated_providers = vec!["https://accounts.example.com".to_string()];
        match mediator.get8(&request) {
            CredentialOutcome8::Selected(credential) => {
                assert!(matches!(credential, Credential8::Federated { .. }));
            }
            other => panic!("expected Selected, got {other:?}"),
        }
        // An unlisted provider yields nothing.
        request.federated_providers = vec!["https://other-idp.example".to_string()];
        assert_eq!(mediator.get8(&request), CredentialOutcome8::None);
        // Storing the same password id again replaces
        // it rather than duplicating.
        mediator
            .store8(password_cred("alice-pw", "https://example.com"))
            .unwrap();
        assert_eq!(mediator.len8(), 2);
    }
}
