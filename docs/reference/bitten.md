# bitten (GhouI) — reference notes

Checked 2026-12-10 at [GhouI/bitten](https://github.com/GhouI/bitten)
(MIT, created 2026-11-24, active). Runs macOS programs from a `.dmg`
in a Docker container on Linux: its own Mach-O loader and its own
implementation of the macOS system interfaces, from scratch. x86-64
slices only; arm64-only binaries do not run.

State per its README: C command-line tools, Go programs (scheduler,
GC, network poller, ptys), raw BSD syscalls, GCD, CommonCrypto,
Objective-C with ARC and forwarding, most of Foundation, its own
Swift runtime and standard library build, partial AppKit and SwiftUI
(drawn through AppKit), CoreGraphics/CoreText/ImageIO, a software
Metal device, asset catalogs including packed atlases, an emulated
launchd job table, URLSession over libcurl (HTTP/1.1, HTTP/2, TLS,
WebSockets). Its yardstick is one real terminal app whose SwiftUI +
AppKit + Metal window runs end to end. Progress is measured as
missing imports against that app (`mrun --check`), redrawn on every
change to main.

## What transfers

- **SwiftUI semantics oracle.** A second from-scratch SwiftUI that
  renders real app UI, independent of OpenSwiftUI. Where OpenSwiftUI
  and bitten disagree on view behavior, one of them is wrong; useful
  when our guest SwiftUI frame lands and fixture results need a
  second reference.
- **Network loads.** URLSession over libcurl with HTTP/2 and
  WebSockets is a working shape for our WebKit/network gap, which
  today ends at a subset. Our bridge would map to the Android stack
  instead of libcurl; the session/task semantics are the part to
  match.
- **Missing-import progress metric.** Counts of unbound imports
  against a real app, published per change. Our registry percentages
  measure surface coverage; a per-app unbound-import count is the
  complementary number and cheap to produce from the IPA audit.

Deferred: no slice this round. The SwiftUI frame (swiftui-exec) and
the network slice both have nearer work; bitten stays an oracle to
consult when those slices reach the behaviors above.
