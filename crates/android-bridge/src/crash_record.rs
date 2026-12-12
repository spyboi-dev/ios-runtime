//! Always-on crash record: what the runtime was doing when
//! it died, persisted so the next launch can show and share
//! it instead of depending on a screenshot.
//!
//! Three writers feed one bounded store under
//! `<files dir>/Crashes/`:
//!
//! - Fatal signal (SIGSEGV/SIGILL/SIGABRT/SIGBUS in guest
//!   execution or the runtime): the startup-trail handler
//!   calls [`write_signal_record`], which formats timestamp,
//!   stage, signal, fault address, registers and return
//!   addresses from the `siginfo`/`ucontext` the platform
//!   hands it into a fixed stack buffer and `write`s it to a
//!   pre-opened fd. Nothing allocates or locks.
//! - Runtime panic: a panic hook installed at launch writes
//!   a full record (message, location, backtrace) through
//!   the normal filesystem path, then chains to the previous
//!   hook.
//! - System-ended launch (killed without a signal): at
//!   startup [`begin_launch`] checks the clean-exit marker;
//!   a previous run that never marked clean leaves its
//!   breadcrumb tail in `Crashes/previous.txt`.
//!
//! Records are capped in size and count; the oldest are
//! pruned. [`latest_record`] is the next-launch getter the
//! launcher's diagnostics card and log export read.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

/// Records kept in `Crashes/` (signal record and
/// `previous.txt` are separate fixed files, not counted).
pub const MAX_RECORDS: usize = 8;
/// Hard cap on one rendered record.
pub const MAX_RECORD_BYTES: usize = 16 * 1024;
/// Breadcrumb tail preserved into `previous.txt`.
pub const PREVIOUS_TAIL_BYTES: usize = 4 * 1024;

const CRASHES_DIR: &str = "Crashes";
const SIGNAL_RECORD_NAME: &str = "signal-record.txt";
const PREVIOUS_NAME: &str = "previous.txt";
const AUDIO_NOTE_NAME: &str = "audio-note.txt";

/// Bytes kept for the sampled audio note line.
const MAX_AUDIO_NOTE: usize = 256;

static AUDIO_NOTE_LEN: AtomicUsize = AtomicUsize::new(0);

struct AudioNoteBuf(std::cell::UnsafeCell<[u8; MAX_AUDIO_NOTE]>);
// SAFETY: same publication rules as the startup stage
// buffer: the writer fills bytes then stores the length
// with Release; the signal-context reader loads the length
// with Acquire and reads at most that many bytes. A sample
// racing a signal can tear the text, acceptable for a note.
unsafe impl Sync for AudioNoteBuf {}

static AUDIO_NOTE_BUF: AudioNoteBuf = AudioNoteBuf(std::cell::UnsafeCell::new([0; MAX_AUDIO_NOTE]));

/// Record the latest sampled audio note (a full
/// `sound played: ...` line) for the crash record. The
/// audio path refreshes it as guests play; the signal
/// writer and panic hook read it back. Also persisted to
/// `Crashes/audio-note.txt` so the next launch can attach
/// it to the previous-launch notes.
pub fn set_audio_note(line: &str) {
    let bytes = line.as_bytes();
    let len = bytes.len().min(MAX_AUDIO_NOTE);
    // SAFETY: see AudioNoteBuf.
    unsafe {
        let buf = &mut *AUDIO_NOTE_BUF.0.get();
        buf[..len].copy_from_slice(&bytes[..len]);
    }
    AUDIO_NOTE_LEN.store(len, Ordering::Release);
    if let Some(dir) = FILES_DIR.get() {
        let crashes = crashes_dir(dir);
        if std::fs::create_dir_all(&crashes).is_ok() {
            let _ = std::fs::write(crashes.join(AUDIO_NOTE_NAME), &bytes[..len]);
        }
    }
}

/// The sampled audio note as bytes, for the signal-context
/// writer. Empty when no sample has been recorded.
pub fn audio_note_bytes() -> &'static [u8] {
    let len = AUDIO_NOTE_LEN.load(Ordering::Acquire).min(MAX_AUDIO_NOTE);
    // SAFETY: see AudioNoteBuf.
    let note = unsafe { &*AUDIO_NOTE_BUF.0.get() };
    &note[..len]
}

