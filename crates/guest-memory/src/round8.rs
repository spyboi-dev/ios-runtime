//! Guest-memory round 8 (Milestone 96): a four-level
//! page table with a TLB (48-bit virtual addresses,
//! 4 KiB pages with 2 MiB and 1 GiB large pages,
//! per-entry permissions, accessed/dirty tracking,
//! and fault classification by level), and a memory
//! pressure manager (Normal/Warning/Critical levels
//! with hysteresis over the free-page ratio, and
//! cache shedding in priority order to per-level
//! targets). Round 7 modeled the flat VM map a fork
//! inherits; this round models the translation the
//! hardware walks and the pressure response that
//! frees pages when the map grows too large.

use std::collections::{BTreeMap, HashMap};

// ---------------------------------------------------------------------
// Four-level page table
// ---------------------------------------------------------------------

/// Page size at the leaf level.
pub const PAGE_SIZE8: u64 = 0x1000;
/// A level-2 large page.
pub const LARGE_PAGE_2M8: u64 = 0x20_0000;
/// A level-1 large page.
pub const LARGE_PAGE_1G8: u64 = 0x4000_0000;
/// Virtual addresses carry 48 bits.
pub const VA_BITS8: u32 = 48;

/// Entry permissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Perms8 {
    pub read: bool,
    pub write: bool,
    pub execute: bool,
    /// User-accessible (clear means supervisor only).
    pub user: bool,
}

impl Perms8 {
    pub fn rw_user() -> Self {
        Self {
            read: true,
            write: true,
            execute: false,
            user: true,
        }
    }

    pub fn rx_user() -> Self {
        Self {
            read: true,
            write: false,
            execute: true,
            user: true,
        }
    }

    pub fn allows8(&self, access: Access8, user_mode: bool) -> bool {
        if user_mode && !self.user {
            return false;
        }
        match access {
            Access8::Read => self.read,
            Access8::Write => self.write,
            Access8::Execute => self.execute,
        }
    }
}

/// The access a walk is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access8 {
    Read,
    Write,
    Execute,
}

/// Why a walk faulted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault8 {
    /// The address has bits above bit 47 that do not
    /// sign-extend bit 47.
    NonCanonical,
    /// No entry at this level (0 = top).
    NotPresent { level: u8 },
    /// The entry exists but the access is not allowed.
    Permission { level: u8 },
}

/// A successful translation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Translation8 {
    pub physical: u64,
    pub perms: Perms8,
    /// The page size that produced the translation.
    pub page_size: u64,
    /// The walk came from the TLB.
    pub from_tlb: bool,
}

#[derive(Debug, Clone)]
enum Entry8 {
    Table(Box<[Option<Entry8>; 512]>),
    Page {
        frame: u64,
        perms: Perms8,
        accessed: bool,
        dirty: bool,
    },
    LargePage {
        frame: u64,
        perms: Perms8,
        accessed: bool,
        dirty: bool,
    },
}

fn empty_table() -> Box<[Option<Entry8>; 512]> {
    Box::new(std::array::from_fn(|_| None))
}

fn level_index(va: u64, level: u8) -> usize {
    // Level 0 covers bits 47..39, level 3 bits 20..12.
    let shift = 39 - 9 * level as u32;
    ((va >> shift) & 0x1ff) as usize
}

fn is_canonical(va: u64) -> bool {
    let sign = (va >> 47) & 1;
    let high = va >> 48;
    if sign == 0 {
        high == 0
    } else {
        high == 0xffff
    }
}

/// Why a map request was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapError8 {
    NonCanonical,
    Misaligned,
    /// A large page would overlap existing smaller
    /// mappings, or a small page lands inside a large
    /// page.
    Overlap,
}

