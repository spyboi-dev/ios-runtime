//! Guest-memory round 11 (Milestone 108):
//! `StackAllocator11`, thread-stack placement
//! with guard pages (page-rounded sizes clamped
//! to a range, first-fit placement from the top
//! of the stack region, guard-hit classification);
//! `ProtectTransition11`, protection-transition
//! legality (W^X always, max-protection caps,
//! JIT write/execute toggling under entitlement,
//! stacks never executable); and `Compressor11`,
//! the page-compression pool (cold pages compress
//! into a capped pool, overflow evicts the
//! coldest compressed pages to swap, thrash
//! detection over compress/decompress cycles).

// ---------------------------------------------------------------------
// Stack allocation with guard pages
// ---------------------------------------------------------------------

/// One allocated thread stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackAlloc11 {
    pub id: u32,
    /// First usable byte (above the guard).
    pub base: u64,
    /// One past the last usable byte; the stack
    /// grows down from here.
    pub top: u64,
    pub guard_base: u64,
    pub guard_top: u64,
    /// Initial stack pointer: 16-byte aligned,
    /// below the top.
    pub initial_sp: u64,
}

/// What an address falls in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackAccess11 {
    InStack { id: u32, offset_from_top: u64 },
    /// Inside a guard region: a stack overflow.
    InGuard { id: u32 },
    Unmapped,
}

/// Why a stack allocation was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StackError11 {
    /// No free run fits the stack plus its guard.
    NoRoom { largest_run: u64, needed: u64 },
}

/// Places thread stacks in a region with guard
/// pages below each stack. Sizes round up to
/// whole pages and clamp to [min, max]; placement
/// is first-fit from the top of the region down,
/// skipping occupied ranges (existing mappings
/// and other stacks with their guards). Freed
/// slots are reused by the same first-fit.
#[derive(Debug)]
pub struct StackAllocator11 {
    region_base: u64,
    region_top: u64,
    page_size: u64,
    min_stack: u64,
    max_stack: u64,
    occupied: Vec<(u64, u64)>,
    stacks: Vec<StackAlloc11>,
    next_id: u32,
}

impl StackAllocator11 {
    pub fn new11(
        region_base: u64,
        region_top: u64,
        page_size: u64,
        min_stack: u64,
        max_stack: u64,
    ) -> Self {
        StackAllocator11 {
            region_base,
            region_top,
            page_size,
            min_stack,
            max_stack,
            occupied: Vec::new(),
            stacks: Vec::new(),
            next_id: 1,
        }
    }

    /// Marks an existing mapping the allocator
    /// must avoid.
    pub fn reserve11(&mut self, base: u64, top: u64) {
        self.occupied.push((base, top));
    }

    fn round_up11(&self, size: u64) -> u64 {
        size.div_ceil(self.page_size) * self.page_size
    }

    fn blockers11(&self) -> Vec<(u64, u64)> {
        let mut blockers = self.occupied.clone();
        for stack in &self.stacks {
            blockers.push((stack.guard_base, stack.top));
        }
        blockers.sort_unstable();
        blockers
    }

    /// Free runs inside the region, top first.
    fn free_runs11(&self) -> Vec<(u64, u64)> {
        let mut runs = Vec::new();
        let mut cursor = self.region_top;
        for (base, top) in self.blockers11().into_iter().rev() {
            if top < cursor {
                runs.push((top, cursor));
            }
            cursor = cursor.min(base);
            if cursor <= self.region_base {
                break;
            }
        }
        if cursor > self.region_base {
            runs.push((self.region_base, cursor));
        }
        runs
    }

    pub fn largest_free_run11(&self) -> u64 {
        self.free_runs11()
            .iter()
            .map(|(base, top)| top - base)
            .max()
            .unwrap_or(0)
    }

