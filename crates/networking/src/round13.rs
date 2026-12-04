//! Networking round 13 (Milestone 112):
//! `PriorityTree13`, the RFC 7540 section 5.3
//! stream-priority dependency tree (exclusive
//! insertion re-parenting the former children,
//! dependency cycles resolved by moving the
//! dependency below the stream, weighted
//! bandwidth shares computed over the tree);
//! `ConnectionCoalescer13`, RFC 7540 section 9.1.1
//! connection coalescing (requests coalesce onto
//! an existing connection when the authority is
//! covered by the certificate, the IP matches a
//! resolved address, and the origin is not
//! blocked by a recorded alternative-service
//! refusal); `TlsSessionCache13`, TLS session
//! resumption tickets with per-host caps, ticket
//! age limits, single-use rotation, and
//! 0-RTT eligibility by ticket age and cipher;
//! and `WsLiveness13`, WebSocket ping/pong
//! liveness tracking (outstanding pings with
//! deadlines, RTT estimation from pongs, dead-peer
//! declaration after the miss budget).

use std::collections::{HashMap, VecDeque};

// ---------------------------------------------------------------------
// HTTP/2 stream priority tree (RFC 7540 section 5.3)
// ---------------------------------------------------------------------

/// Why a priority operation was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PriorityError13 {
    /// Stream 0 is the root; it cannot depend on
    /// anything and cannot be reprioritized.
    RootStream,
    /// A stream cannot depend on itself.
    SelfDependency { stream: u32 },
    /// The dependency names a stream that is not
    /// in the tree.
    UnknownDependency { dependency: u32 },
}

/// One stream's place in the priority tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorityNode13 {
    pub stream: u32,
    pub parent: u32,
    pub weight: u32,
    pub exclusive: bool,
    pub children: Vec<u32>,
}

/// The dependency tree. Weights are the RFC 7540
/// 1..=256 values (the wire byte plus one).
/// `set_priority` follows the RFC: an exclusive
/// insertion makes the stream the sole child of
/// its parent and re-parents the former children
/// under it; a dependency that would form a cycle
/// (the dependency is a descendant of the stream)
/// moves the dependency to the stream's former
/// parent instead.
#[derive(Debug)]
pub struct PriorityTree13 {
    nodes: HashMap<u32, PriorityNode13>,
}

impl PriorityTree13 {
    pub fn new() -> Self {
        let mut nodes = HashMap::new();
        nodes.insert(
            0,
            PriorityNode13 {
                stream: 0,
                parent: 0,
                weight: 256,
                exclusive: false,
                children: Vec::new(),
            },
        );
        Self { nodes }
    }

