//! Life line and guest data-dir lock.
//!
//! Semantics from the asoft-hosted reference note
//! (`docs/reference/asoft-ios-android.md`, Round 12 update;
//! MIT, behavior oracle only, no code copied):
//!
//! - Life line: the parent holds the write end of a
//!   dedicated pipe; the helper receives the read end on
//!   [`LIFE_FD`] and a watcher thread polls it. Bytes on
//!   the pipe are drained and dropped. EOF/HUP/error means
//!   the parent is gone: the watcher requests a clean stop
//!   of the guest session and hard-exits the process if it
//!   is still alive after [`CLEAN_STOP_LIMIT`]. The watcher
//!   runs on its own thread and never touches the XPC
//!   socket, so it fires while the guest is busy.
//! - Data lock: an `flock` on the guest data directory,
//!   retried for up to [`DATA_LOCK_WAIT`] while a previous
//!   holder is going away. A refusal after the wait names
//!   the holder pid from the lock file and separates "pid
//!   alive" from "pid gone, its helper processes still
//!   hold the lock".

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Helper-side descriptor for the life pipe read end.
/// The XPC socketpair is fd 3; the life line is fd 4.
pub const LIFE_FD: RawFd = 4;

/// Environment variable naming the life descriptor in the
/// helper process.
pub const LIFE_FD_ENV: &str = "IOS_RUNTIME_LIFE_FD";

/// Environment variable overriding the guest data
/// directory. Unset, the data directory is the per-process
/// sandbox base under `TMPDIR`.
pub const DATA_DIR_ENV: &str = "IOS_RUNTIME_DATA_DIR";

/// Grace between the clean-stop request and the hard
/// exit when the life line dies.
pub const CLEAN_STOP_LIMIT: Duration = Duration::from_secs(3);

/// How long data-lock acquisition waits out a previous
/// holder before refusing.
pub const DATA_LOCK_WAIT: Duration = Duration::from_secs(15);

/// Poll cadence while waiting for the data lock.
pub const DATA_LOCK_POLL: Duration = Duration::from_millis(50);

/// Watcher poll timeout; bounds how long a death can go
/// unnoticed when no event wakes the poll.
pub const LIFE_POLL_MS: i32 = 100;

/// Exit code used by the hard exit after the clean-stop
/// limit expires.
pub const LIFE_HARD_EXIT_CODE: i32 = 70;

/// Lock file name inside the guest data directory.
pub const LOCK_FILE_NAME: &str = ".ios-runtime-data.lock";

// ---- life pipe, parent side ----

/// The parent's end of a helper's life line. Dropping it
/// closes the write end, which is the death signal; the
/// parent's own death closes it the same way.
pub struct LifePipe {
    write: OwnedFd,
}

impl LifePipe {
    /// Create a life pipe. Both ends start `CLOEXEC`: the
    /// write end must never be inherited across an exec
    /// (a child holding it would keep the line alive
    /// forever), and the read end is placed on [`LIFE_FD`]
    /// explicitly by the spawn path.
    pub fn new() -> io::Result<(LifePipe, OwnedFd)> {
        let mut fds = [0 as RawFd; 2];
        let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        Ok((LifePipe { write }, read))
    }

    pub fn write_fd(&self) -> RawFd {
        self.write.as_raw_fd()
    }

    /// Write bytes onto the line. The parent normally
    /// never writes; the watcher drains and drops bytes,
    /// so writes are not a signal. Used by probes.
    pub fn write_bytes(&self, bytes: &[u8]) -> io::Result<usize> {
        let rc = unsafe {
            libc::write(
                self.write.as_raw_fd(),
                bytes.as_ptr() as *const libc::c_void,
                bytes.len(),
            )
        };
        if rc < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(rc as usize)
        }
    }

    /// Close the write end now: the helper sees EOF and
    /// stops.
    pub fn close(self) {}
}

// ---- life watcher, helper side ----

