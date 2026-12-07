//! Guest UIKit slice 4 proof: gesture recognizers and
//! text depth in guest code.
//!
//! The gestures fixture
//! (tests/fixtures/guest-gestures-app.ipa, built by
//! tools/guest-dylib/build-guest-gestures.sh) covers the
//! UIGestureRecognizer family (tap, double-tap with a
//! failure requirement, long press on the logical clock,
//! pan translation, swipe direction, pinch scale and
//! rotation from two-touch updates, screen-edge pan,
//! shouldBegin and simultaneous-recognition delegate
//! gates) and UITextInput depth (selection round-trip,
//! position math, replaceRange through the delegate gate,
//! scroll-to-selection, input accessory rendering).
//!
//! Host asserts cover system-image discovery, binding into
//! the guest dylib, and guest-class registration. Execution
//! asserts run under qemu-aarch64.

use std::path::PathBuf;

fn gestures_fixture_path() -> PathBuf {
    std::env::var_os("GUEST_GESTURES_IPA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/guest-gestures-app.ipa")
        })
}

fn system_root() -> PathBuf {
    std::env::var_os("GUEST_SYSTEM_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/guest-dylib/guest-system")
        })
}

#[cfg(target_arch = "aarch64")]
fn tap(session: &mut android_bridge::hle_dispatch::RealAppSession, x: f32, y: f32) -> bool {
    use android_bridge::touch::TouchPhase;
    session.touch_window(TouchPhase::Down, x, y).expect("touch down");
    session.touch_window(TouchPhase::Up, x, y).expect("touch up")
}

#[cfg(target_arch = "aarch64")]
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

#[cfg(target_arch = "aarch64")]
fn has_label(session: &android_bridge::hle_dispatch::RealAppSession, text: &str) -> bool {
    session.ui_stats().label_texts.iter().any(|t| t == text)
}

#[cfg(target_arch = "aarch64")]
fn label_starting(
    session: &android_bridge::hle_dispatch::RealAppSession,
    prefix: &str,
) -> Option<String> {
    session
        .ui_stats()
        .label_texts
        .iter()
        .find(|t| t.starts_with(prefix))
        .cloned()
}

fn route_count(routes: &[(String, String, u64)], class: &str, selector: &str) -> u64 {
    routes
        .iter()
        .filter(|(c, s, _)| c == class && s == selector)
        .map(|(_, _, n)| *n)
        .sum()
}

