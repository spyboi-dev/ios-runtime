//! Guest UIKit slice 1 proof: UIKit behavior in guest code.
//!
//! The fixture `tests/fixtures/guest-uikit-app.ipa` (built by
//! `tools/guest-dylib/build-guest-uikit.sh`) links UIKit by
//! install name and does not embed it; the dylib ships in
//! the guest system image at
//! `tools/guest-dylib/guest-system/System/Library/Frameworks/UIKit.framework`.
//! The fixture builds a window with a label, a button, and a
//! symbol image view using only guest UIKit classes, runs
//! guest-side behavior checks (main returns 42), and the
//! probe taps the button twice: the label must go
//! Count: 0 -> Count: 1 -> Count: 2 through guest IMPs.
//!
//! The calculator test runs the real calculator IPA twice:
//! once on host UIKit (Wave 2 baseline) and once with the
//! guest UIKit dylib in the system image, and reports which
//! dispatches moved from host routing to guest IMPs. Stages
//! (bind, window + buttons, compute 7+8=15, 9x6=54, AC=0)
//! must stay green in the guest run.
//!
//! Host asserts cover system-image discovery, binding into
//! the guest dylib, and guest-class registration. Execution
//! asserts run under qemu-aarch64.

use std::path::PathBuf;

fn fixture_path() -> PathBuf {
    std::env::var_os("GUEST_UIKIT_IPA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/guest-uikit-app.ipa")
        })
}

fn system_root() -> PathBuf {
    std::env::var_os("GUEST_SYSTEM_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/guest-dylib/guest-system")
        })
}

fn calculator_path() -> PathBuf {
    std::env::var_os("REAL_IPA_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/home/hatch/workspace/real-app-test/iPhoneCalculator.ipa"))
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

fn route_count(routes: &[(String, String, u64)], class: &str, selector: &str) -> u64 {
    routes
        .iter()
        .filter(|(c, s, _)| c == class && s == selector)
        .map(|(_, _, n)| *n)
        .sum()
}

