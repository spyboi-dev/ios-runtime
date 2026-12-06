# silike deep reverse engineering (2026-12-06)

Clean-room analysis of the public silike web build, its WASM runtime, and its guest system image. Behavior, structure, interfaces, and facts only; no silike code or binaries are used in this project. Evidence files live outside the repo in `~/workspace/silike-recon/` (`capture/findings-capture.md`, `wasm-analysis/findings-wasm.md`, `image-analysis/findings-image.md`, `image-analysis/framework-classification.csv`, `image-analysis/libuikitcore-classes.txt`). Observation and inference are marked separately; unverified items say so.

## Findings ledger

### Live capture (browser-capture, deep mode, live route)

Live capture succeeded against run.silike.app (headless Chromium via CDP; captured WASM SHA-256 matches the recon copy, so content identity is verified; timings are proxy-path artifacts).

- First visit: 254 requests. `prepared.json` first, then 3 runtime assets in parallel, then 39 image parts **strictly sequential** in manifest order (max concurrent = 1), then compile, then 9 blob workers, then samples. Service worker registers only after boot. No `aot.json` or `/aot/` request ever fires; AOT data path is internal, not HTTP.
- Repeat visit: shell and `prepared.json` network-first through the service worker, zero runtime/parts traffic; script-to-ready about 6.3 s; offline reload boots to the launcher in about 6 s. SW explicitly bypasses `.wasm`, `/runtime/`, `/root-image/`; no `skipWaiting`, so the first load is uncontrolled.
- Storage: OPFS holds the image (`silike-images/image-<id>`, 163,450,880 B + `.ok` marker) and state (`silike/state-v1`); Cache Storage holds runtime + shell; localStorage only two keys; no IndexedDB, no cookies. SIL1 state format confirmed from live writes: magic + big-endian index length + JSON index + concatenated payloads; commits happen on install and on app exit.
- WASM: `compileStreaming` once per load on the main thread, then `WebAssembly.instantiate` inside blob pthread workers. Shared memory 128 MiB initial / 4 GiB max. Growth on demand is code-inferred, not directly observed.
- Counter driven by CDP touch: 0 to 1 to 2, state survives relaunch. Triangle shows "No Metal device"; guest stderr gives the cause: `NEO_DARWIN_GPU unavailable: dynamic linking not enabled`. The GPU bridge is compiled out of the web build. No census or survey output reaches the console; all console events are guest stderr.
- Install via file input works with zero network; reinstall preserves the data container.

### WASM runtime (WABT analysis of runtime.wasm)

2,234,035 B, 47 minified imports, 68 exports, no name section. Only three custom imports: image fetch (13/5) and JIT instantiate (12). Statically linked; no GOT or dynamic-linking imports.

- **Syscall bridge**: guest `svc` traps are handled entirely inside one 105 KB WASM function; there are no per-syscall JS crossings. BSD dispatch is a 516-target switch with 75 numbers implemented distinctly and 440 sharing a MISSING block. Mach traps implemented: 12, 14, 26, 27, 28, 29, 59, 61, 89. Errno translation is table-driven. JS boundary crossings are only: Emscripten runtime, an EROFS image mailbox worker (shared-memory words: seq/done/lock/status/offset/addr/size/reply), JIT instantiation, frame/touch/start/quit exports, 9 asm-const callbacks, stderr.
- **GPU**: the WASM layer special-cases only two opcodes; everything else passes through to a host `bridge_call` with a 512-byte request block and buffer validation (24-byte commit entries, sizes capped at 64 MiB, copy-in fault becomes EFAULT). In the web build the bridge function pointers are never written, so GPU syscalls return ENODEV. Full opcode names live in the guest Metal shim and are unknown from WASM. Presentation is CPU framebuffer readback to a 2D canvas; no WebGL/WebGPU in the glue.
- **JIT/AOT**: translation units are runs of up to 1024 guest words (4 KiB) from an entry pc, decoded to 96-byte records. Translator refusal falls back to the interpreter; instantiate failure is fatal. Units import `env.memory/step/fill/crc`, export `u`; JS keeps an LRU of 2048 keyed by unit id. AOT has an identity-cache file with `.next` staging and page-change invalidation. No OPFS persistence for translated units. Counters exist (`NEO_JIT units/guest_words/wasm_bytes/refused/retired/freed`, 52-field engine sample).
- **dyld/Mach-O**: fat-to-arm64 slice selection, `__TEXT` required, FairPlay refused on cryptid != 0. Classic bind/rebase opcodes plus chained fixups with strict pointer validation. Loader walks dependencies recursively, rejects executable dependencies, requires LC_MAIN. No dyld shared-cache consumption; initializers are inferred guest-side.
- **Census**: load-time `NEO_DARWIN_UNRESOLVED symbol=%s image=%s library=%s`; runtime `NEO_DARWIN_SURVEY call symbol=%s library=%s` deduped per symbol; MISSING logs per syscall class; sink is stderr. The host bakes `NEO_OBJC_MISSING=log` into the guest environment by default.

