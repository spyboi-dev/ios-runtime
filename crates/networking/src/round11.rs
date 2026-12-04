//! Networking round 11 (Milestone 104): `QpackTable11`,
//! the HTTP/3 QPACK dynamic table (entries sized as
//! name + value + 32, oldest-first eviction under the
//! capacity, eviction stopping at entries an
//! unacknowledged header block still references, and
//! blocked-stream accounting against the required insert
//! count); `TicketRotator11`, TLS session-ticket
//! rotation (overlap windows between ticket generations,
//! single-use tickets with replay refusal, and the
//! obfuscated ticket-age check); `WsReassembler11`,
//! WebSocket message reassembly (fragmented text and
//! binary messages, control frames interleaved
//! mid-message, UTF-8 validated across fragment
//! boundaries at completion); and `ConnPool11`, a
//! per-host connection pool with idle reaping that
//! evicts from the host holding the most idle
//! connections when the global cap is reached.

use std::collections::{BTreeMap, VecDeque};

// ---------------------------------------------------------------------
// QPACK dynamic table
// ---------------------------------------------------------------------

/// One dynamic-table entry. `insert_count` is the
/// 1-based sequence number of its insertion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QpackEntry11 {
    pub name: String,
    pub value: String,
    pub insert_count: u64,
}

impl QpackEntry11 {
    pub fn size11(&self) -> usize {
        self.name.len() + self.value.len() + 32
    }
}

/// What an insertion did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QpackInsert11 {
    /// Inserted; carries the evicted entries, oldest
    /// first.
    Inserted { evicted: Vec<QpackEntry11> },
    /// The same name/value pair is already present;
    /// nothing changed.
    Duplicate { insert_count: u64 },
    /// The entry alone exceeds capacity, or eviction
    /// cannot free enough room because unacknowledged
    /// header blocks still reference the oldest entries.
    Refused { reason: String },
}

/// The QPACK dynamic table (RFC 9204 section 4.2).
#[derive(Debug)]
pub struct QpackTable11 {
    capacity: usize,
    entries: VecDeque<QpackEntry11>,
    used: usize,
    insert_count: u64,
    known_received: u64,
    /// Lowest insert count referenced by a header block
    /// the peer has not acknowledged yet. Entries at or
    /// above this count cannot be evicted.
    min_referenced: Option<u64>,
    evicted_total: u64,
}

impl QpackTable11 {
    pub fn new11(capacity: usize) -> Self {
        Self {
            capacity,
            entries: VecDeque::new(),
            used: 0,
            insert_count: 0,
            known_received: 0,
            min_referenced: None,
            evicted_total: 0,
        }
    }

    pub fn capacity11(&self) -> usize {
        self.capacity
    }

    pub fn used11(&self) -> usize {
        self.used
    }

    pub fn insert_count11(&self) -> u64 {
        self.insert_count
    }

    pub fn evicted_total11(&self) -> u64 {
        self.evicted_total
    }

