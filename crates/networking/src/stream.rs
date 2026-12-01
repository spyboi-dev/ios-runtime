//! `URLSessionConfiguration` and `URLSessionStreamTask`.
//!
//! A configuration carries the timeouts, headers, cache policy, and
//! cellular flag a session applies to its tasks. A stream task is a
//! raw byte stream over a `StreamSession`: `MockStream` answers from
//! an in-memory buffer in tests, and `TcpStreamSession` is a real
//! TCP connection, the way `NWConnection` connects. There is no
//! HTTP framing here; the caller owns the bytes, the way a real
//! stream task does.

use crate::{NetworkError, UrlCachePolicy};
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

/// The default request timeout: 60 seconds, matching
/// `URLSessionConfiguration.default`.
pub const DEFAULT_REQUEST_TIMEOUT: f64 = 60.0;

/// The default resource timeout: 7 days, matching
/// `URLSessionConfiguration.default`.
pub const DEFAULT_RESOURCE_TIMEOUT: f64 = 7.0 * 24.0 * 3600.0;

/// `URLSessionConfiguration`: the settings a session applies to
/// the tasks it creates.
#[derive(Debug, Clone)]
pub struct UrlSessionConfiguration {
    /// Set only for background sessions.
    pub identifier: Option<String>,
    /// Seconds to wait for a response before timing out.
    pub timeout_interval_for_request: f64,
    /// Seconds to wait for the whole resource before timing out.
    pub timeout_interval_for_resource: f64,
    /// Headers added to every request the session sends.
    pub http_additional_headers: HashMap<String, String>,
    /// Whether HTTP pipelining is on.
    pub http_should_use_pipelining: bool,
    /// Whether the session may use cellular data.
    pub allows_cellular_access: bool,
    /// Whether the session waits for connectivity instead of
    /// failing when offline.
    pub waits_for_connectivity: bool,
    /// The cache policy tasks use when no request says otherwise.
    pub cache_policy: UrlCachePolicy,
    /// Maximum simultaneous connections per host.
    pub http_maximum_connections_per_host: usize,
    /// True for ephemeral sessions, which keep no cookies, cache,
    /// or credentials on disk.
    pub ephemeral: bool,
}

impl Default for UrlSessionConfiguration {
    fn default() -> Self {
        Self {
            identifier: None,
            timeout_interval_for_request: DEFAULT_REQUEST_TIMEOUT,
            timeout_interval_for_resource: DEFAULT_RESOURCE_TIMEOUT,
            http_additional_headers: HashMap::new(),
            http_should_use_pipelining: false,
            allows_cellular_access: true,
            waits_for_connectivity: false,
            cache_policy: UrlCachePolicy::UseProtocolCachePolicy,
            http_maximum_connections_per_host: 6,
            ephemeral: false,
        }
    }
}

impl UrlSessionConfiguration {
    /// `URLSessionConfiguration.default`.
    pub fn default_config() -> Self {
        Self::default()
    }

    /// `URLSessionConfiguration.ephemeral`: nothing is written to
    /// disk, and the cache policy ignores the local cache.
    pub fn ephemeral() -> Self {
        Self {
            ephemeral: true,
            cache_policy: UrlCachePolicy::ReloadIgnoringLocalCacheData,
            ..Self::default()
        }
    }

    /// `URLSessionConfiguration.background(withIdentifier:)`.
    pub fn background(identifier: &str) -> Self {
        Self {
            identifier: Some(identifier.to_string()),
            ..Self::default()
        }
    }

    /// True for background sessions.
    pub fn is_background(&self) -> bool {
        self.identifier.is_some()
    }

    /// Add or replace one header sent with every request.
    pub fn set_header(&mut self, name: &str, value: &str) {
        self.http_additional_headers
            .insert(name.to_string(), value.to_string());
    }

