//! Guest memory round 4 (Milestone 80): demand-paging
//! residency accounting over the real mappings (dirty
//! tracking, LRU reclaim of clean pages, working-set
//! estimation from an access trace), purgeable memory
//! regions whose volatile content a purge discards, a
//! guard-page stack that grows on fault through the
//! real growsdown mapping, and copy-on-write page
//! sharing with fork semantics. Round 3 coalesced
//! mappings and classified faults; this round tracks
//! what the pages are doing.

use std::collections::{HashMap, HashSet};

use crate::{
    GuestMemory, MemoryError, PAGE_SIZE, PROT_NONE, PROT_READ, PROT_WRITE,
};

// ---------------------------------------------------------------------
// Residency accounting
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PageState4 {
    /// Mapped but never touched: demand paging has not
    /// brought it in.
    Untouched,
    Resident { dirty: bool, last_touch: u64 },
}

/// Demand-paging residency over the real mappings.
/// Touches validate against the mapping and its
/// protection (a write to a non-writable page is an
/// error, not a residency change); reads and writes
/// make pages resident, writes also dirty them.
/// Reclaim evicts clean resident pages least recently
/// touched first and never evicts a dirty page.
pub struct ResidentTracker4 {
    pages: HashMap<u64, PageState4>,
    clock: u64,
    faults: u64,
}

impl Default for ResidentTracker4 {
    fn default() -> Self {
        Self::new()
    }
}

impl ResidentTracker4 {
    pub fn new() -> Self {
        Self {
            pages: HashMap::new(),
            clock: 0,
            faults: 0,
        }
    }

    fn page_of(addr: u64) -> u64 {
        addr & !(PAGE_SIZE - 1)
    }

    /// Touch one address. Returns true when the touch
    /// faulted the page in (it was untouched or had
    /// been reclaimed).
    pub fn touch(
        &mut self,
        memory: &GuestMemory,
        addr: u64,
        write: bool,
    ) -> Result<bool, MemoryError> {
        let mapping = memory
            .find_mapping(addr)
            .ok_or(MemoryError::NotMapped { addr })?;
        if mapping.prot == PROT_NONE {
            return Err(MemoryError::NotMapped { addr });
        }
        if write && mapping.prot & PROT_WRITE == 0 {
            return Err(MemoryError::SystemCall {
                call: "touch",
                errno: 13, // EACCES
            });
        }
        if !write && mapping.prot & PROT_READ == 0 {
            return Err(MemoryError::SystemCall {
                call: "touch",
                errno: 13,
            });
        }
        self.clock += 1;
        let page = Self::page_of(addr);
        let state = self.pages.entry(page).or_insert(PageState4::Untouched);
        let faulted = *state == PageState4::Untouched;
        if faulted {
            self.faults += 1;
        }
        let dirty = write
            || matches!(
                state,
                PageState4::Resident { dirty: true, .. }
            );
        *state = PageState4::Resident {
            dirty,
            last_touch: self.clock,
        };
        Ok(faulted)
    }

    pub fn faults(&self) -> u64 {
        self.faults
    }

    pub fn is_resident(&self, addr: u64) -> bool {
        matches!(
            self.pages.get(&Self::page_of(addr)),
            Some(PageState4::Resident { .. })
        )
    }

    pub fn is_dirty(&self, addr: u64) -> bool {
        matches!(
            self.pages.get(&Self::page_of(addr)),
            Some(PageState4::Resident { dirty: true, .. })
        )
    }

    pub fn resident_bytes(&self) -> u64 {
        self.pages
            .values()
            .filter(|s| matches!(s, PageState4::Resident { .. }))
            .count() as u64
            * PAGE_SIZE
    }

    pub fn dirty_bytes(&self) -> u64 {
        self.pages
            .values()
            .filter(|s| matches!(s, PageState4::Resident { dirty: true, .. }))
            .count() as u64
            * PAGE_SIZE
    }

    /// Resident bytes per mapping name.
    pub fn resident_by_mapping(&self, memory: &GuestMemory) -> Vec<(String, u64)> {
        let mut totals: HashMap<String, u64> = HashMap::new();
        for (page, state) in &self.pages {
            if matches!(state, PageState4::Resident { .. }) {
                if let Some(mapping) = memory.find_mapping(*page) {
                    *totals.entry(mapping.name.clone()).or_insert(0) += PAGE_SIZE;
                }
            }
        }
        let mut out: Vec<(String, u64)> = totals.into_iter().collect();
        out.sort();
        out
    }

