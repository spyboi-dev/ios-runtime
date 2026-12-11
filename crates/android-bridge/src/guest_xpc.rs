//! Multi-process guest + XPC slice.
//!
//! A second guest process (an XPC service) runs real guest
//! code in a helper process and talks to the main guest
//! process over a socketpair with length-prefixed frames.
//! Design: docs/reference/multi-process.md.
//!
//! One multiplexed C function, `_IOSGuestXPCBridge`, at
//! bridge index 668 (a free gap in the libSystem range;
//! routed before the libSystem range check). Ops:
//!   1 prewarm:  x1 name ptr, x2 name len -> 1 spawned/ready
//!   2 connect:  x1 name ptr, x2 name len -> connection id
//!   3 call:     x1 conn, x2 sel ptr, x3 sel len,
//!               x4..x7 args, x8 argc -> integer result
//!   4 call_str: x1 conn, x2 sel ptr, x3 sel len,
//!               x4 buf, x5 cap, x6..x7 args -> bytes written
//!   5 proxy:    x1 conn, x2 proxy object addr -> 1
//!   6 listen:   x1 exported object addr -> 1
//!   7 serve:    blocks serving requests until EOF -> count
//!   8 pid:      -> this process's pid (service evidence)
//!
//! The proxy object (guest class IOSXPCProxy) carries no
//! protocol IMPs: dispatch_call routes its messages here,
//! the request crosses the channel, and the reply returns
//! as the message result (or invokes the trailing reply
//! block for `withReply:` selectors).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::io::FromRawFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

use objc_runtime::bridge::{BridgeError, MsgSendArgs, MsgSendResult};
use objc_runtime::direct::{BridgeCore, DirectGate, MsgCall};

use crate::hle_dispatch::{dispatch_call, HleState};

pub const XPC_BRIDGE: u32 = 668;

pub fn xpc_fn_for_symbol(symbol: &str) -> Option<u32> {
    match symbol {
        "_IOSGuestXPCBridge" => Some(XPC_BRIDGE),
        _ => None,
    }
}

/// One live client connection to a service helper. Port
/// names are per-process: the service port is name 1 (the
/// client holds its send right; the helper holds the
/// receive right), reply ports are allocated per call.
pub struct XpcConn {
    stream: UnixStream,
    /// Life line to the helper: held for the connection's
    /// lifetime. Dropping the connection (or this process
    /// dying) closes the write end and the helper stops,
    /// even mid-guest-work. See `crate::lifeline`.
    #[allow(dead_code)]
    life: crate::lifeline::LifePipe,
    child_pid: u32,
    service_port: u32,
    next_reply_port: u32,
    seqno: u32,
}

/// XPC state behind one guest session.
#[derive(Default)]
pub struct XpcState {
    conns: HashMap<u64, XpcConn>,
    /// Service name -> connection id (one helper per name).
    by_name: HashMap<String, u64>,
    next_conn: u64,
    /// Proxy guest address -> connection id.
    proxies: HashMap<u64, u64>,
    /// Service side: exported object (addr, class).
    exported: Option<(u64, String)>,
    /// Service side: reply-block addresses handed to the
    /// exported object; invoking one captures the reply.
    reply_blocks: std::collections::HashSet<u64>,
    /// Service side: value captured by a reply block for
    /// the request being served.
    pending_reply: Option<u64>,
}

/// Service registry: name -> (service IPA, system image dir).
static SERVICES: Mutex<Option<HashMap<String, (PathBuf, Option<PathBuf>)>>> = Mutex::new(None);

/// Stream handed to a helper process before its session
/// launches; the serve op takes it.
static PENDING_STREAM: Mutex<Option<UnixStream>> = Mutex::new(None);

/// Round-trip samples (microseconds) for latency reporting.
static LATENCY_US: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// Spawn-to-ready time of the most recent helper, ms.
static SPAWN_READY_MS: Mutex<Option<u64>> = Mutex::new(None);

/// Register an XPC service the manager can spawn.
pub fn register_xpc_service(name: &str, ipa: PathBuf, system_root: Option<PathBuf>) {
    let mut guard = SERVICES.lock().unwrap();
    let map = guard.get_or_insert_with(HashMap::new);
    map.insert(name.to_string(), (ipa, system_root));
}

