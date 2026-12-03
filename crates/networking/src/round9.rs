//! Networking round 9 (Milestone 96): QPACK dynamic
//! table eviction safety (RFC 9204 sections 2.1.1 and
//! 2.2.1: an encoder must not evict entries referenced
//! by header blocks the decoder has not acknowledged,
//! and a decoder bounds how many streams may block on
//! inserts that have not arrived); QUIC congestion
//! control and pacing (RFC 9002 NewReno: slow start,
//! congestion avoidance, loss and persistent-congestion
//! responses, application-limited growth suppression,
//! and a pacing token bucket at 1.25x the congestion
//! window per smoothed RTT); TLS 1.3 session
//! resumption (RFC 8446 sections 4.2.11 and 4.6.1:
//! ticket issuance with age obfuscation, PSK binder
//! computation and verification over the truncated
//! ClientHello transcript, ticket freshness, and the
//! 0-RTT acceptance decision); and CHIPS cookie
//! partitioning (the Partitioned attribute: a
//! partitioned cookie is stored under the top-level
//! site and only returns to that site). Clocks are
//! caller-driven so tests are deterministic.

use std::collections::{BTreeMap, BTreeSet};

use crate::round6::HeaderField6;
use crate::round7::QpackTable7;
use crate::round8::{derive_secret8, hkdf_expand_label8, TranscriptHash8};
use crate::NetworkError;

fn qpack_err(message: impl Into<String>) -> NetworkError {
    NetworkError::Http2(message.into())
}

fn tls_err(message: impl Into<String>) -> NetworkError {
    NetworkError::Tls(message.into())
}

// ---------------------------------------------------------------------
// QPACK eviction safety and blocked-stream accounting
// ---------------------------------------------------------------------

/// Tracks which dynamic-table entries each unacknowledged
/// header block references, so eviction never drops an
/// entry a pending block still needs. The eviction
/// horizon is the smallest absolute index referenced by
/// any unacknowledged block; entries below it are safe
/// to evict. When nothing is outstanding the horizon is
/// the table's insert count, so everything is evictable.
#[derive(Debug, Default)]
pub struct ReferenceTracker9 {
    blocks: BTreeMap<u64, BTreeSet<u64>>, // stream id -> referenced absolute indices
    acks: u64,
    cancels: u64,
}

impl ReferenceTracker9 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a header block on `stream_id` referencing
    /// the given absolute indices. Re-recording a stream
    /// replaces its reference set (a stream carries one
    /// header block at a time here).
    pub fn reference9(&mut self, stream_id: u64, absolute_indices: &[u64]) {
        self.blocks
            .insert(stream_id, absolute_indices.iter().copied().collect());
    }

    /// The decoder acknowledged the block on `stream_id`;
    /// its references stop pinning entries. Returns
    /// whether a block was outstanding.
    pub fn acknowledge9(&mut self, stream_id: u64) -> bool {
        if self.blocks.remove(&stream_id).is_some() {
            self.acks += 1;
            true
        } else {
            false
        }
    }

    /// The stream was cancelled; its references stop
    /// pinning entries. Returns whether a block was
    /// outstanding.
    pub fn cancel9(&mut self, stream_id: u64) -> bool {
        if self.blocks.remove(&stream_id).is_some() {
            self.cancels += 1;
            true
        } else {
            false
        }
    }

    pub fn outstanding9(&self) -> usize {
        self.blocks.len()
    }

    pub fn acks9(&self) -> u64 {
        self.acks
    }

    pub fn cancels9(&self) -> u64 {
        self.cancels
    }

    /// The smallest absolute index any outstanding block
    /// references, or `None` when no block references
    /// anything.
    pub fn smallest_referenced9(&self) -> Option<u64> {
        self.blocks
            .values()
            .filter_map(|set| set.iter().next())
            .min()
            .copied()
    }

    /// Entries with absolute index below the horizon may
    /// be evicted. With no outstanding references the
    /// horizon is `insert_count` (every entry evictable);
    /// otherwise it is the smallest referenced index.
    pub fn eviction_horizon9(&self, insert_count: u64) -> u64 {
        self.smallest_referenced9().unwrap_or(insert_count)
    }

    /// Whether evicting `absolute_index` is safe now.
    pub fn may_evict9(&self, absolute_index: u64, insert_count: u64) -> bool {
        absolute_index < self.eviction_horizon9(insert_count)
    }
}

/// One planned eviction: the entry that would go and
/// the bytes it frees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvictionStep9 {
    pub absolute_index: u64,
    pub field: HeaderField6,
    pub freed_bytes: usize,
}

/// The outcome of planning room for a new entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvictionPlan9 {
    pub steps: Vec<EvictionStep9>,
    /// Bytes the plan frees.
    pub freed: usize,
    /// Whether the plan makes the entry fit. `false`
    /// when pinned entries block the room (the encoder
    /// must send the field literally instead).
    pub fits: bool,
}

