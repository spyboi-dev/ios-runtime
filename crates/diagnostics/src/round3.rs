//! Diagnostics round 3 (Milestone 76): crash grouping by
//! normalized stack signature, hang detection over signpost
//! intervals, memory-graph analysis over allocation records,
//! and launch-time phase accounting.
//!
//! Round 2 groups crashes by reason and code only, so two
//! different bugs behind the same signal land in one bucket.
//! Round 3 groups by a normalized stack signature: the reason,
//! the code, and the top frames with addresses folded away
//! (a symbol name when the frame has one, otherwise the
//! address masked to its page), which is how crash reporters
//! cluster reports of the same bug across builds. Hang
//! detection reads completed signpost intervals two ways: an
//! interval that itself runs past the hang threshold, and a
//! gap between consecutive intervals of the same name, which
//! is the thread being stuck somewhere the signposts do not
//! cover. The memory graph adds reference edges between
//! tracked allocations and computes reachability from roots
//! and retained size, the numbers a memgraph analysis reports.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::crash::{CrashReport, CrashReporter, StackFrame};
use crate::leaks::{Allocation, LeakDetector};
use crate::metrics::SignpostInterval;

/// The normalized key for one frame: its function name when
/// symbolicated, otherwise its address masked down to the
/// 4 KiB page so small code-layout shifts do not split a
/// group. File and line are deliberately excluded; they move
/// between builds.
pub fn frame_key3(frame: &StackFrame) -> String {
    match &frame.function {
        Some(name) if !name.is_empty() => name.clone(),
        _ => format!("addr:{:#x}", frame.address & !0xfff),
    }
}

/// The grouping signature of a crash: `reason#code` followed
/// by the keys of the top `depth` frames, innermost first.
/// `depth` 0 signs by reason and code alone.
pub fn stack_signature3(report: &CrashReport, depth: usize) -> String {
    let mut signature = format!("{}#{}", report.reason, report.code);
    for frame in report.frames.iter().take(depth) {
        signature.push('|');
        signature.push_str(&frame_key3(frame));
    }
    signature
}

/// A stable 16-hex-digit id for a signature (FNV-1a 64), so a
/// group can be named in a report without printing the stack.
pub fn signature_id3(signature: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in signature.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// One signature group of crash reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureGroup3 {
    pub signature: String,
    pub id: String,
    pub count: usize,
    pub first_index: usize,
    pub last_index: usize,
    /// Key of the innermost frame shared by the group, when
    /// the reports have frames and depth is at least 1.
    pub top_frame: Option<String>,
}

impl SignatureGroup3 {
    /// This group's share of `total` reports, 0.0 to 1.0.
    pub fn share(&self, total: usize) -> f64 {
        if total == 0 {
            0.0
        } else {
            self.count as f64 / total as f64
        }
    }
}

/// Group every report in the reporter by stack signature at
/// the given depth, largest group first, ties broken by first
/// appearance.
pub fn group_by_signature3(reporter: &CrashReporter, depth: usize) -> Vec<SignatureGroup3> {
    let mut groups: Vec<SignatureGroup3> = Vec::new();
    for (i, report) in reporter.reports().iter().enumerate() {
        let signature = stack_signature3(report, depth);
        if let Some(group) = groups.iter_mut().find(|g| g.signature == signature) {
            group.count += 1;
            group.last_index = i;
        } else {
            groups.push(SignatureGroup3 {
                id: signature_id3(&signature),
                top_frame: if depth > 0 {
                    report.top_frame().map(frame_key3)
                } else {
                    None
                },
                signature,
                count: 1,
                first_index: i,
                last_index: i,
            });
        }
    }
    groups.sort_by(|a, b| b.count.cmp(&a.count).then(a.first_index.cmp(&b.first_index)));
    groups
}

/// How a hang showed up in the signpost stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HangKind3 {
    /// One interval ran past the threshold by itself.
    LongInterval,
    /// The thread produced no interval of this name for
    /// longer than the threshold: it was stuck outside the
    /// instrumented region.
    Gap,
}

/// One detected hang.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hang3 {
    pub name: String,
    pub start_ns: u64,
    pub duration_ns: u64,
    pub kind: HangKind3,
}