fn service_entry(name: &str) -> Option<(PathBuf, Option<PathBuf>)> {
    let mut guard = SERVICES.lock().unwrap();
    let map = guard.get_or_insert_with(|| {
        let mut map = HashMap::new();
        if let Ok(manifest) = std::env::var("IOS_RUNTIME_XPC_SERVICES") {
            if let Ok(text) = std::fs::read_to_string(&manifest) {
                for line in text.lines() {
                    if let Some((name, path)) = line.split_once('=') {
                        map.insert(
                            name.trim().to_string(),
                            (PathBuf::from(path.trim()), None),
                        );
                    }
                }
            }
        }
        map
    });
    map.get(name).cloned()
}

/// Round-trip latency samples in microseconds.
pub fn latency_samples_us() -> Vec<u64> {
    LATENCY_US.lock().unwrap().clone()
}

/// Spawn-to-ready time of the most recent helper spawn.
pub fn spawn_ready_ms() -> Option<u64> {
    *SPAWN_READY_MS.lock().unwrap()
}

/// Median and p95 of the latency samples, microseconds.
pub fn latency_median_p95_us() -> (u64, u64) {
    let mut samples = latency_samples_us();
    if samples.is_empty() {
        return (0, 0);
    }
    samples.sort_unstable();
    let median = samples[samples.len() / 2];
    let p95 = samples[((samples.len() as f64 * 0.95) as usize).min(samples.len() - 1)];
    (median, p95)
}

// ---- wire frames ----

fn write_frame(stream: &mut UnixStream, payload: &[u8]) -> std::io::Result<()> {
    let len = (payload.len() as u32).to_le_bytes();
    stream.write_all(&len)?;
    stream.write_all(payload)?;
    stream.flush()
}

fn read_frame(stream: &mut UnixStream) -> Option<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf).ok()?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > (1 << 20) {
        return None;
    }
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).ok()?;
    Some(payload)
}

// ---- Mach-shaped messages ----
//
// Port model (semantics per iDroid's ikernel IPC, written
// from behavior): a port has one receive-right holder and
// counted send rights; replies travel on a per-call reply
// port whose send-once right the request carries. A message
// header names the destination port, the reply port, a
// routine id (MIG: reply id = request id + 100), the
// port's sequence number, and the sender pid stamped at
// send time. Out-of-line bytes (string arguments and
// results) travel as descriptors after the header, the
// way MIG carries OOL data. When the receive right dies
// (helper exit), queued messages are destroyed and sends
// fail with a dead-name error.

const HDR_LEN: usize = 32;
const DESC_OOL_BYTES: u8 = 1;
const RIGHT_SEND_ONCE: u8 = 18;

struct MachHeader {
    bits: u32,
    dest_port: u32,
    reply_port: u32,
    msg_id: u32,
    seqno: u32,
    sender_pid: u32,
}

fn routine_id(selector: &str) -> u32 {
    // Stable per-selector routine number (MIG subsystem
    // base 1000); the selector name also travels in the
    // body for the slice's dynamic dispatch.
    let mut hash = 2166136261u32;
    for byte in selector.bytes() {
        hash ^= byte as u32;
        hash = hash.wrapping_mul(16777619);
    }
    1000 + (hash & 0xFFF)
}

fn write_header(out: &mut Vec<u8>, header: &MachHeader) {
    out.extend_from_slice(&header.bits.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // size, patched by caller if needed
    out.extend_from_slice(&header.dest_port.to_le_bytes());
    out.extend_from_slice(&header.reply_port.to_le_bytes());
    out.extend_from_slice(&header.msg_id.to_le_bytes());
    out.extend_from_slice(&header.seqno.to_le_bytes());
    out.extend_from_slice(&header.sender_pid.to_le_bytes());
    out.extend_from_slice(&(RIGHT_SEND_ONCE as u32).to_le_bytes());
}

fn read_header(payload: &[u8]) -> Option<MachHeader> {
    if payload.len() < HDR_LEN {
        return None;
    }
    let word = |off: usize| u32::from_le_bytes(payload[off..off + 4].try_into().unwrap());
    Some(MachHeader {
        bits: word(0),
        dest_port: word(8),
        reply_port: word(12),
        msg_id: word(16),
        seqno: word(20),
        sender_pid: word(24),
    })
}

fn encode_request(
    dest_port: u32,
    reply_port: u32,
    seqno: u32,
    selector: &str,
    args: &[u64],
    ool: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(HDR_LEN + 16 + selector.len() + args.len() * 8 + ool.len());
    write_header(
        &mut out,
        &MachHeader {
            bits: if ool.is_empty() { 0 } else { 1 },
            dest_port,
            reply_port,
            msg_id: routine_id(selector),
            seqno,
            sender_pid: std::process::id(),
        },
    );
    // Descriptors.
    let ndesc: u32 = if ool.is_empty() { 0 } else { 1 };
    out.extend_from_slice(&ndesc.to_le_bytes());
    if ndesc == 1 {
        out.push(DESC_OOL_BYTES);
        out.push(0); // right: none (data descriptor)
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(ool.len() as u32).to_le_bytes());
        out.extend_from_slice(ool);
    }
    // Body: selector name, then integer arguments.
    out.extend_from_slice(&(selector.len() as u16).to_le_bytes());
    out.extend_from_slice(selector.as_bytes());
    out.push(args.len() as u8);
    for arg in args {
        out.extend_from_slice(&arg.to_le_bytes());
    }
    out
}

