//! Direct-call HLE bridge: binds real compiled guest code to host
//! implementations without guest cooperation.
//!
//! The sentinel bridge in [`crate::bridge`] needs guest code that
//! checks a return value and re-enters; real binaries do not. Here
//! each HLE entry point is a generated guest stub. The stub saves
//! the argument registers (x0-x8, v0-v7), the callee-saved
//! registers (x19-x28, x29, x30), and the call-time stack pointer
//! into a gate record in its own stack frame, then calls the host
//! entry `hle_direct_entry` with the gate pointer. The host runs
//! the implementation, writes results back into the gate (x0, x1,
//! v0-v7), and returns; the stub reloads the result registers,
//! restores the callee-saved registers, and returns to the guest
//! caller with `ret`. The link register is reloaded from the gate,
//! so the host can redirect a fatal error to a controlled guest
//! exit (see `BridgeCore::abort_lr`).
//!
//! Because the gate lives in the stub's stack frame, calls nest
//! freely: host code may re-enter the guest (initializers, block
//! invokes) while a stub call is in flight.
//!
//! Guest addresses equal host addresses throughout this module:
//! every region is an identity mapping, so pointers stored in
//! guest memory (class structs, object headers, selector strings)
//! are valid on both sides.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use guest_memory::RealMapping;
use macho_parser::MachOImage;
use native_executor::{enter_guest, GuestState};

use crate::bridge::{BridgeError, MsgSendArgs, MsgSendResult};

/// Whether `IOS_RUNTIME_TRACE` tracing is on. Read once:
/// the check sits on hot paths (every bulk trap, every
/// large write), and `env::var_os` allocates per call.
pub(crate) fn trace_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("IOS_RUNTIME_TRACE").is_some())
}

/// Gate kinds: which host implementation a stub calls.
pub mod kind {
    pub const MSGSEND: u64 = 1;
    pub const MSGSEND_STRET: u64 = 2;
    pub const MSGSEND_SUPER: u64 = 3;
    pub const MSGSEND_SUPER_STRET: u64 = 4;
    pub const MSGSEND_SUPER2: u64 = 5;
    pub const MSGSEND_SUPER2_STRET: u64 = 6;
    pub const RUNTIME_FN: u64 = 7;
    pub const C_FN: u64 = 8;
    /// Bulk trap for imports with no implementation: records
    /// the hit under the symbol name and returns zero, so an
    /// app runs as far as its real behavior allows.
    pub const BULK_TRAP: u64 = 9;
    /// Host block invoke: a block the host hands to guest code
    /// (an auth-challenge completion handler); calling it
    /// records the arguments for the host to consume.
    pub const HOST_BLOCK: u64 = 10;
}

/// Runtime-function indices for `kind::RUNTIME_FN` stubs.
/// Selector names are identifiers and colons (plus a few
/// legacy characters); anything else means a pointer was
/// misread as a string.
fn is_selector_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 512
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'.' | b'$'))
}

pub mod runtime_fn {
    pub const RETAIN: u64 = 0;
    pub const RELEASE: u64 = 1;
    pub const AUTORELEASE: u64 = 2;
    pub const RETAIN_AUTORELEASE: u64 = 3;
    pub const RETAIN_AUTORELEASED_RETURN_VALUE: u64 = 4;
    pub const AUTORELEASE_RETURN_VALUE: u64 = 5;
    pub const UNSAFE_CLAIM_AUTORELEASED_RETURN_VALUE: u64 = 6;
    pub const STORE_STRONG: u64 = 7;
    pub const ALLOC: u64 = 8;
    pub const ALLOC_INIT: u64 = 9;
    pub const AUTORELEASE_POOL_PUSH: u64 = 10;
    pub const AUTORELEASE_POOL_POP: u64 = 11;
    pub const ENUMERATION_MUTATION: u64 = 12;
    pub const RETAIN_BLOCK: u64 = 13;
    pub const SET_PROPERTY_NONATOMIC: u64 = 14;
    pub const SET_PROPERTY_NONATOMIC_COPY: u64 = 15;
    pub const SET_PROPERTY_ATOMIC: u64 = 16;
    pub const SET_PROPERTY_ATOMIC_COPY: u64 = 17;
    pub const COPY_WEAK: u64 = 18;
    pub const DESTROY_WEAK: u64 = 19;
    pub const INIT_WEAK: u64 = 20;
    pub const LOAD_WEAK_RETAINED: u64 = 21;
    pub const MOVE_WEAK: u64 = 22;
    pub const GET_ASSOCIATED_OBJECT: u64 = 23;
    pub const SET_ASSOCIATED_OBJECT: u64 = 24;
    pub const SYNC_ENTER: u64 = 25;
    pub const SYNC_EXIT: u64 = 26;
    pub const GET_CLASS: u64 = 27;
    pub const LOOKUP_CLASS: u64 = 28;
    pub const GET_META_CLASS: u64 = 29;
    pub const SEL_REGISTER_NAME: u64 = 30;
    pub const SEL_GET_NAME: u64 = 31;
    pub const OBJECT_GET_CLASS: u64 = 32;
    pub const CLASS_GET_NAME: u64 = 33;
    pub const CLASS_GET_SUPERCLASS: u64 = 34;
    pub const CLASS_IS_META_CLASS: u64 = 35;
    pub const CLASS_GET_INSTANCE_SIZE: u64 = 36;
    pub const OPT_CLASS: u64 = 37;
    pub const OPT_IS_KIND_OF_CLASS: u64 = 38;
    pub const OPT_RESPONDS_TO_SELECTOR: u64 = 39;
    pub const OPT_SELF: u64 = 40;
    pub const ALLOC_WITH_ZONE: u64 = 41;
    pub const ALLOCATE_CLASS_PAIR: u64 = 42;
    pub const REGISTER_CLASS_PAIR: u64 = 43;
    pub const DISPOSE_CLASS_PAIR: u64 = 44;
    pub const CLASS_ADD_METHOD: u64 = 45;
    pub const CLASS_ADD_IVAR: u64 = 46;
    pub const CLASS_ADD_PROTOCOL: u64 = 47;
    pub const CLASS_GET_INSTANCE_METHOD: u64 = 48;
    pub const CLASS_GET_CLASS_METHOD: u64 = 49;
    pub const METHOD_EXCHANGE_IMPLEMENTATIONS: u64 = 50;
    pub const METHOD_GET_IMPLEMENTATION: u64 = 51;
    pub const METHOD_SET_IMPLEMENTATION: u64 = 52;
    pub const METHOD_GET_NAME: u64 = 53;
    pub const METHOD_GET_TYPE_ENCODING: u64 = 54;
    pub const SEL_IS_EQUAL: u64 = 55;
    pub const GET_PROTOCOL: u64 = 56;
    pub const ALLOCATE_PROTOCOL: u64 = 57;
    pub const REGISTER_PROTOCOL: u64 = 58;
    pub const PROTOCOL_ADD_METHOD_DESC: u64 = 59;
    pub const PROTOCOL_ADD_PROTOCOL: u64 = 60;
    pub const CLASS_CONFORMS_TO_PROTOCOL: u64 = 61;
    pub const CLASS_GET_INSTANCE_VARIABLE: u64 = 62;
    pub const IVAR_GET_OFFSET: u64 = 63;
    pub const IVAR_GET_NAME: u64 = 64;
    pub const IVAR_GET_TYPE_ENCODING: u64 = 65;
    pub const READ_CLASS_PAIR: u64 = 66;
    pub const REALIZE_CLASS_FROM_SWIFT: u64 = 67;
    pub const ADD_LOAD_IMAGE_FUNC: u64 = 68;
    pub const CONSTRUCT_INSTANCE: u64 = 69;
    pub const DESTRUCT_INSTANCE: u64 = 70;
    pub const SET_HOOK: u64 = 71;
    pub const CLASS_RESPONDS_TO_SELECTOR: u64 = 72;
    pub const OBJECT_GET_CLASS_NAME: u64 = 73;
    pub const CREATE_INSTANCE: u64 = 74;
    pub const COPY_IVAR_LIST: u64 = 75;
    pub const GET_METHOD_IMPLEMENTATION: u64 = 76;
    pub const SET_SUPERCLASS: u64 = 77;
    pub const OBJECT_SET_CLASS: u64 = 78;
    pub const OBJECT_DISPOSE: u64 = 79;
    pub const STORE_WEAK: u64 = 80;
    pub const PROTOCOL_CONFORMS: u64 = 81;
    pub const PROTOCOL_GET_NAME: u64 = 82;
    pub const RELEASE_X19: u64 = 83;
    pub const RELEASE_X20: u64 = 84;
    pub const RELEASE_X21: u64 = 85;
    pub const RELEASE_X28: u64 = 86;
    pub const COPY_METHOD_LIST: u64 = 87;
    pub const COUNT: u64 = 88;
}

/// Map an imported symbol to its direct stub, for the msgSend
/// family and the ObjC runtime functions. C functions are mapped
/// by the caller (see `kind::C_FN`).
pub fn stub_for_symbol(name: &str) -> Option<(u64, u64)> {
    use runtime_fn as rf;
    let mapped = match name {
        "_objc_msgSend" => (kind::MSGSEND, 0),
        "_objc_msgSend_stret" => (kind::MSGSEND_STRET, 0),
        "_objc_msgSendSuper" => (kind::MSGSEND_SUPER, 0),
        "_objc_msgSendSuper_stret" => (kind::MSGSEND_SUPER_STRET, 0),
        "_objc_msgSendSuper2" => (kind::MSGSEND_SUPER2, 0),
        "_objc_msgSendSuper2_stret" => (kind::MSGSEND_SUPER2_STRET, 0),
        "_objc_retain" => (kind::RUNTIME_FN, rf::RETAIN),
        "_objc_release" => (kind::RUNTIME_FN, rf::RELEASE),
        "_objc_autorelease" => (kind::RUNTIME_FN, rf::AUTORELEASE),
        "_objc_retainAutorelease" => (kind::RUNTIME_FN, rf::RETAIN_AUTORELEASE),
        "_objc_retainAutoreleasedReturnValue" => {
            (kind::RUNTIME_FN, rf::RETAIN_AUTORELEASED_RETURN_VALUE)
        }
        "_objc_retainAutoreleaseReturnValue" => {
            (kind::RUNTIME_FN, rf::RETAIN_AUTORELEASED_RETURN_VALUE)
        }
        "_objc_autoreleaseReturnValue" => (kind::RUNTIME_FN, rf::AUTORELEASE_RETURN_VALUE),
        "_objc_unsafeClaimAutoreleasedReturnValue" => {
            (kind::RUNTIME_FN, rf::UNSAFE_CLAIM_AUTORELEASED_RETURN_VALUE)
        }
        "_objc_storeStrong" => (kind::RUNTIME_FN, rf::STORE_STRONG),
        "_objc_alloc" => (kind::RUNTIME_FN, rf::ALLOC),
        "_objc_alloc_init" => (kind::RUNTIME_FN, rf::ALLOC_INIT),
        // ARC's direct calls: objc_opt_new is alloc+init.
        "_objc_opt_new" => (kind::RUNTIME_FN, rf::ALLOC_INIT),
        "_objc_opt_class" => (kind::RUNTIME_FN, rf::OPT_CLASS),
        "_objc_opt_isKindOfClass" => (kind::RUNTIME_FN, rf::OPT_IS_KIND_OF_CLASS),
        "_objc_opt_respondsToSelector" => {
            (kind::RUNTIME_FN, rf::OPT_RESPONDS_TO_SELECTOR)
        }
        "_objc_opt_self" => (kind::RUNTIME_FN, rf::OPT_SELF),
        "_objc_allocWithZone" => (kind::RUNTIME_FN, rf::ALLOC_WITH_ZONE),
        "_objc_autoreleasePoolPush" => (kind::RUNTIME_FN, rf::AUTORELEASE_POOL_PUSH),
        "_objc_autoreleasePoolPop" => (kind::RUNTIME_FN, rf::AUTORELEASE_POOL_POP),
        "_objc_enumerationMutation" => (kind::RUNTIME_FN, rf::ENUMERATION_MUTATION),
        "_objc_retainBlock" => (kind::RUNTIME_FN, rf::RETAIN_BLOCK),
        "_objc_setProperty_nonatomic" => (kind::RUNTIME_FN, rf::SET_PROPERTY_NONATOMIC),
        "_objc_setProperty_nonatomic_copy" => {
            (kind::RUNTIME_FN, rf::SET_PROPERTY_NONATOMIC_COPY)
        }
        "_objc_setProperty_atomic" => (kind::RUNTIME_FN, rf::SET_PROPERTY_ATOMIC),
        "_objc_setProperty_atomic_copy" => (kind::RUNTIME_FN, rf::SET_PROPERTY_ATOMIC_COPY),
        "_objc_copyWeak" => (kind::RUNTIME_FN, rf::COPY_WEAK),
        "_objc_destroyWeak" => (kind::RUNTIME_FN, rf::DESTROY_WEAK),
        "_objc_initWeak" => (kind::RUNTIME_FN, rf::INIT_WEAK),
        "_objc_loadWeakRetained" => (kind::RUNTIME_FN, rf::LOAD_WEAK_RETAINED),
        "_objc_moveWeak" => (kind::RUNTIME_FN, rf::MOVE_WEAK),
        "_objc_getAssociatedObject" => (kind::RUNTIME_FN, rf::GET_ASSOCIATED_OBJECT),
        "_objc_setAssociatedObject" => (kind::RUNTIME_FN, rf::SET_ASSOCIATED_OBJECT),
        "_objc_sync_enter" => (kind::RUNTIME_FN, rf::SYNC_ENTER),
        "_objc_sync_exit" => (kind::RUNTIME_FN, rf::SYNC_EXIT),
        "_objc_getClass" => (kind::RUNTIME_FN, rf::GET_CLASS),
        "_objc_lookUpClass" => (kind::RUNTIME_FN, rf::LOOKUP_CLASS),
        "_objc_getMetaClass" => (kind::RUNTIME_FN, rf::GET_META_CLASS),
        "_sel_registerName" => (kind::RUNTIME_FN, rf::SEL_REGISTER_NAME),
        "_sel_getName" => (kind::RUNTIME_FN, rf::SEL_GET_NAME),
        "_object_getClass" => (kind::RUNTIME_FN, rf::OBJECT_GET_CLASS),
        "_class_getName" => (kind::RUNTIME_FN, rf::CLASS_GET_NAME),
        "_class_getSuperclass" => (kind::RUNTIME_FN, rf::CLASS_GET_SUPERCLASS),
        "_class_isMetaClass" => (kind::RUNTIME_FN, rf::CLASS_IS_META_CLASS),
        "_class_getInstanceSize" => (kind::RUNTIME_FN, rf::CLASS_GET_INSTANCE_SIZE),
        "_objc_allocateClassPair" => (kind::RUNTIME_FN, rf::ALLOCATE_CLASS_PAIR),
        "_objc_registerClassPair" => (kind::RUNTIME_FN, rf::REGISTER_CLASS_PAIR),
        "_objc_disposeClassPair" => (kind::RUNTIME_FN, rf::DISPOSE_CLASS_PAIR),
        "_class_addMethod" => (kind::RUNTIME_FN, rf::CLASS_ADD_METHOD),
        "_class_addIvar" => (kind::RUNTIME_FN, rf::CLASS_ADD_IVAR),
        "_class_addProtocol" => (kind::RUNTIME_FN, rf::CLASS_ADD_PROTOCOL),
        "_class_getInstanceMethod" => (kind::RUNTIME_FN, rf::CLASS_GET_INSTANCE_METHOD),
        "_class_getClassMethod" => (kind::RUNTIME_FN, rf::CLASS_GET_CLASS_METHOD),
        "_method_exchangeImplementations" => {
            (kind::RUNTIME_FN, rf::METHOD_EXCHANGE_IMPLEMENTATIONS)
        }
        "_method_getImplementation" => (kind::RUNTIME_FN, rf::METHOD_GET_IMPLEMENTATION),
        "_method_setImplementation" => (kind::RUNTIME_FN, rf::METHOD_SET_IMPLEMENTATION),
        "_method_getName" => (kind::RUNTIME_FN, rf::METHOD_GET_NAME),
        "_method_getTypeEncoding" => (kind::RUNTIME_FN, rf::METHOD_GET_TYPE_ENCODING),
        "_sel_isEqual" => (kind::RUNTIME_FN, rf::SEL_IS_EQUAL),
        "_objc_getProtocol" => (kind::RUNTIME_FN, rf::GET_PROTOCOL),
        "_objc_allocateProtocol" => (kind::RUNTIME_FN, rf::ALLOCATE_PROTOCOL),
        "_objc_registerProtocol" => (kind::RUNTIME_FN, rf::REGISTER_PROTOCOL),
        "_protocol_addMethodDescription" => (kind::RUNTIME_FN, rf::PROTOCOL_ADD_METHOD_DESC),
        "_protocol_addProtocol" => (kind::RUNTIME_FN, rf::PROTOCOL_ADD_PROTOCOL),
        "_class_conformsToProtocol" => (kind::RUNTIME_FN, rf::CLASS_CONFORMS_TO_PROTOCOL),
        "_class_getInstanceVariable" => (kind::RUNTIME_FN, rf::CLASS_GET_INSTANCE_VARIABLE),
        "_ivar_getOffset" => (kind::RUNTIME_FN, rf::IVAR_GET_OFFSET),
        "_ivar_getName" => (kind::RUNTIME_FN, rf::IVAR_GET_NAME),
        "_ivar_getTypeEncoding" => (kind::RUNTIME_FN, rf::IVAR_GET_TYPE_ENCODING),
        "_objc_readClassPair" => (kind::RUNTIME_FN, rf::READ_CLASS_PAIR),
        "__objc_realizeClassFromSwift" => (kind::RUNTIME_FN, rf::REALIZE_CLASS_FROM_SWIFT),
        "_objc_addLoadImageFunc" => (kind::RUNTIME_FN, rf::ADD_LOAD_IMAGE_FUNC),
        "_objc_constructInstance" => (kind::RUNTIME_FN, rf::CONSTRUCT_INSTANCE),
        "_objc_destructInstance" => (kind::RUNTIME_FN, rf::DESTRUCT_INSTANCE),
        "_objc_setHook_getClass"
        | "_objc_setHook_getImageName"
        | "_objc_setHook_lazyClassNamer" => (kind::RUNTIME_FN, rf::SET_HOOK),
        "_class_respondsToSelector" => (kind::RUNTIME_FN, rf::CLASS_RESPONDS_TO_SELECTOR),
        "_object_getClassName" => (kind::RUNTIME_FN, rf::OBJECT_GET_CLASS_NAME),
        "_class_createInstance" => (kind::RUNTIME_FN, rf::CREATE_INSTANCE),
        "_class_copyIvarList" => (kind::RUNTIME_FN, rf::COPY_IVAR_LIST),
        "_class_getMethodImplementation" => (kind::RUNTIME_FN, rf::GET_METHOD_IMPLEMENTATION),
        "_class_setSuperclass" => (kind::RUNTIME_FN, rf::SET_SUPERCLASS),
        "_object_setClass" => (kind::RUNTIME_FN, rf::OBJECT_SET_CLASS),
        "_object_dispose" => (kind::RUNTIME_FN, rf::OBJECT_DISPOSE),
        "_objc_storeWeak" => (kind::RUNTIME_FN, rf::STORE_WEAK),
        "_protocol_conformsToProtocol" => (kind::RUNTIME_FN, rf::PROTOCOL_CONFORMS),
        "_protocol_getName" => (kind::RUNTIME_FN, rf::PROTOCOL_GET_NAME),
        "_objc_release_x19" => (kind::RUNTIME_FN, rf::RELEASE_X19),
        "_objc_release_x20" => (kind::RUNTIME_FN, rf::RELEASE_X20),
        "_objc_release_x21" => (kind::RUNTIME_FN, rf::RELEASE_X21),
        "_objc_release_x28" => (kind::RUNTIME_FN, rf::RELEASE_X28),
        "_class_copyMethodList" => (kind::RUNTIME_FN, rf::COPY_METHOD_LIST),
        _ => return None,
    };
    Some(mapped)
}

// --- instruction encoders (verified against the NDK assembler) ---

fn enc_sub_sp_imm(imm: u32) -> u32 {
    0xd100_0000 | (imm << 10) | (31 << 5) | 31
}
fn enc_add_sp_imm(imm: u32) -> u32 {
    0x9100_0000 | (imm << 10) | (31 << 5) | 31
}
fn enc_add_imm(rd: u32, rn: u32, imm: u32) -> u32 {
    0x9100_0000 | (imm << 10) | (rn << 5) | rd
}
fn enc_stp_x(rt: u32, rt2: u32, rn: u32, byte_off: i32) -> u32 {
    0xa900_0000 | (((byte_off / 8) as u32 & 0x7f) << 15) | (rt2 << 10) | (rn << 5) | rt
}
fn enc_ldp_x(rt: u32, rt2: u32, rn: u32, byte_off: i32) -> u32 {
    0xa940_0000 | (((byte_off / 8) as u32 & 0x7f) << 15) | (rt2 << 10) | (rn << 5) | rt
}
fn enc_stp_q(rt: u32, rt2: u32, rn: u32, byte_off: i32) -> u32 {
    0xad00_0000 | (((byte_off / 16) as u32 & 0x7f) << 15) | (rt2 << 10) | (rn << 5) | rt
}
fn enc_ldp_q(rt: u32, rt2: u32, rn: u32, byte_off: i32) -> u32 {
    0xad40_0000 | (((byte_off / 16) as u32 & 0x7f) << 15) | (rt2 << 10) | (rn << 5) | rt
}
fn enc_str_u64(rt: u32, rn: u32, byte_off: u32) -> u32 {
    0xf900_0000 | ((byte_off / 8) << 10) | (rn << 5) | rt
}
fn enc_ldr_u64(rt: u32, rn: u32, byte_off: u32) -> u32 {
    0xf940_0000 | ((byte_off / 8) << 10) | (rn << 5) | rt
}
fn enc_ldr_literal(rt: u32, byte_off: i32) -> u32 {
    0x5800_0000 | (((byte_off / 4) as u32 & 0x7ffff) << 5) | rt
}
fn enc_blr(rn: u32) -> u32 {
    0xd63f_0000 | (rn << 5)
}
/// `xpaci rd`: strip PAC from a code pointer before a raw
/// branch through it (FEAT_PAuth 1-source encoding).
fn enc_xpaci(rd: u32) -> u32 {
    0xdac1_43e0 | rd
}

/// Entry shim words: saves the trampoline return label,
/// calls the guest entry address from the shim slot, then
/// restores and returns. The literal pool (the shim slot
/// address) sits after the 9 words, at byte 36; both
/// `ldr` literals target it. Word 3 strips PAC from the
/// entry address when the CPU has FEAT_PAuth; without it
/// `xpaci` is UNALLOCATED (SIGILL), so the word is a NOP
/// and the address is already canonical (host entries are
/// embedded stripped, guest entries pass the boundary
/// strip).
fn entry_shim_words() -> [u32; 9] {
    entry_shim_words_with(guest_memory::pac::pauth_available())
}

fn entry_shim_words_with(pauth: bool) -> [u32; 9] {
    [
        enc_ldr_literal(16, 36),
        enc_str_u64(30, 16, 8),
        enc_ldr_u64(16, 16, 0),
        if pauth { enc_xpaci(16) } else { enc_nop() },
        enc_blr(16),
        // Word 5 sits at byte 20; pool at byte 36.
        enc_ldr_literal(16, 16),
        enc_ldr_u64(30, 16, 8),
        enc_ret(),
        enc_nop(),
    ]
}

/// Sign an IMP for hand-out to guest code: sign
/// unauthenticated with IA and diversifier 0, so a guest
/// indirect call through it authenticates under the process
/// keys. Null stays null.
fn sign_imp(imp: u64) -> u64 {
    if imp == 0 {
        0
    } else {
        guest_memory::pac::sign_unauthenticated(imp, guest_memory::pac::KEY_IA, 0)
    }
}
fn enc_ret() -> u32 {
    0xd65f_03c0
}
fn enc_nop() -> u32 {
    0xd503_201f
}

/// Gate record exchanged between a direct stub and the host entry.
/// Layout is fixed; the stub addresses fields by byte offset.
#[repr(C)]
pub struct DirectGate {
    pub kind: u64,      // 0
    pub index: u64,     // 8
    pub x: [u64; 9],    // 16..88 (x0-x8)
    pub _pad: u64,      // 88
    pub v: [u128; 8],   // 96..224 (v0-v7)
    pub sp: u64,        // 224: call-time stack pointer
    pub lr: u64,        // 232: return address (host may redirect)
}

/// Stub frame size: gate (240) + saved callee-saved registers
/// (96) + saved x9-x15 (56), padded to a 16-byte multiple so
/// the gate pointer (the frame base) stays 16-aligned for the
/// gate's u128 vector fields. A 392-byte frame left the gate
/// 8-mod-16, which is UB for `&mut DirectGate` and corrupted
/// host results in release builds.
const STUB_FRAME: u32 = 400;
/// Bytes per stub slot: 61 instructions + 24 pool = 268,
/// rounded up to a 16-byte slot.
const STUB_SLOT: usize = 272;
/// C-function stub slots pre-emitted for the caller's table.
/// 1536 since the network-egress slice: the libSystem table
/// filled 396..=989 and the socket family sits at 1024..=1053,
/// past the QuartzCore/nib/media/metal/swift_once slots.
pub const C_FN_SLOTS: u64 = 1536;
/// Bulk-trap stub slots pre-emitted for unimplemented imports.
/// Each slot is assigned to one symbol name at bind time.
pub const BULK_SLOTS: u64 = 512;
pub const HOST_BLOCK_SLOTS: u64 = 64;

/// Guest synchronization fast paths (round 38, lunaria shape).
///
/// Five `kind::C_FN` entries whose already-initialized case is
/// decidable from the guest control word alone get a small
/// guest stub in front of their normal direct stub. The fast
/// stub acquire-loads the control word (`ldar`/`ldarb`); the
/// done state returns 0 in guest code without a host trap,
/// and every other state branches to the normal stub, which
/// runs the host handler exactly as before. First-init and
/// contended cases therefore serialize through the host path
/// unchanged; guard release/abort have no fast stub.
///
/// The indices and done values mirror the host handlers in
/// `crates/android-bridge/src/guest_libsystem.rs`
/// (`libsys_fn`); a host test there pins the two tables
/// together. Done values, as written by the host handlers:
/// guard byte nonzero, pthread word 1, dispatch and swift
/// words -1, C++ flag nonzero. A null control pointer takes
/// the host path (the host handler tolerates it). Control
/// words are naturally aligned by their C types, which the
/// acquire loads require.
pub mod once_fastpath {
    /// `___cxa_guard_acquire`: done when the guard byte is
    /// nonzero; the fast return is 0 (do not initialize).
    pub const CXA_GUARD_ACQUIRE: u64 = 463;
    /// `_pthread_once`: done when the predicate word is 1,
    /// the value the host writes after the initializer ran.
    /// The host `once_done`/`once_running` sets stay the
    /// authority for every other word value.
    pub const PTHREAD_ONCE: u64 = 504;
    /// `_dispatch_once_f`: done when the predicate is -1.
    pub const DISPATCH_ONCE_F: u64 = 717;
    /// `std::__call_once`: done when the flag is nonzero.
    pub const CXX_CALL_ONCE: u64 = 974;
    /// `_swift_once`: done when the token is -1. Any other
    /// nonzero token (an in-progress marker) takes the host
    /// path.
    pub const SWIFT_ONCE: u64 = 1023;
}

