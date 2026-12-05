//! WebKit round 15 (Milestone 120):
//! `ServiceWorkerRegistry15`, service worker
//! lifecycle (registration by scope, install
//! and activation states, waiting workers and
//! `skipWaiting`, client claiming, scope
//! matching by longest prefix, updates and
//! unregistration); `CacheStorage15`, Cache
//! Storage (named caches, put/match/delete with
//! `ignoreSearch`, `ignoreMethod`, and
//! `ignoreVary` semantics, atomic `addAll`,
//! cross-cache match order, quota eviction);
//! `PushManager15`, web push (permission
//! gating, subscription with application-server
//! key validation, unsubscribe, push delivery
//! with a silent-push budget); and
//! `PaymentRequest15`, Payment Request (method
//! and total validation, `canMakePayment`,
//! show/abort/complete state machine, shipping
//! option selection updating the total).

use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------
// Service worker lifecycle
// ---------------------------------------------------------------------

/// Service worker states (the observable subset
/// of the spec lifecycle).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerState15 {
    Installing,
    Waiting,
    Activating,
    Active,
    Redundant,
}

/// Why a lifecycle step was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerError15 {
    UnknownRegistration { id: u64 },
    /// Only an active worker may claim clients.
    NotActive { id: u64 },
    /// The scope must be a path prefix of the
    /// script's directory (modelled as: scope
    /// ends with `/`).
    InvalidScope { scope: String },
    /// The worker is not in a state that allows
    /// the transition.
    InvalidTransition { id: u64, state: WorkerState15 },
}

/// One registration: a scope plus its workers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registration15 {
    pub id: u64,
    pub scope: String,
    pub script_url: String,
    pub state: WorkerState15,
    pub version: u64,
    pub controlled_clients: HashSet<String>,
}

/// The registry of service worker registrations,
/// keyed by scope. A scope has at most one
/// active worker and one waiting worker; a new
/// version installs alongside, waits while the
/// old worker still controls clients, and
/// activates when the last client goes away or
/// `skipWaiting` is called.
#[derive(Debug, Clone, Default)]
pub struct ServiceWorkerRegistry15 {
    registrations: HashMap<u64, Registration15>,
    next_id: u64,
    pub activations: u64,
}

impl ServiceWorkerRegistry15 {
    pub fn new() -> Self {
        Self::default()
    }

    fn scope_active(&self, scope: &str) -> Option<u64> {
        self.registrations
            .values()
            .find(|r| r.scope == scope && r.state == WorkerState15::Active)
            .map(|r| r.id)
    }

    /// Register a script for a scope. The worker
    /// starts Installing.
    pub fn register(
        &mut self,
        scope: &str,
        script_url: &str,
    ) -> Result<u64, WorkerError15> {
        if !scope.ends_with('/') {
            return Err(WorkerError15::InvalidScope {
                scope: scope.to_string(),
            });
        }
        self.next_id += 1;
        let id = self.next_id;
        let version = self
            .registrations
            .values()
            .filter(|r| r.scope == scope)
            .map(|r| r.version)
            .max()
            .unwrap_or(0)
            + 1;
        self.registrations.insert(
            id,
            Registration15 {
                id,
                scope: scope.to_string(),
                script_url: script_url.to_string(),
                state: WorkerState15::Installing,
                version,
                controlled_clients: HashSet::new(),
            },
        );
        Ok(id)
    }

    /// The install event settled. Success moves
    /// the worker to Active when the scope has no
    /// active worker, otherwise to Waiting.
    /// Failure makes it Redundant.
    pub fn finish_install(&mut self, id: u64, success: bool) -> Result<WorkerState15, WorkerError15> {
        let scope = {
            let reg = self
                .registrations
                .get(&id)
                .ok_or(WorkerError15::UnknownRegistration { id })?;
            if reg.state != WorkerState15::Installing {
                return Err(WorkerError15::InvalidTransition {
                    id,
                    state: reg.state,
                });
            }
            reg.scope.clone()
        };
        if !success {
            self.registrations.get_mut(&id).unwrap().state = WorkerState15::Redundant;
            return Ok(WorkerState15::Redundant);
        }
        if self.scope_active(&scope).is_none() {
            self.activate(id)?;
            Ok(WorkerState15::Active)
        } else {
            self.registrations.get_mut(&id).unwrap().state = WorkerState15::Waiting;
            Ok(WorkerState15::Waiting)
        }
    }

    fn activate(&mut self, id: u64) -> Result<(), WorkerError15> {
        let scope = self
            .registrations
            .get(&id)
            .ok_or(WorkerError15::UnknownRegistration { id })?
            .scope
            .clone();
        // The previous active worker for the scope
        // becomes redundant; its clients transfer
        // only through claim or navigation, so the
        // new worker starts with none.
        for reg in self.registrations.values_mut() {
            if reg.scope == scope && reg.state == WorkerState15::Active && reg.id != id {
                reg.state = WorkerState15::Redundant;
                reg.controlled_clients.clear();
            }
        }
        let reg = self.registrations.get_mut(&id).unwrap();
        reg.state = WorkerState15::Active;
        self.activations += 1;
        Ok(())
    }

