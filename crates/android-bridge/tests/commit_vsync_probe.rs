//! Commit-triggered vsync probe (PortQuarry 0.5.17 stage 4
//! semantics, docs/reference/portquarry.md).
//!
//! Pacing latency is measured on a synthetic clock: a
//! scripted commit stream drives the shipped
//! `FramePacer`, and commit-to-present / touch-to-frame
//! latencies come out as exact numbers. Render cost is a
//! parameter (the raster is unchanged by pacing); the
//! probe runs at two costs. Scanout after present adds
//! at most one display period in every mode and is
//! excluded.
//!
//! Gate assertions:
//! (a) commit-vsync median latency beats the legacy grid
//!     baseline on every scenario, numbers printed;
//! (b) no two vsync fires land within 8 ms, under an
//!     adversarial 1 ms commit stream;
//! (c) a commit burst coalesces: stale commits drop,
//!     presented sequences strictly increase, the newest
//!     commit presents;
//! (d) differential safety: the same commit stream ends
//!     at the same presented state in both modes, and
//!     (aarch64) the layers fixture renders byte-identical
//!     final frames under both pacings with equalized
//!     present counts.
//!
//! The legacy pacer mode must also reproduce the inline
//! pre-slice scheduler model below exactly, so the
//! baseline numbers describe the shipped flag-off path.

use android_bridge::frame_pacer::{Decision, FramePacer, PacerMode};

const PERIOD_NS: u64 = 16_666_667;
const MS: u64 = 1_000_000;

#[derive(Clone, Copy)]
struct SimCommit {
    seq: u64,
    at_ns: u64,
    touch_ns: Option<u64>,
}

#[derive(Default)]
struct SimResult {
    /// (seq, present_done_ns) in present order.
    presented: Vec<(u64, u64)>,
    commit_latencies_ns: Vec<u64>,
    touch_latencies_ns: Vec<u64>,
    dropped: u64,
    fires_ns: Vec<u64>,
}

fn next_grid_after(t: u64) -> u64 {
    (t / PERIOD_NS + 1) * PERIOD_NS
}

/// Pre-slice scheduler model: present FIFO at grid ticks.
/// A tick starts a render of the oldest queued commit;
/// the frame is presented render_cost later. Commits
/// arriving while rendering queue up and present stale,
/// in order.
fn run_legacy_model(commits: &[SimCommit], render_cost_ns: u64) -> SimResult {
    let mut out = SimResult::default();
    let mut queue: std::collections::VecDeque<SimCommit> = std::collections::VecDeque::new();
    let mut next_commit = 0usize;
    let mut now = 0u64;
    let mut busy_until = 0u64;
    loop {
        while next_commit < commits.len() && commits[next_commit].at_ns <= now {
            queue.push_back(commits[next_commit]);
            next_commit += 1;
        }
        if queue.is_empty() && next_commit >= commits.len() {
            break;
        }
        if now >= busy_until && !queue.is_empty() {
            let oldest = queue[0];
            let tick = next_grid_after(oldest.at_ns.max(busy_until).saturating_sub(1));
            let tick = if tick <= now {
                next_grid_after(now)
            } else {
                tick
            };
            now = tick;
            while next_commit < commits.len() && commits[next_commit].at_ns <= now {
                queue.push_back(commits[next_commit]);
                next_commit += 1;
            }
            let commit = queue.pop_front().expect("queued");
            out.fires_ns.push(now);
            let done = now + render_cost_ns;
            busy_until = done;
            out.presented.push((commit.seq, done));
            out.commit_latencies_ns.push(done - commit.at_ns);
            if let Some(touch) = commit.touch_ns {
                out.touch_latencies_ns.push(done - touch);
            }
            now = done;
            continue;
        }
        let mut jump = u64::MAX;
        if next_commit < commits.len() {
            jump = jump.min(commits[next_commit].at_ns);
        }
        if busy_until > now {
            jump = jump.min(busy_until);
        }
        if jump == u64::MAX {
            break;
        }
        now = jump.max(now + 1);
    }
    out
}

