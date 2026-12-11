//! Timing for host mapping teardowns.
//!
//! A host `munmap` walks the process's mappings under the kernel's
//! mapping lock, which every thread that maps or faults in a page
//! waits on. A large guest teardown — a `mach_vm_deallocate` of a
//! big region, a surface let go during present — can therefore
//! stall work that never touched the memory being unmapped, and
//! without timing the stall is invisible: launch and frame
//! measurements cannot attribute the wait.
//!
//! This module is measurement only. Every timed teardown updates
//! process-wide counts: how many teardowns ran, their total
//! nanoseconds, and the longest teardown's nanoseconds together
//! with that teardown's bytes and runs (runs = the number of
//! mapping ranges unmapped in that one teardown; a single
//! `RealMapping` drop is one run of `len` bytes). The longest's
//! three values are set together under one hold of the counts, so
//! a snapshot never mixes two teardowns; they are values of the
//! longest event, not counters, and the bytes and runs fall when
//! a longer teardown is of fewer bytes. A teardown of 20 ms or
//! more also writes one dated line to stderr with its time,
//! bytes, and runs, so a long unmap can be placed beside the
//! work it may have held up. Nothing decides on the numbers;
//! they exist so a stall hypothesis can be checked instead of
//! guessed. Whether teardowns should also move off the calling
//! guest thread onto a worker is a later decision the numbers
//! will inform.
//!
//! Which unmaps are timed: the teardowns of mappings that were
//! live guest memory — `RealMapping`'s drop, and any future
//! explicit deallocate path that unmaps live ranges (time the
//! whole batch once with `time_teardown`, runs = ranges in the
//! batch). The error-path cleanup unmaps in the `RealMapping`
//! constructors are deliberately not timed: they unmap a mapping
//! that never became guest-visible because its setup failed, so
//! counting them would mix make-failures into teardown counts.
//! The model address space (`GuestMemory::unmap`) performs no
//! host `munmap` and is not timed either.

use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A teardown at or above this duration writes one dated line.
pub const LONG_TEARDOWN_THRESHOLD: Duration = Duration::from_millis(20);

/// A point-in-time copy of the teardown counts. The longest's
/// three fields always describe the same single teardown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TeardownSnapshot {
    /// Timed teardowns recorded so far.
    pub count: u64,
    /// Sum of all timed teardown durations, in nanoseconds.
    pub total_ns: u128,
    /// Duration of the longest single teardown, in nanoseconds.
    pub longest_ns: u128,
    /// Bytes unmapped by that longest teardown.
    pub longest_bytes: u64,
    /// Mapping ranges unmapped by that longest teardown.
    pub longest_runs: u64,
}

#[derive(Debug, Default)]
struct Counts {
    count: u64,
    total_ns: u128,
    longest_ns: u128,
    longest_bytes: u64,
    longest_runs: u64,
}

/// Records teardown timings. The process-wide instance backs the
/// free functions below; tests build their own so parallel test
/// runs cannot pollute each other's counts.
#[derive(Debug, Default)]
pub struct TeardownRecorder {
    counts: Mutex<Counts>,
}

impl TeardownRecorder {
    pub const fn new() -> Self {
        Self {
            counts: Mutex::new(Counts {
                count: 0,
                total_ns: 0,
                longest_ns: 0,
                longest_bytes: 0,
                longest_runs: 0,
            }),
        }
    }

    /// Record one finished teardown of `bytes` bytes across
    /// `runs` mapping ranges that took `duration`. The longest's
    /// (ns, bytes, runs) triple is replaced as a unit, and only
    /// by a strictly longer teardown. A teardown of 20 ms or
    /// more also writes one dated line to stderr.
    pub fn record(&self, duration: Duration, bytes: u64, runs: u64) {
        let ns = duration.as_nanos();
        {
            // Never panic here: recording runs inside `Drop`, and
            // a panic during unwinding would abort the process.
            let mut counts = self
                .counts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            counts.count += 1;
            counts.total_ns += ns;
            if ns > counts.longest_ns {
                counts.longest_ns = ns;
                counts.longest_bytes = bytes;
                counts.longest_runs = runs;
            }
        }
        if duration >= LONG_TEARDOWN_THRESHOLD {
            eprintln!(
                "teardown-timing: {} teardown ns={} bytes={} runs={}",
                dated_now(),
                ns,
                bytes,
                runs
            );
        }
    }

    /// Time `f` as one teardown of `bytes` bytes across `runs`
    /// ranges, record it, and return `f`'s result. The clock is
    /// monotonic and runs from just before `f` to just after it.
    pub fn time<T>(&self, bytes: u64, runs: u64, f: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let result = f();
        self.record(start.elapsed(), bytes, runs);
        result
    }

    /// Copy the current counts. The longest's three fields
    /// describe one teardown, never a mix.
    pub fn snapshot(&self) -> TeardownSnapshot {
        let counts = self
            .counts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        TeardownSnapshot {
            count: counts.count,
            total_ns: counts.total_ns,
            longest_ns: counts.longest_ns,
            longest_bytes: counts.longest_bytes,
            longest_runs: counts.longest_runs,
        }
    }
}

