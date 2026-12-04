//! Diagnostics round 11 (Milestone 108):
//! `summarize_crash11`, crash-report thread-state
//! summarization (exception decoding, frame
//! resolution against the binary image list,
//! recursion detection on the crashed thread);
//! `analyze_leaks11`, memory-graph leak candidate
//! ranking (unreachable strongly connected
//! components ranked by bytes, unreachable acyclic
//! memory reported as abandoned, shortest
//! root paths for live objects); and
//! `PowerLog11`, power sampling with per-subsystem
//! energy rates, counter-reset handling, and
//! thermal-state sampling cadence.

// ---------------------------------------------------------------------
// Crash summarization
// ---------------------------------------------------------------------

/// One binary image in a crash report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryImage11 {
    pub name: String,
    pub base: u64,
    pub size: u64,
    /// The app's own image, as opposed to a system
    /// library.
    pub is_app: bool,
}

/// Thread state in a crash report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadState11 {
    Running,
    Waiting,
    Idle,
}

/// One thread's frames, top first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashThread11 {
    pub id: u32,
    pub state: ThreadState11,
    pub frames: Vec<u64>,
}

/// A crash report as the summarizer sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashReport11 {
    pub exception_type: u64,
    pub exception_code: u64,
    pub crashed_thread: u32,
    pub threads: Vec<CrashThread11>,
    pub images: Vec<BinaryImage11>,
}

/// A frame resolved against the image list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedFrame11 {
    pub address: u64,
    pub image: Option<String>,
    pub offset: u64,
    pub is_app: bool,
}

/// The crash summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashSummary11 {
    pub exception_name: String,
    pub likely_cause: String,
    pub crashed_thread: u32,
    /// The crashed thread's top frames, resolved.
    pub top_frames: Vec<ResolvedFrame11>,
    /// Frames on the crashed thread that land in
    /// the app's own images.
    pub app_frames: usize,
    /// The most-repeated frame address on the
    /// crashed thread and its repeat count.
    pub hottest_frame: Option<(u64, usize)>,
    /// Deep stack with heavy frame repetition:
    /// the stack-overflow signature.
    pub likely_stack_overflow: bool,
    pub running_threads: usize,
    pub waiting_threads: usize,
    pub idle_threads: usize,
}

fn decode_exception11(exception_type: u64, code: u64) -> (String, String) {
    match (exception_type, code) {
        (1, 1) => (
            "EXC_BAD_ACCESS (KERN_INVALID_ADDRESS)".to_string(),
            "dereference of an unmapped address, often a null or dangling pointer".to_string(),
        ),
        (1, 2) => (
            "EXC_BAD_ACCESS (KERN_PROTECTION_FAILURE)".to_string(),
            "write to a read-only or execute-only page".to_string(),
        ),
        (1, _) => (
            "EXC_BAD_ACCESS".to_string(),
            "invalid memory access".to_string(),
        ),
        (2, _) => (
            "EXC_BAD_INSTRUCTION".to_string(),
            "execution of an invalid instruction, often a corrupted function pointer".to_string(),
        ),
        (3, 1) => (
            "EXC_ARITHMETIC (EXC_I386_DIV)".to_string(),
            "integer division by zero".to_string(),
        ),
        (3, _) => (
            "EXC_ARITHMETIC".to_string(),
            "arithmetic fault".to_string(),
        ),
        (10, _) => (
            "EXC_CRASH".to_string(),
            "the process aborted itself (abort or a failed assertion)".to_string(),
        ),
        _ => (
            format!("exception type {exception_type}"),
            "unclassified exception".to_string(),
        ),
    }
}

fn resolve_frame11(address: u64, images: &[BinaryImage11]) -> ResolvedFrame11 {
    for image in images {
        if address >= image.base && address < image.base.saturating_add(image.size) {
            return ResolvedFrame11 {
                address,
                image: Some(image.name.clone()),
                offset: address - image.base,
                is_app: image.is_app,
            };
        }
    }
    ResolvedFrame11 {
        address,
        image: None,
        offset: 0,
        is_app: false,
    }
}

