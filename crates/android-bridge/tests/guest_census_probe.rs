//! P3 census proof: real apps against the full survey-stub
//! image. The calculator and the UIKit fixture launch with
//! `tools/guest-dylib/guest-system.erofs` loaded, get driven
//! through real interactions, and the probe prints the
//! census: guest trap hits (selectors no real implementation
//! covers, ordered by use — the port worklist), host-routed
//! dispatches, and unknowns.
//!
//! The stub image excludes the host-real surface, so the
//! apps keep working through host routing where behavior is
//! real and trap where it is not. The calculator must still
//! compute 7+8=15 and 9x6=54 under the image.
//!
//! Host runs assert discovery/binding only; interaction and
//! census asserts run under qemu-aarch64.

use std::path::PathBuf;
use std::sync::Mutex;

// Guest mappings are process-global fixed addresses, so two
// launches in parallel test threads collide on mmap. Run
// the census launches one at a time.
static LAUNCH_LOCK: Mutex<()> = Mutex::new(());

fn launch_guard() -> std::sync::MutexGuard<'static, ()> {
    LAUNCH_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn system_image() -> PathBuf {
    std::env::var_os("GUEST_SYSTEM_EROFS")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tools/guest-dylib/guest-system.erofs")
        })
}

fn tap(session: &mut android_bridge::hle_dispatch::RealAppSession, x: f32, y: f32) {
    use android_bridge::touch::TouchPhase;
    session.touch_window(TouchPhase::Down, x, y).expect("touch down");
    session.touch_window(TouchPhase::Up, x, y).expect("touch up");
}

fn tap_button(session: &mut android_bridge::hle_dispatch::RealAppSession, title: &str) {
    let buttons = session.button_rects();
    let (x, y, w, h, _) = buttons
        .iter()
        .find(|(.., t)| t == title)
        .unwrap_or_else(|| {
            panic!(
                "button {title:?} present; have {:?}",
                buttons.iter().map(|b| &b.4).collect::<Vec<_>>()
            )
        })
        .clone();
    tap(session, x + w / 2.0, y + h / 2.0);
}

fn display_text(session: &android_bridge::hle_dispatch::RealAppSession) -> String {
    // The result label sits at the top of the window; button
    // title labels share the label list, so pick by laid-out
    // position, not walk order (same rule as real_ipa_probe).
    let mut rects = session.label_rects();
    rects.retain(|(_, _, _, w, h)| *w > 0.0 && *h > 0.0);
    rects.sort_by(|a, b| {
        a.2.partial_cmp(&b.2)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
    });
    rects
        .first()
        .map(|(text, ..)| text.clone())
        .unwrap_or_default()
}

fn print_census(name: &str, session: &android_bridge::hle_dispatch::RealAppSession) {
    let traps = session.trap_dispatches();
    let guest = session.guest_imp_dispatches();
    let host = session.host_dispatches();
    let unknown = session.unknown_dispatches();
    eprintln!("== census: {name}");
    eprintln!(
        "dispatches {} total, {} guest IMP calls, {} guest selectors, {} trap selectors, {} host selectors, {} unknown",
        session.dispatch_count(),
        session.guest_imp_calls(),
        guest.len(),
        traps.len(),
        host.len(),
        unknown.len()
    );
    eprintln!("-- trap top 20 (missing selectors by use; the port worklist):");
    for (class, selector, count) in traps.iter().take(20) {
        eprintln!("   {count:5}  [{class} {selector}]");
    }
    eprintln!("-- host top 10:");
    for (class, selector, count) in host.iter().take(10) {
        eprintln!("   {count:5}  [{class} {selector}]");
    }
    if !unknown.is_empty() {
        eprintln!("-- unknown (no class implemented):");
        for (class, selector) in unknown.iter().take(20) {
            eprintln!("   [{class} {selector}]");
        }
    }
}

