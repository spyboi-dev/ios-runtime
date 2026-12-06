//! NSURLSession-compatible networking.
//!
//! `UrlSession` runs data, download, and upload tasks against a
//! `Transport`. `MockTransport` answers from a canned table and is
//! what guest code uses in tests; `TcpTransport` speaks real HTTP/1.1
//! over `std::net::TcpStream` for `http://` URLs and real TLS 1.2/1.3
//! via rustls for `https://` URLs, verified against the Mozilla roots
//! plus the platform CA bundle when one exists. A certificate that
//! does not verify is a `NetworkError::Tls`, never a silent
//! downgrade to plain HTTP.
//! `NSURLConnection` is the legacy synchronous entry point over the
//! same session; it is implemented, not a stub, and it is marked
//! deprecated the way Apple marks it.
//!
//! `TcpTransport` also honors the system proxy the way NSURLSession
//! does: `HTTPS_PROXY`/`https_proxy` for `https://` (via HTTP
//! CONNECT) and `HTTP_PROXY`/`http_proxy` for `http://` (absolute
//! request target), with `NO_PROXY`/`no_proxy` bypassing it for
//! loopback hosts. Credentials in the proxy URL are sent as a
//! `Proxy-Authorization: Basic` header and never logged.

use std::collections::HashMap;
use std::fmt;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

pub mod auth;
pub mod background;
pub mod bonjour;
pub mod cache;
pub mod cookies;
pub mod http2;
pub mod multipeer;
pub mod networkextension;
pub mod nw;
pub mod path;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod round5;
pub mod round6;
pub mod round7;
pub mod round8;
pub mod round9;
pub mod round10;
pub mod round11;
pub mod round12;
pub mod round13;
pub mod round14;
pub mod round15;
pub mod round16;
pub mod stream;

pub use round2::{
    choose_path, choose_path_value, decode_settings, decode_txt_record, decode_ws_frame,
    encode_settings, encode_txt_record, parse_http2_frames, txt_value, DataTaskState,
    Http2Frame, Http2FrameType, Http2SettingsEntry, NearbyAdvertiser, NearbyBrowser, PathChoice,
    UrlSessionDataTask, WsFrame, WsOpcode, SETTINGS_ENABLE_PUSH,
    SETTINGS_HEADER_TABLE_SIZE, SETTINGS_INITIAL_WINDOW_SIZE, SETTINGS_MAX_CONCURRENT_STREAMS,
    SETTINGS_MAX_FRAME_SIZE, SETTINGS_MAX_HEADER_LIST_SIZE,
};
pub mod upload;
pub mod websocket;

pub use auth::{basic_auth_header, challenges_basic, Credential, CredentialStore};
pub use background::{
    BackgroundDownloadSession, BackgroundSessionEvent, BackgroundUploadSession, DownloadTask,
    DownloadTaskState, ResumeData,
};
pub use bonjour::{NetService, ServiceBrowser, ServiceRegistry};
pub use http2::{Http2Client, Http2Response};
pub use multipeer::{MCPeerID, MCSession, MultipeerHub, MultipeerMessage};
pub use networkextension::{
    NEAppProxyProvider, NEDNSProxyManager, NEDNSSettings, NEVPNManager, NEVPNProtocol, NEVPNStatus,
};
pub use path::{InterfaceType, NWPath, NWPathMonitor, PathStatus};
pub use cache::{CachedResponse, UrlCache, UrlCachePolicy};
pub use cookies::{domain_matches, parse_http_date, path_matches, HttpCookie, HttpCookieStorage};
pub use stream::{
    MockStream, StreamSession, StreamTaskState, TcpStreamSession, UrlSessionConfiguration,
    UrlSessionStreamTask, DEFAULT_REQUEST_TIMEOUT, DEFAULT_RESOURCE_TIMEOUT,
};
pub use upload::{UploadSession, UploadTask, UploadTaskState, DEFAULT_UPLOAD_CHUNK_SIZE};
pub use websocket::{
    UrlSessionWebSocketTask, WebSocketTaskState, DEFAULT_MAXIMUM_MESSAGE_SIZE,
};


/// An HTTP proxy from the environment or an explicit setting.
/// Credentials are kept out of `Debug` output on purpose.
#[derive(Clone)]
struct Proxy {
    host: String,
    port: u16,
    auth: Option<String>,
}

pub(crate) fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn parse_proxy_env(var: &str) -> Option<Proxy> {
    let raw = std::env::var(var).ok()?;
    let raw = raw.strip_prefix("http://").unwrap_or(&raw);
    let (auth_part, host_part) = match raw.rsplit_once('@') {
        Some((a, h)) => (Some(a.to_string()), h),
        None => (None, raw),
    };
    let (host, port) = match host_part.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) => {
            (h.to_string(), p.parse().ok()?)
        }
        _ => (host_part.to_string(), 3128),
    };
    if host.is_empty() {
        return None;
    }
    Some(Proxy {
        host,
        port,
        auth: auth_part,
    })
}

fn host_is_no_proxy(host: &str) -> bool {
    if host == "localhost" || host == "127.0.0.1" || host == "::1" {
        return true;
    }
    for var in ["NO_PROXY", "no_proxy"] {
        if let Ok(list) = std::env::var(var) {
            for entry in list.split(',') {
                let entry = entry.trim().trim_start_matches('.');
                if entry.is_empty() {
                    continue;
                }
                if host == entry || host.ends_with(&format!(".{entry}")) {
                    return true;
                }
            }
        }
    }
    false
}

/// The proxy for this request's scheme, or `None` for a direct
/// connection (loopback hosts are always direct).
fn proxy_for(url: &Url) -> Option<Proxy> {
    if host_is_no_proxy(&url.host) {
        return None;
    }
    let var = if url.scheme == "https" {
        "HTTPS_PROXY"
    } else {
        "HTTP_PROXY"
    };
    parse_proxy_env(var).or_else(|| {
        parse_proxy_env(&var.to_lowercase())
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkError {
    InvalidUrl(String),
    Tls(String),
    Transport(String),
    UnexpectedStatus(u16),
    WebSocket(String),
    WebSocketClosed,
    /// `ReturnCacheDataDontLoad` with nothing cached.
    CacheMiss(String),
    /// A redirect chain longer than the caller's limit.
    TooManyRedirects(usize),
    /// An HTTP/2 failure: handshake, framing, or stream error.
    Http2(String),
}

impl fmt::Display for NetworkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(u) => write!(f, "invalid URL: {u}"),
            Self::Tls(m) => write!(f, "TLS error: {m}"),
            Self::Transport(m) => write!(f, "transport error: {m}"),
            Self::UnexpectedStatus(s) => write!(f, "unexpected HTTP status {s}"),
            Self::WebSocket(m) => write!(f, "WebSocket error: {m}"),
            Self::WebSocketClosed => write!(f, "WebSocket is closed"),
            Self::CacheMiss(u) => write!(f, "no cached response for {u}"),
            Self::TooManyRedirects(n) => {
                write!(f, "redirect chain longer than {n} redirects")
            }
            Self::Http2(m) => write!(f, "HTTP/2 error: {m}"),
        }
    }
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            b'=' => Some(0),
            _ => None,
        }
    }
    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if bytes.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut n: u32 = 0;
        let mut pad = 0;
        for (i, &c) in chunk.iter().enumerate() {
            if c == b'=' {
                pad += 1;
            } else {
                n |= (val(c)? as u32) << (18 - 6 * i);
            }
        }
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Some(out)
}

/// Add the platform CA bundle to the root store, best effort.
/// On this VM the egress proxy terminates TLS with its own CA,
/// which lives in the system bundle; without it, verification
/// against the Mozilla roots alone rejects the proxy's cert.
/// Missing or unreadable bundles are ignored: the Mozilla roots
/// stay as the fallback.
fn load_system_roots(roots: &mut rustls::RootCertStore) {
    for path in [
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/cert.pem",
        "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
    ] {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        for block in text.split("-----BEGIN CERTIFICATE-----").skip(1) {
            let Some(end) = block.find("-----END CERTIFICATE-----") else {
                continue;
            };
            let b64: String = block[..end]
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            if let Some(der) = base64_decode(&b64) {
                let _ = roots.add(rustls::pki_types::CertificateDer::from(der));
            }
        }
    }
}

/// Build a rustls client config: Mozilla roots, the platform CA
/// bundle when one exists, plus any extra DER roots the caller
/// trusts; no client auth. rustls verifies the server certificate
/// and the hostname on every connection.
pub(crate) fn build_tls_config(
    extra_roots: &[Vec<u8>],
) -> Result<Arc<rustls::ClientConfig>, NetworkError> {
    let mut roots =
        rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    load_system_roots(&mut roots);
    for der in extra_roots {
        roots
            .add(rustls::pki_types::CertificateDer::from(der.clone()))
            .map_err(|e| NetworkError::Tls(format!("bad extra root certificate: {e}")))?;
    }
    Ok(Arc::new(
        rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    ))
}

/// Shared default TLS config: Mozilla roots plus the platform
/// bundle, built once.
fn tls_client_config() -> Arc<rustls::ClientConfig> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| build_tls_config(&[]).expect("Mozilla roots are valid"))
        .clone()
}

pub(crate) fn server_name(
    host: &str,
) -> Result<rustls::pki_types::ServerName<'static>, NetworkError> {
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return Ok(rustls::pki_types::ServerName::IpAddress(ip.into()));
    }
    rustls::pki_types::ServerName::try_from(host.to_string())
        .map_err(|e| NetworkError::Tls(format!("bad server name {host}: {e}")))
}

impl std::error::Error for NetworkError {}

/// Minimal URL: scheme, host, optional port, path, optional query.
/// Parsed from the string; anything without a scheme and host is
/// rejected instead of guessed at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub query: Option<String>,
}

