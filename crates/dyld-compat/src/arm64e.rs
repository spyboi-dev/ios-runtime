//! arm64e chained fixups and pointer authentication.
//!
//! Milestone 30. Layouts follow Apple's `mach-o/fixup-chains.h`
//! as mirrored by LLVM's `MachO.h` and the `object` crate's
//! `DyldChainedPtrArm64e` decode: `DYLD_CHAINED_PTR_ARM64E` (1),
//! 8-byte chain stride. `DYLD_CHAINED_PTR_ARM64E_OFFSET` (6)
//! shares the 64 entry layout instead (bind at bit 63) and is
//! decoded with the 64 formats in the crate root.
//!
//! Bit layout, LSB first, for both formats:
//!
//! * rebase: target:43, high8:8, next:11, bind:1 (bit 62), auth:1
//!   (bit 63). The target is a preferred vmaddr for format 1 and a
//!   runtime offset from the image base for format 7.
//! * bind: ordinal:16, zero:16, addend:19 (signed), next:11,
//!   bind:1, auth:1.
//! * auth rebase: target:32 (runtime offset), diversity:16,
//!   addr_div:1, key:2, next:11, bind:1, auth:1.
//! * auth bind: ordinal:16, zero:16, diversity:16, addr_div:1,
//!   key:2, next:11, bind:1, auth:1. The addend lives in the
//!   imports table for authenticated binds.
//!
//! Keys: 0 IA, 1 IB, 2 DA, 3 DB. Guest code runs in this
//! process under the host's PAC keys, so applying an
//! authenticated fixup signs the resolved pointer with the
//! entry's key and diversifier, the way dyld does (see
//! `guest_memory::pac`); guest `autia`/`blraa` then verify
//! under the same keys. The auth metadata is recorded in the
//! returned record. A `PtrauthPolicy` decides which keys may
//! be signed; a key outside the policy is a typed
//! `DyldError::UnsupportedAuthKey` error, not a silent
//! pass-through.

use crate::DyldError;

/// `DYLD_CHAINED_PTR_ARM64E`: rebase targets are addresses.
pub const DYLD_CHAINED_PTR_ARM64E: u16 = 1;
/// `DYLD_CHAINED_PTR_ARM64E_OFFSET`: rebase targets are offsets
/// from the image base.
pub const DYLD_CHAINED_PTR_ARM64E_OFFSET: u16 = 6;
/// Chain stride for arm64e formats: `next` is in 8-byte units.
pub const ARM64E_CHAIN_STRIDE: u64 = 8;

/// Pointer authentication key, per `ptrauth.h`: IA signs code
/// pointers, IB signs a second code key, DA/DB sign data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PtrauthKey {
    Ia,
    Ib,
    Da,
    Db,
}

impl PtrauthKey {
    pub fn from_bits(bits: u64) -> Self {
        match bits & 0x3 {
            1 => Self::Ib,
            2 => Self::Da,
            3 => Self::Db,
            _ => Self::Ia,
        }
    }

    pub fn bits(self) -> u64 {
        match self {
            Self::Ia => 0,
            Self::Ib => 1,
            Self::Da => 2,
            Self::Db => 3,
        }
    }
}

/// Authentication data carried by an authenticated fixup entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtrauthInfo {
    pub key: PtrauthKey,
    pub diversity: u16,
    pub addr_div: bool,
}

/// Which authentication keys a load is willing to sign.
/// Signing uses the process PAC keys through
/// `guest_memory::pac`; the policy is the gate on which keys
/// a load accepts.
///
/// The policy also carries the host's PAuth mode. On a host
/// with FEAT_PAuth (`store_unsigned` false, the default)
/// authenticated fixups are signed, as dyld signs them. On a
/// host without FEAT_PAuth (`store_unsigned` true) the PAC
/// instructions in guest code are rewritten to plain forms
/// (see the `nopauth` module), so authenticated fixups store
/// the plain canonical pointer instead: a signed value could
/// never be authenticated there, and the rewritten
/// `autia`/`braa` sites expect the plain address. The auth
/// metadata is still recorded on each applied fixup either
/// way, and the key gate still applies.
#[derive(Debug, Clone, Copy)]
pub struct PtrauthPolicy {
    allowed: [bool; 4],
    store_unsigned: bool,
}

impl PtrauthPolicy {
    /// Allow every defined key, signing authenticated fixups.
    pub fn permissive() -> Self {
        Self {
            allowed: [true; 4],
            store_unsigned: false,
        }
    }

    /// Allow only code keys (IA, IB). Data-keyed pointers
    /// (DA, DB) are rejected.
    pub fn code_only() -> Self {
        Self {
            allowed: [true, true, false, false],
            store_unsigned: false,
        }
    }

