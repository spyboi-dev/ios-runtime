//! Background tasks with expiration handlers, matching
//! `UIApplication.beginBackgroundTaskWithExpirationHandler:`.
//!
//! Milestone 36. When the app moves to the background it gets a
//! short budget to finish work: `begin_background_task` returns
//! a task identifier, and the task must call `end_background_task`
//! before the budget runs out. When the budget expires the
//! expiration handler runs and the task is ended for it. The
//! manager owns no threads and no wall clock: the caller drives
//! time with `advance_time`, the way the rest of the runtime
//! drives caller-clocked services. The default budget is 30
//! seconds, the budget iOS grants a backgrounded app.

use crate::EnvError;
use std::collections::HashMap;

/// The budget a background task gets, in seconds.
pub const DEFAULT_BACKGROUND_TASK_BUDGET_SECS: u64 = 30;

/// One background task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundTask {
    pub id: u64,
    pub name: String,
    /// Seconds left before the expiration handler runs.
    pub time_remaining_secs: u64,
    pub expired: bool,
}

/// Manages background tasks for the app. Expiration handlers are
/// recorded as named actions: the manager calls them by logging
/// the expiration and marking the task expired, and the caller
/// reads `expired_task_ids` to run its own cleanup.
pub struct BackgroundTaskManager {
    tasks: HashMap<u64, BackgroundTask>,
    next_id: u64,
    budget_secs: u64,
    /// Ids whose expiration handler has fired, in order.
    pub expired_task_ids: Vec<u64>,
    /// Log of begin/end/expire events, in order.
    pub log: Vec<String>,
}

impl BackgroundTaskManager {
    pub fn new() -> Self {
        Self {
            tasks: HashMap::new(),
            next_id: 1,
            budget_secs: DEFAULT_BACKGROUND_TASK_BUDGET_SECS,
            expired_task_ids: Vec::new(),
            log: Vec::new(),
        }
    }

    pub fn with_budget_secs(mut self, secs: u64) -> Self {
        self.budget_secs = secs.max(1);
        self
    }

    /// Begin a background task. Returns its identifier.
    pub fn begin_background_task(&mut self, name: &str) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.tasks.insert(
            id,
            BackgroundTask {
                id,
                name: name.to_string(),
                time_remaining_secs: self.budget_secs,
                expired: false,
            },
        );
        self.log.push(format!("began background task {id} ({name})"));
        id
    }

    /// End a background task. Returns false when the id is
    /// unknown or already ended/expired.
    pub fn end_background_task(&mut self, id: u64) -> bool {
        match self.tasks.remove(&id) {
            Some(task) => {
                self.log
                    .push(format!("ended background task {id} ({})", task.name));
                true
            }
            None => false,
        }
    }

    /// How much budget a live task has left.
    pub fn time_remaining(&self, id: u64) -> Option<u64> {
        self.tasks.get(&id).map(|t| t.time_remaining_secs)
    }

    /// Drive time forward. Tasks whose budget runs out expire:
    /// the expiration handler fires (recorded in
    /// `expired_task_ids` and the log) and the task is ended.
    pub fn advance_time(&mut self, secs: u64) {
        let mut expired = Vec::new();
        for task in self.tasks.values_mut() {
            if secs >= task.time_remaining_secs {
                task.time_remaining_secs = 0;
                task.expired = true;
                expired.push(task.id);
            } else {
                task.time_remaining_secs -= secs;
            }
        }
        for id in expired {
            let task = self.tasks.remove(&id).unwrap();
            self.expired_task_ids.push(id);
            self.log.push(format!(
                "expiration handler fired for background task {id} ({})",
                task.name
            ));
        }
    }

    pub fn task(&self, id: u64) -> Option<&BackgroundTask> {
        self.tasks.get(&id)
    }

    pub fn live_tasks(&self) -> Vec<&BackgroundTask> {
        let mut tasks: Vec<&BackgroundTask> = self.tasks.values().collect();
        tasks.sort_by_key(|t| t.id);
        tasks
    }
}

impl Default for BackgroundTaskManager {
    fn default() -> Self {
        Self::new()
    }
}

/// `beginBackgroundTask` on a session manager: a convenience
/// wrapper so scene code can start a task without importing the
/// manager type. Kept here so the error type stays `EnvError`.
pub fn begin_task_for_session(
    manager: &mut BackgroundTaskManager,
    session_id: &str,
    name: &str,
) -> Result<u64, EnvError> {
    if session_id.is_empty() {
        return Err(EnvError::InvalidState(
            "background task needs a session id".to_string(),
        ));
    }
    Ok(manager.begin_background_task(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn begin_end_and_time_remaining() {
        let mut manager = BackgroundTaskManager::new();
        let id = manager.begin_background_task("upload");
        assert_eq!(manager.time_remaining(id), Some(30));
        manager.advance_time(10);
        assert_eq!(manager.time_remaining(id), Some(20));
        assert!(manager.end_background_task(id));
        assert_eq!(manager.time_remaining(id), None);
        assert!(!manager.end_background_task(id));
    }

    #[test]
    fn expiry_fires_the_handler_and_ends_the_task() {
        let mut manager = BackgroundTaskManager::new().with_budget_secs(30);
        let first = manager.begin_background_task("upload");
        let second = manager.begin_background_task("sync");
        manager.advance_time(30);
        let mut expired = manager.expired_task_ids.clone();
        expired.sort_unstable();
        assert_eq!(expired, vec![first, second]);
        assert!(manager.live_tasks().is_empty());
        assert!(manager
            .log
            .iter()
            .any(|l| l.contains("expiration handler fired")));
        // Advancing further expires nothing twice.
        manager.advance_time(30);
        assert_eq!(manager.expired_task_ids.len(), 2);
    }

    #[test]
    fn ending_before_expiry_never_fires_the_handler() {
        let mut manager = BackgroundTaskManager::new();
        let id = manager.begin_background_task("upload");
        manager.advance_time(29);
        assert!(manager.end_background_task(id));
        manager.advance_time(30);
        assert!(manager.expired_task_ids.is_empty());
    }

    #[test]
    fn partial_advance_counts_down_each_task() {
        let mut manager = BackgroundTaskManager::new().with_budget_secs(30);
        let a = manager.begin_background_task("a");
        manager.advance_time(10);
        let b = manager.begin_background_task("b");
        manager.advance_time(10);
        assert_eq!(manager.time_remaining(a), Some(10));
        assert_eq!(manager.time_remaining(b), Some(20));
        manager.advance_time(10);
        assert_eq!(manager.expired_task_ids, vec![a]);
        assert_eq!(manager.time_remaining(b), Some(10));
    }
}
