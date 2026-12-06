// Guest UIKit fixture: a counter app built only on the
// guest UIKit dylib classes. The probe renders its window,
// taps the button twice, and checks the label goes
// Count: 0 -> Count: 1 -> Count: 2 through guest IMPs.
//
// The fixture also runs guest-side behavior checks (color
// components, font metrics, symbol sizes, screen/device
// values, hierarchy walks) and main returns 42 only when
// every check passed.
#import "GuestUIKit.h"

@class UIApplication;
NSString *NSStringFromClass(Class aClass);

static NSInteger g_failures = 0;

static void check(BOOL condition) {
    if (!condition) {
        g_failures++;
    }
}

static BOOL close_to(double value, double expected, double tolerance) {
    double delta = value - expected;
    if (delta < 0) {
        delta = -delta;
    }
    return delta <= tolerance;
}

@interface CounterViewController : UIViewController {
    UILabel *_countLabel;
    UIButton *_incrementButton;
    NSInteger _count;
}
- (void)increment:(UIButton *)sender;
@end

@implementation CounterViewController

- (void)viewDidLoad {
    [super viewDidLoad];
    UIView *view = [self view];
    [view setBackgroundColor:[UIColor whiteColor]];

    UILabel *titleLabel = [[UILabel alloc]
        initWithFrame:CGRectMake(20, 80, 350, 40)];
    [titleLabel setText:@"Guest UIKit"];
    [titleLabel setFont:[UIFont boldSystemFontOfSize:24]];
    [titleLabel setTextAlignment:NSTextAlignmentCenter];
    [titleLabel setTextColor:[UIColor systemBlueColor]];
    [view addSubview:titleLabel];

    _countLabel = [[UILabel alloc] initWithFrame:CGRectMake(20, 160, 350, 40)];
    [_countLabel setText:@"Count: 0"];
    [_countLabel setFont:[UIFont systemFontOfSize:20]];
    [_countLabel setTextAlignment:NSTextAlignmentCenter];
    [_countLabel setTag:7];
    [view addSubview:_countLabel];

    _incrementButton = [UIButton buttonWithType:UIButtonTypeSystem];
    [_incrementButton setFrame:CGRectMake(95, 240, 200, 50)];
    [_incrementButton setTitle:@"Increment" forState:UIControlStateNormal];
    [_incrementButton setTitleColor:[UIColor whiteColor]
                           forState:UIControlStateNormal];
    [_incrementButton setBackgroundColor:[UIColor systemBlueColor]];
    [_incrementButton addTarget:self
                         action:@selector(increment:)
               forControlEvents:UIControlEventTouchUpInside];
    [view addSubview:_incrementButton];

    UIImage *star = [UIImage systemImageNamed:@"star.fill"];
    UIImageView *imageView = [[UIImageView alloc] initWithImage:star];
    [imageView setFrame:CGRectMake(165, 330, 60, 60)];
    [imageView setTintColor:[UIColor systemOrangeColor]];
    [view addSubview:imageView];

    // --- Guest-side behavior checks ---

    // Colors: components round-trip through guest storage.
    double r, g, b, a;
    check([[UIColor lightGrayColor] getRed:&r green:&g blue:&b alpha:&a]);
    check(close_to(r, 0.667, 0.001) && close_to(a, 1.0, 0.001));
    check([[UIColor systemBlueColor] getRed:&r green:&g blue:&b alpha:&a]);
    check(close_to(r, 0, 0.001) && close_to(g, 122.0 / 255, 0.001) &&
          close_to(b, 1, 0.001));
    UIColor *mixed = [UIColor colorWithHue:0.5 saturation:1 brightness:1 alpha:1];
    check([mixed getRed:&r green:&g blue:&b alpha:&a]);
    check(close_to(r, 0, 0.001) && close_to(g, 1, 0.001) && close_to(b, 1, 0.001));
    check([[UIColor redColor] isEqual:[UIColor colorWithRed:1 green:0 blue:0 alpha:1]]);

    // Fonts: real metrics from the guest font stack.
    UIFont *font = [UIFont systemFontOfSize:17];
    check(close_to([font ascender], 15.78, 0.05));
    check(close_to([font descender], -4.01, 0.05));
    check(close_to([font lineHeight], 19.79, 0.05));
    check(close_to([font capHeight], 12.39, 0.05));
    check(close_to([font xHeight], 9.30, 0.05));
    UIFont *bold = [UIFont boldSystemFontOfSize:17];
    check([[bold fontName] isEqualToString:@".SFUI-Bold"]);
    UIFont *named = [UIFont fontWithName:@"Helvetica-Bold" size:12];
    check(named != nil && close_to([named pointSize], 12, 0.001));
    check([UIFont fontWithName:@"NoSuchFontFamily" size:12] == nil);
    UIFont *headline = [UIFont preferredFontForTextStyle:@"UICTFontTextStyleHeadline"];
    check(close_to([headline pointSize], 17, 0.001));

    // Images: symbol sizes and unknown-name rejection.
    check(star != nil);
    CGSize starSize = [star size];
    check(close_to(starSize.width, 17, 0.01) && close_to(starSize.height, 17, 0.01));
    UIImage *chevron = [UIImage systemImageNamed:@"chevron.right"];
    CGSize chevronSize = [chevron size];
    check(chevronSize.width < chevronSize.height);
    check([UIImage systemImageNamed:@"no.such.symbol"] == nil);
    UIImageSymbolConfiguration *config =
        [UIImageSymbolConfiguration configurationWithPointSize:30];
    UIImage *bigStar = [UIImage systemImageNamed:@"star.fill"
                               withConfiguration:config];
    check(close_to([bigStar size].width, 30, 0.01));

    // Screen and device basics.
    UIScreen *screen = [UIScreen mainScreen];
    CGRect bounds = [screen bounds];
    check(close_to(bounds.size.width, 390, 0.01) &&
          close_to(bounds.size.height, 844, 0.01));
    check(close_to([screen scale], 3.0, 0.01));
    UIDevice *device = [UIDevice currentDevice];
    check([[device model] isEqualToString:@"iPhone"]);
    check([[device systemVersion] isEqualToString:@"17.0"]);
    check([device identifierForVendor] != nil);

    // View hierarchy and geometry.
    check([[view subviews] count] == 4);
    check([view viewWithTag:7] == _countLabel);
    check([_countLabel superview] == view);
    check([_countLabel isDescendantOfView:view]);
    CGRect buttonFrame = [_incrementButton frame];
    check(close_to(buttonFrame.origin.x, 95, 0.01) &&
          close_to(buttonFrame.size.width, 200, 0.01));
    CGPoint center = [_incrementButton center];
    check(close_to(center.x, 195, 0.01) && close_to(center.y, 265, 0.01));
    check([[_incrementButton titleForState:UIControlStateNormal]
        isEqualToString:@"Increment"]);
    check([[_incrementButton allTargets] count] == 1);
    CGSize intrinsic = [_countLabel intrinsicContentSize];
    check(intrinsic.width > 40 && intrinsic.height > 15);
    CGSize buttonSize = [_incrementButton intrinsicContentSize];
    check(buttonSize.width > 80 && buttonSize.height >= 30);

    // String formatting through the guest Foundation slice.
    NSString *formatted = [NSString stringWithFormat:@"%@ %d %.2f", @"n", 42, 1.5];
    check([formatted isEqualToString:@"n 42 1.50"]);
}

- (void)increment:(UIButton *)sender {
    _count++;
    [_countLabel setText:[NSString stringWithFormat:@"Count: %ld", (long)_count]];
}

@end

@interface GuestUIKitAppDelegate : NSObject {
    UIWindow *_window;
    CounterViewController *_rootViewController;
}
- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions;
@end

@implementation GuestUIKitAppDelegate

- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
    _window = [[UIWindow alloc]
        initWithFrame:[[UIScreen mainScreen] bounds]];
    _rootViewController = [[CounterViewController alloc] init];
    [_window setRootViewController:_rootViewController];
    [_window makeKeyAndVisible];
    check([_window rootViewController] == _rootViewController);
    check([[_rootViewController view] window] == _window);
    check([_window isKeyWindow]);
    return YES;
}

@end

int main(int argc, char **argv) {
    @autoreleasepool {
        UIApplicationMain(argc, argv, nil,
                          NSStringFromClass([GuestUIKitAppDelegate class]));
    }
    return g_failures == 0 ? 42 : 7;
}
