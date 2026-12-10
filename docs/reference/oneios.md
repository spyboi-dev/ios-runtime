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
