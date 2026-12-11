//! Dot-dot lookup proof (research round 27, iDroid
//! 64774fb #399): guest path resolution checks the prefix
//! before taking "." or "..", so "/dir/file/.." is
//! ENOTDIR and "/missing/../dir" is ENOENT instead of
//! both collapsing lexically to "/dir", and ".." after a
//! symlink resolves against the target's directory.
//!
//! The fixture `tests/fixtures/guest-dotdot-app.ipa`
//! (built by `tools/guest-dylib/build-guest-dotdot.sh`)
//! runs the table through guest-visible
//! open/stat/lstat/chdir/unlink/readlink calls, printing
//! one "DOTDOT <case> PASS" line per row and returning 42
//! only when every row passes. The probe asserts the
//! return, the printed table, and the sandbox state the
//! guest left behind. Execution asserts run under
//! qemu-aarch64.

use std::path::PathBuf;

fn fixture_path() -> PathBuf {
    std::env::var_os("GUEST_DOTDOT_IPA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/guest-dotdot-app.ipa")
        })
}

fn system_root() -> PathBuf {
    std::env::var_os("GUEST_SYSTEM_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/guest-dylib/guest-system")
        })
}

fn temp_root() -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join(format!("dotdot-probe-{}", std::process::id()))
}

const EXPECTED_ROWS: &[&str] = &[
    "DOTDOT setup-mkdir PASS",
    "DOTDOT setup-files PASS",
    "DOTDOT setup-symlinks PASS",
    "DOTDOT /dir/file/.. -> ENOTDIR PASS",
    "DOTDOT /missing/../dir -> ENOENT PASS",
    "DOTDOT /dir/sub/../file resolves PASS",
    "DOTDOT /link/../file -> /other/file PASS",
    "DOTDOT /rellink/../file -> /other/file PASS",
    "DOTDOT /file/. -> ENOTDIR PASS",
    "DOTDOT /dir/. -> dir PASS",
    "DOTDOT /../file stays in sandbox PASS",
    "DOTDOT /../../other/file stays in sandbox PASS",
    "DOTDOT /file/../other/file -> ENOTDIR PASS",
    "DOTDOT /dir/file/ -> ENOTDIR PASS",
    "DOTDOT stat /file/. -> ENOTDIR PASS",
    "DOTDOT lstat /link is symlink PASS",
    "DOTDOT stat /link is dir PASS",
    "DOTDOT lstat /link/../file is file PASS",
    "DOTDOT stat /dir/sub/../../file is file PASS",
    "DOTDOT readlink /link PASS",
    "DOTDOT chdir /dir/file/.. -> ENOTDIR PASS",
    "DOTDOT chdir /missing/.. -> ENOENT PASS",
    "DOTDOT chdir /dir/. ok PASS",
    "DOTDOT unlink /missing/../x -> ENOENT PASS",
    "DOTDOT unlink /dir/sub/../del ok PASS",
    "DOTDOT stat /dir/del gone PASS",
    "DOTDOT escape symlink clamps PASS",
    "DOTDOT /dir/../../file stays in sandbox PASS",
];

#[test]
fn dotdot_lookup_table() {
    let ipa = std::fs::read(fixture_path()).expect(
        "guest-dotdot-app.ipa fixture present (run tools/guest-dylib/build-guest-dotdot.sh)",
    );
    let root = temp_root();
    let _ = std::fs::remove_dir_all(&root);
    let sandbox = root.join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();
    android_bridge::guest_libsystem::set_sandbox_override(Some(sandbox.clone()));

    let report =
        android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, &system_root())
            .expect("dotdot fixture launch");
    android_bridge::guest_libsystem::set_sandbox_override(None);

    println!("executed: {}", report.executed);
    println!("main_return: {:?}", report.main_return);
    println!("dispatches: {}", report.dispatch_count);
    println!("unknown dispatches: {:?}", report.unknown_dispatches);
    println!("fatal: {:?}", report.fatal);
    for line in &report.log_lines {
        println!("guest: {line}");
    }

    assert!(report.fatal.is_none(), "no fatal error: {:?}", report.fatal);
    assert!(
        report.unresolved_symbols.is_empty(),
        "every import binds: {:?}",
        report.unresolved_symbols
    );

    if !report.executed {
        // Host cannot execute guest code; binding ran.
        return;
    }

    assert_eq!(
        report.main_return,
        Some(42),
        "main returns 42 only when every dot-dot row passes; guest log: {:?}",
        report.log_lines
    );
    assert!(
        report.unknown_dispatches.is_empty(),
        "no unknown dispatches: {:?}",
        report.unknown_dispatches
    );
    for row in EXPECTED_ROWS {
        assert!(
            report.log_lines.iter().any(|line| line == row),
            "probe row present: {row}; guest log: {:?}",
            report.log_lines
        );
        println!("{row}");
    }
    assert!(
        !report.log_lines.iter().any(|line| line.ends_with("FAIL")),
        "no failed rows: {:?}",
        report.log_lines
    );

    // Host-visible sandbox state after the guest run: the
    // symlink-parent resolution read /other/file, and the
    // dot-dot unlink removed /dir/del.
    assert_eq!(
        std::fs::read(sandbox.join("other/file")).unwrap(),
        b"OTHER"
    );
    assert_eq!(std::fs::read(sandbox.join("dir/file")).unwrap(), b"DIRFILE");
    assert!(
        !sandbox.join("dir/del").exists(),
        "unlink through /dir/sub/../del removed the file"
    );
    let _ = std::fs::remove_dir_all(&root);
}