/// Detect hangs in completed signpost intervals. An interval
/// longer than `threshold_ns` is a hang on its own. Between
/// intervals of the same name, a silence longer than the
/// threshold is a gap hang; overlapping or nested intervals
/// of the same name never open a false gap because the gap is
/// measured from the latest end seen so far. Results are
/// ordered by start time.
pub fn detect_hangs3(intervals: &[SignpostInterval], threshold_ns: u64) -> Vec<Hang3> {
    let mut hangs: Vec<Hang3> = Vec::new();
    for interval in intervals {
        let duration = interval.duration_ns();
        if duration > threshold_ns {
            hangs.push(Hang3 {
                name: interval.name.to_string(),
                start_ns: interval.begin_ns,
                duration_ns: duration,
                kind: HangKind3::LongInterval,
            });
        }
    }
    let mut by_name: HashMap<&str, Vec<&SignpostInterval>> = HashMap::new();
    for interval in intervals {
        by_name.entry(interval.name).or_default().push(interval);
    }
    for (name, mut named) in by_name {
        named.sort_by_key(|i| i.begin_ns);
        let mut covered_until: Option<u64> = None;
        for interval in named {
            if let Some(until) = covered_until {
                if interval.begin_ns > until {
                    let gap = interval.begin_ns - until;
                    if gap > threshold_ns {
                        hangs.push(Hang3 {
                            name: name.to_string(),
                            start_ns: until,
                            duration_ns: gap,
                            kind: HangKind3::Gap,
                        });
                    }
                }
            }
            covered_until = Some(match covered_until {
                Some(until) => until.max(interval.end_ns),
                None => interval.end_ns,
            });
        }
    }
    hangs.sort_by(|a, b| {
        a.start_ns
            .cmp(&b.start_ns)
            .then(a.name.cmp(&b.name))
            .then(b.duration_ns.cmp(&a.duration_ns))
    });
    hangs
}

/// Totals over a set of hangs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HangSummary3 {
    pub count: usize,
    pub long_intervals: usize,
    pub gaps: usize,
    pub total_ns: u64,
    pub worst: Option<Hang3>,
}

pub fn summarize_hangs3(hangs: &[Hang3]) -> HangSummary3 {
    let mut summary = HangSummary3 {
        count: hangs.len(),
        ..HangSummary3::default()
    };
    for hang in hangs {
        match hang.kind {
            HangKind3::LongInterval => summary.long_intervals += 1,
            HangKind3::Gap => summary.gaps += 1,
        }
        summary.total_ns += hang.duration_ns;
        if summary
            .worst
            .as_ref()
            .is_none_or(|w| hang.duration_ns > w.duration_ns)
        {
            summary.worst = Some(hang.clone());
        }
    }
    summary
}

/// A reference graph over tracked allocations: nodes are
/// allocations, edges are references from one allocation to
/// another, roots are allocations reachable from outside the
/// graph (globals, stack, registers). Reachability from the
/// roots separates live memory from leaked cycles, and
/// retained size says how much memory each node keeps alive.
#[derive(Debug, Default)]
pub struct MemoryGraph3 {
    nodes: HashMap<u64, Allocation>,
    edges: HashMap<u64, Vec<u64>>,
    roots: HashSet<u64>,
}

impl MemoryGraph3 {
    pub fn new() -> MemoryGraph3 {
        MemoryGraph3::default()
    }

    /// Build a graph from a leak detector's live allocations,
    /// plus caller-supplied reference edges and roots.
    pub fn from_detector(
        detector: &LeakDetector,
        edges: &[(u64, u64)],
        roots: &[u64],
    ) -> MemoryGraph3 {
        let mut graph = MemoryGraph3::new();
        for allocation in detector.leaked() {
            graph.add_node(allocation.clone());
        }
        for &(from, to) in edges {
            graph.add_edge(from, to);
        }
        for &root in roots {
            graph.add_root(root);
        }
        graph
    }

    /// Add a node. Adding the same id twice keeps the first
    /// record and returns false.
    pub fn add_node(&mut self, allocation: Allocation) -> bool {
        if self.nodes.contains_key(&allocation.id) {
            return false;
        }
        self.nodes.insert(allocation.id, allocation);
        true
    }

    /// Add a reference edge. Both ends must be nodes; a
    /// duplicate edge is ignored. Returns false when an end
    /// is unknown or the edge already exists.
    pub fn add_edge(&mut self, from: u64, to: u64) -> bool {
        if !self.nodes.contains_key(&from) || !self.nodes.contains_key(&to) {
            return false;
        }
        let outs = self.edges.entry(from).or_default();
        if outs.contains(&to) {
            return false;
        }
        outs.push(to);
        true
    }

