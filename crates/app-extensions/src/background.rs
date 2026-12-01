//! BGTaskScheduler: background task registration and lifecycle.
//!
//! Milestone 23. The scheduler tracks task identifiers through
//! the states a real app sees: registered, submitted, running,
//! completed, expired. It runs no work itself: the host starts a
//! submitted task with `begin` and finishes it with `complete`,
//! and the system expires a task that runs too long with
//! `expire`. A transition from the wrong state is a typed error,
//! not a silent no-op.

use super::AppExtensionError;
use std::collections::HashMap;

/// Where a background task sits in its lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BGTaskState {
    Registered,
    Submitted,
    Running,
    Completed,
    Expired,
}

/// One registered task: its identifier and its current state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BGTask {
    pub identifier: String,
    pub state: BGTaskState,
}

/// The scheduler: a map from identifier to state.
#[derive(Debug, Default)]
pub struct BGTaskScheduler {
    tasks: HashMap<String, BGTaskState>,
}

impl BGTaskScheduler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a task identifier. Registering twice is an error.
    pub fn register(&mut self, identifier: &str) -> Result<(), AppExtensionError> {
        if self.tasks.contains_key(identifier) {
            return Err(AppExtensionError::DuplicateTask(identifier.to_string()));
        }
        self.tasks
            .insert(identifier.to_string(), BGTaskState::Registered);
        Ok(())
    }

    /// Submit a registered task for launch.
    pub fn submit(&mut self, identifier: &str) -> Result<(), AppExtensionError> {
        self.transition(identifier, BGTaskState::Registered, BGTaskState::Submitted, "submit")
    }

    /// Start a submitted task. The host runs the work.
    pub fn begin(&mut self, identifier: &str) -> Result<(), AppExtensionError> {
        self.transition(identifier, BGTaskState::Submitted, BGTaskState::Running, "begin")
    }

    /// Finish a running task.
    pub fn complete(&mut self, identifier: &str) -> Result<(), AppExtensionError> {
        self.transition(identifier, BGTaskState::Running, BGTaskState::Completed, "complete")
    }

    /// Expire a submitted or running task: the system gave up on
    /// it. A completed task cannot expire.
    pub fn expire(&mut self, identifier: &str) -> Result<(), AppExtensionError> {
        let state = self
            .tasks
            .get(identifier)
            .copied()
            .ok_or_else(|| AppExtensionError::UnknownTask(identifier.to_string()))?;
        match state {
            BGTaskState::Submitted | BGTaskState::Running => {
                self.tasks
                    .insert(identifier.to_string(), BGTaskState::Expired);
                Ok(())
            }
            _ => Err(AppExtensionError::InvalidTransition {
                identifier: identifier.to_string(),
                from: state,
                action: "expire",
            }),
        }
    }

    /// Current state of a task, if it is registered.
    pub fn state(&self, identifier: &str) -> Option<BGTaskState> {
        self.tasks.get(identifier).copied()
    }

    /// All registered tasks, in identifier order.
    pub fn tasks(&self) -> Vec<BGTask> {
        let mut tasks: Vec<BGTask> = self
            .tasks
            .iter()
            .map(|(identifier, state)| BGTask {
                identifier: identifier.clone(),
                state: *state,
            })
            .collect();
        tasks.sort_by(|a, b| a.identifier.cmp(&b.identifier));
        tasks
    }

    fn transition(
        &mut self,
        identifier: &str,
        from: BGTaskState,
        to: BGTaskState,
        action: &'static str,
    ) -> Result<(), AppExtensionError> {
        let state = self
            .tasks
            .get(identifier)
            .copied()
            .ok_or_else(|| AppExtensionError::UnknownTask(identifier.to_string()))?;
        if state != from {
            return Err(AppExtensionError::InvalidTransition {
                identifier: identifier.to_string(),
                from: state,
                action,
            });
        }
        self.tasks.insert(identifier.to_string(), to);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_runs_through_the_full_lifecycle() {
        let mut scheduler = BGTaskScheduler::new();
        scheduler.register("com.spyboy.refresh").unwrap();
        assert_eq!(
            scheduler.state("com.spyboy.refresh"),
            Some(BGTaskState::Registered)
        );
        scheduler.submit("com.spyboy.refresh").unwrap();
        assert_eq!(
            scheduler.state("com.spyboy.refresh"),
            Some(BGTaskState::Submitted)
        );
        scheduler.begin("com.spyboy.refresh").unwrap();
        assert_eq!(
            scheduler.state("com.spyboy.refresh"),
            Some(BGTaskState::Running)
        );
        scheduler.complete("com.spyboy.refresh").unwrap();
        assert_eq!(
            scheduler.state("com.spyboy.refresh"),
            Some(BGTaskState::Completed)
        );
    }

    #[test]
    fn expire_ends_a_running_task() {
        let mut scheduler = BGTaskScheduler::new();
        scheduler.register("com.spyboy.processing").unwrap();
        scheduler.submit("com.spyboy.processing").unwrap();
        scheduler.begin("com.spyboy.processing").unwrap();
        scheduler.expire("com.spyboy.processing").unwrap();
        assert_eq!(
            scheduler.state("com.spyboy.processing"),
            Some(BGTaskState::Expired)
        );
    }

    #[test]
    fn expire_also_ends_a_submitted_task() {
        let mut scheduler = BGTaskScheduler::new();
        scheduler.register("com.spyboy.fetch").unwrap();
        scheduler.submit("com.spyboy.fetch").unwrap();
        scheduler.expire("com.spyboy.fetch").unwrap();
        assert_eq!(
            scheduler.state("com.spyboy.fetch"),
            Some(BGTaskState::Expired)
        );
    }

    #[test]
    fn wrong_state_transitions_are_errors() {
        let mut scheduler = BGTaskScheduler::new();
        scheduler.register("com.spyboy.refresh").unwrap();
        // Cannot begin before submitting.
        assert!(scheduler.begin("com.spyboy.refresh").is_err());
        // Cannot complete before running.
        assert!(scheduler.complete("com.spyboy.refresh").is_err());
        // Cannot expire a merely registered task.
        assert!(scheduler.expire("com.spyboy.refresh").is_err());
        scheduler.submit("com.spyboy.refresh").unwrap();
        scheduler.begin("com.spyboy.refresh").unwrap();
        scheduler.complete("com.spyboy.refresh").unwrap();
        // A completed task cannot expire or run again.
        assert!(scheduler.expire("com.spyboy.refresh").is_err());
        assert!(scheduler.submit("com.spyboy.refresh").is_err());
    }

    #[test]
    fn unknown_and_duplicate_tasks_are_errors() {
        let mut scheduler = BGTaskScheduler::new();
        assert!(scheduler.submit("com.spyboy.missing").is_err());
        assert_eq!(scheduler.state("com.spyboy.missing"), None);
        scheduler.register("com.spyboy.refresh").unwrap();
        assert!(scheduler.register("com.spyboy.refresh").is_err());
        let tasks = scheduler.tasks();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].identifier, "com.spyboy.refresh");
    }
}