    /// `skipWaiting()`: a waiting worker activates
    /// immediately, displacing the active one.
    pub fn skip_waiting(&mut self, id: u64) -> Result<(), WorkerError15> {
        let reg = self
            .registrations
            .get(&id)
            .ok_or(WorkerError15::UnknownRegistration { id })?;
        if reg.state != WorkerState15::Waiting {
            return Err(WorkerError15::InvalidTransition {
                id,
                state: reg.state,
            });
        }
        self.activate(id)
    }

    /// A client navigated under a scope: the
    /// scope's active worker controls it. Returns
    /// the controlling registration, if any.
    pub fn navigate(&mut self, client: &str, url: &str) -> Option<u64> {
        let id = self.match_scope(url)?;
        self.registrations
            .get_mut(&id)?
            .controlled_clients
            .insert(client.to_string());
        Some(id)
    }

    /// A client closed. When the active worker of
    /// a scope loses its last client, a waiting
    /// worker for that scope activates.
    pub fn close_client(&mut self, client: &str) -> Option<u64> {
        let mut scopes_to_activate: Vec<String> = Vec::new();
        for reg in self.registrations.values_mut() {
            if reg.controlled_clients.remove(client)
                && reg.state == WorkerState15::Active
                && reg.controlled_clients.is_empty()
            {
                scopes_to_activate.push(reg.scope.clone());
            }
        }
        let mut activated = None;
        for scope in scopes_to_activate {
            if let Some(waiting) = self
                .registrations
                .values()
                .find(|r| r.scope == scope && r.state == WorkerState15::Waiting)
                .map(|r| r.id)
            {
                let _ = self.activate(waiting);
                activated = Some(waiting);
            }
        }
        activated
    }

    /// `clients.claim()`: only the active worker
    /// may claim the given clients.
    pub fn claim_clients(
        &mut self,
        id: u64,
        clients: &[&str],
    ) -> Result<usize, WorkerError15> {
        let reg = self
            .registrations
            .get_mut(&id)
            .ok_or(WorkerError15::UnknownRegistration { id })?;
        if reg.state != WorkerState15::Active {
            return Err(WorkerError15::NotActive { id });
        }
        let mut claimed = 0;
        for client in clients {
            if reg.controlled_clients.insert(client.to_string()) {
                claimed += 1;
            }
        }
        Ok(claimed)
    }

    /// The registration controlling a URL: the
    /// longest scope that prefixes it, among
    /// scopes with an active worker.
    pub fn match_scope(&self, url: &str) -> Option<u64> {
        self.registrations
            .values()
            .filter(|r| r.state == WorkerState15::Active && url.starts_with(&r.scope))
            .max_by_key(|r| r.scope.len())
            .map(|r| r.id)
    }

    /// Check for an update: a changed script URL
    /// (byte-different in the real API) registers
    /// a new installing worker; an unchanged one
    /// is a no-op returning the current worker.
    pub fn update(&mut self, scope: &str, script_url: &str) -> Result<u64, WorkerError15> {
        if let Some(existing) = self
            .registrations
            .values()
            .find(|r| {
                r.scope == scope
                    && r.script_url == script_url
                    && r.state != WorkerState15::Redundant
            })
            .map(|r| r.id)
        {
            return Ok(existing);
        }
        self.register(scope, script_url)
    }

    /// Unregister a scope: its workers become
    /// redundant and stop matching.
    pub fn unregister(&mut self, scope: &str) -> bool {
        let mut found = false;
        for reg in self.registrations.values_mut() {
            if reg.scope == scope && reg.state != WorkerState15::Redundant {
                reg.state = WorkerState15::Redundant;
                reg.controlled_clients.clear();
                found = true;
            }
        }
        found
    }

    pub fn get(&self, id: u64) -> Option<&Registration15> {
        self.registrations.get(&id)
    }

    pub fn active_count(&self) -> usize {
        self.registrations
            .values()
            .filter(|r| r.state == WorkerState15::Active)
            .count()
    }
}

// ---------------------------------------------------------------------
// Cache Storage
// ---------------------------------------------------------------------

/// A request as Cache Storage sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheRequest15 {
    pub url: String,
    pub method: String,
    pub headers: HashMap<String, String>,
}

impl CacheRequest15 {
    pub fn get(url: &str) -> Self {
        Self {
            url: url.to_string(),
            method: "GET".to_string(),
            headers: HashMap::new(),
        }
    }
}

/// A stored response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheResponse15 {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

/// `caches.match` options.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MatchOptions15 {
    pub ignore_search: bool,
    pub ignore_method: bool,
    pub ignore_vary: bool,
}

/// Why a cache operation was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheError15 {
    /// Only GET requests may be stored.
    MethodNotCacheable { method: String },
    /// 206 partial content may not be stored.
    PartialContent,
    UnknownCache { name: String },
}

fn strip_search15(url: &str) -> &str {
    url.split('?').next().unwrap_or(url)
}

#[derive(Debug, Clone)]
struct CacheEntry15 {
    request: CacheRequest15,
    response: CacheResponse15,
    stored_seq: u64,
}

