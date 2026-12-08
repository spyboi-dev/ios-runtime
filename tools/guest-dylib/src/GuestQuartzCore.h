// GuestQuartzCore: the guest QuartzCore dylib. CALayer
// and friends implemented in guest code, shipping as a
// real arm64 Mach-O dylib in the guest system image at
// /System/Library/Frameworks/QuartzCore.framework, so
// UIView.layer vends a real guest layer and covered
// selectors run as guest IMPs.
//
// State lives in the guest objects. Presentation stays
// host-side: every mutation calls an IOSGuestLayer*
// bridge function that applies the same change to the
// host CALayer in the mirror tree, so host rendering
// reflects corner-radius clipping, borders, gradients,
// shapes, text, opacity, and sublayer order.
#ifndef GUEST_QUARTZCORE_H
#define GUEST_QUARTZCORE_H

#import "GuestUIKit.h"

typedef struct CGImage *CGImageRef;
typedef struct CGPath *CGPathRef;
typedef struct CGMutablePath *CGMutablePathRef;
typedef struct CGContext *CGContextRef;
typedef struct CGColorSpace *CGColorSpaceRef;
typedef double CFTimeInterval;

@class CAValueFunction;

// --- CATransform3D -------------------------------------------

typedef struct CATransform3D {
    CGFloat m11, m12, m13, m14;
    CGFloat m21, m22, m23, m24;
    CGFloat m31, m32, m33, m34;
    CGFloat m41, m42, m43, m44;
} CATransform3D;

#define CATransform3DIdentity \
    (CATransform3D){1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1}

CATransform3D CATransform3DMakeTranslation(CGFloat tx, CGFloat ty, CGFloat tz);
CATransform3D CATransform3DMakeScale(CGFloat sx, CGFloat sy, CGFloat sz);
CATransform3D CATransform3DMakeRotation(CGFloat angle, CGFloat x, CGFloat y, CGFloat z);
CATransform3D CATransform3DTranslate(CATransform3D t, CGFloat tx, CGFloat ty, CGFloat tz);
CATransform3D CATransform3DScale(CATransform3D t, CGFloat sx, CGFloat sy, CGFloat sz);
CATransform3D CATransform3DRotate(CATransform3D t, CGFloat angle, CGFloat x, CGFloat y, CGFloat z);
CATransform3D CATransform3DConcat(CATransform3D a, CATransform3D b);
CATransform3D CATransform3DInvert(CATransform3D t);
BOOL CATransform3DIsIdentity(CATransform3D t);
BOOL CATransform3DIsAffine(CATransform3D t);
BOOL CATransform3DEqualToTransform(CATransform3D a, CATransform3D b);
CATransform3D CATransform3DMakeAffineTransform(CGAffineTransform transform);
CGAffineTransform CATransform3DGetAffineTransform(CATransform3D t);

CFTimeInterval CACurrentMediaTime(void);

// --- Enums and constants -------------------------------------

typedef NSUInteger CACornerMask;
enum {
    kCALayerMinXMinYCorner = 1,
    kCALayerMaxXMinYCorner = 2,
    kCALayerMinXMaxYCorner = 4,
    kCALayerMaxXMaxYCorner = 8,
};

typedef NSUInteger CAEdgeAntialiasingMask;
enum {
    kCALayerLeftEdge = 1,
    kCALayerRightEdge = 2,
    kCALayerBottomEdge = 4,
    kCALayerTopEdge = 8,
};

typedef NSString *CAMediaTimingFillMode;
extern CAMediaTimingFillMode const kCAFillModeRemoved;
extern CAMediaTimingFillMode const kCAFillModeForwards;
extern CAMediaTimingFillMode const kCAFillModeBackwards;
extern CAMediaTimingFillMode const kCAFillModeBoth;

typedef NSString *CAMediaTimingFunctionName;
extern CAMediaTimingFunctionName const kCAMediaTimingFunctionLinear;
extern CAMediaTimingFunctionName const kCAMediaTimingFunctionEaseIn;
extern CAMediaTimingFunctionName const kCAMediaTimingFunctionEaseOut;
extern CAMediaTimingFunctionName const kCAMediaTimingFunctionEaseInEaseOut;
extern CAMediaTimingFunctionName const kCAMediaTimingFunctionDefault;

typedef NSString *CALayerContentsGravity;
extern CALayerContentsGravity const kCAGravityCenter;
extern CALayerContentsGravity const kCAGravityTop;
extern CALayerContentsGravity const kCAGravityBottom;
extern CALayerContentsGravity const kCAGravityLeft;
extern CALayerContentsGravity const kCAGravityRight;
extern CALayerContentsGravity const kCAGravityTopLeft;
extern CALayerContentsGravity const kCAGravityTopRight;
extern CALayerContentsGravity const kCAGravityBottomLeft;
extern CALayerContentsGravity const kCAGravityBottomRight;
extern CALayerContentsGravity const kCAGravityResize;
extern CALayerContentsGravity const kCAGravityResizeAspect;
extern CALayerContentsGravity const kCAGravityResizeAspectFill;
extern CALayerContentsGravity const kCAGravityRedraw;

typedef NSString *CALayerContentsFilter;
extern CALayerContentsFilter const kCAFilterNearest;
extern CALayerContentsFilter const kCAFilterLinear;
extern CALayerContentsFilter const kCAFilterTrilinear;

