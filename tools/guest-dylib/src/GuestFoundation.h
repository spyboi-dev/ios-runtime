// GuestFoundation: the P1 guest-dylib slice. These classes
// are implemented in guest code (GuestFoundation.m) and ship
// as a real arm64 Mach-O dylib in the guest system image at
// /System/Library/Frameworks/GuestFoundation.framework. The
// host loader binds app imports into the dylib and registers
// its classes from __objc_classlist; covered selectors run
// as guest IMPs and never reach host HLE routing.
#ifndef GUEST_FOUNDATION_H
#define GUEST_FOUNDATION_H

#include <objc/objc.h>

typedef long NSInteger;
typedef unsigned long NSUInteger;
typedef unsigned short unichar;

typedef struct _NSRange {
    NSUInteger location;
    NSUInteger length;
} NSRange;

#define NSNotFound ((NSUInteger)0x7fffffffffffffffL)

static inline NSRange NSMakeRange(NSUInteger location, NSUInteger length) {
    NSRange r = {location, length};
    return r;
}

@class NSString;

@interface NSObject {
    Class isa;
}
+ (id)alloc;
+ (Class)class;
+ (BOOL)respondsToSelector:(SEL)selector;
- (id)init;
- (Class)class;
- (Class)superclass;
- (id)self;
- (BOOL)isKindOfClass:(Class)aClass;
- (BOOL)isMemberOfClass:(Class)aClass;
- (BOOL)respondsToSelector:(SEL)selector;
- (id)retain;
- (void)release;
- (id)autorelease;
- (NSUInteger)retainCount;
- (id)copy;
- (id)copyWithZone:(void *)zone;
- (id)mutableCopy;
- (id)mutableCopyWithZone:(void *)zone;
- (BOOL)isEqual:(id)other;
- (NSUInteger)hash;
- (NSString *)description;
- (id)performSelector:(SEL)selector;
- (id)performSelector:(SEL)selector withObject:(id)object;
@end

// A concrete NSString. The object layout matches
// CFConstantString's tail (flags, cstr, len at offsets
// 8/16/24), so guest methods read constant-string receivers
// and guest-allocated instances through the same code path.
@class NSArray;
@class NSMutableArray;
@class NSDictionary;
@class NSMutableDictionary;

@interface NSString : NSObject
+ (NSString *)string;
+ (NSString *)stringWithUTF8String:(const char *)bytes;
+ (NSString *)stringWithString:(NSString *)string;
+ (NSString *)stringWithCharacters:(const unichar *)characters length:(NSUInteger)length;
+ (NSString *)stringWithFormat:(NSString *)format, ...;
- (id)initWithUTF8String:(const char *)bytes;
- (id)initWithString:(NSString *)string;
- (id)initWithCharacters:(const unichar *)characters length:(NSUInteger)length;
- (NSUInteger)length;
- (unichar)characterAtIndex:(NSUInteger)index;
- (void)getCharacters:(unichar *)buffer range:(NSRange)range;
- (const char *)UTF8String;
- (NSUInteger)lengthOfBytesUsingEncoding:(NSUInteger)encoding;
- (BOOL)isEqualToString:(NSString *)string;
- (NSString *)stringByAppendingString:(NSString *)string;
- (NSString *)stringByAppendingFormat:(NSString *)format, ...;
- (NSRange)rangeOfString:(NSString *)string;
- (BOOL)hasPrefix:(NSString *)string;
- (BOOL)hasSuffix:(NSString *)string;
- (BOOL)containsString:(NSString *)string;
- (NSString *)uppercaseString;
- (NSString *)lowercaseString;
- (NSString *)substringFromIndex:(NSUInteger)index;
- (NSString *)substringToIndex:(NSUInteger)index;
- (NSString *)substringWithRange:(NSRange)range;
- (NSString *)stringByReplacingOccurrencesOfString:(NSString *)target
                                        withString:(NSString *)replacement;
- (NSArray *)componentsSeparatedByString:(NSString *)separator;
- (NSInteger)intValue;
- (NSInteger)integerValue;
- (long long)longLongValue;
- (double)doubleValue;
- (float)floatValue;
- (BOOL)boolValue;
@end

