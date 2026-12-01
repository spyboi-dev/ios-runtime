// Probe: the call sites a real calculator app uses, written fresh
// for this probe to show the stub SDK declares them. Both probes
// must now compile clean against tools/stub-sdk/include. It is
// original code written for this probe, not app code.
#import <Foundation/Foundation.h>
#import <UIKit/UIKit.h>

@interface ProbeCalcController : UIViewController
- (void)setup;
- (void)buttonPressed:(id)sender;
- (void)viewDidLoad;
- (void)didReceiveMemoryWarning;
@end

@implementation ProbeCalcController

- (void)viewDidLoad {
    [super viewDidLoad];
}

- (void)didReceiveMemoryWarning {
    [super didReceiveMemoryWarning];
}

- (void)setup {
    UILabel *label = [[UILabel alloc] initWithFrame:(CGRect){{10, 0}, {300, 44}}];
    label.textAlignment = NSTextAlignmentCenter;
    [label setFont:[UIFont systemFontOfSize:24]];
    [label setTextColor:[UIColor blackColor]];
    [self.view addSubview:label];
    UIButton *button = [UIButton buttonWithType:UIButtonTypeCustom];
    [button setTitle:@"7" forState:0];
    button.tag = 7;
    [button addTarget:self action:@selector(buttonPressed:) forControlEvents:0];
    button.frame = (CGRect){{0, 0}, {100, 44}};
    self.view.backgroundColor = [UIColor lightGrayColor];
    NSMutableString *text = [NSMutableString stringWithString:@"0"];
    [text appendString:@"1"];
    [text appendFormat:@"%g", 2.5];
    [text setString:@"12"];
    NSNumber *n = [NSNumber numberWithDouble:3.5];
    double d = [text doubleValue];
    NSString *s = [NSString stringWithFormat:@"%f", d];
    NSRange dot = [text rangeOfString:@"."];
    unichar first = [text characterAtIndex:0];
    [text replaceCharactersInRange:dot withString:@""];
    NSString *className = NSStringFromClass([self class]);
    (void)label;
    (void)button;
    (void)text;
    (void)n;
    (void)s;
    (void)dot;
    (void)first;
    (void)className;
}

- (void)buttonPressed:(id)sender {
}

- (void)launch {
    UIWindow *window = [[UIWindow alloc] initWithFrame:[[UIScreen mainScreen] bounds]];
    window.rootViewController = self;
    [window makeKeyAndVisible];
}

@end

int probe_main(int argc, char *argv[]) {
    return UIApplicationMain(argc, argv, nil, NSStringFromClass([ProbeCalcController class]));
}
