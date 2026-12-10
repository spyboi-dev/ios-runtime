//! arm64e pointer authentication discipline for pointers that
//! cross the host/guest boundary.
//!
//! Guest arm64e code runs natively in this process, under the
//! host's PAC keys. Two rules keep boundary pointers callable
//! (semantics from xnulinux's Mesa gallivm patch 0001; oracle
//! notes in `docs/reference/xnulinux.md`):
//!
//! * Strip PAC before embedding a host function pointer where
//!   guest code will call through it as a raw integer. A
//!   signed pointer baked in as a constant faults when called
//!   under a different key context.
//! * Sign unauthenticated (strip, then sign) a code pointer
//!   produced at runtime before handing it out as a callable
//!   pointer, and sign dyld's authenticated fixups with the
//!   fixup's key and diversifier, the way dyld does. Guest
//!   code authenticates those pointers (`autia`/`blraa`); a
//!   plain stripped pointer fails authentication under a
//!   PAC-enabled process and the CPU poisons it.
//!
//! On AArch64 these are the real instructions (`xpaci`,
//! `pacia` and friends, emitted as `.inst` words so the
//! assembler needs no `+pauth` target feature; the encodings
//! are the FEAT_PAuth data-processing 1-source group). On
//! other hosts, where guest code never executes, a software
//! model preserves the same semantics for tests: the PAC
//! occupies bits 48..56 above a 48-bit VA, signing mixes the
//! key and diversifier into that field, authentication
//! verifies the mix and poisons the pointer (bit 63 set) on
//! mismatch, mirroring the hardware failure mode.

/// Guest virtual address width. Android arm64 user space is
/// 48-bit; PAC lives above it.
pub const VA_BITS: u32 = 48;
const VA_MASK: u64 = (1u64 << VA_BITS) - 1;

/// Authentication key bits, per `ptrauth.h`.
pub const KEY_IA: u8 = 0;
pub const KEY_IB: u8 = 1;
pub const KEY_DA: u8 = 2;
pub const KEY_DB: u8 = 3;

/// `AT_HWCAP` bits for pointer authentication on AArch64
/// Linux/Android (`asm/hwcap.h`): `HWCAP_PACA` (FEAT_PAuth
/// address authentication) and `HWCAP_PACG` (generic
/// authentication). Either one means the CPU executes the
/// PAC instruction group instead of trapping it as
/// unallocated.
const HWCAP_PACA: u64 = 1 << 30;
const HWCAP_PACG: u64 = 1 << 31;

/// Whether this host executes FEAT_PAuth instructions.
///
/// On AArch64 Linux/Android this reads `AT_HWCAP` through
/// `getauxval` and checks `HWCAP_PACA | HWCAP_PACG`. The
/// check must come from the aux vector, never from executing
/// a PAC instruction as a probe: on a CPU without FEAT_PAuth
/// the PAC encodings are unallocated and trap, so a probe
/// instruction would fault in the loader itself.
///
/// On every other host the software model below is the PAC
/// implementation, so PAuth counts as present and the
/// signed-pointer behavior is unchanged. A process whose PAC
/// keys are disabled (`PR_PAC_ENABLED_KEYS`) also counts as
/// present: signing and authentication are then both NOPs,
/// which stays consistent with storing signed pointers.
///
/// When this returns false, the functions in this module
/// never emit a PAC instruction: `strip_pac` canonicalizes
/// in software, signing is the identity on the canonical
/// address, and authentication accepts the plain pointer.
/// Guest code on such a host is made runnable by the
/// no-PAuth instruction rewrites in `dyld-compat`
/// (`nopauth` module), which pair with unsigned fixups.
pub fn host_has_pauth() -> bool {
    static CACHE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| {
        #[cfg(all(
            target_arch = "aarch64",
            any(target_os = "linux", target_os = "android")
        ))]
        {
            let hwcap = unsafe { libc::getauxval(libc::AT_HWCAP) } as u64;
            hwcap & (HWCAP_PACA | HWCAP_PACG) != 0
        }
        #[cfg(not(all(
            target_arch = "aarch64",
            any(target_os = "linux", target_os = "android")
        )))]
        {
            true
        }
    })
}

