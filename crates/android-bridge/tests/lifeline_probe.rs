//! Life line + data lock process probes.
//!
//! The helper side is this test binary re-exec'd in a
//! probe mode (`IOS_RUNTIME_LIFELINE_PROBE_MODE`); each
//! test checks for probe mode before running assertions,
//! the same shape as the XPC probe.
//!
//! Covered: the parent closes the life pipe while the
//! helper is mid-work and the helper stops inside the
//! clean-stop limit; bytes on the pipe do not trigger
//! the stop; a helper that ignores the stop is hard
//! exited after the limit; a second data-lock acquirer
//! waits out a holder that releases inside the wait; a
//! live holder past the wait refuses with the alive
//! diagnosis; a lock file naming a dead pid with the
//! flock still held by a helper process yields the
//! gone-but-held diagnosis.

use std::io::Write;
use std::os::fd::{AsRawFd, RawFd};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use android_bridge::lifeline::{
    acquire_data_dir_lock_with, lock_file_path, DataLockError, LifePipe, CLEAN_STOP_LIMIT,
    DATA_LOCK_POLL, LIFE_FD, LIFE_FD_ENV, LIFE_HARD_EXIT_CODE,
};

const MODE_ENV: &str = "IOS_RUNTIME_LIFELINE_PROBE_MODE";
const READY_ENV: &str = "IOS_RUNTIME_LIFELINE_PROBE_READY";
const LOCK_DIR_ENV: &str = "IOS_RUNTIME_LIFELINE_PROBE_LOCK_DIR";
const LOCK_HOLD_MS_ENV: &str = "IOS_RUNTIME_LIFELINE_PROBE_LOCK_HOLD_MS";
const LOCK_PID_ENV: &str = "IOS_RUNTIME_LIFELINE_PROBE_LOCK_PID";

