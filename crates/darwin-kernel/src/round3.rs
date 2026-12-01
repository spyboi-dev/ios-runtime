// Darwin round 10: Mach port sets and queues, notifyd/configd/securityd
// round 3, sandbox round 3, XPC round 2, launchd round 2, dispatch
// sources round 2. All state is in-process and caller-driven; nothing
// here talks to a real kernel.

use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Round3Error {
    UnknownPort(u32),
    UnknownSet(u32),
    AlreadyMember,
    NotMember,
    QueueFull,
    QueueEmpty,
    UnknownService(String),
    UnknownJob(String),
    InvalidState(String),
    Denied(String),
}

impl std::fmt::Display for Round3Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Round3Error::UnknownPort(p) => write!(f, "unknown port {p}"),
            Round3Error::UnknownSet(s) => write!(f, "unknown port set {s}"),
            Round3Error::AlreadyMember => write!(f, "port already in set"),
            Round3Error::NotMember => write!(f, "port not in set"),
            Round3Error::QueueFull => write!(f, "message queue full"),
            Round3Error::QueueEmpty => write!(f, "message queue empty"),
            Round3Error::UnknownService(s) => write!(f, "unknown service {s}"),
            Round3Error::UnknownJob(s) => write!(f, "unknown job {s}"),
            Round3Error::InvalidState(s) => write!(f, "invalid state: {s}"),
            Round3Error::Denied(s) => write!(f, "denied: {s}"),
        }
    }
}

impl std::error::Error for Round3Error {}

pub type Round3Result<T> = Result<T, Round3Error>;

// ---------- Mach port sets ----------

#[derive(Debug, Default)]
pub struct MachPortSet {
    next_set: u32,
    sets: HashMap<u32, HashSet<u32>>,
    members: HashMap<u32, u32>,
}

impl MachPortSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create_set(&mut self) -> u32 {
        self.next_set += 1;
        self.sets.insert(self.next_set, HashSet::new());
        self.next_set
    }

    pub fn move_member(&mut self, set: u32, port: u32) -> Round3Result<()> {
        if !self.sets.contains_key(&set) {
            return Err(Round3Error::UnknownSet(set));
        }
        if self
            .sets
            .get(&set)
            .map(|m| m.contains(&port))
            .unwrap_or(false)
        {
            return Err(Round3Error::AlreadyMember);
        }
        if let Some(old) = self.members.get(&port).copied() {
            if let Some(prev) = self.sets.get_mut(&old) {
                prev.remove(&port);
            }
        }
        self.sets.get_mut(&set).unwrap().insert(port);
        self.members.insert(port, set);
        Ok(())
    }

    pub fn extract_member(&mut self, set: u32, port: u32) -> Round3Result<()> {
        let members = self.sets.get_mut(&set).ok_or(Round3Error::UnknownSet(set))?;
        if !members.remove(&port) {
            return Err(Round3Error::NotMember);
        }
        self.members.remove(&port);
        Ok(())
    }

    pub fn set_of(&self, port: u32) -> Option<u32> {
        self.members.get(&port).copied()
    }

    pub fn members_of(&self, set: u32) -> Round3Result<Vec<u32>> {
        let members = self.sets.get(&set).ok_or(Round3Error::UnknownSet(set))?;
        let mut out: Vec<u32> = members.iter().copied().collect();
        out.sort_unstable();
        Ok(out)
    }

    pub fn set_count(&self) -> usize {
        self.sets.len()
    }
}

// ---------- Mach message queue ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachMessage {
    pub id: u32,
    pub bits: u32,
    pub payload: Vec<u8>,
}

#[derive(Debug)]
pub struct MachPortQueue {
    limit: usize,
    queues: HashMap<u32, VecDeque<MachMessage>>,
    sent: u64,
    received: u64,
    dropped: u64,
}

