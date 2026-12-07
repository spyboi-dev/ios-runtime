// Guest gestures + text depth fixture: a guest app
// exercising the guest UIGestureRecognizer family (tap,
// double-tap with failure requirement, long press, pan,
// swipe, pinch, rotation, screen-edge pan, delegate
// gates, simultaneous recognition) and UITextInput depth
// (selection round-trip, position math, replaceRange
// through the delegate gate, scroll-to-selection,
// input accessory view). Links UIKit by install name;
// the guest system image supplies the guest UIKit dylib.
#import <UIKit/UIKit.h>

@interface GesturesViewController : UIViewController
    <UIGestureRecognizerDelegate, UITextFieldDelegate>
@property (nonatomic, strong) UILabel *tapLabel;
@property (nonatomic, strong) UILabel *singleLabel;
@property (nonatomic, strong) UILabel *doubleLabel;
@property (nonatomic, strong) UILabel *longLabel;
@property (nonatomic, strong) UILabel *panLabel;
@property (nonatomic, strong) UILabel *swipeLabel;
@property (nonatomic, strong) UILabel *pinchLabel;
@property (nonatomic, strong) UILabel *rotLabel;
@property (nonatomic, strong) UILabel *edgeLabel;
@property (nonatomic, strong) UILabel *gateLabel;
@property (nonatomic, strong) UILabel *simLabel;
@property (nonatomic, strong) UILabel *simPanLabel;
@property (nonatomic, strong) UILabel *textLabel;
@property (nonatomic, strong) UILabel *selLabel;
@property (nonatomic, strong) UILabel *posLabel;
@property (nonatomic, strong) UILabel *offLabel;
@property (nonatomic, strong) UITextField *field;
@property (nonatomic, strong) UITextView *textView;
@property (nonatomic, strong) UIGestureRecognizer *gateRecognizer;
@property (nonatomic) NSInteger tapCount;
@property (nonatomic) NSInteger singleCount;
@property (nonatomic) NSInteger doubleCount;
@property (nonatomic) NSInteger edgeCount;
@property (nonatomic) NSInteger simTapCount;
@end

@implementation GesturesViewController

- (UILabel *)labelIn:(UIView *)pad text:(NSString *)text {
    UILabel *label = [[UILabel alloc]
        initWithFrame:CGRectMake(6, 4, pad.frame.size.width - 12, 24)];
    label.text = text;
    label.font = [UIFont systemFontOfSize:14];
    [pad addSubview:label];
    return label;
}

- (UIView *)padAt:(CGRect)frame red:(double)r green:(double)g blue:(double)b {
    UIView *pad = [[UIView alloc] initWithFrame:frame];
    pad.backgroundColor = [UIColor colorWithRed:r green:g blue:b alpha:1];
    [self.view addSubview:pad];
    return pad;
}

