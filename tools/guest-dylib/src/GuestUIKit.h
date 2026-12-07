// GuestUIKit: slice 1 of the guest UIKit dylib. These
// classes are implemented in guest code (GuestUIKit.m) and
// ship as a real arm64 Mach-O dylib in the guest system
// image at /System/Library/Frameworks/UIKit.framework, so
// guest apps bind their UIKit imports into guest code and
// covered selectors run as guest IMPs.
//
// State lives in the guest objects. Presentation (rendering,
// hit-testing, touch delivery) stays host-side on a mirror
// tree: every guest mutation calls an IOSGuest* bridge
// function that applies the same change to the mirror view.
// The bridge calls are C functions, not message dispatches,
// so the covered selectors count as guest-served.
#ifndef GUEST_UIKIT_H
#define GUEST_UIKIT_H

#import "GuestFoundation.h"
#include <CoreGraphics/CGGeometry.h>

typedef struct UIEdgeInsets {
    CGFloat top;
    CGFloat left;
    CGFloat bottom;
    CGFloat right;
} UIEdgeInsets;

static inline UIEdgeInsets UIEdgeInsetsMake(CGFloat top, CGFloat left,
                                            CGFloat bottom, CGFloat right) {
    UIEdgeInsets insets = {top, left, bottom, right};
    return insets;
}

typedef struct CGAffineTransform {
    CGFloat a;
    CGFloat b;
    CGFloat c;
    CGFloat d;
    CGFloat tx;
    CGFloat ty;
} CGAffineTransform;

static inline CGAffineTransform CGAffineTransformMake(CGFloat a, CGFloat b,
                                                      CGFloat c, CGFloat d,
                                                      CGFloat tx, CGFloat ty) {
    CGAffineTransform transform = {a, b, c, d, tx, ty};
    return transform;
}

#define CGAffineTransformIdentity CGAffineTransformMake(1, 0, 0, 1, 0, 0)

typedef NSInteger NSTextAlignment;
enum {
    NSTextAlignmentLeft = 0,
    NSTextAlignmentCenter = 1,
    NSTextAlignmentRight = 2,
    NSTextAlignmentJustified = 3,
    NSTextAlignmentNatural = 4,
};

typedef NSInteger NSLineBreakMode;
enum {
    NSLineBreakByWordWrapping = 0,
    NSLineBreakByCharWrapping = 1,
    NSLineBreakByClipping = 2,
    NSLineBreakByTruncatingHead = 3,
    NSLineBreakByTruncatingTail = 4,
    NSLineBreakByTruncatingMiddle = 5,
};

typedef NSUInteger UIControlState;
enum {
    UIControlStateNormal = 0,
    UIControlStateHighlighted = 1,
    UIControlStateDisabled = 2,
    UIControlStateSelected = 4,
    UIControlStateFocused = 8,
};

typedef NSUInteger UIControlEvents;
enum {
    UIControlEventTouchDown = 1 << 0,
    UIControlEventTouchDownRepeat = 1 << 1,
    UIControlEventTouchDragInside = 1 << 2,
    UIControlEventTouchDragOutside = 1 << 3,
    UIControlEventTouchDragEnter = 1 << 4,
    UIControlEventTouchDragExit = 1 << 5,
    UIControlEventTouchUpInside = 1 << 6,
    UIControlEventTouchUpOutside = 1 << 7,
    UIControlEventTouchCancel = 1 << 8,
    UIControlEventValueChanged = 1 << 12,
    UIControlEventEditingDidBegin = 1 << 16,
    UIControlEventEditingChanged = 1 << 17,
    UIControlEventEditingDidEnd = 1 << 18,
    UIControlEventEditingDidEndOnExit = 1 << 19,
    UIControlEventAllTouchEvents = 0x00000fff,
    UIControlEventAllEditingEvents = 0x000f0000,
    UIControlEventAllEvents = 0xffffffff,
};

typedef NSInteger UIControlContentHorizontalAlignment;
enum {
    UIControlContentHorizontalAlignmentCenter = 0,
    UIControlContentHorizontalAlignmentLeft = 1,
    UIControlContentHorizontalAlignmentRight = 2,
    UIControlContentHorizontalAlignmentFill = 3,
    UIControlContentHorizontalAlignmentLeading = 4,
    UIControlContentHorizontalAlignmentTrailing = 5,
};

typedef NSInteger UIControlContentVerticalAlignment;
enum {
    UIControlContentVerticalAlignmentCenter = 0,
    UIControlContentVerticalAlignmentTop = 1,
    UIControlContentVerticalAlignmentBottom = 2,
    UIControlContentVerticalAlignmentFill = 3,
};

typedef NSInteger UIButtonType;
enum {
    UIButtonTypeCustom = 0,
    UIButtonTypeSystem = 1,
    UIButtonTypeDetailDisclosure = 2,
    UIButtonTypeInfoLight = 3,
    UIButtonTypeInfoDark = 4,
    UIButtonTypeContactAdd = 5,
    UIButtonTypeRoundedRect = 1,
};

typedef NSInteger UIViewContentMode;
enum {
    UIViewContentModeScaleToFill = 0,
    UIViewContentModeScaleAspectFit = 1,
    UIViewContentModeScaleAspectFill = 2,
    UIViewContentModeRedraw = 3,
    UIViewContentModeCenter = 4,
    UIViewContentModeTop = 5,
    UIViewContentModeBottom = 6,
    UIViewContentModeLeft = 7,
    UIViewContentModeRight = 8,
    UIViewContentModeTopLeft = 9,
    UIViewContentModeTopRight = 10,
    UIViewContentModeBottomLeft = 11,
    UIViewContentModeBottomRight = 12,
};

enum {
    UISegmentedControlNoSegment = -1,
};
enum {
    UIProgressViewStyleDefault = 0,
    UIProgressViewStyleBar = 1,
};
enum {
    UIActivityIndicatorViewStyleLarge = 101,
    UIActivityIndicatorViewStyleWhiteLarge = 0,
    UIActivityIndicatorViewStyleWhite = 1,
    UIActivityIndicatorViewStyleGray = 2,
    UIActivityIndicatorViewStyleMedium = 100,
};
enum {
    UITextBorderStyleNone = 0,
    UITextBorderStyleLine = 1,
    UITextBorderStyleBezel = 2,
    UITextBorderStyleRoundedRect = 3,
};
enum {
    UITextFieldViewModeNever = 0,
    UITextFieldViewModeWhileEditing = 1,
    UITextFieldViewModeUnlessEditing = 2,
    UITextFieldViewModeAlways = 3,
};
enum {
    UIKeyboardTypeDefault = 0,
    UIKeyboardTypeASCIICapable = 1,
    UIKeyboardTypeNumbersAndPunctuation = 2,
    UIKeyboardTypeURL = 3,
    UIKeyboardTypeNumberPad = 4,
    UIKeyboardTypePhonePad = 5,
    UIKeyboardTypeNamePhonePad = 6,
    UIKeyboardTypeEmailAddress = 7,
    UIKeyboardTypeDecimalPad = 8,
    UIKeyboardTypeTwitter = 9,
    UIKeyboardTypeWebSearch = 10,
};
enum {
    UIReturnKeyDefault = 0,
    UIReturnKeyGo = 1,
    UIReturnKeyGoogle = 2,
    UIReturnKeyJoin = 3,
    UIReturnKeyNext = 4,
    UIReturnKeyRoute = 5,
    UIReturnKeySearch = 6,
    UIReturnKeySend = 7,
    UIReturnKeyYahoo = 8,
    UIReturnKeyDone = 9,
    UIReturnKeyEmergencyCall = 10,
    UIReturnKeyContinue = 11,
};
enum {
    UITextAutocapitalizationTypeNone = 0,
    UITextAutocapitalizationTypeWords = 1,
    UITextAutocapitalizationTypeSentences = 2,
    UITextAutocapitalizationTypeAllCharacters = 3,
};
enum {
    UITextAutocorrectionTypeDefault = 0,
    UITextAutocorrectionTypeNo = 1,
    UITextAutocorrectionTypeYes = 2,
};
enum {
    UITextSpellCheckingTypeDefault = 0,
    UITextSpellCheckingTypeNo = 1,
    UITextSpellCheckingTypeYes = 2,
};
enum {
    UIKeyboardAppearanceDefault = 0,
    UIKeyboardAppearanceDark = 1,
    UIKeyboardAppearanceLight = 2,
};
enum {
    UIDataDetectorTypeNone = 0,
    UIDataDetectorTypePhoneNumber = 1 << 0,
    UIDataDetectorTypeLink = 1 << 1,
    UIDataDetectorTypeAddress = 1 << 2,
    UIDataDetectorTypeCalendarEvent = 1 << 3,
    UIDataDetectorTypeAll = 0xFFFFFFFF,
};
enum {
    UISwitchStyleAutomatic = 0,
    UISwitchStyleCheckbox = 1,
    UISwitchStyleSliding = 2,
};
enum {
    UIStackViewDistributionFill = 0,
    UIStackViewDistributionFillEqually = 1,
    UIStackViewDistributionFillProportionally = 2,
    UIStackViewDistributionEqualSpacing = 3,
    UIStackViewDistributionEqualCentering = 4,
};
enum {
    UIStackViewAlignmentFill = 0,
    UIStackViewAlignmentLeading = 1,
    UIStackViewAlignmentTop = 1,
    UIStackViewAlignmentCenter = 2,
    UIStackViewAlignmentTrailing = 3,
    UIStackViewAlignmentBottom = 3,
    UIStackViewAlignmentFirstBaseline = 4,
    UIStackViewAlignmentLastBaseline = 5,
};
enum {
    UILayoutConstraintAxisHorizontal = 0,
    UILayoutConstraintAxisVertical = 1,
};
enum {
    UIScrollViewIndicatorStyleDefault = 0,
    UIScrollViewIndicatorStyleBlack = 1,
    UIScrollViewIndicatorStyleWhite = 2,
};
enum {
    UIScrollViewKeyboardDismissModeNone = 0,
    UIScrollViewKeyboardDismissModeOnDrag = 1,
    UIScrollViewKeyboardDismissModeInteractive = 2,
};
enum {
    UIScrollViewContentInsetAdjustmentAutomatic = 0,
    UIScrollViewContentInsetAdjustmentScrollableAxes = 1,
    UIScrollViewContentInsetAdjustmentNever = 2,
    UIScrollViewContentInsetAdjustmentAlways = 3,
};

typedef NSUInteger UIViewAutoresizing;
enum {
    UIViewAutoresizingNone = 0,
    UIViewAutoresizingFlexibleLeftMargin = 1 << 0,
    UIViewAutoresizingFlexibleWidth = 1 << 1,
    UIViewAutoresizingFlexibleRightMargin = 1 << 2,
    UIViewAutoresizingFlexibleTopMargin = 1 << 3,
    UIViewAutoresizingFlexibleHeight = 1 << 4,
    UIViewAutoresizingFlexibleBottomMargin = 1 << 5,
};

typedef NSInteger UIImageRenderingMode;
enum {
    UIImageRenderingModeAutomatic = 0,
    UIImageRenderingModeAlwaysOriginal = 1,
    UIImageRenderingModeAlwaysTemplate = 2,
};

typedef NSInteger UIImageResizingMode;
enum {
    UIImageResizingModeTile = 0,
    UIImageResizingModeStretch = 1,
};

typedef NSInteger UIImageSymbolScale;
enum {
    UIImageSymbolScaleUnspecified = 0,
    UIImageSymbolScaleSmall = 1,
    UIImageSymbolScaleMedium = 2,
    UIImageSymbolScaleLarge = 3,
};

typedef double UIFontWeight;
#define UIFontWeightUltraLight (-0.8)
#define UIFontWeightThin (-0.6)
#define UIFontWeightLight (-0.4)
#define UIFontWeightRegular (0.0)
#define UIFontWeightMedium (0.23)
#define UIFontWeightSemibold (0.3)
#define UIFontWeightBold (0.4)
#define UIFontWeightHeavy (0.56)
#define UIFontWeightBlack (0.62)

typedef NSInteger UIUserInterfaceIdiom;
enum {
    UIUserInterfaceIdiomUnspecified = -1,
    UIUserInterfaceIdiomPhone = 0,
    UIUserInterfaceIdiomPad = 1,
};

typedef NSInteger UIDeviceOrientation;
enum {
    UIDeviceOrientationUnknown = 0,
    UIDeviceOrientationPortrait = 1,
    UIDeviceOrientationPortraitUpsideDown = 2,
    UIDeviceOrientationLandscapeLeft = 3,
    UIDeviceOrientationLandscapeRight = 4,
    UIDeviceOrientationFaceUp = 5,
    UIDeviceOrientationFaceDown = 6,
};

typedef NSInteger UIDeviceBatteryState;
enum {
    UIDeviceBatteryStateUnknown = 0,
    UIDeviceBatteryStateUnplugged = 1,
    UIDeviceBatteryStateCharging = 2,
    UIDeviceBatteryStateFull = 3,
};

typedef double UIWindowLevel;
#define UIWindowLevelNormal (0.0)
#define UIWindowLevelAlert (2000.0)
#define UIWindowLevelStatusBar (1000.0)

typedef NSUInteger UIAccessibilityTraits;
enum {
    UIAccessibilityTraitNone = 0,
    UIAccessibilityTraitButton = 1 << 0,
    UIAccessibilityTraitLink = 1 << 1,
    UIAccessibilityTraitImage = 1 << 2,
    UIAccessibilityTraitSelected = 1 << 3,
    UIAccessibilityTraitStaticText = 1 << 6,
    UIAccessibilityTraitHeader = 1 << 16,
};

@class UIColor;
@class UIFont;
@class UIFontDescriptor;
@class UIImage;
@class UIImageConfiguration;
@class UIImageSymbolConfiguration;
@class UIView;
@class UILabel;
@class UIControl;
@class UIButton;
@class UIImageView;
@class UIScreen;
@class UIDevice;
@class UIWindow;
@class UIViewController;
@class UINavigationItem;
@class UITabBarItem;
@class UIBarItem;
@class UIBarButtonItem;
@class UIGestureRecognizer;
@class UIEvent;
@class UITouch;
@class UIPress;
typedef double NSTimeInterval;
@class NSLayoutConstraint;
@class NSLayoutAnchor;
@class NSAttributedString;
@class NSData;
@class NSSet;
@class NSBundle;
@class UITraitCollection;
@class UIWindowScene;
@class UIScrollView;
@class UINavigationBar;
@class UIToolbar;
@class UITabBar;
@class UINavigationController;
@class UITabBarController;
@class UITableView;
@class UITableViewCell;
@class UICollectionView;
@class UICollectionViewCell;
@class UICollectionReusableView;
@class UICollectionViewLayout;
@class UICollectionViewFlowLayout;
@class UICollectionViewLayoutAttributes;
@class UILayoutGuide;
@class UINib;
@class UIStoryboard;
@class UIStoryboardSegue;
@class NSIndexSet;

// --- Host presentation bridge ---------------------------------
//
// Implemented host-side in crates/android-bridge/src/
// guest_uikit.rs. View kinds: 0 UIView, 1 UILabel,
// 2 UIButton, 3 UIImageView, 4 UIWindow, 5 UIControl.
// Image kinds: 0 none, 1 symbol, 2 named, 3 data token.

void IOSGuestViewCreated(id view, NSInteger kind, double x, double y,
                         double width, double height);
void IOSGuestViewSetFrame(id view, double x, double y, double width, double height);
void IOSGuestViewAddSubview(id parent, id child);
void IOSGuestViewInsertSubview(id parent, id child, NSInteger index);
void IOSGuestViewRemoveFromSuperview(id view);
void IOSGuestViewSetBackgroundColor(id view, double r, double g, double b,
                                    double a, NSInteger has);
void IOSGuestViewSetAlpha(id view, double alpha);
void IOSGuestViewSetHidden(id view, NSInteger hidden);
void IOSGuestViewSetTag(id view, NSInteger tag);
void IOSGuestViewSetNeedsDisplay(id view);
void IOSGuestViewSetTintColor(id view, double r, double g, double b,
                              double a, NSInteger has);
void IOSGuestViewSetTransform(id view, double a, double b, double c,
                              double d, double tx, double ty);
// QuartzCore slice: the view's layer bounds origin syncs
// through the layer bridge (host layer bounds origin
// offsets sublayer rendering).
void IOSGuestLayerSetBounds(id layer, double x, double y, double width,
                            double height);
UIEdgeInsets IOSGuestViewSafeAreaInsets(id view);
void IOSGuestLabelSetText(id view, const char *utf8);
void IOSGuestLabelSetFont(id view, double size, double weight,
                          NSInteger italic, NSInteger mono);
void IOSGuestLabelSetTextColor(id view, double r, double g, double b,
                               double a, NSInteger has);
void IOSGuestLabelSetAlignment(id view, NSInteger alignment);
void IOSGuestLabelSetNumberOfLines(id view, NSInteger lines);
void IOSGuestButtonSetTitle(id view, const char *utf8, NSInteger state);
void IOSGuestButtonSetTitleColor(id view, double r, double g, double b,
                                 double a, NSInteger has, NSInteger state);
void IOSGuestButtonSetImage(id view, const char *name, double pointSize,
                            double weight, NSInteger scale, NSInteger kind,
                            NSInteger state, unsigned long token);
void IOSGuestButtonAddTarget(id view, id target, const char *selector,
                             NSInteger events);
void IOSGuestButtonRemoveTarget(id view, id target, const char *selector,
                                NSInteger events);
void IOSGuestImageViewSetImage(id view, const char *name, double pointSize,
                               double weight, NSInteger scale, NSInteger kind,
                               unsigned long token);
void IOSGuestControlSetEnabled(id view, NSInteger enabled);
void IOSGuestViewControllerSetView(id viewController, id view);
// Nib/storyboard bridge (host: crates/android-bridge/src/
// guest_nib.rs). Ops: 1 instantiate by name, 2 instantiate
// from data, 3 top-level object at index, 4 storyboard
// initial view controller, 5 storyboard scene by id,
// 6 perform segue. Returns count or object address.
long IOSGuestNibBridge(long op, long a, long b, long c);
void IOSGuestWindowSetRoot(id window, id viewController);
void IOSGuestWindowMakeKeyAndVisible(id window);
void IOSGuestWindowMakeKey(id window);

// Slice 2: containers. View kinds 6 UIScrollView,
// 7 UITableView, 8 UITableViewCell, 9 UICollectionView,
// 10 UICollectionViewCell, 11 UICollectionReusableView,
// 12 UINavigationBar, 13 UITabBar, 14 UIToolbar.
void IOSGuestDrainPending(void);
void IOSGuestNavPush(id nav, id viewController, NSInteger animated);
void IOSGuestNavPop(id nav, NSInteger animated);
void IOSGuestNavPopTo(id nav, id viewController, NSInteger animated);
void IOSGuestNavPopToRoot(id nav, NSInteger animated);
void IOSGuestNavSetStack(id nav, const id *viewControllers, NSInteger count,
                         NSInteger animated);
void IOSGuestNavSetBarHidden(id nav, NSInteger hidden, NSInteger animated);
void IOSGuestNavSetToolbarHidden(id nav, NSInteger hidden, NSInteger animated);
void IOSGuestNavLinkBar(id nav, id bar, id toolbar);
void IOSGuestTabSetControllers(id tab, const id *viewControllers,
                               NSInteger count, NSInteger animated);
void IOSGuestTabSelect(id tab, NSInteger index);
void IOSGuestTabLinkBar(id tab, id bar);
void IOSGuestViewControllerSetTitle(id viewController, const char *utf8);
void IOSGuestViewControllerSetTabItem(id viewController, const char *title,
                                      const char *badge, NSInteger hasBadge);