/// How a fast stub tests its control word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FastpathTest {
    /// `ldarb w9, [x0]`; done when the byte is nonzero.
    GuardByte,
    /// `ldar x9, [x0]`; done when the word equals 1.
    WordEqOne,
    /// `ldar x9, [x0]`; done when the word equals -1.
    WordEqMinusOne,
    /// `ldar x9, [x0]`; done when the word is nonzero.
    WordNonZero,
}

/// Fast-stub table: C_FN index -> control-word test, in
/// fast-stub slot order.
const ONCE_FASTPATHS: [(u64, FastpathTest); 5] = [
    (once_fastpath::CXA_GUARD_ACQUIRE, FastpathTest::GuardByte),
    (once_fastpath::PTHREAD_ONCE, FastpathTest::WordEqOne),
    (once_fastpath::DISPATCH_ONCE_F, FastpathTest::WordEqMinusOne),
    (once_fastpath::CXX_CALL_ONCE, FastpathTest::WordNonZero),
    (once_fastpath::SWIFT_ONCE, FastpathTest::WordEqMinusOne),
];
/// Bytes per fast stub slot: 7 instructions + padding.
const FASTPATH_SLOT: usize = 64;
/// Byte offset of the slow-path branch inside a fast stub.
const FASTPATH_SLOW_OFF: i32 = 24;

/// Slot position of `index` in the fast-stub table.
fn fastpath_position(index: u64) -> Option<usize> {
    ONCE_FASTPATHS.iter().position(|(i, _)| *i == index)
}

/// Number of normal stub slots before the fast stubs.
fn normal_stub_slots() -> usize {
    6 + runtime_fn::COUNT as usize
        + C_FN_SLOTS as usize
        + BULK_SLOTS as usize
        + HOST_BLOCK_SLOTS as usize
}

/// Byte offset of the fast-stub region in the stub mapping.
fn fastpath_base_offset() -> usize {
    normal_stub_slots() * STUB_SLOT
}

/// Byte offset of the normal stub slot for (kind, index).
fn normal_stub_offset(stub_kind: u64, index: u64) -> usize {
    let slot = match stub_kind {
        kind::MSGSEND => 0,
        kind::MSGSEND_STRET => 1,
        kind::MSGSEND_SUPER => 2,
        kind::MSGSEND_SUPER_STRET => 3,
        kind::MSGSEND_SUPER2 => 4,
        kind::MSGSEND_SUPER2_STRET => 5,
        kind::RUNTIME_FN => 6 + index as usize,
        kind::C_FN => 6 + runtime_fn::COUNT as usize + index as usize,
        kind::BULK_TRAP => {
            6 + runtime_fn::COUNT as usize + C_FN_SLOTS as usize + index as usize
        }
        kind::HOST_BLOCK => {
            6 + runtime_fn::COUNT as usize
                + C_FN_SLOTS as usize
                + BULK_SLOTS as usize
                + index as usize
        }
        _ => 0,
    };
    slot * STUB_SLOT
}

fn enc_cbz_x(rt: u32, byte_off: i32) -> u32 {
    0xb400_0000 | (((byte_off / 4) as u32 & 0x7_ffff) << 5) | rt
}
fn enc_cbz_w(rt: u32, byte_off: i32) -> u32 {
    0x3400_0000 | (((byte_off / 4) as u32 & 0x7_ffff) << 5) | rt
}
fn enc_ldar_x(rt: u32, rn: u32) -> u32 {
    0xc8df_fc00 | (rn << 5) | rt
}
fn enc_ldarb_w(rt: u32, rn: u32) -> u32 {
    0x08df_fc00 | (rn << 5) | rt
}
fn enc_cmp_imm_x(rn: u32, imm: u32) -> u32 {
    0xf100_0000 | (imm << 10) | (rn << 5) | 31
}
fn enc_cmn_imm_x(rn: u32, imm: u32) -> u32 {
    0xb100_0000 | (imm << 10) | (rn << 5) | 31
}
fn enc_b_cond(cond: u32, byte_off: i32) -> u32 {
    0x5400_0000 | (((byte_off / 4) as u32 & 0x7_ffff) << 5) | cond
}
fn enc_b(byte_off: i32) -> u32 {
    0x1400_0000 | ((byte_off / 4) as u32 & 0x3ff_ffff)
}
fn enc_movz_x(rd: u32, imm: u32) -> u32 {
    0xd280_0000 | (imm << 5) | rd
}

/// Emit one synchronization fast stub. `slow_target_off` is
/// the byte offset of the normal stub slot from this slot's
/// first instruction; the slow path tail-branches there with
/// x0-x8, the stack pointer, and the link register intact,
/// so the normal stub sees the original call. Only x9 (a
/// caller-saved temporary) is clobbered on either path; the
/// done path sets x0 to 0 and returns.
fn emit_once_fastpath_stub(test: FastpathTest, slow_target_off: i32) -> [u8; FASTPATH_SLOT] {
    let slow = FASTPATH_SLOW_OFF;
    let words: [u32; 7] = [
        // A null control pointer is the host handler's to
        // tolerate, not a load to fault on.
        enc_cbz_x(0, slow),
        match test {
            FastpathTest::GuardByte => enc_ldarb_w(9, 0),
            _ => enc_ldar_x(9, 0),
        },
        match test {
            FastpathTest::GuardByte => enc_cbz_w(9, slow - 8),
            FastpathTest::WordNonZero => enc_cbz_x(9, slow - 8),
            FastpathTest::WordEqOne => enc_cmp_imm_x(9, 1),
            FastpathTest::WordEqMinusOne => enc_cmn_imm_x(9, 1),
        },
        match test {
            FastpathTest::WordEqOne | FastpathTest::WordEqMinusOne => {
                enc_b_cond(1, slow - 12) // b.ne slow
            }
            _ => enc_nop(),
        },
        enc_movz_x(0, 0),
        enc_ret(),
        enc_b(slow_target_off - slow),
    ];
    let mut out = [0u8; FASTPATH_SLOT];
    for (i, w) in words.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    for i in words.len()..FASTPATH_SLOT / 4 {
        out[i * 4..i * 4 + 4].copy_from_slice(&enc_nop().to_le_bytes());
    }
    out
}

/// Emit one direct stub. `host_fn` is the address of
/// `hle_direct_entry`.
fn emit_direct_stub(kind: u64, index: u64, host_fn: u64) -> [u8; STUB_SLOT] {
    emit_direct_stub_with(kind, index, host_fn, guest_memory::pac::pauth_available())
}

fn emit_direct_stub_with(kind: u64, index: u64, host_fn: u64, pauth: bool) -> [u8; STUB_SLOT] {
    let mut words: Vec<u32> = Vec::with_capacity(60);
    words.push(enc_sub_sp_imm(STUB_FRAME));
    for i in 0..5u32 {
        words.push(enc_stp_x(19 + i * 2, 20 + i * 2, 31, 240 + (i * 16) as i32));
    }
    words.push(enc_stp_x(29, 30, 31, 320));
    // Save x9-x15 too: ___chkstk_darwin preserves every
    // register, and alloca sequences keep the aligned size
    // in x12 across probe calls.
    for i in 0..3u32 {
        words.push(enc_stp_x(9 + i * 2, 10 + i * 2, 31, 336 + (i * 16) as i32));
    }
    words.push(enc_str_u64(15, 31, 384));
    for i in 0..9u32 {
        words.push(enc_str_u64(i, 31, 16 + i * 8));
    }
    for i in 0..4u32 {
        words.push(enc_stp_q(i * 2, i * 2 + 1, 31, 96 + (i * 32) as i32));
    }
    words.push(enc_add_imm(9, 31, STUB_FRAME));
    words.push(enc_str_u64(9, 31, 224));
    words.push(enc_str_u64(30, 31, 232));
    // Pool sits after 61 instructions = byte 244.
    let pool = 244i32;
    let at = |words: &Vec<u32>| (words.len() * 4) as i32;
    words.push(enc_ldr_literal(9, pool - at(&words)));
    words.push(enc_str_u64(9, 31, 0));
    words.push(enc_ldr_literal(9, pool + 8 - at(&words)));
    words.push(enc_str_u64(9, 31, 8));
    words.push(enc_add_imm(0, 31, 0)); // mov x0, sp
    words.push(enc_ldr_literal(16, pool + 16 - at(&words)));
    // The host entry address is embedded stripped; xpaci
    // keeps the raw branch safe even if a future toolchain
    // signs the function pointer it was taken from. Without
    // FEAT_PAuth xpaci SIGILLs, so the word is a NOP (the
    // embedded address is canonical either way).
    words.push(if pauth { enc_xpaci(16) } else { enc_nop() });
    words.push(enc_blr(16));
    // Restore x0-x8: x8 (the indirect-result register) must
    // survive the stub because ___chkstk_darwin callers keep
    // the alloca size in x8 across the probe call.
    for i in 0..9u32 {
        words.push(enc_ldr_u64(i, 31, 16 + i * 8));
    }
    for i in 0..4u32 {
        words.push(enc_ldp_q(i * 2, i * 2 + 1, 31, 96 + (i * 32) as i32));
    }
    for i in 0..3u32 {
        words.push(enc_ldp_x(9 + i * 2, 10 + i * 2, 31, 336 + (i * 16) as i32));
    }
    words.push(enc_ldr_u64(15, 31, 384));
    for i in 0..5u32 {
        words.push(enc_ldp_x(19 + i * 2, 20 + i * 2, 31, 240 + (i * 16) as i32));
    }
    words.push(enc_ldr_u64(29, 31, 320));
    words.push(enc_ldr_u64(30, 31, 232));
    words.push(enc_add_sp_imm(STUB_FRAME));
    words.push(enc_ret());
    debug_assert_eq!(words.len(), 61);
    let mut out = [0u8; STUB_SLOT];
    for (i, w) in words.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    out[244..252].copy_from_slice(&kind.to_le_bytes());
    out[252..260].copy_from_slice(&index.to_le_bytes());
    out[260..268].copy_from_slice(&host_fn.to_le_bytes());
    out
}

/// One registered class (HLE or guest).
#[derive(Debug, Clone)]
pub struct ClassInfo {
    pub addr: u64,
    pub metaclass_addr: u64,
    pub superclass: Option<String>,
    pub is_guest: bool,
    pub instance_size: u64,
}

/// One guest method: selector name, type encoding, and the IMP
/// address in guest memory. The type encoding drives return
/// conversion after the IMP runs (double in v0, CGRect in
/// v0-v3, NSRange in x0/x1, struct through the stret buffer).
#[derive(Debug, Clone)]
pub struct GuestMethod {
    pub name: String,
    pub types: String,
    pub imp: u64,
}

/// A guest-defined class from `__objc_classlist`, with its
/// methods parsed from the guest method lists. Dispatch routes
/// messages for these classes to the guest IMPs (R2).
#[derive(Debug, Clone)]
pub struct GuestClass {
    pub name: String,
    pub class_addr: u64,
    pub metaclass_addr: u64,
    pub superclass_name: Option<String>,
    pub instance_size: u64,
    pub instance_methods: Vec<GuestMethod>,
    pub class_methods: Vec<GuestMethod>,
}

/// Merge category methods into a method list: a category
/// method replaces an existing method with the same selector.
fn merge_methods(list: &mut Vec<GuestMethod>, additions: Vec<GuestMethod>) {
    for addition in additions {
        if let Some(existing) = list.iter_mut().find(|m| m.name == addition.name) {
            *existing = addition;
        } else {
            list.push(addition);
        }
    }
}

/// What a message receiver resolved to.
#[derive(Debug, Clone)]
pub enum ResolvedReceiver {
    /// A class object (message is a class method).
    Class { name: String, addr: u64 },
    /// An HLE object: host handle `handle` of class `class`.
    Object { class: String, handle: u64, addr: u64 },
    /// A guest object allocated in the guest-object region.
    GuestObject { class: String, addr: u64 },
    /// A CF constant string struct in guest memory.
    CFString { addr: u64 },
}

/// Shared state for the direct bridge: stub and data regions, the
/// class table, object tables, and the runtime-fn bookkeeping
/// (refcounts, weak slots, associated objects, autorelease pools).
pub struct BridgeCore {
    // Region mappings are held for their lifetime; access goes
    // through the resolver ranges.
    #[allow(dead_code)]
    stubs: RealMapping,
    stub_base: u64,
    #[allow(dead_code)]
    data: RealMapping,
    data_base: u64,
    data_next: usize,
    #[allow(dead_code)]
    objects: RealMapping,
    object_base: u64,
    object_next: usize,
    #[allow(dead_code)]
    guest_objects: RealMapping,
    guest_object_base: u64,
    guest_object_next: usize,
    #[allow(dead_code)]
    callback_stack: RealMapping,
    callback_top: u64,
    callback_sp: u64,
    shim_addr: u64,
    shim_slot: u64,
    /// Resolver ranges (guest, host, len) for image memory the
    /// launch code materialized; core regions are added at setup.
    ranges: Vec<(u64, u64, u64)>,
    /// Last range `resolve_span` matched: (guest, host, len).
    /// Reads cluster in one image at a time (a method list, a
    /// selector string, a stack frame), so the cached range
    /// answers most resolves without the linear scan.
    last_span: std::cell::Cell<Option<(u64, u64, u64)>>,
    /// Guest spans the host may write (image segments mapped
    /// writable plus the host regions). Writes outside these
    /// spans fail instead of faulting on a read-only mapping.
    writable_ranges: Vec<(u64, u64)>,
    /// Last writable span `writable_room` matched.
    last_writable: std::cell::Cell<Option<(u64, u64)>>,
    classes: HashMap<String, ClassInfo>,
    class_by_addr: HashMap<u64, String>,
    metaclass_addrs: HashSet<u64>,
    guest_classes: HashMap<String, GuestClass>,
    /// Category methods merged per target class name:
    /// (instance methods, class methods). Categories on guest
    /// classes merge into the guest class itself; categories on
    /// HLE classes land here and win over HLE dispatch, as in
    /// the real runtime.
    category_methods: HashMap<String, (Vec<GuestMethod>, Vec<GuestMethod>)>,
    objects_by_addr: HashMap<u64, (String, u64)>,
    objects_by_key: HashMap<(String, u64), u64>,
    guest_object_addrs: HashSet<u64>,
    refcounts: HashMap<u64, i64>,
    weak_slots: HashMap<u64, u64>,
    associated: HashMap<(u64, u64), u64>,
    pools: Vec<Vec<u64>>,
    sync_counts: HashMap<u64, u32>,
    selectors: HashMap<String, u64>,
    cfstrings: HashMap<u64, String>,
    cfstring_isa: u64,
    empty_cache: u64,
    stack_guard: u64,
    main_queue: u64,
    stack_block_isa: u64,
    global_block_isa: u64,
    malloc_block_isa: u64,
    rng_state: u64,
    /// Guest address the host redirects `lr` to on a fatal error:
    /// the entry shim's `ret`, which returns control to the host
    /// trampoline. Set by the launch code; 0 disables redirect.
    pub abort_lr: u64,
    /// Fatal error message once one occurs; the launch aborts.
    pub fatal: Option<String>,
    /// Interned class/selector names for the dispatch
    /// tallies and cache: id -> name, plus the reverse map.
    /// Dispatches repeat the same names thousands of times;
    /// tallies keyed by id avoid two String allocations per
    /// dispatch.
    intern_names: Vec<String>,
    intern_ids: HashMap<String, u32>,
    /// SEL pointer -> interned selector id. Selector strings
    /// are immutable in guest memory (methname sections and
    /// interned copies), so the name resolves once per SEL.
    sel_cache: HashMap<u64, u32>,
    /// Every dispatch tallied: (class id, selector id,
    /// succeeded) -> count.
    pub dispatch_counts: HashMap<(u32, u32, bool), u64>,
    /// Total dispatches logged (the old dispatch-log length).
    pub dispatch_total: u64,
    /// Dispatches that executed a guest IMP, tallied by
    /// (class id, selector id). A pair present here was
    /// served by guest code, not host HLE routing; the
    /// launch report subtracts these from the dispatch
    /// tally to name the host-routed remainder.
    pub guest_imp_counts: HashMap<(u32, u32), u64>,
    /// Dispatches served by survey trap IMPs (receiver
    /// class, selector), recorded by the dispatcher when
    /// the IMP's defining class is a stub class.
    pub trap_counts: HashMap<(u32, u32), u64>,
    /// Bumped whenever the method tables change (class or
    /// category registration, class_addMethod, IMP swaps);
    /// the dispatch resolution cache keys off it.
    pub method_epoch: u64,
    /// Memoized dispatch resolutions: (start class id,
    /// selector id, is class method, bridge receiver) ->
    /// resolution, valid for `dispatch_cache_epoch`.
    pub dispatch_cache: HashMap<(u32, u32, bool, bool), CachedResolution>,
    /// Epoch the dispatch cache was built under.
    pub dispatch_cache_epoch: u64,
    /// Dispatches that found no implementation: (class, selector).
    pub unknown_dispatches: Vec<(String, String)>,
    /// Typed trap messages (stack check, stub binder, ...).
    pub traps: Vec<String>,
    /// Total stub calls handled.
    pub calls: u64,
    /// Guest IMP calls executed through dispatch (R2).
    pub guest_imp_calls: u64,
    /// Bulk-trap slot assignments: slot index to symbol name.
    bulk_stub_names: Vec<String>,
    host_block_calls: Vec<(u64, [u64; 4])>,
    next_host_block: u64,
    /// Bulk-trap hits by symbol name: the worklist for real
    /// implementations, ordered by actual use.
    pub bulk_trap_hits: HashMap<String, u64>,
    /// Zeroed data slots for bulk-bound data constants, by
    /// symbol name. A data import must read as zeros, never
    /// as stub code bytes.
    bulk_data_slots: HashMap<String, u64>,
    /// Guest heap region backing the libSystem malloc bridge.
    #[allow(dead_code)]
    heap: RealMapping,
    /// Base address of the guest heap region.
    pub heap_base: u64,
    /// Registered protocols by name: name to protocol struct
    /// address (guest image structs and fabricated ones).
    protocols: HashMap<String, u64>,
    /// Protocol struct address to name (reverse of
    /// `protocols`, plus unregistered fabricated protocols).
    protocol_names: HashMap<u64, String>,
    /// Protocols each class adopts, by class name (from ro
    /// baseProtocols and class_addProtocol).
    class_protocols: HashMap<String, HashSet<String>>,
    /// Protocol inheritance: protocol name to adopted
    /// protocol names.
    protocol_parents: HashMap<String, Vec<String>>,
    /// Method-description records for fabricated protocols:
    /// protocol name to (selector, types, required, instance).
    protocol_method_descs: HashMap<String, Vec<(String, String, bool, bool)>>,
    /// Method handles handed out by class_getInstanceMethod:
    /// slot address to (class, selector, is class method).
    method_slots: HashMap<u64, (String, String, bool)>,
    /// Classes created through objc_allocateClassPair.
    dynamic_classes: HashSet<String>,
    /// Ivars added through class_addIvar: class name to
    /// (ivar name, offset, size, type encoding).
    dynamic_ivars: HashMap<String, Vec<(String, u64, u64, String)>>,
    /// Ivar handles handed out by class_getInstanceVariable:
    /// slot address to (class, ivar name).
    ivar_slots: HashMap<u64, (String, String)>,
    /// Loaded images for the dyld image APIs, in dyld order
    /// (main executable first), populated by the launch code.
    pub dyld_images: Vec<DyldImageInfo>,
    /// Callbacks registered through objc_addLoadImageFunc.
    load_image_funcs: Vec<u64>,
}

/// A memoized dispatch resolution: where a (class,
/// selector) pair routes, so repeat dispatches skip the
/// superclass-chain walks. Valid until the method epoch
/// moves (see `BridgeCore::method_epoch`).
#[derive(Debug, Clone)]
pub enum CachedResolution {
    /// A guest IMP serves the pair. `stub` records that the
    /// defining class is a survey stub, for the trap census.
    GuestImp {
        imp: u64,
        types: std::rc::Rc<str>,
        stub: bool,
    },
    /// Host HLE routing at this class (interned id) serves
    /// the pair. A hint: the dispatcher re-runs that
    /// class's routing and falls back to the full walk when
    /// it no longer applies.
    HostClass(u32),
}

/// One loaded image as the dyld image APIs report it.
#[derive(Debug, Clone)]
pub struct DyldImageInfo {
    pub name: String,
    pub name_addr: u64,
    pub header: u64,
    pub slide: u64,
    /// End of the mapped span (header + image span), for
    /// dladdr / image-path-containing-address lookups.
    pub end: u64,
}

const STUB_REGION_BYTES: usize = 768 * 1024;
const DATA_REGION_BYTES: usize = 4 * 1024 * 1024;
const OBJECT_REGION_BYTES: usize = 8 * 1024 * 1024;
/// Bridge object slot stride. Guest code writes ivars
/// directly on bridge objects it treats as guest views
/// (a stub UITableView under guest UIKit), so slots carry
/// zeroed padding beyond isa+handle: ivar writes land in
/// the slot instead of corrupting the next object's isa.
const OBJECT_SLOT_BYTES: usize = 1024;
const GUEST_OBJECT_REGION_BYTES: usize = 32 * 1024 * 1024;
const CALLBACK_STACK_BYTES: usize = 16 * 1024 * 1024;
const CALLBACK_SLICE: u64 = 1024 * 1024;
/// Guest heap backing the libSystem malloc bridge. Swift
/// runtime and Foundation allocate heavily here.
const HEAP_REGION_BYTES: usize = 256 * 1024 * 1024;

impl BridgeCore {
    pub fn new() -> Result<Self, BridgeError> {
        let data = RealMapping::new_with_prot(&vec![0u8; DATA_REGION_BYTES], guest_memory::PROT_READ | guest_memory::PROT_WRITE)?;
        let data_base = data.as_ptr() as u64;
        // Entry shim: saves the trampoline return label (x30 at
        // entry) into a data slot, calls the guest entry address
        // from the slot, then restores x30 and returns. The
        // restore sequence is the abort target for fatal errors:
        // it works from any stack depth.
        //   ldr x16, pool; str x30, [x16, #8]; ldr x16, [x16]
        //   xpaci x16 (NOP without FEAT_PAuth); blr x16
        //   ldr x16, pool; ldr x30, [x16, #8]; ret   <- abort target
        //   nop; pool: .quad shim_slot
        let shim_slot = data_base;
        // The host entry address is embedded in every stub's
        // literal pool, where guest code branches through it
        // as a raw integer: strip any PAC before embedding.
        let host_fn = guest_memory::pac::strip_pac(hle_direct_entry as *const () as u64);
        let mut stub_bytes = Vec::with_capacity(STUB_REGION_BYTES);
        let mut emit = |kind: u64, index: u64| {
            stub_bytes.extend_from_slice(&emit_direct_stub(kind, index, host_fn));
        };
        emit(kind::MSGSEND, 0);
        emit(kind::MSGSEND_STRET, 0);
        emit(kind::MSGSEND_SUPER, 0);
        emit(kind::MSGSEND_SUPER_STRET, 0);
        emit(kind::MSGSEND_SUPER2, 0);
        emit(kind::MSGSEND_SUPER2_STRET, 0);
        for i in 0..runtime_fn::COUNT {
            emit(kind::RUNTIME_FN, i);
        }
        for i in 0..C_FN_SLOTS {
            emit(kind::C_FN, i);
        }
        for i in 0..BULK_SLOTS {
            emit(kind::BULK_TRAP, i);
        }
        for i in 0..HOST_BLOCK_SLOTS {
            emit(kind::HOST_BLOCK, i);
        }
        // Synchronization fast stubs sit after the normal
        // slots; each tail-branches to its normal C_FN slot
        // on the slow path.
        debug_assert_eq!(stub_bytes.len(), fastpath_base_offset());
        for (position, (index, test)) in ONCE_FASTPATHS.iter().enumerate() {
            let slot_off = fastpath_base_offset() + position * FASTPATH_SLOT;
            let slow_target_off =
                normal_stub_offset(kind::C_FN, *index) as i32 - slot_off as i32;
            stub_bytes.extend_from_slice(&emit_once_fastpath_stub(*test, slow_target_off));
        }
        let shim_addr = stub_bytes.len() as u64;
        let shim_words = entry_shim_words();
        for w in shim_words {
            stub_bytes.extend_from_slice(&w.to_le_bytes());
        }
        stub_bytes.extend_from_slice(&shim_slot.to_le_bytes());
        debug_assert!(
            stub_bytes.len() <= STUB_REGION_BYTES,
            "stub region overflow: {} > {}",
            stub_bytes.len(),
            STUB_REGION_BYTES
        );
        stub_bytes.resize(STUB_REGION_BYTES, 0);
        let stubs = RealMapping::new_with_prot(
            &stub_bytes,
            guest_memory::PROT_READ | guest_memory::PROT_EXEC,
        )?;
        let stub_base = stubs.as_ptr() as u64;
        let shim_addr = stub_base + shim_addr;
        let objects = RealMapping::new_with_prot(&vec![0u8; OBJECT_REGION_BYTES], guest_memory::PROT_READ | guest_memory::PROT_WRITE)?;
        let object_base = objects.as_ptr() as u64;
        let guest_objects = RealMapping::new_with_prot(&vec![0u8; GUEST_OBJECT_REGION_BYTES], guest_memory::PROT_READ | guest_memory::PROT_WRITE)?;
        let guest_object_base = guest_objects.as_ptr() as u64;
        let callback_stack = RealMapping::new_stack(CALLBACK_STACK_BYTES)?;
        let callback_top = callback_stack.as_ptr() as u64 + CALLBACK_STACK_BYTES as u64;
        let heap = RealMapping::new_with_prot(
            &vec![0u8; HEAP_REGION_BYTES],
            guest_memory::PROT_READ | guest_memory::PROT_WRITE,
        )?;
        let heap_base = heap.as_ptr() as u64;

        let mut core = Self {
            stubs,
            stub_base,
            data,
            data_base,
            data_next: 16,
            objects,
            object_base,
            object_next: 0,
            guest_objects,
            guest_object_base,
            guest_object_next: 0,
            callback_stack,
            callback_top,
            callback_sp: callback_top,
            shim_addr,
            shim_slot,
            ranges: Vec::new(),
            last_span: std::cell::Cell::new(None),
            writable_ranges: Vec::new(),
            last_writable: std::cell::Cell::new(None),
            classes: HashMap::new(),
            class_by_addr: HashMap::new(),
            metaclass_addrs: HashSet::new(),
            guest_classes: HashMap::new(),
            category_methods: HashMap::new(),
            objects_by_addr: HashMap::new(),
            objects_by_key: HashMap::new(),
            guest_object_addrs: HashSet::new(),
            refcounts: HashMap::new(),
            weak_slots: HashMap::new(),
            associated: HashMap::new(),
            pools: Vec::new(),
            sync_counts: HashMap::new(),
            selectors: HashMap::new(),
            cfstrings: HashMap::new(),
            cfstring_isa: 0,
            empty_cache: 0,
            stack_guard: 0,
            main_queue: 0,
            stack_block_isa: 0,
            global_block_isa: 0,
            malloc_block_isa: 0,
            rng_state: 0x9e37_79b9_7f4a_7c15,
            abort_lr: 0,
            fatal: None,
            intern_names: Vec::new(),
            intern_ids: HashMap::new(),
            sel_cache: HashMap::new(),
            dispatch_counts: HashMap::new(),
            dispatch_total: 0,
            guest_imp_counts: HashMap::new(),
            trap_counts: HashMap::new(),
            method_epoch: 0,
            dispatch_cache: HashMap::new(),
            dispatch_cache_epoch: 0,
            unknown_dispatches: Vec::new(),
            traps: Vec::new(),
            calls: 0,
            guest_imp_calls: 0,
            bulk_stub_names: Vec::new(),
            host_block_calls: Vec::new(),
            next_host_block: 0,
            bulk_trap_hits: HashMap::new(),
            bulk_data_slots: HashMap::new(),
            heap,
            heap_base,
            protocols: HashMap::new(),
            protocol_names: HashMap::new(),
            class_protocols: HashMap::new(),
            protocol_parents: HashMap::new(),
            protocol_method_descs: HashMap::new(),
            method_slots: HashMap::new(),
            dynamic_classes: HashSet::new(),
            dynamic_ivars: HashMap::new(),
            ivar_slots: HashMap::new(),
            dyld_images: Vec::new(),
            load_image_funcs: Vec::new(),
        };
        core.add_range(stub_base, stub_base, STUB_REGION_BYTES as u64);
        core.add_range(data_base, data_base, DATA_REGION_BYTES as u64);
        core.add_range(object_base, object_base, OBJECT_REGION_BYTES as u64);
        core.add_range(
            guest_object_base,
            guest_object_base,
            GUEST_OBJECT_REGION_BYTES as u64,
        );
        core.add_range(
            callback_top - CALLBACK_STACK_BYTES as u64,
            callback_top - CALLBACK_STACK_BYTES as u64,
            CALLBACK_STACK_BYTES as u64,
        );
        core.add_range(heap_base, heap_base, HEAP_REGION_BYTES as u64);
        core.add_writable_range(data_base, DATA_REGION_BYTES as u64);
        core.add_writable_range(object_base, OBJECT_REGION_BYTES as u64);
        core.add_writable_range(guest_object_base, GUEST_OBJECT_REGION_BYTES as u64);
        core.add_writable_range(
            callback_top - CALLBACK_STACK_BYTES as u64,
            CALLBACK_STACK_BYTES as u64,
        );
        core.add_writable_range(heap_base, HEAP_REGION_BYTES as u64);

        core.empty_cache = core.data_alloc(64, 8);
        core.stack_guard = core.data_alloc(8, 8);
        core.write_u64(core.stack_guard, 0x2f6e_2b1a_5c4d_3e2f);
        core.main_queue = core.data_alloc(8, 8);
        core.write_u64(core.main_queue, core.main_queue);

        core.register_hle_class("NSObject", None);
        // The CF constant string class: guest CF string structs
        // carry this address as their isa.
        core.cfstring_isa = core.register_hle_class("__NSCFConstantString", Some("NSString"));
        core.stack_block_isa = core.register_hle_class("__NSConcreteStackBlock", Some("NSObject"));
        core.global_block_isa =
            core.register_hle_class("__NSConcreteGlobalBlock", Some("NSObject"));
        core.malloc_block_isa =
            core.register_hle_class("__NSConcreteMallocBlock", Some("NSObject"));
        Ok(core)
    }