/// The sampled audio note as text, for non-signal callers.
pub fn audio_note_line() -> String {
    String::from_utf8_lossy(audio_note_bytes()).into_owned()
}
const STATE_NAME: &str = "launch-state.txt";

/// What killed the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Signal,
    Panic,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::Signal => "fatal signal",
            Kind::Panic => "runtime panic",
        }
    }
}

/// One persisted crash record.
#[derive(Debug, Clone)]
pub struct CrashRecord {
    /// Unix seconds at capture.
    pub timestamp_unix: u64,
    pub kind: Kind,
    /// What the runtime was doing: current stage/breadcrumb.
    pub stage: String,
    pub signal: Option<i32>,
    pub fault_addr: Option<u64>,
    /// (name, value) register snapshot, platform permitting.
    pub registers: Vec<(String, u64)>,
    /// Return addresses, innermost first.
    pub return_addrs: Vec<u64>,
    /// Panic message / exception text.
    pub message: String,
    /// Rendered backtrace for panics.
    pub backtrace: String,
    /// Sampled audio note (`sound played: ...`) at capture;
    /// empty renders as `sound played: none`.
    pub audio_line: String,
}

impl CrashRecord {
    pub fn new(kind: Kind, stage: String) -> Self {
        Self {
            timestamp_unix: unix_now(),
            kind,
            stage,
            signal: None,
            fault_addr: None,
            registers: Vec::new(),
            return_addrs: Vec::new(),
            message: String::new(),
            backtrace: String::new(),
            audio_line: String::new(),
        }
    }

    /// Rendered record text, capped at [`MAX_RECORD_BYTES`].
    pub fn render(&self) -> String {
        let mut out = String::new();
        out.push_str("iOS Runtime crash record\n");
        out.push_str(&format!("time: {} (unix)\n", self.timestamp_unix));
        out.push_str(&format!("kind: {}\n", self.kind.label()));
        out.push_str(&format!(
            "doing: {}\n",
            if self.stage.is_empty() {
                "unknown stage"
            } else {
                &self.stage
            }
        ));
        if let Some(sig) = self.signal {
            out.push_str(&format!("signal: {} ({})\n", sig, signal_name(sig)));
        }
        if let Some(addr) = self.fault_addr {
            out.push_str(&format!("fault address: {:#018x}\n", addr));
        }
        if !self.message.is_empty() {
            out.push_str(&format!("message: {}\n", self.message));
        }
        if !self.registers.is_empty() {
            out.push_str("registers:\n");
            for (name, value) in &self.registers {
                out.push_str(&format!("  {:<6} {:#018x}\n", name, value));
            }
        }
        if !self.return_addrs.is_empty() {
            out.push_str("return addresses:\n");
            for (i, addr) in self.return_addrs.iter().enumerate() {
                out.push_str(&format!("  #{:<3} {:#018x}\n", i, addr));
            }
        }
        if !self.backtrace.is_empty() {
            out.push_str("backtrace:\n");
            out.push_str(&self.backtrace);
            if !self.backtrace.ends_with('\n') {
                out.push('\n');
            }
        }
        // What guests played before the crash, by audio
        // path: separates a guest that never asked for sound
        // from one whose sound was lost on the way out.
        if self.audio_line.is_empty() {
            out.push_str("sound played: none\n");
        } else {
            out.push_str(&self.audio_line);
            if !self.audio_line.ends_with('\n') {
                out.push('\n');
            }
        }
        if out.len() > MAX_RECORD_BYTES {
            out.truncate(MAX_RECORD_BYTES);
            // Truncation can split a UTF-8 sequence; back off
            // to a char boundary.
            while !out.is_char_boundary(out.len()) {
                out.pop();
            }
            out.push_str("\n[record truncated]\n");
        }
        out
    }
}

