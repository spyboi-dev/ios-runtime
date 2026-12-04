//! Guest-memory round 9 (Milestone 100): stack guard
//! pages (a grows-down stack with a guard page below
//! its committed region: accesses are classified as
//! in-stack, guard hits that grow the stack by pages
//! until its maximum, or overflows that fault; a
//! high-water mark tracks the deepest use) and memory
//! footprint attribution (resident bytes broken down by
//! region kind and protection, dirty versus clean,
//! shared versus private, with purgeable bytes
//! discounted under pressure and regions ranked by
//! contribution).

use std::collections::BTreeMap;

/// Stack construction failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StackError9 {
    Misaligned,
    BoundsOutOfOrder,
}

fn guard_err(aligned: bool) -> StackError9 {
    if aligned {
        StackError9::BoundsOutOfOrder
    } else {
        StackError9::Misaligned
    }
}

// ---------------------------------------------------------------------
// Stack guard pages
// ---------------------------------------------------------------------

/// What a stack access did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackAccess9 {
    /// Inside the committed region.
    InStack,
    /// Hit the guard page and the stack grew.
    Grew { new_base: u64 },
    /// Below the maximum stack extent: a real overflow.
    Overflow,
    /// Above the stack top: not a stack access at all.
    AboveTop,
}

/// A grows-down stack with a guard page.
#[derive(Debug)]
pub struct StackGuard9 {
    top: u64,
    base: u64,
    min_base: u64,
    page_size: u64,
    growths: u64,
    overflows: u64,
    high_water: u64, // lowest address ever touched in-stack
}

impl StackGuard9 {
    /// A stack ending at `top`, initially committed
    /// down to `initial_base`, allowed to grow down to
    /// `min_base`. All bounds are page-aligned.
    pub fn new(
        top: u64,
        initial_base: u64,
        min_base: u64,
        page_size: u64,
    ) -> Result<Self, StackError9> {
        let page = page_size.max(1);
        if top % page != 0 || initial_base % page != 0 || min_base % page != 0 {
            return Err(guard_err(false));
        }
        if !(min_base <= initial_base && initial_base < top) {
            return Err(guard_err(true));
        }
        Ok(Self {
            top,
            base: initial_base,
            min_base,
            page_size: page,
            growths: 0,
            overflows: 0,
            high_water: top,
        })
    }

    /// Classify an access at `addr`. A guard hit (the
    /// page directly below the committed base, or any
    /// address the stack could grow to cover in one
    /// fault) grows the stack to cover it, page by
    /// page, unless that would pass `min_base`.
    pub fn access9(&mut self, addr: u64) -> StackAccess9 {
        if addr >= self.top {
            return StackAccess9::AboveTop;
        }
        if addr >= self.base {
            self.high_water = self.high_water.min(addr);
            return StackAccess9::InStack;
        }
        if addr < self.min_base {
            self.overflows += 1;
            return StackAccess9::Overflow;
        }
        // Grow down to the page containing addr.
        let new_base = addr - (addr % self.page_size);
        if new_base < self.min_base {
            self.overflows += 1;
            return StackAccess9::Overflow;
        }
        self.base = new_base;
        self.growths += 1;
        self.high_water = self.high_water.min(addr);
        StackAccess9::Grew { new_base }
    }

    /// Whether `addr` is in the guard page (the single
    /// page below the committed base).
    pub fn is_guard9(&self, addr: u64) -> bool {
        addr < self.base && addr >= self.base.saturating_sub(self.page_size)
    }

    pub fn committed_bytes9(&self) -> u64 {
        self.top - self.base
    }

    pub fn max_bytes9(&self) -> u64 {
        self.top - self.min_base
    }

    /// Deepest stack use so far, in bytes from the top.
    pub fn used_bytes9(&self) -> u64 {
        self.top - self.high_water
    }

    /// Remaining growth room in bytes.
    pub fn growth_room9(&self) -> u64 {
        self.base - self.min_base
    }

    pub fn base9(&self) -> u64 {
        self.base
    }

    pub fn growth_count9(&self) -> u64 {
        self.growths
    }

    pub fn overflow_count9(&self) -> u64 {
        self.overflows
    }

    /// Release committed pages below the high-water
    /// mark (a stack shrink after deep recursion
    /// returns), keeping one page of slack.
    pub fn shrink9(&mut self) -> u64 {
        let keep_base = (self.high_water - (self.high_water % self.page_size))
            .saturating_sub(self.page_size);
        if keep_base > self.base {
            let freed = keep_base - self.base;
            self.base = keep_base;
            freed
        } else {
            0
        }
    }
}

// ---------------------------------------------------------------------
// Memory footprint attribution
// ---------------------------------------------------------------------

