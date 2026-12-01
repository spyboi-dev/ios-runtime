//! Swift task-local values, task priority, and cooperative
//! cancellation.
//!
//! Milestone 43. Swift's `@TaskLocal` values are scoped: a
//! task reads the value bound by the nearest enclosing
//! `withValue` call, and the binding is gone when the call
//! returns. The stack here is thread-local, so each host thread
//! a task runs on carries its own bindings, and a binding never
//! leaks into another task. `TaskPriority` is the same ordering
//! Swift uses for scheduling hints: a higher priority does not
//! pre-empt anything here, but it is recorded on the task and
//! visible through its handle, so a child spawned with a
//! priority keeps it. Cancellation is cooperative, the way
//! Swift's is: `cancel` marks the token, and the task notices
//! it only when it calls `check` or `is_cancelled`.

use super::SwiftError;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Swift task priority, low to high. The raw values are the
/// ordering this runtime uses; Swift's own raw values differ,
/// but the order is the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TaskPriority {
    Background,
    Utility,
    Default,
    UserInitiated,
    High,
}

impl TaskPriority {
    /// The ordering value, 0 for background up to 4 for high.
    pub fn raw_value(self) -> u8 {
        match self {
            TaskPriority::Background => 0,
            TaskPriority::Utility => 1,
            TaskPriority::Default => 2,
            TaskPriority::UserInitiated => 3,
            TaskPriority::High => 4,
        }
    }

    /// True when this priority outranks `other`.
    pub fn is_higher_than(self, other: TaskPriority) -> bool {
        self > other
    }
}

impl Default for TaskPriority {
    fn default() -> Self {
        TaskPriority::Default
    }
}

/// One bound value in a task-local stack.
#[derive(Debug, Clone, PartialEq)]
pub enum TaskLocalValue {
    Int(u64),
    Text(String),
    Bool(bool),
}

thread_local! {
    static TASK_LOCALS: RefCell<HashMap<String, Vec<TaskLocalValue>>> =
        RefCell::new(HashMap::new());
}

/// A task-local value: a named slot with a default, bound by
/// `with_value` for the duration of a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskLocal {
    pub name: String,
}

impl TaskLocal {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
        }
    }

    /// The current value: the top of the stack for this name,
    /// or `default` when nothing is bound.
    pub fn current(&self, default: &TaskLocalValue) -> TaskLocalValue {
        TASK_LOCALS.with(|locals| {
            locals
                .borrow()
                .get(&self.name)
                .and_then(|stack| stack.last().cloned())
                .unwrap_or_else(|| default.clone())
        })
    }

    /// Run `f` with `value` bound for this name. The binding is
    /// popped when `f` returns, even when `f` panics.
    pub fn with_value<T, F>(&self, value: TaskLocalValue, f: F) -> T
    where
        F: FnOnce() -> T,
    {
        TASK_LOCALS.with(|locals| {
            locals
                .borrow_mut()
                .entry(self.name.clone())
                .or_default()
                .push(value);
        });
        let _guard = TaskLocalGuard {
            name: self.name.clone(),
        };
        f()
    }
}

/// Pops the binding when it drops, so a panic inside the
/// scoped call cannot leak a value into the next call.
struct TaskLocalGuard {
    name: String,
}

impl Drop for TaskLocalGuard {
    fn drop(&mut self) {
        TASK_LOCALS.with(|locals| {
            if let Some(stack) = locals.borrow_mut().get_mut(&self.name) {
                stack.pop();
            }
        });
    }
}

/// A cooperative cancellation token. `cancel` marks it; the
/// task checks it with `is_cancelled` or `check`, which is a
/// typed error when cancelled. The token is shared, so the
/// canceller and the task hold the same flag.
#[derive(Debug, Clone, Default)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
}

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    /// Mark the token cancelled.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// True once `cancel` has been called.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Return `Err(SwiftError::Cancelled)` when cancelled,
    /// `Ok(())` otherwise.
    pub fn check(&self) -> Result<(), SwiftError> {
        if self.is_cancelled() {
            Err(SwiftError::Cancelled)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_local_defaults_and_scoping() {
        let local = TaskLocal::new("request-id");
        let default = TaskLocalValue::Int(0);
        assert_eq!(local.current(&default), TaskLocalValue::Int(0));
        let seen = local.with_value(TaskLocalValue::Int(21), || {
            local.current(&default)
        });
        assert_eq!(seen, TaskLocalValue::Int(21));
        // The binding is gone after the call.
        assert_eq!(local.current(&default), TaskLocalValue::Int(0));
    }

    #[test]
    fn nested_bindings_shadow_and_restore() {
        let local = TaskLocal::new("depth");
        let default = TaskLocalValue::Int(0);
        let outer = local.with_value(TaskLocalValue::Int(1), || {
            let inner = local.with_value(TaskLocalValue::Int(2), || {
                local.current(&default)
            });
            assert_eq!(inner, TaskLocalValue::Int(2));
            local.current(&default)
        });
        assert_eq!(outer, TaskLocalValue::Int(1));
        assert_eq!(local.current(&default), TaskLocalValue::Int(0));
    }

    #[test]
    fn different_names_do_not_interfere() {
        let a = TaskLocal::new("a");
        let b = TaskLocal::new("b");
        let seen = a.with_value(TaskLocalValue::Text("x".to_string()), || {
            b.with_value(TaskLocalValue::Bool(true), || {
                (
                    a.current(&TaskLocalValue::Text("".to_string())),
                    b.current(&TaskLocalValue::Bool(false)),
                )
            })
        });
        assert_eq!(seen.0, TaskLocalValue::Text("x".to_string()));
        assert_eq!(seen.1, TaskLocalValue::Bool(true));
    }

    #[test]
    fn panic_inside_a_binding_does_not_leak_it() {
        let local = TaskLocal::new("leaky");
        let default = TaskLocalValue::Int(0);
        let result = std::panic::catch_unwind(|| {
            local.with_value(TaskLocalValue::Int(7), || panic!("boom"));
        });
        assert!(result.is_err());
        assert_eq!(local.current(&default), TaskLocalValue::Int(0));
    }

    #[test]
    fn priority_ordering_matches_swift() {
        assert!(TaskPriority::High.is_higher_than(TaskPriority::UserInitiated));
        assert!(TaskPriority::UserInitiated.is_higher_than(TaskPriority::Default));
        assert!(TaskPriority::Default.is_higher_than(TaskPriority::Utility));
        assert!(TaskPriority::Utility.is_higher_than(TaskPriority::Background));
        assert!(!TaskPriority::Background.is_higher_than(TaskPriority::Background));
        assert_eq!(TaskPriority::Background.raw_value(), 0);
        assert_eq!(TaskPriority::High.raw_value(), 4);
        assert_eq!(TaskPriority::default(), TaskPriority::Default);
    }

    #[test]
    fn cancellation_token_is_cooperative() {
        let token = CancellationToken::new();
        assert!(!token.is_cancelled());
        assert!(token.check().is_ok());
        let shared = token.clone();
        shared.cancel();
        assert!(token.is_cancelled());
        assert!(matches!(token.check(), Err(SwiftError::Cancelled)));
    }
}
