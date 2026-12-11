//! TLV descriptor thunk and per-thread block allocation.
//!
//! Guest code reaches a thread-local variable by calling the
//! thunk in its `__thread_vars` descriptor with the descriptor
//! address in x0. The thunk returns the address of the calling
//! thread's copy of the variable. Descriptors are installed by
//! the loader (`macho_loader::tlv`); this module owns the
//! runtime side: the thunk, the registry mapping descriptor
//! keys to image templates, and the per-thread blocks.
//!
//! Register contract: the thunk is called with live values in
//! registers the caller expects to survive. It preserves every
//! register except x0 (the return value), x16, and x17,
//! including x8 and q0-q7, plus NZCV and the FP control/status
//! registers, around the allocation call. A thunk that
//! clobbers x8 or a vector register corrupts guest state far
//! from the TLS access.
//!
//! Per-thread blocks are allocated on first access in a
//! thread, initialized from the image template, and not freed
//! (matching dyld's simplification). The block is registered
//! under every key of the image before any init function
//! runs, so an init function that itself touches a
//! thread-local variable of the same image sees the block
//! instead of recursing. Init functions (guest addresses from
//! `S_THREAD_LOCAL_INIT_FUNCTION_POINTERS`, plus host
//! callbacks registered for tests and HLE use) run once per
//! thread per image. Guest init functions are called directly
//! as native functions: the thunk runs on the guest stack
//! inside guest execution, so a plain call keeps the guest
//! stack, guest TLS, and the active bridge dispatch intact,
//! the same way dyld calls them. Re-entering the executor
//! trampoline from here would deadlock its serialized entry
//! and lose the guest stack.
//!
//! On non-AArch64 hosts guest code never executes, so the
//! thunk exists only as the allocation entry point; the
//! register-preservation probe is AArch64-only and runs under
//! qemu in CI-style verification.

use super::ExecutorError;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

/// Host callback run once per thread when its block for an
/// image is created. Receives the block base pointer.
pub type TlvInitCallback = Arc<dyn Fn(*mut u8) + Send + Sync>;

struct TlvImageRuntime {
    id: u64,
    template: Vec<u8>,
    block_size: usize,
    keys: Vec<u32>,
    init_fn_addrs: Vec<u64>,
    init_callbacks: Vec<TlvInitCallback>,
}

fn registry() -> &'static Mutex<HashMap<u32, Arc<TlvImageRuntime>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<u32, Arc<TlvImageRuntime>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_image_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Register one image's TLVs with the allocation core.
/// `keys` are the per-descriptor keys the loader allocated;
/// every key resolves to the same per-thread block.
/// `template.len()` must equal `block_size`.
pub fn register_tlv_image(
    keys: Vec<u32>,
    template: Vec<u8>,
    block_size: u32,
    init_fn_addrs: Vec<u64>,
    init_callbacks: Vec<TlvInitCallback>,
) -> Result<(), ExecutorError> {
    if keys.is_empty() {
        return Err(ExecutorError::InvalidState(
            "TLV image registered with no keys".to_string(),
        ));
    }
    if template.len() != block_size as usize {
        return Err(ExecutorError::InvalidState(format!(
            "TLV template is {} bytes, block size is {block_size}",
            template.len()
        )));
    }
    let runtime = Arc::new(TlvImageRuntime {
        id: next_image_id(),
        template,
        block_size: block_size as usize,
        keys: keys.clone(),
        init_fn_addrs,
        init_callbacks,
    });
    let mut reg = registry().lock().unwrap();
    for key in keys {
        if reg.contains_key(&key) {
            return Err(ExecutorError::InvalidState(format!(
                "TLV key {key} is already registered"
            )));
        }
        reg.insert(key, Arc::clone(&runtime));
    }
    Ok(())
}

/// Whether a key resolves to a registered image.
pub fn tlv_key_registered(key: u32) -> bool {
    registry().lock().unwrap().contains_key(&key)
}

thread_local! {
    /// key -> block base for this thread.
    static BLOCKS: std::cell::RefCell<HashMap<u32, *mut u8>> =
        std::cell::RefCell::new(HashMap::new());
    /// Image ids whose init functions already ran (or are
    /// running) in this thread.
    static INITS_STARTED: std::cell::RefCell<HashSet<u64>> =
        std::cell::RefCell::new(HashSet::new());
}

