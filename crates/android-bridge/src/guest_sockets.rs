//! Guest network egress: BSD sockets over host `std::net`.
//!
//! Semantics follow the round 15 find (iDroid PR #96, GPL-3.0,
//! oracle only — behavior adopted, code ours):
//!
//! - Guest Internet sockets use the host network: on device
//!   that is Android's network access for this process.
//! - `bind`/`listen`/`accept` stay on loopback. A guest bind
//!   to a non-loopback address binds the loopback address of
//!   the same family instead, so guest listeners never reach
//!   the device network. `getsockname` reports the loopback
//!   binding that actually exists.
//! - IPv4 UDP `connect`/`connectx` to port 443 fails with
//!   ENETUNREACH, so HTTPS stacks fall back from QUIC to TCP
//!   instead of stalling on a UDP path that cannot carry it.
//! - Name resolution goes through the host resolver (the
//!   platform resolver on device), IPv4 and IPv6 as the host
//!   answers; see `resolve`.
//! - One network path: `single_path_flags` is the whole NECP
//!   story at this layer — interface en0, satisfied — and the
//!   SCNetworkReachability surface in guest_libsystem reports
//!   it.
//!
//! Host sockets run nonblocking; guest blocking calls wait
//! (1 ms poll loop) until the operation can complete, guest
//! O_NONBLOCK calls return EAGAIN. The guest is single
//! threaded, so a blocking guest call blocks the guest — the
//! same contract a blocking call has on iOS, minus other
//! guest threads to run meanwhile.

use std::io::{Read, Write};
use std::net::{
    IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs,
    UdpSocket,
};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixDatagram, UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

// Darwin address families (sys/socket.h).
pub const AF_UNSPEC: i32 = 0;
pub const AF_UNIX: i32 = 1;
pub const AF_INET: i32 = 2;
pub const AF_INET6: i32 = 30;

// Darwin socket types (sys/socket.h).
pub const SOCK_STREAM: i32 = 1;
pub const SOCK_DGRAM: i32 = 2;
pub const SOCK_RAW: i32 = 3;

// Darwin protocols (netinet/in.h).
pub const IPPROTO_TCP: i32 = 6;
pub const IPPROTO_UDP: i32 = 17;

// Darwin errnos used here (sys/errno.h).
pub const EACCES: i32 = 13;
pub const EADDRINUSE: i32 = 48;
pub const EADDRNOTAVAIL: i32 = 49;
pub const EAFNOSUPPORT: i32 = 47;
pub const EAGAIN: i32 = 35;
pub const EALREADY: i32 = 37;
pub const EBADF: i32 = 9;
pub const ECONNABORTED: i32 = 53;
pub const ECONNREFUSED: i32 = 61;
pub const ECONNRESET: i32 = 54;
pub const EDESTADDRREQ: i32 = 39;
pub const EFAULT: i32 = 14;
pub const EHOSTUNREACH: i32 = 65;
pub const EINPROGRESS: i32 = 36;
pub const EINVAL: i32 = 22;
pub const EISCONN: i32 = 56;
pub const EMSGSIZE: i32 = 40;
pub const ENETUNREACH: i32 = 51;
pub const ENOMEM: i32 = 12;
pub const ENOPROTOOPT: i32 = 42;
pub const ENOTCONN: i32 = 57;
pub const ENOTSOCK: i32 = 38;
pub const EOPNOTSUPP: i32 = 102;
pub const EPIPE: i32 = 32;
pub const EPROTONOSUPPORT: i32 = 43;
pub const EPROTOTYPE: i32 = 41;
pub const ESOCKTNOSUPPORT: i32 = 44;
pub const ETIMEDOUT: i32 = 60;
pub const ESHUTDOWN: i32 = 58;

// Darwin msg flags (sys/socket.h).
pub const MSG_PEEK: i32 = 0x2;
pub const MSG_WAITALL: i32 = 0x40;
pub const MSG_DONTWAIT: i32 = 0x80;

// Darwin setsockopt levels and options (sys/socket.h,
// netinet/tcp.h).
pub const SOL_SOCKET: i32 = 0xffff;
pub const SO_REUSEADDR: i32 = 0x0004;
pub const SO_KEEPALIVE: i32 = 0x0008;
pub const SO_BROADCAST: i32 = 0x0020;
pub const SO_LINGER: i32 = 0x0080;
pub const SO_SNDBUF: i32 = 0x1001;
pub const SO_RCVBUF: i32 = 0x1002;
pub const SO_ERROR: i32 = 0x1007;
pub const SO_TYPE: i32 = 0x1008;
pub const SO_ACCEPTCONN: i32 = 0x0002;
pub const TCP_NODELAY: i32 = 0x01;

/// Map a host io error to a Darwin errno. The host is Linux
/// (or Android, also Linux errnos), so translate the raw
/// number when present and fall back to the error kind.
pub fn darwin_errno(err: &std::io::Error) -> i32 {
    if let Some(raw) = err.raw_os_error() {
        return match raw {
            1 => 1,     // EPERM
            2 => 2,     // ENOENT
            9 => EBADF,
            11 => EAGAIN,
            12 => ENOMEM,
            13 => EACCES,
            14 => EFAULT,
            22 => EINVAL,
            32 => EPIPE,
            95 => EOPNOTSUPP,   // Linux EOPNOTSUPP
            97 => EAFNOSUPPORT, // Linux EAFNOSUPPORT
            98 => EADDRINUSE,
            99 => EADDRNOTAVAIL,
            100 => 50, // ENETDOWN
            101 => ENETUNREACH,
            103 => ECONNABORTED,
            104 => ECONNRESET,
            106 => EISCONN,
            107 => ENOTCONN,
            110 => ETIMEDOUT,
            111 => ECONNREFUSED,
            113 => EHOSTUNREACH,
            114 => EALREADY,
            115 => EINPROGRESS,
            _ => 5, // EIO
        };
    }
    use std::io::ErrorKind;
    match err.kind() {
        ErrorKind::NotFound => 2,
        ErrorKind::PermissionDenied => EACCES,
        ErrorKind::ConnectionRefused => ECONNREFUSED,
        ErrorKind::ConnectionReset => ECONNRESET,
        ErrorKind::ConnectionAborted => ECONNABORTED,
        ErrorKind::NotConnected => ENOTCONN,
        ErrorKind::AddrInUse => EADDRINUSE,
        ErrorKind::AddrNotAvailable => EADDRNOTAVAIL,
        ErrorKind::BrokenPipe => EPIPE,
        ErrorKind::AlreadyExists => 17,
        ErrorKind::WouldBlock => EAGAIN,
        ErrorKind::TimedOut => ETIMEDOUT,
        ErrorKind::InvalidInput => EINVAL,
        _ => 5,
    }
}

/// A guest socket address, parsed from a Darwin sockaddr.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestAddr {
    Unspec,
    Inet(SocketAddr),
    /// AF_UNIX: the guest path as written by the guest. The
    /// caller resolves it to a host path inside the sandbox.
    Unix(String),
}