    /// Allow only data keys (DA, DB).
    pub fn data_only() -> Self {
        Self {
            allowed: [false, false, true, true],
            store_unsigned: false,
        }
    }

    /// The policy for a host without FEAT_PAuth: every key
    /// is accepted and authenticated fixups store the plain
    /// canonical pointer. Pair with the `nopauth` rewrites;
    /// unsigned pointers alone do not make arm64e code run
    /// on such a host.
    pub fn nopauth() -> Self {
        Self {
            allowed: [true; 4],
            store_unsigned: true,
        }
    }

    /// The same key gate, storing authenticated fixups
    /// unsigned. For loads that combine a restricted key
    /// gate with the no-PAuth rewrites.
    pub fn with_store_unsigned(mut self) -> Self {
        self.store_unsigned = true;
        self
    }

    pub fn allows(&self, key: PtrauthKey) -> bool {
        self.allowed[key.bits() as usize]
    }

    /// Whether authenticated fixups store the plain pointer
    /// instead of a signed one.
    pub fn store_unsigned(&self) -> bool {
        self.store_unsigned
    }

    /// The value an authenticated fixup stores for the
    /// resolved target `resolved` at slot `slot_addr`:
    /// signed with the entry's key and diversifier on a
    /// PAuth host, the plain canonical pointer on a no-PAuth
    /// host.
    pub fn stored_value(&self, resolved: u64, auth: PtrauthInfo, slot_addr: u64) -> u64 {
        if self.store_unsigned {
            guest_memory::pac::strip_pac(resolved)
        } else {
            guest_memory::pac::sign_unauthenticated(
                resolved,
                auth.key.bits() as u8,
                guest_memory::pac::diversifier_for(auth.diversity, auth.addr_div, slot_addr),
            )
        }
    }

    /// Strip the authentication from `raw`, returning the
    /// resolved target and the recorded auth data. Errors when
    /// the entry's key is outside the policy.
    pub fn strip(&self, raw: u64) -> Result<(u64, PtrauthInfo), DyldError> {
        let decoded = decode_arm64e(raw);
        match decoded {
            Arm64eFixup::AuthRebase {
                target,
                auth,
                ..
            } => {
                if !self.allows(auth.key) {
                    return Err(DyldError::UnsupportedAuthKey(auth.key.bits() as u8));
                }
                Ok((target, auth))
            }
            Arm64eFixup::AuthBind { auth, .. } => {
                if !self.allows(auth.key) {
                    return Err(DyldError::UnsupportedAuthKey(auth.key.bits() as u8));
                }
                // The stripped value of an auth bind is the
                // resolved symbol address, filled in by the
                // caller; here the target is 0 and only the
                // auth data is returned.
                Ok((0, auth))
            }
            _ => Err(DyldError::InvalidFixups {
                field: "strip called on an unauthenticated fixup",
                offset: raw as usize,
            }),
        }
    }
}

impl Default for PtrauthPolicy {
    fn default() -> Self {
        Self::permissive()
    }
}

/// One decoded arm64e fixup entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arm64eFixup {
    /// Plain rebase. `target` is the 43-bit target plus high8
    /// folded into bits 56..63: a full preferred vmaddr.
    Rebase {
        target: u64,
        next: u64,
    },
    /// Plain bind. `addend` is the 19-bit signed inline addend.
    Bind {
        ordinal: u16,
        addend: i64,
        next: u64,
    },
    /// Authenticated rebase. `target` is a 32-bit runtime offset
    /// from the image base.
    AuthRebase {
        target: u64,
        auth: PtrauthInfo,
        next: u64,
    },
    /// Authenticated bind. The addend lives in the imports
    /// table, not in the entry.
    AuthBind {
        ordinal: u16,
        auth: PtrauthInfo,
        next: u64,
    },
}

fn sign_extend_19(value: u64) -> i64 {
    // 19-bit signed: bit 18 is the sign.
    let v = value & 0x7_ffff;
    if v & 0x4_0000 != 0 {
        (v | 0xffff_ffff_fff8_0000) as i64
    } else {
        v as i64
    }
}

/// Decode one raw arm64e fixup word. `bind` is bit 62 and `auth`
/// is bit 63; `next` is bits 51..61 (11 bits).
pub fn decode_arm64e(raw: u64) -> Arm64eFixup {
    let next = (raw >> 51) & 0x7ff;
    let bind = (raw >> 62) & 1 == 1;
    let auth = (raw >> 63) & 1 == 1;
    if auth {
        let diversity = ((raw >> 32) & 0xffff) as u16;
        let addr_div = (raw >> 48) & 1 == 1;
        let key = PtrauthKey::from_bits((raw >> 49) & 0x3);
        let info = PtrauthInfo {
            key,
            diversity,
            addr_div,
        };
        if bind {
            Arm64eFixup::AuthBind {
                ordinal: (raw & 0xffff) as u16,
                auth: info,
                next,
            }
        } else {
            Arm64eFixup::AuthRebase {
                target: raw & 0xffff_ffff,
                auth: info,
                next,
            }
        }
    } else if bind {
        Arm64eFixup::Bind {
            ordinal: (raw & 0xffff) as u16,
            addend: sign_extend_19(raw >> 32),
            next,
        }
    } else {
        let target = raw & 0x7ff_ffff_ffff;
        let high8 = (raw >> 43) & 0xff;
        Arm64eFixup::Rebase {
            target: target | (high8 << 56),
            next,
        }
    }
}

