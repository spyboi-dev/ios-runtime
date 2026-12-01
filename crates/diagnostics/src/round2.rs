//! Diagnostics round 2 (Milestone 66).
//!
//! Second pass over crash reporting, symbolication, profiling,
//! leak detection, and metrics: grouping and export of crash
//! reports, address-offset symbolication, profile shares, leak
//! reports by tag, launch/hang statistics, and signpost traces.
//! Everything here is caller-driven aggregation over data the
//! host already recorded; nothing reads a clock or the host.

use crate::crash::{CrashReport, CrashReporter, StackFrame};
use crate::leaks::{Allocation, LeakDetector};
use crate::metrics::{HangSample, LaunchSample};
use crate::profiling::Profiler;
use crate::symbolication::{Symbol, Symbolicator};

/// One group of crashes sharing a reason and code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashGroup {
    pub reason: String,
    pub code: i32,
    pub count: usize,
    /// Index of the first report in the group, in record order.
    pub first_index: usize,
    /// Index of the last report in the group, in record order.
    pub last_index: usize,
}

/// Group a reporter's crashes by (reason, code), keeping record
/// order inside each group. Groups come back in first-seen order.
pub fn group_crashes(reporter: &CrashReporter) -> Vec<CrashGroup> {
    let mut groups: Vec<CrashGroup> = Vec::new();
    for (i, report) in reporter.reports().iter().enumerate() {
        if let Some(g) = groups
            .iter_mut()
            .find(|g| g.reason == report.reason && g.code == report.code)
        {
            g.count += 1;
            g.last_index = i;
        } else {
            groups.push(CrashGroup {
                reason: report.reason.clone(),
                code: report.code,
                count: 1,
                first_index: i,
                last_index: i,
            });
        }
    }
    groups
}

/// Counts over a reporter: total, per-reason, and the most common
/// (reason, code) pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashSummary {
    pub total: usize,
    pub by_reason: Vec<(String, usize)>,
    pub most_common: Option<(String, i32, usize)>,
}

pub fn summarize_crashes(reporter: &CrashReporter) -> CrashSummary {
    let mut by_reason: Vec<(String, usize)> = Vec::new();
    for report in reporter.reports() {
        if let Some(entry) = by_reason.iter_mut().find(|(r, _)| r == &report.reason) {
            entry.1 += 1;
        } else {
            by_reason.push((report.reason.clone(), 1));
        }
    }
    let most_common = group_crashes(reporter)
        .into_iter()
        .max_by_key(|g| g.count)
        .map(|g| (g.reason, g.code, g.count));
    CrashSummary {
        total: reporter.count(),
        by_reason,
        most_common,
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// One crash report as a single-line JSON object: reason, code,
/// thread id, frame addresses, and note. Hand-built; this crate
/// has no serde dependency.
pub fn crash_to_json(report: &CrashReport) -> String {
    let frames: Vec<String> = report
        .frames
        .iter()
        .map(|f| format!("\"0x{:x}\"", f.address))
        .collect();
    let thread = match report.thread_id {
        Some(t) => t.to_string(),
        None => "null".to_string(),
    };
    format!(
        "{{\"reason\":\"{}\",\"code\":{},\"thread\":{},\"frames\":[{}],\"note\":\"{}\"}}",
        json_escape(&report.reason),
        report.code,
        thread,
        frames.join(","),
        json_escape(&report.note)
    )
}

/// All of a reporter's crashes, one JSON object per line.
pub fn export_crashes_json(reporter: &CrashReporter) -> String {
    reporter
        .reports()
        .iter()
        .map(crash_to_json)
        .collect::<Vec<_>>()
        .join("\n")
}

/// A symbolicated frame with the offset into its function:
/// `address - symbol.address`, 0 for an exact hit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OffsetFrame {
    pub address: u64,
    pub symbol: Option<String>,
    pub offset: u64,
}

/// Symbolicate frames with offsets, using the symbolicator's
/// nearest-lower lookup. An address below every symbol has no
/// symbol and offset 0.
pub fn symbolicate_with_offsets(
    symbolicator: &Symbolicator,
    frames: &[StackFrame],
) -> Vec<OffsetFrame> {
    frames
        .iter()
        .map(|f| match symbolicator.lookup(f.address) {
            Some(sym) => OffsetFrame {
                address: f.address,
                symbol: Some(sym.name.clone()),
                offset: f.address - sym.address,
            },
            None => OffsetFrame {
                address: f.address,
                symbol: None,
                offset: 0,
            },
        })
        .collect()
}

/// Load "address name file line" lines into a symbolicator.
/// Lines that do not parse are skipped and counted.
pub fn load_symbol_map(symbolicator: &mut Symbolicator, text: &str) -> usize {
    let mut skipped = 0;
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() != 4 {
            skipped += 1;
            continue;
        }
        let address = match u64::from_str_radix(parts[0].trim_start_matches("0x"), 16) {
            Ok(a) => a,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        let line_no: u32 = match parts[3].parse() {
            Ok(n) => n,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        symbolicator.add_symbol(Symbol::new(address, parts[1], parts[2], line_no));
    }
    skipped
}

/// Per-symbol profile totals with each symbol's share of the
/// whole, from `Profiler::top_n`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileSummary {
    pub total_ns: u64,
    pub shares: Vec<(String, u64, f64)>,
}

pub fn summarize_profile(profiler: &Profiler) -> ProfileSummary {
    let total_ns = profiler.total_time_ns();
    let shares = profiler
        .top_n(usize::MAX)
        .into_iter()
        .map(|(name, ns)| {
            let share = if total_ns == 0 {
                0.0
            } else {
                ns as f64 / total_ns as f64
            };
            (name, ns, share)
        })
        .collect();
    ProfileSummary { total_ns, shares }
}

/// Leaks grouped by allocation tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeakTagTotal {
    pub tag: String,
    pub count: usize,
    pub bytes: usize,
}

