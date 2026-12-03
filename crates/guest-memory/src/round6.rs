//! Guest-memory round 6 (Milestone 88): Mach VM
//! submaps and thread stack bounds. A submap tree
//! models `vm_map` entries whose backing is another
//! map: lookup translates the address through each
//! submap level, and the effective protection is
//! the leaf entry's protection capped by every
//! ancestor entry's maximum protection, so a child
//! map can never grant more than its parent allows.
//! Flattening walks the tree into effective regions.
//! Stack bounds come from the round 5 region map:
//! the stack region holding a thread's stack
//! pointer, its used and remaining bytes, whether
//! a guard region blocks growth, and how much room
//! the stack has to grow into the gap below.

use std::collections::HashMap;

use crate::round5::{RegionKind5, RegionMap5};
use crate::PAGE_SIZE;

// ---------------------------------------------------------------------
// VM submap tree
// ---------------------------------------------------------------------

/// Deepest submap nesting the tree accepts. Real
/// maps nest a few levels (the shared region sits
/// two deep); the cap turns a pathological map into
/// an error instead of unbounded recursion.
pub const MAX_SUBMAP_DEPTH6: usize = 16;

/// What backs one map entry: a memory object at an
/// offset, or a submap at an offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backing6 {
    Object { object: u64, offset: u64 },
    Submap { map: u64, offset: u64 },
}

/// One `vm_map_entry`: an address range with a
/// current protection, a maximum protection it may
/// be raised to, and its backing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapEntry6 {
    pub start: u64,
    pub end: u64,
    pub prot: u32,
    pub max_prot: u32,
    pub backing: Backing6,
}

impl MapEntry6 {
    pub fn size(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }

    pub fn contains(&self, addr: u64) -> bool {
        addr >= self.start && addr < self.end
    }
}

/// One VM map: an id and its entries, kept sorted
/// and non-overlapping.
#[derive(Debug, Clone)]
pub struct VmMap6 {
    pub id: u64,
    pub entries: Vec<MapEntry6>,
}

/// Why a submap tree or lookup failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmapError6 {
    UnknownMap(u64),
    Cycle(u64),
    TooDeep,
    Overlap { map: u64, addr: u64 },
    BadRange { map: u64, start: u64, end: u64 },
    NotMapped { addr: u64 },
    ProtectionExceedsMax { addr: u64, requested: u32, allowed: u32 },
}

/// The result of resolving an address through the
/// submap tree: the leaf object and offset, the
/// effective protection after inheritance caps, and
/// how many submap levels were crossed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resolved6 {
    pub object: u64,
    pub object_offset: u64,
    pub effective_prot: u32,
    pub max_prot: u32,
    pub depth: usize,
    pub leaf_start: u64,
    pub leaf_end: u64,
}

/// One flattened effective region: a leaf range in
/// root-map addresses with its inherited protection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveRegion6 {
    pub start: u64,
    pub end: u64,
    pub object: u64,
    pub object_offset: u64,
    pub prot: u32,
}

/// A validated tree of VM maps rooted at one map.
pub struct SubmapTree6 {
    maps: HashMap<u64, VmMap6>,
    root: u64,
}

impl SubmapTree6 {
    /// Build and validate: entries sorted and
    /// non-overlapping in every map, submap
    /// references known, no cycles, depth within the
    /// cap.
    pub fn build(maps: Vec<VmMap6>, root: u64) -> Result<Self, SubmapError6> {
        let mut by_id: HashMap<u64, VmMap6> = HashMap::new();
        for mut map in maps {
            map.entries.sort_by_key(|entry| entry.start);
            for entry in &map.entries {
                if entry.end <= entry.start {
                    return Err(SubmapError6::BadRange {
                        map: map.id,
                        start: entry.start,
                        end: entry.end,
                    });
                }
                if entry.prot & !entry.max_prot != 0 {
                    return Err(SubmapError6::BadRange {
                        map: map.id,
                        start: entry.start,
                        end: entry.end,
                    });
                }
            }
            for pair in map.entries.windows(2) {
                if pair[1].start < pair[0].end {
                    return Err(SubmapError6::Overlap {
                        map: map.id,
                        addr: pair[1].start,
                    });
                }
            }
            by_id.insert(map.id, map);
        }
        if !by_id.contains_key(&root) {
            return Err(SubmapError6::UnknownMap(root));
        }
        for map in by_id.values() {
            for entry in &map.entries {
                if let Backing6::Submap { map: target, .. } = entry.backing {
                    if !by_id.contains_key(&target) {
                        return Err(SubmapError6::UnknownMap(target));
                    }
                }
            }
        }
        let tree = Self { maps: by_id, root };
        tree.check_cycles()?;
        Ok(tree)
    }

