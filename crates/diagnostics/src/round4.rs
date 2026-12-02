//! Diagnostics round 4 (Milestone 80): crash-report
//! symbolication over a binary image list with ASLR
//! slide adjustment, memory-pressure event coalescing
//! with resident-set and purgeable-memory accounting,
//! retain-cycle detection over the allocation graph
//! (Tarjan strongly connected components, rooted vs
//! leaked cycles), and MetricKit-style histogram
//! percentiles. Round 3 grouped crashes by signature
//! and computed reachability over allocation records;
//! this round resolves addresses the way a crash
//! reporter does and names the cycles that leak.

use std::collections::{HashMap, HashSet};

use crate::crash::{CrashReport, StackFrame};
use crate::leaks::Allocation;
use crate::symbolication::Symbol;

// ---------------------------------------------------------------------
// Symbolication over an image list with slides
// ---------------------------------------------------------------------

/// One loaded binary image: where it landed at runtime
/// (`base`), how far that is from its preferred address
/// (`slide`), and its symbol table in preferred
/// addresses.
#[derive(Debug, Clone)]
pub struct Image4 {
    pub name: String,
    pub base: u64,
    pub slide: u64,
    pub size: u64,
    pub symbols: Vec<Symbol>,
}

/// One symbolicated frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame4 {
    pub address: u64,
    pub image: Option<String>,
    pub symbol: Option<String>,
    /// Offset from the symbol start (or from the image
    /// base when no symbol covers the address).
    pub offset: u64,
    /// Address in the image's preferred layout:
    /// `address - slide`.
    pub file_offset: Option<u64>,
}

/// Symbolicate one runtime address against the image
/// list: find the image whose runtime range contains
/// it, unslide to the preferred address, and take the
/// nearest symbol at or below it. An address in no
/// image reports no image; an address before an
/// image's first symbol reports the image with the
/// offset from its base.
pub fn symbolicate4(images: &[Image4], address: u64) -> Frame4 {
    let image = images
        .iter()
        .find(|img| address >= img.base && address < img.base.saturating_add(img.size));
    let Some(image) = image else {
        return Frame4 {
            address,
            image: None,
            symbol: None,
            offset: 0,
            file_offset: None,
        };
    };
    let preferred = address.wrapping_sub(image.slide);
    let symbol = image
        .symbols
        .iter()
        .filter(|s| s.address <= preferred)
        .max_by_key(|s| s.address);
    match symbol {
        Some(symbol) => Frame4 {
            address,
            image: Some(image.name.clone()),
            symbol: Some(symbol.name.clone()),
            offset: preferred - symbol.address,
            file_offset: Some(preferred),
        },
        None => Frame4 {
            address,
            image: Some(image.name.clone()),
            symbol: None,
            offset: address - image.base,
            file_offset: Some(preferred),
        },
    }
}

/// Symbolicate every frame of a crash report. Frames
/// that already carry a function name keep it when the
/// image list cannot do better.
pub fn symbolicate_report4(images: &[Image4], report: &CrashReport) -> Vec<Frame4> {
    report
        .frames
        .iter()
        .map(|frame: &StackFrame| {
            let mut resolved = symbolicate4(images, frame.address);
            if resolved.symbol.is_none() {
                resolved.symbol = frame.function.clone();
            }
            resolved
        })
        .collect()
}

/// Count frames that resolved to a symbol.
pub fn resolved_count4(frames: &[Frame4]) -> usize {
    frames.iter().filter(|f| f.symbol.is_some()).count()
}

// ---------------------------------------------------------------------
// Memory pressure coalescing and resident-set accounting
// ---------------------------------------------------------------------

/// `DISPATCH_MEMORYPRESSURE` levels, ordered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PressureLevel4 {
    Normal = 0,
    Warning = 1,
    Critical = 2,
}

/// One delivered pressure event: the highest level seen
/// in its coalescing window and how many posts folded
/// into it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PressureEvent4 {
    pub level: PressureLevel4,
    pub folded: u64,
    pub delivered_at_ms: u64,
}

/// Coalesces pressure posts inside a caller-clock
/// window: the first post opens a window, later posts
/// in the window fold into it keeping the highest
/// level, and `poll` at or after the window end
/// delivers one event.
pub struct PressureCoalescer4 {
    window_ms: u64,
    pending: Option<(PressureLevel4, u64, u64)>, // level, folded, window end
}