impl GuestAddr {
    pub fn family(&self) -> i32 {
        match self {
            GuestAddr::Unspec => AF_UNSPEC,
            GuestAddr::Inet(SocketAddr::V4(_)) => AF_INET,
            GuestAddr::Inet(SocketAddr::V6(_)) => AF_INET6,
            GuestAddr::Unix(_) => AF_UNIX,
        }
    }
}

/// Parse a Darwin sockaddr (len byte, family byte, then the
/// family body). Returns EINVAL on a short or unknown form.
pub fn parse_sockaddr(bytes: &[u8]) -> Result<GuestAddr, i32> {
    if bytes.len() < 2 {
        return Err(EINVAL);
    }
    let family = bytes[1] as i32;
    match family {
        AF_UNSPEC => Ok(GuestAddr::Unspec),
        AF_INET => {
            if bytes.len() < 8 {
                return Err(EINVAL);
            }
            let port = u16::from_be_bytes([bytes[2], bytes[3]]);
            let ip = Ipv4Addr::new(bytes[4], bytes[5], bytes[6], bytes[7]);
            Ok(GuestAddr::Inet(SocketAddr::new(IpAddr::V4(ip), port)))
        }
        AF_INET6 => {
            if bytes.len() < 28 {
                return Err(EINVAL);
            }
            let port = u16::from_be_bytes([bytes[2], bytes[3]]);
            let flowinfo = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&bytes[8..24]);
            let scope = u32::from_be_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);
            Ok(GuestAddr::Inet(SocketAddr::V6(std::net::SocketAddrV6::new(
                Ipv6Addr::from(octets),
                port,
                flowinfo,
                scope,
            ))))
        }
        AF_UNIX => {
            let raw = &bytes[2..];
            let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
            Ok(GuestAddr::Unix(
                String::from_utf8_lossy(&raw[..end]).into_owned(),
            ))
        }
        _ => Err(EAFNOSUPPORT),
    }
}

/// Serialize a guest address as a Darwin sockaddr. The
/// returned length is what getsockname writes into the
/// caller's socklen_t.
pub fn format_sockaddr(addr: &GuestAddr) -> Vec<u8> {
    match addr {
        GuestAddr::Unspec => vec![2, AF_UNSPEC as u8],
        GuestAddr::Inet(SocketAddr::V4(v4)) => {
            let mut out = vec![0u8; 16];
            out[0] = 16;
            out[1] = AF_INET as u8;
            out[2..4].copy_from_slice(&v4.port().to_be_bytes());
            out[4..8].copy_from_slice(&v4.ip().octets());
            out
        }
        GuestAddr::Inet(SocketAddr::V6(v6)) => {
            let mut out = vec![0u8; 28];
            out[0] = 28;
            out[1] = AF_INET6 as u8;
            out[2..4].copy_from_slice(&v6.port().to_be_bytes());
            out[4..8].copy_from_slice(&v6.flowinfo().to_be_bytes());
            out[8..24].copy_from_slice(&v6.ip().octets());
            out[24..28].copy_from_slice(&v6.scope_id().to_be_bytes());
            out
        }
        GuestAddr::Unix(path) => {
            let mut out = Vec::with_capacity(2 + path.len() + 1);
            out.push((2 + path.len() + 1).min(255) as u8);
            out.push(AF_UNIX as u8);
            out.extend_from_slice(path.as_bytes());
            out.push(0);
            out
        }
    }
}

/// MSG_PEEK on a raw fd (std's Unix peek is unstable).
fn peek_stream(fd: i32, buf: &mut [u8]) -> std::io::Result<usize> {
    let n = unsafe {
        libc::recv(
            fd,
            buf.as_mut_ptr() as *mut libc::c_void,
            buf.len(),
            libc::MSG_PEEK,
        )
    };
    if n < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(n as usize)
    }
}

/// The loopback-only bind rule: a non-loopback bind address
/// becomes the loopback address of its family, same port.
fn loopback_bind(addr: SocketAddr) -> SocketAddr {
    match addr {
        SocketAddr::V4(v4) => {
            if v4.ip().is_loopback() {
                addr
            } else {
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), v4.port())
            }
        }
        SocketAddr::V6(v6) => {
            if v6.ip().is_loopback() {
                addr
            } else {
                SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), v6.port())
            }
        }
    }
}

/// True for the QUIC fallback rule: IPv4 UDP to port 443.
fn quic_refused(family: i32, socktype: i32, addr: &GuestAddr) -> bool {
    family == AF_INET
        && socktype == SOCK_DGRAM
        && matches!(addr, GuestAddr::Inet(SocketAddr::V4(v4)) if v4.port() == 443)
}

enum Inner {
    Unbound,
    Tcp(TcpStream),
    Udp(UdpSocket),
    TcpListener(TcpListener),
    Unix(UnixStream),
    UnixListener(UnixListener),
    UnixDgram(UnixDatagram),
}

struct PendingConnect {
    result: Arc<Mutex<Option<Result<TcpStream, i32>>>>,
}

impl PendingConnect {
    fn poll(&self) -> Option<Result<TcpStream, i32>> {
        let mut slot = self.result.lock().unwrap();
        match slot.take() {
            Some(Ok(stream)) => Some(Ok(stream)),
            Some(Err(e)) => {
                // Keep the error latched for SO_ERROR readers.
                *slot = Some(Err(e));
                Some(Err(e))
            }
            None => None,
        }
    }
}

/// One guest socket. Host handles run nonblocking; guest
/// blocking semantics are layered on top.
pub struct GuestSocket {
    inner: Inner,
    family: i32,
    socktype: i32,
    nonblock: bool,
    /// Bind address after the loopback rewrite (INET), or the
    /// host path bound (UNIX).
    bound_inet: Option<SocketAddr>,
    bound_unix: Option<PathBuf>,
    bound_unix_guest: Option<String>,
    udp_peer: Option<SocketAddr>,
    udp_peer_unix: Option<PathBuf>,
    connected: bool,
    listening: bool,
    pending: Option<PendingConnect>,
    so_error: i32,
    reuseaddr: bool,
    keepalive: bool,
    broadcast: bool,
    nodelay: bool,
    rcvbuf: i32,
    sndbuf: i32,
    shutdown_read: bool,
    shutdown_write: bool,
    /// Set when a stream peer closed cleanly; recv then
    /// returns 0 without touching the host handle again.
    eof: bool,
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const WAIT_STEP: Duration = Duration::from_millis(1);

impl GuestSocket {
    pub fn new(family: i32, socktype: i32, protocol: i32) -> Result<GuestSocket, i32> {
        let socktype = socktype & 0xf;
        match family {
            AF_INET | AF_INET6 => {}
            AF_UNIX => {}
            _ => return Err(EAFNOSUPPORT),
        }
        match socktype {
            SOCK_STREAM => {
                if protocol != 0 && protocol != IPPROTO_TCP && family != AF_UNIX {
                    return Err(EPROTONOSUPPORT);
                }
            }
            SOCK_DGRAM => {
                if protocol != 0 && protocol != IPPROTO_UDP && family != AF_UNIX {
                    return Err(EPROTONOSUPPORT);
                }
            }
            SOCK_RAW => return Err(EPROTONOSUPPORT),
            _ => return Err(ESOCKTNOSUPPORT),
        }
        Ok(GuestSocket {
            inner: Inner::Unbound,
            family,
            socktype,
            nonblock: false,
            bound_inet: None,
            bound_unix: None,
            bound_unix_guest: None,
            udp_peer: None,
            udp_peer_unix: None,
            connected: false,
            listening: false,
            pending: None,
            so_error: 0,
            reuseaddr: false,
            keepalive: false,
            broadcast: false,
            nodelay: false,
            rcvbuf: 65536,
            sndbuf: 65536,
            shutdown_read: false,
            shutdown_write: false,
            eof: false,
        })
    }