struct DecodedRequest {
    header: MachHeader,
    selector: String,
    args: Vec<u64>,
    ool: Vec<u8>,
}

fn decode_request(payload: &[u8]) -> Option<DecodedRequest> {
    let header = read_header(payload)?;
    let mut off = HDR_LEN;
    if payload.len() < off + 4 {
        return None;
    }
    let ndesc = u32::from_le_bytes(payload[off..off + 4].try_into().ok()?);
    off += 4;
    let mut ool = Vec::new();
    for _ in 0..ndesc {
        if payload.len() < off + 8 {
            return None;
        }
        let kind = payload[off];
        let len = u32::from_le_bytes(payload[off + 4..off + 8].try_into().ok()?) as usize;
        off += 8;
        if payload.len() < off + len {
            return None;
        }
        if kind == DESC_OOL_BYTES {
            ool = payload[off..off + len].to_vec();
        }
        off += len;
    }
    if payload.len() < off + 2 {
        return None;
    }
    let sel_len = u16::from_le_bytes(payload[off..off + 2].try_into().ok()?) as usize;
    off += 2;
    if payload.len() < off + sel_len + 1 {
        return None;
    }
    let selector = String::from_utf8_lossy(&payload[off..off + sel_len]).into_owned();
    off += sel_len;
    let argc = payload[off] as usize;
    off += 1;
    let mut args = Vec::new();
    for _ in 0..argc {
        if payload.len() < off + 8 {
            return None;
        }
        args.push(u64::from_le_bytes(payload[off..off + 8].try_into().ok()?));
        off += 8;
    }
    Some(DecodedRequest {
        header,
        selector,
        args,
        ool,
    })
}

fn encode_reply(request: &MachHeader, ok: bool, value: u64, text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(HDR_LEN + 16 + text.len());
    write_header(
        &mut out,
        &MachHeader {
            bits: if text.is_empty() { 0 } else { 1 },
            dest_port: request.reply_port,
            reply_port: 0,
            msg_id: request.msg_id + 100, // MIG reply convention
            seqno: 0,
            sender_pid: std::process::id(),
        },
    );
    let ndesc: u32 = if text.is_empty() { 0 } else { 1 };
    out.extend_from_slice(&ndesc.to_le_bytes());
    if ndesc == 1 {
        out.push(DESC_OOL_BYTES);
        out.push(0);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(text.len() as u32).to_le_bytes());
        out.extend_from_slice(text.as_bytes());
    }
    out.push(if ok { 0 } else { 1 });
    out.extend_from_slice(&value.to_le_bytes());
    out
}

fn decode_reply(payload: &[u8]) -> Option<(MachHeader, bool, u64, String)> {
    let header = read_header(payload)?;
    let mut off = HDR_LEN;
    if payload.len() < off + 4 {
        return None;
    }
    let ndesc = u32::from_le_bytes(payload[off..off + 4].try_into().ok()?);
    off += 4;
    let mut text = String::new();
    for _ in 0..ndesc {
        if payload.len() < off + 8 {
            return None;
        }
        let kind = payload[off];
        let len = u32::from_le_bytes(payload[off + 4..off + 8].try_into().ok()?) as usize;
        off += 8;
        if payload.len() < off + len {
            return None;
        }
        if kind == DESC_OOL_BYTES {
            text = String::from_utf8_lossy(&payload[off..off + len]).into_owned();
        }
        off += len;
    }
    if payload.len() < off + 9 {
        return None;
    }
    let ok = payload[off] == 0;
    let value = u64::from_le_bytes(payload[off + 1..off + 9].try_into().ok()?);
    Some((header, ok, value, text))
}

// ---- helper process ----

