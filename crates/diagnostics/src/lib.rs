//! Traces, crash reports and API coverage records.

pub mod crash;
pub mod leaks;
pub mod metrics;
pub mod profiling;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod round5;
pub mod round6;
pub mod round7;
pub mod round8;
pub mod round9;
pub mod round10;
pub mod round11;
pub mod round12;
pub mod round13;
pub mod round14;
pub mod round15;
pub mod symbolication;

pub use crash::{CrashReport, CrashReporter, StackFrame};
pub use leaks::{Allocation, LeakDetector};
pub use metrics::{
    HangSample, LaunchSample, MetricPayload, SignpostError, SignpostId, SignpostInterval,
    SignpostLog, TracePoint, TraceRecorder,
};
pub use profiling::{Profiler, Sample};
pub use symbolication::{Symbol, Symbolicator, SymbolicatedFrame};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub subsystem: &'static str,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct Diagnostics {
    records: Vec<Diagnostic>,
}

impl Diagnostics {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, subsystem: &'static str, message: impl Into<String>) {
        self.records.push(Diagnostic {
            subsystem,
            message: message.into(),
        });
    }

    pub fn records(&self) -> &[Diagnostic] {
        &self.records
    }

    pub fn report(&self) -> String {
        let mut out = String::new();
        for r in &self.records {
            out.push_str(&format!("[{}] {}\n", r.subsystem, r.message));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_reports() {
        let mut d = Diagnostics::new();
        d.record("loader", "mapped __TEXT");
        assert_eq!(d.records().len(), 1);
        assert!(d.report().contains("mapped __TEXT"));
    }
}