/// Allocate this thread's block for an image, run its init
/// functions once, and return the block base. The block is
/// registered under all of the image's keys before init runs.
fn block_for(runtime: &TlvImageRuntime) -> *mut u8 {
    if let Some(block) = BLOCKS.with(|b| b.borrow().get(&runtime.keys[0]).copied()) {
        return block;
    }
    // Boxed slice leaked on purpose: blocks live for the
    // thread's lifetime and are not freed, matching dyld.
    let mut bytes = runtime.template.clone();
    bytes.resize(runtime.block_size, 0);
    let block = Box::into_raw(bytes.into_boxed_slice()) as *mut u8;
    BLOCKS.with(|b| {
        let mut blocks = b.borrow_mut();
        for key in &runtime.keys {
            blocks.insert(*key, block);
        }
    });
    let first = INITS_STARTED.with(|s| s.borrow_mut().insert(runtime.id));
    if first {
        for callback in &runtime.init_callbacks {
            callback(block);
        }
        for &addr in &runtime.init_fn_addrs {
            call_guest_init(addr, block);
        }
    }
    block
}

/// Call one guest TLV init function. On AArch64 the guest
/// function is native code running on the guest stack; the
/// call is a plain function-pointer call with the block base
/// available to it through its own TLS accesses. The init
/// function takes no arguments (Darwin `__thread_init`
/// entries are `void (*)(void)`); `block` is unused by the
/// call itself and kept for symmetry with host callbacks.
fn call_guest_init(addr: u64, _block: *mut u8) {
    #[cfg(target_arch = "aarch64")]
    {
        if addr == 0 {
            return;
        }
        let f: extern "C" fn() = unsafe { std::mem::transmute(addr as usize) };
        f();
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        // Guest code cannot execute on this host; the address
        // stays recorded in the runtime and runs on device.
        let _ = addr;
    }
}

/// Allocation entry called by the thunk. `desc` points at a
/// 24-byte runtime descriptor; returns the address of the
/// calling thread's variable, or null for an unknown key or
/// an out-of-range offset.
#[no_mangle]
pub extern "C" fn tlv_alloc_entry(desc: *const u8) -> *mut u8 {
    if desc.is_null() {
        return std::ptr::null_mut();
    }
    let (key, offset, block_size) = unsafe {
        (
            u32::from_le_bytes(
                std::slice::from_raw_parts(desc.add(8), 4)
                    .try_into()
                    .unwrap(),
            ),
            u32::from_le_bytes(
                std::slice::from_raw_parts(desc.add(12), 4)
                    .try_into()
                    .unwrap(),
            ),
            u32::from_le_bytes(
                std::slice::from_raw_parts(desc.add(20), 4)
                    .try_into()
                    .unwrap(),
            ),
        )
    };
    let runtime = {
        let reg = registry().lock().unwrap();
        match reg.get(&key) {
            Some(r) => Arc::clone(r),
            None => return std::ptr::null_mut(),
        }
    };
    if offset as usize >= runtime.block_size || block_size as usize != runtime.block_size {
        return std::ptr::null_mut();
    }
    // Fast path without the registry lock held across init.
    if let Some(block) = BLOCKS.with(|b| b.borrow().get(&key).copied()) {
        return unsafe { block.add(offset as usize) };
    }
    let block = block_for(&runtime);
    unsafe { block.add(offset as usize) }
}

/// Host-side equivalent of a guest TLS access through a
/// descriptor at `desc_addr`: returns the variable address,
/// or 0 when the descriptor's key is unknown.
pub fn tlv_get_addr(desc_addr: u64) -> u64 {
    tlv_alloc_entry(desc_addr as *const u8) as u64
}

/// Address to write into descriptor thunk fields. On AArch64
/// this is the register-preserving thunk; elsewhere it is
/// the allocation entry (guest code never runs there, so the
/// value only completes the descriptor in the host model).
pub fn tlv_thunk_addr() -> u64 {
    #[cfg(target_arch = "aarch64")]
    {
        extern "C" {
            fn tlv_thunk();
        }
        tlv_thunk as usize as u64
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        tlv_alloc_entry as *const () as usize as u64
    }
}