/// Route counts record the receiver class. Gesture
/// selectors sum across the recognizer family; UIView
/// selectors sum across the guest view family.
fn route_count_family(routes: &[(String, String, u64)], class: &str, selector: &str) -> u64 {
    let family: &[&str] = match class {
        "UIGestureRecognizer" => &[
            "UIGestureRecognizer",
            "UITapGestureRecognizer",
            "UILongPressGestureRecognizer",
            "UIPanGestureRecognizer",
            "UIScreenEdgePanGestureRecognizer",
            "UISwipeGestureRecognizer",
            "UIPinchGestureRecognizer",
            "UIRotationGestureRecognizer",
            "UIHoverGestureRecognizer",
        ],
        "UIView" => &[
            "UIView",
            "UILabel",
            "UIControl",
            "UIButton",
            "UIImageView",
            "UIWindow",
            "UIScrollView",
            "UITextField",
            "UITextView",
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

/// Gesture/text pairs the fixture sends. Every one must be
/// guest-served and absent from host routing.
#[cfg(target_arch = "aarch64")]
const COVERED: &[(&str, &str)] = &[
    ("UITapGestureRecognizer", "initWithTarget:action:"),
    ("UITapGestureRecognizer", "setNumberOfTapsRequired:"),
    ("UILongPressGestureRecognizer", "setMinimumPressDuration:"),
    ("UIPanGestureRecognizer", "translationInView:"),
    ("UISwipeGestureRecognizer", "setDirection:"),
    ("UIPinchGestureRecognizer", "scale"),
    ("UIRotationGestureRecognizer", "rotation"),
    ("UIScreenEdgePanGestureRecognizer", "setEdges:"),
    ("UIGestureRecognizer", "requireGestureRecognizerToFail:"),
    ("UIGestureRecognizer", "setDelegate:"),
    ("UIGestureRecognizer", "state"),
    ("UIView", "addGestureRecognizer:"),
    ("UITextField", "selectedTextRange"),
    ("UITextField", "setSelectedTextRange:"),
    ("UITextField", "positionFromPosition:offset:"),
    ("UITextField", "textInRange:"),
    ("UITextField", "replaceRange:withText:"),
    ("UITextField", "beginningOfDocument"),
    ("UITextField", "endOfDocument"),
    ("UITextField", "comparePosition:toPosition:"),
    ("UITextField", "offsetFromPosition:toPosition:"),
    ("UITextField", "setInputAccessoryView:"),
    ("UITextView", "scrollRangeToVisible:"),
    ("UITextView", "setSelectedTextRange:"),
    ("UITextView", "endOfDocument"),
];

#[cfg(target_arch = "aarch64")]
fn assert_split(session: &android_bridge::hle_dispatch::RealAppSession) {
    let guest_routes = session.guest_imp_dispatches();
    let host_routes = session.host_dispatches();
    let mut covered_total = 0u64;
    for (class, selector) in COVERED {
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
    }
    eprintln!("covered guest-served dispatches: {covered_total}");
    eprintln!("guest routes: {:?}", guest_routes);
    eprintln!("host routes: {:?}", host_routes);
}

#[test]
fn gestures_fixture_on_guest_uikit() {
    let _guard = session_lock();
    let path = gestures_fixture_path();
    let Ok(ipa) = std::fs::read(&path) else {
        eprintln!("gestures fixture missing at {}; probe skipped", path.display());
        return;
    };
    let root = system_root();

    let report = android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, &root)
        .expect("launch_real_ipa_with_system");
    eprintln!("system images: {:?}", report.system_images);
    eprintln!("unresolved: {:?}", report.unresolved_symbols);
    eprintln!("system bound: {:?}", report.system_bound_symbols);
    eprintln!("fatal: {:?}", report.fatal);
    for symbol in [
        "_OBJC_CLASS_$_UITapGestureRecognizer",
        "_OBJC_CLASS_$_UILongPressGestureRecognizer",
        "_OBJC_CLASS_$_UIPanGestureRecognizer",
        "_OBJC_CLASS_$_UISwipeGestureRecognizer",
        "_OBJC_CLASS_$_UIPinchGestureRecognizer",
        "_OBJC_CLASS_$_UIRotationGestureRecognizer",
        "_OBJC_CLASS_$_UIScreenEdgePanGestureRecognizer",
        "_OBJC_CLASS_$_UITextRange",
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
        use android_bridge::touch::TouchPhase;
        let mut session = android_bridge::hle_dispatch::launch_real_ipa_session_with_system(
            &ipa,
            Some(root.as_path()),
        )
        .expect("guest session");
        assert!(session.window_is_guest(), "guest window is key and visible");
        eprintln!("labels: {:?}", session.ui_stats().label_texts);
        for text in [
            "Guest Gestures",
            "Tap: 0",
            "Single: 0",
            "Double: 0",
            "Long: idle",
            "Pan: 0,0",
            "Swipe: none",
            "Pinch: 1.00",
            "Rot: 0.00",
            "Edge: 0",
            "Gate: 0",
            "Text: hello world",
        ] {
            assert!(has_label(&session, text), "initial label {text:?}");
        }
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-gestures.png")
            .expect("gestures PNG");

        // Tap fires once, state reads Ended in the handler.
        tap(&mut session, 75.0, 125.0);
        assert!(
            has_label(&session, "Tap: 1 state 3"),
            "tap fired with ended state; labels: {:?}",
            session.ui_stats().label_texts
        );

        // Single tap waits for the double-tap failure window.
        tap(&mut session, 195.0, 125.0);
        assert!(has_label(&session, "Single: 0"), "single deferred");
        session.tick(400).expect("tick past failure window");
        assert!(has_label(&session, "Single: 1"), "single released after window");

        // Two quick taps fire the double recognizer instead.
        tap(&mut session, 195.0, 125.0);
        tap(&mut session, 195.0, 125.0);
        assert!(has_label(&session, "Double: 1"), "double-tap fired");
        session.tick(400).expect("tick after double");
        assert!(has_label(&session, "Single: 1"), "single suppressed by double");

        // Long press: began after the duration, ended on up.
        session
            .touch_window(TouchPhase::Down, 315.0, 125.0)
            .expect("long down");
        session.tick(600).expect("tick past press duration");
        assert!(has_label(&session, "Long: began"), "long press began");
        session
            .touch_window(TouchPhase::Up, 315.0, 125.0)
            .expect("long up");
        assert!(has_label(&session, "Long: ended"), "long press ended");

        // Pan reports the drag translation.
        drag(
            &mut session,
            &[(60.0, 205.0), (110.0, 205.0), (160.0, 205.0), (160.0, 205.0)],
        );
        assert!(
            has_label(&session, "Pan: 100,0"),
            "pan translation matches drag; labels: {:?}",
            session.ui_stats().label_texts
        );

        // Swipe direction both ways.
        drag(
            &mut session,
            &[(240.0, 205.0), (300.0, 205.0), (340.0, 205.0), (340.0, 205.0)],
        );
        assert!(has_label(&session, "Swipe: right"), "swipe right recognized");
        drag(
            &mut session,
            &[(340.0, 205.0), (290.0, 205.0), (250.0, 205.0), (250.0, 205.0)],
        );
        assert!(has_label(&session, "Swipe: left"), "swipe left recognized");

        // Pinch and rotation from two-touch updates.
        session.two_touch(105.0, 290.0, 2.0, 0.0).expect("pinch two-touch");
        assert!(has_label(&session, "Pinch: 2.00"), "pinch scale 2");
        session.two_touch(105.0, 290.0, 0.5, 0.0).expect("pinch shrink");
        assert!(has_label(&session, "Pinch: 0.50"), "pinch scale 0.5");
        session.two_touch(290.0, 290.0, 1.0, 0.5).expect("rotation two-touch");
        assert!(has_label(&session, "Rot: 0.50"), "rotation 0.5");

        // Edge pan: a mid-pad drag does not arm it; an
        // edge-start drag does.
        drag(
            &mut session,
            &[(60.0, 375.0), (90.0, 375.0), (110.0, 375.0), (110.0, 375.0)],
        );
        assert!(has_label(&session, "Edge: 0"), "edge pan not armed mid-pad");
        drag(
            &mut session,
            &[(5.0, 375.0), (40.0, 375.0), (80.0, 375.0), (80.0, 375.0)],
        );
        assert!(has_label(&session, "Edge: 1"), "edge pan fired from edge");

        // shouldBegin gate refuses the gate pad.
        tap(&mut session, 195.0, 375.0);
        assert!(has_label(&session, "Gate: 0"), "gate recognizer refused");

        // Simultaneous tap + pan both deliver on one touch.
        drag(&mut session, &[(290.0, 375.0), (300.0, 375.0), (300.0, 375.0)]);
        assert!(
            has_label(&session, "SimTap: 1"),
            "simultaneous tap delivered; labels: {:?}",
            session.ui_stats().label_texts
        );

        // Selection round-trip.
        tap(&mut session, 60.0, 568.0);
        assert!(
            has_label(&session, "Sel: 6,5 world"),
            "selection set/readback; labels: {:?}",
            session.ui_stats().label_texts
        );

        // replaceRange edits through the gate; the over-long
        // replacement is rejected.
        tap(&mut session, 155.0, 568.0);
        assert!(has_label(&session, "Text: HELLO world"), "replaceRange edited");
        assert!(
            has_label(&session, "Gate: HELLO world"),
            "over-long replaceRange rejected by delegate gate"
        );

        // Position math.
        tap(&mut session, 250.0, 568.0);
        assert!(
            has_label(&session, "Pos: cmp 1 off 5 len 11"),
            "position compare/offset/length; labels: {:?}",
            session.ui_stats().label_texts
        );

        // Input accessory bar renders above the keyboard
        // while the field is first responder.
        tap(&mut session, 195.0, 448.0);
        let (fw, fh, rgba) = session.render_frame(780, 1688).expect("frame");
        assert_eq!((fw, fh), (780, 1688));
        // Accessory center: y = 844 - 300 - 44 + 22 = 522 pt.
        let px = (522usize * 2) * 780 + 390;
        let (r, g, b) = (rgba[px * 4], rgba[px * 4 + 1], rgba[px * 4 + 2]);
        eprintln!("accessory pixel: [{r}, {g}, {b}]");
        assert!(
            (i32::from(r) - 51).abs() <= 12
                && (i32::from(g) - 153).abs() <= 12
                && (i32::from(b) - 230).abs() <= 12,
            "accessory bar pixel is the accessory color, got [{r}, {g}, {b}]"
        );

        // Scroll-to-selection moves the text view offset.
        tap(&mut session, 65.0, 742.0);
        let off = label_starting(&session, "Off: ").expect("off label");
        let value: i64 = off
            .trim_start_matches("Off: ")
            .parse()
            .unwrap_or_else(|_| panic!("off value parses: {off:?}"));
        eprintln!("scroll offset after scroll-to-selection: {value}");
        assert!(value > 100, "text view scrolled to selection: {off}");
        tap(&mut session, 335.0, 568.0);
        let off2 = label_starting(&session, "Off: ").expect("off label after read");
        let value2: i64 = off2
            .trim_start_matches("Off: ")
            .parse()
            .unwrap_or_else(|_| panic!("off value parses: {off2:?}"));
        assert!(value2 > 100, "guest contentOffset readback synced: {off2}");

        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-gestures-active.png")
            .expect("gestures active PNG");

        eprintln!("guest-run dispatches: {}", session.dispatch_count());
        eprintln!("guest IMP calls: {}", session.guest_imp_calls());
        eprintln!("unknown: {:?}", session.unknown_dispatches());
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown dispatches: {:?}",
            session.unknown_dispatches()
        );
        assert_split(&session);
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown after interactions"
        );
    }
}