/// One named cache.
#[derive(Debug, Clone)]
pub struct Cache15 {
    entries: Vec<CacheEntry15>,
    next_seq: u64,
}

impl Cache15 {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            next_seq: 0,
        }
    }

    fn entry_matches(
        entry: &CacheEntry15,
        request: &CacheRequest15,
        options: MatchOptions15,
    ) -> bool {
        let stored_url = if options.ignore_search {
            strip_search15(&entry.request.url)
        } else {
            &entry.request.url
        };
        let query_url = if options.ignore_search {
            strip_search15(&request.url)
        } else {
            &request.url
        };
        if stored_url != query_url {
            return false;
        }
        if !options.ignore_method && entry.request.method != request.method {
            return false;
        }
        if !options.ignore_vary {
            if let Some(vary) = entry.response.headers.get("vary") {
                for field in vary.split(',') {
                    let field = field.trim().to_ascii_lowercase();
                    if field == "*" {
                        return false;
                    }
                    let stored = entry.request.headers.get(&field);
                    let current = request.headers.get(&field);
                    if stored != current {
                        return false;
                    }
                }
            }
        }
        true
    }

    pub fn put(
        &mut self,
        request: CacheRequest15,
        response: CacheResponse15,
    ) -> Result<(), CacheError15> {
        if request.method != "GET" {
            return Err(CacheError15::MethodNotCacheable {
                method: request.method,
            });
        }
        if response.status == 206 {
            return Err(CacheError15::PartialContent);
        }
        // Re-putting the same URL replaces the
        // earlier entry (Vary variants are kept
        // apart by their stored request headers;
        // an exact header match replaces).
        self.entries.retain(|e| {
            !(e.request.url == request.url && e.request.headers == request.headers)
        });
        self.next_seq += 1;
        let seq = self.next_seq;
        self.entries.push(CacheEntry15 {
            request,
            response,
            stored_seq: seq,
        });
        Ok(())
    }

    pub fn match_request(
        &self,
        request: &CacheRequest15,
        options: MatchOptions15,
    ) -> Option<CacheResponse15> {
        self.entries
            .iter()
            .find(|e| Self::entry_matches(e, request, options))
            .map(|e| e.response.clone())
    }

    pub fn delete(&mut self, request: &CacheRequest15, options: MatchOptions15) -> bool {
        let before = self.entries.len();
        self.entries
            .retain(|e| !Self::entry_matches(e, request, options));
        self.entries.len() != before
    }

    pub fn keys(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.request.url.clone()).collect()
    }

    pub fn bytes(&self) -> u64 {
        self.entries.iter().map(|e| e.response.body.len() as u64).sum()
    }

    fn evict_oldest(&mut self) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        let oldest = self
            .entries
            .iter()
            .enumerate()
            .min_by_key(|(_, e)| e.stored_seq)
            .map(|(i, _)| i)
            .unwrap();
        self.entries.remove(oldest);
        true
    }
}

/// The origin's cache storage: named caches in
/// creation order, with a byte quota that evicts
/// oldest entries across caches when exceeded.
#[derive(Debug, Clone)]
pub struct CacheStorage15 {
    caches: Vec<(String, Cache15)>,
    quota_bytes: u64,
    /// Global store sequence: entry ages compare
    /// across caches, so every cache stamps from
    /// this one counter.
    seq_counter: u64,
    pub evictions: u64,
}

impl CacheStorage15 {
    pub fn new(quota_bytes: u64) -> Self {
        Self {
            caches: Vec::new(),
            quota_bytes,
            seq_counter: 0,
            evictions: 0,
        }
    }

    pub fn open(&mut self, name: &str) -> &mut Cache15 {
        if let Some(pos) = self.caches.iter().position(|(n, _)| n == name) {
            return &mut self.caches[pos].1;
        }
        self.caches.push((name.to_string(), Cache15::new()));
        &mut self.caches.last_mut().unwrap().1
    }

    pub fn has(&self, name: &str) -> bool {
        self.caches.iter().any(|(n, _)| n == name)
    }

    pub fn delete_cache(&mut self, name: &str) -> bool {
        let before = self.caches.len();
        self.caches.retain(|(n, _)| n != name);
        self.caches.len() != before
    }

    pub fn cache_names(&self) -> Vec<String> {
        self.caches.iter().map(|(n, _)| n.clone()).collect()
    }

    pub fn total_bytes(&self) -> u64 {
        self.caches.iter().map(|(_, c)| c.bytes()).sum()
    }

    /// `cache.addAll`: every fetch must succeed
    /// and be storable, or nothing is stored.
    pub fn add_all(
        &mut self,
        name: &str,
        items: Vec<(CacheRequest15, CacheResponse15)>,
    ) -> Result<usize, CacheError15> {
        // Validate everything before storing.
        for (request, response) in &items {
            if request.method != "GET" {
                return Err(CacheError15::MethodNotCacheable {
                    method: request.method.clone(),
                });
            }
            if response.status == 206 {
                return Err(CacheError15::PartialContent);
            }
        }
        let count = items.len();
        for (request, response) in items {
            let seq = self.seq_counter;
            let cache = self.open(name);
            cache.next_seq = seq;
            cache.put(request, response)?;
            self.seq_counter = seq + 1;
        }
        self.enforce_quota();
        Ok(count)
    }