/// The kind of a memory region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RegionKind9 {
    Code,
    Data,
    Heap,
    Stack,
    FileBacked,
    Graphics,
    Other,
}

/// One region's contribution to the footprint.
#[derive(Debug, Clone)]
pub struct RegionFootprint9 {
    pub name: String,
    pub kind: RegionKind9,
    pub resident_bytes: u64,
    pub dirty_bytes: u64,
    pub shared_bytes: u64,
    pub purgeable_bytes: u64,
    pub writable: bool,
    pub executable: bool,
}

impl RegionFootprint9 {
    pub fn private_bytes9(&self) -> u64 {
        self.resident_bytes.saturating_sub(self.shared_bytes)
    }

    pub fn clean_bytes9(&self) -> u64 {
        self.resident_bytes.saturating_sub(self.dirty_bytes)
    }

    /// Footprint contribution: private dirty bytes
    /// count fully; clean file-backed bytes count at
    /// half (they can be re-read); purgeable bytes
    /// count zero under pressure.
    pub fn contribution9(&self, under_pressure: bool) -> u64 {
        let purgeable = if under_pressure { self.purgeable_bytes } else { 0 };
        let base = self.resident_bytes.saturating_sub(purgeable);
        if self.kind == RegionKind9::FileBacked {
            let dirty = self.dirty_bytes.min(base);
            dirty + (base - dirty) / 2
        } else {
            base
        }
    }
}

/// Attribution over a set of regions.
#[derive(Debug, Default)]
pub struct FootprintAttribution9 {
    regions: Vec<RegionFootprint9>,
}

