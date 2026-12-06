// UIKit fixture: a guest app exercising Wave 2 routing end to
// end (tab bar, navigation, table data source round-trips,
// controls, text input, Auto Layout anchors, drawRect:).
#import <UIKit/UIKit.h>

// --- Custom cell ---

@interface FixtureCell : UITableViewCell
@end

@implementation FixtureCell
- (instancetype)initWithStyle:(UITableViewCellStyle)style reuseIdentifier:(NSString *)reuseIdentifier {
    self = [super initWithStyle:style reuseIdentifier:reuseIdentifier];
    if (self) {
        self.textLabel.font = [UIFont boldSystemFontOfSize:17];
    }
    return self;
}
@end

// --- Custom drawing view ---

@interface DrawView : UIView
@end

@implementation DrawView
- (void)drawRect:(CGRect)rect {
    CGContextRef ctx = UIGraphicsGetCurrentContext();
    CGContextSetRGBFillColor(ctx, 1.0, 0.5, 0.0, 1.0);
    CGContextFillRect(ctx, CGRectMake(10, 10, rect.size.width - 20, rect.size.height - 20));
    CGContextSetRGBStrokeColor(ctx, 0.0, 0.0, 1.0, 1.0);
    CGContextStrokeRectWithWidth(ctx, CGRectMake(10, 10, rect.size.width - 20, rect.size.height - 20), 4);
    NSDictionary *attrs = @{
        NSFontAttributeName: [UIFont boldSystemFontOfSize:24],
        NSForegroundColorAttributeName: [UIColor whiteColor]
    };
    [@"Drawn" drawAtPoint:CGPointMake(24, 24) withAttributes:attrs];
}
@end

// --- Detail ---

@interface DetailViewController : UIViewController
@property (nonatomic, strong) NSString *itemTitle;
@end

@implementation DetailViewController
- (void)viewDidLoad {
    [super viewDidLoad];
    self.title = self.itemTitle;
    self.view.backgroundColor = [UIColor whiteColor];
    UILabel *label = [[UILabel alloc] initWithFrame:CGRectMake(20, 120, 350, 30)];
    label.text = [NSString stringWithFormat:@"Detail: %@", self.itemTitle];
    label.font = [UIFont boldSystemFontOfSize:20];
    [self.view addSubview:label];
    DrawView *draw = [[DrawView alloc] initWithFrame:CGRectMake(20, 180, 350, 220)];
    draw.backgroundColor = [UIColor lightGrayColor];
    [self.view addSubview:draw];
}
@end

// --- List ---

@interface ListViewController : UIViewController <UITableViewDataSource, UITableViewDelegate>
@property (nonatomic, strong) UITableView *tableView;
@end

@implementation ListViewController
- (void)viewDidLoad {
    [super viewDidLoad];
    self.title = @"Items";
    self.view.backgroundColor = [UIColor whiteColor];
    self.tableView = [[UITableView alloc] initWithFrame:self.view.bounds style:UITableViewStylePlain];
    self.tableView.dataSource = self;
    self.tableView.delegate = self;
    [self.tableView registerClass:[FixtureCell class] forCellReuseIdentifier:@"FixtureCell"];
    [self.view addSubview:self.tableView];
    [self.tableView reloadData];
}

- (NSInteger)numberOfSectionsInTableView:(UITableView *)tableView {
    return 2;
}

- (NSInteger)tableView:(UITableView *)tableView numberOfRowsInSection:(NSInteger)section {
    return section == 0 ? 3 : 2;
}

- (NSString *)tableView:(UITableView *)tableView titleForHeaderInSection:(NSInteger)section {
    return section == 0 ? @"First" : @"Second";
}

- (NSString *)titleForSection:(NSInteger)section row:(NSInteger)row {
    if (section == 0) {
        return row == 0 ? @"Alpha" : (row == 1 ? @"Beta" : @"Gamma");
    }
    return row == 0 ? @"Delta" : @"Epsilon";
}

- (UITableViewCell *)tableView:(UITableView *)tableView cellForRowAtIndexPath:(NSIndexPath *)indexPath {
    FixtureCell *cell = [tableView dequeueReusableCellWithIdentifier:@"FixtureCell" forIndexPath:indexPath];
    cell.textLabel.text = [self titleForSection:indexPath.section row:indexPath.row];
    return cell;
}

- (CGFloat)tableView:(UITableView *)tableView heightForRowAtIndexPath:(NSIndexPath *)indexPath {
    return 50;
}

- (void)tableView:(UITableView *)tableView didSelectRowAtIndexPath:(NSIndexPath *)indexPath {
    DetailViewController *detail = [[DetailViewController alloc] init];
    detail.itemTitle = [self titleForSection:indexPath.section row:indexPath.row];
    [self.navigationController pushViewController:detail animated:YES];
    [tableView deselectRowAtIndexPath:indexPath animated:YES];
}
@end

// --- Controls ---

@interface ControlsViewController : UIViewController <UITextFieldDelegate>
@property (nonatomic, strong) UILabel *countLabel;
@property (nonatomic, strong) UILabel *switchLabel;
@property (nonatomic, strong) UILabel *sliderLabel;
@property (nonatomic, strong) UILabel *textLabel;
@property (nonatomic) NSInteger count;
@end

