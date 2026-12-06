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
@class NSLayoutConstraint;
@class NSLayoutAnchor;
@class NSAttributedString;
@class NSData;
@class NSSet;
@class NSBundle;
@class UITraitCollection;
@class UIWindowScene;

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
void IOSGuestWindowSetRoot(id window, id viewController);
void IOSGuestWindowMakeKeyAndVisible(id window);
void IOSGuestWindowMakeKey(id window);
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
- (id)layer;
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
}
- (id)initWithNibName:(NSString *)nibName bundle:(NSBundle *)bundle;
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

#endif
