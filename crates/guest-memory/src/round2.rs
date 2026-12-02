//! Guest memory round 2 (Milestone 66).
//!
//! Second pass over the guest address space: mapping snapshots
//! with gap analysis, a protection-change log, file-backed
//! shared mappings, a heap arena on top of `sbrk`, and a TLS
//! block view. All of it runs through the public `GuestMemory`
//! API, so the same code runs on host and under qemu.

use crate::{GuestMemory, MemoryError, Mapping, GuestAddr};
use std::cell::RefCell;
use std::rc::Rc;

/// A read-only snapshot of the current mappings.
#[derive(Debug, Clone)]
pub struct MappingSnapshot {
    mappings: Vec<Mapping>,
}

impl MappingSnapshot {
    pub fn from(memory: &GuestMemory) -> Self {
        Self {
            mappings: memory.mappings().to_vec(),
        }
    }

    pub fn count(&self) -> usize {
        self.mappings.len()
    }

    /// Total bytes covered by all mappings.
    pub fn total_bytes(&self) -> u64 {
        self.mappings.iter().map(|m| m.size).sum()
    }

    /// The mapping covering `addr`, if any.
    pub fn find(&self, addr: u64) -> Option<&Mapping> {
        self.mappings
            .iter()
            .find(|m| addr >= m.addr.0 && addr < m.addr.0 + m.size)
    }

    /// Mappings with a given name.
    pub fn named(&self, name: &str) -> Vec<&Mapping> {
        self.mappings.iter().filter(|m| m.name == name).collect()
    }

    /// Unmapped gaps between consecutive mappings, as
    /// (start, size) pairs in ascending address order.
    pub fn gaps(&self) -> Vec<(u64, u64)> {
        let mut sorted = self.mappings.clone();
        sorted.sort_by_key(|m| m.addr.0);
        let mut gaps = Vec::new();
        for pair in sorted.windows(2) {
            let end = pair[0].addr.0 + pair[0].size;
            if pair[1].addr.0 > end {
                gaps.push((end, pair[1].addr.0 - end));
            }
        }
        gaps
    }

    /// True when every mapping is page aligned and none overlap.
    pub fn is_well_formed(&self) -> bool {
        let mut sorted = self.mappings.clone();
        sorted.sort_by_key(|m| m.addr.0);
        for m in &sorted {
            if m.addr.0 % crate::PAGE_SIZE != 0 || m.size % crate::PAGE_SIZE != 0 {
                return false;
            }
        }
        for pair in sorted.windows(2) {
            if pair[1].addr.0 < pair[0].addr.0 + pair[0].size {
                return false;
            }
        }
        true
    }
}

/// One recorded protection change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtChange {
    pub addr: u64,
    pub len: u64,
    pub prot: u32,
}

/// Applies protection changes through `GuestMemory::protect`
/// and keeps a log of every change.
#[derive(Debug, Default)]
pub struct ProtectionTracker {
    log: Vec<ProtChange>,
}

impl ProtectionTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn protect(
        &mut self,
        memory: &mut GuestMemory,
        addr: u64,
        len: u64,
        prot: u32,
    ) -> Result<(), MemoryError> {
        memory.protect(addr, len, prot)?;
        self.log.push(ProtChange { addr, len, prot });
        Ok(())
    }

    pub fn log(&self) -> &[ProtChange] {
        &self.log
    }

    pub fn change_count(&self) -> usize {
        self.log.len()
    }

    /// The protection most recently applied to `addr`, if any.
    pub fn current_prot(&self, addr: u64) -> Option<u32> {
        self.log
            .iter()
            .rev()
            .find(|c| addr >= c.addr && addr < c.addr + c.len)
            .map(|c| c.prot)
    }
}

/// A file-backed shared mapping: writes through the guest
/// mapping land in the host file, and reads see file bytes.
pub struct SharedFileMapping {
    pub addr: GuestAddr,
    pub len: u64,
    file: Rc<RefCell<Vec<u8>>>,
    file_offset: u64,
}

impl SharedFileMapping {
    pub fn map(
        memory: &mut GuestMemory,
        addr: u64,
        file: Rc<RefCell<Vec<u8>>>,
        file_offset: u64,
        len: u64,
        prot: u32,
        name: &str,
    ) -> Result<Self, MemoryError> {
        let mapped = memory.map_file(addr, Rc::clone(&file), file_offset, len, prot, name, true)?;
        Ok(Self {
            addr: mapped,
            len,
            file,
            file_offset,
        })
    }

