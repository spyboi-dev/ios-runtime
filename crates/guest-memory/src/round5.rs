//! Guest memory round 5 (Milestone 84): VM region
//! accounting with submap traversal (regions sorted
//! and classified from the real mappings, gaps and
//! per-protection totals, and a page walk that
//! coalesces consecutive pages into submaps), and
//! thread-state sampling with backtrace frame
//! validation (frame-pointer chains walked against
//! the region map: alignment, stack bounds, monotonic
//! ascent, and return addresses checked against
//! executable regions). Round 4 tracked residency and
//! copy-on-write sharing; this round accounts for the
//! address space itself and samples what threads are
//! doing in it.

use std::collections::HashMap;

use crate::{GuestMemory, Mapping, MemoryError, PAGE_SIZE, PROT_EXEC, PROT_NONE};

/// What a region is for, from its name and protection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionKind5 {
    Code,
    Data,
    Stack,
    Heap,
    File,
    Guard,
    Unknown,
}

/// One VM region: a mapping with its classified kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region5 {
    pub name: String,
    pub start: u64,
    pub end: u64,
    pub prot: u32,
    pub kind: RegionKind5,
}

impl Region5 {
    pub fn size(&self) -> u64 {
        self.end - self.start
    }

    pub fn contains(&self, addr: u64) -> bool {
        addr >= self.start && addr < self.end
    }
}

fn classify5(mapping: &Mapping) -> RegionKind5 {
    let name = mapping.name.to_lowercase();
    if mapping.prot == PROT_NONE {
        RegionKind5::Guard
    } else if name.contains("stack") {
        RegionKind5::Stack
    } else if name.contains("heap") {
        RegionKind5::Heap
    } else if mapping.prot & PROT_EXEC != 0 {
        RegionKind5::Code
    } else if name.contains("file") {
        RegionKind5::File
    } else if mapping.size == 0 {
        RegionKind5::Unknown
    } else {
        RegionKind5::Data
    }
}

/// The guest address space as sorted regions.
/// Construction refuses overlapping mappings: the
/// accounting below assumes regions tile without
/// overlap.
#[derive(Debug, Clone)]
pub struct RegionMap5 {
    regions: Vec<Region5>,
}

impl RegionMap5 {
    pub fn from_mappings(mappings: &[Mapping]) -> Result<Self, MemoryError> {
        let mut regions: Vec<Region5> = mappings
            .iter()
            .map(|m| Region5 {
                name: m.name.clone(),
                start: m.addr.0,
                end: m.addr.0.saturating_add(m.size),
                prot: m.prot,
                kind: classify5(m),
            })
            .collect();
        regions.sort_by_key(|r| r.start);
        for pair in regions.windows(2) {
            if pair[1].start < pair[0].end {
                return Err(MemoryError::Overlap { addr: pair[1].start });
            }
        }
        Ok(Self { regions })
    }

    pub fn from_memory(memory: &GuestMemory) -> Result<Self, MemoryError> {
        Self::from_mappings(memory.mappings())
    }

    pub fn regions(&self) -> &[Region5] {
        &self.regions
    }

    pub fn region_count(&self) -> usize {
        self.regions.len()
    }

    /// The region containing `addr`, with the offset
    /// into it.
    pub fn lookup(&self, addr: u64) -> Option<(&Region5, u64)> {
        let index = self
            .regions
            .partition_point(|r| r.start <= addr)
            .checked_sub(1)?;
        let region = &self.regions[index];
        if region.contains(addr) {
            Some((region, addr - region.start))
        } else {
            None
        }
    }

    /// Unmapped ranges between consecutive regions.
    pub fn gaps(&self) -> Vec<(u64, u64)> {
        let mut gaps = Vec::new();
        for pair in self.regions.windows(2) {
            if pair[1].start > pair[0].end {
                gaps.push((pair[0].end, pair[1].start));
            }
        }
        gaps
    }

    pub fn largest_gap(&self) -> Option<(u64, u64)> {
        self.gaps().into_iter().max_by_key(|(a, b)| b - a)
    }

    pub fn total_mapped(&self) -> u64 {
        self.regions.iter().map(|r| r.size()).sum()
    }

    /// Mapped bytes per protection value, sorted by
    /// protection.
    pub fn bytes_by_prot(&self) -> Vec<(u32, u64)> {
        let mut totals: HashMap<u32, u64> = HashMap::new();
        for region in &self.regions {
            *totals.entry(region.prot).or_insert(0) += region.size();
        }
        let mut out: Vec<(u32, u64)> = totals.into_iter().collect();
        out.sort_by_key(|(prot, _)| *prot);
        out
    }

