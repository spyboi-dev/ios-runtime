# ios-runtime

Runs 64-bit iOS app binaries on ARM64 Android. The guest code executes natively on the device CPU; there is no CPU emulation.

## Install

Download the APK from [Releases](https://github.com/spyboi-dev/ios-runtime/releases). Android 14 or later, ARM64.

Open the app, tap **Import IPA**, and pick an IPA file.

## How it works

The runtime is written in Rust. It loads ARM64 Mach-O executables and IPAs, binds their imports against reimplementations of the iOS frameworks (Foundation, UIKit, QuartzCore, Combine, Metal, WebKit, and others), and bridges guest Objective-C and Swift calls into those implementations. Frameworks ship both as host implementations and as guest Mach-O dylibs loaded into the guest process.

Verified on hardware: the test IPA loads through the launcher on a real Android phone, renders full-frame, and counts button taps (21 taps recorded on 2026-12-01). The guest proof program returns 42 on device. Test results per version are in [docs/CHANGELOG.md](docs/CHANGELOG.md).

## Coverage

Real API coverage measured 2026-12-08 against the full registry of public Apple classes, selectors, functions, and Swift types: **15.7% overall** (UIKit 31.2%, Foundation 29.2%, QuartzCore 31.1%, Combine 15.6%, AVFoundation 11.3%, Metal 5.9%, WebKit 3.7%, SwiftUI 0%). APIs outside the covered set bind as stubs. Counting rule and per-framework numbers: [docs/reference/coverage-counting.md](docs/reference/coverage-counting.md).

Covered areas include Mach-O loading with dyld fixups and shared-cache parsing, the Objective-C and Swift runtimes, UIKit views and gestures with real text rendering, nib and storyboard loading, Metal rendering and compute in software, AVFoundation playback of WAV and test containers, WebKit with an HTML subset and JavaScript, HTTP/1.1 and HTTP/2 networking with TLS, CoreData on SQLite, and Keychain storage encrypted with AES-256-GCM.

## Build

```
cargo test --release
cargo build --release --target aarch64-linux-android -p android-bridge
```

The Android build needs the NDK; see `.cargo/config.toml`. GitHub Actions builds the APK on every push to main and publishes it to Releases.

## Limitations

- Encrypted App Store IPAs are refused. Unencrypted IPAs load.
- Code signatures are recorded, not verified.
- Metal renders in software. There is no Android GPU path yet, and SwiftUI apps do not render a frame yet.
- Audio playback produces no audible output. Location returns a fixed test coordinate, and push uses a fixed test token.

## Credits

- [XNU](https://github.com/apple-oss-distributions/xnu): syscall and Mach behaviour reference
- [HakiOS](https://github.com/oosexgang/hakios-xnu-kernel): Darwin semantics and Metal-on-Adreno reference
- [OpenCombine](https://github.com/OpenCombine/OpenCombine) (MIT): guest Combine framework
