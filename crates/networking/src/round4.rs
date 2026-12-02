//! Networking round 4 (Milestone 75): URLSession delegate
//! event ordering over the real session, HTTP/2 flow-control
//! accounting with weighted stream scheduling, WebSocket
//! fragmentation reassembly with ping/pong tracking, and
//! cookie storage policy enforcement (accept policies,
//! SameSite, and the `__Secure-`/`__Host-` prefix rules).
//! Everything runs over the crate's real transports and
//! frame codec; clocks are caller-driven so tests are
//! deterministic.

use crate::round2::{WsFrame, WsOpcode};
use crate::{
    domain_matches, HttpCookie, HttpMethod, NetworkError, Url, UrlRequest, UrlSession,
    WebSocketMessage,
};

// ---------------------------------------------------------------------
// URLSession delegate events
// ---------------------------------------------------------------------

/// One `NSURLSession` delegate callback, in delivery order.
/// A data task delivers `TaskStarted`, one
/// `WillPerformRedirect` per redirect hop, one
/// `DidReceiveResponse`, one `DidReceiveData` per body
/// chunk, and exactly one `DidComplete` last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegateEvent4 {
    TaskStarted { url: String },
    WillPerformRedirect { from: String, to: String, status: u16 },
    DidReceiveResponse { status: u16, content_length: usize },
    DidReceiveData { bytes: usize, total: usize },
    DidComplete { error: Option<String> },
}

fn event_url(url: &Url) -> String {
    format!(
        "{}://{}:{}{}",
        url.scheme,
        url.host,
        url.port,
        url.request_target()
    )
}

/// Run one data task through `session`, recording delegate
/// events in delivery order. Redirects follow the session's
/// rules (303 becomes GET, POST becomes GET on 301/302,
/// 307/308 keep method and body) up to `max_redirects`
/// hops. The final body is delivered in `chunk_size`
/// pieces. A transport error ends the task with
/// `DidComplete` carrying the error and no response events.
pub fn run_delegate_task4(
    session: &UrlSession,
    request: &UrlRequest,
    max_redirects: usize,
    chunk_size: usize,
) -> Vec<DelegateEvent4> {
    let mut events = vec![DelegateEvent4::TaskStarted {
        url: event_url(&request.url),
    }];
    let chunk_size = chunk_size.max(1);
    let mut current = request.clone();
    let mut hops = 0usize;
    loop {
        let response = match session.data_task(&current) {
            Ok(response) => response,
            Err(e) => {
                events.push(DelegateEvent4::DidComplete {
                    error: Some(e.to_string()),
                });
                return events;
            }
        };
        let status = response.status;
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let Some(location) = response.header("Location").map(|s| s.to_string()) else {
                events.push(DelegateEvent4::DidComplete {
                    error: Some("redirect without a Location header".to_string()),
                });
                return events;
            };
            if hops >= max_redirects {
                events.push(DelegateEvent4::DidComplete {
                    error: Some(NetworkError::TooManyRedirects(max_redirects).to_string()),
                });
                return events;
            }
            hops += 1;
            // Resolve the Location the way the session does:
            // absolute, root-relative, or directory-relative.
            let next_url = if location.contains("://") {
                match Url::parse(&location) {
                    Ok(url) => url,
                    Err(e) => {
                        events.push(DelegateEvent4::DidComplete {
                            error: Some(e.to_string()),
                        });
                        return events;
                    }
                }
            } else if let Some(path) = location.strip_prefix('/') {
                let mut url = current.url.clone();
                match path.split_once('?') {
                    Some((p, q)) => {
                        url.path = format!("/{p}");
                        url.query = Some(q.to_string());
                    }
                    None => {
                        url.path = format!("/{path}");
                        url.query = None;
                    }
                }
                url
            } else {
                let dir = match current.url.path.rsplit_once('/') {
                    Some((d, _)) => d,
                    None => "",
                };
                let mut url = current.url.clone();
                match location.split_once('?') {
                    Some((p, q)) => {
                        url.path = format!("{dir}/{p}");
                        url.query = Some(q.to_string());
                    }
                    None => {
                        url.path = format!("{dir}/{location}");
                        url.query = None;
                    }
                }
                url
            };
            events.push(DelegateEvent4::WillPerformRedirect {
                from: event_url(&current.url),
                to: event_url(&next_url),
                status,
            });
            let mut next = UrlRequest {
                url: next_url,
                ..current.clone()
            };
            if status == 303
                || ((status == 301 || status == 302) && current.method == HttpMethod::Post)
            {
                next.method = HttpMethod::Get;
                next.body = Vec::new();
                next.headers.retain(|(n, _)| {
                    !n.eq_ignore_ascii_case("content-length")
                        && !n.eq_ignore_ascii_case("content-type")
                });
            }
            current = next;
            continue;
        }
        let content_length = response
            .header("Content-Length")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(response.body.len());
        events.push(DelegateEvent4::DidReceiveResponse {
            status,
            content_length,
        });
        let mut total = 0usize;
        for chunk in response.body.chunks(chunk_size) {
            total += chunk.len();
            events.push(DelegateEvent4::DidReceiveData {
                bytes: chunk.len(),
                total,
            });
        }
        events.push(DelegateEvent4::DidComplete { error: None });
        return events;
    }
}

