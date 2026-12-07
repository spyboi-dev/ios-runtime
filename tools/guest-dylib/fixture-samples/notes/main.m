// P4 sample: Notes. Table of notes + text view editor;
// Save persists the note list to NSUserDefaults, relaunch
// restores it.
#import "GuestUIKit.h"

@class UIApplication;
NSString *NSStringFromClass(Class aClass);

@interface NSUserDefaults : NSObject
+ (NSUserDefaults *)standardUserDefaults;
- (id)objectForKey:(NSString *)key;
- (void)setObject:(id)object forKey:(NSString *)key;
- (BOOL)synchronize;
@end

static NSInteger g_failures = 0;
static void check(BOOL condition) { if (!condition) g_failures++; }

@interface NotesViewController : UIViewController <UITableViewDataSource, UITableViewDelegate> {
    UITableView *_table;
    UITextView *_editor;
    UILabel *_savedLabel;
    NSMutableArray *_notes;
}
- (void)save:(UIButton *)sender;
@end

@implementation NotesViewController
- (void)viewDidLoad {
    [super viewDidLoad];
    UIView *view = [self view];
    [view setBackgroundColor:[UIColor whiteColor]];

    UILabel *title = [[UILabel alloc] initWithFrame:CGRectMake(20, 60, 350, 40)];
    [title setText:@"Notes"];
    [title setFont:[UIFont boldSystemFontOfSize:28]];
    [title setTextAlignment:NSTextAlignmentCenter];
    [view addSubview:title];

    _notes = [[NSMutableArray alloc] init];
    id saved = [[NSUserDefaults standardUserDefaults] objectForKey:@"notes"];
    if ([saved isKindOfClass:[NSArray class]]) {
        NSInteger i;
        for (i = 0; i < [saved count]; i++) {
            [_notes addObject:[saved objectAtIndex:i]];
        }
    }
    if ([_notes count] == 0) {
        [_notes addObject:@"Welcome"];
    }

    _table = [[UITableView alloc] initWithFrame:CGRectMake(0, 110, 390, 220)
                                          style:UITableViewStylePlain];
    [_table setDataSource:self];
    [_table setDelegate:self];
    [view addSubview:_table];

    _editor = [[UITextView alloc] initWithFrame:CGRectMake(20, 350, 350, 90)];
    [_editor setFont:[UIFont systemFontOfSize:18]];
    [_editor setBackgroundColor:[UIColor colorWithRed:0.95 green:0.95 blue:0.95 alpha:1.0]];
    if ([_notes count] > 0) {
        [_editor setText:[_notes objectAtIndex:[_notes count] - 1]];
    }
    [view addSubview:_editor];

    UIButton *save = [UIButton buttonWithType:UIButtonTypeSystem];
    [save setFrame:CGRectMake(95, 460, 200, 50)];
    [save setTitle:@"Save" forState:UIControlStateNormal];
    [save setTitleColor:[UIColor whiteColor] forState:UIControlStateNormal];
    [save setBackgroundColor:[UIColor systemBlueColor]];
    [save addTarget:self action:@selector(save:)
        forControlEvents:UIControlEventTouchUpInside];
    [view addSubview:save];

    _savedLabel = [[UILabel alloc] initWithFrame:CGRectMake(20, 530, 350, 30)];
    [_savedLabel setText:[NSString stringWithFormat:@"Saved: %@",
        [_notes objectAtIndex:[_notes count] - 1]]];
    [_savedLabel setFont:[UIFont systemFontOfSize:16]];
    [_savedLabel setTextAlignment:NSTextAlignmentCenter];
    [view addSubview:_savedLabel];

    check([_notes count] >= 1);
    check(_table != nil);
}
- (void)save:(UIButton *)sender {
    NSString *text = [_editor text];
    if ([text length] == 0) return;
    [_notes addObject:text];
    [[NSUserDefaults standardUserDefaults] setObject:_notes forKey:@"notes"];
    [[NSUserDefaults standardUserDefaults] synchronize];
    [_table reloadData];
    [_savedLabel setText:[NSString stringWithFormat:@"Saved: %@", text]];
}
- (NSInteger)tableView:(UITableView *)tableView numberOfRowsInSection:(NSInteger)section {
    return [_notes count];
}
- (UITableViewCell *)tableView:(UITableView *)tableView
         cellForRowAtIndexPath:(NSIndexPath *)indexPath {
    UITableViewCell *cell = [tableView dequeueReusableCellWithIdentifier:@"note"];
    if (!cell) {
        cell = [[UITableViewCell alloc] initWithStyle:UITableViewCellStyleDefault
                                      reuseIdentifier:@"note"];
    }
    [[cell textLabel] setText:[_notes objectAtIndex:[indexPath row]]];
    return cell;
}
- (void)tableView:(UITableView *)tableView didSelectRowAtIndexPath:(NSIndexPath *)indexPath {
    [_editor setText:[_notes objectAtIndex:[indexPath row]]];
}
@end

@interface NotesAppDelegate : NSObject {
    UIWindow *_window;
    NotesViewController *_root;
}
- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions;
@end

@implementation NotesAppDelegate
- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
    _window = [[UIWindow alloc] initWithFrame:[[UIScreen mainScreen] bounds]];
    _root = [[NotesViewController alloc] init];
    [_window setRootViewController:_root];
    [_window makeKeyAndVisible];
    check([_window isKeyWindow]);
    return YES;
}
@end

int main(int argc, char **argv) {
    @autoreleasepool {
        UIApplicationMain(argc, argv, nil,
                          NSStringFromClass([NotesAppDelegate class]));
    }
    return g_failures == 0 ? 42 : 7;
}