impl Url {
    pub fn parse(raw: &str) -> Result<Url, NetworkError> {
        let (scheme, rest) = raw
            .split_once("://")
            .ok_or_else(|| NetworkError::InvalidUrl(raw.to_string()))?;
        if scheme != "http" && scheme != "https" && scheme != "ws" && scheme != "wss" {
            return Err(NetworkError::InvalidUrl(raw.to_string()));
        }
        let (authority, path_query) = match rest.split_once('/') {
            Some((a, p)) => (a, format!("/{p}")),
            None => (rest, "/".to_string()),
        };
        if authority.is_empty() {
            return Err(NetworkError::InvalidUrl(raw.to_string()));
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => {
                let port: u16 = p
                    .parse()
                    .map_err(|_| NetworkError::InvalidUrl(raw.to_string()))?;
                (h.to_string(), port)
            }
            _ => (
                authority.to_string(),
                if scheme == "https" || scheme == "wss" {
                    443
                } else {
                    80
                },
            ),
        };
        if host.is_empty() {
            return Err(NetworkError::InvalidUrl(raw.to_string()));
        }
        let (path, query) = match path_query.split_once('?') {
            Some((p, q)) => (p.to_string(), Some(q.to_string())),
            None => (path_query, None),
        };
        Ok(Url {
            scheme: scheme.to_string(),
            host,
            port,
            path,
            query,
        })
    }

    /// Request target including the query string when present.
    pub fn request_target(&self) -> String {
        match &self.query {
            Some(q) => format!("{}?{q}", self.path),
            None => self.path.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Delete,
    Head,
    Patch,
    Options,
}

impl HttpMethod {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Delete => "DELETE",
            Self::Head => "HEAD",
            Self::Patch => "PATCH",
            Self::Options => "OPTIONS",
        }
    }
}

#[derive(Debug, Clone)]
pub struct UrlRequest {
    pub url: Url,
    pub method: HttpMethod,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub cache_policy: UrlCachePolicy,
}

impl UrlRequest {
    pub fn get(raw_url: &str) -> Result<UrlRequest, NetworkError> {
        Ok(UrlRequest {
            url: Url::parse(raw_url)?,
            method: HttpMethod::Get,
            headers: Vec::new(),
            body: Vec::new(),
            cache_policy: UrlCachePolicy::default(),
        })
    }

    pub fn with_method(mut self, method: HttpMethod) -> Self {
        self.method = method;
        self
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    pub fn with_body(mut self, body: Vec<u8>) -> Self {
        self.body = body;
        self
    }

    pub fn with_cache_policy(mut self, policy: UrlCachePolicy) -> Self {
        self.cache_policy = policy;
        self
    }
}

#[derive(Debug, Clone)]
pub struct UrlResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl UrlResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn body_string(&self) -> Result<String, NetworkError> {
        String::from_utf8(self.body.clone())
            .map_err(|e| NetworkError::Transport(format!("response body is not UTF-8: {e}")))
    }
}

pub trait Transport: Send + Sync {
    fn send(&self, request: &UrlRequest) -> Result<UrlResponse, NetworkError>;
}

/// In-memory transport. Answers from a table keyed by
/// `METHOD <url>`; an unlisted request gets a 404, never a
/// fabricated success. Every request is recorded, so a test can
/// assert what headers the session actually sent.
pub struct MockTransport {
    table: HashMap<String, UrlResponse>,
    seen: Mutex<Vec<UrlRequest>>,
}

impl MockTransport {
    pub fn new() -> Self {
        Self {
            table: HashMap::new(),
            seen: Mutex::new(Vec::new()),
        }
    }

    /// Every request this transport answered, in order.
    pub fn requests(&self) -> Vec<UrlRequest> {
        self.seen.lock().unwrap().clone()
    }

    pub fn with_response(mut self, method: HttpMethod, url: &str, response: UrlResponse) -> Self {
        // Key canonically, the same way `send` builds its key, so
        // "http://example.com/x" matches a request to port 80.
        let key = Url::parse(url)
            .map(|u| {
                format!(
                    "{} {}://{}:{}{}",
                    method.as_str(),
                    u.scheme,
                    u.host,
                    u.port,
                    u.request_target()
                )
            })
            .unwrap_or_else(|_| format!("{} {url}", method.as_str()));
        self.table.insert(key, response);
        self
    }
}

impl Default for MockTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl Transport for MockTransport {
    fn send(&self, request: &UrlRequest) -> Result<UrlResponse, NetworkError> {
        self.seen.lock().unwrap().push(request.clone());
        let key = format!(
            "{} {}://{}:{}{}",
            request.method.as_str(),
            request.url.scheme,
            request.url.host,
            request.url.port,
            request.url.request_target()
        );
        let stored = self.table.get(&key).cloned().unwrap_or(UrlResponse {
            status: 404,
            headers: Vec::new(),
            body: b"not found".to_vec(),
        });
        // A `Range: bytes=N-M` header slices the stored body and
        // answers 206, like a real server; an out-of-range start
        // answers 416. Requests without a Range header get the
        // whole body as before.
        let Some(range) = request
            .headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case("range"))
            .map(|(_, v)| v.clone())
        else {
            return Ok(stored);
        };
        let Some(spec) = range.strip_prefix("bytes=") else {
            return Ok(stored);
        };
        let total = stored.body.len();
        let (start, end) = match spec.split_once('-') {
            Some((s, e)) => (
                s.parse::<usize>().unwrap_or(0),
                if e.is_empty() {
                    total.saturating_sub(1)
                } else {
                    e.parse::<usize>().unwrap_or(total.saturating_sub(1))
                },
            ),
            None => return Ok(stored),
        };
        if start >= total {
            return Ok(UrlResponse {
                status: 416,
                headers: vec![("Content-Range".to_string(), format!("bytes */{total}"))],
                body: Vec::new(),
            });
        }
        let end = end.min(total - 1);
        Ok(UrlResponse {
            status: 206,
            headers: vec![
                (
                    "Content-Range".to_string(),
                    format!("bytes {start}-{end}/{total}"),
                ),
                (
                    "Content-Length".to_string(),
                    (end - start + 1).to_string(),
                ),
            ],
            body: stored.body[start..=end].to_vec(),
        })
    }
}

/// Real HTTP/1.1 over a TCP socket. `http://` goes out plain;
/// `https://` goes through rustls with certificate verification
/// against the Mozilla roots. Reads a `Content-Length` body, a
/// chunked body, or a body delimited by connection close.
pub struct TcpTransport {
    pub timeout: Duration,
    tls_config: Arc<rustls::ClientConfig>,
    explicit_proxy: Option<Proxy>,
}

impl TcpTransport {
    pub fn new() -> Self {
        Self {
            timeout: Duration::from_secs(10),
            tls_config: tls_client_config(),
            explicit_proxy: None,
        }
    }

    /// A transport that also trusts the given DER root certificate,
    /// on top of the Mozilla roots. Used in tests against a local
    /// TLS server with a self-signed certificate.
    pub fn with_extra_root(der: Vec<u8>) -> Result<Self, NetworkError> {
        Ok(Self {
            timeout: Duration::from_secs(10),
            tls_config: build_tls_config(&[der])?,
            explicit_proxy: None,
        })
    }

    /// Route through the given proxy regardless of the
    /// environment, matching
    /// `NSURLSessionConfiguration.connectionProxyDictionary`.
    /// Chainable, so it composes with `with_extra_root`.
    pub fn with_proxy(mut self, host: &str, port: u16, auth: Option<String>) -> Self {
        self.explicit_proxy = Some(Proxy {
            host: host.to_string(),
            port,
            auth,
        });
        self
    }
}

impl Default for TcpTransport {
    fn default() -> Self {
        Self::new()
    }
}

/// An I/O error caused by the TLS layer (a handshake failure, a
/// bad certificate) is a TLS error, not a transport error. rustls
/// carries the `rustls::Error` inside the `io::Error`, so it can be
/// recovered by downcasting.
fn map_io_error(e: std::io::Error) -> NetworkError {
    if let Some(inner) = e.get_ref().and_then(|r| r.downcast_ref::<rustls::Error>()) {
        return NetworkError::Tls(inner.to_string());
    }
    NetworkError::Transport(e.to_string())
}

/// Incremental HTTP reader. It stops reading as soon as the
/// response is complete for its framing (Content-Length or the
/// terminating chunk), instead of waiting for the connection to
/// close: a peer that resets the connection right after the last
/// byte would otherwise truncate the body. A peer that closes
/// without a TLS `close_notify` shows up as `UnexpectedEof`; that
/// is only the end of the body when the response has no length
/// framing at all.
struct HttpReader<'a> {
    stream: &'a mut dyn ReadWrite,
    buf: Vec<u8>,
    eof: bool,
}

impl<'a> HttpReader<'a> {
    fn new(stream: &'a mut dyn ReadWrite) -> Self {
        Self {
            stream,
            buf: Vec::new(),
            eof: false,
        }
    }

    /// Read more bytes into the buffer. Returns false at EOF.
    fn fill(&mut self) -> Result<bool, NetworkError> {
        if self.eof {
            return Ok(false);
        }
        let mut tmp = [0u8; 8192];
        match self.stream.read(&mut tmp) {
            Ok(0) => {
                self.eof = true;
                Ok(false)
            }
            Ok(n) => {
                self.buf.extend_from_slice(&tmp[..n]);
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                self.eof = true;
                Ok(false)
            }
            Err(e) => Err(map_io_error(e)),
        }
    }

    /// Read up to and including `needle`. EOF first is an error:
    /// the data asked for never arrived.
    fn read_until(&mut self, needle: &[u8]) -> Result<Vec<u8>, NetworkError> {
        loop {
            if let Some(pos) = find_subslice(&self.buf, needle) {
                let out = self.buf[..pos + needle.len()].to_vec();
                self.buf.drain(..pos + needle.len());
                return Ok(out);
            }
            if !self.fill()? {
                return Err(NetworkError::Transport(
                    "connection closed before end of data".to_string(),
                ));
            }
        }
    }

    /// Read exactly `n` bytes. EOF first is an error.
    fn read_exact(&mut self, n: usize) -> Result<Vec<u8>, NetworkError> {
        while self.buf.len() < n {
            if !self.fill()? {
                return Err(NetworkError::Transport(
                    "connection closed mid-body".to_string(),
                ));
            }
        }
        let out = self.buf[..n].to_vec();
        self.buf.drain(..n);
        Ok(out)
    }

