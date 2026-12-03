//! Round 6: BGTaskScheduler background task scheduling.
//!
//! `BGTaskScheduler` runs deferred work when the system
//! decides conditions are right. An app declares the task
//! identifiers it may schedule in its Info.plist
//! (`BGTaskSchedulerPermittedIdentifiers`), registers a
//! launch handler per identifier, and submits requests with
//! an earliest begin date. Submitting an identifier that
//! was never registered fails. Submitting the same
//! identifier twice replaces the pending request. A
//! processing task additionally waits for its conditions:
//! network connectivity, external power, or both.
//!
//! This scheduler models that contract on a caller-driven
//! clock, like the rest of the runtime. `due_tasks6` is
//! the system's launch decision: pending requests whose
//! earliest begin date has passed and whose conditions
//! hold, oldest first. `run_due6` launches them and starts
//! their expiration budget; `expire_launched6` ends tasks
//! that outran it, the way the system calls the expiration
//! handler and terminates the task.

use crate::EnvError;

/// What kind of background work a request asks for.
/// App-refresh tasks get a short budget; processing tasks
/// get a long one and may require conditions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BgTaskKind6 {
    AppRefresh,
    Processing {
        requires_network: bool,
        requires_power: bool,
    },
}

impl BgTaskKind6 {
    /// Seconds a launched task may run before the system
    /// expires it. App refresh matches the 30-second
    /// background budget; processing tasks get the longer
    /// window the system grants overnight work.
    pub fn expiration_budget_secs(&self) -> i64 {
        match self {
            BgTaskKind6::AppRefresh => 30,
            BgTaskKind6::Processing { .. } => 600,
        }
    }

    fn conditions_met(&self, conditions: &BgConditions6) -> bool {
        match self {
            BgTaskKind6::AppRefresh => true,
            BgTaskKind6::Processing {
                requires_network,
                requires_power,
            } => {
                (!requires_network || conditions.network_available)
                    && (!requires_power || conditions.external_power)
            }
        }
    }
}

/// One submitted background task request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BgTaskRequest6 {
    pub identifier: String,
    pub kind: BgTaskKind6,
    /// Earliest begin date, seconds since 1970. The system
    /// never launches before this; it may launch later.
    pub earliest_begin_unix: i64,
}

impl BgTaskRequest6 {
    pub fn app_refresh(identifier: &str, earliest_begin_unix: i64) -> Self {
        Self {
            identifier: identifier.to_string(),
            kind: BgTaskKind6::AppRefresh,
            earliest_begin_unix,
        }
    }

    pub fn processing(
        identifier: &str,
        earliest_begin_unix: i64,
        requires_network: bool,
        requires_power: bool,
    ) -> Self {
        Self {
            identifier: identifier.to_string(),
            kind: BgTaskKind6::Processing {
                requires_network,
                requires_power,
            },
            earliest_begin_unix,
        }
    }
}

/// Device conditions the system weighs before launching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BgConditions6 {
    pub network_available: bool,
    pub external_power: bool,
}

impl BgConditions6 {
    pub fn all() -> Self {
        Self {
            network_available: true,
            external_power: true,
        }
    }

    pub fn none() -> Self {
        Self {
            network_available: false,
            external_power: false,
        }
    }
}

/// A launched task and its expiration deadline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchedTask6 {
    pub identifier: String,
    pub kind: BgTaskKind6,
    pub launched_unix: i64,
    pub expires_unix: i64,
}

/// What one `run_due6`/`expire_launched6` pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BgScheduleReport6 {
    pub launched: Vec<String>,
    pub expired: Vec<String>,
    pub completed: Vec<String>,
}

/// The scheduler: registered identifiers, pending requests,
/// launched tasks, and a journal of every decision.
#[derive(Debug, Default)]
pub struct BgScheduler6 {
    registered: Vec<String>,
    pending: Vec<BgTaskRequest6>,
    launched: Vec<LaunchedTask6>,
    /// Launch, expiration, and completion events in order.
    pub journal: Vec<String>,
}

