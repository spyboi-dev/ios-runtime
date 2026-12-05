//! Networking round 15 (Milestone 120):
//! `QuicCongestion15`, QUIC congestion control
//! (slow start and congestion avoidance over a
//! byte window, loss halving once per recovery
//! period, persistent-congestion collapse to the
//! minimum window, EWMA round-trip estimation,
//! pacing-rate derivation); `Http2Push15`,
//! HTTP/2 server push (PUSH_PROMISE validation,
//! a pushed-response cache matched to later
//! requests, client cancellation, concurrent-push
//! limits, expiry); `Pac15`, proxy auto-config
//! evaluation (proxy-chain parsing, the PAC
//! helper predicates `isPlainHostName`,
//! `dnsDomainIs`, `localHostOrDomainIs`,
//! `isInNet`, and `shExpMatch`, ordered rule
//! evaluation with a DIRECT fallback); and
//! `BandwidthEstimator15`, throughput estimation
//! (per-sample instantaneous rates, an EWMA
//! estimate, a windowed maximum filter, and
//! download-time prediction).

use std::collections::{HashMap, VecDeque};

// ---------------------------------------------------------------------
// QUIC congestion control (RFC 9002 section 7)
// ---------------------------------------------------------------------

/// Why a send was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CongestionError15 {
    /// Bytes in flight already fill the window.
    WindowFull { in_flight: u64, window: u64 },
}

/// A byte-counting congestion controller. The
/// window grows by the acked bytes in slow start
/// (exponential per round trip) and by
/// `mss * acked / window` in congestion
/// avoidance (about one packet per round trip).
/// A loss halves the window into `ssthresh` at
/// most once per recovery period: losses of
/// packets sent before the recovery point do not
/// cut again. Persistent congestion collapses
/// the window to the two-packet minimum.
#[derive(Debug, Clone)]
pub struct QuicCongestion15 {
    pub mss: u64,
    cwnd: u64,
    ssthresh: u64,
    bytes_in_flight: u64,
    recovery_end_pn: Option<u64>,
    smoothed_rtt_ms: Option<f64>,
    rtt_var_ms: f64,
    min_rtt_ms: Option<f64>,
    pub acked_bytes: u64,
    pub lost_bytes: u64,
    pub loss_events: u64,
    pub window_increases: u64,
}

impl QuicCongestion15 {
    /// Initial window: 10 packets, matching the
    /// RFC 9002 recommendation of
    /// min(10 * max_datagram, max(2 * max_datagram, 14720)).
    pub fn new(mss: u64) -> Self {
        let mss = mss.max(1);
        Self {
            mss,
            cwnd: 10 * mss,
            ssthresh: u64::MAX,
            bytes_in_flight: 0,
            recovery_end_pn: None,
            smoothed_rtt_ms: None,
            rtt_var_ms: 0.0,
            min_rtt_ms: None,
            acked_bytes: 0,
            lost_bytes: 0,
            loss_events: 0,
            window_increases: 0,
        }
    }

    pub fn window(&self) -> u64 {
        self.cwnd
    }

    pub fn window_packets(&self) -> u64 {
        self.cwnd / self.mss
    }

    pub fn ssthresh(&self) -> u64 {
        self.ssthresh
    }

    pub fn bytes_in_flight(&self) -> u64 {
        self.bytes_in_flight
    }

    pub fn in_slow_start(&self) -> bool {
        self.cwnd < self.ssthresh
    }

    pub fn smoothed_rtt_ms(&self) -> Option<f64> {
        self.smoothed_rtt_ms
    }

    pub fn min_rtt_ms(&self) -> Option<f64> {
        self.min_rtt_ms
    }

    /// Whether `bytes` more may be sent now. A
    /// single packet is always allowed through an
    /// empty flight so probes can leave.
    pub fn can_send(&self, bytes: u64) -> bool {
        if self.bytes_in_flight == 0 {
            return bytes <= self.cwnd.max(self.mss);
        }
        self.bytes_in_flight + bytes <= self.cwnd
    }

    pub fn on_send(&mut self, bytes: u64) -> Result<(), CongestionError15> {
        if !self.can_send(bytes) {
            return Err(CongestionError15::WindowFull {
                in_flight: self.bytes_in_flight,
                window: self.cwnd,
            });
        }
        self.bytes_in_flight += bytes;
        Ok(())
    }

