# Coverage counting rule

How the registry real % counts guest-dylib surface. Measured
2026-12-07; run it with:

```
python3 tools/ipa-audit/guest-inventory.py guest-inv.tsv
NM=<llvm-nm> python3 tools/ipa-audit/swift-inventory.py \
  <guest-image>/usr/lib/swift/libswiftFoundation.dylib swift-inv.tsv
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
- Swift type/function (Foundation only, from
  libswiftFoundation exports): real when the exported symbol
  demangles to the registry type path or `Type.member`.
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

## Numbers (2026-12-07)

| framework | host only | guest adds | adjusted |
|---|---|---|---|
| overall | 15.0% | +1,202 entries | 15.6% |
| UIKit | 30.9% | +36 (32 sel, 4 class) | 31.1% |
| Foundation | 24.8% | +868 (4 sel, 74 type, 790 fn) | 29.2% |
| QuartzCore | 13.3% | +298 (277 sel, 21 class) | 31.1% |
| SwiftUI | 0.0% | +0 | 0.0% |

The 2026-12-06 host audit read 14.7% overall, UIKit 30.9%,
Foundation 24.7%. Host-only movement since then (15.0%,
Foundation 24.8%) is host code landed in the tree after that
audit, not guest counting.

UIKit's small guest delta is expected: slices 1–4 ported
behavior Wave 2 already covered host-side, so the union
mostly overlaps. The guest migration moves where behavior
runs, and the dispatch splits in the probe logs measure
that; the registry % measures surface covered either way.

## Cross-check

130 (class, selector) pairs with probe evidence of guest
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
