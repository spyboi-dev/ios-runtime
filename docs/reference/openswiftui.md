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
