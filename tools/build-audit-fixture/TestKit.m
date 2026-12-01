#import "TestKit.h"

int testkit_answer(void) {
    return 42;
}

@implementation TestKitGreeter
- (NSString *)greeting {
    return @"hello from TestKit";
}
@end
