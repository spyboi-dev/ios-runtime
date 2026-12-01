//! Darwin round 9: syscall round 4, Mach ports round 2,
//! notifyd round 2, configd round 2, sandbox round 2.
//!
//! Milestone 60. The syscall numbers here come from the round 4
//! table in `syscalls.rs`, checked against xnu-8796
//! `bsd/kern/syscalls.master`. Everything in this module is a
//! mock in the same sense as the rest of the layer: identity
//! values are the fixed test values of a single guest process,
//! sockets move bytes between in-memory peers, Mach ports and
//! notifyd/configd live in process, and sandbox rules are
//! checked against path prefixes. No host kernel call is made.

use super::sandbox::SandboxOperation;
use super::syscalls::syscall_name;
use super::{SYS_ACCEPT, SYS_BIND, SYS_CONNECT, SYS_GETEGID, SYS_GETGID, SYS_GETGROUPS, SYS_GETPPID, SYS_GETUID, SYS_GETEUID, SYS_LISTEN, SYS_SENDTO, SYS_SHUTDOWN, SYS_SOCKET, SYS_SOCKETPAIR};
use std::collections::{HashMap, VecDeque};
use std::fmt;

// ---------------------------------------------------------------
// Identity syscalls (round 4)
// ---------------------------------------------------------------

/// The guest process identity: one process, uid 501, gid 20,
/// pid 1, parent 0. These are the values `getuid`, `geteuid`,
/// `getgid`, `getegid`, `getppid`, `getpgrp`, and `getpgid`
/// return for the guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub uid: u32,
    pub euid: u32,
    pub gid: u32,
    pub egid: u32,
    pub pid: i32,
    pub ppid: i32,
    pub pgrp: i32,
    pub groups: [u32; 3],
}

impl Default for Identity {
    fn default() -> Self {
        Self {
            uid: 501,
            euid: 501,
            gid: 20,
            egid: 20,
            pid: 1,
            ppid: 0,
            pgrp: 1,
            groups: [20, 12, 61],
        }
    }
}

impl Identity {
    pub fn new() -> Self {
        Self::default()
    }

    /// The value a syscall number returns for this identity, or
    /// None when the number is not an identity call. `getgroups`
    /// returns the group count; the groups themselves come from
    /// `groups`.
    pub fn value_for(&self, number: u32) -> Option<u64> {
        match number {
            SYS_GETUID => Some(self.uid as u64),
            SYS_GETEUID => Some(self.euid as u64),
            SYS_GETGID => Some(self.gid as u64),
            SYS_GETEGID => Some(self.egid as u64),
            SYS_GETPPID => Some(self.ppid as u64),
            81 => Some(self.pgrp as u64), // getpgrp
            151 => Some(self.pgrp as u64), // getpgid
            SYS_GETGROUPS => Some(self.groups.len() as u64),
            _ => None,
        }
    }
}

/// A log of syscall numbers dispatched through the round 4
/// table, resolved to names with `syscall_name`.
#[derive(Debug, Default)]
pub struct SyscallCallLog {
    calls: Vec<(u32, &'static str)>,
}

impl SyscallCallLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a call. Returns false when the number is not in
    /// the table at all; the call is still logged as unknown.
    pub fn record(&mut self, number: u32) -> bool {
        match syscall_name(number) {
            Some(name) => {
                self.calls.push((number, name));
                true
            }
            None => {
                self.calls.push((number, "<unknown>"));
                false
            }
        }
    }

    pub fn count_for(&self, number: u32) -> usize {
        self.calls.iter().filter(|(n, _)| *n == number).count()
    }

    pub fn total(&self) -> usize {
        self.calls.len()
    }

    pub fn calls(&self) -> &[(u32, &'static str)] {
        &self.calls
    }
}

// ---------------------------------------------------------------
// Sockets (round 4)
// ---------------------------------------------------------------

/// Errors from the mock socket table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SocketError {
    UnknownFd(u32),
    InvalidDomain(i32),
    InvalidType(i32),
    AlreadyBound(u32),
    NotBound(u32),
    NotListening(u32),
    NoPeer(String),
    Closed(u32),
    ShutdownWrite(u32),
    WouldBlock,
}

