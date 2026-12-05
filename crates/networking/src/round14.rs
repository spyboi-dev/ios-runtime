//! Networking round 14 (Milestone 116):
//! `H3Mux14`, HTTP/3 stream multiplexing (RFC 9114
//! stream identifiers by initiator and
//! directionality, the stream state machine with
//! reset and stop-sending, MAX_STREAMS credit
//! accounting, RFC 9218 urgency/incremental
//! scheduling order); `DnsCache14`, a DNS
//! resolver cache (per-record TTLs, negative
//! caching with the SOA minimum, CNAME chain
//! following with loop detection, a stale window
//! served while revalidation is pending, LRU
//! eviction under a record cap);
//! `CtPolicy14`, Certificate Transparency policy
//! evaluation (SCTs counted per distinct log,
//! embedded/OCSP/TLS-extension sources, the
//! two-SCT rule for certificates issued after
//! the policy date, SCT timestamps bounded by
//! the certificate validity window); and
//! `Revalidation14`, HTTP cache revalidation
//! (conditional request generation from ETag and
//! Last-Modified, 304 header merging, Vary
//! matching, stale-while-revalidate and
//! stale-if-error serving windows).

use std::collections::{HashMap, HashSet, VecDeque};

// ---------------------------------------------------------------------
// HTTP/3 stream multiplexing (RFC 9114 sections 2.1, 5)
// ---------------------------------------------------------------------

/// Who opened the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum H3Initiator14 {
    Client,
    Server,
}

/// Stream directionality.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum H3Direction14 {
    Bidirectional,
    Unidirectional,
}

/// The stream identifier encodes initiator and
/// directionality in its two low bits.
pub fn h3_stream_id14(initiator: H3Initiator14, direction: H3Direction14, index: u64) -> u64 {
    let low = match (initiator, direction) {
        (H3Initiator14::Client, H3Direction14::Bidirectional) => 0,
        (H3Initiator14::Server, H3Direction14::Bidirectional) => 1,
        (H3Initiator14::Client, H3Direction14::Unidirectional) => 2,
        (H3Initiator14::Server, H3Direction14::Unidirectional) => 3,
    };
    index * 4 + low
}

/// Classify a stream identifier.
pub fn h3_classify14(id: u64) -> (H3Initiator14, H3Direction14) {
    match id % 4 {
        0 => (H3Initiator14::Client, H3Direction14::Bidirectional),
        1 => (H3Initiator14::Server, H3Direction14::Bidirectional),
        2 => (H3Initiator14::Client, H3Direction14::Unidirectional),
        _ => (H3Initiator14::Server, H3Direction14::Unidirectional),
    }
}

/// RFC 9114 stream states, collapsed to the
/// observable transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum H3StreamState14 {
    Open,
    HalfClosedLocal,
    HalfClosedRemote,
    Closed,
    Reset,
}

/// Why a stream operation was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum H3Error14 {
    /// No MAX_STREAMS credit remains for this
    /// stream class; the peer must wait for a
    /// MAX_STREAMS update.
    StreamLimitReached { direction: H3Direction14 },
    /// The stream id is not one this endpoint
    /// may open (wrong initiator bits).
    WrongInitiator { id: u64 },
    /// The stream is not open for sending.
    NotWritable { id: u64 },
    /// The stream does not exist.
    UnknownStream { id: u64 },
    /// A unidirectional stream was asked to
    /// receive.
    NotReadable { id: u64 },
}

/// One multiplexed stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct H3Stream14 {
    pub id: u64,
    pub state: H3StreamState14,
    pub urgency: u8,
    pub incremental: bool,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub reset_code: Option<u64>,
}

/// The client-side multiplexer. Stream credit is
/// tracked per directionality: opening a stream
/// spends one credit, and the peer's MAX_STREAMS
/// frame raises the cumulative limit (never
/// lowers it). Scheduling follows RFC 9218:
/// lower urgency first, non-incremental streams
/// drain before incremental ones at the same
/// urgency.
#[derive(Debug, Clone)]
pub struct H3Mux14 {
    streams: HashMap<u64, H3Stream14>,
    next_bidi_index: u64,
    next_uni_index: u64,
    bidi_limit: u64,
    uni_limit: u64,
    bidi_opened: u64,
    uni_opened: u64,
}

impl H3Mux14 {
    pub fn new(bidi_limit: u64, uni_limit: u64) -> Self {
        Self {
            streams: HashMap::new(),
            next_bidi_index: 0,
            next_uni_index: 0,
            bidi_limit,
            uni_limit,
            bidi_opened: 0,
            uni_opened: 0,
        }
    }