    fn check_cycles(&self) -> Result<(), SubmapError6> {
        fn visit(
            tree: &SubmapTree6,
            map_id: u64,
            depth: usize,
            path: &mut Vec<u64>,
        ) -> Result<(), SubmapError6> {
            if depth > MAX_SUBMAP_DEPTH6 {
                return Err(SubmapError6::TooDeep);
            }
            if path.contains(&map_id) {
                return Err(SubmapError6::Cycle(map_id));
            }
            path.push(map_id);
            if let Some(map) = tree.maps.get(&map_id) {
                for entry in &map.entries {
                    if let Backing6::Submap { map: target, .. } = entry.backing {
                        visit(tree, target, depth + 1, path)?;
                    }
                }
            }
            path.pop();
            Ok(())
        }
        visit(self, self.root, 0, &mut Vec::new())
    }

    pub fn root(&self) -> u64 {
        self.root
    }

    fn entry_at(&self, map_id: u64, addr: u64) -> Option<&MapEntry6> {
        let map = self.maps.get(&map_id)?;
        let index = map
            .entries
            .partition_point(|entry| entry.start <= addr)
            .checked_sub(1)?;
        let entry = &map.entries[index];
        if entry.contains(addr) {
            Some(entry)
        } else {
            None
        }
    }

    /// Resolve an address to its leaf object. The
    /// effective protection is the leaf entry's
    /// protection ANDed with every ancestor entry's
    /// maximum protection; `max_prot` in the result
    /// is the tightest cap on the path.
    pub fn lookup(&self, addr: u64) -> Result<Resolved6, SubmapError6> {
        let mut map_id = self.root;
        let mut current = addr;
        let mut cap = u32::MAX;
        let mut depth = 0usize;
        // The window the current map is viewed
        // through: `window_offset` in map addresses
        // sits at `window_start` in root addresses,
        // and the window is `window_size` bytes wide.
        let mut window_start = 0u64;
        let mut window_offset = 0u64;
        let mut window_size = u64::MAX;
        loop {
            let entry = self
                .entry_at(map_id, current)
                .ok_or(SubmapError6::NotMapped { addr })?;
            cap &= entry.max_prot;
            match entry.backing {
                Backing6::Object { object, offset } => {
                    let clip_start = entry.start.max(window_offset);
                    let clip_end = entry.end.min(window_offset.saturating_add(window_size));
                    return Ok(Resolved6 {
                        object,
                        object_offset: offset + (current - entry.start),
                        effective_prot: entry.prot & cap,
                        max_prot: cap,
                        depth,
                        leaf_start: window_start + (clip_start - window_offset),
                        leaf_end: window_start + (clip_end - window_offset),
                    });
                }
                Backing6::Submap { map, offset } => {
                    depth += 1;
                    if depth > MAX_SUBMAP_DEPTH6 {
                        return Err(SubmapError6::TooDeep);
                    }
                    window_start += entry.start - window_offset;
                    window_offset = offset;
                    window_size = entry.size();
                    current = current - entry.start + offset;
                    map_id = map;
                }
            }
        }
    }

