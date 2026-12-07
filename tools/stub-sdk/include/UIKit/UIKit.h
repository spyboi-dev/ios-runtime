// UIKit headers for the iOS Runtime HLE. Every method declared here
// is a selector the runtime executes through its host-side dispatch.
#ifndef IOS_RUNTIME_UIKIT_H
#define IOS_RUNTIME_UIKIT_H

#include <objc/objc.h>
#include <Foundation/Foundation.h>
#include <CoreGraphics/CGGeometry.h>

typedef long UIControlState;
typedef unsigned long UIControlEvents;

typedef enum {
    UIButtonTypeCustom = 0,
    UIButtonTypeSystem = 1,
    UIButtonTypeRoundedRect = 1
} UIButtonType;

typedef enum {
    NSTextAlignmentLeft = 0,
    NSTextAlignmentCenter = 1,
    NSTextAlignmentRight = 2
} NSTextAlignment;

typedef enum {
    UITextAlignmentLeft = 0,
    UITextAlignmentCenter = 1,
    UITextAlignmentRight = 2
} UITextAlignment;

enum {
    UIControlStateNormal = 0
};

enum {
    UIControlEventTouchUpInside = 1 << 6
};

int UIApplicationMain(int argc, char *argv[], NSString *principalClassName, NSString *delegateClassName);

@class UIApplication;

@protocol UIApplicationDelegate <NSObject>
@optional
- (BOOL)application:(UIApplication *)application didFinishLaunchingWithOptions:(NSDictionary *)launchOptions;
- (void)applicationWillResignActive:(UIApplication *)application;
- (void)applicationDidEnterBackground:(UIApplication *)application;
- (void)applicationWillEnterForeground:(UIApplication *)application;
- (void)applicationDidBecomeActive:(UIApplication *)application;
- (void)applicationWillTerminate:(UIApplication *)application;
@end

@class UITextView;
@class UIPickerView;
@class UIScrollView;

@interface UIResponder : NSObject
- (BOOL)becomeFirstResponder;
- (BOOL)resignFirstResponder;
- (BOOL)isFirstResponder;
- (BOOL)canBecomeFirstResponder;
@end

@interface UIApplication : UIResponder
+ (UIApplication *)sharedApplication;
@property (nonatomic, assign) id<UIApplicationDelegate> delegate;
@end

@interface UIView : NSObject
@property (nonatomic) CGRect frame;
@property (nonatomic) CGRect bounds;
@property (nonatomic, strong) id backgroundColor;
@property (nonatomic) NSInteger tag;
- (instancetype)initWithFrame:(CGRect)frame;
- (void)addSubview:(UIView *)view;
- (void)setFrame:(CGRect)frame;
- (void)setBackgroundColor:(id)color;
- (void)setHidden:(BOOL)hidden;
- (void)setAlpha:(float)alpha;
- (void)setContentHuggingPriority:(CGFloat)priority forAxis:(NSInteger)axis;
- (CGFloat)contentHuggingPriorityForAxis:(NSInteger)axis;
- (void)setContentCompressionResistancePriority:(CGFloat)priority forAxis:(NSInteger)axis;
- (CGFloat)contentCompressionResistancePriorityForAxis:(NSInteger)axis;
- (CGSize)intrinsicContentSize;
- (void)invalidateIntrinsicContentSize;
- (void)addGestureRecognizer:(id)recognizer;
- (void)removeGestureRecognizer:(id)recognizer;
- (NSArray *)gestureRecognizers;
@end

@interface UILabel : UIView
@property (nonatomic, strong) NSString *text;
@property (nonatomic) NSTextAlignment textAlignment;
@property (nonatomic, strong) id font;
- (void)setText:(NSString *)text;
- (void)setTextColor:(id)color;
- (void)setFont:(id)font;
@end

@interface UIButton : UIView
+ (instancetype)buttonWithType:(UIButtonType)buttonType;
- (void)setTitle:(NSString *)title forState:(UIControlState)state;
- (void)addTarget:(id)target action:(SEL)action forControlEvents:(UIControlEvents)controlEvents;
- (void)press;
@end

@interface UIImageView : UIView
@end

@interface UITableView : UIView
- (void)reloadData;
- (NSInteger)numberOfSections;
- (id)cellForRowAtIndexPath:(id)indexPath;
@end

