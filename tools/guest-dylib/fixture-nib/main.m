// Guest nib fixture: a view controller whose view comes
// from NibView.nib (built by gen-nib.py). The nib's root
// view holds a "From Nib" label and a "Tap Me" button; the
// label is connected to the controller's `label` outlet and
// the button to tapAction:, which retitles the label to
// "Tapped". The probe renders the window, taps the button,
// and checks the label change through guest IMPs.
//
// Guest-side checks run in viewDidLoad and in the app
// delegate; main returns 42 only when every check passed
// (the outlet is connected before viewDidLoad, the label
// text and subview count match the nib).
#import "GuestUIKit.h"

@class UIApplication;
NSString *NSStringFromClass(Class aClass);

static NSInteger g_failures = 0;

static void check(BOOL condition) {
    if (!condition) {
        g_failures++;
    }
}

@interface NibViewController : UIViewController {
    UILabel *_label;
}
- (UILabel *)label;
- (void)setLabel:(UILabel *)label;
- (void)tapAction:(id)sender;
@end

@implementation NibViewController

- (UILabel *)label {
    return _label;
}

- (void)setLabel:(UILabel *)label {
    _label = label;
}

- (void)viewDidLoad {
    [super viewDidLoad];
    // The nib outlet must be connected by the time the
    // view finishes loading.
    check(_label != nil);
    if (_label) {
        check([[_label text] isEqualToString:@"From Nib"]);
        check([_label superview] == [self view]);
    }
    check([[[self view] subviews] count] == 2);
}

- (void)tapAction:(id)sender {
    [_label setText:@"Tapped"];
}

@end

@interface GuestNibAppDelegate : NSObject {
    UIWindow *_window;
    NibViewController *_rootViewController;
}
- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions;
@end

@implementation GuestNibAppDelegate

- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
    _window = [[UIWindow alloc]
        initWithFrame:[[UIScreen mainScreen] bounds]];
    _rootViewController = [[NibViewController alloc]
        initWithNibName:@"NibView" bundle:nil];
    [_window setRootViewController:_rootViewController];
    [_window makeKeyAndVisible];

    // Force the nib-backed view to load, then verify the
    // nib delivered the label through the outlet.
    (void)[_rootViewController view];
    check([_window rootViewController] == _rootViewController);
    check([[_rootViewController view] window] == _window);
    check([_window isKeyWindow]);
    check([_rootViewController label] != nil);
    if ([_rootViewController label]) {
        check([[[_rootViewController label] text]
            isEqualToString:@"From Nib"]);
    }
    check([[[_rootViewController view] subviews] count] == 2);
    return YES;
}

@end

int main(int argc, char **argv) {
    @autoreleasepool {
        UIApplicationMain(argc, argv, nil,
                          NSStringFromClass([GuestNibAppDelegate class]));
    }
    return g_failures == 0 ? 42 : 7;
}