impl fmt::Display for SocketError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownFd(fd) => write!(f, "unknown socket fd {fd}"),
            Self::InvalidDomain(d) => write!(f, "invalid socket domain {d}"),
            Self::InvalidType(t) => write!(f, "invalid socket type {t}"),
            Self::AlreadyBound(fd) => write!(f, "socket {fd} is already bound"),
            Self::NotBound(fd) => write!(f, "socket {fd} is not bound"),
            Self::NotListening(fd) => write!(f, "socket {fd} is not listening"),
            Self::NoPeer(addr) => write!(f, "no listener at {addr}"),
            Self::Closed(fd) => write!(f, "socket {fd} is closed"),
            Self::ShutdownWrite(fd) => write!(f, "socket {fd} shut down for writing"),
            Self::WouldBlock => write!(f, "no data available"),
        }
    }
}

impl std::error::Error for SocketError {}

/// Socket kinds the table understands: stream (1) and datagram
/// (2), the same values as SOCK_STREAM and SOCK_DGRAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SocketKind {
    Stream,
    Datagram,
}

impl SocketKind {
    pub fn from_type(type_: i32) -> Result<Self, SocketError> {
        match type_ {
            1 => Ok(Self::Stream),
            2 => Ok(Self::Datagram),
            other => Err(SocketError::InvalidType(other)),
        }
    }
}

#[derive(Debug)]
struct MockSocket {
    kind: SocketKind,
    bound: Option<String>,
    listening: bool,
    peer: Option<u32>,
    pending: VecDeque<u32>,
    recv_queue: VecDeque<Vec<u8>>,
    closed: bool,
    write_shutdown: bool,
}

/// An in-memory socket table. `socket` hands out fds starting
/// at 100 so they never collide with the guest fd table.
/// `socketpair` returns two connected stream sockets.
/// `connect` pairs a socket with a listener bound to the same
/// address; `send` on one side lands in the peer's receive
/// queue, so a round trip is exact bytes, in order.
#[derive(Debug, Default)]
pub struct SocketTable {
    sockets: HashMap<u32, MockSocket>,
    next_fd: u32,
}

impl SocketTable {
    pub fn new() -> Self {
        Self {
            sockets: HashMap::new(),
            next_fd: 100,
        }
    }

    pub fn socket(&mut self, domain: i32, type_: i32) -> Result<u32, SocketError> {
        if domain != 1 && domain != 2 {
            return Err(SocketError::InvalidDomain(domain));
        }
        let kind = SocketKind::from_type(type_)?;
        let fd = self.next_fd;
        self.next_fd += 1;
        self.sockets.insert(
            fd,
            MockSocket {
                kind,
                bound: None,
                listening: false,
                peer: None,
                pending: VecDeque::new(),
                recv_queue: VecDeque::new(),
                closed: false,
                write_shutdown: false,
            },
        );
        Ok(fd)
    }

    pub fn socketpair(&mut self) -> Result<(u32, u32), SocketError> {
        let a = self.socket(1, 1)?;
        let b = self.socket(1, 1)?;
        self.sockets.get_mut(&a).unwrap().peer = Some(b);
        self.sockets.get_mut(&b).unwrap().peer = Some(a);
        Ok((a, b))
    }

    fn get(&self, fd: u32) -> Result<&MockSocket, SocketError> {
        self.sockets.get(&fd).ok_or(SocketError::UnknownFd(fd))
    }

    pub fn bind(&mut self, fd: u32, addr: &str) -> Result<(), SocketError> {
        let sock = self.sockets.get_mut(&fd).ok_or(SocketError::UnknownFd(fd))?;
        if sock.closed {
            return Err(SocketError::Closed(fd));
        }
        if sock.bound.is_some() {
            return Err(SocketError::AlreadyBound(fd));
        }
        sock.bound = Some(addr.to_string());
        Ok(())
    }