static RECORDER: TeardownRecorder = TeardownRecorder::new();

/// Record one finished teardown in the process-wide counts.
/// This is the entry point tests drive with synthetic durations.
pub fn record_teardown(duration: Duration, bytes: u64, runs: u64) {
    RECORDER.record(duration, bytes, runs);
}

/// Time `f` as one teardown in the process-wide counts and
/// return `f`'s result.
pub fn time_teardown<T>(bytes: u64, runs: u64, f: impl FnOnce() -> T) -> T {
    RECORDER.time(bytes, runs, f)
}

/// Copy the process-wide counts, for tests and logging.
pub fn snapshot() -> TeardownSnapshot {
    RECORDER.snapshot()
}

/// The current wall-clock time as a UTC date-time with
/// millisecond precision, e.g. `2026-12-11T05:46:43.123Z`.
fn dated_now() -> String {
    let epoch_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format_utc_ms(epoch_ms)
}

/// Format milliseconds since the Unix epoch as a UTC
/// `YYYY-MM-DDThh:mm:ss.mmmZ` date-time. The day count converts
/// to a civil date with the standard era arithmetic (400-year
/// eras of 146097 days).
fn format_utc_ms(epoch_ms: u128) -> String {
    let secs = (epoch_ms / 1000) as i64;
    let ms = (epoch_ms % 1000) as u32;
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (hour, minute, second) = (tod / 3600, (tod % 3600) / 60, tod % 60);

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{ms:03}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: u64 = 0x1000;

    #[test]
    fn longest_tracks_one_teardown_and_counts_accumulate() {
        let recorder = TeardownRecorder::new();
        assert_eq!(recorder.snapshot(), TeardownSnapshot::default());

        // (a) A 175 ms teardown of 4 pages over 3 runs becomes
        // the longest, carrying its own bytes and runs.
        recorder.record(Duration::from_millis(175), 4 * PAGE, 3);
        let snap = recorder.snapshot();
        assert_eq!(snap.count, 1);
        assert_eq!(snap.total_ns, Duration::from_millis(175).as_nanos());
        assert_eq!(snap.longest_ns, Duration::from_millis(175).as_nanos());
        assert_eq!(snap.longest_bytes, 4 * PAGE);
        assert_eq!(snap.longest_runs, 3);

        // (b) A later shorter but larger teardown does not
        // replace the longest; count and total still grow.
        recorder.record(Duration::from_millis(50), 1024 * PAGE, 79_248);
        let snap = recorder.snapshot();
        assert_eq!(snap.count, 2);
        assert_eq!(snap.total_ns, Duration::from_millis(225).as_nanos());
        assert_eq!(snap.longest_ns, Duration::from_millis(175).as_nanos());
        assert_eq!(snap.longest_bytes, 4 * PAGE);
        assert_eq!(snap.longest_runs, 3);

        // (c) A later longer teardown replaces all three values
        // together, even though its bytes are fewer.
        recorder.record(Duration::from_millis(200), PAGE, 1);
        let snap = recorder.snapshot();
        assert_eq!(snap.longest_ns, Duration::from_millis(200).as_nanos());
        assert_eq!(snap.longest_bytes, PAGE);
        assert_eq!(snap.longest_runs, 1);

        // (d) Count and total nanoseconds accumulate every
        // teardown, longest or not.
        assert_eq!(snap.count, 3);
        assert_eq!(snap.total_ns, Duration::from_millis(425).as_nanos());
    }

    #[test]
    fn equal_duration_does_not_replace_the_longest() {
        let recorder = TeardownRecorder::new();
        recorder.record(Duration::from_millis(30), 2 * PAGE, 2);
        recorder.record(Duration::from_millis(30), 8 * PAGE, 5);
        let snap = recorder.snapshot();
        assert_eq!(snap.count, 2);
        assert_eq!(snap.longest_ns, Duration::from_millis(30).as_nanos());
        assert_eq!(snap.longest_bytes, 2 * PAGE);
        assert_eq!(snap.longest_runs, 2);
    }

    #[test]
    fn time_records_the_closure_as_one_teardown() {
        let recorder = TeardownRecorder::new();
        let out = recorder.time(2 * PAGE, 1, || 42);
        assert_eq!(out, 42);
        let snap = recorder.snapshot();
        assert_eq!(snap.count, 1);
        assert!(snap.total_ns >= snap.longest_ns);
    }

    #[test]
    fn real_unmap_through_the_public_api_increments_the_count() {
        let before = snapshot();
        let mapping = crate::RealMapping::new_stack(8192).unwrap();
        drop(mapping);
        let after = snapshot();
        // Other tests running in parallel may add teardowns of
        // their own, so require growth, not an exact delta.
        assert!(after.count > before.count);
        assert!(after.total_ns >= before.total_ns);
    }

    #[test]
    fn utc_format_places_a_teardown_to_the_millisecond() {
        assert_eq!(format_utc_ms(0), "1970-01-01T00:00:00.000Z");
        // 1796968003 s = 2026-12-11T05:46:43Z.
        assert_eq!(format_utc_ms(1_796_968_003_123), "2026-12-11T05:46:43.123Z");
    }
}
