//! P4 sample suite: five small real apps, each a finish
//! line for a subsystem, run end to end under qemu.
//!
//! - Counter: button increments, persists to
//!   Documents/count.txt, relaunch reads it back.
//! - Stopwatch: NSTimer drives elapsed time, CADisplayLink
//!   counts frames; Start/Stop/Reset.
//! - Palette: RGB sliders mix a preview color (pixel
//!   checks).
//! - Notes: table + text view, Save persists to
//!   NSUserDefaults, relaunch restores.
//! - PhotoGrid: collection view of bundle PNG assets, tap
//!   opens detail (pixel checks).
//!
//! Fixtures: tests/fixtures/sample-<name>-app.ipa (built by
//! tools/guest-dylib/build-samples.sh). Host asserts cover
//! binding/registration; execution asserts run under
//! qemu-aarch64.

use std::path::PathBuf;

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../tests/fixtures/sample-{name}-app.ipa"))
}

fn system_root() -> PathBuf {
    std::env::var_os("GUEST_SYSTEM_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/guest-dylib/guest-system")
        })
}

fn sandbox_base() -> PathBuf {
    std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(format!("ios-runtime-guest-{}", std::process::id()))
}

fn clean_sandbox() {
    let base = sandbox_base();
    let _ = std::fs::remove_dir_all(base.join("var/mobile/Containers/Data/Application/GuestApp"));
}

fn session_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

type Session = android_bridge::hle_dispatch::RealAppSession;

fn launch(name: &str) -> Session {
    let bytes = std::fs::read(fixture_path(name)).expect("sample fixture ipa");
    let session =
        android_bridge::hle_dispatch::launch_real_ipa_session_with_system(&bytes, Some(&system_root()))
            .expect("sample launch");
    let report = session.report();
    println!(
        "{name}: dispatches={} guest_imp={} unknown={:?} fatal={:?} main_return={:?}",
        report.dispatch_count,
        session.guest_imp_calls(),
        report.unknown_dispatches,
        report.fatal,
        report.main_return
    );
    assert!(report.fatal.is_none(), "{name} fatal: {:?}", report.fatal);
    assert!(report.unresolved_symbols.is_empty(), "{name} unresolved: {:?}", report.unresolved_symbols);
    if report.executed {
        assert!(session.window_is_guest(), "{name} guest window");
    }
    session
}

fn tap(session: &mut Session, x: f32, y: f32) -> bool {
    use android_bridge::touch::TouchPhase;
    session.touch_window(TouchPhase::Down, x, y).expect("touch down");
    session.touch_window(TouchPhase::Up, x, y).expect("touch up")
}

fn tap_button(session: &mut Session, title: &str) {
    let rects = session.button_rects();
    let (x, y, w, h, _) = rects
        .iter()
        .find(|(.., t)| t == title)
        .unwrap_or_else(|| {
            panic!(
                "button {title:?} present; have {:?}",
                rects.iter().map(|r| &r.4).collect::<Vec<_>>()
            )
        });
    let (cx, cy) = (*x + w / 2.0, *y + h / 2.0);
    assert!(tap(session, cx, cy), "tap {title} delivered");
}

fn has_label(session: &Session, text: &str) -> bool {
    session.ui_stats().label_texts.iter().any(|t| t == text)
}

fn label_containing(session: &Session, needle: &str) -> Option<String> {
    session
        .ui_stats()
        .label_texts
        .into_iter()
        .find(|t| t.contains(needle))
}