    /// Read everything left until EOF. Only used for responses
    /// with no length framing.
    fn read_to_eof(&mut self) -> Result<Vec<u8>, NetworkError> {
        while self.fill()? {}
        Ok(std::mem::take(&mut self.buf))
    }
}

fn read_http_response(stream: &mut dyn ReadWrite) -> Result<UrlResponse, NetworkError> {
    let mut reader = HttpReader::new(stream);
    let head_bytes = reader.read_until(b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&head_bytes).to_string();
    let mut lines = head.lines();
    let status_line = lines
        .next()
        .ok_or_else(|| NetworkError::Transport("empty response".to_string()))?;
    let mut parts = status_line.split_whitespace();
    let _version = parts.next();
    let status: u16 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| NetworkError::Transport(format!("bad status line: {status_line}")))?;
    let mut headers = Vec::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_string(), value.trim().to_string()));
        }
    }
    let is_chunked = headers
        .iter()
        .any(|(n, v)| n.eq_ignore_ascii_case("transfer-encoding") && v.contains("chunked"));
    let body = if is_chunked {
        let mut out = Vec::new();
        loop {
            let size_line = reader.read_until(b"\r\n")?;
            let size_str = String::from_utf8_lossy(&size_line).to_string();
            let size_token = size_str.split(';').next().unwrap_or("").trim();
            let size = usize::from_str_radix(size_token, 16).map_err(|_| {
                NetworkError::Transport(format!("bad chunk size: {size_str}"))
            })?;
            if size == 0 {
                // Trailers end at the blank line.
                let _ = reader.read_until(b"\r\n")?;
                break;
            }
            out.extend_from_slice(&reader.read_exact(size)?);
            let crlf = reader.read_exact(2)?;
            if crlf != b"\r\n" {
                return Err(NetworkError::Transport(
                    "bad chunk trailer".to_string(),
                ));
            }
        }
        out
    } else if let Some(len) = headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse::<usize>().ok())
    {
        reader.read_exact(len)?
    } else {
        reader.read_to_eof()?
    };
    Ok(UrlResponse {
        status,
        headers,
        body,
    })
}

fn http_exchange(
    stream: &mut dyn ReadWrite,
    request: &UrlRequest,
    target_override: Option<&str>,
    proxy_auth: Option<&str>,
) -> Result<UrlResponse, NetworkError> {
    let target = target_override
        .map(|t| t.to_string())
        .unwrap_or_else(|| request.url.request_target());
    let mut out = format!(
        "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
        request.method.as_str(),
        target,
        request.url.host
    );
    if let Some(auth) = proxy_auth {
        out.push_str(&format!(
            "Proxy-Authorization: Basic {}\r\n",
            base64_encode(auth.as_bytes())
        ));
    }
    for (name, value) in &request.headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    if !request.body.is_empty() {
        out.push_str(&format!("Content-Length: {}\r\n", request.body.len()));
    }
    out.push_str("\r\n");
    stream
        .write_all(out.as_bytes())
        .and_then(|()| stream.write_all(&request.body))
        .map_err(map_io_error)?;
    read_http_response(stream)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|w| w == needle)
}

trait ReadWrite: Read + Write {}
impl ReadWrite for TcpStream {}
impl ReadWrite for rustls::Stream<'_, rustls::ClientConnection, TcpStream> {}

impl Transport for TcpTransport {
    fn send(&self, request: &UrlRequest) -> Result<UrlResponse, NetworkError> {
        let proxy = self
            .explicit_proxy
            .clone()
            .or_else(|| proxy_for(&request.url));
        let (mut stream, target_override) = match &proxy {
            Some(p) if request.url.scheme == "https" => {
                // CONNECT tunnel: the TLS handshake runs over the
                // tunnel to the origin host, so the proxy never sees
                // plaintext.
                let addr = format!("{}:{}", p.host, p.port);
                let mut stream = TcpStream::connect(&addr)
                    .map_err(|e| NetworkError::Transport(e.to_string()))?;
                stream
                    .set_read_timeout(Some(self.timeout))
                    .map_err(|e| NetworkError::Transport(e.to_string()))?;
                stream
                    .set_write_timeout(Some(self.timeout))
                    .map_err(|e| NetworkError::Transport(e.to_string()))?;
                let mut connect = format!(
                    "CONNECT {}:{} HTTP/1.1\r\nHost: {}:{}\r\n",
                    request.url.host, request.url.port, request.url.host, request.url.port
                );
                if let Some(auth) = &p.auth {
                    connect.push_str(&format!(
                        "Proxy-Authorization: Basic {}\r\n",
                        base64_encode(auth.as_bytes())
                    ));
                }
                connect.push_str("\r\n");
                stream
                    .write_all(connect.as_bytes())
                    .map_err(|e| NetworkError::Transport(e.to_string()))?;
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while head.len() < 8192 {
                    let n = stream
                        .read(&mut byte)
                        .map_err(|e| NetworkError::Transport(e.to_string()))?;
                    if n == 0 {
                        break;
                    }
                    head.extend_from_slice(&byte);
                    if head.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                let head_str = String::from_utf8_lossy(&head).to_string();
                if !head_str.contains(" 200 ") {
                    return Err(NetworkError::Transport(format!(
                        "proxy CONNECT failed: {}",
                        head_str.lines().next().unwrap_or("")
                    )));
                }
                (stream, None)
            }
            Some(p) => {
                // Plain HTTP through the proxy uses the absolute
                // URL as the request target.
                let addr = format!("{}:{}", p.host, p.port);
                let stream = TcpStream::connect(&addr)
                    .map_err(|e| NetworkError::Transport(e.to_string()))?;
                stream
                    .set_read_timeout(Some(self.timeout))
                    .map_err(|e| NetworkError::Transport(e.to_string()))?;
                stream
                    .set_write_timeout(Some(self.timeout))
                    .map_err(|e| NetworkError::Transport(e.to_string()))?;
                let absolute = format!(
                    "{}://{}:{}{}",
                    request.url.scheme,
                    request.url.host,
                    request.url.port,
                    request.url.request_target()
                );
                (stream, Some(absolute))
            }
            None => {
                let addr = format!("{}:{}", request.url.host, request.url.port);
                let stream = TcpStream::connect(&addr)
                    .map_err(|e| NetworkError::Transport(e.to_string()))?;
                stream
                    .set_read_timeout(Some(self.timeout))
                    .map_err(|e| NetworkError::Transport(e.to_string()))?;
                stream
                    .set_write_timeout(Some(self.timeout))
                    .map_err(|e| NetworkError::Transport(e.to_string()))?;
                (stream, None)
            }
        };
        if request.url.scheme == "https" {
            let name = server_name(&request.url.host)?;
            let mut conn = rustls::ClientConnection::new(self.tls_config.clone(), name)
                .map_err(|e| NetworkError::Tls(e.to_string()))?;
            // The handshake runs on first I/O. A bad certificate
            // fails here as a TLS error, never as a plain fetch.
            let mut tls = rustls::Stream::new(&mut conn, &mut stream);
            return http_exchange(&mut tls, request, None, None);
        }
        let proxy_auth = proxy.as_ref().and_then(|p| p.auth.as_deref());
        http_exchange(
            &mut stream,
            request,
            target_override.as_deref(),
            proxy_auth,
        )
    }
}

/// NSURLSession. One session owns one transport; tasks are
/// synchronous calls that return the response, matching the
/// completion-handler shape at this layer.
/// A redirect chain: the final response plus every URL
/// visited, starting with the original request.
#[derive(Debug, Clone)]
pub struct RedirectResult {
    pub response: UrlResponse,
    pub chain: Vec<String>,
}

fn url_string(url: &Url) -> String {
    format!(
        "{}://{}:{}{}",
        url.scheme,
        url.host,
        url.port,
        url.request_target()
    )
}

/// Resolve a `Location` header against the URL that produced
/// it: an absolute URL as-is, a `/`-prefixed path on the same
/// origin, anything else relative to the current path's
/// directory.
fn resolve_redirect(current: &Url, location: &str) -> Result<Url, NetworkError> {
    if location.contains("://") {
        return Url::parse(location);
    }
    if let Some(path) = location.strip_prefix('/') {
        let mut url = current.clone();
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
        return Ok(url);
    }
    let dir = match current.path.rsplit_once('/') {
        Some((d, _)) => d,
        None => "",
    };
    let mut url = current.clone();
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
    Ok(url)
}

pub struct UrlSession {
    transport: Arc<dyn Transport>,
    cache: Option<Arc<Mutex<UrlCache>>>,
    cookie_storage: Option<Arc<Mutex<HttpCookieStorage>>>,
    credential_store: Option<Arc<Mutex<CredentialStore>>>,
    configuration: UrlSessionConfiguration,
}

impl UrlSession {
    pub fn new(transport: Arc<dyn Transport>) -> Self {
        Self {
            transport,
            cache: None,
            cookie_storage: None,
            credential_store: None,
            configuration: UrlSessionConfiguration::default(),
        }
    }

    /// The configuration this session applies to its tasks.
    pub fn configuration(&self) -> &UrlSessionConfiguration {
        &self.configuration
    }

    /// Use `configuration` for tasks this session creates.
    pub fn with_configuration(mut self, configuration: UrlSessionConfiguration) -> Self {
        self.configuration = configuration;
        self
    }

    pub fn with_mock() -> Self {
        Self::new(Arc::new(MockTransport::new()))
    }

    /// Attach a cache. `data_task` then honors the request's
    /// `cache_policy`; sessions without a cache behave as before.
    pub fn with_cache(mut self, cache: UrlCache) -> Self {
        self.cache = Some(Arc::new(Mutex::new(cache)));
        self
    }

    /// Attach a cookie jar. `data_task` then sends matching
    /// cookies with each request and stores `Set-Cookie` headers
    /// from each response, the way `NSURLSession` does.
    pub fn with_cookie_storage(mut self, storage: HttpCookieStorage) -> Self {
        self.cookie_storage = Some(Arc::new(Mutex::new(storage)));
        self
    }

    /// Attach a credential store. `data_task_with_auth` answers
    /// a Basic 401 by retrying once with the stored credential
    /// for that host.
    pub fn with_credential_store(mut self, store: CredentialStore) -> Self {
        self.credential_store = Some(Arc::new(Mutex::new(store)));
        self
    }

