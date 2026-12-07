// P4 sample: Stopwatch. NSTimer (0.1 s) drives elapsed
// time; CADisplayLink counts rendered frames. Start/Stop/
// Reset buttons.
#import "GuestUIKit.h"
#import "GuestQuartzCore.h"

@class UIApplication;

@interface NSRunLoop : NSObject
+ (NSRunLoop *)mainRunLoop;
@end

@interface NSTimer : NSObject
+ (NSTimer *)scheduledTimerWithTimeInterval:(double)interval
                                     target:(id)target
                                   selector:(SEL)selector
                                   userInfo:(id)userInfo
                                    repeats:(BOOL)repeats;
- (void)invalidate;
@end
NSString *NSStringFromClass(Class aClass);

static NSInteger g_failures = 0;
static void check(BOOL condition) { if (!condition) g_failures++; }

@interface StopwatchViewController : UIViewController {
    UILabel *_timeLabel;
    UILabel *_framesLabel;
    NSTimer *_timer;
    CADisplayLink *_link;
    double _elapsed;
    NSInteger _frames;
    BOOL _running;
}
- (void)start:(UIButton *)sender;
- (void)stop:(UIButton *)sender;
- (void)reset:(UIButton *)sender;
- (void)tick:(NSTimer *)timer;
- (void)frame:(CADisplayLink *)link;
@end

@implementation StopwatchViewController
- (void)viewDidLoad {
    [super viewDidLoad];
    UIView *view = [self view];
    [view setBackgroundColor:[UIColor whiteColor]];

    UILabel *title = [[UILabel alloc] initWithFrame:CGRectMake(20, 80, 350, 40)];
    [title setText:@"Stopwatch"];
    [title setFont:[UIFont boldSystemFontOfSize:28]];
    [title setTextAlignment:NSTextAlignmentCenter];
    [view addSubview:title];

    _timeLabel = [[UILabel alloc] initWithFrame:CGRectMake(20, 160, 350, 60)];
    [_timeLabel setText:@"0.0"];
    [_timeLabel setFont:[UIFont boldSystemFontOfSize:40]];
    [_timeLabel setTextAlignment:NSTextAlignmentCenter];
    [view addSubview:_timeLabel];

    _framesLabel = [[UILabel alloc] initWithFrame:CGRectMake(20, 230, 350, 30)];
    [_framesLabel setText:@"Frames: 0"];
    [_framesLabel setFont:[UIFont systemFontOfSize:16]];
    [_framesLabel setTextAlignment:NSTextAlignmentCenter];
    [_framesLabel setTextColor:[UIColor grayColor]];
    [view addSubview:_framesLabel];

    UIButton *start = [UIButton buttonWithType:UIButtonTypeSystem];
    [start setFrame:CGRectMake(45, 300, 90, 50)];
    [start setTitle:@"Start" forState:UIControlStateNormal];
    [start setTitleColor:[UIColor whiteColor] forState:UIControlStateNormal];
    [start setBackgroundColor:[UIColor systemGreenColor]];
    [start addTarget:self action:@selector(start:)
        forControlEvents:UIControlEventTouchUpInside];
    [view addSubview:start];

    UIButton *stop = [UIButton buttonWithType:UIButtonTypeSystem];
    [stop setFrame:CGRectMake(150, 300, 90, 50)];
    [stop setTitle:@"Stop" forState:UIControlStateNormal];
    [stop setTitleColor:[UIColor whiteColor] forState:UIControlStateNormal];
    [stop setBackgroundColor:[UIColor systemRedColor]];
    [stop addTarget:self action:@selector(stop:)
        forControlEvents:UIControlEventTouchUpInside];
    [view addSubview:stop];

    UIButton *reset = [UIButton buttonWithType:UIButtonTypeSystem];
    [reset setFrame:CGRectMake(255, 300, 90, 50)];
    [reset setTitle:@"Reset" forState:UIControlStateNormal];
    [reset setTitleColor:[UIColor whiteColor] forState:UIControlStateNormal];
    [reset setBackgroundColor:[UIColor grayColor]];
    [reset addTarget:self action:@selector(reset:)
        forControlEvents:UIControlEventTouchUpInside];
    [view addSubview:reset];

    _link = [CADisplayLink displayLinkWithTarget:self selector:@selector(frame:)];
    check(_link != nil);
    [_link addToRunLoop:[NSRunLoop mainRunLoop] forMode:@"common"];
}
- (void)start:(UIButton *)sender {
    if (_running) return;
    _running = YES;
    _timer = [NSTimer scheduledTimerWithTimeInterval:0.1
                                              target:self
                                            selector:@selector(tick:)
                                            userInfo:nil
                                             repeats:YES];
    check(_timer != nil);
}
- (void)stop:(UIButton *)sender {
    _running = NO;
    [_timer invalidate];
    _timer = nil;
}
- (void)reset:(UIButton *)sender {
    [self stop:sender];
    _elapsed = 0;
    [_timeLabel setText:@"0.0"];
}
- (void)tick:(NSTimer *)timer {
    if (!_running) return;
    _elapsed += 0.1;
    [_timeLabel setText:[NSString stringWithFormat:@"%.1f", _elapsed]];
}
- (void)frame:(CADisplayLink *)link {
    _frames++;
    [_framesLabel setText:[NSString stringWithFormat:@"Frames: %ld", (long)_frames]];
}
@end

@interface StopwatchAppDelegate : NSObject {
    UIWindow *_window;
    StopwatchViewController *_root;
}
- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions;
@end

@implementation StopwatchAppDelegate
- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
    _window = [[UIWindow alloc] initWithFrame:[[UIScreen mainScreen] bounds]];
    _root = [[StopwatchViewController alloc] init];
    [_window setRootViewController:_root];
    [_window makeKeyAndVisible];
    check([_window isKeyWindow]);
    return YES;
}
@end

int main(int argc, char **argv) {
    @autoreleasepool {
        UIApplicationMain(argc, argv, nil,
                          NSStringFromClass([StopwatchAppDelegate class]));
    }
    return g_failures == 0 ? 42 : 7;
}
