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

@interface UIResponder : NSObject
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

@interface UIScrollView : UIView
- (void)setContentOffset:(CGPoint)contentOffset;
- (CGPoint)contentOffset;
@end

@interface UIGestureRecognizer : NSObject
@property (nonatomic) NSInteger state;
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

#endif