    /// Open a client-initiated stream. Refused
    /// when the cumulative count reaches the
    /// peer's limit.
    pub fn open(&mut self, direction: H3Direction14) -> Result<u64, H3Error14> {
        match direction {
            H3Direction14::Bidirectional => {
                if self.bidi_opened >= self.bidi_limit {
                    return Err(H3Error14::StreamLimitReached { direction });
                }
                let id = h3_stream_id14(
                    H3Initiator14::Client,
                    direction,
                    self.next_bidi_index,
                );
                self.next_bidi_index += 1;
                self.bidi_opened += 1;
                self.streams.insert(
                    id,
                    H3Stream14 {
                        id,
                        state: H3StreamState14::Open,
                        urgency: 3,
                        incremental: false,
                        bytes_sent: 0,
                        bytes_received: 0,
                        reset_code: None,
                    },
                );
                Ok(id)
            }
            H3Direction14::Unidirectional => {
                if self.uni_opened >= self.uni_limit {
                    return Err(H3Error14::StreamLimitReached { direction });
                }
                let id = h3_stream_id14(
                    H3Initiator14::Client,
                    direction,
                    self.next_uni_index,
                );
                self.next_uni_index += 1;
                self.uni_opened += 1;
                self.streams.insert(
                    id,
                    H3Stream14 {
                        id,
                        state: H3StreamState14::Open,
                        urgency: 3,
                        incremental: false,
                        bytes_sent: 0,
                        bytes_received: 0,
                        reset_code: None,
                    },
                );
                Ok(id)
            }
        }
    }

    /// Accept a peer-initiated stream. Server
    /// bidirectional streams and server
    /// unidirectional streams are both legal;
    /// client-bit ids from the peer are not.
    pub fn accept_peer(&mut self, id: u64) -> Result<(), H3Error14> {
        let (initiator, _) = h3_classify14(id);
        if initiator != H3Initiator14::Server {
            return Err(H3Error14::WrongInitiator { id });
        }
        self.streams.entry(id).or_insert(H3Stream14 {
            id,
            state: H3StreamState14::Open,
            urgency: 3,
            incremental: false,
            bytes_sent: 0,
            bytes_received: 0,
            reset_code: None,
        });
        Ok(())
    }

    /// Raise a cumulative stream limit from a
    /// MAX_STREAMS frame. Limits never decrease.
    pub fn raise_limit(&mut self, direction: H3Direction14, limit: u64) {
        match direction {
            H3Direction14::Bidirectional => self.bidi_limit = self.bidi_limit.max(limit),
            H3Direction14::Unidirectional => self.uni_limit = self.uni_limit.max(limit),
        }
    }

    pub fn send(&mut self, id: u64, bytes: u64) -> Result<(), H3Error14> {
        let stream = self
            .streams
            .get_mut(&id)
            .ok_or(H3Error14::UnknownStream { id })?;
        match stream.state {
            H3StreamState14::Open | H3StreamState14::HalfClosedRemote => {
                stream.bytes_sent += bytes;
                Ok(())
            }
            _ => Err(H3Error14::NotWritable { id }),
        }
    }

    pub fn receive(&mut self, id: u64, bytes: u64) -> Result<(), H3Error14> {
        let (_, direction) = h3_classify14(id);
        let (initiator, _) = h3_classify14(id);
        if direction == H3Direction14::Unidirectional && initiator == H3Initiator14::Client {
            return Err(H3Error14::NotReadable { id });
        }
        let stream = self
            .streams
            .get_mut(&id)
            .ok_or(H3Error14::UnknownStream { id })?;
        match stream.state {
            H3StreamState14::Open | H3StreamState14::HalfClosedLocal => {
                stream.bytes_received += bytes;
                Ok(())
            }
            _ => Err(H3Error14::NotReadable { id }),
        }
    }

    /// Send FIN: our sending side closes.
    pub fn finish_sending(&mut self, id: u64) -> Result<(), H3Error14> {
        let stream = self
            .streams
            .get_mut(&id)
            .ok_or(H3Error14::UnknownStream { id })?;
        stream.state = match stream.state {
            H3StreamState14::Open => H3StreamState14::HalfClosedLocal,
            H3StreamState14::HalfClosedRemote => H3StreamState14::Closed,
            other => other,
        };
        Ok(())
    }

    /// Receive FIN: the peer's sending side
    /// closes.
    pub fn finish_receiving(&mut self, id: u64) -> Result<(), H3Error14> {
        let stream = self
            .streams
            .get_mut(&id)
            .ok_or(H3Error14::UnknownStream { id })?;
        stream.state = match stream.state {
            H3StreamState14::Open => H3StreamState14::HalfClosedRemote,
            H3StreamState14::HalfClosedLocal => H3StreamState14::Closed,
            other => other,
        };
        Ok(())
    }

    /// Reset the stream (RESET_STREAM). The
    /// stream leaves the writable set at once.
    pub fn reset(&mut self, id: u64, code: u64) -> Result<(), H3Error14> {
        let stream = self
            .streams
            .get_mut(&id)
            .ok_or(H3Error14::UnknownStream { id })?;
        stream.state = H3StreamState14::Reset;
        stream.reset_code = Some(code);
        Ok(())
    }