    pub fn len11(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty11(&self) -> bool {
        self.entries.is_empty()
    }

    /// Reduce (or grow) the capacity. Reducing evicts
    /// oldest-first down to the new capacity, stopping
    /// at protected entries; the returned count is how
    /// many entries were evicted. If protected entries
    /// keep the table above capacity, the table stays
    /// over capacity until acknowledgements arrive.
    pub fn set_capacity11(&mut self, capacity: usize) -> usize {
        self.capacity = capacity;
        self.evict_to11(self.capacity)
    }

    fn evict_to11(&mut self, target: usize) -> usize {
        let mut evicted = 0;
        while self.used > target {
            let Some(front) = self.entries.front() else {
                break;
            };
            if let Some(min_ref) = self.min_referenced {
                if front.insert_count >= min_ref {
                    break;
                }
            }
            let entry = self.entries.pop_front().unwrap();
            self.used -= entry.size11();
            self.evicted_total += 1;
            evicted += 1;
        }
        evicted
    }

    /// Insert a name/value pair. Evicts oldest entries
    /// until the new entry fits; refuses when the entry
    /// alone exceeds capacity or when protected entries
    /// block eviction.
    pub fn insert11(&mut self, name: &str, value: &str) -> QpackInsert11 {
        if let Some(existing) = self
            .entries
            .iter()
            .find(|e| e.name == name && e.value == value)
        {
            return QpackInsert11::Duplicate {
                insert_count: existing.insert_count,
            };
        }
        let size = name.len() + value.len() + 32;
        if size > self.capacity {
            return QpackInsert11::Refused {
                reason: format!(
                    "entry size {size} exceeds capacity {}",
                    self.capacity
                ),
            };
        }
        // Work out how much room eviction can make
        // before evicting anything: a refused insert
        // must leave the table untouched.
        let mut freeable = 0usize;
        for entry in &self.entries {
            if self.used - freeable + size <= self.capacity {
                break;
            }
            if let Some(min_ref) = self.min_referenced {
                if entry.insert_count >= min_ref {
                    break;
                }
            }
            freeable += entry.size11();
        }
        if self.used - freeable + size > self.capacity {
            return QpackInsert11::Refused {
                reason: "eviction blocked by unacknowledged references".into(),
            };
        }
        let mut evicted = Vec::new();
        while self.used + size > self.capacity {
            let entry = self.entries.pop_front().unwrap();
            self.used -= entry.size11();
            self.evicted_total += 1;
            evicted.push(entry);
        }
        self.insert_count += 1;
        self.entries.push_back(QpackEntry11 {
            name: name.to_string(),
            value: value.to_string(),
            insert_count: self.insert_count,
        });
        self.used += size;
        QpackInsert11::Inserted { evicted }
    }

    /// Look an entry up by absolute insert count.
    pub fn get11(&self, insert_count: u64) -> Option<&QpackEntry11> {
        self.entries
            .iter()
            .find(|e| e.insert_count == insert_count)
    }

    /// Relative index 0 is the newest entry.
    pub fn relative11(&self, index: usize) -> Option<&QpackEntry11> {
        self.entries.get(self.entries.len().checked_sub(1 + index)?)
    }

    /// Record that a header block referencing entries
    /// from `lowest_insert_count` upward is in flight.
    pub fn reference11(&mut self, lowest_insert_count: u64) {
        self.min_referenced = Some(match self.min_referenced {
            Some(current) => current.min(lowest_insert_count),
            None => lowest_insert_count,
        });
    }

    /// Acknowledge header blocks up to `insert_count`:
    /// entries up to that count are known received, and
    /// the eviction floor moves past them.
    pub fn acknowledge11(&mut self, insert_count: u64) {
        self.known_received = self.known_received.max(insert_count);
        if let Some(min_ref) = self.min_referenced {
            if min_ref <= insert_count {
                self.min_referenced = None;
            }
        }
        self.evict_to11(self.capacity);
    }

    /// A header block whose required insert count is
    /// above the table's insert count is blocked until
    /// the missing inserts arrive (RFC 9204 2.1.2).
    pub fn is_blocked11(&self, required_insert_count: u64) -> bool {
        required_insert_count > self.insert_count
    }

    pub fn known_received11(&self) -> u64 {
        self.known_received
    }
}

// ---------------------------------------------------------------------
// TLS session ticket rotation
// ---------------------------------------------------------------------

/// One issued session ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTicket11 {
    pub id: u64,
    pub issued_at: i64,
    pub lifetime: i64,
    pub max_early_data: u32,
    /// Random offset added to the ticket age on the
    /// wire (RFC 8446 4.2.11.1).
    pub age_add: u32,
    pub used: bool,
}

/// Why a presented ticket was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TicketRefusal11 {
    Unknown,
    Expired,
    Replayed,
    AgeMismatch,
}

/// Rotates session tickets: a new generation every
/// `rotation_interval`, the previous generation staying
/// valid for an overlap window after rotation.
#[derive(Debug)]
pub struct TicketRotator11 {
    rotation_interval: i64,
    overlap: i64,
    lifetime: i64,
    next_id: u64,
    generation_start: i64,
    previous_generation_start: i64,
    tickets: BTreeMap<u64, SessionTicket11>,
    issued_total: u64,
    replay_refusals: u64,
}