/// A four-level page table with a small direct-mapped
/// TLB keyed by (asid, page). Unmaps and remaps
/// shoot down matching TLB entries; the shootdown
/// count is observable.
#[derive(Debug)]
pub struct PageTable8 {
    root: Box<[Option<Entry8>; 512]>,
    tlb: HashMap<(u16, u64), (u64, Perms8, u64)>, // (asid, page) -> (frame, perms, page_size)
    tlb_hits: u64,
    tlb_misses: u64,
    shootdowns: u64,
    walks: u64,
    faults: u64,
    pages_mapped: u64,
}

impl Default for PageTable8 {
    fn default() -> Self {
        Self::new()
    }
}

impl PageTable8 {
    pub fn new() -> Self {
        Self {
            root: empty_table(),
            tlb: HashMap::new(),
            tlb_hits: 0,
            tlb_misses: 0,
            shootdowns: 0,
            walks: 0,
            faults: 0,
            pages_mapped: 0,
        }
    }

    pub fn tlb_hits8(&self) -> u64 {
        self.tlb_hits
    }

    pub fn tlb_misses8(&self) -> u64 {
        self.tlb_misses
    }

    pub fn shootdowns8(&self) -> u64 {
        self.shootdowns
    }

    pub fn walks8(&self) -> u64 {
        self.walks
    }

    pub fn faults8(&self) -> u64 {
        self.faults
    }

    pub fn pages_mapped8(&self) -> u64 {
        self.pages_mapped
    }

    /// Map one 4 KiB page. Remapping an existing page
    /// replaces it and shoots down its TLB entries.
    pub fn map_page8(&mut self, va: u64, frame: u64, perms: Perms8) -> Result<(), MapError8> {
        if !is_canonical(va) {
            return Err(MapError8::NonCanonical);
        }
        if va % PAGE_SIZE8 != 0 || frame % PAGE_SIZE8 != 0 {
            return Err(MapError8::Misaligned);
        }
        // Refuse when a large page covers the address.
        if self.large_covering(va).is_some() {
            return Err(MapError8::Overlap);
        }
        let replaced = self.insert_page(va, frame, perms);
        if !replaced {
            self.pages_mapped += 1;
        }
        self.shootdown_page(va);
        Ok(())
    }

    /// Map a 2 MiB (level 2) or 1 GiB (level 1) large
    /// page. Refuses when smaller mappings already
    /// occupy the range.
    pub fn map_large8(
        &mut self,
        va: u64,
        frame: u64,
        perms: Perms8,
        page_size: u64,
    ) -> Result<(), MapError8> {
        if !is_canonical(va) {
            return Err(MapError8::NonCanonical);
        }
        if page_size != LARGE_PAGE_2M8 && page_size != LARGE_PAGE_1G8 {
            return Err(MapError8::Misaligned);
        }
        if va % page_size != 0 || frame % page_size != 0 {
            return Err(MapError8::Misaligned);
        }
        if self.range_occupied(va, page_size) {
            return Err(MapError8::Overlap);
        }
        self.insert_large(va, frame, perms, page_size);
        self.pages_mapped += page_size / PAGE_SIZE8;
        self.shootdown_range(va, page_size);
        Ok(())
    }

    /// Unmap the mapping covering `va` (a page or a
    /// whole large page). Returns the page size
    /// removed, or `None` when nothing was mapped.
    pub fn unmap8(&mut self, va: u64) -> Option<u64> {
        if !is_canonical(va) {
            return None;
        }
        let removed = self.remove_at(va)?;
        self.pages_mapped -= removed / PAGE_SIZE8;
        self.shootdown_range(va & !(removed - 1), removed);
        Some(removed)
    }