/// Spawn the helper for `name`: fork+exec this binary in
/// helper mode with the socket on fd 3 and the life line
/// on fd 4. Returns the client stream, the life pipe's
/// write end, and the child pid once the helper signals
/// ready (its serve loop is listening: a zero-length
/// frame).
fn spawn_helper(
    name: &str,
) -> Result<(UnixStream, crate::lifeline::LifePipe, u32), BridgeError> {
    let Some((ipa_path, system_root)) = service_entry(name) else {
        eprintln!("xpc spawn_helper {name}: service not registered");
        return Err(BridgeError::Dispatch(format!("xpc unknown service {name}")));
    };
    let started = Instant::now();
    let (mut parent, child) =
        UnixStream::pair().map_err(|e| BridgeError::Dispatch(format!("xpc socketpair: {e}")))?;
    let (life, life_read) = crate::lifeline::LifePipe::new()
        .map_err(|e| BridgeError::Dispatch(format!("xpc life pipe: {e}")))?;
    let exe = std::env::current_exe()
        .map_err(|e| BridgeError::Dispatch(format!("xpc current_exe: {e}")))?;
    let helper_args = std::env::var("IOS_RUNTIME_XPC_HELPER_ARGS").unwrap_or_default();
    let child_fd = {
        use std::os::unix::io::AsRawFd;
        child.as_raw_fd()
    };
    let life_read_fd = {
        use std::os::unix::io::AsRawFd;
        life_read.as_raw_fd()
    };
    let life_write_fd = life.write_fd();
    // This process's own life descriptor when it is itself
    // a helper: the grandchild must not keep a copy.
    let inherited_life_fd = crate::lifeline::current_life_fd();
    let exe_display = exe.display().to_string();
    // Under qemu-user (CI probes), exec'ing the guest
    // binary directly fails with ENOENT: spawn through
    // the runner instead. On device there is no runner
    // and the bridge binary execs itself.
    let runner = std::env::var("IOS_RUNTIME_XPC_RUNNER")
        .or_else(|_| std::env::var("CARGO_TARGET_AARCH64_LINUX_ANDROID_RUNNER"))
        .ok()
        .filter(|r| !r.is_empty());
    let mut cmd = match &runner {
        Some(runner) => {
            let mut cmd = std::process::Command::new(runner);
            cmd.arg(&exe);
            cmd
        }
        None => std::process::Command::new(&exe),
    };
    if !helper_args.is_empty() {
        cmd.args(helper_args.split_whitespace());
    }
    cmd.env("IOS_RUNTIME_XPC_HELPER", name)
        .env("IOS_RUNTIME_XPC_FD", "3")
        .env(crate::lifeline::LIFE_FD_ENV, crate::lifeline::LIFE_FD.to_string())
        .env("IOS_RUNTIME_XPC_SERVICE_IPA", &ipa_path)
        .env(
            "IOS_RUNTIME_XPC_SYSTEM_ROOT",
            system_root.as_deref().unwrap_or(std::path::Path::new("")),
        )
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit());
    // A helper guest gets its own data directory under
    // the parent's, so its data lock never contends with
    // the parent session's lock on the parent directory.
    if let Some(parent_data) = std::env::var_os(crate::lifeline::DATA_DIR_ENV)
        .filter(|v| !v.is_empty())
    {
        let safe_name: String = name
            .chars()
            .map(|c| if c == '/' || c == '\\' { '_' } else { c })
            .collect();
        cmd.env(
            crate::lifeline::DATA_DIR_ENV,
            PathBuf::from(parent_data).join(format!("xpc-{safe_name}")),
        );
    }
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(move || {
            // Stage both sources above the target range
            // first: a source can itself sit on fd 3 or 4
            // (few descriptors open), and dup2 onto 3/4
            // would destroy the other source before its
            // own dup2 ran.
            let sock = libc::fcntl(child_fd, libc::F_DUPFD_CLOEXEC, 10);
            if sock < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let life = libc::fcntl(life_read_fd, libc::F_DUPFD_CLOEXEC, 10);
            if life < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::dup2(sock, 3) < 0 || libc::dup2(life, crate::lifeline::LIFE_FD) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            for fd in [3, crate::lifeline::LIFE_FD] {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags >= 0 {
                    libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
                }
            }
            libc::close(sock);
            libc::close(life);
            // Child-copy close: the helper must not hold
            // the life write end (it would keep its own
            // line alive forever) nor a stray copy of this
            // process's life read end. The write end is
            // also CLOEXEC; close it here regardless so
            // even a failed exec holds nothing. Originals
            // on 3/4 were replaced by the dup2 targets
            // and must not be closed again.
            if life_write_fd != 3 && life_write_fd != crate::lifeline::LIFE_FD {
                libc::close(life_write_fd);
            }
            if life_read_fd != 3 && life_read_fd != crate::lifeline::LIFE_FD {
                libc::close(life_read_fd);
            }
            if child_fd != 3 && child_fd != crate::lifeline::LIFE_FD {
                libc::close(child_fd);
            }
            if let Some(old) = inherited_life_fd {
                if old != 3 && old != crate::lifeline::LIFE_FD {
                    libc::close(old);
                }
            }
            Ok(())
        });
    }
    let mut child_proc = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            eprintln!("xpc spawn_helper {name}: spawn failed: {e}");
            return Err(BridgeError::Dispatch(format!("xpc spawn: {e}")));
        }
    };
    drop(child);
    drop(life_read);
    // Ready signal: the helper writes an empty frame once
    // its guest service main reaches the serve loop.
    let ready = read_frame(&mut parent);
    if ready.is_none() {
        let status = child_proc.try_wait().ok().flatten();
        eprintln!(
            "xpc spawn_helper {name}: helper never became ready, exit status {status:?}, exe {exe_display}"
        );
        // Closing the life line stops a helper that is
        // alive but stuck before its serve loop; kill
        // covers one stuck before its watcher started.
        life.close();
        let _ = child_proc.kill();
        return Err(BridgeError::Dispatch("xpc helper never became ready".into()));
    }
    *SPAWN_READY_MS.lock().unwrap() = Some(started.elapsed().as_millis() as u64);
    Ok((parent, life, child_proc.id()))
}

