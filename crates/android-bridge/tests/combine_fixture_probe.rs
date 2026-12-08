//! Guest Combine proof: the Combine fixture app runs end
//! to end through the real loader against the merged guest
//! system image (guest Combine from OpenCombine + P2
//! Swift/Foundation components + P3 survey stubs) and
//! prints the operator/subject sequence it computed.
//!
//! Inputs match `swift_fixture_probe`: the guest-components
//! CI artifact unpacked at `~/workspace/guest-components-image/`
//! (or `GUEST_COMPONENTS_DIR`) and the P3 stub image
//! (`GUEST_IMAGE_DIR`). Without either input the probe
//! skips. The merge links the components image first so
//! the real guest Combine wins over the P3 Combine stub
//! on the shared framework path.
//!
//! Host asserts cover discovery and binding; execution
//! asserts run under qemu-aarch64.

use std::path::{Path, PathBuf};

const EXPECTED: &str =
    "COMBINE squares=4,9 current=10,20 just=5 fail=1 empty=1 compact=1,3 count=7 will=3";


fn fixture_path() -> PathBuf {
    std::env::var_os("COMBINE_FIXTURE_IPA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/CombineFixture.ipa")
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
    if std::env::var_os("COMBINE_FIXTURE_FULL_IMAGE").is_some() {
        link_tree(stubs, into);
        return;
    }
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

fn merged_root() -> Option<PathBuf> {
    let components = components_dir();
    let stubs = stub_image_dir();
    if !components
        .join("System/Library/Frameworks/Combine.framework/Combine")
        .is_file()
        || !stubs.join("usr/lib/libSystem.B.dylib").is_file()
    {
        eprintln!(
            "guest Combine or stub image missing ({} / {}); probe skipped",
            components.display(),
            stubs.display()
        );
        return None;
    }
    let root = std::env::temp_dir().join(format!("combine-guest-image-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).ok()?;
    // Components first: the real guest Combine (and SwiftUI)
    // win over the P3 survey stubs on shared paths.
    link_tree(&components, &root);
    link_stub_tree(&stubs, &root);
    Some(root)
}

#[test]
fn combine_fixture_runs_on_guest_combine() {
    let Some(root) = merged_root() else {
        return;
    };
    let ipa = std::fs::read(fixture_path()).expect("CombineFixture.ipa fixture present");
    let report = android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, &root)
        .expect("combine fixture launch");

    eprintln!("system images: {} loaded", report.system_images.len());
    eprintln!("system skipped (wrong arch): {:?}", report.system_skipped_images);
    for name in &report.system_images {
        if name.contains("Combine") || name.contains("swift") {
            eprintln!("  image {name}");
        }
    }
    eprintln!("system bound symbols: {}", report.system_bound_symbols.len());
    eprintln!("bulk bound symbols: {:?}", report.bulk_bound_symbols);
    eprintln!("unresolved: {:?}", report.unresolved_symbols);
    eprintln!("initializers: {}/{}", report.initializers_run, report.initializers_found);
    eprintln!("dispatches: {}", report.dispatch_count);
    eprintln!("guest IMP calls: {}", report.guest_imp_calls);
    eprintln!("unknown: {:?}", report.unknown_dispatches);
    eprintln!("traps: {:?}", report.traps);
    eprintln!("fatal: {:?}", report.fatal);
    eprintln!("main_return: {:?}", report.main_return);
    eprintln!("log lines: {:?}", report.log_lines);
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
            .any(|n| n == "/System/Library/Frameworks/Combine.framework/Combine"),
        "guest Combine loaded from the components image"
    );
    assert!(
        report
            .system_bound_symbols
            .iter()
            .any(|s| s.contains("7Combine")),
        "fixture binds Combine symbols into the guest dylib: {} bound",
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
            report.log_lines.iter().any(|line| line.contains(EXPECTED)),
            "fixture printed its computed sequence: {:?}",
            report.log_lines
        );
        assert!(
            report.unknown_dispatches.is_empty(),
            "no unknown dispatches: {:?}",
            report.unknown_dispatches
        );
        eprintln!(
            "guest Combine proof: {EXPECTED}, {} dispatches, {} guest IMP calls",
            report.dispatch_count, report.guest_imp_calls
        );
    }
}
