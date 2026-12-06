# silike logic (reference, 2026-12-06)

Source: silike.app public web build and its 163 MB EROFS guest image, extracted and inspected locally. Behavior reference only; no code or binaries copied. Their glue repo is private; the public components below are the reusable part.

## The logic they used

1. Guest system as real dylibs. 114 frameworks ship as arm64 Mach-O shared libraries in one guest image. The app's dyld binds imports straight into guest libraries, and guest code calls guest code at native speed. The host only loads images, services Darwin calls through a libsystem bridge, and forwards GPU work.
2. Open-source reuse instead of rewrites. Swift stdlib and Foundation are Apple's open-source Swift and swift-corelibs builds. SwiftUI is MIT OpenSwiftUI with Compute, OpenAttributeGraph and OpenRenderBox. ICU, SQLite, libxml2, libc++ and Noto fonts are upstream. Only UIKitCore, the ObjC runtime, the TLS/JS/image bridges and the stub tail are theirs.
3. Survey stubs. The long tail is generated stub dylibs (16 to 49 KB) with real class tables. Their ObjC runtime logs every missing selector (NEO_OBJC_SURVEY), so implementation order comes from what real apps actually call.
4. App-driven proof. Four tiny sample apps (Counter, Palette, Stopwatch, Triangle) each exercise one subsystem end to end. A subsystem counts as done when its app runs, not when a crate test passes.
5. One guest image, two hosts. The same system image runs on Android natively and in the browser through their NEO ARM64-to-WASM translator, reused from Twoyi.

## What we did differently

- Frameworks are Rust host code behind a per-selector dispatcher (hle_dispatch), so every guest message crosses into host Rust instead of calling a guest library.
- Foundation, UIKit and SwiftUI behavior is rewritten from scratch in Rust crates instead of compiling the open-source implementations for the guest.
- Milestone rounds deepened crates without wiring them into the launch path, so test counts grew while real-app coverage barely moved.
- Coverage was measured by registry percentage first and app proofs second; silike inverts that.

## Adoption plan for this runtime

- P1 Guest-dylib layer: build our framework implementations as arm64 Mach-O guest dylibs loaded through the existing dyld path (shipped-framework loading already works). Host keeps loader, Darwin bridge, GPU and rendering.
- P2 Open-source guest components: build swift-corelibs Foundation, the Swift stdlib and OpenSwiftUI for the guest image instead of expanding the Rust rewrites.
- P3 Survey stubs as dylibs: generate per-framework stub dylibs from the registry with census logging traps, replacing host-side bulk stubs.
- P4 App-driven gates: a sample suite (counter, calculator, table/navigation, SwiftUI list, Metal triangle, web view, video) where each wave ships only when its apps run end to end under qemu and CI.
