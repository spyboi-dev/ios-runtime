// Guest containers fixture: a guest app exercising the
// guest UIKit container classes end to end (collection
// data-source round-trips, supplementary headers, cell
// selection pushing a detail controller, nav back pop).
// Links UIKit by install name; the guest system image
// supplies the guest UIKit dylib.
#import <UIKit/UIKit.h>

// --- Grid cell ---

@interface GridCell : UICollectionViewCell
@property (nonatomic, strong) UILabel *label;
@end

@implementation GridCell
- (instancetype)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (self) {
        self.label = [[UILabel alloc] initWithFrame:CGRectMake(0, 0, 80, 80)];
        self.label.textAlignment = NSTextAlignmentCenter;
        self.label.font = [UIFont boldSystemFontOfSize:17];
        [self.contentView addSubview:self.label];
    }
    return self;
}
@end

// --- Section header ---

@interface GridHeader : UICollectionReusableView
@property (nonatomic, strong) UILabel *label;
@end

@implementation GridHeader
- (instancetype)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (self) {
        self.label = [[UILabel alloc] initWithFrame:CGRectMake(0, 0, 350, 30)];
        self.label.font = [UIFont boldSystemFontOfSize:15];
        [self addSubview:self.label];
    }
    return self;
}
@end

// --- Detail ---

@interface GridDetailViewController : UIViewController
@property (nonatomic, strong) NSString *itemTitle;
@end

@implementation GridDetailViewController
- (void)viewDidLoad {
    [super viewDidLoad];
    self.title = self.itemTitle;
    self.view.backgroundColor = [UIColor whiteColor];
    UILabel *label = [[UILabel alloc] initWithFrame:CGRectMake(20, 120, 350, 30)];
    label.text = [NSString stringWithFormat:@"Detail: %@", self.itemTitle];
    label.font = [UIFont boldSystemFontOfSize:20];
    [self.view addSubview:label];
}
@end

// --- Grid ---

@interface GridViewController : UIViewController <UICollectionViewDataSource, UICollectionViewDelegate>
@property (nonatomic, strong) UICollectionView *collectionView;
@property (nonatomic, strong) UILabel *pickedLabel;
@end

@implementation GridViewController
- (void)viewDidLoad {
    [super viewDidLoad];
    self.title = @"Grid";
    self.view.backgroundColor = [UIColor whiteColor];
    self.pickedLabel = [[UILabel alloc] initWithFrame:CGRectMake(20, 110, 350, 30)];
    self.pickedLabel.text = @"Picked: none";
    self.pickedLabel.font = [UIFont boldSystemFontOfSize:17];
    [self.view addSubview:self.pickedLabel];

    UICollectionViewFlowLayout *layout = [[UICollectionViewFlowLayout alloc] init];
    layout.itemSize = CGSizeMake(80, 80);
    layout.minimumLineSpacing = 10;
    layout.minimumInteritemSpacing = 10;
    layout.sectionInset = UIEdgeInsetsMake(10, 10, 10, 10);
    layout.headerReferenceSize = CGSizeMake(0, 30);

    self.collectionView = [[UICollectionView alloc]
        initWithFrame:CGRectMake(0, 150, 390, 500)
        collectionViewLayout:layout];
    self.collectionView.dataSource = self;
    self.collectionView.delegate = self;
    [self.collectionView registerClass:[GridCell class]
            forCellWithReuseIdentifier:@"GridCell"];
    [self.collectionView registerClass:[GridHeader class]
        forSupplementaryViewOfKind:UICollectionElementKindSectionHeader
               withReuseIdentifier:@"GridHeader"];
    [self.view addSubview:self.collectionView];
    [self.collectionView reloadData];
}

- (NSInteger)numberOfSectionsInCollectionView:(UICollectionView *)collectionView {
    return 2;
}

- (NSInteger)collectionView:(UICollectionView *)collectionView
     numberOfItemsInSection:(NSInteger)section {
    return section == 0 ? 3 : 2;
}

- (NSString *)titleForIndexPath:(NSIndexPath *)indexPath {
    NSArray *names = @[@[@"A1", @"A2", @"A3"], @[@"B1", @"B2"]];
    return [[names objectAtIndex:(NSUInteger)indexPath.section]
        objectAtIndex:(NSUInteger)indexPath.item];
}

- (UICollectionViewCell *)collectionView:(UICollectionView *)collectionView
                  cellForItemAtIndexPath:(NSIndexPath *)indexPath {
    GridCell *cell = [collectionView
        dequeueReusableCellWithReuseIdentifier:@"GridCell"
                                  forIndexPath:indexPath];
    cell.label.text = [self titleForIndexPath:indexPath];
    cell.contentView.backgroundColor = [UIColor lightGrayColor];
    return cell;
}

- (UICollectionReusableView *)collectionView:(UICollectionView *)collectionView
    viewForSupplementaryElementOfKind:(NSString *)kind
                          atIndexPath:(NSIndexPath *)indexPath {
    GridHeader *header = [collectionView
        dequeueReusableSupplementaryViewOfKind:UICollectionElementKindSectionHeader
                           withReuseIdentifier:@"GridHeader"
                                  forIndexPath:indexPath];
    header.label.text = [NSString stringWithFormat:@"Section %ld",
                         (long)indexPath.section + 1];
    return header;
}

- (void)collectionView:(UICollectionView *)collectionView
    didSelectItemAtIndexPath:(NSIndexPath *)indexPath {
    NSString *title = [self titleForIndexPath:indexPath];
    self.pickedLabel.text = [NSString stringWithFormat:@"Picked: %@", title];
    GridDetailViewController *detail = [[GridDetailViewController alloc] init];
    detail.itemTitle = title;
    [self.navigationController pushViewController:detail animated:YES];
}
@end

// --- App delegate ---

@interface ContainersAppDelegate : NSObject <UIApplicationDelegate>
@property (nonatomic, strong) UIWindow *window;
@end

@implementation ContainersAppDelegate
- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
    self.window = [[UIWindow alloc] initWithFrame:[[UIScreen mainScreen] bounds]];
    GridViewController *grid = [[GridViewController alloc] init];
    UINavigationController *nav =
        [[UINavigationController alloc] initWithRootViewController:grid];
    self.window.rootViewController = nav;
    [self.window makeKeyAndVisible];
    return YES;
}
@end

int main(int argc, char *argv[]) {
    @autoreleasepool {
        return UIApplicationMain(argc, argv, nil,
                                 NSStringFromClass([ContainersAppDelegate class]));
    }
}
