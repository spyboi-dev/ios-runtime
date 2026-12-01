//! Guest blocks as callbacks.
//!
//! Milestone 20. HLE code calls guest blocks all the time:
//! `dispatch_async` runs a block, an animation calls its
//! completion block, a button action can be a block. Until now the
//! runtime could enter guest functions through the trampoline but
//! had no notion of a block. This module implements Apple's Block
//! ABI (see the `Block.h` header in the compiler-rt / libclosure
//! sources):
//!
//! ```text
//! struct Block_literal_1 {
//!     void *isa;              // &_NSConcreteStackBlock, or
//!                             // &_NSConcreteGlobalBlock
//!     int flags;              // BLOCK_HAS_COPY_DISPOSE etc.
//!     int reserved;
//!     void (*invoke)(void *, ...);  // function pointer
//!     struct Block_descriptor_1 *descriptor;
//!     // captured variables follow
//! };
//! struct Block_descriptor_1 {
//!     unsigned long reserved;
//!     unsigned long size;
//!     // optional copy/dispose helpers, then the signature when
//!     // BLOCK_HAS_SIGNATURE is set
//! };
//! ```
//!
//! `invoke_block` reads the literal out of guest memory, enters
//! the guest at its `invoke` function with the block address in
//! x0 and the caller's arguments in x1-x7, and returns the guest
//! x0. The invoke function is ordinary guest code, so it runs
//! through the same trampoline as everything else; if it calls
//! `objc_msgSend` it goes through the bridge's gate record like
//! any other guest code. The host does not dereference `isa` or
//! run copy/dispose helpers: a block captured from guest code is
//! already alive in guest memory, and its lifetime is the
//! guest's business.

use native_executor::{enter_guest, ExecutorError, GuestState};
use std::fmt;

/// `BLOCK_HAS_COPY_DISPOSE`: the descriptor carries copy/dispose
/// helpers after `size`.
pub const BLOCK_HAS_COPY_DISPOSE: u32 = 1 << 25;
/// `BLOCK_HAS_CTOR`: the block has a C++ constructor.
pub const BLOCK_HAS_CTOR: u32 = 1 << 26;
/// `BLOCK_IS_GLOBAL`: a global block, no captured variables.
pub const BLOCK_IS_GLOBAL: u32 = 1 << 28;
/// `BLOCK_HAS_STRET`: the block returns a struct by address.
pub const BLOCK_HAS_STRET: u32 = 1 << 29;
/// `BLOCK_HAS_SIGNATURE`: the descriptor carries a signature
/// string after the helpers.
pub const BLOCK_HAS_SIGNATURE: u32 = 1 << 30;

/// Size of the fixed part of a block literal: isa, flags,
/// reserved, invoke, descriptor.
pub const BLOCK_LITERAL_SIZE: usize = 40;
/// Size of the fixed part of a block descriptor: reserved, size.
pub const BLOCK_DESCRIPTOR_SIZE: usize = 16;

#[derive(Debug)]
pub enum BlockError {
    Executor(ExecutorError),
    NullBlock,
    NullInvoke,
    NullDescriptor,
    TooManyArgs(usize),
    BadStack(u64),
}

impl fmt::Display for BlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Executor(e) => write!(f, "guest execution: {e}"),
            Self::NullBlock => write!(f, "block address is 0"),
            Self::NullInvoke => write!(f, "block invoke function is 0"),
            Self::NullDescriptor => write!(f, "block descriptor is 0"),
            Self::TooManyArgs(n) => write!(f, "block called with {n} arguments, at most 7"),
            Self::BadStack(sp) => write!(f, "block stack pointer 0x{sp:x} is misaligned"),
        }
    }
}

impl std::error::Error for BlockError {}

impl From<ExecutorError> for BlockError {
    fn from(e: ExecutorError) -> Self {
        Self::Executor(e)
    }
}

/// One parsed block literal, as the host reads it out of guest
/// memory. `captured` is the address just past the fixed part,
/// where captured variables live.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockLiteral {
    pub isa: u64,
    pub flags: u32,
    pub invoke: u64,
    pub descriptor: u64,
    pub captured: u64,
}