@interface UIViewController : NSObject
@property (nonatomic, strong) UIView *view;
- (void)viewDidLoad;
- (void)viewWillAppear:(BOOL)animated;
- (void)viewDidAppear:(BOOL)animated;
- (void)didReceiveMemoryWarning;
@end

@interface UIWindow : UIView
@property (nonatomic, strong) UIViewController *rootViewController;
- (void)makeKeyAndVisible;
@end

@interface UINavigationController : UIViewController
- (void)pushViewController:(UIViewController *)viewController animated:(BOOL)animated;
- (UIViewController *)popViewControllerAnimated:(BOOL)animated;
@end

typedef struct UIEdgeInsets {
    CGFloat top, left, bottom, right;
} UIEdgeInsets;

static inline UIEdgeInsets UIEdgeInsetsMake(CGFloat top, CGFloat left,
                                            CGFloat bottom, CGFloat right) {
    UIEdgeInsets insets;
    insets.top = top;
    insets.left = left;
    insets.bottom = bottom;
    insets.right = right;
    return insets;
}

@protocol UIScrollViewDelegate <NSObject>
@optional
- (void)scrollViewDidScroll:(UIScrollView *)scrollView;
- (void)scrollViewWillBeginDragging:(UIScrollView *)scrollView;
- (void)scrollViewDidEndDragging:(UIScrollView *)scrollView willDecelerate:(BOOL)decelerate;
- (void)scrollViewDidEndDecelerating:(UIScrollView *)scrollView;
- (void)scrollViewDidEndScrollingAnimation:(UIScrollView *)scrollView;
- (void)scrollViewDidZoom:(UIScrollView *)scrollView;
@end

@interface UIScrollView : UIView
- (void)setContentOffset:(CGPoint)contentOffset;
- (void)setContentOffset:(CGPoint)contentOffset animated:(BOOL)animated;
- (CGPoint)contentOffset;
@property (nonatomic) CGSize contentSize;
@property (nonatomic, assign) id<UIScrollViewDelegate> delegate;
@property (nonatomic, getter=isPagingEnabled) BOOL pagingEnabled;
@property (nonatomic) BOOL bounces;
@property (nonatomic, getter=isScrollEnabled) BOOL scrollEnabled;
@property (nonatomic) UIEdgeInsets contentInset;
- (void)scrollRectToVisible:(CGRect)rect animated:(BOOL)animated;
@end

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

@class UIGestureRecognizer;
@class UITouch;
@class UIPress;
@class UIEvent;

@protocol UIGestureRecognizerDelegate <NSObject>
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
@end

typedef double NSTimeInterval;

@interface UIGestureRecognizer : NSObject
@property (nonatomic, readonly) UIGestureRecognizerState state;
@property (nonatomic, readonly) UIView *view;
@property (nonatomic, assign) id<UIGestureRecognizerDelegate> delegate;
@property (nonatomic, getter=isEnabled) BOOL enabled;
@property (nonatomic) BOOL cancelsTouchesInView;
@property (nonatomic) BOOL delaysTouchesBegan;
@property (nonatomic) BOOL delaysTouchesEnded;
@property (nonatomic) BOOL requiresExclusiveTouchType;
@property (nonatomic, copy) NSString *name;
- (id)initWithTarget:(id)target action:(SEL)action;
- (void)addTarget:(id)target action:(SEL)action;
- (void)removeTarget:(id)target action:(SEL)action;
- (void)requireGestureRecognizerToFail:(UIGestureRecognizer *)other;
- (CGPoint)locationInView:(UIView *)view;
- (CGPoint)locationOfTouch:(NSUInteger)touchIndex inView:(UIView *)view;
- (NSUInteger)numberOfTouches;
- (void)reset;
@end

@interface UITapGestureRecognizer : UIGestureRecognizer
@property (nonatomic) NSUInteger numberOfTapsRequired;
@property (nonatomic) NSUInteger numberOfTouchesRequired;
@property (nonatomic) NSInteger buttonMask;
@end

@interface UILongPressGestureRecognizer : UIGestureRecognizer
@property (nonatomic) NSTimeInterval minimumPressDuration;
@property (nonatomic) NSUInteger numberOfTouchesRequired;
@property (nonatomic) NSUInteger numberOfTapsRequired;
@property (nonatomic) CGFloat allowableMovement;
@property (nonatomic) NSInteger buttonMask;
@end

