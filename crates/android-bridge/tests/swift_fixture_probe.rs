//! P2 integration proof: the Swift fixture app runs end to
//! end through the real loader against the merged guest
//! system image (P2 Swift/Foundation components + P3 survey
//! stubs + guest libSystem) and prints its computed result.
//!
//! The P2 components image is a CI artifact, never
//! committed: download the `guest-components` artifact from
//! the Build guest components workflow and unpack
//! `guest-image.tar.gz` at `~/workspace/guest-components-image/`
//! (or point `GUEST_COMPONENTS_DIR` at the unpacked root).
//! The P3 stub image comes from
//! `tools/guest-dylib/build-all-stubs.sh`. The probe merges
//! both trees with symlinks into a temp root, so the 109 MB
//! components image is never duplicated. Without either
//! input the probe skips, matching `guest_erofs_probe`.
//!
//! Host asserts cover discovery and binding; execution
//! asserts run under qemu-aarch64.

use std::path::{Path, PathBuf};

fn fixture_path() -> PathBuf {
    std::env::var_os("SWIFT_FIXTURE_IPA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/SwiftFixture.ipa")
        })
}

fn components_dir() -> PathBuf {
    std::env::var_os("GUEST_COMPONENTS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../../guest-components-image/guest-image")
        })
}

fn stub_image_dir() -> PathBuf {
    std::env::var_os("GUEST_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/guest-dylib/guest-image")
        })
}

fn link_tree(from: &Path, into: &Path) {
    let Ok(entries) = std::fs::read_dir(from) else {
        return;
    };
    for entry in entries.flatten() {
        let src = entry.path();
        let dst = into.join(entry.file_name());
        if src.is_dir() {
            let _ = std::fs::create_dir_all(&dst);
            link_tree(&src, &dst);
        } else if !dst.exists() {
            #[cfg(unix)]
            let _ = std::os::unix::fs::symlink(&src, &dst);
            #[cfg(not(unix))]
            let _ = std::fs::copy(&src, &dst);
        }
    }
}

/// Frameworks in the fixture's dependency closure. The full
/// stub image carries 200+ survey frameworks; binding all of
/// them under qemu takes tens of minutes of emulated host
/// code and proves nothing about the fixture, whose dyld
/// closure is what a real launch loads. The full-image bind
/// is verified on the host (SWIFT_FIXTURE_FULL_IMAGE=1).
const CLOSURE_FRAMEWORKS: &[&str] = &[
    "Foundation",
    "CoreFoundation",
    "Combine",
    "UIKit",
    "CoreGraphics",
    "QuartzCore",
    "CoreText",
    "ImageIO",
    "CoreServices",
    "CFNetwork",
    "Security",
    "SystemConfiguration",
    "CoreData",
    "CoreLocation",
    "UniformTypeIdentifiers",
    "Metal",
    "AVFoundation",
    "CoreMedia",
    "CoreVideo",
    "CoreAudio",
    "AudioToolbox",
    "Accelerate",
    "simd",
];

fn link_stub_tree(stubs: &Path, into: &Path) {
    if std::env::var_os("SWIFT_FIXTURE_FULL_IMAGE").is_some() {
        link_tree(stubs, into);
        return;
    }
    // Root files (stub-classes.txt) and usr/ come across
    // whole; frameworks are filtered to the closure.
    let Ok(entries) = std::fs::read_dir(stubs) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let src = entry.path();
        if name == "System" {
            let frameworks = src.join("Library/Frameworks");
            let dst_frameworks = into.join("System/Library/Frameworks");
            let _ = std::fs::create_dir_all(&dst_frameworks);
            if let Ok(framework_entries) = std::fs::read_dir(&frameworks) {
                for framework in framework_entries.flatten() {
                    let dir_name = framework.file_name().to_string_lossy().to_string();
                    let stem = dir_name.trim_end_matches(".framework");
                    if CLOSURE_FRAMEWORKS.contains(&stem) {
                        link_tree(&framework.path(), &dst_frameworks.join(&dir_name));
                    }
                }
            }
            // Non-framework System content (Library/PrivateFrameworks
            // is skipped with the closure filter).
            let library = src.join("Library");
            if let Ok(library_entries) = std::fs::read_dir(&library) {
                for item in library_entries.flatten() {
                    if item.file_name() != "Frameworks" && item.file_name() != "PrivateFrameworks" {
                        link_tree(&item.path(), &into.join("System/Library").join(item.file_name()));
                    }
                }
            }
        } else if src.is_dir() {
            link_tree(&src, &into.join(&name));
        } else {
            let dst = into.join(&name);
            if !dst.exists() {
                #[cfg(unix)]
                let _ = std::os::unix::fs::symlink(&src, &dst);
                #[cfg(not(unix))]
                let _ = std::fs::copy(&src, &dst);
            }
        }
    }
}