typedef NSString *CALayerCornerCurve;
extern CALayerCornerCurve const kCACornerCurveCircular;
extern CALayerCornerCurve const kCACornerCurveContinuous;

typedef NSString *CAGradientLayerType;
extern CAGradientLayerType const kCAGradientLayerAxial;
extern CAGradientLayerType const kCAGradientLayerRadial;
extern CAGradientLayerType const kCAGradientLayerConic;

typedef NSString *CAFillRule;
extern CAFillRule const kCAFillRuleNonZero;
extern CAFillRule const kCAFillRuleEvenOdd;

typedef NSString *CALineCap;
extern CALineCap const kCALineCapButt;
extern CALineCap const kCALineCapRound;
extern CALineCap const kCALineCapSquare;

typedef NSString *CALineJoin;
extern CALineJoin const kCALineJoinMiter;
extern CALineJoin const kCALineJoinRound;
extern CALineJoin const kCALineJoinBevel;

typedef NSString *CAAlignmentMode;
extern CAAlignmentMode const kCAAlignmentLeft;
extern CAAlignmentMode const kCAAlignmentRight;
extern CAAlignmentMode const kCAAlignmentCenter;
extern CAAlignmentMode const kCAAlignmentJustified;
extern CAAlignmentMode const kCAAlignmentNatural;

typedef NSString *CATruncationMode;
extern CATruncationMode const kCATruncationNone;
extern CATruncationMode const kCATruncationStart;
extern CATruncationMode const kCATruncationEnd;
extern CATruncationMode const kCATruncationMiddle;

typedef NSString *CAAnimationCalculationMode;
extern CAAnimationCalculationMode const kCAAnimationLinear;
extern CAAnimationCalculationMode const kCAAnimationDiscrete;
extern CAAnimationCalculationMode const kCAAnimationPaced;
extern CAAnimationCalculationMode const kCAAnimationCubic;
extern CAAnimationCalculationMode const kCAAnimationCubicPaced;

typedef NSString *CAAnimationRotationMode;
extern CAAnimationRotationMode const kCAAnimationRotateAuto;
extern CAAnimationRotationMode const kCAAnimationRotateAutoReverse;

typedef NSString *CATransitionType;
extern CATransitionType const kCATransitionFade;
extern CATransitionType const kCATransitionMoveIn;
extern CATransitionType const kCATransitionPush;
extern CATransitionType const kCATransitionReveal;

typedef NSString *CATransitionSubtype;
extern CATransitionSubtype const kCATransitionFromRight;
extern CATransitionSubtype const kCATransitionFromLeft;
extern CATransitionSubtype const kCATransitionFromTop;
extern CATransitionSubtype const kCATransitionFromBottom;

extern NSString *const kCAOnOrderIn;
extern NSString *const kCAOnOrderOut;
extern NSString *const kCATransition;

typedef NSString *CAValueFunctionName;
extern CAValueFunctionName const kCAValueFunctionRotateX;
extern CAValueFunctionName const kCAValueFunctionRotateY;
extern CAValueFunctionName const kCAValueFunctionRotateZ;
extern CAValueFunctionName const kCAValueFunctionScale;
extern CAValueFunctionName const kCAValueFunctionScaleX;
extern CAValueFunctionName const kCAValueFunctionScaleY;
extern CAValueFunctionName const kCAValueFunctionScaleZ;
extern CAValueFunctionName const kCAValueFunctionTranslate;
extern CAValueFunctionName const kCAValueFunctionTranslateX;
extern CAValueFunctionName const kCAValueFunctionTranslateY;
extern CAValueFunctionName const kCAValueFunctionTranslateZ;

typedef NSString *CAScrollMode;
extern CAScrollMode const kCAScrollBoth;
extern CAScrollMode const kCAScrollVertically;
extern CAScrollMode const kCAScrollHorizontally;
extern CAScrollMode const kCAScrollNone;

// --- CGPath (CoreGraphics C API, host-implemented) -----------

typedef struct CGAffineTransform CGPathTransform;
typedef NSInteger CGPathElementType;
enum {
    kCGPathElementMoveToPoint = 0,
    kCGPathElementAddLineToPoint = 1,
    kCGPathElementAddQuadCurveToPoint = 2,
    kCGPathElementAddCurveToPoint = 3,
    kCGPathElementCloseSubpath = 4,
};
typedef struct CGPathElement {
    CGPathElementType type;
    CGPoint *points;
} CGPathElement;
typedef void (*CGPathApplierFunction)(void *info, const CGPathElement *element);

CGMutablePathRef CGPathCreateMutable(void);
CGPathRef CGPathCreateCopy(CGPathRef path);
CGMutablePathRef CGPathCreateMutableCopy(CGPathRef path);
CGPathRef CGPathCreateWithRect(CGRect rect, const CGAffineTransform *transform);
CGPathRef CGPathCreateWithEllipseInRect(CGRect rect, const CGAffineTransform *transform);
CGPathRef CGPathCreateWithRoundedRect(CGRect rect, CGFloat cornerWidth,
                                      CGFloat cornerHeight,
                                      const CGAffineTransform *transform);
CGPathRef CGPathRetain(CGPathRef path);
void CGPathRelease(CGPathRef path);
void CGPathMoveToPoint(CGMutablePathRef path, const CGAffineTransform *transform,
                       CGFloat x, CGFloat y);
void CGPathAddLineToPoint(CGMutablePathRef path, const CGAffineTransform *transform,
                          CGFloat x, CGFloat y);