@interface UIPanGestureRecognizer : UIGestureRecognizer
@property (nonatomic) NSUInteger minimumNumberOfTouches;
@property (nonatomic) NSUInteger maximumNumberOfTouches;
@property (nonatomic) NSInteger buttonMask;
- (CGPoint)translationInView:(UIView *)view;
- (void)setTranslation:(CGPoint)translation inView:(UIView *)view;
- (CGPoint)velocityInView:(UIView *)view;
@end

@interface UIScreenEdgePanGestureRecognizer : UIPanGestureRecognizer
@property (nonatomic) UIRectEdge edges;
@end

@interface UISwipeGestureRecognizer : UIGestureRecognizer
@property (nonatomic) UISwipeGestureRecognizerDirection direction;
@property (nonatomic) NSUInteger numberOfTouchesRequired;
@property (nonatomic) NSInteger buttonMask;
@end

@interface UIPinchGestureRecognizer : UIGestureRecognizer
@property (nonatomic) CGFloat scale;
@property (nonatomic, readonly) CGFloat velocity;
@end

@interface UIRotationGestureRecognizer : UIGestureRecognizer
@property (nonatomic) CGFloat rotation;
@property (nonatomic, readonly) CGFloat velocity;
@end

@interface UIHoverGestureRecognizer : UIGestureRecognizer
@end

@interface UIStackView : UIView
- (void)addArrangedSubview:(UIView *)view;
@end

@interface UIAlertController : UIViewController
- (void)presentViewController:(UIViewController *)viewControllerToPresent animated:(BOOL)flag completion:(void (^)(void))completion;
@end

@interface UIColor : NSObject
+ (UIColor *)lightGrayColor;
+ (UIColor *)blackColor;
+ (UIColor *)whiteColor;
+ (UIColor *)clearColor;
@end

@interface UIFont : NSObject
+ (UIFont *)systemFontOfSize:(CGFloat)fontSize;
@end

@interface UIScreen : NSObject
+ (UIScreen *)mainScreen;
- (CGRect)bounds;
@end

// --- Wave 2 fixture surface ---

typedef enum {
    UITableViewStylePlain = 0,
    UITableViewStyleGrouped = 1
} UITableViewStyle;

typedef enum {
    UITableViewCellStyleDefault = 0,
    UITableViewCellStyleSubtitle = 1
} UITableViewCellStyle;

typedef enum {
    UILayoutConstraintAxisHorizontal = 0,
    UILayoutConstraintAxisVertical = 1
} UILayoutConstraintAxis;

enum {
    UIControlEventValueChanged = 1 << 12,
    UIControlEventEditingChanged = 1 << 17
};

typedef struct CGContext *CGContextRef;
CGContextRef UIGraphicsGetCurrentContext(void);
void CGContextSetRGBFillColor(CGContextRef c, CGFloat r, CGFloat g, CGFloat b, CGFloat a);
void CGContextSetRGBStrokeColor(CGContextRef c, CGFloat r, CGFloat g, CGFloat b, CGFloat a);
void CGContextFillRect(CGContextRef c, CGRect rect);
void CGContextStrokeRectWithWidth(CGContextRef c, CGRect rect, CGFloat width);

@class UIImage;
@class NSLayoutAnchor;
@class NSLayoutConstraint;
@class UITableView;
@class UITableViewCell;
@class UITextField;

@interface UIImage : NSObject
+ (UIImage *)systemImageNamed:(NSString *)name;
+ (UIImage *)imageNamed:(NSString *)name;
@end

@interface NSLayoutConstraint : NSObject
+ (void)activateConstraints:(NSArray *)constraints;
@property (nonatomic) BOOL active;
@end

@interface NSLayoutAnchor : NSObject
- (NSLayoutConstraint *)constraintEqualToAnchor:(NSLayoutAnchor *)anchor;
- (NSLayoutConstraint *)constraintEqualToAnchor:(NSLayoutAnchor *)anchor constant:(CGFloat)c;
- (NSLayoutConstraint *)constraintEqualToConstant:(CGFloat)c;
@end

@interface UIView (Wave2)
@property (nonatomic) BOOL translatesAutoresizingMaskIntoConstraints;
@property (nonatomic, readonly) NSLayoutAnchor *centerXAnchor;
@property (nonatomic, readonly) NSLayoutAnchor *centerYAnchor;
@property (nonatomic, readonly) NSLayoutAnchor *widthAnchor;
@property (nonatomic, readonly) NSLayoutAnchor *heightAnchor;
@property (nonatomic, readonly) NSLayoutAnchor *topAnchor;
@property (nonatomic, readonly) NSLayoutAnchor *leadingAnchor;
- (void)drawRect:(CGRect)rect;
- (void)setNeedsDisplay;
- (void)layoutSubviews;
@end

