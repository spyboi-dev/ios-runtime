//! Real host TCP listeners, gated to loopback-bound stream
//! sockets (round 50 adoption; oracle semantics from
//! PortQuarry 6da3e2f, Apache-2.0 — behavior only, no code
//! copied).
//!
//! The mock `SocketTable` in `round2` moves bytes between
//! in-memory peers and its `accept` returns the peer's own fd.
//! This table is the real thing for the one shape a guest may
//! safely expose: a stream `AF_INET`/`AF_INET6` socket bound to
//! a loopback address. `listen` on anything else — unbound
//! (which would listen on every interface), wildcard or
//! non-loopback bind, datagram, `AF_UNIX` — is refused with a
//! typed `EOPNOTSUPP` error, and no host socket is created for
//! a refused listener: the host socket appears only inside a
//! `listen` that passed the gate, already bound to the
//! loopback address the guest chose.
//!
//! `accept` returns a fresh fd (never the listener's, never a
//! peer's), reports the peer sockaddr, and the accepted socket
//! inherits the listener's status flags. The flag set modeled
//! here is `nonblocking`, `no_sigpipe`, and `close_on_exec`;
//! `nonblocking` is applied to the host socket, `no_sigpipe`
//! suppresses `SIGPIPE` on writes where the host supports it,
//! and `close_on_exec` is recorded (there is no guest exec of
//! host fds yet).
//!
//! Reads larger than 1 MiB copy in bounded chunks inside one
//! call, continuing until the count is satisfied or EOF, so a
//! single large `read` reaches EOF instead of returning one
//! host-sized piece. A count above `i32::MAX` is `EINVAL`.
//! Smaller reads are a single host read and may return short,
//! as POSIX allows.
//!
//! Not wired into guest syscall dispatch yet: `socket`/`bind`/
//! `listen`/`accept`/`read`/`write` dispatch still needs to
//! route guest fds here (and allocate fds from the guest fd
//! table instead of this table's own counter).

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::fd::FromRawFd;

/// Darwin address families (`sys/socket.h`).
pub const AF_UNIX: i32 = 1;
pub const AF_INET: i32 = 2;
pub const AF_INET6: i32 = 30;

/// Darwin socket types (`sys/socket.h`).
pub const SOCK_STREAM: i32 = 1;
pub const SOCK_DGRAM: i32 = 2;

/// Darwin errno values this module reports.
pub const EBADF: i32 = 9;
pub const EAGAIN: i32 = 35;
pub const EINVAL: i32 = 22;
pub const EOPNOTSUPP: i32 = 45;
pub const EAFNOSUPPORT: i32 = 47;

/// Reads above this size copy in bounded chunks to EOF.
pub const CHUNKED_READ_THRESHOLD: u64 = 1024 * 1024;
/// One chunk of a chunked large read.
const READ_CHUNK: usize = 256 * 1024;
/// Backlog ceiling: Darwin `SOMAXCONN`.
const MAX_BACKLOG: i32 = 128;

/// Typed errors from the loopback listener table. `errno()`
/// gives the Darwin errno a guest would see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoopbackError {
    /// Unknown or closed fd.
    BadFd(i32),
    /// The listen gate refused this socket: unbound, wildcard
    /// or non-loopback bind, datagram, or local socket.
    Unsupported {
        call: &'static str,
        reason: &'static str,
    },
    /// Bad argument (oversize read count, family mismatch,
    /// buffer smaller than the requested count, ...).
    InvalidArgument {
        call: &'static str,
        reason: &'static str,
    },
    /// `accept` on a socket that is not listening.
    NotListening(i32),
    /// `read`/`write` on a listening socket, or `accept` data
    /// path misuse of the same shape.
    NotConnected(i32),
    /// A nonblocking operation would block.
    WouldBlock { call: &'static str },
    /// A host socket call failed; `errno` is already mapped to
    /// the Darwin value.
    Host { call: &'static str, errno: i32 },
}

impl LoopbackError {
    pub fn errno(&self) -> i32 {
        match self {
            Self::BadFd(_) => EBADF,
            Self::Unsupported { .. } => EOPNOTSUPP,
            Self::InvalidArgument { .. } | Self::NotListening(_) => EINVAL,
            Self::NotConnected(_) => 57, // ENOTCONN
            Self::WouldBlock { .. } => EAGAIN,
            Self::Host { errno, .. } => *errno,
        }
    }
}

impl fmt::Display for LoopbackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadFd(fd) => write!(f, "unknown socket fd {fd}"),
            Self::Unsupported { call, reason } => {
                write!(f, "{call} not supported: {reason}")
            }
            Self::InvalidArgument { call, reason } => {
                write!(f, "invalid argument to {call}: {reason}")
            }
            Self::NotListening(fd) => write!(f, "socket {fd} is not listening"),
            Self::NotConnected(fd) => write!(f, "socket {fd} is not connected"),
            Self::WouldBlock { call } => write!(f, "{call} would block"),
            Self::Host { call, errno } => {
                write!(f, "host {call} failed with errno {errno}")
            }
        }
    }
}

