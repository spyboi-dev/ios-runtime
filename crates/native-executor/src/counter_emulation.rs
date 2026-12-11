//! Guest `CNTPCT_EL0` / `CNTFRQ_EL0` reads, emulated on `SIGILL`.
//!
//! `CNTPCT_EL0` is readable at EL0 only where the host kernel sets
//! `CNTKCTL_EL1.PCTEN`. Android leaves the physical counter off, so
//! guest code executing `mrs x0, CNTPCT_EL0` takes `SIGILL` and
//! dies; real apps do this at startup (a game engine's first
//! timestamp read). The physical and virtual counters tick at the
//! same rate, so the physical counter can answer with the host
//! virtual counter (`CNTVCT_EL0`) and `CNTFRQ_EL0` with the host
//! rate, and guest timing math stays exact.
//!
//! The handler decodes the faulting instruction at the saved PC.
//! Only the two counter `mrs` forms are emulated: the value lands
//! in the destination register, the PC advances by one
//! instruction, and execution resumes. Every other `SIGILL`
//! chains to the disposition that was in place before this
//! handler was installed, so a real illegal instruction still
//! faults exactly as it would without us. The check is
//! unconditional: it is not gated on any other host feature flag,
//! because a host with JSCVT, PAuth and RCpc still traps these
//! two reads.
//!
//! The handler is async-signal-safe: it reads one instruction
//! word, two system registers, and lock-free atomics. It never
//! allocates, locks, or calls into the runtime.

/// Which guest counter register an `mrs` reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CounterReg {
    /// `CNTPCT_EL0` (S3_3_C14_C0_1): answered with `CNTVCT_EL0`.
    PhysicalCount,
    /// `CNTFRQ_EL0` (S3_3_C14_C0_0): answered with the host rate.
    Frequency,
}

// MRS Xt, <systemreg> is 0xD5300000 with the 15-bit system
// register field at bits 19:5 and Rt at bits 4:0. The counter
// registers are S3_3_C14_C0_<op2>: bit 19 set (op0 = 3), op1 = 3,
// CRn = 14, CRm = 0, so the masked base is 0xD53BE000 and op2
// selects the register: 0 = CNTFRQ_EL0, 1 = CNTPCT_EL0,
// 2 = CNTVCT_EL0. CNTVCT_EL0 is host-readable at EL0 and is
// deliberately not matched: guest code reading it never traps.
const MRS_COUNTER_MASK: u32 = 0xFFFF_FFE0;
const MRS_CNTFRQ_EL0: u32 = 0xD53B_E000;
const MRS_CNTPCT_EL0: u32 = 0xD53B_E020;

/// Decode `mrs Xt, CNTPCT_EL0` / `mrs Xt, CNTFRQ_EL0`. Returns
/// the register read and the destination register number (31 is
/// the zero register: the read is discarded). Anything else,
/// including `mrs Xt, CNTVCT_EL0` and `msr` forms, is `None`.
pub fn decode_counter_mrs(insn: u32) -> Option<(CounterReg, u8)> {
    let rt = (insn & 0x1F) as u8;
    match insn & MRS_COUNTER_MASK {
        MRS_CNTPCT_EL0 => Some((CounterReg::PhysicalCount, rt)),
        MRS_CNTFRQ_EL0 => Some((CounterReg::Frequency, rt)),
        _ => None,
    }
}

/// Apply one counter-read emulation to a saved register file:
/// write the counter value into the destination register (unless
/// it is the zero register) and advance `pc` past the `mrs`.
/// Returns false, changing nothing, when `insn` is not a counter
/// read. `virtual_count` and `frequency` are the host
/// `CNTVCT_EL0` and `CNTFRQ_EL0` values.
pub fn emulate_counter_mrs(
    regs: &mut [u64; 31],
    pc: &mut u64,
    insn: u32,
    virtual_count: u64,
    frequency: u64,
) -> bool {
    let Some((reg, rt)) = decode_counter_mrs(insn) else {
        return false;
    };
    if rt < 31 {
        regs[rt as usize] = match reg {
            CounterReg::PhysicalCount => virtual_count,
            CounterReg::Frequency => frequency,
        };
    }
    *pc = pc.wrapping_add(4);
    true
}