/// Summarizes a crash report: decodes the
/// exception, resolves the crashed thread's top
/// `top_n` frames, counts app frames, finds the
/// hottest repeated frame, and flags the
/// stack-overflow signature (a deep stack whose
/// frames repeat heavily).
pub fn summarize_crash11(report: &CrashReport11, top_n: usize) -> CrashSummary11 {
    let (exception_name, likely_cause) =
        decode_exception11(report.exception_type, report.exception_code);
    let crashed = report
        .threads
        .iter()
        .find(|t| t.id == report.crashed_thread);
    let (top_frames, app_frames, hottest_frame, likely_stack_overflow) = match crashed {
        Some(thread) => {
            let resolved: Vec<ResolvedFrame11> = thread
                .frames
                .iter()
                .map(|addr| resolve_frame11(*addr, &report.images))
                .collect();
            let app_frames = resolved.iter().filter(|f| f.is_app).count();
            let mut counts: Vec<(u64, usize)> = Vec::new();
            for addr in &thread.frames {
                match counts.iter_mut().find(|(a, _)| a == addr) {
                    Some(entry) => entry.1 += 1,
                    None => counts.push((*addr, 1)),
                }
            }
            let hottest = counts.into_iter().max_by_key(|(_, count)| *count);
            let overflow = thread.frames.len() >= 100
                && hottest.map(|(_, count)| count >= 20).unwrap_or(false);
            (
                resolved.into_iter().take(top_n).collect(),
                app_frames,
                hottest,
                overflow,
            )
        }
        None => (Vec::new(), 0, None, false),
    };
    let count_state = |state: ThreadState11| {
        report.threads.iter().filter(|t| t.state == state).count()
    };
    CrashSummary11 {
        exception_name,
        likely_cause,
        crashed_thread: report.crashed_thread,
        top_frames,
        app_frames,
        hottest_frame,
        likely_stack_overflow,
        running_threads: count_state(ThreadState11::Running),
        waiting_threads: count_state(ThreadState11::Waiting),
        idle_threads: count_state(ThreadState11::Idle),
    }
}

// ---------------------------------------------------------------------
// Leak candidates
// ---------------------------------------------------------------------

/// One object in a memory graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphNode11 {
    pub id: u64,
    pub bytes: u64,
    pub kind: String,
}

/// A memory graph: objects, strong-reference
/// edges, and the root set (stacks, globals,
/// live registries).
#[derive(Debug, Clone, Default)]
pub struct MemoryGraph11 {
    pub nodes: Vec<GraphNode11>,
    pub edges: Vec<(u64, u64)>,
    pub roots: Vec<u64>,
}

/// One leak candidate: an unreachable cycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeakCandidate11 {
    pub members: Vec<u64>,
    pub total_bytes: u64,
    pub self_loop: bool,
}

/// The leak analysis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeakReport11 {
    /// Unreachable cycles, largest bytes first.
    pub candidates: Vec<LeakCandidate11>,
    /// Unreachable objects in no cycle (forgotten
    /// collections and their contents).
    pub abandoned: Vec<u64>,
    pub abandoned_bytes: u64,
    pub reachable: usize,
}

fn reachable_from_roots11(graph: &MemoryGraph11) -> Vec<u64> {
    let mut seen: Vec<u64> = Vec::new();
    let mut stack: Vec<u64> = graph.roots.clone();
    while let Some(id) = stack.pop() {
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        for (from, to) in &graph.edges {
            if *from == id {
                stack.push(*to);
            }
        }
    }
    seen
}

