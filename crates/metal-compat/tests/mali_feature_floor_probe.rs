//! Probe gate for the Mali feature floor
//! (`verify/mali-feature-floor`): Mali-G720 and
//! Immortalis-G925 report neither `logicOp` nor
//! `dualSrcBlend`; both are optional floor features, so
//! the device passes the floor and renders instead of
//! falling to the CPU. Copy/NoOp logic operations still
//! translate without `logicOp`, other logic operations
//! and Source1 blend factors refuse per pipeline typed,
//! and both features enable at creation exactly where
//! reported. Semantics follow iDroid 965e64a (#770,
//! GPL-3.0, oracle only; `docs/reference/idroid.md`,
//! round 49).

use metal_compat::driver_floor::{
    blend_factor_needs_dual_src_blend, core_features_to_enable, decide_driver, evaluate_floor,
    ColorLogicOp, DriverChoice, DriverFeatures, EffectiveDriver, FloorTier, OptionalFeature,
    PipelineRequirements,
};

/// The Mali-G720 / Immortalis-G925 shape: every required
/// feature present, `logicOp` and `dualSrcBlend` absent.
fn mali_g720_features() -> DriverFeatures {
    DriverFeatures {
        logic_op: false,
        dual_src_blend: false,
        ..DriverFeatures::full_floor()
    }
}

#[test]
fn mali_g720_passes_floor_and_renders() {
    let evaluation = evaluate_floor(&mali_g720_features());
    assert!(evaluation.meets_floor());
    assert_eq!(evaluation.tier, FloorTier::Full);
    assert!(evaluation.missing_required.is_empty());
    assert_eq!(
        evaluation.missing_optional,
        vec![OptionalFeature::LogicOp, OptionalFeature::DualSrcBlend]
    );
    assert_eq!(evaluation.optional_missing_names(), "logicOp,dualSrcBlend");

    // Selection keeps the system driver: no CPU fallback
    // for a device missing only these two features.
    let decision = decide_driver(None, &evaluation, None);
    assert_eq!(decision.effective, EffectiveDriver::System);
    assert_eq!(decision.persist, Some(DriverChoice::System));
}

#[test]
fn copy_and_noop_translate_without_logic_op() {
    let mali = mali_g720_features();
    for op in [ColorLogicOp::Copy, ColorLogicOp::NoOp] {
        assert!(!op.needs_logic_op_feature(), "{}", op.name());
        let requirements = PipelineRequirements::default().with_logic_op(op);
        assert_eq!(requirements, PipelineRequirements::default());
        assert!(requirements.check(&mali).is_ok(), "{}", op.name());
    }
}

#[test]
fn other_logic_ops_refuse_per_pipeline_typed() {
    let mali = mali_g720_features();
    for value in 0..=15u32 {
        let op = ColorLogicOp::from_vk_value(value).unwrap();
        assert_eq!(op.vk_value(), value);
        let requirements = PipelineRequirements::default().with_logic_op(op);
        if matches!(op, ColorLogicOp::Copy | ColorLogicOp::NoOp) {
            continue;
        }
        let refusal = requirements.check(&mali).unwrap_err();
        assert_eq!(
            refusal.missing,
            vec![OptionalFeature::LogicOp],
            "{}",
            op.name()
        );
        assert_eq!(
            refusal.to_string(),
            "pipeline refused: device lacks optional Vulkan feature(s) logicOp"
        );
        // The same pipeline creates where logicOp is reported.
        assert!(requirements.check(&DriverFeatures::full_floor()).is_ok());
    }
    assert_eq!(ColorLogicOp::from_vk_value(16), None);
}

#[test]
fn source1_blend_factors_refuse_per_pipeline_typed() {
    let mali = mali_g720_features();
    // Guest MTLBlendFactor codes: Source1Color,
    // OneMinusSource1Color, Source1Alpha,
    // OneMinusSource1Alpha.
    for code in [15u32, 16, 17, 18] {
        assert!(blend_factor_needs_dual_src_blend(code));
        let requirements =
            PipelineRequirements::default().with_blend_factor_codes(&[4, code, 1, 5]);
        let refusal = requirements.check(&mali).unwrap_err();
        assert_eq!(refusal.missing, vec![OptionalFeature::DualSrcBlend]);
        assert_eq!(
            refusal.to_string(),
            "pipeline refused: device lacks optional Vulkan feature(s) dualSrcBlend"
        );
        assert!(requirements.check(&DriverFeatures::full_floor()).is_ok());
    }
    // Ordinary factors need nothing.
    for code in [0u32, 1, 2, 4, 5, 10, 14] {
        assert!(!blend_factor_needs_dual_src_blend(code));
    }
    let plain = PipelineRequirements::default().with_blend_factor_codes(&[4, 5, 1, 5]);
    assert!(plain.check(&mali).is_ok());

    // Both needs together name both features, in report
    // order.
    let both = PipelineRequirements::default()
        .with_logic_op(ColorLogicOp::Xor)
        .with_blend_factor_codes(&[15, 0, 1, 0]);
    assert_eq!(
        both.check(&mali).unwrap_err().missing,
        vec![OptionalFeature::LogicOp, OptionalFeature::DualSrcBlend]
    );
}

#[test]
fn features_enable_exactly_where_reported() {
    // Mali-G720 shape: both stay disabled at creation,
    // every other floor feature enables.
    let mali = core_features_to_enable(&mali_g720_features());
    assert!(!mali.logic_op);
    assert!(!mali.dual_src_blend);
    assert!(mali.shader_int64 && mali.large_points && mali.multi_viewport);

    // Fully featured device: both enable.
    let full = core_features_to_enable(&DriverFeatures::full_floor());
    assert!(full.logic_op);
    assert!(full.dual_src_blend);

    // Each enables independently of the other.
    let logic_only = core_features_to_enable(&DriverFeatures {
        dual_src_blend: false,
        ..DriverFeatures::full_floor()
    });
    assert!(logic_only.logic_op && !logic_only.dual_src_blend);
    let dual_only = core_features_to_enable(&DriverFeatures {
        logic_op: false,
        ..DriverFeatures::full_floor()
    });
    assert!(!dual_only.logic_op && dual_only.dual_src_blend);
}