/// Encode helpers, used by tests and fixtures. They mirror
/// `decode_arm64e` field for field.
pub fn encode_rebase(target: u64, next: u64) -> u64 {
    let high8 = (target >> 56) & 0xff;
    let low = target & 0x7ff_ffff_ffff;
    low | (high8 << 43) | ((next & 0x7ff) << 51)
}

pub fn encode_bind(ordinal: u16, addend: i64, next: u64) -> u64 {
    let add = (addend as u64) & 0x7_ffff;
    (ordinal as u64) | (add << 32) | ((next & 0x7ff) << 51) | (1u64 << 62)
}

pub fn encode_auth_rebase(target: u32, key: PtrauthKey, diversity: u16, addr_div: bool, next: u64) -> u64 {
    (target as u64)
        | ((diversity as u64) << 32)
        | ((addr_div as u64) << 48)
        | (key.bits() << 49)
        | ((next & 0x7ff) << 51)
        | (1u64 << 63)
}

pub fn encode_auth_bind(ordinal: u16, key: PtrauthKey, diversity: u16, addr_div: bool, next: u64) -> u64 {
    (ordinal as u64)
        | ((diversity as u64) << 32)
        | ((addr_div as u64) << 48)
        | (key.bits() << 49)
        | ((next & 0x7ff) << 51)
        | (1u64 << 62)
        | (1u64 << 63)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebase_round_trip() {
        let raw = encode_rebase(0x1000_0200, 1);
        assert_eq!(
            decode_arm64e(raw),
            Arm64eFixup::Rebase {
                target: 0x1000_0200,
                next: 1
            }
        );
    }

    #[test]
    fn rebase_high8_round_trip() {
        // The top byte of the address rides in high8 (bits 56..63);
        // the low 43 bits ride in target. An address with bits
        // set in 43..55 is not representable in this encoding.
        let raw = encode_rebase(0xab00_0000_0000_0000, 0);
        match decode_arm64e(raw) {
            Arm64eFixup::Rebase { target, .. } => {
                assert_eq!(target, 0xab00_0000_0000_0000)
            }
            other => panic!("expected rebase, got {other:?}"),
        }
    }

    #[test]
    fn bind_round_trip_with_negative_addend() {
        let raw = encode_bind(7, -4, 2);
        assert_eq!(
            decode_arm64e(raw),
            Arm64eFixup::Bind {
                ordinal: 7,
                addend: -4,
                next: 2
            }
        );
    }

    #[test]
    fn auth_rebase_round_trip() {
        let raw = encode_auth_rebase(0x200, PtrauthKey::Ib, 0x1234, true, 1);
        assert_eq!(
            decode_arm64e(raw),
            Arm64eFixup::AuthRebase {
                target: 0x200,
                auth: PtrauthInfo {
                    key: PtrauthKey::Ib,
                    diversity: 0x1234,
                    addr_div: true,
                },
                next: 1,
            }
        );
    }

    #[test]
    fn auth_bind_round_trip() {
        let raw = encode_auth_bind(3, PtrauthKey::Db, 0x00ff, false, 0);
        assert_eq!(
            decode_arm64e(raw),
            Arm64eFixup::AuthBind {
                ordinal: 3,
                auth: PtrauthInfo {
                    key: PtrauthKey::Db,
                    diversity: 0x00ff,
                    addr_div: false,
                },
                next: 0,
            }
        );
    }

    #[test]
    fn policy_rejects_disallowed_key() {
        let raw = encode_auth_rebase(0x200, PtrauthKey::Db, 0, false, 0);
        assert!(matches!(
            PtrauthPolicy::code_only().strip(raw),
            Err(DyldError::UnsupportedAuthKey(3))
        ));
        let (target, auth) = PtrauthPolicy::permissive().strip(raw).unwrap();
        assert_eq!(target, 0x200);
        assert_eq!(auth.key, PtrauthKey::Db);
    }

    #[test]
    fn strip_requires_auth_entry() {
        let raw = encode_rebase(0x1000, 0);
        assert!(matches!(
            PtrauthPolicy::permissive().strip(raw),
            Err(DyldError::InvalidFixups { .. })
        ));
    }
}
