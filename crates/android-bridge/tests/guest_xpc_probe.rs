//! Multi-process XPC proof: a second guest process runs
//! the Calc service; the app fixture round-trips calls
//! through NSXPCConnection's proxy over a Mach-shaped
//! channel.
//!
//! Fixtures (tools/guest-dylib/build-guest-xpc.sh):
//! `tests/fixtures/guest-xpc-app.ipa` and
//! `tests/fixtures/guest-xpc-service.ipa`, both linking
//! GuestFoundation from the guest system image.
//!
//! The helper process is this test binary re-exec'd in
//! helper mode (`IOS_RUNTIME_XPC_HELPER`); the test entry
//! checks for helper mode before running assertions.

use std::path::PathBuf;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

fn system_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/guest-dylib/guest-system")
}

#[test]
fn guest_xpc_round_trip() {
    // Helper mode: run the service and exit.
    if android_bridge::guest_xpc::run_helper_if_requested() {
        return;
    }

    let app_ipa = std::fs::read(fixture("guest-xpc-app.ipa"))
        .expect("guest-xpc-app.ipa fixture present (run tools/guest-dylib/build-guest-xpc.sh)");
    let service_ipa = fixture("guest-xpc-service.ipa");
    assert!(
        service_ipa.exists(),
        "guest-xpc-service.ipa fixture present"
    );

    android_bridge::guest_xpc::register_xpc_service(
        "com.example.calc",
        service_ipa,
        Some(system_root()),
    );
    // The helper re-exec runs this same test in helper mode.
    std::env::set_var(
        "IOS_RUNTIME_XPC_HELPER_ARGS",
        "--exact guest_xpc_round_trip --nocapture",
    );

    let root = system_root();
    let report = android_bridge::hle_dispatch::launch_real_ipa_with_system(&app_ipa, &root)
        .expect("app launch");

    println!(
        "xpc app: main_return {:?} dispatches {} unknown {} guest_imp {}",
        report.main_return,
        report.dispatch_count,
        report.unknown_dispatches.len(),
        report.guest_imp_dispatches.len()
    );
    println!("unknown: {:?}", report.unknown_dispatches);

    let (median_us, p95_us) = android_bridge::guest_xpc::latency_median_p95_us();
    let samples = android_bridge::guest_xpc::latency_samples_us().len();
    let spawn_ms = android_bridge::guest_xpc::spawn_ready_ms().unwrap_or(0);
    println!(
        "xpc latency: samples {samples} median {median_us}us p95 {p95_us}us spawn_ready {spawn_ms}ms"
    );

    if cfg!(target_arch = "aarch64") {
        assert_eq!(
            report.main_return,
            Some(42),
            "app checks: prewarm, add, 50-call loop, greeting, reply block, distinct service pid"
        );
        assert!(
            report.unknown_dispatches.is_empty(),
            "unknown dispatches: {:?}",
            report.unknown_dispatches
        );
        assert!(samples >= 50, "latency samples recorded: {samples}");
        assert!(median_us > 0, "round-trip latency measured");
        assert!(spawn_ms > 0, "helper spawn-to-ready measured");
    }
}
