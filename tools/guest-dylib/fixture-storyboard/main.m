// Guest storyboard fixture: the app declares
// UIMainStoryboardFile = Main and the delegate creates no
// window; UIApplicationMain builds the window and the
// initial scene (a UINavigationController rooted at
// ListViewController) from Main.storyboardc (built by
// gen-nib.py). List.nib shows "Scene One" and a "Next"
// button whose nextAction: performs the showDetail segue;
// prepareForSegue:sender: titles the destination "Detail
// Title"; Detail.nib shows "Scene Two".
//
// Guest-side checks run in ListViewController's
// viewDidLoad; main returns 42 only when the initial
// scene loaded from its nib. DetailViewController mirrors
// its title into a label (created in viewDidLoad, kept
// current by its setTitle: override) so the probe can
// assert the segue-delivered title through the session's
// label surface (RealAppSession exposes no navigation-bar
// title accessor).
#import "GuestUIKit.h"

@class UIApplication;
NSString *NSStringFromClass(Class aClass);

static NSInteger g_failures = 0;

static void check(BOOL condition) {
    if (!condition) {
        g_failures++;
    }
}

@interface ListViewController : UIViewController
- (void)nextAction:(id)sender;
@end

@implementation ListViewController

- (void)viewDidLoad {
    [super viewDidLoad];
    // The nib delivers the label and the button; a
    // programmatic default view would have no subviews.
    // (The navigation controller links up after the root
    // scene loads, so it is not checked here; the probe
    // asserts the navigation bar host-side.)
    check([[[self view] subviews] count] == 2);
}

- (void)nextAction:(id)sender {
    [self performSegueWithIdentifier:@"showDetail" sender:self];
}

- (void)prepareForSegue:(UIStoryboardSegue *)segue sender:(id)sender {
    if ([[segue identifier] isEqualToString:@"showDetail"]) {
        [[segue destinationViewController] setTitle:@"Detail Title"];
    }
}

@end

@interface DetailViewController : UIViewController {
    UILabel *_titleLabel;
}
@end

@implementation DetailViewController

- (void)viewDidLoad {
    [super viewDidLoad];
    // Mirror the segue-delivered title into the view so
    // the probe can read it back through label_texts.
    _titleLabel = [[UILabel alloc]
        initWithFrame:CGRectMake(20, 160, 350, 40)];
    [_titleLabel setText:[self title] ? [self title] : @""];
    [_titleLabel setFont:[UIFont systemFontOfSize:17]];
    [_titleLabel setTextColor:[UIColor blackColor]];
    [[self view] addSubview:_titleLabel];
}

- (void)setTitle:(NSString *)title {
    [super setTitle:title];
    // prepareForSegue: titles the destination after its
    // scene view has loaded, so keep the mirror current.
    if (_titleLabel) {
        [_titleLabel setText:title ? title : @""];
    }
}

@end

@interface GuestStoryboardAppDelegate : NSObject {
    UIWindow *_window;
}
- (UIWindow *)window;
- (void)setWindow:(UIWindow *)window;
- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions;
@end

@implementation GuestStoryboardAppDelegate

- (UIWindow *)window {
    return _window;
}

- (void)setWindow:(UIWindow *)window {
    _window = window;
}

- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
    // No window creation: UIMainStoryboardFile drives the
    // window and the initial scene.
    return YES;
}

@end

int main(int argc, char **argv) {
    @autoreleasepool {
        UIApplicationMain(
            argc, argv, nil,
            NSStringFromClass([GuestStoryboardAppDelegate class]));
    }
    return g_failures == 0 ? 42 : 7;
}
