//! Networking round 3 (Milestone 69): HTTP query building and
//! parsing, retry policy math, a request log over the real
//! `UrlSession`, content-type parsing, a WebSocket session wrapper
//! over `MockWebSocket`, TLS negotiation logic, and a priority
//! queue over the real `BackgroundDownloadSession`. The TLS piece
//! is negotiation and pin comparison only; no handshake runs here.

use std::collections::HashMap;
use std::sync::Arc;

use crate::background::BackgroundDownloadSession;
use crate::{
    HttpMethod, MockTransport, MockWebSocket, NetworkError, UrlRequest, UrlResponse, UrlSession,
    WebSocketMessage, WebSocketSession,
};

// ---------------------------------------------------------------------
// HTTP round 3: query strings
// ---------------------------------------------------------------------

fn percent_encode(input: &str) -> String {
    let mut out = String::new();
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn percent_decode(input: &str) -> Result<String, NetworkError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err(NetworkError::InvalidUrl(format!(
                        "truncated percent escape in {input}"
                    )));
                }
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                    .map_err(|_| NetworkError::InvalidUrl("bad percent escape".to_string()))?;
                let value = u8::from_str_radix(hex, 16)
                    .map_err(|_| NetworkError::InvalidUrl("bad percent escape".to_string()))?;
                out.push(value);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8(out)
        .map_err(|_| NetworkError::InvalidUrl("query is not valid UTF-8".to_string()))
}

/// Builds a query string from name/value pairs with RFC 3986
/// percent-encoding (space becomes `%20`, not `+`).
#[derive(Debug, Default, Clone)]
pub struct QueryBuilder3 {
    pairs: Vec<(String, String)>,
}

impl QueryBuilder3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, name: &str, value: &str) -> &mut Self {
        self.pairs.push((name.to_string(), value.to_string()));
        self
    }

    pub fn pair_count(&self) -> usize {
        self.pairs.len()
    }

    pub fn build(&self) -> String {
        self.pairs
            .iter()
            .map(|(name, value)| format!("{}={}", percent_encode(name), percent_encode(value)))
            .collect::<Vec<_>>()
            .join("&")
    }

    /// Appends the query to a base URL, choosing `?` or `&`.
    pub fn append_to(&self, base_url: &str) -> String {
        if self.pairs.is_empty() {
            return base_url.to_string();
        }
        let separator = if base_url.contains('?') { '&' } else { '?' };
        format!("{base_url}{separator}{}", self.build())
    }
}

/// Parses a query string back into pairs. `+` decodes to a space;
/// a pair without `=` gets an empty value.
pub fn parse_query3(query: &str) -> Result<Vec<(String, String)>, NetworkError> {
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let mut pairs = Vec::new();
    for part in query.split('&') {
        if part.is_empty() {
            continue;
        }
        let (name, value) = match part.split_once('=') {
            Some((name, value)) => (name, value),
            None => (part, ""),
        };
        pairs.push((percent_decode(name)?, percent_decode(value)?));
    }
    Ok(pairs)
}

// ---------------------------------------------------------------------
// HTTP round 3: retry policy and content type
// ---------------------------------------------------------------------

/// Exponential-backoff retry policy. Delays are computed, never
/// slept; the caller decides when to actually retry.
#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy3 {
    pub max_retries: u32,
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
}

impl RetryPolicy3 {
    pub fn new(max_retries: u32, base_delay_ms: u64, max_delay_ms: u64) -> Self {
        Self {
            max_retries,
            base_delay_ms,
            max_delay_ms,
        }
    }

    /// Delay before retry number `attempt` (0-based): base doubled
    /// per attempt, capped at `max_delay_ms`.
    pub fn delay_for_attempt(&self, attempt: u32) -> u64 {
        let scaled = self
            .base_delay_ms
            .saturating_mul(1u64.checked_shl(attempt.min(32)).unwrap_or(u64::MAX));
        scaled.min(self.max_delay_ms)
    }

    pub fn should_retry(&self, attempt: u32, status: u16) -> bool {
        attempt < self.max_retries && Self::is_retryable_status(status)
    }

    pub fn is_retryable_status(status: u16) -> bool {
        status == 408 || status == 429 || (500..=599).contains(&status)
    }