impl std::error::Error for LoopbackError {}

type Result<T> = std::result::Result<T, LoopbackError>;

/// Status flags modeled per socket. An accepted socket
/// inherits all three from its listener.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SocketStatusFlags {
    pub nonblocking: bool,
    pub no_sigpipe: bool,
    pub close_on_exec: bool,
}

/// The peer address `accept` reports: Darwin family plus the
/// host socket address, with the Darwin `sockaddr` encoding
/// for the future syscall dispatch to copy into guest memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerAddr {
    pub family: i32,
    pub addr: SocketAddr,
}

impl PeerAddr {
    fn from_socket_addr(addr: SocketAddr) -> Self {
        let family = match addr {
            SocketAddr::V4(_) => AF_INET,
            SocketAddr::V6(_) => AF_INET6,
        };
        Self { family, addr }
    }

    /// Darwin `sockaddr_in` (16 bytes) or `sockaddr_in6`
    /// (28 bytes): length byte, family byte, port and address
    /// in network order.
    pub fn sockaddr_bytes(&self) -> Vec<u8> {
        match self.addr {
            SocketAddr::V4(v4) => {
                let mut out = vec![0u8; 16];
                out[0] = 16;
                out[1] = AF_INET as u8;
                out[2..4].copy_from_slice(&v4.port().to_be_bytes());
                out[4..8].copy_from_slice(&v4.ip().octets());
                out
            }
            SocketAddr::V6(v6) => {
                let mut out = vec![0u8; 28];
                out[0] = 28;
                out[1] = AF_INET6 as u8;
                out[2..4].copy_from_slice(&v6.port().to_be_bytes());
                out[8..24].copy_from_slice(&v6.ip().octets());
                out[24..28].copy_from_slice(&v6.scope_id().to_be_bytes());
                out
            }
        }
    }
}

enum HostSocket {
    /// Created and bound by guest `socket`/`bind`, but no host
    /// socket exists until a gated `listen` succeeds.
    Unbound,
    Listening(TcpListener),
    Connected(TcpStream),
}

struct LoopbackSocket {
    domain: i32,
    type_: i32,
    bound: Option<SocketAddr>,
    flags: SocketStatusFlags,
    host: HostSocket,
}

/// Guest-facing table of real loopback TCP listeners and their
/// accepted connections. Fds start at 100, matching the mock
/// table, so they never collide with stdio; syscall dispatch
/// will allocate from the guest fd table when it routes here.
#[derive(Default)]
pub struct LoopbackTable {
    sockets: HashMap<i32, LoopbackSocket>,
    next_fd: i32,
}

impl LoopbackTable {
    pub fn new() -> Self {
        Self {
            sockets: HashMap::new(),
            next_fd: 100,
        }
    }

    fn alloc_fd(&mut self) -> i32 {
        let fd = self.next_fd;
        self.next_fd += 1;
        fd
    }

    fn get(&self, fd: i32) -> Result<&LoopbackSocket> {
        self.sockets.get(&fd).ok_or(LoopbackError::BadFd(fd))
    }

    fn get_mut(&mut self, fd: i32) -> Result<&mut LoopbackSocket> {
        self.sockets.get_mut(&fd).ok_or(LoopbackError::BadFd(fd))
    }

    /// `socket(domain, type, 0)`: record only; no host socket
    /// is created here.
    pub fn socket(&mut self, domain: i32, type_: i32) -> Result<i32> {
        if !matches!(domain, AF_UNIX | AF_INET | AF_INET6) {
            return Err(LoopbackError::InvalidArgument {
                call: "socket",
                reason: "unsupported address family",
            });
        }
        if !matches!(type_, SOCK_STREAM | SOCK_DGRAM) {
            return Err(LoopbackError::InvalidArgument {
                call: "socket",
                reason: "unsupported socket type",
            });
        }
        let fd = self.alloc_fd();
        self.sockets.insert(
            fd,
            LoopbackSocket {
                domain,
                type_,
                bound: None,
                flags: SocketStatusFlags::default(),
                host: HostSocket::Unbound,
            },
        );
        Ok(fd)
    }

