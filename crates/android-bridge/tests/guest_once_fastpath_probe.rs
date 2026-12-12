//! Guest synchronization fast-path proof (round 38).
//!
//! The five synchronization bridge entries
//! (`___cxa_guard_acquire`, `_pthread_once`,
//! `_dispatch_once_f`, `std::__call_once`, `_swift_once`)
//! test their guest control word in a guest stub before
//! trapping to the host: the done state returns without a
//! host dispatch, every other state runs the host handler.
//!
//! Host asserts cover stub routing; execution asserts run
//! under qemu-aarch64 and count host dispatches with the
//! fast stubs against the same scenario run through the
//! normal host-trapping stubs. The counting handler here
//! mirrors the guest_libsystem handlers' guest-word
//! encodings, which a host test in guest_libsystem.rs pins
//! to the real handlers.
//!
//! Guest execution is single-threaded (the bridge is
//! thread-local; pthread_create returns EAGAIN), so the
//! concurrent-first-call interleaving exercised here is
//! re-entry from inside an initializer: a recursive
//! pthread_once on its own predicate while the outer call
//! is in flight. The initializer must still run exactly
//! once and every caller must observe the initialized
//! state.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use objc_runtime::bridge::BridgeError;
use objc_runtime::direct::{
    kind, once_fastpath, BridgeCore, CFnHandler, DirectBridge, DirectDispatcher, DirectGate,
    MsgCall,
};
use objc_runtime::bridge::MsgSendResult;

struct NoDispatch;

impl DirectDispatcher for NoDispatch {
    fn dispatch(
        &mut self,
        _core: &mut BridgeCore,
        _call: &MsgCall,
    ) -> Result<MsgSendResult, BridgeError> {
        Err(BridgeError::Dispatch("no msgsend in once probe".into()))
    }
}

/// Host handler mirroring the guest_libsystem
/// synchronization handlers, counting dispatches.
struct CountingOnceHandler {
    counts: Arc<Mutex<HashMap<u32, u64>>>,
    once_done: HashSet<u64>,
    once_running: HashSet<u64>,
}

impl CFnHandler for CountingOnceHandler {
    fn call_c_fn(
        &mut self,
        core: &mut BridgeCore,
        index: u32,
        gate: &mut DirectGate,
    ) -> Result<(), BridgeError> {
        *self.counts.lock().unwrap().entry(index).or_insert(0) += 1;
        let x = gate.x;
        gate.x[0] = 0;
        match index as u64 {
            once_fastpath::CXA_GUARD_ACQUIRE => {
                let byte = core
                    .read_bytes(x[0], 1)
                    .ok()
                    .and_then(|b| b.first().copied())
                    .unwrap_or(0);
                if byte == 0 {
                    let _ = core.write_bytes(x[0], &[1u8]);
                    gate.x[0] = 1;
                }
            }
            464 => {
                let _ = core.write_bytes(x[0], &[1u8]);
            }
            465 => {
                let _ = core.write_bytes(x[0], &[0u8]);
            }
            once_fastpath::PTHREAD_ONCE => {
                let should_run = if self.once_done.contains(&x[0])
                    || self.once_running.contains(&x[0])
                {
                    false
                } else {
                    self.once_running.insert(x[0]);
                    true
                };
                if should_run {
                    let result = core.call_guest_fn(x[1], &[], &[]);
                    self.once_running.remove(&x[0]);
                    self.once_done.insert(x[0]);
                    core.write_u64(x[0], 1);
                    result?;
                }
            }
            once_fastpath::DISPATCH_ONCE_F => {
                if core.read_u64(x[0]).unwrap_or(0) != u64::MAX {
                    core.call_guest_fn(x[2], &[x[1]], &[])?;
                    core.write_u64(x[0], u64::MAX);
                }
            }
            once_fastpath::CXX_CALL_ONCE => {
                if core.read_u64(x[0]).unwrap_or(0) == 0 {
                    core.call_guest_fn(x[2], &[x[1]], &[])?;
                    core.write_u64(x[0], 1);
                }
            }
            once_fastpath::SWIFT_ONCE => {
                if core.read_u64(x[0]).unwrap_or(0) == 0 {
                    core.call_guest_fn(x[1], &[], &[])?;
                    core.write_u64(x[0], u64::MAX);
                }
            }
            other => {
                return Err(BridgeError::Dispatch(format!(
                    "unexpected C fn {other} in once probe"
                )));
            }
        }
        Ok(())
    }
}