void CGPathAddQuadCurveToPoint(CGMutablePathRef path, const CGAffineTransform *transform,
                               CGFloat cpx, CGFloat cpy, CGFloat x, CGFloat y);
void CGPathAddCurveToPoint(CGMutablePathRef path, const CGAffineTransform *transform,
                           CGFloat cp1x, CGFloat cp1y, CGFloat cp2x, CGFloat cp2y,
                           CGFloat x, CGFloat y);
void CGPathCloseSubpath(CGMutablePathRef path);
void CGPathAddRect(CGMutablePathRef path, const CGAffineTransform *transform, CGRect rect);
void CGPathAddEllipseInRect(CGMutablePathRef path, const CGAffineTransform *transform,
                            CGRect rect);
void CGPathAddRoundedRect(CGMutablePathRef path, const CGAffineTransform *transform,
                          CGRect rect, CGFloat cornerWidth, CGFloat cornerHeight);
void CGPathAddPath(CGMutablePathRef path, const CGAffineTransform *transform, CGPathRef other);
BOOL CGPathIsEmpty(CGPathRef path);
CGRect CGPathGetBoundingBox(CGPathRef path);
CGPoint CGPathGetCurrentPoint(CGPathRef path);
BOOL CGPathContainsPoint(CGPathRef path, const CGAffineTransform *transform,
                         CGPoint point, BOOL eoFill);
void CGPathApply(CGPathRef path, void *info, CGPathApplierFunction function);

@interface NSValue (CATransform3DValue)
+ (NSValue *)valueWithCATransform3D:(CATransform3D)transform;
- (CATransform3D)CATransform3DValue;
@end

// --- CAMediaTimingFunction -----------------------------------

@interface CAMediaTimingFunction : NSObject {
@public
    NSString *_name;
    float _points[4];
}
+ (CAMediaTimingFunction *)functionWithName:(CAMediaTimingFunctionName)name;
+ (CAMediaTimingFunction *)functionWithControlPoints:(float)c1x :(float)c1y
                                                    :(float)c2x :(float)c2y;
- (id)initWithControlPoints:(float)c1x :(float)c1y :(float)c2x :(float)c2y;
- (void)getControlPointAtIndex:(NSUInteger)index values:(float[2])values;
@end

// --- CAAnimation ---------------------------------------------

@protocol CAMediaTiming
@end

@interface CAAnimation : NSObject {
@public
    CFTimeInterval _duration;
    CFTimeInterval _beginTime;
    CFTimeInterval _timeOffset;
    float _repeatCount;
    CFTimeInterval _repeatDuration;
    float _speed;
    BOOL _autoreverses;
    CAMediaTimingFillMode _fillMode;
    BOOL _removedOnCompletion;
    CAMediaTimingFunction *_timingFunction;
    id _delegate;
}
+ (CAAnimation *)animation;
- (id)init;
- (CFTimeInterval)duration;
- (void)setDuration:(CFTimeInterval)duration;
- (CFTimeInterval)beginTime;
- (void)setBeginTime:(CFTimeInterval)beginTime;
- (CFTimeInterval)timeOffset;
- (void)setTimeOffset:(CFTimeInterval)timeOffset;
- (float)repeatCount;
- (void)setRepeatCount:(float)repeatCount;
- (CFTimeInterval)repeatDuration;
- (void)setRepeatDuration:(CFTimeInterval)repeatDuration;
- (float)speed;
- (void)setSpeed:(float)speed;
- (BOOL)autoreverses;
- (void)setAutoreverses:(BOOL)autoreverses;
- (CAMediaTimingFillMode)fillMode;
- (void)setFillMode:(CAMediaTimingFillMode)fillMode;
- (BOOL)isRemovedOnCompletion;
- (void)setRemovedOnCompletion:(BOOL)removed;
- (CAMediaTimingFunction *)timingFunction;
- (void)setTimingFunction:(CAMediaTimingFunction *)function;
- (id)delegate;
- (void)setDelegate:(id)delegate;
- (CAAnimation *)copyWithZone:(void *)zone;
- (BOOL)shouldArchiveValueForKey:(NSString *)key;
@end

@interface CAPropertyAnimation : CAAnimation {
@public
    NSString *_keyPath;
    BOOL _additive;
    BOOL _cumulative;
    CAValueFunction *_valueFunction;
}
+ (CAPropertyAnimation *)animationWithKeyPath:(NSString *)keyPath;
- (NSString *)keyPath;
- (void)setKeyPath:(NSString *)keyPath;
- (BOOL)isAdditive;
- (void)setAdditive:(BOOL)additive;
- (BOOL)isCumulative;
- (void)setCumulative:(BOOL)cumulative;
- (CAValueFunction *)valueFunction;
- (void)setValueFunction:(CAValueFunction *)function;
@end

@interface CABasicAnimation : CAPropertyAnimation {
@public
    id _fromValue;
    id _toValue;
    id _byValue;
}
- (id)fromValue;
- (void)setFromValue:(id)value;
- (id)toValue;
- (void)setToValue:(id)value;
- (id)byValue;
- (void)setByValue:(id)value;
@end

@interface CASpringAnimation : CABasicAnimation {
@public
    CGFloat _mass;
    CGFloat _stiffness;
    CGFloat _damping;
    CGFloat _initialVelocity;
}
- (CGFloat)mass;
- (void)setMass:(CGFloat)mass;
- (CGFloat)stiffness;
- (void)setStiffness:(CGFloat)stiffness;
- (CGFloat)damping;
- (void)setDamping:(CGFloat)damping;
- (CGFloat)initialVelocity;
- (void)setInitialVelocity:(CGFloat)velocity;
- (CFTimeInterval)settlingDuration;
@end