    /// Translate `va` for `access` in user or
    /// supervisor mode under `asid`. A TLB hit answers
    /// without a walk; a miss walks, fills the TLB,
    /// and sets accessed (and dirty on writes).
    pub fn translate8(
        &mut self,
        asid: u16,
        va: u64,
        access: Access8,
        user_mode: bool,
    ) -> Result<Translation8, Fault8> {
        if !is_canonical(va) {
            self.faults += 1;
            return Err(Fault8::NonCanonical);
        }
        // TLB lookup at each page size.
        for page_size in [PAGE_SIZE8, LARGE_PAGE_2M8, LARGE_PAGE_1G8] {
            let page = va & !(page_size - 1);
            if let Some((frame, perms, size)) = self.tlb.get(&(asid, page)).copied() {
                if size != page_size {
                    continue;
                }
                if !perms.allows8(access, user_mode) {
                    self.faults += 1;
                    return Err(Fault8::Permission { level: 3 });
                }
                self.tlb_hits += 1;
                self.mark_accessed(va, access);
                return Ok(Translation8 {
                    physical: frame + (va & (page_size - 1)),
                    perms,
                    page_size,
                    from_tlb: true,
                });
            }
        }
        self.tlb_misses += 1;
        self.walks += 1;
        match self.walk(va, access, user_mode) {
            Ok((frame, perms, page_size)) => {
                let page = va & !(page_size - 1);
                self.tlb.insert((asid, page), (frame, perms, page_size));
                self.mark_accessed(va, access);
                Ok(Translation8 {
                    physical: frame + (va & (page_size - 1)),
                    perms,
                    page_size,
                    from_tlb: false,
                })
            }
            Err(fault) => {
                self.faults += 1;
                Err(fault)
            }
        }
    }

    fn walk(&self, va: u64, access: Access8, user_mode: bool) -> Result<(u64, Perms8, u64), Fault8> {
        let mut table: &[Option<Entry8>; 512] = &self.root;
        for level in 0..4u8 {
            let index = level_index(va, level);
            match &table[index] {
                None => return Err(Fault8::NotPresent { level }),
                Some(Entry8::Table(next)) => {
                    if level == 3 {
                        return Err(Fault8::NotPresent { level });
                    }
                    table = next;
                }
                Some(Entry8::Page { frame, perms, .. }) => {
                    if level != 3 {
                        return Err(Fault8::NotPresent { level });
                    }
                    if !perms.allows8(access, user_mode) {
                        return Err(Fault8::Permission { level });
                    }
                    return Ok((*frame, *perms, PAGE_SIZE8));
                }
                Some(Entry8::LargePage { frame, perms, .. }) => {
                    let page_size = if level == 1 {
                        LARGE_PAGE_1G8
                    } else {
                        LARGE_PAGE_2M8
                    };
                    if !perms.allows8(access, user_mode) {
                        return Err(Fault8::Permission { level });
                    }
                    return Ok((*frame, *perms, page_size));
                }
            }
        }
        Err(Fault8::NotPresent { level: 3 })
    }

    fn mark_accessed(&mut self, va: u64, access: Access8) {
        fn mark(entry: &mut Entry8, va: u64, level: u8, access: Access8) {
            match entry {
                Entry8::Table(next) => {
                    let index = level_index(va, level + 1);
                    if let Some(child) = &mut next[index] {
                        mark(child, va, level + 1, access);
                    }
                }
                Entry8::Page {
                    accessed, dirty, ..
                }
                | Entry8::LargePage {
                    accessed, dirty, ..
                } => {
                    *accessed = true;
                    if access == Access8::Write {
                        *dirty = true;
                    }
                }
            }
        }
        let index = level_index(va, 0);
        if let Some(entry) = &mut self.root[index] {
            mark(entry, va, 0, access);
        }
    }

    /// Whether the leaf covering `va` has been accessed
    /// (and dirtied) since it was mapped.
    pub fn accessed_dirty8(&self, va: u64) -> Option<(bool, bool)> {
        fn find(entry: &Entry8, va: u64, level: u8) -> Option<(bool, bool)> {
            match entry {
                Entry8::Table(next) => {
                    let index = level_index(va, level + 1);
                    next[index].as_ref().and_then(|child| find(child, va, level + 1))
                }
                Entry8::Page {
                    accessed, dirty, ..
                }
                | Entry8::LargePage {
                    accessed, dirty, ..
                } => Some((*accessed, *dirty)),
            }
        }
        let index = level_index(va, 0);
        self.root[index].as_ref().and_then(|e| find(e, va, 0))
    }

