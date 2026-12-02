//! Guest memory round 3 (Milestone 76): mapping coalescing
//! under protection changes, shared-file coherence across two
//! mappings, heap fragmentation metrics, and guard-page fault
//! classification.
//!
//! `protect_subrange` splits mappings so a subrange can carry
//! different protections, which leaves the mapping list
//! fragmented with adjacent pieces that often end up equal
//! again. `coalesce_mappings3` folds adjacent mappings with
//! the same protection and name back into one, the way a
//! kernel's VMA merge keeps the list short, and
//! `protect_and_coalesce3` pairs the two operations. File
//! mappings copy file bytes into backing at map time, so two
//! shared views of one file cohere only at a sync point:
//! `SharedViews3` makes that point explicit, flushing the
//! first view through the file into the second, while a
//! private view's writes stay invisible until its own
//! `msync`. Fault classification names what a faulting access
//! hit: a guard page, a protection wall, the null page, a
//! stack-growth candidate, or nothing at all.

use std::cell::RefCell;
use std::rc::Rc;

use crate::round2::HeapArena;
use crate::{
    GuestAddr, GuestMemory, MemoryError, PAGE_SIZE, PROT_EXEC, PROT_NONE, PROT_READ, PROT_WRITE,
    STACK_SIZE,
};

/// Outcome of one coalescing pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoalesceReport3 {
    pub before: usize,
    pub after: usize,
    pub merges: usize,
}

/// Fold every run of adjacent mappings that share protection
/// and name into a single mapping. Adjacency is by address:
/// a mapping merges with the next when it ends exactly where
/// the next begins. The pass repeats until nothing merges,
/// so a run of three folds into one.
pub fn coalesce_mappings3(memory: &mut GuestMemory) -> CoalesceReport3 {
    let before = memory.mappings().len();
    let mut merges = 0;
    loop {
        let target = {
            let mappings = memory.mappings();
            let mut found = None;
            for pair in mappings.windows(2) {
                let (a, b) = (&pair[0], &pair[1]);
                if a.addr.0.saturating_add(a.size) == b.addr.0
                    && a.prot == b.prot
                    && a.name == b.name
                {
                    found = Some(a.addr.0);
                    break;
                }
            }
            found
        };
        let Some(addr) = target else {
            break;
        };
        match memory.merge_mappings(addr) {
            Ok(_) => merges += 1,
            Err(_) => break,
        }
    }
    CoalesceReport3 {
        before,
        after: memory.mappings().len(),
        merges,
    }
}

/// Change protections on a subrange, then coalesce whatever
/// the change made mergeable. Protecting a range back to its
/// neighbors' protection returns the mapping list to one
/// piece instead of three.
pub fn protect_and_coalesce3(
    memory: &mut GuestMemory,
    addr: u64,
    size: u64,
    prot: u32,
) -> Result<CoalesceReport3, MemoryError> {
    memory.protect_subrange(addr, size, prot)?;
    Ok(coalesce_mappings3(memory))
}

/// Two shared views and one private view of the same file
/// bytes. A write through the first shared view becomes
/// visible in the second at the sync point `write_first`
/// performs (flush to the file, then refresh the second
/// view). A write through the private view changes only its
/// own backing until `sync_private` flushes it.
pub struct SharedViews3 {
    file: Rc<RefCell<Vec<u8>>>,
    first: GuestAddr,
    second: GuestAddr,
    private: GuestAddr,
    len: u64,
}

impl SharedViews3 {
    /// Map `len` bytes of `file` at `base` (shared), at the
    /// next slot above it (shared), and at the slot above
    /// that (private), each slot page-aligned and clear of
    /// the others.
    pub fn map(
        memory: &mut GuestMemory,
        file: Rc<RefCell<Vec<u8>>>,
        len: u64,
        base: u64,
    ) -> Result<SharedViews3, MemoryError> {
        let slot = len
            .checked_add(PAGE_SIZE - 1)
            .map(|v| v & !(PAGE_SIZE - 1))
            .unwrap_or(0)
            .saturating_add(PAGE_SIZE);
        let first = memory.map_file(
            base,
            file.clone(),
            0,
            len,
            PROT_READ | PROT_WRITE,
            "shared-a",
            true,
        )?;
        let second = memory.map_file(
            base.saturating_add(slot),
            file.clone(),
            0,
            len,
            PROT_READ | PROT_WRITE,
            "shared-b",
            true,
        )?;
        let private = memory.map_file(
            base.saturating_add(slot.saturating_mul(2)),
            file.clone(),
            0,
            len,
            PROT_READ | PROT_WRITE,
            "private",
            false,
        )?;
        Ok(SharedViews3 {
            file,
            first,
            second,
            private,
            len,
        })
    }

