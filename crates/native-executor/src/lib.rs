//! Native ARM64 guest execution state and ABI bridge.
//!
//! Milestone 3: the native trampoline is real. On AArch64,
//! `guest_trampoline` (in `global_asm` below) loads the guest
//! registers, stack pointer, and program counter from `GuestState`,
//! branches to the guest entry with `blr`, and returns the guest x0
//! on the guest `ret`. On any other host `enter` returns
//! `UnsupportedHost` and never jumps to guest code. The trampoline is
//! single-threaded: entries are serialized with a lock, and the host
//! stack pointer and guest return value cross the boundary through
//! globals, because no guest register survives the jump to hold them.
//! x18 is used as the branch register; Darwin reserves x18 as the
//! platform register, so compliant guest code does not rely on its
//! entry value. The trampoline does not set `tpidrro_el0` (EL0 cannot
//! write it); TLS setup is later work.

pub mod context;
pub mod counter_emulation;
pub mod exceptions;
pub mod round2;
pub mod setjmp;
pub mod signals;
pub mod symbols;
pub mod tls;

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutorState {
    Idle,
    Running,
    Exited(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExceptionKind {
    IllegalInstruction,
    SegmentationFault,
    BusError,
    Trap,
    Abort,
    FloatingPoint,
    Unknown,
}

impl fmt::Display for ExceptionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::IllegalInstruction => "illegal instruction",
            Self::SegmentationFault => "segmentation fault",
            Self::BusError => "bus error",
            Self::Trap => "trap",
            Self::Abort => "abort",
            Self::FloatingPoint => "floating point exception",
            Self::Unknown => "unknown exception",
        };
        write!(f, "{s}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestException {
    pub kind: ExceptionKind,
    pub pc: u64,
    pub fault_addr: Option<u64>,
    pub signal: i32,
    pub message: String,
}

impl GuestException {
    pub fn new(kind: ExceptionKind, pc: u64, signal: i32, message: impl Into<String>) -> Self {
        Self {
            kind,
            pc,
            fault_addr: None,
            signal,
            message: message.into(),
        }
    }
}

#[derive(Debug)]
pub enum ExecutorError {
    NotImplemented(&'static str),
    GuestException(GuestException),
    UnsupportedHost { host_arch: &'static str },
    InvalidState(String),
    StackError(String),
    InvalidStackAlignment(u64),
}

impl fmt::Display for ExecutorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotImplemented(m) => write!(f, "not implemented: {m}"),
            Self::GuestException(e) => {
                write!(f, "guest exception at 0x{:x}: {} ({})", e.pc, e.kind, e.message)
            }
            Self::UnsupportedHost { host_arch } => write!(
                f,
                "native guest entry is not available on host architecture {host_arch}; needs an ARM64 host"
            ),
            Self::InvalidState(m) => write!(f, "invalid guest state: {m}"),
            Self::StackError(m) => write!(f, "guest stack error: {m}"),
            Self::InvalidStackAlignment(sp) => {
                write!(f, "guest stack pointer 0x{sp:x} is not 16-byte aligned")
            }
        }
    }
}

impl std::error::Error for ExecutorError {}

/// One guest ABI value. AAPCS64 passes the first eight integer/pointer
/// arguments in x0-x7 and floating point arguments in v0-v7.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AbiValue {
    U64(u64),
    I64(i64),
    Ptr(u64),
    F64(f64),
}

impl AbiValue {
    pub fn as_u64(&self) -> u64 {
        match self {
            Self::U64(v) | Self::Ptr(v) => *v,
            Self::I64(v) => *v as u64,
            Self::F64(v) => v.to_bits(),
        }
    }
}

/// Guest register state at entry. General-purpose registers x0-x30,
/// stack pointer, program counter, the TLS register, and the
/// floating-point registers v0-v7 (128-bit each). x29 is the frame
/// pointer, x30 is the link register. `#[repr(C)]` fixes the layout
/// the trampoline relies on: `regs` at 0, `sp` at 248, `pc` at 256,
/// `tpidrro_el0` at 264, `vregs` at 272. The v-registers carry
/// AAPCS64 floating-point arguments and HFA returns (a double in
/// v0, a CGRect in v0-v3); without them a guest call could not pass
/// a float or receive a double back. The trampoline loads v0-v7 on
/// entry and stores v0-v3 back into the state on return.
#[derive(Debug, Clone, Default)]
#[repr(C)]
pub struct GuestState {
    pub regs: [u64; 31],
    pub sp: u64,
    pub pc: u64,
    pub tpidrro_el0: u64,
    pub vregs: [u128; 8],
}

impl GuestState {
    pub fn x(&self, n: usize) -> u64 {
        self.regs[n]
    }

    pub fn set_x(&mut self, n: usize, value: u64) {
        self.regs[n] = value;
    }

    /// Raw 128-bit value of floating-point register v`n`.
    pub fn v(&self, n: usize) -> u128 {
        self.vregs[n]
    }

    pub fn set_v(&mut self, n: usize, value: u128) {
        self.vregs[n] = value;
    }

    /// Double in the low 64 bits of v`n`.
    pub fn f64(&self, n: usize) -> f64 {
        f64::from_bits(self.vregs[n] as u64)
    }

    pub fn set_f64(&mut self, n: usize, value: f64) {
        self.vregs[n] = value.to_bits() as u128;
    }

    /// Float in the low 32 bits of v`n`.
    pub fn f32(&self, n: usize) -> f32 {
        f32::from_bits(self.vregs[n] as u32)
    }

    pub fn set_f32(&mut self, n: usize, value: f32) {
        self.vregs[n] = value.to_bits() as u128;
    }

    pub fn frame_pointer(&self) -> u64 {
        self.regs[29]
    }

    pub fn link_register(&self) -> u64 {
        self.regs[30]
    }

    /// Validate entry invariants: 16-byte aligned SP, non-zero
    /// PC, and a canonical PC. A pc carrying PAC bits is a
    /// boundary bug: the trampoline branches to it raw, and
    /// a PAC signed under a different key context faults.
    /// Callers handing over guest pointers strip them first
    /// (`enter_guest` does); validation catches the sites
    /// that forget.
    pub fn validate_entry(&self) -> Result<(), ExecutorError> {
        if self.sp % 16 != 0 {
            return Err(ExecutorError::InvalidStackAlignment(self.sp));
        }
        if self.pc == 0 {
            return Err(ExecutorError::InvalidState(
                "guest program counter is 0".to_string(),
            ));
        }
        if !guest_memory::pac::is_canonical(self.pc) {
            return Err(ExecutorError::InvalidState(format!(
                "guest program counter 0x{:x} carries PAC bits; strip it at the boundary",
                self.pc
            )));
        }
        Ok(())
    }
}

/// TLS block descriptor. `tpidrro_el0` holds its address at entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TlsBlock {
    pub addr: u64,
    pub size: u64,
}

impl TlsBlock {
    pub fn new(addr: u64, size: u64) -> Result<Self, ExecutorError> {
        if size == 0 {
            return Err(ExecutorError::InvalidState(
                "TLS block size is 0".to_string(),
            ));
        }
        Ok(Self { addr, size })
    }
}

/// Guest thread-local storage: a slot table living in the TLS
/// block `tpidrro_el0` points at. Slot 0 is the pthread self
/// pointer on Darwin; the rest are pthread keys. This is a
/// host-side model: slots are plain u64s in the order the guest
/// laid them out, there is no real `__thread` relocation and no
/// `tcb` lookup. The block address is the value a guest state
/// carries in `tpidrro_el0`.
#[derive(Debug, Clone)]
pub struct GuestTls {
    base: u64,
    slots: Vec<u64>,
}