#[cfg(target_arch = "aarch64")]
std::arch::global_asm!(
    ".globl tlv_thunk",
    ".type tlv_thunk, %function",
    "tlv_thunk:",
    // Frame: x1-x15, x18-x30 (28 regs = 224 bytes), q0-q7
    // (128 bytes), nzcv + fpcr/fpsr + pad (32 bytes).
    // 384 total, 16-byte aligned.
    "sub sp, sp, #384",
    "stp x1, x2, [sp, #0]",
    "stp x3, x4, [sp, #16]",
    "stp x5, x6, [sp, #32]",
    "stp x7, x8, [sp, #48]",
    "stp x9, x10, [sp, #64]",
    "stp x11, x12, [sp, #80]",
    "stp x13, x14, [sp, #96]",
    "stp x15, x18, [sp, #112]",
    "stp x19, x20, [sp, #128]",
    "stp x21, x22, [sp, #144]",
    "stp x23, x24, [sp, #160]",
    "stp x25, x26, [sp, #176]",
    "stp x27, x28, [sp, #192]",
    "stp x29, x30, [sp, #208]",
    "stp q0, q1, [sp, #224]",
    "stp q2, q3, [sp, #256]",
    "stp q4, q5, [sp, #288]",
    "stp q6, q7, [sp, #320]",
    "mrs x16, nzcv",
    "mrs x17, fpcr",
    "stp x16, x17, [sp, #352]",
    "mrs x16, fpsr",
    "str x16, [sp, #368]",
    // x0 already holds the descriptor address.
    "bl tlv_alloc_entry",
    "ldr x16, [sp, #368]",
    "msr fpsr, x16",
    "ldp x16, x17, [sp, #352]",
    "msr fpcr, x17",
    "msr nzcv, x16",
    "ldp q6, q7, [sp, #320]",
    "ldp q4, q5, [sp, #288]",
    "ldp q2, q3, [sp, #256]",
    "ldp q0, q1, [sp, #224]",
    "ldp x29, x30, [sp, #208]",
    "ldp x27, x28, [sp, #192]",
    "ldp x25, x26, [sp, #176]",
    "ldp x23, x24, [sp, #160]",
    "ldp x21, x22, [sp, #144]",
    "ldp x19, x20, [sp, #128]",
    "ldp x15, x18, [sp, #112]",
    "ldp x13, x14, [sp, #96]",
    "ldp x11, x12, [sp, #80]",
    "ldp x9, x10, [sp, #64]",
    "ldp x7, x8, [sp, #48]",
    "ldp x5, x6, [sp, #32]",
    "ldp x3, x4, [sp, #16]",
    "ldp x1, x2, [sp, #0]",
    "add sp, sp, #384",
    "ret",
);

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Barrier;

    // Keys are process-wide; each test takes a disjoint
    // range so parallel tests never collide.
    fn descriptor(key: u32, offset: u32, block_size: u32) -> Box<[u8; 24]> {
        let mut d = Box::new([0u8; 24]);
        d[0..8].copy_from_slice(&tlv_thunk_addr().to_le_bytes());
        d[8..12].copy_from_slice(&key.to_le_bytes());
        d[12..16].copy_from_slice(&offset.to_le_bytes());
        d[20..24].copy_from_slice(&block_size.to_le_bytes());
        d
    }

    fn read_u64(addr: u64) -> u64 {
        unsafe { std::ptr::read(addr as *const u64) }
    }

    fn write_u64(addr: u64, v: u64) {
        unsafe { std::ptr::write(addr as *mut u64, v) }
    }

    /// Probe: two threads see isolated values for the same
    /// thread-local variable, writes do not leak, the
    /// template initializes each block, and init runs once
    /// per thread. On AArch64 the access goes through the
    /// real thunk; elsewhere through the allocation entry
    /// (the register contract is probed separately below).
    #[test]
    fn tlv_probe_two_threads_isolated_init_once() {
        let keys = vec![10_000, 10_001];
        // var0 u64 = 0x1122334455667788, var1 u64 = 42,
        // then 16 zerofill bytes. Block 32.
        let mut template = vec![0u8; 32];
        template[0..8].copy_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes());
        template[8..16].copy_from_slice(&42u64.to_le_bytes());
        let init_count = Arc::new(AtomicUsize::new(0));
        let init_saw_template = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&init_count);
        let saw = Arc::clone(&init_saw_template);
        let callback: TlvInitCallback = Arc::new(move |block| {
            counter.fetch_add(1, Ordering::SeqCst);
            // Init runs after template copy: var1 must read 42.
            let v1 = unsafe { std::ptr::read(block.add(8) as *const u64) };
            if v1 == 42 {
                saw.fetch_add(1, Ordering::SeqCst);
            }
            // Init writes var1 = 1000 + thread tag via a
            // marker in the zerofill area: bump byte 16.
            unsafe {
                let marker = block.add(16);
                *marker = marker.read().wrapping_add(1);
            }
        });
        register_tlv_image(keys.clone(), template, 32, vec![], vec![callback]).unwrap();

        let desc0 = descriptor(keys[0], 0, 32);
        let desc1 = descriptor(keys[1], 8, 32);
        let desc0_addr = desc0.as_ptr() as u64;
        let desc1_addr = desc1.as_ptr() as u64;
        let barrier = Arc::new(Barrier::new(2));

        let run = move |tag: u64, barrier: Arc<Barrier>| {
            // First access: template value, then init's write.
            let var0 = tlv_get_addr(desc0_addr);
            assert_ne!(var0, 0);
            assert_eq!(read_u64(var0), 0x1122_3344_5566_7788);
            let var1 = tlv_get_addr(desc1_addr);
            assert_eq!(read_u64(var1), 42);
            assert_eq!(unsafe { *(var0 as *const u8).add(16) }, 1);
            // Write thread-distinct values.
            write_u64(var0, 0xA000 + tag);
            write_u64(var1, 0xB000 + tag);
            barrier.wait();
            // After both threads wrote, each still sees only
            // its own values: no leak across threads.
            assert_eq!(read_u64(tlv_get_addr(desc0_addr)), 0xA000 + tag);
            assert_eq!(read_u64(tlv_get_addr(desc1_addr)), 0xB000 + tag);
            // Same thread, same variable: stable address.
            assert_eq!(tlv_get_addr(desc0_addr), var0);
            var0
        };

        let b1 = Arc::clone(&barrier);
        let t1 = std::thread::spawn(move || run(1, b1));
        let b2 = Arc::clone(&barrier);
        let t2 = std::thread::spawn(move || run(2, b2));
        let addr1 = t1.join().unwrap();
        let addr2 = t2.join().unwrap();
        assert_ne!(addr1, addr2, "threads must get distinct blocks");
        assert_eq!(init_count.load(Ordering::SeqCst), 2, "init once per thread");
        assert_eq!(init_saw_template.load(Ordering::SeqCst), 2);
    }

    /// Guest init functions (from `__thread_init`) run once
    /// per thread through the direct-call path. A host
    /// `extern "C"` function stands in for guest code here:
    /// same call shape (no args, native code, returns via
    /// ret), which is what the direct call relies on.
    #[cfg(target_arch = "aarch64")]
    #[test]
    fn guest_init_fn_runs_once_per_thread() {
        use std::sync::atomic::AtomicUsize;
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        extern "C" fn guest_init() {
            CALLS.fetch_add(1, Ordering::SeqCst);
        }
        register_tlv_image(
            vec![10_300],
            vec![0u8; 16],
            16,
            vec![guest_init as *const () as usize as u64],
            vec![],
        )
        .unwrap();
        let desc = descriptor(10_300, 0, 16);
        let addr = desc.as_ptr() as u64;
        assert_ne!(tlv_get_addr(addr), 0);
        assert_ne!(tlv_get_addr(addr), 0);
        assert_eq!(CALLS.load(Ordering::SeqCst), 1, "once in this thread");
        std::thread::spawn(move || {
            assert_ne!(tlv_get_addr(addr), 0);
        })
        .join()
        .unwrap();
        assert_eq!(CALLS.load(Ordering::SeqCst), 2, "once per thread");
    }

    #[test]
    fn unknown_key_returns_null() {
        let desc = descriptor(19_999, 0, 32);
        assert_eq!(tlv_get_addr(desc.as_ptr() as u64), 0);
        assert!(!tlv_key_registered(19_999));
    }

    #[test]
    fn out_of_range_offset_returns_null() {
        register_tlv_image(vec![10_100], vec![0u8; 16], 16, vec![], vec![]).unwrap();
        let desc = descriptor(10_100, 16, 16);
        assert_eq!(tlv_get_addr(desc.as_ptr() as u64), 0);
    }

    /// Register-preservation probe (AArch64 only): load
    /// sentinels into x1-x15, x18-x28, x8, and q0-q7, call
    /// the thunk, and verify every sentinel survives and x0
    /// holds the variable address. This is the closest
    /// testable equivalent of a guest TLS access with live
    /// caller registers; it runs under qemu-aarch64 in
    /// verification and on device in CI.
    #[cfg(target_arch = "aarch64")]
    #[test]
    fn thunk_preserves_caller_registers() {
        register_tlv_image(vec![10_200], vec![0u8; 16], 16, vec![], vec![]).unwrap();
        let desc = descriptor(10_200, 8, 16);
        let desc_addr = desc.as_ptr() as u64;
        let expected = tlv_get_addr(desc_addr);
        assert_ne!(expected, 0);

        let thunk_cell = tlv_thunk_addr();
        let mut out_x0: u64;
        let mut ok: u64;
        unsafe {
            std::arch::asm!(
                // x19-x28 cannot be named as asm operands
                // (LLVM reserves x19), so save the compiler's
                // callee-saved values by hand, probe with
                // sentinels, verify, then restore.
                "sub sp, sp, #96",
                "stp x19, x20, [sp, #0]",
                "stp x21, x22, [sp, #16]",
                "stp x23, x24, [sp, #32]",
                "stp x25, x26, [sp, #48]",
                "stp x27, x28, [sp, #64]",
                // Park the thunk address in x17 before the
                // sentinel loads (x17 is call-clobbered by
                // contract, so the thunk may destroy it).
                "ldr x17, [{thunk_ptr}]",
                // Sentinels: xN = 0x5EED0000 + N; qN low = 0x9EED0000 + N.
                "movz x1, #1", "movk x1, #0x5EED, lsl #16",
                "movz x2, #2", "movk x2, #0x5EED, lsl #16",
                "movz x3, #3", "movk x3, #0x5EED, lsl #16",
                "movz x4, #4", "movk x4, #0x5EED, lsl #16",
                "movz x5, #5", "movk x5, #0x5EED, lsl #16",
                "movz x6, #6", "movk x6, #0x5EED, lsl #16",
                "movz x7, #7", "movk x7, #0x5EED, lsl #16",
                "movz x8, #8", "movk x8, #0x5EED, lsl #16",
                "movz x9, #9", "movk x9, #0x5EED, lsl #16",
                "movz x10, #10", "movk x10, #0x5EED, lsl #16",
                "movz x11, #11", "movk x11, #0x5EED, lsl #16",
                "movz x12, #12", "movk x12, #0x5EED, lsl #16",
                "movz x13, #13", "movk x13, #0x5EED, lsl #16",
                "movz x14, #14", "movk x14, #0x5EED, lsl #16",
                "movz x15, #15", "movk x15, #0x5EED, lsl #16",
                "movz x18, #18", "movk x18, #0x5EED, lsl #16",
                "movz x19, #19", "movk x19, #0x5EED, lsl #16",
                "movz x20, #20", "movk x20, #0x5EED, lsl #16",
                "movz x21, #21", "movk x21, #0x5EED, lsl #16",
                "movz x22, #22", "movk x22, #0x5EED, lsl #16",
                "movz x23, #23", "movk x23, #0x5EED, lsl #16",
                "movz x24, #24", "movk x24, #0x5EED, lsl #16",
                "movz x25, #25", "movk x25, #0x5EED, lsl #16",
                "movz x26, #26", "movk x26, #0x5EED, lsl #16",
                "movz x27, #27", "movk x27, #0x5EED, lsl #16",
                "movz x28, #28", "movk x28, #0x5EED, lsl #16",
                "movz x16, #0", "movk x16, #0x9EED, lsl #16",
                "fmov d0, x16",
                "movz x16, #1", "movk x16, #0x9EED, lsl #16",
                "fmov d1, x16",
                "movz x16, #2", "movk x16, #0x9EED, lsl #16",
                "fmov d2, x16",
                "movz x16, #3", "movk x16, #0x9EED, lsl #16",
                "fmov d3, x16",
                "movz x16, #4", "movk x16, #0x9EED, lsl #16",
                "fmov d4, x16",
                "movz x16, #5", "movk x16, #0x9EED, lsl #16",
                "fmov d5, x16",
                "movz x16, #6", "movk x16, #0x9EED, lsl #16",
                "fmov d6, x16",
                "movz x16, #7", "movk x16, #0x9EED, lsl #16",
                "fmov d7, x16",
                "blr x17",
                // Verify: ok flag in x0 (result saved at
                // [sp, #80] first, x17 ends up holding ok).
                "str x0, [sp, #80]",
                "mov x0, #1",
                "movz x16, #1", "movk x16, #0x5EED, lsl #16", "cmp x1, x16", "b.eq 1f", "mov x0, #0", "1:",
                "movz x16, #2", "movk x16, #0x5EED, lsl #16", "cmp x2, x16", "b.eq 2f", "mov x0, #0", "2:",
                "movz x16, #3", "movk x16, #0x5EED, lsl #16", "cmp x3, x16", "b.eq 3f", "mov x0, #0", "3:",
                "movz x16, #4", "movk x16, #0x5EED, lsl #16", "cmp x4, x16", "b.eq 4f", "mov x0, #0", "4:",
                "movz x16, #5", "movk x16, #0x5EED, lsl #16", "cmp x5, x16", "b.eq 5f", "mov x0, #0", "5:",
                "movz x16, #6", "movk x16, #0x5EED, lsl #16", "cmp x6, x16", "b.eq 6f", "mov x0, #0", "6:",
                "movz x16, #7", "movk x16, #0x5EED, lsl #16", "cmp x7, x16", "b.eq 7f", "mov x0, #0", "7:",
                "movz x16, #8", "movk x16, #0x5EED, lsl #16", "cmp x8, x16", "b.eq 8f", "mov x0, #0", "8:",
                "movz x16, #9", "movk x16, #0x5EED, lsl #16", "cmp x9, x16", "b.eq 9f", "mov x0, #0", "9:",
                "movz x16, #10", "movk x16, #0x5EED, lsl #16", "cmp x10, x16", "b.eq 10f", "mov x0, #0", "10:",
                "movz x16, #11", "movk x16, #0x5EED, lsl #16", "cmp x11, x16", "b.eq 11f", "mov x0, #0", "11:",
                "movz x16, #12", "movk x16, #0x5EED, lsl #16", "cmp x12, x16", "b.eq 12f", "mov x0, #0", "12:",
                "movz x16, #13", "movk x16, #0x5EED, lsl #16", "cmp x13, x16", "b.eq 13f", "mov x0, #0", "13:",
                "movz x16, #14", "movk x16, #0x5EED, lsl #16", "cmp x14, x16", "b.eq 14f", "mov x0, #0", "14:",
                "movz x16, #15", "movk x16, #0x5EED, lsl #16", "cmp x15, x16", "b.eq 15f", "mov x0, #0", "15:",
                "movz x16, #18", "movk x16, #0x5EED, lsl #16", "cmp x18, x16", "b.eq 16f", "mov x0, #0", "16:",
                "movz x16, #19", "movk x16, #0x5EED, lsl #16", "cmp x19, x16", "b.eq 17f", "mov x0, #0", "17:",
                "movz x16, #20", "movk x16, #0x5EED, lsl #16", "cmp x20, x16", "b.eq 18f", "mov x0, #0", "18:",
                "movz x16, #21", "movk x16, #0x5EED, lsl #16", "cmp x21, x16", "b.eq 19f", "mov x0, #0", "19:",
                "movz x16, #22", "movk x16, #0x5EED, lsl #16", "cmp x22, x16", "b.eq 20f", "mov x0, #0", "20:",
                "movz x16, #23", "movk x16, #0x5EED, lsl #16", "cmp x23, x16", "b.eq 21f", "mov x0, #0", "21:",
                "movz x16, #24", "movk x16, #0x5EED, lsl #16", "cmp x24, x16", "b.eq 22f", "mov x0, #0", "22:",
                "movz x16, #25", "movk x16, #0x5EED, lsl #16", "cmp x25, x16", "b.eq 23f", "mov x0, #0", "23:",
                "movz x16, #26", "movk x16, #0x5EED, lsl #16", "cmp x26, x16", "b.eq 24f", "mov x0, #0", "24:",
                "movz x16, #27", "movk x16, #0x5EED, lsl #16", "cmp x27, x16", "b.eq 25f", "mov x0, #0", "25:",
                "movz x16, #28", "movk x16, #0x5EED, lsl #16", "cmp x28, x16", "b.eq 26f", "mov x0, #0", "26:",
                "fmov x16, d0", "movz x17, #0", "movk x17, #0x9EED, lsl #16", "cmp x16, x17", "b.eq 27f", "mov x0, #0", "27:",
                "fmov x16, d1", "movz x17, #1", "movk x17, #0x9EED, lsl #16", "cmp x16, x17", "b.eq 28f", "mov x0, #0", "28:",
                "fmov x16, d2", "movz x17, #2", "movk x17, #0x9EED, lsl #16", "cmp x16, x17", "b.eq 29f", "mov x0, #0", "29:",
                "fmov x16, d3", "movz x17, #3", "movk x17, #0x9EED, lsl #16", "cmp x16, x17", "b.eq 30f", "mov x0, #0", "30:",
                "fmov x16, d4", "movz x17, #4", "movk x17, #0x9EED, lsl #16", "cmp x16, x17", "b.eq 31f", "mov x0, #0", "31:",
                "fmov x16, d5", "movz x17, #5", "movk x17, #0x9EED, lsl #16", "cmp x16, x17", "b.eq 32f", "mov x0, #0", "32:",
                "fmov x16, d6", "movz x17, #6", "movk x17, #0x9EED, lsl #16", "cmp x16, x17", "b.eq 33f", "mov x0, #0", "33:",
                "fmov x16, d7", "movz x17, #7", "movk x17, #0x9EED, lsl #16", "cmp x16, x17", "b.eq 34f", "mov x0, #0", "34:",
                "mov x17, x0",
                "ldr x0, [sp, #80]",
                "ldp x19, x20, [sp, #0]",
                "ldp x21, x22, [sp, #16]",
                "ldp x23, x24, [sp, #32]",
                "ldp x25, x26, [sp, #48]",
                "ldp x27, x28, [sp, #64]",
                "add sp, sp, #96",
                thunk_ptr = in(reg) &thunk_cell,
                inout("x0") desc_addr => out_x0,
                out("x17") ok,
                // The asm clobbers caller-saved regs by design;
                // declare the full set so the compiler keeps
                // its own state elsewhere.
                lateout("x1") _, lateout("x2") _, lateout("x3") _,
                lateout("x4") _, lateout("x5") _, lateout("x6") _,
                lateout("x7") _, lateout("x8") _, lateout("x9") _,
                lateout("x10") _, lateout("x11") _, lateout("x12") _,
                lateout("x13") _, lateout("x14") _, lateout("x15") _,
                lateout("x16") _,
                lateout("x18") _,
                lateout("v0") _, lateout("v1") _, lateout("v2") _,
                lateout("v3") _, lateout("v4") _, lateout("v5") _,
                lateout("v6") _, lateout("v7") _,
            );
        }
        assert_eq!(out_x0, expected, "thunk must return the variable address");
        assert_eq!(
            ok, 1,
            "thunk clobbered a caller register (x8/q0-q7 included)"
        );
    }
}