    pub fn set_priority(&mut self, id: u64, urgency: u8, incremental: bool) {
        if let Some(stream) = self.streams.get_mut(&id) {
            stream.urgency = urgency.min(7);
            stream.incremental = incremental;
        }
    }

    /// Writable streams in scheduling order:
    /// urgency ascending, non-incremental before
    /// incremental at equal urgency, then id.
    pub fn scheduling_order(&self) -> Vec<u64> {
        let mut writable: Vec<&H3Stream14> = self
            .streams
            .values()
            .filter(|s| {
                matches!(
                    s.state,
                    H3StreamState14::Open | H3StreamState14::HalfClosedRemote
                )
            })
            .collect();
        writable.sort_by_key(|s| (s.urgency, s.incremental, s.id));
        writable.iter().map(|s| s.id).collect()
    }

    pub fn stream(&self, id: u64) -> Option<&H3Stream14> {
        self.streams.get(&id)
    }

    pub fn open_count(&self) -> usize {
        self.streams
            .values()
            .filter(|s| s.state != H3StreamState14::Closed && s.state != H3StreamState14::Reset)
            .count()
    }

    pub fn bidi_credit_left(&self) -> u64 {
        self.bidi_limit.saturating_sub(self.bidi_opened)
    }
}

// ---------------------------------------------------------------------
// DNS resolver cache
// ---------------------------------------------------------------------

/// Record types the cache stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DnsType14 {
    A,
    Aaaa,
    Cname,
}

/// One cached answer set for a name and type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsEntry14 {
    pub name: String,
    pub record_type: DnsType14,
    pub values: Vec<String>,
    pub stored_at_ms: u64,
    pub ttl_ms: u64,
}

/// A cached negative answer (NXDOMAIN or
/// NODATA), kept for the SOA minimum TTL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsNegative14 {
    pub name: String,
    pub record_type: DnsType14,
    pub stored_at_ms: u64,
    pub ttl_ms: u64,
}

/// What a lookup found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DnsLookup14 {
    /// Fresh addresses (after CNAME following).
    Addresses { values: Vec<String>, via_cname: Vec<String> },
    /// Past TTL but inside the stale window:
    /// served while a refresh runs.
    Stale { values: Vec<String>, via_cname: Vec<String> },
    /// A cached negative answer is still valid.
    Negative,
    /// Nothing usable cached.
    Miss,
    /// The CNAME chain loops.
    CnameLoop { chain: Vec<String> },
}

/// A bounded resolver cache. Positive entries
/// live for their TTL, then for a stale window
/// during which they are served marked stale;
/// negative entries live for the SOA minimum.
/// CNAMEs are followed across cached entries
/// with loop detection and a hop cap. The cache
/// holds at most `cap` entries (positive plus
/// negative), evicting least recently used.
#[derive(Debug, Clone)]
pub struct DnsCache14 {
    positives: HashMap<(String, DnsType14), DnsEntry14>,
    negatives: HashMap<(String, DnsType14), DnsNegative14>,
    order: VecDeque<(String, DnsType14, bool)>,
    cap: usize,
    stale_window_ms: u64,
}

const MAX_CNAME_HOPS14: usize = 8;

impl DnsCache14 {
    pub fn new(cap: usize, stale_window_ms: u64) -> Self {
        Self {
            positives: HashMap::new(),
            negatives: HashMap::new(),
            order: VecDeque::new(),
            cap,
            stale_window_ms,
        }
    }

    fn touch(&mut self, key: (String, DnsType14, bool)) {
        self.order.retain(|k| *k != key);
        self.order.push_back(key);
        while self.order.len() > self.cap {
            if let Some((name, ty, negative)) = self.order.pop_front() {
                if negative {
                    self.negatives.remove(&(name, ty));
                } else {
                    self.positives.remove(&(name, ty));
                }
            }
        }
    }

    pub fn store(&mut self, entry: DnsEntry14) {
        let key = (entry.name.clone(), entry.record_type);
        self.negatives.remove(&key);
        self.positives.insert(key.clone(), entry);
        self.touch((key.0, key.1, false));
    }

    pub fn store_negative(&mut self, negative: DnsNegative14) {
        let key = (negative.name.clone(), negative.record_type);
        self.positives.remove(&key);
        self.negatives.insert(key.clone(), negative);
        self.touch((key.0, key.1, true));
    }

    fn fresh(&self, stored_at_ms: u64, ttl_ms: u64, now_ms: u64) -> bool {
        now_ms < stored_at_ms.saturating_add(ttl_ms)
    }

    fn stale_usable(&self, stored_at_ms: u64, ttl_ms: u64, now_ms: u64) -> bool {
        now_ms
            < stored_at_ms
                .saturating_add(ttl_ms)
                .saturating_add(self.stale_window_ms)
    }

