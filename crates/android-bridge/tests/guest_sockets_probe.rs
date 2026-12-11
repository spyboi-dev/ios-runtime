//! Network-egress proof: a guest app doing real BSD socket
//! work end to end — TCP loopback echo with a loopback-only
//! listener, kqueue multi-knote readiness, poll, nonblocking
//! connect settling through SO_ERROR, UDP echo, the IPv4
//! UDP :443 ENETUNREACH QUIC-fallback rule, socketpair,
//! getaddrinfo through the host resolver, and
//! SCNetworkReachability on the single path.
//!
//! Fixture: tests/fixtures/guest-sockets-app.ipa (built by
//! tools/guest-dylib/build-sockets-fixture.sh). The fixture
//! returns 42 only when every check agrees; a failed check
//! returns 10 + its index. Host asserts cover binding;
//! execution asserts run under qemu-aarch64.

use std::path::PathBuf;

fn fixture_path() -> PathBuf {
    std::env::var_os("GUEST_SOCKETS_IPA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/guest-sockets-app.ipa")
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
fn guest_sockets_egress_end_to_end() {
    let ipa = std::fs::read(fixture_path()).expect(
        "guest-sockets-app.ipa fixture present (run tools/guest-dylib/build-sockets-fixture.sh)",
    );
    let root = system_root();
    let session = android_bridge::hle_dispatch::launch_real_ipa_session_with_system(
        &ipa,
        Some(&root),
    )
    .expect("sockets fixture launch");
    let report = session.report();
    eprintln!("bound symbols: {}", report.bound_symbols);
    eprintln!("main_return: {:?}", report.main_return);
    eprintln!("unknown dispatches: {:?}", report.unknown_dispatches);
    for line in &report.log_lines {
        eprintln!("guest: {line}");
    }

    for symbol in [
        "_socket",
        "_connectx",
        "_getaddrinfo",
        "_kevent",
        "_SCNetworkReachabilityGetFlags",
    ] {
        assert!(
            !report
                .bulk_bound_symbols
                .iter()
                .any(|s| s == symbol),
            "{symbol} must bind to the real bridge, not a bulk trap"
        );
    }

    if cfg!(target_arch = "aarch64") {
        assert!(report.executed, "guest code executed under qemu");
        assert_eq!(
            report.main_return,
            Some(42),
            "fixture checks all pass (10+n names the failed check); log: {:?}",
            report.log_lines
        );
        assert!(
            report.unknown_dispatches.is_empty(),
            "no unknown dispatches: {:?}",
            report.unknown_dispatches
        );
        for expected in [
            "SOCKETS tcp-echo ok",
            "SOCKETS kqueue-multi-knote ok",
            "SOCKETS poll ok",
            "SOCKETS nonblock-connect ok",
            "SOCKETS udp-quic-fallback ok",
            "SOCKETS socketpair ok",
            "SOCKETS getaddrinfo ok",
            "SOCKETS reachability ok",
            "SOCKETS eof ok",
            "SOCKETS all ok",
        ] {
            assert!(
                report.log_lines.iter().any(|l| l == expected),
                "missing guest line {expected:?}; log: {:?}",
                report.log_lines
            );
        }
    }
}
