//! NSOperationQueue: operations with dependencies, priorities,
//! and cancellation, run on a caller-driven drain.
//!
//! A real NSOperationQueue runs operations on threads. This
//! queue runs them synchronously when the caller drains it, so
//! the order is deterministic: an operation runs only after its
//! dependencies finished, highest priority first, and cancelled
//! operations are skipped. A cancelled operation counts as
//! finished for its dependents, so a dependent still runs.
//! `max_concurrent_operations` caps how many operations one
//! drain call runs; -1 means no cap.

use std::collections::HashMap;
use std::fmt;

/// An operation handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OperationId(pub u64);

/// Operation priority, matching NSOperationQueuePriority values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OperationPriority {
    VeryLow = -8,
    Low = -4,
    Normal = 0,
    High = 4,
    VeryHigh = 8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationError {
    UnknownOperation(OperationId),
    UnknownDependency {
        operation: OperationId,
        dependency: OperationId,
    },
}

impl fmt::Display for OperationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownOperation(id) => write!(f, "unknown operation {}", id.0),
            Self::UnknownDependency {
                operation,
                dependency,
            } => write!(
                f,
                "operation {} depends on unknown operation {}",
                operation.0, dependency.0
            ),
        }
    }
}

impl std::error::Error for OperationError {}

struct Operation {
    id: OperationId,
    name: String,
    priority: OperationPriority,
    dependencies: Vec<OperationId>,
    cancelled: bool,
    finished: bool,
    body: Option<Box<dyn FnOnce() -> i64>>,
}

/// A queue of block operations, drained by the caller.
pub struct NSOperationQueue {
    operations: HashMap<OperationId, Operation>,
    next_id: u64,
    /// Operations per drain call, or -1 for no cap.
    pub max_concurrent_operations: i64,
    /// (name, return value) of operations that ran, in run order.
    pub completed: Vec<(String, i64)>,
    /// Names of operations skipped because they were cancelled.
    pub skipped: Vec<String>,
}

impl NSOperationQueue {
    pub fn new() -> Self {
        Self {
            operations: HashMap::new(),
            next_id: 1,
            max_concurrent_operations: -1,
            completed: Vec::new(),
            skipped: Vec::new(),
        }
    }

    /// Add an operation. Every dependency must already exist.
    /// The body returns a value the queue records on completion.
    pub fn add_operation<F>(
        &mut self,
        name: &str,
        priority: OperationPriority,
        dependencies: &[OperationId],
        body: F,
    ) -> Result<OperationId, OperationError>
    where
        F: FnOnce() -> i64 + 'static,
    {
        let id = OperationId(self.next_id);
        self.next_id += 1;
        for dep in dependencies {
            if !self.operations.contains_key(dep) {
                return Err(OperationError::UnknownDependency {
                    operation: id,
                    dependency: *dep,
                });
            }
        }
        self.operations.insert(
            id,
            Operation {
                id,
                name: name.to_string(),
                priority,
                dependencies: dependencies.to_vec(),
                cancelled: false,
                finished: false,
                body: Some(Box::new(body)),
            },
        );
        Ok(id)
    }

    pub fn cancel_operation(&mut self, id: OperationId) -> Result<(), OperationError> {
        match self.operations.get_mut(&id) {
            Some(op) => {
                op.cancelled = true;
                Ok(())
            }
            None => Err(OperationError::UnknownOperation(id)),
        }
    }

    pub fn cancel_all_operations(&mut self) {
        for op in self.operations.values_mut() {
            op.cancelled = true;
        }
    }

    /// Run operations until none is runnable. Cancelled
    /// operations are recorded in `skipped` and count as
    /// finished, so their dependents still run. Returns how many
    /// operations ran in this call.
    pub fn drain(&mut self) -> usize {
        // Cancelled operations finish without running.
        let cancelled: Vec<OperationId> = self
            .operations
            .values()
            .filter(|op| op.cancelled && !op.finished)
            .map(|op| op.id)
            .collect();
        for id in cancelled {
            let op = self.operations.get_mut(&id).unwrap();
            op.finished = true;
            self.skipped.push(op.name.clone());
        }

        let cap = if self.max_concurrent_operations < 0 {
            usize::MAX
        } else {
            self.max_concurrent_operations as usize
        };
        let mut ran = 0;
        while ran < cap {
            let next = self
                .operations
                .values()
                .filter(|op| {
                    !op.finished
                        && !op.cancelled
                        && op.dependencies.iter().all(|dep| {
                            self.operations.get(dep).map(|d| d.finished).unwrap_or(false)
                        })
                })
                .max_by_key(|op| (op.priority, std::cmp::Reverse(op.id.0)))
                .map(|op| op.id);
            let Some(id) = next else { break };
            let op = self.operations.get_mut(&id).unwrap();
            let body = op.body.take().expect("operation body runs once");
            let name = op.name.clone();
            let value = body();
            op.finished = true;
            self.completed.push((name, value));
            ran += 1;
        }
        ran
    }

