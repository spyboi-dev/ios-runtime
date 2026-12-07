// P4 sample: PhotoGrid. Collection view of generated PNG
// assets from the bundle; tap opens a detail screen.
#import "GuestUIKit.h"

@class UIApplication;
NSString *NSStringFromClass(Class aClass);

static NSInteger g_failures = 0;
static void check(BOOL condition) { if (!condition) g_failures++; }

@interface PhotoDetailViewController : UIViewController {
    NSInteger _index;
}
- (id)initWithIndex:(NSInteger)index;
@end

@implementation PhotoDetailViewController
- (id)initWithIndex:(NSInteger)index {
    self = [super init];
    if (self) _index = index;
    return self;
}
- (void)viewDidLoad {
    [super viewDidLoad];
    UIView *view = [self view];
    [view setBackgroundColor:[UIColor whiteColor]];
    [self setTitle:[NSString stringWithFormat:@"Photo %ld", (long)_index]];

    UIImage *image = [UIImage imageNamed:
        [NSString stringWithFormat:@"photo%ld.png", (long)_index]];
    check(image != nil);
    UIImageView *imageView = [[UIImageView alloc] initWithImage:image];
    [imageView setFrame:CGRectMake(45, 150, 300, 300)];
    [view addSubview:imageView];

    UILabel *label = [[UILabel alloc] initWithFrame:CGRectMake(20, 470, 350, 40)];
    [label setText:[NSString stringWithFormat:@"Photo %ld", (long)_index]];
    [label setFont:[UIFont boldSystemFontOfSize:24]];
    [label setTextAlignment:NSTextAlignmentCenter];
    [view addSubview:label];
}
@end

@interface PhotoCell : UICollectionViewCell {
    UIImageView *_imageView;
}
- (void)setPhoto:(UIImage *)image;
@end

@implementation PhotoCell
- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (self) {
        _imageView = [[UIImageView alloc] initWithFrame:CGRectMake(0, 0, 110, 110)];
        [[self contentView] addSubview:_imageView];
    }
    return self;
}
- (void)setPhoto:(UIImage *)image {
    [_imageView setImage:image];
}
@end

@interface PhotoGridViewController : UIViewController <UICollectionViewDataSource, UICollectionViewDelegate> {
    UICollectionView *_collection;
}
@end

@implementation PhotoGridViewController
- (void)viewDidLoad {
    [super viewDidLoad];
    UIView *view = [self view];
    [view setBackgroundColor:[UIColor whiteColor]];
    [self setTitle:@"Photos"];

    UICollectionViewFlowLayout *layout = [[UICollectionViewFlowLayout alloc] init];
    [layout setItemSize:CGSizeMake(110, 110)];
    [layout setMinimumInteritemSpacing:10];
    [layout setMinimumLineSpacing:10];
    [layout setSectionInset:UIEdgeInsetsMake(10, 10, 10, 10)];

    _collection = [[UICollectionView alloc] initWithFrame:CGRectMake(0, 100, 390, 500)
                                     collectionViewLayout:layout];
    [_collection setBackgroundColor:[UIColor whiteColor]];
    [_collection setDataSource:self];
    [_collection setDelegate:self];
    [_collection registerClass:[PhotoCell class] forCellWithReuseIdentifier:@"photo"];
    [view addSubview:_collection];
    [_collection reloadData];

    check([UIImage imageNamed:@"photo0.png"] != nil);
}
- (NSInteger)numberOfSectionsInCollectionView:(UICollectionView *)collectionView {
    return 1;
}
- (NSInteger)collectionView:(UICollectionView *)collectionView
     numberOfItemsInSection:(NSInteger)section {
    return 6;
}
- (UICollectionViewCell *)collectionView:(UICollectionView *)collectionView
                  cellForItemAtIndexPath:(NSIndexPath *)indexPath {
    PhotoCell *cell = [collectionView
        dequeueReusableCellWithReuseIdentifier:@"photo" forIndexPath:indexPath];
    [cell setPhoto:[UIImage imageNamed:
        [NSString stringWithFormat:@"photo%ld.png", (long)[indexPath item]]]];
    return cell;
}
- (void)collectionView:(UICollectionView *)collectionView
    didSelectItemAtIndexPath:(NSIndexPath *)indexPath {
    PhotoDetailViewController *detail = [[PhotoDetailViewController alloc]
        initWithIndex:[indexPath item]];
    [[self navigationController] pushViewController:detail animated:YES];
}
@end

@interface PhotoGridAppDelegate : NSObject {
    UIWindow *_window;
    UINavigationController *_nav;
}
- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions;
@end

@implementation PhotoGridAppDelegate
- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
    _window = [[UIWindow alloc] initWithFrame:[[UIScreen mainScreen] bounds]];
    PhotoGridViewController *grid = [[PhotoGridViewController alloc] init];
    _nav = [[UINavigationController alloc] initWithRootViewController:grid];
    [_window setRootViewController:_nav];
    [_window makeKeyAndVisible];
    check([_window isKeyWindow]);
    return YES;
}
@end

int main(int argc, char **argv) {
    @autoreleasepool {
        UIApplicationMain(argc, argv, nil,
                          NSStringFromClass([PhotoGridAppDelegate class]));
    }
    return g_failures == 0 ? 42 : 7;
}