    /// `mincore` over the tracked state: one byte per
    /// page in [addr, addr+len), 1 when resident.
    pub fn mincore4(&self, addr: u64, len: u64) -> Vec<u8> {
        let pages = len.div_ceil(PAGE_SIZE);
        (0..pages)
            .map(|i| {
                if self.is_resident(addr + i * PAGE_SIZE) {
                    1
                } else {
                    0
                }
            })
            .collect()
    }

    /// Write back every dirty page (they stay resident
    /// and become clean). Returns bytes written back.
    pub fn writeback(&mut self) -> u64 {
        let mut bytes = 0;
        for state in self.pages.values_mut() {
            if let PageState4::Resident { dirty, .. } = state {
                if *dirty {
                    *dirty = false;
                    bytes += PAGE_SIZE;
                }
            }
        }
        bytes
    }

    /// Reclaim up to `bytes` of clean resident pages,
    /// least recently touched first. Dirty pages are
    /// never reclaimed. Returns bytes reclaimed.
    pub fn reclaim(&mut self, bytes: u64) -> u64 {
        let mut candidates: Vec<(u64, u64)> = self
            .pages
            .iter()
            .filter_map(|(page, state)| match state {
                PageState4::Resident {
                    dirty: false,
                    last_touch,
                } => Some((*page, *last_touch)),
                _ => None,
            })
            .collect();
        candidates.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
        let mut reclaimed = 0;
        for (page, _) in candidates {
            if reclaimed >= bytes {
                break;
            }
            self.pages.insert(page, PageState4::Untouched);
            reclaimed += PAGE_SIZE;
        }
        reclaimed
    }
}

/// The working set of an access trace: distinct pages
/// touched within the last `window` accesses.
pub fn working_set4(trace: &[(u64, bool)], window: usize) -> usize {
    let start = trace.len().saturating_sub(window);
    trace[start..]
        .iter()
        .map(|(addr, _)| ResidentTracker4::page_of(*addr))
        .collect::<HashSet<_>>()
        .len()
}

// ---------------------------------------------------------------------
// Purgeable memory
// ---------------------------------------------------------------------

/// The state a purgeable region reports, mirroring
/// `VM_PURGABLE_SET_STATE` results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PurgeState4 {
    /// Content is valid and the region is nonvolatile.
    Nonvolatile,
    /// Content is valid but may be purged.
    Volatile,
    /// The content was purged; it reads as zeros.
    Purged,
}

/// A purgeable region over a real mapping. While
/// volatile, `purge` discards the content (the region
/// reads as zeros afterward, and the state reports
/// `Purged` until the next write or state change).
/// Nonvolatile regions survive purges untouched.
pub struct PurgeableRegion4 {
    addr: u64,
    size: u64,
    volatile: bool,
    purged: bool,
    purges: u64,
}

impl PurgeableRegion4 {
    pub fn new(memory: &mut GuestMemory, size: u64, name: &str) -> Result<Self, MemoryError> {
        let addr = memory.alloc(size, PROT_READ | PROT_WRITE, name)?.0;
        Ok(Self {
            addr,
            size,
            volatile: false,
            purged: false,
            purges: 0,
        })
    }

