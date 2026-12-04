//! Networking round 10 (Milestone 100): HTTP/2 flow
//! control (RFC 7540 section 6.9: connection and stream
//! windows, WINDOW_UPDATE validation against the 2^31-1
//! ceiling, SETTINGS_INITIAL_WINDOW_SIZE deltas applied
//! to every open stream) with dependency-tree bandwidth
//! reweighting (section 5.3: weights and exclusive
//! dependencies decide how a byte budget splits across
//! ready streams); a DNS cache with TTL expiry, negative
//! caching bounded by the SOA TTL, CNAME chain following
//! with loop detection, and a stale-while-revalidate
//! window; WebSocket permessage-deflate negotiation
//! (RFC 7692: offer parsing, window-bits validation,
//! context-takeover agreement); and URL session task
//! metrics aggregation (per-phase timings, redirect
//! accounting, percentile summaries). Clocks are
//! caller-driven so tests are deterministic.

use std::collections::BTreeMap;

use crate::NetworkError;

fn h2_err(message: impl Into<String>) -> NetworkError {
    NetworkError::Http2(message.into())
}

fn dns_err(message: impl Into<String>) -> NetworkError {
    NetworkError::Transport(format!("DNS: {}", message.into()))
}

// ---------------------------------------------------------------------
// HTTP/2 flow control and dependency reweighting
// ---------------------------------------------------------------------

/// The largest legal flow-control window (2^31 - 1).
pub const MAX_WINDOW10: i64 = (1 << 31) - 1;
/// The default initial window (2^16 - 1).
pub const DEFAULT_WINDOW10: i64 = 65_535;

/// One stream's flow-control and dependency state.
#[derive(Debug, Clone)]
struct Stream10 {
    window: i64,
    parent: u32,
    weight: u32,
    exclusive: bool,
    ready: bool,
    sent: u64,
}

/// HTTP/2 flow control over a connection window plus
/// per-stream windows, with a dependency tree whose
/// weights split a send budget across ready streams.
#[derive(Debug)]
pub struct FlowControl10 {
    connection_window: i64,
    initial_window: i64,
    streams: BTreeMap<u32, Stream10>,
    updates: u64,
    stalls: u64,
}

impl Default for FlowControl10 {
    fn default() -> Self {
        Self::new()
    }
}

impl FlowControl10 {
    pub fn new() -> Self {
        Self {
            connection_window: DEFAULT_WINDOW10,
            initial_window: DEFAULT_WINDOW10,
            streams: BTreeMap::new(),
            updates: 0,
            stalls: 0,
        }
    }

    /// Open a stream under `parent` (0 = root) with the
    /// given weight (1..=256).
    pub fn open_stream10(
        &mut self,
        stream_id: u32,
        parent: u32,
        weight: u32,
        exclusive: bool,
    ) -> Result<(), NetworkError> {
        if stream_id == 0 {
            return Err(h2_err("stream 0 is the connection"));
        }
        if !(1..=256).contains(&weight) {
            return Err(h2_err(format!("weight {weight} outside 1..=256")));
        }
        if self.streams.contains_key(&stream_id) {
            return Err(h2_err(format!("stream {stream_id} already open")));
        }
        if exclusive {
            // An exclusive child takes the parent's other
            // children under itself.
            for stream in self.streams.values_mut() {
                if stream.parent == parent {
                    stream.parent = stream_id;
                }
            }
        }
        self.streams.insert(
            stream_id,
            Stream10 {
                window: self.initial_window,
                parent,
                weight,
                exclusive,
                ready: true,
                sent: 0,
            },
        );
        Ok(())
    }

    pub fn close_stream10(&mut self, stream_id: u32) -> bool {
        self.streams.remove(&stream_id).is_some()
    }

    /// Bytes that may be sent on a stream right now: the
    /// smaller of the stream and connection windows,
    /// floored at zero.
    pub fn sendable10(&self, stream_id: u32) -> i64 {
        match self.streams.get(&stream_id) {
            Some(stream) => stream.window.min(self.connection_window).max(0),
            None => 0,
        }
    }