/// Plan evictions so an entry of `entry_size` bytes fits
/// in `table`, evicting oldest-first but never an entry
/// at or above the tracker's horizon. Planning does not
/// mutate the table.
pub fn plan_eviction9(
    table: &QpackTable7,
    tracker: &ReferenceTracker9,
    entry_size: usize,
) -> EvictionPlan9 {
    let insert_count = table.insert_count();
    let horizon = tracker.eviction_horizon9(insert_count);
    let mut steps = Vec::new();
    let mut freed = 0usize;
    let mut size = table.size();
    if entry_size > table.capacity() {
        return EvictionPlan9 {
            steps,
            freed,
            fits: false,
        };
    }
    // Entries iterate oldest first with their absolute
    // indices.
    for (absolute, field) in table.entries() {
        if size + entry_size <= table.capacity() {
            break;
        }
        if absolute >= horizon {
            break;
        }
        let bytes = field.entry_size();
        steps.push(EvictionStep9 {
            absolute_index: absolute,
            field: field.clone(),
            freed_bytes: bytes,
        });
        freed += bytes;
        size -= bytes;
    }
    EvictionPlan9 {
        fits: size + entry_size <= table.capacity(),
        steps,
        freed,
    }
}

/// Insert `field` only when the eviction plan fits;
/// pinned entries make the insert refuse with the
/// number of bytes still short, so the caller falls
/// back to a literal. Returns the plan that was
/// applied (its steps are the evictions performed).
pub fn insert_guarded9(
    table: &mut QpackTable7,
    tracker: &ReferenceTracker9,
    field: HeaderField6,
) -> Result<EvictionPlan9, NetworkError> {
    let plan = plan_eviction9(table, tracker, field.entry_size());
    if !plan.fits {
        let short = table.size() - plan.freed + field.entry_size() - table.capacity();
        return Err(qpack_err(format!(
            "QPACK insert blocked: {short} bytes pinned by unacknowledged header blocks"
        )));
    }
    table.insert(field)?;
    Ok(plan)
}

/// Decoder-side blocked-stream accounting: a header
/// block whose required insert count exceeds the
/// table's insert count blocks until the encoder
/// stream delivers the inserts. The decoder's
/// SETTINGS_QPACK_BLOCKED_STREAMS bounds how many
/// streams may block at once; one more is a connection
/// error.
#[derive(Debug)]
pub struct BlockedStreams9 {
    max_blocked: usize,
    blocked: BTreeMap<u64, u64>, // stream id -> required insert count
    peak: usize,
    total_blocked: u64,
}

impl BlockedStreams9 {
    pub fn new(max_blocked: usize) -> Self {
        Self {
            max_blocked,
            blocked: BTreeMap::new(),
            peak: 0,
            total_blocked: 0,
        }
    }

    pub fn max_blocked9(&self) -> usize {
        self.max_blocked
    }

    pub fn blocked_count9(&self) -> usize {
        self.blocked.len()
    }

    pub fn peak9(&self) -> usize {
        self.peak
    }

    pub fn total_blocked9(&self) -> u64 {
        self.total_blocked
    }

    /// Register a header block on `stream_id` needing
    /// `required_insert_count`. Returns `true` when the
    /// block can decode immediately. Blocking past the
    /// configured limit is an error and registers
    /// nothing.
    pub fn arrive9(
        &mut self,
        stream_id: u64,
        required_insert_count: u64,
        insert_count: u64,
    ) -> Result<bool, NetworkError> {
        if required_insert_count <= insert_count {
            self.blocked.remove(&stream_id);
            return Ok(true);
        }
        if !self.blocked.contains_key(&stream_id) && self.blocked.len() >= self.max_blocked {
            return Err(qpack_err(format!(
                "QPACK blocked streams: stream {stream_id} would exceed the limit of {}",
                self.max_blocked
            )));
        }
        if self.blocked.insert(stream_id, required_insert_count).is_none() {
            self.total_blocked += 1;
        }
        self.peak = self.peak.max(self.blocked.len());
        Ok(false)
    }

    /// The encoder stream advanced the insert count;
    /// returns the streams that unblock, in stream-id
    /// order.
    pub fn inserts_arrived9(&mut self, insert_count: u64) -> Vec<u64> {
        let ready: Vec<u64> = self
            .blocked
            .iter()
            .filter(|(_, ric)| **ric <= insert_count)
            .map(|(id, _)| *id)
            .collect();
        for id in &ready {
            self.blocked.remove(id);
        }
        ready
    }

    /// A blocked stream was cancelled; returns whether
    /// it was blocked.
    pub fn cancel9(&mut self, stream_id: u64) -> bool {
        self.blocked.remove(&stream_id).is_some()
    }

    /// The smallest insert count that would unblock
    /// anything, or `None` when nothing blocks.
    pub fn next_needed9(&self) -> Option<u64> {
        self.blocked.values().min().copied()
    }
}

