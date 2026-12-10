# ioswine (dipa-studio/ioswine)

Oracle notes. Behavior and architecture only; no code copied.
License: MIT for the repository; the GPU metal-helper source is
distributed under GPL-3.0 (separate tarball in the release), so
helper internals are oracle-only. Verified 2026-12-11 against
v0.1.0 (`6a35fbc`, release 2026-12-10): README, ARCHITECTURE.md,
RELEASE_NOTES.md, docs/app-status.md, and source under `loader/`,
`libsystem_kernel/`, `gpu/`, `android/surface/`, `gen/`.

## What it is

Unmodified arm64 iOS apps run natively on a rooted arm64 Android
phone (KernelSU only, SELinux permissive while an app runs). The
app and Apple's real frameworks (UIKit, SwiftUI, WebKit,
QuartzCore) execute unchanged, loaded from the dyld shared cache
of a user-supplied iOS 26.6.2 IPSW. ioswine replaces only the
layer beneath the frameworks: XNU syscalls and Mach IPC, the
system services an app talks to, and bridges to Android display,
input, GPU, and network. It ships no Apple code.

The route is not adoptable here: it needs root and Apple
binaries. Our runtime is HLE guest dylibs in an unrooted app.
The semantics below transfer; the route does not.

Measured there (Xiaomi 12 Pro, Snapdragon 8 Gen 1, Adreno 730,
the only tested device): cold start to first frame ~1.6 s
(Aidoku), ~3 s (Reddit). Standard UIKit/SwiftUI apps scroll
smoothly; WebKit is the weakest area; Flutter/Compose apps draw
nothing; audio and hardware video decode ship off by default
because playback is unverified on device.

## Architecture pieces

- Loader: a static ELF with no libc. Maps the app and the shared
  cache, applies fixups, signs arm64e pointers with the
  process's live PAC keys, patches thread-local storage access
  for Linux, and installs a seccomp trap catching raw Darwin
  syscalls (`svc #0x80`).
- `libsystem_kernel` replacement: XNU BSD syscalls, Mach traps
  and Mach IPC, psynch locks, workqueues, kevent on Linux
  syscalls. Also answers for startup services: launchd,
  FrontBoard/SpringBoard, cfprefsd, notifyd, MobileGestalt,
  LaunchServices, DNS-SD, per-app keychain.
- Rendering: the guest captures the CoreAnimation layer tree
  and sends it to a separate Android process (`gpu/metal-helper`)
  that redraws it with Vulkan through a shipped Mesa Turnip
  driver and passes Android hardware buffers to the presenter.
  Layers the GPU path cannot draw yet are rasterized by
  QuartzCore on the CPU and placed in the same spot: the frame
  stays correct, frame rate pays. Metal apps forward through a
  plug-in to the same helper (UniXNU metal2vulkan translates
  shaders); OpenGL ES goes to an EGL helper.
- WebKit WebContent and Networking run as separate processes;
  Mach ports, shared memory, and IOSurfaces cross over Unix
  sockets. HTTPS certificate checks run Apple's own `trustd`
  in its own process under a separate Android UID with no
  network access. Audio (AURemoteIO to AAudio) and video
  decode (MediaCodec) are separate helpers, off by default.

## Semantics worth adopting

### Queued MOVE_RECEIVE ownership

From ARCHITECTURE.md's port-table rules, matching XNU:

- In the port table, a queued `MOVE_RECEIVE` owns the port's
  receive right until copyout (message delivery). Senders
  continue to use the same FIFO while the receiver has no name.
- Discarding the transfer destroys the right and drains its
  queue; dropping a send-only alias does neither.
- Kernel notifications identify the actual receiving member in
  `msgh_local_port` and carry no reply port, including when
  received through a port set.

Our audit: `transfer14` in darwin-kernel round14 installs the
receiver in the destination task immediately at transfer time.
There is no queued ownership window, no discard-destroys-right
path, and no FIFO-continuity rule for sends that arrive while
the receive right is in transit. Adopted as
verify/move-receive (stacked on verify/multiproc).

### Scanout credits (present backpressure)

The presenter protocol (`android/surface/`, IWC1) negotiates
credits at HELLO: legacy peers stay at one credit; peers that
offer `IWSC_TWO_CREDITS` may send a second FRAME before the
first ACK, including during initial backpressure activation —
no new sender-side barrier. Semantics pinned by
`test_scanout_credits.c`:

- A frame that displaces an earlier uncompleted frame releases
  its predecessor; the completion reply names the released
  frame and carries the release fence fd.
- Completions may arrive in reverse order; each completion is
  identified by generation + frame id, and a freed callback
  slot can be reused for a different frame before an older
  frame's callback runs.
- A third concurrent frame (over-credit) is DECLINED, as is an
  early drain with a spare slot and a second frame inside the
  bounded (1 s) activation window with no fabricated latch.
- Stale completions after surface teardown release nothing;
  no release is replayed. An API-29 downgrade path drops the
  two-credit offer to one credit.

Our present path is an in-process canvas (damage-present /
damage-tiles / surface-repaint) with no credit protocol and no
Android surface wiring yet. The credit rules are the contract
to implement when the canvas binds to a real surface: bound
in-flight frames, name releases by frame id, tolerate
out-of-order completion, refuse over-credit sends. Recorded;
adoption waits for the surface wiring.

### Per-layer CPU fallback in CA compositing

The GPU redraws the CA layer tree each frame; any layer using
an effect the GPU path does not support is rendered on the CPU
and composited in place. Unsupported effects degrade frame
rate, never correctness, and the fallback is per layer, not
per frame. Our QuartzCore/Metal path should keep the same
shape: a layer whose effects exceed the Vulkan path rasterizes
through the CPU path into the same destination instead of
dropping the layer or the frame. Folded into QuartzCore and
SwiftUI rendering expectations.

### Offline TLS patch-site table

`gen/tls_sites.py` scans the dyld cache's `__TEXT,__text`
sections offline for `mrs Xn, tpidrro_el0` and
`mrs Xn, tpidr_el0` sites and emits a sorted table keyed by
the cache UUID (magic, UUID, count, address|kind entries).
The loader patches TLS access from the table at load instead
of scanning code at launch. Our guest images are per-app
dylibs with no shared cache, so there is no cache to scan;
the transferable part is the shape — precompute patch sites
at packaging time, keyed by image identity, apply at load.
Recorded; no slice.

### Sandboxed trust validation

Certificate checks run in a dedicated process under a
separate UID with no network access, so the component that
parses untrusted certificates holds no network capability.
Our network work has no trust process yet; when HTTPS
validation lands, keep validation out of the guest process
and out of the network-capable helper. Recorded with the
iDroid network-egress deferral (see idroid.md round 14).