impl TicketRotator11 {
    pub fn new11(
        rotation_interval: i64,
        overlap: i64,
        lifetime: i64,
        now: i64,
    ) -> Self {
        Self {
            rotation_interval: rotation_interval.max(1),
            overlap: overlap.max(0),
            lifetime: lifetime.max(1),
            next_id: 1,
            generation_start: now,
            previous_generation_start: now,
            tickets: BTreeMap::new(),
            issued_total: 0,
            replay_refusals: 0,
        }
    }

    /// Issue a ticket under the current generation,
    /// rotating first when the generation is stale.
    /// `age_add` is caller-supplied randomness.
    pub fn issue11(
        &mut self,
        now: i64,
        max_early_data: u32,
        age_add: u32,
    ) -> SessionTicket11 {
        if now >= self.generation_start + self.rotation_interval {
            // The outgoing generation stays valid for
            // the overlap window; tickets from the
            // generation before it are dropped.
            self.previous_generation_start = self.generation_start;
            self.generation_start = now;
            let cutoff = self.previous_generation_start;
            self.tickets.retain(|_, t| t.issued_at >= cutoff);
        }
        let ticket = SessionTicket11 {
            id: self.next_id,
            issued_at: now,
            lifetime: self.lifetime,
            max_early_data,
            age_add,
            used: false,
        };
        self.next_id += 1;
        self.issued_total += 1;
        self.tickets.insert(ticket.id, ticket.clone());
        ticket
    }

    /// The obfuscated age a client presents for a
    /// ticket: true age in ms plus `age_add`, mod 2^32.
    pub fn obfuscated_age11(ticket: &SessionTicket11, now: i64) -> u32 {
        let age_ms = ((now - ticket.issued_at).max(0) as u64).saturating_mul(1000);
        (age_ms as u32).wrapping_add(ticket.age_add)
    }

    /// Validate and consume a presented ticket. A
    /// ticket is single-use: presenting it twice is a
    /// replay. The presented obfuscated age must
    /// deobfuscate to within `tolerance_ms` of the true
    /// age (the RFC's 10-second freshness check uses a
    /// window; the tolerance here is the caller's).
    pub fn present11(
        &mut self,
        id: u64,
        obfuscated_age: u32,
        now: i64,
        tolerance_ms: i64,
    ) -> Result<SessionTicket11, TicketRefusal11> {
        let Some(ticket) = self.tickets.get_mut(&id) else {
            return Err(TicketRefusal11::Unknown);
        };
        if ticket.used {
            self.replay_refusals += 1;
            return Err(TicketRefusal11::Replayed);
        }
        if now > ticket.issued_at + ticket.lifetime {
            return Err(TicketRefusal11::Expired);
        }
        // Previous-generation tickets stop validating
        // once the overlap window after rotation ends.
        if ticket.issued_at < self.generation_start
            && now > self.generation_start + self.overlap
        {
            return Err(TicketRefusal11::Expired);
        }
        let true_age_ms = (now - ticket.issued_at).max(0) * 1000;
        let presented_age_ms = obfuscated_age.wrapping_sub(ticket.age_add) as i64;
        if (presented_age_ms - true_age_ms).abs() > tolerance_ms.max(0) {
            return Err(TicketRefusal11::AgeMismatch);
        }
        ticket.used = true;
        Ok(ticket.clone())
    }

    pub fn live_tickets11(&self, now: i64) -> usize {
        self.tickets
            .values()
            .filter(|t| !t.used && now <= t.issued_at + t.lifetime)
            .count()
    }

    pub fn issued_total11(&self) -> u64 {
        self.issued_total
    }

    pub fn replay_refusals11(&self) -> u64 {
        self.replay_refusals
    }
}

// ---------------------------------------------------------------------
// WebSocket reassembly
// ---------------------------------------------------------------------

/// WebSocket frame opcodes (RFC 6455 section 5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsOpcode11 {
    Continuation,
    Text,
    Binary,
    Close,
    Ping,
    Pong,
}

impl WsOpcode11 {
    pub fn is_control11(&self) -> bool {
        matches!(self, WsOpcode11::Close | WsOpcode11::Ping | WsOpcode11::Pong)
    }
}

/// One received frame. `rsv` carries the RSV1-3 bits.
#[derive(Debug, Clone)]
pub struct WsFrame11 {
    pub fin: bool,
    pub opcode: WsOpcode11,
    pub rsv: u8,
    pub payload: Vec<u8>,
}

