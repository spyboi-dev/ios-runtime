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
or drops. Deferred to an audio-drift slice: ring-level
resample-ratio trim clamped in ppm, probe simulating ±2000 ppm
producer/DAC mismatch with drift applied once, asserting no
underrun and bounded slip over simulated minutes.