    /// Register an identity range the resolver may read and write
    /// (the materialized image segments).
    pub fn add_range(&mut self, guest: u64, host: u64, len: u64) {
        self.ranges.push((guest, host, len));
        self.last_span.set(None);
    }

    /// Mark a guest span writable for host writes.
    pub fn add_writable_range(&mut self, guest: u64, len: u64) {
        self.writable_ranges.push((guest, len));
        self.last_writable.set(None);
    }

    /// Whether `guest` can be a struct-return buffer: writable
    /// and outside every loaded image (stret buffers live on
    /// the stack or in heap objects, never in image globals;
    /// for non-stret calls x8 holds an arbitrary leftover
    /// value that must not be written through).
    pub fn is_stret_buffer(&self, guest: u64) -> bool {
        if guest == 0 || self.writable_room(guest) == 0 {
            return false;
        }
        if self.is_live(guest) {
            return false;
        }
        !self
            .dyld_images
            .iter()
            .any(|img| guest >= img.header && guest < img.end.max(img.header + 1))
    }

    /// Bytes writable at `guest` before the writable span ends
    /// (0 when the address is not writable). The address is
    /// stripped first: a guest pointer carrying PAC bits
    /// names the same writable span as its canonical form.
    pub fn writable_room(&self, guest: u64) -> usize {
        let guest = guest_memory::pac::strip_pac(guest);
        if let Some((g, len)) = self.last_writable.get() {
            if guest >= g && guest < g + len {
                return (g + len - guest) as usize;
            }
        }
        for &(g, len) in &self.writable_ranges {
            if guest >= g && guest < g + len {
                self.last_writable.set(Some((g, len)));
                return (g + len - guest) as usize;
            }
        }
        0
    }

    fn resolve(&self, guest: u64) -> Option<u64> {
        self.resolve_span(guest).map(|(host, _)| host)
    }

    /// Read `len` bytes of guest memory. Copies range by
    /// range: guest-adjacent ranges can sit in separate host
    /// mappings, so one contiguous copy could run off the
    /// end of a mapping (the Swift runtime dylibs segfaulted
    /// class registration exactly this way).
    pub fn read_bytes(&self, guest: u64, len: usize) -> Result<Vec<u8>, BridgeError> {
        let mut out = vec![0u8; len];
        let mut done = 0usize;
        while done < len {
            let at = guest + done as u64;
            let (host, room) = self
                .resolve_span(at)
                .ok_or(BridgeError::UnknownReceiver(guest))?;
            let take = room.min(len - done);
            unsafe {
                std::ptr::copy_nonoverlapping(
                    host as *const u8,
                    out.as_mut_ptr().add(done),
                    take,
                );
            }
            done += take;
        }
        Ok(out)
    }