void IOSGuestViewControllerSetTabItemImage(id viewController, NSInteger selected,
                                           const char *name, double pointSize,
                                           double weight, NSInteger scale,
                                           NSInteger kind, unsigned long token);
void IOSGuestNavItemSetTitle(id viewController, const char *utf8,
                             NSInteger hasTitle);
void IOSGuestNavItemSetBackTitle(id viewController, const char *utf8,
                                 NSInteger hasItem);
void IOSGuestNavItemSetHidesBack(id viewController, NSInteger hides);
void IOSGuestNavItemSetBarItem(id viewController, NSInteger side,
                               const char *title, NSInteger systemItem,
                               NSInteger style, id target, const char *action);
void IOSGuestNavItemSetBarItemImage(id viewController, NSInteger side,
                                    const char *name, double pointSize,
                                    double weight, NSInteger scale,
                                    NSInteger kind, unsigned long token);
void IOSGuestNavItemClearBarItem(id viewController, NSInteger side);
void IOSGuestTableCellRegister(id cell, id table, NSInteger section,
                               NSInteger row);
void IOSGuestTableCellUnregister(id cell);
void IOSGuestCollectionCellRegister(id cell, id collection, NSInteger section,
                                    NSInteger item);
void IOSGuestCollectionCellUnregister(id cell);
void IOSGuestScrollSetContentSize(id view, double width, double height);
void IOSGuestScrollSetContentOffset(id view, double x, double y);
CGRect IOSGuestViewSyncFrame(id view);
void IOSGuestBarSetBarTintColor(id bar, double r, double g, double b,
                                double a, NSInteger has);
// Color travels packed (0xRRGGBBAA): the bridge gate carries
// eight FP registers, so the draw call keeps six FP args.
void IOSGuestStringDraw(const char *utf8, double x, double y, double width,
                        double height, NSInteger inRect, double size,
                        double weight, NSInteger italic, NSInteger mono,
                        unsigned int rgba, NSInteger alignment);
CGSize IOSGuestStringSize(const char *utf8, double size, double weight,
                          NSInteger italic, NSInteger mono);
// Slice 3: controls, text input, stack, scroll depth, picker.
// Image arguments pack like the button image bridge: name,
// point size, weight, symbol scale, image kind, state, token.
void IOSGuestControlSetState(id view, NSInteger selected, NSInteger highlighted);
void IOSGuestSwitchSetOn(id view, NSInteger on);
void IOSGuestSwitchSetTint(id view, NSInteger which, double r, double g,
                           double b, double a, NSInteger has);
void IOSGuestSwitchSetImage(id view, NSInteger which, const char *name,
                            double pointSize, double weight, NSInteger scale,
                            NSInteger kind, unsigned long token);
void IOSGuestSwitchSetStyle(id view, NSInteger style);
void IOSGuestSliderSetValue(id view, double value);
void IOSGuestSliderSetRange(id view, double minimum, double maximum);
void IOSGuestSliderSetContinuous(id view, NSInteger continuous);
void IOSGuestSliderSetTint(id view, NSInteger which, double r, double g,
                           double b, double a, NSInteger has);
void IOSGuestSliderSetImage(id view, NSInteger which, const char *name,
                            double pointSize, double weight, NSInteger scale,
                            NSInteger kind, NSInteger state,
                            unsigned long token);
void IOSGuestStepperSetValue(id view, double value);
void IOSGuestStepperSetProps(id view, double minimum, double maximum,
                             double step, NSInteger wraps,
                             NSInteger autorepeat, NSInteger continuous);
void IOSGuestStepperSetImage(id view, NSInteger which, const char *name,
                             double pointSize, double weight, NSInteger scale,
                             NSInteger kind, NSInteger state,
                             unsigned long token);
void IOSGuestSegmentedSetCount(id view, NSInteger count);
void IOSGuestSegmentedSetTitle(id view, NSInteger index, const char *utf8,
                               NSInteger has);
void IOSGuestSegmentedSetImage(id view, NSInteger index, const char *name,
                               double pointSize, double weight,
                               NSInteger scale, NSInteger kind,
                               unsigned long token);
void IOSGuestSegmentedSetWidth(id view, NSInteger index, double width);
void IOSGuestSegmentedSetEnabled(id view, NSInteger index, NSInteger enabled);
void IOSGuestSegmentedSetSelected(id view, NSInteger index);
void IOSGuestSegmentedSetProps(id view, NSInteger momentary,
                               NSInteger apportions);
void IOSGuestSegmentedSetTint(id view, NSInteger which, double r, double g,
                              double b, double a, NSInteger has);
void IOSGuestProgressSet(id view, double progress);
void IOSGuestProgressSetStyle(id view, NSInteger style);
void IOSGuestProgressSetTint(id view, NSInteger which, double r, double g,
                             double b, double a, NSInteger has);
void IOSGuestProgressSetImage(id view, NSInteger which, const char *name,
                              double pointSize, double weight,
                              NSInteger scale, NSInteger kind,
                              unsigned long token);
void IOSGuestIndicatorSet(id view, NSInteger style, NSInteger animating,
                          NSInteger hidesWhenStopped);
void IOSGuestIndicatorSetColor(id view, double r, double g, double b,
                               double a, NSInteger has);
void IOSGuestTextFieldSetText(id view, const char *utf8);
void IOSGuestTextFieldSetPlaceholder(id view, const char *utf8,
                                     NSInteger has);
void IOSGuestTextFieldSetFont(id view, double size, double weight,
                              NSInteger italic, NSInteger mono);
void IOSGuestTextFieldSetTextColor(id view, double r, double g, double b,
                                   double a, NSInteger has);
void IOSGuestTextFieldSetPropsA(id view, NSInteger alignment,
                                NSInteger borderStyle, NSInteger secure,
                                NSInteger keyboardType, NSInteger returnKey,
                                NSInteger clearButtonMode,
                                NSInteger clearsOnBegin);
void IOSGuestTextFieldSetPropsB(id view, NSInteger autocapitalization,
                                NSInteger autocorrection, NSInteger spellChecking,
                                NSInteger adjustsFont, NSInteger enablesReturnKey,
                                NSInteger keyboardAppearance,
                                double minimumFontSize);
void IOSGuestTextFieldSetSideView(id view, NSInteger side, id child,
                                  NSInteger mode);
void IOSGuestTextViewSetText(id view, const char *utf8);
void IOSGuestTextViewSetFont(id view, double size, double weight,
                             NSInteger italic, NSInteger mono);
void IOSGuestTextViewSetTextColor(id view, double r, double g, double b,
                                  double a, NSInteger has);
void IOSGuestTextViewSetProps(id view, NSInteger alignment, NSInteger editable,
                              NSInteger selectable, NSInteger dataDetector,
                              NSInteger clearsOnInsertion,
                              NSInteger allowsEditingAttrs, double insetTop,
                              double insetLeft, double insetBottom,
                              double insetRight);
void IOSGuestTextViewSetKeyboardProps(id view, NSInteger keyboardType,
                                      NSInteger returnKey,
                                      NSInteger autocapitalization,
                                      NSInteger autocorrection,
                                      NSInteger spellChecking, NSInteger secure,
                                      NSInteger enablesReturnKey);
void IOSGuestTextSetDelegate(id view, id delegate, NSInteger isTextView);
void IOSGuestTextSetSelectedRange(id view, NSInteger location,
                                  NSInteger length, NSInteger isTextView);
NSInteger IOSGuestTextBecomeFirstResponder(id view);
NSInteger IOSGuestTextResignFirstResponder(id view);
void IOSGuestStackSetProps(id view, NSInteger axis, double spacing,
                           NSInteger distribution, NSInteger alignment,
                           NSInteger baselineRelative,
                           NSInteger marginsRelative);
void IOSGuestStackAddArranged(id view, id child, NSInteger index);
void IOSGuestStackRemoveArranged(id view, id child);
void IOSGuestStackSetCustomSpacing(id view, id child, double spacing);
void IOSGuestScrollSetDelegate(id view, id delegate);
void IOSGuestScrollSetPropsA(id view, NSInteger paging, NSInteger bounces,
                             NSInteger alwaysVertical, NSInteger alwaysHorizontal,
                             NSInteger scrollEnabled, NSInteger showsVertical,
                             NSInteger showsHorizontal);
void IOSGuestScrollSetPropsB(id view, NSInteger indicatorStyle,
                             double decelerationRate, NSInteger keyboardDismissMode,
                             NSInteger adjustmentBehavior,
                             NSInteger directionalLock, NSInteger delaysTouches,
                             NSInteger canCancelTouches);
void IOSGuestScrollSetInset(id view, double top, double left, double bottom,
                            double right);
void IOSGuestScrollSetZoom(id view, double scale, NSInteger animated);
void IOSGuestScrollSetZoomRange(id view, double minimum, double maximum,
                                NSInteger bouncesZoom);
void IOSGuestScrollSetRefresh(id view, id refreshControl);
void IOSGuestPickerSetRefs(id view, id dataSource, id delegate);
// titles points at a guest array of `count` UTF-8 C strings
// (empty entries mean no title for that row).
void IOSGuestPickerSetComponent(id view, NSInteger component, NSInteger count,
                                const char *const *titles, double width,
                                double rowHeight);
void IOSGuestPickerSetSelected(id view, NSInteger row, NSInteger component);
void IOSGuestPickerSetShows(id view, NSInteger shows);
// Gestures + text depth slice. Gesture kinds: 0 tap,
// 1 longPress, 2 pan, 3 swipe, 4 pinch, 5 rotation,
// 6 screenEdgePan, 7 hover.
// Gesture/text-depth bridge: one multiplexed C function
// (host C-function index 256; the stub table caps at
// 1024 slots and the ranges above are taken). Ops:
// 0 created, 1 addTarget, 2 removeTarget, 3 propsA
// (bit-packed bools + delegate), 4 propsB, 5 propsC,
// 6 propsD, 7 setName, 8 viewAddGesture,
// 9 viewRemoveGesture, 10 requireFail, 11 setTranslation,
// 12 setScaleRotation, 13 reset, 14 textSetAccessory,
// 15 textScrollToSelection.
void IOSGuestGestureBridge(long op, void *a, void *b,
                           const char *c, long d, long e,
                           long f, long g, double v0, double v1);

static inline void IOSGuestGestureCreated(void *self, long kind) {
    IOSGuestGestureBridge(0, self, 0, 0, kind, 0, 0, 0, 0.0, 0.0);
}
static inline void IOSGuestGestureAddTarget(void *self, void *target,
                                            const char *action) {
    IOSGuestGestureBridge(1, self, target, action, 0, 0, 0, 0, 0.0, 0.0);
}
static inline void IOSGuestGestureRemoveTarget(void *self, void *target,
                                               const char *action,
                                               long hasSelector) {
    IOSGuestGestureBridge(2, self, target, action, hasSelector, 0, 0, 0, 0.0, 0.0);
}
static inline void IOSGuestGestureSetPropsA(void *self, long enabled,
                                            long cancels, long delaysBegan,
                                            long delaysEnded,
                                            long requiresExclusive,
                                            void *delegate) {
    long bits = (enabled ? 1 : 0) | (cancels ? 2 : 0) |
                (delaysBegan ? 4 : 0) | (delaysEnded ? 8 : 0) |
                (requiresExclusive ? 16 : 0);
    IOSGuestGestureBridge(3, self, delegate, 0, bits, 0, 0, 0, 0.0, 0.0);
}
static inline void IOSGuestGestureSetPropsB(void *self, long tapsRequired,
                                            long touchesRequired,
                                            long minimumTouches,
                                            long maximumTouches) {
    IOSGuestGestureBridge(4, self, 0, 0, tapsRequired, touchesRequired,
                          minimumTouches, maximumTouches, 0.0, 0.0);
}
static inline void IOSGuestGestureSetPropsC(void *self, double duration,
                                            double allowableMovement) {
    IOSGuestGestureBridge(5, self, 0, 0, 0, 0, 0, 0, duration,
                          allowableMovement);
}
static inline void IOSGuestGestureSetPropsD(void *self, long direction,
                                            long edges, long buttonMask) {
    IOSGuestGestureBridge(6, self, 0, 0, direction, edges, buttonMask, 0, 0.0, 0.0);
}
static inline void IOSGuestGestureSetName(void *self, const char *name,
                                          long has) {
    IOSGuestGestureBridge(7, self, 0, name, has, 0, 0, 0, 0.0, 0.0);
}
static inline void IOSGuestViewAddGesture(void *view, void *recognizer) {
    IOSGuestGestureBridge(8, view, recognizer, 0, 0, 0, 0, 0, 0.0, 0.0);
}
static inline void IOSGuestViewRemoveGesture(void *view, void *recognizer) {
    IOSGuestGestureBridge(9, view, recognizer, 0, 0, 0, 0, 0, 0.0, 0.0);
}
static inline void IOSGuestGestureRequireFail(void *self, void *other) {
    IOSGuestGestureBridge(10, self, other, 0, 0, 0, 0, 0, 0.0, 0.0);
}
static inline void IOSGuestGestureSetTranslation(void *self, double x,
                                                 double y) {
    IOSGuestGestureBridge(11, self, 0, 0, 0, 0, 0, 0, x, y);
}
static inline void IOSGuestGestureSetScaleRotation(void *self, double scale,
                                                   double rotation) {
    IOSGuestGestureBridge(12, self, 0, 0, 0, 0, 0, 0, scale, rotation);
}
static inline void IOSGuestGestureReset(void *self) {
    IOSGuestGestureBridge(13, self, 0, 0, 0, 0, 0, 0, 0.0, 0.0);
}
static inline void IOSGuestTextSetAccessory(void *self, void *accessory,
                                            long isTextView) {
    IOSGuestGestureBridge(14, self, accessory, 0, isTextView, 0, 0, 0, 0.0, 0.0);
}
static inline void IOSGuestTextScrollToSelection(void *self) {
    IOSGuestGestureBridge(15, self, 0, 0, 0, 0, 0, 0, 0.0, 0.0);
}
NSInteger IOSGuestNamedImageSize(const char *name, double *width, double *height);
unsigned long IOSGuestImageFromNSData(id data, double scale,
                                      double *width, double *height);
int IOSGuestApplicationMain(int argc, char **argv, id principalClassName,
                            id delegateClassName);

int UIApplicationMain(int argc, char **argv, NSString *principalClassName,
                      NSString *delegateClassName);

// --- UIResponder ----------------------------------------------

@interface UIResponder : NSObject
- (UIResponder *)nextResponder;
- (BOOL)canBecomeFirstResponder;
- (BOOL)becomeFirstResponder;
- (BOOL)canResignFirstResponder;
- (BOOL)resignFirstResponder;
- (BOOL)isFirstResponder;
- (id)targetForAction:(SEL)action withSender:(id)sender;
- (void)touchesBegan:(NSSet *)touches withEvent:(UIEvent *)event;
- (void)touchesMoved:(NSSet *)touches withEvent:(UIEvent *)event;
- (void)touchesEnded:(NSSet *)touches withEvent:(UIEvent *)event;
- (void)touchesCancelled:(NSSet *)touches withEvent:(UIEvent *)event;
- (UIView *)inputView;
- (UIView *)inputAccessoryView;
@end

// --- UIView ---------------------------------------------------

@class CALayer;

@interface UIView : UIResponder {
@public
    CGRect _frame;
    CGPoint _boundsOrigin;
    CGFloat _alpha;
    BOOL _hidden;
    NSInteger _tag;
    UIColor *_backgroundColor;
    UIView *_superview;
    NSMutableArray *_subviews;
    BOOL _clipsToBounds;
    BOOL _userInteractionEnabled;
    NSInteger _contentMode;
    CGFloat _huggingHorizontal;
    CGFloat _huggingVertical;
    CGFloat _compressionHorizontal;
    CGFloat _compressionVertical;
    BOOL _opaque;
    NSUInteger _autoresizingMask;
    BOOL _autoresizesSubviews;
    BOOL _translatesAutoresizingMaskIntoConstraints;
    UIColor *_tintColor;
    NSInteger _tintAdjustmentMode;
    CGAffineTransform _transform;
    UIEdgeInsets _layoutMargins;
    BOOL _preservesSuperviewLayoutMargins;
    NSMutableArray *_gestureRecognizers;
    NSMutableArray *_constraints;
    BOOL _multipleTouchEnabled;
    BOOL _exclusiveTouch;
    NSInteger _semanticContentAttribute;
    BOOL _needsDisplay;
    NSString *_accessibilityLabel;
    NSString *_accessibilityHint;
    NSString *_accessibilityValue;
    NSString *_accessibilityIdentifier;
    UIAccessibilityTraits _accessibilityTraits;
    BOOL _isAccessibilityElement;
    BOOL _accessibilityElementsHidden;
    NSInteger _restorationIdentifierSet;
    NSString *_restorationIdentifier;
    CALayer *_layer;
}
- (id)initWithFrame:(CGRect)frame;
- (CGRect)frame;
- (void)setFrame:(CGRect)frame;
- (CGRect)bounds;
- (void)setBounds:(CGRect)bounds;
- (CGPoint)center;
- (void)setCenter:(CGPoint)center;
- (CGAffineTransform)transform;
- (void)setTransform:(CGAffineTransform)transform;
- (CGFloat)alpha;
- (void)setAlpha:(CGFloat)alpha;
- (BOOL)isHidden;
- (void)setHidden:(BOOL)hidden;
- (NSInteger)tag;
- (void)setTag:(NSInteger)tag;
- (UIColor *)backgroundColor;
- (void)setBackgroundColor:(UIColor *)color;
- (UIView *)superview;
- (NSArray *)subviews;
- (UIWindow *)window;
- (void)addSubview:(UIView *)view;
- (void)insertSubview:(UIView *)view atIndex:(NSInteger)index;
- (void)insertSubview:(UIView *)view belowSubview:(UIView *)siblingSubview;
- (void)insertSubview:(UIView *)view aboveSubview:(UIView *)siblingSubview;
- (void)bringSubviewToFront:(UIView *)view;
- (void)sendSubviewToBack:(UIView *)view;
- (void)exchangeSubviewAtIndex:(NSInteger)index1 withSubviewAtIndex:(NSInteger)index2;
- (void)removeFromSuperview;
- (BOOL)isDescendantOfView:(UIView *)view;
- (UIView *)viewWithTag:(NSInteger)tag;
- (void)didAddSubview:(UIView *)subview;
- (void)willRemoveSubview:(UIView *)subview;
- (void)willMoveToSuperview:(UIView *)newSuperview;
- (void)didMoveToSuperview;
- (void)willMoveToWindow:(UIWindow *)newWindow;
- (void)didMoveToWindow;
- (CGPoint)convertPoint:(CGPoint)point toView:(UIView *)view;
- (CGPoint)convertPoint:(CGPoint)point fromView:(UIView *)view;
- (CGRect)convertRect:(CGRect)rect toView:(UIView *)view;
- (CGRect)convertRect:(CGRect)rect fromView:(UIView *)view;
- (UIView *)hitTest:(CGPoint)point withEvent:(UIEvent *)event;
- (BOOL)pointInside:(CGPoint)point withEvent:(UIEvent *)event;
- (CGSize)sizeThatFits:(CGSize)size;
- (void)sizeToFit;
- (CGFloat)contentHuggingPriorityForAxis:(NSInteger)axis;
- (void)setContentHuggingPriority:(CGFloat)priority forAxis:(NSInteger)axis;
- (CGFloat)contentCompressionResistancePriorityForAxis:(NSInteger)axis;
- (void)setContentCompressionResistancePriority:(CGFloat)priority forAxis:(NSInteger)axis;
- (CGSize)intrinsicContentSize;
- (CGSize)systemLayoutSizeFittingSize:(CGSize)targetSize;
- (void)invalidateIntrinsicContentSize;
- (void)setNeedsLayout;
- (void)layoutIfNeeded;
- (void)layoutSubviews;
- (void)setNeedsDisplay;
- (void)setNeedsDisplayInRect:(CGRect)rect;
- (void)drawRect:(CGRect)rect;
- (BOOL)clipsToBounds;
- (void)setClipsToBounds:(BOOL)clips;
- (BOOL)isUserInteractionEnabled;
- (void)setUserInteractionEnabled:(BOOL)enabled;
- (BOOL)isMultipleTouchEnabled;
- (void)setMultipleTouchEnabled:(BOOL)enabled;
- (BOOL)isExclusiveTouch;
- (void)setExclusiveTouch:(BOOL)exclusive;
- (UIViewContentMode)contentMode;
- (void)setContentMode:(UIViewContentMode)mode;
- (BOOL)isOpaque;
- (void)setOpaque:(BOOL)opaque;
- (UIViewAutoresizing)autoresizingMask;
- (void)setAutoresizingMask:(UIViewAutoresizing)mask;
- (BOOL)autoresizesSubviews;
- (void)setAutoresizesSubviews:(BOOL)autoresizes;
- (BOOL)translatesAutoresizingMaskIntoConstraints;
- (void)setTranslatesAutoresizingMaskIntoConstraints:(BOOL)translates;
- (UIColor *)tintColor;
- (void)setTintColor:(UIColor *)color;
- (NSInteger)tintAdjustmentMode;
- (void)setTintAdjustmentMode:(NSInteger)mode;
- (void)tintColorDidChange;
- (UIEdgeInsets)layoutMargins;
- (void)setLayoutMargins:(UIEdgeInsets)margins;
- (UIEdgeInsets)directionalLayoutMargins;
- (void)setDirectionalLayoutMargins:(UIEdgeInsets)margins;
- (UIEdgeInsets)safeAreaInsets;
- (BOOL)preservesSuperviewLayoutMargins;
- (void)setPreservesSuperviewLayoutMargins:(BOOL)preserves;
- (NSArray *)gestureRecognizers;
- (void)addGestureRecognizer:(UIGestureRecognizer *)recognizer;
- (void)removeGestureRecognizer:(UIGestureRecognizer *)recognizer;
- (NSArray *)constraints;
- (void)addConstraint:(NSLayoutConstraint *)constraint;
- (void)addConstraints:(NSArray *)constraints;
- (void)removeConstraint:(NSLayoutConstraint *)constraint;
- (void)removeConstraints:(NSArray *)constraints;
- (BOOL)endEditing:(BOOL)force;
- (NSString *)accessibilityLabel;
- (void)setAccessibilityLabel:(NSString *)label;
- (NSString *)accessibilityHint;
- (void)setAccessibilityHint:(NSString *)hint;
- (NSString *)accessibilityValue;
- (void)setAccessibilityValue:(NSString *)value;
- (NSString *)accessibilityIdentifier;
- (void)setAccessibilityIdentifier:(NSString *)identifier;
- (UIAccessibilityTraits)accessibilityTraits;
- (void)setAccessibilityTraits:(UIAccessibilityTraits)traits;
- (BOOL)isAccessibilityElement;
- (void)setIsAccessibilityElement:(BOOL)element;
- (BOOL)accessibilityElementsHidden;
- (void)setAccessibilityElementsHidden:(BOOL)hidden;
- (NSString *)restorationIdentifier;
- (void)setRestorationIdentifier:(NSString *)identifier;
- (NSInteger)semanticContentAttribute;
- (void)setSemanticContentAttribute:(NSInteger)attribute;
- (CALayer *)layer;
+ (Class)layerClass;
@end