    /// Allocates a stack of at least `size` bytes
    /// with `guard_pages` guard pages below it.
    pub fn allocate11(
        &mut self,
        size: u64,
        guard_pages: u64,
    ) -> Result<StackAlloc11, StackError11> {
        let stack_size = self.round_up11(size.clamp(self.min_stack, self.max_stack));
        let guard_size = guard_pages * self.page_size;
        let needed = stack_size + guard_size;
        for (run_base, run_top) in self.free_runs11() {
            if run_top - run_base >= needed {
                let top = run_top;
                let base = top - stack_size;
                let guard_top = base;
                let guard_base = base - guard_size;
                let _ = run_base;
                let alloc = StackAlloc11 {
                    id: self.next_id,
                    base,
                    top,
                    guard_base,
                    guard_top,
                    initial_sp: (top - 16) & !15,
                };
                self.next_id += 1;
                self.stacks.push(alloc);
                return Ok(alloc);
            }
        }
        Err(StackError11::NoRoom {
            largest_run: self.largest_free_run11(),
            needed,
        })
    }

    pub fn free11(&mut self, id: u32) -> bool {
        let before = self.stacks.len();
        self.stacks.retain(|s| s.id != id);
        self.stacks.len() != before
    }

    pub fn classify11(&self, address: u64) -> StackAccess11 {
        for stack in &self.stacks {
            if address >= stack.base && address < stack.top {
                return StackAccess11::InStack {
                    id: stack.id,
                    offset_from_top: stack.top - address,
                };
            }
            if address >= stack.guard_base && address < stack.guard_top {
                return StackAccess11::InGuard { id: stack.id };
            }
        }
        StackAccess11::Unmapped
    }

    pub fn stack_count11(&self) -> usize {
        self.stacks.len()
    }
}

// ---------------------------------------------------------------------
// Protection transitions
// ---------------------------------------------------------------------

/// Protection bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prot11 {
    pub read: bool,
    pub write: bool,
    pub exec: bool,
}

impl Prot11 {
    pub const NONE: Prot11 = Prot11 {
        read: false,
        write: false,
        exec: false,
    };
    pub const READ: Prot11 = Prot11 {
        read: true,
        write: false,
        exec: false,
    };
    pub const READ_WRITE: Prot11 = Prot11 {
        read: true,
        write: true,
        exec: false,
    };
    pub const READ_EXEC: Prot11 = Prot11 {
        read: true,
        write: false,
        exec: true,
    };

    fn subset_of11(&self, max: Prot11) -> bool {
        (!self.read || max.read) && (!self.write || max.write) && (!self.exec || max.exec)
    }
}

/// What a region holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionKind11 {
    Code,
    Data,
    Jit,
    Stack,
    Heap,
    File,
}

/// A memory region whose protections change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtRegion11 {
    pub kind: RegionKind11,
    pub current: Prot11,
    pub max: Prot11,
    pub jit_entitled: bool,
    pub transitions: u64,
    pub jit_toggles: u64,
}

/// Why a protection transition was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectError11 {
    /// Writable and executable together, always
    /// refused.
    WriteExec,
    /// The request exceeds the region's maximum
    /// protection.
    ExceedsMax,
    /// A stack region may never be executable.
    StackExec,
    /// Code becoming writable (or a JIT toggle)
    /// without the JIT entitlement.
    JitNotEntitled,
}

impl ProtRegion11 {
    pub fn new11(kind: RegionKind11, current: Prot11, max: Prot11, jit_entitled: bool) -> Self {
        ProtRegion11 {
            kind,
            current,
            max,
            jit_entitled,
            transitions: 0,
            jit_toggles: 0,
        }
    }

    /// Validates and applies a protection change.
    /// Rules, in order: W+X is refused outright;
    /// the new protection must fit the maximum; a
    /// stack never becomes executable; code (and
    /// JIT regions) becoming writable needs the
    /// JIT entitlement, as does executable code
    /// losing execute to gain write.
    pub fn transition11(&mut self, new: Prot11) -> Result<(), ProtectError11> {
        if new.write && new.exec {
            return Err(ProtectError11::WriteExec);
        }
        if !new.subset_of11(self.max) {
            return Err(ProtectError11::ExceedsMax);
        }
        if self.kind == RegionKind11::Stack && new.exec {
            return Err(ProtectError11::StackExec);
        }
        let gains_write = new.write && !self.current.write;
        if gains_write
            && matches!(self.kind, RegionKind11::Code | RegionKind11::Jit)
            && !self.jit_entitled
        {
            return Err(ProtectError11::JitNotEntitled);
        }
        self.current = new;
        self.transitions += 1;
        Ok(())
    }