@interface CAKeyframeAnimation : CAPropertyAnimation {
@public
    NSArray *_values;
    CGPathRef _path;
    NSArray *_keyTimes;
    NSArray *_timingFunctions;
    CAAnimationCalculationMode _calculationMode;
    NSArray *_tensionValues;
    NSArray *_continuityValues;
    NSArray *_biasValues;
    CAAnimationRotationMode _rotationMode;
}
- (NSArray *)values;
- (void)setValues:(NSArray *)values;
- (CGPathRef)path;
- (void)setPath:(CGPathRef)path;
- (NSArray *)keyTimes;
- (void)setKeyTimes:(NSArray *)keyTimes;
- (NSArray *)timingFunctions;
- (void)setTimingFunctions:(NSArray *)functions;
- (CAAnimationCalculationMode)calculationMode;
- (void)setCalculationMode:(CAAnimationCalculationMode)mode;
- (NSArray *)tensionValues;
- (void)setTensionValues:(NSArray *)values;
- (NSArray *)continuityValues;
- (void)setContinuityValues:(NSArray *)values;
- (NSArray *)biasValues;
- (void)setBiasValues:(NSArray *)values;
- (CAAnimationRotationMode)rotationMode;
- (void)setRotationMode:(CAAnimationRotationMode)mode;
@end

@interface CAAnimationGroup : CAAnimation {
@public
    NSArray *_animations;
}
- (NSArray *)animations;
- (void)setAnimations:(NSArray *)animations;
@end

@interface CATransition : CAAnimation {
@public
    CATransitionType _type;
    CATransitionSubtype _subtype;
    float _startProgress;
    float _endProgress;
    id _filter;
}
- (CATransitionType)type;
- (void)setType:(CATransitionType)type;
- (CATransitionSubtype)subtype;
- (void)setSubtype:(CATransitionSubtype)subtype;
- (float)startProgress;
- (void)setStartProgress:(float)progress;
- (float)endProgress;
- (void)setEndProgress:(float)progress;
- (id)filter;
- (void)setFilter:(id)filter;
@end

@interface CAValueFunction : NSObject {
@public
    CAValueFunctionName _name;
}
+ (CAValueFunction *)functionWithName:(CAValueFunctionName)name;
- (CAValueFunctionName)name;
@end

// --- CATransaction -------------------------------------------

@interface CATransaction : NSObject
+ (void)begin;
+ (void)commit;
+ (void)flush;
+ (void)lock;
+ (void)unlock;
+ (CFTimeInterval)animationDuration;
+ (void)setAnimationDuration:(CFTimeInterval)duration;
+ (CAMediaTimingFunction *)animationTimingFunction;
+ (void)setAnimationTimingFunction:(CAMediaTimingFunction *)function;
+ (BOOL)disableActions;
+ (void)setDisableActions:(BOOL)flag;
+ (void)setCompletionBlock:(void (^)(void))block;
+ (void (^)(void))completionBlock;
+ (id)valueForKey:(NSString *)key;
+ (void)setValue:(id)value forKey:(NSString *)key;
@end

// --- CALayer -------------------------------------------------

@class CALayer;

@protocol CAAction
- (void)runActionForKey:(NSString *)event object:(id)object arguments:(NSDictionary *)dict;
@end

@protocol CALayerDelegate
@optional
- (void)displayLayer:(CALayer *)layer;
- (void)drawLayer:(CALayer *)layer inContext:(CGContextRef)context;
- (void)layerWillDraw:(CALayer *)layer;
- (void)layoutSublayersOfLayer:(CALayer *)layer;
- (id<CAAction>)actionForLayer:(CALayer *)layer forKey:(NSString *)event;
@end