/// Helper-process entry: when `IOS_RUNTIME_XPC_HELPER` is
/// set, run the named service and exit. Returns true when
/// this process is a helper (the caller then exits).
pub fn run_helper_if_requested() -> bool {
    let Ok(name) = std::env::var("IOS_RUNTIME_XPC_HELPER") else {
        return false;
    };
    // Life line first: the watcher must be running before
    // any guest work, so a parent death during launch is
    // caught the same way as one mid-service.
    match crate::lifeline::start_life_watcher_from_env() {
        Ok(handle) => drop(handle),
        Err(e) => {
            eprintln!("xpc helper: {e}");
            std::process::exit(2);
        }
    }
    let fd: i32 = std::env::var("IOS_RUNTIME_XPC_FD")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);
    if !crate::lifeline::validate_life_fd(fd) {
        eprintln!("xpc helper: IOS_RUNTIME_XPC_FD={fd} is not an open descriptor above stdio");
        std::process::exit(2);
    }
    let stream = unsafe { UnixStream::from_raw_fd(fd) };
    *PENDING_STREAM.lock().unwrap() = Some(stream);
    // The manager passes the service IPA and system image
    // through the spawn environment; the registry is
    // per-process and empty here.
    let (ipa_path, system_root) = match std::env::var_os("IOS_RUNTIME_XPC_SERVICE_IPA") {
        Some(ipa) => {
            let root = std::env::var_os("IOS_RUNTIME_XPC_SYSTEM_ROOT")
                .map(PathBuf::from)
                .filter(|p| !p.as_os_str().is_empty());
            (PathBuf::from(ipa), root)
        }
        None => match service_entry(&name) {
            Some(entry) => entry,
            None => {
                eprintln!("xpc helper: unknown service {name}");
                std::process::exit(2);
            }
        },
    };
    let ipa = match std::fs::read(&ipa_path) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("xpc helper: read {}: {e}", ipa_path.display());
            std::process::exit(2);
        }
    };
    match crate::hle_dispatch::launch_real_ipa_session_with_system(
        &ipa,
        system_root.as_deref(),
    ) {
        Ok(session) => {
            let report = session.report();
            eprintln!(
                "xpc helper {name}: main_return {:?} dispatches {} unknown {}",
                report.main_return,
                report.dispatch_count,
                report.unknown_dispatches.len()
            );
        }
        Err(e) => {
            eprintln!("xpc helper {name}: launch failed: {e}");
            std::process::exit(3);
        }
    }
    std::process::exit(0);
}

// ---- client calls ----

