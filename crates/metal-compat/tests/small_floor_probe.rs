//! Probe gate for the small GPU floor (`verify/small-floor-gpu`,
//! widened by `verify/device-import-gpu`): a Mali-G78-shaped
//! device (no `shaderOutputLayer`, 512 compute workgroup
//! invocations) clears the small tier and GPU-renders
//! non-layered work; any missing floor feature lands on the
//! small tier with per-draw typed refusals (the translation
//! emits none of them today); a workgroup limit under the
//! 64-wide kernel size is below floor; driver selection
//! prefers a full-tier driver over a small-tier one.
//! Semantics follow iDroid 4d6d72d (#346, GPL-3.0, oracle
//! only; `docs/reference/idroid.md` round 26).

use metal_compat::driver_floor::{
    check_draw_requirements, decide_driver, evaluate_floor, DrawRefusal, DrawRequirements,
    DriverChoice, DriverFeatures, EffectiveDriver, FloorTier,
};

/// The Mali-G78 (Pixel 6) shape: every floor feature except
/// layer output, workgroup limit exactly 512.
fn mali_g78_features() -> DriverFeatures {
    DriverFeatures {
        shader_output_layer: false,
        max_compute_workgroup_invocations: 512,
        ..DriverFeatures::full_floor()
    }
}

#[test]
fn mali_g78_shape_clears_small_floor_and_renders() {
    let eval = evaluate_floor(&mali_g78_features());
    assert_eq!(eval.tier, FloorTier::Small);
    assert!(eval.gpu_usable());
    assert!(!eval.meets_floor());
    assert_eq!(eval.missing_names(), "shaderOutputLayer");

    // No Turnip on Mali: the small-tier system driver is
    // selected and persisted instead of falling back to CPU.
    let decision = decide_driver(None, &eval, None);
    assert_eq!(decision.effective, EffectiveDriver::System);
    assert_eq!(decision.tier, FloorTier::Small);
    assert_eq!(decision.persist, Some(DriverChoice::System));

    // Non-layered draws proceed on the GPU.
    assert_eq!(
        check_draw_requirements(&eval, DrawRequirements::NON_LAYERED),
        Ok(())
    );
}

#[test]
fn layered_draws_refused_typed_under_small_floor() {
    let eval = evaluate_floor(&mali_g78_features());
    for requirements in [
        DrawRequirements {
            shader_output_layer: true,
            ..DrawRequirements::BASE
        },
        DrawRequirements {
            layered_framebuffer: true,
            ..DrawRequirements::BASE
        },
        DrawRequirements {
            shader_output_layer: true,
            layered_framebuffer: true,
            ..DrawRequirements::BASE
        },
    ] {
        let refusal = check_draw_requirements(&eval, requirements)
            .expect_err("layered draw under small floor must refuse");
        assert!(matches!(
            refusal,
            DrawRefusal::LayeredRendering {
                tier: FloorTier::Small,
                ..
            }
        ));
        let text = refusal.to_string();
        assert!(text.contains("shaderOutputLayer"), "{text}");
        assert!(text.contains("small"), "{text}");
    }
}

#[test]
fn core_misses_stay_below_floor_output_misses_render_small() {
    // Missing shaderInt64: core floor missed, CPU renders.
    let no_int64 = DriverFeatures {
        shader_int64: false,
        max_compute_workgroup_invocations: 512,
        ..DriverFeatures::full_floor()
    };
    let eval = evaluate_floor(&no_int64);
    assert_eq!(eval.tier, FloorTier::BelowFloor);
    assert!(!eval.gpu_usable());
    assert_eq!(eval.missing_names(), "shaderInt64");
    let decision = decide_driver(None, &eval, None);
    assert_eq!(decision.effective, EffectiveDriver::CpuFallback);
    // The refusal stays typed if a draw reaches the gate.
    let refusal = check_draw_requirements(
        &eval,
        DrawRequirements {
            shader_int64: true,
            ..DrawRequirements::BASE
        },
    )
    .expect_err("int64 draw without shaderInt64 must refuse");
    assert!(matches!(
        refusal,
        DrawRefusal::MissingFeature {
            feature: metal_compat::driver_floor::FloorFeature::ShaderInt64,
            ..
        }
    ));
    assert!(refusal.to_string().contains("shaderInt64"));

    // Missing largePoints: also core, also below floor.
    let no_points = DriverFeatures {
        large_points: false,
        max_compute_workgroup_invocations: 512,
        ..DriverFeatures::full_floor()
    };
    assert_eq!(evaluate_floor(&no_points).tier, FloorTier::BelowFloor);

    // Missing only the outputs (Adreno 618 shape): small
    // tier, GPU renders, output draws refuse typed.
    let outputs_missing = DriverFeatures {
        shader_output_layer: false,
        shader_output_viewport_index: false,
        max_compute_workgroup_invocations: 256,
        ..DriverFeatures::full_floor()
    };
    let eval = evaluate_floor(&outputs_missing);
    assert_eq!(eval.tier, FloorTier::Small);
    assert!(eval.gpu_usable());
    assert_eq!(
        check_draw_requirements(&eval, DrawRequirements::BASE),
        Ok(())
    );
    assert!(matches!(
        check_draw_requirements(
            &eval,
            DrawRequirements {
                shader_output_viewport_index: true,
                ..DrawRequirements::BASE
            }
        ),
        Err(DrawRefusal::MissingFeature { .. })
    ));
}