impl GuestTls {
    pub fn new(base: u64, slot_count: usize) -> Result<Self, ExecutorError> {
        if slot_count == 0 {
            return Err(ExecutorError::InvalidState(
                "TLS needs at least one slot".to_string(),
            ));
        }
        Ok(Self {
            base,
            slots: vec![0; slot_count],
        })
    }

    /// Build the slot table over an existing `TlsBlock`.
    pub fn from_block(block: TlsBlock, slot_count: usize) -> Result<Self, ExecutorError> {
        Self::new(block.addr, slot_count)
    }

    /// Guest address of the TLS block.
    pub fn base(&self) -> u64 {
        self.base
    }

    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Guest address of one slot: base + slot * 8.
    pub fn slot_addr(&self, slot: usize) -> Result<u64, ExecutorError> {
        if slot >= self.slots.len() {
            return Err(ExecutorError::InvalidState(format!(
                "TLS slot {slot} is out of range ({} slots)",
                self.slots.len()
            )));
        }
        Ok(self.base + (slot as u64) * 8)
    }

    pub fn set(&mut self, slot: usize, value: u64) -> Result<(), ExecutorError> {
        if slot >= self.slots.len() {
            return Err(ExecutorError::InvalidState(format!(
                "TLS slot {slot} is out of range ({} slots)",
                self.slots.len()
            )));
        }
        self.slots[slot] = value;
        Ok(())
    }

    pub fn get(&self, slot: usize) -> Result<u64, ExecutorError> {
        self.slots.get(slot).copied().ok_or_else(|| {
            ExecutorError::InvalidState(format!(
                "TLS slot {slot} is out of range ({} slots)",
                self.slots.len()
            ))
        })
    }
}

/// Point a guest state at a TLS block: `tpidrro_el0` holds the
/// block address at entry.
pub fn attach_tls(state: &mut GuestState, tls: &GuestTls) {
    state.tpidrro_el0 = tls.base();
}

/// The TLS address a guest state carries, 0 when none.
pub fn tls_base(state: &GuestState) -> u64 {
    state.tpidrro_el0
}

/// One unwound frame: the return address and the frame pointer
/// it was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnwindFrame {
    pub pc: u64,
    pub fp: u64,
}

/// Walk the AAPCS64 frame chain starting at the state's frame
/// pointer. Each frame holds `[saved fp, saved lr]` at `fp`;
/// the walk follows saved frame pointers and collects the
/// saved link registers. The first frame is the current one:
/// its return address is the state's link register.
/// `read_word` reads one guest word, or None when the address
/// is not readable. The walk stops at a null frame pointer, a
/// frame pointer that does not advance toward the caller, an
/// unreadable word, or `max_frames` frames.
pub fn unwind(
    state: &GuestState,
    read_word: &dyn Fn(u64) -> Option<u64>,
    max_frames: usize,
) -> Vec<UnwindFrame> {
    let mut frames = Vec::new();
    if max_frames == 0 {
        return frames;
    }
    let mut fp = state.frame_pointer();
    frames.push(UnwindFrame {
        pc: state.link_register(),
        fp,
    });
    while fp != 0 && frames.len() < max_frames {
        let next_fp = match read_word(fp) {
            Some(v) => v,
            None => break,
        };
        let lr = match read_word(fp + 8) {
            Some(v) => v,
            None => break,
        };
        frames.push(UnwindFrame { pc: lr, fp });
        if next_fp == 0 || next_fp <= fp {
            break;
        }
        fp = next_fp;
    }
    frames
}

/// Just the return addresses from `unwind`.
pub fn unwind_pcs(
    state: &GuestState,
    read_word: &dyn Fn(u64) -> Option<u64>,
    max_frames: usize,
) -> Vec<u64> {
    unwind(state, read_word, max_frames)
        .iter()
        .map(|f| f.pc)
        .collect()
}

/// Build a Darwin initial stack in memory.
///
/// Layout, ascending from `sp`: argc, argv pointers, NULL, envp pointers,
/// NULL, apple pointers (empty, so just NULL), then the argument and
/// environment strings at the top of the stack. `sp` is 16-byte aligned.
/// Returns `(sp, bytes)` where `bytes` covers `[sp, top)`.
pub fn build_initial_stack(
    top: u64,
    argv: &[String],
    envp: &[String],
) -> Result<(u64, Vec<u8>), ExecutorError> {
    if top == 0 {
        return Err(ExecutorError::StackError("stack top is 0".to_string()));
    }
    let mut string_bytes: Vec<u8> = Vec::new();
    let mut argv_offsets: Vec<u64> = Vec::with_capacity(argv.len());
    let mut envp_offsets: Vec<u64> = Vec::with_capacity(envp.len());
    for arg in argv.iter().chain(envp.iter()) {
        let off = string_bytes.len() as u64;
        if arg.len() > (u32::MAX as usize) {
            return Err(ExecutorError::StackError(
                "argument is too long".to_string(),
            ));
        }
        if argv_offsets.len() < argv.len() {
            argv_offsets.push(off);
        } else {
            envp_offsets.push(off);
        }
        string_bytes.extend_from_slice(arg.as_bytes());
        string_bytes.push(0);
    }
    // Slots: argc + argv + NULL + envp + NULL + apple NULL.
    let slots = 1 + argv.len() + 1 + envp.len() + 1 + 1;
    let ptr_area = (slots * 8) as u64;
    let total = string_bytes.len() as u64 + ptr_area;
    let total_aligned = total.div_ceil(16) * 16;
    let sp = top.checked_sub(total_aligned).ok_or(ExecutorError::StackError(
        "stack does not fit below the stack top".to_string(),
    ))?;
    if sp % 16 != 0 {
        return Err(ExecutorError::InvalidStackAlignment(sp));
    }
    let string_start = top
        .checked_sub(string_bytes.len() as u64)
        .ok_or(ExecutorError::StackError("string area overflow".to_string()))?;
    let mut bytes = vec![0u8; total_aligned as usize];
    let write_u64 = |bytes: &mut [u8], off: usize, v: u64| {
        bytes[off..off + 8].copy_from_slice(&v.to_le_bytes());
    };
    let mut off = 0usize;
    write_u64(&mut bytes, off, argv.len() as u64);
    off += 8;
    for o in &argv_offsets {
        write_u64(&mut bytes, off, string_start + o);
        off += 8;
    }
    off += 8; // argv NULL
    for o in &envp_offsets {
        write_u64(&mut bytes, off, string_start + o);
        off += 8;
    }
    off += 8; // envp NULL
    off += 8; // apple NULL
    debug_assert_eq!(off as u64, ptr_area);
    let string_off = (string_start - sp) as usize;
    bytes[string_off..string_off + string_bytes.len()].copy_from_slice(&string_bytes);
    Ok((sp, bytes))
}

/// Build the full entry state for a guest image.
///
/// x0 = argc, x1 = argv, x2 = envp, x3 = apple (pointer to the apple
/// vector, which follows envp), x29 = 0, x30 = 0, pc = entry, sp from
/// the built stack, tpidrro_el0 = TLS address (0 if none).
pub fn build_entry_state(
    entry_pc: u64,
    stack_top: u64,
    argv: &[String],
    envp: &[String],
    tls_addr: u64,
) -> Result<(GuestState, Vec<u8>), ExecutorError> {
    if entry_pc == 0 {
        return Err(ExecutorError::InvalidState(
            "guest entry address is 0".to_string(),
        ));
    }
    let (sp, stack_bytes) = build_initial_stack(stack_top, argv, envp)?;
    let mut state = GuestState {
        regs: [0; 31],
        sp,
        pc: entry_pc,
        tpidrro_el0: tls_addr,
        vregs: [0; 8],
    };
    let argv_ptr = sp + 8;
    let envp_ptr = argv_ptr + 8 * (argv.len() as u64 + 1);
    let apple_ptr = envp_ptr + 8 * (envp.len() as u64 + 1);
    state.set_x(0, argv.len() as u64);
    state.set_x(1, argv_ptr);
    state.set_x(2, envp_ptr);
    state.set_x(3, apple_ptr);
    state.validate_entry()?;
    Ok((state, stack_bytes))
}