    pub fn addr(&self) -> u64 {
        self.addr
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn state(&self) -> PurgeState4 {
        if self.purged {
            PurgeState4::Purged
        } else if self.volatile {
            PurgeState4::Volatile
        } else {
            PurgeState4::Nonvolatile
        }
    }

    /// Set the volatility. Returns the state before the
    /// change, the way `VM_PURGABLE_SET_STATE` reports
    /// the previous state: a region purged while
    /// volatile reports `Purged` here, and setting it
    /// nonvolatile clears the purged mark (the content
    /// is zeros from then on, validly).
    pub fn set_volatile(&mut self, volatile: bool) -> PurgeState4 {
        let before = self.state();
        self.volatile = volatile;
        if !volatile {
            self.purged = false;
        }
        before
    }

    /// Purge the region when volatile: zero its bytes
    /// through the real mapping and mark it purged.
    /// Returns bytes freed (0 when nonvolatile).
    pub fn purge(&mut self, memory: &mut GuestMemory) -> Result<u64, MemoryError> {
        if !self.volatile {
            return Ok(0);
        }
        let zeros = vec![0u8; self.size as usize];
        memory.write_bytes(self.addr, &zeros)?;
        self.purged = true;
        self.purges += 1;
        Ok(self.size)
    }

    pub fn purges(&self) -> u64 {
        self.purges
    }

    pub fn write(
        &mut self,
        memory: &mut GuestMemory,
        offset: u64,
        data: &[u8],
    ) -> Result<(), MemoryError> {
        if offset + data.len() as u64 > self.size {
            return Err(MemoryError::OutOfBounds {
                addr: self.addr + offset,
                size: data.len() as u64,
            });
        }
        memory.write_bytes(self.addr + offset, data)?;
        self.purged = false;
        Ok(())
    }

    pub fn read(
        &self,
        memory: &GuestMemory,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>, MemoryError> {
        if offset + len as u64 > self.size {
            return Err(MemoryError::OutOfBounds {
                addr: self.addr + offset,
                size: len as u64,
            });
        }
        memory.read_bytes(self.addr + offset, len)
    }
}

// ---------------------------------------------------------------------
// Guard-page stack growth
// ---------------------------------------------------------------------

/// What a stack fault did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackFault4 {
    /// The fault was inside the mapped stack; nothing
    /// to do.
    Inside,
    /// The stack grew by one page; carries the new
    /// base.
    Grew(u64),
    /// The fault was below the guard page, or the
    /// stack is at its maximum size: a real overflow.
    Overflow,
}

/// A grows-down stack with a guard page under it,
/// built on the real growsdown mapping. A fault in
/// the guard page grows the stack by one page (the
/// guard is unmapped, the mapping grows down, a new
/// guard is reserved below) until the maximum size;
/// a fault below the guard, or at maximum size, is an
/// overflow.
pub struct GuardStack4 {
    base: u64,
    top: u64,
    max_size: u64,
    guard: Option<u64>,
    growths: u64,
}

impl GuardStack4 {
    pub fn new(memory: &mut GuestMemory, top: u64, max_size: u64) -> Result<Self, MemoryError> {
        if max_size < PAGE_SIZE || max_size % PAGE_SIZE != 0 {
            return Err(MemoryError::InvalidRange {
                addr: top,
                size: max_size,
            });
        }
        let base = top - PAGE_SIZE;
        memory.map_growsdown(base, PAGE_SIZE, PROT_READ | PROT_WRITE, "__stack")?;
        let guard = if max_size > PAGE_SIZE {
            Some(memory.reserve_guard(base - PAGE_SIZE)?.0)
        } else {
            None
        };
        Ok(Self {
            base,
            top,
            max_size,
            guard,
            growths: 0,
        })
    }

    pub fn base(&self) -> u64 {
        self.base
    }

    pub fn top(&self) -> u64 {
        self.top
    }

    pub fn size(&self) -> u64 {
        self.top - self.base
    }

    pub fn guard_page(&self) -> Option<u64> {
        self.guard
    }

    pub fn growths(&self) -> u64 {
        self.growths
    }

    /// Handle a fault at `addr`.
    pub fn fault(&mut self, memory: &mut GuestMemory, addr: u64) -> Result<StackFault4, MemoryError> {
        if addr >= self.base && addr < self.top {
            return Ok(StackFault4::Inside);
        }
        let Some(guard) = self.guard else {
            return Ok(StackFault4::Overflow);
        };
        if addr < guard || addr >= guard + PAGE_SIZE {
            return Ok(StackFault4::Overflow);
        }
        if self.size() + PAGE_SIZE > self.max_size {
            return Ok(StackFault4::Overflow);
        }
        memory.unmap(guard)?;
        let new_base = memory.grow_down(self.base, PAGE_SIZE)?.0;
        self.base = new_base;
        self.growths += 1;
        self.guard = if self.size() < self.max_size {
            Some(memory.reserve_guard(new_base - PAGE_SIZE)?.0)
        } else {
            None
        };
        Ok(StackFault4::Grew(new_base))
    }
}

// ---------------------------------------------------------------------
// Copy-on-write page sharing
// ---------------------------------------------------------------------

struct CowPage4 {
    data: Vec<u8>,
    refs: usize,
}

/// A copy-on-write page store: physical pages with
/// reference counts, shared between address spaces the
/// way `fork` shares them. A write to a shared page
/// copies it first; the copy count and the
/// shared/private byte split are observable.
pub struct CowStore4 {
    pages: HashMap<u64, CowPage4>,
    next_page: u64,
    copies: u64,
}

impl Default for CowStore4 {
    fn default() -> Self {
        Self::new()
    }
}

impl CowStore4 {
    pub fn new() -> Self {
        Self {
            pages: HashMap::new(),
            next_page: 1,
            copies: 0,
        }
    }

