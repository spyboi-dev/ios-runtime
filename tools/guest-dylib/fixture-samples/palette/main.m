// P4 sample: Palette. Three RGB sliders mix a preview
// color; labels show component values.
#import "GuestUIKit.h"

@class UIApplication;
NSString *NSStringFromClass(Class aClass);

static NSInteger g_failures = 0;
static void check(BOOL condition) { if (!condition) g_failures++; }

@interface PaletteViewController : UIViewController {
    UIView *_preview;
    UILabel *_rLabel;
    UILabel *_gLabel;
    UILabel *_bLabel;
    UISlider *_rSlider;
    UISlider *_gSlider;
    UISlider *_bSlider;
}
- (void)changed:(UISlider *)sender;
- (void)refresh;
@end

@implementation PaletteViewController
- (UISlider *)sliderAt:(double)y value:(double)value {
    UISlider *slider = [[UISlider alloc] initWithFrame:CGRectMake(95, y, 250, 40)];
    [slider setMinimumValue:0];
    [slider setMaximumValue:255];
    [slider setValue:(float)value];
    [slider addTarget:self action:@selector(changed:)
        forControlEvents:UIControlEventValueChanged];
    return slider;
}
- (UILabel *)labelAt:(double)y text:(NSString *)text {
    UILabel *label = [[UILabel alloc] initWithFrame:CGRectMake(20, y, 70, 40)];
    [label setText:text];
    [label setFont:[UIFont systemFontOfSize:18]];
    return label;
}
- (void)viewDidLoad {
    [super viewDidLoad];
    UIView *view = [self view];
    [view setBackgroundColor:[UIColor whiteColor]];

    UILabel *title = [[UILabel alloc] initWithFrame:CGRectMake(20, 80, 350, 40)];
    [title setText:@"Palette"];
    [title setFont:[UIFont boldSystemFontOfSize:28]];
    [title setTextAlignment:NSTextAlignmentCenter];
    [view addSubview:title];

    _preview = [[UIView alloc] initWithFrame:CGRectMake(95, 150, 200, 120)];
    [view addSubview:_preview];

    _rLabel = [self labelAt:300 text:@"R: 0"];
    [view addSubview:_rLabel];
    _rSlider = [self sliderAt:300 value:0];
    [view addSubview:_rSlider];

    _gLabel = [self labelAt:360 text:@"G: 0"];
    [view addSubview:_gLabel];
    _gSlider = [self sliderAt:360 value:0];
    [view addSubview:_gSlider];

    _bLabel = [self labelAt:420 text:@"B: 0"];
    [view addSubview:_bLabel];
    _bSlider = [self sliderAt:420 value:0];
    [view addSubview:_bSlider];

    [self refresh];
    check([_rSlider maximumValue] == 255);
}
- (void)refresh {
    NSInteger r = (NSInteger)[_rSlider value];
    NSInteger g = (NSInteger)[_gSlider value];
    NSInteger b = (NSInteger)[_bSlider value];
    [_preview setBackgroundColor:[UIColor colorWithRed:r / 255.0
                                                 green:g / 255.0
                                                  blue:b / 255.0
                                                 alpha:1.0]];
    [_rLabel setText:[NSString stringWithFormat:@"R: %ld", (long)r]];
    [_gLabel setText:[NSString stringWithFormat:@"G: %ld", (long)g]];
    [_bLabel setText:[NSString stringWithFormat:@"B: %ld", (long)b]];
}
- (void)changed:(UISlider *)sender {
    [self refresh];
}
@end

@interface PaletteAppDelegate : NSObject {
    UIWindow *_window;
    PaletteViewController *_root;
}
- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions;
@end

@implementation PaletteAppDelegate
- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
    _window = [[UIWindow alloc] initWithFrame:[[UIScreen mainScreen] bounds]];
    _root = [[PaletteViewController alloc] init];
    [_window setRootViewController:_root];
    [_window makeKeyAndVisible];
    check([_window isKeyWindow]);
    return YES;
}
@end

int main(int argc, char **argv) {
    @autoreleasepool {
        UIApplicationMain(argc, argv, nil,
                          NSStringFromClass([PaletteAppDelegate class]));
    }
    return g_failures == 0 ? 42 : 7;
}
