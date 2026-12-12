# reims-vgpu — surface repaint semantics (oracle)

Source: https://github.com/steelbrain/reims-vgpu, commits
`6a5c0d7` and `f4a6ae5` (2026-12-10). No license asserted
(GitHub NOASSERTION); oracle only — behavior and architecture,
our own code.

reims-vgpu is a virtual GPU for QEMU guests (macOS/iOS guests
among them). The guest scanout is drawn only where the host's
dirty log saw the guest write it. That optimization has a hole:
when the host window itself changes — resized, moved to a
screen of another scale, or uncovered — the pixels on screen
are gone or wrong even though the guest wrote nothing new, so
nothing redraws them. An installer or Recovery waiting for
input, or a still boot screen, stays blank or stale.

## The rule

The surface asks for a draw on show-type events only:

- A window told it shows (SHOWN, EXPOSED, RESTORED) repaints
  from the retained scanout. On X11 without a compositing
  manager, EXPOSED arrives with no preceding hide when a
  partly covered window is uncovered; the uncovered region
  must paint again even while the guest is idle.
- A resize and a new display scale each draw with no new
  guest frame.
- Focus, pointer, and key events never trigger a draw.
- A window hidden and shown again inside one event batch,
  whose hide the surface never saw, is drawn too: it lost its
  pixels the same way. The batch rule reads the batch's last
  show/hide event.

Nothing changes for the guest; the repaint is host-side,
from the retained frame.

## What it means for us

Our present path (verify/damage-present, verify/damage-tiles)
retains the frame and the canvas host-side, diffs tiles, and
skips the copy entirely for an unchanged frame. That skip is
correct only while the Android surface holding the previous
upload still exists. Android destroys and recreates surfaces
on rotation, resize, background/foreground cycles, and
multi-window changes. Wired naively, an unchanged guest frame
after a surface recreation uploads nothing and the window
stays blank until the guest happens to draw again.

Adopted as `verify/surface-repaint` (stacked on
verify/damage-tiles): surface lifecycle events become an
input to the present path. Created/resized/scale-changed/
exposed events force a full re-upload of the retained canvas
on the next present regardless of the tile diff, and bump
the damage epoch so a diff already hashing repairs in full.
Non-show events (focus, touch, key) never force one. The
probe presents an unchanged frame across a surface event and
requires a full copy, then an unchanged frame with no event
and requires no copy.

## Round 17 update (2026-12-11): timing mapping teardowns

Commit ac0dbbe, license NOASSERTION, oracle only. The
views' let-go worker unmaps a view's runs once its last
hold goes. On Linux that unmap walks a MiB at a time, each
step holding the process's lock on its mappings, which
every thread that maps or faults in a page waits on. A
large teardown can therefore stall work that never touched
the view. Their motivating evidence: on an RTX 3090 a
Private make of 175.8 ms and a pages view's import of
170.8 ms ended within 14 ms of each other, 38 ms after a
cached view of 0x22328000 bytes over 79,248 runs was let
go; the unmap is one candidate holder of both waits, and
nothing timed it.

The fix is measurement only. A boot's counts now carry the
teardown count, their total nanoseconds, the longest
teardown's nanoseconds, and that teardown's view bytes and
runs. The longest's three values are set together under
one hold of the counts, so a counts line never mixes two
teardowns; they are values of the longest event, not
counters, and fall when a longer teardown is of fewer
bytes. A teardown of 20 ms or more also writes one dated
debug line with its time, bytes, and runs, because the
counts line repeats at most once a minute and only a dated
line places a long unmap beside the makes and imports it
may have held up, to the millisecond. Teardowns run one at
a time on the worker, bounding those lines to 50 a second.
Nothing decides on the numbers; they exist so a stall
hypothesis can be checked instead of guessed.

Our audit: guest-memory unmaps inline on the calling guest
thread. RealMapping's drop and the unmap paths call munmap
directly, with no timing, no counts, and no longest
record. A guest mach_vm_deallocate of a large region, or
a surface teardown during present, stalls invisibly; our
launch and frame measurements cannot attribute the wait.
Adopted as verify/teardown-timing: host unmaps in
guest-memory are timed with the same discipline — count,
total nanoseconds, longest with its bytes and runs set
atomically, one dated line at 20 ms or more. The probe
drives a synthetic slow unmap and requires the counts to
carry it as the longest with its own bytes and runs, then
a shorter, larger unmap and requires the longest to stay.
Whether teardowns should also move off the guest thread
onto a worker is a later decision the numbers will inform.

## Round 20 update (2026-12-11): teardown hand-over naming

Source: reims-vgpu commit 52f7aaf (NOASSERTION; oracle
only).

A teardown of 20 ms or more now also names the thread
that handed the teardown over and the microseconds from
hand-over to begin, read where it is handed over on the
teardown's own clock. A platform-thread hand-over with a
near-zero wait puts the gap in the import release; the
worker's thread, or a long wait, puts it in the worker
queue (their case: a 115.6 ms teardown began 206 ms
after let-go). Same level, target, and 20 ms bound as
before, so at most 50 lines a second; nothing decides
on the numbers.

