# Coverage counting rule

How the registry real % counts guest-dylib surface. Measured
2026-12-08; run it with:

```
python3 tools/ipa-audit/guest-inventory.py guest-inv.tsv
NM=<llvm-nm> python3 tools/ipa-audit/swift-inventory.py \
  <guest-image>/usr/lib/swift/libswiftFoundation.dylib \
  swift-foundation.tsv Foundation
NM=<llvm-nm> python3 tools/ipa-audit/swift-inventory.py \
  tools/guest-dylib/guest-system/System/Library/Frameworks/Combine.framework/Combine \
  swift-combine.tsv Combine
head -1 swift-foundation.tsv > swift-inv.tsv
tail -n +2 swift-foundation.tsv >> swift-inv.tsv
tail -n +2 swift-combine.tsv >> swift-inv.tsv
ipa-audit --registry --guest-inventory guest-inv.tsv \
  --swift-inventory swift-inv.tsv
```

## Rule

A registry entry counts real when the host covered set has
it, or a guest IMP with real behavior serves it. Guest and
host sets union; nothing counts twice. Denominators are the
registry totals and do not change.

- Selector: real when the guest inventory verdict for its
  (owner, selector) is `real` and the host covered set does
  not already have it.
- Class: real when the host routes it, or the guest
  implements at least one `real` method on it.
- Swift type/function (per module, from guest dylib
  exports: libswiftFoundation for Foundation, the guest
  Combine dylib for Combine): real when the exported symbol
  demangles to the registry type path or `Type.member`, and
  the registry entry's framework is the inventory row's
  module.
- SwiftUI counts 0 until a SwiftUI fixture renders a frame.
  A built, bind-proven dylib with no rendered frame is not
  behavior an app can observe.

## Guest verdicts

`guest-inventory.py` parses `tools/guest-dylib/src/*.m` and
classifies each IMP:

- `real`: the body calls a host bridge function, branches or
  computes, sends messages, or a plain getter whose setter
  mirrors/computes, or an accessor whose ivar a real method
  in the same class reads or writes (the stored value flows
  into behavior: CALayer `delegate` is read by the display
  path, `superlayer` is written by `addSublayer:`).
- `storage-only`: the body only stores or returns an ivar
  and nothing else in the class uses that ivar. Excluded.
  Examples: CAEmitterCell state (particles are not
  simulated), CALayer filters and `contentsCenter` (stored,
  not rendered), UIView accessibility properties (stored,
  no guest accessibility tree reads them), empty lifecycle
  hooks such as `didAddSubview:` (the base no-op is correct
  behavior, excluded anyway to keep the rule uniform).
- `shell`: class registered with no IMPs (CAEAGLLayer,
  CAEDRMetadata, CARenderer, UIImageConfiguration,
  UITextInputStringTokenizer). Counts nothing.
- `internal`: bridge plumbing (`gu_*` selectors). Never a
  registry entry.

Borderline calls, decided conservatively (excluded):
property pairs where both sides are storage-only, even when
real iOS also implements the property as storage. The value
has no observable effect in this runtime, so it is not
behavior yet.

## Swift matching limits

`swift-inventory.py` demangles exported symbols far enough
to recover (type path, member): 9,146 of 9,601
Foundation-module symbols parsed, giving 440 type paths and
3,082 members. Matching against the registry's 8,187
Foundation Swift functions lands 790 (9.6%) and 74 of 351
types. The gap is mostly demangle-lite misses (nested and
generic forms) and registry overload entries sharing one
exported member, so the Swift contribution is an undercount,
not an overcount. Spot-checked matches are real API:
`Data.init(base64Encoded:options:)`,
`PropertyListEncoder.encode(_:configuration:)`,
`URL.homeDirectory(forUser:)`.

Combine (2026-12-08): 7,856 of 9,276 Combine-module symbols
parsed, giving 229 type paths and 636 members. Matching
lands 76 of 547 registry Combine functions (13.9%) and 27
of 106 types. Same undercount direction; spot-checked
matches are real API: `AnyCancellable.store(in:)`,
`CurrentValueSubject.value`, `Just.append(_:)`,
`ImmediateScheduler.schedule(options:_:)`. Operator
overloads on `Publisher` extensions mostly parse to member
names the registry lists under concrete publisher types, so
they miss.

## Numbers (2026-12-08, after v0.135.0)