    /// Send `bytes` on a stream, consuming both windows.
    /// Sending past either window is refused and counted
    /// as a stall.
    pub fn send_data10(&mut self, stream_id: u32, bytes: i64) -> Result<(), NetworkError> {
        if bytes < 0 {
            return Err(h2_err("negative DATA length"));
        }
        let sendable = self.sendable10(stream_id);
        if bytes > sendable {
            self.stalls += 1;
            return Err(h2_err(format!(
                "DATA of {bytes} bytes exceeds sendable {sendable} on stream {stream_id}"
            )));
        }
        self.connection_window -= bytes;
        if let Some(stream) = self.streams.get_mut(&stream_id) {
            stream.window -= bytes;
            stream.sent += bytes as u64;
        }
        Ok(())
    }

    /// Apply a WINDOW_UPDATE. Stream 0 grows the
    /// connection window. A zero increment, or a window
    /// past 2^31-1, is a flow-control error.
    pub fn window_update10(&mut self, stream_id: u32, increment: i64) -> Result<(), NetworkError> {
        if increment <= 0 {
            return Err(h2_err("WINDOW_UPDATE increment must be positive"));
        }
        if stream_id == 0 {
            if self.connection_window + increment > MAX_WINDOW10 {
                return Err(h2_err("connection window exceeds 2^31-1"));
            }
            self.connection_window += increment;
        } else {
            let stream = self
                .streams
                .get_mut(&stream_id)
                .ok_or_else(|| h2_err(format!("WINDOW_UPDATE for unknown stream {stream_id}")))?;
            if stream.window + increment > MAX_WINDOW10 {
                return Err(h2_err(format!(
                    "stream {stream_id} window exceeds 2^31-1"
                )));
            }
            stream.window += increment;
        }
        self.updates += 1;
        Ok(())
    }

    /// Change SETTINGS_INITIAL_WINDOW_SIZE: every open
    /// stream's window moves by the delta (and may go
    /// negative, which simply blocks sending).
    pub fn set_initial_window10(&mut self, new_initial: i64) -> Result<(), NetworkError> {
        if !(0..=MAX_WINDOW10).contains(&new_initial) {
            return Err(h2_err(format!(
                "initial window {new_initial} outside 0..=2^31-1"
            )));
        }
        let delta = new_initial - self.initial_window;
        self.initial_window = new_initial;
        for stream in self.streams.values_mut() {
            stream.window += delta;
        }
        Ok(())
    }

    /// Change a stream's weight and parent (a PRIORITY
    /// frame). Exclusive reparenting moves the new
    /// parent's other children under this stream.
    pub fn reprioritize10(
        &mut self,
        stream_id: u32,
        parent: u32,
        weight: u32,
        exclusive: bool,
    ) -> Result<(), NetworkError> {
        if !(1..=256).contains(&weight) {
            return Err(h2_err(format!("weight {weight} outside 1..=256")));
        }
        if parent == stream_id {
            return Err(h2_err("a stream cannot depend on itself"));
        }
        if !self.streams.contains_key(&stream_id) {
            return Err(h2_err(format!("PRIORITY for unknown stream {stream_id}")));
        }
        if exclusive {
            for (id, stream) in self.streams.iter_mut() {
                if stream.parent == parent && *id != stream_id {
                    stream.parent = stream_id;
                }
            }
        }
        let stream = self.streams.get_mut(&stream_id).expect("checked above");
        stream.parent = parent;
        stream.weight = weight;
        stream.exclusive = exclusive;
        Ok(())
    }

    pub fn set_ready10(&mut self, stream_id: u32, ready: bool) {
        if let Some(stream) = self.streams.get_mut(&stream_id) {
            stream.ready = ready;
        }
    }