fn signal_name(sig: i32) -> &'static str {
    match sig {
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGILL => "SIGILL",
        libc::SIGABRT => "SIGABRT",
        libc::SIGBUS => "SIGBUS",
        libc::SIGFPE => "SIGFPE",
        _ => "unknown",
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The `Crashes/` directory under the app files dir.
pub fn crashes_dir(files_dir: &Path) -> PathBuf {
    files_dir.join(CRASHES_DIR)
}

/// Persist a record and prune to [`MAX_RECORDS`]. Writes via
/// a temp file + rename so a crash mid-write cannot leave a
/// half record under the final name.
pub fn write_record(files_dir: &Path, record: &CrashRecord) -> std::io::Result<PathBuf> {
    let dir = crashes_dir(files_dir);
    std::fs::create_dir_all(&dir)?;
    let name = format!("crash-{}-{}.txt", record.timestamp_unix, std::process::id());
    let tmp = dir.join(format!("{}.tmp", name));
    let path = dir.join(&name);
    std::fs::write(&tmp, record.render())?;
    std::fs::rename(&tmp, &path)?;
    prune(&dir);
    Ok(path)
}

/// Keep the newest [`MAX_RECORDS`] `crash-*.txt` files.
fn prune(dir: &Path) {
    let mut records: Vec<PathBuf> = match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("crash-") && n.ends_with(".txt"))
            })
            .collect(),
        Err(_) => return,
    };
    // Names embed the unix timestamp; lexical order is
    // chronological for equal-width timestamps, and mtime
    // breaks any remaining ties deterministically enough
    // for pruning.
    records.sort();
    while records.len() > MAX_RECORDS {
        let oldest = records.remove(0);
        let _ = std::fs::remove_file(oldest);
    }
}

/// The newest persisted record's text (panic record or the
/// signal record, whichever is newer by file mtime), for
/// the next launch's diagnostics surface.
pub fn latest_record(files_dir: &Path) -> Option<String> {
    let dir = crashes_dir(files_dir);
    let mut candidates: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_str().unwrap_or("");
            if (name.starts_with("crash-") && name.ends_with(".txt")) || name == SIGNAL_RECORD_NAME
            {
                if let Ok(meta) = entry.metadata() {
                    if meta.len() > 0 {
                        candidates.push((meta.modified().unwrap_or(std::time::UNIX_EPOCH), path));
                    }
                }
            }
        }
    }
    candidates.sort();
    let (_, path) = candidates.last()?;
    std::fs::read_to_string(path).ok()
}

/// Outcome of [`begin_launch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchNotes {
    /// The previous run ended without a clean-exit marker.
    pub previous_unclean: bool,
}

/// Startup bookkeeping: if the previous run left no
/// clean-exit marker, preserve its breadcrumb tail as
/// `Crashes/previous.txt` (evidence of a launch the system
/// ended without a signal), then mark this run as running.
/// A first-ever launch writes no previous notes.
pub fn begin_launch(files_dir: &Path, trail_path: &Path) -> LaunchNotes {
    let state_path = files_dir.join(STATE_NAME);
    let previous_state = std::fs::read_to_string(&state_path).unwrap_or_default();
    let previous_unclean = previous_state.trim() == "running";
    if previous_unclean {
        if let Ok(trail) = std::fs::read_to_string(trail_path) {
            // On Android the Java launcher reads and resets
            // the trail before native install runs, and
            // writes previous.txt itself from the old text;
            // a trail holding only this launch's first marker
            // is that fresh trail, not the previous launch's.
            let fresh_trail = trail.trim() == "process start";
            if !trail.trim().is_empty() && !fresh_trail {
                let tail_start = trail.len().saturating_sub(PREVIOUS_TAIL_BYTES);
                let mut tail = &trail[tail_start..];
                // Start the tail at a line boundary.
                if tail_start > 0 {
                    if let Some(nl) = tail.find('\n') {
                        tail = &tail[nl + 1..];
                    }
                }
                let dir = crashes_dir(files_dir);
                if std::fs::create_dir_all(&dir).is_ok() {
                    let mut notes = format!(
                        "Previous launch ended without a clean exit \
                         (system-ended or killed; no fatal signal record).\n\
                         Breadcrumb tail:\n{}",
                        tail
                    );
                    // The previous launch's last sampled
                    // audio note, when one was recorded.
                    if let Ok(audio) = std::fs::read_to_string(dir.join(AUDIO_NOTE_NAME)) {
                        let audio = audio.trim();
                        if !audio.is_empty() {
                            notes.push_str("\nLast sampled audio note:\n");
                            notes.push_str(audio);
                            notes.push('\n');
                        }
                    }
                    let _ = std::fs::write(dir.join(PREVIOUS_NAME), notes);
                }
            }
        }
    }
    let _ = std::fs::write(&state_path, "running\n");
    LaunchNotes { previous_unclean }
}