    /// Raise or lower the leaf entry's protection.
    /// The request must fit inside the tightest
    /// maximum on the path, ancestors included.
    pub fn protect(&mut self, addr: u64, new_prot: u32) -> Result<Resolved6, SubmapError6> {
        let resolved = self.lookup(addr)?;
        if new_prot & !resolved.max_prot != 0 {
            return Err(SubmapError6::ProtectionExceedsMax {
                addr,
                requested: new_prot,
                allowed: resolved.max_prot,
            });
        }
        // Find the leaf entry again and set its
        // protection; ancestors keep theirs, and the
        // inheritance cap applies on every lookup.
        let mut map_id = self.root;
        let mut current = addr;
        loop {
            let (backing, start) = {
                let entry = self
                    .entry_at(map_id, current)
                    .ok_or(SubmapError6::NotMapped { addr })?;
                (entry.backing, entry.start)
            };
            match backing {
                Backing6::Object { .. } => {
                    let map = self.maps.get_mut(&map_id).unwrap();
                    let entry = map
                        .entries
                        .iter_mut()
                        .find(|entry| entry.contains(current))
                        .unwrap();
                    entry.prot = new_prot;
                    break;
                }
                Backing6::Submap { map, offset } => {
                    current = current - start + offset;
                    map_id = map;
                }
            }
        }
        self.lookup(addr)
    }

    /// Walk the tree into effective regions in root
    /// addresses, in order. Adjacent regions backed
    /// by the same object at continuous offsets with
    /// the same effective protection coalesce.
    pub fn flatten(&self) -> Vec<EffectiveRegion6> {
        let mut out = Vec::new();
        self.flatten_map(self.root, 0, 0, u64::MAX, u32::MAX, &mut out);
        out.sort_by_key(|region| region.start);
        let mut coalesced: Vec<EffectiveRegion6> = Vec::new();
        for region in out {
            match coalesced.last_mut() {
                Some(last)
                    if last.end == region.start
                        && last.object == region.object
                        && last.prot == region.prot
                        && last.object_offset + (last.end - last.start)
                            == region.object_offset =>
                {
                    last.end = region.end;
                }
                _ => coalesced.push(region),
            }
        }
        coalesced
    }

    fn flatten_map(
        &self,
        map_id: u64,
        root_base: u64,
        window_offset: u64,
        window_size: u64,
        cap: u32,
        out: &mut Vec<EffectiveRegion6>,
    ) {
        let Some(map) = self.maps.get(&map_id) else {
            return;
        };
        let window_end = window_offset.saturating_add(window_size);
        for entry in &map.entries {
            // Clip the entry to the window this map is
            // viewed through.
            let clip_start = entry.start.max(window_offset);
            let clip_end = entry.end.min(window_end);
            if clip_start >= clip_end {
                continue;
            }
            let entry_cap = cap & entry.max_prot;
            let root_start = root_base + (clip_start - window_offset);
            match entry.backing {
                Backing6::Object { object, offset } => {
                    out.push(EffectiveRegion6 {
                        start: root_start,
                        end: root_start + (clip_end - clip_start),
                        object,
                        object_offset: offset + (clip_start - entry.start),
                        prot: entry.prot & entry_cap,
                    });
                }
                Backing6::Submap { map: target, offset } => {
                    let sub_offset = offset + (clip_start - entry.start);
                    self.flatten_map(
                        target,
                        root_start,
                        sub_offset,
                        clip_end - clip_start,
                        entry_cap,
                        out,
                    );
                }
            }
        }
    }

    /// Effective mapped bytes per protection value.
    pub fn bytes_by_effective_prot(&self) -> Vec<(u32, u64)> {
        let mut totals: HashMap<u32, u64> = HashMap::new();
        for region in self.flatten() {
            *totals.entry(region.prot).or_insert(0) += region.end - region.start;
        }
        let mut out: Vec<(u32, u64)> = totals.into_iter().collect();
        out.sort_by_key(|(prot, _)| *prot);
        out
    }
}

// ---------------------------------------------------------------------
// Thread stack bounds
// ---------------------------------------------------------------------