static LIFE_STOP_REQUESTED: std::sync::OnceLock<Arc<AtomicBool>> =
    std::sync::OnceLock::new();
static LIFE_FD_HELD: AtomicI32 = AtomicI32::new(-1);

fn global_stop_flag() -> Arc<AtomicBool> {
    LIFE_STOP_REQUESTED
        .get_or_init(|| Arc::new(AtomicBool::new(false)))
        .clone()
}

/// True once the life line died and a clean stop was
/// requested. Guest dispatch and the XPC serve loop check
/// this to unwind the session.
pub fn life_stop_requested() -> bool {
    global_stop_flag().load(Ordering::SeqCst)
}

/// Request the clean stop (the watcher's death path; also
/// usable by tests of the global flag).
pub fn request_life_stop() {
    global_stop_flag().store(true, Ordering::SeqCst);
}

/// The life descriptor this process watches, if any. The
/// spawn path closes this copy in grandchildren.
pub fn current_life_fd() -> Option<RawFd> {
    let fd = LIFE_FD_HELD.load(Ordering::SeqCst);
    if fd > 2 {
        Some(fd)
    } else {
        None
    }
}

/// A life descriptor is trusted only when it is above the
/// stdio range and actually open.
pub fn validate_life_fd(fd: RawFd) -> bool {
    fd > 2 && unsafe { libc::fcntl(fd, libc::F_GETFD) } >= 0
}

/// Watch `fd` on a dedicated thread. On death (EOF, HUP,
/// or a poll/read error other than interruption) the
/// thread sets `stop`, waits `clean_limit` for the
/// process to stop cleanly, then runs `hard_exit`. Bytes
/// arriving on the pipe are drained and dropped; they
/// never trigger the stop.
///
/// The descriptor is set nonblocking and `CLOEXEC` here,
/// so processes this helper spawns do not inherit the
/// read copy (the spawn path hands each new helper its
/// own line on [`LIFE_FD`] instead).
pub fn watch_life_fd(
    fd: RawFd,
    stop: Arc<AtomicBool>,
    clean_limit: Duration,
    hard_exit: impl FnOnce() + Send + 'static,
) -> io::Result<std::thread::JoinHandle<()>> {
    if !validate_life_fd(fd) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("life fd {fd} is not an open descriptor above stdio"),
        ));
    }
    unsafe {
        let fd_flags = libc::fcntl(fd, libc::F_GETFD);
        if fd_flags >= 0 {
            libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC);
        }
        let fl_flags = libc::fcntl(fd, libc::F_GETFL);
        if fl_flags >= 0 {
            libc::fcntl(fd, libc::F_SETFL, fl_flags | libc::O_NONBLOCK);
        }
    }
    let handle = std::thread::Builder::new()
        .name("life-watcher".to_string())
        .spawn(move || {
            watch_loop(fd);
            stop.store(true, Ordering::SeqCst);
            std::thread::sleep(clean_limit);
            hard_exit();
        })?;
    Ok(handle)
}

/// Poll until the line dies. Returns on EOF/HUP/error;
/// drains and drops any bytes meanwhile.
fn watch_loop(fd: RawFd) {
    let mut buf = [0u8; 256];
    loop {
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, LIFE_POLL_MS) };
        if rc < 0 {
            if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return;
        }
        if rc == 0 {
            continue;
        }
        let revents = pfd.revents;
        if revents & libc::POLLIN != 0 {
            loop {
                let n = unsafe {
                    libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len())
                };
                if n == 0 {
                    return; // EOF: every write end is gone.
                }
                if n < 0 {
                    let err = io::Error::last_os_error();
                    match err.raw_os_error() {
                        Some(libc::EINTR) => continue,
                        Some(libc::EAGAIN) => break,
                        _ => return,
                    }
                }
                // Bytes are drained and dropped: not a signal.
            }
        }
        if revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
            return;
        }
    }
}

