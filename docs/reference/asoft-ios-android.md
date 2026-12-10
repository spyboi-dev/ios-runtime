# ASoftware iOS for Android (asoft) — reference notes

Checked 2026-12-10 from fresh clones of
[alpersamur3/asoft-ios-android](https://github.com/alpersamur3/asoft-ios-android)
(514 stars, MIT app code, v0.1.9 released 2026-12-09) and
[alpersamur3/asoft-hosted](https://github.com/alpersamur3/asoft-hosted)
(created 2026-12-09, MIT except kernel patches APSL 2.0 and built sapd GPL-2.0).
Behavior and architecture oracle only; no code or binaries copied.

## What it is

Full-iOS boot routes, not a per-app compatibility layer:

- **iOS 16 / iOS 26 / watchOS:** QEMU runs as an app child process. XNU is
  emulated, but iOS processes run natively: a native EL0 engine maps each iOS
  address space into a helper process and runs its arm64 code on the phone CPU,
  trapping to QEMU for system calls and page faults. Needs ARMv8.2 features
  (LSE atomics, RDM, dot product, FP16, RCpc, DC CVAP); older cores fall back
  to full emulation. iOS 26 draws through reims-vgpu + metal2vulkan into the
  phone's Vulkan driver (Turnip on Adreno); Mali/Xclipse/PowerVR unsupported
  for the GPU systems.
- **iOS 27 (native, experimental):** OneiOS's xnuhost runs Apple's XNU
  (xnu-12377.121.6, UniXNU + OneiOS hosted patches 0001-0076 + asoft
  0077-0091) as a program on Android's Linux kernel, User-Mode-Linux style.
  Each iOS task is an app process running arm64 code directly; Metal runs
  through an in-iOS driver onto Turnip. Unrooted mode needs Android's child
  process limit lifted (~250 processes). Run on a Galaxy S25 Ultra only.
- **Setup:** the app downloads iOS from Apple's servers on the phone and builds
  the disk there (helper Linux VM in QEMU). No Apple files ship in the repo or
  APK. Setup takes 1-16 hours depending on phone; iOS 27 needs ~25 GB free
  during install, keeps ~18 GB.
- **sapd:** OneiOS's Rust port of ipatool's SAP engine signs App Store
  requests on the phone (Unicorn 2.1.4 linked, GPL-2.0 built program). Its
  whole surface is `POST /sign`: hakios's Mescal hook library is injected
  into the store daemons and, since patch 0087, the App Store app itself, so
  catalog requests carry a valid SAP signature. Shown on a phone 2026-12-07:
  Today and Search load without an Apple ID; their record states sign-in,
  download and purchase were not tried, and the app README lists downloads
  and purchases as not working. Signing is the first gate to App Store
  installs; Apple ID auth and FairPlay provisioning are the remaining gates
  (HakiOS, the hooks' origin, has shown downloads starting).
- **Limits they state:** decrypted .ipa files only (App Store downloads are
  encrypted and do not run); Apple ID sign-in not working; iOS 16/26/watchOS
  slow next to a real iPhone; kernel build from a clean clone untested (kits
  are built on top of OneiOS's first build).

## What transfers to iOS Runtime

1. **Multi-process shape.** Our runtime is one guest thread in one process;
   Mach/XPC are in-process only. asoft's EL0 engine (per-task helper process,
   syscall/page-fault traps) and xnuhost (per-task app processes) are the
   working shape for app extensions and XPC services. The Android
   child-process limit (32, liftable in Developer options on Android 14+) is
   the constraint to design around.
2. **Turnip/Metal-on-Adreno knowledge.** Their Metal plug-in is a Turnip
   build with a patch series (`hosted/metal/`). Our Vulkan renderer dlopens
   the system `libvulkan.so`; Adreno/Turnip quirks (sparse binds, compatibility
   mode stalls on Adreno 750/6xx) are the device-run risks to check first.
3. **XNU hosted patches as a semantics oracle.** The 91-patch series shows
   which kernel behaviors real iOS userspace depends on (dyld RW data-const,
   madvise reusable, TPIDR_EL0 thread identity). Useful when our libSystem/Mach
   HLE behavior is in doubt, the same role HakiOS plays.
4. **Setup UX patterns.** GPU capability check before any download, resumable
   setup that survives app kills, per-device tested list (`devices.json`),
   snapshot saves that restore in seconds. Our launcher has no GPU check and
   no guest-state snapshots; both fit the P3 on-device image delivery work.
5. **FairPlay confirmation.** Even booting real iOS with a working App Store
   signing service, they install decrypted IPAs only. Our typed refusal of
   encrypted IPAs matches the state of the art; SAP signing does not change
   that.
6. **Mapping-count budget** (asoft-hosted `f3af695`, 2026-12-09). Every
   page the hosted kernel maps is one Linux mapping of the RAM memfd, and
   an unrooted app cannot raise `vm.max_map_count` (65530). iOS 27 hit
   the limit 1.5-10 minutes into a start: `mmap` and `clone` failed with
   ENOMEM and the kernel panicked. The fix treats host mappings as a
   cache of a mapping table: before the process nears the limit the
   whole kernel range returns to the reservation, and a fault on an
   allowed page remaps it in the signal handler with no kernel call. In
   a task, the stub drops every mapping below its region at ENOMEM and
   retries; the kernel refills what is touched. Verified on a Galaxy
   S25 Ultra with the limit lowered to 60000 and 30000 mid-run. Our
   loader maps guest segments and dylibs per process with no mapping
   budget; multi-process guests multiply the count. Slice:
   `verify/mapbudget` (budget accounting, coalescing, ENOMEM
   drop-and-retry probe).

## What does not transfer

- The boot route itself: hours of setup and 18-48 GB per system, against our
  per-app model (install an IPA, run it). Their fidelity ceiling is higher
  (real frameworks), their cost per app is the whole OS.
- metal2vulkan/reims-vgpu translate Apple's real Metal stack output; we have
  no Apple Metal stack to feed them, and both are GPL. Our MSL-subset to
  SPIR-V compiler stays the route.
- Kernel patches target xnu-12377 (Darwin 27); our guest surface is iOS 15-18
  userspace. Oracle value only.

## Round 12 update (2026-12-11): life line and data lock (asoft-hosted af739c6)

MIT. The engine holds two ties to the app that started it:

- Life line (`ASOFT_LIFE_FD`): a pipe descriptor whose write
  end the app process holds. A watcher thread polls it,
  drains and drops any bytes, and treats EOF/HUP/error as
  "the app is gone": it requests the clean stop (storage
  synced) and hard-exits the process if it is still alive
  after a bounded limit. The descriptor is validated (above
  2, actually open) and set CLOEXEC; forked task children
  close their copy, since a child holding the write end
  would keep the line alive forever; on in-place exec restart
  every descriptor from 3 up closes except the life line,
  which survives so the new image re-reads it.
- Data lock: `flock` on the data folder retries for up to
  15 s while an earlier engine tree is going away, instead
  of failing the start. The refusal after the wait names the
  holder from the pid in the lock file and separates "pid
  alive" from "pid gone, its task processes still hold the
  lock" — the second case is the one a plain pid check
  misdiagnoses.

Our `verify/multiproc` helpers receive a socketpair on fd 3
and notice parent death only when they next read it; a
helper busy in guest code lingers, holding guest state, and
the next launch has no data-dir lock to wait on. Slice:
`verify/lifeline`, stacked on `verify/multiproc` (watcher
thread on a dedicated life pipe, bounded clean stop then
hard exit, child-copy close on spawn, data-dir flock with
bounded wait and pid-alive/pid-gone diagnosis; probe: parent
closes the pipe while the helper is mid-guest-work and the
helper exits inside the limit, second starter waits out a
dying holder and starts, live holder refuses with the alive
diagnosis).