/// Strip any PAC from `ptr`, returning the canonical address.
/// Key-independent: XPAC removes the PAC field whatever key
/// signed it. The result is canonicalized to the 48-bit VA
/// afterwards: XPAC sign-extends from the top PAC-adjacent
/// bit, so a pointer whose top bits are not a hardware PAC
/// shape would otherwise keep garbage above the VA.
pub fn strip_pac(ptr: u64) -> u64 {
    #[cfg(target_arch = "aarch64")]
    let ptr = if host_has_pauth() {
        let mut out = ptr;
        // xpaci x0 (0xdac143e0) with the operand in x0.
        unsafe {
            core::arch::asm!(
                ".inst 0xdac143e0",
                inout("x0") out,
                options(nostack, nomem)
            );
        }
        out
    } else {
        // No FEAT_PAuth: xpaci would trap. Pointers on this
        // host carry no PAC, so the software canonicalization
        // below is the whole strip.
        ptr
    };
    // Sign-extend from bit 47 so kernel-style addresses keep
    // their top bits; user addresses zero them.
    (((ptr & VA_MASK) << (64 - VA_BITS)) as i64 >> (64 - VA_BITS)) as u64
}

/// Whether `ptr` carries no PAC: it is already the canonical
/// address `strip_pac` would produce.
pub fn is_canonical(ptr: u64) -> bool {
    strip_pac(ptr) == ptr
}

/// The diversifier for an authenticated fixup: the 16-bit
/// diversity, blended with the slot address when the fixup
/// is address-diversified (`ptrauth_blend_discriminator`
/// replaces the low 16 bits of the address with the
/// diversity).
pub fn diversifier_for(diversity: u16, addr_div: bool, slot_addr: u64) -> u64 {
    if addr_div {
        (slot_addr & !0xffff) | u64::from(diversity)
    } else {
        u64::from(diversity)
    }
}

/// Sign `ptr` with `key` and `diversifier`, stripping any
/// PAC it already carries first (sign-unauthenticated
/// semantics: signing an already-signed pointer would
/// produce a PAC no authentication can verify).
pub fn sign_unauthenticated(ptr: u64, key: u8, diversifier: u64) -> u64 {
    let stripped = strip_pac(ptr);
    #[cfg(target_arch = "aarch64")]
    if !host_has_pauth() {
        // No FEAT_PAuth: pacia and friends would trap, and
        // guest code runs with its PAC instructions rewritten
        // to plain forms, so the stored pointer is the plain
        // canonical address.
        return stripped;
    }
    #[cfg(target_arch = "aarch64")]
    {
        let mut out = stripped;
        // pacia/pacib/pacda/pacdb x0, x1 with the pointer in
        // x0 and the diversifier in x1.
        macro_rules! pac {
            ($enc:literal) => {
                unsafe {
                    core::arch::asm!(
                        concat!(".inst ", $enc),
                        inout("x0") out,
                        in("x1") diversifier,
                        options(nostack, nomem)
                    );
                }
            };
        }
        match key & 3 {
            KEY_IB => pac!("0xdac10420"),
            KEY_DA => pac!("0xdac10820"),
            KEY_DB => pac!("0xdac10c20"),
            _ => pac!("0xdac10020"),
        }
        out
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let pac = model_pac(stripped, key & 3, diversifier);
        (stripped & VA_MASK) | (pac << VA_BITS)
    }
}

/// Authenticate `ptr` with `key` and `diversifier`. On
/// success the canonical address comes back; on failure the
/// pointer is poisoned (bit 63 set), so any later use
/// faults instead of silently calling through a bad PAC.
pub fn authenticate(ptr: u64, key: u8, diversifier: u64) -> u64 {
    #[cfg(target_arch = "aarch64")]
    if !host_has_pauth() {
        // No FEAT_PAuth: autia and friends would trap, and
        // every pointer in the process is plain, so
        // authentication is the identity on the canonical
        // address.
        return strip_pac(ptr);
    }
    #[cfg(target_arch = "aarch64")]
    {
        let mut out = ptr;
        // autia/autib/autda/autdb x0, x1.
        macro_rules! aut {
            ($enc:literal) => {
                unsafe {
                    core::arch::asm!(
                        concat!(".inst ", $enc),
                        inout("x0") out,
                        in("x1") diversifier,
                        options(nostack, nomem)
                    );
                }
            };
        }
        match key & 3 {
            KEY_IB => aut!("0xdac11420"),
            KEY_DA => aut!("0xdac11820"),
            KEY_DB => aut!("0xdac11c20"),
            _ => aut!("0xdac11020"),
        }
        out
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let stripped = strip_pac(ptr);
        let expect = model_pac(stripped, key & 3, diversifier);
        let carried = (ptr >> VA_BITS) & 0xff;
        if carried == expect {
            stripped
        } else {
            stripped | (1u64 << 63)
        }
    }
}