// --- UILabel --------------------------------------------------

@interface UILabel : UIView {
@public
    NSString *_text;
    UIFont *_font;
    UIColor *_textColor;
    NSTextAlignment _textAlignment;
    NSInteger _numberOfLines;
    NSLineBreakMode _lineBreakMode;
    BOOL _adjustsFontSizeToFitWidth;
    CGFloat _minimumScaleFactor;
    NSInteger _baselineAdjustment;
    UIColor *_highlightedTextColor;
    UIColor *_shadowColor;
    CGSize _shadowOffset;
    BOOL _highlighted;
    BOOL _enabled;
    CGFloat _preferredMaxLayoutWidth;
}
- (NSString *)text;
- (void)setText:(NSString *)text;
- (UIFont *)font;
- (void)setFont:(UIFont *)font;
- (UIColor *)textColor;
- (void)setTextColor:(UIColor *)color;
- (NSTextAlignment)textAlignment;
- (void)setTextAlignment:(NSTextAlignment)alignment;
- (NSInteger)numberOfLines;
- (void)setNumberOfLines:(NSInteger)lines;
- (NSLineBreakMode)lineBreakMode;
- (void)setLineBreakMode:(NSLineBreakMode)mode;
- (BOOL)adjustsFontSizeToFitWidth;
- (void)setAdjustsFontSizeToFitWidth:(BOOL)adjusts;
- (CGFloat)minimumScaleFactor;
- (void)setMinimumScaleFactor:(CGFloat)factor;
- (NSInteger)baselineAdjustment;
- (void)setBaselineAdjustment:(NSInteger)adjustment;
- (UIColor *)highlightedTextColor;
- (void)setHighlightedTextColor:(UIColor *)color;
- (UIColor *)shadowColor;
- (void)setShadowColor:(UIColor *)color;
- (CGSize)shadowOffset;
- (void)setShadowOffset:(CGSize)offset;
- (BOOL)isHighlighted;
- (void)setHighlighted:(BOOL)highlighted;
- (BOOL)isEnabled;
- (void)setEnabled:(BOOL)enabled;
- (CGFloat)preferredMaxLayoutWidth;
- (void)setPreferredMaxLayoutWidth:(CGFloat)width;
- (NSAttributedString *)attributedText;
- (void)setAttributedText:(NSAttributedString *)text;
- (CGRect)textRectForBounds:(CGRect)bounds limitedToNumberOfLines:(NSInteger)lines;
- (void)drawTextInRect:(CGRect)rect;
@end

// --- UIControl ------------------------------------------------

@interface UIControl : UIView {
@public
    BOOL _enabled;
    BOOL _selected;
    BOOL _highlighted;
    NSInteger _contentHorizontalAlignment;
    NSInteger _contentVerticalAlignment;
    NSMutableArray *_targetActions;
    BOOL _tracking;
    BOOL _touchInside;
}
- (BOOL)isEnabled;
- (void)setEnabled:(BOOL)enabled;
- (BOOL)isSelected;
- (void)setSelected:(BOOL)selected;
- (BOOL)isHighlighted;
- (void)setHighlighted:(BOOL)highlighted;
- (UIControlState)state;
- (BOOL)isTracking;
- (BOOL)isTouchInside;
- (NSInteger)contentHorizontalAlignment;
- (void)setContentHorizontalAlignment:(NSInteger)alignment;
- (NSInteger)contentVerticalAlignment;
- (void)setContentVerticalAlignment:(NSInteger)alignment;
- (void)addTarget:(id)target action:(SEL)action forControlEvents:(UIControlEvents)events;
- (void)removeTarget:(id)target action:(SEL)action forControlEvents:(UIControlEvents)events;
- (NSArray *)allTargets;
- (UIControlEvents)allControlEvents;
- (NSArray *)actionsForTarget:(id)target forControlEvent:(UIControlEvents)event;
- (void)sendActionsForControlEvents:(UIControlEvents)events;
- (void)sendAction:(SEL)action to:(id)target forEvent:(UIEvent *)event;
- (BOOL)beginTrackingWithTouch:(UITouch *)touch withEvent:(UIEvent *)event;
- (BOOL)continueTrackingWithTouch:(UITouch *)touch withEvent:(UIEvent *)event;
- (void)endTrackingWithTouch:(UITouch *)touch withEvent:(UIEvent *)event;
- (void)cancelTrackingWithEvent:(UIEvent *)event;
@end

// --- UIButton -------------------------------------------------

@interface UIButton : UIControl {
@public
    UIButtonType _buttonType;
    NSString *_titleNormal;
    NSString *_titleHighlighted;
    NSString *_titleSelected;
    NSString *_titleDisabled;
    UIColor *_titleColorNormal;
    UIColor *_titleColorHighlighted;
    UIColor *_titleColorSelected;
    UIColor *_titleColorDisabled;
    UIColor *_titleShadowColorNormal;
    UIImage *_imageNormal;
    UIImage *_imageHighlighted;
    UIImage *_imageSelected;
    UIImage *_imageDisabled;
    UIImage *_backgroundImageNormal;
    UILabel *_titleLabel;
    UIImageView *_imageView;
    UIEdgeInsets _contentEdgeInsets;
    UIEdgeInsets _titleEdgeInsets;
    UIEdgeInsets _imageEdgeInsets;
    BOOL _adjustsImageWhenHighlighted;
    BOOL _adjustsImageWhenDisabled;
    BOOL _showsTouchWhenHighlighted;
    BOOL _reversesTitleShadowWhenHighlighted;
}
+ (UIButton *)buttonWithType:(UIButtonType)type;
- (UIButtonType)buttonType;
- (void)setTitle:(NSString *)title forState:(UIControlState)state;
- (NSString *)titleForState:(UIControlState)state;
- (void)setTitleColor:(UIColor *)color forState:(UIControlState)state;
- (UIColor *)titleColorForState:(UIControlState)state;
- (void)setTitleShadowColor:(UIColor *)color forState:(UIControlState)state;
- (UIColor *)titleShadowColorForState:(UIControlState)state;
- (void)setImage:(UIImage *)image forState:(UIControlState)state;
- (UIImage *)imageForState:(UIControlState)state;
- (void)setBackgroundImage:(UIImage *)image forState:(UIControlState)state;
- (UIImage *)backgroundImageForState:(UIControlState)state;
- (void)setAttributedTitle:(NSAttributedString *)title forState:(UIControlState)state;
- (NSAttributedString *)attributedTitleForState:(UIControlState)state;
- (UILabel *)titleLabel;
- (UIImageView *)imageView;
- (NSString *)currentTitle;
- (UIColor *)currentTitleColor;
- (UIImage *)currentImage;
- (UIEdgeInsets)contentEdgeInsets;
- (void)setContentEdgeInsets:(UIEdgeInsets)insets;
- (UIEdgeInsets)titleEdgeInsets;
- (void)setTitleEdgeInsets:(UIEdgeInsets)insets;
- (UIEdgeInsets)imageEdgeInsets;
- (void)setImageEdgeInsets:(UIEdgeInsets)insets;
- (BOOL)adjustsImageWhenHighlighted;
- (void)setAdjustsImageWhenHighlighted:(BOOL)adjusts;
- (BOOL)adjustsImageWhenDisabled;
- (void)setAdjustsImageWhenDisabled:(BOOL)adjusts;
- (BOOL)showsTouchWhenHighlighted;
- (void)setShowsTouchWhenHighlighted:(BOOL)shows;
- (BOOL)reversesTitleShadowWhenHighlighted;
- (void)setReversesTitleShadowWhenHighlighted:(BOOL)reverses;
- (void)press;
@end

// --- UISwitch -------------------------------------------------

@interface UISwitch : UIControl {
@public
    BOOL _on;
    UIColor *_onTintColor;
    UIColor *_thumbTintColor;
    UIImage *_onImage;
    UIImage *_offImage;
    NSInteger _preferredStyle;
}
- (BOOL)isOn;
- (void)setOn:(BOOL)on;
- (void)setOn:(BOOL)on animated:(BOOL)animated;
- (UIColor *)onTintColor;
- (void)setOnTintColor:(UIColor *)color;
- (UIColor *)thumbTintColor;
- (void)setThumbTintColor:(UIColor *)color;
- (UIImage *)onImage;
- (void)setOnImage:(UIImage *)image;
- (UIImage *)offImage;
- (void)setOffImage:(UIImage *)image;
- (NSInteger)preferredStyle;
- (void)setPreferredStyle:(NSInteger)style;
@end

// --- UISlider -------------------------------------------------

@interface UISlider : UIControl {
@public
    float _value;
    float _minimumValue;
    float _maximumValue;
    BOOL _continuous;
    UIColor *_minimumTrackTintColor;
    UIColor *_maximumTrackTintColor;
    UIColor *_thumbTintColor;
    UIImage *_minimumValueImage;
    UIImage *_maximumValueImage;
    NSMutableDictionary *_thumbImages;
    NSMutableDictionary *_minTrackImages;
    NSMutableDictionary *_maxTrackImages;
}
- (float)value;
- (void)setValue:(float)value;
- (void)setValue:(float)value animated:(BOOL)animated;
- (float)minimumValue;
- (void)setMinimumValue:(float)value;
- (float)maximumValue;
- (void)setMaximumValue:(float)value;
- (BOOL)isContinuous;
- (void)setContinuous:(BOOL)continuous;
- (UIColor *)minimumTrackTintColor;
- (void)setMinimumTrackTintColor:(UIColor *)color;
- (UIColor *)maximumTrackTintColor;
- (void)setMaximumTrackTintColor:(UIColor *)color;
- (UIColor *)thumbTintColor;
- (void)setThumbTintColor:(UIColor *)color;
- (UIImage *)minimumValueImage;
- (void)setMinimumValueImage:(UIImage *)image;
- (UIImage *)maximumValueImage;
- (void)setMaximumValueImage:(UIImage *)image;
- (UIImage *)currentThumbImage;
- (UIImage *)currentMinimumTrackImage;
- (UIImage *)currentMaximumTrackImage;
- (void)setThumbImage:(UIImage *)image forState:(UIControlState)state;
- (UIImage *)thumbImageForState:(UIControlState)state;
- (void)setMinimumTrackImage:(UIImage *)image forState:(UIControlState)state;
- (UIImage *)minimumTrackImageForState:(UIControlState)state;
- (void)setMaximumTrackImage:(UIImage *)image forState:(UIControlState)state;
- (UIImage *)maximumTrackImageForState:(UIControlState)state;
- (CGRect)trackRectForBounds:(CGRect)bounds;
- (CGRect)thumbRectForBounds:(CGRect)bounds trackRect:(CGRect)rect value:(float)value;
- (CGRect)minimumValueImageRectForBounds:(CGRect)bounds;
- (CGRect)maximumValueImageRectForBounds:(CGRect)bounds;
@end

// --- UIStepper ------------------------------------------------

@interface UIStepper : UIControl {
@public
    CGFloat _value;
    CGFloat _minimumValue;
    CGFloat _maximumValue;
    CGFloat _stepValue;
    BOOL _wraps;
    BOOL _autorepeat;
    BOOL _continuous;
    NSMutableDictionary *_incrementImages;
    NSMutableDictionary *_decrementImages;
    NSMutableDictionary *_backgroundImages;
    NSMutableDictionary *_dividerImages;
}
- (CGFloat)value;
- (void)setValue:(CGFloat)value;
- (CGFloat)minimumValue;
- (void)setMinimumValue:(CGFloat)value;
- (CGFloat)maximumValue;
- (void)setMaximumValue:(CGFloat)value;
- (CGFloat)stepValue;
- (void)setStepValue:(CGFloat)value;
- (BOOL)wraps;
- (void)setWraps:(BOOL)wraps;
- (BOOL)autorepeat;
- (void)setAutorepeat:(BOOL)autorepeat;
- (BOOL)isContinuous;
- (void)setContinuous:(BOOL)continuous;
- (void)setIncrementImage:(UIImage *)image forState:(UIControlState)state;
- (UIImage *)incrementImageForState:(UIControlState)state;
- (void)setDecrementImage:(UIImage *)image forState:(UIControlState)state;
- (UIImage *)decrementImageForState:(UIControlState)state;
- (void)setBackgroundImage:(UIImage *)image forState:(UIControlState)state;
- (UIImage *)backgroundImageForState:(UIControlState)state;
- (void)setDividerImage:(UIImage *)image forLeftSegmentState:(UIControlState)leftState rightSegmentState:(UIControlState)rightState;
- (UIImage *)dividerImageForLeftSegmentState:(UIControlState)leftState rightSegmentState:(UIControlState)rightState;
@end

// --- UISegmentedControl ---------------------------------------

@interface UISegmentedControl : UIControl {
@public
    NSMutableArray *_segments;
    NSInteger _selectedSegmentIndex;
    BOOL _momentary;
    BOOL _apportionsSegmentWidthsByContent;
    UIColor *_selectedSegmentTintColor;
    NSMutableDictionary *_backgroundImages;
    NSMutableDictionary *_dividerImages;
    NSMutableDictionary *_titleTextAttributes;
}
- (id)initWithItems:(NSArray *)items;
- (void)insertSegmentWithTitle:(NSString *)title atIndex:(NSUInteger)segment animated:(BOOL)animated;
- (void)insertSegmentWithImage:(UIImage *)image atIndex:(NSUInteger)segment animated:(BOOL)animated;
- (void)removeSegmentAtIndex:(NSUInteger)segment animated:(BOOL)animated;
- (void)removeAllSegments;
- (void)setTitle:(NSString *)title forSegmentAtIndex:(NSUInteger)segment;
- (NSString *)titleForSegmentAtIndex:(NSUInteger)segment;
- (void)setImage:(UIImage *)image forSegmentAtIndex:(NSUInteger)segment;
- (UIImage *)imageForSegmentAtIndex:(NSUInteger)segment;
- (void)setWidth:(CGFloat)width forSegmentAtIndex:(NSUInteger)segment;
- (CGFloat)widthForSegmentAtIndex:(NSUInteger)segment;
- (void)setContentOffset:(CGSize)offset forSegmentAtIndex:(NSUInteger)segment;
- (CGSize)contentOffsetForSegmentAtIndex:(NSUInteger)segment;
- (void)setEnabled:(BOOL)enabled forSegmentAtIndex:(NSUInteger)segment;
- (BOOL)isEnabledForSegmentAtIndex:(NSUInteger)segment;
- (NSUInteger)numberOfSegments;
- (NSInteger)selectedSegmentIndex;
- (void)setSelectedSegmentIndex:(NSInteger)index;
- (BOOL)isMomentary;
- (void)setMomentary:(BOOL)momentary;
- (BOOL)apportionsSegmentWidthsByContent;
- (void)setApportionsSegmentWidthsByContent:(BOOL)apportions;
- (UIColor *)selectedSegmentTintColor;
- (void)setSelectedSegmentTintColor:(UIColor *)color;
- (void)setBackgroundImage:(UIImage *)image forState:(UIControlState)state barMetrics:(NSInteger)metrics;
- (UIImage *)backgroundImageForState:(UIControlState)state barMetrics:(NSInteger)metrics;
- (void)setDividerImage:(UIImage *)image forLeftSegmentState:(UIControlState)leftState rightSegmentState:(UIControlState)rightState barMetrics:(NSInteger)metrics;
- (UIImage *)dividerImageForLeftSegmentState:(UIControlState)leftState rightSegmentState:(UIControlState)rightState barMetrics:(NSInteger)metrics;
- (void)setTitleTextAttributes:(NSDictionary *)attributes forState:(UIControlState)state;
- (NSDictionary *)titleTextAttributesForState:(UIControlState)state;
@end

// --- UIProgressView -------------------------------------------

@interface UIProgressView : UIView {
@public
    float _progress;
    NSInteger _progressViewStyle;
    UIColor *_progressTintColor;
    UIColor *_trackTintColor;
    UIImage *_progressImage;
    UIImage *_trackImage;
    id _observedProgress;
}
- (id)initWithProgressViewStyle:(NSInteger)style;
- (float)progress;
- (void)setProgress:(float)progress;
- (void)setProgress:(float)progress animated:(BOOL)animated;
- (NSInteger)progressViewStyle;
- (void)setProgressViewStyle:(NSInteger)style;
- (UIColor *)progressTintColor;
- (void)setProgressTintColor:(UIColor *)color;
- (UIColor *)trackTintColor;
- (void)setTrackTintColor:(UIColor *)color;
- (UIImage *)progressImage;
- (void)setProgressImage:(UIImage *)image;
- (UIImage *)trackImage;
- (void)setTrackImage:(UIImage *)image;
- (id)observedProgress;
- (void)setObservedProgress:(id)progress;
@end