/// The host virtual counter, `CNTVCT_EL0`. Always readable at
/// EL0. Zero on non-AArch64 hosts, where no guest code runs.
pub fn host_virtual_counter() -> u64 {
    #[cfg(target_arch = "aarch64")]
    {
        let value: u64;
        // SAFETY: CNTVCT_EL0 is readable at EL0 on every AArch64
        // host; the read has no side effects.
        unsafe {
            core::arch::asm!(
                "mrs {}, cntvct_el0",
                out(reg) value,
                options(nomem, nostack)
            );
        }
        value
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        0
    }
}

/// The host counter frequency, `CNTFRQ_EL0`, in Hz. Zero on
/// non-AArch64 hosts, where no guest code runs.
pub fn host_counter_frequency() -> u64 {
    #[cfg(target_arch = "aarch64")]
    {
        let value: u64;
        // SAFETY: CNTFRQ_EL0 is readable at EL0 on every AArch64
        // host; the read has no side effects.
        unsafe {
            core::arch::asm!(
                "mrs {}, cntfrq_el0",
                out(reg) value,
                options(nomem, nostack)
            );
        }
        value
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        0
    }
}

/// How many guest counter reads the handler has emulated in this
/// process. Telemetry for probes and diagnostics; zero where no
/// handler is installed.
pub fn emulation_count() -> u64 {
    #[cfg(all(unix, target_arch = "aarch64"))]
    {
        imp::EMULATED.load(core::sync::atomic::Ordering::Relaxed)
    }
    #[cfg(not(all(unix, target_arch = "aarch64")))]
    {
        0
    }
}

/// Install the `SIGILL` counter-emulation handler. Idempotent:
/// the first call installs and captures the previous disposition
/// for chaining; later calls are no-ops. Returns whether a
/// handler is in place (false on hosts where guest code cannot
/// run natively). Called by `enter_guest` before the trampoline,
/// so every guest entry is covered.
pub fn install_counter_emulation() -> bool {
    #[cfg(all(unix, target_arch = "aarch64"))]
    {
        imp::install_once()
    }
    #[cfg(not(all(unix, target_arch = "aarch64")))]
    {
        false
    }
}