/// Drive the shipped pacer over a commit stream. The
/// presenter polls on commit arrival and when the
/// renderer frees; a fire renders for render_cost_ns,
/// during which commits accumulate in the pacer.
fn run_pacer(commits: &[SimCommit], render_cost_ns: u64, mode: PacerMode) -> SimResult {
    let mut pacer = FramePacer::new(mode, 0);
    let mut out = SimResult::default();
    let mut next_commit = 0usize;
    let mut now = 0u64;
    let mut busy_until = 0u64;
    loop {
        while next_commit < commits.len() && commits[next_commit].at_ns <= now {
            let commit = commits[next_commit];
            pacer.post_commit(commit.at_ns, commit.touch_ns);
            next_commit += 1;
        }
        let drained = next_commit >= commits.len()
            && pacer.presented_seq() == commits.last().map(|c| c.seq).unwrap_or(0)
            && now >= busy_until;
        if drained {
            break;
        }
        if now < busy_until {
            now = busy_until;
            continue;
        }
        match pacer.decide(now, false) {
            Decision::FireNow => {
                let done = now + render_cost_ns;
                if let Some(commit) = pacer.begin_present(now, done) {
                    out.presented.push((commit.seq, done));
                    out.commit_latencies_ns.push(done - commit.commit_ns);
                    if let Some(touch) = commit.touch_ns {
                        out.touch_latencies_ns.push(done - touch);
                    }
                }
                busy_until = done;
                now = done;
            }
            Decision::WaitUntil(at) => {
                let mut jump = at;
                if next_commit < commits.len() {
                    jump = jump.min(commits[next_commit].at_ns);
                }
                now = jump.max(now + 1);
            }
            Decision::Idle => {
                if next_commit < commits.len() {
                    now = commits[next_commit].at_ns.max(now + 1);
                } else {
                    break;
                }
            }
        }
    }
    out.dropped = pacer.dropped();
    out.fires_ns = pacer.fires_ns();
    out
}

/// Current launcher behavior for drags before this slice:
/// touches deliver, but no frame renders until the
/// finger lifts; the lift renders once.
fn current_drag_first_frame_ms(moves: &[SimCommit], lift_ns: u64, render_cost_ns: u64) -> f64 {
    let first_move = moves.first().map(|c| c.at_ns).unwrap_or(0);
    (lift_ns + render_cost_ns - first_move) as f64 / MS as f64
}

fn median(values: &[u64]) -> u64 {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    if sorted.is_empty() {
        return 0;
    }
    sorted[sorted.len() / 2]
}

fn p95(values: &[u64]) -> u64 {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() as f64 * 0.95) as usize).min(sorted.len() - 1);
    sorted[idx]
}

fn ms(ns: u64) -> f64 {
    ns as f64 / MS as f64
}

/// Deterministic pseudo-random phases (LCG), so the
/// stream is identical on every run and platform.
fn lcg_stream(count: usize, span_ns: u64, seed: u64) -> Vec<SimCommit> {
    let mut state = seed;
    let mut times: Vec<u64> = (0..count)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            // Scale the 31 high bits into the span (a plain
            // modulo would cluster when span > 2^31).
            (((state >> 33) as u128 * span_ns as u128) >> 31) as u64
        })
        .collect();
    times.sort_unstable();
    times
        .iter()
        .enumerate()
        .map(|(i, &at_ns)| SimCommit {
            seq: i as u64 + 1,
            at_ns,
            touch_ns: None,
        })
        .collect()
}

fn steady_stream() -> Vec<SimCommit> {
    // A commit 5 ms after every grid tick (vsync-triggered
    // guest work finishing 5 ms in).
    (0..120u64)
        .map(|i| SimCommit {
            seq: i + 1,
            at_ns: i * PERIOD_NS + 5 * MS,
            touch_ns: None,
        })
        .collect()
}

fn drag_stream() -> (Vec<SimCommit>, u64, u64) {
    // MOVE commits every 8 ms for 240 ms, lift at the end.
    let drag_start = 100 * MS + 3 * MS;
    let moves: Vec<SimCommit> = (0..30u64)
        .map(|i| {
            let at = drag_start + i * 8 * MS;
            SimCommit {
                seq: i + 1,
                at_ns: at,
                touch_ns: Some(at),
            }
        })
        .collect();
    (moves, drag_start, drag_start + 240 * MS)
}

fn burst_stream() -> Vec<SimCommit> {
    // 50 commits inside 5 ms.
    (0..50u64)
        .map(|i| SimCommit {
            seq: i + 1,
            at_ns: 1_000 * MS + i * 100_000,
            touch_ns: None,
        })
        .collect()
}

