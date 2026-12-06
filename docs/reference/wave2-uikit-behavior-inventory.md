# Wave 2 UIKit behavior inventory (guest dylib port checklist)

Date: 2026-12-06. Source: the Wave 2 working tree (crates/uikit/src/wave2.rs + wave2/ modules, crates/uikit/src/lib.rs integration, crates/android-bridge/src/hle_dispatch.rs routing). Audited registry coverage with this code in tree: UIKit 30.9% real, overall 14.7%, Foundation 24.7% (parent audit, 2026-12-06). Per docs/reference/silike-logic.md this inventory is the implementation checklist for porting these behaviors into a guest UIKit dylib; each area counts as ported when its listed probe passes against the dylib build.

Declared surface: about 3,300 selectors across about 160 classes, merged into the runtime class tables by `hle_methods` in crates/uikit/src/lib.rs. The `wave2_declaration_honesty_audit` host test dispatches every declared selector and fails if any returns UnsupportedDispatch or UnknownSelector, so every selector below reaches a handler; behavior depth varies by area and is noted where shallow.

## 1. Core view, responder, window, layout

Where: crates/uikit/src/wave2.rs (`declared_core_methods`, `Wave2State`, `ViewExt`, `ResponderState`, `SceneState`, `AppearanceProxy`, `AccessibilityProps`), layout in wave2.rs (`intrinsic_size`, `stack_intrinsic_size`, `stack_layout_frames`, `solve_constraints`), drawing entry in crates/uikit/src/wave2/draw.rs (`draw_hierarchy_frames`).

Classes: UIView, UIResponder, UIWindow, UIViewController (core set), 471 declared selectors including the accessibility property set (labels, traits, frames, custom actions, increment/decrement), first-responder chain, text-input responder surface (hasText, deleteBackward, inputView), layout margins, hugging and compression-resistance priorities.

Behavior: view hierarchy mutation, frame/bounds/center transforms, alpha/hidden/clips, tint propagation, safe-area and layout-guide frames, stack layout (axis, distribution fill/fillEqually/fillProportionally/equalSpacing/equalCentering, alignment fill/leading/center/trailing/baseline, custom spacing, baseline offsets), linear constraint solving over anchors for the cases guest apps in the probes use, intrinsic sizing per control class, appearance proxy recording, motion-effect state.

Probe coverage: calculator stages 6/7 (hierarchy, window, taps); fixture (stack arrangement, anchored "Centered" label sized and centered within 3pt); SwiftUI suite render_stack path (225 tests) exercises layout_stack and intrinsic sizing; honesty audit.

Port notes: constraint solver is linear-case only; a full Auto Layout solver and nib/storyboard loading remain open machinery items.

## 2. Text, fonts, colors, images

Where: crates/uikit/src/wave2/text.rs (443 declared selectors).

Classes: UILabel, UIFont, UIFontDescriptor, UIColor, UIImage, UIImageSymbolConfiguration, UIImageView, and the TextKit set (NSTextStorage, NSLayoutManager, NSTextContainer, NSTextAttachment, NSTextBlock, NSTextTableBlock, NSTextList, NSTextRange, NSTextLocation, NSTextParagraph, NSTextLineFragment, NSTextLayoutFragment, NSTextLayoutManager, NSTextContentStorage, NSTextViewportLayoutController, NSShadow).

Behavior: real font metrics (systemFontOfSize, bold, weights, text styles with Dynamic Type scaling, descriptor attribute round-trips), label text layout (wrapping, truncation modes, line-break modes, preferredMaxLayoutWidth, baseline), UIColor system/named/HSB colors with light/dark variants, UIImage loading (png/jpeg/gif via coregraphics features), systemImageNamed: with a vector symbol renderer (path-drawn glyphs, weight/scale configurations), resizable cap insets, tint and alpha image variants, content-mode rect math, TextKit line/fragment layout with used-rect and glyph-index queries.

Probe coverage: calculator (UIFont systemFontOfSize:, UIColor lightGrayColor, label ink 390 to 593 pixels for "15"); fixture (boldSystemFontOfSize:, systemImageNamed:, label rects for cells); honesty audit.

## 3. Controls, scroll, tables, collections, text input

Where: crates/uikit/src/wave2/controls.rs (1,014 declared selectors).