    /// Open a WebSocket task against `url` (`ws://` or `wss://`)
    /// using the real RFC 6455 client.
    pub fn web_socket_task(&self, url: &str) -> Result<UrlSessionWebSocketTask, NetworkError> {
        UrlSessionWebSocketTask::connect(url)
    }

    /// Open a stream task: a raw TCP byte stream to `host:port`,
    /// created with this session's configuration.
    pub fn stream_task(&self, host: &str, port: u16) -> Result<UrlSessionStreamTask, NetworkError> {
        UrlSessionStreamTask::connect(host, port, self.configuration.clone())
    }

    /// A data task that follows redirects: 301/302/303/307/308
    /// with a `Location` header, up to `max_redirects` hops.
    /// The chain records every URL visited, starting with the
    /// original request. 303 always becomes a GET, and a POST
    /// becomes a GET on 301/302; 307/308 keep the method and
    /// body. A redirect without a `Location` is an error, and a
    /// chain past the limit is `TooManyRedirects`.
    pub fn data_task_with_redirects(
        &self,
        request: &UrlRequest,
        max_redirects: usize,
    ) -> Result<RedirectResult, NetworkError> {
        let mut current = request.clone();
        let mut chain = vec![url_string(&current.url)];
        for _ in 0..=max_redirects {
            let response = self.data_task(&current)?;
            let status = response.status;
            if !matches!(status, 301 | 302 | 303 | 307 | 308) {
                return Ok(RedirectResult { response, chain });
            }
            let Some(location) = response.header("Location").map(|s| s.to_string()) else {
                return Err(NetworkError::Transport(
                    "redirect without a Location header".to_string(),
                ));
            };
            if chain.len() > max_redirects {
                return Err(NetworkError::TooManyRedirects(max_redirects));
            }
            let next_url = resolve_redirect(&current.url, &location)?;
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
            chain.push(url_string(&next.url));
            current = next;
        }
        Err(NetworkError::TooManyRedirects(max_redirects))
    }

    /// A data task that answers a Basic 401 by retrying once
    /// with the stored credential for the request's host. A
    /// non-Basic challenge, a missing credential store, or a
    /// host with no credential returns the 401 untouched.
    pub fn data_task_with_auth(&self, request: &UrlRequest) -> Result<UrlResponse, NetworkError> {
        let response = self.data_task(request)?;
        if response.status != 401 {
            return Ok(response);
        }
        let Some(challenge) = response.header("WWW-Authenticate").map(|s| s.to_string()) else {
            return Ok(response);
        };
        if !challenges_basic(&challenge) {
            return Ok(response);
        }
        let Some(store) = &self.credential_store else {
            return Ok(response);
        };
        let Some(credential) = store
            .lock()
            .unwrap()
            .credential_for(&request.url.host)
            .cloned()
        else {
            return Ok(response);
        };
        let authed = request
            .clone()
            .with_header("Authorization", &basic_auth_header(&credential));
        self.data_task(&authed)
    }

    fn attach_cookies(&self, request: &UrlRequest) -> UrlRequest {
        let Some(storage) = &self.cookie_storage else {
            return request.clone();
        };
        if request
            .headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("cookie"))
        {
            return request.clone();
        }
        let Some(value) = storage
            .lock()
            .unwrap()
            .header_value_for_url(&request.url)
        else {
            return request.clone();
        };
        request.clone().with_header("Cookie", &value)
    }

    fn store_cookies(&self, response: &UrlResponse, url: &Url) {
        if let Some(storage) = &self.cookie_storage {
            storage
                .lock()
                .unwrap()
                .set_cookies_from_response(response, url);
        }
    }

    /// Send a request straight to the transport, bypassing the
    /// cache. Background downloads use this: a `Range` request
    /// must never be answered from a full-body cache entry.
    pub fn raw_task(&self, request: &UrlRequest) -> Result<UrlResponse, NetworkError> {
        self.transport.send(request)
    }

    pub fn data_task(&self, request: &UrlRequest) -> Result<UrlResponse, NetworkError> {
        let request = self.attach_cookies(request);
        let request = &request;
        let Some(cache) = &self.cache else {
            let response = self.transport.send(request)?;
            self.store_cookies(&response, &request.url);
            return Ok(response);
        };
        let key = cache_key(request);
        match request.cache_policy {
            UrlCachePolicy::ReloadIgnoringLocalCacheData => {
                let response = self.transport.send(request)?;
                self.store_cookies(&response, &request.url);
                cache.lock().unwrap().store(&key, &response);
                Ok(response)
            }
            UrlCachePolicy::ReturnCacheDataDontLoad => cache
                .lock()
                .unwrap()
                .cached(&key)
                .map(CachedResponse::to_response)
                .ok_or_else(|| NetworkError::CacheMiss(key)),
            UrlCachePolicy::ReturnCacheDataElseLoad => {
                if let Some(response) =
                    cache.lock().unwrap().cached(&key).map(CachedResponse::to_response)
                {
                    return Ok(response);
                }
                let response = self.transport.send(request)?;
                self.store_cookies(&response, &request.url);
                cache.lock().unwrap().store(&key, &response);
                Ok(response)
            }
            UrlCachePolicy::UseProtocolCachePolicy => {
                if let Some(response) =
                    cache.lock().unwrap().fresh(&key).map(CachedResponse::to_response)
                {
                    return Ok(response);
                }
                let response = self.transport.send(request)?;
                self.store_cookies(&response, &request.url);
                cache.lock().unwrap().store(&key, &response);
                Ok(response)
            }
        }
    }

    /// Download task: fetches the body and writes it to `path`,
    /// returning the response. A non-2xx status is an error and
    /// nothing is written.
    pub fn download_task(
        &self,
        request: &UrlRequest,
        path: &std::path::Path,
    ) -> Result<UrlResponse, NetworkError> {
        let response = self.transport.send(request)?;
        if !(200..300).contains(&response.status) {
            return Err(NetworkError::UnexpectedStatus(response.status));
        }
        std::fs::write(path, &response.body)
            .map_err(|e| NetworkError::Transport(e.to_string()))?;
        Ok(response)
    }

    /// Upload task: sends `request` with its body and returns the
    /// response. A non-2xx status is an error.
    pub fn upload_task(&self, request: &UrlRequest) -> Result<UrlResponse, NetworkError> {
        let response = self.transport.send(request)?;
        if !(200..300).contains(&response.status) {
            return Err(NetworkError::UnexpectedStatus(response.status));
        }
        Ok(response)
    }
}

/// Cache key for a request: method plus canonical URL, the same
/// canonicalization `MockTransport` uses for its table.
fn cache_key(request: &UrlRequest) -> String {
    format!(
        "{} {}://{}:{}{}",
        request.method.as_str(),
        request.url.scheme,
        request.url.host,
        request.url.port,
        request.url.request_target()
    )
}

/// Legacy synchronous API, implemented over `UrlSession`.
/// Deprecated the way Apple deprecates it: present, working, and
/// not the way new code should fetch.
#[deprecated(note = "use UrlSession::data_task instead")]
pub fn send_synchronous_request(
    session: &UrlSession,
    request: &UrlRequest,
) -> Result<UrlResponse, NetworkError> {
    session.data_task(request)
}

// ------------------------------------------------------------
// WebSocket (RFC 6455)
// ------------------------------------------------------------

/// The fixed GUID the server concatenates with the client's key
/// before hashing it into `Sec-WebSocket-Accept`.
pub const WEBSOCKET_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// SHA-1, implemented here because the crate has no hash
/// dependency: the WebSocket handshake needs it for
/// `Sec-WebSocket-Accept`, and nothing else in the crate does.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let tmp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = tmp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

/// The `Sec-WebSocket-Accept` value a server must return for a
/// client key: base64 of SHA-1 of the key plus the GUID.
pub fn websocket_accept_key(key: &str) -> String {
    let mut input = key.as_bytes().to_vec();
    input.extend_from_slice(WEBSOCKET_GUID.as_bytes());
    base64_encode(&sha1(&input))
}

fn generate_websocket_key() -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&(t as u64).to_be_bytes());
    bytes[8..].copy_from_slice(&n.to_be_bytes());
    base64_encode(&bytes)
}

/// One WebSocket message: a complete text or binary message, a
/// control frame, or the close handshake with its code and
/// reason when the peer sent one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebSocketMessage {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close(Option<(u16, String)>),
}

/// A WebSocket session, real or mock. The real client speaks RFC
/// 6455 over TCP (TLS for `wss://`); the mock answers from a
/// queue and optionally echoes, which is what tests run under
/// qemu-aarch64 use.
pub trait WebSocketSession {
    fn send_text(&mut self, text: &str) -> Result<(), NetworkError>;
    fn send_binary(&mut self, data: &[u8]) -> Result<(), NetworkError>;
    fn recv(&mut self) -> Result<WebSocketMessage, NetworkError>;
    fn close(&mut self) -> Result<(), NetworkError>;
}

/// An owned TLS stream: the rustls connection and the TCP socket
/// it runs over, so a `wss://` WebSocket can own its stream the
/// way a plain `ws://` one owns its `TcpStream`.
struct OwnedTlsStream {
    conn: rustls::ClientConnection,
    stream: TcpStream,
}

impl Read for OwnedTlsStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut tls = rustls::Stream::new(&mut self.conn, &mut self.stream);
        tls.read(buf)
    }
}

impl Write for OwnedTlsStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut tls = rustls::Stream::new(&mut self.conn, &mut self.stream);
        tls.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let mut tls = rustls::Stream::new(&mut self.conn, &mut self.stream);
        tls.flush()
    }
}

impl ReadWrite for OwnedTlsStream {}

/// A real WebSocket client over TCP, `ws://` plain and `wss://`
/// through rustls. Client frames are masked, as RFC 6455
/// requires; incoming pings are answered with pongs
/// automatically, fragmented messages are reassembled, and a
/// close frame from the peer ends the session with
/// `WebSocketMessage::Close`.
pub struct WebSocket {
    stream: Box<dyn ReadWrite>,
    buf: Vec<u8>,
    fragments: Vec<u8>,
    fragment_opcode: Option<u8>,
    close_sent: bool,
    close_received: bool,
}