    /// Reads a `Retry-After` header in whole seconds and returns
    /// the delay in milliseconds, capped at `max_delay_ms`.
    pub fn retry_after_ms(&self, headers: &[(String, String)]) -> Option<u64> {
        headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("retry-after"))
            .and_then(|(_, value)| value.trim().parse::<u64>().ok())
            .map(|seconds| seconds.saturating_mul(1000).min(self.max_delay_ms))
    }
}

/// A parsed `Content-Type` header value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentType3 {
    pub media_type: String,
    pub params: Vec<(String, String)>,
}

impl ContentType3 {
    pub fn parse(raw: &str) -> Self {
        let mut parts = raw.split(';');
        let media_type = parts.next().unwrap_or("").trim().to_ascii_lowercase();
        let mut params = Vec::new();
        for part in parts {
            if let Some((name, value)) = part.split_once('=') {
                params.push((
                    name.trim().to_ascii_lowercase(),
                    value.trim().trim_matches('"').to_string(),
                ));
            }
        }
        Self { media_type, params }
    }

    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn charset(&self) -> Option<&str> {
        self.param("charset")
    }

    pub fn is_json(&self) -> bool {
        self.media_type == "application/json" || self.media_type.ends_with("+json")
    }

    pub fn is_text(&self) -> bool {
        self.media_type.starts_with("text/")
    }
}

// ---------------------------------------------------------------------
// HTTP round 3: request log over the real session
// ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoggedRequest3 {
    pub method: HttpMethod,
    pub url: String,
    pub status: u16,
    pub body_len: usize,
}

/// Sends requests through a real `UrlSession` backed by a
/// `MockTransport` and keeps a per-request log with aggregates.
pub struct RequestLog3 {
    session: UrlSession,
    log: Vec<LoggedRequest3>,
}

impl RequestLog3 {
    pub fn new(transport: MockTransport) -> Self {
        Self {
            session: UrlSession::new(Arc::new(transport)),
            log: Vec::new(),
        }
    }

    pub fn send(&mut self, request: &UrlRequest) -> Result<UrlResponse, NetworkError> {
        let response = self.session.data_task(request)?;
        self.log.push(LoggedRequest3 {
            method: request.method,
            url: format!(
                "{}://{}:{}{}",
                request.url.scheme, request.url.host, request.url.port, request.url.path
            ),
            status: response.status,
            body_len: response.body.len(),
        });
        Ok(response)
    }

    pub fn entries(&self) -> &[LoggedRequest3] {
        &self.log
    }

    pub fn total_requests(&self) -> usize {
        self.log.len()
    }

    pub fn total_bytes(&self) -> usize {
        self.log.iter().map(|entry| entry.body_len).sum()
    }

    /// Count of responses in a status class: 2, 3, 4, or 5.
    pub fn count_by_class(&self, class: u16) -> usize {
        self.log
            .iter()
            .filter(|entry| entry.status / 100 == class)
            .count()
    }

    pub fn count_by_method(&self, method: HttpMethod) -> usize {
        self.log.iter().filter(|entry| entry.method == method).count()
    }

    pub fn success_rate(&self) -> f64 {
        if self.log.is_empty() {
            return 0.0;
        }
        self.count_by_class(2) as f64 / self.log.len() as f64
    }
}