@interface CALayer : NSObject {
@public
    CGRect _bounds;
    CGPoint _position;
    CGFloat _zPosition;
    CGPoint _anchorPoint;
    CGFloat _anchorPointZ;
    CATransform3D _transform;
    CATransform3D _sublayerTransform;
    BOOL _hidden;
    BOOL _doubleSided;
    BOOL _geometryFlipped;
    CALayer *_superlayer;
    NSMutableArray *_sublayers;
    CALayer *_mask;
    BOOL _masksToBounds;
    id _contents;
    CGRect _contentsRect;
    CALayerContentsGravity _contentsGravity;
    CGFloat _contentsScale;
    CGRect _contentsCenter;
    CALayerContentsFilter _minificationFilter;
    CALayerContentsFilter _magnificationFilter;
    float _minificationFilterBias;
    BOOL _opaque;
    BOOL _needsDisplayOnBoundsChange;
    BOOL _drawsAsynchronously;
    CAEdgeAntialiasingMask _edgeAntialiasingMask;
    BOOL _allowsEdgeAntialiasing;
    CGColorRef _backgroundColor;
    CGFloat _cornerRadius;
    CACornerMask _maskedCorners;
    CALayerCornerCurve _cornerCurve;
    CGFloat _borderWidth;
    CGColorRef _borderColor;
    float _opacity;
    BOOL _allowsGroupOpacity;
    id _compositingFilter;
    NSArray *_filters;
    NSArray *_backgroundFilters;
    BOOL _shouldRasterize;
    CGFloat _rasterizationScale;
    CGColorRef _shadowColor;
    float _shadowOpacity;
    CGSize _shadowOffset;
    CGFloat _shadowRadius;
    CGPathRef _shadowPath;
    NSMutableDictionary *_actions;
    NSString *_name;
    id _delegate;
    NSDictionary *_style;
    NSMutableDictionary *_animations;
    NSMutableArray *_animationOrder;
    BOOL _needsDisplay;
    BOOL _needsLayout;
    UIView *_view;
    CALayer *_maskOf;
    CALayer *_modelLayer;
    NSInteger _kind;
    BOOL _syncingTransform;
}
+ (CALayer *)layer;
- (id)init;
- (id)initWithLayer:(CALayer *)layer;
+ (id)defaultValueForKey:(NSString *)key;
- (CGRect)bounds;
- (void)setBounds:(CGRect)bounds;
- (CGPoint)position;
- (void)setPosition:(CGPoint)position;
- (CGFloat)zPosition;
- (void)setZPosition:(CGFloat)zPosition;
- (CGPoint)anchorPoint;
- (void)setAnchorPoint:(CGPoint)anchorPoint;
- (CGFloat)anchorPointZ;
- (void)setAnchorPointZ:(CGFloat)z;
- (CATransform3D)transform;
- (void)setTransform:(CATransform3D)transform;
- (CGAffineTransform)affineTransform;
- (void)setAffineTransform:(CGAffineTransform)transform;
- (CGRect)frame;
- (void)setFrame:(CGRect)frame;
- (BOOL)isHidden;
- (void)setHidden:(BOOL)hidden;
- (BOOL)isDoubleSided;
- (void)setDoubleSided:(BOOL)doubleSided;
- (BOOL)isGeometryFlipped;
- (void)setGeometryFlipped:(BOOL)flipped;
- (CALayer *)superlayer;
- (NSArray *)sublayers;
- (void)setSublayers:(NSArray *)sublayers;
- (void)addSublayer:(CALayer *)layer;
- (void)insertSublayer:(CALayer *)layer atIndex:(unsigned int)index;
- (void)insertSublayer:(CALayer *)layer below:(CALayer *)sibling;
- (void)insertSublayer:(CALayer *)layer above:(CALayer *)sibling;
- (void)replaceSublayer:(CALayer *)oldLayer with:(CALayer *)newLayer;
- (void)removeFromSuperlayer;
- (CATransform3D)sublayerTransform;
- (void)setSublayerTransform:(CATransform3D)transform;
- (CALayer *)mask;
- (void)setMask:(CALayer *)mask;
- (BOOL)masksToBounds;
- (void)setMasksToBounds:(BOOL)masks;
- (id)contents;
- (void)setContents:(id)contents;
- (CGRect)contentsRect;
- (void)setContentsRect:(CGRect)rect;
- (CALayerContentsGravity)contentsGravity;
- (void)setContentsGravity:(CALayerContentsGravity)gravity;
- (CGFloat)contentsScale;
- (void)setContentsScale:(CGFloat)scale;
- (CGRect)contentsCenter;
- (void)setContentsCenter:(CGRect)center;
- (CALayerContentsFilter)minificationFilter;
- (void)setMinificationFilter:(CALayerContentsFilter)filter;
- (CALayerContentsFilter)magnificationFilter;
- (void)setMagnificationFilter:(CALayerContentsFilter)filter;
- (float)minificationFilterBias;
- (void)setMinificationFilterBias:(float)bias;
- (BOOL)isOpaque;
- (void)setOpaque:(BOOL)opaque;
- (BOOL)needsDisplayOnBoundsChange;
- (void)setNeedsDisplayOnBoundsChange:(BOOL)flag;
- (BOOL)drawsAsynchronously;
- (void)setDrawsAsynchronously:(BOOL)flag;
- (CAEdgeAntialiasingMask)edgeAntialiasingMask;
- (void)setEdgeAntialiasingMask:(CAEdgeAntialiasingMask)mask;
- (BOOL)allowsEdgeAntialiasing;
- (void)setAllowsEdgeAntialiasing:(BOOL)flag;
- (CGColorRef)backgroundColor;
- (void)setBackgroundColor:(CGColorRef)color;
- (CGFloat)cornerRadius;
- (void)setCornerRadius:(CGFloat)radius;
- (CACornerMask)maskedCorners;
- (void)setMaskedCorners:(CACornerMask)mask;
- (CALayerCornerCurve)cornerCurve;
- (void)setCornerCurve:(CALayerCornerCurve)curve;
- (CGFloat)borderWidth;
- (void)setBorderWidth:(CGFloat)width;
- (CGColorRef)borderColor;
- (void)setBorderColor:(CGColorRef)color;
- (float)opacity;
- (void)setOpacity:(float)opacity;
- (BOOL)allowsGroupOpacity;
- (void)setAllowsGroupOpacity:(BOOL)flag;
- (id)compositingFilter;
- (void)setCompositingFilter:(id)filter;
- (NSArray *)filters;
- (void)setFilters:(NSArray *)filters;
- (NSArray *)backgroundFilters;
- (void)setBackgroundFilters:(NSArray *)filters;
- (BOOL)shouldRasterize;
- (void)setShouldRasterize:(BOOL)flag;
- (CGFloat)rasterizationScale;
- (void)setRasterizationScale:(CGFloat)scale;
- (CGColorRef)shadowColor;
- (void)setShadowColor:(CGColorRef)color;
- (float)shadowOpacity;
- (void)setShadowOpacity:(float)opacity;
- (CGSize)shadowOffset;
- (void)setShadowOffset:(CGSize)offset;
- (CGFloat)shadowRadius;
- (void)setShadowRadius:(CGFloat)radius;
- (CGPathRef)shadowPath;
- (void)setShadowPath:(CGPathRef)path;
- (NSDictionary *)actions;
- (void)setActions:(NSDictionary *)actions;
- (NSString *)name;
- (void)setName:(NSString *)name;
- (id)delegate;
- (void)setDelegate:(id)delegate;
- (NSDictionary *)style;
- (void)setStyle:(NSDictionary *)style;
- (void)setNeedsDisplay;
- (void)setNeedsDisplayInRect:(CGRect)rect;
- (BOOL)needsDisplay;
- (void)display;
- (void)displayIfNeeded;
- (void)drawInContext:(CGContextRef)context;
- (void)renderInContext:(CGContextRef)context;
- (void)setNeedsLayout;
- (BOOL)needsLayout;
- (void)layoutIfNeeded;
- (void)layoutSublayers;
- (CGSize)preferredFrameSize;
- (void)resizeWithOldSuperlayerSize:(CGSize)size;
- (void)resizeSublayersWithOldSize:(CGSize)size;
- (CALayer *)presentationLayer;
- (CALayer *)modelLayer;
- (void)addAnimation:(CAAnimation *)animation forKey:(NSString *)key;
- (void)removeAnimationForKey:(NSString *)key;
- (void)removeAllAnimations;
- (CAAnimation *)animationForKey:(NSString *)key;
- (NSArray *)animationKeys;
- (id<CAAction>)actionForKey:(NSString *)event;
+ (id<CAAction>)defaultActionForKey:(NSString *)event;
- (CGPoint)convertPoint:(CGPoint)point fromLayer:(CALayer *)layer;
- (CGPoint)convertPoint:(CGPoint)point toLayer:(CALayer *)layer;
- (CGRect)convertRect:(CGRect)rect fromLayer:(CALayer *)layer;
- (CGRect)convertRect:(CGRect)rect toLayer:(CALayer *)layer;
- (CALayer *)hitTest:(CGPoint)point;
- (BOOL)containsPoint:(CGPoint)point;
- (id)valueForKey:(NSString *)key;
- (void)setValue:(id)value forKey:(NSString *)key;
- (id)valueForKeyPath:(NSString *)keyPath;
- (void)setValue:(id)value forKeyPath:(NSString *)keyPath;
@end