    /// The header value for `name`, if one is set.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.http_additional_headers.get(name).map(|s| s.as_str())
    }

    /// The request timeout as a `Duration`.
    pub fn request_timeout(&self) -> Duration {
        Duration::from_secs_f64(self.timeout_interval_for_request.max(0.0))
    }
}

/// One side of a stream task: raw bytes in, raw bytes out.
pub trait StreamSession: Send {
    /// Read up to `max` bytes. An empty vec means the peer closed
    /// the stream.
    fn read_up_to(&mut self, max: usize) -> Result<Vec<u8>, NetworkError>;
    /// Write every byte.
    fn write_all(&mut self, data: &[u8]) -> Result<(), NetworkError>;
    /// Close the write side; further writes fail.
    fn close_write(&mut self) -> Result<(), NetworkError>;
}

/// An in-memory stream session: `feed` supplies bytes to read,
/// `written_bytes` returns what the task wrote.
pub struct MockStream {
    readable: VecDeque<u8>,
    written: Vec<u8>,
    write_closed: bool,
}

impl MockStream {
    pub fn new() -> Self {
        Self {
            readable: VecDeque::new(),
            written: Vec::new(),
            write_closed: false,
        }
    }

    /// Queue bytes for the task to read.
    pub fn feed(&mut self, data: &[u8]) {
        self.readable.extend(data.iter().copied());
    }

    /// Bytes the task has written so far.
    pub fn written_bytes(&self) -> &[u8] {
        &self.written
    }

    /// Bytes still queued to read.
    pub fn readable_len(&self) -> usize {
        self.readable.len()
    }

    /// True once `close_write` ran.
    pub fn is_write_closed(&self) -> bool {
        self.write_closed
    }
}

impl Default for MockStream {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamSession for MockStream {
    fn read_up_to(&mut self, max: usize) -> Result<Vec<u8>, NetworkError> {
        let take = max.min(self.readable.len());
        Ok(self.readable.drain(..take).collect())
    }

    fn write_all(&mut self, data: &[u8]) -> Result<(), NetworkError> {
        if self.write_closed {
            return Err(NetworkError::Transport(
                "write to a closed stream".to_string(),
            ));
        }
        self.written.extend_from_slice(data);
        Ok(())
    }

    fn close_write(&mut self) -> Result<(), NetworkError> {
        self.write_closed = true;
        Ok(())
    }
}

/// A real TCP stream session, the way `NWConnection` connects.
pub struct TcpStreamSession {
    stream: TcpStream,
    write_closed: bool,
}

impl TcpStreamSession {
    /// Connect to `host:port`.
    pub fn connect(host: &str, port: u16) -> Result<Self, NetworkError> {
        let stream = TcpStream::connect((host, port))
            .map_err(|e| NetworkError::Transport(e.to_string()))?;
        Ok(Self {
            stream,
            write_closed: false,
        })
    }
}

impl StreamSession for TcpStreamSession {
    fn read_up_to(&mut self, max: usize) -> Result<Vec<u8>, NetworkError> {
        let mut buf = vec![0u8; max];
        let n = self
            .stream
            .read(&mut buf)
            .map_err(|e| NetworkError::Transport(e.to_string()))?;
        buf.truncate(n);
        Ok(buf)
    }

    fn write_all(&mut self, data: &[u8]) -> Result<(), NetworkError> {
        if self.write_closed {
            return Err(NetworkError::Transport(
                "write to a closed stream".to_string(),
            ));
        }
        self.stream
            .write_all(data)
            .map_err(|e| NetworkError::Transport(e.to_string()))
    }

    fn close_write(&mut self) -> Result<(), NetworkError> {
        self.write_closed = true;
        use std::net::Shutdown;
        self.stream
            .shutdown(Shutdown::Write)
            .map_err(|e| NetworkError::Transport(e.to_string()))
    }
}

/// The state of a stream task, mirroring
/// `URLSessionTask.State`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamTaskState {
    Created,
    Running,
    Suspended,
    Cancelled,
    Completed,
}

