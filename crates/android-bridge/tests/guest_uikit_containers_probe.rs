//! Guest UIKit slice 2 proof: containers in guest code.
//!
//! The Wave 2 fixture (tools/build-uikit-fixture) runs with
//! the guest UIKit dylib in the system image: tab bar,
//! navigation push/pop, and the table (guest cells
//! Alpha-Epsilon) must be served by guest IMPs, with the
//! host keeping only alloc/init, presentation, and the
//! slice-3 control classes (switch/slider/text field/stack
//! view still bind host-side in this slice). A baseline run
//! on host UIKit measures how many dispatches moved.
//!
//! The containers fixture
//! (tests/fixtures/guest-containers-app.ipa, built by
//! tools/guest-dylib/build-guest-containers.sh) covers
//! UICollectionView: data-source round-trips, flow-layout
//! sizing, supplementary headers, and selection pushing a
//! detail controller.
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

fn containers_fixture_path() -> PathBuf {
    std::env::var_os("GUEST_CONTAINERS_IPA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/guest-containers-app.ipa")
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

fn label_center(session: &android_bridge::hle_dispatch::RealAppSession, text: &str) -> (f32, f32) {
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
    (x + w / 2.0, y + h / 2.0)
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

/// Route counts record the receiver class. App view
/// controllers record under their app class names, so
/// UIViewController selectors sum across classes; UIView
/// selectors sum across the guest view family.
fn route_count_family(routes: &[(String, String, u64)], class: &str, selector: &str) -> u64 {
    // App subclasses (view controllers, fixture cells)
    // record under their app class names.
    if matches!(
        class,
        "UIViewController" | "UITableViewCell" | "UICollectionViewCell"
    ) {
        return routes
            .iter()
            .filter(|(_, s, _)| s == selector)
            .map(|(_, _, n)| *n)
            .sum();
    }
    let family: &[&str] = match class {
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
        ],
        "UIScrollView" => &["UIScrollView", "UITableView", "UICollectionView"],
        "UICollectionReusableView" => {
            &["UICollectionReusableView", "UICollectionViewCell"]
        }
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

/// Container (class, selector) pairs slice 2 covers. In the
/// guest run every one the fixture sends must be
/// guest-served and absent from host routing.
#[cfg(target_arch = "aarch64")]
const COVERED: &[(&str, &str)] = &[
    ("UINavigationController", "initWithRootViewController:"),
    ("UINavigationController", "pushViewController:animated:"),
    ("UINavigationController", "popViewControllerAnimated:"),
    ("UITabBarController", "setViewControllers:"),
    ("UITabBarController", "setSelectedIndex:"),
    ("UITabBarController", "selectedViewController"),
    ("UIViewController", "navigationController"),
    ("UIViewController", "setTitle:"),
    ("UIViewController", "tabBarItem"),
    ("UIViewController", "setTabBarItem:"),
    ("UITableView", "initWithFrame:style:"),
    ("UITableView", "setDataSource:"),
    ("UITableView", "setDelegate:"),
    ("UITableView", "registerClass:forCellReuseIdentifier:"),
    ("UITableView", "reloadData"),
    ("UITableView", "dequeueReusableCellWithIdentifier:forIndexPath:"),
    ("UITableView", "deselectRowAtIndexPath:animated:"),
    ("UITableViewCell", "initWithStyle:reuseIdentifier:"),
    ("UITableViewCell", "textLabel"),
    ("UITableViewCell", "setSelected:animated:"),
    ("NSIndexPath", "indexPathForRow:inSection:"),
    ("NSIndexPath", "section"),
    ("NSIndexPath", "row"),
    ("UIScrollView", "setContentSize:"),
];

/// Collection pairs covered by the containers fixture.
#[cfg(target_arch = "aarch64")]
const COVERED_COLLECTION: &[(&str, &str)] = &[
    ("UICollectionView", "initWithFrame:collectionViewLayout:"),
    ("UICollectionView", "setDataSource:"),
    ("UICollectionView", "setDelegate:"),
    ("UICollectionView", "registerClass:forCellWithReuseIdentifier:"),
    (
        "UICollectionView",
        "registerClass:forSupplementaryViewOfKind:withReuseIdentifier:",
    ),
    ("UICollectionView", "reloadData"),
    (
        "UICollectionView",
        "dequeueReusableCellWithReuseIdentifier:forIndexPath:",
    ),
    (
        "UICollectionView",
        "dequeueReusableSupplementaryViewOfKind:withReuseIdentifier:forIndexPath:",
    ),
    ("UICollectionViewFlowLayout", "setItemSize:"),
    ("UICollectionViewFlowLayout", "setHeaderReferenceSize:"),
    ("UICollectionViewCell", "contentView"),
    ("NSIndexPath", "indexPathForItem:inSection:"),
    ("NSIndexPath", "item"),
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

#[test]
fn wave2_fixture_on_guest_containers() {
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
        "_OBJC_CLASS_$_UINavigationController",
        "_OBJC_CLASS_$_UITabBarController",
        "_OBJC_CLASS_$_UITableView",
        "_OBJC_CLASS_$_UITableViewCell",
    ] {
        assert!(
            report.system_bound_symbols.iter().any(|s| s == symbol),
            "fixture import {symbol} bound into guest UIKit"
        );
    }
    for class in [
        "UIScrollView",
        "UINavigationBar",
        "UIToolbar",
        "UITabBar",
        "UINavigationController",
        "UITabBarController",
        "UITableView",
        "UITableViewCell",
        "UICollectionView",
        "UICollectionViewCell",
        "UICollectionViewFlowLayout",
        "NSLayoutConstraint",
        "NSLayoutAnchor",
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
        for title in ["Alpha", "Beta", "Gamma", "Delta", "Epsilon"] {
            assert!(has_label(&baseline, title), "baseline cell {title}");
        }
        let (x, y) = label_center(&baseline, "Beta");
        tap(&mut baseline, x, y);
        assert!(has_label(&baseline, "Detail: Beta"), "baseline detail");
        tap(&mut baseline, 40.0, 69.0);
        tap(&mut baseline, 292.0, 819.0);
        assert!(has_label(&baseline, "Count: 0"), "baseline controls tab");
        let baseline_host = baseline.host_dispatches();
        eprintln!("baseline dispatches: {}", baseline.dispatch_count());
        drop(baseline);

        // Guest run: containers served by the guest dylib.
        let mut session = android_bridge::hle_dispatch::launch_real_ipa_session_with_system(
            &ipa,
            Some(root.as_path()),
        )
        .expect("guest session");
        assert!(session.window_is_guest(), "guest window is key and visible");
        assert_eq!(session.window_size(), (390.0, 844.0));
        eprintln!("labels: {:?}", session.ui_stats().label_texts);
        for title in ["Alpha", "Beta", "Gamma", "Delta", "Epsilon"] {
            assert!(has_label(&session, title), "guest cell label {title} present");
        }
        assert!(has_label(&session, "FIRST"), "first section header");
        assert!(has_label(&session, "SECOND"), "second section header");
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-containers-list.png")
            .expect("list PNG");

        // Tap Beta -> guest delegate pushes detail.
        let (x, y) = label_center(&session, "Beta");
        tap(&mut session, x, y);
        assert!(has_label(&session, "Detail: Beta"), "detail pushed");
        let (width, height, rgba) = session.render_frame(780, 1688).expect("detail frame");
        let pixel = |px: u32, py: u32| -> [u8; 4] {
            let i = ((py * width + px) * 4) as usize;
            [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
        };
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-containers-detail.png")
            .expect("detail PNG");
        let center = pixel((195.0 * 2.0) as u32, (381.0 * 2.0) as u32);
        eprintln!("draw center pixel: {center:?} ({width}x{height})");
        assert!(
            center[0] > 200 && (90..=170).contains(&center[1]) && center[2] < 80,
            "guest drawRect: painted orange, got {center:?}"
        );

        // Nav back button pops through the guest IMP.
        tap(&mut session, 40.0, 69.0);
        assert!(has_label(&session, "Alpha"), "back to list");
        assert!(!has_label(&session, "Detail: Beta"), "detail popped");

        // Tab switch through the guest tab controller.
        tap(&mut session, 292.0, 819.0);
        assert!(has_label(&session, "Count: 0"), "controls tab selected");
        assert!(has_label(&session, "Stack A"), "stack view arranged (host slice 3)");
        let centered = session
            .label_rects()
            .into_iter()
            .find(|(text, ..)| text == "Centered")
            .expect("centered label rect");
        eprintln!("centered rect: {centered:?}");
        let (_, cx, _cy, cw, ch) = centered;
        assert!(cw > 150.0 && ch > 20.0, "anchored label sized: {centered:?}");
        assert!(
            (cx + cw / 2.0 - 195.0).abs() < 3.0,
            "anchored label centered horizontally: {centered:?}"
        );
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-containers-controls.png")
            .expect("controls PNG");

        // Counter button (guest slice 1 class) still works.
        let buttons = session.button_rects();
        let (bx, by, bw, bh, _) = buttons
            .iter()
            .find(|(.., title)| title == "Increment")
            .expect("Increment button")
            .clone();
        tap(&mut session, bx + bw / 2.0, by + bh / 2.0);
        assert!(has_label(&session, "Count: 1"), "counter incremented");

        eprintln!("guest-run dispatches: {}", session.dispatch_count());
        eprintln!("guest IMP calls: {}", session.guest_imp_calls());
        eprintln!("unknown: {:?}", session.unknown_dispatches());
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown dispatches: {:?}",
            session.unknown_dispatches()
        );
        assert_split(&session, COVERED, Some(&baseline_host));
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown after interactions"
        );
    }
}

#[test]
fn collection_fixture_on_guest_containers() {
    let _guard = session_lock();
    let path = containers_fixture_path();
    let Ok(ipa) = std::fs::read(&path) else {
        eprintln!("containers fixture missing at {}; probe skipped", path.display());
        return;
    };
    let root = system_root();

    let report = android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, &root)
        .expect("launch_real_ipa_with_system");
    eprintln!("system images: {:?}", report.system_images);
    eprintln!("unresolved: {:?}", report.unresolved_symbols);
    eprintln!("fatal: {:?}", report.fatal);
    for symbol in [
        "_OBJC_CLASS_$_UICollectionView",
        "_OBJC_CLASS_$_UICollectionViewFlowLayout",
        "_OBJC_CLASS_$_UINavigationController",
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
        for title in ["A1", "A2", "A3", "B1", "B2"] {
            assert!(has_label(&session, title), "cell label {title} present");
        }
        assert!(has_label(&session, "Section 1"), "first header");
        assert!(has_label(&session, "Section 2"), "second header");
        assert!(has_label(&session, "Picked: none"), "picked label initial");
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-containers-grid.png")
            .expect("grid PNG");

        // Tap B1 -> delegate updates the label and pushes.
        let (x, y) = label_center(&session, "B1");
        tap(&mut session, x, y);
        assert!(has_label(&session, "Detail: B1"), "detail pushed");
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-containers-grid-detail.png")
            .expect("grid detail PNG");

        tap(&mut session, 40.0, 69.0);
        assert!(has_label(&session, "Picked: B1"), "picked label updated");
        assert!(!has_label(&session, "Detail: B1"), "detail popped");

        eprintln!("guest-run dispatches: {}", session.dispatch_count());
        eprintln!("guest IMP calls: {}", session.guest_imp_calls());
        eprintln!("unknown: {:?}", session.unknown_dispatches());
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown dispatches: {:?}",
            session.unknown_dispatches()
        );
        assert_split(&session, COVERED_COLLECTION, None);
    }
}