@implementation ControlsViewController
- (void)viewDidLoad {
    [super viewDidLoad];
    self.title = @"Controls";
    self.view.backgroundColor = [UIColor whiteColor];
    self.count = 0;

    self.countLabel = [[UILabel alloc] initWithFrame:CGRectMake(20, 120, 200, 30)];
    self.countLabel.text = @"Count: 0";
    [self.view addSubview:self.countLabel];

    UIButton *button = [UIButton buttonWithType:UIButtonTypeSystem];
    button.frame = CGRectMake(20, 160, 160, 44);
    [button setTitle:@"Increment" forState:UIControlStateNormal];
    [button addTarget:self action:@selector(increment:) forControlEvents:UIControlEventTouchUpInside];
    [self.view addSubview:button];

    self.switchLabel = [[UILabel alloc] initWithFrame:CGRectMake(20, 220, 200, 30)];
    self.switchLabel.text = @"Switch: OFF";
    [self.view addSubview:self.switchLabel];

    UISwitch *toggle = [[UISwitch alloc] initWithFrame:CGRectMake(240, 220, 60, 32)];
    [toggle addTarget:self action:@selector(switchChanged:) forControlEvents:UIControlEventValueChanged];
    [self.view addSubview:toggle];

    self.sliderLabel = [[UILabel alloc] initWithFrame:CGRectMake(20, 270, 200, 30)];
    self.sliderLabel.text = @"Slider: 0.00";
    [self.view addSubview:self.sliderLabel];

    UISlider *slider = [[UISlider alloc] initWithFrame:CGRectMake(20, 310, 350, 32)];
    slider.minimumValue = 0;
    slider.maximumValue = 1;
    slider.value = 0;
    [slider addTarget:self action:@selector(sliderChanged:) forControlEvents:UIControlEventValueChanged];
    [self.view addSubview:slider];

    UIImageView *imageView = [[UIImageView alloc] initWithImage:[UIImage systemImageNamed:@"star.fill"]];
    imageView.frame = CGRectMake(20, 360, 40, 40);
    [self.view addSubview:imageView];

    UILabel *stackA = [[UILabel alloc] initWithFrame:CGRectMake(0, 0, 80, 24)];
    stackA.text = @"Stack A";
    UILabel *stackB = [[UILabel alloc] initWithFrame:CGRectMake(0, 0, 80, 24)];
    stackB.text = @"Stack B";
    UIStackView *stack = [[UIStackView alloc] initWithArrangedSubviews:@[stackA, stackB]];
    stack.frame = CGRectMake(80, 360, 200, 24);
    stack.axis = UILayoutConstraintAxisHorizontal;
    stack.spacing = 12;
    [self.view addSubview:stack];

    self.textLabel = [[UILabel alloc] initWithFrame:CGRectMake(20, 420, 350, 30)];
    self.textLabel.text = @"Text: ";
    [self.view addSubview:self.textLabel];

    UITextField *field = [[UITextField alloc] initWithFrame:CGRectMake(20, 460, 350, 40)];
    field.placeholder = @"Type here";
    field.delegate = self;
    [field addTarget:self action:@selector(textChanged:) forControlEvents:UIControlEventEditingChanged];
    [self.view addSubview:field];

    UILabel *centered = [[UILabel alloc] initWithFrame:CGRectMake(0, 0, 200, 30)];
    centered.text = @"Centered";
    centered.textAlignment = NSTextAlignmentCenter;
    centered.translatesAutoresizingMaskIntoConstraints = NO;
    [self.view addSubview:centered];
    [NSLayoutConstraint activateConstraints:@[
        [centered.centerXAnchor constraintEqualToAnchor:self.view.centerXAnchor],
        [centered.centerYAnchor constraintEqualToAnchor:self.view.centerYAnchor constant:260],
        [centered.widthAnchor constraintEqualToConstant:200],
        [centered.heightAnchor constraintEqualToConstant:30]
    ]];
}

- (void)increment:(UIButton *)sender {
    self.count += 1;
    self.countLabel.text = [NSString stringWithFormat:@"Count: %ld", (long)self.count];
}

- (void)switchChanged:(UISwitch *)sender {
    self.switchLabel.text = sender.on ? @"Switch: ON" : @"Switch: OFF";
}

- (void)sliderChanged:(UISlider *)sender {
    self.sliderLabel.text = [NSString stringWithFormat:@"Slider: %.2f", sender.value];
}

- (void)textChanged:(UITextField *)sender {
    self.textLabel.text = [NSString stringWithFormat:@"Text: %@", sender.text];
}

- (BOOL)textField:(UITextField *)textField shouldChangeCharactersInRange:(NSRange)range replacementString:(NSString *)string {
    NSUInteger newLength = textField.text.length - range.length + string.length;
    return newLength <= 8;
}
@end

// --- App delegate ---

@interface FixtureAppDelegate : NSObject <UIApplicationDelegate>
@property (nonatomic, strong) UIWindow *window;
@end

@implementation FixtureAppDelegate
- (BOOL)application:(UIApplication *)application didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
    self.window = [[UIWindow alloc] initWithFrame:[[UIScreen mainScreen] bounds]];

    ListViewController *list = [[ListViewController alloc] init];
    UINavigationController *nav = [[UINavigationController alloc] initWithRootViewController:list];
    nav.tabBarItem = [[UITabBarItem alloc] initWithTitle:@"List" image:[UIImage systemImageNamed:@"list.bullet"] selectedImage:nil];

    ControlsViewController *controls = [[ControlsViewController alloc] init];
    controls.tabBarItem = [[UITabBarItem alloc] initWithTitle:@"Controls" image:[UIImage systemImageNamed:@"slider.horizontal.3"] selectedImage:nil];

    UITabBarController *tabs = [[UITabBarController alloc] init];
    tabs.viewControllers = @[nav, controls];

    self.window.rootViewController = tabs;
    [self.window makeKeyAndVisible];
    return YES;
}
@end

int main(int argc, char *argv[]) {
    @autoreleasepool {
        return UIApplicationMain(argc, argv, nil, NSStringFromClass([FixtureAppDelegate class]));
    }
}
