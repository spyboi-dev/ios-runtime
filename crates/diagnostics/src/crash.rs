//! Crash reporting: capture a crash with its stack trace and
//! keep the reports for later inspection. The capture is
//! caller-driven: the host records the frames it observed, the
//! reporter stores them. No signal handler is installed here.

/// One frame of a captured stack trace.
#[derive(Debug, Clone, PartialEq)]
pub struct StackFrame {
    /// Instruction address, as recorded by the caller.
    pub address: u64,
    /// Function name, if known at capture time.
    pub function: Option<String>,
    /// Source file, if known.
    pub file: Option<String>,
    /// Source line, if known.
    pub line: Option<u32>,
}

impl StackFrame {
    pub fn new(address: u64) -> Self {
        Self {
            address,
            function: None,
            file: None,
            line: None,
        }
    }

    pub fn with_symbol(mut self, function: &str, file: &str, line: u32) -> Self {
        self.function = Some(function.to_string());
        self.file = Some(file.to_string());
        self.line = Some(line);
        self
    }
}

/// A single captured crash.
#[derive(Debug, Clone)]
pub struct CrashReport {
    /// Why the process died, e.g. "SIGSEGV" or "EXC_BAD_ACCESS".
    pub reason: String,
    /// Numeric signal or exception code.
    pub code: i32,
    /// Thread that crashed, if known.
    pub thread_id: Option<u64>,
    /// Innermost frame first.
    pub frames: Vec<StackFrame>,
    /// Free-form note from the caller, e.g. the faulting address.
    pub note: String,
}

impl CrashReport {
    pub fn new(reason: &str, code: i32, frames: Vec<StackFrame>) -> Self {
        Self {
            reason: reason.to_string(),
            code,
            thread_id: None,
            frames,
            note: String::new(),
        }
    }

    /// A copy of this report tagged with the crashing thread.
    pub fn with_thread(mut self, thread_id: u64) -> Self {
        self.thread_id = Some(thread_id);
        self
    }

    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    /// The innermost frame, if any frames were captured.
    pub fn top_frame(&self) -> Option<&StackFrame> {
        self.frames.first()
    }
}

/// Collects crash reports and counts them by reason.
#[derive(Debug, Default)]
pub struct CrashReporter {
    reports: Vec<CrashReport>,
}

impl CrashReporter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, report: CrashReport) {
        self.reports.push(report);
    }

    pub fn reports(&self) -> &[CrashReport] {
        &self.reports
    }

    pub fn count(&self) -> usize {
        self.reports.len()
    }

    pub fn count_by_reason(&self, reason: &str) -> usize {
        self.reports.iter().filter(|r| r.reason == reason).count()
    }

    /// The most recent report, if any.
    pub fn latest(&self) -> Option<&CrashReport> {
        self.reports.last()
    }

    /// All reports with this reason, oldest first.
    pub fn reports_for_reason(&self, reason: &str) -> Vec<&CrashReport> {
        self.reports
            .iter()
            .filter(|r| r.reason == reason)
            .collect()
    }

    /// All reports from this thread, oldest first.
    pub fn reports_for_thread(&self, thread_id: u64) -> Vec<&CrashReport> {
        self.reports
            .iter()
            .filter(|r| r.thread_id == Some(thread_id))
            .collect()
    }

    /// Symbolicate the latest report's frames, or an empty vec
    /// with no reports.
    pub fn symbolicate_latest(
        &self,
        symbolicator: &super::symbolication::Symbolicator,
    ) -> Vec<super::symbolication::SymbolicatedFrame> {
        match self.latest() {
            Some(report) => symbolicator.symbolicate(&report.frames),
            None => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames() -> Vec<StackFrame> {
        vec![
            StackFrame::new(0x1000).with_symbol("main", "main.m", 12),
            StackFrame::new(0x2000).with_symbol("start", "start.c", 3),
        ]
    }

    #[test]
    fn record_and_count_by_reason() {
        let mut reporter = CrashReporter::new();
        assert_eq!(reporter.count(), 0);
        reporter.record(CrashReport::new("SIGSEGV", 11, frames()));
        reporter.record(CrashReport::new("SIGSEGV", 11, vec![StackFrame::new(0x3000)]));
        reporter.record(CrashReport::new("SIGABRT", 6, frames()));
        assert_eq!(reporter.count(), 3);
        assert_eq!(reporter.count_by_reason("SIGSEGV"), 2);
        assert_eq!(reporter.count_by_reason("SIGABRT"), 1);
        assert_eq!(reporter.count_by_reason("SIGBUS"), 0);
        let latest = reporter.latest().unwrap();
        assert_eq!(latest.reason, "SIGABRT");
        assert_eq!(latest.top_frame().unwrap().address, 0x1000);
        assert_eq!(
            latest.top_frame().unwrap().function.as_deref(),
            Some("main")
        );
    }

    #[test]
    fn reports_by_reason_and_thread() {
        let mut reporter = CrashReporter::new();
        reporter.record(CrashReport::new("SIGSEGV", 11, frames()).with_thread(7));
        reporter.record(CrashReport::new("SIGSEGV", 11, vec![]).with_thread(8));
        reporter.record(CrashReport::new("SIGABRT", 6, frames()).with_thread(7));
        assert_eq!(reporter.reports_for_reason("SIGSEGV").len(), 2);
        assert_eq!(reporter.reports_for_reason("SIGBUS").len(), 0);
        assert_eq!(reporter.reports_for_thread(7).len(), 2);
        assert_eq!(reporter.reports_for_thread(9).len(), 0);
    }

    #[test]
    fn symbolicate_latest_resolves_frames() {
        use crate::symbolication::{Symbol, Symbolicator};
        let mut reporter = CrashReporter::new();
        assert!(reporter
            .symbolicate_latest(&Symbolicator::new())
            .is_empty());
        reporter.record(CrashReport::new("SIGSEGV", 11, frames()));
        let mut sym = Symbolicator::new();
        sym.add_symbol(Symbol::new(0x1000, "main", "main.m", 12));
        let out = reporter.symbolicate_latest(&sym);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].symbol.as_ref().unwrap().name, "main");
        assert!(out[1].symbol.is_some());
    }

    #[test]
    fn empty_report_has_no_top_frame() {
        let report = CrashReport::new("SIGSEGV", 11, vec![]);
        assert_eq!(report.frame_count(), 0);
        assert!(report.top_frame().is_none());
    }
}