    /// Split `budget` bytes across ready streams in
    /// proportion to their weights, capped by each
    /// stream's sendable window. Remainder bytes go to
    /// the largest fractional shares (largest-remainder
    /// method), and bytes a capped stream cannot take
    /// are redistributed to the others.
    pub fn allocate_budget10(&self, budget: i64) -> BTreeMap<u32, i64> {
        let mut allocation: BTreeMap<u32, i64> = BTreeMap::new();
        if budget <= 0 {
            return allocation;
        }
        let mut remaining = budget;
        let mut active: Vec<u32> = self
            .streams
            .iter()
            .filter(|(_, s)| s.ready && self.sendable10_for(s) > 0)
            .map(|(id, _)| *id)
            .collect();
        while remaining > 0 && !active.is_empty() {
            let total_weight: i64 = active
                .iter()
                .map(|id| self.streams[id].weight as i64)
                .sum();
            if total_weight == 0 {
                break;
            }
            // Largest-remainder proportional split of the
            // remaining budget over the active set.
            let mut shares: Vec<(u32, i64, i64)> = active
                .iter()
                .map(|id| {
                    let raw = remaining * self.streams[id].weight as i64;
                    (*id, raw / total_weight, raw % total_weight)
                })
                .collect();
            let mut handed_out: i64 = shares.iter().map(|(_, base, _)| base).sum();
            shares.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
            for share in shares.iter_mut() {
                if handed_out >= remaining {
                    break;
                }
                share.1 += 1;
                handed_out += 1;
            }
            let mut next_active = Vec::new();
            let mut spent = 0i64;
            for (id, share, _) in shares {
                let cap = self.sendable10(id) - allocation.get(&id).copied().unwrap_or(0);
                let grant = share.min(cap).max(0);
                *allocation.entry(id).or_insert(0) += grant;
                spent += grant;
                if grant < share && cap > grant {
                    next_active.push(id);
                } else if cap > grant {
                    next_active.push(id);
                }
            }
            if spent == 0 {
                break;
            }
            remaining -= spent;
            // Streams still below their cap stay active
            // for another redistribution round.
            active = next_active
                .into_iter()
                .filter(|id| {
                    self.sendable10(*id) - allocation.get(id).copied().unwrap_or(0) > 0
                })
                .collect();
        }
        allocation.retain(|_, bytes| *bytes > 0);
        allocation
    }

    fn sendable10_for(&self, stream: &Stream10) -> i64 {
        stream.window.min(self.connection_window).max(0)
    }

    pub fn connection_window10(&self) -> i64 {
        self.connection_window
    }

    pub fn stream_window10(&self, stream_id: u32) -> Option<i64> {
        self.streams.get(&stream_id).map(|s| s.window)
    }

    pub fn parent_of10(&self, stream_id: u32) -> Option<u32> {
        self.streams.get(&stream_id).map(|s| s.parent)
    }

    pub fn update_count10(&self) -> u64 {
        self.updates
    }

    pub fn stall_count10(&self) -> u64 {
        self.stalls
    }
}

// ---------------------------------------------------------------------
// DNS cache
// ---------------------------------------------------------------------

/// One cached DNS answer.
#[derive(Debug, Clone)]
struct DnsEntry10 {
    addresses: Vec<String>,
    cname: Option<String>,
    negative: bool,
    stored_at: i64,
    ttl: i64,
    last_used: u64,
}

/// A DNS cache with TTL expiry, negative caching,
/// CNAME following, and stale-while-revalidate.
#[derive(Debug)]
pub struct DnsCache10 {
    entries: BTreeMap<String, DnsEntry10>,
    capacity: usize,
    stale_window: i64,
    clock: u64,
    hits: u64,
    misses: u64,
    negative_hits: u64,
    stale_hits: u64,
}

/// What a lookup found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DnsAnswer10 {
    Addresses(Vec<String>),
    Negative,
    Stale(Vec<String>),
    Miss,
}

fn normalize_name10(name: &str) -> String {
    name.trim().trim_end_matches('.').to_ascii_lowercase()
}

impl DnsCache10 {
    pub fn new(capacity: usize, stale_window_secs: i64) -> Self {
        Self {
            entries: BTreeMap::new(),
            capacity: capacity.max(1),
            stale_window: stale_window_secs.max(0),
            clock: 0,
            hits: 0,
            misses: 0,
            negative_hits: 0,
            stale_hits: 0,
        }
    }

    /// Store a positive answer. A CNAME-only answer
    /// stores the alias; the target must be stored
    /// separately for the chain to resolve.
    pub fn store10(
        &mut self,
        name: &str,
        addresses: Vec<String>,
        cname: Option<String>,
        ttl_secs: i64,
        now: i64,
    ) {
        if ttl_secs <= 0 {
            return; // a zero TTL is never cached
        }
        self.clock += 1;
        let key = normalize_name10(name);
        self.entries.insert(
            key,
            DnsEntry10 {
                addresses,
                cname: cname.map(|c| normalize_name10(&c)),
                negative: false,
                stored_at: now,
                ttl: ttl_secs,
                last_used: self.clock,
            },
        );
        self.evict10();
    }