// ---------------------------------------------------------------------
// QUIC congestion control and pacing (RFC 9002 NewReno)
// ---------------------------------------------------------------------

/// The default maximum datagram size QUIC assumes
/// before path validation raises it.
pub const MAX_DATAGRAM9: u64 = 1200;

/// NewReno congestion state in bytes. Slow start grows
/// the window by the bytes acknowledged; congestion
/// avoidance grows it by roughly one datagram per
/// window of acknowledgements; a loss event halves
/// (ssthresh = cwnd * 0.5, floored at two datagrams)
/// and persistent congestion collapses to the minimum
/// window. Application-limited acknowledgements do not
/// grow the window.
#[derive(Debug, Clone)]
pub struct QuicCongestion9 {
    max_datagram: u64,
    cwnd: u64,
    ssthresh: u64,
    bytes_in_flight: u64,
    recovery_start_ms: Option<u64>,
    loss_events: u64,
    persistent_events: u64,
}

impl QuicCongestion9 {
    pub fn new() -> Self {
        Self::with_datagram9(MAX_DATAGRAM9)
    }

    pub fn with_datagram9(max_datagram: u64) -> Self {
        Self {
            max_datagram: max_datagram.max(1),
            cwnd: 10 * max_datagram.max(1),
            ssthresh: u64::MAX,
            bytes_in_flight: 0,
            recovery_start_ms: None,
            loss_events: 0,
            persistent_events: 0,
        }
    }

    pub fn cwnd9(&self) -> u64 {
        self.cwnd
    }

    pub fn ssthresh9(&self) -> u64 {
        self.ssthresh
    }

    pub fn bytes_in_flight9(&self) -> u64 {
        self.bytes_in_flight
    }

    pub fn loss_events9(&self) -> u64 {
        self.loss_events
    }

    pub fn persistent_events9(&self) -> u64 {
        self.persistent_events
    }

    pub fn in_slow_start9(&self) -> bool {
        self.cwnd < self.ssthresh
    }

    /// Bytes that may be sent now without exceeding the
    /// window.
    pub fn sendable9(&self) -> u64 {
        self.cwnd.saturating_sub(self.bytes_in_flight)
    }

    pub fn on_sent9(&mut self, bytes: u64) {
        self.bytes_in_flight = self.bytes_in_flight.saturating_add(bytes);
    }

    /// An acknowledgement covering `acked` bytes of data
    /// sent at `sent_ms`. Growth is suppressed while
    /// recovering from a loss that started after the
    /// acknowledged data was sent, and while the sender
    /// is application-limited.
    pub fn on_ack9(&mut self, acked: u64, sent_ms: u64, app_limited: bool) {
        self.bytes_in_flight = self.bytes_in_flight.saturating_sub(acked);
        if acked == 0 || app_limited {
            return;
        }
        if let Some(recovery_start) = self.recovery_start_ms {
            if sent_ms <= recovery_start {
                return;
            }
            self.recovery_start_ms = None;
        }
        if self.in_slow_start9() {
            self.cwnd = self.cwnd.saturating_add(acked);
        } else {
            let growth = (self.max_datagram * acked) / self.cwnd.max(1);
            self.cwnd = self.cwnd.saturating_add(growth.max(1));
        }
    }

    /// A loss event at `now_ms` for data sent at
    /// `sent_ms`. One response per recovery period: a
    /// second loss for data sent before the recovery
    /// start does not halve again. Returns whether the
    /// window responded.
    pub fn on_loss9(&mut self, now_ms: u64, sent_ms: u64) -> bool {
        if let Some(recovery_start) = self.recovery_start_ms {
            if sent_ms <= recovery_start {
                return false;
            }
        }
        self.recovery_start_ms = Some(now_ms);
        self.ssthresh = (self.cwnd / 2).max(2 * self.max_datagram);
        self.cwnd = self.ssthresh;
        self.loss_events += 1;
        true
    }

    /// Persistent congestion: losses spanning more than
    /// the persistent-congestion duration collapse the
    /// window to the minimum.
    pub fn on_persistent_congestion9(&mut self, now_ms: u64) {
        self.recovery_start_ms = Some(now_ms);
        self.ssthresh = (self.cwnd / 2).max(2 * self.max_datagram);
        self.cwnd = 2 * self.max_datagram;
        self.persistent_events += 1;
    }

    /// The pacing rate in bytes per second: 1.25
    /// windows per smoothed RTT.
    pub fn pacing_rate9(&self, smoothed_rtt_ms: u64) -> u64 {
        if smoothed_rtt_ms == 0 {
            return u64::MAX;
        }
        self.cwnd.saturating_mul(5) / 4 * 1000 / smoothed_rtt_ms
    }
}

impl Default for QuicCongestion9 {
    fn default() -> Self {
        Self::new()
    }
}

