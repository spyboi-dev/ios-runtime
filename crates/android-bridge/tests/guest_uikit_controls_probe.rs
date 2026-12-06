//! Guest UIKit slice 3 proof: controls, text input,
//! stack, scroll depth, and picker in guest code.
//!
//! The Wave 2 fixture Controls tab runs fully guest-served:
//! switch toggle, slider 0.77, text field delegate gate
//! rejecting an over-long insert, stack layout, counter.
//! A baseline run on host UIKit measures how many
//! dispatches moved.
//!
//! The controls fixture
//! (tests/fixtures/guest-controls-app.ipa, built by
//! tools/guest-dylib/build-guest-controls.sh) covers
//! UIStepper, UISegmentedControl, UIProgressView,
//! UIActivityIndicatorView, UITextView, UIPickerView, and
//! a paging UIScrollView with delegate callbacks.
//!
//! Host asserts cover system-image discovery, binding into
//! the guest dylib, and guest-class registration. Execution
//! asserts run under qemu-aarch64.

use std::path::PathBuf;

fn wave2_fixture_path() -> PathBuf {
    std::env::var_os("UIKIT_FIXTURE_IPA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/home/hatch/workspace/uikit-fixture-test/UIKitFixture.ipa"))
}

fn controls_fixture_path() -> PathBuf {
    std::env::var_os("GUEST_CONTROLS_IPA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/guest-controls-app.ipa")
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

fn drag(
    session: &mut android_bridge::hle_dispatch::RealAppSession,
    points: &[(f32, f32)],
) -> bool {
    use android_bridge::touch::TouchPhase;
    let (x, y) = points[0];
    session.touch_window(TouchPhase::Down, x, y).expect("drag down");
    for (x, y) in &points[1..points.len() - 1] {
        session.touch_window(TouchPhase::Move, *x, *y).expect("drag move");
    }
    let (x, y) = points[points.len() - 1];
    session.touch_window(TouchPhase::Up, x, y).expect("drag up")
}

fn has_label(session: &android_bridge::hle_dispatch::RealAppSession, text: &str) -> bool {
    session.ui_stats().label_texts.iter().any(|t| t == text)
}

fn label_rect(
    session: &android_bridge::hle_dispatch::RealAppSession,
    text: &str,
) -> (f32, f32, f32, f32) {
    let rects = session.label_rects();
    let (_, x, y, w, h) = rects
        .iter()
        .find(|(t, ..)| t == text)
        .unwrap_or_else(|| {
            panic!(
                "label {text:?} present; have {:?}",
                rects.iter().map(|r| &r.0).collect::<Vec<_>>()
            )
        });
    (*x, *y, *w, *h)
}

fn route_count(routes: &[(String, String, u64)], class: &str, selector: &str) -> u64 {
    routes
        .iter()
        .filter(|(c, s, _)| c == class && s == selector)
        .map(|(_, _, n)| *n)
        .sum()
}

/// Route counts record the receiver class. Control
/// selectors sum across the control family; scroll
/// selectors sum across the scroll family (UITextView is a
/// scroll view); UIView selectors sum across the guest
/// view family.
fn route_count_family(routes: &[(String, String, u64)], class: &str, selector: &str) -> u64 {
    let family: &[&str] = match class {
        "UIControl" => &[
            "UIControl",
            "UIButton",
            "UISwitch",
            "UISlider",
            "UIStepper",
            "UISegmentedControl",
            "UITextField",
        ],
        "UIScrollView" => &[
            "UIScrollView",
            "UITableView",
            "UICollectionView",
            "UITextView",
        ],
        "UIView" => &[
            "UIView",
            "UILabel",
            "UIControl",
            "UIButton",
            "UIImageView",
            "UIWindow",
            "UIScrollView",
            "UITableView",
            "UITableViewCell",
            "UICollectionView",
            "UICollectionViewCell",
            "UICollectionReusableView",
            "UINavigationBar",
            "UITabBar",
            "UIToolbar",
            "UISwitch",
            "UISlider",
            "UIStepper",
            "UISegmentedControl",
            "UIProgressView",
            "UIActivityIndicatorView",
            "UITextField",
            "UITextView",
            "UIStackView",
            "UIPickerView",
        ],
        _ => &[class],
    };
    family.iter().map(|c| route_count(routes, c, selector)).sum()
}

fn session_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Control/text/stack pairs the Wave 2 fixture Controls
/// tab sends. In the guest run every one must be
/// guest-served and absent from host routing.
#[cfg(target_arch = "aarch64")]
const COVERED_CONTROLS: &[(&str, &str)] = &[
    ("UISwitch", "isOn"),
    ("UISlider", "setMinimumValue:"),
    ("UISlider", "setMaximumValue:"),
    ("UISlider", "setValue:"),
    ("UISlider", "value"),
    ("UITextField", "setPlaceholder:"),
    ("UITextField", "setDelegate:"),
    ("UITextField", "text"),
    ("UIStackView", "initWithArrangedSubviews:"),
    ("UIStackView", "setAxis:"),
    ("UIStackView", "setSpacing:"),
    ("UIControl", "addTarget:action:forControlEvents:"),
];

/// Pairs the controls fixture sends.
#[cfg(target_arch = "aarch64")]
const COVERED_FIXTURE: &[(&str, &str)] = &[
    ("UIStepper", "setMinimumValue:"),
    ("UIStepper", "setMaximumValue:"),
    ("UIStepper", "setStepValue:"),
    ("UIStepper", "setValue:"),
    ("UIStepper", "value"),
    ("UISegmentedControl", "initWithItems:"),
    ("UISegmentedControl", "setSelectedSegmentIndex:"),
    ("UISegmentedControl", "selectedSegmentIndex"),
    ("UIProgressView", "setProgress:"),
    ("UIProgressView", "progress"),
    ("UIActivityIndicatorView", "initWithActivityIndicatorStyle:"),
    ("UIActivityIndicatorView", "startAnimating"),
    ("UIActivityIndicatorView", "stopAnimating"),
    ("UIActivityIndicatorView", "isAnimating"),
    ("UITextView", "setDelegate:"),
    ("UITextView", "text"),
    ("UITextView", "insertText:"),
    ("UIPickerView", "setDataSource:"),
    ("UIPickerView", "setDelegate:"),
    ("UIPickerView", "selectRow:inComponent:animated:"),
    ("UIPickerView", "selectedRowInComponent:"),
    ("UIScrollView", "setContentSize:"),
    ("UIScrollView", "setPagingEnabled:"),
    ("UIScrollView", "setDelegate:"),
    ("UIScrollView", "setContentOffset:animated:"),
    ("UIScrollView", "contentOffset"),
    ("UIControl", "addTarget:action:forControlEvents:"),
];

#[cfg(target_arch = "aarch64")]
fn assert_split(
    session: &android_bridge::hle_dispatch::RealAppSession,
    covered: &[(&str, &str)],
    baseline_host: Option<&[(String, String, u64)]>,
) {
    let guest_routes = session.guest_imp_dispatches();
    let host_routes = session.host_dispatches();
    let mut covered_total = 0u64;
    let mut moved = 0u64;
    for (class, selector) in covered {
        let guest = route_count_family(&guest_routes, class, selector);
        let host = route_count_family(&host_routes, class, selector);
        assert_eq!(
            host, 0,
            "{class} {selector} must not be host-routed (guest {guest})"
        );
        assert!(
            guest > 0,
            "{class} {selector} must be guest-served in the fixture run"
        );
        covered_total += guest;
        if let Some(baseline) = baseline_host {
            let baseline_count = route_count_family(baseline, class, selector);
            eprintln!(
                "split {class} {selector}: baseline host {baseline_count} -> guest {guest}, host {host}"
            );
            moved += baseline_count;
        }
    }
    eprintln!("covered guest-served dispatches: {covered_total}");
    if baseline_host.is_some() {
        eprintln!("dispatches moved host->guest (baseline counts): {moved}");
    }
    eprintln!("guest routes: {:?}", guest_routes);
    eprintln!("host routes: {:?}", host_routes);
}

#[cfg(target_arch = "aarch64")]
fn exercise_controls_tab(session: &mut android_bridge::hle_dispatch::RealAppSession) {
    // Controls tab.
    tap(session, 292.0, 819.0);
    assert!(has_label(session, "Count: 0"), "controls tab selected");
    assert!(has_label(session, "Switch: OFF"), "switch starts off");
    assert!(has_label(session, "Slider: 0.00"), "slider starts at zero");

    // Stack layout: A stretches (fill), B keeps intrinsic.
    let (ax, _ay, aw, ah) = label_rect(session, "Stack A");
    let (bx, _by, bw, bh) = label_rect(session, "Stack B");
    eprintln!("stack rects: A=({ax},{aw}x{ah}) B=({bx},{bw}x{bh})");
    assert!((ax - 80.0).abs() < 1.5, "stack A at leading edge: {ax}");
    assert!(
        (bx - (ax + aw) - 12.0).abs() < 1.5,
        "stack spacing 12: B.x {bx}, A right {}",
        ax + aw
    );
    assert!(
        (aw + bw + 12.0 - 200.0).abs() < 2.0,
        "stack fills 200: {aw} + {bw} + 12"
    );
    assert!(aw > bw + 20.0, "fill stretches first child: A {aw} vs B {bw}");
    assert!((ah - 24.0).abs() < 1.5 && (bh - 24.0).abs() < 1.5, "stack heights 24");

    // Switch toggles through the guest IMPs.
    tap(session, 270.0, 236.0);
    assert!(has_label(session, "Switch: ON"), "switch toggled on");
    tap(session, 270.0, 236.0);
    assert!(has_label(session, "Switch: OFF"), "switch toggled off");
    tap(session, 270.0, 236.0);
    assert!(has_label(session, "Switch: ON"), "switch toggled on again");

    // Slider drag point sets 0.77.
    tap(session, 283.0, 326.0);
    assert!(has_label(session, "Slider: 0.77"), "slider at 0.77");

    // Counter button.
    let buttons = session.button_rects();
    let (bx, by, bw, bh, _) = buttons
        .iter()
        .find(|(.., title)| title == "Increment")
        .expect("Increment button")
        .clone();
    tap(session, bx + bw / 2.0, by + bh / 2.0);
    assert!(has_label(session, "Count: 1"), "counter incremented");

    // Text field: delegate gate rejects over-long insert.
    tap(session, 195.0, 480.0);
    session.keyboard_input("hello").expect("keyboard hello");
    assert!(has_label(session, "Text: hello"), "typed hello");
    session.keyboard_input("toolongtext").expect("keyboard long");
    assert!(has_label(session, "Text: hello"), "over-long insert rejected");
    session.keyboard_delete().expect("keyboard delete");
    assert!(has_label(session, "Text: hell"), "delete removed a character");
    session.keyboard_input("p").expect("keyboard p");
    assert!(has_label(session, "Text: hellp"), "typed p");
}

#[test]
fn wave2_fixture_controls_on_guest_uikit() {
    let _guard = session_lock();
    let path = wave2_fixture_path();
    let Ok(ipa) = std::fs::read(&path) else {
        eprintln!("fixture IPA missing at {}; probe skipped", path.display());
        return;
    };
    let root = system_root();

    let report = android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, &root)
        .expect("launch_real_ipa_with_system");
    eprintln!("system images: {:?}", report.system_images);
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
        "_OBJC_CLASS_$_UISwitch",
        "_OBJC_CLASS_$_UISlider",
        "_OBJC_CLASS_$_UITextField",
        "_OBJC_CLASS_$_UIStackView",
    ] {
        assert!(
            report.system_bound_symbols.iter().any(|s| s == symbol),
            "fixture import {symbol} bound into guest UIKit"
        );
    }
    for class in [
        "UISwitch",
        "UISlider",
        "UIStepper",
        "UISegmentedControl",
        "UIProgressView",
        "UIActivityIndicatorView",
        "UITextField",
        "UITextView",
        "UIStackView",
        "UIPickerView",
    ] {
        assert!(
            report.guest_classes.iter().any(|c| c == class),
            "guest class {class} registered"
        );
    }
    assert!(report.unresolved_symbols.is_empty(), "every import binds");
    assert!(report.fatal.is_none(), "no fatal error: {:?}", report.fatal);

    #[cfg(target_arch = "aarch64")]
    {
        // Baseline: host UIKit, no system image.
        let mut baseline =
            android_bridge::hle_dispatch::launch_real_ipa_session(&ipa).expect("baseline session");
        exercise_controls_tab(&mut baseline);
        let baseline_host = baseline.host_dispatches();
        eprintln!("baseline dispatches: {}", baseline.dispatch_count());
        drop(baseline);

        // Guest run: controls served by the guest dylib.
        let mut session = android_bridge::hle_dispatch::launch_real_ipa_session_with_system(
            &ipa,
            Some(root.as_path()),
        )
        .expect("guest session");
        assert!(session.window_is_guest(), "guest window is key and visible");
        assert_eq!(session.window_size(), (390.0, 844.0));
        tap(&mut session, 292.0, 819.0);
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-controls-tab.png")
            .expect("controls tab PNG");
        tap(&mut session, 97.0, 819.0);
        exercise_controls_tab(&mut session);
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-controls-tab-active.png")
            .expect("controls active PNG");

        eprintln!("guest-run dispatches: {}", session.dispatch_count());
        eprintln!("guest IMP calls: {}", session.guest_imp_calls());
        eprintln!("unknown: {:?}", session.unknown_dispatches());
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown dispatches: {:?}",
            session.unknown_dispatches()
        );
        assert_split(&session, COVERED_CONTROLS, Some(&baseline_host));
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown after interactions"
        );
    }
}