// ---------------------------------------------------------------------
// WebSocket round 3
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsDirection3 {
    Sent,
    Received,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsLogEntry3 {
    pub direction: WsDirection3,
    pub kind: &'static str,
    pub size: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsState3 {
    Open,
    Closing,
    Closed,
}

/// A logging session wrapper over `MockWebSocket` with ping/pong
/// accounting and a close handshake state machine.
pub struct WsSession3 {
    socket: MockWebSocket,
    state: WsState3,
    log: Vec<WsLogEntry3>,
    pings_sent: u32,
    pongs_received: u32,
}

impl WsSession3 {
    pub fn new(socket: MockWebSocket) -> Self {
        Self {
            socket,
            state: WsState3::Open,
            log: Vec::new(),
            pings_sent: 0,
            pongs_received: 0,
        }
    }

    pub fn state(&self) -> WsState3 {
        self.state
    }

    pub fn log(&self) -> &[WsLogEntry3] {
        &self.log
    }

    pub fn pings_sent(&self) -> u32 {
        self.pings_sent
    }

    pub fn pongs_received(&self) -> u32 {
        self.pongs_received
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), NetworkError> {
        self.require_open()?;
        self.socket.send_text(text)?;
        self.log.push(WsLogEntry3 {
            direction: WsDirection3::Sent,
            kind: "text",
            size: text.len(),
        });
        Ok(())
    }

    pub fn send_ping(&mut self, payload: &[u8]) -> Result<(), NetworkError> {
        self.require_open()?;
        self.socket.queue_message(WebSocketMessage::Pong(payload.to_vec()));
        self.pings_sent += 1;
        self.log.push(WsLogEntry3 {
            direction: WsDirection3::Sent,
            kind: "ping",
            size: payload.len(),
        });
        Ok(())
    }

    pub fn receive(&mut self) -> Result<WebSocketMessage, NetworkError> {
        let message = self.socket.recv()?;
        let (kind, size) = match &message {
            WebSocketMessage::Text(text) => ("text", text.len()),
            WebSocketMessage::Binary(data) => ("binary", data.len()),
            WebSocketMessage::Ping(data) => ("ping", data.len()),
            WebSocketMessage::Pong(data) => {
                self.pongs_received += 1;
                ("pong", data.len())
            }
            WebSocketMessage::Close(_) => {
                self.state = WsState3::Closed;
                ("close", 0)
            }
        };
        self.log.push(WsLogEntry3 {
            direction: WsDirection3::Received,
            kind,
            size,
        });
        Ok(message)
    }

    /// Starts the close handshake. The state moves to `Closing`;
    /// it becomes `Closed` when the peer's Close frame arrives
    /// through `receive`.
    pub fn begin_close(&mut self) -> Result<(), NetworkError> {
        if self.state != WsState3::Open {
            return Err(NetworkError::WebSocketClosed);
        }
        self.socket.close()?;
        self.state = WsState3::Closing;
        self.log.push(WsLogEntry3 {
            direction: WsDirection3::Sent,
            kind: "close",
            size: 0,
        });
        Ok(())
    }

    /// Exponential reconnect delay for attempt `attempt` (0-based),
    /// capped at 30 seconds.
    pub fn reconnect_delay_ms(attempt: u32) -> u64 {
        let base = 250u64;
        base.saturating_mul(1u64.checked_shl(attempt.min(20)).unwrap_or(u64::MAX))
            .min(30_000)
    }

    fn require_open(&self) -> Result<(), NetworkError> {
        if self.state != WsState3::Open {
            return Err(NetworkError::WebSocketClosed);
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------
// TLS round 3: negotiation and pinning logic (no handshake)
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TlsVersion3 {
    Tls12,
    Tls13,
}

impl TlsVersion3 {
    pub fn label(&self) -> &'static str {
        match self {
            TlsVersion3::Tls12 => "TLS 1.2",
            TlsVersion3::Tls13 => "TLS 1.3",
        }
    }
}

/// Client TLS configuration: version bounds, ALPN protocol list,
/// and SHA-256 certificate pins as hex strings. Negotiation and
/// pin comparison are pure logic; the real handshake stays with
/// the rustls path in `TcpTransport`.
#[derive(Debug, Clone)]
pub struct TlsConfig3 {
    pub min_version: TlsVersion3,
    pub max_version: TlsVersion3,
    pub alpn: Vec<String>,
    pub pins: Vec<String>,
}

impl TlsConfig3 {
    pub fn new(min_version: TlsVersion3, max_version: TlsVersion3) -> Self {
        Self {
            min_version,
            max_version,
            alpn: Vec::new(),
            pins: Vec::new(),
        }
    }

    pub fn validate(&self) -> Result<(), NetworkError> {
        if self.min_version > self.max_version {
            return Err(NetworkError::Tls(
                "minimum TLS version is above the maximum".to_string(),
            ));
        }
        if self.alpn.iter().any(|proto| proto.trim().is_empty()) {
            return Err(NetworkError::Tls("empty ALPN protocol name".to_string()));
        }
        for pin in &self.pins {
            let valid = pin.len() == 64 && pin.bytes().all(|b| b.is_ascii_hexdigit());
            if !valid {
                return Err(NetworkError::Tls(format!(
                    "certificate pin is not 64 hex characters: {pin}"
                )));
            }
        }
        Ok(())
    }

    /// Highest version both sides accept: the lower of the two
    /// maximums, provided it is at or above our minimum.
    pub fn negotiate_version(
        &self,
        server_max: TlsVersion3,
    ) -> Result<TlsVersion3, NetworkError> {
        let agreed = self.max_version.min(server_max);
        if agreed < self.min_version {
            return Err(NetworkError::Tls(format!(
                "no common TLS version: server offers up to {}, client requires at least {}",
                server_max.label(),
                self.min_version.label()
            )));
        }
        Ok(agreed)
    }

    /// First client protocol the server also lists, in client
    /// preference order.
    pub fn negotiate_alpn<'a>(&'a self, server_protocols: &[String]) -> Option<&'a str> {
        self.alpn
            .iter()
            .find(|proto| server_protocols.iter().any(|server| server == *proto))
            .map(|proto| proto.as_str())
    }

    /// True when the presented pin matches a configured pin
    /// (case-insensitive). With no pins configured, pinning is
    /// off and everything passes.
    pub fn check_pin(&self, presented_hex: &str) -> bool {
        if self.pins.is_empty() {
            return true;
        }
        let presented = presented_hex.to_ascii_lowercase();
        self.pins
            .iter()
            .any(|pin| pin.to_ascii_lowercase() == presented)
    }
}

// ---------------------------------------------------------------------
// Background sessions round 3: priority queue
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DownloadPriority3 {
    Low,
    Normal,
    High,
}

#[derive(Debug, Clone)]
struct QueuedDownload3 {
    url: String,
    priority: DownloadPriority3,
    sequence: u64,
}

/// Runs background downloads in priority order (high first, then
/// enqueue order) over the real `BackgroundDownloadSession`.
pub struct BackgroundQueue3 {
    session: BackgroundDownloadSession,
    pending: Vec<QueuedDownload3>,
    next_sequence: u64,
    completed: Vec<(String, usize)>,
    failed: Vec<String>,
}

impl BackgroundQueue3 {
    pub fn new(session: BackgroundDownloadSession) -> Self {
        Self {
            session,
            pending: Vec::new(),
            next_sequence: 0,
            completed: Vec::new(),
            failed: Vec::new(),
        }
    }

    pub fn enqueue(&mut self, url: &str, priority: DownloadPriority3) {
        self.pending.push(QueuedDownload3 {
            url: url.to_string(),
            priority,
            sequence: self.next_sequence,
        });
        self.next_sequence += 1;
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Runs the next download to completion. Returns the URL and
    /// byte count, or `None` when the queue is empty.
    pub fn run_next(&mut self) -> Option<(String, usize)> {
        if self.pending.is_empty() {
            return None;
        }
        let index = self
            .pending
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| {
                a.priority
                    .cmp(&b.priority)
                    .then_with(|| b.sequence.cmp(&a.sequence))
            })
            .map(|(index, _)| index)
            .unwrap();
        let job = self.pending.remove(index);
        let id = self.session.start_download(&job.url);
        match self.session.run(id) {
            Ok(bytes) => {
                let count = bytes.len();
                self.completed.push((job.url.clone(), count));
                Some((job.url, count))
            }
            Err(_) => {
                self.failed.push(job.url);
                None
            }
        }
    }

    pub fn run_all(&mut self) {
        while !self.pending.is_empty() {
            self.run_next();
        }
    }

    pub fn completed(&self) -> &[(String, usize)] {
        &self.completed
    }

    pub fn failed(&self) -> &[String] {
        &self.failed
    }

    pub fn total_bytes(&self) -> usize {
        self.completed.iter().map(|(_, count)| count).sum()
    }

    pub fn completion_order(&self) -> Vec<&str> {
        self.completed.iter().map(|(url, _)| url.as_str()).collect()
    }

    /// Status counts keyed by class, for parity with `RequestLog3`.
    pub fn status_summary(&self) -> HashMap<&'static str, usize> {
        let mut summary = HashMap::new();
        summary.insert("completed", self.completed.len());
        summary.insert("failed", self.failed.len());
        summary.insert("pending", self.pending.len());
        summary
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(status: u16, body: &str) -> UrlResponse {
        UrlResponse {
            status,
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn query_builder_encodes_and_parses_back() {
        let mut builder = QueryBuilder3::new();
        builder.add("q", "hello world").add("lang", "en&us").add("page", "2");
        assert_eq!(builder.pair_count(), 3);
        let built = builder.build();
        assert_eq!(built, "q=hello%20world&lang=en%26us&page=2");
        assert_eq!(
            builder.append_to("https://example.com/search"),
            "https://example.com/search?q=hello%20world&lang=en%26us&page=2"
        );
        assert_eq!(
            builder.append_to("https://example.com/search?x=1"),
            "https://example.com/search?x=1&q=hello%20world&lang=en%26us&page=2"
        );
        let parsed = parse_query3(&built).unwrap();
        assert_eq!(
            parsed,
            vec![
                ("q".to_string(), "hello world".to_string()),
                ("lang".to_string(), "en&us".to_string()),
                ("page".to_string(), "2".to_string()),
            ]
        );
        assert_eq!(
            parse_query3("a=1&b&c=two+words").unwrap(),
            vec![
                ("a".to_string(), "1".to_string()),
                ("b".to_string(), "".to_string()),
                ("c".to_string(), "two words".to_string()),
            ]
        );
        assert!(parse_query3("a=%zz").is_err());
        assert!(parse_query3("a=%1").is_err());
    }

    #[test]
    fn retry_policy_backoff_and_statuses() {
        let policy = RetryPolicy3::new(3, 100, 1000);
        assert_eq!(policy.delay_for_attempt(0), 100);
        assert_eq!(policy.delay_for_attempt(1), 200);
        assert_eq!(policy.delay_for_attempt(2), 400);
        assert_eq!(policy.delay_for_attempt(5), 1000);
        assert!(policy.should_retry(0, 503));
        assert!(policy.should_retry(2, 429));
        assert!(!policy.should_retry(3, 503));
        assert!(!policy.should_retry(0, 404));
        assert!(!policy.should_retry(0, 200));
        assert!(RetryPolicy3::is_retryable_status(408));
        assert!(!RetryPolicy3::is_retryable_status(400));
        let headers = vec![("Retry-After".to_string(), "2".to_string())];
        assert_eq!(policy.retry_after_ms(&headers), Some(1000));
        let headers = vec![("retry-after".to_string(), "0".to_string())];
        assert_eq!(policy.retry_after_ms(&headers), Some(0));
        assert_eq!(policy.retry_after_ms(&[]), None);
    }

    #[test]
    fn content_type_parsing() {
        let ct = ContentType3::parse("text/html; charset=utf-8");
        assert_eq!(ct.media_type, "text/html");
        assert_eq!(ct.charset(), Some("utf-8"));
        assert!(ct.is_text());
        assert!(!ct.is_json());
        let ct = ContentType3::parse("Application/JSON");
        assert!(ct.is_json());
        let ct = ContentType3::parse("application/vnd.api+json; charset=\"utf-8\"");
        assert!(ct.is_json());
        assert_eq!(ct.charset(), Some("utf-8"));
        assert_eq!(ContentType3::parse("image/png").charset(), None);
    }

    #[test]
    fn request_log_counts() {
        let transport = MockTransport::new()
            .with_response(HttpMethod::Get, "https://example.com/a", response(200, "hello"))
            .with_response(HttpMethod::Get, "https://example.com/b", response(404, "no"))
            .with_response(HttpMethod::Post, "https://example.com/c", response(201, "ok!"));
        let mut log = RequestLog3::new(transport);
        let a = log.send(&UrlRequest::get("https://example.com/a").unwrap()).unwrap();
        assert_eq!(a.status, 200);
        log.send(&UrlRequest::get("https://example.com/b").unwrap()).unwrap();
        log.send(
            &UrlRequest::get("https://example.com/c")
                .unwrap()
                .with_method(HttpMethod::Post),
        )
        .unwrap();
        assert_eq!(log.total_requests(), 3);
        assert_eq!(log.total_bytes(), 5 + 2 + 3);
        assert_eq!(log.count_by_class(2), 2);
        assert_eq!(log.count_by_class(4), 1);
        assert_eq!(log.count_by_method(HttpMethod::Get), 2);
        assert_eq!(log.count_by_method(HttpMethod::Post), 1);
        assert!((log.success_rate() - 2.0 / 3.0).abs() < 1e-9);
        assert_eq!(log.entries()[0].body_len, 5);
    }

    #[test]
    fn websocket_session_log_and_close() {
        let mut session = WsSession3::new(MockWebSocket::new_echo());
        session.send_text("hi").unwrap();
        let echoed = session.receive().unwrap();
        assert_eq!(echoed, WebSocketMessage::Text("hi".to_string()));
        session.send_ping(b"abc").unwrap();
        let pong = session.receive().unwrap();
        assert_eq!(pong, WebSocketMessage::Pong(b"abc".to_vec()));
        assert_eq!(session.pings_sent(), 1);
        assert_eq!(session.pongs_received(), 1);
        assert_eq!(session.log().len(), 4);
        assert_eq!(session.log()[0].direction, WsDirection3::Sent);
        assert_eq!(session.log()[1].kind, "text");
        session.begin_close().unwrap();
        assert_eq!(session.state(), WsState3::Closing);
        assert!(session.send_text("late").is_err());
        let close = session.receive().unwrap();
        assert_eq!(close, WebSocketMessage::Close(None));
        assert_eq!(session.state(), WsState3::Closed);
        assert_eq!(WsSession3::reconnect_delay_ms(0), 250);
        assert_eq!(WsSession3::reconnect_delay_ms(1), 500);
        assert_eq!(WsSession3::reconnect_delay_ms(10), 30_000);
    }

    #[test]
    fn tls_negotiation_and_pins() {
        let mut config = TlsConfig3::new(TlsVersion3::Tls12, TlsVersion3::Tls13);
        config.alpn = vec!["h2".to_string(), "http/1.1".to_string()];
        config.pins = vec!["a".repeat(64)];
        config.validate().unwrap();
        assert_eq!(
            config.negotiate_version(TlsVersion3::Tls12).unwrap(),
            TlsVersion3::Tls12
        );
        assert_eq!(
            config.negotiate_version(TlsVersion3::Tls13).unwrap(),
            TlsVersion3::Tls13
        );
        let strict = TlsConfig3::new(TlsVersion3::Tls13, TlsVersion3::Tls13);
        assert!(strict.negotiate_version(TlsVersion3::Tls12).is_err());
        assert_eq!(
            config.negotiate_alpn(&["http/1.1".to_string(), "h2".to_string()]),
            Some("h2")
        );
        assert_eq!(config.negotiate_alpn(&["spdy/3".to_string()]), None);
        assert!(config.check_pin(&"A".repeat(64)));
        assert!(!config.check_pin(&"b".repeat(64)));
        let open = TlsConfig3::new(TlsVersion3::Tls12, TlsVersion3::Tls13);
        assert!(open.check_pin("anything"));
        let bad = TlsConfig3::new(TlsVersion3::Tls13, TlsVersion3::Tls12);
        assert!(bad.validate().is_err());
        let mut bad_pin = TlsConfig3::new(TlsVersion3::Tls12, TlsVersion3::Tls13);
        bad_pin.pins = vec!["nothex".to_string()];
        assert!(bad_pin.validate().is_err());
    }

    #[test]
    fn background_queue_priority_order() {
        let transport = MockTransport::new()
            .with_response(HttpMethod::Get, "https://example.com/low", response(200, "L"))
            .with_response(HttpMethod::Get, "https://example.com/high", response(200, "HIGH"))
            .with_response(HttpMethod::Get, "https://example.com/mid", response(200, "MID"));
        let session = BackgroundDownloadSession::new(UrlSession::new(Arc::new(transport)));
        let mut queue = BackgroundQueue3::new(session);
        queue.enqueue("https://example.com/low", DownloadPriority3::Low);
        queue.enqueue("https://example.com/high", DownloadPriority3::High);
        queue.enqueue("https://example.com/mid", DownloadPriority3::Normal);
        assert_eq!(queue.pending_count(), 3);
        let first = queue.run_next().unwrap();
        assert_eq!(first, ("https://example.com/high".to_string(), 4));
        queue.run_all();
        assert_eq!(
            queue.completion_order(),
            vec![
                "https://example.com/high",
                "https://example.com/mid",
                "https://example.com/low"
            ]
        );
        assert_eq!(queue.total_bytes(), 4 + 3 + 1);
        assert!(queue.failed().is_empty());
        let summary = queue.status_summary();
        assert_eq!(summary["completed"], 3);
        assert_eq!(summary["pending"], 0);
    }
}