Classes: UIControl, UIButton, UISwitch, UISlider, UIStepper, UISegmentedControl, UIPageControl, UIProgressView, UIActivityIndicatorView, UIScrollView, UIStackView, UITableView, UITableViewCell, UICollectionView, UICollectionViewCell, UICollectionViewFlowLayout, UICollectionViewLayout, UICollectionViewLayoutAttributes, UICollectionViewLayoutInvalidationContext, UICollectionReusableView, UITextField, UITextView, UISearchBar, UIPickerView, UIDatePicker, UIRefreshControl, UITextPosition, UITextRange.

Behavior: control state machine (highlighted/selected/enabled/focused bits), target-action registration and sendActionsForControlEvents: delivery, button per-state titles/images/colors, button configurations, intrinsic sizing from title metrics, scroll offset/content-size clamping and scrollRectToVisible, table and collection data-source round-trips into guest code (section/row counts, cell dequeue and reuse, guest cell configuration), selection and deselection, flow-layout item sizing, text-field editing with delegate gates (shouldChangeCharactersInRange), keyboard input and deleteBackward, text-view selection ranges, picker component/row models, date-picker value handling, refresh-control state.

Probe coverage: fixture end to end (guest cells Alpha through Epsilon, Beta tap pushes detail, counter button increments twice, switch toggles ON, slider lands at 0.75, text field accepts "hello", rejects an over-long insert at the 8-character delegate gate, deleteBackward leaves "hell"); calculator (22 buttons, 9 tap deliveries into guest IMPs); honesty audit.

## 4. Containers, navigation, presentation

Where: crates/uikit/src/wave2/containers.rs (554 declared selectors).

Classes: UIViewController, UINavigationController, UINavigationBar, UINavigationItem, UINavigationBarAppearance, UIBarAppearance, UIBarButtonItem, UIBarButtonItemAppearance, UIBarButtonItemStateAppearance, UIBarItem, UITabBarController, UITabBar, UITabBarItem, UITabBarAppearance, UITabBarItemAppearance, UITabBarItemStateAppearance, UIToolbar, UIToolbarAppearance, UISplitViewController, UIPageViewController, UISearchController, UIAlertController, UIAlertAction, UIPresentationController, UIPopoverPresentationController, UISheetPresentationController, UISheetPresentationControllerDetent, UIActivityViewController, UIDocumentPickerViewController, UIImagePickerController, UITableViewController, UICollectionViewController.

Behavior: controller containment (addChild, removeFromParent), view loading (loadView/viewDidLoad), appearance transitions (viewWillAppear/viewDidAppear pairs on push, pop, tab switch, presentation), navigation push/pop with back-button handling and bar item resolution, tab selection with per-tab stacks, split and page controller state, alert action dispatch, sheet detents, search controller activation, bar appearance objects (background, shadow, title attributes per state).

Probe coverage: fixture (navigation push to "Detail: Beta", back tap returns to list, second tab selects controls, appearance-driven label presence); calculator (root controller lifecycle through UIApplicationMain); honesty audit.

## 5. Application, device, scenes, gestures, menus, rendering helpers

Where: crates/uikit/src/wave2/misc.rs (820 declared selectors).

Classes: UIApplication, UIApplicationShortcutItem, UIDevice, UIScreen, UIScene, UISceneSession, UIWindowScene, UITraitCollection, UIGestureRecognizer and the tap/pan/pinch/rotation/swipe/long-press/hover/screen-edge subclasses, UIEvent, UITouch, UIPress, UIMenu, UIMenuElement, UIAction, UICommand, UIKeyCommand, UIDeferredMenuElement, UIContextMenuConfiguration, UIFeedbackGenerator and impact/notification/selection subclasses, UIPasteboard, UIBezierPath, UIVisualEffectView, UIBlurEffect, UIVibrancyEffect, UIGlassEffect, UIMotionEffect, UIMotionEffectGroup, UIInterpolatingMotionEffect, UIViewPropertyAnimator, UIGraphicsRenderer, UIGraphicsRendererContext, UIGraphicsImageRenderer, UIGraphicsImageRendererContext, UIGraphicsImageRendererFormat, UIGraphicsPDFRenderer, UIGraphicsPDFRendererContext, UIGraphicsPDFRendererFormat, UIPrintInfo, UIPrintInteractionController, UIPrintFormatter, UISimpleTextPrintFormatter, UIMarkupTextPrintFormatter, UIViewPrintFormatter, UILayoutGuide, NSLayoutConstraint, NSLayoutAnchor, NSLayoutXAxisAnchor, NSLayoutYAxisAnchor, NSLayoutDimension, the NSCollectionLayout compositional set (Size, Dimension, Anchor, EdgeSpacing, Spacing, Item, Group, Section, SupplementaryItem), UIAccessibilityElement, UIAccessibilityCustomAction, UIFocusSystem, UIDocumentInteractionController, UIDocumentBrowserViewController, UICloudSharingController, UIReferenceLibraryViewController, UIActivity.

