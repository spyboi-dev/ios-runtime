//! Guest storyboard proof: UIMainStoryboardFile launch,
//! scene nibs, and a show segue with prepareForSegue:.
//!
//! The fixture `tests/fixtures/guest-storyboard-app.ipa`
//! (built by `tools/guest-dylib/build-guest-nib.sh`,
//! storyboard bytes from `tools/guest-dylib/gen-nib.py`)
//! declares UIMainStoryboardFile = Main and its delegate
//! creates no window. Main.storyboardc's initial scene is
//! a UINavigationController rooted at ListViewController
//! (List.nib: "Scene One" label, "Next" button). Tapping
//! Next runs nextAction:, which performs the showDetail
//! segue; prepareForSegue:sender: titles the destination
//! "Detail Title" and Detail.nib shows "Scene Two".
//!
//! The detail title is asserted through the session's
//! label surface: DetailViewController mirrors its title
//! into a label in viewDidLoad, because RealAppSession
//! exposes no navigation-bar / view-controller title
//! accessor. Navigation presence is asserted through
//! rects_of_class("UINavigationBar").
//!
//! Host asserts cover system-image discovery, binding into
//! the guest UIKit dylib, and guest-class registration.
//! Execution asserts run under qemu-aarch64.

use std::path::PathBuf;

fn fixture_path() -> PathBuf {
    std::env::var_os("GUEST_STORYBOARD_IPA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/guest-storyboard-app.ipa")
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
fn guest_storyboard_fixture_segue() {
    let _guard = session_lock();
    let ipa = std::fs::read(fixture_path()).expect(
        "guest-storyboard-app.ipa fixture present (run tools/guest-dylib/build-guest-nib.sh)",
    );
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
    for symbol in ["_OBJC_CLASS_$_UIViewController", "_UIApplicationMain"] {
        assert!(
            report.system_bound_symbols.iter().any(|s| s == symbol),
            "fixture import {symbol} bound into guest UIKit"
        );
    }
    for class in [
        "UIView",
        "UILabel",
        "UIButton",
        "UIWindow",
        "UIViewController",
        "UINavigationController",
        "UINavigationBar",
    ] {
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
        assert_eq!(report.main_return, Some(42), "initial scene guest checks pass");
        assert!(report.fatal.is_none(), "no fatal error: {:?}", report.fatal);
        assert!(session.window_is_guest(), "storyboard window is key and visible");
        assert_eq!(session.window_size(), (390.0, 844.0));
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown dispatches: {:?}",
            session.unknown_dispatches()
        );

        // Initial scene: nav controller rooted at the list
        // scene, whose nib label and button are visible.
        let stats = session.ui_stats();
        eprintln!("labels: {:?}", stats.label_texts);
        eprintln!("buttons: {}", stats.buttons);
        eprintln!("nav bar rects: {:?}", session.rects_of_class("UINavigationBar"));
        assert!(
            has_label(&session, "Scene One"),
            "initial scene label present; labels: {:?}",
            stats.label_texts
        );
        assert!(
            !session.rects_of_class("UINavigationBar").is_empty(),
            "navigation bar present in initial scene"
        );
        assert_eq!(stats.buttons, 1, "one Next button");

        session
            .render_png(780, 1688, "/home/hatch/workspace/storyboard-initial.png")
            .expect("initial PNG");

        tap_button(&mut session, "Next");
        eprintln!("after Next labels: {:?}", session.ui_stats().label_texts);
        assert!(
            has_label(&session, "Scene Two"),
            "detail scene label visible; labels: {:?}",
            session.ui_stats().label_texts
        );
        assert!(
            has_label(&session, "Detail Title"),
            "prepareForSegue: delivered the detail title; labels: {:?}",
            session.ui_stats().label_texts
        );
        assert!(
            !session.rects_of_class("UINavigationBar").is_empty(),
            "navigation bar still present after push"
        );
        assert!(session.guest_presses() >= 1, "one guest press delivered");

        session
            .render_png(780, 1688, "/home/hatch/workspace/storyboard-detail.png")
            .expect("detail PNG");

        eprintln!("dispatches: {}", session.dispatch_count());
        eprintln!("guest IMP calls: {}", session.guest_imp_calls());
        eprintln!("guest routes: {:?}", session.guest_imp_dispatches());
        eprintln!("host routes: {:?}", session.host_dispatches());
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown after segue: {:?}",
            session.unknown_dispatches()
        );
    }
}
