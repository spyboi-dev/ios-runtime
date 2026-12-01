//! MetricKit, os_signpost, and Instruments-style tracing.
//!
//! All three are caller-driven aggregations: the host reports what
//! it observed and this crate totals it. Nothing here reads a
//! clock or the host: times are caller-supplied nanoseconds, so
//! the same code runs identically on host and under qemu.

use std::collections::HashMap;

/// One app-launch observation: milliseconds from process start
/// to first draw, as MetricKit reports it in `MXAppLaunchMetric`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LaunchSample {
    pub time_to_first_draw_ms: u64,
}

impl LaunchSample {
    pub fn new(time_to_first_draw_ms: u64) -> Self {
        Self {
            time_to_first_draw_ms,
        }
    }
}

/// One main-thread hang: MetricKit reports hangs over 250 ms in
/// `MXAppHangDiagnostic`; the count and total time are the payload.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HangSample {
    pub duration_ms: u64,
}

impl HangSample {
    pub fn new(duration_ms: u64) -> Self {
        Self { duration_ms }
    }
}

/// MetricKit payload for one day: launch, hang, disk-write, and
/// CPU-exception totals. A real payload is built by the OS from
/// the process's own telemetry; here the caller adds the samples.
#[derive(Debug, Default)]
pub struct MetricPayload {
    launches: Vec<LaunchSample>,
    hangs: Vec<HangSample>,
    disk_write_bytes: u64,
    cpu_exceptions: u64,
}

impl MetricPayload {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_launch(&mut self, sample: LaunchSample) {
        self.launches.push(sample);
    }

    pub fn add_hang(&mut self, sample: HangSample) {
        self.hangs.push(sample);
    }

    pub fn add_disk_write(&mut self, bytes: u64) {
        self.disk_write_bytes += bytes;
    }

    pub fn add_cpu_exception(&mut self) {
        self.cpu_exceptions += 1;
    }

    pub fn launch_count(&self) -> usize {
        self.launches.len()
    }

    /// Mean time to first draw, or None with no launches.
    pub fn average_time_to_first_draw_ms(&self) -> Option<u64> {
        if self.launches.is_empty() {
            None
        } else {
            Some(
                self.launches
                    .iter()
                    .map(|l| l.time_to_first_draw_ms)
                    .sum::<u64>()
                    / self.launches.len() as u64,
            )
        }
    }

    pub fn hang_count(&self) -> usize {
        self.hangs.len()
    }

    pub fn total_hang_ms(&self) -> u64 {
        self.hangs.iter().map(|h| h.duration_ms).sum()
    }

    /// The longest single hang, or None with no hangs.
    pub fn worst_hang_ms(&self) -> Option<u64> {
        self.hangs.iter().map(|h| h.duration_ms).max()
    }

    pub fn disk_write_bytes(&self) -> u64 {
        self.disk_write_bytes
    }

    pub fn cpu_exceptions(&self) -> u64 {
        self.cpu_exceptions
    }

    /// One-line summary, in MetricKit payload order.
    pub fn summary(&self) -> String {
        format!(
            "launches={} avg_ttfd_ms={} hangs={} hang_ms={} disk_write_bytes={} cpu_exceptions={}",
            self.launch_count(),
            self.average_time_to_first_draw_ms().unwrap_or(0),
            self.hang_count(),
            self.total_hang_ms(),
            self.disk_write_bytes,
            self.cpu_exceptions,
        )
    }
}

/// A signpost interval id. Ids are caller-chosen, as in
/// `os_signpost_id_make_with_pointer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SignpostId(pub u64);

/// One completed signpost interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignpostInterval {
    pub id: SignpostId,
    pub name: &'static str,
    pub begin_ns: u64,
    pub end_ns: u64,
}

impl SignpostInterval {
    pub fn duration_ns(&self) -> u64 {
        self.end_ns.saturating_sub(self.begin_ns)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignpostError {
    /// `end` with no matching `begin` for this id.
    NotBegun { id: u64 },
    /// `begin` while this id already has an open interval.
    AlreadyBegun { id: u64 },
}

impl std::fmt::Display for SignpostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotBegun { id } => write!(f, "signpost {id} ended without begin"),
            Self::AlreadyBegun { id } => write!(f, "signpost {id} begun twice"),
        }
    }
}

impl std::error::Error for SignpostError {}

