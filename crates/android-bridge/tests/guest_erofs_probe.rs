//! P3 proof: the packed EROFS guest image launches the P1
//! fixture with results identical to the directory image.
//!
//! `tools/guest-dylib/build-all-stubs.sh` assembles
//! `tools/guest-dylib/guest-image/` (survey stubs for every
//! registry framework plus the real GuestFoundation dylib)
//! and packs `tools/guest-dylib/guest-system.erofs`. This
//! probe launches `tests/fixtures/guest-foundation-app.ipa`
//! against the EROFS file and against the directory tree and
//! asserts both runs agree: main returns 42, the same guest
//! IMP dispatch table, the same host routing, no unknowns.
//!
//! Host asserts cover discovery and binding; execution
//! asserts run under qemu-aarch64.

use std::path::PathBuf;

fn fixture_path() -> PathBuf {
    std::env::var_os("GUEST_DYLIB_IPA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/guest-foundation-app.ipa")
        })
}

fn erofs_path() -> PathBuf {
    std::env::var_os("GUEST_SYSTEM_EROFS")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tools/guest-dylib/guest-system.erofs")
        })
}

fn dir_path() -> PathBuf {
    std::env::var_os("GUEST_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/guest-dylib/guest-image")
        })
}

#[test]
fn erofs_image_matches_directory_image() {
    let ipa = std::fs::read(fixture_path()).expect("guest-foundation-app.ipa fixture present");
    let erofs = erofs_path();
    let dir = dir_path();
    if !erofs.is_file()
        || !dir
            .join("System/Library/Frameworks/GuestFoundation.framework/GuestFoundation")
            .is_file()
    {
        eprintln!(
            "packed guest image or guest image directory missing ({} / {}); probe skipped (run tools/guest-dylib/build-all-stubs.sh)",
            erofs.display(),
            dir.display()
        );
        return;
    }

    let from_erofs =
        android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, &erofs).expect("erofs launch");
    let from_dir =
        android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, &dir).expect("dir launch");

    eprintln!("erofs system images: {} loaded", from_erofs.system_images.len());
    eprintln!("dir system images: {} loaded", from_dir.system_images.len());
    eprintln!("erofs main_return: {:?}", from_erofs.main_return);
    eprintln!("dir main_return: {:?}", from_dir.main_return);
    eprintln!("erofs guest IMP calls: {}", from_erofs.guest_imp_calls);
    eprintln!("dir guest IMP calls: {}", from_dir.guest_imp_calls);
    eprintln!("erofs guest IMP dispatches: {:?}", from_erofs.guest_imp_dispatches);
    eprintln!("erofs host dispatches: {:?}", from_erofs.host_dispatches);
    eprintln!("erofs unknown: {:?}", from_erofs.unknown_dispatches);
    eprintln!("erofs fatal: {:?}", from_erofs.fatal);

    assert_eq!(
        from_erofs.system_images, from_dir.system_images,
        "EROFS and directory discovery load the same images in the same order"
    );
    assert!(
        from_erofs.system_images.len() > 100,
        "the full stub image loads: {} images",
        from_erofs.system_images.len()
    );
    assert!(
        from_erofs
            .system_images
            .iter()
            .any(|n| n == "/System/Library/Frameworks/GuestFoundation.framework/GuestFoundation"),
        "real guest dylib present beside the stubs"
    );
    assert_eq!(
        from_erofs.system_bound_symbols, from_dir.system_bound_symbols,
        "binding identical across packagings"
    );
    assert!(
        from_erofs
            .system_images
            .iter()
            .any(|n| n == "/usr/lib/libSystem.B.dylib"),
        "guest libSystem present in usr/lib"
    );
    assert!(
        from_erofs.system_bound_symbols.iter().any(|s| s == "_memset"),
        "stub memset calls bind to the guest libSystem, not a trap: {:?}",
        from_erofs.system_bound_symbols
    );
    {
        // Registration order is not part of the contract;
        // the registered set is.
        let erofs_classes: std::collections::BTreeSet<&String> =
            from_erofs.guest_classes.iter().collect();
        let dir_classes: std::collections::BTreeSet<&String> =
            from_dir.guest_classes.iter().collect();
        assert_eq!(
            erofs_classes.len(),
            dir_classes.len(),
            "guest class counts identical across packagings"
        );
        let only_erofs: Vec<&&String> = erofs_classes.difference(&dir_classes).take(10).collect();
        let only_dir: Vec<&&String> = dir_classes.difference(&erofs_classes).take(10).collect();
        assert!(
            only_erofs.is_empty() && only_dir.is_empty(),
            "guest class sets identical; only-erofs {only_erofs:?} only-dir {only_dir:?}"
        );
        eprintln!("guest classes registered: {}", erofs_classes.len());
    }
    assert!(from_erofs.fatal.is_none(), "no fatal: {:?}", from_erofs.fatal);
    assert!(
        from_erofs.unresolved_symbols.is_empty(),
        "every import binds: {:?}",
        from_erofs.unresolved_symbols
    );

    #[cfg(target_arch = "aarch64")]
    {
        assert!(from_erofs.executed, "guest code executed");
        assert_eq!(from_erofs.main_return, Some(42), "P1 fixture returns 42");
        assert_eq!(from_dir.main_return, Some(42), "directory run returns 42");
        assert_eq!(
            from_erofs.guest_imp_calls, from_dir.guest_imp_calls,
            "guest IMP call counts identical"
        );
        assert_eq!(
            from_erofs.guest_imp_dispatches, from_dir.guest_imp_dispatches,
            "guest IMP dispatch tables identical"
        );
        assert_eq!(
            from_erofs.host_dispatches, from_dir.host_dispatches,
            "host routing identical"
        );
        assert!(
            from_erofs.unknown_dispatches.is_empty(),
            "no unknown dispatches: {:?}",
            from_erofs.unknown_dispatches
        );
        assert!(
            from_erofs.guest_imp_calls >= 120,
            "P1 proof numbers hold under the full image: {} guest IMP calls",
            from_erofs.guest_imp_calls
        );
        eprintln!(
            "P3 EROFS proof: main_return 42, {} guest IMP calls, {} guest-served selectors, host routing {:?}",
            from_erofs.guest_imp_calls,
            from_erofs.guest_imp_dispatches.len(),
            from_erofs.host_dispatches
        );
    }
}
