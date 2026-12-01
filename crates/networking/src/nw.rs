//! The Network framework: NWConnection, NWListener, NWParameters,
//! NWEndpoint.
//!
//! This is real TCP, not a mock: `NWConnection::connect` opens a
//! `std::net::TcpStream` to the endpoint, `send` and `receive`
//! move bytes over it, and `NWListener::bind` binds a real
//! `TcpListener` and `accept` hands back a connection wrapping
//! the accepted stream. The API stays synchronous and
//! caller-driven like the rest of the crate. TLS is not negotiated
//! here: a connection with TLS parameters is a typed error until
//! the TLS layer is wired to it, rather than a silent plain
//! connection pretending to be secure.
//!
//! QUIC is different: there is no QUIC stack on this machine, so
//! `NWConnection::connect_quic` runs over an in-process
//! `QuicHub`, a pair of byte queues per named stream, and
//! `perform_mock_tls_handshake` records what a handshake would
//! have negotiated without encrypting anything. Both are labelled
//! mock in their names and docs; neither pretends to be the real
//! protocol.

use crate::NetworkError;
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// An endpoint a connection can target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NWEndpoint {
    /// A host name or IP address plus a port.
    Host { host: String, port: u16 },
    /// A named service on this device.
    Service(String),
    /// A Bonjour service.
    Bonjour {
        name: String,
        service_type: String,
        domain: String,
    },
}

impl NWEndpoint {
    pub fn host(host: &str, port: u16) -> Self {
        Self::Host {
            host: host.to_string(),
            port,
        }
    }

    /// The `host:port` the endpoint resolves to, for host
    /// endpoints. Service and Bonjour endpoints have no address
    /// until they are resolved.
    pub fn socket_address(&self) -> Option<(String, u16)> {
        match self {
            Self::Host { host, port } => Some((host.clone(), *port)),
            _ => None,
        }
    }
}

/// The transport protocol for a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NWProtocol {
    Tcp,
    Udp,
    /// QUIC over the in-process `QuicHub`. There is no QUIC
    /// stack here, so this is a mock transport, not UDP packets.
    Quic,
}

/// Parameters for a connection or listener.
#[derive(Debug, Clone)]
pub struct NWParameters {
    pub protocol: NWProtocol,
    /// TLS is requested. Refused at connect time until the TLS
    /// layer is wired in; see `NWConnection::connect`.
    pub use_tls: bool,
    pub allow_fast_open: bool,
    pub multipath: bool,
    /// When set, the connection must use this interface.
    pub required_interface: Option<String>,
    /// Connect timeout. None means the OS default.
    pub connect_timeout: Option<Duration>,
}

impl Default for NWParameters {
    fn default() -> Self {
        Self {
            protocol: NWProtocol::Tcp,
            use_tls: false,
            allow_fast_open: false,
            multipath: false,
            required_interface: None,
            connect_timeout: None,
        }
    }
}

impl NWParameters {
    pub fn tcp() -> Self {
        Self::default()
    }

    pub fn udp() -> Self {
        Self {
            protocol: NWProtocol::Udp,
            ..Self::default()
        }
    }

    pub fn with_tls(mut self) -> Self {
        self.use_tls = true;
        self
    }

    pub fn with_quic(mut self) -> Self {
        self.protocol = NWProtocol::Quic;
        self
    }

    pub fn with_required_interface(mut self, interface: &str) -> Self {
        self.required_interface = Some(interface.to_string());
        self
    }

    pub fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = Some(timeout);
        self
    }
}

/// Connection state, matching `nw_connection_state_t`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NWConnectionState {
    Setup,
    Preparing,
    Ready,
    Failed(String),
    Cancelled,
}

/// A Network framework connection over real TCP.
#[derive(Debug)]
pub struct NWConnection {
    endpoint: NWEndpoint,
    parameters: NWParameters,
    stream: Option<TcpStream>,
    quic: Option<QuicConnection>,
    tls_handshake: Option<TlsHandshake>,
    state: NWConnectionState,
    bytes_sent: u64,
    bytes_received: u64,
}