/// Strongly connected components over the given
/// node set (Kosaraju: finishing order on the
/// graph, then components on the transpose).
fn components11(graph: &MemoryGraph11, nodes: &[u64]) -> Vec<Vec<u64>> {
    let in_set = |id: u64| nodes.contains(&id);
    let mut visited: Vec<u64> = Vec::new();
    let mut finish_order: Vec<u64> = Vec::new();
    fn visit11(
        graph: &MemoryGraph11,
        id: u64,
        in_set: &dyn Fn(u64) -> bool,
        visited: &mut Vec<u64>,
        finish_order: &mut Vec<u64>,
    ) {
        if visited.contains(&id) {
            return;
        }
        visited.push(id);
        for (from, to) in &graph.edges {
            if *from == id && in_set(*to) {
                visit11(graph, *to, in_set, visited, finish_order);
            }
        }
        finish_order.push(id);
    }
    for &id in nodes {
        visit11(graph, id, &in_set, &mut visited, &mut finish_order);
    }
    let mut assigned: Vec<u64> = Vec::new();
    let mut components = Vec::new();
    fn collect11(
        graph: &MemoryGraph11,
        id: u64,
        in_set: &dyn Fn(u64) -> bool,
        assigned: &mut Vec<u64>,
        component: &mut Vec<u64>,
    ) {
        if assigned.contains(&id) {
            return;
        }
        assigned.push(id);
        component.push(id);
        for (from, to) in &graph.edges {
            if *to == id && in_set(*from) {
                collect11(graph, *from, in_set, assigned, component);
            }
        }
    }
    for &id in finish_order.iter().rev() {
        if !assigned.contains(&id) {
            let mut component = Vec::new();
            collect11(graph, id, &in_set, &mut assigned, &mut component);
            component.sort_unstable();
            components.push(component);
        }
    }
    components
}

/// Ranks leak candidates: objects unreachable
/// from the roots that form reference cycles,
/// largest total bytes first. Unreachable
/// objects in no cycle are abandoned memory.
pub fn analyze_leaks11(graph: &MemoryGraph11) -> LeakReport11 {
    let reachable = reachable_from_roots11(graph);
    let unreachable: Vec<u64> = graph
        .nodes
        .iter()
        .map(|n| n.id)
        .filter(|id| !reachable.contains(id))
        .collect();
    let bytes_of = |id: u64| {
        graph
            .nodes
            .iter()
            .find(|n| n.id == id)
            .map(|n| n.bytes)
            .unwrap_or(0)
    };
    let mut candidates = Vec::new();
    let mut abandoned = Vec::new();
    for component in components11(graph, &unreachable) {
        let self_loop = component.len() == 1
            && graph
                .edges
                .iter()
                .any(|(from, to)| *from == component[0] && *to == component[0]);
        if component.len() > 1 || self_loop {
            candidates.push(LeakCandidate11 {
                total_bytes: component.iter().map(|id| bytes_of(*id)).sum(),
                members: component,
                self_loop,
            });
        } else {
            abandoned.extend(component);
        }
    }
    candidates.sort_by(|a, b| {
        b.total_bytes
            .cmp(&a.total_bytes)
            .then(b.members.len().cmp(&a.members.len()))
    });
    abandoned.sort_unstable();
    let abandoned_bytes = abandoned.iter().map(|id| bytes_of(*id)).sum();
    LeakReport11 {
        candidates,
        abandoned,
        abandoned_bytes,
        reachable: graph
            .nodes
            .iter()
            .filter(|n| reachable.contains(&n.id))
            .count(),
    }
}

/// The shortest root-to-object reference path
/// explaining why an object is alive, or None
/// when it is unreachable.
pub fn root_path11(graph: &MemoryGraph11, target: u64) -> Option<Vec<u64>> {
    if graph.roots.contains(&target) {
        return Some(vec![target]);
    }
    // Breadth-first from the roots, remembering
    // parents.
    let mut parents: Vec<(u64, u64)> = Vec::new(); // child, parent
    let mut frontier: Vec<u64> = graph.roots.clone();
    let mut seen: Vec<u64> = graph.roots.clone();
    while !frontier.is_empty() {
        let mut next = Vec::new();
        for &id in &frontier {
            for (from, to) in &graph.edges {
                if *from == id && !seen.contains(to) {
                    seen.push(*to);
                    parents.push((*to, id));
                    if *to == target {
                        let mut path = vec![target];
                        let mut cursor = target;
                        while let Some((_, parent)) =
                            parents.iter().find(|(child, _)| *child == cursor)
                        {
                            path.push(*parent);
                            cursor = *parent;
                            if graph.roots.contains(&cursor) {
                                break;
                            }
                        }
                        path.reverse();
                        return Some(path);
                    }
                    next.push(*to);
                }
            }
        }
        frontier = next;
    }
    None
}

// ---------------------------------------------------------------------
// Power log
// ---------------------------------------------------------------------

/// Thermal pressure levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThermalState11 {
    Nominal,
    Fair,
    Serious,
    Critical,
}

