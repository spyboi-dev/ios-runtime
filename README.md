# ios-runtime

Run 64-bit iOS app binaries on ARM64 Android. Native ARM64 execution, no CPU emulator, no iPhone or Mac required.

## What it is

ios-runtime is a compatibility runtime written in Rust. It loads ARM64 Mach-O executables, resolves their imports against high-level reimplementations of iOS frameworks (Foundation, UIKit, SwiftUI, Metal, WebKit, and others), and runs the guest code directly on the phone's ARM64 CPU. It does not boot iOS and does not emulate a CPU.

## Status

- The guest proof program runs natively on a real Android device and returns 42.
- The project's test IPA loads through the launcher on a real Android phone: its window renders full-frame and its button counts taps (21 taps recorded on 2026-12-01).
- The full test suite passes on the host and under qemu-aarch64. Per-version counts are in [docs/CHANGELOG.md](docs/CHANGELOG.md).

## Get the APK

Download the latest APK from [Releases](https://github.com/spyboi-dev/ios-runtime/releases). Android 14 or later, ARM64.

Install it, open the app, tap **Import IPA**, and pick an IPA file. The app saves it and loads it through the runtime.

## Coverage

Registry coverage, measured 2026-12-08 against the full Apple API surface (every public class, selector, function, constant, and Swift type/function in the registry; the rest binds as bulk stubs): **15.7% real overall** counting host implementations and guest-dylib implementations together (UIKit 31.2%, Foundation 29.2%, QuartzCore 31.1%, Combine 15.6%, AVFoundation 11.3%, Metal 5.9%, WebKit 3.7%, SwiftUI 0% until a SwiftUI app renders). Counting rule and per-framework numbers: [docs/reference/coverage-counting.md](docs/reference/coverage-counting.md).


- Mach-O 64 parsing and loading, dyld export trie, chained fixups (including arm64e), lazy binding, interposition, dyld shared cache parsing
- Objective-C runtime with a guest-to-host `objc_msgSend` bridge, blocks, categories, KVO, associated objects
- Swift runtime: generics, concurrency, actors, strings, regex
- Foundation, UIKit, SwiftUI, Combine, CoreGraphics with real glyph text rendering, CoreAnimation
- Metal: CPU rasterizer, MSL subset compiled to SPIR-V, compute dispatch
- AVFoundation, Photos, HealthKit, CoreMotion, CoreML, StoreKit, WebKit with JavaScriptCore (Boa)
- Networking: HTTP/1.1, HTTP/2, WebSocket, TLS (rustls)
- CoreData with a SQLite backend, Keychain with AES-256-GCM at rest
- Darwin layer: Mach ports, XPC routing, BSD syscalls checked against XNU sources

## Building

Host tests:

```
cargo test --release
```

Cross build for Android (needs the NDK; see `.cargo/config.toml`):

```
cargo build --release --target aarch64-linux-android -p android-bridge
```

The APK builds on GitHub Actions on every push to main and is published to Releases. The workflow cross-builds the native bridge fresh on each run.

## Layout

- `crates/` — the runtime, one crate per subsystem (loader, dyld, ObjC, Swift, frameworks, Android bridge)
- `android-launcher/` — the Android app (Java, `dev.spyboy.iosruntime`)
- `tools/` — Mach-O inspector, test IPA builder, stub iOS SDK, fixtures
- `docs/ARCHITECTURE.md` — design notes
- `docs/CHANGELOG.md` — per-version history

## Limitations

- App Store IPAs are encrypted; the loader refuses encrypted binaries. Unencrypted IPAs built for testing load.
- Code signatures are recorded and skipped, not verified.
- Metal runs in software (CPU rasterizer and a CPU Vulkan driver). No GPU path yet.
- No audible audio output yet; playback state and WAV export are implemented.
- Location returns a fixed test coordinate; push uses a fixed test token.

## References

- [XNU](https://github.com/apple-oss-distributions/xnu) — syscall and Mach behaviour reference
- [HakiOS](https://github.com/oosexgang/hakios-xnu-kernel) — Darwin semantics and Metal-on-Adreno reference