/// Start the watcher from [`LIFE_FD_ENV`]. Absent
/// variable: no watcher (a process that was not spawned
/// with a life line). Present but invalid: an error, so
/// the helper refuses to run on a broken spawn contract
/// instead of trusting a stray descriptor.
pub fn start_life_watcher_from_env() -> Result<Option<std::thread::JoinHandle<()>>, String> {
    let Some(raw) = std::env::var_os(LIFE_FD_ENV) else {
        return Ok(None);
    };
    let fd: RawFd = raw
        .to_string_lossy()
        .trim()
        .parse()
        .map_err(|_| format!("{LIFE_FD_ENV} is not a descriptor number"))?;
    if !validate_life_fd(fd) {
        return Err(format!(
            "{LIFE_FD_ENV}={fd} is not an open descriptor above stdio"
        ));
    }
    LIFE_FD_HELD.store(fd, Ordering::SeqCst);
    let handle = watch_life_fd(fd, global_stop_flag(), CLEAN_STOP_LIMIT, || {
        eprintln!(
            "life line: parent gone and clean stop did not finish inside {:?}; exiting",
            CLEAN_STOP_LIMIT
        );
        std::process::exit(LIFE_HARD_EXIT_CODE);
    })
    .map_err(|e| format!("life watcher: {e}"))?;
    Ok(Some(handle))
}

// ---- guest data directory + lock ----

/// The guest data directory for this process: the
/// [`DATA_DIR_ENV`] override when set, else the
/// per-process sandbox base under `TMPDIR` (the existing
/// plumbing the defaults persistence already uses).
pub fn guest_data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os(DATA_DIR_ENV).filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    // Default to the sandbox base the session actually uses
    // (launcher override included), so the data lock guards
    // the same directory the guest writes to.
    crate::guest_libsystem::sandbox_base()
}

/// Lock file path for a data directory.
pub fn lock_file_path(dir: &Path) -> PathBuf {
    dir.join(LOCK_FILE_NAME)
}

/// Why a data-lock acquisition refused.
#[derive(Debug)]
pub enum DataLockError {
    /// The holder pid from the lock file is still alive.
    HeldByLivePid { pid: i32, lock_path: PathBuf },
    /// The holder pid is gone but the flock is still
    /// held: the holder's helper processes outlived it.
    HeldByGonePid {
        pid: Option<i32>,
        lock_path: PathBuf,
    },
    Io(io::Error),
}

impl std::fmt::Display for DataLockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DataLockError::HeldByLivePid { pid, lock_path } => write!(
                f,
                "guest data lock {} held by live pid {pid}",
                lock_path.display()
            ),
            DataLockError::HeldByGonePid { pid, lock_path } => match pid {
                Some(pid) => write!(
                    f,
                    "guest data lock {} held but holder pid {pid} is gone \
                     (its helper processes still hold the lock)",
                    lock_path.display()
                ),
                None => write!(
                    f,
                    "guest data lock {} held but no holder pid is recorded \
                     (holder gone, helper processes may still hold the lock)",
                    lock_path.display()
                ),
            },
            DataLockError::Io(e) => write!(f, "guest data lock: {e}"),
        }
    }
}

impl std::error::Error for DataLockError {}

struct HeldLock {
    file: File,
    refs: usize,
}

/// Locks this process holds, by canonical data directory.
/// Sessions in one process share the lock (refcounted);
/// other processes contend on the flock itself.
static HELD_LOCKS: Mutex<Option<HashMap<PathBuf, HeldLock>>> = Mutex::new(None);

/// A held guest data-dir lock. The flock is released
/// when the last guard for the directory drops.
pub struct DataDirLock {
    dir: PathBuf,
}

impl Drop for DataDirLock {
    fn drop(&mut self) {
        let mut guard = HELD_LOCKS.lock().unwrap();
        if let Some(map) = guard.as_mut() {
            if let Some(held) = map.get_mut(&self.dir) {
                held.refs = held.refs.saturating_sub(1);
                if held.refs == 0 {
                    if let Some(held) = map.remove(&self.dir) {
                        unsafe {
                            libc::flock(held.file.as_raw_fd(), libc::LOCK_UN);
                        }
                        drop(held.file);
                    }
                }
            }
        }
    }
}

