# Turnip driver fallback

Oracle: tiann/iDroid PR #125 (`d56e3d1`), GPL-3.0, semantics
and architecture only. Round 7 summary:
`docs/reference/idroid.md`. Implemented in
`crates/metal-compat/src/driver_floor.rs` and the device
creation path in `crates/metal-compat/src/vulkan.rs`
(`verify/turnip-fallback`).

## Problem

The Adreno 740 vendor Vulkan driver lacks `shaderInt64`,
large point size, `shaderOutputLayer`, and
`shaderOutputViewportIndex`. Below that floor the
Metal-to-Vulkan translation cannot run, so rendering falls
back to the CPU rasterizer. Mesa Turnip clears the floor on
the same hardware.

## Shape in this project

1. Floor gate. Device creation queries
   `VkPhysicalDeviceFeatures` and
   `VkPhysicalDeviceVulkan12Features` and evaluates the four
   floor features into a typed verdict naming each missing
   feature. The capability report carries the evaluation,
   the selected driver, and the timing mode; the launcher
   line gains `floor=`, `driver=`, and `timing=` fields.
2. Calibrated timestamps optional. `VK_EXT_calibrated_timestamps`
   (or the KHR promotion) is enabled when present and never
   gates the floor. Without it the device runs untimed:
   command buffers carry no calibrated timestamps and frame
   pacing uses the host clock. Turnip on KGSL needs
   `IOCTL_KGSL_READ_CALIBRATED_TIMESTAMPS`, absent on some
   vendor kernels, so absence is a normal state.
3. Persisted selection. The driver that last passed the
   floor is written to the `gpu-driver` record in the app
   files directory (`IOS_RUNTIME_GPU_DRIVER`, else
   `IOS_RUNTIME_CACHE_DIR/gpu-driver`). Startup reads the
   record first and attempts that driver before the other.
   A passing attempt rewrites the record atomically; a
   failing driver is never recorded.
4. CPU fallback. When no attempted driver clears the floor,
   the report reads `driver=cpu` and `shared_device`
   withholds the device, so guest Metal renders through the
   CPU rasterizer. The capability line still names the
   missing features.
5. `TU_DEBUG=noubwc` default. Applied before the Turnip
   loader opens, only when `TU_DEBUG` is unset. The UBWC
   flag hint must match across drivers on the device and the
   app cannot read the firmware setting; uncompressed
   buffers do not depend on the hint. A device with known
   firmware opts back in by setting `TU_DEBUG`.

## Packaging step (not in this slice)

No third-party binaries are committed. The load path is
gated on the selection record and on the shim file existing,
so packaging only adds files:

- Build Mesa Turnip for Adreno 7xx (about 8.5 MB) as
  `libvulkan_freedreno.so`.
- Build libadrenotools as `libadrenotools.so`.
- Build the loader shim as `libvulkan.so.1`: loaded before
  the runtime opens Vulkan, it opens the system loader
  through libadrenotools so Android's loader still provides
  the swapchain. The runtime opens the shim with
  `ash::Entry::load_from`.
- Ship all three in `jniLibs/arm64-v8a` and have the
  launcher set `IOS_RUNTIME_NATIVE_LIB_DIR` to the app's
  `nativeLibraryDir` (or `IOS_RUNTIME_TURNIP_LOADER` to the
  shim path) and `IOS_RUNTIME_CACHE_DIR` to the app files
  directory.
- Verify on an Adreno 740 device: first boot reports
  `driver=turnip`, the `gpu-driver` record holds
  `driver=turnip`, and the second boot attempts Turnip
  first.