    /// Store a negative answer (NXDOMAIN or NODATA).
    /// The negative TTL is the smaller of the SOA TTL
    /// and the SOA minimum, per RFC 2308.
    pub fn store_negative10(&mut self, name: &str, soa_ttl: i64, soa_minimum: i64, now: i64) {
        let ttl = soa_ttl.min(soa_minimum);
        if ttl <= 0 {
            return;
        }
        self.clock += 1;
        self.entries.insert(
            normalize_name10(name),
            DnsEntry10 {
                addresses: Vec::new(),
                cname: None,
                negative: true,
                stored_at: now,
                ttl,
                last_used: self.clock,
            },
        );
        self.evict10();
    }

    fn evict10(&mut self) {
        while self.entries.len() > self.capacity {
            let victim = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| k.clone());
            match victim {
                Some(key) => {
                    self.entries.remove(&key);
                }
                None => break,
            }
        }
    }

    /// Look up a name, following CNAME chains (at most
    /// 8 hops; a loop is an error). Expired entries
    /// inside the stale window answer as `Stale` so the
    /// caller can revalidate in the background.
    pub fn lookup10(&mut self, name: &str, now: i64) -> Result<DnsAnswer10, NetworkError> {
        self.clock += 1;
        let mut current = normalize_name10(name);
        let mut seen: Vec<String> = Vec::new();
        for _ in 0..8 {
            if seen.contains(&current) {
                return Err(dns_err(format!("CNAME loop at {current}")));
            }
            seen.push(current.clone());
            let entry = match self.entries.get(&current) {
                Some(entry) => entry.clone(),
                None => {
                    self.misses += 1;
                    return Ok(DnsAnswer10::Miss);
                }
            };
            if let Some(stored) = self.entries.get_mut(&current) {
                stored.last_used = self.clock;
            }
            let age = now - entry.stored_at;
            if entry.negative {
                if age < entry.ttl {
                    self.negative_hits += 1;
                    return Ok(DnsAnswer10::Negative);
                }
                self.entries.remove(&current);
                self.misses += 1;
                return Ok(DnsAnswer10::Miss);
            }
            if !entry.addresses.is_empty() {
                if age < entry.ttl {
                    self.hits += 1;
                    return Ok(DnsAnswer10::Addresses(entry.addresses));
                }
                if age < entry.ttl + self.stale_window {
                    self.stale_hits += 1;
                    return Ok(DnsAnswer10::Stale(entry.addresses));
                }
                self.entries.remove(&current);
                self.misses += 1;
                return Ok(DnsAnswer10::Miss);
            }
            match entry.cname {
                Some(target) => {
                    if age >= entry.ttl + self.stale_window {
                        self.entries.remove(&current);
                        self.misses += 1;
                        return Ok(DnsAnswer10::Miss);
                    }
                    current = target;
                }
                None => {
                    self.misses += 1;
                    return Ok(DnsAnswer10::Miss);
                }
            }
        }
        Err(dns_err("CNAME chain longer than 8 hops"))
    }

    /// Remaining TTL for a fresh entry, if any.
    pub fn remaining_ttl10(&self, name: &str, now: i64) -> Option<i64> {
        let entry = self.entries.get(&normalize_name10(name))?;
        let remaining = entry.ttl - (now - entry.stored_at);
        if remaining > 0 {
            Some(remaining)
        } else {
            None
        }
    }

    pub fn len10(&self) -> usize {
        self.entries.len()
    }

    pub fn stats10(&self) -> (u64, u64, u64, u64) {
        (self.hits, self.misses, self.negative_hits, self.stale_hits)
    }
}

// ---------------------------------------------------------------------
// WebSocket permessage-deflate negotiation (RFC 7692)
// ---------------------------------------------------------------------

/// A parsed permessage-deflate offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeflateOffer10 {
    pub server_no_context_takeover: bool,
    pub client_no_context_takeover: bool,
    pub server_max_window_bits: Option<u8>,
    pub client_max_window_bits: Option<u8>,
}