/// Acquire the data-dir lock with the default bounded
/// wait ([`DATA_LOCK_WAIT`]).
pub fn acquire_data_dir_lock(dir: &Path) -> Result<DataDirLock, DataLockError> {
    acquire_data_dir_lock_with(dir, DATA_LOCK_WAIT, DATA_LOCK_POLL)
}

/// Acquire the data-dir lock, retrying while a previous
/// holder is going away. On success our pid is written
/// into the lock file. After the wait, the refusal
/// separates a live holder pid from a gone pid whose
/// helpers still hold the flock.
pub fn acquire_data_dir_lock_with(
    dir: &Path,
    wait: Duration,
    poll: Duration,
) -> Result<DataDirLock, DataLockError> {
    std::fs::create_dir_all(dir).map_err(DataLockError::Io)?;
    let key = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let lock_path = lock_file_path(&key);
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(DataLockError::Io)?;
    let deadline = Instant::now() + wait;
    loop {
        // Same-process re-entry: another session here
        // already holds this directory's lock.
        {
            let mut guard = HELD_LOCKS.lock().unwrap();
            let map = guard.get_or_insert_with(HashMap::new);
            if let Some(held) = map.get_mut(&key) {
                held.refs += 1;
                return Ok(DataDirLock { dir: key });
            }
        }
        let rc = unsafe {
            libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB)
        };
        if rc == 0 {
            write_lock_pid(&mut file).map_err(DataLockError::Io)?;
            let mut guard = HELD_LOCKS.lock().unwrap();
            let map = guard.get_or_insert_with(HashMap::new);
            if let Some(held) = map.get_mut(&key) {
                // Another thread in this process won the
                // flock first; share its hold and release
                // ours (closing `file` drops our flock).
                held.refs += 1;
                return Ok(DataDirLock { dir: key });
            }
            map.insert(key.clone(), HeldLock { file, refs: 1 });
            return Ok(DataDirLock { dir: key });
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EWOULDBLOCK) {
            return Err(DataLockError::Io(err));
        }
        if Instant::now() >= deadline {
            return Err(diagnose_holder(&lock_path));
        }
        std::thread::sleep(poll);
    }
}

fn write_lock_pid(file: &mut File) -> io::Result<()> {
    file.seek(SeekFrom::Start(0))?;
    file.set_len(0)?;
    write!(file, "{}\n", std::process::id())?;
    file.flush()?;
    file.sync_all()
}

/// Read the holder pid recorded in the lock file.
fn read_lock_pid(lock_path: &Path) -> Option<i32> {
    let mut text = String::new();
    File::open(lock_path).ok()?.read_to_string(&mut text).ok()?;
    text.split_whitespace().next()?.parse::<i32>().ok().filter(|pid| *pid > 0)
}

