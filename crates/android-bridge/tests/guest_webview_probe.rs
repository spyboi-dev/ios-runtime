//! Guest WebKit proof: WKWebView in guest code, with
//! the host parsing the HTML subset, running JS, and
//! painting the mirror.
//!
//! The webview fixture
//! (tests/fixtures/guest-webview-app.ipa, built by
//! tools/guest-dylib/build-guest-webkit.sh) loads HTML
//! with a title, an h1, a blue div, and six paragraphs;
//! the delegate records navigation order into a label.
//! Buttons evaluate JavaScript ("1+2" and
//! document.title), scroll the web view, load a data:
//! URL page, load a failing https URL, and reload.
//! Pixel checks read the rendered frame: heading ink in
//! the heading band, the div background color, and
//! after scrolling the blue band gone with later
//! paragraph ink present.
//!
//! Host asserts cover system-image discovery, binding
//! into the guest WebKit dylib, and guest-class
//! registration. Execution asserts run under qemu-aarch64.

use std::path::PathBuf;

fn webview_fixture_path() -> PathBuf {
    std::env::var_os("GUEST_WEBVIEW_IPA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/guest-webview-app.ipa")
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
    let buttons = session.button_rects();
    let (bx, by, bw, bh, _) = buttons
        .iter()
        .find(|(.., t)| t == title)
        .unwrap_or_else(|| panic!("button {title}; buttons: {buttons:?}"))
        .clone();
    tap(session, bx + bw / 2.0, by + bh / 2.0);
}

fn has_label(session: &android_bridge::hle_dispatch::RealAppSession, text: &str) -> bool {
    session.ui_stats().label_texts.iter().any(|t| t == text)
}