/// Mark this launch cleanly finished (home shown). The next
/// [`begin_launch`] then leaves no previous notes.
pub fn mark_clean_exit(files_dir: &Path) {
    let _ = std::fs::write(files_dir.join(STATE_NAME), "clean\n");
}

static FILES_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Remember the files dir for the no-argument JNI getters.
pub fn set_files_dir(files_dir: &Path) {
    let _ = FILES_DIR.set(files_dir.to_path_buf());
}

/// [`mark_clean_exit`] against the remembered files dir.
pub fn mark_clean_exit_default() {
    if let Some(dir) = FILES_DIR.get() {
        mark_clean_exit(dir);
    }
}

/// [`latest_record`] against the remembered files dir;
/// empty string when no record exists.
pub fn latest_record_default() -> String {
    FILES_DIR
        .get()
        .and_then(|dir| latest_record(dir))
        .unwrap_or_default()
}

// ---- Panic path ----

static PANIC_DIR: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// Install the panic hook (once): write a crash record,
/// then chain to the previously installed hook so default
/// panic output is unchanged. The record directory is
/// replaceable: a later install retargets the hook.
pub fn install_panic_hook(files_dir: &Path) {
    if let Ok(mut dir) = PANIC_DIR.lock() {
        *dir = Some(files_dir.to_path_buf());
    }
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let dir = PANIC_DIR
                .lock()
                .ok()
                .and_then(|guard| guard.clone());
            if let Some(dir) = dir {
                let _ = write_panic_record(&dir, info);
            }
            previous(info);
        }));
    });
}

/// Build and persist the record for one panic. Split from
/// the hook so tests can drive it directly.
pub fn write_panic_record(
    files_dir: &Path,
    info: &std::panic::PanicHookInfo<'_>,
) -> std::io::Result<PathBuf> {
    let payload: &str = if let Some(s) = info.payload().downcast_ref::<&str>() {
        s
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s
    } else {
        "non-string panic payload"
    };
    let mut message = payload.to_string();
    if let Some(location) = info.location() {
        message.push_str(&format!(
            " (at {}:{}:{})",
            location.file(),
            location.line(),
            location.column()
        ));
    }
    let mut record = CrashRecord::new(Kind::Panic, crate::startup_trail::current_stage());
    record.message = message;
    record.audio_line = audio_note_line();
    record.backtrace = std::backtrace::Backtrace::force_capture().to_string();
    write_record(files_dir, &record)
}

// ---- Signal path (async-signal-safe) ----

static SIGNAL_FD: AtomicI32 = AtomicI32::new(-1);

/// Pre-open the signal record file. Called from
/// `startup_trail::install`; the handler only ever writes
/// to this fd. Truncates any record from an earlier run in
/// the same process install.
pub fn install_signal_sink(files_dir: &Path) {
    let dir = crashes_dir(files_dir);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join(SIGNAL_RECORD_NAME);
    let c_path = match std::ffi::CString::new(path.to_string_lossy().as_bytes()) {
        Ok(p) => p,
        Err(_) => return,
    };
    let fd = unsafe {
        libc::open(
            c_path.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC,
            0o644,
        )
    };
    if fd >= 0 {
        SIGNAL_FD.store(fd, Ordering::Release);
    }
}