    /// `bind(fd, addr)`: record the address. The loopback gate
    /// is enforced at `listen`, so a wildcard or non-loopback
    /// bind is recorded here and refused there, and no host
    /// socket ever binds a non-loopback address. A family
    /// mismatch is refused here, as the real call does.
    pub fn bind(&mut self, fd: i32, addr: SocketAddr) -> Result<()> {
        let sock = self.get_mut(fd)?;
        let family_ok = matches!(
            (sock.domain, addr),
            (AF_INET, SocketAddr::V4(_)) | (AF_INET6, SocketAddr::V6(_))
        );
        if !family_ok {
            return Err(LoopbackError::Host {
                call: "bind",
                errno: EAFNOSUPPORT,
            });
        }
        if sock.bound.is_some() || !matches!(sock.host, HostSocket::Unbound) {
            return Err(LoopbackError::InvalidArgument {
                call: "bind",
                reason: "socket is already bound",
            });
        }
        sock.bound = Some(addr);
        Ok(())
    }

    /// `listen(fd, backlog)`: the gate. Only a stream
    /// `AF_INET`/`AF_INET6` socket bound to a loopback address
    /// may listen; everything else is `EOPNOTSUPP` and creates
    /// no host socket. Backlog is clamped to `1..=SOMAXCONN`
    /// and passed to the host `listen`.
    pub fn listen(&mut self, fd: i32, backlog: i32) -> Result<()> {
        let (bound, nonblocking) = {
            let sock = self.get(fd)?;
            if matches!(sock.host, HostSocket::Listening(_)) {
                // Re-listen updates the backlog on the live
                // host listener, as the real call allows.
                let listener = match &sock.host {
                    HostSocket::Listening(l) => l,
                    _ => unreachable!(),
                };
                return host_listen(listener, backlog);
            }
            if sock.domain == AF_UNIX {
                return Err(unsupported("listen", "local sockets cannot listen"));
            }
            if sock.type_ != SOCK_STREAM {
                return Err(unsupported("listen", "only stream sockets can listen"));
            }
            let bound = match sock.bound {
                None => {
                    return Err(unsupported(
                        "listen",
                        "unbound socket would listen on every interface",
                    ))
                }
                Some(addr) => addr,
            };
            if !bound.ip().is_loopback() {
                return Err(unsupported(
                    "listen",
                    "only loopback-bound sockets can listen",
                ));
            }
            (bound, sock.flags.nonblocking)
        };
        let listener = host_bind_listen(bound, backlog)?;
        listener
            .set_nonblocking(nonblocking)
            .map_err(|e| host_err("listen", &e))?;
        let sock = self.get_mut(fd)?;
        sock.host = HostSocket::Listening(listener);
        Ok(())
    }

    /// `accept(fd)`: a new fd distinct from the listener, the
    /// peer sockaddr, and status flags inherited from the
    /// listener.
    pub fn accept(&mut self, fd: i32) -> Result<(i32, PeerAddr)> {
        let (stream, peer, flags) = {
            let sock = self.get(fd)?;
            let listener = match &sock.host {
                HostSocket::Listening(l) => l,
                _ => return Err(LoopbackError::NotListening(fd)),
            };
            let (stream, peer) = listener.accept().map_err(|e| io_err("accept", &e))?;
            (stream, peer, sock.flags)
        };
        stream
            .set_nonblocking(flags.nonblocking)
            .map_err(|e| host_err("accept", &e))?;
        apply_no_sigpipe(&stream, flags.no_sigpipe);
        let new_fd = self.alloc_fd();
        self.sockets.insert(
            new_fd,
            LoopbackSocket {
                domain: if peer.is_ipv4() { AF_INET } else { AF_INET6 },
                type_: SOCK_STREAM,
                bound: stream.local_addr().ok(),
                flags,
                host: HostSocket::Connected(stream),
            },
        );
        Ok((new_fd, PeerAddr::from_socket_addr(peer)))
    }