    fn large_covering(&self, va: u64) -> Option<u64> {
        let mut table: &[Option<Entry8>; 512] = &self.root;
        for level in 0..3u8 {
            match &table[level_index(va, level)] {
                Some(Entry8::LargePage { .. }) => {
                    return Some(if level == 1 {
                        LARGE_PAGE_1G8
                    } else {
                        LARGE_PAGE_2M8
                    });
                }
                Some(Entry8::Table(next)) => table = next,
                _ => return None,
            }
        }
        None
    }

    fn range_occupied(&self, va: u64, page_size: u64) -> bool {
        // Any entry at or below the large page's level
        // in its slot counts as occupied.
        let level: u8 = if page_size == LARGE_PAGE_1G8 { 1 } else { 2 };
        let mut table: &[Option<Entry8>; 512] = &self.root;
        for l in 0..level {
            match &table[level_index(va, l)] {
                Some(Entry8::Table(next)) => table = next,
                Some(_) => return true,
                None => return false,
            }
        }
        table[level_index(va, level)].is_some()
    }

    fn insert_page(&mut self, va: u64, frame: u64, perms: Perms8) -> bool {
        fn descend(
            table: &mut [Option<Entry8>; 512],
            va: u64,
            level: u8,
            frame: u64,
            perms: Perms8,
        ) -> bool {
            let index = level_index(va, level);
            if level == 3 {
                let replaced = table[index].is_some();
                table[index] = Some(Entry8::Page {
                    frame,
                    perms,
                    accessed: false,
                    dirty: false,
                });
                return replaced;
            }
            if !matches!(table[index], Some(Entry8::Table(_))) {
                table[index] = Some(Entry8::Table(empty_table()));
            }
            match &mut table[index] {
                Some(Entry8::Table(next)) => descend(next, va, level + 1, frame, perms),
                _ => unreachable!(),
            }
        }
        descend(&mut self.root, va, 0, frame, perms)
    }

    fn insert_large(&mut self, va: u64, frame: u64, perms: Perms8, page_size: u64) {
        let target_level: u8 = if page_size == LARGE_PAGE_1G8 { 1 } else { 2 };
        fn descend(
            table: &mut [Option<Entry8>; 512],
            va: u64,
            level: u8,
            target: u8,
            frame: u64,
            perms: Perms8,
        ) {
            let index = level_index(va, level);
            if level == target {
                table[index] = Some(Entry8::LargePage {
                    frame,
                    perms,
                    accessed: false,
                    dirty: false,
                });
                return;
            }
            if !matches!(table[index], Some(Entry8::Table(_))) {
                table[index] = Some(Entry8::Table(empty_table()));
            }
            match &mut table[index] {
                Some(Entry8::Table(next)) => descend(next, va, level + 1, target, frame, perms),
                _ => unreachable!(),
            }
        }
        descend(&mut self.root, va, 0, target_level, frame, perms);
    }

    fn remove_at(&mut self, va: u64) -> Option<u64> {
        fn descend(table: &mut [Option<Entry8>; 512], va: u64, level: u8) -> Option<u64> {
            let index = level_index(va, level);
            match &mut table[index] {
                None => None,
                Some(Entry8::Page { .. }) => {
                    table[index] = None;
                    Some(PAGE_SIZE8)
                }
                Some(Entry8::LargePage { .. }) => {
                    table[index] = None;
                    Some(if level == 1 {
                        LARGE_PAGE_1G8
                    } else {
                        LARGE_PAGE_2M8
                    })
                }
                Some(Entry8::Table(next)) => {
                    if level == 3 {
                        None
                    } else {
                        descend(next, va, level + 1)
                    }
                }
            }
        }
        descend(&mut self.root, va, 0)
    }