impl MachPortQueue {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            queues: HashMap::new(),
            sent: 0,
            received: 0,
            dropped: 0,
        }
    }

    pub fn register(&mut self, port: u32) {
        self.queues.entry(port).or_default();
    }

    pub fn send(&mut self, port: u32, msg: MachMessage) -> Round3Result<()> {
        let queue = self.queues.entry(port).or_default();
        if queue.len() >= self.limit {
            self.dropped += 1;
            return Err(Round3Error::QueueFull);
        }
        queue.push_back(msg);
        self.sent += 1;
        Ok(())
    }

    pub fn receive(&mut self, port: u32) -> Round3Result<MachMessage> {
        let queue = self.queues.get_mut(&port).ok_or(Round3Error::UnknownPort(port))?;
        let msg = queue.pop_front().ok_or(Round3Error::QueueEmpty)?;
        self.received += 1;
        Ok(msg)
    }

    pub fn pending(&self, port: u32) -> usize {
        self.queues.get(&port).map(|q| q.len()).unwrap_or(0)
    }

    pub fn stats(&self) -> (u64, u64, u64) {
        (self.sent, self.received, self.dropped)
    }
}

// ---------- notifyd round 3: state tokens ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyState {
    pub token: u32,
    pub name: String,
    pub state: u64,
    pub notifications: u64,
}

#[derive(Debug, Default)]
pub struct NotifyCenter {
    next_token: u32,
    states: HashMap<u32, NotifyState>,
    by_name: HashMap<String, u32>,
}

impl NotifyCenter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_state(&mut self, name: &str) -> u32 {
        if let Some(t) = self.by_name.get(name) {
            return *t;
        }
        self.next_token += 1;
        let token = self.next_token;
        self.states.insert(
            token,
            NotifyState {
                token,
                name: name.to_string(),
                state: 0,
                notifications: 0,
            },
        );
        self.by_name.insert(name.to_string(), token);
        token
    }

    pub fn set_state(&mut self, token: u32, state: u64) -> Round3Result<()> {
        let entry = self.states.get_mut(&token).ok_or(Round3Error::UnknownPort(token))?;
        entry.state = state;
        entry.notifications += 1;
        Ok(())
    }

    pub fn get_state(&self, token: u32) -> Round3Result<u64> {
        self.states
            .get(&token)
            .map(|s| s.state)
            .ok_or(Round3Error::UnknownPort(token))
    }

    pub fn check(&self, token: u32) -> Round3Result<bool> {
        Ok(self
            .states
            .get(&token)
            .ok_or(Round3Error::UnknownPort(token))?
            .notifications
            > 0)
    }

    pub fn token_for(&self, name: &str) -> Option<u32> {
        self.by_name.get(name).copied()
    }
}

// ---------- configd round 3: dynamic store ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigValue {
    Text(String),
    Number(i64),
    Flag(bool),
}

#[derive(Debug, Default)]
pub struct DynamicStore {
    values: HashMap<String, ConfigValue>,
    watchers: HashMap<String, Vec<String>>,
    change_log: Vec<String>,
}

impl DynamicStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, key: &str, value: ConfigValue) {
        self.values.insert(key.to_string(), value);
        self.change_log.push(key.to_string());
    }

    pub fn get(&self, key: &str) -> Option<&ConfigValue> {
        self.values.get(key)
    }

    pub fn watch(&mut self, key: &str, watcher: &str) {
        self.watchers
            .entry(key.to_string())
            .or_default()
            .push(watcher.to_string());
    }

    pub fn watchers_for(&self, key: &str) -> Vec<String> {
        self.watchers.get(key).cloned().unwrap_or_default()
    }

    pub fn remove(&mut self, key: &str) -> bool {
        let removed = self.values.remove(key).is_some();
        if removed {
            self.change_log.push(format!("-{key}"));
        }
        removed
    }

    pub fn change_log(&self) -> &[String] {
        &self.change_log
    }
}