/// Merge the P3 stub image and the P2 components image into
/// one system root. P2 wins on shared paths (its C libraries
/// are the real builds); P3 supplies the framework stubs,
/// guest UIKit/Foundation dylibs, libSystem, and
/// stub-classes.txt.
fn merged_root() -> Option<PathBuf> {
    let components = components_dir();
    let stubs = stub_image_dir();
    if !components.join("usr/lib/swift/libswiftCore.dylib").is_file()
        || !stubs.join("usr/lib/libSystem.B.dylib").is_file()
    {
        eprintln!(
            "guest components or stub image missing ({} / {}); probe skipped",
            components.display(),
            stubs.display()
        );
        return None;
    }
    let root = std::env::temp_dir().join(format!("swift-guest-image-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).ok()?;
    link_stub_tree(&stubs, &root);
    link_tree(&components, &root);
    Some(root)
}

#[test]
fn swift_fixture_runs_on_guest_components() {
    let Some(root) = merged_root() else {
        return;
    };
    let ipa = std::fs::read(fixture_path()).expect("SwiftFixture.ipa fixture present");
    let report = android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, &root)
        .expect("swift fixture launch");

    eprintln!("system images: {} loaded", report.system_images.len());
    eprintln!("system skipped (wrong arch): {:?}", report.system_skipped_images);
    for name in &report.system_images {
        if name.contains("swift") || name.contains("libSystem") || name.contains("libc++") {
            eprintln!("  image {name}");
        }
    }
    eprintln!("system bound symbols: {}", report.system_bound_symbols.len());
    eprintln!("bulk bound symbols: {:?}", report.bulk_bound_symbols);
    eprintln!("unresolved: {:?}", report.unresolved_symbols);
    for watch in [
        "_pthread_self",
        "_pthread_getspecific",
        "_pthread_setspecific",
        "_pthread_key_init_np",
        "_dlopen",
        "_write",
        "_malloc",
        "_objc_getProtocol",
        "_objc_allocateClassPair",
        "_dyld_register_func_for_add_image",
        "_dyld_image_count",
    ] {
        let where_ = if report.system_bound_symbols.iter().any(|s| s == watch) {
            "system"
        } else if report.bulk_bound_symbols.iter().any(|s| s == watch) {
            "bulk"
        } else if report.shipped_bound_symbols.iter().any(|s| s == watch) {
            "shipped"
        } else {
            "hle-or-unbound"
        };
        eprintln!("watch {watch}: {where_}");
    }
    eprintln!("initializers: {}/{}", report.initializers_run, report.initializers_found);
    eprintln!("dispatches: {}", report.dispatch_count);
    eprintln!("guest IMP calls: {}", report.guest_imp_calls);
    eprintln!("unknown: {:?}", report.unknown_dispatches);
    eprintln!("traps: {:?}", report.traps);
    eprintln!("fatal: {:?}", report.fatal);
    eprintln!("main_return: {:?}", report.main_return);
    eprintln!("log lines: {:?}", report.log_lines);
    eprintln!("guest open paths: {:?}", report.guest_open_paths);
    let mut census: Vec<&android_bridge::audit::CensusEntry> =
        report.selector_census.iter().collect();
    census.sort_by(|a, b| b.count.cmp(&a.count));
    eprintln!("selector census top-20:");
    for entry in census.iter().take(20) {
        eprintln!(
            "  {} {} {} implemented={}",
            entry.count, entry.class, entry.selector, entry.implemented
        );
    }
    let mut traps: Vec<(&String, &u64)> = report.bulk_trap_hits.iter().map(|(k, v)| (k, v)).collect();
    traps.sort_by(|a, b| b.1.cmp(a.1));
    eprintln!("bulk trap hits top-20:");
    for (name, count) in traps.iter().take(20) {
        eprintln!("  {count} {name}");
    }

    assert!(
        report
            .system_images
            .iter()
            .any(|n| n == "/usr/lib/swift/libswiftCore.dylib"),
        "Swift runtime loaded from the components image"
    );
    assert!(
        report
            .system_images
            .iter()
            .any(|n| n == "/usr/lib/swift/libswiftFoundation.dylib"),
        "guest Foundation loaded from the components image"
    );
    assert!(
        report
            .system_bound_symbols
            .iter()
            .any(|s| s.contains("10Foundation")),
        "fixture binds Foundation symbols into the guest dylib: {:?}",
        report.system_bound_symbols.len()
    );
    assert!(report.fatal.is_none(), "no fatal: {:?}", report.fatal);
    assert!(
        report.unresolved_symbols.is_empty(),
        "every import binds: {:?}",
        report.unresolved_symbols
    );

    #[cfg(target_arch = "aarch64")]
    {
        assert!(report.executed, "guest code executed");
        assert_eq!(report.main_return, Some(0), "fixture main returns 0");
        assert!(
            report
                .log_lines
                .iter()
                .any(|line| line.contains("RESULT 42 2026-12-06 56")),
            "fixture printed its computed result: {:?}",
            report.log_lines
        );
        assert!(
            report.unknown_dispatches.is_empty(),
            "no unknown dispatches: {:?}",
            report.unknown_dispatches
        );
        eprintln!(
            "P2 integration proof: RESULT 42 2026-12-06 56, {} dispatches, {} guest IMP calls",
            report.dispatch_count, report.guest_imp_calls
        );
    }
}
