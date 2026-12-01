//! Swift Testing: a mock test framework in the shape of
//! Swift's `Testing` library.
//!
//! Milestone 43. Swift Testing runs `@Test` functions and
//! records `#expect` outcomes. This is the same shape in
//! process: a suite holds named tests, each a closure that
//! returns `Ok(())` on success or an error message on failure,
//! and `run` executes them in registration order and reports
//! how many passed. The assertion helpers (`expect_eq`,
//! `expect`, `expect_true`) build those error messages with the
//! values in them, the way `#expect` shows both sides. It runs
//! host closures, not Swift tests; it is a model of the
//! framework's bookkeeping, not a Swift test runner.

/// One test result: name, outcome, and the failure message
/// when it failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestResult {
    pub name: String,
    pub passed: bool,
    pub message: Option<String>,
}

/// The report for a whole suite run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestReport {
    pub results: Vec<TestResult>,
}

impl TestReport {
    /// How many tests passed.
    pub fn passed(&self) -> usize {
        self.results.iter().filter(|r| r.passed).count()
    }

    /// How many tests failed.
    pub fn failed(&self) -> usize {
        self.results.iter().filter(|r| !r.passed).count()
    }

    /// True when every test passed.
    pub fn all_passed(&self) -> bool {
        self.failed() == 0
    }

    /// The names of the failing tests, in run order.
    pub fn failing_names(&self) -> Vec<&str> {
        self.results
            .iter()
            .filter(|r| !r.passed)
            .map(|r| r.name.as_str())
            .collect()
    }
}

/// A suite of named tests, run in registration order.
#[derive(Default)]
pub struct TestSuite {
    tests: Vec<(String, Box<dyn Fn() -> Result<(), String>>)>,
}

impl TestSuite {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a test. Registering the same name twice keeps
    /// both; Swift Testing allows duplicate names too.
    pub fn add_test<F>(&mut self, name: &str, test: F)
    where
        F: Fn() -> Result<(), String> + 'static,
    {
        self.tests.push((name.to_string(), Box::new(test)));
    }

    /// How many tests are registered.
    pub fn test_count(&self) -> usize {
        self.tests.len()
    }

    /// Run every test in registration order and report the
    /// outcomes. A panicking test is caught and recorded as a
    /// failure with the panic message.
    pub fn run(&self) -> TestReport {
        let mut results = Vec::with_capacity(self.tests.len());
        for (name, test) in &self.tests {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(test));
            let (passed, message) = match outcome {
                Ok(Ok(())) => (true, None),
                Ok(Err(message)) => (false, Some(message)),
                Err(payload) => {
                    let message = payload
                        .downcast_ref::<&str>()
                        .map(|s| s.to_string())
                        .or_else(|| payload.downcast_ref::<String>().cloned())
                        .unwrap_or_else(|| "test panicked".to_string());
                    (false, Some(message))
                }
            };
            results.push(TestResult {
                name: name.clone(),
                passed,
                message,
            });
        }
        TestReport { results }
    }
}

/// `#expect(a == b)`: pass when equal, fail with both values
/// shown when not.
pub fn expect_eq<T: PartialEq + std::fmt::Debug>(
    actual: T,
    expected: T,
) -> Result<(), String> {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("expected {expected:?}, got {actual:?}"))
    }
}

/// `#expect(condition)`: pass when true, fail with the message
/// when false.
pub fn expect(condition: bool, message: &str) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message.to_string())
    }
}

/// `#expect(value)`: pass when the value is true.
pub fn expect_true(value: bool) -> Result<(), String> {
    expect(value, "expected true, got false")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suite_reports_pass_and_fail_counts() {
        let mut suite = TestSuite::new();
        suite.add_test("passes", || expect_eq(21 + 21, 42));
        suite.add_test("fails", || expect_eq(1, 2));
        suite.add_test("also passes", || expect_true(true));
        let report = suite.run();
        assert_eq!(report.passed(), 2);
        assert_eq!(report.failed(), 1);
        assert!(!report.all_passed());
        assert_eq!(report.failing_names(), vec!["fails"]);
        assert_eq!(report.results[0].name, "passes");
        assert!(report.results[0].passed);
        assert_eq!(
            report.results[1].message.as_deref(),
            Some("expected 2, got 1")
        );
    }

    #[test]
    fn empty_suite_passes_vacuously() {
        let suite = TestSuite::new();
        assert_eq!(suite.test_count(), 0);
        let report = suite.run();
        assert!(report.all_passed());
        assert_eq!(report.passed(), 0);
    }

    #[test]
    fn panicking_test_is_a_failure_not_a_crash() {
        let mut suite = TestSuite::new();
        suite.add_test("panics", || panic!("boom"));
        suite.add_test("still runs", || Ok(()));
        let report = suite.run();
        assert_eq!(report.passed(), 1);
        assert_eq!(report.failed(), 1);
        assert_eq!(report.failing_names(), vec!["panics"]);
        assert_eq!(report.results[0].message.as_deref(), Some("boom"));
    }

    #[test]
    fn expect_helpers() {
        assert!(expect_eq("a", "a").is_ok());
        assert!(expect_eq("a", "b").is_err());
        assert!(expect(2 > 1, "order").is_ok());
        assert!(expect(false, "nope").is_err());
        assert!(expect_true(true).is_ok());
        assert!(expect_true(false).is_err());
    }
}