    /// Mapped bytes per region kind, in kind order.
    pub fn bytes_by_kind(&self) -> Vec<(RegionKind5, u64)> {
        let order = [
            RegionKind5::Code,
            RegionKind5::Data,
            RegionKind5::Stack,
            RegionKind5::Heap,
            RegionKind5::File,
            RegionKind5::Guard,
            RegionKind5::Unknown,
        ];
        order
            .iter()
            .map(|kind| {
                (
                    *kind,
                    self.regions
                        .iter()
                        .filter(|r| r.kind == *kind)
                        .map(|r| r.size())
                        .sum(),
                )
            })
            .filter(|(_, bytes)| *bytes > 0)
            .collect()
    }

    /// Walk the address space page by page and coalesce
    /// consecutive pages belonging to the same region
    /// into submaps, in address order. Adjacent regions
    /// stay separate submaps even when protections
    /// match: a submap is one region's run of pages.
    pub fn submaps(&self) -> Vec<Submap5> {
        let mut submaps = Vec::new();
        for (index, region) in self.regions.iter().enumerate() {
            let mut page = region.start & !(PAGE_SIZE - 1);
            if page < region.start {
                page += PAGE_SIZE;
            }
            let mut pages = 0u64;
            while page < region.end {
                pages += 1;
                page += PAGE_SIZE;
            }
            // A region smaller than one page still forms
            // one submap covering its bytes.
            if pages == 0 {
                pages = 1;
            }
            submaps.push(Submap5 {
                start: region.start,
                end: region.end,
                region_index: index,
                prot: region.prot,
                pages,
            });
        }
        submaps
    }

    /// Total pages across all regions (page-rounded
    /// per region).
    pub fn total_pages(&self) -> u64 {
        self.submaps().iter().map(|s| s.pages).sum()
    }
}

/// One submap: a region's run of pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submap5 {
    pub start: u64,
    pub end: u64,
    pub region_index: usize,
    pub prot: u32,
    pub pages: u64,
}

// ---------------------------------------------------------------------
// Thread-state sampling
// ---------------------------------------------------------------------

/// A thread's state at sample time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadState5 {
    Running,
    Blocked(String),
    Suspended,
}

/// One validated backtrace frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame5 {
    pub fp: u64,
    pub return_addr: u64,
    /// Name of the region the return address lands in.
    pub region: Option<String>,
    pub in_executable: bool,
}

/// Why a frame-pointer walk stopped early.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Truncation5 {
    MisalignedFp { fp: u64 },
    FpOutOfStack { fp: u64 },
    FpNotIncreasing { fp: u64, previous: u64 },
    ReadFailed { addr: u64 },
    ReturnAddrNotExecutable { return_addr: u64 },
    DepthLimit,
}

/// One thread's sample: its state and its validated
/// backtrace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadSample5 {
    pub thread_id: u64,
    pub state: ThreadState5,
    pub frames: Vec<Frame5>,
    pub truncated: Option<Truncation5>,
}

/// The most frames one walk records.
pub const MAX_FRAMES5: usize = 128;

/// Walk a frame-pointer chain. `read_u64` reads guest
/// memory; the chain lives in `[stack_base,
/// stack_top)`. Each frame pointer must be 8-aligned,
/// inside the stack, and strictly greater than the
/// previous one (the stack grows down, so callers sit
/// at higher addresses). A zero saved frame pointer
/// ends the chain cleanly. Return addresses are
/// checked against the region map: one outside every
/// executable region is recorded and ends the walk,
/// since the chain past it cannot be trusted.
pub fn sample_thread5(
    thread_id: u64,
    state: ThreadState5,
    initial_fp: u64,
    stack_base: u64,
    stack_top: u64,
    regions: &RegionMap5,
    read_u64: &dyn Fn(u64) -> Option<u64>,
) -> ThreadSample5 {
    let mut frames = Vec::new();
    let mut truncated = None;
    let mut fp = initial_fp;
    let mut previous: Option<u64> = None;
    loop {
        if fp == 0 {
            break;
        }
        if frames.len() >= MAX_FRAMES5 {
            truncated = Some(Truncation5::DepthLimit);
            break;
        }
        if fp % 8 != 0 {
            truncated = Some(Truncation5::MisalignedFp { fp });
            break;
        }
        if fp < stack_base || fp + 16 > stack_top {
            truncated = Some(Truncation5::FpOutOfStack { fp });
            break;
        }
        if let Some(prev) = previous {
            if fp <= prev {
                truncated = Some(Truncation5::FpNotIncreasing { fp, previous: prev });
                break;
            }
        }
        let Some(saved_fp) = read_u64(fp) else {
            truncated = Some(Truncation5::ReadFailed { addr: fp });
            break;
        };
        let Some(return_addr) = read_u64(fp + 8) else {
            truncated = Some(Truncation5::ReadFailed { addr: fp + 8 });
            break;
        };
        let (region_name, in_executable) = match regions.lookup(return_addr) {
            Some((region, _)) => (
                Some(region.name.clone()),
                region.prot & PROT_EXEC != 0,
            ),
            None => (None, false),
        };
        frames.push(Frame5 {
            fp,
            return_addr,
            region: region_name,
            in_executable,
        });
        if !in_executable {
            truncated = Some(Truncation5::ReturnAddrNotExecutable { return_addr });
            break;
        }
        previous = Some(fp);
        fp = saved_fp;
    }
    ThreadSample5 {
        thread_id,
        state,
        frames,
        truncated,
    }
}