impl BgScheduler6 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a launch handler for an identifier. Returns
    /// false when the identifier is already registered, the
    /// way `registerForTaskWithIdentifier` reports a second
    /// registration.
    pub fn register6(&mut self, identifier: &str) -> bool {
        if identifier.is_empty() || self.registered.iter().any(|r| r == identifier) {
            return false;
        }
        self.registered.push(identifier.to_string());
        true
    }

    pub fn is_registered6(&self, identifier: &str) -> bool {
        self.registered.iter().any(|r| r == identifier)
    }

    /// Submit a request. The identifier must be registered;
    /// a second submission for the same identifier replaces
    /// the pending request, as the system does.
    pub fn submit6(&mut self, request: BgTaskRequest6) -> Result<(), EnvError> {
        if request.identifier.is_empty() {
            return Err(EnvError::InvalidState(
                "background task identifier is empty".to_string(),
            ));
        }
        if !self.is_registered6(&request.identifier) {
            return Err(EnvError::InvalidState(format!(
                "background task identifier {} is not registered",
                request.identifier
            )));
        }
        if let Some(existing) = self
            .pending
            .iter_mut()
            .find(|p| p.identifier == request.identifier)
        {
            self.journal.push(format!(
                "replaced pending background task {}",
                request.identifier
            ));
            *existing = request;
        } else {
            self.journal.push(format!(
                "submitted background task {}",
                request.identifier
            ));
            self.pending.push(request);
        }
        Ok(())
    }

    /// Cancel the pending request for an identifier.
    /// Returns false when nothing was pending. Launched
    /// tasks are not cancelled; they run to completion or
    /// expiration.
    pub fn cancel6(&mut self, identifier: &str) -> bool {
        let before = self.pending.len();
        self.pending.retain(|p| p.identifier != identifier);
        if self.pending.len() != before {
            self.journal
                .push(format!("cancelled background task {identifier}"));
            true
        } else {
            false
        }
    }

    pub fn pending_count6(&self) -> usize {
        self.pending.len()
    }

    pub fn pending6(&self, identifier: &str) -> Option<&BgTaskRequest6> {
        self.pending.iter().find(|p| p.identifier == identifier)
    }

    /// Requests the system would launch at `now_unix` under
    /// `conditions`: earliest begin reached and conditions
    /// met, ordered by earliest begin, then identifier.
    pub fn due_tasks6(&self, now_unix: i64, conditions: &BgConditions6) -> Vec<&BgTaskRequest6> {
        let mut due: Vec<&BgTaskRequest6> = self
            .pending
            .iter()
            .filter(|p| {
                p.earliest_begin_unix <= now_unix && p.kind.conditions_met(conditions)
            })
            .collect();
        due.sort_by(|a, b| {
            a.earliest_begin_unix
                .cmp(&b.earliest_begin_unix)
                .then_with(|| a.identifier.cmp(&b.identifier))
        });
        due
    }

    /// Launch every due task: pending requests leave the
    /// queue and start their expiration budget.
    pub fn run_due6(&mut self, now_unix: i64, conditions: &BgConditions6) -> BgScheduleReport6 {
        let due_ids: Vec<String> = self
            .due_tasks6(now_unix, conditions)
            .iter()
            .map(|p| p.identifier.clone())
            .collect();
        let mut report = BgScheduleReport6::default();
        for id in due_ids {
            if let Some(pos) = self.pending.iter().position(|p| p.identifier == id) {
                let request = self.pending.remove(pos);
                let expires = now_unix + request.kind.expiration_budget_secs();
                self.journal.push(format!("launched background task {id}"));
                report.launched.push(id.clone());
                self.launched.push(LaunchedTask6 {
                    identifier: id,
                    kind: request.kind,
                    launched_unix: now_unix,
                    expires_unix: expires,
                });
            }
        }
        report
    }

    /// Mark a launched task complete (`setTaskCompleted`).
    /// Returns false when the identifier is not launched.
    pub fn complete6(&mut self, identifier: &str) -> bool {
        let before = self.launched.len();
        self.launched.retain(|t| t.identifier != identifier);
        if self.launched.len() != before {
            self.journal
                .push(format!("completed background task {identifier}"));
            true
        } else {
            false
        }
    }

    /// Expire launched tasks whose budget ran out by
    /// `now_unix`. Expired tasks leave the launched set;
    /// the journal records the expiration the way the
    /// system fires the expiration handler.
    pub fn expire_launched6(&mut self, now_unix: i64) -> BgScheduleReport6 {
        let mut report = BgScheduleReport6::default();
        let mut kept = Vec::new();
        for task in self.launched.drain(..) {
            if now_unix >= task.expires_unix {
                self.journal.push(format!(
                    "expired background task {}",
                    task.identifier
                ));
                report.expired.push(task.identifier);
            } else {
                kept.push(task);
            }
        }
        self.launched = kept;
        report
    }

    pub fn launched_count6(&self) -> usize {
        self.launched.len()
    }

    pub fn launched6(&self, identifier: &str) -> Option<&LaunchedTask6> {
        self.launched.iter().find(|t| t.identifier == identifier)
    }

    /// The next time any pending task becomes due under the
    /// given conditions, assuming conditions hold from now
    /// on. Tasks whose conditions do not hold contribute
    /// nothing. Returns the earliest such time, which may
    /// be in the past for already-due tasks.
    pub fn next_wake6(&self, conditions: &BgConditions6) -> Option<i64> {
        self.pending
            .iter()
            .filter(|p| p.kind.conditions_met(conditions))
            .map(|p| p.earliest_begin_unix)
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scheduler_with(ids: &[&str]) -> BgScheduler6 {
        let mut s = BgScheduler6::new();
        for id in ids {
            assert!(s.register6(id));
        }
        s
    }

    #[test]
    fn submit_requires_registration() {
        let mut s = BgScheduler6::new();
        assert!(s.submit6(BgTaskRequest6::app_refresh("com.example.refresh", 100)).is_err());
        assert!(s.register6("com.example.refresh"));
        assert!(!s.register6("com.example.refresh"));
        assert!(s.submit6(BgTaskRequest6::app_refresh("com.example.refresh", 100)).is_ok());
        assert!(s.submit6(BgTaskRequest6::app_refresh("", 100)).is_err());
    }

    #[test]
    fn resubmit_replaces_pending_request() {
        let mut s = scheduler_with(&["com.example.refresh"]);
        s.submit6(BgTaskRequest6::app_refresh("com.example.refresh", 100)).unwrap();
        s.submit6(BgTaskRequest6::app_refresh("com.example.refresh", 500)).unwrap();
        assert_eq!(s.pending_count6(), 1);
        assert_eq!(s.pending6("com.example.refresh").unwrap().earliest_begin_unix, 500);
    }

    #[test]
    fn due_tasks_respect_earliest_begin_and_order() {
        let mut s = scheduler_with(&["b.task", "a.task", "c.task"]);
        s.submit6(BgTaskRequest6::app_refresh("b.task", 200)).unwrap();
        s.submit6(BgTaskRequest6::app_refresh("a.task", 200)).unwrap();
        s.submit6(BgTaskRequest6::app_refresh("c.task", 900)).unwrap();
        let due = s.due_tasks6(300, &BgConditions6::none());
        let ids: Vec<&str> = due.iter().map(|t| t.identifier.as_str()).collect();
        assert_eq!(ids, vec!["a.task", "b.task"]);
        assert_eq!(s.next_wake6(&BgConditions6::none()), Some(200));
    }

    #[test]
    fn processing_tasks_wait_for_conditions() {
        let mut s = scheduler_with(&["com.example.process", "com.example.refresh"]);
        s.submit6(BgTaskRequest6::processing("com.example.process", 100, true, true)).unwrap();
        s.submit6(BgTaskRequest6::app_refresh("com.example.refresh", 100)).unwrap();
        // No network, no power: only the refresh task is due.
        let due = s.due_tasks6(200, &BgConditions6::none());
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].identifier, "com.example.refresh");
        // Network only: processing still waits for power.
        let net_only = BgConditions6 { network_available: true, external_power: false };
        assert_eq!(s.due_tasks6(200, &net_only).len(), 1);
        // Both: both due.
        assert_eq!(s.due_tasks6(200, &BgConditions6::all()).len(), 2);
        assert_eq!(s.next_wake6(&BgConditions6::none()), Some(100));
    }

    #[test]
    fn run_due_launches_and_expires_by_budget() {
        let mut s = scheduler_with(&["com.example.refresh", "com.example.process"]);
        s.submit6(BgTaskRequest6::app_refresh("com.example.refresh", 100)).unwrap();
        s.submit6(BgTaskRequest6::processing("com.example.process", 100, false, false)).unwrap();
        let report = s.run_due6(150, &BgConditions6::all());
        assert_eq!(report.launched.len(), 2);
        assert_eq!(s.pending_count6(), 0);
        assert_eq!(s.launched_count6(), 2);
        assert_eq!(s.launched6("com.example.refresh").unwrap().expires_unix, 180);
        assert_eq!(s.launched6("com.example.process").unwrap().expires_unix, 750);
        // At 180 the refresh task expires; processing runs on.
        let report = s.expire_launched6(180);
        assert_eq!(report.expired, vec!["com.example.refresh".to_string()]);
        assert_eq!(s.launched_count6(), 1);
        // Completing the processing task removes it.
        assert!(s.complete6("com.example.process"));
        assert_eq!(s.launched_count6(), 0);
        assert!(!s.complete6("com.example.process"));
    }

    #[test]
    fn cancel_removes_only_pending() {
        let mut s = scheduler_with(&["com.example.refresh"]);
        s.submit6(BgTaskRequest6::app_refresh("com.example.refresh", 100)).unwrap();
        assert!(s.cancel6("com.example.refresh"));
        assert!(!s.cancel6("com.example.refresh"));
        s.submit6(BgTaskRequest6::app_refresh("com.example.refresh", 100)).unwrap();
        s.run_due6(100, &BgConditions6::all());
        assert!(!s.cancel6("com.example.refresh"));
        assert_eq!(s.launched_count6(), 1);
    }

    #[test]
    fn journal_records_the_lifecycle() {
        let mut s = scheduler_with(&["com.example.refresh"]);
        s.submit6(BgTaskRequest6::app_refresh("com.example.refresh", 100)).unwrap();
        s.run_due6(100, &BgConditions6::all());
        s.expire_launched6(200);
        assert_eq!(
            s.journal,
            vec![
                "submitted background task com.example.refresh",
                "launched background task com.example.refresh",
                "expired background task com.example.refresh",
            ]
        );
    }
}