Behavior: sharedApplication state and delegate wiring, openURL routing, device model/system queries, screen bounds/scale, trait collections (size classes, appearance, content size category) with change propagation, gesture recognizer state machines attached to views, touch/press event construction, menu and action construction, haptic feedback recording, pasteboard item storage, bezier path construction and fill/stroke, image and PDF renderer contexts drawing into coregraphics, print formatter pagination, constraint activation and anchor equation building, compositional layout section/item/group sizing math.

Probe coverage: calculator (UIApplicationMain, UIScreen mainScreen bounds 390x844, UIApplication delegate instantiation); fixture (touch delivery through the responder chain to controls and cells); honesty audit for the rest. Gesture recognizers beyond tap, menus, print, and compositional layout are handler-covered but not yet app-probed; the dylib port should add sample apps for them before calling them done.

## 6. Bridge and runtime integration the port replaces or keeps

Where: crates/uikit/src/lib.rs (`hle_methods` merge, `wave2_try_dispatch_class`, `wave2_try_dispatch_value`, alloc routing in `wave2_alloc`, `make_key_and_visible` lifecycle), crates/android-bridge/src/hle_dispatch.rs (guest message routing into UIKitRuntime, CoverageProbe classification), crates/objc-runtime/src/bridge.rs (MsgSendResult::Float for f32 returns), crates/objc-runtime/src/direct.rs (C-function stub slots 64 to 512 and stub region 256K to 512K, NSObject instance size 8, ivar offset reconciliation against instanceStart), crates/objc-runtime/src/round3.rs (Float result plan), crates/coregraphics (jpeg/gif image features, Default impls and helpers used by wave2 drawing), tools/stub-sdk headers (guest compile surface), tools/build-uikit-fixture (fixture guest source and packaging).

Port notes: in the guest-dylib model the per-selector host dispatch for UIKit classes goes away; the dyld binding, guest IMP dispatch, touch injection, and framebuffer presentation stay host-side. The direct.rs ivar and stub-region fixes are loader machinery and stay regardless.

## Probe inventory (app-driven gates)

- Calculator (tools/real-app, crates/android-bridge/tests/real_ipa_probe.rs): stage 5 bind and guest main, stage 6 guest window and first frame, stage 7 tap delivery and compute. Gate for areas 1, 2, 3 (buttons), 5 (app/screen).
- UIKit fixture (tools/build-uikit-fixture, crates/android-bridge/tests/uikit_fixture_probe.rs): table data source, navigation, tabs, stack and anchor layout, controls, text input, guest drawRect:. Gate for areas 1 to 5.
- Honesty audit (crates/uikit/src/lib.rs test): every declared selector reaches a handler. Gate for declared-surface completeness during the port.
- SwiftUI suite (crates/swiftui, 225 tests): stack layout and intrinsic sizing through the host SwiftUI runtime; becomes the OpenSwiftUI sample gate under P2/P4.

## Still not done

- No nib/storyboard loading; guest UIs are programmatic only.
- Auto Layout solving covers linear anchor cases; inequality priorities, intrinsic-size feedback loops, and layout guides beyond the probed paths are partial.
- Gesture coverage beyond tap delivery is handler-level; no sample app proves pan/pinch/long-press end to end.
- Animations (UIViewPropertyAnimator, block-based animateWithDuration) record state; frame-accurate animation timing is not app-probed.
- TextKit covers layout queries used by labels and text views; full NSTextLayoutManager viewport behavior is shallow.
- Registry tail: about 69% of UIKit selectors still bind as placeholders; the survey-stub census (P3) decides port order from real app calls.