/// Marshal call arguments under AAPCS64. The first eight go in x0-x7;
/// the rest are returned as stack arguments for the caller to place
/// at the guest SP.
pub fn marshal_call(state: &mut GuestState, args: &[AbiValue]) -> Vec<AbiValue> {
    let mut stack_args = Vec::new();
    for (i, arg) in args.iter().enumerate() {
        if i < 8 {
            state.set_x(i, arg.as_u64());
        } else {
            stack_args.push(*arg);
        }
    }
    stack_args
}

/// Read the guest return value: integer/pointer results come back in x0.
pub fn unmarshal_return(state: &GuestState) -> AbiValue {
    AbiValue::U64(state.x(0))
}

/// Guest exit record captured at the host/guest boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuestExit {
    pub code: i32,
    pub signaled: bool,
    pub signal: Option<i32>,
}

impl GuestExit {
    pub fn exited(code: i32) -> Self {
        Self {
            code,
            signaled: false,
            signal: None,
        }
    }

    pub fn signaled(signal: i32) -> Self {
        Self {
            code: -1,
            signaled: true,
            signal: Some(signal),
        }
    }
}

// The native ARM64 trampoline. AArch64 only. `state` points at a
// `GuestState` (34 u64s: regs[31], sp, pc, tpidrro_el0). Returns the
// guest x0. SP cannot be a load/store transfer register on AArch64,
// so the stack switch goes through `mov sp, reg`, and the two guest
// registers that switch clobbers (x19, x20) are parked in the 32
// bytes below the guest SP and restored before the branch, so the
// guest entry SP is exact.
#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    r#"
    .text
    .p2align 2
    .global guest_trampoline
    .type guest_trampoline, %function