// --- UIActivityIndicatorView ----------------------------------

@interface UIActivityIndicatorView : UIView {
@public
    NSInteger _activityIndicatorViewStyle;
    BOOL _animating;
    BOOL _hidesWhenStopped;
    UIColor *_color;
}
- (id)initWithActivityIndicatorStyle:(NSInteger)style;
- (void)startAnimating;
- (void)stopAnimating;
- (BOOL)isAnimating;
- (void)setHidesWhenStopped:(BOOL)hides;
- (BOOL)hidesWhenStopped;
- (void)setActivityIndicatorViewStyle:(NSInteger)style;
- (NSInteger)activityIndicatorViewStyle;
- (void)setColor:(UIColor *)color;
- (UIColor *)color;
@end

// --- UITextPosition / UITextRange -----------------------------

// --- Gesture recognizers --------------------------------------
//
// Guest recognizers own the API surface; the host mirror
// recognizer runs the touch state machine and the drain
// path syncs state back through gu_syncGesture before
// target delivery, so handlers read current values.

typedef enum {
    UIGestureRecognizerStatePossible = 0,
    UIGestureRecognizerStateBegan = 1,
    UIGestureRecognizerStateChanged = 2,
    UIGestureRecognizerStateEnded = 3,
    UIGestureRecognizerStateCancelled = 4,
    UIGestureRecognizerStateFailed = 5,
    UIGestureRecognizerStateRecognized = 3
} UIGestureRecognizerState;

typedef enum {
    UISwipeGestureRecognizerDirectionRight = 1 << 0,
    UISwipeGestureRecognizerDirectionLeft = 1 << 1,
    UISwipeGestureRecognizerDirectionUp = 1 << 2,
    UISwipeGestureRecognizerDirectionDown = 1 << 3
} UISwipeGestureRecognizerDirection;

typedef enum {
    UIRectEdgeNone = 0,
    UIRectEdgeTop = 1 << 0,
    UIRectEdgeLeft = 1 << 1,
    UIRectEdgeBottom = 1 << 2,
    UIRectEdgeRight = 1 << 3,
    UIRectEdgeAll = UIRectEdgeTop | UIRectEdgeLeft | UIRectEdgeBottom |
                    UIRectEdgeRight
} UIRectEdge;

@protocol UIGestureRecognizerDelegate
@optional
- (BOOL)gestureRecognizerShouldBegin:(UIGestureRecognizer *)gestureRecognizer;
- (BOOL)gestureRecognizer:(UIGestureRecognizer *)gestureRecognizer
    shouldRecognizeSimultaneouslyWithGestureRecognizer:
        (UIGestureRecognizer *)otherGestureRecognizer;
- (BOOL)gestureRecognizer:(UIGestureRecognizer *)gestureRecognizer
    shouldRequireFailureOfGestureRecognizer:
        (UIGestureRecognizer *)otherGestureRecognizer;
- (BOOL)gestureRecognizer:(UIGestureRecognizer *)gestureRecognizer
    shouldBeRequiredToFailByGestureRecognizer:
        (UIGestureRecognizer *)otherGestureRecognizer;
- (BOOL)gestureRecognizer:(UIGestureRecognizer *)gestureRecognizer
    shouldReceiveTouch:(UITouch *)touch;
- (BOOL)gestureRecognizer:(UIGestureRecognizer *)gestureRecognizer
    shouldReceivePress:(UIPress *)press;
- (BOOL)gestureRecognizer:(UIGestureRecognizer *)gestureRecognizer
    shouldReceiveEvent:(UIEvent *)event;
@end

@interface UIGestureRecognizer : NSObject {
@public
    NSInteger _state;
    BOOL _enabled;
    UIView *_view;
    id _delegate;
    NSMutableArray *_targets;
    BOOL _cancelsTouchesInView;
    BOOL _delaysTouchesBegan;
    BOOL _delaysTouchesEnded;
    BOOL _requiresExclusiveTouchType;
    NSString *_name;
    NSMutableArray *_failRequirements;
    CGPoint _location;
    NSInteger _numberOfTouches;
    NSInteger _kind;
    BOOL _bridgeCreated;
}
- (id)initWithTarget:(id)target action:(SEL)action;
- (void)addTarget:(id)target action:(SEL)action;
- (void)removeTarget:(id)target action:(SEL)action;
- (NSInteger)state;
- (UIView *)view;
- (id)delegate;
- (void)setDelegate:(id)delegate;
- (BOOL)isEnabled;
- (void)setEnabled:(BOOL)enabled;
- (BOOL)cancelsTouchesInView;
- (void)setCancelsTouchesInView:(BOOL)cancels;
- (BOOL)delaysTouchesBegan;
- (void)setDelaysTouchesBegan:(BOOL)delays;
- (BOOL)delaysTouchesEnded;
- (void)setDelaysTouchesEnded:(BOOL)delays;
- (BOOL)requiresExclusiveTouchType;
- (void)setRequiresExclusiveTouchType:(BOOL)requires;
- (NSString *)name;
- (void)setName:(NSString *)name;
- (void)requireGestureRecognizerToFail:(UIGestureRecognizer *)other;
- (BOOL)canPreventGestureRecognizer:(UIGestureRecognizer *)other;
- (BOOL)canBePreventedByGestureRecognizer:(UIGestureRecognizer *)other;
- (BOOL)shouldRequireFailureOfGestureRecognizer:(UIGestureRecognizer *)other;
- (BOOL)shouldBeRequiredToFailByGestureRecognizer:(UIGestureRecognizer *)other;
- (CGPoint)locationInView:(UIView *)view;
- (CGPoint)locationOfTouch:(NSUInteger)touchIndex inView:(UIView *)view;
- (NSUInteger)numberOfTouches;
- (void)reset;
- (void)touchesBegan:(NSSet *)touches withEvent:(UIEvent *)event;
- (void)touchesMoved:(NSSet *)touches withEvent:(UIEvent *)event;
- (void)touchesEnded:(NSSet *)touches withEvent:(UIEvent *)event;
- (void)touchesCancelled:(NSSet *)touches withEvent:(UIEvent *)event;
- (void)pressesBegan:(NSSet *)presses withEvent:(UIEvent *)event;
- (void)pressesChanged:(NSSet *)presses withEvent:(UIEvent *)event;
- (void)pressesEnded:(NSSet *)presses withEvent:(UIEvent *)event;
- (void)pressesCancelled:(NSSet *)presses withEvent:(UIEvent *)event;
- (void)gu_syncGestureState:(NSInteger)state locationX:(double)x
    locationY:(double)y translationX:(double)tx translationY:(double)ty
    velocityX:(double)vx velocityY:(double)vy scale:(double)scale
    rotation:(double)rotation touchCount:(NSInteger)touchCount;
- (BOOL)gu_shouldBegin;
- (BOOL)gu_shouldRecognizeSimultaneouslyWith:(UIGestureRecognizer *)other;
- (BOOL)gu_shouldReceiveTouch:(UITouch *)touch;
- (void)gu_bridgeProps;
- (NSInteger)gu_kind;
@end

@interface UITapGestureRecognizer : UIGestureRecognizer {
@public
    NSUInteger _numberOfTapsRequired;
    NSUInteger _numberOfTouchesRequired;
    NSInteger _buttonMask;
}
- (NSUInteger)numberOfTapsRequired;
- (void)setNumberOfTapsRequired:(NSUInteger)taps;
- (NSUInteger)numberOfTouchesRequired;
- (void)setNumberOfTouchesRequired:(NSUInteger)touches;
- (NSInteger)buttonMask;
- (void)setButtonMask:(NSInteger)mask;
@end

@interface UILongPressGestureRecognizer : UIGestureRecognizer {
@public
    NSTimeInterval _minimumPressDuration;
    NSUInteger _numberOfTouchesRequired;
    NSUInteger _numberOfTapsRequired;
    CGFloat _allowableMovement;
    NSInteger _buttonMask;
}
- (NSTimeInterval)minimumPressDuration;
- (void)setMinimumPressDuration:(NSTimeInterval)duration;
- (NSUInteger)numberOfTouchesRequired;
- (void)setNumberOfTouchesRequired:(NSUInteger)touches;
- (NSUInteger)numberOfTapsRequired;
- (void)setNumberOfTapsRequired:(NSUInteger)taps;
- (CGFloat)allowableMovement;
- (void)setAllowableMovement:(CGFloat)movement;
- (NSInteger)buttonMask;
- (void)setButtonMask:(NSInteger)mask;
@end

@interface UIPanGestureRecognizer : UIGestureRecognizer {
@public
    CGPoint _translation;
    CGPoint _velocity;
    NSUInteger _minimumNumberOfTouches;
    NSUInteger _maximumNumberOfTouches;
    NSInteger _buttonMask;
}
- (CGPoint)translationInView:(UIView *)view;
- (void)setTranslation:(CGPoint)translation inView:(UIView *)view;
- (CGPoint)velocityInView:(UIView *)view;
- (NSUInteger)minimumNumberOfTouches;
- (void)setMinimumNumberOfTouches:(NSUInteger)touches;
- (NSUInteger)maximumNumberOfTouches;
- (void)setMaximumNumberOfTouches:(NSUInteger)touches;
- (NSInteger)buttonMask;
- (void)setButtonMask:(NSInteger)mask;
@end

@interface UIScreenEdgePanGestureRecognizer : UIPanGestureRecognizer {
@public
    NSInteger _edges;
}
- (NSInteger)edges;
- (void)setEdges:(NSInteger)edges;
@end

@interface UISwipeGestureRecognizer : UIGestureRecognizer {
@public
    NSInteger _direction;
    NSUInteger _numberOfTouchesRequired;
    NSInteger _buttonMask;
}
- (NSInteger)direction;
- (void)setDirection:(NSInteger)direction;
- (NSUInteger)numberOfTouchesRequired;
- (void)setNumberOfTouchesRequired:(NSUInteger)touches;
- (NSInteger)buttonMask;
- (void)setButtonMask:(NSInteger)mask;
@end

@interface UIPinchGestureRecognizer : UIGestureRecognizer {
@public
    CGFloat _scale;
    CGFloat _velocity;
}
- (CGFloat)scale;
- (void)setScale:(CGFloat)scale;
- (CGFloat)velocity;
@end

@interface UIRotationGestureRecognizer : UIGestureRecognizer {
@public
    CGFloat _rotation;
    CGFloat _velocity;
}
- (CGFloat)rotation;
- (void)setRotation:(CGFloat)rotation;
- (CGFloat)velocity;
@end

// Zero-method shell: the class registers so class probes
// pass; hover input has no host source yet.
@interface UIHoverGestureRecognizer : UIGestureRecognizer
@end

@interface UITextPosition : NSObject {
@public
    NSInteger _offset;
}
+ (id)positionWithOffset:(NSInteger)offset;
- (NSInteger)offset;
@end

@interface UITextRange : NSObject {
@public
    UITextPosition *_start;
    UITextPosition *_end;
}
+ (id)rangeWithStart:(UITextPosition *)start end:(UITextPosition *)end;
- (UITextPosition *)start;
- (UITextPosition *)end;
- (BOOL)isEmpty;
@end

// Zero-method shell: the class registers so class probes
// pass; tokenization granularity stays character-level in
// the position methods above.
@interface UITextInputStringTokenizer : NSObject
@end

// --- UITextField ----------------------------------------------

@interface UITextField : UIControl {
@public
    NSMutableString *_text;
    NSString *_placeholder;
    UIFont *_font;
    UIColor *_textColor;
    NSInteger _textAlignment;
    NSInteger _borderStyle;
    id _delegate;
    BOOL _editing;
    BOOL _secureTextEntry;
    NSInteger _keyboardType;
    NSInteger _returnKeyType;
    NSInteger _autocapitalizationType;
    NSInteger _autocorrectionType;
    NSInteger _spellCheckingType;
    NSInteger _keyboardAppearance;
    NSInteger _clearButtonMode;
    BOOL _clearsOnBeginEditing;
    BOOL _adjustsFontSizeToFitWidth;
    CGFloat _minimumFontSize;
    BOOL _enablesReturnKeyAutomatically;
    NSRange _selectedRange;
    UIView *_leftView;
    NSInteger _leftViewMode;
    UIView *_rightView;
    NSInteger _rightViewMode;
    UIView *_inputView;
    UIView *_inputAccessoryView;
    id _attributedText;
    id _attributedPlaceholder;
    NSDictionary *_typingAttributes;
    NSString *_textContentType;
    NSRange _markedRange;
    BOOL _hasMarkedText;
}
- (NSString *)text;
- (void)setText:(NSString *)text;
- (NSString *)placeholder;
- (void)setPlaceholder:(NSString *)placeholder;
- (UIFont *)font;
- (void)setFont:(UIFont *)font;
- (UIColor *)textColor;
- (void)setTextColor:(UIColor *)color;
- (NSInteger)textAlignment;
- (void)setTextAlignment:(NSInteger)alignment;
- (NSInteger)borderStyle;
- (void)setBorderStyle:(NSInteger)style;
- (id)delegate;
- (void)setDelegate:(id)delegate;
- (BOOL)isEditing;
- (BOOL)isSecureTextEntry;
- (void)setSecureTextEntry:(BOOL)secure;
- (NSInteger)keyboardType;
- (void)setKeyboardType:(NSInteger)type;
- (NSInteger)returnKeyType;
- (void)setReturnKeyType:(NSInteger)type;
- (NSInteger)autocapitalizationType;
- (void)setAutocapitalizationType:(NSInteger)type;
- (NSInteger)autocorrectionType;
- (void)setAutocorrectionType:(NSInteger)type;
- (NSInteger)spellCheckingType;
- (void)setSpellCheckingType:(NSInteger)type;
- (NSInteger)keyboardAppearance;
- (void)setKeyboardAppearance:(NSInteger)appearance;
- (NSInteger)clearButtonMode;
- (void)setClearButtonMode:(NSInteger)mode;
- (BOOL)clearsOnBeginEditing;
- (void)setClearsOnBeginEditing:(BOOL)clears;
- (BOOL)adjustsFontSizeToFitWidth;
- (void)setAdjustsFontSizeToFitWidth:(BOOL)adjusts;
- (CGFloat)minimumFontSize;
- (void)setMinimumFontSize:(CGFloat)size;
- (BOOL)enablesReturnKeyAutomatically;
- (void)setEnablesReturnKeyAutomatically:(BOOL)enables;
- (NSRange)selectedRange;
- (void)setSelectedRange:(NSRange)range;
- (UITextRange *)selectedTextRange;
- (void)setSelectedTextRange:(UITextRange *)range;
- (UITextPosition *)beginningOfDocument;
- (UITextPosition *)endOfDocument;
- (UITextPosition *)positionFromPosition:(UITextPosition *)position offset:(NSInteger)offset;
- (UITextPosition *)positionFromPosition:(UITextPosition *)position inDirection:(NSInteger)direction offset:(NSInteger)offset;
- (NSInteger)comparePosition:(UITextPosition *)position toPosition:(UITextPosition *)other;
- (NSInteger)offsetFromPosition:(UITextPosition *)from toPosition:(UITextPosition *)to;
- (UITextPosition *)positionWithinRange:(UITextRange *)range farthestInDirection:(NSInteger)direction;
- (UITextRange *)characterRangeByExtendingPosition:(UITextPosition *)position inDirection:(NSInteger)direction;
- (NSString *)textInRange:(UITextRange *)range;
- (void)replaceRange:(UITextRange *)range withText:(NSString *)text;
- (UITextRange *)markedTextRange;
- (void)setMarkedText:(NSString *)markedText selectedRange:(NSRange)selectedRange;
- (void)unmarkText;
- (id)tokenizer;
- (void)scrollRangeToVisible:(NSRange)range;

- (UIView *)leftView;
- (void)setLeftView:(UIView *)view;
- (NSInteger)leftViewMode;
- (void)setLeftViewMode:(NSInteger)mode;
- (UIView *)rightView;
- (void)setRightView:(UIView *)view;
- (NSInteger)rightViewMode;
- (void)setRightViewMode:(NSInteger)mode;
- (UIView *)inputView;
- (void)setInputView:(UIView *)view;
- (UIView *)inputAccessoryView;
- (void)setInputAccessoryView:(UIView *)view;
- (id)attributedText;
- (void)setAttributedText:(id)text;
- (id)attributedPlaceholder;
- (void)setAttributedPlaceholder:(id)text;
- (NSDictionary *)typingAttributes;
- (void)setTypingAttributes:(NSDictionary *)attributes;
- (NSString *)textContentType;
- (void)setTextContentType:(NSString *)type;
- (void)insertText:(NSString *)text;
- (void)deleteBackward;
- (BOOL)hasText;
- (CGRect)textRectForBounds:(CGRect)bounds;
- (CGRect)editingRectForBounds:(CGRect)bounds;
- (CGRect)placeholderRectForBounds:(CGRect)bounds;
- (CGRect)leftViewRectForBounds:(CGRect)bounds;
- (CGRect)rightViewRectForBounds:(CGRect)bounds;
- (CGRect)clearButtonRectForBounds:(CGRect)bounds;
@end

@protocol UITextFieldDelegate
- (BOOL)textFieldShouldBeginEditing:(UITextField *)textField;
- (void)textFieldDidBeginEditing:(UITextField *)textField;
- (BOOL)textFieldShouldEndEditing:(UITextField *)textField;
- (void)textFieldDidEndEditing:(UITextField *)textField;
- (BOOL)textField:(UITextField *)textField shouldChangeCharactersInRange:(NSRange)range replacementString:(NSString *)string;
- (BOOL)textFieldShouldClear:(UITextField *)textField;
- (BOOL)textFieldShouldReturn:(UITextField *)textField;
- (void)textFieldDidChangeSelection:(UITextField *)textField;
@end

// --- UIImageView ----------------------------------------------

@interface UIImageView : UIView {
@public
    UIImage *_image;
    UIImage *_highlightedImage;
    BOOL _highlighted;
    NSMutableArray *_animationImages;
    double _animationDuration;
    NSInteger _animationRepeatCount;
    BOOL _animating;
}
- (id)initWithImage:(UIImage *)image;
- (id)initWithImage:(UIImage *)image highlightedImage:(UIImage *)highlightedImage;
- (UIImage *)image;
- (void)setImage:(UIImage *)image;
- (UIImage *)highlightedImage;
- (void)setHighlightedImage:(UIImage *)image;
- (BOOL)isHighlighted;
- (void)setHighlighted:(BOOL)highlighted;
- (NSArray *)animationImages;
- (void)setAnimationImages:(NSArray *)images;
- (double)animationDuration;
- (void)setAnimationDuration:(double)duration;
- (NSInteger)animationRepeatCount;
- (void)setAnimationRepeatCount:(NSInteger)count;
- (void)startAnimating;
- (void)stopAnimating;
- (BOOL)isAnimating;
@end

// --- UIColor --------------------------------------------------