/// A leak report built from live allocations: per-tag totals,
/// total leaked bytes, and the largest tag by bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeakReport {
    pub total_bytes: usize,
    pub total_count: usize,
    pub by_tag: Vec<LeakTagTotal>,
}

impl LeakReport {
    pub fn from_detector(detector: &LeakDetector) -> Self {
        Self::from_allocations(detector.leaked())
    }

    pub fn from_allocations(allocations: &[Allocation]) -> Self {
        let mut by_tag: Vec<LeakTagTotal> = Vec::new();
        for alloc in allocations {
            if let Some(entry) = by_tag.iter_mut().find(|t| t.tag == alloc.tag) {
                entry.count += 1;
                entry.bytes += alloc.size;
            } else {
                by_tag.push(LeakTagTotal {
                    tag: alloc.tag.clone(),
                    count: 1,
                    bytes: alloc.size,
                });
            }
        }
        by_tag.sort_by(|a, b| b.bytes.cmp(&a.bytes));
        LeakReport {
            total_bytes: allocations.iter().map(|a| a.size).sum(),
            total_count: allocations.len(),
            by_tag,
        }
    }

    /// The tag holding the most leaked bytes, if any.
    pub fn largest_tag(&self) -> Option<&LeakTagTotal> {
        self.by_tag.first()
    }
}

/// Launch-time statistics over caller-supplied samples.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LaunchStats {
    pub count: usize,
    pub min_ms: u64,
    pub max_ms: u64,
    pub mean_ms: f64,
    pub median_ms: u64,
    /// Launches slower than `threshold_ms`.
    pub slow_count: usize,
}

pub fn launch_stats(samples: &[LaunchSample], threshold_ms: u64) -> Option<LaunchStats> {
    if samples.is_empty() {
        return None;
    }
    let mut times: Vec<u64> = samples.iter().map(|s| s.time_to_first_draw_ms).collect();
    times.sort_unstable();
    let count = times.len();
    let sum: u64 = times.iter().sum();
    let median_ms = times[count / 2];
    Some(LaunchStats {
        count,
        min_ms: times[0],
        max_ms: times[count - 1],
        mean_ms: sum as f64 / count as f64,
        median_ms,
        slow_count: times.iter().filter(|&&t| t > threshold_ms).count(),
    })
}

/// Hang statistics: how many hangs, total time, and how many
/// passed the 250 ms MetricKit threshold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HangStats {
    pub count: usize,
    pub total_ms: u64,
    pub over_threshold: usize,
}