    pub fn listen(&mut self, fd: u32, _backlog: i32) -> Result<(), SocketError> {
        let sock = self.sockets.get_mut(&fd).ok_or(SocketError::UnknownFd(fd))?;
        if sock.closed {
            return Err(SocketError::Closed(fd));
        }
        if sock.bound.is_none() {
            return Err(SocketError::NotBound(fd));
        }
        sock.listening = true;
        Ok(())
    }

    /// Connect to a listener bound to `addr`. The listener gets
    /// the new socket in its pending queue; `accept` returns it.
    pub fn connect(&mut self, fd: u32, addr: &str) -> Result<(), SocketError> {
        let sock = self.get(fd)?;
        if sock.closed {
            return Err(SocketError::Closed(fd));
        }
        if sock.peer.is_some() {
            return Ok(());
        }
        let listener = self
            .sockets
            .iter_mut()
            .find(|(_, s)| s.listening && s.bound.as_deref() == Some(addr))
            .map(|(fd, _)| *fd)
            .ok_or_else(|| SocketError::NoPeer(addr.to_string()))?;
        self.sockets.get_mut(&fd).unwrap().peer = Some(listener);
        self.sockets
            .get_mut(&listener)
            .unwrap()
            .pending
            .push_back(fd);
        Ok(())
    }

    /// Take the next pending connection from a listening socket.
    /// The returned fd is the peer's fd; both sides are paired.
    pub fn accept(&mut self, fd: u32) -> Result<u32, SocketError> {
        let sock = self.get(fd)?;
        if sock.closed {
            return Err(SocketError::Closed(fd));
        }
        if !sock.listening {
            return Err(SocketError::NotListening(fd));
        }
        match self.sockets.get_mut(&fd).unwrap().pending.pop_front() {
            Some(peer) => Ok(peer),
            None => Err(SocketError::WouldBlock),
        }
    }

    pub fn send(&mut self, fd: u32, data: &[u8]) -> Result<usize, SocketError> {
        let sock = self.get(fd)?;
        if sock.closed {
            return Err(SocketError::Closed(fd));
        }
        if sock.write_shutdown {
            return Err(SocketError::ShutdownWrite(fd));
        }
        let peer = sock.peer.ok_or(SocketError::NoPeer(String::new()))?;
        let peer_sock = self.sockets.get_mut(&peer).ok_or(SocketError::UnknownFd(peer))?;
        if peer_sock.closed {
            return Err(SocketError::Closed(peer));
        }
        peer_sock.recv_queue.push_back(data.to_vec());
        Ok(data.len())
    }

    /// Receive up to `max` bytes. Returns None when the queue
    /// is empty instead of blocking.
    pub fn recv(&mut self, fd: u32, max: usize) -> Result<Option<Vec<u8>>, SocketError> {
        let sock = self.sockets.get_mut(&fd).ok_or(SocketError::UnknownFd(fd))?;
        if sock.closed {
            return Err(SocketError::Closed(fd));
        }
        match sock.recv_queue.pop_front() {
            Some(mut bytes) => {
                if bytes.len() > max {
                    let rest = bytes.split_off(max);
                    sock.recv_queue.push_front(rest);
                }
                Ok(Some(bytes))
            }
            None => Ok(None),
        }
    }

    /// `how`: 0 read, 1 write, 2 both. Only write shutdown is
    /// tracked; a read shutdown is recorded as closed.
    pub fn shutdown(&mut self, fd: u32, how: i32) -> Result<(), SocketError> {
        let sock = self.sockets.get_mut(&fd).ok_or(SocketError::UnknownFd(fd))?;
        if sock.closed {
            return Err(SocketError::Closed(fd));
        }
        match how {
            1 => sock.write_shutdown = true,
            0 | 2 => sock.closed = true,
            _ => return Err(SocketError::InvalidType(how)),
        }
        Ok(())
    }

    pub fn close(&mut self, fd: u32) -> Result<(), SocketError> {
        let sock = self.sockets.get_mut(&fd).ok_or(SocketError::UnknownFd(fd))?;
        sock.closed = true;
        Ok(())
    }