- (void)viewDidLoad {
    [super viewDidLoad];
    self.title = @"Gestures";
    self.view.backgroundColor = [UIColor whiteColor];

    UILabel *title = [[UILabel alloc] initWithFrame:CGRectMake(20, 50, 350, 30)];
    title.text = @"Guest Gestures";
    title.font = [UIFont boldSystemFontOfSize:22];
    [self.view addSubview:title];

    // Tap pad.
    UIView *tapPad = [self padAt:CGRectMake(20, 95, 110, 60)
                             red:0.85 green:0.9 blue:1];
    self.tapLabel = [self labelIn:tapPad text:@"Tap: 0"];
    UITapGestureRecognizer *tap = [[UITapGestureRecognizer alloc]
        initWithTarget:self action:@selector(tapFired:)];
    [tapPad addGestureRecognizer:tap];

    // Double-tap pad: single waits for double to fail.
    UIView *doublePad = [self padAt:CGRectMake(140, 95, 110, 60)
                                red:0.9 green:1 blue:0.85];
    self.singleLabel = [self labelIn:doublePad text:@"Single: 0"];
    self.doubleLabel = [[UILabel alloc]
        initWithFrame:CGRectMake(6, 28, 98, 24)];
    self.doubleLabel.text = @"Double: 0";
    self.doubleLabel.font = [UIFont systemFontOfSize:14];
    [doublePad addSubview:self.doubleLabel];
    UITapGestureRecognizer *single = [[UITapGestureRecognizer alloc]
        initWithTarget:self action:@selector(singleFired:)];
    UITapGestureRecognizer *dbl = [[UITapGestureRecognizer alloc]
        initWithTarget:self action:@selector(doubleFired:)];
    dbl.numberOfTapsRequired = 2;
    [single requireGestureRecognizerToFail:dbl];
    [doublePad addGestureRecognizer:single];
    [doublePad addGestureRecognizer:dbl];

    // Long-press pad.
    UIView *longPad = [self padAt:CGRectMake(260, 95, 110, 60)
                              red:1 green:0.9 blue:0.85];
    self.longLabel = [self labelIn:longPad text:@"Long: idle"];
    UILongPressGestureRecognizer *press = [[UILongPressGestureRecognizer alloc]
        initWithTarget:self action:@selector(longFired:)];
    press.minimumPressDuration = 0.5;
    [longPad addGestureRecognizer:press];

    // Pan pad.
    UIView *panPad = [self padAt:CGRectMake(20, 170, 170, 70)
                             red:0.95 green:0.9 blue:1];
    self.panLabel = [self labelIn:panPad text:@"Pan: 0,0"];
    UIPanGestureRecognizer *pan = [[UIPanGestureRecognizer alloc]
        initWithTarget:self action:@selector(panFired:)];
    [panPad addGestureRecognizer:pan];

    // Swipe pad.
    UIView *swipePad = [self padAt:CGRectMake(210, 170, 160, 70)
                               red:0.85 green:1 blue:0.95];
    self.swipeLabel = [self labelIn:swipePad text:@"Swipe: none"];
    UISwipeGestureRecognizer *swipeR = [[UISwipeGestureRecognizer alloc]
        initWithTarget:self action:@selector(swipeRight:)];
    swipeR.direction = UISwipeGestureRecognizerDirectionRight;
    [swipePad addGestureRecognizer:swipeR];
    UISwipeGestureRecognizer *swipeL = [[UISwipeGestureRecognizer alloc]
        initWithTarget:self action:@selector(swipeLeft:)];
    swipeL.direction = UISwipeGestureRecognizerDirectionLeft;
    [swipePad addGestureRecognizer:swipeL];

    // Pinch pad.
    UIView *pinchPad = [self padAt:CGRectMake(20, 255, 170, 70)
                               red:1 green:0.95 blue:0.85];
    self.pinchLabel = [self labelIn:pinchPad text:@"Pinch: 1.00"];
    UIPinchGestureRecognizer *pinch = [[UIPinchGestureRecognizer alloc]
        initWithTarget:self action:@selector(pinchFired:)];
    [pinchPad addGestureRecognizer:pinch];

    // Rotation pad.
    UIView *rotPad = [self padAt:CGRectMake(210, 255, 160, 70)
                             red:0.9 green:1 blue:0.9];
    self.rotLabel = [self labelIn:rotPad text:@"Rot: 0.00"];
    UIRotationGestureRecognizer *rot = [[UIRotationGestureRecognizer alloc]
        initWithTarget:self action:@selector(rotFired:)];
    [rotPad addGestureRecognizer:rot];

    // Screen-edge pan pad (touch starts at the left edge).
    UIView *edgePad = [self padAt:CGRectMake(0, 340, 120, 70)
                              red:0.85 green:0.95 blue:1];
    self.edgeLabel = [self labelIn:edgePad text:@"Edge: 0"];
    UIScreenEdgePanGestureRecognizer *edge =
        [[UIScreenEdgePanGestureRecognizer alloc]
            initWithTarget:self action:@selector(edgeFired:)];
    edge.edges = UIRectEdgeLeft;
    [edgePad addGestureRecognizer:edge];

    // Gate pad: delegate refuses shouldBegin.
    UIView *gatePad = [self padAt:CGRectMake(140, 340, 110, 70)
                              red:1 green:0.85 blue:0.85];
    self.gateLabel = [self labelIn:gatePad text:@"Gate: 0"];
    UITapGestureRecognizer *gate = [[UITapGestureRecognizer alloc]
        initWithTarget:self action:@selector(gateFired:)];
    gate.delegate = self;
    self.gateRecognizer = gate;
    [gatePad addGestureRecognizer:gate];

    // Simultaneous pad: tap + pan with delegate allowing both.
    UIView *simPad = [self padAt:CGRectMake(260, 340, 110, 70)
                             red:0.95 green:1 blue:0.9];
    self.simLabel = [self labelIn:simPad text:@"SimTap: 0"];
    self.simPanLabel = [[UILabel alloc]
        initWithFrame:CGRectMake(6, 28, 98, 24)];
    self.simPanLabel.text = @"SimPan: 0";
    self.simPanLabel.font = [UIFont systemFontOfSize:14];
    [simPad addSubview:self.simPanLabel];
    UITapGestureRecognizer *simTap = [[UITapGestureRecognizer alloc]
        initWithTarget:self action:@selector(simTapFired:)];
    simTap.delegate = self;
    [simPad addGestureRecognizer:simTap];
    UIPanGestureRecognizer *simPan = [[UIPanGestureRecognizer alloc]
        initWithTarget:self action:@selector(simPanFired:)];
    simPan.delegate = self;
    [simPad addGestureRecognizer:simPan];

    // Text field with selection/replace controls.
    self.field = [[UITextField alloc] initWithFrame:CGRectMake(20, 430, 350, 36)];
    self.field.text = @"hello world";
    self.field.delegate = self;
    self.field.borderStyle = UITextBorderStyleRoundedRect;
    UIView *accessory = [[UIView alloc] initWithFrame:CGRectMake(0, 0, 390, 44)];
    accessory.backgroundColor = [UIColor colorWithRed:0.2 green:0.6 blue:0.9 alpha:1];
    UILabel *done = [[UILabel alloc] initWithFrame:CGRectMake(330, 10, 50, 24)];
    done.text = @"Done";
    done.font = [UIFont systemFontOfSize:16];
    [accessory addSubview:done];
    self.field.inputAccessoryView = accessory;
    [self.view addSubview:self.field];

    self.textLabel = [[UILabel alloc] initWithFrame:CGRectMake(20, 472, 350, 24)];
    self.textLabel.text = @"Text: hello world";
    self.textLabel.font = [UIFont systemFontOfSize:14];
    [self.view addSubview:self.textLabel];
    self.selLabel = [[UILabel alloc] initWithFrame:CGRectMake(20, 498, 350, 24)];
    self.selLabel.text = @"Sel: none";
    self.selLabel.font = [UIFont systemFontOfSize:14];
    [self.view addSubview:self.selLabel];
    self.posLabel = [[UILabel alloc] initWithFrame:CGRectMake(20, 524, 350, 24)];
    self.posLabel.text = @"Pos: none";
    self.posLabel.font = [UIFont systemFontOfSize:14];
    [self.view addSubview:self.posLabel];

    UIButton *selBtn = [UIButton buttonWithType:UIButtonTypeSystem];
    selBtn.frame = CGRectMake(20, 552, 80, 32);
    [selBtn setTitle:@"Select" forState:UIControlStateNormal];
    [selBtn addTarget:self action:@selector(selectTapped:)
        forControlEvents:UIControlEventTouchUpInside];
    [self.view addSubview:selBtn];
    UIButton *repBtn = [UIButton buttonWithType:UIButtonTypeSystem];
    repBtn.frame = CGRectMake(110, 552, 90, 32);
    [repBtn setTitle:@"Replace" forState:UIControlStateNormal];
    [repBtn addTarget:self action:@selector(replaceTapped:)
        forControlEvents:UIControlEventTouchUpInside];
    [self.view addSubview:repBtn];
    UIButton *posBtn = [UIButton buttonWithType:UIButtonTypeSystem];
    posBtn.frame = CGRectMake(210, 552, 80, 32);
    [posBtn setTitle:@"Pos" forState:UIControlStateNormal];
    [posBtn addTarget:self action:@selector(posTapped:)
        forControlEvents:UIControlEventTouchUpInside];
    [self.view addSubview:posBtn];
    UIButton *readBtn = [UIButton buttonWithType:UIButtonTypeSystem];
    readBtn.frame = CGRectMake(300, 552, 70, 32);
    [readBtn setTitle:@"Read" forState:UIControlStateNormal];
    [readBtn addTarget:self action:@selector(readTapped:)
        forControlEvents:UIControlEventTouchUpInside];
    [self.view addSubview:readBtn];

    // Text view with many lines for scroll-to-selection.
    self.textView = [[UITextView alloc] initWithFrame:CGRectMake(20, 600, 350, 90)];
    self.textView.font = [UIFont systemFontOfSize:16];
    NSMutableString *longText = [NSMutableString string];
    for (int i = 0; i < 30; i++) {
        [longText appendFormat:@"Line %d of the scroll text.\n", i];
    }
    self.textView.text = longText;
    [self.view addSubview:self.textView];
    self.offLabel = [[UILabel alloc] initWithFrame:CGRectMake(20, 698, 350, 24)];
    self.offLabel.text = @"Off: 0";
    self.offLabel.font = [UIFont systemFontOfSize:14];
    [self.view addSubview:self.offLabel];
    UIButton *scrollBtn = [UIButton buttonWithType:UIButtonTypeSystem];
    scrollBtn.frame = CGRectMake(20, 726, 90, 32);
    [scrollBtn setTitle:@"Scroll" forState:UIControlStateNormal];
    [scrollBtn addTarget:self action:@selector(scrollTapped:)
        forControlEvents:UIControlEventTouchUpInside];
    [self.view addSubview:scrollBtn];
}