    /// Look up addresses for a name, following
    /// cached CNAMEs. A fresh negative for the
    /// original name or any chain hop answers
    /// Negative.
    pub fn lookup(&mut self, name: &str, record_type: DnsType14, now_ms: u64) -> DnsLookup14 {
        let mut chain: Vec<String> = Vec::new();
        let mut current = name.to_string();
        let mut seen: HashSet<String> = HashSet::new();
        loop {
            if !seen.insert(current.clone()) {
                chain.push(current);
                return DnsLookup14::CnameLoop { chain };
            }
            if chain.len() > MAX_CNAME_HOPS14 {
                return DnsLookup14::CnameLoop { chain };
            }
            // A cached CNAME redirects before the
            // address lookup at this hop.
            if record_type != DnsType14::Cname {
                if let Some(cname) = self
                    .positives
                    .get(&(current.clone(), DnsType14::Cname))
                    .cloned()
                {
                    if self.fresh(cname.stored_at_ms, cname.ttl_ms, now_ms)
                        || self.stale_usable(cname.stored_at_ms, cname.ttl_ms, now_ms)
                    {
                        if let Some(target) = cname.values.first() {
                            chain.push(current.clone());
                            current = target.clone();
                            continue;
                        }
                    }
                }
            }
            if let Some(entry) = self
                .positives
                .get(&(current.clone(), record_type))
                .cloned()
            {
                self.touch((current.clone(), record_type, false));
                if self.fresh(entry.stored_at_ms, entry.ttl_ms, now_ms) {
                    return DnsLookup14::Addresses {
                        values: entry.values,
                        via_cname: chain,
                    };
                }
                if self.stale_usable(entry.stored_at_ms, entry.ttl_ms, now_ms) {
                    return DnsLookup14::Stale {
                        values: entry.values,
                        via_cname: chain,
                    };
                }
                return DnsLookup14::Miss;
            }
            if let Some(negative) = self
                .negatives
                .get(&(current.clone(), record_type))
                .cloned()
            {
                if self.fresh(negative.stored_at_ms, negative.ttl_ms, now_ms) {
                    return DnsLookup14::Negative;
                }
                return DnsLookup14::Miss;
            }
            return DnsLookup14::Miss;
        }
    }

    pub fn len(&self) -> usize {
        self.positives.len() + self.negatives.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

// ---------------------------------------------------------------------
// Certificate Transparency policy
// ---------------------------------------------------------------------

/// Where an SCT was delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SctSource14 {
    Embedded,
    Ocsp,
    TlsExtension,
}

/// One Signed Certificate Timestamp, reduced to
/// the fields policy checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sct14 {
    pub log_id: String,
    pub timestamp_ms: u64,
    pub source: SctSource14,
    /// The signature verified against the log's
    /// key (checked by the caller).
    pub signature_valid: bool,
}

/// The certificate facts policy needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CtCert14 {
    pub not_before_ms: u64,
    pub not_after_ms: u64,
    pub is_ev: bool,
}

/// Why CT policy refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CtError14 {
    /// Fewer distinct qualifying logs than the
    /// policy requires.
    TooFewLogs { have: usize, need: usize },
    /// An SCT predates the certificate or
    /// postdates its expiry.
    SctOutsideValidity { log_id: String },
    /// An SCT signature did not verify.
    BadSignature { log_id: String },
    /// The log is not on the trusted list.
    UntrustedLog { log_id: String },
}

/// CT policy: certificates issued on or after
/// `two_sct_since_ms` need SCTs from two
/// distinct trusted logs; earlier certificates
/// need one. EV certificates always need two.
/// SCTs must verify, come from trusted logs,
/// and carry timestamps inside the validity
/// window (an SCT timestamped before issuance
/// or after expiry cannot belong to this
/// certificate).
#[derive(Debug, Clone)]
pub struct CtPolicy14 {
    pub trusted_logs: HashSet<String>,
    pub two_sct_since_ms: u64,
}

impl CtPolicy14 {
    pub fn required_logs(&self, cert: &CtCert14) -> usize {
        if cert.is_ev || cert.not_before_ms >= self.two_sct_since_ms {
            2
        } else {
            1
        }
    }

