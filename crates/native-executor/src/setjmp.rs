//! `setjmp`/`longjmp` over guest state.
//!
//! Milestone 51. A jump buffer captures the callee-saved
//! registers (x19-x28), the frame pointer, the stack pointer,
//! and the return address, which is the link register at the
//! `setjmp` call. `longjmp` restores them and puts the value in
//! x0, or 1 when the value is 0, per the C standard. There is
//! no signal mask saved here: this is the plain `setjmp` shape,
//! not `sigsetjmp`.

use super::{ExecutorError, GuestState};

/// A captured guest continuation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JmpBuf {
    pub callee_saved: [u64; 10],
    pub fp: u64,
    pub sp: u64,
    /// The return address: the link register at capture time.
    pub pc: u64,
    pub tpidrro_el0: u64,
}

impl JmpBuf {
    /// A buffer is usable when it has a return address and a
    /// stack pointer.
    pub fn is_valid(&self) -> bool {
        self.pc != 0 && self.sp != 0
    }
}

/// Capture the current guest state into a jump buffer.
pub fn capture(state: &GuestState) -> JmpBuf {
    let mut callee_saved = [0u64; 10];
    for (i, slot) in callee_saved.iter_mut().enumerate() {
        *slot = state.x(19 + i);
    }
    JmpBuf {
        callee_saved,
        fp: state.frame_pointer(),
        sp: state.sp,
        pc: state.link_register(),
        tpidrro_el0: state.tpidrro_el0,
    }
}

/// Restore a captured state, with `value` in x0 (1 when the
/// value is 0). An invalid buffer is an error and the state is
/// left untouched.
pub fn restore(
    state: &mut GuestState,
    buf: &JmpBuf,
    value: u64,
) -> Result<(), ExecutorError> {
    if !buf.is_valid() {
        return Err(ExecutorError::InvalidState(
            "longjmp through an invalid jump buffer".to_string(),
        ));
    }
    for (i, saved) in buf.callee_saved.iter().enumerate() {
        state.set_x(19 + i, *saved);
    }
    state.set_x(29, buf.fp);
    state.set_x(30, buf.pc);
    state.sp = buf.sp;
    state.pc = buf.pc;
    state.tpidrro_el0 = buf.tpidrro_el0;
    state.set_x(0, if value == 0 { 1 } else { value });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_with_values() -> GuestState {
        let mut state = GuestState {
            regs: [0; 31],
            sp: 0x7000,
            pc: 0x1000,
            tpidrro_el0: 0x5000,
            vregs: [0; 8],
        };
        for i in 0..10 {
            state.set_x(19 + i, 100 + i as u64);
        }
        state.set_x(29, 0x6ff0);
        state.set_x(30, 0x2000);
        state
    }

    #[test]
    fn capture_restore_round_trip_with_value() {
        let state = state_with_values();
        let buf = capture(&state);
        assert!(buf.is_valid());
        assert_eq!(buf.pc, 0x2000);
        assert_eq!(buf.fp, 0x6ff0);
        assert_eq!(buf.sp, 0x7000);
        assert_eq!(buf.callee_saved[0], 100);
        assert_eq!(buf.callee_saved[9], 109);
        // Move on, then jump back.
        let mut moved = state;
        for i in 0..10 {
            moved.set_x(19 + i, 0);
        }
        moved.set_x(29, 0);
        moved.set_x(30, 0);
        moved.sp = 0x1000;
        moved.pc = 0x9000;
        restore(&mut moved, &buf, 42).unwrap();
        assert_eq!(moved.pc, 0x2000);
        assert_eq!(moved.sp, 0x7000);
        assert_eq!(moved.frame_pointer(), 0x6ff0);
        assert_eq!(moved.link_register(), 0x2000);
        assert_eq!(moved.x(0), 42);
        assert_eq!(moved.x(19), 100);
        assert_eq!(moved.x(28), 109);
        assert_eq!(moved.tpidrro_el0, 0x5000);
    }

    #[test]
    fn longjmp_zero_becomes_one_and_invalid_buffer_errors() {
        let state = state_with_values();
        let buf = capture(&state);
        let mut moved = state;
        restore(&mut moved, &buf, 0).unwrap();
        assert_eq!(moved.x(0), 1);
        let bad = JmpBuf {
            callee_saved: [0; 10],
            fp: 0,
            sp: 0,
            pc: 0,
            tpidrro_el0: 0,
        };
        assert!(!bad.is_valid());
        let mut untouched = state_with_values();
        assert!(restore(&mut untouched, &bad, 7).is_err());
        assert_eq!(untouched.pc, 0x1000);
    }
}
