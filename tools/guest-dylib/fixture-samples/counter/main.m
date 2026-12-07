// P4 sample: Counter. Button increments a count persisted
// to Documents/count.txt; relaunch reads it back.
#import "GuestUIKit.h"
typedef struct FILE FILE;
FILE *fopen(const char *path, const char *mode);
int fclose(FILE *stream);
unsigned long fread(void *ptr, unsigned long size, unsigned long nmemb, FILE *stream);
int fprintf(FILE *stream, const char *format, ...);
int snprintf(char *str, unsigned long size, const char *format, ...);
long atol(const char *nptr);
int mkdir(const char *path, unsigned int mode);

@class UIApplication;
NSString *NSStringFromClass(Class aClass);
char *getenv(const char *name);

static NSInteger g_failures = 0;
static void check(BOOL condition) { if (!condition) g_failures++; }

static void count_path(char *out, unsigned long cap) {
    const char *home = getenv("HOME");
    snprintf(out, cap, "%s/Documents/count.txt", home ? home : "/tmp");
}

static NSInteger read_count(BOOL *existed) {
    char path[512];
    count_path(path, sizeof(path));
    FILE *f = fopen(path, "r");
    if (!f) { *existed = NO; return 0; }
    char buf[64] = {0};
    unsigned long n = fread(buf, 1, sizeof(buf) - 1, f);
    fclose(f);
    *existed = YES;
    if (n == 0) return 0;
    return (NSInteger)atol(buf);
}

static void write_count(NSInteger count) {
    char dir[512];
    const char *home = getenv("HOME");
    snprintf(dir, sizeof(dir), "%s/Documents", home ? home : "/tmp");
    mkdir(dir, 0755);
    char path[512];
    count_path(path, sizeof(path));
    FILE *f = fopen(path, "w");
    if (!f) return;
    fprintf(f, "%ld", (long)count);
    fclose(f);
}

@interface CounterViewController : UIViewController {
    UILabel *_countLabel;
    UILabel *_footerLabel;
    NSInteger _count;
}
- (void)addOne:(UIButton *)sender;
@end

@implementation CounterViewController
- (void)viewDidLoad {
    [super viewDidLoad];
    UIView *view = [self view];
    [view setBackgroundColor:[UIColor whiteColor]];

    UILabel *title = [[UILabel alloc] initWithFrame:CGRectMake(20, 80, 350, 40)];
    [title setText:@"Counter"];
    [title setFont:[UIFont boldSystemFontOfSize:28]];
    [title setTextAlignment:NSTextAlignmentCenter];
    [view addSubview:title];

    BOOL existed = NO;
    _count = read_count(&existed);

    _countLabel = [[UILabel alloc] initWithFrame:CGRectMake(20, 160, 350, 60)];
    [_countLabel setText:[NSString stringWithFormat:@"Count: %ld", (long)_count]];
    [_countLabel setFont:[UIFont boldSystemFontOfSize:36]];
    [_countLabel setTextAlignment:NSTextAlignmentCenter];
    [_countLabel setTextColor:[UIColor systemBlueColor]];
    [view addSubview:_countLabel];

    UIButton *add = [UIButton buttonWithType:UIButtonTypeSystem];
    [add setFrame:CGRectMake(95, 260, 200, 50)];
    [add setTitle:@"Add one" forState:UIControlStateNormal];
    [add setTitleColor:[UIColor whiteColor] forState:UIControlStateNormal];
    [add setBackgroundColor:[UIColor systemBlueColor]];
    [add addTarget:self action:@selector(addOne:)
        forControlEvents:UIControlEventTouchUpInside];
    [view addSubview:add];

    _footerLabel = [[UILabel alloc] initWithFrame:CGRectMake(20, 700, 350, 30)];
    [_footerLabel setText:existed ? @"Read from Documents/count.txt"
                                  : @"No saved count"];
    [_footerLabel setFont:[UIFont systemFontOfSize:14]];
    [_footerLabel setTextAlignment:NSTextAlignmentCenter];
    [_footerLabel setTextColor:[UIColor grayColor]];
    [view addSubview:_footerLabel];

    check(_count >= 0);
    check([_countLabel superview] == view);
}
- (void)addOne:(UIButton *)sender {
    _count++;
    write_count(_count);
    [_countLabel setText:[NSString stringWithFormat:@"Count: %ld", (long)_count]];
    [_footerLabel setText:@"Saved to Documents/count.txt"];
}
@end

@interface CounterAppDelegate : NSObject {
    UIWindow *_window;
    CounterViewController *_root;
}
- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions;
@end

@implementation CounterAppDelegate
- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
    _window = [[UIWindow alloc] initWithFrame:[[UIScreen mainScreen] bounds]];
    _root = [[CounterViewController alloc] init];
    [_window setRootViewController:_root];
    [_window makeKeyAndVisible];
    check([_window isKeyWindow]);
    return YES;
}
@end

int main(int argc, char **argv) {
    @autoreleasepool {
        UIApplicationMain(argc, argv, nil,
                          NSStringFromClass([CounterAppDelegate class]));
    }
    return g_failures == 0 ? 42 : 7;
}