fn conn_call(
    conn: &mut XpcConn,
    selector: &str,
    args: &[u64],
) -> Result<(u64, String), BridgeError> {
    let reply_port = conn.next_reply_port;
    conn.next_reply_port += 1;
    conn.seqno += 1;
    let started = Instant::now();
    let request = encode_request(
        conn.service_port,
        reply_port,
        conn.seqno,
        selector,
        args,
        &[],
    );
    write_frame(&mut conn.stream, &request)
        .map_err(|e| BridgeError::Dispatch(format!("xpc send: {e}")))?;
    // A closed channel means the receive right died with
    // the helper: the send right is a dead name now.
    let payload = read_frame(&mut conn.stream).ok_or_else(|| {
        BridgeError::Dispatch("xpc dead name: service port destroyed".into())
    })?;
    let (header, ok, value, text) =
        decode_reply(&payload).ok_or_else(|| BridgeError::Dispatch("xpc reply decode".into()))?;
    if header.dest_port != reply_port {
        return Err(BridgeError::Dispatch("xpc reply port mismatch".into()));
    }
    LATENCY_US
        .lock()
        .unwrap()
        .push(started.elapsed().as_micros() as u64);
    if !ok {
        return Err(BridgeError::Dispatch(format!("xpc service error: {text}")));
    }
    Ok((value, text))
}

fn read_guest_string(core: &BridgeCore, ptr: u64, len: u64) -> String {
    if ptr == 0 || len == 0 {
        return String::new();
    }
    let len = (len as usize).min(1 << 20);
    match core.read_bytes(ptr, len) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(_) => String::new(),
    }
}

fn ensure_conn(
    cell: &std::rc::Rc<std::cell::RefCell<HleState>>,
    name: &str,
) -> Result<u64, BridgeError> {
    // One connection per service name per session:
    // prewarm spawns, connect reuses.
    if let Some(&id) = cell.borrow().xpc.by_name.get(name) {
        return Ok(id);
    }
    let (stream, life, pid) = spawn_helper(name)?;
    let mut state = cell.borrow_mut();
    state.xpc.next_conn += 1;
    let id = state.xpc.next_conn;
    state.xpc.by_name.insert(name.to_string(), id);
    state.xpc.conns.insert(
        id,
        XpcConn {
            stream,
            life,
            child_pid: pid,
            service_port: 1,
            next_reply_port: 2,
            seqno: 0,
        },
    );
    Ok(id)
}

// ---- bridge ops ----

pub fn call_xpc_fn(
    cell: &std::rc::Rc<std::cell::RefCell<HleState>>,
    core: &mut BridgeCore,
    gate: &mut DirectGate,
) -> Result<(), BridgeError> {
    // Reply-block invocation: x0 is the block address the
    // serve loop handed to the exported object, x1 the
    // reply value. Capture it for the pending reply.
    if cell.borrow().xpc.reply_blocks.contains(&gate.x[0]) {
        let value = gate.x[1];
        cell.borrow_mut().xpc.pending_reply = Some(value);
        gate.x[0] = 0;
        return Ok(());
    }
    let op = gate.x[0];
    gate.x[0] = 0;
    match op {
        // prewarm / connect: x1 name ptr, x2 name len.
        1 | 2 => {
            let name = read_guest_string(core, gate.x[1], gate.x[2]);
            let id = ensure_conn(cell, &name)?;
            gate.x[0] = if op == 1 { 1 } else { id };
        }
        // call: x1 conn, x2 sel, x3 len, x4..x7 args, x8 argc.
        3 => {
            let selector = read_guest_string(core, gate.x[2], gate.x[3]);
            let argc = (gate.x[8] as usize).min(4);
            let args: Vec<u64> = gate.x[4..4 + argc].to_vec();
            let mut state = cell.borrow_mut();
            let conn = state
                .xpc
                .conns
                .get_mut(&gate.x[1])
                .ok_or_else(|| BridgeError::Dispatch("xpc unknown connection".into()))?;
            let (value, _) = conn_call(conn, &selector, &args)?;
            gate.x[0] = value;
        }
        // call_str: x1 conn, x2 sel, x3 len, x4 buf, x5 cap,
        // x6..x7 args (argc 2).
        4 => {
            let selector = read_guest_string(core, gate.x[2], gate.x[3]);
            let args = vec![gate.x[6], gate.x[7]];
            let (_, text) = {
                let mut state = cell.borrow_mut();
                let conn = state
                    .xpc
                    .conns
                    .get_mut(&gate.x[1])
                    .ok_or_else(|| BridgeError::Dispatch("xpc unknown connection".into()))?;
                conn_call(conn, &selector, &args)?
            };
            let cap = gate.x[5] as usize;
            let bytes = text.as_bytes();
            let n = bytes.len().min(cap.saturating_sub(1));
            if gate.x[4] != 0 && n > 0 {
                core.write_bytes(gate.x[4], &bytes[..n])?;
                core.write_bytes(gate.x[4] + n as u64, &[0])?;
            }
            gate.x[0] = n as u64;
        }
        // proxy register: x1 conn, x2 proxy addr.
        5 => {
            cell.borrow_mut().xpc.proxies.insert(gate.x[2], gate.x[1]);
            gate.x[0] = 1;
        }
        // listen: x1 exported object addr.
        6 => {
            let isa = core.read_u64(gate.x[1]).unwrap_or(0);
            let class = core
                .class_name_of_addr(isa)
                .unwrap_or_else(|| "NSObject".to_string());
            cell.borrow_mut().xpc.exported = Some((gate.x[1], class));
            gate.x[0] = 1;
        }
        // serve: block until the channel closes.
        7 => {
            gate.x[0] = serve(cell, core)?;
        }
        // pid: service-process evidence.
        8 => {
            gate.x[0] = std::process::id() as u64;
        }
        // child pid for a connection: x1 conn.
        9 => {
            let state = cell.borrow();
            gate.x[0] = state
                .xpc
                .conns
                .get(&gate.x[1])
                .map(|c| c.child_pid as u64)
                .unwrap_or(0);
        }
        _ => {}
    }
    Ok(())
}

