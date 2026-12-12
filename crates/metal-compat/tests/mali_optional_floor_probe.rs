//! Probe gate for the Mali optional floor
//! (`verify/mali-optional-floor`): a Mali-shaped feature
//! set meets the required floor and renders, missing
//! optional features refuse only pipelines that need them,
//! `nullDescriptor` stays required, the rasterization-order
//! barrier gate skips redundant barriers, and vendor
//! workarounds key on driver id alone. Semantics follow
//! iDroid #163 (GPL-3.0, oracle only;
//! `docs/reference/idroid.md` round 19).

use metal_compat::driver_floor::{
    active_workarounds, decide_driver, evaluate_floor, DriverFeatures, DriverId, DriverIdentity,
    EffectiveDriver, FloorFeature, OptionalFeature, PipelineRequirements, VendorWorkaround,
    OPTIONAL_FEATURES,
};
use metal_compat::render_pass::InPlaceAttachmentReadGate;
use metal_compat::DriverChoice;

/// The Mali-G715 shape: required tier complete, the five
/// optional features absent.
fn mali_features() -> DriverFeatures {
    DriverFeatures {
        robust_image_access2: false,
        shader_clip_distance: false,
        shader_tessellation_and_geometry_point_size: false,
        multi_viewport: false,
        vertex_pipeline_stores_and_atomics: false,
        ..DriverFeatures::full_floor()
    }
}

#[test]
fn mali_device_renders_on_system_driver() {
    let evaluation = evaluate_floor(&mali_features());
    assert!(evaluation.meets_floor());
    assert!(evaluation.missing_required.is_empty());
    assert_eq!(evaluation.missing_optional, OPTIONAL_FEATURES[..5].to_vec());

    // Selection keeps the system driver: no Turnip attempt,
    // no CPU fallback, for a device missing only optional
    // features.
    let decision = decide_driver(None, &evaluation, None);
    assert_eq!(decision.effective, EffectiveDriver::System);
    assert_eq!(decision.persist, Some(DriverChoice::System));
}

#[test]
fn null_descriptor_absence_still_gates_the_device() {
    let features = DriverFeatures {
        null_descriptor: false,
        ..mali_features()
    };
    // Restore the optional tier so nullDescriptor is the
    // only miss: it alone sends the device to CPU fallback.
    let features = DriverFeatures {
        robust_image_access2: true,
        shader_clip_distance: true,
        shader_tessellation_and_geometry_point_size: true,
        multi_viewport: true,
        vertex_pipeline_stores_and_atomics: true,
        ..features
    };
    let evaluation = evaluate_floor(&features);
    assert!(!evaluation.meets_floor());
    assert_eq!(
        evaluation.missing_required,
        vec![FloorFeature::NullDescriptor]
    );
    let decision = decide_driver(None, &evaluation, None);
    assert_eq!(decision.effective, EffectiveDriver::CpuFallback);
}

#[test]
fn pipelines_refuse_per_feature_not_per_device() {
    let mali = mali_features();
    // The pipelines the renderer creates today need none of
    // the optional tier.
    assert!(PipelineRequirements::default().check(&mali).is_ok());

    for feature in OPTIONAL_FEATURES[..5].iter().copied() {
        let mut requirements = PipelineRequirements::default();
        match feature {
            OptionalFeature::RobustImageAccess2 => requirements.robust_image_access2 = true,
            OptionalFeature::ShaderClipDistance => requirements.shader_clip_distance = true,
            OptionalFeature::ShaderTessellationAndGeometryPointSize => {
                requirements.shader_tessellation_and_geometry_point_size = true
            }
            OptionalFeature::MultiViewport => requirements.multi_viewport = true,
            OptionalFeature::VertexPipelineStoresAndAtomics => {
                requirements.vertex_pipeline_stores_and_atomics = true
            }
            OptionalFeature::LogicOp => requirements.logic_op = true,
            OptionalFeature::DualSrcBlend => requirements.dual_src_blend = true,
        }
        let refusal = requirements.check(&mali).unwrap_err();
        assert_eq!(refusal.missing, vec![feature]);
        assert!(refusal.to_string().contains(feature.name()));
        // The same pipeline creates on a fully featured
        // device.
        assert!(requirements.check(&DriverFeatures::full_floor()).is_ok());
    }
}

#[test]
fn spirv_scan_refuses_clip_distance_pipeline_on_mali() {
    // SPIR-V: header, OpCapability Shader (1), OpCapability
    // ClipDistance (3).
    let vert: Vec<u32> = vec![0x0723_0203, 0x0001_0000, 0, 16, 0, (2 << 16) | 17, 1];
    let frag: Vec<u32> = vec![0x0723_0203, 0x0001_0000, 0, 16, 0, (2 << 16) | 17, 3];
    let requirements = PipelineRequirements::from_spirv(&vert, &frag, 1);
    assert!(requirements.shader_clip_distance);
    let refusal = requirements.check(&mali_features()).unwrap_err();
    assert_eq!(refusal.missing, vec![OptionalFeature::ShaderClipDistance]);
}

#[test]
fn barrier_gate_skips_beyond_first_read() {
    let mut gate = InPlaceAttachmentReadGate::new(true);
    gate.begin_pass();
    assert!(gate.should_emit_barrier());
    assert!(!gate.should_emit_barrier());
    gate.interrupt();
    assert!(gate.should_emit_barrier());

    let mut plain = InPlaceAttachmentReadGate::new(false);
    plain.begin_pass();
    assert!(plain.should_emit_barrier());
    assert!(plain.should_emit_barrier());
}

#[test]
fn workaround_scope_is_driver_id_only() {
    let workaround = VendorWorkaround::Adreno840FlexRenderTwoSubpass;
    let qualcomm = DriverIdentity {
        driver_id: DriverId::QUALCOMM_PROPRIETARY,
        driver_name: "anything".to_string(),
    };
    assert!(workaround.applies_to(&qualcomm));
    assert_eq!(active_workarounds(&qualcomm), vec![workaround]);

    // Identical device name under Turnip: no workaround.
    let turnip = DriverIdentity {
        driver_id: DriverId::MESA_TURNIP,
        driver_name: "Adreno 840".to_string(),
    };
    assert!(!workaround.applies_to(&turnip));
    assert!(active_workarounds(&turnip).is_empty());
}
