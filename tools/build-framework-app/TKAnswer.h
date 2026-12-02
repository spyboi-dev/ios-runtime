#import <Foundation/Foundation.h>

/// The class the fixture app imports from the shipped
/// TestKit framework. `+answer` computes 42 through a C
/// function in TestKit that calls into TestKit2, so a
/// correct result proves the whole shipped-image chain:
/// discovery, load order, cross-framework binding, guest
/// class registration, and guest IMP execution.
@interface TKAnswer : NSObject
+ (int)answer;
+ (int)initializerRan;
- (int)doubledAnswer;
@end

int testkit_answer(void);