impl NWConnection {
    /// Create a connection in the Setup state. Nothing connects
    /// until `connect` is called.
    pub fn new(endpoint: NWEndpoint, parameters: NWParameters) -> Self {
        Self {
            endpoint,
            parameters,
            stream: None,
            quic: None,
            tls_handshake: None,
            state: NWConnectionState::Setup,
            bytes_sent: 0,
            bytes_received: 0,
        }
    }

    /// Open the TCP connection. Service and Bonjour endpoints
    /// cannot connect without resolution and are a typed error, as
    /// is a TLS request: the TLS layer is not wired to this path
    /// yet, and a plain connection must never pretend to be TLS.
    pub fn connect(&mut self) -> Result<(), NetworkError> {
        self.state = NWConnectionState::Preparing;
        if self.parameters.use_tls {
            self.state = NWConnectionState::Failed("TLS not wired to NWConnection".to_string());
            return Err(NetworkError::Transport(
                "NWConnection with TLS parameters is not supported yet".to_string(),
            ));
        }
        if self.parameters.protocol != NWProtocol::Tcp {
            self.state = NWConnectionState::Failed("UDP not supported".to_string());
            return Err(NetworkError::Transport(
                "NWConnection only supports TCP".to_string(),
            ));
        }
        let (host, port) = match self.endpoint.socket_address() {
            Some(addr) => addr,
            None => {
                self.state =
                    NWConnectionState::Failed("endpoint has no address".to_string());
                return Err(NetworkError::Transport(
                    "NWEndpoint must resolve to a host:port before connecting".to_string(),
                ));
            }
        };
        let stream = match self.parameters.connect_timeout {
            Some(timeout) => {
                let addrs: Vec<_> = (host.as_str(), port)
                    .to_socket_addrs()
                    .map_err(|e| NetworkError::Transport(e.to_string()))?
                    .collect();
                let mut last_err = None;
                let mut connected = None;
                for addr in addrs {
                    match TcpStream::connect_timeout(&addr, timeout) {
                        Ok(stream) => {
                            connected = Some(stream);
                            break;
                        }
                        Err(e) => last_err = Some(e),
                    }
                }
                match connected {
                    Some(stream) => stream,
                    None => {
                        let message = last_err
                            .map(|e| e.to_string())
                            .unwrap_or_else(|| "connection refused".to_string());
                        self.state = NWConnectionState::Failed(message.clone());
                        return Err(NetworkError::Transport(message));
                    }
                }
            }
            None => match TcpStream::connect((host.as_str(), port)) {
                Ok(stream) => stream,
                Err(e) => {
                    self.state = NWConnectionState::Failed(e.to_string());
                    return Err(NetworkError::Transport(e.to_string()));
                }
            },
        };
        self.stream = Some(stream);
        self.state = NWConnectionState::Ready;
        Ok(())
    }

    /// Connect over the in-process QUIC hub. The parameters
    /// must select QUIC, and the endpoint must name a stream: a
    /// host endpoint uses `host:port`, a service endpoint uses
    /// its name. No UDP packets are sent; the hub moves the bytes
    /// between the two ends of the named stream.
    pub fn connect_quic(&mut self, hub: &QuicHub) -> Result<(), NetworkError> {
        self.state = NWConnectionState::Preparing;
        if self.parameters.protocol != NWProtocol::Quic {
            self.state =
                NWConnectionState::Failed("not a QUIC connection".to_string());
            return Err(NetworkError::Transport(
                "NWConnection::connect_quic needs NWParameters::with_quic()".to_string(),
            ));
        }
        let name = match &self.endpoint {
            NWEndpoint::Host { host, port } => format!("{host}:{port}"),
            NWEndpoint::Service(name) => name.clone(),
            NWEndpoint::Bonjour { .. } => {
                self.state =
                    NWConnectionState::Failed("endpoint has no address".to_string());
                return Err(NetworkError::Transport(
                    "NWEndpoint must resolve to a host:port before connecting".to_string(),
                ));
            }
        };
        let connection = hub.connect(&name)?;
        self.quic = Some(connection);
        self.state = NWConnectionState::Ready;
        Ok(())
    }

    /// Whether this connection runs over the QUIC hub.
    pub fn is_quic(&self) -> bool {
        self.quic.is_some()
    }