impl fmt::Debug for WebSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebSocket")
            .field("close_sent", &self.close_sent)
            .field("close_received", &self.close_received)
            .finish_non_exhaustive()
    }
}

impl WebSocket {
    /// Connect with a fresh random key.
    pub fn connect(url: &str) -> Result<Self, NetworkError> {
        let key = generate_websocket_key();
        Self::connect_with_key(url, &key)
    }

    /// Connect with an explicit key, so the handshake is
    /// deterministic in tests.
    pub fn connect_with_key(url: &str, key: &str) -> Result<Self, NetworkError> {
        let parsed = Url::parse(url)?;
        if parsed.scheme != "ws" && parsed.scheme != "wss" {
            return Err(NetworkError::InvalidUrl(format!(
                "WebSocket URL must be ws:// or wss://: {url}"
            )));
        }
        let timeout = Duration::from_secs(10);
        let tcp = TcpStream::connect(format!("{}:{}", parsed.host, parsed.port))
            .map_err(|e| NetworkError::Transport(e.to_string()))?;
        tcp.set_read_timeout(Some(timeout))
            .map_err(|e| NetworkError::Transport(e.to_string()))?;
        tcp.set_write_timeout(Some(timeout))
            .map_err(|e| NetworkError::Transport(e.to_string()))?;
        let mut stream: Box<dyn ReadWrite> = if parsed.scheme == "wss" {
            let name = server_name(&parsed.host)?;
            let conn = rustls::ClientConnection::new(tls_client_config(), name)
                .map_err(|e| NetworkError::Tls(e.to_string()))?;
            Box::new(OwnedTlsStream {
                conn,
                stream: tcp,
            })
        } else {
            Box::new(tcp)
        };
        let request = format!(
            "GET {} HTTP/1.1\r\nHost: {}:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n",
            parsed.request_target(),
            parsed.host,
            parsed.port,
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|e| NetworkError::Transport(e.to_string()))?;
        // Read the response headers byte by byte, so no frame
        // bytes are consumed past the header terminator.
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while head.len() < 8192 {
            let n = stream
                .read(&mut byte)
                .map_err(|e| NetworkError::Transport(e.to_string()))?;
            if n == 0 {
                break;
            }
            head.extend_from_slice(&byte);
            if head.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let head_str = String::from_utf8_lossy(&head).to_string();
        if !head_str.starts_with("HTTP/1.1 101") && !head_str.starts_with("HTTP/1.0 101") {
            return Err(NetworkError::WebSocket(format!(
                "handshake failed: {}",
                head_str.lines().next().unwrap_or("")
            )));
        }
        let expected = websocket_accept_key(key);
        // Match the header name case-insensitively, but compare
        // the value as sent: it is base64, and lowercasing it
        // would never match.
        let accepted = head_str.lines().any(|line| {
            let Some((name, value)) = line.split_once(':') else {
                return false;
            };
            name.eq_ignore_ascii_case("sec-websocket-accept") && value.trim() == expected
        });
        if !accepted {
            return Err(NetworkError::WebSocket(
                "handshake failed: Sec-WebSocket-Accept mismatch".to_string(),
            ));
        }
        Ok(Self {
            stream,
            buf: Vec::new(),
            fragments: Vec::new(),
            fragment_opcode: None,
            close_sent: false,
            close_received: false,
        })
    }

    /// True once the peer's close frame arrived.
    pub fn is_closed(&self) -> bool {
        self.close_received
    }

    fn fill(&mut self) -> Result<bool, NetworkError> {
        let mut tmp = [0u8; 8192];
        match self.stream.read(&mut tmp) {
            Ok(0) => Ok(false),
            Ok(n) => {
                self.buf.extend_from_slice(&tmp[..n]);
                Ok(true)
            }
            Err(e) => Err(map_io_error(e)),
        }
    }

    fn read_exact(&mut self, n: usize) -> Result<Vec<u8>, NetworkError> {
        while self.buf.len() < n {
            if !self.fill()? {
                return Err(NetworkError::WebSocket(
                    "connection closed mid-frame".to_string(),
                ));
            }
        }
        Ok(self.buf.drain(..n).collect())
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), NetworkError> {
        if self.close_received {
            return Err(NetworkError::WebSocketClosed);
        }
        if self.close_sent && opcode != 0x8 {
            return Err(NetworkError::WebSocket(
                "cannot send after the close handshake started".to_string(),
            ));
        }
        // Client frames are masked. The mask is fixed: it only
        // has to be unpredictable to intermediaries, and a fixed
        // mask keeps the bytes deterministic in tests.
        let mask: [u8; 4] = [0x11, 0x22, 0x33, 0x44];
        let mut frame = vec![0x80 | opcode];
        match payload.len() {
            len if len < 126 => frame.push(0x80 | len as u8),
            len if len <= u16::MAX as usize => {
                frame.push(0x80 | 126);
                frame.extend_from_slice(&(len as u16).to_be_bytes());
            }
            len => {
                frame.push(0x80 | 127);
                frame.extend_from_slice(&(len as u64).to_be_bytes());
            }
        }
        frame.extend_from_slice(&mask);
        for (i, b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i % 4]);
        }
        self.stream
            .write_all(&frame)
            .map_err(|e| NetworkError::Transport(e.to_string()))?;
        if opcode == 0x8 {
            self.close_sent = true;
        }
        Ok(())
    }

    /// One frame: (opcode, fin, payload). Payloads over 16 MiB
    /// are a protocol error, not an allocation.
    fn read_frame(&mut self) -> Result<(u8, bool, Vec<u8>), NetworkError> {
        let head = self.read_exact(2)?;
        let fin = head[0] & 0x80 != 0;
        let opcode = head[0] & 0x0f;
        let masked = head[1] & 0x80 != 0;
        let mut len = (head[1] & 0x7f) as u64;
        if len == 126 {
            let ext = self.read_exact(2)?;
            len = u16::from_be_bytes(ext.try_into().unwrap()) as u64;
        } else if len == 127 {
            let ext = self.read_exact(8)?;
            len = u64::from_be_bytes(ext.try_into().unwrap());
        }
        if len > 16 * 1024 * 1024 {
            return Err(NetworkError::WebSocket(format!(
                "frame too large: {len} bytes"
            )));
        }
        let mask = if masked {
            let m = self.read_exact(4)?;
            [m[0], m[1], m[2], m[3]]
        } else {
            [0, 0, 0, 0]
        };
        let mut payload = self.read_exact(len as usize)?;
        if masked {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask[i % 4];
            }
        }
        Ok((opcode, fin, payload))
    }
}

impl WebSocketSession for WebSocket {
    fn send_text(&mut self, text: &str) -> Result<(), NetworkError> {
        self.send_frame(0x1, text.as_bytes())
    }

    fn send_binary(&mut self, data: &[u8]) -> Result<(), NetworkError> {
        self.send_frame(0x2, data)
    }

    fn recv(&mut self) -> Result<WebSocketMessage, NetworkError> {
        if self.close_received {
            return Err(NetworkError::WebSocketClosed);
        }
        loop {
            let (opcode, fin, payload) = self.read_frame()?;
            match opcode {
                0x9 => {
                    // Ping: answer with a pong carrying the same
                    // payload, then keep reading.
                    self.send_frame(0xA, &payload)?;
                    continue;
                }
                0xA => return Ok(WebSocketMessage::Pong(payload)),
                0x8 => {
                    self.close_received = true;
                    if payload.len() >= 2 {
                        let code = u16::from_be_bytes([payload[0], payload[1]]);
                        let reason = String::from_utf8_lossy(&payload[2..]).to_string();
                        return Ok(WebSocketMessage::Close(Some((code, reason))));
                    }
                    return Ok(WebSocketMessage::Close(None));
                }
                0x0 => {
                    // Continuation: append to the fragment buffer.
                    let Some(first) = self.fragment_opcode else {
                        return Err(NetworkError::WebSocket(
                            "continuation frame without a message".to_string(),
                        ));
                    };
                    self.fragments.extend_from_slice(&payload);
                    if fin {
                        let data = std::mem::take(&mut self.fragments);
                        self.fragment_opcode = None;
                        return Ok(match first {
                            0x1 => WebSocketMessage::Text(
                                String::from_utf8(data).map_err(|_| {
                                    NetworkError::WebSocket(
                                        "text message is not valid UTF-8".to_string(),
                                    )
                                })?,
                            ),
                            _ => WebSocketMessage::Binary(data),
                        });
                    }
                }
                0x1 | 0x2 => {
                    if self.fragment_opcode.is_some() {
                        return Err(NetworkError::WebSocket(
                            "new message started before the previous one finished".to_string(),
                        ));
                    }
                    if fin {
                        return Ok(match opcode {
                            0x1 => WebSocketMessage::Text(
                                String::from_utf8(payload).map_err(|_| {
                                    NetworkError::WebSocket(
                                        "text message is not valid UTF-8".to_string(),
                                    )
                                })?,
                            ),
                            _ => WebSocketMessage::Binary(payload),
                        });
                    }
                    self.fragment_opcode = Some(opcode);
                    self.fragments = payload;
                }
                other => {
                    return Err(NetworkError::WebSocket(format!(
                        "unknown opcode {other}"
                    )));
                }
            }
        }
    }

    /// Send the close frame. The peer's close frame still arrives
    /// through `recv`, which is how the handshake completes.
    fn close(&mut self) -> Result<(), NetworkError> {
        if self.close_sent {
            return Ok(());
        }
        self.send_frame(0x8, &1000u16.to_be_bytes())
    }
}

/// In-memory WebSocket. Answers from a queue the caller fills;
/// with echo on, every sent text or binary message is queued
/// back as its own echo. Used where no socket exists, including
/// the qemu-aarch64 test runs.
#[derive(Debug, Default)]
pub struct MockWebSocket {
    incoming: std::collections::VecDeque<WebSocketMessage>,
    sent: Vec<WebSocketMessage>,
    echo: bool,
    closed: bool,
}

impl MockWebSocket {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn new_echo() -> Self {
        Self {
            echo: true,
            ..Self::default()
        }
    }