/// A set of thread samples with aggregate counts.
#[derive(Debug, Clone, Default)]
pub struct SampleSet5 {
    pub threads: Vec<ThreadSample5>,
}

impl SampleSet5 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, sample: ThreadSample5) {
        self.threads.push(sample);
    }

    pub fn running(&self) -> usize {
        self.threads
            .iter()
            .filter(|t| t.state == ThreadState5::Running)
            .count()
    }

    pub fn blocked(&self) -> usize {
        self.threads
            .iter()
            .filter(|t| matches!(t.state, ThreadState5::Blocked(_)))
            .count()
    }

    pub fn suspended(&self) -> usize {
        self.threads
            .iter()
            .filter(|t| t.state == ThreadState5::Suspended)
            .count()
    }

    pub fn truncated_stacks(&self) -> usize {
        self.threads.iter().filter(|t| t.truncated.is_some()).count()
    }

    pub fn total_frames(&self) -> usize {
        self.threads.iter().map(|t| t.frames.len()).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GuestAddr, PROT_READ, PROT_WRITE};

    fn mapping(name: &str, addr: u64, size: u64, prot: u32) -> Mapping {
        Mapping {
            name: name.to_string(),
            addr: GuestAddr(addr),
            size,
            prot,
        }
    }

    fn sample_map() -> RegionMap5 {
        RegionMap5::from_mappings(&[
            mapping("stack", 0x7f00_0000, 0x8_0000, PROT_READ | PROT_WRITE),
            mapping("__TEXT", 0x1_0000_0000, 0x1_0000, PROT_READ | PROT_EXEC),
            mapping("guard", 0x1_0001_0000, 0x1000, PROT_NONE),
            mapping("__DATA", 0x1_0001_1000, 0x2000, PROT_READ | PROT_WRITE),
            mapping("heap", 0x2_0000_0000, 0x1_0000, PROT_READ | PROT_WRITE),
        ])
        .unwrap()
    }

    #[test]
    fn region_map_accounting() {
        let map = sample_map();
        assert_eq!(map.region_count(), 5);
        // Sorted by address regardless of input order.
        assert_eq!(map.regions()[0].name, "stack");
        let (region, offset) = map.lookup(0x1_0000_0100).unwrap();
        assert_eq!(region.name, "__TEXT");
        assert_eq!(region.kind, RegionKind5::Code);
        assert_eq!(offset, 0x100);
        assert!(map.lookup(0x1_0002_0000).is_none(), "gap between __DATA and heap");
        assert_eq!(map.lookup(0x1_0001_0000).unwrap().0.kind, RegionKind5::Guard);
        assert_eq!(map.lookup(0x2_0000_0000).unwrap().0.kind, RegionKind5::Heap);
        assert_eq!(
            map.total_mapped(),
            0x8_0000 + 0x1_0000 + 0x1000 + 0x2000 + 0x1_0000
        );
        let by_prot = map.bytes_by_prot();
        assert!(by_prot.contains(&(PROT_READ | PROT_EXEC, 0x1_0000)));
        assert!(by_prot.contains(&(PROT_NONE, 0x1000)));
        let by_kind = map.bytes_by_kind();
        assert!(by_kind.contains(&(RegionKind5::Code, 0x1_0000)));
        assert!(by_kind.contains(&(RegionKind5::Stack, 0x8_0000)));
        let gaps = map.gaps();
        assert_eq!(gaps.len(), 2, "guard sits flush between __TEXT and __DATA");
        assert_eq!(map.largest_gap(), Some((0x1_0001_3000, 0x2_0000_0000)));

        // Overlapping mappings are refused.
        let overlapping = RegionMap5::from_mappings(&[
            mapping("a", 0x1000, 0x2000, PROT_READ),
            mapping("b", 0x2000, 0x1000, PROT_READ),
        ]);
        assert!(matches!(overlapping, Err(MemoryError::Overlap { .. })));
    }

    #[test]
    fn submap_traversal() {
        let map = sample_map();
        let submaps = map.submaps();
        assert_eq!(submaps.len(), 5);
        assert_eq!(submaps[0].pages, 0x80, "stack: 512 KiB of pages");
        assert_eq!(submaps[1].pages, 0x10);
        assert_eq!(submaps[2].pages, 1);
        assert_eq!(map.total_pages(), 0x80 + 0x10 + 1 + 2 + 0x10);
        // Submaps are in address order and cover their
        // regions exactly.
        for (submap, region) in submaps.iter().zip(map.regions()) {
            assert_eq!(submap.start, region.start);
            assert_eq!(submap.end, region.end);
            assert_eq!(submap.prot, region.prot);
        }
        // A sub-page region still forms one submap.
        let tiny = RegionMap5::from_mappings(&[mapping("tiny", 0x4000, 100, PROT_READ)]).unwrap();
        assert_eq!(tiny.submaps()[0].pages, 1);
    }

    fn stack_reader(words: &[(u64, u64)]) -> impl Fn(u64) -> Option<u64> {
        let map: HashMap<u64, u64> = words.iter().copied().collect();
        move |addr| map.get(&addr).copied()
    }

    #[test]
    fn thread_sampler_validates_frames() {
        let map = sample_map();
        let base = 0x7f00_0000u64;
        let top = base + 0x8_0000;
        // Chain: fp0 -> fp1 -> 0, return addresses in
        // __TEXT.
        let reader = stack_reader(&[
            (base + 0x100, base + 0x200),
            (base + 0x108, 0x1_0000_0040),
            (base + 0x200, 0),
            (base + 0x208, 0x1_0000_0080),
        ]);
        let sample = sample_thread5(
            7,
            ThreadState5::Running,
            base + 0x100,
            base,
            top,
            &map,
            &reader,
        );
        assert_eq!(sample.frames.len(), 2);
        assert!(sample.truncated.is_none());
        assert_eq!(sample.frames[0].region.as_deref(), Some("__TEXT"));
        assert!(sample.frames[0].in_executable);

        // Misaligned frame pointer.
        let sample = sample_thread5(7, ThreadState5::Running, base + 0x101, base, top, &map, &reader);
        assert!(matches!(sample.truncated, Some(Truncation5::MisalignedFp { .. })));
        assert!(sample.frames.is_empty());

        // Chain that does not ascend.
        let reader = stack_reader(&[
            (base + 0x200, base + 0x100),
            (base + 0x208, 0x1_0000_0040),
            (base + 0x100, 0),
            (base + 0x108, 0x1_0000_0080),
        ]);
        let sample = sample_thread5(7, ThreadState5::Running, base + 0x200, base, top, &map, &reader);
        assert_eq!(sample.frames.len(), 1);
        assert!(matches!(
            sample.truncated,
            Some(Truncation5::FpNotIncreasing { .. })
        ));

        // Return address outside executable regions:
        // recorded, then the walk stops.
        let reader = stack_reader(&[
            (base + 0x100, base + 0x200),
            (base + 0x108, 0x1_0001_1800),
            (base + 0x200, 0),
            (base + 0x208, 0x1_0000_0080),
        ]);
        let sample = sample_thread5(7, ThreadState5::Running, base + 0x100, base, top, &map, &reader);
        assert_eq!(sample.frames.len(), 1);
        assert!(!sample.frames[0].in_executable);
        assert_eq!(sample.frames[0].region.as_deref(), Some("__DATA"));
        assert!(matches!(
            sample.truncated,
            Some(Truncation5::ReturnAddrNotExecutable { .. })
        ));

        // Unreadable frame.
        let reader = stack_reader(&[]);
        let sample = sample_thread5(7, ThreadState5::Running, base + 0x100, base, top, &map, &reader);
        assert!(matches!(sample.truncated, Some(Truncation5::ReadFailed { .. })));
    }

    #[test]
    fn sample_set_aggregation() {
        let map = sample_map();
        let base = 0x7f00_0000u64;
        let top = base + 0x8_0000;
        let reader = stack_reader(&[(base + 0x100, 0), (base + 0x108, 0x1_0000_0040)]);
        let mut set = SampleSet5::new();
        set.add(sample_thread5(1, ThreadState5::Running, base + 0x100, base, top, &map, &reader));
        set.add(sample_thread5(
            2,
            ThreadState5::Blocked("futex".to_string()),
            base + 0x100,
            base,
            top,
            &map,
            &reader,
        ));
        set.add(sample_thread5(3, ThreadState5::Suspended, base + 0x101, base, top, &map, &reader));
        assert_eq!(set.running(), 1);
        assert_eq!(set.blocked(), 1);
        assert_eq!(set.suspended(), 1);
        assert_eq!(set.truncated_stacks(), 1);
        assert_eq!(set.total_frames(), 2);
    }
}