/// Read one frame, waking periodically so a life-line
/// stop ends the serve loop even when the parent closed
/// only the life pipe and the socket stays open. Returns
/// `None` on EOF, a poll error, or a life stop.
fn read_frame_life_aware(stream: &mut UnixStream) -> Option<Vec<u8>> {
    use std::os::unix::io::AsRawFd;
    loop {
        if crate::lifeline::life_stop_requested() {
            return None;
        }
        let mut pfd = libc::pollfd {
            fd: stream.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, crate::lifeline::LIFE_POLL_MS) };
        if rc < 0 {
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return None;
        }
        if rc == 0 {
            continue;
        }
        if pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
            return read_frame(stream);
        }
        if pfd.revents & libc::POLLNVAL != 0 {
            return None;
        }
    }
}

/// Service loop: signal ready, then dispatch each request
/// onto the exported guest object until EOF.
fn serve(
    cell: &std::rc::Rc<std::cell::RefCell<HleState>>,
    core: &mut BridgeCore,
) -> Result<u64, BridgeError> {
    let mut stream = PENDING_STREAM
        .lock()
        .unwrap()
        .take()
        .ok_or_else(|| BridgeError::Dispatch("xpc serve without channel".into()))?;
    let (exported_addr, exported_class) = cell
        .borrow()
        .xpc
        .exported
        .clone()
        .ok_or_else(|| BridgeError::Dispatch("xpc serve without exported object".into()))?;
    write_frame(&mut stream, &[])
        .map_err(|e| BridgeError::Dispatch(format!("xpc ready: {e}")))?;
    let mut served = 0u64;
    while let Some(payload) = read_frame_life_aware(&mut stream) {
        let Some(request) = decode_request(&payload) else {
            break;
        };
        let mut ints = [0u64; 6];
        for (i, arg) in request.args.iter().take(6).enumerate() {
            ints[i] = *arg;
        }
        // Reply-block form: hand the exported object a real
        // block whose invoke captures the reply value. The
        // block struct is {isa, flags, reserved, invoke,
        // descriptor}; guest code loads invoke at +16.
        let with_reply = request.selector.ends_with("withReply:");
        if with_reply {
            let block = core.data_alloc(32, 8);
            let invoke = core.stub_addr(objc_runtime::direct::kind::C_FN, XPC_BRIDGE as u64);
            let mut bytes = [0u8; 32];
            bytes[0..8].copy_from_slice(&core.stack_block_isa().to_le_bytes());
            bytes[16..24].copy_from_slice(&invoke.to_le_bytes());
            core.write_bytes(block, &bytes)?;
            let mut state = cell.borrow_mut();
            state.xpc.reply_blocks.insert(block);
            state.xpc.pending_reply = None;
            ints[request.args.len().min(5)] = block;
        }
        let call = MsgCall {
            class: exported_class.clone(),
            is_class_method: false,
            object: Some(exported_addr),
            object_addr: exported_addr,
            selector: request.selector.clone(),
            args: MsgSendArgs {
                ints,
                floats: [0; 8],
                stack: [0; 8],
            },
            super_class: None,
            stret_dest: 0,
        };
        let reply = match dispatch_call(cell, core, &call) {
            Ok(result) => {
                let (mut value, text) = result_value_text(cell, core, &result);
                if with_reply {
                    if let Some(captured) = cell.borrow_mut().xpc.pending_reply.take() {
                        value = captured;
                    }
                }
                encode_reply(&request.header, true, value, &text)
            }
            Err(e) => {
                encode_reply(&request.header, false, 0, &format!("{e}"))
            }
        };
        if write_frame(&mut stream, &reply).is_err() {
            break;
        }
        served += 1;
    }
    Ok(served)
}