/// `os_signpost` intervals on a caller-driven clock: `begin`
/// records a start time, `end` closes it, `emit` records a
/// single instant event. Times are nanoseconds from the caller.
#[derive(Debug, Default)]
pub struct SignpostLog {
    open: HashMap<SignpostId, (u64, &'static str)>,
    completed: Vec<SignpostInterval>,
    events: Vec<(u64, &'static str)>,
}

impl SignpostLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn begin(
        &mut self,
        id: SignpostId,
        name: &'static str,
        now_ns: u64,
    ) -> Result<(), SignpostError> {
        if self.open.contains_key(&id) {
            return Err(SignpostError::AlreadyBegun { id: id.0 });
        }
        self.open.insert(id, (now_ns, name));
        Ok(())
    }

    pub fn end(&mut self, id: SignpostId, now_ns: u64) -> Result<u64, SignpostError> {
        let (begin_ns, name) = self
            .open
            .remove(&id)
            .ok_or(SignpostError::NotBegun { id: id.0 })?;
        let interval = SignpostInterval {
            id,
            name,
            begin_ns,
            end_ns: now_ns,
        };
        let duration = interval.duration_ns();
        self.completed.push(interval);
        Ok(duration)
    }

    /// A single instant event, with no interval.
    pub fn emit(&mut self, name: &'static str, now_ns: u64) {
        self.events.push((now_ns, name));
    }

    pub fn completed_intervals(&self) -> &[SignpostInterval] {
        &self.completed
    }

    pub fn completed_count(&self) -> usize {
        self.completed.len()
    }

    pub fn event_count(&self) -> usize {
        self.events.len()
    }

    /// Total time spent in intervals with this name.
    pub fn total_ns_for(&self, name: &str) -> u64 {
        self.completed
            .iter()
            .filter(|i| i.name == name)
            .map(|i| i.duration_ns())
            .sum()
    }
}

/// One Instruments trace point: a named event in a category at a
/// caller-supplied time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TracePoint {
    pub time_ns: u64,
    pub category: &'static str,
    pub name: String,
}

impl TracePoint {
    pub fn new(time_ns: u64, category: &'static str, name: &str) -> Self {
        Self {
            time_ns,
            category,
            name: name.to_string(),
        }
    }
}

/// An Instruments-style trace: ordered points, counted by
/// category and queryable by time range.
#[derive(Debug, Default)]
pub struct TraceRecorder {
    points: Vec<TracePoint>,
}

impl TraceRecorder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, point: TracePoint) {
        self.points.push(point);
    }

    pub fn point_count(&self) -> usize {
        self.points.len()
    }

    pub fn count_by_category(&self, category: &str) -> usize {
        self.points.iter().filter(|p| p.category == category).count()
    }

    /// Points with `start_ns <= time_ns < end_ns`, in record order.
    pub fn points_in_range(&self, start_ns: u64, end_ns: u64) -> Vec<&TracePoint> {
        self.points
            .iter()
            .filter(|p| p.time_ns >= start_ns && p.time_ns < end_ns)
            .collect()
    }

    /// Elapsed time from the first to the last point, or None
    /// with fewer than two points.
    pub fn span_ns(&self) -> Option<u64> {
        if self.points.len() < 2 {
            None
        } else {
            Some(self.points.last().unwrap().time_ns - self.points.first().unwrap().time_ns)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metric_payload_totals_and_summary() {
        let mut payload = MetricPayload::new();
        assert_eq!(payload.average_time_to_first_draw_ms(), None);
        assert_eq!(payload.worst_hang_ms(), None);
        payload.add_launch(LaunchSample::new(400));
        payload.add_launch(LaunchSample::new(600));
        payload.add_hang(HangSample::new(300));
        payload.add_hang(HangSample::new(1200));
        payload.add_disk_write(4096);
        payload.add_disk_write(1024);
        payload.add_cpu_exception();
        assert_eq!(payload.launch_count(), 2);
        assert_eq!(payload.average_time_to_first_draw_ms(), Some(500));
        assert_eq!(payload.hang_count(), 2);
        assert_eq!(payload.total_hang_ms(), 1500);
        assert_eq!(payload.worst_hang_ms(), Some(1200));
        assert_eq!(payload.disk_write_bytes(), 5120);
        assert_eq!(payload.cpu_exceptions(), 1);
        assert_eq!(
            payload.summary(),
            "launches=2 avg_ttfd_ms=500 hangs=2 hang_ms=1500 disk_write_bytes=5120 cpu_exceptions=1"
        );
    }

    #[test]
    fn signpost_intervals_and_errors() {
        let mut log = SignpostLog::new();
        assert_eq!(
            log.end(SignpostId(1), 100),
            Err(SignpostError::NotBegun { id: 1 })
        );
        log.begin(SignpostId(1), "render", 100).unwrap();
        assert_eq!(
            log.begin(SignpostId(1), "render", 120),
            Err(SignpostError::AlreadyBegun { id: 1 })
        );
        log.begin(SignpostId(2), "layout", 150).unwrap();
        assert_eq!(log.end(SignpostId(1), 300).unwrap(), 200);
        assert_eq!(log.end(SignpostId(2), 250).unwrap(), 100);
        assert_eq!(log.completed_count(), 2);
        assert_eq!(log.total_ns_for("render"), 200);
        assert_eq!(log.total_ns_for("layout"), 100);
        assert_eq!(log.total_ns_for("missing"), 0);
        log.emit("frame", 400);
        assert_eq!(log.event_count(), 1);
    }

    #[test]
    fn trace_recorder_counts_and_ranges() {
        let mut trace = TraceRecorder::new();
        assert_eq!(trace.span_ns(), None);
        trace.record(TracePoint::new(100, "cpu", "a"));
        trace.record(TracePoint::new(200, "cpu", "b"));
        trace.record(TracePoint::new(300, "io", "c"));
        trace.record(TracePoint::new(400, "cpu", "d"));
        assert_eq!(trace.point_count(), 4);
        assert_eq!(trace.count_by_category("cpu"), 3);
        assert_eq!(trace.count_by_category("io"), 1);
        assert_eq!(trace.count_by_category("gpu"), 0);
        assert_eq!(trace.points_in_range(200, 400).len(), 2);
        assert_eq!(trace.span_ns(), Some(300));
    }
}