    /// Write through the guest mapping into the file.
    pub fn write_through(
        &self,
        memory: &mut GuestMemory,
        offset: u64,
        data: &[u8],
    ) -> Result<(), MemoryError> {
        if offset + data.len() as u64 > self.len {
            return Err(MemoryError::OutOfBounds {
                addr: self.addr.0 + offset,
                size: data.len() as u64,
            });
        }
        memory.write_bytes(self.addr.0 + offset, data)?;
        memory.msync(self.addr.0, self.len)?;
        Ok(())
    }

    /// Bytes currently in the file at this mapping's offset.
    pub fn file_bytes(&self) -> Vec<u8> {
        let file = self.file.borrow();
        let start = self.file_offset as usize;
        let end = start + self.len as usize;
        file[start..end].to_vec()
    }
}

/// A heap arena over the guest `sbrk` heap: bump allocations
/// with a free list that coalesces adjacent freed blocks.
#[derive(Debug, Default)]
pub struct HeapArena {
    /// (addr, size, live)
    blocks: Vec<(u64, u64, bool)>,
}

impl HeapArena {
    pub fn new() -> Self {
        Self::default()
    }

    /// Allocate `size` bytes, reusing a dead block when one fits
    /// or growing the heap with `sbrk` otherwise.
    pub fn alloc(&mut self, memory: &mut GuestMemory, size: u64) -> Result<u64, MemoryError> {
        let size = size.max(8);
        if let Some(block) = self
            .blocks
            .iter_mut()
            .find(|(_, s, live)| !*live && *s >= size)
        {
            block.2 = true;
            return Ok(block.0);
        }
        let addr = memory.sbrk(size as i64)?;
        self.blocks.push((addr, size, true));
        Ok(addr)
    }

    /// Free a block. Unknown addresses are an error.
    pub fn free(&mut self, addr: u64) -> Result<(), MemoryError> {
        let block = self
            .blocks
            .iter_mut()
            .find(|(a, _, _)| *a == addr)
            .ok_or(MemoryError::NotMapped { addr })?;
        block.2 = false;
        self.coalesce();
        Ok(())
    }

    /// Merge adjacent dead blocks into one free block.
    fn coalesce(&mut self) {
        self.blocks.sort_by_key(|(a, _, _)| *a);
        let mut merged: Vec<(u64, u64, bool)> = Vec::new();
        for block in self.blocks.drain(..) {
            if let Some(last) = merged.last_mut() {
                if !last.2 && !block.2 && last.0 + last.1 == block.0 {
                    last.1 += block.1;
                    continue;
                }
            }
            merged.push(block);
        }
        self.blocks = merged;
    }

    pub fn used_bytes(&self) -> u64 {
        self.blocks.iter().filter(|b| b.2).map(|b| b.1).sum()
    }

    pub fn free_bytes(&self) -> u64 {
        self.blocks.iter().filter(|b| !b.2).map(|b| b.1).sum()
    }

    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    /// The block table as (address, size, live) triples in
    /// address order, for fragmentation accounting.
    pub fn blocks(&self) -> &[(u64, u64, bool)] {
        &self.blocks
    }

    pub fn live_count(&self) -> usize {
        self.blocks.iter().filter(|b| b.2).count()
    }
}

/// A view over a guest TLS block: slot values as the guest laid
/// them out, with the base address from `tpidrro_el0`.
#[derive(Debug, Clone)]
pub struct TlsBlockView {
    pub base: u64,
    pub slots: Vec<u64>,
}

impl TlsBlockView {
    pub fn from_tls(base: u64, slots: &[u64]) -> Self {
        Self {
            base,
            slots: slots.to_vec(),
        }
    }

    /// Guest address of one slot: base + slot * 8.
    pub fn slot_addr(&self, slot: usize) -> Option<u64> {
        if slot < self.slots.len() {
            Some(self.base + (slot as u64) * 8)
        } else {
            None
        }
    }

    pub fn get(&self, slot: usize) -> Option<u64> {
        self.slots.get(slot).copied()
    }

    /// Slot 0 is the pthread self pointer on Darwin.
    pub fn pthread_self(&self) -> Option<u64> {
        self.get(0)
    }

    pub fn nonzero_slots(&self) -> usize {
        self.slots.iter().filter(|&&v| v != 0).count()
    }