    pub fn put(
        &mut self,
        name: &str,
        request: CacheRequest15,
        response: CacheResponse15,
    ) -> Result<(), CacheError15> {
        let seq = self.seq_counter;
        let cache = self.open(name);
        cache.next_seq = seq;
        cache.put(request, response)?;
        self.seq_counter = seq + 1;
        self.enforce_quota();
        Ok(())
    }

    fn enforce_quota(&mut self) {
        while self.total_bytes() > self.quota_bytes {
            // Evict the globally oldest entry.
            let mut oldest: Option<(usize, u64)> = None;
            for (ci, (_, cache)) in self.caches.iter().enumerate() {
                for entry in &cache.entries {
                    if oldest.map(|(_, seq)| entry.stored_seq < seq).unwrap_or(true) {
                        oldest = Some((ci, entry.stored_seq));
                    }
                }
            }
            match oldest {
                Some((ci, _)) => {
                    if self.caches[ci].1.evict_oldest() {
                        self.evictions += 1;
                    } else {
                        break;
                    }
                }
                None => break,
            }
        }
    }

    /// `caches.match`: search caches in creation
    /// order; the first hit wins.
    pub fn match_request(
        &self,
        request: &CacheRequest15,
        options: MatchOptions15,
    ) -> Option<CacheResponse15> {
        for (_, cache) in &self.caches {
            if let Some(response) = cache.match_request(request, options) {
                return Some(response);
            }
        }
        None
    }
}

// ---------------------------------------------------------------------
// Web push
// ---------------------------------------------------------------------

/// Notification permission state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushPermission15 {
    Default,
    Granted,
    Denied,
}

/// Why a subscription was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushError15 {
    PermissionDenied,
    /// Subscriptions must be user-visible.
    UserVisibleOnlyRequired,
    /// The application server key is not a
    /// 65-byte uncompressed P-256 point.
    InvalidApplicationServerKey,
    AlreadySubscribedWithDifferentKey,
    NoSubscription,
    SubscriptionExpired,
}

/// A push subscription.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushSubscription15 {
    pub endpoint: String,
    pub application_server_key: Vec<u8>,
    pub expires_at_ms: Option<u64>,
    pub silent_pushes: u32,
    pub delivered: u64,
}

/// The push manager for one origin. Silent
/// pushes (delivered without showing a
/// notification) spend a small budget; when it
/// runs out the subscription is revoked, as
/// browsers do to enforce user-visible push.
#[derive(Debug, Clone)]
pub struct PushManager15 {
    permission: PushPermission15,
    subscription: Option<PushSubscription15>,
    endpoint_counter: u64,
    pub revoked_for_silence: u64,
}

impl PushManager15 {
    pub fn new(permission: PushPermission15) -> Self {
        Self {
            permission,
            subscription: None,
            endpoint_counter: 0,
            revoked_for_silence: 0,
        }
    }

    pub fn set_permission(&mut self, permission: PushPermission15) {
        self.permission = permission;
    }

    pub fn subscribe(
        &mut self,
        user_visible_only: bool,
        application_server_key: &[u8],
        expires_at_ms: Option<u64>,
    ) -> Result<PushSubscription15, PushError15> {
        if self.permission != PushPermission15::Granted {
            return Err(PushError15::PermissionDenied);
        }
        if !user_visible_only {
            return Err(PushError15::UserVisibleOnlyRequired);
        }
        if application_server_key.len() != 65 || application_server_key[0] != 0x04 {
            return Err(PushError15::InvalidApplicationServerKey);
        }
        if let Some(existing) = &self.subscription {
            if existing.application_server_key == application_server_key {
                return Ok(existing.clone());
            }
            return Err(PushError15::AlreadySubscribedWithDifferentKey);
        }
        self.endpoint_counter += 1;
        let subscription = PushSubscription15 {
            endpoint: format!(
                "https://push.example/subscriptions/{}",
                self.endpoint_counter
            ),
            application_server_key: application_server_key.to_vec(),
            expires_at_ms,
            silent_pushes: 0,
            delivered: 0,
        };
        self.subscription = Some(subscription.clone());
        Ok(subscription)
    }

    pub fn get_subscription(&self) -> Option<&PushSubscription15> {
        self.subscription.as_ref()
    }

    pub fn unsubscribe(&mut self) -> bool {
        self.subscription.take().is_some()
    }

    /// Deliver a push. `showed_notification`
    /// records whether the worker displayed one;
    /// three silent pushes revoke the
    /// subscription.
    pub fn deliver_push(
        &mut self,
        now_ms: u64,
        showed_notification: bool,
    ) -> Result<u64, PushError15> {
        let subscription = self
            .subscription
            .as_mut()
            .ok_or(PushError15::NoSubscription)?;
        if let Some(expires) = subscription.expires_at_ms {
            if now_ms >= expires {
                self.subscription = None;
                return Err(PushError15::SubscriptionExpired);
            }
        }
        subscription.delivered += 1;
        let delivered = subscription.delivered;
        if !showed_notification {
            subscription.silent_pushes += 1;
            if subscription.silent_pushes >= 3 {
                self.subscription = None;
                self.revoked_for_silence += 1;
            }
        }
        Ok(delivered)
    }
}