    /// Mark a node as a root. Returns false for unknown ids.
    pub fn add_root(&mut self, id: u64) -> bool {
        if !self.nodes.contains_key(&id) {
            return false;
        }
        self.roots.insert(id)
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.values().map(|v| v.len()).sum()
    }

    fn reachable_from(&self, excluded: Option<u64>) -> HashSet<u64> {
        let mut seen: HashSet<u64> = HashSet::new();
        let mut queue: VecDeque<u64> = VecDeque::new();
        for &root in &self.roots {
            if Some(root) != excluded && seen.insert(root) {
                queue.push_back(root);
            }
        }
        while let Some(id) = queue.pop_front() {
            if let Some(outs) = self.edges.get(&id) {
                for &to in outs {
                    if Some(to) != excluded && seen.insert(to) {
                        queue.push_back(to);
                    }
                }
            }
        }
        seen
    }

    /// Ids reachable from the roots.
    pub fn reachable(&self) -> HashSet<u64> {
        self.reachable_from(None)
    }

    /// Allocations no root can reach: leaked, cycles included,
    /// largest first.
    pub fn unreachable(&self) -> Vec<&Allocation> {
        let reachable = self.reachable();
        let mut out: Vec<&Allocation> = self
            .nodes
            .values()
            .filter(|a| !reachable.contains(&a.id))
            .collect();
        out.sort_by(|a, b| b.size.cmp(&a.size).then(a.id.cmp(&b.id)));
        out
    }

    pub fn reachable_bytes(&self) -> usize {
        self.reachable()
            .iter()
            .filter_map(|id| self.nodes.get(id))
            .map(|a| a.size)
            .sum()
    }

    pub fn unreachable_bytes(&self) -> usize {
        self.unreachable().iter().map(|a| a.size).sum()
    }

    /// Bytes that would become unreachable if `id` were freed:
    /// its own size plus everything reachable only through it.
    /// An unreachable node retains 0, because freeing it
    /// changes nothing the roots can see.
    pub fn retained_size(&self, id: u64) -> usize {
        let with = self.reachable_from(None);
        if !with.contains(&id) {
            return 0;
        }
        let without = self.reachable_from(Some(id));
        with.difference(&without)
            .filter_map(|node| self.nodes.get(node))
            .map(|a| a.size)
            .sum()
    }

    /// The node with the largest retained size, if any node
    /// retains anything.
    pub fn largest_retained(&self) -> Option<(u64, usize)> {
        let mut best: Option<(u64, usize)> = None;
        for &id in self.nodes.keys() {
            let retained = self.retained_size(id);
            if retained > 0 && best.is_none_or(|(_, size)| retained > size) {
                best = Some((id, retained));
            }
        }
        best
    }
}

/// One launch phase's share of the launch span.
#[derive(Debug, Clone, PartialEq)]
pub struct LaunchPhase3 {
    pub name: String,
    pub duration_ns: u64,
    /// Duration as a fraction of the whole span, 0.0 to 1.0.
    pub share: f64,
}

/// Launch-time accounting over signpost intervals: the span
/// from the first begin to the last end, how much of it the
/// intervals cover (union, so overlaps count once), and the
/// per-phase totals in the order the phases first began.
#[derive(Debug, Clone, PartialEq)]
pub struct LaunchAccounting3 {
    pub phases: Vec<LaunchPhase3>,
    pub span_ns: u64,
    pub accounted_ns: u64,
    pub unaccounted_ns: u64,
}