@interface UILabel (Wave2)
@property (nonatomic) NSInteger numberOfLines;
@end

@interface UIImageView (Wave2)
- (instancetype)initWithImage:(UIImage *)image;
@property (nonatomic, strong) UIImage *image;
@end

@interface UIControl : UIView
- (void)addTarget:(id)target action:(SEL)action forControlEvents:(UIControlEvents)events;
@property (nonatomic) BOOL enabled;
@end

@interface UISwitch : UIControl
@property (nonatomic, getter=isOn) BOOL on;
- (void)setOn:(BOOL)on animated:(BOOL)animated;
@end

@interface UISlider : UIControl
@property (nonatomic) float value;
@property (nonatomic) float minimumValue;
@property (nonatomic) float maximumValue;
@end

typedef enum {
    UIStackViewDistributionFill = 0,
    UIStackViewDistributionFillEqually = 1,
    UIStackViewDistributionFillProportionally = 2,
    UIStackViewDistributionEqualSpacing = 3,
    UIStackViewDistributionEqualCentering = 4
} UIStackViewDistribution;
typedef enum {
    UIStackViewAlignmentFill = 0,
    UIStackViewAlignmentLeading = 1,
    UIStackViewAlignmentCenter = 2,
    UIStackViewAlignmentTrailing = 3,
    UIStackViewAlignmentFirstBaseline = 4,
    UIStackViewAlignmentLastBaseline = 5
} UIStackViewAlignment;

@interface UIStackView (Wave2)
- (instancetype)initWithArrangedSubviews:(NSArray *)views;
@property (nonatomic) UILayoutConstraintAxis axis;
@property (nonatomic) CGFloat spacing;
@property (nonatomic) UIStackViewDistribution distribution;
@property (nonatomic) UIStackViewAlignment alignment;
@property (nonatomic, readonly) NSArray *arrangedSubviews;
- (void)removeArrangedSubview:(UIView *)view;
- (void)insertArrangedSubview:(UIView *)view atIndex:(NSUInteger)index;
- (void)setCustomSpacing:(CGFloat)spacing afterView:(UIView *)view;
- (CGFloat)customSpacingAfterView:(UIView *)view;
@end

@protocol UITextFieldDelegate <NSObject>
@optional
- (BOOL)textFieldShouldBeginEditing:(UITextField *)textField;
- (void)textFieldDidBeginEditing:(UITextField *)textField;
- (BOOL)textFieldShouldEndEditing:(UITextField *)textField;
- (void)textFieldDidEndEditing:(UITextField *)textField;
- (BOOL)textField:(UITextField *)textField shouldChangeCharactersInRange:(NSRange)range replacementString:(NSString *)string;
- (BOOL)textFieldShouldClear:(UITextField *)textField;
- (BOOL)textFieldShouldReturn:(UITextField *)textField;
@end

typedef enum {
    UITextBorderStyleNone = 0,
    UITextBorderStyleLine = 1,
    UITextBorderStyleBezel = 2,
    UITextBorderStyleRoundedRect = 3
} UITextBorderStyle;

@interface UITextPosition : NSObject
+ (id)positionWithOffset:(NSInteger)offset;
- (NSInteger)offset;
@end

@interface UITextRange : NSObject
+ (id)rangeWithStart:(UITextPosition *)start end:(UITextPosition *)end;
- (UITextPosition *)start;
- (UITextPosition *)end;
- (BOOL)isEmpty;
@end

@interface UITextInputStringTokenizer : NSObject
@end

@interface UITextField : UIControl
@property (nonatomic, strong) NSString *text;
@property (nonatomic, strong) NSString *placeholder;
@property (nonatomic, assign) id<UITextFieldDelegate> delegate;
@property (nonatomic, strong) id font;
@property (nonatomic, strong) id textColor;
@property (nonatomic) NSTextAlignment textAlignment;
@property (nonatomic) UITextBorderStyle borderStyle;
@property (nonatomic, getter=isSecureTextEntry) BOOL secureTextEntry;
@property (nonatomic, getter=isEditing) BOOL editing;
@property (nonatomic) NSRange selectedRange;
- (void)insertText:(NSString *)text;
- (void)deleteBackward;
- (BOOL)hasText;
- (void)scrollRangeToVisible:(NSRange)range;
@property (nonatomic, strong) UITextRange *selectedTextRange;
@property (nonatomic, readonly) UITextRange *markedTextRange;
@property (nonatomic, strong) UIView *inputAccessoryView;
@property (nonatomic, strong) UIView *inputView;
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
- (void)setMarkedText:(NSString *)markedText selectedRange:(NSRange)selectedRange;
- (void)unmarkText;
- (id)tokenizer;
@end