    fn update_rtt(&mut self, sample_ms: f64) {
        if sample_ms < 0.0 {
            return;
        }
        self.min_rtt_ms = Some(match self.min_rtt_ms {
            Some(m) => m.min(sample_ms),
            None => sample_ms,
        });
        match self.smoothed_rtt_ms {
            None => {
                self.smoothed_rtt_ms = Some(sample_ms);
                self.rtt_var_ms = sample_ms / 2.0;
            }
            Some(smoothed) => {
                self.rtt_var_ms =
                    0.75 * self.rtt_var_ms + 0.25 * (smoothed - sample_ms).abs();
                self.smoothed_rtt_ms = Some(0.875 * smoothed + 0.125 * sample_ms);
            }
        }
    }

    /// Acknowledge `acked` bytes; `largest_acked_pn`
    /// is the highest packet number the ACK covers
    /// and ends any recovery period it passes.
    pub fn on_ack(&mut self, acked: u64, largest_acked_pn: u64, rtt_sample_ms: f64) {
        self.bytes_in_flight = self.bytes_in_flight.saturating_sub(acked);
        self.acked_bytes += acked;
        self.update_rtt(rtt_sample_ms);
        if let Some(end) = self.recovery_end_pn {
            if largest_acked_pn > end {
                self.recovery_end_pn = None;
            }
        }
        if acked == 0 {
            return;
        }
        let before = self.cwnd;
        if self.in_slow_start() {
            self.cwnd += acked;
        } else {
            // Congestion avoidance: grow by about
            // one packet per window of ACKs.
            let growth = (self.mss as u128 * acked as u128 / self.cwnd.max(1) as u128) as u64;
            self.cwnd += growth.max(1);
        }
        if self.cwnd > before {
            self.window_increases += 1;
        }
    }

    /// Declare `lost` bytes lost; the newest lost
    /// packet is `largest_lost_pn`. The window is
    /// halved into ssthresh unless this loss
    /// belongs to the current recovery period.
    pub fn on_loss(&mut self, lost: u64, largest_lost_pn: u64) {
        self.bytes_in_flight = self.bytes_in_flight.saturating_sub(lost);
        self.lost_bytes += lost;
        let in_recovery = match self.recovery_end_pn {
            Some(end) => largest_lost_pn <= end,
            None => false,
        };
        if in_recovery {
            return;
        }
        self.loss_events += 1;
        self.ssthresh = (self.cwnd / 2).max(2 * self.mss);
        self.cwnd = self.ssthresh;
        self.recovery_end_pn = Some(largest_lost_pn);
    }

    /// Persistent congestion: losses spanning the
    /// persistence duration collapse the window to
    /// the minimum and clear ssthresh growth back
    /// to slow start.
    pub fn on_persistent_congestion(&mut self) {
        self.ssthresh = (self.cwnd / 2).max(2 * self.mss);
        self.cwnd = 2 * self.mss;
        self.recovery_end_pn = None;
        self.loss_events += 1;
    }

    /// Pacing rate in bytes per second: the window
    /// drained over one smoothed RTT, with the
    /// 1.25 pacing gain RFC 9002 suggests.
    pub fn pacing_rate_bps(&self) -> Option<u64> {
        let rtt = self.smoothed_rtt_ms?;
        if rtt <= 0.0 {
            return None;
        }
        Some((self.cwnd as f64 * 1.25 * 1000.0 / rtt) as u64)
    }

    /// Probe timeout estimate: smoothed RTT plus
    /// four times the variance (RFC 9002 section
    /// 6.2), at least 1 ms.
    pub fn pto_ms(&self) -> Option<u64> {
        let smoothed = self.smoothed_rtt_ms?;
        Some(((smoothed + 4.0 * self.rtt_var_ms).ceil() as u64).max(1))
    }
}

// ---------------------------------------------------------------------
// HTTP/2 server push (RFC 7540 section 8.2)
// ---------------------------------------------------------------------

/// Lifecycle of a pushed stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushState15 {
    /// PUSH_PROMISE sent; response not complete.
    Promised,
    /// Response received and cached.
    Fulfilled,
    /// A request matched and claimed it.
    Claimed,
    /// The client reset the pushed stream.
    Cancelled,
}

/// Why a push was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushError15 {
    PushDisabled,
    TooManyPushes { limit: usize },
    /// Only safe, cacheable methods may be
    /// promised (GET or HEAD).
    MethodNotCacheable { method: String },
    MissingAuthority,
    MissingPath,
    DuplicatePush { path: String },
    UnknownPush { id: u64 },
    NotFulfilled { id: u64 },
}

/// One promised resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushPromise15 {
    pub id: u64,
    pub parent_stream: u64,
    pub method: String,
    pub authority: String,
    pub path: String,
    pub state: PushState15,
    pub status: Option<u16>,
    pub bytes: u64,
    pub promised_at_ms: u64,
}