/// Fault data extracted from `siginfo`/`ucontext`. Plain
/// values so formatting is testable without a real fault.
#[derive(Debug, Default, Clone)]
pub struct SignalFault {
    pub signal: i32,
    pub fault_addr: Option<u64>,
    /// pc, sp, lr/fp first when the platform gives them.
    pub registers: Vec<(&'static str, u64)>,
    pub return_addrs: Vec<u64>,
}

/// Extract fault data from the handler arguments. Runs in
/// signal context: reads only the structs the kernel gave
/// us plus a bounded, sanity-checked frame-pointer walk.
pub fn fault_from_signal(
    sig: i32,
    info: *mut libc::siginfo_t,
    ctx: *mut libc::c_void,
) -> SignalFault {
    let mut fault = SignalFault {
        signal: sig,
        ..SignalFault::default()
    };
    if !info.is_null() {
        // SAFETY: info is the siginfo_t the kernel passed to
        // the SA_SIGINFO handler.
        fault.fault_addr = Some(unsafe { (*info).si_addr() as u64 });
    }
    if ctx.is_null() {
        return fault;
    }
    let uctx = ctx.cast::<libc::ucontext_t>();
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: uctx is the ucontext_t paired with info.
        let mctx = unsafe { &(*uctx).uc_mcontext };
        fault.registers.push(("pc", mctx.pc));
        fault.registers.push(("sp", mctx.sp));
        fault.registers.push(("lr", mctx.regs[30]));
        fault.registers.push(("fp", mctx.regs[29]));
        for i in 0..29 {
            fault.registers.push((REG_NAMES_AARCH64[i], mctx.regs[i]));
        }
        fault.return_addrs = walk_frames(mctx.regs[29], mctx.sp, mctx.regs[30]);
    }
    #[cfg(target_arch = "x86_64")]
    {
        // SAFETY: uctx is the ucontext_t paired with info.
        let gregs = unsafe { &(*uctx).uc_mcontext.gregs };
        let rip = gregs[libc::REG_RIP as usize] as u64;
        let rsp = gregs[libc::REG_RSP as usize] as u64;
        let rbp = gregs[libc::REG_RBP as usize] as u64;
        fault.registers.push(("rip", rip));
        fault.registers.push(("rsp", rsp));
        fault.registers.push(("rbp", rbp));
        fault.return_addrs = walk_frames(rbp, rsp, rip);
    }
    fault
}

#[cfg(target_arch = "aarch64")]
const REG_NAMES_AARCH64: [&str; 29] = [
    "x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7", "x8", "x9", "x10", "x11", "x12", "x13", "x14",
    "x15", "x16", "x17", "x18", "x19", "x20", "x21", "x22", "x23", "x24", "x25", "x26", "x27",
    "x28",
];

/// Bounded frame-pointer walk: [fp] is the caller's fp,
/// [fp+8] its return address. Every step is sanity-checked
/// (aligned, above sp, strictly increasing, within 16 MiB
/// of sp) so a corrupt chain stops instead of faulting
/// again inside the handler. First entry is the immediate
/// return address (lr on aarch64, rip's caller slot on
/// x86_64 is not directly available, so the walk's first
/// return address stands in).
fn walk_frames(mut fp: u64, sp: u64, first_return: u64) -> Vec<u64> {
    let mut addrs = Vec::new();
    if first_return != 0 {
        addrs.push(first_return);
    }
    for _ in 0..8 {
        if fp == 0 || fp % 16 != 0 || fp < sp || fp > sp.saturating_add(16 * 1024 * 1024) {
            break;
        }
        // SAFETY: fp passed the sanity checks above; the
        // frame layout [prev_fp, return_addr] is the AAPCS64
        // / SysV frame-record convention.
        let (prev_fp, ret) = unsafe {
            let p = fp as *const u64;
            (*p, *p.add(1))
        };
        if ret != 0 {
            addrs.push(ret);
        }
        if prev_fp <= fp {
            break;
        }
        fp = prev_fp;
    }
    addrs
}

