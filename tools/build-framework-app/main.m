#import <Foundation/Foundation.h>
#import "TKAnswer.h"

/* Returns 42 only when the shipped TestKit framework is
 * loaded, bound, registered, and executing: +answer must
 * compute 42 through TestKit2, the instance method must
 * double it, and the framework initializer must have run.
 * Any break in the chain returns 7. */
int main(int argc, char **argv) {
    (void)argc;
    (void)argv;
    int answer = [TKAnswer answer];
    TKAnswer *obj = [[TKAnswer alloc] init];
    int doubled = [obj doubledAnswer];
    int initialized = [TKAnswer initializerRan];
    if (answer == 42 && doubled == 84 && initialized == 1) {
        return 42;
    }
    return 7;
}