@interface UIColor : NSObject {
@public
    double _r;
    double _g;
    double _b;
    double _a;
    double _darkR;
    double _darkG;
    double _darkB;
    double _darkA;
    BOOL _isDynamic;
    UIImage *_patternImage;
}
+ (UIColor *)colorWithRed:(CGFloat)red green:(CGFloat)green blue:(CGFloat)blue alpha:(CGFloat)alpha;
+ (UIColor *)colorWithWhite:(CGFloat)white alpha:(CGFloat)alpha;
+ (UIColor *)colorWithHue:(CGFloat)hue saturation:(CGFloat)saturation brightness:(CGFloat)brightness alpha:(CGFloat)alpha;
+ (UIColor *)colorWithDisplayP3Red:(CGFloat)red green:(CGFloat)green blue:(CGFloat)blue alpha:(CGFloat)alpha;
+ (UIColor *)colorWithCGColor:(CGColorRef)cgColor;
+ (UIColor *)colorWithPatternImage:(UIImage *)image;
+ (UIColor *)colorNamed:(NSString *)name;
+ (UIColor *)blackColor;
+ (UIColor *)whiteColor;
+ (UIColor *)clearColor;
+ (UIColor *)redColor;
+ (UIColor *)greenColor;
+ (UIColor *)blueColor;
+ (UIColor *)cyanColor;
+ (UIColor *)magentaColor;
+ (UIColor *)yellowColor;
+ (UIColor *)orangeColor;
+ (UIColor *)purpleColor;
+ (UIColor *)brownColor;
+ (UIColor *)grayColor;
+ (UIColor *)darkGrayColor;
+ (UIColor *)lightGrayColor;
+ (UIColor *)labelColor;
+ (UIColor *)secondaryLabelColor;
+ (UIColor *)tertiaryLabelColor;
+ (UIColor *)quaternaryLabelColor;
+ (UIColor *)placeholderTextColor;
+ (UIColor *)separatorColor;
+ (UIColor *)opaqueSeparatorColor;
+ (UIColor *)linkColor;
+ (UIColor *)systemBackgroundColor;
+ (UIColor *)secondarySystemBackgroundColor;
+ (UIColor *)tertiarySystemBackgroundColor;
+ (UIColor *)systemGroupedBackgroundColor;
+ (UIColor *)secondarySystemGroupedBackgroundColor;
+ (UIColor *)tertiarySystemGroupedBackgroundColor;
+ (UIColor *)systemBlueColor;
+ (UIColor *)systemGreenColor;
+ (UIColor *)systemIndigoColor;
+ (UIColor *)systemOrangeColor;
+ (UIColor *)systemPinkColor;
+ (UIColor *)systemPurpleColor;
+ (UIColor *)systemRedColor;
+ (UIColor *)systemTealColor;
+ (UIColor *)systemYellowColor;
+ (UIColor *)systemMintColor;
+ (UIColor *)systemCyanColor;
+ (UIColor *)systemGrayColor;
+ (UIColor *)systemGray2Color;
+ (UIColor *)systemGray3Color;
+ (UIColor *)systemGray4Color;
+ (UIColor *)systemGray5Color;
+ (UIColor *)systemGray6Color;
+ (UIColor *)systemFillColor;
+ (UIColor *)secondarySystemFillColor;
+ (UIColor *)tertiarySystemFillColor;
+ (UIColor *)quaternarySystemFillColor;
+ (UIColor *)lightTextColor;
+ (UIColor *)darkTextColor;
- (id)initWithRed:(CGFloat)red green:(CGFloat)green blue:(CGFloat)blue alpha:(CGFloat)alpha;
- (id)initWithWhite:(CGFloat)white alpha:(CGFloat)alpha;
- (id)initWithHue:(CGFloat)hue saturation:(CGFloat)saturation brightness:(CGFloat)brightness alpha:(CGFloat)alpha;
- (BOOL)getRed:(CGFloat *)red green:(CGFloat *)green blue:(CGFloat *)blue alpha:(CGFloat *)alpha;
- (BOOL)getWhite:(CGFloat *)white alpha:(CGFloat *)alpha;
- (BOOL)getHue:(CGFloat *)hue saturation:(CGFloat *)saturation brightness:(CGFloat *)brightness alpha:(CGFloat *)alpha;
- (CGColorRef)CGColor;
- (UIColor *)colorWithAlphaComponent:(CGFloat)alpha;
- (UIColor *)resolvedColorWithTraitCollection:(UITraitCollection *)traitCollection;
- (void)setFill;
- (void)setStroke;
- (void)set;
@end

// --- UIFont ---------------------------------------------------

@interface UIFont : NSObject {
@public
    double _size;
    double _weight;
    BOOL _italic;
    BOOL _mono;
    BOOL _monoDigits;
    NSString *_name;
    NSString *_familyName;
}
+ (UIFont *)systemFontOfSize:(CGFloat)size;
+ (UIFont *)systemFontOfSize:(CGFloat)size weight:(UIFontWeight)weight;
+ (UIFont *)boldSystemFontOfSize:(CGFloat)size;
+ (UIFont *)italicSystemFontOfSize:(CGFloat)size;
+ (UIFont *)monospacedSystemFontOfSize:(CGFloat)size weight:(UIFontWeight)weight;
+ (UIFont *)monospacedDigitSystemFontOfSize:(CGFloat)size weight:(UIFontWeight)weight;
+ (UIFont *)fontWithName:(NSString *)name size:(CGFloat)size;
+ (UIFont *)fontWithDescriptor:(UIFontDescriptor *)descriptor size:(CGFloat)size;
+ (UIFont *)preferredFontForTextStyle:(NSString *)style;
+ (UIFont *)preferredFontForTextStyle:(NSString *)style
        compatibleWithTraitCollection:(UITraitCollection *)traitCollection;
+ (CGFloat)systemFontSize;
+ (CGFloat)smallSystemFontSize;
+ (CGFloat)labelFontSize;
+ (CGFloat)buttonFontSize;
+ (NSArray *)familyNames;
+ (NSArray *)fontNamesForFamilyName:(NSString *)familyName;
- (CGFloat)pointSize;
- (NSString *)fontName;
- (NSString *)familyName;
- (CGFloat)ascender;
- (CGFloat)descender;
- (CGFloat)capHeight;
- (CGFloat)xHeight;
- (CGFloat)lineHeight;
- (CGFloat)leading;
- (UIFont *)fontWithSize:(CGFloat)size;
- (UIFontDescriptor *)fontDescriptor;
@end

@interface UIFontDescriptor : NSObject {
@public
    NSString *_name;
    double _size;
    double _weight;
    BOOL _italic;
    BOOL _mono;
}
+ (UIFontDescriptor *)fontDescriptorWithName:(NSString *)name size:(CGFloat)size;
+ (UIFontDescriptor *)fontDescriptorWithFontAttributes:(NSDictionary *)attributes;
- (UIFontDescriptor *)fontDescriptorWithSize:(CGFloat)size;
- (UIFontDescriptor *)fontDescriptorWithSymbolicTraits:(NSUInteger)traits;
- (UIFontDescriptor *)fontDescriptorWithFace:(NSString *)face;
- (NSString *)postscriptName;
- (CGFloat)pointSize;
- (NSUInteger)symbolicTraits;
- (NSDictionary *)fontAttributes;
@end

// --- UIImage --------------------------------------------------

@interface UIImageConfiguration : NSObject
@end

@interface UIImageSymbolConfiguration : UIImageConfiguration {
@public
    double _pointSize;
    double _weight;
    NSInteger _scale;
    NSString *_textStyle;
}
+ (UIImageSymbolConfiguration *)configurationWithPointSize:(CGFloat)pointSize;
+ (UIImageSymbolConfiguration *)configurationWithPointSize:(CGFloat)pointSize
                                                    weight:(UIFontWeight)weight;
+ (UIImageSymbolConfiguration *)configurationWithPointSize:(CGFloat)pointSize
                                                    weight:(UIFontWeight)weight
                                                     scale:(UIImageSymbolScale)scale;
+ (UIImageSymbolConfiguration *)configurationWithScale:(UIImageSymbolScale)scale;
+ (UIImageSymbolConfiguration *)configurationWithTextStyle:(NSString *)style;
+ (UIImageSymbolConfiguration *)configurationWithTextStyle:(NSString *)style
                                                     scale:(UIImageSymbolScale)scale;
+ (UIImageSymbolConfiguration *)configurationWithFont:(UIFont *)font;
+ (UIImageSymbolConfiguration *)configurationWithFont:(UIFont *)font
                                                scale:(UIImageSymbolScale)scale;
- (UIImageSymbolConfiguration *)configurationWithPointSize:(CGFloat)pointSize;
- (UIImageSymbolConfiguration *)configurationWithScale:(UIImageSymbolScale)scale;
- (CGFloat)pointSize;
- (UIFontWeight)weight;
- (UIImageSymbolScale)scale;
@end

@interface UIImage : NSObject {
@public
    NSInteger _kind;
    NSString *_name;
    double _pointSize;
    double _weight;
    NSInteger _symbolScale;
    double _width;
    double _height;
    double _scale;
    NSInteger _renderingMode;
    UIColor *_tintColor;
    UIEdgeInsets _capInsets;
    NSInteger _resizingMode;
    unsigned long _hostToken;
}
+ (UIImage *)systemImageNamed:(NSString *)name;
+ (UIImage *)systemImageNamed:(NSString *)name
            withConfiguration:(UIImageSymbolConfiguration *)configuration;
+ (UIImage *)systemImageNamed:(NSString *)name
    compatibleWithTraitCollection:(UITraitCollection *)traitCollection;
+ (UIImage *)imageNamed:(NSString *)name;
+ (UIImage *)imageNamed:(NSString *)name inBundle:(NSBundle *)bundle
    compatibleWithTraitCollection:(UITraitCollection *)traitCollection;
+ (UIImage *)imageWithData:(NSData *)data;
+ (UIImage *)imageWithData:(NSData *)data scale:(CGFloat)scale;
+ (UIImage *)imageWithContentsOfFile:(NSString *)path;
- (CGSize)size;
- (CGFloat)scale;
- (UIImageRenderingMode)renderingMode;
- (UIImage *)imageWithRenderingMode:(UIImageRenderingMode)mode;
- (UIImage *)withTintColor:(UIColor *)color;
- (UIImage *)withTintColor:(UIColor *)color renderingMode:(UIImageRenderingMode)mode;
- (UIImage *)resizableImageWithCapInsets:(UIEdgeInsets)insets;
- (UIImage *)resizableImageWithCapInsets:(UIEdgeInsets)insets
                            resizingMode:(UIImageResizingMode)mode;
- (UIEdgeInsets)capInsets;
- (UIImageResizingMode)resizingMode;
- (UIImageSymbolConfiguration *)symbolConfiguration;
- (UIImage *)applySymbolConfiguration:(UIImageSymbolConfiguration *)configuration;
- (BOOL)isSymbolImage;
- (id)CGImage;
- (NSInteger)imageOrientation;
- (NSArray *)images;
- (double)duration;
- (UIEdgeInsets)alignmentRectInsets;
- (UIImage *)imageWithAlignmentRectInsets:(UIEdgeInsets)insets;
@end

// --- UIScreen / UIDevice --------------------------------------

@interface UIScreen : NSObject {
@public
    double _brightness;
    BOOL _captured;
    BOOL _wantsDimming;
    NSInteger _overscan;
    NSInteger _maximumFramesPerSecond;
}
+ (UIScreen *)mainScreen;
- (CGRect)bounds;
- (CGRect)applicationFrame;
- (CGFloat)scale;
- (CGFloat)nativeScale;
- (CGRect)nativeBounds;
- (CGFloat)brightness;
- (void)setBrightness:(CGFloat)brightness;
- (BOOL)isCaptured;
- (BOOL)wantsSoftwareDimming;
- (void)setWantsSoftwareDimming:(BOOL)wants;
- (NSInteger)overscanCompensation;
- (void)setOverscanCompensation:(NSInteger)compensation;
- (NSInteger)maximumFramesPerSecond;
- (UITraitCollection *)traitCollection;
- (id)coordinateSpace;
- (id)fixedCoordinateSpace;
- (UIScreen *)mirroredScreen;
- (id)currentMode;
- (NSArray *)availableModes;
- (id)preferredMode;
- (UIView *)snapshotViewAfterScreenUpdates:(BOOL)afterUpdates;
- (UIView *)focusedView;
@end

@interface UIDevice : NSObject {
@public
    BOOL _batteryMonitoring;
    BOOL _proximityMonitoring;
    BOOL _orientationNotifications;
    NSUUID *_vendorIdentifier;
}
+ (UIDevice *)currentDevice;
- (NSString *)name;
- (NSString *)model;
- (NSString *)localizedModel;
- (NSString *)systemName;
- (NSString *)systemVersion;
- (UIUserInterfaceIdiom)userInterfaceIdiom;
- (NSUUID *)identifierForVendor;
- (BOOL)isMultitaskingSupported;
- (BOOL)isBatteryMonitoringEnabled;
- (void)setBatteryMonitoringEnabled:(BOOL)enabled;
- (float)batteryLevel;
- (UIDeviceBatteryState)batteryState;
- (BOOL)isProximityMonitoringEnabled;
- (void)setProximityMonitoringEnabled:(BOOL)enabled;
- (BOOL)proximityState;
- (UIDeviceOrientation)orientation;
- (BOOL)generatesDeviceOrientationNotifications;
- (void)beginGeneratingDeviceOrientationNotifications;
- (void)endGeneratingDeviceOrientationNotifications;
- (void)playInputClick;
@end

// --- UIWindow -------------------------------------------------

@interface UIWindow : UIView {
@public
    UIViewController *_rootViewController;
    UIWindowLevel _windowLevel;
    BOOL _isKeyWindow;
    UIScreen *_screen;
}
- (id)initWithWindowScene:(UIWindowScene *)scene;
- (UIViewController *)rootViewController;
- (void)setRootViewController:(UIViewController *)viewController;
- (void)makeKeyAndVisible;
- (void)makeKeyWindow;
- (BOOL)isKeyWindow;
- (void)becomeKeyWindow;
- (void)resignKeyWindow;
- (UIWindowLevel)windowLevel;
- (void)setWindowLevel:(UIWindowLevel)level;
- (UIScreen *)screen;
- (UIWindowScene *)windowScene;
- (void)sendEvent:(UIEvent *)event;
@end

// --- Bar items (storage only in slice 1) ----------------------

@interface UIBarItem : NSObject {
@public
    NSString *_title;
    UIImage *_image;
    BOOL _enabled;
    NSInteger _tag;
    UIEdgeInsets _imageInsets;
}
- (NSString *)title;
- (void)setTitle:(NSString *)title;
- (UIImage *)image;
- (void)setImage:(UIImage *)image;
- (BOOL)isEnabled;
- (void)setEnabled:(BOOL)enabled;
- (NSInteger)tag;
- (void)setTag:(NSInteger)tag;
- (UIEdgeInsets)imageInsets;
- (void)setImageInsets:(UIEdgeInsets)insets;
@end

@interface UIBarButtonItem : UIBarItem {
@public
    NSInteger _style;
    id _target;
    SEL _action;
    UIView *_customView;
    NSInteger _systemItem;
    BOOL _systemItemSet;
    UIViewController *_navOwner;
    NSInteger _navSide;
}
- (id)initWithTitle:(NSString *)title style:(NSInteger)style
             target:(id)target action:(SEL)action;
- (id)initWithImage:(UIImage *)image style:(NSInteger)style
             target:(id)target action:(SEL)action;
- (id)initWithBarButtonSystemItem:(NSInteger)systemItem
                           target:(id)target action:(SEL)action;
- (id)initWithCustomView:(UIView *)customView;
- (NSInteger)style;
- (id)target;
- (void)setTarget:(id)target;
- (SEL)action;
- (void)setAction:(SEL)action;
- (UIView *)customView;
- (void)setCustomView:(UIView *)view;
@end

@interface UINavigationItem : NSObject {
@public
    NSString *_title;
    NSString *_prompt;
    BOOL _hidesBackButton;
    UIBarButtonItem *_backBarButtonItem;
    UIBarButtonItem *_leftBarButtonItem;
    UIBarButtonItem *_rightBarButtonItem;
    NSArray *_leftBarButtonItems;
    NSArray *_rightBarButtonItems;
    UIView *_titleView;
    BOOL _largeTitleDisplayModeSet;
    NSInteger _largeTitleDisplayMode;
    UIViewController *_owner;
}
- (NSString *)title;
- (void)setTitle:(NSString *)title;
- (NSString *)prompt;
- (void)setPrompt:(NSString *)prompt;
- (BOOL)hidesBackButton;
- (void)setHidesBackButton:(BOOL)hides;
- (UIBarButtonItem *)backBarButtonItem;
- (void)setBackBarButtonItem:(UIBarButtonItem *)item;
- (UIBarButtonItem *)leftBarButtonItem;
- (void)setLeftBarButtonItem:(UIBarButtonItem *)item;
- (UIBarButtonItem *)rightBarButtonItem;
- (void)setRightBarButtonItem:(UIBarButtonItem *)item;
- (NSArray *)leftBarButtonItems;
- (void)setLeftBarButtonItems:(NSArray *)items;
- (NSArray *)rightBarButtonItems;
- (void)setRightBarButtonItems:(NSArray *)items;
- (UIView *)titleView;
- (void)setTitleView:(UIView *)view;
- (NSInteger)largeTitleDisplayMode;
- (void)setLargeTitleDisplayMode:(NSInteger)mode;
@end

@interface UITabBarItem : UIBarItem {
@public
    UIImage *_selectedImage;
    NSString *_badgeValue;
    UIViewController *_owner;
}
- (id)initWithTitle:(NSString *)title image:(UIImage *)image tag:(NSInteger)tag;
- (id)initWithTitle:(NSString *)title image:(UIImage *)image
      selectedImage:(UIImage *)selectedImage;
- (UIImage *)selectedImage;
- (void)setSelectedImage:(UIImage *)image;
- (NSString *)badgeValue;
- (void)setBadgeValue:(NSString *)value;
@end

// --- UIViewController -----------------------------------------

@interface UIViewController : UIResponder {
@public
    UIView *_view;
    NSString *_title;
    BOOL _viewLoaded;
    BOOL _appearing;
    UIViewController *_parentViewController;
    UIViewController *_presentedViewController;
    UIViewController *_presentingViewController;
    NSMutableArray *_childViewControllers;
    UINavigationItem *_navigationItem;
    UITabBarItem *_tabBarItem;
    NSInteger _modalPresentationStyle;
    NSInteger _modalTransitionStyle;
    BOOL _definesPresentationContext;
    BOOL _providesPresentationContextTransitionStyle;
    BOOL _isBeingPresented;
    BOOL _isBeingDismissed;
    CGSize _preferredContentSize;
    NSInteger _edgesForExtendedLayout;
    BOOL _extendedLayoutIncludesOpaqueBars;
    BOOL _editing;
    NSArray *_toolbarItems;
    NSString *_restorationIdentifier;
    BOOL _guSuppressAppearanceForward;
    NSString *_nibName;
    UIStoryboard *_storyboard;
}
- (id)initWithNibName:(NSString *)nibName bundle:(NSBundle *)bundle;
- (UIStoryboard *)storyboard;
- (void)setStoryboard:(UIStoryboard *)storyboard;
- (void)performSegueWithIdentifier:(NSString *)identifier sender:(id)sender;
- (void)prepareForSegue:(UIStoryboardSegue *)segue sender:(id)sender;
- (UIView *)view;
- (void)setView:(UIView *)view;
- (void)loadView;
- (void)viewDidLoad;
- (void)viewWillAppear:(BOOL)animated;
- (void)viewDidAppear:(BOOL)animated;
- (void)viewWillDisappear:(BOOL)animated;
- (void)viewDidDisappear:(BOOL)animated;
- (void)viewWillLayoutSubviews;
- (void)viewDidLayoutSubviews;
- (BOOL)isViewLoaded;
- (UIView *)viewIfLoaded;
- (void)loadViewIfNeeded;
- (NSString *)title;
- (void)setTitle:(NSString *)title;
- (UIViewController *)parentViewController;
- (UIViewController *)presentedViewController;
- (UIViewController *)presentingViewController;
- (NSArray *)childViewControllers;
- (void)addChildViewController:(UIViewController *)child;
- (void)removeFromParentViewController;
- (void)willMoveToParentViewController:(UIViewController *)parent;
- (void)didMoveToParentViewController:(UIViewController *)parent;
- (void)presentViewController:(UIViewController *)viewController
                     animated:(BOOL)animated
                   completion:(void (^)(void))completion;