    fn new_page(&mut self, data: Vec<u8>) -> u64 {
        let id = self.next_page;
        self.next_page += 1;
        self.pages.insert(id, CowPage4 { data, refs: 1 });
        id
    }

    pub fn copies(&self) -> u64 {
        self.copies
    }

    /// Bytes in pages shared by more than one space.
    pub fn shared_bytes(&self) -> u64 {
        self.pages
            .values()
            .filter(|p| p.refs > 1)
            .count() as u64
            * PAGE_SIZE
    }

    /// Bytes in pages owned by exactly one space.
    pub fn private_bytes(&self) -> u64 {
        self.pages
            .values()
            .filter(|p| p.refs == 1)
            .count() as u64
            * PAGE_SIZE
    }

    pub fn physical_bytes(&self) -> u64 {
        self.pages.len() as u64 * PAGE_SIZE
    }
}

/// One address space over a `CowStore4`: virtual page
/// numbers mapped to physical page ids.
pub struct CowSpace4 {
    map: HashMap<u64, u64>,
}

impl CowSpace4 {
    pub fn new() -> Self {
        Self {
            map: HashMap::new(),
        }
    }

    /// Map a fresh zero page at `vpage`.
    pub fn map_zero(&mut self, store: &mut CowStore4, vpage: u64) {
        if let Some(old) = self.map.remove(&vpage) {
            Self::release(store, old);
        }
        let id = store.new_page(vec![0u8; PAGE_SIZE as usize]);
        self.map.insert(vpage, id);
    }

    fn release(store: &mut CowStore4, page: u64) {
        if let Some(entry) = store.pages.get_mut(&page) {
            entry.refs = entry.refs.saturating_sub(1);
            if entry.refs == 0 {
                store.pages.remove(&page);
            }
        }
    }

    /// Fork: the child shares every page; reference
    /// counts rise, nothing copies.
    pub fn fork(&self, store: &mut CowStore4) -> CowSpace4 {
        for page in self.map.values() {
            if let Some(entry) = store.pages.get_mut(page) {
                entry.refs += 1;
            }
        }
        CowSpace4 {
            map: self.map.clone(),
        }
    }

    pub fn is_mapped(&self, vpage: u64) -> bool {
        self.map.contains_key(&vpage)
    }

    pub fn page_refs(&self, store: &CowStore4, vpage: u64) -> Option<usize> {
        self.map
            .get(&vpage)
            .and_then(|id| store.pages.get(id))
            .map(|p| p.refs)
    }

    /// Write into a page. A shared page copies first
    /// (counted); a private page writes in place.
    /// Returns true when a copy happened.
    pub fn write(
        &mut self,
        store: &mut CowStore4,
        vpage: u64,
        offset: usize,
        data: &[u8],
    ) -> Result<bool, MemoryError> {
        if offset + data.len() > PAGE_SIZE as usize {
            return Err(MemoryError::OutOfBounds {
                addr: vpage * PAGE_SIZE + offset as u64,
                size: data.len() as u64,
            });
        }
        let page_id = *self.map.get(&vpage).ok_or(MemoryError::NotMapped {
            addr: vpage * PAGE_SIZE,
        })?;
        let shared = store.pages.get(&page_id).map(|p| p.refs > 1).unwrap_or(false);
        let mut copied = false;
        let target = if shared {
            let data_copy = store.pages[&page_id].data.clone();
            Self::release(store, page_id);
            let id = store.new_page(data_copy);
            self.map.insert(vpage, id);
            store.copies += 1;
            copied = true;
            id
        } else {
            page_id
        };
        let page = store.pages.get_mut(&target).expect("page exists");
        page.data[offset..offset + data.len()].copy_from_slice(data);
        Ok(copied)
    }

    pub fn read(&self, store: &CowStore4, vpage: u64, offset: usize, len: usize) -> Result<Vec<u8>, MemoryError> {
        if offset + len > PAGE_SIZE as usize {
            return Err(MemoryError::OutOfBounds {
                addr: vpage * PAGE_SIZE + offset as u64,
                size: len as u64,
            });
        }
        let page_id = *self.map.get(&vpage).ok_or(MemoryError::NotMapped {
            addr: vpage * PAGE_SIZE,
        })?;
        let page = store.pages.get(&page_id).expect("page exists");
        Ok(page.data[offset..offset + len].to_vec())
    }