    pub fn is_listening(&self, fd: u32) -> bool {
        self.sockets.get(&fd).map(|s| s.listening).unwrap_or(false)
    }

    pub fn kind_of(&self, fd: u32) -> Option<SocketKind> {
        self.sockets.get(&fd).map(|s| s.kind)
    }

    pub fn peer_of(&self, fd: u32) -> Option<u32> {
        self.sockets.get(&fd).and_then(|s| s.peer)
    }

    pub fn socket_count(&self) -> usize {
        self.sockets.len()
    }

    /// The syscall numbers this table implements, for the
    /// integration test.
    pub fn syscall_numbers() -> &'static [u32] {
        &[
            SYS_SOCKET,
            SYS_CONNECT,
            SYS_BIND,
            SYS_LISTEN,
            SYS_ACCEPT,
            SYS_SENDTO,
            SYS_SHUTDOWN,
            SYS_SOCKETPAIR,
        ]
    }
}

// ---------------------------------------------------------------
// Mach ports round 2
// ---------------------------------------------------------------

/// One message carried by a send-once right.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachMessage2 {
    pub id: u64,
    pub seq: u64,
    pub payload: Vec<u8>,
}

/// Mach port bookkeeping round 2: send-once rights that deliver
/// exactly one message and then die, dead-name notifications
/// for destroyed ports, and a sequence counter shared by all
/// messages. The queue holds at most 64 messages.
#[derive(Debug, Default)]
pub struct MachPortRound2 {
    send_once: HashMap<u32, bool>,
    dead_names: Vec<u32>,
    queue: VecDeque<MachMessage2>,
    sequence: u64,
    next_id: u64,
}

impl MachPortRound2 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a send-once right on a port. Sending through it
    /// once consumes it.
    pub fn register_send_once(&mut self, port: u32) {
        self.send_once.insert(port, false);
    }

    pub fn is_send_once(&self, port: u32) -> bool {
        self.send_once.contains_key(&port)
    }

    pub fn send_once_used(&self, port: u32) -> Option<bool> {
        self.send_once.get(&port).copied()
    }

    /// Send one message through a send-once right. The second
    /// send on the same right fails and the right is dead.
    pub fn send_once(&mut self, port: u32, payload: &[u8]) -> Result<u64, String> {
        let used = self
            .send_once
            .get(&port)
            .copied()
            .ok_or_else(|| format!("port {port} has no send-once right"))?;
        if used {
            return Err(format!("send-once right on port {port} is already used"));
        }
        if self.queue.len() >= 64 {
            return Err("message queue is full".to_string());
        }
        self.send_once.insert(port, true);
        self.sequence += 1;
        self.next_id += 1;
        let id = self.next_id;
        self.queue.push_back(MachMessage2 {
            id,
            seq: self.sequence,
            payload: payload.to_vec(),
        });
        Ok(id)
    }

    /// Destroy a port: watchers get a dead-name notification and
    /// any send-once right on it is gone.
    pub fn destroy_port(&mut self, port: u32) {
        self.send_once.remove(&port);
        if !self.dead_names.contains(&port) {
            self.dead_names.push(port);
        }
    }

    pub fn dead_names(&self) -> &[u32] {
        &self.dead_names
    }

    pub fn queued(&self) -> usize {
        self.queue.len()
    }

    pub fn drain(&mut self) -> Vec<MachMessage2> {
        self.queue.drain(..).collect()
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }
}

// ---------------------------------------------------------------
// notifyd round 2
// ---------------------------------------------------------------

/// notifyd state round 2: named u64 state values with check-in
/// tokens. `notify_check` reports the current state and whether
/// it changed since the token last checked, which is how a
/// client learns a notification fired without polling the
/// value itself.
#[derive(Debug, Default)]
pub struct NotifyState {
    states: HashMap<String, u64>,
    generations: HashMap<String, u64>,
    tokens: HashMap<u64, (String, u64)>,
    next_token: u64,
}

