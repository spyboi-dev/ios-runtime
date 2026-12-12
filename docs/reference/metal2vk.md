# metal2vk (joshuaswarren/metal2vk) — oracle notes

Checked 2026-12-12 at the primary repo: README, docs/coverage.md,
sweep/mlx-batch/metallib-parity/ (R21 audit, commit 1e96b53), host
design notes. MIT. Oracle only: behavior and architecture. No code
copied into this project.

## What it is

Metal compute kernels translated to Vulkan 1.3 SPIR-V without Apple
software: clang parses MSL as C++ for OpenCL against a metal_stdlib
shim, LLVM passes rewrite shapes clspv cannot lower, a patched clspv
emits SPIR-V, spirv-val checks it. Corpus: 610 of 610 sampled kernels
from uzu, TensorFold, and MLX-family engines produce valid SPIR-V;
31 sampled kernels run on an M1 and agree with reference values.

## Route assessment for us

The input route differs: they take MSL source, compute only. We
ingest metallib AIR for render and compute pipelines. The shim and
clspv patches do not transfer. Three mechanisms below do.

## Transferable semantics

### Physical storage buffers for runtime GPU-address tables

- Four kernels (kimi/experts) read a runtime-indexed table of GPU
  addresses. No descriptor-based lowering can express that; the table
  entries are pointer-as-runtime-data.
- Closed only in an opt-in 64-bit mode: physical storage buffer
  pointers, pointer arguments passed as 8-byte device addresses
  (vkGetBufferDeviceAddress) in the push-constant block. The default
  32-bit pipeline is byte-identical with the mode off. The four
  modules pass spirv-val; no GPU run of them yet.
- Our state: verify/argument-buffers reports argument buffer Tier 1
  because the shader path does not chase GPU pointers. No
  bufferDeviceAddress or physical-storage-buffer use exists in
  metal-compat. Tier 2 argument buffers need exactly this mechanism:
  encoded GPU addresses the shader dereferences.
- Adopted as slice `verify/argument-buffer-psb`, stacked on
  verify/argument-buffers: capability gate on bufferDeviceAddress +
  physical storage buffer support, PSB pointer slots in the argument
  encoder layout with device addresses supplied at encode time, typed
  refusal when the gate fails, Tier 2 reported only when the gate is
  green. Probe: layout and refusal tests on host; lavapipe run where
  the feature set allows.

### Per-op parity ledger against the metallib reference (R21)

- Each corpus kernel is compiled by Apple's toolchain to AIR/metallib
  and by the translator to SPIR-V. Verdict `parity` requires valid
  SPIR-V and a successful metallib link whose AIR carries the entry
  symbol; a failed link proves nothing about the SPIR-V side.
- The table regenerates byte-identically from committed capture
  files. Divergences collapse to named defect families (9 kernels,
  one pointer-typed OpSelect family), each with the construct that
  triggers it.
- Recorded for metallib-air publish: our AIR census should carry the
  same verdict column (ingested / refused-by-name / diverged) with
  the reference capture committed, so a regression in ingestion shows
  as a changed row, not a silent count move.

### Coverage by failure class, no-regression floors

- Coverage is reported per failure class with a floor per slice:
  each row states the valid count, the delta over the previous floor,
  and losses (0 lost is the acceptance bar). CI fails if a kernel
  that translated stops translating.
- Recorded for registry reporting: per-framework coverage rows should
  carry the same floor discipline, so a wave that loses previously
  real entries fails instead of netting out in the percentage.
