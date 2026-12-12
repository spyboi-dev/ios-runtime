# OpenSwiftUI — reference notes

Checked 2026-12-10 at
[OpenSwiftUIProject/OpenSwiftUI](https://github.com/OpenSwiftUIProject/OpenSwiftUI)
(2,589 stars, MIT). Our guest SwiftUI.framework is built on this
reimplementation; the guest build ticks but renders blank, with a
nondeterministic tick-0 trap under investigation in the swiftui-exec
slice.

New since our pin:

- `896071a` (2026-12-10): `Canvas` implementation (#1301), with
  CanvasExample and CanvasUITests.
- `32fc2a4` (2026-12-09): `View.drawingGroup` (#1299) — rasterizes a
  view subtree into a single layer, the standard path for charts and
  heavy custom drawing.
- `2d7d4d5` (2026-12-10): cached animated frame projections written
  back (#1300).
- Release 0.26.0 (2026-11-29): controls and Material support. 0.25.0:
  controls, symbols, gradients.

## What transfers

Canvas and drawingGroup are common in real apps (charts, games,
custom-drawn controls). Both need a rendered frame to verify, and our
guest SwiftUI does not produce one yet. Adoption order: land the first
rendered SwiftUI frame (swiftui-exec), then bump the guest OpenSwiftUI
pin past 896071a and add a Canvas + drawingGroup fixture to the probe
set. Deferred until the frame exists; recorded so the pin bump is not
rediscovered later.

## Round 11 update (2026-12-10): allocation-free input-change checks (#1303, #1304)

- `9e596c9` (#1303): `Graph.anyInputsChanged(excluding:)` gains
  fixed-arity helpers (1, 2, 3, 6 attributes) passing a stack
  tuple through `withUnsafeBytes` instead of building an `Array`
  on every call. The generic `updateValue()` paths call this per
  attribute update, so the allocation sat on the view-graph hot
  path. Transferable as a profiling target: when our guest
  SwiftUI renders, attribute-graph input checks are a first
  place to look for per-frame heap traffic. Folded into
  swiftui-exec expectations; the pin bump still waits for the
  first rendered frame.
- `37c6abe` (#1304): `accessibilityHidden` modifiers implemented.
  Registry coverage for SwiftUI accessibility surface; lands
  with the same pin bump.

## Round 46 update (2026-12-12): Metal shader visual effects (#1305)

`47602dd` (#1305): VisualEffect.colorEffect /
distortionEffect / layerEffect over `[[stitchable]]` shader
functions. Signatures: color = half4(position, color,
args...); distortion = float2(position, args...) with
maxSampleOffset bounding source displacement; layer =
half4(position, Layer, args...) with Layer.sample(position)
linearly-filtered premultiplied RGBA. Color and distortion
are layerEffect specializations (options
.colorFilter/.distortionFilter; distortion carries
maxSampleOffset, color zero). UIKit/AppKit-backed views log
and show a placeholder instead of filtering. MIT.

Audit of ours: SwiftUI ShaderLibrary / View.colorEffect /
distortionEffect exist only as api-registry entries; no
shader-effect node in crates/swiftui, no stitchable
signature classification, no maxSampleOffset damage
expansion.

Adopted: verify/swiftui-shader-effect (effect node kinds +
stitchable signature validation with typed refusal +
maxSampleOffset bounds/damage expansion + isEnabled
pass-through; CPU reference evaluation probe, GPU wiring
deferred to the swiftui-exec frame).