    pub fn first_addr(&self) -> u64 {
        self.first.0
    }

    pub fn second_addr(&self) -> u64 {
        self.second.0
    }

    pub fn private_addr(&self) -> u64 {
        self.private.0
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    fn refresh_second(&self, memory: &mut GuestMemory) -> Result<(), MemoryError> {
        let bytes: Vec<u8> = self.file.borrow()[..self.len as usize].to_vec();
        memory.write_bytes(self.second.0, &bytes)
    }

    /// Write through the first shared view and sync: the
    /// bytes land in the file and the second view reads them.
    pub fn write_first(
        &self,
        memory: &mut GuestMemory,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), MemoryError> {
        memory.write_bytes(self.first.0 + offset, bytes)?;
        memory.msync(self.first.0, self.len)?;
        self.refresh_second(memory)
    }

    pub fn read_second(
        &self,
        memory: &GuestMemory,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>, MemoryError> {
        memory.read_bytes(self.second.0 + offset, len)
    }

    pub fn read_private(
        &self,
        memory: &GuestMemory,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>, MemoryError> {
        memory.read_bytes(self.private.0 + offset, len)
    }

    /// Write through the private view only. Neither the file
    /// nor the second view changes.
    pub fn write_private(
        &self,
        memory: &mut GuestMemory,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), MemoryError> {
        memory.write_bytes(self.private.0 + offset, bytes)
    }

    /// Flush the private view to the file and refresh the
    /// second view, making the private writes visible.
    pub fn sync_private(&self, memory: &mut GuestMemory) -> Result<(), MemoryError> {
        memory.msync(self.private.0, self.len)?;
        self.refresh_second(memory)
    }

    pub fn file_bytes(&self) -> Vec<u8> {
        self.file.borrow().clone()
    }
}

/// Heap fragmentation accounting over a `HeapArena`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fragmentation3 {
    pub live_bytes: u64,
    pub free_bytes: u64,
    pub largest_free_block: u64,
    pub free_blocks: usize,
    pub live_blocks: usize,
    /// 0.0 when all free space is one block, approaching 1.0
    /// as free space shatters into pieces too small to use.
    pub fragmentation: f64,
    /// Live bytes over total arena bytes.
    pub utilization: f64,
}

pub fn fragmentation3(arena: &HeapArena) -> Fragmentation3 {
    let mut live_bytes = 0u64;
    let mut free_bytes = 0u64;
    let mut largest_free_block = 0u64;
    let mut free_blocks = 0usize;
    let mut live_blocks = 0usize;
    for &(_, size, live) in arena.blocks() {
        if live {
            live_bytes += size;
            live_blocks += 1;
        } else {
            free_bytes += size;
            free_blocks += 1;
            largest_free_block = largest_free_block.max(size);
        }
    }
    let total = live_bytes + free_bytes;
    Fragmentation3 {
        live_bytes,
        free_bytes,
        largest_free_block,
        free_blocks,
        live_blocks,
        fragmentation: if free_bytes == 0 {
            0.0
        } else {
            1.0 - largest_free_block as f64 / free_bytes as f64
        },
        utilization: if total == 0 {
            0.0
        } else {
            live_bytes as f64 / total as f64
        },
    }
}

/// The largest allocation the arena can serve from existing
/// free blocks without growing.
pub fn largest_allocatable3(arena: &HeapArena) -> u64 {
    fragmentation3(arena).largest_free_block
}

/// What a faulting access was trying to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access3 {
    Read,
    Write,
    Execute,
}

impl Access3 {
    fn prot_bit(self) -> u32 {
        match self {
            Access3::Read => PROT_READ,
            Access3::Write => PROT_WRITE,
            Access3::Execute => PROT_EXEC,
        }
    }
}

/// What a faulting access hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultClass3 {
    /// The access is allowed; no fault.
    Ok,
    /// Address zero's page: a null dereference.
    NullPage,
    /// A `PROT_NONE` reservation: a guard page.
    GuardPage,
    /// Mapped, but the protection bits refuse this access.
    ProtectionViolation { prot: u32 },
    /// Unmapped, but where a growing stack would extend:
    /// inside the stack's growth range or one page below a
    /// mapping.
    StackGrowthCandidate,
    /// Nothing there.
    NotMapped,
}