/// The push cache: promises are validated, fulfilled
/// responses wait for a matching request, and a
/// match claims the entry exactly once.
#[derive(Debug, Clone)]
pub struct Http2Push15 {
    enabled: bool,
    max_concurrent: usize,
    pushes: HashMap<u64, PushPromise15>,
    next_id: u64,
    pub claimed: u64,
    pub cancelled: u64,
    pub expired: u64,
}

impl Http2Push15 {
    pub fn new(enabled: bool, max_concurrent: usize) -> Self {
        Self {
            enabled,
            max_concurrent,
            pushes: HashMap::new(),
            next_id: 1,
            claimed: 0,
            cancelled: 0,
            expired: 0,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    fn active_count(&self) -> usize {
        self.pushes
            .values()
            .filter(|p| matches!(p.state, PushState15::Promised | PushState15::Fulfilled))
            .count()
    }

    pub fn promise(
        &mut self,
        parent_stream: u64,
        method: &str,
        authority: &str,
        path: &str,
        now_ms: u64,
    ) -> Result<u64, PushError15> {
        if !self.enabled {
            return Err(PushError15::PushDisabled);
        }
        if method != "GET" && method != "HEAD" {
            return Err(PushError15::MethodNotCacheable {
                method: method.to_string(),
            });
        }
        if authority.is_empty() {
            return Err(PushError15::MissingAuthority);
        }
        if path.is_empty() {
            return Err(PushError15::MissingPath);
        }
        if self
            .pushes
            .values()
            .any(|p| {
                p.authority == authority
                    && p.path == path
                    && matches!(p.state, PushState15::Promised | PushState15::Fulfilled)
            })
        {
            return Err(PushError15::DuplicatePush {
                path: path.to_string(),
            });
        }
        if self.active_count() >= self.max_concurrent {
            return Err(PushError15::TooManyPushes {
                limit: self.max_concurrent,
            });
        }
        let id = self.next_id;
        self.next_id += 1;
        self.pushes.insert(
            id,
            PushPromise15 {
                id,
                parent_stream,
                method: method.to_string(),
                authority: authority.to_string(),
                path: path.to_string(),
                state: PushState15::Promised,
                status: None,
                bytes: 0,
                promised_at_ms: now_ms,
            },
        );
        Ok(id)
    }

    /// The pushed response arrived. Only successful
    /// (2xx) responses stay cached; others cancel
    /// the entry.
    pub fn fulfill(&mut self, id: u64, status: u16, bytes: u64) -> Result<(), PushError15> {
        let push = self
            .pushes
            .get_mut(&id)
            .ok_or(PushError15::UnknownPush { id })?;
        if push.state != PushState15::Promised {
            return Err(PushError15::NotFulfilled { id });
        }
        push.status = Some(status);
        push.bytes = bytes;
        if (200..300).contains(&status) {
            push.state = PushState15::Fulfilled;
        } else {
            push.state = PushState15::Cancelled;
            self.cancelled += 1;
        }
        Ok(())
    }

    /// A request arrived: claim a fulfilled push
    /// for the same method, authority, and path.
    /// HEAD requests may claim GET pushes (the
    /// body is discarded by the caller).
    pub fn match_request(&mut self, method: &str, authority: &str, path: &str) -> Option<u64> {
        let id = self
            .pushes
            .values()
            .filter(|p| {
                p.state == PushState15::Fulfilled
                    && p.authority == authority
                    && p.path == path
                    && (p.method == method || (method == "HEAD" && p.method == "GET"))
            })
            .map(|p| p.id)
            .min()?;
        if let Some(push) = self.pushes.get_mut(&id) {
            push.state = PushState15::Claimed;
        }
        self.claimed += 1;
        Some(id)
    }

    /// The client reset the pushed stream
    /// (RST_STREAM with CANCEL or REFUSED_STREAM).
    pub fn cancel(&mut self, id: u64) -> Result<(), PushError15> {
        let push = self
            .pushes
            .get_mut(&id)
            .ok_or(PushError15::UnknownPush { id })?;
        if matches!(push.state, PushState15::Promised | PushState15::Fulfilled) {
            push.state = PushState15::Cancelled;
            self.cancelled += 1;
        }
        Ok(())
    }

    /// Drop unclaimed pushes older than `ttl_ms`.
    /// Returns how many expired.
    pub fn expire(&mut self, now_ms: u64, ttl_ms: u64) -> usize {
        let mut count = 0;
        for push in self.pushes.values_mut() {
            if matches!(push.state, PushState15::Promised | PushState15::Fulfilled)
                && now_ms.saturating_sub(push.promised_at_ms) > ttl_ms
            {
                push.state = PushState15::Cancelled;
                count += 1;
            }
        }
        self.expired += count as u64;
        count
    }

    pub fn get(&self, id: u64) -> Option<&PushPromise15> {
        self.pushes.get(&id)
    }

    pub fn cached_bytes(&self) -> u64 {
        self.pushes
            .values()
            .filter(|p| p.state == PushState15::Fulfilled)
            .map(|p| p.bytes)
            .sum()
    }
}

// ---------------------------------------------------------------------
// Proxy auto-config (PAC) evaluation
// ---------------------------------------------------------------------

/// One directive in a proxy chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyDirective15 {
    Direct,
    Proxy { host: String, port: u16 },
    Socks { host: String, port: u16 },
    Socks5 { host: String, port: u16 },
}

/// Why a proxy chain failed to parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PacError15 {
    EmptyChain,
    UnknownDirective { token: String },
    MissingHostPort { token: String },
    BadPort { token: String },
}