/// A completed message or an immediate control event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsEvent11 {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close(Option<u16>),
}

/// Why a frame was refused; every refusal is a
/// protocol error the peer must be failed for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsError11 {
    ReservedBits,
    ContinuationWithoutStart,
    DataFrameMidMessage,
    FragmentedControl,
    ControlTooLarge,
    MessageTooLarge,
    InvalidUtf8,
    InvalidCloseCode,
}

/// Reassembles fragmented WebSocket messages. Control
/// frames may arrive between fragments and are reported
/// immediately; a close frame abandons any partial
/// message.
#[derive(Debug)]
pub struct WsReassembler11 {
    max_message: usize,
    partial: Option<(bool, Vec<u8>)>, // (is_text, bytes)
    messages: u64,
    control_frames: u64,
}

impl WsReassembler11 {
    pub fn new11(max_message: usize) -> Self {
        Self {
            max_message,
            partial: None,
            messages: 0,
            control_frames: 0,
        }
    }

    pub fn messages11(&self) -> u64 {
        self.messages
    }

    pub fn control_frames11(&self) -> u64 {
        self.control_frames
    }

    pub fn in_message11(&self) -> bool {
        self.partial.is_some()
    }

    pub fn feed11(&mut self, frame: WsFrame11) -> Result<Option<WsEvent11>, WsError11> {
        if frame.rsv != 0 {
            return Err(WsError11::ReservedBits);
        }
        if frame.opcode.is_control11() {
            if !frame.fin {
                return Err(WsError11::FragmentedControl);
            }
            if frame.payload.len() > 125 {
                return Err(WsError11::ControlTooLarge);
            }
            self.control_frames += 1;
            return Ok(Some(match frame.opcode {
                WsOpcode11::Ping => WsEvent11::Ping(frame.payload),
                WsOpcode11::Pong => WsEvent11::Pong(frame.payload),
                WsOpcode11::Close => {
                    self.partial = None;
                    let code = if frame.payload.len() >= 2 {
                        let code =
                            u16::from_be_bytes([frame.payload[0], frame.payload[1]]);
                        if !valid_close_code11(code) {
                            return Err(WsError11::InvalidCloseCode);
                        }
                        Some(code)
                    } else if frame.payload.len() == 1 {
                        return Err(WsError11::InvalidCloseCode);
                    } else {
                        None
                    };
                    WsEvent11::Close(code)
                }
                _ => unreachable!(),
            }));
        }
        match frame.opcode {
            WsOpcode11::Continuation => {
                let Some((is_text, bytes)) = &mut self.partial else {
                    return Err(WsError11::ContinuationWithoutStart);
                };
                bytes.extend_from_slice(&frame.payload);
                if bytes.len() > self.max_message {
                    self.partial = None;
                    return Err(WsError11::MessageTooLarge);
                }
                if frame.fin {
                    let (is_text, bytes) = (*is_text, std::mem::take(bytes));
                    self.partial = None;
                    self.messages += 1;
                    Ok(Some(finish_message11(is_text, bytes)?))
                } else {
                    Ok(None)
                }
            }
            WsOpcode11::Text | WsOpcode11::Binary => {
                if self.partial.is_some() {
                    return Err(WsError11::DataFrameMidMessage);
                }
                if frame.payload.len() > self.max_message {
                    return Err(WsError11::MessageTooLarge);
                }
                if frame.fin {
                    self.messages += 1;
                    Ok(Some(finish_message11(
                        frame.opcode == WsOpcode11::Text,
                        frame.payload,
                    )?))
                } else {
                    self.partial =
                        Some((frame.opcode == WsOpcode11::Text, frame.payload));
                    Ok(None)
                }
            }
            _ => unreachable!(),
        }
    }
}

fn finish_message11(is_text: bool, bytes: Vec<u8>) -> Result<WsEvent11, WsError11> {
    if is_text {
        String::from_utf8(bytes)
            .map(WsEvent11::Text)
            .map_err(|_| WsError11::InvalidUtf8)
    } else {
        Ok(WsEvent11::Binary(bytes))
    }
}