pub fn hang_stats(samples: &[HangSample]) -> HangStats {
    HangStats {
        count: samples.len(),
        total_ms: samples.iter().map(|s| s.duration_ms).sum(),
        over_threshold: samples.iter().filter(|s| s.duration_ms > 250).count(),
    }
}

/// One named signpost span: how many times it ran, total time,
/// and mean time.
#[derive(Debug, Clone, PartialEq)]
pub struct SignpostSpan {
    pub name: String,
    pub count: u64,
    pub total_ns: u64,
}

impl SignpostSpan {
    pub fn mean_ns(&self) -> f64 {
        if self.count == 0 {
            0.0
        } else {
            self.total_ns as f64 / self.count as f64
        }
    }
}

/// Caller-driven signpost trace: named spans with counts and
/// totals, in first-seen order.
#[derive(Debug, Default)]
pub struct SignpostTrace {
    spans: Vec<SignpostSpan>,
}

impl SignpostTrace {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, name: &str, duration_ns: u64) {
        if let Some(span) = self.spans.iter_mut().find(|s| s.name == name) {
            span.count += 1;
            span.total_ns += duration_ns;
        } else {
            self.spans.push(SignpostSpan {
                name: name.to_string(),
                count: 1,
                total_ns: duration_ns,
            });
        }
    }

    pub fn spans(&self) -> &[SignpostSpan] {
        &self.spans
    }

    pub fn total_ns_for(&self, name: &str) -> u64 {
        self.spans
            .iter()
            .find(|s| s.name == name)
            .map(|s| s.total_ns)
            .unwrap_or(0)
    }

    /// The span with the largest total time, if any.
    pub fn slowest(&self) -> Option<&SignpostSpan> {
        self.spans.iter().max_by_key(|s| s.total_ns)
    }

    pub fn span_count(&self) -> usize {
        self.spans.len()
    }
}

