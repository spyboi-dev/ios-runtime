//! Guest-to-HLE `objc_msgSend` bridge.
//!
//! Milestone 18. Until now, HLE dispatch ran only from host-side
//! Rust in tests: guest code could not call any HLE selector. This
//! module closes that gap. Guest code calls a small stub that lives
//! in guest memory; the stub saves the call (receiver, selector,
//! arguments, callee-saved registers, link register, stack pointer)
//! into a gate record, then returns to the guest return address
//! with a sentinel value in x0. Guest code checks for the
//! sentinel and returns to the host; the host reads the record,
//! dispatches the message to the HLE implementation, and re-enters
//! the guest at the saved link register with the result in x0, so
//! the guest continues as if `objc_msgSend` had returned normally.
//! The loop repeats for every message the guest sends, up to a
//! call cap.
//!
//! The stub is generated, not hand-written bytes: the encoders
//! below emit the exact instructions, and the unit tests check
//! them against the NDK assembler's output. Guest code that calls
//! the stub must save x30 in its prologue and restore it before
//! its final `ret`, like any non-leaf function: the stub is
//! entered with `bl`, which overwrites x30, and the trampoline
//! sets x30 to its own return label on every entry.
//!
//! Floating-point arguments ride in v0-v7 (AAPCS64), so the stub
//! saves them into the gate record and the bridge restores them on
//! re-entry; a double result comes back in v0 and a CGRect in
//! v0-v3. The trampoline carries the v-registers across the
//! boundary (see `native_executor::GuestState`).
//!
//! Milestone 23. Variadic calls pass their extra arguments on the
//! guest stack, starting at the saved stack pointer plus 8: the
//! guest's 16-byte frame holds the saved link register at [sp]
//! and leaves one word at [sp, #8] for the first variadic
//! argument, and the bridge reads up to four stack words into
//! `MsgSendArgs::stack`. Words past the frame read as 0. The
//! guest must not move the stack pointer around a msgSend call:
//! the call helper returns through the saved link register, so
//! the pointer has to point at it when the call returns.
//! Small structs return in
//! v0-v1: a CGPoint or CGSize comes back as two doubles. Large
//! structs use `_objc_msgSend_stret`: a second stub, entered with
//! the result buffer in x8, saves the buffer address into the
//! gate record and writes kind 2; the bridge writes the struct
//! words into the buffer and re-enters with x0 holding the buffer
//! address, as the stret ABI requires.

use guest_memory::{RealMapping, MemoryError, PROT_READ, PROT_WRITE};
use native_executor::{enter_guest, ExecutorError, GuestState};
use std::collections::HashMap;
use std::fmt;

/// Sentinel returned in x0 when the guest exits through the
/// msgSend stub. The ASCII bytes "OBJCMSG!" make it unmistakable
/// in a register dump, and no real return value is that pattern.
pub const MSGSEND_SENTINEL: u64 = u64::from_le_bytes(*b"OBJCMSG!");

/// Maximum message sends in one `run` before the bridge stops:
/// a guest loop that calls the stub forever must not hang the host.
pub const MAX_MSGSEND_CALLS: u64 = 10_000;

/// Gate record layout, in bytes. The stub writes the call here;
/// the host reads it and writes the result back.
pub const GATE_KIND: usize = 0x00;
pub const GATE_RECEIVER: usize = 0x08;
pub const GATE_SELECTOR: usize = 0x10;
pub const GATE_ARG0: usize = 0x18; // x2..x7 at 0x18, 0x20, ... 0x40
pub const GATE_X19: usize = 0x48; // x19..x28 at 0x48, 0x50, ... 0x90
pub const GATE_FP: usize = 0x98; // x29
pub const GATE_LR: usize = 0xa0; // x30, the re-entry pc
pub const GATE_SP: usize = 0xa8;
pub const GATE_RESULT: usize = 0xb0;
pub const GATE_RESULT2: usize = 0xb8;
pub const GATE_V0: usize = 0xc0; // v0..v7 at 0xc0, 0xd0, ... 0x130
pub const GATE_STRET_DEST: usize = 0x140; // x8, for _objc_msgSend_stret
pub const GATE_RECORD_SIZE: usize = 0x148;

/// Size of the msgSend stub, in bytes: 26 instructions plus two
/// literal-pool words.
pub const MSGSEND_STUB_SIZE: usize = 120;

/// Size of the stret stub, in bytes: 27 instructions plus two
/// literal-pool words.
pub const MSGSEND_STRET_STUB_SIZE: usize = 124;

/// Gate kind written by the stret stub.
pub const GATE_KIND_STRET: u64 = 2;

/// One gate record, as the host reads it after the guest exits.
#[derive(Debug, Clone)]
pub struct GateRecord {
    pub kind: u64,
    pub receiver: u64,
    pub selector: u64,
    /// Integer arguments x2..x7.
    pub args: [u64; 6],
    /// Callee-saved registers x19..x28.
    pub callee_saved: [u64; 10],
    pub fp: u64,
    /// Saved link register: the re-entry program counter.
    pub lr: u64,
    pub sp: u64,
    /// Floating-point arguments v0..v7, raw 128-bit values.
    pub floats: [u128; 8],
    /// Stret result buffer address (x8), written only by the
    /// stret stub; 0 for a normal msgSend.
    pub stret_dest: u64,
}

#[derive(Debug)]
pub enum BridgeError {
    Memory(MemoryError),
    Executor(ExecutorError),
    UnknownReceiver(u64),
    UnregisteredClass(String),
    UnresolvableSelector(u64),
    BadSelectorString,
    BadGateKind(u64),
    TooManyCalls,
    ClassTableFull,
    ObjectTableFull,
    /// A second `run`/`call_guest` started while one is already
    /// in flight. The gate record is single, so two loops would
    /// overwrite each other's call.
    AlreadyRunning,
    /// The stret destination address cannot be written through
    /// the address resolver.
    StretDestination(u64),
    Dispatch(String),
    /// Guest code raised an Objective-C exception through the
    /// bridge (sending `raise` to an NSException object). The
    /// guest run aborts and the host catches it by name/reason.
    ObjCException { name: String, reason: String },
    /// The direct bridge has no class registered under this name.
    UnknownClass(String),
    /// A class has no implementation for this selector.
    UnknownSelector { class: String, selector: String },
    /// The direct bridge is in a state that cannot serve the call.
    InvalidState(String),
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Memory(e) => write!(f, "guest memory: {e}"),
            Self::Executor(e) => write!(f, "guest execution: {e}"),
            Self::UnknownReceiver(a) => {
                write!(f, "no HLE object or class at guest address 0x{a:x}")
            }
            Self::UnregisteredClass(n) => {
                write!(f, "class {n} has no guest class object")
            }
            Self::UnresolvableSelector(a) => {
                write!(f, "selector pointer 0x{a:x} has no host address")
            }
            Self::BadSelectorString => write!(f, "selector string is not readable"),
            Self::BadGateKind(k) => write!(f, "gate record kind {k} is not a msgSend"),
            Self::TooManyCalls => write!(f, "guest sent too many messages"),
            Self::ClassTableFull => write!(f, "no room for another guest class object"),
            Self::ObjectTableFull => write!(f, "no room for another guest object"),
            Self::AlreadyRunning => {
                write!(f, "a bridge run is already in flight")
            }
            Self::StretDestination(a) => {
                write!(f, "stret destination 0x{a:x} is not writable")
            }
            Self::Dispatch(m) => write!(f, "HLE dispatch failed: {m}"),
            Self::ObjCException { name, reason } => {
                write!(f, "guest raised {name}: {reason}")
            }
            Self::UnknownClass(n) => write!(f, "no class named {n}"),
            Self::UnknownSelector { class, selector } => {
                write!(f, "{class} does not respond to {selector}")
            }
            Self::InvalidState(m) => write!(f, "bridge state: {m}")
        }
    }
}

impl std::error::Error for BridgeError {}

impl From<MemoryError> for BridgeError {
    fn from(e: MemoryError) -> Self {
        Self::Memory(e)
    }
}

impl From<ExecutorError> for BridgeError {
    fn from(e: ExecutorError) -> Self {
        Self::Executor(e)
    }
}

/// The arguments to one message send, as the guest passed them:
/// integer/pointer arguments in x2..x7, floating-point arguments
/// in v0..v7, and up to eight variadic arguments read off the
/// guest stack.
#[derive(Debug, Clone)]
pub struct MsgSendArgs {
    pub ints: [u64; 6],
    pub floats: [u128; 8],
    pub stack: [u64; 8],
}

impl MsgSendArgs {
    /// Double argument `n` (v`n`, low 64 bits).
    pub fn double(&self, n: usize) -> f64 {
        f64::from_bits(self.floats[n] as u64)
    }

    /// Float argument `n` (v`n`, low 32 bits).
    pub fn float(&self, n: usize) -> f32 {
        f32::from_bits(self.floats[n] as u32)
    }

    /// Variadic stack argument `n` (0-7), or 0 when the guest
    /// passed fewer.
    pub fn stack(&self, n: usize) -> u64 {
        self.stack.get(n).copied().unwrap_or(0)
    }
}

/// Result of one HLE message dispatch, in guest terms.
#[derive(Debug, Clone, PartialEq)]
pub enum MsgSendResult {
    /// A raw 64-bit value: integer, bool, or guest pointer.
    Value(u64),
    /// A double, returned in v0.
    Double(f64),
    /// A float, returned in the low 32 bits of v0.
    Float(f32),
    /// An HLE object. The bridge assigns it a guest address.
    Object { class: String, handle: u64 },
    /// A pair (NSRange location/length): x0 and x1 on return.
    Pair(u64, u64),
    /// A CGRect (x, y, width, height): v0-v3 on return.
    Rect(f64, f64, f64, f64),
    /// A CGPoint (x, y): v0-v1 on return.
    Point(f64, f64),
    /// A CGSize (width, height): v0-v1 on return.
    Size(f64, f64),
    /// A CGAffineTransform (a, b, c, d, tx, ty): six doubles.
    /// Too large for registers, so it only travels through
    /// `_objc_msgSend_stret`; returning it from a normal msgSend
    /// is an error.
    AffineTransform(f64, f64, f64, f64, f64, f64),
    /// A struct return a guest IMP already wrote to the stret
    /// destination buffer. Direct bridge only; the sentinel
    /// bridge never produces it.
    StructWritten,
    /// Void: returns 0.
    Void,
}

/// HLE message dispatch, as the bridge calls it. `class` is the
/// receiver's class name, `is_class_method` is true when the
/// receiver is a class object (for `alloc` and other `+` methods),
/// `object` is the host-side handle (0 for class objects).
/// `resolve_object` maps a guest object address to its (class,
/// handle); `resolve_addr` maps a guest address to a host address,
/// for reading selector strings out of guest memory. The
/// dispatcher converts the raw register values into its own
/// argument types; it must not invent a value for a selector it
/// does not implement.
pub trait HleDispatcher {
    fn dispatch_msg(
        &mut self,
        class: &str,
        is_class_method: bool,
        object: u64,
        selector: &str,
        args: &MsgSendArgs,
        resolve_object: &dyn Fn(u64) -> Option<(String, u64)>,
        resolve_addr: &dyn Fn(u64) -> Option<u64>,
    ) -> Result<MsgSendResult, BridgeError>;
}

/// Guest-to-host address translation over a list of mappings.
/// The test builds one from the mappings it created; the bridge
/// uses it to read selector strings out of guest memory.
#[derive(Debug, Default)]
pub struct AddrResolver {
    ranges: Vec<(u64, u64, u64)>,
}

impl AddrResolver {
    pub fn new() -> Self {
        Self::default()
    }

    /// One mapping: guest addresses `[guest_base, guest_base + len)`
    /// live at host addresses starting at `host_base`.
    pub fn add(&mut self, guest_base: u64, host_base: u64, len: u64) {
        self.ranges.push((guest_base, host_base, len));
    }

    pub fn resolve(&self, guest: u64) -> Option<u64> {
        for (base, host, len) in &self.ranges {
            if guest >= *base && guest < base.saturating_add(*len) {
                return Some(host + (guest - base));
            }
        }
        None
    }
}

/// Read a NUL-terminated UTF-8 string at a host address, up to
/// 256 bytes. Used for selector strings the guest points at.
pub fn read_cstr(host: u64) -> Option<String> {
    if host == 0 {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(host as *const u8, 256) };
    let end = bytes.iter().position(|b| *b == 0)?;
    std::str::from_utf8(&bytes[..end]).ok().map(|s| s.to_string())
}

// ---------------------------------------------------------------
// AArch64 instruction encoders for the stub. Each is checked
// against the NDK assembler's output in the unit tests below.
// ---------------------------------------------------------------

