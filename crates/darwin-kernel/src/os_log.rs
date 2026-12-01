//! `os_log`: the unified logging system.
//!
//! A log call carries a level, a subsystem, a category, and a
//! message. There is no log daemon here: entries go to an
//! in-memory sink the caller reads back, which is what the tests
//! assert on. Levels follow `os_log_type_t`: Debug, Info,
//! Default, Error, Fault, in increasing severity.

use std::sync::Mutex;

/// `os_log_type_t`, in increasing severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OsLogLevel {
    Debug = 0,
    Info = 1,
    Default = 2,
    Error = 3,
    Fault = 4,
}

impl OsLogLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            OsLogLevel::Debug => "debug",
            OsLogLevel::Info => "info",
            OsLogLevel::Default => "default",
            OsLogLevel::Error => "error",
            OsLogLevel::Fault => "fault",
        }
    }
}

/// One logged line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsLogEntry {
    pub seq: u64,
    pub level: OsLogLevel,
    pub subsystem: String,
    pub category: String,
    pub message: String,
}

/// The in-memory log sink. `log` appends; `entries` reads back a
/// snapshot. Safe to share across threads.
#[derive(Debug)]
pub struct OsLog {
    inner: Mutex<(Vec<OsLogEntry>, u64)>,
}

impl OsLog {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new((Vec::new(), 0)),
        }
    }

    pub fn log(&self, level: OsLogLevel, subsystem: &str, category: &str, message: &str) {
        let mut inner = self.inner.lock().unwrap();
        let seq = inner.1;
        inner.1 += 1;
        inner.0.push(OsLogEntry {
            seq,
            level,
            subsystem: subsystem.to_string(),
            category: category.to_string(),
            message: message.to_string(),
        });
    }

    pub fn debug(&self, subsystem: &str, category: &str, message: &str) {
        self.log(OsLogLevel::Debug, subsystem, category, message);
    }

    pub fn info(&self, subsystem: &str, category: &str, message: &str) {
        self.log(OsLogLevel::Info, subsystem, category, message);
    }

    pub fn default(&self, subsystem: &str, category: &str, message: &str) {
        self.log(OsLogLevel::Default, subsystem, category, message);
    }

    pub fn error(&self, subsystem: &str, category: &str, message: &str) {
        self.log(OsLogLevel::Error, subsystem, category, message);
    }

    pub fn fault(&self, subsystem: &str, category: &str, message: &str) {
        self.log(OsLogLevel::Fault, subsystem, category, message);
    }

    /// All entries, in order.
    pub fn entries(&self) -> Vec<OsLogEntry> {
        self.inner.lock().unwrap().0.clone()
    }

    /// Entries at or above `level`.
    pub fn entries_at_or_above(&self, level: OsLogLevel) -> Vec<OsLogEntry> {
        self.inner
            .lock()
            .unwrap()
            .0
            .iter()
            .filter(|e| e.level >= level)
            .cloned()
            .collect()
    }

    pub fn count(&self) -> usize {
        self.inner.lock().unwrap().0.len()
    }

    pub fn clear(&self) {
        self.inner.lock().unwrap().0.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_records_level_subsystem_category_message() {
        let log = OsLog::new();
        log.debug("com.spyboy.testapp", "launch", "starting");
        log.info("com.spyboy.testapp", "launch", "loaded 21 items");
        log.error("com.spyboy.testapp", "network", "fetch failed");
        let entries = log.entries();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].seq, 0);
        assert_eq!(entries[1].seq, 1);
        assert_eq!(entries[2].level, OsLogLevel::Error);
        assert_eq!(entries[1].message, "loaded 21 items");
        assert_eq!(entries[1].category, "launch");
        let errors = log.entries_at_or_above(OsLogLevel::Error);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].subsystem, "com.spyboy.testapp");
        log.clear();
        assert_eq!(log.count(), 0);
    }

    #[test]
    fn fault_is_the_highest_level() {
        let log = OsLog::new();
        log.fault("com.spyboy.testapp", "guest", "guest faulted");
        log.debug("com.spyboy.testapp", "guest", "trace");
        assert_eq!(log.entries_at_or_above(OsLogLevel::Fault).len(), 1);
        assert_eq!(log.entries_at_or_above(OsLogLevel::Debug).len(), 2);
    }
}
