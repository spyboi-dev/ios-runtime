//! P1 proof: framework code as a real guest dylib.
//!
//! The fixture `tests/fixtures/guest-foundation-app.ipa`
//! (built by `tools/guest-dylib/build-guest-dylib.sh`) links
//! against `/System/Library/Frameworks/GuestFoundation.framework`
//! but does not embed it. The dylib ships in the guest system
//! image directory `tools/guest-dylib/guest-system`, built
//! from `tools/guest-dylib/src/GuestFoundation.m`: real
//! NSString/NSMutableString/NSNumber implementations in guest
//! code.
//!
//! Host asserts cover system-image discovery, export-graph
//! binding into the guest dylib, and guest-class registration.
//! Execution asserts (main returns 42, covered selectors
//! served by guest IMPs and absent from host routing) run
//! under qemu-aarch64.

use std::path::PathBuf;

fn fixture_path() -> PathBuf {
    std::env::var_os("GUEST_DYLIB_IPA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/guest-foundation-app.ipa")
        })
}

fn system_root() -> PathBuf {
    std::env::var_os("GUEST_SYSTEM_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/guest-dylib/guest-system")
        })
}

/// (class, selector) pairs the guest dylib covers. Every one
/// must be served by a guest IMP and none may appear in host
/// routing.
#[cfg(target_arch = "aarch64")]
const COVERED: &[(&str, &str)] = &[
    ("NSString", "stringWithUTF8String:"),
    ("NSString", "initWithUTF8String:"),
    ("NSString", "length"),
    ("NSString", "characterAtIndex:"),
    ("NSString", "UTF8String"),
    ("NSString", "isEqualToString:"),
    ("NSString", "stringByAppendingString:"),
    ("NSString", "rangeOfString:"),
    ("NSString", "hasPrefix:"),
    ("NSString", "hasSuffix:"),
    ("NSString", "uppercaseString"),
    ("NSString", "lowercaseString"),
    ("NSString", "substringFromIndex:"),
    ("NSString", "substringToIndex:"),
    ("NSString", "substringWithRange:"),
    ("NSString", "intValue"),
    ("NSString", "doubleValue"),
    ("NSMutableString", "stringWithString:"),
    ("NSMutableString", "appendString:"),
    ("NSMutableString", "setString:"),
    ("NSNumber", "numberWithInt:"),
    ("NSNumber", "numberWithDouble:"),
    ("NSNumber", "intValue"),
    ("NSNumber", "doubleValue"),
    ("NSNumber", "boolValue"),
    ("NSNumber", "stringValue"),
    ("NSNumber", "isEqualToNumber:"),
    ("NSNumber", "compare:"),
    ("GuestFoundationInfo", "version"),
    ("GuestFoundationInfo", "initializerRan"),
    ("GuestFoundationInfo", "arenaUsed"),
];

#[test]
fn guest_dylib_binds_and_dispatches() {
    let ipa = std::fs::read(fixture_path()).expect(
        "guest-foundation-app.ipa fixture present (run tools/guest-dylib/build-guest-dylib.sh)",
    );
    let root = system_root();
    assert!(
        root
            .join("System/Library/Frameworks/GuestFoundation.framework/GuestFoundation")
            .is_file(),
        "guest system image present at {} (run tools/guest-dylib/build-guest-dylib.sh)",
        root.display()
    );
    let report =
        android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, &root).expect("launch");

    eprintln!("system images: {:?}", report.system_images);
    eprintln!("system bound symbols: {:?}", report.system_bound_symbols);
    eprintln!("shipped images: {:?}", report.shipped_images);
    eprintln!("guest classes: {:?}", report.guest_classes);
    eprintln!("bound symbols: {}", report.bound_symbols);
    eprintln!("unresolved: {:?}", report.unresolved_symbols);
    eprintln!("bulk-bound: {:?}", report.bulk_bound_symbols);
    eprintln!(
        "initializers: {}/{}",
        report.initializers_run, report.initializers_found
    );
    eprintln!("executed: {}", report.executed);
    eprintln!("main_return: {:?}", report.main_return);
    eprintln!("dispatches: {}", report.dispatch_count);
    eprintln!("guest IMP calls: {}", report.guest_imp_calls);
    eprintln!("guest IMP dispatches: {:?}", report.guest_imp_dispatches);
    eprintln!("host dispatches: {:?}", report.host_dispatches);
    eprintln!("unknown dispatches: {:?}", report.unknown_dispatches);
    eprintln!("fatal: {:?}", report.fatal);

    assert!(
        report.system_images.iter().any(|name| {
            name == "/System/Library/Frameworks/GuestFoundation.framework/GuestFoundation"
        }),
        "the guest system image loads its framework dylib: {:?}",
        report.system_images
    );
    assert!(
        report.shipped_images.is_empty(),
        "the fixture embeds no framework: {:?}",
        report.shipped_images
    );
    for symbol in [
        "_OBJC_CLASS_$_NSString",
        "_OBJC_CLASS_$_NSMutableString",
        "_OBJC_CLASS_$_NSNumber",
        "_OBJC_CLASS_$_GuestFoundationInfo",
        "_guest_foundation_version",
        "_guest_string_checksum",
    ] {
        assert!(
            report.system_bound_symbols.iter().any(|s| s == symbol),
            "{symbol} bound from the guest dylib: {:?}",
            report.system_bound_symbols
        );
    }
    for class in ["NSString", "NSMutableString", "NSNumber", "GuestFoundationInfo"] {
        assert!(
            report.guest_classes.iter().any(|c| c == class),
            "{class} registered as a guest class: {:?}",
            report.guest_classes
        );
    }
    assert!(
        report.unresolved_symbols.is_empty(),
        "every import binds: {:?}",
        report.unresolved_symbols
    );
    assert!(report.fatal.is_none(), "no fatal error: {:?}", report.fatal);
    assert!(
        report.initializers_found >= 1,
        "the guest dylib constructor was found: {}",
        report.initializers_found
    );

    #[cfg(target_arch = "aarch64")]
    {
        assert!(report.executed, "guest code executed");
        assert_eq!(
            report.initializers_run, report.initializers_found,
            "all initializers ran, including the guest dylib's"
        );
        assert_eq!(
            report.main_return,
            Some(42),
            "main returns 42 only when every guest string/number computation agrees"
        );
        assert!(report.guest_imp_calls > 0, "guest IMPs executed");
        assert!(
            report.unknown_dispatches.is_empty(),
            "no unknown dispatches: {:?}",
            report.unknown_dispatches
        );
        // The P1 claim: covered selectors are served by guest
        // IMPs and never by host HLE routing.
        for (class, selector) in COVERED {
            let guest_count = report
                .guest_imp_dispatches
                .iter()
                .find(|(c, s, _)| c == class && s == selector)
                .map(|(_, _, count)| *count)
                .unwrap_or(0);
            assert!(
                guest_count > 0,
                "[{class} {selector}] served by a guest IMP: {:?}",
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
        // Host routing still serves the NSObject basics the
        // guest classes inherit (init through super), which
        // is the libsystem-bridge role, not framework logic.
        eprintln!(
            "P1 proof: {} covered selectors guest-served, host routing: {:?}",
            COVERED.len(),
            report.host_dispatches
        );
    }
}