/// Classify one access against the current mappings.
pub fn classify_fault3(memory: &GuestMemory, addr: u64, access: Access3) -> FaultClass3 {
    if addr < PAGE_SIZE {
        return FaultClass3::NullPage;
    }
    if let Some(mapping) = memory.find_mapping(addr) {
        if mapping.prot == PROT_NONE {
            return FaultClass3::GuardPage;
        }
        if mapping.prot & access.prot_bit() != 0 {
            return FaultClass3::Ok;
        }
        return FaultClass3::ProtectionViolation { prot: mapping.prot };
    }
    if let Some(base) = memory.stack_base() {
        if addr < base && addr >= base.saturating_sub(STACK_SIZE) {
            return FaultClass3::StackGrowthCandidate;
        }
    }
    let one_page_below = memory
        .mappings()
        .iter()
        .any(|m| addr < m.addr.0 && addr >= m.addr.0.saturating_sub(PAGE_SIZE));
    if one_page_below {
        return FaultClass3::StackGrowthCandidate;
    }
    FaultClass3::NotMapped
}

/// Fault counts over a batch of accesses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FaultReport3 {
    pub ok: usize,
    pub null_page: usize,
    pub guard_page: usize,
    pub protection: usize,
    pub growth: usize,
    pub not_mapped: usize,
}

impl FaultReport3 {
    pub fn total(&self) -> usize {
        self.ok + self.null_page + self.guard_page + self.protection + self.growth + self.not_mapped
    }

    pub fn faults(&self) -> usize {
        self.total() - self.ok
    }
}