/// Why stack bounds could not be derived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StackError6 {
    NotMapped { sp: u64 },
    NotAStack { sp: u64, kind: RegionKind5 },
    FrameOutOfBounds { frame_sp: u64 },
    FrameMisaligned { frame_sp: u64 },
    FrameOrder { frame_sp: u64, previous: u64 },
}

/// One thread's stack geometry from the region map.
/// The stack grows down: `used_bytes` runs from the
/// stack pointer to the region top, `remaining`
/// from the region bottom to the stack pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackBounds6 {
    pub region_start: u64,
    pub region_end: u64,
    pub sp: u64,
    pub used_bytes: u64,
    pub remaining_bytes: u64,
    /// A guard region sits directly below: growth
    /// faults instead of extending.
    pub guard_below: bool,
    /// Bytes the stack could grow into the unmapped
    /// gap below (0 when a guard blocks it).
    pub growth_room: u64,
}

impl StackBounds6 {
    pub fn remaining_pages(&self) -> u64 {
        self.remaining_bytes / PAGE_SIZE
    }

    pub fn used_pages(&self) -> u64 {
        self.used_bytes.div_ceil(PAGE_SIZE)
    }
}

/// Derive stack bounds for a stack pointer. The
/// pointer must sit in a region classified as a
/// stack; a pointer in a guard region is the
/// overflow case and reports `NotAStack` with the
/// guard kind.
pub fn stack_bounds6(regions: &RegionMap5, sp: u64) -> Result<StackBounds6, StackError6> {
    let (region, _) = regions
        .lookup(sp)
        .ok_or(StackError6::NotMapped { sp })?;
    if region.kind != RegionKind5::Stack {
        return Err(StackError6::NotAStack {
            sp,
            kind: region.kind,
        });
    }
    let below = regions
        .regions()
        .iter()
        .filter(|candidate| candidate.end <= region.start)
        .max_by_key(|candidate| candidate.end);
    let (guard_below, growth_room) = match below {
        Some(candidate) if candidate.end == region.start => {
            if candidate.kind == RegionKind5::Guard {
                (true, 0)
            } else {
                (false, 0)
            }
        }
        Some(candidate) => (false, region.start - candidate.end),
        None => (false, region.start),
    };
    Ok(StackBounds6 {
        region_start: region.start,
        region_end: region.end,
        sp,
        used_bytes: region.end - sp,
        remaining_bytes: sp - region.start,
        guard_below,
        growth_room,
    })
}

/// Validate a frame chain's stack pointers, innermost
/// first: every frame pointer inside the stack,
/// 16-byte aligned (the ARM64 stack discipline),
/// and non-decreasing as the chain walks outward.
pub fn validate_frame_chain6(
    bounds: &StackBounds6,
    frame_sps: &[u64],
) -> Result<(), StackError6> {
    let mut previous: Option<u64> = None;
    for &frame_sp in frame_sps {
        if frame_sp < bounds.region_start || frame_sp >= bounds.region_end {
            return Err(StackError6::FrameOutOfBounds { frame_sp });
        }
        if frame_sp % 16 != 0 {
            return Err(StackError6::FrameMisaligned { frame_sp });
        }
        if let Some(previous_sp) = previous {
            if frame_sp < previous_sp {
                return Err(StackError6::FrameOrder {
                    frame_sp,
                    previous: previous_sp,
                });
            }
        }
        previous = Some(frame_sp);
    }
    Ok(())
}

/// One thread's line in a stack report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadStack6 {
    pub thread_id: u64,
    pub bounds: Result<StackBounds6, StackError6>,
}

