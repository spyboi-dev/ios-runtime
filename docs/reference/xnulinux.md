# xnulinux (AFK-surf/xnulinux) — oracle notes

Checked 2026-12-10 at the primary repo: README, LICENSE, `docs/m2.md`,
`docs/smp.md`, `docs/production.md`, `gpu/xnu-cpu-metal/README.md` and its
Mesa/metal2vulkan patches. 6,216 stars, pushed 2026-12-10.

## What it is

XNU built from Apple's published sources, run as a loadable kernel module
(`xnu.ko`) inside a stock arm64 Linux kernel. The hosted XNU drives CPU and
MMU directly; macOS 27.2.1 boots to the desktop (loginwindow, WindowServer,
Finder, Safari) next to Linux processes, no hypervisor. Linux lends memory,
timers, files, network and GPU through `fki.ko` (foreign kernel interface).

## Licenses (mixed, per directory)

- `fki-ko/`, `linux/`, `scripts/`, `tools/`, `docs/`: GPL-2.0-only
- `xnu-ko/`, `xnu-patches/`, `kexts/`: APSL-2.0
- `gpu/xnu-cpu-metal/`: GPL-2.0-or-later (over metal2vulkan); its Mesa
  patches MIT, metal2vulkan patches GPL-2.0-or-later
- `gpu/xnu-drm/` protocol header and `darwin/`: MIT

Oracle only for this project: semantics and architecture, our own code.
Nothing copied.

## Route assessment for us

The route itself does not transfer: it needs `insmod` (root), a CMA carve-out
(`mem=`, 8 GiB reserved), 4K-page host kernel with FEAT_PAuth, and a macOS
system disk from Apple's installer. Our runtime is an unrooted Android app
running guest Mach-O code natively with HLE frameworks. What transfers is
the semantics below.

## Transferable semantics

### World switch and PAC (docs/m2.md)

- XNU and Linux share a CPU by swapping only what differs: `TPIDR_EL1`,
  PAC keys, TTBR/TCR. Linux keeps exception vectors; faults whose PC is in
  XNU text are forwarded with a synthesized `arm_saved_state`.
- PAC keys are swapped on every entry/exit; FKI functions that switch keys
  are built without `pac-ret`.
- Our analog: guest arm64e code runs under Android's PAC keys. Any host
  pointer we hand to guest code, and any guest pointer we call, must be
  stripped or signed for the key in force at the call site. See the gallivm
  patch below for the exact discipline.

### arm64e PAC discipline for JIT/host pointers (Mesa patch 0001, MIT)

`gpu/xnu-cpu-metal/patches/mesa/0001-arm64e-gallivm-jit-pac.patch`:

- Strip PAC (`__builtin_ptrauth_strip(ptr, 0)`) before embedding a host
  function pointer as a constant in generated code or registering it as a
  global mapping. A signed pointer baked in as an integer constant faults
  when the JIT'd code calls through it under a different key context.
- Sign unauthenticated (`__builtin_ptrauth_sign_unauthenticated(strip(code,0),0,0)`)
  a JIT-produced code pointer before converting it to a callable function
  pointer.
- Adopted as slice `verify/arm64e-pac`: probe our dyld-compat arm64e path
  and HLE trampolines for the same two rules (strip before embedding host
  callbacks; sign before indirect guest calls).

### SMP state rules (docs/smp.md)

- Per-CPU state found from `MPIDR_EL1`; load-time check that CPUs map to
  distinct slots.
- A per-CPU slot read before code that can block is read again after it:
  the thread can resume on another CPU. This is the rule that matters for
  our multi-process slice: any cached per-thread/per-CPU guest state
  (TLS base, current-task pointer, arena slot) must be re-read after a
  blocking Mach receive or host call, never trusted across it.
- Host-call channel: one request slot today; for N CPUs either a small
  slot table served in order or a mutex. The GPU bridge already opens one
  connection per process. Our Mach arena should use per-process slots,
  not a single global request slot.
- TLB: broadcast `TLBI ...IS` on own ASIDs needs no IPI; local TLB dropped
  at every world switch because ASIDs are unrelated across worlds. Our
  analog: after a guest process switch, drop cached translations keyed
  by guest VA.

### Byte channels with no polling (fki_chan.c)

Two character devices; each is a ring of bytes each way and nothing polls
either end — the side that waits is woken by the other. Directly relevant
to Mach port wakeups in the multiproc slice: blocked receivers sleep on a
futex/condvar keyed to the port, senders wake exactly the waiter; no
polling loop, no timeout scan.

### Metal findings (gpu/xnu-cpu-metal/README.md)

- A browser GPU process sandbox may allow writing no file except the
  system Metal cache's own, by name; no directory takes the shader cache.
  Their fix (metal2vulkan patch 0006): a device option `in_memory` — no
  directory, every lookup past the memo is a miss, nothing written, device
  creation does not fail for want of a directory. Our analog: guest apps
  in restrictive sandboxes (and our own on-device GPU run) need the same
  fallback — pipeline/shader cache in memory with an LRU cap, never a
  hard failure when the cache directory is unwritable.
- `targetDeviceArchitecture` must be an `MTLTargetDeviceArchitecture` or
  binary archives assert; device class must conform to `MTLDeviceSPI`.
  Recorded for our Metal device surface.
- metal2vulkan patch 0008 (pointer-cell slots at a stride): alias analysis
  gains a `Step { rem, step }` slot for accesses at constant-plus-runtime
  multiples of whole-pointer strides (array-of-structs member access), so
  loads read only the slots they can meet instead of the whole cell.
  Semantics for our AIR translation if argument-buffer lowering hits the
  same imprecision; deferred until our translator shows that cost.
- Patch 0003 (direct driver loading) and 0005 (loader already-loaded):
  load the Vulkan driver directly instead of through the loader's search
  when the loader is already in-process. Relevant to our on-device GPU
  run startup; fold into vulkancap probe expectations.

### Boot time reference

macOS 27.2.1 desktop in 31–48 s hosted vs 49 s in Apple Virtualization on
the same Mac. A hosted-kernel route is not inherently slower than a VM;
the cost is in device/host-call round trips, which is why their channel
and hostcall design avoids polling. Reference point only.

## Verdict

Real find. Route not adoptable (root, carve-out, macOS disk); semantics
adopted: arm64e PAC strip/sign discipline (new slice), per-CPU re-read
rule and no-poll wake channels (folded into multiproc expectations),
in-memory shader-cache fallback (folded into metal-depth/vulkancap
expectations).

## Round 11 update (2026-12-10): GPU bridge on 16 KB VM pages (#197)

With 16 KB VM pages over a 4 KB host granule, one VM page is four
host frames that need not be contiguous. Their alias pages are
page numbers above all memory standing for the four frames of one
VM page: the VM layer and IOKit see one physical page while pmap
maps each entry to its own frame.

The transferable principle is granule independence: guest page
size and host granule are separate values, and every host mapping
operation rounds to the host granule, never a hard-coded 4096.
Our runtime reports 16384 to guests consistently (`vm_page_size`,
`getpagesize`, sysctl), but guest-memory `PAGE_SIZE` is 0x1000
and `RealMapping` rounds host operations to it. On 16 KB-page
Android devices, `mprotect`/`munmap` at 4 KB boundaries fail
EINVAL, so the rounding constant is a launch failure on those
devices, not a detail.

Adopted: verify/host-page-granule slice — host granule from
`sysconf(_SC_PAGESIZE)` at runtime, granule-rounded
mmap/mprotect/munmap in RealMapping, guest-visible page size
unchanged at 16384, probe matrix over forced 4096 and 16384
granules.
