//! Foundation system types: file handles, process info,
//! locks and conditions, and method signatures. File handles
//! are in-memory byte buffers with an offset; locks are
//! caller-driven state machines (no thread ever blocks here);
//! process info reads what the host actually reports where
//! that is cheap (`/proc` on Linux) and records fixed test
//! values for the iOS-only parts.

use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemError {
    Closed,
    OffsetOutOfRange(u64),
    NotLocked,
    AlreadyLocked,
    ConditionMismatch { expected: i32, actual: i32 },
    InvalidSignature(String),
}

impl fmt::Display for SystemError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => write!(f, "file handle is closed"),
            Self::OffsetOutOfRange(o) => write!(f, "offset {o} is out of range"),
            Self::NotLocked => write!(f, "lock is not held"),
            Self::AlreadyLocked => write!(f, "lock is already held"),
            Self::ConditionMismatch { expected, actual } => {
                write!(f, "condition is {actual}, expected {expected}")
            }
            Self::InvalidSignature(s) => write!(f, "invalid method signature {s}"),
        }
    }
}

impl std::error::Error for SystemError {}

/// A file handle over an in-memory byte buffer. Reads advance
/// the offset; writes at the offset extend the buffer; seeking
/// past the end is an error.
#[derive(Debug, Clone)]
pub struct NSFileHandle {
    data: Vec<u8>,
    offset: u64,
    closed: bool,
}

impl NSFileHandle {
    pub fn new(data: Vec<u8>) -> Self {
        Self {
            data,
            offset: 0,
            closed: false,
        }
    }

    pub fn with_string(s: &str) -> Self {
        Self::new(s.as_bytes().to_vec())
    }

    fn check_open(&self) -> Result<(), SystemError> {
        if self.closed {
            Err(SystemError::Closed)
        } else {
            Ok(())
        }
    }

    /// Read up to `length` bytes from the offset. Short reads at
    /// the end return what is left.
    pub fn read_data(&mut self, length: usize) -> Result<Vec<u8>, SystemError> {
        self.check_open()?;
        let start = self.offset as usize;
        let end = start.saturating_add(length).min(self.data.len());
        let out = self.data[start..end].to_vec();
        self.offset = end as u64;
        Ok(out)
    }

    /// Read everything from the offset to the end.
    pub fn read_to_end(&mut self) -> Result<Vec<u8>, SystemError> {
        self.read_data(usize::MAX)
    }

    /// The bytes from the offset to the end, without moving the
    /// offset.
    pub fn available_data(&self) -> Result<Vec<u8>, SystemError> {
        self.check_open()?;
        Ok(self.data[self.offset as usize..].to_vec())
    }

    /// Write bytes at the offset, extending the buffer when the
    /// write runs past the end.
    pub fn write_data(&mut self, bytes: &[u8]) -> Result<(), SystemError> {
        self.check_open()?;
        let start = self.offset as usize;
        let end = start + bytes.len();
        if end > self.data.len() {
            self.data.resize(end, 0);
        }
        self.data[start..end].copy_from_slice(bytes);
        self.offset = end as u64;
        Ok(())
    }

    /// Move the offset. Past the end is an error.
    pub fn seek(&mut self, offset: u64) -> Result<(), SystemError> {
        self.check_open()?;
        if offset > self.data.len() as u64 {
            return Err(SystemError::OffsetOutOfRange(offset));
        }
        self.offset = offset;
        Ok(())
    }

    pub fn seek_to_end(&mut self) -> Result<u64, SystemError> {
        self.check_open()?;
        self.offset = self.data.len() as u64;
        Ok(self.offset)
    }

    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// The number of bytes in the buffer.
    pub fn length(&self) -> u64 {
        self.data.len() as u64
    }

    /// Truncate the buffer to `length` bytes. The offset clamps
    /// to the new end.
    pub fn truncate(&mut self, length: u64) -> Result<(), SystemError> {
        self.check_open()?;
        self.data.truncate(length as usize);
        self.offset = self.offset.min(length);
        Ok(())
    }