    /// `read(fd, buf, count)`: `count` is the guest's requested
    /// byte count and must fit the buffer. Above `i32::MAX` is
    /// `EINVAL`; above 1 MiB the copy runs in bounded chunks
    /// until the count is satisfied or EOF, returning the
    /// total (0 at EOF). At or below 1 MiB this is one host
    /// read and may return short.
    pub fn read(&mut self, fd: i32, buf: &mut [u8], count: u64) -> Result<usize> {
        if count > i32::MAX as u64 {
            return Err(LoopbackError::InvalidArgument {
                call: "read",
                reason: "count exceeds i32::MAX",
            });
        }
        if count as usize > buf.len() {
            return Err(LoopbackError::InvalidArgument {
                call: "read",
                reason: "buffer smaller than count",
            });
        }
        let sock = self.get_mut(fd)?;
        let stream = match &mut sock.host {
            HostSocket::Connected(s) => s,
            _ => return Err(LoopbackError::NotConnected(fd)),
        };
        let want = count as usize;
        if count <= CHUNKED_READ_THRESHOLD {
            return match stream.read(&mut buf[..want]) {
                Ok(n) => Ok(n),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => stream
                    .read(&mut buf[..want])
                    .map_err(|e| io_err("read", &e)),
                Err(e) => Err(io_err("read", &e)),
            };
        }
        let mut total = 0usize;
        while total < want {
            let end = (total + READ_CHUNK).min(want);
            match stream.read(&mut buf[total..end]) {
                Ok(0) => break, // EOF: return what we have.
                Ok(n) => total += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if total > 0 {
                        break;
                    }
                    return Err(LoopbackError::WouldBlock { call: "read" });
                }
                Err(e) => {
                    if total > 0 {
                        break;
                    }
                    return Err(io_err("read", &e));
                }
            }
        }
        Ok(total)
    }

    /// `write(fd, data)`: one host write; may return short.
    pub fn write(&mut self, fd: i32, data: &[u8]) -> Result<usize> {
        let sock = self.get_mut(fd)?;
        let no_sigpipe = sock.flags.no_sigpipe;
        let stream = match &mut sock.host {
            HostSocket::Connected(s) => s,
            _ => return Err(LoopbackError::NotConnected(fd)),
        };
        write_stream(stream, data, no_sigpipe)
    }

    /// `shutdown(fd, how)`: 0 read, 1 write, 2 both.
    pub fn shutdown(&mut self, fd: i32, how: i32) -> Result<()> {
        let sock = self.get(fd)?;
        let stream = match &sock.host {
            HostSocket::Connected(s) => s,
            _ => return Err(LoopbackError::NotConnected(fd)),
        };
        let how = match how {
            0 => Shutdown::Read,
            1 => Shutdown::Write,
            2 => Shutdown::Both,
            _ => {
                return Err(LoopbackError::InvalidArgument {
                    call: "shutdown",
                    reason: "unknown how",
                })
            }
        };
        stream.shutdown(how).map_err(|e| host_err("shutdown", &e))
    }

    /// `close(fd)`: drop the socket and its host counterpart.
    pub fn close(&mut self, fd: i32) -> Result<()> {
        self.sockets
            .remove(&fd)
            .map(|_| ())
            .ok_or(LoopbackError::BadFd(fd))
    }

    /// `getsockname(fd)`: the bound address, with the real
    /// ephemeral port once listening.
    pub fn local_addr(&self, fd: i32) -> Result<Option<SocketAddr>> {
        let sock = self.get(fd)?;
        Ok(match &sock.host {
            HostSocket::Listening(l) => l.local_addr().ok().or(sock.bound),
            HostSocket::Connected(s) => s.local_addr().ok().or(sock.bound),
            HostSocket::Unbound => sock.bound,
        })
    }

    pub fn is_listening(&self, fd: i32) -> bool {
        matches!(
            self.sockets.get(&fd).map(|s| &s.host),
            Some(HostSocket::Listening(_))
        )
    }

    pub fn flags(&self, fd: i32) -> Result<SocketStatusFlags> {
        Ok(self.get(fd)?.flags)
    }

    /// `fcntl(F_SETFL)` shape: set the modeled status flags.
    /// `nonblocking` applies to a live host socket at once.
    pub fn set_flags(&mut self, fd: i32, flags: SocketStatusFlags) -> Result<()> {
        let sock = self.get_mut(fd)?;
        sock.flags = flags;
        match &sock.host {
            HostSocket::Listening(l) => l
                .set_nonblocking(flags.nonblocking)
                .map_err(|e| host_err("fcntl", &e)),
            HostSocket::Connected(s) => {
                apply_no_sigpipe(s, flags.no_sigpipe);
                s.set_nonblocking(flags.nonblocking)
                    .map_err(|e| host_err("fcntl", &e))
            }
            HostSocket::Unbound => Ok(()),
        }
    }

    pub fn set_nonblocking(&mut self, fd: i32, on: bool) -> Result<()> {
        let mut flags = self.flags(fd)?;
        flags.nonblocking = on;
        self.set_flags(fd, flags)
    }
}