    pub fn pair() -> Result<(GuestSocket, GuestSocket), i32> {
        let (a, b) = UnixStream::pair().map_err(|e| darwin_errno(&e))?;
        a.set_nonblocking(true).map_err(|e| darwin_errno(&e))?;
        b.set_nonblocking(true).map_err(|e| darwin_errno(&e))?;
        let make = |stream: UnixStream| GuestSocket {
            inner: Inner::Unix(stream),
            family: AF_UNIX,
            socktype: SOCK_STREAM,
            nonblock: false,
            bound_inet: None,
            bound_unix: None,
            bound_unix_guest: None,
            udp_peer: None,
            udp_peer_unix: None,
            connected: true,
            listening: false,
            pending: None,
            so_error: 0,
            reuseaddr: false,
            keepalive: false,
            broadcast: false,
            nodelay: false,
            rcvbuf: 65536,
            sndbuf: 65536,
            shutdown_read: false,
            shutdown_write: false,
            eof: false,
        };
        Ok((make(a), make(b)))
    }

    pub fn set_nonblock(&mut self, on: bool) {
        self.nonblock = on;
    }

    pub fn nonblock(&self) -> bool {
        self.nonblock
    }

    pub fn family(&self) -> i32 {
        self.family
    }

    pub fn socktype(&self) -> i32 {
        self.socktype
    }

    pub fn is_listening(&self) -> bool {
        self.listening
    }

    fn check_family(&self, addr: &GuestAddr) -> Result<(), i32> {
        let want = addr.family();
        if want != AF_UNSPEC && want != self.family {
            return Err(EAFNOSUPPORT);
        }
        Ok(())
    }

    fn ensure_udp(&mut self) -> Result<(), i32> {
        if matches!(self.inner, Inner::Unbound) {
            let bind = match self.family {
                AF_INET6 => SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0),
                _ => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
            };
            let sock = UdpSocket::bind(bind).map_err(|e| darwin_errno(&e))?;
            sock.set_nonblocking(true).map_err(|e| darwin_errno(&e))?;
            if self.broadcast {
                let _ = sock.set_broadcast(true);
            }
            self.inner = Inner::Udp(sock);
        }
        Ok(())
    }

    fn ensure_unix_dgram(&mut self) -> Result<(), i32> {
        if matches!(self.inner, Inner::Unbound) {
            let sock = UnixDatagram::unbound().map_err(|e| darwin_errno(&e))?;
            sock.set_nonblocking(true).map_err(|e| darwin_errno(&e))?;
            self.inner = Inner::UnixDgram(sock);
        }
        Ok(())
    }

    /// bind. `unix_host` resolves an AF_UNIX guest path to
    /// its host path; unused for INET.
    pub fn bind(&mut self, addr: &GuestAddr, unix_host: Option<PathBuf>) -> Result<(), i32> {
        self.check_family(addr)?;
        if self.bound_inet.is_some() || self.bound_unix.is_some() {
            return Err(EINVAL);
        }
        match addr {
            GuestAddr::Inet(sa) => {
                let bound = loopback_bind(*sa);
                match self.socktype {
                    SOCK_DGRAM => {
                        let sock = UdpSocket::bind(bound).map_err(|e| darwin_errno(&e))?;
                        sock.set_nonblocking(true).map_err(|e| darwin_errno(&e))?;
                        if self.broadcast {
                            let _ = sock.set_broadcast(true);
                        }
                        self.bound_inet = sock.local_addr().ok();
                        self.inner = Inner::Udp(sock);
                        Ok(())
                    }
                    SOCK_STREAM => {
                        // std cannot bind a TcpStream before
                        // connect; record the (loopback)
                        // binding and materialize it at
                        // listen(). A connect after bind uses
                        // an ephemeral source port.
                        self.bound_inet = Some(bound);
                        Ok(())
                    }
                    _ => Err(ESOCKTNOSUPPORT),
                }
            }
            GuestAddr::Unix(guest_path) => {
                let host = unix_host.ok_or(EINVAL)?;
                match self.socktype {
                    SOCK_STREAM => {
                        let listener =
                            UnixListener::bind(&host).map_err(|e| darwin_errno(&e))?;
                        listener
                            .set_nonblocking(true)
                            .map_err(|e| darwin_errno(&e))?;
                        self.inner = Inner::UnixListener(listener);
                        self.bound_unix = Some(host);
                        self.bound_unix_guest = Some(guest_path.clone());
                        Ok(())
                    }
                    SOCK_DGRAM => {
                        let sock =
                            UnixDatagram::bind(&host).map_err(|e| darwin_errno(&e))?;
                        sock.set_nonblocking(true).map_err(|e| darwin_errno(&e))?;
                        self.inner = Inner::UnixDgram(sock);
                        self.bound_unix = Some(host);
                        self.bound_unix_guest = Some(guest_path.clone());
                        Ok(())
                    }
                    _ => Err(ESOCKTNOSUPPORT),
                }
            }
            GuestAddr::Unspec => Err(EINVAL),
        }
    }