Folded into the round-17 teardown-timing slice
expectations: the >=20 ms line carries the hand-over
thread and the wait-to-begin. Diagnostic only, no
separate slice.

## Round 26 update (2026-12-11): teardown hand-over diagnostics (52f7aaf)

A long teardown's debug line now names the thread that
handed the teardown over and the microseconds from
hand-over to begin, on the teardown's own clock. The
platform thread with a near-zero wait puts the gap in the
release of the view's import; the worker thread (or a
wait near the full gap) puts it in the worker's queue —
a 206 ms gap before a 115.6 ms teardown was ambiguous
without this. Folded into surface-repaint/teardown
expectations: slow-release logs name the handing-over
thread and the queue wait, separating release cost from
queue cost.

## Round 32 update (2026-12-11): error-buffer GPU times on hardware (Q54, 9f3efc8)

Q54 measured buffers that protection options failed, on
three GPUs. On an M3 Max under macOS 27.0.1, a buffer a
blit from a Memoryless texture ends with InvalidResource
reports status Error with positive, ordered GPU times and
a span that is not zero, and the queue's next buffer
completes. What lands of such a buffer's other work is
undefined in Metal's documentation; the M3 Max kept it up
to the buffer's last event signal before the failing
encoder. The runtime runs every command but the refused
one; the host does not emulate the M3's partial
retention.

This corrects the round-13 translator expectation
(metal2vulkan drops an errored buffer's placed timestamps
and reports GPU times of 0) with hardware evidence: on
real hardware the errored buffer's times are measured and
positive. The zero-times behavior is a translator choice,
not a Metal semantic.

Our state: MTLCommandBuffer gpuStartTime/gpuEndTime are
registry entries with no timing surface in metal-compat
yet (round10 has the InvalidResource error shape and
completion). Folded into metal-depth expectations for when
command-buffer times land: an errored buffer reports
measured positive times with start before end, the next
buffer on the queue is unaffected, and partial-work
retention up to the last event signal is the hardware
shape — whether the host retains or discards the other
work is a documented host choice, not an accident. No
slice: fabricating times before a real timestamp surface
exists would prove nothing.

## Round 41 update (2026-12-12): managed-file ownership

Commits f2c720f, 68f9742, 71c6412 (NOASSERTION, oracle only).
Destructive file operations on managed paths must prove the
file is the tool's own:

- A merge renaming its copy over the managed image path is
  refused by name when the settings name a different image: a
  file at the managed path was then placed by hand and may be
  the user's.
- A removal or renewal refuses when either file's identity
  cannot be read; unknown identity never counts as "different
  files". same_file is true only where both identities are
  known and equal.
- Making a file writable before a rename happens only on the
  platform that needs it (Windows refuses renaming over a
  read-only file) and never through a link: a rename replaces
  the link, not its target, so the target's mode is untouched.

Audit of ours: app-environment Sandbox::new(root) builds the
sandbox tree under any caller-supplied root and Drop runs
remove_dir_all(root) unconditionally — a pre-existing directory
passed as root is destroyed on drop with no ownership proof
(in-tree only new_temp calls it today, but the public
constructor is exactly the persistent app-container shape).
Networking cache clear() remove_file's every entry in its
directory, not only the 16-hex .cache files it wrote.

Adopted: verify/managed-file-ownership (sandbox removes only a
root it created or marked as its own — pre-existing roots and
their foreign files survive drop; cache clear removes only
owned cache files; probe plants foreign files in both and
asserts they survive while owned cleanup still works).

## Round 43 update (2026-12-12): VBLANK count numbers grid ticks

Source: steelbrain/reims-vgpu commit b099545, license
NOASSERTION, oracle only — semantics below, no code copied.

A refresh whose thread the host held past a tick advances the
VBLANK count by every tick of the grid it passed, not by one,
and the VBLANK is stamped on the grid tick. The guest derives
the period as stamp gap over count gap, so advancing by one
after a stall makes the measured period longer than the
mode's and every animation clock built on it drifts. The
count numbers the grid's ticks: a dropped tick's count is
carried by the next VBLANK, and the count stands while an
unplugged display's refreshes wait for its wake and while the
device is quiesced for a save.

The test discipline transfers too: grid math and refresh
arithmetic tested apart both pass with a step of 1. The probe
must drive the hand-off itself — asked three and a half
periods late, one VBLANK whose count moved by 3, stamped on
the grid tick; asked on time, count moved by 1.

Audit of ours: `frame_pacer::link_fire_due` fires on wall
`now_ns` with no grid-tick index, `tick_display_links` passes
media-epoch elapsed as the guest timestamp, and
`CADisplayLink::tick` always advances frames and timestamp by
exactly one duration. A late fire therefore reports a late
timestamp and a frame count that understates elapsed
refreshes.

Adopted: verify/vblank-grid-ticks (grid tick index from the
pacer anchor and period; a late link fire advances the count
by the ticks passed and stamps the grid tick, an on-time fire
advances by one; probe drives the pacer/display-link hand-off
3.5 periods late and asserts count +3 with a grid stamp).
