//! Probe gate for the Vulkan driver floor gate and Turnip
//! fallback selection (`verify/turnip-fallback`): a
//! below-floor capability set yields the Turnip-fallback
//! verdict, an above-floor set yields the system driver,
//! missing calibrated timestamps degrade to untimed instead
//! of failing, and the persisted selection record
//! round-trips so the working driver is tried first.
//! Semantics follow iDroid PR #125 (GPL-3.0, oracle only;
//! `docs/reference/idroid.md` round 7).

use metal_compat::driver_floor::{
    attempt_order, decide_driver, evaluate_floor, read_driver_selection, resolve_tu_debug,
    resolve_turnip_loader, timing_mode, write_driver_selection, DriverChoice, DriverFeatures,
    EffectiveDriver, TimingMode, TURNIP_SHIM_FILE_NAME,
};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn fresh_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("turnip-probe-{}-{tag}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// The Adreno 740 vendor-driver shape from PR #125: no
/// shaderInt64, no point size, no layer/viewport outputs.
fn adreno740_vendor_features() -> DriverFeatures {
    DriverFeatures {
        shader_int64: false,
        shader_output_layer: false,
        shader_output_viewport_index: false,
        large_points: false,
        // Adreno 740 clears the workgroup minimum; its floor
        // misses are the four features above.
        max_compute_workgroup_invocations: 1024,
        calibrated_timestamps: true,
        ..DriverFeatures::default()
    }
}

/// Turnip on the same hardware: floor cleared, calibrated
/// timestamps absent (KGSL ioctl missing on the vendor
/// kernel), so command buffers run untimed.
fn turnip_features() -> DriverFeatures {
    DriverFeatures::full_floor()
}

#[test]
fn below_floor_system_driver_falls_back_to_turnip() {
    let system = evaluate_floor(&adreno740_vendor_features());
    assert!(!system.meets_floor());
    assert_eq!(
        system.missing_names(),
        "shaderInt64,shaderOutputLayer,shaderOutputViewportIndex,largePoints,nullDescriptor"
    );

    let turnip = evaluate_floor(&turnip_features());
    assert!(turnip.meets_floor());

    // First boot, no record: system is attempted first,
    // refused by the floor, Turnip wins and is persisted.
    let decision = decide_driver(None, &system, Some(&turnip));
    assert_eq!(decision.effective, EffectiveDriver::Turnip);
    assert_eq!(decision.persist, Some(DriverChoice::Turnip));

    // Without packaged Turnip binaries the same device
    // renders on the CPU, and nothing is persisted: a
    // failing driver never becomes the recorded choice.
    let unpackaged = decide_driver(None, &system, None);
    assert_eq!(unpackaged.effective, EffectiveDriver::CpuFallback);
    assert_eq!(unpackaged.persist, None);

    // A Turnip build that also misses the floor does not
    // rescue the device.
    let weak_turnip = evaluate_floor(&DriverFeatures {
        shader_int64: false,
        ..turnip_features()
    });
    let still_cpu = decide_driver(None, &system, Some(&weak_turnip));
    assert_eq!(still_cpu.effective, EffectiveDriver::CpuFallback);
    assert_eq!(still_cpu.persist, None);
}

#[test]
fn above_floor_system_driver_stays_system() {
    let system = evaluate_floor(&DriverFeatures {
        calibrated_timestamps: true,
        ..DriverFeatures::full_floor()
    });
    assert!(system.meets_floor());
    assert!(system.missing_required.is_empty());

    // Above-floor device: system wins whether or not Turnip
    // is packaged, and the record holds the system driver.
    for turnip in [None, Some(evaluate_floor(&turnip_features()))] {
        let decision = decide_driver(None, &system, turnip.as_ref());
        assert_eq!(decision.effective, EffectiveDriver::System);
        assert_eq!(decision.persist, Some(DriverChoice::System));
    }
}

#[test]
fn missing_calibrated_timestamps_degrade_to_untimed() {
    let untimed_features = DriverFeatures::full_floor();
    assert!(!untimed_features.calibrated_timestamps);

    // The floor ignores calibrated timestamps entirely.
    assert!(evaluate_floor(&untimed_features).meets_floor());
    assert_eq!(timing_mode(&untimed_features), TimingMode::Untimed);

    // Selection proceeds exactly as with calibration: the
    // driver renders, untimed, instead of failing.
    let decision = decide_driver(None, &evaluate_floor(&untimed_features), None);
    assert_eq!(decision.effective, EffectiveDriver::System);
    assert_eq!(decision.persist, Some(DriverChoice::System));

    let calibrated_features = DriverFeatures {
        calibrated_timestamps: true,
        ..untimed_features
    };
    assert_eq!(timing_mode(&calibrated_features), TimingMode::Calibrated);
    assert!(evaluate_floor(&calibrated_features).meets_floor());
}

#[test]
fn selection_record_round_trips_and_is_tried_first() {
    let dir = fresh_dir("record");
    let path = dir.join("gpu-driver");

    // No record: system first.
    assert_eq!(read_driver_selection(&path), None);
    assert_eq!(
        attempt_order(read_driver_selection(&path)),
        [DriverChoice::System, DriverChoice::Turnip]
    );

    // A passing Turnip attempt persists; the next boot
    // reads it back and tries Turnip first.
    write_driver_selection(&path, DriverChoice::Turnip).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "driver=turnip\n");
    let persisted = read_driver_selection(&path);
    assert_eq!(persisted, Some(DriverChoice::Turnip));
    assert_eq!(
        attempt_order(persisted),
        [DriverChoice::Turnip, DriverChoice::System]
    );

    // With Turnip persisted and both drivers above the
    // floor, the recorded working driver still goes first.
    let passing = evaluate_floor(&turnip_features());
    let decision = decide_driver(persisted, &passing, Some(&passing));
    assert_eq!(decision.effective, EffectiveDriver::Turnip);
    assert_eq!(decision.persist, Some(DriverChoice::Turnip));

    // A later passing system attempt (firmware fixed the
    // vendor driver, Turnip load failed) overwrites the
    // record atomically.
    write_driver_selection(&path, DriverChoice::System).unwrap();
    assert_eq!(read_driver_selection(&path), Some(DriverChoice::System));
    assert_eq!(
        attempt_order(read_driver_selection(&path)),
        [DriverChoice::System, DriverChoice::Turnip]
    );
    let tmp = dir.join("gpu-driver.tmp");
    assert!(!tmp.exists(), "atomic write leaves no temp file");

    // A corrupt record reads as no record, never an error.
    fs::write(&path, "driver=bogus\n").unwrap();
    assert_eq!(read_driver_selection(&path), None);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn turnip_attempt_is_gated_on_packaged_binaries() {
    let dir = fresh_dir("loader");

    // Nothing packaged: no loader resolves, so the Turnip
    // attempt never runs.
    assert_eq!(resolve_turnip_loader(None, Some(dir.clone())), None);
    assert_eq!(resolve_turnip_loader(None, None), None);

    // The packaging step drops the shim into the native
    // library directory; resolution finds it there.
    let shim = dir.join(TURNIP_SHIM_FILE_NAME);
    fs::write(&shim, b"shim").unwrap();
    assert_eq!(
        resolve_turnip_loader(None, Some(dir.clone())),
        Some(shim.clone())
    );

    // An explicit loader path wins over the directory, and
    // a stale explicit path falls through to the directory.
    let explicit = dir.join("custom-loader.so");
    fs::write(&explicit, b"loader").unwrap();
    assert_eq!(
        resolve_turnip_loader(Some(explicit.clone()), Some(dir.clone())),
        Some(explicit)
    );
    assert_eq!(
        resolve_turnip_loader(Some(dir.join("gone.so")), Some(dir.clone())),
        Some(shim)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn tu_debug_defaults_to_noubwc() {
    // Mesa's UBWC default corrupts cross-driver reads when
    // the firmware hint differs; noubwc is the safe default
    // on every device.
    assert_eq!(resolve_tu_debug(None), "noubwc");
    assert_eq!(resolve_tu_debug(Some("")), "noubwc");
    // A device with known firmware opts back in explicitly.
    assert_eq!(resolve_tu_debug(Some("ubwc")), "ubwc");
}