- (void)dismissViewControllerAnimated:(BOOL)animated
                           completion:(void (^)(void))completion;
- (BOOL)isBeingPresented;
- (BOOL)isBeingDismissed;
- (BOOL)isMovingToParentViewController;
- (BOOL)isMovingFromParentViewController;
- (id)navigationController;
- (id)tabBarController;
- (id)splitViewController;
- (UINavigationItem *)navigationItem;
- (UITabBarItem *)tabBarItem;
- (void)setTabBarItem:(UITabBarItem *)item;
- (void)didReceiveMemoryWarning;
- (NSInteger)preferredStatusBarStyle;
- (BOOL)prefersStatusBarHidden;
- (NSInteger)preferredStatusBarUpdateAnimation;
- (void)setNeedsStatusBarAppearanceUpdate;
- (BOOL)shouldAutorotate;
- (NSUInteger)supportedInterfaceOrientations;
- (NSInteger)preferredInterfaceOrientationForPresentation;
- (UITraitCollection *)traitCollection;
- (BOOL)definesPresentationContext;
- (void)setDefinesPresentationContext:(BOOL)defines;
- (BOOL)providesPresentationContextTransitionStyle;
- (void)setProvidesPresentationContextTransitionStyle:(BOOL)provides;
- (NSInteger)modalPresentationStyle;
- (void)setModalPresentationStyle:(NSInteger)style;
- (NSInteger)modalTransitionStyle;
- (void)setModalTransitionStyle:(NSInteger)style;
- (CGSize)preferredContentSize;
- (void)setPreferredContentSize:(CGSize)size;
- (NSInteger)edgesForExtendedLayout;
- (void)setEdgesForExtendedLayout:(NSInteger)edges;
- (BOOL)extendedLayoutIncludesOpaqueBars;
- (void)setExtendedLayoutIncludesOpaqueBars:(BOOL)includes;
- (BOOL)isEditing;
- (void)setEditing:(BOOL)editing animated:(BOOL)animated;
- (NSArray *)toolbarItems;
- (void)setToolbarItems:(NSArray *)items;
- (void)setToolbarItems:(NSArray *)items animated:(BOOL)animated;
- (NSString *)restorationIdentifier;
- (void)setRestorationIdentifier:(NSString *)identifier;
- (NSString *)nibName;
- (NSBundle *)nibBundle;
- (void)beginAppearanceTransition:(BOOL)isAppearing animated:(BOOL)animated;
- (void)endAppearanceTransition;
@end

// --- Slice 2: scroll, bars, containers ------------------------

typedef enum {
    UITableViewStylePlain = 0,
    UITableViewStyleGrouped = 1,
    UITableViewStyleInsetGrouped = 2
} UITableViewStyle;

typedef enum {
    UITableViewCellStyleDefault = 0,
    UITableViewCellStyleValue1 = 1,
    UITableViewCellStyleValue2 = 2,
    UITableViewCellStyleSubtitle = 3
} UITableViewCellStyle;

typedef enum {
    UITableViewCellAccessoryNone = 0,
    UITableViewCellAccessoryDisclosureIndicator = 1,
    UITableViewCellAccessoryDetailDisclosureButton = 2,
    UITableViewCellAccessoryCheckmark = 3,
    UITableViewCellAccessoryDetailButton = 4
} UITableViewCellAccessoryType;

typedef enum {
    UITableViewCellSeparatorStyleNone = 0,
    UITableViewCellSeparatorStyleSingleLine = 1
} UITableViewCellSeparatorStyle;

typedef enum {
    UITableViewCellSelectionStyleNone = 0,
    UITableViewCellSelectionStyleBlue = 1,
    UITableViewCellSelectionStyleGray = 2,
    UITableViewCellSelectionStyleDefault = 3
} UITableViewCellSelectionStyle;

typedef enum {
    UITableViewScrollPositionNone = 0,
    UITableViewScrollPositionTop = 1,
    UITableViewScrollPositionMiddle = 2,
    UITableViewScrollPositionBottom = 3
} UITableViewScrollPosition;

typedef enum {
    UITableViewRowAnimationFade = 0,
    UITableViewRowAnimationRight = 1,
    UITableViewRowAnimationLeft = 2,
    UITableViewRowAnimationTop = 3,
    UITableViewRowAnimationBottom = 4,
    UITableViewRowAnimationNone = 5,
    UITableViewRowAnimationMiddle = 6,
    UITableViewRowAnimationAutomatic = 100
} UITableViewRowAnimation;

typedef enum {
    UICollectionViewScrollDirectionVertical = 0,
    UICollectionViewScrollDirectionHorizontal = 1
} UICollectionViewScrollDirection;

typedef enum {
    UICollectionViewScrollPositionNone = 0,
    UICollectionViewScrollPositionTop = 1,
    UICollectionViewScrollPositionCenteredVertically = 2,
    UICollectionViewScrollPositionBottom = 4,
    UICollectionViewScrollPositionLeft = 8,
    UICollectionViewScrollPositionCenteredHorizontally = 16,
    UICollectionViewScrollPositionRight = 32
} UICollectionViewScrollPosition;

extern NSString *const UICollectionElementKindSectionHeader;
extern NSString *const UICollectionElementKindSectionFooter;

@interface UIScrollView : UIView {
@public
    CGPoint _contentOffset;
    CGSize _contentSize;
    UIEdgeInsets _contentInset;
    UIEdgeInsets _adjustedContentInset;
    BOOL _scrollEnabled;
    BOOL _pagingEnabled;
    BOOL _bounces;
    BOOL _alwaysBounceVertical;
    BOOL _alwaysBounceHorizontal;
    BOOL _showsVerticalScrollIndicator;
    BOOL _showsHorizontalScrollIndicator;
    NSInteger _indicatorStyle;
    CGFloat _decelerationRate;
    id _delegate;
    BOOL _dragging;
    BOOL _tracking;
    BOOL _decelerating;
    CGFloat _minimumZoomScale;
    CGFloat _maximumZoomScale;
    CGFloat _zoomScale;
    BOOL _bouncesZoom;
    BOOL _delaysContentTouches;
    BOOL _canCancelContentTouches;
    NSInteger _keyboardDismissMode;
    NSInteger _contentInsetAdjustmentBehavior;
    BOOL _directionalLockEnabled;
    BOOL _scrollsToTop;
    BOOL _explicitContentSize;
    UIView *_refreshControl;
}
- (CGPoint)contentOffset;
- (void)setContentOffset:(CGPoint)offset;
- (void)setContentOffset:(CGPoint)offset animated:(BOOL)animated;
- (CGSize)contentSize;
- (void)setContentSize:(CGSize)size;
- (UIEdgeInsets)contentInset;
- (void)setContentInset:(UIEdgeInsets)inset;
- (UIEdgeInsets)adjustedContentInset;
- (BOOL)isScrollEnabled;
- (void)setScrollEnabled:(BOOL)enabled;
- (BOOL)isPagingEnabled;
- (void)setPagingEnabled:(BOOL)enabled;
- (BOOL)bounces;
- (void)setBounces:(BOOL)bounces;
- (BOOL)alwaysBounceVertical;
- (void)setAlwaysBounceVertical:(BOOL)always;
- (BOOL)alwaysBounceHorizontal;
- (void)setAlwaysBounceHorizontal:(BOOL)always;
- (BOOL)showsVerticalScrollIndicator;
- (void)setShowsVerticalScrollIndicator:(BOOL)shows;
- (BOOL)showsHorizontalScrollIndicator;
- (void)setShowsHorizontalScrollIndicator:(BOOL)shows;
- (NSInteger)indicatorStyle;
- (void)setIndicatorStyle:(NSInteger)style;
- (CGFloat)decelerationRate;
- (void)setDecelerationRate:(CGFloat)rate;
- (id)delegate;
- (void)setDelegate:(id)delegate;
- (BOOL)isDragging;
- (BOOL)isTracking;
- (BOOL)isDecelerating;
- (CGFloat)minimumZoomScale;
- (void)setMinimumZoomScale:(CGFloat)scale;
- (CGFloat)maximumZoomScale;
- (void)setMaximumZoomScale:(CGFloat)scale;
- (CGFloat)zoomScale;
- (void)setZoomScale:(CGFloat)scale;
- (void)setZoomScale:(CGFloat)scale animated:(BOOL)animated;
- (BOOL)bouncesZoom;
- (void)setBouncesZoom:(BOOL)bounces;
- (BOOL)delaysContentTouches;
- (void)setDelaysContentTouches:(BOOL)delays;
- (BOOL)canCancelContentTouches;
- (void)setCanCancelContentTouches:(BOOL)can;
- (NSInteger)keyboardDismissMode;
- (void)setKeyboardDismissMode:(NSInteger)mode;
- (NSInteger)contentInsetAdjustmentBehavior;
- (void)setContentInsetAdjustmentBehavior:(NSInteger)behavior;
- (void)scrollRectToVisible:(CGRect)rect animated:(BOOL)animated;
- (void)flashScrollIndicators;
- (BOOL)isDirectionalLockEnabled;
- (void)setDirectionalLockEnabled:(BOOL)enabled;
- (BOOL)scrollsToTop;
- (void)setScrollsToTop:(BOOL)scrolls;
- (UIView *)refreshControl;
- (void)setRefreshControl:(UIView *)control;
- (id)panGestureRecognizer;
- (id)pinchGestureRecognizer;
@end

@protocol UIScrollViewDelegate
- (void)scrollViewDidScroll:(UIScrollView *)scrollView;
- (void)scrollViewWillBeginDragging:(UIScrollView *)scrollView;
- (void)scrollViewDidEndDragging:(UIScrollView *)scrollView willDecelerate:(BOOL)decelerate;
- (void)scrollViewDidEndDecelerating:(UIScrollView *)scrollView;
- (void)scrollViewDidEndScrollingAnimation:(UIScrollView *)scrollView;
- (UIView *)viewForZoomingInScrollView:(UIScrollView *)scrollView;
- (void)scrollViewWillBeginZooming:(UIScrollView *)scrollView withView:(UIView *)view;
- (void)scrollViewDidEndZooming:(UIScrollView *)scrollView withView:(UIView *)view atScale:(CGFloat)scale;
- (void)scrollViewDidZoom:(UIScrollView *)scrollView;
- (BOOL)scrollViewShouldScrollToTop:(UIScrollView *)scrollView;
- (void)scrollViewDidScrollToTop:(UIScrollView *)scrollView;
@end

// --- UITextView -----------------------------------------------

@interface UITextView : UIScrollView {
@public
    NSMutableString *_text;
    UIFont *_font;
    UIColor *_textColor;
    NSInteger _textAlignment;
    BOOL _editable;
    BOOL _selectable;
    NSRange _selectedRange;
    UIEdgeInsets _textContainerInset;
    NSUInteger _dataDetectorTypes;
    BOOL _clearsOnInsertion;
    BOOL _allowsEditingTextAttributes;
    NSDictionary *_typingAttributes;
    NSDictionary *_linkTextAttributes;
    id _attributedText;
    NSInteger _keyboardType;
    NSInteger _returnKeyType;
    NSInteger _autocapitalizationType;
    NSInteger _autocorrectionType;
    NSInteger _spellCheckingType;
    BOOL _secureTextEntry;
    BOOL _enablesReturnKeyAutomatically;
    UIView *_inputView;
    UIView *_inputAccessoryView;
    NSString *_textContentType;
    NSRange _markedRange;
    BOOL _hasMarkedText;
}
- (id)initWithFrame:(CGRect)frame textContainer:(id)container;
- (NSString *)text;
- (void)setText:(NSString *)text;
- (UIFont *)font;
- (void)setFont:(UIFont *)font;
- (UIColor *)textColor;
- (void)setTextColor:(UIColor *)color;
- (NSInteger)textAlignment;
- (void)setTextAlignment:(NSInteger)alignment;
- (id)delegate;
- (void)setDelegate:(id)delegate;
- (BOOL)isEditable;
- (void)setEditable:(BOOL)editable;
- (BOOL)isSelectable;
- (void)setSelectable:(BOOL)selectable;
- (NSRange)selectedRange;
- (void)setSelectedRange:(NSRange)range;
- (UITextRange *)selectedTextRange;
- (void)setSelectedTextRange:(UITextRange *)range;
- (UITextPosition *)beginningOfDocument;
- (UITextPosition *)endOfDocument;
- (UITextPosition *)positionFromPosition:(UITextPosition *)position offset:(NSInteger)offset;
- (UITextPosition *)positionFromPosition:(UITextPosition *)position inDirection:(NSInteger)direction offset:(NSInteger)offset;
- (NSInteger)comparePosition:(UITextPosition *)position toPosition:(UITextPosition *)other;
- (NSInteger)offsetFromPosition:(UITextPosition *)from toPosition:(UITextPosition *)to;
- (UITextPosition *)positionWithinRange:(UITextRange *)range farthestInDirection:(NSInteger)direction;
- (UITextRange *)characterRangeByExtendingPosition:(UITextPosition *)position inDirection:(NSInteger)direction;
- (NSString *)textInRange:(UITextRange *)range;
- (void)replaceRange:(UITextRange *)range withText:(NSString *)text;
- (UITextRange *)markedTextRange;
- (void)setMarkedText:(NSString *)markedText selectedRange:(NSRange)selectedRange;
- (void)unmarkText;
- (id)tokenizer;
- (void)scrollRangeToVisible:(NSRange)range;

- (UIEdgeInsets)textContainerInset;
- (void)setTextContainerInset:(UIEdgeInsets)inset;
- (NSUInteger)dataDetectorTypes;
- (void)setDataDetectorTypes:(NSUInteger)types;
- (BOOL)clearsOnInsertion;
- (void)setClearsOnInsertion:(BOOL)clears;
- (BOOL)allowsEditingTextAttributes;
- (void)setAllowsEditingTextAttributes:(BOOL)allows;
- (NSDictionary *)typingAttributes;
- (void)setTypingAttributes:(NSDictionary *)attributes;
- (NSDictionary *)linkTextAttributes;
- (void)setLinkTextAttributes:(NSDictionary *)attributes;
- (id)attributedText;
- (void)setAttributedText:(id)text;
- (NSInteger)keyboardType;
- (void)setKeyboardType:(NSInteger)type;
- (NSInteger)returnKeyType;
- (void)setReturnKeyType:(NSInteger)type;
- (NSInteger)autocapitalizationType;
- (void)setAutocapitalizationType:(NSInteger)type;
- (NSInteger)autocorrectionType;
- (void)setAutocorrectionType:(NSInteger)type;
- (NSInteger)spellCheckingType;
- (void)setSpellCheckingType:(NSInteger)type;
- (BOOL)isSecureTextEntry;
- (void)setSecureTextEntry:(BOOL)secure;
- (BOOL)enablesReturnKeyAutomatically;
- (void)setEnablesReturnKeyAutomatically:(BOOL)enables;
- (UIView *)inputView;
- (void)setInputView:(UIView *)view;
- (UIView *)inputAccessoryView;
- (void)setInputAccessoryView:(UIView *)view;
- (NSString *)textContentType;
- (void)setTextContentType:(NSString *)type;
- (id)textStorage;
- (id)layoutManager;
- (id)textContainer;
- (id)textLayoutManager;
- (id)textContentStorage;
- (void)insertText:(NSString *)text;
- (void)deleteBackward;
- (BOOL)hasText;
- (void)scrollRangeToVisible:(NSRange)range;
@end

@protocol UITextViewDelegate
- (BOOL)textViewShouldBeginEditing:(UITextView *)textView;
- (void)textViewDidBeginEditing:(UITextView *)textView;
- (BOOL)textViewShouldEndEditing:(UITextView *)textView;
- (void)textViewDidEndEditing:(UITextView *)textView;
- (BOOL)textView:(UITextView *)textView shouldChangeTextInRange:(NSRange)range replacementText:(NSString *)text;
- (void)textViewDidChange:(UITextView *)textView;
- (void)textViewDidChangeSelection:(UITextView *)textView;
@end

@interface UINavigationBar : UIView {
@public
    NSMutableArray *_items;
    UIColor *_barTintColor;
    NSDictionary *_titleTextAttributes;
    NSDictionary *_largeTitleTextAttributes;
    BOOL _prefersLargeTitles;
    BOOL _isTranslucent;
    UIImage *_shadowImage;
    UIImage *_backgroundImage;
    id _delegate;
}
- (NSArray *)items;
- (void)setItems:(NSArray *)items;
- (void)setItems:(NSArray *)items animated:(BOOL)animated;
- (UINavigationItem *)topItem;
- (UINavigationItem *)backItem;
- (void)pushNavigationItem:(UINavigationItem *)item animated:(BOOL)animated;
- (UINavigationItem *)popNavigationItemAnimated:(BOOL)animated;
- (UIColor *)barTintColor;
- (void)setBarTintColor:(UIColor *)color;
- (NSDictionary *)titleTextAttributes;
- (void)setTitleTextAttributes:(NSDictionary *)attributes;
- (NSDictionary *)largeTitleTextAttributes;
- (void)setLargeTitleTextAttributes:(NSDictionary *)attributes;
- (BOOL)prefersLargeTitles;
- (void)setPrefersLargeTitles:(BOOL)prefers;
- (BOOL)isTranslucent;
- (void)setTranslucent:(BOOL)translucent;
- (UIImage *)shadowImage;
- (void)setShadowImage:(UIImage *)image;
- (UIImage *)backgroundImageForBarMetrics:(NSInteger)metrics;
- (void)setBackgroundImage:(UIImage *)image forBarMetrics:(NSInteger)metrics;
- (id)delegate;
- (void)setDelegate:(id)delegate;
@end

@interface UIToolbar : UIView {
@public
    NSArray *_items;
    UIColor *_barTintColor;
    BOOL _isTranslucent;
    UIImage *_shadowImage;
    id _delegate;
}
- (NSArray *)items;
- (void)setItems:(NSArray *)items;
- (void)setItems:(NSArray *)items animated:(BOOL)animated;
- (UIColor *)barTintColor;
- (void)setBarTintColor:(UIColor *)color;
- (BOOL)isTranslucent;
- (void)setTranslucent:(BOOL)translucent;
- (UIImage *)shadowImage;
- (void)setShadowImage:(UIImage *)image;
- (id)delegate;
- (void)setDelegate:(id)delegate;
@end

@interface UITabBar : UIView {
@public
    NSArray *_items;
    UITabBarItem *_selectedItem;
    UIColor *_barTintColor;
    UIColor *_unselectedItemTintColor;
    BOOL _isTranslucent;
    UIImage *_shadowImage;
    UIImage *_backgroundImage;
    id _delegate;
}
- (NSArray *)items;
- (void)setItems:(NSArray *)items;
- (void)setItems:(NSArray *)items animated:(BOOL)animated;
- (UITabBarItem *)selectedItem;
- (void)setSelectedItem:(UITabBarItem *)item;
- (UIColor *)barTintColor;
- (void)setBarTintColor:(UIColor *)color;
- (UIColor *)unselectedItemTintColor;
- (void)setUnselectedItemTintColor:(UIColor *)color;
- (BOOL)isTranslucent;
- (void)setTranslucent:(BOOL)translucent;
- (UIImage *)shadowImage;
- (void)setShadowImage:(UIImage *)image;
- (UIImage *)backgroundImage;
- (void)setBackgroundImage:(UIImage *)image;
- (id)delegate;
- (void)setDelegate:(id)delegate;
@end