// --- Layer subclasses ----------------------------------------

@interface CAGradientLayer : CALayer {
@public
    NSArray *_colors;
    NSArray *_locations;
    CGPoint _startPoint;
    CGPoint _endPoint;
    CAGradientLayerType _type;
}
- (NSArray *)colors;
- (void)setColors:(NSArray *)colors;
- (NSArray *)locations;
- (void)setLocations:(NSArray *)locations;
- (CGPoint)startPoint;
- (void)setStartPoint:(CGPoint)point;
- (CGPoint)endPoint;
- (void)setEndPoint:(CGPoint)point;
- (CAGradientLayerType)type;
- (void)setType:(CAGradientLayerType)type;
@end

@interface CAShapeLayer : CALayer {
@public
    CGPathRef _path;
    CGColorRef _fillColor;
    CAFillRule _fillRule;
    CGColorRef _strokeColor;
    CGFloat _strokeStart;
    CGFloat _strokeEnd;
    CGFloat _lineWidth;
    CGFloat _miterLimit;
    CALineCap _lineCap;
    CALineJoin _lineJoin;
    CGFloat _lineDashPhase;
    NSArray *_lineDashPattern;
}
- (CGPathRef)path;
- (void)setPath:(CGPathRef)path;
- (CGColorRef)fillColor;
- (void)setFillColor:(CGColorRef)color;
- (CAFillRule)fillRule;
- (void)setFillRule:(CAFillRule)rule;
- (CGColorRef)strokeColor;
- (void)setStrokeColor:(CGColorRef)color;
- (CGFloat)strokeStart;
- (void)setStrokeStart:(CGFloat)start;
- (CGFloat)strokeEnd;
- (void)setStrokeEnd:(CGFloat)end;
- (CGFloat)lineWidth;
- (void)setLineWidth:(CGFloat)width;
- (CGFloat)miterLimit;
- (void)setMiterLimit:(CGFloat)limit;
- (CALineCap)lineCap;
- (void)setLineCap:(CALineCap)cap;
- (CALineJoin)lineJoin;
- (void)setLineJoin:(CALineJoin)join;
- (CGFloat)lineDashPhase;
- (void)setLineDashPhase:(CGFloat)phase;
- (NSArray *)lineDashPattern;
- (void)setLineDashPattern:(NSArray *)pattern;
@end

@interface CATextLayer : CALayer {
@public
    id _string;
    id _font;
    CGFloat _fontSize;
    CGColorRef _foregroundColor;
    BOOL _wrapped;
    CATruncationMode _truncationMode;
    CAAlignmentMode _alignmentMode;
    BOOL _allowsFontSubpixelQuantization;
}
- (id)string;
- (void)setString:(id)string;
- (id)font;
- (void)setFont:(id)font;
- (CGFloat)fontSize;
- (void)setFontSize:(CGFloat)size;
- (CGColorRef)foregroundColor;
- (void)setForegroundColor:(CGColorRef)color;
- (BOOL)isWrapped;
- (void)setWrapped:(BOOL)wrapped;
- (CATruncationMode)truncationMode;
- (void)setTruncationMode:(CATruncationMode)mode;
- (CAAlignmentMode)alignmentMode;
- (void)setAlignmentMode:(CAAlignmentMode)mode;
- (BOOL)allowsFontSubpixelQuantization;
- (void)setAllowsFontSubpixelQuantization:(BOOL)flag;
@end