### Guest image (rootfs classification)

114 frameworks: **37 real / 35 minimal / 42 stub** by `__text` evidence (symbol counts lie: Contacts defines 293 symbols with 0 bytes of code). Stub forms: 16,464 B umbrella shells that only re-export (UIKit to libUIKitCore, Foundation to CoreFoundation), constants-only dylibs (~49 KB, data symbols, classes do not exist), and 34 `*Constants.dylib` helpers. Top real: SwiftUI 43.3 MB, UIKit 2.33 MB, Combine 2.08 MB, CoreFoundation 1.84 MB (CoreFoundation plus 190 NS* classes: their GuestFoundation equivalent), AlarmKit, Charts, Metal, CoreData, QuartzCore, AVFoundation.

- **Stub behavior**: silent zero at the IMP layer, census-or-abort at the runtime layer. Minimal IMPs are per-selector compiler-emitted bodies (all 4,262 libUIKitCore IMPs at distinct addresses; no shared trap function): capability queries return 0, actions are bare `ret`, getters return nil, properties use real ivars, C APIs return proper OSStatus errors. No logging inside stub IMPs; constants-only stubs have no IMPs at all.
- **libUIKitCore**: 352 classes, 4,262 IMPs, 90.4% real bodies. Top: UIView 235, UIViewController 136, UITableView 136, UITextField 93, UIColor 85. **92 zero-method classes** (class exists, defines nothing): dynamics, drag/drop, print, date/image/document pickers, activity/page view controllers, property animator, scribble/pointer/tooltip. Real: layout, containment/nav/tab/split, table/collection, text stack, gestures, traits, accessibility, drawing. Absent entirely: MKMapView, AVPlayerViewController, UIEditMenuInteraction.
- **Host crossing**: libsystem_neo *is* libSystem (1,373 exports, 0 undefined: libc 804, pthread 95, dispatch 92, Mach 63). Crossing uses `_neo_trap`: a gate function pointer in thread-specific data if installed, else Darwin `svc #0x80`. Fourteen `_neo_host_*` stubs use trap numbers 0x4e00-0x4e12. All 123 distinct `_neo_*` imports image-wide resolve inside the image; guest code never binds host symbols directly. Missing imports become dyld BRK slots.
- **Survey**: gated by env `NEO_OBJC_MISSING=log`; off means fatal abort. On: dedupe by FNV-1a hash (4,096-entry set, once per distinct line per process), synchronous append to stderr and `/tmp/neo-objc-survey.txt`. Lines carry sign, class, selector, and an optional "class not there" suffix; no caller field. After logging an unrecognized selector, the runtime installs a permanent zero-return IMP on the class. The census lives in the runtime, not in per-framework stubs.
- **neo-constants**: 34 lines listing every `*Constants.dylib` path; no guest binary references the filename, so it is a host-loader preload list (inference).
- **SwiftUI**: OpenSwiftUI build, statically linking Compute/OpenAttributeGraph/OpenRenderBox/Perry (6 MIT license files, no version numbers). Its 3,352 undefined symbols need Foundation 908, UIKit 181, CoreGraphics 113, CoreText 87, QuartzCore 26; all 139 required ObjC classes exist in the image.
- **Layout**: 295 files, ~154 MB. No dyld cache, no dyld binary: loose chained-fixup dylibs, host loader does the rest. Install registry is host-side; guest container paths are stock iOS paths.

## Ranked adoption list

### 1. Move the census into the runtime; make stubs silent (P3 gen-stub + objc-runtime)