    /// Evaluate a certificate's SCTs. Returns
    /// the distinct qualifying log ids on
    /// success.
    pub fn evaluate(&self, cert: &CtCert14, scts: &[Sct14]) -> Result<Vec<String>, CtError14> {
        let mut qualifying: Vec<String> = Vec::new();
        for sct in scts {
            if !self.trusted_logs.contains(&sct.log_id) {
                return Err(CtError14::UntrustedLog {
                    log_id: sct.log_id.clone(),
                });
            }
            if !sct.signature_valid {
                return Err(CtError14::BadSignature {
                    log_id: sct.log_id.clone(),
                });
            }
            if sct.timestamp_ms < cert.not_before_ms || sct.timestamp_ms > cert.not_after_ms {
                return Err(CtError14::SctOutsideValidity {
                    log_id: sct.log_id.clone(),
                });
            }
            if !qualifying.contains(&sct.log_id) {
                qualifying.push(sct.log_id.clone());
            }
        }
        let need = self.required_logs(cert);
        if qualifying.len() < need {
            return Err(CtError14::TooFewLogs {
                have: qualifying.len(),
                need,
            });
        }
        Ok(qualifying)
    }
}

// ---------------------------------------------------------------------
// HTTP cache revalidation (RFC 9111 sections 4.3, 5.2)
// ---------------------------------------------------------------------

/// The stored response a cache holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredResponse14 {
    pub etag: Option<String>,
    pub last_modified_ms: Option<u64>,
    pub stored_at_ms: u64,
    pub max_age_ms: u64,
    pub stale_while_revalidate_ms: u64,
    pub stale_if_error_ms: u64,
    pub must_revalidate: bool,
    pub vary: Vec<String>,
    pub request_headers: HashMap<String, String>,
    pub headers: HashMap<String, String>,
}

/// What the cache should do for a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevalidationAction14 {
    /// Serve the stored response as fresh.
    ServeFresh,
    /// Serve stale now and revalidate in the
    /// background.
    ServeStaleAndRevalidate,
    /// Revalidate before serving; the
    /// conditional headers to send.
    Revalidate { if_none_match: Option<String>, if_modified_since_ms: Option<u64> },
    /// No stored response matches (Vary or
    /// absence): fetch unconditionally.
    Fetch,
}

/// Build the revalidation decision for a stored
/// response. Vary mismatch means the stored
/// response is a different variant and cannot
/// be used or revalidated against.
pub fn revalidation_action14(
    stored: Option<&StoredResponse14>,
    request_headers: &HashMap<String, String>,
    now_ms: u64,
) -> RevalidationAction14 {
    let stored = match stored {
        Some(s) => s,
        None => return RevalidationAction14::Fetch,
    };
    for name in &stored.vary {
        let stored_value = stored.request_headers.get(name);
        let request_value = request_headers.get(name);
        if stored_value != request_value {
            return RevalidationAction14::Fetch;
        }
    }
    let age = now_ms.saturating_sub(stored.stored_at_ms);
    if age < stored.max_age_ms {
        return RevalidationAction14::ServeFresh;
    }
    if !stored.must_revalidate && age < stored.max_age_ms + stored.stale_while_revalidate_ms {
        return RevalidationAction14::ServeStaleAndRevalidate;
    }
    RevalidationAction14::Revalidate {
        if_none_match: stored.etag.clone(),
        if_modified_since_ms: stored.last_modified_ms,
    }
}

/// Whether a stale response may be served when
/// revalidation fails with an error
/// (stale-if-error). must-revalidate forbids
/// it outright.
pub fn serve_stale_on_error14(stored: &StoredResponse14, now_ms: u64) -> bool {
    if stored.must_revalidate {
        return false;
    }
    let age = now_ms.saturating_sub(stored.stored_at_ms);
    age < stored.max_age_ms + stored.stale_if_error_ms
}

/// Merge a 304 response's headers into the
/// stored response (RFC 9111 section 4.3.4):
/// the 304's headers replace stored ones,
/// except hop-by-hop and content headers the
/// 304 must not update; freshness restarts from
/// the 304's Cache-Control when present.
pub fn merge_30414(
    stored: &StoredResponse14,
    not_modified_headers: &HashMap<String, String>,
    now_ms: u64,
) -> StoredResponse14 {
    const SKIP: [&str; 4] = ["content-length", "content-type", "transfer-encoding", "connection"];
    let mut merged = stored.clone();
    for (name, value) in not_modified_headers {
        let lower = name.to_ascii_lowercase();
        if SKIP.contains(&lower.as_str()) {
            continue;
        }
        merged.headers.insert(lower, value.clone());
    }
    merged.stored_at_ms = now_ms;
    if let Some(cc) = not_modified_headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("cache-control"))
        .map(|(_, v)| v.clone())
    {
        if let Some(max_age) = parse_max_age14(&cc) {
            merged.max_age_ms = max_age * 1000;
        }
        merged.must_revalidate = cc.to_ascii_lowercase().contains("must-revalidate");
    }
    if let Some(etag) = not_modified_headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("etag"))
        .map(|(_, v)| v.clone())
    {
        merged.etag = Some(etag);
    }
    merged
}