@interface UINib : NSObject {
@public
    NSString *_nibName;
    NSData *_nibData;
}
+ (UINib *)nibWithNibName:(NSString *)name bundle:(NSBundle *)bundle;
+ (UINib *)nibWithData:(NSData *)data bundle:(NSBundle *)bundle;
- (id)initWithNibName:(NSString *)name bundle:(NSBundle *)bundle;
- (id)initWithData:(NSData *)data bundle:(NSBundle *)bundle;
- (NSArray *)instantiateWithOwner:(id)owner options:(NSDictionary *)options;
@end

@interface UIStoryboardSegue : NSObject {
@public
    NSString *_identifier;
    UIViewController *_sourceViewController;
    UIViewController *_destinationViewController;
}
- (id)initWithIdentifier:(NSString *)identifier
                  source:(UIViewController *)source
             destination:(UIViewController *)destination;
- (NSString *)identifier;
- (UIViewController *)sourceViewController;
- (UIViewController *)destinationViewController;
- (void)perform;
@end

@interface UIStoryboard : NSObject {
@public
    NSString *_name;
}
+ (UIStoryboard *)storyboardWithName:(NSString *)name bundle:(NSBundle *)bundle;
- (id)initWithName:(NSString *)name bundle:(NSBundle *)bundle;
- (UIViewController *)instantiateInitialViewController;
- (UIViewController *)instantiateViewControllerWithIdentifier:(NSString *)identifier;
@end

@interface UINavigationController : UIViewController {
@public
    NSMutableArray *_viewControllers;
    UINavigationBar *_navigationBar;
    UIToolbar *_toolbar;
    id _delegate;
    BOOL _navigationBarHidden;
    BOOL _toolbarHidden;
    BOOL _hidesBarsOnSwipe;
    BOOL _hidesBarsOnTap;
    BOOL _hidesBarsWhenKeyboardAppears;
    BOOL _hidesBarsWhenVerticallyCompact;
}
- (id)initWithRootViewController:(UIViewController *)rootViewController;
- (id)initWithNavigationBarClass:(Class)navigationBarClass
                    toolbarClass:(Class)toolbarClass;
- (NSArray *)viewControllers;
- (void)setViewControllers:(NSArray *)viewControllers;
- (void)setViewControllers:(NSArray *)viewControllers animated:(BOOL)animated;
- (UIViewController *)topViewController;
- (UIViewController *)visibleViewController;
- (void)pushViewController:(UIViewController *)viewController
                  animated:(BOOL)animated;
- (UIViewController *)popViewControllerAnimated:(BOOL)animated;
- (NSArray *)popToRootViewControllerAnimated:(BOOL)animated;
- (NSArray *)popToViewController:(UIViewController *)viewController
                        animated:(BOOL)animated;
- (UINavigationBar *)navigationBar;
- (UIToolbar *)toolbar;
- (id)delegate;
- (void)setDelegate:(id)delegate;
- (BOOL)isNavigationBarHidden;
- (void)setNavigationBarHidden:(BOOL)hidden;
- (void)setNavigationBarHidden:(BOOL)hidden animated:(BOOL)animated;
- (BOOL)isToolbarHidden;
- (void)setToolbarHidden:(BOOL)hidden;
- (void)setToolbarHidden:(BOOL)hidden animated:(BOOL)animated;
- (BOOL)hidesBarsOnSwipe;
- (void)setHidesBarsOnSwipe:(BOOL)hides;
- (BOOL)hidesBarsOnTap;
- (void)setHidesBarsOnTap:(BOOL)hides;
- (BOOL)hidesBarsWhenKeyboardAppears;
- (void)setHidesBarsWhenKeyboardAppears:(BOOL)hides;
- (BOOL)hidesBarsWhenVerticallyCompact;
- (void)setHidesBarsWhenVerticallyCompact:(BOOL)hides;
- (UIGestureRecognizer *)interactivePopGestureRecognizer;
@end

@interface UITabBarController : UIViewController {
@public
    NSMutableArray *_viewControllers;
    NSInteger _selectedIndex;
    UITabBar *_tabBar;
    id _delegate;
    NSArray *_customizableViewControllers;
}
- (NSArray *)viewControllers;
- (void)setViewControllers:(NSArray *)viewControllers;
- (void)setViewControllers:(NSArray *)viewControllers animated:(BOOL)animated;
- (NSUInteger)selectedIndex;
- (void)setSelectedIndex:(NSUInteger)index;
- (UIViewController *)selectedViewController;
- (void)setSelectedViewController:(UIViewController *)viewController;
- (UITabBar *)tabBar;
- (id)delegate;
- (void)setDelegate:(id)delegate;
- (NSArray *)customizableViewControllers;
- (void)setCustomizableViewControllers:(NSArray *)viewControllers;
- (UINavigationController *)moreNavigationController;
@end

@protocol NSObject
- (BOOL)respondsToSelector:(SEL)aSelector;
- (BOOL)isKindOfClass:(Class)aClass;
@end

@protocol UITableViewDataSource <NSObject>
@required
- (NSInteger)tableView:(UITableView *)tableView
    numberOfRowsInSection:(NSInteger)section;
- (UITableViewCell *)tableView:(UITableView *)tableView
         cellForRowAtIndexPath:(NSIndexPath *)indexPath;
@optional
- (NSInteger)numberOfSectionsInTableView:(UITableView *)tableView;
- (NSString *)tableView:(UITableView *)tableView
    titleForHeaderInSection:(NSInteger)section;
- (NSString *)tableView:(UITableView *)tableView
    titleForFooterInSection:(NSInteger)section;
- (BOOL)tableView:(UITableView *)tableView
    canEditRowAtIndexPath:(NSIndexPath *)indexPath;
- (BOOL)tableView:(UITableView *)tableView
    canMoveRowAtIndexPath:(NSIndexPath *)indexPath;
- (void)tableView:(UITableView *)tableView
    commitEditingStyle:(NSInteger)editingStyle
    forRowAtIndexPath:(NSIndexPath *)indexPath;
- (void)tableView:(UITableView *)tableView
    moveRowAtIndexPath:(NSIndexPath *)sourceIndexPath
           toIndexPath:(NSIndexPath *)destinationIndexPath;
@end

@protocol UITableViewDelegate <NSObject>
@optional
- (void)tableView:(UITableView *)tableView
    didSelectRowAtIndexPath:(NSIndexPath *)indexPath;
- (void)tableView:(UITableView *)tableView
    didDeselectRowAtIndexPath:(NSIndexPath *)indexPath;
- (NSIndexPath *)tableView:(UITableView *)tableView
    willSelectRowAtIndexPath:(NSIndexPath *)indexPath;
- (NSIndexPath *)tableView:(UITableView *)tableView
    willDeselectRowAtIndexPath:(NSIndexPath *)indexPath;
- (CGFloat)tableView:(UITableView *)tableView
    heightForRowAtIndexPath:(NSIndexPath *)indexPath;
- (CGFloat)tableView:(UITableView *)tableView
    heightForHeaderInSection:(NSInteger)section;
- (CGFloat)tableView:(UITableView *)tableView
    heightForFooterInSection:(NSInteger)section;
- (UIView *)tableView:(UITableView *)tableView
    viewForHeaderInSection:(NSInteger)section;
- (UIView *)tableView:(UITableView *)tableView
    viewForFooterInSection:(NSInteger)section;
- (void)tableView:(UITableView *)tableView
    willDisplayCell:(UITableViewCell *)cell
    forRowAtIndexPath:(NSIndexPath *)indexPath;
- (void)tableView:(UITableView *)tableView
    didEndDisplayingCell:(UITableViewCell *)cell
    forRowAtIndexPath:(NSIndexPath *)indexPath;
- (void)tableView:(UITableView *)tableView
    accessoryButtonTappedForRowWithIndexPath:(NSIndexPath *)indexPath;
- (NSInteger)tableView:(UITableView *)tableView
    editingStyleForRowAtIndexPath:(NSIndexPath *)indexPath;
@end

@interface UITableViewCell : UIView {
@public
    NSInteger _style;
    NSString *_reuseIdentifier;
    UIView *_contentView;
    UILabel *_textLabel;
    UILabel *_detailTextLabel;
    UIImageView *_imageView;
    UIView *_backgroundView;
    UIView *_selectedBackgroundView;
    UIView *_accessoryView;
    NSInteger _accessoryType;
    NSInteger _selectionStyle;
    BOOL _selected;
    BOOL _highlighted;
    BOOL _editing;
    BOOL _showingDeleteConfirmation;
    NSInteger _indentationLevel;
    CGFloat _indentationWidth;
    UIEdgeInsets _separatorInset;
    UIView *_separatorView;
    UILabel *_accessoryLabel;
    BOOL _guRegistered;
    UIColor *_guAppBackgroundColor;
}
- (id)initWithStyle:(UITableViewCellStyle)style
    reuseIdentifier:(NSString *)reuseIdentifier;
- (NSString *)reuseIdentifier;
- (UIView *)contentView;
- (UILabel *)textLabel;
- (UILabel *)detailTextLabel;
- (UIImageView *)imageView;
- (UIView *)backgroundView;
- (void)setBackgroundView:(UIView *)view;
- (UIView *)selectedBackgroundView;
- (void)setSelectedBackgroundView:(UIView *)view;
- (UIView *)accessoryView;
- (void)setAccessoryView:(UIView *)view;
- (UITableViewCellAccessoryType)accessoryType;
- (void)setAccessoryType:(UITableViewCellAccessoryType)type;
- (UITableViewCellSelectionStyle)selectionStyle;
- (void)setSelectionStyle:(UITableViewCellSelectionStyle)style;
- (BOOL)isSelected;
- (void)setSelected:(BOOL)selected;
- (void)setSelected:(BOOL)selected animated:(BOOL)animated;
- (BOOL)isHighlighted;
- (void)setHighlighted:(BOOL)highlighted;
- (void)setHighlighted:(BOOL)highlighted animated:(BOOL)animated;
- (BOOL)isEditing;
- (void)setEditing:(BOOL)editing animated:(BOOL)animated;
- (BOOL)showingDeleteConfirmation;
- (NSInteger)indentationLevel;
- (void)setIndentationLevel:(NSInteger)level;
- (CGFloat)indentationWidth;
- (void)setIndentationWidth:(CGFloat)width;
- (UIEdgeInsets)separatorInset;
- (void)setSeparatorInset:(UIEdgeInsets)inset;
- (void)prepareForReuse;
@end

@interface UITableView : UIScrollView {
@public
    NSInteger _style;
    id _dataSource;
    CGFloat _rowHeight;
    CGFloat _estimatedRowHeight;
    CGFloat _sectionHeaderHeight;
    CGFloat _sectionFooterHeight;
    CGFloat _estimatedSectionHeaderHeight;
    CGFloat _estimatedSectionFooterHeight;
    NSInteger _separatorStyle;
    UIColor *_separatorColor;
    UIEdgeInsets _separatorInset;
    UIView *_tableHeaderView;
    UIView *_tableFooterView;
    UIView *_backgroundView;
    BOOL _allowsSelection;
    BOOL _allowsMultipleSelection;
    BOOL _allowsSelectionDuringEditing;
    BOOL _allowsMultipleSelectionDuringEditing;
    BOOL _editing;
    BOOL _remembersLastFocusedIndexPath;
    NSMutableDictionary *_cellClasses;
    NSMutableDictionary *_reusePools;
    NSMutableArray *_visibleCells;
    NSMutableArray *_visibleIndexPaths;
    NSMutableArray *_sectionCounts;
    NSMutableArray *_sectionHeaderViews;
    NSMutableArray *_sectionFooterViews;
    NSMutableArray *_sectionHeaderHeights;
    NSMutableArray *_sectionFooterHeights;
    NSMutableArray *_rowHeights;
    NSMutableArray *_selectedIndexPaths;
    NSMutableArray *_sectionOffsets;
    NSInteger _updateDepth;
    BOOL _needsReload;
}
- (id)initWithFrame:(CGRect)frame style:(UITableViewStyle)style;
- (UITableViewStyle)style;
- (id)dataSource;
- (void)setDataSource:(id)dataSource;
- (CGFloat)rowHeight;
- (void)setRowHeight:(CGFloat)height;
- (CGFloat)estimatedRowHeight;
- (void)setEstimatedRowHeight:(CGFloat)height;
- (CGFloat)sectionHeaderHeight;
- (void)setSectionHeaderHeight:(CGFloat)height;
- (CGFloat)sectionFooterHeight;
- (void)setSectionFooterHeight:(CGFloat)height;
- (CGFloat)estimatedSectionHeaderHeight;
- (void)setEstimatedSectionHeaderHeight:(CGFloat)height;
- (CGFloat)estimatedSectionFooterHeight;
- (void)setEstimatedSectionFooterHeight:(CGFloat)height;
- (UITableViewCellSeparatorStyle)separatorStyle;
- (void)setSeparatorStyle:(UITableViewCellSeparatorStyle)style;
- (UIColor *)separatorColor;
- (void)setSeparatorColor:(UIColor *)color;
- (UIEdgeInsets)separatorInset;
- (void)setSeparatorInset:(UIEdgeInsets)inset;
- (UIView *)tableHeaderView;
- (void)setTableHeaderView:(UIView *)view;
- (UIView *)tableFooterView;
- (void)setTableFooterView:(UIView *)view;
- (UIView *)backgroundView;
- (void)setBackgroundView:(UIView *)view;
- (BOOL)allowsSelection;
- (void)setAllowsSelection:(BOOL)allows;
- (BOOL)allowsMultipleSelection;
- (void)setAllowsMultipleSelection:(BOOL)allows;
- (BOOL)allowsSelectionDuringEditing;
- (void)setAllowsSelectionDuringEditing:(BOOL)allows;
- (BOOL)allowsMultipleSelectionDuringEditing;
- (void)setAllowsMultipleSelectionDuringEditing:(BOOL)allows;
- (BOOL)isEditing;
- (void)setEditing:(BOOL)editing animated:(BOOL)animated;
- (BOOL)remembersLastFocusedIndexPath;
- (void)setRemembersLastFocusedIndexPath:(BOOL)remembers;
- (void)reloadData;
- (NSInteger)numberOfSections;
- (NSInteger)numberOfRowsInSection:(NSInteger)section;
- (CGRect)rectForSection:(NSInteger)section;
- (CGRect)rectForHeaderInSection:(NSInteger)section;
- (CGRect)rectForFooterInSection:(NSInteger)section;
- (CGRect)rectForRowAtIndexPath:(NSIndexPath *)indexPath;
- (NSIndexPath *)indexPathForRowAtPoint:(CGPoint)point;
- (NSIndexPath *)indexPathForCell:(UITableViewCell *)cell;
- (NSArray *)indexPathsForRowsInRect:(CGRect)rect;
- (UITableViewCell *)cellForRowAtIndexPath:(NSIndexPath *)indexPath;
- (NSArray *)visibleCells;
- (NSArray *)indexPathsForVisibleRows;
- (void)scrollToRowAtIndexPath:(NSIndexPath *)indexPath
              atScrollPosition:(UITableViewScrollPosition)position
                      animated:(BOOL)animated;
- (void)registerClass:(Class)cellClass
    forCellReuseIdentifier:(NSString *)identifier;
- (void)registerNib:(id)nib forCellReuseIdentifier:(NSString *)identifier;
- (UITableViewCell *)dequeueReusableCellWithIdentifier:(NSString *)identifier;
- (UITableViewCell *)dequeueReusableCellWithIdentifier:(NSString *)identifier
                                          forIndexPath:(NSIndexPath *)indexPath;
- (void)selectRowAtIndexPath:(NSIndexPath *)indexPath
                    animated:(BOOL)animated
              scrollPosition:(UITableViewScrollPosition)position;
- (void)deselectRowAtIndexPath:(NSIndexPath *)indexPath animated:(BOOL)animated;
- (NSIndexPath *)indexPathForSelectedRow;
- (NSArray *)indexPathsForSelectedRows;
- (void)beginUpdates;
- (void)endUpdates;
- (void)insertSections:(NSIndexSet *)sections
      withRowAnimation:(UITableViewRowAnimation)animation;
- (void)deleteSections:(NSIndexSet *)sections
      withRowAnimation:(UITableViewRowAnimation)animation;
- (void)reloadSections:(NSIndexSet *)sections
      withRowAnimation:(UITableViewRowAnimation)animation;
- (void)moveSection:(NSInteger)section toSection:(NSInteger)newSection;
- (void)insertRowsAtIndexPaths:(NSArray *)indexPaths
              withRowAnimation:(UITableViewRowAnimation)animation;
- (void)deleteRowsAtIndexPaths:(NSArray *)indexPaths
              withRowAnimation:(UITableViewRowAnimation)animation;
- (void)reloadRowsAtIndexPaths:(NSArray *)indexPaths
              withRowAnimation:(UITableViewRowAnimation)animation;
- (void)moveRowAtIndexPath:(NSIndexPath *)indexPath
               toIndexPath:(NSIndexPath *)newIndexPath;
@end

@interface UICollectionReusableView : UIView {
@public
    NSString *_reuseIdentifier;
    BOOL _guRegistered;
}
- (NSString *)reuseIdentifier;
- (void)prepareForReuse;
- (void)applyLayoutAttributes:(UICollectionViewLayoutAttributes *)attributes;
@end

@interface UICollectionViewCell : UICollectionReusableView {
@public
    UIView *_contentView;
    UIView *_backgroundView;
    UIView *_selectedBackgroundView;
    BOOL _selected;
    BOOL _highlighted;
}
- (UIView *)contentView;
- (UIView *)backgroundView;
- (void)setBackgroundView:(UIView *)view;
- (UIView *)selectedBackgroundView;
- (void)setSelectedBackgroundView:(UIView *)view;
- (BOOL)isSelected;
- (void)setSelected:(BOOL)selected;
- (BOOL)isHighlighted;
- (void)setHighlighted:(BOOL)highlighted;
@end

@interface UICollectionViewLayoutAttributes : NSObject {
@public
    CGRect _frame;
    NSIndexPath *_indexPath;
    NSString *_representedElementKind;
    NSInteger _representedElementCategory;
    CGFloat _alpha;
    NSInteger _zIndex;
    CGPoint _center;
    CGSize _size;
    BOOL _hidden;
}
+ (UICollectionViewLayoutAttributes *)layoutAttributesForCellWithIndexPath:(NSIndexPath *)indexPath;
+ (UICollectionViewLayoutAttributes *)layoutAttributesForSupplementaryViewOfKind:(NSString *)kind
                                                                     withIndexPath:(NSIndexPath *)indexPath;
- (CGRect)frame;
- (void)setFrame:(CGRect)frame;
- (NSIndexPath *)indexPath;
- (NSString *)representedElementKind;
- (NSInteger)representedElementCategory;
- (CGFloat)alpha;
- (void)setAlpha:(CGFloat)alpha;
- (NSInteger)zIndex;
- (void)setZIndex:(NSInteger)zIndex;
- (CGPoint)center;
- (void)setCenter:(CGPoint)center;
- (CGSize)size;
- (void)setSize:(CGSize)size;
- (BOOL)isHidden;
- (void)setHidden:(BOOL)hidden;
@end

@interface UICollectionViewLayout : NSObject {
@public
    UICollectionView *_collectionView;
}
- (UICollectionView *)collectionView;
- (void)prepareLayout;
- (void)invalidateLayout;
- (CGSize)collectionViewContentSize;
- (UICollectionViewLayoutAttributes *)layoutAttributesForItemAtIndexPath:(NSIndexPath *)indexPath;
- (UICollectionViewLayoutAttributes *)layoutAttributesForSupplementaryViewOfKind:(NSString *)kind
                                                                     atIndexPath:(NSIndexPath *)indexPath;
@end