// --- gesture handlers ---

- (void)tapFired:(UITapGestureRecognizer *)recognizer {
    self.tapCount += 1;
    self.tapLabel.text = [NSString stringWithFormat:@"Tap: %ld state %ld",
        (long)self.tapCount, (long)recognizer.state];
}

- (void)singleFired:(UITapGestureRecognizer *)recognizer {
    self.singleCount += 1;
    self.singleLabel.text = [NSString stringWithFormat:@"Single: %ld",
        (long)self.singleCount];
}

- (void)doubleFired:(UITapGestureRecognizer *)recognizer {
    self.doubleCount += 1;
    self.doubleLabel.text = [NSString stringWithFormat:@"Double: %ld",
        (long)self.doubleCount];
}

- (void)longFired:(UILongPressGestureRecognizer *)recognizer {
    if (recognizer.state == UIGestureRecognizerStateBegan) {
        self.longLabel.text = @"Long: began";
    } else if (recognizer.state == UIGestureRecognizerStateEnded) {
        self.longLabel.text = @"Long: ended";
    } else if (recognizer.state == UIGestureRecognizerStateChanged) {
        self.longLabel.text = @"Long: changed";
    }
}

- (void)panFired:(UIPanGestureRecognizer *)recognizer {
    CGPoint t = [recognizer translationInView:recognizer.view];
    self.panLabel.text = [NSString stringWithFormat:@"Pan: %ld,%ld",
        (long)t.x, (long)t.y];
}