/// A pacing token bucket: tokens accrue at the pacing
/// rate up to a burst cap of one window's worth of
/// pacing allowance (here: 10 datagrams), and sending
/// spends them. The bucket starts full.
#[derive(Debug, Clone)]
pub struct Pacer9 {
    tokens: u64,
    burst_cap: u64,
    last_ms: u64,
}

impl Pacer9 {
    pub fn new(burst_cap: u64, now_ms: u64) -> Self {
        Self {
            tokens: burst_cap,
            burst_cap,
            last_ms: now_ms,
        }
    }

    pub fn tokens9(&self) -> u64 {
        self.tokens
    }

    /// Accrue tokens up to `now_ms` at `rate_bps` and
    /// return the balance.
    pub fn refill9(&mut self, now_ms: u64, rate_bps: u64) -> u64 {
        if now_ms > self.last_ms {
            let elapsed = now_ms - self.last_ms;
            let gained = rate_bps.saturating_mul(elapsed) / 1000;
            self.tokens = self.tokens.saturating_add(gained).min(self.burst_cap);
            self.last_ms = now_ms;
        }
        self.tokens
    }

    /// Spend `bytes` if the bucket holds them (after a
    /// refill at the given rate). Returns whether the
    /// send may proceed paced.
    pub fn try_send9(&mut self, bytes: u64, now_ms: u64, rate_bps: u64) -> bool {
        self.refill9(now_ms, rate_bps);
        if bytes <= self.tokens {
            self.tokens -= bytes;
            true
        } else {
            false
        }
    }

    /// Milliseconds until `bytes` can be sent at
    /// `rate_bps` (0 when already affordable).
    pub fn wait_ms9(&self, bytes: u64, rate_bps: u64) -> u64 {
        if bytes <= self.tokens {
            return 0;
        }
        if rate_bps == 0 {
            return u64::MAX;
        }
        let deficit = bytes - self.tokens;
        (deficit * 1000).div_ceil(rate_bps)
    }
}

// ---------------------------------------------------------------------
// TLS 1.3 session resumption (RFC 8446)
// ---------------------------------------------------------------------

/// The empty-string hash Derive-Secret uses for binder
/// keys: SHA-256 of nothing.
pub const EMPTY_HASH9: [u8; 32] = [
    0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f, 0xb9, 0x24,
    0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b, 0x78, 0x52, 0xb8, 0x55,
];

/// The longest ticket lifetime RFC 8446 allows, in
/// seconds (7 days).
pub const MAX_TICKET_LIFETIME9: u32 = 604_800;

/// The binder key for a resumption PSK: the early
/// secret derived from the PSK, then Derive-Secret with
/// the "res binder" label over the empty hash.
pub fn binder_key9(psk: &[u8]) -> Result<[u8; 32], NetworkError> {
    let early = early_secret9(psk)?;
    derive_secret8(&early, "res binder", &EMPTY_HASH9)
}

/// The early secret: HKDF-Extract(0, PSK). With the
/// round 8 schedule this is the extract of the PSK
/// under a zero salt, computed here through
/// Derive-Secret's building blocks: HKDF-Expand-Label
/// cannot extract, so the extract runs over the
/// round 8 HMAC directly.
pub fn early_secret9(psk: &[u8]) -> Result<[u8; 32], NetworkError> {
    Ok(crate::round8::hkdf_extract8(None, psk))
}

/// The PSK binder value: HMAC over the transcript hash
/// of the truncated ClientHello (everything up to the
/// binders) with the binder key's finished key.
pub fn psk_binder9(psk: &[u8], truncated_client_hello: &[u8]) -> Result<[u8; 32], NetworkError> {
    let key = binder_key9(psk)?;
    let finished = hkdf_expand_label8(&key, "finished", &[], 32)?;
    let mut transcript = TranscriptHash8::new8();
    transcript.update8(truncated_client_hello);
    Ok(crate::round8::hmac_sha256_8(&finished, &transcript.digest8()))
}

/// Verify a binder in constant shape: recompute and
/// compare all 32 bytes.
pub fn verify_psk_binder9(
    psk: &[u8],
    truncated_client_hello: &[u8],
    binder: &[u8],
) -> Result<bool, NetworkError> {
    if binder.len() != 32 {
        return Err(tls_err(format!(
            "PSK binder is {} bytes, expected 32",
            binder.len()
        )));
    }
    let expected = psk_binder9(psk, truncated_client_hello)?;
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= expected[i] ^ binder[i];
    }
    Ok(diff == 0)
}

/// One issued session ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTicket9 {
    pub ticket: Vec<u8>,
    pub psk: Vec<u8>,
    pub issued_ms: u64,
    pub lifetime_secs: u32,
    pub age_add: u32,
    pub max_early_data: u32,
    pub alpn: String,
}