/// `URLSessionStreamTask`: a raw byte stream with the usual task
/// state machine. Reads and writes work only while Running;
/// anything else is a typed `NetworkError::Transport`.
pub struct UrlSessionStreamTask {
    session: Box<dyn StreamSession>,
    state: StreamTaskState,
    configuration: UrlSessionConfiguration,
    read_count: u64,
    written_count: u64,
}

impl UrlSessionStreamTask {
    /// Wrap an already-connected session. The task starts Created;
    /// call `resume` before reading or writing.
    pub fn new(session: Box<dyn StreamSession>, configuration: UrlSessionConfiguration) -> Self {
        Self {
            session,
            state: StreamTaskState::Created,
            configuration,
            read_count: 0,
            written_count: 0,
        }
    }

    /// Connect a real TCP stream and wrap it in a task.
    pub fn connect(
        host: &str,
        port: u16,
        configuration: UrlSessionConfiguration,
    ) -> Result<Self, NetworkError> {
        let session = TcpStreamSession::connect(host, port)?;
        Ok(Self::new(Box::new(session), configuration))
    }

    pub fn state(&self) -> StreamTaskState {
        self.state
    }

    pub fn configuration(&self) -> &UrlSessionConfiguration {
        &self.configuration
    }

    /// Bytes read so far.
    pub fn read_count(&self) -> u64 {
        self.read_count
    }

    /// Bytes written so far.
    pub fn written_count(&self) -> u64 {
        self.written_count
    }

    /// Start or resume the task.
    pub fn resume(&mut self) {
        if self.state == StreamTaskState::Created
            || self.state == StreamTaskState::Suspended
        {
            self.state = StreamTaskState::Running;
        }
    }

    /// Pause the task; `resume` picks it back up.
    pub fn suspend(&mut self) {
        if self.state == StreamTaskState::Running {
            self.state = StreamTaskState::Suspended;
        }
    }

    /// Cancel the task. Terminal.
    pub fn cancel(&mut self) {
        self.state = StreamTaskState::Cancelled;
    }

    /// Mark the task complete. Terminal.
    pub fn complete(&mut self) {
        self.state = StreamTaskState::Completed;
    }

    fn require_running(&self) -> Result<(), NetworkError> {
        if self.state != StreamTaskState::Running {
            return Err(NetworkError::Transport(format!(
                "stream task is {:?}, not running",
                self.state
            )));
        }
        Ok(())
    }

    /// Read up to `max` bytes. An empty vec means the peer closed
    /// the stream.
    pub fn read_up_to(&mut self, max: usize) -> Result<Vec<u8>, NetworkError> {
        self.require_running()?;
        let bytes = self.session.read_up_to(max)?;
        self.read_count += bytes.len() as u64;
        Ok(bytes)
    }

