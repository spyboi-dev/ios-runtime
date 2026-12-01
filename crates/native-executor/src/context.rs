//! Guest context snapshots and nested-call frames.
//!
//! A `GuestContext` is a full copy of a `GuestState`: all 31
//! general registers, the 8 vector registers, SP, PC, and
//! `tpidrro_el0`. Capturing one before a nested guest call and
//! restoring it after is how the bridge (Milestone 18) and the
//! nested-call path (Milestone 19) save the caller's state
//! without touching the trampoline. A `CallStack` bounds the
//! nesting depth, so a runaway re-entrant call fails instead of
//! growing without limit.

use super::{ExecutorError, GuestState};

/// Maximum nested guest calls on one `CallStack`.
pub const MAX_CALL_DEPTH: usize = 128;

/// A complete, restorable copy of guest execution state.
#[derive(Debug, Clone, PartialEq)]
pub struct GuestContext {
    pub regs: [u64; 31],
    pub vregs: [u128; 8],
    pub sp: u64,
    pub pc: u64,
    pub tpidrro_el0: u64,
}

impl GuestContext {
    pub fn capture(state: &GuestState) -> Self {
        Self {
            regs: state.regs,
            vregs: state.vregs,
            sp: state.sp,
            pc: state.pc,
            tpidrro_el0: state.tpidrro_el0,
        }
    }

    /// Write the snapshot back into `state`.
    pub fn restore(&self, state: &mut GuestState) {
        state.regs = self.regs;
        state.vregs = self.vregs;
        state.sp = self.sp;
        state.pc = self.pc;
        state.tpidrro_el0 = self.tpidrro_el0;
    }

    /// The return address the caller resumes at: the link
    /// register, x30.
    pub fn return_address(&self) -> u64 {
        self.regs[30]
    }
}

/// One saved frame on a nested-call stack.
#[derive(Debug, Clone, PartialEq)]
pub struct CallFrame {
    pub context: GuestContext,
    /// Name of the call that saved this frame, for diagnostics.
    pub name: String,
}

impl CallFrame {
    pub fn new(context: GuestContext, name: &str) -> Self {
        Self {
            context,
            name: name.to_string(),
        }
    }
}

/// A bounded stack of saved guest contexts for nested calls.
#[derive(Debug, Default)]
pub struct CallStack {
    frames: Vec<CallFrame>,
}

impl CallStack {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn depth(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Save the caller's context before a nested call. Fails
    /// past `MAX_CALL_DEPTH` instead of growing without limit.
    pub fn push(&mut self, frame: CallFrame) -> Result<(), ExecutorError> {
        if self.frames.len() >= MAX_CALL_DEPTH {
            return Err(ExecutorError::InvalidState(
                "nested guest call depth exceeded".to_string(),
            ));
        }
        self.frames.push(frame);
        Ok(())
    }

    /// Restore the most recent caller context.
    pub fn pop(&mut self) -> Option<CallFrame> {
        self.frames.pop()
    }

    pub fn top(&self) -> Option<&CallFrame> {
        self.frames.last()
    }

    /// The saved frames, outermost first.
    pub fn frames(&self) -> &[CallFrame] {
        &self.frames
    }

    /// The saved return addresses, innermost last.
    pub fn return_addresses(&self) -> Vec<u64> {
        self.frames
            .iter()
            .map(|f| f.context.return_address())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_with(pc: u64, lr: u64) -> GuestState {
        let mut state = GuestState {
            regs: [0; 31],
            sp: 0x7fff_ffff_0000,
            pc,
            tpidrro_el0: 0x1000,
            vregs: [0; 8],
        };
        state.set_x(0, 21);
        state.set_x(30, lr);
        state.set_v(0, 0xdead_beef);
        state
    }

    #[test]
    fn capture_and_restore_round_trips() {
        let mut state = state_with(0x1000, 0x2000);
        let ctx = GuestContext::capture(&state);
        assert_eq!(ctx.return_address(), 0x2000);
        state.set_x(0, 99);
        state.sp = 0x1234;
        state.pc = 0x9999;
        state.set_v(0, 0);
        ctx.restore(&mut state);
        assert_eq!(state.x(0), 21);
        assert_eq!(state.sp, 0x7fff_ffff_0000);
        assert_eq!(state.pc, 0x1000);
        assert_eq!(state.v(0), 0xdead_beef);
        assert_eq!(state.tpidrro_el0, 0x1000);
    }

    #[test]
    fn call_stack_push_pop_and_depth_limit() {
        let mut stack = CallStack::new();
        assert!(stack.is_empty());
        let ctx = GuestContext::capture(&state_with(0x1000, 0x2000));
        stack.push(CallFrame::new(ctx.clone(), "objc_msgSend")).unwrap();
        stack.push(CallFrame::new(ctx.clone(), "nested")).unwrap();
        assert_eq!(stack.depth(), 2);
        assert_eq!(stack.top().unwrap().name, "nested");
        assert_eq!(stack.return_addresses(), vec![0x2000, 0x2000]);
        let frame = stack.pop().unwrap();
        assert_eq!(frame.name, "nested");
        assert_eq!(stack.depth(), 1);
        stack.pop();
        assert!(stack.is_empty());
        assert!(stack.pop().is_none());
    }

    #[test]
    fn call_stack_refuses_past_max_depth() {
        let mut stack = CallStack::new();
        let ctx = GuestContext::capture(&state_with(0x1000, 0x2000));
        for _ in 0..MAX_CALL_DEPTH {
            stack.push(CallFrame::new(ctx.clone(), "deep")).unwrap();
        }
        assert_eq!(stack.depth(), MAX_CALL_DEPTH);
        assert!(stack.push(CallFrame::new(ctx, "one too many")).is_err());
    }
}