    /// Record a mock TLS handshake on a connected connection.
    /// Nothing is encrypted and no certificate is checked: this
    /// records what a handshake would have negotiated (peer,
    /// ALPN, cipher) so callers can test the handshake plumbing
    /// without a network peer. The real TLS layer is the
    /// networking crate's rustls client, not this path. Calling
    /// it twice replaces the record.
    pub fn perform_mock_tls_handshake(
        &mut self,
        alpn: Option<&str>,
    ) -> Result<TlsHandshake, NetworkError> {
        if self.state != NWConnectionState::Ready {
            return Err(NetworkError::Transport(
                "mock TLS handshake needs a connected NWConnection".to_string(),
            ));
        }
        let peer = match &self.endpoint {
            NWEndpoint::Host { host, port } => format!("{host}:{port}"),
            NWEndpoint::Service(name) => name.clone(),
            NWEndpoint::Bonjour { name, .. } => name.clone(),
        };
        let handshake = TlsHandshake {
            peer,
            alpn: alpn.map(|s| s.to_string()),
            cipher: "TLS_AES_128_GCM_SHA256".to_string(),
            mock: true,
        };
        self.tls_handshake = Some(handshake.clone());
        Ok(handshake)
    }

    /// The mock TLS handshake recorded on this connection, if any.
    pub fn tls_handshake(&self) -> Option<&TlsHandshake> {
        self.tls_handshake.as_ref()
    }

    /// Send bytes. Returns how many were written.
    pub fn send(&mut self, data: &[u8]) -> Result<usize, NetworkError> {
        if self.quic.is_some() {
            let n = self.quic.as_mut().unwrap().send(data)?;
            self.bytes_sent += n as u64;
            return Ok(n);
        }
        let Some(stream) = self.stream.as_mut() else {
            return Err(NetworkError::Transport(
                "NWConnection is not connected".to_string(),
            ));
        };
        let n = stream
            .write(data)
            .map_err(|e| NetworkError::Transport(e.to_string()))?;
        self.bytes_sent += n as u64;
        Ok(n)
    }

    /// Receive up to `buf.len()` bytes. Returns how many were read.
    pub fn receive(&mut self, buf: &mut [u8]) -> Result<usize, NetworkError> {
        if self.quic.is_some() {
            let n = self.quic.as_mut().unwrap().receive(buf)?;
            self.bytes_received += n as u64;
            return Ok(n);
        }
        let Some(stream) = self.stream.as_mut() else {
            return Err(NetworkError::Transport(
                "NWConnection is not connected".to_string(),
            ));
        };
        let n = stream
            .read(buf)
            .map_err(|e| NetworkError::Transport(e.to_string()))?;
        self.bytes_received += n as u64;
        Ok(n)
    }

    /// Receive exactly `n` bytes, blocking until they arrive or
    /// the peer closes the connection.
    pub fn receive_exact(&mut self, n: usize) -> Result<Vec<u8>, NetworkError> {
        let mut buf = vec![0u8; n];
        let mut filled = 0;
        while filled < n {
            let read = self.receive(&mut buf[filled..])?;
            if read == 0 {
                return Err(NetworkError::Transport(
                    "connection closed before enough bytes arrived".to_string(),
                ));
            }
            filled += read;
        }
        Ok(buf)
    }

    /// Cancel the connection: close the stream and move to the
    /// Cancelled state.
    pub fn cancel(&mut self) {
        self.stream = None;
        if let Some(quic) = self.quic.as_mut() {
            quic.close();
        }
        self.state = NWConnectionState::Cancelled;
    }

    pub fn state(&self) -> &NWConnectionState {
        &self.state
    }

    pub fn is_ready(&self) -> bool {
        self.state == NWConnectionState::Ready
    }

    pub fn endpoint(&self) -> &NWEndpoint {
        &self.endpoint
    }

    pub fn bytes_sent(&self) -> u64 {
        self.bytes_sent
    }

    pub fn bytes_received(&self) -> u64 {
        self.bytes_received
    }
}

/// A Network framework listener: a real bound socket that hands
/// back connections.
#[derive(Debug)]
pub struct NWListener {
    listener: Option<TcpListener>,
    parameters: NWParameters,
    state: NWConnectionState,
    connections_accepted: u64,
    tls_handshake_count: u64,
}

impl NWListener {
    pub fn new(parameters: NWParameters) -> Self {
        Self {
            listener: None,
            parameters,
            state: NWConnectionState::Setup,
            connections_accepted: 0,
            tls_handshake_count: 0,
        }
    }

