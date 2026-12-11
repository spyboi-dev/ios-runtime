//! Startup breadcrumb trail: the device-proof mechanism for
//! launch crashes CI cannot see.
//!
//! The launcher writes stage markers to `startup-trail.txt`
//! as startup progresses. This module installs signal
//! handlers (SIGSEGV, SIGILL, SIGABRT, SIGBUS) that append
//! `signal <n> at <last stage>` to the same file with an
//! async-signal-safe `write`, then chain to the previous
//! handler (ART's fault handler on Android) so managed-code
//! fault handling keeps working. On the next launch the
//! launcher reads the trail: a launch that never reached
//! "home shown" crashed, and the last stage plus the signal
//! name the failing step.
//!
//! The handler must not allocate, lock, or call anything
//! that is not async-signal-safe. The stage lives in a
//! fixed buffer published with an atomic length; the fd is
//! opened once at install.

use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

const MAX_STAGE: usize = 64;

static TRAIL_FD: AtomicI32 = AtomicI32::new(-1);
static STAGE_LEN: AtomicUsize = AtomicUsize::new(0);

struct StageBuf(std::cell::UnsafeCell<[u8; MAX_STAGE]>);
// SAFETY: access is serialized by STAGE_LEN publication:
// the writer fills bytes then stores the length with
// Release; the handler loads the length with Acquire and
// reads at most that many bytes. A stage update racing a
// signal can tear the text, which is acceptable for a
// breadcrumb.
unsafe impl Sync for StageBuf {}

static STAGE_BUF: StageBuf = StageBuf(std::cell::UnsafeCell::new([0; MAX_STAGE]));

/// The current stage as bytes, for the signal-context crash
/// record writer. Same publication rules as the handler's
/// read: length Acquire, then at most that many bytes.
pub fn stage_bytes() -> &'static [u8] {
    let len = STAGE_LEN.load(Ordering::Acquire).min(MAX_STAGE);
    // SAFETY: see StageBuf.
    let stage = unsafe { &*STAGE_BUF.0.get() };
    &stage[..len]
}

/// The current stage as text, for non-signal callers (the
/// panic hook).
pub fn current_stage() -> String {
    String::from_utf8_lossy(stage_bytes()).into_owned()
}

/// Record the current startup stage for the signal handler.
pub fn set_stage(stage: &str) {
    let bytes = stage.as_bytes();
    let len = bytes.len().min(MAX_STAGE);
    // SAFETY: see StageBuf.
    unsafe {
        let buf = &mut *STAGE_BUF.0.get();
        buf[..len].copy_from_slice(&bytes[..len]);
    }
    STAGE_LEN.store(len, Ordering::Release);
}

fn write_all(fd: i32, bytes: &[u8]) {
    let mut written = 0usize;
    while written < bytes.len() {
        let rc = unsafe {
            libc::write(
                fd,
                bytes[written..].as_ptr().cast::<libc::c_void>(),
                bytes.len() - written,
            )
        };
        if rc <= 0 {
            break;
        }
        written += rc as usize;
    }
}

/// Append `signal <n> at <stage>\n` to the trail. Runs in
/// signal context: fixed stack buffer, manual digits, one
/// `write` loop, nothing else.
fn write_signal_line(sig: i32) {
    let fd = TRAIL_FD.load(Ordering::Acquire);
    if fd < 0 {
        return;
    }
    let mut line = [0u8; 96];
    let mut n = 0usize;
    let push = |bytes: &[u8], line: &mut [u8; 96], n: &mut usize| {
        for &b in bytes {
            if *n < line.len() {
                line[*n] = b;
                *n += 1;
            }
        }
    };
    push(b"signal ", &mut line, &mut n);
    // Signal numbers are small positives; render decimal.
    let mut digits = [0u8; 4];
    let mut d = 0usize;
    let mut v = sig.max(0) as u32;
    if v == 0 {
        digits[0] = b'0';
        d = 1;
    } else {
        let mut rev = [0u8; 4];
        let mut r = 0usize;
        while v > 0 && r < rev.len() {
            rev[r] = b'0' + (v % 10) as u8;
            v /= 10;
            r += 1;
        }
        while r > 0 {
            r -= 1;
            digits[d] = rev[r];
            d += 1;
        }
    }
    push(&digits[..d], &mut line, &mut n);
    push(b" at ", &mut line, &mut n);
    let len = STAGE_LEN.load(Ordering::Acquire).min(MAX_STAGE);
    if len == 0 {
        push(b"unknown stage", &mut line, &mut n);
    } else {
        // SAFETY: see StageBuf.
        let stage = unsafe { &*STAGE_BUF.0.get() };
        push(&stage[..len], &mut line, &mut n);
    }
    push(b"\n", &mut line, &mut n);
    write_all(fd, &line[..n]);
}

const SIGNALS: [i32; 4] = [libc::SIGSEGV, libc::SIGILL, libc::SIGABRT, libc::SIGBUS];