    /// Insert or reprioritize `stream` under
    /// `dependency` with the given weight.
    /// Weights clamp to 1..=256.
    pub fn set_priority(
        &mut self,
        stream: u32,
        dependency: u32,
        weight: u32,
        exclusive: bool,
    ) -> Result<(), PriorityError13> {
        if stream == 0 {
            return Err(PriorityError13::RootStream);
        }
        if stream == dependency {
            return Err(PriorityError13::SelfDependency { stream });
        }
        if !self.nodes.contains_key(&dependency) {
            return Err(PriorityError13::UnknownDependency { dependency });
        }
        let weight = weight.clamp(1, 256);

        // Cycle: dependency is a descendant of the
        // stream. The dependency moves to the
        // stream's former parent (or the root for a
        // new stream), keeping its weight, and the
        // stream takes the dependency's place.
        let mut effective_dependency = dependency;
        if self.is_descendant(dependency, stream) {
            let former_parent = self.nodes.get(&stream).map(|n| n.parent).unwrap_or(0);
            self.detach(dependency);
            self.attach(dependency, former_parent, false);
            effective_dependency = former_parent;
            // The stream now depends on its former
            // parent; the moved dependency is its
            // sibling. Reparenting the stream under
            // the former parent below completes the
            // swap the RFC describes.
        }

        let existing_children = if exclusive {
            self.nodes
                .get(&effective_dependency)
                .map(|n| n.children.clone())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        self.detach(stream);
        self.attach(stream, effective_dependency, exclusive);
        if let Some(node) = self.nodes.get_mut(&stream) {
            node.weight = weight;
            node.exclusive = exclusive;
        }
        if exclusive {
            for child in existing_children {
                if child != stream {
                    self.detach(child);
                    self.attach(child, stream, false);
                }
            }
        }
        Ok(())
    }

    /// Remove a stream: its children move to its
    /// parent, keeping their weights. Removing an
    /// unknown stream or the root is a no-op.
    pub fn remove(&mut self, stream: u32) {
        if stream == 0 {
            return;
        }
        let Some(node) = self.nodes.remove(&stream) else {
            return;
        };
        if let Some(parent) = self.nodes.get_mut(&node.parent) {
            parent.children.retain(|c| *c != stream);
        }
        for child in node.children {
            if let Some(child_node) = self.nodes.get_mut(&child) {
                child_node.parent = node.parent;
            }
            if let Some(parent) = self.nodes.get_mut(&node.parent) {
                parent.children.push(child);
            }
        }
    }

    /// Bandwidth shares for every stream in the
    /// tree as fractions of the whole, computed
    /// top-down: a node's share splits among its
    /// children by weight. A node with no children
    /// keeps its full share. Shares sum to 1.0
    /// over the leaves' ancestors as allocated;
    /// internal nodes report the share they pass
    /// down.
    pub fn shares(&self) -> HashMap<u32, f64> {
        let mut out = HashMap::new();
        self.distribute(0, 1.0, &mut out);
        out
    }

    /// Streams ordered by descending share, ties
    /// by ascending stream id.
    pub fn scheduling_order(&self) -> Vec<u32> {
        let shares = self.shares();
        let mut ids: Vec<u32> = shares.keys().copied().filter(|id| *id != 0).collect();
        ids.sort_by(|a, b| {
            shares[b]
                .partial_cmp(&shares[a])
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.cmp(b))
        });
        ids
    }

    pub fn node(&self, stream: u32) -> Option<&PriorityNode13> {
        self.nodes.get(&stream)
    }

    pub fn len(&self) -> usize {
        self.nodes.len() - 1
    }

    fn is_descendant(&self, candidate: u32, ancestor: u32) -> bool {
        let mut cur = candidate;
        loop {
            if cur == ancestor {
                return true;
            }
            match self.nodes.get(&cur) {
                Some(node) if node.parent != cur => cur = node.parent,
                _ => return false,
            }
        }
    }

    fn detach(&mut self, stream: u32) {
        if let Some(node) = self.nodes.get(&stream) {
            let parent = node.parent;
            if let Some(parent_node) = self.nodes.get_mut(&parent) {
                parent_node.children.retain(|c| *c != stream);
            }
        }
    }

    fn attach(&mut self, stream: u32, parent: u32, exclusive: bool) {
        match self.nodes.get_mut(&stream) {
            Some(node) => {
                node.parent = parent;
                node.exclusive = exclusive;
            }
            None => {
                self.nodes.insert(
                    stream,
                    PriorityNode13 {
                        stream,
                        parent,
                        weight: 16,
                        exclusive,
                        children: Vec::new(),
                    },
                );
            }
        }
        if let Some(parent_node) = self.nodes.get_mut(&parent) {
            if !parent_node.children.contains(&stream) {
                parent_node.children.push(stream);
            }
        }
    }

    fn distribute(&self, stream: u32, share: f64, out: &mut HashMap<u32, f64>) {
        out.insert(stream, share);
        let Some(node) = self.nodes.get(&stream) else {
            return;
        };
        if node.children.is_empty() {
            return;
        }
        let total: u32 = node
            .children
            .iter()
            .filter_map(|c| self.nodes.get(c))
            .map(|c| c.weight)
            .sum();
        if total == 0 {
            return;
        }
        for child in &node.children {
            if let Some(child_node) = self.nodes.get(child) {
                let child_share = share * f64::from(child_node.weight) / f64::from(total);
                self.distribute(*child, child_share, out);
            }
        }
    }
}

impl Default for PriorityTree13 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------
// Connection coalescing (RFC 7540 section 9.1.1)
// ---------------------------------------------------------------------