/// Parse `max-age=N` (seconds) from a
/// Cache-Control value.
pub fn parse_max_age14(cache_control: &str) -> Option<u64> {
    for directive in cache_control.split(',') {
        let directive = directive.trim();
        if let Some(rest) = directive.to_ascii_lowercase().strip_prefix("max-age=") {
            return rest.trim().parse().ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn stream_ids_encode_initiator_and_direction() {
        assert_eq!(
            h3_stream_id14(H3Initiator14::Client, H3Direction14::Bidirectional, 0),
            0
        );
        assert_eq!(
            h3_stream_id14(H3Initiator14::Client, H3Direction14::Bidirectional, 3),
            12
        );
        assert_eq!(
            h3_stream_id14(H3Initiator14::Server, H3Direction14::Unidirectional, 2),
            11
        );
        assert_eq!(
            h3_classify14(6),
            (H3Initiator14::Client, H3Direction14::Unidirectional)
        );
        assert_eq!(
            h3_classify14(5),
            (H3Initiator14::Server, H3Direction14::Bidirectional)
        );
    }

    #[test]
    fn stream_credit_limits_opening_until_raised() {
        let mut mux = H3Mux14::new(2, 1);
        assert_eq!(mux.open(H3Direction14::Bidirectional).unwrap(), 0);
        assert_eq!(mux.open(H3Direction14::Bidirectional).unwrap(), 4);
        assert_eq!(
            mux.open(H3Direction14::Bidirectional),
            Err(H3Error14::StreamLimitReached {
                direction: H3Direction14::Bidirectional
            })
        );
        assert_eq!(mux.bidi_credit_left(), 0);
        // MAX_STREAMS raises the cumulative limit;
        // a lower value never reduces it.
        mux.raise_limit(H3Direction14::Bidirectional, 1);
        assert_eq!(mux.bidi_credit_left(), 0);
        mux.raise_limit(H3Direction14::Bidirectional, 3);
        assert_eq!(mux.open(H3Direction14::Bidirectional).unwrap(), 8);
    }

    #[test]
    fn stream_states_gate_sending_and_receiving() {
        let mut mux = H3Mux14::new(4, 4);
        let id = mux.open(H3Direction14::Bidirectional).unwrap();
        mux.send(id, 100).unwrap();
        mux.finish_sending(id).unwrap();
        assert_eq!(
            mux.send(id, 1),
            Err(H3Error14::NotWritable { id })
        );
        // Half-closed local can still receive.
        mux.receive(id, 50).unwrap();
        mux.finish_receiving(id).unwrap();
        assert_eq!(mux.stream(id).unwrap().state, H3StreamState14::Closed);
        assert_eq!(mux.open_count(), 0);
    }

    #[test]
    fn client_unidirectional_streams_refuse_receives() {
        let mut mux = H3Mux14::new(4, 4);
        let id = mux.open(H3Direction14::Unidirectional).unwrap();
        assert_eq!(id, 2);
        assert_eq!(
            mux.receive(id, 1),
            Err(H3Error14::NotReadable { id })
        );
        mux.send(id, 10).unwrap();
        assert_eq!(mux.stream(id).unwrap().bytes_sent, 10);
    }

    #[test]
    fn peer_streams_must_carry_server_bits() {
        let mut mux = H3Mux14::new(4, 4);
        mux.accept_peer(3).unwrap(); // server uni
        mux.accept_peer(1).unwrap(); // server bidi
        assert_eq!(
            mux.accept_peer(0),
            Err(H3Error14::WrongInitiator { id: 0 })
        );
        mux.receive(3, 7).unwrap();
        assert_eq!(mux.stream(3).unwrap().bytes_received, 7);
    }

    #[test]
    fn reset_removes_stream_from_schedule() {
        let mut mux = H3Mux14::new(4, 4);
        let a = mux.open(H3Direction14::Bidirectional).unwrap();
        let b = mux.open(H3Direction14::Bidirectional).unwrap();
        mux.set_priority(a, 0, false);
        mux.set_priority(b, 7, false);
        assert_eq!(mux.scheduling_order(), vec![a, b]);
        mux.reset(a, 0x10c).unwrap();
        assert_eq!(mux.scheduling_order(), vec![b]);
        assert_eq!(mux.stream(a).unwrap().reset_code, Some(0x10c));
    }

    #[test]
    fn scheduling_orders_by_urgency_then_incremental() {
        let mut mux = H3Mux14::new(8, 0);
        let a = mux.open(H3Direction14::Bidirectional).unwrap();
        let b = mux.open(H3Direction14::Bidirectional).unwrap();
        let c = mux.open(H3Direction14::Bidirectional).unwrap();
        mux.set_priority(a, 3, true);
        mux.set_priority(b, 3, false);
        mux.set_priority(c, 1, true);
        assert_eq!(mux.scheduling_order(), vec![c, b, a]);
    }

    fn dns_entry(name: &str, ty: DnsType14, values: &[&str], at: u64, ttl: u64) -> DnsEntry14 {
        DnsEntry14 {
            name: name.to_string(),
            record_type: ty,
            values: values.iter().map(|v| v.to_string()).collect(),
            stored_at_ms: at,
            ttl_ms: ttl,
        }
    }

    #[test]
    fn dns_fresh_then_stale_then_miss() {
        let mut cache = DnsCache14::new(16, 5_000);
        cache.store(dns_entry("example.com", DnsType14::A, &["192.0.2.1"], 0, 10_000));
        assert_eq!(
            cache.lookup("example.com", DnsType14::A, 5_000),
            DnsLookup14::Addresses {
                values: vec!["192.0.2.1".to_string()],
                via_cname: vec![]
            }
        );
        assert!(matches!(
            cache.lookup("example.com", DnsType14::A, 12_000),
            DnsLookup14::Stale { .. }
        ));
        assert_eq!(
            cache.lookup("example.com", DnsType14::A, 16_000),
            DnsLookup14::Miss
        );
    }

    #[test]
    fn dns_negative_answers_expire() {
        let mut cache = DnsCache14::new(16, 0);
        cache.store_negative(DnsNegative14 {
            name: "nope.example".to_string(),
            record_type: DnsType14::A,
            stored_at_ms: 0,
            ttl_ms: 60_000,
        });
        assert_eq!(
            cache.lookup("nope.example", DnsType14::A, 30_000),
            DnsLookup14::Negative
        );
        assert_eq!(
            cache.lookup("nope.example", DnsType14::A, 61_000),
            DnsLookup14::Miss
        );
        // A later positive replaces the negative.
        cache.store(dns_entry("nope.example", DnsType14::A, &["192.0.2.2"], 61_000, 10_000));
        assert!(matches!(
            cache.lookup("nope.example", DnsType14::A, 62_000),
            DnsLookup14::Addresses { .. }
        ));
    }

    #[test]
    fn dns_follows_cname_chains() {
        let mut cache = DnsCache14::new(16, 0);
        cache.store(dns_entry("www.example.com", DnsType14::Cname, &["cdn.example.net"], 0, 10_000));
        cache.store(dns_entry("cdn.example.net", DnsType14::A, &["192.0.2.9"], 0, 10_000));
        assert_eq!(
            cache.lookup("www.example.com", DnsType14::A, 1_000),
            DnsLookup14::Addresses {
                values: vec!["192.0.2.9".to_string()],
                via_cname: vec!["www.example.com".to_string()]
            }
        );
    }

    #[test]
    fn dns_cname_loops_are_reported() {
        let mut cache = DnsCache14::new(16, 0);
        cache.store(dns_entry("a.example", DnsType14::Cname, &["b.example"], 0, 10_000));
        cache.store(dns_entry("b.example", DnsType14::Cname, &["a.example"], 0, 10_000));
        assert!(matches!(
            cache.lookup("a.example", DnsType14::A, 1_000),
            DnsLookup14::CnameLoop { .. }
        ));
    }

    #[test]
    fn dns_cache_evicts_least_recently_used() {
        let mut cache = DnsCache14::new(2, 0);
        cache.store(dns_entry("a.example", DnsType14::A, &["192.0.2.1"], 0, 10_000));
        cache.store(dns_entry("b.example", DnsType14::A, &["192.0.2.2"], 0, 10_000));
        // Touch a so b becomes the LRU victim.
        cache.lookup("a.example", DnsType14::A, 100);
        cache.store(dns_entry("c.example", DnsType14::A, &["192.0.2.3"], 0, 10_000));
        assert_eq!(cache.len(), 2);
        assert_eq!(
            cache.lookup("b.example", DnsType14::A, 200),
            DnsLookup14::Miss
        );
        assert!(matches!(
            cache.lookup("a.example", DnsType14::A, 200),
            DnsLookup14::Addresses { .. }
        ));
    }

    fn ct_policy() -> CtPolicy14 {
        CtPolicy14 {
            trusted_logs: ["log-a".to_string(), "log-b".to_string()].into_iter().collect(),
            two_sct_since_ms: 1_000_000,
        }
    }

    fn sct(log: &str, at: u64) -> Sct14 {
        Sct14 {
            log_id: log.to_string(),
            timestamp_ms: at,
            source: SctSource14::Embedded,
            signature_valid: true,
        }
    }

    #[test]
    fn ct_requires_two_distinct_logs_for_new_certs() {
        let policy = ct_policy();
        let cert = CtCert14 {
            not_before_ms: 2_000_000,
            not_after_ms: 9_000_000,
            is_ev: false,
        };
        // Two SCTs from the same log count once.
        assert_eq!(
            policy.evaluate(&cert, &[sct("log-a", 2_100_000), sct("log-a", 2_200_000)]),
            Err(CtError14::TooFewLogs { have: 1, need: 2 })
        );
        let ok = policy
            .evaluate(&cert, &[sct("log-a", 2_100_000), sct("log-b", 2_200_000)])
            .unwrap();
        assert_eq!(ok.len(), 2);
    }

    #[test]
    fn ct_older_certs_need_one_log_but_ev_needs_two() {
        let policy = ct_policy();
        let old = CtCert14 {
            not_before_ms: 500_000,
            not_after_ms: 9_000_000,
            is_ev: false,
        };
        assert!(policy.evaluate(&old, &[sct("log-a", 600_000)]).is_ok());
        let ev = CtCert14 { is_ev: true, ..old };
        assert_eq!(
            policy.evaluate(&ev, &[sct("log-a", 600_000)]),
            Err(CtError14::TooFewLogs { have: 1, need: 2 })
        );
    }

    #[test]
    fn ct_refuses_untrusted_bad_and_stale_scts() {
        let policy = ct_policy();
        let cert = CtCert14 {
            not_before_ms: 2_000_000,
            not_after_ms: 9_000_000,
            is_ev: false,
        };
        assert_eq!(
            policy.evaluate(&cert, &[sct("rogue", 2_100_000)]),
            Err(CtError14::UntrustedLog {
                log_id: "rogue".to_string()
            })
        );
        let mut bad = sct("log-a", 2_100_000);
        bad.signature_valid = false;
        assert!(matches!(
            policy.evaluate(&cert, &[bad]),
            Err(CtError14::BadSignature { .. })
        ));
        assert!(matches!(
            policy.evaluate(&cert, &[sct("log-a", 1_000_000)]),
            Err(CtError14::SctOutsideValidity { .. })
        ));
    }

    fn stored() -> StoredResponse14 {
        StoredResponse14 {
            etag: Some("\"abc\"".to_string()),
            last_modified_ms: Some(1_000),
            stored_at_ms: 10_000,
            max_age_ms: 5_000,
            stale_while_revalidate_ms: 2_000,
            stale_if_error_ms: 10_000,
            must_revalidate: false,
            vary: vec!["accept-language".to_string()],
            request_headers: headers(&[("accept-language", "en")]),
            headers: headers(&[("content-type", "text/html")]),
        }
    }

    #[test]
    fn revalidation_serves_fresh_then_stale_then_conditional() {
        let s = stored();
        let req = headers(&[("accept-language", "en")]);
        assert_eq!(
            revalidation_action14(Some(&s), &req, 12_000),
            RevalidationAction14::ServeFresh
        );
        assert_eq!(
            revalidation_action14(Some(&s), &req, 16_000),
            RevalidationAction14::ServeStaleAndRevalidate
        );
        assert_eq!(
            revalidation_action14(Some(&s), &req, 20_000),
            RevalidationAction14::Revalidate {
                if_none_match: Some("\"abc\"".to_string()),
                if_modified_since_ms: Some(1_000)
            }
        );
    }

    #[test]
    fn revalidation_vary_mismatch_fetches() {
        let s = stored();
        let req = headers(&[("accept-language", "fr")]);
        assert_eq!(
            revalidation_action14(Some(&s), &req, 12_000),
            RevalidationAction14::Fetch
        );
        assert_eq!(
            revalidation_action14(None, &req, 12_000),
            RevalidationAction14::Fetch
        );
    }

    #[test]
    fn must_revalidate_blocks_stale_serving() {
        let mut s = stored();
        s.must_revalidate = true;
        let req = headers(&[("accept-language", "en")]);
        assert!(matches!(
            revalidation_action14(Some(&s), &req, 16_000),
            RevalidationAction14::Revalidate { .. }
        ));
        assert!(!serve_stale_on_error14(&s, 16_000));
        let s2 = stored();
        assert!(serve_stale_on_error14(&s2, 20_000));
        assert!(!serve_stale_on_error14(&s2, 26_000));
    }

    #[test]
    fn merge_304_updates_freshness_and_keeps_content_headers() {
        let s = stored();
        let nm = headers(&[
            ("cache-control", "max-age=60"),
            ("content-type", "text/plain"),
            ("etag", "\"def\""),
            ("x-custom", "1"),
        ]);
        let merged = merge_30414(&s, &nm, 30_000);
        assert_eq!(merged.max_age_ms, 60_000);
        assert_eq!(merged.stored_at_ms, 30_000);
        assert_eq!(merged.etag, Some("\"def\"".to_string()));
        // The 304's content-type must not replace
        // the stored one.
        assert_eq!(
            merged.headers.get("content-type").map(|v| v.as_str()),
            Some("text/html")
        );
        assert_eq!(merged.headers.get("x-custom").map(|v| v.as_str()), Some("1"));
    }

    #[test]
    fn parse_max_age_reads_directives() {
        assert_eq!(parse_max_age14("public, max-age=300"), Some(300));
        assert_eq!(parse_max_age14("no-store"), None);
        assert_eq!(parse_max_age14("MAX-AGE=5"), Some(5));
    }
}
