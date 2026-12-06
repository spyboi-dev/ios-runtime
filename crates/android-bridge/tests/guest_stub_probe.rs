//! P3 proof: survey stub dylibs generated from the registry.
//!
//! `tools/guest-dylib/build-stub-proof.sh` generates the
//! PushKit stub source with `gen-stub`, compiles it as a
//! guest dylib into the guest system image, and packages
//! `tests/fixtures/guest-stub-app.ipa`, whose main calls stub
//! selectors and returns 42 only when the guest-side census
//! recorded exactly those hits.
//!
//! Host asserts cover stub discovery and binding; execution
//! asserts run under qemu-aarch64.

use std::path::PathBuf;

fn fixture_path() -> PathBuf {
    std::env::var_os("GUEST_STUB_IPA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/guest-stub-app.ipa")
        })
}

fn system_root() -> PathBuf {
    std::env::var_os("GUEST_SYSTEM_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/guest-dylib/guest-system")
        })
}

#[test]
fn survey_stub_records_guest_census() {
    let ipa = std::fs::read(fixture_path()).expect(
        "guest-stub-app.ipa fixture present (run tools/guest-dylib/build-stub-proof.sh)",
    );
    let root = system_root();
    assert!(
        root.join("System/Library/Frameworks/PushKit.framework/PushKit")
            .is_file(),
        "PushKit survey stub present at {} (run tools/guest-dylib/build-stub-proof.sh)",
        root.display()
    );
    let report =
        android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, &root).expect("launch");

    eprintln!("system images: {:?}", report.system_images);
    eprintln!("system bound symbols: {:?}", report.system_bound_symbols);
    eprintln!("guest classes: {:?}", report.guest_classes);
    eprintln!("unresolved: {:?}", report.unresolved_symbols);
    eprintln!("bulk-bound: {:?}", report.bulk_bound_symbols);
    eprintln!("bulk trap hits: {:?}", report.bulk_trap_hits);
    eprintln!("executed: {}", report.executed);
    eprintln!("main_return: {:?}", report.main_return);
    eprintln!("guest IMP dispatches: {:?}", report.guest_imp_dispatches);
    eprintln!("host dispatches: {:?}", report.host_dispatches);
    eprintln!("unknown dispatches: {:?}", report.unknown_dispatches);
    eprintln!("fatal: {:?}", report.fatal);

    assert!(
        report
            .system_images
            .iter()
            .any(|name| name == "/System/Library/Frameworks/PushKit.framework/PushKit"),
        "the PushKit stub loads from the system image: {:?}",
        report.system_images
    );
    for symbol in [
        "_OBJC_CLASS_$_PKPushRegistry",
        "_OBJC_CLASS_$_PKPushPayload",
        "_guest_survey_total",
        "_guest_survey_hits_for",
    ] {
        assert!(
            report.system_bound_symbols.iter().any(|s| s == symbol),
            "{symbol} bound from the stub dylib: {:?}",
            report.system_bound_symbols
        );
    }
    for class in ["PKPushRegistry", "PKPushPayload", "PKPushCredentials"] {
        assert!(
            report.guest_classes.iter().any(|c| c == class),
            "{class} registered as a guest class: {:?}",
            report.guest_classes
        );
    }
    assert!(report.fatal.is_none(), "no fatal error: {:?}", report.fatal);

    #[cfg(target_arch = "aarch64")]
    {
        assert!(report.executed, "guest code executed");
        assert_eq!(
            report.main_return,
            Some(42),
            "main returns 42 only when the guest census recorded the exact stub hits"
        );
        assert!(
            report.unknown_dispatches.is_empty(),
            "stub selectors resolve in guest code, never unknown: {:?}",
            report.unknown_dispatches
        );
        for (class, selector, count) in [
            ("PKPushRegistry", "setDelegate:", 1),
            ("PKPushRegistry", "desiredPushTypes", 2),
            ("PKPushRegistry", "pushTokenForType:", 1),
            ("PKPushPayload", "type", 1),
            ("PKPushPayload", "dictionaryPayload", 1),
        ] {
            let guest_count = report
                .guest_imp_dispatches
                .iter()
                .find(|(c, s, _)| c == class && s == selector)
                .map(|(_, _, found)| *found)
                .unwrap_or(0);
            assert_eq!(
                guest_count, count,
                "[{class} {selector}] guest-served {count} time(s): {:?}",
                report.guest_imp_dispatches
            );
            assert!(
                !report
                    .host_dispatches
                    .iter()
                    .any(|(c, s, _)| c == class && s == selector),
                "[{class} {selector}] must not be host-routed: {:?}",
                report.host_dispatches
            );
        }
        eprintln!("P3 proof: stub census lives in the guest dylib; host routing: {:?}", report.host_dispatches);
    }
}
