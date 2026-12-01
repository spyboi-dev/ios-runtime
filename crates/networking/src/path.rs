//! `NWPathMonitor`: network path status, matching Network.framework.
//!
//! Milestone 36. A path monitor watches the route packets take to
//! the network: satisfied when the device can reach the internet,
//! unsatisfied when it cannot, satisfiable when a connection is
//! possible but not up yet. The expensive flag marks a metered
//! interface (cellular, hotspot) and the constrained flag marks
//! Low Data Mode. The monitor owns no threads and reads no system
//! state on its own: the caller drives it with `set_path`, the way
//! the rest of the runtime drives caller-clocked services, and
//! every change is recorded for the path update handler to drain.

use std::collections::VecDeque;

/// What the path can do right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathStatus {
    Satisfied,
    Unsatisfied,
    Satisfiable,
}

/// Which interface the path uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterfaceType {
    Wifi,
    Cellular,
    WiredEthernet,
    Loopback,
    Other,
}

/// One network path snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NWPath {
    pub status: PathStatus,
    /// Metered interface: cellular or a personal hotspot.
    pub is_expensive: bool,
    /// Low Data Mode is on for this path.
    pub is_constrained: bool,
    pub interface: InterfaceType,
}

impl NWPath {
    pub fn satisfied(interface: InterfaceType) -> Self {
        Self {
            status: PathStatus::Satisfied,
            is_expensive: false,
            is_constrained: false,
            interface,
        }
    }

    pub fn unsatisfied() -> Self {
        Self {
            status: PathStatus::Unsatisfied,
            is_expensive: false,
            is_constrained: false,
            interface: InterfaceType::Other,
        }
    }

    pub fn is_satisfied(&self) -> bool {
        self.status == PathStatus::Satisfied
    }
}

/// A path monitor. `start` begins watching, `cancel` stops it.
/// `set_path` is the caller driving a change: it records the new
/// path and queues it for the update handler. Setting the same
/// path twice in a row is not a change and queues nothing.
pub struct NWPathMonitor {
    running: bool,
    current: NWPath,
    pending: VecDeque<NWPath>,
    /// Every path the monitor has reported, in order.
    pub history: Vec<NWPath>,
}

impl NWPathMonitor {
    pub fn new() -> Self {
        Self {
            running: false,
            current: NWPath::unsatisfied(),
            pending: VecDeque::new(),
            history: Vec::new(),
        }
    }

    pub fn start(&mut self) {
        self.running = true;
        self.pending.push_back(self.current.clone());
    }

    pub fn cancel(&mut self) {
        self.running = false;
        self.pending.clear();
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn current_path(&self) -> &NWPath {
        &self.current
    }

    /// Drive a path change. Ignored while the monitor is stopped.
    /// Returns true when the path actually changed.
    pub fn set_path(&mut self, path: NWPath) -> bool {
        if !self.running {
            return false;
        }
        if path == self.current {
            return false;
        }
        self.current = path.clone();
        self.pending.push_back(path);
        true
    }

    /// Drain queued path updates, in the order they happened.
    /// Each drained update is appended to `history`.
    pub fn drain_updates(&mut self) -> Vec<NWPath> {
        let mut out = Vec::new();
        while let Some(path) = self.pending.pop_front() {
            self.history.push(path.clone());
            out.push(path);
        }
        out
    }
}

impl Default for NWPathMonitor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_reports_the_initial_path_once() {
        let mut monitor = NWPathMonitor::new();
        assert!(!monitor.is_running());
        monitor.start();
        assert!(monitor.is_running());
        let updates = monitor.drain_updates();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].status, PathStatus::Unsatisfied);
        assert!(monitor.drain_updates().is_empty());
    }

    #[test]
    fn path_changes_queue_updates_and_duplicates_do_not() {
        let mut monitor = NWPathMonitor::new();
        monitor.start();
        monitor.drain_updates();
        let wifi = NWPath::satisfied(InterfaceType::Wifi);
        assert!(monitor.set_path(wifi.clone()));
        assert!(!monitor.set_path(wifi));
        let cell = NWPath {
            status: PathStatus::Satisfied,
            is_expensive: true,
            is_constrained: false,
            interface: InterfaceType::Cellular,
        };
        assert!(monitor.set_path(cell));
        let updates = monitor.drain_updates();
        assert_eq!(updates.len(), 2);
        assert_eq!(updates[0].interface, InterfaceType::Wifi);
        assert!(!updates[0].is_expensive);
        assert!(updates[1].is_expensive);
        assert_eq!(updates[1].interface, InterfaceType::Cellular);
        assert_eq!(monitor.history.len(), 3);
    }

    #[test]
    fn constrained_satisfiable_path_is_recorded() {
        let mut monitor = NWPathMonitor::new();
        monitor.start();
        monitor.drain_updates();
        let path = NWPath {
            status: PathStatus::Satisfiable,
            is_expensive: false,
            is_constrained: true,
            interface: InterfaceType::Wifi,
        };
        assert!(monitor.set_path(path));
        assert!(!monitor.current_path().is_satisfied());
        assert!(monitor.current_path().is_constrained);
        let updates = monitor.drain_updates();
        assert_eq!(updates[0].status, PathStatus::Satisfiable);
    }

    #[test]
    fn cancel_stops_updates_and_clears_the_queue() {
        let mut monitor = NWPathMonitor::new();
        monitor.start();
        monitor.cancel();
        assert!(!monitor.is_running());
        assert!(!monitor.set_path(NWPath::satisfied(InterfaceType::Wifi)));
        assert!(monitor.drain_updates().is_empty());
    }
}