// ---------------------------------------------------------------------
// Payment Request
// ---------------------------------------------------------------------

/// One accepted payment method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaymentMethod15 {
    pub supported_methods: Vec<String>,
}

/// A money amount in minor units.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Amount15 {
    pub currency: String,
    pub cents: i64,
}

/// A shipping option.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShippingOption15 {
    pub id: String,
    pub label: String,
    pub amount_cents: i64,
}

/// Payment request states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaymentState15 {
    Created,
    Showing,
    Responded,
    Completed,
    Aborted,
}

/// The completion result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaymentResult15 {
    Success,
    Fail,
    Unknown,
}

/// Why a payment step was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaymentError15 {
    NoMethods,
    BadCurrency { currency: String },
    NegativeTotal,
    InvalidTransition { state: PaymentState15 },
    UnknownShippingOption { id: String },
    MethodNotAccepted { method: String },
    CurrencyMismatch,
}

/// A PaymentRequest: validated at construction,
/// shown once, answered with an accepted
/// method, and completed exactly once.
#[derive(Debug, Clone)]
pub struct PaymentRequest15 {
    methods: Vec<PaymentMethod15>,
    total_label: String,
    total: Amount15,
    shipping_options: Vec<ShippingOption15>,
    selected_shipping: Option<String>,
    state: PaymentState15,
    pub result: Option<PaymentResult15>,
}

impl PaymentRequest15 {
    pub fn new(
        methods: Vec<PaymentMethod15>,
        total_label: &str,
        total: Amount15,
        shipping_options: Vec<ShippingOption15>,
    ) -> Result<Self, PaymentError15> {
        if methods.is_empty() || methods.iter().all(|m| m.supported_methods.is_empty()) {
            return Err(PaymentError15::NoMethods);
        }
        if total.currency.len() != 3
            || !total.currency.chars().all(|c| c.is_ascii_uppercase())
        {
            return Err(PaymentError15::BadCurrency {
                currency: total.currency,
            });
        }
        if total.cents < 0 {
            return Err(PaymentError15::NegativeTotal);
        }
        Ok(Self {
            methods,
            total_label: total_label.to_string(),
            total,
            shipping_options,
            selected_shipping: None,
            state: PaymentState15::Created,
            result: None,
        })
    }

    pub fn state(&self) -> PaymentState15 {
        self.state
    }

    fn accepted_methods(&self) -> HashSet<&str> {
        self.methods
            .iter()
            .flat_map(|m| m.supported_methods.iter().map(|s| s.as_str()))
            .collect()
    }

    /// Whether any accepted method is available
    /// in the user's wallet.
    pub fn can_make_payment(&self, available: &[&str]) -> bool {
        let accepted = self.accepted_methods();
        available.iter().any(|m| accepted.contains(m))
    }

    pub fn show(&mut self) -> Result<(), PaymentError15> {
        if self.state != PaymentState15::Created {
            return Err(PaymentError15::InvalidTransition { state: self.state });
        }
        self.state = PaymentState15::Showing;
        Ok(())
    }

    /// `updateWith` while showing: the total may
    /// change, the currency may not.
    pub fn update_total(&mut self, label: &str, total: Amount15) -> Result<(), PaymentError15> {
        if self.state != PaymentState15::Showing {
            return Err(PaymentError15::InvalidTransition { state: self.state });
        }
        if total.currency != self.total.currency {
            return Err(PaymentError15::CurrencyMismatch);
        }
        if total.cents < 0 {
            return Err(PaymentError15::NegativeTotal);
        }
        self.total_label = label.to_string();
        self.total = total;
        Ok(())
    }

    pub fn select_shipping(&mut self, id: &str) -> Result<i64, PaymentError15> {
        if self.state != PaymentState15::Showing {
            return Err(PaymentError15::InvalidTransition { state: self.state });
        }
        if !self.shipping_options.iter().any(|o| o.id == id) {
            return Err(PaymentError15::UnknownShippingOption {
                id: id.to_string(),
            });
        }
        self.selected_shipping = Some(id.to_string());
        Ok(self.effective_total_cents())
    }

    /// Total plus the selected shipping option.
    pub fn effective_total_cents(&self) -> i64 {
        let shipping = self
            .selected_shipping
            .as_ref()
            .and_then(|id| self.shipping_options.iter().find(|o| &o.id == id))
            .map(|o| o.amount_cents)
            .unwrap_or(0);
        self.total.cents + shipping
    }

    pub fn total_label(&self) -> &str {
        &self.total_label
    }

    /// The user picked a payment method.
    pub fn respond(&mut self, method: &str) -> Result<(), PaymentError15> {
        if self.state != PaymentState15::Showing {
            return Err(PaymentError15::InvalidTransition { state: self.state });
        }
        if !self.accepted_methods().contains(method) {
            return Err(PaymentError15::MethodNotAccepted {
                method: method.to_string(),
            });
        }
        self.state = PaymentState15::Responded;
        Ok(())
    }

