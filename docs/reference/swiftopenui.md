# SwiftOpenUI — reference notes

Checked 2026-12-10 at
[codelynx/SwiftOpenUI](https://github.com/codelynx/SwiftOpenUI)
(MIT, 58 stars, default branch `develop`, pushed 2026-12-10).

A source-compatible SwiftUI reimplementation: apps recompile against
its API and render natively per platform (GTK4, Win32+D2D, Wasm+DOM,
Android via Jetpack Compose). Not binary-compatible, so it cannot
replace our guest SwiftUI dylib (OpenSwiftUI). Its value to us is
method, on our SwiftUI rendering gap:

1. **Layout parity against recorded reference geometry.**
   `Tests/LayoutParityTests/` runs 53 scenarios and compares each
   backend's output against JSON fixtures captured from real macOS
   SwiftUI (50 recorded; 3 ScrollView sizing scenarios defined and
   skipped until recorded). A fixture is a node tree with `x`, `y`,
   `width`, `height` per node plus root size and scenario name —
   geometry diffing, not screenshots. Our SwiftUI frame work has no
   equivalent gate today: "renders a frame" is binary, with no
   measured layout correctness. Adopted as slice
   `verify/swiftui-layout-parity`: own scenarios (stacks, frames,
   padding, alignment, scroll sizing) with expected-geometry JSON,
   diffed against our layout output with a tolerance, run in the
   probe set. Scenarios and fixtures are ours; the shape is the
   oracle's.
2. **Android measurement without host round-trips.** The Android
   backend cannot call Android's measurement APIs during the Swift
   render pass, so it measures with an estimator built from measured
   constants (text at 17pt metrics; Material 3 button label at
   9dp/character — Compose measured 6.1–8.8dp — plus 48dp padding,
   58dp minimum width, 48dp height; wide-character doubling for
   CJK/emoji), and admits only text-label buttons to its precision
   layout path. Our guest SwiftUI layout faces the same problem
   whenever a size depends on host text metrics: measure guest-side
   with recorded constants and a stated error bound, or pay a bridge
   round-trip per node. Folded into the parity slice's expectations.
3. **Logical points, one conversion chokepoint.** Every API dimension
   is a logical point; the Win32 backend converts points to pixels at
   a single chokepoint and re-lays out on scale change. Our guest
   points-to-canvas scaling should keep the same single-chokepoint
   shape so density changes never leak per-view factors.
4. **Two-level parity tracking.** A per-backend behavior matrix plus
   an API-surface tracker (implemented / partial / missing by feature
   family). Mirrors our registry real/stub/missing discipline; the
   per-backend behavior notes are the part our registry lacks.

Backend coverage at check time: Linux 44/45 views, Windows 43/45,
Web 42/45, Android 27/45 views and 23/40 modifiers ("Functional").
Android is their weakest backend, so its view mapping is a floor,
not a target.

## Round 10 update (2026-12-10): animation clock origin

Source: SwiftOpenUI PR #380, merge 72b4eb2 (MIT; semantics only).

1. **The animation clock starts at rebuild, not at first paint.**
   An effect surface created in the rebuild that made a change
   starts its animation clock at creation, the same moment a
   lifted offset starts moving. Starting at first paint left
   fade/scale ~70 ms behind the offset in the same
   `withAnimation` transaction. Semantics for our SwiftUI
   animation diffing: all animated properties in one transaction
   share the commit/rebuild timestamp as t=0; a view that first
   renders mid-transaction joins at the elapsed offset, it does
   not restart its own clock.
2. **Repaint what a move uncovered, in the same frame.** Each
   offset step forced an immediate repaint of the vacated
   region; otherwise stale pixels survived one frame as a
   visible sliver at the old edge. Same rule as our
   damage-present work: vacated damage is part of the moving
   frame's damage, not the next frame's.

Folded into the running `verify/swiftui-animation-identity`
slice's expectations and the damage-present probe expectations.

## Round 19 update (2026-12-11): shadow default offset

Source: SwiftOpenUI PR #391, merge 99204e4 (MIT; semantics
only).

SwiftUI's `.shadow()` offsets default to (0, 0): an
offset-less shadow is centered on the view. A default y
of 2 placed every offset-less shadow 2 pt below its view
on all backends; the parity comparison against macOS
showed the shadow dark only below on Win32 and Web, even
on macOS. Folded into swiftui-layout-parity expectations:
shadow fixtures use offset (0, 0) unless the modifier
sets one. The same PR records that scaled and rotated
views overflow see-through on the Direct2D backend: the
transformed view's bounds grow and the overflow region
shows what is behind it, matching the round 12 blur-halo
note that effects need room beyond the view's bounds.

