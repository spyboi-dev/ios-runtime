# Lunaria (yui0/lunaria) — oracle notes

Checked 2026-12-12 at the primary repo: README, COMPATIBILITY.md,
src/lib/guest.c, src/ios_metal.h, commits f61bb04 / 88c6a00 /
a06261e. MPL-2.0. Oracle only: behavior and architecture. No code
copied into this project.

## What it is

Desktop compatibility layer running iOS and Android packages without a
guest OS image. ARM32/ARM64 guest code executes under the dynarmic JIT;
the iOS side is a host-side Mach-O layer (Objective-C/Foundation,
UIKit, OpenGL ES 1, audio). Temple Run 2 (ARM64 IPA) and Sonic the
Hedgehog 4: Episode I reach gameplay; compatibility results are
recorded per title as observed on named builds and machines.

## Route assessment for us

The CPU route does not transfer: we execute modern arm64 guest code
natively, they JIT it. JIT block dispatch (fast_dispatch_index.h),
register allocation, and parallel JIT engines have no counterpart in
our runtime. The iOS graphics route (OpenGL ES 1, Metal lowered to GL)
also does not transfer; our renderer is Vulkan.

## Transferable semantics

### Guest-side synchronization fast paths (src/lib/guest.c)

- `pthread_once` and `__cxa_guard_acquire`/`finish`/`abort` are
  compiled as small freestanding guest helpers, one operation per
  build. The already-initialized case is a single atomic load of the
  guest control word and returns without leaving guest code.
- Only the contended case waits, on a raw futex over the same guest
  word; the initializer runs in guest code and wakes waiters with
  FUTEX_WAKE_PRIVATE.
- Our state: every `___cxa_guard_acquire`/`release`/`abort`,
  `_pthread_once`, `_dispatch_once_f`, `__call_once`, and `_swift_once`
  is a libSystem bridge index (463-465, 504, 717, 974, 990 in
  crates/android-bridge/src/guest_libsystem.rs) that traps to the host
  on every call, including the done case that Swift and C++ static
  initialization hit repeatedly during launch.
- Adopted as slice `verify/guest-once-fastpath`: the bridge trampoline
  tests the guest guard/once word first and returns the done case
  without a host trap; the contended and first-init cases keep the
  current host path. Probe: host dispatch count across repeated guard
  acquires and once calls, before and after.

### Metal wire format (src/ios_metal.h)

- Guest encoders record draw work into a stream of 64-bit words; the
  host executes the stream when the command buffer commits. Resource
  calls (create, upload, read) go one at a time through a single host
  entry point.
- MTLB function records are parsed once at library creation; a
  pipeline takes only its function's slice of the wrapped bitcode.
- Recorded for our metal-depth work: the record-then-commit stream
  shape matches our encoder model; parse-once/function-slice matches
  the metallib-air census approach. No separate slice.

### Compatibility reporting (COMPATIBILITY.md)

- Per-title results state what was observed on a named build and
  machine, with the stopping point named (menu, download, gameplay).
  No result is stated as a guarantee.
- Recorded for our per-IPA verification reporting: name the observed
  stopping point per app next to the registry percentage.
