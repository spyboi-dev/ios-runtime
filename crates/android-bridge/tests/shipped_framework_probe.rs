//! Milestone 75 proof: an IPA with embedded frameworks launches
//! with the frameworks bound for real.
//!
//! The fixture `tests/fixtures/framework-app.ipa` (built by
//! `tools/build-framework-app/`) contains:
//!
//! * `TestKit2.framework` — a leaf dylib exporting
//!   `testkit2_value()` returning 40.
//! * `TestKit.framework` — an Objective-C framework whose
//!   `TKAnswer` class answers `+answer` with
//!   `testkit2_value() + 2`, `-doubledAnswer` with twice that,
//!   and `+initializerRan` from a `__mod_init_func` constructor.
//! * `FrameworkApp` — a plain `main` that messages `TKAnswer`
//!   and returns 42 only when the framework's guest class
//!   dispatched for real (42, 84, and the initializer flag).
//!
//! Host asserts cover discovery, load order, graph binding, and
//! guest-class registration. The execution asserts (main
//! returns 42) run under qemu-aarch64, like the calculator
//! probe's execution stages.

use std::path::PathBuf;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/framework-app.ipa")
}

#[test]
fn shipped_frameworks_bind_and_dispatch() {
    let ipa = std::fs::read(fixture_path()).expect("framework-app.ipa fixture present");
    let report = android_bridge::hle_dispatch::launch_real_ipa(&ipa).expect("launch");

    eprintln!("shipped images: {:?}", report.shipped_images);
    eprintln!("shipped bound symbols: {:?}", report.shipped_bound_symbols);
    eprintln!("shipped skipped images: {:?}", report.shipped_skipped_images);
    eprintln!("guest classes: {:?}", report.guest_classes);
    eprintln!("bound symbols: {}", report.bound_symbols);
    eprintln!("unresolved: {:?}", report.unresolved_symbols);
    eprintln!("bulk-bound: {:?}", report.bulk_bound_symbols);
    eprintln!("initializers: {}/{}", report.initializers_run, report.initializers_found);
    eprintln!("executed: {}", report.executed);
    eprintln!("main_return: {:?}", report.main_return);
    eprintln!("dispatches: {}", report.dispatch_count);
    eprintln!("guest IMP calls: {}", report.guest_imp_calls);
    eprintln!("unknown dispatches: {:?}", report.unknown_dispatches);
    eprintln!("fatal: {:?}", report.fatal);

    assert!(
        report.shipped_skipped_images.is_empty(),
        "no shipped image skipped: {:?}",
        report.shipped_skipped_images
    );
    // Load order: the leaf framework first, then its dependent.
    assert_eq!(
        report.shipped_images,
        vec![
            "@rpath/TestKit2.framework/TestKit2".to_string(),
            "@rpath/TestKit.framework/TestKit".to_string(),
        ],
        "shipped images load in dependency order"
    );
    // The app's class reference binds against TestKit's exports;
    // TestKit's C import binds against TestKit2's.
    assert!(
        report
            .shipped_bound_symbols
            .iter()
            .any(|s| s == "_OBJC_CLASS_$_TKAnswer"),
        "TKAnswer class ref bound from shipped framework: {:?}",
        report.shipped_bound_symbols
    );
    assert!(
        report
            .shipped_bound_symbols
            .iter()
            .any(|s| s == "_testkit2_value"),
        "testkit2_value bound from shipped leaf dylib: {:?}",
        report.shipped_bound_symbols
    );
    // The framework's guest class is registered like the main
    // executable's classes.
    assert!(
        report.guest_classes.iter().any(|c| c == "TKAnswer"),
        "TKAnswer registered as a guest class: {:?}",
        report.guest_classes
    );
    assert!(
        report.unresolved_symbols.is_empty(),
        "every import binds: {:?}",
        report.unresolved_symbols
    );
    assert!(report.fatal.is_none(), "no fatal error: {:?}", report.fatal);
    assert!(
        report.initializers_found >= 1,
        "the framework constructor was found: {}",
        report.initializers_found
    );

    #[cfg(target_arch = "aarch64")]
    {
        assert!(report.executed, "guest code executed");
        assert_eq!(
            report.initializers_run, report.initializers_found,
            "all initializers ran, including the framework's"
        );
        assert_eq!(
            report.main_return,
            Some(42),
            "main returns 42 only when TKAnswer dispatched for real \
             (answer 42, doubled 84, initializer flag set)"
        );
        assert!(report.guest_imp_calls > 0, "framework guest IMPs executed");
        assert!(
            report.unknown_dispatches.is_empty(),
            "no unknown dispatches: {:?}",
            report.unknown_dispatches
        );
    }
}