impl SessionTicket9 {
    /// The obfuscated ticket age a client sends:
    /// (age in ms + ticket_age_add) mod 2^32.
    pub fn obfuscated_age9(&self, now_ms: u64) -> u32 {
        let age_ms = now_ms.saturating_sub(self.issued_ms);
        (age_ms as u32).wrapping_add(self.age_add)
    }

    /// The age the server recovers from an obfuscated
    /// age, in milliseconds.
    pub fn deobfuscate_age9(&self, obfuscated: u32) -> u32 {
        obfuscated.wrapping_sub(self.age_add)
    }
}

/// Why a resumption attempt was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumptionRefusal9 {
    UnknownTicket,
    BinderMismatch,
    TicketExpired,
    AgeSkew,
}

/// The outcome of a resumption attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumptionOutcome9 {
    /// PSK accepted; 0-RTT accepted with this many
    /// early-data bytes allowed.
    Accepted { early_data_limit: u32 },
    /// PSK accepted but 0-RTT refused (ALPN mismatch
    /// or no early-data allowance); the handshake
    /// continues at 1-RTT.
    AcceptedNoEarlyData,
    Refused(ResumptionRefusal9),
}

/// Server-side ticket store and resumption checks.
/// Tickets are single-use here: an accepted ticket is
/// consumed, so a replayed ClientHello finds no
/// ticket.
#[derive(Debug, Default)]
pub struct ResumptionStore9 {
    tickets: BTreeMap<Vec<u8>, SessionTicket9>,
    issued: u64,
    accepted: u64,
    refused: u64,
}

impl ResumptionStore9 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn issued9(&self) -> u64 {
        self.issued
    }

    pub fn accepted9(&self) -> u64 {
        self.accepted
    }

    pub fn refused9(&self) -> u64 {
        self.refused
    }

    pub fn stored9(&self) -> usize {
        self.tickets.len()
    }

    /// Issue a ticket. Lifetimes past 7 days clamp to
    /// the RFC maximum.
    pub fn issue9(
        &mut self,
        ticket: Vec<u8>,
        psk: Vec<u8>,
        now_ms: u64,
        lifetime_secs: u32,
        age_add: u32,
        max_early_data: u32,
        alpn: &str,
    ) -> SessionTicket9 {
        let issued = SessionTicket9 {
            ticket: ticket.clone(),
            psk,
            issued_ms: now_ms,
            lifetime_secs: lifetime_secs.min(MAX_TICKET_LIFETIME9),
            age_add,
            max_early_data,
            alpn: alpn.to_string(),
        };
        self.tickets.insert(ticket, issued.clone());
        self.issued += 1;
        issued
    }

    /// Attempt resumption: the ticket must exist, the
    /// binder must verify over the truncated
    /// ClientHello, the deobfuscated age must sit
    /// within the lifetime and within `skew_ms` of the
    /// server's own age measurement. 0-RTT additionally
    /// needs a nonzero early-data allowance and the
    /// same ALPN the ticket was issued under.
    pub fn resume9(
        &mut self,
        ticket: &[u8],
        binder: &[u8],
        truncated_client_hello: &[u8],
        obfuscated_age: u32,
        now_ms: u64,
        skew_ms: u64,
        alpn: &str,
    ) -> Result<ResumptionOutcome9, NetworkError> {
        let Some(stored) = self.tickets.get(ticket).cloned() else {
            self.refused += 1;
            return Ok(ResumptionOutcome9::Refused(
                ResumptionRefusal9::UnknownTicket,
            ));
        };
        if !verify_psk_binder9(&stored.psk, truncated_client_hello, binder)? {
            self.refused += 1;
            return Ok(ResumptionOutcome9::Refused(
                ResumptionRefusal9::BinderMismatch,
            ));
        }
        let claimed_age = stored.deobfuscate_age9(obfuscated_age) as u64;
        if claimed_age > stored.lifetime_secs as u64 * 1000 {
            self.refused += 1;
            return Ok(ResumptionOutcome9::Refused(
                ResumptionRefusal9::TicketExpired,
            ));
        }
        let server_age = now_ms.saturating_sub(stored.issued_ms);
        if claimed_age.abs_diff(server_age) > skew_ms {
            self.refused += 1;
            return Ok(ResumptionOutcome9::Refused(ResumptionRefusal9::AgeSkew));
        }
        self.tickets.remove(ticket);
        self.accepted += 1;
        if stored.max_early_data > 0 && stored.alpn == alpn {
            Ok(ResumptionOutcome9::Accepted {
                early_data_limit: stored.max_early_data,
            })
        } else {
            Ok(ResumptionOutcome9::AcceptedNoEarlyData)
        }
    }
}

// ---------------------------------------------------------------------
// CHIPS cookie partitioning
// ---------------------------------------------------------------------

/// The registrable domain (site) of a host: the last
/// two labels, lowercased. A single-label host is its
/// own site.
pub fn site_of_host9(host: &str) -> String {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let labels: Vec<&str> = host.split('.').filter(|l| !l.is_empty()).collect();
    if labels.len() <= 2 {
        host
    } else {
        labels[labels.len() - 2..].join(".")
    }
}