#[test]
fn calculator_census() {
    let _guard = launch_guard();
    let path = std::env::var("REAL_IPA_PATH")
        .unwrap_or_else(|_| "/home/hatch/workspace/real-app-test/iPhoneCalculator.ipa".to_string());
    let Ok(ipa) = std::fs::read(&path) else {
        eprintln!("calculator IPA missing at {path}; probe skipped");
        return;
    };
    let image = system_image();
    if !image.is_file() {
        eprintln!(
            "packed guest image missing at {}; probe skipped (run tools/guest-dylib/build-all-stubs.sh)",
            image.display()
        );
        return;
    }
    // Host runs assert discovery/binding from a report
    // launch; qemu runs assert from the session launch
    // directly (a second full launch doubles qemu time).
    #[cfg(not(target_arch = "aarch64"))]
    {
        let report =
            android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, &image).expect("launch");
        eprintln!("system images loaded: {}", report.system_images.len());
        eprintln!("unresolved: {:?}", report.unresolved_symbols);
        eprintln!("fatal: {:?}", report.fatal);
        assert!(report.fatal.is_none(), "no fatal: {:?}", report.fatal);
        assert!(
            report.system_images.len() > 100,
            "full stub image loads: {}",
            report.system_images.len()
        );
    }

    #[cfg(target_arch = "aarch64")]
    {
        let mut session =
            android_bridge::hle_dispatch::launch_real_ipa_session_with_system(&ipa, Some(&image))
                .expect("session");
        assert!(
            session.report().fatal.is_none(),
            "no fatal: {:?}",
            session.report().fatal
        );
        assert!(
            session.report().system_images.len() > 100,
            "full stub image loads: {}",
            session.report().system_images.len()
        );
        assert!(
            session.report().unresolved_symbols.is_empty(),
            "every import binds: {:?}",
            session.report().unresolved_symbols
        );
        eprintln!(
            "calculator session: window_is_guest={} lifecycle={:?} dispatches={} fatal={:?}",
            session.window_is_guest(),
            session.report().lifecycle_log,
            session.dispatch_count(),
            session.report().fatal
        );
        print_census("iPhoneCalculator (pre-interaction)", &session);
        assert!(session.window_is_guest(), "calculator window is guest");
        let buttons = session.button_rects();
        eprintln!(
            "calculator buttons: {} sample={:?} initial_display={:?} labels={:?} label_rects={:?}",
            buttons.len(),
            buttons.iter().take(4).collect::<Vec<_>>(),
            display_text(&session),
            session.ui_stats().label_texts,
            session.label_rects()
        );
        assert_eq!(buttons.len(), 22, "22 calculator buttons");

        tap_button(&mut session, "7");
        tap_button(&mut session, "+");
        tap_button(&mut session, "8");
        tap_button(&mut session, "=");
        eprintln!(
            "after 7+8=: display={:?} guest_presses={} dispatches={}",
            display_text(&session),
            session.guest_presses(),
            session.dispatch_count()
        );
        print_census("iPhoneCalculator (after 7+8=)", &session);
        assert_eq!(display_text(&session), "15", "7+8 computes under the stub image");
        tap_button(&mut session, "AC");
        assert_eq!(display_text(&session), "0", "AC clears");
        tap_button(&mut session, "9");
        tap_button(&mut session, "×");
        tap_button(&mut session, "6");
        tap_button(&mut session, "=");
        assert_eq!(display_text(&session), "54", "9x6 computes under the stub image");

        print_census("iPhoneCalculator", &session);
        assert!(
            session.unknown_dispatches().is_empty(),
            "no unknown dispatches: {:?}",
            session.unknown_dispatches()
        );
    }
}

#[test]
fn uikit_fixture_census() {
    let _guard = launch_guard();
    let path = std::env::var("UIKIT_FIXTURE_IPA")
        .unwrap_or_else(|_| "/home/hatch/workspace/uikit-fixture-test/UIKitFixture.ipa".to_string());
    let Ok(ipa) = std::fs::read(&path) else {
        eprintln!("fixture IPA missing at {path}; probe skipped");
        return;
    };
    let image = system_image();
    if !image.is_file() {
        eprintln!(
            "packed guest image missing at {}; probe skipped (run tools/guest-dylib/build-all-stubs.sh)",
            image.display()
        );
        return;
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let report =
            android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, &image).expect("launch");
        eprintln!("system images loaded: {}", report.system_images.len());
        eprintln!("fatal: {:?}", report.fatal);
        assert!(report.fatal.is_none(), "no fatal: {:?}", report.fatal);
    }

    #[cfg(target_arch = "aarch64")]
    {
        let mut session =
            android_bridge::hle_dispatch::launch_real_ipa_session_with_system(&ipa, Some(&image))
                .expect("session");
        assert!(
            session.report().fatal.is_none(),
            "no fatal: {:?}",
            session.report().fatal
        );
        eprintln!(
            "fixture session: window_is_guest={} lifecycle={:?} dispatches={}",
            session.window_is_guest(),
            session.report().lifecycle_log,
            session.dispatch_count()
        );
        print_census("UIKitFixture (pre-interaction)", &session);
        eprintln!(
            "fixture ui: labels={:?} label_rects={:?} buttons={} subviews={} tables={} tabbars={}",
            session.ui_stats().label_texts,
            session
                .label_rects()
                .iter()
                .map(|(t, ..)| t.clone())
                .collect::<Vec<_>>(),
            session.ui_stats().buttons,
            session.ui_stats().subviews,
            session.rects_of_class("UITableView").len(),
            session.rects_of_class("UITabBar").len()
        );
        assert!(session.window_is_guest(), "fixture window is guest");
        for title in ["Alpha", "Beta", "Gamma", "Delta", "Epsilon"] {
            assert!(
                session.ui_stats().label_texts.iter().any(|t| t == title),
                "cell label {title} present under the stub image"
            );
        }
        // Drive: Beta detail, back, controls tab, increment.
        let rects = session.label_rects();
        let (_, x, y, w, h) = rects
            .iter()
            .find(|(t, ..)| t == "Beta")
            .expect("Beta label")
            .clone();
        tap(&mut session, x + w / 2.0, y + h / 2.0);
        assert!(
            session.ui_stats().label_texts.iter().any(|t| t == "Detail: Beta"),
            "detail pushed under the stub image"
        );
        tap(&mut session, 40.0, 69.0);
        tap(&mut session, 292.0, 819.0);
        tap_button(&mut session, "Increment");
        assert!(
            session.ui_stats().label_texts.iter().any(|t| t == "Count: 1"),
            "counter increments under the stub image"
        );

        print_census("UIKitFixture", &session);
        assert!(
            session.unknown_dispatches().is_empty(),
            "no unknown dispatches: {:?}",
            session.unknown_dispatches()
        );
    }
}