- (void)swipeRight:(UISwipeGestureRecognizer *)recognizer {
    self.swipeLabel.text = @"Swipe: right";
}

- (void)swipeLeft:(UISwipeGestureRecognizer *)recognizer {
    self.swipeLabel.text = @"Swipe: left";
}

- (void)pinchFired:(UIPinchGestureRecognizer *)recognizer {
    self.pinchLabel.text = [NSString stringWithFormat:@"Pinch: %.2f",
        recognizer.scale];
}

- (void)rotFired:(UIRotationGestureRecognizer *)recognizer {
    self.rotLabel.text = [NSString stringWithFormat:@"Rot: %.2f",
        recognizer.rotation];
}

- (void)edgeFired:(UIScreenEdgePanGestureRecognizer *)recognizer {
    if (recognizer.state == UIGestureRecognizerStateEnded) {
        self.edgeCount += 1;
        self.edgeLabel.text = [NSString stringWithFormat:@"Edge: %ld",
            (long)self.edgeCount];
    }
}

- (void)gateFired:(UITapGestureRecognizer *)recognizer {
    self.gateLabel.text = @"Gate: 1";
}

- (void)simTapFired:(UITapGestureRecognizer *)recognizer {
    self.simTapCount += 1;
    self.simLabel.text = [NSString stringWithFormat:@"SimTap: %ld",
        (long)self.simTapCount];
}

- (void)simPanFired:(UIPanGestureRecognizer *)recognizer {
    CGPoint t = [recognizer translationInView:recognizer.view];
    self.simPanLabel.text = [NSString stringWithFormat:@"SimPan: %ld",
        (long)t.x];
}