/// Where a cookie lives. Unpartitioned cookies use the
/// classic jar; partitioned ones key on the top-level
/// site under which they were set.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum PartitionKey9 {
    Unpartitioned,
    Site(String),
}

/// The partition a Set-Cookie lands in: a cookie with
/// the Partitioned attribute set from an embedded
/// (cross-site) context keys on the top-level site; a
/// first-party partitioned cookie keys on its own
/// site, which is the same thing. Without the
/// attribute the cookie is unpartitioned.
pub fn partition_for_set9(
    cookie_host: &str,
    top_level_host: &str,
    partitioned: bool,
) -> PartitionKey9 {
    if partitioned {
        PartitionKey9::Site(site_of_host9(top_level_host))
    } else {
        let _ = cookie_host;
        PartitionKey9::Unpartitioned
    }
}

/// Whether a stored cookie may be sent on a request:
/// unpartitioned cookies always may (domain/path rules
/// live in the jar); partitioned ones only when the
/// current top-level site equals the partition site.
pub fn partition_allows_send9(key: &PartitionKey9, top_level_host: &str) -> bool {
    match key {
        PartitionKey9::Unpartitioned => true,
        PartitionKey9::Site(site) => *site == site_of_host9(top_level_host),
    }
}

/// A minimal partitioned jar over (host, name) with the
/// partition as part of the key, so the same embedded
/// origin holds separate cookies per top-level site.
#[derive(Debug, Default)]
pub struct PartitionedJar9 {
    cookies: BTreeMap<(PartitionKey9, String, String), String>,
    sets: u64,
    sends: u64,
}