pub fn launch_accounting3(intervals: &[SignpostInterval]) -> LaunchAccounting3 {
    if intervals.is_empty() {
        return LaunchAccounting3 {
            phases: Vec::new(),
            span_ns: 0,
            accounted_ns: 0,
            unaccounted_ns: 0,
        };
    }
    let span_start = intervals.iter().map(|i| i.begin_ns).min().unwrap();
    let span_end = intervals.iter().map(|i| i.end_ns).max().unwrap();
    let span_ns = span_end.saturating_sub(span_start);

    // Union coverage: merge overlapping ranges.
    let mut ranges: Vec<(u64, u64)> = intervals
        .iter()
        .map(|i| (i.begin_ns, i.end_ns.max(i.begin_ns)))
        .collect();
    ranges.sort();
    let mut accounted_ns = 0u64;
    let mut current: Option<(u64, u64)> = None;
    for (begin, end) in ranges {
        match current {
            None => current = Some((begin, end)),
            Some((cb, ce)) if begin <= ce => current = Some((cb, ce.max(end))),
            Some((cb, ce)) => {
                accounted_ns += ce - cb;
                current = Some((begin, end));
            }
        }
    }
    if let Some((cb, ce)) = current {
        accounted_ns += ce - cb;
    }

    // Per-phase totals in first-begin order.
    let mut order: Vec<&str> = Vec::new();
    let mut totals: HashMap<&str, u64> = HashMap::new();
    let mut first_begin: HashMap<&str, u64> = HashMap::new();
    for interval in intervals {
        if !totals.contains_key(interval.name) {
            order.push(interval.name);
        }
        *totals.entry(interval.name).or_insert(0) += interval.duration_ns();
        let entry = first_begin.entry(interval.name).or_insert(interval.begin_ns);
        *entry = (*entry).min(interval.begin_ns);
    }
    order.sort_by_key(|name| first_begin[name]);
    let phases = order
        .iter()
        .map(|name| {
            let duration_ns = totals[name];
            LaunchPhase3 {
                name: name.to_string(),
                duration_ns,
                share: if span_ns == 0 {
                    0.0
                } else {
                    duration_ns as f64 / span_ns as f64
                },
            }
        })
        .collect();

    LaunchAccounting3 {
        phases,
        span_ns,
        accounted_ns,
        unaccounted_ns: span_ns.saturating_sub(accounted_ns),
    }
}

/// Phases whose total duration exceeds `budget_ns`, slowest
/// first.
pub fn phases_over_budget3(accounting: &LaunchAccounting3, budget_ns: u64) -> Vec<&LaunchPhase3> {
    let mut over: Vec<&LaunchPhase3> = accounting
        .phases
        .iter()
        .filter(|p| p.duration_ns > budget_ns)
        .collect();
    over.sort_by(|a, b| b.duration_ns.cmp(&a.duration_ns));
    over
}

/// One phase's duration change between two launches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseDelta3 {
    pub name: String,
    pub before_ns: u64,
    pub after_ns: u64,
    /// `after - before`; positive is a regression.
    pub delta_ns: i64,
}