/// Check a delegate event sequence against the delivery
/// invariants: one `TaskStarted` first, redirects only
/// before the response, at most one `DidReceiveResponse`,
/// data totals strictly increasing and ending at the
/// declared content length, and exactly one `DidComplete`
/// last. A completion with an error may end the task
/// before any response.
pub fn validate_delegate_events4(events: &[DelegateEvent4]) -> Result<(), NetworkError> {
    let invalid = |msg: &str| NetworkError::Transport(format!("delegate event order: {msg}"));
    match events.first() {
        Some(DelegateEvent4::TaskStarted { .. }) => {}
        _ => return Err(invalid("first event is not TaskStarted")),
    }
    let mut seen_response = false;
    let mut content_length = 0usize;
    let mut data_total = 0usize;
    let mut completed = false;
    for (index, event) in events.iter().enumerate() {
        if completed {
            return Err(invalid("event after DidComplete"));
        }
        match event {
            DelegateEvent4::TaskStarted { .. } => {
                if index != 0 {
                    return Err(invalid("TaskStarted is not first"));
                }
            }
            DelegateEvent4::WillPerformRedirect { .. } => {
                if seen_response {
                    return Err(invalid("redirect after DidReceiveResponse"));
                }
            }
            DelegateEvent4::DidReceiveResponse {
                content_length: len,
                ..
            } => {
                if seen_response {
                    return Err(invalid("second DidReceiveResponse"));
                }
                seen_response = true;
                content_length = *len;
            }
            DelegateEvent4::DidReceiveData { bytes, total } => {
                if !seen_response {
                    return Err(invalid("DidReceiveData before DidReceiveResponse"));
                }
                if *bytes == 0 || *total != data_total + bytes {
                    return Err(invalid("DidReceiveData total does not accumulate"));
                }
                data_total = *total;
            }
            DelegateEvent4::DidComplete { error } => {
                if index != events.len() - 1 {
                    return Err(invalid("DidComplete is not last"));
                }
                completed = true;
                if error.is_none() {
                    if !seen_response {
                        return Err(invalid("successful completion without a response"));
                    }
                    if data_total != content_length {
                        return Err(invalid("data total does not reach content length"));
                    }
                }
            }
        }
    }
    if !completed {
        return Err(invalid("no DidComplete"));
    }
    Ok(())
}

// ---------------------------------------------------------------------
// HTTP/2 flow control and stream scheduling
// ---------------------------------------------------------------------

/// The largest flow-control window RFC 7540 allows: 2^31-1.
pub const MAX_FLOW_WINDOW4: i64 = (1 << 31) - 1;

/// The default initial window: 65,535 bytes.
pub const DEFAULT_FLOW_WINDOW4: i64 = 65_535;

/// One HTTP/2 flow-control window (connection or stream).
/// Windows are signed: lowering `SETTINGS_INITIAL_WINDOW_SIZE`
/// can drive a stream window negative, and DATA may only
/// flow while the window is positive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlowWindow4 {
    available: i64,
}

impl FlowWindow4 {
    pub fn new(initial: i64) -> Self {
        Self { available: initial }
    }

    pub fn available(&self) -> i64 {
        self.available
    }

    /// Consume `bytes` of window for a DATA frame. Sending
    /// more than the window allows is a flow-control error.
    pub fn consume(&mut self, bytes: usize) -> Result<(), NetworkError> {
        if bytes as i64 > self.available {
            return Err(NetworkError::Http2(format!(
                "DATA of {bytes} bytes exceeds flow window {}",
                self.available
            )));
        }
        self.available -= bytes as i64;
        Ok(())
    }

    /// Apply a WINDOW_UPDATE increment. An increment that
    /// pushes the window past 2^31-1 is a flow-control
    /// error, as is a zero increment.
    pub fn replenish(&mut self, increment: u32) -> Result<(), NetworkError> {
        if increment == 0 {
            return Err(NetworkError::Http2(
                "WINDOW_UPDATE with zero increment".to_string(),
            ));
        }
        let next = self.available + increment as i64;
        if next > MAX_FLOW_WINDOW4 {
            return Err(NetworkError::Http2(format!(
                "WINDOW_UPDATE pushes window to {next}, past {MAX_FLOW_WINDOW4}"
            )));
        }
        self.available = next;
        Ok(())
    }

    /// Apply a SETTINGS_INITIAL_WINDOW_SIZE change: every
    /// stream window shifts by the delta, possibly negative.
    pub fn apply_initial_window_delta(&mut self, delta: i64) {
        self.available += delta;
    }
}

struct ScheduledStream4 {
    id: u32,
    weight: u32,
    window: FlowWindow4,
    pending: usize,
    current_weight: i64,
}

/// HTTP/2 stream scheduling: smooth weighted round-robin
/// (the nginx algorithm) over streams that have data and
/// window, gated by the connection window. Weights follow
/// RFC 7540: 1..=256, default 16.
pub struct StreamScheduler4 {
    connection: FlowWindow4,
    streams: Vec<ScheduledStream4>,
}

impl StreamScheduler4 {
    pub fn new(connection_window: i64) -> Self {
        Self {
            connection: FlowWindow4::new(connection_window),
            streams: Vec::new(),
        }
    }