#[test]
fn once_fastpath_routing() {
    let core = BridgeCore::new().unwrap();
    for index in [
        once_fastpath::CXA_GUARD_ACQUIRE,
        once_fastpath::PTHREAD_ONCE,
        once_fastpath::DISPATCH_ONCE_F,
        once_fastpath::CXX_CALL_ONCE,
        once_fastpath::SWIFT_ONCE,
    ] {
        assert_ne!(
            core.stub_addr(kind::C_FN, index),
            core.once_slow_stub_addr(index),
            "index {index} resolves to its fast stub"
        );
    }
    for index in [464u64, 465] {
        assert_eq!(
            core.stub_addr(kind::C_FN, index),
            core.once_slow_stub_addr(index),
            "guard release/abort stay host-side"
        );
    }
}

#[cfg(target_arch = "aarch64")]
mod exec {
    use super::*;
    use guest_memory::RealMapping;
    use native_executor::{enter_guest, GuestState};

    fn enc_movz(rd: u32, imm16: u32, shift: u32) -> u32 {
        0xd280_0000 | (shift << 21) | (imm16 << 5) | rd
    }
    fn enc_movk(rd: u32, imm16: u32, shift: u32) -> u32 {
        0xf280_0000 | (shift << 21) | (imm16 << 5) | rd
    }
    fn load64(words: &mut Vec<u32>, rd: u32, value: u64) {
        words.push(enc_movz(rd, (value & 0xffff) as u32, 0));
        words.push(enc_movk(rd, ((value >> 16) & 0xffff) as u32, 1));
        words.push(enc_movk(rd, ((value >> 32) & 0xffff) as u32, 2));
        words.push(enc_movk(rd, ((value >> 48) & 0xffff) as u32, 3));
    }
    fn enc_add_imm(rd: u32, rn: u32, imm: u32) -> u32 {
        0x9100_0000 | (imm << 10) | (rn << 5) | rd
    }
    fn enc_blr(rn: u32) -> u32 {
        0xd63f_0000 | (rn << 5)
    }
    fn enc_ret() -> u32 {
        0xd65f_03c0
    }
    fn enc_ldr_u64(rt: u32, rn: u32, byte_off: u32) -> u32 {
        0xf940_0000 | ((byte_off / 8) << 10) | (rn << 5) | rt
    }
    fn enc_str_u64(rt: u32, rn: u32, byte_off: u32) -> u32 {
        0xf900_0000 | ((byte_off / 8) << 10) | (rn << 5) | rt
    }
    fn enc_cmp_imm(rn: u32, imm: u32) -> u32 {
        0xf100_0000 | (imm << 10) | (rn << 5) | 31
    }
    fn enc_b_cond(cond: u32, byte_off: i32) -> u32 {
        0x5400_0000 | (((byte_off / 4) as u32 & 0x7_ffff) << 5) | cond
    }
    const STP_FP_LR: u32 = 0xa9bf_7bfd;
    const LDP_FP_LR: u32 = 0xa8c1_7bfd;

    fn check_eq(words: &mut Vec<u32>, fail_code: u32) {
        words.push(enc_b_cond(0, 16)); // b.eq next
        words.push(LDP_FP_LR);
        words.push(enc_movz(0, fail_code, 0));
        words.push(enc_ret());
    }