/// Parse a PAC return value such as
/// `"PROXY proxy.example:8080; SOCKS5 socks.example:1080; DIRECT"`.
pub fn parse_proxy_chain15(chain: &str) -> Result<Vec<ProxyDirective15>, PacError15> {
    let mut out = Vec::new();
    for part in chain.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let mut words = part.split_whitespace();
        let keyword = words.next().unwrap_or("");
        match keyword.to_ascii_uppercase().as_str() {
            "DIRECT" => out.push(ProxyDirective15::Direct),
            "PROXY" | "SOCKS" | "SOCKS5" | "SOCKS4" => {
                let hostport = words.next().ok_or(PacError15::MissingHostPort {
                    token: part.to_string(),
                })?;
                let (host, port) = hostport
                    .rsplit_once(':')
                    .ok_or(PacError15::MissingHostPort {
                        token: part.to_string(),
                    })?;
                if host.is_empty() {
                    return Err(PacError15::MissingHostPort {
                        token: part.to_string(),
                    });
                }
                let port: u16 = port.parse().map_err(|_| PacError15::BadPort {
                    token: part.to_string(),
                })?;
                if port == 0 {
                    return Err(PacError15::BadPort {
                        token: part.to_string(),
                    });
                }
                let host = host.to_string();
                out.push(match keyword.to_ascii_uppercase().as_str() {
                    "PROXY" => ProxyDirective15::Proxy { host, port },
                    "SOCKS5" => ProxyDirective15::Socks5 { host, port },
                    _ => ProxyDirective15::Socks { host, port },
                });
            }
            _ => {
                return Err(PacError15::UnknownDirective {
                    token: part.to_string(),
                })
            }
        }
    }
    if out.is_empty() {
        return Err(PacError15::EmptyChain);
    }
    Ok(out)
}

/// PAC `isPlainHostName`: no dots in the host.
pub fn is_plain_hostname15(host: &str) -> bool {
    !host.is_empty() && !host.contains('.')
}

/// PAC `dnsDomainIs`: the host ends with the
/// domain (the domain carries its leading dot in
/// classic PAC scripts; both forms work here).
pub fn dns_domain_is15(host: &str, domain: &str) -> bool {
    let host = host.to_ascii_lowercase();
    let domain = domain.to_ascii_lowercase();
    let domain = domain.trim_start_matches('.');
    host == domain || host.ends_with(&format!(".{domain}"))
}

/// PAC `localHostOrDomainIs`: the host equals
/// the given host, or is its unqualified prefix.
pub fn local_host_or_domain_is15(host: &str, hostdom: &str) -> bool {
    let host = host.to_ascii_lowercase();
    let hostdom = hostdom.to_ascii_lowercase();
    host == hostdom
        || (!host.contains('.') && hostdom.starts_with(&format!("{host}.")))
}

fn parse_ipv4_15(text: &str) -> Option<[u8; 4]> {
    let mut parts = [0u8; 4];
    let mut iter = text.split('.');
    for part in parts.iter_mut() {
        *part = iter.next()?.parse().ok()?;
    }
    if iter.next().is_some() {
        return None;
    }
    Some(parts)
}

/// PAC `isInNet`: the dotted-quad host sits in
/// the network under the mask. Non-IPv4 hosts
/// never match.
pub fn is_in_net15(host: &str, pattern: &str, mask: &str) -> bool {
    let (Some(host), Some(pattern), Some(mask)) = (
        parse_ipv4_15(host),
        parse_ipv4_15(pattern),
        parse_ipv4_15(mask),
    ) else {
        return false;
    };
    (0..4).all(|i| host[i] & mask[i] == pattern[i] & mask[i])
}