fn unsupported(call: &'static str, reason: &'static str) -> LoopbackError {
    LoopbackError::Unsupported { call, reason }
}

/// Map a host errno to the Darwin value a guest expects.
/// Linux/Android numbers differ for the socket errors that
/// matter here; on Apple hosts they already are Darwin's.
fn darwin_errno(host: i32) -> i32 {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        match host {
            11 => EAGAIN, // EAGAIN/EWOULDBLOCK
            32 => 32,     // EPIPE
            98 => 48,     // EADDRINUSE
            99 => 49,     // EADDRNOTAVAIL
            103 => 53,    // ECONNABORTED
            104 => 54,    // ECONNRESET
            106 => 56,    // EISCONN
            107 => 57,    // ENOTCONN
            110 => 60,    // ETIMEDOUT
            111 => 61,    // ECONNREFUSED
            other => other,
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        host
    }
}

fn host_err(call: &'static str, e: &io::Error) -> LoopbackError {
    LoopbackError::Host {
        call,
        errno: darwin_errno(e.raw_os_error().unwrap_or(-1)),
    }
}

fn io_err(call: &'static str, e: &io::Error) -> LoopbackError {
    if e.kind() == io::ErrorKind::WouldBlock {
        LoopbackError::WouldBlock { call }
    } else {
        host_err(call, e)
    }
}

fn clamp_backlog(backlog: i32) -> i32 {
    backlog.clamp(1, MAX_BACKLOG)
}

/// Create the host socket, bind it to the (already gated)
/// loopback address, and listen with the clamped backlog.
/// Done through libc because `TcpListener::bind` does not let
/// the caller choose the backlog.
fn host_bind_listen(addr: SocketAddr, backlog: i32) -> Result<TcpListener> {
    debug_assert!(addr.ip().is_loopback());
    let domain = match addr {
        SocketAddr::V4(_) => libc::AF_INET,
        SocketAddr::V6(_) => libc::AF_INET6,
    };
    let raw = unsafe { libc::socket(domain, libc::SOCK_STREAM, 0) };
    if raw < 0 {
        return Err(host_err("socket", &io::Error::last_os_error()));
    }
    let bind_result = unsafe {
        match addr {
            SocketAddr::V4(v4) => {
                let mut sin: libc::sockaddr_in = std::mem::zeroed();
                #[cfg(any(
                    target_os = "macos",
                    target_os = "ios",
                    target_os = "tvos",
                    target_os = "watchos"
                ))]
                {
                    sin.sin_len = std::mem::size_of::<libc::sockaddr_in>() as u8;
                }
                sin.sin_family = libc::AF_INET as libc::sa_family_t;
                sin.sin_port = v4.port().to_be();
                sin.sin_addr = libc::in_addr {
                    s_addr: u32::from_ne_bytes(v4.ip().octets()),
                };
                libc::bind(
                    raw,
                    &sin as *const libc::sockaddr_in as *const libc::sockaddr,
                    std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
                )
            }
            SocketAddr::V6(v6) => {
                let mut sin6: libc::sockaddr_in6 = std::mem::zeroed();
                #[cfg(any(
                    target_os = "macos",
                    target_os = "ios",
                    target_os = "tvos",
                    target_os = "watchos"
                ))]
                {
                    sin6.sin6_len = std::mem::size_of::<libc::sockaddr_in6>() as u8;
                }
                sin6.sin6_family = libc::AF_INET6 as libc::sa_family_t;
                sin6.sin6_port = v6.port().to_be();
                sin6.sin6_addr = libc::in6_addr {
                    s6_addr: v6.ip().octets(),
                };
                sin6.sin6_scope_id = v6.scope_id();
                libc::bind(
                    raw,
                    &sin6 as *const libc::sockaddr_in6 as *const libc::sockaddr,
                    std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
                )
            }
        }
    };
    if bind_result != 0 {
        let err = host_err("bind", &io::Error::last_os_error());
        unsafe { libc::close(raw) };
        return Err(err);
    }
    if unsafe { libc::listen(raw, clamp_backlog(backlog)) } != 0 {
        let err = host_err("listen", &io::Error::last_os_error());
        unsafe { libc::close(raw) };
        return Err(err);
    }
    Ok(unsafe { TcpListener::from_raw_fd(raw) })
}

