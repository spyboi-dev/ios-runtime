# OneiOS damage copy (oracle note)

Source: OneiOS commit 56553ee (akshaynexus/OneiOS), read as a
behavior/architecture oracle only; no code copied.

## What it does

The guest scanout buffer is imported once. After that, each
present transfers only the dirty geometry (damage rectangles)
instead of the full frame. Two safety rules ride along:

- Transfer completion is required before the buffer is reused
  or the guest flush is acknowledged. A buffer that might
  still be written by an in-flight transfer is never reused;
  the presenter stops rather than racing it.
- If the GPU damage path fails, presentation falls back to a
  CPU copy of the frame.

## Adoption in ios-runtime

Our present path rendered the window and letterbox-copied the
full frame into a fresh canvas on every present. The
damage-present slice keeps a retained frame and canvas:

- Damage is tracked from guest layer mutations (the
  QuartzCore bridge notes the mutated layer's frame; hierarchy
  changes and unresolvable layers note full-frame damage),
  unioned with a frame diff against the retained frame. The
  diff is the safety net that keeps the presented canvas
  byte-identical to a full-frame copy even when a mutation
  note misses a region.
- Rects coalesce (overlap/touch merge) before the blit; only
  damaged rects copy from the fresh frame into the retained
  frame and canvas.
- Completion-before-reuse: a present takes the pending damage
  at its start and clears it only after the blit completes;
  damage noted during a present stays pending for the next
  one. Uncertain state (size change, missing retained frame)
  falls back to a full-frame copy instead of reusing a stale
  region, mirroring the CPU-copy fallback above.
- `IOS_RUNTIME_DAMAGE_PRESENT=0` selects the legacy
  full-frame copy path.

Gate: `damage_present_probe` (layers fixture) plus
`damage_present` unit tests asserting byte-identity against
the full-copy path and copied-bytes totals.
