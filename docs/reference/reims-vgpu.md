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