struct PrevHandlers(std::cell::UnsafeCell<[libc::sigaction; 4]>);
// SAFETY: written once during install (before any handler
// can run on the new disposition) and read-only afterwards.
unsafe impl Sync for PrevHandlers {}

static PREV: PrevHandlers = PrevHandlers(std::cell::UnsafeCell::new(unsafe {
    std::mem::zeroed()
}));

extern "C" fn trail_handler(
    sig: i32,
    info: *mut libc::siginfo_t,
    ctx: *mut libc::c_void,
) {
    write_signal_line(sig);
    // Persist the full crash record (fault address,
    // registers, return addresses) next to the one-line
    // breadcrumb, for the next launch's diagnostics.
    crate::crash_record::write_signal_record(sig, info, ctx);
    // Chain to the previous handler so ART's fault handling
    // (implicit null checks, stack-overflow detection) and
    // the platform crash path keep working.
    let idx = SIGNALS.iter().position(|&s| s == sig);
    if let Some(idx) = idx {
        // SAFETY: see PrevHandlers.
        let prev = unsafe { &*PREV.0.get() }[idx];
        // libc exposes the handler union as one usize field;
        // SIG_DFL (0) and SIG_IGN (1) are not callable.
        let handler = prev.sa_sigaction;
        if handler > 1 {
            if prev.sa_flags & libc::SA_SIGINFO != 0 {
                let handler: extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void) =
                    unsafe { std::mem::transmute(handler) };
                handler(sig, info, ctx);
            } else {
                let handler: extern "C" fn(i32) = unsafe { std::mem::transmute(handler) };
                handler(sig);
            }
            return;
        }
    }
    // No callable previous handler: restore the default
    // disposition and re-raise so the process dies with the
    // original signal (and a tombstone on Android).
    unsafe {
        libc::signal(sig, libc::SIG_DFL);
        libc::raise(sig);
    }
}

/// Open the trail file and install the signal handlers.
/// Idempotent: a second call updates the stage only.
/// Returns false when the file cannot be opened.
pub fn install(path: &str) -> bool {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    let mut ok = TRAIL_FD.load(Ordering::Acquire) >= 0;
    INSTALLED.call_once(|| {
        let c_path = match std::ffi::CString::new(path) {
            Ok(p) => p,
            Err(_) => return,
        };
        let fd = unsafe {
            libc::open(
                c_path.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND,
                0o644,
            )
        };
        if fd < 0 {
            return;
        }
        TRAIL_FD.store(fd, Ordering::Release);
        ok = true;
        // The crash record lives beside the trail: pre-open
        // its signal sink and run launch bookkeeping
        // (previous.txt for a system-ended last launch,
        // panic hook for runtime panics).
        if let Some(files_dir) = std::path::Path::new(path).parent() {
            crate::crash_record::set_files_dir(files_dir);
            crate::crash_record::install_signal_sink(files_dir);
            crate::crash_record::begin_launch(files_dir, std::path::Path::new(path));
            crate::crash_record::install_panic_hook(files_dir);
        }
        for (i, &sig) in SIGNALS.iter().enumerate() {
            let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
            action.sa_sigaction = trail_handler as *const () as usize;
            action.sa_flags = libc::SA_SIGINFO | libc::SA_NODEFER;
            unsafe { libc::sigemptyset(&mut action.sa_mask) };
            // SAFETY: see PrevHandlers.
            let prev_slot = unsafe { &mut *PREV.0.get() };
            unsafe { libc::sigaction(sig, &action, &mut prev_slot[i]) };
        }
    });
    ok
}

/// Serializes tests that mutate the shared stage buffer;
/// without it the stage tests race each other under the
/// default parallel test runner.
#[cfg(test)]
pub(crate) static STAGE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_round_trips_through_buffer() {
        let _guard = STAGE_TEST_LOCK.lock().unwrap();
        set_stage("gpu query start");
        let len = STAGE_LEN.load(Ordering::Acquire);
        let stage = unsafe { &*STAGE_BUF.0.get() };
        assert_eq!(&stage[..len], b"gpu query start");
        set_stage("proof done");
        let len = STAGE_LEN.load(Ordering::Acquire);
        let stage = unsafe { &*STAGE_BUF.0.get() };
        assert_eq!(&stage[..len], b"proof done");
    }

    #[test]
    fn long_stage_truncates_to_buffer() {
        let _guard = STAGE_TEST_LOCK.lock().unwrap();
        set_stage(&"x".repeat(200));
        assert_eq!(STAGE_LEN.load(Ordering::Acquire), MAX_STAGE);
    }

    #[test]
    fn signal_line_writes_to_fd() {
        let _guard = STAGE_TEST_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join("ios-runtime-trail-test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("trail.txt");
        let _ = std::fs::remove_file(&path);
        assert!(install(path.to_str().unwrap()));
        set_stage("nativeInit done");
        write_signal_line(libc::SIGSEGV);
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "signal 11 at nativeInit done\n");
    }
}
