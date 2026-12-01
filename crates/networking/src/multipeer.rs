//! MultipeerConnectivity: nearby peer discovery and data exchange.
//!
//! Milestone 36. Real MultipeerConnectivity runs over Wi-Fi and
//! Bluetooth radios the VM does not have, so peers meet through a
//! shared in-memory `MultipeerHub` instead: a session advertises
//! itself into the hub, another session browses the hub and
//! invites it, and `send_data` drops bytes into the peer's
//! receive queue. The API shape is the real one: peer IDs, session
//! states, reliable and unreliable delivery modes, and a delegate
//! log of state changes and received data.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

/// One peer, identified by a display name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MCPeerID {
    pub display_name: String,
}

impl MCPeerID {
    pub fn new(display_name: &str) -> Self {
        Self {
            display_name: display_name.to_string(),
        }
    }
}

/// How a peer is connected to this session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MCSessionState {
    NotConnected,
    Connecting,
    Connected,
}

/// Delivery mode for `send_data`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MCSessionSendDataMode {
    Reliable,
    Unreliable,
}

/// One received message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultipeerMessage {
    pub from: MCPeerID,
    pub data: Vec<u8>,
    pub reliable: bool,
}

/// The shared meeting point. Clone it to share one hub between
/// sessions. Advertising registers a peer; browsing lists the
/// peers currently advertising.
#[derive(Debug, Clone, Default)]
pub struct MultipeerHub {
    inner: Arc<Mutex<HubState>>,
}

#[derive(Debug, Default)]
struct HubState {
    advertising: HashMap<MCPeerID, ()>,
    /// Per-peer inbox: messages waiting for that peer.
    inboxes: HashMap<MCPeerID, VecDeque<MultipeerMessage>>,
}

impl MultipeerHub {
    pub fn new() -> Self {
        Self::default()
    }

    fn advertise(&self, peer: &MCPeerID) {
        let mut state = self.inner.lock().unwrap();
        state.advertising.insert(peer.clone(), ());
        state.inboxes.entry(peer.clone()).or_default();
    }

    fn stop_advertising(&self, peer: &MCPeerID) {
        self.inner.lock().unwrap().advertising.remove(peer);
    }

    fn advertised_peers(&self) -> Vec<MCPeerID> {
        self.inner
            .lock()
            .unwrap()
            .advertising
            .keys()
            .cloned()
            .collect()
    }

    fn deliver(&self, to: &MCPeerID, message: MultipeerMessage) {
        self.inner
            .lock()
            .unwrap()
            .inboxes
            .entry(to.clone())
            .or_default()
            .push_back(message);
    }

    fn drain_inbox(&self, peer: &MCPeerID) -> Vec<MultipeerMessage> {
        self.inner
            .lock()
            .unwrap()
            .inboxes
            .get_mut(peer)
            .map(|q| q.drain(..).collect())
            .unwrap_or_default()
    }
}

/// One multipeer session. The session owns no threads: the
/// caller drives it with `browse`, `invite`, and `drain_received`.
pub struct MCSession {
    hub: MultipeerHub,
    peer: MCPeerID,
    peers: HashMap<MCPeerID, MCSessionState>,
    /// Delegate log: state changes and received data, in order.
    pub log: Vec<String>,
}

impl MCSession {
    pub fn new(hub: MultipeerHub, peer: MCPeerID) -> Self {
        Self {
            hub,
            peer,
            peers: HashMap::new(),
            log: Vec::new(),
        }
    }

    pub fn peer_id(&self) -> &MCPeerID {
        &self.peer
    }

    /// Start advertising this peer into the hub.
    pub fn start_advertising(&mut self) {
        self.hub.advertise(&self.peer);
        self.log.push(format!("advertising {}", self.peer.display_name));
    }

    pub fn stop_advertising(&mut self) {
        self.hub.stop_advertising(&self.peer);
        self.log
            .push(format!("stopped advertising {}", self.peer.display_name));
    }

    /// List the peers currently advertising, not counting self.
    pub fn browse(&self) -> Vec<MCPeerID> {
        self.hub
            .advertised_peers()
            .into_iter()
            .filter(|p| p != &self.peer)
            .collect()
    }

    /// Invite a peer. The invite lands at once in this model:
    /// the peer moves to Connected and the log records it.
    pub fn invite(&mut self, peer: &MCPeerID) -> bool {
        if !self.hub.advertised_peers().contains(peer) {
            return false;
        }
        self.peers
            .insert(peer.clone(), MCSessionState::Connecting);
        self.log
            .push(format!("inviting {}", peer.display_name));
        self.peers
            .insert(peer.clone(), MCSessionState::Connected);
        self.log
            .push(format!("connected {}", peer.display_name));
        true
    }

    /// Accept an invite from a peer that invited this session.
    /// In this model an invite is already connected on the
    /// inviter's side; accepting records the connection here.
    pub fn accept_invite(&mut self, peer: &MCPeerID) {
        self.peers
            .insert(peer.clone(), MCSessionState::Connected);
        self.log
            .push(format!("accepted invite from {}", peer.display_name));
    }