@protocol UITextViewDelegate <NSObject>
@optional
- (BOOL)textViewShouldBeginEditing:(UITextView *)textView;
- (void)textViewDidBeginEditing:(UITextView *)textView;
- (BOOL)textViewShouldEndEditing:(UITextView *)textView;
- (void)textViewDidEndEditing:(UITextView *)textView;
- (BOOL)textView:(UITextView *)textView shouldChangeTextInRange:(NSRange)range replacementText:(NSString *)text;
- (void)textViewDidChange:(UITextView *)textView;
- (void)textViewDidChangeSelection:(UITextView *)textView;
@end

@interface UITextView : UIScrollView
@property (nonatomic, strong) NSString *text;
@property (nonatomic, strong) id font;
@property (nonatomic, strong) id textColor;
@property (nonatomic) NSTextAlignment textAlignment;
@property (nonatomic, assign) id<UITextViewDelegate> delegate;
@property (nonatomic, getter=isEditable) BOOL editable;
@property (nonatomic, getter=isSelectable) BOOL selectable;
@property (nonatomic) NSRange selectedRange;
- (void)insertText:(NSString *)text;
- (void)deleteBackward;
- (BOOL)hasText;
- (void)scrollRangeToVisible:(NSRange)range;
@property (nonatomic, strong) UITextRange *selectedTextRange;
@property (nonatomic, readonly) UITextRange *markedTextRange;
@property (nonatomic, strong) UIView *inputAccessoryView;
@property (nonatomic, strong) UIView *inputView;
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
- (void)setMarkedText:(NSString *)markedText selectedRange:(NSRange)selectedRange;
- (void)unmarkText;
- (id)tokenizer;
@end

@interface UIStepper : UIControl
@property (nonatomic) double value;
@property (nonatomic) double minimumValue;
@property (nonatomic) double maximumValue;
@property (nonatomic) double stepValue;
@property (nonatomic) BOOL wraps;
@property (nonatomic) BOOL autorepeat;
@property (nonatomic, getter=isContinuous) BOOL continuous;
@end

@interface UISegmentedControl : UIControl
- (instancetype)initWithItems:(NSArray *)items;
@property (nonatomic) NSInteger selectedSegmentIndex;
@property (nonatomic, readonly) NSUInteger numberOfSegments;
@property (nonatomic, getter=isMomentary) BOOL momentary;
- (void)setTitle:(NSString *)title forSegmentAtIndex:(NSUInteger)segment;
- (NSString *)titleForSegmentAtIndex:(NSUInteger)segment;
- (void)insertSegmentWithTitle:(NSString *)title atIndex:(NSUInteger)segment animated:(BOOL)animated;
- (void)removeSegmentAtIndex:(NSUInteger)segment animated:(BOOL)animated;
- (void)removeAllSegments;
- (void)setEnabled:(BOOL)enabled forSegmentAtIndex:(NSUInteger)segment;
- (BOOL)isEnabledForSegmentAtIndex:(NSUInteger)segment;
- (void)setWidth:(CGFloat)width forSegmentAtIndex:(NSUInteger)segment;
- (CGFloat)widthForSegmentAtIndex:(NSUInteger)segment;
@end

typedef enum {
    UIProgressViewStyleDefault = 0,
    UIProgressViewStyleBar = 1
} UIProgressViewStyle;

@interface UIProgressView : UIView
- (instancetype)initWithProgressViewStyle:(UIProgressViewStyle)style;
@property (nonatomic) float progress;
@property (nonatomic) UIProgressViewStyle progressViewStyle;
- (void)setProgress:(float)progress animated:(BOOL)animated;
@end

typedef enum {
    UIActivityIndicatorViewStyleMedium = 100,
    UIActivityIndicatorViewStyleLarge = 101
} UIActivityIndicatorViewStyle;