    pub fn add_stream(&mut self, id: u32, weight: u32, initial_window: i64) {
        self.streams.push(ScheduledStream4 {
            id,
            weight: weight.clamp(1, 256),
            window: FlowWindow4::new(initial_window),
            pending: 0,
            current_weight: 0,
        });
    }

    pub fn queue_data(&mut self, id: u32, bytes: usize) -> Result<(), NetworkError> {
        let stream = self
            .streams
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or_else(|| NetworkError::Http2(format!("unknown stream {id}")))?;
        stream.pending += bytes;
        Ok(())
    }

    pub fn window_update(&mut self, id: u32, increment: u32) -> Result<(), NetworkError> {
        if id == 0 {
            return self.connection.replenish(increment);
        }
        let stream = self
            .streams
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or_else(|| NetworkError::Http2(format!("unknown stream {id}")))?;
        stream.window.replenish(increment)
    }

    pub fn connection_window(&self) -> i64 {
        self.connection.available()
    }

    pub fn stream_window(&self, id: u32) -> Option<i64> {
        self.streams
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.window.available())
    }

    pub fn pending(&self, id: u32) -> Option<usize> {
        self.streams.iter().find(|s| s.id == id).map(|s| s.pending)
    }

    /// Pick the next DATA frame to send: the eligible stream
    /// (pending data, positive stream window, positive
    /// connection window) chosen by smooth weighted
    /// round-robin, sending at most `max_frame` bytes and
    /// never more than either window allows. Returns the
    /// stream id and byte count, consuming both windows.
    pub fn next_send(&mut self, max_frame: usize) -> Option<(u32, usize)> {
        if self.connection.available() <= 0 || max_frame == 0 {
            return None;
        }
        let total_weight: i64 = self
            .streams
            .iter()
            .filter(|s| s.pending > 0 && s.window.available() > 0)
            .map(|s| s.weight as i64)
            .sum();
        if total_weight == 0 {
            return None;
        }
        let mut best: Option<usize> = None;
        let mut best_weight = i64::MIN;
        for (index, stream) in self.streams.iter_mut().enumerate() {
            if stream.pending == 0 || stream.window.available() <= 0 {
                continue;
            }
            stream.current_weight += stream.weight as i64;
            if stream.current_weight > best_weight {
                best_weight = stream.current_weight;
                best = Some(index);
            }
        }
        let index = best?;
        self.streams[index].current_weight -= total_weight;
        let stream = &mut self.streams[index];
        let bytes = stream
            .pending
            .min(max_frame)
            .min(stream.window.available() as usize)
            .min(self.connection.available() as usize);
        if bytes == 0 {
            return None;
        }
        // Both consumes are within their windows by construction.
        let _ = stream.window.consume(bytes);
        let _ = self.connection.consume(bytes);
        stream.pending -= bytes;
        Some((stream.id, bytes))
    }
}

// ---------------------------------------------------------------------
// WebSocket fragmentation reassembly and ping tracking
// ---------------------------------------------------------------------

/// What one fed frame produced: a completed message, a
/// control frame to act on now, or nothing yet (a fragment
/// was buffered).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsFeed4 {
    Message(WebSocketMessage),
    Control(WsFrame),
    Fragment,
}

/// RFC 6455 fragmentation reassembly. Text and binary
/// messages may arrive as a first frame plus continuation
/// frames; control frames interleave without disturbing
/// the open fragment and are reported at once. Protocol
/// violations (continuation with no open fragment, a new
/// message inside a fragment, a fragmented control frame,
/// invalid UTF-8 in a text message, a message over the
/// size cap) are errors.
pub struct WsReassembler4 {
    fragment: Option<(WsOpcode, Vec<u8>)>,
    max_message_size: usize,
}

impl WsReassembler4 {
    pub fn new(max_message_size: usize) -> Self {
        Self {
            fragment: None,
            max_message_size,
        }
    }

    pub fn fragment_open(&self) -> bool {
        self.fragment.is_some()
    }

    pub fn buffered_bytes(&self) -> usize {
        self.fragment.as_ref().map(|(_, buf)| buf.len()).unwrap_or(0)
    }

    fn complete(&self, opcode: WsOpcode, payload: Vec<u8>) -> Result<WsFeed4, NetworkError> {
        if payload.len() > self.max_message_size {
            return Err(NetworkError::WebSocket(format!(
                "message of {} bytes exceeds maximum {}",
                payload.len(),
                self.max_message_size
            )));
        }
        match opcode {
            WsOpcode::Text => {
                let text = String::from_utf8(payload).map_err(|_| {
                    NetworkError::WebSocket("text message is not valid UTF-8".to_string())
                })?;
                Ok(WsFeed4::Message(WebSocketMessage::Text(text)))
            }
            WsOpcode::Binary => Ok(WsFeed4::Message(WebSocketMessage::Binary(payload))),
            _ => Err(NetworkError::WebSocket(
                "fragment completed with a non-data opcode".to_string(),
            )),
        }
    }