fn label_with_prefix(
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

fn session_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// WebKit pairs the webview fixture sends. In the guest
/// run every one must be guest-served and absent from
/// host routing.
#[cfg(target_arch = "aarch64")]
const COVERED: &[(&str, &str)] = &[
    ("WKWebView", "initWithFrame:configuration:"),
    ("WKWebView", "loadHTMLString:baseURL:"),
    ("WKWebView", "loadRequest:"),
    ("WKWebView", "evaluateJavaScript:completionHandler:"),
    ("WKWebView", "scrollView"),
    ("WKWebView", "navigationDelegate"),
    ("WKWebView", "setNavigationDelegate:"),
    ("WKWebView", "title"),
    ("WKWebView", "URL"),
    ("WKWebView", "estimatedProgress"),
    ("WKWebView", "isLoading"),
    ("WKWebView", "stopLoading"),
    ("WKWebView", "reload"),
    ("WKWebView", "configuration"),
    ("WKWebViewConfiguration", "preferences"),
    ("WKWebViewConfiguration", "userContentController"),
    ("WKWebViewConfiguration", "websiteDataStore"),
    ("WKWebViewConfiguration", "setWebsiteDataStore:"),
    ("WKPreferences", "javaScriptEnabled"),
    ("WKPreferences", "setJavaScriptEnabled:"),
    ("WKUserContentController", "userScripts"),
    ("WKWebsiteDataStore", "defaultDataStore"),
    ("WKWebsiteDataStore", "isPersistent"),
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
        let guest = route_count(&guest_routes, class, selector);
        let host = route_count(&host_routes, class, selector);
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
            let baseline_count = route_count(baseline, class, selector);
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

/// Count dark (ink) pixels in a pixel rect.
#[cfg(target_arch = "aarch64")]
fn ink_count(rgba: &[u8], width: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
    let mut count = 0usize;
    for py in y0..y1 {
        for px in x0..x1 {
            let i = ((py * width + px) * 4) as usize;
            if rgba[i] < 90 && rgba[i + 1] < 90 && rgba[i + 2] < 90 {
                count += 1;
            }
        }
    }
    count
}

/// Count pixels near the fixture div color #2244cc.
#[cfg(target_arch = "aarch64")]
fn blue_count(rgba: &[u8], width: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
    let mut count = 0usize;
    for py in y0..y1 {
        for px in x0..x1 {
            let i = ((py * width + px) * 4) as usize;
            let (r, g, b) = (rgba[i] as i32, rgba[i + 1] as i32, rgba[i + 2] as i32);
            if (r - 0x22).abs() < 40 && (g - 0x44).abs() < 40 && (b - 0xcc).abs() < 40 {
                count += 1;
            }
        }
    }
    count
}

#[test]
fn webview_fixture_on_guest_webkit() {
    let _guard = session_lock();
    let path = webview_fixture_path();
    let Ok(ipa) = std::fs::read(&path) else {
        eprintln!("webview fixture missing at {}; probe skipped", path.display());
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
        "/System/Library/Frameworks/WebKit.framework/WebKit",
    ] {
        assert!(
            report.system_images.iter().any(|name| name == image),
            "guest image {image} loaded"
        );
    }
    // WKPreferences is reached through the configuration
    // object, so the fixture never imports its class
    // symbol directly; registration is asserted below.
    for symbol in [
        "_OBJC_CLASS_$_WKWebView",
        "_OBJC_CLASS_$_WKWebViewConfiguration",
        "_OBJC_CLASS_$_WKWebsiteDataStore",
    ] {
        assert!(
            report.system_bound_symbols.iter().any(|s| s == symbol),
            "fixture import {symbol} bound into guest WebKit"
        );
    }
    for class in [
        "WKWebView",
        "WKWebViewConfiguration",
        "WKPreferences",
        "WKNavigation",
        "WKUserContentController",
        "WKWebsiteDataStore",
        "WKUserScript",
        "WKProcessPool",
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
        let baseline_host = match android_bridge::hle_dispatch::launch_real_ipa_session(&ipa) {
            Ok(mut baseline) => {
                let buttons = baseline.button_rects();
                if let Some((bx, by, bw, bh, _)) =
                    buttons.iter().find(|(.., title)| title == "Eval").cloned()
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

        // Guest run: WebKit served by the guest dylib.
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
        assert!(has_label(&session, "Guest WebKit"), "title label");
        // Delegate order: didStart then didFinish.
        assert!(
            has_label(&session, "start,finish"),
            "delegate order; labels: {:?}",
            session.ui_stats().label_texts
        );
        assert!(
            has_label(&session, "Title: Fixture Page"),
            "web title readback; labels: {:?}",
            session.ui_stats().label_texts
        );
        assert!(
            has_label(&session, "P:1.0 L:0"),
            "progress/loading readback; labels: {:?}",
            session.ui_stats().label_texts
        );
        assert!(
            has_label(&session, "Cfg: js=1 store=1 del=1 scripts=0"),
            "config readback; labels: {:?}",
            session.ui_stats().label_texts
        );
        let offset_label = label_with_prefix(&session, "Offset: ").expect("offset label");
        eprintln!("offset label: {offset_label}");
        let content_height: f64 = offset_label
            .split("H: ")
            .nth(1)
            .and_then(|tail| tail.trim().parse().ok())
            .unwrap_or(0.0);
        assert!(
            content_height > 400.0,
            "content taller than viewport, H={content_height}"
        );

        // Initial frame: web view at points (20,100,350,300),
        // rendered at 2x.
        let (width, height, rgba) = session.render_frame(780, 1688).expect("initial frame");
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-webview.png")
            .expect("webview PNG");
        eprintln!("frame {width}x{height}");
        // Heading band: points x 28..200, y 108..150.
        let heading_ink = ink_count(&rgba, width, 56, 216, 400, 300);
        eprintln!("heading ink: {heading_ink}");
        assert!(heading_ink > 200, "heading text ink, got {heading_ink}");
        // Div background #2244cc somewhere in the web view.
        let blue = blue_count(&rgba, width, 40, 200, 740, 800);
        eprintln!("blue pixels: {blue}");
        assert!(blue > 2000, "div background visible, got {blue}");
        // Authored point inside the div band near its right
        // edge (point x=350) is the div color.
        let mut div_pixel = [0u8; 4];
        let mut found_div = false;
        for py in 200..800u32 {
            let i = ((py * width + 700) * 4) as usize;
            let px = [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]];
            if (px[0] as i32 - 0x22).abs() < 40
                && (px[1] as i32 - 0x44).abs() < 40
                && (px[2] as i32 - 0xcc).abs() < 40
            {
                div_pixel = px;
                found_div = true;
                break;
            }
        }
        eprintln!("div pixel: {div_pixel:?}");
        assert!(found_div, "div color at authored column");

        // Eval: JS "1+2" -> 3, document.title -> fixture title.
        tap_button(&mut session, "Eval");
        assert!(
            has_label(&session, "JS: 3"),
            "JS eval 1+2; labels: {:?}",
            session.ui_stats().label_texts
        );
        assert!(
            has_label(&session, "DocTitle: Fixture Page"),
            "JS document.title; labels: {:?}",
            session.ui_stats().label_texts
        );

        // Scroll: offset 260, heading and blue band gone,
        // later paragraph ink present.
        tap_button(&mut session, "Scroll");
        let offset_label = label_with_prefix(&session, "Offset: ").expect("offset label");
        eprintln!("offset label after scroll: {offset_label}");
        assert!(
            offset_label.starts_with("Offset: 260"),
            "scroll offset readback: {offset_label}"
        );
        let (width, _height, rgba) = session.render_frame(780, 1688).expect("scrolled frame");
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-webview-scrolled.png")
            .expect("webview scrolled PNG");
        let blue_after = blue_count(&rgba, width, 40, 200, 740, 800);
        eprintln!("blue pixels after scroll: {blue_after}");
        assert_eq!(blue_after, 0, "div band scrolled away");
        let heading_after = ink_count(&rgba, width, 56, 216, 400, 300);
        eprintln!("heading band ink after scroll: {heading_after} (before {heading_ink})");
        assert!(
            heading_after * 2 < heading_ink,
            "heading gone after scroll: {heading_after} vs {heading_ink}"
        );
        // Later paragraph ink in the lower half of the web view.
        let lower_ink = ink_count(&rgba, width, 56, 560, 700, 790);
        eprintln!("lower ink after scroll: {lower_ink}");
        assert!(lower_ink > 200, "later paragraph ink, got {lower_ink}");

        // Data: URL load replaces the page.
        tap_button(&mut session, "Data");
        assert!(
            has_label(&session, "start,finish,start,finish"),
            "delegate order after data load; labels: {:?}",
            session.ui_stats().label_texts
        );
        assert!(
            has_label(&session, "Title: Data Page"),
            "data page title; labels: {:?}",
            session.ui_stats().label_texts
        );
        let url_label = label_with_prefix(&session, "URL: ").expect("url label");
        assert!(
            url_label.starts_with("URL: data:"),
            "data URL readback: {url_label}"
        );
        let (width, _height, rgba) = session.render_frame(780, 1688).expect("data frame");
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-webview-data.png")
            .expect("webview data PNG");
        let data_ink = ink_count(&rgba, width, 56, 216, 400, 300);
        eprintln!("data heading ink: {data_ink}");
        assert!(data_ink > 200, "data page heading ink, got {data_ink}");

        // Fail: https load fails through the delegate.
        tap_button(&mut session, "Fail");
        assert!(
            has_label(&session, "start,finish,start,finish,start,fail"),
            "delegate order after fail; labels: {:?}",
            session.ui_stats().label_texts
        );
        assert!(
            has_label(&session, "P:0.0 L:0"),
            "progress after fail; labels: {:?}",
            session.ui_stats().label_texts
        );

        // Reload retries the https load and fails again;
        // stopLoading is sent after it.
        tap_button(&mut session, "Reload");
        assert!(
            has_label(&session, "start,finish,start,finish,start,fail,start,fail"),
            "delegate order after reload; labels: {:?}",
            session.ui_stats().label_texts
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