/// Close codes that may appear on the wire (RFC 6455
/// 7.4): 1000-1014 except 1004/1005/1006, and
/// 3000-4999.
pub fn valid_close_code11(code: u16) -> bool {
    (1000..=1014).contains(&code) && !matches!(code, 1004 | 1005 | 1006)
        || (3000..=4999).contains(&code)
}

// ---------------------------------------------------------------------
// Connection pool
// ---------------------------------------------------------------------

/// One pooled connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PooledConn11 {
    pub id: u64,
    pub host: String,
    pub idle_since: i64,
}

/// A per-host connection pool. Idle connections are
/// reaped after `idle_timeout`; when the global cap is
/// reached, the eviction victim comes from the host
/// holding the most idle connections (ties broken by
/// the oldest idle connection), so one busy host
/// cannot starve the others.
#[derive(Debug)]
pub struct ConnPool11 {
    max_per_host: usize,
    max_total: usize,
    idle_timeout: i64,
    idle: BTreeMap<String, VecDeque<PooledConn11>>,
    in_use: BTreeMap<u64, String>,
    next_id: u64,
    created: u64,
    reused: u64,
    reaped: u64,
    evicted: u64,
}

impl ConnPool11 {
    pub fn new11(max_per_host: usize, max_total: usize, idle_timeout: i64) -> Self {
        Self {
            max_per_host: max_per_host.max(1),
            max_total: max_total.max(1),
            idle_timeout: idle_timeout.max(0),
            idle: BTreeMap::new(),
            in_use: BTreeMap::new(),
            next_id: 1,
            created: 0,
            reused: 0,
            reaped: 0,
            evicted: 0,
        }
    }

    fn total_idle11(&self) -> usize {
        self.idle.values().map(|q| q.len()).sum()
    }