fn host_listen(listener: &TcpListener, backlog: i32) -> Result<()> {
    use std::os::fd::AsRawFd;
    if unsafe { libc::listen(listener.as_raw_fd(), clamp_backlog(backlog)) } != 0 {
        return Err(host_err("listen", &io::Error::last_os_error()));
    }
    Ok(())
}

/// `SO_NOSIGPIPE` exists on Apple hosts; elsewhere the flag is
/// honored at write time with `MSG_NOSIGNAL` where available.
fn apply_no_sigpipe(stream: &TcpStream, on: bool) {
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "tvos",
        target_os = "watchos"
    ))]
    {
        use std::os::fd::AsRawFd;
        let value: libc::c_int = if on { 1 } else { 0 };
        unsafe {
            libc::setsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_NOSIGPIPE,
                &value as *const libc::c_int as *const libc::c_void,
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "tvos",
        target_os = "watchos"
    )))]
    {
        let _ = (stream, on);
    }
}

fn write_stream(stream: &mut TcpStream, data: &[u8], no_sigpipe: bool) -> Result<usize> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if no_sigpipe {
        use std::os::fd::AsRawFd;
        let n = unsafe {
            libc::send(
                stream.as_raw_fd(),
                data.as_ptr() as *const libc::c_void,
                data.len(),
                libc::MSG_NOSIGNAL,
            )
        };
        if n < 0 {
            return Err(io_err("write", &io::Error::last_os_error()));
        }
        return Ok(n as usize);
    }
    let _ = no_sigpipe;
    stream.write(data).map_err(|e| io_err("write", &e))
}