@interface UIActivityIndicatorView : UIView
- (instancetype)initWithActivityIndicatorStyle:(UIActivityIndicatorViewStyle)style;
- (void)startAnimating;
- (void)stopAnimating;
@property (nonatomic, readonly, getter=isAnimating) BOOL animating;
@property (nonatomic) BOOL hidesWhenStopped;
@property (nonatomic) UIActivityIndicatorViewStyle activityIndicatorViewStyle;
@end

@protocol UIPickerViewDataSource <NSObject>
@required
- (NSInteger)numberOfComponentsInPickerView:(UIPickerView *)pickerView;
- (NSInteger)pickerView:(UIPickerView *)pickerView numberOfRowsInComponent:(NSInteger)component;
@end

@protocol UIPickerViewDelegate <NSObject>
@optional
- (CGFloat)pickerView:(UIPickerView *)pickerView widthForComponent:(NSInteger)component;
- (CGFloat)pickerView:(UIPickerView *)pickerView rowHeightForComponent:(NSInteger)component;
- (NSString *)pickerView:(UIPickerView *)pickerView titleForRow:(NSInteger)row forComponent:(NSInteger)component;
- (void)pickerView:(UIPickerView *)pickerView didSelectRow:(NSInteger)row inComponent:(NSInteger)component;
@end

@interface UIPickerView : UIView
@property (nonatomic, assign) id<UIPickerViewDataSource> dataSource;
@property (nonatomic, assign) id<UIPickerViewDelegate> delegate;
@property (nonatomic) BOOL showsSelectionIndicator;
- (NSInteger)numberOfComponents;
- (NSInteger)numberOfRowsInComponent:(NSInteger)component;
- (CGSize)rowSizeForComponent:(NSInteger)component;
- (void)reloadAllComponents;
- (void)reloadComponent:(NSInteger)component;
- (void)selectRow:(NSInteger)row inComponent:(NSInteger)component animated:(BOOL)animated;
- (NSInteger)selectedRowInComponent:(NSInteger)component;
@end

@protocol UITableViewDataSource <NSObject>
@required
- (NSInteger)tableView:(UITableView *)tableView numberOfRowsInSection:(NSInteger)section;
- (UITableViewCell *)tableView:(UITableView *)tableView cellForRowAtIndexPath:(NSIndexPath *)indexPath;
@optional
- (NSInteger)numberOfSectionsInTableView:(UITableView *)tableView;
- (NSString *)tableView:(UITableView *)tableView titleForHeaderInSection:(NSInteger)section;
@end

@protocol UITableViewDelegate <NSObject>
@optional
- (void)tableView:(UITableView *)tableView didSelectRowAtIndexPath:(NSIndexPath *)indexPath;
- (CGFloat)tableView:(UITableView *)tableView heightForRowAtIndexPath:(NSIndexPath *)indexPath;
@end

@interface UITableViewCell : UIView
- (instancetype)initWithStyle:(UITableViewCellStyle)style reuseIdentifier:(NSString *)reuseIdentifier;
@property (nonatomic, readonly) UILabel *textLabel;
@property (nonatomic, readonly) UIView *contentView;
@property (nonatomic, readonly) NSString *reuseIdentifier;
@end

@interface UITableView (Wave2)
- (instancetype)initWithFrame:(CGRect)frame style:(UITableViewStyle)style;
@property (nonatomic, assign) id<UITableViewDataSource> dataSource;
@property (nonatomic, assign) id<UITableViewDelegate> delegate;
- (void)registerClass:(Class)cellClass forCellReuseIdentifier:(NSString *)identifier;
- (UITableViewCell *)dequeueReusableCellWithIdentifier:(NSString *)identifier forIndexPath:(NSIndexPath *)indexPath;
- (void)deselectRowAtIndexPath:(NSIndexPath *)indexPath animated:(BOOL)animated;
@end

@interface UINavigationItem : NSObject
@property (nonatomic, strong) NSString *title;
@end

@interface UITabBarItem : NSObject
- (instancetype)initWithTitle:(NSString *)title image:(UIImage *)image selectedImage:(UIImage *)selectedImage;
@property (nonatomic, strong) NSString *title;
@end

@interface UIViewController (Wave2)
@property (nonatomic, strong) NSString *title;
@property (nonatomic, readonly) UINavigationItem *navigationItem;
@property (nonatomic, strong) UITabBarItem *tabBarItem;
@property (nonatomic, readonly) UINavigationController *navigationController;
@end