    /// Acquire a connection to `host`: reuse the most
    /// recently returned idle one, else create. Returns
    /// the connection id and whether it was reused.
    pub fn acquire11(&mut self, host: &str, now: i64) -> (u64, bool) {
        self.reap11(now);
        if let Some(queue) = self.idle.get_mut(host) {
            if let Some(conn) = queue.pop_back() {
                self.in_use.insert(conn.id, host.to_string());
                self.reused += 1;
                return (conn.id, true);
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        self.created += 1;
        self.in_use.insert(id, host.to_string());
        (id, false)
    }

    /// Return a connection to the pool. Excess idle
    /// connections (per-host or global) are evicted:
    /// per-host overflow drops the returned connection's
    /// host's oldest idle; global overflow drops from
    /// the host with the most idle connections.
    pub fn release11(&mut self, id: u64, now: i64) {
        let Some(host) = self.in_use.remove(&id) else {
            return;
        };
        let queue = self.idle.entry(host.clone()).or_default();
        queue.push_back(PooledConn11 {
            id,
            host: host.clone(),
            idle_since: now,
        });
        while self.idle[&host].len() > self.max_per_host {
            self.idle.get_mut(&host).unwrap().pop_front();
            self.evicted += 1;
        }
        while self.total_idle11() > self.max_total {
            // Host with the most idle connections; ties
            // go to the host whose oldest idle connection
            // is oldest.
            let victim_host = self
                .idle
                .iter()
                .filter(|(_, q)| !q.is_empty())
                .max_by(|(ha, qa), (hb, qb)| {
                    qa.len()
                        .cmp(&qb.len())
                        .then(qb.front().unwrap().idle_since.cmp(&qa.front().unwrap().idle_since))
                        .then(hb.cmp(ha))
                })
                .map(|(h, _)| h.clone());
            let Some(victim_host) = victim_host else {
                break;
            };
            self.idle.get_mut(&victim_host).unwrap().pop_front();
            self.evicted += 1;
        }
    }

    /// Reap connections idle past the timeout. Returns
    /// the reaped connection ids.
    pub fn reap11(&mut self, now: i64) -> Vec<u64> {
        let mut reaped = Vec::new();
        for queue in self.idle.values_mut() {
            while let Some(front) = queue.front() {
                if now - front.idle_since > self.idle_timeout {
                    reaped.push(queue.pop_front().unwrap().id);
                } else {
                    break;
                }
            }
        }
        self.reaped += reaped.len() as u64;
        reaped
    }

    pub fn idle_count11(&self, host: &str) -> usize {
        self.idle.get(host).map(|q| q.len()).unwrap_or(0)
    }

    pub fn in_use_count11(&self) -> usize {
        self.in_use.len()
    }

    pub fn created11(&self) -> u64 {
        self.created
    }

    pub fn reused11(&self) -> u64 {
        self.reused
    }

    pub fn reaped11(&self) -> u64 {
        self.reaped
    }

    pub fn evicted11(&self) -> u64 {
        self.evicted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry_size(name: &str, value: &str) -> usize {
        name.len() + value.len() + 32
    }

    #[test]
    fn qpack_insert_evicts_oldest_first() {
        // Capacity fits exactly two 40-byte entries.
        let mut table = QpackTable11::new11(80);
        assert!(matches!(
            table.insert11("a", "1234567"),
            QpackInsert11::Inserted { evicted } if evicted.is_empty()
        ));
        table.insert11("b", "1234567");
        assert_eq!(table.used11(), 80);
        let outcome = table.insert11("c", "1234567");
        match outcome {
            QpackInsert11::Inserted { evicted } => {
                assert_eq!(evicted.len(), 1);
                assert_eq!(evicted[0].name, "a");
            }
            other => panic!("expected insert, got {other:?}"),
        }
        assert_eq!(table.insert_count11(), 3);
        assert_eq!(table.relative11(0).unwrap().name, "c");
        assert_eq!(table.relative11(1).unwrap().name, "b");
        assert!(table.get11(1).is_none());
        assert_eq!(table.evicted_total11(), 1);
    }

    #[test]
    fn qpack_duplicate_and_oversize() {
        let mut table = QpackTable11::new11(64);
        table.insert11("x", "y");
        assert_eq!(
            table.insert11("x", "y"),
            QpackInsert11::Duplicate { insert_count: 1 }
        );
        assert_eq!(table.len11(), 1);
        let big = "v".repeat(100);
        assert!(matches!(
            table.insert11("big", &big),
            QpackInsert11::Refused { .. }
        ));
        assert_eq!(table.len11(), 1);
        assert_eq!(entry_size("x", "y"), table.used11());
    }

    #[test]
    fn qpack_eviction_blocked_by_references() {
        let mut table = QpackTable11::new11(80);
        table.insert11("a", "1234567");
        table.insert11("b", "1234567");
        // A header block in flight references from
        // insert count 1: nothing may be evicted.
        table.reference11(1);
        assert!(matches!(
            table.insert11("c", "1234567"),
            QpackInsert11::Refused { .. }
        ));
        // The refused insert left the table untouched.
        assert_eq!(table.len11(), 2);
        assert_eq!(table.insert_count11(), 2);
        // Acknowledging past the reference frees it.
        table.acknowledge11(2);
        assert!(matches!(
            table.insert11("c", "1234567"),
            QpackInsert11::Inserted { .. }
        ));
        assert_eq!(table.known_received11(), 2);
    }

    #[test]
    fn qpack_capacity_reduction_and_blocked_streams() {
        let mut table = QpackTable11::new11(200);
        for name in ["a", "b", "c", "d"] {
            table.insert11(name, "1234567");
        }
        assert_eq!(table.set_capacity11(80), 2);
        assert_eq!(table.used11(), 80);
        assert!(table.is_blocked11(5));
        assert!(!table.is_blocked11(4));
        table.insert11("e", "1234567");
        assert!(!table.is_blocked11(5));
    }

    #[test]
    fn tickets_rotate_with_overlap_and_single_use() {
        let mut rotator = TicketRotator11::new11(100, 50, 1000, 0);
        let first = rotator.issue11(0, 1024, 7);
        let second = rotator.issue11(10, 1024, 9);
        // Presenting the first ticket consumes it.
        let age = TicketRotator11::obfuscated_age11(&first, 20);
        let presented = rotator.present11(first.id, age, 20, 10_000).unwrap();
        assert_eq!(presented.max_early_data, 1024);
        // Replay refused.
        assert_eq!(
            rotator.present11(first.id, age, 21, 10_000),
            Err(TicketRefusal11::Replayed)
        );
        assert_eq!(rotator.replay_refusals11(), 1);
        // Rotation at t=100 keeps the t=10 ticket inside
        // the 50s overlap; it still validates.
        let third = rotator.issue11(100, 0, 3);
        assert_ne!(third.id, second.id);
        let age2 = TicketRotator11::obfuscated_age11(&second, 110);
        assert!(rotator.present11(second.id, age2, 110, 10_000).is_ok());
        // After the next rotation at t=200 the t=10
        // ticket is past the overlap and unknown.
        rotator.issue11(200, 0, 3);
        assert_eq!(
            rotator.present11(second.id, age2, 210, 10_000),
            Err(TicketRefusal11::Unknown)
        );
        assert_eq!(rotator.issued_total11(), 4);
    }

    #[test]
    fn ticket_age_and_expiry_checks() {
        let mut rotator = TicketRotator11::new11(10_000, 0, 60, 0);
        let ticket = rotator.issue11(0, 0, 1000);
        // Wrong age_add deobfuscation: present an age
        // 60s too large.
        let bad_age = TicketRotator11::obfuscated_age11(&ticket, 30) + 60_000;
        assert_eq!(
            rotator.present11(ticket.id, bad_age, 30, 10_000),
            Err(TicketRefusal11::AgeMismatch)
        );
        // A failed age check does not consume the ticket.
        let good_age = TicketRotator11::obfuscated_age11(&ticket, 61);
        assert_eq!(
            rotator.present11(ticket.id, good_age, 61, 10_000),
            Err(TicketRefusal11::Expired)
        );
        assert_eq!(rotator.live_tickets11(61), 0);
        assert_eq!(rotator.live_tickets11(30), 1);
    }

    fn frame(fin: bool, opcode: WsOpcode11, payload: &[u8]) -> WsFrame11 {
        WsFrame11 {
            fin,
            opcode,
            rsv: 0,
            payload: payload.to_vec(),
        }
    }

    #[test]
    fn websocket_fragmented_text_with_interleaved_ping() {
        let mut ws = WsReassembler11::new11(1024);
        assert_eq!(ws.feed11(frame(false, WsOpcode11::Text, b"hel")).unwrap(), None);
        // A ping between fragments is answered at once.
        assert_eq!(
            ws.feed11(frame(true, WsOpcode11::Ping, b"hb")).unwrap(),
            Some(WsEvent11::Ping(b"hb".to_vec()))
        );
        assert!(ws.in_message11());
        assert_eq!(
            ws.feed11(frame(true, WsOpcode11::Continuation, b"lo")).unwrap(),
            Some(WsEvent11::Text("hello".into()))
        );
        assert_eq!(ws.messages11(), 1);
        assert_eq!(ws.control_frames11(), 1);
    }

    #[test]
    fn websocket_utf8_split_across_fragments() {
        let mut ws = WsReassembler11::new11(1024);
        let text = "héllo"; // é is two bytes
        let bytes = text.as_bytes();
        ws.feed11(frame(false, WsOpcode11::Text, &bytes[..2])).unwrap();
        let event = ws
            .feed11(frame(true, WsOpcode11::Continuation, &bytes[2..]))
            .unwrap();
        assert_eq!(event, Some(WsEvent11::Text(text.into())));
        // Invalid UTF-8 at completion is refused.
        ws.feed11(frame(false, WsOpcode11::Text, &[0xff])).unwrap();
        assert_eq!(
            ws.feed11(frame(true, WsOpcode11::Continuation, b"")),
            Err(WsError11::InvalidUtf8)
        );
    }

    #[test]
    fn websocket_protocol_refusals() {
        let mut ws = WsReassembler11::new11(8);
        assert_eq!(
            ws.feed11(frame(true, WsOpcode11::Continuation, b"x")),
            Err(WsError11::ContinuationWithoutStart)
        );
        ws.feed11(frame(false, WsOpcode11::Binary, b"1234")).unwrap();
        assert_eq!(
            ws.feed11(frame(true, WsOpcode11::Text, b"x")),
            Err(WsError11::DataFrameMidMessage)
        );
        assert_eq!(
            ws.feed11(frame(false, WsOpcode11::Ping, b"")),
            Err(WsError11::FragmentedControl)
        );
        let big_ping = vec![0u8; 126];
        assert_eq!(
            ws.feed11(frame(true, WsOpcode11::Ping, &big_ping)),
            Err(WsError11::ControlTooLarge)
        );
        assert_eq!(
            ws.feed11(frame(true, WsOpcode11::Continuation, b"56789")),
            Err(WsError11::MessageTooLarge)
        );
        let mut rsv = frame(true, WsOpcode11::Text, b"x");
        rsv.rsv = 1;
        assert_eq!(ws.feed11(rsv), Err(WsError11::ReservedBits));
    }

    #[test]
    fn websocket_close_codes() {
        let mut ws = WsReassembler11::new11(1024);
        ws.feed11(frame(false, WsOpcode11::Text, b"partial")).unwrap();
        assert_eq!(
            ws.feed11(frame(true, WsOpcode11::Close, &[0x03, 0xe8])),
            Ok(Some(WsEvent11::Close(Some(1000))))
        );
        // Close abandons the partial message.
        assert!(!ws.in_message11());
        assert_eq!(
            ws.feed11(frame(true, WsOpcode11::Close, &[0x03, 0xed])),
            Err(WsError11::InvalidCloseCode) // 1005 must not appear on the wire
        );
        assert!(valid_close_code11(3000));
        assert!(!valid_close_code11(1006));
        assert!(!valid_close_code11(999));
    }

    #[test]
    fn pool_reuse_and_idle_reaping() {
        let mut pool = ConnPool11::new11(4, 8, 30);
        let (a, reused) = pool.acquire11("example.com", 0);
        assert!(!reused);
        pool.release11(a, 5);
        let (b, reused) = pool.acquire11("example.com", 10);
        assert!(reused);
        assert_eq!(a, b);
        pool.release11(b, 10);
        // Idle since t=10 with a 30s timeout: reaped at
        // t=41, not at t=40.
        assert!(pool.reap11(40).is_empty());
        assert_eq!(pool.reap11(41), vec![a]);
        assert_eq!(pool.reaped11(), 1);
        // In-use connections are never reaped.
        let (c, _) = pool.acquire11("example.com", 50);
        assert!(pool.reap11(10_000).is_empty());
        assert_eq!(pool.in_use_count11(), 1);
        pool.release11(c, 10_000);
    }

    #[test]
    fn pool_global_eviction_is_fair_across_hosts() {
        let mut pool = ConnPool11::new11(10, 3, 10_000);
        // Four connections in use at once: three for A,
        // one for B.
        let (a1, _) = pool.acquire11("a.test", 0);
        let (a2, _) = pool.acquire11("a.test", 0);
        let (a3, _) = pool.acquire11("a.test", 0);
        let (b1, _) = pool.acquire11("b.test", 0);
        pool.release11(a1, 1);
        pool.release11(a2, 2);
        pool.release11(b1, 3);
        assert_eq!(pool.idle_count11("a.test"), 2);
        // Releasing the third A connection pushes the
        // idle total to 4 over a cap of 3: the victim
        // is A's oldest idle, not B's only connection.
        pool.release11(a3, 4);
        assert_eq!(pool.idle_count11("b.test"), 1);
        assert_eq!(pool.idle_count11("a.test"), 2);
        assert_eq!(pool.evicted11(), 1);
        assert_eq!(pool.created11(), 4);
        // The surviving A connections are a2 and a3; the
        // most recently returned (a3) is reused first.
        let (again, reused) = pool.acquire11("a.test", 5);
        assert!(reused);
        assert_eq!(again, a3);
        assert_eq!(pool.reused11(), 1);
    }

    #[test]
    fn pool_per_host_cap() {
        let mut pool = ConnPool11::new11(1, 10, 10_000);
        let (a, _) = pool.acquire11("h.test", 0);
        let (b, _) = pool.acquire11("h.test", 0);
        pool.release11(a, 1);
        pool.release11(b, 2);
        assert_eq!(pool.idle_count11("h.test"), 1);
        assert_eq!(pool.evicted11(), 1);
        // The surviving idle connection is the newest.
        let (c, reused) = pool.acquire11("h.test", 3);
        assert!(reused);
        assert_eq!(c, b);
    }
}