    pub fn close(&mut self) {
        self.closed = true;
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// A copy of the whole buffer, for tests.
    pub fn bytes(&self) -> Vec<u8> {
        self.data.clone()
    }
}

/// Process information. The name, arguments, and environment
/// come from the caller; the processor count and memory come
/// from the host where that is cheap; the OS version is the
/// iOS version this runtime emulates.
#[derive(Debug, Clone)]
pub struct NSProcessInfo {
    pub process_name: String,
    pub arguments: Vec<String>,
    pub environment: HashMap<String, String>,
    pub operating_system_version: (u32, u32, u32),
    pub low_power_mode_enabled: bool,
}

impl NSProcessInfo {
    pub fn new(process_name: &str) -> Self {
        Self {
            process_name: process_name.to_string(),
            arguments: vec![process_name.to_string()],
            environment: HashMap::new(),
            operating_system_version: (18, 0, 0),
            low_power_mode_enabled: false,
        }
    }

    pub fn operating_system_version_string(&self) -> String {
        let (major, minor, patch) = self.operating_system_version;
        format!("{major}.{minor}.{patch}")
    }

    /// Logical processors, from the host.
    pub fn processor_count(&self) -> usize {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    }

    /// Physical memory in bytes, from /proc/meminfo when it is
    /// readable, 0 otherwise.
    pub fn physical_memory(&self) -> u64 {
        let text = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                let kb: u64 = rest
                    .trim()
                    .split_whitespace()
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0);
                return kb * 1024;
            }
        }
        0
    }

    /// Seconds since boot, from /proc/uptime when readable.
    pub fn system_uptime(&self) -> f64 {
        let text = std::fs::read_to_string("/proc/uptime").unwrap_or_default();
        text.split_whitespace()
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or(0.0)
    }

    pub fn set_argument(&mut self, index: usize, value: &str) {
        if index < self.arguments.len() {
            self.arguments[index] = value.to_string();
        }
    }

    pub fn set_environment(&mut self, key: &str, value: &str) {
        self.environment.insert(key.to_string(), value.to_string());
    }
}

/// A mutex. `lock` fails when the lock is already held instead
/// of blocking: the caller drives the schedule here, so a
/// blocking lock would hang the test.
#[derive(Debug, Clone, Default)]
pub struct NSLock {
    locked: bool,
}

impl NSLock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn lock(&mut self) -> Result<(), SystemError> {
        if self.locked {
            return Err(SystemError::AlreadyLocked);
        }
        self.locked = true;
        Ok(())
    }

    /// Try to take the lock. True when it was free.
    pub fn try_lock(&mut self) -> bool {
        if self.locked {
            false
        } else {
            self.locked = true;
            true
        }
    }

    pub fn unlock(&mut self) -> Result<(), SystemError> {
        if !self.locked {
            return Err(SystemError::NotLocked);
        }
        self.locked = false;
        Ok(())
    }

    pub fn is_locked(&self) -> bool {
        self.locked
    }
}

/// A recursive mutex: the same holder may lock it repeatedly,
/// and each lock needs a matching unlock.
#[derive(Debug, Clone, Default)]
pub struct NSRecursiveLock {
    count: u32,
}

impl NSRecursiveLock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn lock(&mut self) {
        self.count += 1;
    }

    pub fn unlock(&mut self) -> Result<(), SystemError> {
        if self.count == 0 {
            return Err(SystemError::NotLocked);
        }
        self.count -= 1;
        Ok(())
    }

    pub fn lock_count(&self) -> u32 {
        self.count
    }

    pub fn is_locked(&self) -> bool {
        self.count > 0
    }
}

/// A condition variable. `wait` records a waiter and returns
/// at once (the caller drives the schedule); `signal` wakes
/// one recorded waiter, `broadcast` wakes them all.
#[derive(Debug, Clone, Default)]
pub struct NSCondition {
    locked: bool,
    waiting: u64,
    signaled: u64,
    broadcasted: u64,
}

impl NSCondition {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn lock(&mut self) {
        self.locked = true;
    }

