# Guest dylib layer (P1 + P3)

Framework code as real arm64 Mach-O guest dylibs, loaded by
the runtime from a guest system image directory and bound
through the same export-graph path as shipped frameworks.
Covered selectors run as guest IMPs; the launch report
separates guest-served dispatches (`guest_imp_dispatches`)
from host-routed ones (`host_dispatches`).

## Layout

- `src/GuestFoundation.m` — the P1 slice: `NSString`,
  `NSMutableString`, `NSNumber`, and `GuestFoundationInfo`
  implemented in guest code. Freestanding: a bump arena
  stands in for malloc, and the string layout matches
  CFConstantString's tail so constant-string receivers and
  guest instances share one code path.
- `fixture/main.m` — app that exercises the slice and
  returns 42 only when every guest computation agrees with
  values computed independently in the fixture.
- `gen-stub/` — the P3 survey-stub generator: emits a guest
  dylib source for one framework from the api-registry,
  every method recording a census hit in guest memory.
- `stub-fixture/main.m` — app that calls PushKit stub
  selectors and returns 42 only when the guest census
  recorded exactly those hits.
- `guest-system/` — the built guest system image (plain
  directory layout; EROFS packaging is later work):
  `System/Library/Frameworks/<F>.framework/<F>` plus
  `usr/lib/*.dylib` when present.

## Build

Requires NDK r27c at `~/workspace/android-toolchain`
(clang + ld64.lld), the same route as
`tools/build-framework-app`.

```sh
# P1: GuestFoundation dylib + fixture IPA
sh tools/guest-dylib/build-guest-dylib.sh
#   -> tools/guest-dylib/guest-system/System/Library/Frameworks/GuestFoundation.framework/GuestFoundation
#   -> tests/fixtures/guest-foundation-app.ipa

# P3: PushKit survey stub + stub fixture IPA
sh tools/guest-dylib/build-stub-proof.sh
#   -> tools/guest-dylib/guest-system/System/Library/Frameworks/PushKit.framework/PushKit
#   -> tests/fixtures/guest-stub-app.ipa
```

The exact compiler invocations are in the scripts. In
short: `clang -target arm64-apple-ios -nostdlib
-ffreestanding` for objects, `ld64.lld -dylib -arch arm64
-platform_version ios 15.0 18.0 -install_name
/System/Library/Frameworks/<F>.framework/<F>` for dylibs,
linking only against `.tbd` stubs for libobjc, libSystem,
and CoreFoundation. Apps link the framework by install
name through its `.tbd` and do not embed it.

Generate a stub for another framework:

```sh
cargo run --manifest-path tools/guest-dylib/gen-stub/Cargo.toml -- <Framework> <out.m>
cargo run --manifest-path tools/guest-dylib/gen-stub/Cargo.toml -- --stats
```

## Loader integration

`launch_real_ipa_with_system(ipa, root)` (and
`launch_real_ipa_session_with_system`) discovers dylibs
under `root/System/Library/Frameworks` and `root/usr/lib`,
adds them to the export graph beside shipped images
(shipped wins on install-name collision), binds imports
into them, registers their classes from `__objc_classlist`,
and runs their initializers in dependency order. With no
explicit root, `IOS_RUNTIME_SYSTEM_IMAGE` supplies one.

## Proof

```sh
cargo test -p android-bridge --test guest_dylib_probe -- --nocapture
cargo test -p android-bridge --test guest_stub_probe -- --nocapture
# execution asserts under qemu-aarch64:
RUSTFLAGS="-C target-feature=+crt-static" \
CARGO_TARGET_AARCH64_LINUX_ANDROID_RUNNER=$HOME/workspace/qemu-bin/qemu-aarch64 \
cargo test -p android-bridge --target aarch64-linux-android \
  --test guest_dylib_probe --test guest_stub_probe -- --nocapture
```

The guest-dylib probe asserts the fixture returns 42, every
covered selector appears in `guest_imp_dispatches`, and
none appears in `host_dispatches`. The stub probe asserts
the fixture's exact census counts and that stub selectors
never reach host routing or the unknown list.

## Limits

- The guest system image is a plain directory; no EROFS
  packaging, no dyld shared cache, one flat framework set.
- `objc_msgSend` still enters the host bridge, which
  resolves guest IMPs first. Guest-to-guest C calls and
  intra-dylib calls never cross the host; message sends
  cross it once for lookup, the same shape as silike's
  NEO objc runtime survey.
- Stub signatures are heuristic (the registry has no type
  data): mutating prefixes return void, the rest return
  `id` zero. Struct-returning selectors are not yet
  stubbed correctly.
- GuestFoundation is a slice, not Foundation: no
  formatting, no collections, ASCII/Latin-1 folding, a
  256 KiB arena, and no autorelease semantics.
- P2 (open-source Swift/Foundation/OpenSwiftUI guest
  builds) is not started; it needs a Swift toolchain route
  for arm64 Mach-O guest code plus the libsystem bridge
  surface those libraries import.
