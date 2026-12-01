//! Guest exception dispatch.
//!
//! Milestone 51. `GuestException` already describes a fault;
//! this is the table that decides what happens with one. A
//! handler is a host closure per `ExceptionKind`; the first
//! handler that returns `Handled` wins, a handler that returns
//! `Terminate` ends the guest, and no handler means
//! `Unhandled`. Every raise is counted and logged, so the host
//! can see which faults a guest hit and in what order.

use super::{ExceptionKind, GuestException};
use std::collections::HashMap;
use std::sync::Arc;

/// What a handler did with an exception.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionDisposition {
    Handled,
    Unhandled,
    Terminate,
}

type Handler = Arc<dyn Fn(&GuestException) -> ExceptionDisposition + Send + Sync>;

/// Per-kind exception handlers with a raise log.
#[derive(Default)]
pub struct ExceptionDispatcher {
    handlers: HashMap<ExceptionKind, Vec<Handler>>,
    counts: HashMap<ExceptionKind, u64>,
    log: Vec<String>,
}

impl ExceptionDispatcher {
    pub fn new() -> Self {
        Self::default()
    }

    /// Install a handler for one kind. Handlers run in install
    /// order.
    pub fn install<F>(&mut self, kind: ExceptionKind, handler: F)
    where
        F: Fn(&GuestException) -> ExceptionDisposition + Send + Sync + 'static,
    {
        self.handlers.entry(kind).or_default().push(Arc::new(handler));
    }

    /// How many handlers are installed for a kind.
    pub fn handler_count(&self, kind: ExceptionKind) -> usize {
        self.handlers.get(&kind).map(|h| h.len()).unwrap_or(0)
    }

    /// How many times a kind has been raised.
    pub fn raise_count(&self, kind: ExceptionKind) -> u64 {
        self.counts.get(&kind).copied().unwrap_or(0)
    }

    /// Raise log, as "kind at pc: message" lines, in order.
    pub fn log(&self) -> &[String] {
        &self.log
    }

    /// Raise an exception through the handlers. The first
    /// `Handled` wins; `Terminate` short-circuits the rest;
    /// with no handler the result is `Unhandled`.
    pub fn raise(&mut self, exc: &GuestException) -> ExceptionDisposition {
        *self.counts.entry(exc.kind).or_insert(0) += 1;
        self.log.push(format!(
            "{} at 0x{:x}: {}",
            exc.kind, exc.pc, exc.message
        ));
        let handlers = self.handlers.get(&exc.kind).cloned().unwrap_or_default();
        for handler in &handlers {
            match handler(exc) {
                ExceptionDisposition::Handled => return ExceptionDisposition::Handled,
                ExceptionDisposition::Terminate => {
                    return ExceptionDisposition::Terminate;
                }
                ExceptionDisposition::Unhandled => continue,
            }
        }
        ExceptionDisposition::Unhandled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_handled_wins_and_counts_and_logs() {
        let mut disp = ExceptionDispatcher::new();
        disp.install(ExceptionKind::SegmentationFault, |_| {
            ExceptionDisposition::Unhandled
        });
        disp.install(ExceptionKind::SegmentationFault, |exc| {
            assert_eq!(exc.pc, 0x3000);
            ExceptionDisposition::Handled
        });
        disp.install(ExceptionKind::SegmentationFault, |_| {
            panic!("a handled exception must not reach later handlers")
        });
        let exc = GuestException::new(
            ExceptionKind::SegmentationFault,
            0x3000,
            11,
            "bad load",
        );
        assert_eq!(disp.raise(&exc), ExceptionDisposition::Handled);
        assert_eq!(
            disp.raise_count(ExceptionKind::SegmentationFault),
            1
        );
        assert_eq!(disp.log().len(), 1);
        assert!(disp.log()[0].contains("segmentation fault"));
        assert!(disp.log()[0].contains("0x3000"));
        assert_eq!(disp.handler_count(ExceptionKind::SegmentationFault), 3);
    }

    #[test]
    fn terminate_short_circuits_and_no_handler_is_unhandled() {
        let mut disp = ExceptionDispatcher::new();
        disp.install(ExceptionKind::Abort, |_| ExceptionDisposition::Terminate);
        disp.install(ExceptionKind::Abort, |_| {
            panic!("terminate must stop the handler chain")
        });
        let exc =
            GuestException::new(ExceptionKind::Abort, 0x1000, 6, "abort()");
        assert_eq!(disp.raise(&exc), ExceptionDisposition::Terminate);
        let unknown = GuestException::new(
            ExceptionKind::IllegalInstruction,
            0x2000,
            4,
            "bad opcode",
        );
        assert_eq!(disp.raise(&unknown), ExceptionDisposition::Unhandled);
        assert_eq!(disp.raise_count(ExceptionKind::IllegalInstruction), 1);
        assert_eq!(disp.raise_count(ExceptionKind::Abort), 1);
    }
}