/// PAC `shExpMatch`: shell glob where `*` matches
/// any run and `?` one character.
pub fn sh_exp_match15(text: &str, pattern: &str) -> bool {
    let text: Vec<char> = text.chars().collect();
    let pattern: Vec<char> = pattern.chars().collect();
    glob15(&text, &pattern)
}

fn glob15(text: &[char], pattern: &[char]) -> bool {
    if pattern.is_empty() {
        return text.is_empty();
    }
    match pattern[0] {
        '*' => {
            for skip in 0..=text.len() {
                if glob15(&text[skip..], &pattern[1..]) {
                    return true;
                }
            }
            false
        }
        '?' => !text.is_empty() && glob15(&text[1..], &pattern[1..]),
        c => !text.is_empty() && text[0] == c && glob15(&text[1..], &pattern[1..]),
    }
}

/// The host part of a URL (scheme, userinfo,
/// port, and path stripped; lowercased).
pub fn host_of_url15(url: &str) -> String {
    let after_scheme = url.split("://").nth(1).unwrap_or(url);
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    let hostport = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(stripped) = hostport.strip_prefix('[') {
        stripped.split(']').next().unwrap_or(stripped)
    } else {
        hostport.split(':').next().unwrap_or(hostport)
    };
    host.to_ascii_lowercase()
}

/// One PAC rule condition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PacCondition15 {
    PlainHost,
    DomainIs(String),
    HostIs(String),
    InNet { pattern: String, mask: String },
    UrlGlob(String),
    HostGlob(String),
    Always,
}

impl PacCondition15 {
    pub fn matches(&self, url: &str, host: &str) -> bool {
        match self {
            PacCondition15::PlainHost => is_plain_hostname15(host),
            PacCondition15::DomainIs(domain) => dns_domain_is15(host, domain),
            PacCondition15::HostIs(expected) => {
                host.eq_ignore_ascii_case(expected)
            }
            PacCondition15::InNet { pattern, mask } => is_in_net15(host, pattern, mask),
            PacCondition15::UrlGlob(pattern) => sh_exp_match15(url, pattern),
            PacCondition15::HostGlob(pattern) => sh_exp_match15(host, pattern),
            PacCondition15::Always => true,
        }
    }
}

/// Ordered PAC rules: the first matching rule's
/// chain wins; no match falls back to DIRECT.
#[derive(Debug, Clone, Default)]
pub struct PacEvaluator15 {
    rules: Vec<(PacCondition15, Vec<ProxyDirective15>)>,
}

impl PacEvaluator15 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_rule(
        &mut self,
        condition: PacCondition15,
        chain: &str,
    ) -> Result<(), PacError15> {
        let parsed = parse_proxy_chain15(chain)?;
        self.rules.push((condition, parsed));
        Ok(())
    }

    pub fn evaluate(&self, url: &str) -> Vec<ProxyDirective15> {
        let host = host_of_url15(url);
        for (condition, chain) in &self.rules {
            if condition.matches(url, &host) {
                return chain.clone();
            }
        }
        vec![ProxyDirective15::Direct]
    }
}

// ---------------------------------------------------------------------
// Bandwidth estimation
// ---------------------------------------------------------------------

/// Throughput estimator over caller-fed samples.
/// Each sample is `bytes` delivered over
/// `duration_ms`; the instantaneous rate feeds an
/// EWMA (alpha 0.2) and a windowed maximum
/// filter over the most recent samples, the pair
/// BBR-style estimators combine.
#[derive(Debug, Clone)]
pub struct BandwidthEstimator15 {
    window_samples: usize,
    recent: VecDeque<u64>,
    ewma_bps: Option<f64>,
    pub samples: u64,
    pub total_bytes: u64,
    pub total_ms: u64,
}

impl BandwidthEstimator15 {
    pub fn new(window_samples: usize) -> Self {
        Self {
            window_samples: window_samples.max(1),
            recent: VecDeque::new(),
            ewma_bps: None,
            samples: 0,
            total_bytes: 0,
            total_ms: 0,
        }
    }