    /// Unmap a page, releasing its reference.
    pub fn unmap(&mut self, store: &mut CowStore4, vpage: u64) -> bool {
        match self.map.remove(&vpage) {
            Some(page) => {
                Self::release(store, page);
                true
            }
            None => false,
        }
    }

    /// Drop every mapping (process exit).
    pub fn teardown(&mut self, store: &mut CowStore4) {
        let pages: Vec<u64> = self.map.values().copied().collect();
        self.map.clear();
        for page in pages {
            Self::release(store, page);
        }
    }
}

impl Default for CowSpace4 {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_with_region() -> (GuestMemory, u64) {
        let mut memory = GuestMemory::new();
        let addr = memory
            .alloc(4 * PAGE_SIZE, PROT_READ | PROT_WRITE, "region")
            .unwrap()
            .0;
        (memory, addr)
    }

    #[test]
    fn residency_faults_dirty_writeback_and_reclaim() {
        let (memory, base) = memory_with_region();
        let mut tracker = ResidentTracker4::new();
        assert!(tracker.touch(&memory, base, false).unwrap());
        assert!(!tracker.touch(&memory, base + 10, false).unwrap());
        assert!(tracker.touch(&memory, base + PAGE_SIZE, true).unwrap());
        assert_eq!(tracker.faults(), 2);
        assert_eq!(tracker.resident_bytes(), 2 * PAGE_SIZE);
        assert_eq!(tracker.dirty_bytes(), PAGE_SIZE);
        assert_eq!(
            tracker.mincore4(base, 4 * PAGE_SIZE),
            vec![1, 1, 0, 0]
        );
        assert_eq!(
            tracker.resident_by_mapping(&memory),
            vec![("region".to_string(), 2 * PAGE_SIZE)]
        );
        // Reclaim cannot take the dirty page; it takes
        // the clean one.
        assert_eq!(tracker.reclaim(2 * PAGE_SIZE), PAGE_SIZE);
        assert!(!tracker.is_resident(base));
        assert!(tracker.is_resident(base + PAGE_SIZE));
        // Writeback cleans it; then reclaim takes it.
        assert_eq!(tracker.writeback(), PAGE_SIZE);
        assert_eq!(tracker.dirty_bytes(), 0);
        assert_eq!(tracker.reclaim(PAGE_SIZE), PAGE_SIZE);
        assert_eq!(tracker.resident_bytes(), 0);
        // Unmapped and guard addresses error.
        assert!(tracker.touch(&memory, 0xdead_0000, false).is_err());
    }

    #[test]
    fn residency_write_to_readonly_page_errors() {
        let mut memory = GuestMemory::new();
        let addr = memory.alloc(PAGE_SIZE, PROT_READ, "ro").unwrap().0;
        let mut tracker = ResidentTracker4::new();
        assert!(tracker.touch(&memory, addr, false).unwrap());
        assert!(tracker.touch(&memory, addr, true).is_err());
        assert!(!tracker.is_dirty(addr));
    }

    #[test]
    fn working_set_counts_distinct_pages_in_window() {
        let trace: Vec<(u64, bool)> = vec![
            (0x1000, false),
            (0x2000, false),
            (0x1008, true),
            (0x3000, false),
            (0x2000, false),
        ];
        assert_eq!(working_set4(&trace, 5), 3);
        assert_eq!(working_set4(&trace, 2), 2);
        assert_eq!(working_set4(&trace, 1), 1);
        assert_eq!(working_set4(&trace, 0), 0);
    }

    #[test]
    fn purgeable_region_purge_discards_content() {
        let mut memory = GuestMemory::new();
        let mut region = PurgeableRegion4::new(&mut memory, PAGE_SIZE, "cache").unwrap();
        region.write(&mut memory, 0, b"hello").unwrap();
        // Nonvolatile: purge frees nothing, content
        // survives.
        assert_eq!(region.purge(&mut memory).unwrap(), 0);
        assert_eq!(region.read(&memory, 0, 5).unwrap(), b"hello");
        // Volatile: purge zeroes the region.
        assert_eq!(region.set_volatile(true), PurgeState4::Nonvolatile);
        assert_eq!(region.purge(&mut memory).unwrap(), PAGE_SIZE);
        assert_eq!(region.state(), PurgeState4::Purged);
        assert_eq!(region.read(&memory, 0, 5).unwrap(), vec![0u8; 5]);
        assert_eq!(region.purges(), 1);
        // Setting nonvolatile reports the purged state
        // and clears it.
        assert_eq!(region.set_volatile(false), PurgeState4::Purged);
        assert_eq!(region.state(), PurgeState4::Nonvolatile);
        // A write also clears the purged mark.
        region.set_volatile(true);
        region.purge(&mut memory).unwrap();
        region.write(&mut memory, 0, b"back").unwrap();
        assert_eq!(region.state(), PurgeState4::Volatile);
        assert_eq!(region.read(&memory, 0, 4).unwrap(), b"back");
        assert!(region.write(&mut memory, PAGE_SIZE, b"x").is_err());
    }

