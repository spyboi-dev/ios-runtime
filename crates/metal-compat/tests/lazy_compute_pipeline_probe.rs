//! Probe gate for lazy compute pipelines
//! (`verify/lazy-compute-pipeline`): creating compute
//! pipeline states compiles nothing, the first dispatch
//! compiles once and caches per state + function-constant
//! set, repeat dispatches compile zero, a different constant
//! set compiles separately, and an invalid kernel errors
//! typed at dispatch instead of at creation. Semantics
//! follow iDroid's defer-compute-pipeline-to-first-dispatch
//! (GPL-3.0, oracle only; `docs/reference/idroid.md` round
//! 44). The Vulkan bundle reuse half is probed in
//! `vulkan::tests` where lavapipe exists.

use metal_compat::compute::ComputeError;
use metal_compat::msl::MslKernel;
use metal_compat::{FunctionConstantValues, MTLComputePipelineState};
use std::sync::Arc;

const ADD_KERNEL: &str = r#"
    kernel void add_arrays(device const float *a [[buffer(0)]], device const float *b [[buffer(1)]], device float *out [[buffer(2)]], uint gid [[thread_position_in_grid]]) {
        out[gid] = a[gid] + b[gid];
    }
"#;

const SCALE_KERNEL: &str = r#"
    kernel void scale(device const float *a [[buffer(0)]], device float *out [[buffer(1)]], uint gid [[thread_position_in_grid]]) {
        out[gid] = a[gid] * kScale;
    }
"#;

#[test]
fn creating_states_compiles_nothing_first_dispatch_compiles_once() {
    let kernel = MslKernel::parse(ADD_KERNEL).unwrap();
    // Guests eagerly create states they never dispatch:
    // creation of N states pays zero compiles.
    let states: Vec<MTLComputePipelineState> = (0..64)
        .map(|i| MTLComputePipelineState::new(i, "add", &kernel).unwrap())
        .collect();
    for state in &states {
        assert_eq!(state.compile_count(), 0);
        assert!(!state.is_compiled());
        assert!(state.compiled_spirv().is_none());
    }

    // First dispatch compiles exactly once.
    let state = &states[0];
    let module = state.prepare_dispatch().unwrap();
    assert!(!module.is_empty());
    assert_eq!(state.compile_count(), 1);
    assert!(state.is_compiled());

    // Repeat dispatches reuse the cached module: zero new
    // compiles, same allocation.
    for _ in 0..8 {
        let again = state.prepare_dispatch().unwrap();
        assert!(Arc::ptr_eq(&module, &again));
    }
    assert_eq!(state.compile_count(), 1);

    // A clone shares the state's cache, not a fresh one.
    let clone = state.clone();
    let via_clone = clone.prepare_dispatch().unwrap();
    assert!(Arc::ptr_eq(&module, &via_clone));
    assert_eq!(clone.compile_count(), 1);

    // Sibling states were never dispatched and never paid.
    for sibling in &states[1..] {
        assert_eq!(sibling.compile_count(), 0);
    }
}

#[test]
fn different_function_constant_set_compiles_separately() {
    let kernel = MslKernel::parse(SCALE_KERNEL).unwrap();
    let mut two = FunctionConstantValues::new();
    two.set_float("kScale", 0, 2.0);
    let (state, pairs) =
        MTLComputePipelineState::with_function_constants(1, "scale", &kernel, &two).unwrap();
    assert_eq!(pairs, vec![(0, 2.0)]);
    assert_eq!(state.compile_count(), 0, "creation compiles nothing");

    let module_two = state.prepare_dispatch().unwrap();
    assert_eq!(state.compile_count(), 1);
    // Same set again: cached.
    assert!(Arc::ptr_eq(&module_two, &state.prepare_dispatch().unwrap()));
    assert_eq!(state.compile_count(), 1);

    // A different constant set on the same state compiles
    // separately and caches under its own key.
    let mut three = FunctionConstantValues::new();
    three.set_float("kScale", 0, 3.0);
    let module_three = state.prepare_dispatch_with_constants(&three).unwrap();
    assert_eq!(state.compile_count(), 2);
    assert!(!Arc::ptr_eq(&module_two, &module_three));
    assert!(Arc::ptr_eq(
        &module_three,
        &state.prepare_dispatch_with_constants(&three).unwrap()
    ));
    assert_eq!(state.compile_count(), 2);

    // The state's own set still hits its original entry.
    assert!(Arc::ptr_eq(&module_two, &state.prepare_dispatch().unwrap()));
    assert_eq!(state.compile_count(), 2);
}

#[test]
fn invalid_kernel_errors_typed_at_dispatch_not_creation() {
    // kScale has no function constant: creation used to fail
    // eagerly on this kernel. Now creation succeeds (the
    // guest may never dispatch it) and the typed error
    // surfaces at first dispatch.
    let kernel = MslKernel::parse(SCALE_KERNEL).unwrap();
    let state = MTLComputePipelineState::new(7, "scale", &kernel)
        .expect("creation defers the compile error");
    assert_eq!(state.compile_count(), 0);

    let err = state
        .prepare_dispatch()
        .expect_err("invalid kernel must error at dispatch");
    assert!(
        matches!(err, ComputeError::Spirv(_)),
        "typed compile error at dispatch, got {err:?}"
    );
    assert!(!state.is_compiled(), "failure is not cached as success");

    // A later dispatch reports the same typed error instead
    // of silently succeeding.
    let err = state
        .prepare_dispatch()
        .expect_err("repeat dispatch still errors");
    assert!(matches!(err, ComputeError::Spirv(_)));
    assert!(!state.is_compiled());
}
