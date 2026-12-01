//! Performance profiling: record sampled stack traces with
//! durations and find where time goes. Sampling is caller-driven:
//! the host records one sample per observation, the profiler
//! aggregates them.

/// One recorded sample: a stack observed for `duration_ns`.
#[derive(Debug, Clone)]
pub struct Sample {
    /// Function names, innermost first.
    pub stack: Vec<String>,
    pub duration_ns: u64,
}

impl Sample {
    pub fn new(stack: Vec<&str>, duration_ns: u64) -> Self {
        Self {
            stack: stack.iter().map(|s| s.to_string()).collect(),
            duration_ns,
        }
    }
}

/// Aggregates samples and reports the hottest symbols.
#[derive(Debug, Default)]
pub struct Profiler {
    samples: Vec<Sample>,
    running: bool,
}

impl Profiler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn start(&mut self) {
        self.running = true;
    }

    pub fn stop(&mut self) {
        self.running = false;
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Record a sample. Samples recorded while stopped are
    /// ignored, so a stray record cannot pollute a finished run.
    pub fn record(&mut self, sample: Sample) {
        if self.running {
            self.samples.push(sample);
        }
    }

    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    pub fn total_time_ns(&self) -> u64 {
        self.samples.iter().map(|s| s.duration_ns).sum()
    }

    /// Time attributed to a symbol: every sample whose stack
    /// contains it contributes its full duration.
    pub fn time_for(&self, symbol: &str) -> u64 {
        self.samples
            .iter()
            .filter(|s| s.stack.iter().any(|f| f == symbol))
            .map(|s| s.duration_ns)
            .sum()
    }

    /// The symbol with the most attributed time, and that time.
    pub fn hottest(&self) -> Option<(String, u64)> {
        let mut totals: Vec<(String, u64)> = Vec::new();
        for sample in &self.samples {
            for frame in &sample.stack {
                if let Some(entry) = totals.iter_mut().find(|(name, _)| name == frame) {
                    entry.1 += sample.duration_ns;
                } else {
                    totals.push((frame.clone(), sample.duration_ns));
                }
            }
        }
        totals.into_iter().max_by_key(|(_, time)| *time)
    }

    /// The `n` hottest symbols, hottest first.
    pub fn top_n(&self, n: usize) -> Vec<(String, u64)> {
        let mut totals: Vec<(String, u64)> = Vec::new();
        for sample in &self.samples {
            for frame in &sample.stack {
                if let Some(entry) = totals.iter_mut().find(|(name, _)| name == frame) {
                    entry.1 += sample.duration_ns;
                } else {
                    totals.push((frame.clone(), sample.duration_ns));
                }
            }
        }
        totals.sort_by(|a, b| b.1.cmp(&a.1));
        totals.truncate(n);
        totals
    }

    /// Every sample whose stack contains `symbol`.
    pub fn samples_for(&self, symbol: &str) -> Vec<&Sample> {
        self.samples
            .iter()
            .filter(|s| s.stack.iter().any(|f| f == symbol))
            .collect()
    }

    pub fn clear(&mut self) {
        self.samples.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_aggregate_and_find_hottest() {
        let mut p = Profiler::new();
        assert!(!p.is_running());
        p.record(Sample::new(vec!["render"], 100));
        assert_eq!(p.sample_count(), 0);
        p.start();
        assert!(p.is_running());
        p.record(Sample::new(vec!["render", "draw"], 100));
        p.record(Sample::new(vec!["render", "layout"], 300));
        p.record(Sample::new(vec!["network"], 50));
        p.stop();
        p.record(Sample::new(vec!["render"], 1000));
        assert_eq!(p.sample_count(), 3);
        assert_eq!(p.total_time_ns(), 450);
        assert_eq!(p.time_for("render"), 400);
        assert_eq!(p.time_for("layout"), 300);
        assert_eq!(p.time_for("network"), 50);
        assert_eq!(p.time_for("missing"), 0);
        assert_eq!(p.hottest(), Some(("render".to_string(), 400)));
        assert_eq!(
            p.top_n(2),
            vec![
                ("render".to_string(), 400),
                ("layout".to_string(), 300),
            ]
        );
        assert_eq!(p.top_n(0).len(), 0);
        assert_eq!(p.samples_for("render").len(), 2);
        assert_eq!(p.samples_for("network").len(), 1);
        assert!(p.samples_for("missing").is_empty());
        p.clear();
        assert_eq!(p.sample_count(), 0);
        assert!(p.hottest().is_none());
    }
}