    fn shootdown_page(&mut self, va: u64) {
        let page = va & !(PAGE_SIZE8 - 1);
        let before = self.tlb.len();
        self.tlb.retain(|(_, p), _| *p != page);
        self.shootdowns += (before - self.tlb.len()) as u64;
    }

    fn shootdown_range(&mut self, base: u64, size: u64) {
        let before = self.tlb.len();
        self.tlb.retain(|(_, p), _| *p < base || *p >= base + size);
        self.shootdowns += (before - self.tlb.len()) as u64;
    }

    /// Drop every TLB entry for an address space (a
    /// context switch without ASID reuse, or an ASID
    /// recycle).
    pub fn flush_asid8(&mut self, asid: u16) {
        let before = self.tlb.len();
        self.tlb.retain(|(a, _), _| *a != asid);
        self.shootdowns += (before - self.tlb.len()) as u64;
    }
}

// ---------------------------------------------------------------------
// Memory pressure
// ---------------------------------------------------------------------

/// The pressure level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PressureLevel8 {
    Normal,
    Warning,
    Critical,
}

/// One registered cache that can shed bytes under
/// pressure. Lower `priority` sheds first;
/// non-recreatable caches shed only at Critical.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cache8 {
    pub name: String,
    pub bytes: u64,
    pub priority: u32,
    pub recreatable: bool,
    pub shed_total: u64,
}

/// One pressure transition or shed, journaled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PressureEvent8 {
    LevelChanged {
        from: PressureLevel8,
        to: PressureLevel8,
        free_permille: u64,
    },
    Shed {
        cache: String,
        bytes: u64,
    },
}

/// The pressure manager: levels from the free-page
/// ratio with hysteresis (Warning below 15% free,
/// Critical below 5%; recovery needs 5 points of
/// headroom past the threshold), and shedding that
/// frees caches in priority order until the level's
/// target is met (Warning: free 10% of total pages;
/// Critical: free 25%, including non-recreatable
/// caches after recreatable ones).
#[derive(Debug)]
pub struct PressureManager8 {
    total_pages: u64,
    free_pages: u64,
    level: PressureLevel8,
    caches: Vec<Cache8>,
    journal: Vec<PressureEvent8>,
    shed_bytes: u64,
}

impl PressureManager8 {
    pub fn new(total_pages: u64, free_pages: u64) -> Self {
        Self {
            total_pages: total_pages.max(1),
            free_pages: free_pages.min(total_pages.max(1)),
            level: PressureLevel8::Normal,
            caches: Vec::new(),
            journal: Vec::new(),
            shed_bytes: 0,
        }
    }

    pub fn level8(&self) -> PressureLevel8 {
        self.level
    }

    pub fn free_permille8(&self) -> u64 {
        self.free_pages * 1000 / self.total_pages
    }

    pub fn journal8(&self) -> &[PressureEvent8] {
        &self.journal
    }

    pub fn shed_bytes8(&self) -> u64 {
        self.shed_bytes
    }

    pub fn register_cache8(&mut self, name: &str, bytes: u64, priority: u32, recreatable: bool) {
        self.caches.push(Cache8 {
            name: name.to_string(),
            bytes,
            priority,
            recreatable,
            shed_total: 0,
        });
    }

    pub fn cache_bytes8(&self, name: &str) -> u64 {
        self.caches
            .iter()
            .find(|c| c.name == name)
            .map(|c| c.bytes)
            .unwrap_or(0)
    }