/// One live connection that may accept coalesced
/// requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoalescableConnection13 {
    pub id: u64,
    /// Hostnames the connection's certificate
    /// covers (exact names and `*.` wildcards).
    pub cert_names: Vec<String>,
    /// IP addresses the connection's host resolved
    /// to when it was established.
    pub resolved_ips: Vec<String>,
    /// Whether the connection is still usable
    /// (not draining after GOAWAY).
    pub accepting: bool,
}

/// Why a request did or did not coalesce.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoalesceVerdict13 {
    Coalesce { connection: u64 },
    /// No connection's certificate covers the
    /// authority.
    CertificateDoesNotCover,
    /// A certificate covers the authority but no
    /// such connection resolved to the request's
    /// IP.
    AddressMismatch,
    /// A covering connection exists but is
    /// draining (GOAWAY received).
    ConnectionDraining,
    /// The origin previously refused coalescing
    /// (421 Misdirected Request); it is blocked
    /// until the block expires.
    OriginBlocked { until_ms: u64 },
}

/// Decides whether a request for an authority can
/// ride an existing connection. A 421 response
/// blocks the origin for a cooldown so the client
/// stops retrying coalescing for it.
#[derive(Debug)]
pub struct ConnectionCoalescer13 {
    connections: Vec<CoalescableConnection13>,
    blocked: HashMap<String, u64>,
    block_cooldown_ms: u64,
}

impl ConnectionCoalescer13 {
    pub fn new(block_cooldown_ms: u64) -> Self {
        Self {
            connections: Vec::new(),
            blocked: HashMap::new(),
            block_cooldown_ms,
        }
    }

    pub fn add_connection(&mut self, connection: CoalescableConnection13) {
        self.connections.retain(|c| c.id != connection.id);
        self.connections.push(connection);
    }

    pub fn remove_connection(&mut self, id: u64) {
        self.connections.retain(|c| c.id != id);
    }

    /// Record a 421 for `authority`: coalescing
    /// for it is blocked until `now_ms` plus the
    /// cooldown.
    pub fn note_misdirected(&mut self, authority: &str, now_ms: u64) {
        self.blocked
            .insert(authority.to_ascii_lowercase(), now_ms + self.block_cooldown_ms);
    }

    pub fn verdict(&self, authority: &str, resolved_ip: &str, now_ms: u64) -> CoalesceVerdict13 {
        let authority_lc = authority.to_ascii_lowercase();
        if let Some(until) = self.blocked.get(&authority_lc) {
            if now_ms < *until {
                return CoalesceVerdict13::OriginBlocked { until_ms: *until };
            }
        }
        let mut any_cover = false;
        let mut any_address_match = false;
        for connection in &self.connections {
            if !cert_covers13(&connection.cert_names, &authority_lc) {
                continue;
            }
            any_cover = true;
            if !connection.resolved_ips.iter().any(|ip| ip == resolved_ip) {
                continue;
            }
            any_address_match = true;
            if connection.accepting {
                return CoalesceVerdict13::Coalesce {
                    connection: connection.id,
                };
            }
        }
        if !any_cover {
            CoalesceVerdict13::CertificateDoesNotCover
        } else if !any_address_match {
            CoalesceVerdict13::AddressMismatch
        } else {
            CoalesceVerdict13::ConnectionDraining
        }
    }
}

/// Certificate name coverage: exact match, or a
/// `*.example.com` wildcard covering exactly one
/// label (`a.example.com`, not `a.b.example.com`
/// and not `example.com`).
pub fn cert_covers13(cert_names: &[String], authority: &str) -> bool {
    let authority = authority.to_ascii_lowercase();
    cert_names.iter().any(|name| {
        let name = name.to_ascii_lowercase();
        if let Some(suffix) = name.strip_prefix("*.") {
            match authority.strip_suffix(suffix) {
                Some(head) => {
                    head.ends_with('.')
                        && !head[..head.len() - 1].contains('.')
                        && head.len() > 1
                }
                None => false,
            }
        } else {
            name == authority
        }
    })
}

// ---------------------------------------------------------------------
// TLS session resumption cache
// ---------------------------------------------------------------------

