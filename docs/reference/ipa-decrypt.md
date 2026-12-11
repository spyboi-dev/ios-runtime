# IPA-Decrypt (Re13orn) — reference note

Checked 2026-12-11. https://github.com/Re13orn/IPA-Decrypt — GPL-3.0, Go, 652 stars,
created 2026-11-20, active (v1.2.5, 2026-12-09). macOS 15+ / iOS 16+ apps.

## What it does

Downloads App Store and TestFlight IPAs (including historical versions) and exports
decrypted IPAs. Two credential routes: recover a local Mac FairPlay model (no jailbroken
iPhone), or import 16-byte FairPlay credentials extracted over USB/SSH from a jailbroken
device. Credentials are matched against the app's actual license; downloads depend on
account authorization.

## What transfers to this runtime

- The output side only. A decrypted IPA is a normal unencrypted IPA: LC_ENCRYPTION_INFO
  cryptid cleared, __TEXT in clear, usually ad-hoc re-signed, SC_Info removed. That is
  exactly the input class our loader accepts, so loader robustness against real-world
  decrypted dumps (stale cryptoff/cryptsize with cryptid 0, ad-hoc signatures, missing
  SC_Info, re-packed zip layouts) is legitimate adoption work.
- Historical-version availability is a reminder that users test against older app builds;
  our iOS 15-18 target window already covers the useful range.

## Closed routes

- No decryption, credential extraction, or FairPlay model recovery in this runtime.
  Encrypted IPAs keep the typed refusal; users supply IPAs they are entitled to run.
- No App Store/TestFlight download integration. The App Store part is deferred by user
  direction (2026-12-10); finds about it are recorded only.
- GPL-3.0: semantics oracle only, no code copied.
