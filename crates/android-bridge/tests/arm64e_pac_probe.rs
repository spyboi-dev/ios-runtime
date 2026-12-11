//! arm64e PAC gate: authenticated pointers execute.
//!
//! dyld signs authenticated arm64e fixups with the fixup's
//! key and diversifier; guest code authenticates them
//! (`autia`/`blraa`) before calling through. This probe
//! proves the chain end to end under qemu-aarch64:
//!
//! 1. A pointer signed the way an authenticated fixup signs
//!    it (IA, address-blended diversifier) is authenticated
//!    by real guest `autia` and called through: returns 42.
//! 2. The same pointer authenticated with a wrong
//!    diversifier is poisoned when PAC is live, and guest
//!    code detects the poison bit instead of calling.
//! 3. `enter_guest` strips a signed pc at the boundary, so
//!    host entry through a guest-signed IMP lands on the
//!    canonical address.
//!
//! On a PAC-disabled CPU the PAuth instructions are NOPs:
//! case 1 still returns 42 and case 2 takes the unpoisoned
//! path; the probe reports which mode ran.

#[cfg(target_arch = "aarch64")]
mod gate {
    use native_executor::{enter_guest, GuestState};

    fn words_to_bytes(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    struct ExecPage {
        ptr: *mut u8,
        len: usize,
    }

    impl ExecPage {
        fn new(code: &[u8]) -> Self {
            let len = 4096usize;
            // PROT_BTI (0x10): BTI-enforcing qemu builds fault
            // indirect branches into executable pages mapped
            // without it, landing pad or not. The runtime's
            // guest mappings do not request PROT_BTI, so real
            // guest pages are not BTI-guarded; the probe asks
            // for it so its synthetic pages behave the same
            // under both qemu generations.
            const PROT_BTI: i32 = 0x10;
            let mut ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    len,
                    libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC | PROT_BTI,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                    -1,
                    0,
                )
            };
            if ptr == libc::MAP_FAILED {
                // CPUs without FEAT_BTI (cortex-a53) reject
                // PROT_BTI with EINVAL; plain RWX is the
                // right mapping there.
                ptr = unsafe {
                    libc::mmap(
                        std::ptr::null_mut(),
                        len,
                        libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
                        libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                        -1,
                        0,
                    )
                };
            }
            assert!(ptr != libc::MAP_FAILED, "mmap exec page");
            unsafe {
                std::ptr::copy_nonoverlapping(code.as_ptr(), ptr.cast::<u8>(), code.len());
            }
            Self {
                ptr: ptr.cast::<u8>(),
                len,
            }
        }