impl PressureCoalescer4 {
    pub fn new(window_ms: u64) -> Self {
        Self {
            window_ms,
            pending: None,
        }
    }

    pub fn post(&mut self, level: PressureLevel4, now_ms: u64) {
        match &mut self.pending {
            Some((pending_level, folded, _)) => {
                *pending_level = (*pending_level).max(level);
                *folded += 1;
            }
            None => {
                self.pending = Some((level, 1, now_ms.saturating_add(self.window_ms)));
            }
        }
    }

    pub fn poll(&mut self, now_ms: u64) -> Option<PressureEvent4> {
        let (level, folded, end) = self.pending?;
        if now_ms < end {
            return None;
        }
        self.pending = None;
        Some(PressureEvent4 {
            level,
            folded,
            delivered_at_ms: now_ms,
        })
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }
}

/// One subsystem's resident bytes, split the way
/// purgeable memory splits: plain resident, purgeable
/// nonvolatile (kept until critical pressure), and
/// purgeable volatile (first to go).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResidentBucket4 {
    pub resident: usize,
    pub purgeable_nonvolatile: usize,
    pub purgeable_volatile: usize,
}

impl ResidentBucket4 {
    pub fn total(&self) -> usize {
        self.resident + self.purgeable_nonvolatile + self.purgeable_volatile
    }
}

/// What one purge freed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PurgeReport4 {
    pub freed_volatile: usize,
    pub freed_nonvolatile: usize,
    pub remaining: usize,
}

/// Resident-set accounting per subsystem with purge
/// behavior by pressure level: Warning frees volatile
/// purgeable bytes, Critical also frees nonvolatile
/// purgeable bytes, Normal frees nothing. Plain
/// resident bytes are never purged. Jetsam candidates
/// rank subsystems by ascending priority, then
/// descending resident bytes.
pub struct ResidentSet4 {
    buckets: HashMap<String, ResidentBucket4>,
    priorities: HashMap<String, i32>,
}

impl Default for ResidentSet4 {
    fn default() -> Self {
        Self::new()
    }
}

impl ResidentSet4 {
    pub fn new() -> Self {
        Self {
            buckets: HashMap::new(),
            priorities: HashMap::new(),
        }
    }

    pub fn set_priority(&mut self, subsystem: &str, priority: i32) {
        self.priorities.insert(subsystem.to_string(), priority);
    }

    pub fn add_resident(&mut self, subsystem: &str, bytes: usize) {
        self.buckets
            .entry(subsystem.to_string())
            .or_default()
            .resident += bytes;
    }

    pub fn add_purgeable(&mut self, subsystem: &str, bytes: usize, volatile: bool) {
        let bucket = self.buckets.entry(subsystem.to_string()).or_default();
        if volatile {
            bucket.purgeable_volatile += bytes;
        } else {
            bucket.purgeable_nonvolatile += bytes;
        }
    }

    /// Move purgeable bytes between volatile and
    /// nonvolatile (the `VM_PURGABLE_SET_STATE` move).
    /// Returns the bytes actually moved.
    pub fn set_volatile(&mut self, subsystem: &str, bytes: usize, volatile: bool) -> usize {
        let Some(bucket) = self.buckets.get_mut(subsystem) else {
            return 0;
        };
        if volatile {
            let moved = bytes.min(bucket.purgeable_nonvolatile);
            bucket.purgeable_nonvolatile -= moved;
            bucket.purgeable_volatile += moved;
            moved
        } else {
            let moved = bytes.min(bucket.purgeable_volatile);
            bucket.purgeable_volatile -= moved;
            bucket.purgeable_nonvolatile += moved;
            moved
        }
    }

    pub fn bucket(&self, subsystem: &str) -> Option<&ResidentBucket4> {
        self.buckets.get(subsystem)
    }

    pub fn total_bytes(&self) -> usize {
        self.buckets.values().map(|b| b.total()).sum()
    }

    pub fn purge(&mut self, level: PressureLevel4) -> PurgeReport4 {
        let mut report = PurgeReport4::default();
        if level == PressureLevel4::Normal {
            report.remaining = self.total_bytes();
            return report;
        }
        for bucket in self.buckets.values_mut() {
            report.freed_volatile += bucket.purgeable_volatile;
            bucket.purgeable_volatile = 0;
            if level == PressureLevel4::Critical {
                report.freed_nonvolatile += bucket.purgeable_nonvolatile;
                bucket.purgeable_nonvolatile = 0;
            }
        }
        report.remaining = self.total_bytes();
        report
    }