    /// Write bytes into guest memory, range by range (see
    /// `read_bytes`).
    pub fn write_bytes(&self, guest: u64, bytes: &[u8]) -> Result<(), BridgeError> {
        if bytes.len() >= 40 && trace_enabled() {
            eprintln!("trace: write_bytes {guest:#x} len {}", bytes.len());
        }
        let mut done = 0usize;
        while done < bytes.len() {
            let at = guest + done as u64;
            let (host, room) = self
                .resolve_span(at)
                .ok_or(BridgeError::UnknownReceiver(guest))?;
            let writable = self.writable_room(at);
            if writable == 0 {
                return Err(BridgeError::InvalidState(format!(
                    "write to read-only guest memory at {at:#x}"
                )));
            }
            let take = room.min(writable).min(bytes.len() - done);
            unsafe {
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr().add(done),
                    host as *mut u8,
                    take,
                );
            }
            done += take;
        }
        Ok(())
    }

    /// Host address for `guest` plus the bytes remaining in
    /// its range. Guest addresses are stripped of PAC first:
    /// arm64e guest code and signed fixups hand the host
    /// pointers with PAC bits set, and they name the same
    /// memory as their canonical form.
    fn resolve_span(&self, guest: u64) -> Option<(u64, usize)> {
        let guest = guest_memory::pac::strip_pac(guest);
        if let Some((g, h, len)) = self.last_span.get() {
            if guest >= g && guest < g + len {
                return Some((h + (guest - g), (g + len - guest) as usize));
            }
        }
        for &(g, h, len) in &self.ranges {
            if guest >= g && guest < g + len {
                self.last_span.set(Some((g, h, len)));
                return Some((h + (guest - g), (g + len - guest) as usize));
            }
        }
        None
    }

    pub fn read_u64(&self, guest: u64) -> Result<u64, BridgeError> {
        // Fast path: the whole word sits in one range, so
        // copy it straight out of the mapping instead of
        // allocating a Vec through `read_bytes`. Words that
        // straddle a range boundary take the slow path.
        if let Some((host, room)) = self.resolve_span(guest) {
            if room >= 8 {
                let mut bytes = [0u8; 8];
                unsafe {
                    std::ptr::copy_nonoverlapping(host as *const u8, bytes.as_mut_ptr(), 8);
                }
                return Ok(u64::from_le_bytes(bytes));
            }
        }
        let bytes = self.read_bytes(guest, 8)?;
        Ok(u64::from_le_bytes(bytes.try_into().unwrap()))
    }

    /// Read a pointer-valued field from guest memory,
    /// stripped to its canonical address. Pointer fields in
    /// arm64e guest images may carry PAC (signed fixups,
    /// compiler-signed function pointers); every host use of
    /// the value as an address, map key, or comparison wants
    /// the canonical form. Non-pointer data (counts, flags,
    /// doubles) keeps `read_u64`.
    pub fn read_ptr(&self, guest: u64) -> Result<u64, BridgeError> {
        Ok(guest_memory::pac::strip_pac(self.read_u64(guest)?))
    }

    pub fn write_u64(&self, guest: u64, value: u64) {
        // Fast path: whole word in one writable range.
        if let Some((host, room)) = self.resolve_span(guest) {
            if room >= 8 && self.writable_room(guest) >= 8 {
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        value.to_le_bytes().as_ptr(),
                        host as *mut u8,
                        8,
                    );
                }
                return;
            }
        }
        let _ = self.write_bytes(guest, &value.to_le_bytes());
    }

    pub fn read_f64(&self, guest: u64) -> Result<f64, BridgeError> {
        Ok(f64::from_bits(self.read_u64(guest)?))
    }

    /// Read a NUL-terminated string from guest memory.
    /// Scans each range in place instead of copying 32-byte
    /// chunks: selector strings sit in one range, so the
    /// common case is one scan plus the returned String.
    pub fn read_cstr(&self, guest: u64) -> Result<String, BridgeError> {
        let mut bytes: Vec<u8> = Vec::new();
        let mut addr = guest;
        loop {
            let (host, room) = self
                .resolve_span(addr)
                .ok_or(BridgeError::UnknownReceiver(guest))?;
            let span = unsafe { std::slice::from_raw_parts(host as *const u8, room) };
            let take = span.iter().position(|&b| b == 0);
            match take {
                Some(end) => {
                    if bytes.is_empty() {
                        if end > 4096 {
                            return Err(BridgeError::BadSelectorString);
                        }
                        return std::str::from_utf8(&span[..end])
                            .map(|s| s.to_string())
                            .map_err(|_| BridgeError::BadSelectorString);
                    }
                    bytes.extend_from_slice(&span[..end]);
                    if bytes.len() > 4096 {
                        return Err(BridgeError::BadSelectorString);
                    }
                    return String::from_utf8(bytes)
                        .map_err(|_| BridgeError::BadSelectorString);
                }
                None => {
                    bytes.extend_from_slice(span);
                    if bytes.len() > 4096 {
                        return Err(BridgeError::BadSelectorString);
                    }
                    addr += room as u64;
                }
            }
        }
    }

    /// Allocate `size` zeroed bytes in the data region.
    pub fn data_alloc(&mut self, size: usize, align: usize) -> u64 {
        let aligned = (self.data_next + align - 1) & !(align - 1);
        self.data_next = aligned + size;
        self.data_base + aligned as u64
    }

    /// Allocate a data slot holding `bytes`.
    pub fn data_slot(&mut self, bytes: &[u8]) -> u64 {
        let addr = self.data_alloc(bytes.len(), 8);
        self.write_bytes(addr, bytes).expect("data region write");
        addr
    }

    /// Address of the stub for (kind, index). The five
    /// synchronization entries in [`once_fastpath`] resolve
    /// to their fast stub, which returns the done case in
    /// guest code and tail-branches to the normal stub
    /// otherwise.
    pub fn stub_addr(&self, stub_kind: u64, index: u64) -> u64 {
        let offset = if stub_kind == kind::C_FN {
            match fastpath_position(index) {
                Some(position) => fastpath_base_offset() + position * FASTPATH_SLOT,
                None => normal_stub_offset(stub_kind, index),
            }
        } else {
            normal_stub_offset(stub_kind, index)
        };
        // Stub addresses are handed to guest code as callable
        // pointers (GOT binds, block invokes): always the
        // stripped canonical address.
        guest_memory::pac::strip_pac(self.stub_base + offset as u64)
    }

    /// Address of the normal (host-trapping) stub for a
    /// synchronization entry, bypassing its fast stub. The
    /// fast stub's slow path branches here; tests use it to
    /// count dispatches with and without the fast path.
    pub fn once_slow_stub_addr(&self, index: u64) -> u64 {
        guest_memory::pac::strip_pac(
            self.stub_base + normal_stub_offset(kind::C_FN, index) as u64,
        )
    }

    /// Guest address of the bulk-trap stub for an unimplemented
    /// import, assigning the next slot on first use. Calling
    /// the stub records a hit under `name` and returns zero.
    /// When the slots run out, extra names share slot 0 (hits
    /// then attribute to the first name); 512 slots cover any
    /// realistic import table.
    pub fn bulk_stub_addr(&mut self, name: &str) -> u64 {
        if let Some(index) = self.bulk_stub_names.iter().position(|n| n == name) {
            return self.stub_addr(kind::BULK_TRAP, index as u64);
        }
        if (self.bulk_stub_names.len() as u64) < BULK_SLOTS {
            let index = self.bulk_stub_names.len() as u64;
            self.bulk_stub_names.push(name.to_string());
            self.stub_addr(kind::BULK_TRAP, index)
        } else {
            self.stub_addr(kind::BULK_TRAP, 0)
        }
    }

    /// Symbol name assigned to a bulk-trap slot, if any.
    pub fn bulk_stub_name(&self, index: u64) -> Option<&str> {
        self.bulk_stub_names.get(index as usize).map(|s| s.as_str())
    }

    /// The address of a zeroed 64-byte data slot for a
    /// bulk-bound data constant. Stable per symbol name; the
    /// slot reads as zeros (a nil/empty constant) until a
    /// real value is implemented.
    pub fn bulk_data_addr(&mut self, name: &str) -> u64 {
        if let Some(addr) = self.bulk_data_slots.get(name) {
            return *addr;
        }
        let addr = self.data_alloc(64, 8);
        self.bulk_data_slots.insert(name.to_string(), addr);
        addr
    }

    /// Point the entry shim at `target` and return
    /// (shim address, abort address). The launch code enters
    /// the guest at the shim address; fatal errors redirect the
    /// stub return to the abort address, which restores the
    /// trampoline return label and returns control to the host
    /// with the fatal code in x0.
    pub fn entry_shim(&mut self, target: u64) -> (u64, u64) {
        // The shim branches through this slot raw; store the
        // canonical target.
        self.write_u64(self.shim_slot, guest_memory::pac::strip_pac(target));
        self.abort_lr = self.shim_addr + 20;
        (self.shim_addr, self.shim_addr + 20)
    }

    pub fn empty_cache_addr(&self) -> u64 {
        self.empty_cache
    }
    pub fn stack_guard_addr(&self) -> u64 {
        self.stack_guard
    }
    pub fn main_queue_addr(&self) -> u64 {
        self.main_queue
    }
    pub fn cfstring_isa(&self) -> u64 {
        self.cfstring_isa
    }
    pub fn stack_block_isa(&self) -> u64 {
        self.stack_block_isa
    }
    pub fn global_block_isa(&self) -> u64 {
        self.global_block_isa
    }

    /// Next xorshift64* value (for arc4random_uniform).
    pub fn next_random(&mut self) -> u64 {
        let mut x = self.rng_state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    // --- class table ---

    /// Register an HLE class: allocate its class and metaclass
    /// structs (40 bytes each) and class_ro_t records (72 bytes)
    /// in the data region, wired the way the real runtime wires
    /// them. Returns the class struct address. Registering an
    /// existing name returns the existing address; a missing
    /// superclass is registered first (as an NSObject subclass
    /// when its own superclass is unknown).
    /// Register a class and its whole superclass chain,
    /// root first, so every class keeps its real parent
    /// instead of flattening to NSObject.
    pub fn register_hle_class_chain(
        &mut self,
        name: &str,
        superclass_of: &dyn Fn(&str) -> Option<String>,
    ) -> u64 {
        // Already registered (the common case when the whole
        // registry surface registers chain by chain): the
        // chain walk would only rediscover the same parents.
        if let Some(info) = self.classes.get(name) {
            return info.addr;
        }
        let mut chain: Vec<String> = vec![name.to_string()];
        let mut current = name.to_string();
        for _ in 0..32 {
            match superclass_of(&current) {
                Some(parent) if !chain.contains(&parent) => {
                    chain.push(parent.clone());
                    current = parent;
                }
                _ => break,
            }
        }
        let mut addr = 0;
        for (index, class) in chain.iter().rev().enumerate() {
            let parent = if index == 0 {
                None
            } else {
                Some(chain[chain.len() - index].as_str())
            };
            addr = self.register_hle_class(class, parent);
        }
        addr
    }

    pub fn register_hle_class(&mut self, name: &str, superclass: Option<&str>) -> u64 {
        if let Some(info) = self.classes.get(name) {
            return info.addr;
        }
        let superclass_addr = match superclass {
            Some(super_name) => {
                let super_super = if super_name == "NSObject" {
                    None
                } else {
                    Some("NSObject")
                };
                self.register_hle_class(super_name, super_super)
            }
            None => 0,
        };
        let superclass_meta = superclass.and_then(|n| {
            self.classes.get(n).map(|info| info.metaclass_addr)
        });
        let root_meta = self
            .classes
            .get("NSObject")
            .map(|info| info.metaclass_addr);

        // One contiguous block for metaclass, class, and both
        // class_ro_t records, written in a single copy: the
        // launch registers thousands of these, and eighteen
        // separate word writes each pay the range resolution.
        let block = self.data_alloc(224, 8);
        let metaclass_addr = block;
        let class_addr = block + 40;
        let meta_ro = block + 80;
        let class_ro = block + 152;
        let mut name_bytes = name.as_bytes().to_vec();
        name_bytes.push(0);
        let name_addr = self.data_slot(&name_bytes);

        let is_root = superclass.is_none();
        let layout_size = if name == "NSObject" { 8 } else { 16 };
        // Words: metaclass (isa, superclass, cache, vtable,
        // data), class (same), then each class_ro_t (flags |
        // instanceStart<<32, instanceSize, reserved, name,
        // rest zero).
        let mut words = [0u64; 28];
        // Metaclass: isa = root metaclass (itself for the
        // root), superclass = superclass's metaclass (the
        // root class for the root metaclass).
        words[0] = root_meta.unwrap_or(metaclass_addr);
        words[1] = if is_root {
            class_addr
        } else {
            superclass_meta.unwrap_or(0)
        };
        words[2] = self.empty_cache;
        words[4] = meta_ro;
        // Class struct: isa, superclass, cache, vtable, data.
        words[5] = metaclass_addr;
        words[6] = superclass_addr;
        words[7] = self.empty_cache;
        words[9] = class_ro;
        // Meta class_ro_t: flags 1, instanceSize 40.
        words[10] = 1 | (16u64 << 32);
        words[11] = 40;
        words[13] = name_addr;
        // Class class_ro_t: flags 2 for the root, layout size.
        words[19] = (if is_root { 2u64 } else { 0 }) | (16u64 << 32);
        words[20] = layout_size as u64;
        words[22] = name_addr;
        let mut bytes = [0u8; 224];
        for (i, word) in words.iter().enumerate() {
            bytes[i * 8..i * 8 + 8].copy_from_slice(&word.to_le_bytes());
        }
        let _ = self.write_bytes(block, &bytes);

        self.classes.insert(
            name.to_string(),
            ClassInfo {
                addr: class_addr,
                metaclass_addr,
                superclass: superclass.map(|s| s.to_string()),
                is_guest: false,
                instance_size: layout_size as u64,
            },
        );
        self.class_by_addr.insert(class_addr, name.to_string());
        self.class_by_addr.insert(metaclass_addr, name.to_string());
        self.metaclass_addrs.insert(metaclass_addr);
        self.bump_method_epoch();
        class_addr
    }

    pub fn class_object(&self, name: &str) -> Option<u64> {
        self.classes.get(name).map(|info| info.addr)
    }

    pub fn metaclass_object(&self, name: &str) -> Option<u64> {
        self.classes.get(name).map(|info| info.metaclass_addr)
    }

    /// Class name for a class or metaclass struct address.
    pub fn class_name(&self, addr: u64) -> Option<&str> {
        self.class_by_addr
            .get(&guest_memory::pac::strip_pac(addr))
            .map(|s| s.as_str())
    }

    pub fn is_metaclass(&self, addr: u64) -> bool {
        self.metaclass_addrs
            .contains(&guest_memory::pac::strip_pac(addr))
    }

    pub fn superclass_name(&self, name: &str) -> Option<&str> {
        // SwiftObject is the Swift root class: its metadata
        // superclass is null, but on device it answers the
        // NSObject protocol basics (class, hash, isEqual:,
        // ...). Report NSObject as its superclass so dispatch
        // walks reach the host basics instead of recording
        // unknown dispatches for pure Swift objects.
        if name == "_TtCs12_SwiftObject" {
            return Some("NSObject");
        }
        if let Some(superclass) = self
            .classes
            .get(name)
            .and_then(|info| info.superclass.as_deref())
        {
            return Some(superclass);
        }
        // Guest classes registered before their superclass's
        // image (Combine before libswiftCore) recorded no
        // superclass name. Resolve it live from the class
        // struct's superclass pointer.
        let info = self.classes.get(name)?;
        if !info.is_guest {
            return None;
        }
        let superclass_addr = self.read_ptr(info.addr + 8).ok()?;
        if superclass_addr == 0 {
            return None;
        }
        self.class_by_addr.get(&superclass_addr).map(|s| s.as_str())
    }

    pub fn is_guest_class(&self, name: &str) -> bool {
        self.guest_classes.contains_key(name)
    }

    pub fn guest_class(&self, name: &str) -> Option<&GuestClass> {
        self.guest_classes.get(name)
    }

    pub fn class_names(&self) -> Vec<String> {
        self.classes.keys().cloned().collect()
    }

    /// Read a class name out of a class struct's class_ro_t (works
    /// for HLE and guest structs alike).
    pub fn name_from_class_struct(&self, class_addr: u64) -> Result<String, BridgeError> {
        let data = self.read_ptr(class_addr + 32)?;
        let ro = data & !7;
        let name_ptr = self.read_ptr(ro + 24)?;
        if name_ptr != 0 {
            if let Ok(name) = self.read_cstr(name_ptr) {
                if !name.is_empty() {
                    return Ok(name);
                }
            }
        }
        // Runtime-created Swift classes (generic
        // instantiations) carry a null ro name; the name
        // lives in the nominal type descriptor the class
        // metadata points at (+0x48), as a relative pointer
        // at descriptor+8.
        self.swift_nominal_name(class_addr)
    }

    /// Name from a Swift class metadata's nominal type
    /// descriptor.
    pub fn swift_nominal_name(&self, class_addr: u64) -> Result<String, BridgeError> {
        // Class metadata layout: description at +0x40,
        // ivarDestroyer at +0x48.
        let description = self.read_ptr(class_addr + 0x40)?;
        if description == 0 {
            return Err(BridgeError::UnknownReceiver(class_addr));
        }
        let offset = self.read_u64(description + 8)? as u32 as i32 as i64;
        let name_addr = (description + 8).wrapping_add(offset as u64);
        self.read_cstr(name_addr)
    }

    // --- guest class registration ---

    /// Parse `__objc_classlist` from a materialized image and
    /// register every guest class: name, superclass, instance
    /// size, and methods from the guest method lists. Returns
    /// the number of classes registered. Categories merge
    /// through `register_guest_categories`.
    pub fn register_guest_classes(
        &mut self,
        image: &MachOImage,
        slide: u64,
    ) -> Result<usize, BridgeError> {
        let mut class_addrs: Vec<u64> = Vec::new();
        for segment in &image.segments {
            for section in &segment.sections {
                if section.name == "__objc_classlist" {
                    let count = section.size / 8;
                    for i in 0..count {
                        class_addrs.push(self.read_ptr(section.addr + slide + i * 8)?);
                    }
                }
            }
        }
        // First pass: names and metaclass addresses, so superclass
        // pointers resolve in the second pass.
        let mut pending: Vec<(u64, u64, String, u64, u64)> = Vec::new();
        for &class_addr in &class_addrs {
            let metaclass_addr = self.read_ptr(class_addr)?;
            let superclass_addr = self.read_ptr(class_addr + 8)?;
            let data = self.read_ptr(class_addr + 32)?;
            let ro = data & !7;
            let instance_size = self.read_u64(ro + 8)? & 0xffff_ffff;
            let name = self.name_from_class_struct(class_addr)?;
            if trace_enabled() {
                eprintln!("trace: class {name} @{class_addr:#x}");
            }
            self.class_by_addr.insert(class_addr, name.clone());
            self.class_by_addr.insert(metaclass_addr, name.clone());
            self.metaclass_addrs.insert(metaclass_addr);
            pending.push((class_addr, metaclass_addr, name, superclass_addr, instance_size));
        }
        // Realize classes superclass-first: ivar offsets are
        // written relative to the superclass instance size,
        // so a guest superclass must be realized before its
        // subclasses. Repeat passes until every class is
        // realized; a superclass cycle falls back to the
        // root size.
        let mut registered = 0;
        let mut remaining = pending;
        loop {
            let mut progress = false;
            let mut deferred = Vec::new();
            for (class_addr, metaclass_addr, name, superclass_addr, _compiled_size) in remaining {
                let superclass_name = if superclass_addr == 0 {
                    None
                } else {
                    self.class_by_addr.get(&superclass_addr).cloned()
                };
                let superclass_is_guest = superclass_name
                    .as_deref()
                    .map(|super_name| {
                        self.classes
                            .get(super_name)
                            .map(|info| info.is_guest)
                            .unwrap_or(false)
                    })
                    .unwrap_or(false);
                let superclass_realized = superclass_name
                    .as_deref()
                    .map(|super_name| self.guest_classes.contains_key(super_name))
                    .unwrap_or(true);
                if superclass_is_guest && !superclass_realized {
                    deferred.push((
                        class_addr,
                        metaclass_addr,
                        name,
                        superclass_addr,
                        _compiled_size,
                    ));
                    continue;
                }
                if trace_enabled() {
                    eprintln!("trace: realize {name}");
                }
                let instance_size =
                    self.realize_ivars(class_addr, superclass_name.as_deref())?;
                if let Ok(data) = self.read_ptr(class_addr + 32) {
                    self.record_ro_protocols(&name, data & !7);
                }
                let instance_methods = self.parse_method_list(class_addr)?;
                let class_methods = self.parse_method_list(metaclass_addr)?;
                self.classes.insert(
                    name.clone(),
                    ClassInfo {
                        addr: class_addr,
                        metaclass_addr,
                        superclass: superclass_name.clone(),
                        is_guest: true,
                        instance_size,
                    },
                );
                self.guest_classes.insert(
                    name.clone(),
                    GuestClass {
                        name,
                        class_addr,
                        metaclass_addr,
                        superclass_name,
                        instance_size,
                        instance_methods,
                        class_methods,
                    },
                );
                registered += 1;
                progress = true;
            }
            if deferred.is_empty() {
                break;
            }
            remaining = deferred;
            if !progress {
                // Superclass cycle: realize the rest against
                // the root size.
                for (class_addr, metaclass_addr, name, superclass_addr, _) in remaining {
                    let superclass_name = if superclass_addr == 0 {
                        None
                    } else {
                        self.class_by_addr.get(&superclass_addr).cloned()
                    };
                    let instance_size =
                        self.realize_ivars(class_addr, superclass_name.as_deref())?;
                    if let Ok(data) = self.read_ptr(class_addr + 32) {
                        self.record_ro_protocols(&name, data & !7);
                    }
                    let instance_methods = self.parse_method_list(class_addr)?;
                    let class_methods = self.parse_method_list(metaclass_addr)?;
                    self.classes.insert(
                        name.clone(),
                        ClassInfo {
                            addr: class_addr,
                            metaclass_addr,
                            superclass: superclass_name.clone(),
                            is_guest: true,
                            instance_size,
                        },
                    );
                    self.guest_classes.insert(
                        name.clone(),
                        GuestClass {
                            name,
                            class_addr,
                            metaclass_addr,
                            superclass_name,
                            instance_size,
                            instance_methods,
                            class_methods,
                        },
                    );
                    registered += 1;
                }
                break;
            }
        }
        if registered > 0 {
            self.bump_method_epoch();
        }
        Ok(registered)
    }

    /// Realize one guest class's ivars: write each ivar's
    /// final offset (superclass instance size plus the
    /// compiler-emitted relative offset) into its offset
    /// variable, and return the realized instance size.
    /// Without this, synthesized accessors write through
    /// offset 0 and corrupt the isa.
    fn realize_ivars(
        &mut self,
        class_addr: u64,
        superclass_name: Option<&str>,
    ) -> Result<u64, BridgeError> {
        let superclass_size = match superclass_name {
            None => 8,
            Some(super_name) => self
                .classes
                .get(super_name)
                .map(|info| info.instance_size)
                .filter(|size| *size >= 8)
                .unwrap_or(8),
        };
        let data = self.read_ptr(class_addr + 32)?;
        let ro = data & !7;
        // Swift classes (RO_IS_SWIFT, ro flags bit 7) carry
        // compile-time ivar offsets: their offset variables
        // are constants in read-only __TEXT,__const, and the
        // Swift runtime realizes field offsets itself.
        // Writing them (the ObjC path below) faults on the
        // read-only mapping, so take the compiled instance
        // size as realized.
        let ro_flags = (self.read_u64(ro)? & 0xffff_ffff) as u32;
        if ro_flags & 0x80 != 0 {
            let compiled = self.read_u64(ro + 8)? & 0xffff_ffff;
            return Ok(compiled.max(superclass_size).max(8));
        }
        // instanceStart: the superclass size clang assumed at
        // compile time. Emitted ivar offsets are relative to
        // it; realization shifts by the delta to the actual
        // superclass size.
        let instance_start = (self.read_u64(ro)? >> 32) as u32 as u64;
        let ivars = self.read_ptr(ro + 48)?;
        if trace_enabled() {
            eprintln!("trace: ivars @{ivars:#x} ro @{ro:#x}");
        }
        if ivars == 0 {
            return Ok(superclass_size);
        }
        let header = self.read_u64(ivars)?;
        let entsize = u64::from((header as u32) & !3);
        let entsize = if entsize == 0 { 32 } else { entsize };
        let count = (header >> 32) as u32;
        let mut span = 0u64;
        for i in 0..count as u64 {
            let entry = ivars + 8 + i * entsize;
            let offset_var = self.read_ptr(entry)?;
            let size = u64::from((self.read_u64(entry + 24)? >> 32) as u32);
            if offset_var == 0 {
                continue;
            }
            let emitted = self.read_u64(offset_var)? as u32 as i32 as i64;
            let emitted = if emitted < 0 { 0 } else { emitted as u64 };
            let relative = emitted.saturating_sub(instance_start);
            let final_offset = superclass_size + relative;
            // Offset variables are packed int32s; write 4
            // bytes so the neighboring variable survives.
            self.write_bytes(offset_var, &(final_offset as u32).to_le_bytes())?;
            span = span.max(relative + size.max(8));
        }
        Ok((superclass_size + span).max(8))
    }

    /// Realize one guest class from its class struct, the
    /// `_objc_realizeClassFromSwift` path: Swift classes that
    /// never appear in `__objc_classlist` are realized by the
    /// Swift runtime at first use, and the ObjC runtime is
    /// asked to register the pair. Registers the class and
    /// its metaclass (recursing into an unrealized guest
    /// superclass) and returns the class name.
    pub fn realize_swift_class(&mut self, class_addr: u64) -> Result<String, BridgeError> {
        self.realize_swift_class_depth(class_addr, 0)
    }

    fn realize_swift_class_depth(
        &mut self,
        class_addr: u64,
        depth: usize,
    ) -> Result<String, BridgeError> {
        if let Some(name) = self.class_by_addr.get(&class_addr) {
            return Ok(name.clone());
        }
        if depth > 32 || class_addr == 0 {
            return Err(BridgeError::UnknownReceiver(class_addr));
        }
        let metaclass_addr = self.read_ptr(class_addr)?;
        let superclass_addr = self.read_ptr(class_addr + 8)?;
        let name = match self.name_from_class_struct(class_addr) {
            Ok(name) => name,
            Err(e) => {
                if trace_enabled() {
                    let data = self.read_ptr(class_addr + 32).unwrap_or(0);
                    let ro = data & !7;
                    let name_ptr = self.read_ptr(ro + 24).unwrap_or(0);
                    let words: Vec<String> = (0..14)
                        .map(|i| format!("{:#x}", self.read_u64(class_addr + i * 8).unwrap_or(0)))
                        .collect();
                    eprintln!(
                        "trace: realize swift class @{class_addr:#x} failed: {e:?} metaclass {metaclass_addr:#x} super {superclass_addr:#x} data {data:#x} ro {ro:#x} name_ptr {name_ptr:#x} words [{}]",
                        words.join(", ")
                    );
                }
                return Err(e);
            }
        };
        if name.is_empty()
            || name.len() > 512
            || !name.bytes().all(|b| (0x20..0x7f).contains(&b))
        {
            if trace_enabled() {
                eprintln!(
                    "trace: realize swift class @{class_addr:#x} rejected name {name:?}"
                );
            }
            return Err(BridgeError::UnknownReceiver(class_addr));
        }
        // Register the pair before recursing so a superclass
        // cycle terminates.
        self.class_by_addr.insert(class_addr, name.clone());
        if metaclass_addr != 0 {
            self.class_by_addr.insert(metaclass_addr, name.clone());
            self.metaclass_addrs.insert(metaclass_addr);
        }
        let superclass_name = if superclass_addr == 0 {
            // Swift root classes (SwiftObject) carry a null
            // superclass in metadata but answer the NSObject
            // protocol basics (class, hash, isEqual:, ...) on
            // device. Route their chain to NSObject so host
            // basics serve those selectors instead of an
            // unknown dispatch.
            Some("NSObject".to_string())
        } else if let Some(super_name) = self.class_by_addr.get(&superclass_addr) {
            Some(super_name.clone())
        } else {
            self.realize_swift_class_depth(superclass_addr, depth + 1).ok()
        };
        if trace_enabled() {
            eprintln!("trace: realize swift class {name} @{class_addr:#x}");
        }
        let instance_size = match self.realize_ivars(class_addr, superclass_name.as_deref()) {
            Ok(size) => size,
            Err(e) => {
                if trace_enabled() {
                    eprintln!(
                        "trace: realize swift class {name} @{class_addr:#x} ivars failed: {e:?}"
                    );
                }
                return Err(e);
            }
        };
        if let Ok(data) = self.read_ptr(class_addr + 32) {
            self.record_ro_protocols(&name, data & !7);
        }
        let instance_methods = self.parse_method_list(class_addr).unwrap_or_default();
        let class_methods = if metaclass_addr != 0 {
            self.parse_method_list(metaclass_addr).unwrap_or_default()
        } else {
            Vec::new()
        };
        self.classes.insert(
            name.clone(),
            ClassInfo {
                addr: class_addr,
                metaclass_addr,
                superclass: superclass_name.clone(),
                is_guest: true,
                instance_size,
            },
        );
        self.guest_classes.insert(
            name.clone(),
            GuestClass {
                name: name.clone(),
                class_addr,
                metaclass_addr,
                superclass_name,
                instance_size,
                instance_methods,
                class_methods,
            },
        );
        Ok(name)
    }

    /// Parse `__objc_catlist` from a materialized image and
    /// merge every category's methods into its target class.
    /// Categories on guest classes merge into the guest class;
    /// categories on HLE classes land in the category table and
    /// win over HLE dispatch. A category method replaces an
    /// existing method with the same selector, as in the real
    /// runtime. Returns the number of categories merged.
    pub fn register_guest_categories(
        &mut self,
        image: &MachOImage,
        slide: u64,
    ) -> Result<usize, BridgeError> {
        let mut category_addrs: Vec<u64> = Vec::new();
        for segment in &image.segments {
            for section in &segment.sections {
                if section.name == "__objc_catlist" {
                    for i in 0..section.size / 8 {
                        category_addrs.push(self.read_ptr(section.addr + slide + i * 8)?);
                    }
                }
            }
        }
        let mut merged = 0;
        for category in category_addrs {
            // category_t: name, cls, instanceMethods,
            // classMethods, protocols, instanceProperties.
            let cls = self.read_ptr(category + 8)?;
            if cls == 0 {
                continue;
            }
            let Ok(target) = self.name_from_class_struct(cls) else {
                continue;
            };
            let instance_methods = self.parse_method_list_at(self.read_ptr(category + 16)?)?;
            let class_methods = self.parse_method_list_at(self.read_ptr(category + 24)?)?;
            if let Some(guest) = self.guest_classes.get_mut(&target) {
                merge_methods(&mut guest.instance_methods, instance_methods);
                merge_methods(&mut guest.class_methods, class_methods);
            } else {
                let entry = self.category_methods.entry(target).or_default();
                merge_methods(&mut entry.0, instance_methods);
                merge_methods(&mut entry.1, class_methods);
            }
            merged += 1;
        }
        if merged > 0 {
            self.bump_method_epoch();
        }
        Ok(merged)
    }

    /// The guest IMP for (class, selector) in exactly this
    /// class: its own methods when it is a guest class, plus
    /// merged category methods. Superclasses are the caller's
    /// chain walk.
    pub fn guest_imp_in_class(
        &self,
        class: &str,
        selector: &str,
        is_class_method: bool,
    ) -> Option<&GuestMethod> {
        if let Some(guest) = self.guest_classes.get(class) {
            let methods = if is_class_method {
                &guest.class_methods
            } else {
                &guest.instance_methods
            };
            if let Some(method) = methods.iter().find(|m| m.name == selector) {
                return Some(method);
            }
        }
        if let Some((instance, class_methods)) = self.category_methods.get(class) {
            let methods = if is_class_method {
                class_methods
            } else {
                instance
            };
            if let Some(method) = methods.iter().find(|m| m.name == selector) {
                return Some(method);
            }
        }
        None
    }

    /// The guest IMP for (class, selector), walking the
    /// superclass chain (guest and HLE classes alike).
    pub fn guest_imp(
        &self,
        class: &str,
        selector: &str,
        is_class_method: bool,
    ) -> Option<&GuestMethod> {
        let mut current = Some(class.to_string());
        for _ in 0..64 {
            let name = current?;
            if let Some(method) = self.guest_imp_in_class(&name, selector, is_class_method) {
                return Some(method);
            }
            current = self
                .guest_classes
                .get(&name)
                .and_then(|g| g.superclass_name.clone())
                .or_else(|| self.superclass_name(&name).map(|s| s.to_string()));
        }
        None
    }

    fn read_selector_name(&self, selref: u64) -> Result<String, BridgeError> {
        // Apple ld points the name offset at the selector
        // string; ld64.lld points it at the __objc_selrefs
        // slot holding the string. Accept both.
        match self.read_ptr(selref) {
            Ok(sel) if sel != 0 => match self.read_cstr(sel) {
                Ok(name) if is_selector_name(&name) => Ok(name),
                _ => self.read_cstr(selref),
            },
            _ => self.read_cstr(selref),
        }
    }
    fn parse_method_list(&self, class_addr: u64) -> Result<Vec<GuestMethod>, BridgeError> {
        let data = self.read_ptr(class_addr + 32)?;
        let ro = data & !7;
        let methods = self.read_ptr(ro + 32)?;
        self.parse_method_list_at(methods)
    }

    /// Parse one method list (relative or classic) at `methods`
    /// into guest methods with selector names, type encodings,
    /// and IMP addresses.
    fn parse_method_list_at(&self, methods: u64) -> Result<Vec<GuestMethod>, BridgeError> {
        if methods == 0 {
            return Ok(Vec::new());
        }
        let header = self.read_u64(methods)?;
        let entsize_and_flags = (header & 0xffff_ffff) as u32;
        let count = (header >> 32) as u32;
        if trace_enabled() {
            eprintln!(
                "trace: methods @{methods:#x} entsize {entsize_and_flags:#x} count {count}"
            );
        }
        // Relative lists carry 12-byte entries and the
        // 0x8000_0000 flag (the Swift runtime dylibs emit
        // entsizeAndFlags 0x8000000c); classic lists carry
        // 24-byte entries.
        let entsize = u64::from(entsize_and_flags & 0x7fff_ffff & !3);
        let relative = entsize_and_flags & 0x8000_0000 != 0 || entsize == 12;
        let entsize = if entsize == 0 { 24 } else { entsize };
        let mut out = Vec::new();
        for i in 0..count as u64 {
            let entry = methods + 8 + i * entsize;
            let method = if relative {
                // Relative entries are three int32 offsets, each
                // relative to its own field.
                let name_off = i64::from(self.read_u64(entry)? as u32 as i32);
                let types_off = i64::from((self.read_u64(entry + 4)? as u32) as i32);
                let imp_off = i64::from((self.read_u64(entry + 8)? as u32) as i32);
                let selref = (entry as i64 + name_off) as u64;
                let name = self.read_selector_name(selref)?;
                let types_ptr = (entry as i64 + 4 + types_off) as u64;
                let types = self
                    .read_cstr(types_ptr)
                    .or_else(|_| self.read_selector_name(types_ptr))
                    .unwrap_or_default();
                let imp = (entry as i64 + 8 + imp_off) as u64;
                GuestMethod { name, types, imp }
            } else {
                let sel = self.read_ptr(entry)?;
                let name = self.read_cstr(sel)?;
                let types_ptr = self.read_ptr(entry + 8)?;
                let types = if types_ptr == 0 {
                    String::new()
                } else {
                    self.read_cstr(types_ptr).unwrap_or_default()
                };
                let imp = self.read_ptr(entry + 16)?;
                GuestMethod { name, types, imp }
            };
            out.push(method);
        }
        Ok(out)
    }

    // --- dynamic classes, protocols, methods, ivars ---

    /// Class name for a class or metaclass address.
    pub fn class_name_of_addr(&self, addr: u64) -> Option<String> {
        let addr = guest_memory::pac::strip_pac(addr);
        if let Some(name) = self.class_by_addr.get(&addr) {
            return Some(name.clone());
        }
        self.classes
            .iter()
            .find(|(_, info)| info.addr == addr || info.metaclass_addr == addr)
            .map(|(name, _)| name.clone())
    }

    /// Selector name for a selector value (cstr address or
    /// selref slot).
    pub fn selector_name_of(&self, sel: u64) -> Option<String> {
        if sel == 0 {
            return None;
        }
        self.read_selector_name(sel).ok()
    }

    fn fabricate_ro(&mut self, name: &str, instance_start: u64, instance_size: u64) -> u64 {
        let name_addr = self.data_slot(name.as_bytes());
        // data_slot does not NUL-terminate; append the NUL.
        let _ = name_addr;
        let name_cstr = self.data_alloc(name.len() + 1, 1);
        let mut bytes = name.as_bytes().to_vec();
        bytes.push(0);
        self.write_bytes(name_cstr, &bytes).ok();
        let ro = self.data_alloc(72, 8);
        let head = (instance_start << 32) | 0;
        self.write_u64(ro, head);
        self.write_u64(ro + 8, instance_size);
        self.write_u64(ro + 24, name_cstr);
        ro
    }

    fn fabricate_class_struct(&mut self, isa: u64, superclass: u64, ro: u64) -> u64 {
        let addr = self.data_alloc(40, 8);
        self.write_u64(addr, isa);
        self.write_u64(addr + 8, superclass);
        self.write_u64(addr + 16, self.empty_cache);
        self.write_u64(addr + 24, 0);
        self.write_u64(addr + 32, ro);
        addr
    }

    /// objc_allocateClassPair: create a dynamic class pair
    /// with fabricated class/metaclass structs so guest code
    /// reading the structs sees a coherent pair. Returns 0
    /// when the name is taken.
    pub fn allocate_class_pair(&mut self, super_addr: u64, name: &str, extra: u64) -> u64 {
        if name.is_empty() || self.classes.contains_key(name) {
            return 0;
        }
        let superclass_name = if super_addr == 0 {
            None
        } else {
            self.class_name_of_addr(super_addr)
        };
        let super_size = superclass_name
            .as_deref()
            .and_then(|n| self.classes.get(n))
            .map(|info| info.instance_size)
            .unwrap_or(8);
        let instance_size = super_size + extra;
        let super_meta = superclass_name
            .as_deref()
            .and_then(|n| self.classes.get(n))
            .map(|info| info.metaclass_addr)
            .unwrap_or(0);
        let meta_ro = self.fabricate_ro(name, 40, 40);
        let root_meta = self
            .classes
            .get("NSObject")
            .map(|info| info.metaclass_addr)
            .unwrap_or(0);
        let metaclass_addr = self.fabricate_class_struct(
            if root_meta != 0 { root_meta } else { 0 },
            super_meta,
            meta_ro,
        );
        if root_meta == 0 {
            self.write_u64(metaclass_addr, metaclass_addr);
        }
        let ro = self.fabricate_ro(name, super_size, instance_size);
        let class_addr = self.fabricate_class_struct(metaclass_addr, super_addr, ro);
        self.classes.insert(
            name.to_string(),
            ClassInfo {
                addr: class_addr,
                metaclass_addr,
                superclass: superclass_name.clone(),
                is_guest: true,
                instance_size,
            },
        );
        self.guest_classes.insert(
            name.to_string(),
            GuestClass {
                name: name.to_string(),
                class_addr,
                metaclass_addr,
                superclass_name,
                instance_size,
                instance_methods: Vec::new(),
                class_methods: Vec::new(),
            },
        );
        self.class_by_addr.insert(class_addr, name.to_string());
        self.class_by_addr.insert(metaclass_addr, name.to_string());
        self.metaclass_addrs.insert(metaclass_addr);
        self.dynamic_classes.insert(name.to_string());
        self.bump_method_epoch();
        class_addr
    }

    /// objc_registerClassPair: the pair is already live in
    /// the tables; registration is bookkeeping only.
    pub fn register_class_pair(&mut self, _addr: u64) {}

    /// objc_disposeClassPair: drop a dynamic pair that was
    /// never registered with instances.
    pub fn dispose_class_pair(&mut self, addr: u64) {
        if let Some(name) = self.class_name_of_addr(addr) {
            if self.dynamic_classes.remove(&name) {
                self.classes.remove(&name);
                self.guest_classes.remove(&name);
            }
        }
    }

    /// class_addMethod: add a method to a guest class (or
    /// the category table for an HLE class). Returns false
    /// when the class already defines the selector.
    pub fn class_add_method(&mut self, addr: u64, sel: u64, imp: u64, types: &str) -> bool {
        let Some(name) = self.class_name_of_addr(addr) else {
            return false;
        };
        let Some(selector) = self.selector_name_of(sel) else {
            return false;
        };
        let is_class = self.metaclass_addrs.contains(&addr);
        // Guest code hands IMPs in as function pointers,
        // which arm64e code may have signed; the table stores
        // the canonical address the host calls.
        let method = GuestMethod {
            name: selector.clone(),
            types: types.to_string(),
            imp: guest_memory::pac::strip_pac(imp),
        };
        if let Some(guest) = self.guest_classes.get_mut(&name) {
            let list = if is_class {
                &mut guest.class_methods
            } else {
                &mut guest.instance_methods
            };
            if list.iter().any(|m| m.name == selector) {
                return false;
            }
            list.push(method);
            self.bump_method_epoch();
            return true;
        }
        let entry = self.category_methods.entry(name).or_default();
        let list = if is_class { &mut entry.1 } else { &mut entry.0 };
        if list.iter().any(|m| m.name == selector) {
            return false;
        }
        list.push(method);
        self.bump_method_epoch();
        true
    }

    /// class_addIvar: grow a dynamic class by one ivar.
    pub fn class_add_ivar(
        &mut self,
        addr: u64,
        name: &str,
        size: u64,
        align_log2: u64,
        types: &str,
    ) -> bool {
        let Some(class) = self.class_name_of_addr(addr) else {
            return false;
        };
        if !self.dynamic_classes.contains(&class) {
            return false;
        }
        let align = 1u64 << align_log2.min(12);
        let current = self
            .classes
            .get(&class)
            .map(|info| info.instance_size)
            .unwrap_or(8);
        let offset = current.div_ceil(align) * align;
        let new_size = offset + size;
        if let Some(info) = self.classes.get_mut(&class) {
            info.instance_size = new_size;
        }
        if let Some(guest) = self.guest_classes.get_mut(&class) {
            guest.instance_size = new_size;
        }
        self.dynamic_ivars
            .entry(class)
            .or_default()
            .push((name.to_string(), offset, size, types.to_string()));
        true
    }

    /// class_getInstanceVariable: an ivar handle slot, or 0.
    pub fn get_instance_variable(&mut self, addr: u64, name: &str) -> u64 {
        let Some(class) = self.class_name_of_addr(addr) else {
            return 0;
        };
        let mut current = Some(class.clone());
        while let Some(cls) = current {
            if let Some(ivars) = self.dynamic_ivars.get(&cls) {
                if let Some((_, offset, size, types)) =
                    ivars.iter().find(|(n, _, _, _)| n == name)
                {
                    let (offset, size, types) = (*offset, *size, types.clone());
                    let offset_var = self.data_alloc(8, 8);
                    self.write_u64(offset_var, offset);
                    let name_cstr = self.data_alloc(name.len() + 1, 1);
                    let mut nb = name.as_bytes().to_vec();
                    nb.push(0);
                    self.write_bytes(name_cstr, &nb).ok();
                    let types_cstr = self.data_alloc(types.len() + 1, 1);
                    let mut tb = types.as_bytes().to_vec();
                    tb.push(0);
                    self.write_bytes(types_cstr, &tb).ok();
                    let slot = self.data_alloc(32, 8);
                    self.write_u64(slot, offset_var);
                    self.write_u64(slot + 8, name_cstr);
                    self.write_u64(slot + 16, types_cstr);
                    self.write_u64(slot + 24, size << 32);
                    self.ivar_slots.insert(slot, (cls, name.to_string()));
                    return slot;
                }
            }
            current = self
                .classes
                .get(&cls)
                .and_then(|info| info.superclass.clone());
        }
        0
    }

    /// ivar_getOffset / ivar_getName / ivar_getTypeEncoding
    /// for handles from `get_instance_variable`.
    pub fn ivar_offset(&self, slot: u64) -> u64 {
        self.read_ptr(slot)
            .ok()
            .and_then(|var| self.read_u64(var).ok())
            .unwrap_or(0)
    }

    pub fn ivar_name_addr(&self, slot: u64) -> u64 {
        self.read_ptr(slot + 8).unwrap_or(0)
    }

    pub fn ivar_types_addr(&self, slot: u64) -> u64 {
        self.read_ptr(slot + 16).unwrap_or(0)
    }

    fn find_method(&self, class: &str, selector: &str, class_method: bool) -> Option<GuestMethod> {
        let mut current = Some(class.to_string());
        while let Some(cls) = current {
            if let Some(guest) = self.guest_classes.get(&cls) {
                let list = if class_method {
                    &guest.class_methods
                } else {
                    &guest.instance_methods
                };
                if let Some(m) = list.iter().find(|m| m.name == selector) {
                    return Some(m.clone());
                }
            }
            if let Some((inst, cls_m)) = self.category_methods.get(&cls) {
                let list = if class_method { cls_m } else { inst };
                if let Some(m) = list.iter().find(|m| m.name == selector) {
                    return Some(m.clone());
                }
            }
            current = self
                .classes
                .get(&cls)
                .and_then(|info| info.superclass.clone());
        }
        None
    }

    /// Whether a class responds to a selector through guest
    /// methods or merged categories.
    pub fn class_responds(&self, addr: u64, sel: u64) -> bool {
        let Some(class) = self.class_name_of_addr(addr) else {
            return false;
        };
        let Some(selector) = self.selector_name_of(sel) else {
            return false;
        };
        let is_class = self.metaclass_addrs.contains(&addr);
        self.find_method(&class, &selector, is_class).is_some()
    }

    /// class_getInstanceMethod / class_getClassMethod: a
    /// method handle slot {sel, types, imp}, or 0.
    pub fn get_method(&mut self, addr: u64, sel: u64, class_method: bool) -> u64 {
        let Some(class) = self.class_name_of_addr(addr) else {
            return 0;
        };
        let Some(selector) = self.selector_name_of(sel) else {
            return 0;
        };
        let Some(method) = self.find_method(&class, &selector, class_method) else {
            return 0;
        };
        let types_cstr = self.data_alloc(method.types.len() + 1, 1);
        let mut tb = method.types.as_bytes().to_vec();
        tb.push(0);
        self.write_bytes(types_cstr, &tb).ok();
        let slot = self.data_alloc(24, 8);
        self.write_u64(slot, sel);
        self.write_u64(slot + 8, types_cstr);
        // The slot is a guest-visible Method: its IMP is
        // signed for guest indirect calls.
        self.write_u64(slot + 16, sign_imp(method.imp));
        self.method_slots
            .insert(slot, (class, selector, class_method));
        slot
    }

    /// class_copyIvarList: a malloc-style array of ivar
    /// handles for the class's own ivars (dynamic pairs and
    /// guest classes parsed from their ivar lists).
    pub fn copy_ivar_list(&mut self, addr: u64, out_count: u64) -> u64 {
        let Some(class) = self.class_name_of_addr(addr) else {
            if out_count != 0 {
                self.write_u64(out_count, 0);
            }
            return 0;
        };
        let mut names: Vec<String> = Vec::new();
        if let Some(ivars) = self.dynamic_ivars.get(&class) {
            names.extend(ivars.iter().map(|(n, _, _, _)| n.clone()));
        }
        if let Some(guest) = self.guest_classes.get(&class) {
            let class_addr = guest.class_addr;
            if let Ok(data) = self.read_ptr(class_addr + 32) {
                let ro = data & !7;
                if let Ok(ivars) = self.read_ptr(ro + 48) {
                    if ivars != 0 {
                        if let Ok(header) = self.read_u64(ivars) {
                            let entsize = u64::from((header as u32) & !3);
                            let entsize = if entsize == 0 { 32 } else { entsize };
                            let count = (header >> 32) as u32;
                            for i in 0..count as u64 {
                                let entry = ivars + 8 + i * entsize;
                                if let Ok(name_ptr) = self.read_ptr(entry + 8) {
                                    if let Ok(name) = self.read_cstr(name_ptr) {
                                        if !names.contains(&name) {
                                            names.push(name);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if out_count != 0 {
            self.write_u64(out_count, names.len() as u64);
        }
        if names.is_empty() {
            return 0;
        }
        let array = self.data_alloc(names.len() * 8, 8);
        for (i, name) in names.iter().enumerate() {
            let slot = self.get_instance_variable(addr, name);
            self.write_u64(array + (i as u64) * 8, slot);
        }
        array
    }

    /// class_copyMethodList: method handles for the class's
    /// own instance methods (guest lists + categories).
    pub fn copy_method_list(&mut self, addr: u64, out_count: u64) -> u64 {
        let Some(class) = self.class_name_of_addr(addr) else {
            if out_count != 0 {
                self.write_u64(out_count, 0);
            }
            return 0;
        };
        let mut selectors: Vec<String> = Vec::new();
        if let Some(guest) = self.guest_classes.get(&class) {
            selectors.extend(guest.instance_methods.iter().map(|m| m.name.clone()));
        }
        if let Some((inst, _)) = self.category_methods.get(&class) {
            for m in inst {
                if !selectors.contains(&m.name) {
                    selectors.push(m.name.clone());
                }
            }
        }
        if out_count != 0 {
            self.write_u64(out_count, selectors.len() as u64);
        }
        if selectors.is_empty() {
            return 0;
        }
        let array = self.data_alloc(selectors.len() * 8, 8);
        for (i, selector) in selectors.iter().enumerate() {
            let sel = self.intern_selector(selector);
            let slot = self.get_method(addr, sel, false);
            self.write_u64(array + (i as u64) * 8, slot);
        }
        array
    }

    /// Protocol name cstr for protocol_getName.
    pub fn protocol_name_addr(&self, proto: u64) -> u64 {
        if proto == 0 {
            return 0;
        }
        if let Some(name) = self
            .protocols
            .iter()
            .find(|(_, &addr)| addr == proto)
            .map(|(name, _)| name.clone())
        {
            let _ = name;
        }
        // Guest and fabricated protocols carry the name
        // pointer at +8.
        self.read_ptr(proto + 8).unwrap_or(0)
    }

    /// protocol_conformsToProtocol by protocol addresses.
    pub fn protocol_conforms_by_addr(&self, proto: u64, target: u64) -> bool {
        let name_of = |addr: u64| -> Option<String> {
            self.protocol_names
                .get(&addr)
                .cloned()
                .or_else(|| {
                    self.read_ptr(addr + 8)
                        .ok()
                        .and_then(|ptr| self.read_cstr(ptr).ok())
                })
        };
        match (name_of(proto), name_of(target)) {
            (Some(p), Some(t)) => p == t || self.protocol_inherits(&p, &t, 0),
            _ => proto == target && proto != 0,
        }
    }

    fn set_method_imp(&mut self, class: &str, selector: &str, class_method: bool, imp: u64) {
        let imp = guest_memory::pac::strip_pac(imp);
        let mut current = Some(class.to_string());
        while let Some(cls) = current {
            if let Some(guest) = self.guest_classes.get_mut(&cls) {
                let list = if class_method {
                    &mut guest.class_methods
                } else {
                    &mut guest.instance_methods
                };
                if let Some(m) = list.iter_mut().find(|m| m.name == selector) {
                    m.imp = imp;
                    return;
                }
            }
            if let Some((inst, cls_m)) = self.category_methods.get_mut(&cls) {
                let list = if class_method { cls_m } else { inst };
                if let Some(m) = list.iter_mut().find(|m| m.name == selector) {
                    m.imp = imp;
                    return;
                }
            }
            current = self
                .classes
                .get(&cls)
                .and_then(|info| info.superclass.clone());
        }
    }

    /// method_setImplementation: swap the IMP behind a
    /// method handle; returns the previous IMP. The slot is
    /// guest-visible, so it holds the signed IMP guest code
    /// can call; the table holds the stripped address.
    pub fn method_set_imp(&mut self, slot: u64, imp: u64) -> u64 {
        let old = self.read_ptr(slot + 16).unwrap_or(0);
        if let Some((class, selector, class_method)) = self.method_slots.get(&slot).cloned() {
            self.set_method_imp(&class, &selector, class_method, imp);
        }
        self.write_u64(slot + 16, sign_imp(imp));
        self.bump_method_epoch();
        sign_imp(old)
    }

    /// method_exchangeImplementations.
    pub fn method_exchange(&mut self, a: u64, b: u64) {
        let imp_a = self.read_ptr(a + 16).unwrap_or(0);
        let imp_b = self.read_ptr(b + 16).unwrap_or(0);
        self.method_set_imp(a, imp_b);
        self.method_set_imp(b, imp_a);
    }

    fn fabricate_protocol(&mut self, name: &str) -> u64 {
        let name_cstr = self.data_alloc(name.len() + 1, 1);
        let mut nb = name.as_bytes().to_vec();
        nb.push(0);
        self.write_bytes(name_cstr, &nb).ok();
        let addr = self.data_alloc(80, 8);
        self.write_u64(addr + 8, name_cstr);
        self.protocol_names.insert(addr, name.to_string());
        addr
    }

    /// objc_getProtocol: a registered protocol, or 0.
    pub fn get_protocol(&mut self, name: &str) -> u64 {
        self.protocols.get(name).copied().unwrap_or(0)
    }

    /// objc_allocateProtocol.
    pub fn allocate_protocol(&mut self, name: &str) -> u64 {
        if self.protocols.contains_key(name) {
            return 0;
        }
        self.fabricate_protocol(name)
    }

    /// objc_registerProtocol.
    pub fn register_protocol(&mut self, addr: u64) {
        if let Some(name) = self.protocol_names.get(&addr).cloned() {
            self.protocols.insert(name, addr);
        }
    }

    /// protocol_addMethodDescription.
    pub fn protocol_add_method_desc(
        &mut self,
        addr: u64,
        sel: u64,
        types: &str,
        required: bool,
        instance: bool,
    ) {
        let Some(name) = self.protocol_names.get(&addr).cloned() else {
            return;
        };
        let Some(selector) = self.selector_name_of(sel) else {
            return;
        };
        self.protocol_method_descs
            .entry(name)
            .or_default()
            .push((selector, types.to_string(), required, instance));
    }

    /// protocol_addProtocol.
    pub fn protocol_add_protocol(&mut self, addr: u64, other: u64) {
        let (Some(name), Some(parent)) = (
            self.protocol_names.get(&addr).cloned(),
            self.protocol_names.get(&other).cloned(),
        ) else {
            return;
        };
        self.protocol_parents.entry(name).or_default().push(parent);
    }

    /// class_addProtocol.
    pub fn class_add_protocol(&mut self, addr: u64, proto: u64) -> bool {
        let (Some(class), Some(name)) = (
            self.class_name_of_addr(addr),
            self.protocol_names.get(&proto).cloned(),
        ) else {
            return false;
        };
        self.class_protocols.entry(class).or_default().insert(name);
        true
    }

    fn protocol_inherits(&self, proto: &str, target: &str, depth: usize) -> bool {
        if proto == target {
            return true;
        }
        if depth > 16 {
            return false;
        }
        self.protocol_parents
            .get(proto)
            .map(|parents| {
                parents
                    .iter()
                    .any(|p| self.protocol_inherits(p, target, depth + 1))
            })
            .unwrap_or(false)
    }

    /// class_conformsToProtocol.
    pub fn class_conforms(&self, addr: u64, proto: u64) -> bool {
        let (Some(class), Some(target)) = (
            self.class_name_of_addr(addr),
            self.protocol_names.get(&proto).cloned(),
        ) else {
            return false;
        };
        let mut current = Some(class);
        while let Some(cls) = current {
            if let Some(adopted) = self.class_protocols.get(&cls) {
                if adopted
                    .iter()
                    .any(|p| self.protocol_inherits(p, &target, 0))
                {
                    return true;
                }
            }
            current = self
                .classes
                .get(&cls)
                .and_then(|info| info.superclass.clone());
        }
        false
    }

    /// objc_readClassPair: for dynamic pairs, report the
    /// name and the superclass slot so the Swift runtime can
    /// finish realization. Static classes return false.
    pub fn read_class_pair(&mut self, addr: u64, out: u64) -> bool {
        // The Swift runtime reads the pair info for classes
        // it realizes from metadata, so any class struct
        // with a readable ro name answers, not only dynamic
        // pairs. The superclass slot is the class struct's
        // superclass field, which the caller may patch.
        let name = match self.class_name_of_addr(addr) {
            Some(name) => name,
            None => match self.name_from_class_struct(addr) {
                Ok(name) if !name.is_empty() => name,
                _ => return false,
            },
        };
        let name_cstr = self.data_alloc(name.len() + 1, 1);
        let mut nb = name.as_bytes().to_vec();
        nb.push(0);
        self.write_bytes(name_cstr, &nb).ok();
        self.write_u64(out, name_cstr);
        self.write_u64(out + 8, addr + 8);
        true
    }

    /// Parse `__objc_protolist` from a materialized image
    /// and register every protocol by name, with its adopted
    /// protocols. Returns the number registered.
    pub fn register_guest_protocols(
        &mut self,
        image: &MachOImage,
        slide: u64,
    ) -> Result<usize, BridgeError> {
        let mut addrs: Vec<u64> = Vec::new();
        for segment in &image.segments {
            for section in &segment.sections {
                if section.name == "__objc_protolist" {
                    for i in 0..section.size / 8 {
                        addrs.push(self.read_ptr(section.addr + slide + i * 8)?);
                    }
                }
            }
        }
        let mut registered = 0;
        for addr in addrs {
            if addr == 0 {
                continue;
            }
            let Ok(name_ptr) = self.read_ptr(addr + 8) else {
                continue;
            };
            let Ok(name) = self.read_cstr(name_ptr) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            self.protocols.insert(name.clone(), addr);
            self.protocol_names.insert(addr, name.clone());
            if let Ok(list) = self.read_ptr(addr + 16) {
                if list != 0 {
                    if let Ok(count) = self.read_u64(list) {
                        let mut parents = Vec::new();
                        for i in 0..count.min(64) {
                            if let Ok(parent) = self.read_ptr(list + 8 + i * 8) {
                                if let Ok(parent_name_ptr) = self.read_ptr(parent + 8) {
                                    if let Ok(parent_name) = self.read_cstr(parent_name_ptr) {
                                        parents.push(parent_name);
                                    }
                                }
                            }
                        }
                        if !parents.is_empty() {
                            self.protocol_parents.insert(name, parents);
                        }
                    }
                }
            }
            registered += 1;
        }
        Ok(registered)
    }

    /// Record the protocols a guest class adopts from its ro
    /// baseProtocols list. Called during class registration.
    fn record_ro_protocols(&mut self, class: &str, ro: u64) {
        let Ok(list) = self.read_ptr(ro + 40) else {
            return;
        };
        if list == 0 {
            return;
        }
        let Ok(count) = self.read_u64(list) else {
            return;
        };
        let mut names = Vec::new();
        for i in 0..count.min(128) {
            if let Ok(proto) = self.read_ptr(list + 8 + i * 8) {
                if let Ok(name_ptr) = self.read_ptr(proto + 8) {
                    if let Ok(name) = self.read_cstr(name_ptr) {
                        names.push(name);
                    }
                }
            }
        }
        if !names.is_empty() {
            let entry = self.class_protocols.entry(class.to_string()).or_default();
            for name in names {
                entry.insert(name);
            }
        }
    }

    // --- objects ---

    /// Guest address of the bridge object for (class, handle),
    /// allocating its 16-byte header {isa, handle} on first use.
    pub fn object_addr_for(&mut self, class: &str, handle: u64) -> u64 {
        if let Some(&addr) = self.objects_by_key.get(&(class.to_string(), handle)) {
            return addr;
        }
        let class_addr = self.register_hle_class(class, Some("NSObject"));
        let aligned = (self.object_next + 15) & !15;
        self.object_next = aligned + OBJECT_SLOT_BYTES;
        let addr = self.object_base + aligned as u64;
        self.write_u64(addr, class_addr);
        self.write_u64(addr + 8, handle);
        self.objects_by_addr
            .insert(addr, (class.to_string(), handle));
        self.objects_by_key
            .insert((class.to_string(), handle), addr);
        self.refcounts.insert(addr, 1);
        addr
    }

    pub fn lookup_object(&self, addr: u64) -> Option<(String, u64)> {
        self.objects_by_addr.get(&addr).cloned()
    }

    /// Allocate a guest object: instance-size bytes (minimum 16,
    /// 16-aligned) in the guest-object region, zeroed, with the
    /// guest class struct address as its isa. Guest code accesses
    /// ivars at direct offsets from this base.
    /// alloc_guest_object with `extra` bytes past the
    /// instance size (class_createInstance).
    pub fn alloc_guest_object_sized(
        &mut self,
        class: &str,
        extra: usize,
    ) -> Result<u64, BridgeError> {
        let guest = self
            .guest_classes
            .get(class)
            .ok_or_else(|| BridgeError::UnknownClass(class.to_string()))?;
        let class_addr = guest.class_addr;
        let size = ((guest.instance_size.max(16) as usize + extra) + 15) & !15;
        let aligned = (self.guest_object_next + 15) & !15;
        self.guest_object_next = aligned + size;
        let addr = self.guest_object_base + aligned as u64;
        self.write_bytes(addr, &vec![0u8; size])?;
        self.write_u64(addr, class_addr);
        self.guest_object_addrs.insert(addr);
        self.refcounts.insert(addr, 1);
        Ok(addr)
    }

    pub fn alloc_guest_object(&mut self, class: &str) -> Result<u64, BridgeError> {
        let guest = self
            .guest_classes
            .get(class)
            .ok_or_else(|| BridgeError::UnknownClass(class.to_string()))?;
        let class_addr = guest.class_addr;
        let size = (guest.instance_size.max(16) as usize + 15) & !15;
        let aligned = (self.guest_object_next + 15) & !15;
        self.guest_object_next = aligned + size;
        let addr = self.guest_object_base + aligned as u64;
        let _ = self.write_bytes(addr, &vec![0u8; size]);
        self.write_u64(addr, class_addr);
        self.guest_object_addrs.insert(addr);
        self.refcounts.insert(addr, 1);
        Ok(addr)
    }

    /// Value of a CF constant string struct at `addr` (cached).
    pub fn cf_string_value(&mut self, addr: u64) -> Option<String> {
        if let Some(value) = self.cfstrings.get(&addr) {
            return Some(value.clone());
        }
        let isa = self.read_ptr(addr).ok()?;
        if isa != self.cfstring_isa {
            return None;
        }
        let flags = self.read_u64(addr + 8).ok()?;
        let cstr = self.read_ptr(addr + 16).ok()?;
        let len = self.read_u64(addr + 24).ok()? as usize;
        // CFConstantString flags bit 4 (kCFStringIsUnicode):
        // 0x7d0 stores UTF-16 code units, 0x7c8 stores bytes.
        // `len` counts characters in both forms.
        let value = if flags & 0x10 != 0 {
            let bytes = self.read_bytes(cstr, len * 2).ok()?;
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            String::from_utf16(&units).ok()?
        } else {
            let bytes = self.read_bytes(cstr, len).ok()?;
            String::from_utf8(bytes).ok()?
        };
        self.cfstrings.insert(addr, value.clone());
        Some(value)
    }

    /// Resolve a message receiver to its class and identity.
    pub fn resolve_receiver(&mut self, addr: u64) -> Result<ResolvedReceiver, BridgeError> {
        let addr = guest_memory::pac::strip_pac(addr);
        if let Some(name) = self.class_by_addr.get(&addr) {
            return Ok(ResolvedReceiver::Class {
                name: name.clone(),
                addr,
            });
        }
        let isa = self.read_ptr(addr)?;
        if isa == self.cfstring_isa {
            return Ok(ResolvedReceiver::CFString { addr });
        }
        // Lazy realization: a Swift class the runtime
        // realized without a classlist entry registers on
        // first dispatch, as in objc4. The receiver may be
        // the class object itself (its isa is the
        // metaclass, whose ro carries no name), so realize
        // the receiver first, then its isa.
        if !self.class_by_addr.contains_key(&isa) {
            if trace_enabled() {
                let words: Vec<String> = (0..6)
                    .map(|i| format!("{:#x}", self.read_u64(addr + i * 8).unwrap_or(0)))
                    .collect();
                eprintln!(
                    "trace: lazy realize receiver {addr:#x} isa {isa:#x} words [{}]",
                    words.join(", ")
                );
            }
            let _ = self.realize_swift_class(addr);
            if !self.class_by_addr.contains_key(&isa) {
                let _ = self.realize_swift_class(isa);
            }
        }
        // Realizing the receiver may have registered the
        // receiver itself as a class object. Re-check before
        // treating it as an instance of its isa: otherwise a
        // class receiver dispatches through instance methods
        // (ManagedBuffer's -class returned its metaclass).
        if let Some(name) = self.class_by_addr.get(&addr) {
            return Ok(ResolvedReceiver::Class {
                name: name.clone(),
                addr,
            });
        }
        let class = self
            .class_by_addr
            .get(&isa)
            .ok_or(BridgeError::UnknownReceiver(addr))?
            .clone();
        if let Some(&(_, handle)) = self.objects_by_addr.get(&addr) {
            return Ok(ResolvedReceiver::Object {
                class,
                handle,
                addr,
            });
        }
        Ok(ResolvedReceiver::GuestObject { class, addr })
    }

    // --- refcounting ---

    fn is_immortal(&self, addr: u64) -> bool {
        if self.class_by_addr.contains_key(&addr) {
            return true;
        }
        if let Ok(isa) = self.read_ptr(addr) {
            if isa == self.cfstring_isa {
                return true;
            }
        }
        false
    }

    /// Retain: bump the refcount. Nil, class objects, and CF
    /// constant strings are immortal and returned unchanged.
    pub fn retain(&mut self, addr: u64) -> u64 {
        if addr == 0 || self.is_immortal(addr) {
            return addr;
        }
        if self.objects_by_addr.contains_key(&addr) || self.guest_object_addrs.contains(&addr) {
            *self.refcounts.entry(addr).or_insert(1) += 1;
        }
        addr
    }

    /// Release: drop the refcount; at zero, zero weak slots,
    /// drop the object tables, and return (class, handle) so the
    /// caller can run host-side teardown. Region slots are not
    /// recycled (documented R1 limit).
    pub fn release(&mut self, addr: u64) -> Option<(String, u64)> {
        if addr == 0 || self.is_immortal(addr) {
            return None;
        }
        let count = self.refcounts.entry(addr).or_insert(1);
        *count -= 1;
        if *count > 0 {
            return None;
        }
        self.refcounts.remove(&addr);
        let weak_slots: Vec<u64> = self
            .weak_slots
            .iter()
            .filter(|(_, &obj)| obj == addr)
            .map(|(&slot, _)| slot)
            .collect();
        for slot in weak_slots {
            self.write_u64(slot, 0);
            self.weak_slots.remove(&slot);
        }
        self.associated.retain(|(obj, _), _| *obj != addr);
        self.guest_object_addrs.remove(&addr);
        if let Some((class, handle)) = self.objects_by_addr.remove(&addr) {
            self.objects_by_key.remove(&(class.clone(), handle));
            return Some((class, handle));
        }
        None
    }

    /// Whether `addr` is a live (not deallocated) object.
    pub fn is_live(&self, addr: u64) -> bool {
        addr != 0
            && (self.is_immortal(addr)
                || self.objects_by_addr.contains_key(&addr)
                || self.guest_object_addrs.contains(&addr))
    }

    /// Current refcount of a tracked object (1 for immortal or
    /// untracked addresses).
    pub fn refcount(&self, addr: u64) -> i64 {
        self.refcounts.get(&addr).copied().unwrap_or(1)
    }

    // --- autorelease pools ---

    pub fn pool_push(&mut self) -> u64 {
        self.pools.push(Vec::new());
        self.pools.len() as u64
    }

    pub fn pool_pop(&mut self, token: u64) -> Vec<(String, u64)> {
        let mut deallocated = Vec::new();
        while (self.pools.len() as u64) >= token && !self.pools.is_empty() {
            let pool = self.pools.pop().unwrap();
            for addr in pool.iter().rev() {
                if let Some(pair) = self.release(*addr) {
                    deallocated.push(pair);
                }
            }
        }
        deallocated
    }

    pub fn autorelease(&mut self, addr: u64) -> u64 {
        if let Some(pool) = self.pools.last_mut() {
            pool.push(addr);
        }
        addr
    }

    // --- weak references ---

    pub fn weak_init(&mut self, slot: u64, obj: u64) -> u64 {
        self.write_u64(slot, obj);
        if obj != 0 {
            self.weak_slots.insert(slot, obj);
        }
        obj
    }

    pub fn weak_load_retained(&mut self, slot: u64) -> u64 {
        let obj = self.read_ptr(slot).unwrap_or(0);
        if obj == 0 || !self.is_live(obj) {
            self.write_u64(slot, 0);
            self.weak_slots.remove(&slot);
            return 0;
        }
        self.retain(obj)
    }

    pub fn weak_copy(&mut self, dest: u64, src: u64) {
        let obj = self.read_ptr(src).unwrap_or(0);
        self.write_u64(dest, obj);
        if obj != 0 {
            self.weak_slots.insert(dest, obj);
        }
    }

    pub fn weak_destroy(&mut self, slot: u64) {
        self.weak_slots.remove(&slot);
        self.write_u64(slot, 0);
    }

    // --- associated objects, sync ---

    pub fn associated_get(&self, obj: u64, key: u64) -> u64 {
        self.associated.get(&(obj, key)).copied().unwrap_or(0)
    }

    pub fn associated_set(&mut self, obj: u64, key: u64, value: u64) {
        if value == 0 {
            if let Some(old) = self.associated.remove(&(obj, key)) {
                self.release(old);
            }
        } else {
            self.retain(value);
            if let Some(old) = self.associated.insert((obj, key), value) {
                self.release(old);
            }
        }
    }

    pub fn sync_enter(&mut self, obj: u64) -> i64 {
        *self.sync_counts.entry(obj).or_insert(0) += 1;
        0
    }

    pub fn sync_exit(&mut self, obj: u64) -> i64 {
        if let Some(count) = self.sync_counts.get_mut(&obj) {
            *count = count.saturating_sub(1);
        }
        0
    }

    // --- selectors ---

    /// Selector string for a SEL pointer (selrefs point at
    /// __objc_methname strings; interned selectors point at
    /// data-region copies).
    pub fn selector_name(&self, sel: u64) -> Result<String, BridgeError> {
        self.read_cstr(sel)
    }

    /// Intern a class or selector name for the dispatch
    /// tallies and cache; returns its stable id.
    pub fn intern_id(&mut self, name: &str) -> u32 {
        if let Some(&id) = self.intern_ids.get(name) {
            return id;
        }
        let id = self.intern_names.len() as u32;
        self.intern_names.push(name.to_string());
        self.intern_ids.insert(name.to_string(), id);
        id
    }

    /// Name for an interned id.
    pub fn intern_name(&self, id: u32) -> &str {
        self.intern_names
            .get(id as usize)
            .map(|s| s.as_str())
            .unwrap_or("")
    }

    /// Selector string for a SEL pointer, memoized by
    /// pointer: msgSend resolves the same SELs repeatedly.
    pub fn selector_name_cached(&mut self, sel: u64) -> Result<String, BridgeError> {
        if let Some(&id) = self.sel_cache.get(&sel) {
            return Ok(self.intern_name(id).to_string());
        }
        let name = self.read_cstr(sel)?;
        let id = self.intern_id(&name);
        self.sel_cache.insert(sel, id);
        Ok(name)
    }

    /// Tally one dispatch.
    pub fn log_dispatch(&mut self, class: &str, selector: &str, ok: bool) {
        let class_id = self.intern_id(class);
        let selector_id = self.intern_id(selector);
        *self
            .dispatch_counts
            .entry((class_id, selector_id, ok))
            .or_insert(0) += 1;
        self.dispatch_total += 1;
    }

    /// Tally one guest-IMP dispatch.
    pub fn log_guest_imp(&mut self, class: &str, selector: &str) {
        let class_id = self.intern_id(class);
        let selector_id = self.intern_id(selector);
        *self
            .guest_imp_counts
            .entry((class_id, selector_id))
            .or_insert(0) += 1;
    }

    /// Tally one survey-trap dispatch.
    pub fn log_trap(&mut self, class: &str, selector: &str) {
        let class_id = self.intern_id(class);
        let selector_id = self.intern_id(selector);
        *self.trap_counts.entry((class_id, selector_id)).or_insert(0) += 1;
    }

    /// Note a method-table change; memoized resolutions
    /// from earlier epochs stop applying.
    pub fn bump_method_epoch(&mut self) {
        self.method_epoch += 1;
    }

    /// Memoized resolution for a dispatch key, when the
    /// cache epoch is current.
    pub fn dispatch_cache_get(&self, key: (u32, u32, bool, bool)) -> Option<CachedResolution> {
        if self.dispatch_cache_epoch != self.method_epoch {
            return None;
        }
        self.dispatch_cache.get(&key).cloned()
    }

    /// Memoize a dispatch resolution under the current
    /// method epoch, clearing stale entries first.
    pub fn dispatch_cache_put(
        &mut self,
        key: (u32, u32, bool, bool),
        resolution: CachedResolution,
    ) {
        if self.dispatch_cache_epoch != self.method_epoch {
            self.dispatch_cache.clear();
            self.dispatch_cache_epoch = self.method_epoch;
        }
        self.dispatch_cache.insert(key, resolution);
    }

    /// Intern a selector name: returns a stable SEL pointer.
    pub fn intern_selector(&mut self, name: &str) -> u64 {
        if let Some(&addr) = self.selectors.get(name) {
            return addr;
        }
        let mut bytes = name.as_bytes().to_vec();
        bytes.push(0);
        let addr = self.data_slot(&bytes);
        self.selectors.insert(name.to_string(), addr);
        addr
    }

    // --- callback stack ---

    /// Reserve a callback-stack slice for one nested guest call.
    fn callback_slice(&mut self) -> Option<u64> {
        if self.callback_sp < self.callback_top - CALLBACK_STACK_BYTES as u64 + CALLBACK_SLICE {
            return None;
        }
        self.callback_sp -= CALLBACK_SLICE;
        Some(self.callback_sp + CALLBACK_SLICE)
    }

    fn callback_release(&mut self) {
        self.callback_sp += CALLBACK_SLICE;
    }

    /// Enter guest code at `addr` with integer arguments in
    /// x0.. and double arguments in v0.., on a callback-stack
    /// slice. Used for initializers, block invokes, and (in R2)
    /// guest IMP calls. The bridge must be active.
    pub fn call_guest_fn(
        &mut self,
        addr: u64,
        int_args: &[u64],
        float_args: &[f64],
    ) -> Result<u64, BridgeError> {
        // Targets come from guest memory and registers
        // (initializers, block helpers, atexit handlers),
        // where arm64e code may have signed them. The host
        // calls the canonical address.
        let addr = guest_memory::pac::strip_pac(addr);
        let stack_top = self
            .callback_slice()
            .ok_or_else(|| BridgeError::InvalidState("callback stack exhausted".into()))?;
        let mut state = GuestState {
            pc: addr,
            sp: stack_top,
            ..Default::default()
        };
        for (i, arg) in int_args.iter().enumerate().take(8) {
            state.set_x(i, *arg);
        }
        for (i, arg) in float_args.iter().enumerate().take(8) {
            state.set_f64(i, *arg);
        }
        let result = enter_guest(&mut state);
        self.callback_release();
        result.map_err(BridgeError::from)
    }

    /// Call a guest IMP as a method: x0 = self, x1 = _cmd,
    /// x2-x7 and v0-v7 from `args`, x8 = `stret_dest` (0 for a
    /// non-stret send), stack arguments at the new SP. Returns
    /// the IMP's x0, x1, and v0-v7. The bridge must be active.
    pub fn call_guest_method(
        &mut self,
        imp: u64,
        self_addr: u64,
        sel_addr: u64,
        args: &MsgSendArgs,
        stret_dest: u64,
    ) -> Result<GuestReturn, BridgeError> {
        let imp = guest_memory::pac::strip_pac(imp);
        let stack_top = self
            .callback_slice()
            .ok_or_else(|| BridgeError::InvalidState("callback stack exhausted".into()))?;
        // Stack arguments sit at the call-time SP in 8-byte
        // slots; reserve 64 bytes for them below the slice top.
        let sp = stack_top - 64;
        for (i, slot) in args.stack.iter().enumerate() {
            self.write_u64(sp + (i as u64) * 8, *slot);
        }
        let mut state = GuestState {
            pc: imp,
            sp,
            ..Default::default()
        };
        state.set_x(0, self_addr);
        state.set_x(1, sel_addr);
        for (i, arg) in args.ints.iter().enumerate() {
            state.set_x(2 + i, *arg);
        }
        state.set_x(8, stret_dest);
        state.vregs = args.floats;
        if trace_enabled() {
            eprintln!(
                "trace: guest IMP {imp:#x} self {self_addr:#x} sel {}",
                self.selector_name_of(sel_addr).unwrap_or_default()
            );
        }
        let result = enter_guest(&mut state);
        self.callback_release();
        result.map_err(BridgeError::from)?;
        self.guest_imp_calls += 1;
        Ok(GuestReturn {
            x0: state.x(0),
            x1: state.x(1),
            v: state.vregs,
        })
    }

    /// Invoke a guest block: call its invoke pointer with the
    /// block as x0 followed by `int_args`.
    pub fn call_guest_block(
        &mut self,
        block: u64,
        int_args: &[u64],
        float_args: &[f64],
    ) -> Result<u64, BridgeError> {
        let invoke = self.read_ptr(block + 16)?;
        let mut args = vec![block];
        args.extend_from_slice(int_args);
        self.call_guest_fn(invoke, &args, float_args)
    }

    /// Copy a block to the heap (objc_retainBlock semantics):
    /// global and malloc blocks are retained; stack blocks are
    /// copied into the guest-object region and their copy helper
    /// runs.
    pub fn copy_block(&mut self, block: u64) -> Result<u64, BridgeError> {
        if block == 0 {
            return Ok(0);
        }
        let isa = self.read_ptr(block)?;
        if isa == self.global_block_isa || isa == self.malloc_block_isa {
            return Ok(self.retain(block));
        }
        let flags = self.read_u64(block + 8)? as u32;
        let descriptor = self.read_ptr(block + 24)?;
        let size = self.read_u64(descriptor + 8)? as usize;
        let size = (size.max(32) + 15) & !15;
        let aligned = (self.guest_object_next + 15) & !15;
        self.guest_object_next = aligned + size;
        let dst = self.guest_object_base + aligned as u64;
        let bytes = self.read_bytes(block, size)?;
        self.write_bytes(dst, &bytes)?;
        self.write_u64(dst, self.malloc_block_isa);
        self.guest_object_addrs.insert(dst);
        self.refcounts.insert(dst, 1);
        const BLOCK_HAS_COPY_DISPOSE: u32 = 1 << 25;
        if flags & BLOCK_HAS_COPY_DISPOSE != 0 {
            let copy_helper = self.read_ptr(descriptor + 16)?;
            if copy_helper != 0 {
                self.call_guest_fn(copy_helper, &[dst, block], &[])?;
            }
        }
        Ok(dst)
    }

    /// Release a block (__Block_release semantics): global
    /// blocks are immortal; malloc blocks drop a reference
    /// and run their dispose helper at zero.
    pub fn release_block(&mut self, block: u64) -> Result<(), BridgeError> {
        if block == 0 {
            return Ok(());
        }
        let isa = self.read_ptr(block)?;
        if isa == self.global_block_isa {
            return Ok(());
        }
        if isa != self.malloc_block_isa {
            // Stack block release is a no-op in practice
            // (the copy helper owns heap copies).
            return Ok(());
        }
        let count = self.refcounts.get(&block).copied().unwrap_or(1) - 1;
        if count > 0 {
            self.refcounts.insert(block, count);
            return Ok(());
        }
        self.refcounts.remove(&block);
        self.guest_object_addrs.remove(&block);
        let flags = self.read_u64(block + 8)? as u32;
        const BLOCK_HAS_COPY_DISPOSE: u32 = 1 << 25;
        if flags & BLOCK_HAS_COPY_DISPOSE != 0 {
            let descriptor = self.read_ptr(block + 24)?;
            let dispose_helper = self.read_ptr(descriptor + 24)?;
            if dispose_helper != 0 {
                self.call_guest_fn(dispose_helper, &[block], &[])?;
            }
        }
        Ok(())
    }

    /// A host block guest code can call: its invoke pointer is
    /// a HOST_BLOCK trap stub, so calling it records the first
    /// four integer arguments (x1-x4) for the host. Returns
    /// (block address, host block index). Slots recycle after
    /// HOST_BLOCK_SLOTS blocks; recorded calls are consumed
    /// synchronously by the creator, so reuse is safe.
    pub fn make_host_block(&mut self) -> (u64, u64) {
        let index = self.next_host_block % HOST_BLOCK_SLOTS;
        self.next_host_block += 1;
        self.host_block_calls.retain(|(i, _)| *i != index);
        let mut descriptor = [0u8; 16];
        descriptor[8..16].copy_from_slice(&32u64.to_le_bytes());
        let descriptor_addr = self.data_slot(&descriptor);
        let aligned = (self.guest_object_next + 15) & !15;
        self.guest_object_next = aligned + 32;
        let addr = self.guest_object_base + aligned as u64;
        self.write_u64(addr, self.global_block_isa);
        // BLOCK_IS_GLOBAL (1<<28); no copy/dispose, no signature.
        self.write_u64(addr + 8, 1 << 28);
        self.write_u64(addr + 16, self.stub_addr(kind::HOST_BLOCK, index));
        self.write_u64(addr + 24, descriptor_addr);
        self.guest_object_addrs.insert(addr);
        (addr, index)
    }

    /// The arguments recorded for a host block call, consuming
    /// the record.
    pub fn take_host_block_call(&mut self, index: u64) -> Option<[u64; 4]> {
        let position = self.host_block_calls.iter().position(|(i, _)| *i == index)?;
        Some(self.host_block_calls.remove(position).1)
    }
}

/// Registers a guest IMP returns: x0, x1 (pair returns), and
/// v0-v7 (double and HFA struct returns). Stret returns are
/// already written to the destination buffer.
#[derive(Debug, Clone, Copy)]
pub struct GuestReturn {
    pub x0: u64,
    pub x1: u64,
    pub v: [u128; 8],
}

/// One message send, resolved for the dispatcher.
pub struct MsgCall {
    /// Receiver class name (the class itself for class methods).
    pub class: String,
    pub is_class_method: bool,
    /// Host handle for HLE objects; the guest address for guest
    /// objects; `None` for class receivers and CF strings.
    pub object: Option<u64>,
    /// Guest address of the receiver (class struct address for
    /// class receivers, CF string struct address for CF strings).
    pub object_addr: u64,
    pub selector: String,
    pub args: MsgSendArgs,
    /// Super dispatch: start lookup at this class. `None` for
    /// ordinary sends.
    pub super_class: Option<String>,
    /// Stret destination buffer (x8) for `_objc_msgSend_stret`
    /// sends; 0 for ordinary sends. A guest IMP writes its
    /// struct return there directly.
    pub stret_dest: u64,
}

/// Production message routing. Implementations route (class,
/// selector) to framework runtimes. Guest-object results are
/// returned as `MsgSendResult::Value(address)`; HLE objects as
/// `MsgSendResult::Object { class, handle }`.
pub trait DirectDispatcher {
    fn dispatch(
        &mut self,
        core: &mut BridgeCore,
        call: &MsgCall,
    ) -> Result<MsgSendResult, BridgeError>;

    /// Host-side teardown when an object's refcount reaches zero.
    fn dealloc(&mut self, _core: &mut BridgeCore, _class: &str, _handle: u64) {}

    /// Materialize a class by name on first lookup
    /// (`objc_getClass` and friends): the full SDK surface
    /// registers lazily instead of up front, so launch only
    /// pays for classes the app touches. Returns the class
    /// struct address, or 0 when the name is not a known
    /// class.
    fn ensure_class(&mut self, _core: &mut BridgeCore, _name: &str) -> u64 {
        0
    }
}

/// C-function implementations for `kind::C_FN` stubs. The handler
/// reads arguments from `gate.x`/`gate.v` and writes results
/// back into the gate (x0, x1, v0-v7; struct returns through the
/// x8 buffer).
pub trait CFnHandler {
    fn call_c_fn(
        &mut self,
        core: &mut BridgeCore,
        index: u32,
        gate: &mut DirectGate,
    ) -> Result<(), BridgeError>;
}

thread_local! {
    static ACTIVE: Cell<*mut DirectBridge> = const { Cell::new(std::ptr::null_mut()) };
}

/// The direct bridge: core state plus the production dispatcher
/// and C-function handler.
pub struct DirectBridge {
    pub core: BridgeCore,
    dispatcher: Box<dyn DirectDispatcher>,
    c_fns: Box<dyn CFnHandler>,
}

/// RAII guard: while held, `hle_direct_entry` routes stub calls
/// to this bridge.
pub struct ActiveGuard {
    previous: *mut DirectBridge,
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        ACTIVE.with(|cell| cell.set(self.previous));
    }
}

impl DirectBridge {
    pub fn new(
        dispatcher: Box<dyn DirectDispatcher>,
        c_fns: Box<dyn CFnHandler>,
    ) -> Result<Self, BridgeError> {
        Ok(Self {
            core: BridgeCore::new()?,
            dispatcher,
            c_fns,
        })
    }

    /// Make this bridge the target of stub calls on this thread.
    pub fn activate(&mut self) -> ActiveGuard {
        let ptr = self as *mut DirectBridge;
        let previous = ACTIVE.with(|cell| cell.replace(ptr));
        ActiveGuard { previous }
    }

    /// Enter guest code at `addr` (see `BridgeCore::call_guest_fn`).
    pub fn call_guest_fn(
        &mut self,
        addr: u64,
        int_args: &[u64],
        float_args: &[f64],
    ) -> Result<u64, BridgeError> {
        self.core.call_guest_fn(addr, int_args, float_args)
    }

    fn fatal(&mut self, gate: &mut DirectGate, message: String) {
        self.core.traps.push(message.clone());
        self.core.fatal = Some(message);
        gate.x[0] = 0xf17a1;
        if self.core.abort_lr != 0 {
            gate.lr = self.core.abort_lr;
        }
    }

    fn handle(&mut self, gate: &mut DirectGate) {
        self.core.calls += 1;
        match gate.kind {
            kind::MSGSEND => self.handle_msgsend(gate, false, false, false),
            kind::MSGSEND_STRET => self.handle_msgsend(gate, false, true, false),
            kind::MSGSEND_SUPER => self.handle_msgsend(gate, true, false, false),
            kind::MSGSEND_SUPER_STRET => self.handle_msgsend(gate, true, true, false),
            kind::MSGSEND_SUPER2 => self.handle_msgsend(gate, true, false, true),
            kind::MSGSEND_SUPER2_STRET => self.handle_msgsend(gate, true, true, true),
            kind::RUNTIME_FN => self.handle_runtime_fn(gate),
            kind::C_FN => {
                let index = gate.index as u32;
                let Self { core, c_fns, .. } = self;
                if let Err(e) = c_fns.call_c_fn(core, index, gate) {
                    self.fatal(gate, format!("C function {index}: {e}"));
                }
            }
            kind::HOST_BLOCK => {
                let args = [gate.x[1], gate.x[2], gate.x[3], gate.x[4]];
                self.core.host_block_calls.push((gate.index, args));
                gate.x[0] = 0;
            }
            kind::BULK_TRAP => {
                // Unimplemented import: record the hit under its
                // symbol name and return zero. Struct returns
                // write through x8; zero that buffer when it
                // points at writable guest memory.
                let name = self
                    .core
                    .bulk_stub_name(gate.index)
                    .unwrap_or("<bulk slot>")
                    .to_string();
                let hits = self.core.bulk_trap_hits.entry(name.clone()).or_insert(0);
                *hits += 1;
                if *hits == 1 && trace_enabled() {
                    eprintln!("trace: bulk trap {name}");
                }
                let dest = gate.x[8];
                gate.x[0] = 0;
                gate.x[1] = 0;
                gate.v = [0; 8];
                if dest != 0 && self.core.is_stret_buffer(dest) {
                    // x8 is a struct-return buffer only for
                    // stret calls; for other calls it holds
                    // whatever the caller left there. Zero
                    // only a plausible buffer.
                    let room = self.core.writable_room(dest).min(48);
                    if room > 0 {
                        let _ = self.core.write_bytes(dest, &vec![0u8; room]);
                    }
                }
            }
            other => {
                self.fatal(gate, format!("unknown stub kind {other}"));
            }
        }
    }

    fn zero_result(&self, gate: &mut DirectGate, stret: bool) {
        gate.x[0] = 0;
        gate.x[1] = 0;
        gate.v = [0; 8];
        if stret {
            let dest = gate.x[8];
            if dest != 0 {
                if self.core.is_stret_buffer(dest) {
                    let room = self.core.writable_room(dest).min(48);
                    if room > 0 {
                        let _ = self.core.write_bytes(dest, &vec![0u8; room]);
                    }
                }
                gate.x[0] = dest;
            }
        }
    }

    fn handle_msgsend(&mut self, gate: &mut DirectGate, is_super: bool, stret: bool, super2: bool) {

        // Resolve receiver and super start class.
        let (receiver, super_start) = if is_super {
            let super_ptr = gate.x[0];
            let receiver = match self.core.read_ptr(super_ptr) {
                Ok(r) => r,
                Err(e) => {
                    self.fatal(gate, format!("msgSendSuper: {e}"));
                    return;
                }
            };
            let super_class_addr = self.core.read_ptr(super_ptr + 8).unwrap_or(0);
            let start = if super_class_addr == 0 {
                None
            } else {
                match self.core.class_name(super_class_addr) {
                    Some(name) => {
                        let name = name.to_string();
                        if super2 {
                            self.core.superclass_name(&name).map(|s| s.to_string())
                        } else {
                            Some(name)
                        }
                    }
                    None => {
                        self.fatal(
                            gate,
                            format!("msgSendSuper: unknown super class {super_class_addr:#x}"),
                        );
                        return;
                    }
                }
            };
            (receiver, start)
        } else {
            (gate.x[0], None)
        };
        if receiver == 0 {
            self.zero_result(gate, stret);
            return;
        }
        let selector = match self.core.selector_name_cached(gate.x[1]) {
            Ok(s) => s,
            Err(e) => {
                self.fatal(gate, format!("msgSend: {e}"));
                return;
            }
        };
        let resolved = match self.core.resolve_receiver(receiver) {
            Ok(r) => r,
            Err(e) => {
                let isa = self.core.read_ptr(receiver).unwrap_or(0);
                let isa_name = self.core.class_name(isa).map(|s| s.to_string());
                self.fatal(
                    gate,
                    format!("msgSend {selector}: {e} (isa {isa:#x} name {isa_name:?})"),
                );
                return;
            }
        };
        let (class, is_class_method, object, object_addr) = match &resolved {
            ResolvedReceiver::Class { name, addr } => (name.clone(), true, None, *addr),
            ResolvedReceiver::Object { class, handle, addr } => {
                (class.clone(), false, Some(*handle), *addr)
            }
            ResolvedReceiver::GuestObject { class, addr } => {
                (class.clone(), false, Some(*addr), *addr)
            }
            ResolvedReceiver::CFString { addr } => ("NSString".to_string(), false, None, *addr),
        };
        let super_start = if is_super && super_start.is_none() {
            self.core.superclass_name(&class).map(|s| s.to_string())
        } else {
            super_start
        };
        // Variadic arguments: Darwin arm64 passes them on the
        // stack starting at the call-time stack pointer.
        let mut stack = [0u64; 8];
        for (i, slot) in stack.iter_mut().enumerate() {
            *slot = self.core.read_u64(gate.sp + (i as u64) * 8).unwrap_or(0);
        }
        let call = MsgCall {
            class: class.clone(),
            is_class_method,
            object,
            object_addr,
            selector: selector.clone(),
            args: MsgSendArgs {
                ints: [gate.x[2], gate.x[3], gate.x[4], gate.x[5], gate.x[6], gate.x[7]],
                floats: gate.v,
                stack,
            },
            super_class: super_start,
            // arm64: x8 is the indirect-result register and
            // plain objc_msgSend forwards it; struct returns
            // over 16 bytes (e.g. CMTime) arrive through x8
            // without the stret stub. Forward it always; the
            // dispatcher decides by return type whether it is
            // a real destination.
            stret_dest: gate.x[8],
        };
        let Self {
            core, dispatcher, ..
        } = self;
        let result = dispatcher.dispatch(core, &call);
        match result {
            Ok(result) => {
                self.core.log_dispatch(&class, &selector, true);
                self.apply_result(gate, result, stret);
            }
            Err(BridgeError::UnknownSelector { class, selector }) => {
                self.core.log_dispatch(&class, &selector, false);
                self.core.unknown_dispatches.push((class, selector));
                self.zero_result(gate, stret);
            }
            Err(BridgeError::UnknownClass(name)) => {
                self.core.log_dispatch(&class, &selector, false);
                self.core.unknown_dispatches.push((name, selector));
                self.zero_result(gate, stret);
            }
            Err(BridgeError::Dispatch(message)) => {
                // An HLE implementation exists but failed on
                // this object or arguments. Bulk contract:
                // record it and return zero so the guest
                // keeps running; the census counts it.
                self.core.log_dispatch(&class, &selector, false);
                self.core
                    .traps
                    .push(format!("dispatch failed, returned zero: {message}"));
                self.zero_result(gate, stret);
            }
            Err(e) => {
                self.core.log_dispatch(&class, &selector, false);
                self.fatal(gate, format!("dispatch: {e}"));
            }
        }
    }

    fn apply_result(&mut self, gate: &mut DirectGate, result: MsgSendResult, stret: bool) {
        let dest = gate.x[8];
        let write_struct = |core: &BridgeCore, doubles: &[f64]| {
            let mut bytes = Vec::new();
            for d in doubles {
                bytes.extend_from_slice(&d.to_le_bytes());
            }
            let _ = core.write_bytes(dest, &bytes);
        };
        match result {
            MsgSendResult::AffineTransform(a, b, c, d, tx, ty) => {
                if stret {
                    write_struct(&self.core, &[a, b, c, d, tx, ty]);
                    gate.x[0] = dest;
                } else {
                    self.core.traps.push(
                        "CGAffineTransform returned from a non-stret send".to_string(),
                    );
                    gate.x[0] = 0;
                }
            }
            MsgSendResult::Void => {
                gate.x[0] = 0;
            }
            MsgSendResult::StructWritten => {
                // A guest IMP already wrote the struct return
                // to the stret destination (x8).
                gate.x[0] = dest;
            }
            MsgSendResult::Value(v) => {
                if stret {
                    self.core.traps.push(
                        "stret send returned a scalar; destination zeroed".to_string(),
                    );
                    let _ = self.core.write_bytes(dest, &[0u8; 48]);
                    gate.x[0] = dest;
                } else {
                    gate.x[0] = v;
                }
            }
            MsgSendResult::Pair(a, b) => {
                gate.x[0] = a;
                gate.x[1] = b;
            }
            MsgSendResult::Object { class, handle } => {
                gate.x[0] = self.core.object_addr_for(&class, handle);
            }
            MsgSendResult::Double(d) => {
                if stret {
                    write_struct(&self.core, &[d]);
                    gate.x[0] = dest;
                } else {
                    gate.v[0] = d.to_bits() as u128;
                }
            }
            MsgSendResult::Float(f) => {
                if stret {
                    write_struct(&self.core, &[f64::from(f)]);
                    gate.x[0] = dest;
                } else {
                    gate.v[0] = f.to_bits() as u128;
                }
            }
            MsgSendResult::Point(x, y) => {
                if stret {
                    write_struct(&self.core, &[x, y]);
                    gate.x[0] = dest;
                } else {
                    gate.v[0] = x.to_bits() as u128;
                    gate.v[1] = y.to_bits() as u128;
                }
            }
            MsgSendResult::Size(width, height) => {
                if stret {
                    write_struct(&self.core, &[width, height]);
                    gate.x[0] = dest;
                } else {
                    gate.v[0] = width.to_bits() as u128;
                    gate.v[1] = height.to_bits() as u128;
                }
            }
            MsgSendResult::Rect(x, y, width, height) => {
                if stret {
                    write_struct(&self.core, &[x, y, width, height]);
                    gate.x[0] = dest;
                } else {
                    gate.v[0] = x.to_bits() as u128;
                    gate.v[1] = y.to_bits() as u128;
                    gate.v[2] = width.to_bits() as u128;
                    gate.v[3] = height.to_bits() as u128;
                }
            }
        }
    }

    fn dispatch_simple(
        &mut self,
        class: &str,
        is_class_method: bool,
        object: Option<u64>,
        object_addr: u64,
        selector: &str,
    ) -> Result<MsgSendResult, BridgeError> {
        let call = MsgCall {
            class: class.to_string(),
            is_class_method,
            object,
            object_addr,
            selector: selector.to_string(),
            args: MsgSendArgs {
                ints: [0; 6],
                floats: [0; 8],
                stack: [0; 8],
            },
            super_class: None,
            stret_dest: 0,
        };
        let Self {
            core, dispatcher, ..
        } = self;
        dispatcher.dispatch(core, &call)
    }

    /// `objc_opt_isKindOfClass`: walk the receiver's
    /// superclass chain (HLE and guest classes alike).
    fn opt_is_kind_of_class(&mut self, object: u64, class_addr: u64) -> bool {
        if object == 0 || class_addr == 0 {
            return false;
        }
        let Some(target) = self.core.class_name(class_addr).map(|s| s.to_string()) else {
            return false;
        };
        let start = match self.core.resolve_receiver(object) {
            Ok(ResolvedReceiver::Class { name, .. }) => name,
            Ok(ResolvedReceiver::Object { class, .. }) => class,
            Ok(ResolvedReceiver::GuestObject { class, .. }) => class,
            Ok(ResolvedReceiver::CFString { .. }) => "NSString".to_string(),
            Err(_) => return false,
        };
        let mut current = Some(start);
        for _ in 0..64 {
            let Some(name) = current else { break };
            if name == target {
                return true;
            }
            current = self
                .core
                .guest_class(&name)
                .and_then(|g| g.superclass_name.clone())
                .or_else(|| self.core.superclass_name(&name).map(|s| s.to_string()));
        }
        false
    }

    /// `objc_opt_respondsToSelector`: guest method lists
    /// first, then the dispatcher's own
    /// `respondsToSelector:` answer.
    fn opt_responds_to_selector(&mut self, object: u64, selector: u64) -> bool {
        if object == 0 || selector == 0 {
            return false;
        }
        let Ok(selector_name) = self.core.selector_name(selector) else {
            return false;
        };
        let (class, is_class_method, handle) = match self.core.resolve_receiver(object) {
            Ok(ResolvedReceiver::Class { name, .. }) => (name, true, None),
            Ok(ResolvedReceiver::Object { class, handle, .. }) => (class, false, Some(handle)),
            Ok(ResolvedReceiver::GuestObject { class, addr }) => (class, false, Some(addr)),
            Ok(ResolvedReceiver::CFString { .. }) => ("NSString".to_string(), false, None),
            Err(_) => return false,
        };
        let mut current = Some(class.clone());
        for _ in 0..64 {
            let Some(name) = current else { break };
            if self
                .core
                .guest_imp_in_class(&name, &selector_name, is_class_method)
                .is_some()
            {
                return true;
            }
            current = self
                .core
                .guest_class(&name)
                .and_then(|g| g.superclass_name.clone())
                .or_else(|| self.core.superclass_name(&name).map(|s| s.to_string()));
        }
        let call = MsgCall {
            class,
            is_class_method,
            object: handle,
            object_addr: object,
            selector: "respondsToSelector:".to_string(),
            args: MsgSendArgs {
                ints: [selector, 0, 0, 0, 0, 0],
                floats: [0; 8],
                stack: [0; 8],
            },
            super_class: None,
            stret_dest: 0,
        };
        let Self {
            core, dispatcher, ..
        } = self;
        matches!(
            dispatcher.dispatch(core, &call),
            Ok(MsgSendResult::Value(v)) if v != 0
        )
    }

    fn result_addr(&mut self, result: MsgSendResult) -> u64 {
        match result {
            MsgSendResult::Value(v) => v,
            MsgSendResult::Object { class, handle } => self.core.object_addr_for(&class, handle),
            _ => 0,
        }
    }

    fn alloc_class(&mut self, class_addr: u64) -> Result<u64, BridgeError> {
        let name = self
            .core
            .class_name(class_addr)
            .map(|s| s.to_string())
            .ok_or(BridgeError::UnknownReceiver(class_addr))?;
        let result = self.dispatch_simple(&name, true, None, class_addr, "alloc")?;
        Ok(self.result_addr(result))
    }

    fn release_and_teardown(&mut self, addr: u64) {
        if let Some((class, handle)) = self.core.release(addr) {
            let Self {
                core, dispatcher, ..
            } = self;
            dispatcher.dealloc(core, &class, handle);
        }
    }

    fn handle_runtime_fn(&mut self, gate: &mut DirectGate) {
        use runtime_fn as rf;
        let x0 = gate.x[0];
        let x1 = gate.x[1];
        let x2 = gate.x[2];
        let x3 = gate.x[3];
        match gate.index {
            rf::RETAIN => gate.x[0] = self.core.retain(x0),
            rf::RELEASE => {
                self.release_and_teardown(x0);
                gate.x[0] = 0;
            }
            rf::AUTORELEASE => gate.x[0] = self.core.autorelease(x0),
            rf::RETAIN_AUTORELEASE => {
                self.core.retain(x0);
                gate.x[0] = self.core.autorelease(x0);
            }
            rf::RETAIN_AUTORELEASED_RETURN_VALUE => gate.x[0] = self.core.retain(x0),
            rf::AUTORELEASE_RETURN_VALUE => gate.x[0] = self.core.autorelease(x0),
            rf::UNSAFE_CLAIM_AUTORELEASED_RETURN_VALUE => gate.x[0] = x0,
            rf::STORE_STRONG => {
                let old = self.core.read_ptr(x0).unwrap_or(0);
                self.core.retain(x1);
                self.core.write_u64(x0, x1);
                self.release_and_teardown(old);
                gate.x[0] = x1;
            }
            rf::ALLOC => match self.alloc_class(x0) {
                Ok(addr) => gate.x[0] = addr,
                Err(e) => self.fatal(gate, format!("objc_alloc: {e}")),
            },
            rf::ALLOC_INIT => match self.alloc_class(x0) {
                Ok(addr) => {
                    if addr == 0 {
                        gate.x[0] = 0;
                    } else {
                        match self.core.resolve_receiver(addr) {
                            Ok(ResolvedReceiver::Object { class, handle, .. }) => {
                                match self.dispatch_simple(&class, false, Some(handle), addr, "init")
                                {
                                    Ok(result) => gate.x[0] = self.result_addr(result),
                                    Err(e) => self.fatal(gate, format!("objc_alloc_init: {e}")),
                                }
                            }
                            Ok(ResolvedReceiver::GuestObject { class, .. }) => {
                                match self.dispatch_simple(&class, false, Some(addr), addr, "init")
                                {
                                    Ok(result) => gate.x[0] = self.result_addr(result),
                                    Err(e) => self.fatal(gate, format!("objc_alloc_init: {e}")),
                                }
                            }
                            _ => gate.x[0] = addr,
                        }
                    }
                }
                Err(e) => self.fatal(gate, format!("objc_alloc_init: {e}")),
            },
            rf::AUTORELEASE_POOL_PUSH => gate.x[0] = self.core.pool_push(),
            rf::AUTORELEASE_POOL_POP => {
                for (class, handle) in self.core.pool_pop(x0) {
                    let Self {
                        core, dispatcher, ..
                    } = self;
                    dispatcher.dealloc(core, &class, handle);
                }
                gate.x[0] = 0;
            }
            rf::ENUMERATION_MUTATION => {
                self.fatal(
                    gate,
                    "objc_enumerationMutation: collection mutated during enumeration".into(),
                );
            }
            rf::RETAIN_BLOCK => match self.core.copy_block(x0) {
                Ok(addr) => gate.x[0] = addr,
                Err(e) => self.fatal(gate, format!("objc_retainBlock: {e}")),
            },
            rf::SET_PROPERTY_NONATOMIC
            | rf::SET_PROPERTY_NONATOMIC_COPY
            | rf::SET_PROPERTY_ATOMIC
            | rf::SET_PROPERTY_ATOMIC_COPY => {
                let copy = gate.index == rf::SET_PROPERTY_NONATOMIC_COPY
                    || gate.index == rf::SET_PROPERTY_ATOMIC_COPY;
                let slot = x0 + x3;
                let old = self.core.read_ptr(slot).unwrap_or(0);
                let stored = if copy && x2 != 0 {
                    match self.core.resolve_receiver(x2) {
                        Ok(ResolvedReceiver::Object { class, handle, .. }) => {
                            match self.dispatch_simple(&class, false, Some(handle), x2, "copy") {
                                Ok(result) => self.result_addr(result),
                                Err(_) => self.core.retain(x2),
                            }
                        }
                        Ok(ResolvedReceiver::CFString { .. }) => self.core.retain(x2),
                        _ => self.core.retain(x2),
                    }
                } else {
                    self.core.retain(x2)
                };
                self.core.write_u64(slot, stored);
                self.release_and_teardown(old);
                gate.x[0] = 0;
            }
            rf::COPY_WEAK => {
                self.core.weak_copy(x0, x1);
                gate.x[0] = 0;
            }
            rf::DESTROY_WEAK => {
                self.core.weak_destroy(x0);
                gate.x[0] = 0;
            }
            rf::INIT_WEAK => gate.x[0] = self.core.weak_init(x0, x1),
            rf::LOAD_WEAK_RETAINED => gate.x[0] = self.core.weak_load_retained(x0),
            rf::MOVE_WEAK => {
                self.core.weak_copy(x0, x1);
                self.core.weak_destroy(x1);
                gate.x[0] = 0;
            }
            rf::GET_ASSOCIATED_OBJECT => gate.x[0] = self.core.associated_get(x0, x1),
            rf::SET_ASSOCIATED_OBJECT => {
                self.core.associated_set(x0, x1, x2);
                gate.x[0] = 0;
            }
            rf::SYNC_ENTER => gate.x[0] = self.core.sync_enter(x0) as u64,
            rf::SYNC_EXIT => gate.x[0] = self.core.sync_exit(x0) as u64,
            rf::GET_CLASS | rf::LOOKUP_CLASS => {
                gate.x[0] = match self.core.read_cstr(x0) {
                    Ok(name) => match self.core.class_object(&name) {
                        Some(addr) => addr,
                        None => {
                            let Self {
                                core, dispatcher, ..
                            } = self;
                            dispatcher.ensure_class(core, &name)
                        }
                    },
                    Err(_) => 0,
                };
            }
            rf::GET_META_CLASS => {
                gate.x[0] = match self.core.read_cstr(x0) {
                    Ok(name) => match self.core.metaclass_object(&name) {
                        Some(addr) => addr,
                        None => {
                            let Self {
                                core, dispatcher, ..
                            } = self;
                            dispatcher.ensure_class(core, &name);
                            core.metaclass_object(&name).unwrap_or(0)
                        }
                    },
                    Err(_) => 0,
                };
            }
            rf::SEL_REGISTER_NAME => {
                gate.x[0] = match self.core.read_cstr(x0) {
                    Ok(name) => self.core.intern_selector(&name),
                    Err(_) => 0,
                };
            }
            rf::SEL_GET_NAME => gate.x[0] = x0,
            rf::OBJECT_GET_CLASS => {
                gate.x[0] = if x0 == 0 {
                    0
                } else {
                    match self.core.read_ptr(x0) {
                        Ok(isa) if isa == self.core.cfstring_isa => {
                            self.core.class_object("NSString").unwrap_or(0)
                        }
                        Ok(isa) => isa,
                        Err(_) => 0,
                    }
                };
            }
            rf::CLASS_GET_NAME => {
                gate.x[0] = match self.core.name_from_class_struct(x0) {
                    Ok(name) => self.core.intern_selector(&name),
                    Err(_) => 0,
                };
            }
            rf::CLASS_GET_SUPERCLASS => {
                gate.x[0] = self.core.read_ptr(x0 + 8).unwrap_or(0);
            }
            rf::CLASS_IS_META_CLASS => {
                gate.x[0] = u64::from(self.core.is_metaclass(x0));
            }
            rf::CLASS_GET_INSTANCE_SIZE => {
                gate.x[0] = match self.core.class_name(x0) {
                    Some(name) => self
                        .core
                        .guest_class(name)
                        .map(|g| g.instance_size)
                        .unwrap_or(16),
                    None => 0,
                };
            }
            rf::OPT_SELF => gate.x[0] = x0,
            rf::ALLOC_WITH_ZONE => match self.alloc_class(x0) {
                Ok(addr) => gate.x[0] = addr,
                Err(e) => self.fatal(gate, format!("objc_allocWithZone: {e}")),
            },
            rf::OPT_CLASS => {
                gate.x[0] = if x0 == 0 {
                    0
                } else {
                    match self.core.resolve_receiver(x0) {
                        Ok(ResolvedReceiver::Class { addr, .. }) => addr,
                        Ok(ResolvedReceiver::Object { class, .. }) => {
                            self.core.class_object(&class).unwrap_or(0)
                        }
                        Ok(ResolvedReceiver::GuestObject { addr, .. }) => {
                            self.core.read_ptr(addr).unwrap_or(0)
                        }
                        Ok(ResolvedReceiver::CFString { .. }) => {
                            self.core.class_object("NSString").unwrap_or(0)
                        }
                        Err(_) => self.core.read_ptr(x0).unwrap_or(0),
                    }
                };
            }
            rf::OPT_IS_KIND_OF_CLASS => {
                gate.x[0] = u64::from(self.opt_is_kind_of_class(x0, x1));
            }
            rf::OPT_RESPONDS_TO_SELECTOR => {
                gate.x[0] = u64::from(self.opt_responds_to_selector(x0, x1));
            }
            rf::ALLOCATE_CLASS_PAIR => {
                let name = self.core.read_cstr(x1).unwrap_or_default();
                gate.x[0] = self.core.allocate_class_pair(x0, &name, x2);
            }
            rf::REGISTER_CLASS_PAIR => {
                self.core.register_class_pair(x0);
                gate.x[0] = 0;
            }
            rf::DISPOSE_CLASS_PAIR => {
                self.core.dispose_class_pair(x0);
                gate.x[0] = 0;
            }
            rf::CLASS_ADD_METHOD => {
                let types = self.core.read_cstr(x3).unwrap_or_default();
                gate.x[0] = u64::from(self.core.class_add_method(x0, x1, x2, &types));
            }
            rf::CLASS_ADD_IVAR => {
                let name = self.core.read_cstr(x1).unwrap_or_default();
                let types = self.core.read_cstr(gate.x[4]).unwrap_or_default();
                gate.x[0] = u64::from(self.core.class_add_ivar(x0, &name, x2, x3, &types));
            }
            rf::CLASS_ADD_PROTOCOL => {
                gate.x[0] = u64::from(self.core.class_add_protocol(x0, x1));
            }
            rf::CLASS_GET_INSTANCE_METHOD => {
                gate.x[0] = self.core.get_method(x0, x1, false);
            }
            rf::CLASS_GET_CLASS_METHOD => {
                gate.x[0] = self.core.get_method(x0, x1, true);
            }
            rf::METHOD_EXCHANGE_IMPLEMENTATIONS => {
                self.core.method_exchange(x0, x1);
                gate.x[0] = 0;
            }
            rf::METHOD_GET_IMPLEMENTATION => {
                gate.x[0] = self.core.read_u64(x0 + 16).unwrap_or(0);
            }
            rf::METHOD_SET_IMPLEMENTATION => {
                gate.x[0] = self.core.method_set_imp(x0, x1);
            }
            rf::METHOD_GET_NAME => {
                gate.x[0] = self.core.read_ptr(x0).unwrap_or(0);
            }
            rf::METHOD_GET_TYPE_ENCODING => {
                gate.x[0] = self.core.read_ptr(x0 + 8).unwrap_or(0);
            }
            rf::SEL_IS_EQUAL => {
                let a = self.core.selector_name_of(x0);
                let b = self.core.selector_name_of(x1);
                gate.x[0] = u64::from(a.is_some() && a == b);
            }
            rf::GET_PROTOCOL => {
                let name = self.core.read_cstr(x0).unwrap_or_default();
                gate.x[0] = self.core.get_protocol(&name);
            }
            rf::ALLOCATE_PROTOCOL => {
                let name = self.core.read_cstr(x0).unwrap_or_default();
                gate.x[0] = self.core.allocate_protocol(&name);
            }
            rf::REGISTER_PROTOCOL => {
                self.core.register_protocol(x0);
                gate.x[0] = 0;
            }
            rf::PROTOCOL_ADD_METHOD_DESC => {
                let types = self.core.read_cstr(x2).unwrap_or_default();
                self.core
                    .protocol_add_method_desc(x0, x1, &types, x3 != 0, gate.x[4] != 0);
                gate.x[0] = 0;
            }
            rf::PROTOCOL_ADD_PROTOCOL => {
                self.core.protocol_add_protocol(x0, x1);
                gate.x[0] = 0;
            }
            rf::CLASS_CONFORMS_TO_PROTOCOL => {
                gate.x[0] = u64::from(self.core.class_conforms(x0, x1));
            }
            rf::CLASS_GET_INSTANCE_VARIABLE => {
                let name = self.core.read_cstr(x1).unwrap_or_default();
                gate.x[0] = self.core.get_instance_variable(x0, &name);
            }
            rf::IVAR_GET_OFFSET => {
                gate.x[0] = self.core.ivar_offset(x0);
            }
            rf::IVAR_GET_NAME => {
                gate.x[0] = self.core.ivar_name_addr(x0);
            }
            rf::IVAR_GET_TYPE_ENCODING => {
                gate.x[0] = self.core.ivar_types_addr(x0);
            }
            rf::READ_CLASS_PAIR => {
                gate.x[0] = u64::from(self.core.read_class_pair(x0, x1));
            }
            rf::REALIZE_CLASS_FROM_SWIFT => {
                // Register the Swift class pair (classes from
                // __objc_classlist are already realized; this
                // covers metadata-only Swift classes).
                let _ = self.core.realize_swift_class(x0);
                gate.x[0] = x0;
            }
            rf::ADD_LOAD_IMAGE_FUNC => {
                let images = self.core.dyld_images.clone();
                if x0 != 0 {
                    self.core.load_image_funcs.push(x0);
                    for image in &images {
                        let _ = self.core.call_guest_fn(x0, &[image.header, image.slide], &[]);
                    }
                }
                gate.x[0] = 0;
            }
            rf::CONSTRUCT_INSTANCE => {
                // Placement-construct: zero the instance and
                // stamp its isa. The storage is guest-owned.
                if x0 != 0 && x1 != 0 {
                    let size = self
                        .core
                        .class_name_of_addr(x0)
                        .and_then(|name| {
                            self.core
                                .guest_class(&name)
                                .map(|g| g.instance_size)
                        })
                        .unwrap_or(16);
                    if trace_enabled() {
                        eprintln!(
                            "trace: constructInstance cls {x0:#x} ({:?}) bytes {x1:#x} size {size}",
                            self.core.class_name_of_addr(x0)
                        );
                    }
                    let zeros = vec![0u8; size as usize];
                    self.core.write_bytes(x1, &zeros).ok();
                    self.core.write_u64(x1, x0);
                    gate.x[0] = x1;
                } else {
                    gate.x[0] = 0;
                }
            }
            rf::DESTRUCT_INSTANCE => {
                gate.x[0] = x0;
            }
            rf::SET_HOOK => {
                gate.x[0] = 0;
            }
            rf::CLASS_RESPONDS_TO_SELECTOR => {
                gate.x[0] = u64::from(self.core.class_responds(x0, x1));
            }
            rf::OBJECT_GET_CLASS_NAME => {
                let name = match self.core.resolve_receiver(x0) {
                    Ok(ResolvedReceiver::GuestObject { class, .. }) => class,
                    Ok(ResolvedReceiver::Object { class, .. }) => class,
                    Ok(ResolvedReceiver::Class { name, .. }) => name,
                    _ => String::new(),
                };
                let addr = self.core.data_alloc(name.len() + 1, 1);
                let mut bytes = name.as_bytes().to_vec();
                bytes.push(0);
                self.core.write_bytes(addr, &bytes).ok();
                gate.x[0] = addr;
            }
            rf::CREATE_INSTANCE => {
                // class_createInstance: zeroed instance of the
                // class (plus extra bytes), isa stamped.
                match self.core.class_name_of_addr(x0) {
                    Some(name) => {
                        let extra = x1 as usize;
                        match self.core.alloc_guest_object_sized(&name, extra) {
                            Ok(addr) => gate.x[0] = addr,
                            Err(e) => self.fatal(gate, format!("class_createInstance: {e}")),
                        }
                    }
                    None => gate.x[0] = 0,
                }
            }
            rf::COPY_IVAR_LIST => {
                gate.x[0] = self.core.copy_ivar_list(x0, x1);
            }
            rf::COPY_METHOD_LIST => {
                gate.x[0] = self.core.copy_method_list(x0, x1);
            }
            rf::GET_METHOD_IMPLEMENTATION => {
                let imp = self
                    .core
                    .class_name_of_addr(x0)
                    .and_then(|class| {
                        let selector = self.core.selector_name_of(x1)?;
                        let is_class = self.core.metaclass_addrs.contains(&x0);
                        self.core
                            .find_method(&class, &selector, is_class)
                            .map(|m| m.imp)
                    })
                    .unwrap_or(0);
                // Handed to guest code as a callable IMP.
                gate.x[0] = sign_imp(imp);
            }
            rf::SET_SUPERCLASS => {
                let old = self.core.read_ptr(x0 + 8).unwrap_or(0);
                if let Some(name) = self.core.class_name_of_addr(x0) {
                    let super_name = self.core.class_name_of_addr(x1);
                    if let Some(info) = self.core.classes.get_mut(&name) {
                        info.superclass = super_name.clone();
                    }
                    if let Some(guest) = self.core.guest_classes.get_mut(&name) {
                        guest.superclass_name = super_name;
                    }
                }
                self.core.write_u64(x0 + 8, x1);
                gate.x[0] = old;
            }
            rf::OBJECT_SET_CLASS => {
                let old = self.core.read_ptr(x0).unwrap_or(0);
                if x0 != 0 {
                    self.core.write_u64(x0, x1);
                }
                gate.x[0] = old;
            }
            rf::OBJECT_DISPOSE => {
                self.release_and_teardown(x0);
                gate.x[0] = x0;
            }
            rf::STORE_WEAK => {
                // objc_storeWeak(location, obj): register the
                // weak slot so dealloc zeroes it.
                if x0 != 0 {
                    self.core.write_u64(x0, x1);
                    if x1 != 0 {
                        self.core.weak_slots.insert(x0, x1);
                    } else {
                        self.core.weak_slots.remove(&x0);
                    }
                }
                gate.x[0] = x1;
            }
            rf::PROTOCOL_CONFORMS => {
                gate.x[0] = u64::from(self.core.protocol_conforms_by_addr(x0, x1));
            }
            rf::PROTOCOL_GET_NAME => {
                gate.x[0] = self.core.protocol_name_addr(x0);
            }
            rf::RELEASE_X19 | rf::RELEASE_X20 | rf::RELEASE_X21 | rf::RELEASE_X28 => {
                // The stub saved x19-x28 in its frame after
                // the 240-byte gate record (stp pairs at
                // 240, 256, 272, 288, 304).
                let slot_offset = match gate.index {
                    rf::RELEASE_X19 => 240usize,
                    rf::RELEASE_X20 => 248,
                    rf::RELEASE_X21 => 256,
                    _ => 312,
                };
                let gate_ptr = gate as *mut DirectGate as *mut u8;
                let saved = unsafe {
                    std::ptr::read_unaligned(gate_ptr.add(slot_offset) as *const u64)
                };
                self.release_and_teardown(saved);
                unsafe {
                    std::ptr::write_unaligned(gate_ptr.add(slot_offset) as *mut u64, 0);
                }
                gate.x[0] = 0;
            }
            other => {
                self.fatal(gate, format!("unknown runtime function index {other}"));
            }
        }
    }
}

/// Host entry called by every direct stub. Routes to the active
/// bridge; a host panic becomes a fatal error instead of unwinding
/// into guest code.
extern "C" fn hle_direct_entry(gate: *mut DirectGate) {
    let gate = unsafe { &mut *gate };
    let ptr = ACTIVE.with(|cell| cell.get());
    if ptr.is_null() {
        gate.x[0] = 0;
        return;
    }
    let bridge = unsafe { &mut *ptr };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        bridge.handle(gate);
    }));
    if let Err(payload) = result {
        let detail = payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown payload".to_string());
        bridge.fatal(gate, format!("host panic in HLE dispatch: {detail}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Words emitted by the NDK assembler for the stub source
    /// (kind/index/host pool values are the test constants). The
    /// three `ldr` literal words (27, 29, 32) differ from the raw
    /// assembler output by one word of offset: the emitted stub
    /// pads the pool to an 8-byte boundary at byte 244. Word 33
    /// is `xpaci x16`, stripping PAC from the host entry address
    /// before the raw branch.
    const ASSEMBLER_WORDS: [u32; 61] = [
        0xd10643ff, 0xa90f53f3, 0xa9105bf5, 0xa91163f7, 0xa9126bf9, 0xa91373fb, 0xa9147bfd,
        0xa9152be9, 0xa91633eb, 0xa9173bed, 0xf900c3ef, 0xf9000be0, 0xf9000fe1, 0xf90013e2,
        0xf90017e3, 0xf9001be4, 0xf9001fe5, 0xf90023e6, 0xf90027e7, 0xf9002be8, 0xad0307e0,
        0xad040fe2, 0xad0517e4, 0xad061fe6, 0x910643e9, 0xf90073e9, 0xf90077fe, 0x58000449,
        0xf90003e9, 0x58000449, 0xf90007e9, 0x910003e0, 0x58000430, 0xdac143f0, 0xd63f0200,
        0xf9400be0, 0xf9400fe1, 0xf94013e2, 0xf94017e3, 0xf9401be4, 0xf9401fe5, 0xf94023e6,
        0xf94027e7, 0xf9402be8, 0xad4307e0, 0xad440fe2, 0xad4517e4, 0xad461fe6, 0xa9552be9,
        0xa95633eb, 0xa9573bed, 0xf940c3ef, 0xa94f53f3, 0xa9505bf5, 0xa95163f7, 0xa9526bf9,
        0xa95373fb, 0xf940a3fd, 0xf94077fe, 0x910643ff, 0xd65f03c0,
    ];

    #[test]
    fn stub_bytes_match_assembler() {
        // The assembler words are the FEAT_PAuth variant
        // (word 33 = xpaci x16).
        let stub = emit_direct_stub_with(
            0x1122_3344_5566_7788,
            0x99aa_bbcc_ddee_ff00,
            0x0102_0304_0506_0708,
            true,
        );
        for (i, want) in ASSEMBLER_WORDS.iter().enumerate() {
            let got = u32::from_le_bytes(stub[i * 4..i * 4 + 4].try_into().unwrap());
            assert_eq!(got, *want, "word {i}");
        }
        assert_eq!(
            u64::from_le_bytes(stub[244..252].try_into().unwrap()),
            0x1122_3344_5566_7788
        );
        assert_eq!(
            u64::from_le_bytes(stub[252..260].try_into().unwrap()),
            0x99aa_bbcc_ddee_ff00
        );
        assert_eq!(
            u64::from_le_bytes(stub[260..268].try_into().unwrap()),
            0x0102_0304_0506_0708
        );
    }

    #[test]
    fn stub_without_pauth_replaces_xpaci_with_nop() {
        // Without FEAT_PAuth xpaci is UNALLOCATED (SIGILL);
        // word 33 must be a NOP and every other word must
        // match the assembler variant.
        let stub = emit_direct_stub_with(
            0x1122_3344_5566_7788,
            0x99aa_bbcc_ddee_ff00,
            0x0102_0304_0506_0708,
            false,
        );
        for (i, want) in ASSEMBLER_WORDS.iter().enumerate() {
            let got = u32::from_le_bytes(stub[i * 4..i * 4 + 4].try_into().unwrap());
            let want = if i == 33 { enc_nop() } else { *want };
            assert_eq!(got, want, "word {i}");
        }
    }

    #[test]
    fn once_fastpath_stub_words_match_assembler() {
        // Words from the NDK assembler for each fast-stub
        // shape, with a slow target 0x100 bytes ahead of the
        // slot start. The slow branch sits at byte 24.
        let cases: [(FastpathTest, [u32; 7]); 4] = [
            (
                FastpathTest::GuardByte,
                [
                    0xb400_00c0, // cbz x0, slow
                    0x08df_fc09, // ldarb w9, [x0]
                    0x3400_0089, // cbz w9, slow
                    0xd503_201f, // nop
                    0xd280_0000, // mov x0, #0
                    0xd65f_03c0, // ret
                    0x1400_003a, // b slow_target
                ],
            ),
            (
                FastpathTest::WordEqOne,
                [
                    0xb400_00c0,
                    0xc8df_fc09, // ldar x9, [x0]
                    0xf100_053f, // cmp x9, #1
                    0x5400_0061, // b.ne slow
                    0xd280_0000,
                    0xd65f_03c0,
                    0x1400_003a,
                ],
            ),
            (
                FastpathTest::WordEqMinusOne,
                [
                    0xb400_00c0,
                    0xc8df_fc09,
                    0xb100_053f, // cmn x9, #1
                    0x5400_0061,
                    0xd280_0000,
                    0xd65f_03c0,
                    0x1400_003a,
                ],
            ),
            (
                FastpathTest::WordNonZero,
                [
                    0xb400_00c0,
                    0xc8df_fc09,
                    0xb400_0089, // cbz x9, slow
                    0xd503_201f,
                    0xd280_0000,
                    0xd65f_03c0,
                    0x1400_003a,
                ],
            ),
        ];
        for (test, want) in cases {
            let stub = emit_once_fastpath_stub(test, 0x100);
            for (i, want) in want.iter().enumerate() {
                let got = u32::from_le_bytes(stub[i * 4..i * 4 + 4].try_into().unwrap());
                assert_eq!(got, *want, "{test:?} word {i}");
            }
            for i in want.len()..FASTPATH_SLOT / 4 {
                let got = u32::from_le_bytes(stub[i * 4..i * 4 + 4].try_into().unwrap());
                assert_eq!(got, enc_nop(), "{test:?} padding word {i}");
            }
        }
    }

    #[test]
    fn once_fastpath_slow_branch_targets_normal_stub() {
        // Every fast stub's slow branch must land exactly on
        // its normal C_FN slot, and stub_addr must route the
        // five indices to the fast region while neighbours
        // (guard release/abort) stay on the normal slots.
        let core = BridgeCore::new().unwrap();
        for (position, (index, _)) in ONCE_FASTPATHS.iter().enumerate() {
            let fast = core.stub_addr(kind::C_FN, *index);
            let slow = core.once_slow_stub_addr(*index);
            assert_ne!(fast, slow, "index {index} has a fast stub");
            assert_eq!(
                fast,
                core.stub_base
                    + (fastpath_base_offset() + position * FASTPATH_SLOT) as u64,
                "index {index} fast slot"
            );
            // Decode the slow branch at byte 24 of the fast
            // slot from the emitted mapping.
            let bytes = core
                .read_bytes(fast + FASTPATH_SLOW_OFF as u64, 4)
                .unwrap();
            let word = u32::from_le_bytes(bytes.try_into().unwrap());
            assert_eq!(word & 0xfc00_0000, 0x1400_0000, "index {index} slow is b");
            let imm26 = (word & 0x3ff_ffff) as i32;
            let imm26 = (imm26 << 6) >> 6;
            let target = fast + FASTPATH_SLOW_OFF as u64 + (imm26 * 4) as u64;
            assert_eq!(target, slow, "index {index} slow target");
        }
        for index in [464u64, 465, 503, 505, 716, 718, 973, 975, 1022] {
            assert_eq!(
                core.stub_addr(kind::C_FN, index),
                core.once_slow_stub_addr(index),
                "index {index} stays host-only"
            );
        }
    }

    #[test]
    fn entry_shim_literals_target_the_pool() {
        // Both ldr literals must resolve to byte 36, where
        // the shim slot address is stored after the 9 words.
        // A wrong offset loads pool+4 (the address's high
        // half) and the restore path faults. Word 3 is
        // xpaci with FEAT_PAuth and a NOP without it.
        for pauth in [true, false] {
            let words = entry_shim_words_with(pauth);
            assert_eq!(
                words[3],
                if pauth { enc_xpaci(16) } else { enc_nop() },
                "pauth={pauth} word 3"
            );
            for (i, w) in words.iter().enumerate() {
                if w & 0xff00_0000 == 0x5800_0000 {
                    let imm19 = ((w >> 5) & 0x7_ffff) as i32;
                    let imm19 = (imm19 << 13) >> 13;
                    assert_eq!(i as i32 * 4 + imm19 * 4, 36, "word {i} ldr target");
                }
            }
        }
    }

    #[test]
    fn gate_layout_is_fixed() {
        assert_eq!(std::mem::size_of::<DirectGate>(), 240);
        assert_eq!(std::mem::offset_of!(DirectGate, x), 16);
        assert_eq!(std::mem::offset_of!(DirectGate, v), 96);
        assert_eq!(std::mem::offset_of!(DirectGate, sp), 224);
        assert_eq!(std::mem::offset_of!(DirectGate, lr), 232);
    }

    #[test]
    fn class_structs_are_wired_like_the_runtime() {
        let mut core = BridgeCore::new().unwrap();
        let nsstring = core.register_hle_class("NSString", Some("NSObject"));
        let nsobject = core.class_object("NSObject").unwrap();
        let nsobject_meta = core.metaclass_object("NSObject").unwrap();
        let nsstring_meta = core.metaclass_object("NSString").unwrap();
        // Class: isa = metaclass, superclass = NSObject.
        assert_eq!(core.read_u64(nsstring).unwrap(), nsstring_meta);
        assert_eq!(core.read_u64(nsstring + 8).unwrap(), nsobject);
        // Metaclass: isa = root metaclass, superclass = NSObject's
        // metaclass.
        assert_eq!(core.read_u64(nsstring_meta).unwrap(), nsobject_meta);
        assert_eq!(core.read_u64(nsstring_meta + 8).unwrap(), nsobject_meta);
        // Root metaclass: isa = itself, superclass = root class.
        assert_eq!(core.read_u64(nsobject_meta).unwrap(), nsobject_meta);
        assert_eq!(core.read_u64(nsobject_meta + 8).unwrap(), nsobject);
        assert_eq!(core.name_from_class_struct(nsstring).unwrap(), "NSString");
        assert_eq!(core.superclass_name("NSString"), Some("NSObject"));
    }

    #[test]
    fn cf_constant_string_resolves_and_reads() {
        let mut core = BridgeCore::new().unwrap();
        let text = "±÷×";
        let cstr = core.data_slot(text.as_bytes());
        let cf = core.data_alloc(32, 8);
        core.write_u64(cf, core.cfstring_isa());
        core.write_u64(cf + 8, 0x7c8);
        core.write_u64(cf + 16, cstr);
        core.write_u64(cf + 24, text.len() as u64);
        assert_eq!(core.cf_string_value(cf).as_deref(), Some(text));
        match core.resolve_receiver(cf).unwrap() {
            ResolvedReceiver::CFString { addr } => assert_eq!(addr, cf),
            other => panic!("expected CFString, got {other:?}"),
        }
        // The Unicode form (flags 0x7d0) stores UTF-16 code
        // units; the length counts characters.
        let text = "±÷×−";
        let units: Vec<u8> = text
            .encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect();
        let cstr = core.data_slot(&units);
        let cf = core.data_alloc(32, 8);
        core.write_u64(cf, core.cfstring_isa());
        core.write_u64(cf + 8, 0x7d0);
        core.write_u64(cf + 16, cstr);
        core.write_u64(cf + 24, 4);
        assert_eq!(core.cf_string_value(cf).as_deref(), Some(text));
    }

    #[test]
    fn lazy_realized_class_receiver_stays_a_class() {
        let mut core = BridgeCore::new().unwrap();
        let root = core.register_hle_class("NSObject", None);
        let class = core.allocate_class_pair(root, "LazySwiftClass", 0);
        let metaclass = core.read_u64(class).unwrap();
        // Simulate a Swift class realized by the guest runtime
        // without a classlist registration: the first message
        // arrives before the pair is in the address tables.
        core.class_by_addr.remove(&class);
        core.class_by_addr.remove(&metaclass);
        core.metaclass_addrs.remove(&metaclass);
        match core.resolve_receiver(class).unwrap() {
            ResolvedReceiver::Class { name, addr } => {
                assert_eq!(name, "LazySwiftClass");
                assert_eq!(addr, class);
            }
            other => panic!("expected Class, got {other:?}"),
        }
    }

    #[test]
    fn weak_slot_zeroes_on_dealloc() {
        let mut core = BridgeCore::new().unwrap();
        let obj = core.object_addr_for("NSString", 7);
        let slot = core.data_alloc(8, 8);
        core.weak_init(slot, obj);
        assert_eq!(core.weak_load_retained(slot), obj);
        core.release(obj); // load retained: 2 -> 1
        core.release(obj); // 1 -> 0, dealloc
        assert_eq!(core.read_u64(slot).unwrap(), 0);
        assert_eq!(core.weak_load_retained(slot), 0);
        assert!(core.lookup_object(obj).is_none());
    }

    #[test]
    fn autorelease_pool_drains() {
        let mut core = BridgeCore::new().unwrap();
        let obj = core.object_addr_for("NSString", 9);
        let token = core.pool_push();
        core.autorelease(obj);
        let deallocated = core.pool_pop(token);
        assert_eq!(deallocated, vec![("NSString".to_string(), 9)]);
    }

    fn slot_cstr(core: &mut BridgeCore, text: &str) -> u64 {
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(0);
        core.data_slot(&bytes)
    }

    /// PAC probe: code pointers crossing the host/guest
    /// boundary are stripped before the host stores or calls
    /// them. Synthetic PAC bits sit above the 48-bit VA.
    /// Covers the entry-shim slot (host writes the guest
    /// entry target into a guest-visible slot the shim
    /// branches through), an absolute method list IMP read
    /// from guest memory, and a `class_addMethod` IMP handed
    /// in by guest code.
    #[test]
    fn pac_probe_boundary_strips_guest_code_pointers() {
        const VA_MASK: u64 = (1u64 << 48) - 1;
        let pac = |addr: u64| addr | (0xabu64 << 48);
        let mut core = BridgeCore::new().unwrap();

        // Entry shim: the slot the shim loads and branches
        // through holds the canonical target.
        core.entry_shim(pac(0x1_0000_2000));
        assert_eq!(core.read_u64(core.shim_slot).unwrap(), 0x1_0000_2000);

        // Absolute method list: the parsed IMP is canonical.
        let name = slot_cstr(&mut core, "answer");
        let types = slot_cstr(&mut core, "i@:");
        let list = core.data_alloc(8 + 24, 8);
        core.write_u64(list, 24 | (1u64 << 32));
        core.write_u64(list + 8, name);
        core.write_u64(list + 16, types);
        core.write_u64(list + 24, pac(0x1_0000_3000));
        let methods = core.parse_method_list_at(list).unwrap();
        assert_eq!(methods[0].imp, 0x1_0000_3000);

        // class_addMethod intake: the stored IMP is canonical.
        let class_addr = core.register_hle_class("PacProbe", Some("NSObject"));
        let sel = core.intern_selector("answer");
        assert!(core.class_add_method(class_addr, sel, pac(0x1_0000_4000), "i@:"));
        let imp = core.guest_imp("PacProbe", "answer", false).unwrap().imp;
        assert_eq!(imp & VA_MASK, 0x1_0000_4000);
        assert_eq!(imp, 0x1_0000_4000, "stored IMP must be stripped");
    }

    #[test]
    fn classic_method_list_parses_names_types_and_imps() {
        let mut core = BridgeCore::new().unwrap();
        let name1 = slot_cstr(&mut core, "answer");
        let types1 = slot_cstr(&mut core, "i@:");
        let name2 = slot_cstr(&mut core, "setName:");
        let types2 = slot_cstr(&mut core, "v@:@");
        let list = core.data_alloc(8 + 2 * 24, 8);
        core.write_u64(list, 24 | (2u64 << 32));
        core.write_u64(list + 8, name1);
        core.write_u64(list + 16, types1);
        core.write_u64(list + 24, 0x1111);
        core.write_u64(list + 32, name2);
        core.write_u64(list + 40, types2);
        core.write_u64(list + 48, 0x2222);
        let methods = core.parse_method_list_at(list).unwrap();
        assert_eq!(methods.len(), 2);
        assert_eq!(methods[0].name, "answer");
        assert_eq!(methods[0].types, "i@:");
        assert_eq!(methods[0].imp, 0x1111);
        assert_eq!(methods[1].name, "setName:");
        assert_eq!(methods[1].types, "v@:@");
        assert_eq!(methods[1].imp, 0x2222);
    }

    #[test]
    fn relative_method_list_parses_with_entry_stride() {
        let mut core = BridgeCore::new().unwrap();
        let list = core.data_alloc(8 + 2 * 12, 8);
        let name1 = slot_cstr(&mut core, "viewDidLoad");
        let types1 = slot_cstr(&mut core, "v@:");
        let name2 = slot_cstr(&mut core, "bounds");
        let types2 = slot_cstr(&mut core, "{CGRect={CGPoint=dd}{CGSize=dd}}@:");
        core.write_u64(list, 13 | (2u64 << 32));
        let write_entry = |core: &mut BridgeCore, entry: u64, name: u64, types: u64, imp: u64| {
            let name_off = (name as i64 - entry as i64) as i32;
            let types_off = (types as i64 - (entry as i64 + 4)) as i32;
            let imp_off = (imp as i64 - (entry as i64 + 8)) as i32;
            core.write_bytes(entry, &name_off.to_le_bytes()).unwrap();
            core.write_bytes(entry + 4, &types_off.to_le_bytes()).unwrap();
            core.write_bytes(entry + 8, &imp_off.to_le_bytes()).unwrap();
        };
        // Relative offsets are int32, so IMPs sit near the
        // list, as in a real image.
        let imp1 = list + 0x1000;
        let imp2 = list + 0x2000;
        write_entry(&mut core, list + 8, name1, types1, imp1);
        write_entry(&mut core, list + 20, name2, types2, imp2);
        let methods = core.parse_method_list_at(list).unwrap();
        assert_eq!(methods.len(), 2);
        assert_eq!(methods[0].name, "viewDidLoad");
        assert_eq!(methods[0].types, "v@:");
        assert_eq!(methods[0].imp, imp1);
        assert_eq!(methods[1].name, "bounds");
        assert_eq!(methods[1].types, "{CGRect={CGPoint=dd}{CGSize=dd}}@:");
        assert_eq!(methods[1].imp, imp2);
    }

    #[test]
    fn category_merge_replaces_and_imp_lookup_walks_chain() {
        let mut core = BridgeCore::new().unwrap();
        core.register_hle_class("Thing", Some("NSObject"));
        core.guest_classes.insert(
            "Thing".to_string(),
            GuestClass {
                name: "Thing".to_string(),
                class_addr: 0,
                metaclass_addr: 0,
                superclass_name: Some("NSObject".to_string()),
                instance_size: 16,
                instance_methods: vec![GuestMethod {
                    name: "answer".to_string(),
                    types: "i@:".to_string(),
                    imp: 1,
                }],
                class_methods: Vec::new(),
            },
        );
        // Category on the guest class replaces `answer` and
        // adds `extra`.
        let guest = core.guest_classes.get_mut("Thing").unwrap();
        merge_methods(
            &mut guest.instance_methods,
            vec![
                GuestMethod {
                    name: "answer".to_string(),
                    types: "i@:".to_string(),
                    imp: 2,
                },
                GuestMethod {
                    name: "extra".to_string(),
                    types: "v@:".to_string(),
                    imp: 3,
                },
            ],
        );
        // Category on the HLE superclass.
        core.category_methods.insert(
            "NSObject".to_string(),
            (
                vec![GuestMethod {
                    name: "description".to_string(),
                    types: "@@:".to_string(),
                    imp: 4,
                }],
                Vec::new(),
            ),
        );
        assert_eq!(core.guest_imp("Thing", "answer", false).unwrap().imp, 2);
        assert_eq!(core.guest_imp("Thing", "extra", false).unwrap().imp, 3);
        assert_eq!(
            core.guest_imp("Thing", "description", false).unwrap().imp,
            4,
            "category on the HLE superclass is found through the chain"
        );
        assert!(core.guest_imp_in_class("Thing", "description", false).is_none());
        assert!(core.guest_imp("Thing", "missing", false).is_none());
    }

    #[test]
    fn runtime_symbols_map_to_stubs() {
        for name in [
            "_objc_msgSend",
            "_objc_msgSendSuper2",
            "_objc_retain",
            "_objc_release",
            "_objc_autorelease",
            "_objc_retainAutorelease",
            "_objc_retainAutoreleasedReturnValue",
            "_objc_retainAutoreleaseReturnValue",
            "_objc_autoreleaseReturnValue",
            "_objc_unsafeClaimAutoreleasedReturnValue",
            "_objc_storeStrong",
            "_objc_alloc",
            "_objc_alloc_init",
            "_objc_autoreleasePoolPush",
            "_objc_autoreleasePoolPop",
            "_objc_enumerationMutation",
            "_objc_retainBlock",
            "_objc_setProperty_nonatomic",
            "_objc_setProperty_nonatomic_copy",
            "_objc_copyWeak",
            "_objc_destroyWeak",
            "_objc_initWeak",
            "_objc_loadWeakRetained",
            "_objc_getAssociatedObject",
            "_objc_setAssociatedObject",
            "_objc_sync_enter",
            "_objc_sync_exit",
        ] {
            assert!(stub_for_symbol(name).is_some(), "{name}");
        }
        assert!(stub_for_symbol("_UIApplicationMain").is_none());
    }
}

#[cfg(all(test, target_arch = "aarch64"))]
mod guest_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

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
    fn enc_cmp_imm(rn: u32, imm: u32) -> u32 {
        0xf100_0000 | (imm << 10) | (rn << 5) | 31
    }
    fn enc_cmp_reg(rn: u32, rm: u32) -> u32 {
        0xeb00_0000 | (rm << 16) | (rn << 5) | 31
    }
    fn enc_b_cond(cond: u32, byte_off: i32) -> u32 {
        0x5400_0000 | (((byte_off / 4) as u32 & 0x7ffff) << 5) | cond
    }
    /// stp x29, x30, [sp, #-16]!
    const STP_FP_LR: u32 = 0xa9bf_7bfd;
    /// ldp x29, x30, [sp], #16
    const LDP_FP_LR: u32 = 0xa8c1_7bfd;

    /// After a compare: branch over the fail block when equal.
    /// The fail block restores x30 (the trampoline return
    /// label) before returning the fail code.
    fn check_eq(words: &mut Vec<u32>, fail_code: u32) {
        words.push(enc_b_cond(0, 16)); // b.eq next
        words.push(LDP_FP_LR);
        words.push(enc_movz(0, fail_code, 0));
        words.push(enc_ret());
    }

    struct TestDispatcher {
        deallocated: Arc<AtomicBool>,
    }

    impl DirectDispatcher for TestDispatcher {
        fn dispatch(
            &mut self,
            _core: &mut BridgeCore,
            call: &MsgCall,
        ) -> Result<MsgSendResult, BridgeError> {
            match (call.class.as_str(), call.selector.as_str()) {
                ("Thing", "answer") => Ok(MsgSendResult::Value(42)),
                ("Thing", "alloc") => Ok(MsgSendResult::Object {
                    class: "Thing".into(),
                    handle: 1,
                }),
                ("Thing", "init") => Ok(MsgSendResult::Object {
                    class: "Thing".into(),
                    handle: 1,
                }),
                ("Thing", "doubleIt") => Ok(MsgSendResult::Double(call.args.double(0) * 2.0)),
                ("Thing", "describe") => {
                    if call.super_class.as_deref() == Some("NSObject") {
                        Ok(MsgSendResult::Value(99))
                    } else {
                        Ok(MsgSendResult::Value(7))
                    }
                }
                _ => Err(BridgeError::UnknownSelector {
                    class: call.class.clone(),
                    selector: call.selector.clone(),
                }),
            }
        }

        fn dealloc(&mut self, _core: &mut BridgeCore, _class: &str, _handle: u64) {
            self.deallocated.store(true, Ordering::SeqCst);
        }
    }

    struct NoCFns;
    impl CFnHandler for NoCFns {
        fn call_c_fn(
            &mut self,
            _core: &mut BridgeCore,
            index: u32,
            _gate: &mut DirectGate,
        ) -> Result<(), BridgeError> {
            Err(BridgeError::Dispatch(format!("no C fn {index} in test")))
        }
    }

    #[test]
    fn direct_stubs_run_guest_calls() {
        let deallocated = Arc::new(AtomicBool::new(false));
        let mut bridge = DirectBridge::new(
            Box::new(TestDispatcher {
                deallocated: deallocated.clone(),
            }),
            Box::new(NoCFns),
        )
        .unwrap();
        let thing = bridge.core.register_hle_class("Thing", Some("NSObject"));
        let sel_answer = bridge.core.intern_selector("answer");
        let sel_alloc = bridge.core.intern_selector("alloc");
        let sel_double = bridge.core.intern_selector("doubleIt");
        let sel_describe = bridge.core.intern_selector("describe");
        let super_struct = bridge.core.data_alloc(16, 8);
        bridge.core.write_u64(super_struct + 8, thing);
        let msgsend = bridge.core.stub_addr(kind::MSGSEND, 0);
        let super2 = bridge.core.stub_addr(kind::MSGSEND_SUPER2, 0);
        let retain = bridge.core.stub_addr(kind::RUNTIME_FN, runtime_fn::RETAIN);
        let release = bridge.core.stub_addr(kind::RUNTIME_FN, runtime_fn::RELEASE);

        let mut w: Vec<u32> = Vec::new();
        w.push(STP_FP_LR);
        load64(&mut w, 19, msgsend);
        load64(&mut w, 20, thing);
        load64(&mut w, 22, super_struct);
        load64(&mut w, 23, super2);
        load64(&mut w, 24, retain);
        load64(&mut w, 25, release);
        // +answer == 42
        w.push(enc_add_imm(0, 20, 0));
        load64(&mut w, 1, sel_answer);
        w.push(enc_blr(19));
        w.push(enc_cmp_imm(0, 42));
        check_eq(&mut w, 1);
        // +alloc != 0, keep in x21
        w.push(enc_add_imm(0, 20, 0));
        load64(&mut w, 1, sel_alloc);
        w.push(enc_blr(19));
        w.push(enc_add_imm(21, 0, 0));
        w.push(enc_cmp_imm(0, 0));
        w.push(enc_b_cond(1, 16)); // b.ne next
        w.push(LDP_FP_LR);
        w.push(enc_movz(0, 2, 0));
        w.push(enc_ret());
        // -doubleIt(1.5) == 3.0
        w.push(enc_add_imm(0, 21, 0));
        load64(&mut w, 1, sel_double);
        load64(&mut w, 9, 1.5f64.to_bits());
        w.push(0x9e67_0000 | (9 << 5)); // fmov d0, x9
        w.push(enc_blr(19));
        w.push(0x9e66_0000 | 10); // fmov x10, d0
        load64(&mut w, 11, 3.0f64.to_bits());
        w.push(enc_cmp_reg(10, 11));
        check_eq(&mut w, 3);
        // nil receiver -> 0
        w.push(enc_movz(0, 0, 0));
        load64(&mut w, 1, sel_answer);
        w.push(enc_blr(19));
        w.push(enc_cmp_imm(0, 0));
        check_eq(&mut w, 4);
        // super2 describe -> 99
        w.push(enc_str_u64(21, 22, 0));
        w.push(enc_add_imm(0, 22, 0));
        load64(&mut w, 1, sel_describe);
        w.push(enc_blr(23));
        w.push(enc_cmp_imm(0, 99));
        check_eq(&mut w, 5);
        // retain returns the object
        w.push(enc_add_imm(0, 21, 0));
        w.push(enc_blr(24));
        w.push(enc_cmp_reg(0, 21));
        check_eq(&mut w, 6);
        // release twice -> dealloc
        w.push(enc_add_imm(0, 21, 0));
        w.push(enc_blr(25));
        w.push(enc_add_imm(0, 21, 0));
        w.push(enc_blr(25));
        w.push(LDP_FP_LR);
        w.push(enc_movz(0, 0, 0));
        w.push(enc_ret());

        let mut bytes = Vec::new();
        for word in &w {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        let prog = RealMapping::new_with_prot(
            &bytes,
            guest_memory::PROT_READ | guest_memory::PROT_EXEC,
        )
        .unwrap();
        let stack = RealMapping::new_stack(1 << 20).unwrap();
        let mut state = GuestState {
            pc: prog.as_ptr() as u64,
            sp: stack.as_ptr() as u64 + (1 << 20),
            ..Default::default()
        };
        let _guard = bridge.activate();
        let ret = enter_guest(&mut state).unwrap();
        assert_eq!(ret, 0, "guest fail code {ret}; fatal: {:?}", bridge.core.fatal);
        assert!(bridge.core.fatal.is_none(), "{:?}", bridge.core.fatal);
        assert!(deallocated.load(Ordering::SeqCst), "dealloc hook ran");
        assert!(bridge.core.calls >= 8, "stub calls: {}", bridge.core.calls);
    }

    /// Host handler mirroring the guest_libsystem
    /// synchronization handlers and their guest-word
    /// encodings, counting dispatches per index. The real
    /// handlers are pinned to the same encodings by a host
    /// test in guest_libsystem.rs.
    struct CountingOnceHandler {
        counts: Arc<std::sync::Mutex<HashMap<u32, u64>>>,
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
                        "unexpected C fn {other} in once test"
                    )));
                }
            }
            Ok(())
        }
    }

    /// Run the synchronization scenario in guest code.
    /// `fast` selects the fast stubs; otherwise every call
    /// goes through the normal host-trapping stub, giving
    /// the before counts. Returns (dispatch counts per
    /// index, initializer runs).
    ///
    /// Guest execution here is single-threaded (the bridge
    /// is thread-local and host entries nest on one thread),
    /// so the concurrent-first-call interleaving the model
    /// allows is re-entry from inside an initializer: the
    /// recursive pthread_once below calls pthread_once on
    /// its own predicate while the outer call is in flight.
    #[cfg(target_arch = "aarch64")]
    fn run_once_scenario(fast: bool) -> (HashMap<u32, u64>, u64) {
        let counts = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let mut bridge = DirectBridge::new(
            Box::new(TestDispatcher {
                deallocated: Arc::new(AtomicBool::new(false)),
            }),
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

        // plain_init: counter += 1; ret
        let mut init_words: Vec<u32> = Vec::new();
        load64(&mut init_words, 9, counter);
        init_words.push(enc_ldr_u64(10, 9, 0));
        init_words.push(enc_add_imm(10, 10, 1));
        init_words.push(enc_str_u64(10, 9, 0));
        init_words.push(enc_ret());
        let mut init_bytes = Vec::new();
        for word in &init_words {
            init_bytes.extend_from_slice(&word.to_le_bytes());
        }
        let init_prog = RealMapping::new_with_prot(
            &init_bytes,
            guest_memory::PROT_READ | guest_memory::PROT_EXEC,
        )
        .unwrap();
        let plain_init = init_prog.as_ptr() as u64;

        // recursive_init: pthread_once(pred2, plain_init)
        // (must not run plain_init: the outer call is in
        // flight), then counter += 1.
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
        let mut rec_bytes = Vec::new();
        for word in &rec_words {
            rec_bytes.extend_from_slice(&word.to_le_bytes());
        }
        let rec_prog = RealMapping::new_with_prot(
            &rec_bytes,
            guest_memory::PROT_READ | guest_memory::PROT_EXEC,
        )
        .unwrap();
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
        // Guard: acquire 1, acquire 0, release, acquire 0,
        // abort, acquire 1, release, then five acquires 0.
        // Total acquires: 9 on the guard plus the null call;
        // 2 take the host path by state (first, post-abort).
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
        // Null guard: host path, returns 1, no fault.
        w.push(enc_movz(0, 0, 0));
        w.push(enc_blr(19));
        check_x0(&mut w, 1);
        // pthread_once x3: initializer runs once.
        for _ in 0..3 {
            load64(&mut w, 0, pred);
            w.push(enc_add_imm(1, 26, 0));
            w.push(enc_blr(22));
            check_x0(&mut w, 0);
        }
        check_counter(&mut w, 1);
        // Recursive first call: outer runs recursive_init
        // once; the inner call must not run plain_init.
        load64(&mut w, 0, pred2);
        w.push(enc_add_imm(1, 27, 0));
        w.push(enc_blr(22));
        check_x0(&mut w, 0);
        check_counter(&mut w, 2);
        load64(&mut w, 0, pred2);
        w.push(enc_add_imm(1, 26, 0));
        w.push(enc_blr(22));
        check_counter(&mut w, 2);
        // dispatch_once_f x3.
        for _ in 0..3 {
            load64(&mut w, 0, dispatch_pred);
            w.push(enc_movz(1, 0, 0));
            w.push(enc_add_imm(2, 26, 0));
            w.push(enc_blr(23));
        }
        check_counter(&mut w, 3);
        // __call_once x3.
        for _ in 0..3 {
            load64(&mut w, 0, cxx_flag);
            w.push(enc_movz(1, 0, 0));
            w.push(enc_add_imm(2, 26, 0));
            w.push(enc_blr(24));
        }
        check_counter(&mut w, 4);
        // swift_once x3.
        for _ in 0..3 {
            load64(&mut w, 0, swift_token);
            w.push(enc_add_imm(1, 26, 0));
            w.push(enc_blr(25));
        }
        check_counter(&mut w, 5);
        w.push(LDP_FP_LR);
        w.push(enc_movz(0, 0, 0));
        w.push(enc_ret());

        let mut bytes = Vec::new();
        for word in &w {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        let prog = RealMapping::new_with_prot(
            &bytes,
            guest_memory::PROT_READ | guest_memory::PROT_EXEC,
        )
        .unwrap();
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

    #[test]
    #[cfg(target_arch = "aarch64")]
    fn once_fastpath_skips_host_after_init() {
        let (before, before_runs) = run_once_scenario(false);
        let (after, after_runs) = run_once_scenario(true);
        eprintln!("once fastpath dispatches before: {before:?}");
        eprintln!("once fastpath dispatches after: {after:?}");
        assert_eq!(before_runs, 5, "initializers run once each (slow)");
        assert_eq!(after_runs, 5, "initializers run once each (fast)");
        let count = |m: &HashMap<u32, u64>, index: u64| m.get(&(index as u32)).copied().unwrap_or(0);
        // Before: every call traps. Guard acquires 10
        // (9 on the guard + 1 null), releases 2, abort 1;
        // pthread_once 5 calls from main + 1 recursive inner
        // = 6; dispatch/cxx/swift 3 each.
        assert_eq!(count(&before, once_fastpath::CXA_GUARD_ACQUIRE), 10);
        assert_eq!(count(&before, 464), 2);
        assert_eq!(count(&before, 465), 1);
        assert_eq!(count(&before, once_fastpath::PTHREAD_ONCE), 6);
        assert_eq!(count(&before, once_fastpath::DISPATCH_ONCE_F), 3);
        assert_eq!(count(&before, once_fastpath::CXX_CALL_ONCE), 3);
        assert_eq!(count(&before, once_fastpath::SWIFT_ONCE), 3);
        // After: only first-init, post-abort, null, and the
        // recursive inner call reach the host. Repeated
        // done-state acquires/onces add zero dispatches.
        assert_eq!(count(&after, once_fastpath::CXA_GUARD_ACQUIRE), 3);
        assert_eq!(count(&after, 464), 2, "release stays host-side");
        assert_eq!(count(&after, 465), 1, "abort stays host-side");
        assert_eq!(count(&after, once_fastpath::PTHREAD_ONCE), 3);
        assert_eq!(count(&after, once_fastpath::DISPATCH_ONCE_F), 1);
        assert_eq!(count(&after, once_fastpath::CXX_CALL_ONCE), 1);
        assert_eq!(count(&after, once_fastpath::SWIFT_ONCE), 1);
    }

    #[test]
    fn bulk_trap_records_hits_and_returns_zero() {
        let deallocated = Arc::new(AtomicBool::new(false));
        let mut bridge = DirectBridge::new(
            Box::new(TestDispatcher {
                deallocated: deallocated.clone(),
            }),
            Box::new(NoCFns),
        )
        .unwrap();
        let first = bridge.core.bulk_stub_addr("_missing_one");
        let second = bridge.core.bulk_stub_addr("_missing_two");
        assert_ne!(first, second, "each name gets its own slot");
        assert_eq!(
            bridge.core.bulk_stub_addr("_missing_one"),
            first,
            "slots are stable per name"
        );
        assert_eq!(bridge.core.bulk_stub_name(0), Some("_missing_one"));
        assert_eq!(bridge.core.bulk_stub_name(1), Some("_missing_two"));

        let dest = bridge.core.data_alloc(64, 8);
        bridge.core.write_u64(dest, 0xdead_beef);
        let mut gate = DirectGate {
            kind: kind::BULK_TRAP,
            index: 1,
            x: [123, 456, 0, 0, 0, 0, 0, 0, dest],
            _pad: 0,
            v: [9; 8],
            sp: 0,
            lr: 0,
        };
        bridge.handle(&mut gate);
        assert_eq!(gate.x[0], 0);
        assert_eq!(gate.x[1], 0);
        assert_eq!(gate.v, [0; 8]);
        assert_eq!(
            bridge.core.read_u64(dest).unwrap(),
            0,
            "struct-return buffer zeroed"
        );
        assert_eq!(bridge.core.bulk_trap_hits.get("_missing_two"), Some(&1));
        assert!(bridge.core.fatal.is_none(), "bulk traps never fatal");
        bridge.handle(&mut gate);
        assert_eq!(bridge.core.bulk_trap_hits.get("_missing_two"), Some(&2));
    }
}