- silike: stub IMPs never log. The ObjC runtime dedupes survey lines by hash, writes once per distinct miss, then installs a permanent zero IMP so the miss costs nothing after the first hit. Load-time unresolved symbols get their own `NEO_DARWIN_UNRESOLVED symbol/image/library` line.
- Us now: gen-stub IMPs record census hits in guest memory per framework; the host reads `trap_dispatches`. Every stub framework carries census machinery, and repeat misses keep paying trap cost.
- Change: keep gen-stub IMPs as plain AAPCS64-correct zero returns (already stret-safe). Move counting into our ObjC runtime dispatch path: first miss per (class, selector) records a deduped census entry with the same fields silike uses (sign, class, selector, "class not there" suffix when the superclass chain breaks), then cache a zero IMP for that pair. Add the load-time unresolved line format to the loader report.
- Growth effect: stub generation gets simpler and smaller; census data becomes uniform across guest and host-served classes, which is what orders all future port work. Repeat-miss cost drops to a cache hit.

### 2. Constants-only stubs and umbrella shells as first-class forms (P3)

- silike: 42 of 114 frameworks are stubs, and most are not code at all: constants-only dylibs (data symbols only, classes absent) and 16 KB re-export shells. A `*Constants.dylib` helper per framework plus a host preload list makes constant symbols resolve without code.
- Us now: gen-stub generates class tables + trap IMPs for everything, including frameworks apps only touch for constants.
- Change: gen-stub gains three forms chosen by registry shape: constants-only (frameworks whose used surface is constants/functions), umbrella shell (re-export to the framework that really serves the API, e.g. our Foundation shell over GuestFoundation), and code stub (classes + zero IMPs). Emit a preload manifest equivalent to neo-constants so the loader binds constants eagerly.
- Growth effect: smaller image, faster loads, fewer fake classes for apps to trip over; the 37/35/42 split becomes our target shape for the full registry.

### 3. Zero-method classes: exist, define nothing (guest UIKit + gen-stub)

- silike: 92 libUIKitCore classes exist with zero methods. Apps that probe `NSClassFromString` or subclass them survive; only actual method use hits the survey.
- Us now: unimplemented classes are absent or host bulk stubs; class-existence probes fail differently from iOS.
- Change: guest UIKit slices and gen-stub emit class shells (name, superclass, ivar layout where known) for the full class list of each framework, with methods added as slices land. Order method work by the libUIKitCore inventory: text stack and gestures are real there and thin in ours; pickers/dynamics/print stay shells longest.
- Growth effect: more apps pass launch-time class probes and reach real UI; the survey then measures method demand instead of class absence.

### 4. One trap gate for host crossing (loader + Darwin bridge)

- silike: guest code binds zero host symbols. Everything crosses through `_neo_trap` (TSD gate pointer, else `svc`), with 14 numbered host services (0x4e00-0x4e12: display, present, keyboard, web URL, and peers). Bridge naming is `_neo_<domain>_<verb>`; intra-image services (font, CA, TLS) resolve guest-to-guest.
- Us now: guest UIKit mirrors through 60+ numbered `IOSGuest*` bridge functions; Darwin services are host dispatch cases.
- Change: keep the numbered-bridge pattern but consolidate to a single gate entry with a small numbered service table (display/present/input/web/clipboard/audio), documented in one place. Guest dylibs import only the gate. This is mostly a discipline change: new host services get numbers, never new symbol shapes.
- Growth effect: guest dylibs become host-agnostic (same image could serve a future second host); bridge surface stays auditable as slices grow.

### 5. GPU bridge shape: validated command blocks, ENODEV when absent (Metal bridge)

- silike: GPU calls serialize into a 512-byte request block plus buffer table; commit entries are validated (buffer exists, length sufficient, size cap 64 MiB, copy-in fault = EFAULT); errors map through a small errno table; with no host bridge, every GPU syscall returns ENODEV and Metal reports no device instead of crashing.
- Us now: Metal is a CPU rasterizer + lavapipe path with its own call shapes; absence of a real GPU surfaces as software rendering, not a clean device-absent answer.
- Change: adopt the validated-block discipline for our Metal-to-host path: fixed request header, buffer registry with length checks, hard size caps, one error-to-errno table, and a defined ENODEV mode so apps that probe `MTLCreateSystemDefaultDevice` get nil and fall back instead of dying. Presentation stays framebuffer readback, matching their web build.
- Growth effect: Metal apps degrade like they do on silike web (clean no-device) instead of failing mid-frame; the same block format is what a real GPU backend would consume later.

