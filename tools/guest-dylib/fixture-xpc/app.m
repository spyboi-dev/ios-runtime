// XPC app fixture: prewarms the Calc service, does local
// work while it launches, then round-trips calls through
// the synchronous proxy. Returns 42 only when every check
// agrees; each failed check returns 10 + its index.
#import "GuestFoundation.h"

@protocol Calc
- (long)add:(long)a to:(long)b;
- (NSString *)greeting;
- (void)double:(long)a withReply:(void (^)(long))reply;
- (long)servicePid;
@end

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

    // Prewarm: the service helper launches now, in
    // parallel with the local work below.
    [NSXPCConnection prewarmServiceNamed:@"com.example.calc"];

    long checksum = 0;
    for (long i = 0; i < 1000; i++) {
        checksum += i;
    }
    CHECK(checksum == 499500);

    NSXPCConnection *connection =
        [[NSXPCConnection alloc] initWithServiceName:@"com.example.calc"];
    [connection setRemoteObjectInterface:
        [NSXPCInterface interfaceWithProtocol:@protocol(Calc)]];
    [connection resume];
    id<Calc> calc = [connection synchronousRemoteObjectProxyWithErrorHandler:^(id error) {
        (void)error;
    }];
    CHECK(calc != nil);

    CHECK([calc add:20 to:22] == 42);
    CHECK([calc add:100 to:23] == 123);
    CHECK([calc add:-5 to:5] == 0);

    // Latency loop: 50 round trips, all verified.
    long sum = 0;
    for (long i = 0; i < 50; i++) {
        sum += [calc add:i to:1];
    }
    CHECK(sum == 1275);

    NSString *greeting = [calc greeting];
    CHECK([greeting isEqualToString:@"hello from service"]);

    __block long doubled = 0;
    [calc double:21 withReply:^(long value) {
        doubled = value;
    }];
    CHECK(doubled == 42);

    // The service runs in its own process.
    long service_pid = [calc servicePid];
    long own_pid = [NSXPCConnection processIdentifier];
    CHECK(service_pid > 0);
    CHECK(service_pid != own_pid);

    [connection invalidate];
    return 42;
}