    pub fn unlock(&mut self) {
        self.locked = false;
    }

    pub fn wait(&mut self) {
        self.waiting += 1;
    }

    /// Wake one waiter. Returns true when one was waiting.
    pub fn signal(&mut self) -> bool {
        if self.waiting > 0 {
            self.waiting -= 1;
            self.signaled += 1;
            true
        } else {
            false
        }
    }

    /// Wake all waiters. Returns how many were waiting.
    pub fn broadcast(&mut self) -> u64 {
        let n = self.waiting;
        self.waiting = 0;
        self.broadcasted += n;
        n
    }

    pub fn waiting_count(&self) -> u64 {
        self.waiting
    }

    pub fn signaled_count(&self) -> u64 {
        self.signaled
    }

    pub fn broadcasted_count(&self) -> u64 {
        self.broadcasted
    }
}

/// A lock gated on a condition value. `lock_when_condition`
/// only takes the lock when the condition matches; unlocking
/// with a new condition sets it for the next waiter.
#[derive(Debug, Clone)]
pub struct NSConditionLock {
    condition: i32,
    locked: bool,
}

impl NSConditionLock {
    pub fn new(condition: i32) -> Self {
        Self {
            condition,
            locked: false,
        }
    }

    pub fn condition(&self) -> i32 {
        self.condition
    }

    pub fn lock(&mut self) {
        self.locked = true;
    }

    pub fn lock_when_condition(&mut self, condition: i32) -> Result<(), SystemError> {
        if self.condition != condition {
            return Err(SystemError::ConditionMismatch {
                expected: condition,
                actual: self.condition,
            });
        }
        self.locked = true;
        Ok(())
    }

    pub fn try_lock_when_condition(&mut self, condition: i32) -> bool {
        self.lock_when_condition(condition).is_ok()
    }

    pub fn unlock(&mut self) {
        self.locked = false;
    }

    pub fn unlock_with_condition(&mut self, condition: i32) {
        self.condition = condition;
        self.locked = false;
    }

    pub fn is_locked(&self) -> bool {
        self.locked
    }
}

/// A method signature: the type encodings of the return value
/// and each argument, in order. Argument 0 is the receiver
/// (`@`), argument 1 the selector (`:`), matching the ObjC
/// calling convention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NSMethodSignature {
    pub return_type: String,
    pub argument_types: Vec<String>,
    pub is_oneway: bool,
}

impl NSMethodSignature {
    /// Build from a return encoding and argument encodings.
    /// Empty argument lists and an empty return encoding are
    /// rejected.
    pub fn new(return_type: &str, argument_types: &[&str]) -> Result<Self, SystemError> {
        if return_type.is_empty() || argument_types.is_empty() {
            return Err(SystemError::InvalidSignature(
                "a signature needs a return type and at least one argument".to_string(),
            ));
        }
        Ok(Self {
            return_type: return_type.to_string(),
            argument_types: argument_types.iter().map(|s| s.to_string()).collect(),
            is_oneway: false,
        })
    }

    /// The number of arguments, receiver and selector included.
    pub fn number_of_arguments(&self) -> usize {
        self.argument_types.len()
    }

    /// The encoding of the argument at `index`, if it exists.
    pub fn argument_type_at(&self, index: usize) -> Option<&str> {
        self.argument_types.get(index).map(String::as_str)
    }

    /// The size in bytes of the return value, for the common
    /// encodings. Struct encodings report 8 (a pointer-sized
    /// handle in this runtime).
    pub fn method_return_length(&self) -> usize {
        match self.return_type.as_str() {
            "v" => 0,
            "B" | "c" | "C" => 1,
            "s" | "S" => 2,
            "i" | "I" | "f" => 4,
            "q" | "Q" | "d" | "@" | "#" | ":" => 8,
            _ => 8,
        }
    }

