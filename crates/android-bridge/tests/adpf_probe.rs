//! ADPF hint probe (host-side): absent API falls back
//! clean, target math, perf-mask intersect, and the
//! shader-compile exclusion. Runs in the host-tests job;
//! on x86_64 Linux there is no libandroid.so, which is
//! exactly the absent-API path Android < 13 takes.

use android_bridge::adpf::{
    api_available, intersect_perf, perf_mask_from_max_freqs, placement_plan, report_present_work,
    target_ns_for_period, target_ns_for_rate, HintSession, Placement, ThreadRole,
};

#[test]
fn adpf_probe() {
    // Target math: requested rate, 120 Hz default.
    assert_eq!(target_ns_for_rate(120), 8_333_333);
    assert_eq!(target_ns_for_rate(60), 16_666_667);
    assert_eq!(target_ns_for_rate(0), 8_333_333);
    assert_eq!(target_ns_for_period(0), 8_333_333);
    assert_eq!(target_ns_for_period(16_666_667), 16_666_667);

    // Perf mask + inherited intersect (never widened).
    let freqs = [1800, 1800, 1800, 1800, 3200, 3200, 3200, 3200];
    let perf = perf_mask_from_max_freqs(&freqs);
    assert_eq!(perf, 0b1111_0000);
    assert_eq!(intersect_perf(0xff, perf), Some(0xf0));
    assert_eq!(intersect_perf(0x0f, perf), None);

    // Placement: frame threads pin at nice -8,
    // shader-compile workers excluded.
    assert_eq!(
        placement_plan(ThreadRole::DisplayLink, 0xff, perf),
        Some(Placement {
            mask: 0xf0,
            nice: -8
        })
    );
    assert_eq!(placement_plan(ThreadRole::ShaderCompile, 0xff, perf), None);
    assert!(HintSession::create(ThreadRole::ShaderCompile, &[1], 8_333_333).is_none());

    // Absent API: clean fallback, reporting is a no-op.
    #[cfg(not(target_os = "android"))]
    {
        assert!(!api_available());
        assert!(HintSession::create(ThreadRole::DisplayLink, &[1], 8_333_333).is_none());
        report_present_work(5_000_000, 8_333_333);
        report_present_work(25_000_000, 16_666_667);
    }

    println!(
        "ADPF api_available={} target_120hz_ns={} target_60hz_ns={} \
         target_default_ns={} perf_mask={:#x} intersect_ff={:?} \
         intersect_0f={:?} display_placement={:?} compile_placement={:?}",
        api_available(),
        target_ns_for_rate(120),
        target_ns_for_rate(60),
        target_ns_for_rate(0),
        perf,
        intersect_perf(0xff, perf),
        intersect_perf(0x0f, perf),
        placement_plan(ThreadRole::DisplayLink, 0xff, perf),
        placement_plan(ThreadRole::ShaderCompile, 0xff, perf),
    );
}
