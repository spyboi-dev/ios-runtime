//! Guest QuartzCore proof: CALayer and friends in guest
//! code, with UIView.layer vending the guest layer.
//!
//! The layers fixture
//! (tests/fixtures/guest-layers-app.ipa, built by
//! tools/guest-dylib/build-guest-quartzcore.sh) builds a
//! card view whose layer has a 24pt corner radius with
//! masksToBounds and a red border, gradient/shape/text/
//! half-opacity sublayers, a delegate-drawn layer, basic
//! and keyframe animations, and a display link. Pixel
//! checks read the rendered frame: the corner pixel is
//! clipped to the window background, the border pixel is
//! red, the gradient midpoint is mid-gray, the shape
//! centroid is magenta, the half-opacity layer blends to
//! mid-gray and turns black after the animation applies
//! its final value.
//!
//! Host asserts cover system-image discovery, binding into
//! the guest QuartzCore dylib, and guest-class
//! registration. Execution asserts run under qemu-aarch64.

use std::path::PathBuf;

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
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/guest-dylib/guest-system")
        })
}

fn tap(session: &mut android_bridge::hle_dispatch::RealAppSession, x: f32, y: f32) -> bool {
    use android_bridge::touch::TouchPhase;
    session.touch_window(TouchPhase::Down, x, y).expect("touch down");
    session.touch_window(TouchPhase::Up, x, y).expect("touch up")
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

/// Route counts record the receiver class. CALayer
/// selectors sum across the layer family; UIView selectors
/// sum across the guest view family.
fn route_count_family(routes: &[(String, String, u64)], class: &str, selector: &str) -> u64 {
    let family: &[&str] = match class {
        "CALayer" => &[
            "CALayer",
            "CAGradientLayer",
            "CAShapeLayer",
            "CATextLayer",
            "CATransformLayer",
            "CAScrollLayer",
            "CATiledLayer",
            "CAReplicatorLayer",
            "CAEmitterLayer",
            "CAMetalLayer",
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

/// Layer pairs the layers fixture sends. In the guest run
/// every one must be guest-served and absent from host
/// routing.
#[cfg(target_arch = "aarch64")]
const COVERED: &[(&str, &str)] = &[
    ("UIView", "layer"),
    ("CALayer", "setCornerRadius:"),
    ("CALayer", "cornerRadius"),
    ("CALayer", "setMasksToBounds:"),
    ("CALayer", "setBorderWidth:"),
    ("CALayer", "setBorderColor:"),
    ("CALayer", "setBackgroundColor:"),
    ("CALayer", "setFrame:"),
    ("CALayer", "setOpacity:"),
    ("CALayer", "addSublayer:"),
    ("CALayer", "sublayers"),
    ("CALayer", "setNeedsDisplay"),
    ("CALayer", "addAnimation:forKey:"),
    ("CAGradientLayer", "setColors:"),
    ("CAGradientLayer", "setStartPoint:"),
    ("CAShapeLayer", "setPath:"),
    ("CAShapeLayer", "setFillColor:"),
    ("CATextLayer", "setString:"),
    ("CATextLayer", "setFontSize:"),
    ("CABasicAnimation", "animationWithKeyPath:"),
    ("CABasicAnimation", "setToValue:"),
    ("CAKeyframeAnimation", "setValues:"),
    ("CADisplayLink", "addToRunLoop:forMode:"),
    ("CATransaction", "begin"),
    ("CATransaction", "commit"),
    ("CATransaction", "setDisableActions:"),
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
fn layers_fixture_on_guest_quartzcore() {
    let _guard = session_lock();
    let path = layers_fixture_path();
    let Ok(ipa) = std::fs::read(&path) else {
        eprintln!("layers fixture missing at {}; probe skipped", path.display());
        return;
    };
    let root = system_root();

    let report = android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, &root)
        .expect("launch_real_ipa_with_system");
    eprintln!("system images: {:?}", report.system_images);
    eprintln!("guest classes: {:?}", report.guest_classes);
    eprintln!("unresolved: {:?}", report.unresolved_symbols);
    eprintln!("fatal: {:?}", report.fatal);
    for image in [
        "/System/Library/Frameworks/UIKit.framework/UIKit",
        "/System/Library/Frameworks/QuartzCore.framework/QuartzCore",
    ] {
        assert!(
            report.system_images.iter().any(|name| name == image),
            "guest image {image} loaded"
        );
    }
    for symbol in [
        "_OBJC_CLASS_$_CALayer",
        "_OBJC_CLASS_$_CAGradientLayer",
        "_OBJC_CLASS_$_CAShapeLayer",
        "_OBJC_CLASS_$_CATextLayer",
        "_OBJC_CLASS_$_CABasicAnimation",
        "_OBJC_CLASS_$_CAKeyframeAnimation",
        "_OBJC_CLASS_$_CADisplayLink",
        "_OBJC_CLASS_$_CATransaction",
    ] {
        assert!(
            report.system_bound_symbols.iter().any(|s| s == symbol),
            "fixture import {symbol} bound into guest QuartzCore"
        );
    }
    for class in [
        "CALayer",
        "CAGradientLayer",
        "CAShapeLayer",
        "CATextLayer",
        "CAAnimation",
        "CABasicAnimation",
        "CAKeyframeAnimation",
        "CATransaction",
        "CADisplayLink",
        "CAEAGLLayer",
        "CARenderer",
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
        // Baseline: host classes only, no system image.
        // The host CALayer surface is thin, so most covered
        // pairs count zero here; the run still measures
        // whatever the host served before the guest slice.
        let baseline_host = match android_bridge::hle_dispatch::launch_real_ipa_session(&ipa) {
            Ok(mut baseline) => {
                let buttons = baseline.button_rects();
                if let Some((bx, by, bw, bh, _)) =
                    buttons.iter().find(|(.., title)| title == "Animate").cloned()
                {
                    tap(&mut baseline, bx + bw / 2.0, by + bh / 2.0);
                }
                eprintln!("baseline dispatches: {}", baseline.dispatch_count());
                eprintln!("baseline unknown: {:?}", baseline.unknown_dispatches());
                Some(baseline.host_dispatches())
            }
            Err(error) => {
                eprintln!("baseline launch failed ({error}); moved counts unavailable");
                None
            }
        };

        // Guest run: layers served by the guest dylib.
        let mut session = android_bridge::hle_dispatch::launch_real_ipa_session_with_system(
            &ipa,
            Some(root.as_path()),
        )
        .expect("guest session");
        eprintln!("window size: {:?}", session.window_size());
        eprintln!("labels: {:?}", session.ui_stats().label_texts);
        eprintln!("dispatches: {}", session.dispatch_count());
        eprintln!("guest IMP calls: {}", session.guest_imp_calls());
        eprintln!("unknown: {:?}", session.unknown_dispatches());
        assert!(session.window_is_guest(), "guest window is key and visible");
        assert_eq!(session.window_size(), (390.0, 844.0));
        eprintln!("labels: {:?}", session.ui_stats().label_texts);
        assert!(has_label(&session, "Guest Layers"), "title label");
        assert!(
            has_label(&session, "R:24 O:0.5 S:4"),
            "initial readback; labels: {:?}",
            session.ui_stats().label_texts
        );

        let (width, height, rgba) = session.render_frame(780, 1688).expect("initial frame");
        let pixel = |px: u32, py: u32| -> [u8; 4] {
            let i = ((py * width + px) * 4) as usize;
            [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
        };
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-layers.png")
            .expect("layers PNG");
        eprintln!("frame {width}x{height}");

        // Corner pixel (point 42,122) is clipped to the
        // white window background, not the green subview.
        let corner = pixel(84, 244);
        eprintln!("corner pixel: {corner:?}");
        assert!(
            corner[0] > 240 && corner[1] > 240 && corner[2] > 240,
            "corner clipped to background, got {corner:?}"
        );
        // Inside the rounded corner (point 50,130) the
        // green subview shows.
        let inside = pixel(100, 260);
        eprintln!("inside-corner pixel: {inside:?}");
        assert!(
            inside[1] > 150 && inside[0] < 120 && inside[2] < 120,
            "green subview inside corner, got {inside:?}"
        );
        // Border pixel (point 195,122) is red.
        let border = pixel(390, 244);
        eprintln!("border pixel: {border:?}");
        assert!(
            border[0] > 200 && border[1] < 80 && border[2] < 80,
            "red border, got {border:?}"
        );
        // Gradient midpoint (point 195,170) is mid-gray
        // (blue to yellow at t=0.5).
        let mid = pixel(390, 340);
        eprintln!("gradient midpoint pixel: {mid:?}");
        assert!(
            (100..=155).contains(&mid[0])
                && (100..=155).contains(&mid[1])
                && (100..=155).contains(&mid[2]),
            "gradient midpoint, got {mid:?}"
        );
        // Shape centroid (point 100,260) is magenta.
        let shape = pixel(200, 520);
        eprintln!("shape pixel: {shape:?}");
        assert!(
            shape[0] > 200 && shape[1] < 80 && shape[2] > 200,
            "magenta shape, got {shape:?}"
        );
        // Half-opacity black over card gray (point 200,250)
        // blends to mid-gray.
        let blended = pixel(400, 500);
        eprintln!("opacity pixel: {blended:?}");
        assert!(
            (90..=140).contains(&blended[0])
                && (blended[0] as i32 - blended[1] as i32).abs() < 12
                && (blended[1] as i32 - blended[2] as i32).abs() < 12,
            "half-opacity blend, got {blended:?}"
        );
        // Delegate-drawn layer (point 100,400) is orange.
        let drawn = pixel(200, 800);
        eprintln!("delegate-drawn pixel: {drawn:?}");
        assert!(
            drawn[0] > 200 && (90..=170).contains(&drawn[1]) && drawn[2] < 80,
            "delegate layer orange, got {drawn:?}"
        );

        // Display link fires on renders.
        session.render_frame(780, 1688).expect("second frame");
        let ticks = session
            .ui_stats()
            .label_texts
            .iter()
            .find(|t| t.starts_with("Ticks: "))
            .and_then(|t| t["Ticks: ".len()..].parse::<i64>().ok())
            .unwrap_or(0);
        eprintln!("display link ticks: {ticks}");
        assert!(ticks >= 1, "display link fired, ticks {ticks}");

        // Animate: animations apply their final values.
        let buttons = session.button_rects();
        let (bx, by, bw, bh, _) = buttons
            .iter()
            .find(|(.., title)| title == "Animate")
            .expect("Animate button")
            .clone();
        tap(&mut session, bx + bw / 2.0, by + bh / 2.0);
        assert!(
            has_label(&session, "R:40 O:1.0 S:4"),
            "animation final values; labels: {:?}",
            session.ui_stats().label_texts
        );

        let (width, _height, rgba) = session.render_frame(780, 1688).expect("active frame");
        let pixel = |px: u32, py: u32| -> [u8; 4] {
            let i = ((py * width + px) * 4) as usize;
            [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
        };
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-layers-active.png")
            .expect("layers active PNG");
        let opaque = pixel(400, 500);
        eprintln!("post-animation opacity pixel: {opaque:?}");
        assert!(
            opaque[0] < 40 && opaque[1] < 40 && opaque[2] < 40,
            "opacity animation reached black, got {opaque:?}"
        );
        let border = pixel(390, 244);
        assert!(
            border[0] > 200 && border[1] < 80 && border[2] < 80,
            "border still red after animation, got {border:?}"
        );

        eprintln!("guest-run dispatches: {}", session.dispatch_count());
        eprintln!("guest IMP calls: {}", session.guest_imp_calls());
        eprintln!("unknown: {:?}", session.unknown_dispatches());
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown dispatches: {:?}",
            session.unknown_dispatches()
        );
        assert_split(&session, COVERED, baseline_host.as_deref());
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown after interactions"
        );
    }
}
