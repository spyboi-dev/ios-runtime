// Minimal Objective-C runtime types for the stub SDK. The runtime
// provides objc_msgSend to guest code through the guest-to-HLE
// bridge: the stub resolves the selector in the ObjC registry and
// dispatches to the Rust HLE implementation.
#ifndef IOS_RUNTIME_OBJC_H
#define IOS_RUNTIME_OBJC_H

typedef struct objc_object *id;
typedef struct objc_selector *SEL;
typedef struct objc_class *Class;
typedef signed char BOOL;

#define nil ((id)0)
#define Nil ((Class)0)
#define YES ((BOOL)1)
#define NO ((BOOL)0)

id objc_msgSend(id self, SEL op, ...);

#endif