/// Compare two launch accountings phase by phase, largest
/// absolute change first. A phase missing on one side counts
/// as 0 there.
pub fn compare_launches3(
    before: &LaunchAccounting3,
    after: &LaunchAccounting3,
) -> Vec<PhaseDelta3> {
    let mut names: Vec<&str> = Vec::new();
    for phase in before.phases.iter().chain(after.phases.iter()) {
        if !names.contains(&phase.name.as_str()) {
            names.push(&phase.name);
        }
    }
    let total = |accounting: &LaunchAccounting3, name: &str| {
        accounting
            .phases
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.duration_ns)
            .unwrap_or(0)
    };
    let mut deltas: Vec<PhaseDelta3> = names
        .iter()
        .map(|name| {
            let before_ns = total(before, name);
            let after_ns = total(after, name);
            PhaseDelta3 {
                name: name.to_string(),
                before_ns,
                after_ns,
                delta_ns: after_ns as i64 - before_ns as i64,
            }
        })
        .collect();
    deltas.sort_by(|a, b| {
        b.delta_ns
            .unsigned_abs()
            .cmp(&a.delta_ns.unsigned_abs())
            .then(a.name.cmp(&b.name))
    });
    deltas
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::SignpostId;

    fn crash(reason: &str, frames: Vec<StackFrame>) -> CrashReport {
        CrashReport::new(reason, 11, frames)
    }

    fn interval(id: u64, name: &'static str, begin_ns: u64, end_ns: u64) -> SignpostInterval {
        SignpostInterval {
            id: SignpostId(id),
            name,
            begin_ns,
            end_ns,
        }
    }

    #[test]
    fn signature_folds_addresses_and_uses_symbols() {
        let symbolicated = crash(
            "SIGSEGV",
            vec![
                StackFrame::new(0x1000).with_symbol("parse", "parse.rs", 10),
                StackFrame::new(0x2000).with_symbol("main", "main.rs", 3),
            ],
        );
        assert_eq!(
            stack_signature3(&symbolicated, 2),
            "SIGSEGV#11|parse|main"
        );
        assert_eq!(stack_signature3(&symbolicated, 1), "SIGSEGV#11|parse");
        assert_eq!(stack_signature3(&symbolicated, 0), "SIGSEGV#11");
        // Same page, different offset: one key.
        let a = crash("SIGSEGV", vec![StackFrame::new(0x1a40)]);
        let b = crash("SIGSEGV", vec![StackFrame::new(0x1f10)]);
        assert_eq!(stack_signature3(&a, 1), stack_signature3(&b, 1));
        assert_eq!(stack_signature3(&a, 1), "SIGSEGV#11|addr:0x1000");
        // A different page is a different key.
        let c = crash("SIGSEGV", vec![StackFrame::new(0x2a40)]);
        assert_ne!(stack_signature3(&a, 1), stack_signature3(&c, 1));
    }

    #[test]
    fn grouping_separates_bugs_behind_one_signal() {
        let mut reporter = CrashReporter::new();
        for _ in 0..3 {
            reporter.record(crash(
                "SIGSEGV",
                vec![StackFrame::new(0x1000).with_symbol("parse", "p.rs", 1)],
            ));
        }
        for _ in 0..2 {
            reporter.record(crash(
                "SIGSEGV",
                vec![StackFrame::new(0x9000).with_symbol("render", "r.rs", 1)],
            ));
        }
        reporter.record(crash("SIGABRT", vec![]));
        let groups = group_by_signature3(&reporter, 3);
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].count, 3);
        assert_eq!(groups[0].top_frame.as_deref(), Some("parse"));
        assert_eq!(groups[0].first_index, 0);
        assert_eq!(groups[0].last_index, 2);
        assert_eq!(groups[1].count, 2);
        assert_eq!(groups[1].top_frame.as_deref(), Some("render"));
        assert_eq!(groups[2].count, 1);
        assert_eq!(groups[2].top_frame, None);
        assert_eq!(groups[0].share(6), 0.5);
        assert_eq!(groups[0].id, signature_id3(&groups[0].signature));
        assert_eq!(groups[0].id.len(), 16);
        // Depth 0 falls back to reason+code grouping.
        let coarse = group_by_signature3(&reporter, 0);
        assert_eq!(coarse.len(), 2);
        assert_eq!(coarse[0].count, 5);
    }

    #[test]
    fn hang_detection_long_interval_and_gap() {
        let intervals = vec![
            interval(1, "runloop", 0, 100),
            interval(2, "runloop", 100, 200),
            // 500ns of silence on runloop: a gap hang.
            interval(3, "runloop", 700, 800),
            // One long layout pass: a long-interval hang.
            interval(4, "layout", 0, 900),
            interval(5, "layout", 900, 950),
        ];
        let hangs = detect_hangs3(&intervals, 250);
        assert_eq!(hangs.len(), 2);
        let gap = hangs.iter().find(|h| h.kind == HangKind3::Gap).unwrap();
        assert_eq!(gap.name, "runloop");
        assert_eq!(gap.start_ns, 200);
        assert_eq!(gap.duration_ns, 500);
        let long = hangs
            .iter()
            .find(|h| h.kind == HangKind3::LongInterval)
            .unwrap();
        assert_eq!(long.name, "layout");
        assert_eq!(long.duration_ns, 900);
        let summary = summarize_hangs3(&hangs);
        assert_eq!(summary.count, 2);
        assert_eq!(summary.gaps, 1);
        assert_eq!(summary.long_intervals, 1);
        assert_eq!(summary.total_ns, 1400);
        assert_eq!(summary.worst.unwrap().name, "layout");
    }

    #[test]
    fn hang_detection_nested_intervals_open_no_false_gap() {
        // An outer interval covers the inner one's silence.
        let intervals = vec![
            interval(1, "draw", 0, 1000),
            interval(2, "draw", 100, 200),
            interval(3, "draw", 1100, 1200),
        ];
        let hangs = detect_hangs3(&intervals, 250);
        // Only the outer interval itself is long; the 900ns
        // between the inner end (200) and the next begin (1100)
        // is covered by the outer interval until 1000, leaving
        // a 100ns gap, under the threshold.
        assert_eq!(hangs.len(), 1);
        assert_eq!(hangs[0].kind, HangKind3::LongInterval);
        assert_eq!(hangs[0].duration_ns, 1000);
    }

    #[test]
    fn memory_graph_reachability_and_retained_size() {
        let mut graph = MemoryGraph3::new();
        // root 1 -> 2 -> 4, root 1 -> 3 -> 4 (diamond),
        // 2 -> 5; 6 <-> 7 is an unreachable cycle.
        for (id, size) in [(1, 10), (2, 20), (3, 30), (4, 40), (5, 50), (6, 60), (7, 70)] {
            assert!(graph.add_node(Allocation::new(id, size, "test")));
        }
        assert!(!graph.add_node(Allocation::new(1, 999, "dupe")));
        for (from, to) in [(1, 2), (1, 3), (2, 4), (3, 4), (2, 5), (6, 7), (7, 6)] {
            assert!(graph.add_edge(from, to));
        }
        assert!(!graph.add_edge(1, 2));
        assert!(!graph.add_edge(1, 99));
        assert!(graph.add_root(1));
        assert_eq!(graph.node_count(), 7);
        assert_eq!(graph.edge_count(), 7);
        assert_eq!(graph.reachable_bytes(), 150);
        let unreachable: Vec<u64> = graph.unreachable().iter().map(|a| a.id).collect();
        assert_eq!(unreachable, vec![7, 6]);
        assert_eq!(graph.unreachable_bytes(), 130);
        // 4 is shared by 2 and 3: freeing 2 retains 5 but not 4.
        assert_eq!(graph.retained_size(2), 70);
        assert_eq!(graph.retained_size(3), 30);
        assert_eq!(graph.retained_size(4), 40);
        // Freeing the root retains everything reachable.
        assert_eq!(graph.retained_size(1), 150);
        // Unreachable nodes retain nothing.
        assert_eq!(graph.retained_size(6), 0);
        assert_eq!(graph.largest_retained(), Some((1, 150)));
    }

    #[test]
    fn memory_graph_from_detector() {
        let mut detector = LeakDetector::new();
        detector.alloc(Allocation::new(1, 100, "cache"));
        detector.alloc(Allocation::new(2, 200, "cache"));
        detector.alloc(Allocation::new(3, 300, "gone"));
        assert!(detector.free(3));
        let graph = MemoryGraph3::from_detector(&detector, &[(1, 2)], &[1]);
        assert_eq!(graph.node_count(), 2);
        assert_eq!(graph.reachable_bytes(), 300);
        assert_eq!(graph.unreachable_bytes(), 0);
        assert_eq!(graph.retained_size(1), 300);
    }

    #[test]
    fn launch_accounting_union_and_phases() {
        let intervals = vec![
            interval(1, "premain", 0, 100),
            interval(2, "dyld", 50, 200), // overlaps premain
            interval(3, "first-frame", 300, 400),
        ];
        let accounting = launch_accounting3(&intervals);
        assert_eq!(accounting.span_ns, 400);
        // Union: [0,200) + [300,400) = 300; the 100ns hole
        // between dyld and first-frame is unaccounted.
        assert_eq!(accounting.accounted_ns, 300);
        assert_eq!(accounting.unaccounted_ns, 100);
        let names: Vec<&str> = accounting.phases.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["premain", "dyld", "first-frame"]);
        assert_eq!(accounting.phases[1].duration_ns, 150);
        assert_eq!(accounting.phases[1].share, 0.375);
        let over = phases_over_budget3(&accounting, 120);
        assert_eq!(over.len(), 1);
        assert_eq!(over[0].name, "dyld");
    }

    #[test]
    fn launch_comparison_reports_regressions() {
        let before = launch_accounting3(&[
            interval(1, "dyld", 0, 100),
            interval(2, "init", 100, 200),
        ]);
        let after = launch_accounting3(&[
            interval(1, "dyld", 0, 250),
            interval(2, "init", 250, 300),
            interval(3, "warmup", 300, 340),
        ]);
        let deltas = compare_launches3(&before, &after);
        assert_eq!(deltas.len(), 3);
        assert_eq!(deltas[0].name, "dyld");
        assert_eq!(deltas[0].delta_ns, 150);
        assert_eq!(deltas[1].name, "init");
        assert_eq!(deltas[1].delta_ns, -50);
        assert_eq!(deltas[2].name, "warmup");
        assert_eq!(deltas[2].before_ns, 0);
        assert_eq!(deltas[2].delta_ns, 40);
    }
}