@interface NSMutableString : NSString
+ (NSMutableString *)stringWithString:(NSString *)string;
+ (NSMutableString *)stringWithFormat:(NSString *)format, ...;
+ (NSMutableString *)stringWithCapacity:(NSUInteger)capacity;
- (id)initWithCapacity:(NSUInteger)capacity;
- (id)initWithString:(NSString *)string;
- (void)appendString:(NSString *)string;
- (void)appendFormat:(NSString *)format, ...;
- (void)setString:(NSString *)string;
- (void)replaceCharactersInRange:(NSRange)range withString:(NSString *)string;
- (void)insertString:(NSString *)string atIndex:(NSUInteger)index;
- (void)deleteCharactersInRange:(NSRange)range;
@end

@interface NSNumber : NSObject
+ (NSNumber *)numberWithInt:(int)value;
+ (NSNumber *)numberWithDouble:(double)value;
+ (NSNumber *)numberWithBool:(BOOL)value;
+ (NSNumber *)numberWithLong:(long)value;
+ (NSNumber *)numberWithInteger:(NSInteger)value;
+ (NSNumber *)numberWithUnsignedLong:(unsigned long)value;
+ (NSNumber *)numberWithLongLong:(long long)value;
+ (NSNumber *)numberWithFloat:(float)value;
+ (NSNumber *)numberWithUnsignedInteger:(NSUInteger)value;
- (NSInteger)intValue;
- (NSUInteger)unsignedIntegerValue;
- (NSInteger)integerValue;
- (long)longValue;
- (unsigned long)unsignedLongValue;
- (long long)longLongValue;
- (double)doubleValue;
- (float)floatValue;
- (BOOL)boolValue;
- (NSString *)stringValue;
- (BOOL)isEqualToNumber:(NSNumber *)number;
- (NSInteger)compare:(NSNumber *)number;
@end

@interface NSArray : NSObject
+ (NSArray *)array;
+ (NSArray *)arrayWithObject:(id)object;
+ (NSArray *)arrayWithObjects:(const id *)objects count:(NSUInteger)count;
+ (NSArray *)arrayWithObjects:(id)firstObject, ...;
+ (NSArray *)arrayWithArray:(NSArray *)array;
- (id)initWithObjects:(const id *)objects count:(NSUInteger)count;
- (id)initWithArray:(NSArray *)array;
- (NSUInteger)count;
- (id)objectAtIndex:(NSUInteger)index;
- (id)objectAtIndexedSubscript:(NSUInteger)index;
- (id)firstObject;
- (id)lastObject;
- (NSUInteger)indexOfObject:(id)object;
- (BOOL)containsObject:(id)object;
- (BOOL)isEqualToArray:(NSArray *)array;
- (NSArray *)subarrayWithRange:(NSRange)range;
- (NSString *)componentsJoinedByString:(NSString *)separator;
- (NSArray *)arrayByAddingObject:(id)object;
@end

@interface NSMutableArray : NSArray
+ (NSMutableArray *)array;
+ (NSMutableArray *)arrayWithArray:(NSArray *)array;
+ (NSMutableArray *)arrayWithCapacity:(NSUInteger)capacity;
- (id)initWithCapacity:(NSUInteger)capacity;
- (void)addObject:(id)object;
- (void)insertObject:(id)object atIndex:(NSUInteger)index;
- (void)removeObjectAtIndex:(NSUInteger)index;
- (void)removeLastObject;
- (void)removeAllObjects;
- (void)removeObject:(id)object;
- (void)replaceObjectAtIndex:(NSUInteger)index withObject:(id)object;
- (void)setObject:(id)object atIndexedSubscript:(NSUInteger)index;
- (void)addObjectsFromArray:(NSArray *)array;
@end

@interface NSDictionary : NSObject
+ (NSDictionary *)dictionary;
+ (NSDictionary *)dictionaryWithObject:(id)object forKey:(id)key;
+ (NSDictionary *)dictionaryWithObjects:(const id *)objects
                                forKeys:(const id *)keys
                                  count:(NSUInteger)count;
+ (NSDictionary *)dictionaryWithObjectsAndKeys:(id)firstObject, ...;
- (id)initWithObjects:(const id *)objects
              forKeys:(const id *)keys
                count:(NSUInteger)count;
- (NSUInteger)count;
- (id)objectForKey:(id)key;
- (id)objectForKeyedSubscript:(id)key;
- (NSArray *)allKeys;
- (NSArray *)allValues;
- (BOOL)isEqualToDictionary:(NSDictionary *)dictionary;
@end

