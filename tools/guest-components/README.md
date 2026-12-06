# Guest components (P2)

Open-source guest components for the iOS Runtime guest image, built for
`arm64-apple-ios16.5`. Part of the silike-logic adoption
(`docs/reference/silike-logic.md`): frameworks as guest Mach-O dylibs,
open-source reuse, app-driven gates.

## Route

GitHub Actions macOS workflow (`.github/workflows/build-guest-components.yml`,
`macos-26`, Xcode 26 / Swift 6.2). The local VM is x86_64 Linux with no
Swift toolchain and no Mach-O linker, so guest Swift components cannot be
built locally; the macOS runner is the build route. Binaries ship as CI
artifacts, never committed. Sources, scripts, pins and manifests live here.

## What builds

| Component | Pin | License | Product |
|---|---|---|---|
| swift-corelibs-foundation | swift-6.2-RELEASE `edfa17d` | Apache-2.0 | not built (non-Darwin only; see below) |
| swift-foundation | swift-6.2-RELEASE `a1c611f` | Apache-2.0 | `libswiftFoundation.dylib` (module `Foundation`) |
| Swift runtime libraries | Xcode 26 toolchain (Swift 6.2.x) | Apache-2.0 | `libswiftCore`, `libswift_Concurrency`, overlays, … |
| ICU | 76.1 | ICU License | `libicucore.A.dylib`, `icudt76l.dat` |
| libxml2 | 2.13.5 | MIT | `libxml2.2.dylib` |
| libiconv | 1.17 | LGPL-2.1+ | `libiconv.2.dylib` |
| sqlite | 3.47.2 | Public Domain | `libsqlite3.dylib` |
| zlib | 1.3.1 | zlib | `libz.1.dylib` |
| OpenSwiftUI | 0.18.0 (0.26.0 needs swift-tools 6.3) | MIT | assessment + build attempt |

Full pins: `pins.json`.

Swift runtime libraries are collected from the pinned Xcode toolchain. Those
are the Swift project's own builds of the upstream `swiftlang/swift` source
and are redistributable as Swift runtime libraries (the same mechanism apps
use to embed the runtime). Building the stdlib from source with
`swift/utils/build-script` for `iphoneos-arm64` is follow-up work; the
provenance file in the image records the exact toolchain used.

Foundation is built from source: swift-foundation's FoundationEssentials
and FoundationInternationalization linked into one dynamic library whose
module is named `Foundation` (see `foundation-shim/`). Essentials types
carry `@_originallyDefinedIn(module: "Foundation")`, so guest symbols
mangle as `$s10Foundation…`, matching what Xcode-compiled guest apps
reference. swift-corelibs-foundation is not used: its Package.swift
states it only builds for non-Darwin targets, and it pulls swift-foundation
from branch main, whose manifest fails to type-check under Swift 6.2.3.

## Layout

- `scripts/` — build steps, run by the workflow in order.
- `fixture/SwiftFixture.swift` — guest Swift fixture: JSON decode/serialize,
  DateFormatter, Decimal. Expected output `RESULT 42 2026-12-06 56`.
- `proof/verify_bind.py` — Mach-O bind proof: resolves the fixture's
  undefined symbols against the guest image, enumerates initializers.
- CI artifact `guest-components`: `guest-image.tar.gz` (image + manifest),
  `SwiftFixture.ipa`, bind proof, OpenSwiftUI report.

Guest image paths mirror the real system: `/usr/lib/swift/*.dylib`,
`/usr/lib/*.dylib`, `/usr/share/icu/icudt76l.dat`,
`/System/Library/Frameworks/SwiftUI.framework/SwiftUI` (when OpenSwiftUI
builds). `manifest.json` lists every file with sha256 and names the guest
dependencies the image still needs from P1/P3 (libSystem bridge, libobjc,
CoreFoundation, ObjC Foundation classes, UIKit, CoreGraphics, QuartzCore).

## Proof standard

1. Fixture host build runs and prints the expected result (behavior).
2. Fixture guest build links against the guest Foundation/runtime (Mach-O).
3. `verify_bind.py` resolves every Swift/Foundation symbol inside the image;
   remaining externals are exactly the P1/P3 surface.
4. End-to-end guest execution lands with P1's loader integration.
