# OneiOS (akshaynexus) — reference notes

Checked 2026-12-10 at
[akshaynexus/OneiOS](https://github.com/akshaynexus/OneiOS) (95 stars,
MIT; v0.1.71). iOS 27 beside One UI on rooted Galaxy devices: Apple's
XNU run as a hosted program on Linux (xnuhost), each iOS task a Linux
process. The asoft notes cover the xnuhost route; this note records
the 2026-12-10 delta.

- `0ded3a0`: kgsl-svm keeps GPU contexts alive after a GPU fault on
  the Adreno 740 (Galaxy S23 / SM8550), with the fault policy covered
  and S23 results documented. A GPU fault no longer kills every context
  sharing the device.
- `e691fab`: Apple ID and FairPlay companions bundled and verified by
  default. App Store scope; recorded only, no adoption.

## What transfers

Our Vulkan renderer has no device-lost policy: a GPU fault on device
would end the guest session. The userspace analog of the kgsl policy
is a `VK_ERROR_DEVICE_LOST` path that names the fault, drops the
device, and rebuilds pipelines from the cache instead of exiting.
Folded into the `verify/metal-depth` probe expectations; no separate
slice, since the recovery code lives in the same renderer.

## Round 11 update (2026-12-10): speaker clock drift applied once (#226)

Test-only change, transferable probe discipline. Their mock DAC
and fake guest both applied ±2000 ppm drift, so the exercised
mismatch was ~4000 ppm against assertions written for 2000 ppm,
producing one underrun. Fix: the DAC stays the nominal-rate
reference and drift applies to the guest side only.

Our audio channel resamples each source without drift and the
AudioTrack clock paces playback, but nothing corrects the rate
difference between the guest tick clock and the DAC clock: the
2 s ring absorbs roughly 16 minutes at 2000 ppm before underrun
or drops. Adopted in round 15 as verify/audio-drift: ring-level
resample-ratio trim clamped in ppm (guest side only, DAC
stays the nominal reference), probe simulating ±2000 ppm
producer/DAC mismatch with drift applied once, asserting no
underrun and bounded slip over simulated minutes.

## Round 12 update (2026-12-11): damage tiles (#227)

Commit `00792d1`, MIT. The DRM copy path stops trusting the
guest's flush rectangle: SurfaceFlinger flushes the whole
scanout for a moving clock, so the rectangle is only a hint.
The copy thread hashes the frame in tiles from one copy to
the next and copies what actually changed; an unchanged frame
skips entirely. Two disciplines carry the design:

- Per-buffer damage accumulation. With rotating KMS buffers,
  each buffer keeps the union of damage since it was last
  written, because a frame must also copy what its buffer
  missed while the others were on the panel. Rectangles merge
  when they overlap or touch (a diagonal corner counts), and
  the set caps at 8 rectangles before folding into one
  bounding box: the copy path pays a fan-out per rectangle, so
  a frame changed in more places is cheaper as one box.
- Epoch revalidation. The damage epoch is checked again after
  tile hashing; a concurrent SETCRTC-to-DIRTYFB fallback
  during hashing forces a full repair instead of skipping a
  frame that only looked identical.

Our `verify/damage-present` diffs rows against one retained
frame (memcmp per row, per-pixel column scan on changed
rows), coalesces touching rects, copies nothing for an
unchanged frame, and holds completion-before-reuse. It has
no tile hashing, no per-buffer accumulation for rotating
buffers, no epoch guard on the diff itself, and no rectangle
cap. Slice: `verify/damage-tiles`, stacked on
`verify/damage-present` (tile hashes with a bounded compare,
per-buffer damage sets for a rotating chain, epoch recheck
after diffing, 8-rect cap with bbox fold; probe: two-buffer
rotation where buffer B must receive frame 1's damage plus
frame 2's, epoch bump mid-diff forces full copy, unchanged
frame copies zero bytes).

## Round 21 update (2026-12-11): one receive batch per poll turn