    /// Set the free-page count (an allocation or a
    /// free happened) and re-evaluate the level,
    /// shedding when the level rises. Returns the
    /// events this update produced.
    pub fn set_free_pages8(&mut self, free_pages: u64) -> Vec<PressureEvent8> {
        self.free_pages = free_pages.min(self.total_pages);
        let mut events = Vec::new();
        let target = self.level_for(self.free_permille8());
        if target != self.level {
            let from = self.level;
            self.level = target;
            let event = PressureEvent8::LevelChanged {
                from,
                to: target,
                free_permille: self.free_permille8(),
            };
            self.journal.push(event.clone());
            events.push(event);
            if target > from {
                events.extend(self.shed_to_target8());
            }
        }
        events
    }

    fn level_for(&self, free_permille: u64) -> PressureLevel8 {
        // Hysteresis: leaving a level needs 50 permille
        // (5 points) more free than entering it.
        match self.level {
            PressureLevel8::Critical => {
                if free_permille >= 200 {
                    PressureLevel8::Normal
                } else if free_permille >= 100 {
                    PressureLevel8::Warning
                } else {
                    PressureLevel8::Critical
                }
            }
            PressureLevel8::Warning => {
                if free_permille < 50 {
                    PressureLevel8::Critical
                } else if free_permille >= 200 {
                    PressureLevel8::Normal
                } else {
                    PressureLevel8::Warning
                }
            }
            PressureLevel8::Normal => {
                if free_permille < 50 {
                    PressureLevel8::Critical
                } else if free_permille < 150 {
                    PressureLevel8::Warning
                } else {
                    PressureLevel8::Normal
                }
            }
        }
    }

    fn shed_to_target8(&mut self) -> Vec<PressureEvent8> {
        let target_permille = match self.level {
            PressureLevel8::Warning => 100,
            PressureLevel8::Critical => 250,
            PressureLevel8::Normal => 0,
        };
        let total_bytes = self.total_pages * PAGE_SIZE8;
        let want_free = total_bytes * target_permille / 1000;
        let mut free_bytes = self.free_pages * PAGE_SIZE8;
        let mut events = Vec::new();
        // Recreatable first by priority, then (at
        // Critical) the rest by priority.
        let mut order: Vec<usize> = (0..self.caches.len()).collect();
        order.sort_by_key(|&i| {
            let cache = &self.caches[i];
            (!cache.recreatable, cache.priority)
        });
        for i in order {
            if free_bytes >= want_free {
                break;
            }
            let cache = &mut self.caches[i];
            if cache.bytes == 0 {
                continue;
            }
            if !cache.recreatable && self.level != PressureLevel8::Critical {
                continue;
            }
            let shed = cache.bytes.min(want_free - free_bytes);
            cache.bytes -= shed;
            cache.shed_total += shed;
            free_bytes += shed;
            self.shed_bytes += shed;
            let event = PressureEvent8::Shed {
                cache: cache.name.clone(),
                bytes: shed,
            };
            self.journal.push(event.clone());
            events.push(event);
        }
        self.free_pages = (free_bytes / PAGE_SIZE8).min(self.total_pages);
        events
    }