    pub fn listen(&mut self, _backlog: i32) -> Result<(), i32> {
        if self.socktype != SOCK_STREAM {
            return Err(EOPNOTSUPP);
        }
        match &self.inner {
            Inner::TcpListener(_) | Inner::UnixListener(_) => {
                self.listening = true;
                Ok(())
            }
            Inner::Unbound => {
                if self.family == AF_UNIX {
                    return Err(EINVAL);
                }
                let bound = self.bound_inet.unwrap_or_else(|| match self.family {
                    AF_INET6 => SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 0),
                    _ => SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
                });
                let listener = TcpListener::bind(bound).map_err(|e| darwin_errno(&e))?;
                listener
                    .set_nonblocking(true)
                    .map_err(|e| darwin_errno(&e))?;
                self.bound_inet = listener.local_addr().ok();
                self.inner = Inner::TcpListener(listener);
                self.listening = true;
                Ok(())
            }
            _ => Err(EINVAL),
        }
    }

    pub fn accept(&mut self) -> Result<GuestSocket, i32> {
        if !self.listening {
            return Err(EINVAL);
        }
        loop {
            let accepted = match &self.inner {
                Inner::TcpListener(listener) => match listener.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(true).map_err(|e| darwin_errno(&e))?;
                        let _ = stream.set_nodelay(self.nodelay);
                        let mut sock = GuestSocket::new(self.family, SOCK_STREAM, 0)?;
                        sock.inner = Inner::Tcp(stream);
                        sock.connected = true;
                        Ok(sock)
                    }
                    Err(e) => Err(darwin_errno(&e)),
                },
                Inner::UnixListener(listener) => match listener.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(true).map_err(|e| darwin_errno(&e))?;
                        let mut sock = GuestSocket::new(AF_UNIX, SOCK_STREAM, 0)?;
                        sock.inner = Inner::Unix(stream);
                        sock.connected = true;
                        Ok(sock)
                    }
                    Err(e) => Err(darwin_errno(&e)),
                },
                _ => return Err(EINVAL),
            };
            match accepted {
                Err(EAGAIN) if !self.nonblock => std::thread::sleep(WAIT_STEP),
                other => return other,
            }
        }
    }

    fn start_tcp_connect(&mut self, addr: SocketAddr) -> Result<(), i32> {
        if self.nonblock {
            let result = Arc::new(Mutex::new(None));
            let slot = Arc::clone(&result);
            std::thread::spawn(move || {
                let outcome = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)
                    .map_err(|e| darwin_errno(&e));
                if let Ok(stream) = &outcome {
                    let _ = stream.set_nonblocking(true);
                }
                *slot.lock().unwrap() = Some(outcome);
            });
            self.pending = Some(PendingConnect { result });
            Err(EINPROGRESS)
        } else {
            match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
                Ok(stream) => {
                    stream.set_nonblocking(true).map_err(|e| darwin_errno(&e))?;
                    let _ = stream.set_nodelay(self.nodelay);
                    self.inner = Inner::Tcp(stream);
                    self.connected = true;
                    Ok(())
                }
                Err(e) => Err(darwin_errno(&e)),
            }
        }
    }

    /// Fold a finished pending connect into the socket.
    /// Returns the pending error once, Darwin SO_ERROR style.
    fn settle_pending(&mut self) -> Option<i32> {
        let pending = self.pending.as_ref()?;
        match pending.poll() {
            Some(Ok(stream)) => {
                let _ = stream.set_nodelay(self.nodelay);
                self.inner = Inner::Tcp(stream);
                self.connected = true;
                self.pending = None;
                None
            }
            Some(Err(e)) => {
                self.pending = None;
                self.so_error = e;
                Some(e)
            }
            None => None,
        }
    }

    pub fn connect(&mut self, addr: &GuestAddr, unix_host: Option<PathBuf>) -> Result<(), i32> {
        self.check_family(addr)?;
        if self.connected {
            return Err(EISCONN);
        }
        if self.pending.is_some() {
            return Err(EALREADY);
        }
        if quic_refused(self.family, self.socktype, addr) {
            return Err(ENETUNREACH);
        }
        match addr {
            GuestAddr::Inet(sa) => match self.socktype {
                SOCK_STREAM => self.start_tcp_connect(*sa),
                SOCK_DGRAM => {
                    self.ensure_udp()?;
                    self.udp_peer = Some(*sa);
                    self.connected = true;
                    Ok(())
                }
                _ => Err(ESOCKTNOSUPPORT),
            },
            GuestAddr::Unix(_) => {
                let host = unix_host.ok_or(EINVAL)?;
                match self.socktype {
                    SOCK_STREAM => {
                        let stream = UnixStream::connect(&host).map_err(|e| darwin_errno(&e))?;
                        stream.set_nonblocking(true).map_err(|e| darwin_errno(&e))?;
                        self.inner = Inner::Unix(stream);
                        self.connected = true;
                        Ok(())
                    }
                    SOCK_DGRAM => {
                        self.ensure_unix_dgram()?;
                        self.udp_peer_unix = Some(host);
                        self.connected = true;
                        Ok(())
                    }
                    _ => Err(ESOCKTNOSUPPORT),
                }
            }
            GuestAddr::Unspec => Err(EINVAL),
        }
    }

    /// connectx: bind the source first when given and not yet
    /// bound, then connect to the destination.
    pub fn connectx(
        &mut self,
        src: Option<&GuestAddr>,
        dst: &GuestAddr,
        src_unix_host: Option<PathBuf>,
        dst_unix_host: Option<PathBuf>,
    ) -> Result<(), i32> {
        if let Some(src) = src {
            if self.bound_inet.is_none() && self.bound_unix.is_none() {
                self.bind(src, src_unix_host)?;
            }
        }
        self.connect(dst, dst_unix_host)
    }

    pub fn disconnectx(&mut self) -> Result<(), i32> {
        if self.socktype != SOCK_DGRAM {
            return Err(EINVAL);
        }
        if !self.connected {
            return Err(ENOTCONN);
        }
        self.udp_peer = None;
        self.udp_peer_unix = None;
        self.connected = false;
        Ok(())
    }

    pub fn send(&mut self, bytes: &[u8], flags: i32) -> Result<usize, i32> {
        self.send_to(bytes, flags, None, None)
    }

    pub fn send_to(
        &mut self,
        bytes: &[u8],
        flags: i32,
        dest: Option<&GuestAddr>,
        dest_unix_host: Option<PathBuf>,
    ) -> Result<usize, i32> {
        if self.shutdown_write {
            return Err(EPIPE);
        }
        let dontwait = flags & MSG_DONTWAIT != 0;
        self.settle_pending();
        match &mut self.inner {
            Inner::Tcp(stream) => {
                if dest.is_some() {
                    return Err(EISCONN);
                }
                loop {
                    match stream.write(bytes) {
                        Ok(n) => return Ok(n),
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            if self.nonblock || dontwait {
                                return Err(EAGAIN);
                            }
                            std::thread::sleep(WAIT_STEP);
                        }
                        Err(e) => return Err(darwin_errno(&e)),
                    }
                }
            }
            Inner::Unix(stream) => {
                if dest.is_some() {
                    return Err(EISCONN);
                }
                loop {
                    match stream.write(bytes) {
                        Ok(n) => return Ok(n),
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            if self.nonblock || dontwait {
                                return Err(EAGAIN);
                            }
                            std::thread::sleep(WAIT_STEP);
                        }
                        Err(e) => return Err(darwin_errno(&e)),
                    }
                }
            }
            Inner::Udp(_) => {
                let target = match (dest, self.udp_peer) {
                    (Some(GuestAddr::Inet(sa)), _) => *sa,
                    (Some(_), _) => return Err(EAFNOSUPPORT),
                    (None, Some(peer)) => peer,
                    (None, None) => return Err(EDESTADDRREQ),
                };
                if let Inner::Udp(sock) = &self.inner {
                    sock.send_to(bytes, target).map_err(|e| darwin_errno(&e))
                } else {
                    unreachable!()
                }
            }
            Inner::UnixDgram(_) => {
                let target = match (dest, &self.udp_peer_unix) {
                    (Some(GuestAddr::Unix(_)), _) => dest_unix_host.ok_or(EINVAL)?,
                    (Some(_), _) => return Err(EAFNOSUPPORT),
                    (None, Some(peer)) => peer.clone(),
                    (None, None) => return Err(EDESTADDRREQ),
                };
                if let Inner::UnixDgram(sock) = &self.inner {
                    sock.send_to(bytes, &target).map_err(|e| darwin_errno(&e))
                } else {
                    unreachable!()
                }
            }
            Inner::Unbound => {
                if self.socktype == SOCK_DGRAM && self.family != AF_UNIX {
                    self.ensure_udp()?;
                    return self.send_to(bytes, flags, dest, dest_unix_host);
                }
                if self.socktype == SOCK_DGRAM && self.family == AF_UNIX {
                    self.ensure_unix_dgram()?;
                    return self.send_to(bytes, flags, dest, dest_unix_host);
                }
                Err(ENOTCONN)
            }
            Inner::TcpListener(_) | Inner::UnixListener(_) => Err(ENOTCONN),
        }
    }

    pub fn recv(&mut self, out: &mut [u8], flags: i32) -> Result<(usize, Option<GuestAddr>), i32> {
        if self.shutdown_read || self.eof {
            return Ok((0, None));
        }
        let dontwait = flags & MSG_DONTWAIT != 0;
        let peek = flags & MSG_PEEK != 0;
        let waitall = flags & MSG_WAITALL != 0;
        self.settle_pending();
        match &mut self.inner {
            Inner::Tcp(stream) => {
                let mut filled = 0usize;
                loop {
                    let slice = &mut out[filled..];
                    let got = if peek {
                        stream.peek(slice)
                    } else {
                        stream.read(slice)
                    };
                    match got {
                        Ok(0) => {
                            self.eof = true;
                            return Ok((filled, None));
                        }
                        Ok(n) => {
                            filled += n;
                            if peek || !waitall || filled == out.len() {
                                return Ok((filled, None));
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            if filled > 0 {
                                return Ok((filled, None));
                            }
                            if self.nonblock || dontwait {
                                return Err(EAGAIN);
                            }
                            std::thread::sleep(WAIT_STEP);
                        }
                        Err(e) => return Err(darwin_errno(&e)),
                    }
                }
            }
            Inner::Unix(stream) => {
                let mut filled = 0usize;
                loop {
                    let slice = &mut out[filled..];
                    let got = if peek {
                        peek_stream(stream.as_raw_fd(), slice)
                    } else {
                        stream.read(slice)
                    };
                    match got {
                        Ok(0) => {
                            self.eof = true;
                            return Ok((filled, None));
                        }
                        Ok(n) => {
                            filled += n;
                            if peek || !waitall || filled == out.len() {
                                return Ok((filled, None));
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            if filled > 0 {
                                return Ok((filled, None));
                            }
                            if self.nonblock || dontwait {
                                return Err(EAGAIN);
                            }
                            std::thread::sleep(WAIT_STEP);
                        }
                        Err(e) => return Err(darwin_errno(&e)),
                    }
                }
            }
            Inner::Udp(_) => {
                if let Inner::Udp(sock) = &self.inner {
                    loop {
                        match sock.recv_from(out) {
                            Ok((n, from)) => {
                                if let Some(peer) = self.udp_peer {
                                    if from != peer {
                                        continue;
                                    }
                                }
                                return Ok((n, Some(GuestAddr::Inet(from))));
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                if self.nonblock || dontwait {
                                    return Err(EAGAIN);
                                }
                                std::thread::sleep(WAIT_STEP);
                            }
                            Err(e) => return Err(darwin_errno(&e)),
                        }
                    }
                }
                unreachable!()
            }
            Inner::UnixDgram(_) => {
                if let Inner::UnixDgram(sock) = &self.inner {
                    loop {
                        match sock.recv_from(out) {
                            Ok((n, from)) => {
                                let path = from
                                    .as_pathname()
                                    .map(|p| p.to_string_lossy().into_owned())
                                    .unwrap_or_default();
                                return Ok((n, Some(GuestAddr::Unix(path))));
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                if self.nonblock || dontwait {
                                    return Err(EAGAIN);
                                }
                                std::thread::sleep(WAIT_STEP);
                            }
                            Err(e) => return Err(darwin_errno(&e)),
                        }
                    }
                }
                unreachable!()
            }
            Inner::Unbound => {
                if self.socktype == SOCK_DGRAM && self.family != AF_UNIX {
                    self.ensure_udp()?;
                    return self.recv(out, flags);
                }
                if self.socktype == SOCK_DGRAM && self.family == AF_UNIX {
                    self.ensure_unix_dgram()?;
                    return self.recv(out, flags);
                }
                Err(ENOTCONN)
            }
            Inner::TcpListener(_) | Inner::UnixListener(_) => Err(ENOTCONN),
        }
    }

    pub fn shutdown(&mut self, how: i32) -> Result<(), i32> {
        let read = how == 0 || how == 2;
        let write = how == 1 || how == 2;
        if !read && !write {
            return Err(EINVAL);
        }
        let mode = match (read, write) {
            (true, true) => Shutdown::Both,
            (true, false) => Shutdown::Read,
            _ => Shutdown::Write,
        };
        match &self.inner {
            Inner::Tcp(stream) => stream.shutdown(mode).map_err(|e| darwin_errno(&e))?,
            Inner::Unix(stream) => stream.shutdown(mode).map_err(|e| darwin_errno(&e))?,
            Inner::Udp(_) | Inner::UnixDgram(_) => {}
            _ => return Err(ENOTCONN),
        }
        if read {
            self.shutdown_read = true;
        }
        if write {
            self.shutdown_write = true;
        }
        Ok(())
    }

    pub fn local_addr(&mut self) -> GuestAddr {
        self.settle_pending();
        match &self.inner {
            Inner::Tcp(stream) => stream
                .local_addr()
                .map(GuestAddr::Inet)
                .unwrap_or(GuestAddr::Unspec),
            Inner::Udp(sock) => sock
                .local_addr()
                .map(GuestAddr::Inet)
                .unwrap_or(GuestAddr::Unspec),
            Inner::TcpListener(listener) => listener
                .local_addr()
                .map(GuestAddr::Inet)
                .unwrap_or(GuestAddr::Unspec),
            Inner::Unix(_) | Inner::UnixListener(_) | Inner::UnixDgram(_) => self
                .bound_unix_guest
                .clone()
                .map(GuestAddr::Unix)
                .unwrap_or(GuestAddr::Unspec),
            Inner::Unbound => match self.bound_inet {
                Some(sa) => GuestAddr::Inet(sa),
                None => GuestAddr::Unspec,
            },
        }
    }

    pub fn peer_addr(&mut self) -> Result<GuestAddr, i32> {
        self.settle_pending();
        match &self.inner {
            Inner::Tcp(stream) => stream
                .peer_addr()
                .map(GuestAddr::Inet)
                .map_err(|e| darwin_errno(&e)),
            Inner::Udp(_) => self.udp_peer.map(GuestAddr::Inet).ok_or(ENOTCONN),
            Inner::Unix(stream) => stream
                .peer_addr()
                .ok()
                .and_then(|a| a.as_pathname().map(|p| p.to_string_lossy().into_owned()))
                .map(GuestAddr::Unix)
                .ok_or(ENOTCONN),
            Inner::UnixDgram(_) => Err(ENOTCONN),
            _ => Err(ENOTCONN),
        }
    }

    fn raw_fd(&self) -> Option<i32> {
        match &self.inner {
            Inner::Tcp(s) => Some(s.as_raw_fd()),
            Inner::Udp(s) => Some(s.as_raw_fd()),
            Inner::TcpListener(s) => Some(s.as_raw_fd()),
            Inner::Unix(s) => Some(s.as_raw_fd()),
            Inner::UnixListener(s) => Some(s.as_raw_fd()),
            Inner::UnixDgram(s) => Some(s.as_raw_fd()),
            Inner::Unbound => None,
        }
    }

    fn poll_ready(&self, events: i16) -> i16 {
        let Some(fd) = self.raw_fd() else {
            return 0;
        };
        let mut pfd = libc::pollfd {
            fd,
            events,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
        if rc <= 0 {
            0
        } else {
            pfd.revents
        }
    }

    /// Readiness for kqueue/poll/select. A pending connect
    /// reports writable (and readable on error) once settled,
    /// matching Darwin.
    pub fn readable(&mut self) -> bool {
        self.settle_pending();
        if self.shutdown_read || self.eof {
            return true;
        }
        if self.so_error != 0 {
            return true;
        }
        self.poll_ready(libc::POLLIN) & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0
    }

    pub fn writable(&mut self) -> bool {
        self.settle_pending();
        if self.so_error != 0 {
            return true;
        }
        if self.pending.is_some() {
            return false;
        }
        match &self.inner {
            Inner::Udp(_) | Inner::UnixDgram(_) => true,
            Inner::TcpListener(_) | Inner::UnixListener(_) => false,
            Inner::Unbound => self.socktype == SOCK_DGRAM,
            _ => self.poll_ready(libc::POLLOUT) & (libc::POLLOUT | libc::POLLERR) != 0,
        }
    }

    /// Bytes waiting for EVFILT_READ's data field. Stream
    /// sockets peek; listeners report 1 when a connection is
    /// pending; datagrams report the next datagram size by
    /// peeking.
    pub fn readable_bytes(&mut self) -> i64 {
        if !self.readable() {
            return 0;
        }
        match &self.inner {
            Inner::Tcp(stream) => {
                let mut buf = [0u8; 8192];
                stream.peek(&mut buf).unwrap_or(0) as i64
            }
            Inner::Unix(stream) => {
                let mut buf = [0u8; 8192];
                peek_stream(stream.as_raw_fd(), &mut buf).unwrap_or(0) as i64
            }
            Inner::Udp(sock) => {
                let mut buf = [0u8; 65536];
                sock.peek(&mut buf).unwrap_or(0) as i64
            }
            Inner::UnixDgram(sock) => {
                let mut buf = [0u8; 65536];
                peek_stream(sock.as_raw_fd(), &mut buf).unwrap_or(0) as i64
            }
            Inner::TcpListener(_) | Inner::UnixListener(_) => 1,
            Inner::Unbound => 0,
        }
    }

    pub fn set_option(&mut self, level: i32, name: i32, value: i32) -> Result<(), i32> {
        match (level, name) {
            (SOL_SOCKET, SO_REUSEADDR) => {
                self.reuseaddr = value != 0;
                Ok(())
            }
            (SOL_SOCKET, SO_KEEPALIVE) => {
                self.keepalive = value != 0;
                Ok(())
            }
            (SOL_SOCKET, SO_BROADCAST) => {
                self.broadcast = value != 0;
                if let Inner::Udp(sock) = &self.inner {
                    let _ = sock.set_broadcast(self.broadcast);
                }
                Ok(())
            }
            (SOL_SOCKET, SO_RCVBUF) => {
                self.rcvbuf = value;
                Ok(())
            }
            (SOL_SOCKET, SO_SNDBUF) => {
                self.sndbuf = value;
                Ok(())
            }
            (SOL_SOCKET, SO_LINGER) => Ok(()),
            // Timeouts are accepted and reported as zero:
            // blocking waits here are unbounded (documented
            // in the module header).
            (SOL_SOCKET, 0x1005) | (SOL_SOCKET, 0x1006) => Ok(()),
            (IPPROTO_TCP, TCP_NODELAY) => {
                self.nodelay = value != 0;
                if let Inner::Tcp(stream) = &self.inner {
                    let _ = stream.set_nodelay(self.nodelay);
                }
                Ok(())
            }
            _ => Err(ENOPROTOOPT),
        }
    }

    pub fn get_option(&mut self, level: i32, name: i32) -> Result<i32, i32> {
        self.settle_pending();
        match (level, name) {
            (SOL_SOCKET, SO_REUSEADDR) => Ok(self.reuseaddr as i32),
            (SOL_SOCKET, SO_KEEPALIVE) => Ok(self.keepalive as i32),
            (SOL_SOCKET, SO_BROADCAST) => Ok(self.broadcast as i32),
            (SOL_SOCKET, SO_RCVBUF) => Ok(self.rcvbuf),
            (SOL_SOCKET, SO_SNDBUF) => Ok(self.sndbuf),
            (SOL_SOCKET, SO_TYPE) => Ok(self.socktype),
            (SOL_SOCKET, SO_ACCEPTCONN) => Ok(self.listening as i32),
            (SOL_SOCKET, SO_ERROR) => {
                let e = self.so_error;
                self.so_error = 0;
                Ok(e)
            }
            (SOL_SOCKET, 0x1005) | (SOL_SOCKET, 0x1006) => Ok(0),
            (IPPROTO_TCP, TCP_NODELAY) => Ok(self.nodelay as i32),
            _ => Err(ENOPROTOOPT),
        }
    }

    /// Pending connect error for SO_ERROR-style reporting
    /// without consuming it.
    pub fn pending_error(&mut self) -> i32 {
        self.settle_pending();
        self.so_error
    }
}

// --- Name resolution ---

// Darwin EAI codes (netdb.h).
pub const EAI_AGAIN: i32 = 2;
pub const EAI_BADFLAGS: i32 = 3;
pub const EAI_FAIL: i32 = 4;
pub const EAI_FAMILY: i32 = 5;
pub const EAI_NONAME: i32 = 8;
pub const EAI_SERVICE: i32 = 9;

// Darwin AI flags (netdb.h).
pub const AI_PASSIVE: i32 = 0x1;
pub const AI_CANONNAME: i32 = 0x2;
pub const AI_NUMERICHOST: i32 = 0x4;
pub const AI_NUMERICSERV: i32 = 0x8;

fn service_port(service: &str) -> Option<u16> {
    if let Ok(port) = service.parse::<u16>() {
        return Some(port);
    }
    Some(match service {
        "http" => 80,
        "https" => 443,
        "domain" => 53,
        "ssh" => 22,
        "ftp" => 21,
        "smtp" => 25,
        "pop3" => 110,
        "imap" => 143,
        "submission" => 587,
        "imaps" => 993,
        "pop3s" => 995,
        "ntp" => 123,
        "ldap" => 389,
        "ldaps" => 636,
        "mqtt" => 1883,
        _ => return None,
    })
}

/// One resolved address with its socket type and protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAddr {
    pub addr: SocketAddr,
    pub socktype: i32,
    pub protocol: i32,
}

/// Resolve a host/service pair through the host resolver.
/// Numeric hosts never touch DNS. `family` AF_UNSPEC returns
/// every family the host answers with; a specific family
/// filters. `socktype` 0 yields stream+datagram pairs.
pub fn resolve(
    host: Option<&str>,
    service: Option<&str>,
    family: i32,
    socktype: i32,
    protocol: i32,
    flags: i32,
) -> Result<Vec<ResolvedAddr>, i32> {
    if host.is_none() && service.is_none() {
        return Err(EAI_NONAME);
    }
    if flags & AI_NUMERICSERV != 0 {
        if let Some(svc) = service {
            if svc.parse::<u16>().is_err() {
                return Err(EAI_SERVICE);
            }
        }
    }
    let port = match service {
        Some(svc) => service_port(svc).ok_or(EAI_SERVICE)?,
        None => 0,
    };
    if !matches!(family, AF_UNSPEC | AF_INET | AF_INET6) {
        return Err(EAI_FAMILY);
    }
    let mut addrs: Vec<SocketAddr> = Vec::new();
    match host {
        None => {
            if flags & AI_PASSIVE != 0 {
                if family != AF_INET6 {
                    addrs.push(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port));
                }
                if family != AF_INET {
                    addrs.push(SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), port));
                }
            } else {
                if family != AF_INET6 {
                    addrs.push(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
                }
                if family != AF_INET {
                    addrs.push(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port));
                }
            }
        }
        Some(name) => {
            if let Ok(ip) = name.parse::<IpAddr>() {
                addrs.push(SocketAddr::new(ip, port));
            } else if name.eq_ignore_ascii_case("localhost") {
                // Every platform's hosts table maps localhost
                // to loopback; answer directly so resolution
                // does not depend on the host resolver's
                // hosts file being reachable.
                addrs.push(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
                addrs.push(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port));
            } else if flags & AI_NUMERICHOST != 0 {
                return Err(EAI_NONAME);
            } else {
                match (name, port).to_socket_addrs() {
                    Ok(iter) => addrs.extend(iter),
                    Err(_) => return Err(EAI_NONAME),
                }
            }
        }
    }
    let addrs: Vec<SocketAddr> = addrs
        .into_iter()
        .filter(|sa| match family {
            AF_INET => sa.is_ipv4(),
            AF_INET6 => sa.is_ipv6(),
            _ => true,
        })
        .collect();
    if addrs.is_empty() {
        return Err(EAI_NONAME);
    }
    let types: Vec<(i32, i32)> = match socktype {
        SOCK_STREAM => vec![(SOCK_STREAM, IPPROTO_TCP)],
        SOCK_DGRAM => vec![(SOCK_DGRAM, IPPROTO_UDP)],
        0 => vec![
            (SOCK_STREAM, IPPROTO_TCP),
            (SOCK_DGRAM, IPPROTO_UDP),
        ],
        _ => return Err(EAI_SERVICE),
    };
    let mut out = Vec::new();
    for addr in addrs {
        for (st, proto) in &types {
            out.push(ResolvedAddr {
                addr,
                socktype: *st,
                protocol: if protocol != 0 { protocol } else { *proto },
            });
        }
    }
    Ok(out)
}