impl NotifyState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Check in for a name. Returns a token the caller uses to
    /// poll with `check`.
    pub fn check_in(&mut self, name: &str) -> u64 {
        self.next_token += 1;
        let token = self.next_token;
        let generation = *self.generations.get(name).unwrap_or(&0);
        self.tokens.insert(token, (name.to_string(), generation));
        token
    }

    pub fn set_state(&mut self, name: &str, state: u64) {
        self.states.insert(name.to_string(), state);
        *self.generations.entry(name.to_string()).or_insert(0) += 1;
    }

    pub fn get_state(&self, name: &str) -> u64 {
        *self.states.get(name).unwrap_or(&0)
    }

    /// Returns (state, changed) for a token, or None for an
    /// unknown token. A successful check records the current
    /// generation, so a second check reports unchanged.
    pub fn check(&mut self, token: u64) -> Option<(u64, bool)> {
        let (name, seen) = self.tokens.get(&token)?.clone();
        let generation = *self.generations.get(&name).unwrap_or(&0);
        let state = self.get_state(&name);
        let changed = generation != seen;
        self.tokens.insert(token, (name, generation));
        Some((state, changed))
    }

    pub fn token_count(&self) -> usize {
        self.tokens.len()
    }
}

// ---------------------------------------------------------------
// configd round 2
// ---------------------------------------------------------------

/// A dynamic store in the shape of SCDynamicStore: keys hold
/// string values, and watchers register a pattern (an exact key
/// or a prefix ending in `*`) and drain the keys that changed
/// since their last drain.
#[derive(Debug, Default)]
pub struct DynamicStore {
    values: HashMap<String, String>,
    watchers: HashMap<u64, String>,
    pending: HashMap<u64, Vec<String>>,
    next_watcher: u64,
}

impl DynamicStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, key: &str, value: &str) {
        self.values.insert(key.to_string(), value.to_string());
        for (id, pattern) in &self.watchers {
            if pattern_matches(pattern, key) {
                self.pending.entry(*id).or_default().push(key.to_string());
            }
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    pub fn remove(&mut self, key: &str) -> bool {
        let removed = self.values.remove(key).is_some();
        if removed {
            for (id, pattern) in &self.watchers {
                if pattern_matches(pattern, key) {
                    self.pending.entry(*id).or_default().push(key.to_string());
                }
            }
        }
        removed
    }

    pub fn watch(&mut self, pattern: &str) -> u64 {
        self.next_watcher += 1;
        let id = self.next_watcher;
        self.watchers.insert(id, pattern.to_string());
        id
    }

    pub fn drain_changes(&mut self, watcher: u64) -> Vec<String> {
        self.pending.remove(&watcher).unwrap_or_default()
    }

    pub fn key_count(&self) -> usize {
        self.values.len()
    }
}

fn pattern_matches(pattern: &str, key: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => key.starts_with(prefix),
        None => pattern == key,
    }
}

// ---------------------------------------------------------------
// Sandbox round 2
// ---------------------------------------------------------------

/// One path rule: an operation on paths under `prefix` is
/// allowed or denied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathRule {
    pub prefix: String,
    pub operation: SandboxOperation,
    pub allow: bool,
}

impl PathRule {
    pub fn new(prefix: &str, operation: SandboxOperation, allow: bool) -> Self {
        Self {
            prefix: prefix.to_string(),
            operation,
            allow,
        }
    }
}

/// A sandbox profile made of path rules. The longest matching
/// prefix wins; with no matching rule the operation is denied.
/// This is the path-level check the M40 profile check does not
/// do: the profile says which operations exist, these rules say
/// where they may run.
#[derive(Debug, Default)]
pub struct SandboxProfile2 {
    rules: Vec<PathRule>,
}