    /// Feed one delivery sample. Zero-duration
    /// samples carry no rate and are ignored.
    /// Returns the instantaneous rate in bits per
    /// second, when one was measured.
    pub fn add_sample(&mut self, bytes: u64, duration_ms: u64) -> Option<u64> {
        if duration_ms == 0 || bytes == 0 {
            return None;
        }
        let rate = bytes * 8000 / duration_ms;
        self.samples += 1;
        self.total_bytes += bytes;
        self.total_ms += duration_ms;
        self.ewma_bps = Some(match self.ewma_bps {
            None => rate as f64,
            Some(ewma) => 0.8 * ewma + 0.2 * rate as f64,
        });
        self.recent.push_back(rate);
        while self.recent.len() > self.window_samples {
            self.recent.pop_front();
        }
        Some(rate)
    }

    pub fn ewma_bps(&self) -> Option<u64> {
        self.ewma_bps.map(|v| v as u64)
    }

    /// The windowed maximum rate: the best recent
    /// sample, robust to a single slow interval.
    pub fn window_max_bps(&self) -> Option<u64> {
        self.recent.iter().max().copied()
    }

    /// The headline estimate: the EWMA, falling
    /// back to the window maximum before any
    /// sample settles.
    pub fn estimate_bps(&self) -> Option<u64> {
        self.ewma_bps()
    }

    /// Long-run average over every sample.
    pub fn average_bps(&self) -> Option<u64> {
        if self.total_ms == 0 {
            return None;
        }
        Some(self.total_bytes * 8000 / self.total_ms)
    }

    /// Predicted milliseconds to move `bytes` at
    /// the estimated rate (rounded up).
    pub fn predict_ms(&self, bytes: u64) -> Option<u64> {
        let rate = self.estimate_bps()?;
        if rate == 0 {
            return None;
        }
        Some((bytes * 8000).div_ceil(rate))
    }