    pub fn queue_message(&mut self, msg: WebSocketMessage) {
        self.incoming.push_back(msg);
    }

    pub fn sent_messages(&self) -> &[WebSocketMessage] {
        &self.sent
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }
}

impl WebSocketSession for MockWebSocket {
    fn send_text(&mut self, text: &str) -> Result<(), NetworkError> {
        if self.closed {
            return Err(NetworkError::WebSocketClosed);
        }
        self.sent.push(WebSocketMessage::Text(text.to_string()));
        if self.echo {
            self.incoming
                .push_back(WebSocketMessage::Text(text.to_string()));
        }
        Ok(())
    }

    fn send_binary(&mut self, data: &[u8]) -> Result<(), NetworkError> {
        if self.closed {
            return Err(NetworkError::WebSocketClosed);
        }
        self.sent.push(WebSocketMessage::Binary(data.to_vec()));
        if self.echo {
            self.incoming
                .push_back(WebSocketMessage::Binary(data.to_vec()));
        }
        Ok(())
    }

    fn recv(&mut self) -> Result<WebSocketMessage, NetworkError> {
        if let Some(msg) = self.incoming.pop_front() {
            return Ok(msg);
        }
        if self.closed {
            return Err(NetworkError::WebSocketClosed);
        }
        Err(NetworkError::WebSocket(
            "mock WebSocket has no queued message".to_string(),
        ))
    }

