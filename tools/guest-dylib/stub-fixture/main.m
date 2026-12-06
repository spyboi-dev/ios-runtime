// Survey-stub fixture: calls PushKit stub selectors and
// verifies the guest-side census recorded exactly those
// hits. Returns 42 only when the stub dylib's hit table
// agrees; each failed check returns 10 + its index.
#include <objc/objc.h>

typedef unsigned long NSUInteger;

@interface NSObject {
    Class isa;
}
+ (id)alloc;
- (id)init;
@end

@interface PKPushRegistry : NSObject
- (id)delegate;
- (id)desiredPushTypes;
- (id)pushTokenForType:(id)type;
- (void)setDelegate:(id)delegate;
- (void)setDesiredPushTypes:(id)types;
@end

@interface PKPushPayload : NSObject
- (id)dictionaryPayload;
- (id)type;
@end

NSUInteger guest_survey_total(void);
NSUInteger guest_survey_distinct(void);
NSUInteger guest_survey_hits_for(const char *key);

static int check_index = 0;

#define CHECK(cond)            \
    do {                       \
        check_index++;         \
        if (!(cond)) {         \
            return 10 + check_index; \
        }                      \
    } while (0)

int main(int argc, char **argv) {
    (void)argc;
    (void)argv;

    CHECK(guest_survey_total() == 0);

    PKPushRegistry *registry = [PKPushRegistry alloc];
    CHECK(registry != (PKPushRegistry *)0);
    [registry setDelegate:(id)0];
    id types = [registry desiredPushTypes];
    CHECK(types == (id)0);
    id token = [registry pushTokenForType:(id)0];
    CHECK(token == (id)0);
    [registry desiredPushTypes];

    PKPushPayload *payload = [PKPushPayload alloc];
    CHECK(payload != (PKPushPayload *)0);
    [payload type];
    [payload dictionaryPayload];

    // Six stub calls: setDelegate:, desiredPushTypes (x2),
    // pushTokenForType:, type, dictionaryPayload.
    CHECK(guest_survey_total() == 6);
    CHECK(guest_survey_distinct() == 5);
    CHECK(guest_survey_hits_for("PKPushRegistry:desiredPushTypes") == 2);
    CHECK(guest_survey_hits_for("PKPushRegistry:setDelegate:") == 1);
    CHECK(guest_survey_hits_for("PKPushRegistry:pushTokenForType:") == 1);
    CHECK(guest_survey_hits_for("PKPushPayload:type") == 1);
    CHECK(guest_survey_hits_for("PKPushPayload:dictionaryPayload") == 1);
    CHECK(guest_survey_hits_for("PKPushRegistry:delegate") == 0);
    CHECK(guest_survey_hits_for("Nope:nope") == 0);

    return 42;
}