@interface CATransformLayer : CALayer
@end

@interface CAScrollLayer : CALayer {
@public
    CAScrollMode _scrollMode;
}
- (CAScrollMode)scrollMode;
- (void)setScrollMode:(CAScrollMode)mode;
- (void)scrollToPoint:(CGPoint)point;
- (void)scrollToRect:(CGRect)rect;
@end

@interface CATiledLayer : CALayer {
@public
    CGSize _tileSize;
    NSUInteger _levelsOfDetail;
    CGFloat _levelsOfDetailBias;
}
+ (CFTimeInterval)fadeDuration;
- (CGSize)tileSize;
- (void)setTileSize:(CGSize)size;
- (NSUInteger)levelsOfDetail;
- (void)setLevelsOfDetail:(NSUInteger)levels;
- (CGFloat)levelsOfDetailBias;
- (void)setLevelsOfDetailBias:(CGFloat)bias;
@end

@interface CAReplicatorLayer : CALayer {
@public
    NSInteger _instanceCount;
    BOOL _preservesDepth;
    CFTimeInterval _instanceDelay;
    CATransform3D _instanceTransform;
    CGColorRef _instanceColor;
    float _instanceRedOffset;
    float _instanceGreenOffset;
    float _instanceBlueOffset;
    float _instanceAlphaOffset;
}
- (NSInteger)instanceCount;
- (void)setInstanceCount:(NSInteger)count;
- (BOOL)preservesDepth;
- (void)setPreservesDepth:(BOOL)flag;
- (CFTimeInterval)instanceDelay;
- (void)setInstanceDelay:(CFTimeInterval)delay;
- (CATransform3D)instanceTransform;
- (void)setInstanceTransform:(CATransform3D)transform;
- (CGColorRef)instanceColor;
- (void)setInstanceColor:(CGColorRef)color;
- (float)instanceRedOffset;
- (void)setInstanceRedOffset:(float)offset;
- (float)instanceGreenOffset;
- (void)setInstanceGreenOffset:(float)offset;
- (float)instanceBlueOffset;
- (void)setInstanceBlueOffset:(float)offset;
- (float)instanceAlphaOffset;
- (void)setInstanceAlphaOffset:(float)offset;
@end

@interface CAEmitterCell : NSObject {
@public
    NSString *_name;
    BOOL _enabled;
    float _birthRate;
    float _lifetime;
    float _lifetimeRange;
    CGFloat _emissionLatitude;
    CGFloat _emissionLongitude;
    CGFloat _emissionRange;
    CGFloat _velocity;
    CGFloat _velocityRange;
    CGFloat _xAcceleration;
    CGFloat _yAcceleration;
    CGFloat _zAcceleration;
    CGFloat _scale;
    CGFloat _scaleRange;
    CGFloat _scaleSpeed;
    CGFloat _spin;
    CGFloat _spinRange;
    CGColorRef _color;
    float _redRange;
    float _greenRange;
    float _blueRange;
    float _alphaRange;
    float _redSpeed;
    float _greenSpeed;
    float _blueSpeed;
    float _alphaSpeed;
    id _contents;
    CGRect _contentsRect;
    CGFloat _contentsScale;
    NSArray *_emitterCells;
    NSDictionary *_style;
}
+ (CAEmitterCell *)emitterCell;
- (NSString *)name;
- (void)setName:(NSString *)name;
- (BOOL)isEnabled;
- (void)setEnabled:(BOOL)enabled;
- (float)birthRate;
- (void)setBirthRate:(float)rate;
- (float)lifetime;
- (void)setLifetime:(float)lifetime;
- (float)lifetimeRange;
- (void)setLifetimeRange:(float)range;
- (CGFloat)emissionLatitude;
- (void)setEmissionLatitude:(CGFloat)value;
- (CGFloat)emissionLongitude;
- (void)setEmissionLongitude:(CGFloat)value;
- (CGFloat)emissionRange;
- (void)setEmissionRange:(CGFloat)value;
- (CGFloat)velocity;
- (void)setVelocity:(CGFloat)value;
- (CGFloat)velocityRange;
- (void)setVelocityRange:(CGFloat)value;
- (CGFloat)xAcceleration;
- (void)setXAcceleration:(CGFloat)value;
- (CGFloat)yAcceleration;
- (void)setYAcceleration:(CGFloat)value;
- (CGFloat)zAcceleration;
- (void)setZAcceleration:(CGFloat)value;
- (CGFloat)scale;
- (void)setScale:(CGFloat)value;
- (CGFloat)scaleRange;
- (void)setScaleRange:(CGFloat)value;
- (CGFloat)scaleSpeed;
- (void)setScaleSpeed:(CGFloat)value;
- (CGFloat)spin;
- (void)setSpin:(CGFloat)value;
- (CGFloat)spinRange;
- (void)setSpinRange:(CGFloat)value;
- (CGColorRef)color;
- (void)setColor:(CGColorRef)color;
- (float)redRange;
- (void)setRedRange:(float)value;
- (float)greenRange;
- (void)setGreenRange:(float)value;
- (float)blueRange;
- (void)setBlueRange:(float)value;
- (float)alphaRange;
- (void)setAlphaRange:(float)value;
- (float)redSpeed;
- (void)setRedSpeed:(float)value;
- (float)greenSpeed;
- (void)setGreenSpeed:(float)value;
- (float)blueSpeed;
- (void)setBlueSpeed:(float)value;
- (float)alphaSpeed;
- (void)setAlphaSpeed:(float)value;
- (id)contents;
- (void)setContents:(id)contents;
- (CGRect)contentsRect;
- (void)setContentsRect:(CGRect)rect;
- (CGFloat)contentsScale;
- (void)setContentsScale:(CGFloat)scale;
- (NSArray *)emitterCells;
- (void)setEmitterCells:(NSArray *)cells;
- (NSDictionary *)style;
- (void)setStyle:(NSDictionary *)style;
@end

