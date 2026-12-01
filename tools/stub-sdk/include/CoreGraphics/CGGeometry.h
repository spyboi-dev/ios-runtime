// CoreGraphics geometry types only. No drawing functions are
// declared: the runtime's CGContext lives in Rust, not in guest code.
#ifndef IOS_RUNTIME_CGGEOMETRY_H
#define IOS_RUNTIME_CGGEOMETRY_H

typedef double CGFloat;

typedef struct CGPoint {
    CGFloat x;
    CGFloat y;
} CGPoint;

typedef struct CGSize {
    CGFloat width;
    CGFloat height;
} CGSize;

typedef struct CGRect {
    CGPoint origin;
    CGSize size;
} CGRect;

typedef struct CGColor *CGColorRef;

#endif
