# mldr (machoexeloader) — TLV descriptor reference notes

Checked 2026-12-11 at the primary repo. Oracle only: behavior and
architecture. No license is stated in the repo, so no code is
copied into this project; the semantics below are reimplemented
from the documented behavior.

[linzj/machoexeloader](https://github.com/linzj/machoexeloader),
Rust, zero external crates. `mldr` is a user-space mini-dyld for
arm64 macOS: it parses a Mach-O executable, maps segments,
recursively loads user dylibs, applies chained and classic
fixups, installs TLS descriptors, runs initializers, and jumps
to the entry point, without the kernel exec path or dyld
loading the target. Verification there diffs stdout and exit
code against native execution per target, including a full
execution of a 207 MB Bun/JSC arm64 binary (6 segments, 96,444
chained fixups, 142 TLV descriptors).

## TLV descriptor semantics

- **Descriptor layout.** The runtime layout of a
  `__DATA,__thread_vars` descriptor is
  `{thunk u64, key u32 @8, offset u32 @12, initRel i32 @16,
  blockSize u32 @20}`, where `initRel` is relative to
  `&desc[16]`. The loader fills key/offset/init/size in dyld's
  layout.
- **Thunk register contract.** The thunk is called with live
  values in registers the caller expects to survive: every
  register except x0, x16, x17 must be preserved, including x8
  and q0–q7. The thunk is therefore naked asm that
  saves/restores the full register set around the allocation
  call. A thunk that clobbers x8 or a vector register corrupts
  guest state in ways that surface far from the TLS access.
- **Per-thread blocks.** Each thread's TLS block is allocated
  through pthread key storage; blocks are allocated per thread
  and not freed (matching dyld's simplification there). Worker
  threads created with `pthread_create` get their own blocks;
  the single-thread and multi-thread cases are separate tests.
- **Initializers.** Modern binaries put 32-bit offsets in
  `__TEXT,__init_offsets` (`S_INIT_FUNC_OFFSETS`, relative to
  the mach header, including split segments such as
  `__TEXT.3`); classic binaries use `S_MOD_INIT_FUNC_POINTERS`.
  Both run in dependency-first, then load-command order, after
  all images are loaded and bound (rebases first, binds unified
  after every image is in).
- **Entry.** arm64 no longer links crt1; `LC_MAIN.entryoff`
  points directly at `main`, called as
  `entry(argc=x0, argv=x1, envp=x2, apple=x3)` on a stack sized
  by `LC_MAIN.stacksize`; the return value becomes the exit
  code.

Other measured points recorded there: a file mapping cannot be
created directly with PROT_EXEC even for ad-hoc-signed files
(EPERM); the working order is map r--/rw- first, then
mprotect to r-x. Weak binds resolve lazily. Symbol ordinals:
0=self, -1=main, -2=flat, -3=weak, positive=dependency index.
Out of scope there: arm64e system binaries, non-PIE executables,
ObjC class registration, dyld shared cache parsing (system
symbols are borrowed from the host process).

## Our audit (2026-12-11)

`crates/macho-parser` names the `S_THREAD_LOCAL_REGULAR`,
`S_THREAD_LOCAL_ZEROFILL`, `S_THREAD_LOCAL_VARIABLES`,
`S_THREAD_LOCAL_VARIABLE_POINTERS`, and
`S_THREAD_LOCAL_INIT_FUNCTION_POINTERS` section types, and
`__init_offsets` execution exists in the bridge. Nothing
installs TLV descriptors: no descriptor thunk, no per-thread
block allocation, no `__thread_vars` handling in the loader or
dyld-compat crates. Guest code with thread-local variables
(Swift and C++ both emit them) has no working path; the
descriptor's thunk field is never filled by us.

Adopted as `verify/tlv-descriptors`: descriptor installation
with the layout above, a full-register-preserving thunk
(x0/x16/x17 excepted), per-thread block allocation with
init-function execution once per thread, and a probe proving
thread-local values stay isolated across guest threads.

## Round 34 update (2026-12-11): image APIs and initializer discovery (e5b160e)

Oracle semantics from mldr's entry/image work, verified there
against native execution (a Bun/JSC AOT binary that validates
its own code ranges):

- The guest must see its own images: `__NSGetMachExecuteHeader`
  returns the guest main header, and `_dyld_get_image_*`
  enumerates guest-loaded images starting at index 0 (the
  guest main), with the host process's image 0 hidden.
  Exposing the host header makes the target inspect the
  loader's own Mach-O and fail at startup.
- `getsegbyname` / `getsectbyname` / `getsectdata` follow
  unslid libmacho semantics (addresses as recorded in the
  header, slide applied by the caller where the API says so).
- `LC_MAIN.entryoff` is validated against the executable
  segments relative to `header_vmaddr`, matching dyld; an
  entry offset outside an executable segment is refused, not
  called.
- Initializers are discovered by section **type**
  (`S_INIT_FUNC_OFFSETS`, `S_MOD_INIT_FUNC_POINTERS`) across
  all mapped readable segments in load-command order, not by
  section name within one segment. A split `__TEXT` …
  `__TEXT.6` image with `__init_offsets` in `__TEXT.3` ran
  0 of 7 initializers under name/segment-scoped scanning.
  `__init_offsets` entries are u32 offsets from the mach
  header address.
- Classic rebases write `*slot + slide` into the slot; writing
  the slot's own address is the caught bug shape.

Our audit: `_dyld_image_count`, `_dyld_get_image_{name,
header,vmaddr_slide,uuid}`, and `__NSGetMachExecuteHeader`
are implemented in `guest_libsystem.rs` over
`core.dyld_images`. Initializer collection in
`hle_dispatch.rs` matches section names (`__init_offsets`,
`__mod_init_func`) and bases offsets on the first `__TEXT`
segment's vmaddr. A renamed or type-only init section is
missed, and a split `__TEXT` whose header segment differs
from the first `__TEXT` vmaddr mis-bases every offset. No
`LC_MAIN.entryoff` executable-segment validation found.

Adopted as `verify/init-section-types`: type-based
initializer discovery across segments in load-command order,
mach-header base for `__init_offsets`, entryoff validation;
probe with a split-`__TEXT` synthetic image whose init
section is renamed, proving all initializers run in order.