#[cfg(all(unix, target_arch = "aarch64"))]
mod imp {
    use super::emulate_counter_mrs;
    use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicUsize, Ordering};

    pub static EMULATED: AtomicU64 = AtomicU64::new(0);

    // The disposition captured at install time, for chaining
    // non-counter SIGILLs. Lock-free so the handler can read it.
    static PREV_CAPTURED: AtomicBool = AtomicBool::new(false);
    static PREV_HANDLER: AtomicUsize = AtomicUsize::new(0);
    static PREV_FLAGS: AtomicI32 = AtomicI32::new(0);

    static INSTALL: std::sync::Once = std::sync::Once::new();
    static INSTALLED: AtomicBool = AtomicBool::new(false);

    pub fn install_once() -> bool {
        INSTALL.call_once(|| {
            INSTALLED.store(install_inner(), Ordering::SeqCst);
        });
        INSTALLED.load(Ordering::SeqCst)
    }

    /// Install the handler over whatever disposition is current
    /// and capture that disposition as the chain target. The
    /// production path runs this once; tests re-run it to chain
    /// over a disposition they installed themselves.
    pub fn install_inner() -> bool {
        // SAFETY: zeroed sigaction with an empty mask and
        // SA_SIGINFO is the documented install shape; the
        // previous disposition is written to `prev` by the
        // kernel and read back here, never in the handler.
        unsafe {
            let mut action: libc::sigaction = core::mem::zeroed();
            action.sa_sigaction = handler as *const () as usize;
            action.sa_flags = libc::SA_SIGINFO;
            libc::sigemptyset(&mut action.sa_mask);
            let mut prev: libc::sigaction = core::mem::zeroed();
            if libc::sigaction(libc::SIGILL, &action, &mut prev) != 0 {
                return false;
            }
            PREV_HANDLER.store(prev.sa_sigaction, Ordering::SeqCst);
            PREV_FLAGS.store(prev.sa_flags, Ordering::SeqCst);
            PREV_CAPTURED.store(true, Ordering::SeqCst);
            true
        }
    }

    /// Restore the default SIGILL disposition and return. The
    /// faulting instruction re-executes, faults again, and the
    /// default disposition kills the process with the original
    /// fault, exactly as if this handler had never been
    /// installed. Used for chain targets that are SIG_DFL or
    /// SIG_IGN: ignoring a synchronous SIGILL would re-fault
    /// forever, so SIG_IGN chains as default here.
    fn restore_default_and_return() {
        // SAFETY: sigaction is async-signal-safe; installing
        // SIG_DFL from inside the handler is the standard
        // re-raise path for synchronous faults.
        unsafe {
            let mut action: libc::sigaction = core::mem::zeroed();
            action.sa_sigaction = libc::SIG_DFL;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(libc::SIGILL, &action, core::ptr::null_mut());
        }
    }

    fn chain(sig: libc::c_int, info: *mut libc::siginfo_t, ctx: *mut libc::c_void) {
        if !PREV_CAPTURED.load(Ordering::SeqCst) {
            restore_default_and_return();
            return;
        }
        let prev = PREV_HANDLER.load(Ordering::SeqCst);
        if prev == libc::SIG_DFL || prev == libc::SIG_IGN {
            restore_default_and_return();
            return;
        }
        // SAFETY: `prev` is a handler address the kernel handed
        // back at install time; it is called with the signature
        // its own flags declared.
        unsafe {
            if PREV_FLAGS.load(Ordering::SeqCst) & libc::SA_SIGINFO != 0 {
                let f: extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut libc::c_void) =
                    core::mem::transmute(prev);
                f(sig, info, ctx);
            } else {
                let f: extern "C" fn(libc::c_int) = core::mem::transmute(prev);
                f(sig);
            }
        }
    }

    extern "C" fn handler(sig: libc::c_int, info: *mut libc::siginfo_t, ctx: *mut libc::c_void) {
        if ctx.is_null() {
            chain(sig, info, ctx);
            return;
        }
        // SAFETY: with SA_SIGINFO the kernel passes a ucontext_t
        // whose mcontext holds the faulting register state. The
        // faulting PC names the instruction that trapped, in a
        // readable guest text page; guest text is mapped
        // readable by the loader. A PC that is null or not
        // instruction-aligned cannot be a counter read and
        // chains untouched.
        let uc = unsafe { &mut *(ctx as *mut libc::ucontext_t) };
        let mut pc = uc.uc_mcontext.pc;
        if pc == 0 || pc % 4 != 0 {
            chain(sig, info, ctx);
            return;
        }
        let insn = unsafe { core::ptr::read_volatile(pc as *const u32) };
        if emulate_counter_mrs(
            &mut uc.uc_mcontext.regs,
            &mut pc,
            insn,
            super::host_virtual_counter(),
            super::host_counter_frequency(),
        ) {
            uc.uc_mcontext.pc = pc;
            EMULATED.fetch_add(1, Ordering::Relaxed);
            return;
        }
        chain(sig, info, ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_both_counter_reads_for_every_destination() {
        for rt in 0..32u32 {
            assert_eq!(
                decode_counter_mrs(0xD53B_E020 | rt),
                Some((CounterReg::PhysicalCount, rt as u8)),
                "CNTPCT_EL0 into x{rt}"
            );
            assert_eq!(
                decode_counter_mrs(0xD53B_E000 | rt),
                Some((CounterReg::Frequency, rt as u8)),
                "CNTFRQ_EL0 into x{rt}"
            );
        }
    }

    #[test]
    fn rejects_everything_that_is_not_a_counter_read() {
        // CNTVCT_EL0 (op2 = 2) is host-readable; never emulated.
        assert_eq!(decode_counter_mrs(0xD53B_E040), None);
        // CNTP_CTL_EL0 (op2 = 3) and the virtual timer controls.
        assert_eq!(decode_counter_mrs(0xD53B_E060), None);
        assert_eq!(decode_counter_mrs(0xD53B_E100), None);
        // MSR forms (bit 21 clear) of the same registers.
        assert_eq!(decode_counter_mrs(0xD51B_E020), None);
        assert_eq!(decode_counter_mrs(0xD51B_E000), None);
        // Other MRS reads: NZCV, TPIDR_EL0, CurrentEL.
        assert_eq!(decode_counter_mrs(0xD53B_4200), None);
        assert_eq!(decode_counter_mrs(0xD53B_D040), None);
        assert_eq!(decode_counter_mrs(0xD538_4240), None);
        // Non-MRS instructions: udf, ret, nop, svc.
        assert_eq!(decode_counter_mrs(0x0000_0000), None);
        assert_eq!(decode_counter_mrs(0xD65F_03C0), None);
        assert_eq!(decode_counter_mrs(0xD503_201F), None);
        assert_eq!(decode_counter_mrs(0xD400_0001), None);
    }

    #[test]
    fn emulation_writes_value_and_advances_pc() {
        let mut regs = [0u64; 31];
        let mut pc = 0x4000u64;
        assert!(emulate_counter_mrs(
            &mut regs,
            &mut pc,
            0xD53B_E025, // mrs x5, CNTPCT_EL0
            123_456,
            19_200_000
        ));
        assert_eq!(regs[5], 123_456);
        assert_eq!(pc, 0x4004);

        assert!(emulate_counter_mrs(
            &mut regs,
            &mut pc,
            0xD53B_E002, // mrs x2, CNTFRQ_EL0
            999,
            19_200_000
        ));
        assert_eq!(regs[2], 19_200_000);
        assert_eq!(pc, 0x4008);
    }

    #[test]
    fn emulation_discards_zero_register_reads() {
        let mut regs = [7u64; 31];
        let mut pc = 0x8000u64;
        assert!(emulate_counter_mrs(
            &mut regs,
            &mut pc,
            0xD53B_E03F, // mrs xzr, CNTPCT_EL0
            42,
            42
        ));
        assert_eq!(regs, [7u64; 31]);
        assert_eq!(pc, 0x8004);
    }

    #[test]
    fn emulation_leaves_non_counter_state_untouched() {
        let mut regs = [9u64; 31];
        let mut pc = 0x9000u64;
        assert!(!emulate_counter_mrs(&mut regs, &mut pc, 0x0000_0000, 1, 1));
        assert_eq!(regs, [9u64; 31]);
        assert_eq!(pc, 0x9000);
    }

    /// Guest-execution probe: synthetic guest code reads both
    /// counters, stores the later reads to memory, and returns
    /// the first. On a host that traps CNTPCT_EL0 (Android) the
    /// SIGILL handler answers; under qemu the reads may be
    /// answered by the emulator directly, so the values are
    /// asserted here and the handler path itself is proven by
    /// the direct-handler probe below.
    #[cfg(all(unix, target_arch = "aarch64"))]
    #[test]
    fn guest_counter_reads_are_monotonic_with_host_frequency() {
        let _serial = probe_lock();
        assert!(install_counter_emulation());
        // mrs x0, CNTPCT_EL0; mrs x1, CNTPCT_EL0;
        // mrs x2, CNTFRQ_EL0; str x1, [x3]; str x2, [x3, #8]; ret
        let code: [u32; 6] = [
            0xD53B_E020,
            0xD53B_E021,
            0xD53B_E002,
            0xF900_0061,
            0xF900_0462,
            0xD65F_03C0,
        ];
        let mut out = [0u64; 2];
        let before = host_virtual_counter();
        let first = run_guest(&code, out.as_mut_ptr() as u64);
        let after = host_virtual_counter();
        assert!(
            before <= first && first <= after,
            "guest CNTPCT {first} outside host CNTVCT window [{before}, {after}]"
        );
        assert!(out[0] >= first, "second CNTPCT read went backwards");
        assert_eq!(
            out[1],
            host_counter_frequency(),
            "guest CNTFRQ must equal the host rate"
        );
        assert!(out[1] > 0, "host counter frequency must be nonzero");
    }

    /// Direct-handler probe: invoke the installed handler shape
    /// against a fabricated ucontext so the emulation path is
    /// proven even where the host (qemu) answers the reads
    /// itself and no SIGILL is ever delivered.
    #[cfg(all(unix, target_arch = "aarch64"))]
    #[test]
    fn handler_emulates_counter_read_at_faulting_pc() {
        let _serial = probe_lock();
        assert!(install_counter_emulation());
        let code: [u32; 2] = [0xD53B_E027, 0xD53B_E003]; // mrs x7, CNTPCT; mrs x3, CNTFRQ
        let before_count = emulation_count();
        let before = host_virtual_counter();
        let mut uc: libc::ucontext_t = unsafe { core::mem::zeroed() };
        uc.uc_mcontext.pc = code.as_ptr() as u64;
        call_handler(&mut uc);
        let after = host_virtual_counter();
        assert!(
            before <= uc.uc_mcontext.regs[7] && uc.uc_mcontext.regs[7] <= after,
            "handler must answer CNTPCT with CNTVCT"
        );
        assert_eq!(uc.uc_mcontext.pc, code.as_ptr() as u64 + 4);

        uc.uc_mcontext.pc = code.as_ptr() as u64 + 4;
        call_handler(&mut uc);
        assert_eq!(uc.uc_mcontext.regs[3], host_counter_frequency());
        assert_eq!(uc.uc_mcontext.pc, code.as_ptr() as u64 + 8);
        assert_eq!(emulation_count(), before_count + 2);
    }

    /// Chain probe: a non-counter SIGILL (udf) must reach the
    /// disposition that was in place before our handler, not be
    /// swallowed. The previous disposition here is a test
    /// handler that records the call and skips the instruction,
    /// so the guest survives to its return.
    #[cfg(all(unix, target_arch = "aarch64"))]
    #[test]
    fn non_counter_sigill_chains_to_previous_handler() {
        let _serial = probe_lock();
        CHAINED.store(false, core::sync::atomic::Ordering::SeqCst);
        // Install the recording handler, then ours over it, so
        // ours captures it as the chain target.
        install_recording_handler();
        assert!(super::imp::install_inner());
        // udf #0; mov x0, #42; ret
        let code: [u32; 3] = [0x0000_0000, 0xD280_0540, 0xD65F_03C0];
        let ret = run_guest(&code, 0);
        assert_eq!(ret, 42, "guest must continue past the chained udf");
        assert!(
            CHAINED.load(core::sync::atomic::Ordering::SeqCst),
            "non-counter SIGILL must chain to the previous handler"
        );
        // Restore: default disposition, then ours over it, so
        // later tests chain to default as in production.
        restore_default_sigill();
        assert!(super::imp::install_inner());
    }

    #[cfg(all(unix, target_arch = "aarch64"))]
    static CHAINED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

    #[cfg(all(unix, target_arch = "aarch64"))]
    extern "C" fn recording_handler(
        _sig: libc::c_int,
        _info: *mut libc::siginfo_t,
        ctx: *mut libc::c_void,
    ) {
        CHAINED.store(true, core::sync::atomic::Ordering::SeqCst);
        // SAFETY: SA_SIGINFO context from the kernel, as in the
        // production handler.
        let uc = unsafe { &mut *(ctx as *mut libc::ucontext_t) };
        uc.uc_mcontext.pc = uc.uc_mcontext.pc.wrapping_add(4);
    }

    /// Signal state is process-global; the probes that touch it
    /// run one at a time.
    #[cfg(all(unix, target_arch = "aarch64"))]
    fn probe_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(all(unix, target_arch = "aarch64"))]
    fn install_recording_handler() {
        // SAFETY: same install shape as the production handler.
        unsafe {
            let mut action: libc::sigaction = core::mem::zeroed();
            action.sa_sigaction = recording_handler as *const () as usize;
            action.sa_flags = libc::SA_SIGINFO;
            libc::sigemptyset(&mut action.sa_mask);
            assert_eq!(
                libc::sigaction(libc::SIGILL, &action, core::ptr::null_mut()),
                0
            );
        }
    }

    #[cfg(all(unix, target_arch = "aarch64"))]
    fn restore_default_sigill() {
        // SAFETY: same install shape as the production handler.
        unsafe {
            let mut action: libc::sigaction = core::mem::zeroed();
            action.sa_sigaction = libc::SIG_DFL;
            libc::sigemptyset(&mut action.sa_mask);
            assert_eq!(
                libc::sigaction(libc::SIGILL, &action, core::ptr::null_mut()),
                0
            );
        }
    }

    /// Invoke the production handler directly against `uc`, the
    /// way the kernel would after a trap at `uc`'s PC.
    #[cfg(all(unix, target_arch = "aarch64"))]
    fn call_handler(uc: &mut libc::ucontext_t) {
        // The handler is installed, not exported; deliver the
        // call through the installed disposition by reading it
        // back with a null-act sigaction query.
        // SAFETY: querying the current disposition writes only
        // `current`; the recovered address is our handler.
        unsafe {
            let mut current: libc::sigaction = core::mem::zeroed();
            assert_eq!(
                libc::sigaction(libc::SIGILL, core::ptr::null(), &mut current),
                0
            );
            let f: extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut libc::c_void) =
                core::mem::transmute(current.sa_sigaction);
            f(
                libc::SIGILL,
                core::ptr::null_mut(),
                uc as *mut libc::ucontext_t as *mut libc::c_void,
            );
        }
    }

    /// Map `code` executable, enter it as guest code with x3 =
    /// `x3`, and return the guest x0.
    #[cfg(all(unix, target_arch = "aarch64"))]
    fn run_guest(code: &[u32], x3: u64) -> u64 {
        let page = unsafe {
            libc::mmap(
                core::ptr::null_mut(),
                4096,
                libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_ne!(page, libc::MAP_FAILED, "mmap guest page");
        // SAFETY: page is a fresh 4096-byte RWX mapping; code
        // fits in it.
        unsafe {
            core::ptr::copy_nonoverlapping(code.as_ptr(), page as *mut u32, code.len());
            // Publish the freshly written instructions to the
            // instruction cache before executing them.
            core::arch::asm!(
                "dc cvau, {p}",
                "dsb ish",
                "ic ivau, {p}",
                "dsb ish",
                "isb",
                p = in(reg) page,
                options(nostack)
            );
        }
        let mut stack = vec![0u8; 64 * 1024];
        let sp = (stack.as_mut_ptr() as u64 + stack.len() as u64) & !15;
        let mut state = crate::GuestState {
            regs: [0; 31],
            sp,
            pc: page as u64,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        state.regs[3] = x3;
        let ret = crate::enter_guest(&mut state).expect("guest entry");
        // SAFETY: page came from mmap above and is no longer
        // executing.
        unsafe { libc::munmap(page, 4096) };
        ret
    }
}