impl FootprintAttribution9 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_region9(&mut self, region: RegionFootprint9) {
        self.regions.push(region);
    }

    pub fn total_resident9(&self) -> u64 {
        self.regions.iter().map(|r| r.resident_bytes).sum()
    }

    pub fn total_footprint9(&self, under_pressure: bool) -> u64 {
        self.regions
            .iter()
            .map(|r| r.contribution9(under_pressure))
            .sum()
    }

    pub fn total_dirty9(&self) -> u64 {
        self.regions.iter().map(|r| r.dirty_bytes).sum()
    }

    pub fn total_private9(&self) -> u64 {
        self.regions.iter().map(|r| r.private_bytes9()).sum()
    }

    pub fn bytes_by_kind9(&self) -> BTreeMap<RegionKind9, u64> {
        let mut totals: BTreeMap<RegionKind9, u64> = BTreeMap::new();
        for region in &self.regions {
            *totals.entry(region.kind).or_insert(0) += region.resident_bytes;
        }
        totals
    }

    /// Bytes by protection class: (writable,
    /// executable, read-only).
    pub fn bytes_by_protection9(&self) -> (u64, u64, u64) {
        let mut writable = 0u64;
        let mut executable = 0u64;
        let mut readonly = 0u64;
        for region in &self.regions {
            if region.executable {
                executable += region.resident_bytes;
            } else if region.writable {
                writable += region.resident_bytes;
            } else {
                readonly += region.resident_bytes;
            }
        }
        (writable, executable, readonly)
    }

    /// Regions ranked by footprint contribution.
    pub fn ranked9(&self, under_pressure: bool) -> Vec<(&str, u64)> {
        let mut ranked: Vec<(&str, u64)> = self
            .regions
            .iter()
            .map(|r| (r.name.as_str(), r.contribution9(under_pressure)))
            .collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        ranked
    }

    /// The share of the footprint one kind accounts
    /// for, as a percentage.
    pub fn kind_share_pct9(&self, kind: RegionKind9, under_pressure: bool) -> f64 {
        let total = self.total_footprint9(under_pressure);
        if total == 0 {
            return 0.0;
        }
        let kind_total: u64 = self
            .regions
            .iter()
            .filter(|r| r.kind == kind)
            .map(|r| r.contribution9(under_pressure))
            .sum();
        kind_total as f64 * 100.0 / total as f64
    }

    /// Bytes that would be freed by purging every
    /// purgeable region.
    pub fn purgeable_total9(&self) -> u64 {
        self.regions.iter().map(|r| r.purgeable_bytes).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: u64 = 4096;

    #[test]
    fn stack_grows_on_guard_hit() {
        let mut stack = StackGuard9::new(0x1_0000, 0xF000, 0x8000, PAGE).unwrap();
        assert_eq!(stack.access9(0xF800), StackAccess9::InStack);
        assert!(stack.is_guard9(0xE800));
        assert_eq!(
            stack.access9(0xE800),
            StackAccess9::Grew { new_base: 0xE000 }
        );
        assert_eq!(stack.committed_bytes9(), 0x2000);
        assert_eq!(stack.growth_count9(), 1);
        assert_eq!(stack.used_bytes9(), 0x1_0000 - 0xE800);
        // A deep access grows several pages at once.
        assert_eq!(
            stack.access9(0x8100),
            StackAccess9::Grew { new_base: 0x8000 }
        );
        assert_eq!(stack.growth_room9(), 0);
    }

    #[test]
    fn stack_overflow_and_above_top() {
        let mut stack = StackGuard9::new(0x1_0000, 0xF000, 0xE000, PAGE).unwrap();
        assert_eq!(stack.access9(0x1_0000), StackAccess9::AboveTop);
        assert_eq!(stack.access9(0xD000), StackAccess9::Overflow);
        assert_eq!(stack.overflow_count9(), 1);
        assert_eq!(stack.max_bytes9(), 0x2000);
        assert!(StackGuard9::new(0x1_0001, 0xF000, 0xE000, PAGE).is_err());
        assert!(StackGuard9::new(0x1_0000, 0xE000, 0xF000, PAGE).is_err());
    }

    #[test]
    fn stack_shrink_releases_pages() {
        let mut stack = StackGuard9::new(0x1_0000, 0xF000, 0x8000, PAGE).unwrap();
        stack.access9(0x8100);
        assert_eq!(stack.committed_bytes9(), 0x8000);
        // High water is 0x8100; shrink keeps its page
        // plus one slack page below.
        let freed = stack.shrink9();
        assert_eq!(freed, 0);
        stack.access9(0xF800);
        // High water only moves down, so shrink still
        // keeps the deep pages: nothing freed.
        assert_eq!(stack.shrink9(), 0);
        let mut shallow = StackGuard9::new(0x1_0000, 0x8000, 0x8000, PAGE).unwrap();
        shallow.access9(0xF800);
        // Committed to 0x8000 but only used to 0xF800:
        // shrink frees down to one page below 0xF000.
        assert_eq!(shallow.shrink9(), 0xE000 - 0x8000);
        assert_eq!(shallow.base9(), 0xE000);
    }

    fn attribution() -> FootprintAttribution9 {
        let mut attribution = FootprintAttribution9::new();
        attribution.add_region9(RegionFootprint9 {
            name: "__TEXT".into(),
            kind: RegionKind9::Code,
            resident_bytes: 1_000_000,
            dirty_bytes: 0,
            shared_bytes: 900_000,
            purgeable_bytes: 0,
            writable: false,
            executable: true,
        });
        attribution.add_region9(RegionFootprint9 {
            name: "heap".into(),
            kind: RegionKind9::Heap,
            resident_bytes: 5_000_000,
            dirty_bytes: 4_000_000,
            shared_bytes: 0,
            purgeable_bytes: 1_000_000,
            writable: true,
            executable: false,
        });
        attribution.add_region9(RegionFootprint9 {
            name: "mapped file".into(),
            kind: RegionKind9::FileBacked,
            resident_bytes: 2_000_000,
            dirty_bytes: 200_000,
            shared_bytes: 1_800_000,
            purgeable_bytes: 0,
            writable: true,
            executable: false,
        });
        attribution
    }

    #[test]
    fn footprint_totals() {
        let attribution = attribution();
        assert_eq!(attribution.total_resident9(), 8_000_000);
        assert_eq!(attribution.total_dirty9(), 4_200_000);
        assert_eq!(attribution.total_private9(), 5_300_000);
        // File-backed clean bytes count at half.
        assert_eq!(attribution.total_footprint9(false), 1_000_000 + 5_000_000 + 1_100_000);
        // Under pressure the purgeable megabyte drops.
        assert_eq!(attribution.total_footprint9(true), 6_100_000);
        assert_eq!(attribution.purgeable_total9(), 1_000_000);
    }

    #[test]
    fn footprint_breakdowns() {
        let attribution = attribution();
        let by_kind = attribution.bytes_by_kind9();
        assert_eq!(by_kind[&RegionKind9::Heap], 5_000_000);
        assert_eq!(by_kind[&RegionKind9::Code], 1_000_000);
        let (writable, executable, readonly) = attribution.bytes_by_protection9();
        assert_eq!(writable, 7_000_000);
        assert_eq!(executable, 1_000_000);
        assert_eq!(readonly, 0);
        let ranked = attribution.ranked9(false);
        assert_eq!(ranked[0], ("heap", 5_000_000));
        assert_eq!(ranked[2], ("__TEXT", 1_000_000));
        let share = attribution.kind_share_pct9(RegionKind9::Heap, false);
        assert!((share - 70.42).abs() < 0.1);
    }
}