impl BlockLiteral {
    /// Read a literal at host address `addr`. Returns `None`
    /// for a null address.
    pub fn parse(addr: u64) -> Option<Self> {
        if addr == 0 {
            return None;
        }
        unsafe {
            let isa = std::ptr::read_unaligned(addr as *const u64);
            let flags = std::ptr::read_unaligned((addr + 8) as *const u32);
            let invoke = std::ptr::read_unaligned((addr + 16) as *const u64);
            let descriptor = std::ptr::read_unaligned((addr + 24) as *const u64);
            Some(Self {
                isa,
                flags,
                invoke,
                descriptor,
                captured: addr + BLOCK_LITERAL_SIZE as u64,
            })
        }
    }

    /// True when the block is a global block: no captures, and
    /// the invoke function is the whole story.
    pub fn is_global(&self) -> bool {
        self.flags & BLOCK_IS_GLOBAL != 0
    }

    pub fn has_copy_dispose(&self) -> bool {
        self.flags & BLOCK_HAS_COPY_DISPOSE != 0
    }

    pub fn has_signature(&self) -> bool {
        self.flags & BLOCK_HAS_SIGNATURE != 0
    }

    pub fn has_stret(&self) -> bool {
        self.flags & BLOCK_HAS_STRET != 0
    }
}

/// One parsed block descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockDescriptor {
    pub reserved: u64,
    pub size: u64,
}

impl BlockDescriptor {
    /// Read a descriptor at host address `addr`. Returns `None`
    /// for a null address.
    pub fn parse(addr: u64) -> Option<Self> {
        if addr == 0 {
            return None;
        }
        unsafe {
            Some(Self {
                reserved: std::ptr::read_unaligned(addr as *const u64),
                size: std::ptr::read_unaligned((addr + 8) as *const u64),
            })
        }
    }
}