/// Count how many distinct symbols a set of frames touches.
pub fn distinct_symbols(symbolicator: &Symbolicator, frames: &[StackFrame]) -> usize {
    let mut names: Vec<String> = Vec::new();
    for frame in frames {
        if let Some(sym) = symbolicator.lookup(frame.address) {
            if !names.contains(&sym.name) {
                names.push(sym.name.clone());
            }
        }
    }
    names.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crash::StackFrame;
    use crate::leaks::Allocation;
    use crate::metrics::{HangSample, LaunchSample};
    use crate::profiling::Sample;

    fn sample_reporter() -> CrashReporter {
        let mut reporter = CrashReporter::new();
        for i in 0..21 {
            let reason = if i % 3 == 0 { "SIGSEGV" } else { "EXC_BAD_ACCESS" };
            reporter.record(
                CrashReport::new(reason, 11, vec![StackFrame::new(0x1000 + i)])
                    .with_thread(100 + i),
            );
        }
        reporter
    }

    #[test]
    fn crash_groups_count_by_reason_and_code() {
        let reporter = sample_reporter();
        let groups = group_crashes(&reporter);
        assert_eq!(groups.len(), 2);
        let segv = groups.iter().find(|g| g.reason == "SIGSEGV").unwrap();
        assert_eq!(segv.count, 7);
        assert_eq!(segv.first_index, 0);
        assert_eq!(segv.last_index, 18);
        let exc = groups.iter().find(|g| g.reason == "EXC_BAD_ACCESS").unwrap();
        assert_eq!(exc.count, 14);
    }

    #[test]
    fn crash_summary_most_common() {
        let reporter = sample_reporter();
        let summary = summarize_crashes(&reporter);
        assert_eq!(summary.total, 21);
        assert_eq!(summary.most_common, Some(("EXC_BAD_ACCESS".to_string(), 11, 14)));
        let exc = summary
            .by_reason
            .iter()
            .find(|(r, _)| r == "EXC_BAD_ACCESS")
            .unwrap();
        assert_eq!(exc.1, 14);
    }

    #[test]
    fn crash_json_export_round_trips_fields() {
        let report = CrashReport::new("SIGSEGV", 11, vec![StackFrame::new(0x1000)])
            .with_thread(7);
        let json = crash_to_json(&report);
        assert!(json.contains("\"reason\":\"SIGSEGV\""));
        assert!(json.contains("\"code\":11"));
        assert!(json.contains("\"thread\":7"));
        assert!(json.contains("\"0x1000\""));
        let reporter = sample_reporter();
        assert_eq!(export_crashes_json(&reporter).lines().count(), 21);
    }

    #[test]
    fn symbolicate_with_offsets_and_symbol_map() {
        let mut sym = Symbolicator::new();
        let skipped = load_symbol_map(
            &mut sym,
            "0x1000 main main.c 10\n0x1040 draw draw.c 20\nbad line\n0xzz nope nope.c 1\n",
        );
        assert_eq!(skipped, 2);
        assert_eq!(sym.symbol_count(), 2);
        let frames = vec![StackFrame::new(0x1000), StackFrame::new(0x1048), StackFrame::new(0x10)];
        let out = symbolicate_with_offsets(&sym, &frames);
        assert_eq!(out[0].symbol.as_deref(), Some("main"));
        assert_eq!(out[0].offset, 0);
        assert_eq!(out[1].symbol.as_deref(), Some("draw"));
        assert_eq!(out[1].offset, 8);
        assert_eq!(out[2].symbol, None);
        assert_eq!(distinct_symbols(&sym, &frames), 2);
    }

    #[test]
    fn profile_summary_shares_add_to_one() {
        let mut profiler = Profiler::new();
        profiler.start();
        for _ in 0..21 {
            profiler.record(Sample::new(vec!["render"], 100));
        }
        for _ in 0..21 {
            profiler.record(Sample::new(vec!["layout"], 300));
        }
        profiler.stop();
        let summary = summarize_profile(&profiler);
        assert_eq!(summary.total_ns, 21 * 100 + 21 * 300);
        let render = summary.shares.iter().find(|(n, _, _)| n == "render").unwrap();
        assert!((render.2 - 0.25).abs() < 1e-9);
        let total_share: f64 = summary.shares.iter().map(|(_, _, s)| s).sum();
        assert!((total_share - 1.0).abs() < 1e-9);
    }

    #[test]
    fn leak_report_groups_by_tag() {
        let mut detector = LeakDetector::new();
        for i in 0..21 {
            detector.alloc(Allocation::new(i, 64, "image"));
        }
        for i in 21..42 {
            detector.alloc(Allocation::new(i, 128, "buffer"));
        }
        detector.free(0);
        let report = LeakReport::from_detector(&detector);
        assert_eq!(report.total_count, 41);
        assert_eq!(report.total_bytes, 20 * 64 + 21 * 128);
        assert_eq!(report.largest_tag().unwrap().tag, "buffer");
        assert_eq!(report.largest_tag().unwrap().bytes, 21 * 128);
    }

    #[test]
    fn launch_and_hang_stats() {
        let samples: Vec<LaunchSample> = (0..21).map(|i| LaunchSample::new(100 + i * 10)).collect();
        let stats = launch_stats(&samples, 250).unwrap();
        assert_eq!(stats.count, 21);
        assert_eq!(stats.min_ms, 100);
        assert_eq!(stats.max_ms, 300);
        assert_eq!(stats.median_ms, 200);
        assert_eq!(stats.slow_count, 5);
        assert!(launch_stats(&[], 250).is_none());
        let hangs: Vec<HangSample> = vec![HangSample::new(100), HangSample::new(300)];
        let hs = hang_stats(&hangs);
        assert_eq!(hs.count, 2);
        assert_eq!(hs.total_ms, 400);
        assert_eq!(hs.over_threshold, 1);
    }

    #[test]
    fn signpost_trace_totals_and_slowest() {
        let mut trace = SignpostTrace::new();
        for _ in 0..21 {
            trace.record("draw", 100);
        }
        for _ in 0..21 {
            trace.record("layout", 200);
        }
        assert_eq!(trace.total_ns_for("draw"), 2100);
        assert_eq!(trace.total_ns_for("layout"), 4200);
        assert_eq!(trace.slowest().unwrap().name, "layout");
        let draw = trace.spans().iter().find(|s| s.name == "draw").unwrap();
        assert!((draw.mean_ns() - 100.0).abs() < 1e-9);
        assert_eq!(trace.span_count(), 2);
    }
}