## Round 20 update (2026-12-11): shadow layout space, drag moves

Sources: SwiftOpenUI commit c705ab9 (#395) and PR #397,
merge 29becab (MIT; semantics only).

1. **A shadow never changes layout.** Their GTK backend
   had made room for the shadow with CSS margins, so a
   shadowed view grew by 2 x radius plus offset on each
   side and moved its neighbors. The fix drops the
   margin: the backend draws the shadow past the view's
   allocation and clips only where SwiftUI clips
   (.clipped, .clipShape, a frame smaller than its
   content, scroll viewports). Measured after the fix:
   the shadow profile is the same on all four sides, the
   card sits flush in its row, and the neighbor no
   longer moves.
2. **A drag counts only moves with the button down.**
   Taking mouse capture makes the OS deliver a move at
   the real cursor position; treating it as a drag step
   fired onChanged at wherever the cursor was. Moves
   without the button flag are ignored: a buttonless
   move mid-drag reaches no onChanged, and a real step
   after it still does. The guest analogue: a move
   delivered without an active touch-down (for example
   after a recognizer takes over the touch stream) is
   not a drag step.

Our audit: the swiftui-layout-parity slice measures
geometry but has no shadow scenario (shadowed size equal
to unshadowed, neighbor unmoved, shadow drawn past
bounds unless clipped), and the guest gesture path has
no recorded rule that a move without an active
touch-down is not a drag step. Adopted as
verify/swiftui-shadow-layout: shadow parity scenarios
plus clip-boundary cases in the host layout layer, and
the buttonless-move rule in drag handling.

## Round 21 update (2026-12-11): a single child stack stays one child

Source: codelynx/SwiftOpenUI PR #402 (faf5e5c) and
#403 (083e868). MIT.

A stack's content splits into separate children only
when it is list content (stackElements(of:)). A real
stack, even as the only child of another stack, stays
one child; flattening it into the parent changed
spacing and alignment geometry on the GTK4 backend.

Folded into swiftui-layout-parity and
swiftui-shadow-layout expectations: a parity scenario
with VStack { VStack { ... } } must keep the inner
stack as one child carrying its own spacing, distinct
from list content (ForEach/Group) which does split.

## Round 22 update (2026-12-11): flexible Slider, Divider color, Stepper label

Source: codelynx/SwiftOpenUI PR #405 (11bf578). MIT; method
and measured values only.

From a Win32/macOS/Web comparison of shared layout scenarios:

- Slider is flexible. In `HStack { Slider; Text("50").frame(width: 32) }`
  SwiftUI's slider takes the row's remaining width (measured
  >500 of a 600 px row beside the 32 pt text). 200 pt is
  only its width where nothing offers one. A fixed-width
  slider in a stack is a layout bug, not a style choice.
- Divider is black at 10% over the inherited background
  (measured 214 on a 237 background), not a fixed gray: the
  same divider reads differently on different surfaces.
- Stepper's label inherits the background around it; a
  control that paints its own dialog-gray box behind its
  label fails parity on any colored surface (their probe:
  label takes the brush of a red .background around it).

Our state: crates/swiftui has Slider and Divider nodes, but
the layout-parity scenario set has no flexible-slider row
case, no divider separator-color case, and no
stepper-label-background case. Adoption:
verify/swiftui-flex-controls — parity scenarios for the
600-row slider case (slider >500 beside a 32 pt text,
200 unconstrained), divider rendered as 10% black over the
inherited background, and stepper label background
inheritance, stacked on verify/swiftui-layout-parity.

## Round 23 update (2026-12-11): text styles are regular weight except headline

Source: codelynx/SwiftOpenUI commit 380f104 (#408). MIT.

SwiftUI draws every text style at regular weight except
.headline. Their Win32 font tables made .subheadline,
.title2 and .caption2 bold, so every gray section header
in the parity examples (.subheadline) was bold only on
Windows; found in the Mac recheck of the layout
comparison. The three tables that must agree: the font a
text control draws with, the font layout measures with,
and the text format the renderer draws with — a weight
that differs between measuring and drawing shifts layout
and pixels independently.

Our state: checked, no adoption. uikit's
text_style_metrics already matches (only headline carries
weight 0.3; title2, subheadline and caption2 are 0.0),
and the host SwiftUI model has no text-style weight table
to fix. Recorded as a SwiftUI rendering expectation: when
text styles land in the SwiftUI surface, only headline is
weighted, and the measuring and drawing tables are one
table.

## Round 24 update (2026-12-11): default stack spacing per neighbor pair (#410/#411)

SwiftUI picks a stack's default gap for each pair of neighbors,
measured on macOS (spacing-* fixtures, #409): text-like neighbors in
a VStack touch (0); every other pair, and every pair in an HStack,
is 8. Uniform 8 made a default VStack of Texts 16 px taller per line
pair than macOS.

Text-edge classification: a Text, a marked Image(systemName:), a
stack whose child at that edge is text (a row: all of its children),
and through .frame, .background, .border, .foregroundColor and a
state host. .padding and everything else are .other. The rule is
shared (StackSpacingEdge + defaultStackSpacing(between:and:axis:))
and each backend applies it to its own tree; layout takes a gap per
pair, the uniform version delegating to it.

Our crates/swiftui defaults stack spacing to a uniform 8.0 with no
per-neighbor rule. Adopted as verify/swiftui-default-spacing.

## Round 25 update (2026-12-11): SF Symbol sizing

Source: SwiftOpenUI PR #412 (87ebaf5, MIT).

- macOS measures a default star symbol at 14.5x14 pt. Symbol ink
  is about 1.1x the font size; a box of font-height-plus-padding
  (their Win32 backend drew 24x24 around 16x14 of ink) makes
  symbols take far more room than SwiftUI and sit apart from
  neighbouring text.
- The box fits the glyph: smallest box around the point where
  the glyph centers that still holds all ink, so an off-center
  glyph stays whole. Applied at creation and when .font()
  resizes the symbol.
- .font(.body) gives the same symbol as no font. Under .font(),
  symbol em = font size x 20/14 (their font's ink is ~0.7 of
  em; SF Symbol ink ~1.1x font size); at body size the default
  em was already right. .imageScale scales relative to that em.
- The symbol font loads at first symbol creation, not at
  backend run: a symbol rendered before run() (tests, embedding
  hosts) must get its font, or parity results depend on test
  order.
- Our state: UIKit render_symbol sizes point_size x per-name
  aspect (1.0 default); the host SwiftUI model has no symbol
  measure rule. Deferred slice: swiftui-symbol-sizing (ink-fit
  box, body=default, imageScale relative, parity scenario for
  spacing-text-image).

## Round 26 update (2026-12-11): .fill symbols (#419), text-style weights (#417)

- Filled symbols (2ec4271, #419): SF `.fill` names drew
  outlined on every non-macOS backend because the bundled
  symbol font is a static FILL=0 instance. The shared rule:
  a name is filled when any dot-separated part is `fill`
  (`SFSymbolCompatibility.isFilled`), the glyph map is
  unchanged (same glyph, drawn filled), and `.font()`
  resizing keeps the filled family. Probe: a filled heart
  has more than twice an outlined heart's ink; both were
  602 px before the fix. Our `render_symbol` detects
  filled only with `ends_with(".fill")` and strips only
  the suffix, so mid-name fill variants miss the fill and
  the base glyph lookup.
- Text-style weights (#417): in SwiftUI every text style
  is regular except `.headline` (semibold). A preset that
  is not headline writes no weight at all, so it cannot
  override a `.bold()` or `.fontWeight` on the same text.
  Our UIKit `text_style_metrics` already matches
  (headline 0.3, all other presets 0.0); recorded as a
  parity rule for the SwiftUI host model.
- Combined with round 25's sizing find (#412: ink ~1.1x
  the font size, box fits the glyph around the centering
  point, `.font(.body)` equals no font, `.imageScale`
  relative to that em), adopted as
  verify/swiftui-symbol-sizing: fill-component rule,
  ink-fit box, filled-vs-outlined ink probe.

## Round 32 update (2026-12-11): .fill rollout to GTK4 and Web (#420, #421)

Commits d954b84 (#420, GTK4) and 369cc75 (#421, Web)
complete the round-26 #419 fill-component rule on every
backend. The filled glyphs come from a filled Material
Symbols font instance registered beside the outlined one
at startup. The transferable details beyond the shared
rule:

- Filled-ness is fixed in the symbol markup at creation:
  the markup names the filled family and the size, so a
  .font() style on the label cannot change either.
- A scale changed by state rebuilds through the same
  markup function, so a filled symbol stays filled across
  rebuilds.
- Only mapped system names fill. Image(material:) and the
  missing-symbol placeholder stay outlined: filled is a
  property of the SF name, not of the rendering surface.

Our state: verify/swiftui-symbol-sizing (786b723, pushed,
not merged) implements the any-component fill rule
(symbol_is_filled: any dot-separated part equal to
"fill"), resolves the glyph with the fill component
removed, and draws filled closed shapes with inner marks
knocked out. SymbolSpec keeps the full name and the
symbol cache key includes it, so a resized symbol keeps
its filled form. Bundle and asset images never pass
through render_symbol, so non-system images cannot fill.
Folded into the symbol-sizing publish expectations:
filled fixed at creation, preserved across resize and
rebuild, system names only. No new slice.

## Round 34 update (2026-12-11): symbol size from .font() (#424)

Symbol em size derives from the font: em = font size x
20/14 x the `.imageScale` ratio to `.medium`. A symbol
with no font is sized for `.body` (14 pt), drawing at a
20 px em — the same as under `.font(.body)`. A `.font()`
on a container reaches the symbols under it; the
innermost font wins. The GTK box is at least the em (an
approximation so large symbols are not clipped); Win32
ink-fits the box as macOS does.

Ours (`verify/swiftui-symbol-sizing`): `render_symbol`
scales by an em factor with image-scale configuration and
an ink-fit box. Publish expectations: em = font x 20/14
x scale ratio, no-font default `.body`, ink-fit box per
macOS (GTK's >= em box is their approximation, not the
target). Container-font propagation is SwiftUI
environment work in the swiftui-exec line.

### Round 36 update (2026-12-12, d9e81e7 #414, 6821f1a #432)

Default stack spacing is per neighbor pair (MIT). A VStack
with default spacing picks each gap from its neighbors'
edges, as SwiftUI does: text-like neighbors touch (0),
every other pair is 8, none beside a Spacer. An explicit
`spacing:` and any HStack keep one uniform gap. Edge
classification passes through `.frame`, `.background`,
`.border`, `.foregroundColor` and `.font` (the content's
edge is kept); `.background(view)`'s synthetic zstack is
marked so a real ZStack stays "other". Sheets, alerts and
empty views take no gap. Missing or mismatched per-pair
gaps fall back to the uniform spacing. Separately (#432):
a stack's only child stack stays one child — the inner
stack is not flattened into the outer.

Our stacks (crates/swiftui) carry one uniform `spacing:
8.0` default applied to every pair, so text pairs get an
8pt gap SwiftUI does not give them. Adoption:
verify/swiftui-stack-spacing (per-pair gaps, wrapper edge
classification, single-child-stack identity, parity
scenarios against recorded geometry).

### Round 42 update (2026-12-12): per-pair spacing re-verified, splicing rule detail

Source: codelynx/SwiftOpenUI d9e81e7 (#414) and 4fef81e (#399), MIT.
Verified at the commits and their tests
(AndroidStackSpacingTests, AndroidSingleStackChildTests, StackGapsTest).

Round 36 already adopted the per-pair default spacing from
d9e81e7/#432 (verify/swiftui-stack-spacing): text-like neighbors
touch, every other pair is 8, no gap beside a Spacer, explicit
spacing and HStack stay uniform, edge classification reads
through frame/background/border/font/foreground-color wrappers,
padding breaks text-likeness, a real ZStack stays other, and
sheets/alerts/empty views take no gap. Round 42 re-verified that
branch against the full evidence, including the #399 splicing
rule: a stack's content splits into separate children only for
list content (builder block, ForEach, Group, modifier over list
content, loose GridRow cells); a real stack stays one child, so
VStack { HStack { a; b } } lays out one HStack, not a above b.
The branch covers it (single_child_stack_stays_one_child;
stack_children_edge presents a nested stack's edge without
splicing; gap lists fall back to uniform on mismatch). No new
slice: already covered.

Folded expectation (same window, no slice): ImageScale small/large
are 0.8/1.3 of medium (8276a59); a symbol's box is one em square
(cfca8f1); symbol em is font x 20/14 with .body as the no-font
default (97776ab). Layout-parity material.