// ---------- securityd round 2: ACLs and identities ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AclEntry {
    pub principal: String,
    pub allow: bool,
    pub operations: Vec<String>,
}

#[derive(Debug, Default)]
pub struct SecurityPolicy {
    acls: HashMap<String, Vec<AclEntry>>,
    identities: HashMap<String, String>,
    checks: Vec<(String, String, bool)>,
}

impl SecurityPolicy {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_acl(&mut self, item: &str, entry: AclEntry) {
        self.acls.entry(item.to_string()).or_default().push(entry);
    }

    pub fn check_access(&mut self, item: &str, principal: &str, operation: &str) -> bool {
        let allowed = self
            .acls
            .get(item)
            .map(|entries| {
                entries.iter().any(|e| {
                    e.principal == principal && e.allow && e.operations.iter().any(|o| o == operation)
                })
            })
            .unwrap_or(false);
        self.checks
            .push((item.to_string(), operation.to_string(), allowed));
        allowed
    }

    pub fn register_identity(&mut self, bundle_id: &str, fingerprint: &str) {
        self.identities
            .insert(bundle_id.to_string(), fingerprint.to_string());
    }

    /// Records the claimed signing identity. The signature itself is
    /// not verified; callers must not treat this as proof of signing.
    pub fn check_identity(&self, bundle_id: &str, fingerprint: &str) -> bool {
        self.identities
            .get(bundle_id)
            .map(|f| f == fingerprint)
            .unwrap_or(false)
    }

    pub fn check_log(&self) -> &[(String, String, bool)] {
        &self.checks
    }
}

// ---------- sandbox round 3: rule evaluation ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxVerdict {
    Allow,
    Deny,
}

#[derive(Debug, Clone)]
pub struct SandboxRule {
    pub operation: String,
    pub pattern: String,
    pub verdict: SandboxVerdict,
}

#[derive(Debug, Default)]
pub struct SandboxRules {
    rules: Vec<SandboxRule>,
    log: Vec<(String, String, SandboxVerdict)>,
}

impl SandboxRules {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_rule(&mut self, rule: SandboxRule) {
        self.rules.push(rule);
    }

    pub fn evaluate(&mut self, operation: &str, target: &str) -> SandboxVerdict {
        let verdict = self
            .rules
            .iter()
            .find(|r| {
                r.operation == operation
                    && (r.pattern == "*" || target.starts_with(r.pattern.trim_end_matches('*')))
            })
            .map(|r| r.verdict.clone())
            .unwrap_or(SandboxVerdict::Deny);
        self.log
            .push((operation.to_string(), target.to_string(), verdict.clone()));
        verdict
    }

    pub fn log(&self) -> &[(String, String, SandboxVerdict)] {
        &self.log
    }

    pub fn denied_count(&self) -> usize {
        self.log.iter().filter(|(_, _, v)| *v == SandboxVerdict::Deny).count()
    }
}

// ---------- XPC round 2: anonymous listeners and replies ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XpcEvent {
    pub name: String,
    pub payload: Vec<u8>,
}

#[derive(Debug, Default)]
pub struct XpcService {
    handlers: HashMap<String, Vec<XpcEvent>>,
    replies: HashMap<String, Vec<u8>>,
    listeners: HashSet<String>,
}

impl XpcService {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_listener(&mut self, name: &str) {
        self.listeners.insert(name.to_string());
    }

    pub fn has_listener(&self, name: &str) -> bool {
        self.listeners.contains(name)
    }

    pub fn send_event(&mut self, service: &str, event: XpcEvent) -> Round3Result<()> {
        if !self.listeners.contains(service) {
            return Err(Round3Error::UnknownService(service.to_string()));
        }
        self.handlers.entry(service.to_string()).or_default().push(event);
        Ok(())
    }

    pub fn events_for(&self, service: &str) -> Vec<XpcEvent> {
        self.handlers.get(service).cloned().unwrap_or_default()
    }