    /// Subsystems in jetsam order: lowest priority
    /// first, ties to the largest resident set.
    pub fn jetsam_candidates(&self) -> Vec<String> {
        let mut names: Vec<String> = self.buckets.keys().cloned().collect();
        names.sort_by(|a, b| {
            let pa = self.priorities.get(a).copied().unwrap_or(0);
            let pb = self.priorities.get(b).copied().unwrap_or(0);
            pa.cmp(&pb).then_with(|| {
                self.buckets[b]
                    .total()
                    .cmp(&self.buckets[a].total())
                    .then(a.cmp(b))
            })
        });
        names
    }
}

// ---------------------------------------------------------------------
// Retain-cycle detection
// ---------------------------------------------------------------------

/// One retain cycle: a strongly connected component
/// with more than one member, or a self-retaining
/// allocation. A cycle reachable from a root is still
/// referenced; an unrooted cycle leaks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cycle4 {
    pub members: Vec<u64>,
    pub bytes: usize,
    pub rooted: bool,
    /// Retain edges inside the cycle: weakening any one
    /// of them breaks the cycle.
    pub internal_edges: usize,
}

/// The allocation graph: allocations, retain edges
/// (from, to), and root allocation ids (reachable
/// from globals or the stack).
pub struct AllocGraph4 {
    allocations: HashMap<u64, Allocation>,
    edges: Vec<(u64, u64)>,
    roots: HashSet<u64>,
}

impl Default for AllocGraph4 {
    fn default() -> Self {
        Self::new()
    }
}

impl AllocGraph4 {
    pub fn new() -> Self {
        Self {
            allocations: HashMap::new(),
            edges: Vec::new(),
            roots: HashSet::new(),
        }
    }

    pub fn add(&mut self, allocation: Allocation) {
        self.allocations.insert(allocation.id, allocation);
    }

    pub fn retain(&mut self, from: u64, to: u64) {
        self.edges.push((from, to));
    }

    pub fn add_root(&mut self, id: u64) {
        self.roots.insert(id);
    }

    fn adjacency(&self) -> HashMap<u64, Vec<u64>> {
        let mut adj: HashMap<u64, Vec<u64>> = HashMap::new();
        for (from, to) in &self.edges {
            if self.allocations.contains_key(from) && self.allocations.contains_key(to) {
                adj.entry(*from).or_default().push(*to);
            }
        }
        adj
    }

    fn reachable_from_roots(&self) -> HashSet<u64> {
        let adj = self.adjacency();
        let mut seen: HashSet<u64> = HashSet::new();
        let mut stack: Vec<u64> = self
            .roots
            .iter()
            .copied()
            .filter(|id| self.allocations.contains_key(id))
            .collect();
        while let Some(id) = stack.pop() {
            if seen.insert(id) {
                if let Some(next) = adj.get(&id) {
                    stack.extend(next.iter().copied());
                }
            }
        }
        seen
    }