| framework | host only | guest adds | adjusted |
|---|---|---|---|
| overall | 15.0% | +1,400 entries | 15.7% |
| UIKit | 30.9% | +52 (45 sel, 7 class) | 31.2% |
| Foundation | 24.8% | +868 (4 sel, 74 type, 790 fn) | 29.2% |
| QuartzCore | 13.3% | +298 (277 sel, 21 class) | 31.1% |
| Combine | 0.0% | +103 (27 type, 76 fn) | 15.6% |
| AVFoundation | 10.9% | +47 (41 sel, 6 class) | 11.3% |
| Metal | 5.9% | +0 | 5.9% |
| WebKit | 3.1% | +32 (26 sel, 6 class) | 3.7% |
| SwiftUI | 0.0% | +0 | 0.0% |

Delta vs the 2026-12-07 audit (15.6% overall): +0.1 point,
+198 guest entries. UIKit gained 16 from the nib/storyboard
guest classes (UINib, UIStoryboard, UIStoryboardSegue and
their selectors). Combine, AVFoundation, and WebKit lines
are new. Metal reads host-only here; the guest Metal slice
had not landed in this tree at audit time. Host-only numbers
did not move.

2026-12-07 numbers, for reference: overall 15.6% (host
15.0%, guest +1,202), UIKit 31.1% (+36), Foundation 29.2%
(+868), QuartzCore 31.1% (+298), SwiftUI 0.0%. The
2026-12-06 host audit read 14.7% overall, UIKit 30.9%,
Foundation 24.7%.

UIKit's small guest delta is expected: slices 1–4 ported
behavior Wave 2 already covered host-side, so the union
mostly overlaps. The guest migration moves where behavior
runs, and the dispatch splits in the probe logs measure
that; the registry % measures surface covered either way.

## Cross-check

2026-12-08 addendum: 21 (class, selector) pairs with probe
evidence from the media and nib gates (webview and player
fixtures, nib and storyboard fixtures) against the
inventory: 19 counted real (WKWebView
loadHTMLString:baseURL:/evaluateJavaScript:completionHandler:/
loadRequest:/title/scrollView, AVPlayer play/pause/
seekToTime:/currentTime/
addPeriodicTimeObserverForInterval:queue:usingBlock:,
AVPlayerLayer player, AVPlayerItem status/duration, UINib
nibWithNibName:bundle:/instantiateWithOwner:options:,
UIStoryboard storyboardWithName:bundle:/
instantiateInitialViewController, UIViewController
initWithNibName:bundle:/performSegueWithIdentifier:sender:).
The 2 misses undercount: `UIStoryboardSegue perform` is
storage-only in the guest (the host runs the push/present),
and `WKNavigation` is a shell. No overcount found: every
counted AVFoundation/WebKit selector has a real-verdict IMP,
and the Combine Swift matches spot-checked are real API
(see Swift matching limits).

2026-12-07: 130 (class, selector) pairs with probe evidence of guest
service (split lines and guest IMP dispatch lists in the
qemu logs) against the inventory: 121 counted real (118
direct, 3 through superclass IMPs), 1 storage-only
(`GuestFoundationInfo arenaUsed`, an internal test class),
8 absent from the inventory. The 8: five PushKit pairs
(P3 stub classes, correctly not guest-real),
`CABasicAnimation animationWithKeyPath:` (IMP defined on
CAPropertyAnimation), `UIButton addTarget:...` (IMP on
UIControl), `UITableView setDelegate:` (IMP on
UIScrollView). Probe logs credit the receiving subclass;
the registry entry sits on the declaring class, where the
inventory has it. Every miss undercounts. Sample of 30
counted pairs verified against probe lines:
CALayer setFrame:/sublayers/setBackgroundColor:,
CATextLayer setString:, CABasicAnimation setToValue:,
CAKeyframeAnimation setValues:, NSString
characterAtIndex:/initWithUTF8String:/lowercaseString:/
substringFromIndex:, NSNumber compare:/numberWithDouble:,
NSMutableString length, NSIndexPath section, UIButton
buttonWithType:, UIColor getRed:green:blue:alpha:, UIControl
addTarget:action:forControlEvents:, UILabel setFont:,
UINavigationController popViewControllerAnimated:,
UIScrollView setContentSize:, UISlider value, UISwitch
isOn, UITableView reloadData/dequeueReusableCell...,
UITableViewCell textLabel, UIView addSubview:/setFrame:,
UIViewController view/setTabBarItem:,
GuestFoundationInfo initializerRan.