#[test]
fn workgroup_under_kernel_size_stays_below_floor() {
    // 32 invocations: under the 64-wide kernel workgroup,
    // so compute cannot run and the GPU stays off.
    let short = DriverFeatures {
        max_compute_workgroup_invocations: 32,
        ..mali_g78_features()
    };
    let eval = evaluate_floor(&short);
    assert_eq!(eval.tier, FloorTier::BelowFloor);
    assert_eq!(eval.workgroup_shortfall(), Some((32, 64)));
    assert!(eval
        .missing_names()
        .contains("maxComputeWorkGroupInvocations<64"));
    let decision = decide_driver(None, &eval, None);
    assert_eq!(decision.effective, EffectiveDriver::CpuFallback);
    assert_eq!(decision.tier, FloorTier::BelowFloor);
    assert_eq!(decision.persist, None);

    // A dispatch wider than the driver allows refuses
    // typed even on the full tier.
    let full = evaluate_floor(&DriverFeatures::full_floor());
    let refusal = check_draw_requirements(
        &full,
        DrawRequirements {
            workgroup_invocations: 1024,
            ..DrawRequirements::BASE
        },
    )
    .expect_err("oversized dispatch must refuse");
    assert!(matches!(
        refusal,
        DrawRefusal::WorkgroupTooSmall {
            have: 512,
            need: 1024
        }
    ));
}

#[test]
fn full_device_clears_full_floor_and_layered_draws() {
    let eval = evaluate_floor(&DriverFeatures::full_floor());
    assert_eq!(eval.tier, FloorTier::Full);
    assert!(eval.meets_floor());
    assert_eq!(eval.missing_names(), "");
    assert_eq!(
        check_draw_requirements(
            &eval,
            DrawRequirements {
                shader_output_layer: true,
                layered_framebuffer: true,
                shader_output_viewport_index: true,
                shader_int64: true,
                large_points: true,
                workgroup_invocations: 64,
            }
        ),
        Ok(())
    );
}

#[test]
fn full_tier_driver_outranks_small_tier_in_selection() {
    let small = evaluate_floor(&mali_g78_features());
    let full = evaluate_floor(&DriverFeatures::full_floor());

    // Small system, full Turnip: the full tier wins even
    // though the system driver is attempted first.
    let decision = decide_driver(None, &small, Some(&full));
    assert_eq!(decision.effective, EffectiveDriver::Turnip);
    assert_eq!(decision.tier, FloorTier::Full);
    assert_eq!(decision.persist, Some(DriverChoice::Turnip));

    // Full system, small Turnip: system wins.
    let decision = decide_driver(None, &full, Some(&small));
    assert_eq!(decision.effective, EffectiveDriver::System);
    assert_eq!(decision.tier, FloorTier::Full);

    // Both small: attempt order decides (persisted first).
    let decision = decide_driver(Some(DriverChoice::Turnip), &small, Some(&small));
    assert_eq!(decision.effective, EffectiveDriver::Turnip);
    assert_eq!(decision.tier, FloorTier::Small);
    assert_eq!(decision.persist, Some(DriverChoice::Turnip));
}