        fn addr(&self) -> u64 {
            self.ptr as u64
        }
    }

    impl Drop for ExecPage {
        fn drop(&mut self) {
            unsafe {
                libc::munmap(self.ptr.cast(), self.len);
            }
        }
    }

    fn stack_top() -> (*mut u8, u64) {
        let len = 64 * 1024usize;
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert!(ptr != libc::MAP_FAILED, "mmap stack");
        let top = ptr as u64 + len as u64 - 16;
        (ptr.cast::<u8>(), top & !15)
    }

    // Each sequence starts with `bti jc` (0xd50324df):
    // indirect branches into these pages (the trampoline's
    // blr, the probe's br) fault with SIGILL on BTI-
    // enforcing qemu builds without a landing pad, and
    // bti is a HINT-space NOP where BTI is absent.
    // bti jc; mov x0, #42; ret
    const ANSWER_FN: [u32; 3] = [0xd503_24df, 0xd280_0540, 0xd65f_03c0];
    // bti jc; autia x1, x2; br x1 (tail call: the answer's
    // ret returns through the trampoline's x30; blr would
    // overwrite x30 with this sequence's own ret and loop)
    const AUTH_AND_CALL: [u32; 3] = [0xd503_24df, 0xdac1_1041, 0xd61f_0020];
    // bti jc; autia x1, x2; lsr x3, x1, #48; cbz x3, +12;
    // mov x0, #7; ret; br x1
    // Authentication failure poisons the pointer's top
    // bits (the exact poison bit is implementation
    // defined), so the check is canonicality: any bit
    // above the 48-bit VA means poisoned, and a clean
    // authenticated pointer branches to the call.
    const AUTH_CHECK_POISON: [u32; 7] = [
        0xd503_24df, 0xdac1_1041, 0xd370_fc23, 0xb400_0063, 0xd280_00e0, 0xd65f_03c0,
        0xd61f_0020,
    ];

    fn run(code: &[u32], x1: u64, x2: u64) -> u64 {
        let page = ExecPage::new(&words_to_bytes(code));
        let (stack, top) = stack_top();
        let mut state = GuestState {
            regs: [0; 31],
            sp: top,
            pc: page.addr(),
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        state.regs[1] = x1;
        state.regs[2] = x2;
        let ret = enter_guest(&mut state).expect("guest code runs");
        unsafe {
            libc::munmap(stack.cast(), 64 * 1024);
        }
        ret
    }

    /// Authentication-failure cases run in a child process:
    /// architecturally AUTIA failure poisons the pointer
    /// (the guest detects it and returns 7), but some qemu
    /// builds trap the failure as SIGILL instead. Both are
    /// failure evidence; a signal exit counts as trapped.
    /// Returns the guest value, or None when the child died
    /// by signal.
    fn run_failure_case(code: &[u32], x1: u64, x2: u64) -> Option<u64> {
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0, "fork for failure case");
        if pid == 0 {
            let ret = run(code, x1, x2);
            eprintln!("arm64e_pac: failure-case child ret={ret} x1=0x{x1:x} x2=0x{x2:x}");
            unsafe { libc::_exit(ret as i32) };
        }
        let mut status: i32 = 0;
        let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
        assert_eq!(waited, pid, "waitpid for failure case");
        if libc::WIFEXITED(status) {
            Some(libc::WEXITSTATUS(status) as u64)
        } else {
            eprintln!(
                "arm64e_pac: failure case trapped (signal {})",
                libc::WTERMSIG(status)
            );
            None
        }
    }

    #[test]
    fn arm64e_pac_gate() {
        let answer = ExecPage::new(&words_to_bytes(&ANSWER_FN));
        // Sign the way an authenticated fixup does: IA with
        // the slot-address-blended diversifier.
        let slot_addr = 0x1_0000_0100u64;
        let diversifier = guest_memory::pac::diversifier_for(0x1234, true, slot_addr);
        let signed = guest_memory::pac::sign_unauthenticated(
            answer.addr(),
            guest_memory::pac::KEY_IA,
            diversifier,
        );
        let pac_live = signed != answer.addr();
        // Without FEAT_PAuth the register-form PAC
        // instructions are UNALLOCATED: guest `autia`
        // SIGILLs instead of executing as a NOP. The
        // runtime gates its own PAC use on the same
        // detection; guest arm64e code cannot run on such
        // silicon, and the gate asserts that outcome
        // instead of the authentication results.
        let pauth_hw = guest_memory::pac::pauth_available();
        eprintln!(
            "arm64e_pac: pac_live={pac_live} pauth_hw={pauth_hw} signed=0x{signed:x} plain=0x{:x}",
            answer.addr()
        );
        assert_eq!(
            pac_live, pauth_hw,
            "signing changes the pointer exactly when FEAT_PAuth is present"
        );

        // 1. Guest autia verifies the fixup-signed pointer
        //    and calls through it. Without FEAT_PAuth the
        //    guest autia traps (SIGILL) in the forked child.
        if pauth_hw {
            let ret = run(&AUTH_AND_CALL, signed, diversifier);
            assert_eq!(ret, 42, "autia + call through fixup-signed pointer");
        } else {
            let ret = run_failure_case(&AUTH_AND_CALL, signed, diversifier);
            assert_eq!(
                ret, None,
                "no FEAT_PAuth: guest autia traps instead of executing"
            );
        }

        // The PAC field is 8 bits, so a fixed wrong
        // diversifier collides with the signing PAC about
        // 1 run in 256 (CI run 48595977990 hit it: autia
        // succeeded and the guest returned 42). Pick the
        // failure inputs by re-signing first (pacia never
        // traps; a failing autia traps on some qemu
        // builds): a diversifier fails against `signed`
        // exactly when re-signing the plain pointer under
        // it produces a different PAC, and the plain
        // pointer fails under a diversifier exactly when
        // signing it there changes it.
        let resign = |div: u64| {
            guest_memory::pac::sign_unauthenticated(
                answer.addr(),
                guest_memory::pac::KEY_IA,
                div,
            )
        };
        let wrong_diversifier = if pac_live {
            [0x5a5au64, 0x1234, 0xffff, 0x1, 0x8000, 0x4242]
                .into_iter()
                .map(|mask| diversifier ^ mask)
                .find(|div| resign(*div) != signed)
                .expect("a diversifier that fails authentication")
        } else {
            diversifier ^ 0x5a5a
        };
        let plain_diversifier = if pac_live {
            [diversifier, diversifier ^ 0x1111, diversifier ^ 0x2222, diversifier ^ 0x3333]
                .into_iter()
                .find(|div| resign(*div) != answer.addr())
                .expect("a diversifier the plain pointer fails under")
        } else {
            diversifier
        };

        // 2. Wrong diversifier: authentication fails when
        //    PAC is live (guest detects the poison and
        //    returns 7, or the failure traps).
        let ret = run_failure_case(&AUTH_CHECK_POISON, signed, wrong_diversifier);
        if pac_live {
            assert!(
                ret == Some(7) || ret.is_none(),
                "wrong diversifier fails authentication (got {ret:?})"
            );
        } else {
            assert_eq!(
                ret, None,
                "no FEAT_PAuth: guest autia traps (SIGILL), call cannot proceed"
            );
        }

        // 3. A plain (stripped) pointer fails authentication
        //    when PAC is live: this is why stripped fixups
        //    fault in arm64e guest code.
        let ret = run_failure_case(&AUTH_CHECK_POISON, answer.addr(), plain_diversifier);
        if pac_live {
            assert!(
                ret == Some(7) || ret.is_none(),
                "plain pointer fails autia under live PAC (got {ret:?})"
            );
        } else {
            assert_eq!(
                ret, None,
                "no FEAT_PAuth: guest autia traps (SIGILL) for plain pointers too"
            );
        }

        // 4. Boundary strip: enter at the signed pc.
        let (stack, top) = stack_top();
        let mut state = GuestState {
            regs: [0; 31],
            sp: top,
            pc: signed,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let ret = enter_guest(&mut state).expect("signed-pc entry runs");
        assert_eq!(ret, 42);
        assert_eq!(state.pc, answer.addr(), "pc stripped at entry");
        unsafe {
            libc::munmap(stack.cast(), 64 * 1024);
        }
        eprintln!("arm64e_pac: gate passed (pac_live={pac_live})");
    }
}

#[cfg(not(target_arch = "aarch64"))]
#[test]
fn arm64e_pac_gate_host_model() {
    // Host side: the software PAC model carries the same
    // contract the qemu gate executes.
    let diversifier = guest_memory::pac::diversifier_for(0x1234, true, 0x1_0000_0100);
    let signed =
        guest_memory::pac::sign_unauthenticated(0x2000, guest_memory::pac::KEY_IA, diversifier);
    assert_ne!(signed, 0x2000);
    assert_eq!(
        guest_memory::pac::authenticate(signed, guest_memory::pac::KEY_IA, diversifier),
        0x2000
    );
    assert_eq!(
        guest_memory::pac::authenticate(signed, guest_memory::pac::KEY_IA, diversifier ^ 0x5a5a),
        0x2000 | (1u64 << 63)
    );
}