    /// Operations that have not finished, cancelled or not.
    pub fn pending_count(&self) -> usize {
        self.operations.values().filter(|op| !op.finished).count()
    }

    pub fn is_finished(&self, id: OperationId) -> Result<bool, OperationError> {
        match self.operations.get(&id) {
            Some(op) => Ok(op.finished),
            None => Err(OperationError::UnknownOperation(id)),
        }
    }
}

impl Default for NSOperationQueue {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependencies_run_before_dependents_in_priority_order() {
        let mut queue = NSOperationQueue::new();
        let a = queue
            .add_operation("a", OperationPriority::Normal, &[], || 1)
            .unwrap();
        queue
            .add_operation("b", OperationPriority::VeryHigh, &[a], || 2)
            .unwrap();
        queue
            .add_operation("c", OperationPriority::VeryLow, &[], || 3)
            .unwrap();
        assert_eq!(queue.drain(), 3);
        assert_eq!(
            queue.completed,
            vec![
                ("a".to_string(), 1),
                ("b".to_string(), 2),
                ("c".to_string(), 3),
            ]
        );
        assert_eq!(queue.pending_count(), 0);
        assert!(queue.is_finished(a).unwrap());
    }

    #[test]
    fn priority_orders_runnable_operations() {
        let mut queue = NSOperationQueue::new();
        queue
            .add_operation("low", OperationPriority::Low, &[], || 1)
            .unwrap();
        queue
            .add_operation("high", OperationPriority::High, &[], || 2)
            .unwrap();
        queue
            .add_operation("normal", OperationPriority::Normal, &[], || 3)
            .unwrap();
        queue.drain();
        let names: Vec<&str> = queue
            .completed
            .iter()
            .map(|(n, _)| n.as_str())
            .collect();
        assert_eq!(names, vec!["high", "normal", "low"]);
    }

    #[test]
    fn cancelled_operation_is_skipped_and_unblocks_dependents() {
        let mut queue = NSOperationQueue::new();
        let a = queue
            .add_operation("a", OperationPriority::Normal, &[], || 1)
            .unwrap();
        let b = queue
            .add_operation("b", OperationPriority::Normal, &[a], || 2)
            .unwrap();
        queue.cancel_operation(a).unwrap();
        assert_eq!(queue.drain(), 1);
        assert_eq!(queue.skipped, vec!["a".to_string()]);
        assert_eq!(queue.completed, vec![("b".to_string(), 2)]);
        assert!(queue.is_finished(b).unwrap());
    }

    #[test]
    fn max_concurrent_caps_one_drain_call() {
        let mut queue = NSOperationQueue::new();
        queue.max_concurrent_operations = 2;
        for i in 0..4 {
            queue
                .add_operation(&format!("op{i}"), OperationPriority::Normal, &[], move || i)
                .unwrap();
        }
        assert_eq!(queue.drain(), 2);
        assert_eq!(queue.pending_count(), 2);
        assert_eq!(queue.drain(), 2);
        assert_eq!(queue.pending_count(), 0);
        assert_eq!(queue.completed.len(), 4);
    }

    #[test]
    fn unknown_dependency_and_operation_are_errors() {
        let mut queue = NSOperationQueue::new();
        let missing = OperationId(99);
        assert!(matches!(
            queue.add_operation("x", OperationPriority::Normal, &[missing], || 0),
            Err(OperationError::UnknownDependency { .. })
        ));
        assert!(matches!(
            queue.cancel_operation(missing),
            Err(OperationError::UnknownOperation(_))
        ));
        queue.cancel_all_operations();
        assert_eq!(queue.drain(), 0);
    }
}