    pub fn reply(&mut self, service: &str, payload: Vec<u8>) -> Round3Result<()> {
        if !self.listeners.contains(service) {
            return Err(Round3Error::UnknownService(service.to_string()));
        }
        self.replies.insert(service.to_string(), payload);
        Ok(())
    }

    pub fn reply_for(&self, service: &str) -> Option<&[u8]> {
        self.replies.get(service).map(|v| v.as_slice())
    }
}

// ---------- launchd round 2: job state machine ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchJobState {
    Loaded,
    Running,
    Exited,
}

#[derive(Debug, Clone)]
pub struct LaunchJob {
    pub name: String,
    pub state: LaunchJobState,
    pub keep_alive: bool,
    pub restarts: u32,
    pub last_exit_code: Option<i32>,
}

#[derive(Debug, Default)]
pub struct LaunchJobs {
    jobs: HashMap<String, LaunchJob>,
}

impl LaunchJobs {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load(&mut self, name: &str, keep_alive: bool) {
        self.jobs.insert(
            name.to_string(),
            LaunchJob {
                name: name.to_string(),
                state: LaunchJobState::Loaded,
                keep_alive,
                restarts: 0,
                last_exit_code: None,
            },
        );
    }

    pub fn start(&mut self, name: &str) -> Round3Result<()> {
        let job = self.jobs.get_mut(name).ok_or(Round3Error::UnknownJob(name.to_string()))?;
        if job.state == LaunchJobState::Running {
            return Err(Round3Error::InvalidState(format!("{name} already running")));
        }
        job.state = LaunchJobState::Running;
        Ok(())
    }

    pub fn exit(&mut self, name: &str, code: i32) -> Round3Result<()> {
        let job = self.jobs.get_mut(name).ok_or(Round3Error::UnknownJob(name.to_string()))?;
        if job.state != LaunchJobState::Running {
            return Err(Round3Error::InvalidState(format!("{name} not running")));
        }
        job.last_exit_code = Some(code);
        if job.keep_alive && code != 0 {
            job.restarts += 1;
            job.state = LaunchJobState::Running;
        } else {
            job.state = LaunchJobState::Exited;
        }
        Ok(())
    }

    pub fn job(&self, name: &str) -> Option<&LaunchJob> {
        self.jobs.get(name)
    }
}

// ---------- dispatch sources round 2 ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DispatchSourceKind {
    #[default]
    DataAdd,
    DataOr,
    Signal,
    Vnode,
}

#[derive(Debug, Default)]
pub struct DispatchSource {
    kind: DispatchSourceKind,
    data: u64,
    pending: u64,
    fired: u64,
    cancelled: bool,
}

impl DispatchSource {
    pub fn new(kind: DispatchSourceKind) -> Self {
        Self {
            kind,
            ..Default::default()
        }
    }

    pub fn merge_data(&mut self, value: u64) {
        match self.kind {
            DispatchSourceKind::DataAdd => self.pending = self.pending.wrapping_add(value),
            DispatchSourceKind::DataOr => self.pending |= value,
            _ => self.pending = value,
        }
    }

    pub fn fire(&mut self) -> Round3Result<u64> {
        if self.cancelled {
            return Err(Round3Error::InvalidState("source cancelled".to_string()));
        }
        let data = std::mem::take(&mut self.pending);
        self.data = data;
        self.fired += 1;
        Ok(data)
    }

    pub fn cancel(&mut self) {
        self.cancelled = true;
    }

    pub fn fired_count(&self) -> u64 {
        self.fired
    }

