//! Guest argument-buffer PSB proof: the metal fixture
//! encodes a physical-storage-buffer pointer slot
//! through the guest Metal dylib and the bridge 1022
//! validated command block.
//!
//! The fixture's PSB stage builds an `MTLArgumentEncoder`
//! with one pointer descriptor, encodes a target buffer
//! at offset 16 into a 16-byte argument buffer, binds the
//! argument buffer to a compute encoder (flushing the
//! encode into the block), declares the target resident
//! with `useResource`, and dispatches. On a tier 2 host
//! the commit completes and the slot reads back as the
//! target's `gpuAddress` plus 16; on a tier 1 host the
//! commit refuses typed and the slot stays zero. A
//! second encode with an unaligned target offset must
//! refuse on every host with the slot untouched. The
//! label reports all three facts:
//! `PSB tier: <1|2> good: <ok|refused> bad: refused`.
//!
//! Under qemu-aarch64 there is no Vulkan device, so the
//! PSB gate is red and the tier 1 outcome is the
//! expected one; the real dereference is proven on
//! lavapipe by metal-compat's PSB probe test. Host
//! asserts cover system-image discovery, binding into
//! the guest Metal dylib, and guest-class registration.
//! Execution asserts run under qemu-aarch64.

use std::path::PathBuf;

fn metal_fixture_path() -> PathBuf {
    std::env::var_os("GUEST_METAL_IPA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/guest-metal-app.ipa")
        })
}

fn system_root() -> PathBuf {
    std::env::var_os("GUEST_SYSTEM_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/guest-dylib/guest-system")
        })
}

fn session_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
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
        .unwrap_or_else(|| panic!("button {title} present; buttons: {buttons:?}"))
        .clone();
    tap(session, bx + bw / 2.0, by + bh / 2.0);
}

fn has_label(session: &android_bridge::hle_dispatch::RealAppSession, text: &str) -> bool {
    session.ui_stats().label_texts.iter().any(|t| t == text)
}

fn route_count(
    routes: &[(String, String, u64)],
    class: &str,
    selector: &str,
) -> u64 {
    routes
        .iter()
        .filter(|(c, s, _)| c == class && s == selector)
        .map(|(_, _, n)| *n)
        .sum()
}

const COVERED: &[(&str, &str)] = &[
    ("MTLDevice", "argumentBuffersSupport"),
    ("MTLDevice", "newArgumentEncoderWithArguments:"),
    ("MTLArgumentDescriptor", "argumentDescriptor"),
    ("MTLArgumentDescriptor", "setIndex:"),
    ("MTLArgumentDescriptor", "setDataType:"),
    ("MTLArgumentDescriptor", "setArrayLength:"),
    ("MTLArgumentEncoder", "encodedLength"),
    ("MTLArgumentEncoder", "setArgumentBuffer:offset:"),
    ("MTLArgumentEncoder", "setBuffer:offset:atIndex:"),
    ("MTLComputeCommandEncoder", "useResource:usage:"),
    ("MTLComputeCommandEncoder", "setBuffer:offset:atIndex:"),
    ("MTLCommandBuffer", "commit"),
];

fn assert_split(
    session: &android_bridge::hle_dispatch::RealAppSession,
    covered: &[(&str, &str)],
) {
    let guest_routes = session.guest_imp_dispatches();
    let host_routes = session.host_dispatches();
    let mut covered_total = 0u64;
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
        eprintln!("split {class} {selector}: guest {guest}, host {host}");
    }
    eprintln!("covered guest-served dispatches: {covered_total}");
}

#[test]
fn psb_argument_buffer_on_guest_metal() {
    let _guard = session_lock();
    let path = metal_fixture_path();
    let Ok(ipa) = std::fs::read(&path) else {
        eprintln!("metal fixture missing at {}; probe skipped", path.display());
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
            .any(|name| name == "/System/Library/Frameworks/Metal.framework/Metal"),
        "guest Metal image loaded"
    );
    // The fixture references MTLArgumentDescriptor by class
    // (+argumentDescriptor), so that import binds; the
    // encoder arrives through the device factory method and
    // is covered by the class-registration assert below.
    for symbol in ["_OBJC_CLASS_$_MTLArgumentDescriptor"] {
        assert!(
            report.system_bound_symbols.iter().any(|s| s == symbol),
            "fixture import {symbol} bound into guest image"
        );
    }
    for class in ["MTLArgumentDescriptor", "MTLArgumentEncoder", "MTLDevice"] {
        assert!(
            report.guest_classes.iter().any(|c| c == class),
            "guest class {class} registered"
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
        eprintln!("labels: {:?}", session.ui_stats().label_texts);
        assert!(session.window_is_guest(), "guest window is key and visible");
        assert!(has_label(&session, "Metal OK"), "device created");
        assert!(has_label(&session, "PSB: -"), "psb label before tap");

        tap_button(&mut session, "PSB");
        eprintln!("labels: {:?}", session.ui_stats().label_texts);
        // One consistent outcome per host: tier 2 encodes
        // the real address; tier 1 refuses typed with the
        // slot untouched. The malformed encode refuses on
        // both. "partial" or "badslot" or "accepted" in
        // the label fails here.
        let tier1 = has_label(&session, "PSB tier: 1 good: refused bad: refused");
        let tier2 = has_label(&session, "PSB tier: 2 good: ok bad: refused");
        assert!(
            tier1 || tier2,
            "psb outcome label (tier1={tier1} tier2={tier2}); labels: {:?}",
            session.ui_stats().label_texts
        );
        eprintln!(
            "psb outcome: {}",
            if tier2 { "tier 2 encoded" } else { "tier 1 refused" }
        );
        // The fixture redraws after the PSB stage; the
        // redraw commit completes.
        assert!(has_label(&session, "Status: 4"), "redraw commit completed");
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown dispatches: {:?}",
            session.unknown_dispatches()
        );
        assert_split(&session, COVERED);
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown after interactions"
        );
    }
}