/// Cumulative energy counters (millijoules) per
/// subsystem at a sample time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerSample11 {
    pub at_secs: u64,
    pub cpu_mj: u64,
    pub gpu_mj: u64,
    pub network_mj: u64,
    pub location_mj: u64,
    pub display_mj: u64,
}

impl PowerSample11 {
    fn subsystems11(&self) -> [(&'static str, u64); 5] {
        [
            ("cpu", self.cpu_mj),
            ("gpu", self.gpu_mj),
            ("network", self.network_mj),
            ("location", self.location_mj),
            ("display", self.display_mj),
        ]
    }
}

/// Average power per subsystem over a window.
#[derive(Debug, Clone, PartialEq)]
pub struct PowerRates11 {
    pub cpu_mw: f64,
    pub gpu_mw: f64,
    pub network_mw: f64,
    pub location_mw: f64,
    pub display_mw: f64,
    pub total_mw: f64,
    /// Intervals skipped because a counter reset.
    pub resets: usize,
    pub intervals: usize,
}

/// A power log over cumulative energy counters.
/// Rates come from counter deltas; a counter
/// going backwards is a reset (reboot or counter
/// wrap) and that interval is skipped. Sampling
/// itself costs power, so the recommended
/// cadence backs off as thermal state worsens.
#[derive(Debug, Default)]
pub struct PowerLog11 {
    samples: Vec<PowerSample11>,
}

impl PowerLog11 {
    pub fn new11() -> Self {
        PowerLog11 {
            samples: Vec::new(),
        }
    }

    pub fn record11(&mut self, sample: PowerSample11) {
        self.samples.push(sample);
        self.samples.sort_by_key(|s| s.at_secs);
    }

    /// Recommended seconds between samples for a
    /// thermal state.
    pub fn cadence11(&self, thermal: ThermalState11) -> u64 {
        match thermal {
            ThermalState11::Nominal => 60,
            ThermalState11::Fair => 120,
            ThermalState11::Serious => 300,
            ThermalState11::Critical => 600,
        }
    }

    /// Average power over [from_secs, to_secs].
    /// Returns None when fewer than two usable
    /// samples fall in the window.
    pub fn rates11(&self, from_secs: u64, to_secs: u64) -> Option<PowerRates11> {
        let window: Vec<&PowerSample11> = self
            .samples
            .iter()
            .filter(|s| s.at_secs >= from_secs && s.at_secs <= to_secs)
            .collect();
        if window.len() < 2 {
            return None;
        }
        let mut energy = [0f64; 5];
        let mut seconds = 0f64;
        let mut resets = 0usize;
        let mut intervals = 0usize;
        for pair in window.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let dt = (b.at_secs - a.at_secs) as f64;
            if dt <= 0.0 {
                continue;
            }
            let a_sub = a.subsystems11();
            let b_sub = b.subsystems11();
            if a_sub.iter().zip(b_sub.iter()).any(|((_, av), (_, bv))| bv < av) {
                resets += 1;
                continue;
            }
            for i in 0..5 {
                energy[i] += (b_sub[i].1 - a_sub[i].1) as f64;
            }
            seconds += dt;
            intervals += 1;
        }
        if seconds <= 0.0 {
            return None;
        }
        let rate = |mj: f64| mj / seconds; // mJ/s = mW
        let rates = PowerRates11 {
            cpu_mw: rate(energy[0]),
            gpu_mw: rate(energy[1]),
            network_mw: rate(energy[2]),
            location_mw: rate(energy[3]),
            display_mw: rate(energy[4]),
            total_mw: rate(energy.iter().sum()),
            resets,
            intervals,
        };
        Some(rates)
    }