    pub fn state(&self, peer: &MCPeerID) -> MCSessionState {
        self.peers
            .get(peer)
            .copied()
            .unwrap_or(MCSessionState::NotConnected)
    }

    pub fn connected_peers(&self) -> Vec<MCPeerID> {
        self.peers
            .iter()
            .filter(|(_, s)| **s == MCSessionState::Connected)
            .map(|(p, _)| p.clone())
            .collect()
    }

    /// Send data to connected peers. Returns the peers it reached.
    /// Unreliable mode still delivers here; the mode is recorded
    /// on the message, since there is no radio to drop packets.
    pub fn send_data(
        &mut self,
        data: &[u8],
        peers: &[MCPeerID],
        mode: MCSessionSendDataMode,
    ) -> Vec<MCPeerID> {
        let mut reached = Vec::new();
        for peer in peers {
            if self.state(peer) != MCSessionState::Connected {
                continue;
            }
            self.hub.deliver(
                peer,
                MultipeerMessage {
                    from: self.peer.clone(),
                    data: data.to_vec(),
                    reliable: mode == MCSessionSendDataMode::Reliable,
                },
            );
            reached.push(peer.clone());
        }
        self.log.push(format!(
            "sent {} bytes to {} peers ({mode:?})",
            data.len(),
            reached.len()
        ));
        reached
    }

    /// Drain received messages. Each one is also logged.
    pub fn drain_received(&mut self) -> Vec<MultipeerMessage> {
        let messages = self.hub.drain_inbox(&self.peer);
        for m in &messages {
            self.log.push(format!(
                "received {} bytes from {}",
                m.data.len(),
                m.from.display_name
            ));
        }
        messages
    }

    pub fn disconnect(&mut self, peer: &MCPeerID) {
        if self.peers.remove(peer).is_some() {
            self.log
                .push(format!("disconnected {}", peer.display_name));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_connects_and_data_flows_both_ways() {
        let hub = MultipeerHub::new();
        let alice = MCPeerID::new("Alice");
        let bob = MCPeerID::new("Bob");
        let mut alice_session = MCSession::new(hub.clone(), alice.clone());
        let mut bob_session = MCSession::new(hub.clone(), bob.clone());
        alice_session.start_advertising();
        bob_session.start_advertising();
        assert_eq!(bob_session.browse(), vec![alice.clone()]);
        assert!(bob_session.invite(&alice));
        assert_eq!(bob_session.state(&alice), MCSessionState::Connected);
        alice_session.accept_invite(&bob);
        let reached = bob_session.send_data(
            b"hello",
            &[alice.clone()],
            MCSessionSendDataMode::Reliable,
        );
        assert_eq!(reached, vec![alice.clone()]);
        let received = alice_session.drain_received();
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].from, bob);
        assert_eq!(received[0].data, b"hello");
        assert!(received[0].reliable);
        let back = alice_session.send_data(
            b"hi",
            &[bob.clone()],
            MCSessionSendDataMode::Unreliable,
        );
        assert_eq!(back, vec![bob.clone()]);
        let reply = bob_session.drain_received();
        assert_eq!(reply.len(), 1);
        assert_eq!(reply[0].data, b"hi");
        assert!(!reply[0].reliable);
    }

    #[test]
    fn invite_to_a_peer_that_is_not_advertising_fails() {
        let hub = MultipeerHub::new();
        let mut session = MCSession::new(hub, MCPeerID::new("Alice"));
        let ghost = MCPeerID::new("Ghost");
        assert!(!session.invite(&ghost));
        assert_eq!(session.state(&ghost), MCSessionState::NotConnected);
        assert!(session
            .send_data(b"x", &[ghost], MCSessionSendDataMode::Reliable)
            .is_empty());
    }

    #[test]
    fn stop_advertising_removes_the_peer_from_browsing() {
        let hub = MultipeerHub::new();
        let mut alice = MCSession::new(hub.clone(), MCPeerID::new("Alice"));
        let bob = MCSession::new(hub.clone(), MCPeerID::new("Bob"));
        alice.start_advertising();
        assert_eq!(bob.browse().len(), 1);
        alice.stop_advertising();
        assert!(bob.browse().is_empty());
    }

    #[test]
    fn disconnect_drops_the_connection() {
        let hub = MultipeerHub::new();
        let mut a = MCSession::new(hub.clone(), MCPeerID::new("A"));
        let mut b = MCSession::new(hub.clone(), MCPeerID::new("B"));
        a.start_advertising();
        b.start_advertising();
        assert!(b.invite(&a.peer_id().clone()));
        b.disconnect(&a.peer_id().clone());
        assert_eq!(b.state(&a.peer_id().clone()), MCSessionState::NotConnected);
        assert!(b.connected_peers().is_empty());
    }
}