@interface UICollectionViewFlowLayout : UICollectionViewLayout {
@public
    CGFloat _minimumLineSpacing;
    CGFloat _minimumInteritemSpacing;
    CGSize _itemSize;
    CGSize _estimatedItemSize;
    UICollectionViewScrollDirection _scrollDirection;
    CGSize _headerReferenceSize;
    CGSize _footerReferenceSize;
    UIEdgeInsets _sectionInset;
    BOOL _sectionHeadersPinToVisibleBounds;
    BOOL _sectionFootersPinToVisibleBounds;
}
- (CGFloat)minimumLineSpacing;
- (void)setMinimumLineSpacing:(CGFloat)spacing;
- (CGFloat)minimumInteritemSpacing;
- (void)setMinimumInteritemSpacing:(CGFloat)spacing;
- (CGSize)itemSize;
- (void)setItemSize:(CGSize)size;
- (CGSize)estimatedItemSize;
- (void)setEstimatedItemSize:(CGSize)size;
- (UICollectionViewScrollDirection)scrollDirection;
- (void)setScrollDirection:(UICollectionViewScrollDirection)direction;
- (CGSize)headerReferenceSize;
- (void)setHeaderReferenceSize:(CGSize)size;
- (CGSize)footerReferenceSize;
- (void)setFooterReferenceSize:(CGSize)size;
- (UIEdgeInsets)sectionInset;
- (void)setSectionInset:(UIEdgeInsets)inset;
- (BOOL)sectionHeadersPinToVisibleBounds;
- (void)setSectionHeadersPinToVisibleBounds:(BOOL)pins;
- (BOOL)sectionFootersPinToVisibleBounds;
- (void)setSectionFootersPinToVisibleBounds:(BOOL)pins;
@end

@protocol UICollectionViewDataSource <NSObject>
@required
- (NSInteger)collectionView:(UICollectionView *)collectionView
     numberOfItemsInSection:(NSInteger)section;
- (UICollectionViewCell *)collectionView:(UICollectionView *)collectionView
                  cellForItemAtIndexPath:(NSIndexPath *)indexPath;
@optional
- (NSInteger)numberOfSectionsInCollectionView:(UICollectionView *)collectionView;
- (UICollectionReusableView *)collectionView:(UICollectionView *)collectionView
    viewForSupplementaryElementOfKind:(NSString *)kind
                          atIndexPath:(NSIndexPath *)indexPath;
@end

@protocol UICollectionViewDelegate <NSObject>
@optional
- (BOOL)collectionView:(UICollectionView *)collectionView
    shouldSelectItemAtIndexPath:(NSIndexPath *)indexPath;
- (BOOL)collectionView:(UICollectionView *)collectionView
    shouldDeselectItemAtIndexPath:(NSIndexPath *)indexPath;
- (void)collectionView:(UICollectionView *)collectionView
    didSelectItemAtIndexPath:(NSIndexPath *)indexPath;
- (void)collectionView:(UICollectionView *)collectionView
    didDeselectItemAtIndexPath:(NSIndexPath *)indexPath;
- (void)collectionView:(UICollectionView *)collectionView
    willDisplayCell:(UICollectionViewCell *)cell
    forItemAtIndexPath:(NSIndexPath *)indexPath;
- (void)collectionView:(UICollectionView *)collectionView
    didEndDisplayingCell:(UICollectionViewCell *)cell
    forItemAtIndexPath:(NSIndexPath *)indexPath;
- (BOOL)collectionView:(UICollectionView *)collectionView
    shouldHighlightItemAtIndexPath:(NSIndexPath *)indexPath;
- (void)collectionView:(UICollectionView *)collectionView
    didHighlightItemAtIndexPath:(NSIndexPath *)indexPath;
- (void)collectionView:(UICollectionView *)collectionView
    didUnhighlightItemAtIndexPath:(NSIndexPath *)indexPath;
@end

@protocol UICollectionViewDelegateFlowLayout <UICollectionViewDelegate>
@optional
- (CGSize)collectionView:(UICollectionView *)collectionView
                    layout:(UICollectionViewLayout *)layout
    sizeForItemAtIndexPath:(NSIndexPath *)indexPath;
- (UIEdgeInsets)collectionView:(UICollectionView *)collectionView
                        layout:(UICollectionViewLayout *)layout
        insetForSectionAtIndex:(NSInteger)section;
- (CGFloat)collectionView:(UICollectionView *)collectionView
                   layout:(UICollectionViewLayout *)layout
    minimumLineSpacingForSectionAtIndex:(NSInteger)section;
- (CGFloat)collectionView:(UICollectionView *)collectionView
                   layout:(UICollectionViewLayout *)layout
    minimumInteritemSpacingForSectionAtIndex:(NSInteger)section;
- (CGSize)collectionView:(UICollectionView *)collectionView
                  layout:(UICollectionViewLayout *)layout
    referenceSizeForHeaderInSection:(NSInteger)section;
- (CGSize)collectionView:(UICollectionView *)collectionView
                  layout:(UICollectionViewLayout *)layout
    referenceSizeForFooterInSection:(NSInteger)section;
@end

@interface UICollectionView : UIScrollView {
@public
    UICollectionViewLayout *_collectionViewLayout;
    id _dataSource;
    BOOL _allowsSelection;
    BOOL _allowsMultipleSelection;
    UIView *_backgroundView;
    BOOL _prefetchingEnabled;
    NSMutableDictionary *_cellClasses;
    NSMutableDictionary *_supplementaryClasses;
    NSMutableDictionary *_reusePools;
    NSMutableArray *_visibleCells;
    NSMutableArray *_visibleIndexPaths;
    NSMutableArray *_sectionCounts;
    NSMutableArray *_selectedIndexPaths;
    NSMutableArray *_itemFrames;
    NSMutableArray *_supplementaryViews;
    BOOL _needsReload;
}
- (id)initWithFrame:(CGRect)frame
    collectionViewLayout:(UICollectionViewLayout *)layout;
- (UICollectionViewLayout *)collectionViewLayout;
- (void)setCollectionViewLayout:(UICollectionViewLayout *)layout;
- (void)setCollectionViewLayout:(UICollectionViewLayout *)layout
                       animated:(BOOL)animated;
- (id)dataSource;
- (void)setDataSource:(id)dataSource;
- (BOOL)allowsSelection;
- (void)setAllowsSelection:(BOOL)allows;
- (BOOL)allowsMultipleSelection;
- (void)setAllowsMultipleSelection:(BOOL)allows;
- (UIView *)backgroundView;
- (void)setBackgroundView:(UIView *)view;
- (BOOL)isPrefetchingEnabled;
- (void)setPrefetchingEnabled:(BOOL)enabled;
- (void)reloadData;
- (NSInteger)numberOfSections;
- (NSInteger)numberOfItemsInSection:(NSInteger)section;
- (UICollectionViewCell *)cellForItemAtIndexPath:(NSIndexPath *)indexPath;
- (NSIndexPath *)indexPathForCell:(UICollectionViewCell *)cell;
- (NSArray *)visibleCells;
- (NSArray *)indexPathsForVisibleItems;
- (UICollectionViewLayoutAttributes *)layoutAttributesForItemAtIndexPath:(NSIndexPath *)indexPath;
- (UICollectionViewLayoutAttributes *)layoutAttributesForSupplementaryElementOfKind:(NSString *)kind
                                                                        atIndexPath:(NSIndexPath *)indexPath;
- (void)registerClass:(Class)cellClass
    forCellWithReuseIdentifier:(NSString *)identifier;
- (void)registerNib:(id)nib forCellWithReuseIdentifier:(NSString *)identifier;
- (void)registerClass:(Class)viewClass
    forSupplementaryViewOfKind:(NSString *)kind
           withReuseIdentifier:(NSString *)identifier;
- (void)registerNib:(id)nib
    forSupplementaryViewOfKind:(NSString *)kind
           withReuseIdentifier:(NSString *)identifier;
- (UICollectionViewCell *)dequeueReusableCellWithReuseIdentifier:(NSString *)identifier
                                                    forIndexPath:(NSIndexPath *)indexPath;
- (UICollectionReusableView *)dequeueReusableSupplementaryViewOfKind:(NSString *)kind
                                                 withReuseIdentifier:(NSString *)identifier
                                                        forIndexPath:(NSIndexPath *)indexPath;
- (void)selectItemAtIndexPath:(NSIndexPath *)indexPath
                     animated:(BOOL)animated
               scrollPosition:(UICollectionViewScrollPosition)position;
- (void)deselectItemAtIndexPath:(NSIndexPath *)indexPath animated:(BOOL)animated;
- (NSArray *)indexPathsForSelectedItems;
- (void)scrollToItemAtIndexPath:(NSIndexPath *)indexPath
               atScrollPosition:(UICollectionViewScrollPosition)position
                       animated:(BOOL)animated;
- (void)insertSections:(NSIndexSet *)sections;
- (void)deleteSections:(NSIndexSet *)sections;
- (void)reloadSections:(NSIndexSet *)sections;
- (void)moveSection:(NSInteger)section toSection:(NSInteger)newSection;
- (void)insertItemsAtIndexPaths:(NSArray *)indexPaths;
- (void)deleteItemsAtIndexPaths:(NSArray *)indexPaths;
- (void)reloadItemsAtIndexPaths:(NSArray *)indexPaths;
- (void)moveItemAtIndexPath:(NSIndexPath *)indexPath
                toIndexPath:(NSIndexPath *)newIndexPath;
- (void)performBatchUpdates:(void (^)(void))updates
                 completion:(void (^)(BOOL finished))completion;
@end

@interface UITableViewController : UIViewController {
@public
    UITableView *_tableView;
    NSInteger _tableStyle;
    BOOL _clearsSelectionOnViewWillAppear;
    BOOL _refreshControlSet;
    id _refreshControl;
}
- (id)initWithStyle:(UITableViewStyle)style;
- (UITableView *)tableView;
- (void)setTableView:(UITableView *)tableView;
- (BOOL)clearsSelectionOnViewWillAppear;
- (void)setClearsSelectionOnViewWillAppear:(BOOL)clears;
- (id)refreshControl;
- (void)setRefreshControl:(id)control;
@end

@interface UICollectionViewController : UIViewController {
@public
    UICollectionView *_collectionView;
    BOOL _clearsSelectionOnViewWillAppear;
}
- (id)initWithCollectionViewLayout:(UICollectionViewLayout *)layout;
- (UICollectionView *)collectionView;
- (void)setCollectionView:(UICollectionView *)collectionView;
- (BOOL)clearsSelectionOnViewWillAppear;
- (void)setClearsSelectionOnViewWillAppear:(BOOL)clears;
@end

// --- Auto Layout basics ---------------------------------------

@interface NSLayoutAnchor : NSObject {
@public
    id _item;
    NSInteger _attribute;
}
- (NSLayoutConstraint *)constraintEqualToAnchor:(NSLayoutAnchor *)anchor;
- (NSLayoutConstraint *)constraintEqualToAnchor:(NSLayoutAnchor *)anchor
                                       constant:(CGFloat)constant;
- (NSLayoutConstraint *)constraintGreaterThanOrEqualToAnchor:(NSLayoutAnchor *)anchor;
- (NSLayoutConstraint *)constraintGreaterThanOrEqualToAnchor:(NSLayoutAnchor *)anchor
                                                    constant:(CGFloat)constant;
- (NSLayoutConstraint *)constraintLessThanOrEqualToAnchor:(NSLayoutAnchor *)anchor;
- (NSLayoutConstraint *)constraintLessThanOrEqualToAnchor:(NSLayoutAnchor *)anchor
                                                 constant:(CGFloat)constant;
- (NSLayoutConstraint *)constraintEqualToConstant:(CGFloat)constant;
- (NSLayoutConstraint *)constraintGreaterThanOrEqualToConstant:(CGFloat)constant;
- (NSLayoutConstraint *)constraintLessThanOrEqualToConstant:(CGFloat)constant;
- (NSLayoutConstraint *)constraintEqualToAnchor:(NSLayoutAnchor *)anchor
                                     multiplier:(CGFloat)multiplier;
- (NSLayoutConstraint *)constraintEqualToAnchor:(NSLayoutAnchor *)anchor
                                     multiplier:(CGFloat)multiplier
                                       constant:(CGFloat)constant;
- (NSLayoutConstraint *)constraintGreaterThanOrEqualToAnchor:(NSLayoutAnchor *)anchor
                                                  multiplier:(CGFloat)multiplier
                                                    constant:(CGFloat)constant;
- (NSLayoutConstraint *)constraintLessThanOrEqualToAnchor:(NSLayoutAnchor *)anchor
                                               multiplier:(CGFloat)multiplier
                                                 constant:(CGFloat)constant;
@end

@interface NSLayoutConstraint : NSObject {
@public
    id _firstItem;
    NSInteger _firstAttribute;
    NSInteger _relation;
    id _secondItem;
    NSInteger _secondAttribute;
    CGFloat _multiplier;
    CGFloat _constant;
    CGFloat _priority;
    BOOL _active;
    NSString *_identifier;
}
+ (NSLayoutConstraint *)constraintWithItem:(id)view1
                                 attribute:(NSInteger)attribute1
                                 relatedBy:(NSInteger)relation
                                    toItem:(id)view2
                                 attribute:(NSInteger)attribute2
                                multiplier:(CGFloat)multiplier
                                  constant:(CGFloat)constant;
+ (void)activateConstraints:(NSArray *)constraints;
+ (void)deactivateConstraints:(NSArray *)constraints;
- (id)firstItem;
- (NSInteger)firstAttribute;
- (NSInteger)relation;
- (id)secondItem;
- (NSInteger)secondAttribute;
- (CGFloat)multiplier;
- (CGFloat)constant;
- (void)setConstant:(CGFloat)constant;
- (CGFloat)priority;
- (void)setPriority:(CGFloat)priority;
- (BOOL)isActive;
- (void)setActive:(BOOL)active;
- (NSString *)identifier;
- (void)setIdentifier:(NSString *)identifier;
@end

@interface UILayoutGuide : NSObject {
@public
    UIView *_owningView;
    NSString *_identifier;
}
- (UIView *)owningView;
- (CGRect)layoutFrame;
- (NSString *)identifier;
- (void)setIdentifier:(NSString *)identifier;
- (NSLayoutAnchor *)leftAnchor;
- (NSLayoutAnchor *)rightAnchor;
- (NSLayoutAnchor *)topAnchor;
- (NSLayoutAnchor *)bottomAnchor;
- (NSLayoutAnchor *)leadingAnchor;
- (NSLayoutAnchor *)trailingAnchor;
- (NSLayoutAnchor *)widthAnchor;
- (NSLayoutAnchor *)heightAnchor;
- (NSLayoutAnchor *)centerXAnchor;
- (NSLayoutAnchor *)centerYAnchor;
@end

// --- UIStackView ----------------------------------------------

@interface UIStackView : UIView {
@public
    NSMutableArray *_arrangedSubviews;
    NSInteger _axis;
    CGFloat _spacing;
    NSInteger _distribution;
    NSInteger _alignment;
    BOOL _baselineRelativeArrangement;
    BOOL _layoutMarginsRelativeArrangement;
    NSMutableDictionary *_customSpacing;
}
- (id)initWithArrangedSubviews:(NSArray *)views;
- (NSArray *)arrangedSubviews;
- (void)addArrangedSubview:(UIView *)view;
- (void)removeArrangedSubview:(UIView *)view;
- (void)insertArrangedSubview:(UIView *)view atIndex:(NSUInteger)index;
- (NSInteger)axis;
- (void)setAxis:(NSInteger)axis;
- (CGFloat)spacing;
- (void)setSpacing:(CGFloat)spacing;
- (NSInteger)distribution;
- (void)setDistribution:(NSInteger)distribution;
- (NSInteger)alignment;
- (void)setAlignment:(NSInteger)alignment;
- (BOOL)isBaselineRelativeArrangement;
- (void)setBaselineRelativeArrangement:(BOOL)baseline;
- (BOOL)isLayoutMarginsRelativeArrangement;
- (void)setLayoutMarginsRelativeArrangement:(BOOL)margins;
- (void)setCustomSpacing:(CGFloat)spacing afterView:(UIView *)view;
- (CGFloat)customSpacingAfterView:(UIView *)view;
@end

// --- UIPickerView ---------------------------------------------

@interface UIPickerView : UIView {
@public
    id _dataSource;
    id _delegate;
    BOOL _showsSelectionIndicator;
    NSMutableArray *_componentCounts;
    NSMutableArray *_componentTitles;
    NSMutableArray *_componentWidths;
    NSMutableArray *_rowHeights;
    NSMutableArray *_selectedRows;
}
- (id)dataSource;
- (void)setDataSource:(id)dataSource;
- (id)delegate;
- (void)setDelegate:(id)delegate;
- (BOOL)showsSelectionIndicator;
- (void)setShowsSelectionIndicator:(BOOL)shows;
- (NSInteger)numberOfComponents;
- (NSInteger)numberOfRowsInComponent:(NSInteger)component;
- (CGSize)rowSizeForComponent:(NSInteger)component;
- (UIView *)viewForRow:(NSInteger)row forComponent:(NSInteger)component;
- (void)reloadAllComponents;
- (void)reloadComponent:(NSInteger)component;
- (void)selectRow:(NSInteger)row inComponent:(NSInteger)component animated:(BOOL)animated;
- (NSInteger)selectedRowInComponent:(NSInteger)component;
@end

@protocol UIPickerViewDataSource
- (NSInteger)numberOfComponentsInPickerView:(UIPickerView *)pickerView;
- (NSInteger)pickerView:(UIPickerView *)pickerView numberOfRowsInComponent:(NSInteger)component;
@end

@protocol UIPickerViewDelegate
- (CGFloat)pickerView:(UIPickerView *)pickerView widthForComponent:(NSInteger)component;
- (CGFloat)pickerView:(UIPickerView *)pickerView rowHeightForComponent:(NSInteger)component;
- (NSString *)pickerView:(UIPickerView *)pickerView titleForRow:(NSInteger)row forComponent:(NSInteger)component;
- (id)pickerView:(UIPickerView *)pickerView attributedTitleForRow:(NSInteger)row forComponent:(NSInteger)component;
- (UIView *)pickerView:(UIPickerView *)pickerView viewForRow:(NSInteger)row forComponent:(NSInteger)component reusingView:(UIView *)view;
- (void)pickerView:(UIPickerView *)pickerView didSelectRow:(NSInteger)row inComponent:(NSInteger)component;
@end

@interface NSValue (GuestGeometry)
+ (NSValue *)valueWithCGRect:(CGRect)rect;
+ (NSValue *)valueWithCGPoint:(CGPoint)point;
+ (NSValue *)valueWithCGSize:(CGSize)size;
+ (NSValue *)valueWithUIEdgeInsets:(UIEdgeInsets)insets;
- (CGRect)CGRectValue;
- (CGPoint)CGPointValue;
- (CGSize)CGSizeValue;
- (UIEdgeInsets)UIEdgeInsetsValue;
@end

@interface UIView (GuestAnchors)
- (NSLayoutAnchor *)leftAnchor;
- (NSLayoutAnchor *)rightAnchor;
- (NSLayoutAnchor *)topAnchor;
- (NSLayoutAnchor *)bottomAnchor;
- (NSLayoutAnchor *)leadingAnchor;
- (NSLayoutAnchor *)trailingAnchor;
- (NSLayoutAnchor *)widthAnchor;
- (NSLayoutAnchor *)heightAnchor;
- (NSLayoutAnchor *)centerXAnchor;
- (NSLayoutAnchor *)centerYAnchor;
- (NSLayoutAnchor *)firstBaselineAnchor;
- (NSLayoutAnchor *)lastBaselineAnchor;
- (UILayoutGuide *)safeAreaLayoutGuide;
@end

#endif
