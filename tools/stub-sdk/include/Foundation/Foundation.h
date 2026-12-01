// Foundation headers for the iOS Runtime HLE. Every method declared
// here is a selector the runtime executes through its host-side
// dispatch.
#ifndef IOS_RUNTIME_FOUNDATION_H
#define IOS_RUNTIME_FOUNDATION_H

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

@protocol NSObject
- (BOOL)isEqual:(id)object;
- (NSUInteger)hash;
- (Class)class;
- (id)self;
- (BOOL)isKindOfClass:(Class)aClass;
- (BOOL)respondsToSelector:(SEL)aSelector;
@end

@interface NSObject <NSObject>
+ (id)alloc;
+ (Class)class;
- (id)init;
- (Class)class;
@end

@interface NSString : NSObject
+ (NSString *)stringWithFormat:(NSString *)format, ...;
- (NSUInteger)length;
- (BOOL)isEqualToString:(NSString *)string;
- (NSString *)stringByAppendingString:(NSString *)string;
- (const char *)UTF8String;
- (NSRange)rangeOfString:(NSString *)string;
- (unichar)characterAtIndex:(NSUInteger)index;
@end

NSString *NSStringFromClass(Class aClass);

@interface NSMutableString : NSString
+ (NSMutableString *)stringWithString:(NSString *)string;
+ (NSMutableString *)stringWithFormat:(NSString *)format, ...;
- (double)doubleValue;
- (void)appendFormat:(NSString *)format, ...;
- (void)appendString:(NSString *)string;
- (void)setString:(NSString *)string;
- (void)replaceCharactersInRange:(NSRange)range withString:(NSString *)string;
@end

@interface NSNumber : NSObject
+ (NSNumber *)numberWithDouble:(double)value;
- (NSInteger)intValue;
- (double)doubleValue;
- (BOOL)boolValue;
@end

@interface NSArray : NSObject
- (NSUInteger)count;
- (id)objectAtIndex:(NSUInteger)index;
- (BOOL)containsObject:(id)object;
@end

@interface NSMutableArray : NSArray
- (void)addObject:(id)object;
- (void)removeObjectAtIndex:(NSUInteger)index;
@end

@interface NSDictionary : NSObject
- (NSUInteger)count;
- (id)objectForKey:(id)key;
- (void)setObject:(id)value forKey:(id)key;
@end

@interface NSDate : NSObject
- (double)timeIntervalSince1970;
@end

@interface NSURL : NSObject
- (NSString *)absoluteString;
- (NSString *)host;
- (NSString *)path;
- (NSString *)scheme;
@end

#endif