    /// Flips a JIT region between writable and
    /// executable (the MAP_JIT toggle). Only
    /// entitled JIT regions toggle; the toggle
    /// never passes through W+X.
    pub fn toggle_jit11(&mut self) -> Result<Prot11, ProtectError11> {
        if self.kind != RegionKind11::Jit || !self.jit_entitled {
            return Err(ProtectError11::JitNotEntitled);
        }
        let new = if self.current.exec {
            Prot11::READ_WRITE
        } else {
            Prot11::READ_EXEC
        };
        self.transition11(new)?;
        self.jit_toggles += 1;
        Ok(self.current)
    }
}

// ---------------------------------------------------------------------
// Page compression pool
// ---------------------------------------------------------------------

/// Where a page lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageState11 {
    Resident,
    Compressed,
    Swapped,
}

/// One compressible page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompPage11 {
    pub id: u64,
    /// Bytes the page occupies compressed.
    pub compressed_size: u64,
    pub state: PageState11,
    pub last_access: u64,
    pub cycles: u64,
}

/// What compressing a page did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompressOutcome11 {
    Compressed,
    /// The page does not compress below a page;
    /// it went straight to swap.
    SwappedIncompressible,
    /// Pool space was freed by evicting colder
    /// compressed pages to swap.
    CompressedAfterEviction { evicted: usize },
    AlreadyCompressed,
}

/// The page-compression pool: cold resident
/// pages compress into a capped pool; when the
/// pool is full the coldest compressed pages
/// swap out to make room. Faulting a compressed
/// or swapped page brings it back. Pages cycling
/// repeatedly are flagged as thrashing.
#[derive(Debug)]
pub struct Compressor11 {
    page_size: u64,
    pool_cap: u64,
    pool_used: u64,
    pages: Vec<CompPage11>,
    compressions: u64,
    decompressions: u64,
    evictions: u64,
    swap_ins: u64,
}

impl Compressor11 {
    pub fn new11(page_size: u64, pool_cap: u64) -> Self {
        Compressor11 {
            page_size,
            pool_cap,
            pool_used: 0,
            pages: Vec::new(),
            compressions: 0,
            decompressions: 0,
            evictions: 0,
            swap_ins: 0,
        }
    }

    pub fn add_page11(&mut self, id: u64, compressed_size: u64, now: u64) {
        if self.pages.iter().any(|p| p.id == id) {
            return;
        }
        self.pages.push(CompPage11 {
            id,
            compressed_size,
            state: PageState11::Resident,
            last_access: now,
            cycles: 0,
        });
    }

    pub fn state11(&self, id: u64) -> Option<PageState11> {
        self.pages.iter().find(|p| p.id == id).map(|p| p.state)
    }

    pub fn pool_used11(&self) -> u64 {
        self.pool_used
    }

    pub fn pool_free11(&self) -> u64 {
        self.pool_cap.saturating_sub(self.pool_used)
    }

    pub fn resident_bytes11(&self) -> u64 {
        self.pages
            .iter()
            .filter(|p| p.state == PageState11::Resident)
            .count() as u64
            * self.page_size
    }

    pub fn swap_bytes11(&self) -> u64 {
        self.pages
            .iter()
            .filter(|p| p.state == PageState11::Swapped)
            .count() as u64
            * self.page_size
    }

    pub fn compressions11(&self) -> u64 {
        self.compressions
    }

    pub fn decompressions11(&self) -> u64 {
        self.decompressions
    }

    pub fn evictions11(&self) -> u64 {
        self.evictions
    }

    fn page_mut11(&mut self, id: u64) -> Option<&mut CompPage11> {
        self.pages.iter_mut().find(|p| p.id == id)
    }