    /// Bind to 127.0.0.1 on `port` (0 picks an ephemeral port).
    /// Returns the port actually bound.
    pub fn bind(&mut self, port: u16) -> Result<u16, NetworkError> {
        if self.parameters.protocol != NWProtocol::Tcp {
            return Err(NetworkError::Transport(
                "NWListener only supports TCP".to_string(),
            ));
        }
        let listener = TcpListener::bind(("127.0.0.1", port))
            .map_err(|e| NetworkError::Transport(e.to_string()))?;
        let bound = listener
            .local_addr()
            .map_err(|e| NetworkError::Transport(e.to_string()))?
            .port();
        self.listener = Some(listener);
        self.state = NWConnectionState::Ready;
        Ok(bound)
    }

    /// Accept the next connection, blocking until one arrives.
    pub fn accept(&mut self) -> Result<NWConnection, NetworkError> {
        let Some(listener) = self.listener.as_ref() else {
            return Err(NetworkError::Transport(
                "NWListener is not bound".to_string(),
            ));
        };
        let (stream, _addr) = listener
            .accept()
            .map_err(|e| NetworkError::Transport(e.to_string()))?;
        self.connections_accepted += 1;
        let mut connection = NWConnection::new(
            NWEndpoint::host("127.0.0.1", self.local_port().unwrap_or(0)),
            self.parameters.clone(),
        );
        connection.stream = Some(stream);
        connection.state = NWConnectionState::Ready;
        Ok(connection)
    }

    pub fn local_port(&self) -> Option<u16> {
        self.listener
            .as_ref()
            .and_then(|l| l.local_addr().ok())
            .map(|a| a.port())
    }

    pub fn cancel(&mut self) {
        self.listener = None;
        self.state = NWConnectionState::Cancelled;
    }

    pub fn state(&self) -> &NWConnectionState {
        &self.state
    }

    pub fn connections_accepted(&self) -> u64 {
        self.connections_accepted
    }

    /// Accept the next connection and record a mock TLS handshake
    /// on it. The handshake is a mock in the same sense as
    /// `NWConnection::perform_mock_tls_handshake`: nothing is
    /// encrypted, the record just notes the negotiation.
    pub fn accept_tls(&mut self) -> Result<(NWConnection, TlsHandshake), NetworkError> {
        let mut connection = self.accept()?;
        let handshake = connection.perform_mock_tls_handshake(None)?;
        self.tls_handshake_count += 1;
        Ok((connection, handshake))
    }

    /// How many mock TLS handshakes `accept_tls` has recorded.
    pub fn tls_handshake_count(&self) -> u64 {
        self.tls_handshake_count
    }
}

/// The record of a mock TLS handshake. This is explicitly a
/// mock: no bytes are encrypted and no certificate is checked.
/// The real TLS layer is the networking crate's rustls client;
/// this records what a handshake would have negotiated so callers
/// can test the handshake plumbing without a network peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsHandshake {
    pub peer: String,
    pub alpn: Option<String>,
    pub cipher: String,
    /// Always true: this handshake is a mock.
    pub mock: bool,
}

/// One named QUIC stream inside a `QuicHub`: a byte queue in
/// each direction, plus whether a client has connected.
#[derive(Debug, Default)]
struct QuicStream {
    client_to_server: VecDeque<Vec<u8>>,
    server_to_client: VecDeque<Vec<u8>>,
    client_connected: bool,
}

/// The in-process QUIC transport: named streams carrying byte
/// queues between a client connection and a listener. There is
/// no UDP socket and no QUIC packet format here; the hub moves
/// bytes between the two ends of a named stream, which is enough
/// to test connection, send, and receive plumbing.
#[derive(Debug, Clone, Default)]
pub struct QuicHub {
    streams: Arc<Mutex<HashMap<String, QuicStream>>>,
}