guest_trampoline:
    // x0 = *mut GuestState. Save the host callee-saved registers.
    // Frame is 128 bytes: x19-x30 at 0..95, host x18 at 96,
    // guest SP at 104, state pointer at 112, scratch at 120.
    stp x19, x20, [sp, #-128]!
    stp x21, x22, [sp, #16]
    stp x23, x24, [sp, #32]
    stp x25, x26, [sp, #48]
    stp x27, x28, [sp, #64]
    stp x29, x30, [sp, #80]
    str x18, [sp, #96]
    // Save the host SP in a global: after the guest SP replaces it,
    // the return path needs it back and no guest register holds it.
    // adrp+add, not adr: the globals sit in .bss, which the linker
    // can place more than 1 MB from .text in a large static binary.
    adrp x19, __ios_runtime_host_sp
    add x19, x19, #:lo12:__ios_runtime_host_sp
    mov x20, sp
    str x20, [x19]
    // x18 = state pointer.
    mov x18, x0
    // Guest SP to the host stack slot at frame offset 104.
    ldr x19, [x18, #248]
    str x19, [sp, #104]
    // State pointer to the host stack slot at frame offset 112.
    str x18, [sp, #112]
    // Guest x0-x17.
    ldp x0, x1, [x18, #0]
    ldp x2, x3, [x18, #16]
    ldp x4, x5, [x18, #32]
    ldp x6, x7, [x18, #48]
    ldp x8, x9, [x18, #64]
    ldp x10, x11, [x18, #80]
    ldp x12, x13, [x18, #96]
    ldp x14, x15, [x18, #112]
    ldp x16, x17, [x18, #128]
    // Guest x18. Darwin reserves x18, so its entry value is not
    // carried; x18 is reused below for the guest PC.
    ldr x18, [x18, #144]
    // Reload the state pointer into x29, which has not been loaded yet.
    ldr x29, [sp, #112]
    ldp x19, x20, [x29, #152]
    ldp x21, x22, [x29, #168]
    ldp x23, x24, [x29, #184]
    ldp x25, x26, [x29, #200]
    ldp x27, x28, [x29, #216]
    // Guest v0-v7. x29 still holds the state pointer here; the
    // v-registers sit after tpidrro_el0 at offset 272.
    ldp q0, q1, [x29, #272]
    ldp q2, q3, [x29, #304]
    ldp q4, q5, [x29, #336]
    ldp q6, q7, [x29, #368]
    // Guest PC into x18, using x29 as the state pointer.
    ldr x18, [x29, #256]
    // Guest frame pointer.
    ldr x29, [x29, #232]
    // Switch to the guest stack. Park guest x19 and x20 in the 32
    // bytes below the guest SP, switch SP, restore them, then the
    // entry SP is exact.
    str x20, [sp, #120]
    ldr x20, [sp, #104]
    str x19, [x20, #-16]!
    ldr x19, [sp, #120]
    str x19, [x20, #-16]!
    mov sp, x20
    ldr x20, [sp, #0]
    ldr x19, [sp, #16]
    add sp, sp, #32
    // The guest pc in x18 is canonical: enter_guest strips
    // PAC in Rust (gated on FEAT_PAuth; xpaci is
    // UNALLOCATED and SIGILLs on CPUs without it, so the
    // trampoline must not carry one) and validate_entry
    // rejects a non-canonical pc before this runs.
    // Enter the guest. blr sets x30 to the return label, which is
    // what the guest `ret` jumps back to.
    blr x18
1:
    // Guest returned. x0 holds the guest return value, SP is the
    // guest SP. Save x0 to a global before touching anything else.
    adrp x19, __ios_runtime_guest_ret
    add x19, x19, #:lo12:__ios_runtime_guest_ret
    str x0, [x19]
    // Restore the host SP from the global.
    adrp x19, __ios_runtime_host_sp
    add x19, x19, #:lo12:__ios_runtime_host_sp
    ldr x19, [x19]
    mov sp, x19
    // Save the guest x1 (pair return) and v0-v7 (double and HFA
    // returns) into GuestState. The state pointer is in the frame
    // at offset 112; x9 is caller-saved. x1 and the v registers
    // are untouched since the guest returned.
    ldr x9, [sp, #112]
    str x1, [x9, #8]
    stp q0, q1, [x9, #272]
    stp q2, q3, [x9, #304]
    stp q4, q5, [x9, #336]
    stp q6, q7, [x9, #368]
    // Restore the host registers.
    ldr x18, [sp, #96]
    ldp x29, x30, [sp, #80]
    ldp x27, x28, [sp, #64]
    ldp x25, x26, [sp, #48]
    ldp x23, x24, [sp, #32]
    ldp x21, x22, [sp, #16]
    ldp x19, x20, [sp], #128
    // Return value into x0. x9 is caller-saved; x19 was just restored
    // and must stay intact for the caller.
    adrp x9, __ios_runtime_guest_ret
    add x9, x9, #:lo12:__ios_runtime_guest_ret
    ldr x0, [x9]
    ret
    .size guest_trampoline, .-guest_trampoline
    .bss
    .global __ios_runtime_host_sp
    .global __ios_runtime_guest_ret
    .balign 8
__ios_runtime_host_sp:
    .quad 0
__ios_runtime_guest_ret:
    .quad 0
"#
);

#[cfg(target_arch = "aarch64")]
extern "C" {
    fn guest_trampoline(state: *mut GuestState) -> u64;
}

/// Entries are serialized across threads: the trampoline crosses
/// the boundary through two globals, so two concurrent entries
/// would corrupt each other. Entry is reentrant on one thread:
/// host code called from guest code (an HLE stub) may enter the
/// guest again to run a callback. The trampoline saves the host
/// stack pointer in `__ios_runtime_host_sp` at entry and reads it
/// back on the return path, so a nested entry must restore the
/// outer entry's saved value before the outer return path runs;
/// `enter_guest` does that around the trampoline call.
#[cfg(target_arch = "aarch64")]
struct EnterLock {
    state: std::sync::Mutex<(Option<std::thread::ThreadId>, u32)>,
    freed: std::sync::Condvar,
}

#[cfg(target_arch = "aarch64")]
static ENTER_LOCK: EnterLock = EnterLock {
    state: std::sync::Mutex::new((None, 0)),
    freed: std::sync::Condvar::new(),
};

#[cfg(target_arch = "aarch64")]
struct EnterGuard;

#[cfg(target_arch = "aarch64")]
impl EnterGuard {
    fn acquire() -> Result<Self, ExecutorError> {
        let me = std::thread::current().id();
        let mut state = ENTER_LOCK.state.lock().map_err(|_| {
            ExecutorError::InvalidState("trampoline lock is poisoned".to_string())
        })?;
        loop {
            match state.0 {
                None => {
                    state.0 = Some(me);
                    state.1 = 1;
                    return Ok(Self);
                }
                Some(owner) if owner == me => {
                    state.1 += 1;
                    return Ok(Self);
                }
                Some(_) => {
                    state = ENTER_LOCK.freed.wait(state).map_err(|_| {
                        ExecutorError::InvalidState("trampoline lock is poisoned".to_string())
                    })?;
                }
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
impl Drop for EnterGuard {
    fn drop(&mut self) {
        if let Ok(mut state) = ENTER_LOCK.state.lock() {
            state.1 = state.1.saturating_sub(1);
            if state.1 == 0 {
                state.0 = None;
                ENTER_LOCK.freed.notify_all();
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
extern "C" {
    /// Host stack pointer saved by the trampoline at entry; see
    /// the trampoline comment above.
    static __ios_runtime_host_sp: u64;
}

/// Enter guest code at `state.pc` with the registers, stack pointer,
/// and entry state in `state`. Returns the guest x0 on the guest
/// `ret`, and the guest v0-v3 return values land in `state.vregs`
/// (a double return is `state.f64(0)`). AArch64 only; other hosts
/// return `UnsupportedHost`.
pub fn enter_guest(state: &mut GuestState) -> Result<u64, ExecutorError> {
    // Guest code pointers (block invokes, IMPs, handlers)
    // arrive here from guest memory and registers, where
    // arm64e code may have signed them. Strip before entry:
    // the trampoline branches to the pc raw, and a pointer
    // signed under the guest's key context is not callable
    // as a raw integer.
    state.pc = guest_memory::pac::strip_pac(state.pc);
    state.validate_entry()?;
    #[cfg(target_arch = "aarch64")]
    {
        // Guest CNTPCT_EL0 reads trap where the host kernel
        // leaves the physical counter off at EL0 (Android);
        // the SIGILL handler answers them with CNTVCT_EL0.
        // Installed once, before the first trampoline entry.
        counter_emulation::install_counter_emulation();
        let _guard = EnterGuard::acquire()?;
        // Preserve the outer entry's saved host SP across this
        // entry: the trampoline overwrites the global at entry
        // and its return path reads it back, so the outer value
        // must be in place again before the outer return path
        // runs. This entry's own return path has already read
        // its value by the time the trampoline returns here.
        let host_sp_slot = std::ptr::addr_of!(__ios_runtime_host_sp) as *mut u64;
        let outer_host_sp = unsafe { std::ptr::read_volatile(host_sp_slot) };
        let ret = unsafe { guest_trampoline(state as *mut GuestState) };
        unsafe { std::ptr::write_volatile(host_sp_slot, outer_host_sp) };
        state.set_x(0, ret);
        Ok(ret)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = state;
        Err(ExecutorError::UnsupportedHost {
            host_arch: std::env::consts::ARCH,
        })
    }
}

pub trait NativeExecutor {
    fn enter(&mut self, state: GuestState) -> Result<i32, ExecutorError>;
    fn exit(&self) -> Option<GuestExit>;
}

pub struct Executor {
    pub state: ExecutorState,
    last_exit: Option<GuestExit>,
}

impl Executor {
    pub fn new() -> Self {
        Self {
            state: ExecutorState::Idle,
            last_exit: None,
        }
    }

    /// Record a guest exit without executing anything. This is the
    /// capture path the native trampoline will feed on ARM64.
    pub fn record_exit(&mut self, exit: GuestExit) {
        self.last_exit = Some(exit);
        self.state = ExecutorState::Exited(exit.code);
    }
}

impl Default for Executor {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeExecutor for Executor {
    fn enter(&mut self, state: GuestState) -> Result<i32, ExecutorError> {
        let mut state = state;
        let ret = enter_guest(&mut state)?;
        self.state = ExecutorState::Running;
        let code = ret as i32;
        self.record_exit(GuestExit::exited(code));
        Ok(code)
    }

    fn exit(&self) -> Option<GuestExit> {
        self.last_exit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_u64(bytes: &[u8], off: usize) -> u64 {
        u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap())
    }

    fn read_cstr(bytes: &[u8], base_sp: u64, ptr: u64) -> String {
        let off = (ptr - base_sp) as usize;
        let end = bytes[off..].iter().position(|b| *b == 0).unwrap();
        String::from_utf8(bytes[off..off + end].to_vec()).unwrap()
    }

    #[test]
    fn stack_layout_round_trips_argv_and_envp() {
        let top = 0x0000_7fff_ffff_0000u64;
        let argv = vec!["prog".to_string(), "--flag".to_string()];
        let envp = vec!["HOME=/tmp".to_string(), "PATH=/bin".to_string()];
        let (sp, bytes) = build_initial_stack(top, &argv, &envp).unwrap();
        assert_eq!(sp % 16, 0);
        assert_eq!(bytes.len() as u64, top - sp);
        assert_eq!(read_u64(&bytes, 0), 2);
        // Strings total 32 bytes ("prog\0--flag\0HOME=/tmp\0PATH=/bin\0")
        // at the top of the stack, so the first argv string is at top - 32.
        let string_start = top - 32;
        assert_eq!(read_u64(&bytes, 8), string_start);
        assert_eq!(read_cstr(&bytes, sp, read_u64(&bytes, 8)), "prog");
        assert_eq!(read_cstr(&bytes, sp, read_u64(&bytes, 16)), "--flag");
        assert_eq!(read_u64(&bytes, 24), 0); // argv NULL
        let envp0_ptr = read_u64(&bytes, 32);
        assert_eq!(envp0_ptr, string_start + 12);
        assert_eq!(read_cstr(&bytes, sp, envp0_ptr), "HOME=/tmp");
        assert_eq!(read_cstr(&bytes, sp, read_u64(&bytes, 40)), "PATH=/bin");
        assert_eq!(read_u64(&bytes, 48), 0); // envp NULL
        assert_eq!(read_u64(&bytes, 56), 0); // apple NULL
    }

    #[test]
    fn entry_state_sets_darwin_registers() {
        let argv = vec!["prog".to_string()];
        let envp: Vec<String> = Vec::new();
        let (state, _bytes) =
            build_entry_state(0x1000_0208, 0x0000_7fff_ffff_0000, &argv, &envp, 0x5000)
                .unwrap();
        assert_eq!(state.pc, 0x1000_0208);
        assert_eq!(state.x(0), 1);
        assert_eq!(state.x(1), state.sp + 8);
        assert_eq!(state.x(2), state.sp + 8 + 8 * 2);
        assert_eq!(state.x(3), state.sp + 8 + 8 * 2 + 8);
        assert_eq!(state.frame_pointer(), 0);
        assert_eq!(state.link_register(), 0);
        assert_eq!(state.tpidrro_el0, 0x5000);
        assert_eq!(state.sp % 16, 0);
    }

    #[test]
    fn marshal_call_uses_registers_then_stack() {
        let mut state = GuestState::default();
        let args: Vec<AbiValue> = (0..10).map(AbiValue::U64).collect();
        let stack = marshal_call(&mut state, &args);
        for i in 0..8 {
            assert_eq!(state.x(i), i as u64);
        }
        assert_eq!(stack.len(), 2);
        assert_eq!(stack[0].as_u64(), 8);
        assert_eq!(stack[1].as_u64(), 9);
        state.set_x(0, 42);
        assert_eq!(unmarshal_return(&state), AbiValue::U64(42));
    }

    #[test]
    fn record_exit_captures_code() {
        let mut ex = Executor::new();
        ex.record_exit(GuestExit::exited(42));
        assert_eq!(ex.state, ExecutorState::Exited(42));
        assert_eq!(ex.exit(), Some(GuestExit::exited(42)));
        let mut ex2 = Executor::new();
        ex2.record_exit(GuestExit::signaled(11));
        assert!(ex2.exit().unwrap().signaled);
    }

    #[test]
    fn tls_block_rejects_zero_size() {
        assert!(TlsBlock::new(0x1000, 0).is_err());
        assert!(TlsBlock::new(0x1000, 0x100).is_ok());
    }

    #[test]
    fn guest_tls_slots_round_trip_and_attach_sets_tpidrro() {
        let block = TlsBlock::new(0x5000, 0x100).unwrap();
        let mut tls = GuestTls::from_block(block, 4).unwrap();
        assert_eq!(tls.base(), 0x5000);
        assert_eq!(tls.slot_count(), 4);
        assert_eq!(tls.slot_addr(0).unwrap(), 0x5000);
        assert_eq!(tls.slot_addr(3).unwrap(), 0x5018);
        assert!(tls.slot_addr(4).is_err());
        // Slot 0 is the pthread self pointer; slot 1 a key.
        tls.set(0, 0x6000).unwrap();
        tls.set(1, 42).unwrap();
        assert_eq!(tls.get(0).unwrap(), 0x6000);
        assert_eq!(tls.get(1).unwrap(), 42);
        assert_eq!(tls.get(2).unwrap(), 0);
        assert!(tls.set(4, 1).is_err());
        assert!(tls.get(4).is_err());
        assert!(GuestTls::new(0x5000, 0).is_err());
        // Attaching points the guest state at the block.
        let mut state = GuestState {
            regs: [0; 31],
            sp: 0x1000,
            pc: 0x2000,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        attach_tls(&mut state, &tls);
        assert_eq!(tls_base(&state), 0x5000);
        assert_eq!(state.tpidrro_el0, 0x5000);
    }

    #[test]
    fn unwind_walks_the_frame_chain_and_stops_at_bad_frames() {
        use std::collections::HashMap;
        // Three frames: fp -> [next fp, return pc].
        let mut memory: HashMap<u64, u64> = HashMap::new();
        memory.insert(0x1000, 0x2000);
        memory.insert(0x1008, 0xaaaa);
        memory.insert(0x2000, 0x3000);
        memory.insert(0x2008, 0xbbbb);
        memory.insert(0x3000, 0);
        memory.insert(0x3008, 0xcccc);
        let read = |addr: u64| memory.get(&addr).copied();
        let mut state = GuestState {
            regs: [0; 31],
            sp: 0x1000,
            pc: 0x4000,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        state.set_x(29, 0x1000);
        state.set_x(30, 0x9999);
        assert_eq!(
            unwind_pcs(&state, &read, 10),
            vec![0x9999, 0xaaaa, 0xbbbb, 0xcccc]
        );
        let frames = unwind(&state, &read, 10);
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[1], UnwindFrame { pc: 0xaaaa, fp: 0x1000 });
        assert_eq!(frames[3], UnwindFrame { pc: 0xcccc, fp: 0x3000 });
        // The frame limit cuts the walk short.
        assert_eq!(unwind_pcs(&state, &read, 2), vec![0x9999, 0xaaaa]);
        assert!(unwind_pcs(&state, &read, 0).is_empty());
        // A null frame pointer means only the current frame.
        let mut no_frame = state.clone();
        no_frame.set_x(29, 0);
        no_frame.set_x(30, 0x9999);
        assert_eq!(unwind_pcs(&no_frame, &read, 10), vec![0x9999]);
        // An unreadable word stops the walk after the current
        // frame: the saved lr at 0x1008 is missing.
        let mut missing: HashMap<u64, u64> = HashMap::new();
        missing.insert(0x1000, 0x2000);
        let read_missing = |addr: u64| missing.get(&addr).copied();
        assert_eq!(unwind_pcs(&state, &read_missing, 10), vec![0x9999]);
        // A frame pointer that points backwards is a broken
        // chain: the walk stops after recording that frame.
        let mut backwards: HashMap<u64, u64> = HashMap::new();
        backwards.insert(0x1000, 0x0800);
        backwards.insert(0x1008, 0xaaaa);
        let read_backwards = |addr: u64| backwards.get(&addr).copied();
        assert_eq!(
            unwind_pcs(&state, &read_backwards, 10),
            vec![0x9999, 0xaaaa]
        );
    }

    #[cfg(not(target_arch = "aarch64"))]
    #[test]
    fn enter_refuses_to_jump_on_x86_64_host() {
        let mut ex = Executor::new();
        let state = GuestState {
            regs: [0; 31],
            sp: 0x1000,
            pc: 0x2000,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        assert!(matches!(
            ex.enter(state),
            Err(ExecutorError::UnsupportedHost { .. })
        ));
    }

    #[test]
    fn misaligned_stack_is_rejected() {
        let state = GuestState {
            regs: [0; 31],
            sp: 0x1001,
            pc: 0x2000,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        assert!(matches!(
            state.validate_entry(),
            Err(ExecutorError::InvalidStackAlignment(_))
        ));
    }

    /// PAC probe: a guest pc carrying PAC bits (here synthetic
    /// bits above the 48-bit VA) must never reach the
    /// trampoline raw. Entry validation rejects it, and
    /// `enter_guest` strips it before validation so the
    /// boundary call sites that hand over guest pointers
    /// (block invokes, IMPs) enter at the canonical address.
    #[test]
    fn pac_probe_entry_rejects_and_strips_pac_pc() {
        const VA_MASK: u64 = (1u64 << 48) - 1;
        let signed_pc = 0x2000u64 | (0xabu64 << 48);
        let mut state = GuestState {
            regs: [0; 31],
            sp: 0x1000,
            pc: signed_pc,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        assert!(
            matches!(state.validate_entry(), Err(ExecutorError::InvalidState(_))),
            "validate_entry must reject a pc carrying PAC bits"
        );
        // The strip happens before validation in enter_guest.
        // Off AArch64 enter_guest then stops at
        // UnsupportedHost, so the state carries the canonical
        // pc afterwards. On AArch64 enter_guest would branch
        // to the stripped pc (0x2000, unmapped), so assert
        // the strip directly there; the signed-pc entry gate
        // below covers the real trampoline path.
        #[cfg(not(target_arch = "aarch64"))]
        {
            let _ = enter_guest(&mut state);
            assert_eq!(
                state.pc,
                signed_pc & VA_MASK,
                "enter_guest must strip PAC from the guest pc"
            );
        }
        #[cfg(target_arch = "aarch64")]
        {
            assert_eq!(
                guest_memory::pac::strip_pac(state.pc),
                signed_pc & VA_MASK,
                "boundary strip must canonicalize the guest pc"
            );
        }
    }

    /// Guest execution proof. AArch64 only: the trampoline is compiled
    /// out on x86_64, and these tests are excluded there. Under
    /// qemu-aarch64 the ARM64 CPU is provided by QEMU translation on
    /// an x86_64 host; the runtime itself does no binary translation.
    #[cfg(target_arch = "aarch64")]
    mod guest_execution {
        use super::*;
        use guest_memory::RealMapping;
        use macho_loader::{materialize, ImageLoader, MachOLoader};
        use macho_parser::{MachOParser, Parser};

        const FIXTURE: &[u8] = include_bytes!("../../../tests/fixtures/minimal-arm64-exec");

        fn real_stack() -> (RealMapping, u64) {
            let stack = RealMapping::new_stack(64 * 1024).unwrap();
            let top = stack.as_ptr() as u64 + stack.len() as u64;
            (stack, top)
        }

        /// Map `code` RX, run it with x0 = `arg0`, return the guest x0.
        fn run_code(code: &[u8], arg0: u64) -> u64 {
            let exec = RealMapping::new_exec(code).unwrap();
            let (stack, top) = real_stack();
            let mut state = GuestState {
                regs: [0; 31],
                sp: top,
                pc: exec.as_ptr() as u64,
                tpidrro_el0: 0,
                vregs: [0; 8],
            };
            state.set_x(0, arg0);
            let ret = enter_guest(&mut state).expect("guest code runs");
            drop(stack);
            drop(exec);
            ret
        }

        /// PAC probe on real hardware semantics: enter at a
        /// PAC-signed pc (the shape a guest block invoke or
        /// IMP takes after arm64e guest code signs it). The
        /// boundary strip in `enter_guest` (FEAT_PAuth-gated)
        /// in the trampoline make the raw branch land on the
        /// canonical address.
        #[test]
        fn pac_signed_pc_enters_and_returns_42() {
            // mov x0, #42; ret
            let code: [u8; 8] = [0x40, 0x05, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6];
            let exec = RealMapping::new_exec(&code).unwrap();
            let (stack, top) = real_stack();
            let signed = guest_memory::pac::sign_unauthenticated(
                exec.as_ptr() as u64,
                guest_memory::pac::KEY_IA,
                0,
            );
            let mut state = GuestState {
                regs: [0; 31],
                sp: top,
                pc: signed,
                tpidrro_el0: 0,
                vregs: [0; 8],
            };
            let ret = enter_guest(&mut state).expect("signed-pc guest code runs");
            assert_eq!(ret, 42);
            assert_eq!(state.pc, exec.as_ptr() as u64, "pc stripped at entry");
            drop(stack);
            drop(exec);
        }

        #[test]
        fn fixture_returns_42_through_trampoline() {
            let image = Parser::parse(FIXTURE).expect("fixture parses");
            let mut loader = MachOLoader::with_slide(0x4000).unwrap();
            let loaded = loader.map_image(&image, FIXTURE).expect("fixture maps");
            let real = materialize(&loaded, &loader.memory).expect("fixture materializes");
            let entry = real.entry_host as u64;
            let code = unsafe { std::slice::from_raw_parts(real.entry_host, 8) };
            assert_eq!(
                code,
                [0x40, 0x05, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6]
            );
            let (stack, top) = real_stack();
            let (mut state, stack_bytes) =
                build_entry_state(entry, top, &["prog".to_string()], &[], 0).unwrap();
            unsafe {
                std::ptr::copy_nonoverlapping(
                    stack_bytes.as_ptr(),
                    state.sp as *mut u8,
                    stack_bytes.len(),
                );
            }
            let ret = enter_guest(&mut state).expect("guest entry runs");
            assert_eq!(ret, 42);
            assert_eq!(state.x(0), 42);
            drop(stack);
            drop(real);
        }

        /// Real compiler-produced Mach-O execution. AArch64 only.
        /// The file was built with the NDK clang targeting
        /// arm64-apple-ios and linked by ld64.lld; _main is
        /// `mov x0, #42; ret`. It is loaded through the same
        /// parser/loader/materialize path as a real iOS app binary
        /// and run through the trampoline.
        #[test]
        fn real_clang_macho_returns_42_through_trampoline() {
            let file = include_bytes!("../../../tests/fixtures/real-arm64-macho");
            let image = Parser::parse(file).expect("real Mach-O parses");
            let mut loader = MachOLoader::new();
            let loaded = loader.map_image(&image, file).expect("real Mach-O maps");
            let real = materialize(&loaded, &loader.memory).expect("real Mach-O materializes");
            let entry = real.entry_host as u64;
            let (stack, top) = real_stack();
            let (mut state, stack_bytes) =
                build_entry_state(entry, top, &["test-macho".to_string()], &[], 0).unwrap();
            unsafe {
                std::ptr::copy_nonoverlapping(
                    stack_bytes.as_ptr(),
                    state.sp as *mut u8,
                    stack_bytes.len(),
                );
            }
            let ret = enter_guest(&mut state).expect("guest entry runs");
            assert_eq!(ret, 42);
            assert_eq!(state.x(0), 42);
            drop(stack);
            drop(real);
        }

        /// Cross-image call proof. AArch64 only. The executable
        /// calls `_get_answer` in the dylib through its bound
        /// `__got` slot: the loader binds the slot with the chained
        /// fixups, then the executor enters the executable and the
        /// return value is the dylib function's 42. Both images are
        /// materialized at their guest addresses (different slides,
        /// since they share a preferred base), so the executable's
        /// `adrp`/`ldr` of its own `__DATA` and its `br` to the
        /// bound address all land on real mappings.
        #[test]
        fn exec_calls_dylib_get_answer_returns_42() {
            use dyld_compat::apply_chained_fixups;
            use macho_loader::materialize_fixed;

            let dylib_slide: u64 = 0x4000;
            let exec_slide: u64 = 0x200_000;
            // Load and materialize the dylib first.
            let dylib_fx = test_fixtures::dylib_fixture();
            let dylib_image = Parser::parse(&dylib_fx.file).expect("dylib parses");
            let mut dylib_loader = MachOLoader::with_slide(dylib_slide).unwrap();
            let dylib_loaded = dylib_loader
                .map_image(&dylib_image, &dylib_fx.file)
                .expect("dylib maps");
            let dylib_real =
                materialize_fixed(&dylib_loaded, &dylib_loader.memory).expect("dylib materializes");
            let answer_guest = dylib_fx.get_answer_vmaddr + dylib_slide;
            assert_eq!(
                dylib_real.host_addr(answer_guest).unwrap() as u64,
                answer_guest,
                "fixed mapping must live at its guest address"
            );
            // Bind the executable's __got slot through its chained
            // fixups, resolving _get_answer to the dylib's guest
            // address. The fixup image is the whole exec file: the
            // fixture's segment_offset is the __DATA file offset.
            let exec_fx = test_fixtures::exec_with_dep_fixture();
            let exec_image = Parser::parse(&exec_fx.file).expect("exec parses");
            let fixups_region = exec_image
                .chained_fixups
                .clone()
                .expect("exec has chained fixups");
            let fixups_data = exec_fx.file[fixups_region.offset as usize
                ..(fixups_region.offset + fixups_region.size) as usize]
                .to_vec();
            let mut exec_file = exec_fx.file.clone();
            let applied = apply_chained_fixups(
                &fixups_data,
                &mut exec_file,
                test_fixtures::TEXT_BASE,
                exec_slide,
                &|name, _, _| {
                    if name == "_get_answer" {
                        Some(answer_guest)
                    } else {
                        None
                    }
                },
            )
            .expect("fixups apply");
            assert_eq!(applied.len(), 1);
            assert_eq!(applied[0].value, answer_guest);
            // Load and materialize the fixed-up executable.
            let exec_image2 = Parser::parse(&exec_file).expect("fixed exec parses");
            let mut exec_loader = MachOLoader::with_slide(exec_slide).unwrap();
            let exec_loaded = exec_loader
                .map_image(&exec_image2, &exec_file)
                .expect("exec maps");
            let exec_real =
                materialize_fixed(&exec_loaded, &exec_loader.memory).expect("exec materializes");
            // The __got slot now holds the bound guest address.
            let slot_host = exec_real
                .host_addr(exec_fx.slot_vmaddr + exec_slide)
                .unwrap();
            let slot = unsafe { std::ptr::read_unaligned(slot_host as *const u64) };
            assert_eq!(slot, answer_guest);
            // Run the dylib initializer through the trampoline: it
            // stores 1 into the flag word at DATA+8. The fixed
            // mapping puts DATA at its guest address, so the init's
            // adrp/str pair writes the real flag.
            let init_host = dylib_real
                .host_addr(dylib_fx.init_vmaddr + dylib_slide)
                .unwrap() as u64;
            let (init_stack, init_top) = real_stack();
            let mut init_state = GuestState {
                regs: [0; 31],
                sp: init_top,
                pc: init_host,
                tpidrro_el0: 0,
                vregs: [0; 8],
            };
            enter_guest(&mut init_state).expect("dylib initializer runs");
            let flag_host = dylib_real
                .host_addr(dylib_fx.flag_vmaddr + dylib_slide)
                .unwrap();
            let flag = unsafe { std::ptr::read_unaligned(flag_host as *const u64) };
            assert_eq!(flag, 1);
            drop(init_stack);
            // Enter the executable: adrp + ldr + br through the slot.
            let entry = exec_real.entry_host as u64;
            let (stack, top) = real_stack();
            let (mut state, stack_bytes) =
                build_entry_state(entry, top, &["prog".to_string()], &[], 0).unwrap();
            unsafe {
                std::ptr::copy_nonoverlapping(
                    stack_bytes.as_ptr(),
                    state.sp as *mut u8,
                    stack_bytes.len(),
                );
            }
            let ret = enter_guest(&mut state).expect("guest entry runs");
            assert_eq!(ret, 42);
            assert_eq!(state.x(0), 42);
            drop(stack);
            drop(exec_real);
            drop(dylib_real);
        }

        /// Lazy binding through the trampoline. AArch64 only. The
        /// executable's `__got` slot is left unbound (it holds the
        /// raw chained-fixup bind word, not an address). The
        /// `LazyBinder` resolves `_get_answer` on first use,
        /// patches the slot with the bound address, and later
        /// calls reuse the cached address: three calls, one
        /// resolution, and the guest returns 42 every time.
        /// The slides differ from `exec_calls_dylib_get_answer`
        /// (0x4000 / 0x200_000): both tests materialize at fixed
        /// guest addresses with MAP_FIXED_NOREPLACE and run in
        /// parallel, and each image spans [slide, slide+0x4000)
        /// for __TEXT plus [slide+0x400000, slide+0x404000) for
        /// __DATA, so the slides must be more than 0x404000
        /// apart or the mappings collide with EEXIST.
        #[test]
        fn lazy_bound_dylib_call_returns_42() {
            use dyld_compat::{DependencyGraph, LazyBinder};
            use macho_loader::materialize_fixed;

            let dylib_slide: u64 = 0x800_000;
            let exec_slide: u64 = 0x100_0000;
            // Load and materialize the dylib first.
            let dylib_fx = test_fixtures::dylib_fixture();
            let dylib_image = Parser::parse(&dylib_fx.file).expect("dylib parses");
            let mut dylib_loader = MachOLoader::with_slide(dylib_slide).unwrap();
            let dylib_loaded = dylib_loader
                .map_image(&dylib_image, &dylib_fx.file)
                .expect("dylib maps");
            let dylib_real =
                materialize_fixed(&dylib_loaded, &dylib_loader.memory).expect("dylib materializes");
            let answer_guest = dylib_fx.get_answer_vmaddr + dylib_slide;

            let mut graph = DependencyGraph::new();
            graph
                .load_dependency(&dylib_image, &dylib_fx.file, dylib_slide)
                .expect("dylib loads into graph");

            // Executable, materialized without applying its chained
            // fixups: the __got slot still holds the bind word.
            let exec_fx = test_fixtures::exec_with_dep_fixture();
            let exec_image = Parser::parse(&exec_fx.file).expect("exec parses");
            let mut exec_loader = MachOLoader::with_slide(exec_slide).unwrap();
            let exec_loaded = exec_loader
                .map_image(&exec_image, &exec_fx.file)
                .expect("exec maps");
            let exec_real =
                materialize_fixed(&exec_loaded, &exec_loader.memory).expect("exec materializes");
            let slot_guest = exec_fx.slot_vmaddr + exec_slide;
            let slot_host = exec_real.host_addr(slot_guest).unwrap();
            let slot_before = unsafe { std::ptr::read_unaligned(slot_host as *const u64) };
            assert_ne!(slot_before, answer_guest, "slot starts unbound");

            let mut binder = LazyBinder::new();
            binder
                .register("_get_answer", slot_guest)
                .expect("stub registers");
            // First call binds: one resolution, slot patched.
            let addr = binder
                .resolve("_get_answer", &graph)
                .expect("first call binds");
            assert_eq!(addr, answer_guest);
            assert_eq!(binder.resolve_count("_get_answer"), 1);
            unsafe { std::ptr::write_unaligned(slot_host as *mut u64, addr) };
            let slot_after = unsafe { std::ptr::read_unaligned(slot_host as *const u64) };
            assert_eq!(slot_after, answer_guest);

            // Run the guest twice; each run reuses the cached bind.
            for _ in 0..2 {
                let entry = exec_real.entry_host as u64;
                let (stack, top) = real_stack();
                let (mut state, stack_bytes) =
                    build_entry_state(entry, top, &["prog".to_string()], &[], 0).unwrap();
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        stack_bytes.as_ptr(),
                        state.sp as *mut u8,
                        stack_bytes.len(),
                    );
                }
                let ret = enter_guest(&mut state).expect("guest entry runs");
                assert_eq!(ret, 42);
                assert_eq!(state.x(0), 42);
                drop(stack);
                let cached = binder
                    .resolve("_get_answer", &graph)
                    .expect("cached call");
                assert_eq!(cached, answer_guest);
            }
            assert_eq!(binder.resolve_count("_get_answer"), 1);
            assert_eq!(binder.calls("_get_answer"), 3);
            drop(exec_real);
            drop(dylib_real);
        }

        #[test]
        fn executor_enter_returns_42() {
            // add x0, x0, #1; ret, with x0 = 41 on entry.
            let code: [u8; 8] = [0x00, 0x04, 0x00, 0x91, 0xc0, 0x03, 0x5f, 0xd6];
            let exec = RealMapping::new_exec(&code).unwrap();
            let (stack, top) = real_stack();
            let mut state = GuestState {
                regs: [0; 31],
                sp: top,
                pc: exec.as_ptr() as u64,
                tpidrro_el0: 0,
                vregs: [0; 8],
            };
            state.set_x(0, 41);
            let mut executor = Executor::new();
            let code = executor.enter(state).expect("executor enters guest");
            assert_eq!(code, 42);
            assert_eq!(executor.exit(), Some(GuestExit::exited(42)));
            drop(stack);
            drop(exec);
        }

        #[test]
        fn add_one_with_argument_returns_42() {
            // add x0, x0, #1; ret
            let code: [u8; 8] = [0x00, 0x04, 0x00, 0x91, 0xc0, 0x03, 0x5f, 0xd6];
            assert_eq!(run_code(&code, 41), 42);
        }

        #[test]
        fn mov_seven_add_one_returns_8() {
            // mov x0, #7; add x0, x0, #1; ret
            let code: [u8; 12] = [
                0xe0, 0x00, 0x80, 0xd2, 0x00, 0x04, 0x00, 0x91, 0xc0, 0x03, 0x5f, 0xd6,
            ];
            assert_eq!(run_code(&code, 0), 8);
        }

        #[test]
        fn double_arguments_add_and_return_through_trampoline() {
            // fadd d0, d0, d1; ret. The doubles arrive in v0/v1 and
            // the sum comes back in v0: the trampoline carries the
            // floating-point registers both ways.
            let code: [u8; 8] = [0x00, 0x28, 0x61, 0x1e, 0xc0, 0x03, 0x5f, 0xd6];
            let exec = RealMapping::new_exec(&code).unwrap();
            let (stack, top) = real_stack();
            let mut state = GuestState {
                regs: [0; 31],
                sp: top,
                pc: exec.as_ptr() as u64,
                tpidrro_el0: 0,
                vregs: [0; 8],
            };
            state.set_f64(0, 40.0);
            state.set_f64(1, 2.0);
            enter_guest(&mut state).expect("guest code runs");
            assert_eq!(state.f64(0), 42.0);
            drop(stack);
            drop(exec);
        }

        /// Milestone 25. Five real ld64.lld dylibs, built by
        /// tools/build-dylib-graph with -fixup_chains and linked
        /// into a chain (E calls D calls C calls B calls A through
        /// GOT slots). Each image loads with its own slide, its
        /// exports register in the graph, and its chained fixups
        /// are applied to the file bytes before materializing, so
        /// every GOT slot holds the runtime address of the callee.
        /// _e_value returns 10 + 20 + 30 + 40 + 50 = 150. Slides
        /// sit at 0x20000000 and up, clear of the other fixed
        /// mappings in this binary (0x800000, 0x1000000).
        #[test]
        fn five_dylib_graph_returns_150_through_trampoline() {
            use dyld_compat::{apply_fixups_to_file, DependencyGraph};
            use macho_loader::materialize_fixed;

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
                let (patched, applied) =
                    apply_fixups_to_file(&image, file, slide, &|name, _, _| {
                        graph.resolve_symbol(name).ok()
                    })
                    .expect("fixups apply");
                if i > 0 {
                    assert_eq!(applied.len(), 1, "{i}: one GOT bind");
                }
                let mut loader = MachOLoader::with_slide(slide).unwrap();
                let loaded = loader.map_image(&image, &patched).expect("dylib maps");
                let real = materialize_fixed(&loaded, &loader.memory)
                    .expect("dylib materializes");
                loaders.push(loader);
                reals.push(real);
            }
            assert_eq!(graph.load_order.len(), 5);
            let e_value = graph.resolve_symbol("_e_value").unwrap();
            let host = reals[4].host_addr(e_value).unwrap() as u64;
            let (stack, top) = real_stack();
            let mut state = GuestState {
                regs: [0; 31],
                sp: top,
                pc: host,
                tpidrro_el0: 0,
                vregs: [0; 8],
            };
            let ret = enter_guest(&mut state).expect("guest chain runs");
            assert_eq!(ret, 150);
            drop(stack);
            drop(reals);
            drop(loaders);
        }

        /// Milestone 25. Weak imports at scale, real dylibs. libW
        /// weakly imports _a_value (present, in libA) and
        /// _missing_fn (absent: libMissing is not loaded). The
        /// present weak symbol binds to its runtime address and
        /// the missing one binds to 0, so _w_check returns 42 and
        /// _w_missing returns 0.
        #[test]
        fn weak_import_missing_binds_to_zero() {
            use dyld_compat::{apply_fixups_to_file, DependencyGraph};
            use macho_loader::materialize_fixed;

            let lib_a: &[u8] =
                include_bytes!("../../../tests/fixtures/dylib-graph/libA.dylib");
            let lib_w: &[u8] =
                include_bytes!("../../../tests/fixtures/dylib-graph/libW.dylib");
            let mut graph = DependencyGraph::new();
            let mut loaders = Vec::new();
            let mut reals = Vec::new();
            for (file, slide) in [(lib_a, 0x2800_0000u64), (lib_w, 0x2900_0000u64)] {
                let image = Parser::parse(file).expect("dylib parses");
                graph
                    .load_dependency(&image, file, slide)
                    .expect("dylib loads into graph");
                let (patched, _) =
                    apply_fixups_to_file(&image, file, slide, &|name, _, _| {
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
            let run = |addr: u64| -> u64 {
                let host = reals[1].host_addr(addr).unwrap() as u64;
                let (stack, top) = real_stack();
                let mut state = GuestState {
                    regs: [0; 31],
                    sp: top,
                    pc: host,
                    tpidrro_el0: 0,
                    vregs: [0; 8],
                };
                let ret = enter_guest(&mut state).expect("guest runs");
                drop(stack);
                ret
            };
            let check = graph.resolve_symbol("_w_check").unwrap();
            assert_eq!(run(check), 42);
            let missing = graph.resolve_symbol("_w_missing").unwrap();
            assert_eq!(run(missing), 0);
            drop(reals);
            drop(loaders);
        }

        /// Milestone 25. The same weak imports with the missing
        /// library present: _missing_fn binds to its runtime
        /// address, so _w_check returns 0 (its "missing" branch no
        /// longer holds), _w_missing returns that address, and
        /// calling _missing_fn returns 7.
        #[test]
        fn weak_import_present_binds() {
            use dyld_compat::{apply_fixups_to_file, DependencyGraph};
            use macho_loader::materialize_fixed;

            let lib_a: &[u8] =
                include_bytes!("../../../tests/fixtures/dylib-graph/libA.dylib");
            let lib_missing: &[u8] =
                include_bytes!("../../../tests/fixtures/dylib-graph/libMissing.dylib");
            let lib_w: &[u8] =
                include_bytes!("../../../tests/fixtures/dylib-graph/libW.dylib");
            let mut graph = DependencyGraph::new();
            let mut loaders = Vec::new();
            let mut reals = Vec::new();
            for (file, slide) in [
                (lib_a, 0x2a00_0000u64),
                (lib_missing, 0x2b00_0000u64),
                (lib_w, 0x2c00_0000u64),
            ] {
                let image = Parser::parse(file).expect("dylib parses");
                graph
                    .load_dependency(&image, file, slide)
                    .expect("dylib loads into graph");
                let (patched, _) =
                    apply_fixups_to_file(&image, file, slide, &|name, _, _| {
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
            let run_in = |image: usize, addr: u64| -> u64 {
                let host = reals[image].host_addr(addr).unwrap() as u64;
                let (stack, top) = real_stack();
                let mut state = GuestState {
                    regs: [0; 31],
                    sp: top,
                    pc: host,
                    tpidrro_el0: 0,
                    vregs: [0; 8],
                };
                let ret = enter_guest(&mut state).expect("guest runs");
                drop(stack);
                ret
            };
            let missing_fn = graph.resolve_symbol("_missing_fn").unwrap();
            assert_eq!(run_in(2, graph.resolve_symbol("_w_check").unwrap()), 0);
            assert_eq!(
                run_in(2, graph.resolve_symbol("_w_missing").unwrap()),
                missing_fn
            );
            assert_eq!(run_in(1, missing_fn), 7);
            drop(reals);
            drop(loaders);
        }
    }
}