    /// Find retain cycles with Tarjan's algorithm.
    /// Members are sorted; cycles are ordered by their
    /// smallest member.
    pub fn cycles(&self) -> Vec<Cycle4> {
        let adj = self.adjacency();
        let rooted = self.reachable_from_roots();
        let mut index_counter = 0u64;
        let mut indices: HashMap<u64, u64> = HashMap::new();
        let mut lowlink: HashMap<u64, u64> = HashMap::new();
        let mut on_stack: HashSet<u64> = HashSet::new();
        let mut stack: Vec<u64> = Vec::new();
        let mut components: Vec<Vec<u64>> = Vec::new();

        fn strong_connect(
            v: u64,
            adj: &HashMap<u64, Vec<u64>>,
            index_counter: &mut u64,
            indices: &mut HashMap<u64, u64>,
            lowlink: &mut HashMap<u64, u64>,
            on_stack: &mut HashSet<u64>,
            stack: &mut Vec<u64>,
            components: &mut Vec<Vec<u64>>,
        ) {
            indices.insert(v, *index_counter);
            lowlink.insert(v, *index_counter);
            *index_counter += 1;
            stack.push(v);
            on_stack.insert(v);
            if let Some(neighbors) = adj.get(&v) {
                for &w in neighbors {
                    if !indices.contains_key(&w) {
                        strong_connect(
                            w,
                            adj,
                            index_counter,
                            indices,
                            lowlink,
                            on_stack,
                            stack,
                            components,
                        );
                        let lw = lowlink[&w];
                        let lv = lowlink[&v];
                        lowlink.insert(v, lv.min(lw));
                    } else if on_stack.contains(&w) {
                        let iw = indices[&w];
                        let lv = lowlink[&v];
                        lowlink.insert(v, lv.min(iw));
                    }
                }
            }
            if lowlink[&v] == indices[&v] {
                let mut component = Vec::new();
                loop {
                    let w = stack.pop().expect("component member");
                    on_stack.remove(&w);
                    component.push(w);
                    if w == v {
                        break;
                    }
                }
                components.push(component);
            }
        }

        let mut ids: Vec<u64> = self.allocations.keys().copied().collect();
        ids.sort();
        for id in ids {
            if !indices.contains_key(&id) {
                strong_connect(
                    id,
                    &adj,
                    &mut index_counter,
                    &mut indices,
                    &mut lowlink,
                    &mut on_stack,
                    &mut stack,
                    &mut components,
                );
            }
        }

        let mut cycles = Vec::new();
        for mut component in components {
            let self_loop = component.len() == 1
                && adj
                    .get(&component[0])
                    .map(|next| next.contains(&component[0]))
                    .unwrap_or(false);
            if component.len() < 2 && !self_loop {
                continue;
            }
            component.sort();
            let member_set: HashSet<u64> = component.iter().copied().collect();
            let internal_edges = self
                .edges
                .iter()
                .filter(|(from, to)| member_set.contains(from) && member_set.contains(to))
                .count();
            let bytes = component
                .iter()
                .map(|id| self.allocations[id].size)
                .sum();
            let is_rooted = component.iter().any(|id| rooted.contains(id));
            cycles.push(Cycle4 {
                members: component,
                bytes,
                rooted: is_rooted,
                internal_edges,
            });
        }
        cycles.sort_by_key(|c| c.members[0]);
        cycles
    }

    /// Bytes held by unrooted cycles: memory no root
    /// can reach and no release can free.
    pub fn leaked_cycle_bytes(&self) -> usize {
        self.cycles()
            .iter()
            .filter(|c| !c.rooted)
            .map(|c| c.bytes)
            .sum()
    }
}

// ---------------------------------------------------------------------
// MetricKit-style histograms
// ---------------------------------------------------------------------

/// One histogram bucket: values in [start, start+width).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bucket4 {
    pub start: u64,
    pub width: u64,
    pub count: u64,
}

/// A MetricKit-style histogram over millisecond values
/// with percentile estimation by linear interpolation
/// inside the bucket a percentile lands in.
#[derive(Debug, Clone, Default)]
pub struct Histogram4 {
    buckets: Vec<Bucket4>,
    total: u64,
}

impl Histogram4 {
    pub fn new(buckets: Vec<Bucket4>) -> Self {
        let mut buckets = buckets;
        buckets.sort_by_key(|b| b.start);
        let total = buckets.iter().map(|b| b.count).sum();
        Self { buckets, total }
    }