impl QuicHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// Connect as a client to the named stream, creating it when
    /// no listener has bound it yet.
    pub fn connect(&self, name: &str) -> Result<QuicConnection, NetworkError> {
        {
            let mut streams = self.streams.lock().unwrap();
            let stream = streams.entry(name.to_string()).or_default();
            stream.client_connected = true;
        }
        Ok(QuicConnection {
            hub: self.clone(),
            name: name.to_string(),
            is_server: false,
            bytes_sent: 0,
            bytes_received: 0,
            closed: false,
        })
    }

    fn push(&self, name: &str, from_server: bool, data: Vec<u8>) -> Result<(), NetworkError> {
        let mut streams = self.streams.lock().unwrap();
        let Some(stream) = streams.get_mut(name) else {
            return Err(NetworkError::Transport(format!(
                "no QUIC stream named {name}"
            )));
        };
        if from_server {
            stream.server_to_client.push_back(data);
        } else {
            stream.client_to_server.push_back(data);
        }
        Ok(())
    }

    fn pop(
        &self,
        name: &str,
        for_server: bool,
        buf: &mut [u8],
    ) -> Result<usize, NetworkError> {
        let mut streams = self.streams.lock().unwrap();
        let Some(stream) = streams.get_mut(name) else {
            return Err(NetworkError::Transport(format!(
                "no QUIC stream named {name}"
            )));
        };
        let queue = if for_server {
            &mut stream.client_to_server
        } else {
            &mut stream.server_to_client
        };
        let Some(front) = queue.front_mut() else {
            return Ok(0);
        };
        let n = buf.len().min(front.len());
        buf[..n].copy_from_slice(&front[..n]);
        front.drain(..n);
        if front.is_empty() {
            queue.pop_front();
        }
        Ok(n)
    }
}

/// One end of a named QUIC stream in a `QuicHub`.
#[derive(Debug)]
pub struct QuicConnection {
    hub: QuicHub,
    name: String,
    is_server: bool,
    bytes_sent: u64,
    bytes_received: u64,
    closed: bool,
}

impl QuicConnection {
    /// Send bytes into the stream. Returns how many were written.
    pub fn send(&mut self, data: &[u8]) -> Result<usize, NetworkError> {
        if self.closed {
            return Err(NetworkError::Transport(
                "QUIC connection is closed".to_string(),
            ));
        }
        self.hub.push(&self.name, self.is_server, data.to_vec())?;
        self.bytes_sent += data.len() as u64;
        Ok(data.len())
    }

    /// Receive up to `buf.len()` bytes. Returns 0 when nothing
    /// is queued, rather than blocking: the hub is caller-driven
    /// like the rest of the crate.
    pub fn receive(&mut self, buf: &mut [u8]) -> Result<usize, NetworkError> {
        if self.closed {
            return Err(NetworkError::Transport(
                "QUIC connection is closed".to_string(),
            ));
        }
        let n = self.hub.pop(&self.name, self.is_server, buf)?;
        self.bytes_received += n as u64;
        Ok(n)
    }

    /// Receive exactly `n` bytes, or an error when the stream
    /// runs dry first.
    pub fn receive_exact(&mut self, n: usize) -> Result<Vec<u8>, NetworkError> {
        let mut out = Vec::new();
        while out.len() < n {
            let mut buf = vec![0u8; n - out.len()];
            let read = self.receive(&mut buf)?;
            if read == 0 {
                return Err(NetworkError::Transport(
                    "QUIC stream closed before enough bytes arrived".to_string(),
                ));
            }
            out.extend_from_slice(&buf[..read]);
        }
        Ok(out)
    }

    pub fn close(&mut self) {
        self.closed = true;
    }

    pub fn is_server(&self) -> bool {
        self.is_server
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn bytes_sent(&self) -> u64 {
        self.bytes_sent
    }

    pub fn bytes_received(&self) -> u64 {
        self.bytes_received
    }
}

/// The server end of the QUIC hub: accepts client connections to
/// one named stream.
#[derive(Debug)]
pub struct QuicListener {
    hub: QuicHub,
    name: String,
    accepted: u64,
}

impl QuicListener {
    pub fn new(hub: QuicHub, name: &str) -> Self {
        Self {
            hub,
            name: name.to_string(),
            accepted: 0,
        }
    }

