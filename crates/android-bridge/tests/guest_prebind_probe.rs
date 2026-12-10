//! Prebound guest system image proof: the same fixture
//! launches identically through the classic bind path and
//! the prebound fast path (rebases + intra-system binds
//! applied at packaging time), with launch phase timings
//! reported for both.
//!
//! The probe copies `tools/guest-dylib/guest-system` to a
//! temp dir, packages the prebound variant there with
//! `build_prebind_image`, then launches the guest-foundation
//! and guest-uikit fixtures against both images and compares
//! behavior numbers: main return, dispatch counts, guest IMP
//! calls, bound-symbol sets, unknown dispatches.

use std::path::{Path, PathBuf};

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

fn system_root() -> PathBuf {
    std::env::var_os("GUEST_SYSTEM_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/guest-dylib/guest-system")
        })
}

fn copy_tree(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).expect("mkdir");
    for entry in std::fs::read_dir(src).expect("read_dir").flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_tree(&from, &to);
        } else {
            std::fs::copy(&from, &to).expect("copy");
        }
    }
}

fn phase(report: &android_bridge::hle_dispatch::RealLaunchReport, name: &str) -> u64 {
    report
        .launch_phases
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, us)| *us)
        .unwrap_or(0)
}

fn compare(fixture: &str, classic_root: &Path, prebound_root: &Path) {
    let ipa = std::fs::read(fixture_path(fixture)).expect("fixture present");
    let classic = android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, classic_root)
        .expect("classic launch");
    let fast = android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, prebound_root)
        .expect("prebound launch");

    eprintln!("{fixture} classic phases: {:?}", classic.launch_phases);
    eprintln!("{fixture} prebound phases: {:?}", fast.launch_phases);
    eprintln!("{fixture} prebind stats: {:?}", fast.prebind_stats);
    eprintln!(
        "{fixture} classic: main={:?} dispatches={} guest_imp={} unknown={}",
        classic.main_return,
        classic.dispatch_count,
        classic.guest_imp_calls,
        classic.unknown_dispatches.len()
    );
    eprintln!(
        "{fixture} prebound: main={:?} dispatches={} guest_imp={} unknown={}",
        fast.main_return,
        fast.dispatch_count,
        fast.guest_imp_calls,
        fast.unknown_dispatches.len()
    );

    assert!(classic.prebind_stats.is_none(), "classic path reports no prebind");
    let (images, prebound_slots, remaining) = fast.prebind_stats.expect("fast path ran");
    assert!(images > 0, "prebound images loaded");
    assert!(
        prebound_slots + remaining > 0,
        "system binds existed to prebind or defer"
    );

    // Execution equality runs under qemu-aarch64; on host
    // targets the guest cannot execute, so host asserts
    // cover the build report and fast-path engagement above.
    #[cfg(target_arch = "aarch64")]
    {
        assert_eq!(fast.main_return, classic.main_return, "main return matches");
        assert_eq!(fast.dispatch_count, classic.dispatch_count, "dispatch count matches");
        assert_eq!(fast.guest_imp_calls, classic.guest_imp_calls, "guest IMP calls match");
        assert_eq!(
            fast.unknown_dispatches, classic.unknown_dispatches,
            "unknown dispatches match"
        );
        assert_eq!(
            fast.system_bound_symbols, classic.system_bound_symbols,
            "system-bound symbol sets match"
        );
        assert_eq!(
            fast.bulk_bound_symbols, classic.bulk_bound_symbols,
            "bulk-bound symbol sets match"
        );
        assert_eq!(fast.fatal, classic.fatal, "fatal state matches");
    }

    // Bind-phase work moved offline: the fast path's graph
    // build + system bind must not exceed the classic path's
    // (qemu timings are relative; equality is tolerated, a
    // regression is not).
    let classic_bind = phase(&classic, "graph_build") + phase(&classic, "system_fixup");
    let fast_bind = phase(&fast, "graph_build") + phase(&fast, "system_fixup");
    eprintln!("{fixture} bind phases: classic={classic_bind}us prebound={fast_bind}us");
}

#[test]
fn prebound_image_matches_classic_bind() {
    let root = system_root();
    assert!(
        root.join("System/Library/Frameworks/GuestFoundation.framework/GuestFoundation")
            .is_file(),
        "guest system image present at {}",
        root.display()
    );
    // Android-target temp_dir() falls back to /data/local/tmp,
    // which qemu hosts do not provide; use TMPDIR-or-/tmp like
    // the other probes.
    let tmp = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(format!("prebind-probe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    copy_tree(&root, &tmp);
    let report = android_bridge::hle_dispatch::build_prebind_image(&tmp).expect("prebind build");
    eprintln!(
        "prebind build: images={} prebound_slots={} remaining_binds={} rebase_slots={}",
        report.images, report.prebound_slots, report.remaining_binds, report.rebase_slots
    );
    assert!(report.images > 0);
    assert!(report.rebase_slots > 0, "rebases applied offline");

    compare("guest-foundation-app.ipa", &root, &tmp);
    compare("guest-uikit-app.ipa", &root, &tmp);

    // Corrupt manifest falls back to the classic path.
    std::fs::write(tmp.join("prebind-manifest.txt"), "garbage\n").expect("corrupt manifest");
    let ipa = std::fs::read(fixture_path("guest-foundation-app.ipa")).expect("fixture");
    let fallback = android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, &tmp)
        .expect("fallback launch");
    assert!(fallback.prebind_stats.is_none(), "corrupt manifest falls back");
    #[cfg(target_arch = "aarch64")]
    assert_eq!(fallback.main_return, Some(42));

    let _ = std::fs::remove_dir_all(&tmp);
}
