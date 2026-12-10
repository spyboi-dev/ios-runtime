# SwiftOpenUI animation identity (oracle notes)

Source: codelynx/SwiftOpenUI PR #377 and PR #376 (MIT).
Behavior/architecture oracle only; no code copied. Our
implementation: `crates/coreanimation/src/animation_identity.rs`,
host integration `pair_view_rebuild` in
`crates/android-bridge/src/guest_quartzcore.rs`, shadow blur in
`crates/coregraphics` `fill_rect_with_shadow`. Gate:
`animation_identity_probe`.

## Identity keys: role@structural index path

Animation pairing across view rebuilds keys animated values by
view identity. Keys of the form `role@depth` collide: two
`.offset` wrappers at the same depth both key `offset@6`. A
duplicate-key guard that aborts on collision then drops the
whole rebuild's animations. The fix keys by
`role@<structural index path>` (the child-index path from the
root, e.g. `offset@2.0.1`), which is unique by construction.
Our pairing additionally skips only the colliding node if a
duplicate identity ever appears; the rest of the rebuild still
animates.

## Snapshot scope: only under `.animation`

`.animation(_:value:)` snapshots old values only for wrappers
rendered under an animation context. A value outside any
animation context snaps to its new value on rebuild; it is not
snapshotted and cannot animate. Our `snapshot_old_values`
walks the old tree carrying the inherited animation context
and records values only where a context applies (the node
itself or an ancestor carries the animation).

## Two-phase apply

Applying a rebuild is two-phase: write the old values as the
presentation state and commit (flush), then start animations
from those committed values toward the new ones. Starting
interpolation from the new value runs it backwards. Our
`AnimationEngine::begin` commits old values into the layer
tree (phase one); `tick` interpolates monotonically toward
each target (phase two).

## Shadow semantics (PR #376)

Shadow blur is Gaussian with sigma equal to the shadow radius
and kernel support out to 3 sigma ("3σ room"): the halo fades
over roughly three radii, neighbors show through the halo
(source-over compositing, not opaque overwrite), and pixels
beyond 3 sigma stay untouched. Our `fill_rect_with_shadow`
previously box-blurred with the radius as the box half-width;
it now runs a separable Gaussian with sigma = blur radius and
support `ceil(3 * sigma)`, composited source-over under the
rect. Pixel gate: shadow core [202,202,202], one pixel past
the edge [231,231,231], two pixels past [250,250,250], at
3 sigma [255,255,255] (sigma 1 fixture in
`animation_identity_probe`).
