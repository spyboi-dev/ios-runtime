# metal2vulkan, AdrenoMetal, MaliMetal — reference notes

Checked 2026-12-10 at the primary repos. Oracle only: behavior and
architecture. No code copied into this project.

## metal2vulkan (steelbrain)

[steelbrain/metal2vulkan](https://github.com/steelbrain/metal2vulkan),
373 stars, dual GPL-2.0-or-later OR LGPL-3.0-or-later, Rust, active daily.
Reads Metal AIR (metallib or bitcode) and compiles compute, render,
tessellation, tile, and mesh pipelines to SPIR-V for a described Vulkan
device; `metal2vulkan-runtime` offers the Metal API itself on Vulkan
through `ash`. Weekly dated releases; 0.2.0 not on crates.io yet.

Semantics worth matching in our MSL-subset compiler and Vulkan renderer:

- **Typed refusals.** Input the device cannot run exactly fails with an
  error naming the Metal feature and what would make it work. It never
  returns a module that computes something else.
- **Recorded differences.** Near-equivalent results carry a precision
  note with a stable code, recorded when the state is made and exposed to
  the caller.
- **Bounded work.** Every compile runs under a deadline, a cancellation
  token, and deterministic work and memory caps.
- **Device description first.** Compilation takes a Khronos profiles JSON
  or a device description; a profile without `bufferDeviceAddress` and
  `shaderInt64` is refused. Our vulkancap slice gates on the same class
  of features.
- `docs/METAL-COVERAGE.md` ranks their own missing surface: argument
  encoders (24 items), depth/stencil states in argument buffers,
  indirect command buffers (56), counter sample buffers. The same
  families are open in our renderer (stencil is stored, not executed;
  argument buffers are a host-side model in `metal-compat`).

## AdrenoMetal (UniXNU)

[UniXNU/AdrenoMetal](https://github.com/UniXNU/AdrenoMetal), MIT, 35
stars. A Metal frontend over a UniXNU fork of metal2vulkan plus Turnip,
built for XNU-hosted iOS. The frontend owns the parts a translator does
not:

- Descriptor-index grants and heap/buffer placement leases, held until
  real GPU retirement; texture views retain backing leases separately
  from descriptor indices.
- Command-buffer callback state and in-flight surface leases under
  separate mutexes, so a consumer holding the command buffer's monitor
  while waiting for completion cannot block scheduling or retirement.
  Handlers run outside the private locks. Host tests reproduce the
  deadlock on the previous frontend.
- iOS linear-texture alignment clamp; zero-copy in-place linear textures
  over imported host memory with `VK_EXT_attachment_feedback_loop_layout`.
- Render workers run in the compositor's scheduling class (host QoS set
  before first work, policy applied once per worker, dead Mach thread
  rights replaced). Completion, pool allocation, and retirement run at
  that priority; compiler threads keep their own.
- Pipeline binary archives and a read-only system cache in the runtime
  cache directory, isolated by runtime build identity, with generation
  lock and byte accounting on imports.

## MaliMetal (Dracen-W)

[Dracen-W/MaliMetal](https://github.com/Dracen-W/MaliMetal), GPL-2.0,
oracle only. Metal over Mesa PanVK on Mali-G52 (Bifrost v7), hardware
verified on iOS 16.7.16. The PanVK patch set is the transferable part:

- `VK_EXT_rasterization_order_attachment_access` for QuartzCore
  FramebufferFetch (programmable blending).
- Emulated timeline semaphores where the driver lacks them.
- Zero-copy `VK_EXT_external_memory_host`; non-coherent GPU-to-CPU cache
  invalidation audited as an open step.
- Bring-up pitfalls recorded in `docs/IOS16_BRINGUP_PITFALLS.md`:
  IOSurface use-count pinning, purgeHold pairing leaks, unaligned
  IOSurface shadow merges kept on GPU-pinned pages.

Mali is unsupported in our Vulkan renderer today. This is the map for
when the on-device GPU run reaches Mali: PanVK capability floor,
FramebufferFetch path, timeline-semaphore fallback.

## What transfers

1. Stencil execution and mipmap generation in our Vulkan renderer, with
   metal2vulkan's refusal/precision-note discipline: exact result, typed
   refusal, or recorded difference. Slice: `verify/metal-depth`.
2. Lease discipline for descriptor indices and texture backing, held to
   GPU retirement, when our renderer grows argument buffers.
3. The Mali capability floor above, recorded for the device run.

## Update 2026-12-10: lost-wakeup and retirement-round discipline

Two runtime commits (3f38cb1, a26e576) record threading semantics
worth matching in our renderer:

1. **Lost wakeup across a dropped lock.** Their block-maker thread
   counts each wake under the pool lock and passes again before
   sleeping if a wake arrived while a pass had the lock dropped — a
   stop, an allocation ask, a command-buffer end, or a give-back in
   that window is met by the next pass, not the next unrelated wake.
   Any of our worker threads that drop a lock mid-pass needs the same
   count-and-repass shape.
2. **Retirement rounds.** A pass that holds a free sleeps through no
   retirement round it has not seen: frees are applied only against
   GPU retirement rounds the freeing pass has observed. This is the
   lease-to-retirement discipline from the AdrenoMetal notes, stated
   as a scheduling rule.

Folded into `verify/metal-depth` probe expectations; no separate
slice.

## Update 2026-12-10: one-queue present and its lock cost (8858b3d, 24496bd)

The runtime now asks for one queue on every device and runs presents
on it under the submission lock, where a multi-queue family
previously gave presenting its own queue. Their recorded known gap,
with A/B figures: a present that blocks in the driver holds every
submission behind the lock — 3D lock waits 0.042–0.152 ms/s with
single waits of 7.2 and 12.3 ms beside the longest presents, frame
rate and p99 gap unchanged or better. Semantics for our renderer:
prefer a separate present queue when the family offers one; when
present must share the submission queue, never hold the submission
lock across a blocking present call — release, present, reacquire,
or budget the hold and record it as a known gap with figures, as
they do. Folded into `verify/metal-depth` and `verify/vulkancap`
expectations; no separate slice.

## Update 2026-12-10 (round 8): quiet time from the event, two-plane refusals (cb5e11a, 3f8b4ad)

**Quiet time runs from the event's own timestamp.** The idle
give-back rule frees memory once the device has been quiet for a
second. The earlier shape stamped the quiet start when the
block-maker pass first observed the event count change, at that
pass's clock. An event that wakes no one — a staging-region copy
from `getBytes`/`replaceRegion` on a texture without named bytes,
which submits through the work's own submission and produces no
pool-ended signal — was then stamped up to a sleep cycle late, and
the give-back landed later than the contract ("within a second of
the program's last call"). The fix: each event raises a
`last_event` atomic to its own time with a fetch_max before the
count's add, so any pass reading the count reads a time no older
than its events; the pass takes the quiet time from the later of
that time and the last command buffer's end. No wake is added — a
pass waking at an old timer recomputes and sleeps to the quiet
time from the later event. Semantics for our renderer: any idle
pool, staging pool, or deferred-write timer stamps activity at the
event, never at observation. Our pipeline cache is
growth-triggered and carries no quiet timer, so no bug shape
exists there today; the rule binds the staging pool in
`verify/texture-storage-modes`.

**Two-plane surfaces refuse CPU access typed.** Four conformance
cases — 420v luma R8, 420v chroma RG8, x420 luma R16, x420 chroma
RG16 — on a venue whose surfaces are dma-bufs created without
`VK_EXT_image_drm_format_modifier`: the surface takes the copy
form, whose plane is a texture over a buffer in the Private
exported block, and `replaceRegion` there fails with the typed
refusal "the CPU reaches no Private or Memoryless texture". The
biplanar luma/chroma plane pair is the decoded-video frame shape,
so this is the storage-mode contract our MP4 path will meet:
Private and Memoryless textures are GPU-only, CPU writes go
through staging on Shared textures, and a surface without format
modifiers degrades to a copy form rather than failing creation.
Our metal-compat has no surface textures, no `replaceRegion`, and
no storage-mode refusals yet. Adopted as
`verify/texture-storage-modes`: storage-mode CPU-access semantics
with typed refusals, the staging readback/write path, and
biplanar plane descriptors (per-plane format, offset, row pitch)
as groundwork for video frames.

## Round 11 update (2026-12-10): elapsed GPU timing without calibration (a8635bb, #43)

Calibrated timestamps are now selected only when both time
domains and the callable entry points exist. Without
calibration, ordinary query durations are retained for queue
grouping and GPU metrics, and host-clock GPU endpoints report
zero rather than a fabricated correlation. Progress semaphore
retirement and completion handling are unchanged.

Our turnip-fallback slice made calibration optional with an
untimed fallback. Refinement folded into metal-depth/turnip
expectations: keep elapsed durations from timestamp queries
even uncalibrated, report zero host endpoints, never invent a
host correlation.

## Round 13 update (2026-12-11): GPU times of an errored command buffer (140383d)

A command buffer that ends with an error reports GPU times
of 0. The timestamps it placed are dropped before storage
rather than reported, because Metal names no times for a
command buffer whose status is Error. Such a buffer also
does not move its queue's latest GPU end (its reported end
is 0), while its timestamps still feed clock pairing and
the queue's expected-run accounting, which are the GPU's
own facts.

Our MTLCommandBuffer gpuStartTime/gpuEndTime are registry
stubs; no command-buffer timing surface exists yet. Folded
into metal-depth expectations for when it lands: error
status zeroes both times and leaves the queue's latest end
unchanged, and uncalibrated devices keep elapsed durations
with zero host endpoints (round 11).
