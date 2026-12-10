# ipswrun — reference notes (oracle)

Source: https://github.com/KishanBagaria/ipswrun (MIT, Go, created
2026-11-18). Checked 2026-12-10 at the repo README and recent commits.

## What it is

Runs an arm64 Mach-O binary against the real system libraries of macOS
11+, iOS/tvOS 14+, visionOS, or watchOS 26+, fetching only the needed
parts of Apple's IPSW/OTA (150-600 MB per release, cached after first
fetch). Native execution via Hypervisor.framework on Apple silicon,
Unicorn fallback elsewhere; prebuilt binaries include linux-arm64.
The kernel side is emulated in the tool: launchd job semantics
(keep-alive by path, coalition ownership across exec), mach_vm_map
tags and purgeable memory, mach_vm_region share modes, WindowServer
drawing over a paravirtual GPU with screenshot capture.

## Why it matters here

Our registry marks every API real / stub / missing, but "real" is
judged against documented semantics. ipswrun is a behavior oracle: the
same probe binary runs against genuine iOS 14.0 and 18.7.12 libraries
and prints what the real framework returns. That gives our probe gates
an expected-output source for Foundation/UIKit semantics instead of
hand-written expectations, and settles version-difference questions
(the guest surface spans iOS 15-18) with evidence.

It is a development-time oracle only. Nothing fetched from an IPSW
ships in our APK; our implementations stay our own code written from
documented semantics and observed behavior.

## What transfers

1. **Oracle probe harness.** Run small guest probes under ipswrun
   (iOS 18.7.12) to capture expected outputs for registry entries,
   then diff our runtime's answers against them. Slice:
   `verify/oracle-probes`.
2. **Partial-fetch technique.** Range-fetching only the dyld cache
   parts a binary needs, rather than whole images — the same shape as
   our prebound guest image packaging, from the fetch side.
3. **Kernel-semantics details** worth matching where our HLE covers
   them: mach_vm_map tag/purgeable behavior, launchd coalition
   ownership surviving exec.
