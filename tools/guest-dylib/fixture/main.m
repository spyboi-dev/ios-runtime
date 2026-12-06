// GuestFoundation fixture: every check runs through the
// guest dylib's classes (or its C entry points). Returns 42
// only when all guest computations agree with values computed
// independently here; each failed check returns 10 + its
// index so a probe failure names the broken behavior.
#import "GuestFoundation.h"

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

    // The system image's initializer ran before main.
    CHECK([GuestFoundationInfo initializerRan]);
    CHECK([GuestFoundationInfo version] == 102);
    CHECK(guest_foundation_version() == 102);

    NSString *hello = [NSString stringWithUTF8String:"hello"];
    CHECK(hello != (NSString *)0);
    CHECK([hello length] == 5);
    CHECK([hello characterAtIndex:1] == 'e');
    CHECK([hello characterAtIndex:4] == 'o');

    NSString *world = [hello stringByAppendingString:@" world"];
    CHECK([world length] == 11);
    CHECK([world isEqualToString:@"hello world"]);
    CHECK(![world isEqualToString:@"hello worle"]);
    CHECK([world hasPrefix:@"hell"]);
    CHECK([world hasSuffix:@"rld"]);
    CHECK(![world hasPrefix:@"wor"]);

    NSRange range = [world rangeOfString:@"wor"];
    CHECK(range.location == 6 && range.length == 3);
    NSRange missing = [world rangeOfString:@"xyz"];
    CHECK(missing.location == NSNotFound && missing.length == 0);

    CHECK([[world uppercaseString] isEqualToString:@"HELLO WORLD"]);
    CHECK([[@"AbC" lowercaseString] isEqualToString:@"abc"]);
    CHECK([[world substringFromIndex:6] isEqualToString:@"world"]);
    CHECK([[world substringToIndex:5] isEqualToString:@"hello"]);
    CHECK([[world substringWithRange:NSMakeRange(1, 3)] isEqualToString:@"ell"]);

    // Constant-string receivers take the same guest path.
    CHECK([@"42" intValue] == 42);
    CHECK([@"-7x" intValue] == -7);
    CHECK([@"  3.5" doubleValue] > 3.49 && [@"  3.5" doubleValue] < 3.51);
    CHECK([@"abc" intValue] == 0);

    // UTF8String round-trips through the guest buffer.
    const char *utf8 = [world UTF8String];
    CHECK(utf8[0] == 'h' && utf8[10] == 'd' && utf8[11] == 0);
    CHECK(guest_string_checksum(utf8) == guest_string_checksum("hello world"));
    CHECK(guest_string_checksum(utf8) != guest_string_checksum("hello worle"));

    NSNumber *n = [NSNumber numberWithInt:21];
    CHECK([n intValue] * 2 == 42);
    CHECK([[n stringValue] isEqualToString:@"21"]);
    CHECK([n isEqualToNumber:[NSNumber numberWithInt:21]]);
    CHECK(![n isEqualToNumber:[NSNumber numberWithInt:22]]);
    CHECK([n compare:[NSNumber numberWithInt:22]] == -1);
    CHECK([n compare:[NSNumber numberWithInt:20]] == 1);
    CHECK([n compare:[NSNumber numberWithInt:21]] == 0);
    NSNumber *d = [NSNumber numberWithDouble:2.5];
    CHECK([d doubleValue] > 2.49 && [d doubleValue] < 2.51);
    CHECK([[d stringValue] isEqualToString:@"2.5"]);
    CHECK([d boolValue]);
    CHECK(![[NSNumber numberWithInt:0] boolValue]);

    NSMutableString *ms = [NSMutableString stringWithString:@"ab"];
    [ms appendString:@"cd"];
    [ms appendString:@"ef"];
    CHECK([ms length] == 6);
    CHECK([ms isEqualToString:@"abcdef"]);
    [ms setString:@"z"];
    CHECK([ms length] == 1 && [ms characterAtIndex:0] == 'z');

    // A loop of guest appends: length and unit sum must agree
    // with the independently computed expectation.
    NSMutableString *loop = [NSMutableString stringWithString:@""];
    for (int i = 0; i < 10; i++) {
        [loop appendString:@"x"];
    }
    NSUInteger sum = 0;
    for (NSUInteger i = 0; i < [loop length]; i++) {
        sum += [loop characterAtIndex:i];
    }
    CHECK([loop length] == 10);
    CHECK(sum == 1200);

    // The arena recorded real allocations.
    CHECK([GuestFoundationInfo arenaUsed] > 0);

    return 42;
}