/// Route counts record the receiver class, so a UIView IMP
/// serving a UILabel receiver counts under UILabel. Sum the
/// covered class and its slice-1 subclasses.
fn route_count_family(routes: &[(String, String, u64)], class: &str, selector: &str) -> u64 {
    // App view controllers are guest subclasses with app
    // class names; their lifecycle routes record under the
    // app class. Sum every class for UIViewController
    // selectors.
    if class == "UIViewController" {
        return routes
            .iter()
            .filter(|(_, s, _)| s == selector)
            .map(|(_, _, n)| *n)
            .sum();
    }
    let family: &[&str] = match class {
        "UIView" => &["UIView", "UILabel", "UIControl", "UIButton", "UIImageView", "UIWindow"],
        "UIControl" => &["UIControl", "UIButton"],
        "UIResponder" => &[
            "UIResponder",
            "UIView",
            "UILabel",
            "UIControl",
            "UIButton",
            "UIImageView",
            "UIWindow",
            "UIViewController",
        ],
        "NSString" => &["NSString", "NSMutableString"],
        _ => &[class],
    };
    family.iter().map(|c| route_count(routes, c, selector)).sum()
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

/// (class, selector) pairs slice 1 covers. In the guest run
/// every one the app sends must be guest-served and absent
/// from host routing.
#[cfg(target_arch = "aarch64")]
const COVERED: &[(&str, &str)] = &[
    ("UIColor", "whiteColor"),
    ("UIColor", "blackColor"),
    ("UIColor", "lightGrayColor"),
    ("UIColor", "systemBlueColor"),
    ("UIColor", "systemOrangeColor"),
    ("UIColor", "colorWithRed:green:blue:alpha:"),
    ("UIColor", "colorWithHue:saturation:brightness:alpha:"),
    ("UIColor", "getRed:green:blue:alpha:"),
    ("UIFont", "systemFontOfSize:"),
    ("UIFont", "boldSystemFontOfSize:"),
    ("UIFont", "fontWithName:size:"),
    ("UIFont", "preferredFontForTextStyle:"),
    ("UIFont", "ascender"),
    ("UIFont", "descender"),
    ("UIFont", "lineHeight"),
    ("UIFont", "capHeight"),
    ("UIFont", "xHeight"),
    ("UIFont", "pointSize"),
    ("UIFont", "fontName"),
    ("UIImage", "systemImageNamed:"),
    ("UIImage", "systemImageNamed:withConfiguration:"),
    ("UIImage", "size"),
    ("UIImageSymbolConfiguration", "configurationWithPointSize:"),
    ("UIView", "initWithFrame:"),
    ("UIView", "addSubview:"),
    ("UIView", "subviews"),
    ("UIView", "superview"),
    ("UIView", "setBackgroundColor:"),
    ("UIView", "setFrame:"),
    ("UIView", "frame"),
    ("UIView", "center"),
    ("UIView", "setTag:"),
    ("UIView", "viewWithTag:"),
    ("UIView", "isDescendantOfView:"),
    ("UIView", "window"),
    ("UILabel", "initWithFrame:"),
    ("UILabel", "setText:"),
    ("UILabel", "setFont:"),
    ("UILabel", "setTextColor:"),
    ("UILabel", "setTextAlignment:"),
    ("UILabel", "intrinsicContentSize"),
    ("UIButton", "buttonWithType:"),
    ("UIButton", "setTitle:forState:"),
    ("UIButton", "setTitleColor:forState:"),
    ("UIButton", "titleForState:"),
    ("UIButton", "addTarget:action:forControlEvents:"),
    ("UIButton", "allTargets"),
    ("UIButton", "intrinsicContentSize"),
    ("UIImageView", "initWithImage:"),
    ("UIImageView", "setImage:"),
    ("UIScreen", "mainScreen"),
    ("UIScreen", "bounds"),
    ("UIScreen", "scale"),
    ("UIDevice", "currentDevice"),
    ("UIDevice", "model"),
    ("UIDevice", "systemVersion"),
    ("UIDevice", "identifierForVendor"),
    ("UIWindow", "initWithFrame:"),
    ("UIWindow", "setRootViewController:"),
    ("UIWindow", "makeKeyAndVisible"),
    ("UIWindow", "rootViewController"),
    ("UIWindow", "isKeyWindow"),
    ("UIViewController", "init"),
    ("UIViewController", "view"),
    ("UIViewController", "loadView"),
    ("UIViewController", "viewDidLoad"),
    ("UIViewController", "setView:"),
];

#[test]
fn guest_uikit_fixture_counter() {
    let _guard = session_lock();
    let ipa = std::fs::read(fixture_path()).expect(
        "guest-uikit-app.ipa fixture present (run tools/guest-dylib/build-guest-uikit.sh)",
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
    for symbol in [
        "_OBJC_CLASS_$_UILabel",
        "_OBJC_CLASS_$_UIButton",
        "_OBJC_CLASS_$_UIColor",
        "_OBJC_CLASS_$_UIFont",
        "_OBJC_CLASS_$_UIImage",
        "_OBJC_CLASS_$_UIWindow",
        "_OBJC_CLASS_$_UIViewController",
        "_UIApplicationMain",
    ] {
        assert!(
            report.system_bound_symbols.iter().any(|s| s == symbol),
            "fixture import {symbol} bound into guest UIKit"
        );
    }
    for class in [
        "UIResponder",
        "UIView",
        "UILabel",
        "UIControl",
        "UIButton",
        "UIImageView",
        "UIColor",
        "UIFont",
        "UIImage",
        "UIScreen",
        "UIDevice",
        "UIWindow",
        "UIViewController",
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
        assert_eq!(report.main_return, Some(42), "guest behavior checks pass");
        assert!(session.window_is_guest(), "guest window is key and visible");
        assert_eq!(session.window_size(), (390.0, 844.0));
        assert!(session.unknown_dispatches().is_empty(), "0 unknown dispatches");

        let stats = session.ui_stats();
        eprintln!("labels: {:?}", stats.label_texts);
        eprintln!("buttons: {}", stats.buttons);
        assert!(has_label(&session, "Guest UIKit"), "title label present");
        assert!(has_label(&session, "Count: 0"), "counter starts at 0");
        assert_eq!(stats.buttons, 1, "one button");

        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-uikit-initial.png")
            .expect("initial PNG");

        tap_button(&mut session, "Increment");
        eprintln!("after tap 1 labels: {:?}", session.ui_stats().label_texts);
        assert!(has_label(&session, "Count: 1"), "counter increments to 1");

        tap_button(&mut session, "Increment");
        eprintln!("after tap 2 labels: {:?}", session.ui_stats().label_texts);
        assert!(has_label(&session, "Count: 2"), "counter increments to 2");
        assert!(session.guest_presses() >= 2, "two guest presses delivered");

        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-uikit-tapped.png")
            .expect("tapped PNG");

        // Dispatch split: covered UIKit selectors guest-served,
        // none host-routed.
        let guest_routes = session.guest_imp_dispatches();
        let host_routes = session.host_dispatches();
        let mut covered_total = 0u64;
        for (class, selector) in COVERED {
            let guest = route_count_family(&guest_routes, class, selector);
            let host = route_count_family(&host_routes, class, selector);
            // `[super init]` legitimately lands in the host
            // NSObject basics; alloc/init host routing is
            // allowed by the slice-1 split.
            if *selector != "init" {
                assert_eq!(
                    host, 0,
                    "{class} {selector} must not be host-routed (guest {guest})"
                );
            }
            assert!(
                guest > 0,
                "{class} {selector} must be guest-served in the fixture run"
            );
            covered_total += guest;
        }
        eprintln!("covered guest-served dispatches: {covered_total}");
        eprintln!("guest routes: {:?}", guest_routes);
        eprintln!("host routes: {:?}", host_routes);
        assert!(session.unknown_dispatches().is_empty(), "0 unknown after taps");
    }
}

#[cfg(target_arch = "aarch64")]
fn calculator_compute(
    session: &mut android_bridge::hle_dispatch::RealAppSession,
    label: &str,
) {
    assert!(session.window_is_guest(), "{label}: guest window present");
    assert_eq!(session.window_size(), (390.0, 844.0), "{label}: window size");
    let stats = session.ui_stats();
    eprintln!("{label} buttons: {} labels: {:?}", stats.buttons, stats.label_texts);
    assert_eq!(stats.buttons, 22, "{label}: 22 calculator buttons");
    assert!(has_label(session, "0"), "{label}: display starts at 0");

    for title in ["7", "+", "8", "="] {
        tap_button(session, title);
    }
    assert!(has_label(session, "15"), "{label}: 7+8=15, labels {:?}", session.ui_stats().label_texts);

    tap_button(session, "AC");
    assert!(has_label(session, "0"), "{label}: AC clears to 0");

    for title in ["9", "\u{d7}", "6", "="] {
        tap_button(session, title);
    }
    assert!(has_label(session, "54"), "{label}: 9x6=54, labels {:?}", session.ui_stats().label_texts);
    assert!(session.guest_presses() >= 9, "{label}: nine guest presses");
    assert!(session.unknown_dispatches().is_empty(), "{label}: 0 unknown dispatches");
}

#[test]
fn calculator_on_guest_uikit() {
    let _guard = session_lock();
    let path = calculator_path();
    let Ok(ipa) = std::fs::read(&path) else {
        eprintln!("calculator IPA missing at {}; probe skipped", path.display());
        return;
    };
    let root = system_root();

    #[cfg(target_arch = "aarch64")]
    {
        // Wave 2 baseline: host UIKit, no system image.
        let mut baseline =
            android_bridge::hle_dispatch::launch_real_ipa_session(&ipa).expect("baseline session");
        calculator_compute(&mut baseline, "baseline");
        let baseline_host = baseline.host_dispatches();
        let baseline_dispatches = baseline.dispatch_count();
        eprintln!("baseline dispatches: {baseline_dispatches}");
        baseline
            .render_png(780, 1688, "/home/hatch/workspace/guest-uikit-calc-baseline.png")
            .expect("baseline PNG");
        drop(baseline);

        // Guest run: GuestFoundation + GuestUIKit system image.
        let mut session = android_bridge::hle_dispatch::launch_real_ipa_session_with_system(
            &ipa,
            Some(root.as_path()),
        )
        .expect("guest session");
        let report = session.report();
        eprintln!("guest system images: {:?}", report.system_images);
        eprintln!("guest system bound: {:?}", report.system_bound_symbols);
        assert!(
            report
                .system_images
                .iter()
                .any(|name| name == "/System/Library/Frameworks/UIKit.framework/UIKit"),
            "calculator binds into guest UIKit"
        );
        calculator_compute(&mut session, "guest");
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-uikit-calc-compute.png")
            .expect("guest compute PNG");

        // Dispatch movement: covered selectors leave host
        // routing and run as guest IMPs.
        let guest_routes = session.guest_imp_dispatches();
        let host_routes = session.host_dispatches();
        eprintln!("guest-run dispatches: {}", session.dispatch_count());
        eprintln!("guest IMP calls: {}", session.guest_imp_calls());
        let mut moved = 0u64;
        for (class, selector) in COVERED {
            let baseline_count = route_count_family(&baseline_host, class, selector);
            let guest = route_count_family(&guest_routes, class, selector);
            let host = route_count_family(&host_routes, class, selector);
            if baseline_count > 0 || guest > 0 {
                eprintln!(
                    "split {class} {selector}: baseline host {baseline_count} -> guest {guest}, host {host}"
                );
            }
            // `init` keeps a host NSObject-basics leg via
            // `[super init]`; alloc/init host routing is
            // allowed by the slice-1 split.
            if baseline_count > 0 && *selector != "init" {
                assert_eq!(host, 0, "{class} {selector} still host-routed in guest run");
                assert!(guest > 0, "{class} {selector} not guest-served in guest run");
                moved += baseline_count;
            }
        }
        eprintln!("dispatches moved host->guest (baseline counts): {moved}");
        assert!(moved > 0, "some dispatches moved to guest");
        eprintln!("guest routes: {:?}", guest_routes);
        eprintln!("host routes: {:?}", host_routes);
    }
}