    pub fn dump(&self) -> String {
        let mut out = format!("tls base 0x{:x} slots {}:", self.base, self.slots.len());
        for (i, v) in self.slots.iter().enumerate() {
            out.push_str(&format!(" [{i}]=0x{v:x}"));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PROT_EXEC, PROT_NONE, PROT_READ, PROT_WRITE};

    const PAGE: u64 = 0x1000;

    fn mapped_memory() -> GuestMemory {
        let mut mem = GuestMemory::new();
        mem.map(0x1000_0000, PAGE, PROT_READ, "__TEXT").unwrap();
        mem.map(0x1000_2000, PAGE, PROT_READ | PROT_WRITE, "__DATA").unwrap();
        mem.map(0x1000_5000, PAGE, PROT_READ | PROT_EXEC, "__LINKEDIT").unwrap();
        mem
    }

    #[test]
    fn snapshot_totals_gaps_and_lookup() {
        let mem = mapped_memory();
        let snap = MappingSnapshot::from(&mem);
        assert_eq!(snap.count(), 3);
        assert_eq!(snap.total_bytes(), 3 * PAGE);
        assert!(snap.is_well_formed());
        assert_eq!(snap.find(0x1000_2000).unwrap().name, "__DATA");
        assert_eq!(snap.find(0x1000_2fff).unwrap().name, "__DATA");
        assert!(snap.find(0x1000_3000).is_none());
        assert_eq!(snap.named("__TEXT").len(), 1);
        let gaps = snap.gaps();
        assert_eq!(gaps.len(), 2);
        assert_eq!(gaps[0], (0x1000_1000, PAGE));
        assert_eq!(gaps[1], (0x1000_3000, 2 * PAGE));
    }

    #[test]
    fn protection_tracker_logs_and_reports_current() {
        let mut mem = mapped_memory();
        let mut tracker = ProtectionTracker::new();
        tracker
            .protect(&mut mem, 0x1000_2000, PAGE, PROT_READ)
            .unwrap();
        tracker
            .protect(&mut mem, 0x1000_2000, PAGE, PROT_READ | PROT_WRITE)
            .unwrap();
        assert_eq!(tracker.change_count(), 2);
        assert_eq!(
            tracker.current_prot(0x1000_2000),
            Some(PROT_READ | PROT_WRITE)
        );
        assert_eq!(tracker.current_prot(0x1000_0000), None);
        assert!(tracker
            .protect(&mut mem, 0x2000_0000, PAGE, PROT_READ)
            .is_err());
        assert_eq!(tracker.change_count(), 2);
    }

    #[test]
    fn shared_file_mapping_writes_through() {
        let mut mem = GuestMemory::new();
        let file = Rc::new(RefCell::new(vec![0u8; 0x2000]));
        let mapping = SharedFileMapping::map(
            &mut mem,
            0x1000_0000,
            Rc::clone(&file),
            0,
            0x1000,
            PROT_READ | PROT_WRITE,
            "__DATA",
        )
        .unwrap();
        mapping
            .write_through(&mut mem, 0, b"hello guest")
            .unwrap();
        assert_eq!(&file.borrow()[0..11], b"hello guest");
        assert_eq!(&mapping.file_bytes()[0..11], b"hello guest");
        assert!(mapping
            .write_through(&mut mem, 0x1000, b"overflow")
            .is_err());
    }

    #[test]
    fn heap_arena_alloc_free_and_coalesce() {
        let mut mem = GuestMemory::new();
        let mut arena = HeapArena::new();
        let _a = arena.alloc(&mut mem, 64).unwrap();
        let b = arena.alloc(&mut mem, 64).unwrap();
        let c = arena.alloc(&mut mem, 64).unwrap();
        assert_eq!(arena.used_bytes(), 192);
        assert_eq!(arena.live_count(), 3);
        arena.free(b).unwrap();
        arena.free(c).unwrap();
        assert_eq!(arena.free_bytes(), 128);
        // Adjacent dead blocks b and c coalesce into one.
        assert_eq!(arena.block_count(), 2);
        let d = arena.alloc(&mut mem, 128).unwrap();
        assert_eq!(d, b);
        assert_eq!(arena.used_bytes(), 192);
        assert!(arena.free(0xdead).is_err());
        let _ = PROT_NONE;
    }

    #[test]
    fn heap_arena_reuses_freed_block() {
        let mut mem = GuestMemory::new();
        let mut arena = HeapArena::new();
        let a = arena.alloc(&mut mem, 32).unwrap();
        arena.free(a).unwrap();
        let b = arena.alloc(&mut mem, 16).unwrap();
        assert_eq!(b, a);
        assert_eq!(arena.block_count(), 1);
    }

    #[test]
    fn tls_block_view_slots_and_dump() {
        let view = TlsBlockView::from_tls(0x7000_0000, &[0x7000_1000, 42, 0, 7]);
        assert_eq!(view.pthread_self(), Some(0x7000_1000));
        assert_eq!(view.slot_addr(1), Some(0x7000_0008));
        assert_eq!(view.slot_addr(4), None);
        assert_eq!(view.get(3), Some(7));
        assert_eq!(view.nonzero_slots(), 3);
        let dump = view.dump();
        assert!(dump.contains("0x70000000"));
        assert!(dump.contains("[1]=0x2a"));
    }
}