    /// Build from raw samples with a fixed bucket width.
    pub fn from_samples(samples: &[u64], width: u64) -> Self {
        let width = width.max(1);
        let mut counts: HashMap<u64, u64> = HashMap::new();
        for sample in samples {
            *counts.entry(sample / width * width).or_insert(0) += 1;
        }
        let buckets = counts
            .into_iter()
            .map(|(start, count)| Bucket4 {
                start,
                width,
                count,
            })
            .collect();
        Self::new(buckets)
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    pub fn buckets(&self) -> &[Bucket4] {
        &self.buckets
    }

    /// The p-th percentile (0..=100), interpolated
    /// inside its bucket. An empty histogram reports 0.
    pub fn percentile(&self, p: f64) -> f64 {
        if self.total == 0 || self.buckets.is_empty() {
            return 0.0;
        }
        let p = p.clamp(0.0, 100.0);
        let rank = p / 100.0 * self.total as f64;
        let mut seen = 0u64;
        for bucket in &self.buckets {
            if bucket.count == 0 {
                continue;
            }
            let before = seen;
            seen += bucket.count;
            if rank <= seen as f64 {
                let into = (rank - before as f64) / bucket.count as f64;
                return bucket.start as f64 + into * bucket.width as f64;
            }
        }
        let last = self.buckets.last().expect("non-empty");
        (last.start + last.width) as f64
    }

    /// Fraction of samples at or above `threshold`
    /// (whole buckets count when their start reaches
    /// the threshold; a straddling bucket counts its
    /// above-threshold share linearly).
    pub fn fraction_at_least(&self, threshold: u64) -> f64 {
        if self.total == 0 {
            return 0.0;
        }
        let mut above = 0.0f64;
        for bucket in &self.buckets {
            let end = bucket.start + bucket.width;
            if end <= threshold {
                continue;
            }
            if bucket.start >= threshold {
                above += bucket.count as f64;
            } else {
                let share = (end - threshold) as f64 / bucket.width as f64;
                above += bucket.count as f64 * share;
            }
        }
        above / self.total as f64
    }
}

/// Percentile summary of one metric payload.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricSummary4 {
    pub samples: u64,
    pub p50: f64,
    pub p90: f64,
    pub p99: f64,
}