    fn mapping(words: &[u32]) -> RealMapping {
        let mut bytes = Vec::new();
        for word in words {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        RealMapping::new_with_prot(
            &bytes,
            guest_memory::PROT_READ | guest_memory::PROT_EXEC,
        )
        .unwrap()
    }

    /// Run the scenario; `fast` selects the fast stubs.
    /// Returns (dispatch counts, initializer runs).
    pub fn run_scenario(fast: bool) -> (HashMap<u32, u64>, u64) {
        let counts = Arc::new(Mutex::new(HashMap::new()));
        let mut bridge = DirectBridge::new(
            Box::new(NoDispatch),
            Box::new(CountingOnceHandler {
                counts: counts.clone(),
                once_done: HashSet::new(),
                once_running: HashSet::new(),
            }),
        )
        .unwrap();
        let stub = |core: &BridgeCore, index: u64| {
            if fast {
                core.stub_addr(kind::C_FN, index)
            } else {
                core.once_slow_stub_addr(index)
            }
        };
        let guard_acquire = stub(&bridge.core, once_fastpath::CXA_GUARD_ACQUIRE);
        let guard_release = bridge.core.stub_addr(kind::C_FN, 464);
        let guard_abort = bridge.core.stub_addr(kind::C_FN, 465);
        let pthread_once = stub(&bridge.core, once_fastpath::PTHREAD_ONCE);
        let dispatch_once = stub(&bridge.core, once_fastpath::DISPATCH_ONCE_F);
        let cxx_once = stub(&bridge.core, once_fastpath::CXX_CALL_ONCE);
        let swift_once = stub(&bridge.core, once_fastpath::SWIFT_ONCE);

        let counter = bridge.core.data_alloc(8, 8);
        let guard = bridge.core.data_alloc(8, 8);
        let pred = bridge.core.data_alloc(16, 8);
        let pred2 = bridge.core.data_alloc(16, 8);
        let dispatch_pred = bridge.core.data_alloc(8, 8);
        let cxx_flag = bridge.core.data_alloc(8, 8);
        let swift_token = bridge.core.data_alloc(8, 8);

        let mut init_words: Vec<u32> = Vec::new();
        load64(&mut init_words, 9, counter);
        init_words.push(enc_ldr_u64(10, 9, 0));
        init_words.push(enc_add_imm(10, 10, 1));
        init_words.push(enc_str_u64(10, 9, 0));
        init_words.push(enc_ret());
        let init_prog = mapping(&init_words);
        let plain_init = init_prog.as_ptr() as u64;

        let mut rec_words: Vec<u32> = Vec::new();
        rec_words.push(STP_FP_LR);
        load64(&mut rec_words, 0, pred2);
        load64(&mut rec_words, 1, plain_init);
        load64(&mut rec_words, 9, pthread_once);
        rec_words.push(enc_blr(9));
        load64(&mut rec_words, 9, counter);
        rec_words.push(enc_ldr_u64(10, 9, 0));
        rec_words.push(enc_add_imm(10, 10, 1));
        rec_words.push(enc_str_u64(10, 9, 0));
        rec_words.push(LDP_FP_LR);
        rec_words.push(enc_ret());
        let rec_prog = mapping(&rec_words);
        let recursive_init = rec_prog.as_ptr() as u64;

        let mut w: Vec<u32> = Vec::new();
        w.push(STP_FP_LR);
        load64(&mut w, 19, guard_acquire);
        load64(&mut w, 20, guard_release);
        load64(&mut w, 21, guard_abort);
        load64(&mut w, 22, pthread_once);
        load64(&mut w, 23, dispatch_once);
        load64(&mut w, 24, cxx_once);
        load64(&mut w, 25, swift_once);
        load64(&mut w, 26, plain_init);
        load64(&mut w, 27, recursive_init);
        load64(&mut w, 28, counter);
        let fail = std::cell::Cell::new(0u32);
        let check_x0 = |w: &mut Vec<u32>, want: u32| {
            fail.set(fail.get() + 1);
            w.push(enc_cmp_imm(0, want));
            check_eq(w, fail.get());
        };
        let check_counter = |w: &mut Vec<u32>, want: u32| {
            fail.set(fail.get() + 1);
            w.push(enc_ldr_u64(9, 28, 0));
            w.push(enc_cmp_imm(9, want));
            check_eq(w, fail.get());
        };
        // Guard cycle: 10 acquires on the guard (2 host by
        // state) + 1 null acquire (host).
        load64(&mut w, 0, guard);
        w.push(enc_blr(19));
        check_x0(&mut w, 1);
        load64(&mut w, 0, guard);
        w.push(enc_blr(19));
        check_x0(&mut w, 0);
        load64(&mut w, 0, guard);
        w.push(enc_blr(20));
        load64(&mut w, 0, guard);
        w.push(enc_blr(19));
        check_x0(&mut w, 0);
        load64(&mut w, 0, guard);
        w.push(enc_blr(21));
        load64(&mut w, 0, guard);
        w.push(enc_blr(19));
        check_x0(&mut w, 1);
        load64(&mut w, 0, guard);
        w.push(enc_blr(20));
        for _ in 0..5 {
            load64(&mut w, 0, guard);
            w.push(enc_blr(19));
            check_x0(&mut w, 0);
        }
        w.push(enc_movz(0, 0, 0));
        w.push(enc_blr(19));
        check_x0(&mut w, 1);
        // pthread_once x3, then the recursive first call.
        for _ in 0..3 {
            load64(&mut w, 0, pred);
            w.push(enc_add_imm(1, 26, 0));
            w.push(enc_blr(22));
            check_x0(&mut w, 0);
        }
        check_counter(&mut w, 1);
        load64(&mut w, 0, pred2);
        w.push(enc_add_imm(1, 27, 0));
        w.push(enc_blr(22));
        check_x0(&mut w, 0);
        check_counter(&mut w, 2);
        load64(&mut w, 0, pred2);
        w.push(enc_add_imm(1, 26, 0));
        w.push(enc_blr(22));
        check_counter(&mut w, 2);
        for _ in 0..3 {
            load64(&mut w, 0, dispatch_pred);
            w.push(enc_movz(1, 0, 0));
            w.push(enc_add_imm(2, 26, 0));
            w.push(enc_blr(23));
        }
        check_counter(&mut w, 3);
        for _ in 0..3 {
            load64(&mut w, 0, cxx_flag);
            w.push(enc_movz(1, 0, 0));
            w.push(enc_add_imm(2, 26, 0));
            w.push(enc_blr(24));
        }
        check_counter(&mut w, 4);
        for _ in 0..3 {
            load64(&mut w, 0, swift_token);
            w.push(enc_add_imm(1, 26, 0));
            w.push(enc_blr(25));
        }
        check_counter(&mut w, 5);
        w.push(LDP_FP_LR);
        w.push(enc_movz(0, 0, 0));
        w.push(enc_ret());

        let prog = mapping(&w);
        let stack = RealMapping::new_stack(1 << 20).unwrap();
        let mut state = GuestState {
            pc: prog.as_ptr() as u64,
            sp: stack.as_ptr() as u64 + (1 << 20),
            ..Default::default()
        };
        let _guard = bridge.activate();
        let ret = enter_guest(&mut state).unwrap();
        assert_eq!(
            ret, 0,
            "fast={fast} guest fail code {ret}; fatal: {:?}",
            bridge.core.fatal
        );
        assert!(bridge.core.fatal.is_none(), "{:?}", bridge.core.fatal);
        let runs = bridge.core.read_u64(counter).unwrap();
        let snapshot = counts.lock().unwrap().clone();
        (snapshot, runs)
    }
}

#[test]
#[cfg(target_arch = "aarch64")]
fn once_fastpath_dispatch_counts() {
    let (before, before_runs) = exec::run_scenario(false);
    let (after, after_runs) = exec::run_scenario(true);
    let count = |m: &HashMap<u32, u64>, index: u64| {
        m.get(&(index as u32)).copied().unwrap_or(0)
    };
    eprintln!(
        "RESULT once-fastpath before guard={} pthread={} dispatch={} cxx={} swift={} runs={}",
        count(&before, once_fastpath::CXA_GUARD_ACQUIRE),
        count(&before, once_fastpath::PTHREAD_ONCE),
        count(&before, once_fastpath::DISPATCH_ONCE_F),
        count(&before, once_fastpath::CXX_CALL_ONCE),
        count(&before, once_fastpath::SWIFT_ONCE),
        before_runs
    );
    eprintln!(
        "RESULT once-fastpath after guard={} pthread={} dispatch={} cxx={} swift={} runs={}",
        count(&after, once_fastpath::CXA_GUARD_ACQUIRE),
        count(&after, once_fastpath::PTHREAD_ONCE),
        count(&after, once_fastpath::DISPATCH_ONCE_F),
        count(&after, once_fastpath::CXX_CALL_ONCE),
        count(&after, once_fastpath::SWIFT_ONCE),
        after_runs
    );
    assert_eq!(before_runs, 5, "each initializer runs exactly once (slow)");
    assert_eq!(after_runs, 5, "each initializer runs exactly once (fast)");
    assert_eq!(count(&before, once_fastpath::CXA_GUARD_ACQUIRE), 11);
    assert_eq!(count(&before, once_fastpath::PTHREAD_ONCE), 6);
    assert_eq!(count(&before, once_fastpath::DISPATCH_ONCE_F), 3);
    assert_eq!(count(&before, once_fastpath::CXX_CALL_ONCE), 3);
    assert_eq!(count(&before, once_fastpath::SWIFT_ONCE), 3);
    // After the first init, repeated done-state calls add
    // zero host dispatches; only first-init, post-abort,
    // null, and the recursive inner call reach the host.
    assert_eq!(count(&after, once_fastpath::CXA_GUARD_ACQUIRE), 3);
    assert_eq!(count(&after, 464), 2, "release stays host-side");
    assert_eq!(count(&after, 465), 1, "abort stays host-side");
    assert_eq!(count(&after, once_fastpath::PTHREAD_ONCE), 3);
    assert_eq!(count(&after, once_fastpath::DISPATCH_ONCE_F), 1);
    assert_eq!(count(&after, once_fastpath::CXX_CALL_ONCE), 1);
    assert_eq!(count(&after, once_fastpath::SWIFT_ONCE), 1);
}