@interface NSMutableDictionary : NSDictionary
+ (NSMutableDictionary *)dictionary;
+ (NSMutableDictionary *)dictionaryWithCapacity:(NSUInteger)capacity;
- (void)setObject:(id)object forKey:(id)key;
- (void)removeObjectForKey:(id)key;
- (void)setObject:(id)object forKeyedSubscript:(id)key;
- (void)addEntriesFromDictionary:(NSDictionary *)dictionary;
@end

@interface NSUUID : NSObject
+ (NSUUID *)UUID;
- (id)initWithUUIDString:(NSString *)string;
- (NSString *)UUIDString;
@end

@interface NSNull : NSObject
+ (NSNull *)null;
@end

@interface NSIndexPath : NSObject
+ (NSIndexPath *)indexPathWithIndex:(NSUInteger)index;
+ (NSIndexPath *)indexPathWithIndexes:(const NSUInteger *)indexes
                               length:(NSUInteger)length;
+ (NSIndexPath *)indexPathForRow:(NSInteger)row inSection:(NSInteger)section;
+ (NSIndexPath *)indexPathForItem:(NSInteger)item inSection:(NSInteger)section;
- (id)initWithIndexes:(const NSUInteger *)indexes length:(NSUInteger)length;
- (NSUInteger)length;
- (NSUInteger)indexAtPosition:(NSUInteger)position;
- (NSInteger)section;
- (NSInteger)row;
- (NSInteger)item;
- (NSIndexPath *)indexPathByAddingIndex:(NSUInteger)index;
- (NSIndexPath *)indexPathByRemovingLastIndex;
- (NSInteger)compare:(NSIndexPath *)other;
- (BOOL)isEqual:(id)object;
- (NSUInteger)hash;
@end

@interface NSValue : NSObject
+ (NSValue *)valueWithBytes:(const void *)value objCType:(const char *)type;
- (void)getValue:(void *)value;
- (const char *)objCType;
@end

@interface GuestFoundationInfo : NSObject
+ (NSInteger)version;
+ (BOOL)initializerRan;
+ (NSUInteger)arenaUsed;
@end

// C entry points exported by the dylib: direct guest-to-guest
// calls through the dyld bind, no message dispatch at all.
NSInteger guest_foundation_version(void);
NSUInteger guest_string_checksum(const char *bytes);

// ---- NSXPC slice ----
//
// NSXPCConnection/NSXPCListener over the host XPC bridge
// (IOSGuestXPCBridge, host index 668). The service runs in
// a helper process; proxy messages cross a Mach-shaped
// channel and the reply returns as the message result (or
// invokes the trailing reply block). Slice limits: integer
// arguments, integer/string results, synchronous reply.

long IOSGuestXPCBridge(long op, long a1, long a2, long a3, long a4,
                       long a5, long a6, long a7, long a8);

@class NSXPCInterface;

@interface IOSXPCProxy : NSObject {
    long _conn;
}
- (id)initWithConnection:(long)conn;
@end

@interface NSXPCInterface : NSObject {
    void *_protocol;
}
+ (NSXPCInterface *)interfaceWithProtocol:(void *)protocol;
@end

@interface NSXPCConnection : NSObject {
    NSString *_serviceName;
    long _conn;
    NSXPCInterface *_remoteInterface;
    id _exportedObject;
    NSXPCInterface *_exportedInterface;
    IOSXPCProxy *_proxy;
}
- (id)initWithServiceName:(NSString *)serviceName;
- (void)setRemoteObjectInterface:(NSXPCInterface *)interface;
- (void)setExportedObject:(id)object;
- (void)setExportedInterface:(NSXPCInterface *)interface;
- (void)resume;
- (void)invalidate;
- (id)remoteObjectProxyWithErrorHandler:(void (^)(id error))handler;
- (id)synchronousRemoteObjectProxyWithErrorHandler:(void (^)(id error))handler;
// Runtime extension: spawn the service helper now so its
// launch overlaps the caller's remaining startup work.
+ (void)prewarmServiceNamed:(NSString *)serviceName;
// Runtime extension: this process's pid (service evidence).
+ (long)processIdentifier;
@end

@interface NSXPCListener : NSObject {
    NSString *_serviceName;
    id _exportedObject;
    NSXPCInterface *_exportedInterface;
}
- (id)initWithMachServiceName:(NSString *)serviceName;
- (void)setExportedObject:(id)object;
- (void)setExportedInterface:(NSXPCInterface *)interface;
// Blocks serving requests until the channel closes.
- (void)resume;
@end

#endif