pub fn summarize_metric4(histogram: &Histogram4) -> MetricSummary4 {
    MetricSummary4 {
        samples: histogram.total(),
        p50: histogram.percentile(50.0),
        p90: histogram.percentile(90.0),
        p99: histogram.percentile(99.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn images() -> Vec<Image4> {
        vec![
            Image4 {
                name: "App".into(),
                base: 0x1_0000_0000,
                slide: 0x4000,
                size: 0x1_0000,
                symbols: vec![
                    Symbol::new(0x1_0000_0000, "main", "main.rs", 10),
                    Symbol::new(0x1_0000_1000, "render", "render.rs", 42),
                ],
            },
            Image4 {
                name: "Lib".into(),
                base: 0x2_0000_0000,
                slide: 0,
                size: 0x8000,
                symbols: vec![Symbol::new(0x2_0000_0800, "helper", "lib.rs", 7)],
            },
        ]
    }

    #[test]
    fn symbolication_unslides_and_finds_nearest_symbol() {
        let images = images();
        // render at preferred 0x100001000, runtime
        // 0x100005000 with slide 0x4000; +0x20 into it.
        let frame = symbolicate4(&images, 0x1_0000_5020);
        assert_eq!(frame.image.as_deref(), Some("App"));
        assert_eq!(frame.symbol.as_deref(), Some("render"));
        assert_eq!(frame.offset, 0x20);
        assert_eq!(frame.file_offset, Some(0x1_0000_1020));
        // Before the first symbol of Lib: image known,
        // offset from base.
        let frame = symbolicate4(&images, 0x2_0000_0100);
        assert_eq!(frame.image.as_deref(), Some("Lib"));
        assert_eq!(frame.symbol, None);
        assert_eq!(frame.offset, 0x100);
        // In no image.
        let frame = symbolicate4(&images, 0x9_0000_0000);
        assert_eq!(frame.image, None);
        // Report symbolication keeps a captured name
        // when the image list cannot resolve.
        let report = CrashReport {
            reason: "SIGSEGV".into(),
            code: 11,
            thread_id: Some(1),
            frames: vec![
                StackFrame {
                    address: 0x1_0000_5020,
                    function: None,
                    file: None,
                    line: None,
                },
                StackFrame {
                    address: 0x9_0000_0000,
                    function: Some("captured".into()),
                    file: None,
                    line: None,
                },
            ],
            note: String::new(),
        };
        let frames = symbolicate_report4(&images, &report);
        assert_eq!(resolved_count4(&frames), 2);
        assert_eq!(frames[1].symbol.as_deref(), Some("captured"));
    }

    #[test]
    fn pressure_coalescing_keeps_highest_level() {
        let mut coalescer = PressureCoalescer4::new(100);
        coalescer.post(PressureLevel4::Warning, 0);
        coalescer.post(PressureLevel4::Critical, 50);
        coalescer.post(PressureLevel4::Normal, 80);
        assert_eq!(coalescer.poll(99), None);
        let event = coalescer.poll(100).unwrap();
        assert_eq!(event.level, PressureLevel4::Critical);
        assert_eq!(event.folded, 3);
        assert!(!coalescer.has_pending());
        // A later post opens a fresh window.
        coalescer.post(PressureLevel4::Warning, 200);
        assert_eq!(coalescer.poll(300).unwrap().level, PressureLevel4::Warning);
    }

    #[test]
    fn resident_set_purge_levels_and_jetsam_order() {
        let mut set = ResidentSet4::new();
        set.add_resident("cache", 100);
        set.add_purgeable("cache", 50, true);
        set.add_purgeable("cache", 30, false);
        set.add_resident("ui", 200);
        set.set_priority("cache", 1);
        set.set_priority("ui", 5);
        assert_eq!(set.total_bytes(), 380);
        // Moving 10 nonvolatile bytes to volatile.
        assert_eq!(set.set_volatile("cache", 10, true), 10);
        let bucket = set.bucket("cache").unwrap();
        assert_eq!(bucket.purgeable_volatile, 60);
        assert_eq!(bucket.purgeable_nonvolatile, 20);
        // Warning frees volatile only.
        let report = set.purge(PressureLevel4::Warning);
        assert_eq!(report.freed_volatile, 60);
        assert_eq!(report.freed_nonvolatile, 0);
        assert_eq!(report.remaining, 320);
        // Critical frees the rest of the purgeable set.
        let report = set.purge(PressureLevel4::Critical);
        assert_eq!(report.freed_nonvolatile, 20);
        assert_eq!(report.remaining, 300);
        // Jetsam: lowest priority first.
        assert_eq!(
            set.jetsam_candidates(),
            vec!["cache".to_string(), "ui".to_string()]
        );
    }

    #[test]
    fn retain_cycles_rooted_vs_leaked() {
        let mut graph = AllocGraph4::new();
        for id in 1..=6 {
            graph.add(Allocation::new(id, (id * 100) as usize, "test"));
        }
        // Cycle 1 -> 2 -> 3 -> 1, rooted at 1.
        graph.retain(1, 2);
        graph.retain(2, 3);
        graph.retain(3, 1);
        graph.add_root(1);
        // Cycle 4 -> 5 -> 4, unrooted: a leak.
        graph.retain(4, 5);
        graph.retain(5, 4);
        // Self-retaining 6, unrooted.
        graph.retain(6, 6);
        let cycles = graph.cycles();
        assert_eq!(cycles.len(), 3);
        assert_eq!(cycles[0].members, vec![1, 2, 3]);
        assert!(cycles[0].rooted);
        assert_eq!(cycles[0].bytes, 600);
        assert_eq!(cycles[0].internal_edges, 3);
        assert_eq!(cycles[1].members, vec![4, 5]);
        assert!(!cycles[1].rooted);
        assert_eq!(cycles[2].members, vec![6]);
        assert_eq!(graph.leaked_cycle_bytes(), 900 + 600);
    }

    #[test]
    fn histogram_percentiles_interpolate() {
        // 100 samples: 50 in [0,10), 40 in [10,20),
        // 10 in [20,30).
        let histogram = Histogram4::new(vec![
            Bucket4 {
                start: 0,
                width: 10,
                count: 50,
            },
            Bucket4 {
                start: 10,
                width: 10,
                count: 40,
            },
            Bucket4 {
                start: 20,
                width: 10,
                count: 10,
            },
        ]);
        assert_eq!(histogram.total(), 100);
        assert_eq!(histogram.percentile(50.0), 10.0);
        assert_eq!(histogram.percentile(90.0), 20.0);
        assert_eq!(histogram.percentile(99.0), 29.0);
        assert_eq!(histogram.percentile(0.0), 0.0);
        assert_eq!(histogram.percentile(100.0), 30.0);
        let summary = summarize_metric4(&histogram);
        assert_eq!(summary.samples, 100);
        assert_eq!(summary.p50, 10.0);
        // Half the samples are >= 10; 30% are >= 15
        // (half of the [10,20) bucket plus [20,30)).
        assert_eq!(histogram.fraction_at_least(10), 0.5);
        assert!((histogram.fraction_at_least(15) - 0.3).abs() < 1e-9);
        // from_samples buckets by width.
        let built = Histogram4::from_samples(&[1, 2, 12, 25], 10);
        assert_eq!(built.total(), 4);
        assert_eq!(built.buckets().len(), 3);
    }
}