// --- delegate gates ---

- (BOOL)gestureRecognizerShouldBegin:(UIGestureRecognizer *)recognizer {
    return recognizer != self.gateRecognizer;
}

- (BOOL)gestureRecognizer:(UIGestureRecognizer *)recognizer
    shouldRecognizeSimultaneouslyWithGestureRecognizer:
        (UIGestureRecognizer *)other {
    return YES;
}

- (BOOL)textField:(UITextField *)textField
    shouldChangeCharactersInRange:(NSRange)range
                replacementString:(NSString *)string {
    // Reject replacements longer than 8 characters.
    return [string length] <= 8;
}

// --- text controls ---

- (void)selectTapped:(UIButton *)sender {
    UITextPosition *start = [self.field positionFromPosition:
        [self.field beginningOfDocument] offset:6];
    UITextPosition *end = [self.field positionFromPosition:start offset:5];
    self.field.selectedTextRange =
        [UITextRange rangeWithStart:start end:end];
    UITextRange *sel = self.field.selectedTextRange;
    NSInteger loc = [self.field offsetFromPosition:
        [self.field beginningOfDocument] toPosition:[sel start]];
    NSInteger len = [self.field offsetFromPosition:[sel start]
                                       toPosition:[sel end]];
    self.selLabel.text = [NSString stringWithFormat:@"Sel: %ld,%ld %@",
        (long)loc, (long)len, [self.field textInRange:sel]];
}

- (void)replaceTapped:(UIButton *)sender {
    UITextPosition *start = [self.field beginningOfDocument];
    UITextPosition *end = [self.field positionFromPosition:start offset:5];
    [self.field replaceRange:[UITextRange rangeWithStart:start end:end]
                    withText:@"HELLO"];
    self.textLabel.text = [NSString stringWithFormat:@"Text: %@",
        self.field.text];
    // Over-long replacement must be rejected by the gate.
    UITextPosition *end2 = [self.field positionFromPosition:start offset:5];
    [self.field replaceRange:[UITextRange rangeWithStart:start end:end2]
                    withText:@"this-is-way-too-long"];
    self.selLabel.text = [NSString stringWithFormat:@"Gate: %@",
        self.field.text];
}

- (void)posTapped:(UIButton *)sender {
    UITextPosition *doc = [self.field beginningOfDocument];
    UITextPosition *five = [self.field positionFromPosition:doc offset:5];
    NSInteger cmp = [self.field comparePosition:five toPosition:doc];
    NSInteger off = [self.field offsetFromPosition:doc toPosition:five];
    UITextPosition *end = [self.field endOfDocument];
    NSInteger total = [self.field offsetFromPosition:doc toPosition:end];
    self.posLabel.text = [NSString stringWithFormat:@"Pos: cmp %ld off %ld len %ld",
        (long)cmp, (long)off, (long)total];
}

- (void)readTapped:(UIButton *)sender {
    self.textLabel.text = [NSString stringWithFormat:@"Text: %@",
        self.field.text];
    self.offLabel.text = [NSString stringWithFormat:@"Off: %ld",
        (long)self.textView.contentOffset.y];
}

- (void)scrollTapped:(UIButton *)sender {
    UITextPosition *end = [self.textView endOfDocument];
    self.textView.selectedTextRange =
        [UITextRange rangeWithStart:end end:end];
    [self.textView scrollRangeToVisible:
        NSMakeRange([self.textView.text length] - 1, 1)];
    self.offLabel.text = [NSString stringWithFormat:@"Off: %ld",
        (long)self.textView.contentOffset.y];
}

@end

@interface GesturesAppDelegate : NSObject <UIApplicationDelegate>
@property (nonatomic, strong) UIWindow *window;
@end

@implementation GesturesAppDelegate

- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)options {
    self.window = [[UIWindow alloc]
        initWithFrame:[[UIScreen mainScreen] bounds]];
    GesturesViewController *vc = [[GesturesViewController alloc] init];
    self.window.rootViewController = vc;
    [self.window makeKeyAndVisible];
    return YES;
}

@end

int main(int argc, char *argv[]) {
    return UIApplicationMain(argc, argv, nil, @"GesturesAppDelegate");
}