    #[test]
    fn guard_stack_grows_on_fault_until_maximum() {
        let mut memory = GuestMemory::new();
        let top = 0x0000_7fff_0000_0000;
        let mut stack = GuardStack4::new(&mut memory, top, 3 * PAGE_SIZE).unwrap();
        assert_eq!(stack.size(), PAGE_SIZE);
        assert_eq!(stack.guard_page(), Some(top - 2 * PAGE_SIZE));
        // A fault inside the stack does nothing.
        assert_eq!(
            stack.fault(&mut memory, top - 8).unwrap(),
            StackFault4::Inside
        );
        // A fault in the guard page grows by one page.
        assert_eq!(
            stack.fault(&mut memory, top - PAGE_SIZE - 8).unwrap(),
            StackFault4::Grew(top - 2 * PAGE_SIZE)
        );
        assert_eq!(stack.size(), 2 * PAGE_SIZE);
        assert_eq!(stack.guard_page(), Some(top - 3 * PAGE_SIZE));
        // The grown page is writable through the real
        // mapping.
        memory
            .write_bytes(top - 2 * PAGE_SIZE, b"frame")
            .unwrap();
        assert_eq!(
            memory.read_bytes(top - 2 * PAGE_SIZE, 5).unwrap(),
            b"frame"
        );
        // Grow to the maximum; the guard disappears.
        assert_eq!(
            stack.fault(&mut memory, top - 3 * PAGE_SIZE).unwrap(),
            StackFault4::Grew(top - 3 * PAGE_SIZE)
        );
        assert_eq!(stack.guard_page(), None);
        assert_eq!(stack.growths(), 2);
        // Past the maximum is an overflow, as is a
        // fault far below.
        assert_eq!(
            stack.fault(&mut memory, top - 4 * PAGE_SIZE).unwrap(),
            StackFault4::Overflow
        );
        assert_eq!(
            stack.fault(&mut memory, 0x1000).unwrap(),
            StackFault4::Overflow
        );
    }

    #[test]
    fn cow_fork_shares_and_write_copies() {
        let mut store = CowStore4::new();
        let mut parent = CowSpace4::new();
        parent.map_zero(&mut store, 0);
        parent.map_zero(&mut store, 1);
        parent.write(&mut store, 0, 0, b"parent").unwrap();
        assert_eq!(store.copies(), 0);
        assert_eq!(store.private_bytes(), 2 * PAGE_SIZE);
        // Fork shares both pages without copying.
        let mut child = parent.fork(&mut store);
        assert_eq!(store.copies(), 0);
        assert_eq!(store.shared_bytes(), 2 * PAGE_SIZE);
        assert_eq!(store.physical_bytes(), 2 * PAGE_SIZE);
        assert_eq!(child.read(&store, 0, 0, 6).unwrap(), b"parent");
        // The child's write copies page 0; the parent
        // still reads its own bytes.
        assert!(child.write(&mut store, 0, 0, b"child!").unwrap());
        assert_eq!(store.copies(), 1);
        assert_eq!(parent.read(&store, 0, 0, 6).unwrap(), b"parent");
        assert_eq!(child.read(&store, 0, 0, 6).unwrap(), b"child!");
        assert_eq!(store.shared_bytes(), PAGE_SIZE);
        assert_eq!(store.private_bytes(), 2 * PAGE_SIZE);
        // A second write to the now-private page copies
        // nothing.
        assert!(!child.write(&mut store, 0, 0, b"again!").unwrap());
        // Parent teardown frees its private page and
        // drops page 1 to a single reference.
        parent.teardown(&mut store);
        assert_eq!(store.shared_bytes(), 0);
        assert_eq!(store.physical_bytes(), 2 * PAGE_SIZE);
        assert_eq!(child.page_refs(&store, 1), Some(1));
        assert!(child.unmap(&mut store, 1));
        assert_eq!(store.physical_bytes(), PAGE_SIZE);
    }
}