@interface UINavigationController (Wave2)
- (instancetype)initWithRootViewController:(UIViewController *)rootViewController;
@end

@interface UITabBarController : UIViewController
@property (nonatomic, strong) NSArray *viewControllers;
@property (nonatomic) NSUInteger selectedIndex;
@end

@interface UIColor (Wave2)
+ (UIColor *)redColor;
+ (UIColor *)blueColor;
+ (UIColor *)orangeColor;
+ (UIColor *)systemBlueColor;
+ (UIColor *)colorWithRed:(CGFloat)red green:(CGFloat)green blue:(CGFloat)blue alpha:(CGFloat)alpha;
- (void)setFill;
- (void)setStroke;
@end

@interface UIFont (Wave2)
+ (UIFont *)boldSystemFontOfSize:(CGFloat)fontSize;
+ (UIFont *)systemFontOfSize:(CGFloat)fontSize weight:(CGFloat)weight;
@end

@interface UIScreen (Wave2)
@property (nonatomic, readonly) CGFloat scale;
@end

@interface NSString (Wave2Drawing)
- (void)drawAtPoint:(CGPoint)point withAttributes:(NSDictionary *)attrs;
- (void)drawInRect:(CGRect)rect withAttributes:(NSDictionary *)attrs;
@end

// --- Guest containers fixture surface ---



extern NSString *const UICollectionElementKindSectionHeader;
extern NSString *const UICollectionElementKindSectionFooter;

@class UICollectionView;
@class UICollectionViewCell;
@class UICollectionReusableView;
@class UICollectionViewLayout;

@interface UICollectionViewLayout : NSObject
@end

@interface UICollectionViewFlowLayout : UICollectionViewLayout
@property (nonatomic) CGSize itemSize;
@property (nonatomic) CGFloat minimumLineSpacing;
@property (nonatomic) CGFloat minimumInteritemSpacing;
@property (nonatomic) UIEdgeInsets sectionInset;
@property (nonatomic) CGSize headerReferenceSize;
@property (nonatomic) CGSize footerReferenceSize;
@end

@interface UICollectionReusableView : UIView
@property (nonatomic, readonly) NSString *reuseIdentifier;
@end

@interface UICollectionViewCell : UICollectionReusableView
@property (nonatomic, readonly) UIView *contentView;
@property (nonatomic, getter=isSelected) BOOL selected;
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
- (void)collectionView:(UICollectionView *)collectionView
    didSelectItemAtIndexPath:(NSIndexPath *)indexPath;
@end

@interface UICollectionView : UIScrollView
- (instancetype)initWithFrame:(CGRect)frame
         collectionViewLayout:(UICollectionViewLayout *)layout;
@property (nonatomic, assign) id<UICollectionViewDataSource> dataSource;
@property (nonatomic, assign) id<UICollectionViewDelegate> delegate;
- (void)registerClass:(Class)cellClass
    forCellWithReuseIdentifier:(NSString *)identifier;
- (void)registerClass:(Class)viewClass
    forSupplementaryViewOfKind:(NSString *)kind
           withReuseIdentifier:(NSString *)identifier;
- (UICollectionViewCell *)dequeueReusableCellWithReuseIdentifier:(NSString *)identifier
                                                    forIndexPath:(NSIndexPath *)indexPath;
- (UICollectionReusableView *)dequeueReusableSupplementaryViewOfKind:(NSString *)kind
                                                 withReuseIdentifier:(NSString *)identifier
                                                        forIndexPath:(NSIndexPath *)indexPath;
- (void)reloadData;
@end

@interface UIViewController (ContainersFixture)
@property (nonatomic, readonly) UITabBarController *tabBarController;
- (void)viewWillDisappear:(BOOL)animated;
- (void)viewDidDisappear:(BOOL)animated;
@end

@interface UITabBarController (ContainersFixture)
@property (nonatomic, readonly) UIViewController *selectedViewController;
@end

@interface UINavigationController (ContainersFixture)
@property (nonatomic, readonly) UIViewController *topViewController;
@property (nonatomic, readonly) NSArray *viewControllers;
@end

@interface UITableView (ContainersFixture)
- (NSIndexPath *)indexPathForSelectedRow;
- (void)selectRowAtIndexPath:(NSIndexPath *)indexPath
                    animated:(BOOL)animated
              scrollPosition:(NSInteger)position;
@end

#endif
