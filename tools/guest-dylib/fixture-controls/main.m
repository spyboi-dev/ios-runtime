// Guest controls fixture: a guest app exercising the
// guest UIKit control classes end to end (stepper and
// segmented target-action, progress and indicator state,
// text view delegate gate, picker data-source round-trips,
// paging scroll with delegate callbacks, programmatic
// value changes that must not fire events). Links UIKit
// by install name; the guest system image supplies the
// guest UIKit dylib.
#import <UIKit/UIKit.h>

@interface ControlsViewController : UIViewController <UITextViewDelegate,
    UIPickerViewDataSource, UIPickerViewDelegate, UIScrollViewDelegate>
@property (nonatomic, strong) UILabel *stepLabel;
@property (nonatomic, strong) UIStepper *stepper;
@property (nonatomic, strong) UILabel *segLabel;
@property (nonatomic, strong) UISegmentedControl *segmented;
@property (nonatomic, strong) UILabel *progLabel;
@property (nonatomic, strong) UIProgressView *progress;
@property (nonatomic, strong) UILabel *spinLabel;
@property (nonatomic, strong) UIActivityIndicatorView *indicator;
@property (nonatomic, strong) UILabel *tvLabel;
@property (nonatomic, strong) UITextView *textView;
@property (nonatomic, strong) UILabel *pickLabel;
@property (nonatomic, strong) UIPickerView *picker;
@property (nonatomic, strong) UILabel *readLabel;
@property (nonatomic, strong) UILabel *scrollLabel;
@property (nonatomic, strong) UIScrollView *scrollView;
@end

@implementation ControlsViewController

- (UILabel *)labelAt:(CGRect)frame text:(NSString *)text {
    UILabel *label = [[UILabel alloc] initWithFrame:frame];
    label.text = text;
    label.font = [UIFont systemFontOfSize:16];
    [self.view addSubview:label];
    return label;
}

- (void)viewDidLoad {
    [super viewDidLoad];
    self.title = @"Controls";
    self.view.backgroundColor = [UIColor whiteColor];

    UILabel *title = [self labelAt:CGRectMake(20, 55, 350, 30) text:@"Guest Controls"];
    title.font = [UIFont boldSystemFontOfSize:22];

    self.stepLabel = [self labelAt:CGRectMake(20, 110, 200, 30) text:@"Step: 0"];
    self.stepper = [[UIStepper alloc] initWithFrame:CGRectMake(230, 110, 94, 29)];
    self.stepper.minimumValue = 0;
    self.stepper.maximumValue = 10;
    self.stepper.stepValue = 2;
    [self.stepper addTarget:self action:@selector(stepChanged:)
           forControlEvents:UIControlEventValueChanged];
    [self.view addSubview:self.stepper];

    self.segLabel = [self labelAt:CGRectMake(20, 155, 200, 30) text:@"Seg: -1"];
    self.segmented = [[UISegmentedControl alloc]
        initWithItems:@[@"One", @"Two", @"Three"]];
    self.segmented.frame = CGRectMake(20, 190, 350, 32);
    [self.segmented addTarget:self action:@selector(segChanged:)
             forControlEvents:UIControlEventValueChanged];
    [self.view addSubview:self.segmented];

    self.progLabel = [self labelAt:CGRectMake(20, 240, 200, 30) text:@"Prog: 0.25"];
    self.progress = [[UIProgressView alloc] initWithFrame:CGRectMake(20, 275, 350, 10)];
    self.progress.progress = 0.25;
    [self.view addSubview:self.progress];

    self.spinLabel = [self labelAt:CGRectMake(20, 300, 200, 30) text:@"Spin: off"];
    self.indicator = [[UIActivityIndicatorView alloc]
        initWithActivityIndicatorStyle:UIActivityIndicatorViewStyleMedium];
    self.indicator.frame = CGRectMake(230, 305, 20, 20);
    [self.indicator startAnimating];
    [self.view addSubview:self.indicator];
    self.spinLabel.text = self.indicator.animating ? @"Spin: on" : @"Spin: off";

    self.tvLabel = [self labelAt:CGRectMake(20, 340, 350, 30) text:@"TV: "];
    self.textView = [[UITextView alloc] initWithFrame:CGRectMake(20, 375, 350, 70)];
    self.textView.delegate = self;
    self.textView.backgroundColor = [UIColor lightGrayColor];
    [self.view addSubview:self.textView];

    self.pickLabel = [self labelAt:CGRectMake(20, 460, 350, 30) text:@"Pick: Red/S"];
    self.picker = [[UIPickerView alloc] initWithFrame:CGRectMake(20, 495, 350, 120)];
    self.picker.dataSource = self;
    self.picker.delegate = self;
    [self.view addSubview:self.picker];

    self.readLabel = [self labelAt:CGRectMake(20, 625, 200, 30) text:@"R: -"];
    UIButton *readButton = [UIButton buttonWithType:UIButtonTypeSystem];
    readButton.frame = CGRectMake(230, 622, 140, 36);
    [readButton setTitle:@"Read" forState:UIControlStateNormal];
    [readButton addTarget:self action:@selector(readValues:)
         forControlEvents:UIControlEventTouchUpInside];
    [self.view addSubview:readButton];

    self.scrollLabel = [self labelAt:CGRectMake(20, 665, 200, 30) text:@"Offset: 0"];
    UIButton *bumpButton = [UIButton buttonWithType:UIButtonTypeSystem];
    bumpButton.frame = CGRectMake(230, 662, 140, 36);
    [bumpButton setTitle:@"Bump" forState:UIControlStateNormal];
    [bumpButton addTarget:self action:@selector(bumpValues:)
         forControlEvents:UIControlEventTouchUpInside];
    [self.view addSubview:bumpButton];

    self.scrollView = [[UIScrollView alloc] initWithFrame:CGRectMake(20, 705, 350, 120)];
    self.scrollView.contentSize = CGSizeMake(350, 360);
    self.scrollView.pagingEnabled = YES;
    self.scrollView.delegate = self;
    self.scrollView.backgroundColor = [UIColor lightGrayColor];
    for (NSInteger page = 0; page < 3; page++) {
        UILabel *pageLabel = [[UILabel alloc]
            initWithFrame:CGRectMake(20, page * 120 + 40, 200, 30)];
        pageLabel.text = [NSString stringWithFormat:@"Page %ld", (long)page + 1];
        pageLabel.font = [UIFont boldSystemFontOfSize:20];
        [self.scrollView addSubview:pageLabel];
    }
    [self.view addSubview:self.scrollView];
}

