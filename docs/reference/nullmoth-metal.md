# NullMoth NVIDIA macOS driver — oracle notes

Source: https://github.com/nullmoth/nvidia-macos-driver (checked
2026-12-10, Driver 3.4.1, commit f2ca179). A shipping Metal 3 driver
for NVIDIA Turing-and-newer cards on macOS 15/26 (Intel Macs and
OpenCore PCs), 4,696 stars. Metal plugin (`plugin/`) → shader
translator (`translator/translator`, Rust, LGPL-3.0, based on
metal2vulkan) → NVK (Mesa Vulkan) → kernel extensions. Translator is
LGPL: oracle only, semantics and architecture, no code copied.

## What it proves

- **Argument buffers tier 2 in production.** The driver advertises
  Metal 3 with argument buffers tier 2, ray tracing, mesh shaders,
  MPS, and a MetalFX path. A real Metal client workload runs against
  its argument-buffer encoding, so its encoder layout is a working
  reference for tier-2 semantics (GPU-side encoded pointers,
  resource residency through `useResource`-style declarations).
- **AIR reflection drives descriptor layout.** The translator parses
  AIR argument-table metadata to build Vulkan descriptor layouts and
  compute buffer footprints: per-resource set/binding assignment,
  alignment and size computation for uniform and storage buffers
  (`translator/translator/docs/REFLECTION.md`, `src/reflect/`).
  Argument-buffer layout is derived from reflection, not from the
  encoder calls alone — the encoder writes into the layout reflection
  computed.
- **Function constants specialized on AIR.** Function-constant values
  are substituted into the AIR before translation, with dead-code
  elimination on the specialized module, rather than branching in
  SPIR-V. Pipeline creation with function constants therefore needs
  a specialization pass keyed by the constant set.
- **Mesh lowering.** Metal object/mesh stages lower to
  `VK_EXT_mesh_shader`: object-stage payload structures become task
  shader output payloads, primitive and vertex index generation map
  to Vulkan output topologies.
- **Kernel dispatch plans.** Compute grid, threadgroup sizing, and
  indirect dispatch argument-buffer layouts translate to
  `vkCmdDispatch` / `vkCmdDispatchIndirect` forms.

## Adoption for this project

- `verify/argument-buffers` slice (research round 6): argument
  encoder semantics in our metal-compat layer — encoded length from
  the argument descriptor array, per-index byte offsets for buffers,
  textures, samplers and nested argument buffers, tier reporting
  (tier 1 vs tier 2 behavior), residency declared through
  `useResource`/`useHeap` on encoders, and a probe that encodes a
  mixed argument buffer and reads the bytes back against the
  reflection-computed layout.
- Function-constant specialization and mesh lowering are recorded
  for the metal-depth backlog; neither is on the current critical
  path (argument buffers and stencil/mipmap execution rank first).