    /// Accept a client connection to the named stream. Errors
    /// until a client has connected; one stream can be accepted
    /// more than once, and every accepted connection shares it.
    pub fn accept(&mut self) -> Result<QuicConnection, NetworkError> {
        let connected = {
            let streams = self.hub.streams.lock().unwrap();
            streams
                .get(&self.name)
                .map_or(false, |s| s.client_connected)
        };
        if !connected {
            return Err(NetworkError::Transport(format!(
                "no QUIC client connected to {}",
                self.name
            )));
        }
        self.accepted += 1;
        Ok(QuicConnection {
            hub: self.hub.clone(),
            name: self.name.clone(),
            is_server: true,
            bytes_sent: 0,
            bytes_received: 0,
            closed: false,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn accepted(&self) -> u64 {
        self.accepted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    /// A one-shot echo server: accepts one connection, echoes
    /// everything back, then exits.
    fn echo_server() -> (u16, thread::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            loop {
                // A reset peer is a normal shutdown for an echo
                // server: the client may drop the connection right
                // after reading its echo, while this thread is
                // still writing. Treat any I/O error as the end.
                let n = match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                if stream.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
        });
        (port, handle)
    }

    #[test]
    fn connection_sends_and_receives_real_bytes() {
        let (port, server) = echo_server();
        let mut connection = NWConnection::new(
            NWEndpoint::host("127.0.0.1", port),
            NWParameters::tcp(),
        );
        assert_eq!(connection.state(), &NWConnectionState::Setup);
        connection.connect().unwrap();
        assert!(connection.is_ready());
        let payload: Vec<u8> = (0..21).map(|i| i as u8).collect();
        assert_eq!(connection.send(&payload).unwrap(), 21);
        let echoed = connection.receive_exact(21).unwrap();
        assert_eq!(echoed, payload);
        assert_eq!(connection.bytes_sent(), 21);
        assert_eq!(connection.bytes_received(), 21);
        connection.cancel();
        assert_eq!(connection.state(), &NWConnectionState::Cancelled);
        assert!(connection.send(&payload).is_err());
        drop(connection);
        server.join().unwrap();
    }

    #[test]
    fn connection_to_closed_port_fails() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let mut connection = NWConnection::new(
            NWEndpoint::host("127.0.0.1", port),
            NWParameters::tcp().with_connect_timeout(Duration::from_secs(5)),
        );
        assert!(connection.connect().is_err());
        assert!(matches!(connection.state(), NWConnectionState::Failed(_)));
    }

    #[test]
    fn tls_and_unresolved_endpoints_are_typed_errors() {
        let mut tls = NWConnection::new(
            NWEndpoint::host("127.0.0.1", 1),
            NWParameters::tcp().with_tls(),
        );
        assert!(tls.connect().is_err());
        let mut service = NWConnection::new(
            NWEndpoint::Service("com.spyboy.echo".to_string()),
            NWParameters::tcp(),
        );
        assert!(service.connect().is_err());
        let mut udp = NWConnection::new(
            NWEndpoint::host("127.0.0.1", 1),
            NWParameters::udp(),
        );
        assert!(udp.connect().is_err());
    }

    #[test]
    fn listener_accepts_a_real_connection() {
        let mut listener = NWListener::new(NWParameters::tcp());
        let port = listener.bind(0).unwrap();
        assert!(port > 0);
        assert_eq!(listener.local_port(), Some(port));
        let client = thread::spawn(move || {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream.write_all(b"hello").unwrap();
            let mut buf = [0u8; 5];
            stream.read_exact(&mut buf).unwrap();
            assert_eq!(&buf, b"hello");
        });
        let mut connection = listener.accept().unwrap();
        assert!(connection.is_ready());
        assert_eq!(listener.connections_accepted(), 1);
        let echoed = connection.receive_exact(5).unwrap();
        assert_eq!(&echoed, b"hello");
        connection.send(b"hello").unwrap();
        client.join().unwrap();
        listener.cancel();
        assert_eq!(listener.state(), &NWConnectionState::Cancelled);
        assert!(listener.accept().is_err());
    }

    #[test]
    fn quic_hub_moves_bytes_both_ways() {
        let hub = QuicHub::new();
        let mut listener = QuicListener::new(hub.clone(), "com.spyboy.echo");
        assert!(listener.accept().is_err());
        let mut client = NWConnection::new(
            NWEndpoint::Service("com.spyboy.echo".to_string()),
            NWParameters::tcp().with_quic(),
        );
        client.connect_quic(&hub).unwrap();
        assert!(client.is_ready());
        assert!(client.is_quic());
        let mut server = listener.accept().unwrap();
        assert!(server.is_server());
        assert_eq!(listener.accepted(), 1);
        let payload: Vec<u8> = (0..21).map(|i| i as u8).collect();
        assert_eq!(client.send(&payload).unwrap(), 21);
        assert_eq!(server.receive_exact(21).unwrap(), payload);
        assert_eq!(client.bytes_sent(), 21);
        assert_eq!(server.bytes_received(), 21);
        assert_eq!(server.send(&payload).unwrap(), 21);
        assert_eq!(client.receive_exact(21).unwrap(), payload);
        let mut buf = [0u8; 8];
        assert_eq!(client.receive(&mut buf).unwrap(), 0);
        client.cancel();
        assert!(client.send(&payload).is_err());
    }

    #[test]
    fn quic_needs_quic_parameters_and_a_named_endpoint() {
        let hub = QuicHub::new();
        let mut tcp = NWConnection::new(
            NWEndpoint::host("127.0.0.1", 1),
            NWParameters::tcp(),
        );
        assert!(tcp.connect_quic(&hub).is_err());
        let mut bonjour = NWConnection::new(
            NWEndpoint::Bonjour {
                name: "Echo".to_string(),
                service_type: "_echo._tcp".to_string(),
                domain: "local.".to_string(),
            },
            NWParameters::tcp().with_quic(),
        );
        assert!(bonjour.connect_quic(&hub).is_err());
        let mut host = NWConnection::new(
            NWEndpoint::host("127.0.0.1", 8443),
            NWParameters::tcp().with_quic(),
        );
        host.connect_quic(&hub).unwrap();
        assert!(host.is_quic());
    }

    #[test]
    fn mock_tls_handshake_records_without_encrypting() {
        let (port, server) = echo_server();
        let mut connection = NWConnection::new(
            NWEndpoint::host("127.0.0.1", port),
            NWParameters::tcp(),
        );
        assert!(connection
            .perform_mock_tls_handshake(Some("h2"))
            .is_err());
        connection.connect().unwrap();
        let handshake = connection
            .perform_mock_tls_handshake(Some("h2"))
            .unwrap();
        assert!(handshake.mock);
        assert_eq!(handshake.alpn.as_deref(), Some("h2"));
        assert_eq!(handshake.cipher, "TLS_AES_128_GCM_SHA256");
        assert_eq!(handshake.peer, format!("127.0.0.1:{port}"));
        assert_eq!(connection.tls_handshake(), Some(&handshake));
        // The connection still moves plain bytes: the handshake
        // is only a record.
        assert_eq!(connection.send(b"hi").unwrap(), 2);
        drop(connection);
        server.join().unwrap();
    }

    #[test]
    fn listener_accept_tls_records_a_handshake() {
        let mut listener = NWListener::new(NWParameters::tcp());
        let port = listener.bind(0).unwrap();
        let client = thread::spawn(move || {
            let mut connection = NWConnection::new(
                NWEndpoint::host("127.0.0.1", port),
                NWParameters::tcp(),
            );
            connection.connect().unwrap();
            connection.send(b"hello").unwrap();
            let echoed = connection.receive_exact(5).unwrap();
            assert_eq!(&echoed, b"hello");
        });
        let (mut connection, handshake) = listener.accept_tls().unwrap();
        assert!(handshake.mock);
        assert_eq!(handshake.peer, format!("127.0.0.1:{port}"));
        assert_eq!(listener.tls_handshake_count(), 1);
        assert_eq!(listener.connections_accepted(), 1);
        let echoed = connection.receive_exact(5).unwrap();
        assert_eq!(&echoed, b"hello");
        connection.send(b"hello").unwrap();
        client.join().unwrap();
    }

    #[test]
    fn parameters_builders() {
        let params = NWParameters::tcp()
            .with_required_interface("en0")
            .with_connect_timeout(Duration::from_secs(2));
        assert_eq!(params.required_interface.as_deref(), Some("en0"));
        assert!(!params.use_tls);
        assert_eq!(NWEndpoint::host("example.com", 443).socket_address(),
                   Some(("example.com".to_string(), 443)));
        assert!(NWEndpoint::Service("x".to_string()).socket_address().is_none());
    }
}
