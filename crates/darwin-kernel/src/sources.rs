//! GCD dispatch sources: timers and file-descriptor monitors.
//!
//! A `dispatch_source` watches something and runs a handler when
//! it fires. The timer source runs on a caller-controlled clock,
//! the same clock the rest of the runtime uses, so tests advance
//! time by hand instead of sleeping. The fd source monitors a
//! real file descriptor with `poll(2)`: it reports readable when
//! the descriptor has data, which is how a guest watches a pipe
//! or socket. Both sources are cancelled explicitly; a cancelled
//! source never fires again.

use crate::DarwinError;
use std::os::unix::io::RawFd;

/// One timer dispatch source. `interval_ms` is the period;
/// `next_fire_ms` is the next fire time on the caller-controlled
/// clock. `advance` moves the clock and records every fire time.
#[derive(Debug)]
pub struct DispatchSourceTimer {
    pub interval_ms: u64,
    pub next_fire_ms: u64,
    pub cancelled: bool,
    /// Fire times, in order.
    pub fired_at: Vec<u64>,
}

impl DispatchSourceTimer {
    pub fn new(interval_ms: u64, start_ms: u64) -> Self {
        Self {
            interval_ms,
            next_fire_ms: start_ms.saturating_add(interval_ms),
            cancelled: false,
            fired_at: Vec::new(),
        }
    }

    pub fn fire_count(&self) -> usize {
        self.fired_at.len()
    }

    /// Advance the clock to `now_ms`, firing once per elapsed
    /// interval. A zero interval never fires: it would fire
    /// forever at one instant.
    pub fn advance(&mut self, now_ms: u64) -> Vec<u64> {
        let mut fired = Vec::new();
        if self.cancelled || self.interval_ms == 0 {
            return fired;
        }
        while self.next_fire_ms <= now_ms {
            fired.push(self.next_fire_ms);
            self.fired_at.push(self.next_fire_ms);
            self.next_fire_ms = self.next_fire_ms.saturating_add(self.interval_ms);
        }
        fired
    }

    pub fn cancel(&mut self) {
        self.cancelled = true;
    }
}

/// One file-descriptor dispatch source. It watches `fd` for
/// readability with a real `poll(2)` call and reports whether the
/// descriptor is ready.
#[derive(Debug)]
pub struct DispatchSourceFd {
    pub fd: RawFd,
    pub cancelled: bool,
    /// How many times `poll_once` reported the fd readable.
    pub readable_count: u64,
}

impl DispatchSourceFd {
    pub fn new(fd: RawFd) -> Self {
        Self {
            fd,
            cancelled: false,
            readable_count: 0,
        }
    }

    /// Poll once with the given timeout. Returns true when the fd
    /// is readable. A cancelled source returns false without
    /// polling; a bad fd is a typed error.
    pub fn poll_once(&mut self, timeout_ms: i32) -> Result<bool, DarwinError> {
        if self.cancelled {
            return Ok(false);
        }
        let mut pfd = libc::pollfd {
            fd: self.fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: pfd points at one valid pollfd; poll reads it
        // and writes revents. timeout is in milliseconds.
        let ret = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if ret < 0 {
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            return Err(DarwinError::SystemCall {
                call: "poll",
                errno,
            });
        }
        if ret == 0 {
            return Ok(false);
        }
        if pfd.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
            return Err(DarwinError::InvalidArgument {
                call: "dispatch_source fd",
                value: self.fd as u64,
            });
        }
        let ready = pfd.revents & libc::POLLIN != 0;
        if ready {
            self.readable_count += 1;
        }
        Ok(ready)
    }

    pub fn cancel(&mut self) {
        self.cancelled = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_fires_once_per_interval_on_the_caller_clock() {
        let mut timer = DispatchSourceTimer::new(100, 0);
        assert!(timer.advance(50).is_empty());
        assert_eq!(timer.advance(250), vec![100, 200]);
        assert_eq!(timer.fire_count(), 2);
        assert_eq!(timer.advance(300), vec![300]);
        assert_eq!(timer.fire_count(), 3);
    }

    #[test]
    fn timer_cancel_stops_firing() {
        let mut timer = DispatchSourceTimer::new(100, 0);
        timer.advance(150);
        timer.cancel();
        assert!(timer.advance(10_000).is_empty());
        assert_eq!(timer.fire_count(), 1);
    }

    #[test]
    fn timer_zero_interval_never_fires() {
        let mut timer = DispatchSourceTimer::new(0, 0);
        assert!(timer.advance(10_000).is_empty());
    }

    #[test]
    fn fd_source_reports_pipe_readable_only_when_data_is_waiting() {
        let (read_end, write_end) = nix_pipe();
        let mut source = DispatchSourceFd::new(read_end);
        assert!(!source.poll_once(0).unwrap());
        assert_eq!(source.readable_count, 0);
        let written = unsafe { libc::write(write_end, b"42".as_ptr() as *const libc::c_void, 2) };
        assert_eq!(written, 2);
        assert!(source.poll_once(0).unwrap());
        assert_eq!(source.readable_count, 1);
        unsafe {
            libc::close(read_end);
            libc::close(write_end);
        }
    }

    #[test]
    fn fd_source_cancel_skips_poll() {
        let (read_end, write_end) = nix_pipe();
        let mut source = DispatchSourceFd::new(read_end);
        source.cancel();
        let written = unsafe { libc::write(write_end, b"x".as_ptr() as *const libc::c_void, 1) };
        assert_eq!(written, 1);
        assert!(!source.poll_once(0).unwrap());
        assert_eq!(source.readable_count, 0);
        unsafe {
            libc::close(read_end);
            libc::close(write_end);
        }
    }

    fn nix_pipe() -> (RawFd, RawFd) {
        let mut fds = [0 as RawFd; 2];
        let ret = unsafe { libc::pipe(fds.as_mut_ptr()) };
        assert_eq!(ret, 0, "pipe() must succeed in tests");
        (fds[0], fds[1])
    }

}