#[test]
fn legacy_pacer_reproduces_baseline_model() {
    for render_ms in [2u64, 6] {
        let render = render_ms * MS;
        for (name, stream) in [
            ("S1 steady", steady_stream()),
            ("S2 random", lcg_stream(300, 10_000 * MS, 0x5eed)),
            ("S3 drag", drag_stream().0),
            ("S4 burst", burst_stream()),
        ] {
            let model = run_legacy_model(&stream, render);
            let pacer = run_pacer(&stream, render, PacerMode::LegacyGrid);
            assert_eq!(
                median(&model.commit_latencies_ns),
                median(&pacer.commit_latencies_ns),
                "R={render_ms}ms {name}: legacy pacer median must match the pre-slice model"
            );
            assert_eq!(
                model.presented.len(),
                pacer.presented.len(),
                "R={render_ms}ms {name}: legacy pacer presents the same count"
            );
            eprintln!(
                "baseline R={render_ms}ms {name}: median {:.2}ms p95 {:.2}ms presented {}",
                ms(median(&model.commit_latencies_ns)),
                ms(p95(&model.commit_latencies_ns)),
                model.presented.len()
            );
        }
    }
}

#[test]
fn commit_vsync_beats_baseline() {
    for render_ms in [2u64, 6] {
        let render = render_ms * MS;

        // S1 steady.
        let steady = steady_stream();
        let legacy = run_pacer(&steady, render, PacerMode::LegacyGrid);
        let new = run_pacer(&steady, render, PacerMode::CommitVsync);
        eprintln!(
            "R={render_ms}ms S1 steady: legacy median {:.2}ms -> commit-vsync median {:.2}ms p95 {:.2}ms",
            ms(median(&legacy.commit_latencies_ns)),
            ms(median(&new.commit_latencies_ns)),
            ms(p95(&new.commit_latencies_ns))
        );
        assert!(
            median(&new.commit_latencies_ns) < median(&legacy.commit_latencies_ns),
            "S1: commit-vsync median beats legacy"
        );
        // Differential: same final presented state.
        assert_eq!(
            legacy.presented.last().map(|(s, _)| *s),
            new.presented.last().map(|(s, _)| *s),
            "S1: final presented seq identical"
        );

        // S2 random phase (30/s, queue stays drained).
        let random = lcg_stream(300, 10_000 * MS, 0x5eed);
        let legacy = run_pacer(&random, render, PacerMode::LegacyGrid);
        let new = run_pacer(&random, render, PacerMode::CommitVsync);
        eprintln!(
            "R={render_ms}ms S2 random: legacy median {:.2}ms p95 {:.2}ms -> commit-vsync median {:.2}ms p95 {:.2}ms",
            ms(median(&legacy.commit_latencies_ns)),
            ms(p95(&legacy.commit_latencies_ns)),
            ms(median(&new.commit_latencies_ns)),
            ms(p95(&new.commit_latencies_ns))
        );
        assert!(
            median(&new.commit_latencies_ns) < median(&legacy.commit_latencies_ns),
            "S2: commit-vsync median beats legacy"
        );
        assert!(
            p95(&new.commit_latencies_ns) < p95(&legacy.commit_latencies_ns),
            "S2: commit-vsync p95 beats legacy"
        );
        assert_eq!(
            legacy.presented.last().map(|(s, _)| *s),
            new.presented.last().map(|(s, _)| *s),
            "S2: final presented seq identical"
        );

        // S3 drag: touch-to-frame and first moving frame.
        let (moves, drag_start, lift) = drag_stream();
        let legacy = run_pacer(&moves, render, PacerMode::LegacyGrid);
        let new = run_pacer(&moves, render, PacerMode::CommitVsync);
        let legacy_first = legacy
            .presented
            .first()
            .map(|(_, done)| ms(done - drag_start))
            .unwrap_or(0.0);
        let new_first = new
            .presented
            .first()
            .map(|(_, done)| ms(done - drag_start))
            .unwrap_or(0.0);
        eprintln!(
            "R={render_ms}ms S3 drag: first moving frame legacy-grid {legacy_first:.2}ms, current-launcher {:.2}ms -> commit-vsync {new_first:.2}ms; touch median legacy {:.2}ms -> commit-vsync {:.2}ms (dropped {})",
            current_drag_first_frame_ms(&moves, lift, render),
            ms(median(&legacy.touch_latencies_ns)),
            ms(median(&new.touch_latencies_ns)),
            new.dropped
        );
        assert!(
            new_first < legacy_first,
            "S3: first moving frame earlier than grid pacing"
        );
        assert!(
            median(&new.touch_latencies_ns) < median(&legacy.touch_latencies_ns),
            "S3: touch-to-frame median beats legacy"
        );
        assert_eq!(
            legacy.presented.last().map(|(s, _)| *s),
            new.presented.last().map(|(s, _)| *s),
            "S3: final presented seq identical"
        );
    }
}

