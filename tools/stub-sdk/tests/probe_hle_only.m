// Probe: code written to the stub SDK surface only. Every message
// send here names a selector the runtime executes. This file must
// compile with -fsyntax-only against tools/stub-sdk/include.
// It is original code written for this probe, not app code.
#import <Foundation/Foundation.h>
#import <UIKit/UIKit.h>

int probe_foundation(NSString *s, NSArray *a, NSMutableArray *m,
                     NSDictionary *d, NSNumber *n, NSDate *date,
                     NSURL *url) {
    NSUInteger len = [s length];
    BOOL eq = [s isEqualToString:@"x"];
    NSString *joined = [s stringByAppendingString:@"y"];
    const char *c = [s UTF8String];
    NSInteger iv = [n intValue];
    double dv = [n doubleValue];
    BOOL bv = [n boolValue];
    NSUInteger count = [a count];
    id obj = [a objectAtIndex:0];
    BOOL contains = [a containsObject:obj];
    [m addObject:obj];
    [m removeObjectAtIndex:0];
    NSUInteger dc = [d count];
    id val = [d objectForKey:@"k"];
    [d setObject:obj forKey:@"k"];
    double t = [date timeIntervalSince1970];
    NSString *abs = [url absoluteString];
    NSString *host = [url host];
    NSString *path = [url path];
    NSString *scheme = [url scheme];
    (void)eq;
    (void)joined;
    (void)c;
    (void)dv;
    (void)bv;
    (void)contains;
    (void)val;
    (void)t;
    (void)abs;
    (void)host;
    (void)path;
    (void)scheme;
    return (int)(len + count + dc + iv);
}

@interface ProbeController : UIViewController
- (void)refresh:(UILabel *)label inView:(UIView *)view;
@end

@implementation ProbeController
- (void)refresh:(UILabel *)label inView:(UIView *)view {
    [label setText:@"42"];
    [view addSubview:label];
    [view setHidden:NO];
    [view setAlpha:1.0f];
}
- (void)pressButton:(UIButton *)button reloadTable:(UITableView *)table {
    [button press];
    [table reloadData];
}
@end