pub fn fault_report3(memory: &GuestMemory, accesses: &[(u64, Access3)]) -> FaultReport3 {
    let mut report = FaultReport3::default();
    for &(addr, access) in accesses {
        match classify_fault3(memory, addr, access) {
            FaultClass3::Ok => report.ok += 1,
            FaultClass3::NullPage => report.null_page += 1,
            FaultClass3::GuardPage => report.guard_page += 1,
            FaultClass3::ProtectionViolation { .. } => report.protection += 1,
            FaultClass3::StackGrowthCandidate => report.growth += 1,
            FaultClass3::NotMapped => report.not_mapped += 1,
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesce_folds_adjacent_equal_mappings() {
        let mut memory = GuestMemory::new();
        let base = 0x1000_0000u64;
        for i in 0..3u64 {
            memory
                .map(base + i * PAGE_SIZE, PAGE_SIZE, PROT_READ | PROT_WRITE, "heap")
                .unwrap();
        }
        // A different name and a gap break the run.
        memory
            .map(base + 3 * PAGE_SIZE, PAGE_SIZE, PROT_READ | PROT_WRITE, "other")
            .unwrap();
        memory
            .map(base + 5 * PAGE_SIZE, PAGE_SIZE, PROT_READ | PROT_WRITE, "heap")
            .unwrap();
        let report = coalesce_mappings3(&mut memory);
        assert_eq!(report.before, 5);
        assert_eq!(report.merges, 2);
        assert_eq!(report.after, 3);
        let folded = memory.find_mapping(base).unwrap();
        assert_eq!(folded.size, 3 * PAGE_SIZE);
        // Coalescing again is a no-op.
        assert_eq!(coalesce_mappings3(&mut memory).merges, 0);
    }

    #[test]
    fn protect_and_coalesce_restores_one_mapping() {
        let mut memory = GuestMemory::new();
        let base = 0x2000_0000u64;
        memory
            .map(base, 4 * PAGE_SIZE, PROT_READ | PROT_WRITE, "data")
            .unwrap();
        // Make the middle read-only: three mappings.
        let report =
            protect_and_coalesce3(&mut memory, base + PAGE_SIZE, 2 * PAGE_SIZE, PROT_READ)
                .unwrap();
        assert_eq!(report.after, 3);
        assert_eq!(
            memory.find_mapping(base + PAGE_SIZE).unwrap().prot,
            PROT_READ
        );
        // Restore write access: the three pieces fold back.
        let report = protect_and_coalesce3(
            &mut memory,
            base + PAGE_SIZE,
            2 * PAGE_SIZE,
            PROT_READ | PROT_WRITE,
        )
        .unwrap();
        assert_eq!(report.merges, 2);
        assert_eq!(report.after, 1);
        assert_eq!(memory.find_mapping(base).unwrap().size, 4 * PAGE_SIZE);
    }

    #[test]
    fn shared_views_cohere_at_sync_point() {
        let mut memory = GuestMemory::new();
        let file = Rc::new(RefCell::new(vec![0u8; 64]));
        let views = SharedViews3::map(&mut memory, file, 64, 0x3000_0000).unwrap();
        views.write_first(&mut memory, 0, b"hello").unwrap();
        assert_eq!(views.read_second(&memory, 0, 5).unwrap(), b"hello");
        assert_eq!(&views.file_bytes()[..5], b"hello");
        // A private write is invisible to the file and the
        // second view until synced.
        views.write_private(&mut memory, 0, b"secret").unwrap();
        assert_eq!(views.read_private(&memory, 0, 6).unwrap(), b"secret");
        assert_eq!(&views.file_bytes()[..6], b"hello\0");
        assert_eq!(views.read_second(&memory, 0, 5).unwrap(), b"hello");
        views.sync_private(&mut memory).unwrap();
        assert_eq!(&views.file_bytes()[..6], b"secret");
        assert_eq!(views.read_second(&memory, 0, 6).unwrap(), b"secret");
    }

    #[test]
    fn fragmentation_metrics_track_shattered_free_space() {
        let mut memory = GuestMemory::new();
        let mut arena = HeapArena::new();
        let a = arena.alloc(&mut memory, 64).unwrap();
        let b = arena.alloc(&mut memory, 128).unwrap();
        let c = arena.alloc(&mut memory, 64).unwrap();
        let d = arena.alloc(&mut memory, 256).unwrap();
        arena.free(a).unwrap();
        arena.free(c).unwrap();
        let frag = fragmentation3(&arena);
        assert_eq!(frag.live_bytes, 128 + 256);
        assert_eq!(frag.free_bytes, 128);
        assert_eq!(frag.largest_free_block, 64);
        assert_eq!(frag.free_blocks, 2);
        assert_eq!(frag.live_blocks, 2);
        assert_eq!(frag.fragmentation, 0.5);
        assert_eq!(frag.utilization, 384.0 / 512.0);
        assert_eq!(largest_allocatable3(&arena), 64);
        // Freeing b coalesces all three holes into one.
        arena.free(b).unwrap();
        let frag = fragmentation3(&arena);
        assert_eq!(frag.free_blocks, 1);
        assert_eq!(frag.fragmentation, 0.0);
        assert_eq!(frag.largest_free_block, 256);
        arena.free(d).unwrap();
        let frag = fragmentation3(&arena);
        assert_eq!(frag.live_bytes, 0);
        assert_eq!(frag.utilization, 0.0);
    }

    #[test]
    fn fault_classification_names_each_case() {
        let mut memory = GuestMemory::new();
        let (stack_base, _) = memory.alloc_stack(64 * 1024).unwrap();
        let code = 0x4000_0000u64;
        memory.map(code, PAGE_SIZE, PROT_READ | PROT_EXEC, "text").unwrap();
        let data = 0x4001_0000u64;
        memory.map(data, PAGE_SIZE, PROT_READ, "rodata").unwrap();

        assert_eq!(
            classify_fault3(&memory, 0x10, Access3::Read),
            FaultClass3::NullPage
        );
        assert_eq!(
            classify_fault3(&memory, code, Access3::Execute),
            FaultClass3::Ok
        );
        assert_eq!(
            classify_fault3(&memory, code, Access3::Write),
            FaultClass3::ProtectionViolation {
                prot: PROT_READ | PROT_EXEC
            }
        );
        assert_eq!(
            classify_fault3(&memory, data, Access3::Write),
            FaultClass3::ProtectionViolation { prot: PROT_READ }
        );
        // The guard page alloc_stack reserved below the stack.
        assert_eq!(
            classify_fault3(&memory, stack_base - PAGE_SIZE + 8, Access3::Write),
            FaultClass3::GuardPage
        );
        // Below the guard, inside the stack growth range.
        assert_eq!(
            classify_fault3(&memory, stack_base - 4 * PAGE_SIZE, Access3::Write),
            FaultClass3::StackGrowthCandidate
        );
        // Far below the stack: nothing there.
        assert_eq!(
            classify_fault3(&memory, stack_base - STACK_SIZE - PAGE_SIZE, Access3::Read),
            FaultClass3::NotMapped
        );
        // The stack itself is writable.
        assert_eq!(
            classify_fault3(&memory, stack_base + 16, Access3::Write),
            FaultClass3::Ok
        );
    }

    #[test]
    fn fault_report_counts_a_batch() {
        let mut memory = GuestMemory::new();
        let base = 0x5000_0000u64;
        memory
            .map(base, PAGE_SIZE, PROT_READ | PROT_WRITE, "heap")
            .unwrap();
        memory.reserve_guard(base + PAGE_SIZE).unwrap();
        let accesses = [
            (base, Access3::Read),
            (base, Access3::Execute),
            (0, Access3::Write),
            (base + PAGE_SIZE, Access3::Read),
            (base - PAGE_SIZE, Access3::Write),
            (0x6000_0000, Access3::Read),
        ];
        let report = fault_report3(&memory, &accesses);
        assert_eq!(report.ok, 1);
        assert_eq!(report.protection, 1);
        assert_eq!(report.null_page, 1);
        assert_eq!(report.guard_page, 1);
        assert_eq!(report.growth, 1);
        assert_eq!(report.not_mapped, 1);
        assert_eq!(report.total(), 6);
        assert_eq!(report.faults(), 5);
    }
}
