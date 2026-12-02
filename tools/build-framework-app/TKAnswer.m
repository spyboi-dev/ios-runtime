#import "TKAnswer.h"

int testkit2_value(void);

static int tk_initialized = 0;

__attribute__((constructor))
static void tk_initialize(void) {
    tk_initialized = 1;
}

int testkit_answer(void) {
    return testkit2_value() + 2;
}

@implementation TKAnswer

+ (int)answer {
    return testkit_answer();
}

+ (int)initializerRan {
    return tk_initialized;
}

- (int)doubledAnswer {
    return [TKAnswer answer] * 2;
}

@end