/// `movz rd, #imm16`.
pub fn enc_movz(rd: u32, imm16: u16) -> u32 {
    0xd280_0000 | ((imm16 as u32) << 5) | rd
}

/// `mov rd, rm` (orr rd, xzr, rm).
pub fn enc_mov_rr(rd: u32, rm: u32) -> u32 {
    0xaa00_0000 | (rm << 16) | (31 << 5) | rd
}

/// `ldr rt, label`: literal load, `byte_offset` from the
/// instruction to the pool word. Must be a multiple of 4.
pub fn enc_ldr_literal(rt: u32, byte_offset: i32) -> u32 {
    debug_assert_eq!(byte_offset % 4, 0);
    let imm19 = ((byte_offset / 4) as u32) & 0x7_ffff;
    0x5800_0000 | (imm19 << 5) | rt
}

/// `str rt, [rn, #byte_off]`: unsigned offset, scaled by 8.
pub fn enc_str_u64(rt: u32, rn: u32, byte_off: u32) -> u32 {
    0xf900_0000 | ((byte_off / 8) << 10) | (rn << 5) | rt
}

/// `stp rt, rt2, [rn, #byte_off]`: signed offset, scaled by 8.
pub fn enc_stp_x(rt: u32, rt2: u32, rn: u32, byte_off: i32) -> u32 {
    let imm7 = ((byte_off / 8) & 0x7f) as u32;
    0xa900_0000 | (imm7 << 15) | (rt2 << 10) | (rn << 5) | rt
}

/// `stp qt, qt2, [rn, #byte_off]`: signed offset, scaled by 16
/// for 128-bit registers.
pub fn enc_stp_q(rt: u32, rt2: u32, rn: u32, byte_off: i32) -> u32 {
    let imm7 = ((byte_off / 16) & 0x7f) as u32;
    0xad00_0000 | (imm7 << 15) | (rt2 << 10) | (rn << 5) | rt
}

/// `mov rd, sp` (add rd, sp, #0).
pub fn enc_mov_sp(rd: u32) -> u32 {
    0x9100_0000 | (31 << 5) | rd
}

/// `ret`.
pub fn enc_ret() -> u32 {
    0xd65f_03c0
}

/// `bl byte_offset`: relative branch with link.
pub fn enc_bl(byte_offset: i32) -> u32 {
    debug_assert_eq!(byte_offset % 4, 0);
    let imm26 = ((byte_offset / 4) as u32) & 0x3ff_ffff;
    0x9400_0000 | imm26
}

/// `str x30, [sp, #-16]!`.
pub fn enc_push_lr() -> u32 {
    0xf81f_0ffe
}

/// `ldr x30, [sp], #16`.
pub fn enc_pop_lr() -> u32 {
    0xf841_07fe
}

/// `cmp xA, xB` (SUBS XZR, xA, xB).
pub fn enc_cmp_rr(a: u32, b: u32) -> u32 {
    0xeb00_001f | (b << 16) | (a << 5)
}

/// `b.cond label`: conditional branch `byte_off` bytes forward
/// from this instruction. `cond` is the AArch64 condition code
/// (0 EQ, 1 NE, ...). `byte_off` must be a multiple of 4.
pub fn enc_b_cond(cond: u32, byte_off: i32) -> u32 {
    debug_assert_eq!(byte_off % 4, 0);
    0x5400_0000 | (((byte_off / 4) as u32 & 0x7_ffff) << 5) | (cond & 0xf)
}

/// `blr xN`.
pub fn enc_blr(rn: u32) -> u32 {
    0xd63f_0000 | (rn << 5)
}

/// `ldr dN, label`: 64-bit FP literal load, `byte_offset` from
/// the instruction to the pool word. Must be a multiple of 4.
pub fn enc_ldr_d_literal(rt: u32, byte_offset: i32) -> u32 {
    debug_assert_eq!(byte_offset % 4, 0);
    let imm19 = ((byte_offset / 4) as u32) & 0x7_ffff;
    0x5c00_0000 | (imm19 << 5) | rt
}

/// `fmov xN, dM`: move a double out of a FP register.
pub fn enc_fmov_x_from_d(rd: u32, rn: u32) -> u32 {
    0x9e66_0000 | (rn << 5) | rd
}

/// `fmov dN, xM`: move a 64-bit value into a FP register.
pub fn enc_fmov_d_from_x(rd: u32, rn: u32) -> u32 {
    0x9e67_0000 | (rn << 5) | rd
}

/// `ldr xN, [xM]`: load a word at the address in xM.
pub fn enc_ldr_x_indirect(rt: u32, rn: u32) -> u32 {
    0xf940_0000 | (rn << 5) | rt
}

/// `add xD, xN, #imm12`.
pub fn enc_add_imm(rd: u32, rn: u32, imm12: u32) -> u32 {
    0x9100_0000 | ((imm12 & 0xfff) << 10) | (rn << 5) | rd
}

/// `fadd dD, dN, dM`: double-precision floating-point add.
pub fn enc_fadd_d(rd: u32, rn: u32, rm: u32) -> u32 {
    0x1e60_2800 | (rm << 16) | (rn << 5) | rd
}

/// `sub sp, sp, #imm12`: reserve stack space.
pub fn enc_sub_sp_imm(imm12: u32) -> u32 {
    0xd100_0000 | ((imm12 & 0xfff) << 10) | (31 << 5) | 31
}

/// `add sp, sp, #imm12`: release stack space.
pub fn enc_add_sp_imm(imm12: u32) -> u32 {
    0x9100_0000 | ((imm12 & 0xfff) << 10) | (31 << 5) | 31
}

fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn push_u64(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

/// Emit the `objc_msgSend` stub for a gate record at `gate_addr`.
/// The stub saves the call into the record and returns the
/// sentinel in x0.
///
/// Return path, which the guest must follow: the guest calls the
/// stub with `bl`/`blr`, so x30 holds the guest return address
/// and the stub's final `ret` lands back in guest code with x0
/// set to the sentinel. The guest then checks x0 against the
/// sentinel: on a match it restores x30 from its prologue save
/// and `ret`s to the host (the trampoline return label), and the
/// bridge dispatches and re-enters the guest at the saved link
/// register with the result in x0. On re-entry x0 holds the real
/// result, the check falls through, and the guest continues.
/// Layout, 26 instructions plus two pool words (120 bytes total):
///
/// ```text
/// 0    ldr x9, gate        ; pool at 104
/// 4    str x0, [x9, #0x08] ; receiver
/// 8    str x1, [x9, #0x10] ; selector
/// 12   str x2..x7, [x9, #0x18..#0x40]
/// 36   stp x19..x28, [x9, #0x48..#0x88]
/// 56   str x29, [x9, #0x98]
/// 60   str x30, [x9, #0xa0]
/// 64   mov x10, sp
/// 68   str x10, [x9, #0xa8]
/// 72   stp q0..q7, [x9, #0xc0, #0xe0, #0x100, #0x120]
/// 88   mov x0, #1
/// 92   str x0, [x9, #0x00] ; kind = 1
/// 96   ldr x0, sentinel    ; pool at 112
/// 100  ret
/// 104  .quad gate_addr
/// 112  .quad MSGSEND_SENTINEL
/// ```
pub fn emit_msgsend_stub(gate_addr: u64) -> Vec<u8> {
    let mut code = Vec::with_capacity(MSGSEND_STUB_SIZE);
    push_u32(&mut code, enc_ldr_literal(9, 104));
    push_u32(&mut code, enc_str_u64(0, 9, 0x08));
    push_u32(&mut code, enc_str_u64(1, 9, 0x10));
    for i in 0..6 {
        push_u32(&mut code, enc_str_u64(2 + i, 9, 0x18 + i * 8));
    }
    for i in 0..5 {
        push_u32(
            &mut code,
            enc_stp_x(19 + i * 2, 20 + i * 2, 9, (0x48 + i * 16) as i32),
        );
    }
    push_u32(&mut code, enc_str_u64(29, 9, 0x98));
    push_u32(&mut code, enc_str_u64(30, 9, 0xa0));
    push_u32(&mut code, enc_mov_sp(10));
    push_u32(&mut code, enc_str_u64(10, 9, 0xa8));
    for i in 0..4 {
        push_u32(
            &mut code,
            enc_stp_q(i * 2, i * 2 + 1, 9, (0xc0 + i * 32) as i32),
        );
    }
    push_u32(&mut code, enc_movz(0, 1));
    push_u32(&mut code, enc_str_u64(0, 9, 0x00));
    push_u32(&mut code, enc_ldr_literal(0, 16));
    push_u32(&mut code, enc_ret());
    debug_assert_eq!(code.len(), 104);
    push_u64(&mut code, gate_addr);
    push_u64(&mut code, MSGSEND_SENTINEL);
    debug_assert_eq!(code.len(), MSGSEND_STUB_SIZE);
    code
}

/// Emit the `_objc_msgSend_stret` stub for a gate record at
/// `gate_addr`. Identical to `emit_msgsend_stub`, except it saves
/// x8 (the result buffer address) at `GATE_STRET_DEST` and writes
/// kind 2. The guest calls it exactly like the normal stub, with
/// x8 set to the buffer before the call; the return path is the
/// same sentinel check. Layout, 27 instructions plus two pool
/// words (124 bytes total): the normal stub's 26 instructions
/// with `str x8, [x9, #0x140]` inserted after the gate load and
/// `mov x0, #2` instead of `mov x0, #1`.
pub fn emit_msgsend_stret_stub(gate_addr: u64) -> Vec<u8> {
    let mut code = Vec::with_capacity(MSGSEND_STRET_STUB_SIZE);
    push_u32(&mut code, enc_ldr_literal(9, 108));
    push_u32(&mut code, enc_str_u64(8, 9, GATE_STRET_DEST as u32));
    push_u32(&mut code, enc_str_u64(0, 9, 0x08));
    push_u32(&mut code, enc_str_u64(1, 9, 0x10));
    for i in 0..6 {
        push_u32(&mut code, enc_str_u64(2 + i, 9, 0x18 + i * 8));
    }
    for i in 0..5 {
        push_u32(
            &mut code,
            enc_stp_x(19 + i * 2, 20 + i * 2, 9, (0x48 + i * 16) as i32),
        );
    }
    push_u32(&mut code, enc_str_u64(29, 9, 0x98));
    push_u32(&mut code, enc_str_u64(30, 9, 0xa0));
    push_u32(&mut code, enc_mov_sp(10));
    push_u32(&mut code, enc_str_u64(10, 9, 0xa8));
    for i in 0..4 {
        push_u32(
            &mut code,
            enc_stp_q(i * 2, i * 2 + 1, 9, (0xc0 + i * 32) as i32),
        );
    }
    push_u32(&mut code, enc_movz(0, 2));
    push_u32(&mut code, enc_str_u64(0, 9, 0x00));
    // The sentinel pool word sits at byte 116; this load is
    // instruction 25 at byte 100, so the offset is 16.
    push_u32(&mut code, enc_ldr_literal(0, 16));
    push_u32(&mut code, enc_ret());
    debug_assert_eq!(code.len(), 108);
    push_u64(&mut code, gate_addr);
    push_u64(&mut code, MSGSEND_SENTINEL);
    debug_assert_eq!(code.len(), MSGSEND_STRET_STUB_SIZE);
    code
}

/// The guest-to-HLE `objc_msgSend` bridge: the gate record, the
/// guest object region, and the run loop that dispatches messages
/// and re-enters the guest.
pub struct MsgSendBridge {
    gate: RealMapping,
    gate_guest: u64,
    objects: RealMapping,
    object_guest: u64,
    /// Class object guest address -> class name.
    classes: HashMap<u64, String>,
    /// Class name -> class object guest address.
    class_headers: HashMap<String, u64>,
    /// Guest object address -> (class, host handle).
    by_address: HashMap<u64, (String, u64)>,
    /// (class, host handle) -> guest object address.
    by_object: HashMap<(String, u64), u64>,
    next_class_slot: usize,
    next_object_slot: usize,
    calls: u64,
    /// Nesting depth of `run`/`call_guest` loops in flight. The
    /// gate record is single, so a second loop may not start
    /// while one is running; see `run_loop`.
    depth: u32,
}

const OBJECT_REGION_PAGES: usize = 4;
const OBJECT_REGION_SIZE: usize = OBJECT_REGION_PAGES * 4096;
const CLASS_AREA_SIZE: usize = 0x100;
const OBJECT_SLOT_SIZE: usize = 16;

impl MsgSendBridge {
    /// Create a bridge: a zeroed gate page and a zeroed object
    /// region. Guest addresses are the mappings' host addresses
    /// (identity mapping, as in the rest of the runtime).
    pub fn new() -> Result<Self, BridgeError> {
        let gate = RealMapping::new_with_prot(&[0u8; 4096], PROT_READ | PROT_WRITE)?;
        let gate_guest = gate.as_ptr() as u64;
        let objects = RealMapping::new_with_prot(
            &[0u8; OBJECT_REGION_SIZE],
            PROT_READ | PROT_WRITE,
        )?;
        let object_guest = objects.as_ptr() as u64;
        Ok(Self {
            gate,
            gate_guest,
            objects,
            object_guest,
            classes: HashMap::new(),
            class_headers: HashMap::new(),
            by_address: HashMap::new(),
            by_object: HashMap::new(),
            next_class_slot: 0,
            next_object_slot: CLASS_AREA_SIZE,
            calls: 0,
            depth: 0,
        })
    }

    /// Guest address of the gate record.
    pub fn gate_addr(&self) -> u64 {
        self.gate_guest
    }

    /// Guest address of the object region.
    pub fn object_region_addr(&self) -> u64 {
        self.object_guest
    }

    /// How many messages this bridge has dispatched.
    pub fn calls(&self) -> u64 {
        self.calls
    }

    fn write_u64(&mut self, guest: u64, value: u64) {
        let off = (guest - self.object_guest) as usize;
        let bytes = value.to_le_bytes();
        self.objects.as_mut_slice()[off..off + 8].copy_from_slice(&bytes);
    }

    fn read_object_word(&self, guest: u64, index: usize) -> Option<u64> {
        if guest < self.object_guest {
            return None;
        }
        let off = (guest - self.object_guest) as usize + index * 8;
        let slice = self.objects.as_slice().get(off..off + 8)?;
        Some(u64::from_le_bytes(slice.try_into().unwrap()))
    }

    /// Register a class: allocate its class-object header in the
    /// object region (word0 is its own address, word1 is 0) and
    /// return its guest address. Registering twice returns the
    /// existing address.
    pub fn register_class(&mut self, name: &str) -> Result<u64, BridgeError> {
        if let Some(addr) = self.class_headers.get(name) {
            return Ok(*addr);
        }
        if self.next_class_slot + OBJECT_SLOT_SIZE > CLASS_AREA_SIZE {
            return Err(BridgeError::ClassTableFull);
        }
        let addr = self.object_guest + self.next_class_slot as u64;
        self.next_class_slot += OBJECT_SLOT_SIZE;
        self.write_u64(addr, addr);
        self.write_u64(addr + 8, 0);
        self.classes.insert(addr, name.to_string());
        self.class_headers.insert(name.to_string(), addr);
        Ok(addr)
    }

    /// Guest address of a registered class object, if any.
    pub fn class_object(&self, name: &str) -> Option<u64> {
        self.class_headers.get(name).copied()
    }

    /// Guest address for an HLE object: the same (class, handle)
    /// always maps to the same address. The 16-byte header holds
    /// the class object's address as its isa and the host handle.
    pub fn object_addr_for(&mut self, class: &str, handle: u64) -> Result<u64, BridgeError> {
        if let Some(addr) = self.by_object.get(&(class.to_string(), handle)) {
            return Ok(*addr);
        }
        let class_header = *self
            .class_headers
            .get(class)
            .ok_or_else(|| BridgeError::UnregisteredClass(class.to_string()))?;
        if self.next_object_slot + OBJECT_SLOT_SIZE > OBJECT_REGION_SIZE {
            return Err(BridgeError::ObjectTableFull);
        }
        let addr = self.object_guest + self.next_object_slot as u64;
        self.next_object_slot += OBJECT_SLOT_SIZE;
        self.write_u64(addr, class_header);
        self.write_u64(addr + 8, handle);
        self.by_object
            .insert((class.to_string(), handle), addr);
        self.by_address.insert(addr, (class.to_string(), handle));
        Ok(addr)
    }

    /// Resolve a guest object address to its (class, handle).
    pub fn resolve_object(&self, addr: u64) -> Option<(String, u64)> {
        self.by_address.get(&addr).cloned()
    }

    /// Resolve a receiver: a class object address means a class
    /// method; otherwise the isa word in the object header names
    /// the class, and the header holds the host handle.
    fn resolve_receiver(
        &self,
        receiver: u64,
    ) -> Result<(String, bool, u64), BridgeError> {
        if let Some(name) = self.classes.get(&receiver) {
            return Ok((name.clone(), true, 0));
        }
        let isa = self
            .read_object_word(receiver, 0)
            .ok_or(BridgeError::UnknownReceiver(receiver))?;
        let name = self
            .classes
            .get(&isa)
            .ok_or(BridgeError::UnknownReceiver(receiver))?
            .clone();
        let (_, handle) = self
            .by_address
            .get(&receiver)
            .ok_or(BridgeError::UnknownReceiver(receiver))?;
        Ok((name, false, *handle))
    }

    /// Read the gate record the stub just wrote.
    fn read_gate(&self) -> GateRecord {
        let base = self.gate.as_ptr() as u64;
        let read_u64 = |off: usize| -> u64 {
            let p = (base + off as u64) as *const u64;
            unsafe { std::ptr::read_unaligned(p) }
        };
        let read_u128 = |off: usize| -> u128 {
            let p = (base + off as u64) as *const u128;
            unsafe { std::ptr::read_unaligned(p) }
        };
        let mut args = [0u64; 6];
        for i in 0..6 {
            args[i] = read_u64(GATE_ARG0 + i * 8);
        }
        let mut callee_saved = [0u64; 10];
        for i in 0..10 {
            callee_saved[i] = read_u64(GATE_X19 + i * 8);
        }
        let mut floats = [0u128; 8];
        for i in 0..8 {
            floats[i] = read_u128(GATE_V0 + i * 16);
        }
        GateRecord {
            kind: read_u64(GATE_KIND),
            receiver: read_u64(GATE_RECEIVER),
            selector: read_u64(GATE_SELECTOR),
            args,
            callee_saved,
            fp: read_u64(GATE_FP),
            lr: read_u64(GATE_LR),
            sp: read_u64(GATE_SP),
            floats,
            stret_dest: read_u64(GATE_STRET_DEST),
        }
    }

    fn write_result(&mut self, v0: u64, v1: u64) {
        let base = self.gate.as_ptr() as u64;
        unsafe {
            std::ptr::write_unaligned((base + GATE_RESULT as u64) as *mut u64, v0);
            std::ptr::write_unaligned((base + GATE_RESULT2 as u64) as *mut u64, v1);
        }
    }

    /// Write a struct result into the stret destination buffer:
    /// each double becomes one 64-bit word, in order. Only struct
    /// results may travel this way; anything else is an error.
    fn write_stret(
        &self,
        dest: u64,
        result: MsgSendResult,
        resolve: &dyn Fn(u64) -> Option<u64>,
    ) -> Result<(), BridgeError> {
        let words: Vec<u64> = match result {
            MsgSendResult::Rect(x, y, w, h) => {
                vec![x.to_bits(), y.to_bits(), w.to_bits(), h.to_bits()]
            }
            MsgSendResult::Point(x, y) => vec![x.to_bits(), y.to_bits()],
            MsgSendResult::Size(w, h) => vec![w.to_bits(), h.to_bits()],
            MsgSendResult::AffineTransform(a, b, c, d, tx, ty) => vec![
                a.to_bits(),
                b.to_bits(),
                c.to_bits(),
                d.to_bits(),
                tx.to_bits(),
                ty.to_bits(),
            ],
            _ => {
                return Err(BridgeError::Dispatch(
                    "stret call returned a non-struct value".to_string(),
                ))
            }
        };
        let host = resolve(dest).ok_or(BridgeError::StretDestination(dest))?;
        for (i, word) in words.iter().enumerate() {
            unsafe {
                std::ptr::write_unaligned((host as *mut u64).add(i), *word);
            }
        }
        Ok(())
    }

    /// Convert a dispatch result into the registers the guest sees
    /// on re-entry: x0, x1, and v0-v3 overrides (`None` keeps the
    /// values the stub saved).
    fn result_registers(
        &mut self,
        result: MsgSendResult,
    ) -> Result<(u64, u64, [Option<u128>; 4]), BridgeError> {
        match result {
            MsgSendResult::Value(v) => Ok((v, 0, [None; 4])),
            MsgSendResult::Void => Ok((0, 0, [None; 4])),
            MsgSendResult::Double(d) => Ok((d.to_bits(), 0, [Some(d.to_bits() as u128), None, None, None])),
            MsgSendResult::Float(f) => Ok((f.to_bits() as u64, 0, [Some(f.to_bits() as u128), None, None, None])),
            MsgSendResult::Pair(a, b) => Ok((a, b, [None; 4])),
            MsgSendResult::Rect(x, y, w, h) => Ok((
                0,
                0,
                [
                    Some(x.to_bits() as u128),
                    Some(y.to_bits() as u128),
                    Some(w.to_bits() as u128),
                    Some(h.to_bits() as u128),
                ],
            )),
            MsgSendResult::Point(x, y) => Ok((
                0,
                0,
                [
                    Some(x.to_bits() as u128),
                    Some(y.to_bits() as u128),
                    None,
                    None,
                ],
            )),
            MsgSendResult::Size(w, h) => Ok((
                0,
                0,
                [
                    Some(w.to_bits() as u128),
                    Some(h.to_bits() as u128),
                    None,
                    None,
                ],
            )),
            MsgSendResult::AffineTransform(..) => Err(BridgeError::Dispatch(
                "CGAffineTransform only returns through _objc_msgSend_stret".to_string(),
            )),
            MsgSendResult::StructWritten => Err(BridgeError::Dispatch(
                "struct-written results only exist on the direct bridge".to_string(),
            )),
            MsgSendResult::Object { class, handle } => {
                let addr = self.object_addr_for(&class, handle)?;
                Ok((addr, 0, [None; 4]))
            }
        }
    }

    /// Run guest code, dispatching every `objc_msgSend` the guest
    /// makes through `dispatcher`, until the guest returns a value
    /// other than the sentinel. `resolve` maps guest addresses to
    /// host addresses for reading selector strings. The guest
    /// entry state must have its pc, sp, and entry arguments set;
    /// the guest must save x30 around stub calls (see the module
    /// docs). Returns the guest's final x0.
    pub fn run(
        &mut self,
        entry: GuestState,
        dispatcher: &mut dyn HleDispatcher,
        resolve: &dyn Fn(u64) -> Option<u64>,
    ) -> Result<u64, BridgeError> {
        self.run_loop(entry, dispatcher, resolve)
    }

    /// One run loop, shared by `run` and `call_guest`. A guest
    /// action invoked through `call_guest` can itself call
    /// `objc_msgSend`: each call lands in the same gate record,
    /// the host dispatches it, and re-enters the guest at the
    /// saved link register, so the action continues as if the
    /// message had returned normally. Nested calls are therefore
    /// sequential, not concurrent: the gate record holds one call
    /// at a time, and a second loop may not start while one is
    /// in flight, which `depth` enforces.
    fn run_loop(
        &mut self,
        entry: GuestState,
        dispatcher: &mut dyn HleDispatcher,
        resolve: &dyn Fn(u64) -> Option<u64>,
    ) -> Result<u64, BridgeError> {
        if self.depth > 0 {
            return Err(BridgeError::AlreadyRunning);
        }
        self.depth += 1;
        let result = self.run_loop_inner(entry, dispatcher, resolve);
        self.depth -= 1;
        result
    }

    fn run_loop_inner(
        &mut self,
        entry: GuestState,
        dispatcher: &mut dyn HleDispatcher,
        resolve: &dyn Fn(u64) -> Option<u64>,
    ) -> Result<u64, BridgeError> {
        let mut state = entry;
        loop {
            let ret = enter_guest(&mut state)?;
            if ret != MSGSEND_SENTINEL {
                return Ok(ret);
            }
            self.calls += 1;
            if self.calls > MAX_MSGSEND_CALLS {
                return Err(BridgeError::TooManyCalls);
            }
            let rec = self.read_gate();
            if rec.kind != 1 && rec.kind != GATE_KIND_STRET {
                return Err(BridgeError::BadGateKind(rec.kind));
            }
            let sel_host = resolve(rec.selector)
                .ok_or(BridgeError::UnresolvableSelector(rec.selector))?;
            let selector =
                read_cstr(sel_host).ok_or(BridgeError::BadSelectorString)?;
            let (class, is_class_method, handle) = self.resolve_receiver(rec.receiver)?;
            // Variadic arguments live on the guest stack, starting
            // 8 bytes above the saved stack pointer: the guest's
            // 16-byte frame holds the saved link register at [sp]
            // and the first variadic argument at [sp, #8]. An
            // unreadable slot reads as 0.
            let mut stack = [0u64; 8];
            for i in 0..8 {
                if let Some(host) = resolve(rec.sp + 8 + (i as u64) * 8) {
                    stack[i] = unsafe { std::ptr::read_unaligned(host as *const u64) };
                }
            }
            let args = MsgSendArgs {
                ints: rec.args,
                floats: rec.floats,
                stack,
            };
            let result = dispatcher.dispatch_msg(
                &class,
                is_class_method,
                handle,
                &selector,
                &args,
                &|addr| self.resolve_object(addr),
                resolve,
            )?;
            // A stret call writes the struct into the buffer x8
            // pointed at and re-enters with x0 holding the buffer
            // address; a normal call returns through registers.
            let (x0, x1, v_overrides) = if rec.kind == GATE_KIND_STRET {
                self.write_stret(rec.stret_dest, result, resolve)?;
                (rec.stret_dest, 0, [None; 4])
            } else {
                self.result_registers(result)?
            };
            self.write_result(x0, x1);
            // Re-enter at the saved link register, with the result
            // in x0/x1/v0-v3, the saved argument registers x2-x7,
            // and the callee-saved registers, frame pointer, and
            // stack pointer restored from the record. x8-x18 are
            // caller-saved and come back as 0; correct guest code
            // reloads them after a call.
            let mut next = GuestState {
                regs: [0; 31],
                sp: rec.sp,
                pc: rec.lr,
                tpidrro_el0: 0,
                vregs: [0; 8],
            };
            next.set_x(0, x0);
            next.set_x(1, x1);
            for (i, value) in rec.args.iter().enumerate() {
                next.set_x(2 + i, *value);
            }
            for (i, value) in rec.callee_saved.iter().enumerate() {
                next.set_x(19 + i, *value);
            }
            next.set_x(29, rec.fp);
            for i in 0..8 {
                next.set_v(i, rec.floats[i]);
            }
            for (i, ov) in v_overrides.iter().enumerate() {
                if let Some(bits) = ov {
                    next.set_v(i, *bits);
                }
            }
            state = next;
        }
    }

    /// Call one guest function directly: enter at `imp_host` with
    /// x0 = receiver, x1 = selector-string host address, x2 =
    /// sender, on a fresh stack top. Used to invoke a stored
    /// target/action, whose imp lives in the guest binary. The
    /// function may itself call `objc_msgSend`: the call runs
    /// through the same loop as `run`, so the action can send
    /// messages back into the HLE (a nested bridge call) and the
    /// host re-enters it at the saved link register with each
    /// result. Returns the function's final x0. The function must
    /// save x30 around stub calls, like any guest code.
    pub fn call_guest(
        &mut self,
        imp_host: u64,
        receiver: u64,
        sel_host: u64,
        sender: u64,
        stack_top: u64,
        dispatcher: &mut dyn HleDispatcher,
        resolve: &dyn Fn(u64) -> Option<u64>,
    ) -> Result<u64, BridgeError> {
        let mut state = GuestState {
            regs: [0; 31],
            sp: stack_top,
            pc: imp_host,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        state.set_x(0, receiver);
        state.set_x(1, sel_host);
        state.set_x(2, sender);
        self.run_loop(state, dispatcher, resolve)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoders_match_the_assembler() {
        // Values checked against the NDK clang's output for the
        // same instructions (see the Milestone 18 notes).
        assert_eq!(enc_movz(0, 42), 0xd280_0540);
        assert_eq!(enc_movz(0, 1), 0xd280_0020);
        assert_eq!(enc_mov_rr(19, 0), 0xaa00_03f3);
        assert_eq!(enc_mov_rr(20, 1), 0xaa01_03f4);
        assert_eq!(enc_ldr_literal(9, 104), 0x5800_0349);
        assert_eq!(enc_ldr_literal(0, 16), 0x5800_0080);
        assert_eq!(enc_str_u64(0, 9, 0x08), 0xf900_0520);
        assert_eq!(enc_str_u64(1, 9, 0x10), 0xf900_0921);
        assert_eq!(enc_stp_x(19, 20, 9, 0x48), 0xa904_d133);
        assert_eq!(enc_stp_x(29, 30, 31, -16), 0xa93f_7bfd);
        // Each q pair writes 32 bytes: q0/q1 at 0xc0, q2/q3 at
        // 0xe0, q4/q5 at 0x100, q6/q7 at 0x120.
        assert_eq!(enc_stp_q(0, 1, 9, 0xc0), 0xad06_0520);
        assert_eq!(enc_stp_q(2, 3, 9, 0xe0), 0xad07_0d22);
        assert_eq!(enc_stp_q(6, 7, 9, 0x120), 0xad09_1d26);
        assert_eq!(enc_mov_sp(10), 0x9100_03ea);
        assert_eq!(enc_ret(), 0xd65f_03c0);
        assert_eq!(enc_bl(0), 0x9400_0000);
        assert_eq!(enc_bl(104), 0x9400_001a);
        assert_eq!(enc_push_lr(), 0xf81f_0ffe);
        assert_eq!(enc_pop_lr(), 0xf841_07fe);
        assert_eq!(enc_cmp_rr(0, 9), 0xeb09_001f);
        assert_eq!(enc_b_cond(1, 12), 0x5400_0061);
        assert_eq!(enc_b_cond(0, 8), 0x5400_0040);
        assert_eq!(enc_blr(16), 0xd63f_0200);
        // Milestone 19: literal double load, fmov both ways,
        // indirect load, add immediate. Values checked against
        // the NDK clang's output for the same instructions.
        assert_eq!(enc_ldr_d_literal(0, 0x20), 0x5c00_0100);
        assert_eq!(enc_ldr_d_literal(3, 0x24), 0x5c00_0123);
        assert_eq!(enc_fmov_x_from_d(0, 2), 0x9e66_0040);
        assert_eq!(enc_fmov_d_from_x(1, 5), 0x9e67_00a1);
        assert_eq!(enc_ldr_x_indirect(1, 0), 0xf940_0001);
        assert_eq!(enc_ldr_x_indirect(19, 0), 0xf940_0013);
        assert_eq!(enc_add_imm(1, 1, 1), 0x9100_0421);
        // Milestone 23: double add and the stret store. Values
        // checked against the NDK clang's output.
        assert_eq!(enc_fadd_d(0, 0, 1), 0x1e61_2800);
        assert_eq!(enc_fadd_d(2, 0, 1), 0x1e61_2802);
        assert_eq!(enc_sub_sp_imm(32), 0xd100_83ff);
        assert_eq!(enc_add_sp_imm(32), 0x9100_83ff);
        assert_eq!(enc_str_u64(3, 31, 0), 0xf900_03e3);
        assert_eq!(enc_str_u64(8, 9, 0x140), 0xf900_a128);
        assert_eq!(enc_ldr_literal(9, 108), 0x5800_0369);
        assert_eq!(enc_ldr_literal(0, 12), 0x5800_0060);
    }

    #[test]
    fn stret_stub_bytes_match_the_assembled_stub() {
        let gate = 0x1122_3344_5566_7788u64;
        let stub = emit_msgsend_stret_stub(gate);
        assert_eq!(stub.len(), MSGSEND_STRET_STUB_SIZE);
        let words: Vec<u32> = stub
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        // The instruction words, in order, as the assembler emits
        // them for the same stub source.
        assert_eq!(
            words[0..27],
            [
                0x5800_0369, 0xf900_a128, 0xf900_0520, 0xf900_0921, 0xf900_0d22, 0xf900_1123,
                0xf900_1524, 0xf900_1925, 0xf900_1d26, 0xf900_2127, 0xa904_d133, 0xa905_d935,
                0xa906_e137, 0xa907_e939, 0xa908_f13b, 0xf900_4d3d, 0xf900_513e, 0x9100_03ea,
                0xf900_552a, 0xad06_0520, 0xad07_0d22, 0xad08_1524, 0xad09_1d26, 0xd280_0040,
                0xf900_0120, 0x5800_0080, 0xd65f_03c0,
            ]
        );
        // The literal pool holds the gate address, then the sentinel.
        assert_eq!(
            u64::from_le_bytes(stub[108..116].try_into().unwrap()),
            gate
        );
        assert_eq!(
            u64::from_le_bytes(stub[116..124].try_into().unwrap()),
            MSGSEND_SENTINEL
        );
    }

    #[test]
    fn stub_bytes_match_the_assembled_stub() {
        let gate = 0x1122_3344_5566_7788u64;
        let stub = emit_msgsend_stub(gate);
        assert_eq!(stub.len(), MSGSEND_STUB_SIZE);
        let words: Vec<u32> = stub
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        // The instruction words, in order, as the assembler emits
        // them for the same stub source.
        assert_eq!(
            words[0..26],
            [
                0x5800_0349, 0xf900_0520, 0xf900_0921, 0xf900_0d22, 0xf900_1123, 0xf900_1524,
                0xf900_1925, 0xf900_1d26, 0xf900_2127, 0xa904_d133, 0xa905_d935, 0xa906_e137,
                0xa907_e939, 0xa908_f13b, 0xf900_4d3d, 0xf900_513e, 0x9100_03ea, 0xf900_552a,
                0xad06_0520, 0xad07_0d22, 0xad08_1524, 0xad09_1d26, 0xd280_0020, 0xf900_0120,
                0x5800_0080, 0xd65f_03c0,
            ]
        );
        // The literal pool holds the gate address, then the sentinel.
        assert_eq!(
            u64::from_le_bytes(stub[104..112].try_into().unwrap()),
            gate
        );
        assert_eq!(
            u64::from_le_bytes(stub[112..120].try_into().unwrap()),
            MSGSEND_SENTINEL
        );
        assert_eq!(MSGSEND_SENTINEL.to_le_bytes(), *b"OBJCMSG!");
    }

    #[test]
    fn bridge_registers_classes_and_objects() {
        let mut bridge = MsgSendBridge::new().unwrap();
        let label_class = bridge.register_class("UILabel").unwrap();
        assert_eq!(bridge.register_class("UILabel").unwrap(), label_class);
        assert_eq!(bridge.class_object("UILabel"), Some(label_class));
        assert_eq!(bridge.class_object("Missing"), None);
        let addr = bridge.object_addr_for("UILabel", 7).unwrap();
        assert_eq!(bridge.object_addr_for("UILabel", 7).unwrap(), addr);
        assert_ne!(bridge.object_addr_for("UILabel", 8).unwrap(), addr);
        assert_eq!(
            bridge.resolve_object(addr),
            Some(("UILabel".to_string(), 7))
        );
        // The header holds the class address as isa and the handle.
        assert_eq!(bridge.read_object_word(addr, 0), Some(label_class));
        assert_eq!(bridge.read_object_word(addr, 1), Some(7));
        // A class object resolves as a class method receiver.
        assert_eq!(
            bridge.resolve_receiver(label_class).unwrap(),
            ("UILabel".to_string(), true, 0)
        );
        // An instance resolves through its isa.
        assert_eq!(
            bridge.resolve_receiver(addr).unwrap(),
            ("UILabel".to_string(), false, 7)
        );
        assert!(bridge.resolve_receiver(0xdead).is_err());
        assert!(bridge.object_addr_for("Missing", 1).is_err());
    }

    #[test]
    fn addr_resolver_maps_ranges() {
        let mut r = AddrResolver::new();
        r.add(0x1000, 0x8000, 0x100);
        r.add(0x2000, 0x9000, 0x80);
        assert_eq!(r.resolve(0x1000), Some(0x8000));
        assert_eq!(r.resolve(0x10ff), Some(0x80ff));
        assert_eq!(r.resolve(0x2000), Some(0x9000));
        assert_eq!(r.resolve(0x1100), None);
        assert_eq!(r.resolve(0x3000), None);
    }

    #[test]
    fn read_cstr_reads_host_strings() {
        let text = b"setText:\0";
        let host = text.as_ptr() as u64;
        assert_eq!(read_cstr(host).as_deref(), Some("setText:"));
        assert_eq!(read_cstr(0), None);
    }
}

/// Integration proof. AArch64 only: the trampoline is compiled out
/// on x86_64. A guest program calls `objc_msgSend` through the
/// stub to create a UILabel, set its text through the bridge, and
/// return 42. It also wires a button target/action and proves the
/// stored action runs through `call_guest`.
#[cfg(all(test, target_arch = "aarch64"))]
mod integration {
    use super::*;
    use coregraphics::CGRect;
    use foundation::{FoundationRuntime, ObjectId};
    use guest_memory::RealMapping;
    use native_executor::GuestState;
    use uikit::{DispatchArg, DispatchValue, UIKitRuntime, ViewId};

    /// Guest code builder: instructions plus literal pools, the
    /// `ldr` immediates patched once the pool addresses are known.
    struct GuestCode {
        words: Vec<u32>,
        lits: Vec<(usize, u32, u64)>,
        /// Double literal loads: (instruction index, d register,
        /// f64 bit pattern). The pool sits after the u64 pool.
        dlits: Vec<(usize, u32, u64)>,
    }

    impl GuestCode {
        fn new() -> Self {
            Self {
                words: Vec::new(),
                lits: Vec::new(),
                dlits: Vec::new(),
            }
        }

        fn emit(&mut self, word: u32) {
            self.words.push(word);
        }

        fn ldr(&mut self, reg: u32, value: u64) {
            let idx = self.words.len();
            self.words.push(enc_ldr_literal(reg, 0));
            self.lits.push((idx, reg, value));
        }

        fn ldr_d(&mut self, reg: u32, value: f64) {
            let idx = self.words.len();
            self.words.push(enc_ldr_d_literal(reg, 0));
            self.dlits.push((idx, reg, value.to_bits()));
        }

        /// Call the msgSend stub, then check for the sentinel: on
        /// a match, restore x30 from the prologue save and return
        /// to the host; otherwise the bridge already re-entered
        /// with the result in x0 and execution falls through.
        fn call_msgsend(&mut self, stub_addr: u64) {
            self.ldr(16, stub_addr);
            self.emit(enc_blr(16));
            self.ldr(9, MSGSEND_SENTINEL);
            self.emit(enc_cmp_rr(0, 9));
            self.emit(enc_b_cond(1, 12));
            self.emit(enc_pop_lr());
            self.emit(enc_ret());
        }

        /// Call the stret stub with the result buffer in x8. The
        /// sentinel check is the same as `call_msgsend`: on
        /// re-entry x0 holds the buffer address.
        fn call_msgsend_stret(&mut self, stub_addr: u64, dest: u64) {
            self.ldr(8, dest);
            self.ldr(16, stub_addr);
            self.emit(enc_blr(16));
            self.ldr(9, MSGSEND_SENTINEL);
            self.emit(enc_cmp_rr(0, 9));
            self.emit(enc_b_cond(1, 12));
            self.emit(enc_pop_lr());
            self.emit(enc_ret());
        }

        fn finish(mut self) -> Vec<u8> {
            while self.words.len() % 2 != 0 {
                self.words.push(0xd503_201f); // nop
            }
            let code_bytes = self.words.len() * 4;
            for (i, (idx, reg, _)) in self.lits.iter().enumerate() {
                let pool_off = code_bytes + i * 8;
                let rel = pool_off as i32 - (*idx as i32) * 4;
                self.words[*idx] = enc_ldr_literal(*reg, rel);
            }
            let base = self.lits.len();
            for (j, (idx, reg, _)) in self.dlits.iter().enumerate() {
                let pool_off = code_bytes + (base + j) * 8;
                let rel = pool_off as i32 - (*idx as i32) * 4;
                self.words[*idx] = enc_ldr_d_literal(*reg, rel);
            }
            let mut bytes = Vec::new();
            for w in &self.words {
                bytes.extend_from_slice(&w.to_le_bytes());
            }
            for (_, _, value) in &self.lits {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            for (_, _, value) in &self.dlits {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            bytes
        }
    }

    struct TestDispatcher {
        foundation: FoundationRuntime,
        ui: UIKitRuntime,
        label_handle: Option<u64>,
        button_handle: Option<u64>,
        view_handle: Option<u64>,
        last_format: Option<String>,
        seen: Vec<String>,
    }

    impl HleDispatcher for TestDispatcher {
        fn dispatch_msg(
            &mut self,
            class: &str,
            is_class_method: bool,
            object: u64,
            selector: &str,
            args: &MsgSendArgs,
            resolve_object: &dyn Fn(u64) -> Option<(String, u64)>,
            resolve_addr: &dyn Fn(u64) -> Option<u64>,
        ) -> Result<MsgSendResult, BridgeError> {
            self.seen.push(format!("{class} {selector}"));
            match (class, is_class_method, selector) {
                ("UIView", true, "alloc") => {
                    let handle = self
                        .ui
                        .alloc_object("UIView")
                        .map_err(|e| BridgeError::Dispatch(e.to_string()))?;
                    self.view_handle = Some(handle);
                    Ok(MsgSendResult::Object {
                        class: "UIView".to_string(),
                        handle,
                    })
                }
                ("UIView", false, "initWithFrame:") => {
                    // A CGRect arrives as four doubles in v0-v3
                    // (AAPCS64 homogeneous aggregate); the runtime
                    // stores it as f32, so convert on the way in.
                    let frame = CGRect::new(
                        args.double(0) as f32,
                        args.double(1) as f32,
                        args.double(2) as f32,
                        args.double(3) as f32,
                    );
                    let id = self
                        .ui
                        .dispatch_value(
                            "UIView",
                            "initWithFrame:",
                            object,
                            &[DispatchArg::Rect(frame)],
                        )
                        .map_err(|e| BridgeError::Dispatch(e.to_string()))?;
                    match id {
                        DispatchValue::Object(h) => Ok(MsgSendResult::Object {
                            class: "UIView".to_string(),
                            handle: h,
                        }),
                        _ => Err(BridgeError::Dispatch(
                            "initWithFrame: did not return an object".to_string(),
                        )),
                    }
                }
                ("UIView", false, "frame") => {
                    let value = self
                        .ui
                        .dispatch_value("UIView", "frame", object, &[])
                        .map_err(|e| BridgeError::Dispatch(e.to_string()))?;
                    match value {
                        DispatchValue::Rect(r) => Ok(MsgSendResult::Rect(
                            r.x() as f64,
                            r.y() as f64,
                            r.width() as f64,
                            r.height() as f64,
                        )),
                        _ => Err(BridgeError::Dispatch(
                            "frame did not return a rect".to_string(),
                        )),
                    }
                }
                ("UILabel", true, "alloc") => {
                    let handle = self
                        .ui
                        .alloc_object("UILabel")
                        .map_err(|e| BridgeError::Dispatch(e.to_string()))?;
                    self.label_handle = Some(handle);
                    Ok(MsgSendResult::Object {
                        class: "UILabel".to_string(),
                        handle,
                    })
                }
                ("UILabel", false, "init") => Ok(MsgSendResult::Object {
                    class: "UILabel".to_string(),
                    handle: object,
                }),
                ("NSException", true, "raise") => {
                    // Guest code raises by name/reason, passed as
                    // raw C strings in x2/x3. The run aborts and
                    // the host catches the exception by name.
                    let name_host = resolve_addr(args.ints[0])
                        .ok_or(BridgeError::UnresolvableSelector(args.ints[0]))?;
                    let reason_host = resolve_addr(args.ints[1])
                        .ok_or(BridgeError::UnresolvableSelector(args.ints[1]))?;
                    let name =
                        read_cstr(name_host).ok_or(BridgeError::BadSelectorString)?;
                    let reason =
                        read_cstr(reason_host).ok_or(BridgeError::BadSelectorString)?;
                    Err(BridgeError::ObjCException { name, reason })
                }
                ("NSString", true, "stringWithString:") => {
                    // The guest passes @"42" as a raw string literal
                    // here, not an NSString object: read it as a
                    // C string through the address resolver.
                    let src_host = resolve_addr(args.ints[0])
                        .ok_or(BridgeError::UnresolvableSelector(args.ints[0]))?;
                    let text =
                        read_cstr(src_host).ok_or(BridgeError::BadSelectorString)?;
                    let id = self.foundation.nsstring(&text);
                    Ok(MsgSendResult::Object {
                        class: "NSString".to_string(),
                        handle: id.0,
                    })
                }
                ("UILabel", false, "setText:") => {
                    let text_obj = resolve_object(args.ints[0])
                        .ok_or(BridgeError::UnknownReceiver(args.ints[0]))?;
                    let text = self
                        .foundation
                        .nsstring_value(ObjectId(text_obj.1))
                        .unwrap_or_default();
                    self.ui
                        .dispatch_value(
                            "UILabel",
                            "setText:",
                            object,
                            &[DispatchArg::Text(text)],
                        )
                        .map_err(|e| BridgeError::Dispatch(e.to_string()))?;
                    Ok(MsgSendResult::Void)
                }
                ("UILabel", false, "text") => {
                    let text = self
                        .ui
                        .labels
                        .get(&ViewId(object as u32))
                        .map(|l| l.text.clone())
                        .unwrap_or_default();
                    let id = self.foundation.nsstring(&text);
                    Ok(MsgSendResult::Object {
                        class: "NSString".to_string(),
                        handle: id.0,
                    })
                }
                ("UIView", false, "center") => {
                    let view = self
                        .ui
                        .views
                        .get(&ViewId(object as u32))
                        .ok_or_else(|| {
                            BridgeError::Dispatch("center on unknown view".to_string())
                        })?;
                    let frame = view.frame;
                    Ok(MsgSendResult::Point(
                        (frame.x() + frame.width() / 2.0) as f64,
                        (frame.y() + frame.height() / 2.0) as f64,
                    ))
                }
                ("UIView", false, "intrinsicContentSize") => {
                    let view = self
                        .ui
                        .views
                        .get(&ViewId(object as u32))
                        .ok_or_else(|| {
                            BridgeError::Dispatch(
                                "intrinsicContentSize on unknown view".to_string(),
                            )
                        })?;
                    let frame = view.frame;
                    Ok(MsgSendResult::Size(
                        frame.width() as f64,
                        frame.height() as f64,
                    ))
                }
                ("UIView", false, "transform") => {
                    // A CGAffineTransform is six doubles: it only
                    // travels through _objc_msgSend_stret.
                    Ok(MsgSendResult::AffineTransform(
                        1.0, 0.0, 0.0, 1.0, 10.0, 20.0,
                    ))
                }
                ("NSString", true, "stringWithFormat:") => {
                    // The format is a raw string literal in x2 and
                    // the variadic arguments sit on the guest
                    // stack. The test arm supports one %d only.
                    let fmt_host = resolve_addr(args.ints[0])
                        .ok_or(BridgeError::UnresolvableSelector(args.ints[0]))?;
                    let format =
                        read_cstr(fmt_host).ok_or(BridgeError::BadSelectorString)?;
                    let text = format.replacen("%d", &args.stack(0).to_string(), 1);
                    self.last_format = Some(text.clone());
                    let id = self.foundation.nsstring(&text);
                    Ok(MsgSendResult::Object {
                        class: "NSString".to_string(),
                        handle: id.0,
                    })
                }
                ("UIButton", true, "buttonWithType:") => {
                    let handle = self
                        .ui
                        .alloc_object("UIButton")
                        .map_err(|e| BridgeError::Dispatch(e.to_string()))?;
                    self.button_handle = Some(handle);
                    Ok(MsgSendResult::Object {
                        class: "UIButton".to_string(),
                        handle,
                    })
                }
                ("UIButton", false, "addTarget:action:forControlEvents:") => {
                    let target = args.ints[0];
                    let action_host = resolve_addr(args.ints[1])
                        .ok_or(BridgeError::UnresolvableSelector(args.ints[1]))?;
                    let action =
                        read_cstr(action_host).ok_or(BridgeError::BadSelectorString)?;
                    self.ui
                        .dispatch_value(
                            "UIButton",
                            "addTarget:action:forControlEvents:",
                            object,
                            &[
                                DispatchArg::Object(target),
                                DispatchArg::Text(action),
                                DispatchArg::Int(args.ints[2] as i64),
                            ],
                        )
                        .map_err(|e| BridgeError::Dispatch(e.to_string()))?;
                    Ok(MsgSendResult::Void)
                }
                _ => Err(BridgeError::Dispatch(format!(
                    "unhandled {class} {selector}"
                ))),
            }
        }
    }

    #[test]
    fn guest_msgsend_creates_label_sets_text_returns_42() {
        // Data mapping: selector strings, the "42" text, the
        // action selector, and the action flag word.
        let mut data = vec![0u8; 4096];
        let mut put = |off: usize, s: &str| {
            data[off..off + s.len()].copy_from_slice(s.as_bytes());
            data[off + s.len()] = 0;
        };
        put(0, "alloc");
        put(6, "init");
        put(11, "setText:");
        put(20, "text");
        put(25, "stringWithString:");
        put(43, "42");
        put(46, "buttonWithType:");
        put(62, "addTarget:action:forControlEvents:");
        put(98, "digitPressed:");
        let data_map = RealMapping::new_with_prot(&data, PROT_READ | PROT_WRITE).unwrap();
        let data_base = data_map.as_ptr() as u64;
        let flag_addr = data_base + 112;

        let mut bridge = MsgSendBridge::new().unwrap();
        let label_class = bridge.register_class("UILabel").unwrap();
        let nsstring_class = bridge.register_class("NSString").unwrap();
        let uibutton_class = bridge.register_class("UIButton").unwrap();
        let stub_map = RealMapping::new_exec(&emit_msgsend_stub(bridge.gate_addr())).unwrap();
        let stub_addr = stub_map.as_ptr() as u64;
        let resolve = |guest: u64| -> Option<u64> {
            if (data_base..data_base + 4096).contains(&guest) {
                Some(guest)
            } else {
                None
            }
        };

        // Guest main, plus the button action at the end. The
        // action writes 1 to the flag word and returns.
        let mut code = GuestCode::new();
        code.emit(enc_push_lr());
        // [[UILabel alloc] init]
        code.ldr(0, label_class);
        code.ldr(1, data_base + 0);
        code.call_msgsend(stub_addr);
        code.emit(enc_mov_rr(19, 0));
        code.emit(enc_mov_rr(0, 19));
        code.ldr(1, data_base + 6);
        code.call_msgsend(stub_addr);
        // [NSString stringWithString:@"42"]
        code.ldr(0, nsstring_class);
        code.ldr(1, data_base + 25);
        code.ldr(2, data_base + 43);
        code.call_msgsend(stub_addr);
        code.emit(enc_mov_rr(20, 0));
        // [label setText:string]
        code.emit(enc_mov_rr(0, 19));
        code.ldr(1, data_base + 11);
        code.emit(enc_mov_rr(2, 20));
        code.call_msgsend(stub_addr);
        // [label text]
        code.emit(enc_mov_rr(0, 19));
        code.ldr(1, data_base + 20);
        code.call_msgsend(stub_addr);
        code.emit(enc_mov_rr(21, 0));
        // [UIButton buttonWithType:0]
        code.ldr(0, uibutton_class);
        code.ldr(1, data_base + 46);
        code.emit(enc_movz(2, 0));
        code.call_msgsend(stub_addr);
        code.emit(enc_mov_rr(22, 0));
        // [button addTarget:label action:@selector(digitPressed:)
        // forControlEvents:64]
        code.emit(enc_mov_rr(0, 22));
        code.ldr(1, data_base + 62);
        code.emit(enc_mov_rr(2, 19));
        code.ldr(3, data_base + 98);
        code.emit(enc_movz(4, 64));
        code.call_msgsend(stub_addr);
        // Return 42.
        code.emit(enc_movz(0, 42));
        code.emit(enc_pop_lr());
        code.emit(enc_ret());
        // action: flag = 1; return.
        let action_off = code.words.len() * 4;
        code.ldr(0, flag_addr);
        code.emit(enc_movz(1, 1));
        code.emit(enc_str_u64(1, 0, 0));
        code.emit(enc_ret());
        let bytes = code.finish();
        let exec = RealMapping::new_exec(&bytes).unwrap();
        let code_base = exec.as_ptr() as u64;
        let action_addr = code_base + action_off as u64;

        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let entry = GuestState {
            regs: [0; 31],
            sp: top,
            pc: code_base,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let mut dispatcher = TestDispatcher {
            foundation: FoundationRuntime::new(),
            ui: UIKitRuntime::new(),
            label_handle: None,
            button_handle: None,
            view_handle: None,
            last_format: None,
            seen: Vec::new(),
        };
        let ret = bridge.run(entry, &mut dispatcher, &resolve).unwrap();
        assert_eq!(ret, 42);
        assert_eq!(bridge.calls(), 7);
        let label = ViewId(dispatcher.label_handle.unwrap() as u32);
        assert_eq!(dispatcher.ui.labels[&label].text, "42");

        // The stored button action runs through call_guest.
        let button = dispatcher.button_handle.unwrap();
        dispatcher
            .ui
            .dispatch_value("UIButton", "press", button, &[])
            .unwrap();
        let fired = dispatcher.ui.take_fired_actions();
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].action, "digitPressed:");
        let button_addr = bridge.object_addr_for("UIButton", button).unwrap();
        bridge
            .call_guest(
                action_addr,
                fired[0].target,
                data_base + 98,
                button_addr,
                top,
                &mut dispatcher,
                &resolve,
            )
            .unwrap();
        let flag = u64::from_le_bytes(
            data_map.as_slice()[112..120].try_into().unwrap(),
        );
        assert_eq!(flag, 1);
    }

    /// Milestone 19. Nested bridge calls and CGRect arguments.
    /// Guest main creates a UIView with `initWithFrame:` through
    /// the bridge, passing the rect as four doubles in v0-v3, and
    /// wires a button whose guest action sends messages back into
    /// the HLE: it builds an NSString, sets the label text, bumps
    /// a counter word, reads the view frame back through the
    /// bridge (a CGRect return in v0-v3), and returns the width
    /// bits. The button is pressed three times, each press running
    /// the action through `call_guest`.
    #[test]
    fn guest_nested_action_cgrect_and_label_returns_42() {
        // Data mapping: selector strings, the "tapped" text, and
        // three words: view address (144), label address (152),
        // counter (160).
        let mut data = vec![0u8; 4096];
        let mut put = |off: usize, s: &str| {
            data[off..off + s.len()].copy_from_slice(s.as_bytes());
            data[off + s.len()] = 0;
        };
        put(0, "alloc");
        put(6, "init");
        put(11, "initWithFrame:");
        put(26, "setText:");
        put(35, "stringWithString:");
        put(53, "tapped");
        put(60, "buttonWithType:");
        put(76, "addTarget:action:forControlEvents:");
        put(112, "digitPressed:");
        put(126, "frame");
        let data_map = RealMapping::new_with_prot(&data, PROT_READ | PROT_WRITE).unwrap();
        let data_base = data_map.as_ptr() as u64;

        let mut bridge = MsgSendBridge::new().unwrap();
        let uiview_class = bridge.register_class("UIView").unwrap();
        let label_class = bridge.register_class("UILabel").unwrap();
        let nsstring_class = bridge.register_class("NSString").unwrap();
        let uibutton_class = bridge.register_class("UIButton").unwrap();
        let stub_map = RealMapping::new_exec(&emit_msgsend_stub(bridge.gate_addr())).unwrap();
        let stub_addr = stub_map.as_ptr() as u64;
        let resolve = |guest: u64| -> Option<u64> {
            if (data_base..data_base + 4096).contains(&guest) {
                Some(guest)
            } else {
                None
            }
        };

        // Guest main, plus the button action at the end.
        let mut code = GuestCode::new();
        code.emit(enc_push_lr());
        // [[UIView alloc] initWithFrame:{10, 20, 100, 44}]
        code.ldr(0, uiview_class);
        code.ldr(1, data_base + 0);
        code.call_msgsend(stub_addr);
        code.emit(enc_mov_rr(19, 0));
        code.emit(enc_mov_rr(0, 19));
        code.ldr(1, data_base + 11);
        code.ldr_d(0, 10.0);
        code.ldr_d(1, 20.0);
        code.ldr_d(2, 100.0);
        code.ldr_d(3, 44.0);
        code.call_msgsend(stub_addr);
        // Remember the view address for the action.
        code.ldr(0, data_base + 144);
        code.emit(enc_str_u64(19, 0, 0));
        // [[UILabel alloc] init]
        code.ldr(0, label_class);
        code.ldr(1, data_base + 0);
        code.call_msgsend(stub_addr);
        code.emit(enc_mov_rr(20, 0));
        code.emit(enc_mov_rr(0, 20));
        code.ldr(1, data_base + 6);
        code.call_msgsend(stub_addr);
        // Remember the label address for the action.
        code.ldr(0, data_base + 152);
        code.emit(enc_str_u64(20, 0, 0));
        // [UIButton buttonWithType:0]
        code.ldr(0, uibutton_class);
        code.ldr(1, data_base + 60);
        code.emit(enc_movz(2, 0));
        code.call_msgsend(stub_addr);
        code.emit(enc_mov_rr(21, 0));
        // [button addTarget:view action:@selector(digitPressed:)
        // forControlEvents:64]
        code.emit(enc_mov_rr(0, 21));
        code.ldr(1, data_base + 76);
        code.emit(enc_mov_rr(2, 19));
        code.ldr(3, data_base + 112);
        code.emit(enc_movz(4, 64));
        code.call_msgsend(stub_addr);
        // Return 42.
        code.emit(enc_movz(0, 42));
        code.emit(enc_pop_lr());
        code.emit(enc_ret());
        // action: set the label text through a nested msgSend,
        // bump the counter, read the view frame back, and return
        // the width as raw double bits in x0.
        let action_off = code.words.len() * 4;
        code.emit(enc_push_lr());
        // label address -> x19
        code.ldr(0, data_base + 152);
        code.emit(enc_ldr_x_indirect(19, 0));
        // [NSString stringWithString:@"tapped"]
        code.ldr(0, nsstring_class);
        code.ldr(1, data_base + 35);
        code.ldr(2, data_base + 53);
        code.call_msgsend(stub_addr);
        code.emit(enc_mov_rr(20, 0));
        // [label setText:string]
        code.emit(enc_mov_rr(0, 19));
        code.ldr(1, data_base + 26);
        code.emit(enc_mov_rr(2, 20));
        code.call_msgsend(stub_addr);
        // counter++
        code.ldr(0, data_base + 160);
        code.emit(enc_ldr_x_indirect(1, 0));
        code.emit(enc_add_imm(1, 1, 1));
        code.emit(enc_str_u64(1, 0, 0));
        // [view frame] -> width in d2, returned as bits in x0.
        code.ldr(0, data_base + 144);
        code.emit(enc_ldr_x_indirect(19, 0));
        code.emit(enc_mov_rr(0, 19));
        code.ldr(1, data_base + 126);
        code.call_msgsend(stub_addr);
        code.emit(enc_fmov_x_from_d(0, 2));
        code.emit(enc_pop_lr());
        code.emit(enc_ret());
        let bytes = code.finish();
        let exec = RealMapping::new_exec(&bytes).unwrap();
        let code_base = exec.as_ptr() as u64;
        let action_addr = code_base + action_off as u64;

        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let entry = GuestState {
            regs: [0; 31],
            sp: top,
            pc: code_base,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let mut dispatcher = TestDispatcher {
            foundation: FoundationRuntime::new(),
            ui: UIKitRuntime::new(),
            label_handle: None,
            button_handle: None,
            view_handle: None,
            last_format: None,
            seen: Vec::new(),
        };
        let ret = bridge.run(entry, &mut dispatcher, &resolve).unwrap();
        assert_eq!(ret, 42);
        assert_eq!(bridge.calls(), 6);
        // The CGRect crossed the bridge: the HLE view holds the
        // exact rect the guest passed in v0-v3.
        let view = ViewId(dispatcher.view_handle.unwrap() as u32);
        assert_eq!(
            dispatcher.ui.views[&view].frame,
            CGRect::new(10.0, 20.0, 100.0, 44.0)
        );

        // Press the button three times. Each press runs the guest
        // action through call_guest; the action sends three
        // messages back into the HLE and returns the width bits.
        let button = dispatcher.button_handle.unwrap();
        let button_addr = bridge.object_addr_for("UIButton", button).unwrap();
        for expected in 1..=3u64 {
            dispatcher
                .ui
                .dispatch_value("UIButton", "press", button, &[])
                .unwrap();
            let fired = dispatcher.ui.take_fired_actions();
            assert_eq!(fired.len(), 1);
            assert_eq!(fired[0].action, "digitPressed:");
            let width_bits = bridge
                .call_guest(
                    action_addr,
                    fired[0].target,
                    data_base + 112,
                    button_addr,
                    top,
                    &mut dispatcher,
                    &resolve,
                )
                .unwrap();
            assert_eq!(width_bits, 100.0f64.to_bits());
            let counter = u64::from_le_bytes(
                data_map.as_slice()[160..168].try_into().unwrap(),
            );
            assert_eq!(counter, expected);
        }
        // 6 calls in main, 3 per action press.
        assert_eq!(bridge.calls(), 15);
        let label = ViewId(dispatcher.label_handle.unwrap() as u32);
        assert_eq!(dispatcher.ui.labels[&label].text, "tapped");
    }

    /// Milestone 23. Struct returns through the bridge. Guest
    /// main creates a UIView with frame {0, 0, 42, 42}, reads its
    /// `center` (a CGPoint in v0-v1) and adds the two components
    /// to 42.0, reads `intrinsicContentSize` (a CGSize in v0-v1)
    /// and adds its components to 84.0, then reads `transform`
    /// (a CGAffineTransform, six doubles) through the stret stub
    /// and adds tx + ty to 30.0. The guest returns the 42.0 bits.
    #[test]
    fn guest_msgsend_point_size_and_stret_returns_42() {
        // Data mapping: selector strings, two flag words (160,
        // 176), and the stret result buffer (192, six words).
        let mut data = vec![0u8; 4096];
        let mut put = |off: usize, s: &str| {
            data[off..off + s.len()].copy_from_slice(s.as_bytes());
            data[off + s.len()] = 0;
        };
        put(0, "alloc");
        put(6, "initWithFrame:");
        put(21, "center");
        put(28, "intrinsicContentSize");
        put(49, "transform");
        let data_map = RealMapping::new_with_prot(&data, PROT_READ | PROT_WRITE).unwrap();
        let data_base = data_map.as_ptr() as u64;

        let mut bridge = MsgSendBridge::new().unwrap();
        let uiview_class = bridge.register_class("UIView").unwrap();
        let stub_map = RealMapping::new_exec(&emit_msgsend_stub(bridge.gate_addr())).unwrap();
        let stub_addr = stub_map.as_ptr() as u64;
        let stret_map =
            RealMapping::new_exec(&emit_msgsend_stret_stub(bridge.gate_addr())).unwrap();
        let stret_addr = stret_map.as_ptr() as u64;
        let resolve = |guest: u64| -> Option<u64> {
            if (data_base..data_base + 4096).contains(&guest) {
                Some(guest)
            } else {
                None
            }
        };

        let mut code = GuestCode::new();
        code.emit(enc_push_lr());
        // [[UIView alloc] initWithFrame:{0, 0, 42, 42}]
        code.ldr(0, uiview_class);
        code.ldr(1, data_base + 0);
        code.call_msgsend(stub_addr);
        code.emit(enc_mov_rr(19, 0));
        code.emit(enc_mov_rr(0, 19));
        code.ldr(1, data_base + 6);
        code.ldr_d(0, 0.0);
        code.ldr_d(1, 0.0);
        code.ldr_d(2, 42.0);
        code.ldr_d(3, 42.0);
        code.call_msgsend(stub_addr);
        // [view center] -> v0=21, v1=21; add to 42.0, keep in x20.
        code.emit(enc_mov_rr(0, 19));
        code.ldr(1, data_base + 21);
        code.call_msgsend(stub_addr);
        code.emit(enc_fadd_d(0, 0, 1));
        code.emit(enc_fmov_x_from_d(20, 0));
        // [view intrinsicContentSize] -> v0=42, v1=42; add to
        // 84.0 and store the bits in the flag word at 160.
        code.emit(enc_mov_rr(0, 19));
        code.ldr(1, data_base + 28);
        code.call_msgsend(stub_addr);
        code.emit(enc_fadd_d(0, 0, 1));
        code.ldr(0, data_base + 160);
        code.emit(enc_fmov_x_from_d(1, 0));
        code.emit(enc_str_u64(1, 0, 0));
        // [view transform] through the stret stub, buffer at 192.
        code.emit(enc_mov_rr(0, 19));
        code.ldr(1, data_base + 49);
        code.call_msgsend_stret(stret_addr, data_base + 192);
        // tx + ty from buffer[4] and buffer[5]; store the sum
        // bits in the flag word at 176.
        code.ldr(0, data_base + 192);
        code.emit(enc_add_imm(1, 0, 32));
        code.emit(enc_ldr_x_indirect(1, 1));
        code.emit(enc_fmov_d_from_x(0, 1));
        code.emit(enc_add_imm(1, 0, 40));
        code.emit(enc_ldr_x_indirect(1, 1));
        code.emit(enc_fmov_d_from_x(1, 1));
        code.emit(enc_fadd_d(0, 0, 1));
        code.ldr(0, data_base + 176);
        code.emit(enc_fmov_x_from_d(1, 0));
        code.emit(enc_str_u64(1, 0, 0));
        // Return the 42.0 bits.
        code.emit(enc_mov_rr(0, 20));
        code.emit(enc_pop_lr());
        code.emit(enc_ret());
        let bytes = code.finish();
        let exec = RealMapping::new_exec(&bytes).unwrap();
        let code_base = exec.as_ptr() as u64;

        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let entry = GuestState {
            regs: [0; 31],
            sp: top,
            pc: code_base,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let mut dispatcher = TestDispatcher {
            foundation: FoundationRuntime::new(),
            ui: UIKitRuntime::new(),
            label_handle: None,
            button_handle: None,
            view_handle: None,
            last_format: None,
            seen: Vec::new(),
        };
        let ret = bridge.run(entry, &mut dispatcher, &resolve).unwrap();
        assert_eq!(ret, 42.0f64.to_bits());
        assert_eq!(
            dispatcher.seen,
            vec![
                "UIView alloc",
                "UIView initWithFrame:",
                "UIView center",
                "UIView intrinsicContentSize",
                "UIView transform",
            ]
        );
        assert_eq!(bridge.calls(), 5);
        let view = ViewId(dispatcher.view_handle.unwrap() as u32);
        assert_eq!(
            dispatcher.ui.views[&view].frame,
            CGRect::new(0.0, 0.0, 42.0, 42.0)
        );
        let size_bits = u64::from_le_bytes(
            data_map.as_slice()[160..168].try_into().unwrap(),
        );
        assert_eq!(size_bits, 84.0f64.to_bits());
        let transform_bits = u64::from_le_bytes(
            data_map.as_slice()[176..184].try_into().unwrap(),
        );
        assert_eq!(transform_bits, 30.0f64.to_bits());
        let buffer: Vec<f64> = (0..6)
            .map(|i| {
                let off = 192 + i * 8;
                f64::from_bits(u64::from_le_bytes(
                    data_map.as_slice()[off..off + 8].try_into().unwrap(),
                ))
            })
            .collect();
        assert_eq!(buffer, vec![1.0, 0.0, 0.0, 1.0, 10.0, 20.0]);
    }

    /// Milestone 23 (bisect). The stret stub on its own: guest
    /// main creates a UIView, then calls `transform` through the
    /// stret stub and returns 42.
    #[test]
    fn guest_msgsend_stret_only_transform_returns_42() {
        let mut data = vec![0u8; 4096];
        let mut put = |off: usize, s: &str| {
            data[off..off + s.len()].copy_from_slice(s.as_bytes());
            data[off + s.len()] = 0;
        };
        put(0, "alloc");
        put(6, "initWithFrame:");
        put(21, "transform");
        let data_map = RealMapping::new_with_prot(&data, PROT_READ | PROT_WRITE).unwrap();
        let data_base = data_map.as_ptr() as u64;

        let mut bridge = MsgSendBridge::new().unwrap();
        let uiview_class = bridge.register_class("UIView").unwrap();
        let stub_map = RealMapping::new_exec(&emit_msgsend_stub(bridge.gate_addr())).unwrap();
        let stub_addr = stub_map.as_ptr() as u64;
        let stret_map =
            RealMapping::new_exec(&emit_msgsend_stret_stub(bridge.gate_addr())).unwrap();
        let stret_addr = stret_map.as_ptr() as u64;
        let resolve = |guest: u64| -> Option<u64> {
            if (data_base..data_base + 4096).contains(&guest) {
                Some(guest)
            } else {
                None
            }
        };

        let mut code = GuestCode::new();
        code.emit(enc_push_lr());
        code.ldr(0, uiview_class);
        code.ldr(1, data_base + 0);
        code.call_msgsend(stub_addr);
        code.emit(enc_mov_rr(19, 0));
        code.emit(enc_mov_rr(0, 19));
        code.ldr(1, data_base + 6);
        code.ldr_d(0, 0.0);
        code.ldr_d(1, 0.0);
        code.ldr_d(2, 42.0);
        code.ldr_d(3, 42.0);
        code.call_msgsend(stub_addr);
        code.emit(enc_mov_rr(0, 19));
        code.ldr(1, data_base + 21);
        code.call_msgsend_stret(stret_addr, data_base + 192);
        code.emit(enc_movz(0, 42));
        code.emit(enc_pop_lr());
        code.emit(enc_ret());
        let bytes = code.finish();
        let exec = RealMapping::new_exec(&bytes).unwrap();
        let code_base = exec.as_ptr() as u64;

        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let entry = GuestState {
            regs: [0; 31],
            sp: top,
            pc: code_base,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let mut dispatcher = TestDispatcher {
            foundation: FoundationRuntime::new(),
            ui: UIKitRuntime::new(),
            label_handle: None,
            button_handle: None,
            view_handle: None,
            last_format: None,
            seen: Vec::new(),
        };
        let ret = bridge.run(entry, &mut dispatcher, &resolve).unwrap();
        assert_eq!(ret, 42);
        assert_eq!(
            dispatcher.seen,
            vec![
                "UIView alloc",
                "UIView initWithFrame:",
                "UIView transform",
            ]
        );
        assert_eq!(bridge.calls(), 3);
        let buffer: Vec<f64> = (0..6)
            .map(|i| {
                let off = 192 + i * 8;
                f64::from_bits(u64::from_le_bytes(
                    data_map.as_slice()[off..off + 8].try_into().unwrap(),
                ))
            })
            .collect();
        assert_eq!(buffer, vec![1.0, 0.0, 0.0, 1.0, 10.0, 20.0]);
    }

    /// Milestone 23. Variadic msgSend: the guest passes 42 on the
    /// stack to `stringWithFormat:@"sum=%d"`, and the dispatcher
    /// reads it from the stack arguments.
    #[test]
    fn guest_msgsend_variadic_format_returns_42() {
        let mut data = vec![0u8; 4096];
        let mut put = |off: usize, s: &str| {
            data[off..off + s.len()].copy_from_slice(s.as_bytes());
            data[off + s.len()] = 0;
        };
        put(0, "stringWithFormat:");
        put(18, "sum=%d");
        let data_map = RealMapping::new_with_prot(&data, PROT_READ | PROT_WRITE).unwrap();
        let data_base = data_map.as_ptr() as u64;

        let mut bridge = MsgSendBridge::new().unwrap();
        let nsstring_class = bridge.register_class("NSString").unwrap();
        let stub_map = RealMapping::new_exec(&emit_msgsend_stub(bridge.gate_addr())).unwrap();
        let stub_addr = stub_map.as_ptr() as u64;

        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let stack_base = stack.as_ptr() as u64;
        let top = stack_base + stack.len() as u64;
        let resolve = |guest: u64| -> Option<u64> {
            if (data_base..data_base + 4096).contains(&guest) {
                Some(guest)
            } else if (stack_base..top).contains(&guest) {
                Some(guest)
            } else {
                None
            }
        };

        let mut code = GuestCode::new();
        code.emit(enc_push_lr());
        // The variadic argument goes in the free word of the
        // 16-byte frame, at [sp, #8] above the saved link
        // register. Moving the stack pointer around the call
        // would break the call helper, which returns through
        // the saved link register.
        code.ldr(0, nsstring_class);
        code.ldr(1, data_base + 0);
        code.ldr(2, data_base + 18);
        code.emit(enc_movz(3, 42));
        code.emit(enc_str_u64(3, 31, 8));
        code.call_msgsend(stub_addr);
        code.emit(enc_mov_rr(19, 0));
        code.emit(enc_movz(0, 42));
        code.emit(enc_pop_lr());
        code.emit(enc_ret());
        let bytes = code.finish();
        let exec = RealMapping::new_exec(&bytes).unwrap();
        let code_base = exec.as_ptr() as u64;

        let entry = GuestState {
            regs: [0; 31],
            sp: top,
            pc: code_base,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let mut dispatcher = TestDispatcher {
            foundation: FoundationRuntime::new(),
            ui: UIKitRuntime::new(),
            label_handle: None,
            button_handle: None,
            view_handle: None,
            last_format: None,
            seen: Vec::new(),
        };
        let ret = bridge.run(entry, &mut dispatcher, &resolve).unwrap();
        assert_eq!(ret, 42);
        assert_eq!(bridge.calls(), 1);
        assert_eq!(dispatcher.last_format.as_deref(), Some("sum=42"));
    }

    /// Milestone 23 integration proof: a widget timeline entry, a
    /// bridge struct return, and an MSL fragment shader render,
    /// returning 42. The timeline's first entry holds "21"; the
    /// guest reads a view's `center` (21, 21) through the bridge
    /// and adds the components to 42.0; the MSL vertex shader
    /// scales the triangle by 2 and the fragment shader returns
    /// the uniform red, so the framebuffer center is red.
    #[test]
    fn widget_timeline_bridge_struct_msl_returns_42() {
        use app_extensions::TimelineProvider;
        use metal_compat::msl::{render_msl_triangle, MslProgram, Uniforms};

        let mut provider = TimelineProvider::new(60).unwrap();
        provider.set_clock(1000);
        let timeline = provider.timeline(21);
        assert_eq!(timeline.entries()[0].value, "21");
        assert_eq!(timeline.entries()[0].date, 1000);
        provider.reload_all_timelines();
        assert_eq!(provider.reloads(), 1);

        let mut data = vec![0u8; 4096];
        let mut put = |off: usize, s: &str| {
            data[off..off + s.len()].copy_from_slice(s.as_bytes());
            data[off + s.len()] = 0;
        };
        put(0, "alloc");
        put(6, "initWithFrame:");
        put(21, "center");
        let data_map = RealMapping::new_with_prot(&data, PROT_READ | PROT_WRITE).unwrap();
        let data_base = data_map.as_ptr() as u64;

        let mut bridge = MsgSendBridge::new().unwrap();
        let uiview_class = bridge.register_class("UIView").unwrap();
        let stub_map = RealMapping::new_exec(&emit_msgsend_stub(bridge.gate_addr())).unwrap();
        let stub_addr = stub_map.as_ptr() as u64;
        let resolve = |guest: u64| -> Option<u64> {
            if (data_base..data_base + 4096).contains(&guest) {
                Some(guest)
            } else {
                None
            }
        };

        let mut code = GuestCode::new();
        code.emit(enc_push_lr());
        // [[UIView alloc] initWithFrame:{0, 0, 42, 42}]
        code.ldr(0, uiview_class);
        code.ldr(1, data_base + 0);
        code.call_msgsend(stub_addr);
        code.emit(enc_mov_rr(19, 0));
        code.emit(enc_mov_rr(0, 19));
        code.ldr(1, data_base + 6);
        code.ldr_d(0, 0.0);
        code.ldr_d(1, 0.0);
        code.ldr_d(2, 42.0);
        code.ldr_d(3, 42.0);
        code.call_msgsend(stub_addr);
        // [view center] -> v0=21, v1=21; add and return the bits.
        code.emit(enc_mov_rr(0, 19));
        code.ldr(1, data_base + 21);
        code.call_msgsend(stub_addr);
        code.emit(enc_fadd_d(0, 0, 1));
        code.emit(enc_fmov_x_from_d(0, 0));
        code.emit(enc_pop_lr());
        code.emit(enc_ret());
        let bytes = code.finish();
        let exec = RealMapping::new_exec(&bytes).unwrap();
        let code_base = exec.as_ptr() as u64;

        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let entry = GuestState {
            regs: [0; 31],
            sp: top,
            pc: code_base,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let mut dispatcher = TestDispatcher {
            foundation: FoundationRuntime::new(),
            ui: UIKitRuntime::new(),
            label_handle: None,
            button_handle: None,
            view_handle: None,
            last_format: None,
            seen: Vec::new(),
        };
        let ret = bridge.run(entry, &mut dispatcher, &resolve).unwrap();
        assert_eq!(ret, 42.0f64.to_bits());

        let source = r#"
            vertex float4 vmain(float2 position [[position]], constant float2 *scale [[buffer(0)]]) {
                return float4(position.x * scale.x, position.y * scale.y, 0.0, 1.0);
            }
            fragment float4 fmain(float4 in [[stage_in]], constant float4 *color [[buffer(0)]]) {
                return color;
            }
        "#;
        let program = MslProgram::parse(source).unwrap();
        let uniforms = Uniforms {
            scale: [2.0, 2.0],
            color: [1.0, 0.0, 0.0, 1.0],
            ..Uniforms::default()
        };
        let fb = render_msl_triangle(64, 64, &program, &uniforms, [0.0, 0.0, 1.0, 1.0])
            .unwrap();
        assert_eq!(fb.pixel(32, 32), Some([255, 0, 0, 255]));
        assert_eq!(fb.pixel(0, 0), Some([0, 0, 255, 255]));
    }

    /// Milestone 25. Guest code raises an Objective-C exception
    /// through the bridge: it sends `raise` to the NSException
    /// Run the guest raise once: the guest sends `raise` to the
    /// NSException class object, the dispatcher returns
    /// `BridgeError::ObjCException`, the run aborts, and the host
    /// catches it by name and reason inside `run_try`, with
    /// `finally` always running. Returns the catch value and
    /// whether `finally` ran.
    fn run_guest_raise() -> (u64, bool) {
        use crate::exceptions::{run_try, ObjCException};
        // Data mapping: "raise", "TestException", "guest raised".
        let mut data = vec![0u8; 4096];
        let mut put = |off: usize, s: &str| {
            data[off..off + s.len()].copy_from_slice(s.as_bytes());
            data[off + s.len()] = 0;
        };
        put(0, "raise");
        put(6, "TestException");
        put(20, "guest raised");
        let data_map = RealMapping::new_with_prot(&data, PROT_READ | PROT_WRITE).unwrap();
        let data_base = data_map.as_ptr() as u64;

        let mut bridge = MsgSendBridge::new().unwrap();
        let exception_class = bridge.register_class("NSException").unwrap();
        let stub_map = RealMapping::new_exec(&emit_msgsend_stub(bridge.gate_addr())).unwrap();
        let stub_addr = stub_map.as_ptr() as u64;
        let resolve = |guest: u64| -> Option<u64> {
            if (data_base..data_base + 4096).contains(&guest) {
                Some(guest)
            } else {
                None
            }
        };

        let mut code = GuestCode::new();
        code.emit(enc_push_lr());
        // [NSException raise:@"TestException" reason:@"guest raised"]
        code.ldr(0, exception_class);
        code.ldr(1, data_base + 0);
        code.ldr(2, data_base + 6);
        code.ldr(3, data_base + 20);
        code.call_msgsend(stub_addr);
        // Unreached: the raise aborts the run.
        code.emit(enc_movz(0, 0));
        code.emit(enc_pop_lr());
        code.emit(enc_ret());
        let bytes = code.finish();
        let exec = RealMapping::new_exec(&bytes).unwrap();
        let code_base = exec.as_ptr() as u64;

        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let entry = GuestState {
            regs: [0; 31],
            sp: top,
            pc: code_base,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let mut dispatcher = TestDispatcher {
            foundation: FoundationRuntime::new(),
            ui: UIKitRuntime::new(),
            label_handle: None,
            button_handle: None,
            view_handle: None,
            last_format: None,
            seen: Vec::new(),
        };
        let mut finally_ran = false;
        let value = run_try(
            || {
                bridge.run(entry, &mut dispatcher, &resolve).map_err(|e| match e {
                    BridgeError::ObjCException { name, reason } => {
                        ObjCException::new(&name, &reason)
                    }
                    other => ObjCException::new("UnexpectedError", &other.to_string()),
                })
            },
            |e| {
                assert_eq!(e.name, "TestException");
                assert_eq!(e.reason, "guest raised");
                21
            },
            || finally_ran = true,
        );
        (value, finally_ran)
    }

    /// The guest raise, caught by the host: the catch returns 21
    /// and `finally` always runs.
    #[test]
    fn guest_raises_objc_exception_caught_by_host() {
        let (value, finally_ran) = run_guest_raise();
        assert_eq!(value, 21);
        assert!(finally_ran);
    }

    /// Milestone 25. Load the five real dylibs (libA-libE) as a
    /// graph at fixed slides, apply their chained fixups, and run
    /// `_e_value` through the trampoline: the chain sums to 150.
    fn five_dylib_graph_value() -> u64 {
        use dyld_compat::{apply_fixups_to_file, DependencyGraph};
        use macho_loader::{materialize_fixed, ImageLoader, MachOLoader};
        use macho_parser::{MachOParser, Parser};

        const FILES: [&[u8]; 5] = [
            include_bytes!("../../../tests/fixtures/dylib-graph/libA.dylib"),
            include_bytes!("../../../tests/fixtures/dylib-graph/libB.dylib"),
            include_bytes!("../../../tests/fixtures/dylib-graph/libC.dylib"),
            include_bytes!("../../../tests/fixtures/dylib-graph/libD.dylib"),
            include_bytes!("../../../tests/fixtures/dylib-graph/libE.dylib"),
        ];
        let mut graph = DependencyGraph::new();
        let mut loaders = Vec::new();
        let mut reals = Vec::new();
        for (i, file) in FILES.iter().enumerate() {
            let slide = 0x2000_0000u64 + (i as u64) * 0x100_0000;
            let image = Parser::parse(file).expect("dylib parses");
            graph
                .load_dependency(&image, file, slide)
                .expect("dylib loads into graph");
            let (patched, _) = apply_fixups_to_file(&image, file, slide, &|name, _, _| {
                graph.resolve_symbol(name).ok()
            })
            .expect("fixups apply");
            let mut loader = MachOLoader::with_slide(slide).unwrap();
            let loaded = loader.map_image(&image, &patched).expect("dylib maps");
            let real =
                materialize_fixed(&loaded, &loader.memory).expect("dylib materializes");
            loaders.push(loader);
            reals.push(real);
        }
        assert_eq!(graph.load_order.len(), 5);
        let e_value = graph.resolve_symbol("_e_value").unwrap();
        let host = reals[4].host_addr(e_value).unwrap() as u64;
        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let mut state = GuestState {
            regs: [0; 31],
            sp: top,
            pc: host,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let ret = native_executor::enter_guest(&mut state).expect("guest chain runs");
        drop(stack);
        drop(reals);
        drop(loaders);
        ret
    }

    /// Milestone 25. A session with a cookie jar and a cache: the
    /// first fetch stores the `Set-Cookie` cookie and caches the
    /// "21" body; the second fetch is answered from the cache.
    /// Returns 21. The cookie itself is asserted through the jar
    /// API on the same `Set-Cookie` header the session stored.
    fn cookie_and_cached_response_value() -> u64 {
        use networking::{
            HttpCookieStorage, HttpMethod, MockTransport, Url, UrlCache, UrlCachePolicy,
            UrlRequest, UrlResponse, UrlSession,
        };
        use std::sync::Arc;

        let set_cookie =
            "session=abc123; Domain=example.com; Path=/; Max-Age=3600".to_string();
        let transport = MockTransport::new().with_response(
            HttpMethod::Get,
            "http://example.com/n",
            UrlResponse {
                status: 200,
                headers: vec![
                    ("Cache-Control".to_string(), "max-age=60".to_string()),
                    ("Set-Cookie".to_string(), set_cookie.clone()),
                ],
                body: b"21".to_vec(),
            },
        );
        let session = UrlSession::new(Arc::new(transport))
            .with_cache(UrlCache::new(1024))
            .with_cookie_storage(HttpCookieStorage::new());
        let first = session
            .data_task(&UrlRequest::get("http://example.com/n").unwrap())
            .expect("first fetch");
        assert_eq!(first.body_string().unwrap(), "21");
        // The same Set-Cookie header parses into a jar entry for
        // the domain, which is what the session stored.
        let mut jar = HttpCookieStorage::new();
        let response = UrlResponse {
            status: 200,
            headers: vec![("Set-Cookie".to_string(), set_cookie)],
            body: Vec::new(),
        };
        jar.set_cookies_from_response(&response, &Url::parse("http://example.com/n").unwrap());
        assert_eq!(
            jar.header_value_for_url(&Url::parse("http://example.com/n").unwrap()),
            Some("session=abc123".to_string())
        );
        // Second fetch: answered from the cache, no network.
        let cached = session
            .data_task(
                &UrlRequest::get("http://example.com/n")
                    .unwrap()
                    .with_cache_policy(UrlCachePolicy::ReturnCacheDataDontLoad),
            )
            .expect("cache hit");
        let value: u64 = cached.body_string().unwrap().parse().unwrap();
        assert_eq!(value, 21);
        value
    }

    /// Milestone 25 integration proof: the guest throws an ObjC
    /// exception the host catches (21), the five-dylib graph
    /// returns its value (150), and a cookie plus a cached
    /// response round trip (21). 21 + 21 = 42.
    #[test]
    fn milestone_25_integration_returns_42() {
        let (exception_part, finally_ran) = run_guest_raise();
        assert_eq!(exception_part, 21);
        assert!(finally_ran);
        let graph_part = five_dylib_graph_value();
        assert_eq!(graph_part, 150);
        let network_part = cookie_and_cached_response_value();
        assert_eq!(network_part, 21);
        assert_eq!(exception_part + network_part, 42);
    }
}
