# iDroid (tiann) — reference notes

Checked 2026-12-10 from a fresh clone of
[tiann/iDroid](https://github.com/tiann/iDroid) (2,707 stars, GPL-3.0,
v0.2 released 2026-12-10; tiann is silike/Twoyi's author). Behavior and
architecture oracle only; GPL-3.0 code is not copied into this project.

## What it is

The unmodified iOS 27.2.1 userspace on Android, no root: launchd, ~200
daemons, backboardd and SpringBoard to the Home Screen. No CPU emulation,
no hypervisor, no XNU: a small program, `ikernel`, stands in for the kernel.

- **Trap shape:** every guest `svc #0x80` is trapped by a seccomp filter
  keyed on the instruction address and answered by ikernel: BSD syscalls,
  Mach traps, Mach IPC (ports, rights, messages, MIG), kqueue/kevent,
  pthread workqueue, IOKit.
- **Process shape:** each iOS process is a Linux process made by `fork`.
  Shared kernel state (ports, messages, process table) lives in one shared
  memory arena.
- **Cache preparation:** the dyld shared cache is prepared once ahead of
  boots (`fwprep cache`): rebased at slide 0, thread-pointer reads
  rewritten, arm64e authenticated branches/loads rewritten to plain ones
  (PAC keys off via Linux 5.13 where present; LDAPR→LDAR without RCpc).
  Boots after the first take under a minute.
- **Hardware described, not emulated:** IOKit registry built from the
  phone's device tree; display is a framebuffer service Core Animation
  draws into; touch/buttons are HID services; audio is iDroid's own driver
  inside iOS (`guest/audio`) handing mixed sound to ikernel, played by the
  app's AudioTrack.
- **GPU:** Metal through reims-vgpu to Vulkan, zero-copy frames at refresh
  rate (Adreno mostly supported; `VK_EXT_attachment_feedback_loop_layout`
  needed by one SpringBoard pipeline).
- **IPA install:** share an .ipa to the app; an in-iOS installer daemon
  (`guest/installer`, launchd job `dev.idroid.installd`) creates containers
  and rebuilds the app database. Only unencrypted apps run.
- **Requirements:** arm64 with LSE atomics, Linux 5.13+, 8 GB RAM, 50 GB
  storage; firmware (~11 GB) downloaded from Apple on device, prepared in
  ~2 minutes. First-run guide checks CPU/kernel/RAM/storage and probes GPU.

## What transfers to iOS Runtime

1. **Mach IPC arena.** Our Mach/XPC are in-process stubs. ikernel's
   shared-memory arena (ports, rights, messages, process table) plus
   fork-per-process is the concrete shape for our multi-process slice;
   `kernel/ipc.cpp`, `mach.cpp`, `mig.cpp` are the semantics oracle for
   port rights and MIG message layout.
2. **Prepared-image fast launch.** Their cache is rebased and rewritten
   once, so boots skip per-launch fixup work. Our analog: prebind the
   guest system image at packaging time (P3 EROFS) — pre-rebased dylibs,
   pre-resolved bind slots — so app launch does no symbol fixup for system
   images.
3. **arm64e handling.** Authenticated branches/loads rewritten to plain
   ones at preparation time, PAC keys off where the kernel allows. Our
   loader is arm64-only today; arm64e slices in modern IPAs need exactly
   this treatment or a typed refusal.
4. **Guest audio driver pattern.** A driver inside the guest hands mixed
   PCM to the host, which plays it (AudioTrack). Our audio ends at a WAV
   sink; the same split (guest mixes, host plays) fits our AVFoundation
   bridge.
5. **Trap-cost lesson.** seccomp traps on every svc are their syscall
   cost; they keep hot paths (rendering, audio) out of the trap path.
   Our dispatch optimization should likewise keep per-frame and per-sample
   work guest-side or batched.
6. **Installer daemon shape.** Inbox + in-guest installd that builds
   containers and the app database. Our launcher installs host-side;
   container creation semantics (data containers, group containers) are
   the part worth matching.

## What does not transfer

- Booting all of iOS: 50 GB storage, 11 GB firmware download, hundreds of
  processes. Our per-app model stays.
- Their kernel surface is iOS 27's; ours is iOS 15-18 userspace. Oracle
  value for Mach/BSD semantics, not a surface to clone.
- GPL-3.0: read for behavior, write our own.

## Update 2026-12-10: WebKit IPC kernel work (PR #97, merged 10b7099)

"Support WebKit IPC, JIT aliases and IOSurface lifetimes" — the kernel
changes needed to run WebKit's multi-process model. Verified at the PR
and its diffs. Semantics that transfer to our multiproc/XPC and
network-web-loads gaps:

1. **Semaphore state lives with the shared port.** WebKit transfers
   Mach semaphore rights between processes, so semaphore count/waiters
   moved out of a per-process table into the shared IPC arena, keyed
   by the port. A semaphore created in one task must signal/wait
   correctly from another task holding the right.
2. **Wake-one vs wake-all.** Their batched wake list now carries a
   per-address flag: semaphore waiters wake one, message arrival wakes
   all. Collapsing both to wake-all convoyed receivers.
3. **`mach_port_get_refs` implemented**, and **IOSurface lifetime tied
   to send rights**: when the last send right to a surface's port goes
   away, the retained surface is released (collected during the IPC
   critical section, freed after it).
4. **JSC JIT aliases.** JavaScriptCore gets a shared backing for
   anonymous JIT aliases (remap-share semantics) plus enough
   contiguous address space for its Gigacage reservation. Our guest
   WebKit/JS path will hit the same two requirements.
5. **Refuse-and-retry for compressed IOSurface formats.** Creation in
   Apple's lossless formats (`&w3r`, `&b38`) returns
   `kIOReturnUnsupported`; WebKit retries with a linear format (78
   refusals during one Safari page load). A typed refusal beats a
   blank surface — the same discipline as metal2vulkan's refusals.
6. **Guest probe tests as the gate:** `semshare`, `surfaceport`,
   `remapshare`, `portsets` — cross-task semaphore, surface lifetime,
   JIT alias, port reference checks, run against base and patched
   kernels. The multiproc slice's probe gate should carry equivalents.

## Update 2026-12-10: mach_vm_copy destination checks (PR #90, merged 4a37ed8)

Every `mach_vm_copy` destination is now classified before writing:
unallocated ranges return `KERN_INVALID_ADDRESS`, read-only ranges
`KERN_PROTECTION_FAILURE`, the destination's protection is preserved
in a snapshot (a copy must not silently make read-only memory
writable or drop `PROT_EXEC`), and byte copies are fault-safe (a bad
source returns a Mach error instead of faulting the kernel). Our VM
layer's copy/remap paths should return the same typed errors rather
than trusting guest arguments; folded into multiproc probe
expectations.

## Update 2026-12-10: display pool, backdrop compute, IPC reply cost (PR #102, PR #111)

Three measured speed fixes, oracle semantics for our display and
multiproc paths:

1. **Display image pool sized for in-flight frames (PR #102,
   9854646).** At 120 Hz with asynchronous release-fence feedback,
   5–6 acquired images can legitimately be in flight; a pool of 5
   forced reclaim of the oldest image while the compositor still
   held it (flicker, 50 ms present stalls). Raising the pool to 8
   took forced reclamations from 41/s to 0 on device. Rule for our
   present path: pool depth must cover refresh rate × release
   latency, and a displayed image is never force-reclaimed — stall
   or drop the new frame instead. Folded into `verify/commit-vsync`
   expectations.
2. **Backdrop compute budget (PR #102).** Even with compute blur
   disabled, Core Animation submitted 220–556 backdrop compute
   encoders/sec (850–1007 ms GPU time per second on Mali-G925).
   `CA_DISABLE_BACKDROP_COMPUTE=1` cut peak encoders to 83–222/s.
   Our QuartzCore stores filters without rendering them today; when
   backdrop filters land, they need a per-frame compute budget and a
   capability-gated disable, not unconditional submission. Folded
   into metal-depth expectations.
3. **Small-reply stack buffer for IPC exchange (PR #111, 95b3ab9).**
   Their GPU IPC `exchange()` allocated and zeroed a ~64 KiB vector
   per call (~1,200 calls/s while scrolling); >99% of replies carry
   0 bytes of struct output. Receiving small replies
   (`struct_out_max <= 256`, not the hello op) into an uninitialized
   stack buffer, with a `MSG_TRUNC` check, cut kernel sys CPU
   16.5% and CPU/frame 8.4% measured on device. Our multiproc
   exchange path should carry the same shape: no heap allocation or
   zeroing on the steady-state reply path, truncation rejected
   cleanly. Folded into multiproc probe expectations.

## Update 2026-12-10 (round 5): Mach notifications, IOSurface alignment, XR10, pipeline cache (PR #126, #128, #22)

GPL-3.0, oracle only: behavior and architecture, our own code.
Verified at the PRs and their diffs (merged 82b9a26, 51a400f,
07333b5).

1. **Dead-name arming via SEND_POSSIBLE sync=0 (PR #126).**
   `DISPATCH_SOURCE_TYPE_MACH_SEND` registers
   `MACH_NOTIFY_SEND_POSSIBLE` (66) with sync=0 and relies on XNU
   arming dead-name detection anyway. Treating sync=0 as "ignore"
   left launchd never respawning a killed service. Semantics for
   our Mach layer: case 66 with sync=0 arms dn_notify; sync!=0
   fires immediately; replaced rights return via `*previous`;
   armed-name removal delivers `MACH_NOTIFY_PORT_DELETED` (65);
   task destruction drops send_urefs even when
   `MACH_NOTIFY_PORT_DESTROYED` (69) keeps the port alive; error
   returns after copyin send `MACH_NOTIFY_SEND_ONCE`.
2. **`MACH_PORT_DEAD` is a valid no-op target (PR #128).**
   deallocate/mod_refs/get_refs/port_type must match XNU for
   `!MACH_PORT_VALID(name)`: deallocating NULL/DEAD returns
   KERN_SUCCESS. Returning KERN_INVALID_NAME from port_type(DEAD)
   deterministically trapped WebKit.GPU in
   `WTF::MachSendRight::adopt` on every load/navigation.
3. **IOSurface alignment masks {63, 63} (PR #128).** The limits
   selector returning zero masks made IOSurfaceAlignProperty emit
   non-16-byte strides; the GPU path rejected the surfaces and
   WebKit fell back to unshared copies — blank page tiles. Return
   64-byte alignment masks matching the layout function.
4. **XR10 wide-color attachments (PR #128, folded into
   metal-depth).** Multi-attachment BGR10_XR blending past
   maxFragmentDualSrcAttachments: encode source alpha into the
   attachment's .a output and translate destination factors to
   SRC_ALPHA/ONE_MINUS_SRC_ALPHA. Two-plane RGB10A8_2P_XR10
   framebuffer fetch of the alpha plane via Set-3 input
   attachments in GENERAL layout, without
   VK_EXT_attachment_feedback_loop_layout. DontCare clear on
   ExtendedRangeUnorm is the bias-encoded 0.0 (code 384), not raw
   0 (=-0.7529).
5. **Pipeline cache persistence (PR #22).** Writing the Vulkan
   pipeline cache only at size-doubling lost up to half of each
   boot's compilations to SIGKILL (~50 ms per pipeline on
   PowerVR). Write at +25% growth (lifetime bound 6x final size,
   under a fifth unwritten once creation goes quiet), block
   SIGTERM and wait on a dedicated thread, quiesce within 2.5 s
   of the app's 3 s grace, atomic blob so a deadline-cut write
   loads the previous cache. Our renderer adopts the same shape:
   growth-triggered writes, a quiesce path on app stop, atomic
   replace.

## Round 6 update (2026-12-10): battery and registry versioning (#107)

1. **IOKit registry regenerated at boot on version change.** The
   registry was previously written once at install, so a newer
   service description reached new installs only. The root now
   keeps the device tree beside `registry.bin` with the generator
   version that produced it; at every boot the registry is rebuilt
   when the version differs. Our analog: stamp the prebound guest
   image and generated registry artifacts with a generator version
   and regenerate on mismatch instead of serving a stale artifact.
2. **Android battery as AppleSmartBattery.** The registry describes
   an `AppleSmartBattery` (IOPMPowerSource) that powerd matches and
   reads. The host sends Android battery readings (percent,
   charging status, plugs, temperature, voltage, current signed by
   status, mAh remaining, cycles) over a host link served from the
   start of boot — a process asks MobileGestalt once whether a
   battery exists (`gas-gauge-battery` from `BatteryInstalled`), so
   the first reading must arrive before that ask. The latest
   reading lives in the shared arena, one copy for every process;
   properties are written as powerd reads them (capacities in mAh,
   temperature in hundredths of a degree), and interested clients
   get `kIOPMMessageBatteryStatusHasChanged` per new reading.
   Our analog: UIDevice battery state and IOPowerSources read one
   host-fed power snapshot; battery monitoring notifications fire
   on change, not on poll.
3. **sysctl KERN_PROC_PID fills the fields programs read.** An
   empty `kinfo_proc` (length 0) made every process name empty;
   powerlogd runs only when its parent's name is launchd, so
   battery-usage queries hung. Fill pid, name, parent, process
   group, and ids. Our analog: process-table sysctls must answer
   parent name and pgid, not just pid existence.

## 2026-12-10 update (research round 7)

Two PRs merged after the round 6 snapshot. GPL-3.0; oracle only —
semantics and architecture, our own code.

### PR #131 (af44377): publish IONetworkStack

Settings opened but no row responded for about five minutes after
boot. Cause: `SCNetworkInterfaceCopyAll` waits for configd's
`State:/Plugin/InterfaceNamer` key to hold `*QUIET*`, `*COMPLETE*`,
or `*TIMEOUT*` (`SCDynamicStoreCopyValue` + `SCDynamicStoreNotifyWait`
in a loop). InterfaceNamer logs `*QUIET*` a second after boot, then
"No network stack object", and never publishes the key: without
IOKit's `IONetworkStack` it waits for the stack until
`WaitStackTimeout` (300 s default). Every caller of
`SCNetworkInterfaceCopyAll` blocks until then.

Fix shape: the kernel publishes `IONetworkStack` (provider
`IOResources`, user client `IONetworkStackUserClient`) at boot,
skipped if the registry already has one. With the stack present and
no `IONetworkInterface` to name, InterfaceNamer publishes the key at
once. Tested on device: Settings works ~15 s after boot; guest
internet unaffected.

Our analog: the SCDynamicStore stub in darwin-kernel has no
InterfaceNamer key, so a guest calling `SCNetworkInterfaceCopyAll`
hits the same wait shape. Publish `IONetworkStack` in our IOKit
registry and answer the InterfaceNamer key with a completed state
(`*COMPLETE*` once interfaces are named, `*QUIET*` before), so the
copy returns promptly with the interfaces we actually provide.
Adopted as verify/network-stack.

### PR #125 (d56e3d1): Adreno 740 through Mesa's Turnip

On the Adreno 740 (Snapdragon 8 Gen 2), Qualcomm's Vulkan driver is
below metal2vulkan's floor (no `shaderInt64`, point size,
`shaderOutputLayer`, `shaderOutputViewportIndex`), so iOS drew on
the CPU. The fix carries Mesa's Turnip in the package (~8.5 MB) and
loads it through libadrenotools in the app's own process, no root:

1. `VK_EXT_calibrated_timestamps` becomes optional. Turnip on KGSL
   reads calibration via `IOCTL_KGSL_READ_CALIBRATED_TIMESTAMPS`,
   absent on Linux 5.15 vendor kernels; without it a command buffer
   runs untimed instead of failing the floor.
2. A shim with soname `libvulkan.so.1` is loaded before the runtime
   opens Vulkan; it opens the system loader through libadrenotools
   so Android's loader still provides the swapchain. Nothing in the
   runtime's loading changes.
3. The app retries with `--driver` when the device driver is
   refused, and persists the driver that worked (`files/gpu-driver`)
   so the next boot tries it first. A device above the floor is
   unchanged.
4. `TU_DEBUG=noubwc` on every device: the UBWC flag hint
   (`TPL1_DBG_ECO_CNTL1.TP_UBWC_FLAG_HINT`) must match across every
   driver on the device, and the app cannot read the firmware's
   setting. Uncompressed buffers do not depend on the hint; with
   Mesa's default, cross-driver reads corrupt (diamond black dots
   under SurfaceFlinger compositing). Opt back in per device where
   the firmware is known.

Measured on a Xiaomi 13 Ultra: Home Screen on GPU, scrolling
70–101 fps at 120 Hz, 0 dropped frames, 0 forced image reclaims.

Our analog: our Vulkan renderer refuses below-floor drivers with no
fallback, and treats calibrated timestamps as required where used.
Adopt the floor-gate shape: explicit floor check (shaderInt64 and
the layer/viewport output features), persisted driver selection,
calibrated timestamps optional with untimed fallback, and a Turnip
packaging path via libadrenotools for below-floor Adreno devices,
with `TU_DEBUG=noubwc` as the default. Adopted as
verify/turnip-fallback.

### Round 14 (2026-12-11): no-PAuth rewrite (#98), network egress (#96)

PR #98, no-PAuth CPUs. After the earlier PAC rewrite (#68), two
instruction kinds in the shared cache still trap on a CPU
without pointer authentication, and profiling a Pixel 6 boot
(Tensor G1, no PAuth) put most CPU time in signal delivery for
them: `braa x16, x17` in the cache's stub files 28.9% of all
CPU time, `xpaci` 7.3%, `rt_sigreturn` 17.9%. The stubs live in
executable mappings of their own with no Mach-O header (10,322
stubs in 36 files), so the image-walking rewrite never saw
them; each ends `ldr x16, [x17]; braa x16, x17`. `xpaci` was
left deliberately and sits on hot paths (`mov x17, x16; xpaci
x17; cmp` before tail calls; 39,087 sites in image instruction
sections). The fix applies only on a host without PAuth
(`AT_HWCAP` `HWCAP_PACA`, fwprep `Options.NoPauth`):

1. `rewriteStubs`: in an executable mapping holding no image,
   the exact pair `ldr x16, [x17]; braa x16, x17` becomes
   `ldr x16, [x17]; br x16`. Only the two instructions together
   are matched (64 fixed bits) because these mappings have no
   sections to tell code from data.
2. `xpaci Xd` in image instruction sections becomes a NOP.
   corecrypto is still skipped.
3. The signal-based emulation stays for caches prepared
   without the option and for code outside the cache.

Measured on Pixel 6: first boot to Home Screen 314 s -> 95 s,
later boots ~90 s -> ~22 s. v0.3 extends supported CPUs to
those without PAuth, RCpc, or JSCVT (LSE atomics still
required; Linux 5.10 suffices without PAuth).

Our audit: arm64e-pac signs authenticated fixups with the host
process's PAC keys and assumes PAuth is present. There is no
XPACI or stub-pair handling and no no-PAuth detection in the
crates; on a no-PAuth Android CPU, guest PAC instructions
trap into the slow path or fault. Adopted as
verify/nopauth-rewrite (stacked on verify/arm64e-pac): runtime
PAuth detection, XPACI->NOP inside image `__text`, exact-pair
stub rewrite in headerless executable mappings, probe on
synthetic images.

PR #96, guest networking (v0.3). Guest Internet sockets use
Android's network access under the app's permissions, enabled
by default for apps and daemons:

1. Socket readiness is delivered to multiple knotes on the
   same descriptor; a single NECP path is exposed to
   Network.framework.
2. A packaged DNS daemon answers Network.framework lookups
   through Android's IPv4 resolver (guest probe via the
   `net.idroid.resolve4` sysctl). The path model does not
   report network changes.
3. `listen`/`accept` bind the loopback interface only, so
   services the firmware listens for on every interface
   (lockdownd, remote pairing) are never exposed on the
   device network. Without listen, launchd spun on its socket
   jobs' unlistened sockets from boot.
4. IPv4 UDP `connectx` to port 443 returns `ENETUNREACH`, so
   WebKit Networking falls back from QUIC to TCP for HTTPS.

Our audit: the network-stack slice covers configd (lo0/en0,
InterfaceNamer) and SCNetworkInterfaceCopyAll; there is no
NECP surface, no DNS bridge, no guest socket egress, and no
loopback-only listen rule. Adopted in round 15 as verify/network-egress: guest socket
egress over host sockets, readiness fanned to every knote on
a descriptor, one NECP path, DNS answers through the host
resolver, loopback-only listen/accept, and IPv4 UDP
connectx to port 443 refused ENETUNREACH so HTTPS falls
back from QUIC to TCP. Probe: loopback listener unreachable
from a non-loopback address, two knotes on one socket both
wake, connectx UDP/443 refusal, DNS answer shape.

Round 16 update (2026-12-11): commits 14f511a (#204),
77df9aa (#202), 2b1d2ed (#237).

An SMC without keys (14f511a). Every device has the SMC's
keys endpoint and the firmware's daemons open it without
checking: libSMC matches "AppleSMC" and treats a failed
open as an error of each call, and PerfPowerServices walks
the keys by index (SMCGetKeyFromIndex) until the SMC
answers that the index is out of range, so without the
service it never stops. The fix publishes an endpoint with
no keys:

1. `AppleSMCKeysEndpoint` hangs below IOResources in the
   IOService plane (the device tree's "smc" node is in
   IODeviceTree's alone), class chain
   AppleSMCKeysEndpoint > AppleSMC > IOService >
   IORegistryEntry > OSObject, IOUserClientClass
   AppleSMCClient. Publishing is skipped when a node
   already conforms to AppleSMC.
2. AppleSMCClient selectors: 0 open, 1 close, 2 a command
   in libSMC's parameter block (0xa8 bytes: the SMC result
   at 0x28, the command at 0x2a, its index at 0x2c).
   GetKeyFromIndex (command 8) answers
   kSMCKeyIndexRangeError (0xb8), so the index walk ends at
   once; every other command names a key the endpoint does
   not have and answers kSMCKeyNotFound (0x84). A selector
   above 2 is kIOReturnUnsupported; a block shorter than
   0xa8 (in or out) is kIOReturnBadArgument; the reply is
   the full block whatever room the caller gave.

Our audit: darwin-kernel iokit.rs publishes IONetworkStack
under IOResources with the same shape (round 7), but no
AppleSMC service and no SMC client command surface exist
in the crates, so a guest power/SMC client hits the same
never-stops walk. Adopted as verify/smc-endpoint: publish
the endpoint at boot beside the network stack, answer
selector 2 with the result codes above, probe that an
index walk terminates at the first index and that keyed
commands answer not-found.

Core Animation's asynchronous layers on the CPU (77df9aa).
Drawn on the CPU, going Home from an app can abort
backboardd ("found != slist->end()", push_surface under
CA::OGL::AsynchronousNode::retain_surface) and SpringBoard
starts again. It depends on timing: a phone whose shared
cache traps on few PAC instructions aborts every time, the
same phone kept busy does not. Without Core Animation's
asynchronous layers the path is not taken, so when no GPU
host started, the guest environment carries
CA_DISABLE_ASYNCHRONOUS=1. The variable is a guest env, not
given to programs a run leaves out, and a later guest env
of the same name replaces it, so a user override wins.

Our audit: verify/turnip-fallback owns the
EffectiveDriver::CpuFallback verdict for below-floor
devices, but CA_DISABLE_ASYNCHRONOUS appears nowhere in
the crates and no guest environment is keyed to the CPU
verdict. Adopted as verify/ca-cpu-async-off (stacked on
verify/turnip-fallback): the guest env carries
CA_DISABLE_ASYNCHRONOUS=1 exactly when the effective
driver is CpuFallback, an explicit same-name override
wins, probe both states.

Probe the PAC key-control prctl (2b1d2ed). Turning PAuth
keys off needs PR_PAC_SET_ENABLED_KEYS (Linux 5.13), but
Android 5.10 GKI kernels backport it, so a version gate
refuses devices that work. The fix probes instead: prctl
60 with no keys selected changes no state and succeeds
where the prctl exists. PAuth presence is tri-state now:
where the CPU features cannot be read it is unknown, not
assumed. A failed probe with unknown PAuth falls back to
the version check, because a non-PAuth 5.13 kernel fails
the probe with EINVAL too; a known-PAuth CPU with no
prctl is a real failure. The kernel-side fatal message
names the backport as an alternative.

Our audit: no kernel-version gate exists in the crates.
host_has_pauth reads AT_HWCAP (verify/nopauth-rewrite),
and a process whose PAC keys are disabled already counts
as consistent there, since signing and authentication are
then both NOPs. No adoption; the recorded principle for
any future kernel-feature gate is to probe the capability
and never version-check it.

## Round 17 update (2026-12-11): immersive mode and side gesture exclusions

Commit b70ce2a (#164), GPL-3.0, oracle only. Two host-side
behaviors a guest window needs on Android.

Immersive mode, hardened. On API 30+ both system bars hide
with BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE, so an edge swipe
reveals transient bars instead of leaving fullscreen. An
insets listener watches for bars that stay visible: when
status or navigation bars are visible, the IME is not, the
window has focus, and the activity is not in multi-window,
it posts a rehide 2000 ms out; the rehide rechecks the same
conditions when it fires, so a transient peek that already
ended and a keyboard that opened in the meantime are not
fought. The listener removes the pending rehide whenever
the conditions stop holding. Pre-30 uses the legacy sticky
immersive flag set. Immersive reapplies on resume and on
window-focus gain; pending rehides drop on pause and focus
loss. The window draws into the display cutout:
LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS on API 30+,
SHORT_EDGES on 28-29, so the guest status bar renders
edge-to-edge around the camera.

Side gesture exclusions. Android's system Back gesture
starts at the left and right screen edges, exactly where
iOS puts its own edge gestures. While iOS is showing, the
panel excludes the middle 200 dp of each side edge (the
per-edge vertical cap Android enforces) at 48 dp wide via
setSystemGestureExclusionRects. The rects refresh on
layout, draw, power, connection, and ready changes, are
deduped by (width, height, density), and marshal to the
main thread with a queued flag so off-thread callers post
at most one refresh. While iOS is unavailable (boot,
sleep, disconnect) the exclusions clear, so Android Back
still exits the task; the guest only owns the edges while
it is actually on screen.

Our audit: MainActivity hides only the status bar in guest
frame mode. The navigation bar stays visible over the
guest window, there is no transient-bars behavior, no
rehide listener, no cutout mode, and no
setSystemGestureExclusionRects call anywhere in the
launcher, so an Android side Back swipe steals the start
of every guest edge gesture. Adopted as
verify/gesture-exclusion: exclusion rects keyed to guest
frame visibility (set while a guest window shows, cleared
otherwise), both bars hidden with transient behavior and
the delayed, rechecked rehide, cutout mode set once.
The rect computation lands as a pure function so the
200 dp cap, centering, density scaling, and clear-on-hide
cases carry a JVM probe; the immersive wiring itself is
device-verified only.

## Round 18 update (2026-12-11): lossless IOSurface refusal, multi-attachment blending, panel release, wake fan-out

### Refuse every Apple lossless IOSurface format (#155, 4842dcc)

A lossless IOSurface format ('&w3r', '&b38', '&RhA' and the
rest of the family) is a compressed format. Nothing in the
runtime compresses or decompresses it, so an allocation
that succeeds leaves its tiles blank. WebKit asks for two
of them and retries with a linear surface when refused.
SBRendererService asks for a third ('&RhA', 16-bit float
RGBA); the allocation succeeded there, the texture built
over the surface was then refused for its geometry, and
the renderer went nowhere. The fix refuses the whole
lossless family at allocation, so every caller takes the
linear retry at the point where it can still choose.

Our audit: darwin-kernel `iokit.rs` carries the IOSurface
alignment helpers ({63, 63} masks, 64-byte aligned strides
and offsets) but no allocation surface and no format
classification. Nothing refuses a lossless format and
nothing allocates a linear one, so the first guest that
allocates a surface has no surface to retry from.

Adopted: verify/iosurface-lossless slice — an allocation
core that classifies formats, refuses the lossless family
with a typed error at allocation time, and allocates
linear formats with the aligned geometry the existing
helpers compute. Probe: every lossless family member
refused, linear allocation strides/offsets 64-byte
aligned, unknown formats refused typed rather than
allocated blank.

### Multi-attachment blending ignores the dual-source report (#154, 6a92751)

A driver may report dual-source blending for several
attachments (Mali-G715: maxFragmentDualSrcAttachments = 8)
and still crash compiling Core Animation's
[BGR10_XR, RGBA16Float, R32Float] passes. The BGR10_XR
blend takes the first-alpha path whenever the pipeline has
more than one color attachment; its factors are exact
without a second output. A single attachment keeps
dual-source blending. Capability reports describe what the
driver claims, not what its compiler survives.

Our round13 `validate_blend13` takes a reported
`dual_source_supported` bool at face value. Folded into
metal-depth expectations: blend planning for the XR path
keys on attachment count — first-alpha factors when more
than one color attachment is present, dual-source only
for a single attachment — with a probe that the
first-alpha factors reproduce the dual-source result.

### Panel release gates display-image reuse (#149, 4dd9653)

A display image is not reused until the panel releases
it. Early surface reuse is matched to the draw that read
the surface by control-ring sequence number: the notice
fires at scheduling for GPU-ordered writes and at
successful completion for other sources, a timed-out
waiter is removed before a late notice can be accepted,
and panel release stays independent of ordinary vblank
completion. A command retired as NotRun leaves the notice
pending, so a retry of the same source still completes
the handshake. Measured there: 62 of 62 early releases
matched a notice, 60 stale notices discarded while a
different present waited.

Our damage-present path has completion-before-reuse for
its own copies but no panel-release input. Folded into
damage-present/surface-repaint expectations for the
Android surface wiring stage: sequence-matched release,
stale-notice discard, NotRun preserves the notice.

### Wake fan-out is per waiter class (#110, 21965d8)

One shared condition variable notified on every IPC call
(~850/s while scrolling) woke every idle WaitCompletions
thread on each frame; the woken threads contended on the
host lock and polled peer_gone while holding it. The fix
splits the variable per waiter class (per-client wakes,
replies, queues, events), notifies a class only when its
predicate advanced, and checks peer_gone only on timeout
after unlocking. Measured −19–21% sys CPU and SubmitBatch
latency ~145 µs to ~90 µs.

Our condition variables are per-job (`JobDone`) and
per-object (`DarwinCondvar`), and the multiproc XPC path
is socketpair-based; there is no shared-CV fan-out to
split. The principle is recorded for any future host wake
path: notify the waiter class whose predicate changed,
never all classes, and never poll a peer while holding
the lock the waiters need.

### Framebuffer fetch prefers the attachment shadow (#85, 7f3a2b1)

Rounded-corner artifacts on the subpass path come from
in-place framebuffer fetches. The fix prefers the
existing attachment shadow for fetches when the target
can be sampled, retains the in-place path only for
targets that cannot use a shadow, and keeps split
framebuffer fetches in place. Folded into metal-depth
expectations alongside the round 5 XR10 notes.

`pwritev` forwarding (#220, d3cdbfc) needs no adoption:
darwin-kernel round4 already implements pwritev
(syscall 541) with a round-trip probe.

## Round 19 update (2026-12-11): Mali optional floor, XNU ABI tests

Sources: iDroid commits 905be2f (#163) and dfff333 (#262),
checked 2026-12-11. GPL-3.0, oracle only: semantics and
architecture, no code copied.

### Five Vulkan features are optional, not floor (#163, 905be2f)

ARM Mali-G715 and Mali-G2 Ultra NX lack five features the
metal2vulkan runtime floor required, so devices were
rejected at creation. The features are now optional:
`robustImageAccess2`, `shaderClipDistance`,
`shaderTessellationAndGeometryPointSize`, `multiViewport`,
`vertexPipelineStoresAndAtomics`. A pipeline or draw that
actually relies on an absent feature is refused per
pipeline/draw. `VK_EXT_robustness2::nullDescriptor` stays
required. Two companion rules in the same change:

- With `VK_EXT_rasterization_order_attachment_access`
  active, per-draw in-pass barriers beyond the
  load-to-first-read barrier are redundant and skipped.
  State is one flag (`in_place_first_pending`), reset on
  pass begin and on `interrupt()`.
- The Adreno 840 FlexRender two-subpass own-inputs
  workaround applies only under the
  `QUALCOMM_PROPRIETARY` driver id. A vendor workaround
  keyed to anything looser (device name, vendor id alone)
  runs on drivers that never had the defect.

Our floor (`crates/metal-compat/src/driver_floor.rs`)
requires four features and sends a device missing any of
them to CPU fallback. There is no optional tier and no
per-pipeline refusal. Adopted as
`verify/mali-optional-floor`: required/optional tiers in
`DriverFeatures` and `FloorEvaluation`, typed refusal at
pipeline creation when the pipeline needs an absent
optional feature, `nullDescriptor` required, first-read
barrier skip under rasterization-order attachment access,
and driver-id scoping for vendor workarounds.

### ABI tests: same programs on XNU and under the kernel (#262, dfff333)

`tests/abi` holds programs that assert nothing. Each
records what the kernel answered, one line per
observation. The same source runs on a Mac's XNU (records
kept in `tests/abi/expected`) and under ikernel; the
records must match. Intended differences live in
`deviations.txt` with reasons, and the list is checked
both ways: a deviation naming a test that is not there
fails the run, and a test that exits non-zero fails both
comparisons whatever it recorded. A re-record replaces a
kept record only with a whole one.

XNU answers the first tests pinned (macOS 27.2.1, arm64):

- Port sets: `mps_pset` reports membership, not a count.
  Inserting a member twice returns `KERN_ALREADY_IN_SET`;
  inserting into a name that is not a set returns
  `KERN_INVALID_RIGHT`.
- Dead names: a name whose port died with a dead-name
  request queued receives the notification's reference
  even when the notification's own port died first.
  Requesting a dead-name notification on a name that is
  already dead returns `KERN_INVALID_ARGUMENT`; only a
  send-possible request is answered at once. Taking a
  dead-name request back from a dead name is not an
  error.
- Semaphores: `semaphore_create` refuses a negative
  value and an unknown policy with
  `KERN_INVALID_ARGUMENT`. Signalling or waiting a name
  that holds no semaphore is classified by what the name
  holds: nothing or a dead name is `KERN_INVALID_NAME`,
  a receive right alone or a port set is
  `KERN_INVALID_RIGHT`, a send right to something else
  is `KERN_INVALID_CAPABILITY`.
- `mincore` refuses no address. A page with nothing
  mapped reads `0x80`; each page of a range is judged
  against the address space by itself, so a range that
  starts inside and ends past it still reports the
  mapped pages. The result vector is written as a
  copyout: an absent or unwritable vector is `EFAULT`
  for the caller, never a fault of the kernel. A range
  whose end wraps, by length or by page rounding, is
  `EINVAL`; zero length is not an error.
- `getattrlist` packs a volume's attributes in XNU's
  order, which is not the order of their bits. A name is
  placed against a fixed attribute by the position of
  the reference to its own string.
- `MACH_SEND_INVALID_RIGHT` is `0x1000000a`;
  `0x10000007` is `MACH_SEND_INTERRUPTED`.

Our state against this list: guest-memory and
darwin-kernel `mincore` fail the whole call on an
unmapped page and reject zero length;
`mach_ports::insert_member` removes the port from its
current set and re-adds it instead of returning
`ALREADY_IN_SET`; `DarwinSemaphore::new` takes `u32`, so
a negative create value and an unknown policy have no
representation and no refusal; no
`MACH_SEND_INVALID_RIGHT` constant exists in the crates.
Adopted as `verify/abi-xnu-semantics`, including the
probe discipline: observations recorded per case, a
deviations list checked both ways.

## Round 20 update (2026-12-11): RGBA16F IOSurface scanout

Source: iDroid commit 530e5e5 (#224, GPL-3.0; semantics
only, no code copied).

Panel scanout accepts RGBA16F IOSurfaces. The RGhA fourcc
with eight-byte pixels is recognized when selecting a
framebuffer; half-float rows convert to opaque RGBA8 for
the panel link while the BGRA8 path is retained. Front
buffers are validated before scanout: non-planar
1x1-element surfaces whose bytes_per_row covers
width * bpp and whose final visible row fits within
alloc_size, computed with overflow-safe arithmetic.
RGBA16F pixels are copied via memcpy in scan() to avoid
unaligned __fp16 loads.

Our audit: iosurface_allocate (verify/iosurface-lossless)
allocates BGRA/RGBA/420v/x420 only, so RGhA hits the
UnknownFormat refusal and a wide-gamut/EDR guest surface
(kCAContentsFormatRGBA16Float is in our registry) cannot
allocate. The damage-present canvas is RGBA8 with no
half-float conversion and no front-buffer row validation.
Adopted as verify/iosurface-rgba16f, stacked on
verify/iosurface-lossless: RGhA allocation at 8 bpp,
front-buffer row-bounds validation, half-to-RGBA8 opaque
conversion for present, unaligned-safe reads.

## Round 21 update (2026-12-11): setattrlist, guest time zone, camera lifecycle

Source: tiann/iDroid commits 43c0b38 (#147), 12e1b91
(#287), 08f453e (#231). GPL-3.0, oracle only: semantics
and architecture, our own code.

### setattrlist / fsetattrlist / setattrlistat (#147)

XNU order (setattrlist_internal): the file is found and
held first, then the list is validated and the buffer
unpacked, the caller is authorized for all of it, and
only then is anything changed.

- Held file: a path's file is opened O_PATH, a
  descriptor's is duplicated; reads, authorization and
  changes go through that held descriptor, so a rename or
  an fd closed and reopened by another thread cannot
  redirect the change to a different file. A descriptor
  of a non-vnode (socket, pipe, kqueue) is EINVAL before
  the list is read; a bad descriptor is EBADF.
- Validation: bitmapcount must be 5. Settable masks:
  common 0x51C7FF00 (ATTR_CMN_SETMASK), volume common
  0x00006700, volume 0x80002000, file 0x20; dir and fork
  have none. Anything outside is EINVAL. Buffer over
  8192 bytes (ATTR_MAX_BUFFER) is ENOMEM. An empty request
  (no bits, or volume info only) succeeds without a
  buffer.
- Unpack: attributes in bit order, each rounded up to 4
  bytes; running past the buffer is EINVAL. Timespec
  nanoseconds out of range are carried into the seconds
  (XNU does; Linux would refuse, and UTIME_NOW/UTIME_OMIT
  must never collide with a guest value). Kept: owner,
  group, mode, flags, access and modification time.
  Validated then dropped (no host home, as XNU's
  vnode_setattr does on a filesystem without them):
  creation/change/backup/added time, Finder info, ACL
  (kauth_filesec must be whole: magic 0x012cc16d, count
  -1 = no ACL or <=128 entries of 24 bytes, reference
  length = whole length, offset never negative),
  protection class. ATTR_FILE_DEVTYPE is EINVAL (XNU
  refuses it too). Setting a volume name is ENOTSUP.
- Authorization (vnode_authattr), all before any change:
  times — owner any time; others only the current time
  (FSOPT_UTIMES_NULL, as libsystem marks utimes(NULL))
  and only on a file they may write, else EACCES. Mode —
  non-owner EACCES (not EPERM). Flags — SF_* (upper half)
  superuser only, else EPERM. Owner change superuser
  only; group change owner-to-own-group. Set-id: only the
  superuser sets setuid for another user or setgid for a
  group the caller is not in; an owner/group in the
  request without a mode strips both set-id bits.
  Immutable/append-only (UF/SF_IMMUTABLE, UF/SF_APPEND)
  blocks every other change unless the same call changes
  one of those flags. Unchanged values are dropped before
  authorization (setting the mode the file already has
  needs no rights).
- Restricted lookups: FSOPT_NOFOLLOW_ANY (0x800) and
  FSOPT_RESOLVE_BENEATH (0x1000) are refused ENOTSUP
  before any lookup. A guest path resolved to a host path
  is looked up again per operation, so the restriction
  cannot be held until the change; refusing beats
  answering as if it held. Ten recorded ABI deviations.
- Path copy-in: page-bounded reads (a string ending
  before an unmapped page reads whole), ENAMETOOLONG at
  MAXPATHLEN 1024. A trailing slash names a directory:
  links followed, non-directories ENOTDIR. A relative
  path from a non-directory dirfd is ENOTDIR before any
  ".." resolution.

Our audit: _setattrlist, _fsetattrlist and
_setattrlistat exist only as api-registry entries; no
guest dispatch and no darwin-kernel implementation
(getattrlistat exists in round6). Adopted as
verify/setattrlist-xnu: validate-unpack-authorize-apply
order, held-file race rule, nanosecond carry, set-id
strip, restricted-lookup typed refusal, probe in the
oracle expected-table shape (deviations checked both
ways).

### Guest time zone follows Android's (#287)

fwprep wrote /var/db/timezone/localtime -> UTC and
nothing changed it, so the guest clock was the phone's
minus its UTC offset. Fix: at every boot, point the link
at Android's zone the way Settings writes it
(/var/db/timezone/zoneinfo/ZONE, which tzinit keeps). A
zone the guest tzdata lacks, or a name that is not a
plain zone path, leaves the link as it is.

Our audit: NSTimeZone localTimeZone/systemTimeZone
return default_time_zone or "UTC"; locale
local_time_zone() is hard-coded UTC; resetSystemTimeZone
is a no-op; ZONES holds 7 zones. Adopted as
verify/local-timezone: system zone sourced from the host
(TZ, /etc/localtime, or the Android zone passed by the
bridge), plain-path validation with UTC fallback,
resetSystemTimeZone re-reads, system zone kept distinct
from the settable default zone.

### Camera capture lifecycle (#231), deferred

D27 guest camera on Android Camera2 (YUV negotiation
from the lens inventory; profile and provider
provisioned by fwprep — route not adoptable). Lifecycle
semantics recorded for our AVFoundation capture work:
stream state (control fd, properties, session
generation, pump lifecycle) under mutex/condvar;
stop_stream waits for the pump to exit with a
self-thread guard; control fd cleaned up on EOF so
streams restart cleanly; shutter writes use
MSG_DONTWAIT under lock (no fd-reuse race, no blocking,
no SIGPIPE); descriptors opened CLOEXEC; lens facing
carried in an immutable client handle; peers handled off
the accept loop with a 5 s handshake timeout; camera
release awaited briefly on close so quick stop/start
does not hit CAMERA_IN_USE; SO_PEERCRED validated before
writing the stream byte. Deferred until AVFoundation
capture is the active gap.

## Round 22 update (2026-12-11): Darwin 27 pipe2 + dup3

Source: tiann/iDroid commit c49ed00 (#301). GPL-3.0, oracle
only; semantics below, no code copied.

Darwin 27 added SYS_pipe2 (148) and SYS_dup3 (149) in
previously unused BSD syscall slots. Libraries built with the
iOS 27 SDK (libcurl 8.23.0-DEV is the observed case) call
pipe2(fds, O_CLOEXEC | O_NONBLOCK) during multi-handle wakeup
setup. ENOSYS there made curl_multi_init() fail with
CURLE_OUT_OF_MEMORY (27) before any network socket opened:
a missing syscall surfaces as a bogus allocation failure,
not as an obvious unsupported-call error.

Arm64 ABI, per the oracle:

- pipe2(fildes, flags): flags in a[1]; accepted bits are
  O_NONBLOCK, O_CLOEXEC, O_CLOFORK; unknown bits are EINVAL.
  The fd pair returns in x0/x1 like pipe(2); libsystem_kernel
  writes fildes[] in user space.
- dup3(from, to, flags): flags limited to O_CLOEXEC and
  O_CLOFORK; from == to is EINVAL (unlike dup2, which is a
  no-op there). Replacing a descriptor notifies kevent/net
  watchers of the old descriptor.

Our state: darwin-kernel implements pipe only; pipe2 and dup3
do not exist on origin/main. Adoption: verify/pipe2-dup3 —
syscall entries 148/149 with the flag validation above,
O_NONBLOCK/O_CLOEXEC applied to both ends atomically (no
window where a concurrent fork/exec sees a plain pipe),
dup3 close-on-replace semantics with watcher notification,
and a probe covering unknown-flag EINVAL, dup3 from==to
EINVAL, and a pipe2(O_CLOEXEC|O_NONBLOCK) wakeup-pair round
trip.

## Round 23 update (2026-12-11): two-way volume sync, framebuffer fetch test, refusal logging

Source: tiann/iDroid commits 6aa60bc (#291), 9861659 (#321),
b3ab055 (#146), 77408da (#229). GPL-3.0; oracle only —
behavior and architecture, our own code.

### The phone's volume follows iOS's, and iOS's follows the phone's

iOS's system volume is MediaExperience's
(com.apple.mediaexperience, 'Speaker~Speaker' ->
'Audio/Video'), not a HAL property: measured with a probe,
the audio server reads a control's class and never its
level, and the HUD's volume is where MediaExperience keeps
it. The speaker driver reads it twice a second, reports it
as volume records, and the app sets Android's media volume
to it — the keys stay iOS's, its HUD appears, and a player
that raises the volume can no longer be silenced by a
phone left at zero. The other direction: a change of
Android's media volume goes over the same records to the
driver, which sets iOS's own with MediaExperience's
AVSystemController; the preference file is mediaserverd's
to write, and setting it there does not stick. iOS's HUD,
the players and the phone then agree whichever side moved.

Link discipline from the review rounds:

- A client that connects is sent the guest's latest record,
  so a link that comes back does not wait for a change to
  learn iOS's volume.
- The volume device has no path check: a process is the
  speaker's server by what it opened (the audio device),
  and only it reports the volume. Capability, not path
  identity.
- A record that goes out clears a queued older one; a
  client that replaces another discards the queued report
  that was the other's.
- The socket lock is held through listen, so a process
  that waits finds the listener there; the first
  successful bind listens too.
- The volume device sets SO_NOSIGPIPE (a host that went
  is an EPIPE the write returns).
- The app applies iOS's volume when an output comes or
  goes (route change), not on a timer.

Our state: AVAudioSession outputVolume maps only to
AudioTrack gain (AudioOutput applies
nativeAudioVolumeMilli via track.setVolume). A guest at
1.0 with the phone's media volume at zero is silent, and
Android volume keys never reach the guest session, its
volume KVO, or MPVolumeView. Adoption:
verify/volume-sync — guest session volume drives
AudioManager STREAM_MUSIC (0..1 mapped to stream steps),
Android media-volume changes drive the guest session
volume back (with echo suppression so a guest-originated
set does not bounce), the current volume is applied at
start and reapplied on route change, and a probe covers
the mapping, the echo rule, and the initial sync.

### Translucent rounded-card framebuffer fetch

A regression test (metalfetch) for framebuffer fetch on a
translucent rounded card: single attachment, fetch the
seeded background at zero coverage, composite partial
coverage at the curved boundary, every pixel checked
against the CPU reference in BGRA8Unorm and RGBA16Float.
The identical test sources passed on a physical Adreno 710
through its packaged native payload; native Apple Metal
reference execution remains unverified there. This is the
probe shape for the round-18 rule: prefer the attachment
shadow for fetches when the target can be sampled, keep
in-place only for targets that cannot, split fetches stay
in place.

Our state: metal-compat has no framebuffer-fetch surface
(no input attachments, no shadow fetch path; the round-19
InPlaceAttachmentReadGate exists but no read path consults
it). Adoption: verify/framebuffer-fetch — a
shadow-attachment fetch path (attachment copied to a
sampled shadow before a fetching draw, refreshed per draw
so rasterization-order semantics hold), with the
rounded-card probe in BGRA8 and RGBA16F checked per pixel
against a CPU reference.

### Refusal logging without --log

A wallpaper, widget or folder icon can stay blank on the
GPU path with nothing in the default logs to say why. The
kernel now logs a refused IOSurface create (program, size
and format, why) at most 32 times a process; the GPU host
logs a refused render/compute pipeline (client, function)
at most 64 times a run. Review corrections: the pipeline
answer is decoded as the reflection it is and logged only
when its status is not OK (a transport error or an asker
that went away is not a device refusal); the
compressed-format fallback that WebKit retries as linear
gets its own quota of 4, apart from allocation failures,
and both counts restart in a forked, spawned or exec'd
process.

Folded into our iosurface-lossless and metal-depth
expectations: typed refusals stay, bounded refusal logging
is added with the separate linear-retry quota and the
non-OK-status-only rule. No separate slice.

## Round 24 update (2026-12-11): CNTPCT_EL0 emulation (#332), motion sensors (#205)

- Counter reads at EL0 (35aa1b3, #332): CNTPCT_EL0 is readable at EL0
  only where the host kernel enables it (CNTKCTL_EL1 PCTEN); Android
  leaves the physical counter off, so a guest `mrs x0, CNTPCT_EL0`
  takes SIGILL and dies (Genshin Impact 7.2.0 at startup). Both
  counters tick at the same rate: the physical counter answers with
  the host virtual counter, CNTFRQ_EL0 with the host rate. The check
  sits before the feature-flag early return — a host with JSCVT,
  PAuth and RCpc still traps these. Our runtime has no counter or
  SIGILL emulation; adopted as verify/cntpct-emulation (SIGILL decode
  of the two mrs forms, PC advance, chain non-counter SIGILL).
- Motion sensors (#205, 7e59fc3): accel/gyro/compass as HID event
  services (0xFF00 usages 3/9/0xA), device motion (usage 5),
  orientation (sensor page 0x8A). ReportInterval drives host sensor
  on/off; samples in iOS units as motion events 13/20/21. A HID queue
  takes no event before its client gives a notification port
  (empty-to-nonempty edge only). Per-service time floors so sensor
  samples cannot pull touch times forward. FastPath latest sample in
  shared memory, cleared when expired. Orientation usage =
  100 + UIDeviceOrientation with a timestamp child (stale samples are
  skipped). Deferred to a CoreMotion slice; HID queue and time-floor
  rules recorded for our IOKit surface.
- XML Info.plist (#336): refused as "no bundle identifier" when read
  binary-only. Our foundation plist parser already detects
  XML/binary/OpenStep; the transferable rule is surfacing the
  parser's own error instead of blaming app keys.

## Round 26 update (2026-12-11): small GPU floor for Mali-G78 (#346), disk size from statfs (#384)

- Small floor (4d6d72d, #346): a Mali-G78 (Pixel 6, driver
  v1.r54p3) misses metal2vulkan's floor by two items alone —
  `shaderOutputLayer` and 512-thread compute workgroups
  instead of 1024. The full floor stays for phone workloads
  (they blend into R32Float). A second, small floor
  (`M2V_SMALL_FLOOR`) drops those two items; workloads that
  never use layered rendering then draw on the GPU (watch
  apps: ClockFace at 32 command buffers/s with compute),
  while the window server — two-plane deep framebuffer with
  blends the translator refuses (TwoPlaneBlend) — stays on
  the CPU (`--gpu-not backboardd`). The decision is a pure
  function of the feature set (`floor::decide_under`): a
  Mali-G78-shaped device is over the small floor with layer
  output left off; 511 threads, or any other missing item,
  is under the small floor too. The GPU check tries the
  small floor and reports per device ("faces and apps drawn
  by the GPU, screen put together on the processor"), not a
  process-cached answer. Our `driver_floor.rs` is
  single-tier and `DriverFeatures` has no workgroup-size
  field, so a Mali-G78-class device falls to CPU for every
  draw. Adopted as verify/small-floor-gpu: workgroup
  invocations in the feature set, small floor without
  `shaderOutputLayer` at >=512, layered draws refused typed
  under the small floor, capability report distinguishing
  full / small / none.
- Disk size from statfs (a374cc2, #384): Settings computes
  used space as disk size minus statfs free space. A
  registry `disk0` fixed at 128 GB against a phone statfs
  reporting more free space produced negative used space
  (-135.66 GB of 138 GB). The registry's IOMedia sizes now
  come from statfs at load: total and free share one
  source. Our `GuestStatfs` geometry is fixed (1,000,000
  blocks x 4096) with free derived from registered file
  bytes only. Deferred: statfs-host-storage slice (host
  storage total/free as the single source, guest file
  accounting reconciled against it).

## Round 27 update (2026-12-11): dot-dot lookup (#399), zero time stamp (#407, deferred)

- Dot-dot lookup (64774fb, #399): XNU namei looks up "." and ".."
  in the directory, so "/dir/file/.." is ENOTDIR (prefix is a file)
  and "/missing/../dir" is ENOENT. Lexical walking resolved both to
  "/dir", skipping the components before them, for every path-based
  BSD syscall. Fix: lstat the prefix before taking "." or "..".
  Our gap: guest_libsystem host-path mapping collapses "." and pops
  ".." lexically (parts.pop()), and darwin-kernel normalize_path5
  does the same — a guest opening "/file/../x" or "/missing/../x"
  reaches the wrong target instead of ENOTDIR/ENOENT. Adopted as
  verify/dotdot-lookup: prefix checked before ./.. in guest path
  resolution, ENOTDIR/ENOENT classification, probe table. Note the
  symlink case falls out of prefix checking: ".." after a symlink
  resolves against the target's directory, not the lexical parent.
- Zero time stamp (5d6d429, #407, deferred): GetZeroTimeStamp
  advanced at most one period per call, so after a stall the HAL's
  sample-time/host-time pair lagged for as many calls as the stall
  was long and IO scheduled late. Fix computes the current period
  from the anchor directly, monotonic (10.5 periods after anchor:
  old answered period 1, now period 10 on the first call). Our gap:
  no CoreAudio device-clock / zero-timestamp surface exists
  (registry entries only; audio_output has no sample/host time
  pair). Deferred: zero-timestamp slice when the audio device
  clock lands (compute-from-anchor, never advance-one-per-call).

## Round 28 update (2026-12-11): mach clock rate, fork test, statfs

- Mach clock at the guest's rate (9dd2581, #447): every iPhone
  counter runs at 24 MHz, and Apple's audio libraries convert
  mach_absolute_time with a hardcoded 1/24000000 constant where
  other code asks mach_timebase_info. On a host counter at another
  rate (13 MHz on the device found) the two conversions disagree:
  the haptic synthesizer's "now" sat behind every event and none
  played. iDroid rewrites the 22 constant literals at cache map
  time (or gives the guest a 24 MHz clock outright, #158; the two
  must agree on commpage frequency). Our gap: guest_libsystem
  returns elapsed nanoseconds from MACH_ABSOLUTE_TIME and reports
  timebase 1/1, so guest code using the 24 MHz constant
  misconverts by 41.67x while timebase-based code is correct.
  Adopted as verify/mach-clock-24mhz: present a virtual 24 MHz
  counter (ticks = elapsed_ns x 24/1000) with timebase numer 125 /
  denom 3, monotonic, so both conversion styles agree. This also
  lands the consistent host-time source the deferred
  zero-timestamp slice (#407) needs.
- Fork test values (7c95c03, #438, folded): their fork test
  printed the children's answers but passed on "done" alone, so a
  fork sharing parent memory, a child failing its checks, or a
  failed exec all passed. Folded into probe expectations: process
  probes assert child values (exit statuses, parent value after
  child increment), never completion strings alone.
- statfs from host storage (a374cc2, #384, adopted from the round
  26 deferral): Settings computes used space as disk size minus
  statfs free space; a fixed 128 GB registry disk against a phone
  statfs with more free gave negative used space. Fix: one source
  for total and free. Our gap: guest_libsystem fill_statfs is
  fully fixed (1,000,000 blocks x 4096, free 500,000) and
  darwin-kernel GuestStatfs geometry is fixed with free from
  registered bytes only. Adopted as verify/statfs-host-storage:
  host statvfs of the guest data directory as the single source
  for total and free, free clamped to total, fixed-geometry
  fallback when host statvfs is unavailable.

## Round 29 update (2026-12-11)

- IOSurface cross-context import ordering (644d828, #435): WebKit
  submitted a render pass for a shared FP16 surface and the
  compositor sampled the imported view before the writer
  completed (first read ~77 ms early; page body black in 288/295
  frames). Fix: for a shader-read-only IOSurface import, snapshot
  writers already registered by other contexts and wait for those
  queue submissions before creating the view; release the surface
  lock before waiting; imports with no recorded external writer
  continue at once; wait bounded at 500 ms with a verbose timeout
  log; writes registered later are out of scope. Our gap: IOSurface
  allocation core exists but there is no cross-context writer
  registry and no import ordering. Adopted as
  verify/iosurface-import-order (stacked on
  verify/iosurface-rgba16f).
- Displayed-surface lifetime (1bf0f10, #434): a stalled block
  release can clear the currently displayed IOSurface before the
  Android window copies it (clear 0.088 ms after submission, no
  copy ack; an idle guest may send no replacement frame). Fix:
  remember the backing block of a known in-place surface while it
  is displayed; an unrelated block release leaves it in place;
  releases of its own block, unknown mappings and explicit
  teardown keep the old behavior. If the latest replacement
  present is refused, mark the mapping unknown so a stalled
  release can clear it; a late refusal for an older sequence
  leaves the newer mapping intact. Our gap: nothing keys a
  release to the displayed surface's backing identity. Adopted as
  verify/displayed-surface-lifetime (stacked on
  verify/surface-repaint).

## Round 30 update (2026-12-11)

- Mach eventlinks and task identity tokens (8878b0a, #491):
  every compressed sound is decoded by an AudioConverter in
  another process, and converter and client meet on an
  os_eventlink. mach_eventlink_create missing (MIG_BAD_ID) made
  os_eventlink_activate fail, so no AudioQueue could be made and
  nothing played; the converter's shared memory then needs
  task_create_identity_token. Semantics: create
  (MELC_OPTION_NO_COPYIN), destroy, associate, disassociate;
  traps mach_eventlink_signal (496), mach_eventlink_wait_until
  (497), mach_eventlink_signal_wait_until (498) with the
  firmware stub encoding (count in the low 56 bits of x0,
  kern_return_t in the high 8); when one end is destroyed or
  loses its last send right, both names stay valid and every
  call returns KERN_TERMINATED — ending them as dead names
  makes libdispatch's os_eventlink assert on KERN_INVALID_NAME.
  Plus task_create_identity_token and
  task_identity_token_get_task_port. Our gap: all six symbols
  are api-registry entries only. Adopted as
  verify/mach-eventlink.
- Haptics on the device motor (8c9e2b6, #448): the audio server
  renders taps as a waveform on an Actuator audio device
  (48 kHz, 1 channel); its haptic server waits for
  AHSFirmwareReadyNotifier in the IOKit registry. Android
  cannot play a waveform on a motor, so taps and vibrations
  are detected in the waveform and played through Vibrator:
  primitives when available, else per-strength predefined
  effects the motor natively supports, else a short
  amplitude-controlled pulse. Haptics start 3 s after Home is
  up so the charger found at boot is not taken for a fresh
  plug-in. Our gap: feedback generators return Void no-ops,
  CoreHaptics is registry-only, no Vibrator bridge. Adopted as
  verify/haptics (feedback-generator surface first: impact
  styles + intensity, selection tick, notification patterns,
  primitives -> predefined -> amplitude fallback ladder).
- Buffer handle cache identity (c273395, #483, folded):
  SurfaceFlinger caches a layer's buffers by buffer id; when
  the host resends the same AHardwareBuffer after a surface
  loss, destroying the old handle uncaches the id while the
  new handle is sent as already cached, so every frame in
  that buffer is lost. Fix: on a known id keep the held
  handle (update size only) and release the duplicate.
  Folded into present-wiring expectations: buffer identity,
  not handle identity, keys the cache.
- Ring/silent switch (0ebc138, #492, folded): backboardd
  reads the telephony HID device (usage page 0x0B, usage
  0x01) Ringer key 0x2E via IOHIDEventServiceUserClient
  copyEvent; without the device it keeps its silent default.
  Android Normal maps to ring, silent/vibrate to silent.
  Folded into audio expectations for when our HID surface
  lands.

## Round 31 update (2026-12-11)

GPL-3.0, oracle only. Commits 7aedff3 (#281), e86ae74
(#495), eb82e48 (#497), a229e02 (#511).

- Android back to Home (7aedff3, #281): back splits by
  origin. A completed back without a left-edge swipe
  (right-edge gesture or navigation button) sends a
  consumer Menu/Home press+release to the guest, returning
  to SpringBoard; the left-edge gesture keeps interactive
  back behavior; a back on an empty panel backgrounds the
  host. Our gap: MainActivity has one back callback that
  calls leaveApp() for every back, and leaveApp() only
  hides the runner view — no Home press reaches the guest,
  no resign-active/enter-background lifecycle fires, and
  guest navigation back is never delivered. Adopted as
  verify/back-home-lifecycle (back classification, Home
  lifecycle events with guest state preserved, foreground
  events on return).
- Special-file xattr EPERM (e86ae74, #495): Linux returns
  EPERM, not ENOTSUP, for user.* xattrs on sockets, FIFOs,
  symlinks and device nodes. Helpers behind setattrlist
  (ATTR_CMN_OWNERID/GRPID/FLAGS) and chflags/fchflags must
  ignore that EPERM only when the node is neither a
  regular file nor a directory; genuine EPERM on regular
  files still propagates, and ENOENT/EBADF are preserved.
  Our gap: chflags/fchflags return success without storing
  flags, stat carries no st_flags, setattrlist is
  registry-only, and fsetxattr keys storage by the
  caller-supplied path instead of the fd's own file.
  Folded into verify/setattrlist-xnu expectations:
  special-file success table, flag persistence readable
  via stat, fd-keyed xattrs.
- Vendor haptics tier (eb82e48, #497, deferred): above the
  Vibrator ladder, OPPO linear-motor clicks serve taps
  when the vendor feature is present, then RichTap gated
  on HE 1 support (engine >= 1.6 numeric, or a string
  version verified with HE 1). Vendor adapters serve taps
  only; sustained vibration stays on Android because the
  RichTap player can miss a stop sent before its worker
  starts, and the vendor player is released before a
  sustained effect so the motor returns to Android.
  Measured: RichTap tap 12 ms vs EFFECT_CLICK 15 ms;
  OPPO vendor click 2.0 vs 0.5 m/s^2. Lands after
  verify/haptics publishes and gets device proof.
- Relaxed diagnostic atomics (a229e02, #511, folded):
  a diagnostic-only lock-owner field stored with seq_cst
  puts a full fence on every acquisition on the hottest
  path; relaxed ordering suffices where nothing
  synchronizes on the value. Ours has no diagnostic owner
  atomic today; the rule binds future hot-path
  diagnostics: Relaxed, never SeqCst.

### Round 35 update (2026-12-11, #497 eb82e48)

Vendor haptics tier (GPL-3.0, oracle only). Android
primitives stay first; on motors without click/tick
primitives, OPPO's linear-motor clicks play when the vendor
feature is present, then RichTap; the public vibrator
handles taps when a vendor interface is unavailable or
rejects a call. RichTap selection checks HE 1 support
first: the reference interface reports an engine major
version and accepts HE 1 from 1.6; Xiaomi's MiHaptic player
reports a string version, verified with HE 1 on 2.0
(Xiaomi 14 Pro). Vendor adapters serve taps only: sustained
vibration uses Android's vibrator because the reference
RichTap player can miss a stop sent before its worker
starts, and the RichTap tap player is released before
switching to sustained vibration so the vendor service
gives the motor back. Measured there: 12 ms full-strength
RichTap tap vs 15 ms EFFECT_CLICK (Xiaomi 14 Pro); OPPO
vendor click 2.0 m/s² peak vs 0.5 for EFFECT_CLICK.

Our haptics (verify/haptics) drive the motor through
Android primitives/predefined effects only. The tier order
and the tap/sustain split are the transferable semantics.
Adoption: verify/haptics-vendor-tier.

## Round 43 update (2026-12-12): registry property bytes

Source: tiann/iDroid commit 2d2919d (#553), GPL-3.0, oracle
only — semantics below, no code copied.

`io_registry_entry_get_property_bytes` (registry MIG routine
2812) answers as XNU's `is_io_registry_entry_get_property_bytes`
does:

- A boolean property returns its bytes, `"Yes"` or `"No"` with
  the NUL terminator. It is not refused with
  `kIOReturnBadArgument`.
- A missing property returns `kIOReturnNoResources`
  (`0xe00002be`), not `kIOReturnNotFound`.
- A buffer smaller than the property copies nothing and
  returns `kIOReturnIPCError` (`0xe00002bf`). The property is
  never truncated into a success reply, so a caller can size
  its buffer from the failure instead of parsing a cut value.

Audit of ours: `IOService` properties in darwin-kernel
`iokit.rs` are `HashMap<String, String>` only. There are no
typed property values (boolean, data, number), no
property-bytes accessor, and no `kIOReturnNoResources` /
`kIOReturnIPCError` constants. A guest reading registry
properties by bytes — device identity, battery, platform
flags — has no surface to bind, and a boolean flag cannot be
represented at all.

Adopted: verify/iokit-property-bytes (typed property values
including bool and data beside the existing string
properties, a `get_property_bytes` accessor with the three
answers above; probe: bool Yes/No with NUL, missing returns
NoResources, short buffer returns IPCError with the buffer
untouched, exact fit copies).

## Round 44 update (2026-12-12): lazy compute pipelines, compile-pool fairness, Mali imports

Source: tiann/iDroid commits `78d374c` (#600), `e8610d0`
(#554/#617), `946a790` (#549). GPL-3.0, oracle only; semantics
below, no code copied.

### Defer compute pipeline creation to first dispatch

iOS daemons eagerly create thousands of compute pipeline
states at boot that they never dispatch. Creating the Vulkan
pipeline (`vkCreateShaderModule` + `vkCreateComputePipelines`)
for each one cost, measured on a Galaxy S25 FE, a jump from
55 MB to 1.42 GB RSS in 10 seconds and an `lmkd` kill of the
panel process. The fix: compute pipeline `finish()` is a
no-op on Android; the Vulkan pipeline compiles and caches
lazily at first dispatch (`prepare_dispatch`). Render
pipelines keep eager creation so UI draw paths are
unchanged. Peak RSS fell to 142 MB, settling at 37 MB idle,
with live camera preview working.

Audit of ours: `MTLComputePipelineState::new` compiles
MSL to SPIR-V eagerly at creation, so a never-dispatched
state pays full compile cost; and `dispatch_compute`
recreates the shader module and `VkPipeline` on every
dispatch, so a dispatched state pays creation repeatedly
instead of once. Both halves are the same missing cache:
compile on first dispatch, keep the result keyed by state
and function-constant set.

Adopted: verify/lazy-compute-pipeline (defer compile to
first dispatch, cache per state + constants, probe counts
compiles: creating states compiles nothing, first dispatch
compiles once, repeat dispatch compiles zero).

### One process's compiles leave a thread to the others

Pipeline compiles run on a shared pool of four threads. One
process could hold all four with slow kernels; every other
process, including the display owner, then waits for a
thread — measured as a 46-second freeze with the home
screen shown but still. The rule: one process's pipelines
and pre-passes hold at most pool-1 threads; the last thread
is left to the others, display owner included. Library
makes are exempt: they do not go through the driver
compiler, and another process's pipeline may be waiting on
its thread for one. Known limit: two processes with slow
kernels can still fill the pool between them, and a lone
process compiles on pool-1 threads, so its burst is slower.

Audit of ours: there is no compile pool. Pipeline compiles
run synchronously on the calling guest thread, so one slow
compile stalls that guest outright and concurrent helpers
have no fairness bound at all.

Adopted: verify/compile-pool-fairness (bounded compile
pool, per-owner cap of pool-1, library-make exemption;
probe: one owner saturating the pool still leaves a thread
that completes another owner's job).

### Mali non-coherent host-pointer imports (deferred)

On Mali, `vkGetMemoryHostPointerPropertiesEXT` offers only a
non-coherent host-visible type for cross-process memfd
mappings; requiring `HOST_COHERENT` refused every import
and forced a CPU-copied fallback (3x RAM, megabyte diffs per
commit). The fallback rule: prefer coherent; accept
non-coherent only on aarch64 Android (PIPT caches make
maintenance to point of coherency cover every alias), ARM
proprietary driver, coherence tracking already active, and
`vkMapMemory` returning the exact caller pointer in place —
otherwise refuse. Escaped imports are declared at commit so
submission flush and completion invalidate cover them with
no CPU copy. Measured on Pixel 9a (Mali-G715): rendered
swaps +34%, peak fps 27.8 to 41.9.

Our shared-coherence-ranges work is the tracking half of
this. The import half waits until the on-device GPU run
reaches Mali; recorded here so the gate conditions are not
rediscovered from scratch.

## Round 45 update (2026-12-12): copy sync reaches, announced writes

Source: tiann/iDroid commit 6a2ebed (#745). GPL-3.0, oracle
only; semantics below, no code copied.

A copy of guest memory syncs only the bytes its uses reach.
A buffer bound to a shader slot, an index, indirect or
tessellation-factor buffer, a visibility result buffer, a
synchronize, and a texture over a buffer previously reached
every byte of their copy, so each commit compared the whole
copy 4 KiB at a time. They now reach the buffer's own bytes,
as Metal's bounds have it, and up to 64 ranges per copy stay
apart (16 before). Commit scan during a Home Screen drag:
about 4 ms to 1.4 ms. A texture of a two-plane format (YCbCr
or RGB10A8_2P_XR10) still syncs the whole copy: its image
reads a plane its own byte range does not name.

A texture over a Shared block copies in once after an
announced host write, not at every submission that uses it.
Host writes to a Shared block can be announced
(announce_host_writes / host_writes_done); the texture
copies in after a write changed its bytes, as over an
exported block. Unannounced writes keep the old behavior:
the device test counts 4 copies in over four reads
unannounced, and 1, 1, 1, 0 over an announced block after a
write, another write, a GPU fill, and no write. Each sync of
a guest-pages copy announces its own writes, and a buffer's
initial copy-in is announced too.

Audit of ours: metal-compat has no used-range sync tracking
and no host-write announcement; the round 39
shared-coherence-ranges tracker is still unmerged, and
textures are host-model with storage-mode refusals only.

Adopted: verify/buffer-sync-ranges (per-copy used ranges
capped at 64, two-plane whole-copy rule, texture-over-shared
copy-in gated on announced writes; probe counts synced bytes
and copy-ins for announced vs unannounced writes).

## Round 46 update (2026-12-12): coherent tile-image framebuffer fetch

`40abc64` (#663): coherent in-place color reads via
VK_EXT_shader_tile_image. On dynamic-rendering GPUs with
VK_EXT_attachment_feedback_loop_layout plus coherent tile
image (PowerVR D-Series, Pixel 10), `[[color(n)]]`
framebuffer fetches lower to TileImageEXT /
OpColorAttachmentReadEXT on-chip instead of ending dynamic
rendering with a per-draw global memory barrier. The tile
path enables only when both shaderTileImageColorReadAccess
and shaderTileImageCoherentReadAccelerated report; ordinary
own-pixel texture reads stay off it; two-plane XR10
alpha-plane reads are included where attached. Measured:
metalfetch 62.1 -> 21.3 ms (2.92x), overlapping triangles
36,864/65,536 -> 0 wrong pixels. GPL-3.0, oracle only.

Audit of ours (dedupe against rounds 23 and 35, verified in
code on verify/tile-image-fetch `c16db74`): the core is
already adopted. `plan_fetch` in
crates/metal-compat/src/framebuffer_fetch.rs picks
FetchPlan::TileImage only with VK_EXT_shader_tile_image +
colorReadAccess + coherentReadAccelerated, single-plane,
`[[color(0)]]`, SPIR-V TileImageEXT +
OpColorAttachmentReadEXT in-pass with no copy or barrier;
the shadow attachment path covers the rest. Ordinary
own-pixel texture reads are excluded exactly as iDroid has
it: `ordinary_texture_read` returns FetchPlan::NoFetch
before either lowering, with tests. Two round-46 specifics
do not transfer yet, for named reasons:

- VK_EXT_attachment_feedback_loop_layout is a
  dynamic-rendering layout; our Vulkan renderer uses
  classic render passes throughout (cmd_begin_render_pass,
  COLOR_ATTACHMENT_OPTIMAL), so the layout has no
  application point until a dynamic-rendering path exists.
  Recorded for that migration, not built as dead code.
- Two-plane XR10 alpha-plane reads: metal-compat has no
  XR10/RGB10 format, and multi-plane fetch refuses typed
  (FetchError::MultiPlaneAttachmentUnsupported, probe
  asserted). Serving the alpha plane rides with XR10 format
  support if a guest app needs it.

No new slice: covered, with the two deferrals above named.

## Round 47 update (2026-12-12)

Source: tiann/iDroid commits fe1fea6 (#508) and 73fa808
(#466), read at the primary source. GPL-3.0, oracle only:
semantics below, our own code.

### Jetsam shedding under host memory pressure

iOS answers pressure by killing low-priority processes
(memorystatus/jetsam). Without it, guest processes accumulate
until Android's LMK kills the whole host app with every guest
process inside it (measured there: 136 guest processes,
0.7 GB available, panel SIGKILLed).

Semantics worth matching:

- The guest-visible memorystatus level tracks host available
  memory as an available percentage 0..100, falling as
  pressure rises (`kern.memorystatus_level`,
  `memorystatus_get_level`). A constant level lies to guests
  that cache-trim on it.
- The level is shared state read live by every guest process,
  not a value copied at fork.
- Shedding is tiered: on-demand extension processes
  (`.appex`) first below 12% available; other non-core system
  daemons only below 6%. Core daemons are never shed.
  Foreground apps are never in the severe tier: severe is
  limited to system-daemon executable paths, no `.app/`.
- Shed extensions restart on demand, so a per-path respawn
  cooldown (20 s) prevents churn; cooldown entries are
  recorded only after a successful kill, storage is sized
  past the worst burst (512 slots), and the per-tick kill
  budget doubles under severe pressure.
- The once-a-second sampling throttle claims its second only
  when actually taking the look; stamping on every poll lets
  process churn defer the check indefinitely, exactly when
  shedding matters.
- Core-daemon matching uses the full executable basename.
  `comm` truncates at 16 bytes and long-named core daemons
  silently miss the exemption.

Our state at audit (a91b997): coalition jetsam ordering and
diagnostics candidates exist; no memorystatus level, no
shedding policy. Adoption: verify/jetsam-shed.

### A signal ends a semaphore wait

XNU semaphore waits are abort-safe: a signal ends the wait
with `KERN_ABORTED`, and `__semwait_signal` reports `EINTR`.
That path carries `nanosleep` and pthread condition-variable
waits, which wait on a Mach semaphore. Treating an
interrupted host wait as a wake and re-sleeping makes
`nanosleep` uninterruptible and it never returns `EINTR` with
the remaining time. A destroyed semaphore maps
`KERN_TERMINATED` to `EINVAL`, distinct from interruption.

Rules: abort/destroy must not consume the semaphore count;
timeout, normal wake, interruption, and destruction are four
distinct typed outcomes end to end.

Our state at audit: `DarwinSemaphore` wait has no abort or
destroy outcome; `__semwait_signal` answers only
`ETIMEDOUT`/`EAGAIN`; `nanosleep` has no `EINTR`/remainder
answer. Adoption: verify/semwait-abort.

## Round 48 update (2026-12-12)

### Audit session propagation across posix_spawn

iDroid 7bd38b8 (#431, GPL-3.0, oracle only): the macOS boot
experiment needed `PSPA_AU_SESSION` (spawn attribute type 2)
carried across posix_spawn and the real session auid included
in Mach message audit trailers; without it XPC services reject
callers (iconservicesagent/Finder icons there). The same change
raised `executable_path=` buffers to 512 bytes for deep
.app/.xpc bundle paths.

Rules: a spawn attribute of type 2 sets the child's audit
session; the session auid stamps the audit token and trailer
of messages the process sends; an unset session stays
AU_DEFAUDITID-shaped rather than inventing an identity.

Our state at audit (632640b): audit_token_t and trailer
validation exist, getauid/setauid store a value, but no
PSPA_AU_SESSION spawn attribute, no session auid propagation
to spawned helpers, and no audit trailer stamping from a
session. Adoption: verify/audit-session.

## Round 49 update (2026-12-12)

### ADPF hint sessions and performance-core placement

iDroid e1cd913 (#513, GPL-3.0, oracle only): idle-to-active
stutter. After more than 50 ms idle, DVFS drops to its floor
and the first swipe frames pay the ramp, 20-33 ms first-frame
stalls measured. The fix is ADPF work-duration hint sessions
(Android 13+, dynamically resolved so the libraries still load
on Android 10+) on the display-link and GPU
service/submit/complete threads, explicitly excluding
shader-compile workers. The target comes from the requested
rate (120 Hz default), actual durations are reported back,
and the threads are pinned to performance clusters (inherited
mask intersected, never widened) at nice -8. Validated on
Exynos 2400e at 120 Hz; before/after numbers and Adreno
remain open there.

Rules: hint sessions cover frame-critical threads only,
compile workers stay out so a compile burst cannot claim the
frame budget; the API is resolved at runtime and absent API
falls back clean; placement intersects the inherited mask
with performance cores rather than overriding it.

Our state at audit (22ce741): no ADPF, no affinity or nice
placement for display/render threads. Adoption:
verify/adpf-hints.

### logicOp and dualSrcBlend leave the GPU floor

iDroid 965e64a (#770, GPL-3.0, oracle only): Mali-G720 and
Immortalis-G925 report neither logicOp nor dualSrcBlend, the
floor refused the device, and iOS fell back to CPU rendering.
Both features moved REQUIRED to OPTIONAL, still enabled where
reported. Without logicOp, Copy and NoOp still translate and
other logic ops are refused per pipeline; without
dualSrcBlend, Source1 blend factors are refused per pipeline.
Device proof on Dimensity 9400: 106-116 fps, 0 dropped, no
logicOp/dualSrcBlend refusal hit.

Rules: a feature only the rare pipeline needs never gates the
whole device; absence refuses the pipelines that use it,
typed, and everything else renders on the GPU.

Our state at audit: validate_blend13 knows the dual-source
refusal, but nothing classifies device features into floor
versus optional and vulkan.rs enables no feature set
explicitly, so a Mali device has no honest floor verdict or
per-pipeline refusal path. This composes with the floor model
already in the v0.145.0 merge (floor-table completeness,
small-floor tiers, device-import-gpu core floor): logicOp and
dualSrcBlend join as optional entries with per-pipeline typed
refusals. Adoption: verify/mali-feature-floor.