@interface CAEmitterLayer : CALayer {
@public
    NSArray *_emitterCells;
    float _birthRate;
    float _lifetime;
    CGPoint _emitterPosition;
    CGFloat _emitterZPosition;
    CGSize _emitterSize;
    CGFloat _emitterDepth;
    NSString *_emitterShape;
    NSString *_emitterMode;
    NSString *_renderMode;
    BOOL _preservesDepth;
    float _velocity;
    float _scale;
    float _spin;
    unsigned int _seed;
}
- (NSArray *)emitterCells;
- (void)setEmitterCells:(NSArray *)cells;
- (float)birthRate;
- (void)setBirthRate:(float)rate;
- (float)lifetime;
- (void)setLifetime:(float)lifetime;
- (CGPoint)emitterPosition;
- (void)setEmitterPosition:(CGPoint)position;
- (CGFloat)emitterZPosition;
- (void)setEmitterZPosition:(CGFloat)z;
- (CGSize)emitterSize;
- (void)setEmitterSize:(CGSize)size;
- (CGFloat)emitterDepth;
- (void)setEmitterDepth:(CGFloat)depth;
- (NSString *)emitterShape;
- (void)setEmitterShape:(NSString *)shape;
- (NSString *)emitterMode;
- (void)setEmitterMode:(NSString *)mode;
- (NSString *)renderMode;
- (void)setRenderMode:(NSString *)mode;
- (BOOL)preservesDepth;
- (void)setPreservesDepth:(BOOL)flag;
- (float)velocity;
- (void)setVelocity:(float)velocity;
- (float)scale;
- (void)setScale:(float)scale;
- (float)spin;
- (void)setSpin:(float)spin;
- (unsigned int)seed;
- (void)setSeed:(unsigned int)seed;
@end

@interface CAMetalLayer : CALayer {
@public
    id _device;
    NSInteger _pixelFormat;
    BOOL _framebufferOnly;
    CGSize _drawableSize;
    BOOL _presentsWithTransaction;
    BOOL _allowsNextDrawableTimeout;
    CGColorSpaceRef _colorspace;
}
- (id)device;
- (void)setDevice:(id)device;
- (NSInteger)pixelFormat;
- (void)setPixelFormat:(NSInteger)format;
- (BOOL)framebufferOnly;
- (void)setFramebufferOnly:(BOOL)flag;
- (CGSize)drawableSize;
- (void)setDrawableSize:(CGSize)size;
- (BOOL)presentsWithTransaction;
- (void)setPresentsWithTransaction:(BOOL)flag;
- (BOOL)allowsNextDrawableTimeout;
- (void)setAllowsNextDrawableTimeout:(BOOL)flag;
- (CGColorSpaceRef)colorspace;
- (void)setColorspace:(CGColorSpaceRef)colorspace;
- (id)nextDrawable;
@end

// The drawable vended by CAMetalLayer. Its texture is
// the host render target the Metal bridge draws into;
// presenting copies it into this layer's host mirror.
@interface CAMetalDrawable : NSObject {
@public
    unsigned long long _hostId;
    unsigned long long _textureId;
    id _texture;
    NSUInteger _width;
    NSUInteger _height;
}
- (id)texture;
- (void)present;
@end

// Zero-method shells: the class exists so apps pass class
// probes; behavior is not implemented.
@interface CAEAGLLayer : CALayer
@end

@interface CAEDRMetadata : NSObject
@end

@interface CARenderer : NSObject
@end

// --- CADisplayLink -------------------------------------------

@interface CADisplayLink : NSObject {
@public
    id _target;
    SEL _selector;
    CFTimeInterval _timestamp;
    CFTimeInterval _targetTimestamp;
    CFTimeInterval _duration;
    BOOL _paused;
    NSInteger _preferredFramesPerSecond;
    BOOL _registered;
}
+ (CADisplayLink *)displayLinkWithTarget:(id)target selector:(SEL)selector;
- (void)addToRunLoop:(id)runLoop forMode:(NSString *)mode;
- (void)removeFromRunLoop:(id)runLoop forMode:(NSString *)mode;
- (void)invalidate;
- (CFTimeInterval)timestamp;
- (CFTimeInterval)targetTimestamp;
- (CFTimeInterval)duration;
- (BOOL)isPaused;
- (void)setPaused:(BOOL)paused;
- (NSInteger)preferredFramesPerSecond;
- (void)setPreferredFramesPerSecond:(NSInteger)fps;
@end

#endif