/// Parse one `permessage-deflate` extension offer from
/// a Sec-WebSocket-Extensions header value. Unknown
/// parameters are refused, as RFC 7692 requires the
/// offer to fail rather than be half-understood.
pub fn parse_deflate_offer10(header: &str) -> Result<Option<DeflateOffer10>, NetworkError> {
    for extension in header.split(',') {
        let mut parts = extension.split(';').map(|p| p.trim());
        let name = parts.next().unwrap_or("");
        if !name.eq_ignore_ascii_case("permessage-deflate") {
            continue;
        }
        let mut offer = DeflateOffer10 {
            server_no_context_takeover: false,
            client_no_context_takeover: false,
            server_max_window_bits: None,
            client_max_window_bits: None,
        };
        for param in parts {
            if param.is_empty() {
                continue;
            }
            let (key, value) = match param.split_once('=') {
                Some((k, v)) => (k.trim().to_ascii_lowercase(), Some(v.trim().trim_matches('"'))),
                None => (param.to_ascii_lowercase(), None),
            };
            match key.as_str() {
                "server_no_context_takeover" => {
                    if value.is_some() {
                        return Err(h2_err("server_no_context_takeover takes no value"));
                    }
                    offer.server_no_context_takeover = true;
                }
                "client_no_context_takeover" => {
                    if value.is_some() {
                        return Err(h2_err("client_no_context_takeover takes no value"));
                    }
                    offer.client_no_context_takeover = true;
                }
                "server_max_window_bits" => {
                    offer.server_max_window_bits = Some(parse_window_bits10(value)?);
                }
                "client_max_window_bits" => {
                    // In an offer the client may omit the
                    // value to say "any"; that reads as 15.
                    offer.client_max_window_bits = Some(match value {
                        Some(v) => parse_window_bits10(Some(v))?,
                        None => 15,
                    });
                }
                other => {
                    return Err(h2_err(format!(
                        "unknown permessage-deflate parameter {other}"
                    )));
                }
            }
        }
        return Ok(Some(offer));
    }
    Ok(None)
}

fn parse_window_bits10(value: Option<&str>) -> Result<u8, NetworkError> {
    let text = value.ok_or_else(|| h2_err("window bits parameter needs a value"))?;
    let bits: u8 = text
        .parse()
        .map_err(|_| h2_err(format!("window bits {text} is not a number")))?;
    if !(8..=15).contains(&bits) {
        return Err(h2_err(format!("window bits {bits} outside 8..=15")));
    }
    Ok(bits)
}

/// The negotiated permessage-deflate parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeflateNegotiated10 {
    pub server_no_context_takeover: bool,
    pub client_no_context_takeover: bool,
    pub server_window_bits: u8,
    pub client_window_bits: u8,
}

impl DeflateNegotiated10 {
    /// The response header value the server sends back.
    pub fn response_header10(&self) -> String {
        let mut out = String::from("permessage-deflate");
        if self.server_no_context_takeover {
            out.push_str("; server_no_context_takeover");
        }
        if self.client_no_context_takeover {
            out.push_str("; client_no_context_takeover");
        }
        if self.server_window_bits < 15 {
            out.push_str(&format!("; server_max_window_bits={}", self.server_window_bits));
        }
        if self.client_window_bits < 15 {
            out.push_str(&format!("; client_max_window_bits={}", self.client_window_bits));
        }
        out
    }

    /// Whether a message of this size is worth
    /// compressing: below the threshold the DEFLATE
    /// framing overhead costs more than it saves.
    pub fn should_compress10(&self, payload_len: usize) -> bool {
        payload_len >= 64
    }
}

/// Negotiate against server policy: the server may cap
/// window bits below what the client offered and may
/// demand no-context-takeover on either side.
pub fn negotiate_deflate10(
    offer: &DeflateOffer10,
    server_max_bits: u8,
    demand_server_no_takeover: bool,
    demand_client_no_takeover: bool,
) -> DeflateNegotiated10 {
    let server_bits = offer
        .server_max_window_bits
        .unwrap_or(15)
        .min(server_max_bits.clamp(8, 15));
    let client_bits = offer
        .client_max_window_bits
        .unwrap_or(15)
        .min(server_max_bits.clamp(8, 15));
    DeflateNegotiated10 {
        server_no_context_takeover: offer.server_no_context_takeover
            || demand_server_no_takeover,
        client_no_context_takeover: offer.client_no_context_takeover
            || demand_client_no_takeover,
        server_window_bits: server_bits,
        client_window_bits: client_bits,
    }
}

// ---------------------------------------------------------------------
// URL session task metrics
// ---------------------------------------------------------------------