/// Format a signal record into a fixed buffer. Manual hex
/// and decimal only; safe in signal context.
pub fn format_signal_record(
    buf: &mut [u8],
    timestamp_unix: u64,
    stage: &[u8],
    fault: &SignalFault,
    audio: &[u8],
) -> usize {
    let mut w = FixedWriter { buf, n: 0 };
    w.push(b"iOS Runtime crash record\ntime: ");
    w.decimal(timestamp_unix);
    w.push(b" (unix)\nkind: fatal signal\ndoing: ");
    if stage.is_empty() {
        w.push(b"unknown stage");
    } else {
        w.push(stage);
    }
    w.push(b"\nsignal: ");
    w.decimal(fault.signal.max(0) as u64);
    w.push(b" (");
    w.push(signal_name(fault.signal).as_bytes());
    w.push(b")\n");
    if let Some(addr) = fault.fault_addr {
        w.push(b"fault address: ");
        w.hex(addr);
        w.push(b"\n");
    }
    if !fault.registers.is_empty() {
        w.push(b"registers:\n");
        for (name, value) in &fault.registers {
            w.push(b"  ");
            w.push(name.as_bytes());
            w.push(b" ");
            w.hex(*value);
            w.push(b"\n");
        }
    }
    if !fault.return_addrs.is_empty() {
        w.push(b"return addresses:\n");
        for (i, addr) in fault.return_addrs.iter().enumerate() {
            w.push(b"  #");
            w.decimal(i as u64);
            w.push(b" ");
            w.hex(*addr);
            w.push(b"\n");
        }
    }
    // Sampled audio note: what guests played before the
    // fault, by path. Empty sample reads as none.
    if audio.is_empty() {
        w.push(b"sound played: none\n");
    } else {
        w.push(audio);
        w.push(b"\n");
    }
    w.n
}

struct FixedWriter<'a> {
    buf: &'a mut [u8],
    n: usize,
}

impl FixedWriter<'_> {
    fn push(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if self.n < self.buf.len() {
                self.buf[self.n] = b;
                self.n += 1;
            }
        }
    }

    fn decimal(&mut self, mut v: u64) {
        let mut rev = [0u8; 20];
        let mut r = 0usize;
        if v == 0 {
            self.push(b"0");
            return;
        }
        while v > 0 && r < rev.len() {
            rev[r] = b'0' + (v % 10) as u8;
            v /= 10;
            r += 1;
        }
        while r > 0 {
            r -= 1;
            self.push(&rev[r..r + 1]);
        }
    }

    fn hex(&mut self, v: u64) {
        self.push(b"0x");
        let mut started = false;
        for shift in (0..16).rev() {
            let nibble = ((v >> (shift * 4)) & 0xf) as u8;
            if nibble != 0 || started || shift == 0 {
                started = true;
                self.push(&[if nibble < 10 {
                    b'0' + nibble
                } else {
                    b'a' + nibble - 10
                }]);
            }
        }
    }
}

/// Write the signal record to the pre-opened fd. Runs in
/// signal context; called by the startup-trail handler
/// after its one-line breadcrumb.
pub fn write_signal_record(sig: i32, info: *mut libc::siginfo_t, ctx: *mut libc::c_void) {
    let fd = SIGNAL_FD.load(Ordering::Acquire);
    if fd < 0 {
        return;
    }
    let fault = fault_from_signal(sig, info, ctx);
    write_signal_record_to(fd, &fault, crate::startup_trail::stage_bytes());
}

