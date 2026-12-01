//! Objective-C exceptions: `@throw`, `@try` / `@catch` /
//! `@finally`.
//!
//! Milestone 25. An exception is a name and a reason. `run_try`
//! runs a body that returns `Result<T, ObjCException>`: on success
//! the `finally` closure runs and the value returns; on a throw
//! the `catch` closure runs with the exception, then `finally`
//! runs, and the catch value returns. `finally` always runs.
//! Guest code throws through the bridge: the guest sends `raise`
//! to an NSException object and the dispatcher returns
//! `BridgeError::ObjCException`, which aborts the guest run and
//! surfaces to the host as an error the host catches by name and
//! reason.

/// An Objective-C exception: name and reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjCException {
    pub name: String,
    pub reason: String,
}

impl ObjCException {
    pub fn new(name: &str, reason: &str) -> Self {
        Self {
            name: name.to_string(),
            reason: reason.to_string(),
        }
    }
}

/// Throw an exception: construct one to return from a body.
pub fn throw(name: &str, reason: &str) -> ObjCException {
    ObjCException::new(name, reason)
}

/// `@try` / `@catch` / `@finally`. The body may throw by
/// returning `Err`. `finally` runs on both paths.
pub fn run_try<T, B, C, F>(body: B, catch: C, finally: F) -> T
where
    B: FnOnce() -> Result<T, ObjCException>,
    C: FnOnce(&ObjCException) -> T,
    F: FnOnce(),
{
    match body() {
        Ok(value) => {
            finally();
            value
        }
        Err(exception) => {
            let value = catch(&exception);
            finally();
            value
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catch_runs_by_name_and_finally_runs() {
        let mut finally_ran = false;
        let value = run_try(
            || -> Result<i64, ObjCException> {
                Err(throw("TestException", "guest raised"))
            },
            |e| {
                assert_eq!(e.name, "TestException");
                assert_eq!(e.reason, "guest raised");
                21
            },
            || finally_ran = true,
        );
        assert_eq!(value, 21);
        assert!(finally_ran);
    }

    #[test]
    fn finally_runs_on_success_too() {
        let mut finally_ran = false;
        let value = run_try(
            || -> Result<i64, ObjCException> { Ok(42) },
            |_| 0,
            || finally_ran = true,
        );
        assert_eq!(value, 42);
        assert!(finally_ran);
    }

    #[test]
    fn nested_try_inner_catch_handles_and_outer_finally_runs() {
        let mut outer_finally = false;
        let value = run_try(
            || -> Result<i64, ObjCException> {
                let inner = run_try(
                    || -> Result<i64, ObjCException> {
                        Err(throw("InnerException", "inner"))
                    },
                    |e| {
                        assert_eq!(e.name, "InnerException");
                        21
                    },
                    || {},
                );
                Ok(inner * 2)
            },
            |_| 0,
            || outer_finally = true,
        );
        assert_eq!(value, 42);
        assert!(outer_finally);
    }
}