/// Extract (integer, string) from a dispatch result. An
/// NSString result contributes its UTF8String bytes.
fn result_value_text(
    cell: &std::rc::Rc<std::cell::RefCell<HleState>>,
    core: &mut BridgeCore,
    result: &MsgSendResult,
) -> (u64, String) {
    match result {
        MsgSendResult::Value(v) => {
            // A guest NSString address: read its bytes.
            if *v != 0 {
                let isa = core.read_u64(*v).unwrap_or(0);
                if let Some(class) = core.class_name_of_addr(isa) {
                    if class.contains("String") {
                        let call = MsgCall {
                            class,
                            is_class_method: false,
                            object: Some(*v),
                            object_addr: *v,
                            selector: "UTF8String".to_string(),
                            args: MsgSendArgs {
                                ints: [0; 6],
                                floats: [0; 8],
                                stack: [0; 8],
                            },
                            super_class: None,
                            stret_dest: 0,
                        };
                        if let Ok(MsgSendResult::Value(ptr)) = dispatch_call(cell, core, &call) {
                            if ptr != 0 {
                                if let Ok(bytes) = core.read_bytes(ptr, 4096) {
                                    let end = bytes.iter().position(|b| *b == 0).unwrap_or(0);
                                    return (
                                        *v,
                                        String::from_utf8_lossy(&bytes[..end]).into_owned(),
                                    );
                                }
                            }
                        }
                    }
                }
            }
            (*v, String::new())
        }
        MsgSendResult::Object { class, handle } => {
            if class.contains("String") {
                let state = cell.borrow();
                if let Some(text) = state.foundation.nsstring_value(foundation::ObjectId(*handle))
                {
                    return (*handle, text);
                }
            }
            (*handle, String::new())
        }
        MsgSendResult::Double(d) => (d.to_bits(), String::new()),
        _ => (0, String::new()),
    }
}

// ---- proxy dispatch ----

/// NSObject basics the proxy answers locally (normal chain).
fn is_local_selector(selector: &str) -> bool {
    matches!(
        selector,
        "retain"
            | "release"
            | "autorelease"
            | "dealloc"
            | "hash"
            | "isEqual:"
            | "description"
            | "class"
            | "respondsToSelector:"
            | "isKindOfClass:"
            | "isMemberOfClass:"
            | "conformsToProtocol:"
            | "copy"
            | "mutableCopy"
    )
}

/// True when this dispatch targets a registered XPC proxy
/// and should cross the channel.
pub fn is_proxy_call(
    cell: &std::rc::Rc<std::cell::RefCell<HleState>>,
    call: &MsgCall,
) -> bool {
    !call.is_class_method
        && call.class == "IOSXPCProxy"
        && !is_local_selector(&call.selector)
        && cell.borrow().xpc.proxies.contains_key(&call.object_addr)
}

/// Forward one proxy message over the channel. Integer
/// arguments cross as-is; a trailing reply block (selector
/// ends `withReply:`) is invoked with the result.
pub fn proxy_dispatch(
    cell: &std::rc::Rc<std::cell::RefCell<HleState>>,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let conn_id = *cell
        .borrow()
        .xpc
        .proxies
        .get(&call.object_addr)
        .ok_or_else(|| BridgeError::Dispatch("xpc proxy without connection".into()))?;
    let argc = call.selector.matches(':').count();
    let with_reply = call.selector.ends_with("withReply:");
    let send_argc = if with_reply { argc - 1 } else { argc };
    let args: Vec<u64> = call.args.ints[..send_argc.min(4)].to_vec();
    let (value, text) = {
        let mut state = cell.borrow_mut();
        let conn = state
            .xpc
            .conns
            .get_mut(&conn_id)
            .ok_or_else(|| BridgeError::Dispatch("xpc proxy connection gone".into()))?;
        conn_call(conn, &call.selector, &args)?
    };
    if with_reply {
        let block = call.args.ints[send_argc.min(5)];
        if block != 0 {
            let invoke = core.read_u64(block + 16)?;
            if invoke != 0 {
                core.call_guest_fn(invoke, &[block, value], &[])?;
            }
        }
        return Ok(MsgSendResult::Value(0));
    }
    if !text.is_empty() {
        // String result: hand back a host NSString.
        let mut state = cell.borrow_mut();
        let id = state.foundation.nsstring(&text);
        return Ok(state.object_result(core, id));
    }
    Ok(MsgSendResult::Value(value))
}