/// True when `ip` may be listened on: loopback only. Kept as a
/// named predicate so the gate has one definition.
pub fn listenable_ip(ip: IpAddr) -> bool {
    ip.is_loopback()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn loopback_listener(table: &mut LoopbackTable) -> (i32, SocketAddr) {
        let fd = table.socket(AF_INET, SOCK_STREAM).unwrap();
        table
            .bind(fd, SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .unwrap();
        table.listen(fd, 16).unwrap();
        let addr = table.local_addr(fd).unwrap().unwrap();
        assert!(addr.ip().is_loopback());
        assert_ne!(addr.port(), 0, "ephemeral port assigned");
        (fd, addr)
    }

    #[test]
    fn loopback_round_trip_exact_bytes() {
        let mut table = LoopbackTable::new();
        let (listener, addr) = loopback_listener(&mut table);
        assert!(table.is_listening(listener));

        let mut client = TcpStream::connect(addr).unwrap();
        let client_addr = client.local_addr().unwrap();
        let (accepted, peer) = table.accept(listener).unwrap();
        assert_ne!(accepted, listener);

        client.write_all(b"ping from host").unwrap();
        let mut buf = [0u8; 64];
        let n = table.read(accepted, &mut buf, 64).unwrap();
        assert_eq!(&buf[..n], b"ping from host");

        let written = table.write(accepted, b"pong from guest").unwrap();
        assert_eq!(written, 15);
        let mut reply = [0u8; 64];
        let n = client.read(&mut reply).unwrap();
        assert_eq!(&reply[..n], b"pong from guest");

        // Peer sockaddr: family, address, and port all match
        // the host client's own local address.
        assert_eq!(peer.family, AF_INET);
        assert_eq!(peer.addr, client_addr);
        let bytes = peer.sockaddr_bytes();
        assert_eq!(bytes.len(), 16);
        assert_eq!(bytes[0], 16);
        assert_eq!(bytes[1], AF_INET as u8);
        assert_eq!(u16::from_be_bytes([bytes[2], bytes[3]]), client_addr.port());
        assert_eq!(&bytes[4..8], &[127, 0, 0, 1]);
    }

    #[test]
    fn wildcard_and_unbound_listen_refused() {
        let mut table = LoopbackTable::new();

        // Unbound: would listen on every interface.
        let unbound = table.socket(AF_INET, SOCK_STREAM).unwrap();
        let err = table.listen(unbound, 16).unwrap_err();
        assert!(matches!(err, LoopbackError::Unsupported { .. }));
        assert_eq!(err.errno(), EOPNOTSUPP);
        assert!(!table.is_listening(unbound));

        // Wildcard bind, both families.
        for (domain, addr) in [
            (AF_INET, SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))),
            (AF_INET6, SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))),
        ] {
            let fd = table.socket(domain, SOCK_STREAM).unwrap();
            table.bind(fd, addr).unwrap();
            let err = table.listen(fd, 16).unwrap_err();
            assert!(matches!(err, LoopbackError::Unsupported { .. }));
            assert_eq!(err.errno(), EOPNOTSUPP);
            assert!(!table.is_listening(fd));
        }
    }

    #[test]
    fn non_loopback_datagram_and_unix_listen_refused() {
        let mut table = LoopbackTable::new();

        // Non-loopback bind (TEST-NET-3, never actually bound
        // on the host: the gate fires before any host socket).
        let fd = table.socket(AF_INET, SOCK_STREAM).unwrap();
        table
            .bind(fd, SocketAddr::from((Ipv4Addr::new(203, 0, 113, 7), 0)))
            .unwrap();
        let err = table.listen(fd, 16).unwrap_err();
        assert!(matches!(err, LoopbackError::Unsupported { .. }));
        assert_eq!(err.errno(), EOPNOTSUPP);

        // Datagram, even bound to loopback.
        let dgram = table.socket(AF_INET, SOCK_DGRAM).unwrap();
        table
            .bind(dgram, SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .unwrap();
        let err = table.listen(dgram, 16).unwrap_err();
        assert!(matches!(err, LoopbackError::Unsupported { .. }));
        assert_eq!(err.errno(), EOPNOTSUPP);

        // Local socket.
        let unix = table.socket(AF_UNIX, SOCK_STREAM).unwrap();
        let err = table.listen(unix, 16).unwrap_err();
        assert!(matches!(err, LoopbackError::Unsupported { .. }));
        assert_eq!(err.errno(), EOPNOTSUPP);
    }

    #[test]
    fn accept_fd_distinct_and_flags_inherited() {
        let mut table = LoopbackTable::new();
        let listener = table.socket(AF_INET, SOCK_STREAM).unwrap();
        table
            .bind(listener, SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .unwrap();
        let flags = SocketStatusFlags {
            nonblocking: false,
            no_sigpipe: true,
            close_on_exec: true,
        };
        table.set_flags(listener, flags).unwrap();
        table.listen(listener, 4).unwrap();
        let addr = table.local_addr(listener).unwrap().unwrap();

        let client1 = TcpStream::connect(addr).unwrap();
        let (accepted1, peer1) = table.accept(listener).unwrap();
        let client2 = TcpStream::connect(addr).unwrap();
        let (accepted2, peer2) = table.accept(listener).unwrap();

        // Every fd distinct: listener, both accepted.
        assert_ne!(accepted1, listener);
        assert_ne!(accepted2, listener);
        assert_ne!(accepted1, accepted2);
        assert_eq!(peer1.addr, client1.local_addr().unwrap());
        assert_eq!(peer2.addr, client2.local_addr().unwrap());
        assert_ne!(peer1.addr.port(), peer2.addr.port());

        // Accepted sockets inherit the listener's status flags.
        assert_eq!(table.flags(accepted1).unwrap(), flags);
        assert_eq!(table.flags(accepted2).unwrap(), flags);
    }

    #[test]
    fn nonblocking_listener_accept_would_block() {
        let mut table = LoopbackTable::new();
        let (listener, _addr) = loopback_listener(&mut table);
        table.set_nonblocking(listener, true).unwrap();
        let err = table.accept(listener).unwrap_err();
        assert_eq!(err, LoopbackError::WouldBlock { call: "accept" });
        assert_eq!(err.errno(), EAGAIN);
    }

    #[test]
    fn chunked_read_two_mib_one_call_and_oversize_einval() {
        let mut table = LoopbackTable::new();
        let (listener, addr) = loopback_listener(&mut table);

        let payload: Vec<u8> = (0..2 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
        let writer_payload = payload.clone();
        let writer = std::thread::spawn(move || {
            let mut client = TcpStream::connect(addr).unwrap();
            client.write_all(&writer_payload).unwrap();
            client.shutdown(Shutdown::Write).unwrap();
            client
        });
        let (accepted, _peer) = table.accept(listener).unwrap();

        // One call, count above the 1 MiB threshold: all
        // 2 MiB arrive, exact bytes.
        let mut buf = vec![0u8; payload.len() + 16];
        let n = table
            .read(accepted, &mut buf, (payload.len() + 16) as u64)
            .unwrap();
        assert_eq!(n, payload.len());
        assert_eq!(&buf[..n], payload.as_slice());

        // Next read is EOF: exactly 0.
        let count = buf.len() as u64;
        let n = table.read(accepted, &mut buf, count).unwrap();
        assert_eq!(n, 0);

        // Count above i32::MAX is EINVAL, checked before any
        // host read (the buffer need not be that large).
        let err = table
            .read(accepted, &mut buf, i32::MAX as u64 + 1)
            .unwrap_err();
        assert!(matches!(err, LoopbackError::InvalidArgument { .. }));
        assert_eq!(err.errno(), EINVAL);

        let _client = writer.join().unwrap();
    }

    #[test]
    fn chunked_read_partial_then_eof_returns_total() {
        let mut table = LoopbackTable::new();
        let (listener, addr) = loopback_listener(&mut table);
        let mut client = TcpStream::connect(addr).unwrap();
        let (accepted, _peer) = table.accept(listener).unwrap();
        client.write_all(&[7u8; 100]).unwrap();
        client.shutdown(Shutdown::Write).unwrap();

        // Count far above what arrives: partial total, exact.
        let mut buf = vec![0u8; 2 * 1024 * 1024];
        let count = buf.len() as u64;
        let n = table.read(accepted, &mut buf, count).unwrap();
        assert_eq!(n, 100);
        assert!(buf[..100].iter().all(|b| *b == 7));
    }

    #[test]
    fn ipv6_loopback_listen_round_trip() {
        let mut table = LoopbackTable::new();
        let listener = table.socket(AF_INET6, SOCK_STREAM).unwrap();
        table
            .bind(listener, SocketAddr::from((Ipv6Addr::LOCALHOST, 0)))
            .unwrap();
        table.listen(listener, 4).unwrap();
        let addr = table.local_addr(listener).unwrap().unwrap();
        assert!(addr.is_ipv6());
        assert!(addr.ip().is_loopback());

        let mut client = TcpStream::connect(addr).unwrap();
        let (accepted, peer) = table.accept(listener).unwrap();
        assert_eq!(peer.family, AF_INET6);
        assert_eq!(peer.sockaddr_bytes().len(), 28);
        client.write_all(b"v6").unwrap();
        let mut buf = [0u8; 8];
        let n = table.read(accepted, &mut buf, 8).unwrap();
        assert_eq!(&buf[..n], b"v6");
    }

    #[test]
    fn backlog_clamped_and_relisten_ok() {
        assert_eq!(clamp_backlog(-5), 1);
        assert_eq!(clamp_backlog(0), 1);
        assert_eq!(clamp_backlog(16), 16);
        assert_eq!(clamp_backlog(100_000), MAX_BACKLOG);

        let mut table = LoopbackTable::new();
        let (listener, _addr) = loopback_listener(&mut table);
        table.listen(listener, 2).unwrap();
        assert!(table.is_listening(listener));
    }

    #[test]
    fn typed_errors_for_bad_fd_and_family_mismatch() {
        let mut table = LoopbackTable::new();
        assert_eq!(table.listen(999, 1), Err(LoopbackError::BadFd(999)));
        assert_eq!(table.accept(999), Err(LoopbackError::BadFd(999)));

        let fd = table.socket(AF_INET, SOCK_STREAM).unwrap();
        let err = table
            .bind(fd, SocketAddr::from((Ipv6Addr::LOCALHOST, 0)))
            .unwrap_err();
        assert_eq!(err.errno(), EAFNOSUPPORT);

        // Accept before listen is EINVAL-shaped, read on a
        // listener is ENOTCONN-shaped.
        assert_eq!(table.accept(fd), Err(LoopbackError::NotListening(fd)));
        let (listener, _addr) = loopback_listener(&mut table);
        let mut buf = [0u8; 4];
        assert_eq!(
            table.read(listener, &mut buf, 4),
            Err(LoopbackError::NotConnected(listener))
        );
    }
}