### 6. Image packaging: loose dylibs, no dyld cache, content-addressed parts (P3 EROFS)

- silike: no dyld cache; loose chained-fixup dylibs in one EROFS image; web delivery splits the image into 39 content-addressed gzip parts fetched sequentially with resume; repeat visits fetch zero image bytes.
- Us now: EROFS reader + generated guest image exist; delivery to device is the APK-bundled path.
- Change: keep loose dylibs (no cache work). For the APK, bundle the packed image with a `.ok`-style completeness marker and verify-then-mount on first run, mirroring their OPFS layout. If image download ever ships, copy the parts+resume shape, not a monolithic download.
- Growth effect: first-run integrity is checkable; image updates become part-level instead of full re-downloads.

### 7. State commits on install and exit; container-preserving reinstall (launcher)

- silike: app state (SIL1: JSON index + payloads) commits on install and on app exit; reinstall preserves the data container; sample installs need zero network.
- Us now: launcher import stores IPAs; guest Documents persistence exists per app but commit points are ad hoc.
- Change: define commit points in the launcher/runner: flush guest container state on app exit and on install completion; reinstall of the same bundle id keeps the data container. A single-file state format (index + payloads) is enough; do not copy SIL1 bytes, just the commit discipline.
- Growth effect: apps that save progress (Counter's count.txt pattern) behave correctly across sessions, which is table stakes for real-app proof.

### 8. Census sink discipline: stderr lines, deduped, machine-parseable (all workstreams)

- silike: every census class has a stable line format (`NEO_DARWIN_SURVEY call symbol= library=`, MISSING per syscall class, load-time UNRESOLVED with image+library). The host enables the ObjC survey by default via guest env.
- Us now: census data is structured in-process (CensusEntry, trap_dispatches) but not emitted as stable log lines; ordering work means reading probe internals.
- Change: emit one deduped, grep-able line per distinct miss to the runtime log with symbol/library/class/selector fields; keep the structured form for probes. Enable by default in debug builds.
- Growth effect: any run (qemu, device, CI) produces an orderable worklist without bespoke tooling; P3/P4 ordering gets cheaper.

### 9. JIT unit discipline (future browser host only)

- silike: 4 KiB units, refusal falls back to interpreter, instantiate failure is fatal, LRU 2048 with explicit cache-flush eviction signal, counters for refused/retired/freed. AOT identity cache with staged `.next` writes and page-change invalidation.
- Us now: no browser host; Android runs native ARM64.
- Change: none now. If a browser host is ever adopted, copy the unit size, refusal-vs-fatal split, and counter set; do not build AOT preload (their `aot.json` path appears disconnected in the shipped build).
- Growth effect: none until a browser target exists; recorded so the decision is evidence-based later.

### 10. Preparation UX: staged, resumable, honest (launcher)

- silike: preparation shows real stages with byte counts only when slow; SW registers after boot so first load is never blocked by cache machinery; repeat visits skip everything.
- Us now: launcher preparation exists with real stages; first-run image verification is not yet a stage.
- Change: add image verify/mount as a preparation stage with byte progress; keep the >700 ms rule for showing the stage block.
- Growth effect: first launch on device reads as progress, not a hang; matches the design already shipped.

## Unknowns

- Full GPU opcode names (guest Metal shim; needs guest-side disassembly of their Metal dylib, not WASM).
- Native (Android) GPU bridge behavior; the web build has it compiled out.
- AOT identity-cache key format and `NEO_AOT` mode meanings; exact JIT unit exit conditions.
- Host-loader internals: neo-constants consumption, BRK slot allocation, install registry format (apps.tsv is host-side; 5-column format observed in state, semantics inferred).
- Exact OpenSwiftUI/Compute versions (no version strings in image).
- Whether BSD 1/6 landing in the shared MISSING block logs spuriously (needs a runtime trace).
- Triangle on real WebGPU hardware; embed flow and multi-tab locking (capture blockers, itemized in findings-capture.md §7).