impl SandboxProfile2 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_rule(&mut self, rule: PathRule) {
        self.rules.push(rule);
    }

    pub fn check_path(&self, path: &str, operation: SandboxOperation) -> bool {
        let mut best: Option<&PathRule> = None;
        for rule in &self.rules {
            if rule.operation != operation {
                continue;
            }
            if !path.starts_with(&rule.prefix) {
                continue;
            }
            let longer = match best {
                None => true,
                Some(b) => rule.prefix.len() > b.prefix.len(),
            };
            if longer {
                best = Some(rule);
            }
        }
        best.map(|r| r.allow).unwrap_or(false)
    }

    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::syscalls::SYSCALL_TABLE;

    #[test]
    fn syscall_table_sorted_and_round4_names_present() {
        let mut prev = 0u32;
        for (n, _) in SYSCALL_TABLE {
            assert!(*n > prev, "table out of order at {n}");
            prev = *n;
        }
        for (n, name) in [
            (2, "fork"),
            (24, "getuid"),
            (47, "getgid"),
            (79, "getgroups"),
            (97, "socket"),
            (104, "bind"),
            (135, "socketpair"),
            (153, "pread"),
        ] {
            assert_eq!(syscall_name(n), Some(name));
        }
        assert_eq!(syscall_name(9999), None);
    }

    #[test]
    fn identity_values_for_round4_numbers() {
        let id = Identity::new();
        assert_eq!(id.value_for(SYS_GETUID), Some(501));
        assert_eq!(id.value_for(SYS_GETEUID), Some(501));
        assert_eq!(id.value_for(SYS_GETGID), Some(20));
        assert_eq!(id.value_for(SYS_GETEGID), Some(20));
        assert_eq!(id.value_for(SYS_GETPPID), Some(0));
        assert_eq!(id.value_for(SYS_GETGROUPS), Some(3));
        assert_eq!(id.groups, [20, 12, 61]);
        assert_eq!(id.value_for(9999), None);
    }

    #[test]
    fn syscall_call_log_counts_by_number() {
        let mut log = SyscallCallLog::new();
        assert!(log.record(SYS_GETUID));
        assert!(log.record(SYS_GETUID));
        assert!(log.record(SYS_SOCKET));
        assert!(!log.record(9999));
        assert_eq!(log.count_for(SYS_GETUID), 2);
        assert_eq!(log.count_for(SYS_SOCKET), 1);
        assert_eq!(log.total(), 4);
        assert_eq!(log.calls()[0], (SYS_GETUID, "getuid"));
    }

    #[test]
    fn socketpair_round_trips_bytes_in_order() {
        let mut table = SocketTable::new();
        let (a, b) = table.socketpair().unwrap();
        assert_eq!(table.send(a, b"hello").unwrap(), 5);
        assert_eq!(table.send(a, b"world").unwrap(), 5);
        assert_eq!(table.recv(b, 64).unwrap(), Some(b"hello".to_vec()));
        assert_eq!(table.recv(b, 64).unwrap(), Some(b"world".to_vec()));
        assert_eq!(table.recv(b, 64).unwrap(), None);
        // Partial reads keep the remainder queued.
        table.send(b, b"abcdefgh").unwrap();
        assert_eq!(table.recv(a, 3).unwrap(), Some(b"abc".to_vec()));
        assert_eq!(table.recv(a, 64).unwrap(), Some(b"defgh".to_vec()));
    }

    #[test]
    fn socket_connect_accept_pairs_listener_and_peer() {
        let mut table = SocketTable::new();
        let listener = table.socket(2, 1).unwrap();
        table.bind(listener, "127.0.0.1:8080").unwrap();
        table.listen(listener, 5).unwrap();
        assert!(table.is_listening(listener));
        let client = table.socket(2, 1).unwrap();
        table.connect(client, "127.0.0.1:8080").unwrap();
        let accepted = table.accept(listener).unwrap();
        assert_eq!(accepted, client);
        assert_eq!(table.peer_of(client), Some(listener));
        table.send(client, b"ping").unwrap();
        assert_eq!(table.recv(listener, 64).unwrap(), Some(b"ping".to_vec()));
        assert_eq!(table.accept(listener), Err(SocketError::WouldBlock));
    }

    #[test]
    fn socket_errors_are_typed() {
        let mut table = SocketTable::new();
        assert_eq!(table.socket(9, 1), Err(SocketError::InvalidDomain(9)));
        assert_eq!(table.socket(2, 3), Err(SocketError::InvalidType(3)));
        let fd = table.socket(2, 1).unwrap();
        assert_eq!(table.kind_of(fd), Some(SocketKind::Stream));
        let dgram = table.socket(2, 2).unwrap();
        assert_eq!(table.kind_of(dgram), Some(SocketKind::Datagram));
        assert_eq!(table.kind_of(9999), None);
        assert_eq!(table.listen(fd, 5), Err(SocketError::NotBound(fd)));
        assert_eq!(
            table.connect(fd, "127.0.0.1:1"),
            Err(SocketError::NoPeer("127.0.0.1:1".to_string()))
        );
        table.close(fd).unwrap();
        assert_eq!(table.send(fd, b"x"), Err(SocketError::Closed(fd)));
    }

    #[test]
    fn mach_send_once_delivers_once_then_dies() {
        let mut ports = MachPortRound2::new();
        ports.register_send_once(7);
        let id = ports.send_once(7, b"hello").unwrap();
        assert_eq!(ports.send_once_used(7), Some(true));
        assert_eq!(ports.queued(), 1);
        assert!(ports.send_once(7, b"again").is_err());
        let drained = ports.drain();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].id, id);
        assert_eq!(drained[0].payload, b"hello");
        assert_eq!(drained[0].seq, 1);
        ports.destroy_port(7);
        assert_eq!(ports.dead_names(), &[7]);
        assert!(!ports.is_send_once(7));
    }

    #[test]
    fn notify_state_check_reports_change_once() {
        let mut state = NotifyState::new();
        let token = state.check_in("com.apple.network.changed");
        assert_eq!(state.check(token), Some((0, false)));
        state.set_state("com.apple.network.changed", 42);
        assert_eq!(state.check(token), Some((42, true)));
        assert_eq!(state.check(token), Some((42, false)));
        assert_eq!(state.get_state("com.apple.network.changed"), 42);
        assert_eq!(state.check(9999), None);
    }

    #[test]
    fn dynamic_store_watchers_drain_changed_keys() {
        let mut store = DynamicStore::new();
        let exact = store.watch("State:/Network/Global/IPv4");
        let prefix = store.watch("State:/Network/*");
        store.set("State:/Network/Global/IPv4", "192.168.1.1");
        store.set("State:/Network/Global/IPv6", "::1");
        store.set("Setup:/Network/Global", "x");
        assert_eq!(
            store.drain_changes(exact),
            vec!["State:/Network/Global/IPv4".to_string()]
        );
        assert_eq!(
            store.drain_changes(prefix),
            vec![
                "State:/Network/Global/IPv4".to_string(),
                "State:/Network/Global/IPv6".to_string(),
            ]
        );
        assert!(store.drain_changes(prefix).is_empty());
        assert_eq!(store.get("State:/Network/Global/IPv4"), Some("192.168.1.1"));
        assert!(store.remove("State:/Network/Global/IPv4"));
        assert_eq!(store.key_count(), 2);
    }

    #[test]
    fn sandbox_path_rules_longest_prefix_wins() {
        use super::super::sandbox::SandboxOperation;
        let mut profile = SandboxProfile2::new();
        profile.add_rule(PathRule::new(
            "/var/mobile/Containers/Data/Application/",
            SandboxOperation::FileRead,
            true,
        ));
        profile.add_rule(PathRule::new(
            "/var/mobile/Containers/Data/Application/secret/",
            SandboxOperation::FileRead,
            false,
        ));
        assert!(profile.check_path(
            "/var/mobile/Containers/Data/Application/abc/Documents/x",
            SandboxOperation::FileRead
        ));
        assert!(!profile.check_path(
            "/var/mobile/Containers/Data/Application/secret/file",
            SandboxOperation::FileRead
        ));
        // No rule at all: denied.
        assert!(!profile.check_path("/etc/passwd", SandboxOperation::FileRead));
        // Rule for a different operation does not apply.
        assert!(!profile.check_path(
            "/var/mobile/Containers/Data/Application/abc/Documents/x",
            SandboxOperation::FileWrite
        ));
        assert_eq!(profile.rule_count(), 2);
    }
}