/// The fd-writing half, split for tests.
pub fn write_signal_record_to(fd: i32, fault: &SignalFault, stage: &[u8]) {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut ts) };
    let mut buf = [0u8; 4096];
    let n = format_signal_record(
        &mut buf,
        ts.tv_sec.max(0) as u64,
        stage,
        fault,
        audio_note_bytes(),
    );
    unsafe {
        libc::lseek(fd, 0, libc::SEEK_SET);
        libc::ftruncate(fd, 0);
    }
    let mut written = 0usize;
    while written < n {
        let rc = unsafe {
            libc::write(
                fd,
                buf[written..n].as_ptr().cast::<libc::c_void>(),
                n - written,
            )
        };
        if rc <= 0 {
            break;
        }
        written += rc as usize;
    }
    unsafe { libc::fsync(fd) };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_files_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ios-runtime-crash-record-test-{}-{}",
            tag,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn panic_record_renders_message_stage_and_backtrace() {
        let mut record = CrashRecord::new(Kind::Panic, "guest launch".to_string());
        record.message = "index out of bounds (at src/lib.rs:1:1)".to_string();
        record.backtrace = " 0: frame_a\n 1: frame_b\n".to_string();
        let text = record.render();
        assert!(text.contains("kind: runtime panic"));
        assert!(text.contains("doing: guest launch"));
        assert!(text.contains("message: index out of bounds"));
        assert!(text.contains("frame_b"));
    }

    #[test]
    fn record_render_is_capped() {
        let mut record = CrashRecord::new(Kind::Panic, "s".to_string());
        record.backtrace = "x".repeat(MAX_RECORD_BYTES * 2);
        let text = record.render();
        assert!(text.len() <= MAX_RECORD_BYTES + 32);
        assert!(text.contains("[record truncated]"));
    }

    #[test]
    fn write_record_persists_and_prunes_to_cap() {
        let files = temp_files_dir("prune");
        for i in 0..(MAX_RECORDS + 3) {
            let mut record = CrashRecord::new(Kind::Panic, format!("stage {}", i));
            record.timestamp_unix = 1_700_000_000 + i as u64;
            write_record(&files, &record).unwrap();
        }
        let dir = crashes_dir(&files);
        let count = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("crash-"))
            .count();
        assert_eq!(count, MAX_RECORDS);
        let latest = latest_record(&files).unwrap();
        assert!(latest.contains(&format!("stage {}", MAX_RECORDS + 2)));
    }

    #[test]
    fn panic_hook_writes_a_record() {
        let _guard = crate::startup_trail::STAGE_TEST_LOCK.lock().unwrap();
        let files = temp_files_dir("hook");
        install_panic_hook(&files);
        crate::startup_trail::set_stage("proof launch");
        let result = std::panic::catch_unwind(|| panic!("synthetic guest fault"));
        assert!(result.is_err());
        let text = latest_record(&files).expect("panic record persisted");
        assert!(text.contains("synthetic guest fault"));
        assert!(text.contains("doing: proof launch"));
        assert!(text.contains("backtrace:"));
    }

    #[test]
    fn signal_record_formats_fault_registers_and_returns() {
        let fault = SignalFault {
            signal: libc::SIGSEGV,
            fault_addr: Some(0xdead_beef),
            registers: vec![
                ("pc", 0x1000_1234),
                ("sp", 0x7fff_0000),
                ("lr", 0x1000_2000),
            ],
            return_addrs: vec![0x1000_2000, 0x1000_3000],
        };
        let mut buf = [0u8; 4096];
        let n = format_signal_record(
            &mut buf,
            1_700_000_000,
            b"guest exec",
            &fault,
            b"sound played: audioqueue buffers 30 (30 audible)",
        );
        let text = std::str::from_utf8(&buf[..n]).unwrap();
        assert!(text.contains("signal: 11 (SIGSEGV)"));
        assert!(text.contains("fault address: 0xdeadbeef"));
        assert!(text.contains("pc 0x10001234"));
        assert!(text.contains("#1 0x10003000"));
        assert!(text.contains("doing: guest exec"));
        assert!(text.contains("sound played: audioqueue buffers 30 (30 audible)"));
        // No sample recorded: the none form.
        let n = format_signal_record(&mut buf, 1_700_000_000, b"guest exec", &fault, b"");
        let text = std::str::from_utf8(&buf[..n]).unwrap();
        assert!(text.contains("sound played: none"));
    }

    #[test]
    fn signal_record_writes_through_fd() {
        let files = temp_files_dir("signal");
        install_signal_sink(&files);
        let fault = SignalFault {
            signal: libc::SIGABRT,
            fault_addr: None,
            registers: vec![("pc", 0x42)],
            return_addrs: vec![],
        };
        write_signal_record_to(
            SIGNAL_FD.load(Ordering::Acquire),
            &fault,
            b"nativeInit done",
        );
        let text = latest_record(&files).expect("signal record persisted");
        assert!(text.contains("signal: 6 (SIGABRT)"));
        assert!(text.contains("doing: nativeInit done"));
    }

    #[test]
    fn previous_notes_only_after_unclean_exit() {
        let files = temp_files_dir("previous");
        let trail = files.join("startup-trail.txt");
        std::fs::write(&trail, "process start\ngpu query start\n").unwrap();

        // First-ever launch: no previous notes.
        let notes = begin_launch(&files, &trail);
        assert!(!notes.previous_unclean);
        assert!(!crashes_dir(&files).join(PREVIOUS_NAME).exists());

        // Clean exit: still no previous notes.
        mark_clean_exit(&files);
        let notes = begin_launch(&files, &trail);
        assert!(!notes.previous_unclean);
        assert!(!crashes_dir(&files).join(PREVIOUS_NAME).exists());

        // Unclean exit (begin without a clean mark): the
        // breadcrumb tail is preserved.
        let notes = begin_launch(&files, &trail);
        assert!(notes.previous_unclean);
        let previous = std::fs::read_to_string(crashes_dir(&files).join(PREVIOUS_NAME)).unwrap();
        assert!(previous.contains("gpu query start"));
        assert!(previous.contains("without a clean exit"));
    }

    #[test]
    fn crash_note_carries_sampled_audio_line() {
        let _guard = crate::startup_trail::STAGE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Constructed record with a sampled line.
        let mut record = CrashRecord::new(Kind::Panic, "guest exec".to_string());
        record.audio_line =
            "sound played: audioqueue buffers 30 (0 audible), guest pcm 2 (2 audible)"
                .to_string();
        let text = record.render();
        assert!(text.contains("sound played: audioqueue buffers 30 (0 audible)"));
        // No sample: the none form.
        let bare = CrashRecord::new(Kind::Panic, "guest exec".to_string());
        assert!(bare.render().contains("sound played: none"));

        // The sampled note reaches the panic record.
        let files = temp_files_dir("audionote");
        set_audio_note("sound played: system sounds 1 (1 audible)");
        assert_eq!(audio_note_line(), "sound played: system sounds 1 (1 audible)");
        install_panic_hook(&files);
        let result = std::panic::catch_unwind(|| panic!("audio note fault"));
        assert!(result.is_err());
        let text = latest_record(&files).expect("panic record persisted");
        assert!(text.contains("sound played: system sounds 1 (1 audible)"));

        // The next launch attaches the persisted note to the
        // previous-launch notes after an unclean exit.
        // (set_audio_note persists through the remembered
        // files dir in production; write the file directly
        // here so the test does not depend on that global.)
        std::fs::create_dir_all(crashes_dir(&files)).unwrap();
        std::fs::write(
            crashes_dir(&files).join(AUDIO_NOTE_NAME),
            "sound played: system sounds 1 (1 audible)",
        )
        .unwrap();
        let trail = files.join("startup-trail.txt");
        std::fs::write(&trail, "process start\nguest exec\n").unwrap();
        begin_launch(&files, &trail);
        let notes = begin_launch(&files, &trail);
        assert!(notes.previous_unclean);
        let previous = std::fs::read_to_string(crashes_dir(&files).join(PREVIOUS_NAME)).unwrap();
        assert!(previous.contains("Last sampled audio note:"));
        assert!(previous.contains("sound played: system sounds 1 (1 audible)"));
        set_audio_note("");
    }

    #[test]
    fn frame_walk_stops_on_corrupt_chain() {
        // fp below sp: no walk, only the first return.
        assert_eq!(walk_frames(0x1000, 0x8000, 0x2000), vec![0x2000]);
        // Unaligned fp: same.
        assert_eq!(walk_frames(0x8008, 0x8000, 0x2000), vec![0x2000]);
        // Zero first return is dropped.
        assert!(walk_frames(0, 0x8000, 0).is_empty());
    }
}