/// Invoke a guest block: enter its `invoke` function with the
/// block address in x0 and `args` in x1-x7, on a fresh stack
/// top, and return the guest x0. At most 7 arguments fit after
/// the block pointer; more is an error. The invoke function
/// must return with a plain `ret`; it may call back into the
/// HLE through the msgSend bridge, but it may not itself be a
/// block that needs copy/dispose handling on the host side.
pub fn invoke_block(block: u64, args: &[u64], stack_top: u64) -> Result<u64, BlockError> {
    let literal = BlockLiteral::parse(block).ok_or(BlockError::NullBlock)?;
    if literal.invoke == 0 {
        return Err(BlockError::NullInvoke);
    }
    if args.len() > 7 {
        return Err(BlockError::TooManyArgs(args.len()));
    }
    if stack_top % 16 != 0 {
        return Err(BlockError::BadStack(stack_top));
    }
    let mut state = GuestState {
        regs: [0; 31],
        sp: stack_top,
        pc: literal.invoke,
        tpidrro_el0: 0,
        vregs: [0; 8],
    };
    state.set_x(0, block);
    for (i, arg) in args.iter().enumerate() {
        state.set_x(1 + i, *arg);
    }
    Ok(enter_guest(&mut state)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_block(data: &mut [u8], invoke: u64, descriptor: u64, flags: u32) {
        data[0..8].copy_from_slice(&0xdead_beefu64.to_le_bytes()); // isa
        data[8..12].copy_from_slice(&flags.to_le_bytes());
        data[16..24].copy_from_slice(&invoke.to_le_bytes());
        data[24..32].copy_from_slice(&descriptor.to_le_bytes());
    }

    #[test]
    fn literal_and_descriptor_parse() {
        let mut data = vec![0u8; 64];
        write_block(
            &mut data,
            0x1234,
            0x5678,
            BLOCK_IS_GLOBAL | BLOCK_HAS_SIGNATURE,
        );
        data[40..48].copy_from_slice(&0u64.to_le_bytes()); // reserved
        data[48..56].copy_from_slice(&40u64.to_le_bytes()); // size
        let base = data.as_ptr() as u64;
        let literal = BlockLiteral::parse(base).unwrap();
        assert_eq!(literal.invoke, 0x1234);
        assert_eq!(literal.descriptor, 0x5678);
        assert_eq!(literal.captured, base + 40);
        assert!(literal.is_global());
        assert!(literal.has_signature());
        assert!(!literal.has_copy_dispose());
        assert!(!literal.has_stret());
        let desc = BlockDescriptor::parse(base + 40).unwrap();
        assert_eq!(desc.size, 40);
        assert_eq!(BlockLiteral::parse(0), None);
        assert_eq!(BlockDescriptor::parse(0), None);
    }

    #[test]
    fn invoke_rejects_null_and_too_many_args() {
        let mut data = vec![0u8; 64];
        write_block(&mut data, 0, 0, BLOCK_IS_GLOBAL);
        let base = data.as_ptr() as u64;
        // A null invoke fails before any guest code runs, on any host.
        assert!(matches!(
            invoke_block(base, &[], 0x1000),
            Err(BlockError::NullInvoke)
        ));
        assert!(matches!(
            invoke_block(0, &[], 0x1000),
            Err(BlockError::NullBlock)
        ));
        write_block(&mut data, 0x1234, 0, BLOCK_IS_GLOBAL);
        assert!(matches!(
            invoke_block(base, &[0; 8], 0x1000),
            Err(BlockError::TooManyArgs(8))
        ));
        assert!(matches!(
            invoke_block(base, &[], 0x1001),
            Err(BlockError::BadStack(_))
        ));
    }
}

/// Guest execution proof. AArch64 only: the trampoline is
/// compiled out on x86_64. A guest block whose invoke function
/// adds its two arguments returns 42, and a zero-argument block
/// returning a constant does the same.
#[cfg(all(test, target_arch = "aarch64"))]
mod integration {
    use super::*;
    use guest_memory::{RealMapping, PROT_READ, PROT_WRITE};

    /// Write a block literal plus descriptor into a data
    /// mapping and return the block's guest address.
    fn make_block(
        data: &mut RealMapping,
        invoke: u64,
        flags: u32,
    ) -> u64 {
        let base = data.as_ptr() as u64;
        let slice = data.as_mut_slice();
        slice[0..8].copy_from_slice(&0u64.to_le_bytes()); // isa
        slice[8..12].copy_from_slice(&flags.to_le_bytes());
        slice[16..24].copy_from_slice(&invoke.to_le_bytes());
        slice[24..32].copy_from_slice(&(base + 64).to_le_bytes()); // descriptor
        slice[64..72].copy_from_slice(&0u64.to_le_bytes()); // reserved
        slice[72..80].copy_from_slice(&40u64.to_le_bytes()); // size
        base
    }

    fn real_stack() -> (RealMapping, u64) {
        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        (stack, top)
    }

    #[test]
    fn block_adds_two_numbers_and_returns_42() {
        // add x0, x1, x2; ret. The block address arrives in x0
        // and the caller's arguments in x1 and x2, so the invoke
        // adds the two arguments and returns 42.
        let code: [u8; 8] = [0x20, 0x00, 0x02, 0x8b, 0xc0, 0x03, 0x5f, 0xd6];
        let exec = RealMapping::new_exec(&code).unwrap();
        let invoke = exec.as_ptr() as u64;
        let mut data =
            RealMapping::new_with_prot(&[0u8; 4096], PROT_READ | PROT_WRITE).unwrap();
        let block = make_block(&mut data, invoke, BLOCK_IS_GLOBAL);
        let (stack, top) = real_stack();
        // invoke(block, 40, 2): x1 = 40, x2 = 2, x0 = block.
        let ret = invoke_block(block, &[40, 2], top).unwrap();
        assert_eq!(ret, 42);
        drop(stack);
        drop(data);
        drop(exec);
    }

    #[test]
    fn block_returning_a_constant_returns_42() {
        // mov x0, #42; ret. The invoke ignores the block and its
        // arguments entirely.
        let code: [u8; 8] = [0x40, 0x05, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6];
        let exec = RealMapping::new_exec(&code).unwrap();
        let invoke = exec.as_ptr() as u64;
        let mut data =
            RealMapping::new_with_prot(&[0u8; 4096], PROT_READ | PROT_WRITE).unwrap();
        let block = make_block(&mut data, invoke, 0);
        let literal = BlockLiteral::parse(block).unwrap();
        assert!(!literal.is_global());
        let (stack, top) = real_stack();
        let ret = invoke_block(block, &[], top).unwrap();
        assert_eq!(ret, 42);
        drop(stack);
        drop(data);
        drop(exec);
    }
}