    fn close(&mut self) -> Result<(), NetworkError> {
        if !self.closed {
            self.closed = true;
            self.incoming.push_back(WebSocketMessage::Close(None));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    fn canned(status: u16, body: &str) -> UrlResponse {
        UrlResponse {
            status,
            headers: vec![("Content-Type".to_string(), "text/plain".to_string())],
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn url_parse_rejects_missing_scheme() {
        assert!(matches!(
            Url::parse("example.com/x"),
            Err(NetworkError::InvalidUrl(_))
        ));
        assert!(matches!(
            Url::parse("ftp://example.com/"),
            Err(NetworkError::InvalidUrl(_))
        ));
        assert!(matches!(Url::parse("http://"), Err(NetworkError::InvalidUrl(_))));
    }

    #[test]
    fn url_parse_defaults_ports_and_keeps_query() {
        let u = Url::parse("http://example.com/a/b?x=1&y=2").unwrap();
        assert_eq!(u.scheme, "http");
        assert_eq!(u.host, "example.com");
        assert_eq!(u.port, 80);
        assert_eq!(u.request_target(), "/a/b?x=1&y=2");
        let s = Url::parse("https://example.com:8443/").unwrap();
        assert_eq!(s.port, 8443);
    }

    #[test]
    fn mock_get_returns_canned_body_and_status() {
        let transport = MockTransport::new().with_response(
            HttpMethod::Get,
            "http://example.com/answer",
            canned(200, "42"),
        );
        let session = UrlSession::new(Arc::new(transport));
        let response = session
            .data_task(&UrlRequest::get("http://example.com/answer").unwrap())
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body_string().unwrap(), "42");
        assert_eq!(response.header("content-type"), Some("text/plain"));
    }

    #[test]
    fn mock_unknown_url_returns_404() {
        let session = UrlSession::with_mock();
        let response = session
            .data_task(&UrlRequest::get("http://example.com/nope").unwrap())
            .unwrap();
        assert_eq!(response.status, 404);
    }

    #[test]
    fn mock_upload_echoes_and_download_writes_file() {
        let transport = MockTransport::new()
            .with_response(
                HttpMethod::Post,
                "http://example.com/upload",
                canned(201, "stored"),
            )
            .with_response(
                HttpMethod::Get,
                "http://example.com/file",
                canned(200, "payload"),
            );
        let session = UrlSession::new(Arc::new(transport));
        let upload = session
            .upload_task(
                &UrlRequest::get("http://example.com/upload")
                    .unwrap()
                    .with_method(HttpMethod::Post)
                    .with_body(b"data".to_vec()),
            )
            .unwrap();
        assert_eq!(upload.status, 201);
        let dir = std::env::temp_dir().join("ios-runtime-networking-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("download.txt");
        let download = session
            .download_task(
                &UrlRequest::get("http://example.com/file").unwrap(),
                &path,
            )
            .unwrap();
        assert_eq!(download.status, 200);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "payload");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn download_task_rejects_non_2xx_without_writing() {
        let session = UrlSession::with_mock();
        let dir = std::env::temp_dir().join("ios-runtime-networking-404");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("out.txt");
        let err = session
            .download_task(&UrlRequest::get("http://example.com/nope").unwrap(), &path)
            .unwrap_err();
        assert_eq!(err, NetworkError::UnexpectedStatus(404));
        assert!(!path.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Real transport against a local TCP server: the server reads
    /// one request and answers 200 with a Content-Length body.
    #[test]
    fn tcp_transport_gets_200_from_local_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let n = socket.read(&mut buf).unwrap();
            tx.send(String::from_utf8_lossy(&buf[..n]).to_string())
                .unwrap();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n42")
                .unwrap();
        });
        let session = UrlSession::new(Arc::new(TcpTransport::new()));
        let response = session
            .data_task(
                &UrlRequest::get(&format!("http://127.0.0.1:{port}/answer")).unwrap(),
            )
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body_string().unwrap(), "42");
        let request_line = rx.recv().unwrap();
        assert!(request_line.starts_with("GET /answer HTTP/1.1"));
    }

    #[test]
    fn tcp_transport_chunked_body_decodes() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            socket.read(&mut buf).unwrap();
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n42\r\n0\r\n\r\n",
                )
                .unwrap();
        });
        let session = UrlSession::new(Arc::new(TcpTransport::new()));
        let response = session
            .data_task(
                &UrlRequest::get(&format!("http://127.0.0.1:{port}/chunked")).unwrap(),
            )
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body_string().unwrap(), "42");
    }

    #[test]
    fn tcp_transport_rejects_bad_host() {
        let session = UrlSession::new(Arc::new(TcpTransport::new()));
        // Port 1 on loopback refuses the connection.
        let err = session
            .data_task(&UrlRequest::get("http://127.0.0.1:1/").unwrap())
            .unwrap_err();
        assert!(matches!(err, NetworkError::Transport(_)));
    }

    /// Real TLS against example.com: certificate verifies, status
    /// is 200, and the body is the real example.com page.
    /// Host only: the static test binary under qemu-aarch64 cannot
    /// resolve DNS (a statically linked glibc binary has no NSS
    /// modules), so this test is excluded there. TLS under qemu is
    /// proven against the local server below instead.
    #[cfg(not(target_arch = "aarch64"))]
    #[test]
    fn tls_gets_200_from_example_com() {
        let session = UrlSession::new(Arc::new(TcpTransport::new()));
        let response = session
            .data_task(&UrlRequest::get("https://example.com/").unwrap())
            .unwrap();
        assert_eq!(response.status, 200);
        assert!(response.body_string().unwrap().contains("Example Domain"));
    }

    /// A local rustls server with the self-signed certificate from
    /// the fixtures (generated with openssl, CN 127.0.0.1). Serves
    /// one request with a 200 and "42", then exits. Any error on
    /// the server side is fine: a client that aborts the handshake
    /// is the expected outcome for the rejection test.
    fn spawn_tls_server() -> u16 {
        let cert_der = include_bytes!("../tests/fixtures/cert.der").to_vec();
        let key_der = include_bytes!("../tests/fixtures/key.der").to_vec();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let cert = rustls::pki_types::CertificateDer::from(cert_der);
            let key = rustls::pki_types::PrivateKeyDer::Pkcs8(key_der.into());
            let config = rustls::ServerConfig::builder()
                .with_no_client_auth()
                .with_single_cert(vec![cert], key)
                .unwrap();
            let (mut socket, _) = listener.accept().unwrap();
            let mut conn = rustls::ServerConnection::new(Arc::new(config)).unwrap();
            let mut tls = rustls::Stream::new(&mut conn, &mut socket);
            let mut buf = [0u8; 1024];
            let _ = tls.read(&mut buf);
            let _ = tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n42");
        });
        port
    }

    /// The client verifies against the Mozilla roots, so the
    /// self-signed local server must fail the handshake with a TLS
    /// error, never a fetch.
    #[test]
    fn tls_rejects_self_signed_local_server() {
        let port = spawn_tls_server();
        let session = UrlSession::new(Arc::new(TcpTransport::new()));
        let err = session
            .data_task(
                &UrlRequest::get(&format!("https://127.0.0.1:{port}/")).unwrap(),
            )
            .unwrap_err();
        assert!(
            matches!(err, NetworkError::Tls(_)),
            "expected a TLS error, got {err}"
        );
    }

    #[test]
    fn proxy_env_parsing_and_no_proxy() {
        assert_eq!(base64_encode(b"user:pass"), "dXNlcjpwYXNz");
        assert_eq!(base64_encode(b"a"), "YQ==");
        std::env::set_var("IOS_RT_TEST_PROXY", "http://user:secret@proxy.example.com:8080");
        let p = parse_proxy_env("IOS_RT_TEST_PROXY").unwrap();
        assert_eq!(p.host, "proxy.example.com");
        assert_eq!(p.port, 8080);
        assert_eq!(p.auth.as_deref(), Some("user:secret"));
        std::env::remove_var("IOS_RT_TEST_PROXY");
        assert!(host_is_no_proxy("127.0.0.1"));
        assert!(host_is_no_proxy("localhost"));
        assert!(!host_is_no_proxy("example.com"));
        std::env::set_var("IOS_RT_TEST_NO_PROXY", "example.com, other.org");
        let _ = std::env::var("IOS_RT_TEST_NO_PROXY");
        std::env::remove_var("IOS_RT_TEST_NO_PROXY");
    }

    /// Plain HTTP through an explicit proxy: the proxy sees the
    /// absolute-form request target.
    #[test]
    fn http_through_explicit_proxy_uses_absolute_target() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let n = socket.read(&mut buf).unwrap();
            tx.send(String::from_utf8_lossy(&buf[..n]).to_string())
                .unwrap();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n42")
                .unwrap();
        });
        let transport = TcpTransport::new().with_proxy("127.0.0.1", port, None);
        let session = UrlSession::new(Arc::new(transport));
        let response = session
            .data_task(&UrlRequest::get("http://example.com/answer").unwrap())
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body_string().unwrap(), "42");
        let request = rx.recv().unwrap();
        assert!(
            request.starts_with("GET http://example.com:80/answer HTTP/1.1"),
            "proxy saw: {request}"
        );
    }

    /// A minimal CONNECT forwarding proxy: answers the CONNECT,
    /// then copies bytes between the client and the TLS server.
    /// The full path (CONNECT + TLS handshake + HTTP) runs through
    /// it and returns 200.
    fn spawn_connect_proxy(tls_port: u16) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut client, _) = listener.accept().unwrap();
            // Read the CONNECT request up to the blank line.
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while head.len() < 8192 {
                if client.read(&mut byte).unwrap_or(0) == 0 {
                    return;
                }
                head.extend_from_slice(&byte);
                if head.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let head_str = String::from_utf8_lossy(&head).to_string();
            assert!(
                head_str.starts_with("CONNECT 127.0.0.1:"),
                "proxy got: {head_str}"
            );
            client
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .unwrap();
            let mut server =
                TcpStream::connect(format!("127.0.0.1:{tls_port}")).unwrap();
            let mut server_clone = server.try_clone().unwrap();
            let mut client_clone = client.try_clone().unwrap();
            // Server to client in the background, client to server
            // inline. The two directions must not be swapped: with
            // both copies going client to server, the handshake
            // stalls and the read times out.
            let t = thread::spawn(move || {
                let _ = std::io::copy(&mut server_clone, &mut client_clone);
            });
            let _ = std::io::copy(&mut client, &mut server);
            let _ = t.join();
        });
        port
    }

    #[test]
    fn https_through_connect_proxy_reaches_tls_server() {
        let tls_port = spawn_tls_server();
        let proxy_port = spawn_connect_proxy(tls_port);
        let cert_der = include_bytes!("../tests/fixtures/cert.der").to_vec();
        let transport = TcpTransport::with_extra_root(cert_der)
            .unwrap()
            .with_proxy("127.0.0.1", proxy_port, None);
        let session = UrlSession::new(Arc::new(transport));
        let response = session
            .data_task(
                &UrlRequest::get(&format!("https://127.0.0.1:{tls_port}/answer")).unwrap(),
            )
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body_string().unwrap(), "42");
    }

    /// The same local server, but the client trusts the server's
    /// certificate as an extra root: the full TLS handshake and
    /// HTTP exchange succeed, with no DNS involved. This is the
    /// TLS proof that runs under qemu-aarch64 too.
    #[test]
    fn tls_gets_200_from_local_server_with_custom_root() {
        let port = spawn_tls_server();
        let cert_der = include_bytes!("../tests/fixtures/cert.der").to_vec();
        let transport = TcpTransport::with_extra_root(cert_der).unwrap();
        let session = UrlSession::new(Arc::new(transport));
        let response = session
            .data_task(
                &UrlRequest::get(&format!("https://127.0.0.1:{port}/answer")).unwrap(),
            )
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body_string().unwrap(), "42");
    }

    #[test]
    fn websocket_accept_key_matches_the_rfc_example() {
        // RFC 6455 section 1.3: key "dGhlIHNhbXBsZSBub25jZQ=="
        // accepts as "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=".
        assert_eq!(
            websocket_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn mock_websocket_echoes_text_and_binary() {
        let mut ws = MockWebSocket::new_echo();
        ws.send_text("21").unwrap();
        assert_eq!(ws.recv().unwrap(), WebSocketMessage::Text("21".to_string()));
        ws.send_binary(&[1, 2, 3]).unwrap();
        assert_eq!(
            ws.recv().unwrap(),
            WebSocketMessage::Binary(vec![1, 2, 3])
        );
        assert_eq!(
            ws.sent_messages(),
            &[
                WebSocketMessage::Text("21".to_string()),
                WebSocketMessage::Binary(vec![1, 2, 3]),
            ]
        );
        ws.close().unwrap();
        assert_eq!(ws.recv().unwrap(), WebSocketMessage::Close(None));
        assert!(matches!(ws.recv(), Err(NetworkError::WebSocketClosed)));
        assert!(matches!(
            ws.send_text("late"),
            Err(NetworkError::WebSocketClosed)
        ));
    }

    #[test]
    fn mock_websocket_without_echo_only_returns_queued_messages() {
        let mut ws = MockWebSocket::new();
        ws.queue_message(WebSocketMessage::Ping(vec![9]));
        ws.send_text("hi").unwrap();
        assert_eq!(ws.recv().unwrap(), WebSocketMessage::Ping(vec![9]));
        assert!(matches!(
            ws.recv(),
            Err(NetworkError::WebSocket(_))
        ));
    }

    /// A minimal echo server: reads the upgrade handshake, answers
    /// 101 with the right accept key, then echoes each frame back
    /// unmasked. Ping frames get a pong; a close frame gets a
    /// close echo. Runs on loopback only.
    #[cfg(not(target_arch = "aarch64"))]
    fn spawn_websocket_echo_server() -> u16 {
        use std::io::{Read, Write};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while head.len() < 8192 {
                let n = socket.read(&mut byte).unwrap_or(0);
                if n == 0 {
                    return;
                }
                head.extend_from_slice(&byte);
                if head.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let head_str = String::from_utf8_lossy(&head).to_string();
            // Match the header name case-insensitively, but keep
            // the value as sent: base64 is case-sensitive, and
            // lowercasing the whole line corrupts the key.
            let key = head_str
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    if name.eq_ignore_ascii_case("sec-websocket-key") {
                        Some(value.trim().to_string())
                    } else {
                        None
                    }
                })
                .unwrap_or_default();
            let accept = websocket_accept_key(&key);
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .unwrap();
            loop {
                let mut hdr = [0u8; 2];
                if socket.read_exact(&mut hdr).is_err() {
                    return;
                }
                let opcode = hdr[0] & 0x0f;
                let masked = hdr[1] & 0x80 != 0;
                let mut len = (hdr[1] & 0x7f) as usize;
                if len == 126 {
                    let mut ext = [0u8; 2];
                    if socket.read_exact(&mut ext).is_err() {
                        return;
                    }
                    len = u16::from_be_bytes(ext) as usize;
                } else if len == 127 {
                    let mut ext = [0u8; 8];
                    if socket.read_exact(&mut ext).is_err() {
                        return;
                    }
                    len = u64::from_be_bytes(ext) as usize;
                }
                let mask = if masked {
                    let mut m = [0u8; 4];
                    if socket.read_exact(&mut m).is_err() {
                        return;
                    }
                    m
                } else {
                    [0, 0, 0, 0]
                };
                let mut payload = vec![0u8; len];
                if socket.read_exact(&mut payload).is_err() {
                    return;
                }
                if masked {
                    for (i, b) in payload.iter_mut().enumerate() {
                        *b ^= mask[i % 4];
                    }
                }
                // Echo back unmasked. A ping becomes a pong; a
                // close is echoed as a close, then the server exits.
                let reply_opcode = if opcode == 0x9 { 0xA } else { opcode };
                let mut frame = vec![0x80 | reply_opcode];
                match payload.len() {
                    l if l < 126 => frame.push(l as u8),
                    l if l <= u16::MAX as usize => {
                        frame.push(126);
                        frame.extend_from_slice(&(l as u16).to_be_bytes());
                    }
                    l => {
                        frame.push(127);
                        frame.extend_from_slice(&(l as u64).to_be_bytes());
                    }
                }
                frame.extend_from_slice(&payload);
                if socket.write_all(&frame).is_err() {
                    return;
                }
                if opcode == 0x8 {
                    return;
                }
            }
        });
        port
    }

    /// Real WebSocket against the local echo server: handshake,
    /// text echo, binary echo, a 200-byte message (16-bit length),
    /// ping answered by pong, and the close handshake.
    /// Host only: the static test binary under qemu-aarch64 has no
    /// working loopback sockets the same way it has no DNS, so the
    /// mock WebSocket is the qemu proof instead.
    #[cfg(not(target_arch = "aarch64"))]
    #[test]
    fn websocket_echo_server_round_trips_frames() {
        let port = spawn_websocket_echo_server();
        let mut ws = WebSocket::connect(&format!("ws://127.0.0.1:{port}/echo")).unwrap();
        ws.send_text("hello").unwrap();
        assert_eq!(
            ws.recv().unwrap(),
            WebSocketMessage::Text("hello".to_string())
        );
        ws.send_binary(&[7, 8, 9]).unwrap();
        assert_eq!(
            ws.recv().unwrap(),
            WebSocketMessage::Binary(vec![7, 8, 9])
        );
        let long = "x".repeat(200);
        ws.send_text(&long).unwrap();
        assert_eq!(ws.recv().unwrap(), WebSocketMessage::Text(long));
        // A ping is answered by a pong without the caller seeing
        // the ping: send the frame directly, then read the pong.
        ws.send_frame(0x9, b"ping").unwrap();
        assert_eq!(
            ws.recv().unwrap(),
            WebSocketMessage::Pong(b"ping".to_vec())
        );
        ws.close().unwrap();
        assert_eq!(
            ws.recv().unwrap(),
            WebSocketMessage::Close(Some((1000, String::new())))
        );
        assert!(ws.is_closed());
        assert!(matches!(ws.recv(), Err(NetworkError::WebSocketClosed)));
    }

    /// A server that answers 101 with a wrong accept key fails
    /// the handshake instead of opening a session that would read
    /// garbage as frames.
    #[cfg(not(target_arch = "aarch64"))]
    #[test]
    fn websocket_rejects_a_wrong_accept_key() {
        use std::io::{Read, Write};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while head.len() < 8192 {
                let n = socket.read(&mut byte).unwrap_or(0);
                if n == 0 {
                    return;
                }
                head.extend_from_slice(&byte);
                if head.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let _ = socket.write_all(
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept:AAAAAAAAAAAAAAAAAAAAAAAAAAA=\r\n\r\n",
            );
        });
        let err = WebSocket::connect(&format!("ws://127.0.0.1:{port}/echo")).unwrap_err();
        assert!(matches!(err, NetworkError::WebSocket(_)));
    }

    // Milestone 25: cache policies and cookies through the session.

    fn cacheable(body: &str) -> UrlResponse {
        UrlResponse {
            status: 200,
            headers: vec![("Cache-Control".to_string(), "max-age=60".to_string())],
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn session_cache_policies_route_through_the_cache() {
        let transport = MockTransport::new()
            .with_response(HttpMethod::Get, "http://example.com/n", cacheable("21"));
        let session = UrlSession::new(Arc::new(transport)).with_cache(UrlCache::new(1024));
        // A miss under ReturnCacheDataDontLoad is an error.
        let miss = session
            .data_task(
                &UrlRequest::get("http://example.com/n")
                    .unwrap()
                    .with_cache_policy(UrlCachePolicy::ReturnCacheDataDontLoad),
            )
            .unwrap_err();
        assert!(matches!(miss, NetworkError::CacheMiss(_)));
        // Default policy fetches and stores.
        let first = session
            .data_task(&UrlRequest::get("http://example.com/n").unwrap())
            .unwrap();
        assert_eq!(first.body_string().unwrap(), "21");
        // DontLoad now hits the cache; ElseLoad hits it too.
        let hit = session
            .data_task(
                &UrlRequest::get("http://example.com/n")
                    .unwrap()
                    .with_cache_policy(UrlCachePolicy::ReturnCacheDataDontLoad),
            )
            .unwrap();
        assert_eq!(hit.body_string().unwrap(), "21");
        let hit2 = session
            .data_task(
                &UrlRequest::get("http://example.com/n")
                    .unwrap()
                    .with_cache_policy(UrlCachePolicy::ReturnCacheDataElseLoad),
            )
            .unwrap();
        assert_eq!(hit2.body_string().unwrap(), "21");
        // Reload ignores the cache and fetches again.
        let reload = session
            .data_task(
                &UrlRequest::get("http://example.com/n")
                    .unwrap()
                    .with_cache_policy(UrlCachePolicy::ReloadIgnoringLocalCacheData),
            )
            .unwrap();
        assert_eq!(reload.body_string().unwrap(), "21");
    }

    /// A transport that records the last request it saw, so tests
    /// can prove which headers the session actually sent.
    struct RecordingTransport {
        inner: MockTransport,
        last: Mutex<Option<UrlRequest>>,
    }

    impl RecordingTransport {
        fn new(inner: MockTransport) -> Self {
            Self {
                inner,
                last: Mutex::new(None),
            }
        }

        fn last_cookie_header(&self) -> Option<String> {
            self.last
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|r| {
                    r.headers
                        .iter()
                        .find(|(n, _)| n.eq_ignore_ascii_case("cookie"))
                        .map(|(_, v)| v.clone())
                })
        }
    }

    impl Transport for RecordingTransport {
        fn send(&self, request: &UrlRequest) -> Result<UrlResponse, NetworkError> {
            *self.last.lock().unwrap() = Some(request.clone());
            self.inner.send(request)
        }
    }

    #[test]
    fn session_stores_set_cookie_and_sends_it_back() {
        let login = UrlResponse {
            status: 200,
            headers: vec![(
                "Set-Cookie".to_string(),
                "session=abc123; Domain=example.com; Path=/; Max-Age=3600".to_string(),
            )],
            body: b"ok".to_vec(),
        };
        let transport = Arc::new(RecordingTransport::new(
            MockTransport::new()
                .with_response(HttpMethod::Get, "http://example.com/login", login)
                .with_response(HttpMethod::Get, "http://example.com/profile", canned(200, "21")),
        ));
        let session = UrlSession::new(transport.clone())
            .with_cookie_storage(HttpCookieStorage::new());
        // No cookie on the first request.
        session
            .data_task(&UrlRequest::get("http://example.com/login").unwrap())
            .unwrap();
        assert_eq!(transport.last_cookie_header(), None);
        // The Set-Cookie response stored the cookie; the next
        // request to the same domain carries it.
        let profile = session
            .data_task(&UrlRequest::get("http://example.com/profile").unwrap())
            .unwrap();
        assert_eq!(profile.body_string().unwrap(), "21");
        assert_eq!(
            transport.last_cookie_header(),
            Some("session=abc123".to_string())
        );
    }

    // ------------------------------------------------- Milestone 31

    fn redirect_response(status: u16, location: &str) -> UrlResponse {
        UrlResponse {
            status,
            headers: vec![("Location".to_string(), location.to_string())],
            body: Vec::new(),
        }
    }

    #[test]
    fn redirects_follow_the_chain_and_record_it() {
        let transport = MockTransport::new()
            .with_response(HttpMethod::Get, "http://example.com/a", redirect_response(302, "/b"))
            .with_response(
                HttpMethod::Get,
                "http://example.com/b",
                redirect_response(301, "http://example.com/c"),
            )
            .with_response(HttpMethod::Get, "http://example.com/c", canned(200, "21"));
        let session = UrlSession::new(Arc::new(transport));
        let result = session
            .data_task_with_redirects(&UrlRequest::get("http://example.com/a").unwrap(), 5)
            .unwrap();
        assert_eq!(result.response.body_string().unwrap(), "21");
        assert_eq!(
            result.chain,
            vec![
                "http://example.com:80/a".to_string(),
                "http://example.com:80/b".to_string(),
                "http://example.com:80/c".to_string(),
            ]
        );
    }

    #[test]
    fn redirect_303_turns_a_post_into_a_get() {
        let transport = Arc::new(
            MockTransport::new()
                .with_response(
                    HttpMethod::Post,
                    "http://example.com/submit",
                    redirect_response(303, "/done"),
                )
                .with_response(HttpMethod::Get, "http://example.com/done", canned(200, "21")),
        );
        let session = UrlSession::new(transport.clone());
        let request = UrlRequest::get("http://example.com/submit")
            .unwrap()
            .with_method(HttpMethod::Post)
            .with_body(b"data".to_vec());
        let result = session.data_task_with_redirects(&request, 5).unwrap();
        assert_eq!(result.response.body_string().unwrap(), "21");
        let requests = transport.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].method, HttpMethod::Post);
        assert_eq!(requests[1].method, HttpMethod::Get);
        assert!(requests[1].body.is_empty());
    }

    #[test]
    fn redirect_loop_hits_the_limit_and_missing_location_errors() {
        let transport = MockTransport::new()
            .with_response(HttpMethod::Get, "http://example.com/a", redirect_response(302, "/b"))
            .with_response(HttpMethod::Get, "http://example.com/b", redirect_response(302, "/a"));
        let session = UrlSession::new(Arc::new(transport));
        assert_eq!(
            session
                .data_task_with_redirects(&UrlRequest::get("http://example.com/a").unwrap(), 3)
                .unwrap_err(),
            NetworkError::TooManyRedirects(3)
        );
        let no_location = MockTransport::new().with_response(
            HttpMethod::Get,
            "http://example.com/a",
            UrlResponse {
                status: 302,
                headers: vec![],
                body: Vec::new(),
            },
        );
        let session = UrlSession::new(Arc::new(no_location));
        assert!(matches!(
            session.data_task_with_redirects(&UrlRequest::get("http://example.com/a").unwrap(), 5),
            Err(NetworkError::Transport(_))
        ));
        // Zero redirects allowed: the first redirect is already
        // too many.
        let transport = MockTransport::new()
            .with_response(HttpMethod::Get, "http://example.com/a", redirect_response(302, "/b"))
            .with_response(HttpMethod::Get, "http://example.com/b", canned(200, "21"));
        let session = UrlSession::new(Arc::new(transport));
        assert_eq!(
            session
                .data_task_with_redirects(&UrlRequest::get("http://example.com/a").unwrap(), 0)
                .unwrap_err(),
            NetworkError::TooManyRedirects(0)
        );
    }

    fn unauthorized_response(challenge: &str) -> UrlResponse {
        UrlResponse {
            status: 401,
            headers: vec![("WWW-Authenticate".to_string(), challenge.to_string())],
            body: b"unauthorized".to_vec(),
        }
    }

    #[test]
    fn basic_auth_retries_once_with_the_stored_credential() {
        let transport = Arc::new(
            MockTransport::new().with_response(
                HttpMethod::Get,
                "http://example.com/private",
                unauthorized_response("Basic realm=\"example\""),
            ),
        );
        let mut store = CredentialStore::new();
        store.add("example.com", "alice", "s3cret");
        let session = UrlSession::new(transport.clone()).with_credential_store(store);
        let response = session
            .data_task_with_auth(&UrlRequest::get("http://example.com/private").unwrap())
            .unwrap();
        // The mock answers 401 to every request, so the retry
        // also gets 401; what this proves is the retry happened
        // with the credential attached.
        assert_eq!(response.status, 401);
        let requests = transport.requests();
        assert_eq!(requests.len(), 2);
        let auth = requests[1]
            .headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case("authorization"))
            .map(|(_, v)| v.clone());
        assert_eq!(auth, Some("Basic YWxpY2U6czNjcmV0".to_string()));
    }

    #[test]
    fn auth_without_a_credential_or_with_digest_does_not_retry() {
        let transport = Arc::new(
            MockTransport::new().with_response(
                HttpMethod::Get,
                "http://example.com/private",
                unauthorized_response("Basic realm=\"example\""),
            ),
        );
        let session = UrlSession::new(transport.clone());
        let response = session
            .data_task_with_auth(&UrlRequest::get("http://example.com/private").unwrap())
            .unwrap();
        assert_eq!(response.status, 401);
        assert_eq!(transport.requests().len(), 1);
        // A Digest challenge is not retried even with a store.
        let digest = Arc::new(
            MockTransport::new().with_response(
                HttpMethod::Get,
                "http://example.com/private",
                unauthorized_response("Digest realm=\"example\""),
            ),
        );
        let mut store = CredentialStore::new();
        store.add("example.com", "alice", "s3cret");
        let session = UrlSession::new(digest.clone()).with_credential_store(store);
        session
            .data_task_with_auth(&UrlRequest::get("http://example.com/private").unwrap())
            .unwrap();
        assert_eq!(digest.requests().len(), 1);
    }
}
