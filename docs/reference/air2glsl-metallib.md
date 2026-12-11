# air2glsl — metallib / AIR ingestion reference notes

Checked 2026-12-11 at the primary repo. Oracle only: behavior and
architecture. No code copied into this project.

[deivid22srk/air2glsl](https://github.com/deivid22srk/air2glsl),
MPL-2.0, prototype. It translates the precompiled Metal shaders
shipped inside iOS games (Apple "Air" LLVM bitcode in metallib
containers) to Vulkan GLSL, and reports per-shader failures with
reasons so progress is measurable.

Measured on Assassin's Creed Mirage 1.3.0 (`ShaderData.bin`,
5,924 MTLB sections): 5,924/5,924 payloads extracted with 0 parse
failures; 5,818/5,924 (98.2%) translated; 5,818/5,818 of the
translated shaders compile clean under glslangValidator. Stage
split: 3,309 compute, 2,208 fragment, 407 vertex.

## Container and bitcode semantics

- The game container (SBIN) holds `MTLB` sections; each section
  wraps LLVM bitcode in Apple's `0x0B17C0DE` wrapper. Extraction
  is a parse, not a heuristic scan: every payload either yields
  bitcode or a named parse failure.
- Entry point and stage come from Air metadata
  (`!air.vertex` / `!air.fragment` / `!air.kernel`), not from
  names or guessing. Stage inputs/outputs are generated from the
  same metadata: `gl_FragCoord`, `gl_Position`, `gl_VertexIndex`,
  workgroup built-ins, varyings at their locations, argument
  buffers as host-supplied addresses.
- Failure reporting is per shader with a reason, and the census
  (extracted / translated / compiled counts) is the progress
  metric. A shader that cannot translate is counted, never
  silently dropped.

## Translation semantics

- **Argument buffers are pointer structs.** Air code loads a
  pointer out of an argument buffer and follows it
  (`%struct__desc = { ptr addrspace(1), ptr addrspace(1), i64 }`,
  then a load through `addrspace(2)`). Expressing that needs
  `GL_EXT_buffer_reference` (or SPIR-V buffer device address):
  the address travels as a `uint64_t` handle and is cast to a
  `buffer_reference` type only where memory is touched. One
  `buffer_reference` type per pointee type (`struct { T v0; }`),
  member always at offset 0; byte offsets come from the IR's own
  DataLayout, so the emitter never reproduces Apple's struct
  layout.
- **Resource handles carry a descriptor index in the low 16
  bits.** That is the documented contract of the sample helpers;
  a real driver resolves the handle through the resource
  descriptor heap instead. Texture access also needs
  `GL_EXT_nonuniform_qualifier`.
- **Control flow is a switch dispatcher, not structured
  reconstruction.** Air from a shipping app is heavily optimized
  and partly flattened; reconstructing `if`/`while` is a separate
  problem. A `switch` on a program counter with a guard bound
  (65,536 iterations there) translates any CFG, which lets the
  prototype measure the parts that are actually hard: types, GEP,
  argument buffers, intrinsics. Phi nodes become variables
  assigned on the edge that jumps to their block.
- Vulkan GLSL, not GLSL ES: Metal passes raw GPU addresses
  around, and buffer references are the only GLSL feature that
  expresses that.

## Stated limits there

Stage I/O partly stubbed in v0, resource handles are a documented
convention rather than a real descriptor heap, atomics and
compare-sampling missing, the dispatcher is slow. The value for
us is the ingestion shape and the census discipline, plus the
argument-buffer pointer model: our argument-buffers slice
reports Tier 1 honestly because the shader path does not chase
GPU pointers yet; buffer device address is the mechanism that
closes that.

## Our audit (2026-12-11)

`MTLLibrary` in `crates/metal-compat/src/encoders.rs` compiles
only an MSL source subset to SPIR-V. There is no metallib
ingestion: no MTLB container parse, no bitcode wrapper
extraction, no Air metadata census. Real iOS apps ship
`.metallib` files, and the default Metal library is a metallib,
so any guest that loads its shaders the normal way has no path
today.

Adopted as `verify/metallib-air`: MTLB container parse, bitcode
wrapper extraction, stage/entry metadata census, typed refusals
naming the failing structure, and a per-function failure report
in the census style above. SPIR-V emission through buffer
device address with the dispatcher CFG form is the named
follow-on, gated on the census landing first.