    /// Read exactly `n` bytes, pulling repeatedly until the buffer
    /// is full or the stream ends.
    pub fn read_exact(&mut self, n: usize) -> Result<Vec<u8>, NetworkError> {
        let mut out = Vec::with_capacity(n);
        while out.len() < n {
            let chunk = self.read_up_to(n - out.len())?;
            if chunk.is_empty() {
                break;
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    /// Write every byte.
    pub fn write(&mut self, data: &[u8]) -> Result<(), NetworkError> {
        self.require_running()?;
        self.session.write_all(data)?;
        self.written_count += data.len() as u64;
        Ok(())
    }

    /// Close the write side; further writes fail.
    pub fn close_write(&mut self) -> Result<(), NetworkError> {
        self.require_running()?;
        self.session.close_write()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn default_configuration_matches_apple_defaults() {
        let config = UrlSessionConfiguration::default_config();
        assert_eq!(config.timeout_interval_for_request, 60.0);
        assert_eq!(config.timeout_interval_for_resource, 7.0 * 24.0 * 3600.0);
        assert!(config.allows_cellular_access);
        assert!(!config.waits_for_connectivity);
        assert!(!config.ephemeral);
        assert!(!config.is_background());
        assert_eq!(config.http_maximum_connections_per_host, 6);
        assert_eq!(config.request_timeout(), Duration::from_secs(60));
    }

    #[test]
    fn ephemeral_and_background_configurations() {
        let ephemeral = UrlSessionConfiguration::ephemeral();
        assert!(ephemeral.ephemeral);
        assert_eq!(
            ephemeral.cache_policy,
            UrlCachePolicy::ReloadIgnoringLocalCacheData
        );
        let background = UrlSessionConfiguration::background("com.spyboy.upload");
        assert!(background.is_background());
        assert_eq!(
            background.identifier.as_deref(),
            Some("com.spyboy.upload")
        );
        assert!(!background.ephemeral);
    }

    #[test]
    fn configuration_headers_round_trip() {
        let mut config = UrlSessionConfiguration::default_config();
        config.set_header("User-Agent", "SpyRuntime/1.0");
        config.set_header("Accept", "application/json");
        assert_eq!(config.header("User-Agent"), Some("SpyRuntime/1.0"));
        assert_eq!(config.header("Accept"), Some("application/json"));
        assert_eq!(config.header("Missing"), None);
    }

    #[test]
    fn mock_stream_round_trip_and_state_machine() {
        let mut stream = MockStream::new();
        stream.feed(b"hello world");
        let config = UrlSessionConfiguration::default_config();
        let mut task = UrlSessionStreamTask::new(Box::new(stream), config);
        assert_eq!(task.state(), StreamTaskState::Created);
        // Reads and writes need Running.
        assert!(task.read_up_to(5).is_err());
        assert!(task.write(b"x").is_err());
        task.resume();
        assert_eq!(task.state(), StreamTaskState::Running);
        let first = task.read_up_to(5).unwrap();
        assert_eq!(first, b"hello");
        let rest = task.read_exact(6).unwrap();
        assert_eq!(rest, b" world");
        assert_eq!(task.read_count(), 11);
        task.write(b"reply").unwrap();
        assert_eq!(task.written_count(), 5);
        task.suspend();
        assert_eq!(task.state(), StreamTaskState::Suspended);
        assert!(task.write(b"no").is_err());
        task.resume();
        task.close_write().unwrap();
        assert!(task.write(b"no").is_err());
        task.cancel();
        assert_eq!(task.state(), StreamTaskState::Cancelled);
        task.resume();
        assert_eq!(task.state(), StreamTaskState::Cancelled);
    }

    #[test]
    fn mock_stream_read_past_end_returns_what_is_left() {
        let mut stream = MockStream::new();
        stream.feed(b"abc");
        let mut task = UrlSessionStreamTask::new(
            Box::new(stream),
            UrlSessionConfiguration::default_config(),
        );
        task.resume();
        assert_eq!(task.read_exact(10).unwrap(), b"abc");
        assert_eq!(task.read_up_to(4).unwrap().len(), 0);
    }

    #[test]
    fn tcp_stream_task_talks_to_a_local_echo_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut buf = [0u8; 64];
            let n = socket.read(&mut buf).unwrap();
            socket.write_all(&buf[..n]).unwrap();
        });
        let mut task = UrlSessionStreamTask::connect(
            "127.0.0.1",
            port,
            UrlSessionConfiguration::default_config(),
        )
        .unwrap();
        task.resume();
        task.write(b"ping").unwrap();
        let echoed = task.read_exact(4).unwrap();
        assert_eq!(echoed, b"ping");
        assert_eq!(task.read_count(), 4);
        assert_eq!(task.written_count(), 4);
        task.complete();
        assert_eq!(task.state(), StreamTaskState::Completed);
        server.join().unwrap();
    }

    #[test]
    fn connect_to_a_closed_port_is_a_typed_error() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let result = UrlSessionStreamTask::connect(
            "127.0.0.1",
            port,
            UrlSessionConfiguration::default_config(),
        );
        assert!(matches!(result, Err(NetworkError::Transport(_))));
    }
}