impl PartitionedJar9 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sets9(&self) -> u64 {
        self.sets
    }

    pub fn sends9(&self) -> u64 {
        self.sends
    }

    pub fn len9(&self) -> usize {
        self.cookies.len()
    }

    pub fn is_empty9(&self) -> bool {
        self.cookies.is_empty()
    }

    /// Store a cookie set by `cookie_host` while
    /// embedded under `top_level_host`.
    pub fn set9(
        &mut self,
        cookie_host: &str,
        top_level_host: &str,
        name: &str,
        value: &str,
        partitioned: bool,
    ) -> PartitionKey9 {
        let key = partition_for_set9(cookie_host, top_level_host, partitioned);
        self.cookies.insert(
            (
                key.clone(),
                cookie_host.to_ascii_lowercase(),
                name.to_string(),
            ),
            value.to_string(),
        );
        self.sets += 1;
        key
    }

    /// The cookies `cookie_host` may send while
    /// embedded under `top_level_host`: its
    /// unpartitioned cookies plus the ones partitioned
    /// to this top-level site, name-sorted.
    pub fn send9(&mut self, cookie_host: &str, top_level_host: &str) -> Vec<(String, String)> {
        let host = cookie_host.to_ascii_lowercase();
        let mut out: Vec<(String, String)> = self
            .cookies
            .iter()
            .filter(|((key, h, _), _)| *h == host && partition_allows_send9(key, top_level_host))
            .map(|((_, _, name), value)| (name.clone(), value.clone()))
            .collect();
        out.sort();
        self.sends += out.len() as u64;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(name: &str, value: &str) -> HeaderField6 {
        HeaderField6::new(name, value)
    }

    #[test]
    fn horizon_pins_referenced_entries() {
        let mut tracker = ReferenceTracker9::new();
        assert_eq!(tracker.eviction_horizon9(10), 10);
        tracker.reference9(4, &[7, 9]);
        tracker.reference9(8, &[3]);
        assert_eq!(tracker.smallest_referenced9(), Some(3));
        assert_eq!(tracker.eviction_horizon9(10), 3);
        assert!(tracker.may_evict9(2, 10));
        assert!(!tracker.may_evict9(3, 10));
        assert!(tracker.acknowledge9(8));
        assert_eq!(tracker.eviction_horizon9(10), 7);
        assert!(tracker.cancel9(4));
        assert_eq!(tracker.eviction_horizon9(10), 10);
        assert_eq!(tracker.acks9(), 1);
        assert_eq!(tracker.cancels9(), 1);
        assert!(!tracker.acknowledge9(4));
    }

    #[test]
    fn eviction_plan_stops_at_pinned_entry() {
        let mut table = QpackTable7::new(200);
        // Each entry: 2 + 1 + 32 = 35 bytes; five fit (175).
        for i in 0..5 {
            table.insert(field(&format!("n{i}"), "v")).unwrap();
        }
        assert_eq!(table.insert_count(), 5);
        let mut tracker = ReferenceTracker9::new();
        tracker.reference9(4, &[2]); // pin absolute index 2
        // Room for one more 34-byte entry: 175 + 34 = 209
        // > 200, so evict entry 0 (35 freed, 174 left).
        let plan = plan_eviction9(&table, &tracker, 34);
        assert!(plan.fits);
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.steps[0].absolute_index, 0);
        // A 120-byte entry needs 95 freed: entries 0,1
        // free 70, entry 2 is pinned, so it cannot fit.
        let plan = plan_eviction9(&table, &tracker, 120);
        assert!(!plan.fits);
        assert_eq!(plan.steps.len(), 2);
        assert_eq!(plan.freed, 70);
        let err = insert_guarded9(&mut table, &tracker, field("big", &"x".repeat(87)));
        assert!(err.is_err());
        // After the ack, the same insert fits.
        tracker.acknowledge9(4);
        let plan = insert_guarded9(&mut table, &tracker, field("big", &"x".repeat(87))).unwrap();
        assert!(plan.fits);
        assert_eq!(table.len(), 3);
    }

    #[test]
    fn blocked_streams_bound_and_unblock() {
        let mut blocked = BlockedStreams9::new(2);
        assert!(blocked.arrive9(4, 3, 5).unwrap());
        assert!(!blocked.arrive9(8, 7, 5).unwrap());
        assert!(!blocked.arrive9(12, 9, 5).unwrap());
        assert_eq!(blocked.blocked_count9(), 2);
        assert_eq!(blocked.peak9(), 2);
        assert!(blocked.arrive9(16, 9, 5).is_err());
        assert_eq!(blocked.next_needed9(), Some(7));
        assert_eq!(blocked.inserts_arrived9(7), vec![8]);
        assert_eq!(blocked.blocked_count9(), 1);
        assert!(blocked.cancel9(12));
        assert_eq!(blocked.total_blocked9(), 2);
        assert_eq!(blocked.next_needed9(), None);
    }

    #[test]
    fn slow_start_then_avoidance() {
        let mut cc = QuicCongestion9::new();
        assert_eq!(cc.cwnd9(), 12_000);
        cc.on_sent9(12_000);
        cc.on_ack9(12_000, 0, false);
        assert_eq!(cc.cwnd9(), 24_000);
        assert!(cc.in_slow_start9());
        // Loss halves and ends slow start.
        assert!(cc.on_loss9(100, 50));
        assert_eq!(cc.ssthresh9(), 12_000);
        assert_eq!(cc.cwnd9(), 12_000);
        assert!(!cc.in_slow_start9());
        // A second loss for pre-recovery data does not
        // halve again.
        assert!(!cc.on_loss9(110, 60));
        assert_eq!(cc.cwnd9(), 12_000);
        // Avoidance growth: 1200 * 12000 / 12000 = 1200.
        cc.on_sent9(12_000);
        cc.on_ack9(12_000, 150, false);
        assert_eq!(cc.cwnd9(), 13_200);
        // App-limited acks do not grow.
        cc.on_sent9(1200);
        cc.on_ack9(1200, 200, true);
        assert_eq!(cc.cwnd9(), 13_200);
        assert_eq!(cc.loss_events9(), 1);
    }

    #[test]
    fn persistent_congestion_collapses_window() {
        let mut cc = QuicCongestion9::new();
        cc.on_sent9(12_000);
        cc.on_ack9(12_000, 0, false);
        cc.on_persistent_congestion9(500);
        assert_eq!(cc.cwnd9(), 2_400);
        assert_eq!(cc.persistent_events9(), 1);
        assert_eq!(cc.sendable9(), 2_400);
        // Pacing: 2400 * 5/4 * 1000 / 50 = 60_000 B/s.
        assert_eq!(cc.pacing_rate9(50), 60_000);
        assert_eq!(cc.pacing_rate9(0), u64::MAX);
    }

    #[test]
    fn pacer_spends_and_waits() {
        let mut pacer = Pacer9::new(12_000, 0);
        assert_eq!(pacer.tokens9(), 12_000);
        assert!(pacer.try_send9(12_000, 0, 60_000));
        assert!(!pacer.try_send9(1200, 0, 60_000));
        // 1200 bytes at 60_000 B/s takes 20 ms.
        assert_eq!(pacer.wait_ms9(1200, 60_000), 20);
        assert!(pacer.try_send9(1200, 20, 60_000));
        assert_eq!(pacer.tokens9(), 0);
        // Refill caps at the burst cap.
        assert_eq!(pacer.refill9(10_000, 60_000), 12_000);
        assert_eq!(pacer.wait_ms9(1, 0), 0);
        assert_eq!(Pacer9::new(0, 0).wait_ms9(1, 0), u64::MAX);
    }

    #[test]
    fn binder_verifies_and_rejects() {
        let psk = [7u8; 32];
        let hello = b"client-hello-truncated";
        let binder = psk_binder9(&psk, hello).unwrap();
        assert!(verify_psk_binder9(&psk, hello, &binder).unwrap());
        let mut bad = binder;
        bad[0] ^= 1;
        assert!(!verify_psk_binder9(&psk, hello, &bad).unwrap());
        assert!(!verify_psk_binder9(&[8u8; 32], hello, &binder).unwrap());
        assert!(verify_psk_binder9(&psk, hello, &binder[..16]).is_err());
        // Different truncated hello, different binder.
        assert_ne!(psk_binder9(&psk, b"other").unwrap(), binder);
    }

    #[test]
    fn resumption_accepts_consumes_and_refuses() {
        let mut store = ResumptionStore9::new();
        let ticket = store.issue9(
            vec![1, 2, 3],
            vec![9u8; 32],
            1_000,
            3600,
            12345,
            16_384,
            "h2",
        );
        assert_eq!(store.stored9(), 1);
        let hello = b"truncated";
        let binder = psk_binder9(&[9u8; 32], hello).unwrap();
        let age = ticket.obfuscated_age9(3_000);
        assert_eq!(ticket.deobfuscate_age9(age), 2_000);
        let outcome = store
            .resume9(&[1, 2, 3], &binder, hello, age, 3_000, 10_000, "h2")
            .unwrap();
        assert_eq!(
            outcome,
            ResumptionOutcome9::Accepted {
                early_data_limit: 16_384
            }
        );
        // Single use: the replay finds no ticket.
        let outcome = store
            .resume9(&[1, 2, 3], &binder, hello, age, 3_000, 10_000, "h2")
            .unwrap();
        assert_eq!(
            outcome,
            ResumptionOutcome9::Refused(ResumptionRefusal9::UnknownTicket)
        );
        assert_eq!(store.accepted9(), 1);
        assert_eq!(store.refused9(), 1);
    }

    #[test]
    fn resumption_refusal_reasons() {
        let mut store = ResumptionStore9::new();
        let ticket = store.issue9(vec![5], vec![3u8; 32], 0, 60, 0, 0, "h2");
        let hello = b"h";
        let binder = psk_binder9(&[3u8; 32], hello).unwrap();
        // Wrong binder.
        let outcome = store
            .resume9(&[5], &[0u8; 32], hello, 1000, 1000, 10_000, "h2")
            .unwrap();
        assert_eq!(
            outcome,
            ResumptionOutcome9::Refused(ResumptionRefusal9::BinderMismatch)
        );
        // Age past the 60-second lifetime.
        let outcome = store
            .resume9(&[5], &binder, hello, 61_000, 61_000, 10_000, "h2")
            .unwrap();
        assert_eq!(
            outcome,
            ResumptionOutcome9::Refused(ResumptionRefusal9::TicketExpired)
        );
        // Claimed age far from the server's measurement.
        let outcome = store
            .resume9(&[5], &binder, hello, 1_000, 50_000, 10_000, "h2")
            .unwrap();
        assert_eq!(
            outcome,
            ResumptionOutcome9::Refused(ResumptionRefusal9::AgeSkew)
        );
        // Clean attempt: no early data allowance.
        let age = ticket.obfuscated_age9(50_000);
        let outcome = store
            .resume9(&[5], &binder, hello, age, 50_000, 10_000, "h2")
            .unwrap();
        assert_eq!(outcome, ResumptionOutcome9::AcceptedNoEarlyData);
        // Lifetime clamps at 7 days.
        let clamped = store.issue9(vec![6], vec![1u8; 32], 0, u32::MAX, 0, 0, "h2");
        assert_eq!(clamped.lifetime_secs, MAX_TICKET_LIFETIME9);
    }

    #[test]
    fn partitioned_cookies_stay_with_their_site() {
        assert_eq!(site_of_host9("ads.tracker.example"), "tracker.example");
        assert_eq!(site_of_host9("EXAMPLE.com."), "example.com");
        assert_eq!(site_of_host9("localhost"), "localhost");
        let mut jar = PartitionedJar9::new();
        jar.set9("ads.tracker.example", "news.example", "id", "n1", true);
        jar.set9("ads.tracker.example", "shop.example", "id", "s1", true);
        jar.set9("ads.tracker.example", "news.example", "plain", "p", false);
        assert_eq!(jar.len9(), 3);
        let under_news = jar.send9("ads.tracker.example", "www.news.example");
        assert_eq!(
            under_news,
            vec![
                ("id".to_string(), "n1".to_string()),
                ("plain".to_string(), "p".to_string())
            ]
        );
        let under_shop = jar.send9("ads.tracker.example", "shop.example");
        assert_eq!(
            under_shop,
            vec![
                ("id".to_string(), "s1".to_string()),
                ("plain".to_string(), "p".to_string())
            ]
        );
        let under_other = jar.send9("ads.tracker.example", "blog.example");
        assert_eq!(under_other, vec![("plain".to_string(), "p".to_string())]);
        assert_eq!(jar.sets9(), 3);
        assert_eq!(jar.sends9(), 5);
    }
}
