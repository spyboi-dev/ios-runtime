//! Swift structured concurrency round 2: task groups and
//! async let.
//!
//! Milestone 37. A `TaskGroup` runs child tasks in parallel on
//! host threads and collects their results in the order they
//! were added, the way `withTaskGroup` does: the group owns its
//! children, and `wait_all` joins every one before returning, so
//! a result cannot escape the group. `AsyncLet` is one concurrent
//! binding: it starts the work at creation and the value is read
//! by awaiting it, the way `async let` binds a value the code
//! uses later. Both build on `TaskRuntime`'s threads; neither is
//! a Swift executor, and neither runs guest code.

use super::wrappers::CapturedValue;
use super::{SwiftError, TaskHandle, TaskRuntime};
use std::thread::JoinHandle;

/// A group of parallel child tasks. Children are added with
/// `add` and run at once; `wait_all` joins them in add order
/// and returns their values in the same order.
#[derive(Default)]
pub struct TaskGroup {
    runtime: TaskRuntime,
    children: Vec<u64>,
}

impl TaskGroup {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a child task. It starts running immediately.
    pub fn add<F>(&mut self, body: F)
    where
        F: FnOnce(&TaskHandle) -> Result<u64, SwiftError> + Send + 'static,
    {
        let id = self.runtime.spawn(body);
        self.children.push(id);
    }

    /// Add a child task after checking every captured value is
    /// Sendable, like `TaskRuntime::spawn_checked`.
    pub fn add_checked<F>(
        &mut self,
        captures: &[CapturedValue],
        body: F,
    ) -> Result<(), SwiftError>
    where
        F: FnOnce(&TaskHandle) -> Result<u64, SwiftError> + Send + 'static,
    {
        let id = self.runtime.spawn_checked(captures, body)?;
        self.children.push(id);
        Ok(())
    }

    /// How many children this group holds.
    pub fn child_count(&self) -> usize {
        self.children.len()
    }

    /// Cancel every child that has not finished yet.
    pub fn cancel_all(&mut self) {
        for id in &self.children {
            let _ = self.runtime.cancel(*id);
        }
    }

    /// Join every child, in add order, and return their values
    /// in the same order. Every child is joined even when an
    /// earlier one failed; the first error is returned.
    pub fn wait_all(&mut self) -> Result<Vec<u64>, SwiftError> {
        let ids = std::mem::take(&mut self.children);
        let mut values = Vec::with_capacity(ids.len());
        let mut first_error = None;
        for id in ids {
            match self.runtime.wait(id) {
                Ok(value) => values.push(value),
                Err(e) => {
                    if first_error.is_none() {
                        first_error = Some(e);
                    }
                }
            }
        }
        match first_error {
            Some(e) => Err(e),
            None => Ok(values),
        }
    }
}

/// One concurrent binding: the work starts at creation, the
/// value is read by awaiting it. The binding owns its thread,
/// and awaiting it joins the thread.
pub struct AsyncLet<T: Send + 'static> {
    handle: Option<JoinHandle<T>>,
}

impl<T: Send + 'static> AsyncLet<T> {
    /// Start the work now, on a new host thread.
    pub fn spawn<F>(body: F) -> Self
    where
        F: FnOnce() -> T + Send + 'static,
    {
        Self {
            handle: Some(std::thread::spawn(body)),
        }
    }

    /// True once the work has finished, whether or not it has
    /// been awaited.
    pub fn is_finished(&self) -> bool {
        self.handle
            .as_ref()
            .map(|h| h.is_finished())
            .unwrap_or(true)
    }

    /// Join the thread and return its value.
    pub fn await_value(mut self) -> T {
        self.handle
            .take()
            .expect("async let has no thread left to join")
            .join()
            .expect("async let thread panicked")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn task_group_collects_results_in_add_order() {
        let mut group = TaskGroup::new();
        for i in 0..5u64 {
            group.add(move |_| Ok(i * 10));
        }
        assert_eq!(group.child_count(), 5);
        assert_eq!(group.wait_all().unwrap(), vec![0, 10, 20, 30, 40]);
        assert_eq!(group.child_count(), 0);
    }

    #[test]
    fn task_group_runs_children_in_parallel() {
        // Each child waits on a channel the test only opens after
        // all five are spawned, so a serial group would deadlock
        // and this test would time out instead of passing.
        let (tx, rx) = channel::<()>();
        let rx = std::sync::Arc::new(std::sync::Mutex::new(rx));
        let mut group = TaskGroup::new();
        for _ in 0..5 {
            let rx = std::sync::Arc::clone(&rx);
            group.add(move |_| {
                rx.lock().unwrap().recv().unwrap();
                Ok(1)
            });
        }
        for _ in 0..5 {
            tx.send(()).unwrap();
        }
        assert_eq!(group.wait_all().unwrap(), vec![1, 1, 1, 1, 1]);
    }

    #[test]
    fn task_group_returns_the_first_error_but_joins_all() {
        let mut group = TaskGroup::new();
        group.add(|_| Ok(21));
        group.add(|_| {
            Err(SwiftError::InvalidArgument {
                call: "child",
                value: 7,
            })
        });
        group.add(|_| Ok(21));
        let result = group.wait_all();
        assert!(matches!(
            result,
            Err(SwiftError::InvalidArgument { value: 7, .. })
        ));
    }

    #[test]
    fn task_group_checked_rejects_non_sendable_captures() {
        let mut group = TaskGroup::new();
        let bad = CapturedValue::non_sendable("x", "NonSendable");
        assert!(matches!(
            group.add_checked(&[bad], |_| Ok(1)),
            Err(SwiftError::NotSendable { .. })
        ));
        assert_eq!(group.child_count(), 0);
    }

    #[test]
    fn task_group_cancel_marks_children_cancelled() {
        let (tx, rx) = channel::<()>();
        let mut group = TaskGroup::new();
        group.add(move |handle| {
            // Wait until the test cancels the group, then report
            // the cancellation instead of a value.
            let _ = rx.recv();
            if handle.is_cancelled() {
                Err(SwiftError::TaskCancelled { id: handle.id() })
            } else {
                Ok(0)
            }
        });
        group.cancel_all();
        tx.send(()).unwrap();
        assert!(matches!(
            group.wait_all(),
            Err(SwiftError::TaskCancelled { .. })
        ));
    }

    #[test]
    fn async_let_starts_now_and_awaits_later() {
        let a = AsyncLet::spawn(|| 21u64);
        let b = AsyncLet::spawn(|| 21u64);
        assert_eq!(a.await_value() + b.await_value(), 42);
    }

    #[test]
    fn async_let_is_finished_tracks_the_work() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let a = AsyncLet::spawn(move || {
            rx.recv().unwrap();
            1u64
        });
        assert!(!a.is_finished());
        tx.send(()).unwrap();
        assert_eq!(a.await_value(), 1);
    }
}