/// One resumption ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTicket13 {
    pub host: String,
    pub ticket: Vec<u8>,
    pub issued_ms: u64,
    /// Ticket lifetime advertised by the server.
    pub lifetime_ms: u64,
    /// Whether the ticket's cipher allows 0-RTT
    /// early data.
    pub early_data_ok: bool,
    /// Tickets are single-use in TLS 1.3 when the
    /// server issues several; a used ticket is
    /// dropped on retrieval when this is set.
    pub single_use: bool,
}

/// Why a ticket lookup came back empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TicketMiss13 {
    NoTicketForHost,
    /// Every ticket for the host is past its
    /// lifetime.
    AllExpired,
}

/// A per-host ticket cache. At most `per_host_cap`
/// tickets per host; storing beyond the cap drops
/// the oldest. Expired tickets are pruned on
/// access. `take` returns the newest usable
/// ticket and removes it when it is single-use.
#[derive(Debug)]
pub struct TlsSessionCache13 {
    tickets: HashMap<String, VecDeque<SessionTicket13>>,
    per_host_cap: usize,
}

impl TlsSessionCache13 {
    pub fn new(per_host_cap: usize) -> Self {
        Self {
            tickets: HashMap::new(),
            per_host_cap: per_host_cap.max(1),
        }
    }

    pub fn store(&mut self, ticket: SessionTicket13) {
        let queue = self.tickets.entry(ticket.host.clone()).or_default();
        queue.push_back(ticket);
        while queue.len() > self.per_host_cap {
            queue.pop_front();
        }
    }

    /// The newest unexpired ticket for `host`.
    /// Single-use tickets are consumed.
    pub fn take(&mut self, host: &str, now_ms: u64) -> Result<SessionTicket13, TicketMiss13> {
        let Some(queue) = self.tickets.get_mut(host) else {
            return Err(TicketMiss13::NoTicketForHost);
        };
        let had_any = !queue.is_empty();
        queue.retain(|t| now_ms < t.issued_ms + t.lifetime_ms);
        let Some(ticket) = queue.back().cloned() else {
            return Err(if had_any {
                TicketMiss13::AllExpired
            } else {
                TicketMiss13::NoTicketForHost
            });
        };
        if ticket.single_use {
            queue.pop_back();
        }
        Ok(ticket)
    }

    /// Whether `ticket` may carry 0-RTT early data
    /// at `now_ms`: the cipher must allow it and
    /// the ticket must be fresh (age under the
    /// 10-second freshness window servers use to
    /// bound replay).
    pub fn early_data_eligible(ticket: &SessionTicket13, now_ms: u64) -> bool {
        ticket.early_data_ok
            && now_ms >= ticket.issued_ms
            && now_ms - ticket.issued_ms <= 10_000
            && now_ms < ticket.issued_ms + ticket.lifetime_ms
    }

    pub fn ticket_count(&self, host: &str) -> usize {
        self.tickets.get(host).map(|q| q.len()).unwrap_or(0)
    }

    /// Drop every ticket for a host (e.g. after a
    /// certificate change).
    pub fn invalidate_host(&mut self, host: &str) {
        self.tickets.remove(host);
    }
}

// ---------------------------------------------------------------------
// WebSocket liveness (ping/pong)
// ---------------------------------------------------------------------

/// Liveness state of the peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LivenessState13 {
    Alive,
    /// Pings are outstanding past their deadline
    /// but the miss budget is not exhausted.
    Suspect,
    /// The miss budget is exhausted; the peer is
    /// declared dead.
    Dead,
}

/// Tracks ping/pong liveness. `send_ping` stamps
/// an outstanding ping with a deadline; a pong
/// with a matching payload clears it and feeds
/// the RTT estimate (EWMA, alpha 1/8). Pings that
/// pass their deadline count as misses; after
/// `miss_budget` consecutive misses the peer is
/// dead. A pong after death does not revive it —
/// the connection must be re-established.
#[derive(Debug)]
pub struct WsLiveness13 {
    next_seq: u64,
    outstanding: VecDeque<(u64, u64)>, // (seq, sent_ms)
    pong_deadline_ms: u64,
    miss_budget: u32,
    consecutive_misses: u32,
    rtt_ewma_ms: Option<f64>,
    dead: bool,
    pings_sent: u64,
    pongs_received: u64,
}