- (void)stepChanged:(UIStepper *)sender {
    self.stepLabel.text = [NSString stringWithFormat:@"Step: %.0f", sender.value];
}

- (void)segChanged:(UISegmentedControl *)sender {
    self.segLabel.text =
        [NSString stringWithFormat:@"Seg: %ld", (long)sender.selectedSegmentIndex];
}

- (void)bumpValues:(id)sender {
    self.stepper.value = 4;
    self.segmented.selectedSegmentIndex = 2;
    self.progress.progress = 0.75;
    self.progLabel.text =
        [NSString stringWithFormat:@"Prog: %.2f", self.progress.progress];
    [self.indicator stopAnimating];
    self.spinLabel.text = self.indicator.animating ? @"Spin: on" : @"Spin: off";
    [self.picker selectRow:2 inComponent:0 animated:NO];
    [self.picker selectRow:1 inComponent:1 animated:NO];
    [self.textView insertText:@"xy"];
    [self.scrollView setContentOffset:CGPointMake(0, 240) animated:NO];
}

- (void)readValues:(id)sender {
    NSArray *colors = @[@"Red", @"Green", @"Blue"];
    NSArray *sizes = @[@"S", @"M", @"L"];
    NSInteger colorRow = [self.picker selectedRowInComponent:0];
    NSInteger sizeRow = [self.picker selectedRowInComponent:1];
    self.readLabel.text = [NSString stringWithFormat:@"R:%.0f/%ld/%.2f/%@/%@/%.0f",
        self.stepper.value, (long)self.segmented.selectedSegmentIndex,
        self.progress.progress,
        [colors objectAtIndex:(NSUInteger)colorRow],
        [sizes objectAtIndex:(NSUInteger)sizeRow],
        self.scrollView.contentOffset.y];
}

// --- UITextViewDelegate ---

- (BOOL)textView:(UITextView *)textView
    shouldChangeTextInRange:(NSRange)range replacementText:(NSString *)text {
    NSUInteger newLength = [textView.text length] - range.length + [text length];
    return newLength <= 10;
}

- (void)textViewDidChange:(UITextView *)textView {
    self.tvLabel.text = [NSString stringWithFormat:@"TV: %@", textView.text];
}

// --- UIPickerViewDataSource / Delegate ---

- (NSInteger)numberOfComponentsInPickerView:(UIPickerView *)pickerView {
    return 2;
}

- (NSInteger)pickerView:(UIPickerView *)pickerView
    numberOfRowsInComponent:(NSInteger)component {
    return 3;
}

- (NSString *)pickerView:(UIPickerView *)pickerView
    titleForRow:(NSInteger)row forComponent:(NSInteger)component {
    if (component == 0) {
        return [@[@"Red", @"Green", @"Blue"] objectAtIndex:(NSUInteger)row];
    }
    return [@[@"S", @"M", @"L"] objectAtIndex:(NSUInteger)row];
}

- (void)pickerView:(UIPickerView *)pickerView
    didSelectRow:(NSInteger)row inComponent:(NSInteger)component {
    NSArray *colors = @[@"Red", @"Green", @"Blue"];
    NSArray *sizes = @[@"S", @"M", @"L"];
    NSInteger colorRow = [pickerView selectedRowInComponent:0];
    NSInteger sizeRow = [pickerView selectedRowInComponent:1];
    self.pickLabel.text = [NSString stringWithFormat:@"Pick: %@/%@",
        [colors objectAtIndex:(NSUInteger)colorRow],
        [sizes objectAtIndex:(NSUInteger)sizeRow]];
}

// --- UIScrollViewDelegate ---

- (void)scrollViewDidScroll:(UIScrollView *)scrollView {
    self.scrollLabel.text =
        [NSString stringWithFormat:@"Offset: %.0f", scrollView.contentOffset.y];
}

@end

// --- App delegate ---

@interface ControlsAppDelegate : NSObject <UIApplicationDelegate>
@property (nonatomic, strong) UIWindow *window;
@end

@implementation ControlsAppDelegate
- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
    self.window = [[UIWindow alloc] initWithFrame:[[UIScreen mainScreen] bounds]];
    ControlsViewController *controls = [[ControlsViewController alloc] init];
    self.window.rootViewController = controls;
    [self.window makeKeyAndVisible];
    return YES;
}
@end

int main(int argc, char *argv[]) {
    @autoreleasepool {
        return UIApplicationMain(argc, argv, nil,
                                 NSStringFromClass([ControlsAppDelegate class]));
    }
}