    /// Compresses one resident page. Incompressible
    /// pages (compressed size at least a page) go
    /// straight to swap. When the pool cannot fit
    /// the page, the coldest compressed pages swap
    /// out first.
    pub fn compress11(&mut self, id: u64, now: u64) -> Option<CompressOutcome11> {
        let page_size = self.page_size;
        let page = self.page_mut11(id)?;
        match page.state {
            PageState11::Compressed => return Some(CompressOutcome11::AlreadyCompressed),
            PageState11::Swapped => return Some(CompressOutcome11::AlreadyCompressed),
            PageState11::Resident => {}
        }
        let compressed_size = page.compressed_size;
        if compressed_size >= page_size {
            page.state = PageState11::Swapped;
            page.last_access = now;
            return Some(CompressOutcome11::SwappedIncompressible);
        }
        let mut evicted = 0usize;
        while self.pool_free11() < compressed_size {
            // Evict the coldest compressed page.
            let victim = self
                .pages
                .iter()
                .filter(|p| p.state == PageState11::Compressed)
                .min_by_key(|p| p.last_access)
                .map(|p| p.id);
            match victim {
                Some(victim_id) => {
                    let victim = self.page_mut11(victim_id).unwrap();
                    victim.state = PageState11::Swapped;
                    self.pool_used -= victim.compressed_size;
                    self.evictions += 1;
                    evicted += 1;
                }
                None => break,
            }
        }
        let page = self.page_mut11(id).unwrap();
        page.state = PageState11::Compressed;
        page.last_access = now;
        page.cycles += 1;
        self.pool_used += compressed_size;
        self.compressions += 1;
        Some(if evicted > 0 {
            CompressOutcome11::CompressedAfterEviction { evicted }
        } else {
            CompressOutcome11::Compressed
        })
    }

    /// Faults a page in: compressed pages
    /// decompress, swapped pages swap in, resident
    /// pages just refresh their access time.
    pub fn fault11(&mut self, id: u64, now: u64) -> Option<PageState11> {
        let (previous, compressed_size) = {
            let page = self.page_mut11(id)?;
            (page.state, page.compressed_size)
        };
        match previous {
            PageState11::Compressed => {
                self.pool_used -= compressed_size;
                self.decompressions += 1;
            }
            PageState11::Swapped => {
                self.swap_ins += 1;
            }
            PageState11::Resident => {}
        }
        let page = self.page_mut11(id).unwrap();
        page.state = PageState11::Resident;
        page.last_access = now;
        Some(previous)
    }

    /// Memory pressure: compress coldest resident
    /// pages until `target_free` resident bytes
    /// are reclaimed or no resident candidates
    /// remain. Returns bytes reclaimed.
    pub fn pressure11(&mut self, target_free: u64, now: u64) -> u64 {
        let mut reclaimed = 0u64;
        while reclaimed < target_free {
            let candidate = self
                .pages
                .iter()
                .filter(|p| p.state == PageState11::Resident)
                .min_by_key(|p| p.last_access)
                .map(|p| p.id);
            match candidate {
                Some(id) => {
                    self.compress11(id, now);
                    reclaimed += self.page_size;
                }
                None => break,
            }
        }
        reclaimed
    }