    /// Per-cache shed totals by name.
    pub fn shed_totals8(&self) -> BTreeMap<String, u64> {
        self.caches
            .iter()
            .map(|c| (c.name.clone(), c.shed_total))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_translate_and_tlb() {
        let mut pt = PageTable8::new();
        pt.map_page8(0x1_0000, 0x40_0000, Perms8::rw_user()).unwrap();
        let t = pt.translate8(1, 0x1_0123, Access8::Read, true).unwrap();
        assert_eq!(t.physical, 0x40_0123);
        assert_eq!(t.page_size, PAGE_SIZE8);
        assert!(!t.from_tlb);
        let t = pt.translate8(1, 0x1_0456, Access8::Write, true).unwrap();
        assert!(t.from_tlb);
        assert_eq!(pt.tlb_hits8(), 1);
        assert_eq!(pt.tlb_misses8(), 1);
        assert_eq!(pt.accessed_dirty8(0x1_0000), Some((true, true)));
        // A different ASID misses.
        let t = pt.translate8(2, 0x1_0000, Access8::Read, true).unwrap();
        assert!(!t.from_tlb);
        // Unmap shoots down both ASIDs' entries.
        assert_eq!(pt.unmap8(0x1_0000), Some(PAGE_SIZE8));
        assert_eq!(pt.shootdowns8(), 2);
        assert_eq!(
            pt.translate8(1, 0x1_0000, Access8::Read, true),
            Err(Fault8::NotPresent { level: 3 })
        );
        assert_eq!(pt.pages_mapped8(), 0);
    }

    #[test]
    fn faults_classify_by_level_and_permission() {
        let mut pt = PageTable8::new();
        assert_eq!(
            pt.translate8(1, 0x0000_8000_0000_0000, Access8::Read, true),
            Err(Fault8::NonCanonical)
        );
        assert_eq!(
            pt.translate8(1, 0x4000_0000, Access8::Read, true),
            Err(Fault8::NotPresent { level: 0 })
        );
        pt.map_page8(0x2_0000, 0x50_0000, Perms8::rx_user()).unwrap();
        assert_eq!(
            pt.translate8(1, 0x2_0000, Access8::Write, true),
            Err(Fault8::Permission { level: 3 })
        );
        // Supervisor-only page faults for user mode.
        let sup = Perms8 {
            read: true,
            write: true,
            execute: false,
            user: false,
        };
        pt.map_page8(0x3_0000, 0x60_0000, sup).unwrap();
        assert_eq!(
            pt.translate8(1, 0x3_0000, Access8::Read, true),
            Err(Fault8::Permission { level: 3 })
        );
        assert!(pt.translate8(1, 0x3_0000, Access8::Read, false).is_ok());
        assert_eq!(pt.faults8(), 4);
    }

    #[test]
    fn large_pages_map_and_refuse_overlap() {
        let mut pt = PageTable8::new();
        pt.map_large8(0x20_0000, 0x100_0000, Perms8::rw_user(), LARGE_PAGE_2M8)
            .unwrap();
        let t = pt.translate8(1, 0x25_0000, Access8::Read, true).unwrap();
        assert_eq!(t.physical, 0x105_0000);
        assert_eq!(t.page_size, LARGE_PAGE_2M8);
        assert_eq!(pt.pages_mapped8(), 512);
        // A small page inside the large page refuses.
        assert_eq!(
            pt.map_page8(0x21_0000, 0x200_0000, Perms8::rw_user()),
            Err(MapError8::Overlap)
        );
        // Misalignment refuses.
        assert_eq!(
            pt.map_large8(0x40_1000, 0x200_0000, Perms8::rw_user(), LARGE_PAGE_2M8),
            Err(MapError8::Misaligned)
        );
        // Unmap removes the whole large page.
        assert_eq!(pt.unmap8(0x25_0000), Some(LARGE_PAGE_2M8));
        assert_eq!(pt.pages_mapped8(), 0);
        // 1 GiB page.
        pt.map_large8(0x4000_0000, 0x8000_0000, Perms8::rx_user(), LARGE_PAGE_1G8)
            .unwrap();
        let t = pt
            .translate8(1, 0x4000_0000 + 0x12345, Access8::Execute, true)
            .unwrap();
        assert_eq!(t.physical, 0x8000_0000 + 0x12345);
        assert_eq!(t.page_size, LARGE_PAGE_1G8);
    }

    #[test]
    fn remap_replaces_and_shoots_down() {
        let mut pt = PageTable8::new();
        pt.map_page8(0x1_0000, 0x40_0000, Perms8::rw_user()).unwrap();
        pt.translate8(1, 0x1_0000, Access8::Read, true).unwrap();
        pt.map_page8(0x1_0000, 0x80_0000, Perms8::rx_user()).unwrap();
        assert_eq!(pt.pages_mapped8(), 1);
        assert_eq!(pt.shootdowns8(), 1);
        let t = pt.translate8(1, 0x1_0000, Access8::Execute, true).unwrap();
        assert_eq!(t.physical, 0x80_0000);
        assert!(!t.from_tlb);
        pt.flush_asid8(1);
        assert_eq!(pt.shootdowns8(), 2);
    }

    #[test]
    fn pressure_levels_use_hysteresis() {
        let mut pm = PressureManager8::new(1000, 500);
        assert_eq!(pm.level8(), PressureLevel8::Normal);
        // 14% free -> Warning.
        let events = pm.set_free_pages8(140);
        assert_eq!(pm.level8(), PressureLevel8::Warning);
        assert_eq!(events.len(), 1);
        // 18% free stays Warning (needs 20% to recover).
        pm.set_free_pages8(180);
        assert_eq!(pm.level8(), PressureLevel8::Warning);
        // 21% recovers.
        pm.set_free_pages8(210);
        assert_eq!(pm.level8(), PressureLevel8::Normal);
        // Straight to Critical under 5%.
        pm.set_free_pages8(40);
        assert_eq!(pm.level8(), PressureLevel8::Critical);
        // 8% stays Critical (needs 10% for Warning).
        pm.set_free_pages8(80);
        assert_eq!(pm.level8(), PressureLevel8::Critical);
        pm.set_free_pages8(120);
        assert_eq!(pm.level8(), PressureLevel8::Warning);
        assert_eq!(pm.journal8().len(), 4);
    }

    #[test]
    fn shedding_frees_in_priority_order() {
        // 1000 pages = 4 MiB total; Warning wants 10%
        // free (400 KiB), Critical 25% (1 MiB).
        let mut pm = PressureManager8::new(1000, 500);
        pm.register_cache8("images", 600_000, 1, true);
        pm.register_cache8("thumbs", 600_000, 2, true);
        pm.register_cache8("db", 600_000, 0, false);
        // Drop to 140 free pages (560 KiB): already
        // past the Warning target, nothing sheds.
        let events = pm.set_free_pages8(140);
        assert_eq!(events.len(), 1);
        // Drop to 40 free pages (163_840 bytes):
        // Critical wants 1_024_000 bytes free (25% of
        // 4_096_000), so it sheds 860_160: images first
        // (600_000), then thumbs (260_160). The
        // non-recreatable db is last and untouched.
        let events = pm.set_free_pages8(40);
        let sheds: Vec<&PressureEvent8> = events
            .iter()
            .filter(|e| matches!(e, PressureEvent8::Shed { .. }))
            .collect();
        assert_eq!(sheds.len(), 2);
        assert_eq!(
            sheds[0],
            &PressureEvent8::Shed {
                cache: "images".to_string(),
                bytes: 600_000
            }
        );
        assert_eq!(
            sheds[1],
            &PressureEvent8::Shed {
                cache: "thumbs".to_string(),
                bytes: 260_160
            }
        );
        assert_eq!(pm.cache_bytes8("db"), 600_000);
        assert_eq!(pm.shed_bytes8(), 860_160);
        let totals = pm.shed_totals8();
        assert_eq!(totals["images"], 600_000);
        assert_eq!(totals["thumbs"], 260_160);
    }

    #[test]
    fn critical_sheds_non_recreatable_last() {
        let mut pm = PressureManager8::new(1000, 500);
        pm.register_cache8("db", 2_000_000, 0, false);
        // Warning: non-recreatable caches do not shed,
        // even though the target is unmet at 60 free
        // pages (240 KiB < 400 KiB target).
        let events = pm.set_free_pages8(60);
        assert_eq!(pm.level8(), PressureLevel8::Warning);
        assert_eq!(events.len(), 1);
        assert_eq!(pm.shed_bytes8(), 0);
        // Critical sheds it.
        let events = pm.set_free_pages8(40);
        assert!(events
            .iter()
            .any(|e| matches!(e, PressureEvent8::Shed { cache, .. } if cache == "db")));
        assert!(pm.shed_bytes8() > 0);
    }
}