#[test]
fn vsync_never_fires_twice_within_8ms() {
    // Adversarial: a commit every 1 ms for a second.
    let stream: Vec<SimCommit> = (0..1000u64)
        .map(|i| SimCommit {
            seq: i + 1,
            at_ns: i * MS,
            touch_ns: None,
        })
        .collect();
    for render_ms in [1u64, 3, 9] {
        let result = run_pacer(&stream, render_ms * MS, PacerMode::CommitVsync);
        assert!(result.fires_ns.len() > 50, "fires recorded");
        for pair in result.fires_ns.windows(2) {
            assert!(
                pair[1] - pair[0] >= 8 * MS,
                "R={render_ms}ms: fires {}ns apart, under the 8ms floor",
                pair[1] - pair[0]
            );
        }
        eprintln!(
            "R={render_ms}ms adversarial: {} fires, min gap {:.2}ms, dropped {}",
            result.fires_ns.len(),
            ms(result
                .fires_ns
                .windows(2)
                .map(|p| p[1] - p[0])
                .min()
                .unwrap_or(0)),
            result.dropped
        );
    }
}

#[test]
fn burst_coalesces_to_newest() {
    for render_ms in [2u64, 6] {
        let render = render_ms * MS;
        let burst = burst_stream();
        let legacy = run_pacer(&burst, render, PacerMode::LegacyGrid);
        let new = run_pacer(&burst, render, PacerMode::CommitVsync);
        let legacy_last = legacy.presented.last().map(|(_, d)| *d).unwrap_or(0);
        let new_last = new.presented.last().map(|(_, d)| *d).unwrap_or(0);
        eprintln!(
            "R={render_ms}ms S4 burst: legacy {} presented, last frame {:.2}ms after burst start -> commit-vsync {} presented, {} dropped, last frame {:.2}ms",
            legacy.presented.len(),
            ms(legacy_last - 1_000 * MS),
            new.presented.len(),
            new.dropped,
            ms(new_last - 1_000 * MS)
        );
        assert_eq!(legacy.presented.len(), 50, "legacy presents every commit");
        assert_eq!(legacy.dropped, 0);
        assert!(new.dropped > 0, "burst coalesces stale commits");
        assert_eq!(
            new.presented.last().map(|(s, _)| *s),
            Some(50),
            "newest commit presents"
        );
        // No stale frame after a newer one.
        for pair in new.presented.windows(2) {
            assert!(pair[1].0 > pair[0].0, "presented seqs strictly increase");
        }
        assert!(
            new_last < legacy_last,
            "newest frame lands sooner than the FIFO drain"
        );
        // Differential: both end at seq 50's state.
        assert_eq!(
            legacy.presented.last().map(|(s, _)| *s),
            new.presented.last().map(|(s, _)| *s)
        );
    }
}

// ---------------------------------------------------------------------
// Integration differential (guest execution): the layers
// fixture under both pacings must end on byte-identical
// frames. Present counts are equalized before comparing,
// because display-link ticks are guest-visible events:
// pacing may change when frames present and how many
// commits coalesce, never the state a given event
// sequence produces.

#[cfg(target_arch = "aarch64")]
mod integration {
    use std::path::PathBuf;
    use std::time::Duration;

    use android_bridge::frame_pacer::PacerMode;
    use android_bridge::hle_dispatch::RealAppSession;
    use android_bridge::touch::TouchPhase;