fn temp_dir(tag: &str) -> PathBuf {
    // TMPDIR-or-/tmp: std::env::temp_dir() on the Android
    // target falls back to /data/local/tmp when TMPDIR is
    // unset, which CI cannot write.
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let dir = base.join(format!(
        "ios-rt-lifeline-probe-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_ready() {
    if let Ok(path) = std::env::var(READY_ENV) {
        std::fs::write(path, "ready").unwrap();
    }
}

fn wait_ready(path: &PathBuf, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while !path.exists() {
        assert!(Instant::now() < deadline, "probe child became ready");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Probe-child entry. Returns true when this process is
/// a probe child (the caller then returns; child modes
/// exit the process themselves).
fn run_probe_child_if_requested() -> bool {
    let Ok(mode) = std::env::var(MODE_ENV) else {
        return false;
    };
    match mode.as_str() {
        // Busy guest-work stand-in that honors the clean
        // stop: exits 0 once the watcher requests it.
        "life-busy" => {
            android_bridge::lifeline::start_life_watcher_from_env()
                .expect("life watcher starts")
                .expect("life fd present");
            write_ready();
            let mut units = 0u64;
            while !android_bridge::lifeline::life_stop_requested() {
                units += 1;
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(units > 0);
            std::process::exit(0);
        }
        // Work that never checks the stop: only the
        // watcher's hard exit can end this process.
        "life-ignore" => {
            android_bridge::lifeline::start_life_watcher_from_env()
                .expect("life watcher starts")
                .expect("life fd present");
            write_ready();
            std::thread::sleep(Duration::from_secs(30));
            std::process::exit(0);
        }
        // Hold the data flock the way a previous engine
        // tree would, recording the pid the parent named.
        "lock-hold" => {
            let dir = PathBuf::from(std::env::var(LOCK_DIR_ENV).unwrap());
            let hold_ms: u64 = std::env::var(LOCK_HOLD_MS_ENV)
                .unwrap()
                .parse()
                .unwrap();
            let pid_arg: i32 = std::env::var(LOCK_PID_ENV)
                .unwrap()
                .parse()
                .unwrap();
            // i32::MIN is the probe's "record your own
            // pid" sentinel (the parent cannot know the
            // child pid before spawn).
            let pid_to_write = if pid_arg == i32::MIN {
                std::process::id() as i32
            } else {
                pid_arg
            };
            std::fs::create_dir_all(&dir).unwrap();
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .open(lock_file_path(&dir))
                .unwrap();
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
            assert_eq!(rc, 0, "probe holder flocks");
            file.set_len(0).unwrap();
            write!(file, "{pid_to_write}\n").unwrap();
            file.flush().unwrap();
            write_ready();
            std::thread::sleep(Duration::from_millis(hold_ms));
            drop(file);
            std::process::exit(0);
        }
        other => panic!("unknown probe mode {other}"),
    }
}

/// Re-exec this test binary for one test in probe mode,
/// through the aarch64 runner when one is configured
/// (the same runner handling the XPC spawn uses).
fn probe_command(test_name: &str) -> std::process::Command {
    let exe = std::env::current_exe().unwrap();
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
    cmd.args(["--exact", test_name, "--nocapture"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit());
    cmd
}

/// Spawn a life-line probe child with the pipe read end
/// on [`LIFE_FD`], mirroring `spawn_helper`'s placement
/// and child-copy close.
fn spawn_life_child(test_name: &str, mode: &str, ready: &PathBuf) -> (LifePipe, std::process::Child) {
    let (life, life_read) = LifePipe::new().unwrap();
    let life_read_fd: RawFd = life_read.as_raw_fd();
    let life_write_fd = life.write_fd();
    let mut cmd = probe_command(test_name);
    cmd.env(MODE_ENV, mode)
        .env(READY_ENV, ready)
        .env(LIFE_FD_ENV, LIFE_FD.to_string());
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(move || {
            // Stage above the target first: the write end
            // can sit on LIFE_FD itself, and dup2 would
            // replace it; closing it afterwards would
            // close the life read end.
            let life = libc::fcntl(life_read_fd, libc::F_DUPFD_CLOEXEC, 10);
            if life < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::dup2(life, LIFE_FD) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let flags = libc::fcntl(LIFE_FD, libc::F_GETFD);
            if flags >= 0 {
                libc::fcntl(LIFE_FD, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
            }
            libc::close(life);
            if life_write_fd != LIFE_FD {
                libc::close(life_write_fd);
            }
            if life_read_fd != LIFE_FD {
                libc::close(life_read_fd);
            }
            Ok(())
        });
    }
    let child = cmd.spawn().expect("probe child spawns");
    drop(life_read);
    (life, child)
}

fn wait_child_exit(child: &mut std::process::Child, timeout: Duration) -> std::process::ExitStatus {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(Instant::now() < deadline, "probe child exits in time");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn life_pipe_close_stops_busy_helper_inside_the_limit() {
    if run_probe_child_if_requested() {
        return;
    }
    let dir = temp_dir("life-busy");
    let ready = dir.join("ready");
    let (life, mut child) = spawn_life_child(
        "life_pipe_close_stops_busy_helper_inside_the_limit",
        "life-busy",
        &ready,
    );
    wait_ready(&ready, Duration::from_secs(10));
    // Bytes on the line are drained and dropped: the
    // busy helper keeps running.
    for _ in 0..5 {
        life.write_bytes(b"not a signal").unwrap();
        std::thread::sleep(Duration::from_millis(60));
        assert!(
            child.try_wait().unwrap().is_none(),
            "bytes on the life pipe do not stop the helper"
        );
    }
    // Parent death: closing the write end stops the
    // helper inside the clean-stop limit, cleanly.
    let closed_at = Instant::now();
    life.close();
    let status = wait_child_exit(&mut child, CLEAN_STOP_LIMIT + Duration::from_secs(5));
    let stopped_in = closed_at.elapsed();
    assert!(
        stopped_in < CLEAN_STOP_LIMIT,
        "helper stops inside the limit: {stopped_in:?}"
    );
    assert_eq!(
        status.code(),
        Some(0),
        "clean stop wins over the hard exit"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn life_pipe_hard_exits_a_helper_that_ignores_the_stop() {
    if run_probe_child_if_requested() {
        return;
    }
    let dir = temp_dir("life-ignore");
    let ready = dir.join("ready");
    let (life, mut child) = spawn_life_child(
        "life_pipe_hard_exits_a_helper_that_ignores_the_stop",
        "life-ignore",
        &ready,
    );
    wait_ready(&ready, Duration::from_secs(10));
    let closed_at = Instant::now();
    life.close();
    let status = wait_child_exit(&mut child, CLEAN_STOP_LIMIT + Duration::from_secs(5));
    let stopped_in = closed_at.elapsed();
    assert!(
        stopped_in >= CLEAN_STOP_LIMIT - Duration::from_millis(200),
        "the clean-stop limit is granted first: {stopped_in:?}"
    );
    assert!(
        stopped_in < CLEAN_STOP_LIMIT + Duration::from_secs(2),
        "hard exit follows the limit: {stopped_in:?}"
    );
    assert_eq!(
        status.code(),
        Some(LIFE_HARD_EXIT_CODE),
        "hard exit code after the limit"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn spawn_lock_holder(
    test_name: &str,
    dir: &PathBuf,
    hold_ms: u64,
    pid_to_write: i32,
) -> (std::process::Child, PathBuf) {
    let ready = dir.join("ready");
    let mut cmd = probe_command(test_name);
    cmd.env(MODE_ENV, "lock-hold")
        .env(READY_ENV, &ready)
        .env(LOCK_DIR_ENV, dir)
        .env(LOCK_HOLD_MS_ENV, hold_ms.to_string())
        .env(LOCK_PID_ENV, pid_to_write.to_string());
    let child = cmd.spawn().expect("lock holder spawns");
    wait_ready(&ready, Duration::from_secs(10));
    (child, ready)
}

#[test]
fn data_lock_waits_out_a_dying_holder_process() {
    if run_probe_child_if_requested() {
        return;
    }
    let dir = temp_dir("lock-wait-out");
    let (mut holder, _ready) =
        spawn_lock_holder("data_lock_waits_out_a_dying_holder_process", &dir, 700, i32::MIN);
    let started = Instant::now();
    let lock = acquire_data_dir_lock_with(&dir, Duration::from_secs(10), DATA_LOCK_POLL)
        .expect("second starter succeeds after the holder releases");
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_millis(400),
        "second starter waited out the holder: {waited:?}"
    );
    drop(lock);
    let _ = wait_child_exit(&mut holder, Duration::from_secs(5));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn data_lock_live_holder_process_refuses_alive() {
    if run_probe_child_if_requested() {
        return;
    }
    let dir = temp_dir("lock-alive");
    // i32::MIN tells the holder to record its own pid.
    let (mut holder, _ready) = spawn_lock_holder(
        "data_lock_live_holder_process_refuses_alive",
        &dir,
        10_000,
        i32::MIN,
    );
    let err = acquire_data_dir_lock_with(&dir, Duration::from_millis(400), DATA_LOCK_POLL)
        .err()
        .expect("live holder refuses");
    match err {
        DataLockError::HeldByLivePid { pid, .. } => {
            assert_eq!(pid, holder.id() as i32, "alive diagnosis names the holder");
        }
        other => panic!("expected alive diagnosis, got {other}"),
    }
    holder.kill().unwrap();
    let _ = wait_child_exit(&mut holder, Duration::from_secs(5));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn data_lock_gone_pid_with_flock_held_refuses_gone() {
    if run_probe_child_if_requested() {
        return;
    }
    let dir = temp_dir("lock-gone");
    // A certainly-dead pid: a reaped child of this test.
    // Spawn through probe_command so the aarch64 runner
    // prefixes the exec under qemu (a direct exec of the
    // test binary fails ENOENT there).
    let mut reaped = probe_command("data_lock_gone_pid_with_flock_held_refuses_gone")
        .arg("--list")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let dead = reaped.id() as i32;
    reaped.wait().unwrap();
    // The helper process holds the flock while the lock
    // file names the dead pid: the holder's helpers
    // outlived the holder.
    let (mut holder, _ready) =
        spawn_lock_holder("data_lock_gone_pid_with_flock_held_refuses_gone", &dir, 10_000, dead);
    let err = acquire_data_dir_lock_with(&dir, Duration::from_millis(400), DATA_LOCK_POLL)
        .err()
        .expect("gone holder refuses");
    match err {
        DataLockError::HeldByGonePid { pid, .. } => {
            assert_eq!(pid, Some(dead), "gone diagnosis names the dead pid");
        }
        other => panic!("expected gone diagnosis, got {other}"),
    }
    holder.kill().unwrap();
    let _ = wait_child_exit(&mut holder, Duration::from_secs(5));
    let _ = std::fs::remove_dir_all(&dir);
}