    pub fn feed(&mut self, frame: WsFrame) -> Result<WsFeed4, NetworkError> {
        match frame.opcode {
            WsOpcode::Ping | WsOpcode::Pong | WsOpcode::Close => {
                if !frame.fin {
                    return Err(NetworkError::WebSocket(
                        "control frame must not be fragmented".to_string(),
                    ));
                }
                if frame.payload.len() > 125 {
                    return Err(NetworkError::WebSocket(
                        "control frame payload over 125 bytes".to_string(),
                    ));
                }
                Ok(WsFeed4::Control(frame))
            }
            WsOpcode::Text | WsOpcode::Binary => {
                if self.fragment.is_some() {
                    return Err(NetworkError::WebSocket(
                        "new message inside an open fragment".to_string(),
                    ));
                }
                if frame.fin {
                    self.complete(frame.opcode, frame.payload)
                } else {
                    if frame.payload.len() > self.max_message_size {
                        return Err(NetworkError::WebSocket(format!(
                            "message exceeds maximum {}",
                            self.max_message_size
                        )));
                    }
                    self.fragment = Some((frame.opcode, frame.payload));
                    Ok(WsFeed4::Fragment)
                }
            }
            WsOpcode::Continuation => {
                let Some((opcode, mut buffer)) = self.fragment.take() else {
                    return Err(NetworkError::WebSocket(
                        "continuation frame with no open fragment".to_string(),
                    ));
                };
                buffer.extend_from_slice(&frame.payload);
                if buffer.len() > self.max_message_size {
                    return Err(NetworkError::WebSocket(format!(
                        "message exceeds maximum {}",
                        self.max_message_size
                    )));
                }
                if frame.fin {
                    self.complete(opcode, buffer)
                } else {
                    self.fragment = Some((opcode, buffer));
                    Ok(WsFeed4::Fragment)
                }
            }
        }
    }
}

/// Ping/pong liveness tracking on a caller-driven
/// millisecond clock. One ping may be outstanding; the
/// answering pong must carry the identical payload
/// (RFC 6455 section 5.5.3), and its round-trip time is
/// measured from the ping's send time.
#[derive(Debug, Default)]
pub struct WsPingTracker4 {
    outstanding: Option<(Vec<u8>, u64)>,
    sent: u64,
    answered: u64,
    last_rtt_ms: Option<u64>,
}

impl WsPingTracker4 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sent_count(&self) -> u64 {
        self.sent
    }

    pub fn answered_count(&self) -> u64 {
        self.answered
    }

    pub fn last_rtt_ms(&self) -> Option<u64> {
        self.last_rtt_ms
    }

    pub fn outstanding(&self) -> bool {
        self.outstanding.is_some()
    }

    /// Build the ping frame to send and record it as
    /// outstanding. A second ping while one is outstanding
    /// is an error, so a pong always has one sender to
    /// match.
    pub fn ping(&mut self, payload: Vec<u8>, now_ms: u64) -> Result<WsFrame, NetworkError> {
        if payload.len() > 125 {
            return Err(NetworkError::WebSocket(
                "ping payload over 125 bytes".to_string(),
            ));
        }
        if self.outstanding.is_some() {
            return Err(NetworkError::WebSocket(
                "ping already outstanding".to_string(),
            ));
        }
        self.outstanding = Some((payload.clone(), now_ms));
        self.sent += 1;
        Ok(WsFrame::ping(payload))
    }

    /// Match a received pong against the outstanding ping.
    /// Returns the round-trip time in milliseconds. A pong
    /// with no ping outstanding, or a payload that differs,
    /// is an error.
    pub fn on_pong(&mut self, payload: &[u8], now_ms: u64) -> Result<u64, NetworkError> {
        let Some((expected, sent_at)) = self.outstanding.take() else {
            return Err(NetworkError::WebSocket(
                "pong with no ping outstanding".to_string(),
            ));
        };
        if payload != expected.as_slice() {
            self.outstanding = Some((expected, sent_at));
            return Err(NetworkError::WebSocket(
                "pong payload does not match the ping".to_string(),
            ));
        }
        let rtt = now_ms.saturating_sub(sent_at);
        self.answered += 1;
        self.last_rtt_ms = Some(rtt);
        Ok(rtt)
    }

    /// True when a ping has been outstanding past
    /// `timeout_ms`: the peer is presumed dead.
    pub fn check_deadline(&self, now_ms: u64, timeout_ms: u64) -> bool {
        match &self.outstanding {
            Some((_, sent_at)) => now_ms.saturating_sub(*sent_at) > timeout_ms,
            None => false,
        }
    }
}

// ---------------------------------------------------------------------
// Cookie storage policy
// ---------------------------------------------------------------------

/// `SameSite` attribute values. A cookie with no SameSite
/// attribute defaults to Lax (RFC 6265bis).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameSite4 {
    Strict,
    Lax,
    None,
}

/// `HTTPCookieAcceptPolicy`: which responses may store
/// cookies at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookieAcceptPolicy4 {
    Always,
    Never,
    OnlyFromMainDocumentDomain,
}

/// What one `Set-Cookie` header produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookieDecision4 {
    Stored,
    /// The cookie was already expired: any stored cookie
    /// with the same name, domain, and path was deleted.
    Expired,
    Rejected(&'static str),
}

/// The context of one outgoing request, for SameSite
/// filtering: whether the request is top-level, whether
/// its method is safe (GET/HEAD), and whether it is
/// same-site with the document that caused it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestContext4 {
    pub top_level: bool,
    pub safe_method: bool,
    pub same_site: bool,
}