    /// Pages whose compress/decompress cycle count
    /// reached `threshold`: the thrash signature.
    pub fn thrashing11(&self, threshold: u64) -> Vec<u64> {
        self.pages
            .iter()
            .filter(|p| p.cycles >= threshold)
            .map(|p| p.id)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // -- Stack allocator --

    fn allocator11() -> StackAllocator11 {
        // Region 0x7000_0000..0x7010_0000 (1 MiB),
        // 4 KiB pages, stacks 16 KiB..256 KiB.
        StackAllocator11::new11(0x7000_0000, 0x7010_0000, 4096, 16 * 1024, 256 * 1024)
    }

    #[test]
    fn stack_placement_and_guard() {
        let mut alloc = allocator11();
        let stack = alloc.allocate11(64 * 1024, 1).unwrap();
        assert_eq!(stack.top, 0x7010_0000);
        assert_eq!(stack.base, stack.top - 64 * 1024);
        assert_eq!(stack.guard_top, stack.base);
        assert_eq!(stack.guard_base, stack.base - 4096);
        assert_eq!(stack.initial_sp % 16, 0);
        assert!(stack.initial_sp < stack.top);
        assert_eq!(
            alloc.classify11(stack.base + 8),
            StackAccess11::InStack { id: stack.id, offset_from_top: 64 * 1024 - 8 }
        );
        assert_eq!(
            alloc.classify11(stack.guard_base + 8),
            StackAccess11::InGuard { id: stack.id }
        );
        assert_eq!(alloc.classify11(0x1000), StackAccess11::Unmapped);
    }

    #[test]
    fn stack_size_rounds_and_clamps() {
        let mut alloc = allocator11();
        let small = alloc.allocate11(100, 1).unwrap();
        assert_eq!(small.top - small.base, 16 * 1024); // clamped to min
        let big = alloc.allocate11(10 * 1024 * 1024, 1).unwrap();
        assert_eq!(big.top - big.base, 256 * 1024); // clamped to max
        let odd = alloc.allocate11(20_000, 1).unwrap();
        assert_eq!(odd.top - odd.base, 20_480); // rounded to pages
    }

    #[test]
    fn stacks_pack_without_overlap() {
        let mut alloc = allocator11();
        let a = alloc.allocate11(64 * 1024, 1).unwrap();
        let b = alloc.allocate11(64 * 1024, 1).unwrap();
        // b sits below a's guard.
        assert_eq!(b.top, a.guard_base);
        assert_eq!(alloc.stack_count11(), 2);
    }

    #[test]
    fn freed_stack_slot_is_reused() {
        let mut alloc = allocator11();
        let a = alloc.allocate11(64 * 1024, 1).unwrap();
        let _b = alloc.allocate11(64 * 1024, 1).unwrap();
        assert!(alloc.free11(a.id));
        let c = alloc.allocate11(64 * 1024, 1).unwrap();
        assert_eq!(c.top, a.top);
        assert_ne!(c.id, a.id);
    }

    #[test]
    fn stack_exhaustion_reports_largest_run() {
        let mut alloc = StackAllocator11::new11(0x7000_0000, 0x7003_0000, 4096, 16 * 1024, 256 * 1024);
        alloc.allocate11(64 * 1024, 1).unwrap();
        alloc.allocate11(64 * 1024, 1).unwrap();
        // 192 KiB region; two 68 KiB stacks leave
        // 56 KiB, short of a third.
        match alloc.allocate11(64 * 1024, 1) {
            Err(StackError11::NoRoom { largest_run, needed }) => {
                assert_eq!(needed, 68 * 1024);
                assert!(largest_run < needed);
            }
            other => panic!("expected NoRoom, got {other:?}"),
        }
    }

    #[test]
    fn reserved_mappings_are_avoided() {
        let mut alloc = allocator11();
        alloc.reserve11(0x700F_0000, 0x7010_0000);
        let stack = alloc.allocate11(64 * 1024, 1).unwrap();
        assert_eq!(stack.top, 0x700F_0000);
    }

    // -- Protection transitions --

    #[test]
    fn write_exec_always_refused() {
        let mut region = ProtRegion11::new11(
            RegionKind11::Data,
            Prot11::READ_WRITE,
            Prot11 { read: true, write: true, exec: true },
            true,
        );
        assert_eq!(
            region.transition11(Prot11 { read: true, write: true, exec: true }),
            Err(ProtectError11::WriteExec)
        );
    }

    #[test]
    fn transition_must_fit_max() {
        let mut region =
            ProtRegion11::new11(RegionKind11::Data, Prot11::READ, Prot11::READ, false);
        assert_eq!(
            region.transition11(Prot11::READ_WRITE),
            Err(ProtectError11::ExceedsMax)
        );
        assert_eq!(region.transition11(Prot11::NONE), Ok(()));
        assert_eq!(region.transitions, 1);
    }

    #[test]
    fn stack_never_executable() {
        let mut region = ProtRegion11::new11(
            RegionKind11::Stack,
            Prot11::READ_WRITE,
            Prot11 { read: true, write: true, exec: true },
            true,
        );
        assert_eq!(
            region.transition11(Prot11::READ_EXEC),
            Err(ProtectError11::StackExec)
        );
    }

    #[test]
    fn code_write_needs_jit_entitlement() {
        let mut region = ProtRegion11::new11(
            RegionKind11::Code,
            Prot11::READ_EXEC,
            Prot11 { read: true, write: true, exec: true },
            false,
        );
        assert_eq!(
            region.transition11(Prot11::READ_WRITE),
            Err(ProtectError11::JitNotEntitled)
        );
        region.jit_entitled = true;
        assert_eq!(region.transition11(Prot11::READ_WRITE), Ok(()));
    }

    #[test]
    fn jit_toggle_flips_write_and_exec() {
        let mut region = ProtRegion11::new11(
            RegionKind11::Jit,
            Prot11::READ_WRITE,
            Prot11 { read: true, write: true, exec: true },
            true,
        );
        assert_eq!(region.toggle_jit11(), Ok(Prot11::READ_EXEC));
        assert_eq!(region.toggle_jit11(), Ok(Prot11::READ_WRITE));
        assert_eq!(region.jit_toggles, 2);
        let mut unentitled = ProtRegion11::new11(
            RegionKind11::Jit,
            Prot11::READ_WRITE,
            Prot11 { read: true, write: true, exec: true },
            false,
        );
        assert_eq!(unentitled.toggle_jit11(), Err(ProtectError11::JitNotEntitled));
    }

    // -- Compressor --

    fn compressor11() -> Compressor11 {
        let mut comp = Compressor11::new11(4096, 4096);
        comp.add_page11(1, 1024, 1);
        comp.add_page11(2, 1024, 2);
        comp.add_page11(3, 1024, 3);
        comp.add_page11(4, 1024, 4);
        comp.add_page11(5, 4096, 5); // incompressible
        comp
    }

    #[test]
    fn compress_and_fault_round_trip() {
        let mut comp = compressor11();
        assert_eq!(comp.compress11(1, 10), Some(CompressOutcome11::Compressed));
        assert_eq!(comp.pool_used11(), 1024);
        assert_eq!(comp.resident_bytes11(), 4 * 4096);
        assert_eq!(comp.fault11(1, 11), Some(PageState11::Compressed));
        assert_eq!(comp.pool_used11(), 0);
        assert_eq!(comp.decompressions11(), 1);
        assert_eq!(comp.fault11(1, 12), Some(PageState11::Resident));
    }

    #[test]
    fn pool_cap_evicts_coldest_to_swap() {
        let mut comp = compressor11();
        comp.compress11(1, 10);
        comp.compress11(2, 11);
        comp.compress11(3, 12);
        comp.compress11(4, 13);
        assert_eq!(comp.pool_free11(), 0);
        // A fifth compressible page evicts page 1
        // (coldest) to swap.
        comp.add_page11(6, 1024, 14);
        assert_eq!(
            comp.compress11(6, 15),
            Some(CompressOutcome11::CompressedAfterEviction { evicted: 1 })
        );
        assert_eq!(comp.state11(1), Some(PageState11::Swapped));
        assert_eq!(comp.evictions11(), 1);
        assert_eq!(comp.swap_bytes11(), 4096);
    }

    #[test]
    fn incompressible_page_swaps_directly() {
        let mut comp = compressor11();
        assert_eq!(
            comp.compress11(5, 10),
            Some(CompressOutcome11::SwappedIncompressible)
        );
        assert_eq!(comp.pool_used11(), 0);
        assert_eq!(comp.fault11(5, 11), Some(PageState11::Swapped));
        assert_eq!(comp.state11(5), Some(PageState11::Resident));
    }

    #[test]
    fn pressure_compresses_coldest_first() {
        let mut comp = compressor11();
        let reclaimed = comp.pressure11(8192, 20);
        assert_eq!(reclaimed, 8192);
        // Pages 1 and 2 (oldest access) compressed.
        assert_eq!(comp.state11(1), Some(PageState11::Compressed));
        assert_eq!(comp.state11(2), Some(PageState11::Compressed));
        assert_eq!(comp.state11(3), Some(PageState11::Resident));
    }

    #[test]
    fn thrash_detection_counts_cycles() {
        let mut comp = compressor11();
        for tick in 0..3 {
            comp.compress11(1, 10 + tick * 2);
            comp.fault11(1, 11 + tick * 2);
        }
        assert_eq!(comp.thrashing11(3), vec![1]);
        assert!(comp.thrashing11(4).is_empty());
    }
}