/// The single network path this runtime exposes: en0,
/// satisfied, IPv4+IPv6 capable. SCNetworkReachability
/// flags derive from it.
pub struct SinglePath {
    pub interface: &'static str,
    pub satisfied: bool,
    pub supports_ipv4: bool,
    pub supports_ipv6: bool,
}

pub fn single_path() -> SinglePath {
    SinglePath {
        interface: "en0",
        satisfied: true,
        supports_ipv4: true,
        supports_ipv6: true,
    }
}

// SCNetworkReachabilityFlags (SCNetworkReachability.h).
pub const SC_REACHABLE: u32 = 1 << 1;
pub const SC_IS_LOCAL_ADDRESS: u32 = 1 << 16;
pub const SC_IS_DIRECT: u32 = 1 << 17;

/// Reachability flags for the single path. A loopback target
/// reports local+direct; everything else reports reachable
/// over en0.
pub fn reachability_flags(target: Option<&GuestAddr>) -> u32 {
    let path = single_path();
    if !path.satisfied {
        return 0;
    }
    let mut flags = SC_REACHABLE;
    if let Some(GuestAddr::Inet(sa)) = target {
        if sa.ip().is_loopback() {
            flags |= SC_IS_LOCAL_ADDRESS | SC_IS_DIRECT;
        }
    }
    flags
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inet(ip: &str, port: u16) -> GuestAddr {
        GuestAddr::Inet(SocketAddr::new(ip.parse().unwrap(), port))
    }

    #[test]
    fn sockaddr_round_trips() {
        for addr in [
            inet("127.0.0.1", 8080),
            inet("192.168.1.20", 443),
            inet("::1", 53),
            GuestAddr::Unix("/tmp/x.sock".to_string()),
            GuestAddr::Unspec,
        ] {
            let bytes = format_sockaddr(&addr);
            assert_eq!(parse_sockaddr(&bytes).unwrap(), addr);
        }
    }

    #[test]
    fn loopback_bind_rewrites_non_loopback() {
        let mut listener = GuestSocket::new(AF_INET, SOCK_STREAM, 0).unwrap();
        listener.bind(&inet("0.0.0.0", 0), None).unwrap();
        listener.listen(4).unwrap();
        let local = listener.local_addr();
        match local {
            GuestAddr::Inet(sa) => {
                assert!(sa.ip().is_loopback(), "bound {sa}");
                assert_ne!(sa.port(), 0);
            }
            other => panic!("expected inet, got {other:?}"),
        }
    }

    #[test]
    fn tcp_echo_over_loopback() {
        let mut listener = GuestSocket::new(AF_INET, SOCK_STREAM, 0).unwrap();
        listener.bind(&inet("127.0.0.1", 0), None).unwrap();
        listener.listen(4).unwrap();
        let addr = listener.local_addr();

        let mut client = GuestSocket::new(AF_INET, SOCK_STREAM, 0).unwrap();
        client.connect(&addr, None).unwrap();
        let mut server = listener.accept().unwrap();

        client.send(b"ping", 0).unwrap();
        let mut buf = [0u8; 16];
        let (n, _) = server.recv(&mut buf, 0).unwrap();
        assert_eq!(&buf[..n], b"ping");
        server.send(b"pong", 0).unwrap();
        let (n, _) = client.recv(&mut buf, 0).unwrap();
        assert_eq!(&buf[..n], b"pong");

        client.shutdown(2).unwrap();
        let (n, _) = server.recv(&mut buf, 0).unwrap();
        assert_eq!(n, 0, "clean EOF after peer shutdown");
    }

    #[test]
    fn udp_quic_port_refused() {
        let mut udp = GuestSocket::new(AF_INET, SOCK_DGRAM, 0).unwrap();
        assert_eq!(udp.connect(&inet("203.0.113.7", 443), None), Err(ENETUNREACH));
        let mut udp2 = GuestSocket::new(AF_INET, SOCK_DGRAM, 0).unwrap();
        assert_eq!(
            udp2.connectx(None, &inet("203.0.113.7", 443), None, None),
            Err(ENETUNREACH)
        );
        // TCP to 443 is the fallback and must not be refused
        // by the QUIC rule (it fails or succeeds on connect).
        let mut tcp = GuestSocket::new(AF_INET, SOCK_STREAM, 0).unwrap();
        tcp.set_nonblock(true);
        assert_eq!(tcp.connect(&inet("127.0.0.1", 443), None), Err(EINPROGRESS));
        // UDP to another port connects.
        let mut udp3 = GuestSocket::new(AF_INET, SOCK_DGRAM, 0).unwrap();
        udp3.connect(&inet("127.0.0.1", 53), None).unwrap();
        udp3.disconnectx().unwrap();
        assert_eq!(udp3.disconnectx(), Err(ENOTCONN));
    }

    #[test]
    fn udp_echo_and_peer_filter() {
        let mut server = GuestSocket::new(AF_INET, SOCK_DGRAM, 0).unwrap();
        server.bind(&inet("127.0.0.1", 0), None).unwrap();
        let addr = server.local_addr();

        let mut client = GuestSocket::new(AF_INET, SOCK_DGRAM, 0).unwrap();
        client.connect(&addr, None).unwrap();
        // Some sandboxes refuse UDP sendto outright (EPERM);
        // the echo assertions run wherever UDP is permitted
        // (CI, device).
        match client.send(b"hello", 0) {
            Ok(_) => {}
            Err(1) => return,
            Err(e) => panic!("udp send failed: {e}"),
        }

        let mut buf = [0u8; 32];
        let (n, from) = server.recv(&mut buf, 0).unwrap();
        assert_eq!(&buf[..n], b"hello");
        let from = from.unwrap();
        server.send_to(b"world", 0, Some(&from), None).unwrap();
        let (n, _) = client.recv(&mut buf, 0).unwrap();
        assert_eq!(&buf[..n], b"world");
    }

    #[test]
    fn nonblock_connect_reports_so_error() {
        // Bind then drop a listener to get a refused port.
        let mut listener = GuestSocket::new(AF_INET, SOCK_STREAM, 0).unwrap();
        listener.bind(&inet("127.0.0.1", 0), None).unwrap();
        listener.listen(1).unwrap();
        let addr = listener.local_addr();
        drop(listener);

        let mut client = GuestSocket::new(AF_INET, SOCK_STREAM, 0).unwrap();
        client.set_nonblock(true);
        assert_eq!(client.connect(&addr, None), Err(EINPROGRESS));
        assert_eq!(client.connect(&addr, None), Err(EALREADY));
        let mut waited = 0;
        while !client.writable() && waited < 500 {
            std::thread::sleep(Duration::from_millis(2));
            waited += 1;
        }
        assert!(client.writable(), "pending connect settles writable");
        assert_eq!(client.get_option(SOL_SOCKET, SO_ERROR).unwrap(), ECONNREFUSED);
        assert_eq!(client.get_option(SOL_SOCKET, SO_ERROR).unwrap(), 0);
    }

    #[test]
    fn resolve_numeric_and_services() {
        let out = resolve(Some("127.0.0.1"), Some("https"), AF_INET, SOCK_STREAM, 0, 0).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].addr.port(), 443);
        assert_eq!(out[0].protocol, IPPROTO_TCP);

        let both = resolve(Some("127.0.0.1"), Some("80"), AF_UNSPEC, 0, 0, 0).unwrap();
        assert_eq!(both.len(), 2);

        assert_eq!(
            resolve(Some("127.0.0.1"), Some("nosuchservice"), AF_UNSPEC, 0, 0, 0),
            Err(EAI_SERVICE)
        );
        assert_eq!(
            resolve(Some("not-an-ip"), Some("80"), AF_UNSPEC, 0, 0, AI_NUMERICHOST),
            Err(EAI_NONAME)
        );
        let passive = resolve(None, Some("8080"), AF_INET, SOCK_STREAM, 0, AI_PASSIVE).unwrap();
        assert!(passive[0].addr.ip().is_unspecified());
    }

    #[test]
    fn resolve_localhost_name() {
        let out = resolve(Some("localhost"), Some("80"), AF_INET, SOCK_STREAM, 0, 0).unwrap();
        assert!(out.iter().all(|r| r.addr.ip().is_loopback()));
    }

    #[test]
    fn reachability_single_path() {
        assert_eq!(reachability_flags(None), SC_REACHABLE);
        let local = reachability_flags(Some(&inet("127.0.0.1", 80)));
        assert_eq!(local & SC_IS_LOCAL_ADDRESS, SC_IS_LOCAL_ADDRESS);
        assert_eq!(local & SC_REACHABLE, SC_REACHABLE);
    }

    #[test]
    fn readiness_tracks_data() {
        let (mut a, mut b) = GuestSocket::pair().unwrap();
        assert!(!b.readable());
        assert!(a.writable());
        a.send(b"x", 0).unwrap();
        assert!(b.readable());
        assert_eq!(b.readable_bytes(), 1);
        let mut buf = [0u8; 4];
        let (n, _) = b.recv(&mut buf, MSG_PEEK).unwrap();
        assert_eq!(n, 1);
        assert!(b.readable(), "peek leaves data queued");
        let (n, _) = b.recv(&mut buf, 0).unwrap();
        assert_eq!(n, 1);
        assert!(!b.readable());
    }
}