    /// `response.complete(result)`.
    pub fn complete(&mut self, result: PaymentResult15) -> Result<(), PaymentError15> {
        if self.state != PaymentState15::Responded {
            return Err(PaymentError15::InvalidTransition { state: self.state });
        }
        self.state = PaymentState15::Completed;
        self.result = Some(result);
        Ok(())
    }

    pub fn abort(&mut self) -> Result<(), PaymentError15> {
        if self.state != PaymentState15::Showing {
            return Err(PaymentError15::InvalidTransition { state: self.state });
        }
        self.state = PaymentState15::Aborted;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(status: u16, body: &[u8]) -> CacheResponse15 {
        CacheResponse15 {
            status,
            headers: HashMap::new(),
            body: body.to_vec(),
        }
    }

    #[test]
    fn worker_first_registration_activates() {
        let mut reg = ServiceWorkerRegistry15::new();
        let id = reg.register("https://example.com/app/", "https://example.com/app/sw.js").unwrap();
        assert_eq!(reg.get(id).unwrap().state, WorkerState15::Installing);
        assert_eq!(
            reg.finish_install(id, true).unwrap(),
            WorkerState15::Active
        );
        assert_eq!(reg.active_count(), 1);
        assert!(matches!(
            reg.register("https://example.com/app", "x"),
            Err(WorkerError15::InvalidScope { .. })
        ));
    }

    #[test]
    fn worker_failed_install_is_redundant() {
        let mut reg = ServiceWorkerRegistry15::new();
        let id = reg.register("https://example.com/", "https://example.com/sw.js").unwrap();
        assert_eq!(
            reg.finish_install(id, false).unwrap(),
            WorkerState15::Redundant
        );
        assert_eq!(reg.active_count(), 0);
        assert_eq!(reg.match_scope("https://example.com/"), None);
    }

    #[test]
    fn worker_update_waits_then_skip_waiting_activates() {
        let mut reg = ServiceWorkerRegistry15::new();
        let v1 = reg.register("https://example.com/", "https://example.com/sw-v1.js").unwrap();
        reg.finish_install(v1, true).unwrap();
        let v2 = reg.update("https://example.com/", "https://example.com/sw-v2.js").unwrap();
        assert_ne!(v1, v2);
        assert_eq!(
            reg.finish_install(v2, true).unwrap(),
            WorkerState15::Waiting
        );
        // Unchanged update is a no-op.
        assert_eq!(
            reg.update("https://example.com/", "https://example.com/sw-v2.js").unwrap(),
            v2
        );
        reg.skip_waiting(v2).unwrap();
        assert_eq!(reg.get(v2).unwrap().state, WorkerState15::Active);
        assert_eq!(reg.get(v1).unwrap().state, WorkerState15::Redundant);
    }

    #[test]
    fn worker_waiting_activates_when_last_client_closes() {
        let mut reg = ServiceWorkerRegistry15::new();
        let v1 = reg.register("https://example.com/", "https://example.com/sw-v1.js").unwrap();
        reg.finish_install(v1, true).unwrap();
        assert_eq!(reg.navigate("tab-1", "https://example.com/page"), Some(v1));
        let v2 = reg.update("https://example.com/", "https://example.com/sw-v2.js").unwrap();
        reg.finish_install(v2, true).unwrap();
        assert_eq!(reg.get(v2).unwrap().state, WorkerState15::Waiting);
        assert_eq!(reg.close_client("tab-1"), Some(v2));
        assert_eq!(reg.get(v2).unwrap().state, WorkerState15::Active);
        assert_eq!(reg.get(v1).unwrap().state, WorkerState15::Redundant);
    }

    #[test]
    fn worker_scope_matching_longest_prefix_and_claim() {
        let mut reg = ServiceWorkerRegistry15::new();
        let root = reg.register("https://example.com/", "https://example.com/sw.js").unwrap();
        reg.finish_install(root, true).unwrap();
        let app = reg.register("https://example.com/app/", "https://example.com/app/sw.js").unwrap();
        reg.finish_install(app, true).unwrap();
        assert_eq!(
            reg.match_scope("https://example.com/app/page"),
            Some(app)
        );
        assert_eq!(reg.match_scope("https://example.com/other"), Some(root));
        assert_eq!(reg.claim_clients(app, &["tab-9"]).unwrap(), 1);
        assert_eq!(reg.claim_clients(app, &["tab-9"]).unwrap(), 0);
        let waiting = reg.update("https://example.com/app/", "https://example.com/app/sw2.js").unwrap();
        reg.finish_install(waiting, true).unwrap();
        assert!(matches!(
            reg.claim_clients(waiting, &["tab-2"]),
            Err(WorkerError15::NotActive { .. })
        ));
        assert!(reg.unregister("https://example.com/app/"));
        assert_eq!(reg.match_scope("https://example.com/app/page"), Some(root));
    }

    #[test]
    fn cache_put_match_and_replace() {
        let mut storage = CacheStorage15::new(1_000_000);
        storage
            .put("v1", CacheRequest15::get("https://example.com/a.js"), response(200, b"one"))
            .unwrap();
        let hit = storage
            .match_request(&CacheRequest15::get("https://example.com/a.js"), MatchOptions15::default())
            .unwrap();
        assert_eq!(hit.body, b"one".to_vec());
        storage
            .put("v1", CacheRequest15::get("https://example.com/a.js"), response(200, b"two"))
            .unwrap();
        let hit = storage
            .match_request(&CacheRequest15::get("https://example.com/a.js"), MatchOptions15::default())
            .unwrap();
        assert_eq!(hit.body, b"two".to_vec());
        assert_eq!(storage.open("v1").keys().len(), 1);
    }

    #[test]
    fn cache_match_options() {
        let mut storage = CacheStorage15::new(1_000_000);
        let mut req = CacheRequest15::get("https://example.com/a?lang=en");
        req.headers.insert("accept-language".to_string(), "en".to_string());
        let mut resp = response(200, b"en");
        resp.headers.insert("vary".to_string(), "accept-language".to_string());
        storage.put("v1", req, resp).unwrap();
        // Query differs: miss without ignoreSearch.
        let mut q = CacheRequest15::get("https://example.com/a?lang=fr");
        q.headers.insert("accept-language".to_string(), "en".to_string());
        assert!(storage.match_request(&q, MatchOptions15::default()).is_none());
        let ignore_search = MatchOptions15 {
            ignore_search: true,
            ..Default::default()
        };
        assert!(storage.match_request(&q, ignore_search).is_some());
        // Vary mismatch: miss unless ignoreVary.
        q.headers.insert("accept-language".to_string(), "fr".to_string());
        assert!(storage.match_request(&q, ignore_search).is_none());
        let ignore_both = MatchOptions15 {
            ignore_search: true,
            ignore_vary: true,
            ..Default::default()
        };
        assert!(storage.match_request(&q, ignore_both).is_some());
        // Method mismatch.
        let mut post = CacheRequest15::get("https://example.com/a?lang=en");
        post.method = "POST".to_string();
        post.headers.insert("accept-language".to_string(), "en".to_string());
        assert!(storage.match_request(&post, MatchOptions15::default()).is_none());
        let ignore_method = MatchOptions15 {
            ignore_method: true,
            ..Default::default()
        };
        assert!(storage.match_request(&post, ignore_method).is_some());
    }

    #[test]
    fn cache_put_refusals_and_add_all_atomic() {
        let mut storage = CacheStorage15::new(1_000_000);
        let mut post = CacheRequest15::get("https://example.com/x");
        post.method = "POST".to_string();
        assert!(matches!(
            storage.put("v1", post, response(200, b"x")),
            Err(CacheError15::MethodNotCacheable { .. })
        ));
        assert!(matches!(
            storage.put("v1", CacheRequest15::get("https://example.com/x"), response(206, b"x")),
            Err(CacheError15::PartialContent)
        ));
        let items = vec![
            (CacheRequest15::get("https://example.com/ok"), response(200, b"ok")),
            (CacheRequest15::get("https://example.com/bad"), response(206, b"bad")),
        ];
        assert!(storage.add_all("v1", items).is_err());
        // Atomic: the good entry was not stored.
        assert!(storage
            .match_request(&CacheRequest15::get("https://example.com/ok"), MatchOptions15::default())
            .is_none());
    }

    #[test]
    fn cache_storage_order_delete_and_quota() {
        // Creation order: the first cache wins a
        // cross-cache match.
        let mut storage = CacheStorage15::new(100);
        storage
            .put("first", CacheRequest15::get("https://example.com/a"), response(200, b"123456"))
            .unwrap();
        storage
            .put("second", CacheRequest15::get("https://example.com/a"), response(200, b"abcdef"))
            .unwrap();
        let hit = storage
            .match_request(&CacheRequest15::get("https://example.com/a"), MatchOptions15::default())
            .unwrap();
        assert_eq!(hit.body, b"123456".to_vec());
        assert!(storage.delete_cache("second"));
        assert!(!storage.has("second"));
        assert_eq!(storage.cache_names(), vec!["first".to_string()]);

        // Quota: 12 bytes over a 10-byte quota
        // evicts the globally oldest entry, so the
        // second cache's copy survives.
        let mut storage = CacheStorage15::new(10);
        storage
            .put("first", CacheRequest15::get("https://example.com/a"), response(200, b"123456"))
            .unwrap();
        storage
            .put("second", CacheRequest15::get("https://example.com/a"), response(200, b"abcdef"))
            .unwrap();
        assert_eq!(storage.evictions, 1);
        assert_eq!(storage.total_bytes(), 6);
        let hit = storage
            .match_request(&CacheRequest15::get("https://example.com/a"), MatchOptions15::default())
            .unwrap();
        assert_eq!(hit.body, b"abcdef".to_vec());
    }

    fn valid_key() -> Vec<u8> {
        let mut key = vec![0x04u8];
        key.extend(std::iter::repeat(7u8).take(64));
        key
    }

    #[test]
    fn push_subscribe_validation() {
        let mut denied = PushManager15::new(PushPermission15::Denied);
        assert_eq!(
            denied.subscribe(true, &valid_key(), None),
            Err(PushError15::PermissionDenied)
        );
        let mut mgr = PushManager15::new(PushPermission15::Granted);
        assert_eq!(
            mgr.subscribe(false, &valid_key(), None),
            Err(PushError15::UserVisibleOnlyRequired)
        );
        assert_eq!(
            mgr.subscribe(true, &[1, 2, 3], None),
            Err(PushError15::InvalidApplicationServerKey)
        );
        let sub = mgr.subscribe(true, &valid_key(), None).unwrap();
        assert!(sub.endpoint.starts_with("https://push.example/subscriptions/"));
        // Same key again returns the same subscription.
        assert_eq!(mgr.subscribe(true, &valid_key(), None).unwrap(), sub);
        let mut other = valid_key();
        other[1] = 9;
        assert_eq!(
            mgr.subscribe(true, &other, None),
            Err(PushError15::AlreadySubscribedWithDifferentKey)
        );
    }

    #[test]
    fn push_delivery_silent_budget_and_expiry() {
        let mut mgr = PushManager15::new(PushPermission15::Granted);
        mgr.subscribe(true, &valid_key(), Some(10_000)).unwrap();
        assert_eq!(mgr.deliver_push(100, true).unwrap(), 1);
        assert_eq!(mgr.deliver_push(200, false).unwrap(), 2);
        assert_eq!(mgr.deliver_push(300, false).unwrap(), 3);
        // Third silent push revokes.
        assert_eq!(mgr.deliver_push(400, false).unwrap(), 4);
        assert_eq!(mgr.revoked_for_silence, 1);
        assert_eq!(mgr.deliver_push(500, true), Err(PushError15::NoSubscription));
        // Expiry.
        mgr.subscribe(true, &valid_key(), Some(1_000)).unwrap();
        assert_eq!(
            mgr.deliver_push(1_000, true),
            Err(PushError15::SubscriptionExpired)
        );
        assert!(mgr.get_subscription().is_none());
    }

    fn payment() -> PaymentRequest15 {
        PaymentRequest15::new(
            vec![PaymentMethod15 {
                supported_methods: vec!["https://pay.example".to_string()],
            }],
            "Total",
            Amount15 {
                currency: "USD".to_string(),
                cents: 2_500,
            },
            vec![ShippingOption15 {
                id: "fast".to_string(),
                label: "Fast".to_string(),
                amount_cents: 499,
            }],
        )
        .unwrap()
    }

    #[test]
    fn payment_validation_and_can_make() {
        assert!(matches!(
            PaymentRequest15::new(vec![], "T", Amount15 { currency: "USD".to_string(), cents: 1 }, vec![]),
            Err(PaymentError15::NoMethods)
        ));
        assert!(matches!(
            PaymentRequest15::new(
                vec![PaymentMethod15 { supported_methods: vec!["m".to_string()] }],
                "T",
                Amount15 { currency: "usd".to_string(), cents: 1 },
                vec![]
            ),
            Err(PaymentError15::BadCurrency { .. })
        ));
        assert!(matches!(
            PaymentRequest15::new(
                vec![PaymentMethod15 { supported_methods: vec!["m".to_string()] }],
                "T",
                Amount15 { currency: "USD".to_string(), cents: -1 },
                vec![]
            ),
            Err(PaymentError15::NegativeTotal)
        ));
        let req = payment();
        assert!(req.can_make_payment(&["https://pay.example"]));
        assert!(!req.can_make_payment(&["basic-card"]));
    }

    #[test]
    fn payment_flow_shipping_and_complete() {
        let mut req = payment();
        assert!(matches!(
            req.respond("https://pay.example"),
            Err(PaymentError15::InvalidTransition { .. })
        ));
        req.show().unwrap();
        assert_eq!(req.select_shipping("fast").unwrap(), 2_999);
        assert!(matches!(
            req.select_shipping("slow"),
            Err(PaymentError15::UnknownShippingOption { .. })
        ));
        req.update_total("New total", Amount15 { currency: "USD".to_string(), cents: 3_000 }).unwrap();
        assert_eq!(req.effective_total_cents(), 3_499);
        assert_eq!(req.total_label(), "New total");
        assert!(matches!(
            req.update_total("X", Amount15 { currency: "EUR".to_string(), cents: 1 }),
            Err(PaymentError15::CurrencyMismatch)
        ));
        assert!(matches!(
            req.respond("basic-card"),
            Err(PaymentError15::MethodNotAccepted { .. })
        ));
        req.respond("https://pay.example").unwrap();
        req.complete(PaymentResult15::Success).unwrap();
        assert_eq!(req.state(), PaymentState15::Completed);
        assert_eq!(req.result, Some(PaymentResult15::Success));
        assert!(matches!(
            req.abort(),
            Err(PaymentError15::InvalidTransition { .. })
        ));
    }

    #[test]
    fn payment_abort_only_while_showing() {
        let mut req = payment();
        assert!(req.abort().is_err());
        req.show().unwrap();
        req.abort().unwrap();
        assert_eq!(req.state(), PaymentState15::Aborted);
        assert!(req.show().is_err());
    }
}