impl RequestContext4 {
    pub fn top_level_get() -> Self {
        Self {
            top_level: true,
            safe_method: true,
            same_site: false,
        }
    }

    pub fn same_site() -> Self {
        Self {
            top_level: false,
            safe_method: false,
            same_site: true,
        }
    }
}

/// A cookie jar enforcing storage policy: the accept
/// policy, SameSite, the `__Secure-` and `__Host-` prefix
/// rules, and expiry deletion, over the crate's
/// `HttpCookie` parsing and URL matching.
pub struct PolicyCookieJar4 {
    cookies: Vec<(HttpCookie, SameSite4)>,
    policy: CookieAcceptPolicy4,
}

fn header_attribute<'a>(header: &'a str, name: &str) -> Option<Option<&'a str>> {
    for part in header.split(';').skip(1) {
        let part = part.trim();
        let (key, value) = match part.split_once('=') {
            Some((k, v)) => (k.trim(), Some(v.trim())),
            None => (part, None),
        };
        if key.eq_ignore_ascii_case(name) {
            return Some(value);
        }
    }
    None
}

impl PolicyCookieJar4 {
    pub fn new(policy: CookieAcceptPolicy4) -> Self {
        Self {
            cookies: Vec::new(),
            policy,
        }
    }

    pub fn policy(&self) -> CookieAcceptPolicy4 {
        self.policy
    }

    pub fn cookie_count(&self) -> usize {
        self.cookies.len()
    }

    /// Process one `Set-Cookie` header from a response to
    /// `url`. `main_document_domain` is the top-level
    /// document's host for the third-party check; pass the
    /// request host itself for a first-party response.
    pub fn set_from_header(
        &mut self,
        header: &str,
        url: &Url,
        main_document_domain: &str,
        now: u64,
    ) -> CookieDecision4 {
        let Some(cookie) = HttpCookie::parse_set_cookie(header, url, now) else {
            return CookieDecision4::Rejected("unparseable Set-Cookie header");
        };
        let same_site = match header_attribute(header, "samesite") {
            Some(Some(value)) if value.eq_ignore_ascii_case("strict") => SameSite4::Strict,
            Some(Some(value)) if value.eq_ignore_ascii_case("none") => SameSite4::None,
            _ => SameSite4::Lax,
        };
        if self.policy == CookieAcceptPolicy4::Never {
            return CookieDecision4::Rejected("accept policy is Never");
        }
        if self.policy == CookieAcceptPolicy4::OnlyFromMainDocumentDomain {
            // Third-party: the cookie's domain must match the
            // main document's domain, not just the response
            // host.
            let first_party = domain_matches(&cookie.domain, main_document_domain)
                || domain_matches(main_document_domain, &url.host);
            if !first_party {
                return CookieDecision4::Rejected("third-party cookie");
            }
        }
        if same_site == SameSite4::None && !cookie.secure {
            return CookieDecision4::Rejected("SameSite=None requires Secure");
        }
        let lower_name = cookie.name.to_ascii_lowercase();
        if lower_name.starts_with("__secure-") && !(cookie.secure && url.scheme == "https") {
            return CookieDecision4::Rejected("__Secure- prefix requires Secure over https");
        }
        if lower_name.starts_with("__host-") {
            let host_only = header_attribute(header, "domain").is_none()
                && cookie.domain.eq_ignore_ascii_case(&url.host);
            if !(cookie.secure && url.scheme == "https" && cookie.path == "/" && host_only) {
                return CookieDecision4::Rejected(
                    "__Host- prefix requires Secure, https, Path=/, and no Domain",
                );
            }
        }
        // An expired cookie deletes any stored cookie with
        // the same name, domain, and path.
        self.cookies.retain(|(stored, _)| {
            !(stored.name == cookie.name
                && stored.domain.eq_ignore_ascii_case(&cookie.domain)
                && stored.path == cookie.path)
        });
        if cookie.expires.map(|expires| now >= expires).unwrap_or(false) {
            return CookieDecision4::Expired;
        }
        self.cookies.push((cookie, same_site));
        CookieDecision4::Stored
    }

    /// Cookies that go out with a request to `url` in
    /// `context` at `now`: URL matching (domain, path,
    /// secure, expiry) plus SameSite filtering.
    pub fn cookies_for(&self, url: &Url, context: RequestContext4, now: u64) -> Vec<HttpCookie> {
        self.cookies
            .iter()
            .filter(|(cookie, same_site)| {
                if !cookie.matches_url(url, now) {
                    return false;
                }
                match same_site {
                    SameSite4::Strict => context.same_site,
                    SameSite4::Lax => {
                        context.same_site || (context.top_level && context.safe_method)
                    }
                    SameSite4::None => true,
                }
            })
            .map(|(cookie, _)| cookie.clone())
            .collect()
    }