/// Timing phases of one URL session task, in
/// milliseconds from task start. `None` phases did not
/// happen (no DNS for an IP literal, no TLS for http).
#[derive(Debug, Clone, Default)]
pub struct TaskPhases10 {
    pub dns_ms: Option<i64>,
    pub connect_ms: Option<i64>,
    pub tls_ms: Option<i64>,
    pub request_ms: i64,
    pub response_ms: i64,
    pub bytes_received: u64,
    pub redirects: u32,
    pub reused_connection: bool,
}

impl TaskPhases10 {
    /// Total task time. A reused connection has no DNS,
    /// connect, or TLS phase by definition.
    pub fn total_ms10(&self) -> i64 {
        let setup = if self.reused_connection {
            0
        } else {
            self.dns_ms.unwrap_or(0) + self.connect_ms.unwrap_or(0) + self.tls_ms.unwrap_or(0)
        };
        setup + self.request_ms + self.response_ms
    }

    /// Time to first byte: everything up to the end of
    /// the request phase.
    pub fn ttfb_ms10(&self) -> i64 {
        self.total_ms10() - self.response_ms
    }

    /// Effective throughput in bytes per second over
    /// the response phase.
    pub fn throughput_bps10(&self) -> u64 {
        if self.response_ms <= 0 {
            return 0;
        }
        self.bytes_received * 1000 / self.response_ms as u64
    }
}

/// Aggregates task metrics across many tasks.
#[derive(Debug, Default)]
pub struct MetricsAggregator10 {
    tasks: Vec<TaskPhases10>,
}