fn pixel_at(session: &mut Session, x: u32, y: u32) -> [u8; 4] {
    let (w, h, rgba) = session.render_frame(780, 1688).expect("frame");
    assert_eq!((w, h), (780, 1688));
    let i = ((y * w + x) * 4) as usize;
    [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
}

fn close(px: [u8; 4], expected: [u8; 3], tol: i32) -> bool {
    (0..3).all(|c| (px[c] as i32 - expected[c] as i32).abs() <= tol)
}

fn finish(name: &str, session: &Session) {
    let unknown = session.unknown_dispatches();
    println!(
        "{name} final: dispatches={} guest_imp={} unknown={:?}",
        session.report().dispatch_count,
        session.guest_imp_calls(),
        unknown
    );
    assert!(unknown.is_empty(), "{name} unknown dispatches: {unknown:?}");
    assert!(session.guest_imp_calls() > 0, "{name} guest IMP calls");
}

#[test]
fn sample_counter_persists_across_relaunch() {
    let _guard = session_lock();
    clean_sandbox();
    {
        let mut session = launch("counter");
        if !session.report().executed {
            return;
        }
        assert!(has_label(&session, "Count: 0"), "initial count");
        assert!(has_label(&session, "No saved count"), "no saved count initially");
        tap_button(&mut session, "Add one");
        assert!(has_label(&session, "Count: 1"), "count 1 after tap");
        assert!(has_label(&session, "Saved to Documents/count.txt"), "saved footer");
        tap_button(&mut session, "Add one");
        assert!(has_label(&session, "Count: 2"), "count 2 after second tap");
        session
            .render_png(780, 1688, "/tmp/sample-counter.png")
            .expect("counter png");
        finish("counter", &session);
    }
    // Relaunch: same sandbox, count restored from file.
    let mut session = launch("counter");
    assert!(has_label(&session, "Count: 2"), "count restored on relaunch");
    assert!(has_label(&session, "Read from Documents/count.txt"), "read footer");
    tap_button(&mut session, "Add one");
    assert!(has_label(&session, "Count: 3"), "count continues after relaunch");
    finish("counter-relaunch", &session);
}

#[test]
fn sample_stopwatch_timer_and_display_link() {
    let _guard = session_lock();
    clean_sandbox();
    let mut session = launch("stopwatch");
    if !session.report().executed {
        return;
    }
    assert!(has_label(&session, "0.0"), "initial time");
    tap_button(&mut session, "Start");
    session.tick(1000).expect("tick 1s");
    let _ = session.render_frame(780, 1688);
    assert!(has_label(&session, "1.0"), "1.0 after 1s of timer ticks; labels: {:?}", session.ui_stats().label_texts);
    session.tick(500).expect("tick 0.5s");
    assert!(has_label(&session, "1.5"), "1.5 after 1.5s");
    tap_button(&mut session, "Stop");
    session.tick(500).expect("tick while stopped");
    assert!(has_label(&session, "1.5"), "time frozen after stop");
    let frames = label_containing(&session, "Frames:").expect("frames label");
    let frames_n: i64 = frames.trim_start_matches("Frames: ").parse().unwrap_or(0);
    assert!(frames_n >= 1, "display link fired: {frames}");
    tap_button(&mut session, "Reset");
    assert!(has_label(&session, "0.0"), "reset to 0.0");
    session
        .render_png(780, 1688, "/tmp/sample-stopwatch.png")
        .expect("stopwatch png");
    finish("stopwatch", &session);
}

#[test]
fn sample_palette_mixes_rgb() {
    let _guard = session_lock();
    clean_sandbox();
    let mut session = launch("palette");
    if !session.report().executed {
        return;
    }
    assert!(has_label(&session, "R: 0"), "initial R");
    // Preview center: (95+100, 150+60) points -> x2 pixels.
    let px = pixel_at(&mut session, 390, 420);
    assert!(close(px, [0, 0, 0], 12), "initial preview black: {px:?}");
    // R slider track: x 95..345, y 300..340. Tap at 75%.
    tap(&mut session, 95.0 + 250.0 * 0.75, 320.0);
    let r_label = label_containing(&session, "R:").expect("R label");
    let r: i32 = r_label.trim_start_matches("R: ").parse().unwrap_or(-1);
    assert!((150..=230).contains(&r), "R near 191 after 75% tap: {r_label}");
    let px = pixel_at(&mut session, 390, 420);
    assert!(close(px, [r as u8, 0, 0], 16), "preview red matches slider: {px:?} vs R={r}");
    // G slider at 50%, B slider at 100%.
    tap(&mut session, 95.0 + 250.0 * 0.5, 380.0);
    tap(&mut session, 95.0 + 250.0 * 0.99, 440.0);
    let g_label = label_containing(&session, "G:").expect("G label");
    let b_label = label_containing(&session, "B:").expect("B label");
    let g: i32 = g_label.trim_start_matches("G: ").parse().unwrap_or(-1);
    let b: i32 = b_label.trim_start_matches("B: ").parse().unwrap_or(-1);
    assert!((90..=165).contains(&g), "G near 127: {g_label}");
    assert!(b >= 230, "B near 255: {b_label}");
    let px = pixel_at(&mut session, 390, 420);
    assert!(
        close(px, [r as u8, g as u8, b as u8], 18),
        "preview mixes RGB: {px:?} vs ({r},{g},{b})"
    );
    session
        .render_png(780, 1688, "/tmp/sample-palette.png")
        .expect("palette png");
    finish("palette", &session);
}

#[test]
fn sample_notes_persist_across_relaunch() {
    let _guard = session_lock();
    clean_sandbox();
    {
        let mut session = launch("notes");
        if !session.report().executed {
            return;
        }
        let _ = session.render_frame(780, 1688);
        println!("notes labels: {:?}", session.ui_stats().label_texts);
        assert!(has_label(&session, "Welcome"), "seed note row");
        assert!(has_label(&session, "Saved: Welcome"), "seed saved label");
        // Tap the editor (20,350,350,90), select-all-ish:
        // type replaces via keyboard path after tapping;
        // editor starts with seed text, so append marker.
        tap(&mut session, 100.0, 380.0);
        session.keyboard_input("P4 note").expect("type");
        tap_button(&mut session, "Save");
        assert!(
            label_containing(&session, "Saved: P4 note").is_some(),
            "saved label after save; labels: {:?}",
            session.ui_stats().label_texts
        );
        session
            .render_png(780, 1688, "/tmp/sample-notes.png")
            .expect("notes png");
        finish("notes", &session);
    }
    let mut session = launch("notes");
    assert!(
        label_containing(&session, "Saved: P4 note").is_some(),
        "note restored on relaunch; labels: {:?}",
        session.ui_stats().label_texts
    );
    let _ = session.render_frame(780, 1688);
    println!("notes relaunch labels: {:?}", session.ui_stats().label_texts);
    assert!(has_label(&session, "P4 note"), "restored note row");
    finish("notes-relaunch", &session);
}

#[test]
fn sample_photogrid_opens_detail() {
    let _guard = session_lock();
    clean_sandbox();
    let mut session = launch("photogrid");
    if !session.report().executed {
        return;
    }
    session
        .render_png(780, 1688, "/tmp/sample-photogrid-grid.png")
        .expect("grid png");
    // Locate the blue cell (photo2) in the rendered frame
    // and derive sample + tap points from its bounds.
    let (w, h, rgba) = session.render_frame(780, 1688).expect("frame");
    let mut bbox: Option<(u32, u32, u32, u32)> = None;
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            if rgba[i] < 24 && rgba[i + 1] < 24 && rgba[i + 2] > 231 {
                bbox = Some(match bbox {
                    None => (x, y, x, y),
                    Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
                });
            }
        }
    }
    let (x0, y0, x1, y1) = bbox.expect("blue cell rendered in grid");
    let (cx, cy) = ((x0 + x1) / 2, (y0 + y1) / 2);
    println!("photogrid blue cell bbox: ({x0},{y0})-({x1},{y1}) center ({cx},{cy})");
    assert!(x1 - x0 >= 200 && y1 - y0 >= 200, "blue cell is cell-sized");
    // Red cell (photo0) sits two columns left of blue.
    let red_x = cx - 2 * ((x1 - x0) + 20);
    let px = pixel_at(&mut session, red_x, cy);
    assert!(close(px, [255, 0, 0], 24), "cell 0 red in grid: {px:?}");
    // Tap the blue cell center (frame px -> window points).
    tap(&mut session, cx as f32 / 2.0, cy as f32 / 2.0);
    assert!(has_label(&session, "Photo 2"), "detail label after tap");
    session
        .render_png(780, 1688, "/tmp/sample-photogrid.png")
        .expect("photogrid png");
    let (w, h, rgba) = session.render_frame(780, 1688).expect("detail frame");
    let mut blue = 0usize;
    for i in (0..rgba.len()).step_by(4) {
        if rgba[i] < 24 && rgba[i + 1] < 24 && rgba[i + 2] > 231 {
            blue += 1;
        }
    }
    println!("photogrid detail blue pixels: {blue} of {}", w * h);
    assert!(blue > 50_000, "detail image renders blue");
    finish("photogrid", &session);
}