    /// How much the windowed maximum exceeds the
    /// EWMA, as a stability signal: 1.0 is steady.
    pub fn stability_ratio(&self) -> Option<f64> {
        let max = self.window_max_bps()? as f64;
        let ewma = self.ewma_bps?;
        if ewma <= 0.0 {
            return None;
        }
        Some(max / ewma)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_start_grows_by_acked_bytes() {
        let mut cc = QuicCongestion15::new(1200);
        assert_eq!(cc.window(), 12_000);
        assert!(cc.in_slow_start());
        cc.on_send(12_000).unwrap();
        cc.on_ack(12_000, 10, 50.0);
        // One full window acked: window doubles.
        assert_eq!(cc.window(), 24_000);
        assert_eq!(cc.bytes_in_flight(), 0);
        assert_eq!(cc.window_increases, 1);
    }

    #[test]
    fn window_full_refuses_sends() {
        let mut cc = QuicCongestion15::new(1200);
        cc.on_send(12_000).unwrap();
        assert_eq!(
            cc.on_send(1200),
            Err(CongestionError15::WindowFull {
                in_flight: 12_000,
                window: 12_000
            })
        );
        cc.on_ack(1200, 1, 40.0);
        assert!(cc.can_send(1200));
    }

    #[test]
    fn loss_halves_once_per_recovery_period() {
        let mut cc = QuicCongestion15::new(1200);
        cc.on_send(12_000).unwrap();
        cc.on_ack(12_000, 10, 50.0);
        assert_eq!(cc.window(), 24_000);
        cc.on_send(24_000).unwrap();
        cc.on_loss(1200, 15);
        assert_eq!(cc.window(), 12_000);
        assert_eq!(cc.ssthresh(), 12_000);
        assert!(!cc.in_slow_start());
        // Another loss from the same recovery
        // period does not cut again.
        cc.on_loss(1200, 14);
        assert_eq!(cc.window(), 12_000);
        assert_eq!(cc.loss_events, 1);
        // An ACK past the recovery point ends it;
        // the next loss cuts again.
        cc.on_ack(1200, 20, 50.0);
        cc.on_loss(1200, 25);
        assert_eq!(cc.loss_events, 2);
        assert!(cc.window() < 12_000);
    }

    #[test]
    fn congestion_avoidance_grows_slowly() {
        let mut cc = QuicCongestion15::new(1200);
        cc.on_send(12_000).unwrap();
        cc.on_loss(1200, 5);
        // Window 6000, ssthresh 6000: avoidance.
        assert_eq!(cc.window(), 6_000);
        cc.on_ack(6_000, 10, 50.0);
        // Growth = 1200 * 6000 / 6000 = 1200,
        // one packet per window, not doubling.
        assert_eq!(cc.window(), 7_200);
    }

    #[test]
    fn persistent_congestion_collapses_window() {
        let mut cc = QuicCongestion15::new(1200);
        cc.on_send(12_000).unwrap();
        cc.on_ack(12_000, 10, 50.0);
        cc.on_persistent_congestion();
        assert_eq!(cc.window(), 2_400);
        assert_eq!(cc.window_packets(), 2);
    }

    #[test]
    fn rtt_ewma_and_pto() {
        let mut cc = QuicCongestion15::new(1200);
        cc.on_ack(0, 0, 100.0);
        assert_eq!(cc.smoothed_rtt_ms(), Some(100.0));
        assert_eq!(cc.pto_ms(), Some(300));
        cc.on_ack(0, 1, 60.0);
        // var = .75*50 + .25*40 = 47.5
        // smoothed = .875*100 + .125*60 = 95
        assert_eq!(cc.smoothed_rtt_ms(), Some(95.0));
        assert_eq!(cc.min_rtt_ms(), Some(60.0));
        assert_eq!(cc.pto_ms(), Some(285));
        assert!(cc.pacing_rate_bps().unwrap() > 0);
    }

    #[test]
    fn push_promise_validation() {
        let mut push = Http2Push15::new(true, 4);
        assert!(matches!(
            push.promise(1, "POST", "example.com", "/a.css", 0),
            Err(PushError15::MethodNotCacheable { .. })
        ));
        assert!(matches!(
            push.promise(1, "GET", "", "/a.css", 0),
            Err(PushError15::MissingAuthority)
        ));
        let id = push.promise(1, "GET", "example.com", "/a.css", 0).unwrap();
        assert!(matches!(
            push.promise(1, "GET", "example.com", "/a.css", 0),
            Err(PushError15::DuplicatePush { .. })
        ));
        assert_eq!(push.get(id).unwrap().state, PushState15::Promised);
        let mut off = Http2Push15::new(false, 4);
        assert!(matches!(
            off.promise(1, "GET", "example.com", "/a.css", 0),
            Err(PushError15::PushDisabled)
        ));
    }

    #[test]
    fn push_fulfill_match_claim_once() {
        let mut push = Http2Push15::new(true, 4);
        let id = push.promise(1, "GET", "example.com", "/a.css", 0).unwrap();
        // Not claimable before the response lands.
        assert_eq!(push.match_request("GET", "example.com", "/a.css"), None);
        push.fulfill(id, 200, 500).unwrap();
        assert_eq!(push.cached_bytes(), 500);
        assert_eq!(
            push.match_request("GET", "example.com", "/a.css"),
            Some(id)
        );
        assert_eq!(push.match_request("GET", "example.com", "/a.css"), None);
        assert_eq!(push.claimed, 1);
        assert_eq!(push.cached_bytes(), 0);
    }

    #[test]
    fn push_error_status_and_cancel_and_expire() {
        let mut push = Http2Push15::new(true, 4);
        let a = push.promise(1, "GET", "example.com", "/a", 0).unwrap();
        push.fulfill(a, 404, 10).unwrap();
        assert_eq!(push.get(a).unwrap().state, PushState15::Cancelled);
        let b = push.promise(1, "GET", "example.com", "/b", 0).unwrap();
        push.cancel(b).unwrap();
        assert_eq!(push.match_request("GET", "example.com", "/b"), None);
        let c = push.promise(1, "GET", "example.com", "/c", 0).unwrap();
        push.fulfill(c, 200, 10).unwrap();
        assert_eq!(push.expire(10_000, 5_000), 1);
        assert_eq!(push.match_request("GET", "example.com", "/c"), None);
    }

    #[test]
    fn push_concurrency_limit_and_head_claim() {
        let mut push = Http2Push15::new(true, 1);
        let id = push.promise(1, "GET", "example.com", "/a", 0).unwrap();
        assert!(matches!(
            push.promise(1, "GET", "example.com", "/b", 0),
            Err(PushError15::TooManyPushes { limit: 1 })
        ));
        push.fulfill(id, 200, 10).unwrap();
        // A HEAD request claims a GET push.
        assert_eq!(
            push.match_request("HEAD", "example.com", "/a"),
            Some(id)
        );
        // The slot freed, so a new promise fits.
        assert!(push.promise(1, "GET", "example.com", "/b", 0).is_ok());
    }

    #[test]
    fn pac_chain_parsing() {
        let chain =
            parse_proxy_chain15("PROXY proxy.example:8080; SOCKS5 socks.example:1080; DIRECT")
                .unwrap();
        assert_eq!(
            chain,
            vec![
                ProxyDirective15::Proxy {
                    host: "proxy.example".to_string(),
                    port: 8080
                },
                ProxyDirective15::Socks5 {
                    host: "socks.example".to_string(),
                    port: 1080
                },
                ProxyDirective15::Direct,
            ]
        );
        assert!(matches!(
            parse_proxy_chain15("PROXY nocolon"),
            Err(PacError15::MissingHostPort { .. })
        ));
        assert!(matches!(
            parse_proxy_chain15("PROXY h:99999"),
            Err(PacError15::BadPort { .. })
        ));
        assert!(matches!(
            parse_proxy_chain15("TELEPORT h:1"),
            Err(PacError15::UnknownDirective { .. })
        ));
        assert_eq!(parse_proxy_chain15(" ; "), Err(PacError15::EmptyChain));
    }

    #[test]
    fn pac_helpers() {
        assert!(is_plain_hostname15("intranet"));
        assert!(!is_plain_hostname15("www.example.com"));
        assert!(dns_domain_is15("www.example.com", ".example.com"));
        assert!(dns_domain_is15("example.com", "example.com"));
        assert!(!dns_domain_is15("badexample.com", ".example.com"));
        assert!(local_host_or_domain_is15("www", "www.example.com"));
        assert!(local_host_or_domain_is15("www.example.com", "www.example.com"));
        assert!(!local_host_or_domain_is15("mail", "www.example.com"));
        assert!(is_in_net15("192.168.1.20", "192.168.1.0", "255.255.255.0"));
        assert!(!is_in_net15("192.168.2.20", "192.168.1.0", "255.255.255.0"));
        assert!(!is_in_net15("www.example.com", "192.168.1.0", "255.255.255.0"));
        assert!(sh_exp_match15("https://www.example.com/a", "https://*.example.com/*"));
        assert!(sh_exp_match15("abc", "a?c"));
        assert!(!sh_exp_match15("abc", "a?d"));
        assert!(!sh_exp_match15("abc", "ab"));
    }

    #[test]
    fn pac_evaluation_first_match_wins() {
        let mut pac = PacEvaluator15::new();
        pac.add_rule(PacCondition15::PlainHost, "DIRECT").unwrap();
        pac.add_rule(
            PacCondition15::DomainIs(".example.com".to_string()),
            "PROXY proxy.example:8080; DIRECT",
        )
        .unwrap();
        pac.add_rule(
            PacCondition15::InNet {
                pattern: "10.0.0.0".to_string(),
                mask: "255.0.0.0".to_string(),
            },
            "DIRECT",
        )
        .unwrap();
        assert_eq!(
            pac.evaluate("http://intranet/page"),
            vec![ProxyDirective15::Direct]
        );
        assert_eq!(
            pac.evaluate("https://www.example.com:443/a?b=1"),
            vec![
                ProxyDirective15::Proxy {
                    host: "proxy.example".to_string(),
                    port: 8080
                },
                ProxyDirective15::Direct
            ]
        );
        assert_eq!(
            pac.evaluate("http://10.1.2.3/x"),
            vec![ProxyDirective15::Direct]
        );
        assert_eq!(
            pac.evaluate("https://other.org/"),
            vec![ProxyDirective15::Direct]
        );
        assert_eq!(host_of_url15("https://user@WWW.Example.COM:8443/p"), "www.example.com");
    }

    #[test]
    fn bandwidth_ewma_and_window_max() {
        let mut est = BandwidthEstimator15::new(3);
        assert_eq!(est.estimate_bps(), None);
        // 125_000 bytes in 100 ms = 10 Mbps.
        assert_eq!(est.add_sample(125_000, 100), Some(10_000_000));
        assert_eq!(est.estimate_bps(), Some(10_000_000));
        // A slow sample: 12_500 bytes in 100 ms = 1 Mbps.
        est.add_sample(12_500, 100);
        // EWMA = 0.8*10M + 0.2*1M = 8.2M.
        assert_eq!(est.estimate_bps(), Some(8_200_000));
        assert_eq!(est.window_max_bps(), Some(10_000_000));
        assert!(est.stability_ratio().unwrap() > 1.2);
        // Window of 3: two more slow samples push
        // the fast one out.
        est.add_sample(12_500, 100);
        est.add_sample(12_500, 100);
        assert_eq!(est.window_max_bps(), Some(1_000_000));
    }

    #[test]
    fn bandwidth_prediction_and_average() {
        let mut est = BandwidthEstimator15::new(8);
        est.add_sample(125_000, 100);
        est.add_sample(125_000, 100);
        assert_eq!(est.average_bps(), Some(10_000_000));
        // 1.25 MB at 10 Mbps = 1000 ms.
        assert_eq!(est.predict_ms(1_250_000), Some(1000));
        assert_eq!(est.add_sample(100, 0), None);
        assert_eq!(est.samples, 2);
    }
}