#[test]
fn controls_fixture_on_guest_uikit() {
    let _guard = session_lock();
    let path = controls_fixture_path();
    let Ok(ipa) = std::fs::read(&path) else {
        eprintln!("controls fixture missing at {}; probe skipped", path.display());
        return;
    };
    let root = system_root();

    let report = android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, &root)
        .expect("launch_real_ipa_with_system");
    eprintln!("system images: {:?}", report.system_images);
    eprintln!("unresolved: {:?}", report.unresolved_symbols);
    eprintln!("fatal: {:?}", report.fatal);
    for symbol in [
        "_OBJC_CLASS_$_UIStepper",
        "_OBJC_CLASS_$_UISegmentedControl",
        "_OBJC_CLASS_$_UIProgressView",
        "_OBJC_CLASS_$_UIActivityIndicatorView",
        "_OBJC_CLASS_$_UITextView",
        "_OBJC_CLASS_$_UIPickerView",
        "_OBJC_CLASS_$_UIScrollView",
    ] {
        assert!(
            report.system_bound_symbols.iter().any(|s| s == symbol),
            "fixture import {symbol} bound into guest UIKit"
        );
    }
    assert!(report.unresolved_symbols.is_empty(), "every import binds");
    assert!(report.fatal.is_none(), "no fatal error: {:?}", report.fatal);

    #[cfg(target_arch = "aarch64")]
    {
        let mut session = android_bridge::hle_dispatch::launch_real_ipa_session_with_system(
            &ipa,
            Some(root.as_path()),
        )
        .expect("guest session");
        assert!(session.window_is_guest(), "guest window is key and visible");
        eprintln!("labels: {:?}", session.ui_stats().label_texts);
        for text in [
            "Guest Controls",
            "Step: 0",
            "Seg: -1",
            "Prog: 0.25",
            "Spin: on",
            "Pick: Red/S",
            "Offset: 0",
            "Page 1",
        ] {
            assert!(has_label(&session, text), "initial label {text:?}");
        }
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-controls-fixture.png")
            .expect("fixture PNG");

        // Stepper: + side steps by 2, - side steps back.
        tap(&mut session, 300.0, 124.0);
        assert!(has_label(&session, "Step: 2"), "stepper incremented");
        tap(&mut session, 253.0, 124.0);
        assert!(has_label(&session, "Step: 0"), "stepper decremented");

        // Segmented: middle segment selects.
        tap(&mut session, 195.0, 206.0);
        assert!(has_label(&session, "Seg: 1"), "segment 1 selected");

        // Text view: gate caps at 10 characters.
        tap(&mut session, 195.0, 410.0);
        session.keyboard_input("abc").expect("keyboard abc");
        assert!(has_label(&session, "TV: abc"), "typed abc");
        session.keyboard_input("defghijklm").expect("keyboard long");
        assert!(has_label(&session, "TV: abc"), "over-long insert rejected");
        session.keyboard_delete().expect("keyboard delete");
        assert!(has_label(&session, "TV: ab"), "delete removed a character");

        // Picker: tap below center picks Green.
        tap(&mut session, 100.0, 585.0);
        assert!(has_label(&session, "Pick: Green/S"), "picker picked Green");

        // Paging scroll: drag up snaps to page 2 (120).
        drag(&mut session, &[(195.0, 780.0), (195.0, 730.0), (195.0, 700.0), (195.0, 700.0)]);
        assert!(has_label(&session, "Offset: 120"), "paging snapped to 120");

        // Bump: programmatic changes fire no events.
        tap(&mut session, 300.0, 680.0);
        assert!(has_label(&session, "Prog: 0.75"), "progress bumped");
        assert!(has_label(&session, "Spin: off"), "indicator stopped");
        assert!(has_label(&session, "TV: abxy"), "guest insertText appended");
        assert!(has_label(&session, "Offset: 240"), "programmatic scroll fired delegate");
        assert!(has_label(&session, "Step: 0"), "programmatic stepper set fired no event");
        assert!(has_label(&session, "Seg: 1"), "programmatic segment set fired no event");
        assert!(has_label(&session, "Pick: Green/S"), "programmatic picker set fired no event");

        // Read back every guest value.
        tap(&mut session, 300.0, 640.0);
        assert!(
            has_label(&session, "R:4/2/0.75/Blue/M/240"),
            "readback of guest state; labels: {:?}",
            session.ui_stats().label_texts
        );
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-controls-fixture-active.png")
            .expect("fixture active PNG");

        eprintln!("guest-run dispatches: {}", session.dispatch_count());
        eprintln!("guest IMP calls: {}", session.guest_imp_calls());
        eprintln!("unknown: {:?}", session.unknown_dispatches());
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown dispatches: {:?}",
            session.unknown_dispatches()
        );
        assert_split(&session, COVERED_FIXTURE, None);
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown after interactions"
        );
    }
}