/// Software PAC for non-AArch64 hosts: an 8-bit mix of the
/// address, key, and diversifier. Models the strip/sign/
/// authenticate contract, not the hardware QARMA cipher.
#[cfg(not(target_arch = "aarch64"))]
fn model_pac(addr: u64, key: u8, diversifier: u64) -> u64 {
    let mut z = addr
        ^ diversifier.wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ (u64::from(key) + 1).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    // splitmix64 finalizer.
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    (z ^ (z >> 31)) & 0xff
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_removes_synthetic_pac() {
        assert_eq!(strip_pac(0x1_0000_2000 | (0xabu64 << 48)), 0x1_0000_2000);
        assert!(is_canonical(0x1_0000_2000));
        assert!(!is_canonical(0x1_0000_2000 | (0xabu64 << 48)));
    }

    #[test]
    fn sign_then_authenticate_round_trips() {
        for key in [KEY_IA, KEY_IB, KEY_DA, KEY_DB] {
            let signed = sign_unauthenticated(0x1_0000_2000, key, 0x1234);
            assert_eq!(strip_pac(signed), 0x1_0000_2000);
            assert_eq!(authenticate(signed, key, 0x1234), 0x1_0000_2000);
        }
    }

    #[test]
    fn sign_strips_first() {
        // Signing an already-signed pointer signs the
        // canonical address, so authentication still passes.
        let once = sign_unauthenticated(0x2000, KEY_IA, 7);
        let twice = sign_unauthenticated(once, KEY_IA, 7);
        assert_eq!(authenticate(twice, KEY_IA, 7), 0x2000);
    }

    #[test]
    fn authenticate_rejects_wrong_diversifier_and_key() {
        let signed = sign_unauthenticated(0x2000, KEY_IA, 0x1234);
        // Hardware poisons the pointer on failure: bit 63.
        // (On a PAC-disabled AArch64 process the instructions
        // are NOPs and authentication cannot fail; the model
        // hosts always run the check.)
        #[cfg(not(target_arch = "aarch64"))]
        {
            assert_eq!(authenticate(signed, KEY_IA, 0x9999), 0x2000 | (1u64 << 63));
            assert_eq!(authenticate(signed, KEY_IB, 0x1234), 0x2000 | (1u64 << 63));
            // A plain pointer fails authentication too: this
            // is why stripped fixups fault in guest code.
            assert_eq!(authenticate(0x2000, KEY_IA, 0x1234), 0x2000 | (1u64 << 63));
        }
    }

    #[test]
    fn authenticate_wrong_diversifier_poisons_when_pac_live() {
        // On AArch64 with PAC enabled (qemu, PAC-enabled
        // Android processes) signing changes the pointer and
        // a wrong diversifier poisons it. With PAC disabled
        // the instructions are NOPs and both stay plain.
        // Either way the encodings must not corrupt the
        // address.
        let signed = sign_unauthenticated(0x2000, KEY_IA, 0x1234);
        let checked = authenticate(signed, KEY_IA, 0x9999);
        if signed != 0x2000 {
            assert_eq!(
                checked,
                0x2000 | (1u64 << 63),
                "PAC live: wrong diversifier poisons"
            );
        } else {
            assert_eq!(checked, 0x2000, "PAC disabled: instructions are NOPs");
        }
    }

    #[test]
    fn host_detection_agrees_with_signing_behavior() {
        // On hosts where the software model runs, PAuth is
        // reported present and signing changes the pointer.
        // On an AArch64 host without FEAT_PAuth, signing must
        // be the identity and must not trap.
        let signed = sign_unauthenticated(0x2000, KEY_IA, 0x1234);
        if host_has_pauth() {
            assert_eq!(authenticate(signed, KEY_IA, 0x1234), 0x2000);
        } else {
            assert_eq!(signed, 0x2000);
            assert_eq!(authenticate(signed, KEY_IA, 0x9999), 0x2000);
        }
        assert_eq!(strip_pac(signed), 0x2000);
    }

    #[test]
    fn diversifier_blends_slot_address() {
        assert_eq!(diversifier_for(0x1234, false, 0x1_0000_0100), 0x1234);
        assert_eq!(diversifier_for(0x1234, true, 0x1_0000_0100), 0x1_0000_1234);
    }
}