    /// The full type string, return type first.
    pub fn type_string(&self) -> String {
        let mut out = self.return_type.clone();
        for arg in &self.argument_types {
            out.push_str(arg);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_handle_reads_writes_and_seeks() {
        let mut h = NSFileHandle::with_string("0123456789");
        assert_eq!(h.read_data(4).unwrap(), b"0123");
        assert_eq!(h.offset(), 4);
        assert_eq!(h.available_data().unwrap(), b"456789");
        assert_eq!(h.offset(), 4);
        h.seek(0).unwrap();
        h.write_data(b"AB").unwrap();
        assert_eq!(h.bytes(), b"AB23456789");
        assert_eq!(h.read_to_end().unwrap(), b"23456789");
        assert_eq!(h.read_data(1).unwrap(), b"");
        assert!(h.seek(99).is_err());
        h.seek_to_end().unwrap();
        h.write_data(b"X").unwrap();
        assert_eq!(h.length(), 11);
        h.truncate(5).unwrap();
        assert_eq!(h.bytes(), b"AB234");
        h.close();
        assert!(h.is_closed());
        assert!(h.read_data(1).is_err());
        assert!(h.write_data(b"y").is_err());
    }

    #[test]
    fn process_info_reports_host_and_ios_version() {
        let mut info = NSProcessInfo::new("TestApp");
        info.arguments.push("--flag".to_string());
        info.set_environment("HOME", "/tmp");
        assert_eq!(info.arguments.len(), 2);
        assert_eq!(info.environment.get("HOME").unwrap(), "/tmp");
        assert_eq!(info.operating_system_version_string(), "18.0.0");
        assert!(info.processor_count() >= 1);
        assert!(info.physical_memory() > 0);
        assert!(!info.low_power_mode_enabled);
    }

    #[test]
    fn locks_track_holders_without_blocking() {
        let mut lock = NSLock::new();
        assert!(lock.lock().is_ok());
        assert!(lock.lock().is_err());
        assert!(!lock.try_lock());
        assert!(lock.unlock().is_ok());
        assert!(lock.unlock().is_err());
        assert!(lock.try_lock());
        assert!(lock.is_locked());

        let mut rlock = NSRecursiveLock::new();
        rlock.lock();
        rlock.lock();
        assert_eq!(rlock.lock_count(), 2);
        assert!(rlock.unlock().is_ok());
        assert!(rlock.unlock().is_ok());
        assert!(rlock.unlock().is_err());
    }

    #[test]
    fn condition_signals_and_broadcasts_waiters() {
        let mut cond = NSCondition::new();
        cond.wait();
        cond.wait();
        assert_eq!(cond.waiting_count(), 2);
        assert!(cond.signal());
        assert_eq!(cond.waiting_count(), 1);
        assert_eq!(cond.signaled_count(), 1);
        assert_eq!(cond.broadcast(), 1);
        assert_eq!(cond.waiting_count(), 0);
        assert!(!cond.signal());
    }

    #[test]
    fn condition_lock_gates_on_its_value() {
        let mut lock = NSConditionLock::new(0);
        assert!(lock.lock_when_condition(1).is_err());
        assert!(!lock.is_locked());
        assert!(lock.lock_when_condition(0).is_ok());
        assert!(lock.is_locked());
        lock.unlock_with_condition(1);
        assert_eq!(lock.condition(), 1);
        assert!(!lock.is_locked());
        assert!(lock.try_lock_when_condition(1));
    }

    #[test]
    fn method_signature_counts_arguments_and_sizes() {
        let sig = NSMethodSignature::new("i", &["@", ":", "i"]).unwrap();
        assert_eq!(sig.number_of_arguments(), 3);
        assert_eq!(sig.argument_type_at(0), Some("@"));
        assert_eq!(sig.argument_type_at(2), Some("i"));
        assert_eq!(sig.argument_type_at(3), None);
        assert_eq!(sig.method_return_length(), 4);
        assert_eq!(sig.type_string(), "i@:i");
        let void_sig = NSMethodSignature::new("v", &["@", ":"]).unwrap();
        assert_eq!(void_sig.method_return_length(), 0);
        assert!(NSMethodSignature::new("", &["@"]).is_err());
        assert!(NSMethodSignature::new("i", &[]).is_err());
    }
}