Source: akshaynexus/OneiOS commit 1a84268 (#229). MIT.

The Wi-Fi frames thread reads at most one AF_PACKET
receive batch (up to 32 packets) per poll turn. Stop
and queued sends are rechecked before the next batch,
including the first queued packet's eventfd kick: a
queued send gets its turn even when RX stays readable
and even with no TX deadline at poll entry, and stop
wins when both incoming traffic and outgoing work are
ready. Receive iovecs are built from writable slots and
read only after the syscall; non-guest packets are
filtered and a coalesced-packet EINVAL is counted
before the next poll instead of ending the drain.

Our audit: no AF_PACKET poll loop exists (host sockets
plus session events), so there is no direct starvation
site. Folded into multiproc/network expectations: any
future guest-frame or message drain loop caps one batch
per turn, then rechecks stop and queued sends before
reading again.

## Round 22 update (2026-12-11): Vulkan copy span vs backing allocation

Source: akshaynexus/OneiOS commit 971cff6 (#232). MIT;
semantics only.

Their Vulkan DMA-BUF blit previously conflated three sizes.
The fix keeps them distinct:

- Logical span: the last visible pixel bounds each storage
  view; the Vulkan buffer is created for the span the copy
  actually touches.
- Backing allocation: the real DMA-BUF length, queried via
  lseek(SEEK_END), is what gets allocated and bound.
- Vulkan requirement: get_buffer_memory_requirements may
  ask for more than the span (alignment). If the
  requirement exceeds the backing, the import is refused
  with the slot (source/destination), span, actual
  allocation, required bytes and alignment all named, and
  the CPU path takes over. A zero span, a span larger than
  the backing, or a backing over the wire cap are refused
  the same way.

Our state: metal-compat allocates its own Vulkan memory;
there is no external DMA-BUF import surface yet, so there
is no import site to guard today. Folded into metal-depth
expectations: at any future external-memory import (guest
surface textures, shared buffers), keep span, backing and
requirement as three numbers, allocate the backing, and
refuse typed with all four values named when the
requirement does not fit.

## Round 24 update (2026-12-11): idle cache checkpoint (#238), scanout ownership (#236), wake discipline (#235)

- Idle pipeline-cache checkpoint (be6949f, #238): small cache growth
  gets a delayed idle checkpoint without waiting for another pipeline
  or guest shutdown; the delay scales with the full blob size; the
  large-growth write, shutdown save, size cap, driver UUID, checksum,
  quiet window and atomic write stay. Our cache writes at +25%
  growth and the shared device never drops, so sub-threshold growth
  can be lost on kill. Deferred to next round's slice.
- Scanout ownership (8509cb8, #236): retire a slot only after a
  matching KMS event or a successful sync-file status — a readable
  canceled fence, a missed event or a timeout never releases it; a
  lost completion freezes reuse and returns to host UI. Accepted
  atomic commits drain before switching to legacy flips; legacy
  EBUSY never releases a slot. Sharpens the panel-release rule:
  fence readability is not completion. Folded into our
  damage-present surface-wiring expectations.
- Wake only the ready worker (13db8e9, #235): fast dependency
  notifications split from slow work/turn notifications; signal the
  fast worker only when its resource or FIFO cutoff is reached;
  idle observers notified when queues drain; both workers woken on
  shutdown. Folded into multiproc/GPU wake expectations.

## Round 27 update (2026-12-11): parallel tile hashing + active-motion bypass (PR #241)

- Parallel tile hashing (55800aa4, PR #241, merged): single-threaded
  tile hashing over a 10-18 MiB scanout cost copy mean 2,774 us
  (max 16.59 ms) even when 0 bytes were copied, and 9,674 us mean
  (max 33-61 ms) during 120 Hz animation at 99.8% copied — over the
  8.33 ms frame budget, thermally clamping CPUs. Fix: fan horizontal
  tile-row bands across 4 persistent threads with bit-identical
  hashes, zero single-threaded full-frame work on the frame path.
  Host-tested: parallel matches serial across strips.
- Active-motion bypass (same PR): a frame arriving <40 ms after the
  previous and changing >=50% of pixels bypasses tile hashing for
  the next 24 frames, probing again on pause >=40 ms, going
  straight to parallel copy so the scanout is not read twice.
- Our gap: verify/damage-tiles tile_hashes() is a sequential loop
  over all tiles on the present thread, no motion bypass, no
  threads — the same cost shape at 120 Hz. Adopted as
  verify/parallel-damage-hash: row-band parallel hashing
  bit-identical to serial, active-motion bypass with pause probe,
  stacked on verify/damage-tiles.
- PR #241 also carries gpsd suppression and a FairPlay relay fix —
  device/App Store scope, not adopted.

## Round 40 update (2026-12-12): motion bypass armed by changed-tile area (PR #242)

- The arming signal changed from merged copy-rect area to the
  clipped area of changed tiles before merging. Nine small
  separated changes exhaust the 8-rect budget and fold to a
  full-screen bounding box; the merged area read that box as
  broad motion and armed up to 24 consecutive full-frame
  copies. Changed-tile area separates broad motion from
  sparse scattered damage: the bypass arms only when changed
  tiles cover at least half the frame during an active burst
  (frame gap under the motion threshold), holds for a bounded
  frame count, and re-probes on a pause.
- A sample whose damage epoch moved while hashing is
  discarded: the arming decision revalidates the epoch after
  the diff and ignores stale samples instead of arming on a
  diff a concurrent fallback already invalidated.
- Our state: verify/parallel-damage-hash arms on an exact
  per-pixel changed count inside changed tiles, evaluated
  after the epoch recheck, so neither failure shape reaches
  the trigger. The count scans every pixel of every changed
  tile on each in-motion present, duplicating the refinement
  scan. Changed-tile area is an upper bound on the exact
  count at O(tiles) cost: below half the frame the trigger
  cannot fire and the pixel scan is skippable; at or above
  half the exact count still decides, with an early exit
  once it reaches half.
- Adopted: verify/motion-trigger-prefilter (changed-tile
  area pre-filter, exact count only at >=50% tile area,
  early exit at half; probe counts scanned pixels for
  sparse, broad-motion, and stale-epoch presents).

## Round 45 update (2026-12-12): sparse damage cap

Source: akshaynexus/OneiOS commit 6446443 (#270). MIT;
semantics below.

Sparse damage no longer expands to full screen. Rects join
only when the join adds no clean pixels: containment, or
same x and width (or same y and height) with touching spans.
A corner touch or an L-shape stays two rects, where a
touch-merge would copy the clean quadrant too. At the
8-rect cap, overflow merges only the least-inflating pair:
added-area score (union area minus the pair's own covered
area) over the eight saved rects plus the incoming one, at
most 36 pair scores, instead of folding the whole set into
one bounding box. Changed tiles emit horizontal runs rather
than inserting tile by tile.

Audit of ours: crates/android-bridge/src/damage_present.rs
coalesces touching rects and cap_rects folds more than 8
into one bounding box, pinned by
ninth_rect_folds_set_to_bounding_box. A frame changing at a
clock, a cursor, and a badge in nine places blits most of
the screen.

Adopted: verify/sparse-damage-cap (exact joins,
least-inflating pair merge at cap, horizontal tile runs;
probe: L-shape stays two rects, ninth sparse rect keeps 8
rects with bounded added area, no full-frame fold).