    /// The `Cookie` header value for a request, or None
    /// when no cookie applies.
    pub fn header_value(
        &self,
        url: &Url,
        context: RequestContext4,
        now: u64,
    ) -> Option<String> {
        let cookies = self.cookies_for(url, context, now);
        if cookies.is_empty() {
            return None;
        }
        Some(
            cookies
                .iter()
                .map(|c| format!("{}={}", c.name, c.value))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MockTransport, UrlResponse};
    use std::sync::Arc;

    fn session_with(responses: Vec<(HttpMethod, &str, UrlResponse)>) -> UrlSession {
        let mut transport = MockTransport::new();
        for (method, url, response) in responses {
            transport = transport.with_response(method, url, response);
        }
        UrlSession::new(Arc::new(transport))
    }

    fn response(status: u16, body: &str) -> UrlResponse {
        UrlResponse {
            status,
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn delegate_events_chunk_the_body_in_order() {
        let session = session_with(vec![(
            HttpMethod::Get,
            "http://example.com/data",
            response(200, "0123456789"),
        )]);
        let request = UrlRequest::get("http://example.com/data").unwrap();
        let events = run_delegate_task4(&session, &request, 5, 4);
        assert_eq!(
            events,
            vec![
                DelegateEvent4::TaskStarted {
                    url: "http://example.com:80/data".to_string()
                },
                DelegateEvent4::DidReceiveResponse {
                    status: 200,
                    content_length: 10
                },
                DelegateEvent4::DidReceiveData { bytes: 4, total: 4 },
                DelegateEvent4::DidReceiveData { bytes: 4, total: 8 },
                DelegateEvent4::DidReceiveData { bytes: 2, total: 10 },
                DelegateEvent4::DidComplete { error: None },
            ]
        );
        validate_delegate_events4(&events).unwrap();
    }

    #[test]
    fn delegate_events_record_redirects_before_the_response() {
        let redirect = UrlResponse {
            status: 302,
            headers: vec![("Location".to_string(), "/final".to_string())],
            body: Vec::new(),
        };
        let session = session_with(vec![
            (HttpMethod::Get, "http://example.com/start", redirect),
            (
                HttpMethod::Get,
                "http://example.com/final",
                response(200, "done"),
            ),
        ]);
        let request = UrlRequest::get("http://example.com/start").unwrap();
        let events = run_delegate_task4(&session, &request, 5, 100);
        assert_eq!(
            events[1],
            DelegateEvent4::WillPerformRedirect {
                from: "http://example.com:80/start".to_string(),
                to: "http://example.com:80/final".to_string(),
                status: 302,
            }
        );
        assert_eq!(
            events[2],
            DelegateEvent4::DidReceiveResponse {
                status: 200,
                content_length: 4
            }
        );
        validate_delegate_events4(&events).unwrap();
    }

    #[test]
    fn delegate_events_end_with_the_error_on_transport_failure() {
        // A redirect loop past the hop limit completes with
        // an error and no response events.
        let redirect = UrlResponse {
            status: 302,
            headers: vec![("Location".to_string(), "/loop".to_string())],
            body: Vec::new(),
        };
        let session = session_with(vec![(HttpMethod::Get, "http://example.com/loop", redirect)]);
        let request = UrlRequest::get("http://example.com/loop").unwrap();
        let events = run_delegate_task4(&session, &request, 2, 100);
        match events.last() {
            Some(DelegateEvent4::DidComplete { error: Some(_) }) => {}
            other => panic!("expected error completion, got {other:?}"),
        }
        assert!(!events
            .iter()
            .any(|e| matches!(e, DelegateEvent4::DidReceiveResponse { .. })));
        validate_delegate_events4(&events).unwrap();
    }

    #[test]
    fn delegate_event_validation_rejects_bad_orders() {
        let started = DelegateEvent4::TaskStarted {
            url: "http://example.com:80/".to_string(),
        };
        // Data before response.
        let bad = vec![
            started.clone(),
            DelegateEvent4::DidReceiveData { bytes: 1, total: 1 },
            DelegateEvent4::DidComplete { error: None },
        ];
        assert!(validate_delegate_events4(&bad).is_err());
        // Totals that do not reach the content length.
        let bad = vec![
            started.clone(),
            DelegateEvent4::DidReceiveResponse {
                status: 200,
                content_length: 10,
            },
            DelegateEvent4::DidReceiveData { bytes: 4, total: 4 },
            DelegateEvent4::DidComplete { error: None },
        ];
        assert!(validate_delegate_events4(&bad).is_err());
        // Event after completion.
        let bad = vec![
            started.clone(),
            DelegateEvent4::DidReceiveResponse {
                status: 200,
                content_length: 0,
            },
            DelegateEvent4::DidComplete { error: None },
            DelegateEvent4::DidReceiveData { bytes: 1, total: 1 },
        ];
        assert!(validate_delegate_events4(&bad).is_err());
        // Missing completion.
        let bad = vec![
            started,
            DelegateEvent4::DidReceiveResponse {
                status: 200,
                content_length: 0,
            },
        ];
        assert!(validate_delegate_events4(&bad).is_err());
    }

    #[test]
    fn flow_window_consumes_replenishes_and_caps() {
        let mut window = FlowWindow4::new(DEFAULT_FLOW_WINDOW4);
        assert_eq!(window.available(), 65_535);
        window.consume(65_535).unwrap();
        assert_eq!(window.available(), 0);
        assert!(window.consume(1).is_err());
        window.replenish(100).unwrap();
        assert_eq!(window.available(), 100);
        assert!(window.replenish(0).is_err());
        // Replenishing past 2^31-1 is a flow-control error.
        let mut full = FlowWindow4::new(MAX_FLOW_WINDOW4);
        assert!(full.replenish(1).is_err());
        // A SETTINGS delta can drive the window negative;
        // DATA then waits for WINDOW_UPDATE.
        window.apply_initial_window_delta(-200);
        assert_eq!(window.available(), -100);
        assert!(window.consume(1).is_err());
        window.replenish(150).unwrap();
        assert_eq!(window.available(), 50);
    }

    #[test]
    fn scheduler_sends_in_weight_proportion() {
        let mut scheduler = StreamScheduler4::new(1_000_000);
        scheduler.add_stream(1, 3, 1_000_000);
        scheduler.add_stream(3, 1, 1_000_000);
        scheduler.queue_data(1, 10_000).unwrap();
        scheduler.queue_data(3, 10_000).unwrap();
        let mut counts = std::collections::HashMap::new();
        for _ in 0..8 {
            let (id, bytes) = scheduler.next_send(100).unwrap();
            assert_eq!(bytes, 100);
            *counts.entry(id).or_insert(0usize) += 1;
        }
        // Weight 3:1 over 8 sends: 6 to stream 1, 2 to stream 3.
        assert_eq!(counts.get(&1), Some(&6));
        assert_eq!(counts.get(&3), Some(&2));
        assert_eq!(scheduler.connection_window(), 1_000_000 - 800);
        assert_eq!(scheduler.pending(1), Some(10_000 - 600));
    }

    #[test]
    fn scheduler_respects_stream_and_connection_windows() {
        let mut scheduler = StreamScheduler4::new(150);
        scheduler.add_stream(1, 16, 100);
        scheduler.queue_data(1, 1_000).unwrap();
        // Stream window caps the first send at 100.
        assert_eq!(scheduler.next_send(1_000), Some((1, 100)));
        // Stream window exhausted: nothing sends until an update.
        assert_eq!(scheduler.next_send(1_000), None);
        scheduler.window_update(1, 100).unwrap();
        // Connection window (50 left) caps the next send.
        assert_eq!(scheduler.next_send(1_000), Some((1, 50)));
        assert_eq!(scheduler.next_send(1_000), None);
        scheduler.window_update(0, 200).unwrap();
        assert_eq!(scheduler.next_send(1_000), Some((1, 50)));
        assert!(scheduler.queue_data(99, 1).is_err());
        assert!(scheduler.window_update(99, 1).is_err());
    }

    #[test]
    fn reassembler_joins_fragments_around_control_frames() {
        let mut reassembler = WsReassembler4::new(1024);
        let first = WsFrame {
            fin: false,
            opcode: WsOpcode::Text,
            payload: b"hel".to_vec(),
        };
        assert_eq!(reassembler.feed(first).unwrap(), WsFeed4::Fragment);
        assert!(reassembler.fragment_open());
        assert_eq!(reassembler.buffered_bytes(), 3);
        // A ping interleaves without disturbing the fragment.
        let ping = WsFrame::ping(b"hb".to_vec());
        assert_eq!(
            reassembler.feed(ping.clone()).unwrap(),
            WsFeed4::Control(ping)
        );
        assert_eq!(reassembler.buffered_bytes(), 3);
        let last = WsFrame {
            fin: true,
            opcode: WsOpcode::Continuation,
            payload: b"lo".to_vec(),
        };
        assert_eq!(
            reassembler.feed(last).unwrap(),
            WsFeed4::Message(WebSocketMessage::Text("hello".to_string()))
        );
        assert!(!reassembler.fragment_open());
    }

    #[test]
    fn reassembler_rejects_protocol_violations() {
        let mut reassembler = WsReassembler4::new(8);
        // Continuation with nothing open.
        let orphan = WsFrame {
            fin: true,
            opcode: WsOpcode::Continuation,
            payload: b"x".to_vec(),
        };
        assert!(reassembler.feed(orphan).is_err());
        // Fragmented control frame.
        let bad_ping = WsFrame {
            fin: false,
            opcode: WsOpcode::Ping,
            payload: Vec::new(),
        };
        assert!(reassembler.feed(bad_ping).is_err());
        // New message inside an open fragment.
        let first = WsFrame {
            fin: false,
            opcode: WsOpcode::Binary,
            payload: vec![1, 2],
        };
        reassembler.feed(first).unwrap();
        assert!(reassembler.feed(WsFrame::text("nope")).is_err());
        // Fragment grows past the cap.
        let big = WsFrame {
            fin: true,
            opcode: WsOpcode::Continuation,
            payload: vec![0u8; 7],
        };
        assert!(reassembler.feed(big).is_err());
        // Invalid UTF-8 in a text message.
        let mut reassembler = WsReassembler4::new(1024);
        let bad_text = WsFrame {
            fin: true,
            opcode: WsOpcode::Text,
            payload: vec![0xff, 0xfe],
        };
        assert!(reassembler.feed(bad_text).is_err());
    }

    #[test]
    fn ping_tracker_matches_pongs_and_measures_rtt() {
        let mut tracker = WsPingTracker4::new();
        let frame = tracker.ping(b"hb".to_vec(), 1_000).unwrap();
        assert_eq!(frame.opcode, WsOpcode::Ping);
        assert!(tracker.outstanding());
        // A second ping while one is outstanding is refused.
        assert!(tracker.ping(b"again".to_vec(), 1_010).is_err());
        // A mismatched pong is refused and the ping stays open.
        assert!(tracker.on_pong(b"xx", 1_020).is_err());
        assert!(tracker.outstanding());
        assert_eq!(tracker.on_pong(b"hb", 1_042).unwrap(), 42);
        assert_eq!(tracker.last_rtt_ms(), Some(42));
        assert_eq!(tracker.sent_count(), 1);
        assert_eq!(tracker.answered_count(), 1);
        // Deadline: a fresh ping at 2000 with a 500 ms budget
        // is dead at 2501, alive at 2500.
        tracker.ping(b"hb2".to_vec(), 2_000).unwrap();
        assert!(!tracker.check_deadline(2_500, 500));
        assert!(tracker.check_deadline(2_501, 500));
    }

    #[test]
    fn cookie_jar_enforces_accept_policy_and_third_party_rules() {
        let url = Url::parse("https://tracker.example.net/pixel").unwrap();
        let mut jar = PolicyCookieJar4::new(CookieAcceptPolicy4::OnlyFromMainDocumentDomain);
        // Third-party: main document is example.com.
        assert_eq!(
            jar.set_from_header("id=1; Path=/", &url, "example.com", 100),
            CookieDecision4::Rejected("third-party cookie")
        );
        // First-party under the same policy stores.
        let own = Url::parse("https://example.com/").unwrap();
        assert_eq!(
            jar.set_from_header("id=1; Path=/", &own, "example.com", 100),
            CookieDecision4::Stored
        );
        // Never stores nothing.
        let mut jar = PolicyCookieJar4::new(CookieAcceptPolicy4::Never);
        assert_eq!(
            jar.set_from_header("id=1; Path=/", &own, "example.com", 100),
            CookieDecision4::Rejected("accept policy is Never")
        );
        assert_eq!(jar.cookie_count(), 0);
    }

    #[test]
    fn cookie_jar_enforces_samesite_and_prefix_rules() {
        let url = Url::parse("https://example.com/").unwrap();
        let mut jar = PolicyCookieJar4::new(CookieAcceptPolicy4::Always);
        // SameSite=None without Secure is refused.
        assert_eq!(
            jar.set_from_header("a=1; SameSite=None; Path=/", &url, "example.com", 100),
            CookieDecision4::Rejected("SameSite=None requires Secure")
        );
        assert_eq!(
            jar.set_from_header(
                "a=1; SameSite=None; Secure; Path=/",
                &url,
                "example.com",
                100
            ),
            CookieDecision4::Stored
        );
        // __Host- needs Secure, Path=/, and no Domain.
        assert_eq!(
            jar.set_from_header(
                "__Host-b=1; Secure; Path=/; Domain=example.com",
                &url,
                "example.com",
                100
            ),
            CookieDecision4::Rejected(
                "__Host- prefix requires Secure, https, Path=/, and no Domain"
            )
        );
        assert_eq!(
            jar.set_from_header("__Host-b=1; Secure; Path=/", &url, "example.com", 100),
            CookieDecision4::Stored
        );
        // __Secure- over plain http is refused.
        let http = Url::parse("http://example.com/").unwrap();
        assert_eq!(
            jar.set_from_header("__Secure-c=1; Secure; Path=/", &http, "example.com", 100),
            CookieDecision4::Rejected("__Secure- prefix requires Secure over https")
        );
    }

    #[test]
    fn cookie_jar_filters_by_samesite_context_and_expiry_deletes() {
        let url = Url::parse("https://example.com/account").unwrap();
        let mut jar = PolicyCookieJar4::new(CookieAcceptPolicy4::Always);
        jar.set_from_header("s=1; SameSite=Strict; Path=/", &url, "example.com", 100);
        jar.set_from_header("l=1; Path=/", &url, "example.com", 100);
        jar.set_from_header(
            "n=1; SameSite=None; Secure; Path=/",
            &url,
            "example.com",
            100,
        );
        // Cross-site subresource POST: only SameSite=None goes out.
        let cross_post = RequestContext4 {
            top_level: false,
            safe_method: false,
            same_site: false,
        };
        let names: Vec<String> = jar
            .cookies_for(&url, cross_post, 100)
            .iter()
            .map(|c| c.name.clone())
            .collect();
        assert_eq!(names, vec!["n".to_string()]);
        // Cross-site top-level GET: Lax joins, Strict stays home.
        let names: Vec<String> = jar
            .cookies_for(&url, RequestContext4::top_level_get(), 100)
            .iter()
            .map(|c| c.name.clone())
            .collect();
        assert_eq!(names, vec!["l".to_string(), "n".to_string()]);
        // Same-site: everything.
        assert_eq!(
            jar.header_value(&url, RequestContext4::same_site(), 100),
            Some("s=1; l=1; n=1".to_string())
        );
        // An expired Set-Cookie deletes the stored cookie.
        assert_eq!(
            jar.set_from_header("s=gone; Max-Age=0; Path=/", &url, "example.com", 200),
            CookieDecision4::Expired
        );
        assert_eq!(jar.cookie_count(), 2);
    }
}