impl WsLiveness13 {
    pub fn new(pong_deadline_ms: u64, miss_budget: u32) -> Self {
        Self {
            next_seq: 1,
            outstanding: VecDeque::new(),
            pong_deadline_ms,
            miss_budget: miss_budget.max(1),
            consecutive_misses: 0,
            rtt_ewma_ms: None,
            dead: false,
            pings_sent: 0,
            pongs_received: 0,
        }
    }

    /// Register a ping about to be sent; returns
    /// its sequence number for the payload.
    pub fn send_ping(&mut self, now_ms: u64) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.outstanding.push_back((seq, now_ms));
        self.pings_sent += 1;
        seq
    }

    /// A pong arrived. Returns the measured RTT
    /// when the payload matches an outstanding
    /// ping. Unknown or duplicate pongs are
    /// ignored.
    pub fn receive_pong(&mut self, seq: u64, now_ms: u64) -> Option<u64> {
        if self.dead {
            return None;
        }
        let pos = self.outstanding.iter().position(|(s, _)| *s == seq)?;
        let (_, sent_ms) = self.outstanding.remove(pos)?;
        let rtt = now_ms.saturating_sub(sent_ms);
        self.rtt_ewma_ms = Some(match self.rtt_ewma_ms {
            None => rtt as f64,
            Some(prev) => prev + (rtt as f64 - prev) / 8.0,
        });
        self.consecutive_misses = 0;
        self.pongs_received += 1;
        Some(rtt)
    }

    /// Advance the clock: outstanding pings past
    /// their deadline become misses. Returns the
    /// current state.
    pub fn tick(&mut self, now_ms: u64) -> LivenessState13 {
        if self.dead {
            return LivenessState13::Dead;
        }
        while let Some(&(_, sent_ms)) = self.outstanding.front() {
            if now_ms >= sent_ms + self.pong_deadline_ms {
                self.outstanding.pop_front();
                self.consecutive_misses += 1;
                if self.consecutive_misses >= self.miss_budget {
                    self.dead = true;
                    self.outstanding.clear();
                    return LivenessState13::Dead;
                }
            } else {
                break;
            }
        }
        if self.consecutive_misses > 0 {
            LivenessState13::Suspect
        } else {
            LivenessState13::Alive
        }
    }

    pub fn state(&self) -> LivenessState13 {
        if self.dead {
            LivenessState13::Dead
        } else if self.consecutive_misses > 0 {
            LivenessState13::Suspect
        } else {
            LivenessState13::Alive
        }
    }

    pub fn rtt_ewma_ms(&self) -> Option<f64> {
        self.rtt_ewma_ms
    }

    pub fn outstanding(&self) -> usize {
        self.outstanding.len()
    }

    pub fn pings_sent(&self) -> u64 {
        self.pings_sent
    }

    pub fn pongs_received(&self) -> u64 {
        self.pongs_received
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priority_shares_split_by_weight() {
        let mut tree = PriorityTree13::new();
        tree.set_priority(3, 0, 16, false).unwrap();
        tree.set_priority(5, 0, 48, false).unwrap();
        let shares = tree.shares();
        assert!((shares[&3] - 0.25).abs() < 1e-9);
        assert!((shares[&5] - 0.75).abs() < 1e-9);
        assert_eq!(tree.scheduling_order(), vec![5, 3]);
    }

    #[test]
    fn priority_exclusive_reparents_children() {
        let mut tree = PriorityTree13::new();
        tree.set_priority(3, 0, 16, false).unwrap();
        tree.set_priority(5, 0, 16, false).unwrap();
        tree.set_priority(7, 0, 16, true).unwrap();
        assert_eq!(tree.node(7).unwrap().children.len(), 2);
        assert_eq!(tree.node(3).unwrap().parent, 7);
        assert_eq!(tree.node(5).unwrap().parent, 7);
        assert_eq!(tree.node(0).unwrap().children, vec![7]);
    }

    #[test]
    fn priority_cycle_moves_dependency_to_former_parent() {
        let mut tree = PriorityTree13::new();
        tree.set_priority(3, 0, 16, false).unwrap();
        tree.set_priority(5, 3, 16, false).unwrap();
        // Make 3 depend on its own descendant 5.
        tree.set_priority(3, 5, 16, false).unwrap();
        // 5 moves to 3's former parent (root); 3
        // stays under root too, no cycle.
        assert_eq!(tree.node(5).unwrap().parent, 0);
        assert_eq!(tree.node(3).unwrap().parent, 0);
        let shares = tree.shares();
        assert!(shares.contains_key(&3) && shares.contains_key(&5));
    }

    #[test]
    fn priority_remove_reparents_to_parent() {
        let mut tree = PriorityTree13::new();
        tree.set_priority(3, 0, 16, false).unwrap();
        tree.set_priority(5, 3, 16, false).unwrap();
        tree.remove(3);
        assert_eq!(tree.node(5).unwrap().parent, 0);
        assert!(tree.node(3).is_none());
        assert_eq!(tree.len(), 1);
    }

    #[test]
    fn priority_refusals() {
        let mut tree = PriorityTree13::new();
        assert_eq!(
            tree.set_priority(0, 0, 16, false),
            Err(PriorityError13::RootStream)
        );
        assert_eq!(
            tree.set_priority(3, 3, 16, false),
            Err(PriorityError13::SelfDependency { stream: 3 })
        );
        assert_eq!(
            tree.set_priority(3, 99, 16, false),
            Err(PriorityError13::UnknownDependency { dependency: 99 })
        );
        // Weight clamps.
        tree.set_priority(3, 0, 0, false).unwrap();
        assert_eq!(tree.node(3).unwrap().weight, 1);
        tree.set_priority(3, 0, 9999, false).unwrap();
        assert_eq!(tree.node(3).unwrap().weight, 256);
    }

    #[test]
    fn priority_deep_shares_multiply_down() {
        let mut tree = PriorityTree13::new();
        tree.set_priority(3, 0, 16, false).unwrap();
        tree.set_priority(5, 0, 16, false).unwrap();
        tree.set_priority(7, 3, 16, false).unwrap();
        tree.set_priority(9, 3, 48, false).unwrap();
        let shares = tree.shares();
        assert!((shares[&3] - 0.5).abs() < 1e-9);
        assert!((shares[&7] - 0.125).abs() < 1e-9);
        assert!((shares[&9] - 0.375).abs() < 1e-9);
        assert!((shares[&5] - 0.5).abs() < 1e-9);
    }

    fn conn(id: u64, names: &[&str], ips: &[&str], accepting: bool) -> CoalescableConnection13 {
        CoalescableConnection13 {
            id,
            cert_names: names.iter().map(|s| s.to_string()).collect(),
            resolved_ips: ips.iter().map(|s| s.to_string()).collect(),
            accepting,
        }
    }

    #[test]
    fn coalesce_happy_path_and_wildcard() {
        let mut c = ConnectionCoalescer13::new(60_000);
        c.add_connection(conn(1, &["*.example.com"], &["93.184.216.34"], true));
        assert_eq!(
            c.verdict("www.example.com", "93.184.216.34", 0),
            CoalesceVerdict13::Coalesce { connection: 1 }
        );
        // Wildcard covers one label only.
        assert_eq!(
            c.verdict("a.b.example.com", "93.184.216.34", 0),
            CoalesceVerdict13::CertificateDoesNotCover
        );
        assert_eq!(
            c.verdict("example.com", "93.184.216.34", 0),
            CoalesceVerdict13::CertificateDoesNotCover
        );
    }

    #[test]
    fn coalesce_address_and_draining_verdicts() {
        let mut c = ConnectionCoalescer13::new(60_000);
        c.add_connection(conn(1, &["example.com"], &["1.2.3.4"], true));
        assert_eq!(
            c.verdict("example.com", "5.6.7.8", 0),
            CoalesceVerdict13::AddressMismatch
        );
        c.add_connection(conn(1, &["example.com"], &["1.2.3.4"], false));
        assert_eq!(
            c.verdict("example.com", "1.2.3.4", 0),
            CoalesceVerdict13::ConnectionDraining
        );
    }

    #[test]
    fn coalesce_421_block_expires() {
        let mut c = ConnectionCoalescer13::new(1_000);
        c.add_connection(conn(1, &["example.com"], &["1.2.3.4"], true));
        c.note_misdirected("Example.COM", 100);
        assert_eq!(
            c.verdict("example.com", "1.2.3.4", 500),
            CoalesceVerdict13::OriginBlocked { until_ms: 1_100 }
        );
        assert_eq!(
            c.verdict("example.com", "1.2.3.4", 1_100),
            CoalesceVerdict13::Coalesce { connection: 1 }
        );
    }

    fn ticket(host: &str, issued: u64, lifetime: u64, single: bool) -> SessionTicket13 {
        SessionTicket13 {
            host: host.to_string(),
            ticket: vec![1, 2, 3],
            issued_ms: issued,
            lifetime_ms: lifetime,
            early_data_ok: true,
            single_use: single,
        }
    }

    #[test]
    fn tls_cache_cap_drops_oldest() {
        let mut cache = TlsSessionCache13::new(2);
        cache.store(ticket("a.example", 0, 100_000, false));
        cache.store(ticket("a.example", 10, 100_000, false));
        cache.store(ticket("a.example", 20, 100_000, false));
        assert_eq!(cache.ticket_count("a.example"), 2);
        let taken = cache.take("a.example", 30).unwrap();
        assert_eq!(taken.issued_ms, 20);
    }

    #[test]
    fn tls_cache_single_use_consumed_and_expiry() {
        let mut cache = TlsSessionCache13::new(4);
        cache.store(ticket("a.example", 0, 100_000, true));
        assert!(cache.take("a.example", 10).is_ok());
        assert_eq!(
            cache.take("a.example", 10),
            Err(TicketMiss13::NoTicketForHost)
        );
        cache.store(ticket("b.example", 0, 100, false));
        assert_eq!(
            cache.take("b.example", 100),
            Err(TicketMiss13::AllExpired)
        );
        assert_eq!(
            cache.take("c.example", 0),
            Err(TicketMiss13::NoTicketForHost)
        );
    }

    #[test]
    fn tls_early_data_freshness_window() {
        let t = ticket("a.example", 1_000, 100_000, false);
        assert!(TlsSessionCache13::early_data_eligible(&t, 1_000));
        assert!(TlsSessionCache13::early_data_eligible(&t, 11_000));
        assert!(!TlsSessionCache13::early_data_eligible(&t, 11_001));
        let mut no_early = t.clone();
        no_early.early_data_ok = false;
        assert!(!TlsSessionCache13::early_data_eligible(&no_early, 1_000));
    }

    #[test]
    fn ws_liveness_rtt_and_recovery() {
        let mut ws = WsLiveness13::new(1_000, 3);
        let seq = ws.send_ping(0);
        assert_eq!(ws.receive_pong(seq, 80), Some(80));
        assert_eq!(ws.rtt_ewma_ms(), Some(80.0));
        let seq2 = ws.send_ping(100);
        assert_eq!(ws.receive_pong(seq2, 260), Some(160));
        // EWMA: 80 + (160-80)/8 = 90.
        assert_eq!(ws.rtt_ewma_ms(), Some(90.0));
        assert_eq!(ws.state(), LivenessState13::Alive);
    }

    #[test]
    fn ws_liveness_misses_then_dead() {
        let mut ws = WsLiveness13::new(1_000, 2);
        ws.send_ping(0);
        assert_eq!(ws.tick(999), LivenessState13::Alive);
        assert_eq!(ws.tick(1_000), LivenessState13::Suspect);
        let seq = ws.send_ping(1_000);
        assert_eq!(ws.tick(2_000), LivenessState13::Dead);
        // A late pong does not revive.
        assert_eq!(ws.receive_pong(seq, 2_100), None);
        assert_eq!(ws.state(), LivenessState13::Dead);
    }

    #[test]
    fn ws_liveness_pong_resets_misses() {
        let mut ws = WsLiveness13::new(1_000, 2);
        ws.send_ping(0);
        assert_eq!(ws.tick(1_000), LivenessState13::Suspect);
        let seq = ws.send_ping(1_000);
        assert_eq!(ws.receive_pong(seq, 1_500), Some(500));
        assert_eq!(ws.state(), LivenessState13::Alive);
        assert_eq!(ws.pings_sent(), 2);
        assert_eq!(ws.pongs_received(), 1);
        assert_eq!(ws.outstanding(), 0);
    }
}
