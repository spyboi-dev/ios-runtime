//! Round 22 proof: Darwin 27 `pipe2`/`dup3` through the
//! guest libSystem C surface.
//!
//! The fixture `tests/fixtures/guest-pipe2-app.ipa` (built
//! by `tools/guest-dylib/build-pipe2-fixture.sh`) is a plain
//! C guest main that drives the wakeup-pair shape iOS 27
//! SDK libraries use at init: `pipe2(fds, O_CLOEXEC|
//! O_NONBLOCK)`, an EAGAIN empty read, a write/read round
//! trip, `dup3` flag validation and replacement, `fcntl`
//! descriptor/status flag round trips, EOF on last-writer
//! close, and EPIPE on last-reader close. It returns 42
//! only when every check holds; a failed check returns
//! 10 + its index.
//!
//! Host asserts cover fixture load and a clean report;
//! execution asserts (main returns 42, no unknown
//! dispatches) run under qemu-aarch64.

use std::path::PathBuf;

fn fixture_path() -> PathBuf {
    std::env::var_os("GUEST_PIPE2_IPA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/guest-pipe2-app.ipa")
        })
}

#[test]
fn pipe2_dup3_guest_surface_round_trip() {
    let ipa = std::fs::read(fixture_path()).expect(
        "guest-pipe2-app.ipa fixture present (run tools/guest-dylib/build-pipe2-fixture.sh)",
    );
    let report = android_bridge::hle_dispatch::launch_real_ipa(&ipa).expect("launch");

    eprintln!("executed: {}", report.executed);
    eprintln!("main_return: {:?}", report.main_return);
    eprintln!("bound symbols: {}", report.bound_symbols);
    eprintln!("bulk-bound: {:?}", report.bulk_bound_symbols);
    eprintln!("bulk trap hits: {:?}", report.bulk_trap_hits);
    eprintln!("unresolved: {:?}", report.unresolved_symbols);
    eprintln!("host dispatches: {:?}", report.host_dispatches);
    eprintln!("unknown dispatches: {:?}", report.unknown_dispatches);
    eprintln!("fatal: {:?}", report.fatal);

    assert!(report.fatal.is_none(), "no fatal error: {:?}", report.fatal);
    for symbol in ["_pipe2", "_dup3", "_fcntl"] {
        assert!(
            !report.unresolved_symbols.iter().any(|s| s == symbol),
            "{symbol} resolves through the libSystem surface: {:?}",
            report.unresolved_symbols
        );
    }

    #[cfg(target_arch = "aarch64")]
    {
        assert!(report.executed, "guest code executed");
        assert_eq!(
            report.main_return,
            Some(42),
            "main returns 42 only when every pipe2/dup3/fcntl check holds"
        );
        assert!(
            report.unknown_dispatches.is_empty(),
            "no unknown dispatches: {:?}",
            report.unknown_dispatches
        );
    }
}