    pub fn last_data(&self) -> u64 {
        self.data
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_set_move_extract_and_lookup() {
        let mut sets = MachPortSet::new();
        let s1 = sets.create_set();
        let s2 = sets.create_set();
        sets.move_member(s1, 10).unwrap();
        sets.move_member(s1, 11).unwrap();
        assert_eq!(sets.members_of(s1).unwrap(), vec![10, 11]);
        assert_eq!(sets.set_of(10), Some(s1));
        assert_eq!(sets.move_member(s1, 10), Err(Round3Error::AlreadyMember));
        sets.move_member(s2, 10).unwrap();
        assert_eq!(sets.set_of(10), Some(s2));
        assert_eq!(sets.members_of(s1).unwrap(), vec![11]);
        sets.extract_member(s2, 10).unwrap();
        assert_eq!(sets.set_of(10), None);
        assert_eq!(sets.extract_member(s2, 10), Err(Round3Error::NotMember));
        assert_eq!(sets.members_of(999), Err(Round3Error::UnknownSet(999)));
    }

    #[test]
    fn port_queue_send_receive_overflow() {
        let mut q = MachPortQueue::new(2);
        q.register(7);
        q.send(7, MachMessage { id: 1, bits: 0, payload: vec![1] }).unwrap();
        q.send(7, MachMessage { id: 2, bits: 0, payload: vec![2] }).unwrap();
        assert_eq!(
            q.send(7, MachMessage { id: 3, bits: 0, payload: vec![3] }),
            Err(Round3Error::QueueFull)
        );
        assert_eq!(q.pending(7), 2);
        assert_eq!(q.receive(7).unwrap().id, 1);
        assert_eq!(q.receive(7).unwrap().id, 2);
        assert_eq!(q.receive(7), Err(Round3Error::QueueEmpty));
        assert_eq!(q.receive(99), Err(Round3Error::UnknownPort(99)));
        assert_eq!(q.stats(), (2, 2, 1));
    }

    #[test]
    fn notify_state_tokens() {
        let mut center = NotifyCenter::new();
        let t = center.register_state("com.apple.springboard.lockstate");
        assert_eq!(center.register_state("com.apple.springboard.lockstate"), t);
        assert_eq!(center.get_state(t).unwrap(), 0);
        assert!(!center.check(t).unwrap());
        center.set_state(t, 1).unwrap();
        assert_eq!(center.get_state(t).unwrap(), 1);
        assert!(center.check(t).unwrap());
        assert_eq!(center.token_for("com.apple.springboard.lockstate"), Some(t));
        assert_eq!(center.get_state(999), Err(Round3Error::UnknownPort(999)));
    }

    #[test]
    fn dynamic_store_watchers_and_log() {
        let mut store = DynamicStore::new();
        store.set("State:/Network/Global/IPv4", ConfigValue::Text("10.0.0.1".to_string()));
        store.set("State:/Network/Global/DNS", ConfigValue::Number(53));
        store.watch("State:/Network/Global/IPv4", "configd-watcher");
        assert_eq!(
            store.get("State:/Network/Global/IPv4"),
            Some(&ConfigValue::Text("10.0.0.1".to_string()))
        );
        assert_eq!(store.watchers_for("State:/Network/Global/IPv4"), vec!["configd-watcher"]);
        assert!(store.remove("State:/Network/Global/DNS"));
        assert_eq!(store.change_log().len(), 3);
        assert!(!store.remove("State:/Network/Global/DNS"));
    }

    #[test]
    fn security_policy_acl_and_identity() {
        let mut policy = SecurityPolicy::new();
        policy.add_acl(
            "item-1",
            AclEntry {
                principal: "com.spyboy.app".to_string(),
                allow: true,
                operations: vec!["read".to_string(), "write".to_string()],
            },
        );
        assert!(policy.check_access("item-1", "com.spyboy.app", "read"));
        assert!(!policy.check_access("item-1", "com.spyboy.app", "delete"));
        assert!(!policy.check_access("item-1", "com.other.app", "read"));
        policy.register_identity("com.spyboy.app", "fp-abc");
        assert!(policy.check_identity("com.spyboy.app", "fp-abc"));
        assert!(!policy.check_identity("com.spyboy.app", "fp-xyz"));
        assert_eq!(policy.check_log().len(), 3);
    }

    #[test]
    fn sandbox_rules_deny_by_default() {
        let mut rules = SandboxRules::new();
        rules.add_rule(SandboxRule {
            operation: "file-read".to_string(),
            pattern: "/var/mobile/*".to_string(),
            verdict: SandboxVerdict::Allow,
        });
        rules.add_rule(SandboxRule {
            operation: "file-read".to_string(),
            pattern: "/private/*".to_string(),
            verdict: SandboxVerdict::Deny,
        });
        assert_eq!(
            rules.evaluate("file-read", "/var/mobile/Documents/a.txt"),
            SandboxVerdict::Allow
        );
        assert_eq!(
            rules.evaluate("file-read", "/private/etc/passwd"),
            SandboxVerdict::Deny
        );
        assert_eq!(
            rules.evaluate("network-out", "example.com"),
            SandboxVerdict::Deny
        );
        assert_eq!(rules.denied_count(), 2);
        assert_eq!(rules.log().len(), 3);
    }

    #[test]
    fn xpc_events_and_replies() {
        let mut svc = XpcService::new();
        assert_eq!(
            svc.send_event("com.apple.test", XpcEvent { name: "ping".into(), payload: vec![] }),
            Err(Round3Error::UnknownService("com.apple.test".to_string()))
        );
        svc.add_listener("com.apple.test");
        assert!(svc.has_listener("com.apple.test"));
        svc.send_event(
            "com.apple.test",
            XpcEvent { name: "ping".into(), payload: vec![1, 2] },
        )
        .unwrap();
        assert_eq!(svc.events_for("com.apple.test").len(), 1);
        assert_eq!(svc.events_for("com.apple.test")[0].name, "ping");
        svc.reply("com.apple.test", vec![42]).unwrap();
        assert_eq!(svc.reply_for("com.apple.test"), Some(&[42u8][..]));
    }

    #[test]
    fn launch_job_keep_alive_restart() {
        let mut jobs = LaunchJobs::new();
        jobs.load("com.apple.test.daemon", true);
        jobs.load("com.apple.test.once", false);
        jobs.start("com.apple.test.daemon").unwrap();
        assert_eq!(
            jobs.start("com.apple.test.daemon"),
            Err(Round3Error::InvalidState(
                "com.apple.test.daemon already running".to_string()
            ))
        );
        jobs.exit("com.apple.test.daemon", 1).unwrap();
        let job = jobs.job("com.apple.test.daemon").unwrap();
        assert_eq!(job.state, LaunchJobState::Running);
        assert_eq!(job.restarts, 1);
        jobs.exit("com.apple.test.daemon", 0).unwrap();
        assert_eq!(
            jobs.job("com.apple.test.daemon").unwrap().state,
            LaunchJobState::Exited
        );
        jobs.start("com.apple.test.once").unwrap();
        jobs.exit("com.apple.test.once", 1).unwrap();
        assert_eq!(
            jobs.job("com.apple.test.once").unwrap().state,
            LaunchJobState::Exited
        );
        assert_eq!(jobs.job("com.apple.test.once").unwrap().restarts, 0);
    }

    #[test]
    fn dispatch_source_data_add_or() {
        let mut add = DispatchSource::new(DispatchSourceKind::DataAdd);
        add.merge_data(5);
        add.merge_data(7);
        assert_eq!(add.fire().unwrap(), 12);
        assert_eq!(add.fired_count(), 1);
        assert_eq!(add.last_data(), 12);
        let mut or = DispatchSource::new(DispatchSourceKind::DataOr);
        or.merge_data(0b0101);
        or.merge_data(0b1010);
        assert_eq!(or.fire().unwrap(), 0b1111);
        let mut sig = DispatchSource::new(DispatchSourceKind::Signal);
        sig.merge_data(15);
        assert_eq!(sig.fire().unwrap(), 15);
        sig.cancel();
        assert!(sig.fire().is_err());
    }
}