/// Stack bounds for many threads at once, plus the
/// tightest remaining stack among the healthy ones
/// (the thread closest to overflow).
pub fn thread_stack_report6(
    regions: &RegionMap5,
    threads: &[(u64, u64)],
) -> (Vec<ThreadStack6>, Option<(u64, u64)>) {
    let mut report = Vec::new();
    let mut tightest: Option<(u64, u64)> = None;
    for &(thread_id, sp) in threads {
        let bounds = stack_bounds6(regions, sp);
        if let Ok(bounds) = &bounds {
            match tightest {
                Some((_, remaining)) if remaining <= bounds.remaining_bytes => {}
                _ => tightest = Some((thread_id, bounds.remaining_bytes)),
            }
        }
        report.push(ThreadStack6 { thread_id, bounds });
    }
    (report, tightest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GuestAddr, Mapping, PROT_EXEC, PROT_NONE, PROT_READ, PROT_WRITE};

    const R: u32 = PROT_READ;
    const W: u32 = PROT_WRITE;
    const X: u32 = PROT_EXEC;

    fn entry6(start: u64, end: u64, prot: u32, max_prot: u32, backing: Backing6) -> MapEntry6 {
        MapEntry6 {
            start,
            end,
            prot,
            max_prot,
            backing,
        }
    }

    fn tree6() -> SubmapTree6 {
        let root = VmMap6 {
            id: 1,
            entries: vec![
                entry6(0x1000, 0x3000, R, R | X, Backing6::Object { object: 10, offset: 0 }),
                entry6(
                    0x4000,
                    0x8000,
                    R | W,
                    R | W,
                    Backing6::Submap { map: 2, offset: 0 },
                ),
                entry6(
                    0x9000,
                    0xa000,
                    R,
                    R,
                    Backing6::Submap { map: 2, offset: 0x1000 },
                ),
            ],
        };
        let shared = VmMap6 {
            id: 2,
            entries: vec![
                entry6(0x0, 0x2000, R | W, R | W | X, Backing6::Object { object: 20, offset: 0 }),
                entry6(
                    0x2000,
                    0x3000,
                    R | W,
                    R | W | X,
                    Backing6::Object { object: 20, offset: 0x2000 },
                ),
                entry6(0x3000, 0x4000, R | W | X, R | W | X, Backing6::Object { object: 21, offset: 0 }),
            ],
        };
        SubmapTree6::build(vec![root, shared], 1).unwrap()
    }

    #[test]
    fn lookup_direct_and_through_submap() {
        let tree = tree6();
        let direct = tree.lookup(0x1500).unwrap();
        assert_eq!(direct.object, 10);
        assert_eq!(direct.object_offset, 0x500);
        assert_eq!(direct.effective_prot, R);
        assert_eq!(direct.depth, 0);
        assert_eq!((direct.leaf_start, direct.leaf_end), (0x1000, 0x3000));
        // Through the first submap window.
        let resolved = tree.lookup(0x4500).unwrap();
        assert_eq!(resolved.object, 20);
        assert_eq!(resolved.object_offset, 0x500);
        assert_eq!(resolved.depth, 1);
        assert_eq!((resolved.leaf_start, resolved.leaf_end), (0x4000, 0x6000));
        // The second window views the same submap at
        // a different offset, clipped to its size.
        let resolved = tree.lookup(0x9500).unwrap();
        assert_eq!(resolved.object, 20);
        assert_eq!(resolved.object_offset, 0x1500);
        assert_eq!((resolved.leaf_start, resolved.leaf_end), (0x9000, 0xa000));
        // Unmapped holes refuse.
        assert_eq!(tree.lookup(0x3500), Err(SubmapError6::NotMapped { addr: 0x3500 }));
        assert_eq!(tree.lookup(0x8500), Err(SubmapError6::NotMapped { addr: 0x8500 }));
    }

    #[test]
    fn protection_inheritance_caps_child() {
        let tree = tree6();
        // Object 21's entry allows R|W|X, but the
        // parent entry caps at R|W.
        let resolved = tree.lookup(0x7500).unwrap();
        assert_eq!(resolved.object, 21);
        assert_eq!(resolved.effective_prot, R | W);
        assert_eq!(resolved.max_prot, R | W);
        // The read-only window caps object 20 to R.
        let resolved = tree.lookup(0x9500).unwrap();
        assert_eq!(resolved.effective_prot, R);
        assert_eq!(resolved.max_prot, R);
    }

    #[test]
    fn protect_respects_inherited_max() {
        let mut tree = tree6();
        // Raising past the inherited cap refuses.
        assert_eq!(
            tree.protect(0x7500, R | W | X),
            Err(SubmapError6::ProtectionExceedsMax {
                addr: 0x7500,
                requested: R | W | X,
                allowed: R | W,
            })
        );
        // Lowering inside the cap works and shows in
        // later lookups through both windows: the
        // leaf entry is shared.
        let resolved = tree.protect(0x4500, R).unwrap();
        assert_eq!(resolved.effective_prot, R);
        assert_eq!(tree.lookup(0x9500).unwrap().effective_prot, R);
        // Direct entries obey their own max.
        assert!(tree.protect(0x1500, R | X).is_ok());
        assert!(matches!(
            tree.protect(0x1500, R | W),
            Err(SubmapError6::ProtectionExceedsMax { .. })
        ));
    }

    #[test]
    fn flatten_walks_windows_and_coalesces() {
        let tree = tree6();
        let regions = tree.flatten();
        assert_eq!(
            regions,
            vec![
                EffectiveRegion6 { start: 0x1000, end: 0x3000, object: 10, object_offset: 0, prot: R },
                // The two object-20 entries coalesce:
                // same object, continuous offsets, same
                // effective protection.
                EffectiveRegion6 { start: 0x4000, end: 0x7000, object: 20, object_offset: 0, prot: R | W },
                EffectiveRegion6 { start: 0x7000, end: 0x8000, object: 21, object_offset: 0, prot: R | W },
                EffectiveRegion6 { start: 0x9000, end: 0xa000, object: 20, object_offset: 0x1000, prot: R },
            ]
        );
        assert_eq!(
            tree.bytes_by_effective_prot(),
            vec![(R, 0x3000), (R | W, 0x4000)]
        );
    }

    #[test]
    fn build_refuses_cycles_unknown_and_overlap() {
        let cyclic = vec![
            VmMap6 {
                id: 1,
                entries: vec![entry6(0, 0x1000, R, R, Backing6::Submap { map: 2, offset: 0 })],
            },
            VmMap6 {
                id: 2,
                entries: vec![entry6(0, 0x1000, R, R, Backing6::Submap { map: 1, offset: 0 })],
            },
        ];
        assert_eq!(SubmapTree6::build(cyclic, 1).err(), Some(SubmapError6::Cycle(1)));
        let unknown = vec![VmMap6 {
            id: 1,
            entries: vec![entry6(0, 0x1000, R, R, Backing6::Submap { map: 9, offset: 0 })],
        }];
        assert_eq!(SubmapTree6::build(unknown, 1).err(), Some(SubmapError6::UnknownMap(9)));
        let overlap = vec![VmMap6 {
            id: 1,
            entries: vec![
                entry6(0, 0x2000, R, R, Backing6::Object { object: 1, offset: 0 }),
                entry6(0x1000, 0x3000, R, R, Backing6::Object { object: 1, offset: 0 }),
            ],
        }];
        assert!(matches!(
            SubmapTree6::build(overlap, 1),
            Err(SubmapError6::Overlap { .. })
        ));
        // Protection above its own max is a bad entry.
        let bad = vec![VmMap6 {
            id: 1,
            entries: vec![entry6(0, 0x1000, R | W, R, Backing6::Object { object: 1, offset: 0 })],
        }];
        assert!(matches!(
            SubmapTree6::build(bad, 1),
            Err(SubmapError6::BadRange { .. })
        ));
        // A chain past the depth cap refuses.
        let mut maps = Vec::new();
        for id in 1..=20u64 {
            let backing = if id == 20 {
                Backing6::Object { object: 1, offset: 0 }
            } else {
                Backing6::Submap { map: id + 1, offset: 0 }
            };
            maps.push(VmMap6 {
                id,
                entries: vec![entry6(0, 0x1000, R, R, backing)],
            });
        }
        assert_eq!(SubmapTree6::build(maps, 1).err(), Some(SubmapError6::TooDeep));
    }

    fn mapping6(name: &str, addr: u64, size: u64, prot: u32) -> Mapping {
        Mapping {
            name: name.to_string(),
            addr: GuestAddr(addr),
            size,
            prot,
        }
    }

    fn regions6() -> RegionMap5 {
        RegionMap5::from_mappings(&[
            mapping6("guard", 0x0, 0x1000, PROT_NONE),
            mapping6("main stack", 0x1000, 0x8000, R | W),
            mapping6("heap", 0x10000, 0x1000, R | W),
            mapping6("worker stack", 0x20000, 0x8000, R | W),
        ])
        .unwrap()
    }

    #[test]
    fn stack_bounds_with_guard_and_gap() {
        let regions = regions6();
        let bounds = stack_bounds6(&regions, 0x8000).unwrap();
        assert_eq!(bounds.region_start, 0x1000);
        assert_eq!(bounds.region_end, 0x9000);
        assert_eq!(bounds.used_bytes, 0x1000);
        assert_eq!(bounds.remaining_bytes, 0x7000);
        assert_eq!(bounds.remaining_pages(), 7);
        assert!(bounds.guard_below);
        assert_eq!(bounds.growth_room, 0);
        // The worker stack has an unmapped gap below
        // to grow into.
        let bounds = stack_bounds6(&regions, 0x27000).unwrap();
        assert!(!bounds.guard_below);
        assert_eq!(bounds.growth_room, 0xf000);
        assert_eq!(bounds.remaining_bytes, 0x7000);
    }

    #[test]
    fn stack_bounds_refuse_non_stacks() {
        let regions = regions6();
        // A stack pointer in the guard region is the
        // overflow case.
        assert_eq!(
            stack_bounds6(&regions, 0x800),
            Err(StackError6::NotAStack { sp: 0x800, kind: RegionKind5::Guard })
        );
        assert_eq!(
            stack_bounds6(&regions, 0x10800),
            Err(StackError6::NotAStack { sp: 0x10800, kind: RegionKind5::Heap })
        );
        assert_eq!(
            stack_bounds6(&regions, 0x50000),
            Err(StackError6::NotMapped { sp: 0x50000 })
        );
    }

    #[test]
    fn frame_chain_validation() {
        let regions = regions6();
        let bounds = stack_bounds6(&regions, 0x8000).unwrap();
        assert!(validate_frame_chain6(&bounds, &[0x7f00, 0x7f80, 0x7f80]).is_ok());
        assert!(validate_frame_chain6(&bounds, &[]).is_ok());
        assert_eq!(
            validate_frame_chain6(&bounds, &[0x9000]),
            Err(StackError6::FrameOutOfBounds { frame_sp: 0x9000 })
        );
        assert_eq!(
            validate_frame_chain6(&bounds, &[0x0800]),
            Err(StackError6::FrameOutOfBounds { frame_sp: 0x0800 })
        );
        assert_eq!(
            validate_frame_chain6(&bounds, &[0x7f08]),
            Err(StackError6::FrameMisaligned { frame_sp: 0x7f08 })
        );
        assert_eq!(
            validate_frame_chain6(&bounds, &[0x7f80, 0x7f00]),
            Err(StackError6::FrameOrder { frame_sp: 0x7f00, previous: 0x7f80 })
        );
    }

    #[test]
    fn thread_stack_report_finds_tightest() {
        let regions = regions6();
        let (report, tightest) =
            thread_stack_report6(&regions, &[(1, 0x8000), (2, 0x27000), (3, 0x21000), (4, 0x800)]);
        assert_eq!(report.len(), 4);
        assert!(report[0].bounds.is_ok());
        assert!(report[3].bounds.is_err());
        assert_eq!(tightest, Some((3, 0x1000)));
    }
}
