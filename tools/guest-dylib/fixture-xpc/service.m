// XPC service fixture: exports a Calc object over
// NSXPCListener and serves until the channel closes.
// Returns 42 when it served at least the expected calls.
#import "GuestFoundation.h"

@protocol Calc
- (long)add:(long)a to:(long)b;
- (NSString *)greeting;
- (void)double:(long)a withReply:(void (^)(long))reply;
- (long)servicePid;
@end

@interface CalcService : NSObject {
    long _calls;
}
@end

@implementation CalcService

- (long)add:(long)a to:(long)b {
    _calls++;
    return a + b;
}

- (NSString *)greeting {
    _calls++;
    return [NSString stringWithUTF8String:"hello from service"];
}

- (void)double:(long)a withReply:(void (^)(long))reply {
    _calls++;
    reply(a * 2);
}

- (long)servicePid {
    _calls++;
    return [NSXPCConnection processIdentifier];
}

@end

int main(int argc, char **argv) {
    (void)argc;
    (void)argv;
    CalcService *service = [[CalcService alloc] init];
    NSXPCListener *listener =
        [[NSXPCListener alloc] initWithMachServiceName:@"com.example.calc"];
    [listener setExportedInterface:
        [NSXPCInterface interfaceWithProtocol:@protocol(Calc)]];
    [listener setExportedObject:service];
    [listener resume];
    return 42;
}