/// `kill(pid, 0)` liveness: success or `EPERM` means the
/// process exists; `ESRCH` means it is gone.
fn pid_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    let rc = unsafe { libc::kill(pid, 0) };
    if rc == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn diagnose_holder(lock_path: &Path) -> DataLockError {
    let pid = read_lock_pid(lock_path);
    match pid {
        Some(pid) if pid_alive(pid) => DataLockError::HeldByLivePid {
            pid,
            lock_path: lock_path.to_path_buf(),
        },
        other => DataLockError::HeldByGonePid {
            pid: other,
            lock_path: lock_path.to_path_buf(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ios-rt-lifeline-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A pid that is certainly dead: a reaped child.
    fn dead_pid() -> i32 {
        let exe = std::env::current_exe().unwrap();
        let mut child = std::process::Command::new(exe)
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        child.wait().unwrap();
        assert!(!pid_alive(pid), "reaped child pid {pid} reads dead");
        pid
    }

    #[test]
    fn validate_life_fd_rejects_stdio_and_closed() {
        assert!(!validate_life_fd(0));
        assert!(!validate_life_fd(1));
        assert!(!validate_life_fd(2));
        assert!(!validate_life_fd(-1));
        let (pipe, read) = LifePipe::new().unwrap();
        assert!(validate_life_fd(read.as_raw_fd()));
        let read_fd = read.as_raw_fd();
        drop(read);
        assert!(!validate_life_fd(read_fd), "closed fd rejected");
        drop(pipe);
    }

    #[test]
    fn watcher_bytes_do_not_trigger_stop_but_eof_does() {
        let (pipe, read) = LifePipe::new().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel::<Instant>();
        let limit = Duration::from_millis(300);
        let watcher = watch_life_fd(read.as_raw_fd(), stop.clone(), limit, move || {
            let _ = tx.send(Instant::now());
        })
        .unwrap();
        // Bytes are drained and dropped, never a signal.
        for _ in 0..6 {
            pipe.write_bytes(b"still here").unwrap();
            std::thread::sleep(Duration::from_millis(50));
            assert!(!stop.load(Ordering::SeqCst), "bytes must not stop");
        }
        let closed_at = Instant::now();
        pipe.close();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !stop.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "stop requested after EOF");
            std::thread::sleep(Duration::from_millis(5));
        }
        let stop_at = Instant::now();
        assert!(
            stop_at - closed_at < Duration::from_secs(1),
            "stop follows EOF promptly"
        );
        // The hard exit waits out the clean-stop limit.
        let hard_at = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("hard exit runs after the limit");
        assert!(
            hard_at - stop_at >= limit - Duration::from_millis(50),
            "hard exit respects the clean-stop limit: {:?}",
            hard_at - stop_at
        );
        watcher.join().unwrap();
    }

    #[test]
    fn watcher_stops_busy_work_inside_the_limit() {
        let (pipe, read) = LifePipe::new().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let limit = Duration::from_millis(1500);
        let (tx, _rx) = mpsc::channel::<Instant>();
        let watcher = watch_life_fd(read.as_raw_fd(), stop.clone(), limit, move || {
            let _ = tx.send(Instant::now());
        })
        .unwrap();
        // Busy guest-work stand-in: runs until the stop
        // request, checking between work units.
        let work = Arc::new(AtomicBool::new(false));
        let work_flag = work.clone();
        let stop_flag = stop.clone();
        let busy = std::thread::spawn(move || {
            let mut units = 0u64;
            while !stop_flag.load(Ordering::SeqCst) {
                units += 1;
                std::thread::sleep(Duration::from_millis(5));
            }
            work_flag.store(true, Ordering::SeqCst);
            units
        });
        std::thread::sleep(Duration::from_millis(120));
        let closed_at = Instant::now();
        pipe.close();
        let units = busy.join().unwrap();
        let stopped_in = closed_at.elapsed();
        assert!(units > 0, "busy work was mid-flight");
        assert!(work.load(Ordering::SeqCst), "busy work stopped cleanly");
        assert!(
            stopped_in < limit,
            "helper stops inside the limit: {stopped_in:?}"
        );
        watcher.join().unwrap();
    }

    #[test]
    fn watcher_hard_exits_when_work_ignores_the_stop() {
        let (pipe, read) = LifePipe::new().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let limit = Duration::from_millis(300);
        let (tx, rx) = mpsc::channel::<Instant>();
        let watcher = watch_life_fd(read.as_raw_fd(), stop.clone(), limit, move || {
            let _ = tx.send(Instant::now());
        })
        .unwrap();
        let busy_done = Arc::new(AtomicBool::new(false));
        let busy_flag = busy_done.clone();
        let busy = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1500));
            busy_flag.store(true, Ordering::SeqCst);
        });
        let closed_at = Instant::now();
        pipe.close();
        let hard_at = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("hard exit fires");
        assert!(
            hard_at - closed_at < Duration::from_secs(1),
            "hard exit inside limit plus poll slack: {:?}",
            hard_at - closed_at
        );
        assert!(
            !busy_done.load(Ordering::SeqCst),
            "hard exit fires while ignoring work still runs"
        );
        busy.join().unwrap();
        watcher.join().unwrap();
    }

    /// Hold the flock the way another process would: raw
    /// open + flock + pid write, released after `hold`.
    fn raw_hold_lock(dir: &Path, pid_to_write: i32, hold: Duration) -> std::thread::JoinHandle<()> {
        let lock_path = lock_file_path(dir);
        std::thread::spawn(move || {
            let mut file = OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .open(&lock_path)
                .unwrap();
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
            assert_eq!(rc, 0, "raw holder flocks");
            file.set_len(0).unwrap();
            write!(file, "{pid_to_write}\n").unwrap();
            file.flush().unwrap();
            std::thread::sleep(hold);
            drop(file);
        })
    }

    #[test]
    fn lock_second_acquirer_waits_out_a_dying_holder() {
        let dir = temp_dir("wait-out");
        let holder = raw_hold_lock(&dir, std::process::id() as i32, Duration::from_millis(400));
        std::thread::sleep(Duration::from_millis(50));
        let started = Instant::now();
        let lock = acquire_data_dir_lock_with(&dir, Duration::from_secs(5), DATA_LOCK_POLL)
            .expect("acquire succeeds after the holder releases");
        let waited = started.elapsed();
        assert!(
            waited >= Duration::from_millis(250),
            "acquirer waited for the holder: {waited:?}"
        );
        assert_eq!(
            read_lock_pid(&lock_file_path(&dir)),
            Some(std::process::id() as i32),
            "our pid recorded on acquisition"
        );
        drop(lock);
        holder.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lock_live_holder_refuses_with_alive_diagnosis() {
        let dir = temp_dir("alive");
        let holder = raw_hold_lock(&dir, std::process::id() as i32, Duration::from_millis(900));
        std::thread::sleep(Duration::from_millis(50));
        let err = acquire_data_dir_lock_with(&dir, Duration::from_millis(300), DATA_LOCK_POLL)
            .err()
            .expect("live holder refuses");
        match err {
            DataLockError::HeldByLivePid { pid, .. } => {
                assert_eq!(pid, std::process::id() as i32);
            }
            other => panic!("expected alive diagnosis, got {other}"),
        }
        holder.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lock_gone_pid_refuses_with_gone_diagnosis() {
        let dir = temp_dir("gone");
        let gone = dead_pid();
        let holder = raw_hold_lock(&dir, gone, Duration::from_millis(900));
        std::thread::sleep(Duration::from_millis(50));
        let err = acquire_data_dir_lock_with(&dir, Duration::from_millis(300), DATA_LOCK_POLL)
            .err()
            .expect("gone holder refuses");
        match err {
            DataLockError::HeldByGonePid { pid, .. } => {
                assert_eq!(pid, Some(gone));
            }
            other => panic!("expected gone diagnosis, got {other}"),
        }
        holder.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lock_releases_on_drop_and_reenters_in_process() {
        let dir = temp_dir("reentry");
        let first = acquire_data_dir_lock_with(&dir, Duration::from_millis(200), DATA_LOCK_POLL)
            .unwrap();
        assert_eq!(
            read_lock_pid(&lock_file_path(&dir)),
            Some(std::process::id() as i32)
        );
        // Same-process re-entry shares the hold at once.
        let started = Instant::now();
        let second = acquire_data_dir_lock_with(&dir, Duration::from_millis(200), DATA_LOCK_POLL)
            .unwrap();
        assert!(started.elapsed() < Duration::from_millis(200));
        drop(first);
        // The second guard still holds the flock.
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(lock_file_path(&dir))
            .unwrap();
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        assert_ne!(rc, 0, "flock still held by the second guard");
        drop(second);
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        assert_eq!(rc, 0, "flock released after the last guard drops");
        drop(file);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