    /// Subsystems averaging over `budget_mw` in
    /// the window, with their excess.
    pub fn over_budget11(
        &self,
        from_secs: u64,
        to_secs: u64,
        budget_mw: f64,
    ) -> Vec<(&'static str, f64)> {
        let Some(rates) = self.rates11(from_secs, to_secs) else {
            return Vec::new();
        };
        let named = [
            ("cpu", rates.cpu_mw),
            ("gpu", rates.gpu_mw),
            ("network", rates.network_mw),
            ("location", rates.location_mw),
            ("display", rates.display_mw),
        ];
        named
            .into_iter()
            .filter(|(_, mw)| *mw > budget_mw)
            .map(|(name, mw)| (name, mw - budget_mw))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // -- Crash summarization --

    fn crash_report11() -> CrashReport11 {
        CrashReport11 {
            exception_type: 1,
            exception_code: 1,
            crashed_thread: 7,
            threads: vec![
                CrashThread11 {
                    id: 7,
                    state: ThreadState11::Running,
                    frames: vec![0x1000_0100, 0x1000_0200, 0x2000_0050, 0x9999],
                },
                CrashThread11 {
                    id: 8,
                    state: ThreadState11::Waiting,
                    frames: vec![0x2000_0100],
                },
                CrashThread11 {
                    id: 9,
                    state: ThreadState11::Idle,
                    frames: vec![],
                },
            ],
            images: vec![
                BinaryImage11 {
                    name: "MyApp".to_string(),
                    base: 0x1000_0000,
                    size: 0x1_0000,
                    is_app: true,
                },
                BinaryImage11 {
                    name: "libSystem".to_string(),
                    base: 0x2000_0000,
                    size: 0x1_0000,
                    is_app: false,
                },
            ],
        }
    }

    #[test]
    fn crash_summary_decodes_and_resolves() {
        let summary = summarize_crash11(&crash_report11(), 3);
        assert!(summary.exception_name.contains("KERN_INVALID_ADDRESS"));
        assert_eq!(summary.top_frames.len(), 3);
        assert_eq!(summary.top_frames[0].image.as_deref(), Some("MyApp"));
        assert_eq!(summary.top_frames[0].offset, 0x100);
        assert_eq!(summary.top_frames[2].image.as_deref(), Some("libSystem"));
        assert_eq!(summary.app_frames, 2);
        assert_eq!(summary.running_threads, 1);
        assert_eq!(summary.waiting_threads, 1);
        assert_eq!(summary.idle_threads, 1);
        assert!(!summary.likely_stack_overflow);
    }

    #[test]
    fn crash_exception_table() {
        let mut report = crash_report11();
        report.exception_type = 1;
        report.exception_code = 2;
        assert!(summarize_crash11(&report, 1)
            .exception_name
            .contains("KERN_PROTECTION_FAILURE"));
        report.exception_type = 3;
        report.exception_code = 1;
        assert!(summarize_crash11(&report, 1)
            .likely_cause
            .contains("division by zero"));
        report.exception_type = 10;
        assert!(summarize_crash11(&report, 1)
            .exception_name
            .contains("EXC_CRASH"));
    }

    #[test]
    fn crash_recursion_flags_overflow() {
        let mut report = crash_report11();
        // 150 frames, one address repeated 100
        // times: the recursion signature.
        let mut frames = vec![0x1000_0100u64; 100];
        frames.extend((0..50u64).map(|i| 0x1000_0200 + i * 16));
        report.threads[0].frames = frames;
        let summary = summarize_crash11(&report, 5);
        assert!(summary.likely_stack_overflow);
        assert_eq!(summary.hottest_frame, Some((0x1000_0100, 100)));
    }

    #[test]
    fn crash_unknown_frames_stay_unresolved() {
        let summary = summarize_crash11(&crash_report11(), 10);
        assert_eq!(summary.top_frames[3].address, 0x9999);
        assert_eq!(summary.top_frames[3].image, None);
    }

    // -- Leak candidates --

    fn graph11() -> MemoryGraph11 {
        // Root 1 -> 2 -> 3. Cycle 4<->5 (unreachable),
        // self-loop 6, abandoned chain 7->8,
        // reachable cycle 2<->3 is not a leak.
        MemoryGraph11 {
            nodes: vec![
                GraphNode11 { id: 1, bytes: 100, kind: "Root".into() },
                GraphNode11 { id: 2, bytes: 200, kind: "A".into() },
                GraphNode11 { id: 3, bytes: 300, kind: "B".into() },
                GraphNode11 { id: 4, bytes: 1000, kind: "C".into() },
                GraphNode11 { id: 5, bytes: 500, kind: "D".into() },
                GraphNode11 { id: 6, bytes: 50, kind: "E".into() },
                GraphNode11 { id: 7, bytes: 70, kind: "F".into() },
                GraphNode11 { id: 8, bytes: 30, kind: "G".into() },
            ],
            edges: vec![
                (1, 2),
                (2, 3),
                (3, 2),
                (4, 5),
                (5, 4),
                (6, 6),
                (7, 8),
            ],
            roots: vec![1],
        }
    }

    #[test]
    fn leaks_rank_unreachable_cycles() {
        let report = analyze_leaks11(&graph11());
        assert_eq!(report.candidates.len(), 2);
        assert_eq!(report.candidates[0].members, vec![4, 5]);
        assert_eq!(report.candidates[0].total_bytes, 1500);
        assert_eq!(report.candidates[1].members, vec![6]);
        assert!(report.candidates[1].self_loop);
        assert_eq!(report.abandoned, vec![7, 8]);
        assert_eq!(report.abandoned_bytes, 100);
        assert_eq!(report.reachable, 3);
    }

    #[test]
    fn reachable_cycle_is_not_a_leak() {
        let report = analyze_leaks11(&graph11());
        assert!(report
            .candidates
            .iter()
            .all(|c| !c.members.contains(&2) && !c.members.contains(&3)));
    }

    #[test]
    fn root_path_explains_liveness() {
        let graph = graph11();
        assert_eq!(root_path11(&graph, 3), Some(vec![1, 2, 3]));
        assert_eq!(root_path11(&graph, 1), Some(vec![1]));
        assert_eq!(root_path11(&graph, 4), None);
    }

    #[test]
    fn larger_cycle_ranks_first() {
        let mut graph = graph11();
        // A second, bigger cycle 9<->10.
        graph.nodes.push(GraphNode11 { id: 9, bytes: 5000, kind: "H".into() });
        graph.nodes.push(GraphNode11 { id: 10, bytes: 5000, kind: "I".into() });
        graph.edges.push((9, 10));
        graph.edges.push((10, 9));
        let report = analyze_leaks11(&graph);
        assert_eq!(report.candidates[0].members, vec![9, 10]);
        assert_eq!(report.candidates[0].total_bytes, 10_000);
    }

    // -- Power log --

    fn sample11(at: u64, cpu: u64, gpu: u64) -> PowerSample11 {
        PowerSample11 {
            at_secs: at,
            cpu_mj: cpu,
            gpu_mj: gpu,
            network_mj: 0,
            location_mj: 0,
            display_mj: 0,
        }
    }

    #[test]
    fn power_rates_from_counter_deltas() {
        let mut log = PowerLog11::new11();
        log.record11(sample11(0, 0, 0));
        log.record11(sample11(100, 50_000, 10_000));
        let rates = log.rates11(0, 100).unwrap();
        assert_eq!(rates.cpu_mw, 500.0);
        assert_eq!(rates.gpu_mw, 100.0);
        assert_eq!(rates.total_mw, 600.0);
        assert_eq!(rates.intervals, 1);
        assert_eq!(rates.resets, 0);
    }

    #[test]
    fn power_counter_reset_skips_interval() {
        let mut log = PowerLog11::new11();
        log.record11(sample11(0, 0, 0));
        log.record11(sample11(100, 10_000, 0));
        log.record11(sample11(200, 500, 0)); // counter reset
        log.record11(sample11(300, 10_500, 0));
        let rates = log.rates11(0, 300).unwrap();
        assert_eq!(rates.resets, 1);
        assert_eq!(rates.intervals, 2);
        // (10_000 + 10_000) mJ over 200 s.
        assert_eq!(rates.cpu_mw, 100.0);
    }

    #[test]
    fn power_cadence_backs_off_with_thermal_state() {
        let log = PowerLog11::new11();
        assert_eq!(log.cadence11(ThermalState11::Nominal), 60);
        assert_eq!(log.cadence11(ThermalState11::Fair), 120);
        assert_eq!(log.cadence11(ThermalState11::Serious), 300);
        assert_eq!(log.cadence11(ThermalState11::Critical), 600);
    }

    #[test]
    fn power_budget_and_insufficient_data() {
        let mut log = PowerLog11::new11();
        assert!(log.rates11(0, 100).is_none());
        log.record11(sample11(0, 0, 0));
        log.record11(sample11(100, 90_000, 5_000));
        let over = log.over_budget11(0, 100, 500.0);
        assert_eq!(over.len(), 1);
        assert_eq!(over[0].0, "cpu");
        assert_eq!(over[0].1, 400.0);
    }
}
