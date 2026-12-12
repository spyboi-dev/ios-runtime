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

## Round 15 update (2026-12-11): errored command buffers keep their run's GPU times (c0a4e39, aaf6827; reims-vgpu 98b5ae5, 142e517)

This corrects the round 13 update above. Measured on real
Metal (M3 Max, Radeon Pro 5300M, Intel UHD 630): a command
buffer that ends with an error after the GPU ran its work
reports that run's GPU times — start and end apart by the
run's span. Only a watchdog-ended buffer spans 0. The round
13 change (140383d) dropped those times; c0a4e39 restores
them:

- `retire()` places the times of every command buffer whose
  timestamps were read, error or not. An error decided at
  retirement (e.g. a memoryless texture's InvalidResource)
  keeps the times of the work that ran.
- The errored run moves the queue's `last_end`, so a later
  nothing-for-the-GPU buffer is placed no earlier than its
  reported end, as Metal places one at its queue's previous
  buffer's end.
- Stage histograms count it: they are filled from the times
  a buffer reports, and `gpu_run` then equals
  `gpu_end_time - gpu_start_time` for that buffer.
- GPU times stay 0 only where no timestamp was read: the
  device was lost, the submission failed, the buffer ended
  before its work was submitted, or the buffer errored with
  nothing for the GPU (no commands, no event wait/signal —
  it writes no timestamp; Metal's answer for that case is
  unmeasured and the pre-PR-43 form is kept).

reims-vgpu adds the diagnostic half: every completion record
posted to the guest with an error status is counted by code
(internal, timeout, page-fault, access-revoked,
out-of-memory, invalid-resource, other), a buffer committed
in parts counts once for its merged record, and each code's
first record logs at warn once a boot. It counts what the
guest was told; the guest sees nothing new.

Our MTLCommandBuffer gpuStartTime/gpuEndTime are registry
stubs. The round 13 expectation ("error zeroes both times,
queue end unchanged") is replaced: when the timing surface
lands, an errored-after-run buffer reports its run's times,
moves the queue's latest end, and counts in stage metrics;
zero only when no timestamp was read. Uncalibrated devices
keep elapsed durations with zero host endpoints (round 11).
Folded into metal-depth expectations.

## Round 18 update (2026-12-11): reads through a function-constant-removed argument (2f150de, f348e98)

MSL 5.8.1.2 defines no read of an argument a function
constant removes from the signature, so such reads are
undefined Metal behaviour; hardware answers differ
(measured on an M3 Max under macOS 27.0.1: the texture
member does not read as null, the sample leaves the
output untouched, the nested buffer read does not land).
The ruling there keeps the null reading and pins it with
fixtures: a pointer member loaded through the removed
argument is the null pointer, a texture or sampler member
is the null handle (is_null_texture true, sample and read
return 0, writes dropped), and a gated-off argument
buffer's loads read no memory at all, checked by the
plan's census. Failing the command buffer was considered
and ruled out; the null reading keeps the program running
where Metal completes the buffer.

Our argument buffers are Tier 1: encoder layout,
encoded length, and residency are implemented, but the
shader path does not chase GPU pointers yet. Folded into
the argument-buffers Tier 2 expectations: when descriptor
wiring lands, a function-constant-removed argument reads
as null in all three forms, gated-off loads touch no
memory, and fixtures pin each form the way the census
does there.

## Round 23 update (2026-12-11): a handle read out of an aggregate, member by member

Source: steelbrain/metal2vulkan commits 3ed8a9a, 3cc71cc,
b579997, 83d11b1. GPL/LGPL; oracle only.

For a handle operand only, the layoutless trace takes its
sources member by member: an extractvalue at constant
indices asks for that member; an insertvalue answers with
the inserted value for the member it writes (a deeper
member's rest asked of it), with its base for a member
apart from it, and with both for a member holding it. The
member asked for goes through select, phi, a defined
callee's returns and a parameter's call sites; anywhere
else the whole value is asked for. If any source so found
may come out of a plain buffer's memory (a load through an
address that may point into one, an unfollowed call with
such operands, or a value the trace does not follow), the
handle keeps the whole aggregate's sources, as before.
Every other question (the family, thread writes, escapes,
offsets) keeps whole aggregates.

Why the fallback: the translator follows a heap handle out
of an aggregate only through one lowering path and refuses
it elsewhere, and its outcome is not told by member
structure alone — a handle read out of a plain buffer and
returned in a one-member aggregate compiles, and the same
handle in a three-member pack is refused. A member that
may hold a plain buffer's value is read whole, so the
trace never raises less than before for such a handle. A
parameter's handle read out of an aggregate is lowered by
its static candidates and is now read alone.

Our argument buffers are Tier 1 (encoder only; the shader
path does not chase GPU pointers yet). Folded into the
argument-buffers Tier 2 expectations: when descriptor
wiring lands, a handle extracted from an aggregate is
traced per member with the plain-buffer fallback to
whole-aggregate sources, and the one-member-compiles /
three-member-refused pair is a probe case.

## Round 26 update (2026-12-11): structural triage v93 (b579997)

A handle read out of an aggregate whose members hold no
plain buffer value takes that member's sources alone —
aggregate reads are classified member by member, so a
helper packing texture and sampler parameters beside a
constant-buffer pointer and float arithmetic raises
nothing. Folded into metal-depth shader-validation
expectations: classify aggregate member reads per member,
not per aggregate.

## Round 29 update (2026-12-11)

- Returned-pack handles (e4ccc33 + 65ddb6e + 5607136): an
  argument buffer's texture returned from an out-of-line
  helper in a nested pack (typed twin of ubh-returned-pack)
  compiles and lowers as the direct load, qualified on
  M3 Max; a handle a helper returns from two branches lowers
  as its load. Folded into argument-buffers Tier 2
  expectations: returned-pack handles lower member-by-member
  to their loads.

## Round 32 update (2026-12-11): aggregate refusals name their structure

Commits 99fc823 + 97256bd (blessed in 9be7646). The arith
family's aggregate walk refused many structures bare
(Lowering(Arith), NotImplemented, no cause). Each site now
names what it met:

- Access PointerJoin: a member-wise phi's pointer member
  that values of two representations reach, or only null
  and undefined pointers; an extraction or incoming member
  whose value is in another representation than the one it
  is read in. The refusal kind moves from Lowering(Arith)
  to Lowering(Access): these are pointer joins, not
  arithmetic.
- Access HandleClass: extraction of a handle of a class
  other than a texture's or a sampler's.
- Access PointerInAggregate: a member-wise phi with a
  vector of pointers as a member.
- LimitExceeded(WorkUnits): the member walks past
  MAX_STEPS (4096). A census row meeting it counts as a
  budget defect, which is intended.
- Arith AggregateSize: nesting deeper than MAX_DEPTH (8)
  or more than MAX_SCALARS (256) members or leaves. This
  covers plain aggregate values (array, struct, vector)
  through legal::scalars_within, not only member-wise
  phis. A zero-length array, an empty struct and a type
  the family does not hold keep their bare refusal: the
  bound did not fire, so no bound is named.
- Arith PointerAggregateOther: pointer constants other
  than null/undefined, null pointers of no representation,
  incoming members with no lowered value, members read in
  another representation, plain-aggregate members reached
  past their own value, whole reads of member-inserted
  aggregates outside a phi, non-pointer members of
  undefined/null aggregates read outside a phi, and
  pointers provenance did not reach.
- Invariants (out-of-range lookups, shape mismatches, a
  member-wise phi neither planned nor refused) surface as
  Error::Internal, never panics.

The discipline: a refusal names the structure and the
bound that fired; classification follows what the refusal
is (a pointer join is Access even inside the arith walk);
work budgets are counted defects, not silent truncation;
internal inconsistencies are errors on the same channel,
not crashes.

Our state: metal-compat's MSL parser (msl.rs) recurses in
parse_factor on unary minus, parentheses, constructor
arguments and sample arguments with no depth bound, and
eval recurses over the expression tree. Guest shader
source is untrusted input: a deeply nested shader
overflows the host stack instead of refusing. MslError
(Parse / Type / UnknownName) names no bound and no
structure. Adopted as verify/msl-parse-bounds: a parser
depth budget and an eval/emit work budget, typed refusals
naming the bound and the structure that fired it,
invariants as errors, and a probe that deep nesting
refuses typed with no crash while existing shader tests
pass unchanged. The numeric bounds are ours to pick for
our grammar; the naming and classification discipline is
the adoption.

## Round 34 update (2026-12-11): forget_idle_contents is hold-aware (2242e8d)

Idle forgetting must skip contents a live state holds.
Forgetting a held content frees nothing (the state keeps
it) and a later state of the same content compiles a
second copy beside the first; on device, live contents
were forgotten along with ended apps'. The rule: forget
only unheld contents; a held content goes at the next
forget call once unheld. Idle eviction keys on live-state
holds, never on recency alone.

Ours: no forget-idle surface exists; the LRU pipeline
cache evicts by recency, which costs a recompile rather
than duplicating a live copy because compiled pipelines
are separate objects. Folded into metal-depth/cache
expectations for any future shader/pipeline content
forgetting.

### Round 35 update (2026-12-11, b9bdf3e)

Coherent in-place color reads via VK_EXT_shader_tile_image
(GPL/LGPL, oracle only). On feedback-loop devices (PowerVR
D-Series) a [[color(n)]] framebuffer fetch previously ended
rendering, recorded a global memory barrier and restarted per
fetching draw, flushing on-chip tiles to memory and reloading
them; overlapping fragments within one draw stayed unordered.
With VK_EXT_shader_tile_image exposing both
shaderTileImageColorReadAccess and
shaderTileImageCoherentReadAccelerated, fragment reads lower
to TileImageEXT variables read with OpColorAttachmentReadEXT:
a single-plane colour attachment is read in place with no
barrier, coherent reads are ordered on-chip in rasterization
order, and PrecisionNote::UnorderedFetchWithinDraw is no
longer recorded for such reads. Ordinary own-pixel texture
reads stay off the tile-image path, so non-fetching
post-processing shaders do not incur forced raster-order
serialization; a two-plane RGB10A8_2P_XR10 fetch keeps
reading its alpha plane through its second-plane element.
Devices with shaderTileImageReadFromHelperInvocation = false
leave tile-image reads undefined in helper invocations.
Exercised on a Pixel 10 Pro XL (PowerVR DXT-48-1536).

Our framebuffer fetch (verify/framebuffer-fetch) serves
[[color(0)]] through a shadow attachment: copy + refresh
barrier per fetching draw after any write. The tile-image
path removes that copy and barrier on capable devices and
makes within-draw fetches ordered; the shadow path stays
the fallback and keeps the unordered note. Adoption:
verify/tile-image-fetch.

### Round 36 update (2026-12-12, 7126b3c)

Idle-trim boundary (GPL/LGPL, oracle only).
`forget_unused_since` compares `at <= since`, not
`at < before`: an entry last used at the trim's time has
been unused for the whole span asked, and a zero span
forgets every entry nothing else holds whatever the
clock's resolution. A span reaching past the clock's
start forgets nothing (`Instant::checked_sub` is None).
Binds the staging pool in verify/texture-storage-modes
when it merges.

### Round 37 update (2026-12-12): floor table checked against creation extensions

Source: steelbrain/metal2vulkan e49db8f (GPL/LGPL, oracle only).

The documented device floor is verified for exact completeness
against what device creation may enable. The floor test builds
its placed set from every extension array creation can take
(required, optional, mesh stages, tile-image, the
calibrated-timestamp pair) and asserts the placed device set
equals creation_extensions() plus the calibration pair. An
extension array added to creation without a floor placement
fails the test instead of leaving the table short.

The failure it closed: VK_EXT_shader_tile_image was added to
the README floor table, but the test's hand-chained list never
took TILE_IMAGE_EXTENSIONS — before the row, the test passed
with the extension missing from the table; after the row, it
failed on the row. A hand-maintained mirror of a set drifts in
both directions; the set-equality assertion against the single
creation source is the fix.

Our adoption: verify/floor-table-completeness. One source list
of extensions device creation may enable in metal-compat; the
floor gate (turnip-fallback) and the capability report derive
their placed set from it; a test asserts exact equality, so
enabling a new extension (tile-image landed in
verify/tile-image-fetch) without a floor placement fails.
Stacked on verify/tile-image-fetch.

### Round 39 update (2026-12-12): RGB8_444_2P render targets, written-range coherence

Source: steelbrain/metal2vulkan PR #47 (280a9fd) and PR #48
(9defa27), GPL/LGPL, oracle only.

RGB8_444_2P render target. Their translator already compiled
render pipelines targeting RGB8_444_2P (FormatEmulation::
YCbCrRendered -> VK_FORMAT_R32G32B32A32_SFLOAT) while the runtime
refused RenderTarget usage on the format. The runtime now
accepts it through a lazy private RGBA32Float backing target:
LoadAction::Load first runs a fullscreen conversion from the
luma and chroma planes into the backing target, the pass renders
into the backing target, and Store runs the inverse conversion
(RGBA32F -> R8_UNORM luma = G, RG8_UNORM chroma = (B, R), values
clamped). Helper pipelines and ring blocks are pre-allocated
before any state marks; partial pass reach is supported;
GENERAL-home in-place planes avoid unnecessary transitions;
in-pass reads of the underlying planes are refused typed
(Gap::Draw of AttachmentRead). Textures created without explicit
TextureUsage::RENDER_TARGET stay read-only so sampling paths pick
up no extra copies. Exercised live via iDroid on a Pixel 10 Pro
XL (PowerVR DXT-48): zero RGB8_444_2P refusals, pixel-accurate
Weather, Calendar and Apple News widgets.

Written-range coherence. On non-coherent Shared memory, a
copied_shared texture now joins the written set only when the
command buffer writes unbound; read-only sampled textures no
longer trigger vkInvalidateMappedMemoryRanges on completion.
Explicit write sites (blits, passes, compute/render slots via
shared_block().is_some(), use_resource with write access) record
Shared writes, and shared_range/shared_block cover textures
placed directly in a Shared heap block. CommandBuffer gains
reads_unbound(), writes_unbound(), wrote_block(id) (tracked on
coherent and non-coherent devices) and declare_read_block(id);
the queries answer conservatively (true) while committed, while
an encoder is open, or on unbound writes. Measured via
reims-vgpu on a Pixel 10 Pro XL: read-only invalidations fell
from 2,737 calls (13.4 GiB, 464.7 ms) to 3 calls (16 MiB,
0.5 ms), and 99.93% of false-positive writable copy syncs were
pruned with the queries.

Our state: metal-compat BiplanarFormat covers only the 420v/x420
video shapes; there is no RGB8_444_2P format, no render-target
backing conversion, and no Load/Store conversion passes. Every
allocation requests HOST_VISIBLE|HOST_COHERENT; there is no
flush/invalidate range code and no written-block tracking, so
non-coherent host-visible memory has no correct path and the
naive invalidate-everything fix is the 464 ms shape above.

Adopted: verify/rgb8444-render-target (RGB8_444_2P format +
RGBA32F backing + Load/Store conversions with the (G, (B, R))
channel mapping + in-pass plane-read typed refusal + read-only
no-copy rule) and verify/shared-coherence-ranges (written-block
tracking, flush/invalidate only written ranges, read-only
sampled textures invalidate nothing, non-coherent allocation
fallback).

## Round 40 update (2026-12-12): range budgets for Shared syncs

reims-vgpu dbad38c scopes copied-page syncs to the resource's
own span inside a larger backing copy: a buffer syncs its
offset..offset+length span, a texture its texel byte span
(two-plane textures take the backing buffer's full span),
with the whole copy as the fallback only when no live span
exists. The known-range list is capped (MAX_RANGES 16 -> 64)
and overflow collapses to whole-copy rather than scanning
unbounded ranges on every commit and completion; under
multi-resource frames the uncapped list scanned megabytes of
unrelated pages per sync.

metal2vulkan 7ebfda3 moves the set of blocks a command
buffer writes into a recycled set beside the kept lists: one
lookup per write, allocation only past the high-water mark,
freed at retirement past the kept bound (27.4 KiB per held
command buffer at the bound). The previous Vec was searched
linearly at each write naming a Shared block, so per-write
cost grew with the distinct blocks already written, and the
first write of every command buffer allocated. 3ab6367 adds
the tests the moved rule lacked: a kernel writing a texture
over a Shared buffer settles that buffer on completion, a
read-declared block flushes whole and settles nothing, and a
render target in a Shared heap block cleared with no
use_heap still settles where unified memory holds.

Our state: verify/shared-coherence-ranges scopes syncs to
spans (placements, subranges, whole-block fallback), but
record_write and record_read re-merge the range list on
every recorded write, no range cap collapses an over-long
list, and no probe holds the heap-target-without-use_heap
settle case.

Adopted: verify/coherence-range-budget (append-only
recording with the merge at plan time, a range cap with
whole-span collapse past it, a recycled wrote-block set
freed past its bound, probe cases for the heap target and
the read-declared block).

## Round 48 update (2026-12-12): written-span tracking cost

metal2vulkan 3b04d84 + 6ee9210/be289d6 (GPL/LGPL, oracle
only): while a texture over a buffer lives, every draw and
dispatch records the spans it wrote. That tracking cost
1,047-1,048 extra user-space instructions per two-write
command because each write hashed its key with SipHash. The
fix pairs an address hasher (integer keys mixed so the low
bucket bits depend on every bit; a byte-wise form put all
block numbers below 2^24 in one bucket) with a last-eight
recent-span cache: a repeat write returns after the scan, no
hash, no lookup, no allocation. Tracked overhead falls to
about 299 (draw) / 316 (dispatch) instructions, held by a
budget test.

Our state at audit: buffer-sync-ranges (round 45) tracks
used/read ranges; no written-span tracker for
texture-over-buffer coherence, no recent-span cache, std
SipHash on any span-keyed map.

Adopted: verify/written-spans (per-block written-span sets
with the address hasher and recent-8 fast path, meets and
before/after semantics, probe for fast-path repeats, bucket
spread, and span-set correctness).
