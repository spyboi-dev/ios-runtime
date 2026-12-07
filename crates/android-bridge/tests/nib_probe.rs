//! Guest nib proof: a view controller's view loaded from
//! a NIBArchive .nib, with outlet and action connections.
//!
//! The fixture `tests/fixtures/guest-nib-app.ipa` (built by
//! `tools/guest-dylib/build-guest-nib.sh`, nib bytes from
//! `tools/guest-dylib/gen-nib.py`) creates a
//! NibViewController with `initWithNibName:@"NibView"`. The
//! nib's root view holds a "From Nib" label (connected to
//! the controller's `label` outlet) and a "Tap Me" button
//! (connected to `tapAction:`). The probe renders the
//! window, taps the button center, and checks the label
//! becomes "Tapped" through guest IMPs. Guest-side checks
//! in the fixture make main return 42 only when the outlet
//! was connected before viewDidLoad with the nib's label
//! text and subview count.
//!
//! Host asserts cover system-image discovery, binding into
//! the guest UIKit dylib, and guest-class registration.
//! Execution asserts run under qemu-aarch64.

use std::path::PathBuf;

fn fixture_path() -> PathBuf {
    std::env::var_os("GUEST_NIB_IPA").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/guest-nib-app.ipa")
    })
}

fn system_root() -> PathBuf {
    std::env::var_os("GUEST_SYSTEM_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/guest-dylib/guest-system")
        })
}

fn tap(session: &mut android_bridge::hle_dispatch::RealAppSession, x: f32, y: f32) -> bool {
    use android_bridge::touch::TouchPhase;
    session.touch_window(TouchPhase::Down, x, y).expect("touch down");
    session.touch_window(TouchPhase::Up, x, y).expect("touch up")
}

fn tap_button(session: &mut android_bridge::hle_dispatch::RealAppSession, title: &str) {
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
    tap(session, cx, cy);
}

fn has_label(session: &android_bridge::hle_dispatch::RealAppSession, text: &str) -> bool {
    session.ui_stats().label_texts.iter().any(|t| t == text)
}

/// Guest sessions map system images at fixed slides; two
/// live sessions in one process collide. Serialize the
/// probe's sessions.
fn session_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
fn guest_nib_fixture_tap() {
    let _guard = session_lock();
    let ipa = std::fs::read(fixture_path())
        .expect("guest-nib-app.ipa fixture present (run tools/guest-dylib/build-guest-nib.sh)");
    let root = system_root();
    let dylib = root.join("System/Library/Frameworks/UIKit.framework/UIKit");
    assert!(dylib.is_file(), "guest UIKit dylib present at {}", dylib.display());

    let report = android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, &root)
        .expect("launch_real_ipa_with_system");
    eprintln!("system images: {:?}", report.system_images);
    eprintln!("system bound: {:?}", report.system_bound_symbols);
    eprintln!("guest classes: {:?}", report.guest_classes);
    eprintln!("unresolved: {:?}", report.unresolved_symbols);
    eprintln!("fatal: {:?}", report.fatal);
    assert!(
        report
            .system_images
            .iter()
            .any(|name| name == "/System/Library/Frameworks/UIKit.framework/UIKit"),
        "guest UIKit image loaded"
    );
    for symbol in [
        "_OBJC_CLASS_$_UIViewController",
        "_OBJC_CLASS_$_UIWindow",
        "_UIApplicationMain",
    ] {
        assert!(
            report.system_bound_symbols.iter().any(|s| s == symbol),
            "fixture import {symbol} bound into guest UIKit"
        );
    }
    for class in ["UIView", "UILabel", "UIButton", "UIWindow", "UIViewController"] {
        assert!(
            report.guest_classes.iter().any(|c| c == class),
            "guest class {class} registered"
        );
    }
    assert!(report.unresolved_symbols.is_empty(), "every import binds");
    assert!(report.fatal.is_none(), "no fatal error: {:?}", report.fatal);

    #[allow(unused_mut)]
    let mut session =
        android_bridge::hle_dispatch::launch_real_ipa_session_with_system(&ipa, Some(root.as_path()))
            .expect("launch session with system");

    #[cfg(target_arch = "aarch64")]
    {
        let report = session.report();
        eprintln!("main_return: {:?}", report.main_return);
        eprintln!("dispatches: {}", session.dispatch_count());
        eprintln!("guest IMP calls: {}", session.guest_imp_calls());
        eprintln!("unknown: {:?}", session.unknown_dispatches());
        assert_eq!(report.main_return, Some(42), "guest nib checks pass");
        assert!(report.fatal.is_none(), "no fatal error: {:?}", report.fatal);
        assert!(session.window_is_guest(), "guest window is key and visible");
        assert_eq!(session.window_size(), (390.0, 844.0));
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown dispatches: {:?}",
            session.unknown_dispatches()
        );

        let stats = session.ui_stats();
        eprintln!("labels: {:?}", stats.label_texts);
        eprintln!("buttons: {}", stats.buttons);
        assert!(
            has_label(&session, "From Nib"),
            "nib label present; labels: {:?}",
            stats.label_texts
        );
        assert_eq!(stats.buttons, 1, "one nib button");

        session
            .render_png(780, 1688, "/home/hatch/workspace/nib-initial.png")
            .expect("initial PNG");

        tap_button(&mut session, "Tap Me");
        eprintln!("after tap labels: {:?}", session.ui_stats().label_texts);
        assert!(
            has_label(&session, "Tapped"),
            "tapAction: retitles the outlet label; labels: {:?}",
            session.ui_stats().label_texts
        );
        assert!(session.guest_presses() >= 1, "one guest press delivered");

        session
            .render_png(780, 1688, "/home/hatch/workspace/nib-tapped.png")
            .expect("tapped PNG");

        eprintln!("dispatches: {}", session.dispatch_count());
        eprintln!("guest IMP calls: {}", session.guest_imp_calls());
        eprintln!("guest routes: {:?}", session.guest_imp_dispatches());
        eprintln!("host routes: {:?}", session.host_dispatches());
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown after tap: {:?}",
            session.unknown_dispatches()
        );
    }
}