    fn layers_fixture_path() -> PathBuf {
        std::env::var_os("GUEST_LAYERS_IPA")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../tests/fixtures/guest-layers-app.ipa")
            })
    }

    fn system_root() -> PathBuf {
        std::env::var_os("GUEST_SYSTEM_IMAGE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../tools/guest-dylib/guest-system")
            })
    }

    fn session_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
        LOCK.get_or_init(|| std::sync::Mutex::new(()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Run the fixture under one pacing mode: launch,
    /// one initial present, the Animate tap, then a burst
    /// of touch moves. Drain through present_if_due until
    /// every commit presented, then top up with direct
    /// renders to `target_presents` total presents so
    /// display-link tick counts match across modes.
    /// Returns (final RGBA, presents, pacer stats, drain
    /// fire gaps ok).
    fn run_fixture(
        mode: PacerMode,
        target_presents: usize,
    ) -> (Vec<u8>, usize, (u64, u64, u64), bool) {
        let ipa = std::fs::read(layers_fixture_path()).expect("layers fixture");
        let root = system_root();
        let mut session = android_bridge::hle_dispatch::launch_real_ipa_session_with_system(
            &ipa,
            Some(root.as_path()),
        )
        .expect("guest session");
        session.set_pacer_mode(mode);
        let mut presents = 0usize;
        session.render_frame(390, 844).expect("initial frame");
        presents += 1;

        let buttons = session.button_rects();
        let (bx, by, bw, bh, _) = buttons
            .iter()
            .find(|(.., title)| title == "Animate")
            .expect("Animate button")
            .clone();
        let (cx, cy) = (bx + bw / 2.0, by + bh / 2.0);
        session
            .touch_window(TouchPhase::Down, cx, cy)
            .expect("down");
        // Burst of moves: commits pile up faster than any
        // presenter drains them.
        for i in 0..12 {
            let x = cx + (i as f32 - 6.0) * 2.0;
            session.touch_window(TouchPhase::Move, x, cy).expect("move");
        }
        session.touch_window(TouchPhase::Up, cx, cy).expect("up");

        // Drain: poll present_if_due until the pacer has
        // presented the newest interaction commit (link
        // callbacks post further commits during the drain;
        // the final render presents those). Fires in this
        // window are pacer-driven; record their spacing.
        std::thread::sleep(Duration::from_millis(9));
        let fires_before = session.pacer_fires_ns().len();
        let (_, target_seq, _, _, _, _) = session.pacer_stats();
        for _ in 0..20000 {
            if session.pacer_presented_seq() >= target_seq {
                break;
            }
            if session.present_if_due(390, 844).is_some() {
                presents += 1;
            } else {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert!(
            session.pacer_presented_seq() >= target_seq,
            "{mode:?}: drain presented the interaction commits"
        );
        let fires = session.pacer_fires_ns();
        let drain_fires = &fires[fires_before.min(fires.len())..];
        let spacing_ok = drain_fires.windows(2).all(|p| p[1] - p[0] >= 8_000_000);

        // Top up to the shared present count so both modes
        // deliver the same number of display-link ticks.
        // Renders are spaced past the 8 ms link gate.
        while presents < target_presents {
            std::thread::sleep(Duration::from_millis(9));
            session.render_frame(390, 844).expect("top-up frame");
            presents += 1;
        }

        std::thread::sleep(Duration::from_millis(9));
        let (_, _, rgba) = session.render_frame(390, 844).expect("final frame");
        let unknown = session.unknown_dispatches();
        assert!(
            unknown.is_empty(),
            "{mode:?}: 0 unknown dispatches, got {unknown:?}"
        );
        let (_, commits, presented, dropped, median_ns, p95_ns) = session.pacer_stats();
        eprintln!(
            "integration {mode:?}: commits {commits} presented {presented} dropped {dropped} median {:.2}ms p95 {:.2}ms presents {presents}",
            median_ns.unwrap_or(0) as f64 / 1e6,
            p95_ns.unwrap_or(0) as f64 / 1e6
        );
        (rgba, presents, (commits, presented, dropped), spacing_ok)
    }

    #[test]
    fn fixture_final_frame_identical_across_pacings() {
        let _guard = session_lock();
        if !layers_fixture_path().exists() {
            eprintln!("layers fixture missing; integration differential skipped");
            return;
        }
        // Legacy first: its present count (FIFO drains
        // every commit) sets the shared target.
        let (legacy_frame, legacy_presents, (_, _, legacy_dropped), _) =
            run_fixture(PacerMode::LegacyGrid, 0);
        assert_eq!(legacy_dropped, 0, "legacy never coalesces");
        let (new_frame, new_presents, (_, _, new_dropped), spacing_ok) =
            run_fixture(PacerMode::CommitVsync, legacy_presents);
        eprintln!(
            "integration presents: legacy {legacy_presents}, commit-vsync {new_presents} (topped up)"
        );
        assert!(new_dropped > 0, "commit burst coalesced under commit-vsync");
        assert!(spacing_ok, "pacer-driven fires respect the 8 ms floor");
        assert_eq!(
            legacy_frame.len(),
            new_frame.len(),
            "final frames same size"
        );
        let differing = legacy_frame
            .iter()
            .zip(new_frame.iter())
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(
            differing, 0,
            "final frames byte-identical across pacings ({differing} bytes differ)"
        );
    }
}