impl MetricsAggregator10 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record10(&mut self, phases: TaskPhases10) {
        self.tasks.push(phases);
    }

    pub fn task_count10(&self) -> usize {
        self.tasks.len()
    }

    pub fn total_bytes10(&self) -> u64 {
        self.tasks.iter().map(|t| t.bytes_received).sum()
    }

    pub fn total_redirects10(&self) -> u32 {
        self.tasks.iter().map(|t| t.redirects).sum()
    }

    pub fn reused_share10(&self) -> f64 {
        if self.tasks.is_empty() {
            return 0.0;
        }
        let reused = self.tasks.iter().filter(|t| t.reused_connection).count();
        reused as f64 / self.tasks.len() as f64
    }

    /// Mean of one phase over the tasks that have it.
    pub fn phase_mean10(&self, phase: &str) -> Option<f64> {
        let values: Vec<i64> = self
            .tasks
            .iter()
            .filter_map(|t| match phase {
                "dns" => t.dns_ms,
                "connect" => t.connect_ms,
                "tls" => t.tls_ms,
                "request" => Some(t.request_ms),
                "response" => Some(t.response_ms),
                "total" => Some(t.total_ms10()),
                "ttfb" => Some(t.ttfb_ms10()),
                _ => None,
            })
            .collect();
        if values.is_empty() {
            return None;
        }
        Some(values.iter().sum::<i64>() as f64 / values.len() as f64)
    }

    /// Nearest-rank percentile of total task time.
    pub fn total_percentile10(&self, percentile: u32) -> Option<i64> {
        if self.tasks.is_empty() {
            return None;
        }
        let mut totals: Vec<i64> = self.tasks.iter().map(|t| t.total_ms10()).collect();
        totals.sort_unstable();
        let rank = ((percentile.clamp(1, 100) as usize) * totals.len()).div_ceil(100);
        Some(totals[rank.saturating_sub(1).min(totals.len() - 1)])
    }

    /// The slowest task by total time.
    pub fn slowest10(&self) -> Option<&TaskPhases10> {
        self.tasks.iter().max_by_key(|t| t.total_ms10())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flow_control_send_and_update() {
        let mut fc = FlowControl10::new();
        fc.open_stream10(1, 0, 16, false).unwrap();
        assert_eq!(fc.sendable10(1), 65_535);
        fc.send_data10(1, 65_535).unwrap();
        assert_eq!(fc.sendable10(1), 0);
        assert!(fc.send_data10(1, 1).is_err());
        assert_eq!(fc.stall_count10(), 1);
        fc.window_update10(1, 1000).unwrap();
        // Connection window is still exhausted.
        assert_eq!(fc.sendable10(1), 0);
        fc.window_update10(0, 2000).unwrap();
        assert_eq!(fc.sendable10(1), 1000);
        assert_eq!(fc.update_count10(), 2);
    }

    #[test]
    fn window_update_validation() {
        let mut fc = FlowControl10::new();
        fc.open_stream10(1, 0, 16, false).unwrap();
        assert!(fc.window_update10(1, 0).is_err());
        assert!(fc.window_update10(99, 10).is_err());
        assert!(fc.window_update10(1, MAX_WINDOW10).is_err());
        fc.window_update10(1, MAX_WINDOW10 - 65_535).unwrap();
        assert_eq!(fc.stream_window10(1), Some(MAX_WINDOW10));
    }

    #[test]
    fn initial_window_delta_moves_streams() {
        let mut fc = FlowControl10::new();
        fc.open_stream10(1, 0, 16, false).unwrap();
        fc.send_data10(1, 65_535).unwrap();
        fc.set_initial_window10(100).unwrap();
        // Window went negative: sending stays blocked
        // until updates cover the deficit.
        assert_eq!(fc.stream_window10(1), Some(-65_435));
        fc.window_update10(1, 65_435).unwrap();
        assert_eq!(fc.stream_window10(1), Some(0));
        fc.window_update10(0, 65_535).unwrap();
        fc.window_update10(1, 50).unwrap();
        assert_eq!(fc.sendable10(1), 50);
    }

    #[test]
    fn exclusive_dependency_reparents() {
        let mut fc = FlowControl10::new();
        fc.open_stream10(1, 0, 16, false).unwrap();
        fc.open_stream10(3, 0, 16, false).unwrap();
        fc.open_stream10(5, 0, 16, true).unwrap();
        assert_eq!(fc.parent_of10(1), Some(5));
        assert_eq!(fc.parent_of10(3), Some(5));
        assert_eq!(fc.parent_of10(5), Some(0));
        fc.reprioritize10(1, 0, 200, false).unwrap();
        assert_eq!(fc.parent_of10(1), Some(0));
        assert!(fc.reprioritize10(1, 1, 16, false).is_err());
        assert!(fc.open_stream10(7, 0, 0, false).is_err());
    }

    #[test]
    fn budget_split_by_weight_with_caps() {
        let mut fc = FlowControl10::new();
        fc.open_stream10(1, 0, 1, false).unwrap();
        fc.open_stream10(3, 0, 3, false).unwrap();
        let alloc = fc.allocate_budget10(400);
        assert_eq!(alloc.get(&1), Some(&100));
        assert_eq!(alloc.get(&3), Some(&300));
        // Cap stream 3 by draining most of its window;
        // the leftover redistributes to stream 1.
        fc.send_data10(3, 65_435).unwrap();
        fc.window_update10(0, 65_435).unwrap();
        let alloc = fc.allocate_budget10(400);
        assert_eq!(alloc.get(&3), Some(&100));
        assert_eq!(alloc.get(&1), Some(&300));
        // Not-ready streams get nothing.
        fc.set_ready10(1, false);
        let alloc = fc.allocate_budget10(400);
        assert_eq!(alloc.get(&1), None);
        assert_eq!(alloc.get(&3), Some(&100));
    }

    #[test]
    fn dns_positive_and_ttl() {
        let mut cache = DnsCache10::new(10, 30);
        cache.store10("Example.COM.", vec!["192.0.2.1".into()], None, 60, 1000);
        assert_eq!(
            cache.lookup10("example.com", 1030).unwrap(),
            DnsAnswer10::Addresses(vec!["192.0.2.1".into()])
        );
        assert_eq!(cache.remaining_ttl10("example.com", 1030), Some(30));
        // Past TTL but inside the stale window.
        assert_eq!(
            cache.lookup10("example.com", 1075).unwrap(),
            DnsAnswer10::Stale(vec!["192.0.2.1".into()])
        );
        // Past the stale window: gone.
        assert_eq!(cache.lookup10("example.com", 1100).unwrap(), DnsAnswer10::Miss);
        assert_eq!(cache.stats10(), (1, 1, 0, 1));
    }

    #[test]
    fn dns_negative_caching() {
        let mut cache = DnsCache10::new(10, 0);
        cache.store_negative10("nope.example", 300, 60, 0);
        assert_eq!(cache.lookup10("nope.example", 30).unwrap(), DnsAnswer10::Negative);
        assert_eq!(cache.lookup10("nope.example", 61).unwrap(), DnsAnswer10::Miss);
        assert_eq!(cache.stats10().2, 1);
    }

    #[test]
    fn dns_cname_chain_and_loop() {
        let mut cache = DnsCache10::new(10, 0);
        cache.store10("www.example", vec![], Some("cdn.example".into()), 60, 0);
        cache.store10("cdn.example", vec!["203.0.113.7".into()], None, 60, 0);
        assert_eq!(
            cache.lookup10("www.example", 10).unwrap(),
            DnsAnswer10::Addresses(vec!["203.0.113.7".into()])
        );
        cache.store10("a.example", vec![], Some("b.example".into()), 60, 0);
        cache.store10("b.example", vec![], Some("a.example".into()), 60, 0);
        assert!(cache.lookup10("a.example", 10).is_err());
    }

    #[test]
    fn dns_lru_eviction() {
        let mut cache = DnsCache10::new(2, 0);
        cache.store10("a.example", vec!["192.0.2.1".into()], None, 60, 0);
        cache.store10("b.example", vec!["192.0.2.2".into()], None, 60, 0);
        let _ = cache.lookup10("a.example", 1).unwrap();
        cache.store10("c.example", vec!["192.0.2.3".into()], None, 60, 0);
        assert_eq!(cache.len10(), 2);
        assert_eq!(cache.lookup10("b.example", 2).unwrap(), DnsAnswer10::Miss);
        assert_ne!(cache.lookup10("a.example", 2).unwrap(), DnsAnswer10::Miss);
    }

    #[test]
    fn deflate_offer_parsing() {
        let offer = parse_deflate_offer10(
            "permessage-deflate; client_max_window_bits; server_no_context_takeover",
        )
        .unwrap()
        .unwrap();
        assert!(offer.server_no_context_takeover);
        assert_eq!(offer.client_max_window_bits, Some(15));
        assert_eq!(offer.server_max_window_bits, None);
        let offer = parse_deflate_offer10("permessage-deflate; server_max_window_bits=12")
            .unwrap()
            .unwrap();
        assert_eq!(offer.server_max_window_bits, Some(12));
        assert!(parse_deflate_offer10("permessage-deflate; server_max_window_bits=7").is_err());
        assert!(parse_deflate_offer10("permessage-deflate; bogus_param").is_err());
        assert_eq!(parse_deflate_offer10("x-other-ext").unwrap(), None);
    }

    #[test]
    fn deflate_negotiation_caps_bits() {
        let offer = DeflateOffer10 {
            server_no_context_takeover: false,
            client_no_context_takeover: false,
            server_max_window_bits: Some(15),
            client_max_window_bits: Some(15),
        };
        let negotiated = negotiate_deflate10(&offer, 12, true, false);
        assert_eq!(negotiated.server_window_bits, 12);
        assert_eq!(negotiated.client_window_bits, 12);
        assert!(negotiated.server_no_context_takeover);
        assert!(!negotiated.client_no_context_takeover);
        assert_eq!(
            negotiated.response_header10(),
            "permessage-deflate; server_no_context_takeover; server_max_window_bits=12; client_max_window_bits=12"
        );
        assert!(!negotiated.should_compress10(10));
        assert!(negotiated.should_compress10(1000));
    }

    #[test]
    fn task_metrics_aggregation() {
        let mut agg = MetricsAggregator10::new();
        agg.record10(TaskPhases10 {
            dns_ms: Some(10),
            connect_ms: Some(20),
            tls_ms: Some(30),
            request_ms: 5,
            response_ms: 100,
            bytes_received: 50_000,
            redirects: 1,
            reused_connection: false,
        });
        agg.record10(TaskPhases10 {
            dns_ms: None,
            connect_ms: None,
            tls_ms: None,
            request_ms: 5,
            response_ms: 50,
            bytes_received: 10_000,
            redirects: 0,
            reused_connection: true,
        });
        assert_eq!(agg.task_count10(), 2);
        assert_eq!(agg.total_bytes10(), 60_000);
        assert_eq!(agg.total_redirects10(), 1);
        assert_eq!(agg.reused_share10(), 0.5);
        assert_eq!(agg.phase_mean10("dns"), Some(10.0));
        assert_eq!(agg.phase_mean10("total"), Some(110.0));
        assert_eq!(agg.total_percentile10(50), Some(55));
        assert_eq!(agg.total_percentile10(100), Some(165));
        assert_eq!(agg.slowest10().unwrap().total_ms10(), 165);
        assert_eq!(agg.slowest10().unwrap().ttfb_ms10(), 65);
        assert_eq!(agg.slowest10().unwrap().throughput_bps10(), 500_000);
    }
}
